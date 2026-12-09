# User guide

Cdm is a Windows desktop download manager. It handles direct HTTP(S) downloads, browser handoff, torrents, and supported web media. Build the application from source using the [README build instructions](../README.md#build); this repository does not distribute installers or application binaries.

## Direct downloads

Open **Add**, paste an HTTP or HTTPS URL, review the destination and any detected size or resume support, then confirm. Cdm writes into the configured download folder. Completed downloads appear in the task list, where you can pause, resume, open, or remove them. If a server does not support byte ranges, Cdm uses one stream and cannot resume a partial transfer from that server.

The **Settings** screen controls the download folder, connection count, global speed limit, and proxy. A server or network may impose a lower practical connection limit than the configured value. Start with the default connection count and reduce it when a server returns frequent rate limits.

## Browser extension

The extension is built from `extension/` and loaded unpacked; see [Browser integration](browser-integration.md) and [the extension README](../extension/README.md). Open the extension on a page to inspect supported media, then choose an item. Cdm opens a review form and waits for confirmation before starting a download.

Header capture is off by default. Grant optional site access only when the media server needs cookies or a referrer. Captured headers are short-lived and are not saved in task history. The extension and native host communicate through browser native messaging; the host does not open a network listener.

## Torrents

Add a magnet link or `.torrent` file and choose the destination and files offered by the torrent. Torrent peers and trackers can see your public IP address and the torrent info hash. Read the [torrent network and privacy notice](torrent-network-privacy.md) before using public swarms. Use torrents only when you have permission to download and share the content.

## Web media

The media flow can list formats, playlist entries, and subtitles when metadata is available. Cdm supports finite HLS playlists, static DASH templates/timelines, and identity AES-128 HLS keys. Some extraction and format choices use the optional yt-dlp, Deno, and FFmpeg helpers installed under the current user's application data. The setup flow verifies vendor checksum manifests before using helper executables.

DRM-protected media is not supported. Cdm does not decrypt DRM or bypass access controls. See the [FAQ](faq.md) for details.

## Playback and streaming

The local stream feature binds to loopback and uses an unguessable, short-lived URL for the selected file. Treat the URL as temporary access to that file and do not share it. It is intended for a local player on the same device.

## Troubleshooting

- **A server returns 429:** lower the connection count and retry after the server's wait period. Cdm applies retry/backoff behavior, but the server decides its own per-IP limit.
- **A download restarts instead of resuming:** check whether the server supports byte ranges and whether the URL is still valid. Some signed URLs expire; request a fresh URL before resuming.
- **A media request needs cookies:** enable header capture only for the site that requires it, approve the browser permission, and retry through the extension. Do not paste session cookies into issue reports.
- **A torrent does not start:** confirm the torrent metadata is valid and check firewall/VPN routing. A private torrent may require DHT to stay disabled; follow its tracker rules.
- **A helper fails verification:** do not bypass the check. Review the helper setup error and wait for a corrected official release checksum.

For security reports, follow [SECURITY.md](../SECURITY.md). For bugs, include steps to reproduce and logs with URLs, cookies, and tokens removed.
