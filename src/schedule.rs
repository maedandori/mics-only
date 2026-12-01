//! Read-only Firebird schedule cache shared by local dashboard.
use rsfbclient::prelude::*;
use serde_json::{json,Value};
use std::{collections::BTreeSet,fs,path::PathBuf};
use chrono::{Datelike,FixedOffset,Utc};
use sha2::{Digest,Sha256};
const MACHINES:[i32;14]=[5,6,7,8,10,11,12,13,14,15,16,17,18,19];
fn window()->(String,String,String){
 let jst=FixedOffset::east_opt(9*3600).expect("JST");
 let now=Utc::now().with_timezone(&jst);
 // Align to Monday 00:00 JST so the full current and following calendar
 // weeks are available, even when the current day is Friday or Sunday.
 let today=now.date_naive();
 let monday=today-chrono::Duration::days(today.weekday().num_days_from_monday() as i64);
 let start=monday.and_hms_opt(0,0,0).expect("week start");
 let fmt=|d:chrono::NaiveDateTime|d.format("%Y-%m-%d %H:%M:%S").to_string();
 (fmt(start),fmt(start+chrono::Duration::days(14)),fmt(start+chrono::Duration::days(30)))
}
fn normalize_time(s:&str)->Result<String,String>{
 let s=s.trim().replace('T'," ");
 if s.len()<19{return Err("Invalid schedule date".into())}
 let date=s.get(..19).ok_or("Invalid schedule date")?;
 chrono::NaiveDateTime::parse_from_str(date,"%Y-%m-%d %H:%M:%S").map_err(|e|format!("Invalid schedule date: {e}"))?;
 Ok(date.to_string())
}

fn read(host:&str,port:u16,db_name:&str,user:&str,password:&str,first:&str,end:&str)->Result<Vec<Value>,String>{
 let mut b=rsfbclient::builder_pure_rust();
 b.host(host).port(port).db_name(db_name).user(user).pass(password);
 b.with_transaction(|t|t.read_only().no_wait());
 let mut db=b.connect().map_err(|e|e.to_string())?;
 static SCHEDULE_FIELDS:std::sync::OnceLock<BTreeSet<String>>=std::sync::OnceLock::new();
 let known=match SCHEDULE_FIELDS.get(){
  Some(fields)=>fields.clone(),
  None=>{
   let fields:Vec<(String,)>=db.query(
    "SELECT TRIM(RDB$FIELD_NAME) FROM RDB$RELATION_FIELDS WHERE RDB$RELATION_NAME='SCHEDULE'",()
   ).map_err(|e|e.to_string())?;
   let known:BTreeSet<String>=fields.into_iter().map(|(f,)|f.to_ascii_uppercase()).collect();
   for field in ["MACHINENO","MACHINESEQ","MORDERNO","PARTSNO","PARTSNAME","TOOLENTRYNO","MSTART","MEND","DELETEFLG","CALCQTYMREMAIN"]{
    if !known.contains(field){return Err(format!("SCHEDULE missing {field}; keeping previous D1 snapshot"))}
   }
   let _=SCHEDULE_FIELDS.set(known.clone());
   known
  }
 };
 for field in ["MACHINENO","MACHINESEQ","MORDERNO","PARTSNO","PARTSNAME","TOOLENTRYNO","MSTART","MEND","DELETEFLG","CALCQTYMREMAIN"]{
  if !known.contains(field){return Err(format!("SCHEDULE missing {field}; keeping previous D1 snapshot"))}
 }
 static MORDER_FIELDS:std::sync::OnceLock<BTreeSet<String>>=std::sync::OnceLock::new();
 let morder_known=match MORDER_FIELDS.get(){
  Some(fields)=>fields.clone(),
  None=>{
   let fields:Vec<(String,)>=db.query(
    "SELECT TRIM(RDB$FIELD_NAME) FROM RDB$RELATION_FIELDS WHERE RDB$RELATION_NAME='MORDER'",()
   ).map_err(|e|e.to_string())?;
   let set:BTreeSet<String>=fields.into_iter().map(|(f,)|f.to_ascii_uppercase()).collect();
   let _=MORDER_FIELDS.set(set.clone());
   set
  }
 };
 let color=if known.contains("COLORNAME"){"S.COLORNAME"}else if known.contains("COLOR"){"S.COLOR"}else{"NULL"};
 let sched_plan_col=["QTYPLAN","PLANQTY","MPLANQTY","QTYORDER","ORDERQTY"].into_iter().find(|c|known.contains(*c));
 let morder_plan_col=["QTYPLAN","PLANQTY","ORDERQTY","QTYORDER"].into_iter().find(|c|morder_known.contains(*c));
 let plan_expr=match (sched_plan_col,morder_plan_col){
  (Some(sc),Some(mc))=>format!("COALESCE(CASE WHEN S.{sc}>0 THEN S.{sc} ELSE NULL END,(SELECT FIRST 1 O.{mc} FROM MORDER O WHERE O.MORDERNO=S.MORDERNO AND COALESCE(O.DELETEFLG,0)=0 AND O.{mc}>0 ORDER BY O.ENTRYNO DESC))"),
  (Some(sc),None)=>format!("S.{sc}"),
  (None,Some(mc))=>format!("(SELECT FIRST 1 O.{mc} FROM MORDER O WHERE O.MORDERNO=S.MORDERNO AND COALESCE(O.DELETEFLG,0)=0 AND O.{mc}>0 ORDER BY O.ENTRYNO DESC)"),
  (None,None)=>"CAST(NULL AS BIGINT)".to_string(),
 };
 let sql=format!(
  "SELECT TRIM(CAST(S.MACHINENO AS VARCHAR(24))), \
  COALESCE(TRIM(CAST(S.MACHINESEQ AS VARCHAR(30))),''), \
  COALESCE(TRIM(CAST(S.MORDERNO AS VARCHAR(60))),''), \
  COALESCE(TRIM(CAST(S.PARTSNAME AS VARCHAR(255))),''), \
  COALESCE(TRIM(CAST(S.PARTSNO AS VARCHAR(80))),''), \
  COALESCE(TRIM(CAST(S.TOOLENTRYNO AS VARCHAR(60))),''), \
  COALESCE(TRIM(CAST(T.TOOLNO AS VARCHAR(100))),''), \
  COALESCE(TRIM(CAST(T.TOOLNAME AS VARCHAR(255))),''), \
  COALESCE(TRIM(CAST({color} AS VARCHAR(100))),''), \
  COALESCE(TRIM(CAST(S.MSTART AS VARCHAR(40))),''), \
  COALESCE(TRIM(CAST(S.MEND AS VARCHAR(40))), ''), \
  (COALESCE(TRIM(CAST(S.CALCQTYMREMAIN AS VARCHAR(40))), '') || '|' || COALESCE(TRIM(CAST({plan_expr} AS VARCHAR(40))), '')) \
  FROM SCHEDULE S LEFT JOIN TOOL T ON T.ENTRYNO=S.TOOLENTRYNO \
  WHERE COALESCE(S.DELETEFLG,0)=0 AND S.MACHINENO IN (5,6,7,8,10,11,12,13,14,15,16,17,18,19) \
  AND S.MSTART < TIMESTAMP '{end}' AND (S.MEND >= TIMESTAMP '{first}' OR S.MSTART >= TIMESTAMP '{first}') \
  ORDER BY S.MACHINENO,S.MSTART,S.MACHINESEQ,S.MORDERNO");
 let rows:Vec<(String,String,String,String,String,String,String,String,String,String,String,String)>=db.query(&sql,()).map_err(|e|e.to_string())?;
 if rows.len()>20000{return Err("Schedule exceeds local cache limit".into())}
 let mut out=Vec::new();
 let materials=super::materials::schedule_material_profiles();
 let mut mapped=0usize;
 for (machine,sequence,order,product,parts_no,entry,mold_no,mold_name,color,start,end,qty_pair) in rows{
  let (remaining,plan_raw)=qty_pair.split_once('|').unwrap_or((&qty_pair,""));
  let number=machine.parse::<i32>().map_err(|_|"Invalid machine number")?;
  if !MACHINES.contains(&number){return Err("Unexpected machine number".into())}
  let profile=materials.get(&parts_no);
  let material_names=profile.map(|p|p.details.iter().map(|d|d.name.clone()).collect::<Vec<_>>()).unwrap_or_default();
  let material_details=profile.map(|p|p.details.iter().map(|d|json!({"name":d.name,"percentage":d.percentage})).collect::<Vec<_>>()).unwrap_or_default();
  let part_weight_raw=profile.and_then(|p|p.part_weight_raw.clone());
  if !material_names.is_empty(){mapped+=1;}
  out.push(json!({"machine_no":number,"sequence":sequence,"order_no":order,
   "parts_no":parts_no,"qty_plan":plan_raw.trim().parse::<i64>().ok().filter(|n|*n>=0),"qty_remaining":remaining.trim().parse::<i64>().ok().filter(|n|*n>=0),"material_names":material_names,
   "material_details":material_details,"part_weight_raw":part_weight_raw,
   "product_name":product,"tool_entry_no":entry,"mold_no":mold_no,
   "mold_name":mold_name,"color":color,"start_at":normalize_time(&start)?,
   "end_at":if end.is_empty(){Value::Null}else{json!(normalize_time(&end)?)} }));
 }
 println!("SCHEDULE_MATERIAL_MATCH matched={} total={}",mapped,out.len());
 Ok(out)
}

pub fn local_path()->PathBuf {
    super::local_web::default_snapshot_path().with_file_name("schedule-local.json")
}
pub fn collect(c:&super::Config,password:&str)->Result<Value,String>{
    let (from,_to,local_end)=window();
    let rows=read(&c.host,c.port,&c.database,&c.user,password,&from,&local_end)?;
    if rows.is_empty(){return Err("Schedule returned no rows; keeping previous local cache".into())}
    let cache=json!({"from":from,"to":local_end,"rows":rows});
    let path=local_path();
    if let Some(dir)=path.parent(){fs::create_dir_all(dir).map_err(|e|e.to_string())?}
    // Never replace a usable cache with an empty or invalid response.
    let bytes=serde_json::to_vec_pretty(&cache).map_err(|e|e.to_string())?;
    if fs::read(&path).ok().as_deref()==Some(bytes.as_slice()){
        if let Err(e)=super::change_schedule::sync_default(){
            eprintln!("LOCAL_CHANGE_SCHEDULE_FAILED {e}");
        }
        return Ok(cache)
    }
    let tmp=path.with_extension("json.tmp");
    fs::write(&tmp,&bytes).map_err(|e|e.to_string())?;
    let bak=path.with_extension("json.bak");
    if path.exists(){
        let _=fs::remove_file(&bak);
        fs::rename(&path,&bak).map_err(|e|e.to_string())?;
    }
    if let Err(e)=fs::rename(&tmp,&path){
        if bak.exists(){let _=fs::rename(&bak,&path);}
        return Err(e.to_string())
    }
    if let Err(e)=super::change_schedule::sync_default(){
        eprintln!("LOCAL_CHANGE_SCHEDULE_FAILED {e}");
    }
    Ok(cache)
}

pub fn upload_if_changed(c:&super::Config,token:&str,grant:&super::Lease,cache:&Value)->Result<bool,String>{
    // Stable daily JST boundary prevents needless writes on each poll.
    let jst=FixedOffset::east_opt(9*3600).expect("JST");
    let from_owned=Utc::now().with_timezone(&jst).date_naive().and_hms_opt(0,0,0).expect("day start").format("%Y-%m-%d %H:%M:%S").to_string();
    let from=from_owned.as_str();
    let to=chrono::NaiveDateTime::parse_from_str(from,"%Y-%m-%d %H:%M:%S")
        .map_err(|e|e.to_string())?+chrono::Duration::days(14);
    let to=to.format("%Y-%m-%d %H:%M:%S").to_string();
    let rows=cache["rows"].as_array().ok_or("Missing schedule rows")?
        .iter().filter(|r|{
            let start=r["start_at"].as_str().unwrap_or("");
            let end=r["end_at"].as_str().unwrap_or(start);
            start<to.as_str()&&end>=from
        }).cloned().collect::<Vec<Value>>();
    if rows.is_empty()||rows.len()>3000{return Err("Invalid 14-day backup schedule snapshot".into())}
    let payload=json!({"source":"mics-print-schedule","window_start":from,"window_end":to,
        "machines":MACHINES,"rows":rows});
    let bytes=serde_json::to_vec(&payload).map_err(|e|e.to_string())?;
    let digest=format!("{:x}",Sha256::digest(&bytes));
    let ack=local_path().with_file_name("schedule-last-ack.sha256");
    if fs::read_to_string(&ack).ok().as_deref()==Some(digest.as_str()){return Ok(false)}
    if !grant.valid(&c.agent_id){return Err("Lease expired before schedule upload".into())}
    if let Some(result)=super::cloud_socket::call("schedule",&payload,Some(grant)){
        if result?["ok"]!=true{return Err("Socket schedule not acknowledged".into())}
        fs::write(ack,digest).map_err(|e|e.to_string())?;
        return Ok(true)
    }
    let endpoint=format!("{}/schedule",c.coordinator_url.trim_end_matches('/'));
    let response=super::traffic::http("schedule",true,||super::client().post(&endpoint)
        .set("Authorization",&format!("Bearer {token}"))
        .set("X-Mics-Agent-Id",&c.agent_id)
        .set("X-Mics-Lease-Token",&grant.lease_token)
        .set("X-Mics-Lease-Epoch",&grant.epoch.to_string())
        .send_json(payload)).map_err(|e|format!("SCHEDULE_UPLOAD_FAILED {e}"))?;
    let result:Value=response.into_json().map_err(|e|e.to_string())?;
    if result["ok"]!=true{return Err("Schedule sync not acknowledged".into())}
    fs::write(ack,digest).map_err(|e|e.to_string())?;
    Ok(true)
}
