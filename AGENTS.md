# MICS-only contributor checks

- Use feature branches and passing relevant PR checks before merging or releasing.
- Web-only changes in `local-vue/**` (except the shared `local-vue/package.json`) or `.github/workflows/web-release.yml` require the independent Web CI: HTML/CSS/JS build, native Chromium checks, regression tests and package validation. Do not require Windows EXE, Launcher or Tauri builds for these changes. Bump `local-vue/web-release-version.txt` to publish a new independent Web release.
- Changes outside the Web-only scope (except contributor guidance), including mixed Web/Core changes, the shared package version, Rust, Launcher and Tauri, require passing Windows PR CI. Changes to the Windows workflow itself require Windows and Web PR checks; merging workflow-only changes does not republish an unchanged Core release. Manual Windows workflow dispatch remains available.
- Preserve Firebird read-only operation, lease protocol, MICS forecast and sync cadence when editing UI.
- Japanese user-facing labels and messages; preserve technical identifiers, product data and SQL syntax.
- Use literal replacement callbacks, validate edited files, retain all existing regression tests, and verify release assets before reporting success.

- Windows Local Web packaging: use `local-vue/scripts/package-web-zip.ps1` for both PR and release. Explicit `/` ZIP entry paths and updater-compatible validation of the actual archive are mandatory. Windows `Compress-Archive` plus extraction alone is not a sufficient compatibility check. Never change an already published Web tag; bump the independent Web version for a correction.

- Starting mo0.2.93 / ml1.0.9, internal releases are unsigned on HONSYA163, using the mandatory official GitHub asset URL/size/SHA256 contract, version checks and rollback. Do not publish a release without passing PR checks. Do not change Windows security settings. The initial signed-to-unsigned transition must be manual.
