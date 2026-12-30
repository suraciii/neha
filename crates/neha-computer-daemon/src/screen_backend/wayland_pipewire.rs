//! A PipeWire screen-cast consumer for the Wayland Local screen.
//!
//! The desktop portal's `ScreenCast` hands out a PipeWire remote file
//! descriptor and a node id; the frames arrive as PipeWire buffers in shared
//! memory. This module consumes those buffers and publishes the newest frame
//! through a single `watch` snapshot. Capture preferences and the portal's
//! persisted restore token live in `wayland_capture`.
//!
//! # Why the client library is loaded at run time
//!
//! Neha is one binary that also serves Spaces on machines without a desktop.
//! Linking `libpipewire-0.3.so.0` at build time would make `neha serve` fail
//! to start on every machine that lacks the library, and the development and
//! CI environments do not carry the PipeWire development headers. The library
//! is therefore opened with `dlopen` when a Wayland capture first needs it,
//! and every required symbol is resolved before a stream opens. When the
//! library or a symbol is missing, the caller keeps the screenshot path and
//! never calls into this module.
//!
//! # FFI safety
//!
//! Only this file allows unsafe code, and it does only the PipeWire binding
//! and the frame read. The safety invariant at every `unsafe` block is one of:
//!
//! - A non-null handle was returned by the library named in the call and is
//!   used only with that library until its matching destroy call.
//! - A pointer returned by PipeWire is dereferenced only inside the buffer
//!   callback that received it, and every dequeued buffer is queued back
//!   before the callback returns.
//! - MemPtr data is borrowed while dequeued. MemFd data is mapped read-only
//!   for the copy and unmapped before returning the buffer.
//! - A callback user-data pointer names an `Arc<Shared>` kept alive by the
//!   stream until after its listener is destroyed.

#![allow(unsafe_code)]

use std::ffi::{CStr, c_char, c_int, c_void};
use std::os::fd::OwnedFd;
use std::os::unix::io::IntoRawFd as _;
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicPtr, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use tokio::sync::watch;

use neha_computer::picture::{CapturedPicture, encode_captured};

mod format;

use self::format::{
    Negotiated, PixelFormat, SPA_CHUNK_FLAG_CORRUPTED, SPA_CHUNK_FLAG_EMPTY, SPA_DATA_MEM_FD,
    SPA_DATA_MEM_PTR, SPA_PARAM_FORMAT, SPA_POD_MAX_SIZE,
};

/// The largest edge a PipeWire video frame may have.
const MAX_IMAGE_EDGE: u32 = 16_384;
/// The largest raw video frame this module will copy and encode.
const MAX_FRAME_BYTES: usize = 256 * 1024 * 1024;
/// The size offered when the portal reported none.
const DEFAULT_FRAME_SIZE: (u32, u32) = (1920, 1080);
/// The largest edge offered in the format range.
const MAX_OFFERED_EDGE: u32 = 8192;

/// The single readable snapshot of one capture stream.
#[derive(Clone, Debug)]
pub(super) enum StreamState {
    /// No frame is known: the stream is opening, or a paused producer's last
    /// frame was discarded.
    Waiting,
    /// The newest frame.
    Frame(Arc<RawFrame>),
    /// The stream stopped and must not be used again.
    Failed(String),
}

/// One frame copied out of a PipeWire buffer, tightly packed as RGB.
#[derive(Clone, Debug)]
pub(super) struct RawFrame {
    width: u32,
    height: u32,
    rgb: Vec<u8>,
}

impl RawFrame {
    /// Encodes this frame into the bounded JPEG picture every screen uses.
    pub(super) fn into_picture(self) -> Result<CapturedPicture, String> {
        encode_captured(self.rgb, self.width, self.height)
            .map_err(|error| format!("the PipeWire frame could not be encoded: {error}"))
    }

    #[cfg(test)]
    pub(super) fn pixels(&self) -> &[u8] {
        &self.rgb
    }
}

/// Publishes a frame unless the stream has already failed.
fn publish_frame(frames: &watch::Sender<StreamState>, frame: RawFrame) {
    frames.send_if_modified(|state| {
        if matches!(state, StreamState::Failed(_)) {
            return false;
        }
        *state = StreamState::Frame(Arc::new(frame));
        true
    });
}

/// Ends the stream and keeps the first failure.
fn fail_stream(frames: &watch::Sender<StreamState>, reason: String) {
    frames.send_if_modified(|state| {
        if matches!(state, StreamState::Failed(_)) {
            return false;
        }
        *state = StreamState::Failed(reason);
        true
    });
}

/// Forgets the latest frame because the producer paused; a paused producer
/// must not let an older frame stand in for the current screen.
fn discard_latest(frames: &watch::Sender<StreamState>) {
    frames.send_if_modified(|state| {
        if matches!(state, StreamState::Frame(_)) {
            *state = StreamState::Waiting;
            true
        } else {
            false
        }
    });
}

/// Waits for a stream's first frame or its failure.
async fn wait_for_frame(
    frames: &watch::Sender<StreamState>,
    timeout: Duration,
) -> Result<Arc<RawFrame>, String> {
    let mut receiver = frames.subscribe();
    let state = tokio::time::timeout(
        timeout,
        receiver.wait_for(|state| !matches!(state, StreamState::Waiting)),
    )
    .await
    .map_err(|_| {
        "the PipeWire screencast stream produced no frame before the capture timeout".to_owned()
    })?
    .map_err(|_| "the PipeWire screencast stream stopped".to_owned())?;
    match &*state {
        StreamState::Frame(frame) => Ok(Arc::clone(frame)),
        StreamState::Failed(reason) => Err(reason.clone()),
        StreamState::Waiting => unreachable!("wait_for returned a waiting state"),
    }
}

/// The pieces a stream callback needs. Kept alive by [`CaptureStream`].
struct Shared {
    api: &'static PwApi,
    /// The `pw_stream` the callbacks belong to; set before the listener is
    /// added and cleared only after the stream is destroyed.
    stream: AtomicPtr<c_void>,
    frames: watch::Sender<StreamState>,
    negotiated: Mutex<Option<Negotiated>>,
    /// Whether the node ever reached the streaming state, so an initial
    /// transition through paused is not mistaken for a stopped producer.
    ever_streaming: AtomicBool,
    stopping: AtomicBool,
}

/// One connected PipeWire consumer, stopped and destroyed with this value.
pub(super) struct CaptureStream {
    api: &'static PwApi,
    thread_loop: *mut c_void,
    context: *mut c_void,
    core: *mut c_void,
    stream: *mut c_void,
    /// PipeWire writes through this listener while the stream lives, and
    /// `spa_hook_list_append` initialises it in place. Boxed so its address
    /// never moves.
    hook: Box<SpaHook>,
    shared: Arc<Shared>,
    started: bool,
}

// SAFETY: every pointer in `CaptureStream` is owned by this value and is used
// only through the matching PipeWire functions, which serialize on the thread
// loop lock or run after the loop stopped. The callbacks share state through
// atomics and the watch channel.
unsafe impl Send for CaptureStream {}

// SAFETY: the shared methods (`state`, `wait_first_frame`) touch only the
// `watch` channel. The raw PipeWire pointers are used only by `connect`,
// `setup`, the callbacks, and `Drop`, which owns the value exclusively.
unsafe impl Sync for CaptureStream {}

impl CaptureStream {
    /// Opens a consumer for the portal's `node_id` on the PipeWire `fd`.
    ///
    /// `size_hint` is the portal's optional logical stream size. It only
    /// seeds the offered format range: the compositor fixates the real pixel
    /// size, which the stream reports back. A missing or unusable hint still
    /// connects.
    ///
    /// `OwnedFd` handles early errors. Once handed to `pw_context_connect_fd`,
    /// PipeWire closes the descriptor on failure or disconnect.
    pub(super) fn connect(
        fd: OwnedFd,
        node_id: u32,
        size_hint: Option<(u32, u32)>,
    ) -> Result<Self, String> {
        let api = api()?;
        if node_id == 0 {
            return Err("the portal reported no PipeWire screen-cast node".to_owned());
        }
        let default_size = size_hint
            .filter(|(width, height)| {
                (1..=MAX_OFFERED_EDGE).contains(width) && (1..=MAX_OFFERED_EDGE).contains(height)
            })
            .unwrap_or(DEFAULT_FRAME_SIZE);
        // SAFETY: the C strings and null properties are valid for the call,
        // and each returned pointer is null-checked before use.
        let thread_loop =
            unsafe { (api.thread_loop_new)(c"neha-wayland-capture".as_ptr(), ptr::null()) };
        if thread_loop.is_null() {
            return Err("the PipeWire thread loop could not be created".to_owned());
        }
        // SAFETY: `thread_loop` is a live thread loop; a null properties
        // pointer asks PipeWire for its defaults.
        let context = unsafe {
            (api.context_new)((api.thread_loop_get_loop)(thread_loop), ptr::null_mut(), 0)
        };
        if context.is_null() {
            // SAFETY: `thread_loop` was just created and never started.
            unsafe { (api.thread_loop_destroy)(thread_loop) };
            return Err("the PipeWire context could not be created".to_owned());
        }
        let (frames, _receiver) = watch::channel(StreamState::Waiting);
        let shared = Arc::new(Shared {
            api,
            stream: AtomicPtr::new(ptr::null_mut()),
            frames,
            negotiated: Mutex::new(None),
            ever_streaming: AtomicBool::new(false),
            stopping: AtomicBool::new(false),
        });
        let mut capture = Self {
            api,
            thread_loop,
            context,
            core: ptr::null_mut(),
            stream: ptr::null_mut(),
            hook: Box::new(SpaHook::default()),
            shared,
            started: false,
        };
        // SAFETY: `thread_loop` is live. The lock is released on every exit
        // path below and before the loop is started.
        unsafe { (api.thread_loop_lock)(capture.thread_loop) };
        let setup = capture.setup(fd, node_id, default_size);
        // SAFETY: the lock above is still held.
        unsafe { (api.thread_loop_unlock)(capture.thread_loop) };
        setup?;
        // SAFETY: a started thread loop is stopped by `Drop` before any
        // PipeWire object of this capture is destroyed.
        let started = unsafe { (api.thread_loop_start)(capture.thread_loop) };
        if started != 0 {
            return Err(format!(
                "the PipeWire thread loop could not start: {started}"
            ));
        }
        capture.started = true;
        Ok(capture)
    }

    /// Connects the stream while the thread loop lock is held.
    fn setup(&mut self, fd: OwnedFd, node_id: u32, default_size: (u32, u32)) -> Result<(), String> {
        let api = self.api;
        // PipeWire takes the raw socket and closes it on disconnect or a
        // failed connect, so ownership leaves Rust here.
        let raw_fd = fd.into_raw_fd();
        // SAFETY: `self.context` is a live context and `raw_fd` is a valid
        // connected socket; PipeWire owns the socket from this call onward.
        let core = unsafe { (api.context_connect_fd)(self.context, raw_fd, ptr::null_mut(), 0) };
        if core.is_null() {
            return Err("the screen-cast PipeWire remote could not be connected".to_owned());
        }
        self.core = core;
        // SAFETY: the properties string is a valid NUL-terminated C string.
        let properties = unsafe {
            (api.properties_new_string)(
                c"media.type=Video media.category=Capture media.role=Screen".as_ptr(),
            )
        };
        if properties.is_null() {
            return Err("the PipeWire stream properties could not be created".to_owned());
        }
        // SAFETY: `core` is live, the name is a valid C string, and
        // `properties` ownership passes to the new stream (which releases
        // them itself when it fails).
        let stream = unsafe { (api.stream_new)(core, c"neha-screen-capture".as_ptr(), properties) };
        if stream.is_null() {
            return Err("the PipeWire stream could not be created".to_owned());
        }
        self.stream = stream;
        self.shared.stream.store(stream, Ordering::Release);
        let data = Arc::as_ptr(&self.shared).cast_mut().cast::<c_void>();
        // SAFETY: `stream` is live, `self.hook` is boxed at a stable address,
        // and `EVENTS` lives for the process. The user-data pointer names
        // `self.shared`, which this value keeps alive until after the stream
        // is destroyed.
        unsafe {
            (api.stream_add_listener)(stream, &mut *self.hook as *mut SpaHook, &EVENTS, data)
        };
        let format_pod = format::enum_format_pod(default_size.0, default_size.1);
        let params = [format_pod.as_ptr()];
        // SAFETY: the stream is live, the format pod and its parameter array
        // outlive the call, and the callback path never renegotiates the
        // format after connecting.
        let result = unsafe {
            (api.stream_connect)(
                stream,
                0,
                node_id,
                PW_STREAM_FLAG_AUTOCONNECT,
                params.as_ptr(),
                1,
            )
        };
        if result < 0 {
            return Err(format!(
                "the PipeWire stream could not connect to node {node_id}: {result}"
            ));
        }
        Ok(())
    }

    /// Waits for the stream's first frame within `timeout`.
    ///
    /// A stream that has not produced a frame by then is stopped by the
    /// caller and the screenshot fallback serves the capture.
    pub(super) async fn wait_first_frame(
        &self,
        timeout: Duration,
    ) -> Result<Arc<RawFrame>, String> {
        wait_for_frame(&self.shared.frames, timeout).await
    }

    /// The current stream snapshot.
    pub(super) fn state(&self) -> StreamState {
        self.shared.frames.borrow().clone()
    }
}

impl Drop for CaptureStream {
    fn drop(&mut self) {
        self.shared.stopping.store(true, Ordering::Release);
        self.shared.stream.store(ptr::null_mut(), Ordering::Release);
        let api = self.api;
        // Stop the thread loop first: no callback may run while the stream,
        // core, context, or thread loop is destroyed.
        if self.started {
            // SAFETY: the thread loop was started by `connect` and the call
            // is made without holding its lock, as required by PipeWire.
            unsafe { (api.thread_loop_stop)(self.thread_loop) };
        }
        if !self.stream.is_null() {
            // SAFETY: the stream pointer was returned by `pw_stream_new` and
            // is destroyed once here, after the loop stopped.
            unsafe {
                (api.stream_disconnect)(self.stream);
                (api.stream_destroy)(self.stream);
            }
        }
        if !self.core.is_null() {
            // SAFETY: the core was returned by `pw_context_connect_fd` and is
            // disconnected once here, after its stream is gone.
            unsafe { (api.core_disconnect)(self.core) };
        }
        if !self.context.is_null() {
            // SAFETY: the context was returned by `pw_context_new` and is
            // destroyed once here, while its thread loop still exists.
            unsafe { (api.context_destroy)(self.context) };
        }
        // SAFETY: the thread loop was returned by `pw_thread_loop_new` and is
        // destroyed once here, after it stopped and its context is gone.
        unsafe { (api.thread_loop_destroy)(self.thread_loop) };
    }
}

/// Resolves the PipeWire library once and initializes it.
fn api() -> Result<&'static PwApi, String> {
    static API: OnceLock<Result<PwApi, String>> = OnceLock::new();
    let api = API.get_or_init(|| {
        let api = PwApi::load_from(&[c"libpipewire-0.3.so.0", c"libpipewire-0.3.so"])
            .map_err(|error| error.to_string())?;
        // SAFETY: `pw_init` takes optional argc/argv pointers; both may be
        // null. It runs once for the process, before any other symbol.
        unsafe { (api.init)(ptr::null_mut(), ptr::null_mut()) };
        Ok(api)
    });
    match api {
        Ok(api) => Ok(api),
        Err(error) => Err(error.clone()),
    }
}

/// Whether the PipeWire client library and every symbol this module needs
/// resolved. A missing library keeps the Wayland capture on the screenshot
/// path without ever opening a portal screen-cast dialog.
pub(super) fn library_ready() -> bool {
    api().is_ok()
}

const PW_STREAM_FLAG_AUTOCONNECT: c_int = 1 << 0;
const PW_STREAM_STATE_ERROR: c_int = -1;
const PW_STREAM_STATE_UNCONNECTED: c_int = 0;
const PW_STREAM_STATE_PAUSED: c_int = 2;
const PW_STREAM_STATE_STREAMING: c_int = 3;

/// Rows of 32-bit pixels to tightly packed RGB, honouring a padded stride.
fn decode_rgb(
    format: PixelFormat,
    width: u32,
    height: u32,
    stride: usize,
    data: &[u8],
) -> Result<Vec<u8>, String> {
    if width == 0 || height == 0 || width > MAX_IMAGE_EDGE || height > MAX_IMAGE_EDGE {
        return Err(format!("the frame size {width}x{height} is unusable"));
    }
    let row_bytes = usize::try_from(width)
        .ok()
        .and_then(|width| width.checked_mul(4))
        .ok_or_else(|| "the frame row is too large".to_owned())?;
    let height_usize = usize::try_from(height).map_err(|_| "the frame is too tall".to_owned())?;
    let needed = stride
        .checked_mul(height_usize)
        .ok_or_else(|| "the frame buffer is too large".to_owned())?;
    if stride < row_bytes {
        return Err(format!(
            "the frame stride {stride} is smaller than a row of {row_bytes} bytes"
        ));
    }
    if data.len() < needed {
        return Err(format!(
            "the frame buffer holds {} bytes, fewer than the {needed} the stride needs",
            data.len()
        ));
    }
    let pixels = usize::try_from(width)
        .ok()
        .and_then(|width| width.checked_mul(height_usize))
        .ok_or_else(|| "the frame is too large".to_owned())?;
    let rgb_bytes = pixels
        .checked_mul(3)
        .filter(|bytes| *bytes <= MAX_FRAME_BYTES)
        .ok_or_else(|| "the frame is larger than this Computer captures".to_owned())?;
    let mut rgb = Vec::with_capacity(rgb_bytes);
    for row in 0..height_usize {
        let start = row * stride;
        let line = &data[start..start + row_bytes];
        for pixel in line.as_chunks::<4>().0 {
            match format {
                PixelFormat::Rgbx | PixelFormat::Rgba => {
                    rgb.extend_from_slice(&pixel[..3]);
                }
                PixelFormat::Bgrx | PixelFormat::Bgra => {
                    rgb.extend_from_slice(&[pixel[2], pixel[1], pixel[0]]);
                }
            }
        }
    }
    Ok(rgb)
}

#[repr(C)]
#[derive(Default)]
struct SpaHook {
    next: *mut c_void,
    prev: *mut c_void,
    funcs: *const c_void,
    data: *mut c_void,
    removed: *mut c_void,
    private: *mut c_void,
}

#[repr(C)]
struct SpaChunk {
    offset: u32,
    size: u32,
    stride: i32,
    flags: i32,
}

#[repr(C)]
struct SpaData {
    type_: u32,
    flags: u32,
    fd: i64,
    mapoffset: u32,
    maxsize: u32,
    data: *mut c_void,
    chunk: *mut SpaChunk,
}

#[repr(C)]
struct SpaBuffer {
    n_metas: u32,
    n_datas: u32,
    metas: *mut c_void,
    datas: *mut SpaData,
}

#[repr(C)]
struct PwBuffer {
    // Only the stable prefix; later PipeWire versions append more fields.
    buffer: *mut SpaBuffer,
}

type StateChangedFn =
    unsafe extern "C" fn(data: *mut c_void, old: c_int, state: c_int, error: *const c_char);
type ParamChangedFn = unsafe extern "C" fn(data: *mut c_void, id: u32, param: *const c_void);
type ProcessFn = unsafe extern "C" fn(data: *mut c_void);

#[repr(C)]
struct PwStreamEvents {
    version: u32,
    destroy: *mut c_void,
    state_changed: StateChangedFn,
    control_info: *mut c_void,
    io_changed: *mut c_void,
    param_changed: ParamChangedFn,
    add_buffer: *mut c_void,
    remove_buffer: *mut c_void,
    process: ProcessFn,
    drained: *mut c_void,
    command: *mut c_void,
    trigger_done: *mut c_void,
}

// SAFETY: `PwStreamEvents` is a C vtable of plain function pointers that live
// for the process. Its version is the current stream-events ABI version (2).
static EVENTS: PwStreamEvents = PwStreamEvents {
    version: 2,
    destroy: ptr::null_mut(),
    state_changed: state_changed_callback,
    control_info: ptr::null_mut(),
    io_changed: ptr::null_mut(),
    param_changed: param_changed_callback,
    add_buffer: ptr::null_mut(),
    remove_buffer: ptr::null_mut(),
    process: process_callback,
    drained: ptr::null_mut(),
    command: ptr::null_mut(),
    trigger_done: ptr::null_mut(),
};

// SAFETY: the vtable is immutable for the process and holds only function
// pointers that are safe to call from any thread.
unsafe impl Sync for PwStreamEvents {}

/// The stream changed state. An error or a disconnected producer ends the
/// snapshot so capture falls back to the screenshot path; a pause after
/// streaming forgets the latest frame.
unsafe extern "C" fn state_changed_callback(
    data: *mut c_void,
    _old: c_int,
    state: c_int,
    error: *const c_char,
) {
    // SAFETY: `data` names the `Arc<Shared>` kept alive by the stream.
    let shared = unsafe { &*data.cast::<Shared>() };
    match state {
        PW_STREAM_STATE_STREAMING => {
            shared.ever_streaming.store(true, Ordering::Release);
        }
        PW_STREAM_STATE_PAUSED => {
            if shared.ever_streaming.load(Ordering::Acquire)
                && !shared.stopping.load(Ordering::Acquire)
            {
                discard_latest(&shared.frames);
            }
        }
        PW_STREAM_STATE_UNCONNECTED => {
            if shared.ever_streaming.load(Ordering::Acquire)
                && !shared.stopping.load(Ordering::Acquire)
            {
                fail_stream(
                    &shared.frames,
                    "the PipeWire screencast stream disconnected".to_owned(),
                );
            }
        }
        PW_STREAM_STATE_ERROR => {
            let message = if error.is_null() {
                "the PipeWire screencast stream failed".to_owned()
            } else {
                // SAFETY: PipeWire passes either null or a NUL-terminated
                // error string valid for this callback.
                let message = unsafe { CStr::from_ptr(error) }
                    .to_string_lossy()
                    .into_owned();
                format!("the PipeWire screencast stream failed: {message}")
            };
            fail_stream(&shared.frames, message);
        }
        _ => {}
    }
}

/// Only answer the first Format with Buffers. Asking a streaming node to
/// renegotiate can abort the session on xdg-desktop-portal-wlr 0.8.1.
unsafe extern "C" fn param_changed_callback(data: *mut c_void, id: u32, param: *const c_void) {
    if id != SPA_PARAM_FORMAT || param.is_null() {
        return;
    }
    // SAFETY: `data` names the `Arc<Shared>` kept alive by the stream.
    let shared = unsafe { &*data.cast::<Shared>() };
    // SAFETY: `param` is a valid SPA pod for this callback; its header is two
    // u32 values (size and type).
    let size = unsafe { *param.cast::<u32>() };
    if size > SPA_POD_MAX_SIZE {
        fail_stream(
            &shared.frames,
            "the negotiated PipeWire format is larger than allowed".to_owned(),
        );
        return;
    }
    // SAFETY: `param` points to `8 + size` readable bytes for the callback.
    let bytes = unsafe { std::slice::from_raw_parts(param.cast::<u8>(), 8 + size as usize) };
    let mut negotiated = shared
        .negotiated
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let first = match format::accept_format(&mut negotiated, bytes) {
        Ok(first) => first,
        Err(error) => {
            drop(negotiated);
            fail_stream(&shared.frames, error);
            return;
        }
    };
    if !first {
        return;
    }
    drop(negotiated);
    let stream = shared.stream.load(Ordering::Acquire);
    if stream.is_null() {
        return;
    }
    let buffers = format::buffers_pod();
    let params = [buffers.as_ptr()];
    // SAFETY: the stream is live, the buffers pod outlives the call, and the
    // call runs on the thread loop that owns the stream.
    unsafe {
        (shared.api.stream_update_params)(stream, params.as_ptr(), 1);
    }
}

/// A buffer is ready. Keep only the newest one and queue every buffer back
/// before returning.
unsafe extern "C" fn process_callback(data: *mut c_void) {
    // SAFETY: `data` names the `Arc<Shared>` kept alive by the stream.
    let shared = unsafe { &*data.cast::<Shared>() };
    if shared.stopping.load(Ordering::Acquire) {
        return;
    }
    let stream = shared.stream.load(Ordering::Acquire);
    if stream.is_null() {
        return;
    }
    let mut newest: *mut PwBuffer = ptr::null_mut();
    loop {
        // SAFETY: the stream is live and runs on its thread loop.
        let buffer = unsafe { (shared.api.stream_dequeue_buffer)(stream) };
        if buffer.is_null() {
            break;
        }
        if !newest.is_null() {
            // SAFETY: `newest` was dequeued from this stream and is not
            // queued yet; it is returned before it goes out of scope.
            unsafe { (shared.api.stream_queue_buffer)(stream, newest) };
        }
        newest = buffer;
    }
    if newest.is_null() {
        return;
    }
    // SAFETY: `newest` is a dequeued buffer of this stream and is queued
    // back below; no pointer into it escapes the callback.
    let frame = unsafe { read_frame(shared, newest) };
    // SAFETY: as above; every dequeued buffer is queued back exactly once.
    unsafe { (shared.api.stream_queue_buffer)(stream, newest) };
    match frame {
        Ok(Some(frame)) => publish_frame(&shared.frames, frame),
        Ok(None) => {}
        Err(error) => fail_stream(&shared.frames, error),
    }
}

/// Copies one dequeued buffer into a dense RGB frame.
///
/// # Safety
///
/// `buffer` must be a non-null buffer dequeued from the stream in `shared`.
unsafe fn read_frame(shared: &Shared, buffer: *mut PwBuffer) -> Result<Option<RawFrame>, String> {
    // SAFETY: the caller guarantees `buffer` is a live dequeued buffer.
    let pw_buffer = unsafe { &*buffer };
    if pw_buffer.buffer.is_null() {
        return Ok(None);
    }
    // SAFETY: PipeWire owns the spa buffer while the pw_buffer is detached.
    let spa_buffer = unsafe { &*pw_buffer.buffer };
    if spa_buffer.n_datas == 0 || spa_buffer.datas.is_null() {
        return Ok(None);
    }
    // SAFETY: `datas` is an array of `n_datas` entries; a video buffer has one
    // data plane, and the first plane holds the frame.
    let data = unsafe { &*spa_buffer.datas };
    if data.chunk.is_null() {
        return Ok(None);
    }
    // SAFETY: the chunk travels with the data plane while the buffer is
    // dequeued.
    let chunk = unsafe { &*data.chunk };
    let negotiated = *shared
        .negotiated
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let Some(negotiated) = negotiated else {
        return Ok(None);
    };
    // SAFETY: the plane and its chunk are still owned by the dequeued buffer.
    unsafe { read_chunk(data, chunk, negotiated) }
}

/// # Safety
/// The producer must keep the plane and its chunk alive and unchanged until
/// this returns.
unsafe fn read_chunk(
    data: &SpaData,
    chunk: &SpaChunk,
    negotiated: Negotiated,
) -> Result<Option<RawFrame>, String> {
    // A chunk the producer marked empty or corrupted holds no complete frame.
    // Skipping it leaves the previous snapshot in place and lets the caller
    // queue the buffer back untouched.
    if chunk.flags & (SPA_CHUNK_FLAG_EMPTY | SPA_CHUNK_FLAG_CORRUPTED) != 0 || chunk.size == 0 {
        return Ok(None);
    }
    // SAFETY: the plane and its chunk are still owned by the dequeued buffer.
    let rgb = unsafe { decode_plane(data, chunk, negotiated) }?;
    Ok(Some(RawFrame {
        width: negotiated.width,
        height: negotiated.height,
        rgb,
    }))
}

/// # Safety
/// The producer must keep the plane alive and unchanged until this returns.
unsafe fn decode_plane(
    data: &SpaData,
    chunk: &SpaChunk,
    negotiated: Negotiated,
) -> Result<Vec<u8>, String> {
    let stride = usize::try_from(chunk.stride).map_err(|_| "negative frame stride")?;
    let maxsize = data.maxsize as usize;
    if !(1..=MAX_FRAME_BYTES).contains(&maxsize) {
        return Err("invalid PipeWire plane size".into());
    }
    let offset = chunk.offset as usize % maxsize;
    let size = (chunk.size as usize).min(maxsize - offset);
    let mapping;
    let base = match data.type_ {
        SPA_DATA_MEM_PTR if !data.data.is_null() => data.data.cast::<u8>(),
        // portal-wlr can supply MAPPABLE without READABLE. PipeWire's
        // MAP_BUFFERS pointer can then be non-null but inaccessible.
        SPA_DATA_MEM_FD => {
            let fd = c_int::try_from(data.fd).map_err(|_| "invalid PipeWire fd")?;
            let start = data.mapoffset as usize;
            let length = start
                .checked_add(maxsize)
                .filter(|&n| n <= isize::MAX as usize)
                .ok_or("invalid PipeWire mapping range")?;
            mapping = ReadMapping::new(fd, length)?;
            mapping.base.cast::<u8>().wrapping_add(start)
        }
        _ => return Err("no readable PipeWire plane".into()),
    };
    // SAFETY: the mapping or borrowed plane spans maxsize bytes, and the
    // offset and length above keep the slice inside that plane.
    let bytes = unsafe { std::slice::from_raw_parts(base.add(offset), size) };
    decode_rgb(
        negotiated.format,
        negotiated.width,
        negotiated.height,
        stride,
        bytes,
    )
}

struct ReadMapping {
    base: *mut c_void,
    length: usize,
}

impl ReadMapping {
    fn new(fd: c_int, length: usize) -> Result<Self, String> {
        let mut stat = std::mem::MaybeUninit::uninit();
        // SAFETY: fstat fills the provided storage on success. mmap alone
        // would accept a short fd and deliver SIGBUS when reading past EOF.
        if unsafe { libc::fstat(fd, stat.as_mut_ptr()) } != 0
            || usize::try_from(unsafe { stat.assume_init() }.st_size).unwrap_or(0) < length
        {
            return Err("incomplete PipeWire memory file".into());
        }
        // SAFETY: the kernel chooses a fresh mapping, released by Drop.
        let base = unsafe {
            libc::mmap(
                ptr::null_mut(),
                length,
                libc::PROT_READ,
                libc::MAP_SHARED,
                fd,
                0,
            )
        };
        if base == libc::MAP_FAILED {
            return Err(std::io::Error::last_os_error().to_string());
        }
        Ok(Self { base, length })
    }
}

impl Drop for ReadMapping {
    fn drop(&mut self) {
        // SAFETY: this is the unique owner of the live mapping.
        unsafe { libc::munmap(self.base, self.length) };
    }
}

/// One function pointer for every PipeWire symbol this module uses.
struct PwApi {
    init: unsafe extern "C" fn(*mut c_int, *mut *mut *mut c_char),
    thread_loop_new: unsafe extern "C" fn(*const c_char, *const c_void) -> *mut c_void,
    thread_loop_start: unsafe extern "C" fn(*mut c_void) -> c_int,
    thread_loop_stop: unsafe extern "C" fn(*mut c_void),
    thread_loop_destroy: unsafe extern "C" fn(*mut c_void),
    thread_loop_lock: unsafe extern "C" fn(*mut c_void),
    thread_loop_unlock: unsafe extern "C" fn(*mut c_void),
    thread_loop_get_loop: unsafe extern "C" fn(*mut c_void) -> *mut c_void,
    context_new: unsafe extern "C" fn(*mut c_void, *mut c_void, usize) -> *mut c_void,
    context_connect_fd: unsafe extern "C" fn(*mut c_void, c_int, *mut c_void, usize) -> *mut c_void,
    context_destroy: unsafe extern "C" fn(*mut c_void),
    core_disconnect: unsafe extern "C" fn(*mut c_void) -> c_int,
    stream_new: unsafe extern "C" fn(*mut c_void, *const c_char, *mut c_void) -> *mut c_void,
    stream_add_listener:
        unsafe extern "C" fn(*mut c_void, *mut SpaHook, *const PwStreamEvents, *mut c_void),
    stream_connect:
        unsafe extern "C" fn(*mut c_void, c_int, u32, c_int, *const *const c_void, u32) -> c_int,
    stream_disconnect: unsafe extern "C" fn(*mut c_void) -> c_int,
    stream_destroy: unsafe extern "C" fn(*mut c_void),
    stream_dequeue_buffer: unsafe extern "C" fn(*mut c_void) -> *mut PwBuffer,
    stream_queue_buffer: unsafe extern "C" fn(*mut c_void, *mut PwBuffer) -> c_int,
    stream_update_params: unsafe extern "C" fn(*mut c_void, *const *const c_void, u32) -> c_int,
    properties_new_string: unsafe extern "C" fn(*const c_char) -> *mut c_void,
}

#[derive(thiserror::Error, Debug)]
enum LoadError {
    #[error("the PipeWire client library is not available: {0}")]
    Unavailable(String),
    #[error("the PipeWire client library is missing `{0}`")]
    MissingSymbol(String),
}

impl PwApi {
    /// Opens the first library named by `names` and resolves every symbol.
    fn load_from(names: &[&CStr]) -> Result<Self, LoadError> {
        let mut handle = ptr::null_mut();
        let mut last_error = "no library name was tried".to_owned();
        for name in names {
            // SAFETY: `name` is a NUL-terminated library name and the flags
            // ask for lazy, process-local resolution. The handle stays open
            // for the process because resolved symbols may be used at any
            // later time.
            let opened = unsafe { libc::dlopen(name.as_ptr(), libc::RTLD_LAZY | libc::RTLD_LOCAL) };
            if !opened.is_null() {
                handle = opened;
                break;
            }
            // SAFETY: `dlerror` returns either null or a NUL-terminated
            // message owned by libc; it is copied immediately.
            let error = unsafe { libc::dlerror() };
            if !error.is_null() {
                // SAFETY: the message is valid until the next libc call.
                last_error = unsafe { CStr::from_ptr(error) }
                    .to_string_lossy()
                    .into_owned();
            }
        }
        if handle.is_null() {
            return Err(LoadError::Unavailable(last_error));
        }
        // Keep the library loaded for the process; `handle` is never closed
        // while any stream or callback could still reference its code.
        //
        // SAFETY: `resolve` turns each resolved C symbol into the precisely
        // declared function pointer type for that symbol; the pinned PipeWire
        // 0.3 stable ABI guarantees the signatures below.
        let api = unsafe {
            Self {
                init: resolve(handle, c"pw_init")?,
                thread_loop_new: resolve(handle, c"pw_thread_loop_new")?,
                thread_loop_start: resolve(handle, c"pw_thread_loop_start")?,
                thread_loop_stop: resolve(handle, c"pw_thread_loop_stop")?,
                thread_loop_destroy: resolve(handle, c"pw_thread_loop_destroy")?,
                thread_loop_lock: resolve(handle, c"pw_thread_loop_lock")?,
                thread_loop_unlock: resolve(handle, c"pw_thread_loop_unlock")?,
                thread_loop_get_loop: resolve(handle, c"pw_thread_loop_get_loop")?,
                context_new: resolve(handle, c"pw_context_new")?,
                context_connect_fd: resolve(handle, c"pw_context_connect_fd")?,
                context_destroy: resolve(handle, c"pw_context_destroy")?,
                core_disconnect: resolve(handle, c"pw_core_disconnect")?,
                stream_new: resolve(handle, c"pw_stream_new")?,
                stream_add_listener: resolve(handle, c"pw_stream_add_listener")?,
                stream_connect: resolve(handle, c"pw_stream_connect")?,
                stream_disconnect: resolve(handle, c"pw_stream_disconnect")?,
                stream_destroy: resolve(handle, c"pw_stream_destroy")?,
                stream_dequeue_buffer: resolve(handle, c"pw_stream_dequeue_buffer")?,
                stream_queue_buffer: resolve(handle, c"pw_stream_queue_buffer")?,
                stream_update_params: resolve(handle, c"pw_stream_update_params")?,
                properties_new_string: resolve(handle, c"pw_properties_new_string")?,
            }
        };
        Ok(api)
    }
}

/// Resolves one C symbol into the declared function pointer type.
///
/// # Safety
///
/// `handle` must be a live `dlopen` handle and `T` must be the symbol's real
/// C function pointer type.
unsafe fn resolve<T: Copy>(handle: *mut c_void, name: &CStr) -> Result<T, LoadError> {
    // SAFETY: the caller guarantees a live handle and a valid C string.
    let symbol = unsafe { libc::dlsym(handle, name.as_ptr()) };
    if symbol.is_null() {
        return Err(LoadError::MissingSymbol(
            name.to_string_lossy().into_owned(),
        ));
    }
    // SAFETY: on this platform a C function pointer and a data pointer share
    // one representation; `T` is the symbol's declared C type.
    Ok(unsafe { std::mem::transmute_copy::<*mut c_void, T>(&symbol) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mappable_memfd_uses_the_file_not_the_automatic_pointer() {
        use std::io::Write as _;
        use std::os::fd::AsRawFd as _;

        let mut file = tempfile::tempfile().unwrap();
        file.write_all(&[0, 0, 0, 3, 2, 1, 0]).unwrap();
        let mut other = [0_u8; 5];
        let data = SpaData {
            type_: SPA_DATA_MEM_FD,
            flags: 8, // MAPPABLE alone: the automatic mapping can be PROT_NONE.
            fd: file.as_raw_fd().into(),
            mapoffset: 2,
            maxsize: 5,
            data: other.as_mut_ptr().cast(),
            chunk: ptr::null_mut(),
        };
        let chunk = SpaChunk {
            offset: 1,
            size: 4,
            stride: 4,
            flags: 0,
        };
        let format = Negotiated {
            format: PixelFormat::Bgrx,
            width: 1,
            height: 1,
        };
        // SAFETY: both the fd and the alternate plane live through each call.
        let decode = || unsafe { decode_plane(&data, &chunk, format) };
        assert_eq!(decode().unwrap(), [1, 2, 3]);
        file.set_len(3).unwrap();
        assert!(decode().is_err());
    }

    #[test]
    fn each_raw_format_is_copied_with_a_padded_stride() {
        // Two rows of two pixels, each row padded from 8 to 12 bytes. The
        // padding bytes hold values that must never reach the RGB output.
        let rows = [
            [
                0x10, 0x20, 0x30, 0x40, 0x11, 0x21, 0x31, 0x41, 0x99, 0x99, 0x99, 0x99,
            ],
            [
                0x50, 0x60, 0x70, 0x80, 0x51, 0x61, 0x71, 0x81, 0x99, 0x99, 0x99, 0x99,
            ],
        ];
        let data: Vec<u8> = rows.concat();
        let expected: [(PixelFormat, Vec<u8>); 4] = [
            (
                PixelFormat::Bgrx,
                vec![
                    0x30, 0x20, 0x10, 0x31, 0x21, 0x11, 0x70, 0x60, 0x50, 0x71, 0x61, 0x51,
                ],
            ),
            (
                PixelFormat::Bgra,
                vec![
                    0x30, 0x20, 0x10, 0x31, 0x21, 0x11, 0x70, 0x60, 0x50, 0x71, 0x61, 0x51,
                ],
            ),
            (
                PixelFormat::Rgbx,
                vec![
                    0x10, 0x20, 0x30, 0x11, 0x21, 0x31, 0x50, 0x60, 0x70, 0x51, 0x61, 0x71,
                ],
            ),
            (
                PixelFormat::Rgba,
                vec![
                    0x10, 0x20, 0x30, 0x11, 0x21, 0x31, 0x50, 0x60, 0x70, 0x51, 0x61, 0x71,
                ],
            ),
        ];
        for (format, expected) in expected {
            assert_eq!(
                decode_rgb(format, 2, 2, 12, &data).unwrap(),
                expected,
                "{format:?}"
            );
        }
    }

    #[test]
    fn a_frame_with_a_short_stride_or_buffer_is_refused() {
        assert!(decode_rgb(PixelFormat::Bgrx, 2, 2, 4, &[0; 16]).is_err());
        assert!(decode_rgb(PixelFormat::Bgrx, 2, 2, 12, &[0; 20]).is_err());
        assert!(decode_rgb(PixelFormat::Bgrx, 0, 2, 12, &[0; 24]).is_err());
        assert!(decode_rgb(PixelFormat::Bgrx, 20_000, 2, 80_000, &[0; 160_000]).is_err());
        assert!(decode_rgb(PixelFormat::Bgrx, 2, 2, 8, &[0; 16]).is_ok());
    }

    #[test]
    fn a_producer_marked_corrupted_chunk_is_skipped_not_decoded() {
        let mut plane = [0_u8; 8];
        let data = SpaData {
            type_: SPA_DATA_MEM_PTR,
            flags: 0,
            fd: -1,
            mapoffset: 0,
            maxsize: plane.len() as u32,
            data: plane.as_mut_ptr().cast(),
            chunk: ptr::null_mut(),
        };
        let format = Negotiated {
            format: PixelFormat::Bgrx,
            width: 1,
            height: 1,
        };
        let read = |flags, size| {
            let chunk = SpaChunk {
                offset: 0,
                size,
                stride: 4,
                flags,
            };
            // SAFETY: the plane and chunk outlive the call.
            unsafe { read_chunk(&data, &chunk, format) }
        };
        assert!(read(SPA_CHUNK_FLAG_CORRUPTED, 4).unwrap().is_none());
        assert!(read(SPA_CHUNK_FLAG_EMPTY, 4).unwrap().is_none());
        assert!(read(0, 0).unwrap().is_none());
        assert!(read(0, 4).unwrap().is_some());
    }

    #[test]
    fn a_loaded_pipewire_library_resolves_every_required_symbol() {
        match PwApi::load_from(&[c"libpipewire-0.3.so.0", c"libpipewire-0.3.so"]) {
            Ok(_) => {}
            Err(LoadError::Unavailable(_)) => {
                // This CI environment has no PipeWire library; the missing
                // library path is the supported configuration.
            }
            Err(LoadError::MissingSymbol(name)) => {
                panic!("the installed PipeWire library lacks the {name} symbol")
            }
        }
    }

    #[test]
    fn a_missing_pipewire_library_is_a_load_error_not_a_crash() {
        let error = match PwApi::load_from(&[c"libneha-pipewire-that-does-not-exist.so.0"]) {
            Err(error) => error,
            Ok(_) => panic!("a missing library must not resolve"),
        };
        assert!(matches!(error, LoadError::Unavailable(_)), "{error}");
    }

    #[test]
    fn a_failed_stream_never_hands_out_its_latest_frame() {
        let (frames, _receiver) = watch::channel(StreamState::Waiting);
        publish_frame(
            &frames,
            RawFrame {
                width: 1,
                height: 1,
                rgb: vec![1, 2, 3],
            },
        );
        assert!(matches!(*frames.borrow(), StreamState::Frame(_)));
        fail_stream(&frames, "the stream stopped".to_owned());
        assert!(matches!(
            &*frames.borrow(),
            StreamState::Failed(reason) if reason == "the stream stopped"
        ));
        // A frame that arrives after the failure must not revive the stream.
        publish_frame(
            &frames,
            RawFrame {
                width: 1,
                height: 1,
                rgb: vec![4, 5, 6],
            },
        );
        assert!(matches!(*frames.borrow(), StreamState::Failed(_)));
    }

    #[test]
    fn a_paused_stream_forgets_its_latest_frame() {
        let (frames, _receiver) = watch::channel(StreamState::Waiting);
        publish_frame(
            &frames,
            RawFrame {
                width: 1,
                height: 1,
                rgb: vec![1, 2, 3],
            },
        );
        discard_latest(&frames);
        assert!(matches!(*frames.borrow(), StreamState::Waiting));
    }

    #[tokio::test]
    async fn a_first_frame_or_failure_wakes_a_waiting_capture() {
        let (frames, _receiver) = watch::channel(StreamState::Waiting);
        let publisher = frames.clone();
        let waiting =
            tokio::spawn(async move { wait_for_frame(&publisher, Duration::from_secs(5)).await });
        tokio::task::yield_now().await;
        publish_frame(
            &frames,
            RawFrame {
                width: 1,
                height: 1,
                rgb: vec![9, 8, 7],
            },
        );
        let frame = waiting.await.unwrap().unwrap();
        assert_eq!(frame.pixels(), &[9, 8, 7]);

        fail_stream(&frames, "the stream stopped".to_owned());
        let error = wait_for_frame(&frames, Duration::from_secs(5))
            .await
            .unwrap_err();
        assert!(error.contains("stream stopped"), "{error}");
    }

    #[test]
    fn a_raw_frame_encodes_through_the_shared_picture_pipeline() {
        let frame = RawFrame {
            width: 2,
            height: 1,
            rgb: vec![255, 0, 0, 0, 255, 0],
        };
        let picture = frame.into_picture().unwrap();
        assert_eq!(
            (
                picture.picture.display_width,
                picture.picture.display_height
            ),
            (2, 1)
        );
        assert!(!picture.black);
    }
}
