# Build and test the Windows installer

The MSI installs Cdm and its native messaging host for all Windows users. Windows Installer owns the three host registration keys, so removing Cdm removes those keys and the installed files.

Build release binaries and the MSI from the repository root:

```powershell
$env:RUSTUP_TOOLCHAIN = '1.100.0-x86_64-pc-windows-msvc'
cargo build --release --target x86_64-pc-windows-msvc -p app_desktop -p host_native
cargo run --release -p release_tools -- msi `
  --app target/x86_64-pc-windows-msvc/release/app_desktop.exe `
  --host target/x86_64-pc-windows-msvc/release/host_native.exe `
  --out target/release/Cdm.msi
```

The MSI is a local build output. The release workflow does not create a GitHub Release or upload the application. Install/uninstall verification runs on a fresh Windows CI runner:

```powershell
.\scripts\release\Test-MsiInstall.ps1 -MsiPath .\target\release\Cdm.msi
```

The installer writes the browser host manifests under `C:\Program Files\Cdm` and registers them in the machine registry. Development installs made with `scripts/native-messaging/Install-NativeHost.ps1` use current-user registry entries; remove those separately with `Uninstall-NativeHost.ps1`.
