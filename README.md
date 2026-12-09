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

CI (`.github/workflows/ci.yml`) runs the same commands on Windows for every push and pull request.

## Layout

| Path | Purpose |
|---|---|
| `crates/core-*` | Shared Rust core (types, store, http, torrent, media, stream, api) |
| `crates/app-desktop` | Desktop app (GPUI). `gpuikit` is pinned exactly in the workspace manifest |
| `crates/host-native` | Native messaging host for the browser extension |
| `crates/testserver` | Deterministic HTTP test server for engine tests ([README](crates/testserver/README.md)) |
| `design/wireframes.html` | Desktop and Android wireframes (open in a browser) |

## Browser integration

The desktop setup flow links here until the native messaging host and browser extension ship in M6. The extension is not available to install yet. See [issue #34](https://github.com/C1131-G/Cdm/issues/34) for its implementation status.

## Video and media helpers

The first-run setup can install the Windows x64 yt-dlp, Deno, and LGPL FFmpeg helpers under the current user's app-data folder. Cdm reads the vendor release checksum files before installation, extracts only the expected executable from ZIP files, limits child-process `PATH` to the helper folder, and verifies each executable again before launch. yt-dlp runs with user configuration, plugins, and remote components disabled; URLs are passed after `--` as separate process arguments.

The Rust media core parses finite HLS playlists and static DASH `SegmentTemplate`/`SegmentTimeline` manifests, downloads segments concurrently in manifest order, supports identity AES-128 HLS keys, and refuses protected encryption. yt-dlp metadata includes formats, playlist entries, and subtitle languages; the Add screen offers format, playlist-item, and subtitle choices. DRM is unsupported.

Release checksum manifests are fetched over HTTPS from the official GitHub release channels. They are integrity checks delivered by the same release service, not independently pinned signing keys.

- [yt-dlp releases](https://github.com/yt-dlp/yt-dlp/releases)
- [Deno releases](https://github.com/denoland/deno/releases)
- [FFmpeg LGPL builds](https://github.com/BtbN/FFmpeg-Builds/releases)
| `docs/` | Threat model, torrent network privacy notice, spike, ADRs |

Security: see [SECURITY.md](SECURITY.md) and the [torrent network privacy notice](docs/torrent-network-privacy.md). License: MIT, see [docs/adr/0001-license.md](docs/adr/0001-license.md).
