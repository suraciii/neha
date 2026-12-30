//! The Approval, Takeover, and Rule commands.
//!
//! An answer to an Approval or a takeover request, and the lasting rules a
//! User writes or removes. The Run execution's approval-card helpers stay in
//! the parent module because a run builds the same cards without a command.

use neha::id::Id;
use neha::record::{ApprovalReason, Author, EventDraft, EventKind, RuleEffect};
use serde_json::{Value, json};

use crate::computer_link::AccessCapabilities;
use crate::error::ApiError;
use crate::identity::Account;
use neha_bot::approval::{
    DerivedRule, persistable_grant_for, recorded_derived_rule, screen_answer_rules,
};
use neha_record::state::{RunStatus, State, StateAccess};

use crate::commands::mcp_discovery::offered_tools;
use crate::commands::{
    ApprovalsEnv, CommandEnvelope, Outcome, append, can_use_bot_or_not_found, grants_with_for,
    json_error, read, recorded_outcome, replay_owned, store_error,
};
use neha_record::state::RuleView;

mod decide;
mod list;

pub(crate) use decide::approval_decide;
#[cfg(test)]
pub(crate) use list::approval_cards_in;
pub(crate) use list::approval_list_command;

mod rules;

pub(crate) use rules::{RuleInput, rule_add, rule_list_command, rule_remove};
