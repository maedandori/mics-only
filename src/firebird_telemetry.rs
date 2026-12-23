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
pub(crate) enum TransactionOutcome{Committed,RolledBack,BeginFailed,CommitFailed,RollbackFailed}
#[derive(Clone,Copy)]
pub(crate) enum Event{
    Mode(Mode),Role(Role),Opened{reconnect:bool,elapsed:Duration},OpenFailed{timeout:bool,elapsed:Duration},Closed,
    Sql{elapsed:Duration,ok:bool,timeout:bool},Transaction{outcome:TransactionOutcome,elapsed:Duration,timeout:bool},
    Realtime{elapsed:Duration,ok:bool},Cache{hit:bool},
}
#[derive(Clone,Default,Serialize,Deserialize)]
struct State{
    updated_ms:i64,mode:Option<Mode>,role:Option<Role>,connected:Option<bool>,connected_since_ms:Option<i64>,
}
#[derive(Default,Serialize,Deserialize)]
#[serde(default)] // legacy JSONL frames have no newer duration counters
struct Bucket{
    opens:u64,open_failures:u64,reconnects:u64,sql:u64,sql_failures:u64,
    sql_ms:u64,sql_bins:[u64;13],transactions_ok:u64,transactions_failed:u64,
    realtime:u64,realtime_failed:u64,realtime_ms:u64,timeouts:u64,cache_hits:u64,cache_misses:u64,
    closes:u64,
    attach_timed:u64,attach_ms:u64,attach_bins:[u64;13],
    tx_timed:u64,tx_ms:u64,tx_bins:[u64;13],tx_begun:u64,tx_ended:u64,tx_uncertain:u64,tx_rolled_back:u64,
    realtime_timed:u64,realtime_bins:[u64;13],
}
fn plus(target:&mut u64,n:u64){*target=target.saturating_add(n)}
fn ms(d:Duration)->u64{d.as_millis().try_into().unwrap_or(u64::MAX)}
fn histogram(bins:&mut [u64;13],elapsed:u64){
    let slot=BOUNDS.iter().position(|limit|elapsed<=*limit).unwrap_or(BOUNDS.len());
    plus(&mut bins[slot],1);
}
// nearest-rank upper bound, not a fabricated exact percentile. Omit a
// percentile when sample count is small or it lies in the overflow bin.
fn percentile(bins:&[u64;13],count:u64,tail_divisor:u64)->Option<u64>{
    if count<tail_divisor{return None}
    let target=count-count/tail_divisor;
    let mut total=0_u64;
    for (n,limit) in bins.iter().zip(BOUNDS){
        plus(&mut total,*n);if total>=target{return Some(limit)}
    }
    None
}
impl Bucket{
    fn merge(&mut self,b:&Self){
        for (a,v) in [(&mut self.opens,b.opens),(&mut self.open_failures,b.open_failures),
            (&mut self.reconnects,b.reconnects),(&mut self.sql,b.sql),(&mut self.sql_failures,b.sql_failures),
            (&mut self.sql_ms,b.sql_ms),(&mut self.transactions_ok,b.transactions_ok),(&mut self.transactions_failed,b.transactions_failed),
            (&mut self.realtime,b.realtime),(&mut self.realtime_failed,b.realtime_failed),(&mut self.realtime_ms,b.realtime_ms),
            (&mut self.timeouts,b.timeouts),(&mut self.cache_hits,b.cache_hits),(&mut self.cache_misses,b.cache_misses),
            (&mut self.closes,b.closes),(&mut self.attach_timed,b.attach_timed),(&mut self.attach_ms,b.attach_ms),
            (&mut self.tx_timed,b.tx_timed),(&mut self.tx_ms,b.tx_ms),(&mut self.tx_begun,b.tx_begun),
            (&mut self.tx_ended,b.tx_ended),(&mut self.tx_uncertain,b.tx_uncertain),(&mut self.tx_rolled_back,b.tx_rolled_back),
            (&mut self.realtime_timed,b.realtime_timed)]{plus(a,v)}
        for (a,v) in self.sql_bins.iter_mut().zip(b.sql_bins){plus(a,v)}
        for (a,v) in self.attach_bins.iter_mut().zip(b.attach_bins){plus(a,v)}
        for (a,v) in self.tx_bins.iter_mut().zip(b.tx_bins){plus(a,v)}
        for (a,v) in self.realtime_bins.iter_mut().zip(b.realtime_bins){plus(a,v)}
    }
    fn json(&self)->Value{json!({
        "opens":self.opens,"open_failures":self.open_failures,"reconnects":self.reconnects,
        "attachment_attempts":self.opens.saturating_add(self.open_failures),
        "sql":self.sql,"sql_failures":self.sql_failures,
        "sql_avg_ms":(self.sql>0).then(||self.sql_ms as f64/self.sql as f64),
        "sql_p95_bound_ms":percentile(&self.sql_bins,self.sql,20),
        "sql_p99_bound_ms":percentile(&self.sql_bins,self.sql,100),
        "closes":self.closes,
        "attachment_timed_samples":self.attach_timed,
        "attachment_avg_ms":(self.attach_timed>0).then(||self.attach_ms as f64/self.attach_timed as f64),
        "attachment_p95_bound_ms":percentile(&self.attach_bins,self.attach_timed,20),
        "attachment_p99_bound_ms":percentile(&self.attach_bins,self.attach_timed,100),
        "transactions_ok":self.transactions_ok,"transactions_failed":self.transactions_failed,
        "transaction_begun":self.tx_begun,"transaction_ended":self.tx_ended,
        "transaction_rolled_back":self.tx_rolled_back,"transaction_uncertain":self.tx_uncertain,
        "transaction_timed_samples":self.tx_timed,
        "transaction_avg_ms":(self.tx_timed>0).then(||self.tx_ms as f64/self.tx_timed as f64),
        "transaction_p95_bound_ms":percentile(&self.tx_bins,self.tx_timed,20),
        "transaction_p99_bound_ms":percentile(&self.tx_bins,self.tx_timed,100),
        "realtime":self.realtime,"realtime_failed":self.realtime_failed,
        "realtime_avg_ms":(self.realtime>0).then(||self.realtime_ms as f64/self.realtime as f64),
        "realtime_timed_samples":self.realtime_timed,
        "realtime_p95_bound_ms":percentile(&self.realtime_bins,self.realtime_timed,20),
        "realtime_p99_bound_ms":percentile(&self.realtime_bins,self.realtime_timed,100),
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
                Event::Opened{reconnect,elapsed}=>{
                    plus(&mut b.opens,1);if reconnect{plus(&mut b.reconnects,1)}
                    let elapsed=ms(elapsed);plus(&mut b.attach_timed,1);plus(&mut b.attach_ms,elapsed);histogram(&mut b.attach_bins,elapsed);
                    self.state.connected=Some(true);self.state.connected_since_ms=Some(wall_ms);
                }
                Event::Closed=>{plus(&mut b.closes,1);self.state.connected=Some(false);self.state.connected_since_ms=None;}
                Event::OpenFailed{timeout,elapsed}=>{
                    plus(&mut b.open_failures,1);if timeout{plus(&mut b.timeouts,1)}
                    let elapsed=ms(elapsed);plus(&mut b.attach_timed,1);plus(&mut b.attach_ms,elapsed);histogram(&mut b.attach_bins,elapsed);
                    self.state.connected=Some(false);self.state.connected_since_ms=None;
                }
                Event::Sql{elapsed,ok,timeout}=>{
                    let elapsed=ms(elapsed);plus(&mut b.sql,1);plus(&mut b.sql_ms,elapsed);
                    histogram(&mut b.sql_bins,elapsed);
                    if !ok{plus(&mut b.sql_failures,1)}if timeout{plus(&mut b.timeouts,1)}
                }
                Event::Transaction{outcome,elapsed,timeout}=>{
                    let elapsed=ms(elapsed);plus(&mut b.tx_timed,1);plus(&mut b.tx_ms,elapsed);histogram(&mut b.tx_bins,elapsed);
                    if timeout{plus(&mut b.timeouts,1)}
                    match outcome{
                        TransactionOutcome::Committed=>{
                            plus(&mut b.transactions_ok,1);plus(&mut b.tx_begun,1);plus(&mut b.tx_ended,1);
                        }
                        TransactionOutcome::RolledBack=>{
                            plus(&mut b.transactions_failed,1);plus(&mut b.tx_begun,1);plus(&mut b.tx_ended,1);plus(&mut b.tx_rolled_back,1);
                        }
                        TransactionOutcome::BeginFailed=>{
                            plus(&mut b.transactions_failed,1);plus(&mut b.tx_uncertain,1);
                        }
                        TransactionOutcome::CommitFailed|TransactionOutcome::RollbackFailed=>{
                            plus(&mut b.transactions_failed,1);plus(&mut b.tx_begun,1);plus(&mut b.tx_uncertain,1);
                        }
                    }
                }
                Event::Realtime{elapsed,ok}=>{
                    let elapsed=ms(elapsed);plus(&mut b.realtime,1);plus(&mut b.realtime_ms,elapsed);
                    plus(&mut b.realtime_timed,1);histogram(&mut b.realtime_bins,elapsed);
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
        r.apply(&[Event::Mode(Mode::Persistent),Event::Role(Role::Active),Event::Opened{reconnect:false,elapsed:Duration::from_millis(5)}],t,tick);
        let sample=[Event::Sql{elapsed:Duration::from_millis(120),ok:true,timeout:false}];
        for i in 0..20{r.apply(&sample,t+i*1000,tick+Duration::from_secs(i as u64))}
        assert_eq!(render(&dir,1,chrono::DateTime::from_timestamp_millis(t+20_000).unwrap())["totals"]["sql"],0);
        r.apply(&[Event::Transaction{outcome:TransactionOutcome::Committed,elapsed:Duration::from_millis(25),timeout:false},Event::Cache{hit:true},Event::Cache{hit:false}],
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
        r.apply(&[Event::Opened{reconnect:true,elapsed:Duration::from_millis(5)},Event::OpenFailed{timeout:true,elapsed:Duration::from_secs(1)},
            Event::Closed,Event::Sql{elapsed:Duration::from_secs(12),ok:false,timeout:false},
            Event::Realtime{elapsed:Duration::from_millis(32),ok:false},Event::Transaction{outcome:TransactionOutcome::RollbackFailed,elapsed:Duration::from_millis(88),timeout:false}],
            42i64*3600*1000,tick);
        let b=r.pending.json();
        assert_eq!(b["opens"],1);assert_eq!(b["open_failures"],1);assert_eq!(b["reconnects"],1);
        assert_eq!(b["sql_failures"],1);assert_eq!(b["timeouts"],1);assert_eq!(b["transactions_failed"],1);
        assert_eq!(b["realtime_failed"],1);assert_eq!(b["realtime_avg_ms"],32.0);
        assert_eq!(b["sql_p95_bound_ms"],Value::Null);assert_eq!(b["cache_hit_rate"],Value::Null)
    }
    #[test]
    fn percentile_bounds_and_legacy_frames_do_not_invent_samples(){
        let old:Bucket=serde_json::from_value(json!({"sql":20,"sql_ms":2400,"sql_bins":[0,0,0,0,0,0,20,0,0,0,0,0,0],"transactions_ok":20,"realtime":20})).unwrap();
        assert_eq!(old.json()["sql_p95_bound_ms"],250);
        assert_eq!(old.json()["sql_p99_bound_ms"],Value::Null);
        assert_eq!(old.json()["attachment_avg_ms"],Value::Null);
        assert_eq!(old.json()["transaction_avg_ms"],Value::Null);
        let mut r=Recorder::default();
        for i in 0..100u64{
            let delay=Duration::from_millis(if i==99{250}else{20});
            r.apply(&[Event::Sql{elapsed:delay,ok:true,timeout:false},
                Event::Transaction{outcome:TransactionOutcome::Committed,elapsed:delay,timeout:false},
                Event::Realtime{elapsed:delay,ok:true}],
                42i64*3600*1000,Instant::now());
        }
        let mut mixed=old;
        mixed.merge(&r.pending);
        let b=mixed.json();
        assert_eq!(b["transaction_timed_samples"],100);
        assert_eq!(b["transaction_begun"],100);
        assert_eq!(b["transaction_ended"],100);
        assert_eq!(b["transaction_avg_ms"],22.3);
        assert_eq!(b["transaction_p95_bound_ms"],20);
        assert_eq!(b["transaction_p99_bound_ms"],20);
        assert_eq!(b["realtime_p99_bound_ms"],20);
        let mut overflow=[0;13];overflow[12]=100;
        assert_eq!(percentile(&overflow,100,100),None);
    }

}
