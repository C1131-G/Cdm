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

`request_count()` returns requests seen. Every behavior has a test in `tests/behaviors.rs`.
