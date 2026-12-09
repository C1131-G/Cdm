use std::collections::BTreeMap;

use quick_xml::{events::Event, Reader};
use thiserror::Error;
use url::Url;

const MAX_MANIFEST_BYTES: usize = 8 * 1024 * 1024;
const MAX_SEGMENTS: usize = 100_000;
type SegmentTemplate = (
    String,
    Option<String>,
    Option<String>,
    Option<u64>,
    Option<u64>,
);

#[derive(Debug, Error)]
pub enum MediaError {
    #[error("invalid media manifest: {0}")]
    Invalid(String),
    #[error("protected media is not supported")]
    Drm,
    #[error("unsupported media encryption")]
    UnsupportedEncryption,
    #[error("media URL must use HTTP or HTTPS")]
    UnsafeUrl,
    #[error("media manifest exceeds safety limits")]
    Limit,
}

#[derive(Debug, Clone, PartialEq)]
pub struct MediaSegment {
    pub url: Url,
    pub duration_seconds: Option<f64>,
    pub byte_range: Option<(u64, u64)>,
    pub init: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct HlsVariant {
    pub url: Url,
    pub bandwidth: Option<u64>,
    pub resolution: Option<(u32, u32)>,
    pub codecs: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HlsKey {
    pub url: Url,
    pub iv: Option<[u8; 16]>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct HlsManifest {
    pub variants: Vec<HlsVariant>,
    pub segments: Vec<MediaSegment>,
    pub key: Option<HlsKey>,
    pub end_list: bool,
    pub media_sequence: u64,
}

fn checked_url(base: &Url, value: &str) -> Result<Url, MediaError> {
    let url = base
        .join(value)
        .map_err(|e| MediaError::Invalid(e.to_string()))?;
    if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
        return Err(MediaError::UnsafeUrl);
    }
    Ok(url)
}

fn attributes(value: &str) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let mut key = String::new();
    let mut val = String::new();
    let mut in_key = true;
    let mut quoted = false;
    for c in value.chars().chain(std::iter::once(',')) {
        match c {
            '"' => quoted = !quoted,
            '=' if !quoted && in_key => in_key = false,
            ',' if !quoted => {
                if !key.is_empty() {
                    out.insert(
                        key.trim().to_ascii_uppercase(),
                        val.trim().trim_matches('"').to_owned(),
                    );
                }
                key.clear();
                val.clear();
                in_key = true;
            }
            _ if in_key => key.push(c),
            _ => val.push(c),
        }
    }
    out
}

fn parse_iv(value: &str) -> Result<[u8; 16], MediaError> {
    let digits = value
        .strip_prefix("0x")
        .or_else(|| value.strip_prefix("0X"))
        .ok_or_else(|| MediaError::Invalid("AES IV must be hexadecimal".into()))?;
    if digits.len() > 32 || digits.is_empty() {
        return Err(MediaError::Invalid("invalid AES IV".into()));
    }
    let padded = format!("{:0>32}", digits);
    let mut iv = [0u8; 16];
    for (i, slot) in iv.iter_mut().enumerate() {
        *slot = u8::from_str_radix(&padded[i * 2..i * 2 + 2], 16)
            .map_err(|_| MediaError::Invalid("invalid AES IV".into()))?;
    }
    Ok(iv)
}

pub fn parse_hls(text: &str, base: &Url) -> Result<HlsManifest, MediaError> {
    if text.len() > MAX_MANIFEST_BYTES {
        return Err(MediaError::Limit);
    }
    if !text
        .lines()
        .next()
        .unwrap_or_default()
        .trim_start_matches('\u{feff}')
        .starts_with("#EXTM3U")
    {
        return Err(MediaError::Invalid("missing EXTM3U header".into()));
    }
    let mut result = HlsManifest {
        variants: Vec::new(),
        segments: Vec::new(),
        key: None,
        end_list: false,
        media_sequence: 0,
    };
    let mut next_variant: Option<BTreeMap<String, String>> = None;
    let mut duration = None;
    let mut byte_range = None;
    let mut key_uri: Option<Url> = None;
    let mut key_iv = None;
    let mut offset = 0u64;
    let mut current_map: Option<Url> = None;
    for raw in text.lines().skip(1) {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(attrs) = line.strip_prefix("#EXT-X-STREAM-INF:") {
            next_variant = Some(attributes(attrs));
            continue;
        }
        if let Some(attrs) = line.strip_prefix("#EXT-X-KEY:") {
            let attrs = attributes(attrs);
            let method = attrs.get("METHOD").map(String::as_str).unwrap_or("NONE");
            match method {
                "NONE" => {
                    key_uri = None;
                    key_iv = None;
                    result.key = None;
                }
                "AES-128" => {
                    if attrs.get("KEYFORMAT").is_some_and(|v| v != "identity") {
                        return Err(MediaError::Drm);
                    }
                    let uri = attrs
                        .get("URI")
                        .ok_or_else(|| MediaError::Invalid("AES-128 key URI missing".into()))?;
                    key_uri = Some(checked_url(base, uri)?);
                    key_iv = attrs.get("IV").map(|v| parse_iv(v)).transpose()?;
                }
                _ => return Err(MediaError::Drm),
            }
            continue;
        }
        if let Some(attrs) = line.strip_prefix("#EXT-X-MAP:") {
            let attrs = attributes(attrs);
            let uri = attrs
                .get("URI")
                .ok_or_else(|| MediaError::Invalid("initialization segment URI missing".into()))?;
            let map = checked_url(base, uri)?;
            if current_map.as_ref() != Some(&map) {
                result.segments.push(MediaSegment {
                    url: map.clone(),
                    duration_seconds: None,
                    byte_range: None,
                    init: true,
                });
                current_map = Some(map);
            }
            continue;
        }
        if let Some(v) = line.strip_prefix("#EXT-X-MEDIA-SEQUENCE:") {
            result.media_sequence = v
                .parse()
                .map_err(|_| MediaError::Invalid("invalid media sequence".into()))?;
            continue;
        }
        if line.starts_with("#EXT-X-SESSION-KEY:") {
            return Err(MediaError::Drm);
        }
        if line.starts_with("#EXT-X-DRM") {
            return Err(MediaError::Drm);
        }
        if let Some(v) = line.strip_prefix("#EXTINF:") {
            duration = v
                .split(',')
                .next()
                .and_then(|s| s.parse::<f64>().ok())
                .filter(|v| v.is_finite() && *v >= 0.0);
            continue;
        }
        if let Some(v) = line.strip_prefix("#EXT-X-BYTERANGE:") {
            let (len, start) = v.split_once('@').map_or((v, None), |(a, b)| (a, Some(b)));
            let len: u64 = len
                .parse()
                .map_err(|_| MediaError::Invalid("bad byte range".into()))?;
            let start: u64 = start
                .map(str::parse)
                .transpose()
                .map_err(|_| MediaError::Invalid("bad byte range offset".into()))?
                .unwrap_or(offset);
            let end = start.checked_add(len).ok_or(MediaError::Limit)?;
            byte_range = Some((start, end));
            offset = end;
            continue;
        }
        if line == "#EXT-X-ENDLIST" {
            result.end_list = true;
            continue;
        }
        if line.starts_with('#') {
            continue;
        }
        let url = checked_url(base, line)?;
        if let Some(attrs) = next_variant.take() {
            result.variants.push(HlsVariant {
                url,
                bandwidth: attrs.get("BANDWIDTH").and_then(|s| s.parse().ok()),
                resolution: attrs.get("RESOLUTION").and_then(|s| {
                    let (w, h) = s.split_once('x')?;
                    Some((w.parse().ok()?, h.parse().ok()?))
                }),
                codecs: attrs.get("CODECS").cloned(),
            });
        } else {
            if result.segments.len() >= MAX_SEGMENTS {
                return Err(MediaError::Limit);
            }
            result.segments.push(MediaSegment {
                url,
                duration_seconds: duration.take(),
                byte_range: byte_range.take(),
                init: false,
            });
            if let Some(uri) = &key_uri {
                result.key = Some(HlsKey {
                    url: uri.clone(),
                    iv: key_iv,
                });
            }
        }
    }
    if !result.segments.is_empty() && !result.end_list {
        return Err(MediaError::Invalid(
            "live HLS playlists are not supported".into(),
        ));
    }
    Ok(result)
}

#[derive(Debug, Clone, PartialEq)]
pub struct DashManifest {
    pub segments: Vec<MediaSegment>,
    pub duration_seconds: Option<f64>,
    pub representation_id: Option<String>,
    pub mime_type: Option<String>,
}

fn attr(e: &quick_xml::events::BytesStart<'_>, name: &[u8]) -> Option<String> {
    e.attributes()
        .with_checks(true)
        .flatten()
        .find(|a| a.key.as_ref() == name)
        .and_then(|a| String::from_utf8(a.value.into_owned()).ok())
}

/// Parse a selected DASH representation. Supports SegmentTemplate with duration or timeline and
/// SegmentList. MPD expansion is bounded to avoid repeat-count and XML resource exhaustion.
pub fn parse_dash(
    text: &str,
    base: &Url,
    selected_representation: Option<&str>,
) -> Result<DashManifest, MediaError> {
    if text.len() > MAX_MANIFEST_BYTES {
        return Err(MediaError::Limit);
    }
    let mut reader = Reader::from_str(text);
    reader.config_mut().trim_text(true);
    let mut rep_id = None;
    let mut active_representation = true;
    let mut mime = None;
    let mut mpd_duration = None;
    let mut templ: Option<SegmentTemplate> = None;
    let mut media_urls = Vec::new();
    let mut initialization = None;
    let mut in_timeline = false;
    let mut timeline_entries: Vec<(u64, i64, i32)> = Vec::new();
    let mut timescale = 1u64;
    loop {
        match reader
            .read_event()
            .map_err(|e| MediaError::Invalid(e.to_string()))?
        {
            Event::Start(e) | Event::Empty(e) => match e.name().as_ref() {
                b"MPD" => {
                    if let Some(v) = attr(&e, b"type") {
                        if v == "dynamic" {
                            return Err(MediaError::Invalid(
                                "live DASH is not supported yet".into(),
                            ));
                        }
                    }
                    mpd_duration =
                        attr(&e, b"mediaPresentationDuration").and_then(|v| parse_iso_duration(&v));
                }
                b"ContentProtection" => return Err(MediaError::Drm),
                b"Representation" => {
                    let id = attr(&e, b"id");
                    active_representation = match selected_representation {
                        Some(want) => id.as_deref() == Some(want),
                        None => rep_id.is_none(),
                    };
                    if active_representation {
                        rep_id = id;
                        mime = attr(&e, b"mimeType").or_else(|| attr(&e, b"contentType"));
                        if let Some((_, _, id_slot, _, _)) = templ.as_mut() {
                            if id_slot.is_none() {
                                *id_slot = rep_id.clone();
                            }
                        }
                    }
                }
                b"SegmentTemplate" if active_representation => {
                    timescale = attr(&e, b"timescale")
                        .and_then(|v| v.parse().ok())
                        .unwrap_or(1)
                        .max(1);
                    templ = Some((
                        attr(&e, b"media").ok_or_else(|| {
                            MediaError::Invalid("SegmentTemplate media is missing".into())
                        })?,
                        attr(&e, b"initialization"),
                        rep_id.clone(),
                        attr(&e, b"duration").and_then(|v| v.parse().ok()),
                        attr(&e, b"startNumber").and_then(|v| v.parse().ok()),
                    ));
                }
                b"SegmentTimeline" if active_representation => {
                    in_timeline = true;
                }
                b"S" if in_timeline && active_representation => {
                    let d = attr(&e, b"d")
                        .and_then(|v| v.parse::<u64>().ok())
                        .ok_or_else(|| MediaError::Invalid("timeline duration missing".into()))?;
                    let t = attr(&e, b"t").and_then(|v| v.parse().ok()).unwrap_or(0);
                    let r = attr(&e, b"r")
                        .and_then(|v| v.parse::<i32>().ok())
                        .unwrap_or(0);
                    if r < -1 {
                        return Err(MediaError::Invalid("invalid timeline repeat".into()));
                    }
                    timeline_entries.push((d, t, r));
                }
                b"SegmentURL" if active_representation => {
                    if let Some(media) = attr(&e, b"media") {
                        media_urls.push(media);
                    }
                }
                b"Initialization" if active_representation => {
                    initialization = attr(&e, b"sourceURL")
                }
                _ => {}
            },
            Event::End(e) if e.name().as_ref() == b"SegmentTimeline" => in_timeline = false,
            Event::Eof => break,
            _ => {}
        }
    }
    let mut segments = Vec::new();
    if let Some((media, init, id, duration, start_num)) = templ {
        if let Some(init) = init {
            segments.push(MediaSegment {
                url: checked_url(
                    base,
                    &init.replace("$RepresentationID$", id.as_deref().unwrap_or("")),
                )?,
                duration_seconds: None,
                byte_range: None,
                init: true,
            });
        }
        let mut number = start_num.unwrap_or(1);
        let mut next_time = 0u64;
        let timeline: Vec<(u64, u64)> = if !timeline_entries.is_empty() {
            let mut out = Vec::new();
            for (d, t, r) in timeline_entries {
                let from = if t > 0 { t as u64 } else { next_time };
                let repeat = if r == -1 {
                    mpd_duration
                        .map(|seconds| {
                            ((seconds * timescale as f64 / d as f64).ceil() as usize)
                                .saturating_sub(out.len())
                        })
                        .unwrap_or(0)
                } else {
                    r as usize + 1
                };
                if repeat > MAX_SEGMENTS || out.len().saturating_add(repeat) > MAX_SEGMENTS {
                    return Err(MediaError::Limit);
                }
                for i in 0..repeat {
                    out.push((from.saturating_add(i as u64 * d), d));
                }
                next_time = from.saturating_add(repeat as u64 * d);
            }
            out
        } else if let (Some(d), Some(total)) = (duration, mpd_duration) {
            let count = (total * timescale as f64 / d as f64).ceil() as usize;
            if count > MAX_SEGMENTS {
                return Err(MediaError::Limit);
            }
            (0..count).map(|i| (i as u64 * d, d)).collect()
        } else {
            Vec::new()
        };
        for (time, d) in timeline {
            let path = expand_template(&media, id.as_deref().unwrap_or(""), number, time);
            segments.push(MediaSegment {
                url: checked_url(base, &path)?,
                duration_seconds: Some(d as f64 / timescale as f64),
                byte_range: None,
                init: false,
            });
            number = number.saturating_add(1);
        }
    } else {
        if let Some(init) = initialization {
            segments.push(MediaSegment {
                url: checked_url(base, &init)?,
                duration_seconds: None,
                byte_range: None,
                init: true,
            });
        }
        if media_urls.len() > MAX_SEGMENTS {
            return Err(MediaError::Limit);
        }
        segments.extend(
            media_urls
                .iter()
                .map(|v| {
                    checked_url(base, v).map(|url| MediaSegment {
                        url,
                        duration_seconds: None,
                        byte_range: None,
                        init: false,
                    })
                })
                .collect::<Result<Vec<_>, _>>()?,
        );
    }
    if segments.is_empty() {
        return Err(MediaError::Invalid(
            "no segments for selected representation".into(),
        ));
    }
    Ok(DashManifest {
        segments,
        duration_seconds: mpd_duration,
        representation_id: rep_id,
        mime_type: mime,
    })
}

fn expand_template(template: &str, representation: &str, number: u64, time: u64) -> String {
    let mut out = String::new();
    let mut rest = template;
    while let Some(start) = rest.find('$') {
        out.push_str(&rest[..start]);
        rest = &rest[start + 1..];
        if let Some(literal) = rest.strip_prefix('$') {
            out.push('$');
            rest = literal;
            continue;
        }
        let Some(end) = rest.find('$') else {
            out.push('$');
            out.push_str(rest);
            return out;
        };
        let token = &rest[..end];
        rest = &rest[end + 1..];
        let replacement = if token == "RepresentationID" {
            representation.to_owned()
        } else if token == "Number" {
            number.to_string()
        } else if token == "Time" {
            time.to_string()
        } else if let Some(spec) = token
            .strip_prefix("Number%0")
            .and_then(|s| s.strip_suffix('d'))
        {
            spec.parse::<usize>()
                .ok()
                .filter(|w| *w <= 20)
                .map(|w| format!("{number:0w$}"))
                .unwrap_or_else(|| format!("${token}$"))
        } else {
            format!("${token}$")
        };
        out.push_str(&replacement);
    }
    out.push_str(rest);
    out
}

fn parse_iso_duration(value: &str) -> Option<f64> {
    let value = value.strip_prefix("PT")?;
    let mut n = String::new();
    let mut sum = 0.0;
    for c in value.chars() {
        if c.is_ascii_digit() || c == '.' {
            n.push(c);
        } else {
            let v: f64 = n.parse().ok()?;
            sum += v * match c {
                'H' => 3600.0,
                'M' => 60.0,
                'S' => 1.0,
                _ => return None,
            };
            n.clear();
        }
    }
    Some(sum)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn base() -> Url {
        Url::parse("https://media.example/path/master.m3u8").unwrap()
    }
    #[test]
    fn parses_hls_master_and_media_and_clear_aes128() {
        let master=parse_hls("#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=800000,RESOLUTION=1280x720,CODECS=\"avc1\"\n720/index.m3u8",&base()).unwrap();
        assert_eq!(master.variants[0].resolution, Some((1280, 720)));
        let media=parse_hls("#EXTM3U\n#EXT-X-KEY:METHOD=AES-128,URI=\"key.bin\",IV=0x1\n#EXTINF:6,\nseg.ts\n#EXT-X-ENDLIST",&base()).unwrap();
        assert_eq!(media.segments.len(), 1);
        assert_eq!(media.key.unwrap().iv.unwrap()[15], 1);
    }
    #[test]
    fn rejects_drm_and_unsafe_urls() {
        assert!(matches!(
            parse_hls(
                "#EXTM3U\n#EXT-X-KEY:METHOD=SAMPLE-AES,URI=key\nseg",
                &base()
            ),
            Err(MediaError::Drm)
        ));
        assert!(matches!(
            parse_hls("#EXTM3U\nfile:///secret", &base()),
            Err(MediaError::UnsafeUrl)
        ));
    }
    #[test]
    fn parses_dash_segment_template_timeline() {
        let mpd="<MPD mediaPresentationDuration=\"PT6S\"><Period><AdaptationSet><Representation id=\"v1\" mimeType=\"video/mp4\"><SegmentTemplate timescale=\"1\" initialization=\"init-$RepresentationID$.mp4\" media=\"$Number%03d$.m4s\" startNumber=\"1\"><SegmentTimeline><S d=\"2\" r=\"2\"/></SegmentTimeline></SegmentTemplate></Representation><Representation id=\"v2\"><SegmentTemplate timescale=\"1\" media=\"wrong-$Number$.m4s\" duration=\"2\"/></Representation></AdaptationSet></Period></MPD>";
        let parsed = parse_dash(mpd, &base(), None).unwrap();
        assert_eq!(parsed.segments.len(), 4);
        assert!(parsed.segments[0].init);
        assert!(parsed.segments[1].url.path().ends_with("001.m4s"));
    }
    #[test]
    fn rejects_dash_content_protection() {
        assert!(matches!(
            parse_dash("<MPD><ContentProtection/></MPD>", &base(), None),
            Err(MediaError::Drm)
        ));
    }
}
