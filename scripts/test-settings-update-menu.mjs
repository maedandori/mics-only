import fs from 'node:fs';
import assert from 'node:assert/strict';
import vm from 'node:vm';
const html=fs.readFileSync('settings-tauri/ui/index.html','utf8');
const js=fs.readFileSync('settings-tauri/ui/app.js','utf8');
const tabs=Array.from(html.matchAll(/data-tab="([^"]+)"/g),m=>m[1]);
assert.deepEqual(tabs,['general','connection','secrets','sync','traffic','sql','updates']);
const panel=html.split('id="updates"')[1].split('</section>')[0];
for(const id of ['update','updateLauncher','updateSettings','updateCore','updateWeb','unblock','unblockResult','certificateCheck','certificateStatus','certificateOpen']){
 assert.ok(panel.includes('id="'+id+'"'),id);
 assert.equal(html.split('id="'+id+'"').length,2,id);
}
const sync=html.split('id="sync"')[1].split('</section>')[0];
assert.ok(sync.includes('id="aliases"'));
assert.ok(!sync.includes('id="update"'));
const handler=js.split("$('unblock').addEventListener('click'")[1].split('let polling=false')[0];
assert.ok(handler.includes('window.confirm'));
assert.ok(handler.includes("component:'unblock'"));
assert.ok(js.includes("componentKind==='unblock'?'unblockResult':'updateMessage'"));
console.log('SETTINGS_UPDATE_MENU_OK');

const diagnosticsStart=js.indexOf('const opNames=');
const diagnosticsEnd=js.indexOf('let trafficData=',diagnosticsStart);
assert.ok(diagnosticsStart>=0&&diagnosticsEnd>diagnosticsStart);
const diagnosticCsv=vm.runInNewContext(js.slice(diagnosticsStart,diagnosticsEnd)+'\ntrafficDiagnosticsCsv');
assert.equal(diagnosticCsv({hours:[{hour:'2026-12-18 11:00',counts:{http_error:3}}]}),'hour_jst,operation,metric,count');
const newCsv=diagnosticCsv({hours:[{hour:'2026-12-18 11:00',operations:{
 sync:{http_error:1,http_status_503:1,ws_ack_status_503:2,ws_ack_received:2,http_status_999:1},
 socket:{ws_first_connection:1,ws_reconnected:2,ws_upgrade_http_error:1,ws_handshake:4},
 '=arbitrary operation':{http_error:22},
}},{hour:'=arbitrary hour',operations:{sync:{http_error:9}}}]});
for(const line of ['sync,http_status_503,1','sync,ws_ack_status_503,2','socket,ws_first_connection,1','socket,ws_reconnected,2','socket,ws_upgrade_http_error,1'])assert.ok(newCsv.includes('2026-12-18 11:00,'+line),line);
assert.ok(!newCsv.includes('arbitrary'));
assert.ok(!newCsv.includes('http_status_999'));
assert.ok(html.includes('id="trafficDiagnosticsExport"'));
assert.ok(js.includes("invoke('save_traffic_csv',{csv,detailed:true})"));
