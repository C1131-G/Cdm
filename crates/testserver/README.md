# testserver

Deterministic HTTP/1.1 server used as a dev-dependency by every engine test. Body byte `i` is
`body_byte(i)` (`i % 251`), so a received range can be verified without storing the file.

```rust
let s = TestServer::start(Config::new(10_000).throttle(40_000).drop_at(4_000)).await;
let url = s.url();
```

| Behavior | Config | Result |
|---|---|---|
| Ranges | default | `206` with `Content-Range`; `416` when unsatisfiable; `Accept-Ranges: bytes` |
| Ignore Range | `.ignore_ranges()` | always `200` full body, no `Accept-Ranges` |
| Throttle | `.throttle(bytes_per_s)` | body paced per response |
| Disconnect | `.drop_at(byte)` | connection closed after `byte` body bytes |
| ETag change | `.etag_change_after(n)` | `"v1"` for first `n` requests, then `"v2"` |
| Expiring URL | `.expire_after(dur)` | `403` once `dur` has passed since start |
| Per-IP cap | `.per_ip_cap(n)` | `429` when the IP has `n` requests in flight |
| Shared line | `.shared_throttle(bytes_per_s)` | one bandwidth budget across all connections |
| Flaky | `.flaky(rate, seed)` | that share of GETs is cut mid-body, reproducibly |
| Fail first | `.fail_first(n, status, retry_after)` | first `n` requests answer `status` (optional `Retry-After`) |
| Fail ranged | `.fail_ranged(n, status, retry_after)` | same, but only for range requests other than the `bytes=0-0` probe |
| Header gate | `.require_header(name, value)` | `401`/`403` unless the header matches |
| Redirect | `.redirect_target(url)` | `/redirect` answers `302` to `url` |
| Disposition | `.content_disposition(v)` | sends `Content-Disposition: v` |
| Unknown size | `.unknown_size()` | no `Content-Length` |
| Block HEAD | `.block_head()` | `HEAD` answers `405` |

`request_count()` returns requests seen, `requests()` their method, path, range and headers, and `peak_connections()` the most that were open at once. Every behavior has a test in `tests/behaviors.rs`.
