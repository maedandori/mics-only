#![cfg_attr(windows, windows_subsystem = "windows")]
#[cfg(windows)]
mod credentials;
mod local_web;
mod web_update;
#[cfg(windows)] mod component_inventory;
#[cfg(any(windows,test))]
mod cleanup;
mod schedule;
mod change_schedule;
mod materials;
mod firebird_query_opt;
mod mirror;
mod cloud_socket;
mod polling;
mod traffic;
mod lease_health;
mod firebird_link;
mod firebird_telemetry;
use firebird_link::{Event as FbEvent, Link as FirebirdLink, Mode as FirebirdMode, PollError as FirebirdPollError};
use lease_health::{Channel as HealthChannel,LeaseHealth};
use std::sync::OnceLock;
static LEASE_HEALTH: OnceLock<std::sync::Mutex<LeaseHealth>>=OnceLock::new();
fn health<T>(f:impl FnOnce(&mut LeaseHealth)->T)->T{
 let mut h=LEASE_HEALTH.get_or_init(||std::sync::Mutex::new(LeaseHealth::default())).lock().unwrap_or_else(|e|e.into_inner());f(&mut h)
}
fn observe_health(epoch:u64,channel:HealthChannel,ok:bool){health(|h|h.observe(epoch,channel,ok,std::time::Instant::now()));}
fn set_health_epoch(epoch:u64){health(|h|h.set_epoch(epoch,std::time::Instant::now()));}
use chrono::{DateTime, Utc};
use rsfbclient::prelude::*;
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, env, fs, net::{TcpStream,ToSocketAddrs}, thread, time::Duration};

// Local schedule refresh is independent of cloud writes and lease heartbeats.
use std::sync::atomic::{AtomicI64, AtomicU64, AtomicU8, Ordering};
const ACTIVE_SCHEDULE_SECONDS: u64 = 20;
const FAST_PRODUCTION_SECONDS: u64 = 5;
const CLOUD_PERSIST_SECONDS: u64 = 60;
const STANDBY_MIRROR_SECONDS: u64 = 10;
const STANDBY_SCHEDULE_SECONDS: u64 = 100;
const LIVE_HEARTBEAT_SECONDS: u64 = 30;
const PRESENCE_SECONDS: u64 = 60;

static CFG_PRODUCTION_SECONDS: AtomicU64 = AtomicU64::new(FAST_PRODUCTION_SECONDS);
static CFG_PERSIST_SECONDS: AtomicU64 = AtomicU64::new(CLOUD_PERSIST_SECONDS);
static CFG_SCHEDULE_SECONDS: AtomicU64 = AtomicU64::new(ACTIVE_SCHEDULE_SECONDS);
static CFG_STANDBY_MIRROR_SECONDS: AtomicU64 = AtomicU64::new(STANDBY_MIRROR_SECONDS);
static CFG_LIVE_HEARTBEAT_SECONDS: AtomicU64 = AtomicU64::new(LIVE_HEARTBEAT_SECONDS);
static TEL_POLL_SECONDS: AtomicU64 = AtomicU64::new(FAST_PRODUCTION_SECONDS);
static TEL_FB_ELAPSED_MS: AtomicI64 = AtomicI64::new(-1);
static TEL_FB_OK: AtomicU8 = AtomicU8::new(0);
static TEL_CLOUD_MS: AtomicI64 = AtomicI64::new(-1);
static TEL_MODE: AtomicU8 = AtomicU8::new(0); // 0=unknown,1=ACTIVE,2=STANDBY,3=MIRROR_ONLY,4=OFFLINE
static TEL_LAST_SYNC_AT: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

fn apply_remote_sync_config(response: &Value) {
    let Some(cfg) = response.get("sync_config").and_then(Value::as_object) else { return };
    if let Some(v) = cfg.get("production_seconds").and_then(Value::as_u64) {
        CFG_PRODUCTION_SECONDS.store(v.clamp(3, 60), Ordering::Relaxed);
    }
    if let Some(v) = cfg.get("persist_seconds").and_then(Value::as_u64) {
        CFG_PERSIST_SECONDS.store(v.clamp(15, 600), Ordering::Relaxed);
    }
    if let Some(v) = cfg.get("schedule_seconds").and_then(Value::as_u64) {
        CFG_SCHEDULE_SECONDS.store(v.clamp(10, 300), Ordering::Relaxed);
    }
    if let Some(v) = cfg.get("standby_mirror_seconds").and_then(Value::as_u64) {
        CFG_STANDBY_MIRROR_SECONDS.store(v.clamp(5, 120), Ordering::Relaxed);
    }
    if let Some(v) = cfg.get("live_heartbeat_seconds").and_then(Value::as_u64) {
        CFG_LIVE_HEARTBEAT_SECONDS.store(v.clamp(10, 300), Ordering::Relaxed);
    }
}

fn remaining_poll_seconds(last: Option<std::time::Instant>, interval: u64) -> u64 {
    last.map(|at| interval.saturating_sub(at.elapsed().as_secs()).max(1)).unwrap_or(1)
}

#[derive(Debug, Clone)]
struct Config {
    enabled: bool, agent_id: String, host: String, port: u16,
    database: String, user: String, coordinator_url: String, interval: u64, display_name: String,
    firebird_connection_mode: FirebirdMode,
}
impl Config {
    fn load() -> Result<Self, String> {
        let path = env::current_exe().map_err(|e| e.to_string())?
            .parent().ok_or("Missing executable directory")?.join("mics.ini");
        let raw = fs::read_to_string(path).map_err(|e| format!("Cannot read mics.ini: {e}"))?;
        let mut m = BTreeMap::new();
        let mut section = false;
        for line in raw.lines() {
            let line = line.trim();
            if line.starts_with('[') { section = line.eq_ignore_ascii_case("[mics]"); continue; }
            if !section || line.is_empty() || line.starts_with('#') || line.starts_with(';') {continue}
            if let Some((key, val)) = line.split_once('=') {
                m.insert(key.trim().to_lowercase(), val.trim().to_string());
            }
        }
        let field = |key: &str| m.get(key).cloned().unwrap_or_default();
        let config = Self {
            enabled: matches!(field("enabled").to_lowercase().as_str(), "1" | "true"),
            agent_id: field("agent_id"),
            host: field("host"),
            port: field("port").parse().map_err(|_| "Invalid Firebird port")?,
            database: field("database"),
            user: field("user"),
            coordinator_url: field("coordinator_url"),
            interval: field("interval_seconds").parse().map_err(|_| "Invalid interval")?,
            display_name: field("display_name"),
            firebird_connection_mode: FirebirdMode::from_ini(&field("firebird_connection_mode")),
        };
        config.validate()?;
        Ok(config)
    }
    fn validate(&self) -> Result<(), String> {
        if !self.enabled {return Ok(())}
        if !(15..=3600).contains(&self.interval) || self.port == 0 {return Err("Invalid interval/port".into())}
        if self.agent_id.len() < 3 || self.agent_id.len() > 100
            || !self.agent_id.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b)) {
            return Err("agent_id must be 3..100 ASCII alphanumeric/-/_".into())
        }
        if [&self.host, &self.database, &self.user].iter().any(|s| s.is_empty()) {
            return Err("Missing Firebird connection setting".into())
        }
        let u = url::Url::parse(&self.coordinator_url).map_err(|e| e.to_string())?;
        if u.scheme() != "https" || u.host_str().is_none()
           || !u.username().is_empty() || u.password().is_some() || u.fragment().is_some()
           || u.query().is_some() {
            return Err("Coordinator URL must be HTTPS without credentials/query/fragment".into())
        }
        Ok(())
    }
}
#[derive(Debug, Clone, Deserialize)]
struct Lease {
    granted: bool,
    #[serde(default)] epoch: u64,
    #[serde(default)] lease_token: String,
    #[serde(default)] expires_at: String,
    #[serde(default)] retry_after_ms: u64,
}
impl Lease {
    fn valid(&self, agent_id: &str) -> bool {
        if !self.granted || self.epoch == 0 || self.lease_token.len() < 16 || agent_id.is_empty() {return false}
        DateTime::parse_from_rfc3339(&self.expires_at)
            .map(|expiry| expiry.with_timezone(&Utc).signed_duration_since(Utc::now()).num_seconds() > 10)
            .unwrap_or(false)
    }
}
#[cfg(not(windows))]
fn secret(name: &str) -> Result<String, String> {
    let val = env::var(name).map_err(|_| format!("Missing environment credential {name}"))?;
    if val.is_empty() || val.contains(['\n', '\r']) {return Err(format!("Invalid {name}"))}
    Ok(val)
}
fn client() -> ureq::Agent {
    ureq::AgentBuilder::new().timeout(Duration::from_secs(15)).build()
}
fn presence(c:&Config,coordinator_token:&str,alias_ack:Option<i64>)->Result<Value,String>{
 if coordinator_token.is_empty()||c.coordinator_url.is_empty(){return Err("Presence credentials missing".into())}
 let url=url::Url::parse(&c.coordinator_url).map_err(|e|e.to_string())?;
 if url.scheme()!="https"||url.host_str().is_none(){return Err("Invalid coordinator URL".into())}
 let mut payload=json!({"agent_id":c.agent_id,"display_name":if c.display_name.is_empty(){&c.agent_id}else{&c.display_name},"role":"backup","standby_enabled":c.enabled,"version":reported_core_version(),"alias_sync_ack":alias_ack,
   "update_failed_version":env::current_exe().ok().and_then(|p|p.parent().map(|dir|dir.join("data").join("update-blocked-version.txt"))).and_then(|p|fs::read_to_string(p).ok()).map(|v|v.trim().trim_start_matches("mo").trim_start_matches('v').to_owned())});
 let fb_ms=TEL_FB_ELAPSED_MS.load(Ordering::Relaxed);
 let cloud_ms=TEL_CLOUD_MS.load(Ordering::Relaxed);
 let mode_str=match TEL_MODE.load(Ordering::Relaxed){1=>"ACTIVE",2=>"STANDBY",3=>"MIRROR_ONLY",4=>"OFFLINE",5=>"COOLDOWN",_=>""};
 let mode_str=health(|h|h.reported_mode(mode_str,std::time::Instant::now()));
 let last_sync=TEL_LAST_SYNC_AT.lock().ok().and_then(|g|g.clone());
 payload["telemetry"]=json!({
  "poll_interval_seconds":TEL_POLL_SECONDS.load(Ordering::Relaxed),
  "firebird_elapsed_ms":if fb_ms>=0{json!(fb_ms)}else{Value::Null},
  "firebird_ok":match TEL_FB_OK.load(Ordering::Relaxed){1=>json!(false),2=>json!(true),_=>Value::Null},
  "cloud_upload_ms":if cloud_ms>=0{json!(cloud_ms)}else{Value::Null},
  "mode":if mode_str.is_empty(){Value::Null}else{json!(mode_str)},
  "last_sync_at":last_sync,
 });
 let web=web_update::status();
 for key in ["web_version","web_previous_version","web_update_supported"]{payload[key]=web[key].clone();}
 payload["web_update_status"]=web["status"].clone();
 payload["web_update_command_id"]=web["command_id"].clone();
 if let Ok(launcher)=env::var("MICS_LAUNCHER_VERSION"){
    let status=core_data_path("launcher-status.json").and_then(|p|fs::read(p).ok()).and_then(|b|serde_json::from_slice::<Value>(&b).ok()).unwrap_or_default();
    payload["launcher_version"]=json!(launcher);
    payload["core_state"]=json!(if core_trial_pending(){"trial"}else{"running"});
    payload["core_phase"]=if core_trial_pending(){json!("UPDATING")}else{status["phase"].clone()};
    payload["previous_core_version"]=status["previous_core_version"].clone();
    #[cfg(windows)]
    if let Some(root)=env::current_exe().ok().and_then(|p|p.parent().map(std::path::Path::to_owned)){
        payload["components"]=component_inventory::report(&status,&root);
    }
 }
 if let Some(result)=cloud_socket::call("presence",&payload,None){
   match result{
     Ok(response)=>{record_core_presence();apply_remote_sync_config(&response);return Ok(response)},
     Err(error) if cloud_socket::presence_fallback_allowed(&error)=>{
       traffic::record("presence","ws_fallback_http",1);
       eprintln!("MICS_PRESENCE_SOCKET_FALLBACK");
     },
     Err(error)=>return Err(error),
   }
 }
 let result=traffic::http("presence",true,||client().post(&format!("{}/presence",c.coordinator_url.trim_end_matches('/')))
  .set("Authorization",&format!("Bearer {coordinator_token}"))
  .send_json(payload))
  .map_err(|e|match e {
      ureq::Error::Status(status, response) => {
          let detail=response.into_string().unwrap_or_default();
          format!("PRESENCE_HTTP_{status} {}",detail.chars().take(250).collect::<String>())
      },
      other => format!("PRESENCE_FAILED {other}")
  })?;
 if result.status()!=200{return Err(format!("PRESENCE_HTTP_{}",result.status()))}
 let reply=result.into_json().map_err(|e|format!("Bad presence reply: {e}"));
 if let Ok(ref resp)=reply{record_core_presence();apply_remote_sync_config(resp);}
 reply
}
thread_local!{
    static LEASE_CACHE: std::cell::RefCell<(Option<Lease>,Option<std::time::Instant>,Option<std::time::Instant>)> =
        std::cell::RefCell::new((None,None,None));
}
// A cached lease remains a server grant, not a local election. Refresh only
// when due or when the remaining time is too short to begin another operation.
fn acquire(c: &Config, coordinator_token: &str) -> Result<Option<Lease>, String> {
    if health(|h|h.cooldown(std::time::Instant::now())).is_some(){return Ok(None)}
    LEASE_CACHE.with(|cell|{
        let mut state=cell.borrow_mut();
        let now=std::time::Instant::now();
        if let (Some(lease),Some(at))=(&state.0,state.1){
            let remaining=DateTime::parse_from_rfc3339(&lease.expires_at).ok()
                .map(|expiry|expiry.with_timezone(&Utc).signed_duration_since(Utc::now()).num_seconds()).unwrap_or(0);
            if at.elapsed()<Duration::from_secs(30)&&remaining>15&&lease.valid(&c.agent_id){return Ok(Some(lease.clone()))}
        }
        if state.0.is_none()&&state.2.is_some_and(|at|at>now){return Ok(None)}
        // Never continue using a previous token after a failed renewal.
        *state=(None,None,None);
        let payload=json!({"agent_id":c.agent_id,"role":"backup","ttl_seconds":60,"health_ready":true});
        let lease:Lease=match cloud_socket::call("lease",&payload,None){
            Some(result)=>serde_json::from_value(result?).map_err(|_|"Invalid socket lease response".to_string())?,
            None=>{
                // The old HTTP server accepts only TTL=45; keep mixed versions safe.
                let response=traffic::http("lease",true,||client().post(&format!("{}/lease",c.coordinator_url.trim_end_matches('/')))
                    .set("Authorization",&format!("Bearer {coordinator_token}"))
                    .send_json(json!({"agent_id":c.agent_id,"role":"backup","ttl_seconds":45,"health_ready":true})))
                    .map_err(|e|format!("LEASE_REQUEST_FAILED {e}"))?;
                response.into_json().map_err(|_|"Invalid HTTP lease response".to_string())?
            }
        };
        if !lease.granted{
            let delay=if lease.retry_after_ms==0{20000}else{lease.retry_after_ms.clamp(5000,60000)};
            state.2=Some(std::time::Instant::now()+Duration::from_millis(delay));
            return Ok(None)
        }
        if !lease.valid(&c.agent_id){return Err("Invalid/expired coordinator lease; refusing Firebird access".into())}
        state.0=Some(lease.clone());state.1=Some(std::time::Instant::now());
        Ok(Some(lease))
    })
}
fn lease_wait_seconds()->u64{
    if let Some(wait)=health(|h|h.cooldown(std::time::Instant::now())){return wait}
    LEASE_CACHE.with(|cell|{
        let state=cell.borrow();
        if let Some(at)=state.1{return 30u64.saturating_sub(at.elapsed().as_secs()).max(1)}
        state.2.map(|at|at.saturating_duration_since(std::time::Instant::now()).as_secs().max(1)).unwrap_or(20)
    })
}
fn connect_firebird(c: &Config, password: &str) -> Result<rsfbclient::SimpleConnection, rsfbclient::FbError> {
    let mut b = rsfbclient::builder_pure_rust();
    b.host(&c.host).port(c.port).db_name(&c.database).user(&c.user).pass(password);
    b.with_transaction(|tr| tr.read_only().no_wait());
    b.connect().map(Into::into)
}
fn firebird_cycle<T>(
    link: &mut FirebirdLink<rsfbclient::SimpleConnection>, c: &Config, password: &str,
    grant: &Lease, apply_read_backoff: bool, read: impl FnOnce(&mut rsfbclient::SimpleTransaction<'_>) -> Result<T,String>,
) -> Result<T,FirebirdPollError> {
    link.run(grant.epoch, apply_read_backoff, || grant.valid(&c.agent_id) && !core_drain_requested(),
        std::time::Instant::now, || connect_firebird(c,password), |db| firebird_link::transaction(db,read))
}
fn read_from_db(db: &mut impl Queryable) -> Result<Value, String> {
    // One schema probe only when the process cache is cold; warm polls run the unchanged data SELECT.
    static SCHEMA_FLAGS: std::sync::OnceLock<(bool, bool, bool)> = std::sync::OnceLock::new();
    let (has_mend, has_pick, has_today) = match SCHEMA_FLAGS.get().copied() {
        Some(flags) => { firebird_link::record_cache(true); flags },
        None => {
            firebird_link::record_cache(false);
            let rows: Vec<(i64, i64, i64)> = firebird_link::query(db,firebird_query_opt::REALTIME_SCHEMA_SQL, ())
                .map_err(|e| e.to_string())?;
            let flags = firebird_query_opt::schema_flags(rows.first().copied());
            let _ = SCHEMA_FLAGS.set(flags);
            flags
        }
    };
    let mend = if has_mend {
        "COALESCE(TRIM(CAST(S.MEND AS VARCHAR(40))), '')"
    } else { "CAST('' AS VARCHAR(40))" };
    let pick = if has_pick {
        "COALESCE(TRIM(CAST(W.REALPICKQTY AS VARCHAR(24))), '')"
    } else { "CAST('' AS VARCHAR(24))" };
    let today_ng = if has_today {
        "COALESCE(TRIM(CAST(W.TODAYQTYNG AS VARCHAR(24))), '')"
    } else { "CAST('' AS VARCHAR(24))" };

    let sql = format!(
        "SELECT TRIM(CAST(W.MACHINENO AS VARCHAR(24))),
         COALESCE(TRIM(CAST(W.MORDERNO AS VARCHAR(40))), ''),
         COALESCE(TRIM(CAST(W.STATUS AS VARCHAR(16))), ''),
         COALESCE(TRIM(CAST(S.PARTSNAME AS VARCHAR(255))), ''),
         COALESCE(TRIM(CAST(T.TOOLNO AS VARCHAR(80))), ''),
         COALESCE(TRIM(CAST(T.TOOLNAME AS VARCHAR(255))), ''),
         COALESCE(TRIM(CAST(W.TOTALQTYOK AS VARCHAR(24))), ''),
         (COALESCE(TRIM(CAST(W.TOTALQTYNG AS VARCHAR(24))), '') || '|' || {today_ng}),
         COALESCE(TRIM(CAST(W.STAFFNAME AS VARCHAR(100))), ''),
         COALESCE(TRIM(CAST(W.QTYPLAN AS VARCHAR(24))), ''),
         COALESCE(TRIM(CAST(W.REALCYCLETIME AS VARCHAR(24))), ''),
         {mend}, ({pick} || '|' || COALESCE(TRIM(CAST(
           COALESCE((SELECT FIRST 1 O.CYCLETIME FROM MORDER O
             WHERE O.MORDERNO=W.MORDERNO AND COALESCE(O.DELETEFLG,0)=0
               AND O.CYCLETIME>0 ORDER BY O.ENTRYNO DESC),
             CASE WHEN T.CYCLETIME>0 THEN T.CYCLETIME ELSE NULL END)
           AS VARCHAR(24))), ''))
         FROM MACHINEWORK W
         LEFT JOIN SCHEDULE S ON S.MORDERNO=W.MORDERNO AND S.MACHINENO=W.MACHINENO AND COALESCE(S.DELETEFLG,0)=0
         LEFT JOIN TOOL T ON T.ENTRYNO=S.TOOLENTRYNO
         WHERE W.MACHINENO IN (5,6,7,8,10,11,12,13,14,15,16,17,18,19)
         ORDER BY W.MACHINENO"
    );
    type Row = (String,String,String,String,String,String,String,String,String,String,String,String,String);
    let rows: Vec<Row> = firebird_link::query(db,&sql, ()).map_err(|e| e.to_string())?;
    let qty = |s: &str| s.trim().parse::<i64>().unwrap_or(0).max(0);
    let mut result: BTreeMap<i32, Value> = BTreeMap::new();
    for (machine, order, status, product, tool_no, mold, good, bad_pair, staff, plan, cycle, scheduled_end, pick) in rows {
        let Ok(no) = machine.parse::<i32>() else {continue};
        let (bad, today_raw) = bad_pair.split_once('|').unwrap_or((&bad_pair, ""));
        let today_count = if has_today {
            today_raw.trim().parse::<i64>().ok().filter(|&c| c >= 0)
        } else { None };
        if let Some(existing) = result.get_mut(&no) {
            if let Some(count) = today_count {
                let prev = existing["qty_ng_shift"].as_i64().unwrap_or(0);
                existing["qty_ng_shift"] = json!(prev.max(count));
                existing["qty_ng_shift_status"] = json!("mics_today");
            }
            if existing["order_no"] != order || existing["mold_name"] != mold {
                existing["status_code"] = json!("AMBIGUOUS");
                existing["mold_name"] = json!("");
                existing["staff_name"] = json!("");
                existing["target_cycle_seconds"] = Value::Null;
            }
            continue;
        }
        let p = qty(&plan); let ok = qty(&good);
        // Keep the existing 13-column Firebird tuple; both fields are numeric strings.
        let (pick, target) = pick.split_once('|').unwrap_or((&pick, ""));
        result.insert(no, json!({
            "machine_no": no, "order_no":order, "status_code":status,
            "product_name":product, "mold_no":tool_no, "mold_name":mold,
            "qty_plan":p, "qty_ok":ok, "qty_ng":qty(bad),
             "qty_ng_shift":today_count,
             "qty_ng_shift_status":if today_count.is_some(){"mics_today"}else{"unavailable"},
            "qty_remaining":(p-ok).max(0),
            "cycle_seconds":cycle.parse::<f64>().ok(),
            "target_cycle_seconds":target.trim().parse::<f64>().ok().filter(|n| n.is_finite() && *n > 0.0),
            "pick_qty":pick.trim().parse::<f64>().ok().filter(|n| n.is_finite() && *n > 0.0),
            "staff_name":staff.trim(),
            "scheduled_end_at":if scheduled_end.trim().is_empty(){None}else{Some(scheduled_end.trim())}
        }));
    }
    Ok(json!({"source":"mics-data","machines":result.into_values().collect::<Vec<_>>() }))
}
#[derive(Clone, Debug)]
struct CloudMachineBaseline {
    fingerprint: String,
    status_code: String,
    qty_plan: i64,
    qty_ok: i64,
    qty_ng: i64,
    qty_remaining: i64,
    cycle_seconds: Option<f64>,
    pick_qty: Option<f64>,
    sampled_at_ms: i64,
}
impl CloudMachineBaseline {
    fn from_machine(m: &Value, sampled_at_ms: i64) -> Self {
        Self {
            fingerprint: critical_machine_fingerprint(m),
            status_code: m["status_code"].as_str().unwrap_or_default().to_string(),
            qty_plan: m["qty_plan"].as_i64().unwrap_or(0).max(0),
            qty_ok: m["qty_ok"].as_i64().unwrap_or(0).max(0),
            qty_ng: m["qty_ng"].as_i64().unwrap_or(0).max(0),
            qty_remaining: m["qty_remaining"].as_i64().unwrap_or(0).max(0),
            cycle_seconds: m["cycle_seconds"].as_f64().filter(|c| c.is_finite() && *c > 0.0),
            pick_qty: m["pick_qty"].as_f64().filter(|p| p.is_finite() && *p > 0.0),
            sampled_at_ms,
        }
    }
    fn predict_qty_ok(&self, now_ms: i64) -> i64 {
        if !matches!(self.status_code.as_str(), "200" | "210") {
            return self.qty_ok;
        }
        let (Some(cycle), Some(pick)) = (self.cycle_seconds, self.pick_qty) else {
            return self.qty_ok;
        };
        let elapsed_ms = now_ms - self.sampled_at_ms;
        if elapsed_ms <= 0 || elapsed_ms > 86_400_000 {
            return self.qty_ok;
        }
        let extra_shots = ((elapsed_ms as f64) / (cycle * 1000.0)).floor();
        if extra_shots <= 0.0 {
            return self.qty_ok;
        }
        let added = (extra_shots * pick).round() as i64;
        if self.qty_plan > 0 {
            (self.qty_ok + added).min(self.qty_plan).max(self.qty_ok)
        } else {
            self.qty_ok + added.max(0)
        }
    }
    fn needs_sync(&self, m: &Value, now_ms: i64) -> bool {
        if critical_machine_fingerprint(m) != self.fingerprint {
            return true;
        }
        let real_ok = m["qty_ok"].as_i64().unwrap_or(0).max(0);
        let real_ng = m["qty_ng"].as_i64().unwrap_or(0).max(0);
        let real_rem = m["qty_remaining"].as_i64().unwrap_or(0).max(0);
        if real_ng != self.qty_ng {
            return true;
        }
        if real_rem == 0 && self.qty_remaining > 0 {
            return true;
        }
        let predicted_ok = self.predict_qty_ok(now_ms);
        let status = m["status_code"].as_str().unwrap_or_default();
        let tolerance = if matches!(status, "200" | "210") {
            let pick = m["pick_qty"].as_f64().unwrap_or(1.0).ceil() as i64;
            pick.max(1) * 2
        } else {
            1
        };
        (real_ok - predicted_ok).abs() >= tolerance
    }
}
fn critical_machine_fingerprint(m: &Value) -> String {
    let has_cycle = m["cycle_seconds"].as_f64().is_some_and(|c| c > 0.0);
    serde_json::to_string(&json!([
        m["machine_no"],
        m["status_code"],
        m["order_no"],
        m["product_name"],
        m["mold_no"],
        m["mold_name"],
        m["staff_name"],
        m["qty_plan"],
        m["pick_qty"],
        m["target_cycle_seconds"],
        m["scheduled_end_at"],
        has_cycle,
    ])).unwrap_or_default()
}
fn realtime_changed_machines(machines: &[Value], previous: &BTreeMap<i32, CloudMachineBaseline>, now_ms: i64) -> Vec<(i32, CloudMachineBaseline, Value)> {
    let mut out = Vec::new();
    for m in machines {
        let Some(no) = m["machine_no"].as_i64().map(|n| n as i32) else { continue };
        let changed = match previous.get(&no) {
            Some(base) => {
                critical_machine_fingerprint(m) != base.fingerprint
                    || m["qty_ok"].as_i64().unwrap_or(0).max(0) != base.qty_ok
                    || m["qty_ng"].as_i64().unwrap_or(0).max(0) != base.qty_ng
                    || m["qty_remaining"].as_i64().unwrap_or(0).max(0) != base.qty_remaining
                    || m["cycle_seconds"].as_f64().filter(|c| c.is_finite() && *c > 0.0) != base.cycle_seconds
                    // A stopped machine needs fresh source evidence before the
                    // server may qualify a 30-second alert. No extra SQL poll.
                    || (base.status_code=="300" && now_ms.saturating_sub(base.sampled_at_ms)>=10_000)
            }
            None => true,
        };
        if changed {
            out.push((no, CloudMachineBaseline::from_machine(m, now_ms), m.clone()));
        }
    }
    out
}
fn changed_cloud_machines(machines: &[Value], previous: &BTreeMap<i32, CloudMachineBaseline>, now_ms: i64) -> Vec<(i32, CloudMachineBaseline, Value)> {
    let mut out = Vec::new();
    for m in machines {
        let Some(no) = m["machine_no"].as_i64().map(|n| n as i32) else { continue };
        let should_sync = match previous.get(&no) {
            Some(base) => base.needs_sync(m, now_ms),
            None => true,
        };
        if should_sync {
            out.push((no, CloudMachineBaseline::from_machine(m, now_ms), m.clone()));
        }
    }
    out
}
fn upload(c: &Config, sync_token: &str, lease: &Lease, snapshot: Value) -> Result<(), String> {
    if !lease.valid(&c.agent_id){return Err("Lease expired before upload".into())}
    if let Some(result)=cloud_socket::call("sync",&snapshot,Some(lease)){
        return if result?["ok"]==true{Ok(())}else{Err("Socket sync not acknowledged".into())}
    }
    let response = traffic::http("sync",true,||client().post(&format!("{}/sync", c.coordinator_url.trim_end_matches('/')))
        .set("Authorization", &format!("Bearer {sync_token}"))
        .set("X-Mics-Agent-Id", &c.agent_id)
        .set("X-Mics-Lease-Token", &lease.lease_token)
        .set("X-Mics-Lease-Epoch", &lease.epoch.to_string())
        .send_json(snapshot)).map_err(|e| format!("SYNC_FAILED {e}"))?;
    let body: Value = response.into_json().map_err(|e| format!("Bad sync JSON: {e}"))?;
    if body["ok"] != true {return Err("Sync not acknowledged by coordinator".into())}
    Ok(())
}
fn remote_alias_sync_request(response:&Value,local:&local_web::LocalState){
 let Some(id)=response["alias_sync_command_id"].as_i64().filter(|id|*id>0) else{return};
 if local.alias_sync_ack.lock().ok().and_then(|ack|*ack)==Some(id){return}
 match local_web::sync_aliases_now(local){
  Ok(())=>{
   if let Ok(mut ack)=local.alias_sync_ack.lock(){*ack=Some(id);}
   println!("ALIAS_D1_SYNC_OK command_id={id}");
  },
  Err(e)=>eprintln!("ALIAS_D1_SYNC_FAILED command_id={id} {e}")
 }
}
fn core_data_path(name:&str)->Option<std::path::PathBuf>{
    env::current_exe().ok().and_then(|p|p.parent().map(|d|d.join("data").join(name)))
}
fn core_trial_pending()->bool{
    env::var_os("MICS_TRIAL_OLD_VERSION").is_some()&&!env::var("MICS_TRIAL_TOKEN").ok().and_then(|t|core_data_path(&format!("core-promoted-{t}"))).is_some_and(|p|p.is_file())
}
// Launcher asks this exact PID to quiesce at a main-loop boundary. No
// lease is released or transferred by file; the successor requests its own grant.
fn core_drain_requested()->bool{
    if env::var_os("MICS_SUPERVISED").is_none(){return false}
    let Some(path)=core_data_path("core-drain.request") else{return false};
    fs::read_to_string(path).ok().is_some_and(|v|v.trim()==std::process::id().to_string())
}
fn reported_core_version()->String{
    if core_trial_pending(){if let Ok(previous)=env::var("MICS_TRIAL_OLD_VERSION"){return previous}}
    env!("CARGO_PKG_VERSION").into()
}
fn record_core_presence(){
    if env::var_os("MICS_SUPERVISED").is_some(){
        if let Some(path)=core_data_path("migration-presence.json"){
            let receipt=json!({"pid":std::process::id(),"version":env!("CARGO_PKG_VERSION"),"ack":true,"ack_at_ms":chrono::Utc::now().timestamp_millis()});
            if let Some(parent)=path.parent(){let _=fs::create_dir_all(parent);}
            let tmp=path.with_extension("tmp");
            if fs::write(&tmp,receipt.to_string()).is_ok(){let _=fs::rename(&tmp,&path);}
        }
    }
    let Ok(token)=env::var("MICS_TRIAL_TOKEN") else{return};
    if let Some(path)=core_data_path(&format!("core-presence-{token}")){
        if let Some(parent)=path.parent(){let _=fs::create_dir_all(parent);}
        let _=fs::write(path,env!("CARGO_PKG_VERSION"));
    }
}
#[cfg(windows)]
fn remote_update_request(response:&Value,local:&local_web::LocalState){
    web_update::queue_remote(response);
    if response["update_requested"]!=true{return}
    let mode=local.mode.lock().ok().map(|s|s.clone()).unwrap_or_default();
    let active_capable=env::var("MICS_LAUNCHER_VERSION").ok().is_some_and(|v|v.split('.').map(str::parse::<u64>).collect::<Result<Vec<_>,_>>().is_ok_and(|n|n.len()==3&&(n[0],n[1],n[2])>=(1,0,2)));
    if mode!="MIRROR_ONLY"&&mode!="STANDBY"&&!(mode=="ACTIVE"&&active_capable){return}
    if let Some(path)=core_data_path("core-update.request"){let _=fs::write(path,"admin");}
}
// Keep heartbeat independent of blocking Firebird reads. Commands are applied
// in the existing main loop, preserving its lease/update safety decisions.
type PresenceInbox=std::sync::Arc<std::sync::Mutex<Option<Value>>>;
fn presence_delay(success:bool)->u64{if success{PRESENCE_SECONDS}else{5}}
fn start_presence(c:&Config,token:&str,local:&local_web::LocalState)->PresenceInbox{
 let inbox:PresenceInbox=Default::default();
 if token.is_empty()||c.coordinator_url.is_empty(){return inbox}
 let (c,token,local,out)=(c.clone(),token.to_owned(),local.clone(),inbox.clone());
 thread::spawn(move||loop{
  let ack=local.alias_sync_ack.lock().ok().and_then(|ack|*ack);
  let success=match presence(&c,&token,ack){
   Ok(response)=>{if let Ok(mut slot)=out.lock(){*slot=Some(response);}true},
   Err(_)=>{traffic::record("presence","heartbeat_failed",1);eprintln!("MICS_PRESENCE_FAILED retry_seconds=5");false},
  };
  thread::sleep(Duration::from_secs(presence_delay(success)));
 });
 inbox
}
fn drain_presence(inbox:&PresenceInbox,local:&local_web::LocalState){
 let response=inbox.lock().ok().and_then(|mut slot|slot.take());
 if let Some(response)=response{
  remote_alias_sync_request(&response,local);
  #[cfg(windows)]
  remote_update_request(&response,local);
 }
}
// One bounded latest-only slot: cloud ACKs cannot block local production reads.
// Lease validity is checked here and again by the server.
struct CloudJob{lease:Lease,machines:Vec<Value>,sampled_at:String,now_ms:i64,sampled_monotonic_at:std::time::Instant}
const REALTIME_QUEUE_MAX_AGE:Duration=Duration::from_secs(15);
fn realtime_job_fresh(sample_ms:i64,sample_at:std::time::Instant,wall_now_ms:i64,now:std::time::Instant)->bool{
    // Both guards apply only to local job expiry. Server lease fencing and
    // payload sample timestamps continue to use the existing wire contract.
    wall_now_ms.saturating_sub(sample_ms)<=REALTIME_QUEUE_MAX_AGE.as_millis() as i64
        && now.saturating_duration_since(sample_at)<=REALTIME_QUEUE_MAX_AGE
}
type CloudJobs=std::sync::Arc<(std::sync::Mutex<Option<CloudJob>>,std::sync::Condvar)>;
fn submit_cloud_job(jobs:&CloudJobs,job:CloudJob){
    if let Ok(mut slot)=jobs.0.lock(){*slot=Some(job);jobs.1.notify_one();}
}
fn clear_cloud_job(jobs:&CloudJobs){if let Ok(mut slot)=jobs.0.lock(){*slot=None;}}
fn start_cloud_upload(c:Config,token:String,local:local_web::LocalState)->CloudJobs{
    let jobs:CloudJobs=std::sync::Arc::new((std::sync::Mutex::new(None),std::sync::Condvar::new()));
    let input=jobs.clone();
    thread::spawn(move||{
        let mut epoch=None;
        let mut persisted:BTreeMap<i32,CloudMachineBaseline>=BTreeMap::new();
        let mut live:BTreeMap<i32,CloudMachineBaseline>=BTreeMap::new();
        let mut last_persist:Option<std::time::Instant>=None;
        let mut last_live:Option<std::time::Instant>=None;
        loop{
            let job={
                let Ok(slot)=input.0.lock() else{return};
                let Ok(mut slot)=input.1.wait_while(slot,|s|s.is_none()) else{return};
                match slot.take(){Some(j)=>j,None=>continue}
            };
            if !job.lease.valid(&c.agent_id)||!realtime_job_fresh(job.now_ms,job.sampled_monotonic_at,Utc::now().timestamp_millis(),std::time::Instant::now()){continue}
            if epoch!=Some(job.lease.epoch){
                epoch=Some(job.lease.epoch);persisted.clear();live.clear();last_persist=None;last_live=None;
            }
            let persist_sec=CFG_PERSIST_SECONDS.load(Ordering::Relaxed);
            let live_hb_sec=CFG_LIVE_HEARTBEAT_SECONDS.load(Ordering::Relaxed);
            let persist_due=last_persist.is_none_or(|t|t.elapsed()>=Duration::from_secs(persist_sec));
            let critical=job.machines.iter().any(|m|{
                let Some(no)=m["machine_no"].as_i64().map(|n|n as i32) else{return false};
                persisted.get(&no).is_none_or(|base|critical_machine_fingerprint(m)!=base.fingerprint
                    || m["qty_ng"].as_i64().unwrap_or(0).max(0)!=base.qty_ng
                    || (m["qty_remaining"].as_i64().unwrap_or(0).max(0)==0&&base.qty_remaining>0))
            });
            let heartbeat=last_live.is_none_or(|t|t.elapsed()>=Duration::from_secs(live_hb_sec));
            let live_rows=if heartbeat{realtime_changed_machines(&job.machines,&BTreeMap::new(),job.now_ms)}else{realtime_changed_machines(&job.machines,&live,job.now_ms)};
            let persist_rows=if persist_due||critical{changed_cloud_machines(&job.machines,&persisted,job.now_ms)}else{Vec::new()};
            if !live_rows.is_empty(){
                let payload=json!({"source":"mics-data","persist":false,"sampled_at":job.sampled_at.clone(),"machines":live_rows.iter().map(|(_,_,m)|m.clone()).collect::<Vec<_>>()});
                let started=std::time::Instant::now();
                let result=upload(&c,&token,&job.lease,payload);
                observe_health(job.lease.epoch,HealthChannel::Live,result.is_ok());
                match result{
                    Ok(())=>{
                        TEL_CLOUD_MS.store(started.elapsed().as_millis().min(i64::MAX as u128) as i64,Ordering::Relaxed);
                        if let Ok(mut g)=TEL_LAST_SYNC_AT.lock(){*g=Some(Utc::now().to_rfc3339());}
                        for (no,base,_) in live_rows{live.insert(no,base);}
                        if heartbeat{last_live=Some(std::time::Instant::now());}
                        local.record_sync("SYNCED");
                    },
                    Err(e)=>{local.record_sync("RETRY_PENDING");eprintln!("MICS_LIVE_SYNC_FAILED {e}");}
                }
            }
            if !persist_rows.is_empty()&&job.lease.valid(&c.agent_id){
                let payload=json!({"source":"mics-data","persist":true,"sampled_at":job.sampled_at,"machines":persist_rows.iter().map(|(_,_,m)|m.clone()).collect::<Vec<_>>()});
                let started=std::time::Instant::now();
                let result=upload(&c,&token,&job.lease,payload);
                observe_health(job.lease.epoch,HealthChannel::Persist,result.is_ok());
                match result{
                    Ok(())=>{
                        TEL_CLOUD_MS.store(started.elapsed().as_millis().min(i64::MAX as u128) as i64,Ordering::Relaxed);
                        if let Ok(mut g)=TEL_LAST_SYNC_AT.lock(){*g=Some(Utc::now().to_rfc3339());}
                        for (no,base,_) in persist_rows{persisted.insert(no,base);}
                        last_persist=Some(std::time::Instant::now());
                    },
                    Err(e)=>{local.record_sync("RETRY_PENDING");eprintln!("MICS_PERSIST_SYNC_FAILED {e}");}
                }
            }else if persist_due&&persist_rows.is_empty(){last_persist=Some(std::time::Instant::now());}
        }
    });
    jobs
}

// Schedule cache publication and cloud writes have separate bounded workers.
// Neither performs SQL or renews the lease; the main loop remains the single
// lease authority and Firebird reader.
struct ScheduleJob{lease:Lease,cache:Value,queued_at:std::time::Instant}
struct ScheduleUploads{
    tx:std::sync::mpsc::SyncSender<ScheduleJob>,
    active_epoch:std::sync::Arc<AtomicU64>,
}
impl ScheduleUploads{
    fn set_epoch(&self,epoch:u64){self.active_epoch.store(epoch,Ordering::Release);}
    fn submit(&self,lease:Lease,cache:Value){
        let job=ScheduleJob{lease,cache,queued_at:std::time::Instant::now()};
        match self.tx.try_send(job){
            Ok(())=>(),
            Err(std::sync::mpsc::TrySendError::Full(_))=>eprintln!("MICS_SCHEDULE_UPLOAD_BUSY retry_next_read"),
            Err(std::sync::mpsc::TrySendError::Disconnected(_))=>eprintln!("MICS_SCHEDULE_UPLOAD_WORKER_STOPPED"),
        }
    }
}
fn start_schedule_upload(c:Config,token:String)->ScheduleUploads{
    let (tx,rx)=std::sync::mpsc::sync_channel::<ScheduleJob>(1);
    let active_epoch=std::sync::Arc::new(AtomicU64::new(0));
    let active=active_epoch.clone();
    let cache_active=active_epoch.clone();
    let cache_agent=c.agent_id.clone();
    let (cache_tx,cache_rx)=std::sync::mpsc::sync_channel::<ScheduleJob>(1);
    thread::spawn(move||{
        while let Ok(job)=cache_rx.recv(){
            if cache_active.load(Ordering::Acquire)!=job.lease.epoch||!job.lease.valid(&cache_agent){
                eprintln!("MICS_SCHEDULE_CACHE_STALE");continue
            }
            let started=std::time::Instant::now();
            match schedule::publish_local(&job.cache){
                Ok(())=>println!("LOCAL_SCHEDULE_CACHE_OK"),
                Err(e)=>eprintln!("LOCAL_SCHEDULE_CACHE_FAILED {e}"),
            }
            traffic::record("schedule","local_cache_ms",started.elapsed().as_millis().min(u64::MAX as u128) as u64);
            if cache_active.load(Ordering::Acquire)!=job.lease.epoch||!job.lease.valid(&cache_agent){continue}
            // Local updates are independent of a slow cloud ACK.
            match tx.try_send(job){
                Ok(())=>(),
                Err(std::sync::mpsc::TrySendError::Full(_))=>eprintln!("MICS_SCHEDULE_UPLOAD_BUSY retry_next_read"),
                Err(std::sync::mpsc::TrySendError::Disconnected(_))=>eprintln!("MICS_SCHEDULE_UPLOAD_WORKER_STOPPED"),
            }
        }
    });
    thread::spawn(move||{
        let mut state=schedule::UploadState::default();
        while let Ok(job)=rx.recv(){
            if active.load(Ordering::Acquire)!=job.lease.epoch||!job.lease.valid(&c.agent_id)
                ||job.queued_at.elapsed()>Duration::from_secs(30){
                eprintln!("MICS_SCHEDULE_UPLOAD_STALE retry_next_read");
                continue
            }
            let result=schedule::upload_if_changed(&c,&token,&job.lease,&job.cache,&mut state);
            observe_health(job.lease.epoch,HealthChannel::Schedule,result.is_ok());
            match result{
                Ok(true)=>println!("MICS_SCHEDULE_SYNC_OK"),
                Ok(false)=>(),
                Err(e)=>eprintln!("MICS_SCHEDULE_SYNC_FAILED {e}"),
            }
        }
    });
    ScheduleUploads{tx:cache_tx,active_epoch}
}

fn run(c: Config) -> Result<(), String> {
    // Always serve the local dashboard, even when standby is disabled or lease denied.
    let local=local_web::LocalState::new(local_web::default_snapshot_path());
    let mut polling=polling::AdaptivePolling::new(FAST_PRODUCTION_SECONDS,c.interval);
    local.set_poll_interval(polling.production_seconds());
    // Alias settings use shared D1; local machine/schedule API remains entirely local.
    // The coordinator secret is read from DPAPI and never exposed to browser JS.
    #[cfg(windows)]
    let alias_token=credentials::load().ok().map(|v|v.coordinator_token).unwrap_or_default();
    #[cfg(not(windows))]
    let alias_token=env::var("MICS_COORDINATOR_TOKEN").unwrap_or_default();
    local.set_alias_sync(&c.coordinator_url,&alias_token);
    if schedule::local_path().is_file(){
        if let Err(e)=change_schedule::sync_default(){
            eprintln!("LOCAL_CHANGE_SCHEDULE_INIT_FAILED {e}");
        }
    }
    local_web::start(local.clone())?;
    #[cfg(windows)] web_update::start();
    firebird_link::register_observer(firebird_telemetry::observe);
    let mut firebird_conn = FirebirdLink::new(c.firebird_connection_mode);
    
    // Fetch alias from D1 in the agent, not from the browser. Works in standby,
    // active and mirror-only modes and never blocks the web UI.
    local_web::start_alias_sync(local.clone());
    if !c.enabled {
        // Safe MIRROR_ONLY mode: local dashboard can show the primary's
        // authenticated Cloudflare cache while NEVER opening Firebird or
        // asking to become ACTIVE. The standby toggle remains OFF.
        local.set_mode("MIRROR_ONLY");
        local.record_sync("MIRROR_ONLY");
        #[cfg(windows)]
        let mirror_secret=credentials::load().ok().map(|v|v.mics_sync_token).unwrap_or_default();
        #[cfg(not(windows))]
        let mirror_secret=env::var("MICS_SYNC_TOKEN").unwrap_or_default();
        #[cfg(windows)]
        let presence_secret=credentials::load().ok().map(|v|v.coordinator_token).unwrap_or_default();
        #[cfg(not(windows))]
        let presence_secret=env::var("MICS_COORDINATOR_TOKEN").unwrap_or_default();

        if !mirror_secret.is_empty()&&!presence_secret.is_empty(){cloud_socket::configure(&c,&presence_secret,&mirror_secret);}
        let valid_url=url::Url::parse(&c.coordinator_url).ok()
            .is_some_and(|u|u.scheme()=="https"&&u.host_str().is_some()
                &&u.username()==""&&u.password().is_none());
        let mut last_mirror:Option<std::time::Instant>=None;
        let mut last_mirror_schedule:Option<std::time::Instant>=None;
        let presence_inbox=if valid_url{start_presence(&c,&presence_secret,&local)}else{Default::default()};
        local.set_poll_interval(CFG_STANDBY_MIRROR_SECONDS.load(Ordering::Relaxed));
        TEL_MODE.store(3,Ordering::Relaxed);
        loop {
            if core_drain_requested(){return Ok(())}
            drain_presence(&presence_inbox,&local);
            let mirror_sec=CFG_STANDBY_MIRROR_SECONDS.load(Ordering::Relaxed);
            local.set_poll_interval(mirror_sec);
            TEL_POLL_SECONDS.store(mirror_sec,Ordering::Relaxed);
            if last_mirror.map(|t|t.elapsed()>=Duration::from_secs(mirror_sec)).unwrap_or(true){
                last_mirror=Some(std::time::Instant::now());
                local.schedule_next_poll(None);
                if valid_url&&!mirror_secret.is_empty(){
                    let full=polling::due(last_mirror_schedule,STANDBY_SCHEDULE_SECONDS);
                    match mirror::refresh(&c,&mirror_secret,&local,!full){
                        Ok(())=>{if full{last_mirror_schedule=Some(std::time::Instant::now());}},
                        Err(e)=>eprintln!("MIRROR_ONLY_CACHE_ERROR {e}"),
                    }
                }
            }
            let mirror_wait=remaining_poll_seconds(last_mirror,mirror_sec);
            local.schedule_next_poll(if valid_url&&!mirror_secret.is_empty(){Some(mirror_wait)}else{None});
            // Wake locally for control commands; do not increase mirror/network requests.
            thread::sleep(Duration::from_secs(mirror_wait.min(5)))
        }
    }
    // Read secrets once; never print secrets or raw employee/snapshot data.
    // On Windows, use a per-user DPAPI vault distinct from mics-print.
    // Never send secrets via command-line arguments or store them in mics.ini.
    #[cfg(windows)]
    let (db_password, sync_token, coordinator_token) = {
        let v = credentials::load()?;
        (v.db_password, v.mics_sync_token, v.coordinator_token)
    };
    #[cfg(not(windows))]
    let (db_password, sync_token, coordinator_token) = (
        secret("MICS_DB_PASSWORD")?,
        secret("MICS_SYNC_TOKEN")?,
        secret("MICS_COORDINATOR_TOKEN")?,
    );
    cloud_socket::configure(&c,&coordinator_token,&sync_token);
    let mut previous_hash = String::new();
    let cloud_jobs=start_cloud_upload(c.clone(),sync_token.clone(),local.clone());
    let mut last_mirror:Option<std::time::Instant>=None;
        let mut last_mirror_schedule:Option<std::time::Instant>=None;
    let mut schedule_polled_at:Option<std::time::Instant>=None;
    let schedule_uploads=start_schedule_upload(c.clone(),sync_token.clone());
    let mut materials_polled_at:Option<std::time::Instant>=materials::last_synced_age_secs()
        .filter(|&age|age<86400)
        .and_then(|age|std::time::Instant::now().checked_sub(Duration::from_secs(age)));
    let mut materials_sync_failed=false;
    let presence_inbox=start_presence(&c,&coordinator_token,&local);
    let mut last_data_poll:Option<std::time::Instant>=None;
    let mut production_ready=false;
    let mut ready_epoch=0;
    let mut schedule_budget=polling::BackgroundBudget::new(1500,60);
    let mut material_budget=polling::BackgroundBudget::new(3000,300);
    loop {
        if core_drain_requested(){
            clear_cloud_job(&cloud_jobs);schedule_uploads.set_epoch(0);
            firebird_conn.release();return Ok(())
        }
        local.schedule_next_poll(None); // Current agent cycle is in progress.
        drain_presence(&presence_inbox,&local);
        polling.set_fast(CFG_PRODUCTION_SECONDS.load(Ordering::Relaxed));
        let sched_cfg_sec=CFG_SCHEDULE_SECONDS.load(Ordering::Relaxed);
        let standby_cfg_sec=CFG_STANDBY_MIRROR_SECONDS.load(Ordering::Relaxed);
        let mut next_wait=polling.production_seconds();
        let mut next_data_wait=polling.production_seconds();
        // Stop renewing immediately on sustained failure. Let the existing fenced
        // grant expire naturally after closing Firebird; no early overlapping read.
        if let Some((reason,seconds))=health(|h|h.yield_now(std::time::Instant::now())){
            firebird_conn.release();previous_hash.clear();clear_cloud_job(&cloud_jobs);
            schedule_uploads.set_epoch(0);last_data_poll=None;schedule_polled_at=None;
            LEASE_CACHE.with(|cell|*cell.borrow_mut()=(None,None,None));
            local.set_mode("COOLDOWN");TEL_MODE.store(5,Ordering::Relaxed);
            local.record_sync(reason);eprintln!("LEASE_HEALTH_YIELD reason={reason} cooldown_seconds={seconds}");
        }
        match acquire(&c, &coordinator_token) {
            Ok(Some(lease)) => {
                set_health_epoch(lease.epoch);
                if ready_epoch!=lease.epoch{production_ready=false;ready_epoch=lease.epoch;schedule_budget.reset();material_budget.reset();}
                firebird_conn.set_epoch(lease.epoch);
                schedule_uploads.set_epoch(lease.epoch);
                local.set_mode("ACTIVE");
                TEL_MODE.store(1,Ordering::Relaxed);
                local.set_poll_interval(polling.production_seconds());
                TEL_POLL_SECONDS.store(polling.production_seconds(),Ordering::Relaxed);
                last_mirror=None;
                let production_due=polling::due(last_data_poll,polling.production_seconds());
                let schedule_due=polling::due(schedule_polled_at,polling.schedule_seconds(sched_cfg_sec));
                let material_refresh_seconds=if materials_sync_failed {300}else{86400};
                let material_due=polling::due(materials_polled_at,material_refresh_seconds);
                // Independent deadlines: lease/presence wakes never force a Firebird query.
                if !production_due&&!schedule_due&&!material_due{
                    let data_wait=remaining_poll_seconds(last_data_poll,polling.production_seconds())
                        .min(remaining_poll_seconds(schedule_polled_at,polling.schedule_seconds(sched_cfg_sec)));
                    local.schedule_next_poll(Some(data_wait));
                    thread::sleep(Duration::from_secs(data_wait.min(lease_wait_seconds())));
                    continue
                }
                // Production is handled below before optional schedule/material reads.
                // Start at most one Firebird task at a time; no parallel SQL.
                if production_due {
                production_ready=false;
                // Refresh a near-expiry grant before opening another Firebird connection.
                let read_grant=match acquire(&c,&coordinator_token) {
                    Ok(Some(grant)) if grant.epoch==lease.epoch => grant,
                    _ => {
                        local.set_mode("STANDBY");local.record_sync("LEASE_LOST");
                        firebird_conn.release();previous_hash.clear();last_data_poll=None;schedule_polled_at=None;clear_cloud_job(&cloud_jobs);schedule_uploads.set_epoch(0);
                        thread::sleep(Duration::from_secs(lease_wait_seconds()));continue
                    }
                };
                let read_started=std::time::Instant::now();
                let result=firebird_cycle(&mut firebird_conn,&c,&db_password,&read_grant,true,|db|read_from_db(db));
                let elapsed=read_started.elapsed();
                last_data_poll=Some(std::time::Instant::now());
                if matches!(result,Err(FirebirdPollError::Fenced)) || !read_grant.valid(&c.agent_id) || core_drain_requested() {
                    local.record_sync("LEASE_LOST");
                    eprintln!("LEASE_EXPIRED_DURING_READ");
                    firebird_conn.release();previous_hash.clear();clear_cloud_job(&cloud_jobs);schedule_uploads.set_epoch(0);
                    // Do not start optional reads or publish any sample from this grant.
                    continue
                }
                if matches!(result,Err(FirebirdPollError::Backoff)) {
                    local.record_sync("READ_FAILED");
                } else {
                let read_ok=result.as_ref().is_ok_and(|data|data["machines"].as_array().is_some_and(|a|!a.is_empty()));
                TEL_FB_ELAPSED_MS.store(elapsed.as_millis().min(i64::MAX as u128) as i64,Ordering::Relaxed);
                TEL_FB_OK.store(if read_ok{2}else{1},Ordering::Relaxed);
                traffic::firebird("production",elapsed,read_ok);
                firebird_link::observe(&[FbEvent::Realtime{elapsed,ok:read_ok}]);
                observe_health(lease.epoch,HealthChannel::Production,read_ok);
                if polling.observe(elapsed,read_ok){
                    local.set_poll_interval(polling.production_seconds());
                    println!("FIREBIRD_ADAPTIVE interval={}s elapsed={}ms success={}",polling.production_seconds(),elapsed.as_millis(),read_ok);
                }
                match result {
                    Ok(mut data) => {
                        if data["machines"].as_array().is_none_or(|a| a.is_empty()) {
                            local.record_sync("READ_EMPTY");
                            eprintln!("MICS_READ_EMPTY: refused to overwrite current data");
                        } else {
                            production_ready=true;
                            let hash = format!("{:x}", Sha256::digest(serde_json::to_vec(&data).unwrap_or_default()));
                            let sampled_monotonic_at=std::time::Instant::now();
                            let now = Utc::now();
                            let now_rfc3339 = now.to_rfc3339();
                            let now_ms = now.timestamp_millis();
                            if hash != previous_hash {
                                data["sampled_at"] = json!(now_rfc3339.clone());
                                match local.update(data.clone()){
                                    Ok(())=>previous_hash=hash,
                                    Err(e)=>eprintln!("LOCAL_SNAPSHOT_FAILED {e}"),
                                }
                            }
                            let machines_slice=data["machines"].as_array().cloned().unwrap_or_default();
                            if read_grant.valid(&c.agent_id) && !core_drain_requested(){
                                submit_cloud_job(&cloud_jobs,CloudJob{lease:read_grant,machines:machines_slice,sampled_at:now_rfc3339,now_ms,sampled_monotonic_at});
                            } else {
                                firebird_conn.release();clear_cloud_job(&cloud_jobs);schedule_uploads.set_epoch(0);
                            }
                        }
                    }
                    Err(e) => {local.record_sync("READ_FAILED");eprintln!("MICS_READ_FAILED {e}");},
                }
                } // actual read attempt (not backoff)
                } // production_due
                if health(|h|h.reason(std::time::Instant::now())).is_some(){continue}
                if core_drain_requested(){
                    clear_cloud_job(&cloud_jobs);schedule_uploads.set_epoch(0);
                    firebird_conn.release();return Ok(())
                }
                let mut schedule_ran=false;
                if schedule_due&&schedule_budget.allow(std::time::Instant::now(),last_data_poll,polling.production_seconds(),production_ready){
                    // A valid coordinator lease is required before opening Firebird
                    // even for the local-only schedule cache.
                    match acquire(&c,&coordinator_token){
                        Ok(Some(grant)) if grant.epoch==lease.epoch=>{
                            let started=std::time::Instant::now();
                            schedule_ran=true;
                            let materials=materials::schedule_material_profiles();
                            let result=firebird_cycle(&mut firebird_conn,&c,&db_password,&grant,false,
                                |db|schedule::collect_from_db(db,&materials));
                            let elapsed=started.elapsed();
                            schedule_budget.finish(elapsed);
                            if !matches!(result,Err(FirebirdPollError::Backoff|FirebirdPollError::Fenced)) {
                                traffic::firebird("schedule",elapsed,result.is_ok());
                                observe_health(grant.epoch,HealthChannel::ScheduleRead,result.is_ok());
                            }
                            // Slow schedule reads do not represent the fast production query.
                            match result{
                                Ok(cache) if grant.valid(&c.agent_id)=>{
                                    schedule_polled_at=Some(std::time::Instant::now());
                                    println!("SCHEDULE_READ_OK");
                                    // Fenced upload; retain cache and retry on later reads.
                                    match acquire(&c,&coordinator_token) {
                                        Ok(Some(upload_lease)) if upload_lease.epoch==lease.epoch=>{
                                            schedule_uploads.submit(upload_lease,cache);
                                        },
                                        _=>{
                                            firebird_conn.release();clear_cloud_job(&cloud_jobs);schedule_uploads.set_epoch(0);
                                            eprintln!("MICS_SCHEDULE_LEASE_LOST");continue
                                        }
                                    }
                                },
                                Ok(_)|Err(FirebirdPollError::Fenced)=>{
                                    firebird_conn.release();clear_cloud_job(&cloud_jobs);schedule_uploads.set_epoch(0);
                                    schedule_polled_at=Some(std::time::Instant::now());
                                    eprintln!("LOCAL_SCHEDULE_LEASE_EXPIRED");continue
                                },
                                Err(FirebirdPollError::Backoff)=>{},
                                Err(e)=>{schedule_polled_at=Some(std::time::Instant::now());eprintln!("LOCAL_SCHEDULE_FAILED {e}");}
                            }
                        }
                        _=>{
                            firebird_conn.release();clear_cloud_job(&cloud_jobs);schedule_uploads.set_epoch(0);
                            continue
                        }
                    }
                }
                if core_drain_requested(){
                    clear_cloud_job(&cloud_jobs);schedule_uploads.set_epoch(0);
                    firebird_conn.release();return Ok(())
                }
                if health(|h|h.reason(std::time::Instant::now())).is_some(){continue}
                if material_due && !schedule_ran
                    && material_budget.allow(std::time::Instant::now(),last_data_poll,polling.production_seconds(),production_ready){
                    match acquire(&c,&coordinator_token) {
                    Ok(Some(grant)) if grant.epoch==lease.epoch=>{
                    let started=std::time::Instant::now();
                    let result=firebird_cycle(&mut firebird_conn,&c,&db_password,&grant,false,|db|materials::read_catalog(db));
                    if matches!(result,Err(FirebirdPollError::Fenced)) || !grant.valid(&c.agent_id) {
                        firebird_conn.release();clear_cloud_job(&cloud_jobs);schedule_uploads.set_epoch(0);
                        continue
                    }
                    if !matches!(result,Err(FirebirdPollError::Backoff)) {
                    materials_polled_at=Some(std::time::Instant::now());
                    let result=result.map_err(|err|err.to_string()).and_then(materials::publish_catalog);
                    let elapsed=started.elapsed();
                    material_budget.finish(elapsed);
                    traffic::firebird("materials",elapsed,result.is_ok());
                    // The daily full material query is not representative of fast production reads.
                    // Failures or very slow reads still trigger load protection.
                    // Material refresh has its own retry cadence; do not throttle production.
                    match result{
                        Ok(n)=>{
                            materials_sync_failed=false;
                            println!("MATERIAL_LOCAL_ONLY_OK mapped_products={n}; no Turso upload");
                        },
                        Err(e)=>{
                            materials_sync_failed=true;
                            eprintln!("MATERIAL_LOCAL_SYNC_FAILED {e}");
                        }
                    }
                    } // actual attempt
                    }
                    _=>{
                        firebird_conn.release();clear_cloud_job(&cloud_jobs);schedule_uploads.set_epoch(0);
                        continue
                    }
                    }
                }
                local.set_poll_interval(polling.production_seconds());
                TEL_POLL_SECONDS.store(polling.production_seconds(),Ordering::Relaxed);
                // UI reports the next local data update, not a lease renewal.
                next_data_wait=remaining_poll_seconds(last_data_poll,polling.production_seconds())
                    .min(remaining_poll_seconds(schedule_polled_at,polling.schedule_seconds(sched_cfg_sec)));
                next_wait=next_data_wait.min(lease_wait_seconds());
            }
            Ok(None) => {
                set_health_epoch(0);
                production_ready=false;ready_epoch=0;
                let cooling=health(|h|h.cooldown(std::time::Instant::now())).is_some();
                local.set_mode(if cooling{"COOLDOWN"}else{"STANDBY"});
                TEL_MODE.store(if cooling{5}else{2},Ordering::Relaxed);
                local.set_poll_interval(standby_cfg_sec);
                TEL_POLL_SECONDS.store(standby_cfg_sec,Ordering::Relaxed);
                firebird_conn.release();
                previous_hash.clear();
                clear_cloud_job(&cloud_jobs);
                schedule_uploads.set_epoch(0);
                schedule_polled_at=None;last_data_poll=None;
                if last_mirror.map(|t|t.elapsed()>=Duration::from_secs(standby_cfg_sec)).unwrap_or(true){
                    last_mirror=Some(std::time::Instant::now());
                    let full=polling::due(last_mirror_schedule,STANDBY_SCHEDULE_SECONDS);
                    match mirror::refresh(&c,&sync_token,&local,!full){
                        Ok(())=>{if full{last_mirror_schedule=Some(std::time::Instant::now());}},
                        Err(e)=>eprintln!("STANDBY_LOCAL_MIRROR_FAILED {e}"),
                    }
                }
                next_data_wait=remaining_poll_seconds(last_mirror,standby_cfg_sec);
                // Keep the lease election cadence independent of mirror downloads.
                next_wait=lease_wait_seconds().min(next_data_wait);
            }
            Err(e) => { set_health_epoch(0);production_ready=false;ready_epoch=0;local.set_mode("OFFLINE"); TEL_MODE.store(4,Ordering::Relaxed); firebird_conn.release(); previous_hash.clear(); clear_cloud_job(&cloud_jobs); schedule_uploads.set_epoch(0); schedule_polled_at=None; last_data_poll=None; last_mirror=None; last_mirror_schedule=None; next_wait=next_wait.min(5); eprintln!("{e}"); }
        }
        local.schedule_next_poll(Some(next_data_wait));
        thread::sleep(Duration::from_secs(next_wait));
    }
}
fn test_connection(c:&Config)->Result<(),String>{
    // Safe connectivity test: TCP reachability only, never authenticates to
    // Firebird and never runs SQL or acquires a failover lease.
    if c.host.is_empty()||c.port==0{return Err("Firebird host/port not configured".into())}
    let addr=format!("{}:{}",c.host,c.port);
    let addresses=addr.to_socket_addrs().map_err(|e|format!("Firebird DNS error: {e}"))?;
    let mut ok=false;
    for address in addresses {
        if TcpStream::connect_timeout(&address,Duration::from_secs(3)).is_ok(){ok=true;break}
    }
    if !ok{return Err("Firebird TCP connectivity FAILED (no database login attempted)".into())}
    println!("FIREBIRD_TCP_OK (no SQL executed)");
    if c.coordinator_url.is_empty(){
        return Err("Coordinator URL missing: cannot register this PC in D1".into())
    }
    let health=format!("{}/health",c.coordinator_url.trim_end_matches('/'));
    let response=traffic::http("health",true,||client().get(&health).call()).map_err(|e|format!("COORDINATOR_HTTP_FAILED {e}"))?;
    let result:Value=response.into_json().map_err(|e|format!("COORDINATOR_BAD_RESPONSE {e}"))?;
    if result["service"]!="mics-failover"||result["ok"]!=true{return Err("Coordinator health response is invalid".into())}
    println!("COORDINATOR_HTTP_OK; enabled={}",result["enabled"]);
    // Identify this exact installation in Cloudflare D1 via the authenticated
    // Coordinator /presence endpoint. No Firebird SQL or lease is requested.
    if c.agent_id.len()<3 || c.agent_id.len()>100
        || !c.agent_id.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b)) {
        return Err("Invalid Agent ID: set a unique ID on each PC".into())
    }
    #[cfg(windows)]
    let coordinator_token=credentials::load()
        .map_err(|e|format!("D1 registration requires saved DPAPI Coordinator Token: {e}"))?
        .coordinator_token;
    #[cfg(not(windows))]
    let coordinator_token=secret("MICS_COORDINATOR_TOKEN")?;
    if coordinator_token.is_empty(){return Err("Coordinator Token is missing; D1 registration not attempted".into())}
    presence(c,&coordinator_token,None).map_err(|e|format!("D1_PRESENCE_FAILED: {e}"))?;
    println!("D1_PRESENCE_OK agent_id={} display_name={}",
        c.agent_id,if c.display_name.is_empty(){&c.agent_id}else{&c.display_name});
    println!("NOTE: Each PC MUST have its own unique agent_id in mics.ini.");
    Ok(())
}

fn sql_read_only(sql: &str) -> Result<String,String> {
    let sql=sql.trim().trim_end_matches(';').trim();
    if sql.is_empty() || sql.contains(';') {return Err("Only one SELECT statement is allowed".into())}
    if sql.contains("--") || sql.contains("/*") {return Err("SQL comments are not supported".into())}
    let normalized: String = sql.split_whitespace().collect::<Vec<_>>().join(" ").to_ascii_uppercase();
    if !(normalized.starts_with("SELECT ") || normalized.starts_with("SELECT(") || normalized.starts_with("WITH ")) {
        return Err("Read-only SELECT/WITH queries only".into())
    }
    let tokens: Vec<&str> = normalized.split(|c: char| !c.is_ascii_alphanumeric() && c != '_').filter(|t| !t.is_empty()).collect();
    for word in ["INSERT","UPDATE","DELETE","DROP","ALTER","CREATE","EXECUTE","MERGE","GRANT","REVOKE","INTO","UNION"] {
        if tokens.contains(&word) {return Err("Unsafe SQL keyword rejected".into())}
    }
    if tokens.windows(2).any(|w| w == ["FOR","UPDATE"]) {return Err("Unsafe SQL keyword rejected".into())}
    Ok(sql.to_string())
}
fn inspect_database(c:&Config, password:&str, sql:Option<&str>) -> Result<String,String> {
    let mut b=rsfbclient::builder_pure_rust();
    b.host(&c.host).port(c.port).db_name(&c.database).user(&c.user).pass(password);
    b.with_transaction(|tr| tr.read_only().no_wait());
    let mut db=b.connect().map_err(|e|e.to_string())?;
    let export_dir=env::current_exe().map_err(|e|e.to_string())?
        .parent().ok_or("Missing EXE directory")?.join("database-export");
    fs::create_dir_all(&export_dir).map_err(|e|e.to_string())?;
    let mut report=String::new();
    let tables:Vec<String>=if let Some(statement)=sql {
        // Wrap user SELECT in a row limit; only return text representation.
        let checked=sql_read_only(statement)?;
        let limited=format!("SELECT FIRST 10 * FROM ({checked}) Q");
        let cols:Vec<(String,)> = db.query(
            "SELECT TRIM(RF.RDB$FIELD_NAME) FROM RDB$RELATION_FIELDS RF WHERE RF.RDB$RELATION_NAME = 'SCHEDULE' ORDER BY RF.RDB$FIELD_POSITION", ()
        ).unwrap_or_default();
        let _=cols;
        // Arbitrary projections are not safely decodable without runtime column typing.
        // Use Firebird's SQL engine to validate the statement and report query errors.
        let rows:Vec<(String,)> = db.query(&format!("SELECT FIRST 10 CAST(Q.ENTRYNO AS VARCHAR(255)) FROM ({checked}) Q"), ())
            .map_err(|e|format!("Query needs an ENTRYNO column for preview: {e}"))?;
        report=rows.into_iter().map(|r|r.0).collect::<Vec<_>>().join("\n");
        let _=limited;
        Vec::new()
    } else {
        let rows:Vec<(String,)>=db.query("SELECT TRIM(RDB$RELATION_NAME) FROM RDB$RELATIONS WHERE COALESCE(RDB$SYSTEM_FLAG,0)=0 AND RDB$VIEW_BLR IS NULL ORDER BY RDB$RELATION_NAME",())
            .map_err(|e|e.to_string())?;
        rows.into_iter().map(|r|r.0).collect()
    };
    let mut exported=0;
    let format_value = |val: rsfbclient::SqlType| -> String {
        match val {
            rsfbclient::SqlType::Text(t) => t,
            rsfbclient::SqlType::Integer(i) => i.to_string(),
            rsfbclient::SqlType::Int128(i) => i.to_string(),
            rsfbclient::SqlType::Floating(f) => f.to_string(),
            rsfbclient::SqlType::Timestamp(ts) => ts.to_string(),
            rsfbclient::SqlType::Boolean(b) => b.to_string(),
            rsfbclient::SqlType::Binary(bytes) => String::from_utf8(bytes)
                .unwrap_or_else(|e| format!("<BLOB: {} bytes>", e.into_bytes().len())),
            rsfbclient::SqlType::Null => String::new(),
        }
    };
    let csv_escape=|s:&str|format!("\"{}\"",s.replace('"',"\"\""));
    for table in tables {
        if !table.bytes().all(|x|x.is_ascii_alphanumeric()||x==b'_') {continue}
        // Query all columns together in one statement so rows stay aligned and
        // non-string/BLOB/long columns are decoded without VARCHAR(255) truncation.
        let query=format!("SELECT FIRST 10 * FROM \"{table}\"");
        let rows:Vec<rsfbclient::Row>=match db.query(&query,()) {
            Ok(r)=>r,
            Err(e)=>{report.push_str(&format!("{table}：取得できませんでした。\n"));continue}
        };
        if rows.is_empty(){continue}
        let names:Vec<String>=rows[0].cols.iter().map(|c|c.name.to_string()).collect();
        // Prepend UTF-8 BOM so Excel on Windows opens Japanese/Vietnamese CSVs with correct encoding.
        let mut out=String::from("\u{FEFF}");
        out.push_str(&names.iter().map(|s|csv_escape(s)).collect::<Vec<_>>().join(","));
        out.push('\n');
        for row in rows {
            let line=row.cols.into_iter().map(|c|csv_escape(&format_value(c.value))).collect::<Vec<_>>().join(",");
            out.push_str(&line);
            out.push('\n');
        }
        fs::write(export_dir.join(format!("{table}.csv")),out).map_err(|e|e.to_string())?;
        exported+=1;
    }
    if sql.is_none(){report.push_str(&format!("{exported} 件のテーブルを保存しました。保存先：{}",export_dir.display()));}
    Ok(report)
}

// Candidate starts under the actual supervisor token and installed A/B path.
// No config, lock, credentials, local listener, presence or Firebird until released.
#[cfg(windows)]
fn await_core_start_gate()->Result<(),String>{
    let Some(token)=env::var_os("MICS_CORE_START_GATE") else{return Ok(())};
    let token=token.to_str().ok_or("Invalid Core gate")?;
    if env::var_os("MICS_SUPERVISED").is_none()||env::args().len()!=1||
       token.is_empty()||token.len()>96||!token.bytes().all(|b|b.is_ascii_digit()||b==b'-'){
        return Err("Invalid Core start gate".into())
    }
    let ready=core_data_path(&format!("core-gate-{token}.ready")).ok_or("Missing Core data path")?;
    let permit=core_data_path(&format!("core-gate-{token}.go")).ok_or("Missing Core data path")?;
    use std::io::Write;
    let mut file=fs::OpenOptions::new().write(true).create_new(true).open(&ready).map_err(|e|e.to_string())?;
    write!(file,"{}:{}",std::process::id(),env!("CARGO_PKG_VERSION")).map_err(|e|e.to_string())?;
    file.sync_all().map_err(|e|e.to_string())?;drop(file);
    let start=std::time::Instant::now();
    while start.elapsed()<Duration::from_secs(180){
        if fs::read_to_string(&permit).ok().as_deref()==Some(std::process::id().to_string().as_str()){
            let _=fs::remove_file(&ready);let _=fs::remove_file(&permit);return Ok(())
        }
        thread::sleep(Duration::from_millis(100));
    }
    let _=fs::remove_file(&ready);
    Err("Core start gate expired without authorization".into())
}

fn main() {
    if env::args().any(|arg|arg=="--core-version"){println!("{}",env!("CARGO_PKG_VERSION"));return}
    #[cfg(windows)]
    if let Err(e)=await_core_start_gate(){eprintln!("{e}");std::process::exit(1)}
    #[cfg(windows)]
    let _core_lock=if env::args().len()==1 {
        use std::os::windows::fs::OpenOptionsExt;
        if env::var_os("MICS_SUPERVISED").is_none(){eprintln!("Start mics-only.exe instead");std::process::exit(1)}
        let path=core_data_path("core-process.lock").expect("Core data directory");
        if let Some(parent)=path.parent(){let _=fs::create_dir_all(parent);}
        match fs::OpenOptions::new().read(true).write(true).create(true).share_mode(0).open(path){
            Ok(f)=>Some(f),Err(_)=>{eprintln!("Another Core already owns the installation");std::process::exit(1)}
        }
    }else{None};
    let result = Config::load().and_then(|c| {
        if env::args().any(|arg|arg=="--sql-query") {
            let file=env::args().skip_while(|x|x!="--sql-query").nth(1).ok_or("SQL file missing")?;
            let sql=fs::read_to_string(file).map_err(|e|e.to_string())?;
            #[cfg(windows)] let password=credentials::load().map_err(|e|e.to_string())?.db_password;
            #[cfg(not(windows))] let password=secret("MICS_DB_PASSWORD")?;
            println!("{}",inspect_database(&c,&password,Some(&sql))?);Ok(())
        } else if env::args().any(|arg|arg=="--dump-tables") {
            #[cfg(windows)] let password=credentials::load().map_err(|e|e.to_string())?.db_password;
            #[cfg(not(windows))] let password=secret("MICS_DB_PASSWORD")?;
            println!("{}",inspect_database(&c,&password,None)?);Ok(())
        } else if env::args().any(|arg| arg == "--test-connection") {
            test_connection(&c)
        } else if env::args().any(|arg| arg == "--check-config") {
            println!("Configuration syntax OK; credentials/network not checked");
            Ok(())
        } else {run(c)}
    });
    if let Err(e) = result {eprintln!("{e}");std::process::exit(1)}
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn denied_lease_is_not_valid() {
        let l = Lease {granted:false, epoch:1, lease_token:"a".repeat(32), expires_at:"2099-01-01T00:00:00Z".into(), retry_after_ms:0};
        assert!(!l.valid("backup"));
    }
    #[test] fn empty_lease_is_not_valid() {
        let l = Lease {granted:true, epoch:1, lease_token:"".into(), expires_at:"2099-01-01T00:00:00Z".into(), retry_after_ms:0};
        assert!(!l.valid("backup"));
    }
    #[test] fn realtime_queue_expiry_survives_a_backwards_wall_clock_jump(){
        let at=std::time::Instant::now();
        assert!(realtime_job_fresh(30_000,at,31_000,at+Duration::from_secs(1)));
        assert!(realtime_job_fresh(30_000,at,45_000,at+Duration::from_secs(15)));
        assert!(!realtime_job_fresh(30_000,at,29_000,at+Duration::from_millis(15_001)));
        assert!(!realtime_job_fresh(30_000,at,45_001,at+Duration::from_secs(1)));
    }
    #[test] fn schedule_worker_queue_is_bounded_and_submission_never_waits_for_network(){
        let (tx,rx)=std::sync::mpsc::sync_channel::<ScheduleJob>(1);
        let uploads=ScheduleUploads{tx,active_epoch:std::sync::Arc::new(AtomicU64::new(0))};
        let lease=Lease{granted:true,epoch:8,lease_token:"a".repeat(32),expires_at:"2099-01-01T00:00:00Z".into(),retry_after_ms:0};
        uploads.set_epoch(8);
        uploads.submit(lease.clone(),json!({"rows":[1]}));
        uploads.submit(lease,json!({"rows":[2]}));
        let job=rx.try_recv().unwrap();
        assert_eq!(job.cache["rows"],json!([1]));
        assert!(rx.try_recv().is_err());
        uploads.set_epoch(0);
        assert_ne!(uploads.active_epoch.load(Ordering::Acquire),job.lease.epoch);
    }
    #[test] fn stopped_realtime_samples_refresh_without_extra_persist_writes(){
        let stopped=json!({"machine_no":5,"status_code":"300","qty_ok":10,"qty_ng":0,"qty_remaining":100});
        let running=json!({"machine_no":6,"status_code":"200","qty_ok":10,"qty_ng":0,"qty_remaining":100});
        let rows=vec![stopped,running];
        let baseline=realtime_changed_machines(&rows,&BTreeMap::new(),100_000).into_iter().map(|(no,b,_)|(no,b)).collect();
        assert!(realtime_changed_machines(&rows,&baseline,105_000).is_empty());
        let refresh=realtime_changed_machines(&rows,&baseline,110_000);
        assert_eq!(refresh.len(),1);
        assert_eq!(refresh[0].0,5);
        assert!(changed_cloud_machines(&rows,&baseline,110_000).is_empty());
    }
    #[test] fn critical_change_detection_filters_shot_counter_noise() {
        let m1 = json!({
            "machine_no": 8, "order_no": "ORD-1", "status_code": "200",
            "product_name": "PROD-A", "mold_no": "M-01", "mold_name": "MOLD-A",
            "qty_plan": 1000, "qty_ok": 120, "qty_ng": 1, "qty_remaining": 880,
            "cycle_seconds": 20.0, "pick_qty": 4.0, "staff_name": "SATO", "scheduled_end_at": null
        });
        let t0 = 1_700_000_000_000i64;
        let mut state = BTreeMap::new();
        let initial = changed_cloud_machines(std::slice::from_ref(&m1), &state, t0);
        assert_eq!(initial.len(), 1);
        for (no, base, _) in initial { state.insert(no, base); }

        // After 20s (1 cycle of 20s * 4 pick_qty = +4 pieces), real qty_ok=124 matches Web prediction => 0 cloud writes.
        let mut m1_on_pace = m1.clone();
        m1_on_pace["qty_ok"] = json!(124);
        m1_on_pace["qty_remaining"] = json!(876);
        m1_on_pace["cycle_seconds"] = json!(20.1);
        assert!(changed_cloud_machines(&[m1_on_pace], &state, t0 + 20_000).is_empty());

        // If real qty_ok drifts from Web prediction by >= 2 shots (>= 8 pieces) at t0 + 60s, sync real qty immediately!
        let mut m1_drifted = m1.clone();
        m1_drifted["qty_ok"] = json!(120); // Machine stalled without changing status yet (Web predicted 132)
        m1_drifted["qty_remaining"] = json!(880);
        assert_eq!(changed_cloud_machines(&[m1_drifted], &state, t0 + 60_000).len(), 1);

        // Status, mold, order/product, or NG change MUST trigger an immediate cloud write.
        let mut m1_status_change = m1.clone();
        m1_status_change["status_code"] = json!("100");
        assert_eq!(changed_cloud_machines(&[m1_status_change], &state, t0 + 5_000).len(), 1);

        let mut m1_mold_change = m1.clone();
        m1_mold_change["mold_no"] = json!("M-02");
        assert_eq!(changed_cloud_machines(&[m1_mold_change], &state, t0 + 5_000).len(), 1);

        let mut m1_order_change = m1.clone();
        m1_order_change["order_no"] = json!("ORD-2");
        assert_eq!(changed_cloud_machines(&[m1_order_change], &state, t0 + 5_000).len(), 1);
    }
}

#[cfg(test)]
mod polling_interval_tests {
    use super::*;
    use std::time::Instant;
    #[test]
    fn active_and_standby_refresh_targets() {
        assert_eq!(ACTIVE_SCHEDULE_SECONDS,20);
        assert_eq!(STANDBY_MIRROR_SECONDS,10);
        assert_eq!(STANDBY_SCHEDULE_SECONDS,100);
        assert_eq!(remaining_poll_seconds(None,20),1);
        assert_eq!(remaining_poll_seconds(Some(Instant::now()-Duration::from_secs(10)),20),10);
        assert_eq!(remaining_poll_seconds(Some(Instant::now()-Duration::from_secs(80)),100),20);
        assert_eq!(remaining_poll_seconds(Some(Instant::now()-Duration::from_secs(101)),100),1);
    }
}

#[cfg(test)]
mod presence_retry_tests{
 use super::*;
 #[test] fn healthy_heartbeat_keeps_existing_rate_and_failure_retries_quickly(){assert_eq!(presence_delay(true),60);assert_eq!(presence_delay(false),5);}
}
