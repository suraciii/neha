//! Stable error codes emitted over the Screen WebSocket (`/api/bots/{bot}/screen`).
//!
//! Every refusal or connection error frame carries one of these codes so the
//! client maps failures exhaustively without echoing raw backend messages.

use std::fmt;

use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// A stable Screen WebSocket error code.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[ts(export_to = "space.ts")]
#[serde(rename_all = "snake_case")]
pub enum ScreenErrorCode {
    /// The screen connection closed unexpectedly before handshake or first picture.
    ScreenDisconnected,
    /// The screen did not start within the attach window.
    NotStarted,
    /// The Computer reported a desktop startup or capture failure.
    DesktopFailed,
    /// The Computer is offline.
    Offline,
    /// The Computer is not accepting new work.
    NotTakingWork,
    /// The Hosted Worker queue is full or timed out waiting for a slot.
    QueueExhausted,
    /// The Computer runtime image could not be downloaded.
    ImagePullFailed,
    /// The Bot moved to another Computer.
    Moved,
    /// This Computer has no watchable screen.
    NoScreen,
    /// The viewer's Session was removed or is no longer valid.
    Unauthorized,
    /// The Computer owner reached their monthly Space spending limit.
    QuotaExceeded,
    /// Deployment credit is exhausted or hosted access is suspended.
    CreditSuspended,
    /// Hosted Compute is paused deployment-wide by the Operator.
    ComputePaused,
    /// Hosted Compute policy or spend store could not be read.
    Unavailable,
    /// A viewer control frame carried malformed or out-of-bounds input.
    InvalidInput,
    /// The Computer rejected an input event on the live screen.
    InputRejected,
    /// The Computer daemon does not support direct text input.
    TextUnsupported,
    /// Another viewer holds control of this screen.
    Taken,
    /// This Local screen is read-only.
    ReadOnly,
    /// This viewer session does not currently control the screen.
    NotControlling,
    /// Blind Vault credential fill failed on the screen.
    VaultFillFailed,
}

impl ScreenErrorCode {
    /// Every error code the Space can emit over the Screen WebSocket.
    pub const ALL: [Self; 21] = [
        Self::ScreenDisconnected,
        Self::NotStarted,
        Self::DesktopFailed,
        Self::Offline,
        Self::NotTakingWork,
        Self::QueueExhausted,
        Self::ImagePullFailed,
        Self::Moved,
        Self::NoScreen,
        Self::Unauthorized,
        Self::QuotaExceeded,
        Self::CreditSuspended,
        Self::ComputePaused,
        Self::Unavailable,
        Self::InvalidInput,
        Self::InputRejected,
        Self::TextUnsupported,
        Self::Taken,
        Self::ReadOnly,
        Self::NotControlling,
        Self::VaultFillFailed,
    ];

    /// Returns the canonical wire slug.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ScreenDisconnected => "screen_disconnected",
            Self::NotStarted => "not_started",
            Self::DesktopFailed => "desktop_failed",
            Self::Offline => "offline",
            Self::NotTakingWork => "not_taking_work",
            Self::QueueExhausted => "queue_exhausted",
            Self::ImagePullFailed => "image_pull_failed",
            Self::Moved => "moved",
            Self::NoScreen => "no_screen",
            Self::Unauthorized => "unauthorized",
            Self::QuotaExceeded => "quota_exceeded",
            Self::CreditSuspended => "credit_suspended",
            Self::ComputePaused => "compute_paused",
            Self::Unavailable => "unavailable",
            Self::InvalidInput => "invalid_input",
            Self::InputRejected => "input_rejected",
            Self::TextUnsupported => "text_unsupported",
            Self::Taken => "taken",
            Self::ReadOnly => "read_only",
            Self::NotControlling => "not_controlling",
            Self::VaultFillFailed => "vault_fill_failed",
        }
    }
}

impl fmt::Display for ScreenErrorCode {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::ScreenErrorCode;

    const GOLDEN: [&str; 21] = [
        "screen_disconnected",
        "not_started",
        "desktop_failed",
        "offline",
        "not_taking_work",
        "queue_exhausted",
        "image_pull_failed",
        "moved",
        "no_screen",
        "unauthorized",
        "quota_exceeded",
        "credit_suspended",
        "compute_paused",
        "unavailable",
        "invalid_input",
        "input_rejected",
        "text_unsupported",
        "taken",
        "read_only",
        "not_controlling",
        "vault_fill_failed",
    ];

    #[test]
    fn every_screen_error_code_matches_its_golden_slug() {
        let slugs: Vec<&str> = ScreenErrorCode::ALL
            .iter()
            .map(|code| code.as_str())
            .collect();
        assert_eq!(slugs, GOLDEN);
        for (code, slug) in ScreenErrorCode::ALL.iter().zip(GOLDEN) {
            assert_eq!(serde_json::to_string(code).unwrap(), format!("\"{slug}\""));
            assert_eq!(
                serde_json::from_str::<ScreenErrorCode>(&format!("\"{slug}\"")).unwrap(),
                *code
            );
        }
    }
}
