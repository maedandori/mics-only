import test from 'node:test';
import assert from 'node:assert/strict';
import {buildColorRules,resolveColorRule,COLOR_RESOLVER_VERSION} from '../shared-schedule-core/mics-color-match.js';
import {annotateSchedule,scheduleResolvers} from '../shared-schedule-core/schedule-core.js';
import {projectMicsSchedule} from '../shared-schedule-core/mics-time-reference.js';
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

test('machine 19 offline package shares pending ETA offsets with online and Excel',()=>{
 const day='2026-12-04';
 const conf={color:['white','black'].map(v=>({canonical:v,aliases:[v]})),stamp:[],mold:[]};
 const make=(i,time,mold,color)=>({machine_no:19,sequence:i,order_no:'M19-'+i,mold_no:mold,product_name:color,color,start_at:day+' '+time+':00'});
 const raw=[make(1,'08:00','M1','white'),make(2,'09:00','M2','black'),make(3,'16:10','M2','white'),make(4,'17:20','M2','black'),make(5,'18:30','M3','black')];
 const now=Date.parse(day+'T08:30:00+09:00');
 const live={machine_no:19,order_no:'M19-1',mold_no:'M1',status_code:'200',qty_remaining:70,cycle_seconds:60,pick_qty:1,sampled_at:new Date(now).toISOString()};
 const times=rows=>rows.map(item=>item.r.start_at.slice(11,16));
 assert.deepEqual(times(viewScheduleAnnotations(projectMicsSchedule(live,{rows:raw},now).rows,conf,undefined,true)),['08:00','09:40','16:50','18:30','20:10']);
 assert.deepEqual(times(viewScheduleAnnotations(raw,conf,undefined,true)),['08:00','09:00','16:10','17:50','19:30']);
 assert.equal(raw[1].start_at,day+' 09:00:00');
});
