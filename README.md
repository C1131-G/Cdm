# Cdm

Native, fast, open source download manager: segmented HTTP downloads, web video, torrents, browser integration. Rust core, Windows desktop first, Android after. See [PLAN.md](PLAN.md).

## Build

Requirements: Windows, the pinned Rust toolchain (installed automatically by `rustup` from `rust-toolchain.toml`) and the Visual Studio C++ Build Tools (MSVC).

```
cargo build --workspace
cargo test --workspace
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo install cargo-deny cargo-audit
cargo deny check
cargo audit
```

Rust CI (`.github/workflows/ci.yml`) runs the same commands on Windows. Android CI (`.github/workflows/android.yml`) runs Kotlin format checks, Android Lint, and debug builds; see [apps/android/README.md](apps/android/README.md).

## Layout

| Path | Purpose |
|---|---|
| `crates/core-*` | Shared Rust core (types, store, http, torrent, media, stream, api) |
| `crates/app-desktop` | Desktop app (GPUI). `gpuikit` is pinned exactly in the workspace manifest |
| `crates/host-native` | Native messaging host for the browser extension |
| `crates/testserver` | Deterministic HTTP test server for engine tests ([README](crates/testserver/README.md)) |
| `design/wireframes.html` | Desktop and Android wireframes (open in a browser) |
| `docs/` | User guide, FAQ, contributor guide, release process, threat model, privacy notice, spikes, ADRs |

## Browser integration

The Manifest V3 extension hands supported media links to the desktop app through native messaging. Every request opens a review form; the browser page cannot start a download without confirmation. See the [user guide](docs/user-guide.md), [browser setup](docs/browser-integration.md), and [extension build instructions](extension/README.md).

## Video and media helpers

The first-run setup can install the Windows x64 yt-dlp, Deno, and LGPL FFmpeg helpers under the current user's app-data folder. Cdm reads the vendor release checksum files before installation, extracts only the expected executable from ZIP files, limits child-process `PATH` to the helper folder, and verifies each executable again before launch. yt-dlp runs with user configuration, plugins, and remote components disabled; URLs are passed after `--` as separate process arguments.

The Rust media core parses finite HLS playlists and static DASH `SegmentTemplate`/`SegmentTimeline` manifests, downloads segments concurrently in manifest order, supports identity AES-128 HLS keys, and refuses protected encryption. yt-dlp metadata includes formats, playlist entries, and subtitle languages; the Add screen offers format, playlist-item, and subtitle choices. DRM is unsupported.

Release checksum manifests are fetched over HTTPS from the official GitHub release channels. They are integrity checks delivered by the same release service, not independently pinned signing keys.

- [yt-dlp releases](https://github.com/yt-dlp/yt-dlp/releases)
- [Deno releases](https://github.com/denoland/deno/releases)
- [FFmpeg LGPL builds](https://github.com/BtbN/FFmpeg-Builds/releases)

## Help and project policies

- [User guide](docs/user-guide.md)
- [FAQ](docs/faq.md)
- [Contributing](docs/contributing.md)
- [Release and signing process](docs/release-process.md)
- [Performance benchmarks](docs/benchmarks.md)

Security: see [SECURITY.md](SECURITY.md) and the [torrent network privacy notice](docs/torrent-network-privacy.md). License: MIT, see [docs/adr/0001-license.md](docs/adr/0001-license.md).
