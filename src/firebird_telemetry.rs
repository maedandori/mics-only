//! Local aggregate telemetry. No SQL, credentials, endpoint, raw error, agent
//! ID, network call, or dependence of production control on diagnostics.
use chrono::{FixedOffset,Timelike,Utc};
use serde::{Deserialize,Serialize};
use serde_json::{json,Value};
use std::{collections::BTreeMap,fs,io::{Read,Write},path::{Path,PathBuf},
    sync::{mpsc::{self,SyncSender},OnceLock},thread,time::{Duration,Instant}};
const MAX_FILE:u64=256*1024;
const FLUSH:Duration=Duration::from_secs(30);
const MAX_LIVE_AGE_MS:i64=90_000;
const BOUNDS:[u64;12]=[1,5,10,20,50,100,250,500,1000,2000,5000,10000];
#[derive(Clone,Copy,Debug,Serialize,Deserialize)]
#[serde(rename_all="snake_case")]
pub(crate) enum Mode{Fresh,Persistent}
#[derive(Clone,Copy,Serialize,Deserialize)]
#[serde(rename_all="snake_case")]
pub(crate) enum Role{Active,Standby}
#[derive(Clone,Copy)]
pub(crate) enum Event{
    Mode(Mode),Role(Role),Opened{reconnect:bool},OpenFailed{timeout:bool},Closed,
    Sql{elapsed:Duration,ok:bool,timeout:bool},Transaction{ok:bool},
    Realtime{elapsed:Duration,ok:bool},Cache{hit:bool},
}
#[derive(Clone,Default,Serialize,Deserialize)]
struct State{
    updated_ms:i64,mode:Option<Mode>,role:Option<Role>,connected:Option<bool>,connected_since_ms:Option<i64>,
}
#[derive(Default,Serialize,Deserialize)]
struct Bucket{
    opens:u64,open_failures:u64,reconnects:u64,sql:u64,sql_failures:u64,
    sql_ms:u64,sql_bins:[u64;13],transactions_ok:u64,transactions_failed:u64,
    realtime:u64,realtime_failed:u64,realtime_ms:u64,timeouts:u64,cache_hits:u64,cache_misses:u64,
}
fn plus(target:&mut u64,n:u64){*target=target.saturating_add(n)}
fn ms(d:Duration)->u64{d.as_millis().try_into().unwrap_or(u64::MAX)}
impl Bucket{
    fn merge(&mut self,b:&Self){
        for (a,v) in [(&mut self.opens,b.opens),(&mut self.open_failures,b.open_failures),
            (&mut self.reconnects,b.reconnects),(&mut self.sql,b.sql),(&mut self.sql_failures,b.sql_failures),
            (&mut self.sql_ms,b.sql_ms),(&mut self.transactions_ok,b.transactions_ok),(&mut self.transactions_failed,b.transactions_failed),
            (&mut self.realtime,b.realtime),(&mut self.realtime_failed,b.realtime_failed),(&mut self.realtime_ms,b.realtime_ms),
            (&mut self.timeouts,b.timeouts),(&mut self.cache_hits,b.cache_hits),(&mut self.cache_misses,b.cache_misses)]{plus(a,v)}
        for (a,v) in self.sql_bins.iter_mut().zip(b.sql_bins){plus(a,v)}
    }
    fn p95(&self)->Option<u64>{
        if self.sql<20{return None}
        let target=self.sql-self.sql/20;
        let mut total=0_u64;
        for (n,limit) in self.sql_bins.iter().zip(BOUNDS){plus(&mut total,*n);if total>=target{return Some(limit)}}
        None // overflow bin: report unavailable, not a made-up 10s value
    }
    fn json(&self)->Value{json!({
        "opens":self.opens,"open_failures":self.open_failures,"reconnects":self.reconnects,
        "sql":self.sql,"sql_failures":self.sql_failures,
        "sql_avg_ms":(self.sql>0).then(||self.sql_ms as f64/self.sql as f64),"sql_p95_bound_ms":self.p95(),
        "transactions_ok":self.transactions_ok,"transactions_failed":self.transactions_failed,
        "realtime":self.realtime,"realtime_failed":self.realtime_failed,
        "realtime_avg_ms":(self.realtime>0).then(||self.realtime_ms as f64/self.realtime as f64),
        "timeouts":self.timeouts,"cache_hits":self.cache_hits,"cache_misses":self.cache_misses,
        "cache_hit_rate":(self.cache_hits>0||self.cache_misses>0)
            .then(||self.cache_hits as f64/(self.cache_hits as f64+self.cache_misses as f64)),
    })}
}
#[derive(Serialize,Deserialize)]
struct Frame{state:State,bucket:Bucket}
#[derive(Default)]
struct Recorder{
    hour:Option<i64>,state:State,pending:Bucket,last_flush:Option<Instant>,dir:Option<PathBuf>,
}
fn directory()->Option<PathBuf>{
    std::env::current_exe().ok()?.parent().map(|p|p.join("data").join("firebird-traffic"))
}
fn parse_name(name:&str)->Option<i64>{
    let (hour,pid)=name.strip_suffix(".jsonl")?.split_once('-')?;
    if pid.parse::<u32>().is_err(){return None}
    hour.parse::<i64>().ok().filter(|h|*h>0)
}
impl Recorder{
    fn write_pending(&mut self,now:Instant){
        let (Some(dir),Some(hour))=(&self.dir,self.hour)else{return};
        if self.last_flush.is_none(){let _=fs::create_dir_all(dir);}
        self.last_flush=Some(now);
        let path=dir.join(format!("{hour}-{}.jsonl",std::process::id()));
        if fs::symlink_metadata(&path).is_ok_and(|m|!m.is_file()||m.file_type().is_symlink()){return}
        if let Ok(mut file)=fs::OpenOptions::new().create(true).append(true).open(&path){
            let frame=Frame{state:self.state.clone(),bucket:std::mem::take(&mut self.pending)};
            if let Ok(mut bytes)=serde_json::to_vec(&frame){
                bytes.push(b'\n');
                // A crash/short write may lose these diagnostic counts; do not
                // retry the same frame because partial success cannot be ruled out.
                let _=file.write_all(&bytes);
            }
        }
    }
    fn apply(&mut self,events:&[Event],wall_ms:i64,now:Instant){
        let hour=wall_ms.div_euclid(3_600_000);
        if self.hour!=Some(hour){
            if self.hour.is_some(){self.write_pending(now)}
            self.hour=Some(hour);
            self.last_flush=None;
            if let Some(dir)=&self.dir{prune(dir,hour);}
        }
        self.state.updated_ms=wall_ms;
        for event in events{
            let b=&mut self.pending;
            match *event{
                Event::Mode(mode)=>self.state.mode=Some(mode),
                Event::Role(role)=>self.state.role=Some(role),
                Event::Opened{reconnect}=>{
                    plus(&mut b.opens,1);if reconnect{plus(&mut b.reconnects,1)}
                    self.state.connected=Some(true);self.state.connected_since_ms=Some(wall_ms);
                }
                Event::Closed=>{self.state.connected=Some(false);self.state.connected_since_ms=None;}
                Event::OpenFailed{timeout}=>{
                    plus(&mut b.open_failures,1);if timeout{plus(&mut b.timeouts,1)}
                    self.state.connected=Some(false);self.state.connected_since_ms=None;
                }
                Event::Sql{elapsed,ok,timeout}=>{
                    let elapsed=ms(elapsed);plus(&mut b.sql,1);plus(&mut b.sql_ms,elapsed);
                    let slot=BOUNDS.iter().position(|limit|elapsed<=*limit).unwrap_or(BOUNDS.len());
                    plus(&mut b.sql_bins[slot],1);
                    if !ok{plus(&mut b.sql_failures,1)}if timeout{plus(&mut b.timeouts,1)}
                }
                Event::Transaction{ok:true}=>plus(&mut b.transactions_ok,1),
                Event::Transaction{ok:false}=>plus(&mut b.transactions_failed,1),
                Event::Realtime{elapsed,ok}=>{
                    plus(&mut b.realtime,1);plus(&mut b.realtime_ms,ms(elapsed));
                    if !ok{plus(&mut b.realtime_failed,1)}
                }
                Event::Cache{hit:true}=>plus(&mut b.cache_hits,1),
                Event::Cache{hit:false}=>plus(&mut b.cache_misses,1),
            }
        }
        if self.last_flush.map_or(true,|at|now.saturating_duration_since(at)>=FLUSH){self.write_pending(now)}
    }
}
fn prune(dir:&Path,hour:i64){
    let Ok(entries)=fs::read_dir(dir)else{return};
    for e in entries.flatten(){
        if parse_name(&e.file_name().to_string_lossy()).is_some_and(|h|h<hour-24*30)
            &&e.file_type().is_ok_and(|t|t.is_file()&&!t.is_symlink()){
            let _=fs::remove_file(e.path());
        }
    }
}
// Production paths enqueue only small enums; disk and rollover stay off the
// Firebird thread. Under pressure drop diagnostics rather than block a poll.
type Sample=(Vec<Event>,i64,Instant);
static WRITER:OnceLock<Option<SyncSender<Sample>>>=OnceLock::new();
pub(crate) fn observe(events:&[Event]){
    if events.is_empty(){return}
    let writer=WRITER.get_or_init(||{
        let dir=directory()?;
        let (send,recv)=mpsc::sync_channel::<Sample>(128);
        thread::Builder::new().name("firebird-traffic".into()).spawn(move||{
            let mut recorder=Recorder{dir:Some(dir),..Recorder::default()};
            while let Ok((events,wall_ms,now))=recv.recv(){recorder.apply(&events,wall_ms,now)}
        }).ok()?;
        Some(send)
    });
    if let Some(send)=writer{
        let _=send.try_send((events.iter().copied().take(32).collect(),Utc::now().timestamp_millis(),Instant::now()));
    }
}
fn render(dir:&Path,days:u64,now:chrono::DateTime<Utc>)->Value{
    let jst=FixedOffset::east_opt(9*3600).unwrap();
    let hour=now.timestamp().div_euclid(3600);
    let first=hour-i64::from(now.with_timezone(&jst).hour())-(days.clamp(1,30) as i64-1)*24;
    let mut hours:BTreeMap<i64,Bucket>=BTreeMap::new();let mut latest:Option<State>=None;
    if let Ok(entries)=fs::read_dir(dir){
        for e in entries.flatten(){
            let Some(h)=parse_name(&e.file_name().to_string_lossy())else{continue};
            if h<first||h>hour||!e.file_type().is_ok_and(|t|t.is_file()&&!t.is_symlink()){continue}
            let Ok(file)=fs::File::open(e.path())else{continue};
            let mut raw=String::new();
            if file.take(MAX_FILE).read_to_string(&mut raw).is_err(){continue}
            for line in raw.split_terminator('\n'){
                if line.len()>4096{continue}
                let Ok(Frame{state,bucket})=serde_json::from_str::<Frame>(line)else{continue};
                if state.updated_ms.div_euclid(3_600_000)!=h||state.updated_ms>now.timestamp_millis(){continue}
                hours.entry(h).or_default().merge(&bucket);
                if latest.as_ref().map_or(true,|s|state.updated_ms>=s.updated_ms){latest=Some(state)}
            }
        }
    }
    let mut totals=Bucket::default();
    let series:Vec<Value>=hours.into_iter().map(|(h,b)|{
        totals.merge(&b);let label=chrono::DateTime::from_timestamp(h*3600,0).map(|d|d.with_timezone(&jst).format("%Y-%m-%d %H:00").to_string()).unwrap_or_default();
        json!({"hour":label,"counts":b.json()})
    }).collect();
    let state=latest.map(|mut s|{
        if now.timestamp_millis()-s.updated_ms>MAX_LIVE_AGE_MS{
            s.connected=None;s.connected_since_ms=None;s.role=None;
        }
        let uptime=s.connected_since_ms.filter(|at|*at>=0&&*at<=s.updated_ms)
            .map(|at|s.updated_ms-at); // observed span, never projected past last sample
        json!({"updated_ms":s.updated_ms,"mode":s.mode,"role":s.role,"connected":s.connected,"uptime_ms":uptime})
    });
    json!({"available":!series.is_empty(),"state":state,"hours":series,"totals":totals.json()})
}
pub(crate) fn snapshot(days:u64)->Value{
    directory().map(|dir|render(&dir,days,Utc::now())).unwrap_or_else(||json!({"available":false,"hours":[]}))
}
#[cfg(test)]
mod tests{
    use super::*;
    use std::time::{SystemTime,UNIX_EPOCH};
    #[test]
    fn bounded_delayed_delta_and_stale_presence_from_fake_clock(){
        let dir=std::env::temp_dir().join(format!("mics-firebird-traffic-{}-{}",std::process::id(),
            SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()));
        let mut r=Recorder{dir:Some(dir.clone()),..Recorder::default()};
        let tick=Instant::now();
        let t=42i64*3600*1000;
        r.apply(&[Event::Mode(Mode::Persistent),Event::Role(Role::Active),Event::Opened{reconnect:false}],t,tick);
        let sample=[Event::Sql{elapsed:Duration::from_millis(120),ok:true,timeout:false}];
        for i in 0..20{r.apply(&sample,t+i*1000,tick+Duration::from_secs(i as u64))}
        assert_eq!(render(&dir,1,chrono::DateTime::from_timestamp_millis(t+20_000).unwrap())["totals"]["sql"],0);
        r.apply(&[Event::Transaction{ok:true},Event::Cache{hit:true},Event::Cache{hit:false}],
            t+30_000,tick+Duration::from_secs(30));
        let snapshot=render(&dir,1,chrono::DateTime::from_timestamp_millis(t+40_000).unwrap());
        assert_eq!(snapshot["totals"]["sql"],20);assert_eq!(snapshot["totals"]["sql_avg_ms"],120.0);
        assert_eq!(snapshot["totals"]["sql_p95_bound_ms"],250);
        assert_eq!(snapshot["totals"]["cache_hit_rate"],0.5);
        assert_eq!(snapshot["state"]["connected"],true);assert_eq!(snapshot["state"]["uptime_ms"],30_000);
        let stale=render(&dir,1,chrono::DateTime::from_timestamp_millis(t+120_001).unwrap());
        assert_eq!(stale["state"]["connected"],Value::Null);assert_eq!(stale["state"]["role"],Value::Null);
        assert_eq!(stale["state"]["uptime_ms"],Value::Null);assert_eq!(stale["totals"]["opens"],1);
        fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn timeout_and_failure_totals_need_real_events(){
        let tick=Instant::now();
        let mut r=Recorder::default();
        r.apply(&[Event::Opened{reconnect:true},Event::OpenFailed{timeout:true},
            Event::Closed,Event::Sql{elapsed:Duration::from_secs(12),ok:false,timeout:false},
            Event::Realtime{elapsed:Duration::from_millis(32),ok:false},Event::Transaction{ok:false}],
            42i64*3600*1000,tick);
        let b=r.pending.json();
        assert_eq!(b["opens"],1);assert_eq!(b["open_failures"],1);assert_eq!(b["reconnects"],1);
        assert_eq!(b["sql_failures"],1);assert_eq!(b["timeouts"],1);assert_eq!(b["transactions_failed"],1);
        assert_eq!(b["realtime_failed"],1);assert_eq!(b["realtime_avg_ms"],32.0);
        assert_eq!(b["sql_p95_bound_ms"],Value::Null);assert_eq!(b["cache_hit_rate"],Value::Null)
    }
}
