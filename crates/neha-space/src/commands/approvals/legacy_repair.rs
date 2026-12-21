//! One-time startup repair for pre-upgrade serverless Allow rules derived from
//! legacy Computer MCP approval cards.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use neha::id::Id;
use neha::record::{ApprovalDecided, ApprovalScope, Author, EventDraft, EventKind, RuleEffect};
use neha::seq::Seq;
use neha_record::state::{ApprovalView, RuleView};
use neha_record::store::{AppendRequest, ProjectedStore, RecordBackend, StoreError};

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
        || !neha_record::state::approvals::is_legacy_computer_mcp_card(approval)
    {
        return None;
    }
    let shape = legacy_rule_shape(approval)?;
    let server = neha_record::state::approvals::legacy_computer_mcp_server(approval)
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

/// Repairs or neutralizes pre-upgrade serverless Allow rules that provably
/// came from a decided legacy Computer MCP card.
///
/// Uses the watermark captured during [`ProjectedStore::open`] (zero extra
/// `projection_metadata()` query). One query on the never-pruned `approvals`
/// table is the O(1) guard. A Space with no old Computer MCP card never reads
/// rule history or touches its rules. Rules that do not match any decided
/// card's old derivation shape are also skipped before any history read.
///
/// - With readable history (`ApprovalDecided.rule`) and a resolved old card
///   server, the old rule is replaced by an exact synthetic-server rule
///   (`RuleRemoved` + `RuleAdded`).
/// - When the server cannot be recovered from a malformed legacy summary, or
///   when history was pruned and the rule's shape matches a decided legacy
///   card, provenance cannot safely establish a server. The rule is removed
///   through a real `RuleRemoved` event (fail-closed) instead of being guessed
///   into a synthetic MCP grant.
///
/// This fail-closed choice may remove a manual serverless rule whose shape and
/// owner match a pruned legacy card; the User can allow the action again to
/// write a fresh rule. Without a matching decided card, manual and built-in
/// rules stay untouched. Repairs and removals commit as ordinary events so the
/// in-memory State and SQL `approval_rules` projection stay one record.
pub(crate) async fn repair_legacy_serverless_rules(
    store: &ProjectedStore,
) -> Result<(), StoreError> {
    // A completed pass covered every rule that existed at that cursor. Any
    // later rule was written by this version (or after the fix), so a present
    // watermark skips the whole scan and approvals query instead of
    // re-evaluating old manual rules whose history may since be pruned.
    if store.legacy_computer_mcp_rules_repaired_seq().is_some() {
        return Ok(());
    }
    let last_seq = store.seq();
    // When no candidate rule needs attribution, skip the approvals query.
    let snapshot_candidates: Vec<RuleView> = {
        let shared = store.shared_state();
        let state = shared
            .read()
            .map_err(|_| StoreError::FatalProjection("the Space state is locked".to_owned()))?;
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
        store
            .set_legacy_computer_mcp_rules_repaired_seq(last_seq)
            .await?;
        return Ok(());
    }
    let record = store.record();
    let legacy_approvals = record.reader().legacy_computer_mcp_approvals().await?;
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
    let legacy_keys: HashSet<LegacyRuleMatchKey> = legacy_earliest.keys().cloned().collect();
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
        match legacy_rule_provenance(&record, rule, &legacy_by_approval).await {
            LegacyRuleProvenance::Exact(index) => {
                let card = &legacy_cards[index];
                if rule_matches_legacy_card(rule, card) {
                    if let Some(repair) = LegacyRuleRepair::new(rule, card) {
                        repairs.push(repair);
                    } else {
                        removals.push(LegacyRuleRemoval::new(rule));
                    }
                } else {
                    // The exact decision proves this rule came from a legacy
                    // Computer MCP card, but not in a shape we can safely turn
                    // into a server grant. Fail closed.
                    removals.push(LegacyRuleRemoval::new(rule));
                }
            }
            LegacyRuleProvenance::Pruned => {
                // The pre-filter proved this shape matches a decided legacy
                // card. Only a card written before the rule can have derived
                // it; pruned history cannot distinguish the old buggy rule from
                // a same-shape manual one, so never grant an MCP server:
                // remove only.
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
        let result = store
            .append(AppendRequest::new(Id::new(), fingerprint, events))
            .await?;
        completed_seq = result.last_seq;
    }
    if !unreadable {
        store
            .set_legacy_computer_mcp_rules_repaired_seq(completed_seq)
            .await?;
    }
    Ok(())
}
