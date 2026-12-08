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
| `docs/` | Threat model, torrent network privacy notice, spike, ADRs |

Security: see [SECURITY.md](SECURITY.md) and the [torrent network privacy notice](docs/torrent-network-privacy.md). License: MIT, see [docs/adr/0001-license.md](docs/adr/0001-license.md).
