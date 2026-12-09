# Benchmarks

Run: `cargo run --release -p core_http --example bench`. Set `CDM_ARIA2` to an `aria2c` binary (or
have it on PATH) to add aria2 rows. The engine downloads 200 MB from the test server, which models a
line two ways: a shared bandwidth budget for the whole server and a cap on each connection (how
many real CDNs behave). "Single connection" is one plain stream, the way a browser downloads.

| line | per-connection cap | strategy | MB/s | % of line | connections |
|---|---|---|---|---|---|
| 20 MB/s | 2 MB/s | single connection | 2.0 | 10% | 1 |
| 20 MB/s | 2 MB/s | engine (8, adaptive) | 19.4 | 97% | 13 |
| 20 MB/s | 2 MB/s | aria2 1.37 (-x8) | 15.7 | 79% | 8 |
| 20 MB/s | 2 MB/s | aria2 1.37 (-x16) | 19.5 | 97% | 16 |
| 50 MB/s | 4 MB/s | single connection | 4.0 | 8% | 1 |
| 50 MB/s | 4 MB/s | engine (8, adaptive) | 43.6 | 87% | 16 |
| 50 MB/s | 4 MB/s | aria2 1.37 (-x8) | 30.8 | 62% | 8 |
| 50 MB/s | 4 MB/s | aria2 1.37 (-x16) | 46.7 | 93% | 16 |
| 10 MB/s | 10 MB/s | single connection | 6.3 | 63% | 1 |
| 10 MB/s | 10 MB/s | engine (8, adaptive) | 9.8 | 98% | 13 |
| 10 MB/s | 10 MB/s | aria2 1.37 (-x8) | 9.9 | 99% | 8 |
| 10 MB/s | 10 MB/s | aria2 1.37 (-x16) | 9.9 | 99% | 16 |

Measured on the development machine (Windows, loopback, release build, aria2 1.37.0 win-64bit).

## Reading the numbers

- When servers cap each connection, one stream gets 8 to 10% of the line. The engine reaches 87 to
  98% of it, starting from 8 connections and growing on its own.
- Against aria2 started with the same 8 connections, the engine is ahead whenever the line needs
  more than 8 (97% vs 79%, 87% vs 62%), because aria2 never grows. aria2 told to use its maximum of
  16 from the start matches or beats it (97% and 93%), since it skips the ramp-up. On the 50 MB/s
  row the engine is 6 points behind that setting: the last connections arrive late and the
  throughput measurement is too noisy to add them sooner.
- CI enforces 90% in a release build for two cases: a line the 8 starting connections can fill
  (`engine_saturates_a_throttled_line`) and one that needs 10, so the engine must grow
  (`engine_grows_past_its_start_to_saturate_a_line`, 120 MB). The second passed 15 of 15 local
  release runs; about 1 run in 25 earlier landed at exactly 90.0%, so a rare CI flake is possible.
- When the line is the only limit, extra connections must not hurt: the engine stops growing
  (`stops_adding_connections_on_a_shared_line`).

## How the controller decides

It adds one connection at a time and compares throughput over a short window. If that looks flat
twice, it backs off one connection and re-measures over a window three times longer before
settling, so a real 10% gain is not lost in noise. It re-probes every few seconds in case the line
changed.

## Not measured

- Loopback has no real latency or loss. Numbers against a real CDN should be added at the M1
  review.
- The benchmark example does not install aria2. The manual Windows release gate installs aria2 and
  records comparison rows in its run summary.

## M7 soak results

- Hosted release gate: [run 48359716521](https://github.com/C1131-G/Cdm/actions/runs/48359716521)
  passed on commit `e4c44db281724087ce751c443f78c6a079aea772`, Windows Server 2022 runner image
  `20261207.389.1`, with aria2 1.37.0. It passed strict shaped-line thresholds, 100 simultaneous
  2 MiB downloads (peak 100 connections), a 50 GB integrity soak, disk-full recovery,
  interrupted-network resume, and injected connection-drop recovery. The 50 GB transfer completed
  in 398 seconds at 119.8 MB/s with 16 connections; the full test, including integrity checks, took
  509.6 seconds. The network interruption was simulated; no physical network adapter was switched.
- Hosted shaped-line benchmark (200 MB per run):

  | line | per-connection cap | strategy | MB/s | % of line | connections |
  |---|---|---|---:|---:|---:|
  | 20 MB/s | 2 MB/s | single connection | 2.0 | 10% | 1 |
  | 20 MB/s | 2 MB/s | engine (8, adaptive) | 18.4 | 92% | 15 |
  | 20 MB/s | 2 MB/s | aria2 1.37 (-x8) | 15.2 | 76% | 8 |
  | 20 MB/s | 2 MB/s | aria2 1.37 (-x16) | 18.2 | 91% | 16 |
  | 50 MB/s | 4 MB/s | single connection | 4.0 | 8% | 1 |
  | 50 MB/s | 4 MB/s | engine (8, adaptive) | 33.8 | 68% | 12 |
  | 50 MB/s | 4 MB/s | aria2 1.37 (-x8) | 27.8 | 56% | 8 |
  | 50 MB/s | 4 MB/s | aria2 1.37 (-x16) | 42.3 | 85% | 16 |
  | 10 MB/s | 10 MB/s | single connection | 6.3 | 63% | 1 |
  | 10 MB/s | 10 MB/s | engine (8, adaptive) | 9.7 | 97% | 13 |
  | 10 MB/s | 10 MB/s | aria2 1.37 (-x8) | 9.7 | 97% | 8 |
  | 10 MB/s | 10 MB/s | aria2 1.37 (-x16) | 9.7 | 97% | 16 |

- The app does not poll an update endpoint. Automatic updates and production update credentials
  remain disabled until a later release decision.
