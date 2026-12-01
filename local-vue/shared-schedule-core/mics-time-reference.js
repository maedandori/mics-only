// MICS plan may be revised incorrectly: valid production forecasts take precedence.
export function parseMicsTime(value){
 if(typeof value!=='string'||!value.trim())return null;
 const raw=value.trim();
 const local=/^\d{4}-\d{2}-\d{2}[ T]\d{2}:\d{2}(?::\d{2}(?:\.\d+)?)?$/;
 const ms=Date.parse(local.test(raw)?raw.replace(' ','T')+'+09:00':raw);
 return Number.isFinite(ms)?ms:null;
}
export function selectMicsReferenceTime({forecastMs,plannedAt}){
 const forecast=Number.isFinite(forecastMs)?forecastMs:null;
 if(forecast!==null)return {ms:forecast,source:'forecast'};
 const planned=parseMicsTime(plannedAt);
 return {ms:planned,source:planned===null?null:'mics'};
}
export function effectiveMoldCycle(machine){
 for(const value of [machine?.cycle_seconds,machine?.mold_cycle_seconds]){
  const n=Number(value);
  if(value!=null&&Number.isFinite(n)&&n>0)return n;
 }
 return null;
}
const quantity=v=>v!=null&&v!==''&&Number.isSafeInteger(Number(v))&&Number(v)>=0?Number(v):null;
const running=m=>['200','210'].includes(String(m?.status_code||''));
function validSample(machine,nowMs){
 const sampled=parseMicsTime(machine?.sampled_at);
 return Number.isFinite(nowMs)&&sampled!==null&&sampled<=nowMs+60000&&nowMs-sampled<=86400000?sampled:null;
}
export function liveMicsQuantities(machine,nowMs=Date.now()){
 const plan=quantity(machine?.qty_plan),baseOk=quantity(machine?.qty_ok)??0;
 const baseRemaining=quantity(machine?.qty_remaining)??(plan===null||quantity(machine?.qty_ok)===null?null:Math.max(0,plan-baseOk));
 // Only the MICS snapshot can confirm good/remaining counts. Extrapolating
 // production through a delayed or disconnected sample can invent products.
 return {qty_ok:baseOk,qty_remaining:baseRemaining};
}
export function forecastMicsEnd(machine,nowMs=Date.now(),displayedRemaining=liveMicsQuantities(machine,nowMs).qty_remaining){
 if(!running(machine)||validSample(machine,nowMs)===null)return null;
 const cycle=effectiveMoldCycle(machine),pick=Number(machine?.pick_qty),remaining=quantity(displayedRemaining);
 if(cycle===null||!Number.isSafeInteger(pick)||pick<=0||remaining===null)return null;
 // Use the actual remaining quantity displayed in the node, anchored to now.
 const end=nowMs+Math.ceil(remaining/pick)*cycle*1000;
 return Number.isFinite(end)&&end<=8640000000000000?end:null;
}
export function nextMicsScheduledRow(machine,schedule,nowMs){
 const rows=Array.isArray(schedule?.rows)?schedule.rows:[];
 const key=v=>String(v||'').trim().normalize('NFKC').toUpperCase();
 const order=key(machine?.order_no),mold=key(machine?.mold_no);
 if(!order)return null;
 const sorted=rows.filter(r=>parseMicsTime(r?.start_at)!==null).slice().sort((a,b)=>parseMicsTime(a.start_at)-parseMicsTime(b.start_at)||String(a.sequence||'').localeCompare(String(b.sequence||''),undefined,{numeric:true}));
 const matches=sorted.map((row,index)=>({row,index})).filter(({row})=>key(row.order_no)===order&&(!mold||key(row.mold_no)===mold)&&parseMicsTime(row.start_at)<=nowMs);
 const current=matches[matches.length-1];
 return current?sorted[current.index+1]||null:null;
}
export function nextMicsScheduledStart(machine,schedule,nowMs){
 return nextMicsScheduledRow(machine,schedule,nowMs)?.start_at||null;
}


// Display projection only: never mutate the raw MICS schedule or move later orders.
export function projectMicsSchedule(machine,schedule,nowMs=Date.now()){
 const next=nextMicsScheduledRow(machine,schedule,nowMs);
 const forecast=forecastMicsEnd(machine,nowMs);
 if(!next||forecast===null)return schedule;
 const date=new Date(forecast+9*3600000);
 if(!Number.isFinite(date.getTime()))return schedule;
 const at=date.toISOString().slice(0,19).replace('T',' ');
 return {...schedule,rows:schedule.rows.map(row=>row===next?{...row,planned_start_at:row.start_at,start_at:at,forecast_source:'cycle'}:row)};
}
export function projectMicsSchedules(machines,schedules,nowMs=Date.now()){
 if(!schedules||!Array.isArray(machines))return schedules;
 const byNo=new Map(machines.map(m=>[Number(m.machine_no),m]));
 const project=(schedule,no)=>projectMicsSchedule(byNo.get(Number(schedule?.machine_no??no)),schedule,nowMs);
 if(Array.isArray(schedules))return schedules.map(s=>project(s,s?.machine_no));
 return Object.fromEntries(Object.entries(schedules).map(([no,schedule])=>[no,project(schedule,no)]));
}
