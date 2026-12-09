//! Safe media extraction and unencrypted/clear-key segmented media support.
//!
//! This crate treats manifests, URLs, and helper output as untrusted input. It never invokes a
//! shell and refuses DRM and unsupported encryption rather than trying to bypass it.

mod download;
mod helper;
mod manifests;
mod ytdlp;

pub use download::{
    decrypt_hls_aes128, download_dash_and_merge, download_dash_url, download_hls_and_merge,
    download_hls_segments, download_hls_url, download_segments, fetch_hls_key, merge_with_ffmpeg,
    MediaPipelineError, SegmentDownloadOptions,
};
pub use helper::{HelperError, HelperKind, HelperManager, HelperRecord};
pub use manifests::{parse_dash, parse_hls, DashManifest, HlsManifest, MediaError, MediaSegment};
pub use ytdlp::{Format, PlaylistEntry, VideoInfo, YtDlp, YtDlpOptions};

/// Crate name, used by the smoke test.
pub const CRATE: &str = "core-media";

#[cfg(test)]
mod tests {
    #[test]
    fn crate_name_is_set() {
        assert_eq!(super::CRATE, "core-media");
    }
}
