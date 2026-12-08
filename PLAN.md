# Cdm: Download Manager, the Complete Plan

One document: goals, decisions, architecture, every phase with its GitHub issues, risks and what is still open.
Repo: https://github.com/C1131-G/Cdm  |  Issues: #1 to #45  |  Date: 2026-12-08  |  Status: planning done, build not started.
Replaces `Download-Manager-Plan.md` (v1) and the earlier PLAN.md draft.

---

## 1. What we are building

An IDM-class download manager that is native, fast and open source:

1. Files at the full speed the line and server allow: segmented, multi-connection, resumable.
2. Web video: direct MP4, HLS, DASH, and video sites through yt-dlp.
3. Torrents and magnets in the same app.
4. Browser integration: capture downloads, a "download this video" button.
5. Windows desktop first, Android second (share a link, then download, play, torrent).
6. No webview on desktop. Rust core shared by every UI.

### Hard limits (unchanged)
| Item | Position |
|---|---|
| DRM video (Netflix, Prime, Hotstar...) | Not supported, no circumvention. UI says "This content is protected and cannot be downloaded". |
| Faster than your internet line | Impossible. Goal is to saturate the line. |
| Servers limiting per IP | Splitting will not help. App detects it and stops adding connections. |
| IDM reverse engineering or licensing | Not done. Only IDM's published behavior is used as reference. |
| Content rights | Users download only what they may. Some sites restrict it in their terms. |
| iOS torrents or yt-dlp | Not realistic. iOS deferred (file and direct links only, if ever). |

---

## 2. Decisions (all locked)

| # | Area | Decision |
|---|---|---|
| D1 | Desktop layout | IDM-style: left category tree (All, Active, Queued, Finished, Torrents, Video) plus dense sortable table (name, size, progress, speed, ETA, added). |
| D2 | Desktop style | Follows system light/dark and system accent colour, Fluent-like spacing. Thin in-house component layer over gpuikit so breaking changes stay isolated. |
| D3 | Add flow | Dialog by default (filename, folder, connections, size, resume support, quality picker). Setting "start instantly" for power users. |
| D4 | Detail panel | Collapsible bottom panel with tabs: Segments (per-connection byte-range bar), Speed (live graph), Info, Log. |
| D5 | Tray | Close-to-tray, tray menu, mini progress popup on start, toasts for completion and failure only. Setting "close = quit". |
| D6 | Android navigation | One list with filter chips (All, Active, Done, Torrents, Video), floating "+" button, Settings behind a top-bar icon. No bottom bar. |
| D7 | Android share | Bottom sheet over the current app: quality, folder, Wi-Fi-only toggle, Download, "Open app" link. |
| D8 | Android style | Custom calm iOS-like look (inset grouped lists, one accent, 48 dp targets, undo on destructive actions). Built-in Media3 player with picture-in-picture. |
| D9 | Mockups | HTML wireframes for desktop and Android before UI work (issue #3). |
| D10 | First run | 3 steps: download folder, browser extension link, helpers (yt-dlp, ffmpeg, Deno) now or later. |
| D11 | i18n and accessibility | English only at launch, all strings externalized. Keyboard navigation, focus order, high contrast, screen-reader labels. |
| D12 | Desktop player | Never built in. Hand off to the default player. Local stream server still serves partial files and torrents to external players. (Android keeps Media3.) |
| D13 | License | Open source. Repo is MIT today. Final choice (stay MIT, GPLv3, MPL-2.0) decided before first public release (issue #6). |
| D14 | Helpers | yt-dlp, ffmpeg, Deno downloaded on first use, hash or signature verified, in-app updater. Small installer. |
| D15 | Engine defaults | 8 connections, adaptive up to 32, per-host caps, per-IP limit detection. |
| D16 | Process | Solo. Desktop phases first, Android after a stable desktop release. Every phase split into GitHub issues, each built test-first (TDD). |

### Technology (from v1, still valid)
| Area | Choice |
|---|---|
| Core engine | Rust (`tokio`, `reqwest` or `hyper`) |
| Desktop UI | GPUI + gpuikit (pre-1.0: pin the version) |
| Torrents | librqbit (BitTorrent v2 support unconfirmed: spike #4) |
| Video sites | yt-dlp as helper process (needs Deno for YouTube) |
| Merge and conversion | ffmpeg as helper process |
| Browser extension | TypeScript, Manifest V3 (Chrome, Edge first, Firefox after) |
| Extension to app | Native messaging, no open network port |
| Android UI | Kotlin + Jetpack Compose, Rust core via UniFFI/JNI. GPUI mobile is experimental, revisit in M9 |
| iOS | Deferred |

---

## 3. Architecture

```
 Browser extension (TS)          Android share sheet / app
        |  native messaging              |  JNI / UniFFI
        v                                v
 +-------------------------------------------------------+
 |                 Shared Rust core                      |
 |  queue | scheduler | settings | SQLite store           |
 |  http engine (segment, resume, retry, limits)         |
 |  torrent (librqbit) | media (HLS/DASH)                |
 |  helper runner: yt-dlp, ffmpeg | local stream server  |
 +-------------------------------------------------------+
        ^                                ^
   Desktop UI (GPUI)               Android UI (Compose)
```

Crates: `core-types`, `core-store`, `core-http`, `core-torrent`, `core-media`, `core-stream`, `core-api` (the one stable, versioned command and event interface; events are the only UI update path), `app-desktop`, `bridge-android`, `host-native`, plus a `testserver` dev crate.

---

## 4. How the engine works (IDM-style)

1. **Probe:** HEAD, or ranged GET if HEAD is blocked. Size, `Accept-Ranges`, ETag or Last-Modified, filename, redirects. Detect servers that ignore Range and fall back to one stream. Never request gzip on ranged downloads.
2. **Plan:** if ranges work, start N connections (default 8, adaptive up to 32).
3. **Dynamic split:** each range is a state machine `Pending, Active, Done, Failed(n)`. When a worker frees, split the largest unfinished range in half (minimum 512 KiB). Pure logic, tested without network.
4. **Write path:** preallocate the file, positional writes, no final concatenation, fsync on pause and complete, bounded buffers.
5. **Adaptive connections:** add while throughput grows, stop when it does not, back off on 429 or refusals (per-IP limit detection).
6. **Resume:** save range state about every 5 s and on pause. Validate ETag or Last-Modified first. Crash-safe (kill -9 test).
7. **Retry:** exponential backoff, per-range retry cap, mirror failover, URL-refresh hook for expiring links.
8. **Limits:** token-bucket speed limits, global and per task. Queue, max concurrent, schedule, shutdown-on-finish.
9. **Auth and network:** cookies, headers, referer, basic auth, HTTP, SOCKS5 and system proxy. Secrets never logged.
10. **Safety:** filename sanitation, Windows reserved names, long paths, collision policy (ask, rename, overwrite, skip), disk-space check, pause on disk full, optional SHA-256 or MD5 verify.

## 5. Video pipeline
Browser extension lists media per tab. Direct files go to the HTTP engine. Unencrypted HLS and DASH (and AES-128 with an openly available key): parse, download segments in parallel, merge with ffmpeg. Video sites: yt-dlp extracts formats, quality picker, video plus audio merged. DRM is refused with a clear message. Playlists and subtitles supported. On extraction failure the app updates yt-dlp and retries once.

## 6. Torrents
Magnet, `.torrent` or URL. File selection, sequential mode, priorities, seeding ratio and time limits, shared speed limits. DHT, PEX, uTP, UPnP or NAT-PMP, interface binding (VPN-friendly). Privacy notice shown: peers can see your IP. Play-while-downloading through the local stream server, for external players.

## 7. Security and privacy
Native messaging only (no open port), extension ID allow-list. Stream server on `127.0.0.1` with a random token. Sanitized paths. Helper binaries verified before running, arguments always passed as arrays, never a shell string. Cookies and token URLs never logged. No telemetry by default; clipboard monitoring is opt-in. Windows Mark-of-the-Web on finished files. Signed installers and signed update manifests. Parser and protocol fuzzing. Threat model in `SECURITY.md` (issue #5).

## 8. Quality strategy (TDD)
Every issue: 1) write failing tests and commit, 2) minimal code to pass, 3) refactor green, 4) close only when acceptance passes in CI.
UI issues: view-model unit tests (logic tested without rendering) plus a manual checklist for rendering.
CI on Windows: fmt, clippy (deny warnings), tests, `cargo deny`, `cargo audit`. A shared `testserver` crate simulates ranges, throttling, random disconnects, ETag change, expiring URLs and per-IP caps. Benchmarks against a single connection and aria2 on every release. Soak: 100 concurrent downloads, 50 GB file, disk full, network switch. Browser tests with Playwright. Torrent tests with a local tracker and swarm.

---

## 9. Roadmap with issues

Order is the build order. Each milestone is done when all its issues pass their acceptance list.

### M0 Setup and design (issues #1 to #6)
Goal: a building, tested, documented foundation before any feature.
- #1 Rust workspace, crate skeleton and Windows CI
- #2 Test server crate (range, throttle, disconnect, ETag change, expiring URL)
- #3 HTML wireframes: desktop and Android, all states (D9)
- #4 Spike: librqbit capabilities (v2/hybrid, uTP, DHT, sequential, selection, Android arm64)
- #5 Threat model and `SECURITY.md`
- #6 Decide license (MIT vs GPLv3 vs MPL-2.0)

### M1 HTTP engine (issues #7 to #16)
Goal: CLI `cdm get <url>` that saturates a test line and survives a kill. Depends on #1, #2.
- #7 Probe (size, ranges, ETag, filename, redirects)
- #8 Range planner and dynamic splitter (pure logic, property tests)
- #9 Segmented downloader (workers, preallocation, positional writes)
- #10 Resume and range-state persistence (kill -9 test)
- #11 Retry, backoff, URL refresh hook, mirrors
- #12 Adaptive connection count and per-IP limit detection
- #13 Speed limits, global and per task
- #14 Auth, cookies, headers, referer, proxy
- #15 Filename sanitation, collision policy, disk-space checks
- #16 Checksum verification and benchmark harness

### M2 Persistence and API (issues #17 to #19)
Goal: engine driven only through `core-api`, state in SQLite. Depends on M1.
- #17 SQLite store with migrations (tasks, segments, history, settings, host rules)
- #18 `core-api`: versioned commands and events
- #19 Queue, concurrency limit and scheduler core (fake clock, DST, midnight windows)

### M3 Torrents (issues #20 to #23)
Goal: legal test torrent downloads through `core-api`. Depends on #4, M2.
- #20 `core-torrent` wrapper: magnet, .torrent, URL
- #21 File selection, sequential mode, seeding limits
- #22 DHT, PEX, uTP, UPnP/NAT-PMP, interface binding
- #23 `core-stream`: local range server for external players (token, 127.0.0.1)

### M4 Desktop UI (issues #24 to #29)
Goal: daily-usable app for files and torrents. Depends on #3, M2, M3.
- #24 App shell: window, category tree, table, system theme and accent (D1, D2)
- #25 Add-download dialog and instant-start setting (D3)
- #26 Detail panel: segment bar, speed graph, info, log (D4)
- #27 Torrents view and settings screens
- #28 Tray, notifications, close-to-tray, mini popup (D5)
- #29 First-run setup (3 steps) and accessibility pass (D10, D11)

### M5 Video (issues #30 to #32)
Goal: common unprotected sites work. Depends on M4 (picker UI).
- #30 Helper manager: download, verify hash, update yt-dlp, ffmpeg, Deno (D14)
- #31 HLS and DASH parser and parallel segment download
- #32 yt-dlp integration: extract, quality picker, merge, playlists, subtitles

### M6 Browser integration (issues #33 to #34)
Goal: click a button on a page and a download starts. Depends on M2.
- #33 Native messaging host and protocol (allow-list, fuzzing)
- #34 MV3 extension: capture, media list, floating button, context menu

### M7 Polish and release (issues #35 to #38)
Goal: installable release candidate. Depends on M4 to M6.
- #35 Installer (MSI), host registration, uninstall cleanup
- #36 Signed auto-update and release pipeline
- #37 Soak, performance and benchmark release gate
- #38 Docs: user guide, FAQ (per-IP limits, DRM), CONTRIBUTING

Gate before public release: license decided (#6), threat-model items closed, benchmarks recorded.

### M8 Android (issues #39 to #44)
Goal: share a link from the browser and it downloads. Starts only after a stable desktop release. Depends on M2, M3.
- #39 Bridge: UniFFI/JNI over `core-api`, arm64 build
- #40 Compose app: list, filter chips, FAB, calm theme (D6, D8)
- #41 Share intent bottom sheet, magnet and .torrent VIEW handling (D7)
- #42 Foreground service, WorkManager, Wi-Fi-only, battery-saver
- #43 Storage Access Framework folder and Media3 player (PiP, partial files)
- #44 yt-dlp and ffmpeg packaging with updater, F-Droid and APK distribution (no Play build with video-site support)

### M9 Extras (issue #45)
Phone-to-PC pairing, macOS and Linux ports, GPUI mobile experiment. Split into separate issues when scheduled.

### Dependency summary
`M0 -> M1 -> M2 -> (M3, M6) -> M4 -> M5 -> M7 -> M8 -> M9`. M6 can start once `core-api` exists; M3 can run in parallel with early M4 work.

---

## 10. Distribution
- Desktop: signed MSI, stable and beta update channels, signed update manifest, downgrade refused.
- Android: direct APK and F-Droid. A Google Play build, if ever, excludes yt-dlp video-site support.
- Store policy and legal wording: users responsible for content rights; no DRM bypass.

## 11. Risks
| Risk | Mitigation |
|---|---|
| gpuikit breaking changes | Pin version, thin component layer, fall back to plain GPUI |
| Site changes break extraction | Keep yt-dlp updated, update-and-retry on failure |
| librqbit gaps (v2, Android) | Spike #4 first; document workaround or reduce scope |
| Servers block multi-connection | Adaptive count, per-host settings, per-IP detection |
| Android background limits | Foreground service, battery guidance |
| Play Store policy | APK and F-Droid |
| Helper supply chain | Pinned hashes or signatures, official sources only |
| Legal exposure for users | Clear notices, no DRM bypass |
| Scope creep and solo capacity | Desktop first, release gate, small issues |

## 12. Still open (tracked, not blocking M0 to M2)
1. License: stay MIT, GPLv3 or MPL-2.0 (#6, before first release).
2. Final app name and icon (working name Cdm).
3. Timing of macOS and Linux (M9).
4. Whether any Play Store build exists.

## 13. Next action
Start M0: #1 workspace and CI, then #2 test server, #3 wireframes in parallel with #4 and #5.
