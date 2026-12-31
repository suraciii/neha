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
