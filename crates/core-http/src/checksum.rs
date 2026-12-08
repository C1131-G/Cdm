//! Optional SHA-256 / MD5 verification of a finished file (issue #16).

use std::fs::File;
use std::io::{self, Read};
use std::path::Path;

use md5::Md5;
use sha2::{Digest, Sha256};

/// A checksum the user expects the file to have (lowercase or uppercase hex).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Checksum {
    /// SHA-256, 64 hex digits.
    Sha256(String),
    /// MD5, 32 hex digits.
    Md5(String),
}

impl Checksum {
    /// Parse `sha256:<hex>` or `md5:<hex>`.
    pub fn parse(s: &str) -> Option<Self> {
        let (kind, hex) = s.split_once(':')?;
        let hex = hex.trim().to_ascii_lowercase();
        let digits = |n: usize| hex.len() == n && hex.bytes().all(|b| b.is_ascii_hexdigit());
        match kind.trim().to_ascii_lowercase().as_str() {
            "sha256" if digits(64) => Some(Self::Sha256(hex)),
            "md5" if digits(32) => Some(Self::Md5(hex)),
            _ => None,
        }
    }

    /// Hash `path` and compare. Reads the file once, in blocks.
    pub fn verify(&self, path: &Path) -> io::Result<bool> {
        let actual = match self {
            Self::Sha256(_) => hash::<Sha256>(path)?,
            Self::Md5(_) => hash::<Md5>(path)?,
        };
        let want = match self {
            Self::Sha256(h) | Self::Md5(h) => h.to_ascii_lowercase(),
        };
        Ok(actual == want)
    }
}

/// Lowercase hex SHA-256 of a file.
pub fn sha256_file(path: &Path) -> io::Result<String> {
    hash::<Sha256>(path)
}

fn hash<D: Digest>(path: &Path) -> io::Result<String> {
    let mut f = File::open(path)?;
    let mut h = D::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(h.finalize().iter().map(|b| format!("{b:02x}")).collect())
}
