use std::path::Path;
use std::{fs::File, io::Read};

use base64::{engine::general_purpose::STANDARD, Engine as _};
use ring::{
    rand::SystemRandom,
    signature::{Ed25519KeyPair, KeyPair, UnparsedPublicKey, ED25519},
};
use semver::Version;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use url::Url;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateManifest {
    pub version: String,
    pub channel: String,
    pub url: String,
    pub sha256: String,
    pub signature: String,
}

impl UpdateManifest {
    fn signed_bytes(&self) -> Vec<u8> {
        format!(
            "cdm-update-v1\n{}\n{}\n{}\n{}",
            self.channel, self.version, self.url, self.sha256
        )
        .into_bytes()
    }
}

pub fn generate_keypair(
    private_path: &Path,
    public_path: &Path,
) -> Result<(), Box<dyn std::error::Error>> {
    let rng = SystemRandom::new();
    let pkcs8 = Ed25519KeyPair::generate_pkcs8(&rng)
        .map_err(|_| std::io::Error::other("could not generate Ed25519 key"))?;
    let pair = Ed25519KeyPair::from_pkcs8(pkcs8.as_ref())
        .map_err(|_| std::io::Error::other("generated Ed25519 key is invalid"))?;
    std::fs::write(private_path, pkcs8.as_ref())?;
    std::fs::write(public_path, STANDARD.encode(pair.public_key().as_ref()))?;
    println!("Generated an Ed25519 keypair. Keep the private PKCS#8 file offline; the public key is safe to distribute.");
    Ok(())
}

pub fn sign_manifest(
    manifest_path: &Path,
    private_path: &Path,
    version: &str,
    channel: &str,
    artifact_url: &str,
    artifact_path: &Path,
) -> Result<(), Box<dyn std::error::Error>> {
    let sha256 = sha256_file(artifact_path)?;
    validate_fields(version, channel, artifact_url, &sha256)?;
    let key_bytes = std::fs::read(private_path)?;
    let key = Ed25519KeyPair::from_pkcs8(&key_bytes)
        .map_err(|_| std::io::Error::other("private key is not valid Ed25519 PKCS#8"))?;
    let mut manifest = UpdateManifest {
        version: version.to_owned(),
        channel: channel.to_owned(),
        url: artifact_url.to_owned(),
        sha256,
        signature: String::new(),
    };
    manifest.signature = STANDARD.encode(key.sign(&manifest.signed_bytes()).as_ref());
    std::fs::write(manifest_path, serde_json::to_vec_pretty(&manifest)?)?;
    Ok(())
}

pub fn verify_manifest(
    manifest_path: &Path,
    public_path: &Path,
    selected_channel: &str,
    current_version: &str,
) -> Result<UpdateManifest, Box<dyn std::error::Error>> {
    let manifest: UpdateManifest = serde_json::from_slice(&std::fs::read(manifest_path)?)?;
    validate_fields(
        &manifest.version,
        &manifest.channel,
        &manifest.url,
        &manifest.sha256,
    )?;
    if selected_channel != "stable" && selected_channel != "beta" {
        return Err("selected channel must be stable or beta".into());
    }
    if manifest.channel != selected_channel {
        return Err(format!(
            "manifest channel {} does not match selected channel {selected_channel}",
            manifest.channel
        )
        .into());
    }
    let next = Version::parse(&manifest.version)?;
    let current = Version::parse(current_version)?;
    if next <= current {
        return Err(format!(
            "refusing non-increasing update version {} <= {}",
            next, current
        )
        .into());
    }
    if selected_channel == "stable" && !next.pre.is_empty() {
        return Err("stable channel cannot install a prerelease version".into());
    }
    let trusted_keys = std::fs::read_to_string(public_path)?
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| STANDARD.decode(line.trim()))
        .collect::<Result<Vec<_>, _>>()?;
    let signature = STANDARD.decode(&manifest.signature)?;
    if trusted_keys.is_empty()
        || !trusted_keys.iter().any(|public| {
            UnparsedPublicKey::new(&ED25519, public)
                .verify(&manifest.signed_bytes(), &signature)
                .is_ok()
        })
    {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "update signature verification failed for every trusted key",
        )
        .into());
    }
    Ok(manifest)
}

pub fn verify_artifact(
    manifest: &UpdateManifest,
    artifact: &Path,
) -> Result<(), Box<dyn std::error::Error>> {
    let digest = sha256_file(artifact)?;
    if digest != manifest.sha256 {
        return Err("update artifact SHA-256 does not match the signed manifest".into());
    }
    Ok(())
}

fn sha256_file(path: &Path) -> Result<String, std::io::Error> {
    let mut file = File::open(path)?;
    let mut hash = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hash.update(&buffer[..read]);
    }
    Ok(hex::encode(hash.finalize()))
}

fn validate_fields(
    version: &str,
    channel: &str,
    artifact_url: &str,
    sha256: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    let parsed = Version::parse(version)?;
    if channel != "stable" && channel != "beta" {
        return Err("channel must be stable or beta".into());
    }
    if channel == "stable" && !parsed.pre.is_empty() {
        return Err("stable version cannot be a prerelease".into());
    }
    let url = Url::parse(artifact_url)?;
    if url.scheme() != "https"
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err("update artifact URL must be HTTPS without embedded credentials".into());
    }
    if sha256.len() != 64 || !sha256.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err("sha256 must be 64 hexadecimal characters".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> (
        tempfile::TempDir,
        Ed25519KeyPair,
        UpdateManifest,
        std::path::PathBuf,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let pkcs8 = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new()).unwrap();
        let key = Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).unwrap();
        let artifact = dir.path().join("app.msi");
        std::fs::write(&artifact, b"test package").unwrap();
        let mut manifest = UpdateManifest {
            version: "1.1.0".into(),
            channel: "stable".into(),
            url: "https://updates.example.test/app.msi".into(),
            sha256: hex::encode(Sha256::digest(b"test package")),
            signature: String::new(),
        };
        manifest.signature = STANDARD.encode(key.sign(&manifest.signed_bytes()).as_ref());
        std::fs::write(
            dir.path().join("public.key"),
            STANDARD.encode(key.public_key().as_ref()),
        )
        .unwrap();
        (dir, key, manifest, artifact)
    }

    #[test]
    fn rejects_tampering_and_downgrades() {
        let (dir, key, mut manifest, _artifact) = fixture();
        let public = dir.path().join("public.key");
        let path = dir.path().join("manifest.json");
        std::fs::write(&path, serde_json::to_vec(&manifest).unwrap()).unwrap();
        assert!(verify_manifest(&path, &public, "stable", "1.0.0").is_ok());

        manifest.url.push_str("?tampered=1");
        std::fs::write(&path, serde_json::to_vec(&manifest).unwrap()).unwrap();
        assert!(verify_manifest(&path, &public, "stable", "1.0.0").is_err());

        manifest.url = "https://updates.example.test/app.msi".into();
        manifest.signature = STANDARD.encode(key.sign(&manifest.signed_bytes()).as_ref());
        std::fs::write(&path, serde_json::to_vec(&manifest).unwrap()).unwrap();
        assert!(verify_manifest(&path, &public, "stable", "1.1.0").is_err());
    }

    #[test]
    fn rejects_channel_mismatch_and_bad_artifact_hash() {
        let (dir, _key, manifest, artifact) = fixture();
        let path = dir.path().join("manifest.json");
        let public = dir.path().join("public.key");
        std::fs::write(&path, serde_json::to_vec(&manifest).unwrap()).unwrap();
        assert!(verify_manifest(&path, &public, "beta", "1.0.0").is_err());
        verify_artifact(&manifest, &artifact).unwrap();
        std::fs::write(&artifact, b"modified package").unwrap();
        assert!(verify_artifact(&manifest, &artifact).is_err());
    }

    #[test]
    fn accepts_beta_prereleases_but_stable_rejects_them() {
        let (dir, key, mut manifest, _artifact) = fixture();
        let path = dir.path().join("manifest.json");
        let public = dir.path().join("public.key");
        manifest.channel = "beta".into();
        manifest.version = "1.1.0-beta.1".into();
        manifest.signature = STANDARD.encode(key.sign(&manifest.signed_bytes()).as_ref());
        std::fs::write(&path, serde_json::to_vec(&manifest).unwrap()).unwrap();

        assert!(verify_manifest(&path, &public, "beta", "1.0.0").is_ok());
        assert!(verify_manifest(&path, &public, "stable", "1.0.0").is_err());

        manifest.channel = "stable".into();
        manifest.signature = STANDARD.encode(key.sign(&manifest.signed_bytes()).as_ref());
        std::fs::write(&path, serde_json::to_vec(&manifest).unwrap()).unwrap();
        assert!(verify_manifest(&path, &public, "stable", "1.0.0").is_err());
    }

    #[test]
    fn accepts_overlapping_trust_keys_during_rotation() {
        let (dir, _old_key, manifest, _artifact) = fixture();
        let path = dir.path().join("manifest.json");
        let public = dir.path().join("public.key");
        let replacement = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new()).unwrap();
        let replacement = Ed25519KeyPair::from_pkcs8(replacement.as_ref()).unwrap();
        let current = std::fs::read_to_string(&public).unwrap();
        std::fs::write(
            &public,
            format!(
                "{}\n{}\n",
                STANDARD.encode(replacement.public_key().as_ref()),
                current.trim()
            ),
        )
        .unwrap();
        std::fs::write(&path, serde_json::to_vec(&manifest).unwrap()).unwrap();
        assert!(verify_manifest(&path, &public, "stable", "1.0.0").is_ok());
    }
}
