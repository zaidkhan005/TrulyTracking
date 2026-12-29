# FocusLedger Implementation Plan

The work is ordered so every later layer stands on tested core logic. Each
milestone ends with its own build and test gate before the next starts.

## Milestone 1 — Core foundation, SQLite, reconciler, 4-CSV engine

- Monorepo skeleton and shared canonical schemas in `shared/schemas/`.
- Rust library + CLI in `desktop/src-tauri/`.
- SQLite in WAL mode with forward-only numbered migrations (`PRAGMA user_version`).
  Tables: `raw_intervals`, `phone_glances`, `site_rules`, `course_shelf`,
  `daily_summaries`, `amnesty_log`, `paired_devices`, `app_settings`.
- Deterministic interval-union reconciler: 4 AM logical day, timezone and phone
  clock alignment, atomic slicing, strict priority, hourly soft-whitelist caps,
  Amnesty, pre-aggregated summaries.
- RFC 4180 4-CSV codec: BOM, CRLF, ISO-8601 UTC, reversible formula-injection
  escaping, strict header/row validation before any SQLite write.
- Smart Merge (dedup, newest `updated_utc`, interval-union coalescing,
  re-reconciliation) and Full Replace with automatic SQLite rollback snapshot.
- Tests for 4 AM/midnight/timezone boundaries, priority overlaps, clock offsets,
  soft-whitelist overflow, offline gaps, amnesty cooldown, forged YouTube rules,
  CSV fidelity, idempotence, order independence, and snapshot integrity.

## Milestone 2 — Desktop daemon, OS readers, permission gatekeeper, recovery onboarding

- Returning-user onboarding wizard (three screens, privacy banner, Auto-Scan,
  manual picker) running before the permission gate.
- Explain-first, non-dismissible permission gate with an emergency CSV backup
  link, live grant polling, and a watchdog on wake/unlock.
- Platform-native readers: macOS Accessibility (`AXUIElement`) with AppleScript
  tab-close helper; Windows UI Automation address-bar `ValuePattern` with
  title fallback and keyboard-focus suppression; Linux X11 fallback for
  development.
- Idle, lock, sleep, wake, and lid-close hooks; silent login start
  (`LaunchAgent` with `KeepAlive` on macOS, Startup Task on Windows).
- Tauri v2 shell (tray-first), React 19 + TypeScript + Tailwind v4 frontend.

## Milestone 3 — Rulebook, overlay pills, Clean Player

- 20-second dwell filter, JIT classification pill, zero-click study auto-start,
  distraction speed bump, 90-minute anti-burnout toast.
- Borderless, non-focus-stealing overlay windows.
- YouTube permanent quarantine and rescue pill in every browser/profile.
- Axum server on `127.0.0.1:4321`: oEmbed metadata, course shelf persistence,
  `/study` Clean Player, `/ws/player` auto-pause WebSocket, backup and sync API.
- Local `yt-dlp` fallback when embedding is disabled (Error 150/153), position
  persistence every 5 s, no search/sidebar/comments/Shorts.

## Milestone 4 — Idle-gated camera presence engine

- Input-first gate (camera and model fully off while input < 45 s).
- Busy-camera check, one in-RAM frame per 30 s, ONNX torso/head-shoulders
  detector plus consecutive-frame micro-motion check; frames never hit disk.
- 90-second bio-grace, automatic away-break logging/resume, Desk Paper Mode
  with OS keep-awake, Clean Player pause/resume wiring.

## Milestone 5 — Calm Telemetry dashboard

- Four views with Apache ECharts and the fixed four-color semantic palette:
  Nightly Briefing (vital ribbon, zoomable dual-track Truth Tape, Focus
  Waterfall, 5-second wrap-up tray), Behavioral Forensics (7x24 heatmap,
  pickup decay, leakage Sankey, burnout radar), Subjects/Rules/Course Shelf
  (rolling target, treemap cross-filter, soft-cap audit, resume buttons), and
  Sensor Health + deterministic SQL Coach Insights.
- Optional Daytime Lock curtain with `Peek Anyway`, dark-first design with
  light mode and tabular numerals.

## Milestone 6 — Android companion, peer sync, Google Drive backups

- Kotlin + Jetpack Compose + Room/SQLite app with `hasFragileUserData="true"`.
- Returning-user onboarding with SAF folder scan and privacy pledge;
  non-dismissible permission gate with OEM autostart deep links.
- Boot receiver, event-driven foreground sentinel, 15-second grace/live
  deduction overlay strip, glance logging, `UsageStatsManager.queryEvents()`
  WorkManager backfill.
- QR pairing, mDNS/Tailscale transport, HMAC requests, 3-layer pre-enabled
  backup (uninstall-proof folder, peer mirror, `drive.file` Google Drive),
  symmetrical export/import sheets.

## Milestone 7 — CI, fingerprint gates, zero-uninstall updaters

- Permanent Tauri updater keypair and permanent self-signed macOS certificate;
  permanent Android JKS keystore. All stored only as GitHub Secrets.
- `release-desktop.yml` and `release-android.yml` with certificate fingerprint
  gates that fail before publishing.
- Focus-aware desktop updater (pre-update backup, `.sig` verify, in-place
  swap, relaunch, migrations) and Android `PackageInstaller` one-tap in-place
  update.
- `docs/SIGNING_AND_SETUP.md` with exact one-time commands and secret names.

## Current status and unverified gaps

Milestones 1–7 are implemented in this tree. What has been verified here
(Linux sandbox, no macOS/Windows runtime):

- `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, and
  `cargo test` (111 tests) pass for the default headless build.
- mDNS LAN discovery: the server advertises `_focusledger._tcp.local.` and a
  same-host browse resolves it (verified on this Linux host); pairing QR codes
  reuse one stable desktop id and the real listen port.
- The dashboard was opened in a browser against the live server with seeded
  CSV data: all four views rendered, Export wrote the 4-CSV bundle to
  `Documents/FocusLedger Backups/YYYY-MM-DD/`, the Drive card showed
  "Not configured" without a client id, and phone-width overflow was fixed.
- `cargo check` and `cargo clippy --all-targets -- -D warnings` with
  `--features desktop-shell` pass on Linux using a stub pkg-config sysroot, so
  `shell.rs` is type-checked against Tauri 2.13.1 but has not been launched.
- The Tauri shell check on real macOS and Windows runners is wired into
  `ci.yml`; the release workflows (`release-desktop.yml`, `release-android.yml`)
  and the merge scripts were only checked locally with dummy fragments.
- Android `testDebugUnitTest` and `assembleDebug` pass with JDK 17 and Android
  SDK 35.
- The local Axum server, React UI, updater verification, and Drive client are
  tested (Drive against an in-process mock, not live Google Drive).

Not yet verified or completed:

- Interactive run of the Tauri shell (tray, overlays, daemon loop, updater
  install) on macOS and Windows; macOS/Windows-only code (Accessibility/UI
  Automation readers, Windows deferred swap script, macOS bundle re-sign) has
  not been compiled for those targets here.
- Camera presence: the `camera` feature (nokhwa capture, ONNX YOLOv8-style
torso/person detector via ort, micro-motion fallback, shell daemon wiring,
which logs `away_break` intervals with source `live_camera` and pauses or
resumes the Clean Player) compiles with `desktop-shell,camera` on Linux and its
unit tests pass (122 with the feature). It has not been run with a real camera
or a real ONNX model file in this sandbox. CI now runs
`cargo check --features "desktop-shell,camera"` on macOS and Windows, but that
check has not run on GitHub yet. Release builds stay on `desktop-shell` only
until it is green.
- Live Google Drive OAuth/upload/restore with a real client id.
- `release-desktop.yml` needs the secrets listed in
  [SIGNING_AND_SETUP.md](SIGNING_AND_SETUP.md); no tagged release has run yet.

## Verification gates

| Milestone | Gate |
| --- | --- |
| 1 | `cargo fmt --check`, `cargo clippy -- -D warnings`, `cargo test`, CLI smoke |
| 2 | frontend typecheck/build, Rust checks, platform `cargo check` where available |
| 3 | Rust server/WebSocket tests, Clean Player build, frontend build |
| 4 | camera gating/vision unit tests, Rust checks |
| 5 | dashboard typecheck/build and component logic tests |
| 6 | `./gradlew testDebugUnitTest` and `assembleDebug` if Android SDK is available |
| 7 | workflow syntax checks, updater tests, docs review; `cargo check --features desktop-shell` in CI on macOS and Windows |
