# FAQ

## Why did a server return HTTP 429?

The server is limiting requests from your public IP address, which may be shared by other people on the same network. Lower Cdm's connection count, pause briefly, and retry. A proxy or VPN may also share a limited exit address. Do not attempt to evade a service's rate limits.

## Does Cdm support DRM?

No. Cdm supports some unprotected HLS and DASH streams and identity AES-128 HLS encryption. It does not support DRM systems, license acquisition, or circumventing access controls. If a protected stream is unavailable, use the provider's supported app or download option.

## Can Cdm resume every download?

No. The server must support range requests and the URL must remain valid. A server may change its file, remove range support, or expire a signed link. Cdm checks saved state and asks to restart when a changed entity tag makes resuming unsafe.

## What browser data does the extension access?

Media discovery starts after you open the extension. Optional host permission is requested before capturing request headers. Cookie, referrer, and selected request headers are kept briefly for the chosen item; the desktop app asks you to confirm before starting. Do not enable host access unless you need it.

## Does torrent mode hide my IP address?

No. Peers and trackers can see the public address used for peer discovery and transfers. Binding to a VPN interface can help enforce a route, but it does not replace checking your VPN's routing and leak protections. Read the [privacy notice](torrent-network-privacy.md).

## Why is a native helper needed for some media?

yt-dlp, Deno, and FFmpeg provide metadata extraction and media processing that the Rust core does not implement for every site or format. Helpers are optional and verified before use. Only helper executables in the configured helper folder are placed on their child-process `PATH`.

## Where are logs and settings?

Settings and task data are stored under the current Windows user profile. Before sharing diagnostic output, remove URLs with tokens, cookies, authorization headers, or personal file paths.
