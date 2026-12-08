//! Request options and the redirect-aware sender (issue #14, threat T20).
//!
//! Credentials (custom headers, cookie, referer, basic auth) are attached only while the request
//! stays on the original origin. Redirects are followed here, not by `reqwest`, so that rule is ours.

use std::fmt;

use reqwest::header::{HeaderName, HeaderValue, ACCEPT_ENCODING, COOKIE, LOCATION, REFERER};
use reqwest::{Client, Method, Response, StatusCode};
use url::Url;

use crate::{check_redirect, RedirectError};

const MAX_REDIRECTS: usize = 10;

/// A value that must never be printed.
#[derive(Clone, PartialEq, Eq)]
pub struct Secret(String);

impl Secret {
    /// Wrap a secret.
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }
    /// The real value. Only for building requests.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("***")
    }
}

/// Which proxy to use.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum ProxyConfig {
    /// Use the system or environment proxy settings.
    #[default]
    System,
    /// Connect directly.
    Direct,
    /// HTTP proxy, e.g. `http://127.0.0.1:8080`.
    Http(String),
    /// SOCKS5 proxy, e.g. `socks5://127.0.0.1:1080`.
    Socks5(String),
}

/// Everything that shapes a request apart from the URL and range.
#[derive(Clone, Default)]
pub struct NetOptions {
    /// Extra headers. Values are treated as secrets.
    pub headers: Vec<(String, Secret)>,
    /// `Cookie` header value.
    pub cookie: Option<Secret>,
    /// `Referer` header value.
    pub referer: Option<String>,
    /// HTTP basic auth user and password.
    pub basic_auth: Option<(String, Secret)>,
    /// `User-Agent`; defaults to `cdm/<version>`.
    pub user_agent: Option<String>,
    /// Proxy selection.
    pub proxy: ProxyConfig,
}

impl fmt::Debug for NetOptions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NetOptions")
            .field(
                "headers",
                &self.headers.iter().map(|(k, _)| k).collect::<Vec<_>>(),
            )
            .field("cookie", &self.cookie.as_ref().map(|_| "***"))
            .field("referer", &self.referer.as_ref().map(|_| "***"))
            .field("basic_auth", &self.basic_auth.as_ref().map(|(u, _)| u))
            .field("user_agent", &self.user_agent)
            .field("proxy", &self.proxy)
            .finish()
    }
}

/// Failures while sending.
#[derive(Debug, thiserror::Error)]
pub enum FetchError {
    /// Transport error.
    #[error("request failed: {0}")]
    Request(#[from] reqwest::Error),
    /// A redirect was refused by policy.
    #[error("redirect refused: {0}")]
    Redirect(#[from] RedirectError),
    /// Too many redirects, or a redirect without a usable `Location`.
    #[error("bad redirect chain")]
    BadRedirect,
    /// A header name or value was not valid.
    #[error("invalid header: {0}")]
    InvalidHeader(String),
    /// Invalid proxy URL.
    #[error("invalid proxy: {0}")]
    Proxy(String),
}

/// Build a client that never follows redirects itself and validates TLS certificates.
pub fn build_client(opts: &NetOptions) -> Result<Client, FetchError> {
    let ua = opts
        .user_agent
        .clone()
        .unwrap_or_else(|| format!("cdm/{}", env!("CARGO_PKG_VERSION")));
    let mut b = Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .user_agent(ua);
    b = match &opts.proxy {
        ProxyConfig::System => b,
        ProxyConfig::Direct => b.no_proxy(),
        ProxyConfig::Http(u) | ProxyConfig::Socks5(u) => b
            .no_proxy()
            .proxy(reqwest::Proxy::all(u.as_str()).map_err(|e| FetchError::Proxy(e.to_string()))?),
    };
    Ok(b.build()?)
}

fn same_origin(a: &Url, b: &Url) -> bool {
    a.scheme() == b.scheme()
        && a.host_str() == b.host_str()
        && a.port_or_known_default() == b.port_or_known_default()
}

fn is_redirect(s: StatusCode) -> bool {
    matches!(
        s,
        StatusCode::MOVED_PERMANENTLY
            | StatusCode::FOUND
            | StatusCode::SEE_OTHER
            | StatusCode::TEMPORARY_REDIRECT
            | StatusCode::PERMANENT_REDIRECT
    )
}

/// Send a request, following redirects by hand.
///
/// `extra` headers (such as `Range`) go on every hop. Credentials from `opts` go only on hops that
/// share `creds_origin`'s origin: pass the URL the user originally gave, even when requesting a
/// URL it redirected to. Compression is never requested. Returns the final response and
/// the URL it came from.
pub async fn send(
    client: &Client,
    opts: &NetOptions,
    method: Method,
    url: &Url,
    creds_origin: &Url,
    extra: &[(&str, String)],
) -> Result<(Response, Url), FetchError> {
    let mut current = url.clone();
    for _ in 0..=MAX_REDIRECTS {
        let mut req = client
            .request(method.clone(), current.clone())
            .header(ACCEPT_ENCODING, "identity");
        for (k, v) in extra {
            req = req.header(*k, v.as_str());
        }
        if same_origin(creds_origin, &current) {
            for (k, v) in &opts.headers {
                let name = HeaderName::from_bytes(k.as_bytes())
                    .map_err(|_| FetchError::InvalidHeader(k.clone()))?;
                let mut value = HeaderValue::from_str(v.expose())
                    .map_err(|_| FetchError::InvalidHeader(k.clone()))?;
                value.set_sensitive(true);
                req = req.header(name, value);
            }
            if let Some(c) = &opts.cookie {
                let mut v = HeaderValue::from_str(c.expose())
                    .map_err(|_| FetchError::InvalidHeader("cookie".into()))?;
                v.set_sensitive(true);
                req = req.header(COOKIE, v);
            }
            if let Some(r) = &opts.referer {
                req = req.header(REFERER, r.as_str());
            }
            if let Some((u, p)) = &opts.basic_auth {
                req = req.basic_auth(u, Some(p.expose()));
            }
        }
        let resp = req.send().await?;
        if !is_redirect(resp.status()) {
            return Ok((resp, current));
        }
        let location = resp
            .headers()
            .get(LOCATION)
            .and_then(|v| v.to_str().ok())
            .ok_or(FetchError::BadRedirect)?;
        let next = current
            .join(location)
            .map_err(|_| FetchError::BadRedirect)?;
        check_redirect(&current, &next)?;
        current = next;
    }
    Err(FetchError::BadRedirect)
}

/// A URL that is safe to print: no user info, and values of sensitive-looking query keys hidden.
pub fn redact_url(url: &Url) -> String {
    let mut u = url.clone();
    let _ = u.set_username("");
    let _ = u.set_password(None);
    if u.query().is_some() {
        let pairs: Vec<(String, String)> = u
            .query_pairs()
            .map(|(k, v)| {
                let secret = is_sensitive_key(&k);
                (
                    k.into_owned(),
                    if secret { "***".into() } else { v.into_owned() },
                )
            })
            .collect();
        u.query_pairs_mut().clear().extend_pairs(pairs);
    }
    u.to_string()
}

fn is_sensitive_key(key: &str) -> bool {
    let k = key.to_ascii_lowercase();
    [
        "token",
        "key",
        "sig",
        "auth",
        "pass",
        "secret",
        "session",
        "credential",
        "x-amz",
    ]
    .iter()
    .any(|s| k.contains(s))
}
