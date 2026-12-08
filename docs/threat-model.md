# Threat model

Scope: the Windows desktop app and browser extension first; Android notes where it differs. Status: M0 draft, to be re-read at each milestone gate. Mitigations come from PLAN.md section 7.

## Assets

| Asset | Why it matters |
|---|---|
| User's files and download folder | Overwrite, path escape or planted executables harm the machine |
| Cookies, auth headers, proxy credentials | Grant access to the user's accounts |
| Tokenized and signed URLs | Act as short-lived credentials |
| Helper binaries (yt-dlp, ffmpeg, Deno) | Run with the user's rights |
| Update channel and installer | A compromise reaches every install |
| Download history and settings | Privacy |
| User's IP address | Exposed to torrent peers |

## Trust boundaries

```
 Web page / site  --(untrusted)-->  Browser extension  --native messaging-->  host-native
                                                                                  |
 Remote servers / peers (untrusted)  <--  core engine  -->  helpers (yt-dlp, ffmpeg, Deno)
                                              |
                                     stream server (127.0.0.1)  <-- external player / other local processes
                                              |
                                     update channel (network) --> installer / updater
```

## Threats and mitigations

| # | Boundary | Threat | Mitigation | Issue |
|---|---|---|---|---|
| T1 | Browser to native host | Another extension or page sends commands to the host | Native messaging only (no open port); host checks extension ID allow-list; message schema validation; fuzzing | #33, #34 |
| T2 | Browser to native host | Malformed or oversized messages crash or exploit the host | Length limits, strict parser, fuzz targets in CI | #33 |
| T3 | Remote server to filesystem | Server-supplied filename escapes folder or uses reserved name (`CON`, `..\`) | Filename sanitation, Windows reserved names, long-path handling, collision policy | #15 |
| T4 | Remote server to disk | Disk fill or sparse-file abuse | Disk-space check, pause on disk full, preallocation limits | #15, #9 |
| T5 | Remote server to user | Downloaded file is executed unknowingly | Mark-of-the-Web on finished files; no auto-run | #35, #15 |
| T6 | Engine to helpers | Command injection via URL or title passed to yt-dlp/ffmpeg | Arguments always passed as arrays, never a shell string; URL scheme allow-list | #32, #31 |
| T7 | Helper supply chain | Tampered yt-dlp/ffmpeg/Deno download | Pinned hashes or signatures from official sources, verify before first run and after update | #30 |
| T8 | Stream server | Other local processes or web pages read partial files or torrents | Bind `127.0.0.1`, random per-session token, Host header check, no CORS | #23 |
| T9 | Logs and storage | Cookies and token URLs leak via logs, crash reports or history | Secrets never logged; redaction layer; no telemetry by default | #14, #17 |
| T10 | Clipboard | Clipboard monitoring reads secrets | Opt-in only | #24, #27 |
| T11 | Update channel | Malicious or downgraded update | Signed installers, signed update manifest, downgrade refused | #36 |
| T12 | Installer and host registration | Leftover registry entries or host manifest point to wrong binary | MSI with clean uninstall, per-user registration, path-quoted manifests | #35 |
| T13 | Torrent peers | IP exposure, malicious metadata, path traversal in torrent file names | Privacy notice, interface binding for VPN, reuse filename sanitation on torrent paths, bencode fuzzing | #22, #20, #15 |
| T14 | Media parsers | Hostile HLS/DASH manifests or playlists | Parser fuzzing, size and count limits, scheme allow-list for segment URLs | #31 |
| T15 | SSRF through extension requests | A page makes the app fetch internal addresses | User confirms added downloads; extension requests carry origin; warn on private IP targets | #25, #33 |
| T16 | Content rights and DRM | Misuse for protected content | DRM refused with clear message, no circumvention; user notice | #32, #38 |
| T17 | Android intents | Malicious app sends crafted share or VIEW intents | Treat intent data as untrusted, same validation as the desktop add flow | #41 |

## Out of scope

Compromised OS or user account, malicious hardware, and anything requiring DRM circumvention.

## Review

Re-run this table at the M4, M6 and M7 gates. Every new boundary adds a row and an issue link.
