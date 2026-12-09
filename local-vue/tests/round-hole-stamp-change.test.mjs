import test from 'node:test';
import assert from 'node:assert/strict';
import {annotateSchedule,scheduleResolvers} from '../shared-schedule-core/schedule-core.js';
const cfg={color:[],mold:[{canonical:'丸穴',aliases:['ROUND-HOLE']},{canonical:'角穴',aliases:['角穴']}],stamp:[{canonical:'CAINZ',aliases:['CAINZ']},{canonical:'LIKEIT',aliases:['LIKEIT']}]};
const r=(mold_no,mold_name,product_name)=>({mold_no,mold_name,product_name});
const classify=(a,b)=>annotateSchedule([a,b],scheduleResolvers(cfg))[1].types;
test('offline stamp swap requires confirmed round-hole alias and same mold',()=>{
 assert.deepEqual(classify(r('M1','丸穴','CAINZ'),r('M1','ROUND-HOLE','LIKEIT')),['刻印替え']);
 assert.deepEqual(classify(r('M1','角穴','CAINZ'),r('M1','角穴','LIKEIT')),[]);
 assert.deepEqual(classify(r('M1','plain','CAINZ'),r('M1','plain','LIKEIT')),[]);
 assert.deepEqual(classify(r('M1','丸穴','CAINZ'),r('M2','丸穴','LIKEIT')),['型替え','刻印確認']);
 assert.deepEqual(classify(r('M1','丸穴','CAINZ'),r('M2','丸穴','plain')),['型替え']);
});