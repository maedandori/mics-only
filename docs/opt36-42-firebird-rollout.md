# OPT-36–42: Firebird read lifecycle (staging)

Base `c2c68d2a57bba05bae5c688abdf3dbea210fc0c4`. Rust remains the only implementation in scope. No production Firebird connection, writes, DDL, schema/trigger/index changes, installer or Agent rollout. No changes to Machine-Control, Print-Go, Fujifilm-print or Excel Daily.

## Preconditions and known history

- `805572820a` added persistent reuse. `b1995b66a6` switched to a fresh attachment per poll to avoid stale snapshot; those diffs do not establish the exact root cause in the factory. Never simply revert the fix.
- Cargo pins pure-Rust [rsfbclient 0.29.0](https://docs.rs/rsfbclient/0.29.0/rsfbclient/struct.SimpleConnection.html). Its explicit transaction mode requires an explicit consuming end, not a retaining commit/rollback. Verify actual pinned wire implementation and behavior in the delivery lane, not just docs; never claim OS I/O timeout/cancellation if the driver doesn't implement it.
- Realtime reads stay 10 seconds. Use at most one persistent attachment for the currently active reader; each poll's data must be fully materialized and any successful/failed transaction ended before waiting or Cloudflare/Turso publishing. Recheck lease after blocking work. Dispose the attachment if mode or lease changes or if transaction close is uncertain. Do not detach a competing background task on expiry.
- Keep Fresh Connection as the default pending a controlled check on the intended Firebird version. Toggle back to Fresh without replacing the EXE. Roll back any release only through existing launcher/Core A/B procedures and preserve settings and data. Do not enable new mode on an existing Agent as part of code verification.
- The raw 10-second theoretical maximum is 360 cycles/hour. It is not a measured production statement or connection count, and different task classes can share a poll. Benchmark like-for-like and label simulation separately.

## Windows CI gate (OPT-42)

The original Windows verification routes to `windows-latest`; the original Web PR job uses generic Windows/X64 labels, which can select the signing runner. Verification is pinned instead to dedicated `mics-verify` on **HONSYA163**, with a runner-name guard before checkout. No label should be assigned to HONSYA163-SIGNING. Keep the signed manual release job unchanged. Do not open the combined PR or invoke checks until the dedicated non-signing runner is verified. Local no-credentials tests are not CI. The final Windows workflow must preserve old settings, Core A/B, no-artifact ZIP checks and Web locally. Review, merge, release and deployment are separate decisions.

## Staged results (not production measurements)

- Non-signing HONSYA163 `mics-verify` canary 50324291022 passed, Rust/Cargo 1.100.1 and Node available; no EXE built by canary.
- Linux Rust 1.100.1 core component: 54 unit tests pass. Six reads of a changing table in a disposable Firebird 3.0.12 fixture opened 6 attachments in Fresh mode and 1 in Persistent. Fixture mean 92.652→13.579 ms; this is not factory latency. Changes were observed in sequence, transaction IDs advanced, and the fixture observed zero idle reader transactions. Remaining caveat: pure-Rust driver does not expose a socket deadline; no overlap/fake cancellation. Fresh remains default.
- Cold realtime schema + data: 4→2 SQL statements by batching the three identical catalog probes. Warm realtime remains one data SELECT. Isolated Firebird 3.0.12 catalog plan retained three same index accesses plus a singleton catalog row; eight optional field variants passed. Do not infer factory rows/CPU/time savings.
- OPT-40 future defect reconciliation only; no new live queries without the verified defect schema/keys. OPT-41 uses bounded, asynchronously buffered local Firebird telemetry and existing Settings refresh; no second poll or raw SQL/error/credential log.
- Full combined Windows verification, real factory data/long soak, release and production approval still pending. No Agent install or update is authorized.

- Windows/Web runs 50325652901 and 50325653202 reached the Web regression and stopped on a static source anchor looking for the former `collect(` method. The collector now borrows the Active transaction (`collect_from_db`). Keep the disk-write/cloud-sync exclusions, require the same shared connection and add a guard against a second attachment; never skip the test. Rerun both protected Windows lanes.

- 19/12 00:35 JST: HONSYA163 Windows CI 50326285280 passed Rust tests/build but timed out on legacy Launcher recovery smoke test. That fixture used production's fixed loopback 8787, which makes it unsafe and ambiguous on a factory runner. Verify the same A/B and process-lifetime assertions with an unsigned test-only loopback build on 48787, guard port availability and verify the responding PID belongs to the temporary install. Standard and signed packaging remain feature-free on 8787. A port collision was suspected, not yet proven by the first run.
