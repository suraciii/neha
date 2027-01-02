use super::*;

#[tokio::test]
async fn a_size_change_rpc_does_not_hold_the_computer_assignment_lock() {
    let space = TestSpace::open().await;
    let links = crate::computer_link::ComputerLinks::with_hosted_workers();
    let (context, owner) = hosted_update_context(&space, &links);
    let computers_env = context.computers_env();
    let computer = Id::new();
    space
        .record(
            Id::new(),
            "computer-setup-resize-lock",
            vec![EventDraft::new(
                EventKind::ComputerCreated,
                Author::User(owner.id),
                json!({
                    "computer": computer,
                    "owner": owner.id,
                    "kind": "hosted",
                    "workspace": "/tmp/resize-lock",
                    "name": "Resizable",
                    "sharing": "exclusive",
                }),
            )],
            json!({}),
        )
        .await;
    let (frames, mut outgoing) = tokio::sync::mpsc::channel(crate::computer_link::FRAME_QUEUE);
    let link = links.connect_with_version(
        computer,
        frames,
        crate::computer_link::AccessCapabilities::SUPPORTED,
        None,
        None,
        crate::computer_link::ScreenDeclaration::default(),
        neha_computer::channel::CHANNEL_VERSION,
        None,
    );
    let command = Id::new();
    let mut update = Box::pin(computer_update(
        &computers_env,
        &owner,
        command,
        "resize-lock".to_owned(),
        neha::surface::ComputerUpdate {
            computer,
            sharing: Some(ComputerSharing::Exclusive),
            working_dir: None,
            screen_geometry: Some(ScreenGeometry::Hd),
            max_background_processes: None,
        },
    ));
    let request = tokio::select! {
        frame = outgoing.recv() => match frame {
            Some(neha_computer::channel::HostFrame::SetScreenGeometry { id, geometry }) => {
                assert_eq!(geometry, ScreenGeometry::Hd);
                id
            }
            other => panic!("expected the size request, got {other:?}"),
        },
        result = &mut update => {
            panic!("the update ended before its size request: ok={}", result.is_ok())
        }
    };

    // The ten-second RPC is waiting for its acknowledgement. The global
    // Computer-assignment lock must be free for other writers, while the
    // per-Computer screen-geometry gate stays held against screen actions.
    assert!(
        !space.plane.locks.computer_assignments_held_for_test(),
        "the size RPC must not hold the Computer-assignment lock"
    );
    let assignment = tokio::time::timeout(
        std::time::Duration::from_secs(1),
        space.plane.locks.computer_assignments(),
    )
    .await;
    assert!(
        assignment.is_ok(),
        "another Computer writer can take the assignment lock during the size RPC"
    );
    drop(assignment);

    link.deliver(
        request,
        crate::computer_link::Answer::ScreenGeometryApplied { error: None },
    );
    update.await.expect("the acknowledged resize commits");
    let state = space.plane.state.read().unwrap();
    assert_eq!(
        state.computers[&computer].screen_geometry,
        Some(ScreenGeometry::Hd),
        "the acknowledged size is recorded after the assignment lock is taken"
    );
}
/// Connects a channel for one test Computer, returning its link and the
/// frames the Space sends so the test can answer them.
fn connect_test_link(
    links: &crate::computer_link::ComputerLinks,
    computer: Id,
    version: u32,
) -> (
    Arc<ComputerLink>,
    tokio::sync::mpsc::Receiver<neha_computer::channel::HostFrame>,
) {
    let (frames, outgoing) = tokio::sync::mpsc::channel(crate::computer_link::FRAME_QUEUE);
    let link = links.connect_with_version(
        computer,
        frames,
        crate::computer_link::AccessCapabilities::SUPPORTED,
        None,
        None,
        crate::computer_link::ScreenDeclaration::default(),
        version,
        None,
    );
    (link, outgoing)
}

async fn local_computer_space(workspace: &str) -> (TestSpace, Account, Id) {
    let (space, account) = computer_space().await;
    let computer = Id::new();
    space
        .record(
            Id::new(),
            "local-computer-setup",
            vec![EventDraft::new(
                EventKind::ComputerCreated,
                Author::User(account.id),
                json!({
                    "computer": computer,
                    "owner": account.id,
                    "kind": "local",
                    "workspace": workspace,
                    "name": "Laptop",
                    "sharing": "shared",
                }),
            )],
            json!({}),
        )
        .await;
    (space, account, computer)
}

fn workspace_update(computer: Id, workspace: Option<&str>) -> neha::surface::ComputerUpdate {
    neha::surface::ComputerUpdate {
        computer,
        sharing: None,
        working_dir: workspace.map(ToOwned::to_owned),
        screen_geometry: None,
        max_background_processes: None,
    }
}

fn background_limit_update(computer: Id, limit: Option<u32>) -> neha::surface::ComputerUpdate {
    neha::surface::ComputerUpdate {
        computer,
        sharing: None,
        working_dir: None,
        screen_geometry: None,
        max_background_processes: limit,
    }
}

#[tokio::test]
async fn a_local_background_limit_change_reaches_the_daemon_without_recording_events() {
    let (space, account, computer) = local_computer_space("/home/ada/Neha").await;
    let links = crate::computer_link::ComputerLinks::new();
    let (frames, mut outgoing) = tokio::sync::mpsc::channel(crate::computer_link::FRAME_QUEUE);
    let link = links.connect_with_hello(
        computer,
        frames,
        crate::computer_link::AccessCapabilities::SUPPORTED,
        None,
        None,
        crate::computer_link::ScreenDeclaration::default(),
        neha_computer::channel::CHANNEL_VERSION,
        None,
        crate::computer_link::HelloMetadata {
            capabilities: vec![neha::computer::MAX_BACKGROUND_PROCESSES_CAPABILITY.to_owned()],
            max_background_processes: Some(20),
            max_background_processes_pinned: Some(false),
            desktop_auto_install: None,
            desktop_power: None,
            ..Default::default()
        },
    );
    let context = space.context_builder().links(&links).build();
    let context = context.computers_env();
    let mut update = Box::pin(computer_update(
        &context,
        &account,
        Id::new(),
        "limit-change".to_owned(),
        background_limit_update(computer, Some(25)),
    ));
    let request = tokio::select! {
        frame = outgoing.recv() => match frame {
            Some(neha_computer::channel::HostFrame::SetMaxBackgroundProcesses { id, limit }) => {
                assert_eq!(limit, 25);
                id
            }
            other => panic!("expected the limit request, got {other:?}"),
        },
        result = &mut update => {
            panic!("the update ended before its limit request: ok={}", result.is_ok())
        }
    };
    assert_eq!(
        links.max_background_processes(computer),
        Some(20),
        "the live value waits for the daemon's acknowledgement"
    );
    link.deliver(
        request,
        crate::computer_link::Answer::MaxBackgroundProcessesUpdated {
            limit: Some(25),
            error: None,
        },
    );
    let outcome = update.await.expect("the acknowledged limit change commits");
    assert_eq!(outcome.result["max_background_processes"], 25);
    assert!(
        outcome.events.is_empty(),
        "a live limit change records no event"
    );
    assert_eq!(links.max_background_processes(computer), Some(25));

    // A daemon refusal is passed through without changing the cached value.
    let mut refused = Box::pin(computer_update(
        &context,
        &account,
        Id::new(),
        "limit-refused".to_owned(),
        background_limit_update(computer, Some(30)),
    ));
    let request = tokio::select! {
        frame = outgoing.recv() => match frame {
            Some(neha_computer::channel::HostFrame::SetMaxBackgroundProcesses { id, limit }) => {
                assert_eq!(limit, 30);
                id
            }
            other => panic!("expected the limit request, got {other:?}"),
        },
        result = &mut refused => {
            panic!("the update ended before its limit request: ok={}", result.is_ok())
        }
    };
    link.deliver(
        request,
        crate::computer_link::Answer::MaxBackgroundProcessesUpdated {
            limit: None,
            error: Some("this Computer's background process limit is pinned by its launch option or NEHA_MAX_BACKGROUND_PROCESSES".to_owned()),
        },
    );
    let error = refused.await.err().expect("the daemon refusal is returned");
    assert_eq!(error.code(), ErrorCode::InvalidArgument, "{error}");
    assert!(
        error.message().contains("pinned by its launch option"),
        "{error}"
    );
    assert_eq!(links.max_background_processes(computer), Some(25));
}

#[tokio::test]
async fn a_background_limit_change_refuses_bad_values_and_unsupported_computers() {
    let (space, account, local) = local_computer_space("/home/ada/Neha").await;
    let hosted = Id::new();
    let ssh = Id::new();
    space
        .record(
            Id::new(),
            "limit-kinds-setup",
            vec![
                EventDraft::new(
                    EventKind::ComputerCreated,
                    Author::User(account.id),
                    json!({
                        "computer": hosted,
                        "owner": account.id,
                        "kind": "hosted",
                        "workspace": "/tmp/hosted",
                        "name": "Hosted",
                        "sharing": "shared",
                    }),
                ),
                EventDraft::new(
                    EventKind::ComputerCreated,
                    Author::User(account.id),
                    json!({
                        "computer": ssh,
                        "owner": account.id,
                        "kind": "ssh",
                        "workspace": "/srv",
                        "name": "Build",
                        "sharing": "shared",
                        "ssh": {
                            "host": "build.example.com",
                            "port": 22,
                            "username": "ada",
                            "host_key_fingerprint": "SHA256:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
                            "auth_kind": "private_key",
                            "read_only": false,
                        },
                    }),
                ),
            ],
            json!({}),
        )
        .await;
    let links = crate::computer_link::ComputerLinks::new();
    let context = space.context_builder().links(&links).build();
    let context = context.computers_env();

    for limit in [0, 101] {
        let error = computer_update(
            &context,
            &account,
            Id::new(),
            format!("invalid-limit:{limit}"),
            background_limit_update(local, Some(limit)),
        )
        .await
        .err()
        .expect("an out-of-range limit is refused");
        assert_eq!(error.code(), ErrorCode::InvalidArgument, "{error}");
        assert_eq!(
            error.message(),
            "the background process limit must be between 1 and 100"
        );
    }

    let error = computer_update(
        &context,
        &account,
        Id::new(),
        "offline-limit".to_owned(),
        background_limit_update(local, Some(25)),
    )
    .await
    .err()
    .expect("an offline Local Computer refuses the change");
    assert_eq!(error.code(), ErrorCode::InvalidArgument, "{error}");
    assert_eq!(
        error.message(),
        "This computer is offline. Connect it before changing its background process limit."
    );

    // A connected daemon below the capability version cannot change its limit.
    let (link, _outgoing) =
        connect_test_link(&links, local, neha_computer::channel::CHANNEL_VERSION);
    let error = computer_update(
        &context,
        &account,
        Id::new(),
        "old-daemon-limit".to_owned(),
        background_limit_update(local, Some(25)),
    )
    .await
    .err()
    .expect("an old daemon refuses the change");
    assert_eq!(error.code(), ErrorCode::InvalidArgument, "{error}");
    assert!(
        error.message().contains("update"),
        "the refusal names the update: {error}"
    );
    drop(link);

    let error = computer_update(
        &context,
        &account,
        Id::new(),
        "hosted-limit".to_owned(),
        background_limit_update(hosted, Some(25)),
    )
    .await
    .err()
    .expect("a Hosted Computer refuses the change");
    assert_eq!(error.code(), ErrorCode::InvalidArgument, "{error}");
    assert_eq!(
        error.message(),
        "only a Local Computer's owner changes its background process limit"
    );
    let error = computer_update(
        &context,
        &account,
        Id::new(),
        "ssh-limit".to_owned(),
        background_limit_update(ssh, Some(25)),
    )
    .await
    .err()
    .expect("an SSH Computer refuses the change");
    assert_eq!(
        error.message(),
        "only a Local Computer's owner changes its background process limit"
    );

    let other = Account {
        id: Id::new(),
        display_name: "Eve".to_owned(),
        is_admin: false,
        role: neha::role::Role::Member,
    };
    let error = computer_update(
        &context,
        &other,
        Id::new(),
        "foreign-limit".to_owned(),
        background_limit_update(local, Some(25)),
    )
    .await
    .err()
    .expect("another user cannot change the limit");
    assert_eq!(error.code(), ErrorCode::NotFound, "{error}");

    let error = computer_update(
        &context,
        &account,
        Id::new(),
        "both-limit-and-workspace".to_owned(),
        neha::surface::ComputerUpdate {
            computer: local,
            sharing: None,
            working_dir: Some("/home/ada/Work".to_owned()),
            screen_geometry: None,
            max_background_processes: Some(25),
        },
    )
    .await
    .err()
    .expect("a Local update changes one field at a time");
    assert_eq!(error.code(), ErrorCode::InvalidArgument, "{error}");
    assert_eq!(
        error.message(),
        "a Local Computer update changes either its working directory or its background process limit, not both"
    );
}

#[tokio::test]
async fn a_local_workspace_change_is_recorded_only_after_the_daemon_acknowledges_it() {
    let (space, account, computer) = local_computer_space("/home/ada/Neha").await;
    let links = crate::computer_link::ComputerLinks::new();
    let (link, mut outgoing) =
        connect_test_link(&links, computer, neha_computer::channel::CHANNEL_VERSION);
    // A connected daemon reports the directory it served before the
    // change; the command's own answer must still name the new one.
    link.set_reported_workspace(Some("/home/ada/Neha".to_owned()));
    let context = space.context_builder().links(&links).build();
    let context = context.computers_env();
    let mut update = Box::pin(computer_update(
        &context,
        &account,
        Id::new(),
        "workspace-change".to_owned(),
        workspace_update(computer, Some("/home/ada/Work")),
    ));
    let request = tokio::select! {
        frame = outgoing.recv() => match frame {
            Some(neha_computer::channel::HostFrame::SetWorkspace { id, workspace }) => {
                assert_eq!(workspace, "/home/ada/Work");
                id
            }
            other => panic!("expected the workspace request, got {other:?}"),
        },
        result = &mut update => {
            panic!("the update ended before its workspace request: ok={}", result.is_ok())
        }
    };
    assert_eq!(
        space.plane.state.read().unwrap().computers[&computer].working_dir,
        "/home/ada/Neha",
        "the record waits for the daemon's acknowledgement"
    );
    link.deliver(
        request,
        Answer::WorkspaceUpdated {
            workspace: Some("/home/ada/Work".to_owned()),
            error: None,
        },
    );
    let outcome = update.await.expect("the acknowledged change commits");
    assert_eq!(outcome.result["working_dir"], "/home/ada/Work");
    assert_eq!(
        space.plane.state.read().unwrap().computers[&computer].working_dir,
        "/home/ada/Work"
    );
    assert_eq!(
        link.reported_workspace().as_deref(),
        Some("/home/ada/Work"),
        "the live link reports the canonical directory"
    );
    let event = outcome.events.last().expect("the recorded event");
    assert_eq!(event.kind, EventKind::ComputerUpdated);
    assert_eq!(event.version, 2);
    assert_eq!(event.data["workspace"], "/home/ada/Work");
}

#[tokio::test]
async fn a_windows_workspace_acknowledgement_is_normalized_before_it_is_recorded() {
    let (space, account, computer) = local_computer_space(r"C:\Users\Ada\Neha").await;
    let links = crate::computer_link::ComputerLinks::new();
    let (frames, mut outgoing) = tokio::sync::mpsc::channel(crate::computer_link::FRAME_QUEUE);
    let link = links.connect_with_version(
        computer,
        frames,
        crate::computer_link::AccessCapabilities {
            path_style: neha::folder::PathStyle::Windows,
            ..crate::computer_link::AccessCapabilities::SUPPORTED
        },
        None,
        None,
        crate::computer_link::ScreenDeclaration::default(),
        neha_computer::channel::CHANNEL_VERSION,
        None,
    );
    let context = space.context_builder().links(&links).build();
    let context = context.computers_env();
    let mut update = Box::pin(computer_update(
        &context,
        &account,
        Id::new(),
        "windows-workspace".to_owned(),
        workspace_update(computer, Some(r"C:\Users\Ada\Work")),
    ));
    let request = tokio::select! {
        frame = outgoing.recv() => match frame {
            Some(neha_computer::channel::HostFrame::SetWorkspace { id, workspace }) => {
                assert_eq!(workspace, r"C:\Users\Ada\Work");
                id
            }
            other => panic!("expected the workspace request, got {other:?}"),
        },
        result = &mut update => {
            panic!("the update ended before its workspace request: ok={}", result.is_ok())
        }
    };
    // A Windows daemon may acknowledge the directory with its verbatim
    // prefix; the record, event, result, and link keep the drive-letter
    // spelling of the same path.
    link.deliver(
        request,
        Answer::WorkspaceUpdated {
            workspace: Some(r"\\?\C:\Users\Ada\Work".to_owned()),
            error: None,
        },
    );
    let outcome = update
        .await
        .expect("the normalized acknowledgement commits");
    assert_eq!(outcome.result["working_dir"], r"C:\Users\Ada\Work");
    let event = outcome.events.last().expect("the recorded event");
    assert_eq!(event.kind, EventKind::ComputerUpdated);
    assert_eq!(event.version, 2);
    assert_eq!(event.data["workspace"], r"C:\Users\Ada\Work");
    assert_eq!(
        link.reported_workspace().as_deref(),
        Some(r"C:\Users\Ada\Work")
    );
    assert_eq!(
        space.plane.state.read().unwrap().computers[&computer].working_dir,
        r"C:\Users\Ada\Work"
    );
}

#[tokio::test]
async fn an_unusable_workspace_acknowledgement_is_refused_and_rolled_back() {
    let (space, account, computer) = local_computer_space("/home/ada/Neha").await;
    let links = crate::computer_link::ComputerLinks::new();
    let (link, mut outgoing) =
        connect_test_link(&links, computer, neha_computer::channel::CHANNEL_VERSION);
    link.set_reported_workspace(Some("/home/ada/Neha".to_owned()));
    let context = space.context_builder().links(&links).build();
    let context = context.computers_env();
    let mut update = Box::pin(computer_update(
        &context,
        &account,
        Id::new(),
        "workspace-unusable".to_owned(),
        workspace_update(computer, Some("/home/ada/Work")),
    ));
    let request = tokio::select! {
        frame = outgoing.recv() => match frame {
            Some(neha_computer::channel::HostFrame::SetWorkspace { id, workspace }) => {
                assert_eq!(workspace, "/home/ada/Work");
                id
            }
            other => panic!("expected the workspace request, got {other:?}"),
        },
        result = &mut update => {
            panic!("the update ended before its workspace request: ok={}", result.is_ok())
        }
    };
    link.deliver(
        request,
        Answer::WorkspaceUpdated {
            workspace: Some("/home/ada/Wo\u{7}rk".to_owned()),
            error: None,
        },
    );
    // The daemon acknowledged a path with a control character: the Space
    // refuses the record and restores the directory it kept.
    let rollback = tokio::select! {
        frame = outgoing.recv() => match frame {
            Some(neha_computer::channel::HostFrame::SetWorkspace { id, workspace }) => {
                assert_eq!(workspace, "/home/ada/Neha");
                id
            }
            other => panic!("expected the rollback request, got {other:?}"),
        },
        result = &mut update => {
            panic!("the update ended before its rollback request: ok={}", result.is_ok())
        }
    };
    link.deliver(
        rollback,
        Answer::WorkspaceUpdated {
            workspace: Some("/home/ada/Neha".to_owned()),
            error: None,
        },
    );
    let error = match update.await {
        Err(error) => error,
        Ok(_) => panic!("an unusable acknowledgement must be refused"),
    };
    assert_eq!(error.code(), ErrorCode::InvalidArgument, "{error}");
    assert!(
        error.message().contains("unusable working directory")
            && error.message().contains("control characters"),
        "{error}"
    );
    assert_eq!(
        space.plane.state.read().unwrap().computers[&computer].working_dir,
        "/home/ada/Neha"
    );
    assert_eq!(
        link.reported_workspace().as_deref(),
        Some("/home/ada/Neha"),
        "the link keeps the old reported directory"
    );
    assert!(links.online(computer));
}

#[tokio::test]
async fn a_workspace_change_gate_is_per_computer() {
    let (space, account, first) = local_computer_space("/home/ada/Neha").await;
    let second = Id::new();
    space
        .record(
            Id::new(),
            "second-local-computer",
            vec![EventDraft::new(
                EventKind::ComputerCreated,
                Author::User(account.id),
                json!({
                    "computer": second,
                    "owner": account.id,
                    "kind": "local",
                    "workspace": "/home/ada/Other",
                    "name": "Other Laptop",
                    "sharing": "shared",
                }),
            )],
            json!({}),
        )
        .await;
    let links = crate::computer_link::ComputerLinks::new();
    let (link, mut outgoing) =
        connect_test_link(&links, second, neha_computer::channel::CHANNEL_VERSION);
    let context = space.context_builder().links(&links).build();
    let context = context.computers_env();
    // Hold one Computer's workspace gate: another Computer's change must
    // not wait on it, nor on the global assignment lock during its RPC.
    let held = space.plane.locks.workspace_change(first).await;
    let mut update = Box::pin(computer_update(
        &context,
        &account,
        Id::new(),
        "other-computer-workspace".to_owned(),
        workspace_update(second, Some("/home/ada/OtherWork")),
    ));
    let request = tokio::select! {
        frame = outgoing.recv() => match frame {
            Some(neha_computer::channel::HostFrame::SetWorkspace { id, workspace }) => {
                assert_eq!(workspace, "/home/ada/OtherWork");
                id
            }
            other => panic!("expected the workspace request, got {other:?}"),
        },
        result = &mut update => {
            panic!("the second Computer waited on another Computer's gate: ok={}", result.is_ok())
        }
    };
    assert!(
        !space.plane.locks.computer_assignments_held_for_test(),
        "the workspace RPC must not hold the Computer-assignment lock"
    );
    link.deliver(
        request,
        Answer::WorkspaceUpdated {
            workspace: Some("/home/ada/OtherWork".to_owned()),
            error: None,
        },
    );
    let outcome = tokio::time::timeout(std::time::Duration::from_secs(1), update)
        .await
        .expect("the other Computer's change finishes")
        .expect("the change commits");
    assert_eq!(outcome.result["working_dir"], "/home/ada/OtherWork");
    assert_eq!(
        link.reported_workspace().as_deref(),
        Some("/home/ada/OtherWork")
    );
    drop(held);
}

#[tokio::test]
async fn a_failed_workspace_record_rolls_the_daemon_back() {
    let (space, account, computer) = local_computer_space("/home/ada/Neha").await;
    let links = crate::computer_link::ComputerLinks::new();
    let (link, mut outgoing) =
        connect_test_link(&links, computer, neha_computer::channel::CHANNEL_VERSION);
    let context = space.context_builder().links(&links).build();
    let context = context.computers_env();
    space
        .record
        .refuse_next_append_matching_for_test("workspace-rollback");
    let mut update = Box::pin(computer_update(
        &context,
        &account,
        Id::new(),
        "workspace-rollback".to_owned(),
        workspace_update(computer, Some("/home/ada/Work")),
    ));
    let request = tokio::select! {
        frame = outgoing.recv() => match frame {
            Some(neha_computer::channel::HostFrame::SetWorkspace { id, workspace }) => {
                assert_eq!(workspace, "/home/ada/Work");
                id
            }
            other => panic!("expected the workspace request, got {other:?}"),
        },
        result = &mut update => {
            panic!("the update ended before its workspace request: ok={}", result.is_ok())
        }
    };
    link.deliver(
        request,
        Answer::WorkspaceUpdated {
            workspace: Some("/home/ada/Work".to_owned()),
            error: None,
        },
    );
    // The record append fails after the daemon applied the change: the
    // Space restores the recorded directory before answering the error.
    let rollback = tokio::select! {
        frame = outgoing.recv() => match frame {
            Some(neha_computer::channel::HostFrame::SetWorkspace { id, workspace }) => {
                assert_eq!(workspace, "/home/ada/Neha");
                id
            }
            other => panic!("expected the rollback request, got {other:?}"),
        },
        result = &mut update => {
            panic!("the update ended before its rollback request: ok={}", result.is_ok())
        }
    };
    link.deliver(
        rollback,
        Answer::WorkspaceUpdated {
            workspace: Some("/home/ada/Neha".to_owned()),
            error: None,
        },
    );
    let error = match update.await {
        Err(error) => error,
        Ok(_) => panic!("the failed record answers an error"),
    };
    assert_eq!(error.code(), ErrorCode::Internal);
    assert_eq!(
        space.plane.state.read().unwrap().computers[&computer].working_dir,
        "/home/ada/Neha"
    );
    assert_eq!(
        link.reported_workspace(),
        None,
        "a failed record publishes no new reported directory"
    );
    assert!(
        links.online(computer),
        "a successful rollback keeps the channel connected"
    );
}

#[tokio::test]
async fn a_refused_workspace_rollback_disconnects_the_channel() {
    let (space, account, computer) = local_computer_space("/home/ada/Neha").await;
    let links = crate::computer_link::ComputerLinks::new();
    let (link, mut outgoing) =
        connect_test_link(&links, computer, neha_computer::channel::CHANNEL_VERSION);
    let context = space.context_builder().links(&links).build();
    let context = context.computers_env();
    space
        .record
        .refuse_next_append_matching_for_test("workspace-disconnect");
    let mut update = Box::pin(computer_update(
        &context,
        &account,
        Id::new(),
        "workspace-disconnect".to_owned(),
        workspace_update(computer, Some("/home/ada/Work")),
    ));
    let request = tokio::select! {
        frame = outgoing.recv() => match frame {
            Some(neha_computer::channel::HostFrame::SetWorkspace { id, .. }) => id,
            other => panic!("expected the workspace request, got {other:?}"),
        },
        result = &mut update => {
            panic!("the update ended before its workspace request: ok={}", result.is_ok())
        }
    };
    link.deliver(
        request,
        Answer::WorkspaceUpdated {
            workspace: Some("/home/ada/Work".to_owned()),
            error: None,
        },
    );
    let rollback = tokio::select! {
        frame = outgoing.recv() => match frame {
            Some(neha_computer::channel::HostFrame::SetWorkspace { id, workspace }) => {
                assert_eq!(workspace, "/home/ada/Neha");
                id
            }
            other => panic!("expected the rollback request, got {other:?}"),
        },
        result = &mut update => {
            panic!("the update ended before its rollback request: ok={}", result.is_ok())
        }
    };
    // The daemon refuses the restore: the Space closes the channel so its
    // next greeting and bind use the recorded directory again.
    link.deliver(
        rollback,
        Answer::WorkspaceUpdated {
            workspace: None,
            error: Some("cannot restore".to_owned()),
        },
    );
    let error = match update.await {
        Err(error) => error,
        Ok(_) => panic!("the failed record answers an error"),
    };
    assert_eq!(error.code(), ErrorCode::Internal);
    assert!(!links.online(computer), "the un-restored channel is closed");
    assert!(link.is_closed());
    assert_eq!(
        space.plane.state.read().unwrap().computers[&computer].working_dir,
        "/home/ada/Neha"
    );
}

#[tokio::test]
async fn a_local_workspace_change_refuses_bad_paths_and_offline_daemons() {
    let (space, account, computer) = local_computer_space("/home/ada/Neha").await;
    let links = crate::computer_link::ComputerLinks::new();
    let context = space.context_builder().links(&links).build();
    let context = context.computers_env();

    // Static path checks run before any daemon request, even while offline.
    for (path, message) in [
        ("/", "a working directory cannot be a root directory"),
        (
            "relative/work",
            "a working directory must be an absolute path",
        ),
        (
            "/home/ada/../etc",
            "a working directory cannot contain `..`",
        ),
        (
            "/home/ada/\u{7}work",
            "a working directory cannot contain control characters",
        ),
    ] {
        let error = computer_update(
            &context,
            &account,
            Id::new(),
            format!("invalid:{path}"),
            workspace_update(computer, Some(path)),
        )
        .await
        .err()
        .expect("an invalid working directory is refused");
        assert_eq!(error.code(), ErrorCode::InvalidArgument, "{path}: {error}");
        assert!(error.message().contains(message), "{path}: {error}");
    }
    // A Local update that names no directory changes nothing.
    let error = computer_update(
        &context,
        &account,
        Id::new(),
        "missing-workspace".to_owned(),
        workspace_update(computer, None),
    )
    .await
    .err()
    .expect("a Local update needs a working directory");
    assert_eq!(
        error.message(),
        "a Local Computer update needs a working directory change"
    );
    // Offline: no daemon can apply the change.
    let error = computer_update(
        &context,
        &account,
        Id::new(),
        "offline".to_owned(),
        workspace_update(computer, Some("/home/ada/Work")),
    )
    .await
    .err()
    .expect("an offline Local Computer refuses the change");
    assert_eq!(error.code(), ErrorCode::InvalidArgument, "{error}");
    assert_eq!(
        error.message(),
        "This computer is offline. Connect it before changing its working directory."
    );

    // A Windows Local Computer uses its own path style.
    let windows = Id::new();
    space
        .record(
            Id::new(),
            "windows-local-setup",
            vec![EventDraft::new(
                EventKind::ComputerCreated,
                Author::User(account.id),
                json!({
                    "computer": windows,
                    "owner": account.id,
                    "kind": "local",
                    "workspace": "C:\\Users\\Ada\\Neha",
                    "name": "Desktop",
                    "sharing": "shared",
                }),
            )],
            json!({}),
        )
        .await;
    let error = computer_update(
        &context,
        &account,
        Id::new(),
        "windows-root".to_owned(),
        workspace_update(windows, Some("C:\\")),
    )
    .await
    .err()
    .expect("a drive root is refused");
    assert_eq!(error.code(), ErrorCode::InvalidArgument, "{error}");
    assert!(
        error.message().contains("cannot be a drive root"),
        "{error}"
    );
    let error = computer_update(
        &context,
        &account,
        Id::new(),
        "windows-offline".to_owned(),
        workspace_update(windows, Some("C:\\Users\\Ada\\Work")),
    )
    .await
    .err()
    .expect("the Windows path is accepted and reaches the offline check");
    assert!(error.message().contains("offline"), "{error}");
}

#[tokio::test]
async fn a_daemons_workspace_refusal_is_passed_through_without_recording() {
    let (space, account, computer) = local_computer_space("/home/ada/Neha").await;
    let links = crate::computer_link::ComputerLinks::new();
    let (link, mut outgoing) =
        connect_test_link(&links, computer, neha_computer::channel::CHANNEL_VERSION);
    let context = space.context_builder().links(&links).build();
    let context = context.computers_env();
    let mut update = Box::pin(computer_update(
        &context,
        &account,
        Id::new(),
        "daemon-refuses".to_owned(),
        workspace_update(computer, Some("/mnt/usb/Neha")),
    ));
    let request = tokio::select! {
        frame = outgoing.recv() => match frame {
            Some(neha_computer::channel::HostFrame::SetWorkspace { id, .. }) => id,
            other => panic!("expected the workspace request, got {other:?}"),
        },
        result = &mut update => {
            panic!("the update ended before its workspace request: ok={}", result.is_ok())
        }
    };
    link.deliver(
        request,
        Answer::WorkspaceUpdated {
            workspace: None,
            error: Some(
                "working directory /mnt/usb/Neha is unavailable: the disk is not connected"
                    .to_owned(),
            ),
        },
    );
    let error = update.await.err().expect("the refusal is reported");
    assert_eq!(error.code(), ErrorCode::InvalidArgument, "{error}");
    assert_eq!(
        error.message(),
        "working directory /mnt/usb/Neha is unavailable: the disk is not connected"
    );
    assert_eq!(
        space.plane.state.read().unwrap().computers[&computer].working_dir,
        "/home/ada/Neha",
        "the refused change leaves the record untouched"
    );
    assert_eq!(link.reported_workspace(), None);
}

#[tokio::test]
async fn a_local_workspace_change_refuses_a_daemon_below_the_workspace_version() {
    let (space, account, computer) = local_computer_space("/home/ada/Neha").await;
    let links = crate::computer_link::ComputerLinks::new();
    let (_link, mut outgoing) = connect_test_link(
        &links,
        computer,
        neha::computer::WORKSPACE_MANAGEMENT_CHANNEL_VERSION - 1,
    );
    let context = space.context_builder().links(&links).build();
    let context = context.computers_env();
    let error = computer_update(
        &context,
        &account,
        Id::new(),
        "old-workspace".to_owned(),
        workspace_update(computer, Some("/home/ada/Work")),
    )
    .await
    .err()
    .expect("a daemon below the workspace version is refused");
    assert_eq!(error.code(), ErrorCode::InvalidArgument, "{error}");
    assert_eq!(
        error.message(),
        neha::computer::feature_unavailable_refusal(
            "Laptop",
            neha::computer::ComputerFeature::WorkspaceManagement
        )
    );
    assert!(
        outgoing.try_recv().is_err(),
        "no SetWorkspace frame reaches a daemon that cannot decode it"
    );
}

#[tokio::test]
async fn only_the_owner_changes_a_workspace_and_only_for_local_or_ssh_computers() {
    let (space, account, local) = local_computer_space("/home/ada/Neha").await;
    let hosted = Id::new();
    let ssh = Id::new();
    space
        .record(
            Id::new(),
            "workspace-kinds-setup",
            vec![
                EventDraft::new(
                    EventKind::ComputerCreated,
                    Author::User(account.id),
                    json!({
                        "computer": hosted,
                        "owner": account.id,
                        "kind": "hosted",
                        "workspace": "/tmp/hosted",
                        "name": "Hosted",
                        "sharing": "shared",
                    }),
                ),
                EventDraft::new(
                    EventKind::ComputerCreated,
                    Author::User(account.id),
                    json!({
                        "computer": ssh,
                        "owner": account.id,
                        "kind": "ssh",
                        "workspace": "/srv",
                        "name": "Build",
                        "sharing": "shared",
                        "ssh": {
                            "host": "build.example.com",
                            "port": 22,
                            "username": "ada",
                            "host_key_fingerprint": "SHA256:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
                            "auth_kind": "private_key",
                            "read_only": false,
                        },
                    }),
                ),
            ],
            json!({}),
        )
        .await;
    let links = crate::computer_link::ComputerLinks::new();
    let context = space.context_builder().links(&links).build();
    let context = context.computers_env();

    // Another User cannot learn or change the owner's Computer.
    let other = Account {
        id: Id::new(),
        display_name: "Eve".to_owned(),
        is_admin: false,
        role: neha::role::Role::Member,
    };
    let error = computer_update(
        &context,
        &other,
        Id::new(),
        "foreign-workspace".to_owned(),
        workspace_update(local, Some("/home/ada/Work")),
    )
    .await
    .err()
    .expect("a foreign update is refused");
    assert_eq!(error.code(), ErrorCode::NotFound, "{error}");
    assert_eq!(error.message(), "no such Computer");

    // A Hosted Computer works only in its Workspace.
    let error = computer_update(
        &context,
        &account,
        Id::new(),
        "hosted-workspace".to_owned(),
        workspace_update(hosted, Some("/home/ada/Work")),
    )
    .await
    .err()
    .expect("a Hosted Computer refuses a workspace change");
    assert_eq!(error.code(), ErrorCode::InvalidArgument, "{error}");
    assert_eq!(
        error.message(),
        "only a Local or SSH Computer changes its working directory"
    );

    // An SSH Computer's default remote directory is recorded directly,
    // with the same path rules as its own settings command.
    let outcome = computer_update(
        &context,
        &account,
        Id::new(),
        "ssh-workspace".to_owned(),
        workspace_update(ssh, Some("/srv/project")),
    )
    .await
    .expect("an SSH workspace change commits");
    assert_eq!(outcome.result["working_dir"], "/srv/project");
    assert_eq!(
        space.plane.state.read().unwrap().computers[&ssh].working_dir,
        "/srv/project"
    );
    let error = computer_update(
        &context,
        &account,
        Id::new(),
        "ssh-relative".to_owned(),
        workspace_update(ssh, Some("project")),
    )
    .await
    .err()
    .expect("a relative SSH directory is refused");
    assert_eq!(error.code(), ErrorCode::InvalidArgument, "{error}");
    assert!(
        error.message().contains("must be an absolute path"),
        "{error}"
    );
    // An empty value clears the default remote directory.
    let cleared = computer_update(
        &context,
        &account,
        Id::new(),
        "ssh-clear".to_owned(),
        workspace_update(ssh, Some("")),
    )
    .await
    .expect("clearing the SSH default directory commits");
    assert_eq!(cleared.result["working_dir"], "");
    assert_eq!(
        space.plane.state.read().unwrap().computers[&ssh].working_dir,
        ""
    );
}

#[tokio::test]
async fn a_connected_local_computer_shows_the_workspace_its_daemon_reports() {
    let (space, account, computer) = local_computer_space("/home/ada/Neha").await;
    let links = crate::computer_link::ComputerLinks::new();
    let (link, _outgoing) =
        connect_test_link(&links, computer, neha_computer::channel::CHANNEL_VERSION);
    let context = space.context();
    let view = space.plane.state.read().unwrap().computers[&computer].clone();
    let seen = viewed_computer(
        &view,
        context.runtime(),
        &links,
        context.ssh(),
        context.worker(),
        context.compute_meter(),
    );
    assert_eq!(
        seen.working_dir, "/home/ada/Neha",
        "without a report the record names the directory"
    );

    link.set_reported_workspace(Some("/home/ada/Live".to_owned()));
    let seen = viewed_computer(
        &view,
        context.runtime(),
        &links,
        context.ssh(),
        context.worker(),
        context.compute_meter(),
    );
    assert_eq!(
        seen.working_dir, "/home/ada/Live",
        "a connected daemon's report wins over the record"
    );
    let other = viewed_computer_for(
        &view,
        context.runtime(),
        &links,
        context.ssh(),
        context.worker(),
        context.compute_meter(),
        account.id,
        Id::new(),
    );
    assert_eq!(
        other.working_dir, "",
        "another User never learns the owner's directory"
    );

    link.set_reported_workspace(Some(String::new()));
    let seen = viewed_computer(
        &view,
        context.runtime(),
        &links,
        context.ssh(),
        context.worker(),
        context.compute_meter(),
    );
    assert_eq!(
        seen.working_dir, "/home/ada/Neha",
        "an empty report names no directory and keeps the record"
    );
}
