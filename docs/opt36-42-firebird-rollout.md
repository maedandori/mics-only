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
