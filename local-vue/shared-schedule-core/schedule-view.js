// Pure snapshot presentation adapter. No network, timers or database access.
import {annotateSchedule,scheduleResolvers,normalizeMold,applyRepeatedChangeTimes,projectPendingChangeTimes,sampleDisplayColors} from './schedule-core.js';
import {normalizeColorText,COLOR_RESOLVER_VERSION} from './mics-color-match.js';
const text=v=>String(v??'').trim();
const stamp=v=>text(v).replace('T',' ').slice(0,19);
const planned=r=>stamp(r?.planned_start_at||r?.start_at);
export function productionOrder(rows){
 return [...(rows||[])].sort((a,b)=>planned(a).localeCompare(planned(b))||text(a.sequence).localeCompare(text(b.sequence),undefined,{numeric:true}));
}
const identity=r=>JSON.stringify([text(r?.sequence),text(r?.order_no),text(r?.mold_no),text(r?.mold_name),text(r?.product_name),text(r?.color),text(r?.parts_no),text(r?.main_material_code),text(r?.main_material_name),planned(r)]);
// Compact deterministic UI invalidation key, not an authentication mechanism.
// Server verifies the cryptographic raw/rule digests before sending annotations.
export function aliasViewKey(cfg={}){
 const groups=['color','mold','stamp'].map(k=>(Array.isArray(cfg[k])?cfg[k]:[]).map(g=>{
  const canonical=text(g?.canonical);
  const aliases=Array.isArray(g?.aliases)?g.aliases:text(g?.aliases).split(/[,、\n]/);
  return [canonical,[...new Set([canonical,...aliases.map(text)].filter(Boolean))].sort()];
 }).filter(g=>g[0]));
 const raw=JSON.stringify([COLOR_RESOLVER_VERSION,10,groups]);
 let h=14695981039346656037n;
 for(let i=0;i<raw.length;i++)h=BigInt.asUintN(64,(h^BigInt(raw.charCodeAt(i)))*1099511628211n);
 return h.toString(16).padStart(16,'0');
}
const fields=['prevMold','prevMoldName','prevColor','curColor','prevStamp','curStamp','prevMoldAlias','curMoldAlias','prevResin','curResin'];
const allowed=new Set(['型替え','色替え','樹脂替え','刻印替え','刻印確認','サンプル','サンプル終了']);
export function makeScheduleView(items,cfg,source){
 return {version:1,alias_key:aliasViewKey(cfg),source,items:items.map(item=>[
  identity(item.r),item.types,...fields.map(k=>text(item[k]))
 ])};
}
function decode(entry){
 if(!Array.isArray(entry)||entry.length!==fields.length+2||typeof entry[0]!=='string'||!Array.isArray(entry[1])||!entry[1].every(t=>allowed.has(t))||!entry.slice(2).every(v=>typeof v==='string'))return null;
 return {types:[...entry[1]],...Object.fromEntries(fields.map((k,i)=>[k,entry[i+2]]))};
}
// Attach only to a complete matching snapshot. Duplicated row identities are
// rejected rather than assigning a transition to the wrong order.
export function attachScheduleView(schedule,view){
 if(!schedule||!Array.isArray(schedule.rows)||view?.version!==1||typeof view.alias_key!=='string'||!Array.isArray(view.items)||view.items.length!==schedule.rows.length)return false;
 const byKey=new Map();
 for(const entry of view.items){const decoded=decode(entry);if(!decoded||byKey.has(entry[0]))return false;byKey.set(entry[0],decoded);}
 const keys=schedule.rows.map(identity);
 if(new Set(keys).size!==keys.length||!keys.every(k=>byKey.has(k)))return false;
 for(let i=0;i<schedule.rows.length;i++)schedule.rows[i]._scheduleCore={alias_key:view.alias_key,key:keys[i],count:keys.length,item:byKey.get(keys[i]),source:view.source==='unified-worker-v1'?'unified-worker-v1':null};
 return true;
}
export function attachScheduleViews(snapshot,records){
 for(const record of records||[]){const schedule=snapshot?.schedules?.[record.machine_no];if(schedule)attachScheduleView(schedule,record.schedule_core);}
 return snapshot;
}
function validCore(row,key,count){
 const meta=row?._scheduleCore;
 if(meta?.alias_key!==key||meta.key!==identity(row)||(count!=null&&meta.count!==count))return null;
 const item=meta.item;
 return item&&Array.isArray(item.types)&&item.types.every(t=>allowed.has(t))&&fields.every(k=>typeof item[k]==='string')?item:null;
}
export function cachedScheduleAnnotations(rows,cfg){
 const ordered=productionOrder(rows),key=aliasViewKey(cfg);
 const items=ordered.map(r=>{const item=validCore(r,key,ordered.length);return item?{...item,types:[...item.types],r}:null;});
 return items.length&&items.every(Boolean)?items:null;
}
export function viewScheduleAnnotations(rows,cfg,resolvers=scheduleResolvers(cfg),livePlan=false){
 const ordered=productionOrder(rows);
 const cached=cachedScheduleAnnotations(ordered,cfg);
 const items=cached||annotateSchedule(ordered,resolvers);
 // Hosted custom schedule receives an already projected, row-identity-checked
 // Worker plan. Never add repeat minutes or recompute its live cycle ETA.
 const canonical=Boolean(cached&&ordered.length&&ordered.every(r=>r._scheduleCore?.source==='unified-worker-v1'));
 return canonical?items:livePlan?projectPendingChangeTimes(items):applyRepeatedChangeTimes(items);
}
const eq=(a,b)=>normalizeColorText(a)===normalizeColorText(b);
export function cachedChangeTypes(prevMold,prevColor,row,prevStamp,prevAlias,cfg){
 const item=validCore(row,aliasViewKey(cfg));
 return item&&normalizeMold(item.prevMold)===normalizeMold(prevMold)&&eq(item.prevColor,prevColor)&&eq(item.prevStamp,prevStamp)&&eq(item.prevMoldAlias,prevAlias)?[...item.types]:null;
}
function epoch(v){const s=text(v);if(!s)return NaN;return Date.parse(/^\d{4}-\d{2}-\d{2}[ T]\d{2}:\d{2}(:\d{2})?$/.test(s)?s.replace(' ','T')+'+09:00':s);}
// undefined = cannot safely use canonical result; null = valid schedule, no change.
export function canonicalNextChange(machine,schedule,cfg,now=Date.now()){
 const items=cachedScheduleAnnotations(schedule?.rows||[],cfg)||((schedule?.rows||[]).some(r=>r.main_material_code)?annotateSchedule(productionOrder(schedule.rows),scheduleResolvers(cfg)):null);
 if(!items||!text(machine?.order_no))return undefined;
 const matches=items.map((item,i)=>({item,i})).filter(({item})=>eq(item.r.order_no,machine.order_no)&&(!text(machine.mold_no)||eq(item.r.mold_no,machine.mold_no))&&epoch(item.r.planned_start_at||item.r.start_at)<=now);
 const current=matches.at(-1);if(!current)return undefined;
 let between=0;
 for(let i=current.i+1;i<items.length;i++){
  const item=items[i],row=item.r;
  if(item.types.length)return {row,prevRow:i>0?items[i-1].r:null,types:[...item.types],type:item.types.join('・'),nextColor:sampleDisplayColors(item).curColor,between};
  const start=epoch(row.planned_start_at||row.start_at),end=epoch(row.end_at);
  if(Number.isFinite(start)&&Number.isFinite(end)&&end>start)between+=(end-start)/1000;
 }
 return null;
}
