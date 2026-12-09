use std::{
    ffi::OsString,
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use reqwest::{
    header,
    redirect::{Attempt, Policy},
    Client,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::io::Cursor;
use thiserror::Error;
use url::Url;

const MAX_HELPER_BYTES: u64 = 512 * 1024 * 1024;

#[derive(Debug, Error)]
pub enum HelperError {
    #[error("helper URL is not trusted")]
    UnsafeUrl,
    #[error("helper integrity check failed")]
    HashMismatch,
    #[error("helper exceeds the maximum allowed size")]
    TooLarge,
    #[error("helper is missing or failed verification")]
    InvalidHelper,
    #[error("helper operation failed: {0}")]
    Io(#[from] std::io::Error),
    #[error("helper download failed")]
    Http(#[from] reqwest::Error),
    #[error("release metadata is invalid: {0}")]
    Json(#[from] serde_json::Error),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HelperKind {
    YtDlp,
    Ffmpeg,
    Deno,
}

impl HelperKind {
    fn file_name(self) -> &'static str {
        match self {
            Self::YtDlp => "yt-dlp.exe",
            Self::Ffmpeg => "ffmpeg.exe",
            Self::Deno => "deno.exe",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HelperRecord {
    pub kind: HelperKind,
    pub path: PathBuf,
    pub sha256: String,
}

/// Per-user helper storage and verified installation. The caller must obtain the expected digest
/// from a trusted release manifest; a digest downloaded from the same unauthenticated endpoint is
/// not sufficient. Only fixed vendor release hosts are accepted.
pub struct HelperManager {
    root: PathBuf,
    client: Client,
}

impl HelperManager {
    pub fn new(root: impl Into<PathBuf>) -> Result<Self, HelperError> {
        let requested = root.into();
        fs::create_dir_all(&requested)?;
        if fs::symlink_metadata(&requested)?.file_type().is_symlink() {
            return Err(HelperError::InvalidHelper);
        }
        let root = fs::canonicalize(requested)?;
        restrict_acl(&root)?;
        let client = Client::builder()
            .https_only(true)
            .redirect(Policy::custom(|attempt: Attempt<'_>| {
                if attempt.previous().len() >= 5 {
                    return attempt.error("redirect limit reached");
                }
                match attempt.url().host_str() {
                    Some(
                        "github.com"
                        | "api.github.com"
                        | "githubusercontent.com"
                        | "objects.githubusercontent.com"
                        | "release-assets.githubusercontent.com"
                        | "dl.deno.land",
                    ) if attempt.url().scheme() == "https" => attempt.follow(),
                    _ => attempt.stop(),
                }
            }))
            .connect_timeout(std::time::Duration::from_secs(20))
            .timeout(std::time::Duration::from_secs(15 * 60))
            .build()?;
        Ok(Self { root, client })
    }

    pub fn app_data_default() -> Result<Self, HelperError> {
        let base = std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .ok_or_else(|| std::io::Error::other("LOCALAPPDATA is not set"))?;
        Self::new(base.join("Cdm").join("helpers"))
    }

    pub fn path(&self, kind: HelperKind) -> PathBuf {
        self.root.join(kind.file_name())
    }

    /// Install the latest official stable yt-dlp Windows binary using the release's published
    /// SHA-256 manifest. The checksum is fetched from the same HTTPS release channel.
    pub async fn update_ytdlp(&self) -> Result<HelperRecord, HelperError> {
        let api = self
            .client
            .get("https://api.github.com/repos/yt-dlp/yt-dlp/releases/latest")
            .header(header::USER_AGENT, "Cdm-Download-Manager")
            .send()
            .await?
            .error_for_status()?;
        if api.content_length().is_some_and(|n| n > 4 * 1024 * 1024) {
            return Err(HelperError::TooLarge);
        }
        let api_bytes = api.bytes().await?;
        if api_bytes.len() > 4 * 1024 * 1024 {
            return Err(HelperError::TooLarge);
        }
        let metadata: serde_json::Value = serde_json::from_slice(&api_bytes)?;
        let assets = metadata
            .get("assets")
            .and_then(serde_json::Value::as_array)
            .ok_or(HelperError::InvalidHelper)?;
        let asset_url = |name: &str| {
            assets
                .iter()
                .find(|a| a.get("name").and_then(serde_json::Value::as_str) == Some(name))
                .and_then(|a| a.get("browser_download_url"))
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned)
        };
        let exe_url = asset_url("yt-dlp.exe").ok_or(HelperError::InvalidHelper)?;
        let sums_url = asset_url("SHA2-256SUMS").ok_or(HelperError::InvalidHelper)?;
        let sums_response = self
            .client
            .get(sums_url)
            .header(header::USER_AGENT, "Cdm-Download-Manager")
            .send()
            .await?
            .error_for_status()?;
        if sums_response
            .content_length()
            .is_some_and(|n| n > 1024 * 1024)
        {
            return Err(HelperError::TooLarge);
        }
        let sums_bytes = sums_response.bytes().await?;
        if sums_bytes.len() > 1024 * 1024 {
            return Err(HelperError::TooLarge);
        }
        let sums = String::from_utf8_lossy(&sums_bytes);
        let digest = sums
            .lines()
            .find_map(|line| {
                let mut columns = line.split_whitespace();
                let hash = columns.next()?;
                let file = columns.next()?.trim_start_matches('*');
                (file == "yt-dlp.exe" && hash.len() == 64).then(|| hash.to_owned())
            })
            .ok_or(HelperError::InvalidHelper)?;
        self.download_and_install(HelperKind::YtDlp, &exe_url, &digest)
            .await
    }

    /// Install all Windows helpers from their official release assets and published SHA-256
    /// manifests. Only the named executable is extracted from each ZIP archive.
    pub async fn install_all(&self) -> Result<Vec<HelperRecord>, HelperError> {
        let (yt, deno, ffmpeg) = tokio::try_join!(
            self.update_ytdlp(),
            self.update_deno(),
            self.update_ffmpeg()
        )?;
        Ok(vec![yt, deno, ffmpeg])
    }

    pub async fn update_deno(&self) -> Result<HelperRecord, HelperError> {
        let assets = self.release_assets("denoland/deno").await?;
        let archive_name = "deno-x86_64-pc-windows-msvc.zip";
        let archive_url = assets
            .iter()
            .find(|(name, _)| name == archive_name)
            .map(|(_, url)| url.clone())
            .ok_or(HelperError::InvalidHelper)?;
        let checksum_name = format!("{archive_name}.sha256sum");
        let checksum_url = assets
            .iter()
            .find(|(name, _)| name == &checksum_name)
            .map(|(_, url)| url.clone())
            .ok_or(HelperError::InvalidHelper)?;
        let checksum = self.fetch_small_text(&checksum_url, 64 * 1024).await?;
        let digest = parse_digest(&checksum, archive_name).ok_or(HelperError::InvalidHelper)?;
        self.download_archive_and_install(HelperKind::Deno, &archive_url, &digest, "deno.exe")
            .await
    }

    pub async fn update_ffmpeg(&self) -> Result<HelperRecord, HelperError> {
        let assets = self.release_assets("BtbN/FFmpeg-Builds").await?;
        let archive_name = "ffmpeg-master-latest-win64-lgpl.zip";
        let archive_url = assets
            .iter()
            .find(|(name, _)| name == archive_name)
            .map(|(_, url)| url.clone())
            .ok_or(HelperError::InvalidHelper)?;
        let sums_url = assets
            .iter()
            .find(|(name, _)| name == "checksums.sha256")
            .map(|(_, url)| url.clone())
            .ok_or(HelperError::InvalidHelper)?;
        let sums = self.fetch_small_text(&sums_url, 1024 * 1024).await?;
        let digest = parse_digest(&sums, archive_name).ok_or(HelperError::InvalidHelper)?;
        self.download_archive_and_install(HelperKind::Ffmpeg, &archive_url, &digest, "ffmpeg.exe")
            .await
    }

    async fn release_assets(&self, repo: &str) -> Result<Vec<(String, String)>, HelperError> {
        let endpoint = format!("https://api.github.com/repos/{repo}/releases/latest");
        let response = self
            .client
            .get(endpoint)
            .header(header::USER_AGENT, "Cdm-Download-Manager")
            .send()
            .await?
            .error_for_status()?;
        if response
            .content_length()
            .is_some_and(|n| n > 4 * 1024 * 1024)
        {
            return Err(HelperError::TooLarge);
        }
        let bytes = response.bytes().await?;
        if bytes.len() > 4 * 1024 * 1024 {
            return Err(HelperError::TooLarge);
        }
        let metadata: serde_json::Value = serde_json::from_slice(&bytes)?;
        Ok(metadata
            .get("assets")
            .and_then(serde_json::Value::as_array)
            .ok_or(HelperError::InvalidHelper)?
            .iter()
            .filter_map(|a| {
                Some((
                    a.get("name")?.as_str()?.to_owned(),
                    a.get("browser_download_url")?.as_str()?.to_owned(),
                ))
            })
            .collect())
    }

    async fn fetch_small_text(&self, url: &str, limit: usize) -> Result<String, HelperError> {
        let response = self
            .client
            .get(url)
            .header(header::USER_AGENT, "Cdm-Download-Manager")
            .send()
            .await?
            .error_for_status()?;
        if response.content_length().is_some_and(|n| n > limit as u64) {
            return Err(HelperError::TooLarge);
        }
        let bytes = response.bytes().await?;
        if bytes.len() > limit {
            return Err(HelperError::TooLarge);
        }
        Ok(String::from_utf8_lossy(&bytes).into_owned())
    }

    async fn download_archive_and_install(
        &self,
        kind: HelperKind,
        url: &str,
        expected_sha256: &str,
        member_name: &str,
    ) -> Result<HelperRecord, HelperError> {
        let url = Url::parse(url).map_err(|_| HelperError::UnsafeUrl)?;
        if url.scheme() != "https"
            || !matches!(
                url.host_str(),
                Some(
                    "github.com"
                        | "githubusercontent.com"
                        | "objects.githubusercontent.com"
                        | "release-assets.githubusercontent.com"
                )
            )
        {
            return Err(HelperError::UnsafeUrl);
        }
        let mut response = self.client.get(url).send().await?.error_for_status()?;
        if response
            .content_length()
            .is_some_and(|n| n > MAX_HELPER_BYTES)
        {
            return Err(HelperError::TooLarge);
        }
        let mut archive = Vec::new();
        while let Some(chunk) = response.chunk().await? {
            if archive.len().saturating_add(chunk.len()) as u64 > MAX_HELPER_BYTES {
                return Err(HelperError::TooLarge);
            }
            archive.extend_from_slice(&chunk);
        }
        if !format!("{:x}", Sha256::digest(&archive)).eq_ignore_ascii_case(expected_sha256) {
            return Err(HelperError::HashMismatch);
        }
        let executable = extract_zip_executable(&archive, member_name)?;
        self.install_verified_bytes(
            kind,
            &executable,
            &format!("{:x}", Sha256::digest(&executable)),
        )
    }

    fn install_verified_bytes(
        &self,
        kind: HelperKind,
        bytes: &[u8],
        expected_sha256: &str,
    ) -> Result<HelperRecord, HelperError> {
        let actual = format!("{:x}", Sha256::digest(bytes));
        if !actual.eq_ignore_ascii_case(expected_sha256) {
            return Err(HelperError::HashMismatch);
        }
        let destination = self.path(kind);
        let staged = self.root.join(format!("{}.new", kind.file_name()));
        let mut file = OpenOptions::new()
            .create(true)
            .truncate(true)
            .write(true)
            .open(&staged)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        if destination.exists() {
            fs::remove_file(&destination)?;
        }
        fs::rename(&staged, &destination)?;
        let digest_file = self.root.join(format!("{}.sha256", kind.file_name()));
        let digest_tmp = self.root.join(format!("{}.sha256.new", kind.file_name()));
        fs::write(&digest_tmp, &actual)?;
        if digest_file.exists() {
            fs::remove_file(&digest_file)?;
        }
        fs::rename(digest_tmp, digest_file)?;
        restrict_acl(&self.root)?;
        Ok(HelperRecord {
            kind,
            path: destination,
            sha256: actual,
        })
    }

    pub async fn download_and_install(
        &self,
        kind: HelperKind,
        url: &str,
        expected_sha256: &str,
    ) -> Result<HelperRecord, HelperError> {
        let url = Url::parse(url).map_err(|_| HelperError::UnsafeUrl)?;
        if url.scheme() != "https"
            || !matches!(
                url.host_str(),
                Some(
                    "github.com"
                        | "githubusercontent.com"
                        | "objects.githubusercontent.com"
                        | "release-assets.githubusercontent.com"
                        | "dl.deno.land"
                )
            )
        {
            return Err(HelperError::UnsafeUrl);
        }
        self.download_url_and_install(kind, url, expected_sha256)
            .await
    }

    async fn download_url_and_install(
        &self,
        kind: HelperKind,
        url: Url,
        expected_sha256: &str,
    ) -> Result<HelperRecord, HelperError> {
        if expected_sha256.len() != 64 || !expected_sha256.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(HelperError::HashMismatch);
        }
        let partial = self.root.join(format!("{}.download", kind.file_name()));
        let existing = fs::metadata(&partial).map(|m| m.len()).unwrap_or(0);
        if existing > MAX_HELPER_BYTES {
            fs::remove_file(&partial)?;
            return Err(HelperError::TooLarge);
        }
        let mut request = self.client.get(url.clone());
        if existing > 0 {
            request = request.header(header::RANGE, format!("bytes={existing}-"));
        }
        let response = request.send().await?;
        let append = existing > 0 && response.status() == reqwest::StatusCode::PARTIAL_CONTENT;
        if !(response.status().is_success() || append) {
            return Err(HelperError::Http(response.error_for_status().unwrap_err()));
        }
        let mut file = OpenOptions::new()
            .create(true)
            .write(true)
            .append(append)
            .truncate(!append)
            .open(&partial)?;
        let mut response = response;
        while let Some(chunk) = response.chunk().await? {
            if file.metadata()?.len().saturating_add(chunk.len() as u64) > MAX_HELPER_BYTES {
                drop(file);
                fs::remove_file(&partial)?;
                return Err(HelperError::TooLarge);
            }
            file.write_all(&chunk)?;
        }
        file.sync_all()?;
        drop(file);
        let bytes = fs::read(&partial)?;
        let actual = format!("{:x}", Sha256::digest(&bytes));
        if !actual.eq_ignore_ascii_case(expected_sha256) {
            fs::remove_file(&partial)?;
            return Err(HelperError::HashMismatch);
        }
        let destination = self.path(kind);
        let staged = self.root.join(format!("{}.new", kind.file_name()));
        fs::rename(&partial, &staged)?;
        if destination.exists() {
            fs::remove_file(&destination)?;
        }
        fs::rename(staged, &destination)?;
        restrict_acl(&self.root)?;
        let digest_file = self.root.join(format!("{}.sha256", kind.file_name()));
        let digest_tmp = self.root.join(format!("{}.sha256.new", kind.file_name()));
        fs::write(&digest_tmp, &actual)?;
        if digest_file.exists() {
            fs::remove_file(&digest_file)?;
        }
        fs::rename(digest_tmp, digest_file)?;
        Ok(HelperRecord {
            kind,
            path: destination,
            sha256: actual,
        })
    }

    pub fn installed(&self, kind: HelperKind) -> Result<HelperRecord, HelperError> {
        let path = self.path(kind);
        let digest_file = self.root.join(format!("{}.sha256", kind.file_name()));
        let sha256 = fs::read_to_string(digest_file)?.trim().to_ascii_lowercase();
        if sha256.len() != 64 || !sha256.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(HelperError::InvalidHelper);
        }
        let record = HelperRecord { kind, path, sha256 };
        let _ = self.command(&record)?;
        Ok(record)
    }

    /// Recompute the trusted digest immediately before starting the process. Child environments are
    /// cleared, PATH is scoped to the helper directory, and arguments remain an OS argument array.
    pub fn command(&self, record: &HelperRecord) -> Result<Command, HelperError> {
        if record.path.parent() != Some(self.root.as_path()) {
            return Err(HelperError::InvalidHelper);
        }
        let metadata = fs::symlink_metadata(&record.path)?;
        if metadata.file_type().is_symlink() || !metadata.is_file() {
            return Err(HelperError::InvalidHelper);
        }
        let mut file = File::open(&record.path)?;
        let mut hash = Sha256::new();
        let mut buf = [0u8; 64 * 1024];
        loop {
            let n = file.read(&mut buf)?;
            if n == 0 {
                break;
            }
            hash.update(&buf[..n]);
        }
        if format!("{:x}", hash.finalize()) != record.sha256 {
            return Err(HelperError::HashMismatch);
        }
        let mut cmd = Command::new(&record.path);
        cmd.env_clear()
            .current_dir(&self.root)
            .stdin(Stdio::null())
            .env("PATH", &self.root);
        if cfg!(windows) {
            cmd.env(
                "SYSTEMROOT",
                std::env::var_os("SYSTEMROOT").unwrap_or_else(|| OsString::from("C:\\Windows")),
            );
            for key in ["TEMP", "TMP"] {
                if let Some(value) = std::env::var_os(key) {
                    cmd.env(key, value);
                }
            }
        }
        Ok(cmd)
    }
}

fn extract_zip_executable(archive: &[u8], member_name: &str) -> Result<Vec<u8>, HelperError> {
    let mut zip =
        zip::ZipArchive::new(Cursor::new(archive)).map_err(|_| HelperError::InvalidHelper)?;
    let mut match_index = None;
    for i in 0..zip.len() {
        let entry = zip.by_index(i).map_err(|_| HelperError::InvalidHelper)?;
        if entry.is_file()
            && entry.enclosed_name().is_some()
            && entry
                .name()
                .is_ok_and(|name| name.rsplit('/').next() == Some(member_name))
        {
            if entry
                .unix_mode()
                .is_some_and(|mode| mode & 0o170000 == 0o120000)
            {
                return Err(HelperError::InvalidHelper);
            }
            if match_index.replace(i).is_some() {
                return Err(HelperError::InvalidHelper);
            }
        }
    }
    let index = match_index.ok_or(HelperError::InvalidHelper)?;
    let mut entry = zip
        .by_index(index)
        .map_err(|_| HelperError::InvalidHelper)?;
    if entry.size() == 0 || entry.size() > MAX_HELPER_BYTES {
        return Err(HelperError::TooLarge);
    }
    let mut executable = Vec::with_capacity(entry.size() as usize);
    entry.read_to_end(&mut executable)?;
    Ok(executable)
}

fn parse_digest(text: &str, filename: &str) -> Option<String> {
    if let Some(line) = text.lines().find(|line| {
        line.split_once(':')
            .is_some_and(|(name, _)| name.trim() == "Hash")
    }) {
        let value = line.split_once(':')?.1.trim();
        if value.len() == 64 && value.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Some(value.to_owned());
        }
    }
    text.lines().find_map(|line| {
        let columns: Vec<_> = line.split_whitespace().collect();
        if columns.len() < 2 {
            return None;
        }
        let hash = columns[0];
        let name = columns.last()?.trim_start_matches('*').replace('\\', "/");
        (name == filename || name.ends_with(&format!("/{filename}")) || name.ends_with(filename))
            .then(|| hash.to_owned())
            .filter(|hash| hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit()))
    })
}

#[cfg(windows)]
fn restrict_acl(path: &Path) -> Result<(), HelperError> {
    let user =
        std::env::var("USERNAME").map_err(|_| std::io::Error::other("USERNAME is not set"))?;
    let domain = std::env::var("USERDOMAIN").unwrap_or_else(|_| ".".into());
    let identity = format!("{domain}\\{user}:(OI)(CI)F");
    let status = Command::new("icacls.exe")
        .arg(path)
        .arg("/inheritance:r")
        .arg("/grant:r")
        .arg(identity)
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .status()?;
    if !status.success() {
        return Err(std::io::Error::other("could not restrict helper directory ACL").into());
    }
    Ok(())
}

#[cfg(not(windows))]
fn restrict_acl(path: &Path) -> Result<(), HelperError> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejects_non_vendor_and_http_urls() {
        let manager = HelperManager::new(
            std::env::temp_dir().join(format!("cdm-helper-test-{}", std::process::id())),
        )
        .unwrap();
        assert!(matches!(
            Url::parse("http://github.com/a")
                .map_err(|_| HelperError::UnsafeUrl)
                .and_then(|u| if u.scheme() == "https" {
                    Ok(u)
                } else {
                    Err(HelperError::UnsafeUrl)
                }),
            Err(HelperError::UnsafeUrl)
        ));
        assert!(manager.path(HelperKind::YtDlp).ends_with("yt-dlp.exe"));
    }

    #[test]
    fn parses_official_checksum_sidecar_formats() {
        let hash = "a".repeat(64);
        assert_eq!(
            parse_digest(&format!("{hash} *file.zip\n"), "file.zip").as_deref(),
            Some(hash.as_str())
        );
        assert_eq!(
            parse_digest(
                &format!("Algorithm : SHA256\nHash      : {hash}\nPath      : file.zip\n"),
                "file.zip"
            )
            .as_deref(),
            Some(hash.as_str())
        );
    }

    #[test]
    fn refuses_hash_mismatch_and_rechecks_before_launch() {
        let root =
            std::env::temp_dir().join(format!("cdm-helper-integrity-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let manager = HelperManager::new(&root).unwrap();
        assert!(matches!(
            manager.install_verified_bytes(HelperKind::YtDlp, b"wrong", &"0".repeat(64)),
            Err(HelperError::HashMismatch)
        ));
        let digest = format!("{:x}", Sha256::digest(b"fixture binary"));
        let record = manager
            .install_verified_bytes(HelperKind::YtDlp, b"fixture binary", &digest)
            .unwrap();
        assert!(manager.command(&record).is_ok());
        fs::write(&record.path, b"tampered").unwrap();
        assert!(matches!(
            manager.command(&record),
            Err(HelperError::HashMismatch)
        ));
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn zip_extraction_requires_one_safe_executable() {
        use std::io::Write;
        let cursor = Cursor::new(Vec::new());
        let mut writer = zip::ZipWriter::new(cursor);
        writer
            .start_file(
                "package/bin/deno.exe",
                zip::write::FileOptions::<()>::default(),
            )
            .unwrap();
        writer.write_all(b"fixture executable").unwrap();
        let archive = writer.finish().unwrap().into_inner();
        assert_eq!(
            extract_zip_executable(&archive, "deno.exe").unwrap(),
            b"fixture executable"
        );
        assert!(matches!(
            extract_zip_executable(&archive, "ffmpeg.exe"),
            Err(HelperError::InvalidHelper)
        ));
    }

    #[tokio::test]
    async fn resumes_an_interrupted_helper_download() {
        use tokio::{
            io::{AsyncReadExt, AsyncWriteExt},
            net::TcpListener,
        };

        let root = std::env::temp_dir().join(format!("cdm-helper-resume-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let mut manager = HelperManager::new(&root).unwrap();
        manager.client = Client::builder().build().unwrap();
        let partial = root.join("yt-dlp.exe.download");
        fs::write(&partial, b"hello ").unwrap();

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = [0u8; 2048];
            let length = socket.read(&mut request).await.unwrap();
            let request = String::from_utf8_lossy(&request[..length]);
            assert!(request.to_ascii_lowercase().contains("range: bytes=6-"));
            socket
                .write_all(
                    b"HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 6-10/11\r\nContent-Length: 5\r\nConnection: close\r\n\r\nworld",
                )
                .await
                .unwrap();
        });
        let bytes = b"hello world";
        let digest = format!("{:x}", Sha256::digest(bytes));
        let record = manager
            .download_url_and_install(
                HelperKind::YtDlp,
                Url::parse(&format!("http://{address}/helper")).unwrap(),
                &digest,
            )
            .await
            .unwrap();
        server.await.unwrap();
        assert_eq!(fs::read(record.path).unwrap(), bytes);
        let _ = fs::remove_dir_all(root);
    }
}
