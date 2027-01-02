//! The control events a Desktop-managed daemon writes on its stdout pipe.
//!
//! The Desktop shell starts a Local Computer daemon with
//! `NEHA_DESKTOP_MANAGED=1` and reads its stdout line by line as a private
//! NDJSON control pipe. [`DesktopControlEvent`] is the single typed definition
//! of that protocol: the shell consumes it from stdout, while `tracing`
//! diagnostics stay on stderr for people reading logs.
//!
//! [`emit`] writes one record per line through one locked writer, so two
//! concurrent tasks cannot interleave halves of two records. A
//! `desktop_update` record carries the short-lived `desktop_feed_ticket` for a
//! Space update; it travels only on this pipe and is never logged.
//!
//! The Desktop shell and its bundled daemon ship in lockstep: this protocol is
//! not version-negotiated, and an older shell with a newer daemon (or the
//! reverse) is not expected to work together.

use std::sync::{Arc, Mutex};

use neha::computer::{DesktopPowerState, UpdateStage};
use serde::{Deserialize, Serialize};

/// The one writer every control event shares, so a record never interleaves
/// with another record's halves.
static CONTROL_PIPE: Mutex<()> = Mutex::new(());

/// How one screen's viewers or control state changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ScreenChange {
    /// A viewer arrived.
    Opened,
    /// A viewer left.
    Closed,
    /// The set of controlling sessions changed.
    ControlChanged,
}

impl ScreenChange {
    /// The stderr diagnostic event name for this change.
    pub(crate) fn tracing_event(self) -> &'static str {
        match self {
            Self::Opened => "computer.screen.opened",
            Self::Closed => "computer.screen.closed",
            Self::ControlChanged => "computer.control.changed",
        }
    }
}

/// Which part of an Action's lifetime a control event reports.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ActionPhase {
    /// The Space started an Action.
    Started,
    /// The Action returned a result.
    Finished,
    /// The channel dropped the Action before it finished.
    Cancelled,
}

/// One record on the Desktop-managed daemon's stdout control pipe.
///
/// Every field the Desktop shell reads is declared here; the shared golden
/// fixture `tests/fixtures/desktop-control-events.jsonl` pins the JSONL shape
/// that both ends assert.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum DesktopControlEvent {
    /// The channel reached the Space.
    Connected,
    /// The channel to the Space ended.
    Disconnected,
    /// A screen's viewers or control state changed.
    Screen {
        /// Which screen lifecycle change this record reports.
        change: ScreenChange,
        /// How many local viewers hold the screen.
        viewers: usize,
        /// Whether a session controls the screen.
        controlled: bool,
    },
    /// One Computer Action started, finished, or was cancelled.
    Action {
        /// Which part of the Action's lifetime this record reports.
        phase: ActionPhase,
        /// The Bot whose Action this is.
        bot_id: String,
        /// The Action's result status, when it finished with one.
        #[serde(skip_serializing_if = "Option::is_none")]
        status: Option<String>,
    },
    /// The channel could not connect, or lost its connection.
    ConnectFailed {
        /// The structured reason the Desktop shell distinguishes.
        reason: String,
    },
    /// This Computer's Neha is too old for its Space and needs an update.
    UpdateRequired {
        /// The structured reason, `version_mismatch` or `space_outdated`.
        reason: String,
    },
    /// An update is available for this Computer.
    UpdateAvailable,
    /// The Desktop shell, not this daemon, must install a Space update.
    DesktopUpdate {
        /// The stable key of the Space that asked for the update.
        space_key: String,
        /// The Computer this machine is.
        computer_id: String,
        /// The Space origin to download from; absent for an unroutable peer.
        space_url: Option<String>,
        /// The update request the shell answers.
        request_id: String,
        /// The release version the Space wants.
        target_version: String,
        /// The build the target release names, when it carries one.
        target_build_id: Option<String>,
        /// The same-origin relative path of the manifest envelope.
        manifest_path: String,
        /// The artifact digest the Space pinned, when it did.
        expected_sha256: Option<String>,
        /// The short-lived feed ticket; never log it.
        desktop_feed_ticket: Option<String>,
        /// Whether the shell may install this update as soon as it is ready.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        auto_install: bool,
    },
    /// The daemon flushed the `Restarting` progress frame to the Space.
    ///
    /// The shell waits for this receipt (bounded by a short timeout) before
    /// stopping the daemon, so the Space can record the restart and settle a
    /// reconnect on the old version as a rollback.
    DesktopUpdateAck {
        /// The update request whose restart progress was flushed.
        request_id: String,
    },
}

/// One record the Desktop shell writes on the daemon's stdin control pipe.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum DesktopInboundEvent {
    /// Progress the Desktop shell reported for a Space-triggered update.
    DesktopUpdateProgress {
        /// The update request this report answers.
        request_id: String,
        /// The stage the shell reached.
        stage: UpdateStage,
        /// How far a transfer or install has progressed, when known.
        #[serde(default)]
        progress_pct: Option<u8>,
        /// A short human-readable detail, such as a failure reason.
        #[serde(default)]
        message: Option<String>,
    },
    /// The interactive desktop session was unlocked.
    DesktopUnlocked,
    /// The interactive desktop session locked.
    DesktopLocked,
    /// The Desktop shell reported its current device-local power tiers.
    DesktopPower {
        /// Whether the keep-awake tier is actively preventing app suspension.
        keep_awake: bool,
        /// Whether the prevent-auto-lock tier is keeping the display awake.
        prevent_auto_lock: bool,
    },
}

/// The newest device-local desktop power facts one daemon process knows.
///
/// Initialized from the launch environment and updated by the stdin control
/// reader even while no channel is subscribed, so a later reconnect greets
/// the Space with the live tiers instead of the spawn-time environment.
#[derive(Clone, Debug, Default)]
pub struct DesktopPowerCell {
    state: Arc<Mutex<Option<DesktopPowerState>>>,
}

impl DesktopPowerCell {
    /// Creates a cell holding `state`.
    pub fn new(state: Option<DesktopPowerState>) -> Self {
        Self {
            state: Arc::new(Mutex::new(state)),
        }
    }

    /// Reads the newest state.
    pub fn get(&self) -> Option<DesktopPowerState> {
        *self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Replaces the stored state.
    pub fn set(&self, state: Option<DesktopPowerState>) {
        *self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = state;
    }

    /// Records the state carried by one inbound event, when it carries one.
    pub fn observe(&self, event: &DesktopInboundEvent) {
        if let DesktopInboundEvent::DesktopPower {
            keep_awake,
            prevent_auto_lock,
        } = event
        {
            self.set(Some(DesktopPowerState {
                keep_awake: *keep_awake,
                prevent_auto_lock: *prevent_auto_lock,
            }));
        }
    }

    /// Reads the launch-time facts of a Desktop-managed daemon.
    pub fn from_environment(desktop_managed: bool) -> Self {
        let state = desktop_managed.then(|| DesktopPowerState {
            keep_awake: std::env::var("NEHA_DESKTOP_KEEP_AWAKE").ok().as_deref() == Some("1"),
            prevent_auto_lock: std::env::var("NEHA_DESKTOP_PREVENT_AUTO_LOCK")
                .ok()
                .as_deref()
                == Some("1"),
        });
        Self::new(state)
    }
}

/// Whether the `NEHA_DESKTOP_MANAGED` value names a Desktop-managed daemon.
fn is_managed_value(value: Option<&std::ffi::OsStr>) -> bool {
    value.is_some_and(|value| value == "1")
}

/// Whether this process is the Desktop-managed daemon whose stdout is the
/// Desktop shell's private control pipe.
pub(crate) fn desktop_managed() -> bool {
    is_managed_value(std::env::var_os("NEHA_DESKTOP_MANAGED").as_deref())
}

/// Serializes one event as one NDJSON line to `writer` and flushes it.
fn write_event(
    writer: &mut impl std::io::Write,
    event: &DesktopControlEvent,
) -> std::io::Result<()> {
    let mut line = serde_json::to_string(event).map_err(std::io::Error::other)?;
    line.push('\n');
    writer.write_all(line.as_bytes())?;
    writer.flush()
}

/// Sends one control event to the Desktop shell when this daemon is
/// Desktop-managed. Any other daemon ignores it.
pub(crate) fn emit(event: DesktopControlEvent) {
    if !desktop_managed() {
        return;
    }
    // The mutex serializes every control record, and holding the stdout lock
    // keeps ordinary prints from splitting a line this writer has begun.
    let _guard = CONTROL_PIPE
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let mut stdout = std::io::stdout().lock();
    let _ = write_event(&mut stdout, &event);
}

#[cfg(test)]
mod tests {
    use std::ffi::OsStr;

    use super::{ActionPhase, DesktopControlEvent, ScreenChange, is_managed_value, write_event};

    /// The golden JSONL shared with the Desktop shell's parser test.
    const GOLDEN: &str = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/desktop-control-events.jsonl"
    ));

    const BOT: &str = "0192a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a5b";
    const COMPUTER: &str = "0192a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a5b";

    fn golden_events() -> Vec<DesktopControlEvent> {
        vec![
            DesktopControlEvent::Connected,
            DesktopControlEvent::Disconnected,
            DesktopControlEvent::Screen {
                change: ScreenChange::Opened,
                viewers: 1,
                controlled: false,
            },
            DesktopControlEvent::Screen {
                change: ScreenChange::Closed,
                viewers: 0,
                controlled: false,
            },
            DesktopControlEvent::Screen {
                change: ScreenChange::ControlChanged,
                viewers: 2,
                controlled: true,
            },
            DesktopControlEvent::Action {
                phase: ActionPhase::Started,
                bot_id: BOT.to_owned(),
                status: None,
            },
            DesktopControlEvent::Action {
                phase: ActionPhase::Finished,
                bot_id: BOT.to_owned(),
                status: Some("success".to_owned()),
            },
            DesktopControlEvent::Action {
                phase: ActionPhase::Cancelled,
                bot_id: BOT.to_owned(),
                status: None,
            },
            DesktopControlEvent::ConnectFailed {
                reason: "credential".to_owned(),
            },
            DesktopControlEvent::ConnectFailed {
                reason: "version_mismatch".to_owned(),
            },
            DesktopControlEvent::ConnectFailed {
                reason: "space_outdated".to_owned(),
            },
            DesktopControlEvent::UpdateRequired {
                reason: "version_mismatch".to_owned(),
            },
            DesktopControlEvent::UpdateAvailable,
            DesktopControlEvent::DesktopUpdate {
                space_key: "https://space.example.com".to_owned(),
                computer_id: COMPUTER.to_owned(),
                space_url: Some("https://space.example.com".to_owned()),
                request_id: "update-1".to_owned(),
                target_version: "2027.1.1".to_owned(),
                target_build_id: Some("build-1".to_owned()),
                manifest_path: "/api/computer/update/manifest".to_owned(),
                expected_sha256: Some("ab".repeat(32)),
                desktop_feed_ticket: Some("ticket-1".to_owned()),
                auto_install: false,
            },
            DesktopControlEvent::DesktopUpdate {
                space_key: "https://peer-abc.p2p.neha.invalid".to_owned(),
                computer_id: COMPUTER.to_owned(),
                space_url: None,
                request_id: "update-p2p".to_owned(),
                target_version: "2027.1.1".to_owned(),
                target_build_id: None,
                manifest_path: "/api/computer/update/manifest".to_owned(),
                expected_sha256: None,
                desktop_feed_ticket: None,
                auto_install: false,
            },
            DesktopControlEvent::DesktopUpdate {
                space_key: "https://space.example.com".to_owned(),
                computer_id: COMPUTER.to_owned(),
                space_url: Some("https://space.example.com".to_owned()),
                request_id: "update-auto".to_owned(),
                target_version: "2027.1.1".to_owned(),
                target_build_id: Some("build-1".to_owned()),
                manifest_path: "/api/computer/update/manifest".to_owned(),
                expected_sha256: Some("ab".repeat(32)),
                desktop_feed_ticket: Some("ticket-1".to_owned()),
                auto_install: true,
            },
            DesktopControlEvent::DesktopUpdateAck {
                request_id: "update-auto".to_owned(),
            },
        ]
    }

    fn golden_variant_tag(event: &DesktopControlEvent) -> &'static str {
        // Exhaustive match so adding a variant to DesktopControlEvent,
        // ScreenChange, or ActionPhase fails to compile until golden_events()
        // and tests/fixtures/desktop-control-events.jsonl cover it.
        match event {
            DesktopControlEvent::Connected => "connected",
            DesktopControlEvent::Disconnected => "disconnected",
            DesktopControlEvent::Screen { change, .. } => match change {
                ScreenChange::Opened => "screen.opened",
                ScreenChange::Closed => "screen.closed",
                ScreenChange::ControlChanged => "screen.control_changed",
            },
            DesktopControlEvent::Action { phase, .. } => match phase {
                ActionPhase::Started => "action.started",
                ActionPhase::Finished => "action.finished",
                ActionPhase::Cancelled => "action.cancelled",
            },
            DesktopControlEvent::ConnectFailed { .. } => "connect_failed",
            DesktopControlEvent::UpdateRequired { .. } => "update_required",
            DesktopControlEvent::UpdateAvailable => "update_available",
            DesktopControlEvent::DesktopUpdate { .. } => "desktop_update",
            DesktopControlEvent::DesktopUpdateAck { .. } => "desktop_update_ack",
        }
    }

    #[test]
    fn every_control_event_serializes_to_the_shared_golden_jsonl() {
        let golden: Vec<&str> = GOLDEN.lines().filter(|line| !line.is_empty()).collect();
        let events = golden_events();
        assert_eq!(
            golden.len(),
            events.len(),
            "the fixture lists one line per control event"
        );
        let tags: std::collections::BTreeSet<&str> =
            events.iter().map(golden_variant_tag).collect();
        assert_eq!(
            tags,
            std::collections::BTreeSet::from([
                "connected",
                "disconnected",
                "screen.opened",
                "screen.closed",
                "screen.control_changed",
                "action.started",
                "action.finished",
                "action.cancelled",
                "connect_failed",
                "update_required",
                "update_available",
                "desktop_update",
                "desktop_update_ack",
            ]),
            "golden_events() must exercise every DesktopControlEvent variant"
        );
        for (line, event) in golden.iter().zip(&events) {
            assert_eq!(serde_json::to_string(event).unwrap(), *line, "{event:?}");
        }
    }

    #[test]
    fn the_writer_puts_one_event_on_one_line() {
        let mut written = Vec::new();
        for event in golden_events() {
            write_event(&mut written, &event).unwrap();
        }
        let text = String::from_utf8(written).unwrap();
        assert!(text.ends_with('\n'));
        assert_eq!(
            text.lines().collect::<Vec<_>>(),
            GOLDEN.lines().collect::<Vec<_>>()
        );
    }

    #[test]
    fn only_the_explicit_desktop_managed_value_enables_the_control_pipe() {
        assert!(is_managed_value(Some(OsStr::new("1"))));
        for value in ["0", "true", "", " 1", "1 "] {
            assert!(!is_managed_value(Some(OsStr::new(value))), "{value:?}");
        }
        assert!(!is_managed_value(None));
    }

    #[test]
    fn desktop_inbound_progress_parses_optional_fields_and_stages() {
        use neha::computer::UpdateStage;

        use super::DesktopInboundEvent;

        let full: DesktopInboundEvent = serde_json::from_str(
            r#"{"event":"desktop_update_progress","request_id":"update-1","stage":"downloading","progress_pct":42,"message":"fetching"}"#,
        )
        .unwrap();
        assert_eq!(
            full,
            DesktopInboundEvent::DesktopUpdateProgress {
                request_id: "update-1".to_owned(),
                stage: UpdateStage::Downloading,
                progress_pct: Some(42),
                message: Some("fetching".to_owned()),
            }
        );

        let minimal: DesktopInboundEvent = serde_json::from_str(
            r#"{"event":"desktop_update_progress","request_id":"update-2","stage":"restarting"}"#,
        )
        .unwrap();
        assert_eq!(
            minimal,
            DesktopInboundEvent::DesktopUpdateProgress {
                request_id: "update-2".to_owned(),
                stage: UpdateStage::Restarting,
                progress_pct: None,
                message: None,
            }
        );

        let nulls: DesktopInboundEvent = serde_json::from_str(
            r#"{"event":"desktop_update_progress","request_id":"update-3","stage":"failed","progress_pct":null,"message":null}"#,
        )
        .unwrap();
        assert_eq!(
            nulls,
            DesktopInboundEvent::DesktopUpdateProgress {
                request_id: "update-3".to_owned(),
                stage: UpdateStage::Failed,
                progress_pct: None,
                message: None,
            }
        );

        assert!(
            serde_json::from_str::<DesktopInboundEvent>(
                r#"{"event":"desktop_update_progress","request_id":"update-4","stage":"teleporting"}"#
            )
            .is_err(),
            "an unknown stage is refused"
        );
        let unlocked: DesktopInboundEvent =
            serde_json::from_str(r#"{"event":"desktop_unlocked"}"#).unwrap();
        assert_eq!(unlocked, DesktopInboundEvent::DesktopUnlocked);
        let locked: DesktopInboundEvent =
            serde_json::from_str(r#"{"event":"desktop_locked"}"#).unwrap();
        assert_eq!(locked, DesktopInboundEvent::DesktopLocked);
        let power: DesktopInboundEvent = serde_json::from_str(
            r#"{"event":"desktop_power","keep_awake":true,"prevent_auto_lock":false}"#,
        )
        .unwrap();
        assert_eq!(
            power,
            DesktopInboundEvent::DesktopPower {
                keep_awake: true,
                prevent_auto_lock: false,
            }
        );
        assert!(
            serde_json::from_str::<DesktopInboundEvent>(r#"{"event":"unknown"}"#).is_err(),
            "an unknown inbound event is refused"
        );
    }
}
