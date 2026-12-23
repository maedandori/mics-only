# Firebird 2.1.4 — single-machine opt-in pilot

This branch is an unpublished candidate, based on PR #53 at `b3a1a172133c5738c79eff209544cb86f46ab2e2`. Production stays on v0.2.94 until explicitly approved. Candidate version v0.2.95 is reserved only for this branch, not a release or tag. Recheck version availability and main divergence before approval. No changes to schema, triggers, lease, SQL cadence or cloud synchronization.

## Acceptance before installing

- Exact final candidate must pass Windows Verify on the dedicated HONSYA163 non-signing runner.
- Reference integration runs: [real Firebird 2.1.4 lifecycle](https://github.com/maedandori/mics-only/actions/runs/51353954287), [360 rapid reads and restart](https://github.com/maedandori/mics-only/actions/runs/51354526207), [one-hour 10-second cadence soak](https://github.com/maedandori/mics-only/actions/runs/51357625830) (pending at candidate creation). They test the parent PR product source, not the candidate version bump/INI default change. Do not treat a pending run as passed.
- Do not bypass signing or use the unsigned Verify output in an installed Launcher. Build approved release only with the protected signed-release environment and existing signature validation.
- Existing release workflow publishes a regular release; it is not a private pilot distribution mechanism. Require explicit publication approval. No remote update commands or updates to other machines.

## Single pilot

- Choose an approved agent and maintenance window, record its version, mode, role/lease and baseline traffic before changes. Never start a duplicate agent with the same identity. Preserve existing signed binaries and component manifest, configuration, DPAPI store, local data and web assets via approved backup procedure. Do not copy encrypted secrets to another Windows identity or expose credentials in logs.
- Install only the approved signed package using the existing supported update path. Confirm version and role. Leave other agents on the currently installed version.
- In the pilot's existing `mics.ini` beside the Core EXE, modify or add exactly one key within the existing [mics] section: `firebird_connection_mode=persistent`. Preserve all other settings; Settings saves this key. Normal Core restart is required. No change to connection host, port, database path, credentials or interval. Unset or invalid key selects Fresh.
- Confirm valid Firebird machine and schedule snapshots, Cloudflare/Turso receipts, dashboard updates, local web/PWA and lease behavior against baseline. Compare real production changes while protecting confidential data. Never write test rows or restart factory Firebird.
- Observe local telemetry for at least 24 hours of normal operation including a shift change: attachment attempts, open failures, transaction begun/ended/uncertain, realtime errors and latency, SQL count, cloud receipts, CPU/RAM on Core and server. For a healthy continuous active epoch one retained attachment is expected. An attachment may legitimately change during lease loss, restart, or connection failure. No idle transaction between polls. A persistent connection does not reduce application SQL count by itself.
- Real Firebird 2.1.4 tests used synthetic rows; they do not establish factory snapshot/query parity or hardware resource savings. Driver's blocking socket behavior is still a gap for blackhole failures. No deliberate fault injection on factory infrastructure.

## Abort / rollback

At any stale/missing data, unexpected transaction/lease behavior, excessive errors, or sustained regression, change the single mode key to `firebird_connection_mode=fresh` and perform a normal Core restart; check data freshness and active role before resuming. If needed, restore the backed-up signed previous installation using the approved version rollback process. Do not replace only an active A/B slot while the Launcher is running. Never bypass Authenticode, disable TLS validation or force lease ownership. Stop broader rollout until reviewed.

## Approval gates

1. Final candidate CI and isolated soak result.
2. Explicit approval to merge and publish a signed candidate.
3. Explicit selection/approval of pilot agent and maintenance window.
4. 24-hour representative pilot evidence and separate approval for wider rollout.

## Local signed build version guard

The version preflight validates the four package manifests and derives the web archive directory from the checked Core version. The read-only `-ValidateOnly` mode needs no version argument. If an authorized operator uses the separate local signing script (not the protected GitHub release workflow), they must explicitly specify the reviewed version, e.g. `./scripts/build-signed-local.ps1 -ExpectedVersion 0.2.95`. The existing clean-checkout and Authenticode checks remain in force. Do not execute actual local signing for an unpublished candidate without approval.
