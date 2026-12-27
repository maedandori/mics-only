import test from 'node:test';
import assert from 'node:assert/strict';
import {annotateSchedule,scheduleResolvers} from '../shared-schedule-core/schedule-core.js';
const cfg={color:[],mold:[{canonical:'丸穴',aliases:['ROUND-HOLE']},{canonical:'角穴',aliases:['角穴']}],stamp:[{canonical:'CAINZ',aliases:['CAINZ']},{canonical:'LIKEIT',aliases:['LIKEIT']}]};
const r=(mold_no,mold_name,product_name)=>({mold_no,mold_name,product_name});
const classify=(a,b)=>annotateSchedule([a,b],scheduleResolvers(cfg))[1].types;
test('offline stamp swap applies to same mold beyond round-hole when stamp differs',()=>{
 assert.deepEqual(classify(r('M1','丸穴','CAINZ'),r('M1','ROUND-HOLE','LIKEIT')),['刻印替え']);
 assert.deepEqual(classify(r('M1','角穴','CAINZ'),r('M1','角穴','LIKEIT')),['刻印替え']);
 assert.deepEqual(classify(r('M1','plain','CAINZ'),r('M1','plain','LIKEIT')),['刻印替え']);
 assert.deepEqual(classify(r('M1','plain','CAINZ'),r('M1','plain','CAINZ')),[]);
 assert.deepEqual(classify(r('M1','丸穴','CAINZ'),r('M2','丸穴','LIKEIT')),['型替え','刻印確認']);
 assert.deepEqual(classify(r('M1','丸穴','CAINZ'),r('M2','丸穴','plain')),['型替え']);
});
test('no alias → 丸穴 → no alias creates two swaps even without a named stamp',()=>{
 const make=(parts_no,product_name)=>({parts_no,product_name,mold_no:'M1',mold_name:'共通金型'});
 const rows=[make('P1','通常品A'),make('P2','丸穴品B'),make('P3','通常品C'),make('P3','通常品C')];
 assert.deepEqual(annotateSchedule(rows,scheduleResolvers(cfg)).map(x=>x.types),[[],['刻印替え'],['刻印替え'],[]]);
});
