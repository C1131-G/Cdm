//! core-types: placeholder, implemented in a later milestone.

/// Crate name, used by the smoke test.
pub const CRATE: &str = "core-types";

#[cfg(test)]
mod tests {
    #[test]
    fn crate_name_is_set() {
        assert_eq!(super::CRATE, "core-types");
    }
}

#[cfg(test)]
mod deliberate_failure {
    #[test]
    fn ci_must_fail_on_this() {
        panic!("deliberate failing test to prove CI is red");
    }
}
