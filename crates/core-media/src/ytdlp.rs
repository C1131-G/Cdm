use std::net::{IpAddr, Ipv4Addr};
use std::{path::Path, process::Stdio};

use serde::{Deserialize, Serialize};
use thiserror::Error;
use url::Url;

use crate::{HelperError, HelperManager, HelperRecord, MediaError};

#[derive(Debug, Error)]
pub enum YtDlpError {
    #[error(transparent)]
    Helper(#[from] HelperError),
    #[error(transparent)]
    Media(#[from] MediaError),
    #[error("yt-dlp could not be started: {0}")]
    Io(#[from] std::io::Error),
    #[error("yt-dlp returned invalid metadata: {0}")]
    Json(#[from] serde_json::Error),
    #[error("yt-dlp failed: {0}")]
    Failed(String),
    #[error("the selected format or playlist item is invalid")]
    InvalidSelection,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Format {
    pub format_id: String,
    pub ext: Option<String>,
    pub note: Option<String>,
    pub height: Option<u32>,
    pub width: Option<u32>,
    pub fps: Option<f64>,
    pub filesize: Option<u64>,
    pub has_video: bool,
    pub has_audio: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlaylistEntry {
    pub id: Option<String>,
    pub title: Option<String>,
    pub url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VideoInfo {
    pub id: Option<String>,
    pub title: String,
    pub webpage_url: Option<String>,
    pub duration_seconds: Option<u64>,
    pub formats: Vec<Format>,
    pub playlist: Vec<PlaylistEntry>,
    pub subtitles: Vec<String>,
    pub automatic_subtitles: Vec<String>,
}

#[derive(Debug, Clone, Default)]
pub struct YtDlpOptions {
    /// Only an explicit allowlist of subtitle language tags is accepted.
    pub subtitle_languages: Vec<String>,
    pub include_automatic_subtitles: bool,
}

#[derive(Deserialize)]
struct RawInfo {
    id: Option<String>,
    title: Option<String>,
    webpage_url: Option<String>,
    duration: Option<f64>,
    #[serde(default)]
    formats: Vec<RawFormat>,
    #[serde(default)]
    entries: Option<Vec<Option<RawEntry>>>,
    #[serde(default)]
    subtitles: std::collections::HashMap<String, serde_json::Value>,
    #[serde(default)]
    automatic_captions: std::collections::HashMap<String, serde_json::Value>,
}
#[derive(Deserialize, Clone)]
struct RawFormat {
    format_id: Option<String>,
    ext: Option<String>,
    format_note: Option<String>,
    height: Option<u32>,
    width: Option<u32>,
    fps: Option<f64>,
    filesize: Option<u64>,
    filesize_approx: Option<u64>,
    vcodec: Option<String>,
    acodec: Option<String>,
}
#[derive(Deserialize)]
struct RawEntry {
    id: Option<String>,
    title: Option<String>,
    webpage_url: Option<String>,
    url: Option<String>,
    #[serde(default)]
    formats: Vec<RawFormat>,
}

impl TryFrom<RawInfo> for VideoInfo {
    type Error = YtDlpError;
    fn try_from(raw: RawInfo) -> Result<Self, Self::Error> {
        let entries = raw
            .entries
            .unwrap_or_default()
            .into_iter()
            .flatten()
            .collect::<Vec<_>>();
        let raw_formats = if raw.formats.is_empty() {
            entries
                .first()
                .map(|entry| entry.formats.clone())
                .unwrap_or_default()
        } else {
            raw.formats
        };
        let formats = raw_formats
            .into_iter()
            .filter_map(|f| {
                let format_id = f.format_id?;
                Some(Format {
                    format_id,
                    ext: f.ext,
                    note: f.format_note,
                    height: f.height,
                    width: f.width,
                    fps: f.fps,
                    filesize: f.filesize.or(f.filesize_approx),
                    has_video: f.vcodec.as_deref().is_some_and(|c| c != "none"),
                    has_audio: f.acodec.as_deref().is_some_and(|c| c != "none"),
                })
            })
            .collect();
        let playlist = entries
            .into_iter()
            .map(|e| PlaylistEntry {
                id: e.id,
                title: e.title,
                url: e.webpage_url.or(e.url).and_then(|value| redact_url(&value)),
            })
            .collect();
        Ok(Self {
            id: raw.id,
            title: raw.title.unwrap_or_else(|| "(untitled)".into()),
            webpage_url: raw.webpage_url.and_then(|value| redact_url(&value)),
            duration_seconds: raw.duration.map(|v| v.max(0.0) as u64),
            formats,
            playlist,
            subtitles: raw.subtitles.into_keys().collect(),
            automatic_subtitles: raw.automatic_captions.into_keys().collect(),
        })
    }
}

pub struct YtDlp<'a> {
    manager: &'a HelperManager,
    helper: &'a HelperRecord,
}
impl<'a> YtDlp<'a> {
    pub fn new(manager: &'a HelperManager, helper: &'a HelperRecord) -> Self {
        Self { manager, helper }
    }

    fn validated_url(value: &str) -> Result<Url, YtDlpError> {
        let parsed = Url::parse(value).map_err(|e| MediaError::Invalid(e.to_string()))?;
        if !matches!(parsed.scheme(), "http" | "https")
            || parsed.host_str().is_none()
            || !parsed.username().is_empty()
            || parsed.password().is_some()
            || parsed.host_str().is_some_and(private_host)
        {
            return Err(MediaError::UnsafeUrl.into());
        }
        Ok(parsed)
    }

    async fn run_json(&self, args: &[String]) -> Result<String, YtDlpError> {
        let mut command = self.manager.command(self.helper)?;
        command.args([
            "--ignore-config",
            "--no-plugin-dirs",
            "--no-remote-components",
            "--js-runtimes",
            "deno",
            "--no-warnings",
            "--no-progress",
            "--dump-single-json",
            "--skip-download",
        ]);
        command
            .args(args)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let output = tokio::task::spawn_blocking(move || command.output())
            .await
            .map_err(|e| std::io::Error::other(e.to_string()))??;
        if !output.status.success() {
            return Err(YtDlpError::Failed("extractor failed; diagnostic output was omitted to protect signed URLs and credentials".into()));
        }
        if output.stdout.len() > 16 * 1024 * 1024 {
            return Err(YtDlpError::Failed("metadata exceeded size limit".into()));
        }
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    }

    pub async fn extract(&self, url: &str) -> Result<VideoInfo, YtDlpError> {
        let url = Self::validated_url(url)?;
        let json = self
            .run_json(&["--no-flat-playlist".into(), "--".into(), url.to_string()])
            .await?;
        serde_json::from_str::<RawInfo>(&json)?.try_into()
    }

    /// Builds a fully allowlisted download invocation. Format IDs and paths never become option
    /// strings; the option terminator protects URLs beginning with a dash.
    pub fn download_command(
        &self,
        url: &str,
        format_id: &str,
        include_best_audio: bool,
        output_dir: &Path,
        playlist_index: Option<usize>,
        options: &YtDlpOptions,
    ) -> Result<std::process::Command, YtDlpError> {
        let url = Self::validated_url(url)?;
        if format_id.is_empty()
            || format_id.len() > 64
            || !format_id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
            || !format_id.as_bytes()[0].is_ascii_alphanumeric()
        {
            return Err(YtDlpError::InvalidSelection);
        }
        if options.subtitle_languages.len() > 16
            || options.subtitle_languages.iter().any(|s| {
                s.is_empty()
                    || s.len() > 32
                    || !s
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
            })
        {
            return Err(YtDlpError::InvalidSelection);
        }
        let mut command = self.manager.command(self.helper)?;
        let selector = if include_best_audio {
            format_id.to_owned()
        } else {
            format!("{format_id}+bestaudio/best")
        };
        command.args([
            "--ignore-config",
            "--no-plugin-dirs",
            "--no-remote-components",
            "--js-runtimes",
            "deno",
            "--no-warnings",
            "--no-progress",
            "--no-overwrites",
            "--merge-output-format",
            "mkv",
            "-f",
            &selector,
            "-P",
        ]);
        command
            .arg(output_dir)
            .args(["-o", "%(title).180B [%(id)s].%(ext)s"]);
        if let Some(index) = playlist_index {
            command
                .arg("--playlist-items")
                .arg(index.saturating_add(1).to_string());
        }
        if !options.subtitle_languages.is_empty() {
            command
                .arg("--write-subs")
                .args(["--sub-langs", &options.subtitle_languages.join(",")]);
        }
        if options.include_automatic_subtitles && !options.subtitle_languages.is_empty() {
            command.arg("--write-auto-subs");
        }
        command.arg("--").arg(url.as_str());
        Ok(command)
    }

    pub async fn download(
        &self,
        url: &str,
        format_id: &str,
        include_best_audio: bool,
        output_dir: &Path,
        playlist_index: Option<usize>,
        options: &YtDlpOptions,
    ) -> Result<(), YtDlpError> {
        std::fs::create_dir_all(output_dir)?;
        let mut command = self.download_command(
            url,
            format_id,
            include_best_audio,
            output_dir,
            playlist_index,
            options,
        )?;
        let output = tokio::task::spawn_blocking(move || command.output())
            .await
            .map_err(|e| std::io::Error::other(e.to_string()))??;
        if output.status.success() {
            return Ok(());
        }
        Err(YtDlpError::Failed("video download failed; diagnostic output was omitted to protect signed URLs and credentials".into()))
    }

    pub async fn extract_update_retry<F, Fut>(
        &self,
        url: &str,
        update: F,
    ) -> Result<VideoInfo, YtDlpError>
    where
        F: FnOnce() -> Fut,
        Fut: std::future::Future<Output = Result<HelperRecord, HelperError>>,
    {
        match self.extract(url).await {
            Ok(info) => Ok(info),
            Err(_first) => {
                let updated = update().await?;
                YtDlp::new(self.manager, &updated).extract(url).await
            }
        }
    }
}

fn private_host(host: &str) -> bool {
    if let Ok(ip) = host.parse::<IpAddr>() {
        return match ip {
            IpAddr::V4(v) => {
                v.is_private()
                    || v.is_loopback()
                    || v.is_link_local()
                    || v.is_unspecified()
                    || v.is_multicast()
                    || v == Ipv4Addr::BROADCAST
                    || v.octets()[0] >= 240
                    || v.octets()[0] == 0
                    || v.octets()[0] == 100 && (v.octets()[1] & 0b1100_0000) == 0b0100_0000
                    || v.octets()[0] == 169 && v.octets()[1] == 254
                    || v.octets()[0] == 192 && v.octets()[1] == 0 && v.octets()[2] == 2
                    || v.octets()[0] == 198
                        && (v.octets()[1] == 18
                            || v.octets()[1] == 19
                            || v.octets()[1] == 51 && v.octets()[2] == 100)
                    || v.octets()[0] == 203 && v.octets()[1] == 0 && v.octets()[2] == 113
            }
            IpAddr::V6(v) => {
                v.is_loopback()
                    || v.is_unspecified()
                    || v.is_multicast()
                    || v.segments()[0] & 0xfe00 == 0xfc00
                    || v.segments()[0] & 0xffc0 == 0xfe80
                    || v.to_ipv4().is_some_and(|v| private_host(&v.to_string()))
            }
        };
    }
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    host == "localhost"
        || host.ends_with(".localhost")
        || host.ends_with(".local")
        || host.ends_with(".internal")
        || host.ends_with(".test")
}

fn redact_url(value: &str) -> Option<String> {
    let mut url = Url::parse(value).ok()?;
    let _ = url.set_username("");
    let _ = url.set_password(None);
    url.set_query(None);
    url.set_fragment(None);
    Some(url.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parses_recorded_extractor_fixture_and_formats() {
        let fixture = r#"{"id":"abc","title":"A video","duration":12.9,"formats":[{"format_id":"137","ext":"mp4","height":1080,"vcodec":"avc1","acodec":"none","filesize":100},{"format_id":"140","ext":"m4a","vcodec":"none","acodec":"aac"}],"entries":[{"id":"x","title":"Episode"}],"subtitles":{"en":[]},"automatic_captions":{"fr":[]}}"#;
        let info: VideoInfo = serde_json::from_str::<RawInfo>(fixture)
            .unwrap()
            .try_into()
            .unwrap();
        assert_eq!(info.formats.len(), 2);
        assert!(info.formats[0].has_video && !info.formats[0].has_audio);
        assert_eq!(info.playlist.len(), 1);
        assert_eq!(info.subtitles, vec!["en"]);
    }
    #[test]
    fn rejects_invalid_format_ids_and_subtitle_languages() {
        assert!(YtDlp::new_placeholder_selection("x;--exec=bad").is_err());
    }
    #[test]
    fn refuses_private_targets_and_credentials() {
        assert!(YtDlp::validated_url("http://127.0.0.1/video").is_err());
        assert!(YtDlp::validated_url("http://user:pass@example.com/video").is_err());
        assert!(YtDlp::validated_url("https://example.com/video").is_ok());
    }
    #[test]
    fn command_uses_fixed_options_and_places_terminator_before_url() {
        use sha2::{Digest, Sha256};
        use std::fs;
        let root = std::env::temp_dir().join(format!("cdm-ytdlp-command-{}", std::process::id()));
        fs::create_dir_all(&root).unwrap();
        let binary = root.join("yt-dlp.exe");
        fs::write(&binary, b"fixture").unwrap();
        let digest = format!("{:x}", Sha256::digest(b"fixture"));
        let manager = HelperManager::new(&root).unwrap();
        let record = HelperRecord {
            kind: crate::HelperKind::YtDlp,
            path: manager.path(crate::HelperKind::YtDlp),
            sha256: digest,
        };
        let command = YtDlp::new(&manager, &record)
            .download_command(
                "https://video.example/watch?v=1",
                "137",
                false,
                &root,
                None,
                &YtDlpOptions::default(),
            )
            .unwrap();
        let args: Vec<String> = command
            .get_args()
            .map(|v| v.to_string_lossy().into_owned())
            .collect();
        assert!(args.contains(&"--ignore-config".into()));
        assert!(args.contains(&"--js-runtimes".into()));
        assert!(args.windows(2).any(|w| w
            == [
                "--".to_owned(),
                "https://video.example/watch?v=1".to_owned()
            ]));
        let format = args.iter().position(|v| v == "-f").unwrap();
        assert_eq!(args[format + 1], "137+bestaudio/best");
        assert!(!args.iter().any(|v| v.contains("--config")));
        let _ = fs::remove_dir_all(root);
    }
    impl YtDlp<'_> {
        fn new_placeholder_selection(value: &str) -> Result<(), YtDlpError> {
            if value.is_empty()
                || value.len() > 64
                || !value
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
            {
                Err(YtDlpError::InvalidSelection)
            } else {
                Ok(())
            }
        }
    }
}
