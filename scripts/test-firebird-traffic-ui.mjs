import assert from 'node:assert/strict'
import fs from 'node:fs'
import vm from 'node:vm'
import test from 'node:test'

function element(tag) {
 return {tag,textContent:'',children:[],append(...c){this.children.push(...c)},replaceChildren(...c){this.children=c}}
}
const script=new URL('../settings-tauri/ui/firebird-traffic.js',import.meta.url)
const app=new URL('../settings-tauri/ui/app.js',import.meta.url)
const html=new URL('../settings-tauri/ui/index.html',import.meta.url)
const main=new URL('../settings-tauri/src/main.rs',import.meta.url)
const src=fs.readFileSync(script,'utf8')
const ids=['firebirdTrafficState','firebirdTrafficTotals','firebirdTrafficHours','firebirdTrafficHead']
test('Settings renders confirmed local hourly metrics and treats absent Core data as unknown',()=>{
 const map=new Map(ids.map(id=>[id,element(id)])),window={}
 vm.runInNewContext(src,{window,document:{createElement:element,getElementById:id=>map.get(id)}})
 window.renderFirebirdTraffic(undefined)
 assert.match(map.get(ids[0]).textContent,/未確認/)
 assert.equal(map.get(ids[1]).children.length,0)
 window.renderFirebirdTraffic({available:true,state:{mode:'persistent',role:'active',connected:true,uptime_ms:30000},
  totals:{opens:1,sql:20,sql_p95_bound_ms:250,timeout:0},
  hours:[{hour:'2026-12-18 11:00',counts:{opens:1,sql:20}},{hour:'<img>',counts:{}}]})
 assert.match(map.get(ids[0]).textContent,/接続中.*Persistent Connection.*Active.*30 秒/)
 const totals=map.get(ids[1]).children
 const row=key=>totals.find(x=>x.children[0]?.textContent===key)?.children[1]?.textContent
 assert.equal(row('SQL実行'),'20');assert.equal(row('SQL P95上限 ms'),'250');assert.equal(row('キャッシュヒット率'),'—')
 assert.equal(map.get(ids[2]).children[0].children[0].textContent,'—')
 assert.equal(map.get(ids[2]).children[1].children[0].textContent,'2026-12-18 11:00')
 window.renderFirebirdTraffic({available:true,state:{mode:'fresh',connected:null,role:null},hours:[]})
 assert.match(map.get(ids[0]).textContent,/接続: 未確認.*Fresh Connection.*役割: 未確認/)
})
test('shared Settings traffic snapshot and old CSV keep their entry points',()=>{
 const JS=fs.readFileSync(app,'utf8'),HTML=fs.readFileSync(html,'utf8'),rs=fs.readFileSync(main,'utf8')
 assert.match(JS,/trafficData=data;window\.renderFirebirdTraffic\?\.\(data\.firebird\)/)
 assert.match(JS,/trafficExport.+trafficCols\.join/)
 assert.equal((JS.match(/invoke\('traffic_stats'/g)??[]).length,1)
 assert.match(HTML,/<script src="firebird-traffic\.js" defer><\/script><script src="app\.js"/)
 assert.match(rs,/out\["firebird"\]=firebird_telemetry::snapshot\(days\)/)
 assert.doesNotMatch(src,/\bfetch\(|\bsetInterval\(|\.innerHTML\s*=/)
})
