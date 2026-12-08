//! HTTP engine. This module holds the probe (issue #7): what a server will let us do with a URL.

use std::net::IpAddr;

use reqwest::header::{
    HeaderMap, ACCEPT_ENCODING, ACCEPT_RANGES, CONTENT_DISPOSITION, CONTENT_LENGTH, CONTENT_RANGE,
    ETAG, LAST_MODIFIED, RANGE,
};
use reqwest::redirect::Policy;
use reqwest::{Client, Response, StatusCode};
use url::Url;

const MAX_REDIRECTS: usize = 10;

/// What the probe learned about a URL.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Probe {
    /// URL after redirects.
    pub final_url: Url,
    /// Total size in bytes, if the server told us.
    pub size: Option<u64>,
    /// True only if a ranged request really returned `206`.
    pub accepts_ranges: bool,
    /// `ETag` validator.
    pub etag: Option<String>,
    /// `Last-Modified` validator.
    pub last_modified: Option<String>,
    /// Suggested file name (unsanitised apart from stripping directories; see issue #15).
    pub filename: String,
    /// Things the user should be told about.
    pub warnings: Vec<Warning>,
}

/// Non-fatal findings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Warning {
    /// The final host is loopback, private or link-local.
    PrivateTarget,
}

/// Probe failures.
#[derive(Debug, thiserror::Error)]
pub enum ProbeError {
    /// The URL could not be parsed.
    #[error("invalid URL: {0}")]
    InvalidUrl(#[from] url::ParseError),
    /// Only http and https are allowed.
    #[error("unsupported URL scheme: {0}")]
    UnsupportedScheme(String),
    /// The server answered with an error status.
    #[error("server answered HTTP {0}")]
    Status(u16),
    /// Network or protocol error.
    #[error("request failed: {0}")]
    Request(#[from] reqwest::Error),
}

/// Why a redirect was refused.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum RedirectError {
    /// Target scheme is not http or https.
    #[error("redirect to unsupported scheme {0}")]
    Scheme(String),
    /// HTTPS to HTTP.
    #[error("redirect downgrades https to http")]
    Downgrade,
}

/// Decide whether a redirect from `from` to `to` may be followed.
pub fn check_redirect(from: &Url, to: &Url) -> Result<(), RedirectError> {
    match to.scheme() {
        "http" | "https" => {}
        other => return Err(RedirectError::Scheme(other.to_string())),
    }
    if from.scheme() == "https" && to.scheme() == "http" {
        return Err(RedirectError::Downgrade);
    }
    Ok(())
}

/// A client with the redirect policy the engine requires.
pub fn probe_client() -> Client {
    let policy = Policy::custom(|attempt| {
        if attempt.previous().len() >= MAX_REDIRECTS {
            return attempt.error("too many redirects");
        }
        let from = attempt.previous().last().cloned();
        match from {
            Some(from) => match check_redirect(&from, attempt.url()) {
                Ok(()) => attempt.follow(),
                Err(e) => attempt.error(e),
            },
            None => attempt.follow(),
        }
    });
    Client::builder()
        .redirect(policy)
        .no_proxy()
        .build()
        .expect("static client configuration is valid")
}

/// Extract a file name from a `Content-Disposition` value. Directory parts are stripped.
pub fn filename_from_disposition(value: &str) -> Option<String> {
    let mut plain = None;
    for part in value.split(';').skip(1) {
        let (key, val) = part.split_once('=')?;
        let key = key.trim().to_ascii_lowercase();
        let val = val.trim();
        if key == "filename*" {
            if let Some((_, rest)) = val.split_once("''") {
                if let Some(name) = percent_decode(rest) {
                    return basename(&name);
                }
            }
        } else if key == "filename" {
            plain = basename(val.trim_matches('"'));
        }
    }
    plain
}

fn percent_decode(s: &str) -> Option<String> {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = s.get(i + 1..i + 3)?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

fn basename(name: &str) -> Option<String> {
    let base = name.rsplit(['/', '\\']).next().unwrap_or("").trim();
    (!base.is_empty() && base != "." && base != "..").then(|| base.to_string())
}

fn filename_from_url(url: &Url) -> String {
    url.path_segments()
        .and_then(|mut s| s.next_back())
        .and_then(percent_decode)
        .and_then(|n| basename(&n))
        .unwrap_or_else(|| "download".to_string())
}

fn is_private_target(url: &Url) -> bool {
    match url.host_str() {
        Some("localhost") => true,
        Some(h) => h
            .trim_matches(['[', ']'])
            .parse::<IpAddr>()
            .map(|ip| match ip {
                IpAddr::V4(v) => v.is_loopback() || v.is_private() || v.is_link_local(),
                IpAddr::V6(v) => {
                    v.is_loopback() || v.is_unique_local() || v.is_unicast_link_local()
                }
            })
            .unwrap_or(false),
        None => false,
    }
}

fn header_string(h: &HeaderMap, name: reqwest::header::HeaderName) -> Option<String> {
    h.get(name)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string)
}

fn content_length(h: &HeaderMap) -> Option<u64> {
    header_string(h, CONTENT_LENGTH)?.trim().parse().ok()
}

/// Total from `Content-Range: bytes 0-0/N`.
fn content_range_total(h: &HeaderMap) -> Option<u64> {
    header_string(h, CONTENT_RANGE)?
        .rsplit('/')
        .next()?
        .trim()
        .parse()
        .ok()
}

async fn ranged_get(client: &Client, url: &Url) -> Result<Response, ProbeError> {
    Ok(client
        .get(url.clone())
        .header(ACCEPT_ENCODING, "identity")
        .header(RANGE, "bytes=0-0")
        .send()
        .await?)
}

/// Find out what the server offers for `url`.
///
/// Sends `HEAD`; if that fails, a `GET` with `Range: bytes=0-0`. When the server only
/// claims range support, a ranged `GET` confirms it. Never requests compression.
pub async fn probe(client: &Client, url: &str) -> Result<Probe, ProbeError> {
    let url = Url::parse(url)?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(ProbeError::UnsupportedScheme(url.scheme().to_string()));
    }

    let head = client
        .head(url.clone())
        .header(ACCEPT_ENCODING, "identity")
        .send()
        .await
        .ok()
        .filter(|r| r.status().is_success());

    let (resp, mut size, mut accepts_ranges, was_get) = match head {
        Some(r) => {
            let claims = header_string(r.headers(), ACCEPT_RANGES)
                .is_some_and(|v| v.to_ascii_lowercase().contains("bytes"));
            let size = content_length(r.headers());
            (r, size, claims, false)
        }
        None => {
            let r = ranged_get(client, &url).await?;
            let status = r.status();
            if status == StatusCode::PARTIAL_CONTENT {
                let size = content_range_total(r.headers());
                (r, size, true, true)
            } else if status.is_success() {
                let size = content_length(r.headers());
                (r, size, false, true)
            } else {
                return Err(ProbeError::Status(status.as_u16()));
            }
        }
    };

    let final_url = resp.url().clone();
    let headers = resp.headers().clone();
    drop(resp);

    if accepts_ranges && !was_get {
        let r = ranged_get(client, &final_url).await?;
        if r.status() == StatusCode::PARTIAL_CONTENT {
            size = size.or_else(|| content_range_total(r.headers()));
        } else {
            accepts_ranges = false;
        }
    }

    let filename = header_string(&headers, CONTENT_DISPOSITION)
        .and_then(|d| filename_from_disposition(&d))
        .unwrap_or_else(|| filename_from_url(&final_url));
    let mut warnings = Vec::new();
    if is_private_target(&final_url) {
        warnings.push(Warning::PrivateTarget);
    }
    Ok(Probe {
        final_url,
        size,
        accepts_ranges,
        etag: header_string(&headers, ETAG),
        last_modified: header_string(&headers, LAST_MODIFIED),
        filename,
        warnings,
    })
}
