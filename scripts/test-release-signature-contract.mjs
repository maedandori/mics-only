import fs from 'node:fs';
import assert from 'node:assert/strict';
const thumb='75E0C9C6982A59BE9C4DABC725807A70CBF53DD3';
const l=fs.readFileSync('src/launcher.rs','utf8');
const s=fs.readFileSync('scripts/component-update.ps1','utf8');
const w=fs.readFileSync('.github/workflows/build.yml','utf8');
const a=fs.readFileSync('scripts/apply-update.ps1','utf8');
for(const v of [l,s,a]){assert.ok(v.includes(thumb));assert.ok(v.includes('Get-AuthenticodeSignature'));assert.ok(v.includes("'Valid'"));}
assert.ok(l.indexOf('verify_release_signature(&core)?;')<l.indexOf('binary_version(&core)?'));
assert.ok(s.indexOf('MAEDANDORI signature invalid')<s.indexOf('if($updateLauncher){Probe-Version'));
assert.ok(w.includes("github.event_name == 'workflow_dispatch' && github.ref == 'refs/heads/main'"));
assert.ok(w.indexOf('run: ./scripts/sign-release.ps1')<w.indexOf('name: Package portable ZIP'));
assert.ok(w.includes('dist/MAEDANDORI-Runner.cer'));
console.log('SIGNATURE_CONTRACT_OK');

assert.ok(w.includes("run-runtime-tests: 'false'"));
const ui=fs.readFileSync('settings-tauri/ui/app.js','utf8');
assert.ok(ui.includes("invoke('certificate_open')"));
