use super::super::activity::{
    consume_activity, consume_activity_for_observation, ensure_no_activity, pending_activity,
    record_activity,
};
use super::super::agent::{ActivityWindow, Bounds, MAX_ACTIVITY_WINDOWS_PER_APP, Observation};
use super::*;

#[test]
fn full_and_diff_trees_are_qualified_with_the_observation_token() {
    let full = "AX scope=window\n  - [0] AXWindow\n    - [3] AXButton \"Save\" actions=[\"Press\"]\n    [One child could not be read.]";
    assert_eq!(
        qualify_tree(full, "obs-2"),
        "AX scope=window\n  - @obs-2:e0 AXWindow\n    - @obs-2:e3 AXButton \"Save\" actions=[\"Press\"]\n    [One child could not be read.]"
    );
    let numbered = "\t0 AXWindow\n\t\t5 AXButton\n";
    assert_eq!(
        qualify_tree(numbered, "obs-1"),
        "\t@obs-1:e0 AXWindow\n\t\t@obs-1:e5 AXButton\n"
    );
    let diff = "+\t\t7 AXButton\n~\t\t8 AXTextField\n>9>7\nThe focused UI element is 8 AXTextField";
    assert_eq!(
        qualify_tree(diff, "obs-1"),
        "+\t\t@obs-1:e7 AXButton\n~\t\t@obs-1:e8 AXTextField\n>@obs-1:e9>@obs-1:e7\nThe focused UI element is @obs-1:e8 AXTextField"
    );
    // AXTreeDifference root rows have depth 0: numbered roots, inserted
    // rows with an anchor (`^root` or `^parent`), changed rows, and moved
    // rows whose second anchor is also an element identity.
    let roots = "0 AXWindow \"Doc\"\n+0^root AXWindow \"Doc\"\n~0 AXWindow \"Doc\"\n+3^12 AXButton \"Save\"\n+7>9 AXButton \"Cancel\"\n>7>9\n>8^root";
    assert_eq!(
        qualify_tree(roots, "obs-4"),
        "@obs-4:e0 AXWindow \"Doc\"\n+@obs-4:e0^root AXWindow \"Doc\"\n~@obs-4:e0 AXWindow \"Doc\"\n+@obs-4:e3^@obs-4:e12 AXButton \"Save\"\n+@obs-4:e7>@obs-4:e9 AXButton \"Cancel\"\n>@obs-4:e7>@obs-4:e9\n>@obs-4:e8^root"
    );
    // A non-numeric header line is never mistaken for a numbered row.
    assert_eq!(qualify_tree("AX scope=window", "obs-1"), "AX scope=window");
}

#[test]
fn a_tree_query_keeps_ancestor_structure_and_points_at_matches() {
    let tree = "- @obs-1:e0 AXWindow\n  - @obs-1:e1 AXGroup\n    - @obs-1:e2 AXButton \"Save\"\n    - @obs-1:e3 AXButton \"Cancel\"\n  - @obs-1:e4 AXMenu";
    let (filtered, matches, kept) = filter_tree(tree, "save");
    assert_eq!(matches, 1);
    assert_eq!(kept, 3);
    assert_eq!(
        filtered,
        "- @obs-1:e0 AXWindow\n  - @obs-1:e1 AXGroup\n    - @obs-1:e2 AXButton \"Save\"\n"
    );
    let (empty, matches, _) = filter_tree(tree, "missing");
    assert_eq!(matches, 0);
    assert!(empty.is_empty());
    // Long outputs stay bounded.
    let long = (0..1000)
        .map(|index| format!("- @obs-1:e{index} AXButton \"save {index}\""))
        .collect::<Vec<_>>()
        .join("\n");
    let (filtered, _, _) = filter_tree(&long, "save");
    assert!(filtered.len() < long.len());
    assert!(filtered.contains("[query output truncated]"));
    // A `+`/`~` diff row is indented after its marker, so its ancestors
    // stay in the query's context stack.
    let diff = "\t@obs-1:e0 AXWindow\n\t\t@obs-1:e1 AXButton \"Cancel\"\n+\t\t@obs-1:e2 AXButton \"Save\"\n~\t\t@obs-1:e3 AXButton \"Other\"";
    let (filtered, matches, kept) = filter_tree(diff, "Save");
    assert_eq!(matches, 1);
    assert_eq!(kept, 2);
    assert_eq!(
        filtered,
        "\t@obs-1:e0 AXWindow\n+\t\t@obs-1:e2 AXButton \"Save\"\n"
    );
}

#[test]
fn text_truncation_stays_on_a_character_boundary() {
    let mut text = "é".repeat(100);
    truncate_text(&mut text, 11);
    assert!(text.starts_with(&"é".repeat(5)));
    assert!(text.ends_with("[observation text truncated]\n"));
}

fn activity_value(app: &str, window: Option<&str>, source: &str) -> Value {
    let mut row = json!({"appHandle": app, "source": source});
    if let Some(window) = window {
        row["windowId"] = json!(window);
    }
    row
}

fn window_info(id: &str) -> WindowInfo {
    WindowInfo {
        id: id.to_owned(),
        title: String::new(),
        bounds: Bounds {
            x: 0.0,
            y: 0.0,
            width: 100.0,
            height: 100.0,
        },
        on_screen: true,
        on_current_space: Some(true),
        cache_only: false,
    }
}

#[test]
fn observations_consume_only_activity_at_or_before_their_boundary() {
    let mut state = BotAppState::default();
    let old = activity_value("h1", Some("w1"), "external-input");
    record_activity(&mut state, std::slice::from_ref(&old));
    let boundary = state.next_activity_seq;
    let new = activity_value("h1", Some("w1"), "external-input");
    record_activity(&mut state, &[new]);
    consume_activity(&mut state, "h1", Some("w1"), boundary);
    assert_eq!(
        pending_activity(&state, "h1", Some("w1")),
        Some((vec!["w1".to_owned()], true)),
        "activity captured after the boundary stays pending"
    );
    let boundary = state.next_activity_seq;
    consume_activity(&mut state, "h1", Some("w1"), boundary);
    assert_eq!(pending_activity(&state, "h1", Some("w1")), None);
    assert!(state.activity.is_empty());
}

#[test]
fn a_busy_application_folds_its_activity_into_a_fail_closed_bucket() {
    let mut state = BotAppState::default();
    let rows: Vec<Value> = (0..=MAX_ACTIVITY_WINDOWS_PER_APP)
        .map(|index| {
            let window = format!("w{index}");
            activity_value("h1", Some(&window), "external-input")
        })
        .collect();
    record_activity(&mut state, &rows);
    assert_eq!(
        state.activity.len(),
        1,
        "the per-window marks folded into one bucket"
    );
    let folded = state
        .activity
        .get(&("h1".to_owned(), ActivityWindow::Any))
        .copied()
        .expect("the fold keeps an Any mark");
    assert_eq!(
        folded.external_seq, state.next_activity_seq,
        "the fold preserves the largest sequence"
    );
    assert!(ensure_no_activity(&state, "h1", Some("w0")).is_err());
    assert!(ensure_no_activity(&state, "h1", Some("w128")).is_err());
    assert!(ensure_no_activity(&state, "h1", None).is_err());
    // A window-scoped observation does not consume the folded bucket.
    let boundary = state.next_activity_seq;
    consume_activity(&mut state, "h1", Some("w0"), boundary);
    assert!(ensure_no_activity(&state, "h1", Some("w0")).is_err());
    // An application-wide observation does, at its own boundary.
    consume_activity(&mut state, "h1", None, boundary);
    assert!(state.activity.is_empty());
}

#[test]
fn a_closed_window_drops_its_observations_but_never_its_activity() {
    let mut state = BotAppState::default();
    state
        .selector_refs
        .insert("sel-1".to_owned(), "app-1".to_owned());
    state.app_refs.insert("app-1".to_owned(), "h1".to_owned());
    for window in ["w1", "w2"] {
        state.windows.insert(window.to_owned(), "app-1".to_owned());
        state.insert_observation(
            format!("obs-{window}"),
            Observation {
                app_ref: "app-1".to_owned(),
                app_handle: "h1".to_owned(),
                window_id: Some(window.to_owned()),
                snapshot_id: "snap".to_owned(),
                elements: HashMap::new(),
                complete_elements: true,
                last_used: 0,
            },
        );
        state.latest_observation.insert(
            ("app-1".to_owned(), Some(window.to_owned())),
            format!("obs-{window}"),
        );
    }
    record_activity(
        &mut state,
        &[
            activity_value("h1", Some("w1"), "external-input"),
            activity_value("h1", Some("w2"), "external-input"),
        ],
    );
    update_window_maps(&mut state, "app-1", &[window_info("w2")], None, true);
    assert!(!state.windows.contains_key("w1"));
    assert!(state.observations.contains_key("obs-w2"));
    assert!(
        !state.observations.contains_key("obs-w1"),
        "a closed window's element references are dropped"
    );
    assert!(
        !state
            .latest_observation
            .contains_key(&("app-1".to_owned(), Some("w1".to_owned()))),
        "a closed window's latest observation is dropped"
    );
    assert!(
        ensure_no_activity(&state, "h1", Some("w1")).is_err(),
        "closing a window never discards its pending activity"
    );
    assert!(ensure_no_activity(&state, "h1", Some("w2")).is_err());
}

#[test]
fn windows_observation_clears_folded_activity_for_observed_window_and_keeps_siblings_blocked() {
    let mut state = BotAppState::default();
    let rows: Vec<Value> = (0..=MAX_ACTIVITY_WINDOWS_PER_APP)
        .map(|index| {
            let window = format!("w{index}");
            activity_value("h1", Some(&window), "external-input")
        })
        .collect();
    record_activity(&mut state, &rows);
    let boundary = state.next_activity_seq;
    // Activity that arrives on the observed window during getState must
    // survive consumption even as the pre-boundary folded bucket clears.
    record_activity(&mut state, &[activity_value("h1", Some("w1"), "other")]);
    let open = vec![window_info("w1"), window_info("w2")];
    consume_activity_for_observation(
        &mut state,
        "h1",
        Platform::Windows,
        Some("w1"),
        &open,
        boundary,
    );
    // The mid-read activity stays pending and still blocks w1, and w2 stays
    // fail-closed from the spilled pre-boundary folded mark.
    assert!(ensure_no_activity(&state, "h1", Some("w1")).is_err());
    assert!(ensure_no_activity(&state, "h1", Some("w2")).is_err());

    // Observing w1 again after the mid-read mark unblocks w1 while keeping
    // the unobserved sibling w2 fail-closed.
    let boundary_two = state.next_activity_seq;
    consume_activity_for_observation(
        &mut state,
        "h1",
        Platform::Windows,
        Some("w1"),
        &open,
        boundary_two,
    );
    assert!(
        ensure_no_activity(&state, "h1", Some("w1")).is_ok(),
        "observing w1 on Windows must clear the folded bucket for w1"
    );
    assert!(
        ensure_no_activity(&state, "h1", Some("w2")).is_err(),
        "unobserved open sibling w2 must stay blocked until it is observed"
    );
    // Observing w2 clears the final remaining mark cleanly.
    let boundary_three = state.next_activity_seq;
    consume_activity_for_observation(
        &mut state,
        "h1",
        Platform::Windows,
        Some("w2"),
        &open,
        boundary_three,
    );
    assert!(state.activity.is_empty());
}

#[test]
fn non_exhaustive_window_update_preserves_sibling_observations() {
    let mut state = BotAppState::default();
    state.windows.insert("w1".to_owned(), "app-1".to_owned());
    state.windows.insert("w2".to_owned(), "app-1".to_owned());
    state.insert_observation(
        "obs-w1".to_owned(),
        Observation {
            app_ref: "app-1".to_owned(),
            app_handle: "h1".to_owned(),
            window_id: Some("w1".to_owned()),
            snapshot_id: "s1".to_owned(),
            elements: HashMap::new(),
            complete_elements: true,
            last_used: 0,
        },
    );
    state.insert_observation(
        "obs-w2".to_owned(),
        Observation {
            app_ref: "app-1".to_owned(),
            app_handle: "h1".to_owned(),
            window_id: Some("w2".to_owned()),
            snapshot_id: "s2".to_owned(),
            elements: HashMap::new(),
            complete_elements: true,
            last_used: 0,
        },
    );
    update_window_maps(&mut state, "app-1", &[window_info("w1")], Some("w1"), false);
    assert!(state.windows.contains_key("w2"));
    assert!(state.observations.contains_key("obs-w2"));
}

#[test]
fn extract_app_identity_reads_real_windows_and_macos_authorization_shapes() {
    let windows_row = json!({
        "id": "MSEdge",
        "identity": null,
        "name": "Microsoft Edge",
        "isRunning": true,
    });
    let windows_get = json!({
        "appHandle": "win-h-1",
        "name": "Microsoft Edge",
        "running": true,
        "authorization": {
            "id": "windows-auth-hash",
            "name": "Microsoft Edge",
            "iconPath": "shell:AppsFolder\\MSEdge",
            "attributes": {
                "windows.aumid": ["MSEdge"],
                "windows.executablePath": [
                    r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe",
                ],
            },
        },
    });
    let identity = extract_app_identity(
        Platform::Windows,
        windows_row.as_object(),
        windows_get.as_object().unwrap(),
        "MSEdge",
        "Microsoft Edge",
    );
    assert_eq!(identity.canonical_app_id, "aumid:msedge");
    assert_eq!(
        identity.authorization_id.as_deref(),
        Some("windows-auth-hash")
    );
    assert_eq!(identity.bundle_id, None);
    assert_eq!(identity.list_identity, None);
    assert_eq!(
        identity.executables,
        vec![r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe"]
    );
    assert_eq!(identity.aumids, vec!["MSEdge"]);
    assert_eq!(identity.selector.as_deref(), Some("MSEdge"));

    // A UWP/Store app shares ApplicationFrameHost.exe with other packaged
    // apps; its AUMID selector must stay the identity.
    let calculator_row = json!({
        "id": "Microsoft.WindowsCalculator_8wekyb3d8bbwe!App",
        "identity": null,
        "name": "Calculator",
        "isRunning": true,
    });
    let calculator_get = json!({
        "appHandle": "win-h-2",
        "name": "Calculator",
        "running": true,
        "authorization": {
            "id": "calculator-auth",
            "name": "Calculator",
            "attributes": {
                "windows.aumid": ["Microsoft.WindowsCalculator_8wekyb3d8bbwe!App"],
                "windows.executablePath": [r"C:\WINDOWS\SYSTEM32\APPLICATIONFRAMEHOST.EXE"],
            },
        },
    });
    let calculator = extract_app_identity(
        Platform::Windows,
        calculator_row.as_object(),
        calculator_get.as_object().unwrap(),
        "Microsoft.WindowsCalculator_8wekyb3d8bbwe!App",
        "Calculator",
    );
    assert_eq!(
        calculator.canonical_app_id,
        "aumid:microsoft.windowscalculator_8wekyb3d8bbwe!app"
    );

    // An unpackaged Win32 app has an absolute executable path as its selector.
    let wechat_row = json!({
        "id": r"C:\Program Files\WeChat\WeChat.exe",
        "identity": null,
        "name": "WeChat",
        "isRunning": true,
    });
    let wechat_get = json!({"appHandle": "win-h-3", "name": "WeChat", "running": true});
    let wechat = extract_app_identity(
        Platform::Windows,
        wechat_row.as_object(),
        wechat_get.as_object().unwrap(),
        r"C:\Program Files\WeChat\WeChat.exe",
        "WeChat",
    );
    assert_eq!(wechat.canonical_app_id, "wechat.exe");
    assert_eq!(
        wechat.executables,
        vec![r"C:\Program Files\WeChat\WeChat.exe"]
    );
    assert!(wechat.aumids.is_empty());

    // macOS carries the executable path under authorization.
    let notes_row = json!({
        "pid": 42,
        "name": "Notes",
        "bundleId": "com.apple.Notes",
        "identity": "/Applications/Notes.app",
        "isRunning": true,
    });
    let notes_get = json!({
        "appHandle": "mac-h-1",
        "pid": 42,
        "name": "Notes",
        "bundleId": "com.apple.Notes",
        "running": true,
        "authorization": {
            "id": "mac-auth-hash",
            "name": "Notes",
            "executablePath": "/Applications/Notes.app/Contents/MacOS/Notes",
        },
    });
    let notes = extract_app_identity(
        Platform::MacOs,
        notes_row.as_object(),
        notes_get.as_object().unwrap(),
        "42",
        "Notes",
    );
    assert_eq!(notes.canonical_app_id, "com.apple.notes");
    assert_eq!(notes.authorization_id.as_deref(), Some("mac-auth-hash"));
    assert_eq!(notes.bundle_id.as_deref(), Some("com.apple.Notes"));
    assert_eq!(
        notes.list_identity.as_deref(),
        Some("/Applications/Notes.app")
    );
    assert_eq!(
        notes.executables,
        vec!["/Applications/Notes.app/Contents/MacOS/Notes"]
    );
    assert!(notes.aumids.is_empty());

    // A standalone macOS binary without a bundle id upgrades from name:... to
    // its executable basename.
    let tool_row = json!({
        "pid": 43,
        "name": "Tool",
        "identity": null,
        "isRunning": true,
    });
    let tool_get = json!({
        "appHandle": "mac-h-2",
        "pid": 43,
        "name": "Tool",
        "running": true,
        "authorization": {
            "id": "tool-auth",
            "name": "Tool",
            "executablePath": "/opt/tools/Tool",
        },
    });
    let tool = extract_app_identity(
        Platform::MacOs,
        tool_row.as_object(),
        tool_get.as_object().unwrap(),
        "43",
        "Tool",
    );
    assert_eq!(tool.canonical_app_id, "tool");
    assert_eq!(tool.bundle_id, None);
    assert_eq!(tool.list_identity, None);
    assert_eq!(tool.executables, vec!["/opt/tools/Tool"]);
}

#[test]
fn extract_app_identity_keeps_legacy_helper_fallbacks() {
    // macOS helper without authorization: bundleId wins, then name:.
    let notes_row = json!({"pid": 42, "name": "Notes", "isRunning": true});
    let notes_get = json!({
        "appHandle": "h1",
        "name": "Notes",
        "bundleId": "com.apple.Notes",
        "running": true,
    });
    let notes = extract_app_identity(
        Platform::MacOs,
        notes_row.as_object(),
        notes_get.as_object().unwrap(),
        "42",
        "Notes",
    );
    assert_eq!(notes.canonical_app_id, "com.apple.notes");
    assert_eq!(notes.authorization_id, None);
    assert!(notes.executables.is_empty());

    let unnamed_row = json!({"pid": 43, "name": "My Tool", "isRunning": true});
    let unnamed_get = json!({"appHandle": "h2", "name": "My Tool", "running": true});
    let unnamed = extract_app_identity(
        Platform::MacOs,
        unnamed_row.as_object(),
        unnamed_get.as_object().unwrap(),
        "43",
        "My Tool",
    );
    assert_eq!(unnamed.canonical_app_id, "name:my-tool");
    assert_eq!(unnamed.authorization_id, None);

    // A Windows helper without an id uses its pid as the selector, so the
    // selector is not mistaken for an AUMID; the display name is the fallback.
    let old_row = json!({"pid": 77, "name": "My Tool", "isRunning": true});
    let old_get = json!({"appHandle": "h3", "name": "My Tool", "running": true});
    let old = extract_app_identity(
        Platform::Windows,
        old_row.as_object(),
        old_get.as_object().unwrap(),
        "77",
        "My Tool",
    );
    assert_eq!(old.canonical_app_id, "name:my-tool");
    assert!(old.aumids.is_empty());
    assert!(old.executables.is_empty());
    assert_eq!(old.selector.as_deref(), Some("77"));

    // A Windows legacy executable path still protects and names the app when
    // the helper has no id.
    let legacy_row = json!({
        "pid": 78,
        "name": "Notes",
        "identity": r"C:\Program Files\Notes\Notes.exe",
        "isRunning": true,
    });
    let legacy_get = json!({"appHandle": "h4", "name": "Notes", "running": true});
    let legacy = extract_app_identity(
        Platform::Windows,
        legacy_row.as_object(),
        legacy_get.as_object().unwrap(),
        "78",
        "Notes",
    );
    assert_eq!(legacy.canonical_app_id, "notes.exe");
    assert_eq!(
        legacy.executables,
        vec![r"C:\Program Files\Notes\Notes.exe"]
    );
    assert!(legacy.aumids.is_empty());
}

#[test]
fn authorize_app_requires_tracked_handle_identity_and_protection() {
    let mut state = BotAppState::default();
    state.app_refs.insert("app-1".to_owned(), "h1".to_owned());
    state
        .app_names
        .insert("app-1".to_owned(), "Notes".to_owned());

    // An old Space sends no authorization; the local handle check still runs.
    assert!(authorize_app(&state, "app-1", Some("h1"), None).is_ok());
    assert_eq!(
        authorize_app(&state, "app-1", Some("h2"), None)
            .unwrap_err()
            .code,
        "STALE_APP"
    );
    assert_eq!(
        authorize_app(&state, "app-2", None, None).unwrap_err().code,
        "STALE_APP"
    );

    // A current Space requires a recorded non-empty canonical identity.
    assert_eq!(
        authorize_app(&state, "app-1", Some("h1"), Some("name:notes"))
            .unwrap_err()
            .code,
        APP_NOT_AUTHORIZED_CODE
    );
    state.app_identities.insert(
        "app-1".to_owned(),
        AppIdentity {
            canonical_app_id: String::new(),
            ..AppIdentity::default()
        },
    );
    assert_eq!(
        authorize_app(&state, "app-1", Some("h1"), Some("name:notes"))
            .unwrap_err()
            .code,
        APP_NOT_AUTHORIZED_CODE
    );
    state.app_identities.insert(
        "app-1".to_owned(),
        AppIdentity {
            canonical_app_id: "name:notes".to_owned(),
            ..AppIdentity::default()
        },
    );
    assert!(authorize_app(&state, "app-1", Some("h1"), Some("name:notes")).is_ok());
    assert_eq!(
        authorize_app(&state, "app-1", Some("h1"), Some("name:other"))
            .unwrap_err()
            .code,
        APP_NOT_AUTHORIZED_CODE
    );

    // Every executable and AUMID is checked fail-closed for protection, even
    // when the Space sends no authorization.
    state.app_identities.insert(
        "app-1".to_owned(),
        AppIdentity {
            canonical_app_id: "aumid:contoso.vault".to_owned(),
            executables: vec![
                r"C:\Apps\Normal.exe".to_owned(),
                r"C:\Users\u\AppData\Local\1Password\app\8\1Password.exe".to_owned(),
            ],
            ..AppIdentity::default()
        },
    );
    state
        .app_names
        .insert("app-1".to_owned(), "My Vault".to_owned());
    let error = authorize_app(&state, "app-1", Some("h1"), None).unwrap_err();
    assert_eq!(error.code, "PROTECTED_APP");
    assert_eq!(error.message, PROTECTED_APP_REFUSAL);
    assert_eq!(
        protected_identity_reason(
            "My Vault",
            &AppIdentity {
                canonical_app_id: "aumid:one".to_owned(),
                aumids: vec!["1Password".to_owned()],
                ..AppIdentity::default()
            }
        ),
        Some(PROTECTED_APP_REFUSAL)
    );
    assert_eq!(
        protected_identity_reason(
            "Microsoft Edge",
            &AppIdentity {
                canonical_app_id: "aumid:msedge".to_owned(),
                executables: vec![
                    r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe".to_owned()
                ],
                aumids: vec!["MSEdge".to_owned()],
                ..AppIdentity::default()
            }
        ),
        None
    );
}

#[test]
fn reverse_domain_aumids_are_refused_as_protected_credential_apps() {
    for aumid in [
        "com.bitwarden.desktop",
        "org.keepassxc.keepassxc",
        "me.proton.pass.electron",
    ] {
        let identity = AppIdentity {
            canonical_app_id: format!("aumid:{}", aumid.to_ascii_lowercase()),
            aumids: vec![aumid.to_owned()],
            ..AppIdentity::default()
        };
        assert_eq!(
            protected_identity_reason("My Vault", &identity),
            Some(PROTECTED_APP_REFUSAL),
            "reverse-domain AUMID {aumid}"
        );
    }
}
