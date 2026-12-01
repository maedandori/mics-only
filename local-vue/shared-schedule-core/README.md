# Offline schedule core snapshot

Canonical source: [Machine-control commit b58aea16999e3edf020d67884ee37ce90171ddaa](https://github.com/maedandori/machine-control/commit/b58aea16999e3edf020d67884ee37ce90171ddaa). The three JavaScript files here are byte-for-byte snapshots from worker/. Do not edit independently; replace together from a verified upstream commit. Local build copies them into the offline package. The Rust agent's weekly JSON generator is not migrated by this change.

ETA and view adapter copied from Machine-control commit f9444b3da7a84283d75d84e8e0dd310aa1c77b16. Local web keeps its existing 120-second sample freshness guard; no remote dependency.
