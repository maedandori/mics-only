# Offline schedule core snapshot

Machine-control is the canonical source. `upstream-lock.json` pins the five shared JavaScript modules to Git blob hashes from one upstream commit. Update the copies and lock together; never change the offline modules independently. The web CI verifies the exact Git blob hashes and compares the installed copies with the packaged files. Machine-control also checks these public offline copies after source changes and daily; a mismatch requires synchronizing and releasing the offline web package.

The local web remains fully offline at runtime, retains its existing 120-second live sample freshness guard, and has no remote dependency. The Rust agent's weekly JSON generator is not migrated by this change.

Current pinned upstream commit: `be20c9ff9eee7436503287786e23890a7238a520` (accepted Machine-control main). Canonical Worker views marked `unified-worker-v1` retain projected times without adding repeated-change minutes again; offline and legacy views still calculate using the existing shared rules. The existing 120-second offline freshness guard stays in place. Release only after Web CI passes and all five pinned blobs match accepted main.

## Incident prevention — 2026-12-04 JST

PR #24 Web CI 47237726481: 32/33 tests passed; the pinned upstream Git blob test failed because two changed modules were copied without refreshing the lock. Verify all five module blobs against one accepted upstream commit and update the copies, upstream-lock.json and this README in the same PR. Preserve the checksum assertion; never disable it to publish. Check lock consistency before bumping the web release version. See Machine-Control docs/incident-memory.md (MC-002).
