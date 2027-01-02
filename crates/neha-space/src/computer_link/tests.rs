use std::sync::Arc;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use neha::id::Id;
use neha_computer::channel::{
    CHANNEL_VERSION, ComputerMcpServerConfig, DeviceFrame, HostFrame,
    MAINTENANCE_PROTOCOL_MIN_VERSION, WirePicture,
};
use neha_computer::{Action, ActionStatus, ToolOutput};
use tokio::sync::mpsc;

use std::sync::atomic::{AtomicBool, Ordering};

use super::mcp::{MAX_MCP_ERROR_BYTES, McpListFlightEntry, McpListFlightGuard};
use super::updates::{
    MAX_UPDATE_NOTICES, TrackedUpdate, UPDATE_REPORT_TIMEOUT, UpdateNoticeKey, UpdateNotices,
};
use super::{
    AccessCapabilities, Answer, ComputerLink, ComputerLinks, ComputerRejection, FRAME_QUEUE,
    HelloMetadata, MAX_DOCUMENT_PICTURES, MAX_OFFICE_PYTHON_BYTES, OFFLINE, RequestAttempt,
    ScreenDeclaration, UpdateDispatchRefusal, answer, bounded_mcp_error, workspace_path_style,
};
use neha_computer::{
    ComputerFeature, ComputerUpdateCapability, ComputerUpdateProgress, ComputerUpdateStatus,
    UpdateStage, UpdateUnavailableReason,
};

fn connected() -> (
    ComputerLinks,
    Id,
    Arc<ComputerLink>,
    mpsc::Receiver<HostFrame>,
) {
    let links = ComputerLinks::new();
    links.use_fast_timeouts_for_test();
    let computer = Id::new();
    let (frames, outgoing) = mpsc::channel(FRAME_QUEUE);
    let link = links.connect(computer, frames, super::AccessCapabilities::SUPPORTED);

    (links, computer, link, outgoing)
}

#[test]
fn an_offline_local_computer_reads_its_path_style_from_the_workspace() {
    assert_eq!(
        workspace_path_style(r"D:\work\ticketing"),
        neha::folder::PathStyle::Windows
    );
    assert_eq!(
        workspace_path_style("D:/work/ticketing"),
        neha::folder::PathStyle::Windows
    );
    assert_eq!(
        workspace_path_style(r"\\server\share"),
        neha::folder::PathStyle::Windows
    );
    assert_eq!(
        workspace_path_style("/home/ada/neha"),
        neha::folder::PathStyle::Posix
    );
    assert_eq!(workspace_path_style(""), neha::folder::PathStyle::Posix);

    let windows = AccessCapabilities::unsupported_for_workspace(r"D:\work\ticketing");
    assert_eq!(windows.path_style, neha::folder::PathStyle::Windows);
    assert!(!windows.grants, "unknown access stays unsupported");
    assert!(!windows.supports_cwd);
    let posix = AccessCapabilities::unsupported_for_workspace("/home/ada");
    assert_eq!(posix, AccessCapabilities::UNSUPPORTED);
}

#[test]
fn a_link_records_the_path_style_its_handshake_declared() {
    let (_links, _computer, link, _outgoing) = connected();
    assert_eq!(link.path_style(), neha::folder::PathStyle::Posix);

    let links = ComputerLinks::new();
    let computer = Id::new();
    let (frames, _outgoing) = mpsc::channel(FRAME_QUEUE);
    let windows = links.connect(
        computer,
        frames,
        AccessCapabilities {
            path_style: neha::folder::PathStyle::Windows,
            ..AccessCapabilities::SUPPORTED
        },
    );
    assert_eq!(windows.path_style(), neha::folder::PathStyle::Windows);
}

#[test]
fn a_link_records_the_channel_version_it_negotiated() {
    let links = ComputerLinks::new();
    let computer = Id::new();
    assert_eq!(
        links.channel_version(computer),
        None,
        "a Computer with no channel negotiates no version"
    );

    let (frames, _outgoing) = mpsc::channel(FRAME_QUEUE);
    let current = links.connect(computer, frames, super::AccessCapabilities::SUPPORTED);
    assert_eq!(
        current.channel_version(),
        neha_computer::channel::CHANNEL_VERSION
    );
    assert_eq!(
        links.channel_version(computer),
        Some(neha_computer::channel::CHANNEL_VERSION)
    );
}

#[test]
fn an_answer_names_its_request_and_converts_the_wire_shape() {
    let (id, result) = answer(DeviceFrame::Result {
        id: 7,
        status: ActionStatus::Succeeded,
        output: ToolOutput::full("done"),
        picture: None,
        ui_preview: None,
    })
    .unwrap();
    assert_eq!(id, 7);
    match result {
        Answer::ActionResult {
            result, picture, ..
        } => {
            assert_eq!(result.status, ActionStatus::Succeeded);
            assert_eq!(result.output.text, "done");
            assert!(result.error.is_none());
            assert!(picture.is_none());
        }
        other => panic!("expected an action result, got {other:?}"),
    }

    // A picture travels with the result that carried it, decoded from the
    // wire's base64 into the bytes the loop reads.
    let (_, with_picture) = answer(DeviceFrame::Result {
        id: 11,
        status: ActionStatus::Succeeded,
        output: ToolOutput::full("screenshot 1280x800 (4 bytes)"),
        picture: Some(WirePicture {
            media_type: "image/jpeg".to_owned(),
            bytes: URL_SAFE_NO_PAD.encode([0xff, 0xd8, 0xff, 0xd9]),
            width: 1280,
            height: 800,
            display_width: 1280,
            display_height: 800,
        }),
        ui_preview: None,
    })
    .unwrap();
    match with_picture {
        Answer::ActionResult {
            result, picture, ..
        } => {
            assert_eq!(result.status, ActionStatus::Succeeded);
            let picture = picture.expect("the result carried a picture");
            assert_eq!(picture.media_type, "image/jpeg");
            assert_eq!(picture.bytes, [0xff, 0xd8, 0xff, 0xd9]);
            assert_eq!(picture.width, 1280);
        }
        other => panic!("expected an action result, got {other:?}"),
    }

    let (_, failed) = answer(DeviceFrame::Result {
        id: 8,
        status: ActionStatus::Failed,
        output: ToolOutput::full("the Computer refused"),
        picture: None,
        ui_preview: None,
    })
    .unwrap();
    assert!(
        matches!(failed, Answer::ActionResult { result, .. } if result.error.as_deref() == Some("the Computer refused"))
    );

    let bytes = URL_SAFE_NO_PAD.encode([0_u8, 1, 2, 255]);
    let (_, bytes_answer) = answer(DeviceFrame::Bytes { id: 9, bytes }).unwrap();
    assert!(matches!(bytes_answer, Answer::Bytes(value) if value == [0, 1, 2, 255]));

    let (_, failure) = answer(DeviceFrame::Failed {
        id: 10,
        message: "the Computer refused".to_owned(),
    })
    .unwrap();
    assert!(matches!(failure, Answer::Failed(message) if message == "the Computer refused"));

    let (_, size) = answer(DeviceFrame::ScreenGeometryApplied {
        id: 12,
        error: None,
    })
    .unwrap();
    assert!(
        matches!(size, Answer::ScreenGeometryApplied { error: None }),
        "a successful size answer names the request: {size:?}"
    );
    let (_, refused) = answer(DeviceFrame::ScreenGeometryApplied {
        id: 13,
        error: Some("the X server refused it".to_owned()),
    })
    .unwrap();
    assert!(
        matches!(refused, Answer::ScreenGeometryApplied { error: Some(reason) } if reason == "the X server refused it")
    );

    assert!(answer(DeviceFrame::Pong).is_none());
}

#[test]
fn a_document_result_above_the_picture_bound_is_refused_whole() {
    fn wire_picture() -> WirePicture {
        WirePicture {
            media_type: "image/jpeg".to_owned(),
            bytes: URL_SAFE_NO_PAD.encode([0xff, 0xd8, 0xff, 0xd9]),
            width: 2,
            height: 2,
            display_width: 2,
            display_height: 2,
        }
    }
    // At the bound every picture decodes, in page order.
    let (_, bounded) = answer(DeviceFrame::DocumentResult {
        id: 21,
        status: ActionStatus::Succeeded,
        output: ToolOutput::full("rendered 8 pages"),
        pictures: (0..MAX_DOCUMENT_PICTURES).map(|_| wire_picture()).collect(),
    })
    .unwrap();
    match bounded {
        Answer::DocumentResult { result, pictures } => {
            assert_eq!(result.status, ActionStatus::Succeeded);
            assert_eq!(pictures.len(), MAX_DOCUMENT_PICTURES);
            assert_eq!(pictures[7].bytes, [0xff, 0xd8, 0xff, 0xd9]);
        }
        other => panic!("expected a document result, got {other:?}"),
    }
    // One page more refuses the whole frame: no picture is decoded and
    // the request fails with the count the Computer sent.
    let (id, refused) = answer(DeviceFrame::DocumentResult {
        id: 22,
        status: ActionStatus::Succeeded,
        output: ToolOutput::full("rendered 9 pages"),
        pictures: (0..=MAX_DOCUMENT_PICTURES)
            .map(|_| wire_picture())
            .collect(),
    })
    .unwrap();
    assert_eq!(id, 22);
    assert!(
        matches!(refused, Answer::Failed(ref message) if message.contains("9") && message.contains("at most 8")),
        "an oversized document result fails its request: {refused:?}"
    );
}

#[tokio::test]
async fn an_action_goes_out_and_its_answer_resolves_it() {
    let (links, computer, link, mut outgoing) = connected();
    let bot = Id::new();
    assert!(links.online(computer));

    let sent = tokio::spawn({
        let link = Arc::clone(&link);
        async move {
            link.act(
                1,
                bot,
                Action::Shell {
                    command: "pwd".to_owned(),
                },
                None,
                &neha_computer::channel::AccessFrame::default(),
                &[],
            )
            .await
        }
    });
    let frame = outgoing.recv().await.unwrap();
    assert_eq!(
        frame,
        HostFrame::Action {
            working_dir_fallback: false,
            id: 1,
            bot: bot.to_string(),
            action: neha_computer::channel::WireAction::Shell {
                command: "pwd".to_owned(),
            },
            working_dir: None,
            access: Default::default(),
            env: Vec::new(),
            secret_files: Vec::new(),
            traceparent: None,
            screen_generation: None,

            bot_folder: None,
            ensure_shared: false,

            workspace: None,
        }
    );

    link.deliver(
        1,
        Answer::ActionResult {
            result: neha_computer::ActionResult::succeeded(ToolOutput::full("/bot")),
            picture: None,
            ui_preview: None,
        },
    );
    assert!(matches!(
        sent.await.unwrap(),
        Answer::ActionResult { result, .. } if result.output.text == "/bot"
    ));
}

#[tokio::test]
async fn reads_and_writes_name_their_bot_and_encode_bytes() {
    let (_links, _computer, link, mut outgoing) = connected();
    let bot = Id::new();
    let access = neha_computer::channel::AccessFrame {
        current_grants: None,
        current_read_grants: None,
        full_access: true,
        write_roots: vec!["/data/shared".to_owned()],
        read_roots: Vec::new(),
    };
    let reader = tokio::spawn({
        let link = Arc::clone(&link);
        let access = access.clone();
        async move { link.read(2, bot, "notes.txt", None, false, &access).await }
    });
    assert_eq!(
        outgoing.recv().await.unwrap(),
        HostFrame::Read {
            id: 2,
            bot: bot.to_string(),
            path: "notes.txt".to_owned(),
            working_dir: None,
            working_dir_fallback: false,
            access: access.clone(),

            bot_folder: None,

            workspace: None,
        }
    );
    link.deliver(2, Answer::Bytes(b"hello".to_vec()));
    assert!(matches!(reader.await.unwrap(), Answer::Bytes(bytes) if bytes == b"hello"));

    let writer = tokio::spawn({
        let link = Arc::clone(&link);
        let access = access.clone();
        async move {
            link.write(3, bot, "out.bin", b"hello".to_vec(), None, false, &access)
                .await
        }
    });
    assert_eq!(
        outgoing.recv().await.unwrap(),
        HostFrame::Write {
            id: 3,
            bot: bot.to_string(),
            path: "out.bin".to_owned(),
            bytes: URL_SAFE_NO_PAD.encode(b"hello"),
            working_dir: None,
            working_dir_fallback: false,
            access,

            bot_folder: None,

            workspace: None,
        }
    );
    link.deliver(3, Answer::Bytes(Vec::new()));
    assert!(matches!(writer.await.unwrap(), Answer::Bytes(bytes) if bytes.is_empty()));
}

#[tokio::test]
async fn a_disconnect_marks_the_computer_offline_and_fails_pending_requests() {
    let (links, computer, link, _outgoing) = connected();
    let waiting = tokio::spawn({
        let link = Arc::clone(&link);
        async move {
            link.read(
                4,
                Id::new(),
                "/etc/hostname",
                None,
                false,
                &Default::default(),
            )
            .await
        }
    });
    tokio::task::yield_now().await;

    assert!(links.disconnect(&link));
    assert!(!links.online(computer));
    assert!(matches!(waiting.await.unwrap(), Answer::Gone(message) if message == OFFLINE));
    assert!(
        matches!(
            link
                .act(
                    5,
                    Id::new(),
                    Action::Shell { command: "true".to_owned() },
                    None,
                    &neha_computer::channel::AccessFrame::default(),
                    &[],
                )
                .await,
            Answer::Gone(message) if message == OFFLINE
        ),
        "a closed channel refuses new requests"
    );
}

#[tokio::test]
async fn a_reconnect_replaces_the_old_channel_and_fails_its_work() {
    let (links, computer, old, _old_outgoing) = connected();
    let signal = old.closed_signal();
    let waiting = tokio::spawn({
        let old = Arc::clone(&old);
        async move {
            old.read(
                4,
                Id::new(),
                "/etc/hostname",
                None,
                false,
                &Default::default(),
            )
            .await
        }
    });
    tokio::task::yield_now().await;

    let (frames, _new_outgoing) = mpsc::channel(FRAME_QUEUE);
    let new = links.connect(
        computer,
        frames,
        super::AccessCapabilities {
            grants: false,
            full_access: false,
            supports_cwd: false,
            path_style: Default::default(),
            sandboxed: true,
        },
    );

    assert!(old.is_closed());
    assert!(*signal.borrow(), "the old handler is told to stop reading");
    assert!(matches!(
        waiting.await.unwrap(),
        Answer::Gone(message) if message == OFFLINE
    ));
    assert!(
        !links.disconnect(&old),
        "the old channel no longer speaks for the Computer"
    );
    assert!(links.online(computer));
    assert!(matches!(
        links.link(computer),
        Some(link) if Arc::ptr_eq(&link, &new)
    ));
    assert_eq!(
        links.access_capabilities(computer),
        Some(super::AccessCapabilities {
            grants: false,
            full_access: false,
            supports_cwd: false,
            path_style: Default::default(),
            sandboxed: true,
        }),
        "the reconnect replaced what the Computer declared"
    );
}

#[test]
fn a_disconnected_computer_keeps_the_access_it_declared() {
    let (links, computer, link, _outgoing) = connected();
    assert!(links.disconnect(&link));
    assert!(!links.online(computer));
    assert_eq!(
        links.access_capabilities(computer),
        Some(super::AccessCapabilities::SUPPORTED),
        "an offline Computer still answers for its runtime"
    );
}

#[tokio::test]
async fn a_control_notice_a_full_queue_cannot_take_closes_the_channel() {
    let (_links, _computer, link, _outgoing) = connected();
    // Nobody reads the queue, so it fills at its capacity.
    for _ in 0..FRAME_QUEUE {
        assert!(link.notify(HostFrame::Ping), "the queue has room");
    }
    assert!(
        !link.notify_control(HostFrame::Ping),
        "a notice the queue cannot take is not reported as sent"
    );
    assert!(
        link.is_closed(),
        "the channel closes so the reconnect restates the control state"
    );
}

/// A Run's end tells the Computer to stop its sessions by (bot, run). If
/// the bounded queue cannot take that notice, the channel must close: the
/// Computer ends every session on disconnect, so the Run cannot outlive
/// its Computer's belief about it.
#[tokio::test]
async fn a_run_end_notice_a_full_queue_cannot_take_closes_the_channel() {
    let (_links, _computer, link, _outgoing) = connected();
    for _ in 0..FRAME_QUEUE {
        assert!(link.notify(HostFrame::Ping), "the queue has room");
    }
    assert!(
        !link.notify_reliably(HostFrame::ProcessStopRun {
            bot: Id::new().to_string(),
            run: Id::new().to_string(),
        }),
        "a lost end notice is not reported as sent"
    );
    assert!(
        link.is_closed(),
        "the channel closes so the Computer ends the sessions it started"
    );
}

/// A Cancel is not dropped when the queue is full: the caller of that
/// request has stopped waiting, so the channel closes and the Computer
/// ends the request with everything else it runs for this channel.
#[tokio::test]
async fn a_cancel_a_full_queue_cannot_take_closes_the_channel() {
    let (_links, _computer, link, _outgoing) = connected();
    let waiting = tokio::spawn({
        let link = Arc::clone(&link);
        async move {
            link.read(
                4,
                Id::new(),
                "/etc/hostname",
                None,
                false,
                &Default::default(),
            )
            .await
        }
    });
    tokio::task::yield_now().await;
    // The request's frame holds one place and nobody drains the queue, so
    // it is full once the pings fill the rest.
    for _ in 0..FRAME_QUEUE - 1 {
        assert!(link.notify(HostFrame::Ping), "the queue has room");
    }
    link.cancel(4);
    assert!(
        link.is_closed(),
        "a Cancel the queue cannot take is not reported as sent"
    );
    assert!(matches!(waiting.await.unwrap(), Answer::Gone(_)));
}

#[tokio::test]
async fn a_full_send_queue_fails_requests_and_closes_the_link() {
    let (_links, _computer, link, mut outgoing) = connected();
    let bot = Id::new();

    // Nobody reads the queue in this test, so the writer's channel fills at
    // its capacity and the request past it cannot enter before its
    // deadline. Closing the link then fails every request still waiting.
    let requests: Vec<_> = (1..=FRAME_QUEUE as u64 + 1)
        .map(|id| {
            let link = Arc::clone(&link);
            async move {
                link.act(
                    id,
                    bot,
                    Action::Shell {
                        command: format!("sleep {id}"),
                    },
                    None,
                    &neha_computer::channel::AccessFrame::default(),
                    &[],
                )
                .await
            }
        })
        .collect();
    let answers = futures_util::future::join_all(requests).await;

    assert!(
        link.is_closed(),
        "a frame past the deadline closes the link"
    );
    assert!(
        answers
            .iter()
            .all(|answer| matches!(answer, Answer::Gone(_))),
        "every request that was waiting fails when the link closes"
    );
    let mut queued = 0;
    while outgoing.try_recv().is_ok() {
        queued += 1;
    }
    assert_eq!(
        queued, FRAME_QUEUE,
        "the send queue never grows past its capacity"
    );
}

/// A request's last check runs again once its frame has room in the
/// queue, with nothing awaiting between that check and the queue. A
/// refusal after the wait enters nothing.
#[tokio::test]
async fn an_authorized_request_checks_again_once_it_has_queue_room() {
    let (_links, _computer, link, mut outgoing) = connected();
    // Nobody drains the queue, so it is full before the request.
    for _ in 0..FRAME_QUEUE {
        assert!(link.notify(HostFrame::Ping), "the queue has room");
    }
    let allowed = Arc::new(AtomicBool::new(true));
    let request = tokio::spawn({
        let link = Arc::clone(&link);
        let allowed = Arc::clone(&allowed);
        async move {
            link.request_authorized(
                5,
                HostFrame::ProcessList {
                    id: 5,
                    bot: Id::new().to_string(),
                    run: Id::new().to_string(),
                    owner_key: None,
                    include_all_background: false,
                },
                move || (!allowed.load(Ordering::SeqCst)).then(|| "revoked".to_owned()),
            )
            .await
        }
    });
    tokio::task::yield_now().await;
    assert_eq!(
        link.pending_actions(),
        1,
        "the request waits for room in the queue"
    );
    // The authorization is withdrawn while the frame has no room.
    allowed.store(false, Ordering::SeqCst);
    // One place opens: the waiting request takes it and has its last word.
    assert!(matches!(outgoing.recv().await, Some(HostFrame::Ping)));
    // Nothing answers a frame that should not have left: a timeout keeps
    // a leaked frame from hanging the test.
    let answer = tokio::time::timeout(std::time::Duration::from_secs(5), request)
        .await
        .expect("the request is refused once it has room")
        .unwrap();
    assert!(
        matches!(
            answer,
            RequestAttempt::Answered(Answer::Failed(ref message)) if message == "revoked"
        ),
        "the frame did not leave: {answer:?}"
    );
    // The refused frame never entered the queue: only the pings remain.
    let mut queued = 0;
    while let Ok(frame) = outgoing.try_recv() {
        assert_eq!(frame, HostFrame::Ping, "a refused frame is not queued");
        queued += 1;
    }
    assert_eq!(queued, FRAME_QUEUE - 1, "the frame took no place");
    assert_eq!(
        link.pending_actions(),
        0,
        "the refused request is forgotten"
    );
    assert!(!link.is_closed(), "a refusal is not a broken channel");
}

#[tokio::test]
async fn a_request_refused_before_its_frame_left_reports_it_never_sent() {
    let (_links, _computer, link, mut outgoing) = connected();
    link.close();
    let attempt = link
        .request_authorized(6, HostFrame::Ping, || Some("revoked".to_owned()))
        .await;
    assert!(
        matches!(attempt, RequestAttempt::NotSentClosed),
        "a closed channel refuses before anything is queued: {attempt:?}"
    );
    assert!(outgoing.try_recv().is_err(), "nothing entered the queue");
    assert_eq!(link.pending_actions(), 0);
}

#[tokio::test]
async fn a_request_closed_while_it_waited_for_room_reports_it_never_sent() {
    let (_links, _computer, link, mut outgoing) = connected();
    // Nobody drains the queue, so it is full before the request.
    for _ in 0..FRAME_QUEUE {
        assert!(link.notify(HostFrame::Ping), "the queue has room");
    }
    let request = tokio::spawn({
        let link = Arc::clone(&link);
        async move { link.request_authorized(7, HostFrame::Ping, || None).await }
    });
    tokio::task::yield_now().await;
    assert_eq!(link.pending_actions(), 1, "the request waits for room");
    // The channel closes while the frame still has no room.
    link.close();
    // One place opens, and the frame that never left does not take it.
    assert!(matches!(outgoing.recv().await, Some(HostFrame::Ping)));
    let attempt = tokio::time::timeout(std::time::Duration::from_secs(5), request)
        .await
        .expect("a closed channel ends the wait")
        .unwrap();
    assert!(
        matches!(attempt, RequestAttempt::NotSentClosed),
        "the waiting frame never entered the queue: {attempt:?}"
    );
    let mut queued = 0;
    while outgoing.try_recv().is_ok() {
        queued += 1;
    }
    assert_eq!(queued, FRAME_QUEUE - 1, "the closed channel took no frame");
    assert_eq!(link.pending_actions(), 0, "the request is forgotten");
}

#[tokio::test]
async fn a_request_whose_writer_went_away_reports_it_never_sent() {
    let (_links, _computer, link, outgoing) = connected();
    // Nobody drains the queue, so it is full before the request.
    for _ in 0..FRAME_QUEUE {
        assert!(link.notify(HostFrame::Ping), "the queue has room");
    }
    let request = tokio::spawn({
        let link = Arc::clone(&link);
        async move { link.request_authorized(8, HostFrame::Ping, || None).await }
    });
    tokio::task::yield_now().await;
    assert_eq!(link.pending_actions(), 1, "the request waits for room");
    // The socket writer ends and drops its receiving half, which is how a
    // real disconnect wakes a reservation that never got room.
    drop(outgoing);
    let attempt = tokio::time::timeout(std::time::Duration::from_secs(5), request)
        .await
        .expect("a writer that went away ends the wait")
        .unwrap();
    assert!(
        matches!(attempt, RequestAttempt::NotSentClosed),
        "the frame never entered a queue: {attempt:?}"
    );
    assert!(
        link.is_closed(),
        "a channel whose writer went away is closed, so no rebind reuses it"
    );
    assert_eq!(link.pending_actions(), 0, "the request is forgotten");
}

#[tokio::test]
async fn disconnect_preserves_metadata_while_forget_and_clear_metadata_reclaim_read_isolation() {
    let links = ComputerLinks::default();
    let computer = Id::new();
    let report = neha_computer::channel::ReadIsolationReport {
        workspace: Some("/workspace".to_owned()),
        ..Default::default()
    };

    let (frames, _rx) = mpsc::channel(4);
    let link = links.connect_with_origin(
        computer,
        frames,
        AccessCapabilities::SUPPORTED,
        Some("https://space.example".to_owned()),
        Some(report.clone()),
        ScreenDeclaration::default(),
    );
    assert_eq!(
        links.origin(computer).as_deref(),
        Some("https://space.example")
    );
    assert_eq!(links.read_isolation(computer), Some(report.clone()));
    assert!(links.access_capabilities(computer).is_some());

    // Transient disconnect must keep access, origin, and read_isolation for offline Computers.
    assert!(links.disconnect(&link));
    assert_eq!(
        links.origin(computer).as_deref(),
        Some("https://space.example")
    );
    assert_eq!(links.read_isolation(computer), Some(report.clone()));
    assert!(links.access_capabilities(computer).is_some());

    // Revoking via forget clears all three metadata maps.
    assert!(links.forget(computer).await);
    assert!(links.origin(computer).is_none());
    assert!(links.read_isolation(computer).is_none());
    assert!(links.access_capabilities(computer).is_none());

    // Explicit clear_metadata (used by computer_delete) clears all three too.
    let (frames, _rx) = mpsc::channel(4);
    let _link = links.connect_with_origin(
        computer,
        frames,
        AccessCapabilities::SUPPORTED,
        Some("https://space.example".to_owned()),
        Some(report),
        ScreenDeclaration::default(),
    );
    links.clear_metadata(computer);
    assert!(links.origin(computer).is_none());
    assert!(links.read_isolation(computer).is_none());
    assert!(links.access_capabilities(computer).is_none());
}

#[test]
fn app_handle_cache_resolves_live_targets_per_bot() {
    use serde_json::json;

    let links = ComputerLinks::new();
    let computer = Id::new();
    let bot = Id::new();
    let other_bot = Id::new();
    let (frames, _outgoing) = mpsc::channel(FRAME_QUEUE);
    let _link = links.connect(computer, frames, AccessCapabilities::SUPPORTED);

    links.record_app_windows(
        computer,
        bot,
        &json!([
            {
                "app": "app-1",
                "window_id": "w1",
                "title": "Inbox",
                "app_name": "Notes",
                "bundle_id": "com.apple.Notes"
            },
            {
                "app": "app-2",
                "id": "w2",
                "title": "Terminal",
                "name": "Terminal"
            }
        ])
        .to_string(),
    );
    links.record_app_observe(
        computer,
        bot,
        "app: app-1 (Notes)  window: w1  snapshot: obs-1\n- @obs-1:e4 AXButton \"Save\"",
    );

    let target = links
        .resolve_app_target(computer, bot, &json!({"app": "app-1"}))
        .expect("a known application resolves");
    assert_eq!(target.app_name, "Notes");
    assert_eq!(target.canonical_app_id, "com.apple.notes");
    assert_eq!(target.window_title, None);
    assert!(!target.has_activate);

    let target = links
        .resolve_app_target(computer, bot, &json!({"window": "w1"}))
        .expect("a known window resolves");
    assert_eq!(target.app_name, "Notes");
    assert_eq!(target.window_title.as_deref(), Some("Inbox"));

    let target = links
        .resolve_app_target(
            computer,
            bot,
            &json!({
                "actions": [
                    {"kind": "click", "target": "@obs-1:e4"},
                    {"kind": "activate"}
                ]
            }),
        )
        .expect("an observation target resolves");
    assert_eq!(target.app_name, "Notes");
    assert_eq!(target.window_title.as_deref(), Some("Inbox"));
    assert!(target.has_activate);

    // A name-only identity derives its canonical id from the display name.
    let target = links
        .resolve_app_target(computer, bot, &json!({"app": "app-2"}))
        .expect("a name-only application resolves");
    assert_eq!(target.app_name, "Terminal");
    assert_eq!(target.canonical_app_id, "name:terminal");

    // Another Bot cannot resolve this Bot's handles, and an unknown handle
    // answers `None` instead of leaking the handle itself.
    assert!(
        links
            .resolve_app_target(computer, other_bot, &json!({"app": "app-1"}))
            .is_none()
    );
    assert!(
        links
            .resolve_app_target(computer, bot, &json!({"app": "app-9"}))
            .is_none()
    );
    assert!(
        links
            .resolve_app_target(computer, bot, &json!({"actions": [{"kind": "click"}]}))
            .is_none()
    );

    let target = links
        .resolve_app_target(computer, bot, &json!({"app": "app-1", "window": "w1"}))
        .unwrap();
    let rendered = format!("{target:?}");
    for leaked in ["app-1", "w1", "obs-1"] {
        assert!(
            !rendered.contains(leaked),
            "{leaked} leaked into {rendered}"
        );
    }
}

#[test]
fn normalized_app_commands_resolve_their_real_target_and_activation() {
    use neha::computer::{AppAction, ScreenCommand, SecretText};
    use serde_json::json;

    let links = ComputerLinks::new();
    let computer = Id::new();
    let bot = Id::new();
    let (frames, _outgoing) = mpsc::channel(FRAME_QUEUE);
    let link = links.connect(computer, frames, AccessCapabilities::SUPPORTED);
    links.record_app_windows(
        computer,
        bot,
        &json!([{
            "app": "app-1",
            "window_id": "w1",
            "title": "Inbox",
            "app_name": "Notes",
            "bundle_id": "com.apple.Notes",
        }])
        .to_string(),
    );
    links.record_app_observe(
        computer,
        bot,
        "app: app-1 (Notes)  window: w1  snapshot: obs-1\n- @obs-1:e4 AXButton \"Save\"",
    );

    let observe = link
        .resolve_command_target(
            bot,
            &ScreenCommand::AppObserve {
                app: Some("app-1".to_owned()),
                window: None,
                query: None,
                show_diff: false,
                include_menus: false,
                screenshot: false,
                preview: false,
                max_elements: None,
                authorized_app_id: None,
            },
        )
        .expect("an observe command resolves its application");
    assert_eq!(observe.canonical_app_id, "com.apple.notes");
    assert!(!observe.has_activate);

    let activate = link
        .resolve_command_target(
            bot,
            &ScreenCommand::AppAct {
                app: Some("app-1".to_owned()),
                window: None,
                action: AppAction::Activate,
                authorized_app_id: None,
                allow_foreground: false,
                preview: false,
            },
        )
        .expect("an activation command resolves its observation target");
    assert_eq!(activate.canonical_app_id, "com.apple.notes");
    assert!(activate.has_activate);

    let secret = link
        .resolve_command_target(
            bot,
            &ScreenCommand::AppTypeSecret {
                target: "@obs-1:e4".to_owned(),
                text: SecretText::from("secret"),
                authorized_app_id: None,
            },
        )
        .expect("a secret command resolves its observation target");
    assert_eq!(secret.canonical_app_id, "com.apple.notes");
    assert!(!secret.has_activate);
}

#[test]
fn app_windows_prefers_the_reported_canonical_identity_and_keeps_the_old_derivation() {
    use serde_json::json;

    let links = ComputerLinks::new();
    let computer = Id::new();
    let bot = Id::new();
    let (frames, _outgoing) = mpsc::channel(FRAME_QUEUE);
    let _link = links.connect(computer, frames, AccessCapabilities::SUPPORTED);

    links.record_app_windows(
        computer,
        bot,
        &json!([
            {
                "app": "app-1",
                "window_id": "w1",
                "title": "Vault",
                "app_name": "1Password",
                "bundle_id": "com.1password.1password",
                "canonical_app_id": "1password"
            },
            {
                "app": "app-2",
                "window_id": "w2",
                "title": "Notes",
                "app_name": "Notes",
                "bundle_id": "com.apple.Notes"
            }
        ])
        .to_string(),
    );
    let target = links
        .resolve_app_target(computer, bot, &json!({"app": "app-1"}))
        .expect("the explicit canonical identity resolves");
    assert_eq!(target.app_name, "1Password");
    assert_eq!(target.canonical_app_id, "1password");
    let target = links
        .resolve_app_target(computer, bot, &json!({"app": "app-2"}))
        .expect("an older daemon's record still resolves");
    assert_eq!(target.canonical_app_id, "com.apple.notes");

    // A blank explicit field falls back to the old derivation too.
    links.record_app_windows(
        computer,
        bot,
        &json!([{
            "app": "app-3",
            "window_id": "w3",
            "title": "Terminal",
            "app_name": "Terminal",
            "canonical_app_id": "   "
        }])
        .to_string(),
    );
    let target = links
        .resolve_app_target(computer, bot, &json!({"app": "app-3"}))
        .unwrap();
    assert_eq!(target.canonical_app_id, "name:terminal");
}

#[test]
fn app_auth_capability_requires_channel_32_or_explicit_advertisement() {
    let links = ComputerLinks::new();
    let old = Id::new();
    let (_link, _outgoing) = connect_full(&links, old, 31, HelloMetadata::default());
    assert!(!links.has_app_auth_capability(old));
    let current = Id::new();
    let (_link, _outgoing) = connect_full(&links, current, 32, HelloMetadata::default());
    assert!(links.has_app_auth_capability(current));
    assert!(
        !links.has_app_auth_capability(Id::new()),
        "an offline Computer has no capability"
    );
}

#[test]
fn app_observe_headers_parse_legacy_forms_and_keep_known_titles() {
    use serde_json::json;

    let links = ComputerLinks::new();
    let computer = Id::new();
    let bot = Id::new();
    let (frames, _outgoing) = mpsc::channel(FRAME_QUEUE);
    let _link = links.connect(computer, frames, AccessCapabilities::SUPPORTED);

    links.record_app_windows(
        computer,
        bot,
        &json!([{
            "app": "app-1",
            "window_id": "w1",
            "title": "Inbox",
            "app_name": "Notes",
            "bundleId": "com.apple.Notes"
        }])
        .to_string(),
    );
    // An older daemon omits the parenthesized name; the known window title
    // and bundle id survive.
    links.record_app_observe(computer, bot, "app: app-1  window: w1  snapshot: obs-1\n");
    let target = links
        .resolve_app_target(
            computer,
            bot,
            &json!({"actions": [{"target": "@obs-1:e1"}]}),
        )
        .expect("the observation resolves through its application ref");
    assert_eq!(target.app_name, "Notes");
    assert_eq!(target.canonical_app_id, "com.apple.notes");
    assert_eq!(target.window_title.as_deref(), Some("Inbox"));

    // A name in parentheses fills an application the window list missed,
    // and an application-wide observation carries no window title.
    links.record_app_observe(
        computer,
        bot,
        "app: app-3 (Safari)  window: application-wide  snapshot: obs-2\n",
    );
    let target = links
        .resolve_app_target(computer, bot, &json!({"app": "app-3"}))
        .unwrap();
    assert_eq!(target.app_name, "Safari");
    assert_eq!(target.canonical_app_id, "name:safari");
    assert_eq!(target.window_title, None);
    let target = links
        .resolve_app_target(
            computer,
            bot,
            &json!({"actions": [{"target": "@obs-2:e7"}]}),
        )
        .unwrap();
    assert_eq!(target.app_name, "Safari");
    assert_eq!(target.window_title, None);

    // The legacy driver writes `app: legacy`; an unknown window stays
    // unresolved rather than inventing a display name from a handle.
    links.record_app_observe(computer, bot, "app: legacy  window: w2  snapshot: obs-3\n");
    assert!(
        links
            .resolve_app_target(
                computer,
                bot,
                &json!({"actions": [{"target": "@obs-3:e1"}]})
            )
            .is_none(),
        "an unknown legacy application never invents a display name"
    );
    // A window the window list reported still names the legacy app.
    links.record_app_windows(
        computer,
        bot,
        &json!([{
            "app": "Notepad",
            "window_id": "w9",
            "title": "Notes",
            "app_name": "Notepad"
        }])
        .to_string(),
    );
    links.record_app_observe(computer, bot, "app: legacy  window: w9  snapshot: obs-4\n");
    let target = links
        .resolve_app_target(
            computer,
            bot,
            &json!({"actions": [{"target": "@obs-4:e1"}]}),
        )
        .expect("the known window names the legacy application");
    assert_eq!(target.app_name, "Notepad");
    assert_eq!(target.window_title.as_deref(), Some("Notes"));
    let target = links
        .resolve_app_target(computer, bot, &json!({"window": "w9"}))
        .unwrap();
    assert_eq!(target.app_name, "Notepad");
    assert_eq!(target.window_title.as_deref(), Some("Notes"));
}

#[test]
fn app_target_resolution_requires_one_consistent_application() {
    use serde_json::json;

    let links = ComputerLinks::new();
    let computer = Id::new();
    let bot = Id::new();
    let (frames, _outgoing) = mpsc::channel(FRAME_QUEUE);
    let _link = links.connect(computer, frames, AccessCapabilities::SUPPORTED);

    links.record_app_windows(
        computer,
        bot,
        &json!([
            {"app": "app-1", "window_id": "w1", "title": "Inbox", "app_name": "Notes"},
            {"app": "app-1", "window_id": "w2", "title": "Drafts", "app_name": "Notes"},
            {"app": "app-1", "window_id": "w4", "title": "Inbox", "app_name": "Notes"},
            {"app": "app-1", "window_id": "w5", "title": "", "app_name": "Notes"},
            {"app": "app-2", "window_id": "w3", "title": "Shell", "app_name": "Terminal"}
        ])
        .to_string(),
    );
    links.record_app_observe(
        computer,
        bot,
        "app: app-1 (Notes)  window: w1  snapshot: obs-1\n",
    );
    links.record_app_observe(
        computer,
        bot,
        "app: app-1 (Notes)  window: w2  snapshot: obs-2\n",
    );
    links.record_app_observe(
        computer,
        bot,
        "app: app-2 (Terminal)  window: w3  snapshot: obs-3\n",
    );
    links.record_app_observe(
        computer,
        bot,
        "app: app-1 (Notes)  window: w4  snapshot: obs-4\n",
    );
    links.record_app_observe(
        computer,
        bot,
        "app: app-1 (Notes)  window: w5  snapshot: obs-5\n",
    );
    links.record_app_observe(
        computer,
        bot,
        "app: app-1 (Notes)  window: application-wide  snapshot: obs-6\n",
    );
    let resolve =
        |arguments: serde_json::Value| links.resolve_app_target(computer, bot, &arguments);

    // Direct app/window references resolve when they agree.
    let target = resolve(json!({"app": "app-1", "window": "w1"})).unwrap();
    assert_eq!(target.app_name, "Notes");
    assert_eq!(target.window_title.as_deref(), Some("Inbox"));

    // Same application, several windows with different titles: the
    // application is safe to name, the title is not.
    let target = resolve(json!({
        "actions": [
            {"kind": "click", "target": "@obs-1:e1"},
            {"kind": "click", "target": "@obs-2:e1"}
        ]
    }))
    .expect("one application resolves");
    assert_eq!(target.app_name, "Notes");
    assert_eq!(target.window_title, None);

    // A known title beside an unknown one is inconsistent too.
    let target = resolve(json!({
        "actions": [
            {"kind": "click", "target": "@obs-1:e1"},
            {"kind": "click", "target": "@obs-5:e1"}
        ]
    }))
    .unwrap();
    assert_eq!(target.app_name, "Notes");
    assert_eq!(target.window_title, None);

    // Same application, same window repeated: the title stays.
    let target = resolve(json!({
        "actions": [
            {"kind": "click", "target": "@obs-1:e1"},
            {"kind": "type", "target": "@obs-1:e2", "text": "secret"}
        ]
    }))
    .unwrap();
    assert_eq!(target.app_name, "Notes");
    assert_eq!(target.window_title.as_deref(), Some("Inbox"));

    // Same application, different windows that share a title: the title
    // is consistent and stays.
    let target = resolve(json!({
        "actions": [
            {"kind": "click", "target": "@obs-1:e1"},
            {"kind": "click", "target": "@obs-4:e1"}
        ]
    }))
    .unwrap();
    assert_eq!(target.app_name, "Notes");
    assert_eq!(target.window_title.as_deref(), Some("Inbox"));

    // An application-wide observation names no window.
    let target = resolve(json!({
        "actions": [{"kind": "click", "target": "@obs-6:e1"}]
    }))
    .unwrap();
    assert_eq!(target.app_name, "Notes");
    assert_eq!(target.window_title, None);

    // A batch that spans two applications names none of them.
    assert!(
        resolve(json!({
            "actions": [
                {"kind": "click", "target": "@obs-1:e1"},
                {"kind": "click", "target": "@obs-3:e1"}
            ]
        }))
        .is_none()
    );
    assert!(
        resolve(json!({
            "app": "app-1",
            "actions": [{"kind": "click", "target": "@obs-3:e1"}]
        }))
        .is_none()
    );
    // A window from another application conflicts with the app argument.
    assert!(resolve(json!({"app": "app-1", "window": "w3"})).is_none());

    // Any unresolved reference makes the whole call unresolved.
    assert!(
        resolve(json!({
            "actions": [
                {"kind": "click", "target": "@obs-1:e1"},
                {"kind": "click", "target": "@obs-9:e1"}
            ]
        }))
        .is_none()
    );
    assert!(resolve(json!({"app": "app-1", "window": "w9"})).is_none());
    assert!(
        resolve(json!({
            "app": "app-1",
            "actions": [
                {"kind": "click", "target": "@obs-1:e1"},
                {"kind": "click", "target": "@snap-1:e1"}
            ]
        }))
        .is_none()
    );

    // `has_activate` is kept when the resolved batch also activates.
    let target = resolve(json!({
        "actions": [
            {"kind": "click", "target": "@obs-1:e1"},
            {"kind": "activate"}
        ]
    }))
    .unwrap();
    assert!(target.has_activate);
    assert_eq!(target.app_name, "Notes");
    assert_eq!(target.window_title.as_deref(), Some("Inbox"));
}

#[test]
fn app_handle_cache_is_bounded_and_clears_with_the_link() {
    use serde_json::json;

    let links = ComputerLinks::new();
    let computer = Id::new();
    let bot = Id::new();
    let (frames, _outgoing) = mpsc::channel(FRAME_QUEUE);
    let link = links.connect(computer, frames, AccessCapabilities::SUPPORTED);

    let windows: Vec<serde_json::Value> = (0..130)
        .map(|index| {
            json!({
                "app": format!("app-{index}"),
                "window_id": format!("w{index}"),
                "title": format!("Window {index}"),
                "app_name": format!("App {index}")
            })
        })
        .collect();
    links.record_app_windows(
        computer,
        bot,
        &serde_json::Value::Array(windows).to_string(),
    );
    // The newest 128 applications and windows stay; the oldest two fall off.
    for app in ["app-0", "app-1"] {
        assert!(
            links
                .resolve_app_target(computer, bot, &json!({"app": app}))
                .is_none(),
            "{app} should be evicted"
        );
    }
    for window in ["w0", "w1"] {
        assert!(
            links
                .resolve_app_target(computer, bot, &json!({"window": window}))
                .is_none(),
            "{window} should be evicted"
        );
    }
    let newest = links
        .resolve_app_target(computer, bot, &json!({"app": "app-129"}))
        .unwrap();
    assert_eq!(newest.app_name, "App 129");
    assert!(
        links
            .resolve_app_target(computer, bot, &json!({"window": "w2"}))
            .is_some()
    );

    // Observations keep only the newest 32.
    for index in 0..33 {
        links.record_app_observe(
            computer,
            bot,
            &format!("app: app-2 (App 2)  window: w2  snapshot: obs-{index}\n"),
        );
    }
    assert!(
        links
            .resolve_app_target(
                computer,
                bot,
                &json!({"actions": [{"target": "@obs-0:e1"}]})
            )
            .is_none(),
        "the oldest observation is evicted"
    );
    let newest = links
        .resolve_app_target(
            computer,
            bot,
            &json!({"actions": [{"target": "@obs-32:e1"}]}),
        )
        .unwrap();
    assert_eq!(newest.app_name, "App 2");

    // A closed connection's handles never resolve again.
    link.close();
    assert!(
        links
            .resolve_app_target(computer, bot, &json!({"app": "app-129"}))
            .is_none()
    );
    assert!(
        links
            .resolve_app_target(computer, bot, &json!({"window": "w2"}))
            .is_none()
    );
}

#[test]
fn app_control_reason_order_is_offline_unsupported_permission_then_ready() {
    use neha_computer::channel::PlatformPermission;

    let links = ComputerLinks::new();
    let computer = Id::new();
    assert_eq!(links.app_control_unavailable_reason(computer), "offline");
    assert!(!links.app_control(computer, "local"));
    assert!(!links.has_app_driver(computer, "local"));
    assert_eq!(links.permission_granted(computer, "accessibility"), None);

    // A driver is required before permission can be the blocker.
    let (frames, _outgoing) = mpsc::channel(FRAME_QUEUE);
    let _link = links.connect_with_version(
        computer,
        frames,
        AccessCapabilities::SUPPORTED,
        None,
        None,
        ScreenDeclaration {
            apps: false,
            has_app_driver: false,
            permissions: vec![PlatformPermission {
                kind: "accessibility".to_owned(),
                state: "granted".to_owned(),
            }],
            ..ScreenDeclaration::default()
        },
        24,
        None,
    );
    assert!(!links.has_app_driver(computer, "local"));
    assert!(!links.has_app_driver(computer, "hosted"));
    assert_eq!(
        links.permission_granted(computer, "accessibility"),
        Some(true)
    );
    assert_eq!(
        links.app_control_unavailable_reason(computer),
        "unsupported"
    );
    assert!(!links.app_control(computer, "local"));

    // A driver without the operating-system grant asks for permission.
    let (frames, _outgoing) = mpsc::channel(FRAME_QUEUE);
    let link = links.connect_with_version(
        computer,
        frames,
        AccessCapabilities::SUPPORTED,
        None,
        None,
        ScreenDeclaration {
            apps: false,
            has_app_driver: true,
            permissions: vec![PlatformPermission {
                kind: "accessibility".to_owned(),
                state: "denied".to_owned(),
            }],
            ..ScreenDeclaration::default()
        },
        24,
        None,
    );
    assert!(links.has_app_driver(computer, "local"));
    assert_eq!(
        links.app_control_unavailable_reason(computer),
        "permission_required"
    );
    assert!(!links.app_control(computer, "local"));

    // The Linux `atspi` spelling is the same grant, applied without a
    // reconnect.
    assert!(link.update_permissions(vec![PlatformPermission {
        kind: "atspi".to_owned(),
        state: "granted".to_owned(),
    }]));
    assert_eq!(
        links.permission_granted(computer, "accessibility"),
        Some(true)
    );
    assert_eq!(links.app_control_unavailable_reason(computer), "disabled");
    assert!(links.app_control(computer, "local"));
}

#[test]
fn windows_without_accessibility_reports_desktop_locked() {
    use neha_computer::channel::{PlatformOs, PlatformPermission};

    let links = ComputerLinks::new();
    let computer = Id::new();

    // A Windows machine without a driver stays unsupported, never locked.
    let (frames, _outgoing) = mpsc::channel(FRAME_QUEUE);
    let _no_driver = links.connect_with_version(
        computer,
        frames,
        AccessCapabilities::SUPPORTED,
        None,
        None,
        ScreenDeclaration {
            has_app_driver: false,
            os: Some(PlatformOs::Windows),
            ..ScreenDeclaration::default()
        },
        24,
        None,
    );
    assert_eq!(
        links.app_control_unavailable_reason(computer),
        "unsupported"
    );

    // Windows declared by `os`: a driver with no accessibility grant is locked.
    let (frames, _outgoing) = mpsc::channel(FRAME_QUEUE);
    let link = links.connect_with_version(
        computer,
        frames,
        AccessCapabilities::SUPPORTED,
        None,
        None,
        ScreenDeclaration {
            has_app_driver: true,
            os: Some(PlatformOs::Windows),
            ..ScreenDeclaration::default()
        },
        24,
        None,
    );
    assert_eq!(
        links.app_control_unavailable_reason(computer),
        "desktop_locked"
    );
    assert!(!links.app_control(computer, "local"));

    // Unlocking restores readiness on the same connection.
    assert!(link.update_permissions(vec![PlatformPermission {
        kind: "accessibility".to_owned(),
        state: "granted".to_owned(),
    }]));
    assert_eq!(links.app_control_unavailable_reason(computer), "disabled");
    assert!(links.app_control(computer, "local"));

    // An older Windows daemon that omits `os` is recognized by path style.
    let legacy = Id::new();
    let (frames, _outgoing) = mpsc::channel(FRAME_QUEUE);
    let _legacy_windows = links.connect_with_version(
        legacy,
        frames,
        AccessCapabilities {
            path_style: neha::folder::PathStyle::Windows,
            ..AccessCapabilities::SUPPORTED
        },
        None,
        None,
        ScreenDeclaration {
            has_app_driver: true,
            permissions: vec![PlatformPermission {
                kind: "accessibility".to_owned(),
                state: "denied".to_owned(),
            }],
            ..ScreenDeclaration::default()
        },
        24,
        None,
    );
    assert_eq!(
        links.app_control_unavailable_reason(legacy),
        "desktop_locked"
    );

    // macOS and Linux still report a missing permission, not a lock.
    let macos = Id::new();
    let (frames, _outgoing) = mpsc::channel(FRAME_QUEUE);
    let _macos = links.connect_with_version(
        macos,
        frames,
        AccessCapabilities::SUPPORTED,
        None,
        None,
        ScreenDeclaration {
            has_app_driver: true,
            os: Some(PlatformOs::Macos),
            permissions: vec![PlatformPermission {
                kind: "accessibility".to_owned(),
                state: "denied".to_owned(),
            }],
            ..ScreenDeclaration::default()
        },
        24,
        None,
    );
    assert_eq!(
        links.app_control_unavailable_reason(macos),
        "permission_required"
    );

    let linux = Id::new();
    let (frames, _outgoing) = mpsc::channel(FRAME_QUEUE);
    let _linux = links.connect_with_version(
        linux,
        frames,
        AccessCapabilities::SUPPORTED,
        None,
        None,
        ScreenDeclaration {
            has_app_driver: true,
            os: Some(PlatformOs::Linux),
            permissions: vec![PlatformPermission {
                kind: "atspi".to_owned(),
                state: "denied".to_owned(),
            }],
            ..ScreenDeclaration::default()
        },
        24,
        None,
    );
    assert_eq!(
        links.app_control_unavailable_reason(linux),
        "permission_required"
    );
}

#[test]
fn offers_apps_follows_owner_local_and_driver_not_permission() {
    use neha_computer::channel::PlatformPermission;

    let links = ComputerLinks::new();
    let owner = Id::new();
    let computer = Id::new();
    let (frames, _outgoing) = mpsc::channel(FRAME_QUEUE);
    let _link = links.connect_with_version(
        computer,
        frames,
        AccessCapabilities::SUPPORTED,
        None,
        None,
        ScreenDeclaration {
            has_app_driver: true,
            permissions: vec![PlatformPermission {
                kind: "accessibility".to_owned(),
                state: "denied".to_owned(),
            }],
            ..ScreenDeclaration::default()
        },
        24,
        None,
    );
    let local = computer_view(computer, owner, "local");
    assert!(
        links.offers_apps(&local, owner),
        "a driven Local Computer offers the tools before permission lands"
    );
    assert!(!links.offers_apps(&local, Id::new()));
    assert!(!links.offers_apps(&computer_view(computer, owner, "hosted"), owner));
    assert!(!links.offers_apps(&computer_view(Id::new(), owner, "local"), owner));

    let (frames, _outgoing) = mpsc::channel(FRAME_QUEUE);
    let _link = links.connect_with_version(
        computer,
        frames,
        AccessCapabilities::SUPPORTED,
        None,
        None,
        ScreenDeclaration {
            has_app_driver: false,
            ..ScreenDeclaration::default()
        },
        24,
        None,
    );
    assert!(
        !links.offers_apps(&local, owner),
        "a machine with no driver never offers app tools"
    );
}

fn computer_view(id: Id, owner: Id, kind: &str) -> neha_record::state::ComputerView {
    neha_record::state::ComputerView {
        id,
        owner,
        kind: kind.to_owned(),
        online: true,
        working_dir: "/tmp/workspace".to_owned(),
        name: "Computer".to_owned(),
        sharing: neha::record::ComputerSharing::Shared,
        screen_geometry: None,
        space: true,
        paired: None,
        screen: false,
        supports_local_viewing: false,
        supports_local_control: false,
        screen_viewers: None,
        app_control: false,
        permissions: Vec::new(),
        mcp_servers: None,
        mcp_error: None,
        asleep: false,
        starting: false,
        queued: None,
        start_failed: None,
        restoring: None,
        awake_since: None,
        draining_reason: None,
        supports_grants: false,
        supports_full_access: false,
        supports_cwd: false,
        execution_policy: None,
        app_grants: Vec::new(),
        require_foreground_consent: None,
        update_policy: None,
        path_style: Default::default(),
        sandboxed: None,
        home_bots: Vec::new(),
        granted_bots: Vec::new(),
        ssh: None,
        ssh_status: None,
        update_status: None,
        update_target_version: None,
        update_target_build_id: None,
        update_capability: None,
        missing_capabilities: None,
        update_progress: None,
        max_background_processes: None,
        max_background_processes_pinned: None,
        desktop_auto_install: None,
        desktop_power: None,
    }
}

#[test]
fn a_granted_accessibility_permission_opens_app_control_without_reconnect() {
    use neha_computer::channel::PlatformPermission;

    let links = ComputerLinks::new();
    let computer = Id::new();
    let (frames, _outgoing) = mpsc::channel(FRAME_QUEUE);
    let link = links.connect_with_version(
        computer,
        frames,
        AccessCapabilities::SUPPORTED,
        None,
        None,
        ScreenDeclaration {
            apps: false,
            has_app_driver: true,
            permissions: vec![PlatformPermission {
                kind: "accessibility".to_owned(),
                state: "denied".to_owned(),
            }],
            ..ScreenDeclaration::default()
        },
        24,
        None,
    );
    assert!(!links.app_control(computer, "local"));
    assert!(link.update_permissions(vec![PlatformPermission {
        kind: "accessibility".to_owned(),
        state: "granted".to_owned(),
    }]));
    assert!(
        links.app_control(computer, "local"),
        "a later permission observation opens the declared app surface"
    );
    // Repeating the same granted observation is not a change.
    assert!(!link.update_permissions(vec![PlatformPermission {
        kind: "accessibility".to_owned(),
        state: "granted".to_owned(),
    }]));
}

#[test]
fn a_granted_accessibility_permission_does_not_open_app_control_without_a_driver() {
    use neha_computer::channel::PlatformPermission;

    let links = ComputerLinks::new();
    let computer = Id::new();
    let (frames, _outgoing) = mpsc::channel(FRAME_QUEUE);
    let link = links.connect_with_version(
        computer,
        frames,
        AccessCapabilities::SUPPORTED,
        None,
        None,
        ScreenDeclaration {
            apps: false,
            has_app_driver: false,
            permissions: vec![PlatformPermission {
                kind: "accessibility".to_owned(),
                state: "denied".to_owned(),
            }],
            ..ScreenDeclaration::default()
        },
        24,
        None,
    );
    assert!(link.update_permissions(vec![PlatformPermission {
        kind: "accessibility".to_owned(),
        state: "granted".to_owned(),
    }]));
    assert!(
        !links.app_control(computer, "local"),
        "a machine with neither dsh-cua nor agent-desktop keeps app control off"
    );
}

#[test]
fn a_greeting_mcp_error_is_recorded_and_cleared_by_the_next_greeting() {
    let (links, computer, link, _outgoing) = connected();
    assert_eq!(links.mcp_error(computer), None);
    link.set_mcp_error(Some("mcp.json must be private to its owner".to_owned()));
    assert_eq!(
        links.mcp_error(computer).as_deref(),
        Some("mcp.json must be private to its owner")
    );
    link.set_mcp_error(None);
    assert_eq!(links.mcp_error(computer), None);
}

#[test]
fn a_new_mcp_greeting_epoch_isolates_stale_list_answers_and_flight_guard() {
    use neha_computer::channel::{McpServerInfo, McpServerState, McpToolInfo};
    use serde_json::json;

    let (links, computer, link, _outgoing) = connected();
    let server = |name: &str| McpServerInfo {
        name: name.to_owned(),
        state: McpServerState::Idle,
        tool_count: None,
    };
    let tools = vec![McpToolInfo {
        name: "echo".to_owned(),
        description: "Echo.".to_owned(),
        input_schema: json!({"type": "object"}),
        read_only_hint: None,
        destructive_hint: false,
    }];
    link.set_mcp_servers(vec![server("s")]);
    let old_epoch = link.mcp.lock().unwrap().epoch;
    link.set_mcp_servers(vec![server("s")]);
    let new_epoch = link.mcp.lock().unwrap().epoch;
    assert!(new_epoch > old_epoch, "a greeting advances the MCP epoch");
    let stale_answer = Answer::McpTools {
        tools: tools.clone(),
        error: None,
    };
    link.note_mcp_tools("s", &stale_answer, old_epoch, None);
    assert!(
        link.mcp_cached_tools("s").is_none(),
        "a late answer from an older greeting cannot populate the cache"
    );
    link.mcp_note_tools("s", &tools);
    assert!(link.mcp_cached_tools("s").is_some());
    link.set_mcp_error(Some("bad mcp.json".to_owned()));
    assert!(link.mcp.lock().unwrap().lists.active.is_empty());
    assert!(link.mcp_cached_tools("s").is_none());
    link.note_mcp_tools("s", &stale_answer, new_epoch, None);
    assert!(
        link.mcp_cached_tools("s").is_none(),
        "an error greeting's epoch invalidates an older answer"
    );

    // A stale guard must not remove a newer epoch's flight.
    link.set_mcp_error(None);
    link.set_mcp_servers(vec![server("s")]);
    let (sender_old, receiver_old) = tokio::sync::watch::channel(None);
    link.mcp.lock().unwrap().lists.active.insert(
        "s".to_owned(),
        McpListFlightEntry {
            receiver: receiver_old,
            live: false,
            flight_id: 1,
        },
    );
    let before_greeting = link.mcp.lock().unwrap().epoch;
    link.set_mcp_servers(vec![server("s")]);
    let (_sender_new, receiver_new) = tokio::sync::watch::channel(None);
    {
        let mut mcp = link.mcp.lock().unwrap();
        let flights = &mut mcp.lists;
        flights.latest_id.insert("s".to_owned(), 2);
        flights.active.insert(
            "s".to_owned(),
            McpListFlightEntry {
                receiver: receiver_new,
                live: true,
                flight_id: 2,
            },
        );
    }
    drop(McpListFlightGuard {
        link: Arc::clone(&link),
        server: "s".to_owned(),
        epoch: before_greeting,
        flight_id: 1,
    });
    assert!(
        link.mcp.lock().unwrap().lists.active.contains_key("s"),
        "a stale flight guard cannot remove a newer greeting's flight"
    );
    drop(sender_old);
    // A superseded flight cannot overwrite a newer live flight's tools or state.
    let active_epoch = link.mcp.lock().unwrap().epoch;
    link.note_mcp_tools("s", &stale_answer, active_epoch, Some(1));
    assert!(
        link.mcp_cached_tools("s").is_none(),
        "a superseded flight cannot write cached tools"
    );
    // A timeout/failure on the active flight must clear cached tools and tool_count.
    link.mcp_note_tools("s", &tools);
    assert!(link.mcp_cached_tools("s").is_some());
    link.note_mcp_failed("s", active_epoch, Some(1));
    assert!(
        link.mcp_cached_tools("s").is_some(),
        "a superseded flight timeout cannot wipe a newer live flight's cache"
    );
    link.note_mcp_failed("s", active_epoch, Some(2));
    assert!(
        link.mcp_cached_tools("s").is_none(),
        "a failed/timed-out active probe clears cached tools"
    );
    assert_eq!(link.mcp_servers()[0].tool_count, None);
    assert_eq!(link.mcp_servers()[0].state, McpServerState::Failed);
    assert_eq!(computer, link.computer);
    assert_eq!(links.connected(), 1);
}

#[tokio::test]
async fn a_panicking_mcp_list_flight_removes_its_receiver() {
    use neha_computer::channel::{McpServerInfo, McpServerState};

    let (_links, _computer, link, _outgoing) = connected();
    link.set_mcp_servers(vec![McpServerInfo {
        name: "s".to_owned(),
        state: McpServerState::Idle,
        tool_count: None,
    }]);
    let (_sender, receiver) = tokio::sync::watch::channel(None);
    link.mcp.lock().unwrap().lists.active.insert(
        "s".to_owned(),
        McpListFlightEntry {
            receiver,
            live: false,
            flight_id: 7,
        },
    );
    let epoch = link.mcp.lock().unwrap().epoch;
    let task_link = Arc::clone(&link);
    let handle = tokio::spawn(async move {
        let _guard = McpListFlightGuard {
            link: Arc::clone(&task_link),
            server: "s".to_owned(),
            epoch,
            flight_id: 7,
        };
        panic!("simulated MCP list task panic");
    });
    assert!(
        handle
            .await
            .expect_err("the simulated task panics")
            .is_panic()
    );
    assert!(
        !link.mcp.lock().unwrap().lists.active.contains_key("s"),
        "the Drop guard removes a flight left by a panicking task"
    );
}

#[test]
fn a_greeting_mcp_error_is_bounded_to_one_kib_of_utf8() {
    let long = "é".repeat(700);
    let bounded = bounded_mcp_error(Some(long.clone())).expect("the error is kept");
    assert!(bounded.len() <= MAX_MCP_ERROR_BYTES);
    assert!(bounded.len() >= MAX_MCP_ERROR_BYTES - 1);
    assert!(long.starts_with(&bounded));
    assert_eq!(bounded_mcp_error(None), None);
}

#[test]
fn a_local_computers_managed_office_python_survives_a_transient_disconnect_until_removed() {
    let (links, computer, link, _outgoing) = connected();
    assert_eq!(
        links.local_office_python(computer),
        None,
        "a channel that never reported a path has none"
    );

    let path = "/home/ada/.neha/runtime/office/bin/python";
    link.set_office_python(Some(path.to_owned()));
    assert_eq!(
        links.local_office_python(computer),
        Some(path.to_owned()),
        "a live channel reports the verified managed Python"
    );

    // A later greeting without the field clears the old value.
    link.set_office_python(None);
    assert_eq!(links.local_office_python(computer), None);

    // Reconnecting with an old greeting replaces the link and clears it.
    link.set_office_python(Some(path.to_owned()));
    let (frames, _outgoing) = mpsc::channel(FRAME_QUEUE);
    let _replacement = links.connect(computer, frames, AccessCapabilities::SUPPORTED);
    assert_eq!(
        links.local_office_python(computer),
        None,
        "a replacement greeting without the field clears the old path"
    );

    // A handshake that declares the managed Python caches it; a transient
    // disconnect preserves the cached path for the next prompt.
    let (frames, _outgoing) = mpsc::channel(FRAME_QUEUE);
    let declared = links.connect_with_hello_and_office_python(
        computer,
        frames,
        AccessCapabilities::SUPPORTED,
        None,
        None,
        ScreenDeclaration::default(),
        CHANNEL_VERSION,
        None,
        HelloMetadata::default(),
        Some(path.to_owned()),
    );
    assert_eq!(links.local_office_python(computer), Some(path.to_owned()));
    assert!(links.disconnect(&declared));
    assert_eq!(
        links.local_office_python(computer),
        Some(path.to_owned()),
        "a transient disconnect preserves the last declared managed Python"
    );

    let (frames, _outgoing) = mpsc::channel(FRAME_QUEUE);
    let removed = links.connect(computer, frames, AccessCapabilities::SUPPORTED);
    removed.set_office_python(Some(path.to_owned()));
    links.clear_metadata(computer);
    assert_eq!(
        links.local_office_python(computer),
        None,
        "removing a Computer clears its managed Python"
    );
}

#[test]
fn local_handshake_capabilities_survive_a_transient_disconnect_until_metadata_clears() {
    let links = ComputerLinks::new();
    let computer = Id::new();
    let (frames, _outgoing) = mpsc::channel(FRAME_QUEUE);
    let metadata = HelloMetadata {
        capabilities: vec![neha::computer::FILE_EDIT_WINDOW_CAPABILITY.to_owned()],
        ..HelloMetadata::default()
    };
    let screen = ScreenDeclaration {
        available: Some(true),
        local_viewing: true,
        local_control: true,
        apps: true,
        has_app_driver: true,
        ..ScreenDeclaration::default()
    };
    let link = links.connect_with_hello_and_office_python(
        computer,
        frames,
        AccessCapabilities::SUPPORTED,
        None,
        None,
        screen,
        CHANNEL_VERSION,
        None,
        metadata,
        Some("/opt/office/bin/python".to_owned()),
    );
    assert!(links.supports_local_control(computer));
    assert!(links.has_app_driver(computer, "local"));
    assert_eq!(
        links.local_office_python(computer).as_deref(),
        Some("/opt/office/bin/python")
    );
    assert_eq!(links.supports_file_edit_window(computer), Some(true));

    assert!(links.disconnect(&link));
    assert!(links.supports_local_control(computer));
    assert!(links.has_app_driver(computer, "local"));
    assert_eq!(
        links.local_office_python(computer).as_deref(),
        Some("/opt/office/bin/python")
    );
    assert_eq!(links.supports_file_edit_window(computer), Some(true));

    links.clear_metadata(computer);
    assert!(!links.supports_local_control(computer));
    assert!(!links.has_app_driver(computer, "local"));
    assert_eq!(links.local_office_python(computer), None);
    assert_eq!(links.supports_file_edit_window(computer), None);

    let never_handshaked = Id::new();
    assert!(!links.supports_local_control(never_handshaked));
    assert!(!links.has_app_driver(never_handshaked, "local"));
    assert_eq!(links.local_office_python(never_handshaked), None);
    assert_eq!(links.supports_file_edit_window(never_handshaked), None);
}

#[test]
fn a_reported_managed_office_python_must_be_bounded_and_free_of_control_characters() {
    let (links, computer, link, _outgoing) = connected();
    let overlong = format!("/{}", "a".repeat(MAX_OFFICE_PYTHON_BYTES));
    for rejected in [
        String::new(),
        "   ".to_owned(),
        "/home/ada/.neha/runtime/office/bin/python\ninjected".to_owned(),
        "/home/ada/.neha/runtime/office/bin/python\0".to_owned(),
        "/home/ada/.neha/runtime/office/bin/python\t".to_owned(),
        "/home/ada/office/\u{7}/python".to_owned(),
        overlong,
    ] {
        link.set_office_python(Some(rejected.clone()));
        assert_eq!(
            links.local_office_python(computer),
            None,
            "a path outside the Host bounds is dropped: {rejected:?}"
        );
    }

    let max = format!("/{}", "a".repeat(MAX_OFFICE_PYTHON_BYTES - 1));
    assert_eq!(max.len(), MAX_OFFICE_PYTHON_BYTES);
    link.set_office_python(Some(max.clone()));
    assert_eq!(links.local_office_python(computer), Some(max));
}

fn wire_server(name: &str) -> ComputerMcpServerConfig {
    ComputerMcpServerConfig {
        name: name.to_owned(),
        command: "npx".to_owned(),
        args: vec!["-y".to_owned(), "server".to_owned()],
        env: std::collections::BTreeMap::from([("API_TOKEN".to_owned(), "owner-value".to_owned())]),
        cwd: Some("/home/ada/work".to_owned()),
        idle_timeout_secs: Some(600),
        startup_timeout_secs: Some(30),
        call_timeout_secs: Some(120),
    }
}

#[tokio::test]
async fn computer_mcp_config_requests_send_the_complete_table_and_resolve_answers() {
    let (_links, _computer, link, mut outgoing) = connected();
    let servers = vec![wire_server("local")];
    let mut get = Box::pin(link.mcp_config_get(21));
    let frame = tokio::select! {
        frame = outgoing.recv() => frame.expect("the get request is queued"),
        result = &mut get => panic!("the get ended before its request: {result:?}"),
    };
    assert_eq!(frame, HostFrame::McpConfigGet { id: 21 });
    link.deliver(
        21,
        Answer::McpConfig {
            servers: servers.clone(),
            error: None,
        },
    );
    match get.await {
        Answer::McpConfig {
            servers: got,
            error,
        } => {
            assert_eq!(got, servers);
            assert!(error.is_none());
        }
        other => panic!("expected the MCP configuration answer, got {other:?}"),
    }

    let mut set = Box::pin(link.mcp_config_set(22, servers.clone()));
    let frame = tokio::select! {
        frame = outgoing.recv() => frame.expect("the set request is queued"),
        result = &mut set => panic!("the set ended before its request: {result:?}"),
    };
    assert_eq!(
        frame,
        HostFrame::McpConfigSet {
            id: 22,
            servers: servers.clone(),
        }
    );
    link.deliver(
        22,
        Answer::McpConfig {
            servers: Vec::new(),
            error: Some("the Computer MCP server \"local\" needs a command".to_owned()),
        },
    );
    match set.await {
        Answer::McpConfig { servers, error } => {
            assert!(servers.is_empty());
            assert_eq!(
                error.as_deref(),
                Some("the Computer MCP server \"local\" needs a command")
            );
        }
        other => panic!("expected the MCP configuration answer, got {other:?}"),
    }
}

#[test]
fn computer_mcp_config_answers_and_inventory_pushes_map_as_expected() {
    let servers = vec![wire_server("local")];
    let (id, resolved) = answer(DeviceFrame::McpConfig {
        id: 31,
        servers: servers.clone(),
        error: None,
    })
    .expect("the configuration answer names its request");
    assert_eq!(id, 31);
    assert!(matches!(
        resolved,
        Answer::McpConfig { servers: got, error: None } if got == servers
    ));
    let (id, resolved) = answer(DeviceFrame::McpConfig {
        id: 32,
        servers: Vec::new(),
        error: Some("bad configuration".to_owned()),
    })
    .expect("the refusal names its request");
    assert_eq!(id, 32);
    assert!(matches!(
        resolved,
        Answer::McpConfig { servers, error: Some(reason) }
            if servers.is_empty() && reason == "bad configuration"
    ));
    assert!(
        answer(DeviceFrame::McpInventoryUpdated {
            servers: vec![neha_computer::channel::McpServerInfo {
                name: "local".to_owned(),
                state: neha_computer::channel::McpServerState::Running,
                tool_count: Some(2),
            }],
            error: None,
        })
        .is_none(),
        "the inventory push answers no pending request"
    );
}

#[tokio::test]
async fn a_remove_empty_bot_dir_notice_reaches_a_live_link_only() {
    let (links, computer, _link, mut outgoing) = connected();
    assert!(links.remove_empty_bot_dir(computer, "bot-1"));
    assert_eq!(
        outgoing.recv().await,
        Some(HostFrame::RemoveEmptyBotDir {
            workspace_dir: "bot-1".to_owned(),
        })
    );

    let offline = ComputerLinks::new();
    assert!(
        !offline.remove_empty_bot_dir(computer, "bot-1"),
        "an offline Computer has no channel to receive the frame"
    );
}

fn capability(reason: UpdateUnavailableReason) -> ComputerUpdateCapability {
    ComputerUpdateCapability::ManualOnly { reason }
}

fn legacy_manual() -> ComputerUpdateCapability {
    capability(UpdateUnavailableReason::LegacyDaemon)
}

fn metadata(
    app_version: Option<&str>,
    build_id: Option<&str>,
    update_capability: Option<ComputerUpdateCapability>,
) -> HelloMetadata {
    let capabilities = if app_version == Some(neha::build_info::APP_VERSION) {
        neha::computer::ChannelCapabilities::advertised()
    } else {
        Vec::new()
    };
    HelloMetadata {
        app_version: app_version.map(str::to_owned),
        build_id: build_id.map(str::to_owned),
        target_triple: None,
        update_capability,
        reported_channel_version: None,
        capabilities,
        max_background_processes: None,
        max_background_processes_pinned: None,
        desktop_auto_install: None,
        desktop_power: None,
    }
}

fn desktop_metadata(
    app_version: Option<&str>,
    build_id: Option<&str>,
    remote_install: bool,
) -> HelloMetadata {
    let mut metadata = metadata(
        app_version,
        build_id,
        Some(ComputerUpdateCapability::DesktopApp),
    );
    if remote_install {
        metadata
            .capabilities
            .push(neha::computer::DESKTOP_REMOTE_INSTALL_CAPABILITY.to_owned());
    }
    metadata
}

fn connect_full(
    links: &ComputerLinks,
    computer: Id,
    version: u32,
    metadata: HelloMetadata,
) -> (Arc<ComputerLink>, mpsc::Receiver<HostFrame>) {
    let (frames, outgoing) = mpsc::channel(FRAME_QUEUE);
    let link = links.connect_with_hello(
        computer,
        frames,
        AccessCapabilities::SUPPORTED,
        None,
        None,
        ScreenDeclaration::default(),
        version,
        None,
        metadata,
    );
    (link, outgoing)
}

#[test]
fn desktop_auto_install_follows_greetings_and_clears_with_the_computer() {
    let links = ComputerLinks::new();
    let computer = Id::new();

    let mut enabled = desktop_metadata(None, None, true);
    enabled.desktop_auto_install = Some(true);
    let (enabled_link, _outgoing) = connect_full(&links, computer, CHANNEL_VERSION, enabled);
    assert_eq!(links.desktop_auto_install(computer), Some(true));
    assert!(links.disconnect(&enabled_link));
    assert_eq!(
        links.desktop_auto_install(computer),
        Some(true),
        "a transient disconnect preserves the last declared automatic-update setting"
    );

    // A CLI Local Computer or an older Desktop omits the field and clears it.
    let (link, _outgoing) = connect_full(
        &links,
        computer,
        CHANNEL_VERSION,
        metadata(None, None, Some(ComputerUpdateCapability::DesktopApp)),
    );
    assert_eq!(links.desktop_auto_install(computer), None);
    links.disconnect(&link);

    // The maintenance channel reports and clears it as well.
    let (frames, _outgoing) = mpsc::channel(FRAME_QUEUE);
    let mut maintenance = metadata(None, None, Some(ComputerUpdateCapability::DesktopApp));
    maintenance.desktop_auto_install = Some(false);
    links
        .register_maintenance(computer, CHANNEL_VERSION, maintenance, frames)
        .expect("maintenance registers while offline");
    assert_eq!(links.desktop_auto_install(computer), Some(false));

    links.clear_metadata(computer);
    assert_eq!(links.desktop_auto_install(computer), None);
}

#[test]
fn desktop_power_follows_greetings_and_permission_updates_and_clears_with_the_computer() {
    let links = ComputerLinks::new();
    let computer = Id::new();
    let mut greeting = metadata(None, None, Some(ComputerUpdateCapability::DesktopApp));
    greeting.desktop_power = Some(neha::computer::DesktopPowerState {
        keep_awake: true,
        prevent_auto_lock: false,
    });
    let (link, _outgoing) = connect_full(&links, computer, CHANNEL_VERSION, greeting);
    assert_eq!(
        links.desktop_power(computer),
        Some(neha::computer::DesktopPowerState {
            keep_awake: true,
            prevent_auto_lock: false,
        })
    );

    // A later permission frame carries the refreshed live tiers.
    links.update_permissions(
        &link,
        Vec::new(),
        Some(neha::computer::DesktopPowerState {
            keep_awake: true,
            prevent_auto_lock: true,
        }),
    );
    assert_eq!(
        links.desktop_power(computer),
        Some(neha::computer::DesktopPowerState {
            keep_awake: true,
            prevent_auto_lock: true,
        })
    );

    // An older daemon that omits the field clears the stored observation.
    links.update_permissions(&link, Vec::new(), None);
    assert_eq!(links.desktop_power(computer), None);
    links.disconnect(&link);

    // A new greeting without the field also clears it.
    let (_link, _outgoing) = connect_full(
        &links,
        computer,
        CHANNEL_VERSION,
        metadata(None, None, Some(ComputerUpdateCapability::DesktopApp)),
    );
    assert_eq!(links.desktop_power(computer), None);
    links.clear_metadata(computer);
}

#[test]
fn an_old_working_link_reports_an_available_update_and_missing_capabilities() {
    let links = ComputerLinks::new();
    let computer = Id::new();
    let (_link, _outgoing) = connect_full(&links, computer, 27, HelloMetadata::default());
    let info = links
        .update_info(computer)
        .expect("an online link reports its update state");
    assert_eq!(info.status, ComputerUpdateStatus::UpdateAvailable);
    assert_eq!(
        info.target_version.as_deref(),
        Some(neha::build_info::APP_VERSION)
    );
    assert_eq!(
        info.target_build_id,
        neha::build_info::build_id().map(str::to_owned)
    );
    assert_eq!(info.capability, Some(legacy_manual()));
    assert_eq!(
        info.missing_capabilities,
        vec![
            ComputerFeature::RemoteUpdate,
            ComputerFeature::DocumentEngine,
        ]
    );
}

#[test]
fn a_current_link_is_up_to_date_and_a_different_app_version_is_available() {
    let links = ComputerLinks::new();
    let computer = Id::new();
    let (link, _outgoing) = connect_full(
        &links,
        computer,
        CHANNEL_VERSION,
        metadata(
            Some(neha::build_info::APP_VERSION),
            neha::build_info::build_id(),
            Some(ComputerUpdateCapability::OneClick),
        ),
    );
    assert_eq!(link.channel_version(), CHANNEL_VERSION);
    let info = links.update_info(computer).expect("online");
    assert_eq!(info.status, ComputerUpdateStatus::UpToDate);
    assert_eq!(info.target_version, None);
    assert_eq!(info.target_build_id, None);
    assert_eq!(info.capability, Some(ComputerUpdateCapability::OneClick));
    assert!(info.missing_capabilities.is_empty());

    let previous = format!("{}-previous", neha::build_info::APP_VERSION);
    let other = Id::new();
    let (_link, _outgoing) = connect_full(
        &links,
        other,
        CHANNEL_VERSION,
        metadata(Some(&previous), None, None),
    );
    let info = links.update_info(other).expect("online");
    assert_eq!(info.status, ComputerUpdateStatus::UpdateAvailable);
    assert_eq!(
        info.target_version.as_deref(),
        Some(neha::build_info::APP_VERSION)
    );
    assert_eq!(info.capability, Some(legacy_manual()));

    // A newer Computer that negotiated into the Space's window reports
    // `UpToDate` rather than prompting a downgrade.
    let newer = Id::new();
    let (newer_link, _outgoing) = connect_full(
        &links,
        newer,
        CHANNEL_VERSION,
        HelloMetadata {
            app_version: Some("2099.1.1".to_owned()),
            build_id: Some("newer-build".to_owned()),
            target_triple: None,
            update_capability: Some(ComputerUpdateCapability::OneClick),
            reported_channel_version: Some(CHANNEL_VERSION + 1),
            capabilities: vec![
                neha::computer::CODING_CONVERSATION_CAPABILITY.to_owned(),
                "future_capability".to_owned(),
            ],
            max_background_processes: None,
            max_background_processes_pinned: None,
            desktop_auto_install: None,
            desktop_power: None,
        },
    );
    assert!(newer_link.has_capability(neha::computer::CODING_CONVERSATION_CAPABILITY));
    assert!(!newer_link.has_capability("future_capability"));
    let info = links.update_info(newer).expect("online");
    assert_eq!(info.status, ComputerUpdateStatus::UpToDate);
    assert_eq!(info.target_version, None);
    assert_eq!(info.target_build_id, None);
    assert!(info.missing_capabilities.is_empty());
}

#[test]
fn a_maintenance_connection_never_evicts_a_working_link() {
    let links = ComputerLinks::new();
    let computer = Id::new();
    let (full, _outgoing) = connect_full(
        &links,
        computer,
        CHANNEL_VERSION,
        metadata(
            Some(neha::build_info::APP_VERSION),
            None,
            Some(ComputerUpdateCapability::OneClick),
        ),
    );
    let (frames, _outgoing) = mpsc::channel(FRAME_QUEUE);
    let refused = links.register_maintenance(
        computer,
        MAINTENANCE_PROTOCOL_MIN_VERSION,
        metadata(None, None, Some(ComputerUpdateCapability::OneClick)),
        frames,
    );
    assert!(refused.is_none(), "a live working link is never evicted");
    assert!(!full.is_closed());
    assert!(links.online(computer));
    assert!(links.maintenance_link(computer).is_none());
    assert_eq!(
        links.update_info(computer).expect("online").status,
        ComputerUpdateStatus::UpToDate
    );
}

#[test]
fn maintenance_registration_replaces_old_maintenance_and_full_clears_it() {
    let links = ComputerLinks::new();
    let computer = Id::new();
    let (frames, _outgoing) = mpsc::channel(FRAME_QUEUE);
    let first = links
        .register_maintenance(
            computer,
            MAINTENANCE_PROTOCOL_MIN_VERSION,
            metadata(None, None, Some(ComputerUpdateCapability::OneClick)),
            frames,
        )
        .expect("a maintenance channel registers without a working link");
    let info = links.update_info(computer).expect("maintenance state");
    assert_eq!(info.status, ComputerUpdateStatus::UpdateRequired);
    assert!(
        !links.online(computer) && links.link(computer).is_none(),
        "a maintenance channel is never a working link"
    );
    assert_eq!(
        info.target_version.as_deref(),
        Some(neha::build_info::APP_VERSION)
    );
    assert_eq!(
        info.target_build_id,
        neha::build_info::build_id().map(str::to_owned)
    );
    assert_eq!(info.capability, Some(ComputerUpdateCapability::OneClick));

    let (frames, _outgoing) = mpsc::channel(FRAME_QUEUE);
    let second = links
        .register_maintenance(
            computer,
            MAINTENANCE_PROTOCOL_MIN_VERSION,
            metadata(None, None, Some(ComputerUpdateCapability::DesktopApp)),
            frames,
        )
        .expect("a replacement maintenance channel registers");
    assert!(first.is_closed(), "the replaced maintenance channel closes");
    assert!(Arc::ptr_eq(
        &links
            .maintenance_link(computer)
            .expect("current maintenance"),
        &second
    ));
    assert_eq!(
        links
            .update_info(computer)
            .expect("maintenance state")
            .capability,
        Some(ComputerUpdateCapability::DesktopApp)
    );

    assert!(links.remove_maintenance(&second));
    assert!(second.is_closed());
    links.record_rejection(
        computer,
        ComputerRejection {
            status: ComputerUpdateStatus::SpaceOutdated,
            channel_version: CHANNEL_VERSION + 1,
            app_version: None,
            build_id: None,
            update_capability: None,
        },
    );
    assert_eq!(
        links
            .update_info(computer)
            .expect("recorded refusal")
            .status,
        ComputerUpdateStatus::SpaceOutdated
    );

    let (full, _outgoing) = connect_full(
        &links,
        computer,
        CHANNEL_VERSION,
        metadata(
            Some(neha::build_info::APP_VERSION),
            None,
            Some(ComputerUpdateCapability::OneClick),
        ),
    );
    assert!(!full.is_closed());
    assert!(links.maintenance_link(computer).is_none());
    let info = links.update_info(computer).expect("online");
    assert_eq!(info.status, ComputerUpdateStatus::UpToDate);
    assert_eq!(info.capability, Some(ComputerUpdateCapability::OneClick));
}

#[test]
fn recorded_rejections_report_update_required_or_space_outdated() {
    let links = ComputerLinks::new();
    let required = Id::new();
    links.record_rejection(
        required,
        ComputerRejection {
            status: ComputerUpdateStatus::UpdateRequired,
            channel_version: 26,
            app_version: Some("old".to_owned()),
            build_id: None,
            update_capability: None,
        },
    );
    let info = links.update_info(required).expect("recorded refusal");
    assert_eq!(info.status, ComputerUpdateStatus::UpdateRequired);
    assert_eq!(
        info.target_version.as_deref(),
        Some(neha::build_info::APP_VERSION)
    );
    assert_eq!(
        info.target_build_id,
        neha::build_info::build_id().map(str::to_owned)
    );
    assert_eq!(info.capability, Some(legacy_manual()));
    assert_eq!(
        info.missing_capabilities,
        vec![
            ComputerFeature::RemoteUpdate,
            ComputerFeature::DocumentEngine,
        ]
    );

    let outdated = Id::new();
    links.record_rejection(
        outdated,
        ComputerRejection {
            status: ComputerUpdateStatus::SpaceOutdated,
            channel_version: CHANNEL_VERSION + 1,
            app_version: None,
            build_id: None,
            update_capability: Some(ComputerUpdateCapability::OneClick),
        },
    );
    let info = links.update_info(outdated).expect("recorded refusal");
    assert_eq!(info.status, ComputerUpdateStatus::SpaceOutdated);
    assert_eq!(info.target_version, None);
    assert_eq!(info.target_build_id, None);
    assert_eq!(info.capability, None);
    assert!(info.missing_capabilities.is_empty());
}

#[tokio::test]
async fn forget_and_clear_metadata_remove_maintenance_rejection_and_notice_dedup() {
    let links = ComputerLinks::new();
    let computer = Id::new();
    let (frames, _outgoing) = mpsc::channel(FRAME_QUEUE);
    let maintenance = links
        .register_maintenance(
            computer,
            MAINTENANCE_PROTOCOL_MIN_VERSION,
            metadata(None, None, Some(ComputerUpdateCapability::OneClick)),
            frames,
        )
        .expect("registers");
    let target = links
        .claim_update_notice(computer)
        .expect("first blocked target earns a push");
    assert_eq!(target.0, neha::build_info::APP_VERSION);
    assert_eq!(target.1, neha::build_info::build_id().map(str::to_owned));
    assert_eq!(
        links.claim_update_notice(computer),
        None,
        "the same target is notified once"
    );
    assert!(links.remove_maintenance(&maintenance));
    assert!(maintenance.is_closed());
    assert_eq!(links.update_info(computer), None);

    let (frames, _outgoing) = mpsc::channel(FRAME_QUEUE);
    let maintenance = links
        .register_maintenance(
            computer,
            MAINTENANCE_PROTOCOL_MIN_VERSION,
            metadata(None, None, Some(ComputerUpdateCapability::OneClick)),
            frames,
        )
        .expect("registers again");
    assert_eq!(
        links.claim_update_notice(computer),
        None,
        "reconnecting to the same blocked target does not re-notify"
    );
    links.record_rejection(
        computer,
        ComputerRejection {
            status: ComputerUpdateStatus::UpdateRequired,
            channel_version: 26,
            app_version: None,
            build_id: None,
            update_capability: None,
        },
    );
    assert!(links.forget(computer).await);
    assert!(maintenance.is_closed());
    assert!(links.maintenance_link(computer).is_none());
    assert_eq!(
        links.update_info(computer),
        None,
        "forget clears the recorded refusal"
    );

    let (frames, _outgoing) = mpsc::channel(FRAME_QUEUE);
    let maintenance = links
        .register_maintenance(
            computer,
            MAINTENANCE_PROTOCOL_MIN_VERSION,
            metadata(None, None, Some(ComputerUpdateCapability::OneClick)),
            frames,
        )
        .expect("registers after forget");
    assert!(
        links.claim_update_notice(computer).is_some(),
        "forget clears the dedup key"
    );
    links.record_rejection(
        computer,
        ComputerRejection {
            status: ComputerUpdateStatus::SpaceOutdated,
            channel_version: CHANNEL_VERSION + 1,
            app_version: None,
            build_id: None,
            update_capability: None,
        },
    );
    links.clear_metadata(computer);
    assert!(maintenance.is_closed());
    assert!(links.maintenance_link(computer).is_none());
    assert_eq!(links.update_info(computer), None);
    let (frames, _outgoing) = mpsc::channel(FRAME_QUEUE);
    links
        .register_maintenance(
            computer,
            MAINTENANCE_PROTOCOL_MIN_VERSION,
            metadata(None, None, Some(ComputerUpdateCapability::OneClick)),
            frames,
        )
        .expect("registers after clear_metadata");
    assert!(
        links.claim_update_notice(computer).is_some(),
        "clear_metadata clears the dedup key"
    );
}

#[test]
fn update_notice_dedup_is_bounded_and_forgets_a_removed_computer() {
    let mut notices = UpdateNotices::default();
    let computer = Id::new();
    let key = |index: usize| UpdateNoticeKey {
        computer,
        target_version: format!("v{index}"),
        target_build_id: None,
    };
    for index in 0..MAX_UPDATE_NOTICES {
        assert!(notices.claim(key(index)), "new key {index}");
    }
    assert!(!notices.claim(key(0)), "a seen key is not claimed again");
    assert!(
        notices.claim(key(MAX_UPDATE_NOTICES)),
        "one past the cap is claimed and evicts the oldest"
    );
    assert!(
        notices.claim(key(0)),
        "the evicted key can be claimed again"
    );
    notices.remove_computer(computer);
    assert!(
        notices.claim(key(MAX_UPDATE_NOTICES)),
        "removal forgets every key for the Computer"
    );
}

fn apply_update_frame(request_id: &str) -> HostFrame {
    HostFrame::ApplyUpdate {
        request_id: request_id.to_owned(),
        target_version: neha::build_info::APP_VERSION.to_owned(),
        target_build_id: Some("build-a".to_owned()),
        manifest_path: "/api/computer/update/manifest".to_owned(),
        expected_sha256: Some("abc".to_owned()),
        desktop_feed_ticket: None,
        install_when_ready: false,
    }
}

fn progress(stage: UpdateStage, message: Option<&str>) -> ComputerUpdateProgress {
    ComputerUpdateProgress {
        stage,
        progress_pct: None,
        message: message.map(str::to_owned),
    }
}

#[test]
fn a_second_dispatch_is_refused_until_the_first_update_settles() {
    let links = ComputerLinks::new();
    let computer = Id::new();
    let (_link, mut outgoing) = connect_full(
        &links,
        computer,
        CHANNEL_VERSION,
        metadata(
            Some("2026.11.1"),
            None,
            Some(ComputerUpdateCapability::OneClick),
        ),
    );

    links
        .dispatch_update(computer, apply_update_frame("update-1"))
        .expect("the first dispatch is admitted");
    assert_eq!(
        links.dispatch_update(computer, apply_update_frame("update-2")),
        Err(UpdateDispatchRefusal::InFlight)
    );
    assert!(matches!(
        outgoing.try_recv(),
        Ok(HostFrame::ApplyUpdate { request_id, .. }) if request_id == "update-1"
    ));
    assert!(outgoing.try_recv().is_err(), "only one frame was sent");

    links.report_update_progress(
        computer,
        "update-1",
        progress(UpdateStage::Failed, Some("digest mismatch")),
    );
    links
        .dispatch_update(computer, apply_update_frame("update-3"))
        .expect("a settled failure admits a fresh request");
    assert!(matches!(
        outgoing.try_recv(),
        Ok(HostFrame::ApplyUpdate { request_id, .. }) if request_id == "update-3"
    ));
}

#[test]
fn a_failed_send_rolls_back_the_tracked_reservation() {
    let links = ComputerLinks::new();
    let computer = Id::new();
    let (_link, outgoing) = connect_full(
        &links,
        computer,
        CHANNEL_VERSION,
        metadata(
            Some("2026.11.1"),
            None,
            Some(ComputerUpdateCapability::OneClick),
        ),
    );
    drop(outgoing);

    assert_eq!(
        links.dispatch_update(computer, apply_update_frame("update-1")),
        Err(UpdateDispatchRefusal::Offline)
    );
    assert!(
        links.tracked_update(computer).is_none(),
        "a frame that never left the Space reserves no in-flight update"
    );
}

#[test]
fn report_deadline_outlives_the_engine_and_uses_the_last_progress() {
    assert!(
        UPDATE_REPORT_TIMEOUT >= std::time::Duration::from_secs(60 * 60),
        "the engine may legally spend about 45 minutes before restarting"
    );
    let links = ComputerLinks::new();
    let computer = Id::new();
    let now = std::time::Instant::now();
    links.state.lock().unwrap().updates.insert(
        computer,
        TrackedUpdate {
            request_id: "update-1".to_owned(),
            target_version: neha::build_info::APP_VERSION.to_owned(),
            target_build_id: Some("build-a".to_owned()),
            started_at: now - std::time::Duration::from_secs(55 * 60),
            last_progress_at: now - std::time::Duration::from_secs(50 * 60),
            progress: progress(UpdateStage::Downloading, None),
            desktop_app: false,
            remote_install: false,
            handed_off: false,
        },
    );

    assert!(
        !links.tracked_update(computer).unwrap().is_settled(),
        "a temporary disconnect and a 50-minute-old report are not failure"
    );
    links
        .state
        .lock()
        .unwrap()
        .updates
        .get_mut(&computer)
        .unwrap()
        .last_progress_at = now - UPDATE_REPORT_TIMEOUT - std::time::Duration::from_secs(1);
    let tracked = links.tracked_update(computer).unwrap();
    assert!(tracked.is_settled());
    assert_eq!(tracked.progress.stage, UpdateStage::Failed);
    assert!(
        tracked
            .progress
            .message
            .as_deref()
            .is_some_and(|message| { message.contains("reporting deadline") }),
        "the refusal names the reporting deadline, not a guessed disconnect"
    );
}

#[test]
fn a_desktop_handoff_timeout_is_not_a_failed_update() {
    let links = ComputerLinks::new();
    let computer = Id::new();
    let (_link, _outgoing) = connect_full(
        &links,
        computer,
        CHANNEL_VERSION,
        metadata(None, None, Some(ComputerUpdateCapability::DesktopApp)),
    );
    links
        .dispatch_update(computer, apply_update_frame("desktop-1"))
        .unwrap();
    links.report_update_progress(
        computer,
        "desktop-1",
        progress(UpdateStage::Installing, None),
    );
    links
        .state
        .lock()
        .unwrap()
        .updates
        .get_mut(&computer)
        .unwrap()
        .last_progress_at =
        std::time::Instant::now() - UPDATE_REPORT_TIMEOUT - std::time::Duration::from_secs(1);

    let tracked = links.tracked_update(computer).unwrap();
    assert!(tracked.handed_off, "the Desktop shell owns the outcome");
    assert_eq!(tracked.progress.stage, UpdateStage::Installing);
    assert!(
        tracked
            .progress
            .message
            .as_deref()
            .is_some_and(|message| { message.contains("Desktop shell") }),
        "the owner is told where to check the outcome"
    );
    let info = links.update_info(computer).unwrap();
    assert_ne!(info.status, ComputerUpdateStatus::Updating);
    assert!(info.progress.is_some(), "the handoff notice stays visible");

    assert!(links.report_update_progress(
        computer,
        "desktop-1",
        progress(UpdateStage::Succeeded, None),
    ));
    assert!(
        !links.tracked_update(computer).unwrap().handed_off,
        "a late Desktop report resumes ordinary terminal handling"
    );
}

#[test]
fn a_dispatched_update_follows_its_progress_on_a_working_link() {
    let links = ComputerLinks::new();
    let computer = Id::new();
    let (_link, mut outgoing) = connect_full(
        &links,
        computer,
        CHANNEL_VERSION,
        metadata(
            Some("2026.11.1"),
            None,
            Some(ComputerUpdateCapability::OneClick),
        ),
    );
    assert_eq!(
        links.update_info(computer).expect("online").status,
        ComputerUpdateStatus::UpdateAvailable
    );

    links
        .dispatch_update(computer, apply_update_frame("update-1"))
        .expect("a v29 working link carries the update");
    assert!(matches!(
        outgoing.try_recv(),
        Ok(HostFrame::ApplyUpdate { .. })
    ));
    let info = links.update_info(computer).expect("online");
    assert_eq!(info.status, ComputerUpdateStatus::Updating);
    assert_eq!(
        info.target_version.as_deref(),
        Some(neha::build_info::APP_VERSION)
    );
    assert_eq!(info.progress, Some(progress(UpdateStage::Queued, None)));

    assert!(
        links.report_update_progress(
            computer,
            "update-1",
            progress(UpdateStage::Downloading, None)
        ),
        "a new stage changes the view"
    );
    assert!(
        !links.report_update_progress(
            computer,
            "update-1",
            progress(UpdateStage::Downloading, None)
        ),
        "a repeated stage changes nothing"
    );
    assert!(
        !links.report_update_progress(computer, "other", progress(UpdateStage::Failed, None)),
        "a report for another request is ignored"
    );
    assert_eq!(
        links.update_info(computer).expect("online").progress,
        Some(progress(UpdateStage::Downloading, None))
    );

    links.report_update_progress(
        computer,
        "update-1",
        progress(UpdateStage::Failed, Some("digest mismatch")),
    );
    let info = links.update_info(computer).expect("online");
    assert_eq!(
        info.status,
        ComputerUpdateStatus::UpdateAvailable,
        "a failed update leaves the Computer behind, not updating"
    );
    assert_eq!(
        info.progress,
        Some(progress(UpdateStage::Failed, Some("digest mismatch"))),
        "the owner sees why it failed"
    );
}

#[test]
fn a_maintenance_link_carries_an_update_but_a_legacy_or_offline_daemon_is_refused() {
    let links = ComputerLinks::new();
    let computer = Id::new();
    let (frames, mut outgoing) = mpsc::channel(FRAME_QUEUE);
    links
        .register_maintenance(computer, CHANNEL_VERSION, HelloMetadata::default(), frames)
        .expect("registers");
    links
        .dispatch_update(computer, apply_update_frame("update-1"))
        .expect("a maintenance link carries the update");
    assert!(matches!(
        outgoing.try_recv(),
        Ok(HostFrame::ApplyUpdate { .. })
    ));
    assert_eq!(
        links.update_info(computer).expect("maintenance").status,
        ComputerUpdateStatus::Updating
    );

    // A version 28 daemon cannot decode the frame: nothing is sent and
    // the Computer stays as it was.
    let legacy = Id::new();
    let (_link, mut legacy_outgoing) = connect_full(
        &links,
        legacy,
        28,
        metadata(
            Some("2026.11.1"),
            None,
            Some(ComputerUpdateCapability::OneClick),
        ),
    );
    assert_eq!(
        links.dispatch_update(legacy, apply_update_frame("update-2")),
        Err(UpdateDispatchRefusal::DaemonTooOld)
    );
    assert!(legacy_outgoing.try_recv().is_err(), "nothing was sent");
    assert_eq!(
        links.update_info(legacy).expect("online").status,
        ComputerUpdateStatus::UpdateAvailable
    );

    let offline = Id::new();
    assert_eq!(
        links.dispatch_update(offline, apply_update_frame("update-3")),
        Err(UpdateDispatchRefusal::Offline)
    );
}

#[test]
fn an_update_leaves_a_restarting_computer_updating_until_it_reports() {
    let links = ComputerLinks::new();
    let computer = Id::new();
    let (link, _outgoing) = connect_full(
        &links,
        computer,
        CHANNEL_VERSION,
        metadata(
            Some("2026.11.1"),
            None,
            Some(ComputerUpdateCapability::OneClick),
        ),
    );
    links
        .dispatch_update(computer, apply_update_frame("update-1"))
        .unwrap();
    links.report_update_progress(
        computer,
        "update-1",
        progress(UpdateStage::Restarting, None),
    );

    // The daemon replaces itself: the old channel goes, the new one
    // greets at the target version, and the trace clears.
    assert!(links.disconnect(&link));
    assert_eq!(
        links.update_info(computer).expect("still tracked").status,
        ComputerUpdateStatus::Updating,
        "a restarting update waits for the replacement channel"
    );
    let (_new, _outgoing) = connect_full(
        &links,
        computer,
        CHANNEL_VERSION,
        metadata(
            Some(neha::build_info::APP_VERSION),
            Some("build-a"),
            Some(ComputerUpdateCapability::OneClick),
        ),
    );
    let info = links.update_info(computer).expect("online");
    assert_eq!(info.status, ComputerUpdateStatus::UpToDate);
    assert_eq!(info.progress, None, "a success leaves no trace");
    assert!(
        !links.report_update_progress(computer, "update-1", progress(UpdateStage::Succeeded, None)),
        "the late success report for the cleared request changes nothing"
    );
}

#[test]
fn a_rolled_back_update_stays_visible_on_the_old_version() {
    let links = ComputerLinks::new();
    let computer = Id::new();
    let (link, _outgoing) = connect_full(
        &links,
        computer,
        CHANNEL_VERSION,
        metadata(
            Some("2026.11.1"),
            None,
            Some(ComputerUpdateCapability::OneClick),
        ),
    );
    links
        .dispatch_update(computer, apply_update_frame("update-1"))
        .unwrap();
    links.report_update_progress(
        computer,
        "update-1",
        progress(UpdateStage::Restarting, None),
    );
    assert!(links.disconnect(&link));

    // The new executable never came back; the old one reconnected.
    let (_old, _outgoing) = connect_full(
        &links,
        computer,
        CHANNEL_VERSION,
        metadata(
            Some("2026.11.1"),
            None,
            Some(ComputerUpdateCapability::OneClick),
        ),
    );
    let info = links.update_info(computer).expect("online");
    assert_eq!(info.status, ComputerUpdateStatus::UpdateAvailable);
    assert_eq!(
        info.progress.map(|progress| progress.stage),
        Some(UpdateStage::RolledBack),
        "the owner learns the machine came back on its old version"
    );
    // The daemon's own report lands afterwards and refines the trace.
    assert!(links.report_update_progress(
        computer,
        "update-1",
        progress(UpdateStage::RolledBack, Some("handshake timed out"))
    ));
    assert_eq!(
        links.update_info(computer).expect("online").progress,
        Some(progress(
            UpdateStage::RolledBack,
            Some("handshake timed out")
        ))
    );
}

#[test]
fn reconnect_and_rejection_reconcile_tracked_updates_and_guard_live_links() {
    let links = ComputerLinks::new();
    let computer = Id::new();
    let (link, _outgoing) = connect_full(
        &links,
        computer,
        CHANNEL_VERSION,
        metadata(
            Some("2026.11.1"),
            None,
            Some(ComputerUpdateCapability::OneClick),
        ),
    );
    links
        .dispatch_update(computer, apply_update_frame("update-pre-restart"))
        .unwrap();
    links.report_update_progress(
        computer,
        "update-pre-restart",
        progress(UpdateStage::Downloading, Some("40%")),
    );

    // A stale daemon's rejection must not overwrite a live working link.
    links.record_rejection(
        computer,
        ComputerRejection {
            status: ComputerUpdateStatus::SpaceOutdated,
            channel_version: CHANNEL_VERSION + 1,
            app_version: None,
            build_id: None,
            update_capability: None,
        },
    );
    assert_eq!(
        links.update_info(computer).unwrap().status,
        ComputerUpdateStatus::Updating,
        "a live working link ignores a stale rejection"
    );

    // Reconnecting before Restarting settles the aborted channel-bound
    // update task as Failed instead of leaving it Updating for 60 minutes.
    assert!(links.disconnect(&link));
    let (_reconnected, _outgoing) = connect_full(
        &links,
        computer,
        CHANNEL_VERSION,
        metadata(
            Some("2026.11.1"),
            None,
            Some(ComputerUpdateCapability::OneClick),
        ),
    );
    let info = links.update_info(computer).unwrap();
    assert_eq!(info.status, ComputerUpdateStatus::UpdateAvailable);
    assert_eq!(
        info.progress.as_ref().map(|p| p.stage),
        Some(UpdateStage::Failed)
    );

    // Maintenance registration clears stale rejections and reconciles a
    // restarting update back to RolledBack.
    let maint_computer = Id::new();
    let (frames, _outgoing) = mpsc::channel(FRAME_QUEUE);
    let first = links
        .register_maintenance(
            maint_computer,
            CHANNEL_VERSION,
            metadata(
                Some("2026.11.1"),
                None,
                Some(ComputerUpdateCapability::OneClick),
            ),
            frames,
        )
        .unwrap();
    links
        .dispatch_update(maint_computer, apply_update_frame("maint-1"))
        .unwrap();
    links.report_update_progress(
        maint_computer,
        "maint-1",
        progress(UpdateStage::Restarting, None),
    );
    assert!(links.remove_maintenance(&first));
    // A stale rejection while disconnected is cleared when the maintenance
    // channel registers again.
    links.record_rejection(
        maint_computer,
        ComputerRejection {
            status: ComputerUpdateStatus::SpaceOutdated,
            channel_version: CHANNEL_VERSION + 1,
            app_version: None,
            build_id: None,
            update_capability: None,
        },
    );
    // Re-set the restarting update to verify maintenance reconnect
    // reconciles Restarting -> RolledBack and clears last_rejection.
    {
        let mut state = links.state.lock().unwrap();
        let updates = &mut state.updates;
        updates.get_mut(&maint_computer).unwrap().progress =
            progress(UpdateStage::Restarting, None);
    }
    let (frames, _outgoing) = mpsc::channel(FRAME_QUEUE);
    let second = links
        .register_maintenance(
            maint_computer,
            CHANNEL_VERSION,
            metadata(
                Some("2026.11.1"),
                None,
                Some(ComputerUpdateCapability::OneClick),
            ),
            frames,
        )
        .unwrap();
    let info = links.update_info(maint_computer).unwrap();
    assert_eq!(info.status, ComputerUpdateStatus::UpdateRequired);
    assert_eq!(
        info.progress.as_ref().map(|p| p.stage),
        Some(UpdateStage::RolledBack)
    );
    assert!(links.remove_maintenance(&second));
    assert!(
        !links
            .state
            .lock()
            .unwrap()
            .last_rejection
            .contains_key(&maint_computer),
        "maintenance registration cleared the stale rejection"
    );
}

#[test]
fn desktop_handoff_settles_on_installing_and_queued_timeout_fails() {
    let links = ComputerLinks::new();
    let computer = Id::new();
    let (_link, _outgoing) = connect_full(
        &links,
        computer,
        CHANNEL_VERSION,
        metadata(
            Some("2026.11.1"),
            None,
            Some(ComputerUpdateCapability::DesktopApp),
        ),
    );
    links
        .dispatch_update(computer, apply_update_frame("desktop-fast"))
        .unwrap();
    assert!(links.report_update_progress(
        computer,
        "desktop-fast",
        progress(UpdateStage::Installing, None),
    ));
    let tracked = links.tracked_update(computer).unwrap();
    assert!(
        tracked.handed_off && tracked.is_settled(),
        "DesktopApp hands off immediately at Installing"
    );

    // An unacknowledged DesktopApp update that times out in Queued fails
    // instead of claiming it was handed to the Desktop shell.
    links
        .dispatch_update(computer, apply_update_frame("desktop-silent"))
        .unwrap();
    links
        .state
        .lock()
        .unwrap()
        .updates
        .get_mut(&computer)
        .unwrap()
        .last_progress_at =
        std::time::Instant::now() - UPDATE_REPORT_TIMEOUT - std::time::Duration::from_secs(1);
    let tracked = links.tracked_update(computer).unwrap();
    assert!(!tracked.handed_off);
    assert_eq!(tracked.progress.stage, UpdateStage::Failed);
}

#[test]
fn legacy_desktop_without_capability_stays_handed_off() {
    let links = ComputerLinks::new();
    let computer = Id::new();
    let (_link, mut outgoing) = connect_full(
        &links,
        computer,
        CHANNEL_VERSION,
        desktop_metadata(Some("2026.11.1"), None, false),
    );
    links
        .dispatch_update(computer, apply_update_frame("legacy-1"))
        .expect("a legacy Desktop shell still receives the update");
    match outgoing.try_recv().expect("the update frame") {
        HostFrame::ApplyUpdate {
            request_id,
            install_when_ready,
            ..
        } => {
            assert_eq!(request_id, "legacy-1");
            assert!(
                !install_when_ready,
                "a legacy Desktop shell never receives the install-when-ready flag"
            );
        }
        other => panic!("expected ApplyUpdate, got {other:?}"),
    }
    let tracked = links.tracked_update(computer).unwrap();
    assert!(tracked.desktop_app);
    assert!(!tracked.remote_install);
    links.report_update_progress(
        computer,
        "legacy-1",
        progress(UpdateStage::Installing, None),
    );
    let tracked = links.tracked_update(computer).unwrap();
    assert!(tracked.handed_off && tracked.is_settled());
    assert!(
        tracked
            .progress
            .message
            .as_deref()
            .is_some_and(|message| message.contains("Desktop shell")),
        "the legacy fallback keeps its honest handoff note"
    );
}

#[test]
fn desktop_remote_install_capability_is_checked_on_maintenance_links() {
    let links = ComputerLinks::new();
    let computer = Id::new();
    let (frames, mut outgoing) = mpsc::channel(FRAME_QUEUE);
    links
        .register_maintenance(
            computer,
            CHANNEL_VERSION,
            desktop_metadata(None, None, true),
            frames,
        )
        .expect("a maintenance link registers");
    links
        .dispatch_update(computer, apply_update_frame("maint-remote"))
        .expect("the maintenance link carries the update");
    match outgoing.try_recv().expect("the update frame") {
        HostFrame::ApplyUpdate {
            request_id,
            install_when_ready,
            ..
        } => {
            assert_eq!(request_id, "maint-remote");
            assert!(
                install_when_ready,
                "a maintenance link with desktop_remote_install asks the shell to install when ready"
            );
        }
        other => panic!("expected ApplyUpdate, got {other:?}"),
    }
    assert!(links.tracked_update(computer).unwrap().remote_install);
}

#[test]
fn desktop_remote_install_tracks_until_reconnect_succeeded() {
    let links = ComputerLinks::new();
    let computer = Id::new();
    let (link, mut outgoing) = connect_full(
        &links,
        computer,
        CHANNEL_VERSION,
        desktop_metadata(Some("2026.11.1"), None, true),
    );
    links
        .dispatch_update(computer, apply_update_frame("remote-1"))
        .expect("a current Desktop shell accepts the update");
    match outgoing.try_recv().expect("the update frame") {
        HostFrame::ApplyUpdate {
            request_id,
            install_when_ready,
            ..
        } => {
            assert_eq!(request_id, "remote-1");
            assert!(
                install_when_ready,
                "a shell that reported desktop_remote_install is asked to install when ready"
            );
        }
        other => panic!("expected ApplyUpdate, got {other:?}"),
    }
    let tracked = links.tracked_update(computer).unwrap();
    assert!(tracked.desktop_app && tracked.remote_install && !tracked.handed_off);

    for stage in [
        UpdateStage::Downloading,
        UpdateStage::Verifying,
        UpdateStage::Installing,
        UpdateStage::Restarting,
    ] {
        assert!(links.report_update_progress(computer, "remote-1", progress(stage, None),));
        let tracked = links.tracked_update(computer).unwrap();
        assert!(
            !tracked.handed_off && !tracked.is_settled(),
            "a remote install keeps tracking through {stage:?}"
        );
    }
    assert_eq!(
        links.update_info(computer).unwrap().status,
        ComputerUpdateStatus::Updating
    );

    assert!(links.disconnect(&link));
    assert_eq!(
        links.update_info(computer).unwrap().status,
        ComputerUpdateStatus::Updating,
        "a restarting remote install waits for the replacement channel"
    );
    let (_new, _outgoing) = connect_full(
        &links,
        computer,
        CHANNEL_VERSION,
        desktop_metadata(Some(neha::build_info::APP_VERSION), Some("build-a"), true),
    );
    let info = links.update_info(computer).unwrap();
    assert_eq!(info.status, ComputerUpdateStatus::UpToDate);
    assert_eq!(info.progress, None, "a success leaves no trace");
    assert!(links.tracked_update(computer).is_none());
}

#[test]
fn desktop_remote_install_reconciles_rolled_back_on_old_version() {
    let links = ComputerLinks::new();
    let computer = Id::new();
    let (link, _outgoing) = connect_full(
        &links,
        computer,
        CHANNEL_VERSION,
        desktop_metadata(Some("2026.11.1"), None, true),
    );
    links
        .dispatch_update(computer, apply_update_frame("remote-rollback"))
        .unwrap();
    links.report_update_progress(
        computer,
        "remote-rollback",
        progress(UpdateStage::Restarting, None),
    );
    assert!(links.disconnect(&link));

    // The installer failed and the old shell reconnected on its previous version.
    let (_old, _outgoing) = connect_full(
        &links,
        computer,
        CHANNEL_VERSION,
        desktop_metadata(Some("2026.11.1"), None, true),
    );
    let tracked = links.tracked_update(computer).unwrap();
    assert_eq!(tracked.progress.stage, UpdateStage::RolledBack);
    assert!(tracked.is_settled());
    assert!(
        tracked
            .progress
            .message
            .as_deref()
            .is_some_and(|message| message.contains("previous version after restarting"))
    );
}

#[tokio::test]
async fn sweep_timeouts_notice_release_missing_capability_and_forget_maintenance_writer() {
    let links = ComputerLinks::new();
    links.use_fast_timeouts_for_test();
    let computer = Id::new();
    {
        let mut state = links.state.lock().unwrap();
        let updates = &mut state.updates;
        updates.insert(
            computer,
            TrackedUpdate {
                request_id: "ask-timeout".to_owned(),
                target_version: neha::build_info::APP_VERSION.to_owned(),
                target_build_id: None,
                started_at: std::time::Instant::now()
                    - UPDATE_REPORT_TIMEOUT
                    - std::time::Duration::from_secs(2),
                last_progress_at: std::time::Instant::now()
                    - UPDATE_REPORT_TIMEOUT
                    - std::time::Duration::from_secs(1),
                progress: progress(UpdateStage::Queued, None),
                desktop_app: false,
                remote_install: false,
                handed_off: false,
            },
        );
    }
    let mut changes = links.changes.subscribe();
    links.sweep_update_timeouts();
    assert_eq!(changes.try_recv().ok(), Some(computer));
    assert_eq!(
        links.tracked_update(computer).unwrap().progress.stage,
        UpdateStage::Failed
    );

    // Releasing an undelivered notice lets the next reconnect claim it.
    let blocked = Id::new();
    let (frames, _outgoing) = mpsc::channel(FRAME_QUEUE);
    let maintenance = links
        .register_maintenance(
            blocked,
            MAINTENANCE_PROTOCOL_MIN_VERSION,
            metadata(None, None, Some(ComputerUpdateCapability::OneClick)),
            frames,
        )
        .unwrap();
    let (version, build_id) = links.claim_update_notice(blocked).unwrap();
    assert!(links.claim_update_notice(blocked).is_none());
    links.release_update_notice(blocked, &version, build_id.as_deref());
    assert!(links.claim_update_notice(blocked).is_some());

    // `forget()` waits for an active maintenance writer to stop.
    maintenance.mark_writer_running();
    let mut closing = maintenance.closed_signal();
    let maintenance_task = Arc::clone(&maintenance);
    let stopper = tokio::spawn(async move {
        let _ = closing.wait_for(|closed| *closed).await;
        maintenance_task.mark_writer_stopped();
    });
    assert!(links.forget(blocked).await);
    stopper.await.unwrap();

    // A timed-out `forget()` retains the maintenance link in
    // `stopping_maintenance` until the writer finishes, then
    // `remove_maintenance()` clears it immediately so deleted Computers do
    // not accumulate.
    let stalled = Id::new();
    let (frames, _outgoing) = mpsc::channel(FRAME_QUEUE);
    let stalled_link = links
        .register_maintenance(
            stalled,
            MAINTENANCE_PROTOCOL_MIN_VERSION,
            metadata(None, None, Some(ComputerUpdateCapability::OneClick)),
            frames,
        )
        .unwrap();
    stalled_link.mark_writer_running();
    assert!(!links.forget(stalled).await);
    assert!(
        links
            .state
            .lock()
            .unwrap()
            .stopping_maintenance
            .contains_key(&stalled),
        "timed-out forget must retain the stopping maintenance entry for retries"
    );
    stalled_link.mark_writer_stopped();
    links.remove_maintenance(&stalled_link);
    assert!(
        !links
            .state
            .lock()
            .unwrap()
            .stopping_maintenance
            .contains_key(&stalled),
        "remove_maintenance after writer stop must clear stopping_maintenance"
    );

    // Missing `coding_conversation` capability still surfaces UpdateAvailable
    // even when app_version and channel match.
    let partial = Id::new();
    let mut partial_meta = metadata(
        Some(neha::build_info::APP_VERSION),
        neha::build_info::build_id(),
        Some(ComputerUpdateCapability::OneClick),
    );
    partial_meta.capabilities.clear();
    partial_meta.reported_channel_version = Some(CHANNEL_VERSION);
    // Channel 30 has all UI-visible features but lacks `coding_conversation`
    // unless advertised explicitly.
    let (_link, _outgoing) = connect_full(&links, partial, 30, partial_meta);
    let info = links.update_info(partial).unwrap();
    assert!(info.missing_capabilities.is_empty());
    assert_eq!(info.status, ComputerUpdateStatus::UpdateAvailable);
}

/// Every channel helper sends the exact frame its former call site built,
/// so a Computer sees the same bytes after the move into Tier 2.
#[test]
fn channel_helpers_send_the_exact_frames() {
    use crate::computer_channel::ComputerChannel;

    let links = ComputerLinks::new();
    let computer = Id::new();
    let (_link, mut outgoing) =
        connect_full(&links, computer, CHANNEL_VERSION, HelloMetadata::default());
    let channel: ComputerChannel<'_> = links.channel(computer).expect("an online link");
    assert!(channel.close_screen("screen-1"));
    assert!(channel.stop_process_scope("bot", Some("owner"), None));
    assert!(channel.stop_process_run("bot", "run-7"));
    let first = outgoing.try_recv().unwrap();
    let second = outgoing.try_recv().unwrap();
    let third = outgoing.try_recv().unwrap();
    assert_eq!(
        first,
        HostFrame::ScreenClose {
            session: "screen-1".to_owned()
        }
    );
    assert_eq!(
        second,
        HostFrame::ProcessStopScope {
            bot: "bot".to_owned(),
            owner_key: Some("owner".to_owned()),
            session: None,
        }
    );
    assert_eq!(
        third,
        HostFrame::ProcessStopRun {
            bot: "bot".to_owned(),
            run: "run-7".to_owned(),
        }
    );
}

/// A silent Computer answers a listing with `None` once the channel's
/// frame timeout passes, and a refused listing parses as `None` too.
#[tokio::test(start_paused = true)]
async fn a_silent_or_refusing_computer_lists_no_processes() {
    let links = ComputerLinks::new();
    let computer = Id::new();
    let (link, mut outgoing) =
        connect_full(&links, computer, CHANNEL_VERSION, HelloMetadata::default());
    let channel = links.channel(computer).expect("an online link");

    // The Computer stays silent: the listing gives up at the frame timeout.
    let timeout = links.frame_timeout();
    let listing = channel.list_processes("bot", "run", None, false);
    tokio::pin!(listing);
    let frame = tokio::select! {
        _ = &mut listing => panic!("the listing cannot finish before it asks"),
        frame = outgoing.recv() => frame.unwrap(),
    };
    assert!(
        matches!(
            &frame,
            HostFrame::ProcessList { bot, run, owner_key: None, include_all_background: false, .. }
                if bot == "bot" && run == "run"
        ),
        "the listing asks for the Run's own sessions: {frame:?}"
    );
    tokio::time::advance(timeout).await;
    assert!(listing.await.is_none(), "a silent Computer lists nothing");
    // Giving up cancels the request on the Computer too.
    assert!(matches!(
        outgoing.recv().await,
        Some(HostFrame::Cancel { .. })
    ));

    // A Computer that refuses the listing answers with a failure.
    let listing = channel.list_processes("bot", "run", None, false);
    tokio::pin!(listing);
    let frame = tokio::select! {
        _ = &mut listing => panic!("the listing cannot finish before it asks"),
        frame = outgoing.recv() => frame.unwrap(),
    };
    let HostFrame::ProcessList { id, .. } = frame else {
        panic!("the listing asks with a ProcessList frame: {frame:?}");
    };
    link.deliver(
        id,
        Answer::ActionResult {
            result: neha::computer::ActionResult {
                status: ActionStatus::Failed,
                output: ToolOutput::full(""),
                error: Some("refused".to_owned()),
                usage: Box::new(neha::usage::Usage::default()),
            },
            picture: None,
            ui_preview: None,
        },
    );
    assert!(listing.await.is_none(), "a refusal lists nothing");

    // A succeeded listing parses its sessions.
    let listing = channel.list_processes("bot", "run", None, false);
    tokio::pin!(listing);
    let frame = tokio::select! {
        _ = &mut listing => panic!("the listing cannot finish before it asks"),
        frame = outgoing.recv() => frame.unwrap(),
    };
    let HostFrame::ProcessList { id, .. } = frame else {
        panic!("the listing asks with a ProcessList frame: {frame:?}");
    };
    link.deliver(
        id,
        Answer::ActionResult {
            result: neha::computer::ActionResult {
                status: ActionStatus::Succeeded,
                output: ToolOutput::full(r#"{"sessions":[]}"#),
                error: None,
                usage: Box::new(neha::usage::Usage::default()),
            },
            picture: None,
            ui_preview: None,
        },
    );
    assert_eq!(
        listing.await.unwrap(),
        neha_computer::ProcessListReply::default()
    );
}

/// A permission request times out after its own bound and returns the
/// Computer's answer when one arrives.
#[tokio::test(start_paused = true)]
async fn a_permission_request_waits_for_its_bound() {
    let links = ComputerLinks::new();
    let computer = Id::new();
    let (link, mut outgoing) =
        connect_full(&links, computer, CHANNEL_VERSION, HelloMetadata::default());
    let channel = links.channel(computer).expect("an online link");
    let timeout = crate::computer_channel::PERMISSION_REQUEST_TIMEOUT;
    assert_eq!(timeout, std::time::Duration::from_secs(35));

    let request = channel.request_permission("accessibility", true);
    tokio::pin!(request);
    let frame = tokio::select! {
        _ = &mut request => panic!("the request cannot finish before it asks"),
        frame = outgoing.recv() => frame.unwrap(),
    };
    assert!(
        matches!(
            &frame,
            HostFrame::PermissionRequest { permission, open_settings: true, .. }
                if permission == "accessibility"
        ),
        "the request asks for the permission and to open Settings: {frame:?}"
    );
    tokio::time::advance(timeout).await;
    assert!(request.await.is_none(), "a silent Computer times out");
    assert!(matches!(
        outgoing.recv().await,
        Some(HostFrame::Cancel { .. })
    ));

    let request = channel.request_permission("screen_recording", false);
    tokio::pin!(request);
    let frame = tokio::select! {
        _ = &mut request => panic!("the request cannot finish before it asks"),
        frame = outgoing.recv() => frame.unwrap(),
    };
    let HostFrame::PermissionRequest {
        id,
        permission,
        open_settings: false,
    } = frame
    else {
        panic!("the request asks with a PermissionRequest frame: {frame:?}");
    };
    assert_eq!(permission, "screen_recording");
    link.deliver(
        id,
        Answer::ActionResult {
            result: neha::computer::ActionResult {
                status: ActionStatus::Succeeded,
                output: ToolOutput::full(""),
                error: None,
                usage: Box::new(neha::usage::Usage::default()),
            },
            picture: None,
            ui_preview: None,
        },
    );
    assert!(matches!(request.await, Some(Answer::ActionResult { .. })));
}

/// Windows `app_windows` records carry `canonical_app_id` (e.g. `chrome.exe`)
/// without a macOS `bundle_id`. A following `app_observe` must preserve that
/// `canonical_app_id`, and reassigning `app-1` to another app must evict its
/// stale windows and observations. Also `"target": null` in `actions[]` is
/// skipped rather than blocking resolution from a later step.
#[test]
fn windows_canonical_id_preserved_and_reused_app_ref_evicts_stale_refs() {
    let links = ComputerLinks::new();
    let computer = Id::new();
    let bot = Id::new();
    let (_link, _outgoing) =
        connect_full(&links, computer, CHANNEL_VERSION, HelloMetadata::default());

    let windows_json = serde_json::json!([
        {
            "app": "app-1",
            "window_id": "w1",
            "app_name": "Google Chrome",
            "title": "Dashboard",
            "canonical_app_id": "chrome.exe",
        }
    ])
    .to_string();
    links.record_app_windows(computer, bot, &windows_json);
    links.record_app_observe(
        computer,
        bot,
        "app: app-1 (Google Chrome)  window: w1  snapshot: obs-1\n[e1] button \"Save\"",
    );

    let resolved = links
        .resolve_app_target(
            computer,
            bot,
            &serde_json::json!({
                "actions": [
                    {"kind": "wait", "ms": 10, "target": null},
                    {"kind": "click", "target": "@obs-1:e1"}
                ]
            }),
        )
        .expect("must resolve past null target to obs-1");
    assert_eq!(resolved.canonical_app_id, "chrome.exe");
    assert_eq!(resolved.app_name, "Google Chrome");
    assert_eq!(resolved.window_title.as_deref(), Some("Dashboard"));

    // Reassign `app-1` to a different canonical app: stale `w1` and `obs-1`
    // must be evicted so they can no longer resolve to the new app.
    let reassigned_json = serde_json::json!([
        {
            "app": "app-1",
            "window_id": "w2",
            "app_name": "Notepad",
            "title": "notes.txt",
            "canonical_app_id": "notepad.exe",
        }
    ])
    .to_string();
    links.record_app_windows(computer, bot, &reassigned_json);
    assert!(
        links
            .resolve_app_target(
                computer,
                bot,
                &serde_json::json!({"actions": [{"kind": "click", "target": "@obs-1:e1"}]}),
            )
            .is_none(),
        "stale obs-1 must be evicted when app-1 changes canonical_app_id"
    );
    let new_resolved = links
        .resolve_app_target(computer, bot, &serde_json::json!({"window": "w2"}))
        .expect("new window w2 resolves to Notepad");
    assert_eq!(new_resolved.canonical_app_id, "notepad.exe");
}

#[test]
fn connect_with_hello_and_clear_metadata_commit_registry_state_atomically() {
    use neha_computer::channel::ReadIsolationReport;
    use neha_computer::{ComputerUpdateCapability, ComputerUpdateStatus, UpdateStage};

    let links = ComputerLinks::new();
    let computer = Id::new();

    // Seed maintenance link, update notice, and an in-flight Restarting update.
    let (maint_frames, _maint_outgoing) = mpsc::channel(FRAME_QUEUE);
    let maint = links
        .register_maintenance(
            computer,
            CHANNEL_VERSION,
            metadata(
                Some("2026.11.1"),
                None,
                Some(ComputerUpdateCapability::OneClick),
            ),
            maint_frames,
        )
        .expect("maintenance registers while offline");
    assert!(links.claim_update_notice(computer).is_some());
    links
        .dispatch_update(computer, apply_update_frame("atomic-connect"))
        .unwrap();
    links.report_update_progress(
        computer,
        "atomic-connect",
        progress(UpdateStage::Restarting, None),
    );
    // Also record a rejection in state to verify connect_with_hello clears it
    // atomically alongside superseding maintenance and reconciling the update.
    links.state.lock().unwrap().last_rejection.insert(
        computer,
        ComputerRejection {
            status: ComputerUpdateStatus::UpdateRequired,
            channel_version: 1,
            app_version: None,
            build_id: None,
            update_capability: None,
        },
    );

    let report = ReadIsolationReport {
        workspace: Some("/srv/work".to_owned()),
        ..Default::default()
    };
    let (frames, _outgoing) = mpsc::channel(FRAME_QUEUE);
    let up_to_date_meta = metadata(
        Some(neha::build_info::APP_VERSION),
        neha::build_info::build_id(),
        Some(ComputerUpdateCapability::OneClick),
    );
    let link = links.connect_with_hello(
        computer,
        frames,
        AccessCapabilities::SUPPORTED,
        Some("https://space.example".to_owned()),
        Some(report.clone()),
        ScreenDeclaration::default(),
        CHANNEL_VERSION,
        Some("conn-1".to_owned()),
        up_to_date_meta,
    );
    link.set_office_python(Some("/opt/office/bin/python".to_owned()));

    assert!(
        maint.is_closed(),
        "working connect closes superseded maintenance"
    );
    assert!(links.maintenance_link(computer).is_none());
    assert!(
        !links
            .state
            .lock()
            .unwrap()
            .last_rejection
            .contains_key(&computer)
    );
    assert!(
        links.tracked_update(computer).is_none(),
        "up-to-date working connect clears reconciled update trace"
    );
    assert_eq!(
        links.access_capabilities(computer),
        Some(AccessCapabilities::SUPPORTED)
    );
    assert_eq!(
        links.origin(computer).as_deref(),
        Some("https://space.example")
    );
    assert_eq!(links.read_isolation(computer), Some(report));
    assert_eq!(
        links.local_office_python(computer).as_deref(),
        Some("/opt/office/bin/python")
    );

    // clear_metadata atomically wipes all cached metadata + office_python.
    links.clear_metadata(computer);
    assert!(links.access_capabilities(computer).is_none());
    assert!(links.origin(computer).is_none());
    assert!(links.read_isolation(computer).is_none());
    assert!(links.local_office_python(computer).is_none());
    assert!(links.tracked_update(computer).is_none());
    assert!(
        !links
            .state
            .lock()
            .unwrap()
            .last_rejection
            .contains_key(&computer)
    );
}

#[test]
fn note_mcp_tools_updates_inventory_cache_and_cooldown_atomically() {
    use neha_computer::channel::{McpServerInfo, McpServerState, McpToolInfo};

    let (_links, _computer, link, _outgoing) = connected();
    link.set_mcp_servers(vec![McpServerInfo {
        name: "docs".to_owned(),
        state: McpServerState::Idle,
        tool_count: None,
    }]);
    let epoch = link.mcp.lock().unwrap().epoch;
    let tools = vec![McpToolInfo {
        name: "search".to_owned(),
        description: "Search docs.".to_owned(),
        input_schema: serde_json::json!({"type": "object"}),
        read_only_hint: Some(true),
        destructive_hint: false,
    }];

    // Seed a failure first so cooldown is active.
    link.note_mcp_tools(
        "docs",
        &Answer::McpTools {
            tools: Vec::new(),
            error: Some("cold start failed".to_owned()),
        },
        epoch,
        None,
    );
    assert!(link.mcp_discovery_in_cooldown("docs"));
    assert!(link.mcp_cached_tools("docs").is_none());
    assert_eq!(link.mcp_servers()[0].state, McpServerState::Failed);
    assert_eq!(link.mcp_servers()[0].tool_count, None);

    // A successful answer atomically populates the tool cache, clears the
    // cooldown, and transitions the server entry to Running with tool_count=1.
    link.note_mcp_tools(
        "docs",
        &Answer::McpTools {
            tools: tools.clone(),
            error: None,
        },
        epoch,
        None,
    );
    {
        let mcp = link.mcp.lock().unwrap();
        assert_eq!(mcp.tools.get("docs"), Some(&tools));
        assert!(!mcp.failed_at.contains_key("docs"));
        assert_eq!(mcp.servers[0].state, McpServerState::Running);
        assert_eq!(mcp.servers[0].tool_count, Some(1));
    }
}

#[tokio::test]
async fn mcp_cooldown_update_timeout_and_frame_timeout_follow_manual_clock() {
    let clock = Arc::new(neha::clock::ManualClock::default());
    let links = ComputerLinks::with_clock(Arc::clone(&clock) as Arc<dyn neha::clock::Clock>);
    let computer = Id::new();
    let (link, _outgoing) = connect_full(
        &links,
        computer,
        CHANNEL_VERSION,
        HelloMetadata {
            capabilities: vec![neha::computer::REMOTE_UPDATE_CAPABILITY.to_owned()],
            ..HelloMetadata::default()
        },
    );

    // MCP discovery failure cooldown follows ManualClock.
    link.set_mcp_servers(vec![neha_computer::channel::McpServerInfo {
        name: "docs".to_owned(),
        state: neha_computer::channel::McpServerState::Idle,
        tool_count: None,
    }]);
    link.mcp_note_discovery_failure("docs");
    assert!(link.mcp_discovery_in_cooldown("docs"));
    clock.advance(super::MCP_DISCOVERY_FAILURE_COOLDOWN - std::time::Duration::from_millis(1));
    assert!(link.mcp_discovery_in_cooldown("docs"));
    clock.advance(std::time::Duration::from_millis(1));
    assert!(!link.mcp_discovery_in_cooldown("docs"));

    // Tracked update reporting deadline follows ManualClock.
    links
        .dispatch_update(computer, apply_update_frame("upd-manual-clock"))
        .expect("update dispatched");
    assert_eq!(
        links.tracked_update(computer).unwrap().progress.stage,
        UpdateStage::Queued
    );
    clock.advance(UPDATE_REPORT_TIMEOUT - std::time::Duration::from_secs(1));
    assert_eq!(
        links.tracked_update(computer).unwrap().progress.stage,
        UpdateStage::Queued
    );
    clock.advance(std::time::Duration::from_secs(1));
    assert_eq!(
        links.tracked_update(computer).unwrap().progress.stage,
        UpdateStage::Failed
    );

    // Full writer queue hits FRAME_TIMEOUT when ManualClock advances.
    let (full_frames, _never_read) = mpsc::channel(1);
    full_frames
        .try_send(HostFrame::Cancel { id: 0 })
        .expect("fills the 1-slot queue");
    let full_link = links.connect(computer, full_frames, AccessCapabilities::SUPPORTED);
    let before = clock.registrations();
    let req = tokio::spawn({
        let full_link = Arc::clone(&full_link);
        async move { full_link.request(1, HostFrame::Cancel { id: 1 }).await }
    });
    clock.wait_for_registrations(before + 1).await;
    clock.advance(super::FRAME_TIMEOUT);
    assert!(matches!(req.await.unwrap(), Answer::Gone(_)));
    assert!(full_link.is_closed());
}
