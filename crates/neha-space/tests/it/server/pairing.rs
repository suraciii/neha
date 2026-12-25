//! Computer pairing attempts, claims, and channel greetings.

use super::*;

#[tokio::test(flavor = "multi_thread")]
async fn a_hosted_computer_is_always_sandboxed() {
    let (_dir, running, invite) = running().await;
    let mut socket = admin_socket(&running, &invite).await;
    let created = command(&mut socket, Id::new(), add_bot("Scout", None)).await;
    let computer: Id = serde_json::from_value(created["computer"]["id"].clone()).unwrap();
    assert_eq!(created["computer"]["kind"], "hosted");
    assert_eq!(created["computer"]["sandboxed"], json!(true));
    assert_eq!(
        created["computer"]["supports_grants"],
        json!(false),
        "a Hosted Computer serves no granted folders"
    );
    assert_eq!(created["computer"]["supports_full_access"], json!(false));

    let listed = command(&mut socket, Id::new(), CommandCall::ComputerList).await;
    let listed = listed
        .as_array()
        .unwrap()
        .iter()
        .find(|view| view["id"] == json!(computer))
        .unwrap();
    assert_eq!(listed["kind"], "hosted");
    assert_eq!(
        listed["sandboxed"],
        json!(true),
        "a Hosted Computer always runs in the Space's sandbox"
    );
    assert!(
        listed.get("paired").is_none(),
        "a Hosted Computer has no pairing credential"
    );

    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_computer_reports_the_origin_its_commands_should_use() {
    let (_dir, running, invite) = running().await;
    let mut socket = admin_socket(&running, &invite).await;
    let (computer, machine) = paired_computer(&mut socket, &running).await;
    let mut device = raw_computer(&running, &machine).await;
    send_hello_with_origin(
        &mut device,
        CHANNEL_VERSION,
        &computer.to_string(),
        true,
        AccessCapabilities::SUPPORTED,
        Some("https://space.example.com".to_owned()),
    )
    .await;
    wait_online(&mut socket, computer).await;

    assert_eq!(
        running.test_fields().links.origin(computer),
        Some("https://space.example.com".to_owned()),
        "the Space keeps the origin the daemon reported"
    );

    // A malformed origin would put another host in front of a run token, so
    // the handshake is refused rather than stored.
    let mut invalid = raw_computer(&running, &machine).await;
    send_hello_with_origin(
        &mut invalid,
        CHANNEL_VERSION,
        &computer.to_string(),
        true,
        AccessCapabilities::SUPPORTED,
        Some("https://user:secret@space.example.com/path".to_owned()),
    )
    .await;
    assert!(
        closed(&mut invalid).await,
        "a malformed origin closes the channel"
    );

    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_greeting_workspace_is_normalized_before_it_is_reported() {
    let (_dir, running, invite) = running().await;
    let mut socket = admin_socket(&running, &invite).await;
    let fields = running.test_fields();
    let links = fields.links;
    let wait_link = |computer: Id| async move {
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            if let Some(link) = links.link(computer) {
                return link;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "the greeting published no link"
            );
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    };

    // Windows canonicalizes a directory with a verbatim prefix; the Space
    // strips it and reports the drive-letter spelling.
    let windows_token = machine_token_n(61);
    let (computer, _) = paired_computer_with_token(&mut socket, &running, &windows_token).await;
    let mut device = raw_computer(&running, &windows_token).await;
    send_hello_with_report_workspace(
        &mut device,
        CHANNEL_VERSION,
        &computer.to_string(),
        r"\\?\C:\Users\Ada\Neha",
        false,
        AccessCapabilities {
            grants: true,
            full_access: true,
            supports_cwd: true,
            path_style: neha::folder::PathStyle::Windows,
            sandboxed: false,
        },
        None,
        None,
        None,
    )
    .await;
    let link = wait_link(computer).await;
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        if link.reported_workspace().as_deref() == Some(r"C:\Users\Ada\Neha") {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the verbatim greeting was not normalized: {:?}",
            link.reported_workspace()
        );
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }

    // A root or UNC path is not a recorded workspace and is not reported: the
    // view keeps the recorded Workspace instead.
    for (seed, workspace, style, recorded) in [
        (62, "/", neha::folder::PathStyle::Posix, MACHINE_WORKSPACE),
        (
            63,
            r"\\server\share",
            neha::folder::PathStyle::Windows,
            MACHINE_WORKSPACE,
        ),
    ] {
        let token = machine_token_n(seed);
        let (computer, _) = paired_computer_with_token(&mut socket, &running, &token).await;
        let mut device = raw_computer(&running, &token).await;
        send_hello_with_report_workspace(
            &mut device,
            CHANNEL_VERSION,
            &computer.to_string(),
            workspace,
            false,
            AccessCapabilities {
                grants: true,
                full_access: true,
                supports_cwd: true,
                path_style: style,
                sandboxed: false,
            },
            None,
            None,
            None,
        )
        .await;
        let link = wait_link(computer).await;
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        assert_eq!(
            link.reported_workspace(),
            None,
            "{workspace:?} must not be reported"
        );
        let listed = command(&mut socket, Id::new(), CommandCall::ComputerList).await;
        let shown = listed
            .as_array()
            .unwrap()
            .iter()
            .find(|view| view["id"] == json!(computer))
            .expect("the listed Computer");
        assert_eq!(shown["working_dir"], json!(recorded));
    }

    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_local_ticket_pairing_backfills_the_default_local_workspace() {
    let (_dir, running, invite) = running().await;
    let session = join(&running, &invite, "Ada", "correct horse battery").await;
    let owner: Id = serde_json::from_value(session["account"]["id"].clone()).unwrap();
    let token = session["token"].as_str().unwrap().to_owned();
    let existing = {
        let state = running.test_fields().state.read().unwrap();
        state
            .computers
            .values()
            .find(|view| view.owner == owner && view.space && view.kind == "local")
            .map(|view| (view.id, view.working_dir.clone()))
    };
    let computer = match existing {
        Some((computer, workspace)) => {
            assert_eq!(
                workspace, "",
                "a default Local Computer starts with the empty placeholder"
            );
            computer
        }
        None => {
            let computer = Id::new();
            running
                .append_for_test(neha_space::AppendRequest::new(
                    Id::new(),
                    "seed-default-local",
                    vec![EventDraft::new(
                        EventKind::ComputerCreated,
                        Author::User(owner),
                        json!({
                            "computer": computer,
                            "owner": owner,
                            "kind": "local",
                            "workspace": "",
                            "name": "This computer",
                            "sharing": "shared",
                            "space": true,
                        }),
                    )],
                ))
                .await
                .unwrap();
            computer
        }
    };
    let http = crate::server::http_client();
    let issued: Value = http
        .post(format!("{}/api/computer/ticket", running.url()))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let ticket = issued["ticket"].as_str().unwrap().to_owned();

    // An invalid workspace is refused before the one-time ticket is claimed.
    let refused = http
        .post(format!("{}/api/computer/pair", running.url()))
        .json(&json!({"ticket": ticket, "workspace": "/"}))
        .send()
        .await
        .unwrap();
    assert_eq!(refused.status(), reqwest::StatusCode::BAD_REQUEST);
    let refused: Value = refused.json().await.unwrap();
    assert_eq!(refused["code"], "invalid_argument");

    // The same ticket still pairs, and the adopted default Local Computer
    // records the workspace the machine reported (keeping its trailing space).
    let paired = http
        .post(format!("{}/api/computer/pair", running.url()))
        .json(&json!({"ticket": ticket, "workspace": "/var/tmp/Neha "}))
        .send()
        .await
        .unwrap();
    assert_eq!(paired.status(), reqwest::StatusCode::OK);
    let paired: Value = paired.json().await.unwrap();
    assert_eq!(paired["computer"], json!(computer));
    let recorded = running
        .test_fields()
        .state
        .read()
        .unwrap()
        .computers
        .get(&computer)
        .unwrap()
        .working_dir
        .clone();
    assert_eq!(
        recorded, "/var/tmp/Neha ",
        "the default Local Computer adopts the paired workspace"
    );

    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_new_computer_declares_no_access_until_it_greets() {
    let (_dir, running, invite) = running().await;
    let mut socket = admin_socket(&running, &invite).await;
    let (_device, code) = pair_machine(&running).await;
    let added = command(&mut socket, Id::new(), add_computer(&code)).await;
    let computer: Id = serde_json::from_value(added["id"].clone()).unwrap();

    // The pairing answer matches the listing: before the handshake the
    // machine serves no access and its sandbox is unknown.
    assert_eq!(added["online"], json!(false));
    assert_eq!(added["supports_grants"], json!(false));
    assert_eq!(added["supports_full_access"], json!(false));
    assert_eq!(added["sandboxed"], Value::Null);
    let listed = command(&mut socket, Id::new(), CommandCall::ComputerList).await;
    let listed = listed
        .as_array()
        .unwrap()
        .iter()
        .find(|view| view["id"] == json!(computer))
        .unwrap();
    assert_eq!(listed, &added, "the answer is the listing view");

    // After the handshake the view names what the machine declared.
    let mut device = connect_computer(&running, &machine_token(), computer).await;
    wait_online(&mut socket, computer).await;
    let listed = command(&mut socket, Id::new(), CommandCall::ComputerList).await;
    let listed = listed
        .as_array()
        .unwrap()
        .iter()
        .find(|view| view["id"] == json!(computer))
        .unwrap();
    assert_eq!(listed["sandboxed"], json!(true));
    assert_eq!(listed["supports_grants"], json!(true));

    device.close(None).await.unwrap();
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn pairing_a_machine_over_http_adds_a_real_computer() {
    let (_dir, running, invite) = running().await;
    let mut socket = admin_socket(&running, &invite).await;
    // A managed Computer exists first, so creation order is observable.
    let managed = command(
        &mut socket,
        Id::new(),
        add_bot_on("Managed", Some(BotComputer::Hosted)),
    )
    .await;
    let managed_computer: Id = serde_json::from_value(managed["computer"]["id"].clone()).unwrap();

    let (device, code) = pair_machine(&running).await;
    let pending = poll_pairing(&running, &device, &machine_poll()).await;
    assert_eq!(pending.status(), reqwest::StatusCode::OK);
    let pending: Value = pending.json().await.unwrap();
    assert_eq!(pending, json!({"state": "pending"}));
    assert_eq!(
        poll_pairing(&running, &device, "AAAA").await.status(),
        reqwest::StatusCode::NOT_FOUND,
        "a wrong poll secret names no pairing"
    );
    assert_eq!(
        poll_pairing(&running, "unknown-device", &machine_poll())
            .await
            .status(),
        reqwest::StatusCode::NOT_FOUND
    );

    let added = command(&mut socket, Id::new(), add_computer(&code)).await;
    let computer: Id = serde_json::from_value(added["id"].clone()).unwrap();
    assert_eq!(added["kind"], "local");
    assert_eq!(added["online"], false);
    assert_eq!(added["working_dir"], MACHINE_WORKSPACE);

    // The machine learns which Computer it controls.
    let approved: Value = poll_pairing(&running, &device, &machine_poll())
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(approved, json!({"state": "approved", "computer": computer}));

    let listed = command(&mut socket, Id::new(), CommandCall::ComputerList).await;
    let views = listed.as_array().unwrap();
    let managed_pos = views
        .iter()
        .position(|view| view["id"] == json!(managed_computer))
        .expect("managed Computer is listed");
    let local_pos = views
        .iter()
        .position(|view| view["id"] == json!(computer))
        .expect("paired local Computer is listed");
    assert!(managed_pos < local_pos, "creation order is preserved");
    assert_eq!(views[managed_pos]["kind"], "hosted");
    assert_eq!(views[managed_pos]["online"], true);
    assert_eq!(views[local_pos]["kind"], "local");
    assert_eq!(views[local_pos]["online"], false);

    // The code is used once.
    let refused = try_command(&mut socket, Id::new(), add_computer(&code)).await;
    assert!(matches!(refused, Err((ErrorCode::InvalidArgument, _))));

    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_machine_sees_approved_only_after_its_computer_is_recorded() {
    let (_dir, running, invite) = running().await;
    let session = join(&running, &invite, "Ada", "correct horse battery").await;
    let owner: Id = serde_json::from_value(session["account"]["id"].clone()).unwrap();
    let token = session["token"].as_str().unwrap().to_owned();
    let mut socket = open_socket(&running, &token).await;
    let (device, code) = pair_machine(&running).await;
    let computer = Id::new();
    // The window the command closes before its append: the code is claimed
    // and the token is final, but no record names the Computer yet.
    assert!(
        running
            .test_fields()
            .identity
            .reserve_pairing(&code, owner, computer)
            .await
            .unwrap()
    );
    assert!(
        running
            .test_fields()
            .identity
            .finalize_pairing(owner, computer)
            .await
            .unwrap()
    );

    // The poll must not hand the machine a pairing it could save...
    let polled: Value = poll_pairing(&running, &device, &machine_poll())
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(
        polled,
        json!({"state": "pending"}),
        "an unrecorded Computer must not answer approved"
    );
    // ...and its final token must not open a channel yet.
    assert!(
        try_raw_computer(&running, &machine_token()).await.is_err(),
        "a token without a recorded Computer must not upgrade a channel"
    );

    // The append lands: both doors open with no other change.
    let draft = neha::record::EventDraft::new(
        EventKind::ComputerCreated,
        neha::record::Author::User(owner),
        json!({
            "computer": computer,
            "owner": owner,
            "kind": "real",
            "workspace": MACHINE_WORKSPACE,
        }),
    );
    running
        .append_for_test(AppendRequest::new(
            Id::new(),
            format!("window:{computer}"),
            vec![draft],
        ))
        .await
        .unwrap();

    let approved: Value = poll_pairing(&running, &device, &machine_poll())
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(
        approved,
        json!({"state": "approved", "computer": computer}),
        "once recorded, the machine learns it is approved"
    );
    let mut device_socket = raw_computer(&running, &machine_token()).await;
    send_hello(
        &mut device_socket,
        CHANNEL_VERSION,
        &computer.to_string(),
        true,
    )
    .await;
    wait_online(&mut socket, computer).await;

    device_socket.close(None).await.unwrap();
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_start_reconciles_pairing_claims_and_tokens_across_crash_windows() {
    let dir = tempfile::tempdir().unwrap();
    let home = Home::open(dir.path()).unwrap();
    let running = crate::start(home.clone(), 0).await.unwrap();
    let invite = String::new();
    let session = join(&running, &invite, "Ada", "correct horse battery").await;
    let owner: Id = serde_json::from_value(session["account"]["id"].clone()).unwrap();
    let token = session["token"].as_str().unwrap().to_owned();

    let start_pair = |seed: u8| {
        let running = &running;
        async move {
            let machine_token = machine_token_n(seed);
            let poll_secret = machine_token_n(seed + 100);
            let response = pair_start(
                running,
                &pair_body("laptop", MACHINE_WORKSPACE, &machine_token, &poll_secret),
            )
            .await;
            assert_eq!(response.status(), reqwest::StatusCode::OK);
            let body: Value = response.json().await.unwrap();
            let device = body["device"].as_str().unwrap().to_owned();
            let code = body["code"].as_str().unwrap().to_owned();
            assert!(!device.is_empty());
            assert_eq!(code.len(), 8);
            (device, code, machine_token, poll_secret)
        }
    };
    let append_computer = |computer: Id| {
        let running = &running;
        async move {
            let draft = neha::record::EventDraft::new(
                EventKind::ComputerCreated,
                neha::record::Author::User(owner),
                json!({
                    "computer": computer,
                    "owner": owner,
                    "kind": "real",
                    "workspace": MACHINE_WORKSPACE,
                }),
            );
            running
                .append_for_test(AppendRequest::new(
                    Id::new(),
                    format!("crash:{computer}"),
                    vec![draft],
                ))
                .await
                .unwrap();
        }
    };

    // 1. The command claimed the code, then crashed before recording the Computer.
    let (unrecorded_device, unrecorded_code, unrecorded_token, unrecorded_poll) =
        start_pair(11).await;
    let unrecorded_computer = Id::new();
    assert!(
        running
            .test_fields()
            .identity
            .reserve_pairing(&unrecorded_code, owner, unrecorded_computer)
            .await
            .unwrap()
    );

    // 2. The command finalized the token, then crashed before recording the Computer.
    let (finalized_only_device, finalized_only_code, finalized_only_token, finalized_only_poll) =
        start_pair(12).await;
    let finalized_only_computer = Id::new();
    assert!(
        running
            .test_fields()
            .identity
            .reserve_pairing(&finalized_only_code, owner, finalized_only_computer)
            .await
            .unwrap()
    );
    assert!(
        running
            .test_fields()
            .identity
            .finalize_pairing(owner, finalized_only_computer)
            .await
            .unwrap()
    );
    assert_eq!(
        running
            .test_fields()
            .identity
            .authenticate_computer(&finalized_only_token)
            .await
            .unwrap(),
        Some(finalized_only_computer),
        "before the crash the token is active"
    );

    // 3. The command finalized and recorded the Computer, then crashed.
    let (kept_device, kept_code, kept_token, kept_poll) = start_pair(13).await;
    let kept_computer = Id::new();
    assert!(
        running
            .test_fields()
            .identity
            .reserve_pairing(&kept_code, owner, kept_computer)
            .await
            .unwrap()
    );
    assert!(
        running
            .test_fields()
            .identity
            .finalize_pairing(owner, kept_computer)
            .await
            .unwrap()
    );
    append_computer(kept_computer).await;

    // 4. The command recorded the Computer, then crashed before finalizing the token.
    let (finish_device, finish_code, finish_token, finish_poll) = start_pair(14).await;
    let finish_computer = Id::new();
    assert!(
        running
            .test_fields()
            .identity
            .reserve_pairing(&finish_code, owner, finish_computer)
            .await
            .unwrap()
    );
    append_computer(finish_computer).await;

    // 5. The command recorded the Computer, then the claim's code expired in the crash window.
    let (expired_device, expired_code, expired_token, expired_poll) = start_pair(15).await;
    let expired_computer = Id::new();
    assert!(
        running
            .test_fields()
            .identity
            .reserve_pairing(&expired_code, owner, expired_computer)
            .await
            .unwrap()
    );
    append_computer(expired_computer).await;
    running
        .test_fields()
        .identity
        .test_expire_pairing_for_test(owner, expired_computer)
        .await
        .unwrap();
    running.shutdown().await;

    let restarted = crate::start(home, 0).await.unwrap();

    // Cases 1 & 2 rolled back to pending and deleted their machine tokens.
    let pending: Value = poll_pairing(&restarted, &unrecorded_device, &unrecorded_poll)
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(
        pending,
        json!({"state": "pending"}),
        "a claim without a recorded Computer is rolled back"
    );
    assert_eq!(
        restarted
            .test_fields()
            .identity
            .authenticate_computer(&unrecorded_token)
            .await
            .unwrap(),
        None,
        "the reservation's token is deleted with the rollback"
    );
    let pending: Value = poll_pairing(&restarted, &finalized_only_device, &finalized_only_poll)
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(pending, json!({"state": "pending"}));
    assert_eq!(
        restarted
            .test_fields()
            .identity
            .authenticate_computer(&finalized_only_token)
            .await
            .unwrap(),
        None,
        "an unrecorded Computer never keeps a token after a restart"
    );

    let claims = restarted
        .test_fields()
        .identity
        .pairing_claims()
        .await
        .unwrap();
    assert!(
        claims
            .iter()
            .all(|claim| claim.computer != unrecorded_computer
                && claim.computer != finalized_only_computer),
        "rolled-back claims are cleared from pairing_claims: {claims:?}"
    );

    // Case 3 kept its recorded and finalized pairing working.
    let approved: Value = poll_pairing(&restarted, &kept_device, &kept_poll)
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(
        approved,
        json!({"state": "approved", "computer": kept_computer})
    );
    assert_eq!(
        restarted
            .test_fields()
            .identity
            .authenticate_computer(&kept_token)
            .await
            .unwrap(),
        Some(kept_computer),
        "a crash after the record leaves the pairing working"
    );

    // Case 4 finished its unfinalized claim at start.
    let approved: Value = poll_pairing(&restarted, &finish_device, &finish_poll)
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(
        approved,
        json!({"state": "approved", "computer": finish_computer}),
        "a recorded Computer finishes its claim at start"
    );
    assert_eq!(
        restarted
            .test_fields()
            .identity
            .authenticate_computer(&finish_token)
            .await
            .unwrap(),
        Some(finish_computer),
        "the machine can authenticate once the claim is finished"
    );

    // Case 5 finished its expired claim and dropped the expired poll entry.
    assert_eq!(
        restarted
            .test_fields()
            .identity
            .authenticate_computer(&expired_token)
            .await
            .unwrap(),
        Some(expired_computer),
        "an expired claim still gets its machine a working token"
    );
    assert!(
        claims
            .iter()
            .find(|claim| claim.computer == expired_computer)
            .is_some_and(|claim| claim.finalized),
        "the expired claim is recorded as finalized: {claims:?}"
    );
    let poll = poll_pairing(&restarted, &expired_device, &expired_poll).await;
    assert_eq!(
        poll.status(),
        reqwest::StatusCode::NOT_FOUND,
        "the expired pairing itself is gone"
    );

    // Both rolled-back codes are usable again through the real command.
    let mut socket = open_socket(&restarted, &token).await;
    let added = command(&mut socket, Id::new(), add_computer(&unrecorded_code)).await;
    assert_eq!(added["kind"], "local");
    let approved: Value = poll_pairing(&restarted, &unrecorded_device, &unrecorded_poll)
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(approved["state"], "approved");

    let added = command(&mut socket, Id::new(), add_computer(&finalized_only_code)).await;
    assert_eq!(added["kind"], "local");
    socket.close(None).await.unwrap();
    restarted.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_replayed_computer_add_records_one_computer() {
    let (_dir, running, invite) = running().await;
    let mut socket = admin_socket(&running, &invite).await;
    let (device, code) = pair_machine(&running).await;
    let command_id = Id::new();
    let first = command(&mut socket, command_id, add_computer(&code)).await;
    let second = command(&mut socket, command_id, add_computer(&code)).await;
    assert_eq!(first, second, "a replay answers from the record");
    let computer: Id = serde_json::from_value(first["id"].clone()).unwrap();
    let listed = command(&mut socket, Id::new(), CommandCall::ComputerList).await;
    assert_eq!(
        listed
            .as_array()
            .map(|rows| rows.iter().filter(|row| row["kind"] == "local").count()),
        Some(1),
        "a replayed add must leave one local Computer"
    );
    assert_eq!(
        running
            .test_fields()
            .identity
            .authenticate_computer(&machine_token())
            .await
            .unwrap(),
        Some(computer),
        "the replayed Computer's token is usable"
    );
    let approved: Value = poll_pairing(&running, &device, &machine_poll())
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(approved["computer"], json!(computer));

    let root = running.server_home();
    socket.close(None).await.unwrap();
    running.shutdown().await;
    let events = record(&root).await;
    let created = events
        .iter()
        .filter(|event| {
            event.kind == EventKind::ComputerCreated && event.data["computer"] == json!(computer)
        })
        .count();
    assert_eq!(created, 1, "the replay must not record a second Computer");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_second_machine_cannot_reuse_a_paired_token() {
    let (_dir, running, invite) = running().await;
    let mut socket = admin_socket(&running, &invite).await;
    // Both fake machines present the same token; pairing hands each its
    // own code and Computer identifier.
    let (_first_device, first_code) = pair_machine(&running).await;
    let first = command(&mut socket, Id::new(), add_computer(&first_code)).await;
    let first_computer: Id = serde_json::from_value(first["id"].clone()).unwrap();
    let (second_device, second_code) = pair_machine(&running).await;

    let refused = try_command(&mut socket, Id::new(), add_computer(&second_code)).await;
    assert!(
        matches!(refused, Err((ErrorCode::Internal, _))),
        "the token's owner is reserved before any Computer is published"
    );
    // No second Computer, the first token still works, and the second
    // machine stays pending with its code untouched by a half-claim.
    let listed = command(&mut socket, Id::new(), CommandCall::ComputerList).await;
    assert_eq!(
        listed
            .as_array()
            .map(|rows| rows.iter().filter(|row| row["kind"] == "local").count()),
        Some(1)
    );
    assert_eq!(
        running
            .test_fields()
            .identity
            .authenticate_computer(&machine_token())
            .await
            .unwrap(),
        Some(first_computer)
    );
    let pending: Value = poll_pairing(&running, &second_device, &machine_poll())
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(pending, json!({"state": "pending"}));

    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn pairing_start_validates_its_fields_and_limits_each_source() {
    let (_dir, running, _invite) = running().await;
    let overlong = "m".repeat(MAX_PAIRING_FIELD_BYTES + 1);
    let overlong_workspace = format!("/{}", "w".repeat(MAX_PAIRING_FIELD_BYTES));
    let short_token = URL_SAFE_NO_PAD.encode([7_u8; 31]);
    let long_token = URL_SAFE_NO_PAD.encode([7_u8; 33]);
    let ansi_machine = "laptop\u{1b}[31mforged";
    let cases = [
        pair_body("  ", MACHINE_WORKSPACE, &machine_token(), &machine_poll()),
        pair_body("laptop", "relative/dir", &machine_token(), &machine_poll()),
        pair_body("laptop", MACHINE_WORKSPACE, "not base64!", &machine_poll()),
        pair_body("laptop", MACHINE_WORKSPACE, &machine_token(), ""),
        pair_body(
            &overlong,
            MACHINE_WORKSPACE,
            &machine_token(),
            &machine_poll(),
        ),
        pair_body(
            "laptop",
            &overlong_workspace,
            &machine_token(),
            &machine_poll(),
        ),
        pair_body(
            ansi_machine,
            MACHINE_WORKSPACE,
            &machine_token(),
            &machine_poll(),
        ),
        pair_body("laptop", "/tmp/ws\n/tmp", &machine_token(), &machine_poll()),
        pair_body(
            "laptop",
            r"\\server\share",
            &machine_token(),
            &machine_poll(),
        ),
        pair_body("laptop", "/", &machine_token(), &machine_poll()),
        pair_body("laptop", "/tmp/../etc", &machine_token(), &machine_poll()),
        pair_body("laptop", r"C:\", &machine_token(), &machine_poll()),
        pair_body("laptop", MACHINE_WORKSPACE, &short_token, &machine_poll()),
        pair_body("laptop", MACHINE_WORKSPACE, &machine_token(), &long_token),
    ];
    for body in cases {
        let refused = pair_start(&running, &body).await;
        assert_eq!(refused.status(), reqwest::StatusCode::BAD_REQUEST);
        let refused: Value = refused.json().await.unwrap();
        assert_eq!(refused["code"], "invalid_argument");
        let message = refused["message"].as_str().unwrap();
        assert!(
            !message.contains("forged") && !message.contains(&overlong),
            "a refusal must not echo the refused value: {message}"
        );
    }

    // One source may wait with a bounded number of pairings; the next start
    // from the same source is refused instead of recycling another waiter.
    let longest_machine = "m".repeat(MAX_PAIRING_FIELD_BYTES);
    let longest_workspace = format!("/{}", "w".repeat(MAX_PAIRING_FIELD_BYTES - 1));
    assert_eq!(longest_workspace.len(), MAX_PAIRING_FIELD_BYTES);
    let started = pair_start(
        &running,
        &pair_body(
            &longest_machine,
            &longest_workspace,
            &machine_token(),
            &machine_poll(),
        ),
    )
    .await;
    assert_eq!(started.status(), reqwest::StatusCode::OK);
    let started: Value = started.json().await.unwrap();
    assert_eq!(started["expires_in"], json!(PAIRING_TTL_SECS));
    assert_eq!(started["interval"], json!(PAIRING_POLL_SECS));
    let first_device = started["device"].as_str().unwrap().to_owned();

    // A poll whose values cannot be one this Space issued is refused before
    // any lookup, with the same answer as an unknown pairing.
    let unknown = poll_pairing(&running, "not-a-device", &machine_poll()).await;
    assert_eq!(unknown.status(), reqwest::StatusCode::NOT_FOUND);
    let short = poll_pairing(&running, &first_device, "AAAA").await;
    assert_eq!(short.status(), reqwest::StatusCode::NOT_FOUND);

    let (second_device, _code) = pair_machine(&running).await;
    let refused = pair_start(
        &running,
        &pair_body(
            "laptop",
            MACHINE_WORKSPACE,
            &machine_token(),
            &machine_poll(),
        ),
    )
    .await;
    assert_eq!(refused.status(), reqwest::StatusCode::TOO_MANY_REQUESTS);
    let refused: Value = refused.json().await.unwrap();
    assert_eq!(refused["code"], "rate_limited");
    for device in [first_device, second_device] {
        let pending: Value = poll_pairing(&running, &device, &machine_poll())
            .await
            .json()
            .await
            .unwrap();
        assert_eq!(pending, json!({"state": "pending"}));
    }

    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_pairing_code_with_an_old_unc_workspace_records_no_computer() {
    let (_dir, running, invite) = running().await;
    let mut socket = admin_socket(&running, &invite).await;
    // A pairing started before the workspace rules existed stored the UNC path
    // the machine sent; approving it after the upgrade must refuse it before
    // any Computer or credential is written.
    let start = running
        .test_fields()
        .identity
        .begin_pairing_from(
            "test-source",
            "laptop",
            r"\\server\share",
            &machine_token(),
            &machine_poll(),
        )
        .await
        .unwrap();
    let refused = try_command(&mut socket, Id::new(), add_computer(&start.code)).await;
    assert!(
        matches!(
            refused,
            Err((ErrorCode::InvalidArgument, ref message))
                if message.contains("the working directory must use a drive-letter absolute path")
        ),
        "{refused:?}"
    );
    let listed = command(&mut socket, Id::new(), CommandCall::ComputerList).await;
    assert_eq!(
        listed
            .as_array()
            .unwrap()
            .iter()
            .filter(|view| view["kind"] == "local")
            .count(),
        0,
        "no Local Computer is recorded for a refused pairing: {listed}"
    );
    let pending = running
        .test_fields()
        .identity
        .pairing_request(&start.code)
        .await
        .unwrap();
    assert!(
        pending.is_some(),
        "the refused code stays unclaimed until it expires"
    );
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn pairing_start_ignores_an_untrusted_forwarded_address() {
    let dir = tempfile::tempdir().unwrap();
    let running = start_with_ui_public(
        test_home(dir.path()),
        0,
        None,
        Some("https://space.example.com".to_owned()),
    )
    .await
    .unwrap();
    let client = crate::server::http_client().clone();
    let start = |forwarded: &'static str| {
        let client = client.clone();
        let url = format!("{}/api/computers/pair", running.url());
        async move {
            client
                .post(url)
                .header("x-forwarded-for", forwarded)
                .json(&pair_body(
                    "laptop",
                    MACHINE_WORKSPACE,
                    &machine_token(),
                    &machine_poll(),
                ))
                .send()
                .await
                .unwrap()
        }
    };

    // A Windows machine's Workspace is absolute on that machine, though this
    // Space runs on Linux.
    let (device, _code) =
        pair_machine_as(&running, "windows-laptop", r"C:\Users\ada\neha\workspace").await;
    assert!(!device.is_empty());

    // No proxy is configured, so the loopback peer names itself: every
    // request shares one bucket no matter what `X-Forwarded-For` claims. A
    // sandboxed process on this machine cannot pick a fresh address per
    // attempt to bypass the pairing limit.
    let mut allowed = 0;
    while start("203.0.113.5").await.status() == reqwest::StatusCode::OK {
        allowed += 1;
        assert!(allowed < 100, "the pairing limit never engaged");
    }
    assert!(allowed >= 1, "the pairing limit refused every attempt");
    // A different forwarded value does not start a new bucket.
    assert_eq!(
        start("203.0.113.6").await.status(),
        reqwest::StatusCode::TOO_MANY_REQUESTS,
        "an untrusted forwarded value does not start a new bucket"
    );

    running.shutdown().await;
}

/// A single-host reverse proxy on loopback is trusted only when the operator
/// names it. With `NEHA_TRUSTED_PROXIES=127.0.0.1`, the forwarded address is
/// the rate-limit bucket, so two clients do not share one proxy's quota.
#[tokio::test(flavor = "multi_thread")]
async fn a_trusted_loopback_proxy_names_the_forwarded_client() {
    const CHILD: &str = "NEHA_TEST_TRUSTED_LOOPBACK_PROXY_CHILD";
    if std::env::var_os(CHILD).is_some() {
        let dir = tempfile::tempdir().unwrap();
        let running = start_with_ui_public(
            test_home(dir.path()),
            0,
            None,
            Some("https://space.example.com".to_owned()),
        )
        .await
        .unwrap();
        let client = crate::server::http_client().clone();
        let start = |forwarded: &'static str| {
            let client = client.clone();
            let url = format!("{}/api/computers/pair", running.url());
            async move {
                client
                    .post(url)
                    .header("x-forwarded-for", forwarded)
                    .json(&pair_body(
                        "laptop",
                        MACHINE_WORKSPACE,
                        &machine_token(),
                        &machine_poll(),
                    ))
                    .send()
                    .await
                    .unwrap()
            }
        };

        let mut allowed = 0;
        while start("203.0.113.5").await.status() == reqwest::StatusCode::OK {
            allowed += 1;
            assert!(allowed < 100, "the pairing limit never engaged");
        }
        assert!(allowed >= 1, "the trusted proxy's first client paired");
        assert_eq!(
            start("203.0.113.6").await.status(),
            reqwest::StatusCode::OK,
            "a second forwarded client must have its own bucket"
        );

        running.shutdown().await;
        return;
    }
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "server::pairing::a_trusted_loopback_proxy_names_the_forwarded_client",
        ])
        .env(CHILD, "1")
        .env("NEHA_TRUSTED_PROXIES", "127.0.0.1")
        .env_remove("NEHA_GATEWAY_SECRET")
        .output()
        .expect("the child test process starts");
    assert!(
        output.status.success(),
        "the trusted-loopback proxy case failed: {}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_proxied_request_cannot_use_the_local_ticket_routes() {
    let (_dir, running, invite) = running().await;
    let session = join(&running, &invite, "Ada", "correct horse battery").await;
    let token = session["token"].as_str().unwrap().to_owned();
    let client = crate::server::http_client().clone();

    let issued = client
        .post(format!("{}/api/computer/ticket", running.url()))
        .bearer_auth(&token)
        .header("x-forwarded-for", "203.0.113.7")
        .send()
        .await
        .unwrap();
    assert_eq!(issued.status(), reqwest::StatusCode::FORBIDDEN);
    let body: Value = issued.json().await.unwrap();
    assert!(
        body["message"]
            .as_str()
            .unwrap()
            .contains("Space's machine"),
        "the refusal names the local rule: {body}"
    );

    // The exchange route checks the same rule before reading the ticket.
    let exchanged = client
        .post(format!("{}/api/computer/pair", running.url()))
        .header("forwarded", "for=203.0.113.7")
        .json(&json!({"ticket": "any ticket"}))
        .send()
        .await
        .unwrap();
    assert_eq!(exchanged.status(), reqwest::StatusCode::FORBIDDEN);

    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_public_host_cannot_use_the_local_ticket_route_without_forwarding() {
    let dir = tempfile::tempdir().unwrap();
    let running = start_with_ui_public(
        test_home(dir.path()),
        0,
        None,
        Some("https://space.example.com".to_owned()),
    )
    .await
    .unwrap();
    let invite = String::new();
    let session = join(&running, &invite, "Ada", "correct horse battery").await;
    let token = session["token"].as_str().unwrap().to_owned();

    // The request comes from loopback and carries no forwarding marker, but
    // its Host is the public authority: a same-host proxy must not expose the
    // ticket route this way.
    let refused = crate::server::http_client()
        .clone()
        .post(format!("{}/api/computer/ticket", running.url()))
        .header("host", "space.example.com")
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(refused.status(), reqwest::StatusCode::FORBIDDEN);
    let body: Value = refused.json().await.unwrap();
    assert!(
        body["message"]
            .as_str()
            .is_some_and(|message| message.contains("Space's machine")),
        "the refusal states the local rule: {body}"
    );

    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_computer_that_stops_reading_is_disconnected() {
    let (_dir, running, invite) = running().await;
    let mut socket = admin_socket(&running, &invite).await;
    let (computer, machine) = paired_computer(&mut socket, &running).await;
    let _device = connect_computer(&running, &machine, computer).await;
    wait_online(&mut socket, computer).await;
    let link = running
        .test_fields()
        .links
        .link(computer)
        .expect("a connected Computer has a live link");

    // The fake device never reads this frame and it cannot fit through the
    // socket buffers, so the writer's deadline passes: the request fails,
    // the link closes and the Computer is taken offline. A stuck Computer
    // must not grow the Space's memory or strand work.
    let answer = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        link.write(
            999,
            Id::new(),
            "big.bin",
            vec![7_u8; 16 * 1024 * 1024],
            None,
            false,
            &Default::default(),
        ),
    )
    .await
    .expect("a blocked write must fail by its deadline");
    assert!(matches!(answer, Answer::Gone(_)), "{answer:?}");

    wait_offline(&mut socket, computer).await;
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn failed_pairing_attempts_are_rate_limited_per_account() {
    let (_dir, running, invite) = running().await;
    let mut socket = admin_socket(&running, &invite).await;
    for _ in 0..10 {
        let refused = try_command(&mut socket, Id::new(), add_computer("ZZZZZZZZ")).await;
        assert!(matches!(refused, Err((ErrorCode::InvalidArgument, _))));
    }
    let limited = try_command(&mut socket, Id::new(), add_computer("ZZZZZZZZ")).await;
    assert!(
        matches!(limited, Err((ErrorCode::RateLimited, _))),
        "an account may fail ten pairing attempts a minute"
    );

    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn concurrent_pairing_attempts_cannot_exceed_the_limit() {
    let (_dir, running, invite) = running().await;
    let session = join(&running, &invite, "Ada", "correct horse battery").await;
    let token = session["token"].as_str().unwrap().to_owned();
    let attempts = 20;

    // One command per connection: twenty commands would not overlap on one
    // socket, and overlap is what the reservation must survive.
    let mut tasks = Vec::new();
    for _ in 0..attempts {
        let mut socket = open_socket(&running, &token).await;
        tasks.push(tokio::spawn(async move {
            try_command(&mut socket, Id::new(), add_computer("ZZZZZZZZ")).await
        }));
    }
    let mut refused = 0;
    let mut limited = 0;
    for result in futures_util::future::join_all(tasks).await {
        match result.unwrap() {
            Err((ErrorCode::InvalidArgument, _)) => refused += 1,
            Err((ErrorCode::RateLimited, _)) => limited += 1,
            other => panic!("unexpected pairing answer: {other:?}"),
        }
    }

    assert_eq!(refused, 10, "a burst gets exactly the window's attempts");
    assert_eq!(limited, attempts - 10);
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_channel_that_never_greets_is_closed() {
    let (_dir, running, invite) = running().await;
    let mut socket = admin_socket(&running, &invite).await;
    let (computer, machine) = paired_computer(&mut socket, &running).await;
    let mut silent = raw_computer(&running, &machine).await;

    let started = std::time::Instant::now();
    assert!(
        closed(&mut silent).await,
        "a channel that never sends Hello must be closed"
    );
    assert!(
        started.elapsed() < std::time::Duration::from_secs(2),
        "the Hello timeout must close it promptly, took {:?}",
        started.elapsed()
    );
    let listed = command(&mut socket, Id::new(), CommandCall::ComputerList).await;
    assert!(
        !online_of(&listed, computer),
        "a channel that never greeted is not online"
    );

    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn revoking_a_local_computer_disconnects_it_and_survives_a_restart() {
    let directory = tempfile::tempdir().unwrap();
    let home = Home::open(directory.path()).unwrap();
    let first = crate::start(home.clone(), 0).await.unwrap();
    let invite = String::new();
    let mut socket = admin_socket(&first, &invite).await;
    let (computer, machine) = paired_computer(&mut socket, &first).await;
    let mut device = connect_computer(&first, &machine, computer).await;
    wait_online(&mut socket, computer).await;
    let Message::Text(welcome) = device.next().await.unwrap().unwrap() else {
        panic!("the channel begins with its Welcome frame");
    };
    let HostFrame::Welcome {
        mode,
        space_channel_version,
        min_channel_version,
        ..
    } = serde_json::from_str::<HostFrame>(&welcome).unwrap()
    else {
        panic!("the first frame is a Welcome");
    };
    assert_eq!(mode, Some(ChannelMode::Full));
    assert_eq!(space_channel_version, Some(CHANNEL_VERSION));
    assert_eq!(min_channel_version, Some(MIN_CHANNEL_VERSION));

    let revoked = command(
        &mut socket,
        Id::new(),
        CommandCall::ComputerRevoke { computer },
    )
    .await;
    assert_eq!(revoked["id"], json!(computer));
    assert_eq!(revoked["kind"], "local");
    assert_eq!(revoked["online"], false);
    // The live daemon's channel is closed, not left to report success after
    // the owner withdrew its access.
    assert!(closed(&mut device).await, "a revoked channel must close");
    let listed = command(&mut socket, Id::new(), CommandCall::ComputerList).await;
    assert!(!online_of(&listed, computer), "the Computer is offline");
    assert_eq!(
        first
            .test_fields()
            .identity
            .authenticate_computer(&machine)
            .await
            .unwrap(),
        None,
        "the old token no longer authenticates"
    );

    // A repeat is idempotent.
    let again = command(
        &mut socket,
        Id::new(),
        CommandCall::ComputerRevoke { computer },
    )
    .await;
    assert_eq!(again["online"], false);

    // Another User cannot revoke someone else's Computer.
    let grace = add_joined_account(&first, "Grace").await;
    let mut grace_socket = open_socket(&first, &grace).await;
    let refused = try_command(
        &mut grace_socket,
        Id::new(),
        CommandCall::ComputerRevoke { computer },
    )
    .await;
    assert!(
        matches!(refused, Err((ErrorCode::NotFound, _))),
        "only the owner can revoke: {refused:?}"
    );
    grace_socket.close(None).await.unwrap();

    socket.close(None).await.unwrap();
    first.shutdown().await;

    // Start-up reconciliation must not rebuild the token from a claim.
    let second = crate::start(home, 0).await.unwrap();
    assert_eq!(
        second
            .test_fields()
            .identity
            .authenticate_computer(&machine)
            .await
            .unwrap(),
        None,
        "a restart must not restore a revoked credential"
    );
    assert!(
        try_raw_computer(&second, &machine).await.is_err(),
        "the revoked token cannot open a new channel"
    );
    let token = sign_in(&second, "Ada").await;
    let mut socket = open_socket(&second, &token).await;
    let listed = command(&mut socket, Id::new(), CommandCall::ComputerList).await;
    assert!(!online_of(&listed, computer), "the record stays offline");
    socket.close(None).await.unwrap();
    second.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_hello_racing_a_revoke_cannot_register_its_channel() {
    let (_dir, running, invite) = running().await;
    let mut socket = admin_socket(&running, &invite).await;
    let (computer, machine) = paired_computer(&mut socket, &running).await;

    // The HTTP upgrade passed authentication, but this daemon has not sent
    // Hello. The revoke lands first; the late Hello must not publish a link.
    let mut delayed = raw_computer(&running, &machine).await;
    command(
        &mut socket,
        Id::new(),
        CommandCall::ComputerRevoke { computer },
    )
    .await;
    send_hello(&mut delayed, CHANNEL_VERSION, &computer.to_string(), true).await;
    assert!(
        closed(&mut delayed).await,
        "a channel registering after the revoke must close"
    );
    wait_offline(&mut socket, computer).await;

    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reconnect_closes_the_replaced_socket() {
    let (_dir, running, invite) = running().await;
    let mut socket = admin_socket(&running, &invite).await;
    let (computer, machine) = paired_computer(&mut socket, &running).await;
    let mut first = connect_computer(&running, &machine, computer).await;
    wait_online(&mut socket, computer).await;

    // The same Computer opens a second channel: the Space keeps the new
    // one and closes the old connection instead of serving both.
    let mut second = connect_computer(&running, &machine, computer).await;
    // The first channel got its greeting acknowledgement before the second
    // connection replaced it; the acknowledgement is not the close.
    let Message::Text(welcome) = first.next().await.unwrap().unwrap() else {
        panic!("the first channel must begin with its Welcome frame");
    };
    assert!(matches!(
        serde_json::from_str::<HostFrame>(&welcome).unwrap(),
        HostFrame::Welcome {
            mode: Some(ChannelMode::Full),
            ..
        }
    ));
    assert!(closed(&mut first).await, "the replaced socket must close");
    wait_online(&mut socket, computer).await;

    second.close(None).await.unwrap();
    wait_offline(&mut socket, computer).await;
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_computer_channel_needs_its_token_and_a_valid_hello() {
    let (_dir, running, invite) = running().await;
    let (mut socket, account_token) = admin(&running, &invite).await;
    let (computer, machine) = paired_computer(&mut socket, &running).await;
    let socket_url = format!("ws://{}/api/computer/socket", running.addr);

    assert!(
        tokio_tungstenite::connect_async(socket_url.clone())
            .await
            .is_err(),
        "a channel needs a Computer token"
    );
    let mut request = socket_url.clone().into_client_request().unwrap();
    request.headers_mut().insert(
        "authorization",
        format!("Bearer {account_token}").parse().unwrap(),
    );
    assert!(
        tokio_tungstenite::connect_async(request).await.is_err(),
        "an account token is not a Computer token"
    );
    let mut request = socket_url.into_client_request().unwrap();
    request
        .headers_mut()
        .insert("authorization", "Bearer not-a-token".parse().unwrap());
    assert!(tokio_tungstenite::connect_async(request).await.is_err());

    // A Hello that names another Computer would act as that Computer.
    let mut wrong = raw_computer(&running, &machine).await;
    send_hello(&mut wrong, CHANNEL_VERSION, &Id::new().to_string(), true).await;
    assert!(closed(&mut wrong).await);

    // A Local daemon declares its native execution with no fence, and is
    // accepted. A Hosted Computer that declares the same is refused, which
    // `a_hosted_computer_is_always_sandboxed` covers.
    let mut native = raw_computer(&running, &machine).await;
    send_hello(&mut native, CHANNEL_VERSION, &computer.to_string(), false).await;
    wait_online(&mut socket, computer).await;
    native.close(None).await.unwrap();
    wait_offline(&mut socket, computer).await;

    // A version below the compatibility window is closed with a readable
    // upgrade reason and never registers.
    for version in [18, MIN_CHANNEL_VERSION - 1] {
        let mut other = raw_computer(&running, &machine).await;
        send_hello(&mut other, version, &computer.to_string(), true).await;
        let next = tokio::time::timeout(Duration::from_secs(2), other.next())
            .await
            .expect("the Space closes an unsupported version promptly")
            .expect("the socket stays open long enough for the refusal")
            .expect("a close frame is readable");
        let Message::Close(Some(frame)) = next else {
            panic!("version {version} must be closed with a readable reason, got {next:?}");
        };
        assert_eq!(
            frame.code,
            tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode::Policy,
            "a version refusal is a policy close"
        );
        assert!(
            frame.reason.as_str().contains("too old"),
            "the close reason says why: {}",
            frame.reason
        );
    }

    // A version newer than this Space gets a structured refusal before the
    // close, so a new daemon can report that the Space itself is outdated.
    let mut future = raw_computer(&running, &machine).await;
    send_hello(
        &mut future,
        CHANNEL_VERSION + 1,
        &computer.to_string(),
        true,
    )
    .await;
    let rejected = tokio::time::timeout(Duration::from_secs(2), future.next())
        .await
        .expect("the Space answers a newer version promptly")
        .expect("the socket stays open long enough for the refusal")
        .expect("a refusal frame is readable");
    let Message::Text(text) = rejected else {
        panic!("a newer Computer receives HelloRejected first, got {rejected:?}");
    };
    assert!(
        matches!(
            serde_json::from_str::<HostFrame>(&text).unwrap(),
            HostFrame::HelloRejected {
                reason: HelloRejectReason::SpaceOutdated,
                ..
            }
        ),
        "{text}"
    );
    assert!(closed(&mut future).await, "the refused channel closes");

    // The oldest version inside the compatibility window registers.
    let mut oldest = raw_computer(&running, &machine).await;
    send_hello(
        &mut oldest,
        MIN_CHANNEL_VERSION,
        &computer.to_string(),
        true,
    )
    .await;
    wait_online(&mut socket, computer).await;
    oldest.close(None).await.unwrap();
    wait_offline(&mut socket, computer).await;

    // The right Hello registers, and dropping it marks the Computer offline.
    let mut device = connect_computer(&running, &machine, computer).await;
    wait_online(&mut socket, computer).await;
    device.close(None).await.unwrap();
    wait_offline(&mut socket, computer).await;

    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_previous_version_computer_is_refused_at_handshake() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _account_token) = admin(&running, &invite).await;
    let (computer, machine) = paired_computer(&mut socket, &running).await;
    let mut device = raw_computer(&running, &machine).await;
    // An older version outside the compatibility window is closed with a
    // readable upgrade reason and never registers.
    let hello = json!({
        "type": "hello",
        "version": MIN_CHANNEL_VERSION - 1,
        "computer": computer,
        "workspace": MACHINE_WORKSPACE,
        "sandbox": true,
        "supports_grants": true,
        "supports_full_access": true,
        "supports_cwd": true,
        "supports_screen": true,
        "supports_local_viewing": true,
        "supports_app_control": true,
        "permissions": [
            { "kind": "screen_recording", "state": "granted" },
            { "kind": "accessibility", "state": "granted" }
        ],
        "path_style": "posix",
    });
    device
        .send(Message::Text(hello.to_string().into()))
        .await
        .unwrap();
    assert!(
        closed(&mut device).await,
        "the previous version is refused instead of registered"
    );
    let listed = command(&mut socket, Id::new(), CommandCall::ComputerList).await;
    assert!(
        !online_of(&listed, computer),
        "a refused previous version never comes online: {listed}"
    );
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_newer_local_computer_negotiates_symmetrically_in_one_round_trip() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _account_token) = admin(&running, &invite).await;
    let (computer, machine) = paired_computer(&mut socket, &running).await;

    // 1. A newer Local Computer whose `min_version..=version` overlaps this
    // Space connects in one round trip, ignores unknown future capabilities,
    // and reports `up_to_date` (never prompting a downgrade).
    let mut newer = raw_computer(&running, &machine).await;
    let hello = json!({
        "type": "hello",
        "version": CHANNEL_VERSION + 1,
        "min_version": neha_computer::channel::MIN_SPACE_CHANNEL_VERSION,
        "computer": computer,
        "workspace": MACHINE_WORKSPACE,
        "sandbox": false,
        "supports_grants": false,
        "supports_full_access": true,
        "supports_cwd": true,
        "app_version": "2099.1.1",
        "build_id": "future-build",
        "update_capability": { "kind": "one_click" },
        "capabilities": [
            neha_computer::channel::REMOTE_UPDATE_CAPABILITY,
            neha_computer::channel::DOCUMENT_ENGINE_CAPABILITY,
            neha_computer::channel::CODING_CONVERSATION_CAPABILITY,
            "future_capability",
        ],
    });
    newer
        .send(Message::Text(hello.to_string().into()))
        .await
        .unwrap();
    let welcome_msg = tokio::time::timeout(Duration::from_secs(2), newer.next())
        .await
        .expect("Welcome arrives promptly")
        .expect("socket stays open")
        .expect("Welcome frame");
    let Message::Text(welcome_text) = welcome_msg else {
        panic!("expected Welcome text frame, got {welcome_msg:?}");
    };
    let HostFrame::Welcome {
        mode,
        space_channel_version,
        negotiated_channel_version,
        capabilities,
        ..
    } = serde_json::from_str::<HostFrame>(&welcome_text).unwrap()
    else {
        panic!("expected Welcome, got {welcome_text}");
    };
    assert_eq!(mode, Some(neha_computer::channel::ChannelMode::Full));
    assert_eq!(space_channel_version, Some(CHANNEL_VERSION));
    assert_eq!(negotiated_channel_version, Some(CHANNEL_VERSION));
    assert!(
        capabilities.contains(&neha_computer::channel::REMOTE_UPDATE_CAPABILITY.to_owned()),
        "{capabilities:?}"
    );
    wait_online(&mut socket, computer).await;
    let listed = command(&mut socket, Id::new(), CommandCall::ComputerList).await;
    let row = listed
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["id"] == computer.to_string())
        .expect("paired Computer in list");
    assert_eq!(
        row["update_status"], "up_to_date",
        "a newer Local Computer inside the shared window must not be flagged as update_available: {row}"
    );
    newer.close(None).await.unwrap();
    wait_offline(&mut socket, computer).await;

    // 2. A Local Computer whose `min_version` is already past this Space is
    // refused fail-closed with `SpaceOutdated`.
    let mut too_new = raw_computer(&running, &machine).await;
    let too_new_hello = json!({
        "type": "hello",
        "version": CHANNEL_VERSION + 2,
        "min_version": CHANNEL_VERSION + 1,
        "computer": computer,
        "workspace": MACHINE_WORKSPACE,
        "sandbox": false,
    });
    too_new
        .send(Message::Text(too_new_hello.to_string().into()))
        .await
        .unwrap();
    let rejected = tokio::time::timeout(Duration::from_secs(2), too_new.next())
        .await
        .expect("refusal arrives promptly")
        .expect("socket stays open for refusal")
        .expect("refusal frame");
    let Message::Text(text) = rejected else {
        panic!("expected HelloRejected, got {rejected:?}");
    };
    assert!(
        matches!(
            serde_json::from_str::<HostFrame>(&text).unwrap(),
            HostFrame::HelloRejected {
                reason: HelloRejectReason::SpaceOutdated,
                ..
            }
        ),
        "{text}"
    );
    assert!(closed(&mut too_new).await);

    // 3. An inverted version range (`min_version > version`) is rejected.
    let mut invalid = raw_computer(&running, &machine).await;
    let invalid_hello = json!({
        "type": "hello",
        "version": CHANNEL_VERSION,
        "min_version": CHANNEL_VERSION + 1,
        "computer": computer,
        "workspace": MACHINE_WORKSPACE,
        "sandbox": false,
    });
    invalid
        .send(Message::Text(invalid_hello.to_string().into()))
        .await
        .unwrap();
    assert!(closed(&mut invalid).await);

    socket.close(None).await.unwrap();
    running.shutdown().await;
}
