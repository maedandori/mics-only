import {schedulePreShift} from './schedule-core.js';
// Material recognition is based on actual MICS resin names, not product labels.
// Restrict short names (AS, PC) to token boundaries to avoid false positives.
const PATTERNS = [
 ['ABS',/(^|[^A-Z0-9])ABS(?=$|[^A-Z0-9])/],
 ['PS-TH21',/(^|[^A-Z0-9])PS-TH21(?=$|[^A-Z0-9])/],
 ['PC',/(^|[^A-Z0-9])PC(?=$|[^A-Z0-9])/],
 ['ナイロン',/ナイロン|(^|[^A-Z0-9])NYLON(?=$|[^A-Z0-9])/],
 ['AS',/(^|[^A-Z0-9])AS(?=$|[^A-Z0-9])/],
 ['H-50',/(^|[^A-Z0-9])H-50(?=$|[^A-Z0-9])/],
];

export function dryingMaterials(row) {
 const names = [
  ...(Array.isArray(row?.material_names)?row.material_names:[]),
  ...(Array.isArray(row?.material_details)?row.material_details.map(x=>x?.name):[]),
 ].filter(x=>typeof x==='string'&&x.trim().length);
 const normalizedNames = names.map(name => name.normalize('NFKC').toUpperCase().replace(/[‐‑‒–—−]/g,'-'));
 const matches = new Set();
 for (const [kind, pattern] of PATTERNS) {
  if (normalizedNames.some(normalized => pattern.test(normalized))) matches.add(kind);
 }
 return [...matches];
}

// Factory-provided operating conditions, not generic resin specifications.
// Use the maximum duration for planning; preserve the full allowed range.
export const DRYING_CONDITIONS = Object.freeze({
 ABS:Object.freeze({temperature_c:80,min_hours:3,max_hours:5}),
 AS:Object.freeze({temperature_c:80,min_hours:3,max_hours:4}),
 'H-50':Object.freeze({temperature_c:70,min_hours:3,max_hours:3}),
 'PS-TH21':Object.freeze({temperature_c:70,min_hours:3,max_hours:3}),
 PC:Object.freeze({temperature_c:120,min_hours:4,max_hours:8}),
 'ナイロン':Object.freeze({temperature_c:80,min_hours:6,max_hours:6})
});

export function normalizeDryingConditions(raw){
 const merged={...DRYING_CONDITIONS};
 if(!raw||typeof raw!=='object'||Array.isArray(raw))return Object.freeze(merged);
 for(const [rawKey,cfg] of Object.entries(raw)){
  const key=String(rawKey||'').normalize('NFKC').trim().toUpperCase();
  if(!key||key.length>32||key==='__PROTO__'||key==='CONSTRUCTOR'||key==='PROTOTYPE')continue;
  if(!cfg||typeof cfg!=='object'||Array.isArray(cfg))continue;
  const temp=Number(cfg.temperature_c),min=Number(cfg.min_hours),max=Number(cfg.max_hours);
  if(!Number.isInteger(temp)||temp<0||temp>300)continue;
  if(!Number.isInteger(min)||!Number.isInteger(max)||min<1||max>168||min>max)continue;
  merged[key]=Object.freeze({temperature_c:temp,min_hours:min,max_hours:max});
 }
 return Object.freeze(merged);
}

export function dryingPlan(materials, scheduledAt, conditions=DRYING_CONDITIONS){
 const at=String(scheduledAt??'').replace(' ','T');
 const epoch=/^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}(:\d{2})?$/.test(at)?Date.parse(at+'+09:00'):NaN;
 if(!Number.isFinite(epoch)||!Array.isArray(materials))return [];
 const table=(conditions&&typeof conditions==='object')?conditions:DRYING_CONDITIONS;
 return [...new Set(materials)].filter(m=>Object.hasOwn(table,m)).map(material=>{
  const condition=table[material];
  // Shift back by maximum drying duration, then represent the JST wall clock.
  const start=new Date(epoch+(9-condition.max_hours)*3600000).toISOString().slice(0,19);
  return {material,...condition,drying_start_at:start};
 });
}

// Match the same mold code/name aliases as scripts/patch-drying.mjs.
const dryingKey=v=>String(v??'').normalize('NFKC').replace(/\s+/g,'').toLowerCase();
export function dryingAliasLabel(row,groups=[]){
 const code=dryingKey(row?.mold_no),name=dryingKey(row?.mold_name);
 const root=v=>v.replace(/-[a-z0-9]+$/i,'');
 if(!code&&!name)return '';
 for(const group of Array.isArray(groups)?groups:[]){
  if(typeof group?.canonical!=='string')continue;
  for(const raw of [group.canonical,...(Array.isArray(group.aliases)?group.aliases:[])]){
   const alias=dryingKey(raw);if(!alias)continue;
   if(code&&(code===alias||root(code)===root(alias)))return group.canonical;
   if(name&&(name===alias||(alias.length>=3&&name.includes(alias))))return group.canonical;
  }
 }
 return '';
}

export const matchesDryingAlias=(row,groups=[])=>Boolean(dryingAliasLabel(row,groups));

const rowNeedsDrying=(row,groups=[])=>Boolean(row&&(dryingMaterials(row).length>0||matchesDryingAlias(row,groups)));
const dryingMaterialSignature=row=>[...new Set(dryingMaterials(row))].sort().join('|');

export function isDryingTransition({row,prevRow=null,types=[],dryingGroups=[]}={}){
 if(!row||!Array.isArray(types)||(!types.includes('型替え')&&!types.includes('色替え')))return false;
 if(!rowNeedsDrying(row,dryingGroups))return false;
 if(types.includes('色替え'))return true;
 if(!prevRow||!rowNeedsDrying(prevRow,dryingGroups))return true;
 return dryingMaterialSignature(row)!==dryingMaterialSignature(prevRow);
}

export function collectExcelDailyDrying(rows, window, shift, machine, nowMs, live, aliasChanges = new Set(), conditions = DRYING_CONDITIONS) {
 const entries=[],seen=new Set();
 for (const row of rows) {
  if (typeof row?.start_at!=='string') continue;
  const materials=dryingMaterials(row);
  // Alias-only drying is valid on actual mold/color transitions; resin stays unknown.
  if (!materials.length && !aliasChanges.has(row)) continue;
  const at=row.start_at;
  let carryover=false,status_code='';
  if (!(at>=window.start&&at<window.end)) {
   const decision=schedulePreShift(row,window,nowMs,live);
   if(!decision)continue;
   carryover=decision.carryover;
   status_code=decision.status;
  }
  const id=[
   machine,'drying',row.order_no||'',row.sequence||'',
   row.parts_no||'',row.tool_entry_no||'',row.mold_no||''
  ].map(x=>encodeURIComponent(String(x))).join(':');
  if (seen.has(id)) continue;
  seen.add(id);
  entries.push({
   id,shift,machine:String(machine),time:at.slice(11,16),
   scheduled_at:at.replace(' ','T'),parts_no:String(row.parts_no||''),
   materials,drying_plan:dryingPlan(materials,at,conditions),drying_required:true,carryover,status_code,completed:false
  });
 }
 return entries;
}
