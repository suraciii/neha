//! The narrow Screen boundary the voice Talker calls for `inspect_screen`.
//!
//! One call authorizes the Bot owner's read-only look at a Bot's screen,
//! captures one screenshot from an online Computer through the same remote
//! runtime a Run uses, and standardizes the picture for a vision Model. The
//! caller never learns the Computer identifier, a path, a window title, or a
//! raw daemon error: every refusal is a stable code.

use std::time::Duration;

use neha::computer::ScreenCommand;
use neha::id::Id;
use neha::record::{LocalExecutionPolicy, RuleEffect, RunWaitReason};
use neha_computer::picture::encode_vision;
use neha_computer::{Action, ActionStatus, ComputerRuntime as _, Picture};
use neha_record::state::{RuleView, RunStatus, State, StateAccess as _};

use crate::commands::WorkspaceEnv;
use crate::computer_link::ComputerLinks;
use crate::remote::RemoteRuntime;
use crate::screens::ScreenLeaseKey;

/// The total time one `inspect_screen` call may spend capturing and encoding.
const SCREENSHOT_BUDGET: Duration = Duration::from_secs(5);

/// One screenshot request from a voice conversation.
#[derive(Clone, Debug)]
pub(crate) struct ScreenInspectRequest {
    /// The account speaking to the Talker.
    pub account: Id,
    /// The conversation the voice session belongs to.
    pub chat: Id,
    /// The Bot the Talker is talking to.
    pub bot: Id,
    /// The User's question, kept for the Talker's result text only.
    pub question: String,
}

/// One standardized screenshot the Talker may send to the Model.
#[derive(Clone, Debug)]
pub(crate) struct ScreenInspectOutcome {
    /// The picture in the standard vision encoding (1568px / 300 KiB JPEG).
    pub picture: Picture,
    /// When the Computer took the screenshot, as Unix milliseconds.
    pub captured_at_ms: u64,
}

/// Why one screenshot request was refused.
///
/// Every variant has a stable wire code the Talker maps to tool output; no
/// variant carries an internal identifier, path, title, or raw error.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ScreenInspectRefusal {
    /// No screen the caller may inspect, or the caller may not inspect it.
    NoScreen,
    /// The Bot has no screen open and no active Run to inspect it for.
    ScreenNotOpen,
    /// The Bot's Computer is not connected.
    ScreenOffline,
    /// A person controls the screen, a wait is pending, or a Run holds its lease.
    ScreenBusy,
    /// The existing Local consent, policy, or Ask rule requires a card first.
    ApprovalRequired,
    /// The capture did not finish in five seconds.
    Timeout,
    /// The Computer refused the screenshot or returned an unusable picture.
    CaptureFailed,
    /// The conversation or the Space is already capturing, or captures too fast.
    TooManyRequests,
}

impl ScreenInspectRefusal {
    /// The stable refusal code the Talker reports to the Model.
    #[must_use]
    pub const fn code(self) -> &'static str {
        match self {
            Self::NoScreen => "no_screen",
            Self::ScreenNotOpen => "screen_not_open",
            Self::ScreenOffline => "screen_offline",
            Self::ScreenBusy => "screen_busy",
            Self::ApprovalRequired => "approval_required",
            Self::Timeout => "timeout",
            Self::CaptureFailed => "capture_failed",
            Self::TooManyRequests => "too_many_requests",
        }
    }

    /// Alias for [`Self::code`], for callers that read it like a label.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        self.code()
    }
}

impl std::fmt::Display for ScreenInspectRefusal {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.code())
    }
}

/// The one snapshot of the Bot's screen a request authorizes and captures.
///
/// Every field is copied out of the projection so no lock is held across the
/// capture.
struct ScreenTarget {
    computer: Id,
    kind: String,
    /// The Bot's Computer is its Home Computer, so a rule without a Computer
    /// covers it.
    home: bool,
}

/// Reads the Bot's owner boundary, Chat readability, the Computer's owner
/// boundary, and the Local consent/Ask-rule answer.
fn authorize(state: &State, account: Id, chat: Id, bot: Id) -> Option<ScreenTarget> {
    let bot_view = state.bots.get(&bot)?;
    if bot_view.owner != account {
        return None;
    }
    state.can_use_bot(bot, account)?;
    // The voice session may only read a conversation its account can still read.
    state.container_role(chat, account)?;
    let computer = bot_view.computer;
    let computer_view = state.computers.get(&computer)?;
    if computer_view.kind == "local" && computer_view.owner != account {
        return None;
    }
    Some(ScreenTarget {
        computer,
        kind: computer_view.kind.clone(),
        home: true,
    })
}

/// Returns whether the Bot's current Computer exposes a readable screen.
///
/// The current Computer decides: a Bot moved from an old screen may still
/// inspect the screen of the Computer it lives on now. An SSH Computer, a
/// process-local Hosted Computer without a desktop, and a Local daemon that
/// does not offer local viewing all answer `false`.
fn has_screen(links: &ComputerLinks, target: &ScreenTarget) -> Option<bool> {
    match target.kind.as_str() {
        "hosted" => Some(links.offers_screen(target.computer, "hosted")),
        "local" => {
            if !links.online(target.computer) {
                // The daemon declaration is live state: an offline Local
                // Computer cannot be shown to have a screen, and the caller
                // reports it offline rather than screenless.
                return None;
            }
            Some(links.supports_local_viewing(target.computer))
        }
        _ => Some(false),
    }
}

/// Returns whether one account's voice look at one Bot's screen needs a card.
///
/// This mirrors the existing screen approval policy without creating a card:
/// an explicit Ask rule always asks, and a Local Computer whose policy is
/// `AskFirst` asks until this Bot's owner consent exists. Nothing here widens
/// a policy the Run loop would enforce.
fn approval_required(state: &State, target: &ScreenTarget, account: Id, bot: Id) -> bool {
    let ask_rule = state
        .rules_of(bot)
        .into_iter()
        .any(|rule| screenshot_ask_rule_covers(rule, account, target));
    if ask_rule {
        return true;
    }
    let Some(computer_view) = state.computers.get(&target.computer) else {
        return true;
    };
    if computer_view.kind != "local" {
        return false;
    }
    // Reads on a Local Computer run directly under Allow and AskEvery; only
    // AskFirst asks for the first-use consent of this Bot for this User.
    state.effective_local_execution_policy(computer_view) == LocalExecutionPolicy::AskFirst
        && !state.first_use_allowed(bot, account, target.computer)
}

/// Whether one stored rule is an Ask rule covering a `screenshot` on `target`.
fn screenshot_ask_rule_covers(rule: &RuleView, account: Id, target: &ScreenTarget) -> bool {
    if rule.user != account
        || rule.effect != RuleEffect::Ask
        || rule.tool != neha::tool::SCREENSHOT
        || rule.server.is_some()
        || rule.command_prefix.is_some()
        || rule.path_prefix.is_some()
        || rule.skill.is_some()
        || rule.script.is_some()
    {
        return false;
    }
    match rule.computer.or(rule.app_computer) {
        Some(covered) => covered == target.computer,
        None => target.home && target.kind != "ssh",
    }
}

/// Returns whether one Bot has a non-terminal Run.
fn has_active_run(state: &State, bot: Id) -> bool {
    state
        .runs
        .values()
        .any(|run| run.bot == bot && is_active(run.status))
}

/// Returns whether a Run's status means it still belongs to the Bot's work.
fn is_active(status: RunStatus) -> bool {
    matches!(
        status,
        RunStatus::Queued | RunStatus::Running | RunStatus::Waiting
    )
}

/// Returns whether any active Run of this Bot is waiting on the User in a way
/// a screenshot must not interleave with.
fn has_pending_wait(state: &State, bot: Id) -> bool {
    state
        .runs
        .values()
        .filter(|run| run.bot == bot && is_active(run.status))
        .any(|run| {
            run.approval.is_some()
                || run.question.is_some()
                || run.vault_request.is_some()
                || run.waiting.as_ref().is_some_and(|wait| {
                    matches!(
                        wait.reason,
                        RunWaitReason::Control | RunWaitReason::ControlRequest
                    )
                })
        })
}

/// Returns whether the screen's ownership, control, and wait state still allow
/// this request. The caller checks this before and after the capture.
fn screen_is_free(
    context: &WorkspaceEnv<'_>,
    request: &ScreenInspectRequest,
    target: &ScreenTarget,
) -> Result<(), ScreenInspectRefusal> {
    let screens = context.computers.screens;
    let state = context
        .core
        .state
        .read()
        .map_err(|_| ScreenInspectRefusal::CaptureFailed)?;
    let Some(current) = authorize(&state, request.account, request.chat, request.bot) else {
        return Err(ScreenInspectRefusal::NoScreen);
    };
    if current.computer != target.computer {
        return Err(ScreenInspectRefusal::NoScreen);
    }
    if screens.controlled(target.computer, request.bot) {
        return Err(ScreenInspectRefusal::ScreenBusy);
    }
    let key = ScreenLeaseKey::from_screen_key(state.screen_key(target.computer, request.bot));
    if let Some(holder) = screens.run_lease_holder(key)
        && state
            .runs
            .get(&holder.run)
            .is_some_and(|run| run.status == RunStatus::Running)
    {
        return Err(ScreenInspectRefusal::ScreenBusy);
    }
    if has_pending_wait(&state, request.bot) {
        return Err(ScreenInspectRefusal::ScreenBusy);
    }
    Ok(())
}

/// Captures one screenshot and encodes it for a vision Model.
///
/// The capture runs only on an already-connected Computer: it never wakes a
/// sleeping Worker or a cold Hosted Computer, and it sends only the read-only
/// `Screenshot` command with no Vault environment or credential files.
async fn capture(
    links: &ComputerLinks,
    target: &ScreenTarget,
    bot: Id,
) -> Result<Picture, ScreenInspectRefusal> {
    let link = links
        .link(target.computer)
        .ok_or(ScreenInspectRefusal::ScreenOffline)?;
    let runtime = RemoteRuntime::new(link, bot, links.ids(), SCREENSHOT_BUDGET);
    let captured = tokio::time::timeout(SCREENSHOT_BUDGET, async {
        let action = Action::Screen {
            command: ScreenCommand::Screenshot,
        };
        let result = runtime.execute_at(action, None).await;
        match result.status {
            ActionStatus::Succeeded => {
                let picture = runtime
                    .take_picture()
                    .ok_or(ScreenInspectRefusal::CaptureFailed)?;
                // Encoding decodes and re-encodes the picture, which is
                // CPU-bound; keep it off the async worker thread.
                let bytes = picture.bytes.to_vec();
                let standardized = tokio::task::spawn_blocking(move || encode_vision(&bytes))
                    .await
                    .map_err(|_| ScreenInspectRefusal::CaptureFailed)?
                    .map_err(|_| ScreenInspectRefusal::CaptureFailed)?;
                Ok(standardized)
            }
            ActionStatus::TimedOut => Err(ScreenInspectRefusal::Timeout),
            ActionStatus::Failed | ActionStatus::Unknown => {
                Err(ScreenInspectRefusal::CaptureFailed)
            }
        }
    })
    .await;
    captured.map_err(|_| ScreenInspectRefusal::Timeout)?
}

/// Captures one standardized screenshot of one Bot's screen for voice.
///
/// The request is authorized against the caller's ownership of the Bot and
/// the still-readable Chat, the Bot's current Computer and its screen, the
/// Computer's online channel, an open watch or active Run, the screen's live
/// control/wait/lease state, and the Local consent and Ask rules. The
/// assignment and control state are checked again before and after the
/// capture, so a screen a User takes over mid-capture is discarded instead of
/// returned.
pub(crate) async fn inspect_screen(
    context: &WorkspaceEnv<'_>,
    request: ScreenInspectRequest,
) -> Result<ScreenInspectOutcome, ScreenInspectRefusal> {
    let screens = context.computers.screens;
    let started = std::time::Instant::now();
    let _question = &request.question;
    let target = {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ScreenInspectRefusal::CaptureFailed)?;
        authorize(&state, request.account, request.chat, request.bot)
            .ok_or(ScreenInspectRefusal::NoScreen)?
    };
    match has_screen(context.computers.links, &target) {
        Some(false) => return Err(ScreenInspectRefusal::NoScreen),
        // An offline Local Computer is reported offline below; its live screen
        // declaration cannot be read without a channel.
        None => {
            if !context.computers.links.online(target.computer) {
                return Err(ScreenInspectRefusal::ScreenOffline);
            }
        }
        Some(true) => {}
    }
    if !context.computers.links.online(target.computer) {
        return Err(ScreenInspectRefusal::ScreenOffline);
    }
    {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ScreenInspectRefusal::CaptureFailed)?;
        let watched = screens
            .watched_bots()
            .iter()
            .any(|&(computer, bot)| computer == target.computer && bot == request.bot);
        if !watched && !has_active_run(&state, request.bot) {
            return Err(ScreenInspectRefusal::ScreenNotOpen);
        }
    }
    screen_is_free(context, &request, &target)?;
    {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ScreenInspectRefusal::CaptureFailed)?;
        if approval_required(&state, &target, request.account, request.bot) {
            return Err(ScreenInspectRefusal::ApprovalRequired);
        }
    }
    let _gate = screens
        .begin_screen_inspect(request.chat, request.bot)
        .ok_or(ScreenInspectRefusal::TooManyRequests)?;
    // Re-check under the screen's control guard right before the capture: a
    // claim or move that landed after the first look must win over a stale
    // answer.
    {
        let _ordering = screens
            .lock_control(target.computer, request.bot)
            .await
            .map_err(|_| ScreenInspectRefusal::CaptureFailed)?;
        screen_is_free(context, &request, &target)?;
    }
    let picture = capture(context.computers.links, &target, request.bot).await;
    let outcome = match picture {
        Ok(picture) => Ok(ScreenInspectOutcome {
            picture,
            captured_at_ms: u64::try_from(neha::time::Timestamp::now().as_microseconds() / 1_000)
                .unwrap_or_default(),
        }),
        Err(refusal) => Err(refusal),
    };
    // Re-check after the capture before handing it back: a takeover, move, or
    // new wait during the capture makes the pixels someone else's or stale.
    let _ordering = screens
        .lock_control(target.computer, request.bot)
        .await
        .map_err(|_| ScreenInspectRefusal::CaptureFailed)?;
    if let Err(refusal) = screen_is_free(context, &request, &target) {
        tracing::info!(
            target: "neha::voice",
            bot_id = %request.bot,
            code = refusal.code(),
            elapsed_ms = started.elapsed().as_millis() as u64,
            "inspect_screen discarded after capture"
        );
        return Err(refusal);
    }
    match &outcome {
        Ok(outcome) => tracing::info!(
            target: "neha::voice",
            bot_id = %request.bot,
            bytes = outcome.picture.bytes.len(),
            width = outcome.picture.width,
            height = outcome.picture.height,
            elapsed_ms = started.elapsed().as_millis() as u64,
            code = "ok",
            "inspect_screen captured"
        ),
        Err(refusal) => tracing::info!(
            target: "neha::voice",
            bot_id = %request.bot,
            elapsed_ms = started.elapsed().as_millis() as u64,
            code = refusal.code(),
            "inspect_screen refused"
        ),
    }
    outcome
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::fixtures::{TestSpace, account};
    use crate::computer_link::{
        AccessCapabilities, Answer, ComputerLink, PictureBytes, ScreenDeclaration,
    };
    use crate::identity::Account;
    use neha::record::{Author, EventDraft, EventKind, RuleEffect};
    use neha::seq::Seq;
    use neha_computer::channel::HostFrame;
    use neha_computer::{ActionResult, ToolOutput};
    use neha_record::state::{RuleView, RunStatus, StateCollections as _};
    use serde_json::json;
    use std::sync::{Arc, Mutex};
    use tokio::sync::mpsc;

    /// Opens a Space with one owner, Computer, Chat, and Bot, and no screen link.
    async fn base(kind: &str) -> (TestSpace, Account, Id, Id, Id) {
        let space = TestSpace::open().await;
        let owner = account(true);
        let (computer, bot, chat) = (Id::new(), Id::new(), Id::new());
        let mut computer_data = json!({
            "computer": computer, "owner": owner.id, "kind": kind,
            "workspace": "/tmp/workspace", "name": "Home",
        });
        if kind == "ssh" {
            computer_data["ssh"] = json!({
                "host": "127.0.0.1", "port": 22, "username": "tester",
                "host_key_fingerprint": "SHA256:test", "auth_kind": "password",
                "read_only": false,
            });
        }
        space
            .record(
                Id::new(),
                "screen-inspect-setup",
                vec![
                    EventDraft::new(
                        EventKind::UserJoined,
                        Author::User(owner.id),
                        json!({"display_name": "Ada", "is_admin": true}),
                    ),
                    EventDraft::new(
                        EventKind::ComputerCreated,
                        Author::User(owner.id),
                        computer_data,
                    ),
                    EventDraft::new(
                        EventKind::BotCreated,
                        Author::User(owner.id),
                        json!({
                            "bot": bot, "owner": owner.id, "name": "Scout",
                            "computer": computer, "chat": chat,
                        }),
                    ),
                    EventDraft::new(
                        EventKind::ChatCreated,
                        Author::User(owner.id),
                        json!({"chat": chat, "owner": owner.id, "bot": bot}),
                    ),
                ],
                json!({}),
            )
            .await;
        (space, owner, computer, bot, chat)
    }

    /// Connects a Local daemon that offers viewing and control.
    fn connect_local(
        space: &TestSpace,
        computer: Id,
    ) -> (Arc<ComputerLink>, mpsc::Receiver<HostFrame>) {
        let (frames, incoming) = mpsc::channel(8);
        let link = space.plane.links.connect_with_version(
            computer,
            frames,
            AccessCapabilities::SUPPORTED,
            None,
            None,
            ScreenDeclaration {
                available: Some(true),
                local_viewing: true,
                local_control: true,
                ..ScreenDeclaration::default()
            },
            neha::computer::CHANNEL_VERSION,
            None,
        );
        (link, incoming)
    }

    /// A valid small JPEG picture the fake daemon answers a screenshot with.
    fn jpeg_bytes() -> PictureBytes {
        let picture = neha_computer::encode_picture(&[0u8; 12], 2, 2).expect("a JPEG");
        PictureBytes {
            media_type: picture.media_type.to_owned(),
            bytes: picture.bytes.to_vec(),
            width: picture.width,
            height: picture.height,
            display_width: picture.display_width,
            display_height: picture.display_height,
        }
    }

    /// Answers each Action frame with `reply`, asserting it is only a
    /// screenshot carrying no Vault material.
    fn spawn_responder(
        link: Arc<ComputerLink>,
        mut incoming: mpsc::Receiver<HostFrame>,
        reply: impl Fn() -> Answer + Send + 'static,
    ) -> (Arc<Mutex<Vec<Action>>>, tokio::task::JoinHandle<()>) {
        let actions = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&actions);
        let task = tokio::spawn(async move {
            while let Some(frame) = incoming.recv().await {
                let HostFrame::Action {
                    id,
                    action,
                    env,
                    secret_files,
                    ..
                } = frame
                else {
                    continue;
                };
                let action = Action::from(action);
                assert!(
                    matches!(
                        &action,
                        Action::Screen {
                            command: ScreenCommand::Screenshot
                        }
                    ),
                    "inspect_screen must send only Screenshot, got {action:?}"
                );
                assert!(env.is_empty(), "a screenshot carries no Vault environment");
                assert!(
                    secret_files.is_empty(),
                    "a screenshot carries no Vault files"
                );
                if let Ok(mut seen) = seen.lock() {
                    seen.push(action);
                }
                link.deliver(id, reply());
            }
        });
        (actions, task)
    }

    fn request(account: Id, chat: Id, bot: Id) -> ScreenInspectRequest {
        ScreenInspectRequest {
            account,
            chat,
            bot,
            question: "What is on the screen?".to_owned(),
        }
    }

    fn allow_screen_first_use(space: &TestSpace, bot: Id, owner: Id, computer: Id) {
        space
            .state
            .write()
            .unwrap()
            .insert_first_use_allowed((bot, owner, computer));
    }

    async fn event_count(space: &TestSpace) -> usize {
        space
            .plane
            .store
            .reader()
            .events_from(Seq::ZERO, 1000)
            .await
            .unwrap()
            .events
            .len()
    }

    #[tokio::test]
    async fn an_owner_screenshot_is_standardized_and_sends_only_screenshot() {
        let (space, owner, computer, bot, chat) = base("local").await;
        let (link, incoming) = connect_local(&space, computer);
        let _watch = space.plane.screens.open(computer, bot, owner.id);
        allow_screen_first_use(&space, bot, owner.id, computer);
        let before = event_count(&space).await;
        let (actions, responder) =
            spawn_responder(Arc::clone(&link), incoming, || Answer::ActionResult {
                result: ActionResult::succeeded(ToolOutput::full("screenshot 2x2")),
                picture: Some(jpeg_bytes()),
                ui_preview: None,
            });

        let outcome = inspect_screen(
            &space.context().workspace_env(),
            request(owner.id, chat, bot),
        )
        .await
        .expect("the owner's screenshot is allowed");

        assert_eq!(outcome.picture.media_type, "image/jpeg");
        assert!(outcome.picture.width > 0 && outcome.picture.height > 0);
        assert!(outcome.picture.width <= neha_computer::picture::VISION_MAX_EDGE);
        assert!(outcome.picture.height <= neha_computer::picture::VISION_MAX_EDGE);
        assert!(outcome.picture.bytes.len() <= neha_computer::picture::VISION_MAX_PICTURE_BYTES);
        assert!(outcome.captured_at_ms > 0);
        assert_eq!(actions.lock().unwrap().len(), 1);
        assert_eq!(
            event_count(&space).await,
            before,
            "inspect_screen writes no Record events"
        );

        // The same conversation cannot capture again inside the interval.
        let refused = inspect_screen(
            &space.context().workspace_env(),
            request(owner.id, chat, bot),
        )
        .await;
        assert_eq!(refused.unwrap_err(), ScreenInspectRefusal::TooManyRequests);
        responder.abort();
    }

    #[tokio::test]
    async fn non_owner_foreign_local_ssh_and_process_local_hosted_are_no_screen() {
        // A non-owner cannot inspect even a watched, online Local screen.
        let (space, owner, computer, bot, chat) = base("local").await;
        let (_link, _incoming) = connect_local(&space, computer);
        let _watch = space.plane.screens.open(computer, bot, owner.id);
        allow_screen_first_use(&space, bot, owner.id, computer);
        let other = account(false);
        assert_eq!(
            inspect_screen(
                &space.context().workspace_env(),
                request(other.id, chat, bot)
            )
            .await
            .unwrap_err(),
            ScreenInspectRefusal::NoScreen
        );

        // A Local Computer another account owns is not the Bot owner's screen.
        let foreign = TestSpace::open().await;
        let owner = account(true);
        let other = account(false);
        let (computer, bot, chat) = (Id::new(), Id::new(), Id::new());
        foreign
            .record(
                Id::new(),
                "foreign-local-screen",
                vec![
                    EventDraft::new(
                        EventKind::UserJoined,
                        Author::User(owner.id),
                        json!({"display_name": "Ada", "is_admin": true}),
                    ),
                    EventDraft::new(
                        EventKind::UserJoined,
                        Author::User(other.id),
                        json!({"display_name": "Bo", "is_admin": false}),
                    ),
                    EventDraft::new(
                        EventKind::ComputerCreated,
                        Author::User(other.id),
                        json!({
                            "computer": computer, "owner": other.id, "kind": "local",
                            "workspace": "/tmp/workspace", "name": "Bo's machine",
                        }),
                    ),
                    EventDraft::new(
                        EventKind::BotCreated,
                        Author::User(owner.id),
                        json!({
                            "bot": bot, "owner": owner.id, "name": "Scout",
                            "computer": computer, "chat": chat,
                        }),
                    ),
                    EventDraft::new(
                        EventKind::ChatCreated,
                        Author::User(owner.id),
                        json!({"chat": chat, "owner": owner.id, "bot": bot}),
                    ),
                ],
                json!({}),
            )
            .await;
        assert_eq!(
            inspect_screen(
                &foreign.context().workspace_env(),
                request(owner.id, chat, bot)
            )
            .await
            .unwrap_err(),
            ScreenInspectRefusal::NoScreen
        );

        // An SSH Computer has no screen.
        let (ssh, owner, _computer, bot, chat) = base("ssh").await;
        assert_eq!(
            inspect_screen(&ssh.context().workspace_env(), request(owner.id, chat, bot))
                .await
                .unwrap_err(),
            ScreenInspectRefusal::NoScreen
        );

        // A process-local Hosted Computer offers no desktop.
        let (hosted, owner, _computer, bot, chat) = base("hosted").await;
        assert_eq!(
            inspect_screen(
                &hosted.context().workspace_env(),
                request(owner.id, chat, bot)
            )
            .await
            .unwrap_err(),
            ScreenInspectRefusal::NoScreen
        );
    }

    #[tokio::test]
    async fn offline_closed_busy_and_leased_screens_refuse_before_capture() {
        // An offline Local Computer is reported offline.
        let (space, owner, _computer, bot, chat) = base("local").await;
        assert_eq!(
            inspect_screen(
                &space.context().workspace_env(),
                request(owner.id, chat, bot)
            )
            .await
            .unwrap_err(),
            ScreenInspectRefusal::ScreenOffline
        );

        // An online screen with no watch and no active Run is not opened on a
        // cold request.
        let (space, owner, computer, bot, chat) = base("local").await;
        let (_link, _incoming) = connect_local(&space, computer);
        allow_screen_first_use(&space, bot, owner.id, computer);
        assert_eq!(
            inspect_screen(
                &space.context().workspace_env(),
                request(owner.id, chat, bot)
            )
            .await
            .unwrap_err(),
            ScreenInspectRefusal::ScreenNotOpen
        );

        // A User holding control closes the screen to inspection.
        let (space, owner, computer, bot, chat) = base("local").await;
        let (_link, _incoming) = connect_local(&space, computer);
        allow_screen_first_use(&space, bot, owner.id, computer);
        let viewer = space.plane.screens.open(computer, bot, owner.id);
        assert!(space.plane.screens.claim(&viewer.session).is_ok());
        assert_eq!(
            inspect_screen(
                &space.context().workspace_env(),
                request(owner.id, chat, bot)
            )
            .await
            .unwrap_err(),
            ScreenInspectRefusal::ScreenBusy
        );

        // A pending Approval (or Question/Vault/Control request) is busy.
        let (space, owner, computer, bot, chat) = base("local").await;
        let (_link, _incoming) = connect_local(&space, computer);
        allow_screen_first_use(&space, bot, owner.id, computer);
        let run = space.queue_run_for_test(bot, chat, owner.id);
        space
            .state
            .write()
            .unwrap()
            .runs
            .get_mut(&run)
            .unwrap()
            .approval = Some(Id::new());
        assert_eq!(
            inspect_screen(
                &space.context().workspace_env(),
                request(owner.id, chat, bot)
            )
            .await
            .unwrap_err(),
            ScreenInspectRefusal::ScreenBusy
        );

        // A running Run holding the screen lease is busy.
        let (space, owner, computer, bot, chat) = base("local").await;
        let (_link, _incoming) = connect_local(&space, computer);
        allow_screen_first_use(&space, bot, owner.id, computer);
        let run = space.queue_run_for_test(bot, chat, owner.id);
        space
            .state
            .write()
            .unwrap()
            .runs
            .get_mut(&run)
            .unwrap()
            .status = RunStatus::Running;
        space
            .plane
            .screens
            .acquire_run_lease(computer, bot, run, chat, owner.id)
            .expect("the lease is free");
        assert_eq!(
            inspect_screen(
                &space.context().workspace_env(),
                request(owner.id, chat, bot)
            )
            .await
            .unwrap_err(),
            ScreenInspectRefusal::ScreenBusy
        );
    }

    #[tokio::test]
    async fn local_without_consent_or_with_an_ask_rule_requires_approval() {
        // A fresh Local Computer's AskFirst policy has no screen consent yet.
        let (space, owner, computer, bot, chat) = base("local").await;
        let (_link, _incoming) = connect_local(&space, computer);
        let _watch = space.plane.screens.open(computer, bot, owner.id);
        assert_eq!(
            inspect_screen(
                &space.context().workspace_env(),
                request(owner.id, chat, bot)
            )
            .await
            .unwrap_err(),
            ScreenInspectRefusal::ApprovalRequired
        );

        // Existing consent does not bypass an explicit Ask rule.
        allow_screen_first_use(&space, bot, owner.id, computer);
        space.state.write().unwrap().rules.push(RuleView {
            rule: Id::new(),
            bot,
            user: owner.id,
            effect: RuleEffect::Ask,
            tool: "screenshot".to_owned(),
            command_prefix: None,
            path_prefix: None,
            server: None,
            skill: None,
            script: None,
            screen: false,
            app_computer: None,
            seq: Seq::from_i64(1).unwrap(),
            computer: None,
        });
        assert_eq!(
            inspect_screen(
                &space.context().workspace_env(),
                request(owner.id, chat, bot)
            )
            .await
            .unwrap_err(),
            ScreenInspectRefusal::ApprovalRequired
        );
    }

    #[tokio::test]
    async fn a_failed_capture_returns_only_the_stable_code() {
        let (space, owner, computer, bot, chat) = base("local").await;
        let (link, incoming) = connect_local(&space, computer);
        let _watch = space.plane.screens.open(computer, bot, owner.id);
        allow_screen_first_use(&space, bot, owner.id, computer);
        let (_actions, responder) = spawn_responder(link, incoming, || Answer::ActionResult {
            result: ActionResult::failed("/home/secret/window-title"),
            picture: None,
            ui_preview: None,
        });
        let refused = inspect_screen(
            &space.context().workspace_env(),
            request(owner.id, chat, bot),
        )
        .await;
        assert_eq!(refused.unwrap_err(), ScreenInspectRefusal::CaptureFailed);
        responder.abort();
    }

    #[tokio::test]
    async fn a_silent_computer_times_out_within_the_five_second_budget() {
        let (space, owner, computer, bot, chat) = base("local").await;
        let (_link, _incoming) = connect_local(&space, computer);
        let _watch = space.plane.screens.open(computer, bot, owner.id);
        allow_screen_first_use(&space, bot, owner.id, computer);
        tokio::time::pause();
        let refused = inspect_screen(
            &space.context().workspace_env(),
            request(owner.id, chat, bot),
        )
        .await;
        assert_eq!(refused.unwrap_err(), ScreenInspectRefusal::Timeout);
    }
}
