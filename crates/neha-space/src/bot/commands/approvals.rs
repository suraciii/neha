//! The Approval, Takeover, and Rule commands.
//!
//! An answer to an Approval or a takeover request, and the lasting rules a
//! User writes or removes. The Run execution's approval-card helpers stay in
//! the parent module because a run builds the same cards without a command.

use neha::id::Id;
use neha::record::{ApprovalReason, Author, EventDraft, EventKind, GroupRole, RuleEffect};
use serde_json::{Value, json};

use crate::bot::approval::{
    persistable_grant_for, recorded_derived_rule, rule_covers_for, screen_answer_rules,
};
use crate::computer_link::AccessCapabilities;
use crate::conversation::drafts::MessageDraft;
use crate::identity::Account;
use crate::server::{ApiError, control_change_draft, notify_control_change};
use crate::state::{RunStatus, State};

use crate::bot::commands::runs::offered_tools;
use crate::commands::{
    CommandContext, CommandEnvelope, Outcome, append, can_use_bot_or_not_found, grants_with_for,
    json_error, recorded_outcome, replay_owned, store_error,
};
#[cfg(any(test, feature = "test-support"))]
use crate::commands::{pause_release_before_resume, pause_withdraw_before_answer};

mod decide;
mod list;

pub(crate) use decide::approval_decide;
pub(crate) use list::approval_cards_in;

mod rules;
mod takeover;

pub(crate) use rules::{RuleInput, rule_add, rule_remove};
pub(crate) use takeover::claim_takeover_drafts;
pub(crate) use takeover::{control_release, takeover_decide};
