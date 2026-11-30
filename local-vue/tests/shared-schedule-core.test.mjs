import test from 'node:test';
import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';
import {pathToFileURL} from 'node:url';
const root='www/vue-v'+JSON.parse(readFileSync('local-vue/package.json','utf8')).version+'/js/';
const common=await import(pathToFileURL(process.cwd()+'/'+root+'common.js').href);
const dry=await import(pathToFileURL(process.cwd()+'/'+root+'excel-daily-drying.js').href);
test('offline web uses the exact packaged shared core without network access',()=>{
 for(const name of ['schedule-core.js','mics-color-match.js','excel-daily-drying.js']){
  assert.equal(readFileSync(root+name,'utf8'),readFileSync('local-vue/shared-schedule-core/'+name,'utf8'));
 }
 const cfg=common.normalizeAliasConfig({color:[],mold:[],stamp:[],drying:[]});
 const row=(mold_no,color,product_name='Product')=>({mold_no,color,product_name});
 const rows=[row('M1','WHITE'),row('M1-BPP','WHITE'),row('SAMPLE','BLACK','サンプル'),row('','BLACK'),row('M2','WHITE')];
 assert.deepEqual(common.annotateScheduleChanges(rows,cfg).map(x=>x.types),[[],[],[],['色替え'],['型替え','色替え']]);
 assert.deepEqual(dry.dryingMaterials({material_names:['H-50','ABS']}),['ABS','H-50']);
});
