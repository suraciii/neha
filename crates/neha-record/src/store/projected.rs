//! The single production event writer and the owner of its live projection.
//!
//! `ProjectedStore` serializes the whole append boundary: plan validation and
//! the record transaction happen first, then the precomputed touched delta is
//! applied once to the shared State and published in sequence order. The commit task is
//! owned here so cancelling a caller cannot leave a committed batch unapplied.

use std::collections::HashMap;
use std::ops::Deref;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};

use futures_util::future::BoxFuture;
use neha::id::Id;
use neha::record::{
    ApprovalDecided, ApprovalScope, Author, Event, EventDraft, EventKind, RuleEffect,
};
use neha::seq::Seq;
use neha::time::Timestamp;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

use crate::commit::CommitPlan;
use crate::projection::{HydratedProjectionTrust, runtime_rebuild_refused};
use crate::state::{
    ApprovalView, ColdStore, FatalHandlers, RuleView, SharedState, State, WakeupState, cold_read,
};

use crate::config::WorkspaceArchivePolicy;
use crate::ownership::OwnershipGuard;
use crate::store::archive::WorkspaceArchiveRow;
use crate::store::background::BackgroundProcessRow;

use super::{
    AppendPlanner, AppendRequest, AppendResult, BotCostTotals, CommandRecord,
    ComputeUsageRecordRow, EventPage, MemberQuotaWrite, PlannedAppend, Projection,
    ProjectionMetadata, QuotaPolicyWrite, ReadBackend, ReasoningSummary, RecordBackend, Routing,
    RoutingIds, RunCostTotals, StoreError, StoreReader, StoredChannelConnection, StoredMemberQuota,
    StoredPushSubscription, StoredQuotaPolicy, StoredReasoning, StoredRunMetadata, StoredSecret,
    StoredVaultValue, TaskCreatedOrigin, UsageRecordRow, WakeupBaseProvider, WakeupContext, read,
};

/// The one seam a committed event crosses to reach live connections.
///
/// The store owns ordering and de-duplication; the server owns the internal
/// bus and the per-connection fanout. Injecting this trait keeps `store/` from
/// naming a `server` type in the reverse direction.
pub trait EventPublisher: Send + Sync {
    /// Publishes one newly committed batch in sequence order.
    fn publish(&self, events: &[Event], routing: Option<&Arc<crate::commit::CommitRoutingMeta>>);
}

type CommitObserver = Arc<dyn Fn(&[Event]) + Send + Sync>;

/// Pre-commit policy hook that enriches a batch of drafts before planning.
///
/// The Board context installs its Task lifecycle reactor here so Run writers
/// commit only Run events while derived `TaskStateChanged` events still land
/// in the same atomic transaction, projection update, and live fanout.
pub type CommitReactor = Arc<
    dyn for<'a> Fn(
            &'a dyn RecordBackend,
            &'a SharedState,
            Vec<EventDraft>,
        ) -> BoxFuture<'a, Result<Vec<EventDraft>, StoreError>>
        + Send
        + Sync,
>;

/// The exact old Computer MCP derivation shape one legacy card could write.
#[derive(Clone, Debug)]
struct LegacyRuleShape {
    tool: String,
    command_prefix: Option<String>,
}

/// A decided legacy Computer MCP card that could have written one serverless
/// Allow rule when its User answered "Always allow".
#[derive(Clone, Debug)]
struct LegacyComputerMcpCard {
    approval: Id,
    /// Cursor of the `ApprovalRequested` event; a rule derived from this
    /// card must have been written after it.
    seq: Seq,
    bot: Id,
    computer: Id,
    acting: Id,
    original_tool: String,
    shape: LegacyRuleShape,
    /// Absent when the legacy summary (`computer:<server>: <tool>`) is
    /// malformed. Such a card still proves a rule came from a legacy Computer
    /// MCP card, but its exact server cannot be recovered.
    server: Option<Id>,
}

/// The old derivation shape of one legacy Computer MCP card, when the card
/// had the `Tool` scope its "Always allow" answer required.
fn legacy_rule_shape(approval: &ApprovalView) -> Option<LegacyRuleShape> {
    if !matches!(
        approval.lasting_scope.as_ref(),
        Some(ApprovalScope::Tool { tool }) if *tool == approval.tool
    ) {
        return None;
    }
    let plain = |tool: &str| LegacyRuleShape {
        tool: tool.to_owned(),
        command_prefix: None,
    };
    match approval.tool.as_str() {
        // Old `recorded_derived_rule` required `ApprovalScope::Shell` for
        // `shell`, `Root`/`Files` for file tools, and old cards carried
        // `skill: null`/`script: null` for `run_skill_script`. A Tool-scope
        // legacy card could therefore not write a rule for these tools;
        // excluding them keeps legitimate manual shell/file/script rules
        // untouched.
        "shell" | "read_file" | "write_file" | "list_files" | "run_skill_script" => None,
        "process_start" => {
            let command = approval
                .arguments
                .get("command")
                .and_then(serde_json::Value::as_str)?;
            let word = command.split_whitespace().next()?;
            Some(LegacyRuleShape {
                tool: "shell".to_owned(),
                command_prefix: Some(word.to_owned()),
            })
        }
        tool => Some(plain(tool)),
    }
}

/// Returns the attributable legacy card one decided approval describes.
fn legacy_computer_mcp_card(approval: &ApprovalView) -> Option<LegacyComputerMcpCard> {
    if approval.decided != Some(true)
        || !crate::state::approvals::is_legacy_computer_mcp_card(approval)
    {
        return None;
    }
    let shape = legacy_rule_shape(approval)?;
    let server = crate::state::approvals::legacy_computer_mcp_server(approval)
        .map(|server_name| neha::computer::computer_mcp_server_id(approval.computer, server_name));
    Some(LegacyComputerMcpCard {
        approval: approval.approval,
        seq: approval.seq,
        bot: approval.bot,
        computer: approval.computer,
        acting: approval.acting,
        original_tool: approval.tool.clone(),
        shape,
        server,
    })
}

/// Whether a serverless Allow rule has a shape an old legacy card could have
/// written.
fn could_be_legacy_computer_mcp_rule(rule: &RuleView) -> bool {
    rule.effect == RuleEffect::Allow
        && rule.server.is_none()
        && rule.path_prefix.is_none()
        && rule.skill.is_none()
        && rule.script.is_none()
        && !rule.screen
        && rule.app_computer.is_none()
}

/// Whether one candidate rule matches the exact old derivation of one card,
/// including the same Bot, Computer, acting User, tool, prefixes, skill and
/// script.
fn rule_matches_legacy_card(rule: &RuleView, card: &LegacyComputerMcpCard) -> bool {
    rule.bot == card.bot
        && rule.user == card.acting
        && rule.computer == Some(card.computer)
        && rule.tool == card.shape.tool
        && rule.command_prefix == card.shape.command_prefix
        && rule.path_prefix.is_none()
        && rule.skill.is_none()
        && rule.script.is_none()
}

/// The exact old-card attribution key used to pre-filter rules and to match
/// pruned-history candidates without an O(rules × cards) walk.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct LegacyRuleMatchKey {
    bot: Id,
    computer: Id,
    acting: Id,
    tool: String,
    command_prefix: Option<String>,
    path_prefix: Option<String>,
    skill: Option<Id>,
    script: Option<String>,
}

impl LegacyRuleMatchKey {
    fn from_card(card: &LegacyComputerMcpCard) -> Self {
        Self {
            bot: card.bot,
            computer: card.computer,
            acting: card.acting,
            tool: card.shape.tool.clone(),
            command_prefix: card.shape.command_prefix.clone(),
            path_prefix: None,
            skill: None,
            script: None,
        }
    }

    fn from_rule(rule: &RuleView) -> Option<Self> {
        Some(Self {
            bot: rule.bot,
            computer: rule.computer?,
            acting: rule.user,
            tool: rule.tool.clone(),
            command_prefix: rule.command_prefix.clone(),
            path_prefix: rule.path_prefix.clone(),
            skill: rule.skill,
            script: rule.script.clone(),
        })
    }
}

/// What retained event history proves about one candidate rule.
enum LegacyRuleProvenance {
    /// The immediately preceding ApprovalDecided created this rule from the
    /// named legacy card.
    Exact(usize),
    /// Readable history proves the rule is not one of these legacy cards.
    NotLegacy,
    /// The preceding history was pruned; only matching a decided card's old
    /// derivation shape can identify this as a legacy candidate.
    Pruned,
    /// A history read failed for another reason; leave the rule untouched.
    Unreadable,
}

async fn legacy_rule_provenance(
    record: &Arc<dyn RecordBackend>,
    rule: &RuleView,
    legacy_by_approval: &HashMap<Id, usize>,
) -> LegacyRuleProvenance {
    let Some(previous) = rule.seq.as_i64().checked_sub(1) else {
        return LegacyRuleProvenance::NotLegacy;
    };
    if previous <= 0 {
        return LegacyRuleProvenance::NotLegacy;
    }
    let Some(cursor) = Seq::from_i64(previous - 1) else {
        return LegacyRuleProvenance::NotLegacy;
    };
    let page = match record.reader().events_from(cursor, 1).await {
        Ok(page) => page,
        Err(StoreError::CursorExpired { .. }) => return LegacyRuleProvenance::Pruned,
        Err(error) => {
            tracing::warn!(
                target: "neha::store",
                rule = %rule.rule,
                %error,
                "could not read rule provenance; leaving rule untouched"
            );
            return LegacyRuleProvenance::Unreadable;
        }
    };
    let Some(event) = page.events.into_iter().next() else {
        return LegacyRuleProvenance::NotLegacy;
    };
    if event.seq.as_i64() != previous || event.kind != EventKind::ApprovalDecided {
        return LegacyRuleProvenance::NotLegacy;
    }
    let Ok(decision) = serde_json::from_value::<ApprovalDecided>(event.data) else {
        return LegacyRuleProvenance::NotLegacy;
    };
    if decision.rule != Some(rule.rule) {
        return LegacyRuleProvenance::NotLegacy;
    }
    legacy_by_approval
        .get(&decision.approval)
        .copied()
        .map_or(LegacyRuleProvenance::NotLegacy, LegacyRuleProvenance::Exact)
}

struct LegacyRuleRepair {
    old_rule: Id,
    new_rule: Id,
    bot: Id,
    user: Id,
    computer: Id,
    tool: String,
    server: Id,
}

impl LegacyRuleRepair {
    fn new(rule: &RuleView, card: &LegacyComputerMcpCard) -> Option<Self> {
        Some(Self {
            old_rule: rule.rule,
            new_rule: Id::new(),
            bot: rule.bot,
            user: rule.user,
            computer: card.computer,
            tool: card.original_tool.clone(),
            server: card.server?,
        })
    }
}

struct LegacyRuleRemoval {
    old_rule: Id,
    bot: Id,
    user: Id,
}

impl LegacyRuleRemoval {
    fn new(rule: &RuleView) -> Self {
        Self {
            old_rule: rule.rule,
            bot: rule.bot,
            user: rule.user,
        }
    }
}

struct ProjectionCache {
    seq: Seq,
    wakeup: WakeupState,
    wakeup_dirty: bool,
    valid: bool,
}

#[cfg(any(test, feature = "test-support"))]
struct BeforeStateWrite {
    reached: tokio::sync::mpsc::UnboundedSender<()>,
    release: Arc<tokio::sync::Barrier>,
}

struct ProjectedStoreInner {
    record: Arc<dyn RecordBackend>,
    write_lock: Arc<tokio::sync::Mutex<()>>,
    state: SharedState,
    cache: Arc<Mutex<ProjectionCache>>,
    publisher: RwLock<Option<Arc<dyn EventPublisher>>>,
    commit_reactor: RwLock<Option<CommitReactor>>,
    commit_observers: Mutex<Vec<CommitObserver>>,
    fatal: Arc<FatalHandlers>,
    in_flight: Mutex<Vec<JoinHandle<()>>>,
    published_seq: Mutex<Seq>,
    closed: AtomicBool,
    #[cfg(any(test, feature = "test-support"))]
    fail_after_apply: AtomicBool,
    #[cfg(any(test, feature = "test-support"))]
    before_state_write: Mutex<Option<Arc<BeforeStateWrite>>>,
    /// Makes the next checkpoint fail before writing, for drain tests.
    #[cfg(any(test, feature = "test-support"))]
    fail_next_checkpoint: AtomicBool,
}

/// The only production append path and the sole owner of the live State.
pub struct ProjectedStore {
    inner: Arc<ProjectedStoreInner>,
}

impl ProjectedStore {
    /// Opens a record, certifies its canonical tables, and hydrates the bounded
    /// Hot directory cache (`State`) in a single pass. Untrusted caches on
    /// unpruned Spaces are rebuilt from seq0 only on backends that allow
    /// runtime rebuild (SQLite upgrades from before schema 56); backends that
    /// treat canonical tables as authoritative (PostgreSQL) fail closed.
    pub async fn open(record: Arc<dyn RecordBackend>) -> Result<Arc<Self>, StoreError> {
        let metadata = record.projection_metadata().await?;
        let opened_seq = metadata.last_seq;
        let repaired_seq = metadata.legacy_computer_mcp_rules_repaired_seq;
        let projected = match metadata.trust_and_hydrate(record.build_schema_version()) {
            HydratedProjectionTrust::Fresh => {
                Self::from_state(record, State::default(), Seq::ZERO)?
            }
            HydratedProjectionTrust::Trusted(state) => {
                let state = *state;
                let wakeup_request =
                    crate::store::read::WakeupHydrationRequest::from_hot_state(&state);
                let wakeup_data = record.reader().wakeup_hydration(wakeup_request).await?;
                let wakeup = WakeupState::from_hot_and_projections(&state, &wakeup_data)
                    .map_err(StoreError::Corrupt)?;
                Self::from_state_and_wakeup(record, state, metadata.last_seq, wakeup)?
            }
            HydratedProjectionTrust::CatchUp { state, from_seq } => {
                tracing::info!(
                    target: "neha::startup",
                    event = "projection.catch_up",
                    from_seq = from_seq.as_i64(),
                    last_seq = metadata.last_seq.as_i64(),
                    "projection cursor lags last_seq; replaying tail incrementally"
                );
                let (state, seq) = record.catch_up_projections(*state, from_seq).await?;
                let wakeup_request =
                    crate::store::read::WakeupHydrationRequest::from_hot_state(&state);
                let wakeup_data = record.reader().wakeup_hydration(wakeup_request).await?;
                let wakeup = WakeupState::from_hot_and_projections(&state, &wakeup_data)
                    .map_err(StoreError::Corrupt)?;
                Self::from_state_and_wakeup(record, state, seq, wakeup)?
            }
            HydratedProjectionTrust::Rebuild(reason) => {
                if !record.runtime_projection_rebuild_supported() {
                    tracing::error!(
                        target: "neha::startup",
                        event = "projection.rebuild_refused",
                        reason = %reason,
                        "the projection trust markers failed and this backend refuses runtime seq0 rebuild"
                    );
                    return Err(runtime_rebuild_refused(&reason));
                }
                tracing::warn!(
                    target: "neha::startup",
                    event = "projection.rebuild",
                    reason,
                    "the projection trust markers failed; rebuilding from seq0"
                );
                let (state, seq) = record.rebuild_projections().await?;
                let wakeup_request =
                    crate::store::read::WakeupHydrationRequest::from_hot_state(&state);
                let wakeup_data = record.reader().wakeup_hydration(wakeup_request).await?;
                let wakeup = WakeupState::from_hot_and_projections(&state, &wakeup_data)
                    .map_err(StoreError::Corrupt)?;
                Self::from_state_and_wakeup(record, state, seq, wakeup)?
            }
            HydratedProjectionTrust::Corrupt(reason) => {
                tracing::error!(
                    target: "neha::startup",
                    event = "projection.corrupt_pruned",
                    reason = %reason,
                    "refusing seq0 rebuild because event history has been pruned"
                );
                return Err(StoreError::Corrupt(reason));
            }
        };
        projected
            .repair_legacy_serverless_rules(opened_seq, repaired_seq)
            .await?;
        // One authoritative refresh at open while archiving is enabled and the
        // contract gate is open. This recovers an archive deadline written
        // offline while the target was pre-contract or archiving was disabled,
        // and replaces a stale projection-only deadline. With the policy off
        // the store keeps the projection-only wakeup untouched, so the default
        // deployment performs no extra write and appends keep their first
        // write behavior; an in-flight row already has its resume deadline
        // from passivation or rebuild.
        projected.record().refresh_wakeup().await?;
        Ok(projected)
    }

    /// Repairs or neutralizes pre-upgrade serverless Allow rules that provably
    /// came from a decided legacy Computer MCP card.
    ///
    /// One query on the never-pruned `approvals` table is the O(1) guard. A
    /// Space with no old Computer MCP card never reads rule history or
    /// touches its rules. Rules that do not match any decided card's old
    /// derivation shape are also skipped before any history read.
    ///
    /// - With readable history (`ApprovalDecided.rule`) and a resolved old
    ///   card server, the old rule is replaced by an exact synthetic-server
    ///   rule (`RuleRemoved` + `RuleAdded`).
    /// - When the server cannot be recovered from a malformed legacy summary,
    ///   or when history was pruned and the rule's shape matches a decided
    ///   legacy card, provenance cannot safely establish a server. The rule
    ///   is removed through a real `RuleRemoved` event (fail-closed) instead
    ///   of being guessed into a synthetic MCP grant.
    ///
    /// This fail-closed choice may remove a manual serverless rule whose
    /// shape and owner match a pruned legacy card; the User can allow the
    /// action again to write a fresh rule. Without a matching decided card,
    /// manual and built-in rules stay untouched. Repairs and removals commit
    /// as ordinary events so the in-memory State and SQL `approval_rules`
    /// projection stay one record.
    async fn repair_legacy_serverless_rules(
        &self,
        last_seq: Seq,
        repaired_seq: Option<Seq>,
    ) -> Result<(), StoreError> {
        // A completed pass covered every rule that existed at that cursor. Any
        // later rule was written by this version (or after the fix), so a
        // present watermark skips the whole scan and approvals query instead
        // of re-evaluating old manual rules whose history may since be pruned.
        if repaired_seq.is_some() {
            return Ok(());
        }
        // When no candidate rule needs attribution, skip the approvals query.
        let snapshot_candidates: Vec<RuleView> = {
            let state =
                self.inner.state.read().map_err(|_| {
                    StoreError::FatalProjection("the Space state is locked".to_owned())
                })?;
            state
                .rules
                .iter()
                .filter(|rule| could_be_legacy_computer_mcp_rule(rule))
                .cloned()
                .collect()
        };
        if snapshot_candidates.is_empty() {
            // No serverless Allow candidate is an empty completed repair pass:
            // record the watermark so rules written afterward are trusted.
            self.inner
                .record
                .set_legacy_computer_mcp_rules_repaired_seq(last_seq)
                .await?;
            return Ok(());
        }
        let legacy_approvals = self
            .inner
            .record
            .reader()
            .legacy_computer_mcp_approvals()
            .await?;
        let legacy_cards: Vec<LegacyComputerMcpCard> = legacy_approvals
            .iter()
            .filter_map(legacy_computer_mcp_card)
            .collect();
        let legacy_by_approval: HashMap<Id, usize> = legacy_cards
            .iter()
            .enumerate()
            .map(|(index, card)| (card.approval, index))
            .collect();
        let mut legacy_earliest: HashMap<LegacyRuleMatchKey, Seq> = HashMap::new();
        for card in &legacy_cards {
            legacy_earliest
                .entry(LegacyRuleMatchKey::from_card(card))
                .and_modify(|earliest| *earliest = (*earliest).min(card.seq))
                .or_insert(card.seq);
        }
        let legacy_keys: std::collections::HashSet<LegacyRuleMatchKey> =
            legacy_earliest.keys().cloned().collect();
        let candidates: Vec<RuleView> = snapshot_candidates
            .into_iter()
            .filter(|rule| {
                LegacyRuleMatchKey::from_rule(rule).is_some_and(|key| legacy_keys.contains(&key))
            })
            .collect();
        let mut repairs: Vec<LegacyRuleRepair> = Vec::new();
        let mut removals: Vec<LegacyRuleRemoval> = Vec::new();
        let mut unreadable = false;
        for rule in &candidates {
            match legacy_rule_provenance(&self.inner.record, rule, &legacy_by_approval).await {
                LegacyRuleProvenance::Exact(index) => {
                    let card = &legacy_cards[index];
                    if rule_matches_legacy_card(rule, card) {
                        if let Some(repair) = LegacyRuleRepair::new(rule, card) {
                            repairs.push(repair);
                        } else {
                            removals.push(LegacyRuleRemoval::new(rule));
                        }
                    } else {
                        // The exact decision proves this rule came from a
                        // legacy Computer MCP card, but not in a shape we can
                        // safely turn into a server grant. Fail closed.
                        removals.push(LegacyRuleRemoval::new(rule));
                    }
                }
                LegacyRuleProvenance::Pruned => {
                    // The pre-filter proved this shape matches a decided
                    // legacy card. Only a card written before the rule can
                    // have derived it; pruned history cannot distinguish the
                    // old buggy rule from a same-shape manual one, so never
                    // grant an MCP server: remove only.
                    let matching_key = LegacyRuleMatchKey::from_rule(rule);
                    if matching_key
                        .as_ref()
                        .and_then(|key| legacy_earliest.get(key))
                        .is_some_and(|card_seq| *card_seq < rule.seq)
                    {
                        removals.push(LegacyRuleRemoval::new(rule));
                    }
                }
                LegacyRuleProvenance::Unreadable => unreadable = true,
                LegacyRuleProvenance::NotLegacy => {}
            }
        }
        let mut completed_seq = last_seq;
        if !repairs.is_empty() || !removals.is_empty() {
            let mut events = Vec::with_capacity(repairs.len() * 2 + removals.len());
            for repair in &repairs {
                let user = repair.user;
                events.push(
                    EventDraft::new(
                        EventKind::RuleRemoved,
                        Author::User(user),
                        serde_json::json!({
                            "rule": repair.old_rule,
                            "bot": repair.bot,
                            "user": user,
                        }),
                    )
                    .acting(user),
                );
                events.push(
                    EventDraft::new(
                        EventKind::RuleAdded,
                        Author::User(user),
                        serde_json::json!({
                            "rule": repair.new_rule,
                            "bot": repair.bot,
                            "computer": repair.computer,
                            "user": user,
                            "effect": RuleEffect::Allow,
                            "tool": repair.tool,
                            "command_prefix": serde_json::Value::Null,
                            "path_prefix": serde_json::Value::Null,
                            "server": repair.server,
                            "skill": serde_json::Value::Null,
                            "script": serde_json::Value::Null,
                            "screen": false,
                            "app_computer": serde_json::Value::Null,
                        }),
                    )
                    .acting(user),
                );
            }
            for removal in &removals {
                tracing::warn!(
                    target: "neha::store",
                    rule = %removal.old_rule,
                    bot = %removal.bot,
                    "removing a serverless Allow rule whose legacy Computer MCP provenance cannot resolve a server; allow the action again to restore access"
                );
                events.push(
                    EventDraft::new(
                        EventKind::RuleRemoved,
                        Author::User(removal.user),
                        serde_json::json!({
                            "rule": removal.old_rule,
                            "bot": removal.bot,
                            "user": removal.user,
                        }),
                    )
                    .acting(removal.user),
                );
            }
            let fingerprint = format!(
                "repair-legacy-computer-mcp-rules:r={};x={}",
                repairs
                    .iter()
                    .map(|repair| repair.old_rule.to_string())
                    .collect::<Vec<_>>()
                    .join(","),
                removals
                    .iter()
                    .map(|removal| removal.old_rule.to_string())
                    .collect::<Vec<_>>()
                    .join(",")
            );
            let result = self
                .append(AppendRequest::new(Id::new(), fingerprint, events))
                .await?;
            completed_seq = result.last_seq;
        }
        if !unreadable {
            self.inner
                .record
                .set_legacy_computer_mcp_rules_repaired_seq(completed_seq)
                .await?;
        }
        Ok(())
    }

    /// Adopts an already replayed State and its cursor.
    pub fn from_state(
        record: Arc<dyn RecordBackend>,
        state: State,
        seq: Seq,
    ) -> Result<Arc<Self>, StoreError> {
        let wakeup =
            WakeupState::from_state(&state, &ColdStore::complete()).map_err(StoreError::Corrupt)?;
        Self::from_state_and_wakeup(record, state, seq, wakeup)
    }

    fn from_state_and_wakeup(
        record: Arc<dyn RecordBackend>,
        state: State,
        seq: Seq,
        wakeup: WakeupState,
    ) -> Result<Arc<Self>, StoreError> {
        let wakeup_record = Arc::clone(&record);
        let write_lock = Arc::new(tokio::sync::Mutex::new(()));
        let fatal = Arc::new(FatalHandlers::default());
        let projected = Arc::new(Self {
            inner: Arc::new(ProjectedStoreInner {
                record,
                write_lock: Arc::clone(&write_lock),
                cache: Arc::new(Mutex::new(ProjectionCache {
                    seq,
                    wakeup,
                    wakeup_dirty: false,
                    valid: true,
                })),
                state: SharedState::new(state, Arc::clone(&fatal)),
                publisher: RwLock::new(None),
                commit_reactor: RwLock::new(None),
                commit_observers: Mutex::new(Vec::new()),
                fatal,
                in_flight: Mutex::new(Vec::new()),
                published_seq: Mutex::new(seq),
                closed: AtomicBool::new(false),
                #[cfg(any(test, feature = "test-support"))]
                fail_after_apply: AtomicBool::new(false),
                #[cfg(any(test, feature = "test-support"))]
                before_state_write: Mutex::new(None),
                #[cfg(any(test, feature = "test-support"))]
                fail_next_checkpoint: AtomicBool::new(false),
            }),
        });
        // Archive ledger mutations refresh `space_next_wakeups` through the
        // same authoritative calculation as event appends. The provider reads
        // the live projection base under the projection write lock, so a
        // mutation can never publish a stale base or lose an in-flight archive
        // resume deadline when the Space has no event to append.
        let base_inner = Arc::downgrade(&projected.inner);
        let base: WakeupBaseProvider = Arc::new(move |now| {
            base_inner
                .upgrade()
                .and_then(|inner| inner.wakeup_base(now))
        });
        wakeup_record.set_wakeup_context(Some(WakeupContext { write_lock, base }));
        wakeup_record.attach_projected_for_test(&projected);
        Ok(projected)
    }

    /// Returns the record handle used for reads and non-event writes.
    pub fn record(&self) -> Arc<dyn RecordBackend> {
        Arc::clone(&self.inner.record)
    }

    /// Borrows the record backend behind this projection.
    ///
    /// Callers that own a concrete backend facade use this to downcast without
    /// cloning the Arc or losing the facade's lifetime.
    #[must_use]
    pub fn backend(&self) -> &dyn RecordBackend {
        self.inner.record.as_ref()
    }

    /// Installs the Workspace archive idle-days policy on the record.
    pub fn set_workspace_archive_idle_days(&self, idle_days: u32) {
        let mut policy = self.inner.record.workspace_archive_policy();
        policy.idle_days = idle_days;
        self.inner.record.set_workspace_archive_policy(policy);
    }

    /// Enables or disables Workspace archiving on the record.
    pub fn set_workspace_archive_enabled(&self, enabled: bool) {
        let mut policy = self.inner.record.workspace_archive_policy();
        policy.enabled = enabled;
        self.inner.record.set_workspace_archive_policy(policy);
    }

    /// Records a command result without appending events.
    pub async fn record_command_result(
        &self,
        command: Id,
        fingerprint: impl Into<String>,
        result: serde_json::Value,
    ) -> Result<(), StoreError> {
        self.inner
            .record
            .record_command_result(command, fingerprint.into(), result)
            .await
    }

    /// Pins or unpins one File or Page in a User's Library scope.
    ///
    /// Returns `false` only when a new pin would exceed the per-scope limit.
    pub async fn set_library_pin(
        &self,
        user: Id,
        scope: Id,
        item_kind: neha::surface::LibraryPinKind,
        item_id: Id,
        pinned: bool,
        pinned_at: neha::time::Timestamp,
    ) -> Result<bool, StoreError> {
        self.inner
            .record
            .set_library_pin(user, scope, item_kind, item_id, pinned, pinned_at)
            .await
    }

    /// Claims a command identifier before an idempotent effect runs.
    pub async fn claim_command(
        &self,
        command: Id,
        fingerprint: impl Into<String>,
    ) -> Result<Option<CommandRecord>, StoreError> {
        self.inner
            .record
            .claim_command(command, fingerprint.into())
            .await
    }

    /// Removes one Computer's archive row.
    pub async fn delete_computer_workspace_archive(&self, computer: Id) -> Result<(), StoreError> {
        self.inner
            .record
            .delete_computer_workspace_archive(computer)
            .await
            .map(|_| ())
    }

    /// Makes the next append matching `prefix` fail, once, for a test.
    pub fn refuse_next_append_matching_for_test(&self, prefix: impl Into<String>) {
        self.inner
            .record
            .refuse_next_append_matching_for_test(prefix.into());
    }

    /// Makes the next append matching `prefix` fail before commit, once, for a test.
    pub fn refuse_next_append_before_commit_for_test(&self, prefix: impl Into<String>) {
        self.inner
            .record
            .refuse_next_append_before_commit_for_test(prefix.into());
    }

    /// Applies one quota policy update (by reference, matching the Store API).
    pub async fn set_quota_policy(
        &self,
        policy: &crate::store::rows::StoredQuotaPolicy,
    ) -> Result<(), StoreError> {
        self.inner.record.set_quota_policy(policy.clone()).await
    }

    /// Applies one per-Member quota override (by reference).
    pub async fn set_member_quota(
        &self,
        quota: &crate::store::rows::StoredMemberQuota,
    ) -> Result<(), StoreError> {
        self.inner.record.set_member_quota(quota.clone()).await
    }

    /// Records that one Computer was awake.
    ///
    /// The SQL adapters enforce the archive-policy boundary; this wrapper
    /// forwards without duplicating the rule.
    pub async fn record_workspace_awake(&self, computer: Id, now: i64) -> Result<(), StoreError> {
        self.inner
            .record
            .record_workspace_awake(computer, now)
            .await
    }

    /// Records that the last Bot left one Computer.
    pub async fn record_computer_unassigned(
        &self,
        computer: Id,
        now: i64,
    ) -> Result<(), StoreError> {
        self.inner
            .record
            .record_computer_unassigned(computer, now)
            .await
    }

    /// Clears `unassigned_since` for one Computer.
    pub async fn clear_computer_unassigned(
        &self,
        computer: Id,
        now: i64,
    ) -> Result<(), StoreError> {
        self.inner
            .record
            .clear_computer_unassigned(computer, now)
            .await
    }

    /// Refreshes one archive row's activity time.
    pub async fn record_workspace_activity(
        &self,
        computer: Id,
        now: i64,
    ) -> Result<bool, StoreError> {
        self.inner
            .record
            .record_workspace_activity(computer, now)
            .await
    }

    /// Atomically starts archiving one active Workspace.
    pub async fn begin_workspace_archive(
        &self,
        computer: Id,
        now: i64,
        object_key: &str,
    ) -> Result<Option<i64>, StoreError> {
        self.inner
            .record
            .begin_workspace_archive(computer, now, object_key.to_owned())
            .await
    }

    /// Defers one active Workspace's archive deadline.
    pub async fn defer_workspace_archive(
        &self,
        computer: Id,
        now: i64,
    ) -> Result<bool, StoreError> {
        self.inner
            .record
            .defer_workspace_archive(computer, now)
            .await
    }

    /// Returns a clone of the serialized write lock, for tests that hold it.
    #[cfg(any(test, feature = "test-support"))]
    pub fn write_lock_for_test(&self) -> Arc<tokio::sync::Mutex<()>> {
        Arc::clone(&self.inner.write_lock)
    }

    /// Returns the one State handle shared with commands, runs, and screens.
    pub fn shared_state(&self) -> SharedState {
        self.inner.state.clone()
    }

    /// Pauses one test append immediately before it takes the Hot State write lock.
    #[cfg(any(test, feature = "test-support"))]
    pub fn pause_before_state_write_for_test(
        &self,
        reached: tokio::sync::mpsc::UnboundedSender<()>,
        release: Arc<tokio::sync::Barrier>,
    ) {
        *self
            .inner
            .before_state_write
            .lock()
            .expect("before-state-write test hook") =
            Some(Arc::new(BeforeStateWrite { reached, release }));
    }

    /// Advances only the cursor after a synthetic raw Record append.
    ///
    /// Record contract and server fixtures keep the old raw-append contract:
    /// they apply the returned events to the shared State themselves. The next
    /// production plan rebuilds the small wakeup cache from that State.
    #[cfg(any(test, feature = "test-support"))]
    pub fn advance_raw_append_for_test(&self, events: &[Event]) {
        let Some(seq) = events.last().map(|event| event.seq) else {
            return;
        };
        let mut cache = self.inner.cache.lock().expect("projection cache");
        cache.seq = seq;
        cache.wakeup_dirty = true;
    }

    /// Installs the internal bus and live fanout used after a successful commit.
    pub fn set_publisher(&self, publisher: Arc<dyn EventPublisher>) {
        let mut slot = self.inner.publisher.write().expect("projection publisher");
        *slot = Some(publisher);
    }

    /// Installs the pre-commit policy reactor that derives follow-up drafts
    /// inside the serialized write lock before commit planning.
    pub fn set_commit_reactor(&self, reactor: CommitReactor) {
        let mut slot = self.inner.commit_reactor.write().expect("commit reactor");
        *slot = Some(reactor);
    }

    /// Adds a best-effort process-local observer for newly committed events.
    pub fn add_commit_observer(&self, observer: CommitObserver) {
        self.inner
            .commit_observers
            .lock()
            .expect("commit observers")
            .push(observer);
    }

    /// Installs the synchronous fatal-close hook for this Space.
    pub fn set_fatal_handler(&self, handler: Arc<dyn Fn() + Send + Sync>) {
        self.inner.fatal.set(handler);
    }

    /// Injects a post-COMMIT projection failure after the State was applied.
    #[cfg(any(test, feature = "test-support"))]
    pub fn fail_after_apply_for_test(&self) {
        self.inner.fail_after_apply.store(true, Ordering::SeqCst);
    }

    /// Adds a synchronous fatal-close hook without replacing the server signal.
    pub fn add_fatal_handler(&self, handler: Arc<dyn Fn() + Send + Sync>) {
        self.inner.fatal.add(handler);
    }

    /// Starts one owned commit task and returns its result to the caller.
    ///
    /// The task is spawned before the returned future is polled. Dropping or
    /// cancelling that future therefore cannot cancel a commit already admitted
    /// by this store.
    pub fn append(
        &self,
        request: AppendRequest,
    ) -> BoxFuture<'static, Result<AppendResult, StoreError>> {
        let mut in_flight = self.inner.in_flight.lock().expect("in-flight commits");
        if self.inner.closed.load(Ordering::SeqCst) {
            return Box::pin(async { Err(StoreError::Closed) });
        }
        let inner = Arc::clone(&self.inner);
        let (reply, answer) = oneshot::channel();
        let task = tokio::spawn(async move {
            let result = inner.commit(request).await;
            let _ = reply.send(result);
        });
        in_flight.retain(|task| !task.is_finished());
        in_flight.push(task);
        drop(in_flight);

        let failed = Arc::clone(&self.inner);
        Box::pin(async move {
            answer.await.map_err(move |_| {
                failed.fail_fatal("the owned commit task ended without a result");
                StoreError::FatalProjection(
                    "the owned commit task ended without a result".to_owned(),
                )
            })?
        })
    }

    /// Advances `meta.floor_seq` (when eligible) and prunes historical `events`
    /// rows in bounded 5,000-row transactions.
    pub async fn prune_events(
        &self,
        retention_days: u32,
        min_keep_events: i64,
        now: neha::time::Timestamp,
    ) -> Result<super::PruneEventsReport, StoreError> {
        self.inner
            .record
            .prune_events(retention_days, min_keep_events, now)
            .await
    }

    /// Prunes settled `commands` idempotency receipts older than `ttl_days` in
    /// bounded 5,000-row transactions.
    pub async fn prune_expired_commands(
        &self,
        ttl_days: u32,
        now: neha::time::Timestamp,
    ) -> Result<u64, StoreError> {
        self.inner
            .record
            .prune_expired_commands(ttl_days, now)
            .await
    }

    /// Publishes each newly committed sequence at most once.
    ///
    /// Production appends publish inside [`ProjectedStore::append`]; this seam
    /// exists for raw fixture appends and tests that observe the fanout.
    #[cfg(any(test, feature = "test-support"))]
    pub fn publish_recorded(&self, events: &[Event]) {
        self.inner.publish_recorded(events, None);
    }

    /// Returns the applied cursor for tests and diagnostics.
    #[cfg(any(test, feature = "test-support"))]
    pub fn seq(&self) -> Seq {
        self.inner.cache.lock().expect("projection cache").seq
    }

    /// Returns a snapshot of the small wakeup cache for equivalence tests.
    #[cfg(any(test, feature = "test-support"))]
    pub fn wakeup(&self) -> WakeupState {
        self.inner
            .cache
            .lock()
            .expect("projection cache")
            .wakeup
            .clone()
    }

    /// Reports whether write admission on this projected store has closed.
    #[must_use]
    pub fn is_closed(&self) -> bool {
        self.inner.closed.load(Ordering::SeqCst)
    }

    /// Stops admission and waits for every owned commit task to finish.
    pub async fn drain(&self) {
        let tasks = {
            let mut in_flight = self.inner.in_flight.lock().expect("in-flight commits");
            self.inner.closed.store(true, Ordering::SeqCst);
            std::mem::take(&mut *in_flight)
        };
        for task in tasks {
            let _ = task.await;
        }
    }

    /// Waits for owned commits without closing admission.
    #[cfg(any(test, feature = "test-support"))]
    pub async fn wait_for_in_flight(&self) {
        let tasks = {
            let mut in_flight = self.inner.in_flight.lock().expect("in-flight commits");
            std::mem::take(&mut *in_flight)
        };
        for task in tasks {
            let _ = task.await;
        }
    }

    /// Closes admission without waiting, for drain/admission race tests.
    #[cfg(any(test, feature = "test-support"))]
    pub fn close_gate_for_test(&self) {
        self.inner.closed.store(true, Ordering::SeqCst);
    }

    /// Updates the wakeup index and verifies projection continuity in O(1),
    /// then releases the record without cloning or serializing State.
    pub async fn checkpoint(&self) -> Result<(), StoreError> {
        self.checkpoint_with(false).await.map(|_| ())
    }

    /// Checkpoints a Space that is being handed to another owner.
    ///
    /// Returns whether unfinished Run work existed. When it did, the
    /// checkpoint records a due-now wakeup so the wake scanner recovers the
    /// Space even when the old owner's fire-and-forget wake never arrives. An
    /// ordinary [`Self::checkpoint`] reads the record's own schedule and never
    /// forces one. The drain checkpoint writes the wakeup and releases the
    /// writer lease in one transaction, so a crash leaves both or neither.
    pub async fn checkpoint_for_drain(&self) -> Result<bool, StoreError> {
        self.checkpoint_with(true).await
    }

    /// Makes the next checkpoint fail before it writes, for drain tests.
    #[cfg(any(test, feature = "test-support"))]
    pub fn fail_next_checkpoint_for_test(&self) {
        self.inner
            .fail_next_checkpoint
            .store(true, std::sync::atomic::Ordering::SeqCst);
    }

    /// Settles a handoff whose checkpoint could not verify the projection.
    ///
    /// The old owner is going away either way, so this writes a due-now wakeup
    /// and releases the writer lease in one transaction without the continuity
    /// check that failed. A failed checkpoint therefore cannot leave the next
    /// owner without a due-now wake and a released lease; a new owner rebuilds
    /// the projection. Returns an error only when this transaction could not
    /// commit, which the caller must treat as a lease-expiry fallback.
    pub async fn settle_handoff(&self) -> Result<(), StoreError> {
        self.drain().await;
        self.inner.record.settle_handoff(Timestamp::now()).await
    }

    async fn checkpoint_with(&self, drain: bool) -> Result<bool, StoreError> {
        self.drain().await;
        #[cfg(any(test, feature = "test-support"))]
        if self
            .inner
            .fail_next_checkpoint
            .swap(false, std::sync::atomic::Ordering::SeqCst)
        {
            return Err(StoreError::Corrupt(
                "the checkpoint was refused for a test".to_owned(),
            ));
        }
        let now = Timestamp::now();
        let checkpoint = (|| {
            let state =
                self.inner.state.read().map_err(|_| {
                    StoreError::FatalProjection("the Space state is locked".to_owned())
                })?;
            let mut cache = self.inner.cache.lock().map_err(|_| {
                StoreError::FatalProjection("the projection cache is locked".to_owned())
            })?;
            if !cache.valid {
                return Err(StoreError::FatalProjection(
                    "the live projection is invalid".to_owned(),
                ));
            }
            if cache.wakeup_dirty {
                cache.wakeup =
                    WakeupState::from_state(&state, &ColdStore::complete()).map_err(|error| {
                        StoreError::FatalProjection(format!(
                            "the wakeup cache could not follow synthetic record events: {error}"
                        ))
                    })?;
                cache.wakeup_dirty = false;
            }
            let next = if drain {
                cache.wakeup.next_wakeup_at_for_drain(&state, now)
            } else {
                cache.wakeup.next_wakeup_at(&*state, now)
            };
            let unfinished = drain && cache.wakeup.has_unfinished_work(&state);
            let bots_to_check = if drain && !unfinished {
                state.bots.keys().copied().collect::<Vec<_>>()
            } else {
                Vec::new()
            };
            Ok::<_, StoreError>((cache.seq, next, unfinished, bots_to_check))
        })();
        let (seq, mut next_wakeup_at, mut unfinished, bots_to_check) = match checkpoint {
            Ok(checkpoint) => checkpoint,
            Err(error) => {
                // A drain checkpoint's release belongs to `settle_handoff`,
                // which writes the due-now wakeup and releases in one
                // transaction. Closing here would release the lease first and
                // make the settle unable to publish the wakeup at all. An
                // ordinary checkpoint still closes as before.
                if !drain {
                    let _ = self.inner.record.close_without_checkpoint().await;
                }
                return Err(error);
            }
        };
        // Terminal Subagent Runs are evicted from Hot `state.runs` on commit;
        // check `runs` through its partial pending-delivery index so an
        // undelivered finished Subagent still publishes a due-now wakeup and
        // wakes the next Owner.
        if drain && !unfinished && !bots_to_check.is_empty() {
            for bot in bots_to_check {
                let pending = self
                    .inner
                    .record
                    .reader()
                    .pending_deliveries(crate::store::read::PendingDeliveryQuery {
                        bot,
                        chat: None,
                        acting: None,
                        cancelled: false,
                    })
                    .await?;
                let has_pending = {
                    let state = self.inner.state.read().map_err(|_| {
                        StoreError::FatalProjection("the Space state is locked".to_owned())
                    })?;
                    pending.iter().any(|child| {
                        // A Board child can still need delivery after a cold start.
                        state.bots.contains_key(&child.bot)
                            && crate::state::StateAccess::container_kind(&*state, child.chat)
                                .is_some()
                    })
                };
                if has_pending {
                    unfinished = true;
                    next_wakeup_at = Some(next_wakeup_at.map_or(now, |at| at.min(now)));
                    break;
                }
            }
        }
        if drain {
            self.inner
                .record
                .close_projected_releasing_lease(seq, next_wakeup_at)
                .await?;
        } else {
            self.inner
                .record
                .close_projected(seq, next_wakeup_at)
                .await?;
        }
        Ok(unfinished)
    }

    /// Passivation uses the same single final checkpoint as ordinary shutdown.
    pub async fn prepare_passivation(&self) -> Result<(), StoreError> {
        self.checkpoint().await
    }

    /// Returns the earliest Standing Work deadline from the incremental
    /// `WakeupState` cache without scanning `State::runs` or
    /// `State::standing_firings`.
    pub fn next_standing_wake(&self, now: Timestamp) -> Result<Option<Timestamp>, StoreError> {
        let state = self
            .inner
            .state
            .read()
            .map_err(|_| StoreError::FatalProjection("the Space state is locked".to_owned()))?;
        let mut cache = self.inner.cache.lock().map_err(|_| {
            StoreError::FatalProjection("the projection cache is locked".to_owned())
        })?;
        if !cache.valid {
            return Err(StoreError::FatalProjection(
                "the live projection is invalid".to_owned(),
            ));
        }
        if cache.wakeup_dirty {
            cache.wakeup =
                WakeupState::from_state(&state, &ColdStore::complete()).map_err(|error| {
                    StoreError::FatalProjection(format!(
                        "the wakeup cache could not follow synthetic record events: {error}"
                    ))
                })?;
            cache.wakeup_dirty = false;
        }
        Ok(cache.wakeup.next_standing_wake(&*state, now))
    }

    /// Reports whether this Space holds any Run that must block passivation at
    /// `now`, using the incremental `WakeupState` cache instead of scanning
    /// evicted `State::approvals` / `State::vault_requests`.
    pub fn has_passivation_blocking_runs(&self, now: Timestamp) -> Result<bool, StoreError> {
        let state = self
            .inner
            .state
            .read()
            .map_err(|_| StoreError::FatalProjection("the Space state is locked".to_owned()))?;
        let mut cache = self.inner.cache.lock().map_err(|_| {
            StoreError::FatalProjection("the projection cache is locked".to_owned())
        })?;
        if !cache.valid {
            return Err(StoreError::FatalProjection(
                "the live projection is invalid".to_owned(),
            ));
        }
        if cache.wakeup_dirty {
            cache.wakeup =
                WakeupState::from_state(&state, &ColdStore::complete()).map_err(|error| {
                    StoreError::FatalProjection(format!(
                        "the wakeup cache could not follow synthetic record events: {error}"
                    ))
                })?;
            cache.wakeup_dirty = false;
        }
        Ok(cache.wakeup.has_passivation_blocking_runs(&state, now))
    }

    /// Returns the Run IDs currently sitting in the denied-Approval half-state
    /// awaiting failure, from the incremental `WakeupState` cache.
    pub fn denied_waiting_runs(
        &self,
    ) -> Result<std::collections::HashSet<neha::id::Id>, StoreError> {
        let state = self
            .inner
            .state
            .read()
            .map_err(|_| StoreError::FatalProjection("the Space state is locked".to_owned()))?;
        let mut cache = self.inner.cache.lock().map_err(|_| {
            StoreError::FatalProjection("the projection cache is locked".to_owned())
        })?;
        if !cache.valid {
            return Err(StoreError::FatalProjection(
                "the live projection is invalid".to_owned(),
            ));
        }
        if cache.wakeup_dirty {
            cache.wakeup =
                WakeupState::from_state(&state, &ColdStore::complete()).map_err(|error| {
                    StoreError::FatalProjection(format!(
                        "the wakeup cache could not follow synthetic record events: {error}"
                    ))
                })?;
            cache.wakeup_dirty = false;
        }
        Ok(cache.wakeup.denied_waiting_runs().clone())
    }

    /// Reads immutable usage ledger rows filtered by Acting User, time bound, and scope.
    pub async fn usage_records(
        &self,
        acting_user: Option<neha::id::Id>,
        since_micros: Option<i64>,
        exclude_personal: bool,
    ) -> Result<Vec<crate::store::rows::UsageRecordRow>, StoreError> {
        self.inner
            .record
            .usage_records(acting_user, since_micros, exclude_personal)
            .await
    }

    /// Aggregates the filtered `usage_summary` ledgers directly in SQL.
    pub async fn usage_summary_aggregates(
        &self,
        query: crate::billing::UsageSummaryQuery,
    ) -> Result<crate::billing::UsageSummaryAggregates, StoreError> {
        self.inner.record.usage_summary_aggregates(query).await
    }

    /// Sums one Member's Space-provided (Space + Deployment) spend in `month_key`.
    pub async fn member_month_space_spend(
        &self,
        user: neha::id::Id,
        month_key: &str,
    ) -> Result<u64, StoreError> {
        self.inner
            .record
            .member_month_space_spend(user, month_key.to_owned())
            .await
    }

    /// Sums every Member's Space-provided spend in `month_key`.
    pub async fn all_members_month_space_spend(
        &self,
        month_key: &str,
    ) -> Result<std::collections::HashMap<neha::id::Id, u64>, StoreError> {
        self.inner
            .record
            .all_members_month_space_spend(month_key.to_owned())
            .await
    }

    /// Aggregates Hosted Compute cost, seconds, and distinct sessions per
    /// Member directly in SQL.
    pub async fn compute_totals_by_member(
        &self,
        since: Option<i64>,
    ) -> Result<
        std::collections::HashMap<neha::id::Id, crate::billing::MemberComputeTotals>,
        StoreError,
    > {
        self.inner.record.compute_totals_by_member(since).await
    }

    /// Sums recorded ledger cost and scope for each requested Run id.
    pub async fn run_costs(
        &self,
        runs: &[neha::id::Id],
    ) -> Result<
        std::collections::HashMap<neha::id::Id, crate::store::rows::RunCostTotals>,
        StoreError,
    > {
        self.inner.record.run_costs(runs.to_vec()).await
    }

    /// Aggregates caller-scoped ledger costs per Bot in SQL.
    pub async fn bot_usage_costs(
        &self,
        acting_user: neha::id::Id,
        bot: Option<neha::id::Id>,
        now_micros: i64,
    ) -> Result<
        std::collections::HashMap<neha::id::Id, crate::store::rows::BotCostTotals>,
        StoreError,
    > {
        self.inner
            .record
            .bot_usage_costs(acting_user, bot, now_micros)
            .await
    }

    /// Reads the Space's monthly Member quota policy and optional Deployment default.
    pub async fn quota_policy(&self) -> Result<crate::store::rows::StoredQuotaPolicy, StoreError> {
        self.inner.record.quota_policy().await
    }

    /// Applies one targeted `space_quota_policy` update and records its command
    /// result in one atomic transaction.
    pub async fn set_quota_policy_with_command(
        &self,
        write: crate::store::QuotaPolicyWrite,
        command: neha::id::Id,
        fingerprint: impl Into<String>,
        result: serde_json::Value,
    ) -> Result<Option<crate::store::CommandRecord>, StoreError> {
        self.inner
            .record
            .set_quota_policy_with_command(write, command, fingerprint.into(), result)
            .await
    }

    /// Lists all per-Member monthly quota overrides.
    pub async fn member_quotas(
        &self,
    ) -> Result<Vec<crate::store::rows::StoredMemberQuota>, StoreError> {
        self.inner.record.member_quotas().await
    }

    /// Applies one per-Member quota mutation and records its command result in
    /// one atomic transaction.
    pub async fn set_member_quota_with_command(
        &self,
        write: crate::store::MemberQuotaWrite,
        command: neha::id::Id,
        fingerprint: impl Into<String>,
        result: serde_json::Value,
    ) -> Result<Option<crate::store::CommandRecord>, StoreError> {
        self.inner
            .record
            .set_member_quota_with_command(write, command, fingerprint.into(), result)
            .await
    }
}

impl ProjectedStoreInner {
    /// Returns the projection's own next wakeup deadline at `now`, or `None`
    /// when this projection can no longer certify its cache.
    fn wakeup_base(&self, now: Timestamp) -> Option<Option<Timestamp>> {
        let state = self.state.read().ok()?;
        let mut cache = self.cache.lock().ok()?;
        if !cache.valid {
            return None;
        }
        if cache.wakeup_dirty {
            cache.wakeup = WakeupState::from_state(&state, &ColdStore::complete()).ok()?;
            cache.wakeup_dirty = false;
        }
        Some(cache.wakeup.next_wakeup_at(&*state, now))
    }

    fn publish_recorded(
        &self,
        events: &[Event],
        routing: Option<&Arc<crate::commit::CommitRoutingMeta>>,
    ) {
        let publisher = self.publisher.read().expect("projection publisher").clone();
        let mut published = self.published_seq.lock().expect("published cursor");
        for event in events {
            if event.seq <= *published {
                continue;
            }
            if let Some(publisher) = &publisher {
                publisher.publish(std::slice::from_ref(event), routing);
            }
            *published = event.seq;
        }
    }

    async fn commit(
        self: Arc<Self>,
        mut request: AppendRequest,
    ) -> Result<AppendResult, StoreError> {
        let _write = self.write_lock.lock().await;
        if self.closed.load(Ordering::SeqCst) {
            return Err(StoreError::Closed);
        }
        let reactor = self.commit_reactor.read().expect("commit reactor").clone();
        if let Some(reactor) = reactor {
            request.events = reactor(self.record.as_ref(), &self.state, request.events).await?;
        }
        // Every path that ends a Run removes its one-off Vault values in the
        // same transaction, whatever wrote the end: a stop, a deletion cascade,
        // an expiry, or the run's own finish. The rows are derived from the
        // events, after the reactor, so no caller can forget one.
        let mut finished_runs: Vec<Id> = Vec::new();
        for draft in &request.events {
            if draft.kind != neha::record::EventKind::RunFinished {
                continue;
            }
            let Some(run) = draft
                .data
                .get("run")
                .and_then(serde_json::Value::as_str)
                .and_then(|text| text.parse::<Id>().ok())
            else {
                continue;
            };
            if !finished_runs.contains(&run) {
                finished_runs.push(run);
            }
        }
        for run in finished_runs {
            crate::commit::add_ephemeral_vault_deletes(&self.state, run, &mut request.vault_writes);
        }
        let cold_read_request = {
            let state = self
                .state
                .read()
                .map_err(|_| StoreError::FatalProjection("the Space state is locked".to_owned()))?;
            let cache = self.cache.lock().map_err(|_| {
                StoreError::FatalProjection("the projection cache is locked".to_owned())
            })?;
            if !cache.valid {
                return Err(StoreError::FatalProjection(
                    "the live projection is invalid".to_owned(),
                ));
            }
            crate::state::cold_read::ColdReadRequest::for_batch(&state, cache.seq, &request.events)
        };
        let cold_read_batch =
            if cold_read_request.expected_seq > Seq::ZERO && cold_read_request.needs_cold_read() {
                match self.record.reader().read_cold(cold_read_request).await {
                    Ok(batch) => Some(batch),
                    Err(crate::state::cold_read::ColdReadError::Unsupported) => None,
                    Err(error) => return Err(StoreError::ProjectionRejected(error.to_string())),
                }
            } else {
                let watermark = cold_read_request.expected_seq;
                Some(crate::state::cold_read::ColdReadBatch::empty_for_request(
                    watermark,
                    cold_read_request,
                ))
            };
        let state = self.state.clone();
        let cache = Arc::clone(&self.cache);
        let appended = self
            .record
            .append_planned(
                request,
                Box::new(move |expected_seq, events, now| {
                    let state = state.read().map_err(|_| {
                        StoreError::FatalProjection("the Space state is locked".to_owned())
                    })?;
                    let mut cache = cache.lock().map_err(|_| {
                        StoreError::FatalProjection("the projection cache is locked".to_owned())
                    })?;
                    if !cache.valid {
                        return Err(StoreError::FatalProjection(
                            "the live projection is invalid".to_owned(),
                        ));
                    }
                    if cache.seq != expected_seq {
                        return Err(StoreError::ProjectionRejected(format!(
                            "the record cursor is {expected_seq} but the projection is at {}",
                            cache.seq
                        )));
                    }
                    if cache.wakeup_dirty {
                        cache.wakeup = WakeupState::from_state(&state, &ColdStore::complete()).map_err(|error| {
                            StoreError::ProjectionRejected(format!(
                                "the wakeup cache could not follow synthetic record events: {error}"
                            ))
                        })?;
                        cache.wakeup_dirty = false;
                    }
                    CommitPlan::build_with_cold_read(
                        &state,
                        expected_seq,
                        events.to_vec(),
                        &cache.wakeup,
                        now,
                        cold_read_batch,
                    )
                    .map_err(|error| StoreError::ProjectionRejected(error.to_string()))
                }),
            )
            .await;

        let appended = match appended {
            Ok(appended) => appended,
            Err(error @ (StoreError::FatalProjection(_) | StoreError::CommitUnknown(_))) => {
                self.fail_fatal(&error.to_string());
                return Err(error);
            }
            Err(error) => return Err(error),
        };
        let PlannedAppend { result, plan } = appended;
        let Some(plan) = plan else {
            return Ok(result);
        };

        let seq = result.events.last().map_or(Seq::ZERO, |event| event.seq);
        #[cfg(any(test, feature = "test-support"))]
        {
            let before_state_write = self
                .before_state_write
                .lock()
                .expect("before-state-write test hook")
                .clone();
            if let Some(before_state_write) = before_state_write {
                assert!(
                    self.state.write_is_held(),
                    "Hot State readers must block the append writer"
                );
                let _ = before_state_write.reached.send(());
                before_state_write.release.wait().await;
            }
        }
        let routing_meta = plan.routing_meta();
        let applied = (|| {
            let mut state = self
                .state
                .write()
                .map_err(|_| StoreError::FatalProjection("the Space state is locked".to_owned()))?;
            let mut cache = self.cache.lock().map_err(|_| {
                StoreError::FatalProjection("the projection cache is locked".to_owned())
            })?;
            plan.apply(cache.seq, &mut state, &mut cache.wakeup)
                .map_err(|error| StoreError::FatalProjection(error.to_string()))?;
            cache.seq = seq;
            Ok::<_, StoreError>(())
        })();
        if let Err(error) = applied {
            self.fail_fatal(&error.to_string());
            return Err(error);
        }
        let observers = self
            .commit_observers
            .lock()
            .expect("commit observers")
            .clone();
        for observer in observers {
            observer(&result.events);
        }
        #[cfg(any(test, feature = "test-support"))]
        if self.fail_after_apply.swap(false, Ordering::SeqCst) {
            self.fail_fatal("injected post-COMMIT projection failure");
            return Err(StoreError::FatalProjection(
                "injected post-COMMIT projection failure".to_owned(),
            ));
        }
        self.publish_recorded(&result.events, routing_meta.as_ref());
        Ok(result)
    }

    fn fail_fatal(&self, reason: &str) {
        self.closed.store(true, Ordering::SeqCst);
        if let Ok(mut cache) = self.cache.lock() {
            cache.valid = false;
        }
        tracing::error!(
            target: "neha::store",
            event = "projection.fatal",
            reason,
            "the committed projection is unavailable; this Space must restart"
        );
        self.fatal.trigger();
    }
}

impl ReadBackend for ProjectedStore {
    fn events_from(
        &self,
        cursor: Seq,
        limit: usize,
    ) -> BoxFuture<'_, Result<EventPage, StoreError>> {
        self.inner.record.events_from(cursor, limit)
    }
    fn routing_for<'a>(
        &'a self,
        ids: &'a RoutingIds,
    ) -> BoxFuture<'a, Result<Routing, StoreError>> {
        self.inner.record.routing_for(ids)
    }
    fn standing_prompt_source(
        &self,
        _work: Id,
    ) -> BoxFuture<'_, Result<Option<(String, Id)>, StoreError>> {
        self.inner.record.standing_prompt_source(_work)
    }
    fn task_created_origin(
        &self,
        _task: Id,
    ) -> BoxFuture<'_, Result<Option<TaskCreatedOrigin>, StoreError>> {
        self.inner.record.task_created_origin(_task)
    }
    fn projection_read(
        &self,
        _request: read::ReadRequest,
    ) -> BoxFuture<'_, Result<read::ReadResponse, StoreError>> {
        self.inner.record.projection_read(_request)
    }
    fn read_cold(
        &self,
        _request: cold_read::ColdReadRequest,
    ) -> BoxFuture<'_, Result<cold_read::ColdReadBatch, cold_read::ColdReadError>> {
        self.inner.record.read_cold(_request)
    }
}

impl RecordBackend for ProjectedStore {
    fn reader(&self) -> StoreReader {
        self.inner.record.reader()
    }
    fn space_scope(&self) -> &str {
        self.inner.record.space_scope()
    }
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
    fn ownership_guard(&self) -> Option<Arc<dyn OwnershipGuard>> {
        self.inner.record.ownership_guard()
    }
    fn database_file(&self) -> Option<&std::path::Path> {
        self.inner.record.database_file()
    }
    fn build_schema_version(&self) -> i64 {
        self.inner.record.build_schema_version()
    }
    fn attach_projected_for_test(&self, _projected: &Arc<ProjectedStore>) {
        self.inner.record.attach_projected_for_test(_projected)
    }
    fn put_secret(
        &self,
        name: String,
        ciphertext: Vec<u8>,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        self.inner.record.put_secret(name, ciphertext)
    }
    fn replace_secret<'a>(
        &'a self,
        name: &'a str,
        expected: &'a [u8],
        ciphertext: Vec<u8>,
    ) -> BoxFuture<'a, Result<bool, StoreError>> {
        self.inner.record.replace_secret(name, expected, ciphertext)
    }
    fn secret<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Result<Option<Vec<u8>>, StoreError>> {
        self.inner.record.secret(name)
    }
    fn secrets_for<'a>(
        &'a self,
        names: &'a [String],
    ) -> BoxFuture<'a, Result<HashMap<String, Vec<u8>>, StoreError>> {
        self.inner.record.secrets_for(names)
    }
    fn master_key<'a>(
        &'a self,
        space_scope: &'a str,
    ) -> BoxFuture<'a, Result<Option<Vec<u8>>, StoreError>> {
        self.inner.record.master_key(space_scope)
    }
    fn get_or_create_master_key(
        &self,
        space_scope: String,
        ciphertext: Vec<u8>,
    ) -> BoxFuture<'_, Result<Vec<u8>, StoreError>> {
        self.inner
            .record
            .get_or_create_master_key(space_scope, ciphertext)
    }
    fn has_encrypted_rows(&self) -> BoxFuture<'_, Result<bool, StoreError>> {
        self.inner.record.has_encrypted_rows()
    }
    fn legacy_import_done(&self) -> BoxFuture<'_, Result<bool, StoreError>> {
        self.inner.record.legacy_import_done()
    }
    fn get_or_create_secret(
        &self,
        name: String,
        ciphertext: Vec<u8>,
    ) -> BoxFuture<'_, Result<Vec<u8>, StoreError>> {
        self.inner.record.get_or_create_secret(name, ciphertext)
    }
    fn delete_secret(&self, name: String) -> BoxFuture<'_, Result<(), StoreError>> {
        self.inner.record.delete_secret(name)
    }
    fn delete_secrets(&self, _prefix: String) -> BoxFuture<'_, Result<(), StoreError>> {
        self.inner.record.delete_secrets(_prefix)
    }
    fn channel_connections(
        &self,
    ) -> BoxFuture<'_, Result<Vec<StoredChannelConnection>, StoreError>> {
        self.inner.record.channel_connections()
    }
    fn channel_connection(
        &self,
        id: Id,
    ) -> BoxFuture<'_, Result<Option<StoredChannelConnection>, StoreError>> {
        self.inner.record.channel_connection(id)
    }
    fn save_channel_connection(
        &self,
        connection: StoredChannelConnection,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        self.inner.record.save_channel_connection(connection)
    }
    fn delete_channel_connection(&self, id: Id) -> BoxFuture<'_, Result<(), StoreError>> {
        self.inner.record.delete_channel_connection(id)
    }
    fn claim_channel_connection<'a>(
        &'a self,
        id: Id,
        generation: i64,
        pod_id: &'a str,
        lease_us: i64,
    ) -> BoxFuture<'a, Result<bool, StoreError>> {
        self.inner
            .record
            .claim_channel_connection(id, generation, pod_id, lease_us)
    }
    fn release_channel_poll<'a>(
        &'a self,
        id: Id,
        pod_id: &'a str,
        generation: i64,
    ) -> BoxFuture<'a, Result<bool, StoreError>> {
        self.inner
            .record
            .release_channel_poll(id, pod_id, generation)
    }
    fn update_channel_cursor(
        &self,
        id: Id,
        generation: i64,
        pod_id: String,
        cursor: String,
    ) -> BoxFuture<'_, Result<bool, StoreError>> {
        self.inner
            .record
            .update_channel_cursor(id, generation, pod_id, cursor)
    }
    fn resume_channel_inbound(
        &self,
        id: Id,
        generation: i64,
        now: i64,
    ) -> BoxFuture<'_, Result<bool, StoreError>> {
        self.inner
            .record
            .resume_channel_inbound(id, generation, now)
    }
    fn update_channel_status(
        &self,
        id: Id,
        generation: i64,
        status: String,
        last_error: Option<String>,
        paused_until: Option<i64>,
    ) -> BoxFuture<'_, Result<bool, StoreError>> {
        self.inner
            .record
            .update_channel_status(id, generation, status, last_error, paused_until)
    }
    fn update_channel_settings(
        &self,
        id: Id,
        target: Option<Option<Id>>,
        sync_mode: Option<String>,
    ) -> BoxFuture<'_, Result<bool, StoreError>> {
        self.inner
            .record
            .update_channel_settings(id, target, sync_mode)
    }
    fn record_channel_inbound(
        &self,
        id: Id,
        context_token: String,
        last_inbound_at: i64,
        updated_at: i64,
    ) -> BoxFuture<'_, Result<bool, StoreError>> {
        self.inner
            .record
            .record_channel_inbound(id, context_token, last_inbound_at, updated_at)
    }
    fn channel_inbound_seen(
        &self,
        connection: Id,
        message_id: String,
    ) -> BoxFuture<'_, Result<bool, StoreError>> {
        self.inner
            .record
            .channel_inbound_seen(connection, message_id)
    }
    fn save_channel_connection_with_secret(
        &self,
        row: StoredChannelConnection,
        secret_name: String,
        sealed: Vec<u8>,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        self.inner
            .record
            .save_channel_connection_with_secret(row, secret_name, sealed)
    }
    fn delete_channel_connection_with_secret(
        &self,
        id: Id,
        secret_name: String,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        self.inner
            .record
            .delete_channel_connection_with_secret(id, secret_name)
    }
    fn channel_approval_tag(
        &self,
        connection: Id,
        approval: Id,
    ) -> BoxFuture<'_, Result<Option<String>, StoreError>> {
        self.inner.record.channel_approval_tag(connection, approval)
    }
    fn record_channel_approval_tag(
        &self,
        connection: Id,
        approval: Id,
        tag: String,
        created_at: i64,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        self.inner
            .record
            .record_channel_approval_tag(connection, approval, tag, created_at)
    }
    fn channel_approval_for_tag(
        &self,
        connection: Id,
        tag: String,
    ) -> BoxFuture<'_, Result<Option<Id>, StoreError>> {
        self.inner.record.channel_approval_for_tag(connection, tag)
    }
    fn begin_channel_inbound(
        &self,
        connection: Id,
        message_id: String,
        created_at: i64,
    ) -> BoxFuture<'_, Result<crate::store::InboundClaim, StoreError>> {
        self.inner
            .record
            .begin_channel_inbound(connection, message_id, created_at)
    }
    fn mark_channel_inbound(
        &self,
        connection: Id,
        message_id: String,
        action: String,
        created_at: i64,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        self.inner
            .record
            .mark_channel_inbound(connection, message_id, action, created_at)
    }
    fn unmark_channel_inbound(
        &self,
        connection: Id,
        message_id: String,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        self.inner
            .record
            .unmark_channel_inbound(connection, message_id)
    }
    fn delete_channel_inbound(&self, connection: Id) -> BoxFuture<'_, Result<(), StoreError>> {
        self.inner.record.delete_channel_inbound(connection)
    }
    fn channel_run_origin(&self, run: Id) -> BoxFuture<'_, Result<Option<Id>, StoreError>> {
        self.inner.record.channel_run_origin(run)
    }
    fn record_channel_run_origin(
        &self,
        run: Id,
        connection: Id,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        self.inner.record.record_channel_run_origin(run, connection)
    }
    fn delete_channel_run_origins(&self, connection: Id) -> BoxFuture<'_, Result<u64, StoreError>> {
        self.inner.record.delete_channel_run_origins(connection)
    }
    fn delete_channel_run_origin(&self, run: Id) -> BoxFuture<'_, Result<(), StoreError>> {
        self.inner.record.delete_channel_run_origin(run)
    }
    fn delete_channel_connections_for_user(
        &self,
        user: Id,
    ) -> BoxFuture<'_, Result<Vec<Id>, StoreError>> {
        self.inner.record.delete_channel_connections_for_user(user)
    }
    fn background_processes_ready(&self) -> BoxFuture<'_, Result<bool, StoreError>> {
        self.inner.record.background_processes_ready()
    }
    fn insert_background_process(
        &self,
        row: BackgroundProcessRow,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        self.inner.record.insert_background_process(row)
    }
    fn background_process(
        &self,
        computer: Id,
        session: String,
    ) -> BoxFuture<'_, Result<Option<BackgroundProcessRow>, StoreError>> {
        self.inner.record.background_process(computer, session)
    }
    fn background_processes_for_owner(
        &self,
        bot: Id,
        owner_key: String,
    ) -> BoxFuture<'_, Result<Vec<BackgroundProcessRow>, StoreError>> {
        self.inner
            .record
            .background_processes_for_owner(bot, owner_key)
    }
    fn background_processes_for_bot(
        &self,
        bot: Id,
    ) -> BoxFuture<'_, Result<Vec<BackgroundProcessRow>, StoreError>> {
        self.inner.record.background_processes_for_bot(bot)
    }
    fn background_processes_for_computer(
        &self,
        computer: Id,
    ) -> BoxFuture<'_, Result<Vec<BackgroundProcessRow>, StoreError>> {
        self.inner
            .record
            .background_processes_for_computer(computer)
    }
    fn background_processes_all(
        &self,
    ) -> BoxFuture<'_, Result<Vec<BackgroundProcessRow>, StoreError>> {
        self.inner.record.background_processes_all()
    }
    fn mark_background_process_exited(
        &self,
        computer: Id,
        session: String,
        exit_code: Option<i32>,
        exited_at: i64,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        self.inner
            .record
            .mark_background_process_exited(computer, session, exit_code, exited_at)
    }
    fn update_background_process_watch(
        &self,
        computer: Id,
        session: String,
        watch_id: Option<u64>,
        watch_idle_secs: Option<u32>,
        watch_max_secs: Option<u32>,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        self.inner.record.update_background_process_watch(
            computer,
            session,
            watch_id,
            watch_idle_secs,
            watch_max_secs,
        )
    }
    fn bump_background_process_auto_wakes(
        &self,
        computer: Id,
        session: String,
    ) -> BoxFuture<'_, Result<u32, StoreError>> {
        self.inner
            .record
            .bump_background_process_auto_wakes(computer, session)
    }
    fn clear_background_process_watch(
        &self,
        computer: Id,
        session: String,
        watch_id: u64,
    ) -> BoxFuture<'_, Result<u64, StoreError>> {
        self.inner
            .record
            .clear_background_process_watch(computer, session, watch_id)
    }
    fn reset_background_process_auto_wakes(
        &self,
        owner_key: String,
    ) -> BoxFuture<'_, Result<u64, StoreError>> {
        self.inner
            .record
            .reset_background_process_auto_wakes(owner_key)
    }
    fn delete_background_process(
        &self,
        computer: Id,
        session: String,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        self.inner
            .record
            .delete_background_process(computer, session)
    }
    fn workspace_archives_ready(&self) -> BoxFuture<'_, Result<bool, StoreError>> {
        self.inner.record.workspace_archives_ready()
    }
    fn set_workspace_archive_policy(&self, policy: WorkspaceArchivePolicy) {
        self.inner.record.set_workspace_archive_policy(policy)
    }
    fn workspace_archive_policy(&self) -> WorkspaceArchivePolicy {
        self.inner.record.workspace_archive_policy()
    }
    fn upsert_workspace_archive(
        &self,
        row: WorkspaceArchiveRow,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        self.inner.record.upsert_workspace_archive(row)
    }
    fn computer_workspace_archive(
        &self,
        computer: Id,
    ) -> BoxFuture<'_, Result<Option<WorkspaceArchiveRow>, StoreError>> {
        self.inner.record.computer_workspace_archive(computer)
    }
    fn computer_workspace_archives(
        &self,
    ) -> BoxFuture<'_, Result<Vec<WorkspaceArchiveRow>, StoreError>> {
        self.inner.record.computer_workspace_archives()
    }
    fn record_workspace_awake(
        &self,
        computer: Id,
        now: i64,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(async move { ProjectedStore::record_workspace_awake(self, computer, now).await })
    }
    fn record_computer_unassigned(
        &self,
        computer: Id,
        now: i64,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(
            async move { ProjectedStore::record_computer_unassigned(self, computer, now).await },
        )
    }
    fn clear_computer_unassigned(
        &self,
        computer: Id,
        now: i64,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(
            async move { ProjectedStore::clear_computer_unassigned(self, computer, now).await },
        )
    }
    fn record_workspace_activity(
        &self,
        computer: Id,
        now: i64,
    ) -> BoxFuture<'_, Result<bool, StoreError>> {
        Box::pin(
            async move { ProjectedStore::record_workspace_activity(self, computer, now).await },
        )
    }
    fn begin_workspace_archive(
        &self,
        computer: Id,
        now: i64,
        object_key: String,
    ) -> BoxFuture<'_, Result<Option<i64>, StoreError>> {
        Box::pin(async move {
            ProjectedStore::begin_workspace_archive(self, computer, now, &object_key).await
        })
    }
    fn defer_workspace_archive(
        &self,
        computer: Id,
        now: i64,
    ) -> BoxFuture<'_, Result<bool, StoreError>> {
        Box::pin(async move { ProjectedStore::defer_workspace_archive(self, computer, now).await })
    }
    fn complete_workspace_archive(
        &self,
        computer: Id,
        generation: i64,
        object_key: String,
        sha256: String,
        bytes: i64,
        now: i64,
    ) -> BoxFuture<'_, Result<bool, StoreError>> {
        self.inner
            .record
            .complete_workspace_archive(computer, generation, object_key, sha256, bytes, now)
    }
    fn fail_workspace_archive(
        &self,
        computer: Id,
        generation: i64,
        now: i64,
    ) -> BoxFuture<'_, Result<bool, StoreError>> {
        self.inner
            .record
            .fail_workspace_archive(computer, generation, now)
    }
    fn begin_workspace_restore(
        &self,
        computer: Id,
        now: i64,
    ) -> BoxFuture<'_, Result<bool, StoreError>> {
        self.inner.record.begin_workspace_restore(computer, now)
    }
    fn complete_workspace_restore(
        &self,
        computer: Id,
        now: i64,
    ) -> BoxFuture<'_, Result<bool, StoreError>> {
        self.inner.record.complete_workspace_restore(computer, now)
    }
    fn fail_workspace_restore(
        &self,
        computer: Id,
        bump_generation: bool,
        now: i64,
    ) -> BoxFuture<'_, Result<Option<WorkspaceArchiveRow>, StoreError>> {
        self.inner
            .record
            .fail_workspace_restore(computer, bump_generation, now)
    }
    fn delete_computer_workspace_archive(
        &self,
        computer: Id,
    ) -> BoxFuture<'_, Result<bool, StoreError>> {
        self.inner
            .record
            .delete_computer_workspace_archive(computer)
    }
    fn settle_archived_reset(
        &self,
        computer: Id,
        command: Id,
        result: serde_json::Value,
    ) -> BoxFuture<'_, Result<bool, StoreError>> {
        self.inner
            .record
            .settle_archived_reset(computer, command, result)
    }
    fn earliest_archive_due_at(
        &self,
    ) -> BoxFuture<'_, Result<Option<neha::time::Timestamp>, StoreError>> {
        self.inner.record.earliest_archive_due_at()
    }
    fn push_subscriptions(&self) -> BoxFuture<'_, Result<Vec<StoredPushSubscription>, StoreError>> {
        self.inner.record.push_subscriptions()
    }
    fn save_push_subscriptions(
        &self,
        subscriptions: Vec<StoredPushSubscription>,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        self.inner.record.save_push_subscriptions(subscriptions)
    }
    fn fail_next_push_subscription_save_for_test(&self) {
        self.inner
            .record
            .fail_next_push_subscription_save_for_test()
    }
    fn import_legacy_state(
        &self,
        secrets: Vec<StoredSecret>,
        subscriptions: Vec<StoredPushSubscription>,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        self.inner
            .record
            .import_legacy_state(secrets, subscriptions)
    }
    fn refuse_next_append_matching_for_test(&self, _prefix: String) {
        self.inner
            .record
            .refuse_next_append_matching_for_test(_prefix)
    }
    fn append(&self, request: AppendRequest) -> BoxFuture<'_, Result<AppendResult, StoreError>> {
        Box::pin(async move { ProjectedStore::append(self, request).await })
    }
    fn append_planned(
        &self,
        request: AppendRequest,
        planner: AppendPlanner,
    ) -> BoxFuture<'_, Result<PlannedAppend, StoreError>> {
        self.inner.record.append_planned(request, planner)
    }
    fn last_seq(&self) -> BoxFuture<'_, Result<Seq, StoreError>> {
        self.inner.record.last_seq()
    }
    fn projection_metadata(&self) -> BoxFuture<'_, Result<ProjectionMetadata, StoreError>> {
        self.inner.record.projection_metadata()
    }
    fn set_legacy_computer_mcp_rules_repaired_seq(
        &self,
        seq: Seq,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        self.inner
            .record
            .set_legacy_computer_mcp_rules_repaired_seq(seq)
    }
    fn runtime_projection_rebuild_supported(&self) -> bool {
        self.inner.record.runtime_projection_rebuild_supported()
    }
    fn rebuild_projections(&self) -> BoxFuture<'_, Result<(State, Seq), StoreError>> {
        self.inner.record.rebuild_projections()
    }
    fn catch_up_projections(
        &self,
        state: State,
        from_seq: Seq,
    ) -> BoxFuture<'_, Result<(State, Seq), StoreError>> {
        self.inner.record.catch_up_projections(state, from_seq)
    }
    fn prune_events(
        &self,
        retention_days: u32,
        min_keep_events: i64,
        now: neha::time::Timestamp,
    ) -> BoxFuture<'_, Result<super::PruneEventsReport, StoreError>> {
        self.inner
            .record
            .prune_events(retention_days, min_keep_events, now)
    }
    fn prune_expired_commands(
        &self,
        ttl_days: u32,
        now: neha::time::Timestamp,
    ) -> BoxFuture<'_, Result<u64, StoreError>> {
        self.inner.record.prune_expired_commands(ttl_days, now)
    }
    fn replay<'a>(
        &'a self,
        projection: &'a mut dyn Projection,
    ) -> BoxFuture<'a, Result<Seq, StoreError>> {
        self.inner.record.replay(projection)
    }
    fn command(&self, command: Id) -> BoxFuture<'_, Result<Option<CommandRecord>, StoreError>> {
        self.inner.record.command(command)
    }
    fn vault_values_for<'a>(
        &'a self,
        entries: &'a [Id],
    ) -> BoxFuture<'a, Result<HashMap<Id, StoredVaultValue>, StoreError>> {
        self.inner.record.vault_values_for(entries)
    }
    fn record_command_result(
        &self,
        command: Id,
        fingerprint: String,
        result: serde_json::Value,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        self.inner
            .record
            .record_command_result(command, fingerprint, result)
    }
    fn set_library_pin(
        &self,
        user: Id,
        scope: Id,
        item_kind: neha::surface::LibraryPinKind,
        item_id: Id,
        pinned: bool,
        pinned_at: neha::time::Timestamp,
    ) -> BoxFuture<'_, Result<bool, StoreError>> {
        self.inner
            .record
            .set_library_pin(user, scope, item_kind, item_id, pinned, pinned_at)
    }
    fn continuation(
        &self,
        run: Id,
        step: u32,
    ) -> BoxFuture<'_, Result<Option<neha::Continuation>, StoreError>> {
        self.inner.record.continuation(run, step)
    }
    fn reasoning(
        &self,
        run: Id,
        step: u32,
    ) -> BoxFuture<'_, Result<Option<StoredReasoning>, StoreError>> {
        self.inner.record.reasoning(run, step)
    }
    fn reasoning_summaries<'a>(
        &'a self,
        run: Id,
        steps: &'a [u32],
    ) -> BoxFuture<'a, Result<HashMap<u32, ReasoningSummary>, StoreError>> {
        self.inner.record.reasoning_summaries(run, steps)
    }
    fn reasoning_texts<'a>(
        &'a self,
        run: Id,
        steps: &'a [u32],
    ) -> BoxFuture<'a, Result<HashMap<u32, String>, StoreError>> {
        self.inner.record.reasoning_texts(run, steps)
    }
    fn run_metadata<'a>(
        &'a self,
        runs: &'a [Id],
    ) -> BoxFuture<'a, Result<HashMap<Id, StoredRunMetadata>, StoreError>> {
        self.inner.record.run_metadata(runs)
    }
    fn record_usage(&self, row: UsageRecordRow) -> BoxFuture<'_, Result<(), StoreError>> {
        self.inner.record.record_usage(row)
    }
    fn usage_records(
        &self,
        acting_user: Option<Id>,
        since_micros: Option<i64>,
        exclude_personal: bool,
    ) -> BoxFuture<'_, Result<Vec<UsageRecordRow>, StoreError>> {
        self.inner
            .record
            .usage_records(acting_user, since_micros, exclude_personal)
    }
    fn usage_summary_aggregates(
        &self,
        query: crate::billing::UsageSummaryQuery,
    ) -> BoxFuture<'_, Result<crate::billing::UsageSummaryAggregates, StoreError>> {
        self.inner.record.usage_summary_aggregates(query)
    }
    fn member_month_space_spend(
        &self,
        user: Id,
        month_key: String,
    ) -> BoxFuture<'_, Result<u64, StoreError>> {
        self.inner.record.member_month_space_spend(user, month_key)
    }
    fn all_members_month_space_spend(
        &self,
        month_key: String,
    ) -> BoxFuture<'_, Result<HashMap<Id, u64>, StoreError>> {
        self.inner.record.all_members_month_space_spend(month_key)
    }
    fn compute_totals_by_member(
        &self,
        since: Option<i64>,
    ) -> BoxFuture<'_, Result<HashMap<Id, crate::billing::MemberComputeTotals>, StoreError>> {
        self.inner.record.compute_totals_by_member(since)
    }
    fn run_costs(
        &self,
        runs: Vec<Id>,
    ) -> BoxFuture<'_, Result<HashMap<Id, RunCostTotals>, StoreError>> {
        self.inner.record.run_costs(runs)
    }
    fn bot_usage_costs(
        &self,
        acting_user: Id,
        bot: Option<Id>,
        now_micros: i64,
    ) -> BoxFuture<'_, Result<HashMap<Id, BotCostTotals>, StoreError>> {
        self.inner
            .record
            .bot_usage_costs(acting_user, bot, now_micros)
    }
    fn quota_policy(&self) -> BoxFuture<'_, Result<StoredQuotaPolicy, StoreError>> {
        self.inner.record.quota_policy()
    }
    fn set_quota_policy(
        &self,
        _policy: StoredQuotaPolicy,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        self.inner.record.set_quota_policy(_policy)
    }
    fn set_quota_policy_with_command(
        &self,
        write: QuotaPolicyWrite,
        command: Id,
        fingerprint: String,
        result: serde_json::Value,
    ) -> BoxFuture<'_, Result<Option<CommandRecord>, StoreError>> {
        self.inner
            .record
            .set_quota_policy_with_command(write, command, fingerprint, result)
    }
    fn member_quotas(&self) -> BoxFuture<'_, Result<Vec<StoredMemberQuota>, StoreError>> {
        self.inner.record.member_quotas()
    }
    fn set_member_quota(&self, _quota: StoredMemberQuota) -> BoxFuture<'_, Result<(), StoreError>> {
        self.inner.record.set_member_quota(_quota)
    }
    fn delete_member_quota(&self, _user: Id) -> BoxFuture<'_, Result<(), StoreError>> {
        self.inner.record.delete_member_quota(_user)
    }
    fn set_member_quota_with_command(
        &self,
        write: MemberQuotaWrite,
        command: Id,
        fingerprint: String,
        result: serde_json::Value,
    ) -> BoxFuture<'_, Result<Option<CommandRecord>, StoreError>> {
        self.inner
            .record
            .set_member_quota_with_command(write, command, fingerprint, result)
    }
    fn unsynced_deployment_usage(&self) -> BoxFuture<'_, Result<Vec<UsageRecordRow>, StoreError>> {
        self.inner.record.unsynced_deployment_usage()
    }
    fn unsynced_deployment_pending(&self) -> BoxFuture<'_, Result<bool, StoreError>> {
        self.inner.record.unsynced_deployment_pending()
    }
    fn unsynced_deployment_spend_micro_usd(&self) -> BoxFuture<'_, Result<u64, StoreError>> {
        self.inner.record.unsynced_deployment_spend_micro_usd()
    }
    fn mark_deployment_usage_synced(&self, id: Id) -> BoxFuture<'_, Result<(), StoreError>> {
        self.inner.record.mark_deployment_usage_synced(id)
    }
    fn record_compute_usage(
        &self,
        row: ComputeUsageRecordRow,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        self.inner.record.record_compute_usage(row)
    }
    fn compute_usage_records(
        &self,
        since: Option<i64>,
        owner: Option<Id>,
    ) -> BoxFuture<'_, Result<Vec<ComputeUsageRecordRow>, StoreError>> {
        self.inner.record.compute_usage_records(since, owner)
    }
    fn unsynced_compute_usage(
        &self,
    ) -> BoxFuture<'_, Result<Vec<ComputeUsageRecordRow>, StoreError>> {
        self.inner.record.unsynced_compute_usage()
    }
    fn mark_compute_usage_synced(&self, id: Id) -> BoxFuture<'_, Result<(), StoreError>> {
        self.inner.record.mark_compute_usage_synced(id)
    }
    fn claim_command(
        &self,
        command: Id,
        fingerprint: String,
    ) -> BoxFuture<'_, Result<Option<CommandRecord>, StoreError>> {
        self.inner.record.claim_command(command, fingerprint)
    }
    fn settle_command(
        &self,
        command: Id,
        result: serde_json::Value,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        self.inner.record.settle_command(command, result)
    }
    fn invalidate_restored_credentials(&self) -> BoxFuture<'_, Result<(), StoreError>> {
        self.inner.record.invalidate_restored_credentials()
    }
    fn refuse_next_append_before_commit_for_test(&self, _prefix: String) {
        self.inner
            .record
            .refuse_next_append_before_commit_for_test(_prefix)
    }
    fn enforce_projection_marker_guard_for_test(&self) {
        self.inner.record.enforce_projection_marker_guard_for_test()
    }
    fn set_min_reader_version(&self, _version: i64) -> BoxFuture<'_, Result<(), StoreError>> {
        self.inner.record.set_min_reader_version(_version)
    }
    fn record_bytes(&self) -> BoxFuture<'_, Result<Option<u64>, StoreError>> {
        self.inner.record.record_bytes()
    }
    fn close(&self) -> BoxFuture<'_, Result<(), StoreError>> {
        self.inner.record.close()
    }
    fn close_without_checkpoint(&self) -> BoxFuture<'_, Result<(), StoreError>> {
        self.inner.record.close_without_checkpoint()
    }
    fn close_projected<'a>(
        &'a self,
        _seq: Seq,
        _next_wakeup_at: Option<neha::time::Timestamp>,
    ) -> BoxFuture<'a, Result<(), StoreError>> {
        self.inner.record.close_projected(_seq, _next_wakeup_at)
    }
    fn close_projected_releasing_lease<'a>(
        &'a self,
        seq: Seq,
        next_wakeup_at: Option<neha::time::Timestamp>,
    ) -> BoxFuture<'a, Result<(), StoreError>> {
        self.inner
            .record
            .close_projected_releasing_lease(seq, next_wakeup_at)
    }
    fn settle_handoff(&self, _now: neha::time::Timestamp) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(async move {
            self.drain().await;
            self.inner.record.settle_handoff(_now).await
        })
    }
    fn release(&self) -> BoxFuture<'_, Result<(), StoreError>> {
        self.inner.record.release()
    }
    fn set_next_wakeup_for_test(
        &self,
        _at: Option<neha::time::Timestamp>,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        self.inner.record.set_next_wakeup_for_test(_at)
    }
    fn set_wakeup_context(&self, _context: Option<WakeupContext>) {
        self.inner.record.set_wakeup_context(_context)
    }
    fn refresh_wakeup(&self) -> BoxFuture<'_, Result<(), StoreError>> {
        self.inner.record.refresh_wakeup()
    }
    fn simulate_crash_for_test(&self) -> BoxFuture<'_, ()> {
        self.inner.record.simulate_crash_for_test()
    }
}

impl Deref for ProjectedStore {
    type Target = dyn RecordBackend;

    fn deref(&self) -> &Self::Target {
        self.inner.record.as_ref()
    }
}
