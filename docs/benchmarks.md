# Benchmarks

Run: `cargo run --release -p core_http --example bench`. The engine downloads 200 MB from the
test server, which models a line two ways: a shared bandwidth budget for the whole server and a
cap on each connection (how many real CDNs behave). "Single connection" is one plain stream, the
way a browser downloads.

| line | per-connection cap | strategy | MB/s | % of line | connections |
|---|---|---|---|---|---|
| 20 MB/s | 2 MB/s | single connection | 2.0 | 10% | 1 |
| 20 MB/s | 2 MB/s | engine (8, adaptive) | 19.4 | 97% | 13 |
| 50 MB/s | 4 MB/s | single connection | 4.0 | 8% | 1 |
| 50 MB/s | 4 MB/s | engine (8, adaptive) | 44.3 | 89% | 15 |
| 10 MB/s | 10 MB/s | single connection | 6.2 | 62% | 1 |
| 10 MB/s | 10 MB/s | engine (8, adaptive) | 9.7 | 97% | 10 |

Measured on the development machine (Windows, loopback, release build).

## Reading the numbers

- When servers cap each connection, one stream gets a tenth of the line and the engine gets
  roughly 88 to 97% of it, depending on the run. The spread comes from the controller having to
  decide, over noisy 50 ms samples, whether the 9th or 10th connection still adds throughput.
  CI enforces 90% in a release build on a line the default 8 connections can fill
  (`engine_saturates_a_throttled_line`, 20 MB/s line, 3 MB/s per connection). Growing past the
  starting count is tested for speed-up, not for the last 10% (`grows_when_each_connection_is_throttled`).
- The 50 MB/s case sits just under 90%. At that rate the test server, the client and the
  controller's 50 ms measurements all share one machine, so the last few percent are noise and
  ramp-up. Real lines will differ.
- When the line is the only limit, extra connections must not hurt: the engine stops growing
  (`stops_adding_connections_on_a_shared_line`).

## Not measured

- aria2 is not installed on the development machine or the CI image, so there is no head to head
  yet. The harness compares against a single connection only. Add aria2 to the table when it can
  be installed in CI.
- Loopback has no real latency or loss. Numbers against a real CDN should be added at M1 review.
