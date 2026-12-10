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
| yt-dlp-android | MIT; embeds yt-dlp and Python with their upstream notices | Android-only video flavor, linked | MIT remains the project license. Ship the dependency's bundled third-party notices. The pinned library version updates through Cdm Video app releases. |
| ffmpeg-kit-full | LGPL-3.0 | Android-only video flavor, linked shared libraries | Keep the LGPL license, third-party notices, and corresponding source/build instructions available in video distributions. Do not use a `-gpl` artifact. |
| ffmpeg (desktop) | LGPL-2.1+ or GPL-2+ depending on build | Separate executable, downloaded on first use (D14) | Prefer an LGPL build. Document the build source and offer its source link. |
| yt-dlp | Unlicense | Separate executable, downloaded | None. |
| Deno | MIT | Separate executable, downloaded | None. |
| gpui, gpuikit | Apache-2.0 (gpui) / see crate | Linked | Verified by `cargo deny` license allow-list in CI. |

The Android video flavor is an explicit exception to the separate-process helper approach: it links the LGPL FFmpegKit Android shared libraries and embeds the MIT yt-dlp Android runtime. The standard flavor contains neither dependency and is the build intended for any distribution channel that does not allow video-site extraction.

## Consequences

- `LICENSE` stays MIT. `deny.toml` allow-list enforces compatible dependency licenses.
- The installer ships third-party notices.
- Triggers to revisit: bundling a GPL FFmpeg build, linking any GPL library, or a contributor or distribution requirement for copyleft. The LGPL video-flavor dependency is documented above and does not change the MIT license on Cdm's own source.
