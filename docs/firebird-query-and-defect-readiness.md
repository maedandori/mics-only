# OPT-39–40: Firebird query baseline and defect-detail readiness

Source baseline: `maedandori/mics-only` main `c2c68d2a`. These counts are SQL
entry points visible in source on a successful operation, not measurements
of production rows, CPU, latency, wire frames, database plans, or reconnects.

| Operation | Before | This change | Notes |
| --- | ---: | ---: | --- |
| First successful realtime read in a process | 4 SQL requests | 2 SQL requests | Three identical catalog predicates now share one scalar SELECT; data statement unchanged. |
| Warm realtime read | 1 | 1 | One batch for the same 14 machines; not 14 separate calls. |
| First successful schedule read in a process | 3 | 3 | SCHEDULE and MORDER metadata plus one data SELECT. |
| Warm schedule read | 1 | 1 | Existing date-overlap filter and machine/sequence sorting. |
| Materials reconciliation | 2 | 2 | PARTS plus six RESIN links, and the independent full RESIN offline catalog. |

A failed startup or missing connection may have a different count. All existing
retry, lease, polling and caching behavior stays the same in this slice. Existing
materials catalog is normally refreshed daily, with a shorter retry on failure,
and its local CSV/JSON is not rewritten when unchanged. Do not replace it with a
per-machine catalog query. Support for configurable cadence and load-aware
backoff remains in `polling.rs`; any 10-second installed target is configuration,
not a production measurement.

## What is and is not optimized

- The realtime cold catalog now submits three scalar counts from the singleton
  `RDB$DATABASE`. Same positive-count flags and exact optional-column predicates:
  SCHEDULE.MEND, MACHINEWORK.REALPICKQTY and MACHINEWORK.TODAYQTYNG.
  The server may still do three catalog index searches. No claim of fewer rows.
- The current realtime data SQL already selects an explicit tuple. It joins
  MACHINEWORK to SCHEDULE by machine + production order and to TOOL by entry
  number. Its correlated MORDER cycle lookup chooses the latest positive cycle
  among eligible, non-deleted rows. Collapsing joins or prefetching whole catalogs
  without real plans and cardinalities could change ambiguity handling, missing
  values, newest-order choice or reads. The schedule SQL similarly has overlap,
  ordering, priority and planned-quantity semantics that must remain intact.
- The independent RESIN export intentionally contains deleted/obsolete rows with
  flags. Replacing it with the active-only resin joins would change local data.
- The project pins rsfbclient 0.29.0. Persistent statement reuse depends on actual
  connection/transaction lifecycle and driver behavior; this change does not
  claim a new prepared-statement cache or touch connection policy.
- Before considering another rewrite, use an authorized isolated replica/offline
  copy with matching server version, schema and representative cardinalities.
  Obtain real index prefixes/direction and plans for the current selective
  paths: MACHINEWORK(MACHINENO), SCHEDULE(MORDERNO,MACHINENO),
  TOOL(ENTRYNO), MORDER(MORDERNO,ENTRYNO), and the schedule range predicates.
  These are access-path candidates to inspect, not claims that indexes exist,
  instructions to create indexes, or prescriptions of column order. Compare
  full result parity (including null, duplicate and ambiguous rows) plus reads,
  statement latency and plans; keep the existing query if it regresses.
  No DDL or plan execution against production is included.

## Local Firebird verification

Upstream Firebird 3.0.12.33787, embedded against a newly created blank scratch
database, no user tables, no external connections. In a read-only transaction,
the exact existing predicates returned `0 / 0 / 0` in both versions. Each old
statement used `RDB$RELATION_FIELDS INDEX (RDB$INDEX_4)`; the bundled statement
retained these three index searches with `RDB$DATABASE NATURAL` over its single
row. Substituting known present/absent system fields gave all eight matching
presence combinations without creating or altering a user table. An additional
synthetic SQLite catalog fixture checked duplicate positive counts and padded
field names. This confirms catalog query syntax and parity on the isolated
engines, not production schema, query plans or measured load.

## OPT-40 staged design: disabled until the source schema is confirmed

Current realtime fields `qty_ng` and optional `qty_ng_shift` are total counters
from MACHINEWORK.TOTALQTYNG and optional MACHINEWORK.TODAYQTYNG. The latter is
labelled `mics_today` when provided, not independently proven to represent a
particular shift. A total is not an itemized defect event and cannot reveal a
redistribution between defect kinds at the same total. Missing/invalid signals
must not be treated as a confirmed zero/reset; the existing realtime JSON
normalization must not be silently replaced for this feature.

1. Establish from authorized schema evidence the true defect detail relation,
   primary/event key, machine/order scope, type mapping, shift/time semantics,
   existing indexes and whether edit/deletion timestamps or revisions exist.
   No relation, trigger, watermark, or WHERE clause is invented here.
2. When details are available, observe verified monotonic samples per machine.
   Coalesce by validated machine + order + authoritative shift. A new order,
   shift rollover, count increase/decrease or first verified sample schedules
   only that bounded scope; on rollover include the previous scope for final
   reconciliation if it is known. Discard stale source samples, and preserve
   separate state for lost connectivity, ambiguity, holidays and missing
   counters instead of assuming a reset. Dedupe scope work across ticks.
3. Periodically reconcile bounded, previously observed scopes even if total did
   not change: compare stable detail identities + revisions/payload fingerprints
   so equal-total edits and deletions inside a closed, proven range are detected.
   Without a revision/window that covers historical amendments, report the
   coverage limitation rather than advancing a speculative watermark. Never
   scan the entire history every 10 seconds.
4. Run detail work only after a successful realtime sample, while the current
   lease and background capacity are valid, with conservative budgets, bounded
   ranges, retry limits and no concurrent query on the reader. Advance a
   checkpoint only after a complete validated result is persisted; do not
   advance on partial reads, failed queries, restart or lost lease. Realtime
   sampling and freshness remain independent.
5. Future release gate: match real detail index/plan, verify total→same-total
   correction, negative/reset counts, shift/order changes, stale and duplicate
   snapshots, partial errors and lost leases on synthetic or approved replica
   data. Measure query/request counts and realtime latency parity separately.
   Keep detail reads disabled until all checks pass and activation is approved.

No additional Firebird query or UI is introduced for OPT-40. There is no
production mutation, schema migration, release or agent update in this slice.
Rollback simply reverts the cold metadata bundling if needed; no data changes
are involved.
