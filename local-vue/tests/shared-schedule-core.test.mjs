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
 assert.deepEqual(common.annotateScheduleChanges(rows,cfg).map(x=>x.types),[[],[],[],['色替え'],['型替え','色替え']]);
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
 assert.deepEqual(common.annotateScheduleChanges(rows,cfg).filter(x=>x.types.length).map(x=>x.r.start_at.slice(11,16)),['09:00','13:00','13:00','15:30','18:00']);
 assert.equal(rows[2].start_at,'2026-12-01 12:00:00');
});

test('offline machine 19 second mold change offsets its own planned 18:30 to 19:30',()=>{
 const cfg=common.normalizeAliasConfig({color:[],mold:[],stamp:[],drying:[]});
 const rows=['08:00','13:10','18:30'].map((time,i)=>({sequence:String(i),order_no:'O'+i,mold_no:'M'+i,color:'white',product_name:'product',machine_no:19,start_at:'2026-12-01 '+time+':00'}));
 assert.deepEqual(common.annotateScheduleChanges(rows,cfg).filter(x=>x.types.length).map(x=>x.r.start_at.slice(11,16)),['13:10','19:30']);
 assert.equal(rows[2].start_at,'2026-12-01 18:30:00');
});
