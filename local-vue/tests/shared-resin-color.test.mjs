import test from 'node:test';
import assert from 'node:assert/strict';
import {buildColorRules,resolveColorRule,COLOR_RESOLVER_VERSION} from '../shared-schedule-core/mics-color-match.js';
import {annotateSchedule,scheduleResolvers} from '../shared-schedule-core/schedule-core.js';
import {attachScheduleView,makeScheduleView,canonicalNextChange,viewScheduleAnnotations,cachedScheduleAnnotations} from '../shared-schedule-core/schedule-view.js';

// MC-002: shared base resin must not mask product color, online/offline parity.
test('machines 12 and 16 detect color transitions despite shared resin alias',()=>{
 const cfg={color:[{canonical:'PS TH-21',aliases:['PS TH-21']},{canonical:'ブラック',aliases:['Bk','TH-Bk']},{canonical:'クリア',aliases:['ｸﾘｱ']}],stamp:[],mold:[]};
 const rules=buildColorRules(cfg.color);
 assert.equal(COLOR_RESOLVER_VERSION,3);
 for(const no of [12,16]){
  const at=(i,product_name,material_names,color='')=>({machine_no:no,sequence:i,order_no:'O'+i,mold_no:'M'+no,product_name,color,material_names,start_at:'2026-12-04 '+String(7+i).padStart(2,'0')+':00:00'});
  const resin=['PS TH-21','PP'],black=[...resin,'TH-Bk'];
  const rows=[at(1,'容器 ブラック',black),at(2,'容器 Ｂｋ',black),at(3,'容器 ｸﾘｱ',resin),at(4,'容器 クリア',resin),at(5,'容器 ﾌﾞﾗｯｸ',black)];
  const expected=[[],[],['色替え'],[],['色替え']];
  const items=annotateSchedule(rows,scheduleResolvers(cfg));
  assert.deepEqual(items.map(r=>r.types),expected);
  assert.deepEqual(viewScheduleAnnotations(rows,cfg).map(r=>r.types),expected);
  const schedule={rows:structuredClone(rows)};
  const view=makeScheduleView(items,cfg,'computed');
  assert.equal(attachScheduleView(schedule,view),true);
  const next=canonicalNextChange({order_no:'O1',mold_no:'M'+no},schedule,cfg,Date.parse('2026-12-04T08:30:00+09:00'));
  assert.deepEqual(next.types,['色替え']);assert.equal(next.row.order_no,'O3');assert.equal(next.nextColor,'クリア');
  const reverse=canonicalNextChange({order_no:'O3',mold_no:'M'+no},schedule,cfg,Date.parse('2026-12-04T10:30:00+09:00'));
  assert.equal(reverse.nextColor,'ブラック');
  assert.equal(attachScheduleView(schedule,{...view,alias_key:'old-resolver-key'}),true);
  assert.equal(cachedScheduleAnnotations(schedule.rows,cfg),null);
  assert.deepEqual(viewScheduleAnnotations(schedule.rows,cfg).map(r=>r.types),expected);
 }
 assert.equal(resolveColorRule({color:'ｸﾘｱ',product_name:'容器 ブラック',material_names:['TH-Bk']},rules).label,'クリア');
 assert.equal(resolveColorRule({color:'不明',product_name:'容器 ｸﾘｱ',material_names:['PS TH-21']},rules).label,'クリア');
 assert.equal(resolveColorRule({product_name:'容器',material_names:['TH-Bk']},rules).label,'ブラック');
 assert.equal(resolveColorRule({product_name:'容器'},rules),null);
});
