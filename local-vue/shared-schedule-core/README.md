# Offline schedule core snapshot

Machine-control is the canonical source. `upstream-lock.json` pins the five shared JavaScript modules to Git blob hashes from one upstream commit. Update the copies and lock together; never change the offline modules independently. The web CI verifies the exact Git blob hashes and compares the installed copies with the packaged files. Machine-control also checks these public offline copies after source changes and daily; a mismatch requires synchronizing and releasing the offline web package.

The local web remains fully offline at runtime, retains its existing 120-second live sample freshness guard, and has no remote dependency. The Rust agent's weekly JSON generator is not migrated by this change.

Current pinned upstream commit: `4a455bc6f72350b092741bc52c6d1ce258d58c15` (PR #62 candidate). Release only after both repositories pass CI and upstream is accepted.
