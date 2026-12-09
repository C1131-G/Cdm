# Release and signing process

CI builds and tests source changes. The MSI smoke test installs and uninstalls a clean package on a fresh GitHub-hosted Windows runner. It does not create a GitHub Release or upload application files. Keep produced installers private until the project has a separate distribution decision.

## MSI

Build the application and native host, then package them locally:

```powershell
cargo build --release --target x86_64-pc-windows-msvc -p app_desktop -p host_native
cargo run --release -p release_tools -- msi `
  --app target/x86_64-pc-windows-msvc/release/app_desktop.exe `
  --host target/x86_64-pc-windows-msvc/release/host_native.exe `
  --out target/release/Cdm.msi
.\scripts\release\Test-MsiInstall.ps1 -MsiPath .\target\release\Cdm.msi
```

The MSI registers Chrome, Edge, and Firefox native messaging manifests in HKLM and removes those registrations on uninstall. The Windows Server 2022 CI job performs this install/uninstall smoke check. A separate Windows 11 VM acceptance run is still required before a public stable release.

## Update manifest

The release tool signs a deterministic Ed25519 payload containing the channel, SemVer version, HTTPS package URL, and SHA-256. Verification rejects signature changes, wrong channels, non-increasing versions, stable prereleases, invalid URLs, and package hash mismatches. The trusted public-key file accepts one Base64 key per line so an app build can trust old and new keys during a planned rotation.

Create an offline key pair on a trusted release workstation:

```powershell
cargo run --release -p release_tools -- keygen C:\secure\cdm-update-private.pk8 C:\secure\cdm-update-public.b64
```

Keep the private PKCS#8 key offline or in a narrowly scoped CI secret store. Never commit or print it. Publish only the public key in a future application build. Sign a package and verify it before distribution:

```powershell
cargo run --release -p release_tools -- sign-update update.json C:\secure\cdm-update-private.pk8 1.2.0 stable https://updates.example.invalid/Cdm.msi .\Cdm.msi
cargo run --release -p release_tools -- verify-update update.json C:\secure\cdm-update-public.b64 stable 1.1.0 .\Cdm.msi
```

The verifier is release tooling today; the desktop app does not poll an update endpoint or apply updates automatically yet. CI rehearses signed metadata verification and MSI N-to-N+1 installation, not a self-updating running app. The repository also has no production signing key, update endpoint, or Authenticode certificate. CI uses generated test keys and an ephemeral test certificate only. Wire the verifier into the desktop app and configure production credentials before distributing updates.

## Rotation and revocation (threat-model T25)

1. Generate the replacement key offline and protect it separately from the old key.
2. Ship an application version that trusts both old and new public keys; use the old key to announce the new key and its activation version.
3. Start signing new manifests with the new key after sufficient clients have migrated. Keep the old key only for the announced overlap window.
4. If a key is compromised, stop signing immediately, revoke its CI secret, and publish a new application trust configuration through the existing trusted channel. A client that trusts only the compromised key cannot be remotely repaired safely; users must install a corrected build from a trusted source.

Key revocation cannot be made effective by changing a server-side manifest alone. Plan key rotation before production deployment.

## Release gate

Run the manually dispatched `release-gate` workflow before a release candidate. It uses Windows Server 2022 and selects the filesystem with the most free space for the 50 GB output; that volume must have at least 60 GB free. It runs the high-concurrency test, disk-full recovery, pause/resume, injected connection drops, and the aria2 comparison. The connection-drop tests approximate an interrupted network; they do not toggle a physical network adapter. Record the workflow URL, runner image, commit, measured throughput, and aria2 version in `docs/benchmarks.md`. A regression below the existing 90% shaped-line threshold fails CI.
