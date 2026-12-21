//! Two-phase capability preflight checks for Computer actions.
//!
//! Phase 1 ([`check_target_capabilities`]) rejects actions whose target
//! Computer cannot accept them — draining Workers, unreachable owner-only
//! Local Computers, offline Local Computers, and incompatible process/browser
//! channel versions — strictly before `transfer_precheck` and before the
//! `local && PROCESS_STOP` early allow.
//!
//! Phase 2 ([`check_app_and_secret_screen`]) runs after SSH read-only,
//! process-lifecycle, and Skill script resolution, enforcing Local app-control
//! readiness (`offers_apps`), channel versions for app observation (v22) and
//! blind secret typing (v16), and Vault entry/field availability.

use neha::id::Id;
use neha_loop::RecordedCall as LoopCall;
use neha_record::state::{BotView, ComputerView, RunView, State, VaultRequestView};
use serde_json::Value;

use crate::ports::{BotLinksPort, BotQuotaPort};

/// Why a Local action another User cannot have answered is refused outright.
pub const LOCAL_OWNER_ONLY_REFUSAL: &str = "This Bot runs on its owner's Local Computer; only the \
     machine's owner can approve Local actions here. Move the Bot to a Hosted Computer to share it.";

/// Outcome of the late app-control and blind secret-screen preflight phase.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct AppSecretPreflight {
    /// Whether any referenced Vault secret is a pre-existing saved entry that
    /// requires a one-time User confirmation.
    pub forced_secret_fill: bool,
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
/// 3. Offline Local Computer (`neha::computer::local_offline_refusal`)
/// 4. Managed process tool channel versions (`is_process`)
/// 5. Hosted browser tool channel version (`is_browser`)
///
/// Runs strictly before `transfer_precheck` (so an offline Local target fails
/// with offline wording rather than a path-style error) and strictly before
/// the `local && PROCESS_STOP` early allow (so an older channel never receives
/// a process frame it cannot decode).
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
        return Err(neha::computer::local_offline_refusal(&computer_view.name));
    }
    // A Computer whose known channel version predates the process frames
    // cannot serve any of these tools, and one older than
    // `PROCESS_CWD_WAIT_VERSION` cannot serve `cwd` or `wait_for_exit`.
    // Refusing here keeps the first-use card (and the Vault audit behind it)
    // from asking for work the machine will never accept; the final gate after
    // the lazy bind stays as the last word.
    if neha_loop::tools::is_process(&call.tool)
        && let Some(version) = links.channel_version(computer)
    {
        if let Some(reason) = neha::computer::process_version_refusal(version) {
            return Err(reason);
        }
        if call.tool == neha_loop::tools::PROCESS_START
            && call.arguments.get("cwd").is_some_and(|cwd| !cwd.is_null())
            && let Some(reason) = neha::computer::process_cwd_version_refusal(version)
        {
            return Err(reason);
        }
        if call.tool == neha_loop::tools::PROCESS_READ
            && call.arguments.get("wait_for_exit").and_then(Value::as_bool) == Some(true)
            && let Some(reason) = neha::computer::process_wait_for_exit_version_refusal(version)
        {
            return Err(reason);
        }
        // A Computer older than the background frames would drop the whole
        // channel on an unknown field or silently ignore the request. Refuse
        // here so no card promises work the machine cannot accept.
        let present = |name: &str| {
            call.arguments
                .get(name)
                .is_some_and(|value| !value.is_null())
        };
        let background_requested = call.tool == neha_loop::tools::PROCESS_START
            && (call.arguments.get("background").and_then(Value::as_bool) == Some(true)
                || present("label")
                || present("notify_on_exit")
                || present("watch_idle_secs")
                || present("watch_max_secs"))
            || call.tool == neha_loop::tools::PROCESS_READ
                && (call.arguments.get("view").and_then(Value::as_str) == Some("screen")
                    || present("watch_idle_secs"))
            || call.tool == neha_loop::tools::PROCESS_WRITE && present("watch_idle_secs");
        if background_requested
            && let Some(reason) = neha::computer::process_background_version_refusal(version)
        {
            return Err(reason);
        }
    }
    // A Worker older than the Hosted browser tools would close its channel on
    // the command or ignore the scroll axis. Refusing here keeps a first-use
    // card (and the Vault audit behind a `fill_secret`) from asking for work
    // the machine will never accept; the dispatch gate stays as the last word.
    if neha_loop::tools::is_browser(&call.tool)
        && let Some(version) = links.channel_version(computer)
        && let Some(reason) = neha::computer::browser_cdp_version_refusal(version)
    {
        return Err(reason);
    }
    Ok(())
}

/// Phase 2 capability preflight for Local app control and blind Vault secret
/// typing on screens, browsers, and desktop apps.
///
/// Runs after SSH read-only, process-lifecycle, and Skill script resolution.
/// Enforces exact refusal precedence:
/// 1. App-control availability (`offers_apps` -> [`neha::computer::LOCAL_APP_CONTROL_REFUSAL`])
/// 2. App-observation / action channel version (`app_observe_version_refusal`, v22)
/// 3. Blind secret-typing channel version (`secret_screen_version_refusal`, v16)
/// 4. Vault secret entry availability and field-key validation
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
    let computer = computer_view.id;
    let app_tool = neha::tool::is_app_tool(&call.tool);
    if app_tool && !links.offers_apps(computer_view, acting) {
        return Err(neha::computer::LOCAL_APP_CONTROL_REFUSAL.to_owned());
    }
    // The application observation and action surface arrived in channel
    // version 22. A daemon older than that would reject the new frame or
    // ignore a query, so refuse before approval and again after binding.
    if app_tool
        && (matches!(
            call.tool.as_str(),
            neha_loop::tools::APP_OBSERVE | neha_loop::tools::APP_ACT
        ) || (call.tool == neha_loop::tools::APP_WINDOWS
            && call
                .arguments
                .get("query")
                .is_some_and(|query| !query.is_null())))
        && let Some(version) = links.channel_version(computer)
        && let Some(reason) = neha::computer::app_observe_version_refusal(version)
    {
        return Err(reason);
    }
    // Blind typing a secret into a screen or desktop app resolves every named
    // entry before Approval. Current-Run submissions and grants were just
    // authorized by the User for this Run; pre-existing saved entries ask a
    // one-time confirmation so untrusted screen content cannot silently
    // exfiltrate saved passwords.
    let secret_fills = screen_secret_fills(call);
    if !secret_fills.is_empty()
        && let Some(version) = links.channel_version(computer)
        && let Some(reason) = neha::computer::secret_screen_version_refusal(version)
    {
        return Err(reason);
    }
    let mut forced_secret_fill = false;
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
        let authorized_in_run = entry.ephemeral_run == Some(run)
            || match run_vault_requests {
                Some(requests) => requests.iter().any(|request| {
                    request.run == run
                        && ((request.saved && request.request == entry.entry)
                            || request.granted_entry == Some(entry.entry))
                }),
                None => false,
            };
        if !authorized_in_run {
            forced_secret_fill = true;
        }
    }
    Ok(AppSecretPreflight { forced_secret_fill })
}

#[cfg(test)]
mod tests {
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
        BotView, ComputerView, RunView, StandingWorkView, State, StateRef, VaultRequestView,
        VaultView,
    };
    use neha_record::store::RecordBackend;
    use serde_json::json;

    use super::{
        AppSecretPreflight, LOCAL_OWNER_ONLY_REFUSAL, check_app_and_secret_screen,
        check_target_capabilities,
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
            _acting: Id,
            _now: Timestamp,
            _in_group: bool,
        ) -> BoxFuture<'a, Result<(), BotError>> {
            Box::pin(async { Ok(()) })
        }

        fn standing_quota_refusal<'a>(
            &'a self,
            _state: StateRef<'a>,
            _work: &'a StandingWorkView,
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
        revocations: Arc<tokio::sync::Mutex<()>>,
    }

    impl StubLinks {
        fn new(online: bool, version: Option<u32>, offers_apps: bool) -> Self {
            Self {
                online,
                version,
                offers_apps,
                revocations: Arc::new(tokio::sync::Mutex::new(())),
            }
        }
    }

    impl BotLinksPort for StubLinks {
        fn online(&self, _computer: Id) -> bool {
            self.online
        }

        fn path_style(&self, _computer: Id) -> PathStyle {
            PathStyle::Posix
        }

        fn hosted_workers(&self) -> bool {
            false
        }

        fn channel_version(&self, _computer: Id) -> Option<u32> {
            self.version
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

        fn offers_apps(&self, _computer: &ComputerView, _acting: Id) -> bool {
            self.offers_apps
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
            workspace: "/workspace".to_owned(),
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
            start_failed: None,
            restoring: None,
            awake_since: None,
            draining_reason: None,
            supports_grants: true,
            supports_full_access: true,
            supports_cwd: true,
            execution_policy: None,
            path_style: PathStyle::Posix,
            sandboxed: None,
            home_bots: Vec::new(),
            granted_bots: Vec::new(),
            ssh: None,
            ssh_status: None,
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
    fn early_phase_enforces_draining_owner_only_offline_and_version_precedence() {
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

        // 4. Process channel version check precedes PROCESS_STOP early allow,
        //    and sub-feature / browser version gates refuse older daemons.
        let old_process = StubLinks::new(true, Some(neha::computer::PROCESS_VERSION - 1), false);
        assert_eq!(
            check_target_capabilities(
                &state,
                &clean_quota,
                &old_process,
                &non_owner_run,
                &bot,
                &computer,
                &call(neha_loop::tools::PROCESS_STOP, json!({"session": "s1"})),
            )
            .unwrap_err(),
            neha::computer::process_version_refusal(neha::computer::PROCESS_VERSION - 1).unwrap()
        );

        let old_cwd_wait = StubLinks::new(
            true,
            Some(neha::computer::PROCESS_CWD_WAIT_VERSION - 1),
            false,
        );
        assert_eq!(
            check_target_capabilities(
                &state,
                &clean_quota,
                &old_cwd_wait,
                &owner_run,
                &bot,
                &computer,
                &call(
                    neha_loop::tools::PROCESS_START,
                    json!({"command": "pwd", "cwd": "/tmp"})
                ),
            )
            .unwrap_err(),
            neha::computer::process_cwd_version_refusal(
                neha::computer::PROCESS_CWD_WAIT_VERSION - 1
            )
            .unwrap()
        );
        assert_eq!(
            check_target_capabilities(
                &state,
                &clean_quota,
                &old_cwd_wait,
                &owner_run,
                &bot,
                &computer,
                &call(
                    neha_loop::tools::PROCESS_READ,
                    json!({"session": "s1", "wait_for_exit": true})
                ),
            )
            .unwrap_err(),
            neha::computer::process_wait_for_exit_version_refusal(
                neha::computer::PROCESS_CWD_WAIT_VERSION - 1
            )
            .unwrap()
        );

        let old_bg = StubLinks::new(
            true,
            Some(neha::computer::PROCESS_BACKGROUND_VERSION - 1),
            false,
        );
        assert_eq!(
            check_target_capabilities(
                &state,
                &clean_quota,
                &old_bg,
                &owner_run,
                &bot,
                &computer,
                &call(
                    neha_loop::tools::PROCESS_START,
                    json!({"command": "sleep 1", "background": true})
                ),
            )
            .unwrap_err(),
            neha::computer::process_background_version_refusal(
                neha::computer::PROCESS_BACKGROUND_VERSION - 1
            )
            .unwrap()
        );

        let old_browser =
            StubLinks::new(true, Some(neha::computer::BROWSER_CDP_VERSION - 1), false);
        assert_eq!(
            check_target_capabilities(
                &state,
                &clean_quota,
                &old_browser,
                &owner_run,
                &bot,
                &computer,
                &call(neha_loop::tools::BROWSER_ACT, json!({"actions": []})),
            )
            .unwrap_err(),
            neha::computer::browser_cdp_version_refusal(neha::computer::BROWSER_CDP_VERSION - 1)
                .unwrap()
        );
    }

    #[test]
    fn late_phase_enforces_offers_apps_v22_v16_and_vault_key_precedence() {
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

        // 1. offers_apps refusal beats v22, v16, and missing Vault entry.
        let no_apps_old = StubLinks::new(true, Some(15), false);
        assert_eq!(
            check_app_and_secret_screen(
                &state,
                &no_apps_old,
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

        // 2. v22 app_observe_version_refusal beats v16 secret_screen_version_refusal
        //    and missing Vault entry for APP_ACT.
        let v15_apps = StubLinks::new(true, Some(15), true);
        assert_eq!(
            check_app_and_secret_screen(
                &state,
                &v15_apps,
                owner,
                bot,
                run,
                &computer,
                &app_act_secret,
                None,
            )
            .unwrap_err(),
            neha::computer::app_observe_version_refusal(15).unwrap()
        );

        // 3. For APP_TYPE_SECRET (not v22-gated), v16 secret_screen_version_refusal
        //    beats missing Vault entry lookup.
        let app_type_secret = call(
            neha_loop::tools::APP_TYPE_SECRET,
            json!({ "entry": "github_login", "field": "password" }),
        );
        assert_eq!(
            check_app_and_secret_screen(
                &state,
                &v15_apps,
                owner,
                bot,
                run,
                &computer,
                &app_type_secret,
                None,
            )
            .unwrap_err(),
            neha::computer::secret_screen_version_refusal(15).unwrap()
        );

        // 4. With v22+ and offers_apps, missing Vault entry refuses cleanly.
        let v22_apps = StubLinks::new(true, Some(neha::computer::APP_OBSERVE_VERSION), true);
        assert_eq!(
            check_app_and_secret_screen(
                &state,
                &v22_apps,
                owner,
                bot,
                run,
                &computer,
                &app_act_secret,
                None,
            )
            .unwrap_err(),
            "no Vault entry named \"github_login\" is available to you"
        );

        // 5. With a structured Login entry, an invalid field key refuses, while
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
                &v22_apps,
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
                &v22_apps,
                owner,
                bot,
                run,
                &computer,
                &app_act_secret,
                Some(&[]),
            )
            .unwrap(),
            AppSecretPreflight {
                forced_secret_fill: true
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
                &v22_apps,
                owner,
                bot,
                run,
                &computer,
                &app_act_secret,
                Some(&[granted_request]),
            )
            .unwrap(),
            AppSecretPreflight {
                forced_secret_fill: false
            }
        );
    }
}
