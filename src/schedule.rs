//! Read-only Firebird schedule cache shared by local dashboard.
use rsfbclient::prelude::*;
use serde_json::{json,Value};
use std::{collections::BTreeSet,fs,path::PathBuf};
use chrono::{Datelike,FixedOffset,SecondsFormat,Utc};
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

// Only existing, explicitly recognized plan fields may supply a planned quantity.
const PLAN_FIELDS:[&str;5]=["QTYPLAN","PLANQTY","MPLANQTY","QTYORDER","ORDERQTY"];
fn coalesce_expr(expressions:Vec<String>)->String{
 match expressions.len(){
  0=>"CAST(NULL AS BIGINT)".to_string(),
  1=>expressions.into_iter().next().unwrap(),
  _=>format!("COALESCE({})",expressions.join(",")),
 }
}
fn plan_columns(fields:&BTreeSet<String>,alias:&str)->Vec<String>{
 PLAN_FIELDS.iter().filter(|c|fields.contains(**c)).map(|c|format!("CASE WHEN {alias}.{c}>0 THEN {alias}.{c} ELSE NULL END")).collect()
}
fn planned_quantity_expr(schedule:&BTreeSet<String>,orders:&BTreeSet<String>)->String{
 let mut sources=plan_columns(schedule,"S");
 let order_fields=plan_columns(orders,"O");
 if !order_fields.is_empty()&&orders.contains("MORDERNO")&&orders.contains("ENTRYNO"){
  let value=coalesce_expr(order_fields);
  let deleted=if orders.contains("DELETEFLG"){" AND COALESCE(O.DELETEFLG,0)=0"}else{""};
  let parts=if orders.contains("PARTSNO")&&schedule.contains("PARTSNO"){" AND O.PARTSNO=S.PARTSNO"}else{""};
  sources.push(format!("(SELECT FIRST 1 {value} FROM MORDER O WHERE O.MORDERNO=S.MORDERNO{parts}{deleted} AND {value} IS NOT NULL ORDER BY O.ENTRYNO DESC)"));
 }
 // MACHINEWORK.QTYPLAN is already used by the live reader. Never substitute
 // a different machine/order; reject ambiguous or nonpositive live values.
 sources.push("(SELECT CASE WHEN MIN(W.QTYPLAN)=MAX(W.QTYPLAN) AND MIN(W.QTYPLAN)>0 THEN MAX(W.QTYPLAN) ELSE NULL END FROM MACHINEWORK W WHERE W.MORDERNO=S.MORDERNO AND W.MACHINENO=S.MACHINENO AND S.MORDERNO IS NOT NULL AND TRIM(CAST(S.MORDERNO AS VARCHAR(60)))<>'')".to_string());
 coalesce_expr(sources)
}
fn quantity_fields(fields:&BTreeSet<String>)->String{
 fields.iter().filter(|f|f.contains("QTY")||f.contains("PLAN")||f.contains("QUANTITY")||f.contains("COUNT")).cloned().collect::<Vec<_>>().join(",")
}
// Older MICS schemas may lack these fields. Missing/invalid values must
// stay unknown rather than silently becoming an unlocked schedule.
fn confirmation_column(fields:&BTreeSet<String>,name:&str)->String{
 if fields.contains(name){format!("COALESCE(TRIM(CAST(S.{name} AS VARCHAR(40))), '')")}else{"''".into()}
}
fn confirmation_integer(raw:&str)->Option<i64>{
 parse_plan_quantity(raw).filter(|n|*n<=2_147_483_647)
}
fn parse_plan_quantity(raw:&str)->Option<i64>{
 let raw=raw.trim();
 // Firebird scaled NUMERIC values may be rendered as 1500.000.
 let integer=match raw.split_once('.'){
  Some((n,f)) if !f.is_empty()&&f.bytes().all(|b|b==b'0')=>n,
  Some(_)=>return None,
  None=>raw,
 };
 integer.parse::<i64>().ok().filter(|n|*n>=0&&*n<=9_007_199_254_740_991)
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
 let plan_expr=planned_quantity_expr(&known,&morder_known);
 let schedule_status=confirmation_column(&known,"STATUS");
 let lock_seq=confirmation_column(&known,"LOCKSEQ");
 let protect_flg=confirmation_column(&known,"PROTECTFLG");
 // Log schema names only, not production orders or credentials, once per process.
 static LOGGED_PLAN_SCHEMA:std::sync::OnceLock<()>=std::sync::OnceLock::new();
 LOGGED_PLAN_SCHEMA.get_or_init(||{
  println!("SCHEDULE_PLAN_SCHEMA SCHEDULE=[{}] MORDER=[{}]",quantity_fields(&known),quantity_fields(&morder_known));
 });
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
  (COALESCE(TRIM(CAST(S.CALCQTYMREMAIN AS VARCHAR(40))), '') || '|' || COALESCE(TRIM(CAST({plan_expr} AS VARCHAR(40))), '') || '|' || {schedule_status} || '|' || {lock_seq} || '|' || {protect_flg}) \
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
  let mut fields=qty_pair.split('|');
  let remaining=fields.next().unwrap_or("");
  let plan_raw=fields.next().unwrap_or("");
  let schedule_status=confirmation_integer(fields.next().unwrap_or(""));
  let lock_seq=confirmation_integer(fields.next().unwrap_or(""));
  let protect_flg=confirmation_integer(fields.next().unwrap_or(""));
  let number=machine.parse::<i32>().map_err(|_|"Invalid machine number")?;
  if !MACHINES.contains(&number){return Err("Unexpected machine number".into())}
  let profile=materials.get(&parts_no);
  let material_names=profile.map(|p|p.details.iter().map(|d|d.name.clone()).collect::<Vec<_>>()).unwrap_or_default();
  let material_details=profile.map(|p|p.details.iter().map(|d|json!({"name":d.name,"percentage":d.percentage})).collect::<Vec<_>>()).unwrap_or_default();
  let part_weight_raw=profile.and_then(|p|p.part_weight_raw.clone());
  let main_material=profile.and_then(|p|p.main_material.as_ref());
  if !material_names.is_empty(){mapped+=1;}
  out.push(json!({"machine_no":number,"sequence":sequence,"order_no":order,
   "schedule_status":schedule_status,"lock_seq":lock_seq,"protect_flg":protect_flg,
   "parts_no":parts_no,"qty_plan":parse_plan_quantity(plan_raw),"qty_remaining":remaining.trim().parse::<i64>().ok().filter(|n|*n>=0),"material_names":material_names,
   "material_details":material_details,"part_weight_raw":part_weight_raw,
   "main_material_code":main_material.map(|x|x.0.as_str()),"main_material_name":main_material.map(|x|x.1.as_str()),
   "product_name":product,"tool_entry_no":entry,"mold_no":mold_no,
   "mold_name":mold_name,"color":color,"start_at":normalize_time(&start)?,
   "end_at":if end.is_empty(){Value::Null}else{json!(normalize_time(&end)?)} }));
 }
 let missing=out.iter().filter(|r|r["qty_plan"].is_null()).count();
 static LAST_PLAN_COVERAGE:std::sync::Mutex<Option<(usize,usize)>>=std::sync::Mutex::new(None);
 if let Ok(mut last)=LAST_PLAN_COVERAGE.lock(){
  let current=(out.len(),missing);
  if *last!=Some(current){
   println!("SCHEDULE_PLAN_COVERAGE total={} present={} missing={}",current.0,current.0-current.1,current.1);
   *last=Some(current);
  }
 }
 println!("SCHEDULE_MATERIAL_MATCH matched={} total={}",mapped,out.len());
 Ok(out)
}

pub fn local_path()->PathBuf {
    super::local_web::default_snapshot_path().with_file_name("schedule-local.json")
}
pub fn collect(c:&super::Config,password:&str)->Result<Value,String>{
    let (from,_to,local_end)=window();
    let sampled_at=Utc::now().to_rfc3339_opts(SecondsFormat::Millis,true);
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
        let mut collected=cache;
        collected["schedule_sampled_at"]=json!(sampled_at);
        return Ok(collected)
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
    let mut collected=cache;
    collected["schedule_sampled_at"]=json!(sampled_at);
    Ok(collected)
}

// Do not trust a disk acknowledgement from another lease or previous process.
// Only the content digest drives change detection; the first sampled timestamp
// is kept stable while retrying the same content under the same lease.
#[derive(Default)]
pub struct UploadState{
    epoch:Option<u64>,
    acknowledged:Option<String>,
    pending:Option<(String,String)>,
}
impl UploadState{
    pub fn reset(&mut self){*self=Self::default();}
    fn revision(&mut self,epoch:u64,digest:&str,sampled_at:&str)->Option<String>{
        if self.epoch!=Some(epoch){
            self.reset();self.epoch=Some(epoch);
        }
        // A failed changed upload may have been committed remotely despite the error.
        if self.pending.is_none()&&self.acknowledged.as_deref()==Some(digest){return None}
        if let Some((old,revision))=&self.pending{
            if old==digest{return Some(revision.clone())}
        }
        self.pending=Some((digest.to_owned(),sampled_at.to_owned()));
        Some(sampled_at.to_owned())
    }
    fn acknowledge(&mut self,digest:String){
        self.acknowledged=Some(digest);
        self.pending=None;
    }
}

pub fn upload_if_changed(c:&super::Config,token:&str,grant:&super::Lease,cache:&Value,state:&mut UploadState)->Result<bool,String>{
    // Stable daily JST boundary prevents needless writes on each poll.
    let jst=FixedOffset::east_opt(9*3600).expect("JST");
    let sampled_at=cache["schedule_sampled_at"].as_str().ok_or("Missing Firebird schedule sample timestamp")?;
    let sample_time=chrono::DateTime::parse_from_rfc3339(sampled_at).map_err(|_|"Invalid Firebird schedule sample timestamp")?;
    let from_owned=sample_time.with_timezone(&jst).date_naive().and_hms_opt(0,0,0).expect("day start").format("%Y-%m-%d %H:%M:%S").to_string();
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
    let mut payload=json!({"source":"mics-print-schedule","window_start":from,"window_end":to,
        "machines":MACHINES,"rows":rows});
    let bytes=serde_json::to_vec(&payload).map_err(|e|e.to_string())?;
    let digest=format!("{:x}",Sha256::digest(&bytes));
    let ack=local_path().with_file_name("schedule-last-ack.sha256");
    if !grant.valid(&c.agent_id){return Err("Lease expired before schedule upload".into())}
    let Some(revision)=state.revision(grant.epoch,&digest,sampled_at) else{return Ok(false)};
    payload["schedule_sampled_at"]=json!(revision);
    // A changed schedule uses its own HTTPS request so a slow database ACK
    // cannot block lease renewal and live machine frames on the single socket.
    // The server serializes both transports through the same coordinator.
    // Never send a second transport copy of an uncertain request.
    let endpoint=format!("{}/schedule",c.coordinator_url.trim_end_matches('/'));
    let response=super::traffic::http("schedule",true,||super::client().post(&endpoint)
        .set("Authorization",&format!("Bearer {token}"))
        .set("X-Mics-Agent-Id",&c.agent_id)
        .set("X-Mics-Lease-Token",&grant.lease_token)
        .set("X-Mics-Lease-Epoch",&grant.epoch.to_string())
        .send_json(payload)).map_err(|e|format!("SCHEDULE_UPLOAD_FAILED {e}"))?;
    let result:Value=response.into_json().map_err(|e|e.to_string())?;
    if result["ok"]!=true{return Err("Schedule sync not acknowledged".into())}
    state.acknowledge(digest.clone());
    fs::write(ack,digest).map_err(|e|e.to_string())?;
    Ok(true)
}

#[cfg(test)]
mod planned_quantity_tests{
 use super::*;
 fn set(values:&[&str])->BTreeSet<String>{values.iter().map(|v|v.to_string()).collect()}
 #[test]
 fn scaled_integer_quantities_are_not_lost(){
  for (raw,expected) in [("1500",Some(1500)),("1500.000",Some(1500)),(" 0.00 ",Some(0)),("12.25",None),("",None),("-1",None),("9007199254740992",None)]{
   assert_eq!(parse_plan_quantity(raw),expected);
  }
 }
 #[test]
 fn plans_consider_all_available_columns_and_use_exact_order_machine_fallback(){
  let expr=planned_quantity_expr(&set(&["PARTSNO","QTYPLAN","PLANQTY"]),&set(&["MORDERNO","ENTRYNO","PARTSNO","QTYPLAN","ORDERQTY","DELETEFLG"]));
  for expected in ["S.QTYPLAN","S.PLANQTY","O.QTYPLAN","O.ORDERQTY","O.MORDERNO=S.MORDERNO","O.PARTSNO=S.PARTSNO","W.MORDERNO=S.MORDERNO","W.MACHINENO=S.MACHINENO","MIN(W.QTYPLAN)=MAX(W.QTYPLAN)"]{assert!(expr.contains(expected),"{expr}");}
  assert!(!expr.contains("CALCQTYMREMAIN"));
 }
 #[test]
 fn unknown_schema_does_not_guess_plan_or_reference_missing_order_columns(){
  let expr=planned_quantity_expr(&set(&["CALCQTYMREMAIN"]),&set(&["QTYPLAN"]));
  assert!(!expr.contains("FROM MORDER"));
  assert!(!expr.contains("CALCQTYMREMAIN"));
  assert!(expr.contains("W.QTYPLAN"));
 }
}

#[cfg(test)]
mod revision_tests{
 use super::*;
 #[test] fn stable_revision_for_retries_and_new_lease_resends(){
  let mut state=UploadState::default();
  assert_eq!(state.revision(8,"A","first").as_deref(),Some("first"));
  assert_eq!(state.revision(8,"A","later").as_deref(),Some("first"));
  state.acknowledge("A".into());
  assert_eq!(state.revision(8,"A","later"),None);
  assert_eq!(state.revision(8,"B","changed").as_deref(),Some("changed"));
  assert_eq!(state.revision(8,"A","reverted").as_deref(),Some("reverted"));
  assert_eq!(state.revision(9,"A","new-lease").as_deref(),Some("new-lease"));
  state.acknowledge("A".into());
  state.reset();
  assert_eq!(state.revision(9,"A","restart").as_deref(),Some("restart"));
 }
}

#[cfg(test)]
mod confirmation_tests {
 use super::*;
 #[test]
 fn optional_confirmation_columns_are_safe(){
  let fields=BTreeSet::from(["LOCKSEQ".to_string(),"STATUS".to_string()]);
  assert!(confirmation_column(&fields,"LOCKSEQ").contains("S.LOCKSEQ"));
  assert_eq!(confirmation_column(&fields,"PROTECTFLG"),"''");
  assert_eq!(confirmation_integer("99999"),Some(99999));
  assert_eq!(confirmation_integer("1.000"),Some(1));
  for raw in ["","NULL","-1","1.5","2147483648"]{assert_eq!(confirmation_integer(raw),None);}
 }
}
