//! Read-only component inventory. Uses the existing presence message, no extra
//! network request, no process restart, and never launches Settings for a probe.
use serde_json::{json,Value};
use std::{fs,path::{Path,PathBuf},process::{Command,Stdio},os::windows::process::CommandExt,sync::{Mutex,OnceLock},time::{Duration,Instant,SystemTime}};
type Signature=(u64,SystemTime);
#[derive(Default)]
struct Probe{signature:Option<Signature>,version:Option<String>,pending:bool}
static SETTINGS:OnceLock<Mutex<Probe>>=OnceLock::new();
fn signature(path:&Path)->Option<Signature>{
 let m=fs::metadata(path).ok()?;if !m.is_file(){return None}Some((m.len(),m.modified().ok()?))
}
fn semver(raw:&str)->Option<String>{
 let v=raw.trim();if v.len()>40{return None}
 let parts:Vec<_>=v.split('.').collect();
 if !(parts.len()==3||(parts.len()==4&&parts[3]=="0")){return None}
 if parts[..3].iter().any(|s|s.is_empty()||s.len()>9||!s.bytes().all(|b|b.is_ascii_digit())||(s.len()>1&&s.starts_with('0'))){return None}
 Some(parts[..3].join("."))
}
fn probe(path:&Path)->Option<String>{
 let mut child=Command::new("powershell.exe").args(["-NoProfile","-NonInteractive","-Command","$v=[Diagnostics.FileVersionInfo]::GetVersionInfo($env:MICS_SETTINGS_EXE);if($v.ProductVersion -match '^\\d+\\.\\d+\\.\\d+(\\.0)?$'){$v.ProductVersion}else{$v.FileVersion}"])
 .env("MICS_SETTINGS_EXE",path).creation_flags(0x08000000).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().ok()?;
 let start=Instant::now();
 loop{
  match child.try_wait(){
   Ok(Some(status))=>{if !status.success(){return None}let out=child.wait_with_output().ok()?;return semver(&String::from_utf8_lossy(&out.stdout))},
   Ok(None) if start.elapsed()<Duration::from_secs(10)=>std::thread::sleep(Duration::from_millis(100)),
   _=>{let _=child.kill();let _=child.wait();return None}
  }
 }
}
pub(crate) fn settings_version(path:PathBuf)->Option<String>{
 let sig=signature(&path)?;
 let cache=SETTINGS.get_or_init(||Mutex::new(Probe::default()));
 let mut g=cache.lock().ok()?;
 if g.signature==Some(sig){return g.version.clone()}
 if g.pending{return None}
 g.signature=Some(sig);g.version=None;g.pending=true;
 std::thread::spawn(move||{
  let version=probe(&path);
  if let Ok(mut g)=cache.lock(){g.version=if signature(&path)==Some(sig){version}else{g.signature=None;None};g.pending=false;}
 });
 None
}
fn read(path:&Path)->Value{fs::read(path).ok().and_then(|b|serde_json::from_slice(&b).ok()).unwrap_or_default()}
pub fn report(status:&Value,root:&Path)->Value{
 let update=read(&root.join("data/component-update-status.json"));
 json!({
  "core_a_version":status["core_a_version"],"core_b_version":status["core_b_version"],
  "core_slot":status["core_slot"],"both_cores_synced":status["both_cores_synced"],
  "settings_version":settings_version(root.join("mics-only-settings.exe")),
  "component_update_status":update["status"],"component_update_component":update["component"]
 })
}
#[cfg(test)]
mod tests{
 use super::*;
 #[test]fn actual_windows_product_version_only(){
  assert_eq!(semver("0.2.86\r\n").as_deref(),Some("0.2.86"));
  assert_eq!(semver("0.2.86.0").as_deref(),Some("0.2.86"));
  for v in ["mo0.2.86","0.2.86.1","0.02.86","garbage","0.2"]{assert!(semver(v).is_none());}
 }
}
