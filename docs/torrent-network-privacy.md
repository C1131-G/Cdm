# Torrent network and privacy notice

Torrent peers receive your public IP address and can identify the info hash of the content you
share. Trackers receive the info hash and the address used for peer discovery. DHT and peer
exchange (PEX) can disclose the same torrent and peer information to other participants. These
protocols are required for public swarms; disable DHT for private torrents when the tracker rules
require it. Local service discovery can also reveal peers on the local network.

The application uses TCP and uTP listeners. UPnP port mapping is off by default. NAT-PMP mapping
is available when the user supplies a gateway address; mappings are renewed every 30 minutes and
expire at the router after one hour. Disabling port mapping does not hide the public IP used for
outbound tracker and peer connections.

When a network interface is selected, the torrent session binds tracker, TCP, uTP and DHT traffic
to that interface. If the interface cannot be opened, session startup fails instead of falling
back to another interface. This supports a VPN kill switch, but the user should still verify that
the selected interface is the VPN adapter and that the VPN provider does not route around it.

The local stream server binds only to `127.0.0.1`, checks the exact `Host` and port, and gives each
file an unguessable URL token that expires within 15 minutes. It sends no CORS permission and sets
`Referrer-Policy: no-referrer` and `Cache-Control: no-store` so a player does not leak or retain
the stream URL.

Files in torrent metadata are treated as untrusted. Symlinks, path traversal, absolute paths,
Windows device names, alternate data streams, control characters and trailing dots or spaces are
rejected. Pure v2-only torrents are rejected with a clear error; v1 and hybrid torrents use their
v1 info hash. Downloads are sequential because that is librqbit's supported
mode. Users should only download and seed content they have permission to share. DRM circumvention
is not supported.
