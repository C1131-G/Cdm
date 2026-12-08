# Security policy

## Reporting a vulnerability

Please do not open a public issue. Use GitHub's private vulnerability reporting on this repository
(Security tab, "Report a vulnerability"). Include affected version, steps to reproduce and impact.
Expect an acknowledgement within 7 days and a fix or mitigation plan within 30 days.

## Supported versions

Pre-release: only the latest commit on `main`. After the first release, the latest stable and beta channels.

## Design stance

- No open network port for browser integration: native messaging with an extension ID allow-list.
- Local stream server binds `127.0.0.1` and requires a random token.
- Helper binaries (yt-dlp, ffmpeg, Deno) are hash- or signature-verified before running and are always invoked with argument arrays, never a shell string.
- Cookies and token URLs are never logged. No telemetry by default; clipboard monitoring is opt-in.
- Installers and update manifests are signed; downgrades are refused.
- DRM-protected content is not supported and no circumvention is attempted.

The full analysis, with each mitigation mapped to an issue, is in [docs/threat-model.md](docs/threat-model.md).
