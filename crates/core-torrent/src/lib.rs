//! core-torrent: placeholder, implemented in a later milestone.

/// Crate name, used by the smoke test.
pub const CRATE: &str = "core-torrent";

#[cfg(test)]
mod tests {
    #[test]
    fn crate_name_is_set() {
        assert_eq!(super::CRATE, "core-torrent");
    }
}
