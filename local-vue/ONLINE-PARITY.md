# Online parity — mw1.0.13

Reference: machine-control main 82213c8c6bfc995086cd85896a36bf114972ff92.
The independent mw1.0.12 still had a donut and old cycle dial, and skipped sample milestones.
This change mirrors the online card body and CSS, with a native-runtime adaptation for the linear cycle component.
It copies canonical schedule-core and schedule-view byte-for-byte, uses the same sample filter/grouping and display colors, and exposes immediate planned hold in the next-plan panel.
The local countdown, cached JSON, SSE, Firebird read-only pipeline and independent web package remain unchanged.
Cloud-only account, note/photo and admin layout API controls are not ported; local CSS uses online defaults.
The separate local all-machine product list remains unchanged; it is not the online full-schedule table.
CI must verify native Chromium and Windows package before merge. Actual device/browser parity remains pending.

- CI #62 failed on an unescaped string in the generated next-change classifier. Fixed quoting; retest required. Canonical snapshot updated to machine-control PR #198 head 2ee2413 (mold-before/after sample boundary); not deployed yet.

- CI #64: native build and Chromium passed. Three regression failures were stale old sample expectations and pinned upstream hashes. Updated those to the verified upstream blobs, including sample entry/exit in next-plan behavior and explicit before/after tests. Full retest required.
