//! Filename sanitation, collisions, disk space, Mark-of-the-Web (issue #15).

use core_http::sanitize::{
    check_space, resolve_target, sanitize_filename, Collision, SpaceError, Target, TargetError,
};
use proptest::prelude::*;
use std::path::Path;

fn tmp() -> tempfile::TempDir {
    tempfile::tempdir().unwrap()
}

#[test]
fn strips_directories_and_traversal() {
    assert_eq!(sanitize_filename("..\\..\\evil.exe"), "evil.exe");
    assert_eq!(sanitize_filename("../../etc/passwd"), "passwd");
    assert_eq!(sanitize_filename("C:\\Windows\\system32\\x.dll"), "x.dll");
    assert_eq!(sanitize_filename(".."), "download");
    assert_eq!(sanitize_filename("."), "download");
    assert_eq!(sanitize_filename(""), "download");
    assert_eq!(sanitize_filename("dir/"), "download");
}

#[test]
fn replaces_forbidden_characters_and_blocks_streams() {
    assert_eq!(
        sanitize_filename("a<b>c:d\"e|f?g*h.txt"),
        "a_b_c_d_e_f_g_h.txt"
    );
    assert_eq!(sanitize_filename("file.txt::$DATA"), "file.txt__$DATA");
    assert_eq!(sanitize_filename("tab\there\u{7f}"), "tab_here_");
}

#[test]
fn trailing_dots_and_spaces_are_removed() {
    assert_eq!(sanitize_filename("report. . "), "report");
    assert_eq!(sanitize_filename("  lead.txt"), "lead.txt");
}

#[test]
fn reserved_device_names_are_prefixed() {
    assert_eq!(sanitize_filename("CON"), "_CON");
    assert_eq!(sanitize_filename("nul.txt"), "_nul.txt");
    assert_eq!(sanitize_filename("Com1.tar.gz"), "_Com1.tar.gz");
    assert_eq!(sanitize_filename("CONSOLE.txt"), "CONSOLE.txt");
}

#[test]
fn short_name_aliases_are_neutralised() {
    assert_eq!(sanitize_filename("PROGRA~1"), "PROGRA_1");
    assert_eq!(sanitize_filename("a~b"), "a~b");
}

#[test]
fn unicode_is_kept_and_long_names_keep_their_extension() {
    assert_eq!(
        sanitize_filename("naïve—файл 日本.txt"),
        "naïve—файл 日本.txt"
    );
    let long = format!("{}.tar.gz", "x".repeat(400));
    let out = sanitize_filename(&long);
    assert!(out.chars().count() <= 200, "{}", out.len());
    assert!(out.ends_with(".gz"));
}

proptest! {
    /// No input, however hostile, yields anything but one plain file name.
    #[test]
    fn any_name_becomes_one_safe_component(name in "\\PC{0,300}") {
        let out = sanitize_filename(&name);
        prop_assert!(!out.is_empty());
        prop_assert!(out.chars().count() <= 255);
        prop_assert!(!out.contains(['/', '\\', ':', '<', '>', '"', '|', '?', '*']));
        prop_assert!(!out.chars().any(|c| (c as u32) < 0x20));
        prop_assert!(!out.ends_with('.') && !out.ends_with(' '));
        prop_assert!(out != "." && out != "..");
        let stem = out.split('.').next().unwrap();
        for r in ["CON", "PRN", "AUX", "NUL", "COM1", "LPT1"] {
            prop_assert!(!stem.eq_ignore_ascii_case(r), "{out}");
        }
    }

    /// Fuzz: the resolved path is always a direct child of the chosen folder.
    #[test]
    fn nothing_is_written_outside_the_target_folder(name in "\\PC{0,80}") {
        let dir = tmp();
        let root = dir.path().canonicalize().unwrap();
        let hostile = format!("..\\..\\{name}/../{name}");
        for input in [name.as_str(), hostile.as_str()] {
            match resolve_target(dir.path(), input, Collision::Rename).unwrap() {
                Target::Path(p) => prop_assert_eq!(p.parent(), Some(root.as_path())),
                Target::Skip => prop_assert!(false),
            }
        }
    }
}

#[test]
fn collision_policies() {
    let dir = tmp();
    let existing = dir.path().join("a.txt");
    std::fs::write(&existing, b"old").unwrap();
    let root = dir.path().canonicalize().unwrap();

    assert!(matches!(
        resolve_target(dir.path(), "a.txt", Collision::Ask),
        Err(TargetError::Exists(_))
    ));
    assert_eq!(
        resolve_target(dir.path(), "a.txt", Collision::Overwrite).unwrap(),
        Target::Path(root.join("a.txt"))
    );
    assert_eq!(
        resolve_target(dir.path(), "a.txt", Collision::Skip).unwrap(),
        Target::Skip
    );
    assert_eq!(
        resolve_target(dir.path(), "a.txt", Collision::Rename).unwrap(),
        Target::Path(root.join("a (1).txt"))
    );
    std::fs::write(dir.path().join("a (1).txt"), b"x").unwrap();
    assert_eq!(
        resolve_target(dir.path(), "a.txt", Collision::Rename).unwrap(),
        Target::Path(root.join("a (2).txt"))
    );
    // no collision: the plain path
    assert_eq!(
        resolve_target(dir.path(), "new.bin", Collision::Ask).unwrap(),
        Target::Path(root.join("new.bin"))
    );
}

#[test]
fn creates_missing_target_folder_including_long_paths() {
    let dir = tmp();
    let deep = dir
        .path()
        .join("a".repeat(120))
        .join("b".repeat(120))
        .join("c".repeat(60));
    let t = resolve_target(&deep, &"n".repeat(180), Collision::Ask).unwrap();
    let Target::Path(p) = t else { panic!() };
    std::fs::write(&p, b"ok").unwrap();
    assert_eq!(std::fs::read(&p).unwrap(), b"ok");
    assert!(p.as_os_str().len() > 300, "path is longer than MAX_PATH");
}

#[cfg(windows)]
#[test]
fn junction_cannot_redirect_the_write_outside() {
    let dir = tmp();
    let outside = tmp();
    let link = dir.path().join("inner");
    let ok = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(&link)
        .arg(outside.path())
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false);
    if !ok {
        eprintln!("skipped: could not create a junction here");
        return;
    }
    let r = resolve_target(dir.path(), "inner", Collision::Overwrite);
    assert!(matches!(r, Err(TargetError::Escape(_))), "{r:?}");
}

#[test]
fn space_check() {
    let dir = tmp();
    check_space(dir.path(), 1).unwrap();
    match check_space(dir.path(), u64::MAX) {
        Err(SpaceError::Insufficient { needed, available }) => {
            assert_eq!(needed, u64::MAX);
            assert!(available < needed);
        }
        other => panic!("{other:?}"),
    }
}

#[cfg(windows)]
#[test]
fn mark_of_the_web_is_written() {
    let dir = tmp();
    let f = dir.path().join("x.bin");
    std::fs::write(&f, b"data").unwrap();
    core_http::sanitize::write_motw(&f, "https://example.com/x.bin").unwrap();
    let mut stream = f.as_os_str().to_owned();
    stream.push(":Zone.Identifier");
    let text = std::fs::read_to_string(Path::new(&stream)).unwrap();
    assert!(text.contains("ZoneId=3"), "{text}");
    assert!(text.contains("HostUrl=https://example.com/x.bin"));
    assert_eq!(std::fs::read(&f).unwrap(), b"data", "main stream untouched");
}
