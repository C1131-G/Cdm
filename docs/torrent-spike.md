# Spike: librqbit capability check (issue #4)

Date: 2026-12-08. Version tested: `librqbit 9.1.0` (Apache-2.0), Windows x86_64 (GNU toolchain), no tracker, no DHT.
Test code: [docs/spike/torrent_swarm.rs](spike/torrent_swarm.rs) (not part of the workspace). It creates a 2-file torrent (6.5 MB, 64 KiB pieces), seeds it from one session and downloads it with a second session over loopback, using `initial_peers`.

## Results

| Feature | Works | Notes | Workaround / follow-up |
|---|---|---|---|
| Build on Windows | Yes | Clean build, about 5.5 min cold. Pulls `aws-lc-sys` (C build) via TLS. | CI needs a C toolchain (present on `windows-latest`). Consider the `rust-tls` feature to avoid it. |
| Create torrent from files | Yes | `create_torrent` + `as_bytes`. | None. |
| Download over TCP | Yes (tested) | 6.5 MB in 0.14 s over loopback, all bytes verified by piece hash. | None. |
| uTP (BEP 29) | Yes (tested) | `ListenerMode::UtpOnly` on both sides: 6.5 MB in 1.4 s. `TcpAndUtp` exists but default is `TcpOnly`. | Set `TcpAndUtp` in `core-torrent` (#22); test mixed peers. |
| File selection | Yes (tested) | `only_files: [0]` downloaded 6.03 MB of 6.5 MB (just `a.bin`). Regex via `only_files_regex`; BEP 53 magnet `so=` supported. | Map UI picker to `only_files` (#21). |
| Sequential mode | Partly | README: sequential is "the default and only option". No rarest-first toggle. | Accept; expose a UI toggle later only if a rarest-first mode lands upstream (#21). |
| Streaming with seeking | Per README (not run) | HTTP stream endpoint prioritises pieces being read. | `core-stream` (#23) can reuse or wrap it; verify in #23. |
| DHT, PEX, LSD, UDP trackers | Per README (not run) | DHT needs internet; disabled in this spike. | Test with a local tracker in #22. |
| UPnP port forwarding | Per README (not run) | `enable_upnp_port_forwarding` in `ListenerOptions`. NAT-PMP not listed. | If NAT-PMP is required, add a separate helper in #22. |
| Interface binding | Option exists (not run) | `SessionOptions::bind_device_name`. | Verify with a VPN adapter in #22. |
| Rate limits | Option exists | `SessionOptions::ratelimits` and per-torrent `ratelimits`. | Wire to shared speed limits (#13, #21). |
| Seeding ratio / time limits | Not provided | No built-in ratio stop found. | Implement in `core-torrent` by polling `uploaded_bytes` from `stats()` (#21). |
| BitTorrent v2 / hybrid (BEP 52) | No (in progress) | Not in the supported BEP list. Upstream has SHA-256 and v2 error-type foundation commits only. | Ship v1 first. Hybrid torrents work through their v1 metadata. Pure v2 torrents out of scope until upstream lands support (#20). |
| Android arm64 build | Not verified | No Android NDK on this machine. No Android-specific dependencies seen, but `aws-lc-sys` needs the NDK clang. | Verify in #39 with `cargo ndk`; fall back to the `rust-tls` + `ring` feature set if `aws-lc` fails. |
| Persistence / fastresume | Per README | `fastresume` option, session persistence. | Our own SQLite store (#17) remains the source of truth; use fastresume as an optimisation. |

## Decision

**GO** for librqbit as the torrent engine for desktop.

- Required behaviors (magnet/.torrent, selection, uTP, sequential, streaming, rate limits) exist and the tested ones work.
- Limitations are bounded and have workarounds: no v2-only torrents, no seeding-ratio stop (we implement it), Android build unproven.

## Follow-up issue adjustments

- #20: note v2-only torrents are rejected with a clear error; hybrid via v1 hash.
- #21: add "implement ratio and time limits in core-torrent"; sequential-only is not a defect.
- #22: add a local-tracker + DHT-off test; verify interface binding on a VPN adapter; NAT-PMP is a gap.
- #23: evaluate reusing librqbit's stream endpoint behind our token and `127.0.0.1` rules.
- #39: Android arm64 build of `core-torrent` is the first task; check TLS feature choice.
