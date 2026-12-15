// Canonical, side-effect-free schedule transition engine shared by Worker and browser.
import {buildColorRules,resolveColorRule,normalizeColorText} from './mics-color-match.js';
export const normalizeMold=v=>normalizeColorText(v).replace(/[-_](?:BPP|[A-Z]{1,3}\d*)$/,'');
const sampleFields=row=>[row?.color,row?.product_name,row?.mold_name,row?.parts_no];
const sampleText=row=>sampleFields(row).join(' ').normalize('NFKC');
// Real MICS sample orders may have a full product description ending in テスト,
// with no mold or raw color. Keep discontinued test descriptions excluded.
const productTrial=row=>{const name=normalizeColorText(row?.product_name);return !name.includes('廃番')&&(name.includes('テスト')||/\bTEST\b/i.test(String(row?.product_name??'').normalize('NFKC')));};
const literalSample=row=>/サンプル|\bSAMPLE\b/i.test(sampleText(row))||productTrial(row)||sampleFields(row).some(v=>/^(?:テスト|TEST)$/i.test(normalizeColorText(v)));
const sampleLabel=v=>normalizeColorText(v)==='サンプル'||normalizeColorText(v)==='SAMPLE';
export const isSample=(row,resolvers)=>literalSample(row)||/テスト|TEST/i.test(sampleText(row))||Boolean(resolvers?.sample?.(row));
export function matchScheduleAlias(value,groups=[]){
 const text=normalizeColorText(value), matches=[];
 for(const group of Array.isArray(groups)?groups:[]){
  const canonical=String(group?.canonical??'').trim();
  if(!canonical)continue;
  for(const raw of [canonical,...(Array.isArray(group.aliases)?group.aliases:[])]){
   const token=normalizeColorText(raw);
   if(!token)continue;
   const ascii=/^[A-Z0-9]+$/.test(token);
   const found=ascii?new RegExp('(?:^|[^A-Z0-9])'+token+'(?=$|[^A-Z0-9])').test(String(value??'').normalize('NFKC').toUpperCase()):text.includes(token);
   if(found)matches.push({canonical,token});
  }
 }
 return matches.sort((a,b)=>b.token.length-a.token.length)[0]?.canonical||'';
}
export function scheduleResolvers(cfg={},rules=buildColorRules(cfg.color)){
 const sampleRules=rules.filter(rule=>sampleLabel(rule.label));
 const sampleGroups=[...(cfg.mold||[]),...(cfg.stamp||[])].filter(group=>sampleLabel(group?.canonical));
 return {
  sample:row=>literalSample(row)||(sampleRules.length>0&&Boolean(resolveColorRule({...row,product_name:[row?.product_name,row?.mold_name,row?.parts_no].join(' ')},sampleRules)?.recognized))||(sampleGroups.length>0&&Boolean(matchScheduleAlias(sampleText(row),sampleGroups))),
  color:row=>resolveColorRule(row,rules)?.label||'',
  stamp:row=>matchScheduleAlias(row?.product_name,cfg.stamp),
  moldAlias:row=>matchScheduleAlias([row?.product_name,row?.mold_name].join(' '),cfg.mold)
 };
}
// Explicit RESIN identity only; never infer from color or mixture labels.
export function mainResinIdentity(row){
 return {resinCode:String(row?.main_material_code??'').trim(),resinName:String(row?.main_material_name??'').trim()};
}
export function transitionTypes(previous,next){
 // Sample orders are visible milestones, not inferred physical mold/color changes.
 if(next.sample)return next.sampleEvent?['サンプル']:[];
 if(!previous?.mold)return [];
 const types=[];
 const moldChanged=Boolean(next.mold&&(normalizeMold(previous.mold)!==normalizeMold(next.mold)||
  (previous.moldAlias&&next.moldAlias&&normalizeColorText(previous.moldAlias)!==normalizeColorText(next.moldAlias))));
 if(moldChanged)types.push('型替え');
 if(previous.color&&next.color&&normalizeColorText(previous.color)!==normalizeColorText(next.color))types.push('色替え');
 if(!moldChanged&&next.hasMold&&previous.partsNo&&next.partsNo&&previous.partsNo!==next.partsNo&&
    previous.resinCode&&next.resinCode&&previous.resinCode!==next.resinCode)types.push('樹脂替え');
 if(moldChanged){if(next.stamp)types.push('刻印確認');}
 // Same physical mold: a product-code transition involving 丸穴 requires
 // a stamp swap in either direction, regardless of the named stamp.
 // Older rows without product codes can use distinct product names; the
 // positional legacy detector lacks previous product identity, so retain
 // its stamp-difference fallback only when identity is unavailable.
 else if(next.hasMold&&[previous.moldAlias,next.moldAlias].some(alias=>normalizeColorText(alias)==='丸穴')){
  const a=String(previous.partsNo??'').trim(),b=String(next.partsNo??'').trim();
  const oldName=normalizeColorText(previous.productName),newName=normalizeColorText(next.productName);
  const differentProduct=a&&b?a!==b:oldName&&newName?oldName!==newName:
   normalizeColorText(previous.stamp)!==normalizeColorText(next.stamp);
  if(differentProduct)types.push('刻印替え');
 }
 return types;
}
function describe(row,resolvers){
 const sampleEvent=literalSample(row)||Boolean(resolvers.sample?.(row));
 const sample=sampleEvent||isSample(row);
 return {sample,sampleEvent,mold:row?.mold_no||'',hasMold:Boolean(row?.mold_no),
  moldName:row?.mold_name||'',productName:row?.product_name||'',partsNo:String(row?.parts_no??'').trim(),...mainResinIdentity(row),color:sample?'':resolvers.color(row),
  stamp:sample?'':resolvers.stamp(row),moldAlias:sample?'':resolvers.moldAlias(row)};
}
export function detectScheduleChange(prevMold,prevColor,row,prevStamp,prevMoldAlias,resolvers){
 if(!row)return [];
 return transitionTypes({mold:prevMold,color:prevColor,stamp:prevStamp,moldAlias:prevMoldAlias},describe(row,resolvers));
}
// A sample row can lack a TOOL code even when it uses the next production mold.
// Exact explicit mold codes take precedence. Otherwise compare normalized
// product/mold names and exclusive model tokens (e.g. 140M vs TS-170M).
// Never infer a change from a generic test name or a model shared by both sides.
function sampleMoldSide(row,before,after){
 const oldCode=normalizeMold(before?.mold_no),newCode=normalizeMold(after?.mold_no),code=normalizeMold(row?.mold_no);
 if(!oldCode||!newCode||oldCode===newCode)return 'unknown';
 if(code)return code===newCode?'after':code===oldCode?'before':'other';
 const names=r=>[r?.product_name,r?.mold_name].map(v=>normalizeColorText(v).replace(/サンプル|テスト|SAMPLE|TEST/g,'')).filter(v=>v.length>=5);
 const trial=names(row),old=names(before),next=names(after);
 const exact=(a,b)=>a.some(x=>b.some(y=>x===y));
 const oldExact=exact(trial,old),newExact=exact(trial,next);
 if(oldExact||newExact)return oldExact===newExact?'unknown':newExact?'after':'before';
 // Model tokens retain suffixes: 170M and 170ML must not be conflated.
 const models=r=>new Set([r?.product_name,r?.mold_name].flatMap(v=>String(v??'').normalize('NFKC').toUpperCase().match(/(?:^|[^A-Z0-9])\d{2,4}[A-Z]{1,3}(?![A-Z0-9])/g)||[]).map(x=>x.replace(/^[^0-9]+/,'')));
 const t=models(row),p=models(before),n=models(after);
 const oldHit=[...t].some(x=>p.has(x)),newHit=[...t].some(x=>n.has(x));
 if(oldHit===newHit)return 'unknown';
 return newHit?'after':'before';
}
function relocateSampleMoldChanges(items,resolvers){
 // Only move an already proven physical mold change at the sample exit.
 // Preserve one change, do not synthesize a TOOL number or a second setup.
 let begin=-1,previous=null,entryPrevious=null;
 for(let i=0;i<items.length;i++){
  const item=items[i];
  if(item.types.includes('サンプル')){begin=i;entryPrevious=previous;continue;}
  if(isSample(item.r,resolvers)){continue;}
  if(item.types.includes('サンプル終了')&&begin>=0&&entryPrevious&&item.types.includes('型替え')){
   const sides=items.slice(begin,i).map(x=>sampleMoldSide(x.r,entryPrevious.r,item.r));
   if(sides[0]==='after'&&sides.every(x=>x==='after'||x==='unknown')){
    const entry=items[begin];
    entry.types=['型替え',...entry.types];
    item.types=item.types.filter(t=>t!=='型替え');
    item.prevMold=item.r.mold_no||item.prevMold;
    item.prevMoldName=item.r.mold_name||item.prevMoldName;
   }
  }
  begin=-1;entryPrevious=null;
  if(item.r?.mold_no)previous=item;
 }
 return items;
}
// Input order is production order. Forecasting must not reorder transitions.
export function annotateSchedule(rows,resolvers){
 let previous={mold:'',moldName:'',color:'',stamp:'',moldAlias:''};
 let inSample=false;
 const items=(rows||[]).map(r=>{
  const current=describe(r,resolvers),p=previous;
  const types=transitionTypes(p,current);
  // A consecutive sample run is one temporary color interval. Keep physical
  // state intact for normal changes and Excel, but mark both display boundaries.
  if(current.sampleEvent){if(inSample)types.length=0;inSample=true;}
  else if(!current.sample&&inSample){types.push('サンプル終了');inSample=false;}
  if(!current.sample){
   previous={...p,color:current.color,resinCode:'',resinName:'',partsNo:'',productName:''};
   if(current.hasMold)previous={...current};
  }
  return {r,types,prevMold:p.mold,prevMoldName:p.moldName,prevColor:p.color,
   curColor:current.color,prevStamp:p.stamp,curStamp:current.stamp,
   prevMoldAlias:p.moldAlias,curMoldAlias:current.moldAlias,prevResin:p.resinName||p.resinCode||'',curResin:current.resinName||current.resinCode||''};
 });
 return relocateSampleMoldChanges(items,resolvers);
}
// Display colors are separate from the physical color history consumed by Excel.
export function sampleDisplayColors(item){
 return {prevColor:item.types.includes('サンプル終了')?'サンプル':item.prevColor||'',curColor:item.types.includes('サンプル')?'サンプル':item.curColor||''};
}
export function sortSchedule(rows){
 return Array.isArray(rows)?[...rows].sort((a,b)=>String(a?.start_at||'').localeCompare(String(b?.start_at||''))||
  String(a?.sequence??'').localeCompare(String(b?.sequence??''),undefined,{numeric:true})):[];
}

// Factory JST and exact-order carryover, shared across schedule views.
export const scheduleEpoch=value=>Date.parse(String(value||'').replace(' ','T')+'+09:00');
export const shiftDateOffset=(day,offset)=>new Date(Date.parse(day+'T00:00:00Z')+offset*86400000).toISOString().slice(0,10);
export const isActiveChange=live=>['100','410','440','490'].includes(String(live?.status_code||''));
export const sameActiveOrder=(row,live)=>Boolean(row?.order_no&&live?.order_no&&String(row.order_no)===String(live.order_no)&&isActiveChange(live));
export function scheduleShiftWindow(date,shift){
 if(shift==='day')return {start:date+' 07:30:00',end:date+' 19:00:00',lookbackStart:date+' 07:00:00'};
 return {start:date+' 19:00:00',end:shiftDateOffset(date,1)+' 07:30:00',lookbackStart:date+' 18:30:00'};
}
export function schedulePreShift(row,window,nowMs,live){
 const at=String(row?.start_at||'');
 if(at<window.lookbackStart||at>=window.start)return null;
 const scheduled=scheduleEpoch(at);
 if(!Number.isFinite(scheduled))return null;
 if(scheduled>=nowMs)return {carryover:false,status:''};
 return sameActiveOrder(row,live)?{carryover:true,status:String(live.status_code)}:null;
}
export function activePriorSchedule(items,window,nowMs,live,date){
 if(!isActiveChange(live)||nowMs<scheduleEpoch(window.lookbackStart)||nowMs>=scheduleEpoch(window.end))return null;
 return items.filter(item=>{
  const row=item.row||item.r;
  return row&&!isSample(row)&&sameActiveOrder(row,live)&&row.start_at<window.start&&
   row.start_at>=shiftDateOffset(date,-1)+' 07:30:00'&&scheduleEpoch(row.start_at)<=nowMs;
 }).sort((a,b)=>String((b.row||b.r).start_at).localeCompare(String((a.row||a.r).start_at)))[0]||null;
}

// Repeated change estimates are a display/dispatch plan, not raw MICS timestamps.
// Per machine and original JST shift, count consecutive changes of the same kind.
// Switching between mold and color starts a new run. The nth consecutive
// change is its OWN original planned time plus (n-1)*duration, not the prior
// change's projected time. A combined mold/color operation counts as mold.
// A fresh live cycle ETA replaces the estimate for the immediate next order.
export const REPEAT_CHANGE_MINUTES=Object.freeze({mold:60,color:30});
// MICS placeholder 000 is also used by real sample/test orders. A stop
// boundary requires a production-adjustment/stop description and no mold;
// a blank TOOL code or 000 alone must not interrupt a production forecast.
export function isScheduleStop(row){
 if(!row||String(row.mold_no??'').trim()||isSample(row))return false;
 const name=normalizeColorText(row.product_name);
 return name.includes('生産調整')||name.includes('スタート未定')||name==='停止'||name==='生産停止';
}
export function applyRepeatedChangeTimes(items){
 const runs=new Map();
 return (items||[]).map(item=>{
  const prop=item.r?'r':'row',row=item[prop];
  if(!row)return item;
  if(isScheduleStop(row)){
   const prefix=String(row.machine_no??'')+'|';
   for(const key of runs.keys())if(key.startsWith(prefix))runs.delete(key);
   return item;
  }
  const kinds=item.types||item.kinds||[];
  const kind=kinds.includes('型替え')||kinds.includes('mold')?'mold':kinds.includes('色替え')||kinds.includes('color')?'color':null;
  if(!kind)return item;
  const planned=row.planned_start_at||row.start_at,raw=scheduleEpoch(planned),at=scheduleEpoch(row.start_at);
  if(!Number.isFinite(raw)||!Number.isFinite(at))return item;
  const local=new Date(raw+9*3600000),minutes=local.getUTCHours()*60+local.getUTCMinutes();
  const day=new Date(local.getTime()-(minutes<450?86400000:0)).toISOString().slice(0,10);
  const shift=minutes>=450&&minutes<1140?'day':'night';
  const key=String(row.machine_no??'')+'|'+day+'|'+shift;
  const previous=runs.get(key);
  const count=previous?.kind===kind?previous.count+1:0;
  runs.set(key,{kind,count});
  if(row.forecast_source==='cycle')return item;
  const next=raw+count*REPEAT_CHANGE_MINUTES[kind]*60000;
  if(count===0&&row.forecast_source==='repeat_change'){
   const {forecast_source,planned_start_at,...rest}=row;
   return {...item,[prop]:{...rest,start_at:planned}};
  }
  if(next===at)return item;
  const start_at=new Date(next+9*3600000).toISOString().slice(0,19).replace('T',' ');
  return {...item,[prop]:{...row,planned_start_at:planned,start_at,forecast_source:'repeat_change'}};
 });
}

// Projected rows must remain in original plan order and keep planned_start_at
// on the cycle anchor. Offsets reset after the running order changes or an
// explicit production stop: the restart is a new independently planned block.
export function projectPendingChangeTimes(items){
 const pendingStart=items.findIndex(item=>(item.row||item.r)?.forecast_source==='cycle');
 if(pendingStart<0)return applyRepeatedChangeTimes(items);
 const anchor=items[pendingStart].row||items[pendingStart].r;
 let delta=scheduleEpoch(anchor.start_at)-scheduleEpoch(anchor.planned_start_at);
 const pending=applyRepeatedChangeTimes(items.slice(pendingStart));
 return [...items.slice(0,pendingStart),...pending.map((item,i)=>{
  const prop=item.r?'r':'row',row=item[prop];
  if(!row)return item;
  // Keep the projected beginning of a stop when it is the cycle anchor,
  // but do not move the stop's planned restart or later production orders.
  if(isScheduleStop(row)){delta=0;return item;}
  if(i===0||!Number.isFinite(delta)||delta===0)return item;
  const at=scheduleEpoch(row.start_at),planned=row.planned_start_at||row.start_at;
  if(!Number.isFinite(at))return item;
  const date=new Date(at+delta+9*3600000);
  if(!Number.isFinite(date.getTime()))return item;
  return {...item,[prop]:{...row,planned_start_at:planned,start_at:date.toISOString().slice(0,19).replace('T',' '),forecast_source:'node_anchor'}};
 })];
}
