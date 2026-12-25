# OPT-36 and OPT-47: Firebird and launcher recovery

This document uses the Dec 20 OPT numbering. The older #50 roadmap used 36–42 for its Firebird work; it was not a duplicate implementation.

## OPT-36: preserve the deployed contract

- Main `f7a31e98422cae128a9d5d46114d823bd8464f77` already contains #50. HONSYA163 Windows Verify [50397591072](https://github.com/maedandori/mics-only/actions/runs/50397591072) passed; signing was skipped. The independent #51 remains an unmerged diagnostics PR and is not a dependency of this change.
- The pinned pure-Rust driver has no configurable TCP deadline exposed here. A real short read transaction, not a redundant ping, validates a retained attachment; the actual read failure closes it, and a later authorized poll can reconnect. Realtime, schedule and materials use separate transactions, with lease checks before and after each read. Neither schema, triggers, source data nor polling cadence change.
- The committed #50 isolated Firebird tests recorded 6→1 attachments over six reads, while the cold schema+data SQL statements fell from 4→2 and warm stayed 1. These are isolated results, not factory measurements. Existing hourly counters distinguish SQL, attachments, reconnects, timeouts and query duration. Fresh remains the default. Do not enable persistent mode on factory equipment based on this run; verify real compatibility and long-running behavior separately.

## OPT-47: launcher crash-loop gap

Previously ordinary automatic starts could continue indefinitely at the existing per-attempt delays, even when all retained recovery options had been exhausted. The launcher now pauses ordinary automatic starts for five minutes after five unexpected crashes/start failures in a rolling five-minute window. It records a single capped marker per entry, then automatically retries when the cooldown expires. The normal first four restart delays, health deadlines, existing three-failure A/B rollback, Admin-requested download/preflight, and runtime-ready promotion are unchanged. An exact restored or verified new slot gets a clean budget. The budget is process-local, uses monotonic time, and does not change INI, DPAPI, A/B state formats, Agent version, cloud retry, schema or production. No new request, timer or database traffic.

Fake-clock tests exercise the limit, boundary, expiration, and clean budget of a restored/new verified slot. No production load or factory recovery measurements. Existing unsigned Windows Verify is required; this has no release workflow changes. For rollback before merge close the Draft; a future installed launcher rollback must follow the existing component procedure and preserve settings and slots. There is no migration or automatic update.
