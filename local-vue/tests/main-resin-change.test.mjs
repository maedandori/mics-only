import test from 'node:test';
import assert from 'node:assert/strict';
import {annotateSchedule,scheduleResolvers} from '../shared-schedule-core/schedule-core.js';
test('same color but distinct exact resin IDs, no pigment-only change',()=>{
 const cfg={color:[{canonical:'WHITE',aliases:['WHITE']}]};
 const rows=['11','22','22',''].map((id,i)=>({parts_no:'P'+i,mold_no:'M1',color:'WHITE',main_material_code:id,material_names:['PP','MB'+i]}));
 assert.deepEqual(annotateSchedule(rows,scheduleResolvers(cfg)).map(x=>x.types),[[],['樹脂替え'],[],[]]);
});