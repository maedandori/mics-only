import test from 'node:test';
import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';
const root=new URL('../../',import.meta.url);
const windows=readFileSync(new URL('.github/workflows/build.yml',root),'utf8').replace(/\r\n/g,'\n');
const web=readFileSync(new URL('.github/workflows/web-release.yml',root),'utf8').replace(/\r\n/g,'\n');
// Extract the deliberately simple quoted path lists from the actual workflow.
function paths(source,event){
 const match=source.match(new RegExp('^  '+event+':\\n([\\s\\S]*?)(?=^  [a-z_]+:|^concurrency:|^jobs:|$(?![\\s\\S]))','m'));
 assert.ok(match,'Missing '+event);
 return [...match[1].matchAll(/^      - '([^']+)'$/gm)].map(m=>m[1]);
}
function matches(pattern,file){
 if(pattern==='**')return true;
 if(pattern.endsWith('/**'))return file.startsWith(pattern.slice(0,-2));
 assert.ok(!pattern.includes('*'),'Unexpected glob requires a test update: '+pattern);
 return file===pattern;
}
function triggers(patterns,files){
 return files.some(file=>{
  let included=false;
  for(const pattern of patterns){
   const negative=pattern.startsWith('!');
   if(matches(negative?pattern.slice(1):pattern,file))included=!negative;
  }
  return included;
 });
}
test('Windows CI skips Web-only changes but retains shared and mixed Core builds',()=>{
 for(const event of ['push','pull_request']){
  const p=paths(windows,event);
  assert.ok(p.length);
  for(const file of ['local-vue/scripts/mics-pastel-nodes.css','local-vue/scripts/build-vanilla.mjs','local-vue/tests/workflow-routing.test.mjs','local-vue/web-release-version.txt','.github/workflows/web-release.yml','AGENTS.md']){
   assert.equal(triggers(p,[file]),false,event+' '+file);
  }
  for(const file of ['Cargo.toml','src/main.rs','src/bin/mics-core.rs','settings-tauri/ui/app.js','scripts/apply-update.ps1','www/style.css','local-vue/package.json']){
   assert.equal(triggers(p,[file]),true,event+' '+file);
  }
  assert.equal(triggers(p,['local-vue/scripts/mics-pastel-nodes.css','src/main.rs']),true);
 }
 assert.equal(triggers(paths(windows,'pull_request'),['.github/workflows/build.yml']),true);
 assert.equal(triggers(paths(windows,'push'),['.github/workflows/build.yml']),true);
 assert.equal(triggers(paths(windows,'push'),['AGENTS.md']),false);
 assert.match(windows,/^  workflow_dispatch:/m);
});
test('Web CI validates Web and Windows-workflow PRs; only version bump publishes Web on main',()=>{
 const pr=paths(web,'pull_request'),push=paths(web,'push');
 assert.equal(triggers(pr,['local-vue/scripts/mics-pastel-nodes.css']),true);
 assert.equal(triggers(pr,['.github/workflows/build.yml']),true);
 assert.equal(triggers(pr,['.github/workflows/web-release.yml']),true);
 assert.equal(triggers(push,['local-vue/web-release-version.txt']),true);
 assert.equal(triggers(push,['local-vue/scripts/mics-pastel-nodes.css']),false);
 assert.match(web,/Verify actual native card in Chromium/);
 assert.match(web,/node --test \$tests/);
 assert.match(web,/Get-ChildItem 'local-vue\/tests\/\*\.test\.mjs'/);
 assert.match(web,/Package independently versioned UI/);
});

test('Local Web uses HONSYA163 Windows self-hosted runner with no GitHub-hosted minutes',()=>{
 const jobs=[...web.matchAll(/^    runs-on: (.+)$/gm)].map(m=>m[1]);
 assert.deepEqual(jobs,['[self-hosted, Windows, X64]','[self-hosted, Windows, X64]']);
 assert.match(web,/shell: powershell/);
 assert.match(web,/npx\.cmd playwright install chromium/);
 assert.doesNotMatch(web,/Compress-Archive/);
 assert.equal([...web.matchAll(/package-web-zip\.ps1 -Version/g)].length,2);
 assert.doesNotMatch(web,/sudo |apt-get |ubuntu-24\.04|windows-latest/);
});

test('Windows and Local Web package directly to Releases without Actions artifacts',()=>{
 for(const workflow of [windows,web]){
  assert.doesNotMatch(workflow,/actions\/(?:upload|download)-artifact@/);
  assert.match(workflow,/uses: softprops\/action-gh-release@v2/);
  assert.match(workflow,/fail_on_unmatched_files: true/);
 }
 assert.match(windows,/dist\/MICS-Only-Launcher-Windows\.zip/);
 assert.match(windows,/dist\/MICS-Core-Windows\.zip/);
 assert.match(web,/files: MICS-Web\.zip/);
 assert.match(web,/make_latest: false/);
});

test('PR validates the local web package without write permissions or publication',()=>{
 const pr=web.slice(web.indexOf('  pr_verify:'),web.indexOf('\n  web:'));
 assert.match(pr,/contents: read/);
 assert.match(pr,/node local-vue\/scripts\/package-web\.mjs/);
 assert.match(pr,/package-web-zip\.ps1 -Version \$v/);
 const packer=readFileSync(new URL('local-vue/scripts/package-web-zip.ps1',root),'utf8');
 assert.match(packer,/CreateEntryFromFile/);
 assert.match(packer,/\.Replace\('\\','\/'\)/);
 assert.match(packer,/Assert-WebEntry \$name/);
 assert.match(packer,/Expand-Archive -LiteralPath/);
 assert.match(packer,/manifest\.web_version -ne \$Version/);
 assert.match(packer,/WEB_ZIP_UPDATER_COMPATIBLE/);
 assert.match(packer,/Get-FileHash/);
 assert.doesNotMatch(pr,/contents: write|action-gh-release|secrets\./);
});

test('Signed release only runs on main after successful verification of an unpublished version or explicit dispatch',()=>{
 const pr=windows.slice(windows.indexOf('  pr_verify:'),windows.indexOf('\n  build:'));
 const build=windows.slice(windows.indexOf('\n  build:'));
 assert.match(pr,/contents: read/);
 assert.doesNotMatch(pr,/mics-signing|sign-release\.ps1|action-gh-release/);
 assert.ok(pr.includes("github.event_name == 'push' && github.ref == 'refs/heads/main'"));
 assert.ok(pr.includes('refs/tags/v$env:CORE_VERSION'));
 assert.ok(build.includes("github.ref == 'refs/heads/main'"));
 assert.ok(build.includes("github.event_name == 'push' && needs.pr_verify.result == 'success' && needs.pr_verify.outputs.release_needed == 'true'"));
 assert.ok(build.includes("github.event_name == 'workflow_dispatch' && needs.pr_verify.result == 'skipped'"));
 assert.ok(build.includes('environment: signed-release'));
 assert.ok(build.includes('Main changed; refuse stale release'));
 assert.ok(build.includes("steps.check_tag.outputs.exists == 'false'"));
});
