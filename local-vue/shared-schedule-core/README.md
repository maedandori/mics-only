# Offline schedule core snapshot

Machine-control is the canonical source. `upstream-lock.json` pins the five shared JavaScript modules to Git blob hashes from one upstream commit. Update the copies and lock together; never change the offline modules independently. The web CI verifies the exact Git blob hashes and compares the installed copies with the packaged files. Machine-control also checks these public offline copies after source changes and daily; a mismatch requires synchronizing and releasing the offline web package.

The local web remains fully offline at runtime, retains its existing 120-second live sample freshness guard, and has no remote dependency. The Rust agent's weekly JSON generator is not migrated by this change.

Current pinned upstream commit: `0a6f8fabfdfdb6bc0623279628be61ed498b9cc2` (Machine-control PR #140, pending upstream acceptance at preparation). Shared live shift projection uses the same pending repeat setup offsets as Excel and online; the existing 120-second offline freshness guard stays in place. Release only after both repositories pass CI, upstream is accepted and all five pinned blobs are confirmed identical to accepted main.

## Incident prevention — 2026-12-04 JST

PR #24 Web CI 47237726481: 32/33 tests passed; the pinned upstream Git blob test failed because two changed modules were copied without refreshing the lock. Verify all five module blobs against one accepted upstream commit and update the copies, upstream-lock.json and this README in the same PR. Preserve the checksum assertion; never disable it to publish. Check lock consistency before bumping the web release version. See Machine-Control docs/incident-memory.md (MC-002).
