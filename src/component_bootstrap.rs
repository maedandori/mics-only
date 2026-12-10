//! Automatic component convergence from any supported supervisor, after Core promotion.
//! The Windows Task Scheduler launches the installer outside the Launcher's
//! kill-on-close Job Object; no elevation, no persistent task or service.
use std::{fs,path::{Path,PathBuf},process::{Command,Stdio},os::windows::process::CommandExt,time::{Duration,SystemTime}};
use serde_json::Value;
use std::os::windows::fs::MetadataExt;
const HELPER:&str=include_str!("../scripts/component-update.ps1");
const START:&str=include_str!("../scripts/component-bootstrap-start.ps1");
fn read(p:&Path)->Value{fs::read(p).ok().and_then(|b|serde_json::from_slice(&b).ok()).unwrap_or_default()}
fn root()->Option<PathBuf>{std::env::current_exe().ok()?.parent().map(Path::to_owned)}
fn version(v:&str)->Option<(u32,u32,u32)>{
 let mut p=v.split('.');let t=(p.next()?.parse().ok()?,p.next()?.parse().ok()?,p.next()?.parse().ok()?);if p.next().is_some(){None}else{Some(t)}
}
fn supported(v:&str)->bool{version(v).is_some_and(|v|v>=(1,0,2))}
fn legacy()->bool{std::env::var("MICS_LAUNCHER_VERSION").ok().as_deref()==Some("1.0.2")&&std::env::var_os("MICS_SUPERVISED").is_some()}
fn needs_components(launcher:&str,settings:Option<&str>,core:&str)->bool{
 version(launcher).is_some_and(|v|v<(1,0,5))||settings.and_then(version).zip(version(core)).map_or(true,|(installed,target)|installed<target)
}
fn ready(s:&Value,ack:&Value,pid:u32,version:&str,now:i64)->bool{
 s["launcher_version"].as_str().is_some_and(supported)&&s["phase"]=="RUNNING"&&s["both_cores_synced"]==true
 &&s["core_a_version"].as_str()==Some(version)&&s["core_b_version"].as_str()==Some(version)
 &&ack["pid"].as_u64()==Some(pid as u64)&&ack["version"].as_str()==Some(version)&&ack["ack"]==true
 &&ack["ack_at_ms"].as_i64().is_some_and(|t|(0..=150_000).contains(&now.saturating_sub(t)))
}
pub fn maybe_start(){
 let Ok(launcher)=std::env::var("MICS_LAUNCHER_VERSION")else{return};
 if !supported(&launcher)||std::env::var_os("MICS_SUPERVISED").is_none()||super::core_trial_pending(){return}
 let Some(root)=root()else{return};let data=root.join("data");
 let core=env!("CARGO_PKG_VERSION");
 let settings=super::component_inventory::settings_version(root.join("mics-only-settings.exe"));
 if !needs_components(&launcher,settings.as_deref(),core){return}
 // A successful verified bundle can also identify an EXE without version metadata.
 let receipt=read(&data.join("component-auto-completed.json"));
 if receipt["core_version"].as_str()==Some(core)&&receipt["launcher_version"].as_str()==Some(launcher.as_str())
 &&settings.is_none()&&fs::metadata(root.join("mics-only-settings.exe")).ok().is_some_and(|m|
 receipt["settings_size"].as_u64()==Some(m.len())&&receipt["settings_modified_filetime"].as_u64()==Some(m.last_write_time())){return}
 if !ready(&read(&data.join("launcher-status.json")),&read(&data.join("migration-presence.json")),std::process::id(),env!("CARGO_PKG_VERSION"),chrono::Utc::now().timestamp_millis()){return}
 let retry=data.join(format!("component-bootstrap-attempt-{core}"));
 if fs::metadata(&retry).and_then(|m|m.modified()).ok().and_then(|t|SystemTime::now().duration_since(t).ok()).is_some_and(|d|d<Duration::from_secs(600)){return}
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
 #[test]fn modern_launcher_does_not_skip_old_settings(){
  assert!(needs_components("1.0.3",Some("0.2.87"),"0.2.88"));
  assert!(needs_components("1.0.4",Some("0.2.87"),"0.2.88"));
  assert!(needs_components("1.0.2",Some("0.2.88"),"0.2.88"));
  assert!(needs_components("1.0.4",Some("0.2.88"),"0.2.88"));
   assert!(!needs_components("1.0.5",Some("0.2.88"),"0.2.88"));
  assert!(!needs_components("1.0.5",Some("0.2.89"),"0.2.88"));
 }
 #[test]fn waits_for_convergence_and_fresh_own_ack(){
  let mut s=serde_json::json!({"launcher_version":"1.0.2","phase":"RUNNING","both_cores_synced":true,"core_a_version":"0.2.86","core_b_version":"0.2.86"});
  let ack=serde_json::json!({"pid":12,"version":"0.2.86","ack":true,"ack_at_ms":1000});
  assert!(ready(&s,&ack,12,"0.2.86",2000));
  assert!(!ready(&s,&ack,13,"0.2.86",2000));
  assert!(!ready(&s,&ack,12,"0.2.86",152000));
  s["launcher_version"]="1.0.3".into();assert!(ready(&s,&ack,12,"0.2.86",2000));
  s["launcher_version"]="1.0.4".into();assert!(ready(&s,&ack,12,"0.2.86",2000));
  s["both_cores_synced"]=false.into();assert!(!ready(&s,&ack,12,"0.2.86",2000));
 }
}
