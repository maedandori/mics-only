import test from 'node:test';
import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';
import {annotateSchedule,scheduleResolvers,sampleDisplayColors} from '../shared-schedule-core/schedule-core.js';
import {viewScheduleAnnotations} from '../shared-schedule-core/schedule-view.js';
const cfg={color:[{canonical:'white',aliases:['white','ｲｵﾝW']}],mold:[],stamp:[]};
test('local machines 7 and 18 classify full product-name tests and consecutive sample boundaries like online',()=>{
 for(const no of [7,18]){
  const r=(seq,start_at,mold_no,product_name,parts_no='')=>({machine_no:no,sequence:String(seq),order_no:'O'+seq,start_at,end_at:start_at,mold_no,product_name,parts_no,color:mold_no?'white':''});
  const rows=[r(1,'2026-12-10 18:00:00','M1','normal'),r(2,'2026-12-10 20:42:00','','170M本体 テスト','000'),r(3,'2026-12-10 21:41:00','','170M本体 成形ﾃｽﾄ','556'),r(4,'2026-12-10 22:41:00','M1','normal')];
  const items=annotateSchedule(rows,scheduleResolvers(cfg));
  assert.deepEqual(items.map(i=>i.types),[[],['サンプル'],[],['サンプル終了']]);
  assert.deepEqual(viewScheduleAnnotations(rows,cfg).map(i=>i.types),items.map(i=>i.types));
  assert.equal(sampleDisplayColors(items[1]).curColor,'サンプル');
  assert.equal(sampleDisplayColors(items[3]).prevColor,'サンプル');
 }
});
test('local UI uses the online progress and sample table grouping without remote dependencies',()=>{
 const read=p=>readFileSync(new URL('../scripts/'+p,import.meta.url),'utf8');
 const card=read('patch-pastel-local.mjs');
 assert.match(card,/mics-pastel-good-count/);
 assert.match(card,/mics-pastel-progress-track/);
 assert.doesNotMatch(card,/<donut-chart/);
 const grouping=read('patch-stamp-change.mjs');
 assert.match(grouping,/サンプル終了/);
 assert.match(grouping,/型替え・刻印替え・刻印確認・サンプル/);
 assert.match(read('patch-local-next-change.mjs'),/hold:true/);
 assert.match(read('mics-cycle-gauge.js'),/mics-cycle-linear/);
});

test('incoming mold is changed at first test, outgoing mold is changed after test',()=>{
 const r=(seq,mold_no,product_name)=>({sequence:seq,order_no:'O'+seq,mold_no,product_name,color:mold_no?'white':'',start_at:'2026-12-10 '+(18+seq)+':00:00'});
 const old=r(1,'M140','FTS-140M production'),next=r(4,'M170','TS-170M production');
 for(const [name,expected] of [['170M 成形ﾃｽﾄ',[[],['型替え','サンプル'],[],['サンプル終了']]],['140M 成形ﾃｽﾄ',[[],['サンプル'],[],['型替え','サンプル終了']]]]){
  const rows=[old,r(2,'',name),r(3,'',name),next];
  assert.deepEqual(viewScheduleAnnotations(rows,cfg).map(x=>x.types),expected);
 }
});
