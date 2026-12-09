# Cdm browser extension

The extension uses Manifest V3 and requires the Cdm Windows desktop app. It inspects a tab only after the user opens the extension popup (active-tab grant), then adds a floating action in a closed shadow root. Every request opens the app's review form; the browser page never receives native-host responses.

## Build and load

Requirements: Bun and a current Chrome, Edge, or Firefox.

```powershell
bun install
bun run check
bun test
bun run test:browser
bun run build
```

Load this directory as an unpacked extension in Chrome or Edge. The Chrome manifest has a pinned public key for a stable local extension ID. Firefox uses `manifest.firefox.json` instead of `manifest.json`; copy it to `manifest.json` in a separate Firefox build directory before loading. The Firefox add-on ID is `cdm@c1131-g.github.io`.

Build the native host and register it for the current Windows user using the commands in `docs/browser-integration.md`. Header capture is off by default. Turning it on requests access to websites; grant it only if Cdm needs the page's request headers for a protected media URL. Captures are limited to likely media URLs, kept in session storage for at most two minutes, and removed when a request is sent to the desktop app.

## Current behavior

- Finds audio/video source URLs and media resources already seen by page performance entries.
- Filters by minimum size, allowed extension/type, and excluded page hosts. HLS/DASH manifests remain eligible below the size threshold. Hold Shift while activating the floating button to bypass the media rules.
- Adds page, link, video, and audio context-menu actions.
- Forwards bounded Cookie, Referer, Accept, Accept-Language, Origin, and User-Agent values through native messaging when optional host access is granted.
- Native messages are schema checked in the service worker and again by the host. The desktop app asks for confirmation before starting the download.

The Playwright test uses a local media page and a test messaging shim to verify the closed-shadow control and its isolated extension message. The unit suite exercises rule thresholds, exclusions, supported URL checks, and duplicate removal.
