//! The Space summary and the Space invitation link through the built CLI.

use super::*;

#[tokio::test(flavor = "multi_thread")]
async fn space_info_prints_the_selected_space_as_text_and_json() {
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = directory.path().join("session").join("credential.json");
    let (_server, url, invite) = serve(&home);
    let invite = invite.expect("a fresh Space prints an invitation");
    run(&home, &credential, &["join", &invite, "--name", "Ada"]);
    let origin = canonical_local_origin(&home, &url);

    let text = run(&home, &credential, &["space", "info"]);
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines[0], "Space: Ada");
    assert_eq!(lines[1], format!("Origin: {origin}"));
    assert_eq!(lines[2], "Computers:");
    assert!(
        lines[3] == "  Hosted: yes" || lines[3] == "  Hosted: no",
        "the Hosted row is a plain yes or no: {}",
        lines[3]
    );
    assert_eq!(lines[4], "  Local: yes");
    assert_eq!(
        lines[5], "  SSH: yes",
        "a Local deployment without a proxy reaches SSH hosts"
    );
    assert_eq!(lines.len(), 6, "{text}");

    let answer: serde_json::Value =
        serde_json::from_str(&run(&home, &credential, &["space", "info", "--json"]))
            .expect("--json prints one JSON object");
    assert_eq!(answer["name"], json!("Ada"));
    assert_eq!(answer["origin"], json!(origin));
    assert!(answer["computers"]["hosted"].is_boolean());
    assert_eq!(answer["computers"]["local"], json!(true));
    assert_eq!(answer["computers"]["ssh"]["available"], json!(true));
    assert_eq!(
        answer["computers"]["ssh"]["public_hosts_only"],
        json!(false)
    );
    assert_eq!(answer["computers"]["ssh"]["refusal_reason"], json!(null));
}

#[tokio::test(flavor = "multi_thread")]
async fn space_invite_prints_its_link_once_and_lands_on_a_managed_board() {
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = directory.path().join("session").join("credential.json");
    let (_server, _url, setup) = serve(&home);
    let setup = setup.expect("a fresh Space prints its invitation");
    run(&home, &credential, &["join", &setup, "--name", "Ada"]);

    // A labelled link prints once and `neha invitation list` shows it.
    let created = run(
        &home,
        &credential,
        &["space", "invite", "--label", "Grace", "--max-uses", "3"],
    );
    let link = field(&created, "Invitation: ");
    assert!(link.contains("/space-invite#"), "{created}");
    assert!(
        created.contains("up to 3 Accounts as a Member and is shown only once."),
        "{created}"
    );
    assert_eq!(created.matches("/space-invite#").count(), 1, "{created}");
    let listed = run(&home, &credential, &["invitation", "list"]);
    let row = listed
        .lines()
        .find(|line| line.contains("Grace"))
        .unwrap_or_else(|| panic!("the link is listed:\n{listed}"));
    assert!(row.contains("link") && row.contains("pending"), "{row}");

    // A landing names a Board the caller manages; the Space answers with a link.
    let board = first_word(&field(
        &run(&home, &credential, &["board", "create", "--name", "Plan"]),
        "Created Board ",
    ))
    .trim_end_matches('.')
    .to_owned();
    let created = run(&home, &credential, &["space", "invite", "--board", &board]);
    assert!(
        field(&created, "Invitation: ").contains("/space-invite#"),
        "{created}"
    );
    assert!(
        created.contains("lands on that Board and is shown only once."),
        "{created}"
    );

    // A Board outside this Space is refused without a link on stdout.
    let refused = cli(
        &home,
        &credential,
        &[
            "space",
            "invite",
            "--board",
            "01890a5d-ac96-774b-bcce-b302099a80ff",
        ],
    );
    assert!(!refused.status.success(), "{refused:?}");
    assert!(refused.stdout.is_empty(), "{refused:?}");
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(
        stderr.contains("names nothing you can read here"),
        "{stderr}"
    );
    assert!(
        stderr.contains("the deployment refused (not_found)"),
        "{stderr}"
    );
    assert!(!stderr.contains("space-invite#"), "{stderr}");

    // Both landings never reach the Space.
    let mut argv = vec!["space", "invite", "--board", &board, "--group", &board];
    let both = cli(&home, &credential, &argv);
    assert!(!both.status.success());
    assert!(
        String::from_utf8_lossy(&both.stderr).contains("cannot be used with"),
        "{both:?}"
    );
    // `--max-uses 0` creates an unlimited link, matching `invitation create`,
    // while values above 10000 are refused by the Space.
    let unlimited = run(&home, &credential, &["space", "invite", "--max-uses", "0"]);
    assert!(
        unlimited.contains("admits multiple Accounts as a Member until revoked or expired"),
        "{unlimited}"
    );
    argv.truncate(2);
    argv.extend(["--max-uses", "10001"]);
    let capped = cli(&home, &credential, &argv);
    assert!(!capped.status.success());
    assert!(
        String::from_utf8_lossy(&capped.stderr).contains("10000"),
        "{capped:?}"
    );
}

/// Space policy, Hosted Computer limits, and the review Model through the
/// built CLI against a fake Space.
#[tokio::test(flavor = "multi_thread")]
async fn space_policy_quota_and_review_model_commands_read_and_send_the_named_change() {
    use neha::error::ErrorCode::InvalidArgument;
    use neha::id::Id;
    use neha::surface::CommandCall;

    let model = Id::new();
    let (url, commands, space) = fake_space(move |command| match command {
        CommandCall::SpaceSettings => Ok(json!({
            "welcome_bot": true,
            "standing_work_paused": false,
            "allow_personal_providers": true,
            "default_thinking": null,
            "default_thinking_preference": null,
            "hosted": true,
            "your_spaces_url": null,
            "space_name": "Work",
        })),
        CommandCall::PreferenceList => Ok(json!({
            "in_flight_mode": "steer",
            "approval_mode": "standard",
            "auto_review_available": true,
            "review_model_configured": model,
            "review_model_effective": {"id": model, "name": "Reviewer", "source": "space"},
        })),
        CommandCall::ComputerCapabilities => Ok(json!({
            "desktops": true,
            "limit": 3,
            "used": 1,
            "space_limit": 10,
            "space_used": 4,
            "always_on": false,
        })),
        CommandCall::SpaceUpdate {
            welcome_bot,
            standing_work_paused,
            allow_personal_providers,
        } => {
            // Only the named policy travels; the retired flag stays absent.
            assert!(welcome_bot.is_none(), "the retired flag stays absent");
            Ok(json!({
                "welcome_bot": true,
                "standing_work_paused": standing_work_paused.unwrap_or(false),
                "allow_personal_providers": allow_personal_providers.unwrap_or(true),
                "user": Id::new(),
            }))
        }
        CommandCall::SpaceQuotasUpdate {
            desktops_per_user,
            desktops_per_space,
        } => Ok(json!({
            "desktops_per_user": desktops_per_user,
            "desktops_per_space": desktops_per_space,
            "user": Id::new(),
        })),
        CommandCall::SpaceReviewModelSet { model } => Ok(json!({"model": model})),
        other => Err((
            InvalidArgument,
            format!("the fake Space did not expect {other:?}"),
        )),
    });
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = fake_credential(directory.path(), &url);
    let model = model.to_string();

    // The reads print the policy, the review Model, and the limits in full.
    assert_eq!(
        run(&home, &credential, &["space", "settings"]),
        format!(
            concat!(
                "Space settings:\n",
                "  allow personal models: yes\n",
                "  automations paused: no\n",
                "  review model: {model}\n",
                "  review model effective: Reviewer (space)\n",
            ),
            model = model
        )
    );
    assert_eq!(
        run(&home, &credential, &["space", "review-model"]),
        format!(
            "  review model: {model}\n  review model effective: Reviewer (space)\n",
            model = model
        )
    );
    // The long-standing preference listing keeps its unindented lines.
    assert_eq!(
        run(&home, &credential, &["preference", "show"]),
        format!(
            concat!(
                "in-flight mode: steer\n",
                "approval mode: standard\n",
                "review model: {model}\n",
                "review model effective: Reviewer (space)\n",
            ),
            model = model
        )
    );
    assert_eq!(
        run(&home, &credential, &["space", "quotas"]),
        concat!(
            "Space quotas:\n",
            "  Hosted Computers per User: 3 (1 used)\n",
            "  Hosted Computers per Space: 10 (4 used)\n",
        )
    );

    // A change sends only the flags it names and prints the recorded policy.
    assert_eq!(
        run(
            &home,
            &credential,
            &["space", "settings", "set", "--pause-automations", "true"]
        ),
        concat!(
            "Space settings:\n",
            "  allow personal models: yes\n",
            "  automations paused: yes\n",
        )
    );
    run(
        &home,
        &credential,
        &[
            "space",
            "settings",
            "set",
            "--allow-personal-providers",
            "false",
        ],
    );
    assert_eq!(
        run(
            &home,
            &credential,
            &[
                "space",
                "quotas",
                "set",
                "--per-user",
                "2",
                "--per-space",
                "5"
            ]
        ),
        concat!(
            "Hosted Computer limits saved.\n",
            "  per User: 2\n",
            "  per Space: 5\n",
        )
    );
    assert_eq!(
        run(
            &home,
            &credential,
            &["space", "review-model", "set", &model]
        ),
        format!("review model: {model}\n", model = model)
    );
    assert_eq!(
        run(&home, &credential, &["space", "review-model", "clear"]),
        "review model: follow automatic\n"
    );
    // A change that names nothing is refused by the parser, not the Space.
    let empty = cli(&home, &credential, &["space", "settings", "set"]);
    assert!(!empty.status.success());

    let commands = commands.lock().unwrap();
    let patches = commands
        .iter()
        .filter_map(|command| match command {
            CommandCall::SpaceUpdate {
                welcome_bot,
                standing_work_paused,
                allow_personal_providers,
            } => Some((
                *welcome_bot,
                *standing_work_paused,
                *allow_personal_providers,
            )),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(
        patches,
        vec![(None, Some(true), None), (None, None, Some(false)),],
        "each change carried only its named policy: {commands:?}"
    );
    assert!(matches!(
        commands.as_slice(),
        [
            CommandCall::SpaceSettings,
            CommandCall::PreferenceList,
            CommandCall::PreferenceList,
            CommandCall::PreferenceList,
            CommandCall::ComputerCapabilities,
            CommandCall::SpaceUpdate { .. },
            CommandCall::SpaceUpdate { .. },
            CommandCall::SpaceQuotasUpdate { .. },
            CommandCall::SpaceReviewModelSet { model: Some(_) },
            CommandCall::SpaceReviewModelSet { model: None },
        ]
    ));
    drop(commands);
    space.abort();
}

/// `neha preference review-model` keeps working and says where it moved.
#[tokio::test(flavor = "multi_thread")]
async fn preference_review_model_alias_still_writes_and_points_at_space_review_model() {
    use neha::id::Id;
    use neha::surface::CommandCall;

    let (url, commands, space) = fake_space(move |command| match command {
        CommandCall::SpaceReviewModelSet { model } => Ok(json!({"model": model})),
        other => Err((
            neha::error::ErrorCode::InvalidArgument,
            format!("the fake Space did not expect {other:?}"),
        )),
    });
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = fake_credential(directory.path(), &url);
    let model = Id::new();
    let model_text = model.to_string();

    let chosen = cli(
        &home,
        &credential,
        &["preference", "review-model", &model_text],
    );
    assert!(chosen.status.success(), "{chosen:?}");
    assert_eq!(
        String::from_utf8_lossy(&chosen.stdout),
        format!("review model: {model}\n"),
        "stdout keeps the line older scripts read"
    );
    let stderr = String::from_utf8_lossy(&chosen.stderr);
    assert!(
        stderr.contains("`neha preference review-model` moved to `neha space review-model`"),
        "the migration note goes to stderr: {stderr}"
    );
    let cleared = cli(
        &home,
        &credential,
        &["preference", "review-model", "--clear"],
    );
    assert!(cleared.status.success(), "{cleared:?}");
    assert_eq!(
        String::from_utf8_lossy(&cleared.stdout),
        "review model: follow automatic\n"
    );

    let commands = commands.lock().unwrap();
    assert!(matches!(
        commands.as_slice(),
        [
            CommandCall::SpaceReviewModelSet { model: Some(_) },
            CommandCall::SpaceReviewModelSet { model: None },
        ]
    ));
    drop(commands);
    space.abort();
}
