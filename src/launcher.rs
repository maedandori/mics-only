#![cfg_attr(windows, windows_subsystem = "windows")]
// Stable Windows supervisor. Core executables live beside the launcher so
// existing INI/DPAPI/JSON paths and the local dashboard URL remain unchanged.
#[cfg(windows)]
mod credentials;
#[cfg(any(windows,test))]
mod cleanup;
#[cfg(any(windows,test))]
mod restart_budget;
#[cfg(windows)]
mod windows {
    use super::{credentials,restart_budget::{RestartBudget,RESTART_COOLDOWN}};
    use serde::{Deserialize,Serialize};
    use serde_json::{json,Value};
    use sha2::{Digest,Sha256};
    use std::{env,fs,io::{Read,Write},path::{Path,PathBuf},process::{Child,Command,Stdio},thread,time::{Duration,Instant},sync::mpsc};
    use std::os::windows::{fs::{OpenOptionsExt,MetadataExt},io::AsRawHandle,process::CommandExt};
    use windows_sys::Win32::{Foundation::{CloseHandle,HANDLE},System::JobObjects::{CreateJobObjectW,SetInformationJobObject,AssignProcessToJobObject,JobObjectExtendedLimitInformation,JOBOBJECT_EXTENDED_LIMIT_INFORMATION,JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE}};
    const NO_WINDOW:u32=0x08000000;
    const LIMIT:u64=120_000_000;
    const ASSET:&str="MICS-Core-Windows.zip";
    const LAUNCHER_VERSION:&str="1.0.9";
    const STABLE_SECONDS:u64=300;
    #[derive(Clone,Debug,Serialize,Deserialize)]
    struct Slot { name:String, version:String }
    #[derive(Clone,Debug,Serialize,Deserialize)]
    struct State { active:Slot, previous:Option<Slot> }
    struct Staged { version:String, path:PathBuf, core_hash:[u8;32] }
    struct Job(HANDLE);
    impl Job {
        fn new()->Result<Self,String>{
            unsafe{
                let h=CreateJobObjectW(std::ptr::null(),std::ptr::null());
                if h.is_null(){return Err("CreateJobObjectW failed".into())}
                let mut info:JOBOBJECT_EXTENDED_LIMIT_INFORMATION=std::mem::zeroed();
                info.BasicLimitInformation.LimitFlags=JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
                if SetInformationJobObject(h,JobObjectExtendedLimitInformation,(&info as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),std::mem::size_of_val(&info) as u32)==0{
                    CloseHandle(h);return Err("SetInformationJobObject failed".into())
                }
                Ok(Self(h))
            }
        }
        fn attach(&self,child:&Child)->Result<(),String>{
            if unsafe{AssignProcessToJobObject(self.0,child.as_raw_handle() as HANDLE)}==0{Err("AssignProcessToJobObject failed".into())}else{Ok(())}
        }
    }
    impl Drop for Job{fn drop(&mut self){unsafe{CloseHandle(self.0);}}}
    fn err(e:impl std::fmt::Display)->String{e.to_string()}
    fn version(s:&str)->Option<(u64,u64,u64)>{
        let v:Vec<_>=s.split('.').collect();
        if v.len()!=3||v.iter().any(|p|p.is_empty()||!p.bytes().all(|b|b.is_ascii_digit())){return None}
        Some((v[0].parse().ok()?,v[1].parse().ok()?,v[2].parse().ok()?))
    }
    fn slot_path(root:&Path,name:&str)->Result<PathBuf,String>{
        if !["a","b"].contains(&name){return Err("Invalid core slot".into())}
        Ok(root.join(format!("mics-core-{name}.exe")))
    }
    fn alternate(s:&str)->&'static str{if s=="a"{"b"}else{"a"}}
    fn atomic(path:&Path,bytes:&[u8])->Result<(),String>{
        let temp=path.with_extension("tmp");
        let mut f=fs::File::create(&temp).map_err(err)?;
        f.write_all(bytes).map_err(err)?;f.sync_all().map_err(err)?;drop(f);
        fs::rename(&temp,path).map_err(err)
    }
    fn log(root:&Path,msg:&str){
        super::cleanup::bound_launcher_log(root);
        if let Ok(mut f)=fs::OpenOptions::new().create(true).append(true).open(root.join("data/launcher.log")){
            let _=writeln!(f,"{} {}",chrono::Utc::now().to_rfc3339(),msg);
        }
    }
    fn publish_status(root:&Path,state:&State,phase:&str){
        let standby=state.previous.as_ref().filter(|s|s.version==state.active.version);
        let slot_version=|name:&str|if state.active.name==name{Some(state.active.version.as_str())}else{state.previous.as_ref().filter(|s|s.name==name).map(|s|s.version.as_str())};
        let value=json!({"launcher_pid":std::process::id(),"core_a_version":slot_version("a"),"core_b_version":slot_version("b"),"both_cores_synced":standby.is_some(),"launcher_version":LAUNCHER_VERSION,"launcher_label":format!("ml{LAUNCHER_VERSION}"),"core_version":state.active.version,"core_slot":state.active.name,"previous_core_version":state.previous.as_ref().map(|s|&s.version),"phase":phase});
        let _=atomic(&root.join("data/launcher-status.json"),value.to_string().as_bytes());
    }
    fn persist(root:&Path,state:&State)->Result<(),String>{
        atomic(&root.join("data/core-state.json"),&serde_json::to_vec(state).map_err(err)?)
    }
    fn validate_slot(root:&Path,s:&Slot)->bool{version(&s.version).is_some()&&slot_path(root,&s.name).is_ok_and(|p|binary_version(&p).ok().as_deref()==Some(s.version.as_str()))}
    fn binary_version(path:&Path)->Result<String,String>{
        let mut child=Command::new(path).arg("--core-version").creation_flags(NO_WINDOW).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().map_err(err)?;
        let started=Instant::now();
        loop{
            if let Some(status)=child.try_wait().map_err(err)?{
                let mut out=String::new();
                if let Some(mut stdout)=child.stdout.take(){stdout.read_to_string(&mut out).map_err(err)?;}
                let out=out.trim().to_owned();
                return if status.success()&&version(&out).is_some(){Ok(out)}else{Err("Core version probe failed".into())}
            }
            if started.elapsed()>Duration::from_secs(10){let _=child.kill();let _=child.wait();return Err("Core version probe timed out".into())}
            thread::sleep(Duration::from_millis(100));
        }
    }
    // A stale slot version makes matching() reject the correct child every
    // 120s. Repair only an independently verified upgrade of the same slot.
    // A valid recorded rollback always takes precedence. No network or update.
    fn reconcile_slot(stored:&Slot,probe:Result<String,String>)->Option<State>{
        let actual=probe.ok()?;
        if !matches!(stored.name.as_str(),"a"|"b")
            || version(&actual)? <= version(&stored.version)? {return None}
        Some(State{active:Slot{name:stored.name.clone(),version:actual},previous:None})
    }
    fn verified_recovery(root:&Path,stored:&Slot)->Option<State>{
        let path=slot_path(root,&stored.name).ok()?;
        let meta=fs::symlink_metadata(&path).ok()?;
        if !meta.is_file() || meta.file_attributes()&0x400!=0 || meta.len()>LIMIT{return None}
        // Deny concurrent replacement while checking Authenticode and probing.
        let _guard=fs::OpenOptions::new().read(true).share_mode(1).open(&path).ok()?;
        let probe=verify_release_signature(&path).and_then(|_|binary_version(&path));
        reconcile_slot(stored,probe)
    }
    fn load_state(root:&Path)->Result<State,String>{
        let path=root.join("data/core-state.json");
        if path.is_file(){
            let s:State=serde_json::from_slice(&fs::read(path).map_err(err)?).map_err(err)?;
            if !validate_slot(root,&s.active){
                if let Some(previous)=s.previous.clone().filter(|p|validate_slot(root,p)&&p.name!=s.active.name){
                    let restored=State{active:previous,previous:None};persist(root,&restored)?;return Ok(restored)
                }
                // Keep the supervisor reachable even when both Core files
                // are missing. It can fetch a replacement from the release.
                if version(&s.active.version).is_none()||slot_path(root,&s.active.name).is_err(){return Err("Invalid stored slot metadata".into())}
                if let Some(repaired)=verified_recovery(root,&s.active){
                    persist(root,&repaired)?;
                    log(root,&format!("CORE_SLOT_VERSION_REPAIRED slot={} stored={} verified={}",s.active.name,s.active.version,repaired.active.version));
                    return Ok(repaired)
                }
                log(root,"CORE_SLOT_VERSION_UNVERIFIED");
                return Ok(State{active:s.active,previous:None})
            }
            if s.previous.as_ref().is_some_and(|p|!validate_slot(root,p)||p.name==s.active.name){
                let recovered=State{active:s.active,previous:None};persist(root,&recovered)?;return Ok(recovered)
            }
            return Ok(s)
        }
        let slot=slot_path(root,"a")?;
        let active=Slot{name:"a".into(),version:binary_version(&slot).unwrap_or_else(|_|"0.0.0".into())};
        let b=Slot{name:"b".into(),version:active.version.clone()};
        let previous=if validate_slot(root,&b)&&fs::read(&slot).ok().zip(fs::read(slot_path(root,"b")?).ok()).is_some_and(|(a,b)|Sha256::digest(a)==Sha256::digest(b)){Some(b)}else{None};
        let s=State{active,previous};
        persist(root,&s)?;Ok(s)
    }
    fn launch(root:&Path,job:&Job,slot:&Slot,trial:Option<(&str,&str)>)->Result<Child,String>{
        let mut cmd=Command::new(slot_path(root,&slot.name)?);
        cmd.current_dir(root).env("MICS_SUPERVISED","1").env("MICS_LAUNCHER_VERSION",LAUNCHER_VERSION).env_remove("MICS_TRIAL_OLD_VERSION").env_remove("MICS_TRIAL_TOKEN").env_remove("MICS_CORE_START_GATE").creation_flags(NO_WINDOW);
        if let Some((old,token))=trial{cmd.env("MICS_TRIAL_OLD_VERSION",old).env("MICS_TRIAL_TOKEN",token).env("MICS_CORE_START_GATE",token);}
        let mut child=cmd.spawn().map_err(err)?;
        if let Err(e)=job.attach(&child){let _=child.kill();let _=child.wait();return Err(e)}
        Ok(child)
    }
    fn stop(child:&mut Child)->Result<(),String>{
        if child.try_wait().map_err(err)?.is_none(){child.kill().map_err(err)?;}
        child.wait().map_err(err)?;Ok(())
    }
    fn health()->Option<Value>{
        #[cfg(feature = "launcher-ci-loopback")]
        let status_url = "http://127.0.0.1:48787/api/status";
        #[cfg(not(feature = "launcher-ci-loopback"))]
        let status_url = "http://127.0.0.1:8787/api/status";
        ureq::AgentBuilder::new().timeout(Duration::from_secs(2)).build().get(status_url).call().ok()?.into_json().ok()
    }
    fn matching(v:&Value,child:&Child,slot:&Slot)->bool{
        v["ok"]==true&&v["pid"].as_u64()==Some(child.id() as u64)&&v["version"].as_str()==Some(slot.version.as_str())
    }
    fn switch_mode(child:&Child,slot:&Slot)->Option<String>{
        let v=health()?;
        if !matching(&v,child,slot){return None}
        match v["mode"].as_str(){
            Some("STANDBY"|"MIRROR_ONLY")=>v["mode"].as_str().map(str::to_owned),
            Some("ACTIVE") if v["drain_supported"]==true=>Some("ACTIVE".into()),
            _=>None
        }
    }
    // A healthy ACTIVE Core is never forcibly killed for an update.
    // Its main loop closes Firebird and exits; the new PID obtains a fresh
    // coordinator token with the same configured agent identity.
    fn drain(root:&Path,child:&mut Child,slot:&Slot)->Result<bool,String>{
        let Some(mode)=switch_mode(child,slot) else{return Ok(false)};
        let request=root.join("data/core-drain.request");
        if mode!="ACTIVE" && !health().is_some_and(|v|matching(&v,child,slot)&&v["drain_supported"]==true){
            stop(child)?;return Ok(true)
        }
        atomic(&request,child.id().to_string().as_bytes())?;
        let start=Instant::now();
        while start.elapsed()<Duration::from_secs(120){
            if let Some(_)=child.try_wait().map_err(err)?{
                let _=fs::remove_file(&request);child.wait().map_err(err)?;return Ok(true)
            }
            thread::sleep(Duration::from_millis(250));
        }
        let _=fs::remove_file(&request);
        log(root,"CORE_DRAIN_TIMEOUT_KEEP_CURRENT");
        Ok(false)
    }
    fn recent_at(v:Option<&str>,max_age_seconds:i64)->bool{
        v.and_then(|s|chrono::DateTime::parse_from_rfc3339(s).ok())
            .is_some_and(|t|(0..=max_age_seconds).contains(&chrono::Utc::now().signed_duration_since(t.with_timezone(&chrono::Utc)).num_seconds()))
    }
    fn mode_ready(v:&Value,require_active:bool)->bool{
        match v["mode"].as_str(){
            Some("ACTIVE")=>v["firebird_ok"]==true&&v["sync_status"]=="SYNCED"&&recent_at(v["last_sync_at"].as_str(),300),
            Some("STANDBY"|"MIRROR_ONLY")=>!require_active,
            _=>false
        }
    }
    fn runtime_ready(v:&Value,child:&Child,slot:&Slot,require_active:bool)->bool{
        matching(v,child,slot)&&mode_ready(v,require_active)
    }
    fn fresh_presence(root:&Path,child:&Child,slot:&Slot)->bool{
        fs::read(root.join("data/migration-presence.json")).ok().and_then(|b|serde_json::from_slice::<Value>(&b).ok())
            .is_some_and(|v|v["ack"]==true&&v["pid"].as_u64()==Some(child.id() as u64)&&v["version"].as_str()==Some(slot.version.as_str())
                &&v["ack_at_ms"].as_i64().is_some_and(|at|(0..=150_000).contains(&chrono::Utc::now().timestamp_millis().saturating_sub(at))))
    }
    fn gate_path(root:&Path,token:&str,ext:&str)->PathBuf{
        root.join(format!("data/core-gate-{token}.{ext}"))
    }
    fn clear_gate(root:&Path,token:&str){
        for ext in ["ready","go"]{let _=fs::remove_file(gate_path(root,token,ext));}
    }
    fn gate_matches(root:&Path,child:&mut Child,slot:&Slot,token:&str)->bool{
        matches!(child.try_wait(),Ok(None))&&fs::read_to_string(gate_path(root,token,"ready")).ok().as_deref()
            ==Some(format!("{}:{}",child.id(),slot.version).as_str())
    }
    fn wait_gate(root:&Path,child:&mut Child,slot:&Slot,token:&str)->bool{
        let start=Instant::now();
        while start.elapsed()<Duration::from_secs(20){
            if !matches!(child.try_wait(),Ok(None)){return false}
            if gate_matches(root,child,slot,token){return true}
            thread::sleep(Duration::from_millis(100));
        }
        false
    }
    fn wait_trial(root:&Path,child:&mut Child,slot:&Slot,token:&str,require_active:bool)->bool{
        let started=Instant::now();
        let ack=root.join(format!("data/core-presence-{token}"));
        while started.elapsed()<Duration::from_secs(180){
            if !matches!(child.try_wait(),Ok(None)){return false}
            if health().is_some_and(|v|runtime_ready(&v,child,slot,require_active))
                &&fs::read_to_string(&ack).ok().as_deref()==Some(slot.version.as_str())
                &&started.elapsed()>=Duration::from_secs(5){return true}
            thread::sleep(Duration::from_secs(1));
        }
        false
    }
    // Download only on explicit Settings / bundle / authenticated Admin command.
    // Local crash recovery and the already authorized A/B promotion stay automatic.
    fn take_update_request(path:&Path)->bool{
        let Ok(raw)=fs::read_to_string(path) else{return false};
        if fs::remove_file(path).is_err(){return false}
        matches!(raw.trim(),"settings"|"settings-bundle"|"admin")
    }
    // Call only for the exact EXE extracted from a digest-verified official ZIP.
    // Removing this file's Zone.Identifier does not change Windows policy.
    fn unblock_verified(path:&Path,expected:&[u8;32])->Result<(),String>{
        let meta=fs::symlink_metadata(path).map_err(err)?;
        if !meta.is_file()||meta.file_attributes()&0x400!=0{return Err("Unsafe executable path".into())}
        let actual:[u8;32]=Sha256::digest(fs::read(path).map_err(err)?).into();
        if &actual!=expected{return Err("Core executable SHA256 mismatch; Internet mark retained".into())}
        let mut stream=path.as_os_str().to_os_string();stream.push(":Zone.Identifier");
        match fs::remove_file(PathBuf::from(stream)){
            Ok(())=>Ok(()),
            Err(e) if e.kind()==std::io::ErrorKind::NotFound=>Ok(()),
            Err(e)=>Err(format!("Cannot remove verified Core Internet mark: {e}")),
        }
    }
    fn verify_release_signature(path:&Path)->Result<(),String>{
        let powershell=PathBuf::from(env::var_os("SystemRoot").ok_or("SystemRoot missing")?).join("System32/WindowsPowerShell/v1.0/powershell.exe");
        let mut child=Command::new(powershell).args(["-NoProfile","-NonInteractive","-Command",r#"$ErrorActionPreference='Stop'; $sig=Get-AuthenticodeSignature -LiteralPath $env:MICS_SIGNED_EXE; if($sig.Status -ne 'Valid' -or !$sig.SignerCertificate -or $sig.SignerCertificate.Thumbprint -ne '75E0C9C6982A59BE9C4DABC725807A70CBF53DD3'){throw 'MAEDANDORI signature invalid or certificate not trusted'}"#]).env("MICS_SIGNED_EXE",path).creation_flags(NO_WINDOW).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().map_err(err)?;
        let start=Instant::now();
        loop{
            if let Some(status)=child.try_wait().map_err(err)?{return if status.success(){Ok(())}else{Err("Core signature invalid or MAEDANDORI certificate not trusted".into())}}
            if start.elapsed()>Duration::from_secs(30){let _=child.kill();let _=child.wait();return Err("Core signature verification timed out".into())}
            thread::sleep(Duration::from_millis(100));
        }
    }
    fn download(root:&Path,installed:&str,repair:bool)->Result<Option<Staged>,String>{
        let agent=ureq::AgentBuilder::new().timeout(Duration::from_secs(180)).build();
        let r:Value=agent.get("https://api.github.com/repos/maedandori/mics-only/releases/latest").set("User-Agent","mics-only-launcher").call().map_err(err)?.into_json().map_err(err)?;
        let release_tag=r["tag_name"].as_str().ok_or("Missing release version")?;
        let tag=release_tag.strip_prefix("mo").or_else(||release_tag.strip_prefix('v')).ok_or("Missing release version")?;
        let latest=version(tag).ok_or("Invalid release version")?;
        let current=version(installed).ok_or("Invalid installed version")?;
        if latest<current||(latest==current&&!repair){return Ok(None)}
        if fs::read_to_string(root.join("data/update-blocked-version.txt")).ok().is_some_and(|s|s.trim().trim_start_matches("mo").trim_start_matches('v')==tag){return Ok(None)}
        let asset=r["assets"].as_array().and_then(|a|a.iter().find(|v|v["name"]==ASSET)).ok_or("Independent Core asset missing")?;
        let url=asset["browser_download_url"].as_str().ok_or("Missing release URL")?;
        let expected_url=format!("https://github.com/maedandori/mics-only/releases/download/{release_tag}/{ASSET}");
        if url!=expected_url{return Err("Untrusted release URL".into())}
        let size=asset["size"].as_u64().filter(|s|*s>0&&*s<=LIMIT).ok_or("Invalid archive size")?;
        let digest=asset["digest"].as_str().and_then(|d|d.strip_prefix("sha256:")).filter(|d|d.len()==64&&d.bytes().all(|b|b.is_ascii_hexdigit())).ok_or("SHA256 release digest required")?;
        let path=root.join(format!("data/core-stage-{tag}"));
        if path.exists(){fs::remove_dir_all(&path).map_err(err)?}
        fs::create_dir_all(&path).map_err(err)?;
        let archive=path.join("core.zip");
        let mut f=fs::File::create(&archive).map_err(err)?;
        let mut reader=agent.get(url).set("User-Agent","mics-only-launcher").call().map_err(err)?.into_reader().take(LIMIT+1);
        let mut hash=Sha256::new();let mut total=0u64;let mut buf=[0u8;65536];
        loop{let n=reader.read(&mut buf).map_err(err)?;if n==0{break}f.write_all(&buf[..n]).map_err(err)?;hash.update(&buf[..n]);total+=n as u64;}
        f.sync_all().map_err(err)?;drop(f);
        if total!=size||!format!("{:x}",hash.finalize()).eq_ignore_ascii_case(digest){return Err("Core ZIP size/SHA256 mismatch".into())}
        let output=path.join("extracted");
        let ps_unzip="$ErrorActionPreference='Stop'; Add-Type -AssemblyName System.IO.Compression.FileSystem; $zip=[IO.Compression.ZipFile]::OpenRead($env:MICS_ARCHIVE); try { if($zip.Entries.Count -gt 5000){throw 'Too many ZIP entries'}; $sum=0L; foreach($e in $zip.Entries){ if($e.FullName -match '(^|[\\\\/])\\.\\.([\\\\/]|$)|^([\\\\/]|[A-Za-z]:)'){throw 'Unsafe ZIP entry'}; $sum+=$e.Length; if($sum -gt 200MB){throw 'ZIP uncompressed size too large'} } } finally { $zip.Dispose() }; Expand-Archive -LiteralPath $env:MICS_ARCHIVE -DestinationPath $env:MICS_EXTRACT -Force";
        let mut unzip=Command::new("powershell.exe").args(["-NoProfile","-NonInteractive","-Command",ps_unzip]).env("MICS_ARCHIVE",&archive).env("MICS_EXTRACT",&output).creation_flags(NO_WINDOW).spawn().map_err(err)?;
        let start=Instant::now();
        loop{if let Some(status)=unzip.try_wait().map_err(err)?{if !status.success(){return Err("Core extraction failed".into())}break}
            if start.elapsed()>Duration::from_secs(90){let _=unzip.kill();let _=unzip.wait();return Err("Core extraction timed out".into())}thread::sleep(Duration::from_millis(200));}
        let core=output.join("mics-core.exe");
        let core_hash:[u8;32]=Sha256::digest(fs::read(&core).map_err(err)?).into();
        verify_release_signature(&core)?;
        unblock_verified(&core,&core_hash)?;
        if binary_version(&core)?!=tag{return Err("Core binary version mismatch".into())}
        if !output.join(format!("www/vue-v{tag}/index.html")).is_file(){return Err("Core web template missing".into())}
        Ok(Some(Staged{version:tag.to_owned(),path:output,core_hash}))
    }
    fn copy_dir(from:&Path,to:&Path)->Result<(),String>{
        fs::create_dir_all(to).map_err(err)?;
        for entry in fs::read_dir(from).map_err(err)?{
            let e=entry.map_err(err)?;let ty=e.file_type().map_err(err)?;let dest=to.join(e.file_name());
            if ty.is_dir(){copy_dir(&e.path(),&dest)?}else if ty.is_file(){fs::copy(e.path(),dest).map_err(err)?;}else{return Err("Unexpected web asset type".into())}
        }Ok(())
    }
    fn install(root:&Path,state:&State,staged:&Staged)->Result<Slot,String>{
        let candidate=Slot{name:alternate(&state.active.name).into(),version:staged.version.clone()};
        let dest=slot_path(root,&candidate.name)?;
        let temp=dest.with_extension("new");
        fs::copy(staged.path.join("mics-core.exe"),&temp).map_err(err)?;
        if let Err(e)=unblock_verified(&temp,&staged.core_hash){let _=fs::remove_file(&temp);return Err(e)}
        fs::rename(&temp,&dest).map_err(err)?;
        unblock_verified(&dest,&staged.core_hash)?;
        let web=format!("vue-v{}",candidate.version);
        let web_dest=root.join("www").join(&web);
        let web_temp=root.join("www").join(format!(".{web}-staged"));
        if web_temp.exists(){fs::remove_dir_all(&web_temp).map_err(err)?}
        copy_dir(&staged.path.join("www").join(&web),&web_temp)?;
        if web_dest.exists(){fs::remove_dir_all(&web_dest).map_err(err)?}
        fs::rename(&web_temp,&web_dest).map_err(err)?;
        Ok(candidate)
    }
    fn mirror_inactive(root:&Path,state:&State)->Result<State,String>{
        let source=slot_path(root,&state.active.name)?;
        let target=Slot{name:alternate(&state.active.name).into(),version:state.active.version.clone()};
        let dest=slot_path(root,&target.name)?;
        // Copy the actual tested active binary, verify equality/version before
        // atomic replace. The running slot is never modified.
        let same=||->Result<bool,String>{Ok(Sha256::digest(fs::read(&source).map_err(err)?)==Sha256::digest(fs::read(&dest).map_err(err)?))};
        if !same().unwrap_or(false){
            let temp=dest.with_extension("mirror-new.exe");
            fs::copy(&source,&temp).map_err(err)?;
            if binary_version(&temp)?!=target.version||Sha256::digest(fs::read(&temp).map_err(err)?)!=Sha256::digest(fs::read(&source).map_err(err)?){let _=fs::remove_file(&temp);return Err("Core mirror verification failed".into())}
            fs::rename(&temp,&dest).map_err(err)?;
        }
        let next=State{active:state.active.clone(),previous:Some(target)};
        persist(root,&next)?;Ok(next)
    }
    // Only when no Core is alive. Never request a Firebird lease. Existing
    // presence contract remains compatible; standby=false avoids advertising
    // an unavailable Core as a failover candidate.
    fn fallback_presence(root:&Path,state:&State)->bool{
        let Ok(raw)=fs::read_to_string(root.join("mics.ini")) else{return false};
        let mut fields=std::collections::BTreeMap::new();let mut in_mics=false;
        for l in raw.trim_start_matches('\u{feff}').lines(){
            let l=l.trim();if l.starts_with('['){in_mics=l.eq_ignore_ascii_case("[mics]");continue}
            if in_mics{if let Some((k,v))=l.split_once('='){fields.insert(k.trim().to_ascii_lowercase(),v.trim());}}
        }
        let Some(endpoint)=fields.get("coordinator_url") else{return false};
        let Some(id)=fields.get("agent_id") else{return false};
        let Ok(u)=url::Url::parse(endpoint) else{return false};
        if u.scheme()!="https"||u.host_str().is_none()||!u.username().is_empty()||u.password().is_some()||u.query().is_some()||u.fragment().is_some(){return false}
        let Ok(secret)=credentials::load() else{return false};
        if secret.coordinator_token.is_empty(){return false}
        let failed=fs::read_to_string(root.join("data/update-blocked-version.txt")).ok().map(|s|s.trim().trim_start_matches("mo").trim_start_matches('v').to_owned());
        let status=fs::read(root.join("data/launcher-status.json")).ok().and_then(|b|serde_json::from_slice::<Value>(&b).ok()).unwrap_or_default();
        let body=json!({"agent_id":id,"display_name":fields.get("display_name").unwrap_or(id),"role":"backup","standby_enabled":false,"version":state.active.version,"update_failed_version":failed,"launcher_version":LAUNCHER_VERSION,"core_state":"offline","core_phase":status["phase"],"previous_core_version":state.previous.as_ref().map(|s|&s.version)});
        ureq::AgentBuilder::new().timeout(Duration::from_secs(5)).build().post(&format!("{}/presence",endpoint.trim_end_matches('/'))).set("Authorization",&format!("Bearer {}",secret.coordinator_token)).send_json(body).ok().and_then(|r|r.into_json::<Value>().ok()).is_some_and(|r|r["update_requested"]==true)
    }
    pub fn run()->Result<i32,String>{
        let args:Vec<_>=env::args_os().skip(1).collect();
        if args.len()==1&&args[0]=="--launcher-version"{println!("{LAUNCHER_VERSION}");return Ok(0)}
        // GUI subsystem processes cannot reliably write to redirected stdout.
        // Probe before touching the installation, acquiring locks or starting Core.
        if args.first().is_some_and(|a|a=="--launcher-version-file"){
            if args.len()!=2{return Ok(2)}
            let mut file=fs::OpenOptions::new().write(true).create_new(true).open(Path::new(&args[1])).map_err(err)?;
            file.write_all(LAUNCHER_VERSION.as_bytes()).map_err(err)?;
            file.sync_all().map_err(err)?;
            return Ok(0)
        }
        let exe=env::current_exe().map_err(err)?;
        let root=exe.parent().ok_or("Launcher directory missing")?.to_owned();
        fs::create_dir_all(root.join("data")).map_err(err)?;
        if !args.is_empty(){
            let slot=if let Ok(bytes)=fs::read(root.join("data/core-state.json")){
                let state:State=serde_json::from_slice(&bytes).map_err(err)?;state.active.name
            }else{"a".into()};
            let status=Command::new(slot_path(&root,&slot)?).args(args).current_dir(&root).creation_flags(NO_WINDOW).status().map_err(err)?;
            return Ok(status.code().unwrap_or(1))
        }
        // Exclusive Windows file handle is automatically released on exit.
        let _lock=match fs::OpenOptions::new().create(true).read(true).write(true).share_mode(0).open(root.join("data/launcher.lock")){Ok(f)=>f,Err(e) if matches!(e.raw_os_error(),Some(32|33))=>return Ok(0),Err(e)=>return Err(err(e))};
        let job=Job::new()?;
        let _=fs::remove_file(root.join("data/core-drain.request"));
        let mut state=load_state(&root)?;
        let mut child:Option<Child>=None;
        let mut failures=0u32;
        let mut restart_budget=RestartBudget::default();
        let mut start_at=Instant::now();
        let mut next_restart=Instant::now();
        let mut next_presence=Instant::now();
        let request=root.join("data/core-update.request");
        let blocked=root.join("data/update-blocked-version.txt");
        let mut downloading:Option<mpsc::Receiver<Result<Option<Staged>,String>>>=None;
        let mut staged:Option<Staged>=None;
        let mut last_phase=String::new();
        let mut next_health=Instant::now();
        let mut last_health=Instant::now();
        let mut stable_since:Option<Instant>=None;
        let mut last_ready=Instant::now();
        let mut mirror_retry=Instant::now();
        let mut drain_retry=Instant::now();
        let mut next_cleanup=Instant::now();
        loop{
            // Only the exact running supervisor can be requested to exit. Never
            // discard an in-progress Core trial or its retained rollback slot.
            let shutdown=root.join("data/launcher-drain.request");
            if fs::read_to_string(&shutdown).ok().is_some_and(|v|v.trim()==std::process::id().to_string())
                &&downloading.is_none()&&staged.is_none()
                &&!state.previous.as_ref().is_some_and(|p|p.version!=state.active.version){
                let ready=match child.as_mut(){Some(c)=>drain(&root,c,&state.active)?,None=>true};
                if ready{
                    // The helper may have cancelled while the Core was draining.
                    // Restart Core rather than leaving the installation offline.
                    if !fs::read_to_string(&shutdown).ok().is_some_and(|v|v.trim()==std::process::id().to_string()){
                        child=None;stable_since=None;next_restart=Instant::now();last_phase.clear();
                        log(&root,"LAUNCHER_DRAIN_CANCELLED_RESTART_CORE");continue
                    }
                    let _=fs::remove_file(&shutdown);
                    publish_status(&root,&state,"STOPPED");
                    log(&root,"LAUNCHER_DRAINED_FOR_UPDATE");
                    return Ok(0)
                }
            }
            if let Some(c)=child.as_mut(){
                if Instant::now()>=next_health{
                    next_health=Instant::now()+Duration::from_secs(15);
                    if let Some(v)=health().filter(|v|matching(v,c,&state.active)){
                        last_health=Instant::now();
                        if runtime_ready(&v,c,&state.active,false)&&fresh_presence(&root,c,&state.active){last_ready=Instant::now();if stable_since.is_none(){stable_since=Some(Instant::now());}}
                        else{stable_since=None;}
                    }else{stable_since=None;}
                    let probation=state.previous.as_ref().is_some_and(|p|p.version!=state.active.version);
                    if probation&&version(&state.active.version).is_some_and(|v|v>=(0,2,85))&&last_ready.elapsed()>Duration::from_secs(180){
                        log(&root,"CORE_PROBATION_FAILED");
                        // This is recovery, not an ordinary update. Stop the
                        // failing candidate before restarting the known Core.
                        stop(c)?;failures=3;
                    }else if last_health.elapsed()>Duration::from_secs(120)&&start_at.elapsed()>Duration::from_secs(120){
                        log(&root,"CORE_LOCAL_HEALTH_TIMEOUT");stop(c)?;
                    }
                }
                if !matches!(c.try_wait(),Ok(None)){
                    log(&root,"CORE_EXITED");let _=c.wait();child=None;stable_since=None;
                    failures=if state.previous.as_ref().is_some_and(|p|p.version!=state.active.version){failures.saturating_add(1)}else if start_at.elapsed()>Duration::from_secs(120){1}else{failures.saturating_add(1)};
                    let now=Instant::now();
                    if restart_budget.record_failure(now){log(&root,&format!("CORE_RESTART_LOOP_COOLDOWN seconds={}",RESTART_COOLDOWN.as_secs()));}
                    next_restart=now+Duration::from_secs((5u64*failures as u64).min(60));
                }
            }
            if child.is_none(){
                if Instant::now()>=next_presence{
                    if fallback_presence(&root,&state){let _=fs::write(&request,"admin");}
                    next_presence=Instant::now()+Duration::from_secs(60);
                }
                if failures>=3{
                    if let Some(previous)=state.previous.clone(){
                        let failed=state.active.version.clone();
                        let restored=State{active:previous,previous:None};
                        persist(&root,&restored)?;state=restored;
                        if state.active.version!=failed{let _=fs::write(&blocked,&failed);}log(&root,"CORE_RECOVERED_PREVIOUS");
                        failures=0;
                        // A retained slot gets its normal recovery attempt immediately
                        // when the ordinary restart delay expires.
                        restart_budget.reset();
                    }
                }
                let now=Instant::now();
                if now>=next_restart&&restart_budget.can_start(now){
                    match launch(&root,&job,&state.active,None){
                        Ok(c)=>{child=Some(c);start_at=Instant::now();last_health=start_at;last_ready=start_at;log(&root,"CORE_STARTED");}
                        Err(e)=>{
                            log(&root,&format!("CORE_START_FAILED {e}"));failures=failures.saturating_add(1);
                            let now=Instant::now();
                            if restart_budget.record_failure(now){log(&root,&format!("CORE_RESTART_LOOP_COOLDOWN seconds={}",RESTART_COOLDOWN.as_secs()));}
                            next_restart=now+Duration::from_secs(30);
                        }
                    }
                }
            }
            if let Some(rx)=downloading.as_ref(){
                match rx.try_recv(){
                    Ok(result)=>{downloading=None;match result{
                        Ok(Some(s))=>{log(&root,"CORE_STAGED");staged=Some(s);}
                        Ok(None)=>log(&root,"CORE_NO_UPDATE"),
                        Err(e)=>log(&root,&format!("CORE_DOWNLOAD_FAILED {e}")),
                    }}
                    Err(mpsc::TryRecvError::Disconnected)=>{downloading=None;log(&root,"CORE_DOWNLOAD_THREAD_FAILED");}
                    Err(mpsc::TryRecvError::Empty)=>{}
                }
            }
            let mirrored=state.previous.as_ref().is_some_and(|s|s.version==state.active.version);
            // Keep the old executable until the promoted Core has demonstrated
            // five continuous minutes of runtime readiness, also after reboot.
            if !mirrored&&staged.is_none()&&downloading.is_none()&&stable_since.is_some_and(|t|t.elapsed()>=Duration::from_secs(STABLE_SECONDS))&&Instant::now()>=mirror_retry{
                mirror_retry=Instant::now()+Duration::from_secs(60);
                match mirror_inactive(&root,&state){
                    Ok(next)=>{state=next;log(&root,"CORE_BOTH_SLOTS_SYNCED");last_phase.clear();next_cleanup=Instant::now();}
                    Err(e)=>log(&root,&format!("CORE_MIRROR_FAILED {e}")),
                }
            }
            // Only after healthy A/B convergence and outside a staged download.
            if state.previous.as_ref().is_some_and(|s|s.version==state.active.version)
                &&stable_since.is_some_and(|t|t.elapsed()>=Duration::from_secs(STABLE_SECONDS))
                &&staged.is_none()&&downloading.is_none()&&Instant::now()>=next_cleanup{
                let report=super::cleanup::after_core_success(&root,&state.active.version,state.previous.as_ref().map(|s|s.version.as_str()),std::time::SystemTime::now());
                log(&root,&format!("CORE_CLEANUP files={} directories={}",report.files,report.directories));
                next_cleanup=Instant::now()+Duration::from_secs(86400);
            }
            let probation=state.previous.as_ref().is_some_and(|s|s.version!=state.active.version);
            // Download is independent of lease; never discard a rollback slot
            // while the last promotion is still in probation.
            let can_switch=!probation&&Instant::now()>=drain_retry&&child.as_ref().map_or(true,|c|switch_mode(c,&state.active).is_some());
            if downloading.is_none()&&staged.is_none()&&!probation&&take_update_request(&request){
                let dir=root.clone();let installed=state.active.version.clone();let repair=child.is_none();let (tx,rx)=mpsc::channel();
                thread::spawn(move||{let _=tx.send(download(&dir,&installed,repair));});
                downloading=Some(rx);
            }
            if staged.is_some()&&can_switch{
                let update=staged.take().unwrap();
                // The inactive slot may contain the previous version. Clear its
                // persisted pointer before overwriting it; the current Core remains intact.
                if state.previous.is_some(){let next=State{active:state.active.clone(),previous:None};persist(&root,&next)?;state=next;}
                match install(&root,&state,&update){
                    Ok(candidate)=>{
                        // Test the exact installed executable, under the actual
                        // Launcher Windows identity, before touching the live Core.
                        // A parked candidate is a real process, but cannot open
                        // Firebird, acquire a lease, bind the web port or take the lock.
                        let token=format!("{}-{}",std::process::id(),chrono::Utc::now().timestamp_nanos_opt().unwrap_or_default());
                        clear_gate(&root,&token);
                        let mut trial=match launch(&root,&job,&candidate,Some((&state.active.version,&token))){
                            Ok(c)=>Some(c),
                            Err(e)=>{log(&root,&format!("CORE_CANDIDATE_START_BLOCKED_KEEP_CURRENT {e}"));None}
                        };
                        let gate_ready=trial.as_mut().is_some_and(|c|wait_gate(&root,c,&candidate,&token));
                        if !gate_ready{
                            if let Some(mut c)=trial.take(){if let Err(e)=stop(&mut c){log(&root,&format!("CORE_CANDIDATE_STOP_FAILED {e}"));}}
                            clear_gate(&root,&token);
                            let _=fs::write(&blocked,&candidate.version);
                            log(&root,"CORE_PREFLIGHT_FAILED_KEEP_CURRENT");
                        }else{
                        let require_active=child.as_ref().and_then(|c|switch_mode(c,&state.active)).as_deref()==Some("ACTIVE");
                        let drained=match child.as_mut(){
                            Some(c)=>match drain(&root,c,&state.active){Ok(ok)=>ok,Err(e)=>{log(&root,&format!("CORE_DRAIN_ERROR_KEEP_CURRENT {e}"));false}},
                            None=>true
                        };
                        if !drained{
                            if let Some(mut c)=trial.take(){if let Err(e)=stop(&mut c){log(&root,&format!("CORE_CANDIDATE_STOP_FAILED {e}"));}}
                            clear_gate(&root,&token);
                            staged=Some(update);drain_retry=Instant::now()+Duration::from_secs(60);
                        }
                        else{
                            child=None;stable_since=None;
                            publish_status(&root,&state,"UPDATING");
                            // Release the SAME verified process only after old Core exits.
                            let allowed=trial.as_mut().is_some_and(|c|gate_matches(&root,c,&candidate,&token)&&
                                atomic(&gate_path(&root,&token,"go"),c.id().to_string().as_bytes()).is_ok());
                            let healthy=allowed&&trial.as_mut().is_some_and(|c|wait_trial(&root,c,&candidate,&token,require_active));
                            if healthy{
                                let promoted=State{active:candidate.clone(),previous:Some(state.active.clone())};
                                let marker=root.join(format!("data/core-promoted-{token}"));
                                if persist(&root,&promoted).is_ok(){
                                    state=promoted;
                                    if fs::write(&marker,"ok").is_err(){
                                        // Persisted candidate is healthy; restart without trial mode.
                                        if let Some(mut c)=trial.take(){stop(&mut c)?;}
                                        next_restart=Instant::now();
                                    }else{child=trial.take();}
                                    let _=fs::remove_file(&blocked);
                                    if let Some(stage_dir)=update.path.parent(){let _=fs::remove_dir_all(stage_dir);}
                                    if let Ok(entries)=fs::read_dir(root.join("data")){
                                        for entry in entries.flatten(){
                                            let p=entry.path();
                                            if p!=marker && p.file_name().and_then(|n|n.to_str()).is_some_and(|n|n.starts_with("core-promoted-")){let _=fs::remove_file(p);}
                                        }
                                    }
                                    failures=0;restart_budget.reset();start_at=Instant::now();last_health=start_at;last_ready=start_at;stable_since=None;
                                    log(&root,"CORE_UPDATE_SUCCESS");
                                }
                            }
                            if let Some(mut c)=trial{stop(&mut c)?;}
                            clear_gate(&root,&token);
                            let _=fs::remove_file(root.join(format!("data/core-presence-{token}")));
                            if child.is_none()&&state.active.name!=candidate.name{
                                let _=fs::write(&blocked,&candidate.version);
                                log(&root,"CORE_UPDATE_FAILED_PREVIOUS_RETAINED");
                                next_restart=Instant::now();
                            }
                        }
                        }
                    }
                    Err(e)=>{let _=fs::write(&blocked,&update.version);log(&root,&format!("CORE_INSTALL_FAILED {e}"));}
                }
            }
            let phase=if downloading.is_some(){"DOWNLOADING"}else if staged.is_some(){"STAGED"}else if child.is_some(){"RUNNING"}else{"RECOVERING"};
            let status_key=format!("{}:{}:{}:{:?}",state.active.version,state.active.name,phase,state.previous);
            if status_key!=last_phase{publish_status(&root,&state,phase);last_phase=status_key;}
            thread::sleep(Duration::from_secs(2));
        }
    }
    #[cfg(test)]
    mod tests{
        use super::*;
        #[test]fn trusted_slot_upgrade_repairs_only_recorded_version(){
            let stored=Slot{name:"b".into(),version:"0.2.92".into()};
            let fixed=reconcile_slot(&stored,Ok("0.2.93".into())).unwrap();
            assert_eq!(fixed.active.name,"b");
            assert_eq!(fixed.active.version,"0.2.93");
            assert!(fixed.previous.is_none());
            assert!(reconcile_slot(&stored,Err("untrusted".into())).is_none());
            for v in ["0.2.92","0.2.91","mo0.2.93","","1.2"]{
                assert!(reconcile_slot(&stored,Ok(v.into())).is_none());
            }
            let invalid=Slot{name:"../b".into(),version:"0.2.92".into()};
            assert!(reconcile_slot(&invalid,Ok("0.2.93".into())).is_none());
        }
        #[test]fn active_readiness_requires_new_read_and_cloud_sync(){
            assert!(!mode_ready(&json!({"mode":"ACTIVE","firebird_ok":true}),true));
            assert!(!mode_ready(&json!({"mode":"STANDBY"}),true));
            assert!(mode_ready(&json!({"mode":"STANDBY"}),false));
            assert!(!mode_ready(&json!({"mode":"OFFLINE"}),false));
            assert!(!mode_ready(&json!({"mode":"ACTIVE","firebird_ok":false,"sync_status":"SYNCED","last_sync_at":chrono::Utc::now().to_rfc3339()}),true));
            assert!(mode_ready(&json!({"mode":"ACTIVE","firebird_ok":true,"sync_status":"SYNCED","last_sync_at":chrono::Utc::now().to_rfc3339()}),true));
            assert!(!mode_ready(&json!({"mode":"ACTIVE","firebird_ok":true,"sync_status":"SYNCED","last_sync_at":"2000-01-01T00:00:00Z"}),true));
        }
        #[test]fn unblock_requires_matching_executable_hash(){
            let dir=std::env::temp_dir().join(format!("mics-zone-{}-{}",std::process::id(),chrono::Utc::now().timestamp_nanos_opt().unwrap_or_default()));
            fs::create_dir(&dir).unwrap();
            let file=dir.join("candidate.exe");
            let zone=dir.join("candidate.exe:Zone.Identifier");
            fs::write(&file,b"verified candidate").unwrap();
            fs::write(&zone,b"[ZoneTransfer]\r\nZoneId=3\r\n").unwrap();
            assert!(unblock_verified(&file,&[0u8;32]).is_err());
            assert!(fs::read(&zone).is_ok());
            let digest:[u8;32]=Sha256::digest(b"verified candidate").into();
            unblock_verified(&file,&digest).unwrap();
            assert!(fs::read(&zone).is_err());
            assert_eq!(fs::read(&file).unwrap(),b"verified candidate");
            unblock_verified(&file,&digest).unwrap();
            fs::remove_dir_all(&dir).unwrap();
        }
        #[test]fn explicit_update_request_only(){
            let path=std::env::temp_dir().join(format!("mics-update-policy-{}-{}.request",std::process::id(),chrono::Utc::now().timestamp_nanos_opt().unwrap_or_default()));
            assert!(!take_update_request(&path));
            for invalid in ["","auto","periodic","repair","unknown"]{
                fs::write(&path,invalid).unwrap();
                assert!(!take_update_request(&path));
                assert!(!path.exists());
            }
            for allowed in ["settings","settings-bundle","admin"]{
                fs::write(&path,allowed).unwrap();
                assert!(take_update_request(&path));
                assert!(!take_update_request(&path));
            }
        }
        #[test]fn version_and_slots(){assert!(version("0.2.66")>version("0.2.65"));assert_eq!(version("0.2.66.exe"),None);assert_eq!(alternate("a"),"b");assert!(slot_path(Path::new("."),"../other").is_err());}
    }
}
#[cfg(windows)]
fn main(){
    match windows::run(){Ok(code)=>std::process::exit(code),Err(e)=>{
        if let Ok(p)=std::env::current_exe(){if let Some(root)=p.parent(){let _=std::fs::write(root.join("launcher-startup.log"),e);}}
        std::process::exit(1)
    }}
}
#[cfg(not(windows))]
fn main(){eprintln!("MICS Launcher requires Windows.");}
