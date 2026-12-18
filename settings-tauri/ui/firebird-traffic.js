/* Local, additive diagnostics. The existing traffic refresh supplies the
   snapshot; do not add a second invoke, timer, query, or CSV contract. */
(function(){
 const metrics=Object.freeze([
  ['opens','接続成功'],['open_failures','接続失敗'],['reconnects','再接続'],
  ['sql','SQL実行'],['sql_failures','SQL失敗'],['sql_avg_ms','SQL平均 ms'],['sql_p95_bound_ms','SQL P95上限 ms'],
  ['transactions_ok','読取トランザクション成功'],['transactions_failed','読取トランザクション失敗'],
  ['realtime','実績読取'],['realtime_failed','実績読取失敗'],['realtime_avg_ms','実績読取 平均ms'],
  ['timeouts','識別できたタイムアウト'],['cache_hits','キャッシュヒット'],
  ['cache_misses','キャッシュミス'],['cache_hit_rate','キャッシュヒット率']
 ])
 const perHour=metrics
 const number=(v,k)=>typeof v==='number'&&Number.isFinite(v)&&v>=0?
  (k==='cache_hit_rate'?v.toLocaleString('ja-JP',{style:'percent',maximumFractionDigits:1}):v.toLocaleString('ja-JP',{maximumFractionDigits:1})):'—'
 const allowed=(labels,key)=>Object.hasOwn(labels,key)?labels[key]:'未確認'
 const cell=(tag,text)=>{const e=document.createElement(tag);e.textContent=String(text);return e}
 window.renderFirebirdTraffic=function(report){
  const status=document.getElementById('firebirdTrafficState'), totals=document.getElementById('firebirdTrafficTotals')
  const hours=document.getElementById('firebirdTrafficHours'), head=document.getElementById('firebirdTrafficHead')
  if(!status||!totals||!hours||!head)return
  totals.replaceChildren();hours.replaceChildren()
  head.replaceChildren(cell('th','時刻'),...perHour.map(([,label])=>cell('th',label)))
  if(report?.available!==true){status.textContent='詳細は未確認です。現在のCoreに計測データがない場合は表示しません。';return}
  const s=report.state
  const state=s?.connected===true?'接続中':s?.connected===false?'切断':'未確認'
  const mode=allowed({fresh:'Fresh Connection',persistent:'Persistent Connection'},s?.mode)
  const role=allowed({active:'Active',standby:'Standby'},s?.role)
  status.textContent='接続: '+state+' ・ モード: '+mode+' ・ 役割: '+role+' ・ 確認済み接続時間: '+
   (typeof s?.uptime_ms==='number'?number(s.uptime_ms/1000)+' 秒':'—')
  if(typeof s?.updated_ms==='number'&&Number.isFinite(s.updated_ms)){
   const d=new Date(s.updated_ms)
   if(Number.isFinite(d.getTime()))status.textContent+=' ・ 記録時刻: '+d.toLocaleString('ja-JP',{timeZone:'Asia/Tokyo'})+' JST'
  }
  for(const [key,label] of metrics){
   const box=document.createElement('div');box.append(cell('small',label),cell('strong',number(report.totals?.[key],key)));totals.append(box)
  }
  for(const row of Array.isArray(report.hours)?report.hours.slice(-720).reverse():[]){
   const tr=document.createElement('tr')
   const hour=typeof row?.hour==='string'&&/^\d{4}-\d{2}-\d{2} \d{2}:00$/.test(row.hour)?row.hour:'—'
   tr.append(cell('td',hour),...perHour.map(([k])=>cell('td',number(row?.counts?.[k],k))));hours.append(tr)
  }
 }
})()
