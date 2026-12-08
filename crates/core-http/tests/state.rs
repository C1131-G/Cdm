//! Persisted state, planner restore and checksums (issues #10 and #16).

use core_http::checksum::{sha256_file, Checksum};
use core_http::planner::{Planner, RangeState, MIN_SPLIT};
use core_http::state::{load, save, state_path, LoadError, SavedRange, SavedState};

fn sample() -> SavedState {
    let mut s = SavedState::new(3 * MIN_SPLIT, Some("\"v1\"".into()), None);
    s.ranges = vec![
        SavedRange {
            start: 0,
            end: MIN_SPLIT,
            pos: MIN_SPLIT,
        },
        SavedRange {
            start: MIN_SPLIT,
            end: 3 * MIN_SPLIT,
            pos: MIN_SPLIT + 10,
        },
    ];
    s
}

#[test]
fn state_round_trips_and_leaves_no_temp_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = state_path(&dir.path().join("f.part"));
    let s = sample();
    save(&path, &s).unwrap();
    assert_eq!(load(&path).unwrap(), s);
    save(&path, &s).unwrap(); // replace works
    let names: Vec<_> = std::fs::read_dir(dir.path())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
        .collect();
    assert_eq!(names, vec!["f.part.state"], "no .tmp left behind");
}

#[test]
fn missing_and_corrupt_state_are_reported() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("x.state");
    assert_eq!(load(&path), Err(LoadError::Missing));

    std::fs::write(&path, b"{ not json").unwrap();
    assert!(matches!(load(&path), Err(LoadError::Corrupt(_))));

    std::fs::write(&path, b"").unwrap();
    assert!(matches!(load(&path), Err(LoadError::Corrupt(_))));

    let mut bad = sample();
    bad.ranges[1].start += 1; // gap
    save(&path, &bad).unwrap();
    assert!(matches!(load(&path), Err(LoadError::Corrupt(_))));

    let mut bad = sample();
    bad.version = 99;
    save(&path, &bad).unwrap();
    assert!(matches!(load(&path), Err(LoadError::Corrupt(_))));

    let mut bad = sample();
    bad.ranges[0].pos = bad.ranges[0].end + 1; // pos past end
    save(&path, &bad).unwrap();
    assert!(matches!(load(&path), Err(LoadError::Corrupt(_))));
}

#[test]
fn validators_are_compared() {
    let s = sample();
    assert!(s.same_file(&Some("\"v1\"".into()), &None));
    assert!(!s.same_file(&Some("\"v2\"".into()), &None));
    assert!(!s.same_file(&Some("\"v1\"".into()), &Some("Mon".into())));
}

#[test]
fn planner_restores_done_and_partial_ranges() {
    let s = sample();
    let mut p = Planner::restore(s.size, &s.triples()).unwrap();
    p.check();
    assert_eq!(p.ranges()[0].state, RangeState::Done);
    assert_eq!(p.remaining(), 2 * MIN_SPLIT - 10);
    let w = p.next_work().unwrap();
    assert_eq!(w.start, MIN_SPLIT + 10, "resumes where it stopped");
}

#[test]
fn planner_restore_rejects_bad_input() {
    assert!(
        Planner::restore(100, &[(0, 50, 0)]).is_none(),
        "does not reach size"
    );
    assert!(
        Planner::restore(100, &[(0, 50, 0), (60, 100, 60)]).is_none(),
        "gap"
    );
    assert!(
        Planner::restore(100, &[(0, 0, 0), (0, 100, 0)]).is_none(),
        "empty range"
    );
    assert!(
        Planner::restore(100, &[(0, 100, 101)]).is_none(),
        "pos past end"
    );
    assert!(Planner::restore(100, &[(0, 100, 0)]).is_some());
    assert!(Planner::restore(0, &[]).is_some());
}

#[test]
fn checksums_verify_and_parse() {
    let dir = tempfile::tempdir().unwrap();
    let f = dir.path().join("a.bin");
    std::fs::write(&f, b"abc").unwrap();
    let sha = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
    let md5 = "900150983cd24fb0d6963f7d28e17f72";
    assert_eq!(sha256_file(&f).unwrap(), sha);
    assert!(Checksum::parse(&format!("sha256:{sha}"))
        .unwrap()
        .verify(&f)
        .unwrap());
    assert!(Checksum::parse(&format!("MD5:{}", md5.to_uppercase()))
        .unwrap()
        .verify(&f)
        .unwrap());
    let wrong = Checksum::parse(&format!("sha256:{}", "0".repeat(64))).unwrap();
    assert!(!wrong.verify(&f).unwrap());
    assert!(Checksum::parse("sha256:abc").is_none());
    assert!(Checksum::parse("crc32:00000000").is_none());
    assert!(Checksum::parse("nonsense").is_none());
    assert!(wrong.verify(&dir.path().join("missing")).is_err());
}
