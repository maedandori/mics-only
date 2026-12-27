# Offline schedule core snapshot

Machine-control is the canonical source. `upstream-lock.json` pins the five shared JavaScript modules to Git blob hashes from one upstream commit. Update the copies and lock together; never change the offline modules independently. The web CI verifies the exact Git blob hashes and compares the installed copies with the packaged files. Machine-control also checks these public offline copies after source changes and daily; a mismatch requires synchronizing and releasing the offline web package.

The local web remains fully offline at runtime, retains its existing 120-second live sample freshness guard, and has no remote dependency. The Rust agent's weekly JSON generator is not migrated by this change.

Current pinned upstream commit: `8760b0f25a3957c064271575411991badf25aaf5` (accepted Machine-Control main, PR #311; includes the PR #293 stamp-swap rule). Canonical Worker views marked `unified-worker-v1` retain projected times without adding repeated-change minutes again; offline and legacy views still calculate using the existing shared rules. The existing 120-second offline freshness guard stays in place. Release only after Web CI passes and all five pinned blobs match accepted main.

## Incident prevention — 2026-12-04 JST

PR #24 Web CI 47237726481: 32/33 tests passed; the pinned upstream Git blob test failed because two changed modules were copied without refreshing the lock. Verify all five module blobs against one accepted upstream commit and update the copies, upstream-lock.json and this README in the same PR. Preserve the checksum assertion; never disable it to publish. Check lock consistency before bumping the web release version. See Machine-Control docs/incident-memory.md (MC-002).

## Incident follow-up — 2026-12-10 JST

PR #38 Windows and Local Web CI runs 48415832630 / 48415832739 failed the existing pinned-blob assertion after the resin modules were copied without updating upstream-lock.json. The five actual local Git blobs have now been compared against the exact candidate upstream commit; the lock and README are updated together, with the assertion retained. Re-run both checks; do not release before PR #200 is accepted and parity is verified. Rust compilation and production verification are still pending.

2026-12-10: same-mold stamp swap restricted to confirmed 丸穴; different mold retains next-stamp confirmation. Updated shared blobs and pin together for candidate PR #200.

Clarification: distinct product codes on the same mold require stamp swaps on both entry and exit of 丸穴, even without named stamp aliases. Repeated identical product code is excluded. Shared core blobs and pin synchronized.

2026-12-15: synchronize accepted upstream stop-boundary fix; a forecast may move the beginning of 生産調整 but never the planned restart or later production block. No runtime network dependency. Web-only CI and local-web verification required before release.

2026-12-26: synchronize accepted upstream stamp-swap expansion (PR #293): same-mold stamp changes now apply beyond 丸穴 when the stamp group differs, with the schedule-view cache key bumped to 11. Copies, upstream-lock.json, this README pin and the offline stamp regression test are updated together; Web CI must pass before any offline release.
