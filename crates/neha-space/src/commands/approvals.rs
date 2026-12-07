//! The Approval, ControlRequest, and Rule commands.
//!
//! An answer to an Approval or a Control request, and the lasting rules a
//! User writes or removes. The Run execution's approval-card helpers stay in
//! the parent module because a run builds the same cards without a command.

use neha::id::Id;
use neha::record::{ApprovalReason, ApprovalRuleEffect, Author, EventDraft, EventKind, GroupRole};
use serde_json::{Value, json};

use crate::approvals::{
    persistable_grant_for, recorded_derived_rule, rule_covers_for, screen_answer_rules,
};
use crate::computer_link::AccessCapabilities;
use crate::conversation::drafts::MessageDraft;
use crate::identity::Account;
use crate::server::{ApiError, control_change_draft, notify_control_change};
use crate::state::{RunStatus, State};

use super::{
    CommandContext, CommandEnvelope, Outcome, append, can_use_bot_or_not_found, grants_with_for,
    json_error, known_usage, offered_tools, recorded_outcome, replay_owned, store_error,
};
#[cfg(any(test, feature = "test-support"))]
use super::{pause_release_before_resume, pause_withdraw_before_answer};

mod decide;
mod list;

pub(super) use decide::approval_decide;
pub(super) use list::approval_cards_in;

mod control_request;
mod rules;

pub(crate) use control_request::claim_control_request_drafts;
pub(super) use control_request::{control_release, control_request_decide};
pub(super) use rules::{RuleInput, rule_add, rule_remove};
