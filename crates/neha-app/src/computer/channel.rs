//! The Computer channel: frame dispatch, screen connections, and their ownership.
//!
//! One channel owns the desktops and screen tasks it starts. The reader handles
//! screen and control frames outside the action queue; the worker owns each
//! running child and cancels it when the channel ends.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context as _, Result, bail};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use futures_util::{SinkExt as _, StreamExt as _};
use neha_computer::{
    ActionResult, ActionStatus, CHANNEL_VERSION, ComputerRuntime as _, ControlEvent,
    DesktopSettings, Desktops, DeviceFrame, HeldInput, HostFrame, LocalRuntime,
    MAX_CHANNEL_FRAME_BYTES, MAX_SCREEN_FRAME_BYTES, SCREEN_CHANGED_WHILE_READY, ScreenDriver,
    ToolOutput, WirePicture,
};
use tokio::net::TcpStream;
use tokio::sync::{mpsc, watch};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

use super::pairing::{normalized_any_space_url, normalized_worker_url};
use super::{Config, Runtimes, bot_runtime, folder_for, machine_base, worker_base};

type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

/// What one channel's frames run against.
#[derive(Clone, Copy)]
pub(super) struct FrameContext<'a> {
    /// The daemon's own settings.
    pub(super) config: &'a Config,
    /// Directories the fence hides from a Bot.
    pub(super) hidden: &'a [PathBuf],
    /// Directories the fence refuses to write.
    pub(super) denied: &'a [PathBuf],
    /// The runtimes kept across frames, by Bot.
    pub(super) runtimes: &'a Runtimes,
    /// The action this channel is running now, so it can be stopped.
    pub(super) current: &'a Mutex<Option<Arc<LocalRuntime>>>,
    /// The desktops this channel started.
    pub(super) desktops: &'a Arc<Desktops>,
    /// The screens viewers are watching, which keep a desktop busy.
    pub(super) screens: &'a Screens,
    /// The screens a User holds, whose input is injected and whose Bot's
    /// screen actions are refused.
    pub(super) controls: &'a Controls,
    /// When each Bot's desktop last worked, so an idle one stops.
    pub(super) activities: &'a Activities,
    /// Tells a desktop's idle check to end with the channel.
    pub(super) stop: Option<&'a watch::Receiver<bool>>,
    /// The screen tasks the channel still has to join.
    pub(super) draining: &'a Draining,
    /// Whether this channel serves a worker.
    pub(super) worker: bool,
}

/// What keeps one Bot's desktop alive: its viewers and screen actions.
#[derive(Default)]
pub(super) struct DesktopActivity {
    /// When a viewer or a screen action last touched the desktop.
    last: Option<std::time::Instant>,
    /// The screen actions running now.
    in_flight: usize,
    /// Whether an idle check already waits for this desktop.
    reaping: bool,
}

/// The state that serializes acquiring one Bot's desktop with retiring it.
///
/// A viewer or a screen action takes it before it touches the desktop, and the
/// idle check holds it from its stop decision through the stop itself: a
/// desktop cannot be retired under a caller that just acquired it, and a caller
/// that arrives while one retires waits and starts a fresh desktop afterwards.
pub(super) type DesktopState = tokio::sync::Mutex<DesktopActivity>;

/// Each Bot's desktop activity, so a desktop no one uses stops.
pub(super) type Activities = Arc<Mutex<HashMap<String, Arc<DesktopState>>>>;

/// One screen session this Computer is serving.
pub(super) struct ScreenSession {
    /// The Bot whose desktop it shows.
    bot: String,
    /// Tells the session to end.
    cancel: watch::Sender<bool>,
}

pub(super) type Screens = Arc<Mutex<HashMap<String, ScreenSession>>>;

/// The screens a User holds on this Computer, as the Space last stated.
///
/// The Space is the authority on control: it sends [`HostFrame::ControlMode`]
/// when control changes. This Computer injects input only for a controlled
/// session. A screen is held from the claim until the release or the end of
/// the reconnect grace: while held, a Bot's screen actions are refused and the
/// desktop serving it stays up.
#[derive(Default)]
pub(super) struct ControlState {
    /// The sessions the Space named as controlled.
    sessions: HashSet<String>,
    /// The session controlling each Bot's screen.
    bots: HashMap<String, String>,
    /// The Bot screens a User holds or may reconnect to. The lease outlives
    /// the viewer's connection for the reconnect grace, so a desktop a User
    /// will come back to is not reaped under them.
    leases: HashSet<String>,
    /// The handoff generation the Space last stated for each Bot's screen, by
    /// Bot.
    ///
    /// A screen-input action names the generation its reply was decided from;
    /// the Computer refuses it when the screen moved on. A Bot the Space never
    /// stated a generation for is unknown, and its actions are not refused: a
    /// channel that just started has heard no generation, and the Space checks
    /// each action itself before it sends one.
    pub(super) generations: HashMap<String, u64>,
    /// The keys and pointer buttons this Computer injected for each
    /// controlling session and has not released, by session and Bot. A screen
    /// that is given back puts up only the keys and buttons of the session
    /// that controlled it, so a watcher that closes cannot change the desktop
    /// another session is using.
    held: HashMap<String, (String, HeldInput)>,
}

impl ControlState {
    /// Records what the Space said about one session's screen.
    ///
    /// Returns the session whose routed input this change ends: the session
    /// that released, expired, or moved, or the one a newer session replaced.
    /// What that session still holds down is owed a release then; a stale
    /// release from a session a newer one replaced changes nothing and owes
    /// nothing. Another session's held input is never touched.
    pub(super) fn set(
        &mut self,
        session: &str,
        bot: &str,
        controlled: bool,
        held: bool,
        generation: u64,
    ) -> Option<String> {
        // Every notice states the current generation, whatever it says about
        // control: a newer one is the truth input is judged against.
        self.generations.insert(bot.to_owned(), generation);
        if controlled {
            // A newer session that takes the Bot over replaces the old one,
            // which stops routing input: nothing else ever names it again.
            let replaced = self
                .bots
                .insert(bot.to_owned(), session.to_owned())
                .filter(|previous| previous != session)
                .inspect(|previous| {
                    self.sessions.remove(previous);
                });
            self.sessions.insert(session.to_owned());
            // Controlling a screen holds it; a claim after a grace keeps it.
            self.leases.insert(bot.to_owned());
            return replaced;
        }
        self.sessions.remove(session);
        // A newer session may hold the Bot already: only the session that
        // reported the control clears it, so an old session's release does
        // not hand the screen back under a newer holder.
        let ended = self
            .bots
            .get(bot)
            .filter(|holder| *holder == session)
            .cloned();
        if ended.is_some() {
            self.bots.remove(bot);
        }
        if held {
            // The viewer left, but the screen still belongs to its User until
            // the release or the end of the grace.
            self.leases.insert(bot.to_owned());
        } else if !self.bots.contains_key(bot) {
            // A released or expired screen goes back to its Bots. A lease a
            // newer holder owns stays theirs.
            self.leases.remove(bot);
        }
        ended
    }

    /// Whether input from one session reaches one Bot's screen.
    fn routes(&self, session: &str, bot: &str) -> bool {
        self.sessions.contains(session) && self.bots.get(bot).is_some_and(|held| held == session)
    }

    /// Whether a User holds one Bot's screen, or will reconnect to it inside
    /// the grace.
    pub(super) fn is_held(&self, bot: &str) -> bool {
        self.leases.contains(bot) || self.bots.contains_key(bot)
    }

    /// The handoff generation the Space last stated for one Bot's screen.
    fn generation(&self, bot: &str) -> Option<u64> {
        self.generations.get(bot).copied()
    }

    /// Records one key or button this Computer injected for one session's
    /// screen.
    ///
    /// Only a press and a release hold or let go of anything, so pointer
    /// motion and wheel turns record nothing.
    fn record_input(&mut self, session: &str, bot: &str, event: ControlEvent) {
        if matches!(
            event,
            ControlEvent::Key { .. } | ControlEvent::Button { .. }
        ) {
            self.held
                .entry(session.to_owned())
                .or_insert_with(|| (bot.to_owned(), HeldInput::default()))
                .1
                .record(event);
        }
    }

    /// Forgets and returns what one session's screen holds down, so the caller
    /// can put it up. No other session's input is touched.
    fn release_input(&mut self, session: &str) -> Option<(String, HeldInput)> {
        self.held.remove(session)
    }

    /// Forgets and returns what every session holds down, for a channel that
    /// is ending.
    fn release_all_input(&mut self) -> Vec<(String, HeldInput)> {
        self.held.drain().map(|(_, entry)| entry).collect()
    }
}

/// The screens a User holds, shared by the channel's reader and its worker.
pub(super) type Controls = Arc<Mutex<ControlState>>;

/// The screen tasks that ended on their own, kept until the channel joins
/// them: a task is never detached from the channel that owns it.
pub(super) type Draining = Arc<Mutex<Vec<tokio::task::JoinHandle<()>>>>;

/// How long a daemon waits for the Space to acknowledge its greeting.
const HELLO_ACK_TIMEOUT: Duration = Duration::from_secs(10);

/// How long a cancelled action may take to end before its task is dropped.
const CANCEL_GRACE: Duration = Duration::from_secs(2);
/// How many frames may wait in one direction of one channel.
const CHANNEL_QUEUE: usize = 64;
/// How long one socket write may take before the channel is dropped.
///
/// Ten seconds in a production build. Tests get a short limit, in the
/// crate's own unit tests and through its `test-support` feature, so a Space
/// that stopped reading is disconnected without slowing the suite.
const CHANNEL_WRITE_TIMEOUT: Duration = if cfg!(any(test, feature = "test-support")) {
    Duration::from_millis(250)
} else {
    Duration::from_secs(10)
};
/// How many unprocessed bytes may wait toward the worker (inbound).
///
/// Two File limits in production. A test build uses a smaller sum so the
/// budget path is exercised cheaply.
const INBOUND_QUEUE_BYTES: usize = if cfg!(any(test, feature = "test-support")) {
    1 << 20
} else {
    2 * (neha::file::MAX_FILE_BYTES as usize)
};
/// How many unprocessed bytes may wait toward the socket (outbound).
///
/// Two File limits in production. A test build keeps a cap above the socket
/// buffers a test can fill, so the write-deadline path stays reachable.
const OUTBOUND_QUEUE_BYTES: usize = if cfg!(any(test, feature = "test-support")) {
    32 << 20
} else {
    2 * (neha::file::MAX_FILE_BYTES as usize)
};

/// What a Bot's screen action reports while a User holds the screen.
///
/// The action touches nothing: the picture the Bot saw went stale when the
/// User took over, and its input would race the User's.
const USER_USING_SCREEN: &str = "the User is using the screen right now";

/// Returns whether the Space refused the Computer's credential.
///
/// The WebSocket upgrade carries the Computer token, so the refusal arrives as
/// an HTTP status: retrying it cannot succeed, while a proxy or Host problem
/// may be fixed without pairing again.
pub(super) fn refused_credential(error: &anyhow::Error) -> bool {
    matches!(
        http_status(error),
        Some(
            tokio_tungstenite::tungstenite::http::StatusCode::UNAUTHORIZED
                | tokio_tungstenite::tungstenite::http::StatusCode::FORBIDDEN
        )
    )
}

/// Returns whether a proxy refused the upgrade before it reached the Space.
///
/// A 403 is a policy answer: the Host may disagree with the public origin, or
/// a proxy may deny the path. It is still fatal, because retrying a policy
/// refusal indefinitely hides the misconfiguration, but its diagnostic names
/// the Host/proxy check rather than a dead credential.
pub(super) fn refused_by_proxy(error: &anyhow::Error) -> bool {
    http_status(error) == Some(tokio_tungstenite::tungstenite::http::StatusCode::FORBIDDEN)
}

/// Returns the HTTP status a WebSocket upgrade answered with, if any.
pub(crate) fn http_status(
    error: &anyhow::Error,
) -> Option<tokio_tungstenite::tungstenite::http::StatusCode> {
    error.chain().find_map(|cause| {
        match cause.downcast_ref::<tokio_tungstenite::tungstenite::Error>() {
            Some(tokio_tungstenite::tungstenite::Error::Http(response)) => Some(response.status()),
            _ => None,
        }
    })
}

/// Holds the channel to the Space until it closes, then returns the failure.
pub(super) async fn connect_and_serve(
    config: &Config,
    hidden: &[PathBuf],
    denied: &[PathBuf],
    worker: bool,
    runtimes: Runtimes,
    acknowledged: &AtomicBool,
) -> Result<()> {
    // A reconnect starts with fresh runtimes: descriptors opened for an older
    // channel must not outlive it or serve a different access choice.
    if let Ok(mut runtimes) = runtimes.lock() {
        runtimes.clear();
    }
    let mut request = if worker {
        socket_url_worker(&config.space_url)?
    } else {
        socket_url(&config.space_url)?
    }
    .into_client_request()
    .context("the Space URL is not usable")?;
    // A worker reaches the Space on its private network but must present the
    // public browser authority the Space's Host guard expects.
    if let Ok(host) = std::env::var("NEHA_WORKER_HOST")
        && !host.trim().is_empty()
    {
        let value = host
            .trim()
            .parse()
            .context("NEHA_WORKER_HOST is not a valid Host header")?;
        request
            .headers_mut()
            .insert(tokio_tungstenite::tungstenite::http::header::HOST, value);
    }
    request.headers_mut().insert(
        "authorization",
        format!("Bearer {}", config.token)
            .parse()
            .context("the saved token is not usable")?,
    );
    // A frame carries one File's bytes as base64, so both ends accept a frame
    // wider than the 16 MiB WebSocket default.
    let frame_limit = WebSocketConfig::default()
        .max_message_size(Some(MAX_CHANNEL_FRAME_BYTES))
        .max_frame_size(Some(MAX_CHANNEL_FRAME_BYTES));
    let (mut socket, _) =
        tokio_tungstenite::connect_async_with_config(request, Some(frame_limit), true)
            .await
            .context("the Space could not be reached")?;

    send(
        &mut socket,
        &DeviceFrame::Hello {
            version: CHANNEL_VERSION,
            computer: config.computer.clone(),
            workspace: config.workspace.to_string_lossy().into_owned(),
            // Windows runs a managed folder without an OS fence. The Space
            // accepts a truthful false only when its operator opted in.
            sandbox: worker || !cfg!(windows),
            // A worker's container is the fence; a Hosted Computer serves no
            // granted folders or full access either way.
            supports_grants: Some(!worker && !cfg!(windows)),
            supports_full_access: Some(!worker && !cfg!(windows)),
            // A worker reaches the Space on a private deployment address and
            // keeps the deployment variable for its Bot environment; a Local
            // Computer reports the origin it actually serves.
            origin: (!worker).then(|| config.space_url.clone()),
        },
    )
    .await?;
    // The greeting is not a connection until the Space says it accepted it:
    // an old Space, a proxy answering for it, or a Space that registered a
    // different Computer must not reset the retry pace.
    wait_for_welcome(&mut socket).await?;
    acknowledged.store(true, Ordering::Relaxed);
    println!("Connected to {}.", config.space_url);

    serve_channel(config, hidden, denied, worker, socket, runtimes).await
}

/// Waits for the Space's acknowledgement, ignoring heartbeats.
///
/// One deadline covers the whole greeting: a Space that only sends heartbeats
/// cannot keep a daemon waiting forever.
async fn wait_for_welcome(socket: &mut Socket) -> Result<()> {
    let deadline = std::time::Instant::now() + HELLO_ACK_TIMEOUT;
    loop {
        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        if remaining.is_zero() {
            bail!("the Space did not acknowledge the greeting");
        }
        let message = tokio::time::timeout(remaining, socket.next())
            .await
            .context("the Space did not acknowledge the greeting")?
            .context("the Space closed the channel during the greeting")?
            .context("the channel failed during the greeting")?;
        match message {
            Message::Text(text) => match serde_json::from_str::<HostFrame>(text.as_str()) {
                Ok(HostFrame::Welcome) => return Ok(()),
                Ok(HostFrame::Ping) => continue,
                Ok(other) => bail!("the Space sent {other:?} before acknowledging the greeting"),
                Err(error) => bail!("the Space's greeting answer is not a frame: {error}"),
            },
            Message::Ping(_) | Message::Pong(_) | Message::Binary(_) | Message::Frame(_) => {
                continue;
            }
            Message::Close(_) => bail!("the Space closed the channel during the greeting"),
        }
    }
}

/// Serves one open channel: reads frames, runs them one at a time, and kills
/// the running action as soon as the Space goes away.
///
/// Both directions are bounded and byte-budgeted. A Space that stops reading,
/// or sends faster than this machine can run, can only fill a queue; when a
/// queue or a budget fills, the channel is treated as broken and dropped, and
/// the worker's action dies with it. Socket writes have a deadline for the
/// same reason.
pub(super) async fn serve_channel(
    config: &Config,
    hidden: &[PathBuf],
    denied: &[PathBuf],
    worker: bool,
    socket: Socket,
    runtimes: Runtimes,
) -> Result<()> {
    let (sink, stream) = socket.split();
    let (stop, _) = watch::channel(false);
    let outbound_bytes = Arc::new(AtomicUsize::new(0));
    let (answers, mut outgoing) = mpsc::channel::<(String, usize)>(CHANNEL_QUEUE);
    let mut writer = tokio::spawn({
        let outbound_bytes = Arc::clone(&outbound_bytes);
        let stop = stop.clone();
        async move {
            let mut sink = sink;
            while let Some((text, size)) = outgoing.recv().await {
                // A Space that never drains its socket must not pin this task
                // (or the answers behind it) forever.
                let sent = tokio::time::timeout(
                    CHANNEL_WRITE_TIMEOUT,
                    sink.send(Message::Text(text.into())),
                )
                .await;
                if !matches!(sent, Ok(Ok(()))) {
                    let _ = stop.send(true);
                    break;
                }
                release_bytes(&outbound_bytes, size);
            }
        }
    });

    // A screen outlives one view: the desktop it shows keeps the Bot's browser
    // profile, and this channel owns every desktop it started, so the end of
    // the channel ends them (Law 7).
    let desktops = Arc::new(Desktops::new(
        config.workspace.clone(),
        DesktopSettings::from_environment(),
    ));
    let screens: Screens = Arc::new(Mutex::new(HashMap::new()));
    let controls: Controls = Arc::new(Mutex::new(ControlState::default()));
    let draining: Draining = Arc::new(Mutex::new(Vec::new()));
    let activities: Activities = Arc::new(Mutex::new(HashMap::new()));
    let (frames, mut incoming) = mpsc::channel::<(HostFrame, usize)>(CHANNEL_QUEUE);
    let inbound_bytes = Arc::new(AtomicUsize::new(0));
    // The runtime of the action the worker is running, so the worker can stop
    // it without waiting for `execute` to return. The worker is the one task
    // that owns the child process; the reader only signals it.
    let current: Arc<Mutex<Option<Arc<LocalRuntime>>>> = Arc::new(Mutex::new(None));

    let reader = tokio::spawn({
        let answers = answers.clone();
        let frames = frames.clone();
        let inbound_bytes = Arc::clone(&inbound_bytes);
        let outbound_bytes = Arc::clone(&outbound_bytes);
        // A screen's lifecycle is not a tool action: opening or closing one
        // runs here, so it is never queued behind a long foreground action.
        let screens = Arc::clone(&screens);
        let controls = Arc::clone(&controls);
        let draining = Arc::clone(&draining);
        let desktops = Arc::clone(&desktops);
        let activities = Arc::clone(&activities);
        // The reader outlives the borrow of its caller, so it owns what a
        // screen start needs instead of borrowing it.
        let screen_config = config.clone();
        let screen_hidden = hidden.to_vec();
        let screen_denied = denied.to_vec();
        let screen_runtimes = Arc::clone(&runtimes);
        let screen_current = Arc::clone(&current);
        let stop = stop.clone();
        let mut stopped = stop.subscribe();
        async move {
            let mut stream = stream;
            let result = loop {
                let message = tokio::select! {
                    biased;
                    _ = stopped.changed() => break Err(anyhow::anyhow!(
                        "the channel writer stopped"
                    )),
                    message = stream.next() => message,
                };
                match message {
                    Some(Ok(Message::Text(text))) => {
                        match serde_json::from_str::<HostFrame>(text.as_str()) {
                            // A heartbeat needs no Computer work and must not
                            // wait on a full queue.
                            Ok(HostFrame::Ping) => {
                                let Ok(text) = serde_json::to_string(&DeviceFrame::Pong) else {
                                    break Err(anyhow::anyhow!("cannot write a heartbeat"));
                                };
                                let size = text.len();
                                if within_byte_budget(&outbound_bytes, OUTBOUND_QUEUE_BYTES, size)
                                    && answers.try_send((text, size)).is_err()
                                {
                                    release_bytes(&outbound_bytes, size);
                                }
                            }
                            // A screen frame asks for a connection of its own,
                            // so it is answered here rather than executed.
                            Ok(HostFrame::ScreenOpen { session, bot }) => {
                                open_screen(
                                    FrameContext {
                                        config: &screen_config,
                                        hidden: &screen_hidden,
                                        denied: &screen_denied,
                                        runtimes: &screen_runtimes,
                                        current: &screen_current,
                                        desktops: &desktops,
                                        screens: &screens,
                                        controls: &controls,
                                        activities: &activities,
                                        draining: &draining,
                                        stop: None,
                                        worker,
                                    },
                                    &screens,
                                    &draining,
                                    &answers,
                                    &outbound_bytes,
                                    &stop.subscribe(),
                                    session,
                                    bot,
                                );
                            }
                            Ok(HostFrame::ScreenClose { session }) => {
                                // The viewer left: whatever its own keys and
                                // buttons still hold down goes up before the
                                // desktop outlives it in the grace. Another
                                // session's held input is not this viewer's to
                                // release.
                                viewer_departed(&desktops, &controls, &session);
                                close_screen(&screens, &session);
                            }
                            // Control reaches the reader, not the action
                            // queue: a User's click must not wait behind a
                            // long command the Bot is running. A frame that is
                            // not control still runs in the worker.
                            Ok(HostFrame::ControlMode {
                                session,
                                bot,
                                controlled,
                                held,
                                generation,
                            }) => {
                                apply_control_mode(
                                    &desktops, &controls, &session, &bot, controlled, held,
                                    generation,
                                );
                            }
                            Ok(HostFrame::Control {
                                session,
                                bot,
                                event,
                            }) => inject_control(&desktops, &controls, &session, &bot, event),
                            Ok(frame) => {
                                let size = text.len();
                                if !within_byte_budget(&inbound_bytes, INBOUND_QUEUE_BYTES, size) {
                                    break Err(anyhow::anyhow!(
                                        "the Space is sending more than this Computer can run"
                                    ));
                                }
                                if frames.try_send((frame, size)).is_err() {
                                    release_bytes(&inbound_bytes, size);
                                    break Err(anyhow::anyhow!(
                                        "the Space is sending frames faster than this Computer runs them"
                                    ));
                                }
                            }
                            Err(_) => {
                                break Err(anyhow::anyhow!(
                                    "the Space sent a frame this daemon does not understand"
                                ));
                            }
                        }
                    }
                    Some(Ok(Message::Close(_))) | None => {
                        break Err(anyhow::anyhow!("the Space closed the channel"));
                    }
                    Some(Ok(Message::Binary(_))) => {
                        break Err(anyhow::anyhow!("the Space sent a binary frame"));
                    }
                    Some(Ok(Message::Ping(_) | Message::Pong(_) | Message::Frame(_))) => {}
                    Some(Err(error)) => {
                        // A reset without a close frame means the Space left;
                        // either way this channel is over.
                        break Err(anyhow::anyhow!("the Space closed the channel: {error}"));
                    }
                }
            };
            // Tell the worker to stop. The worker owns the running child, so
            // it stops the action and finishes the whole process tree before
            // the execute future and its pid are released; the reader must not
            // reach into another task's child.
            let _ = stop.send(true);

            result
        }
    });

    let mut worker = tokio::spawn({
        let config = config.clone();
        let hidden = hidden.to_vec();
        let denied = denied.to_vec();
        let runtimes = Arc::clone(&runtimes);
        let current = Arc::clone(&current);
        let answers = answers.clone();
        let inbound_bytes = Arc::clone(&inbound_bytes);
        let outbound_bytes = Arc::clone(&outbound_bytes);
        let screens = Arc::clone(&screens);
        let controls = Arc::clone(&controls);
        let draining = Arc::clone(&draining);
        let desktops = Arc::clone(&desktops);
        let activities = Arc::clone(&activities);
        let stop = stop.clone();
        let mut stopped = stop.subscribe();
        async move {
            loop {
                if *stopped.borrow() {
                    break;
                }
                tokio::select! {
                    biased;
                    _ = stopped.changed() => break,
                    frame = incoming.recv() => {
                        let Some((frame, size)) = frame else { break; };
                        // The reader handles screen open and close frames before
                        // work enters the queue.
                        let stop_rx = stop.subscribe();
                        let executing = execute_frame(
                            FrameContext {
                                config: &config,
                                hidden: &hidden,
                                denied: &denied,
                                runtimes: &runtimes,
                                current: &current,
                                desktops: &desktops,
                                screens: &screens,
                                controls: &controls,
                                activities: &activities,
                                draining: &draining,
                                stop: Some(&stop_rx),
                                worker,
                            },
                            frame,
                        );
                        tokio::pin!(executing);
                        // This task owns the child process the frame may start.
                        // When the channel goes away it stops that child and
                        // ends its whole process tree before the execute future
                        // and its pid are released; no other task touches the
                        // child, so the cleanup happens exactly once. A future
                        // that never started owns no child and is just dropped.
                        let answer = tokio::select! {
                            biased;
                            _ = stopped.changed() => {
                                if let Ok(mut current) = current.lock()
                                    && let Some(runtime) = current.take()
                                {
                                    runtime.cancel_in_flight();
                                }
                                None
                            }
                            answer = &mut executing => Some(answer),
                        };
                        release_bytes(&inbound_bytes, size);
                        let Some(answer) = answer else { break; };
                        if !queue_answer(&answers, &outbound_bytes, answer).await {
                            let _ = stop.send(true);
                            break;
                        }
                    }
                }
            }
            let _ = stop.send(true);
        }
    });

    let reader_result = match reader.await {
        Ok(result) => result,
        Err(error) => Err(anyhow::anyhow!("the channel reader failed: {error}")),
    };
    // The reader already told the worker to stop; wait for it to end and for
    // its shells to be killed before the next connection starts.
    let _ = stop.send(true);
    if tokio::time::timeout(CANCEL_GRACE, &mut worker)
        .await
        .is_err()
    {
        worker.abort();
        let _ = worker.await;
    }
    drop(answers);
    if tokio::time::timeout(CANCEL_GRACE, &mut writer)
        .await
        .is_err()
    {
        writer.abort();
        let _ = writer.await;
    }

    // This channel owns the screens it served and the desktops it started:
    // ending it ends both, so a reconnect starts from nothing and a stale
    // display can never answer for another Bot (Law 7). Closing first means a
    // start still in flight stops instead of entering the table.
    desktops.close();
    let served: Vec<ScreenSession> = match screens.lock() {
        Ok(mut screens) => screens.drain().map(|(_, session)| session).collect(),
        Err(_) => Vec::new(),
    };
    for session in &served {
        let _ = session.cancel.send(true);
    }
    let tasks: Vec<tokio::task::JoinHandle<()>> = match draining.lock() {
        Ok(mut draining) => draining.drain(..).collect(),
        Err(_) => Vec::new(),
    };
    for mut task in tasks {
        // Every task is joined, and one that will not end is aborted and
        // awaited: its start guard kills whatever it had begun.
        if tokio::time::timeout(CANCEL_GRACE, &mut task).await.is_err() {
            task.abort();
            let _ = task.await;
        }
    }
    // A screen task that was aborted released nothing; the desktop is still
    // up at this point, so what any viewer still held goes up now.
    release_all_control(&desktops, &controls);
    desktops.shutdown().await;

    reader_result
}

/// Runs one action on a Bot's screen.
///
/// The screen is the Computer's own desktop for that Bot, so the daemon drives
/// it directly: a picture for the Model, and pointer motion the desktop's
/// clients see as a real one.
///
/// Returns the action's result and the picture that belongs to it. Only a
/// screenshot may return a picture; building it into the result is what keeps a
/// picture and its answer together.
async fn screen_action(
    context: FrameContext<'_>,
    bot: &str,
    command: &neha_computer::screen_driver::ScreenCommand,
) -> (ActionResult, Option<WirePicture>) {
    use neha_computer::screen_driver::ScreenCommand;

    if !context.worker {
        // A Local Computer's screen is the machine's own picture, which comes
        // with the work on a real desktop.
        return (ActionResult::failed("this Computer has no screen"), None);
    }
    let display = match context.desktops.display(bot).await {
        Ok(display) => display,
        Err(error) => return (ActionResult::failed(error.to_string()), None),
    };
    if matches!(command, ScreenCommand::Screenshot) {
        return match neha_computer::screen_driver::picture_when_ready(
            &format!(":{display}"),
            Duration::from_secs(20),
        )
        .await
        {
            Ok(picture) => screenshot_result(picture),
            Err(error) => (
                ActionResult::failed(format!("the screen did not show a browser window: {error}")),
                None,
            ),
        };
    }
    let Ok(driver) = ScreenDriver::open(&format!(":{display}")) else {
        return (ActionResult::failed("the screen did not open"), None);
    };
    match command {
        // Screenshot is handled above, before this driver opens; keep a
        // defensive result instead of a panic if that ever changes.
        ScreenCommand::Screenshot => (
            ActionResult::failed("the screen did not show a browser window"),
            None,
        ),
        ScreenCommand::Type { text } => match driver.type_text(text) {
            Ok(typed) => (
                ActionResult::succeeded(ToolOutput::full(format!("typed {typed}"))),
                None,
            ),
            Err(error) => (ActionResult::failed(error.to_string()), None),
        },
        ScreenCommand::Key { keys } => match driver.key_chord(keys) {
            Ok(()) => (ActionResult::succeeded(ToolOutput::full("done")), None),
            Err(error) => (ActionResult::failed(error.to_string()), None),
        },
        ScreenCommand::CursorPosition => match driver.pointer_position() {
            Ok((x, y)) => (
                ActionResult::succeeded(ToolOutput::full(format!("{x},{y}"))),
                None,
            ),
            Err(error) => (ActionResult::failed(error.to_string()), None),
        },
        ScreenCommand::Pointer { pointer } => match driver.pointer(*pointer) {
            Ok(()) => (ActionResult::succeeded(ToolOutput::full("done")), None),
            Err(error) => (ActionResult::failed(error.to_string()), None),
        },
        ScreenCommand::Wait { ms } => {
            tokio::time::sleep(std::time::Duration::from_millis((*ms).min(60_000))).await;
            (ActionResult::succeeded(ToolOutput::full("done")), None)
        }
    }
}

/// Builds the result and wire picture for one ready screenshot.
fn screenshot_result(picture: neha_computer::Picture) -> (ActionResult, Option<WirePicture>) {
    let wire = WirePicture {
        media_type: picture.media_type.to_owned(),
        bytes: URL_SAFE_NO_PAD.encode(&picture.bytes),
        width: picture.width,
        height: picture.height,
        display_width: picture.display_width,
        display_height: picture.display_height,
    };
    let output = ToolOutput::full(format!(
        "screenshot {}x{} ({} bytes)",
        picture.width,
        picture.height,
        picture.bytes.len()
    ));
    (ActionResult::succeeded(output), Some(wire))
}

/// Starts serving one screen session to the viewer the Space named.
///
/// The frame that asked for it is not the connection: the Computer opens its
/// own connection to the Space for the picture, so a screen never shares the
/// control channel and one slow viewer cannot hold up a run.
#[allow(clippy::too_many_arguments)]
fn open_screen(
    context: FrameContext<'_>,
    screens: &Screens,
    draining: &Draining,
    answers: &mpsc::Sender<(String, usize)>,
    outbound_bytes: &Arc<AtomicUsize>,
    channel_stop: &watch::Receiver<bool>,
    session: String,
    bot: String,
) {
    let (cancel, cancelled) = watch::channel(false);
    let mut channel_stop = channel_stop.clone();
    let config = context.config.clone();
    let worker = context.worker;
    let desktops = Arc::clone(context.desktops);
    let activities = Arc::clone(context.activities);
    let controls = Arc::clone(context.controls);
    let screens = Arc::clone(screens);
    let draining = Arc::clone(draining);
    let answers = answers.clone();
    let outbound_bytes = Arc::clone(outbound_bytes);
    let serving = {
        let session = session.clone();
        let bot = bot.clone();
        let screens = Arc::clone(&screens);
        async move {
            // A viewer is activity: a desktop no one watches and no Bot works
            // on stops; one being watched never does. The touch comes before
            // the desktop is acquired, and under the state lock the idle check
            // retires under, so a viewer never attaches to a desktop that is
            // being stopped.
            touch_desktop(&activities, &bot).await;
            let outcome = serve_screen(
                &config,
                worker,
                &desktops,
                &session,
                &bot,
                cancelled,
                &mut channel_stop,
            )
            .await;
            // The viewer's connection ended, whatever the Space told it: the
            // keys and buttons that viewer still holds go up before the
            // desktop keeps serving in the grace. A watcher holds none, so
            // this cannot release the controller's chord.
            viewer_departed(&desktops, &controls, &session);
            let frame = match outcome {
                Ok(()) => DeviceFrame::ScreenStopped {
                    session: session.clone(),
                },
                Err(reason) => DeviceFrame::ScreenFailed {
                    session: session.clone(),
                    reason,
                },
            };
            // The viewer's departure is the desktop's last activity, and it is
            // recorded before the viewer leaves the map: an idle check that is
            // already waiting must measure the interval from now, not from when
            // the viewer arrived, and it must never see zero viewers beside an
            // old timestamp. A viewer that reloads then reopens the same screen
            // instead of paying a cold start again.
            touch_desktop(&activities, &bot).await;
            if let Ok(mut screens) = screens.lock() {
                screens.remove(&session);
            }
            schedule_idle_stop(
                &activities,
                &desktops,
                &screens,
                &controls,
                &bot,
                &channel_stop,
            )
            .await;
            // The frame is small and the Space needs it to tell a viewer why
            // its screen stopped; a full queue drops it rather than blocking.
            if let Ok(text) = serde_json::to_string(&frame) {
                let size = text.len();
                if within_byte_budget(&outbound_bytes, OUTBOUND_QUEUE_BYTES, size)
                    && answers.try_send((text, size)).is_err()
                {
                    release_bytes(&outbound_bytes, size);
                }
            }
        }
    };
    let handle = tokio::spawn(serving);
    // The channel keeps every screen task until it joins them, so a task can
    // never outlive the channel that owns its desktop. A handle for a task that
    // already ended is reclaimed here, so a channel that served many views does
    // not keep a dead handle per view until the channel ends.
    retain_screen_task(&draining, handle);
    if let Ok(mut screens) = screens.lock()
        && let Some(previous) = screens.insert(session.clone(), ScreenSession { bot, cancel })
    {
        let _ = previous.cancel.send(true);
    }
}

/// How long a Bot's desktop stays up after its last viewer or screen action.
const SCREEN_IDLE_STOP: Duration = Duration::from_secs(60);

/// Whether a desktop may stop now.
///
/// A viewer keeps it up, a screen a User holds keeps it up even while its
/// viewer reconnects inside the grace, a screen action in flight keeps it up,
/// and so does activity inside the idle interval: a Bot that is still working
/// gets no fresh desktop under it.
fn desktop_may_stop(
    activity: Option<&DesktopActivity>,
    watched: bool,
    held: bool,
    now: std::time::Instant,
) -> bool {
    if watched || held {
        return false;
    }
    let Some(activity) = activity else {
        return true;
    };

    activity.in_flight == 0
        && activity
            .last
            .is_none_or(|last| now.saturating_duration_since(last) >= SCREEN_IDLE_STOP)
}

/// Returns one Bot's desktop state, creating it when the Bot first touches its
/// screen.
fn desktop_state(activities: &Activities, bot: &str) -> Arc<DesktopState> {
    let mut activities = activities
        .lock()
        .expect("the activity table is not poisoned");
    Arc::clone(activities.entry(bot.to_owned()).or_default())
}

/// Marks a desktop as touched, so a pending idle check leaves it up.
///
/// The touch takes the same state lock as the idle check's retirement, so an
/// acquisition and a retirement cannot interleave.
async fn touch_desktop(activities: &Activities, bot: &str) {
    let state = desktop_state(activities, bot);
    let mut activity = state.lock().await;
    activity.last = Some(std::time::Instant::now());
}

/// Marks one screen action as running and returns its desktop's state.
async fn begin_screen_action(activities: &Activities, bot: &str) -> Arc<DesktopState> {
    let state = desktop_state(activities, bot);
    let mut activity = state.lock().await;
    activity.in_flight += 1;
    activity.last = Some(std::time::Instant::now());
    drop(activity);

    state
}

/// Marks one screen action as finished.
async fn end_screen_action(state: &DesktopState) {
    let mut activity = state.lock().await;
    activity.in_flight = activity.in_flight.saturating_sub(1);
    activity.last = Some(std::time::Instant::now());
}

/// Retires one Bot's desktop when it is idle, if `stop` ends it.
///
/// The state lock is held from the stop decision through the stop itself: a
/// viewer or an action that arrives meanwhile waits, so it acquires the desktop
/// only after the old one is gone and starts a fresh one instead of having the
/// running one stopped underneath it. The entry is reset before the lock is
/// released, so the fresh desktop starts its own idle interval.
async fn retire_desktop_if_idle<F>(state: &DesktopState, watched: bool, held: bool, stop: F) -> bool
where
    F: std::future::Future<Output = ()>,
{
    let mut activity = state.lock().await;
    if !desktop_may_stop(Some(&activity), watched, held, std::time::Instant::now()) {
        return false;
    }
    stop.await;
    activity.last = None;
    activity.in_flight = 0;
    activity.reaping = false;

    true
}

/// Schedules the idle check of one desktop, unless one already waits.
///
/// One check per desktop is enough: it re-reads the timestamps when it wakes,
/// so a viewer or an action that arrived meanwhile keeps the desktop up. The
/// check ends with the channel that owns the desktop.
async fn schedule_idle_stop(
    activities: &Activities,
    desktops: &Arc<Desktops>,
    screens: &Screens,
    controls: &Controls,
    bot: &str,
    stop: &watch::Receiver<bool>,
) {
    let state = desktop_state(activities, bot);
    {
        let mut activity = state.lock().await;
        if activity.reaping {
            return;
        }
        activity.reaping = true;
    }
    let desktops = Arc::clone(desktops);
    let screens = Arc::clone(screens);
    let controls = Arc::clone(controls);
    let bot = bot.to_owned();
    let mut stop = stop.clone();
    tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = stop.changed() => return,
                _ = tokio::time::sleep(SCREEN_IDLE_STOP) => {}
            }
            let watched = screens
                .lock()
                .map(|screens| screens.values().any(|session| session.bot == bot))
                .unwrap_or(false);
            // A screen a User holds stays up through the reconnect grace: the
            // Space said so with the control's `held` truth.
            let held = controls
                .lock()
                .map(|controls| controls.is_held(&bot))
                .unwrap_or(false);
            let stopping = desktops.stop(&bot);
            if retire_desktop_if_idle(&state, watched, held, stopping).await {
                return;
            }
        }
    });
}

/// Forgets the screen tasks that already ended.
///
/// A viewer's task ends when the viewer leaves; its handle otherwise waits in
/// the channel until the channel ends. Dropping a finished task's handle is its
/// join, and every running task still keeps the channel's abort/join guarantee
/// at teardown.
fn reclaim_screen_tasks(draining: &Draining) {
    if let Ok(mut draining) = draining.lock() {
        draining.retain(|task| !task.is_finished());
    }
}

/// Keeps one screen task's handle, forgetting the ones that already ended
/// first.
fn retain_screen_task(draining: &Draining, handle: tokio::task::JoinHandle<()>) {
    if let Ok(mut draining) = draining.lock() {
        draining.retain(|task| !task.is_finished());
        draining.push(handle);
    }
}

/// Ends one screen session, if it is still being served.
///
/// The signal is all this does. The serving task removes its own entry after
/// it records the departure as the desktop's last activity, so a viewer is
/// never absent from the map while an already-waiting idle check still sees an
/// old timestamp: a reload cannot lose the desktop under it.
fn close_screen(screens: &Screens, session: &str) {
    if let Ok(screens) = screens.lock()
        && let Some(ended) = screens.get(session)
    {
        let _ = ended.cancel.send(true);
    }
}

/// Injects one viewer input event into one Bot's desktop.
///
/// Only a session the Space named as controlled reaches a desktop, and input
/// never starts one: a desktop that is not running takes nothing. Injection
/// runs in the channel's reader, so a long shell command does not hold a
/// User's click behind it. A desktop that refuses an event has no per-event
/// answer to tell the Space with; the channel stays usable.
///
/// Every key and button that reached the desktop is tracked, so the screen can
/// be given back with a matching release.
fn inject_control(
    desktops: &Desktops,
    controls: &Controls,
    session: &str,
    bot: &str,
    event: ControlEvent,
) {
    let routed = controls
        .lock()
        .map(|controls| controls.routes(session, bot))
        .unwrap_or(false);
    if !routed {
        return;
    }
    let Some(address) = desktops.address(bot) else {
        return;
    };
    let Ok(driver) = ScreenDriver::open(&format!(":{}", address.display)) else {
        return;
    };
    if driver.inject(event).is_err() {
        return;
    }
    if let Ok(mut controls) = controls.lock() {
        controls.record_input(session, bot, event);
    }
}

/// Applies one control notice from the Space to the state input is injected
/// from.
///
/// Returns the releases the screen is owed when the notice ends its control: a
/// release, an expiry, a move, or a newer session taking the screen over. The
/// channel's reader drops them; a test sees what went up.
fn apply_control_mode(
    desktops: &Desktops,
    controls: &Controls,
    session: &str,
    bot: &str,
    controlled: bool,
    held: bool,
    generation: u64,
) -> Vec<ControlEvent> {
    let ended = controls
        .lock()
        .ok()
        .and_then(|mut controls| controls.set(session, bot, controlled, held, generation));
    match ended {
        Some(ended) => release_session(desktops, controls, &ended),
        None => Vec::new(),
    }
}

/// Whether a screen-input action names a generation the screen left behind.
///
/// The Space states the generation with the action; the Computer compares it
/// with the one its last control notice carried.
fn screen_input_is_stale(controls: &Controls, bot: &str, screen_generation: Option<u64>) -> bool {
    let known = controls
        .lock()
        .ok()
        .and_then(|controls| controls.generation(bot));

    neha_computer::screen_input_is_stale(known, screen_generation)
}

/// Puts up every key and button one controlling session holds down, and
/// forgets them.
///
/// A screen is given back when its control is released, expires, or moves, and
/// when its session ends. The releases this sends are what the desktop owes a
/// viewer that never sent them: a held modifier or button would otherwise turn
/// the Bot's next action into part of the User's chord. A watcher that never
/// controlled the screen holds nothing and owes nothing, so closing it cannot
/// change the desktop the controller is using. A desktop that is not running
/// has nothing to release.
///
/// Returns the releases it put up, so a caller — and a test — can see what was
/// still down.
fn release_session(desktops: &Desktops, controls: &Controls, session: &str) -> Vec<ControlEvent> {
    let Some((bot, mut held)) = controls
        .lock()
        .ok()
        .and_then(|mut controls| controls.release_input(session))
    else {
        return Vec::new();
    };
    let releases = held.releases();
    send_releases(desktops, &bot, &releases);
    releases
}

/// Sends one screen's owed releases to its desktop, when it is running.
fn send_releases(desktops: &Desktops, bot: &str, releases: &[ControlEvent]) {
    if releases.is_empty() {
        return;
    }
    let Some(address) = desktops.address(bot) else {
        return;
    };
    let Ok(driver) = ScreenDriver::open(&format!(":{}", address.display)) else {
        return;
    };
    for event in releases {
        let _ = driver.inject(*event);
    }
}

/// Releases what every screen of one channel holds down, for a channel that is
/// ending.
///
/// The screen tasks release their own screens as they end; this covers a task
/// that was aborted before it could, so no desktop outlives the channel still
/// holding a key or button.
fn release_all_control(desktops: &Desktops, controls: &Controls) {
    let held: Vec<(String, HeldInput)> = controls
        .lock()
        .map(|mut controls| controls.release_all_input())
        .unwrap_or_default();
    for (bot, mut held) in held {
        let releases = held.releases();
        send_releases(desktops, &bot, &releases);
    }
}

/// Puts up what one viewer still held when its connection ended.
///
/// Only the session that controlled the screen injected anything, so a
/// watch-only viewer that leaves releases nothing and never disturbs the keys
/// or buttons the controller holds down.
fn viewer_departed(desktops: &Desktops, controls: &Controls, session: &str) -> Vec<ControlEvent> {
    release_session(desktops, controls, session)
}

/// Serves one Bot's screen until the viewer leaves or the channel ends.
async fn serve_screen(
    config: &Config,
    worker: bool,
    desktops: &Desktops,
    session: &str,
    bot: &str,
    mut cancelled: watch::Receiver<bool>,
    channel_stop: &mut watch::Receiver<bool>,
) -> Result<(), String> {
    if !worker {
        // A Local Computer's screen is its own machine picture, which comes
        // with the work on a real desktop; it has no virtual one to serve.
        return Err("this Computer has no screen".to_owned());
    }
    // The manager opens the picture stream itself, so the bytes come from the
    // desktop it verified rather than from whatever holds that port now.
    let (address, desktop) = desktops
        .attach(bot)
        .await
        .map_err(|error| error.to_string())?;
    // A viewer that left while the desktop was starting needs no connection.
    if *cancelled.borrow() {
        return Ok(());
    }
    let mut request = screen_url(&config.space_url, session, worker)
        .map_err(|error| format!("{error}"))?
        .into_client_request()
        .map_err(|error| format!("the Space URL is not usable: {error}"))?;
    if let Ok(host) = std::env::var("NEHA_WORKER_HOST")
        && !host.trim().is_empty()
    {
        let value = host
            .trim()
            .parse()
            .map_err(|_| "NEHA_WORKER_HOST is not a valid Host header".to_owned())?;
        request
            .headers_mut()
            .insert(tokio_tungstenite::tungstenite::http::header::HOST, value);
    }
    request.headers_mut().insert(
        "authorization",
        format!("Bearer {}", config.token)
            .parse()
            .map_err(|_| "the saved token is not usable".to_owned())?,
    );
    let config_socket = WebSocketConfig::default()
        .max_message_size(Some(MAX_SCREEN_FRAME_BYTES))
        .max_frame_size(Some(MAX_SCREEN_FRAME_BYTES));
    let (socket, _) =
        tokio_tungstenite::connect_async_with_config(request, Some(config_socket), true)
            .await
            .map_err(|error| format!("the Space refused the screen connection: {error}"))?;
    let _ = address;
    bridge_screen(socket, desktop, &mut cancelled, channel_stop).await
}

/// Copies the picture one way and the viewer's client messages the other.
///
/// The Space relays these bytes untouched; the desktop's VNC server is
/// view-only, so what comes back from a viewer can only ask for more picture.
async fn bridge_screen(
    socket: Socket,
    desktop: TcpStream,
    cancelled: &mut watch::Receiver<bool>,
    channel_stop: &mut watch::Receiver<bool>,
) -> Result<(), String> {
    let (mut ws_sink, mut ws_stream) = socket.split();
    let (mut desktop_read, mut desktop_write) = desktop.into_split();
    let (finished, mut ended) = watch::channel(false);

    let mut up = tokio::spawn({
        let finished = finished.clone();
        async move {
            let mut buffer = vec![0u8; 64 * 1024];
            loop {
                let read = match tokio::io::AsyncReadExt::read(&mut desktop_read, &mut buffer).await
                {
                    Ok(0) | Err(_) => break,
                    Ok(read) => read,
                };
                if ws_sink
                    .send(Message::Binary(buffer[..read].to_vec().into()))
                    .await
                    .is_err()
                {
                    break;
                }
            }
            let _ = finished.send(true);
        }
    });

    let mut down = tokio::spawn({
        let finished = finished.clone();
        async move {
            while let Some(message) = ws_stream.next().await {
                match message {
                    Ok(Message::Binary(bytes)) => {
                        if tokio::io::AsyncWriteExt::write_all(&mut desktop_write, &bytes)
                            .await
                            .is_err()
                        {
                            break;
                        }
                    }
                    Ok(Message::Text(_)) => {}
                    Ok(Message::Close(_)) | Err(_) => break,
                    Ok(_) => {}
                }
            }
            let _ = finished.send(true);
        }
    });

    tokio::select! {
        biased;
        _ = cancelled.changed() => {}
        _ = channel_stop.changed() => {}
        _ = ended.changed() => {}
    }
    up.abort();
    down.abort();
    let _ = (&mut up).await;
    let _ = (&mut down).await;
    Ok(())
}

/// Returns the WebSocket address one screen session reaches its Space through.
///
/// It follows the control channel's own rule, so a worker presents the public
/// origin exactly as it does for the channel.
fn screen_url(space_url: &str, session: &str, worker: bool) -> Result<String> {
    let socket = if worker {
        socket_url_worker(space_url)?
    } else {
        socket_url(space_url)?
    };
    let base = socket
        .strip_suffix("/api/computer/socket")
        .unwrap_or(&socket)
        .to_owned();
    Ok(format!(
        "{base}/api/computer/screen?session={}",
        urlencode(session)
    ))
}

/// Escapes a session name for a query string. Sessions are opaque identifiers,
/// so anything outside the unreserved set is escaped.
fn urlencode(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(char::from(byte));
            }
            other => out.push_str(&format!("%{other:02X}")),
        }
    }
    out
}

/// The failure a screenshot result reports when its picture cannot be queued.
const PICTURE_NOT_SENT: &str = "the screenshot failed: the picture could not be sent to the Space";

/// Why one frame could not be queued toward the Space.
enum QueueError {
    /// The frame does not fit the answer queue's byte budget.
    TooLarge,
    /// The answer queue is gone or the frame cannot be written.
    Broken,
}

/// Serializes one frame and queues it toward the Space.
///
/// The answer queue is bounded: a Space that stopped reading cannot make the
/// worker buffer output forever.
async fn queue_frame(
    answers: &mpsc::Sender<(String, usize)>,
    outbound: &AtomicUsize,
    frame: &DeviceFrame,
) -> Result<(), QueueError> {
    let Ok(text) = serde_json::to_string(frame) else {
        return Err(QueueError::Broken);
    };
    let size = text.len();
    if !within_byte_budget(outbound, OUTBOUND_QUEUE_BYTES, size) {
        return Err(QueueError::TooLarge);
    }
    if answers.send((text, size)).await.is_err() {
        return Err(QueueError::Broken);
    }

    Ok(())
}

/// Queues one answer for the Space, never letting a lost picture look like a
/// success.
///
/// A picture travels inside its result, so a result that carries one can be too
/// large for the answer queue's budget. The picture is then dropped and the
/// Space receives a failed result that says the picture could not be sent. Any
/// other frame that does not fit means the channel is broken. Returns false when
/// the channel must stop.
async fn queue_answer(
    answers: &mpsc::Sender<(String, usize)>,
    outbound: &AtomicUsize,
    answer: DeviceFrame,
) -> bool {
    match queue_frame(answers, outbound, &answer).await {
        Ok(()) => true,
        Err(QueueError::Broken) => false,
        Err(QueueError::TooLarge) => {
            let DeviceFrame::Result {
                id,
                picture: Some(_),
                ..
            } = answer
            else {
                return false;
            };
            let failed = DeviceFrame::Result {
                id,
                status: ActionStatus::Failed,
                output: ToolOutput::full(PICTURE_NOT_SENT),
                picture: None,
            };
            queue_frame(answers, outbound, &failed).await.is_ok()
        }
    }
}

/// Counts `size` unprocessed bytes in one direction, returning false when the
/// queue's byte budget would be exceeded.
fn within_byte_budget(counted: &AtomicUsize, budget: usize, size: usize) -> bool {
    let held = counted.fetch_add(size, Ordering::SeqCst) + size;
    if held > budget {
        counted.fetch_sub(size, Ordering::SeqCst);
        return false;
    }

    true
}

/// Removes processed bytes from a direction's backlog counter.
fn release_bytes(counted: &AtomicUsize, size: usize) {
    let mut held = counted.load(Ordering::SeqCst);
    loop {
        let next = held.saturating_sub(size);
        match counted.compare_exchange(held, next, Ordering::SeqCst, Ordering::SeqCst) {
            Ok(_) => break,
            Err(actual) => held = actual,
        }
    }
}

/// Makes the daemon's action span a child of the Space's step.
fn action_span(traceparent: Option<&str>, bot: &str) -> tracing::Span {
    use opentelemetry::propagation::Extractor;
    use tracing_opentelemetry::OpenTelemetrySpanExt as _;

    struct Carrier<'a>(&'a str);
    impl Extractor for Carrier<'_> {
        fn get(&self, key: &str) -> Option<&str> {
            (key == "traceparent").then_some(self.0)
        }
        fn keys(&self) -> Vec<&str> {
            vec!["traceparent"]
        }
    }

    let span = tracing::info_span!(
        target: "neha::computer",
        "computer.action",
        bot_id = %bot,
        otel.kind = "server",
    );
    if let Some(traceparent) = traceparent {
        let parent = opentelemetry::global::get_text_map_propagator(|propagator| {
            propagator.extract(&Carrier(traceparent))
        });
        let _ = span.set_parent(parent);
    }
    span
}

/// Answers one frame from the Space.
pub(super) async fn execute_frame(context: FrameContext<'_>, frame: HostFrame) -> DeviceFrame {
    let FrameContext {
        config,
        hidden,
        denied,
        runtimes,
        current,
        worker,
        ..
    } = context;
    match frame {
        HostFrame::Ping => DeviceFrame::Pong,
        // A screen frame is answered on the screen's own connection, so the
        // worker loop handles it before any frame reaches this call.
        HostFrame::ScreenOpen { session, .. } | HostFrame::ScreenClose { session } => {
            DeviceFrame::ScreenFailed {
                session,
                reason: "a screen frame reached the action path".to_owned(),
            }
        }
        // A screen's control frames are handled by the reader before a frame
        // reaches this path, so nothing here touches a screen or an action.
        HostFrame::ControlMode { .. } | HostFrame::Control { .. } => DeviceFrame::Pong,
        // The greeting was acknowledged before this channel served any
        // frame; a repeated acknowledgement needs no work.
        HostFrame::Welcome => DeviceFrame::Pong,
        HostFrame::Action {
            id,
            bot,
            action,
            working_dir,
            access,
            env,
            traceparent,
            screen_generation,
        } => {
            // A screen action belongs to the daemon, which owns the desktops:
            // it never reaches a Bot's shell runtime.
            if let neha_computer::channel::WireAction::Screen { command } = &action {
                // A User holding the screen pauses the Bot: its input would
                // race the User's, and the picture it acts on is out of date.
                // The action is refused before it touches the desktop.
                if context
                    .controls
                    .lock()
                    .map(|controls| controls.is_held(&bot))
                    .unwrap_or(false)
                {
                    return DeviceFrame::Result {
                        id,
                        status: ActionStatus::Failed,
                        output: ToolOutput::full(USER_USING_SCREEN),
                        picture: None,
                    };
                }
                // A screen that changed hands after the reply's decision moved
                // its generation: the coordinates were chosen on a screen the
                // User changed, so the action is refused before it touches the
                // desktop and the run looks again. Only an input action names
                // the generation it was decided from; a screenshot or a wait
                // stays available for the fresh look.
                if command.is_input()
                    && screen_input_is_stale(context.controls, &bot, screen_generation)
                {
                    return DeviceFrame::Result {
                        id,
                        status: ActionStatus::Failed,
                        output: ToolOutput::full(SCREEN_CHANGED_WHILE_READY),
                        picture: None,
                    };
                }
                // A screen action is Bot activity: the desktop must not stop
                // under it, and the action postpones the idle stop. The action
                // counts as running before it acquires the desktop and until
                // after it is done.
                reclaim_screen_tasks(context.draining);
                let activity = begin_screen_action(context.activities, &bot).await;
                let (result, picture) = screen_action(context, &bot, command).await;
                end_screen_action(&activity).await;
                if let Some(stop) = context.stop {
                    schedule_idle_stop(
                        context.activities,
                        context.desktops,
                        context.screens,
                        context.controls,
                        &bot,
                        stop,
                    )
                    .await;
                }
                return DeviceFrame::Result {
                    id,
                    status: result.status,
                    output: result.output,
                    picture,
                };
            }
            let runtime = match bot_runtime(
                config,
                hidden,
                denied,
                runtimes,
                &bot,
                &access,
                working_dir.as_deref(),
                worker,
            ) {
                Ok(runtime) => runtime,
                Err(message) => return DeviceFrame::Failed { id, message },
            };
            // A Bot's shell gets no desktop handle: the screen is the
            // daemon's own, and a shell that could name a display would act
            // on the screen without a screen action the record sees. The
            // desktop's own programs are started with their display
            // internally.
            runtime.set_env(env);
            // The worker finds the running action here when the channel goes
            // away, so it can stop the child it owns.
            *current.lock().expect("current action lock") = Some(Arc::clone(&runtime));
            let span = action_span(traceparent.as_deref(), &bot);
            let result = {
                use tracing::Instrument as _;
                runtime
                    .execute(action.into())
                    .instrument(span.clone())
                    .await
            };
            span.in_scope(|| {
                tracing::debug!(
                    target: "neha::computer",
                    event = "computer.action",
                    bot_id = %bot,
                    status = ?result.status,
                    "a Computer action finished"
                );
            });
            *current.lock().expect("current action lock") = None;
            DeviceFrame::Result {
                id,
                status: result.status,
                output: result.output,
                picture: None,
            }
        }
        HostFrame::Read {
            id,
            bot,
            path,
            working_dir,
            access,
        } => {
            // The read uses the run's own access: a verification of a write an
            // interrupted full-access run may have made outside the Bot's
            // folder has to reach the same paths that run could.
            match bot_runtime(
                config,
                hidden,
                denied,
                runtimes,
                &bot,
                &access,
                working_dir.as_deref(),
                worker,
            ) {
                Ok(runtime) => match runtime.read_bytes(&path).await {
                    Ok(bytes) => DeviceFrame::Bytes {
                        id,
                        bytes: encode_bytes(&bytes),
                    },
                    Err(error) => DeviceFrame::Failed {
                        id,
                        message: error.to_string(),
                    },
                },
                Err(message) => DeviceFrame::Failed { id, message },
            }
        }
        HostFrame::Write {
            id,
            bot,
            path,
            bytes,
            access,
        } => {
            // A File delivery is chosen by the Space, so it stays inside the
            // Bot's folder whatever the run's access: full access only picks
            // the base runtime that opens no sandbox, and the delivery then
            // goes through the folder descriptor with no write roots.
            let opened: Result<LocalRuntime, String> = if worker {
                worker_base(config, &bot).and_then(|base| {
                    let folder = folder_for(&config.workspace, &bot)?;
                    base.with_working_dir(&folder.to_string_lossy())
                        .map_err(|error| error.to_string())
                })
            } else {
                match machine_base(config, hidden, denied, runtimes, &bot, access.full_access) {
                    Ok(base) => base
                        .with_machine_access(false, &[], None)
                        .map_err(|error| error.to_string()),
                    Err(message) => Err(message),
                }
            };
            match opened {
                Ok(runtime) => match decode_bytes(&bytes) {
                    Ok(bytes) => {
                        let length = bytes.len();
                        match runtime.write_bytes(&path, bytes).await {
                            Ok(()) => write_receipt(id, &path, length),
                            Err(error) => DeviceFrame::Failed {
                                id,
                                message: error.to_string(),
                            },
                        }
                    }
                    Err(message) => DeviceFrame::Failed { id, message },
                },
                Err(message) => DeviceFrame::Failed { id, message },
            }
        }
    }
}

/// Answers a Write that succeeded: the protocol has no dedicated receipt frame.
pub(super) fn write_receipt(id: u64, path: &str, bytes: usize) -> DeviceFrame {
    DeviceFrame::Result {
        id,
        status: ActionStatus::Succeeded,
        output: ToolOutput::full(format!("wrote {bytes} bytes to {path}")),
        picture: None,
    }
}

/// Encodes File bytes for a frame.
pub(super) fn encode_bytes(bytes: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(bytes)
}

/// Decodes File bytes from a frame.
pub(super) fn decode_bytes(text: &str) -> Result<Vec<u8>, String> {
    URL_SAFE_NO_PAD
        .decode(text)
        .map_err(|error| format!("the File bytes are not URL-safe base64: {error}"))
}

/// Sends one frame to the Space.
async fn send(socket: &mut Socket, frame: &DeviceFrame) -> Result<()> {
    let text = serde_json::to_string(frame).context("cannot write the frame")?;
    socket
        .send(Message::Text(text.into()))
        .await
        .context("cannot send the frame")
}

/// Returns the WebSocket address of one Space's Computer channel.
pub(super) fn socket_url(space_url: &str) -> Result<String> {
    let base = normalized_any_space_url(space_url)?;
    let socket = if let Some(rest) = base.strip_prefix("https://") {
        format!("wss://{rest}")
    } else if let Some(rest) = base.strip_prefix("http://") {
        format!("ws://{rest}")
    } else {
        bail!("the Space URL must start with http:// or https://");
    };

    Ok(format!("{socket}/api/computer/socket"))
}

/// Returns the WebSocket address a worker reaches its public Space through.
fn socket_url_worker(space_url: &str) -> Result<String> {
    let base = normalized_worker_url(space_url)?;
    let socket = if let Some(rest) = base.strip_prefix("https://") {
        format!("wss://{rest}")
    } else if let Some(rest) = base.strip_prefix("http://") {
        format!("ws://{rest}")
    } else {
        bail!("the Space URL must start with http:// or https://");
    };

    Ok(format!("{socket}/api/computer/socket"))
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use std::collections::HashMap;

    use neha_computer::{
        ActionStatus, ControlEvent, DesktopSettings, Desktops, DeviceFrame, HostFrame, ToolOutput,
        WirePicture,
    };
    use tokio::sync::mpsc;

    use super::{
        DesktopActivity, Draining, OUTBOUND_QUEUE_BYTES, PICTURE_NOT_SENT, SCREEN_IDLE_STOP,
        ScreenSession, Screens, close_screen, desktop_may_stop, queue_answer, retain_screen_task,
        retire_desktop_if_idle,
    };

    /// A succeeded screenshot result, with or without its picture.
    fn screenshot(with_picture: bool) -> DeviceFrame {
        DeviceFrame::Result {
            id: 3,
            status: ActionStatus::Succeeded,
            output: ToolOutput::full("screenshot 1x1 (4 bytes)"),
            picture: with_picture.then(|| WirePicture {
                media_type: "image/jpeg".to_owned(),
                bytes: "AAEC/w".to_owned(),
                width: 1,
                height: 1,
                display_width: 1,
                display_height: 1,
            }),
        }
    }

    /// The failure a screenshot result reports when its picture is dropped.
    fn picture_not_sent() -> DeviceFrame {
        DeviceFrame::Result {
            id: 3,
            status: ActionStatus::Failed,
            output: ToolOutput::full(PICTURE_NOT_SENT),
            picture: None,
        }
    }

    #[tokio::test]
    async fn a_picture_that_cannot_fit_the_answer_budget_is_reported_not_claimed() {
        // Leave room for a picture-less result but not for the picture.
        let with_picture = serde_json::to_string(&screenshot(true)).unwrap().len();
        let without_picture = serde_json::to_string(&picture_not_sent()).unwrap().len();
        assert!(with_picture > without_picture + 10);
        let outbound = AtomicUsize::new(OUTBOUND_QUEUE_BYTES - without_picture - 10);
        let (answers, mut queued) = mpsc::channel(4);

        assert!(queue_answer(&answers, &outbound, screenshot(true)).await);
        let (text, _) = queued.recv().await.expect("the fallback answer is queued");
        let answer: DeviceFrame = serde_json::from_str(&text).unwrap();
        assert_eq!(
            answer,
            picture_not_sent(),
            "a picture the queue cannot hold must not look like a success"
        );
    }

    #[test]
    fn closing_a_viewer_signals_it_and_keeps_its_entry_until_it_records_the_departure() {
        let screens: Screens = Arc::new(std::sync::Mutex::new(HashMap::new()));
        let (cancel, cancelled) = tokio::sync::watch::channel(false);
        screens.lock().unwrap().insert(
            "viewer".to_owned(),
            ScreenSession {
                bot: "bot".to_owned(),
                cancel,
            },
        );
        close_screen(&screens, "viewer");
        assert!(*cancelled.borrow(), "the viewer is told to end");
        // The serving task records the departure as the desktop's last
        // activity and only then removes its entry, so an idle check that is
        // already waiting cannot see zero viewers beside an old timestamp.
        assert!(
            screens.lock().unwrap().contains_key("viewer"),
            "the entry outlives the signal"
        );
    }

    #[test]
    fn a_desktop_stops_only_when_idle_and_unwatched() {
        let now = std::time::Instant::now();
        let activity = |last, in_flight| DesktopActivity {
            last,
            in_flight,
            reaping: false,
        };
        assert!(
            desktop_may_stop(None, false, false, now),
            "a desktop with no activity entry is idle"
        );
        assert!(
            !desktop_may_stop(Some(&activity(Some(now), 0)), true, false, now),
            "a viewer keeps the desktop up"
        );
        assert!(
            !desktop_may_stop(
                Some(&activity(Some(now - SCREEN_IDLE_STOP), 0)),
                false,
                true,
                now
            ),
            "a screen a User holds stays up through the reconnect grace"
        );
        assert!(
            !desktop_may_stop(Some(&activity(Some(now), 1)), false, false, now),
            "a screen action in flight keeps the desktop up"
        );
        assert!(
            !desktop_may_stop(Some(&activity(Some(now), 0)), false, false, now),
            "recent activity keeps the desktop up"
        );
        assert!(
            desktop_may_stop(
                Some(&activity(Some(now - SCREEN_IDLE_STOP), 0)),
                false,
                false,
                now
            ),
            "no viewer, no in-flight action, and a full idle interval stops it"
        );
        assert!(
            !desktop_may_stop(
                Some(&activity(
                    Some(now - SCREEN_IDLE_STOP + Duration::from_millis(1)),
                    0
                )),
                false,
                false,
                now
            ),
            "one instant under the interval keeps the desktop up"
        );
    }

    #[tokio::test]
    async fn an_acquisition_waits_for_the_retirement_of_the_desktop_it_raced() {
        let state = Arc::new(tokio::sync::Mutex::new(DesktopActivity {
            last: Some(std::time::Instant::now() - SCREEN_IDLE_STOP),
            in_flight: 0,
            reaping: true,
        }));
        // The idle check holds the state lock from its decision through the
        // stop; the stop is a gate the test releases, never a sleep.
        let gate = Arc::new(tokio::sync::Notify::new());
        let (retiring, retired) = tokio::sync::oneshot::channel();
        let reaper = tokio::spawn({
            let state = Arc::clone(&state);
            let gate = Arc::clone(&gate);
            async move {
                let stop = async move {
                    let _ = retiring.send(());
                    gate.notified().await;
                };
                retire_desktop_if_idle(&state, false, false, stop).await
            }
        });
        retired
            .await
            .expect("the decision is made and the stop begun");

        // A viewer arrives while the desktop retires: it must wait for the
        // stop before it touches the state, instead of acquiring the desktop
        // that is about to go away.
        let touched = Arc::new(AtomicBool::new(false));
        let viewer = tokio::spawn({
            let state = Arc::clone(&state);
            let touched = Arc::clone(&touched);
            async move {
                let mut activity = state.lock().await;
                activity.last = Some(std::time::Instant::now());
                touched.store(true, Ordering::SeqCst);
            }
        });
        tokio::task::yield_now().await;
        assert!(
            !touched.load(Ordering::SeqCst),
            "a viewer cannot acquire a desktop that is being retired"
        );

        gate.notify_one();
        assert!(reaper.await.unwrap(), "the idle desktop is retired");
        viewer.await.unwrap();
        assert!(
            touched.load(Ordering::SeqCst),
            "the viewer acquires the desktop once the retirement is over"
        );
        let activity = state.lock().await;
        assert!(
            !desktop_may_stop(Some(&activity), false, false, std::time::Instant::now()),
            "the fresh desktop starts its own idle interval"
        );
    }

    #[tokio::test]
    async fn a_channel_keeps_no_handle_for_a_screen_task_that_ended() {
        let draining: Draining = Arc::new(Mutex::new(Vec::new()));
        for _ in 0..5 {
            retain_screen_task(&draining, tokio::spawn(async {}));
        }
        // Let the finished viewer tasks report themselves, then count what one
        // more viewer's arrival keeps.
        while draining
            .lock()
            .unwrap()
            .iter()
            .any(|task| !task.is_finished())
        {
            tokio::task::yield_now().await;
        }
        let running = tokio::spawn(std::future::pending::<()>());
        retain_screen_task(&draining, running);
        assert_eq!(
            draining.lock().unwrap().len(),
            1,
            "the finished screen tasks are joined and forgotten, only the running one stays"
        );

        let tasks: Vec<_> = draining.lock().unwrap().drain(..).collect();
        for task in tasks {
            task.abort();
            let _ = task.await;
        }
    }

    #[tokio::test]
    async fn a_screenshot_result_queues_with_its_picture() {
        let outbound = AtomicUsize::new(0);
        let (answers, mut queued) = mpsc::channel(4);

        assert!(queue_answer(&answers, &outbound, screenshot(true)).await);
        let (text, _) = queued.recv().await.expect("the answer is queued");
        let answer: DeviceFrame = serde_json::from_str(&text).unwrap();
        assert!(
            matches!(
                answer,
                DeviceFrame::Result {
                    status: ActionStatus::Succeeded,
                    picture: Some(_),
                    ..
                }
            ),
            "{answer:?}"
        );
        assert_eq!(outbound.load(Ordering::SeqCst), text.len());
    }

    #[test]
    fn control_state_routes_input_only_for_the_controlled_session() {
        let mut controls = super::ControlState::default();
        let _ = controls.set("session-1", "bot-1", true, true, 0);
        assert!(controls.routes("session-1", "bot-1"));
        assert!(!controls.routes("session-2", "bot-1"));
        assert!(!controls.routes("session-1", "bot-2"));
        assert!(controls.is_held("bot-1"));
        assert!(!controls.is_held("bot-2"));

        // A newer session that took the Bot over is not cleared by a stale
        // release from the session it replaced, and that stale release owes
        // the screen no release of its own.
        assert_eq!(
            controls.set("session-2", "bot-1", true, true, 0),
            Some("session-1".to_owned()),
            "a newer session ends the control the older one had"
        );
        assert_eq!(
            controls.set("session-1", "bot-1", false, false, 0),
            None,
            "a stale release ends nothing"
        );
        assert!(controls.routes("session-2", "bot-1"));
        assert!(controls.is_held("bot-1"));

        let _ = controls.set("session-2", "bot-1", false, false, 0);
        assert!(!controls.is_held("bot-1"));
        assert!(!controls.routes("session-2", "bot-1"));
    }

    #[test]
    fn a_held_screen_lease_outlives_its_viewer_and_ends_on_release() {
        let mut controls = super::ControlState::default();
        let _ = controls.set("session-1", "bot-1", true, true, 0);
        assert!(controls.is_held("bot-1"));

        // The viewer left inside the grace: input routes nowhere, but the
        // screen still belongs to its User, so the desktop must stay up and
        // the Bot's screen actions stay paused.
        let _ = controls.set("session-1", "bot-1", false, true, 0);
        assert!(!controls.routes("session-1", "bot-1"));
        assert!(
            controls.is_held("bot-1"),
            "the grace keeps the screen held for its User"
        );

        // The release or the end of the grace gives the screen back.
        let _ = controls.set("session-1", "bot-1", false, false, 0);
        assert!(!controls.is_held("bot-1"));

        // A frame written before the lease field carried no truth about it:
        // it decodes as a plain release, so a screen nobody holds is free.
        let old = serde_json::from_value::<HostFrame>(serde_json::json!({
            "type": "control_mode",
            "session": "session-1",
            "bot": "bot-1",
            "controlled": false,
        }))
        .unwrap();
        assert_eq!(
            old,
            HostFrame::ControlMode {
                session: "session-1".to_owned(),
                bot: "bot-1".to_owned(),
                controlled: false,
                held: false,
                generation: 0,
            }
        );
    }

    #[test]
    fn a_control_notice_states_the_generation_screen_input_is_judged_against() {
        let controls = super::Controls::default();
        assert_eq!(
            controls.lock().unwrap().generation("bot-1"),
            None,
            "a Bot the Space never stated a generation for is unknown"
        );
        let desktops = Desktops::new(std::env::temp_dir(), DesktopSettings::default());
        let _ =
            super::apply_control_mode(&desktops, &controls, "session-1", "bot-1", true, true, 1);
        assert_eq!(controls.lock().unwrap().generation("bot-1"), Some(1));
        let _ =
            super::apply_control_mode(&desktops, &controls, "session-1", "bot-1", false, false, 3);
        assert_eq!(
            controls.lock().unwrap().generation("bot-1"),
            Some(3),
            "a release states the generation after the handoff it recorded"
        );
    }

    #[test]
    fn a_screen_input_is_stale_only_against_a_generation_the_worker_heard() {
        let controls = super::Controls::default();
        assert!(
            !super::screen_input_is_stale(&controls, "bot-1", Some(3)),
            "a generation the worker never heard cannot judge the action"
        );
        super::apply_control_mode(
            &Desktops::new(std::env::temp_dir(), DesktopSettings::default()),
            &controls,
            "session-1",
            "bot-1",
            true,
            true,
            3,
        );
        assert!(
            !super::screen_input_is_stale(&controls, "bot-1", Some(3)),
            "the generation the screen holds lets the action run"
        );
        assert!(
            super::screen_input_is_stale(&controls, "bot-1", Some(2)),
            "an older generation is a screen that changed hands"
        );
        assert!(
            !super::screen_input_is_stale(&controls, "bot-1", None),
            "an action that names no generation is not judged"
        );
    }

    #[test]
    fn ending_control_releases_the_keys_and_buttons_the_screen_holds() {
        // A viewer holds Shift and the left button down while it controls the
        // screen. The Space then releases the screen, and the interrupted
        // viewer never sent the releases the desktop is owed.
        let controls = super::Controls::default();
        let desktops = Desktops::new(std::env::temp_dir(), DesktopSettings::default());
        assert!(
            super::apply_control_mode(&desktops, &controls, "session-1", "bot-1", true, true, 0)
                .is_empty(),
            "taking control owes no release"
        );
        {
            let mut state = controls.lock().unwrap();
            for event in [
                ControlEvent::Key {
                    keysym: 0xffe1,
                    pressed: true,
                },
                ControlEvent::Key {
                    keysym: 0x41,
                    pressed: true,
                },
                ControlEvent::Key {
                    keysym: 0x41,
                    pressed: false,
                },
                ControlEvent::Button {
                    button: 1,
                    pressed: true,
                },
            ] {
                state.record_input("session-1", "bot-1", event);
            }
        }
        // The desktop never started in this test, so the releases are only
        // returned; a running desktop receives the same events.
        assert_eq!(
            super::apply_control_mode(&desktops, &controls, "session-1", "bot-1", false, true, 0),
            [
                ControlEvent::Key {
                    keysym: 0xffe1,
                    pressed: false,
                },
                ControlEvent::Button {
                    button: 1,
                    pressed: false,
                },
            ],
            "the held Shift and button go up, and the letter already up is not released again"
        );
        assert!(
            super::apply_control_mode(&desktops, &controls, "session-1", "bot-1", false, true, 0)
                .is_empty(),
            "one release is owed and sent once"
        );
        // The lease the grace keeps is not control: the screen stays held for
        // its User while nothing is still down on it.
        assert!(controls.lock().unwrap().is_held("bot-1"));
    }

    #[test]
    fn a_watcher_that_leaves_releases_nothing_the_controller_holds() {
        // One session controls the Bot's screen and holds Shift down. A
        // watch-only session of the same screen closes; its departure must
        // not put up the controller's key or button.
        let controls = super::Controls::default();
        let desktops = Desktops::new(std::env::temp_dir(), DesktopSettings::default());
        let _ =
            super::apply_control_mode(&desktops, &controls, "controller", "bot-1", true, true, 0);
        controls.lock().unwrap().record_input(
            "controller",
            "bot-1",
            ControlEvent::Key {
                keysym: 0xffe1,
                pressed: true,
            },
        );
        assert!(
            super::viewer_departed(&desktops, &controls, "watcher").is_empty(),
            "a watcher never injected input, so its departure owes no release"
        );
        assert_eq!(
            super::viewer_departed(&desktops, &controls, "controller"),
            [ControlEvent::Key {
                keysym: 0xffe1,
                pressed: false,
            }],
            "the controller's own held key comes up when it goes"
        );
    }

    #[test]
    fn a_new_controller_releases_only_the_session_it_replaced() {
        let controls = super::Controls::default();
        let desktops = Desktops::new(std::env::temp_dir(), DesktopSettings::default());
        let _ =
            super::apply_control_mode(&desktops, &controls, "session-1", "bot-1", true, true, 0);
        controls.lock().unwrap().record_input(
            "session-1",
            "bot-1",
            ControlEvent::Button {
                button: 1,
                pressed: true,
            },
        );
        // A newer session takes the screen: only the session it replaced owes
        // its held input, and the new session starts with nothing down.
        assert_eq!(
            super::apply_control_mode(&desktops, &controls, "session-2", "bot-1", true, true, 0),
            [ControlEvent::Button {
                button: 1,
                pressed: false,
            }]
        );
        assert!(
            super::viewer_departed(&desktops, &controls, "session-1").is_empty(),
            "the replaced session already released its input"
        );
        controls.lock().unwrap().record_input(
            "session-2",
            "bot-1",
            ControlEvent::Key {
                keysym: 0x41,
                pressed: true,
            },
        );
        assert_eq!(
            super::viewer_departed(&desktops, &controls, "session-2"),
            [ControlEvent::Key {
                keysym: 0x41,
                pressed: false,
            }],
            "the new session's own held key comes up"
        );
    }

    #[test]
    fn every_screen_a_channel_ends_puts_up_what_it_holds() {
        let controls = super::Controls::default();
        {
            let mut state = controls.lock().unwrap();
            let _ = state.set("session-1", "bot-1", true, true, 0);
            let _ = state.set("session-2", "bot-2", true, true, 0);
            state.record_input(
                "session-1",
                "bot-1",
                ControlEvent::Key {
                    keysym: 0xffe1,
                    pressed: true,
                },
            );
            state.record_input(
                "session-2",
                "bot-2",
                ControlEvent::Button {
                    button: 3,
                    pressed: true,
                },
            );
        }
        let desktops = Desktops::new(std::env::temp_dir(), DesktopSettings::default());
        super::release_all_control(&desktops, &controls);
        let mut state = controls.lock().unwrap();
        assert!(
            state.release_input("session-1").is_none(),
            "session-1 owes no release"
        );
        assert!(
            state.release_input("session-2").is_none(),
            "session-2 owes no release"
        );
    }
}
