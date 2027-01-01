//! The live control channel to each real Computer.
//!
//! A Computer connects out over one WebSocket. The Space keeps the sending
//! half in a [`ComputerLink`] and routes every action and every file request
//! through it: the Space assigns an id, the Computer's answer names that id,
//! and the waiting request resolves with it.
//!
//! One channel serves one Computer and carries the work of every Bot on it, so
//! each frame names its Bot. A channel that goes away fails every pending
//! request with [`OFFLINE`] and marks the Computer offline; when a Computer
//! reconnects before the old connection noticed, the new link replaces it and
//! the old one fails its own requests.
//!
//! ## Lock Hierarchy
//!
//! Concurrency state is consolidated into four cohesive locks with a strict
//! non-nested ordering (and no `std::sync::Mutex` is ever held across `.await`):
//! 1. `ComputerLinks::revocations` (`tokio::sync::Mutex`, `Rank::Revocations`)
//!    — async gate serializing revocation with channel registration.
//! 2. `ComputerLinks::state` (`std::sync::Mutex<RegistryState>`) — atomic
//!    in-memory registry transitions; dropped before closing links, touching a
//!    [`ComputerLink`] lock, or broadcasting notifications.
//! 3. `ComputerLink::state` (`std::sync::Mutex<LinkState>`) and
//!    `ComputerLink::mcp` (`std::sync::Mutex<LinkMcpState>`) — disjoint leaf
//!    locks that never call into each other or back into [`ComputerLinks`].

#[cfg(feature = "test-support")]
use std::collections::HashMap;
#[cfg(feature = "test-support")]
use std::sync::Mutex;
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
#[cfg(feature = "test-support")]
use neha::id::Id;
use neha_computer::channel::{
    ComputerMcpServerConfig, DeviceFrame, McpContentBlock, McpToolInfo, PlatformOs, WirePicture,
};
use neha_computer::{ActionResult, ActionStatus};

mod app_handles;
mod link;
mod mcp;
mod registry;
mod updates;

pub use link::ComputerLink;
pub use mcp::MCP_DISCOVERY_FAILURE_COOLDOWN;
pub(crate) use mcp::{bounded_mcp_error, truncate_utf8_bytes};
pub use registry::ComputerLinks;
pub(crate) use updates::{ComputerRejection, HelloMetadata, UpdateDispatchRefusal};
pub use updates::{ComputerUpdateInfo, MaintenanceLink};

/// Returns the path language a Local Computer's Workspace spelling names.
///
/// Re-exported from [`neha::folder::workspace_path_style`] so folder checks,
/// Computer views, and Bot prompts share one rule.
pub use neha::folder::workspace_path_style;

/// The longest managed office Python path a greeting may report.
pub const MAX_OFFICE_PYTHON_BYTES: usize = 512;

/// Returns whether a greeting's managed office Python path may be shown.
///
/// The path enters a Bot's prompt and may be handed to a shell, so it must be
/// non-empty, carry no control characters, and stay within
/// [`MAX_OFFICE_PYTHON_BYTES`].
pub(crate) fn valid_office_python(path: &str) -> bool {
    !path.trim().is_empty()
        && path.len() <= MAX_OFFICE_PYTHON_BYTES
        && !path.chars().any(char::is_control)
}

/// Why a request failed because its Computer left.
pub const OFFLINE: &str = "the Computer went offline";

/// How many frames may wait for one Computer's WebSocket writer.
pub const FRAME_QUEUE: usize = 64;

/// The most pictures one document result may carry from a Computer.
///
/// This is the document engine's own render bound: the engine never renders
/// more pages than that, so a frame above it is not a render the Space asked
/// for. Such a frame is refused as a whole instead of decoded, so a paired
/// Computer cannot push an unbounded batch of pictures into one Model turn.
pub const MAX_DOCUMENT_PICTURES: usize = neha_computer::MAX_RENDER_IMAGES;

/// Default deadline for one frame to enter the queue or leave the socket.
///
/// A frame that misses its deadline fails its request and closes the channel,
/// so a Computer that stops reading cannot grow the Space's memory or strand a
/// run. Test fixtures can shorten it on [`ComputerLinks`] via
/// `use_fast_timeouts_for_test`.
pub const FRAME_TIMEOUT: Duration = Duration::from_secs(10);

/// Default deadline for a Hosted screen-size request acknowledgement.
///
/// A timeout drops the request and cancels it on the Computer, and the caller
/// records nothing.
pub const SCREEN_GEOMETRY_TIMEOUT: Duration = Duration::from_secs(10);

/// Default deadline for a Computer to send its `Hello` greeting.
pub const COMPUTER_HELLO_TIMEOUT: Duration = Duration::from_secs(10);

/// Default interval between background process-session sweeps.
pub const PROCESS_SESSION_SWEEP_INTERVAL: Duration = Duration::from_secs(30);

#[cfg(feature = "test-support")]
static WRITER_PAUSES: neha_record::pause::PauseMap<Id> = neha_record::pause::PauseMap::new();
#[cfg(feature = "test-support")]
static WRITER_AFTER_FEED_PAUSES: neha_record::pause::PauseMap<Id> =
    neha_record::pause::PauseMap::new();
#[cfg(feature = "test-support")]
static WRITER_AFTER_FEED_STALLS: Mutex<Option<HashMap<Id, Duration>>> = Mutex::new(None);
#[cfg(feature = "test-support")]
static BIND_PAUSES: neha_record::pause::PauseMap<Id> = neha_record::pause::PauseMap::new();

/// Installs a pause before the next Action is written.
#[cfg(feature = "test-support")]
pub(crate) fn pause_writer_for_test(computer: Id) -> neha_record::pause::PauseGuard<Id> {
    WRITER_PAUSES.arm(computer)
}

/// Installs a pause after the sink buffers an Action but before its flush.
#[cfg(feature = "test-support")]
pub(crate) fn pause_writer_after_feed_for_test(computer: Id) -> neha_record::pause::PauseGuard<Id> {
    WRITER_AFTER_FEED_PAUSES.arm(computer)
}

/// Installs a pause after a lazy runtime bound this Computer's channel and
/// before its caller re-checks the Run.
#[cfg(feature = "test-support")]
pub(crate) fn pause_after_bind_for_test(computer: Id) -> neha_record::pause::PauseGuard<Id> {
    BIND_PAUSES.arm(computer)
}

/// Makes the writer block its thread after buffering an Action, for a
/// timeout-then-retry test that abort cannot interrupt.
#[cfg(feature = "test-support")]
pub(crate) fn stall_writer_after_feed_for_test(computer: Id, duration: Duration) {
    WRITER_AFTER_FEED_STALLS
        .lock()
        .expect("writer stall lock")
        .get_or_insert_with(HashMap::new)
        .insert(computer, duration);
}

/// Waits before one Action leaves the writer, when a test installed a pause.
#[cfg(feature = "test-support")]
pub(crate) async fn pause_writer(computer: Id) {
    WRITER_PAUSES.hit(&computer).await;
}

/// Waits after the sink accepts an Action but before it flushes.
#[cfg(feature = "test-support")]
pub(crate) async fn pause_writer_after_feed(computer: Id) {
    WRITER_AFTER_FEED_PAUSES.hit(&computer).await;
}

/// Waits after a lazy bind, when a test installed a pause.
#[cfg(feature = "test-support")]
pub(crate) async fn pause_after_bind(computer: Id) {
    BIND_PAUSES.hit(&computer).await;
}

/// Blocks this worker thread once the sink has buffered an Action.
#[cfg(feature = "test-support")]
pub(crate) async fn stall_writer_after_feed(computer: Id) {
    let duration = WRITER_AFTER_FEED_STALLS
        .lock()
        .expect("writer stall lock")
        .as_mut()
        .and_then(|stalls| stalls.remove(&computer));
    if let Some(duration) = duration {
        std::thread::sleep(duration);
    }
}

/// What a Computer's greeting said its machine can serve.
///
/// The Space records this from the channel handshake and keeps it for the
/// Computer: an offline machine must not offer a control its runtime refuses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AccessCapabilities {
    /// Whether the owner may grant folders and name a run's directory.
    pub grants: bool,
    /// Whether the owner may turn a Bot's full access on.
    pub full_access: bool,
    /// Whether the owner may name a run's working directory.
    pub supports_cwd: bool,
    /// The path language used by this Computer's folders and actions.
    pub path_style: neha::folder::PathStyle,
    /// Whether the machine sandboxes runs; a client shows a view of unknown
    /// access until the machine greets, so this is only read when known.
    pub sandboxed: bool,
}

impl AccessCapabilities {
    /// The capabilities a Computer that declared nothing had.
    pub const SUPPORTED: Self = Self {
        grants: true,
        full_access: true,
        supports_cwd: true,
        path_style: neha::folder::PathStyle::Posix,
        sandboxed: true,
    };

    /// What a Local Computer can serve until its handshake says otherwise.
    ///
    /// A Space restart forgets what a machine declared; until the daemon
    /// reconnects the machine is treated as serving none of it, so no recorded
    /// command widens access the Space cannot ask about.
    pub const UNSUPPORTED: Self = Self {
        grants: false,
        full_access: false,
        supports_cwd: false,
        path_style: neha::folder::PathStyle::Posix,
        // Unknown access is shown as `None`, not as this placeholder.
        sandboxed: true,
    };

    /// What a Local Computer can serve before its first handshake, with the
    /// path language its recorded Workspace spelling reveals.
    ///
    /// A Space restart forgets what the machine declared, but a Windows
    /// Workspace still names a Windows path: folder validation must accept its
    /// drive-letter paths while the daemon reconnects.
    #[must_use]
    pub fn unsupported_for_workspace(workspace: &str) -> Self {
        Self {
            path_style: workspace_path_style(workspace),
            ..Self::UNSUPPORTED
        }
    }
}

/// What a request waits for.
#[derive(Debug)]
pub enum Answer {
    /// An action finished, with the picture its result carried, if any.
    ActionResult {
        /// What the action returned.
        result: ActionResult,
        /// The picture a screenshot result carried, if it carried one.
        picture: Option<PictureBytes>,
        /// The User's window preview, kept separate from Model pictures.
        ui_preview: Option<neha::computer::WindowPreview>,
    },
    /// An action finished with one or more pictures, as a document render does.
    DocumentResult {
        /// What the action returned.
        result: ActionResult,
        /// The bounded pictures the action rendered, in page order.
        pictures: Vec<PictureBytes>,
    },
    /// A File's bytes arrived.
    Bytes(Vec<u8>),
    /// The Computer refused the request.
    Failed(String),
    /// The Computer answered a Hosted screen-size request.
    ScreenGeometryApplied {
        /// Why it could not apply the size; absent on success.
        error: Option<String>,
    },
    /// The Computer answered a working-directory change request.
    WorkspaceUpdated {
        /// The canonical directory the Computer now serves; absent on failure.
        workspace: Option<String>,
        /// Why it could not change the directory; absent on success.
        error: Option<String>,
    },
    /// The Computer answered a background-process limit change request.
    MaxBackgroundProcessesUpdated {
        /// The limit the Computer now applies; absent on failure.
        limit: Option<usize>,
        /// Why it could not change the limit; absent on success.
        error: Option<String>,
    },
    /// The Computer listed one MCP server's tools.
    McpTools {
        /// The tools listed; empty when the server reported an error.
        tools: Vec<McpToolInfo>,
        /// Why the server could not list its tools.
        error: Option<String>,
    },
    /// The Computer answered one Computer-local MCP tool call.
    McpResult {
        /// The bounded content blocks returned.
        content: Vec<McpResultBlock>,
        /// Whether the server reported a tool-level error.
        is_error: bool,
    },
    /// The Computer answered a Computer MCP configuration read or replacement.
    McpConfig {
        /// The effective configuration the Computer serves; empty when the
        /// configuration was refused.
        servers: Vec<ComputerMcpServerConfig>,
        /// Why the Computer refused to read or save the configuration.
        error: Option<String>,
    },
    /// The channel went away before it answered.
    Gone(String),
}

/// One content block a Computer-local MCP result carried to the Space.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum McpResultBlock {
    /// A text block.
    Text(String),
    /// An inline picture, bounded by the shared picture limits.
    Picture(PictureBytes),
}

/// How an authorized request ended.
///
/// A frame that never entered the writer's queue cannot have run anything, so
/// the caller may bind a replacement channel and send the same request again.
/// A frame that entered the queue may still run on the Computer, so its
/// request is never sent twice.
#[derive(Debug)]
// The answer is matched immediately by the caller; boxing it would add an
// allocation to every channel round trip without reducing live state.
#[allow(clippy::large_enum_variant)]
pub(crate) enum RequestAttempt {
    /// The frame entered the writer's queue; the request ended with this.
    Answered(Answer),
    /// The channel closed before the frame entered the queue, so nothing ran.
    NotSentClosed,
}

/// The screen capabilities this machine declared in its current greeting.
#[derive(Clone, Debug, Default)]
pub struct ScreenDeclaration {
    /// An omitted field leaves the deployment's screen default in effect.
    pub available: Option<bool>,
    /// Explicit opt-in to Local viewer sessions.
    pub local_viewing: bool,
    /// Explicit opt-in to verified viewer input on the shared desktop.
    pub local_control: bool,
    /// Explicit opt-in to the Local app command family.
    pub apps: bool,
    /// Whether the machine actually has an application-control driver
    /// (`dsh-cua` or `agent-desktop`), from the greeting's driver.
    pub has_app_driver: bool,
    /// Whether the daemon accepts a text input event.
    pub supports_text_input: bool,
    /// Whether the daemon accepts the horizontal axis of a wheel event.
    pub supports_horizontal_wheel: bool,
    /// Whether the daemon accepts an app scroll that targets an element or
    /// window instead of numeric coordinates.
    pub supports_app_scroll_target: bool,
    /// The operating system the daemon runs on, when it declared one.
    pub os: Option<PlatformOs>,
    /// Latest complete observation from the backend.
    pub permissions: Vec<neha_computer::channel::PlatformPermission>,
}

impl ScreenDeclaration {
    /// Returns whether one operating-system permission is granted.
    ///
    /// `accessibility` accepts the Linux `atspi` spelling as well, matching
    /// how the daemon reports the same grant on both platforms.
    pub(super) fn permission_granted(&self, kind: &str) -> bool {
        self.permissions.iter().any(|permission| {
            (permission.kind == kind || (kind == "accessibility" && permission.kind == "atspi"))
                && permission.state == "granted"
        })
    }

    pub(super) fn requires_macos_permissions(&self) -> bool {
        self.permissions
            .iter()
            .any(|p| p.kind == "screen_recording")
    }

    pub(super) fn restrict_control(&mut self, macos: bool) {
        if macos {
            self.local_control &= ["screen_recording", "accessibility"].iter().all(|kind| {
                self.permissions
                    .iter()
                    .filter(|p| &p.kind == kind)
                    .map(|p| p.state.as_str())
                    .eq(["granted"])
            });
        }
    }
}

/// One picture a Computer sent back for an action.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PictureBytes {
    /// The media type, such as `image/jpeg`.
    pub media_type: String,
    /// The picture's bytes.
    pub bytes: Vec<u8>,
    /// The picture's width.
    pub width: u32,
    /// The picture's height.
    pub height: u32,
    /// The display width the picture was scaled from.
    pub display_width: u32,
    /// The display height the picture was scaled from.
    pub display_height: u32,
}

impl PictureBytes {
    /// The picture as the loop reads it, when its media type is one this build
    /// makes and its bytes decode as a bounded JPEG.
    ///
    /// The bytes are decoded in full to refuse malformed or oversized JPEGs,
    /// which is CPU-bound; async callers run this on `spawn_blocking`.
    pub fn into_picture(self) -> Option<neha_computer::Picture> {
        neha_computer::picture::from_encoded(
            &self.media_type,
            self.bytes,
            self.width,
            self.height,
            self.display_width,
            self.display_height,
        )
    }
}

/// Returns the request id and answer a Computer frame carries.
///
/// `Pong`, `Hello`, and a screen's outcome answer no request, so they return
/// `None`; the caller uses `Pong` for the heartbeat, refuses a repeated
/// `Hello`, and hands a screen's outcome to the viewer waiting on it.
#[must_use]
pub fn answer(frame: DeviceFrame) -> Option<(u64, Answer)> {
    match frame {
        DeviceFrame::Result {
            id,
            status,
            output,
            picture,
            ui_preview,
        } => {
            let error = match status {
                ActionStatus::Succeeded => None,
                // The wire result carries no separate failure text; the output
                // is what the Computer says about the failure.
                _ if output.text.trim().is_empty() => {
                    Some("the action failed on the Computer".to_owned())
                }
                _ => Some(output.text.clone()),
            };
            Some((
                id,
                Answer::ActionResult {
                    result: ActionResult {
                        status,
                        output,
                        error,
                        usage: Box::new(neha::usage::Usage::default()),
                    },
                    picture: picture.and_then(decode_picture),
                    ui_preview,
                },
            ))
        }
        // A document result above the picture bound is refused before any of
        // its pictures are decoded: the engine never renders that many, so
        // the frame is not an answer the Space asked for.
        DeviceFrame::DocumentResult { id, pictures, .. }
            if pictures.len() > MAX_DOCUMENT_PICTURES =>
        {
            Some((
                id,
                Answer::Failed(format!(
                    "the Computer sent {} rendered pages; one document result carries at most {MAX_DOCUMENT_PICTURES}",
                    pictures.len()
                )),
            ))
        }
        DeviceFrame::DocumentResult {
            id,
            status,
            output,
            pictures,
        } => {
            let error = match status {
                ActionStatus::Succeeded => None,
                _ if output.text.trim().is_empty() => {
                    Some("the action failed on the Computer".to_owned())
                }
                _ => Some(output.text.clone()),
            };
            Some((
                id,
                Answer::DocumentResult {
                    result: ActionResult {
                        status,
                        output,
                        error,
                        usage: Box::new(neha::usage::Usage::default()),
                    },
                    pictures: pictures.into_iter().filter_map(decode_picture).collect(),
                },
            ))
        }
        DeviceFrame::Bytes { id, bytes } => Some((
            id,
            match URL_SAFE_NO_PAD.decode(bytes) {
                Ok(bytes) => Answer::Bytes(bytes),
                Err(_) => Answer::Failed("the Computer sent bytes that are not base64".to_owned()),
            },
        )),
        DeviceFrame::Failed { id, message } => Some((id, Answer::Failed(message))),
        DeviceFrame::ScreenGeometryApplied { id, error } => {
            Some((id, Answer::ScreenGeometryApplied { error }))
        }
        DeviceFrame::WorkspaceUpdated {
            id,
            workspace,
            error,
        } => Some((id, Answer::WorkspaceUpdated { workspace, error })),
        DeviceFrame::MaxBackgroundProcessesUpdated { id, limit, error } => {
            Some((id, Answer::MaxBackgroundProcessesUpdated { limit, error }))
        }
        DeviceFrame::McpTools {
            id, tools, error, ..
        } => Some((
            id,
            Answer::McpTools {
                tools: tools.unwrap_or_default(),
                error,
            },
        )),
        DeviceFrame::McpResult {
            id,
            content,
            is_error,
        } => Some((
            id,
            Answer::McpResult {
                content: content
                    .into_iter()
                    .map(|block| match block {
                        McpContentBlock::Text { text } => McpResultBlock::Text(text),
                        McpContentBlock::Image { picture } => match decode_picture(picture) {
                            Some(picture) => McpResultBlock::Picture(picture),
                            None => McpResultBlock::Text(
                                "[an image from the MCP server could not be decoded]".to_owned(),
                            ),
                        },
                    })
                    .collect(),
                is_error,
            },
        )),
        DeviceFrame::McpConfig { id, servers, error } => {
            Some((id, Answer::McpConfig { servers, error }))
        }
        // A screen's outcome belongs to its own connection: the Space reads
        // these frames to tell a waiting viewer what happened.
        DeviceFrame::ScreenFailed { .. }
        | DeviceFrame::ControlRejected { .. }
        | DeviceFrame::ScreenStopped { .. }
        | DeviceFrame::ProcessEnded { .. }
        | DeviceFrame::ProcessWatchFired { .. }
        | DeviceFrame::ProcessSync { .. }
        | DeviceFrame::McpInventoryUpdated { .. }
        | DeviceFrame::UpdateProgress { .. }
        | DeviceFrame::Hello { .. }
        | DeviceFrame::Permissions { .. }
        | DeviceFrame::Pong => None,
    }
}

/// Decodes the picture one result carried.
///
/// The bytes are ignored when they are not the wire's base64 alphabet: a
/// picture is optional, and not even a malformed one may lose the action's
/// result.
fn decode_picture(picture: WirePicture) -> Option<PictureBytes> {
    let bytes = URL_SAFE_NO_PAD.decode(picture.bytes).ok()?;
    Some(PictureBytes {
        media_type: picture.media_type,
        bytes,
        width: picture.width,
        height: picture.height,
        display_width: picture.display_width,
        display_height: picture.display_height,
    })
}

#[cfg(test)]
mod tests;
