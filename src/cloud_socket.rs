//! Persistent, TLS-authenticated, request/ACK transport. Never retry an
//! uncertain write over HTTP in the same call; existing sync retries later.
use std::{net::{TcpStream,ToSocketAddrs},sync::{mpsc,OnceLock},thread,time::{Duration,Instant}};
use serde_json::{json,Value};
use super::traffic;
use tungstenite::{client::IntoClientRequest,stream::MaybeTlsStream,Message,WebSocket};
type Socket=WebSocket<MaybeTlsStream<TcpStream>>;
struct Channel{
 endpoint:String,agent_id:String,coordinator:String,sync:String,
 socket:Option<Socket>,next_connect:Instant,backoff:u64,next_id:u64,
 last_activity:Instant,connected_since:Option<Instant>,ever_connected:bool,
}
const KEEPALIVE:Duration=Duration::from_secs(20);
const INITIAL_BACKOFF:u64=5;
const MAX_BACKOFF:u64=60;
const STABLE_CONNECTION:Duration=Duration::from_secs(60);
struct Request { op:String,body:Value,lease:Option<super::Lease>,reply:mpsc::Sender<Option<Result<Value,String>>> }
static CHANNEL:OnceLock<mpsc::Sender<Request>>=OnceLock::new();
fn next_backoff(seconds:u64)->u64{seconds.saturating_mul(2).min(MAX_BACKOFF)}
fn set_ws_read_timeout(ws:&mut Socket,timeout:Duration){
 match ws.get_mut(){
  MaybeTlsStream::Plain(tcp)=>{let _=tcp.set_read_timeout(Some(timeout));}
  MaybeTlsStream::Rustls(tls)=>{let _=tls.get_ref().set_read_timeout(Some(timeout));}
  _=>{}
 }
}
// Only a known transport failure permits immediate replay of the idempotent presence.
// Never use this for lease, sync or schedule: the server may have committed the write.
pub fn presence_fallback_allowed(error:&str)->bool{!error.starts_with("MICS_SOCKET_HTTP_")}
pub fn configure(c:&super::Config,coordinator:&str,sync:&str){
 let endpoint=format!("{}/socket",c.coordinator_url.trim_end_matches('/'));
 let Ok(mut u)=url::Url::parse(&endpoint) else{return};
 if u.scheme()!="https"||u.host_str().is_none()||u.username()!=""||u.password().is_some(){return}
 if u.set_scheme("wss").is_err(){return}
 let (tx,rx)=mpsc::channel();
 let now=Instant::now();
 let channel=Channel{endpoint:u.to_string(),agent_id:c.agent_id.clone(),coordinator:coordinator.to_owned(),sync:sync.to_owned(),socket:None,next_connect:now,backoff:INITIAL_BACKOFF,next_id:0,last_activity:now,connected_since:None,ever_connected:false};
 // Exactly one socket owner; no concurrent reads, ACK theft, or lease-token rotation.
 if CHANNEL.set(tx).is_ok(){thread::spawn(move||channel.serve(rx));}
}
impl Channel{
 fn connect(&self)->Result<Socket,String>{
  let url=url::Url::parse(&self.endpoint).map_err(|_|"Invalid socket URL")?;
  let host=url.host_str().ok_or("Socket host missing")?;
  let port=url.port_or_known_default().unwrap_or(443);
  let addresses=(host,port).to_socket_addrs().map_err(|_|"Socket DNS failed")?;
  let mut tcp=None;
  for addr in addresses.take(4){
   if let Ok(stream)=TcpStream::connect_timeout(&addr,Duration::from_secs(3)){tcp=Some(stream);break}
  }
  let tcp=tcp.ok_or("Socket connection failed")?;
  let _=tcp.set_nodelay(true);
  tcp.set_read_timeout(Some(Duration::from_secs(15))).map_err(|_|"Socket read timeout configuration failed")?;
  tcp.set_write_timeout(Some(Duration::from_secs(15))).map_err(|_|"Socket write timeout configuration failed")?;
  let mut request=self.endpoint.as_str().into_client_request().map_err(|_|"Socket request invalid")?;
  let headers=request.headers_mut();
  headers.insert("authorization",format!("Bearer {}",self.coordinator).parse().map_err(|_|"Invalid coordinator credential")?);
  headers.insert("x-mics-sync-token",self.sync.parse().map_err(|_|"Invalid sync credential")?);
  headers.insert("x-mics-agent-id",self.agent_id.parse().map_err(|_|"Invalid agent ID")?);
  traffic::record("socket","worker_http",1);
  traffic::record("socket","ws_handshake",1);
  let result=tungstenite::client_tls_with_config(request,tcp,None,None);
  match &result{
   Ok((_,response))=>{traffic::record("socket","worker_http_response",1);traffic::http_status("socket",response.status().as_u16());traffic::record("socket","ws_connected",1);},
   Err(tungstenite::HandshakeError::Failure(tungstenite::Error::Http(response)))=>{traffic::record("socket","worker_http_response",1);traffic::http_status("socket",response.status().as_u16());traffic::record("socket","http_error",1);traffic::record("socket","ws_error",1);traffic::record("socket","ws_upgrade_http_error",1);},
   Err(_)=>{traffic::record("socket","ws_error",1);traffic::record("socket","ws_upgrade_transport_error",1);}
  }
  result.map(|(ws,_)|ws).map_err(|_|"Socket handshake unavailable".into())
 }
 fn confirmed(&mut self){
  self.last_activity=Instant::now();
  if self.connected_since.is_some_and(|at|at.elapsed()>=STABLE_CONNECTION){self.backoff=INITIAL_BACKOFF;}
 }
 fn failed(&mut self,reason:&str){
  self.socket=None;self.connected_since=None;
  self.next_connect=Instant::now()+Duration::from_secs(self.backoff);
  // Persist non-sensitive failure categories in hourly local traffic logs.
  traffic::record("socket","ws_disconnect",1);
  traffic::record("socket",reason,1);
  eprintln!("MICS_SOCKET_RECONNECT reason={} retry_seconds={}",reason,self.backoff);
  self.backoff=next_backoff(self.backoff);
 }
 fn keepalive(&mut self){
  if self.socket.is_none()||self.last_activity.elapsed()<KEEPALIVE{return}
  let ok=(||->Result<(),()>{
   let ws=self.socket.as_mut().ok_or(())?;
   // Existing Worker WebSocketAutoResponse handles text ping/pong without DB access.
   traffic::record("socket","ws_ping",1);
   ws.send(Message::Text("ping".into())).map_err(|_|())?;
   let deadline=Instant::now()+Duration::from_secs(15);
   while Instant::now()<deadline{
    let remain=deadline.saturating_duration_since(Instant::now()).max(Duration::from_millis(100));
    set_ws_read_timeout(ws,remain);
    match ws.read().map_err(|_|())?{
     Message::Text(text) if text=="pong"=>return Ok(()),
     Message::Ping(_)=>ws.flush().map_err(|_|())?,
     Message::Close(_)=>return Err(()),
     _=>{}
    }
   }
   Err(())
  })().is_ok();
  if ok{traffic::record("socket","ws_pong",1);self.confirmed();}
  else{traffic::record("socket","ws_error",1);self.failed("ws_keepalive_failed");}
 }
 fn serve(mut self,rx:mpsc::Receiver<Request>){
  loop{
   let wait=if self.socket.is_some(){KEEPALIVE.saturating_sub(self.last_activity.elapsed())}else{KEEPALIVE};
   match rx.recv_timeout(wait){
    Ok(req)=>{
     let result=self.exchange(&req.op,&req.body,req.lease.as_ref());
     let _=req.reply.send(result);
    },
    Err(mpsc::RecvTimeoutError::Timeout)=>self.keepalive(),
    Err(mpsc::RecvTimeoutError::Disconnected)=>break,
   }
  }
 }
 fn exchange(&mut self,op:&str,body:&Value,lease:Option<&super::Lease>)->Option<Result<Value,String>>{
  if self.socket.is_none(){
   if Instant::now()<self.next_connect{return None}
   match self.connect(){
    Ok(ws)=>{
     traffic::record("socket",if self.ever_connected{"ws_reconnected"}else{"ws_first_connection"},1);
     self.ever_connected=true;
     self.socket=Some(ws);self.connected_since=Some(Instant::now());self.last_activity=Instant::now();
    },
    Err(_)=>{self.failed("ws_connect_failed");return None}
   }
  }
  self.next_id=self.next_id.wrapping_add(1).max(1);
  let id=self.next_id;
  let mut msg=json!({"id":id,"op":op,"body":body});
  if let Some(lease)=lease{msg["epoch"]=json!(lease.epoch);msg["lease_token"]=json!(lease.lease_token);}
  let result=(||->Result<(u64,Value),String>{
   let ws=self.socket.as_mut().ok_or("Socket unavailable")?;
   traffic::record(op,"ws_attempt",1);
   ws.send(Message::Text(msg.to_string())).map_err(|_|"Socket send failed")?;
   traffic::record(op,"ws_sent",1);
   let deadline=Instant::now()+Duration::from_secs(20);
   while Instant::now()<deadline{
    let remain=deadline.saturating_duration_since(Instant::now()).max(Duration::from_millis(100));
    set_ws_read_timeout(ws,remain);
    match ws.read().map_err(|_|"Socket response failed")?{
     Message::Text(text) if text=="pong"=>{},
     Message::Text(text)=>{
      traffic::record(op,"ws_received",1);
      let response:Value=serde_json::from_str(&text).map_err(|_|"Invalid socket response")?;
      if response["id"].as_u64()!=Some(id){return Err("Socket ACK ID mismatch".into())}
      let status=response["status"].as_u64().ok_or("Socket ACK status missing")?;
      traffic::record(op,"ws_ack_received",1);
      traffic::ack_status(op,status);
      if traffic::has_turso(op){traffic::receipt(op,&response["traffic"]);}
      return Ok((status,response["data"].clone()))
     },
     Message::Ping(_)=>{ws.flush().map_err(|_|"Socket pong failed")?;},
     Message::Close(_)=>return Err("Socket closed".into()),
     _=>{}
    }
   }
   Err("Socket response deadline expired".into())
  })();
  match result{
   Ok((status,data)) if (200..300).contains(&status)=>{self.confirmed();Some(Ok(data))},
   Ok((status,_))=>{self.confirmed();traffic::record(op,"ws_error",1);Some(Err(format!("MICS_SOCKET_HTTP_{status}")))},
   Err(e)=>{traffic::record(op,"ws_error",1);if traffic::has_turso(op){traffic::record(op,"turso_receipt_missing",1);}
    let reason=match e.as_str(){"Socket send failed"=>"ws_send_failed","Socket response failed"=>"ws_read_failed","Socket closed"=>"ws_peer_closed","Socket ACK ID mismatch"=>"ws_ack_mismatch","Socket response deadline expired"=>"ws_deadline","Invalid socket response"=>"ws_invalid_reply",_=>"ws_protocol_failed"};
    self.failed(reason);Some(Err(e))
   }
  }
 }
}
pub fn call(op:&str,body:&Value,lease:Option<&super::Lease>)->Option<Result<Value,String>>{
 let tx=CHANNEL.get()?;
 let (reply,rx)=mpsc::channel();
 let request=Request{op:op.to_owned(),body:body.clone(),lease:lease.cloned(),reply};
 if tx.send(request).is_err(){return Some(Err("Socket worker unavailable".into()))}
 // Do not abandon an in-flight write and replay it through HTTPS.
 rx.recv().unwrap_or_else(|_|Some(Err("Socket worker stopped".into())))
}

#[cfg(test)]
mod tests{
 use super::*;
 #[test] fn backoff_does_not_reset_on_handshake(){assert_eq!(next_backoff(5),10);assert_eq!(next_backoff(40),60);assert_eq!(next_backoff(60),60);}
 #[test] fn presence_transport_fallback_does_not_mask_server_rejection(){assert!(presence_fallback_allowed("Socket response failed"));assert!(!presence_fallback_allowed("MICS_SOCKET_HTTP_401"));assert!(!presence_fallback_allowed("MICS_SOCKET_HTTP_503"));}
}
