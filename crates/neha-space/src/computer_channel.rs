//! The Tier 2 surface a command tier uses to ask one Computer for something.
//!
//! A command that needs a Computer to stop a scope, list a Run's processes,
//! peek at a session, close a screen, apply an update, or open a permission
//! guide asks the Computer's channel in those terms. The `HostFrame` itself,
//! its request id, the reply parsing, and the timeout live here once, so every
//! caller sends the byte-identical frame and meets the same refusal and
//! timeout semantics; no command module assembles a `HostFrame` itself.
//!
//! Local process managers (an in-process Hosted Computer) never go through a
//! channel: a caller checks `CommandPlane::local_process_manager_if_any`
//! first and only then reaches for the remote channel.

use std::sync::Arc;
use std::time::Duration;

use neha::coding_conversation::CodingAgentKind;
use neha::coding_transcript::CodingTranscriptSlice;
use neha::computer::CODING_TRANSCRIPT_CAPABILITY;
use neha::id::Id;
use neha::time::Timestamp;
use neha_computer::HostFrame;

use crate::computer_link::{Answer, ComputerLink, ComputerLinks, UpdateDispatchRefusal};

/// How long a Local Computer has to answer a permission guide request.
pub(crate) const PERMISSION_REQUEST_TIMEOUT: Duration = Duration::from_secs(35);

/// One connected Computer's channel, seen through the operations the command
/// tier needs.
pub(crate) struct ComputerChannel<'a> {
    links: &'a ComputerLinks,
    link: Arc<ComputerLink>,
}

/// What an `apply_update` asks the Computer to install.
#[derive(Clone, Debug)]
pub(crate) struct UpdateRequest {
    /// The request id the Computer reports progress under; the Desktop
    /// download ticket is bound to it.
    pub request_id: String,
    /// The version the Computer should reach.
    pub target_version: String,
    /// The build the Computer should reach, when the release names one.
    pub target_build_id: Option<String>,
    /// The digest the installed package must match, when the release pins one.
    pub expected_sha256: Option<String>,
    /// The ticket that lets a Desktop app download its package.
    pub desktop_feed_ticket: Option<String>,
}

impl ComputerLinks {
    /// The channel to one online Computer, when its link is up.
    pub(crate) fn channel(&self, computer: Id) -> Option<ComputerChannel<'_>> {
        let link = self.link(computer)?;
        Some(ComputerChannel { link, links: self })
    }

    /// Hands one Computer an update on its working or maintenance channel.
    ///
    /// The `HostFrame` is assembled here so every caller sends the same frame;
    /// the distributor decides which live channel carries it and sets the
    /// install-when-ready flag from the Computer's reported capabilities.
    pub(crate) fn apply_update(
        &self,
        computer: Id,
        request: UpdateRequest,
    ) -> Result<(), UpdateDispatchRefusal> {
        self.dispatch_update(
            computer,
            HostFrame::ApplyUpdate {
                request_id: request.request_id,
                target_version: request.target_version,
                target_build_id: request.target_build_id,
                manifest_path: crate::computer_updates::MANIFEST_PATH.to_owned(),
                expected_sha256: request.expected_sha256,
                desktop_feed_ticket: request.desktop_feed_ticket,
                install_when_ready: false,
            },
        )
    }
}

impl ComputerChannel<'_> {
    /// Tells the Computer one screen session closed.
    ///
    /// A notice: the screen answers on its own connection, so nothing waits
    /// and a Computer that cannot take the frame simply misses it.
    pub(crate) fn close_screen(&self, session: &str) -> bool {
        self.link.notify(HostFrame::ScreenClose {
            session: session.to_owned(),
        })
    }

    /// Tells the Computer to end one owner's background sessions, or closes
    /// the channel when the notice cannot be queued.
    pub(crate) fn stop_process_scope(
        &self,
        bot: &str,
        owner_key: Option<&str>,
        session: Option<&str>,
    ) -> bool {
        self.link.notify_reliably(HostFrame::ProcessStopScope {
            bot: bot.to_owned(),
            owner_key: owner_key.map(ToOwned::to_owned),
            session: session.map(ToOwned::to_owned),
        })
    }

    /// Tells the Computer to end every session one Run started, or closes the
    /// channel when the notice cannot be queued.
    pub(crate) fn stop_process_run(&self, bot: &str, run: &str) -> bool {
        self.link.notify_reliably(HostFrame::ProcessStopRun {
            bot: bot.to_owned(),
            run: run.to_owned(),
        })
    }

    /// Asks the Computer which processes a Bot still runs for a Run or an
    /// owner key, within the channel's frame timeout.
    ///
    /// `None` means the Computer did not answer in time, refused the listing,
    /// or answered something that does not parse as a process list; a caller
    /// reconciling sessions treats each the same way and asks again later.
    pub(crate) async fn list_processes(
        &self,
        bot: &str,
        run: &str,
        owner_key: Option<&str>,
        include_all_background: bool,
    ) -> Option<neha_computer::ProcessListReply> {
        let id = self.links.next_id();
        let answer = tokio::time::timeout(
            self.links.frame_timeout(),
            self.link.request(
                id,
                HostFrame::ProcessList {
                    id,
                    bot: bot.to_owned(),
                    run: run.to_owned(),
                    owner_key: owner_key.map(ToOwned::to_owned),
                    include_all_background,
                },
            ),
        )
        .await
        .ok()?;
        let Answer::ActionResult { result, .. } = answer else {
            return None;
        };
        if result.status != neha_computer::ActionStatus::Succeeded {
            return None;
        }
        serde_json::from_str(&result.output.text).ok()
    }

    /// Reads one background session's output.
    ///
    /// The answer is returned as the Computer gave it so the caller maps a
    /// session it no longer holds against its own request.
    pub(crate) async fn peek_process(
        &self,
        bot: &str,
        session: &str,
        owner_key: &str,
        view: neha_computer::ProcessReadView,
    ) -> Answer {
        let id = self.links.next_id();
        self.link
            .request(
                id,
                HostFrame::ProcessPeek {
                    id,
                    bot: bot.to_owned(),
                    session: session.to_owned(),
                    owner_key: owner_key.to_owned(),
                    view,
                },
            )
            .await
    }

    /// Reads one historical coding-agent transcript slice from this Computer.
    ///
    /// A Computer without the `coding_transcript` capability is never sent a
    /// frame; a refusal, timeout, or malformed answer is also `None` so a
    /// best-effort history backfill quietly skips it instead of surfacing an
    /// error to the reader.
    pub(crate) async fn coding_transcript_slice(
        &self,
        bot: &str,
        bot_folder: Option<String>,
        tool: CodingAgentKind,
        agent_session_id: &str,
        started_at: Timestamp,
        ended_at: Timestamp,
    ) -> Option<CodingTranscriptSlice> {
        if !self.link.has_capability(CODING_TRANSCRIPT_CAPABILITY) {
            return None;
        }
        let id = self.links.next_id();
        let answer = tokio::time::timeout(
            self.links.frame_timeout(),
            self.link.request(
                id,
                HostFrame::CodingTranscriptSlice {
                    id,
                    bot: bot.to_owned(),
                    bot_folder,
                    workspace: None,
                    tool,
                    agent_session_id: agent_session_id.to_owned(),
                    started_at,
                    ended_at,
                },
            ),
        )
        .await
        .ok()?;
        let Answer::ActionResult { result, .. } = answer else {
            return None;
        };
        if result.status != neha_computer::ActionStatus::Succeeded {
            return None;
        }
        serde_json::from_str(&result.output.text).ok()
    }

    /// Asks the Computer to open its native permission guide.
    ///
    /// `None` means the Computer did not answer within
    /// [`PERMISSION_REQUEST_TIMEOUT`].
    pub(crate) async fn request_permission(
        &self,
        permission: &str,
        open_settings: bool,
    ) -> Option<Answer> {
        let id = self.links.next_id();
        tokio::time::timeout(
            PERMISSION_REQUEST_TIMEOUT,
            self.link.request(
                id,
                HostFrame::PermissionRequest {
                    id,
                    permission: permission.to_owned(),
                    open_settings,
                },
            ),
        )
        .await
        .ok()
    }
}
