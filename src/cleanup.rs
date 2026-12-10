//! Local-only maintenance. Never traverse reparse points, user directories,
//! configuration, snapshots, recovery state, or legacy/manual backups.
use std::{fs,io::{Read,Seek,SeekFrom,Write},path::Path,time::{Duration,SystemTime}};
const DAY:u64=86400;
const LOG_LIMIT:u64=2*1024*1024;
const GRACE_DAYS:u64=7;
fn plain(m:&fs::Metadata)->bool{
    if m.file_type().is_symlink(){return false}
    #[cfg(windows)] {
        use std::os::windows::fs::MetadataExt;
        if m.file_attributes()&0x400!=0{return false}
    }
    true
}
fn directory(p:&Path)->bool{fs::symlink_metadata(p).is_ok_and(|m|plain(&m)&&m.is_dir())}
fn old(m:&fs::Metadata,now:SystemTime,days:u64)->bool{
    m.modified().ok().and_then(|t|now.duration_since(t).ok()).is_some_and(|d|d>=Duration::from_secs(days*DAY))
}
fn version(s:&str)->Option<(u64,u64,u64)>{
    let mut v=s.split('.');
    let part=|p:&str|{if p.is_empty()||p.len()>19||!p.bytes().all(|c|c.is_ascii_digit())||(p.len()>1&&p.starts_with('0')){None}else{p.parse::<u64>().ok()}};
    let a=part(v.next()?)?;let b=part(v.next()?)?;let c=part(v.next()?)?;
    if v.next().is_some(){return None}Some((a,b,c))
}
fn safe_tree(p:&Path)->bool{
    let Ok(m)=fs::symlink_metadata(p) else{return false};
    if !plain(&m){return false}
    if m.is_file(){return true}
    if !m.is_dir(){return false}
    fs::read_dir(p).is_ok_and(|mut entries|entries.all(|e|e.is_ok_and(|e|safe_tree(&e.path()))))
}
fn remove_owned_dir(p:&Path)->bool{directory(p)&&safe_tree(p)&&fs::remove_dir_all(p).is_ok()}
#[derive(Default,Debug)]
pub(crate) struct Cleaned{pub files:usize,pub directories:usize}
// Called only by the sole Launcher writer, before opening its append handle.
// Retain the newest 1 MiB of complete lines, no unbounded rotated archive.
pub(crate) fn bound_launcher_log(root:&Path){
    let data=root.join("data");if !directory(&data){return}
    let p=data.join("launcher.log");
    let Ok(m)=fs::symlink_metadata(&p)else{return};
    if !plain(&m)||!m.is_file()||m.len()<LOG_LIMIT{return}
    let result=(||->std::io::Result<()>{
        let mut f=fs::File::open(&p)?;
        f.seek(SeekFrom::End(-(LOG_LIMIT as i64/2)))?;
        let mut tail=Vec::new();f.take(LOG_LIMIT/2).read_to_end(&mut tail)?;
        let start=tail.iter().position(|&b|b==b'\n').map(|i|i+1).unwrap_or(tail.len());
        let temp=data.join("launcher-log-trim.tmp");
        // An unknown existing file, link, or interrupted trim is not overwritten.
        let mut out=fs::OpenOptions::new().write(true).create_new(true).open(&temp)?;
        let result=out.write_all(&tail[start..]).and_then(|_|out.sync_all());drop(out);
        if let Err(e)=result{let _=fs::remove_file(&temp);return Err(e)}
        if let Err(e)=fs::rename(&temp,&p){let _=fs::remove_file(&temp);return Err(e)}
        Ok(())
    })();
    let _=result;
}
fn old_logs(root:&Path,now:SystemTime,report:&mut Cleaned){
    // Current launcher.log has its own size cap; traffic is a 30-day dataset.
    let data=root.join("data");
    for (parent,names) in [(root,&["launcher-startup.log","mics-only-settings-startup.log","mics-only-settings.log"][..]),(data.as_path(),&["update.log"][..])]{
        if !directory(parent){continue}
        for name in names{
            let p=parent.join(name);
            if fs::symlink_metadata(&p).is_ok_and(|m|plain(&m)&&m.is_file()&&old(&m,now,GRACE_DAYS))&&fs::remove_file(&p).is_ok(){report.files+=1}
        }
    }
}
fn stale_stages(parent:&Path,prefix:&str,now:SystemTime,report:&mut Cleaned){
    if !directory(parent){return}
    if let Ok(entries)=fs::read_dir(parent){for e in entries.flatten(){
        let n=e.file_name();let Some(n)=n.to_str()else{continue};
        if !n.strip_prefix(prefix).is_some_and(|s|version(s).is_some()){continue}
        if fs::symlink_metadata(e.path()).is_ok_and(|m|plain(&m)&&m.is_dir()&&old(&m,now,1))&&remove_owned_dir(&e.path()){report.directories+=1}
    }}
}
// Keep active and rollback generations, plus one newest unreferenced generation
// and a seven-day grace for older browser tabs. Never touch unknown names.
fn generations(www:&Path,prefix:&str,keep:&[&str],now:SystemTime,report:&mut Cleaned){
    if !directory(www)||keep.is_empty()||keep.iter().any(|s|version(s).is_none()){return}
    if keep.iter().any(|v|!directory(&www.join(format!("{prefix}{v}")))){return}
    let Ok(entries)=fs::read_dir(www)else{return};
    let mut candidates=Vec::new();
    for e in entries.flatten(){
        let name=e.file_name();let Some(name)=name.to_str()else{continue};
        let Some(v)=name.strip_prefix(prefix)else{continue};
        let Some(key)=version(v)else{continue};
        if keep.contains(&v)||!directory(&e.path())||!e.path().join("index.html").is_file(){continue}
        candidates.push((key,e.path()));
    }
    candidates.sort_by(|a,b|b.0.cmp(&a.0));
    for (_,p) in candidates.into_iter().skip(1){
        if fs::symlink_metadata(&p).is_ok_and(|m|old(&m,now,GRACE_DAYS))&&remove_owned_dir(&p){report.directories+=1}
    }
}
pub(crate) fn after_core_success(root:&Path,active:&str,previous:Option<&str>,now:SystemTime)->Cleaned{
    let mut report=Cleaned::default();
    old_logs(root,now,&mut report);
    stale_stages(&root.join("data"),"core-stage-",now,&mut report);
    let mut keep=vec![active];if let Some(v)=previous{if v!=active{keep.push(v)}}
    generations(&root.join("www"),"vue-v",&keep,now,&mut report);
    report
}
pub(crate) fn after_web_success(root:&Path,current:Option<&str>,previous:Option<&str>,now:SystemTime)->Cleaned{
    let mut report=Cleaned::default();
    stale_stages(&root.join("www"),".web-stage-",now,&mut report);
    let mut keep=Vec::new();if let Some(v)=current{keep.push(v)}if let Some(v)=previous{if !keep.contains(&v){keep.push(v)}}
    generations(&root.join("www"),"web-v",&keep,now,&mut report);
    report
}
#[cfg(test)]
mod tests{
    use super::*;
    use std::sync::atomic::{AtomicU64,Ordering};
    static TEMP_SEQUENCE:AtomicU64=AtomicU64::new(0);
    fn temp()->std::path::PathBuf{
        // Windows clock resolution can give parallel tests the same timestamp.
        // Atomically reserve a separate directory for every test, even after a stale run.
        loop{
            let seq=TEMP_SEQUENCE.fetch_add(1,Ordering::Relaxed);
            let p=std::env::temp_dir().join(format!("mics-cleanup-{}-{}-{}",std::process::id(),SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap().as_nanos(),seq));
            match fs::create_dir(&p){
                Ok(())=>{
                    fs::create_dir_all(p.join("data/traffic")).unwrap();
                    fs::create_dir_all(p.join("www")).unwrap();
                    return p
                }
                Err(e) if e.kind()==std::io::ErrorKind::AlreadyExists=>continue,
                Err(e)=>panic!("cannot reserve cleanup test directory: {e}"),
            }
        }
    }
    #[test]fn parallel_cleanup_fixtures_are_isolated(){
        let paths:Vec<_>=std::thread::scope(|scope|{
            let jobs:Vec<_>=(0..16).map(|_|scope.spawn(temp)).collect();
            jobs.into_iter().map(|job|job.join().unwrap()).collect()
        });
        let unique:std::collections::HashSet<_>=paths.iter().collect();
        assert_eq!(unique.len(),paths.len());
        for p in paths{
            assert!(p.join("data/traffic").is_dir());
            assert!(p.join("www").is_dir());
            fs::remove_dir_all(p).unwrap();
        }
    }
    fn bundle(root:&Path,name:&str){let p=root.join("www").join(name);fs::create_dir_all(&p).unwrap();fs::write(p.join("index.html"),"test").unwrap();}
    #[test]fn only_owned_expired_files_and_generations(){
        let root=temp();
        for name in ["vue-v0.2.80","vue-v0.2.81","vue-v0.2.82","vue-v0.2.83","vue-v0.2.84","web-v1.0.1","web-v1.0.2","web-v1.0.3","web-v1.0.4","vue-vcustom"]{bundle(&root,name)}
        for name in ["core-stage-0.2.70","core-stage-not-a-version","update-backup-20261210","traffic"]{fs::create_dir_all(root.join("data").join(name)).unwrap();}
        for name in ["data/update.log","data/core-state.json","data/web-active.json","data/update-blocked-version.txt","data/traffic/1-1.log","mics.ini","mics-core-a.exe","mics-core-b.exe","custom.log"]{fs::write(root.join(name),"keep").unwrap()}
        let now=SystemTime::now();
        assert_eq!(after_core_success(&root,"0.2.84",Some("0.2.83"),now).directories,0);
        let later=now+Duration::from_secs(8*DAY);
        let r=after_core_success(&root,"0.2.84",Some("0.2.83"),later);
        assert_eq!(r.files,1);assert_eq!(r.directories,3);
        for name in ["www/vue-v0.2.84","www/vue-v0.2.83","www/vue-v0.2.82","www/vue-vcustom","www/web-v1.0.1","data/core-stage-not-a-version","data/update-backup-20261210","data/core-state.json","data/web-active.json","data/update-blocked-version.txt","data/traffic/1-1.log","mics.ini","mics-core-a.exe","mics-core-b.exe","custom.log"]{assert!(root.join(name).exists(),"{name}")}
        assert!(!root.join("www/vue-v0.2.80").exists());
        assert!(!root.join("data/core-stage-0.2.70").exists());
        after_web_success(&root,Some("1.0.4"),Some("1.0.3"),later);
        assert!(!root.join("www/web-v1.0.1").exists());
        assert!(root.join("www/web-v1.0.2").exists());
        assert!(root.join("www/web-v1.0.3").exists());
        assert!(root.join("www/web-v1.0.4").exists());
        fs::remove_dir_all(root).unwrap();
    }
    #[test]fn bounded_log_keeps_recent_lines(){
        let root=temp();let p=root.join("data/launcher.log");
        let mut contents=b"old line\n".repeat(LOG_LIMIT as usize/8);contents.extend_from_slice(b"latest diagnostic\n");
        fs::write(&p,contents).unwrap();bound_launcher_log(&root);
        let log=fs::read_to_string(&p).unwrap();assert!(log.len()<=LOG_LIMIT as usize/2);assert!(log.ends_with("latest diagnostic\n"));assert!(log.starts_with("old line\n"));
        fs::remove_dir_all(root).unwrap();
    }
    #[test]fn missing_active_generation_blocks_web_removal(){
        let root=temp();bundle(&root,"vue-v0.2.80");bundle(&root,"vue-v0.2.81");
        after_core_success(&root,"0.2.85",None,SystemTime::now()+Duration::from_secs(8*DAY));
        assert!(root.join("www/vue-v0.2.80").exists());fs::remove_dir_all(root).unwrap();
    }
}
