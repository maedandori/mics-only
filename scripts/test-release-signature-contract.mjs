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
assert.ok(w.includes("github.ref == 'refs/heads/main'"));
assert.ok(w.includes("github.event_name == 'workflow_dispatch' && needs.pr_verify.result == 'skipped'"));
assert.ok(w.includes("github.event_name == 'push' && needs.pr_verify.result == 'success' && needs.pr_verify.outputs.release_needed == 'true'"));
assert.ok(w.includes('needs: pr_verify')&&w.includes('!cancelled()'));
assert.ok(w.includes('Check unpublished version after main verification')&&w.includes('git ls-remote origin "refs/tags/v$env:CORE_VERSION"'));
assert.ok(w.includes('Require current reviewed main')&&w.includes('Main changed; refuse stale release'));
assert.ok(w.indexOf('run: ./scripts/sign-release.ps1')<w.indexOf('name: Package portable ZIP'));
assert.ok(w.includes('dist/MAEDANDORI-Runner.cer'));
console.log('SIGNATURE_CONTRACT_OK');

assert.ok(w.includes("run-runtime-tests: 'false'"));
const ui=fs.readFileSync('settings-tauri/ui/app.js','utf8');
assert.ok(ui.includes("invoke('certificate_open')"));

const core=fs.readFileSync('.github/actions/build-and-test-core/action.yml','utf8');
const sign=fs.readFileSync('scripts/sign-release.ps1','utf8');
assert.ok(w.includes('runs-on: [self-hosted, Windows, X64, mics-signing]'));
assert.ok(w.includes('environment: signed-release'));
assert.ok(w.includes("use-installed-rust: 'true'"));
assert.ok(w.indexOf('sign-release.ps1 -PreflightOnly')<w.indexOf("run-runtime-tests: 'false'"));
assert.ok(core.includes("if: inputs.use-installed-rust != 'true'"));
assert.ok(core.includes('Rust/MSVC link preflight failed'));
assert.ok(sign.includes('GetRSAPrivateKey')&&sign.includes('SIGNING_PREFLIGHT_OK'));
assert.ok(sign.includes('SignData')&&sign.includes('VerifyData'));
assert.ok(sign.includes('sign /sm /s My /sha1')&&sign.includes('verify /pa'));
assert.doesNotMatch(core,/shell: bash/);

// Windows PowerShell 5.1 may decode generated BOM-less scripts using ANSI.
assert.doesNotMatch(core,/[^\x00-\x7f]/);
assert.ok(core.includes('$stampConfirmation=-join ([char[]]@(0x523B,0x5370,0x78BA,0x8A8D))'));
assert.ok(core.includes('$productChange=-join ([char[]]@(0x54C1,0x756A,0x66FF,0x3048))'));
assert.ok(core.includes("types.push('$stampConfirmation')"));
assert.ok(core.includes('Contains($productChange)'));
