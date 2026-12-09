# Contributing

Thanks for helping with Cdm. Keep changes focused and include a regression test for behavior changes. Before opening a pull request, check the repository's security and privacy constraints in [SECURITY.md](../SECURITY.md), [the torrent notice](torrent-network-privacy.md), and [the threat model](threat-model.md).

## Toolchain

- Windows 11 or a recent Windows development environment
- Rust toolchain pinned by `rust-toolchain.toml` (Rust 1.100.0)
- Visual Studio C++ Build Tools with the MSVC linker for native desktop builds
- Bun for the browser extension

The repository uses workspace `cargo fmt`, Clippy, tests, `cargo-deny`, and `cargo-audit` checks in CI. Run the same commands listed in the [README](../README.md#build). Extension checks are in `extension/README.md`.

## Change guidelines

- Preserve the workspace's `unsafe_code = "forbid"` lint and run formatting before committing.
- Never log URLs, cookies, authorization values, or native messaging payload secrets.
- Keep browser handoff user-confirmed. Do not add localhost/LAN listeners for extension communication.
- Add test-server coverage for network failure, retry, range, or resume behavior.
- Keep updater signing private keys, code-signing certificates, and release credentials out of source control and build logs.
- Do not upload installers or application binaries from CI. This project currently keeps release output private; a separate authorized distribution decision is required before public distribution.

## Checks

```powershell
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo deny check
cargo audit
Push-Location extension
bun install --frozen-lockfile
bun run check
bun test
Pop-Location
```

The 50 GB release workload is intentionally opt-in. See [release and signing](release-process.md) before running it; it needs at least 60 GB of free disk space.
