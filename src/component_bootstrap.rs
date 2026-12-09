//! One-time bridge from ml1.0.2, invoked only by a promoted, synchronized Core.
//! The Windows Task Scheduler launches the installer outside the Launcher's
//! kill-on-close Job Object; no elevation, no persistent task or service.
use std::{fs,path::{Path,PathBuf},process::{Command,Stdio},os::windows::process::CommandExt,time::{Duration,SystemTime}};
use serde_json::Value;
const HELPER:&str=include_str!("../scripts/component-update.ps1");
const START:&str=include_str!("../scripts/component-bootstrap-start.ps1");
fn read(p:&Path)->Value{fs::read(p).ok().and_then(|b|serde_json::from_slice(&b).ok()).unwrap_or_default()}
fn root()->Option<PathBuf>{std::env::current_exe().ok()?.parent().map(Path::to_owned)}
fn legacy()->bool{std::env::var("MICS_LAUNCHER_VERSION").ok().as_deref()==Some("1.0.2")&&std::env::var_os("MICS_SUPERVISED").is_some()}
fn ready(s:&Value,ack:&Value,pid:u32,version:&str,now:i64)->bool{
 s["launcher_version"]=="1.0.2"&&s["phase"]=="RUNNING"&&s["both_cores_synced"]==true
 &&s["core_a_version"].as_str()==Some(version)&&s["core_b_version"].as_str()==Some(version)
 &&ack["pid"].as_u64()==Some(pid as u64)&&ack["version"].as_str()==Some(version)&&ack["ack"]==true
 &&ack["ack_at_ms"].as_i64().is_some_and(|t|(0..=150_000).contains(&now.saturating_sub(t)))
}
pub fn maybe_start(){
 if !legacy()||super::core_trial_pending(){return}
 let Some(root)=root()else{return};let data=root.join("data");
 if !ready(&read(&data.join("launcher-status.json")),&read(&data.join("migration-presence.json")),std::process::id(),env!("CARGO_PKG_VERSION"),chrono::Utc::now().timestamp_millis()){return}
 let retry=data.join("component-bootstrap-attempt");
 if fs::metadata(&retry).and_then(|m|m.modified()).ok().and_then(|t|SystemTime::now().duration_since(t).ok()).is_some_and(|d|d<Duration::from_secs(3600)){return}
 if fs::write(&retry,b"attempt").is_err(){return}
 let id=format!("{}-{}",std::process::id(),chrono::Utc::now().timestamp_nanos_opt().unwrap_or_default());
 let helper=data.join(format!("component-helper-{id}.ps1"));
 let start=data.join(format!("component-bootstrap-{id}.ps1"));
 if fs::write(&helper,HELPER).is_err(){return}
 if fs::write(&start,START).is_err(){let _=fs::remove_file(&helper);return}
 if Command::new("powershell.exe").args(["-NoProfile","-NonInteractive","-ExecutionPolicy","Bypass","-File"]).arg(&start)
   .arg("-Root").arg(&root).arg("-Id").arg(&id).arg("-CorePid").arg(std::process::id().to_string()).arg("-CoreVersion").arg(env!("CARGO_PKG_VERSION"))
   .creation_flags(0x08000000).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().is_err(){
   let _=fs::remove_file(&helper);let _=fs::remove_file(&start);
 }
}
pub fn requested()->bool{
 if !legacy(){return false}
 let Some(root)=root()else{return false};
 let r=read(&root.join("data/component-bootstrap-drain.json"));
 r["core_pid"].as_u64()==Some(std::process::id() as u64)
 &&r["issued_at_ms"].as_i64().is_some_and(|t|(0..=150_000).contains(&chrono::Utc::now().timestamp_millis().saturating_sub(t)))
 &&r["id"].as_str().is_some_and(|s|!s.is_empty()&&s.len()<80&&s.bytes().all(|b|b.is_ascii_digit()||b==b'-'))
}
// Caller has already closed Firebird and fenced pending schedule uploads.
// Remain alive but never issue another Firebird query until the helper stops
// the legacy supervisor. On timeout exit and let its normal recovery restart.
pub fn quiesce(){
 let Some(root)=root()else{return};let data=root.join("data");
 let r=read(&data.join("component-bootstrap-drain.json"));
 if r["core_pid"].as_u64()!=Some(std::process::id() as u64)||!requested(){return}
 let ack=data.join("component-bootstrap-drained.json");
 if fs::write(&ack,r.to_string()).is_err(){return}
 let start=std::time::Instant::now();
 while start.elapsed()<Duration::from_secs(90)&&read(&data.join("component-bootstrap-drain.json"))==r{std::thread::sleep(Duration::from_millis(200));}
 let _=fs::remove_file(ack);
}
#[cfg(test)]
mod tests{
 use super::*;
 #[test]fn waits_for_convergence_and_fresh_own_ack(){
  let mut s=serde_json::json!({"launcher_version":"1.0.2","phase":"RUNNING","both_cores_synced":true,"core_a_version":"0.2.86","core_b_version":"0.2.86"});
  let ack=serde_json::json!({"pid":12,"version":"0.2.86","ack":true,"ack_at_ms":1000});
  assert!(ready(&s,&ack,12,"0.2.86",2000));
  assert!(!ready(&s,&ack,13,"0.2.86",2000));
  assert!(!ready(&s,&ack,12,"0.2.86",152000));
  s["both_cores_synced"]=false.into();assert!(!ready(&s,&ack,12,"0.2.86",2000));
 }
}
