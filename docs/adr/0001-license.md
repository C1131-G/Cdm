# ADR 0001: License

- Status: Accepted (M0, 2026-12-08). Revisit only if a trigger below occurs. Required before first public release (issue #6).
- Decision: keep **MIT**.

## Options

| Option | Effect |
|---|---|
| MIT (current) | Maximum reuse. Compatible with every dependency listed below. Anyone may fork closed. |
| MPL-2.0 | File-level copyleft; changes to our files must be shared. More friction for contributors, little extra protection for a solo app. |
| GPLv3 | Strong copyleft. Would be required if we linked GPL code (for example a GPL ffmpeg build). We do not link it. |

## Dependency check

| Component | License | How used | Effect on our license |
|---|---|---|---|
| librqbit | Apache-2.0 | Rust library, linked | Compatible with MIT. Keep its NOTICE and license text in distributions. |
| ffmpeg | LGPL-2.1+ or GPL-2+ depending on build | Separate executable, downloaded on first use (D14) | Not linked, so no effect. Document the build source and offer its source link. Prefer an LGPL build. |
| yt-dlp | Unlicense | Separate executable, downloaded | None. |
| Deno | MIT | Separate executable, downloaded | None. |
| gpui, gpuikit | Apache-2.0 (gpui) / see crate | Linked | Verified by `cargo deny` license allow-list in CI. |

Because helpers run as separate processes that the user downloads, none of their copyleft terms reach the Cdm source.

## Consequences

- `LICENSE` stays MIT. `deny.toml` allow-list enforces compatible dependency licenses.
- The installer ships third-party notices.
- Triggers to revisit: bundling (not downloading) a GPL ffmpeg build, linking any GPL library, or a contributor or distribution requirement for copyleft.
