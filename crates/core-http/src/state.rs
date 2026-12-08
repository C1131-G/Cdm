//! Persisted download state (issue #10): which ranges are done, and how to tell if the file changed.
//!
//! The state file is replaced atomically (write a temp file, flush it, rename), so a crash leaves
//! either the old state or the new one, never half of each. The URL is deliberately not stored:
//! it may carry tokens, and the caller supplies it again on resume.

use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

const VERSION: u32 = 1;

/// One saved range. It is finished when `pos == end`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedRange {
    /// First byte.
    pub start: u64,
    /// One past the last byte.
    pub end: u64,
    /// Next byte to download.
    pub pos: u64,
}

/// Everything needed to continue a download.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedState {
    /// Format version.
    pub version: u32,
    /// Total size of the file.
    pub size: u64,
    /// `ETag` seen when the download started.
    pub etag: Option<String>,
    /// `Last-Modified` seen when the download started.
    pub last_modified: Option<String>,
    /// Ranges ordered by start, tiling `[0, size)`.
    pub ranges: Vec<SavedRange>,
}

/// Why a state file could not be used.
#[derive(Debug, PartialEq, Eq)]
pub enum LoadError {
    /// No state file.
    Missing,
    /// Unreadable, malformed, wrong version or inconsistent: start over safely.
    Corrupt(String),
}

impl SavedState {
    /// Fresh state for a file with `size` bytes and nothing downloaded.
    pub fn new(size: u64, etag: Option<String>, last_modified: Option<String>) -> Self {
        Self {
            version: VERSION,
            size,
            etag,
            last_modified,
            ranges: Vec::new(),
        }
    }

    /// True if `etag` and `last_modified` still match what was saved. A missing validator on both
    /// sides counts as unchanged only when the size matches too (checked by the caller).
    pub fn same_file(&self, etag: &Option<String>, last_modified: &Option<String>) -> bool {
        self.etag == *etag && self.last_modified == *last_modified
    }

    /// The saved ranges as `(start, end, pos)` triples.
    pub fn triples(&self) -> Vec<(u64, u64, u64)> {
        self.ranges
            .iter()
            .map(|r| (r.start, r.end, r.pos))
            .collect()
    }

    fn is_consistent(&self) -> bool {
        crate::planner::Planner::restore(self.size, &self.triples()).is_some()
    }
}

/// Path of the state file that belongs to a part file.
pub fn state_path(part: &Path) -> PathBuf {
    let mut p = part.as_os_str().to_owned();
    p.push(".state");
    PathBuf::from(p)
}

/// Write `state` to `path` atomically.
pub fn save(path: &Path, state: &SavedState) -> io::Result<()> {
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    let bytes = serde_json::to_vec(state).map_err(io::Error::other)?;
    {
        let mut f = File::create(&tmp)?;
        f.write_all(&bytes)?;
        f.sync_all()?;
    }
    fs::rename(&tmp, path)
}

/// Read and validate a state file.
pub fn load(path: &Path) -> Result<SavedState, LoadError> {
    let bytes = match fs::read(path) {
        Ok(b) => b,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Err(LoadError::Missing),
        Err(e) => return Err(LoadError::Corrupt(e.to_string())),
    };
    let state: SavedState =
        serde_json::from_slice(&bytes).map_err(|e| LoadError::Corrupt(e.to_string()))?;
    if state.version != VERSION {
        return Err(LoadError::Corrupt(format!("version {}", state.version)));
    }
    if !state.is_consistent() {
        return Err(LoadError::Corrupt("ranges do not tile the file".into()));
    }
    Ok(state)
}
