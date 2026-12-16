import fs from 'node:fs';
import assert from 'node:assert/strict';
const html=fs.readFileSync('settings-tauri/ui/index.html','utf8');
const js=fs.readFileSync('settings-tauri/ui/app.js','utf8');
const tabs=Array.from(html.matchAll(/data-tab="([^"]+)"/g),m=>m[1]);
assert.deepEqual(tabs,['general','connection','secrets','sync','traffic','sql','updates']);
const panel=html.split('id="updates"')[1].split('</section>')[0];
for(const id of ['update','updateLauncher','updateSettings','updateCore','updateWeb','unblock','unblockResult']){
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

for(const id of ['certificateCheck','certificateStatus','certificateOpen']) assert.ok(!html.includes('id="'+id+'"'));
