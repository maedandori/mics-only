import test from 'node:test';
import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';
import {pathToFileURL} from 'node:url';
const root='www/vue-v'+JSON.parse(readFileSync('local-vue/package.json','utf8')).version+'/js/';
const common=await import(pathToFileURL(process.cwd()+'/'+root+'common.js').href);
const dry=await import(pathToFileURL(process.cwd()+'/'+root+'excel-daily-drying.js').href);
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
 const {forecastMicsEnd,projectMicsSchedule}=await import(pathToFileURL(process.cwd()+'/'+root+'mics-time-reference.js').href);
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
