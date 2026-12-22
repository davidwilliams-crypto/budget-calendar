# Budget Calendar

Budget Calendar provides a Windows desktop budget calendar and an Android installable web app backed by a private household synchronization service. Both use the same Rust calculations. The mobile service and deployable package are built locally; hosting and a real HTTPS address still require configuration. Physical phone installation has not been verified.

## Installing (for people using the app)

Download the setup program from the [latest release](https://github.com/davidwilliams-crypto/budget-calendar/releases/latest). [docs/INSTALL.md](docs/INSTALL.md) walks through installing it and starting a first budget. Signed releases are published by `.github/workflows/release.yml`; [docs/RELEASING.md](docs/RELEASING.md) covers its one-time Azure and GitHub setup.

## Saving your work

Use **File → Save encrypted as…** in Windows to create a new password-protected budget. Save the password separately. The original and earlier backups stay as they were. Check the filename in the header before continuing.

Shared budgets have a separate recovery key. Keep an offline copy of the key and use a long, unique household passcode. The phone protects its offline work with a device key. A person using an unlocked device or browser profile may still be able to read it. Wait for **Synced** or export an encrypted backup before clearing site data or changing devices.

## Windows build and local releases

Use stable Rust with the Windows MSVC toolchain and the `wasm32-unknown-unknown` target. Set `CARGO_HOME` to your offline cache if it lives outside the default Cargo directory. Use Node.js 24.24.0 or a later 24.x patch for the service and test suite. On a fresh machine, install the target with `rustup target add wasm32-unknown-unknown` and populate the cache with `cargo fetch --locked` before building.

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/build-mobile.ps1
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/release-gate.ps1
cargo build -p budget-gui --release --offline
target/release/budget-gui.exe --version
target/release/budget-gui.exe --version-json
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/tests/archive-release.Tests.ps1
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/archive-release.ps1
```

`scripts/release-gate.ps1` is the one test command: it runs the workspace, build-script, parity, mobile unit, browser, three-client integration and release-script tests, and checks that the shipped phone engine matches its Rust sources. Any failure fails it, and so does a skipped step unless `-AllowSkip` is passed. Browser steps need Playwright and Chromium; set `PLAYWRIGHT_MODULE_PATH` and `BUDGET_CHROME` if they are not found. Logs go to `target/release-gate/`. `.github/workflows/ci.yml` runs the same gate on Windows for pushes and pull requests.

Build mobile assets before the final Windows build: its build identity includes the shared Rust engine, mobile assets, service, documentation and release scripts. The archive script checks its exact build-generated inventory against the source. Follow [AGENTS.md](AGENTS.md) for version, changelog, test and archive requirements. Existing versions are immutable. Keep any running application and unsaved draft open while building a new executable.

Personal `.bgt` files remain standalone files. Shared budgets use explicit application sharing actions and their own synchronization state. Never use personal budgets as fixtures or put them in source/release archives. Tests generate data under `target/`.

## Android and household sharing

See [mobile build, packaging and installation](budget-mobile/README.md) and the [deployment guide](budget-mobile/server/DEPLOYMENT.md). `scripts/package-mobile.ps1` creates an immutable versioned ZIP under `target/mobile-release-vVERSION/` with SHA256 manifests, a Node.js 24.x service (24.24.0 or later), PWA assets and Docker deployment files. No npm dependencies are needed.

Deploy a single service with a persistent private SQLite volume behind HTTPS ingress. Supply the real HTTPS public origin and initial setup secret through hosting configuration. The owner creates the household account/budget and private invitations; each editor uses their own account. The current implementation encrypts budget contents on the device; the final privacy choice still needs confirmation before real household use. Share the encryption recovery key separately and keep an offline recovery copy. Open the actual deployed HTTPS address in Android Chrome and choose **Install app** or **Add to Home screen**. No deployed URL or phone-installation result is included in this local release.

The latest 50 revisions are browsable, offline edits survive normal restart, and concurrent edits require visible conflict resolution. A local save becomes synchronized only after server acknowledgement. Keep client exports, encryption recovery keys, service backups and account recovery procedures in place before relying on the household service.
