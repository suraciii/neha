use std::path::{Path, PathBuf};

use super::{
    Config, PairingUpdate, Pairings, apply_pairing_update_at, normalized_workspace_path,
    persist_max_background_processes_at, persist_workspace_at, prepare_workspace,
    protected_roots_for, recorded_workspace_path, refuse_protected_workspace_against,
    refuse_workspace_among, resolve_pairing_workspace_with_home, save_pairing_into, space_key_for,
    space_workspace_among, space_workspace_from, workspace_slug,
};

/// One saved pairing for a Space, with values a fixture can compare.
fn config(space_url: &str, workspace: &str) -> Config {
    Config {
        space_key: space_key_for(space_url).unwrap(),
        space_url: space_url.to_owned(),
        computer: "01890a5d-ac96-774b-bcce-b302099a8057".to_owned(),
        token: "machine-token".to_owned(),
        workspace: PathBuf::from(workspace),
        max_background_processes: neha_computer::local::DEFAULT_MAX_BACKGROUND_PER_COMPUTER,
        trust_space_builds: false,
        direct: None,
        bridge: None,
        max_background_processes_pinned: false,
    }
}

#[test]
fn a_versionless_pairing_table_is_refused() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("computer.json");
    std::fs::write(
        &path,
        r#"{
                "space_url": "http://127.0.0.1:7337",
                "computer": "01890a5d-ac96-774b-bcce-b302099a8057",
                "token": "old-token",
                "workspace": "/home/ada/.neha/workspaces"
            }"#,
    )
    .unwrap();

    let error = format!("{:#}", Pairings::load_from(&path).unwrap_err());
    assert!(error.contains("missing field `version`"), "{error}");
}

#[test]
fn a_local_space_key_drops_only_its_changing_port() {
    // The stable Local Space hostname keeps its identity across a restart's
    // new port, so re-pairing updates one record instead of adding another.
    assert_eq!(
        space_key_for("http://neha-0123456789abcdef.localhost:7337").unwrap(),
        "http://neha-0123456789abcdef.localhost"
    );
    assert_eq!(
        space_key_for("http://neha-0123456789abcdef.localhost:7338").unwrap(),
        "http://neha-0123456789abcdef.localhost"
    );
    // Every other Space keeps its scheme, host, and port.
    assert_eq!(
        space_key_for("https://neha.example.com").unwrap(),
        "https://neha.example.com"
    );
    assert_eq!(
        space_key_for("http://127.0.0.1:7337").unwrap(),
        "http://127.0.0.1:7337"
    );
    assert_eq!(
        space_key_for("https://localhost:7337").unwrap(),
        "https://localhost:7337"
    );
    // A plain localhost keeps the port: another port is another Space.
    assert_ne!(
        space_key_for("http://127.0.0.1:7337").unwrap(),
        space_key_for("http://127.0.0.1:7338").unwrap()
    );
    // The https browser hostname is not the stable local identity.
    assert_eq!(
        space_key_for("https://neha-0123456789abcdef.localhost:8443").unwrap(),
        "https://neha-0123456789abcdef.localhost:8443"
    );
    // A trailing slash is normalized away before the key is chosen.
    assert_eq!(
        space_key_for("https://neha.example.com/").unwrap(),
        "https://neha.example.com"
    );
    // Only the exact generator shape is the stable browser host. A hand-
    // made name, a short hash, a long one, and non-hex text are ordinary
    // hosts whose ports are separate Spaces.
    for host in [
        "http://neha-dev.localhost:7000",
        "http://neha-0123456789abcde.localhost:7000",
        "http://neha-0123456789abcdef0.localhost:7000",
        "http://neha-0123456789abcdeg.localhost:7000",
    ] {
        assert_eq!(space_key_for(host).unwrap(), host.trim_end_matches('/'));
    }
    assert_ne!(
        space_key_for("http://neha-dev.localhost:7000").unwrap(),
        space_key_for("http://neha-dev.localhost:7001").unwrap()
    );
    // URL hosts are compared lowercase, so an uppercase spelling of the
    // generator's hash is the same Local Space.
    assert_eq!(
        space_key_for("http://neha-0123456789ABCDEF.localhost:7000").unwrap(),
        "http://neha-0123456789abcdef.localhost"
    );
}

#[test]
fn a_version_three_pairing_is_refused() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("computer.json");
    std::fs::write(&path, r#"{"version":3,"spaces":[]}"#).unwrap();

    let error = format!("{:#}", Pairings::load_from(&path).unwrap_err());
    assert!(error.contains("version 3"), "{error}");
}

#[test]
fn a_saved_record_with_zero_background_limit_is_refused() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("computer.json");
    let mut record = record_with(serde_json::json!({
        "max_background_processes": 0,
    }));
    let document = serde_json::json!({ "version": 2, "spaces": [record.clone()] });
    std::fs::write(&path, serde_json::to_vec(&document).unwrap()).unwrap();
    let error = format!("{:#}", Pairings::load_from(&path).unwrap_err());
    assert!(
        error.contains("background process limit") && error.contains("at least 1"),
        "{error}"
    );
    assert!(!error.contains("SECRET-TOKEN-MUST-NOT-APPEAR"), "{error}");

    record["max_background_processes"] = serde_json::json!(1);
    let document = serde_json::json!({ "version": 2, "spaces": [record] });
    std::fs::write(&path, serde_json::to_vec(&document).unwrap()).unwrap();
    let loaded = Pairings::load_from(&path).unwrap();
    assert_eq!(loaded.spaces()[0].max_background_processes, 1);
}

/// One usable record, with some of its fields replaced.
fn record_with(changes: serde_json::Value) -> serde_json::Value {
    let mut record = serde_json::json!({
        "space_key": "https://acme.example.com",
        "space_url": "https://acme.example.com",
        "computer": "01890a5d-ac96-774b-bcce-b302099a8057",
        "token": "SECRET-TOKEN-MUST-NOT-APPEAR",
        "workspace": "/workspaces/acme",
    });
    for (field, value) in changes.as_object().unwrap() {
        record[field] = value.clone();
    }
    record
}

/// Every record the CLI refuses. The desktop's pairing-cli.test.js runs
/// the same group through the real CLI, so both readers agree.
fn unusable_records() -> Vec<(&'static str, serde_json::Value)> {
    vec![
        (
            "empty token",
            record_with(serde_json::json!({ "token": "" })),
        ),
        (
            "padded token",
            record_with(serde_json::json!({ "token": " SECRET " })),
        ),
        (
            "relative workspace",
            record_with(serde_json::json!({ "workspace": "workspaces/acme" })),
        ),
        (
            "parent workspace",
            record_with(serde_json::json!({ "workspace": "/workspaces/../acme" })),
        ),
        (
            "bad computer",
            record_with(serde_json::json!({ "computer": "not-an-id" })),
        ),
        (
            "version 4 computer",
            record_with(serde_json::json!({ "computer": "01890a5d-ac96-474b-bcce-b302099a8057" })),
        ),
        (
            "padded key",
            record_with(serde_json::json!({ "space_key": " https://acme.example.com " })),
        ),
        (
            "numeric key",
            record_with(serde_json::json!({ "space_key": 7 })),
        ),
        (
            "padded url",
            record_with(serde_json::json!({ "space_url": " https://acme.example.com " })),
        ),
        (
            "double slash url",
            record_with(serde_json::json!({ "space_url": "https://acme.example.com//" })),
        ),
    ]
}

#[test]
fn an_unusable_record_refuses_the_whole_table_without_echoing_it() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("computer.json");
    let sibling =
        serde_json::to_value(config("https://studio.example.com", "/workspaces/studio")).unwrap();

    for (name, record) in unusable_records() {
        for document in [
            serde_json::json!({ "version": 2, "spaces": [sibling, record.clone()] }),
            serde_json::json!({ "version": 2, "spaces": [record.clone(), sibling] }),
        ] {
            std::fs::write(&path, serde_json::to_vec(&document).unwrap()).unwrap();
            let bytes = std::fs::read(&path).unwrap();

            let error = format!("{:#}", Pairings::load_from(&path).unwrap_err());
            assert!(
                !error.contains("SECRET-TOKEN-MUST-NOT-APPEAR"),
                "{name}: {error}"
            );
            assert!(!error.contains("acme.example.com"), "{name}: {error}");

            // A write that finds the record refuses too, and leaves the
            // file exactly as it was.
            let third = desktop_record(
                "https://third.example.com",
                Path::new("/workspaces/third"),
                "token-third",
            );
            assert!(
                apply_pairing_update_at(&path, Path::new("/config"), third).is_err(),
                "{name}"
            );
            assert_eq!(std::fs::read(&path).unwrap(), bytes, "{name}");
        }
    }
}

/// The sorted keys of a saved table.
fn keys(saved: &Pairings) -> Vec<&str> {
    let mut keys: Vec<&str> = saved
        .spaces()
        .iter()
        .map(|space| space.space_key.as_str())
        .collect();
    keys.sort_unstable();
    keys
}

#[test]
fn a_rollback_takes_back_only_the_record_its_transaction_wrote() {
    let directory = tempfile::tempdir().unwrap();
    let config = directory.path().join("config");
    std::fs::create_dir_all(&config).unwrap();
    let path = config.join("computer.json");
    let written = "01890a5d-ac96-774b-bcce-b302099a8057";
    let remove_if = |space_key: &str, computer: Option<&str>| {
        apply_pairing_update_at(
            &path,
            &config,
            PairingUpdate::RemoveIf {
                space_key: space_key.to_owned(),
                computer: computer.map(str::to_owned),
            },
        )
        .unwrap()
    };

    // Before anything was written, a rollback changes nothing and creates
    // no file.
    assert!(!remove_if("https://a.example.com", Some(written)));
    assert!(!path.exists());

    // The sibling B was paired before A's transaction began.
    apply_pairing_update_at(
        &path,
        &config,
        desktop_record(
            "https://b.example.com",
            Path::new("/workspaces/b"),
            "token-b",
        ),
    )
    .unwrap();
    apply_pairing_update_at(
        &path,
        &config,
        desktop_record(
            "https://a.example.com",
            Path::new("/workspaces/a"),
            "token-a",
        ),
    )
    .unwrap();

    // A's transaction failed: its rollback names the key and the Computer
    // it wrote, and B is untouched.
    assert!(remove_if("https://a.example.com", Some(written)));
    assert_eq!(
        keys(&Pairings::load_from(&path).unwrap()),
        ["https://b.example.com"]
    );

    // A's next attempt waited, and a CLI pair wrote the same key with
    // another Computer before A failed. A's rollback leaves that record.
    apply_pairing_update_at(
        &path,
        &config,
        PairingUpdate::Upsert {
            space_key: "https://a.example.com".to_owned(),
            space_url: "https://a.example.com".to_owned(),
            computer: "01890a5d-ac96-774b-bcce-b302099a8058".to_owned(),
            token: "token-cli".to_owned(),
            workspace: PathBuf::from("/workspaces/a-cli"),
        },
    )
    .unwrap();
    let bytes = std::fs::read(&path).unwrap();
    assert!(
        !remove_if("https://a.example.com", Some(written)),
        "the CLI's record is not the transaction's"
    );
    assert_eq!(
        std::fs::read(&path).unwrap(),
        bytes,
        "an unchanged table is not rewritten"
    );
    assert_eq!(
        keys(&Pairings::load_from(&path).unwrap()),
        ["https://a.example.com", "https://b.example.com"]
    );

    // Without a Computer the key alone decides, and a missing key changes
    // nothing.
    assert!(remove_if("https://a.example.com", None));
    assert!(!remove_if("https://missing.example.com", None));
    assert_eq!(
        keys(&Pairings::load_from(&path).unwrap()),
        ["https://b.example.com"]
    );
}

#[test]
fn origin_rules_match_the_desktop_identity_check() {
    // The desktop tests mirror these cases in pairing-cli.test.js, through
    // the real CLI: it is the only reader of the table.
    for refused in [
        "https://a.example.com?",
        "https://a.example.com#",
        "ftp://a.example.com",
        "http://a.example.com",
    ] {
        assert!(space_key_for(refused).is_err(), "{refused} must be refused");
    }
    assert_eq!(
        space_key_for("https://A.EXAMPLE.COM").unwrap(),
        "https://a.example.com"
    );
    assert_eq!(
        space_key_for("https://a.example.com/").unwrap(),
        "https://a.example.com"
    );
    assert_ne!(
        space_key_for("http://neha-0123456789abcdef.localhost:7000").unwrap(),
        space_key_for("http://neha-dev.localhost:7000").unwrap()
    );
    assert_eq!(
        space_key_for("http://neha-0123456789abcdef.localhost:7000").unwrap(),
        space_key_for("http://neha-0123456789abcdef.localhost:7001").unwrap()
    );
}

#[test]
fn a_version_two_pairing_refuses_a_key_that_is_not_its_url() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("computer.json");
    std::fs::write(
        &path,
        r#"{
                "version": 2,
                "spaces": [{
                    "space_key": "https://wrong.example.com",
                    "space_url": "https://neha.example.com",
                    "computer": "01890a5d-ac96-774b-bcce-b302099a8057",
                    "token": "machine-token",
                    "workspace": "/workspaces/neha"
                }]
            }"#,
    )
    .unwrap();

    let error = format!("{:#}", Pairings::load_from(&path).unwrap_err());
    assert!(
        error.contains("Space key that does not match its URL"),
        "{error}"
    );
    assert!(
        !error.contains("wrong.example.com") && !error.contains("neha.example.com"),
        "the error must not reflect the stored URL or key: {error}"
    );

    // A Local Space's key deliberately omits the port, so a URL whose
    // port changed still matches its record.
    std::fs::write(
        &path,
        r#"{
                "version": 2,
                "spaces": [{
                    "space_key": "http://neha-0123456789abcdef.localhost",
                    "space_url": "http://neha-0123456789abcdef.localhost:7444",
                    "computer": "01890a5d-ac96-774b-bcce-b302099a8057",
                    "token": "machine-token",
                    "workspace": "/workspaces/local"
                }]
            }"#,
    )
    .unwrap();
    let saved = Pairings::load_from(&path).unwrap();
    assert_eq!(saved.spaces().len(), 1);
    assert_eq!(
        saved.spaces()[0].space_url,
        "http://neha-0123456789abcdef.localhost:7444"
    );
}

#[test]
fn interleaved_pair_writers_keep_every_record() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("computer.json");
    Pairings::update_at(&path, |saved| {
        saved.upsert(config("https://first.example.com", "/workspaces/first"));
        Ok(())
    })
    .unwrap();

    let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
    let mut writers = Vec::new();
    for (space_url, workspace) in [
        ("https://second.example.com", "/workspaces/second"),
        ("https://third.example.com", "/workspaces/third"),
    ] {
        let path = path.clone();
        let barrier = std::sync::Arc::clone(&barrier);
        let config = config(space_url, workspace);
        writers.push(std::thread::spawn(move || {
            // Both writers saw the same old table before either stored its
            // record, as pairing does while it waits for approval.
            let stale = Pairings::load_optional_from(&path).unwrap().unwrap();
            assert_eq!(stale.spaces().len(), 1);
            barrier.wait();
            Pairings::update_at(&path, |saved| {
                saved.upsert(config);
                Ok(())
            })
            .unwrap();
        }));
    }
    for writer in writers {
        writer.join().unwrap();
    }

    let saved = Pairings::load_from(&path).unwrap();
    let mut keys: Vec<&str> = saved
        .spaces()
        .iter()
        .map(|space| space.space_key.as_str())
        .collect();
    keys.sort_unstable();
    assert_eq!(
        keys,
        [
            "https://first.example.com",
            "https://second.example.com",
            "https://third.example.com",
        ]
    );
}

#[test]
fn a_pairing_workspace_is_checked_against_the_table_as_it_is_now() {
    let first = config("https://first.example.com", "/workspaces/first");
    let second = config("https://second.example.com", "/workspaces/second");
    let mut saved = Pairings::single(first);
    saved.upsert(second);

    // A pairing that finished while another Space already took this
    // directory must not add a second record on it.
    let new = config("https://third.example.com", "/workspaces/second");
    let error = save_pairing_into(&mut saved, &new, Path::new("/config"))
        .unwrap_err()
        .to_string();
    assert!(error.contains("more than one Space"), "{error}");
    assert_eq!(saved.spaces().len(), 2, "the refused record was not added");
}

#[test]
fn replacing_a_pairing_keeps_its_local_space_build_trust() {
    let mut trusted = config("https://neha.example.com", "/workspaces/neha");
    trusted.trust_space_builds = true;
    let mut saved = Pairings::single(trusted);
    let replacement = config("https://neha.example.com", "/workspaces/neha");
    save_pairing_into(&mut saved, &replacement, Path::new("/config")).unwrap();
    assert!(saved.spaces()[0].trust_space_builds);
}

#[test]
fn a_failed_pairing_write_leaves_no_temporary_behind() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("computer.json");
    // Renaming a file over a directory fails after the temporary exists.
    std::fs::create_dir(&path).unwrap();
    let pairings = Pairings::single(config("https://neha.example.com", "/workspaces/neha"));

    pairings.save_to(&path).unwrap_err();

    let leftovers: Vec<String> = std::fs::read_dir(directory.path())
        .unwrap()
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with(".computer.json."))
        .collect();
    assert!(leftovers.is_empty(), "{leftovers:?}");
}

#[test]
fn a_second_space_refuses_a_shared_or_nested_workspace() {
    let directory = tempfile::tempdir().unwrap();
    let configuration = directory.path().join(".config/neha");
    let first = directory.path().join(".neha/workspaces");

    for workspace in [
        configuration.join("workspace"),
        first.clone(),
        first.join("second"),
        directory.path().join(".neha"),
    ] {
        assert!(
            refuse_workspace_among(&configuration, std::slice::from_ref(&first), &workspace)
                .is_err(),
            "{} must be refused",
            workspace.display()
        );
    }

    // A sibling whose name starts with the first root's name is not inside
    // it, and a per-Space root beside the old one is free.
    for workspace in [
        directory.path().join(".neha/workspaces-other"),
        directory.path().join(".neha/computer-workspaces/example"),
    ] {
        refuse_workspace_among(&configuration, std::slice::from_ref(&first), &workspace).unwrap();
    }
}

#[test]
fn a_windows_workspace_comparison_ignores_case_and_verbatim_prefixes() {
    use neha::folder::PathStyle;

    let config = Path::new(r"\\?\C:\Users\Ada\.config\neha");
    for workspace in [
        Path::new(r"c:\users\ada\.config\neha\workspace"),
        Path::new(r"C:\Users\ADA\.config\neha"),
    ] {
        let error = super::refuse_workspace_paths(config, workspace, PathStyle::Windows)
            .expect_err("a case-variant workspace inside the configuration is refused");
        assert!(
            error.to_string().contains("configuration directory"),
            "{error}"
        );
    }
    assert!(
        super::refuse_workspace_paths(
            config,
            Path::new(r"c:\users\ada\.config\neha-other"),
            PathStyle::Windows,
        )
        .is_ok(),
        "a sibling whose name starts with the configuration is outside it"
    );
    assert!(
        super::refuse_workspace_paths(config, Path::new(r"c:\users\ada"), PathStyle::Windows,)
            .is_err(),
        "a workspace containing the configuration directory is refused"
    );
}

#[test]
fn pairing_the_same_space_replaces_only_its_record() {
    let first = config("https://a.example.com", "/workspaces/a");
    let second = config("https://b.example.com", "/workspaces/b");
    let mut pairings = Pairings::single(first.clone());
    pairings.upsert(second.clone());

    let mut replacement = first;
    replacement.computer = "01890a5d-ac96-774b-bcce-b302099a8058".to_owned();
    replacement.token = "new-token".to_owned();
    pairings.upsert(replacement.clone());

    assert_eq!(pairings.spaces(), &[replacement, second]);
}

#[test]
fn new_local_spaces_share_local_and_degrade_when_it_is_taken() {
    let home = PathBuf::from("/home/ada");
    let local_key = "http://neha-0123456789abcdef.localhost";
    let local = space_workspace_from(Some(home.clone()), local_key).unwrap();
    assert_eq!(local, home.join(".neha/local"));
    // The same Local Space always resolves to one root, and every other
    // Local Space defaults to the same root until it is occupied.
    assert_eq!(
        space_workspace_from(Some(home.clone()), "http://127.0.0.1:7337").unwrap(),
        local
    );
    let degraded =
        space_workspace_among(Some(home.clone()), local_key, std::slice::from_ref(&local)).unwrap();
    assert_eq!(
        degraded,
        home.join(".neha/local-6c8b85a532fcf796"),
        "a second Local Space degrades to local-<digest of its key>"
    );
    // A workspace that contains ~/.neha/local occupies it too.
    let containing = home.join(".neha");
    assert_eq!(
        space_workspace_among(
            Some(home.clone()),
            local_key,
            std::slice::from_ref(&containing),
        )
        .unwrap(),
        degraded
    );
    let error = space_workspace_from(None, local_key)
        .unwrap_err()
        .to_string();
    assert!(error.contains("--working-dir"), "{error}");
}

#[test]
fn a_remote_space_slug_strips_the_scheme_and_never_equals_local() {
    let home = PathBuf::from("/home/ada");
    let workspace = space_workspace_from(Some(home.clone()), "https://neha.example.com").unwrap();
    assert_eq!(
        workspace,
        home.join(".neha/neha-example-com-3617011258ab1008")
    );
    assert_eq!(
        workspace_slug("https://neha.example.com"),
        "neha-example-com-3617011258ab1008"
    );
    assert_eq!(
        workspace_slug("http://nev.example.com"),
        "nev-example-com-1cfbd9ee85003671"
    );
    assert_eq!(
        workspace_slug("https://local"),
        "local-305664bd74ef651e",
        "the digest suffix keeps a Space named local from taking ~/.neha/local"
    );
    assert_ne!(workspace_slug("https://local"), "local");
    assert_eq!(workspace_slug("https://"), "space-66dfeeedabf1f022");
    let long_key = format!("https://{}", "a".repeat(45));
    assert_eq!(
        workspace_slug(&long_key),
        format!("{}-1be81a33076f22ed", "a".repeat(40)),
        "the readable part is truncated to 40 characters before the digest"
    );
    assert_ne!(
        workspace_slug("https://a.example.com"),
        workspace_slug("https://b.example.com")
    );
    // A loopback URL is a Local Space even when it carries a port.
    assert_eq!(
        space_workspace_from(Some(home), "http://localhost:7337").unwrap(),
        PathBuf::from("/home/ada/.neha/local")
    );
}

#[test]
fn a_saved_pairing_keeps_its_workspace_instead_of_the_new_default() {
    let directory = tempfile::tempdir().unwrap();
    let configuration = directory.path().join(".config/neha");
    let old = directory.path().join("old-computer-workspaces/first");
    let saved = config("http://127.0.0.1:7337", old.to_str().unwrap());
    let pairings = Pairings::single(saved);
    let home = directory.path().join("home");
    let (workspace, secure) = resolve_pairing_workspace_with_home(
        &pairings,
        &configuration,
        "http://127.0.0.1:7337",
        None,
        Some(home.clone()),
    )
    .unwrap();
    assert_eq!(workspace, old);
    assert!(!secure, "an existing pairing never re-secures its root");

    // An explicit --working-dir still wins over the saved root.
    let chosen = directory.path().join("chosen");
    let (workspace, secure) = resolve_pairing_workspace_with_home(
        &pairings,
        &configuration,
        "http://127.0.0.1:7337",
        Some(chosen.clone()),
        Some(home),
    )
    .unwrap();
    assert_eq!(workspace, chosen);
    assert!(!secure);
}

#[test]
fn a_second_local_space_degrades_its_default_workspace() {
    let directory = tempfile::tempdir().unwrap();
    let configuration = directory.path().join(".config/neha");
    let home = directory.path().join("home");
    let local = home.join(".neha/local");
    let first = config(
        "http://neha-0123456789abcdef.localhost",
        local.to_str().unwrap(),
    );
    let pairings = Pairings::single(first);
    let second_key = "http://127.0.0.1:7337";
    let (workspace, secure) = resolve_pairing_workspace_with_home(
        &pairings,
        &configuration,
        second_key,
        None,
        Some(home.clone()),
    )
    .unwrap();
    assert_eq!(
        workspace,
        home.join(".neha/local-73f4355deb1ac377"),
        "another Local Space already holds ~/.neha/local"
    );
    assert!(
        secure,
        "a degraded new default is still a fresh private root"
    );
}

#[test]
fn persist_workspace_updates_one_record_and_refuses_nesting() {
    let directory = tempfile::tempdir().unwrap();
    let config_directory = directory.path().join("config");
    let table = directory.path().join("computer.json");
    let spaces = directory.path().join("spaces");
    let acme = spaces.join("acme");
    let studio = spaces.join("studio");
    let mut pairings = Pairings::single(config("https://acme.example.com", acme.to_str().unwrap()));
    pairings.upsert(config(
        "https://studio.example.com",
        studio.to_str().unwrap(),
    ));
    pairings.save_to(&table).unwrap();

    let moved = spaces.join("moved");
    std::fs::create_dir_all(&moved).unwrap();
    let canonical = std::fs::canonicalize(&moved).unwrap();
    let saved = persist_workspace_at(
        &table,
        &config_directory,
        "https://acme.example.com",
        &moved,
    )
    .unwrap();
    assert_eq!(saved, canonical);
    let reloaded = Pairings::load_from(&table).unwrap();
    let acme_saved = reloaded
        .spaces()
        .iter()
        .find(|space| space.space_key == "https://acme.example.com")
        .unwrap();
    assert_eq!(acme_saved.workspace, canonical);
    let studio_saved = reloaded
        .spaces()
        .iter()
        .find(|space| space.space_key == "https://studio.example.com")
        .unwrap();
    assert_eq!(studio_saved.workspace, studio, "the other Space stays put");

    // A candidate inside another Space's Workspace, or one that contains
    // it, is refused and the table stays unchanged.
    for candidate in [studio.join("nested"), spaces.clone()] {
        std::fs::create_dir_all(&candidate).unwrap();
        let error = persist_workspace_at(
            &table,
            &config_directory,
            "https://acme.example.com",
            &candidate,
        )
        .unwrap_err()
        .to_string();
        assert!(
            error.contains("another Space's working directory"),
            "{}: {error}",
            candidate.display()
        );
    }
    let reloaded = Pairings::load_from(&table).unwrap();
    let acme_saved = reloaded
        .spaces()
        .iter()
        .find(|space| space.space_key == "https://acme.example.com")
        .unwrap();
    assert_eq!(acme_saved.workspace, canonical);

    let error = persist_workspace_at(
        &table,
        &config_directory,
        "https://unknown.example.com",
        &moved,
    )
    .unwrap_err()
    .to_string();
    assert!(
        error.contains("no Local Computer pairing matches"),
        "{error}"
    );

    // A candidate inside the Computer's configuration directory is
    // refused by the same guard.
    let inside_config = config_directory.join("nested");
    std::fs::create_dir_all(&inside_config).unwrap();
    let error = persist_workspace_at(
        &table,
        &config_directory,
        "https://acme.example.com",
        &inside_config,
    )
    .unwrap_err()
    .to_string();
    assert!(
        error.contains("Computer's configuration directory"),
        "{error}"
    );
    assert_eq!(
        Pairings::load_from(&table)
            .unwrap()
            .spaces()
            .iter()
            .find(|space| space.space_key == "https://acme.example.com")
            .unwrap()
            .workspace,
        canonical
    );
}

#[test]
fn persist_max_background_processes_updates_one_record_and_omits_the_default() {
    let directory = tempfile::tempdir().unwrap();
    let table = directory.path().join("computer.json");
    let spaces = directory.path().join("spaces");
    let acme = spaces.join("acme");
    let studio = spaces.join("studio");
    let mut pairings = Pairings::single(config("https://acme.example.com", acme.to_str().unwrap()));
    pairings.upsert(config(
        "https://studio.example.com",
        studio.to_str().unwrap(),
    ));
    pairings.save_to(&table).unwrap();

    persist_max_background_processes_at(&table, "https://acme.example.com", 25).unwrap();
    let reloaded = Pairings::load_from(&table).unwrap();
    assert_eq!(
        reloaded
            .spaces()
            .iter()
            .find(|space| space.space_key == "https://acme.example.com")
            .unwrap()
            .max_background_processes,
        25
    );
    assert_eq!(
        reloaded
            .spaces()
            .iter()
            .find(|space| space.space_key == "https://studio.example.com")
            .unwrap()
            .max_background_processes,
        neha_computer::local::DEFAULT_MAX_BACKGROUND_PER_COMPUTER,
        "the other Space stays put"
    );
    let raw: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&table).unwrap()).unwrap();
    assert_eq!(
        raw["spaces"][0]["max_background_processes"],
        serde_json::json!(25)
    );

    persist_max_background_processes_at(
        &table,
        "https://acme.example.com",
        neha_computer::local::DEFAULT_MAX_BACKGROUND_PER_COMPUTER,
    )
    .unwrap();
    let raw: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&table).unwrap()).unwrap();
    assert!(
        raw["spaces"][0].get("max_background_processes").is_none(),
        "the default serializes as an omitted field: {raw}"
    );

    let error = persist_max_background_processes_at(&table, "https://unknown.example.com", 25)
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("no Local Computer pairing matches"),
        "{error}"
    );
}

#[test]
fn protected_directories_refuse_but_default_workspaces_pass() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    let config = root.join("config");
    let standard = root.join("xdg/neha");
    let credential = root.join("credentials/credential.json");
    let space_home = root.join("space-data/home");
    let home = root.join("users/ada");
    let protected = protected_roots_for(
        &config,
        Some(standard.clone()),
        Some(&credential),
        Some(space_home.clone()),
        &[],
        &[],
    );

    // Default Workspaces under ~/.neha and an explicit ordinary folder are
    // outside every protected root.
    for workspace in [
        home.join(".neha/local"),
        home.join(".neha/neha-example-com-3617011258ab1008"),
        root.join("work"),
    ] {
        refuse_protected_workspace_against(&protected, &workspace, &[]).unwrap();
    }

    // A protected directory, anything inside it, and anything containing
    // it are refused with the protected directory's own words.
    let containing_space = root.join("space-data");
    for (workspace, words) in [
        (config.clone(), "Computer's configuration directory"),
        (config.join("nested"), "Computer's configuration directory"),
        (standard.clone(), "Neha configuration directory"),
        (standard.join("nested"), "Neha configuration directory"),
        (
            credential.parent().unwrap().to_path_buf(),
            "Neha credential directory",
        ),
        (
            credential.parent().unwrap().join("nested"),
            "Neha credential directory",
        ),
        (space_home.clone(), "Space's data directory"),
        (space_home.join("nested"), "Space's data directory"),
        (containing_space, "Space's data directory"),
    ] {
        let error = refuse_protected_workspace_against(&protected, &workspace, &[])
            .expect_err("a protected workspace is refused");
        assert!(
            error.to_string().contains(words),
            "{}: {error}",
            workspace.display()
        );
    }

    // A sibling Workspace that merely starts with the same name stays
    // usable.
    refuse_protected_workspace_against(&protected, &root.join("space-data-other"), &[]).unwrap();

    // Another Space's Workspace still refuses nesting beside protection.
    let other = root.join("spaces/one");
    for (workspace, words) in [
        (
            other.join("nested"),
            "inside another Space's working directory",
        ),
        (
            root.join("spaces"),
            "contains another Space's working directory",
        ),
    ] {
        let error = refuse_protected_workspace_against(
            &protected,
            &workspace,
            std::slice::from_ref(&other),
        )
        .expect_err("a nested Space workspace is refused");
        assert!(
            error.to_string().contains(words),
            "{}: {error}",
            workspace.display()
        );
    }
}

#[test]
fn a_workspace_spelling_is_checked_before_it_is_created() {
    let home = PathBuf::from("/home/ada");
    for accepted in [
        home.join(".neha/local"),
        home.join(".neha/neha-example-com-3617011258ab1008"),
        PathBuf::from("/tmp/work"),
    ] {
        assert_eq!(normalized_workspace_path(&accepted).unwrap(), accepted);
    }
    // A recorded POSIX spelling ending in a space is valid and is not
    // trimmed by the recorded check.
    let spaced = PathBuf::from("/tmp/Neha ");
    assert_eq!(recorded_workspace_path(&spaced).unwrap(), spaced);
    for bad in [
        PathBuf::from("/"),
        PathBuf::from("/tmp/../etc"),
        PathBuf::from(r"\\server\share"),
    ] {
        assert!(recorded_workspace_path(&bad).is_err(), "{bad:?}");
    }

    // An explicit `--working-dir` spelling is still trimmed.
    let directory = tempfile::tempdir().unwrap();
    let configuration = directory.path().join(".config/neha");
    let chosen = directory.path().join("work ");
    let (workspace, _) = resolve_pairing_workspace_with_home(
        &Pairings::default(),
        &configuration,
        "https://a.example.com",
        Some(chosen),
        Some(directory.path().join("home")),
    )
    .unwrap();
    assert_eq!(workspace, directory.path().join("work"));

    for (bad, shown, words) in [
        (r"\\server\share", r"\\server\share", "UNC or device path"),
        (
            r"\\?\UNC\server\share",
            r"\\server\share",
            "UNC or device path",
        ),
        ("/", "/", "cannot be a root directory"),
        (r"C:\", r"C:\", "cannot be a drive root"),
        ("/tmp/../etc", "/tmp/../etc", "cannot contain `..`"),
        ("relative/path", "relative/path", "must be an absolute path"),
    ] {
        let error = normalized_workspace_path(Path::new(bad))
            .expect_err("an unusable Workspace spelling is refused")
            .to_string();
        assert!(
            error.contains(shown) && error.contains(words),
            "{bad:?}: {error}"
        );
    }

    // `prepare_workspace` refuses an unusable spelling before creating it.
    let error = prepare_workspace(Path::new(r"\\server\share"), false)
        .expect_err("a UNC Workspace is refused before creation")
        .to_string();
    assert!(error.contains("UNC or device path"), "{error}");

    // A normal explicit directory is still created and resolved.
    let work = directory.path().join("work");
    let prepared = prepare_workspace(&work, true).unwrap();
    assert_eq!(
        std::fs::canonicalize(&prepared).unwrap(),
        std::fs::canonicalize(&work).unwrap()
    );
    assert!(work.is_dir());
}

#[test]
fn a_saved_workspace_spelling_is_validated_on_load_and_upsert() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("computer.json");
    let document = |workspace: &str| {
        serde_json::json!({
            "version": 2,
            "spaces": [{
                "space_key": "https://a.example.com",
                "space_url": "https://a.example.com",
                "computer": "01890a5d-ac96-774b-bcce-b302099a8057",
                "token": "machine-token",
                "workspace": workspace,
            }]
        })
    };
    for bad in ["/", r"\\server\share", "relative/path", "/tmp/../etc"] {
        std::fs::write(&path, document(bad).to_string()).unwrap();
        let error = format!("{:#}", Pairings::load_from(&path).unwrap_err());
        assert!(
            error.contains("unusable working directory") && error.contains(bad),
            "{bad}: {error}"
        );
    }
    // A normal default root still loads with its spelling unchanged.
    let default = directory.path().join("home/.neha/local");
    std::fs::write(&path, document(default.to_str().unwrap()).to_string()).unwrap();
    assert_eq!(
        Pairings::load_from(&path).unwrap().spaces()[0].workspace,
        default
    );
    // A saved POSIX path ending in a space keeps that spelling.
    #[cfg(not(windows))]
    {
        let spaced = directory.path().join("Neha ");
        std::fs::write(&path, document(spaced.to_str().unwrap()).to_string()).unwrap();
        assert_eq!(
            Pairings::load_from(&path).unwrap().spaces()[0].workspace,
            spaced
        );
        let (resolved, _) = resolve_pairing_workspace_with_home(
            &Pairings::single(config("https://a.example.com", spaced.to_str().unwrap())),
            &directory.path().join("config"),
            "https://a.example.com",
            None,
            Some(directory.path().join("home")),
        )
        .unwrap();
        assert_eq!(
            resolved, spaced,
            "an old pairing keeps its recorded spelling"
        );
    }

    // A desktop upsert refuses an unsafe Workspace and writes no table.
    let config_directory = directory.path().join("config");
    std::fs::create_dir_all(&config_directory).unwrap();
    let table = config_directory.join("computer.json");
    for bad in [Path::new("/"), Path::new(r"\\server\share")] {
        let error = apply_pairing_update_at(
            &table,
            &config_directory,
            desktop_record("https://a.example.com", bad, "token-a"),
        )
        .unwrap_err()
        .to_string();
        let shown = bad.display().to_string();
        assert!(
            error.contains("the pairing working directory is not usable") && error.contains(&shown),
            "{bad:?}: {error}"
        );
    }
    assert!(!table.exists(), "a refused upsert writes no table");

    // A valid legacy spelling is written back unchanged.
    #[cfg(not(windows))]
    {
        let spaced_directory = directory.path().join("spaced-config");
        std::fs::create_dir_all(&spaced_directory).unwrap();
        let spaced_table = spaced_directory.join("computer.json");
        let spaced = directory.path().join("Neha ");
        apply_pairing_update_at(
            &spaced_table,
            &spaced_directory,
            desktop_record("https://a.example.com", &spaced, "token-a"),
        )
        .unwrap();
        assert_eq!(
            Pairings::load_from(&spaced_table).unwrap().spaces()[0].workspace,
            spaced
        );
    }
}

fn desktop_record(url: &str, workspace: &Path, token: &str) -> PairingUpdate {
    PairingUpdate::Upsert {
        space_key: space_key_for(url).unwrap(),
        space_url: url.to_owned(),
        computer: "01890a5d-ac96-774b-bcce-b302099a8057".to_owned(),
        token: token.to_owned(),
        workspace: workspace.to_path_buf(),
    }
}

#[test]
fn concurrent_desktop_updates_keep_both_records() {
    let directory = tempfile::tempdir().unwrap();
    let config = directory.path().join("config");
    std::fs::create_dir_all(&config).unwrap();
    let path = config.join("computer.json");
    let acme_workspace = directory.path().join("workspace-acme");
    let studio_workspace = directory.path().join("workspace-studio");
    let first_path = path.clone();
    let second_path = path.clone();
    let first_root = config.clone();
    let second_root = config.clone();
    let first = std::thread::spawn(move || {
        apply_pairing_update_at(
            &first_path,
            &first_root,
            desktop_record("https://acme.example.com", &acme_workspace, "token-acme"),
        )
        .unwrap()
    });
    let second = std::thread::spawn(move || {
        apply_pairing_update_at(
            &second_path,
            &second_root,
            desktop_record(
                "https://studio.example.com",
                &studio_workspace,
                "token-studio",
            ),
        )
        .unwrap()
    });
    assert!(first.join().unwrap());
    assert!(second.join().unwrap());

    let saved = Pairings::load_from(&path).unwrap();
    assert_eq!(saved.spaces().len(), 2);
    assert!(
        saved
            .spaces()
            .iter()
            .any(|space| space.space_key == "https://acme.example.com")
    );
    assert!(
        saved
            .spaces()
            .iter()
            .any(|space| space.space_key == "https://studio.example.com")
    );
}

#[test]
fn a_desktop_upsert_refuses_a_parent_workspace() {
    let directory = tempfile::tempdir().unwrap();
    let config = directory.path().join("config");
    std::fs::create_dir_all(&config).unwrap();
    let path = config.join("computer.json");
    let error = apply_pairing_update_at(
        &path,
        &config,
        desktop_record(
            "https://acme.example.com",
            &config.join("..").join("escape"),
            "token",
        ),
    )
    .unwrap_err()
    .to_string();
    assert!(error.contains("cannot contain `..`"), "{error}");
    assert!(!path.exists());
}

#[cfg(unix)]
#[test]
fn a_desktop_upsert_refuses_a_workspace_symlinked_to_the_config_directory() {
    let directory = tempfile::tempdir().unwrap();
    let config = directory.path().join("config");
    std::fs::create_dir_all(&config).unwrap();
    let path = config.join("computer.json");
    let link = directory.path().join("workspace-link");
    std::os::unix::fs::symlink(&config, &link).unwrap();
    let error = apply_pairing_update_at(
        &path,
        &config,
        desktop_record("https://acme.example.com", &link, "token"),
    )
    .unwrap_err()
    .to_string();
    assert!(error.contains("configuration directory"), "{error}");
}

#[test]
fn pairing_code_names_its_space_and_takes_no_ticket() {
    let error = super::validate_pair_mode(None, true, false, false, false)
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("--pairing-code needs --space <url>"),
        "{error}"
    );

    let error = super::validate_pair_mode(Some("https://localhost"), true, false, false, true)
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("--pairing-code pairs with a code; leave out --ticket-file"),
        "{error}"
    );

    let error =
        super::validate_pair_mode(Some("https://neha.example.com"), false, false, false, true)
            .unwrap_err()
            .to_string();
    assert!(
        error.contains("--ticket-file pairs with a Space on this machine"),
        "{error}"
    );

    assert_eq!(
        super::validate_pair_mode(Some("http://127.0.0.1:7337"), true, false, false, false)
            .unwrap(),
        super::PairMode::Code("http://127.0.0.1:7337".to_owned())
    );
    assert_eq!(
        super::validate_pair_mode(Some("https://neha.example.com"), false, false, false, false)
            .unwrap(),
        super::PairMode::Code("https://neha.example.com".to_owned())
    );
    assert_eq!(
        super::validate_pair_mode(Some("http://127.0.0.1:7337"), false, false, false, true)
            .unwrap(),
        super::PairMode::Local(Some("http://127.0.0.1:7337".to_owned()))
    );
}

#[test]
fn a_pairing_token_names_its_space_and_takes_no_other_input() {
    // The two token inputs cannot be given together.
    let error =
        super::validate_pair_mode(Some("https://neha.example.com"), false, true, true, false)
            .unwrap_err()
            .to_string();
    assert!(
        error.contains("--connect") && error.contains("--connect-stdin"),
        "{error}"
    );

    // Without --space validation accepts either input: a direct connect
    // code names its own Space, while a one-time pairing token still
    // needs --space once the pasted text turns out to be a token.
    for (connect, connect_stdin, source, flag) in [
        (true, false, super::TokenInput::Interactive, "--connect"),
        (false, true, super::TokenInput::Stdin, "--connect-stdin"),
    ] {
        assert_eq!(
            super::validate_pair_mode(None, false, connect, connect_stdin, false).unwrap(),
            super::PairMode::Token {
                space_url: None,
                source,
            }
        );
        let error = super::token_space_url(None, source)
            .unwrap_err()
            .to_string();
        assert!(
            error.contains(&format!("{flag} needs --space <url>")),
            "{error}"
        );
    }

    // Neither combines with the older pairing inputs.
    let error =
        super::validate_pair_mode(Some("https://neha.example.com"), true, true, false, false)
            .unwrap_err()
            .to_string();
    assert!(
        error.contains("--connect pairs with a one-time pairing token")
            && error.contains("--pairing-code"),
        "{error}"
    );
    let error =
        super::validate_pair_mode(Some("https://neha.example.com"), false, false, true, true)
            .unwrap_err()
            .to_string();
    assert!(
        error.contains("--connect-stdin pairs with a one-time pairing token")
            && error.contains("--ticket-file"),
        "{error}"
    );

    // The mode keeps the normalized Space and how the token is read.
    assert_eq!(
        super::validate_pair_mode(Some("https://neha.example.com/"), false, true, false, false)
            .unwrap(),
        super::PairMode::Token {
            space_url: Some("https://neha.example.com".to_owned()),
            source: super::TokenInput::Interactive,
        }
    );
    assert_eq!(
        super::validate_pair_mode(Some("http://127.0.0.1:7337"), false, false, true, false)
            .unwrap(),
        super::PairMode::Token {
            space_url: Some("http://127.0.0.1:7337".to_owned()),
            source: super::TokenInput::Stdin,
        }
    );
}
