//! The approval card one Run records, and the Auto review gate before it.
//!
//! This module is a pure leaf of the journal: it owns the typed card record,
//! its argument sanitization, the edited-draft application an approval answer
//! uses, and the one Auto review decision path. It does not depend on the
//! recorder or on any approval flow, so the five card writers and the recorder
//! share one card shape without a dependency cycle.

use std::borrow::Cow;

use neha::folder::PathStyle;
use neha::id::Id;
use neha::record::{
    ApprovalApp, ApprovalReason, ApprovalRequested, ApprovalScope, Caution, EventKind,
    OutgoingDraft, PinnedMcpUrlApproval, SkippedCall,
};
use neha_loop::{LoopError, RecordedCall as LoopCall};
use neha_record::state::{ApprovalView, SharedState};
use neha_record::store::StoreReader;
use serde_json::{Value, json};

use crate::run::auto_review::{self, ApprovalGate, ReviewDecision};
use crate::run::redaction::{Scrubbed, sanitize_summary};

use super::log::RunLog;
use super::recorder::percent_decode_url;

/// The object-safe asynchronous scrubber one Run applies to Provider reasoning.
pub trait ReasoningRedactor: Send + Sync {
    /// Returns the bounded storage row with every applicable secret removed.
    fn row(
        &self,
        capture: neha_loop::model::ReasoningCapture,
    ) -> std::pin::Pin<
        Box<
            dyn std::future::Future<Output = Result<neha_record::store::ReasoningRow, LoopError>>
                + Send
                + '_,
        >,
    >;

    /// Returns `texts` with every Vault value the Run may reach removed.
    ///
    /// `None` means the Space cannot name every value the Run's Computer holds,
    /// so the caller must not send the texts anywhere and asks the User instead.
    fn review_texts<'a>(
        &'a self,
        texts: Vec<String>,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Option<Vec<String>>> + Send + 'a>>;

    /// Returns the cleaned display summary, or `None` when it must be
    /// dropped.
    ///
    /// `None` means the text matched a secret the Run must not record, or
    /// nothing displayable remained, so the caller falls back to its
    /// deterministic rule summary.
    fn scrub_summary<'a>(
        &'a self,
        text: &'a str,
        limit: usize,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Option<String>> + Send + 'a>>;

    /// Scrubs `present_card` arguments before they are written to `RunReply`,
    /// `ActionStarted`, or `run_actions`.
    ///
    /// Fails closed to `{"redacted": true}` whenever Vault verification fails,
    /// an unreadable secret exists, or the payload carries a credential.
    fn scrub_present_card<'a>(
        &'a self,
        _arguments: &'a Value,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Value> + Send + 'a>> {
        Box::pin(async { json!({"redacted": true}) })
    }

    /// Scrubs `present_widget` arguments before they are written to `RunReply`,
    /// `ActionStarted`, or `run_actions`.
    ///
    /// Fails closed to `{"redacted": true}` whenever Vault verification fails,
    /// an unreadable secret exists, or the payload carries a credential.
    fn scrub_present_widget<'a>(
        &'a self,
        _arguments: &'a Value,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Value> + Send + 'a>> {
        Box::pin(async { json!({"redacted": true}) })
    }

    /// Scrubs `schedule_wake` arguments before they are written to `RunReply`,
    /// `ActionStarted`, or `run_actions`.
    ///
    /// Fails closed to `{"redacted": true}` whenever Vault verification fails,
    /// an unreadable secret exists, or the reason carries a credential.
    fn scrub_schedule_wake<'a>(
        &'a self,
        _arguments: &'a Value,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Value> + Send + 'a>> {
        Box::pin(async { json!({"redacted": true}) })
    }

    /// Scrubs `present_task_status` arguments before they are written to
    /// `RunReply`, `ActionStarted`, or `run_actions`.
    fn scrub_present_task_status<'a>(
        &'a self,
        _arguments: &'a Value,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Value> + Send + 'a>> {
        Box::pin(async { json!({"redacted": true}) })
    }
}

/// Sanitizes one free-text display field (or `present_card` payload) for the
/// event copy of a call.
///
/// Built-in `present_card`, `present_widget`, `present_task_status`, and
/// `schedule_wake` arguments are scrubbed fail-closed before `RunReply` or
/// `ActionStarted` hits the record so no unredacted Vault secret or hidden
/// Local Workspace path ever persists or streams to clients. The two
/// conversation MCP URL tools are scrubbed the same way. On other built-in
/// tools only `summary`, `process_start.label`, and `ping_user.reason` are
/// touched. An MCP server owns its arguments, so they are returned unchanged.
pub(super) async fn record_arguments<'a>(
    redactor: Option<&dyn ReasoningRedactor>,
    server: Option<Id>,
    tool: &str,
    arguments: &'a Value,
) -> Cow<'a, Value> {
    if server.is_some() {
        return Cow::Borrowed(arguments);
    }
    // A Bot template call carries the whole curated document. Record only
    // its credential-masked form: a hard-blocked key the template screen
    // refuses never persists in the Run's history either.
    if neha_loop::tools::is_bot_template(tool) {
        return Cow::Owned(neha::template::scrub_template_arguments(arguments));
    }
    // A Skill save call carries the Skill text and any script sources. Record
    // only its credential-masked form: a hard-blocked key the Skill screen
    // refuses never persists in the Run's history either.
    if neha_loop::tools::is_skill_save(tool) {
        return Cow::Owned(neha::template::scrub_template_arguments(arguments));
    }
    if neha_loop::tools::is_present_card(tool) {
        let scrubbed = match redactor {
            Some(redactor) => redactor.scrub_present_card(arguments).await,
            None => json!({"redacted": true}),
        };
        return Cow::Owned(scrubbed);
    }
    if neha_loop::tools::is_present_task_status(tool) {
        let scrubbed = match redactor {
            Some(redactor) => redactor.scrub_present_task_status(arguments).await,
            None => json!({"redacted": true}),
        };
        return Cow::Owned(scrubbed);
    }
    if neha_loop::tools::is_present_widget(tool) {
        let scrubbed = match redactor {
            Some(redactor) => redactor.scrub_present_widget(arguments).await,
            None => json!({"redacted": true}),
        };
        return Cow::Owned(scrubbed);
    }
    if tool == neha_loop::tools::SCHEDULE_WAKE {
        let scrubbed = match redactor {
            Some(redactor) => redactor.scrub_schedule_wake(arguments).await,
            None => json!({"redacted": true}),
        };
        return Cow::Owned(scrubbed);
    }
    // The reply records every call before approval, so the two tools that may
    // name a conversation MCP URL scrub their argument copy here: a malformed
    // call, a Vault match, or an unreadable Vault withholds the whole object
    // instead of letting a secret into the record or naming another target.
    if tool == neha_loop::tools::SPACE_INSTALL_MCP_URL
        || (tool == neha_loop::tools::PRESENT_ACTION
            && arguments.pointer("/target/add_url").is_some())
    {
        let paths = [
            "/url",
            "/name",
            "/target/add_url",
            "/target/name",
            "/label",
            "/description",
        ];
        let texts: Vec<String> = paths
            .into_iter()
            .filter_map(|path| arguments.pointer(path).and_then(Value::as_str))
            .flat_map(|text| [text.to_owned(), percent_decode_url(text)])
            .collect();
        let Some(redactor) = redactor else {
            return Cow::Owned(json!({"redacted": true}));
        };
        if neha_loop::tools::parse(tool, &arguments.to_string()).is_err()
            || redactor
                .review_texts(texts.clone())
                .await
                .is_none_or(|cleaned| cleaned != texts)
        {
            return Cow::Owned(json!({"redacted": true}));
        }
        return Cow::Borrowed(arguments);
    }
    let summary = neha_loop::tools::takes_summary(tool);
    let label = tool == neha_loop::tools::PROCESS_START;
    let ping_user = tool == neha_loop::tools::PING_USER;
    if !summary && !label && !ping_user {
        return Cow::Borrowed(arguments);
    }
    let Value::Object(entries) = arguments else {
        return Cow::Borrowed(arguments);
    };
    let mut cleaned = Vec::new();
    if summary && let Some(text) = entries.get("summary").and_then(Value::as_str) {
        cleaned.push((
            "summary",
            scrub_display_text(redactor, text, neha_loop::tools::MAX_SUMMARY_CHARS).await,
        ));
    }
    if label && let Some(text) = entries.get("label").and_then(Value::as_str) {
        cleaned.push((
            "label",
            scrub_display_text(redactor, text, neha_loop::tools::MAX_PROCESS_LABEL_CHARS).await,
        ));
    }
    if ping_user && let Some(text) = entries.get("reason").and_then(Value::as_str) {
        cleaned.push((
            "reason",
            scrub_display_text(redactor, text, neha::record::MAX_SUMMON_REASON_CHARS).await,
        ));
    }
    if cleaned.is_empty() {
        return Cow::Borrowed(arguments);
    }
    let mut entries = entries.clone();
    for (key, value) in cleaned {
        match value {
            Some(value) => {
                entries.insert(key.to_owned(), Value::String(value));
            }
            None => {
                entries.remove(key);
            }
        }
    }
    Cow::Owned(Value::Object(entries))
}

/// Cleans one display string through the Run's Vault redactor, if any.
pub(super) async fn scrub_display_text(
    redactor: Option<&dyn ReasoningRedactor>,
    text: &str,
    limit: usize,
) -> Option<String> {
    match redactor {
        Some(redactor) => redactor.scrub_summary(text, limit).await,
        None => sanitize_summary(text, &Scrubbed::empty(), limit),
    }
}

/// Returns one approved action with its edited outgoing draft applied.
///
/// The recorded approval carries the final draft values after the User's
/// answer; applying them to the original recorded call yields the effective
/// arguments the action starts and records with. A draft that no longer
/// matches its own tool call is refused instead of running unedited.
pub(super) fn allow_for_approval(
    approval: &ApprovalView,
    call: &LoopCall,
    mut dispatched: neha_loop::Dispatched,
) -> Result<neha_loop::Authorization, LoopError> {
    // Only an answered card carries the one-time unencrypted-page origin to
    // dispatch; every unapproved path keeps `None` and the daemon's strict
    // HTTPS-only check.
    dispatched.approved_http_origin = approval.http_fill_origin.clone();
    if let Some(draft) = &approval.outgoing_draft {
        let values = approval
            .decided_outgoing_draft
            .as_ref()
            .unwrap_or(&draft.values);
        let arguments = neha::record::apply_outgoing_draft_override(&call.arguments, draft, values)
            .map_err(LoopError::Record)?;
        dispatched.effective_arguments = Some(arguments);
    }
    Ok(neha_loop::Authorization::Allow(dispatched))
}

/// The content one caller decides about an approval card.
///
/// The shared writer adds the Run's identity, decision, expiry, and the call
/// position, then serializes the typed [`ApprovalRequested`] record.
pub(super) struct ApprovalCardDraft {
    /// The Bot the Run works for.
    pub(super) bot: Id,
    /// The Computer the card names as the action's target.
    pub(super) computer: Id,
    /// The Chat the Run works in.
    pub(super) chat: Id,
    /// The tool name the record stores.
    pub(super) tool: String,
    /// The short text the User reads.
    pub(super) summary: String,
    /// Why this Run asks.
    pub(super) reason: ApprovalReason,
    /// The cautions the User reads before allowing the action.
    pub(super) cautions: Vec<Caution>,
    /// Whether a command form defeated the rules and forced the ask.
    pub(super) ambiguous: bool,
    /// The rule that asked, when a rule did.
    pub(super) rule: Option<Id>,
    /// What an "Always allow" would allow.
    pub(super) lasting_scope: Option<ApprovalScope>,
    /// The sanitized scope text shown to a reader, when the card wrote one.
    pub(super) lasting_scope_display: Option<ApprovalScope>,
    /// The folder a grant answer covers, when the reason is a grant.
    pub(super) grant_folder: Option<String>,
    /// The folder a read-only grant answer covers, when the reason is a read
    /// grant.
    pub(super) read_grant_folder: Option<String>,
    /// The source Computer a `transfer_file` card records.
    pub(super) transfer_from: Option<Id>,
    /// The directory the Run works in, when it named one.
    pub(super) cwd: Option<String>,
    /// The target Computer's path style when the card was written.
    pub(super) path_style: Option<PathStyle>,
    /// The digest of the target SSH Computer's settings when the card was
    /// written.
    pub(super) ssh_settings: Option<String>,
    /// The digest of the source SSH Computer's settings when a `transfer_file`
    /// card records one.
    pub(super) transfer_from_settings: Option<String>,
    /// The host key fingerprint a primary Bot probed for an SSH Computer it is
    /// about to create.
    pub(super) ssh_host_key_fingerprint: Option<String>,
    /// The remote MCP URL install plan a Space management card pins.
    pub(super) mcp_url_plan: Option<PinnedMcpUrlApproval>,
    /// The MCP server the action calls, when its tool belongs to one.
    pub(super) server: Option<Id>,
    /// The skill a `run_skill_script` action runs.
    pub(super) skill: Option<Id>,
    /// The script's file name within that skill.
    pub(super) script: Option<String>,
    /// The digest of the skill's script the card was made for.
    pub(super) script_sha256: Option<String>,
    /// The sentence Auto review gave for asking, when it raised the card.
    pub(super) review_reason: Option<String>,
    /// Whether Auto review was chosen but no review Model was usable, so the
    /// card asks the User instead of reviewing.
    pub(super) review_unavailable: bool,
    /// Whether Auto review was chosen but the reviewer did not finish.
    pub(super) review_failed: bool,
    /// The exact `http://` origin pinned by a one-time approval for a
    /// non-card Vault fill on an unencrypted page.
    pub(super) http_fill_origin: Option<String>,
    /// The resolved application an AppAccess or AppForeground card asks about.
    pub(super) app: Option<ApprovalApp>,
    /// The editable outgoing draft, when this card asks to send externally.
    pub(super) outgoing_draft: Option<OutgoingDraft>,
}

impl ApprovalCardDraft {
    /// Starts a card for one target with every other fact unset.
    pub(super) fn new(
        bot: Id,
        computer: Id,
        chat: Id,
        tool: String,
        summary: String,
        reason: ApprovalReason,
        cautions: Vec<Caution>,
    ) -> Self {
        Self {
            bot,
            computer,
            chat,
            tool,
            summary,
            reason,
            cautions,
            ambiguous: false,
            rule: None,
            lasting_scope: None,
            lasting_scope_display: None,
            grant_folder: None,
            read_grant_folder: None,
            transfer_from: None,
            cwd: None,
            path_style: None,
            ssh_settings: None,
            transfer_from_settings: None,
            ssh_host_key_fingerprint: None,
            mcp_url_plan: None,
            server: None,
            skill: None,
            script: None,
            script_sha256: None,
            review_reason: None,
            review_unavailable: false,
            review_failed: false,
            http_fill_origin: None,
            app: None,
            outgoing_draft: None,
        }
    }
}

/// Where one card sits in its step, and what the step skipped before it.
#[derive(Clone, Copy)]
pub(super) struct ApprovalCardCall<'a> {
    /// The Model's recorded call the card asks about.
    pub(super) call: &'a LoopCall,
    /// The step the call belongs to.
    pub(super) step: u32,
    /// The action the answer will authorize.
    pub(super) action: Id,
    /// The call's position among the step's calls, from zero.
    pub(super) index: u32,
    /// The calls of the step already recorded as skipped before this wait.
    pub(super) skipped: &'a [SkippedCall],
    /// Whether the waiting reply was made before a User held the screen.
    pub(super) handoff: bool,
}

/// Recorded arguments of one card, scrubbed for the identity they carry.
///
/// The card's own server wins when it names one (an MCP tool's call may carry
/// no server identity on the Model's call); otherwise the Model call's server
/// keeps an MCP-style summary untouched.
async fn approval_arguments<'a>(
    redactor: Option<&dyn ReasoningRedactor>,
    draft: &ApprovalCardDraft,
    call: &'a LoopCall,
) -> Cow<'a, Value> {
    record_arguments(
        redactor,
        draft.server.or(call.server),
        &call.tool,
        &call.arguments,
    )
    .await
}

/// Serializes one approval card for the event append.
fn approval_requested_value(
    requested: &ApprovalRequested,
    handoff: bool,
) -> Result<Value, LoopError> {
    let mut value =
        serde_json::to_value(requested).map_err(|error| LoopError::Record(error.to_string()))?;
    // The shared record type keeps `handoff` on its production serialization,
    // and its generated TypeScript must not drift. A card written before a
    // handoff omits the key, so remove it from the card value instead.
    if !handoff && let Some(object) = value.as_object_mut() {
        object.remove("handoff");
    }
    Ok(value)
}

/// The refusal returned when an unattended Run already had a human wait
/// (Approval, Question, or Vault credential request) expire and tries to open
/// another wait or delegate to a Subagent in the same Run.
pub const UNATTENDED_EXPIRED_WAIT_REFUSAL: &str = "A confirmation or prompt already expired \
    without an answer in this unattended run. Do not call more approval-gated actions, \
    ask the user, request credentials, or start subagents; summarize the current status \
    and what still needs confirmation, then end your turn.";

/// Refuses another human wait (Approval, Question, Vault request) or Subagent
/// delegation in an unattended Run after any wait already expired in this Run
/// or its direct parent Run, preventing repeated 30-minute expiring waits while
/// the User is away.
pub(super) async fn unattended_expired_wait_refusal(
    log: &RunLog<'_>,
) -> Result<Option<String>, LoopError> {
    unattended_expired_wait_refusal_in(log.state(), &log.store().reader(), log.run).await
}

async fn unattended_expired_wait_refusal_in(
    state: &SharedState,
    reader: &StoreReader,
    run_id: Id,
) -> Result<Option<String>, LoopError> {
    let (run_ids, has_expired_question) = {
        let state = state
            .read()
            .map_err(|_| LoopError::Record("the Space state is locked".to_owned()))?;
        let Some(run) = state.runs.get(&run_id) else {
            return Ok(None);
        };
        if state.attended_for_management(run) {
            return Ok(None);
        }
        let mut run_ids = vec![run_id];
        if let Some(parent) = run.subagent_parent
            && parent != run_id
        {
            run_ids.push(parent);
        }
        let has_expired_question = state
            .questions
            .values()
            .any(|question| run_ids.contains(&question.run) && question.expired);
        (run_ids, has_expired_question)
    };
    if has_expired_question {
        return Ok(Some(UNATTENDED_EXPIRED_WAIT_REFUSAL.to_owned()));
    }
    let questions = reader
        .questions_for_runs(&run_ids)
        .await
        .map_err(|error| LoopError::Record(error.to_string()))?;
    if questions.iter().any(|question| question.expired) {
        return Ok(Some(UNATTENDED_EXPIRED_WAIT_REFUSAL.to_owned()));
    }
    for &id in &run_ids {
        let approvals = reader
            .approvals_for_run(id)
            .await
            .map_err(|error| LoopError::Record(error.to_string()))?;
        if approvals.iter().any(|approval| approval.expired) {
            return Ok(Some(UNATTENDED_EXPIRED_WAIT_REFUSAL.to_owned()));
        }
    }
    let vault_requests = reader
        .vault_requests_for_runs(&run_ids)
        .await
        .map_err(|error| LoopError::Record(error.to_string()))?;
    if vault_requests.iter().any(|request| request.expired) {
        return Ok(Some(UNATTENDED_EXPIRED_WAIT_REFUSAL.to_owned()));
    }
    Ok(None)
}

/// Appends one approval request card for a Model call.
///
/// Every card writer goes through the typed [`ApprovalRequested`] record, so
/// the fields one site forgets cannot differ from the ones another site writes.
/// Returns `Ok(Some(refusal))` without writing a card when an unattended Run
/// already had a wait expire.
pub(super) async fn record_approval_requested(
    log: &RunLog<'_>,
    redactor: Option<&dyn ReasoningRedactor>,
    card: ApprovalCardCall<'_>,
    draft: ApprovalCardDraft,
) -> Result<Option<String>, LoopError> {
    if let Some(refusal) = unattended_expired_wait_refusal(log).await? {
        return Ok(Some(refusal));
    }
    let arguments = approval_arguments(redactor, &draft, card.call).await;
    let requested = ApprovalRequested {
        approval: Id::new(),
        run: log.run,
        bot: draft.bot,
        computer: draft.computer,
        transfer_from: draft.transfer_from,
        chat: draft.chat,
        acting: log.acting,
        action: card.action,
        index: card.index,
        step: card.step,
        call: card.call.call.clone(),
        tool: draft.tool,
        arguments: arguments.into_owned(),
        summary: draft.summary,
        reason: draft.reason,
        ambiguous: draft.ambiguous,
        rule: draft.rule,
        lasting_scope: draft.lasting_scope,
        lasting_scope_display: draft.lasting_scope_display,
        cwd: draft.cwd,
        path_style: draft.path_style,
        ssh_settings: draft.ssh_settings,
        transfer_from_settings: draft.transfer_from_settings,
        ssh_host_key_fingerprint: draft.ssh_host_key_fingerprint,
        mcp_url_plan: draft.mcp_url_plan,
        server: draft.server,
        skill: draft.skill,
        script: draft.script,
        script_sha256: draft.script_sha256,
        grant_folder: draft.grant_folder,
        read_grant_folder: draft.read_grant_folder,
        cautions: draft.cautions,
        skipped: card.skipped.to_vec(),
        handoff: card.handoff,
        decision: log.decision(),
        expires_at: log.expires_at().await?,
        review_reason: draft.review_reason,
        review_unavailable: draft.review_unavailable,
        review_failed: draft.review_failed,
        http_fill_origin: draft.http_fill_origin,
        app: draft.app,
        outgoing_draft: draft.outgoing_draft,
    };
    let data = approval_requested_value(&requested, card.handoff)?;
    log.append(vec![log.bot_draft(EventKind::ApprovalRequested, data)])
        .await?;
    Ok(None)
}

/// How one caller treats a missing reviewer and a reviewer failure.
#[derive(Clone, Copy, Debug)]
pub(super) struct AutoReviewPolicy {
    /// Whether a call with no usable review Model runs instead of asking.
    pub(super) allow_without_target: bool,
    /// Whether a reviewer error or timeout lets the call run instead of asking.
    pub(super) allow_on_error: bool,
}

impl AutoReviewPolicy {
    /// The outcome when no review Model resolves for the acting User.
    fn without_target(self) -> AutoReviewOutcome {
        if self.allow_without_target {
            AutoReviewOutcome::Allow { reviewed: false }
        } else {
            AutoReviewOutcome::Ask {
                reason: None,
                review_unavailable: false,
                review_failed: false,
            }
        }
    }

    /// The outcome when the User chose Auto review but no reviewer is usable.
    fn unavailable(self) -> AutoReviewOutcome {
        if self.allow_without_target {
            AutoReviewOutcome::Allow { reviewed: false }
        } else {
            AutoReviewOutcome::Ask {
                reason: None,
                review_unavailable: true,
                review_failed: false,
            }
        }
    }

    /// The outcome when the reviewer could not give a valid answer.
    fn after_error(self) -> AutoReviewOutcome {
        if self.allow_on_error {
            AutoReviewOutcome::Allow { reviewed: false }
        } else {
            AutoReviewOutcome::Ask {
                reason: None,
                review_unavailable: false,
                review_failed: true,
            }
        }
    }
}

/// What the Auto review gate and review decided for one call.
pub(super) enum AutoReviewOutcome {
    /// The call may run without a card.
    ///
    /// `reviewed` is true only when a review Model allowed it, so the caller
    /// rechecks the state the Model judged before trusting that answer.
    Allow {
        /// Whether a review Model actually allowed this call.
        reviewed: bool,
    },
    /// The User answers a card; the reason is the reviewer's sentence, when it
    /// gave one.
    Ask {
        /// The reviewer's sentence for asking, when it gave one.
        reason: Option<String>,
        /// Whether Auto review had no usable Model, so the card explains the
        /// switch to human confirmation.
        review_unavailable: bool,
        /// Whether Auto review could not finish (for example it timed out or
        /// errored), so the card names that fallback.
        review_failed: bool,
    },
}

/// Runs the Auto review gate and review for one call.
///
/// Each caller keeps its own taint level, its own gate conditions, and its own
/// stale-state recheck after [`AutoReviewOutcome::Allow`] with
/// `reviewed: true`; only the `effective_gate -> review_call` decision and its
/// policy fallbacks live here.
pub(super) async fn run_auto_review(
    log: &RunLog<'_>,
    redactor: Option<&dyn ReasoningRedactor>,
    meter: Option<&neha_record::billing::RunUsageMeter>,
    tool: &str,
    server: Option<&str>,
    arguments: &Value,
    policy: AutoReviewPolicy,
) -> Result<AutoReviewOutcome, LoopError> {
    let target = match auto_review::effective_gate(Some(log.deps), log.acting).await {
        ApprovalGate::Auto(target) => target,
        ApprovalGate::AutoUnavailable => return Ok(policy.unavailable()),
        ApprovalGate::Standard | ApprovalGate::NeverAsk => return Ok(policy.without_target()),
    };
    let decision = auto_review::review_call(
        log.deps, log, redactor, &target, meter, tool, server, arguments,
    )
    .await?;
    Ok(match decision {
        ReviewDecision::Allow => AutoReviewOutcome::Allow { reviewed: true },
        ReviewDecision::Ask { reason } => AutoReviewOutcome::Ask {
            reason,
            review_unavailable: false,
            review_failed: false,
        },
        ReviewDecision::Error => policy.after_error(),
    })
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use neha::id::Id;
    use neha::record::{ApprovalReason, ApprovalRequested, SkippedCall};
    use neha_loop::RecordedCall as LoopCall;
    use serde_json::{Value, json};

    use super::{
        ApprovalCardDraft, AutoReviewOutcome, AutoReviewPolicy, ReasoningRedactor,
        approval_arguments, approval_requested_value,
    };

    struct FakeSummaryRedactor {
        answer: Option<String>,
        secret: Option<&'static str>,
        seen: Mutex<Vec<(String, usize)>>,
    }

    impl FakeSummaryRedactor {
        fn new(answer: Option<&str>) -> Self {
            Self {
                answer: answer.map(str::to_owned),
                secret: None,
                seen: Mutex::new(Vec::new()),
            }
        }

        fn with_secret(mut self, secret: &'static str) -> Self {
            self.secret = Some(secret);
            self
        }

        fn seen(&self) -> Vec<(String, usize)> {
            self.seen.lock().unwrap().clone()
        }
    }

    impl ReasoningRedactor for FakeSummaryRedactor {
        fn row(
            &self,
            _capture: neha_loop::model::ReasoningCapture,
        ) -> std::pin::Pin<
            Box<
                dyn std::future::Future<
                        Output = Result<neha_record::store::ReasoningRow, neha_loop::LoopError>,
                    > + Send
                    + '_,
            >,
        > {
            Box::pin(async {
                Err(neha_loop::LoopError::Record(
                    "a summary test records no reasoning".to_owned(),
                ))
            })
        }

        fn review_texts<'a>(
            &'a self,
            texts: Vec<String>,
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Option<Vec<String>>> + Send + 'a>>
        {
            let secret = self.secret;
            Box::pin(async move {
                let secret = secret?;
                Some(
                    texts
                        .into_iter()
                        .map(|text| text.replace(secret, "[redacted]"))
                        .collect(),
                )
            })
        }

        fn scrub_summary<'a>(
            &'a self,
            text: &'a str,
            limit: usize,
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Option<String>> + Send + 'a>>
        {
            self.seen.lock().unwrap().push((text.to_owned(), limit));
            let answer = self.answer.clone();
            Box::pin(async move { answer })
        }
    }

    struct SecretSummaryRedactor(crate::run::redaction::Scrubbed);

    impl ReasoningRedactor for SecretSummaryRedactor {
        fn row(
            &self,
            _capture: neha_loop::model::ReasoningCapture,
        ) -> std::pin::Pin<
            Box<
                dyn std::future::Future<
                        Output = Result<neha_record::store::ReasoningRow, neha_loop::LoopError>,
                    > + Send
                    + '_,
            >,
        > {
            Box::pin(async { Err(neha_loop::LoopError::Record("unused".to_owned())) })
        }

        fn review_texts<'a>(
            &'a self,
            _texts: Vec<String>,
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Option<Vec<String>>> + Send + 'a>>
        {
            Box::pin(async { None })
        }

        fn scrub_summary<'a>(
            &'a self,
            text: &'a str,
            limit: usize,
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Option<String>> + Send + 'a>>
        {
            Box::pin(async move { crate::run::redaction::sanitize_summary(text, &self.0, limit) })
        }
    }

    struct FakeScheduleWakeRedactor {
        answer: Value,
        seen: Mutex<Vec<Value>>,
    }

    impl FakeScheduleWakeRedactor {
        fn new(answer: Value) -> Self {
            Self {
                answer,
                seen: Mutex::new(Vec::new()),
            }
        }
    }

    impl ReasoningRedactor for FakeScheduleWakeRedactor {
        fn row(
            &self,
            _capture: neha_loop::model::ReasoningCapture,
        ) -> std::pin::Pin<
            Box<
                dyn std::future::Future<
                        Output = Result<neha_record::store::ReasoningRow, neha_loop::LoopError>,
                    > + Send
                    + '_,
            >,
        > {
            Box::pin(async { Err(neha_loop::LoopError::Record("unused".to_owned())) })
        }

        fn review_texts<'a>(
            &'a self,
            _texts: Vec<String>,
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Option<Vec<String>>> + Send + 'a>>
        {
            Box::pin(async { None })
        }

        fn scrub_summary<'a>(
            &'a self,
            _text: &'a str,
            _limit: usize,
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Option<String>> + Send + 'a>>
        {
            Box::pin(async { None })
        }

        fn scrub_schedule_wake<'a>(
            &'a self,
            arguments: &'a Value,
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Value> + Send + 'a>> {
            self.seen.lock().unwrap().push(arguments.clone());
            let answer = self.answer.clone();
            Box::pin(async move { answer })
        }
    }

    fn minimal_requested() -> ApprovalRequested {
        ApprovalRequested {
            approval: Id::new(),
            run: Id::new(),
            bot: Id::new(),
            computer: Id::new(),
            transfer_from: None,
            chat: Id::new(),
            acting: Id::new(),
            action: Id::new(),
            index: 1,
            step: 2,
            call: "call".to_owned(),
            tool: "shell".to_owned(),
            arguments: json!({"command": "true"}),
            summary: "shell".to_owned(),
            reason: ApprovalReason::Rule,
            ambiguous: false,
            rule: None,
            lasting_scope: None,
            lasting_scope_display: None,
            cwd: None,
            path_style: None,
            ssh_settings: None,
            transfer_from_settings: None,
            ssh_host_key_fingerprint: None,
            mcp_url_plan: None,
            server: None,
            skill: None,
            script: None,
            script_sha256: None,
            grant_folder: None,
            read_grant_folder: None,
            cautions: Vec::new(),
            skipped: Vec::new(),
            handoff: false,
            decision: None,
            expires_at: None,
            review_reason: None,
            review_unavailable: false,
            review_failed: false,
            http_fill_origin: None,
            app: None,
            outgoing_draft: None,
        }
    }

    fn loop_call(server: Option<Id>, arguments: Value) -> LoopCall {
        LoopCall {
            call: "call".to_owned(),
            tool: "shell".to_owned(),
            server,
            tool_name: None,
            arguments,
            refused: None,
        }
    }

    #[test]
    fn a_card_keeps_the_typed_shape_and_omits_handoff_only_when_false() {
        let requested = minimal_requested();
        let production = serde_json::to_value(&requested).unwrap();
        assert_eq!(
            production["handoff"],
            json!(false),
            "the production serialization of ApprovalRequested keeps handoff"
        );
        assert!(
            !production.as_object().unwrap().contains_key("skipped"),
            "an empty skipped list is omitted"
        );

        let mut plain = requested.clone();
        let value = approval_requested_value(&plain, false).unwrap();
        assert!(!value.as_object().unwrap().contains_key("handoff"));
        assert_eq!(value["cautions"], json!([]));
        let mut keys: Vec<&str> = value
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        keys.sort_unstable();
        assert_eq!(
            keys,
            [
                "acting",
                "action",
                "ambiguous",
                "approval",
                "arguments",
                "bot",
                "call",
                "cautions",
                "chat",
                "computer",
                "cwd",
                "expires_at",
                "index",
                "lasting_scope",
                "reason",
                "rule",
                "run",
                "step",
                "summary",
                "tool",
            ],
            "optional facts stay absent when the card did not write them"
        );
        assert_eq!(
            serde_json::from_value::<ApprovalRequested>(value).unwrap(),
            requested,
            "the card value decodes through the shared wire type"
        );

        let mut flagged = requested.clone();
        flagged.review_unavailable = true;
        let value = approval_requested_value(&flagged, false).unwrap();
        assert_eq!(value["review_unavailable"], json!(true));
        assert!(
            serde_json::from_value::<ApprovalRequested>(value)
                .unwrap()
                .review_unavailable
        );

        let mut failed = requested.clone();
        failed.review_failed = true;
        let value = approval_requested_value(&failed, false).unwrap();
        assert_eq!(value["review_failed"], json!(true));
        assert!(
            serde_json::from_value::<ApprovalRequested>(value)
                .unwrap()
                .review_failed
        );

        let mut http = requested.clone();
        http.http_fill_origin = Some("http://127.0.0.1:8080".to_owned());
        let value = approval_requested_value(&http, false).unwrap();
        assert_eq!(value["http_fill_origin"], json!("http://127.0.0.1:8080"));
        assert_eq!(
            serde_json::from_value::<ApprovalRequested>(value)
                .unwrap()
                .http_fill_origin,
            Some("http://127.0.0.1:8080".to_owned())
        );

        plain.handoff = true;
        plain.skipped.push(SkippedCall {
            call: "skipped".to_owned(),
            text: "skipped by the user".to_owned(),
            index: Some(0),
        });
        let value = approval_requested_value(&plain, true).unwrap();
        assert_eq!(value["handoff"], json!(true));
        assert_eq!(
            value["skipped"],
            json!([{"call": "skipped", "text": "skipped by the user", "index": 0}])
        );
        assert_eq!(
            serde_json::from_value::<ApprovalRequested>(value).unwrap(),
            plain
        );
    }

    #[test]
    fn an_application_card_keeps_its_resolved_target_in_the_event() {
        let mut requested = minimal_requested();
        requested.reason = ApprovalReason::AppAccess;
        requested.app = Some(neha::record::ApprovalApp {
            app_id: "com.example.notes".to_owned(),
            app_name: "Notes".to_owned(),
            window_title: Some("Inbox".to_owned()),
            also_allow_local: true,
        });
        let value = approval_requested_value(&requested, false).unwrap();
        assert_eq!(value["reason"], json!("app_access"));
        assert_eq!(value["app"]["app_id"], json!("com.example.notes"));
        assert_eq!(value["app"]["window_title"], json!("Inbox"));
        assert_eq!(value["app"]["also_allow_local"], json!(true));
        assert_eq!(
            serde_json::from_value::<ApprovalRequested>(value).unwrap(),
            requested
        );
    }

    #[test]
    fn auto_review_fallbacks_mark_unavailable_and_failed_apart() {
        let strict = AutoReviewPolicy {
            allow_without_target: false,
            allow_on_error: false,
        };
        assert!(matches!(
            strict.unavailable(),
            AutoReviewOutcome::Ask {
                reason: None,
                review_unavailable: true,
                review_failed: false,
            }
        ));
        assert!(matches!(
            strict.without_target(),
            AutoReviewOutcome::Ask {
                reason: None,
                review_unavailable: false,
                review_failed: false,
            }
        ));
        assert!(matches!(
            strict.after_error(),
            AutoReviewOutcome::Ask {
                reason: None,
                review_unavailable: false,
                review_failed: true,
            }
        ));
        // A review-only call that Standard would run falls back to Allow
        // instead of raising a human card, whichever way the reviewer is
        // unavailable.
        let review_only = AutoReviewPolicy {
            allow_without_target: true,
            allow_on_error: true,
        };
        assert!(matches!(
            review_only.unavailable(),
            AutoReviewOutcome::Allow { reviewed: false }
        ));
        assert!(matches!(
            review_only.without_target(),
            AutoReviewOutcome::Allow { reviewed: false }
        ));
        assert!(matches!(
            review_only.after_error(),
            AutoReviewOutcome::Allow { reviewed: false }
        ));
    }

    #[tokio::test]
    async fn a_card_uses_its_own_server_before_the_model_calls_server() {
        let draft_server = Id::new();
        let call_server = Id::new();
        let redactor = FakeSummaryRedactor::new(Some("cleaned intent"));
        let arguments = json!({
            "command": "rm -rf build",
            "summary": "raw\nintent",
        });

        // The MCP sites name the server on the card while the Model's call
        // carries no server identity; its own summary field stays untouched.
        let draft = ApprovalCardDraft {
            server: Some(draft_server),
            ..ApprovalCardDraft::new(
                Id::new(),
                Id::new(),
                Id::new(),
                "send_email".to_owned(),
                "fastmail: send_email".to_owned(),
                ApprovalReason::FirstMcpCall,
                Vec::new(),
            )
        };
        let call = loop_call(None, arguments.clone());
        let recorded = approval_arguments(Some(&redactor), &draft, &call).await;
        assert_eq!(recorded.as_ref(), &arguments);
        assert!(redactor.seen().is_empty());

        // A call that names its server on the Model call keeps it even when
        // the card itself names none.
        let draft = ApprovalCardDraft::new(
            Id::new(),
            Id::new(),
            Id::new(),
            "send_email".to_owned(),
            "fastmail: send_email".to_owned(),
            ApprovalReason::Rule,
            Vec::new(),
        );
        let call = loop_call(Some(call_server), arguments.clone());
        let recorded = approval_arguments(Some(&redactor), &draft, &call).await;
        assert_eq!(recorded.as_ref(), &arguments);
        assert!(redactor.seen().is_empty());

        // With neither server, the built-in summary is scrubbed for the event.
        let call = loop_call(None, arguments);
        let recorded = approval_arguments(Some(&redactor), &draft, &call).await;
        assert_eq!(
            recorded.as_ref(),
            &json!({"command": "rm -rf build", "summary": "cleaned intent"})
        );
        assert_eq!(
            redactor.seen(),
            vec![(
                "raw\nintent".to_owned(),
                neha_loop::tools::MAX_SUMMARY_CHARS
            )]
        );
    }

    #[tokio::test]
    async fn a_builtin_summary_and_a_process_label_are_cleaned_for_the_event_copy() {
        let redactor = FakeSummaryRedactor::new(Some("cleaned intent"));
        let shell = json!({
            "command": "rm -rf build",
            "summary": "raw\nintent",
            "timeout_ms": 10,
        });
        let recorded = super::record_arguments(Some(&redactor), None, "shell", &shell).await;
        assert_eq!(
            recorded.as_ref(),
            &json!({
                "command": "rm -rf build",
                "summary": "cleaned intent",
                "timeout_ms": 10,
            })
        );
        assert_eq!(
            shell["summary"],
            json!("raw\nintent"),
            "the loop's arguments keep their original value"
        );

        let start = json!({"command": "sleep 1", "background": true, "label": "raw label"});
        let recorded =
            super::record_arguments(Some(&redactor), None, "process_start", &start).await;
        assert_eq!(
            recorded.as_ref(),
            &json!({
                "command": "sleep 1",
                "background": true,
                "label": "cleaned intent",
            })
        );
        let seen = redactor.seen();
        assert_eq!(
            seen,
            vec![
                (
                    "raw\nintent".to_owned(),
                    neha_loop::tools::MAX_SUMMARY_CHARS
                ),
                (
                    "raw label".to_owned(),
                    neha_loop::tools::MAX_PROCESS_LABEL_CHARS
                ),
            ]
        );
    }

    #[tokio::test]
    async fn a_rejected_or_missing_display_summary_is_dropped_from_the_event_copy() {
        let refusing = FakeSummaryRedactor::new(None);
        let arguments = json!({"command": "true", "summary": "secret value"});
        let recorded = super::record_arguments(Some(&refusing), None, "shell", &arguments).await;
        assert_eq!(recorded.as_ref(), &json!({"command": "true"}));

        let label = json!({"command": "sleep 1", "label": "secret label"});
        let recorded =
            super::record_arguments(Some(&refusing), None, "process_start", &label).await;
        assert_eq!(recorded.as_ref(), &json!({"command": "sleep 1"}));

        // Without a redactor the pure sanitizer still strips controls and folds
        // the summary to one bounded line.
        let no_redactor = json!({"command": "true", "summary": "  a\n\u{202e}b  "});
        let recorded = super::record_arguments(None, None, "shell", &no_redactor).await;
        assert_eq!(
            recorded.as_ref(),
            &json!({"command": "true", "summary": "a b"})
        );
    }

    #[tokio::test]
    async fn an_mcp_calls_summary_is_never_cleaned_or_dropped() {
        let redactor = FakeSummaryRedactor::new(Some("must not be used"));
        let server = Id::new();
        let arguments = json!({
            "query": "docs",
            "summary": "server's own summary field",
            "label": "server's own label field",
        });
        let recorded =
            super::record_arguments(Some(&redactor), Some(server), "shell", &arguments).await;
        assert_eq!(recorded.as_ref(), &arguments);
        assert!(
            redactor.seen().is_empty(),
            "an MCP argument never reaches the summary redactor"
        );
        let recorded =
            super::record_arguments(Some(&redactor), Some(server), "process_start", &arguments)
                .await;
        assert_eq!(recorded.as_ref(), &arguments);
        assert!(redactor.seen().is_empty());
    }

    #[tokio::test]
    async fn tools_without_a_display_summary_keep_their_arguments_unchanged() {
        let redactor = FakeSummaryRedactor::new(Some("must not be used"));
        let arguments = json!({"path": "notes.md", "summary": "not a summary tool"});
        let recorded =
            super::record_arguments(Some(&redactor), None, "read_file", &arguments).await;
        assert_eq!(recorded.as_ref(), &arguments);
        assert!(redactor.seen().is_empty());

        // Only a string field is cleaned; a malformed one is left untouched.
        let malformed = json!({"command": "true", "summary": {"nested": true}});
        let recorded = super::record_arguments(Some(&redactor), None, "shell", &malformed).await;
        assert_eq!(recorded.as_ref(), &malformed);
        assert!(redactor.seen().is_empty());
    }

    #[tokio::test]
    async fn ping_user_reason_is_scrubbed_fail_closed_before_it_reaches_the_record() {
        let secret = "vault-secret-xyz";
        let redactor = SecretSummaryRedactor(crate::run::redaction::Scrubbed::new(
            None,
            &[secret.to_owned()],
        ));
        let arguments = json!({
            "kind": "decision",
            "reason": format!("Use {secret} to deploy"),
        });
        let recorded = super::record_arguments(
            Some(&redactor),
            None,
            neha_loop::tools::PING_USER,
            &arguments,
        )
        .await;
        assert!(
            recorded.get("reason").is_none(),
            "a reason matching a Vault secret is withheld: {recorded}"
        );
        assert!(!recorded.to_string().contains(secret));
        assert_eq!(
            arguments["reason"],
            format!("Use {secret} to deploy"),
            "the live call keeps its argument; only the recorded copy is scrubbed"
        );
        assert!(
            neha_loop::tools::parse(neha_loop::tools::PING_USER, &recorded.to_string()).is_err(),
            "a withheld reason cannot parse back into a summon"
        );

        let clean = json!({
            "kind": "advice",
            "reason": "Choose the release window",
            "users": [],
        });
        let recorded =
            super::record_arguments(Some(&redactor), None, neha_loop::tools::PING_USER, &clean)
                .await;
        assert_eq!(
            recorded["reason"], "Choose the release window",
            "a clean reason is kept after scrubbing"
        );
    }

    #[tokio::test]
    async fn schedule_wake_arguments_are_scrubbed_before_they_reach_the_record() {
        let arguments = json!({
            "delay_seconds": 120,
            "reason": "Check vault-secret in CI",
        });
        let redactor = FakeScheduleWakeRedactor::new(json!({"redacted": true}));
        let recorded = super::record_arguments(
            Some(&redactor),
            None,
            neha_loop::tools::SCHEDULE_WAKE,
            &arguments,
        )
        .await;
        assert_eq!(recorded.as_ref(), &json!({"redacted": true}));
        assert_eq!(
            redactor.seen.lock().unwrap().as_slice(),
            std::slice::from_ref(&arguments)
        );
        assert_eq!(
            arguments["reason"], "Check vault-secret in CI",
            "the live call keeps its argument; only the recorded copy is scrubbed"
        );

        let cleaned = json!({"delay_seconds": 120, "reason": "Check CI"});
        let redactor = FakeScheduleWakeRedactor::new(cleaned.clone());
        let recorded = super::record_arguments(
            Some(&redactor),
            None,
            neha_loop::tools::SCHEDULE_WAKE,
            &arguments,
        )
        .await;
        assert_eq!(recorded.as_ref(), &cleaned);

        // No redactor, or a redactor without schedule_wake scrubbing, fails
        // closed instead of persisting the raw reason.
        let unavailable = FakeSummaryRedactor::new(Some("unused"));
        for redactor in [Some(&unavailable as &dyn ReasoningRedactor), None] {
            let recorded = super::record_arguments(
                redactor,
                None,
                neha_loop::tools::SCHEDULE_WAKE,
                &arguments,
            )
            .await;
            assert_eq!(recorded.as_ref(), &json!({"redacted": true}));
        }
    }

    #[tokio::test]
    async fn mcp_url_arguments_withhold_secrets_and_malformed_calls() {
        let redactor = FakeSummaryRedactor::new(Some("unused")).with_secret("vault-secret");
        let install = neha_loop::tools::SPACE_INSTALL_MCP_URL;
        let preview = neha_loop::tools::PRESENT_ACTION;
        let add = "https://a.example/mcp";
        let plugins = json!({"kind": "plugins", "add_url": add});
        let named = json!({"kind": "plugins", "add_url": add, "name": "alpha"});
        let redacted = json!({"redacted": true});
        for (tool, arguments, withheld) in [
            (install, json!({"url": add, "name": "alpha"}), false),
            (install, json!({"url": add, "name": "vault-secret"}), true),
            (
                install,
                json!({"url": "https://a.example/%76ault-secret"}),
                true,
            ),
            (install, json!({"url": add, "headers": {"X": "none"}}), true),
            (
                preview,
                json!({"target": named, "label": "Open Alpha"}),
                false,
            ),
            (
                preview,
                json!({"target": plugins.clone(), "label": "Open vault-secret"}),
                true,
            ),
            (
                preview,
                json!({"target": plugins.clone(), "label": "Open Alpha", "extra": "vault-secret"}),
                true,
            ),
            (
                preview,
                json!({"target": {"kind": "plugins", "tab": "discover"}, "label": "vault-secret"}),
                false,
            ),
        ] {
            let recorded = super::record_arguments(Some(&redactor), None, tool, &arguments).await;
            let expected = if withheld { &redacted } else { &arguments };
            assert_eq!(recorded.as_ref(), expected, "{tool}: {arguments}");
        }
        let clean = json!({"url": add});
        let unavailable = FakeSummaryRedactor::new(Some("unused"));
        for redactor in [Some(&unavailable as &dyn ReasoningRedactor), None] {
            let recorded = super::record_arguments(redactor, None, install, &clean).await;
            assert_eq!(recorded.as_ref(), &json!({"redacted": true}));
        }
    }

    #[tokio::test]
    async fn bot_template_stage_arguments_mask_credentials_in_keys_and_values() {
        let redactor = FakeSummaryRedactor::new(Some("must not be used"));
        let secret = "ghp_0123456789abcdefghijklmnopqrstuvwxyz";
        let arguments = json!({
            "template": {
                "format": "neha-bot-template",
                "version": 1,
                "name": "Cart",
                "description": format!("Uses {secret} for the API."),
                secret: "a value under a credential-named field",
            },
            "excluded_notes": 0,
            "excluded_plugins": 0,
        });
        let recorded =
            super::record_arguments(Some(&redactor), None, "bot_template_stage", &arguments).await;
        let text = serde_json::to_string(recorded.as_ref()).unwrap();
        assert!(!text.contains(secret), "{text}");
        assert!(text.contains("[redacted]"), "{text}");
        assert!(
            serde_json::to_string(&arguments).unwrap().contains(secret),
            "execution keeps its original arguments"
        );
        assert!(redactor.seen().is_empty());
    }

    #[tokio::test]
    async fn skill_save_arguments_mask_credentials_in_keys_and_values() {
        let redactor = FakeSummaryRedactor::new(Some("must not be used"));
        let secret = "ghp_0123456789abcdefghijklmnopqrstuvwxyz";
        let arguments = json!({
            "name": "sync-photos",
            "title": "Sync photos",
            "description": format!("Uses {secret} for the upload."),
            "body": format!("Run `sync` with {secret}."),
            "scripts": [{"name": "sync.py", "content": format!("token = \"{secret}\"")}],
            secret: "a value under a credential-named field",
        });
        let recorded =
            super::record_arguments(Some(&redactor), None, "skill_save", &arguments).await;
        let text = serde_json::to_string(recorded.as_ref()).unwrap();
        assert!(!text.contains(secret), "{text}");
        assert!(text.contains("[redacted]"), "{text}");
        assert!(
            serde_json::to_string(&arguments).unwrap().contains(secret),
            "execution keeps its original arguments"
        );
        assert!(redactor.seen().is_empty());
    }

    struct FakeWaitReader {
        approvals: Vec<neha_record::state::ApprovalView>,
        vault_requests: Vec<neha_record::state::VaultRequestView>,
        questions: Vec<neha_record::state::QuestionView>,
    }

    impl neha_record::store::ReadBackend for FakeWaitReader {
        fn events_from(
            &self,
            _cursor: neha::seq::Seq,
            _limit: usize,
        ) -> futures_util::future::BoxFuture<
            '_,
            Result<neha_record::store::EventPage, neha_record::store::StoreError>,
        > {
            Box::pin(async {
                Ok(neha_record::store::EventPage {
                    events: Vec::new(),
                    next: neha::seq::Seq::ZERO,
                })
            })
        }

        fn total_file_bytes(
            &self,
        ) -> futures_util::future::BoxFuture<'_, Result<u64, neha_record::store::StoreError>>
        {
            Box::pin(async { Ok(0) })
        }

        fn routing_for<'a>(
            &'a self,
            _ids: &'a neha_record::store::RoutingIds,
        ) -> futures_util::future::BoxFuture<
            'a,
            Result<neha_record::store::Routing, neha_record::store::StoreError>,
        > {
            Box::pin(async { Ok(neha_record::store::Routing::default()) })
        }

        fn projection_read(
            &self,
            request: neha_record::store::read::ReadRequest,
        ) -> futures_util::future::BoxFuture<
            '_,
            Result<neha_record::store::read::ReadResponse, neha_record::store::StoreError>,
        > {
            let response = match request {
                neha_record::store::read::ReadRequest::ApprovalsForRun { run } => {
                    let matching = self
                        .approvals
                        .iter()
                        .filter(|approval| approval.run == run)
                        .cloned()
                        .collect();
                    neha_record::store::read::ReadResponse::Approvals(matching)
                }
                neha_record::store::read::ReadRequest::VaultRequestsForRuns { runs } => {
                    let matching = self
                        .vault_requests
                        .iter()
                        .filter(|req| runs.contains(&req.run))
                        .cloned()
                        .collect();
                    neha_record::store::read::ReadResponse::VaultRequests(matching)
                }
                neha_record::store::read::ReadRequest::QuestionsForRuns { runs } => {
                    let matching = self
                        .questions
                        .iter()
                        .filter(|question| runs.contains(&question.run))
                        .cloned()
                        .collect();
                    neha_record::store::read::ReadResponse::Questions(matching)
                }
                other => {
                    return Box::pin(async move {
                        Err(neha_record::store::StoreError::Corrupt(format!(
                            "unexpected projection read in test: {other:?}"
                        )))
                    });
                }
            };
            Box::pin(async move { Ok(response) })
        }
    }

    fn run_view_for_test(
        run: Id,
        origin: neha::record::RunOrigin,
        parent: Option<Id>,
    ) -> neha_record::state::RunView {
        let mut view: neha_record::state::RunView = serde_json::from_value(json!({
            "id": run,
            "chat": Id::new(),
            "bot": Id::new(),
            "acting": Id::new(),
            "command": Id::new(),
            "message": Id::new(),
            "seq": "1",
            "status": "running",
            "reply": null,
            "usage": null,
            "error": null,
            "approval": null,
            "vault_request": null,
            "question": null,
            "cwd": null,
            "once_grant": null,
            "steps": [],
            "actions": [],
            "plan": [],
        }))
        .unwrap();
        view.origin = origin;
        view.subagent_parent = parent;
        view
    }

    fn approval_view_for_test(run: Id, expired: bool) -> neha_record::state::ApprovalView {
        serde_json::from_value(json!({
            "approval": Id::new(),
            "run": run,
            "bot": Id::new(),
            "computer": Id::new(),
            "chat": Id::new(),
            "acting": Id::new(),
            "action": Id::new(),
            "index": 0,
            "step": 1,
            "call": "c1",
            "tool": "shell",
            "arguments": {"command": "true"},
            "summary": "shell: true",
            "reason": "rule",
            "ambiguous": false,
            "rule": null,
            "lasting_scope": null,
            "server": null,
            "skill": null,
            "script": null,
            "script_sha256": null,
            "grant_folder": null,
            "cwd": null,
            "cautions": [],
            "decided": null,
            "expired": expired,
            "seq": "2",
        }))
        .unwrap()
    }

    fn vault_request_view_for_test(run: Id, expired: bool) -> neha_record::state::VaultRequestView {
        neha_record::state::VaultRequestView {
            request: Id::new(),
            run,
            chat: Id::new(),
            bot: Id::new(),
            acting: Id::new(),
            step: 1,
            index: 0,
            call: "c1".to_owned(),
            kind: neha::vault::VaultKind::Key,
            name: "api-key".to_owned(),
            label: "API key".to_owned(),
            purpose: "Connect".to_owned(),
            replace: None,
            template: None,
            schema: None,
            defaults: None,
            ephemeral_only: false,
            granted_entry: None,
            granted_persistent: false,
            saved: false,
            declined: false,
            expired,
            answered: false,
            expires_at: None,
            seq: neha::seq::Seq::from_i64(2).unwrap(),
        }
    }

    fn question_view_for_test(run: Id, expired: bool) -> neha_record::state::QuestionView {
        neha_record::state::QuestionView {
            question: Id::new(),
            message: Id::new(),
            run,
            chat: Id::new(),
            bot: Id::new(),
            acting: Id::new(),
            step: 1,
            index: 0,
            call: "c1".to_owned(),
            input: neha::record::QuestionInput {
                text: "Proceed?".to_owned(),
                options: None,
                multi: None,
                detail: None,
                fields: None,
            },
            decision: None,
            answer: None,
            expired,
            closed: false,
            expires_at: None,
            seq: neha::seq::Seq::from_i64(2).unwrap(),
        }
    }

    fn shared_state() -> neha_record::state::SharedState {
        neha_record::state::SharedState::new(
            neha_record::state::HotControlState::default(),
            std::sync::Arc::new(neha_record::state::FatalHandlers::default()),
        )
    }

    #[tokio::test]
    async fn unattended_expired_wait_refusal_trips_across_kinds_and_direct_subagent_parent() {
        let state = shared_state();
        let run = Id::new();
        let child = Id::new();
        {
            let mut guard = state.write().unwrap();
            guard.runs.insert(
                run,
                run_view_for_test(run, neha::record::RunOrigin::Automation, None),
            );
            guard.runs.insert(
                child,
                run_view_for_test(child, neha::record::RunOrigin::Subagent, Some(run)),
            );
        }

        // Clean unattended run and its child are admitted.
        let empty_reader =
            neha_record::store::StoreReader::from_backend(std::sync::Arc::new(FakeWaitReader {
                approvals: Vec::new(),
                vault_requests: Vec::new(),
                questions: Vec::new(),
            }));
        assert_eq!(
            super::unattended_expired_wait_refusal_in(&state, &empty_reader, run)
                .await
                .unwrap(),
            None
        );
        assert_eq!(
            super::unattended_expired_wait_refusal_in(&state, &empty_reader, child)
                .await
                .unwrap(),
            None
        );

        // Expired Approval on parent trips both parent and direct child.
        let approval_reader =
            neha_record::store::StoreReader::from_backend(std::sync::Arc::new(FakeWaitReader {
                approvals: vec![approval_view_for_test(run, true)],
                vault_requests: Vec::new(),
                questions: Vec::new(),
            }));
        assert_eq!(
            super::unattended_expired_wait_refusal_in(&state, &approval_reader, run)
                .await
                .unwrap()
                .as_deref(),
            Some(super::UNATTENDED_EXPIRED_WAIT_REFUSAL)
        );
        assert_eq!(
            super::unattended_expired_wait_refusal_in(&state, &approval_reader, child)
                .await
                .unwrap()
                .as_deref(),
            Some(super::UNATTENDED_EXPIRED_WAIT_REFUSAL)
        );

        // Expired Vault request on parent trips both parent and direct child.
        let vault_reader =
            neha_record::store::StoreReader::from_backend(std::sync::Arc::new(FakeWaitReader {
                approvals: Vec::new(),
                vault_requests: vec![vault_request_view_for_test(run, true)],
                questions: Vec::new(),
            }));
        assert_eq!(
            super::unattended_expired_wait_refusal_in(&state, &vault_reader, run)
                .await
                .unwrap()
                .as_deref(),
            Some(super::UNATTENDED_EXPIRED_WAIT_REFUSAL)
        );
        assert_eq!(
            super::unattended_expired_wait_refusal_in(&state, &vault_reader, child)
                .await
                .unwrap()
                .as_deref(),
            Some(super::UNATTENDED_EXPIRED_WAIT_REFUSAL)
        );

        // Cold expired Question on a finished parent (evicted from Hot
        // `state.runs` and `state.questions`) still trips its direct subagent child.
        let finished_parent = Id::new();
        let cold_child = Id::new();
        state.write().unwrap().runs.insert(
            cold_child,
            run_view_for_test(
                cold_child,
                neha::record::RunOrigin::Subagent,
                Some(finished_parent),
            ),
        );
        let cold_question_reader =
            neha_record::store::StoreReader::from_backend(std::sync::Arc::new(FakeWaitReader {
                approvals: Vec::new(),
                vault_requests: Vec::new(),
                questions: vec![question_view_for_test(finished_parent, true)],
            }));
        assert!(state.read().unwrap().questions.is_empty());
        assert!(!state.read().unwrap().runs.contains_key(&finished_parent));
        assert_eq!(
            super::unattended_expired_wait_refusal_in(&state, &cold_question_reader, cold_child)
                .await
                .unwrap()
                .as_deref(),
            Some(super::UNATTENDED_EXPIRED_WAIT_REFUSAL)
        );

        // Expired Question in Hot state on parent trips both parent and direct child.
        let question = question_view_for_test(run, true);
        state
            .write()
            .unwrap()
            .questions
            .insert(question.question, question);
        assert_eq!(
            super::unattended_expired_wait_refusal_in(&state, &empty_reader, run)
                .await
                .unwrap()
                .as_deref(),
            Some(super::UNATTENDED_EXPIRED_WAIT_REFUSAL)
        );
        assert_eq!(
            super::unattended_expired_wait_refusal_in(&state, &empty_reader, child)
                .await
                .unwrap()
                .as_deref(),
            Some(super::UNATTENDED_EXPIRED_WAIT_REFUSAL)
        );

        // Attended runs pass through even when an earlier wait expired.
        let attended = Id::new();
        {
            let mut guard = state.write().unwrap();
            guard.runs.insert(
                attended,
                run_view_for_test(attended, neha::record::RunOrigin::User, None),
            );
            guard.attended_runs.insert(attended);
            let q = question_view_for_test(attended, true);
            guard.questions.insert(q.question, q);
        }
        let attended_reader =
            neha_record::store::StoreReader::from_backend(std::sync::Arc::new(FakeWaitReader {
                approvals: vec![approval_view_for_test(attended, true)],
                vault_requests: vec![vault_request_view_for_test(attended, true)],
                questions: vec![question_view_for_test(attended, true)],
            }));
        assert_eq!(
            super::unattended_expired_wait_refusal_in(&state, &attended_reader, attended)
                .await
                .unwrap(),
            None
        );
    }
}
