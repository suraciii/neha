use std::collections::BTreeMap;
use std::fs;
use std::path::{Component, Path, PathBuf};

use proptest::prelude::*;

use super::{
    FORMAT, MANIFEST, Manifest, ManifestFile, P2P_KEY_PATH, P2P_PORT_PATH, P2P_PROFILE_PATH,
    RELAY_KEY_PATH, RELAY_TOKEN_PATH, SnapshotScan, absolute_normalized, compare_files,
    device_owned_file, host_database_relative, listed_files, paths_overlap,
    transient_restored_file, validate_manifest, validate_relative_path, worker_token_path,
};

fn valid_sha256() -> String {
    "a".repeat(64)
}

fn manifest_file(path: &str) -> ManifestFile {
    ManifestFile {
        path: path.to_owned(),
        size: 16,
        sha256: valid_sha256(),
        mode: Some(0o600),
    }
}

fn valid_manifest() -> Manifest {
    Manifest {
        format: FORMAT.to_owned(),
        created_at: "2026-12-25T00:00:00Z".to_owned(),
        source: "/var/lib/neha".to_owned(),
        files: vec![
            manifest_file(&host_database_relative()),
            manifest_file("spaces/space-1/db/neha.sqlite3"),
        ],
        neha_version: Some("2026.12.1".to_owned()),
        host_schema_version: Some(1),
        space_schema_version: Some(1),
        space_count: Some(1),
        skipped: vec![RELAY_KEY_PATH.to_owned()],
    }
}

#[test]
fn validate_manifest_accepts_valid_manifest_and_rejects_broken_fields() {
    assert!(validate_manifest(&valid_manifest()).is_ok());

    let mut bad_format = valid_manifest();
    bad_format.format = "neha-deployment-backup/99".to_owned();
    assert!(validate_manifest(&bad_format).is_err());

    let mut empty_source = valid_manifest();
    empty_source.source = "   ".to_owned();
    assert!(validate_manifest(&empty_source).is_err());

    let mut bad_timestamp = valid_manifest();
    bad_timestamp.created_at = "not-a-timestamp".to_owned();
    assert!(validate_manifest(&bad_timestamp).is_err());

    let mut missing_host_db = valid_manifest();
    missing_host_db
        .files
        .retain(|file| file.path != host_database_relative());
    assert!(validate_manifest(&missing_host_db).is_err());

    let mut short_sha = valid_manifest();
    short_sha.files[0].sha256 = "abcd".to_owned();
    assert!(validate_manifest(&short_sha).is_err());

    let mut non_hex_sha = valid_manifest();
    non_hex_sha.files[0].sha256 = "g".repeat(64);
    assert!(validate_manifest(&non_hex_sha).is_err());

    let mut bad_mode = valid_manifest();
    bad_mode.files[0].mode = Some(0o4755);
    assert!(validate_manifest(&bad_mode).is_err());

    let mut max_mode = valid_manifest();
    max_mode.files[0].mode = Some(0o777);
    max_mode.files[1].mode = None;
    assert!(validate_manifest(&max_mode).is_ok());

    let mut dup_skipped = valid_manifest();
    dup_skipped.skipped = vec![RELAY_KEY_PATH.to_owned(), RELAY_KEY_PATH.to_owned()];
    assert!(validate_manifest(&dup_skipped).is_err());

    let mut bad_skipped_path = valid_manifest();
    bad_skipped_path.skipped = vec!["../escape".to_owned()];
    assert!(validate_manifest(&bad_skipped_path).is_err());
}

#[test]
fn listed_files_maps_unique_entries_and_rejects_duplicates() {
    let manifest = valid_manifest();
    let listed = listed_files(&manifest).expect("unique paths succeed");
    assert_eq!(listed.len(), 2);
    assert!(listed.contains_key(&host_database_relative()));
    assert!(listed.contains_key("spaces/space-1/db/neha.sqlite3"));

    let mut duplicate = valid_manifest();
    duplicate
        .files
        .push(manifest_file(&host_database_relative()));
    assert!(listed_files(&duplicate).is_err());
}

#[test]
fn compare_files_detects_missing_and_unlisted_entries() {
    let dir = tempfile::tempdir().unwrap();
    let dummy = dir.path().join("dummy");
    fs::write(&dummy, b"ok").unwrap();
    let meta = fs::symlink_metadata(&dummy).unwrap();

    let manifest = valid_manifest();
    let listed = listed_files(&manifest).unwrap();

    let exact_scan = SnapshotScan {
        files: BTreeMap::from([
            (host_database_relative(), meta.clone()),
            ("spaces/space-1/db/neha.sqlite3".to_owned(), meta.clone()),
        ]),
        directories: Vec::new(),
    };
    assert!(compare_files(&exact_scan, &listed).is_ok());

    let missing_scan = SnapshotScan {
        files: BTreeMap::from([(host_database_relative(), meta.clone())]),
        directories: Vec::new(),
    };
    assert!(compare_files(&missing_scan, &listed).is_err());

    let mut extra_scan = exact_scan;
    extra_scan
        .files
        .insert("spaces/space-1/extra.bin".to_owned(), meta);
    assert!(compare_files(&extra_scan, &listed).is_err());
}

#[test]
fn validate_relative_path_rejects_explicit_unsafe_cases() {
    for valid in [
        "host/host.db",
        "spaces/abc/db/neha.sqlite3",
        "nested/MANIFEST.json",
        "file.txt",
        "a/b/c",
        "1:/weird-non-alpha-prefix",
        "ab:/two-letter-prefix",
    ] {
        assert!(
            validate_relative_path(valid).is_ok(),
            "expected valid path: {valid}"
        );
    }

    for invalid in [
        "",
        "/",
        "/host/host.db",
        "host//host.db",
        "host/",
        "./host/host.db",
        "host/./host.db",
        "../host.db",
        "host/../host.db",
        "host/..",
        "host\\host.db",
        "host/a\0b",
        "C:",
        "C:/host/host.db",
        "c:/file",
        "Z:/nested/file",
        MANIFEST,
    ] {
        assert!(
            validate_relative_path(invalid).is_err(),
            "expected invalid path: {invalid:?}"
        );
    }
}

#[test]
fn paths_overlap_respects_path_component_boundaries() {
    assert!(paths_overlap(Path::new("/a/b"), Path::new("/a/b")));
    assert!(paths_overlap(Path::new("/a/b"), Path::new("/a/b/c")));
    assert!(paths_overlap(Path::new("/a/b/c"), Path::new("/a/b")));
    assert!(!paths_overlap(Path::new("/a/b"), Path::new("/a/bc")));
    assert!(!paths_overlap(Path::new("/a/bc"), Path::new("/a/b")));
    assert!(!paths_overlap(Path::new("/a/one"), Path::new("/a/two")));
}

#[test]
fn worker_token_path_matches_exact_layout() {
    assert!(worker_token_path("spaces/s1/state/workers/c1.token"));
    assert!(worker_token_path("spaces/0190/state/workers/.token"));

    for non_token in [
        "spaces/s1/state/workers/c1.json",
        "spaces/s1/state/workers/sub/c1.token",
        "spaces/state/workers/c1.token",
        "other/s1/state/workers/c1.token",
        "spaces/s1/db/workers/c1.token",
        "spaces/s1/state/other/c1.token",
        "host/c1.token",
    ] {
        assert!(
            !worker_token_path(non_token),
            "should not match worker_token_path: {non_token}"
        );
    }
}

#[test]
fn transient_restored_file_classifies_tokens_legacy_db_and_sqlite_sidecars() {
    for transient in [
        "spaces/s1/state/workers/w1.token",
        "spaces/s1/db/neha-1.sqlite3",
        "neha-1.sqlite3",
        "host/host.db-wal",
        "host/host.db-shm",
        "host/host.db-journal",
        "spaces/s1/db/neha.sqlite3-wal",
        "spaces/s1/db/neha.sqlite3-shm",
        "spaces/s1/db/neha.sqlite3-journal",
    ] {
        assert!(
            transient_restored_file(transient),
            "expected transient: {transient}"
        );
    }

    for durable in [
        "host/host.db",
        "spaces/s1/db/neha.sqlite3",
        "spaces/s1/db/notes.txt-wal",
        "spaces/s1/state/workers/w1.json",
        "host/relay.key",
        "",
    ] {
        assert!(
            !transient_restored_file(durable),
            "expected durable: {durable}"
        );
    }
}

#[test]
fn device_owned_file_matches_exact_five_paths() {
    for owned in [
        RELAY_KEY_PATH,
        RELAY_TOKEN_PATH,
        P2P_KEY_PATH,
        P2P_PORT_PATH,
        P2P_PROFILE_PATH,
    ] {
        assert!(device_owned_file(Path::new(owned)));
    }

    for not_owned in [
        "host/host.db",
        "host/relay.key.bak",
        "relay.key",
        "spaces/s1/host/relay.key",
        "host/p2p.json.tmp",
    ] {
        assert!(!device_owned_file(Path::new(not_owned)));
    }
}

#[test]
fn absolute_normalized_resolves_dots_and_rejects_root_escape() {
    let cwd = std::env::current_dir().unwrap();
    let root = cwd.ancestors().last().unwrap();

    let normalized = absolute_normalized(&root.join("var/./lib/neha/../backup/./snap")).unwrap();
    assert_eq!(
        normalized,
        root.join("var").join("lib").join("backup").join("snap")
    );
    // Idempotent on already-normalized absolute paths.
    assert_eq!(absolute_normalized(&normalized).unwrap(), normalized);

    assert!(absolute_normalized(&root.join("..")).is_err());
    assert!(absolute_normalized(&root.join("a/../../b")).is_err());

    let rel = absolute_normalized(Path::new("sub/./child/../leaf")).unwrap();
    assert!(rel.is_absolute());
    assert_eq!(rel, cwd.join("sub").join("leaf"));
}

fn safe_segment() -> impl Strategy<Value = String> {
    "[a-zA-Z0-9_-]{1,12}"
}

proptest! {
    #[test]
    fn validate_relative_path_enforces_all_safety_invariants_on_arbitrary_utf8(path in "\\PC*") {
        if validate_relative_path(&path).is_ok() {
            prop_assert!(!path.is_empty());
            prop_assert!(!path.contains('\\'));
            prop_assert!(!path.contains('\0'));
            prop_assert_ne!(path.as_str(), MANIFEST);
            prop_assert!(!Path::new(&path).is_absolute());
            prop_assert!(path.split('/').all(|part| !part.is_empty() && part != "." && part != ".."));
            if let Some(first) = path.split('/').next() {
                let bytes = first.as_bytes();
                let is_drive = bytes.len() == 2 && bytes[1] == b':' && bytes[0].is_ascii_alphabetic();
                prop_assert!(!is_drive);
            }
            prop_assert!(
                Path::new(&path)
                    .components()
                    .all(|component| matches!(component, Component::Normal(_)))
            );
        }
    }

    #[test]
    fn validate_relative_path_rejects_injected_unsafe_constructs(
        prefix in proptest::collection::vec(safe_segment(), 0..3),
        suffix in proptest::collection::vec(safe_segment(), 0..3),
        drive in "[A-Za-z]",
    ) {
        let join_parts = |parts: Vec<String>| parts.join("/");

        let mut traversal = prefix.clone();
        traversal.push("..".to_owned());
        traversal.extend(suffix.iter().cloned());
        prop_assert!(validate_relative_path(&join_parts(traversal)).is_err());

        let mut dot = prefix.clone();
        dot.push(".".to_owned());
        dot.extend(suffix.iter().cloned());
        prop_assert!(validate_relative_path(&join_parts(dot)).is_err());

        let mut abs = String::from("/");
        abs.push_str(&join_parts(suffix.clone()));
        prop_assert!(validate_relative_path(&abs).is_err());

        let backslash = format!("{}\\{}", join_parts(prefix.clone()), join_parts(suffix.clone()));
        prop_assert!(validate_relative_path(&backslash).is_err());

        let with_nul = format!("{}\0{}", join_parts(prefix), join_parts(suffix.clone()));
        prop_assert!(validate_relative_path(&with_nul).is_err());

        let drive_path = if suffix.is_empty() {
            format!("{drive}:")
        } else {
            format!("{drive}:/{}", join_parts(suffix))
        };
        prop_assert!(validate_relative_path(&drive_path).is_err());

        prop_assert!(validate_relative_path(MANIFEST).is_err());
    }

    #[test]
    fn validate_relative_path_accepts_normalized_safe_relative_paths(
        segments in proptest::collection::vec(safe_segment(), 1..6),
    ) {
        let candidate = segments.join("/");
        prop_assert!(validate_relative_path(&candidate).is_ok());
    }

    #[test]
    fn paths_overlap_is_reflexive_symmetric_and_never_confuses_sibling_prefixes(
        base in proptest::collection::vec(safe_segment(), 1..4),
        a in safe_segment(),
        extra in "[a-z0-9]{1,6}",
        child in proptest::collection::vec(safe_segment(), 1..3),
    ) {
        let mut root = PathBuf::from("/");
        for seg in &base {
            root.push(seg);
        }
        let left = root.join(&a);
        let sibling_with_prefix = root.join(format!("{a}{extra}"));
        let mut nested = left.clone();
        for seg in &child {
            nested.push(seg);
        }

        prop_assert!(paths_overlap(&left, &left));
        prop_assert!(paths_overlap(&left, &nested));
        prop_assert!(paths_overlap(&nested, &left));
        prop_assert_eq!(
            paths_overlap(&left, &sibling_with_prefix),
            paths_overlap(&sibling_with_prefix, &left)
        );
        prop_assert!(!paths_overlap(&left, &sibling_with_prefix));
    }
}
