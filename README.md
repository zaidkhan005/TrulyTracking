# FocusLedger

A local-first, privacy-secured, $0 cross-device time tracker and honesty ledger
for macOS, Windows, and Android.

- No paid servers, accounts, telemetry, or AI APIs.
- No browser extensions. Desktop URL and window reading happens at the OS level.
- All backups are plain, human-readable CSV with strict RFC 4180 quoting.
- Backups live outside private app sandboxes so uninstalling never deletes data.
- Sync works over local Wi-Fi (mDNS) and free Tailscale with HMAC-signed requests.

## Status

| Area | State |
| --- | --- |
| Core ledger (SQLite WAL, reconciler, rulebook, 4-CSV engine, Smart Merge, Full Replace snapshots) | Implemented and tested |
| OS readers and permission gate (macOS Accessibility, Windows UI Automation, Linux dev reader, onboarding, watchdog) | Implemented; macOS/Windows branches are target-gated and were not compiled or run in this Linux environment |
| Local Axum server and WebSocket player / pairing / HMAC sync / yt-dlp fallback | Implemented and tested |
| Policy engine (20 s dwell, auto-start, speed bump, 90-minute guardrail) | Implemented and tested as pure logic |
| Calm Telemetry React dashboard (four views, ECharts, Clean Player, overlays) | Implemented; frontend build passes and all four views were opened in a browser preview. UI/UX rules from [design-system/focusledger/MASTER.md](design-system/focusledger/MASTER.md) (see [docs/DESIGN_SYSTEM.md](docs/DESIGN_SYSTEM.md)) are applied |
| Idle-gated camera presence engine | Gating, 30 s cadence, micro-motion, 90 s grace and keep-awake logic implemented and tested. Native camera capture (nokhwa) and the ONNX torso/person detector (ort, YOLOv8-style model from `FOCUSLEDGER_ONNX_MODEL`, micro-motion fallback without it) live behind the optional `camera` feature and are wired into the shell daemon; compiled here with `desktop-shell,camera` on Linux, but not run with a real camera and model file. CI checks the same features on macOS and Windows (passed in run 52461771345); release builds use `desktop-shell,camera` |
| Android companion (`android/`) | Written (Kotlin/Compose, UsageStats, SAF CSV backup, HMAC pairing/sync, sentinel, boot receiver, WorkManager, unit tests); `testDebugUnitTest` and `assembleDebug` pass with JDK 17 and Android SDK 35 |
| Tauri v2 desktop shell (tray menu, borderless overlay pills, hide-on-close window, local server + daemon threads, single instance) | Implemented behind the optional `desktop-shell` Cargo feature; `cargo check` and `cargo clippy --features desktop-shell` (and `desktop-shell,camera`) pass on Linux with a stub pkg-config sysroot; not run interactively on macOS or Windows yet |
| Signed zero-uninstall updater (version compare, minisign `.sig` verification against embedded key, pre-update CSV backup, in-place swap, relaunch, post-update migrations/integrity check) | Implemented and tested (7 tests); macOS/Windows-only swap branches are target-gated and were not compiled here |
| Google Drive backup (`drive.file` scope, PKCE loopback OAuth, `/FocusLedger Backups/YYYY-MM-DD/` upload/update in place, validated restore into Smart Merge) | Implemented and tested against an in-process Axum mock (4 tests) plus server route test; not yet tried against live Google Drive |
| LAN discovery (`_focusledger._tcp.local.` mDNS advertisement with a stable desktop id in TXT records, `GET /api/v1/discover`, Android `NsdManager` fallback lookup when QR hosts do not answer) | Desktop advertisement, same-host mDNS browse test, and the discover endpoint pass here; Android browsing is compiled into the app but was not run on a device or emulator |
| Location of sync transport tests | HMAC ping, batch sync, export/import and pairing are covered by server tests; mDNS multicast was verified on this Linux host |
| CI and signing | Rust/UI/Android CI, Tauri shell check (macOS + Windows), Android signed-release workflow with fingerprint gate, and `release-desktop.yml` (macOS certificate fingerprint gate, raw-binary `.sig` signing, merged `latest.json`); workflows have not been executed on GitHub yet |

Known gaps are tracked in [docs/IMPLEMENTATION_PLAN.md](docs/IMPLEMENTATION_PLAN.md)
and setup/signing details are in [docs/SIGNING_AND_SETUP.md](docs/SIGNING_AND_SETUP.md).

## Core commands

```sh
export PATH="$HOME/.cargo/bin:$PATH"
cargo fmt --manifest-path desktop/src-tauri/Cargo.toml --check
cargo clippy --manifest-path desktop/src-tauri/Cargo.toml --all-targets -- -D warnings
cargo test --manifest-path desktop/src-tauri/Cargo.toml

cd desktop && npm ci && npm run build

cargo run --manifest-path desktop/src-tauri/Cargo.toml -- init ./focus.db
cargo run --manifest-path desktop/src-tauri/Cargo.toml -- import ./focus.db ../../shared/schemas/fixtures/valid
cargo run --manifest-path desktop/src-tauri/Cargo.toml -- reconcile ./focus.db 2026-01-10
cargo run --manifest-path desktop/src-tauri/Cargo.toml -- export ./focus.db ./out-backup

# Local UI preview (development bypass only; loopback by default)
FOCUSLEDGER_DEV_BYPASS_PERMISSIONS=1 cargo run --manifest-path desktop/src-tauri/Cargo.toml -- serve ./focus.db
```

Optional `yt-dlp` on PATH powers the Clean Player fallback for videos whose
owners disabled embedding. Android requires Java 17 and Android SDK 35
(`gradle -p android testDebugUnitTest` and `gradle -p android assembleDebug`).
