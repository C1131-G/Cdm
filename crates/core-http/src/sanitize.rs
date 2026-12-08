//! Filename sanitation, collision policy, disk-space checks and Mark-of-the-Web (issue #15).
//!
//! The rule for everything here: a download may only ever write inside the folder the user chose,
//! whatever name or redirect the server sends.

use std::io;
use std::path::{Path, PathBuf};

/// Longest file name we produce, in characters (Windows allows 255 UTF-16 units).
const MAX_NAME: usize = 200;
/// Longest extension kept when truncating.
const MAX_EXT: usize = 20;

const RESERVED: &[&str] = &[
    "CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$", "COM0", "COM1", "COM2", "COM3", "COM4",
    "COM5", "COM6", "COM7", "COM8", "COM9", "LPT0", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6",
    "LPT7", "LPT8", "LPT9",
];

/// Turn a server- or user-supplied name into a single safe path component.
///
/// Strips directories, replaces characters Windows forbids (including `:`, which blocks
/// alternate data streams), neutralises 8.3 aliases (`~1`), removes trailing dots and spaces,
/// prefixes reserved device names and limits the length.
pub fn sanitize_filename(name: &str) -> String {
    let base = name.rsplit(['/', '\\']).next().unwrap_or("");
    let mut out: String = base
        .chars()
        .map(|c| match c {
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' => '_',
            c if (c as u32) < 0x20 || c == '\u{7f}' => '_',
            c => c,
        })
        .collect();
    out = neutralise_short_names(&out);
    let trimmed = out.trim_matches(' ').trim_end_matches(['.', ' ']);
    let mut out = trimmed.to_string();
    if out.is_empty() || out == "." || out == ".." {
        return "download".to_string();
    }
    let stem = out.split('.').next().unwrap_or("").trim_end();
    if RESERVED.iter().any(|r| r.eq_ignore_ascii_case(stem)) {
        out.insert(0, '_');
    }
    truncate_name(&out)
}

/// `PROGRA~1` style aliases can point at other files: break the pattern.
fn neutralise_short_names(s: &str) -> String {
    let chars: Vec<char> = s.chars().collect();
    chars
        .iter()
        .enumerate()
        .map(|(i, &c)| {
            if c == '~' && chars.get(i + 1).is_some_and(char::is_ascii_digit) {
                '_'
            } else {
                c
            }
        })
        .collect()
}

fn truncate_name(name: &str) -> String {
    if name.chars().count() <= MAX_NAME {
        return name.to_string();
    }
    let (stem, ext) = match name.rfind('.') {
        Some(i) if name[i..].chars().count() <= MAX_EXT => (&name[..i], &name[i..]),
        _ => (name, ""),
    };
    let keep = MAX_NAME - ext.chars().count();
    let mut out: String = stem.chars().take(keep).collect();
    out.push_str(ext);
    let trimmed = out.trim_end_matches(['.', ' ']).to_string();
    if trimmed.is_empty() {
        "download".to_string()
    } else {
        trimmed
    }
}

/// What to do when the target file already exists.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Collision {
    /// Return [`TargetError::Exists`] so the UI can ask.
    Ask,
    /// Use `name (1).ext`, `name (2).ext`, ...
    Rename,
    /// Replace the existing file.
    Overwrite,
    /// Do not download.
    Skip,
}

/// Where the file will go.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    /// Write here.
    Path(PathBuf),
    /// Collision policy said to skip.
    Skip,
}

/// Why a target could not be chosen.
#[derive(Debug, thiserror::Error)]
pub enum TargetError {
    /// File exists and the policy is [`Collision::Ask`].
    #[error("{0} already exists")]
    Exists(PathBuf),
    /// The resolved path leaves the download folder (junction, symlink).
    #[error("{0} resolves outside the download folder")]
    Escape(PathBuf),
    /// I/O failure.
    #[error(transparent)]
    Io(#[from] io::Error),
}

/// Choose the final path for `name` inside `dir`, creating `dir` if needed.
///
/// The returned path is built from the canonical folder, so Windows long paths work and a
/// junction in the folder chain cannot redirect the write.
pub fn resolve_target(dir: &Path, name: &str, policy: Collision) -> Result<Target, TargetError> {
    std::fs::create_dir_all(dir)?;
    let root = dir.canonicalize()?;
    let name = sanitize_filename(name);
    let path = root.join(&name);
    if path.exists() {
        ensure_inside(&root, &path)?;
        return match policy {
            Collision::Ask => Err(TargetError::Exists(path)),
            Collision::Overwrite => Ok(Target::Path(path)),
            Collision::Skip => Ok(Target::Skip),
            Collision::Rename => Ok(Target::Path(unique_name(&root, &name))),
        };
    }
    Ok(Target::Path(path))
}

/// Fail unless `path` (after resolving links) is directly inside `root` (already canonical).
pub fn ensure_inside(root: &Path, path: &Path) -> Result<(), TargetError> {
    let real = path.canonicalize()?;
    if real.parent() == Some(root) {
        Ok(())
    } else {
        Err(TargetError::Escape(real))
    }
}

fn unique_name(root: &Path, name: &str) -> PathBuf {
    let (stem, ext) = match name.rfind('.') {
        Some(i) if i > 0 => (&name[..i], &name[i..]),
        _ => (name, ""),
    };
    (1u32..)
        .map(|n| root.join(format!("{stem} ({n}){ext}")))
        .find(|p| !p.exists())
        .expect("an unused name exists")
}

/// Not enough free space.
#[derive(Debug, thiserror::Error)]
pub enum SpaceError {
    /// Needs more than is available.
    #[error("need {needed} bytes but only {available} are free")]
    Insufficient {
        /// Bytes required.
        needed: u64,
        /// Bytes free.
        available: u64,
    },
    /// Could not query the volume.
    #[error(transparent)]
    Io(#[from] io::Error),
}

/// Check that the volume holding `dir` has `needed` free bytes. Call before preallocating.
pub fn check_space(dir: &Path, needed: u64) -> Result<(), SpaceError> {
    let available = fs4::available_space(dir)?;
    if available < needed {
        return Err(SpaceError::Insufficient { needed, available });
    }
    Ok(())
}

/// Mark a finished download as coming from the internet (Windows Mark-of-the-Web).
///
/// Writes the `Zone.Identifier` stream with `ZoneId=3`. On other systems this does nothing.
pub fn write_motw(path: &Path, source_url: &str) -> io::Result<()> {
    #[cfg(windows)]
    {
        let mut stream = path.as_os_str().to_owned();
        stream.push(":Zone.Identifier");
        let host = source_url.replace(['\r', '\n'], "");
        std::fs::write(
            PathBuf::from(stream),
            format!("[ZoneTransfer]\r\nZoneId=3\r\nHostUrl={host}\r\n"),
        )
    }
    #[cfg(not(windows))]
    {
        let _ = (path, source_url);
        Ok(())
    }
}
