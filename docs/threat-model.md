# Threat model

Scope: the Windows desktop app and browser extension first; Android notes where it differs. Status: M0, revised after independent review, to be re-read at each milestone gate. Mitigations come from PLAN.md section 7.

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
| T5 | Remote server to user | Downloaded file is executed unknowingly | Mark-of-the-Web (`Zone.Identifier` stream) written on completion; no auto-run | #15 (acceptance added to the issue) |
| T6 | Engine to helpers | Command injection via URL or title passed to yt-dlp/ffmpeg | Arguments always passed as arrays, never a shell string; URL scheme allow-list | #30, #31, #32 |
| T7 | Helper supply chain | Tampered yt-dlp/ffmpeg/Deno download | Pinned hashes or signatures from official sources, verify before first run and after update | #30 |
| T8 | Stream server | Other local processes or web pages read partial files or torrents | Bind `127.0.0.1`, random per-session token, Host header check, no CORS | #23 |
| T9 | Logs and storage | Cookies and token URLs leak via logs, crash reports or history | Secrets never logged; redaction layer; no telemetry by default | #14, #17 |
| T10 | Clipboard | Clipboard monitoring reads secrets | Opt-in only | #24, #27 |
| T11 | Update channel | Malicious or downgraded update | Ed25519-signed manifest binds HTTPS URL and SHA-256; channel and increasing SemVer enforced; CI tests tampering and downgrade rejection | #36 |
| T12 | Installer and host registration | Leftover registry entries or host manifest point to wrong binary | MSI with clean uninstall, per-user registration, path-quoted manifests | #35 |
| T13 | Torrent peers | IP exposure, malicious metadata, path traversal in torrent file names | Privacy notice, interface binding for VPN, reuse filename sanitation on torrent paths, bencode fuzzing | #22, #20, #15 |
| T14 | Media parsers | Hostile HLS/DASH manifests or playlists | Parser fuzzing, size and count limits, scheme allow-list for segment URLs | #31 |
| T15 | SSRF through extension requests | A page makes the app fetch internal addresses | User confirms added downloads; extension requests carry origin; warn on private IP targets | #25, #33 |
| T16 | Content rights and DRM | Misuse for protected content | DRM refused with clear message, no circumvention; user notice | #32, #38 |
| T17 | Android intents | Malicious app sends crafted share or VIEW intents | Treat intent data as untrusted, same validation as the desktop add flow | #41 |
| T18 | Engine to helpers | URL or title starting with `-` read as an option (`--exec`, `--config-locations`) | `--` separator, option allow-list, never read user yt-dlp config, URL scheme allow-list | #32 |
| T19 | Helper integrity | Helper swapped after verification (TOCTOU), planted in a user-writable folder, DLL search-order hijack; Deno runs untrusted extractor JS | Install helpers in a per-user folder with restricted ACL, re-verify hash immediately before launch, load DLLs from the helper folder only, run Deno with minimal permissions | #30 |
| T20 | Engine network | HTTPS to HTTP downgrade, redirect to loopback/private host or `file:`, cookie or auth header leaked on cross-origin redirect, bad TLS | Strip credentials on cross-origin redirect, refuse downgrade, scheme allow-list, warn on private targets, default certificate validation | #7, #14 |
| T21 | Store | Token URLs, cookies and headers persisted for resume leak from the database or exports | Persist secrets encrypted with Windows DPAPI, or not at all; redact in history and exports | #17, #14 |
| T22 | Windows paths | Junction/symlink traversal, NTFS alternate streams (`name::$DATA`), trailing dots and spaces, 8.3 names | Canonicalise and verify the final path stays inside the target folder; reject ADS and trailing dot/space | #15 |
| T23 | Stream server | Token leaks via process list or Referer; DNS rebinding | Token per file, Host header must be `127.0.0.1:port`, short expiry, no Referer sent | #23 |
| T24 | Extension | Page spoofs or clicks the injected button, reads extension messages | Minimal MV3 permissions, closed shadow DOM, user confirmation for every add, messages not exposed to the page | #34 |
| T25 | Update channel | Signing key theft | Private key stays offline or in a scoped CI secret; rotate through an app build that trusts both keys during migration; revoke by shipping a trusted app update, since a manifest alone cannot revoke the key | #36 |
| T26 | Android | Exported components, FileProvider and SAF grants, packaged helpers | Minimal exports, scoped URI grants, helper verification as on desktop | #41, #43, #44 |
| T27 | Project supply chain | Malicious or vulnerable dependency | `cargo deny` and `cargo audit` in CI, pinned versions, lockfile committed | #1 |

## Out of scope

Fully compromised OS or administrator account, malicious hardware. A lower-privilege local process is in scope (T19, T23), and anything requiring DRM circumvention.

## Review

Re-run this table at the M4, M6 and M7 gates. Every new boundary adds a row and an issue link.
