import test from 'node:test';
import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';
const settings=readFileSync('src/bin/mics-only-settings.rs','utf8');
const version=JSON.parse(readFileSync('local-vue/package.json','utf8')).version;
test('all four core release manifests have matching versions',()=>{
 for(const path of ['Cargo.toml','settings-tauri/Cargo.toml']){
  const match=readFileSync(path,'utf8').match(/^version\s*=\s*"([^"]+)"/m);
  assert.ok(match,path+' version is missing');
  assert.equal(match[1],version,path+' version mismatch');
 }
 assert.equal(JSON.parse(readFileSync('settings-tauri/tauri.conf.json','utf8')).version,version,'Tauri config version mismatch');
});

const tabs=readFileSync('www/vue-v'+version+'/js/local-horizontal-tabs.js','utf8');
test('settings labels are Japanese and retain core actions',()=>{
 for(const label of ['予備機を有効にする','データベース調査','端末名','接続テスト・端末登録','別名・状態色を同期','保存して再起動','Windows 起動時に自動起動','全テーブルの先頭10件を保存'])assert.ok(settings.includes(label),label);
 for(const old of ['Chạy SQL','Tên máy','Lưu 10 dòng','Enable standby agent /','Open Local Web','Start Agent /','Settings v{}  |  Agent','Results and export status'])assert.ok(!settings.includes(old),old);
 assert.ok(settings.includes('credentials::save'));
 assert.ok(settings.includes('updater::install_with_progress'));
});
test('local header uses current polling mode and interval',()=>{
 assert.ok(tabs.includes("mode==='STANDBY'"));
 assert.ok(tabs.includes('poll_interval_seconds'));
 assert.ok(!tabs.includes('約5分間隔'));
});

test('Tauri Japanese settings contains all existing functions',()=>{
 const html=readFileSync('settings-tauri/ui/index.html','utf8');
 const js=readFileSync('settings-tauri/ui/app.js','utf8');
 const rust=readFileSync('settings-tauri/src/main.rs','utf8');
 for(const name of ['一般設定','接続設定','認証情報','同期設定','更新・ブロック解除','データベース調査','保存して再起動','全テーブルの先頭10件を保存','別名・状態色を同期'])assert.ok(html.includes(name),name);
 for(const name of ['save_settings','agent_action','connection_test','sync_aliases','inspect_sql','start_update','close_after_update'])assert.ok(js.includes(name)&&rust.includes(name),name);
 assert.ok(rust.includes('credentials::save'));
 assert.ok(rust.includes('core-update.request'));
 assert.equal(Array.from(html.matchAll(/data-tab="([^"]+)"/g),m=>m[1]).at(-1),'updates');
 assert.ok(html.includes('検証してブロック解除（Unblock）'));
 assert.ok(js.includes("component:'unblock'"));
 assert.ok(rust.includes('"unblock"'));
 assert.ok(!html.includes('Chạy SQL'));assert.ok(!html.includes('Tên máy'));assert.ok(!html.includes('https://cdn'));
 assert.equal(JSON.parse(readFileSync('settings-tauri/tauri.conf.json','utf8')).version,version);
});
