# Browser integration

M6 connects the browser extension to the Windows desktop app through browser native messaging. It does not open a localhost or LAN port. Each request opens the desktop app's Add screen and waits for the user to review and confirm it.

## Native host setup

Build the `host_native` binary for Windows and keep it at a stable path. In PowerShell, register it for the current Windows user:

```powershell
cargo build --release -p host_native
.\scripts\native-messaging\Install-NativeHost.ps1 -HostExePath .\target\release\host_native.exe
```

To unregister it, run `scripts/native-messaging/Uninstall-NativeHost.ps1`. The installer writes Chrome and Edge manifests with the Chromium extension origin allow-list and a Firefox manifest with its add-on ID allow-list. Registration is under `HKCU`; it does not require administrator privileges.

The current unpacked Chromium extension ID is pinned by the public manifest key. Store-distributed builds must update the origin in both the extension key and native host installer to the final store ID. Firefox uses `cdm@c1131-g.github.io` and its separate `allowed_extensions` manifest field.

## Protocol

The native host reads and writes one JSON message per invocation. Frames use a four-byte unsigned little-endian byte length followed by UTF-8 JSON, capped at 64 KiB. Version 1 accepts only the `add` action and HTTP(S) media URLs without embedded credentials. Unknown JSON fields, disallowed callers, malformed URLs, header injection, oversized fields, and unsupported headers are rejected.

On Windows, the host forwards the validated request over the per-user named pipe `\\.\pipe\cdm-download-manager-v1`. The desktop application validates it again and opens a review form. Cookie and other request headers are held only for that pending add and passed as in-memory request secrets; they are not part of persisted task metadata or event payloads.

## Browser permissions and privacy

The extension uses Manifest V3 and native messaging. Media discovery runs only after a user action on the active tab. The content script's floating control is isolated in a closed shadow root; it sends a typed request to the extension service worker. Page scripts do not receive native host responses. Every request remains subject to desktop confirmation.

Header capture requires browser host access because cookies and referrers are sensitive. It is enabled only after the user grants the browser's host permission prompt. Captured values should remain in extension session storage only as long as needed for the selected media request and must never be logged.
