use std::path::{Path, PathBuf};

use embala_msi::{build, FileSpec, MsiArch, MsiSpec, RegistryData, RegistryRoot, RegistryValue};

mod update_manifest;

const INSTALL_DIR: &str = r"C:\Program Files\Cdm";
const HOST_NAME: &str = "com.cdm.download_manager";

fn main() {
    if let Err(error) = run() {
        eprintln!("release tool failed: {error}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    match args.next().as_deref() {
        Some("msi") => {
            let mut app = None;
            let mut host = None;
            let mut out = None;
            let mut version = env!("CARGO_PKG_VERSION").to_owned();
            while let Some(flag) = args.next() {
                let value = args
                    .next()
                    .ok_or_else(|| format!("missing value for {flag}"))?;
                match flag.as_str() {
                    "--app" => app = Some(PathBuf::from(value)),
                    "--host" => host = Some(PathBuf::from(value)),
                    "--out" => out = Some(PathBuf::from(value)),
                    "--version" => version = value,
                    _ => return Err(format!("unknown argument {flag}").into()),
                }
            }
            build_msi(
                app.as_deref().ok_or("missing --app")?,
                host.as_deref().ok_or("missing --host")?,
                out.as_deref().ok_or("missing --out")?,
                &version,
            )
        }
        Some("keygen") => {
            let private = PathBuf::from(args.next().ok_or("missing private key output path")?);
            let public = PathBuf::from(args.next().ok_or("missing public key output path")?);
            if args.next().is_some() {
                return Err("usage: release_tools keygen <private-pkcs8> <public-base64>".into());
            }
            update_manifest::generate_keypair(&private, &public)
        }
        Some("sign-update") => {
            let manifest = PathBuf::from(args.next().ok_or("missing manifest output path")?);
            let private = PathBuf::from(args.next().ok_or("missing private key path")?);
            let version = args.next().ok_or("missing version")?;
            let channel = args.next().ok_or("missing channel")?;
            let url = args.next().ok_or("missing artifact HTTPS URL")?;
            let artifact = PathBuf::from(args.next().ok_or("missing artifact path")?);
            if args.next().is_some() {
                return Err("usage: release_tools sign-update <manifest.json> <private-pkcs8> <version> <stable|beta> <https-url> <artifact>".into());
            }
            update_manifest::sign_manifest(&manifest, &private, &version, &channel, &url, &artifact)
        }
        Some("verify-update") => {
            let manifest = PathBuf::from(args.next().ok_or("missing manifest path")?);
            let public = PathBuf::from(args.next().ok_or("missing trusted public key path")?);
            let channel = args.next().ok_or("missing selected channel")?;
            let current = args.next().ok_or("missing current version")?;
            let artifact = args.next().map(PathBuf::from);
            if args.next().is_some() {
                return Err("usage: release_tools verify-update <manifest.json> <public-base64> <stable|beta> <current-version> [artifact]".into());
            }
            let update = update_manifest::verify_manifest(&manifest, &public, &channel, &current)?;
            if let Some(artifact) = artifact {
                update_manifest::verify_artifact(&update, &artifact)?;
            }
            println!("Verified {} {} update", update.channel, update.version);
            Ok(())
        }
        _ => Err("usage: release_tools <msi|keygen|sign-update|verify-update> ...".into()),
    }
}

fn build_msi(
    app: &Path,
    host: &Path,
    out: &Path,
    version: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    require_file(app, "desktop app")?;
    require_file(host, "native messaging host")?;

    let chromium_manifest = native_manifest(
        &format!("chrome-extension://{}/", host_native::CHROMIUM_EXTENSION_ID),
        "allowed_origins",
    )?;
    let firefox_manifest =
        native_manifest(host_native::FIREFOX_EXTENSION_ID, "allowed_extensions")?;
    let staging = out.with_extension("payload");
    std::fs::create_dir_all(&staging)?;
    let app_dest = staging.join("app_desktop.exe");
    let host_dest = staging.join("host_native.exe");
    let chromium_dest = staging.join(format!("{HOST_NAME}.json"));
    let firefox_dest = staging.join(format!("{HOST_NAME}.firefox.json"));
    std::fs::copy(app, &app_dest)?;
    std::fs::copy(host, &host_dest)?;
    std::fs::write(&chromium_dest, chromium_manifest)?;
    std::fs::write(&firefox_dest, firefox_manifest)?;

    let registry = [
        (
            r"Software\Google\Chrome\NativeMessagingHosts",
            format!("[INSTALLDIR]{HOST_NAME}.json"),
        ),
        (
            r"Software\Microsoft\Edge\NativeMessagingHosts",
            format!("[INSTALLDIR]{HOST_NAME}.json"),
        ),
        (
            r"Software\Mozilla\NativeMessagingHosts",
            format!("[INSTALLDIR]{HOST_NAME}.firefox.json"),
        ),
    ]
    .into_iter()
    .map(|(root, manifest)| RegistryValue {
        root: RegistryRoot::Hklm,
        key: format!(r"{root}\{HOST_NAME}"),
        name: None,
        value: RegistryData::String(manifest),
    })
    .collect();
    let spec = MsiSpec {
        name: "Cdm".into(),
        display_name: "Cdm".into(),
        version: version.into(),
        identifier: "com.cdm.downloads".into(),
        publisher: "C1131-G".into(),
        description: "Cdm download manager".into(),
        homepage: Some("https://github.com/C1131-G/Cdm".into()),
        arch: MsiArch::X86_64,
        main_executable: "app_desktop.exe".into(),
        files: vec![
            file(&app_dest, "app_desktop.exe"),
            file(&host_dest, "host_native.exe"),
            file(&chromium_dest, &format!("{HOST_NAME}.json")),
            file(&firefox_dest, &format!("{HOST_NAME}.firefox.json")),
        ],
        service: None,
        add_to_path: false,
        registry,
    };
    build(&spec, out)?;
    let _ = std::fs::remove_dir_all(staging);
    println!("Built private MSI: {}", out.display());
    Ok(())
}

fn require_file(path: &Path, label: &str) -> Result<(), Box<dyn std::error::Error>> {
    if !path.is_file() {
        return Err(format!("{label} does not exist: {}", path.display()).into());
    }
    Ok(())
}

fn file(src: &Path, dest: &str) -> FileSpec {
    FileSpec {
        src: src.to_path_buf(),
        dest: dest.to_owned(),
    }
}

fn native_manifest(caller_id: &str, caller_key: &str) -> Result<Vec<u8>, serde_json::Error> {
    let mut value = serde_json::json!({
        "name": HOST_NAME,
        "description": "Cdm browser-to-desktop download bridge",
        "path": format!(r"{INSTALL_DIR}\host_native.exe"),
        "type": "stdio"
    });
    value[caller_key] = serde_json::json!([caller_id]);
    serde_json::to_vec_pretty(&value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chromium_and_firefox_manifests_have_distinct_allowlist_fields() {
        let chromium = serde_json::from_slice::<serde_json::Value>(
            &native_manifest(
                &format!("chrome-extension://{}/", host_native::CHROMIUM_EXTENSION_ID),
                "allowed_origins",
            )
            .unwrap(),
        )
        .unwrap();
        let firefox = serde_json::from_slice::<serde_json::Value>(
            &native_manifest(host_native::FIREFOX_EXTENSION_ID, "allowed_extensions").unwrap(),
        )
        .unwrap();
        assert_eq!(chromium["path"], r"C:\Program Files\Cdm\host_native.exe");
        assert_eq!(
            chromium["allowed_origins"][0],
            format!("chrome-extension://{}/", host_native::CHROMIUM_EXTENSION_ID)
        );
        assert!(chromium.get("allowed_extensions").is_none());
        assert_eq!(
            firefox["allowed_extensions"][0],
            host_native::FIREFOX_EXTENSION_ID
        );
        assert!(firefox.get("allowed_origins").is_none());
    }
}
