//! Desktop app entry point. The GPUI window arrives in M4 (issue #24).
//! `gpuikit` is pinned in the workspace manifest so the version is fixed from day one.

fn main() {
    println!("cdm {}", env!("CARGO_PKG_VERSION"));
}
