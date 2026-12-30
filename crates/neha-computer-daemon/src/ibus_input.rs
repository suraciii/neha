//! The Hosted desktop's in-process IBus engine.
//!
//! A Hosted desktop runs one private `ibus-daemon` on the socket under
//! `/tmp/neha-ibus-<display>`. This module connects to that bus, exports an
//! IBus factory and engine object, registers a component in memory, and makes
//! the engine named [`ENGINE_NAME`] the daemon's global engine. No component
//! XML and no second engine process are involved: the daemon owns the
//! component's lifetime on this connection, so dropping [`IbusInput`] removes
//! it and stops the engine's thread.
//!
//! The text path triggers commits in this process: [`IbusInput::commit`] asks
//! the engine's connection to emit IBus's `CommitText` signal and waits only
//! for that D-Bus signal to leave this process. No X key event, keyboard-map
//! change, or sentinel key is involved.
//!
//! The engine is still a normal IBus engine: clients send unrelated keys
//! through the daemon, and Chromium on the Hosted desktop connects with its
//! GTK IBus module (`GTK_IM_MODULE=ibus`) to receive `CommitText`. The daemon
//! needs no XIM server. Every key passes through to the client.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use zbus::{Connection, OwnedObjectPath, OwnedVariant, Type, Variant, interface};
use zeroize::Zeroize;

/// The engine name the daemon activates and the clients see.
const ENGINE_NAME: &str = "neha";
/// The in-memory component that carries the engine description.
const COMPONENT_NAME: &str = "org.freedesktop.IBus.Neha";
/// How long one in-process chunk may wait for the D-Bus signal to leave.
const COMMIT_TIMEOUT: Duration = Duration::from_secs(15);
/// The object path of the single pre-created engine the factory returns.
const ENGINE_PATH: &str = "/org/freedesktop/IBus/Engine/1";
/// The object path the daemon calls for `CreateEngine`.
const FACTORY_PATH: &str = "/org/freedesktop/IBus/Factory";
/// The daemon's own object carrying `RegisterComponent` and `SetGlobalEngine`.
const IBUS_PATH: &str = "/org/freedesktop/IBus";
/// The daemon's well-known name and object interface.
const IBUS_SERVICE: &str = "org.freedesktop.IBus";
/// The engine interface carrying `ProcessKeyEvent` and the focus methods.
const ENGINE_INTERFACE: &str = "org.freedesktop.IBus.Engine";
/// How long a fresh desktop may take to make its private bus answer.
const START_TIMEOUT: Duration = Duration::from_secs(3);

/// Optional one-shot per-display timeout override used by unit tests whose
/// fake `ibus-daemon` script intentionally never answers, while real
/// `ibus-daemon` tests keep the full [`START_TIMEOUT`].
#[cfg(test)]
pub(crate) fn set_next_start_timeout_for_display(display: u16, timeout: Duration) {
    test_start_timeouts()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .insert(address(display), timeout);
}

#[cfg(test)]
fn test_start_timeouts() -> &'static Mutex<HashMap<String, Duration>> {
    static OVERRIDES: std::sync::OnceLock<Mutex<HashMap<String, Duration>>> =
        std::sync::OnceLock::new();
    OVERRIDES.get_or_init(|| Mutex::new(HashMap::new()))
}

fn start_timeout_for(_bus_address: &str) -> Duration {
    #[cfg(test)]
    if let Some(timeout) = test_start_timeouts()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .remove(_bus_address)
    {
        return timeout;
    }
    START_TIMEOUT
}
/// The pause between connection attempts while the daemon binds its socket.
const CONNECT_RETRY: Duration = Duration::from_millis(50);
/// The socket path a desktop's private IBus daemon listens on.
///
/// This is the single source of truth for the daemon's `--address`, the
/// browser's `IBUS_ADDRESS`, and the engine's connection.
pub(crate) fn bus_path(display: u16) -> PathBuf {
    PathBuf::from(format!("/tmp/neha-ibus-{display}/bus.sock"))
}

/// The D-Bus address that names [`bus_path`]'s socket.
pub(crate) fn address(display: u16) -> String {
    format!("unix:path={}", bus_path(display).display())
}

/// Cancellation flag for one Hosted IBus start attempt.
///
/// A cancelled start must never register its engine on a replacement daemon
/// that later binds the same display's bus. The flag is checked through the
/// connect and registration steps, and the retry sleep wakes immediately when
/// the caller cancels the attempt.
#[derive(Clone, Default)]
pub(crate) struct StartCancel {
    cancelled: Arc<AtomicBool>,
    notify: Arc<tokio::sync::Notify>,
}

impl StartCancel {
    /// Returns a flag that has not been cancelled.
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Asks the start attempt to stop before registering anything.
    pub(crate) fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
        self.notify.notify_one();
    }

    /// Whether cancellation was requested.
    pub(crate) fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }

    async fn cancelled(&self) {
        loop {
            if self.is_cancelled() {
                return;
            }
            let notified = self.notify.notified();
            tokio::pin!(notified);
            if self.is_cancelled() {
                return;
            }
            notified.await;
        }
    }
}

fn start_cancelled() -> String {
    "the private IBus engine start was cancelled".to_owned()
}

fn ensure_starting(cancel: &StartCancel) -> Result<(), String> {
    if cancel.is_cancelled() {
        Err(start_cancelled())
    } else {
        Ok(())
    }
}

/// Plaintext submitted to the engine, zeroed when it goes away.
///
/// The request queue holds the text until the engine thread has sent the
/// `CommitText` signal; the wire variant borrows this buffer instead of
/// copying it, so zeroing this one buffer clears the retained plaintext.
#[derive(Clone, Debug)]
struct SecretText(String);

impl SecretText {
    fn new(text: &str) -> Self {
        Self(text.to_owned())
    }

    fn as_str(&self) -> &str {
        &self.0
    }

    fn zeroize(&mut self) {
        self.0.zeroize();
    }
}

impl Drop for SecretText {
    fn drop(&mut self) {
        self.zeroize();
    }
}

/// One in-process CommitText request for the engine's D-Bus connection.
struct CommitRequest {
    text: SecretText,
    reply: std::sync::mpsc::SyncSender<Result<(), String>>,
}

/// The engine focus and connection state shared with the engine thread.
struct Shared {
    state: Mutex<State>,
}

/// Whether the daemon currently gives the engine focus, and whether it closed.
struct State {
    focused: bool,
    closed: bool,
}

impl Shared {
    fn new() -> Self {
        Self {
            state: Mutex::new(State {
                focused: false,
                closed: false,
            }),
        }
    }

    /// Locks the state; the engine never panics while holding it.
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn focused(&self) -> bool {
        let state = self.lock();
        state.focused && !state.closed
    }

    fn set_focused(&self, focused: bool) {
        let mut state = self.lock();
        state.focused = focused;
    }

    fn close(&self) {
        let mut state = self.lock();
        state.closed = true;
    }
}

/// The IBus engine object the daemon calls on the private bus.
struct Engine {
    shared: Arc<Shared>,
}

#[interface(name = "org.freedesktop.IBus.Engine")]
impl Engine {
    /// Lets every key reach the client; text commits are triggered in-process.
    async fn process_key_event(&self, _keyval: u32, _keycode: u32, _state: u32) -> bool {
        false
    }

    async fn focus_in(&self) {
        self.shared.set_focused(true);
    }

    async fn focus_in_id(&self, _object_path: &str, _client: &str) {
        self.shared.set_focused(true);
    }

    async fn focus_out(&self) {
        self.shared.set_focused(false);
    }

    async fn focus_out_id(&self, _object_path: &str) {
        self.shared.set_focused(false);
    }

    async fn reset(&self) {}

    async fn enable(&self) {}

    async fn disable(&self) {}

    async fn destroy(&self) {}

    async fn set_cursor_location(&self, _x: i32, _y: i32, _w: i32, _h: i32) {}

    async fn set_capabilities(&self, _caps: u32) {}

    async fn set_surrounding_text(&self, _text: OwnedVariant, _cursor_pos: u32, _anchor_pos: u32) {}

    async fn process_hand_writing_event(&self, _coordinates: Vec<f64>) {}

    async fn cancel_hand_writing(&self, _n_strokes: u32) {}

    async fn property_activate(&self, _name: &str, _state: u32) {}

    async fn property_show(&self, _name: &str) {}

    async fn property_hide(&self, _name: &str) {}

    async fn candidate_clicked(&self, _index: u32, _button: u32, _state: u32) {}

    async fn page_up(&self) {}

    async fn page_down(&self) {}

    async fn cursor_up(&self) {}

    async fn cursor_down(&self) {}

    async fn panel_extension_received(&self, _event: OwnedVariant) {}

    async fn panel_extension_register_keys(&self, _data: OwnedVariant) {}

    /// The daemon asks this before choosing `FocusIn` or `FocusInId`; this
    /// engine tracks plain focus, as the probe engine did.
    #[zbus(property)]
    fn focus_id(&self) -> bool {
        false
    }

    /// The daemon asks whether it should stream surrounding text; no.
    #[zbus(property)]
    fn active_surrounding_text(&self) -> bool {
        false
    }

    /// The daemon writes the client's content purpose and hints here.
    #[zbus(property)]
    fn set_content_type(&self, _content_type: (u32, u32)) {}
}

/// The factory the daemon calls to create an engine object.
struct Factory;

#[interface(name = "org.freedesktop.IBus.Factory")]
impl Factory {
    async fn create_engine(&self, name: &str) -> zbus::fdo::Result<OwnedObjectPath> {
        if name != ENGINE_NAME {
            return Err(zbus::fdo::Error::Failed(format!(
                "this factory has no engine named {name}"
            )));
        }
        OwnedObjectPath::try_from(ENGINE_PATH)
            .map_err(|error| zbus::fdo::Error::Failed(error.to_string()))
    }
}

// The IBus wire structs. Each starts with its serializable class name and an
// attachments dictionary, then the fields IBus serializes in a fixed order;
// the field order below is that order and the signatures are asserted in the
// tests. The types are only ever serialized, so they carry no Deserialize.

/// `IBusAttribute` and `IBusAttrList` payloads are variants; only the empty
/// attribute list is built.
#[derive(Clone, Debug, Type, Variant, OwnedVariant)]
struct IbusAttrList {
    type_name: String,
    attachments: HashMap<String, OwnedVariant>,
    attributes: Vec<OwnedVariant>,
}

/// `IBusText`: `(sa{sv}sv)`, the payload of `CommitText`.
///
/// The text is borrowed from the zeroizing [`CommitRequest`] buffer: the
/// serialized variant never retains an owned copy of the plaintext.
#[derive(Debug, Type)]
struct IbusText<'a> {
    type_name: &'a str,
    attachments: HashMap<String, OwnedVariant>,
    text: &'a str,
    attr_list: OwnedVariant,
}

/// `IBusEngineDesc`: `(sa{sv}ssssssssusssssssss)`.
#[derive(Clone, Debug, Type, Variant, OwnedVariant)]
struct IbusEngineDesc {
    type_name: String,
    attachments: HashMap<String, OwnedVariant>,
    engine_name: String,
    longname: String,
    description: String,
    language: String,
    license: String,
    author: String,
    icon: String,
    layout: String,
    rank: u32,
    hotkeys: String,
    symbol: String,
    setup: String,
    layout_variant: String,
    layout_option: String,
    version: String,
    textdomain: String,
    icon_prop_key: String,
}

/// `IBusComponent`: `(sa{sv}ssssssssavav)`.
#[derive(Clone, Debug, Type, Variant, OwnedVariant)]
struct IbusComponent {
    type_name: String,
    attachments: HashMap<String, OwnedVariant>,
    name: String,
    description: String,
    version: String,
    license: String,
    author: String,
    homepage: String,
    exec: String,
    textdomain: String,
    observed_paths: Vec<OwnedVariant>,
    engines: Vec<OwnedVariant>,
}

impl<'a> IbusText<'a> {
    fn new(text: &'a str) -> Result<Self, String> {
        let attr_list = OwnedVariant::try_from(IbusAttrList {
            type_name: "IBusAttrList".to_owned(),
            attachments: HashMap::new(),
            attributes: Vec::new(),
        })
        .map_err(|error| format!("could not encode the IBus text attributes: {error}"))?;
        Ok(Self {
            type_name: "IBusText",
            attachments: HashMap::new(),
            text,
            attr_list,
        })
    }

    fn into_variant(self) -> Result<Variant<'a>, String> {
        let structure = zbus::wire::StructureBuilder::new()
            .add_field(self.type_name)
            .add_field(self.attachments)
            .add_field(self.text)
            .add_field(self.attr_list)
            .build()
            .map_err(|error| format!("could not encode the IBus CommitText payload: {error}"))?;
        Ok(Variant::from(structure))
    }
}

impl IbusEngineDesc {
    fn neha() -> Self {
        Self {
            type_name: "IBusEngineDesc".to_owned(),
            attachments: HashMap::new(),
            engine_name: ENGINE_NAME.to_owned(),
            longname: "Neha".to_owned(),
            description: "Neha hosted desktop input".to_owned(),
            language: "en".to_owned(),
            license: "MIT".to_owned(),
            author: "Neha".to_owned(),
            icon: String::new(),
            layout: "us".to_owned(),
            rank: 0,
            hotkeys: String::new(),
            symbol: String::new(),
            setup: String::new(),
            layout_variant: String::new(),
            layout_option: String::new(),
            version: String::new(),
            textdomain: String::new(),
            icon_prop_key: String::new(),
        }
    }
}

/// Builds the in-memory component the daemon registers.
///
/// `exec` is empty: the daemon resolves this component's engine through the
/// factory on the registering connection and never launches an executable.
fn component_variant() -> Result<OwnedVariant, String> {
    let engine_desc = OwnedVariant::try_from(IbusEngineDesc::neha())
        .map_err(|error| format!("could not encode the IBus engine description: {error}"))?;
    let component = IbusComponent {
        type_name: "IBusComponent".to_owned(),
        attachments: HashMap::new(),
        name: COMPONENT_NAME.to_owned(),
        description: "Neha hosted desktop input".to_owned(),
        version: env!("CARGO_PKG_VERSION").to_owned(),
        license: "MIT".to_owned(),
        author: "Neha".to_owned(),
        homepage: String::new(),
        exec: String::new(),
        textdomain: String::new(),
        observed_paths: Vec::new(),
        engines: vec![engine_desc],
    };
    OwnedVariant::try_from(component)
        .map_err(|error| format!("could not encode the IBus component: {error}"))
}

/// A connected, registered IBus engine for one Hosted desktop.
///
/// The engine runs on its own thread with a current-thread Tokio runtime, so
/// the synchronous caller can block in [`IbusInput::commit`] without
/// starving the D-Bus connection that emits `CommitText`. The handle is
/// `Send + Sync` and may be shared behind an `Arc`. Dropping it closes the
/// connection, unregisters the component with the daemon, and joins the
/// thread.
pub(crate) struct IbusInput {
    shared: Arc<Shared>,
    shutdown: tokio::sync::watch::Sender<bool>,
    commits: tokio::sync::mpsc::UnboundedSender<CommitRequest>,
    /// Held while this engine owns its display's input-method directory.
    _display_lock: Option<tokio::sync::OwnedMutexGuard<()>>,
    thread: Option<JoinHandle<()>>,
}

impl IbusInput {
    /// Builds a handle whose engine thread waits for a test to release it.
    ///
    /// Dropping the handle joins that thread, so a test can observe whether a
    /// caller blocks a Tokio worker while stopping the engine.
    #[cfg(test)]
    pub(crate) fn stalled_for_test(
        entered: std::sync::mpsc::Sender<()>,
        release: std::sync::mpsc::Receiver<()>,
    ) -> Self {
        let (commits, _requests) = tokio::sync::mpsc::unbounded_channel();
        let (shutdown, _shutdown_rx) = tokio::sync::watch::channel(false);
        let thread = thread::Builder::new()
            .name("neha-ibus-test".to_owned())
            .spawn(move || {
                let _ = entered.send(());
                let _ = release.recv();
            })
            .expect("the test engine thread starts");
        Self {
            shared: Arc::new(Shared::new()),
            shutdown,
            commits,
            _display_lock: None,
            thread: Some(thread),
        }
    }

    /// Connects to the desktop's private bus and activates the Neha engine.
    ///
    /// The daemon may still be starting, so connection and activation are
    /// retried until [`START_TIMEOUT`]. On success the daemon has accepted the
    /// component, created the engine through the factory, and made it the
    /// global engine. On failure no background thread or registration is left
    /// behind, and the caller keeps its XTest fallback. A cancelled attempt
    /// stops before registering on whichever daemon may have bound the bus.
    pub(crate) fn start(display: u16, cancel: StartCancel) -> Result<Self, String> {
        ensure_starting(&cancel)?;
        let shared = Arc::new(Shared::new());
        let (shutdown, shutdown_rx) = tokio::sync::watch::channel(false);
        let (ready, registered) = std::sync::mpsc::channel::<Result<(), String>>();
        let (commits, commit_requests) = tokio::sync::mpsc::unbounded_channel();
        let thread_shared = Arc::clone(&shared);
        let thread_cancel = cancel.clone();
        let bus_address = address(display);
        let handle = thread::Builder::new()
            .name(format!("neha-ibus-{display}"))
            .spawn(move || {
                run_engine_thread(
                    thread_shared,
                    bus_address,
                    ready,
                    shutdown_rx,
                    commit_requests,
                    thread_cancel,
                );
            })
            .map_err(|error| format!("could not spawn the IBus engine thread: {error}"))?;
        match registered.recv() {
            Ok(Ok(())) => Ok(Self {
                shared,
                shutdown,
                commits,
                _display_lock: None,
                thread: Some(handle),
            }),
            Ok(Err(error)) => {
                let _ = handle.join();
                Err(error)
            }
            Err(_) => {
                let _ = handle.join();
                Err("the IBus engine thread ended before it registered".to_owned())
            }
        }
    }

    /// Whether the daemon has given this engine focus.
    pub(crate) fn focused(&self) -> bool {
        self.shared.focused()
    }

    /// Keeps this display's input-method start serialized until the engine
    /// and its daemon are gone.
    pub(crate) fn hold_display_lock(&mut self, guard: tokio::sync::OwnedMutexGuard<()>) {
        self._display_lock = Some(guard);
    }

    /// Emits `CommitText` for one chunk through this engine's connection.
    ///
    /// The engine thread emits the signal in request order and replies once
    /// it has left this process; the daemon then routes it to the focused
    /// client. Refuses text while the engine is unfocused or closed.
    pub(crate) fn commit(&self, text: &str) -> Result<(), String> {
        let (reply, response) = std::sync::mpsc::sync_channel(1);
        self.commits
            .send(CommitRequest {
                text: SecretText::new(text),
                reply,
            })
            .map_err(|_| "the IBus engine thread is gone".to_owned())?;
        match response.recv_timeout(COMMIT_TIMEOUT) {
            Ok(result) => result,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                Err("timed out waiting for the IBus engine to emit CommitText".to_owned())
            }
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                Err("the IBus engine closed before emitting CommitText".to_owned())
            }
        }
    }
}

impl Drop for IbusInput {
    fn drop(&mut self) {
        self.shared.close();
        let _ = self.shutdown.send(true);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Runs the engine's D-Bus connection until shutdown or the bus disappears.
fn run_engine_thread(
    shared: Arc<Shared>,
    bus_address: String,
    ready: std::sync::mpsc::Sender<Result<(), String>>,
    mut shutdown: tokio::sync::watch::Receiver<bool>,
    mut commit_requests: tokio::sync::mpsc::UnboundedReceiver<CommitRequest>,
    cancel: StartCancel,
) {
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => {
            shared.close();
            let _ = ready.send(Err(format!(
                "could not start the IBus engine runtime: {error}"
            )));
            return;
        }
    };
    let connection =
        match runtime.block_on(activate::<RealBus>(shared.clone(), &bus_address, &cancel)) {
            Ok(connection) => connection,
            Err(error) => {
                shared.close();
                let _ = ready.send(Err(error));
                return;
            }
        };
    if cancel.is_cancelled() {
        shared.close();
        drop(connection);
        let _ = ready.send(Err(start_cancelled()));
        return;
    }
    if ready.send(Ok(())).is_err() {
        shared.close();
        return;
    }
    runtime.block_on(async {
        loop {
            tokio::select! {
                biased;
                () = wait_cancelled(&mut shutdown) => break,
                () = connection.closed() => break,
                request = commit_requests.recv() => {
                    let Some(request) = request else { break };
                    let result = if !shared.focused() {
                        Err("the IBus engine does not have focus".to_owned())
                    } else {
                        match IbusText::new(request.text.as_str())
                            .and_then(IbusText::into_variant)
                        {
                            Ok(variant) => {
                                guarded_emit(
                                    &mut shutdown,
                                    connection.emit_signal(
                                        None::<&str>,
                                        ENGINE_PATH,
                                        ENGINE_INTERFACE,
                                        "CommitText",
                                        &(variant,),
                                    ),
                                )
                                .await
                            }
                            Err(error) => Err(error),
                        }
                    };
                    let cancelled = *shutdown.borrow();
                    let _ = request.reply.send(result);
                    if cancelled {
                        break;
                    }
                }
            }
        }
    });
    shared.close();
}

/// Resolves when the owner asks the engine thread to stop.
async fn wait_cancelled(shutdown: &mut tokio::sync::watch::Receiver<bool>) {
    if *shutdown.borrow() {
        return;
    }
    let _ = shutdown.changed().await;
}

/// Emits one signal, stopping as soon as shutdown is requested.
async fn guarded_emit<F>(
    shutdown: &mut tokio::sync::watch::Receiver<bool>,
    emit: F,
) -> Result<(), String>
where
    F: std::future::Future<Output = zbus::Result<()>>,
{
    tokio::select! {
        biased;
        () = wait_cancelled(shutdown) => {
            Err("the IBus engine closed before emitting CommitText".to_owned())
        }
        emitted = tokio::time::timeout(COMMIT_TIMEOUT, emit) => match emitted {
            Ok(Ok(())) => Ok(()),
            Ok(Err(error)) => Err(format!("the CommitText signal failed: {error}")),
            Err(_) => Err("timed out emitting the CommitText signal".to_owned()),
        },
    }
}

/// The private-bus operations one activation attempt performs.
///
/// Production uses [`RealBus`]; tests substitute a scripted bus to prove a
/// cancelled attempt that outlives its caller cannot register on a
/// replacement daemon bound to the same display's bus address.
#[allow(async_fn_in_trait)]
trait EngineBus {
    type Connection;

    async fn connect(bus_address: &str) -> Result<Self::Connection, String>;
    async fn export_objects(
        connection: &Self::Connection,
        shared: Arc<Shared>,
    ) -> Result<(), String>;
    async fn register_component(
        connection: &Self::Connection,
        component: OwnedVariant,
    ) -> Result<(), String>;
    async fn set_global_engine(connection: &Self::Connection) -> Result<(), String>;
}

/// The real private IBus daemon connection.
struct RealBus;

impl EngineBus for RealBus {
    type Connection = Connection;

    async fn connect(bus_address: &str) -> Result<Connection, String> {
        zbus::connection::Builder::address(bus_address)
            .build()
            .await
            .map_err(|error| format!("could not connect to the private IBus bus: {error}"))
    }

    async fn export_objects(connection: &Connection, shared: Arc<Shared>) -> Result<(), String> {
        connection
            .object_server()
            .at(ENGINE_PATH, Engine { shared })
            .await
            .map_err(|error| format!("could not export the IBus engine object: {error}"))?;
        connection
            .object_server()
            .at(FACTORY_PATH, Factory)
            .await
            .map_err(|error| format!("could not export the IBus factory object: {error}"))?;
        Ok(())
    }

    async fn register_component(
        connection: &Connection,
        component: OwnedVariant,
    ) -> Result<(), String> {
        connection
            .call_method(
                Some(IBUS_SERVICE),
                IBUS_PATH,
                Some(IBUS_SERVICE),
                "RegisterComponent",
                &(component,),
            )
            .await
            .map_err(|error| format!("the IBus daemon refused the Neha component: {error}"))?;
        Ok(())
    }

    async fn set_global_engine(connection: &Connection) -> Result<(), String> {
        connection
            .call_method(
                Some(IBUS_SERVICE),
                IBUS_PATH,
                Some(IBUS_SERVICE),
                "SetGlobalEngine",
                &(ENGINE_NAME,),
            )
            .await
            .map_err(|error| {
                format!("the IBus daemon could not activate the Neha engine: {error}")
            })?;
        Ok(())
    }
}

/// Connects and activates the engine, retrying while the daemon comes up.
async fn activate<B: EngineBus>(
    shared: Arc<Shared>,
    bus_address: &str,
    cancel: &StartCancel,
) -> Result<B::Connection, String> {
    let deadline = tokio::time::Instant::now() + start_timeout_for(bus_address);
    let mut last_error = "the private IBus daemon did not answer".to_owned();
    loop {
        ensure_starting(cancel)?;
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            return Err(format!(
                "the private IBus daemon did not accept the Neha engine: {last_error}"
            ));
        }
        let attempt = tokio::select! {
            biased;
            () = cancel.cancelled() => return Err(start_cancelled()),
            result = tokio::time::timeout(
                remaining,
                register_and_activate::<B>(shared.clone(), bus_address, cancel),
            ) => result,
        };
        match attempt {
            Ok(Ok(connection)) => {
                ensure_starting(cancel)?;
                return Ok(connection);
            }
            Ok(Err(error)) => {
                if cancel.is_cancelled() {
                    return Err(start_cancelled());
                }
                last_error = error;
            }
            Err(_) => {
                if cancel.is_cancelled() {
                    return Err(start_cancelled());
                }
                return Err(format!(
                    "the private IBus daemon did not accept the Neha engine in time: {last_error}"
                ));
            }
        }
        ensure_starting(cancel)?;
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            return Err(format!(
                "the private IBus daemon did not accept the Neha engine: {last_error}"
            ));
        }
        tokio::select! {
            biased;
            () = cancel.cancelled() => return Err(start_cancelled()),
            () = tokio::time::sleep(CONNECT_RETRY.min(remaining)) => {}
        }
    }
}

/// One connection attempt: export the objects, register, and activate.
async fn register_and_activate<B: EngineBus>(
    shared: Arc<Shared>,
    bus_address: &str,
    cancel: &StartCancel,
) -> Result<B::Connection, String> {
    ensure_starting(cancel)?;
    let connection = B::connect(bus_address).await?;
    ensure_starting(cancel)?;
    B::export_objects(&connection, shared).await?;
    ensure_starting(cancel)?;
    let component = component_variant()?;
    ensure_starting(cancel)?;
    B::register_component(&connection, component).await?;
    ensure_starting(cancel)?;
    B::set_global_engine(&connection).await?;
    ensure_starting(cancel)?;
    Ok(connection)
}

#[cfg(test)]
mod tests {
    use super::*;

    static FAKE_BUS: std::sync::OnceLock<FakeBusState> = std::sync::OnceLock::new();

    fn fake_bus() -> &'static FakeBusState {
        FAKE_BUS.get_or_init(FakeBusState::default)
    }

    #[derive(Default)]
    struct FakeBusState {
        next_connection: std::sync::atomic::AtomicUsize,
        registered: Mutex<Vec<usize>>,
        activated: Mutex<Vec<usize>>,
        export_started: Mutex<Option<tokio::sync::oneshot::Sender<()>>>,
        export_release: Mutex<Option<tokio::sync::oneshot::Receiver<()>>>,
    }

    struct FakeBus;

    impl EngineBus for FakeBus {
        type Connection = usize;

        async fn connect(_bus_address: &str) -> Result<usize, String> {
            Ok(fake_bus()
                .next_connection
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst))
        }

        async fn export_objects(connection: &usize, _shared: Arc<Shared>) -> Result<(), String> {
            if *connection == 0 {
                let started = { fake_bus().export_started.lock().unwrap().take() };
                if let Some(started) = started {
                    let _ = started.send(());
                }
                let release = { fake_bus().export_release.lock().unwrap().take() };
                if let Some(release) = release {
                    let _ = release.await;
                }
            }
            Ok(())
        }

        async fn register_component(
            connection: &usize,
            _component: OwnedVariant,
        ) -> Result<(), String> {
            fake_bus().registered.lock().unwrap().push(*connection);
            Ok(())
        }

        async fn set_global_engine(connection: &usize) -> Result<(), String> {
            fake_bus().activated.lock().unwrap().push(*connection);
            Ok(())
        }
    }

    #[tokio::test]
    async fn a_cancelled_start_cannot_register_on_a_replacement_daemon_for_the_same_display() {
        let state = fake_bus();
        state
            .next_connection
            .store(0, std::sync::atomic::Ordering::SeqCst);
        state.registered.lock().unwrap().clear();
        state.activated.lock().unwrap().clear();
        let (started_tx, started_rx) = tokio::sync::oneshot::channel();
        let (release_tx, release_rx) = tokio::sync::oneshot::channel();
        *state.export_started.lock().unwrap() = Some(started_tx);
        *state.export_release.lock().unwrap() = Some(release_rx);
        let address = "unix:path=/tmp/neha-ibus-same-display/bus.sock";
        let old_cancel = StartCancel::new();
        let old = activate::<FakeBus>(Arc::new(Shared::new()), address, &old_cancel);
        tokio::pin!(old);
        tokio::select! {
            started = started_rx => {
                started.expect("the old attempt connects and starts exporting");
            }
            result = &mut old => {
                panic!("the old attempt finished before cancellation: {result:?}");
            }
        }
        old_cancel.cancel();
        // The replacement daemon binds the same display's bus address while
        // the cancelled attempt is still inside its export call.
        let replacement =
            activate::<FakeBus>(Arc::new(Shared::new()), address, &StartCancel::new())
                .await
                .expect("the replacement registers on the same display bus");
        assert_eq!(replacement, 1, "the old attempt took connection 0");
        let _ = release_tx.send(());
        let old_result = old.await;
        assert!(
            old_result.is_err(),
            "the cancelled attempt must not complete activation"
        );
        assert_eq!(
            state.registered.lock().unwrap().as_slice(),
            &[replacement],
            "the cancelled attempt must not register on the replacement daemon"
        );
        assert_eq!(
            state.activated.lock().unwrap().as_slice(),
            &[replacement],
            "the cancelled attempt must not make itself the global engine"
        );
    }

    #[test]
    #[allow(unsafe_code)]
    fn secret_text_zeroizes_its_plaintext_buffer() {
        let mut secret = SecretText::new("vault-secret-text");
        let pointer = secret.0.as_ptr();
        let capacity = secret.0.capacity();
        secret.zeroize();
        assert!(secret.0.is_empty());
        // The allocation is still owned by the string; zeroizing cleared its
        // length and every byte up to its capacity.
        let bytes = unsafe { std::slice::from_raw_parts(pointer, capacity) };
        assert!(
            bytes.iter().all(|byte| *byte == 0),
            "the plaintext bytes are cleared"
        );
    }

    #[test]
    fn ibus_wire_signatures_match_the_protocol() {
        assert_eq!(IbusAttrList::SIGNATURE.to_string(), "(sa{sv}av)");
        assert_eq!(IbusText::SIGNATURE.to_string(), "(sa{sv}sv)");
        assert_eq!(
            IbusEngineDesc::SIGNATURE.to_string(),
            "(sa{sv}ssssssssussssssss)"
        );
        assert_eq!(IbusComponent::SIGNATURE.to_string(), "(sa{sv}ssssssssavav)");
    }

    #[test]
    fn commit_text_variant_borrows_the_zeroizing_buffer_and_keeps_the_attribute_list() {
        let secret = SecretText::new("héllo");
        let variant = IbusText::new(secret.as_str())
            .expect("an IBusText constructs")
            .into_variant()
            .expect("an IBusText encodes as a variant");
        assert_eq!(variant.value_signature().to_string(), "(sa{sv}sv)");

        let Variant::Structure(structure) = &variant else {
            panic!("IBusText must encode as a structure");
        };
        let fields = structure.fields();
        assert_eq!(fields.len(), 4);
        assert_eq!(
            <&str>::try_from(&fields[0]).expect("the class name is a string"),
            "IBusText"
        );
        let text = <&str>::try_from(&fields[2]).expect("the text is a string");
        assert_eq!(text, "héllo");
        assert_eq!(
            text.as_ptr(),
            secret.as_str().as_ptr(),
            "the serialized variant borrows the zeroizing buffer without a copy"
        );
        let Variant::Variant(attr_list) = &fields[3] else {
            panic!("the attribute list must be a variant");
        };
        assert_eq!(attr_list.value_signature().to_string(), "(sa{sv}av)");
        let Variant::Structure(attr_list) = &**attr_list else {
            panic!("the attribute list must encode as a structure");
        };
        let attr_fields = attr_list.fields();
        assert_eq!(
            <&str>::try_from(&attr_fields[0]).expect("the class name is a string"),
            "IBusAttrList"
        );
        let Variant::Array(attributes) = &attr_fields[2] else {
            panic!("the attributes must encode as an array");
        };
        assert!(attributes.is_empty());

        let context = zbus::wire::serialized::Context::new(zbus::wire::LE, 0);
        let encoded = zbus::wire::to_bytes(context, &variant)
            .expect("the CommitText variant serializes on the wire");
        assert!(
            encoded
                .bytes()
                .windows("héllo".len())
                .any(|window| window == "héllo".as_bytes()),
            "the serialized CommitText payload carries the text"
        );
        let (decoded, _) = encoded
            .deserialize::<OwnedVariant>()
            .expect("the CommitText variant decodes from the wire");
        assert_eq!(Variant::from(decoded), variant);
    }

    #[test]
    fn component_registration_carries_the_neha_engine() {
        let variant = component_variant().expect("the component encodes");
        assert_eq!(
            variant.value_signature().to_string(),
            "(sa{sv}ssssssssavav)"
        );
        let Variant::Structure(structure) = &*variant else {
            panic!("IBusComponent must encode as a structure");
        };
        let fields = structure.fields();
        assert_eq!(fields.len(), 12);
        assert_eq!(
            <&str>::try_from(&fields[0]).expect("the class name is a string"),
            "IBusComponent"
        );
        assert_eq!(
            <&str>::try_from(&fields[2]).expect("the component name is a string"),
            COMPONENT_NAME
        );
        assert_eq!(
            <&str>::try_from(&fields[8]).expect("the execution path is a string"),
            ""
        );
        let Variant::Array(engines) = &fields[11] else {
            panic!("the component's engines must be an array");
        };
        assert_eq!(engines.len(), 1);
        let Variant::Variant(desc) = &engines.inner()[0] else {
            panic!("an engine description must be a variant");
        };
        let Variant::Structure(desc) = &**desc else {
            panic!("the engine description must encode as a structure");
        };
        let desc_fields = desc.fields();
        assert_eq!(desc_fields.len(), 19);
        assert_eq!(
            <&str>::try_from(&desc_fields[0]).expect("the class name is a string"),
            "IBusEngineDesc"
        );
        assert_eq!(
            <&str>::try_from(&desc_fields[2]).expect("the engine name is a string"),
            ENGINE_NAME
        );
    }

    #[test]
    fn dropping_an_in_flight_engine_returns_quickly() {
        struct SignalOnPoll(Option<std::sync::mpsc::Sender<()>>);
        impl std::future::Future for SignalOnPoll {
            type Output = zbus::Result<()>;

            fn poll(
                mut self: std::pin::Pin<&mut Self>,
                _context: &mut std::task::Context<'_>,
            ) -> std::task::Poll<Self::Output> {
                if let Some(ready) = self.0.take() {
                    let _ = ready.send(());
                }
                std::task::Poll::Pending
            }
        }

        let shared = Arc::new(Shared::new());
        let (shutdown, mut shutdown_rx) = tokio::sync::watch::channel(false);
        let (commits, mut requests) = tokio::sync::mpsc::unbounded_channel::<CommitRequest>();
        let (ready, in_flight) = std::sync::mpsc::channel();
        let thread = std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("the test runtime starts");
            runtime.block_on(async move {
                let Some(request) = requests.recv().await else {
                    return;
                };
                let result = guarded_emit(&mut shutdown_rx, SignalOnPoll(Some(ready))).await;
                let _ = request.reply.send(result);
            });
        });
        let (reply, response) = std::sync::mpsc::sync_channel(1);
        commits
            .send(CommitRequest {
                text: SecretText::new("blocked"),
                reply,
            })
            .expect("the request queues");
        in_flight
            .recv_timeout(Duration::from_secs(2))
            .expect("the engine thread is inside the in-flight emit");
        let input = IbusInput {
            shared,
            shutdown,
            commits,
            _display_lock: None,
            thread: Some(thread),
        };
        let started = std::time::Instant::now();
        drop(input);
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "Drop must interrupt an in-flight commit instead of waiting for its 15s timeout: {:?}",
            started.elapsed()
        );
        assert!(
            response
                .recv_timeout(Duration::from_secs(2))
                .expect("the interrupted request replies")
                .is_err(),
            "the interrupted commit reports that the engine closed"
        );
    }
}
