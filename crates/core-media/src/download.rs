use std::{
    path::{Path, PathBuf},
    process::Stdio,
    sync::atomic::{AtomicU64, Ordering},
    time::Duration,
};

use aes::Aes128;
use cbc::cipher::{block_padding::Pkcs7, BlockDecryptMut, KeyIvInit};
use reqwest::{header, Client};
use tokio::{fs as async_fs, io::AsyncWriteExt, task::JoinSet};
use url::Url;

use crate::{HelperError, HelperManager, HelperRecord, MediaError};

static NEXT_TEMP: AtomicU64 = AtomicU64::new(1);
type Aes128CbcDec = cbc::Decryptor<Aes128>;

struct TempDirectory(PathBuf, bool);
impl TempDirectory {
    fn keep(&mut self) {
        self.1 = true;
    }
}
impl Drop for TempDirectory {
    fn drop(&mut self) {
        if !self.1 {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum MediaPipelineError {
    #[error(transparent)]
    Media(#[from] MediaError),
    #[error(transparent)]
    Helper(#[from] HelperError),
}

pub struct SegmentDownloadOptions {
    pub parallelism: usize,
    pub maximum_segment_bytes: u64,
    pub maximum_total_bytes: u64,
    pub allow_private_targets: bool,
}
impl Default for SegmentDownloadOptions {
    fn default() -> Self {
        Self {
            parallelism: 8,
            maximum_segment_bytes: 32 * 1024 * 1024,
            maximum_total_bytes: 64 * 1024 * 1024 * 1024,
            allow_private_targets: false,
        }
    }
}

/// Downloads an already parsed finite HLS/DASH segment list concurrently and writes a deterministic
/// concat list. Segment names are generated locally; manifest paths never become filesystem paths.
pub async fn download_segments(
    segments: &[crate::MediaSegment],
    output: &Path,
    client: &Client,
    options: SegmentDownloadOptions,
) -> Result<PathBuf, MediaError> {
    download_segments_inner(segments, output, client, options, None).await
}

async fn download_segments_inner(
    segments: &[crate::MediaSegment],
    output: &Path,
    client: &Client,
    options: SegmentDownloadOptions,
    decrypt: Option<([u8; 16], Option<[u8; 16]>, u64)>,
) -> Result<PathBuf, MediaError> {
    if segments.is_empty() || segments.len() > 100_000 || options.parallelism == 0 {
        return Err(MediaError::Limit);
    }
    if !options.allow_private_targets
        && segments
            .iter()
            .any(|segment| private_host(segment.url.host_str().unwrap_or_default()))
    {
        return Err(MediaError::UnsafeUrl);
    }
    let parent = output
        .parent()
        .ok_or_else(|| MediaError::Invalid("output path needs a parent".into()))?;
    async_fs::create_dir_all(parent)
        .await
        .map_err(|e| MediaError::Invalid(e.to_string()))?;
    let temp = parent.join(format!(
        ".cdm-media-{}",
        NEXT_TEMP.fetch_add(1, Ordering::Relaxed)
    ));
    async_fs::create_dir(&temp)
        .await
        .map_err(|e| MediaError::Invalid(e.to_string()))?;
    let mut temp_guard = TempDirectory(temp.clone(), false);
    let mut results = vec![None; segments.len()];
    let mut total_bytes = 0u64;
    let mut active = JoinSet::new();
    let mut next = 0usize;
    while next < segments.len() || !active.is_empty() {
        while next < segments.len() && active.len() < options.parallelism.min(32) {
            let segment = segments[next].clone();
            let index = next;
            let client = client.clone();
            let path = temp.join(format!("segment-{index:06}.bin"));
            let media_index = segments[..index].iter().filter(|item| !item.init).count() as u64;
            let max = options.maximum_segment_bytes;
            let allow_private = options.allow_private_targets;
            active.spawn(async move {
                if !matches!(segment.url.scheme(), "http" | "https")
                    || segment.url.host_str().is_none()
                    || !segment.url.username().is_empty()
                    || segment.url.password().is_some()
                    || !allow_private && private_host(segment.url.host_str().unwrap_or_default())
                {
                    return Err(MediaError::UnsafeUrl);
                }
                let mut req = client.get(segment.url.clone());
                if let Some((start, end)) = segment.byte_range {
                    req = req.header(
                        header::RANGE,
                        format!("bytes={}-{}", start, end.saturating_sub(1)),
                    );
                }
                let resp = req
                    .send()
                    .await
                    .map_err(|_| MediaError::Invalid("segment request failed".into()))?;
                if segment.url.scheme() == "https" && resp.url().scheme() != "https"
                    || !allow_private && private_host(resp.url().host_str().unwrap_or_default())
                {
                    return Err(MediaError::UnsafeUrl);
                }
                if segment.byte_range.is_some()
                    && resp.status() != reqwest::StatusCode::PARTIAL_CONTENT
                {
                    return Err(MediaError::Invalid(
                        "server ignored the media byte range".into(),
                    ));
                }
                let resp = resp
                    .error_for_status()
                    .map_err(|_| MediaError::Invalid("segment request returned an error".into()))?;
                if resp.content_length().is_some_and(|n| n > max) {
                    return Err(MediaError::Limit);
                }
                let bytes = resp.bytes().await.map_err(|_| {
                    MediaError::Invalid("segment response could not be read".into())
                })?;
                if bytes.len() as u64 > max {
                    return Err(MediaError::Limit);
                }
                let bytes = if let Some((key, explicit_iv, sequence)) =
                    decrypt.filter(|_| !segment.init)
                {
                    let iv = explicit_iv.unwrap_or_else(|| {
                        let mut iv = [0u8; 16];
                        iv[8..]
                            .copy_from_slice(&sequence.saturating_add(media_index).to_be_bytes());
                        iv
                    });
                    decrypt_hls_aes128(&bytes, &key, &iv)?
                } else {
                    bytes.to_vec()
                };
                async_fs::write(&path, &bytes)
                    .await
                    .map_err(|e| MediaError::Invalid(e.to_string()))?;
                Ok::<_, MediaError>((index, path, bytes.len() as u64))
            });
            next += 1;
        }
        if let Some(joined) = active.join_next().await {
            let (index, path, size) = joined.map_err(|e| MediaError::Invalid(e.to_string()))??;
            total_bytes = total_bytes.saturating_add(size);
            if total_bytes > options.maximum_total_bytes {
                return Err(MediaError::Limit);
            }
            results[index] = Some(path);
        }
    }
    let combined = temp.join("media-input.bin");
    let mut output_file = async_fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(&combined)
        .await
        .map_err(|_| MediaError::Invalid("could not create combined media input".into()))?;
    for path in results.into_iter().flatten() {
        let mut segment = async_fs::File::open(path)
            .await
            .map_err(|_| MediaError::Invalid("could not read downloaded segment".into()))?;
        tokio::io::copy(&mut segment, &mut output_file)
            .await
            .map_err(|_| MediaError::Invalid("could not assemble media segments".into()))?;
    }
    output_file
        .flush()
        .await
        .map_err(|_| MediaError::Invalid("could not flush assembled media".into()))?;
    temp_guard.keep();
    Ok(combined)
}

pub async fn download_hls_segments(
    manifest: &crate::HlsManifest,
    output: &Path,
    client: &Client,
    options: SegmentDownloadOptions,
) -> Result<PathBuf, MediaError> {
    let decrypt = if let Some(key) = &manifest.key {
        if !options.allow_private_targets && private_host(key.url.host_str().unwrap_or_default()) {
            return Err(MediaError::UnsafeUrl);
        }
        Some((
            fetch_hls_key_with_policy(&key.url, client, options.allow_private_targets).await?,
            key.iv,
            manifest.media_sequence,
        ))
    } else {
        None
    };
    download_segments_inner(&manifest.segments, output, client, options, decrypt).await
}

pub async fn download_hls_and_merge(
    manifest: &crate::HlsManifest,
    output: &Path,
    client: &Client,
    manager: &HelperManager,
    ffmpeg: &HelperRecord,
    options: SegmentDownloadOptions,
) -> Result<(), MediaPipelineError> {
    let list = download_hls_segments(manifest, output, client, options).await?;
    let merged = merge_with_ffmpeg(manager, ffmpeg, &list, output).await;
    if let Some(parent) = list.parent() {
        let _ = async_fs::remove_dir_all(parent).await;
    }
    merged?;
    Ok(())
}

pub async fn download_dash_and_merge(
    manifest: &crate::DashManifest,
    output: &Path,
    client: &Client,
    manager: &HelperManager,
    ffmpeg: &HelperRecord,
    options: SegmentDownloadOptions,
) -> Result<(), MediaPipelineError> {
    let list = download_segments(&manifest.segments, output, client, options).await?;
    let merged = merge_with_ffmpeg(manager, ffmpeg, &list, output).await;
    if let Some(parent) = list.parent() {
        let _ = async_fs::remove_dir_all(parent).await;
    }
    merged?;
    Ok(())
}

async fn fetch_manifest_text(
    client: &Client,
    url: &Url,
    allow_private: bool,
) -> Result<String, MediaError> {
    if !matches!(url.scheme(), "http" | "https")
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || !allow_private && private_host(url.host_str().unwrap_or_default())
    {
        return Err(MediaError::UnsafeUrl);
    }
    let response = client
        .get(url.clone())
        .send()
        .await
        .map_err(|_| MediaError::Invalid("manifest request failed".into()))?;
    if url.scheme() == "https" && response.url().scheme() != "https" {
        return Err(MediaError::UnsafeUrl);
    }
    if !allow_private && private_host(response.url().host_str().unwrap_or_default()) {
        return Err(MediaError::UnsafeUrl);
    }
    let response = response
        .error_for_status()
        .map_err(|_| MediaError::Invalid("manifest server returned an error".into()))?;
    if response
        .content_length()
        .is_some_and(|size| size > 8 * 1024 * 1024)
    {
        return Err(MediaError::Limit);
    }
    let bytes = response
        .bytes()
        .await
        .map_err(|_| MediaError::Invalid("manifest response could not be read".into()))?;
    if bytes.len() > 8 * 1024 * 1024 {
        return Err(MediaError::Limit);
    }
    String::from_utf8(bytes.to_vec())
        .map_err(|_| MediaError::Invalid("manifest is not UTF-8".into()))
}

fn media_client() -> Result<Client, MediaError> {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::limited(5))
        .connect_timeout(Duration::from_secs(20))
        .timeout(Duration::from_secs(15 * 60))
        .build()
        .map_err(|_| MediaError::Invalid("could not initialize media HTTP client".into()))
}

pub async fn download_hls_url(
    url: &str,
    output: &Path,
    manager: &HelperManager,
    ffmpeg: &HelperRecord,
    options: SegmentDownloadOptions,
) -> Result<(), MediaPipelineError> {
    let mut url = Url::parse(url).map_err(|_| MediaError::UnsafeUrl)?;
    let client = media_client()?;
    let allow_private = options.allow_private_targets;
    let text = fetch_manifest_text(&client, &url, allow_private).await?;
    let mut manifest = crate::parse_hls(&text, &url)?;
    if !manifest.variants.is_empty() {
        let variant = manifest
            .variants
            .iter()
            .max_by_key(|variant| variant.bandwidth.unwrap_or(0))
            .ok_or(MediaError::Limit)?;
        url = variant.url.clone();
        let child = fetch_manifest_text(&client, &url, allow_private).await?;
        manifest = crate::parse_hls(&child, &url)?;
        if !manifest.variants.is_empty() {
            return Err(MediaError::Invalid(
                "nested HLS master playlists are not supported".into(),
            )
            .into());
        }
    }
    download_hls_and_merge(&manifest, output, &client, manager, ffmpeg, options).await
}

pub async fn download_dash_url(
    url: &str,
    representation: Option<&str>,
    output: &Path,
    manager: &HelperManager,
    ffmpeg: &HelperRecord,
    options: SegmentDownloadOptions,
) -> Result<(), MediaPipelineError> {
    let url = Url::parse(url).map_err(|_| MediaError::UnsafeUrl)?;
    let client = media_client()?;
    let text = fetch_manifest_text(&client, &url, options.allow_private_targets).await?;
    let manifest = crate::parse_dash(&text, &url, representation)?;
    download_dash_and_merge(&manifest, output, &client, manager, ffmpeg, options).await
}

/// AES-128-CBC decrypts an HLS segment with the standard PKCS#7 padding. DRM/sample encryption is
/// rejected by the parser and is never passed through this function.
pub fn decrypt_hls_aes128(ciphertext: &[u8], key: &[u8], iv: &[u8]) -> Result<Vec<u8>, MediaError> {
    if key.len() != 16
        || iv.len() != 16
        || ciphertext.is_empty()
        || !ciphertext.len().is_multiple_of(16)
    {
        return Err(MediaError::UnsupportedEncryption);
    }
    Aes128CbcDec::new_from_slices(key, iv)
        .map_err(|_| MediaError::UnsupportedEncryption)?
        .decrypt_padded_vec_mut::<Pkcs7>(ciphertext)
        .map_err(|_| MediaError::Invalid("invalid AES-128 segment padding".into()))
}

pub async fn fetch_hls_key(url: &Url, client: &Client) -> Result<[u8; 16], MediaError> {
    fetch_hls_key_with_policy(url, client, false).await
}

async fn fetch_hls_key_with_policy(
    url: &Url,
    client: &Client,
    allow_private: bool,
) -> Result<[u8; 16], MediaError> {
    if !matches!(url.scheme(), "http" | "https")
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err(MediaError::UnsafeUrl);
    }
    if !allow_private && private_host(url.host_str().unwrap_or_default()) {
        return Err(MediaError::UnsafeUrl);
    }
    let response = client
        .get(url.clone())
        .timeout(Duration::from_secs(20))
        .send()
        .await
        .map_err(|_| MediaError::Invalid("key request failed".into()))?;
    if url.scheme() == "https" && response.url().scheme() != "https"
        || !allow_private && private_host(response.url().host_str().unwrap_or_default())
    {
        return Err(MediaError::UnsafeUrl);
    }
    let response = response
        .error_for_status()
        .map_err(|_| MediaError::Invalid("key server returned an error".into()))?;
    if response.content_length().is_some_and(|n| n != 16) {
        return Err(MediaError::UnsupportedEncryption);
    }
    let bytes = response
        .bytes()
        .await
        .map_err(|_| MediaError::Invalid("key response could not be read".into()))?;
    let key =
        <[u8; 16]>::try_from(bytes.as_ref()).map_err(|_| MediaError::UnsupportedEncryption)?;
    Ok(key)
}

fn private_host(host: &str) -> bool {
    if host.eq_ignore_ascii_case("localhost")
        || host.to_ascii_lowercase().ends_with(".localhost")
        || host.to_ascii_lowercase().ends_with(".local")
    {
        return true;
    }
    match host.parse::<std::net::IpAddr>() {
        Ok(std::net::IpAddr::V4(ip)) => {
            ip.is_loopback()
                || ip.is_private()
                || ip.is_link_local()
                || ip.is_unspecified()
                || ip.is_broadcast()
                || ip.octets()[0] == 0
        }
        Ok(std::net::IpAddr::V6(ip)) => {
            ip.is_loopback()
                || ip.is_unique_local()
                || ip.is_unicast_link_local()
                || ip.is_unspecified()
                || ip.to_ipv4_mapped().is_some_and(|v4| {
                    v4.is_loopback() || v4.is_private() || v4.is_link_local() || v4.is_unspecified()
                })
        }
        Err(_) => false,
    }
}

/// Run the local ffmpeg helper with a generated safe concat manifest.
pub async fn merge_with_ffmpeg(
    manager: &HelperManager,
    record: &HelperRecord,
    list: &Path,
    output: &Path,
) -> Result<(), HelperError> {
    if output.exists() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::AlreadyExists,
            "output file already exists",
        )
        .into());
    }
    let mut command = manager.command(record)?;
    command
        .args(["-nostdin", "-hide_banner", "-loglevel", "error", "-i"])
        .arg(list)
        .args(["-c", "copy"])
        .arg(output)
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    let result = tokio::task::spawn_blocking(move || command.output())
        .await
        .map_err(|e| std::io::Error::other(e.to_string()))??;
    if result.status.success() {
        Ok(())
    } else {
        Err(std::io::Error::other("ffmpeg failed; diagnostic output omitted").into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_literal_private_targets_by_default() {
        for host in [
            "localhost",
            "router.local",
            "127.0.0.1",
            "10.1.2.3",
            "169.254.1.1",
            "::1",
            "fc00::1",
        ] {
            assert!(private_host(host), "{host} should be treated as private");
        }
        for host in ["example.com", "8.8.8.8", "2606:4700:4700::1111"] {
            assert!(!private_host(host), "{host} should be treated as public");
        }
    }

    #[tokio::test]
    async fn fetches_segments_concurrently_and_keeps_manifest_order() {
        use tokio::{
            io::{AsyncReadExt, AsyncWriteExt},
            net::TcpListener,
        };
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            for _ in 0..2 {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut request = [0u8; 2048];
                let n = socket.read(&mut request).await.unwrap();
                let request = String::from_utf8_lossy(&request[..n]);
                let (name, body) = if request.contains("/one ") {
                    ("one", b"segment-one".as_slice())
                } else {
                    ("two", b"segment-two".as_slice())
                };
                if name == "one" {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                socket.write_all(response.as_bytes()).await.unwrap();
                socket.write_all(body).await.unwrap();
            }
        });
        let base = Url::parse(&format!("http://{address}/")).unwrap();
        let segments = vec![
            crate::MediaSegment {
                url: base.join("one").unwrap(),
                duration_seconds: None,
                byte_range: None,
                init: false,
            },
            crate::MediaSegment {
                url: base.join("two").unwrap(),
                duration_seconds: None,
                byte_range: None,
                init: false,
            },
        ];
        let parent = std::env::temp_dir().join(format!("cdm-segments-{}", std::process::id()));
        let _ = async_fs::remove_dir_all(&parent).await;
        async_fs::create_dir_all(&parent).await.unwrap();
        let input = download_segments(
            &segments,
            &parent.join("result.mp4"),
            &Client::new(),
            SegmentDownloadOptions {
                parallelism: 2,
                maximum_segment_bytes: 128,
                maximum_total_bytes: 1024,
                allow_private_targets: true,
            },
        )
        .await
        .unwrap();
        assert_eq!(
            async_fs::read(&input).await.unwrap(),
            b"segment-onesegment-two"
        );
        server.await.unwrap();
        let _ = async_fs::remove_dir_all(parent).await;
    }
    #[test]
    fn decrypts_aes128_cbc_clear_segment() {
        use cbc::cipher::{block_padding::Pkcs7, BlockEncryptMut, KeyIvInit};
        type Enc = cbc::Encryptor<Aes128>;
        let key = [7u8; 16];
        let iv = [9u8; 16];
        let input = b"clear media payload";
        let cipher = Enc::new_from_slices(&key, &iv)
            .unwrap()
            .encrypt_padded_vec_mut::<Pkcs7>(input);
        assert_eq!(decrypt_hls_aes128(&cipher, &key, &iv).unwrap(), input);
    }
    #[test]
    fn rejects_bad_key_and_ciphertext() {
        assert!(decrypt_hls_aes128(&[1; 16], &[0; 15], &[0; 16]).is_err());
    }
}
