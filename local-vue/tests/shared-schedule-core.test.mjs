import test from 'node:test';
import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';
import {resolve} from 'node:path';
import {pathToFileURL} from 'node:url';
const root='www/vue-v'+JSON.parse(readFileSync('local-vue/package.json','utf8')).version+'/js/';
const common=await import(pathToFileURL(resolve(root,'common.js')).href);
const dry=await import(pathToFileURL(resolve(root,'excel-daily-drying.js')).href);
test('offline web uses the exact packaged shared core without network access',()=>{
 for(const name of ['schedule-core.js','mics-color-match.js','excel-daily-drying.js','mics-time-reference.js','schedule-view.js']){
  assert.equal(readFileSync(root+name,'utf8'),readFileSync('local-vue/shared-schedule-core/'+name,'utf8'));
 }
 const cfg=common.normalizeAliasConfig({color:[],mold:[],stamp:[],drying:[]});
 const row=(mold_no,color,product_name='Product')=>({mold_no,color,product_name});
 const rows=[row('M1','WHITE'),row('M1-BPP','WHITE'),row('SAMPLE','BLACK','サンプル'),row('','BLACK'),row('M2','WHITE')];
 assert.deepEqual(common.annotateScheduleChanges(rows,cfg).map(x=>x.types),[[],[],['サンプル'],['色替え','サンプル終了'],['型替え','色替え']]);
 assert.deepEqual(dry.dryingMaterials({material_names:['H-50','ABS']}),['ABS','H-50']);
});

test('offline ETA uses the exact shared calculation and projection without network',async()=>{
 const {forecastMicsEnd,projectMicsSchedule}=await import(pathToFileURL(resolve(root,'mics-time-reference.js')).href);
 const now=Date.parse('2026-12-01T08:50:00+09:00');
 const m={order_no:'A',mold_no:'M1',status_code:'200',qty_remaining:100,pick_qty:2,cycle_seconds:60,sampled_at:new Date(now).toISOString()};
 const rows=[{order_no:'A',mold_no:'M1',start_at:'2026-12-01 08:00:00',color:'white'},{order_no:'B',mold_no:'M2',start_at:'2026-12-01 09:00:00',color:'black'},{order_no:'C',mold_no:'M2',start_at:'2026-12-01 09:10:00',color:'white'}];
 assert.equal(forecastMicsEnd(m,now),now+50*60000);
 assert.equal(forecastMicsEnd({...m,status_code:'440'},now),null);
 const projected=projectMicsSchedule(m,{rows},now);
 assert.equal(projected.rows[1].start_at,'2026-12-01 09:40:00');
 const result=common.annotateScheduleChanges([...projected.rows].sort((a,b)=>a.start_at.localeCompare(b.start_at)),{color:[],mold:[],stamp:[]});
 assert.deepEqual(result.map(x=>x.r.order_no),['A','B','C']);assert.deepEqual(result.map(x=>x.types),[[],['型替え','色替え'],['色替え']]);
});

import {createHash} from 'node:crypto';
test('offline shared modules match pinned upstream Git blobs',()=>{
 const base='local-vue/shared-schedule-core/';
 const lock=JSON.parse(readFileSync(base+'upstream-lock.json','utf8'));
 assert.match(lock.source_commit,/^[0-9a-f]{40}$/);
 assert.deepEqual(Object.keys(lock.files).sort(),['excel-daily-drying.js','mics-color-match.js','mics-time-reference.js','schedule-core.js','schedule-view.js']);
 for(const [name,sha] of Object.entries(lock.files)){
  const bytes=Buffer.from(readFileSync(base+name,'utf8').replace(/\r\n/g,'\n'),'utf8');
  const actual=createHash('sha1').update('blob '+bytes.length+'\0').update(bytes).digest('hex');
  assert.equal(actual,sha,'Shared core differs from pinned upstream: '+name);
 }
});
test('offline change view assigns repeated mold +60m and color +30m',()=>{
 const cfg=common.normalizeAliasConfig({color:[],mold:[],stamp:[],drying:[]});
 const make=(seq,mold_no,color,start_at)=>({sequence:String(seq),order_no:'O'+seq,mold_no,color,start_at:'2026-12-01 '+start_at+':00',product_name:'product'});
 const rows=[make(1,'M1','white','08:00'),make(2,'M2','white','09:00'),make(3,'M3','white','12:00'),make(4,'M3','black','13:00'),make(5,'M3','white','15:00'),make(6,'M4','white','16:00')];
 assert.deepEqual(common.annotateScheduleChanges(rows,cfg).filter(x=>x.types.length).map(x=>x.r.start_at.slice(11,16)),['09:00','13:00','13:00','15:30','16:00']);
 assert.equal(rows[2].start_at,'2026-12-01 12:00:00');
});

test('offline machine 19 second mold change offsets its own planned 18:30 to 19:30',()=>{
 const cfg=common.normalizeAliasConfig({color:[],mold:[],stamp:[],drying:[]});
 const rows=['08:00','13:10','18:30'].map((time,i)=>({sequence:String(i),order_no:'O'+i,mold_no:'M'+i,color:'white',product_name:'product',machine_no:19,start_at:'2026-12-01 '+time+':00'}));
 assert.deepEqual(common.annotateScheduleChanges(rows,cfg).filter(x=>x.types.length).map(x=>x.r.start_at.slice(11,16)),['13:10','19:30']);
 assert.equal(rows[2].start_at,'2026-12-01 18:30:00');
});

test('offline machine 19 live pending shift uses shared node anchor and excludes completed setup counts',async()=>{
 const {projectMicsSchedule}=await import(pathToFileURL(resolve(root,'mics-time-reference.js')).href);
 const cfg=common.normalizeAliasConfig({color:[],mold:[],stamp:[],drying:[]});
 const day='2026-12-04';
 const make=(i,time,mold_no,color)=>({machine_no:19,sequence:i,order_no:'M19-'+i,mold_no,product_name:color,color,start_at:day+' '+time+':00'});
 const raw=[make(1,'08:00','M1','white'),make(2,'09:00','M2','black'),make(3,'16:10','M2','white'),make(4,'17:20','M2','black'),make(5,'18:30','M3','black')];
 const original=JSON.stringify(raw);
 const now=Date.parse(day+'T08:30:00+09:00');
 const live={machine_no:19,order_no:'M19-1',mold_no:'M1',status_code:'200',qty_remaining:70,cycle_seconds:60,pick_qty:1,sampled_at:new Date(now).toISOString()};
 const times=rows=>common.annotateLiveScheduleChanges(rows,cfg).map(x=>x.r.start_at.slice(11,16));
 assert.deepEqual(times(projectMicsSchedule(live,{rows:raw},now).rows),['08:00','09:40','16:50','18:30','19:10']);
 const after=Date.parse(day+'T10:00:00+09:00');
 assert.deepEqual(times(projectMicsSchedule({...live,order_no:'M19-2',mold_no:'M2',qty_remaining:360,sampled_at:new Date(after).toISOString()},{rows:raw},after).rows),['08:00','09:00','16:00','17:40','18:20']);
 assert.deepEqual(times(raw),common.annotateScheduleChanges(raw,cfg).map(x=>x.r.start_at.slice(11,16)));
 assert.equal(JSON.stringify(raw),original);
 const collector=readFileSync(root+'change-schedule-app.js','utf8');
 assert.match(collector,/annotateLiveScheduleChanges as annotateScheduleChanges/);
 assert.match(collector,/now-sampled<=120000/);
 assert.doesNotMatch(readFileSync(root+'dashboard-app.js','utf8'),/annotateLiveScheduleChanges/);
})

test('packaged offline core resets offsets after an opposite setup kind',async()=>{
 const {applyRepeatedChangeTimes}=await import(pathToFileURL(resolve(root,'schedule-core.js')).href);
 const make=(time,kind)=>({types:[kind],r:{machine_no:19,start_at:'2026-12-01 '+time+':00'}});
 const rows=[make('08:00','型替え'),make('10:00','型替え'),make('12:00','色替え'),make('14:00','型替え')];
 const actual=applyRepeatedChangeTimes(rows);
 assert.deepEqual(actual.map(x=>x.r.start_at.slice(11,16)),['08:00','11:00','12:00','14:00']);
 assert.deepEqual(applyRepeatedChangeTimes(actual),actual);
});


test('canonical Worker projection is not shifted twice; offline fallback still calculates',async()=>{
 const {makeScheduleView,attachScheduleView,viewScheduleAnnotations}=await import(pathToFileURL(resolve(root,'schedule-view.js')).href);
 const cfg=common.normalizeAliasConfig({color:[],mold:[],stamp:[],drying:[]});
 const make=(i,mold_no,planned,start,forecast_source)=>({machine_no:19,sequence:i,order_no:'C'+i,mold_no,color:'white',product_name:'product',planned_start_at:'2026-12-09 '+planned+':00',start_at:'2026-12-09 '+start+':00',forecast_source});
 const rows=[make(1,'M1','08:00','08:00'),make(2,'M2','09:00','09:40','cycle'),make(3,'M3','12:00','13:40','node_anchor')];
 const original=structuredClone(rows);
 const times=items=>items.map(x=>x.r.start_at.slice(11,16));
 const items=viewScheduleAnnotations(original,cfg,undefined,true);
 assert.deepEqual(items.map(x=>x.types),[[],['型替え'],['型替え']]);
 assert.ok(attachScheduleView({rows},makeScheduleView(items,cfg,'unified-worker-v1')));
 assert.deepEqual(times(viewScheduleAnnotations(rows,cfg,undefined,true)),['08:00','09:40','13:40']);
 assert.deepEqual(times(viewScheduleAnnotations(rows,cfg,undefined,false)),['08:00','09:40','13:40']);
 assert.ok(rows.every(r=>r._scheduleCore.source==='unified-worker-v1'));
 const offline=original.map(r=>({...r,start_at:r.planned_start_at,forecast_source:undefined}));
 assert.deepEqual(times(viewScheduleAnnotations(offline,cfg)),['08:00','09:00','13:00']);
 const legacy=structuredClone(original);
 assert.ok(attachScheduleView({rows:legacy},makeScheduleView(items,cfg,'legacy')));
 assert.deepEqual(times(viewScheduleAnnotations(legacy,cfg,undefined,true)),times(items));
 // Invalid row identity invalidates the whole cached view.
 rows[2].order_no='changed';
 assert.deepEqual(times(viewScheduleAnnotations(rows,cfg,undefined,true)),times(viewScheduleAnnotations(rows.map(({_scheduleCore,...r})=>r),cfg,undefined,true)));
});

test('offline production adjustment preserves next-week restart and resets repeat offsets',async()=>{
 const {projectMicsSchedule}=await import(pathToFileURL(resolve(root,'mics-time-reference.js')).href);
 const cfg=common.normalizeAliasConfig({color:[],mold:[],stamp:[],drying:[]});
 const mk=(sequence,order_no,mold_no,product_name,start_at,end_at)=>({machine_no:15,sequence,order_no,mold_no,product_name,color:'white',start_at,end_at});
 const raw=[mk(1,'A','M1','white','2026-12-15 11:56:00','2026-12-15 15:00:00'),
 mk(2,'STOP','','生産調整(スタート未定)','2026-12-21 08:30:00','2026-12-21 08:30:00'),
 mk(3,'B','M2','white','2026-12-21 08:30:00','2026-12-21 16:24:00'),
 mk(4,'C','M3','white','2026-12-21 17:24:00','2026-12-23 23:50:00')];
 const now=Date.parse('2026-12-15T12:00:00+09:00');
 const live={machine_no:15,order_no:'A',mold_no:'M1',status_code:'200',qty_remaining:182,pick_qty:1,cycle_seconds:60,sampled_at:new Date(now).toISOString()};
 const before=JSON.stringify(raw);
 const rows=common.annotateLiveScheduleChanges(projectMicsSchedule(live,{rows:raw},now).rows,cfg).map(x=>x.r);
 assert.deepEqual(rows.map(r=>r.start_at),['2026-12-15 11:56:00','2026-12-15 15:02:00','2026-12-21 08:30:00','2026-12-21 18:24:00']);
 assert.equal(rows[1].end_at,'2026-12-21 08:30:00');
 assert.equal(JSON.stringify(raw),before);
});
