//! Two-phase capability preflight checks for Computer actions.
//!
//! Phase 1 ([`check_target_capabilities`]) rejects actions whose target
//! Computer cannot accept them — draining Workers, unreachable owner-only
//! Local Computers, and offline Local Computers — strictly before
//! `transfer_precheck` and before the `local && PROCESS_STOP` early allow.
//!
//! Phase 2 ([`check_app_and_secret_screen`]) runs after SSH read-only,
//! process-lifecycle, and Skill script resolution, enforcing Local app-control
//! availability (`offers_apps`, which follows a present driver) and Vault
//! entry/field availability. A missing macOS or Linux permission is not a
//! preflight refusal: [`app_permission_sentence`] gives the planner the guide
//! sentence for a `ComputerPermission` card instead, while a locked Windows
//! desktop refuses outright with the shared lock sentence.

use neha::id::Id;
use neha_loop::RecordedCall as LoopCall;
use neha_record::state::{BotView, ComputerView, RunView, State, VaultRequestView};
use serde_json::Value;

use crate::ports::{BotLinksPort, BotQuotaPort};

/// Why a Local action another User cannot have answered is refused outright.
pub const LOCAL_OWNER_ONLY_REFUSAL: &str = "This Bot runs on its owner's Local Computer; only the \
     machine's owner can approve Local actions here. Move the Bot to a Hosted Computer to share it.";

/// Outcome of the late app-control and blind secret-screen preflight phase.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct AppSecretPreflight {
    /// Whether any referenced Vault secret is a pre-existing saved entry that
    /// requires a one-time User confirmation.
    pub forced_secret_fill: bool,
    /// The exact `http://` origin of the latest browser observation when a
    /// non-card secret fill needs one-time unencrypted-page approval.
    pub http_fill_origin: Option<String>,
}

/// The refusal when a payment card fill is requested on an unencrypted page.
pub const PAYMENT_CARD_HTTP_REFUSAL: &str = "payment cards cannot be filled on \
     unencrypted HTTP pages; switch to HTTPS or complete payment directly on the Screen";

/// Returns the scheme and origin of the latest successful browser observation
/// (`browser_snapshot` or `browser_navigate`) for one target Computer.
pub(super) fn latest_browser_page_origin(run: &RunView, computer: Id) -> Option<(String, String)> {
    for action in run.actions.iter().rev() {
        let on_target = action.computer == Some(computer)
            || (action.computer.is_none() && run.computer.is_none_or(|home| home == computer));
        if !on_target || action.status != neha::record::ActionStatus::Succeeded {
            continue;
        }
        if !matches!(
            action.tool.as_str(),
            neha::tool::BROWSER_SNAPSHOT | neha::tool::BROWSER_NAVIGATE
        ) {
            continue;
        }
        let url = action
            .output
            .lines()
            .next()
            .and_then(|line| line.strip_prefix("URL: "))
            .map(str::trim)
            .filter(|url| !url.is_empty())?;
        let parsed = url::Url::parse(url).ok()?;
        return Some((
            parsed.scheme().to_ascii_lowercase(),
            parsed.origin().ascii_serialization(),
        ));
    }
    None
}

/// Extracts every `(entry, field)` Vault secret reference that a screen,
/// browser, or Local app call asks to blindly type.
pub(super) fn screen_secret_fills(call: &LoopCall) -> Vec<(String, Option<String>)> {
    match call.tool.as_str() {
        neha_loop::tools::SCREEN_ACT | neha_loop::tools::BROWSER_ACT => {
            let secret_kind = if call.tool == neha_loop::tools::BROWSER_ACT {
                "fill_secret"
            } else {
                "type_secret"
            };
            call.arguments
                .get("actions")
                .and_then(Value::as_array)
                .map(|actions| {
                    actions
                        .iter()
                        .filter(|action| {
                            action.get("kind").and_then(Value::as_str) == Some(secret_kind)
                        })
                        .filter_map(|action| {
                            let entry = action.get("entry").and_then(Value::as_str)?.to_owned();
                            let field = action
                                .get("field")
                                .and_then(Value::as_str)
                                .map(ToOwned::to_owned);
                            Some((entry, field))
                        })
                        .collect()
                })
                .unwrap_or_default()
        }
        neha_loop::tools::APP_ACT => call
            .arguments
            .get("actions")
            .and_then(Value::as_array)
            .map(|actions| {
                actions
                    .iter()
                    .filter(|action| {
                        action.get("kind").and_then(Value::as_str) == Some("type_secret")
                    })
                    .filter_map(|action| {
                        let entry = action.get("entry").and_then(Value::as_str)?.to_owned();
                        let field = action
                            .get("field")
                            .and_then(Value::as_str)
                            .map(ToOwned::to_owned);
                        Some((entry, field))
                    })
                    .collect()
            })
            .unwrap_or_default(),
        neha_loop::tools::APP_TYPE_SECRET => call
            .arguments
            .get("entry")
            .and_then(Value::as_str)
            .map(|entry| {
                let field = call
                    .arguments
                    .get("field")
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned);
                vec![(entry.to_owned(), field)]
            })
            .unwrap_or_default(),
        _ => Vec::new(),
    }
}

/// Phase 1 capability preflight for a resolved target Computer.
///
/// Enforces exact refusal precedence:
/// 1. Target Computer draining (`quota.draining_reason`)
/// 2. Unreachable owner-only Local Computer (`LOCAL_OWNER_ONLY_REFUSAL`)
/// 3. Offline Local Computer (`neha::computer::local_unavailable_refusal`)
///
/// Runs strictly before `transfer_precheck`, so an offline Local target fails
/// with offline wording rather than a path-style error.
pub(super) fn check_target_capabilities(
    state: &State,
    quota: &dyn BotQuotaPort,
    links: &dyn BotLinksPort,
    run: &RunView,
    bot: &BotView,
    computer_view: &ComputerView,
    call: &LoopCall,
) -> Result<(), String> {
    let computer = computer_view.id;
    // A Worker that is draining the target Computer must not receive a new
    // action, even when a different Computer hosts the Run.
    if let Some(reason) = quota.draining_reason(computer) {
        return Err(reason);
    }
    // A Local Computer's actions are answered by its owner. When the Run acts
    // for another User, a private Chat the owner cannot reach or a shared
    // Group/Board the owner cannot write in would leave a card nobody may
    // answer; refuse it outright and say what to change instead.
    if computer_view.kind == "local"
        && run.acting != computer_view.owner
        && call.tool != neha_loop::tools::PROCESS_STOP
        && !state.local_computer_owner_can_answer(run.chat, run.acting, bot.id, computer_view.owner)
    {
        return Err(LOCAL_OWNER_ONLY_REFUSAL.to_owned());
    }
    // A Local Computer that is offline answers before a card: an answer could
    // not run, and the Model must say so instead of asking the User to approve
    // a command the machine will never see. Home and granted Local share this
    // rule; a sleeping Hosted Computer still asks and wakes on approval. An SSH
    // Computer is never offline in that sense: the Space dials it when the
    // action runs, and a host that cannot answer fails the action instead of
    // the card. This check runs before a transfer's path precheck, which would
    // otherwise use the style of an absent machine and report a misleading
    // write refusal.
    if computer_view.kind == "local" && !links.online(computer) {
        let status = computer_view
            .update_status
            .or_else(|| links.computer_update_status(computer));
        return Err(neha::computer::local_unavailable_refusal(
            &computer_view.name,
            status,
        ));
    }
    Ok(())
}

/// Phase 2 capability preflight for Local app control and blind Vault secret
/// typing on screens, browsers, and desktop apps.
///
/// Runs after SSH read-only, process-lifecycle, and Skill script resolution.
/// Enforces exact refusal precedence:
/// 1. App-control availability (`offers_apps` -> [`neha::computer::LOCAL_APP_CONTROL_REFUSAL`])
/// 2. Vault secret entry availability and field-key validation
///
/// A present driver with an operating-system permission still missing passes
/// here: the planner answers it with a `ComputerPermission` guide card rather
/// than a refusal, so the Model can reach the in-conversation guide.
#[allow(clippy::too_many_arguments)]
pub(super) fn check_app_and_secret_screen(
    state: &State,
    links: &dyn BotLinksPort,
    acting: Id,
    bot: Id,
    run: Id,
    computer_view: &ComputerView,
    call: &LoopCall,
    run_vault_requests: Option<&[VaultRequestView]>,
) -> Result<AppSecretPreflight, String> {
    let app_tool = neha::tool::is_app_tool(&call.tool);
    let run_view = state.runs.get(&run);
    let subagent = run_view.is_some_and(|view| view.subagent.is_some());
    if app_tool {
        if subagent || !links.offers_apps(state, computer_view, acting) {
            return Err(neha::computer::LOCAL_APP_CONTROL_REFUSAL.to_owned());
        }
        if run_view.is_some_and(|view| !state.attended_for_management(view)) {
            return Err(
                "app control requires the machine owner watching this conversation".to_owned(),
            );
        }
    }
    // Blind typing a secret into a screen or desktop app resolves every named
    // entry before Approval. Current-Run submissions and grants were just
    // authorized by the User for this Run; pre-existing saved entries ask a
    // one-time confirmation so untrusted screen content cannot silently
    // exfiltrate saved passwords.
    let secret_fills = screen_secret_fills(call);
    let mut forced_secret_fill = false;
    let mut has_card = false;
    for (entry_name, field) in &secret_fills {
        let Some(entry) = state
            .usable_vault_entries(acting, bot, Some(run))
            .into_iter()
            .rev()
            .find(|entry| {
                entry.kind == neha::vault::VaultKind::Secret && entry.name == *entry_name
            })
        else {
            return Err(format!(
                "no Vault entry named \"{entry_name}\" is available to you"
            ));
        };
        neha_vault::resolve_secret_field_key(
            entry_name,
            entry.entry_schema().as_ref(),
            field.as_deref(),
        )?;
        let always_confirm = entry.template == Some(neha::vault::VaultTemplate::Card);
        if always_confirm {
            has_card = true;
        }
        let authorized_in_run = !always_confirm
            && (entry.ephemeral_run == Some(run)
                || match run_vault_requests {
                    Some(requests) => requests.iter().any(|request| {
                        request.run == run
                            && ((request.saved && request.request == entry.entry)
                                || request.granted_entry == Some(entry.entry))
                    }),
                    None => false,
                });
        if !authorized_in_run {
            forced_secret_fill = true;
        }
    }
    let mut http_fill_origin = None;
    if !secret_fills.is_empty()
        && matches!(
            call.tool.as_str(),
            neha_loop::tools::SCREEN_ACT | neha_loop::tools::BROWSER_ACT
        )
        && let Some((scheme, origin)) =
            run_view.and_then(|view| latest_browser_page_origin(view, computer_view.id))
        && scheme == "http"
        && origin != "http://"
        && origin != "null"
    {
        if has_card {
            return Err(PAYMENT_CARD_HTTP_REFUSAL.to_owned());
        }
        forced_secret_fill = true;
        http_fill_origin = Some(origin);
    }
    Ok(AppSecretPreflight {
        forced_secret_fill,
        http_fill_origin,
    })
}

/// Returns the complete sentence a system-permission guide card shows when one
/// Local app call still lacks the operating-system permission it needs.
///
/// Accessibility (or Linux `atspi`) is required for every app call; a macOS
/// `app_observe` with `screenshot: true` also requires screen recording. An
/// unknown permission observation fails closed as missing. Windows names the
/// unlock-and-sign-in guide instead of a system-settings permission.
pub(super) fn app_permission_sentence(
    links: &dyn BotLinksPort,
    computer: Id,
    computer_name: &str,
    call: &LoopCall,
) -> Option<String> {
    let accessibility = links.permission_granted(computer, "accessibility") == Some(true)
        || links.permission_granted(computer, "atspi") == Some(true);
    let platform_os = links.platform_os(computer);
    let is_windows = neha::computer::is_windows_platform(platform_os, links.path_style(computer));
    let screenshot = call.tool == neha::tool::APP_OBSERVE
        && call.arguments.get("screenshot").and_then(Value::as_bool) == Some(true);
    let screen_recording = !(screenshot && platform_os == Some("macos"))
        || links.permission_granted(computer, "screen_recording") == Some(true);
    if accessibility && screen_recording {
        return None;
    }
    if is_windows {
        if accessibility {
            return None;
        }
        return Some(format!(
            "Unlock and sign in to \"{computer_name}\" to view and control desktop apps. Commands and files still work while it is locked."
        ));
    }
    let sentence = match (accessibility, screen_recording) {
        (false, false) => format!(
            "Enable Accessibility and Screen Recording permissions in System Settings on \"{computer_name}\" to view and control desktop apps."
        ),
        (false, true) => format!(
            "Enable Accessibility permission in System Settings on \"{computer_name}\" to view and control desktop apps."
        ),
        (true, false) => format!(
            "Enable Screen Recording permission in System Settings on \"{computer_name}\" to capture desktop app screenshots."
        ),
        (true, true) => return None,
    };
    Some(sentence)
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::Arc;

    use futures_util::future::BoxFuture;
    use neha::folder::PathStyle;
    use neha::id::Id;
    use neha::record::{ComputerSharing, RunOrigin, RunStatus};
    use neha::seq::Seq;
    use neha::time::Timestamp;
    use neha::usage::ProviderScope;
    use neha::vault::{VaultBots, VaultKind, VaultTemplate};
    use neha_loop::RecordedCall as LoopCall;
    use neha_record::locks::{LockGuard, Rank};
    use neha_record::state::{
        AutomationView, BotView, ComputerView, RunView, State, StateRef, VaultRequestView,
        VaultView,
    };
    use neha_record::store::RecordBackend;
    use serde_json::json;

    use super::{
        AppSecretPreflight, LOCAL_OWNER_ONLY_REFUSAL, app_permission_sentence,
        check_app_and_secret_screen, check_target_capabilities, latest_browser_page_origin,
    };
    use crate::error::BotError;
    use crate::ports::{BotComputerAccess, BotLinksPort, BotQuotaPort};

    struct StubQuota {
        draining: Option<String>,
    }

    impl BotQuotaPort for StubQuota {
        fn draining_reason(&self, _computer: Id) -> Option<String> {
            self.draining.clone()
        }

        fn hosted_compute_billed(&self) -> BoxFuture<'_, bool> {
            Box::pin(async { false })
        }

        fn check_run_quota<'a>(
            &'a self,
            _store: &'a dyn RecordBackend,
            _scope: ProviderScope,
            _model_name: &'a str,
            _model_priced: bool,
            _model_free: bool,
            _acting: Id,
            _now: Timestamp,
            _in_group: bool,
        ) -> BoxFuture<'a, Result<(), BotError>> {
            Box::pin(async { Ok(()) })
        }

        fn automation_quota_refusal<'a>(
            &'a self,
            _state: StateRef<'a>,
            _work: &'a AutomationView,
            _in_group: bool,
            _now: Timestamp,
        ) -> BoxFuture<'a, Option<String>> {
            Box::pin(async { None })
        }
    }

    struct StubLinks {
        online: bool,
        version: Option<u32>,
        offers_apps: bool,
        status: Option<neha::computer::ComputerUpdateStatus>,
        permissions: HashMap<&'static str, bool>,
        platform_os: Option<&'static str>,
        path_style: PathStyle,
        revocations: Arc<tokio::sync::Mutex<()>>,
    }

    impl StubLinks {
        fn new(online: bool, version: Option<u32>, offers_apps: bool) -> Self {
            Self {
                online,
                version,
                offers_apps,
                status: None,
                permissions: HashMap::new(),
                platform_os: None,
                path_style: PathStyle::Posix,
                revocations: Arc::new(tokio::sync::Mutex::new(())),
            }
        }

        fn with_permission(mut self, kind: &'static str, granted: bool) -> Self {
            self.permissions.insert(kind, granted);
            self
        }

        fn with_platform_os(mut self, platform_os: &'static str) -> Self {
            self.platform_os = Some(platform_os);
            self
        }

        fn with_path_style(mut self, path_style: PathStyle) -> Self {
            self.path_style = path_style;
            self
        }
    }

    impl BotLinksPort for StubLinks {
        fn online(&self, _computer: Id) -> bool {
            self.online
        }

        fn path_style(&self, _computer: Id) -> PathStyle {
            self.path_style
        }

        fn hosted_workers(&self) -> bool {
            false
        }

        fn channel_version(&self, _computer: Id) -> Option<u32> {
            self.version
        }

        fn computer_update_status(
            &self,
            _computer: Id,
        ) -> Option<neha::computer::ComputerUpdateStatus> {
            self.status
        }

        fn access_capabilities(&self, _computer: Id) -> BotComputerAccess {
            BotComputerAccess::default()
        }

        fn read_isolation(&self, _computer: Id) -> Option<neha::computer::ReadIsolationReport> {
            None
        }

        fn lock_revocations(&self) -> BoxFuture<'_, LockGuard<'_>> {
            Box::pin(async move { LockGuard::single(&self.revocations, Rank::Revocations).await })
        }

        fn notify_background_changed(&self, _computer: Id, _acting: Option<Id>) {}

        fn stop_background_scope(
            &self,
            _computer: Id,
            _bot: &str,
            _owner_key: Option<&str>,
            _session: Option<&str>,
        ) {
        }

        fn origin(&self, _computer: Id) -> Option<String> {
            None
        }

        fn public_host(&self) -> Option<String> {
            None
        }

        fn offers_screen(&self, _computer: Id, _kind: &str) -> bool {
            false
        }

        fn offers_apps(&self, _state: &State, _computer: &ComputerView, _acting: Id) -> bool {
            self.offers_apps
        }

        fn permission_granted(&self, _computer: Id, kind: &str) -> Option<bool> {
            self.permissions.get(kind).copied()
        }

        fn platform_os(&self, _computer: Id) -> Option<&'static str> {
            self.platform_os
        }

        fn supports_local_control(&self, _computer: Id) -> bool {
            false
        }

        fn computer_resetting(&self, _computer: Id) -> bool {
            false
        }
    }

    fn call(tool: &str, arguments: serde_json::Value) -> LoopCall {
        LoopCall {
            call: "call-1".to_owned(),
            tool: tool.to_owned(),
            server: None,
            tool_name: None,
            arguments,
            refused: None,
        }
    }

    fn computer_view(id: Id, owner: Id, kind: &str, name: &str) -> ComputerView {
        ComputerView {
            id,
            owner,
            name: name.to_owned(),
            kind: kind.to_owned(),
            working_dir: "/workspace".to_owned(),
            sharing: ComputerSharing::Exclusive,
            space: false,
            screen_geometry: None,
            online: true,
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
            supports_grants: true,
            supports_full_access: true,
            supports_cwd: true,
            execution_policy: None,
            app_grants: Vec::new(),
            require_foreground_consent: None,
            update_policy: None,
            path_style: PathStyle::Posix,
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

    fn bot_view(id: Id, owner: Id, computer: Id) -> BotView {
        serde_json::from_value(json!({
            "id": id,
            "owner": owner,
            "name": "Scout",
            "computer": computer,
            "chat": Id::new(),
            "model": Id::new(),
            "instructions": null,
            "workspace_dir": "scout",
        }))
        .unwrap()
    }

    fn run_view(id: Id, chat: Id, bot: Id, acting: Id) -> RunView {
        let mut run: RunView = serde_json::from_value(json!({
            "id": id,
            "chat": chat,
            "bot": bot,
            "acting": acting,
            "command": id,
            "message": Id::new(),
            "seq": "1",
            "status": RunStatus::Running,
            "reply": null,
            "usage": null,
            "error": null,
            "approval": null,
            "vault_request": null,
            "question": null,
            "cwd": null,
            "cwd_writable": false,
            "once_grant": null,
            "steps": [],
            "actions": [],
            "plan": [],
            "subagent": null,
        }))
        .unwrap();
        run.origin = RunOrigin::User;
        run
    }

    #[test]
    fn early_phase_enforces_draining_owner_only_and_offline_precedence() {
        let owner = Id::new();
        let other = Id::new();
        let chat = Id::new();
        let computer_id = Id::new();
        let bot_id = Id::new();
        let run_id = Id::new();
        let state = State::default();
        let computer = computer_view(computer_id, owner, "local", "Desk Mac");
        let bot = bot_view(bot_id, owner, computer_id);
        let non_owner_run = run_view(run_id, chat, bot_id, other);
        let owner_run = run_view(run_id, chat, bot_id, owner);

        // 1. Draining strictly precedes LOCAL_OWNER_ONLY_REFUSAL and offline.
        let draining = StubQuota {
            draining: Some("worker is draining".to_owned()),
        };
        let offline = StubLinks::new(false, Some(10), false);
        assert_eq!(
            check_target_capabilities(
                &state,
                &draining,
                &offline,
                &non_owner_run,
                &bot,
                &computer,
                &call(neha_loop::tools::SHELL, json!({"command": "ls"})),
            )
            .unwrap_err(),
            "worker is draining"
        );

        // 2. LOCAL_OWNER_ONLY_REFUSAL strictly precedes offline for non-PROCESS_STOP.
        let clean_quota = StubQuota { draining: None };
        assert_eq!(
            check_target_capabilities(
                &state,
                &clean_quota,
                &offline,
                &non_owner_run,
                &bot,
                &computer,
                &call(neha_loop::tools::SHELL, json!({"command": "ls"})),
            )
            .unwrap_err(),
            LOCAL_OWNER_ONLY_REFUSAL
        );

        // 3. Offline Local precedes transfer_file (even with missing transfer args)
        //    and applies to PROCESS_STOP even for a non-owner.
        let expected_offline = neha::computer::local_offline_refusal("Desk Mac");
        assert_eq!(
            check_target_capabilities(
                &state,
                &clean_quota,
                &offline,
                &owner_run,
                &bot,
                &computer,
                &call(neha_loop::tools::TRANSFER_FILE, json!({})),
            )
            .unwrap_err(),
            expected_offline
        );
        assert_eq!(
            check_target_capabilities(
                &state,
                &clean_quota,
                &offline,
                &non_owner_run,
                &bot,
                &computer,
                &call(neha_loop::tools::PROCESS_STOP, json!({"session": "s1"})),
            )
            .unwrap_err(),
            expected_offline
        );

        // 3b. A refused handshake explains the update instead of pretending
        //     the machine is simply offline; the view status wins when set.
        let mut refused = StubLinks::new(false, None, false);
        refused.status = Some(neha::computer::ComputerUpdateStatus::UpdateRequired);
        assert_eq!(
            check_target_capabilities(
                &state,
                &clean_quota,
                &refused,
                &owner_run,
                &bot,
                &computer,
                &call(neha_loop::tools::SHELL, json!({"command": "ls"})),
            )
            .unwrap_err(),
            neha::computer::local_unavailable_refusal(
                "Desk Mac",
                Some(neha::computer::ComputerUpdateStatus::UpdateRequired)
            )
        );
        let mut outdated_view = computer.clone();
        outdated_view.update_status = Some(neha::computer::ComputerUpdateStatus::SpaceOutdated);
        assert_eq!(
            check_target_capabilities(
                &state,
                &clean_quota,
                &StubLinks::new(false, None, false),
                &owner_run,
                &bot,
                &outdated_view,
                &call(neha_loop::tools::SHELL, json!({"command": "ls"})),
            )
            .unwrap_err(),
            neha::computer::local_unavailable_refusal(
                "Desk Mac",
                Some(neha::computer::ComputerUpdateStatus::SpaceOutdated)
            )
        );
    }

    #[test]
    fn late_phase_enforces_offers_apps_and_vault_key_precedence() {
        let owner = Id::new();
        let bot = Id::new();
        let run = Id::new();
        let computer_id = Id::new();
        let computer = computer_view(computer_id, owner, "local", "Desk Mac");
        let mut state = State::default();

        let app_act_secret = call(
            neha_loop::tools::APP_ACT,
            json!({
                "actions": [
                    { "kind": "type_secret", "entry": "github_login", "field": "password" }
                ]
            }),
        );

        // 1. offers_apps refusal precedes missing Vault entry lookup.
        let no_apps = StubLinks::new(true, Some(neha::computer::CHANNEL_VERSION), false);
        assert_eq!(
            check_app_and_secret_screen(
                &state,
                &no_apps,
                owner,
                bot,
                run,
                &computer,
                &app_act_secret,
                None,
            )
            .unwrap_err(),
            neha::computer::LOCAL_APP_CONTROL_REFUSAL
        );

        // 2. With a ready app driver, a missing Vault entry refuses cleanly for
        //    both APP_ACT's secret fill and the standalone APP_TYPE_SECRET.
        let app_type_secret = call(
            neha_loop::tools::APP_TYPE_SECRET,
            json!({ "entry": "github_login", "field": "password" }),
        );
        let apps = StubLinks::new(true, Some(neha::computer::CHANNEL_VERSION), true);
        for secret_call in [&app_act_secret, &app_type_secret] {
            assert_eq!(
                check_app_and_secret_screen(
                    &state,
                    &apps,
                    owner,
                    bot,
                    run,
                    &computer,
                    secret_call,
                    None,
                )
                .unwrap_err(),
                "no Vault entry named \"github_login\" is available to you"
            );
        }

        // 3. With a structured Login entry, an invalid field key refuses, while
        //    a valid field marks pre-existing saved entries as forced_secret_fill
        //    and current-Run granted entries as not forced.
        let entry_id = Id::new();
        state.vault.push(VaultView {
            entry: entry_id,
            owner,
            kind: VaultKind::Secret,
            name: "github_login".to_owned(),
            label: "GitHub".to_owned(),
            hint: String::new(),
            bots: VaultBots::All,
            template: Some(VaultTemplate::Login),
            schema: None,
            values: None,
            ephemeral_run: None,
            sealed: Some(Id::new()),
            seq: Seq::from_i64(1).unwrap(),
        });
        let bad_field_call = call(
            neha_loop::tools::APP_ACT,
            json!({
                "actions": [
                    { "kind": "type_secret", "entry": "github_login", "field": "no_such_field" }
                ]
            }),
        );
        assert!(
            check_app_and_secret_screen(
                &state,
                &apps,
                owner,
                bot,
                run,
                &computer,
                &bad_field_call,
                None,
            )
            .is_err(),
            "unknown Vault secret field must refuse before approval"
        );

        assert_eq!(
            check_app_and_secret_screen(
                &state,
                &apps,
                owner,
                bot,
                run,
                &computer,
                &app_act_secret,
                Some(&[]),
            )
            .unwrap(),
            AppSecretPreflight {
                forced_secret_fill: true,
                http_fill_origin: None
            }
        );

        let granted_request = VaultRequestView {
            request: Id::new(),
            run,
            chat: Id::new(),
            bot,
            acting: owner,
            step: 0,
            index: 0,
            call: "req-1".to_owned(),
            kind: VaultKind::Secret,
            name: "github_login".to_owned(),
            label: "GitHub".to_owned(),
            purpose: "Sign in".to_owned(),
            replace: None,
            template: Some(VaultTemplate::Login),
            schema: None,
            defaults: None,
            ephemeral_only: false,
            granted_entry: Some(entry_id),
            granted_persistent: false,
            saved: false,
            declined: false,
            expired: false,
            answered: true,
            expires_at: None,
            seq: Seq::from_i64(2).unwrap(),
        };
        assert_eq!(
            check_app_and_secret_screen(
                &state,
                &apps,
                owner,
                bot,
                run,
                &computer,
                &app_act_secret,
                Some(&[granted_request]),
            )
            .unwrap(),
            AppSecretPreflight {
                forced_secret_fill: false,
                http_fill_origin: None
            }
        );

        // 4. Payment cards always require explicit one-time confirmation even
        //    when granted or saved in the current Run.
        let card_id = Id::new();
        state.vault.push(VaultView {
            entry: card_id,
            owner,
            kind: VaultKind::Secret,
            name: "travel-card".to_owned(),
            label: "Travel".to_owned(),
            hint: String::new(),
            bots: VaultBots::All,
            template: Some(VaultTemplate::Card),
            schema: None,
            values: None,
            ephemeral_run: Some(run),
            sealed: Some(Id::new()),
            seq: Seq::from_i64(3).unwrap(),
        });
        let card_fill_call = call(
            neha_loop::tools::BROWSER_ACT,
            json!({
                "actions": [
                    { "kind": "fill_secret", "target": "@e1", "entry": "travel-card", "field": "card_number" },
                    { "kind": "fill_secret", "target": "@e2", "entry": "travel-card", "field": "cvv" }
                ]
            }),
        );
        assert_eq!(
            check_app_and_secret_screen(
                &state,
                &apps,
                owner,
                bot,
                run,
                &computer,
                &card_fill_call,
                None,
            )
            .unwrap(),
            AppSecretPreflight {
                forced_secret_fill: true,
                http_fill_origin: None
            }
        );

        // 5. An unattended RunView is refused in preflight for app_* tools
        //    before secret-fill or approval checks, while non-app secret fills
        //    still pass through.
        let unattended_run = Id::new();
        state.runs.insert(
            unattended_run,
            neha_record::state::RunView {
                queued_at: None,
                cwd_configured: false,
                result: None,
                delivered: false,
                tainted: None,
                external_taint: None,
                subagent: None,
                subagent_title: None,
                subagent_parent: None,
                input: None,
                id: unattended_run,
                chat: Id::new(),
                bot,
                acting: owner,
                command: Id::new(),
                settles_command: false,
                origin: neha::record::RunOrigin::Automation,
                origin_attended: false,
                origin_automation: None,
                automation: None,
                quiet: false,
                automation_command: None,
                automation_interval: None,
                automation_generation: None,
                automation_scheduled_at: None,
                automation_manual: false,
                automation_instruction: None,
                session_time_zone: None,
                budget_deadline: None,
                message: Id::new(),
                thread_id: None,
                seq: Seq::from_i64(4).unwrap(),
                started: Some(Seq::from_i64(4).unwrap()),
                started_at: Some(neha::time::Timestamp::UNIX_EPOCH),
                finished_at: None,
                status: neha_record::state::RunStatus::Running,
                reply: None,
                usage: None,
                usage_seq: Seq::ZERO,
                error: None,
                error_code: None,
                approval: None,
                vault_request: None,
                question: None,
                cwd: None,
                cwd_writable: false,
                once_grant: None,
                once_read_grant: None,
                computer: Some(computer.id),
                access: None,
                steps: Vec::new(),
                actions: Vec::new(),
                plan: Vec::new(),
                waiting: None,
                allow_silent: false,
                locale: None,
            },
        );
        assert_eq!(
            check_app_and_secret_screen(
                &state,
                &apps,
                owner,
                bot,
                unattended_run,
                &computer,
                &app_act_secret,
                None,
            )
            .unwrap_err(),
            "app control requires the machine owner watching this conversation"
        );
        let unattended_browser_secret = call(
            neha_loop::tools::BROWSER_ACT,
            json!({
                "actions": [
                    { "kind": "fill_secret", "target": "@e1", "entry": "github_login", "field": "password" }
                ]
            }),
        );
        assert_eq!(
            check_app_and_secret_screen(
                &state,
                &apps,
                owner,
                bot,
                unattended_run,
                &computer,
                &unattended_browser_secret,
                None,
            )
            .unwrap(),
            AppSecretPreflight {
                forced_secret_fill: true,
                http_fill_origin: None
            }
        );
    }

    fn action_view(
        tool: &str,
        output: &str,
        computer: Option<Id>,
        status: &str,
    ) -> neha_record::state::ActionView {
        serde_json::from_value(json!({
            "id": Id::new(),
            "step": 1,
            "tool": tool,
            "arguments": {},
            "computer": computer,
            "status": status,
            "output": output,
            "truncated": false,
            "omitted_bytes": 0,
            "error": null,
        }))
        .expect("an action view")
    }

    fn secret_entry(
        owner: Id,
        run: Id,
        name: &str,
        template: VaultTemplate,
        ephemeral: bool,
    ) -> VaultView {
        VaultView {
            entry: Id::new(),
            owner,
            kind: VaultKind::Secret,
            name: name.to_owned(),
            label: name.to_owned(),
            hint: String::new(),
            bots: VaultBots::All,
            template: Some(template),
            schema: None,
            values: None,
            ephemeral_run: ephemeral.then_some(run),
            sealed: Some(Id::new()),
            seq: Seq::from_i64(1).unwrap(),
        }
    }

    #[test]
    fn latest_browser_page_origin_uses_the_latest_successful_observation() {
        let owner = Id::new();
        let chat = Id::new();
        let bot = Id::new();
        let run = Id::new();
        let computer = Id::new();
        let other = Id::new();
        let mut view = run_view(run, chat, bot, owner);
        view.computer = Some(computer);
        assert_eq!(latest_browser_page_origin(&view, computer), None);

        view.actions.push(action_view(
            neha::tool::BROWSER_SNAPSHOT,
            "URL: http://127.0.0.1:8080/login\nTitle: Login",
            None,
            "succeeded",
        ));
        assert_eq!(
            latest_browser_page_origin(&view, computer),
            Some(("http".to_owned(), "http://127.0.0.1:8080".to_owned()))
        );
        // A later failed observation does not replace the last good one, and
        // an observation on another Computer never applies to this target.
        view.actions.push(action_view(
            neha::tool::BROWSER_NAVIGATE,
            "URL: https://example.com/next\nTitle: Next",
            None,
            "failed",
        ));
        view.actions.push(action_view(
            neha::tool::BROWSER_SNAPSHOT,
            "URL: https://other.example/\nTitle: Other",
            Some(other),
            "succeeded",
        ));
        assert_eq!(
            latest_browser_page_origin(&view, computer),
            Some(("http".to_owned(), "http://127.0.0.1:8080".to_owned()))
        );

        // A later successful navigation replaces it; default ports normalize
        // to the same origin the browser reports.
        view.actions.push(action_view(
            neha::tool::BROWSER_NAVIGATE,
            "URL: HTTPS://Example.com:443/path\nTitle: Secure",
            None,
            "succeeded",
        ));
        assert_eq!(
            latest_browser_page_origin(&view, computer),
            Some(("https".to_owned(), "https://example.com".to_owned()))
        );

        view.actions.push(action_view(
            neha::tool::BROWSER_SNAPSHOT,
            "URL: about:blank\nTitle: (untitled)",
            None,
            "succeeded",
        ));
        assert_eq!(
            latest_browser_page_origin(&view, computer),
            Some(("about".to_owned(), "null".to_owned()))
        );
    }

    #[test]
    fn http_pages_hard_refuse_cards_and_force_one_time_approval_for_other_entries() {
        let owner = Id::new();
        let bot = Id::new();
        let run = Id::new();
        let chat = Id::new();
        let computer = computer_view(Id::new(), owner, "hosted", "Cloud");
        let mut state = State::default();
        state.vault.push(secret_entry(
            owner,
            run,
            "travel-card",
            VaultTemplate::Card,
            true,
        ));
        state.vault.push(secret_entry(
            owner,
            run,
            "saved-card",
            VaultTemplate::Card,
            false,
        ));
        state.vault.push(secret_entry(
            owner,
            run,
            "github_login",
            VaultTemplate::Login,
            true,
        ));
        state.vault.push(secret_entry(
            owner,
            run,
            "saved-login",
            VaultTemplate::Login,
            false,
        ));
        let mut view = run_view(run, chat, bot, owner);
        view.computer = Some(computer.id);
        view.actions.push(action_view(
            neha::tool::BROWSER_SNAPSHOT,
            "URL: http://127.0.0.1:8080/login\nTitle: Login",
            None,
            "succeeded",
        ));
        state.runs.insert(run, view);
        let links = StubLinks::new(true, Some(neha::computer::CHANNEL_VERSION), true);
        let card_fill = call(
            neha_loop::tools::BROWSER_ACT,
            json!({"actions": [{
                "kind": "fill_secret",
                "target": "@e1",
                "entry": "travel-card",
                "field": "card_number"
            }]}),
        );
        let saved_card_fill = call(
            neha_loop::tools::BROWSER_ACT,
            json!({"actions": [{
                "kind": "fill_secret",
                "target": "@e1",
                "entry": "saved-card",
                "field": "card_number"
            }]}),
        );
        let login_fill = call(
            neha_loop::tools::BROWSER_ACT,
            json!({"actions": [{
                "kind": "fill_secret",
                "target": "@e1",
                "entry": "github_login",
                "field": "password"
            }]}),
        );
        let saved_login_fill = call(
            neha_loop::tools::BROWSER_ACT,
            json!({"actions": [{
                "kind": "fill_secret",
                "target": "@e1",
                "entry": "saved-login",
                "field": "password"
            }]}),
        );
        let screen_login = call(
            neha_loop::tools::SCREEN_ACT,
            json!({
                "actions": [{
                    "kind": "type_secret",
                    "entry": "github_login",
                    "field": "password"
                }],
                "observe": false
            }),
        );
        let screen_card = call(
            neha_loop::tools::SCREEN_ACT,
            json!({
                "actions": [{
                    "kind": "type_secret",
                    "entry": "saved-card",
                    "field": "card_number"
                }],
                "observe": false
            }),
        );

        // Payment cards hard-refuse on HTTP, whether submitted this Run or saved.
        for card_call in [&card_fill, &saved_card_fill, &screen_card] {
            assert_eq!(
                check_app_and_secret_screen(
                    &state, &links, owner, bot, run, &computer, card_call, None,
                )
                .unwrap_err(),
                super::PAYMENT_CARD_HTTP_REFUSAL
            );
        }
        // Non-card fills force a one-time approval with the exact HTTP origin,
        // even when the entry was just submitted in this Run.
        for fill_call in [&login_fill, &saved_login_fill, &screen_login] {
            assert_eq!(
                check_app_and_secret_screen(
                    &state, &links, owner, bot, run, &computer, fill_call, None,
                )
                .unwrap(),
                AppSecretPreflight {
                    forced_secret_fill: true,
                    http_fill_origin: Some("http://127.0.0.1:8080".to_owned()),
                }
            );
        }

        // A later HTTPS navigation restores the existing behavior.
        state.runs.get_mut(&run).unwrap().actions.push(action_view(
            neha::tool::BROWSER_NAVIGATE,
            "URL: https://example.com/login\nTitle: Login",
            None,
            "succeeded",
        ));
        assert_eq!(
            check_app_and_secret_screen(
                &state,
                &links,
                owner,
                bot,
                run,
                &computer,
                &login_fill,
                None,
            )
            .unwrap(),
            AppSecretPreflight {
                forced_secret_fill: false,
                http_fill_origin: None,
            }
        );
        assert_eq!(
            check_app_and_secret_screen(
                &state,
                &links,
                owner,
                bot,
                run,
                &computer,
                &saved_login_fill,
                None,
            )
            .unwrap(),
            AppSecretPreflight {
                forced_secret_fill: true,
                http_fill_origin: None,
            }
        );

        // An HTTP navigation alone (without a snapshot) also guards a screen fill.
        state.runs.get_mut(&run).unwrap().actions.push(action_view(
            neha::tool::BROWSER_NAVIGATE,
            "URL: http://clinic.example/visit\nTitle: Clinic",
            None,
            "succeeded",
        ));
        assert_eq!(
            check_app_and_secret_screen(
                &state,
                &links,
                owner,
                bot,
                run,
                &computer,
                &screen_login,
                None,
            )
            .unwrap(),
            AppSecretPreflight {
                forced_secret_fill: true,
                http_fill_origin: Some("http://clinic.example".to_owned()),
            }
        );

        // A non-web page keeps the existing HTTPS-only daemon refusal path.
        state.runs.get_mut(&run).unwrap().actions.push(action_view(
            neha::tool::BROWSER_SNAPSHOT,
            "URL: about:blank\nTitle: (untitled)",
            None,
            "succeeded",
        ));
        assert_eq!(
            check_app_and_secret_screen(
                &state,
                &links,
                owner,
                bot,
                run,
                &computer,
                &login_fill,
                None,
            )
            .unwrap(),
            AppSecretPreflight {
                forced_secret_fill: false,
                http_fill_origin: None,
            }
        );
    }

    #[test]
    fn a_present_driver_passes_preflight_while_the_permission_guide_is_pending() {
        let owner = Id::new();
        let bot = Id::new();
        let run = Id::new();
        let computer_id = Id::new();
        let computer = computer_view(computer_id, owner, "local", "Desk Mac");
        let state = State::default();
        // A driver is present and the owner watches, but no permission was
        // observed: the planner answers with a ComputerPermission card, not
        // preflight with a refusal.
        let links = StubLinks::new(true, Some(neha::computer::CHANNEL_VERSION), true);
        assert_eq!(
            check_app_and_secret_screen(
                &state,
                &links,
                owner,
                bot,
                run,
                &computer,
                &call(neha_loop::tools::APP_WINDOWS, json!({})),
                None,
            )
            .unwrap(),
            AppSecretPreflight {
                forced_secret_fill: false,
                http_fill_origin: None,
            }
        );
    }

    #[test]
    fn a_missing_system_permission_names_the_exact_guide_sentence() {
        let computer = Id::new();
        let app_windows = call(neha_loop::tools::APP_WINDOWS, json!({}));
        let screenshot_observe = call(neha_loop::tools::APP_OBSERVE, json!({"screenshot": true}));
        let text_observe = call(neha_loop::tools::APP_OBSERVE, json!({}));
        let app_act = call(neha_loop::tools::APP_ACT, json!({"actions": []}));
        let name = "Desk Mac";

        // macOS: accessibility is missing; screen recording is only required
        // for a screenshot observation.
        let macos = StubLinks::new(true, Some(neha::computer::CHANNEL_VERSION), true)
            .with_platform_os("macos");
        assert_eq!(
            app_permission_sentence(&macos, computer, name, &app_windows).as_deref(),
            Some(
                "Enable Accessibility permission in System Settings on \"Desk Mac\" to view and control desktop apps."
            )
        );
        assert_eq!(
            app_permission_sentence(&macos, computer, name, &text_observe).as_deref(),
            Some(
                "Enable Accessibility permission in System Settings on \"Desk Mac\" to view and control desktop apps."
            )
        );
        assert_eq!(
            app_permission_sentence(&macos, computer, name, &screenshot_observe).as_deref(),
            Some(
                "Enable Accessibility and Screen Recording permissions in System Settings on \"Desk Mac\" to view and control desktop apps."
            )
        );
        assert_eq!(
            app_permission_sentence(&macos, computer, name, &app_act).as_deref(),
            Some(
                "Enable Accessibility permission in System Settings on \"Desk Mac\" to view and control desktop apps."
            )
        );

        // macOS with accessibility granted: only a screenshot observation
        // still asks for screen recording.
        let macos_accessibility = StubLinks::new(true, Some(neha::computer::CHANNEL_VERSION), true)
            .with_platform_os("macos")
            .with_permission("accessibility", true);
        assert_eq!(
            app_permission_sentence(&macos_accessibility, computer, name, &screenshot_observe)
                .as_deref(),
            Some(
                "Enable Screen Recording permission in System Settings on \"Desk Mac\" to capture desktop app screenshots."
            )
        );
        assert_eq!(
            app_permission_sentence(&macos_accessibility, computer, name, &text_observe),
            None
        );
        let macos_ready = StubLinks::new(true, Some(neha::computer::CHANNEL_VERSION), true)
            .with_platform_os("macos")
            .with_permission("accessibility", true)
            .with_permission("screen_recording", true);
        assert_eq!(
            app_permission_sentence(&macos_ready, computer, name, &screenshot_observe),
            None
        );

        // Windows names the unlock-and-sign-in guide instead of system
        // settings, and never requires screen recording.
        let windows = StubLinks::new(true, Some(neha::computer::CHANNEL_VERSION), true)
            .with_platform_os("windows");
        assert_eq!(
            app_permission_sentence(&windows, computer, name, &screenshot_observe).as_deref(),
            Some(
                "Unlock and sign in to \"Desk Mac\" to view and control desktop apps. Commands and files still work while it is locked."
            )
        );
        let windows_ready = StubLinks::new(true, Some(neha::computer::CHANNEL_VERSION), true)
            .with_platform_os("windows")
            .with_permission("accessibility", true);
        assert_eq!(
            app_permission_sentence(&windows_ready, computer, name, &screenshot_observe),
            None
        );
        // An older Windows daemon that omits `os` is still recognized by its
        // Windows path style.
        let legacy_windows = StubLinks::new(true, Some(neha::computer::CHANNEL_VERSION), true)
            .with_path_style(PathStyle::Windows);
        assert_eq!(
            app_permission_sentence(&legacy_windows, computer, name, &app_windows).as_deref(),
            Some(
                "Unlock and sign in to \"Desk Mac\" to view and control desktop apps. Commands and files still work while it is locked."
            )
        );

        // Linux grants accessibility through atspi; an unknown OS keeps the
        // macOS accessibility sentence and never enforces screen recording.
        let linux_atspi = StubLinks::new(true, Some(neha::computer::CHANNEL_VERSION), true)
            .with_platform_os("linux")
            .with_permission("atspi", true);
        assert_eq!(
            app_permission_sentence(&linux_atspi, computer, name, &app_windows),
            None
        );
        let unknown = StubLinks::new(true, Some(neha::computer::CHANNEL_VERSION), true);
        assert_eq!(
            app_permission_sentence(&unknown, computer, name, &screenshot_observe).as_deref(),
            Some(
                "Enable Accessibility permission in System Settings on \"Desk Mac\" to view and control desktop apps."
            )
        );
    }
}
