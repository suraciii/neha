//! One real channel over a loopback socket: a disconnect must end the
//! Run-bound sessions, keep the background one, and the next connection
//! must announce the survivor before replaying what happened offline.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::{SinkExt as _, StreamExt as _};
use neha::record::ScreenGeometry;
use tokio_tungstenite::tungstenite::Message;

use crate::HeldInput;
use crate::resident::Runtimes;
use crate::screen_backend::{InjectCancel, InjectError, InjectOutcome};
use crate::{
    DesktopSettings, Desktops, DeviceFrame, HostFrame, ProcessManager, ProcessReply, ScreenError,
};
use neha_computer::channel::AccessFrame;
use neha_computer::channel::ControlEvent;
use neha_computer::channel::McpServerState;
use neha_computer::local::mcp::McpHost;

use super::super::test_support::config as test_config;

/// One start frame for a long-running session.
fn start(bot: &str, id: u64, run: &str, background: bool) -> HostFrame {
    HostFrame::ProcessStart {
        working_dir_fallback: false,
        id,
        bot: bot.to_owned(),
        bot_folder: None,
        ensure_shared: false,
        run: run.to_owned(),
        command: if background {
            "sleep 0.2; exit 5".to_owned()
        } else {
            "sleep 30".to_owned()
        },
        pty: false,
        working_dir: None,
        cwd: None,
        access: AccessFrame::default(),
        env: Vec::new(),
        secret_files: Vec::new(),
        wait_ms: 0,
        background,
        owner_key: background.then(|| "owner-1".to_owned()),
        label: background.then(|| "a background session".to_owned()),
        notify_on_exit: background,
        watch_idle_secs: None,
        watch_max_secs: None,
        max_ttl_secs: None,
        unwatched_idle_ttl_secs: None,

        workspace: None,
    }
}

/// Serves one channel with an explicit Workspace state and fixture inputs.
#[allow(clippy::too_many_arguments)]
async fn serve_with_state(
    config: &super::super::Config,
    stream: tokio::net::TcpStream,
    processes: Arc<ProcessManager>,
    worker: bool,
    local_control: bool,
    input: Option<Arc<dyn super::ScreenInput>>,
    desktops: Option<Arc<Desktops>>,
    mcp: Option<Arc<McpHost>>,
    hidden: Vec<PathBuf>,
    denied: Vec<PathBuf>,
    active_workspace: Arc<std::sync::RwLock<PathBuf>>,
    runtimes: Runtimes,
    workspace_store: Option<super::super::WorkspaceStore>,
) -> anyhow::Result<()> {
    let stream = tokio_tungstenite::MaybeTlsStream::Plain(stream);
    let socket = tokio_tungstenite::accept_async(stream)
        .await
        .expect("the test channel upgrades");
    let (stop, _) = tokio::sync::watch::channel(false);
    let workspace_history = Arc::new(Mutex::new(HashSet::new()));
    let mcp = mcp.unwrap_or_else(|| {
        Arc::new(McpHost::from_config(
            PathBuf::new(),
            neha_computer::local::mcp::McpConfig::default(),
        ))
    });
    super::serve_channel(super::ChannelDeps {
        config,
        hidden: &hidden,
        denied: &denied,
        worker,
        socket,
        runtimes,
        processes,
        local_apps: Arc::new(crate::screen_backend::LocalApps::default()),
        local_control,
        stop,
        machine: None,
        screen_input: input,
        desktops_override: desktops,
        mcp,
        active_workspace,
        workspace_history,
        workspace_store,
        work: Arc::new(super::super::work::WorkTracker::default()),
        space_channel_version: Some(super::CHANNEL_VERSION),
        timings: super::ChannelTimings::default(),
        computer_home: None,
        desktop_managed: false,
        desktop_inbound: None,
        desktop_power: super::DesktopPowerCell::default(),
    })
    .await
}

/// Opens one test channel with an explicit Workspace state and fixture
/// inputs, returning a client the caller keeps its handles through.
#[allow(clippy::too_many_arguments)]
async fn connect_with_state(
    processes: Arc<ProcessManager>,
    config: super::super::Config,
    worker: bool,
    local_control: bool,
    input: Option<Arc<dyn super::ScreenInput>>,
    desktops: Option<Arc<Desktops>>,
    mcp: Option<Arc<McpHost>>,
    hidden: Vec<PathBuf>,
    denied: Vec<PathBuf>,
    active_workspace: Arc<std::sync::RwLock<PathBuf>>,
    runtimes: Runtimes,
    workspace_store: Option<super::super::WorkspaceStore>,
) -> (
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>,
    tokio::task::JoinHandle<anyhow::Result<()>>,
) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("a listening socket");
    let address = listener.local_addr().expect("a bound address");
    let server_processes = Arc::clone(&processes);
    let server_config = config.clone();
    let server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.expect("a test connection");
        serve_with_state(
            &server_config,
            stream,
            server_processes,
            worker,
            local_control,
            input,
            desktops,
            mcp,
            hidden,
            denied,
            active_workspace,
            runtimes,
            workspace_store,
        )
        .await
    });
    let tcp = tokio::net::TcpStream::connect(address)
        .await
        .expect("the test client connects");
    let stream = tokio_tungstenite::MaybeTlsStream::Plain(tcp);
    let (client, _) = tokio_tungstenite::client_async("ws://localhost/socket", stream)
        .await
        .expect("the test client upgrades");
    (client, server)
}

/// Opens one client side of the test channel, on a fresh loopback
/// listener and with a manager the caller names.
async fn connect_with(
    processes: Arc<ProcessManager>,
    config: super::super::Config,
) -> (
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>,
    tokio::task::JoinHandle<anyhow::Result<()>>,
) {
    connect_with_worker(processes, config, true).await
}

/// Opens one client side of a test channel as a Hosted Worker or a Local
/// daemon.
async fn connect_with_worker(
    processes: Arc<ProcessManager>,
    config: super::super::Config,
    worker: bool,
) -> (
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>,
    tokio::task::JoinHandle<anyhow::Result<()>>,
) {
    connect_with_input(processes, config, worker, false, None, None).await
}

/// Opens one client side of a test channel with an optional scripted
/// screen input and Local control availability.
async fn connect_with_input(
    processes: Arc<ProcessManager>,
    config: super::super::Config,
    worker: bool,
    local_control: bool,
    input: Option<Arc<dyn super::ScreenInput>>,
    desktops: Option<Arc<Desktops>>,
) -> (
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>,
    tokio::task::JoinHandle<anyhow::Result<()>>,
) {
    connect_with_input_mcp(
        processes,
        config,
        worker,
        local_control,
        input,
        desktops,
        None,
    )
    .await
}

/// Opens one client side of a test channel with a supplied MCP host.
async fn connect_with_input_mcp(
    processes: Arc<ProcessManager>,
    config: super::super::Config,
    worker: bool,
    local_control: bool,
    input: Option<Arc<dyn super::ScreenInput>>,
    desktops: Option<Arc<Desktops>>,
    mcp: Option<Arc<McpHost>>,
) -> (
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>,
    tokio::task::JoinHandle<anyhow::Result<()>>,
) {
    let active_workspace = Arc::new(std::sync::RwLock::new(config.workspace.clone()));
    let runtimes: Runtimes = Arc::new(Mutex::new(HashMap::new()));
    connect_with_state(
        processes,
        config,
        worker,
        local_control,
        input,
        desktops,
        mcp,
        Vec::new(),
        Vec::new(),
        active_workspace,
        runtimes,
        None,
    )
    .await
}

/// Reads the frames a client expects, in order.
async fn next_device(
    client: &mut tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
) -> DeviceFrame {
    loop {
        let message = tokio::time::timeout(Duration::from_secs(10), client.next())
            .await
            .expect("a frame arrives")
            .expect("the channel stays open")
            .expect("the frame reads");
        if let Message::Text(text) = message {
            return serde_json::from_str(text.as_str()).expect("a device frame");
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_screen_size_request_is_acknowledged_after_it_applies_and_refused_locally() {
    let workspace_dir = tempfile::tempdir().expect("a temporary directory");
    let config = test_config(workspace_dir.path().to_path_buf());
    let processes = Arc::new(ProcessManager::with_scope("test-computer-screen-size"));
    let (mut worker, server) = connect_with(Arc::clone(&processes), config.clone()).await;
    let DeviceFrame::ProcessSync { .. } = next_device(&mut worker).await else {
        panic!("the first frame announces the background sessions");
    };

    // A Worker with no desktop running applies the tier for the next start
    // and then acknowledges the request.
    let request = HostFrame::SetScreenGeometry {
        id: 41,
        geometry: ScreenGeometry::Hd,
    };
    worker
        .send(Message::Text(
            serde_json::to_string(&request).unwrap().into(),
        ))
        .await
        .unwrap();
    assert_eq!(
        next_device(&mut worker).await,
        DeviceFrame::ScreenGeometryApplied {
            id: 41,
            error: None,
        },
        "the acknowledgement follows the applied tier"
    );
    drop(worker);
    let _ = tokio::time::timeout(Duration::from_secs(10), server)
        .await
        .expect("the channel ends")
        .expect("the channel task ends");

    // A Local daemon has no Hosted desktop to resize, so it refuses rather
    // than touching the host's display.
    let (mut local, local_server) =
        connect_with_worker(Arc::clone(&processes), config, false).await;
    let DeviceFrame::ProcessSync { .. } = next_device(&mut local).await else {
        panic!("the first frame announces the background sessions");
    };
    let request = HostFrame::SetScreenGeometry {
        id: 42,
        geometry: ScreenGeometry::Hd,
    };
    local
        .send(Message::Text(
            serde_json::to_string(&request).unwrap().into(),
        ))
        .await
        .unwrap();
    match next_device(&mut local).await {
        DeviceFrame::ScreenGeometryApplied {
            id: 42,
            error: Some(message),
        } => assert!(
            message.contains("only a Hosted Computer"),
            "the Local refusal names the reason: {message}"
        ),
        other => panic!("expected a refusal, got {other:?}"),
    }
    drop(local);
    let _ = tokio::time::timeout(Duration::from_secs(10), local_server)
        .await
        .expect("the channel ends")
        .expect("the channel task ends");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_disconnect_ends_run_bound_sessions_keeps_background_ones_and_announces_them_again() {
    let workspace_dir = tempfile::tempdir().expect("a temporary directory");
    let config = test_config(workspace_dir.path().to_path_buf());
    let processes = Arc::new(ProcessManager::with_scope("test-computer-boot"));
    let bot = neha::id::Id::new().to_string();
    let (mut client, server) = connect_with(Arc::clone(&processes), config.clone()).await;

    // The first frame of every connection is the synchronization list.
    let DeviceFrame::ProcessSync { sessions } = next_device(&mut client).await else {
        panic!("the first frame announces the background sessions");
    };
    assert!(sessions.is_empty());

    for (id, run, background) in [(1, "run-1", false), (2, "run-1", true)] {
        let frame = serde_json::to_string(&start(&bot, id, run, background)).expect("a frame");
        client
            .send(Message::Text(frame.into()))
            .await
            .expect("the start is sent");
        let answer = next_device(&mut client).await;
        let DeviceFrame::Result { output, .. } = answer else {
            panic!("the start failed: {answer:?}");
        };
        let reply: ProcessReply = serde_json::from_str(&output.text).expect("a reply");
        assert!(!reply.exited, "the session keeps running");
    }
    let background = processes.background_processes();
    assert_eq!(background.len(), 1);
    let background_id = background[0].session.clone();

    // The Space goes away: the channel ends, and with it the Run-bound
    // session, while the background one keeps running.
    drop(client);
    let _ = tokio::time::timeout(Duration::from_secs(10), server)
        .await
        .expect("the channel ends")
        .expect("the channel task ends");
    assert!(
        processes
            .list(neha_computer::local::ProcessOwner {
                bot: &bot,
                run: "run-1",
            })
            .await
            .sessions
            .is_empty(),
        "the Run-bound session died with the channel"
    );
    // The background command exits while no channel reads its events.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let ended = processes
            .background_processes()
            .first()
            .is_some_and(|session| session.exited);
        assert!(
            ended || tokio::time::Instant::now() < deadline,
            "the background session exits while offline"
        );
        if ended {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(processes.sync_sessions()[0].exit_code, Some(5));

    // A reconnect announces the survivor (metadata and cursors) before it
    // replays the exit event that happened while nothing was attached.
    // The reconnect reuses the same manager the daemon owns.
    let (mut client, server) = connect_with(Arc::clone(&processes), config.clone()).await;
    let DeviceFrame::ProcessSync { sessions } = next_device(&mut client).await else {
        panic!("the first frame announces the background sessions");
    };
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].session, background_id);
    assert_eq!(sessions[0].owner_key, "owner-1");
    assert!(!sessions[0].running);
    assert_eq!(sessions[0].exit_code, Some(5));
    assert!(
        sessions[0].has_pending_exit_event,
        "the sync promises the exit it is about to replay"
    );
    // The offline queue keeps background exits only: the Run-bound
    // session's tree was ended by the disconnect, but its notice has no
    // reader on the next connection, so the background session's own exit
    // is what the replay must carry.
    let mut replayed = None;
    for _ in 0..4 {
        let DeviceFrame::ProcessEnded {
            session,
            owner_key,
            exit_code,
            ..
        } = next_device(&mut client).await
        else {
            panic!("the offline exit event is replayed");
        };
        if session == background_id {
            replayed = Some((owner_key, exit_code));
            break;
        }
    }
    let (owner_key, exit_code) = replayed.expect("the background session's exit is replayed");
    assert_eq!(owner_key.as_deref(), Some("owner-1"));
    assert_eq!(exit_code, Some(5));

    drop(client);
    let _ = tokio::time::timeout(Duration::from_secs(10), server)
        .await
        .expect("the second channel ends")
        .expect("the second channel task ends");
    assert_eq!(processes.shutdown_and_wait().await, 0);
}

/// A teardown that landed before the forwarding task's first poll must
/// still requeue the events it finds; otherwise a dying socket's live
/// answer queue swallows them and the reconnect never sees the watch.
#[tokio::test(flavor = "multi_thread")]
async fn a_forwarder_stopped_before_its_first_poll_requeues_events() {
    let workspace = tempfile::tempdir().expect("a temporary directory");
    let runtime =
        neha_computer::local::LocalRuntime::new(workspace.path()).expect("a managed runtime");
    let processes = Arc::new(ProcessManager::with_scope("test-computer-boot"));
    let bot = neha::id::Id::new().to_string();
    let events = processes.attach_events();
    processes
        .start_now(
            &runtime,
            neha_computer::local::ProcessStartRequest {
                bot: &bot,
                run: "run-1",
                command: "sleep 5",
                cwd: None,
                pty: false,
                wait: Duration::ZERO,
                env: &[],
                secret_files: &[],
                background: true,
                owner_key: Some("owner-1"),
                label: Some("watch target"),
                notify_on_exit: true,
                watch: Some(neha_computer::local::WatchRequest {
                    idle: Duration::from_millis(20),
                    max_wait: Duration::from_millis(40),
                }),
                max_ttl: None,
                unwatched_idle_ttl: None,
            },
        )
        .await
        .expect("the session starts");
    tokio::time::sleep(Duration::from_millis(200)).await;

    // The answer queue is alive, but the channel was already stopped. The
    // event must not enter that queue.
    let (answers, mut frames) = tokio::sync::mpsc::channel(8);
    let (stop, _stop_receiver) = tokio::sync::watch::channel(true);
    let forwarder = super::spawn_event_forwarder(
        events,
        Arc::clone(&processes),
        answers,
        Arc::new(std::sync::atomic::AtomicUsize::new(0)),
        stop,
    );
    tokio::time::timeout(Duration::from_secs(10), forwarder)
        .await
        .expect("the forwarder ends")
        .expect("the forwarder task ends");
    assert!(
        frames.try_recv().is_err(),
        "an event never reaches a channel that already stopped"
    );

    let mut replay = processes.attach_events();
    let event = tokio::time::timeout(Duration::from_secs(10), replay.recv())
        .await
        .expect("the requeued event arrives")
        .expect("the replay channel is open");
    assert!(
        matches!(event, neha_computer::local::SessionEvent::WatchFired(_)),
        "the fired watch is replayed: {event:?}"
    );
    assert_eq!(processes.shutdown_and_wait().await, 0);
}

/// A channel whose answer queue breaks must hand the events it already
/// took back to the manager: a reconnect replays the fired watch and the
/// exit instead of losing them with the socket.
#[tokio::test(flavor = "multi_thread")]
async fn a_broken_answer_queue_keeps_the_events_for_the_next_connection() {
    let workspace = tempfile::tempdir().expect("a temporary directory");
    let runtime =
        neha_computer::local::LocalRuntime::new(workspace.path()).expect("a managed runtime");
    let processes = Arc::new(ProcessManager::with_scope("test-computer-boot"));
    let bot = neha::id::Id::new().to_string();
    // A channel attaches, and its answer queue is already gone: every
    // forwarded frame fails.
    let events = processes.attach_events();
    let (answers, receiver) = tokio::sync::mpsc::channel(8);
    drop(receiver);
    let (stop, _stop_receiver) = tokio::sync::watch::channel(false);
    let forwarder = super::spawn_event_forwarder(
        events,
        Arc::clone(&processes),
        answers,
        Arc::new(std::sync::atomic::AtomicUsize::new(0)),
        stop,
    );
    // A watch fires while the process keeps running, then the process
    // exits; both events must survive the broken channel. Gate the exit
    // behind a marker file created only after the forwarder exits on the
    // fired watch, so the exit can never overtake the watch under load.
    let gate = workspace.path().join("exit-now");
    let command = format!("while [ ! -f '{}' ]; do sleep 0.01; done", gate.display());
    let started = processes
        .start_now(
            &runtime,
            neha_computer::local::ProcessStartRequest {
                bot: &bot,
                run: "run-1",
                command: &command,
                cwd: None,
                pty: false,
                wait: Duration::ZERO,
                env: &[],
                secret_files: &[],
                background: true,
                owner_key: Some("owner-1"),
                label: None,
                notify_on_exit: true,
                watch: Some(neha_computer::local::WatchRequest {
                    idle: Duration::from_millis(50),
                    max_wait: Duration::from_millis(100),
                }),
                max_ttl: None,
                unwatched_idle_ttl: None,
            },
        )
        .await
        .expect("the session starts");
    tokio::time::timeout(Duration::from_secs(10), forwarder)
        .await
        .expect("the forwarder gives up on the broken queue")
        .expect("the forwarder task ends");
    // Now release the process so it exits while offline: that event waits too.
    std::fs::write(&gate, b"go").expect("the exit gate file");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while !processes
        .background_processes()
        .iter()
        .any(|info| info.session == started.session && info.exited)
    {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the session exits while offline"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    // The next connection learns that the exit it must wait for follows.
    assert!(
        processes.sync_sessions()[0].has_pending_exit_event,
        "the buffered exit is announced"
    );
    // Reconnecting replays both events: the watch first, then the exit.
    let mut replayed = processes.attach_events();
    let mut kinds = Vec::new();
    for _ in 0..2 {
        let event = tokio::time::timeout(Duration::from_secs(10), replayed.recv())
            .await
            .expect("a buffered event replays")
            .expect("the channel stays open");
        kinds.push(match event {
            neha_computer::local::SessionEvent::Ended(_) => "ended",
            neha_computer::local::SessionEvent::WatchFired(_) => "watch",
        });
    }
    assert!(
        kinds.contains(&"watch"),
        "the fired watch survived: {kinds:?}"
    );
    assert!(kinds.contains(&"ended"), "the exit survived: {kinds:?}");
    assert_eq!(processes.shutdown_and_wait().await, 0);
}

/// A scripted screen input: text types one character at a time and waits
/// for a permit after each one, so a test controls exactly how long a
/// submission is in flight.
struct ScriptedInput {
    typed: Mutex<Vec<char>>,
    received: Mutex<Vec<ControlEvent>>,
    released: Mutex<Vec<ControlEvent>>,
    progress: tokio::sync::mpsc::UnboundedSender<char>,
    permits: Mutex<tokio::sync::mpsc::UnboundedReceiver<()>>,
    received_notice: tokio::sync::mpsc::UnboundedSender<ControlEvent>,
    released_notice: tokio::sync::mpsc::UnboundedSender<Vec<ControlEvent>>,
    failure: Mutex<Option<InjectError>>,
}

impl super::ScreenInput for ScriptedInput {
    fn inject(
        &self,
        _bot: &str,
        event: &ControlEvent,
        cancel: &InjectCancel,
    ) -> Result<InjectOutcome, InjectError> {
        if let Some(failure) = self.failure.lock().unwrap().take() {
            return Err(failure);
        }
        if let ControlEvent::Text { text } = event {
            let mut typed_any = false;
            for character in text.chars() {
                if cancel.is_cancelled() {
                    break;
                }
                self.typed.lock().unwrap().push(character);
                typed_any = true;
                let _ = self.progress.send(character);
                if self.permits.lock().unwrap().blocking_recv().is_none() {
                    break;
                }
            }
            return Ok(if typed_any || !cancel.is_cancelled() {
                InjectOutcome::Applied
            } else {
                InjectOutcome::Cancelled
            });
        }
        self.received.lock().unwrap().push(event.clone());
        let _ = self.received_notice.send(event.clone());
        Ok(InjectOutcome::Applied)
    }

    fn release(&self, _bot: &str, held: &mut HeldInput) -> Vec<ControlEvent> {
        let releases = held.releases();
        self.released.lock().unwrap().extend(releases.clone());
        let _ = self.released_notice.send(releases.clone());
        releases
    }
}

/// Sends one host frame on a test channel client.
async fn send_host(
    client: &mut tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
    frame: &HostFrame,
) {
    client
        .send(Message::Text(serde_json::to_string(frame).unwrap().into()))
        .await
        .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn slow_text_does_not_hold_ping_and_control_release_aborts_the_rest() {
    let workspace_dir = tempfile::tempdir().expect("a temporary directory");
    let config = test_config(workspace_dir.path().to_path_buf());
    let processes = Arc::new(ProcessManager::with_scope("test-computer-slow-input"));
    let (progress_tx, mut progress_rx) = tokio::sync::mpsc::unbounded_channel::<char>();
    let (permit_tx, permit_rx) = tokio::sync::mpsc::unbounded_channel::<()>();
    let (received_tx, _received_rx) = tokio::sync::mpsc::unbounded_channel::<ControlEvent>();
    let (released_tx, mut released_rx) =
        tokio::sync::mpsc::unbounded_channel::<Vec<ControlEvent>>();
    let input = Arc::new(ScriptedInput {
        typed: Mutex::new(Vec::new()),
        received: Mutex::new(Vec::new()),
        released: Mutex::new(Vec::new()),
        progress: progress_tx,
        permits: Mutex::new(permit_rx),
        received_notice: received_tx,
        released_notice: released_tx,
        failure: Mutex::new(None),
    });
    let (mut client, server) = connect_with_input(
        Arc::clone(&processes),
        config,
        false,
        true,
        Some(input.clone()),
        None,
    )
    .await;
    let DeviceFrame::ProcessSync { .. } = next_device(&mut client).await else {
        panic!("the first frame announces the background sessions");
    };
    for frame in [
        HostFrame::ControlMode {
            session: "s1".to_owned(),
            bot: "bot-1".to_owned(),
            controlled: true,
            held: true,
            generation: 1,
        },
        HostFrame::Control {
            session: "s1".to_owned(),
            bot: "bot-1".to_owned(),
            event: ControlEvent::Key {
                keysym: 0x41,
                pressed: true,
            },
        },
        HostFrame::Control {
            session: "s1".to_owned(),
            bot: "bot-1".to_owned(),
            event: ControlEvent::Text {
                text: "abcdefgh".to_owned(),
            },
        },
    ] {
        send_host(&mut client, &frame).await;
    }
    // The first character is typed; the scripted loop now waits for a
    // permit before the second.
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(5), progress_rx.recv())
            .await
            .expect("a character types"),
        Some('a')
    );
    // Ping is answered by the reader while the submission is still in
    // flight on the blocking worker.
    send_host(&mut client, &HostFrame::Ping).await;
    let pong = tokio::time::timeout(Duration::from_secs(2), next_device(&mut client))
        .await
        .expect("Ping is answered while text is still typing");
    assert_eq!(pong, DeviceFrame::Pong);
    assert_eq!(
        input.typed.lock().unwrap().as_slice(),
        &['a'],
        "the text is still paused while Ping was answered"
    );

    // Release control. A Ping round-trip after the notice proves the
    // reader already cancelled the session before the scripted loop is
    // woken; it must stop instead of typing the rest.
    send_host(
        &mut client,
        &HostFrame::ControlMode {
            session: "s1".to_owned(),
            bot: "bot-1".to_owned(),
            controlled: false,
            held: false,
            generation: 2,
        },
    )
    .await;
    send_host(&mut client, &HostFrame::Ping).await;
    assert_eq!(next_device(&mut client).await, DeviceFrame::Pong);
    permit_tx.send(()).expect("the typing loop is woken");
    let released = tokio::time::timeout(Duration::from_secs(5), released_rx.recv())
        .await
        .expect("the held key is released")
        .expect("the release arrives");
    assert_eq!(
        released,
        [ControlEvent::Key {
            keysym: 0x41,
            pressed: false,
        }]
    );
    assert_eq!(
        input.typed.lock().unwrap().as_slice(),
        &['a'],
        "no character typed after control ended"
    );

    // The route ended: a later control event is not injected.
    let before = input.received.lock().unwrap().len();
    send_host(
        &mut client,
        &HostFrame::Control {
            session: "s1".to_owned(),
            bot: "bot-1".to_owned(),
            event: ControlEvent::Pointer { x: 1, y: 1 },
        },
    )
    .await;
    send_host(&mut client, &HostFrame::Ping).await;
    assert_eq!(next_device(&mut client).await, DeviceFrame::Pong);
    assert_eq!(
        input.received.lock().unwrap().len(),
        before,
        "a released session injects nothing more"
    );
    drop(client);
    let _ = tokio::time::timeout(Duration::from_secs(10), server)
        .await
        .expect("the channel ends")
        .expect("the channel task ends");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unsupported_event_keeps_the_route_while_a_protected_target_releases_held_input() {
    let workspace_dir = tempfile::tempdir().expect("a temporary directory");
    let config = test_config(workspace_dir.path().to_path_buf());
    let processes = Arc::new(ProcessManager::with_scope("test-computer-protected-input"));
    let (progress_tx, _progress_rx) = tokio::sync::mpsc::unbounded_channel::<char>();
    let (_permit_tx, permit_rx) = tokio::sync::mpsc::unbounded_channel::<()>();
    let (received_tx, mut received_rx) = tokio::sync::mpsc::unbounded_channel::<ControlEvent>();
    let (released_tx, mut released_rx) =
        tokio::sync::mpsc::unbounded_channel::<Vec<ControlEvent>>();
    let input = Arc::new(ScriptedInput {
        typed: Mutex::new(Vec::new()),
        received: Mutex::new(Vec::new()),
        released: Mutex::new(Vec::new()),
        progress: progress_tx,
        permits: Mutex::new(permit_rx),
        received_notice: received_tx,
        released_notice: released_tx,
        failure: Mutex::new(None),
    });
    let (mut client, server) =
        connect_with_input(processes, config, false, true, Some(input.clone()), None).await;
    let DeviceFrame::ProcessSync { .. } = next_device(&mut client).await else {
        panic!("the first frame announces the background sessions");
    };
    send_host(
        &mut client,
        &HostFrame::ControlMode {
            session: "s1".to_owned(),
            bot: "bot-1".to_owned(),
            controlled: true,
            held: true,
            generation: 1,
        },
    )
    .await;
    send_host(&mut client, &HostFrame::Ping).await;
    assert_eq!(next_device(&mut client).await, DeviceFrame::Pong);

    // One unsupported event is rejected without ending the session.
    *input.failure.lock().unwrap() = Some(InjectError::Unsupported(
        "the display's keyboard map does not support this text".to_owned(),
    ));
    send_host(
        &mut client,
        &HostFrame::Control {
            session: "s1".to_owned(),
            bot: "bot-1".to_owned(),
            event: ControlEvent::Text {
                text: "你好".to_owned(),
            },
        },
    )
    .await;
    match next_device(&mut client).await {
        DeviceFrame::ControlRejected { session, reason } => {
            assert_eq!(session, "s1");
            assert_eq!(
                reason,
                "the display's keyboard map does not support this text"
            );
        }
        other => panic!("expected a rejected event, got {other:?}"),
    }

    // A key press reaches the desktop and is recorded as held.
    send_host(
        &mut client,
        &HostFrame::Control {
            session: "s1".to_owned(),
            bot: "bot-1".to_owned(),
            event: ControlEvent::Key {
                keysym: 0x41,
                pressed: true,
            },
        },
    )
    .await;
    let injected = tokio::time::timeout(Duration::from_secs(5), received_rx.recv())
        .await
        .expect("the key is injected")
        .expect("the event is reported");
    assert_eq!(
        injected,
        ControlEvent::Key {
            keysym: 0x41,
            pressed: true,
        }
    );

    // A protected target ends the route, releases the held key, and tells
    // the Space.
    *input.failure.lock().unwrap() = Some(InjectError::Protected(
        "the input target does not identify its owning process".to_owned(),
    ));
    send_host(
        &mut client,
        &HostFrame::Control {
            session: "s1".to_owned(),
            bot: "bot-1".to_owned(),
            event: ControlEvent::Pointer { x: 5, y: 5 },
        },
    )
    .await;
    match next_device(&mut client).await {
        DeviceFrame::ScreenFailed { session, reason } => {
            assert_eq!(session, "s1");
            assert!(reason.contains("owning process"), "{reason}");
        }
        other => panic!("expected a screen failure, got {other:?}"),
    }
    let released = tokio::time::timeout(Duration::from_secs(5), released_rx.recv())
        .await
        .expect("the held key is released")
        .expect("the release arrives");
    assert_eq!(
        released,
        [ControlEvent::Key {
            keysym: 0x41,
            pressed: false,
        }]
    );

    // The ended route injects nothing further.
    let before = input.received.lock().unwrap().len();
    send_host(
        &mut client,
        &HostFrame::Control {
            session: "s1".to_owned(),
            bot: "bot-1".to_owned(),
            event: ControlEvent::Pointer { x: 6, y: 6 },
        },
    )
    .await;
    send_host(&mut client, &HostFrame::Ping).await;
    assert_eq!(next_device(&mut client).await, DeviceFrame::Pong);
    assert_eq!(input.received.lock().unwrap().len(), before);
    drop(client);
    let _ = tokio::time::timeout(Duration::from_secs(10), server)
        .await
        .expect("the channel ends")
        .expect("the channel task ends");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_resize_refusal_reaches_the_space_before_the_channel_closes() {
    use std::os::unix::fs::PermissionsExt as _;

    let root = tempfile::tempdir().expect("a temporary root");
    let idle = root.path().join("idle.sh");
    std::fs::write(&idle, "#!/bin/sh\nsleep 60\n").expect("the script is written");
    std::fs::set_permissions(&idle, std::fs::Permissions::from_mode(0o755))
        .expect("the script is executable");
    let displays = crate::screen::tests::TestDisplays::new(2);
    let desktops = Arc::new(
        Desktops::new_with_ready(
            root.path(),
            DesktopSettings {
                server: idle.to_string_lossy().into_owned(),
                window_manager: idle.to_string_lossy().into_owned(),
                browser: idle.to_string_lossy().into_owned(),
                ibus: None,
                displays: displays.range(),
                ready_limit: Duration::from_millis(300),
                ..DesktopSettings::default()
            },
            Arc::new(|_, _| true),
        )
        .with_resize_for_test(|_, _, _| {
            Err(ScreenError::ResizeUncertain(
                "the X server refused and could not be restored".to_owned(),
            ))
        }),
    );
    desktops.ensure("bot-1").await.expect("the desktop starts");
    let config = test_config(root.path().join("workspace"));
    std::fs::create_dir_all(&config.workspace).expect("the workspace exists");
    let processes = Arc::new(ProcessManager::with_scope("test-computer-resize-flush"));
    let (mut client, server) = connect_with_input(
        processes,
        config,
        true,
        false,
        None,
        Some(Arc::clone(&desktops)),
    )
    .await;
    let DeviceFrame::ProcessSync { .. } = next_device(&mut client).await else {
        panic!("the first frame announces the background sessions");
    };
    send_host(
        &mut client,
        &HostFrame::SetScreenGeometry {
            id: 7,
            geometry: ScreenGeometry::Hd,
        },
    )
    .await;
    match next_device(&mut client).await {
        DeviceFrame::ScreenGeometryApplied { id, error } => {
            assert_eq!(id, 7);
            let error = error.expect("the refusal carries its reason");
            assert!(error.contains("could not be restored"), "{error}");
        }
        other => panic!("expected the flushed refusal, got {other:?}"),
    }
    // The answer was flushed before the reader closed the channel, so the
    // Space reads the real refusal instead of a dropped connection.
    let outcome = tokio::time::timeout(Duration::from_secs(10), server)
        .await
        .expect("the channel ends after flushing")
        .expect("the channel task ends");
    let error = outcome.expect_err("the failed resize restarts the channel");
    assert!(
        error.to_string().contains("screen size change failed"),
        "the control worker's failure must not be masked by the channel stop: {error}"
    );
    desktops.shutdown().await;
}

/// A screen action must wait for the geometry change the Space sent on
/// reconnect: the action worker never runs ahead of the control worker.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_restated_screen_size_applies_before_the_next_action() {
    use std::os::unix::fs::PermissionsExt as _;

    let root = tempfile::tempdir().expect("a temporary root");
    let idle = root.path().join("idle.sh");
    std::fs::write(&idle, "#!/bin/sh\nsleep 60\n").expect("the script is written");
    std::fs::set_permissions(&idle, std::fs::Permissions::from_mode(0o755))
        .expect("the script is executable");
    let displays = crate::screen::tests::TestDisplays::new(2);
    let gate = Arc::new((Mutex::new((false, false)), std::sync::Condvar::new()));
    let resize_gate = Arc::clone(&gate);
    let desktops = Arc::new(
        Desktops::new_with_ready(
            root.path(),
            DesktopSettings {
                server: idle.to_string_lossy().into_owned(),
                window_manager: idle.to_string_lossy().into_owned(),
                browser: idle.to_string_lossy().into_owned(),
                ibus: None,
                displays: displays.range(),
                ready_limit: Duration::from_millis(300),
                ..DesktopSettings::default()
            },
            Arc::new(|_, _| true),
        )
        .with_resize_for_test(move |_, _, _| {
            let (lock, condvar) = &*resize_gate;
            let mut state = lock.lock().expect("the resize gate lock");
            state.0 = true;
            condvar.notify_all();
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            while !state.1 {
                let remaining = deadline.saturating_duration_since(std::time::Instant::now());
                if remaining.is_zero() {
                    break;
                }
                state = condvar
                    .wait_timeout(state, remaining)
                    .expect("the resize gate wait")
                    .0;
            }
            Ok(())
        }),
    );
    desktops.ensure("bot-1").await.expect("the desktop starts");
    let config = test_config(root.path().join("workspace"));
    let bot = neha::id::Id::new().to_string();
    let folder = config.workspace.join(&bot);
    std::fs::create_dir_all(&folder).expect("the bot folder exists");
    std::fs::write(folder.join("marker.txt"), "marker").expect("the marker is written");
    let processes = Arc::new(ProcessManager::with_scope("test-computer-resize-barrier"));
    let (mut client, server) = connect_with_input(
        processes,
        config,
        true,
        false,
        None,
        Some(Arc::clone(&desktops)),
    )
    .await;
    let DeviceFrame::ProcessSync { .. } = next_device(&mut client).await else {
        panic!("the first frame announces the background sessions");
    };
    send_host(
        &mut client,
        &HostFrame::ScreenGeometry {
            geometry: ScreenGeometry::Hd,
        },
    )
    .await;
    send_host(
        &mut client,
        &HostFrame::Read {
            id: 5,
            bot,
            bot_folder: None,
            path: "marker.txt".to_owned(),
            working_dir: None,
            working_dir_fallback: false,
            access: AccessFrame::default(),

            workspace: None,
        },
    )
    .await;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let entered = {
            let (lock, _) = &*gate;
            lock.lock().expect("the resize gate lock").0
        };
        if entered {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the control worker entered the resize"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    // While the resize is blocked the action must not run.
    let early = tokio::time::timeout(Duration::from_millis(200), next_device(&mut client)).await;
    assert!(
        early.is_err(),
        "the action answered before the restated screen size applied"
    );
    {
        let (lock, condvar) = &*gate;
        lock.lock().expect("the resize gate lock").1 = true;
        condvar.notify_all();
    }
    match next_device(&mut client).await {
        DeviceFrame::Bytes { id, bytes } => {
            assert_eq!(id, 5);
            assert_eq!(
                super::decode_bytes(&bytes).expect("the file bytes decode"),
                b"marker"
            );
        }
        other => panic!("expected the read result, got {other:?}"),
    }
    drop(client);
    let _ = tokio::time::timeout(Duration::from_secs(10), server)
        .await
        .expect("the channel ends")
        .expect("the channel task ends");
    desktops.shutdown().await;
}

/// A failed reconnect resize ends the channel with the control worker's
/// real error instead of the stop the failure caused.
#[tokio::test(flavor = "multi_thread")]
async fn a_failed_restated_screen_size_reports_its_own_error() {
    use std::os::unix::fs::PermissionsExt as _;

    let root = tempfile::tempdir().expect("a temporary root");
    let idle = root.path().join("idle.sh");
    std::fs::write(&idle, "#!/bin/sh\nsleep 60\n").expect("the script is written");
    std::fs::set_permissions(&idle, std::fs::Permissions::from_mode(0o755))
        .expect("the script is executable");
    let displays = crate::screen::tests::TestDisplays::new(2);
    let desktops = Arc::new(
        Desktops::new_with_ready(
            root.path(),
            DesktopSettings {
                server: idle.to_string_lossy().into_owned(),
                window_manager: idle.to_string_lossy().into_owned(),
                browser: idle.to_string_lossy().into_owned(),
                ibus: None,
                displays: displays.range(),
                ready_limit: Duration::from_millis(300),
                ..DesktopSettings::default()
            },
            Arc::new(|_, _| true),
        )
        .with_resize_for_test(|_, _, _| {
            Err(ScreenError::Resize("the X server refused it".to_owned()))
        }),
    );
    desktops.ensure("bot-1").await.expect("the desktop starts");
    let config = test_config(root.path().join("workspace"));
    std::fs::create_dir_all(&config.workspace).expect("the workspace exists");
    let processes = Arc::new(ProcessManager::with_scope("test-computer-resize-reconnect"));
    let (mut client, server) = connect_with_input(
        processes,
        config,
        true,
        false,
        None,
        Some(Arc::clone(&desktops)),
    )
    .await;
    let DeviceFrame::ProcessSync { .. } = next_device(&mut client).await else {
        panic!("the first frame announces the background sessions");
    };
    send_host(
        &mut client,
        &HostFrame::ScreenGeometry {
            geometry: ScreenGeometry::Hd,
        },
    )
    .await;
    let outcome = tokio::time::timeout(Duration::from_secs(10), server)
        .await
        .expect("the channel ends")
        .expect("the channel task ends");
    let error = outcome.expect_err("the failed resize restarts the channel");
    assert!(
        error
            .to_string()
            .contains("could not be applied on reconnect"),
        "the control worker's failure must not be masked by the channel stop: {error}"
    );
    desktops.shutdown().await;
}
#[tokio::test(flavor = "multi_thread")]
async fn a_disconnect_stops_computer_mcp_tasks_and_their_servers() {
    #[allow(unsafe_code)]
    fn dead(pid: i32) -> bool {
        // SAFETY: signal 0 checks whether the pid exists without sending
        // a signal; a negative answer is the expected ESRCH after kill.
        unsafe { libc::kill(pid, 0) != 0 }
    }

    let directory = tempfile::tempdir().unwrap();
    let script = directory.path().join("fake_mcp.py");
    std::fs::write(
            &script,
            r#"import json, os, sys, time
pid_file = os.environ.get("FAKE_PID_FILE")
def write_atomic(path, text):
    tmp = f"{path}.tmp.{os.getpid()}"
    with open(tmp, "w") as handle:
        handle.write(text)
    os.replace(tmp, path)
if pid_file:
    write_atomic(pid_file, str(os.getpid()))
marker = os.environ.get("FAKE_MARKER_FILE")
def send(message):
    sys.stdout.write(json.dumps(message) + "\n")
    sys.stdout.flush()
for line in sys.stdin:
    line = line.strip()
    if not line: continue
    message = json.loads(line)
    method = message.get("method")
    mid = message.get("id")
    if method == "initialize":
        send({"jsonrpc": "2.0", "id": mid, "result": {"protocolVersion": "2025-06-18", "capabilities": {"tools": {}}, "serverInfo": {"name": "fake", "version": "0.1"}}})
    elif method == "tools/list":
        send({"jsonrpc": "2.0", "id": mid, "result": {"tools": [{"name": "slow", "description": "Wait.", "inputSchema": {"type": "object"}}]}})
    elif method == "tools/call":
        if marker:
            write_atomic(marker, str(os.getpid()))
        time.sleep(30)
        send({"jsonrpc": "2.0", "id": mid, "result": {"content": [], "isError": False}})
"#,
        )
        .unwrap();
    let mut env = std::collections::BTreeMap::new();
    env.insert(
        "FAKE_PID_FILE".to_owned(),
        directory.path().join("pid").to_string_lossy().into_owned(),
    );
    env.insert(
        "FAKE_MARKER_FILE".to_owned(),
        directory
            .path()
            .join("marker")
            .to_string_lossy()
            .into_owned(),
    );
    let host = Arc::new(McpHost::from_config(
        directory.path(),
        neha_computer::local::mcp::McpConfig {
            servers: std::collections::BTreeMap::from([(
                "fake".to_owned(),
                neha_computer::local::mcp::ServerConfig {
                    command: "python3".to_owned(),
                    args: vec![script.to_string_lossy().into_owned()],
                    env,
                    cwd: None,
                    idle_timeout_secs: Some(60),
                    startup_timeout_secs: None,
                    call_timeout_secs: None,
                },
            )]),
        },
    ));
    let config = test_config(directory.path().join("workspace"));
    std::fs::create_dir_all(&config.workspace).unwrap();
    let processes = Arc::new(ProcessManager::with_scope("test-computer-mcp-disconnect"));
    let (mut client, server) = connect_with_input_mcp(
        Arc::clone(&processes),
        config,
        false,
        false,
        None,
        None,
        Some(Arc::clone(&host)),
    )
    .await;
    let DeviceFrame::ProcessSync { .. } = next_device(&mut client).await else {
        panic!("the first frame announces the background sessions");
    };
    let call = HostFrame::McpCall {
        id: 77,
        bot: "b1".to_owned(),
        server: "fake".to_owned(),
        tool: "slow".to_owned(),
        arguments: serde_json::json!({}),
    };
    client
        .send(Message::Text(serde_json::to_string(&call).unwrap().into()))
        .await
        .unwrap();
    let marker = directory.path().join("marker");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    let pid: i32 = loop {
        if let Ok(raw) = std::fs::read_to_string(&marker)
            && let Ok(pid) = raw.trim().parse::<i32>()
        {
            break pid;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the MCP call reached its server and wrote a valid pid"
        );
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    };
    drop(client);
    let _ = tokio::time::timeout(std::time::Duration::from_secs(10), server)
        .await
        .expect("the channel ends")
        .expect("the channel task ends");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    while !dead(pid) && std::time::Instant::now() < deadline {
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert!(dead(pid), "the MCP server process stopped with the channel");
    assert_eq!(host.servers()[0].state, McpServerState::Idle);
    let error = host
        .call(78, "fake", "slow", serde_json::json!({}))
        .await
        .unwrap_err();
    assert!(error.contains("shutting down"), "{error}");
    let (spawned, reaped) = host.task_counts_for_test();
    assert_eq!(spawned, 1);
    assert_eq!(reaped, spawned, "the aborted MCP task was reclaimed");
}

#[tokio::test(flavor = "multi_thread")]
async fn many_computer_mcp_requests_are_reaped_on_a_long_connection() {
    let directory = tempfile::tempdir().unwrap();
    let script = directory.path().join("fake_list.py");
    std::fs::write(
            &script,
            r#"import json, sys
for line in sys.stdin:
    line = line.strip()
    if not line: continue
    message = json.loads(line)
    method = message.get("method")
    mid = message.get("id")
    if method == "initialize":
        print(json.dumps({"jsonrpc": "2.0", "id": mid, "result": {"protocolVersion": "2025-06-18", "capabilities": {"tools": {}}, "serverInfo": {"name": "fake", "version": "0.1"}}}), flush=True)
    elif method == "tools/list":
        print(json.dumps({"jsonrpc": "2.0", "id": mid, "result": {"tools": [{"name": "echo", "description": "Echo.", "inputSchema": {"type": "object"}}]}}), flush=True)
"#,
        )
        .unwrap();
    let host = Arc::new(McpHost::from_config(
        directory.path(),
        neha_computer::local::mcp::McpConfig {
            servers: std::collections::BTreeMap::from([(
                "fake".to_owned(),
                neha_computer::local::mcp::ServerConfig {
                    command: "python3".to_owned(),
                    args: vec![script.to_string_lossy().into_owned()],
                    env: std::collections::BTreeMap::new(),
                    cwd: None,
                    idle_timeout_secs: Some(60),
                    startup_timeout_secs: None,
                    call_timeout_secs: None,
                },
            )]),
        },
    ));
    let config = test_config(directory.path().join("workspace"));
    std::fs::create_dir_all(&config.workspace).unwrap();
    let processes = Arc::new(ProcessManager::with_scope("test-computer-mcp-reap"));
    let (mut client, server) = connect_with_input_mcp(
        Arc::clone(&processes),
        config,
        false,
        false,
        None,
        None,
        Some(Arc::clone(&host)),
    )
    .await;
    let DeviceFrame::ProcessSync { .. } = next_device(&mut client).await else {
        panic!("the first frame announces the background sessions");
    };
    const REQUESTS: u64 = 20;
    for index in 0..REQUESTS {
        let id = 100 + index;
        let request = HostFrame::McpList {
            id,
            server: "fake".to_owned(),
            refresh: false,
        };
        client
            .send(Message::Text(
                serde_json::to_string(&request).unwrap().into(),
            ))
            .await
            .unwrap();
        let DeviceFrame::McpTools {
            id: answered,
            server: answered_server,
            tools: Some(tools),
            error,
        } = next_device(&mut client).await
        else {
            panic!("expected the tool list for request {id}");
        };
        assert_eq!(answered, id);
        assert_eq!(answered_server, "fake");
        assert!(error.is_none());
        assert_eq!(tools.len(), 1);
    }
    // Give the reader a bounded chance to run its join_next branch; the
    // request tasks have already answered, so no I/O wait is involved.
    let (spawned, reaped) = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            let counts = host.task_counts_for_test();
            if counts.0 >= REQUESTS as usize && counts.0 == counts.1 {
                return counts;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("completed MCP tasks are reaped while the connection stays open");
    assert_eq!(spawned, REQUESTS as usize);
    assert_eq!(
        reaped, spawned,
        "no completed task handle stays in the JoinSet"
    );
    drop(client);
    let _ = tokio::time::timeout(std::time::Duration::from_secs(10), server)
        .await
        .expect("the channel ends")
        .expect("the channel task ends");
    let (spawned, reaped) = host.task_counts_for_test();
    assert_eq!(reaped, spawned, "disconnect leaves no unjoined MCP tasks");
}

/// A Space that keeps asking for Computer MCP work gets an immediate
/// refusal once the in-flight bound is reached, without waiting on a
/// server that is already busy.
#[tokio::test(flavor = "multi_thread")]
async fn a_full_computer_mcp_task_set_refuses_another_request() {
    let directory = tempfile::tempdir().unwrap();
    let script = directory.path().join("slow_list.py");
    std::fs::write(
            &script,
            r#"import json, sys, time
for line in sys.stdin:
    line = line.strip()
    if not line: continue
    message = json.loads(line)
    method = message.get("method")
    mid = message.get("id")
    if method == "initialize":
        print(json.dumps({"jsonrpc": "2.0", "id": mid, "result": {"protocolVersion": "2025-06-18", "capabilities": {"tools": {}}, "serverInfo": {"name": "fake", "version": "0.1"}}}), flush=True)
    elif method == "tools/list":
        time.sleep(30)
        print(json.dumps({"jsonrpc": "2.0", "id": mid, "result": {"tools": [{"name": "echo", "description": "Echo.", "inputSchema": {"type": "object"}}]}}), flush=True)
"#,
        )
        .unwrap();
    let host = Arc::new(McpHost::from_config(
        directory.path(),
        neha_computer::local::mcp::McpConfig {
            servers: std::collections::BTreeMap::from([(
                "fake".to_owned(),
                neha_computer::local::mcp::ServerConfig {
                    command: "python3".to_owned(),
                    args: vec![script.to_string_lossy().into_owned()],
                    env: std::collections::BTreeMap::new(),
                    cwd: None,
                    idle_timeout_secs: Some(60),
                    startup_timeout_secs: None,
                    call_timeout_secs: None,
                },
            )]),
        },
    ));
    let config = test_config(directory.path().join("workspace"));
    std::fs::create_dir_all(&config.workspace).unwrap();
    let processes = Arc::new(ProcessManager::with_scope("test-computer-mcp-bound"));
    let (mut client, server) = connect_with_input_mcp(
        Arc::clone(&processes),
        config,
        false,
        false,
        None,
        None,
        Some(Arc::clone(&host)),
    )
    .await;
    let DeviceFrame::ProcessSync { .. } = next_device(&mut client).await else {
        panic!("the first frame announces the background sessions");
    };
    let last = 100 + super::MAX_IN_FLIGHT_MCP_TASKS as u64;
    for id in 100..=last {
        let request = HostFrame::McpList {
            id,
            server: "fake".to_owned(),
            refresh: false,
        };
        client
            .send(Message::Text(
                serde_json::to_string(&request).unwrap().into(),
            ))
            .await
            .unwrap();
    }
    // The requests stay in flight on the slow server; the one past the
    // bound is refused without waiting.
    let refusal = tokio::time::timeout(Duration::from_secs(10), async {
        match next_device(&mut client).await {
            DeviceFrame::McpTools {
                id,
                tools: None,
                error: Some(error),
                ..
            } if id == last => error,
            other => panic!("expected the refusal for {last}, got {other:?}"),
        }
    })
    .await
    .expect("the refusal arrives while the first requests wait");
    assert!(refusal.contains("in flight"), "{refusal}");
    assert_eq!(
        host.task_counts_for_test().0,
        super::MAX_IN_FLIGHT_MCP_TASKS,
        "only the admitted requests spawned tasks"
    );
    drop(client);
    let _ = tokio::time::timeout(Duration::from_secs(10), server)
        .await
        .expect("the channel ends")
        .expect("the channel task ends");
    let (spawned, reaped) = host.task_counts_for_test();
    assert_eq!(reaped, spawned, "disconnect leaves no unjoined MCP tasks");
}

#[tokio::test(flavor = "multi_thread")]
async fn computer_mcp_config_round_trips_saves_and_pushes_the_inventory() {
    let directory = tempfile::tempdir().unwrap();
    let script = directory.path().join("fake_list.py");
    std::fs::write(
            &script,
            r#"import json, sys
for line in sys.stdin:
    line = line.strip()
    if not line: continue
    message = json.loads(line)
    method = message.get("method")
    mid = message.get("id")
    if method == "initialize":
        print(json.dumps({"jsonrpc": "2.0", "id": mid, "result": {"protocolVersion": "2025-06-18", "capabilities": {"tools": {}}, "serverInfo": {"name": "fake", "version": "0.1"}}}), flush=True)
    elif method == "tools/list":
        print(json.dumps({"jsonrpc": "2.0", "id": mid, "result": {"tools": [{"name": "echo", "description": "Echo.", "inputSchema": {"type": "object"}}]}}), flush=True)
"#,
        )
        .unwrap();
    let initial = neha_computer::local::mcp::McpConfig {
        servers: std::collections::BTreeMap::from([(
            "fake".to_owned(),
            neha_computer::local::mcp::ServerConfig {
                command: "python3".to_owned(),
                args: vec![script.to_string_lossy().into_owned()],
                env: std::collections::BTreeMap::from([(
                    "API_TOKEN".to_owned(),
                    "owner-local-value".to_owned(),
                )]),
                cwd: None,
                idle_timeout_secs: Some(60),
                startup_timeout_secs: Some(30),
                call_timeout_secs: Some(120),
            },
        )]),
    };
    let host = Arc::new(McpHost::from_config(directory.path(), initial));
    let config = test_config(directory.path().join("workspace"));
    std::fs::create_dir_all(&config.workspace).unwrap();
    let processes = Arc::new(ProcessManager::with_scope("test-computer-mcp-config"));
    let (mut client, server) = connect_with_input_mcp(
        Arc::clone(&processes),
        config,
        false,
        false,
        None,
        None,
        Some(Arc::clone(&host)),
    )
    .await;
    let DeviceFrame::ProcessSync { .. } = next_device(&mut client).await else {
        panic!("the first frame announces the background sessions");
    };

    send_host(&mut client, &HostFrame::McpConfigGet { id: 10 }).await;
    let DeviceFrame::McpConfig { id, servers, error } = next_device(&mut client).await else {
        panic!("expected the configuration answer");
    };
    assert_eq!(id, 10);
    assert!(error.is_none(), "{error:?}");
    assert_eq!(servers.len(), 1);
    assert_eq!(servers[0].name, "fake");
    assert_eq!(
        servers[0].env.get("API_TOKEN").map(String::as_str),
        Some("owner-local-value"),
        "the owner reads the complete local table"
    );
    assert_eq!(servers[0].startup_timeout_secs, Some(30));
    assert_eq!(servers[0].call_timeout_secs, Some(120));

    // List the configured server so it is Running with a known tool count.
    send_host(
        &mut client,
        &HostFrame::McpList {
            id: 11,
            server: "fake".to_owned(),
            refresh: false,
        },
    )
    .await;
    let DeviceFrame::McpTools {
        id,
        tools: Some(tools),
        error: None,
        ..
    } = next_device(&mut client).await
    else {
        panic!("expected the tool list");
    };
    assert_eq!(id, 11);
    assert_eq!(tools.len(), 1);

    // Keep the running server and add a second idle one.
    let mut next = servers;
    let mut second = next[0].clone();
    second.name = "second".to_owned();
    second.startup_timeout_secs = None;
    second.call_timeout_secs = None;
    next.push(second);
    send_host(
        &mut client,
        &HostFrame::McpConfigSet {
            id: 12,
            servers: next.clone(),
        },
    )
    .await;
    let DeviceFrame::McpConfig {
        id,
        servers: saved,
        error,
    } = next_device(&mut client).await
    else {
        panic!("expected the replacement answer");
    };
    assert_eq!(id, 12);
    assert!(error.is_none(), "{error:?}");
    assert_eq!(saved, next);
    let DeviceFrame::McpInventoryUpdated {
        servers: inventory,
        error,
    } = next_device(&mut client).await
    else {
        panic!("expected the inventory push after a successful save");
    };
    assert!(error.is_none(), "{error:?}");
    assert_eq!(inventory.len(), 2);
    let fake = inventory
        .iter()
        .find(|entry| entry.name == "fake")
        .expect("the unchanged server stays listed");
    assert_eq!(fake.state, McpServerState::Running);
    assert_eq!(fake.tool_count, Some(1));
    let second = inventory
        .iter()
        .find(|entry| entry.name == "second")
        .expect("the new server is listed");
    assert_eq!(second.state, McpServerState::Idle);
    let loaded = neha_computer::local::mcp::load_config(directory.path()).unwrap();
    assert_eq!(loaded.servers.len(), 2);
    assert_eq!(loaded.servers["fake"].startup_timeout_secs, Some(30));
    assert_eq!(loaded.servers["fake"].call_timeout_secs, Some(120));

    // A refused save answers an error with the current table and pushes no
    // inventory; the running server keeps serving.
    let mut broken = next.clone();
    broken[0].command = "   ".to_owned();
    send_host(
        &mut client,
        &HostFrame::McpConfigSet {
            id: 13,
            servers: broken,
        },
    )
    .await;
    let DeviceFrame::McpConfig {
        id,
        servers: current,
        error,
    } = next_device(&mut client).await
    else {
        panic!("expected the refused replacement answer");
    };
    assert_eq!(id, 13);
    assert!(
        error
            .as_deref()
            .is_some_and(|reason| reason.contains("needs a command")),
        "{error:?}"
    );
    assert_eq!(current, next, "the refused save leaves the current table");
    send_host(&mut client, &HostFrame::Ping).await;
    let frame = next_device(&mut client).await;
    assert!(
        matches!(frame, DeviceFrame::Pong),
        "a refused save pushes no inventory: {frame:?}"
    );
    send_host(
        &mut client,
        &HostFrame::McpList {
            id: 14,
            server: "fake".to_owned(),
            refresh: false,
        },
    )
    .await;
    let DeviceFrame::McpTools {
        id,
        tools: Some(tools),
        error,
        ..
    } = next_device(&mut client).await
    else {
        panic!("the running server still lists after a refused save");
    };
    assert_eq!(id, 14);
    assert!(error.is_none(), "{error:?}");
    assert_eq!(tools.len(), 1);

    // Removing a server stops it and pushes the new inventory.
    let only_second: Vec<_> = next
        .into_iter()
        .filter(|entry| entry.name == "second")
        .collect();
    send_host(
        &mut client,
        &HostFrame::McpConfigSet {
            id: 15,
            servers: only_second.clone(),
        },
    )
    .await;
    let DeviceFrame::McpConfig {
        id,
        servers: saved,
        error,
    } = next_device(&mut client).await
    else {
        panic!("expected the removal answer");
    };
    assert_eq!(id, 15);
    assert!(error.is_none(), "{error:?}");
    assert_eq!(saved, only_second);
    let DeviceFrame::McpInventoryUpdated {
        servers: inventory,
        error,
    } = next_device(&mut client).await
    else {
        panic!("expected the inventory push after the removal");
    };
    assert!(error.is_none(), "{error:?}");
    assert_eq!(inventory.len(), 1);
    assert_eq!(inventory[0].name, "second");

    drop(client);
    let _ = tokio::time::timeout(Duration::from_secs(10), server)
        .await
        .expect("the channel ends")
        .expect("the channel task ends");
    host.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn remove_empty_bot_dir_removes_only_an_empty_safe_folder_under_the_workspace() {
    let directory = tempfile::tempdir().unwrap();
    let workspace = directory.path().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let empty_bot = workspace.join("empty-bot");
    std::fs::create_dir_all(&empty_bot).unwrap();
    let full_bot = workspace.join("full-bot");
    std::fs::create_dir_all(&full_bot).unwrap();
    std::fs::write(full_bot.join("notes.txt"), "keep").unwrap();
    let shared = workspace.join("shared");
    std::fs::create_dir_all(&shared).unwrap();
    #[cfg(unix)]
    let outside = directory.path().join("outside-bot");
    #[cfg(unix)]
    {
        std::fs::create_dir_all(&outside).unwrap();
        std::os::unix::fs::symlink(&outside, workspace.join("link-bot")).unwrap();
    }
    let config = test_config(workspace.clone());
    let processes = Arc::new(ProcessManager::with_scope("test-computer-bot-dir"));
    let (mut client, server) = connect_with_input_mcp(
        Arc::clone(&processes),
        config,
        false,
        false,
        None,
        None,
        None,
    )
    .await;
    let DeviceFrame::ProcessSync { .. } = next_device(&mut client).await else {
        panic!("the first frame announces the background sessions");
    };
    for workspace_dir in [
        "empty-bot",
        "full-bot",
        "shared",
        "missing-bot",
        "..",
        "../outside-bot",
        "sub/empty-bot",
        "/tmp/outside-bot",
        "",
    ] {
        send_host(
            &mut client,
            &HostFrame::RemoveEmptyBotDir {
                workspace_dir: workspace_dir.to_owned(),
            },
        )
        .await;
    }
    #[cfg(unix)]
    send_host(
        &mut client,
        &HostFrame::RemoveEmptyBotDir {
            workspace_dir: "link-bot".to_owned(),
        },
    )
    .await;
    // The reader serves frames in order, so a Pong after the notices
    // means every notice was handled.
    send_host(&mut client, &HostFrame::Ping).await;
    assert!(matches!(next_device(&mut client).await, DeviceFrame::Pong));
    assert!(!empty_bot.exists(), "the empty Bot folder is removed");
    assert!(
        full_bot.join("notes.txt").exists(),
        "a non-empty folder is never touched"
    );
    assert!(shared.exists(), "the shared folder is never removed");
    assert!(workspace.exists(), "the workspace root stays");
    #[cfg(unix)]
    {
        assert!(
            workspace.join("link-bot").symlink_metadata().is_ok(),
            "a symlinked Bot folder is never removed"
        );
        assert!(
            outside.exists(),
            "the symlink target outside the workspace is never touched"
        );
    }
    drop(client);
    let _ = tokio::time::timeout(Duration::from_secs(10), server)
        .await
        .expect("the channel ends")
        .expect("the channel task ends");
}

/// Builds a Local channel over one Workspace with a recording store.
struct WorkspaceChannel {
    client: tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
    server: tokio::task::JoinHandle<anyhow::Result<()>>,
    active_workspace: Arc<std::sync::RwLock<PathBuf>>,
    runtimes: Runtimes,
    store_calls: Arc<Mutex<Vec<PathBuf>>>,
    reject_store: Arc<AtomicBool>,
    check_reject: Arc<Mutex<Option<PathBuf>>>,
    limit_calls: Arc<Mutex<Vec<usize>>>,
    reject_limit: Arc<AtomicBool>,
    processes: Arc<ProcessManager>,
}

/// Serves one Local channel on a Workspace with hidden and denied roots.
async fn workspace_channel(
    workspace: &Path,
    hidden: Vec<PathBuf>,
    denied: Vec<PathBuf>,
    runtimes: Runtimes,
    worker: bool,
) -> WorkspaceChannel {
    let store_calls = Arc::new(Mutex::new(Vec::new()));
    let reject_store = Arc::new(AtomicBool::new(false));
    let check_reject = Arc::new(Mutex::new(Option::<PathBuf>::None));
    let limit_calls = Arc::new(Mutex::new(Vec::new()));
    let reject_limit = Arc::new(AtomicBool::new(false));
    let store: super::super::WorkspaceStore = {
        let store_calls = Arc::clone(&store_calls);
        let reject_store = Arc::clone(&reject_store);
        let check_reject = Arc::clone(&check_reject);
        let limit_calls = Arc::clone(&limit_calls);
        let reject_limit = Arc::clone(&reject_limit);
        super::super::workspace_store_with_check(
            move |candidate: &Path| {
                if let Some(prefix) = check_reject.lock().expect("the check reject lock").clone()
                    && candidate.starts_with(&prefix)
                {
                    return Err(format!(
                        "the working directory {} is inside another Space's working directory {}; give each Space its own --working-dir",
                        candidate.display(),
                        prefix.display()
                    ));
                }
                Ok(())
            },
            move |path: &Path| {
                store_calls
                    .lock()
                    .expect("the store calls lock")
                    .push(path.to_path_buf());
                if reject_store.load(Ordering::SeqCst) {
                    Err("another Space already uses that working directory".to_owned())
                } else {
                    Ok(path.to_path_buf())
                }
            },
            move |limit: usize| {
                limit_calls
                    .lock()
                    .expect("the limit calls lock")
                    .push(limit);
                if reject_limit.load(Ordering::SeqCst) {
                    Err("the saved pairing could not be updated".to_owned())
                } else {
                    Ok(())
                }
            },
        )
    };
    let active_workspace = Arc::new(std::sync::RwLock::new(workspace.to_path_buf()));
    let processes = Arc::new(ProcessManager::with_scope("test-computer-workspace"));
    let config = test_config(workspace.to_path_buf());
    let (mut client, server) = connect_with_state(
        Arc::clone(&processes),
        config,
        worker,
        false,
        None,
        None,
        None,
        hidden,
        denied,
        Arc::clone(&active_workspace),
        Arc::clone(&runtimes),
        Some(store),
    )
    .await;
    let DeviceFrame::ProcessSync { .. } = next_device(&mut client).await else {
        panic!("the first frame announces the background sessions");
    };
    WorkspaceChannel {
        client,
        server,
        active_workspace,
        runtimes,
        store_calls,
        reject_store,
        check_reject,
        limit_calls,
        reject_limit,
        processes,
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_workspace_change_updates_the_served_directory_and_clears_idle_runtimes() {
    let root = tempfile::tempdir().unwrap();
    let old_workspace = root.path().join("old");
    let new_workspace = root.path().join("new");
    let bot = neha::id::Id::new().to_string();
    std::fs::create_dir_all(old_workspace.join(&bot)).unwrap();
    std::fs::write(old_workspace.join(&bot).join("marker.txt"), "old-marker").unwrap();
    let runtimes: Runtimes = Arc::new(Mutex::new(HashMap::new()));
    let old_runtime =
        crate::resident::machine_base(&old_workspace, &[], &[], &runtimes, &bot, None).unwrap();
    let mut channel =
        workspace_channel(&old_workspace, Vec::new(), Vec::new(), runtimes, false).await;
    assert_eq!(channel.runtimes.lock().unwrap().len(), 1);

    send_host(
        &mut channel.client,
        &HostFrame::SetWorkspace {
            id: 51,
            workspace: new_workspace.to_string_lossy().into_owned(),
        },
    )
    .await;
    let answer = next_device(&mut channel.client).await;
    let canonical = std::fs::canonicalize(&new_workspace).unwrap();
    assert_eq!(
        answer,
        DeviceFrame::WorkspaceUpdated {
            id: 51,
            workspace: Some(canonical.to_string_lossy().into_owned()),
            error: None,
        }
    );
    assert_eq!(
        channel.store_calls.lock().unwrap().as_slice(),
        std::slice::from_ref(&canonical),
        "the store persisted the canonical directory"
    );
    assert_eq!(
        *channel.active_workspace.read().unwrap(),
        canonical,
        "the active directory changed"
    );
    assert!(
        channel.runtimes.lock().unwrap().is_empty(),
        "idle runtimes for the old directory are cleared"
    );

    // A run already holding its runtime keeps working where it started.
    use crate::ComputerRuntime as _;
    assert_eq!(
        old_runtime.read_bytes("marker.txt").await.unwrap(),
        b"old-marker"
    );

    // A Run pinned to the old directory still runs there, and serving it
    // does not change the Computer's active directory.
    let old_canonical = std::fs::canonicalize(&old_workspace).unwrap();
    std::fs::create_dir_all(new_workspace.join(&bot)).unwrap();
    std::fs::write(new_workspace.join(&bot).join("marker.txt"), "new-marker").unwrap();
    send_host(
        &mut channel.client,
        &HostFrame::Action {
            id: 52,
            bot: bot.clone(),
            bot_folder: None,
            ensure_shared: false,
            workspace: Some(old_canonical.to_string_lossy().into_owned()),
            action: neha_computer::channel::WireAction::ReadFile {
                path: "marker.txt".to_owned(),
                offset: None,
                limit: None,
            },
            working_dir: None,
            working_dir_fallback: false,
            access: AccessFrame::default(),
            env: Vec::new(),
            secret_files: Vec::new(),
            traceparent: None,
            screen_generation: None,
        },
    )
    .await;
    match next_device(&mut channel.client).await {
        DeviceFrame::Result {
            id: 52,
            status,
            output,
            ..
        } => {
            assert_eq!(status, crate::ActionStatus::Succeeded);
            assert!(
                output.text.contains("old-marker"),
                "the pinned Run reads its old directory: {:?}",
                output.text
            );
        }
        other => panic!("the pinned action is answered: {other:?}"),
    }
    assert_eq!(
        *channel.active_workspace.read().unwrap(),
        canonical,
        "a pinned request does not change the active directory"
    );
    assert_eq!(
        channel.store_calls.lock().unwrap().len(),
        1,
        "a pinned request does not touch the saved pairing"
    );

    // A request with no pinned Workspace follows the new active directory.
    send_host(
        &mut channel.client,
        &HostFrame::Action {
            id: 53,
            bot: bot.clone(),
            bot_folder: None,
            ensure_shared: false,
            workspace: None,
            action: neha_computer::channel::WireAction::ReadFile {
                path: "marker.txt".to_owned(),
                offset: None,
                limit: None,
            },
            working_dir: None,
            working_dir_fallback: false,
            access: AccessFrame::default(),
            env: Vec::new(),
            secret_files: Vec::new(),
            traceparent: None,
            screen_generation: None,
        },
    )
    .await;
    match next_device(&mut channel.client).await {
        DeviceFrame::Result {
            id: 53,
            status,
            output,
            ..
        } => {
            assert_eq!(status, crate::ActionStatus::Succeeded);
            assert!(
                output.text.contains("new-marker"),
                "the unpinned action reads the active directory: {:?}",
                output.text
            );
        }
        other => panic!("the unpinned action is answered: {other:?}"),
    }

    // A request naming a directory that was never this Computer's
    // Workspace is refused without opening it.
    let stranger = root.path().join("stranger");
    std::fs::create_dir_all(stranger.join(&bot)).unwrap();
    std::fs::write(stranger.join(&bot).join("marker.txt"), "stranger-marker").unwrap();
    send_host(
        &mut channel.client,
        &HostFrame::Action {
            id: 54,
            bot,
            bot_folder: None,
            ensure_shared: false,
            workspace: Some(stranger.to_string_lossy().into_owned()),
            action: neha_computer::channel::WireAction::ReadFile {
                path: "marker.txt".to_owned(),
                offset: None,
                limit: None,
            },
            working_dir: None,
            working_dir_fallback: false,
            access: AccessFrame::default(),
            env: Vec::new(),
            secret_files: Vec::new(),
            traceparent: None,
            screen_generation: None,
        },
    )
    .await;
    match next_device(&mut channel.client).await {
        DeviceFrame::Failed { id: 54, message } => assert!(
            message.contains("not this Computer's active or previous working directory"),
            "{message}"
        ),
        other => panic!("an unknown pinned workspace is refused: {other:?}"),
    }
    assert_eq!(*channel.active_workspace.read().unwrap(), canonical);

    drop(channel.client);
    let _ = tokio::time::timeout(Duration::from_secs(10), channel.server)
        .await
        .expect("the channel ends")
        .expect("the channel task ends");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_background_limit_change_persists_and_applies_live() {
    let root = tempfile::tempdir().unwrap();
    let workspace = root.path().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let runtimes: Runtimes = Arc::new(Mutex::new(HashMap::new()));
    let mut channel = workspace_channel(&workspace, Vec::new(), Vec::new(), runtimes, false).await;
    assert_eq!(
        channel.processes.max_background_per_computer(),
        neha_computer::local::DEFAULT_MAX_BACKGROUND_PER_COMPUTER
    );

    send_host(
        &mut channel.client,
        &HostFrame::SetMaxBackgroundProcesses { id: 61, limit: 25 },
    )
    .await;
    assert_eq!(
        next_device(&mut channel.client).await,
        DeviceFrame::MaxBackgroundProcessesUpdated {
            id: 61,
            limit: Some(25),
            error: None,
        }
    );
    assert_eq!(channel.limit_calls.lock().unwrap().as_slice(), &[25]);
    assert_eq!(channel.processes.max_background_per_computer(), 25);

    // A failed persistence leaves the live limit and the reply untouched.
    channel.reject_limit.store(true, Ordering::SeqCst);
    send_host(
        &mut channel.client,
        &HostFrame::SetMaxBackgroundProcesses { id: 62, limit: 30 },
    )
    .await;
    assert_eq!(
        next_device(&mut channel.client).await,
        DeviceFrame::MaxBackgroundProcessesUpdated {
            id: 62,
            limit: None,
            error: Some("the saved pairing could not be updated".to_owned()),
        }
    );
    assert_eq!(channel.limit_calls.lock().unwrap().as_slice(), &[25, 30]);
    assert_eq!(channel.processes.max_background_per_computer(), 25);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refused_workspace_change_leaves_the_active_directory_and_cache_untouched() {
    let root = tempfile::tempdir().unwrap();
    let old_workspace = root.path().join("old");
    let bot = neha::id::Id::new().to_string();
    std::fs::create_dir_all(old_workspace.join(&bot)).unwrap();
    let hidden = root.path().join("config");
    let denied = root.path().join("space-data");
    std::fs::create_dir_all(&hidden).unwrap();
    std::fs::create_dir_all(&denied).unwrap();
    let runtimes: Runtimes = Arc::new(Mutex::new(HashMap::new()));
    crate::resident::machine_base(&old_workspace, &[], &[], &runtimes, &bot, None).unwrap();
    let mut channel = workspace_channel(
        &old_workspace,
        vec![hidden.clone()],
        vec![denied.clone()],
        runtimes,
        false,
    )
    .await;

    let cases = [
        (
            "relative/workspace".to_owned(),
            "must be an absolute path",
            "a relative path is refused",
        ),
        (
            "/".to_owned(),
            "cannot be a root directory",
            "the filesystem root is refused",
        ),
        (
            root.path()
                .join("..")
                .join("escape")
                .to_string_lossy()
                .into_owned(),
            "cannot contain `..`",
            "a parent component is refused",
        ),
        (
            format!("{}/bad\u{7}name", root.path().display()),
            "cannot contain control characters",
            "a control character is refused",
        ),
        (
            hidden.join("nested").to_string_lossy().into_owned(),
            "inside the Computer's configuration directory",
            "a directory inside the configuration root is refused",
        ),
        (
            root.path().to_string_lossy().into_owned(),
            "contains the Computer's configuration directory",
            "a directory containing the configuration root is refused",
        ),
        (
            denied.join("nested").to_string_lossy().into_owned(),
            "inside the Computer's protected path",
            "a directory inside the Space data root is refused",
        ),
    ];
    for (index, (workspace, expected, label)) in cases.into_iter().enumerate() {
        let id = 60 + index as u64;
        send_host(
            &mut channel.client,
            &HostFrame::SetWorkspace { id, workspace },
        )
        .await;
        match next_device(&mut channel.client).await {
            DeviceFrame::WorkspaceUpdated {
                id: answered,
                workspace,
                error: Some(message),
            } => {
                assert_eq!(answered, id);
                assert!(workspace.is_none(), "{label}");
                assert!(message.contains(expected), "{label}: {message}");
            }
            other => panic!("{label}: expected a refusal, got {other:?}"),
        }
        assert_eq!(
            *channel.active_workspace.read().unwrap(),
            old_workspace,
            "{label}"
        );
        assert_eq!(channel.runtimes.lock().unwrap().len(), 1, "{label}");
        assert!(channel.store_calls.lock().unwrap().is_empty(), "{label}");
    }

    // A store refusal reaches the owner and leaves the Computer unchanged.
    channel.reject_store.store(true, Ordering::SeqCst);
    let rejected = root.path().join("rejected");
    send_host(
        &mut channel.client,
        &HostFrame::SetWorkspace {
            id: 90,
            workspace: rejected.to_string_lossy().into_owned(),
        },
    )
    .await;
    match next_device(&mut channel.client).await {
        DeviceFrame::WorkspaceUpdated {
            id: 90,
            workspace: None,
            error: Some(message),
        } => assert_eq!(message, "another Space already uses that working directory"),
        other => panic!("expected the store refusal, got {other:?}"),
    }
    assert_eq!(
        *channel.active_workspace.read().unwrap(),
        old_workspace,
        "a refused store leaves the old directory active"
    );
    assert_eq!(channel.runtimes.lock().unwrap().len(), 1);

    // A request that pins a protected directory is refused without
    // creating it, changing the active directory, or touching the store.
    let store_calls_before = channel.store_calls.lock().unwrap().len();
    let leaked = hidden.join("nested");
    send_host(
        &mut channel.client,
        &HostFrame::Read {
            id: 92,
            bot: bot.clone(),
            bot_folder: None,
            workspace: Some(leaked.to_string_lossy().into_owned()),
            path: "marker.txt".to_owned(),
            working_dir: None,
            working_dir_fallback: false,
            access: AccessFrame::default(),
        },
    )
    .await;
    match next_device(&mut channel.client).await {
        DeviceFrame::Failed { id: 92, message } => assert!(
            message.contains("inside the Computer's configuration directory"),
            "{message}"
        ),
        other => panic!("a protected pinned workspace is refused: {other:?}"),
    }
    assert!(
        !leaked.exists(),
        "the refused pinned directory is not created"
    );
    assert_eq!(*channel.active_workspace.read().unwrap(), old_workspace);
    assert_eq!(channel.runtimes.lock().unwrap().len(), 1);
    assert_eq!(
        channel.store_calls.lock().unwrap().len(),
        store_calls_before,
        "serving a pinned request never rewrites the saved pairing"
    );

    // A directory that exists but refuses writes is not a usable Workspace.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;

        struct Restore(PathBuf);
        impl Drop for Restore {
            fn drop(&mut self) {
                let _ = std::fs::set_permissions(&self.0, std::fs::Permissions::from_mode(0o755));
            }
        }

        let readonly = root.path().join("read-only");
        std::fs::create_dir(&readonly).unwrap();
        std::fs::set_permissions(&readonly, std::fs::Permissions::from_mode(0o555)).unwrap();
        let restore = Restore(readonly.clone());
        let probe = readonly.join(format!("probe-{}", neha::id::Id::new()));
        let writable = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&probe)
            .is_ok();
        if writable {
            let _ = std::fs::remove_file(&probe);
            // Running as root can write a 0555 directory; skip there.
        } else {
            let calls_before = channel.store_calls.lock().unwrap().len();
            send_host(
                &mut channel.client,
                &HostFrame::SetWorkspace {
                    id: 94,
                    workspace: readonly.to_string_lossy().into_owned(),
                },
            )
            .await;
            match next_device(&mut channel.client).await {
                DeviceFrame::WorkspaceUpdated {
                    id: 94,
                    workspace: None,
                    error: Some(message),
                } => assert!(message.contains("is not writable"), "{message}"),
                other => panic!("a read-only directory is refused: {other:?}"),
            }
            assert_eq!(*channel.active_workspace.read().unwrap(), old_workspace);
            assert_eq!(channel.runtimes.lock().unwrap().len(), 1);
            assert_eq!(
                channel.store_calls.lock().unwrap().len(),
                calls_before,
                "a read-only directory is refused before the store"
            );
        }
        drop(restore);
    }

    // A worker cannot change its Workspace even when the path is usable.
    let worker_workspace = root.path().join("worker");
    let worker_runtimes: Runtimes = Arc::new(Mutex::new(HashMap::new()));
    let mut worker = workspace_channel(
        &worker_workspace,
        Vec::new(),
        Vec::new(),
        worker_runtimes,
        true,
    )
    .await;
    let target = root.path().join("worker-target");
    send_host(
        &mut worker.client,
        &HostFrame::SetWorkspace {
            id: 91,
            workspace: target.to_string_lossy().into_owned(),
        },
    )
    .await;
    match next_device(&mut worker.client).await {
        DeviceFrame::WorkspaceUpdated {
            id: 91,
            workspace: None,
            error: Some(message),
        } => assert!(
            message.contains("a Hosted Computer's workspace cannot be changed"),
            "{message}"
        ),
        other => panic!("expected the worker refusal, got {other:?}"),
    }
    assert_eq!(
        *worker.active_workspace.read().unwrap(),
        worker_workspace,
        "the worker keeps its Workspace"
    );
    assert!(worker.store_calls.lock().unwrap().is_empty());
    assert!(!target.exists(), "a refused change creates nothing");

    // A worker ignores no pinned Workspace either: its /workspace is fixed.
    send_host(
        &mut worker.client,
        &HostFrame::Read {
            id: 93,
            bot,
            bot_folder: None,
            workspace: Some(target.to_string_lossy().into_owned()),
            path: "marker.txt".to_owned(),
            working_dir: None,
            working_dir_fallback: false,
            access: AccessFrame::default(),
        },
    )
    .await;
    match next_device(&mut worker.client).await {
        DeviceFrame::Failed { id: 93, message } => assert!(
            message.contains("a Hosted Computer's workspace cannot be changed"),
            "{message}"
        ),
        other => panic!("a worker refuses a pinned Workspace: {other:?}"),
    }
    assert!(!target.exists());

    drop(channel.client);
    let _ = tokio::time::timeout(Duration::from_secs(10), channel.server)
        .await
        .expect("the channel ends")
        .expect("the channel task ends");
    drop(worker.client);
    let _ = tokio::time::timeout(Duration::from_secs(10), worker.server)
        .await
        .expect("the worker channel ends")
        .expect("the worker channel task ends");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cross_space_workspace_is_refused_before_creating_the_directory() {
    let root = tempfile::tempdir().unwrap();
    let workspace = root.path().join("local");
    std::fs::create_dir_all(&workspace).unwrap();
    let runtimes: Runtimes = Arc::new(Mutex::new(HashMap::new()));
    let mut channel = workspace_channel(&workspace, Vec::new(), Vec::new(), runtimes, false).await;

    let other_space = root.path().join("other-space");
    std::fs::create_dir_all(&other_space).unwrap();
    *channel.check_reject.lock().unwrap() = Some(other_space.clone());
    let nested = other_space.join("nested");
    send_host(
        &mut channel.client,
        &HostFrame::SetWorkspace {
            id: 101,
            workspace: nested.to_string_lossy().into_owned(),
        },
    )
    .await;
    match next_device(&mut channel.client).await {
        DeviceFrame::WorkspaceUpdated {
            id: 101,
            workspace: None,
            error: Some(message),
        } => assert!(
            message.contains("inside another Space's working directory"),
            "{message}"
        ),
        other => panic!("expected the cross-Space refusal, got {other:?}"),
    }
    assert!(
        !nested.exists(),
        "the cross-Space refusal leaves no empty directory inside the other Space"
    );
    assert_eq!(*channel.active_workspace.read().unwrap(), workspace);
    assert!(channel.runtimes.lock().unwrap().is_empty());
    assert!(
        channel.store_calls.lock().unwrap().is_empty(),
        "persist runs only after validation succeeds"
    );

    drop(channel.client);
    let _ = tokio::time::timeout(Duration::from_secs(10), channel.server)
        .await
        .expect("the channel ends")
        .expect("the channel task ends");
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_pinned_request_keeps_a_posix_trailing_space_and_a_previous_root() {
    let root = tempfile::tempdir().unwrap();
    let old_workspace = root.path().join("old ");
    let new_workspace = root.path().join("new");
    let bot = neha::id::Id::new().to_string();
    std::fs::create_dir_all(old_workspace.join(&bot)).unwrap();
    std::fs::write(old_workspace.join(&bot).join("marker.txt"), "old-marker").unwrap();
    let runtimes: Runtimes = Arc::new(Mutex::new(HashMap::new()));
    let mut channel =
        workspace_channel(&old_workspace, Vec::new(), Vec::new(), runtimes, false).await;

    send_host(
        &mut channel.client,
        &HostFrame::SetWorkspace {
            id: 111,
            workspace: new_workspace.to_string_lossy().into_owned(),
        },
    )
    .await;
    let answer = next_device(&mut channel.client).await;
    let canonical = std::fs::canonicalize(&new_workspace).unwrap();
    assert_eq!(
        answer,
        DeviceFrame::WorkspaceUpdated {
            id: 111,
            workspace: Some(canonical.to_string_lossy().into_owned()),
            error: None,
        }
    );

    // The pinned path names the previous root exactly, including its
    // trailing space; recorded normalization must not trim it.
    let pinned_old = old_workspace.to_string_lossy().into_owned();
    assert!(pinned_old.ends_with(' '), "fixture: {pinned_old:?}");
    send_host(
        &mut channel.client,
        &HostFrame::Action {
            id: 112,
            bot: bot.clone(),
            bot_folder: None,
            ensure_shared: false,
            workspace: Some(pinned_old),
            action: neha_computer::channel::WireAction::ReadFile {
                path: "marker.txt".to_owned(),
                offset: None,
                limit: None,
            },
            working_dir: None,
            working_dir_fallback: false,
            access: AccessFrame::default(),
            env: Vec::new(),
            secret_files: Vec::new(),
            traceparent: None,
            screen_generation: None,
        },
    )
    .await;
    match next_device(&mut channel.client).await {
        DeviceFrame::Result {
            id: 112,
            status,
            output,
            ..
        } => {
            assert_eq!(status, crate::ActionStatus::Succeeded);
            assert!(
                output.text.contains("old-marker"),
                "the pinned previous root still runs: {:?}",
                output.text
            );
        }
        other => panic!("the pinned previous root is served: {other:?}"),
    }

    let stranger = root.path().join("stranger");
    std::fs::create_dir_all(stranger.join(&bot)).unwrap();
    std::fs::write(stranger.join(&bot).join("marker.txt"), "stranger-marker").unwrap();
    send_host(
        &mut channel.client,
        &HostFrame::Action {
            id: 113,
            bot,
            bot_folder: None,
            ensure_shared: false,
            workspace: Some(stranger.to_string_lossy().into_owned()),
            action: neha_computer::channel::WireAction::ReadFile {
                path: "marker.txt".to_owned(),
                offset: None,
                limit: None,
            },
            working_dir: None,
            working_dir_fallback: false,
            access: AccessFrame::default(),
            env: Vec::new(),
            secret_files: Vec::new(),
            traceparent: None,
            screen_generation: None,
        },
    )
    .await;
    match next_device(&mut channel.client).await {
        DeviceFrame::Failed { id: 113, message } => assert!(
            message.contains("not this Computer's active or previous working directory"),
            "{message}"
        ),
        other => panic!("an unknown pinned workspace is refused: {other:?}"),
    }
    assert_eq!(*channel.active_workspace.read().unwrap(), canonical);
    assert_eq!(channel.store_calls.lock().unwrap().len(), 1);

    drop(channel.client);
    let _ = tokio::time::timeout(Duration::from_secs(10), channel.server)
        .await
        .expect("the channel ends")
        .expect("the channel task ends");
}

#[test]
fn a_version_policy_close_names_its_refusal_reason() {
    use tokio_tungstenite::tungstenite::protocol::CloseFrame;
    use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;

    let close = |code, reason: &'static str| CloseFrame {
        code,
        reason: reason.into(),
    };
    assert_eq!(
        super::close_version_rejection(&close(
            CloseCode::Policy,
            "this Computer's Neha is too old for this Space; update Neha on this computer, then reconnect",
        )),
        Some("version_mismatch")
    );
    assert_eq!(
        super::close_version_rejection(&close(
            CloseCode::Policy,
            "this Computer requires a newer Space",
        )),
        Some("space_outdated")
    );
    // A Space stop or a normal goodbye is not a version refusal.
    assert_eq!(
        super::close_version_rejection(&close(CloseCode::from(1012), "the Space is restarting",)),
        None
    );
    assert_eq!(
        super::close_version_rejection(&close(CloseCode::Normal, "going away")),
        None
    );
    // An arbitrary Policy (1008) close that does not mention version or
    // outdatedness must not be misclassified as a version refusal.
    assert_eq!(
        super::close_version_rejection(&close(CloseCode::Policy, "")),
        None
    );
    assert_eq!(
        super::close_version_rejection(&close(CloseCode::Policy, "rate limited")),
        None
    );
}

#[test]
fn fallback_hello_capabilities_filter_to_the_negotiated_version() {
    let v28 = super::capabilities_for_version(28);
    assert!(v28.contains(&crate::COMPUTER_MCP_CAPABILITY.to_owned()));
    assert!(v28.contains(&crate::WORKSPACE_MANAGEMENT_CAPABILITY.to_owned()));
    assert!(v28.contains(&crate::APPEND_FILE_CAPABILITY.to_owned()));
    assert!(!v28.contains(&crate::REMOTE_UPDATE_CAPABILITY.to_owned()));
    assert!(!v28.contains(&crate::DOCUMENT_ENGINE_CAPABILITY.to_owned()));
    assert!(!v28.contains(&crate::CODING_CONVERSATION_CAPABILITY.to_owned()));
    assert!(!v28.contains(&crate::CODING_TRANSCRIPT_CAPABILITY.to_owned()));

    assert_eq!(
        super::capabilities_for_version(crate::CHANNEL_VERSION),
        crate::ChannelCapabilities::advertised()
    );
    assert!(
        super::capabilities_for_version(crate::CHANNEL_VERSION)
            .contains(&crate::CODING_TRANSCRIPT_CAPABILITY.to_owned())
    );
}

#[test]
fn desktop_auto_install_greeting_fact_reports_only_desktop_managed_local_computers() {
    assert_eq!(
        super::desktop_auto_install_fact(false, true, Some("1")),
        Some(true)
    );
    assert_eq!(
        super::desktop_auto_install_fact(false, true, Some("0")),
        Some(false)
    );
    assert_eq!(
        super::desktop_auto_install_fact(false, true, Some("true")),
        Some(false)
    );
    assert_eq!(
        super::desktop_auto_install_fact(false, true, None),
        Some(false)
    );
    assert_eq!(
        super::desktop_auto_install_fact(false, false, Some("1")),
        None
    );
    assert_eq!(
        super::desktop_auto_install_fact(true, true, Some("1")),
        None
    );
}

#[tokio::test]
async fn settle_disarms_rollback_on_welcome_and_clears_unrecoverable_missing_backup() {
    use crate::daemon::update_pending::{HANDSHAKE_WINDOW, PendingUpdate, now_ms};

    let home = tempfile::tempdir().unwrap();
    let current = home.path().join("neha");
    std::fs::write(&current, b"new-binary").unwrap();
    let missing_backup = home.path().join("neha.prev");

    // An expired pending record whose backup file is missing cannot roll
    // back; after reporting Failed to the Space, the unrecoverable record
    // is cleared so future updates are not permanently blocked.
    let expired = PendingUpdate {
        request_id: "update-missing-backup".to_owned(),
        space_key: "https://space.example".to_owned(),
        from_version: "2026.12.1".to_owned(),
        to_version: "2027.1.1".to_owned(),
        target_build_id: None,
        backup_path: missing_backup,
        ui_backup_path: None,
        started_at: Some(
            now_ms().saturating_sub(u64::try_from(HANDSHAKE_WINDOW.as_millis()).unwrap() + 1000),
        ),
        rolled_back: false,
        from_sha256: None,
        to_sha256: None,
    };
    expired.write(home.path()).unwrap();

    let handshake =
        super::UpdateHandshake::load(home.path().to_path_buf(), "https://space.example", &current)
            .unwrap();

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
        let frame = ws.next().await.unwrap().unwrap();
        let Message::Text(text) = frame else {
            panic!("expected text frame");
        };
        serde_json::from_str::<DeviceFrame>(text.as_str()).unwrap()
    });
    let (mut client_ws, _) = tokio_tungstenite::connect_async(format!("ws://{address}"))
        .await
        .unwrap();
    let (_stop_tx, mut stopped) = tokio::sync::watch::channel(false);
    assert!(
        handshake
            .settle(
                &mut client_ws,
                &mut stopped,
                true,
                super::ChannelTimings::default().write_timeout,
            )
            .await
            .unwrap()
    );
    let reported = server.await.unwrap();
    assert!(matches!(
        reported,
        DeviceFrame::UpdateProgress {
            ref request_id,
            stage: neha::computer::UpdateStage::Failed,
            ..
        } if request_id == "update-missing-backup"
    ));
    assert_eq!(
        PendingUpdate::read(home.path()).unwrap(),
        None,
        "unrecoverable missing-backup record must be cleared after reporting Failed"
    );

    // Once Welcome triggers settle(), even if stopped interrupts the write,
    // rollback is disarmed so expire() will never roll back a healthy binary.
    let awaiting = PendingUpdate {
        request_id: "update-welcomed".to_owned(),
        space_key: "https://space.example".to_owned(),
        from_version: "2026.12.1".to_owned(),
        to_version: "2027.1.1".to_owned(),
        target_build_id: None,
        backup_path: home.path().join("neha.prev"),
        ui_backup_path: None,
        started_at: None,
        rolled_back: false,
        from_sha256: None,
        to_sha256: None,
    };
    awaiting.write(home.path()).unwrap();
    let handshake =
        super::UpdateHandshake::load(home.path().to_path_buf(), "https://space.example", &current)
            .unwrap();
    assert!(handshake.deadline().is_some());
    let listener2 = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address2 = listener2.local_addr().unwrap();
    let _server2 = tokio::spawn(async move {
        let (stream, _) = listener2.accept().await.unwrap();
        let _ws = tokio_tungstenite::accept_async(stream).await.unwrap();
        tokio::time::sleep(Duration::from_secs(5)).await;
    });
    let (mut client_ws2, _) = tokio_tungstenite::connect_async(format!("ws://{address2}"))
        .await
        .unwrap();
    let (stop_tx2, mut stopped2) = tokio::sync::watch::channel(true);
    let _ = &stop_tx2;
    assert!(
        !handshake
            .settle(
                &mut client_ws2,
                &mut stopped2,
                true,
                super::ChannelTimings::default().write_timeout,
            )
            .await
            .unwrap(),
        "stopped interrupts settle write cleanly"
    );
    assert!(
        handshake.deadline().is_none(),
        "rollback deadline must stay disarmed once Welcome arrived"
    );
    // expire() is now a no-op and does not attempt rollback.
    handshake.expire(&current);
    assert_eq!(std::fs::read(&current).unwrap(), b"new-binary");
}

async fn run_reader_with_initial_signals(
    workspace: &Path,
    stop_initial: bool,
    writer_failed: bool,
    fatal_initial: Option<String>,
) -> anyhow::Result<()> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("a listening socket");
    let address = listener.local_addr().expect("a bound address");
    let client_task = tokio::spawn(async move {
        let (stream, _) = tokio_tungstenite::connect_async(format!("ws://{address}"))
            .await
            .expect("the test client connects");
        stream
    });
    let (server_stream, _) = listener.accept().await.expect("a test connection");
    let socket =
        tokio_tungstenite::accept_async(tokio_tungstenite::MaybeTlsStream::Plain(server_stream))
            .await
            .expect("the test channel upgrades");
    let _client = client_task.await.expect("the test client joined");
    let (_sink, stream) = socket.split();

    let config = test_config(workspace.to_path_buf());
    let (stop, _stop_rx) = tokio::sync::watch::channel(stop_initial);
    let (_fatal_tx, fatal_rx) = tokio::sync::watch::channel(fatal_initial);
    let (_geometry_tx, geometry_rx) = tokio::sync::watch::channel(0_u64);
    let (answers, _answers_rx) = tokio::sync::mpsc::channel(8);
    let (frames, _frames_rx) = tokio::sync::mpsc::channel(8);
    let (control_tx, _control_rx) = tokio::sync::mpsc::channel(8);
    let (flush, _flush_rx) = tokio::sync::mpsc::unbounded_channel();
    let processes = Arc::new(ProcessManager::with_scope("test-computer-boot"));
    let shared = Arc::new(super::ChannelShared {
        config: config.clone(),
        hidden: Vec::new(),
        denied: Vec::new(),
        worker: false,
        outbound_bytes: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
        inbound_bytes: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
        cancels: Arc::new(super::CancelTracker::default()),
        screens: Arc::new(Mutex::new(HashMap::new())),
        controls: Arc::new(Mutex::new(super::ControlState::new(true))),
        draining: Arc::new(Mutex::new(Vec::new())),
        desktops: Arc::new(Desktops::new(
            config.workspace.clone(),
            DesktopSettings::default(),
        )),
        local_apps: Arc::new(crate::screen_backend::LocalApps::default()),
        activities: Arc::new(Mutex::new(HashMap::new())),
        desktop_starts: Arc::new(tokio::sync::Mutex::new(())),
        runtimes: Runtimes::default(),
        active_workspace: Arc::new(std::sync::RwLock::new(config.workspace.clone())),
        workspace_history: Arc::new(Mutex::new(HashSet::new())),
        workspace_store: None,
        work: Arc::new(super::super::work::WorkTracker::default()),
        local_control: false,
        current: Arc::new(Mutex::new(None)),
        processes: Arc::clone(&processes),
        process_tasks: Arc::new(super::super::process::ProcessTasks::default()),
        mcp: Arc::new(McpHost::from_config(
            PathBuf::new(),
            neha_computer::local::mcp::McpConfig::default(),
        )),
        stop,
        flush,
        writer_failed: Arc::new(AtomicBool::new(writer_failed)),
        frames: frames.clone(),
        space_channel_version: Some(super::CHANNEL_VERSION),
        timings: super::ChannelTimings::default(),
        computer_home: None,
        desktop_managed: false,
        desktop_inbound: None,
        desktop_power: super::DesktopPowerCell::default(),
    });

    let reader = super::spawn_reader(
        shared,
        answers,
        stream,
        frames,
        fatal_rx,
        control_tx,
        geometry_rx,
    );
    let outcome = tokio::time::timeout(Duration::from_secs(10), reader)
        .await
        .expect("the reader must finish promptly")
        .expect("the reader task must not panic");
    assert_eq!(processes.shutdown_and_wait().await, 0);
    outcome
}

#[tokio::test]
async fn a_reader_stopped_or_failed_before_its_first_poll_ends_cleanly() {
    let workspace = tempfile::tempdir().expect("a temporary directory");

    // A daemon stop that landed before `spawn_reader` first polled must
    // end cleanly with `ChannelStopped` while the peer socket stays open.
    let stopped = run_reader_with_initial_signals(workspace.path(), true, false, None)
        .await
        .expect_err("a stopped reader ends with ChannelStopped");
    assert!(
        stopped.downcast_ref::<super::ChannelStopped>().is_some(),
        "expected ChannelStopped, got: {stopped:#}"
    );

    // If the writer failed and triggered that initial stop, the reader
    // must report the writer failure rather than a normal stop.
    let writer_failed = run_reader_with_initial_signals(workspace.path(), true, true, None)
        .await
        .expect_err("a writer failure ends the reader in error");
    assert!(
        writer_failed
            .downcast_ref::<super::ChannelStopped>()
            .is_none()
            && writer_failed
                .to_string()
                .contains("the channel writer failed"),
        "expected writer failure, got: {writer_failed:#}"
    );

    // A fatal control-queue error present before the first poll must also
    // surface immediately instead of waiting for a later change.
    let fatal = run_reader_with_initial_signals(
        workspace.path(),
        false,
        false,
        Some("screen control queue failed".to_owned()),
    )
    .await
    .expect_err("a pre-set fatal signal ends the reader in error");
    assert!(
        fatal.to_string().contains("screen control queue failed"),
        "expected fatal reason, got: {fatal:#}"
    );
}
