//! Native messaging protocol and per-user named-pipe handoff to the desktop app.

use std::io::{self, Read, Write};

use serde::{Deserialize, Serialize};
use thiserror::Error;
use url::Url;

pub const CRATE: &str = "host-native";
pub const HOST_NAME: &str = "com.cdm.download_manager";
pub const MAX_MESSAGE_BYTES: usize = 64 * 1024;
pub const CHROMIUM_EXTENSION_ID: &str = "hjbijinjkenhhainlhgbagjgdcejohhl";
pub const FIREFOX_EXTENSION_ID: &str = "cdm@c1131-g.github.io";
pub const DESKTOP_PIPE_NAME: &str = r"\\.\pipe\cdm-download-manager-v1";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Header {
    pub name: String,
    pub value: String,
}

/// The only command accepted from the installed browser extension.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AddDownloadRequest {
    pub version: u8,
    pub action: String,
    pub url: String,
    #[serde(default)]
    pub page_url: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub media_type: Option<String>,
    #[serde(default)]
    pub headers: Vec<Header>,
    #[serde(default)]
    pub cookie: Option<String>,
    #[serde(default)]
    pub referer: Option<String>,
}

impl AddDownloadRequest {
    pub fn validate(&self) -> Result<(), ProtocolError> {
        if self.version != 1 || self.action != "add" {
            return Err(ProtocolError::InvalidRequest);
        }
        validate_url(&self.url)?;
        if self
            .page_url
            .as_deref()
            .is_some_and(|value| validate_url(value).is_err())
        {
            return Err(ProtocolError::InvalidRequest);
        }
        if self
            .referer
            .as_deref()
            .is_some_and(|value| validate_url(value).is_err())
        {
            return Err(ProtocolError::InvalidRequest);
        }
        if self
            .title
            .as_ref()
            .is_some_and(|value| value.len() > 512 || value.contains('\0'))
            || self
                .media_type
                .as_ref()
                .is_some_and(|value| value.len() > 128 || value.contains('\0'))
            || self.headers.len() > 32
            || self
                .cookie
                .as_ref()
                .is_some_and(|value| value.len() > 8 * 1024 || has_line_break(value))
        {
            return Err(ProtocolError::InvalidRequest);
        }
        for header in &self.headers {
            let name = header.name.to_ascii_lowercase();
            if header.name.is_empty()
                || header.name.len() > 128
                || header.value.len() > 4 * 1024
                || has_line_break(&header.value)
                || !header.name.bytes().all(is_header_name_byte)
                || !matches!(
                    name.as_str(),
                    "accept" | "accept-language" | "origin" | "user-agent"
                ) && !name.starts_with("x-")
            {
                return Err(ProtocolError::InvalidRequest);
            }
        }
        Ok(())
    }
}

fn validate_url(value: &str) -> Result<(), ProtocolError> {
    if value.len() > 16 * 1024 {
        return Err(ProtocolError::InvalidRequest);
    }
    let url = Url::parse(value).map_err(|_| ProtocolError::InvalidRequest)?;
    if !matches!(url.scheme(), "http" | "https")
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err(ProtocolError::InvalidRequest);
    }
    Ok(())
}

fn is_header_name_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric()
        || matches!(
            byte,
            b'!' | b'#'
                | b'$'
                | b'%'
                | b'&'
                | b'\''
                | b'*'
                | b'+'
                | b'-'
                | b'.'
                | b'^'
                | b'_'
                | b'`'
                | b'|'
                | b'~'
        )
}

fn has_line_break(value: &str) -> bool {
    value.bytes().any(|byte| matches!(byte, b'\r' | b'\n' | 0))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostResponse {
    pub version: u8,
    pub ok: bool,
    pub code: String,
}

impl HostResponse {
    fn new(ok: bool, code: &'static str) -> Self {
        Self {
            version: 1,
            ok,
            code: code.to_owned(),
        }
    }

    pub fn review_required() -> Self {
        Self::new(true, "review_required")
    }

    pub fn desktop_not_running() -> Self {
        Self::new(false, "desktop_not_running")
    }

    pub fn invalid_request() -> Self {
        Self::new(false, "invalid_request")
    }

    pub fn unauthorized() -> Self {
        Self::new(false, "unauthorized")
    }
}

#[derive(Debug, Error)]
pub enum ProtocolError {
    #[error("native messaging frame is invalid")]
    Frame,
    #[error("native messaging message is too large")]
    TooLarge,
    #[error("native messaging request is invalid")]
    InvalidRequest,
    #[error("native messaging serialization failed")]
    Serialization,
    #[error("native messaging I/O failed: {0}")]
    Io(#[from] io::Error),
}

pub fn is_allowed_caller(arguments: &[String]) -> bool {
    arguments.first().is_some_and(|argument| {
        argument == FIREFOX_EXTENSION_ID
            || argument == &format!("chrome-extension://{CHROMIUM_EXTENSION_ID}/")
    })
}

pub fn read_frame(reader: &mut impl Read) -> Result<Vec<u8>, ProtocolError> {
    let mut prefix = [0u8; 4];
    reader
        .read_exact(&mut prefix)
        .map_err(|_| ProtocolError::Frame)?;
    let size = u32::from_le_bytes(prefix) as usize;
    if size == 0 {
        return Err(ProtocolError::Frame);
    }
    if size > MAX_MESSAGE_BYTES {
        return Err(ProtocolError::TooLarge);
    }
    let mut message = vec![0; size];
    reader
        .read_exact(&mut message)
        .map_err(|_| ProtocolError::Frame)?;
    Ok(message)
}

pub fn write_frame(writer: &mut impl Write, message: &[u8]) -> Result<(), ProtocolError> {
    if message.is_empty() {
        return Err(ProtocolError::Frame);
    }
    if message.len() > MAX_MESSAGE_BYTES {
        return Err(ProtocolError::TooLarge);
    }
    let size = u32::try_from(message.len()).map_err(|_| ProtocolError::TooLarge)?;
    writer.write_all(&size.to_le_bytes())?;
    writer.write_all(message)?;
    writer.flush()?;
    Ok(())
}

/// Serve one browser request and emit exactly one native-messaging response frame.
pub fn process_one<R, W, F>(
    reader: &mut R,
    writer: &mut W,
    arguments: &[String],
    mut forward: F,
) -> Result<(), ProtocolError>
where
    R: Read,
    W: Write,
    F: FnMut(AddDownloadRequest) -> HostResponse,
{
    let response = if !is_allowed_caller(arguments) {
        HostResponse::unauthorized()
    } else {
        match read_frame(reader)
            .and_then(|bytes| {
                serde_json::from_slice::<AddDownloadRequest>(&bytes)
                    .map_err(|_| ProtocolError::InvalidRequest)
            })
            .and_then(|request| {
                request.validate()?;
                Ok(request)
            }) {
            Ok(request) => forward(request),
            Err(ProtocolError::TooLarge) => HostResponse::new(false, "message_too_large"),
            Err(_) => HostResponse::invalid_request(),
        }
    };
    let message = serde_json::to_vec(&response).map_err(|_| ProtocolError::Serialization)?;
    write_frame(writer, &message)
}

#[cfg(windows)]
pub async fn serve_desktop_pipe(
    sender: tokio::sync::mpsc::UnboundedSender<AddDownloadRequest>,
) -> Result<(), ProtocolError> {
    use tokio::net::windows::named_pipe::ServerOptions;

    let mut first_instance = true;
    loop {
        let mut options = ServerOptions::new();
        options
            .first_pipe_instance(first_instance)
            .reject_remote_clients(true);
        first_instance = false;
        let mut pipe = options
            .create(DESKTOP_PIPE_NAME)
            .map_err(ProtocolError::Io)?;
        pipe.connect().await.map_err(ProtocolError::Io)?;
        let response = match read_async_request(&mut pipe).await {
            Ok(request) => {
                if request.validate().is_ok() && sender.send(request).is_ok() {
                    HostResponse::review_required()
                } else {
                    HostResponse::invalid_request()
                }
            }
            Err(ProtocolError::TooLarge) => HostResponse::new(false, "message_too_large"),
            Err(_) => HostResponse::invalid_request(),
        };
        let message = serde_json::to_vec(&response).map_err(|_| ProtocolError::Serialization)?;
        write_async_frame(&mut pipe, &message).await?;
    }
}

#[cfg(windows)]
async fn read_async_request(
    pipe: &mut tokio::net::windows::named_pipe::NamedPipeServer,
) -> Result<AddDownloadRequest, ProtocolError> {
    use tokio::io::AsyncReadExt;
    let mut prefix = [0u8; 4];
    pipe.read_exact(&mut prefix)
        .await
        .map_err(|_| ProtocolError::Frame)?;
    let size = u32::from_le_bytes(prefix) as usize;
    if size == 0 {
        return Err(ProtocolError::Frame);
    }
    if size > MAX_MESSAGE_BYTES {
        return Err(ProtocolError::TooLarge);
    }
    let mut message = vec![0u8; size];
    pipe.read_exact(&mut message)
        .await
        .map_err(|_| ProtocolError::Frame)?;
    serde_json::from_slice(&message).map_err(|_| ProtocolError::InvalidRequest)
}

#[cfg(windows)]
async fn write_async_frame(
    pipe: &mut tokio::net::windows::named_pipe::NamedPipeServer,
    message: &[u8],
) -> Result<(), ProtocolError> {
    use tokio::io::AsyncWriteExt;
    if message.is_empty() {
        return Err(ProtocolError::Frame);
    }
    if message.len() > MAX_MESSAGE_BYTES {
        return Err(ProtocolError::TooLarge);
    }
    let size = u32::try_from(message.len()).map_err(|_| ProtocolError::TooLarge)?;
    pipe.write_all(&size.to_le_bytes()).await?;
    pipe.write_all(message).await?;
    pipe.flush().await?;
    Ok(())
}

#[cfg(windows)]
pub fn forward_to_desktop(request: AddDownloadRequest) -> HostResponse {
    use std::fs::OpenOptions;
    let result = (|| -> Result<HostResponse, ProtocolError> {
        request.validate()?;
        let mut pipe = OpenOptions::new()
            .read(true)
            .write(true)
            .open(DESKTOP_PIPE_NAME)?;
        let message = serde_json::to_vec(&request).map_err(|_| ProtocolError::Serialization)?;
        write_frame(&mut pipe, &message)?;
        let response = read_frame(&mut pipe)?;
        serde_json::from_slice(&response).map_err(|_| ProtocolError::InvalidRequest)
    })();
    result.unwrap_or_else(|_| HostResponse::desktop_not_running())
}

#[cfg(not(windows))]
pub fn forward_to_desktop(_request: AddDownloadRequest) -> HostResponse {
    HostResponse::desktop_not_running()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request() -> AddDownloadRequest {
        AddDownloadRequest {
            version: 1,
            action: "add".into(),
            url: "https://cdn.example/video.mp4".into(),
            page_url: Some("https://example/page".into()),
            title: Some("Sample video".into()),
            media_type: Some("video/mp4".into()),
            headers: vec![Header {
                name: "User-Agent".into(),
                value: "Browser/1".into(),
            }],
            cookie: Some("session=private".into()),
            referer: Some("https://example/page".into()),
        }
    }

    fn chrome_args() -> Vec<String> {
        vec![
            format!("chrome-extension://{CHROMIUM_EXTENSION_ID}/"),
            "--parent-window=0".into(),
        ]
    }

    #[test]
    fn protocol_frames_round_trip_utf8_json() {
        let payload = serde_json::to_vec(&request()).unwrap();
        let mut frame = Vec::new();
        write_frame(&mut frame, &payload).unwrap();
        assert_eq!(
            u32::from_le_bytes(frame[..4].try_into().unwrap()) as usize,
            payload.len()
        );
        assert_eq!(read_frame(&mut frame.as_slice()).unwrap(), payload);
    }

    #[test]
    fn rejects_oversized_and_truncated_frames_before_parsing() {
        let oversized = (MAX_MESSAGE_BYTES as u32 + 1).to_le_bytes().to_vec();
        assert!(matches!(
            read_frame(&mut oversized.as_slice()),
            Err(ProtocolError::TooLarge)
        ));
        let mut truncated = 10u32.to_le_bytes().to_vec();
        truncated.extend_from_slice(b"{}");
        assert!(matches!(
            read_frame(&mut truncated.as_slice()),
            Err(ProtocolError::Frame)
        ));
    }

    #[test]
    fn rejects_unknown_extension_ids_without_forwarding() {
        let mut response = Vec::new();
        let mut called = false;
        process_one(
            &mut &[][..],
            &mut response,
            &["chrome-extension://aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa/".into()],
            |_| {
                called = true;
                HostResponse::review_required()
            },
        )
        .unwrap();
        assert!(!called);
        let json = read_frame(&mut response.as_slice()).unwrap();
        let parsed: HostResponse = serde_json::from_slice(&json).unwrap();
        assert_eq!(parsed, HostResponse::unauthorized());
    }

    #[test]
    fn forwards_only_valid_extension_add_requests() {
        let payload = serde_json::to_vec(&request()).unwrap();
        let mut frame = Vec::new();
        write_frame(&mut frame, &payload).unwrap();
        let mut output = Vec::new();
        let mut forwarded = None;
        process_one(&mut frame.as_slice(), &mut output, &chrome_args(), |req| {
            forwarded = Some(req);
            HostResponse::review_required()
        })
        .unwrap();
        assert_eq!(forwarded, Some(request()));
        let response: HostResponse =
            serde_json::from_slice(&read_frame(&mut output.as_slice()).unwrap()).unwrap();
        assert_eq!(response, HostResponse::review_required());
    }

    #[test]
    fn rejects_credentials_bad_schemes_and_header_injection() {
        let mut invalid = request();
        invalid.url = "https://user:pass@cdn.example/video.mp4".into();
        assert!(invalid.validate().is_err());
        invalid = request();
        invalid.url = "file:///C:/secret.txt".into();
        assert!(invalid.validate().is_err());
        invalid = request();
        invalid.headers[0].value = "ok\r\nX-Evil: yes".into();
        assert!(invalid.validate().is_err());
        invalid = request();
        invalid.headers[0].name = "Authorization".into();
        assert!(invalid.validate().is_err());
    }

    #[test]
    fn fuzzes_random_frame_inputs_without_panics() {
        let mut state = 0x51f1_7e5du32;
        for length in 0..2048usize {
            let mut bytes = vec![0u8; length.min(4096)];
            for byte in &mut bytes {
                state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                *byte = (state >> 24) as u8;
            }
            let _ = serde_json::from_slice::<AddDownloadRequest>(&bytes);
            let _ = read_frame(&mut bytes.as_slice());
        }
    }

    #[test]
    fn caller_allowlist_accepts_chromium_origin_and_firefox_id_only() {
        assert!(is_allowed_caller(&chrome_args()));
        assert!(is_allowed_caller(&[FIREFOX_EXTENSION_ID.into()]));
        assert!(!is_allowed_caller(&[
            "chrome-extension://wrong/".into(),
            FIREFOX_EXTENSION_ID.into()
        ]));
        assert!(!is_allowed_caller(&["chrome-extension://wrong/".into()]));
        assert!(!is_allowed_caller(&["wrong-addon@example".into()]));
    }
}
