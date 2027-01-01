//! Strict persisted payloads for the `task_list` and `task_detail` Task Status
//! Cards, plus the shared validation rules for their evidence links and text.
//!
//! Both payloads are bare Cards (`input` only) and refuse unknown fields,
//! explicit `null`, control characters, zero-width/bidi characters, and unsafe
//! links. The read-time projection that overlays live Task state lives on
//! `MessageView.task_status` and is never persisted.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::entity_ref::parse_entity_uri;
use crate::id::Id;
use crate::record::{EventDataError, TaskState, validate_task_title};

use super::card::{is_unprintable_character, reject_card_nulls};

/// The kind of Card that lists several Tasks or Threads.
pub const TASK_LIST_CARD_KIND: &str = "task_list";

/// The kind of Card that summarizes one bound Task inside its own Thread.
pub const TASK_DETAIL_CARD_KIND: &str = "task_detail";

/// The fewest entries a `task_list` Card carries when written.
pub const MIN_TASK_LIST_ITEMS: usize = 2;

/// The most entries a `task_list` Card carries.
pub const MAX_TASK_LIST_ITEMS: usize = 20;

/// The longest heading a `task_list` Card carries, in characters.
pub const MAX_TASK_LIST_TITLE_CHARS: usize = 60;

/// The longest one-line status note a `task_list` item carries, in characters.
pub const MAX_TASK_STATUS_NOTE_CHARS: usize = 80;

fn is_false(value: &bool) -> bool {
    !*value
}

/// The largest total a truncated `task_list` Card reports.
pub const MAX_TASK_LIST_TOTAL_COUNT: u32 = 10_000;

/// The most completed facts a `task_detail` Card carries.
pub const MAX_TASK_DETAIL_COMPLETED: usize = 8;

/// The most next steps a `task_detail` Card carries.
pub const MAX_TASK_DETAIL_NEXT_STEPS: usize = 2;

/// The longest one completed fact or next step, in characters.
pub const MAX_TASK_DETAIL_ITEM_CHARS: usize = 50;

/// The longest failure reason a `task_detail` Card carries, in characters.
pub const MAX_TASK_DETAIL_FAILURE_REASON_CHARS: usize = 80;

/// The longest evidence link label, in characters.
pub const MAX_TASK_DETAIL_LINK_LABEL_CHARS: usize = 24;

/// The longest evidence link URL, in characters.
pub const MAX_TASK_DETAIL_LINK_URL_CHARS: usize = 2048;

/// The most detail Cards a Task can carry? No, one. Kept private.
/// Whether an entry of a `task_list` Card names a Task or a plain Thread.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskListCardItemKind {
    /// A tracked Board/Group Task.
    Task,
    /// A plain Thread without a bound Task.
    Thread,
}

/// One Task or Thread row of a `task_list` Card.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "Value")]
pub struct TaskListCardItem {
    /// Whether the item names a Task or a plain Thread.
    pub kind: TaskListCardItemKind,
    /// The Task, present only for `kind == "task"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task: Option<Id>,
    /// The Group or Board holding the target.
    pub group: Id,
    /// The target Thread.
    pub thread: Id,
    /// The readable snapshot title.
    pub title: String,
    /// The Task state snapshot, present only for `kind == "task"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<TaskState>,
    /// An optional one-line Bot note.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// The Task state when the note was written, present only with a Task note.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note_state: Option<TaskState>,
}

impl TaskListCardItem {
    /// Parses one strict `task_list` item.
    pub fn from_json_value(value: &Value) -> Result<Self, EventDataError> {
        Self::try_from(value.clone())
    }

    /// Checks the item's kind-dependent fields and bounds.
    pub fn validate(&self) -> Result<(), EventDataError> {
        match self.kind {
            TaskListCardItemKind::Task => {
                if self.task.is_none() {
                    return Err(EventDataError::Data(
                        "a task_list task item must name its task".to_owned(),
                    ));
                }
                if self.state.is_none() {
                    return Err(EventDataError::Data(
                        "a task_list task item must name its state".to_owned(),
                    ));
                }
                check_strict_text(
                    &self.title,
                    crate::record::MAX_TASK_TITLE_CHARS,
                    "a task_list item title",
                )?;
                validate_task_title(Some(&self.title), false)?;
                if self.note.is_some() != self.note_state.is_some() {
                    return Err(EventDataError::Data(
                        "a task_list task note and note_state appear together".to_owned(),
                    ));
                }
            }
            TaskListCardItemKind::Thread => {
                if self.task.is_some() || self.state.is_some() || self.note_state.is_some() {
                    return Err(EventDataError::Data(
                        "a task_list thread item carries only its thread, title, and optional note"
                            .to_owned(),
                    ));
                }
                check_strict_text(
                    &self.title,
                    crate::record::MAX_TASK_TITLE_CHARS,
                    "a task_list item title",
                )?;
            }
        }
        if let Some(note) = &self.note {
            check_strict_text(note, MAX_TASK_STATUS_NOTE_CHARS, "a task_list note")?;
        }
        Ok(())
    }
}

impl TryFrom<Value> for TaskListCardItem {
    type Error = EventDataError;

    fn try_from(value: Value) -> Result<Self, Self::Error> {
        reject_card_nulls(&value, "a task_list item")?;
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Raw {
            kind: TaskListCardItemKind,
            #[serde(default)]
            task: Option<Id>,
            group: Id,
            thread: Id,
            title: String,
            #[serde(default)]
            state: Option<TaskState>,
            #[serde(default)]
            note: Option<String>,
            #[serde(default)]
            note_state: Option<TaskState>,
        }
        let raw: Raw = serde_json::from_value(value).map_err(|error| {
            EventDataError::Data(format!("invalid task_list Card item: {error}"))
        })?;
        let item = Self {
            kind: raw.kind,
            task: raw.task,
            group: raw.group,
            thread: raw.thread,
            title: raw.title,
            state: raw.state,
            note: raw.note,
            note_state: raw.note_state,
        };
        item.validate()?;
        Ok(item)
    }
}

/// The strict input of a `task_list` Card.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "Value")]
pub struct TaskListCardInput {
    /// The Card's one-line heading.
    pub title: String,
    /// The readable items, in the order the writer named them.
    pub items: Vec<TaskListCardItem>,
    /// Whether the client keeps the given order instead of urgency order.
    #[serde(default)]
    pub preserve_order: bool,
    /// The true total when `items` is truncated, at most 20 items are stored.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_count: Option<u32>,
    /// Whether the client shows a compact summary count bar above the list.
    #[serde(default, skip_serializing_if = "is_false")]
    pub summary_bar: bool,
}

impl TaskListCardInput {
    /// Parses the strict JSON input of a `task_list` Card.
    pub fn from_json_value(value: &Value) -> Result<Self, EventDataError> {
        Self::try_from(value.clone())
    }

    /// Checks the heading, item count, uniqueness, and truncation total.
    pub fn validate(&self) -> Result<(), EventDataError> {
        check_strict_text(&self.title, MAX_TASK_LIST_TITLE_CHARS, "a task_list title")?;
        if !(MIN_TASK_LIST_ITEMS..=MAX_TASK_LIST_ITEMS).contains(&self.items.len()) {
            return Err(EventDataError::Data(format!(
                "a task_list Card carries {MIN_TASK_LIST_ITEMS} to {MAX_TASK_LIST_ITEMS} items"
            )));
        }
        let mut seen = std::collections::HashSet::with_capacity(self.items.len());
        for item in &self.items {
            item.validate()?;
            let key = match item.kind {
                TaskListCardItemKind::Task => (0u8, item.task.expect("validated task")),
                TaskListCardItemKind::Thread => (1u8, item.thread),
            };
            if !seen.insert(key) {
                return Err(EventDataError::Data(
                    "a task_list Card names each item once".to_owned(),
                ));
            }
        }
        if let Some(total) = self.total_count
            && (total <= self.items.len() as u32 || total > MAX_TASK_LIST_TOTAL_COUNT)
        {
            return Err(EventDataError::Data(format!(
                "a task_list total_count must exceed its items and be at most {MAX_TASK_LIST_TOTAL_COUNT}"
            )));
        }
        Ok(())
    }
}

impl TryFrom<Value> for TaskListCardInput {
    type Error = EventDataError;

    fn try_from(value: Value) -> Result<Self, Self::Error> {
        reject_card_nulls(&value, "a task_list Card")?;
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Raw {
            title: String,
            items: Vec<TaskListCardItem>,
            #[serde(default)]
            preserve_order: bool,
            #[serde(default)]
            total_count: Option<u32>,
            #[serde(default)]
            summary_bar: bool,
        }
        let raw: Raw = serde_json::from_value(value)
            .map_err(|error| EventDataError::Data(format!("invalid task_list Card: {error}")))?;
        let input = Self {
            title: raw.title,
            items: raw.items,
            preserve_order: raw.preserve_order,
            total_count: raw.total_count,
            summary_bar: raw.summary_bar,
        };
        input.validate()?;
        Ok(input)
    }
}

/// Who owns one next step of a `task_detail` Card.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskDetailNextStepOwner {
    /// The User decides or acts.
    User,
    /// The Bot keeps working; carries no evidence link.
    Bot,
    /// An external party or system must move first.
    External,
}

/// One evidence or decision link on a `task_detail` Card.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "Value")]
pub struct TaskDetailLink {
    /// The short underlined label.
    pub label: String,
    /// A safe `https://`/loopback URL or a `neha:<kind>/<uuidv7>` entity URI.
    pub url: String,
}

impl TaskDetailLink {
    /// Parses one strict evidence link.
    pub fn from_json_value(value: &Value) -> Result<Self, EventDataError> {
        Self::try_from(value.clone())
    }

    /// Checks the label and URL.
    pub fn validate(&self) -> Result<(), EventDataError> {
        check_strict_text(
            &self.label,
            MAX_TASK_DETAIL_LINK_LABEL_CHARS,
            "a task_detail link label",
        )?;
        let label = self.label.trim();
        if label
            .as_bytes()
            .get(..5)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case(b"neha:"))
            || looks_like_bare_uuid(label)
        {
            return Err(EventDataError::Data(
                "a task_detail link label must be a readable label, not a UUID or neha: URI"
                    .to_owned(),
            ));
        }
        validate_task_status_link_url(&self.url)
    }
}

impl TryFrom<Value> for TaskDetailLink {
    type Error = EventDataError;

    fn try_from(value: Value) -> Result<Self, Self::Error> {
        reject_card_nulls(&value, "a task_detail link")?;
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Raw {
            label: String,
            url: String,
        }
        let raw: Raw = serde_json::from_value(value)
            .map_err(|error| EventDataError::Data(format!("invalid task_detail link: {error}")))?;
        let link = Self {
            label: raw.label,
            url: raw.url,
        };
        link.validate()?;
        Ok(link)
    }
}

/// One delivered fact of a `task_detail` Card.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "Value")]
pub struct TaskDetailCompletedItem {
    /// The short delivered fact.
    pub text: String,
    /// Optional evidence link.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link: Option<TaskDetailLink>,
}

impl TaskDetailCompletedItem {
    /// Parses one strict completed item.
    pub fn from_json_value(value: &Value) -> Result<Self, EventDataError> {
        Self::try_from(value.clone())
    }

    /// Checks the text and optional link.
    pub fn validate(&self) -> Result<(), EventDataError> {
        check_strict_text(
            &self.text,
            MAX_TASK_DETAIL_ITEM_CHARS,
            "a task_detail completed item",
        )?;
        if let Some(link) = &self.link {
            link.validate()?;
        }
        Ok(())
    }
}

impl TryFrom<Value> for TaskDetailCompletedItem {
    type Error = EventDataError;

    fn try_from(value: Value) -> Result<Self, Self::Error> {
        reject_card_nulls(&value, "a task_detail completed item")?;
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Raw {
            text: String,
            #[serde(default)]
            link: Option<TaskDetailLink>,
        }
        let raw: Raw = serde_json::from_value(value).map_err(|error| {
            EventDataError::Data(format!("invalid task_detail completed item: {error}"))
        })?;
        let item = Self {
            text: raw.text,
            link: raw.link,
        };
        item.validate()?;
        Ok(item)
    }
}

/// One next step of a `task_detail` Card.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "Value")]
pub struct TaskDetailNextStep {
    /// Who owns the step.
    pub owner: TaskDetailNextStepOwner,
    /// The short next-step text.
    pub text: String,
    /// Optional evidence link; never carried by a Bot-owned step.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link: Option<TaskDetailLink>,
}

impl TaskDetailNextStep {
    /// Parses one strict next step.
    pub fn from_json_value(value: &Value) -> Result<Self, EventDataError> {
        Self::try_from(value.clone())
    }

    /// Checks the owner, text, and link rules.
    pub fn validate(&self) -> Result<(), EventDataError> {
        check_strict_text(
            &self.text,
            MAX_TASK_DETAIL_ITEM_CHARS,
            "a task_detail next step",
        )?;
        if self.owner == TaskDetailNextStepOwner::Bot && self.link.is_some() {
            return Err(EventDataError::Data(
                "a task_detail Bot next step carries no link".to_owned(),
            ));
        }
        if let Some(link) = &self.link {
            link.validate()?;
        }
        Ok(())
    }
}

impl TryFrom<Value> for TaskDetailNextStep {
    type Error = EventDataError;

    fn try_from(value: Value) -> Result<Self, Self::Error> {
        reject_card_nulls(&value, "a task_detail next step")?;
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Raw {
            owner: TaskDetailNextStepOwner,
            text: String,
            #[serde(default)]
            link: Option<TaskDetailLink>,
        }
        let raw: Raw = serde_json::from_value(value).map_err(|error| {
            EventDataError::Data(format!("invalid task_detail next step: {error}"))
        })?;
        let step = Self {
            owner: raw.owner,
            text: raw.text,
            link: raw.link,
        };
        step.validate()?;
        Ok(step)
    }
}

/// The failure reason and troubleshooting link of a failed Task.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "Value")]
pub struct TaskDetailFailure {
    /// One-line root cause.
    pub reason: String,
    /// Optional troubleshooting evidence link.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link: Option<TaskDetailLink>,
}

impl TaskDetailFailure {
    /// Parses one strict failure block.
    pub fn from_json_value(value: &Value) -> Result<Self, EventDataError> {
        Self::try_from(value.clone())
    }

    /// Checks the reason and optional link.
    pub fn validate(&self) -> Result<(), EventDataError> {
        check_strict_text(
            &self.reason,
            MAX_TASK_DETAIL_FAILURE_REASON_CHARS,
            "a task_detail failure reason",
        )?;
        if let Some(link) = &self.link {
            link.validate()?;
        }
        Ok(())
    }
}

impl TryFrom<Value> for TaskDetailFailure {
    type Error = EventDataError;

    fn try_from(value: Value) -> Result<Self, Self::Error> {
        reject_card_nulls(&value, "a task_detail failure")?;
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Raw {
            reason: String,
            #[serde(default)]
            link: Option<TaskDetailLink>,
        }
        let raw: Raw = serde_json::from_value(value).map_err(|error| {
            EventDataError::Data(format!("invalid task_detail failure: {error}"))
        })?;
        let failure = Self {
            reason: raw.reason,
            link: raw.link,
        };
        failure.validate()?;
        Ok(failure)
    }
}

/// The strict input of a `task_detail` Card.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "Value")]
pub struct TaskDetailCardInput {
    /// The bound Task.
    pub task: Id,
    /// Its Group or Board.
    pub group: Id,
    /// Its Thread.
    pub thread: Id,
    /// The state snapshot when the Card was written.
    pub state: TaskState,
    /// The delivered facts.
    #[serde(default)]
    pub completed: Vec<TaskDetailCompletedItem>,
    /// The next steps.
    #[serde(default)]
    pub next_steps: Vec<TaskDetailNextStep>,
    /// The failure block, present for a failed Task.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure: Option<TaskDetailFailure>,
}

impl TaskDetailCardInput {
    /// Parses the strict JSON input of a `task_detail` Card.
    pub fn from_json_value(value: &Value) -> Result<Self, EventDataError> {
        Self::try_from(value.clone())
    }

    /// Checks the state closed set, bounds, and state-dependent constraints.
    pub fn validate(&self) -> Result<(), EventDataError> {
        if !matches!(
            self.state,
            TaskState::InProgress
                | TaskState::Claimed
                | TaskState::Blocked
                | TaskState::Failed
                | TaskState::Completed
        ) {
            return Err(EventDataError::Data(
                "a task_detail Card records only in_progress, claimed, blocked, failed, or completed"
                    .to_owned(),
            ));
        }
        if self.completed.len() > MAX_TASK_DETAIL_COMPLETED {
            return Err(EventDataError::Data(format!(
                "a task_detail Card carries at most {MAX_TASK_DETAIL_COMPLETED} completed items"
            )));
        }
        if self.next_steps.len() > MAX_TASK_DETAIL_NEXT_STEPS {
            return Err(EventDataError::Data(format!(
                "a task_detail Card carries at most {MAX_TASK_DETAIL_NEXT_STEPS} next steps"
            )));
        }
        for item in &self.completed {
            item.validate()?;
        }
        for step in &self.next_steps {
            step.validate()?;
        }
        if let Some(failure) = &self.failure {
            failure.validate()?;
        }
        if self.completed.len() + self.next_steps.len() < 2 && self.failure.is_none() {
            return Err(EventDataError::Data(
                "a task_detail Card names at least two facts or a failure reason".to_owned(),
            ));
        }
        match self.state {
            TaskState::Completed => {
                if !self.next_steps.is_empty() || self.failure.is_some() {
                    return Err(EventDataError::Data(
                        "a completed task_detail Card carries no next steps or failure".to_owned(),
                    ));
                }
            }
            TaskState::Failed => {
                if self.failure.is_none() {
                    return Err(EventDataError::Data(
                        "a failed task_detail Card must name its failure reason".to_owned(),
                    ));
                }
            }
            TaskState::Blocked
                if self
                    .next_steps
                    .iter()
                    .any(|step| step.owner == TaskDetailNextStepOwner::Bot) =>
            {
                return Err(EventDataError::Data(
                    "a blocked task_detail Card cannot carry a Bot next step".to_owned(),
                ));
            }
            _ => {}
        }
        Ok(())
    }
}

impl TryFrom<Value> for TaskDetailCardInput {
    type Error = EventDataError;

    fn try_from(value: Value) -> Result<Self, Self::Error> {
        reject_card_nulls(&value, "a task_detail Card")?;
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Raw {
            task: Id,
            group: Id,
            thread: Id,
            state: TaskState,
            #[serde(default)]
            completed: Vec<TaskDetailCompletedItem>,
            #[serde(default)]
            next_steps: Vec<TaskDetailNextStep>,
            #[serde(default)]
            failure: Option<TaskDetailFailure>,
        }
        let raw: Raw = serde_json::from_value(value)
            .map_err(|error| EventDataError::Data(format!("invalid task_detail Card: {error}")))?;
        let input = Self {
            task: raw.task,
            group: raw.group,
            thread: raw.thread,
            state: raw.state,
            completed: raw.completed,
            next_steps: raw.next_steps,
            failure: raw.failure,
        };
        input.validate()?;
        Ok(input)
    }
}

/// Checks a non-blank strict Card text of at most `max_chars` characters
/// without control, zero-width, bidi, or line-separator characters.
pub fn check_strict_text(value: &str, max_chars: usize, what: &str) -> Result<(), EventDataError> {
    let trimmed = value.trim();
    if trimmed.is_empty()
        || value.chars().count() > max_chars
        || value.chars().any(is_unprintable_character)
    {
        return Err(EventDataError::Data(format!(
            "{what} must be 1 to {max_chars} printable characters without control or invisible characters"
        )));
    }
    Ok(())
}

/// Validates one `task_detail` evidence link URL.
///
/// Only `neha:<kind>/<uuidv7>` internal entity URIs (the closed seven-kind
/// set, never `neha://`) and safe `https://` URLs (or loopback `http://` on
/// `localhost`, `127.0.0.1`, or `[::1]`) are accepted. Credentials, control,
/// bidi, and whitespace characters are refused.
pub fn validate_task_status_link_url(raw: &str) -> Result<(), EventDataError> {
    let invalid = || {
        EventDataError::Data(
            "a task_detail link URL must be a neha:<kind>/<uuidv7> entity URI, a safe https link, or a loopback http link"
                .to_owned(),
        )
    };
    if raw.is_empty()
        || raw.chars().count() > MAX_TASK_DETAIL_LINK_URL_CHARS
        || raw
            .chars()
            .any(|character| is_unprintable_character(character) || character.is_whitespace())
    {
        return Err(invalid());
    }
    if raw.starts_with("neha:") {
        return parse_entity_uri(raw).map(|_| ()).ok_or_else(invalid);
    }
    let bytes = raw.as_bytes();
    let https = bytes
        .get(..8)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case(b"https://"));
    let http = bytes
        .get(..7)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case(b"http://"));
    if !https && !http {
        return Err(invalid());
    }
    let after_scheme = if https { &raw[8..] } else { &raw[7..] };
    let authority_end = after_scheme
        .find(['/', '?', '#'])
        .unwrap_or(after_scheme.len());
    let authority = &after_scheme[..authority_end];
    if authority.is_empty() || authority.contains('@') || authority.contains('\\') {
        return Err(invalid());
    }
    if http {
        let host = if let Some(rest) = authority.strip_prefix('[') {
            let Some(end) = rest.find(']') else {
                return Err(invalid());
            };
            &authority[..end + 2]
        } else {
            authority.split(':').next().unwrap_or("")
        };
        if !host.eq_ignore_ascii_case("localhost") && host != "127.0.0.1" && host != "[::1]" {
            return Err(invalid());
        }
    }
    let parsed = url::Url::parse(raw).map_err(|_| invalid())?;
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(invalid());
    }
    match parsed.scheme() {
        "https" if parsed.host_str().is_some_and(|host| !host.is_empty()) => Ok(()),
        "http"
            if parsed
                .host_str()
                .is_some_and(|host| matches!(host, "localhost" | "127.0.0.1" | "[::1]")) =>
        {
            Ok(())
        }
        _ => Err(invalid()),
    }
}

/// Whether a label is only a canonical UUID-shaped string.
fn looks_like_bare_uuid(text: &str) -> bool {
    let bytes = text.as_bytes();
    if bytes.len() != 36 {
        return false;
    }
    for (index, byte) in bytes.iter().enumerate() {
        let hyphen = matches!(index, 8 | 13 | 18 | 23);
        if hyphen {
            if *byte != b'-' {
                return false;
            }
        } else if !byte.is_ascii_hexdigit() {
            return false;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn task_list_json(items: Value) -> Value {
        json!({
            "title": "Release train",
            "items": items,
            "preserve_order": false,
        })
    }

    fn task_item(task: Id, group: Id, thread: Id) -> Value {
        json!({
            "kind": "task",
            "task": task,
            "group": group,
            "thread": thread,
            "title": "Ship login",
            "state": "in_progress",
            "note": "Waiting on review",
            "note_state": "in_progress",
        })
    }

    fn thread_item(group: Id, thread: Id) -> Value {
        json!({
            "kind": "thread",
            "group": group,
            "thread": thread,
            "title": "@dev please check",
        })
    }

    #[test]
    fn task_list_parses_tasks_threads_notes_and_truncation() {
        let task = Id::new();
        let group = Id::new();
        let thread = Id::new();
        let thread2 = Id::new();
        let input = task_list_json(json!([
            task_item(task, group, thread),
            thread_item(group, thread2)
        ]));
        let parsed = TaskListCardInput::from_json_value(&input).expect("valid task_list");
        assert_eq!(parsed.items.len(), 2);
        assert_eq!(parsed.items[0].task, Some(task));
        assert_eq!(parsed.items[0].note.as_deref(), Some("Waiting on review"));
        assert_eq!(parsed.items[0].note_state, Some(TaskState::InProgress));
        assert_eq!(parsed.items[1].kind, TaskListCardItemKind::Thread);
        assert!(parsed.items[1].task.is_none());

        let truncated = json!({
            "title": "Release train",
            "items": [task_item(task, group, thread), thread_item(group, thread2)],
            "total_count": 9,
        });
        let parsed = TaskListCardInput::from_json_value(&truncated).expect("truncated list");
        assert_eq!(parsed.total_count, Some(9));
        assert!(!parsed.preserve_order);
    }

    #[test]
    fn task_list_summary_bar_serializes_only_when_true_and_refuses_bad_values() {
        let task = Id::new();
        let group = Id::new();
        let thread = Id::new();
        let thread2 = Id::new();
        let base = task_list_json(json!([
            task_item(task, group, thread),
            thread_item(group, thread2)
        ]));

        let omitted = TaskListCardInput::from_json_value(&base).expect("omitted summary_bar");
        assert!(!omitted.summary_bar);
        let omitted_value = serde_json::to_value(&omitted).expect("serializes");
        assert!(omitted_value.get("summary_bar").is_none());
        assert!(
            !serde_json::to_string(&omitted)
                .unwrap()
                .contains("summary_bar")
        );

        let mut explicit_false = base.clone();
        explicit_false["summary_bar"] = json!(false);
        let parsed_false =
            TaskListCardInput::from_json_value(&explicit_false).expect("false summary_bar");
        assert!(!parsed_false.summary_bar);
        assert_eq!(parsed_false, omitted);
        assert_eq!(
            serde_json::to_value(&parsed_false).expect("serializes"),
            omitted_value
        );

        let mut enabled = base.clone();
        enabled["summary_bar"] = json!(true);
        let parsed_true = TaskListCardInput::from_json_value(&enabled).expect("true summary_bar");
        assert!(parsed_true.summary_bar);
        let enabled_value = serde_json::to_value(&parsed_true).expect("serializes");
        assert_eq!(enabled_value.get("summary_bar"), Some(&json!(true)));
        assert_eq!(
            serde_json::to_value(TaskListCardInput::from_json_value(&enabled_value).unwrap())
                .unwrap(),
            enabled_value
        );

        let mut null = base.clone();
        null["summary_bar"] = Value::Null;
        assert!(TaskListCardInput::from_json_value(&null).is_err());
        for bad in [json!("yes"), json!(1), json!(0), json!([])] {
            let mut invalid = base.clone();
            invalid["summary_bar"] = bad;
            assert!(TaskListCardInput::from_json_value(&invalid).is_err());
        }
    }

    #[test]
    fn task_list_refuses_unknown_nulls_bad_text_duplicates_and_bounds() {
        let task = Id::new();
        let group = Id::new();
        let thread = Id::new();
        let thread2 = Id::new();
        let valid = task_list_json(json!([
            task_item(task, group, thread),
            thread_item(group, thread2)
        ]));

        let mut unknown = valid.clone();
        unknown["subtitle"] = json!("x");
        assert!(TaskListCardInput::from_json_value(&unknown).is_err());

        let mut null_title = valid.clone();
        null_title["title"] = Value::Null;
        assert!(TaskListCardInput::from_json_value(&null_title).is_err());

        let mut control = valid.clone();
        control["title"] = json!("Line\nBreak");
        assert!(TaskListCardInput::from_json_value(&control).is_err());

        let mut bidi = valid.clone();
        bidi["items"][0]["title"] = json!("Bad\u{202e}Title");
        assert!(TaskListCardInput::from_json_value(&bidi).is_err());

        let mut zero_width = valid.clone();
        zero_width["items"][0]["note"] = json!("Wait\u{200b}ing");
        assert!(TaskListCardInput::from_json_value(&zero_width).is_err());

        let mut single = valid.clone();
        single["items"] = json!([thread_item(group, thread)]);
        assert!(TaskListCardInput::from_json_value(&single).is_err());

        let mut too_many = valid.clone();
        let many: Vec<Value> = (0..21).map(|_| thread_item(group, Id::new())).collect();
        too_many["items"] = Value::Array(many);
        assert!(TaskListCardInput::from_json_value(&too_many).is_err());

        let mut duplicate = valid.clone();
        duplicate["items"] = json!([
            task_item(task, group, thread),
            task_item(task, group, Id::new())
        ]);
        assert!(TaskListCardInput::from_json_value(&duplicate).is_err());

        let mut duplicate_thread = valid.clone();
        duplicate_thread["items"] = json!([thread_item(group, thread), thread_item(group, thread)]);
        assert!(TaskListCardInput::from_json_value(&duplicate_thread).is_err());

        let mut note_without_state = valid.clone();
        note_without_state["items"][0]
            .as_object_mut()
            .unwrap()
            .remove("note_state");
        assert!(TaskListCardInput::from_json_value(&note_without_state).is_err());

        let mut state_without_note = valid.clone();
        let mut item = task_item(task, group, thread);
        item.as_object_mut().unwrap().remove("note");
        item["note_state"] = json!("in_progress");
        state_without_note["items"] = json!([item, thread_item(group, thread2)]);
        assert!(TaskListCardInput::from_json_value(&state_without_note).is_err());

        let mut thread_with_task = valid.clone();
        let mut thread_json = thread_item(group, thread2);
        thread_json["task"] = json!(Id::new());
        thread_with_task["items"] = json!([task_item(task, group, thread), thread_json]);
        assert!(TaskListCardInput::from_json_value(&thread_with_task).is_err());

        let mut missing_task = valid.clone();
        let mut item = task_item(task, group, thread);
        item.as_object_mut().unwrap().remove("task");
        missing_task["items"] = json!([item, thread_item(group, thread2)]);
        assert!(TaskListCardInput::from_json_value(&missing_task).is_err());

        let mut bad_total = valid.clone();
        bad_total["total_count"] = json!(2);
        assert!(TaskListCardInput::from_json_value(&bad_total).is_err());
        bad_total["total_count"] = json!(10001);
        assert!(TaskListCardInput::from_json_value(&bad_total).is_err());

        let mut long_title = valid.clone();
        long_title["title"] = json!("x".repeat(MAX_TASK_LIST_TITLE_CHARS + 1));
        assert!(TaskListCardInput::from_json_value(&long_title).is_err());

        let mut long_note = valid.clone();
        long_note["items"][0]["note"] = json!("x".repeat(MAX_TASK_STATUS_NOTE_CHARS + 1));
        assert!(TaskListCardInput::from_json_value(&long_note).is_err());
    }

    fn detail_json(state: &str, completed: Value, next_steps: Value) -> Value {
        json!({
            "task": Id::new(),
            "group": Id::new(),
            "thread": Id::new(),
            "state": state,
            "completed": completed,
            "next_steps": next_steps,
        })
    }

    #[test]
    fn task_detail_accepts_every_state_and_safe_evidence_link() {
        let page = Id::new();
        let base = detail_json(
            "in_progress",
            json!([
                {"text": "Wrote the migration"},
                {
                    "text": "Updated the settings page",
                    "link": {"label": "验收页", "url": "https://example.com/acceptance"}
                }
            ]),
            json!([
                {
                    "owner": "user",
                    "text": "Approve the release",
                    "link": {"label": "Decision", "url": format!("neha:page/{page}")}
                }
            ]),
        );
        let parsed = TaskDetailCardInput::from_json_value(&base).expect("valid detail");
        assert_eq!(parsed.state, TaskState::InProgress);
        assert_eq!(parsed.completed.len(), 2);
        assert_eq!(parsed.next_steps.len(), 1);
        assert!(parsed.next_steps[0].link.is_some());

        for (state, completed, next_steps, failure) in [
            (
                "claimed",
                json!([{"text": "One"}, {"text": "Two"}]),
                json!([]),
                None,
            ),
            (
                "completed",
                json!([{"text": "One"}, {"text": "Two"}]),
                json!([]),
                None,
            ),
            (
                "failed",
                json!([{"text": "One"}]),
                json!([]),
                Some(json!({
                    "reason": "Tests failed",
                    "link": {"label": "Log", "url": "http://127.0.0.1:8080/log"}
                })),
            ),
            (
                "blocked",
                json!([{"text": "One"}]),
                json!([{"owner": "user", "text": "Decide"}]),
                None,
            ),
        ] {
            let mut input = detail_json(state, completed, next_steps);
            if let Some(failure) = failure {
                input["failure"] = failure;
            }
            let parsed = TaskDetailCardInput::from_json_value(&input)
                .unwrap_or_else(|error| panic!("{state}: {error:?}"));
            assert!(parsed.completed.len() + parsed.next_steps.len() >= 1);
        }
    }

    #[test]
    fn task_detail_refuses_bad_shapes_links_and_state_constraints() {
        let ok = detail_json(
            "in_progress",
            json!([{"text": "One"}, {"text": "Two"}]),
            json!([]),
        );

        let mut unknown = ok.clone();
        unknown["extra"] = json!(true);
        assert!(TaskDetailCardInput::from_json_value(&unknown).is_err());

        let mut null_field = ok.clone();
        null_field["failure"] = Value::Null;
        assert!(TaskDetailCardInput::from_json_value(&null_field).is_err());

        for state in ["draft", "ready", "waiting", "canceled"] {
            let input = detail_json(state, json!([{"text": "One"}, {"text": "Two"}]), json!([]));
            assert!(TaskDetailCardInput::from_json_value(&input).is_err());
        }

        // Anti-single: fewer than two facts and no failure reason.
        let single = detail_json("in_progress", json!([{"text": "Only one"}]), json!([]));
        assert!(TaskDetailCardInput::from_json_value(&single).is_err());

        // Completed shrinks next steps and failure.
        let mut completed_steps = detail_json(
            "completed",
            json!([{"text": "One"}, {"text": "Two"}]),
            json!([{"owner": "user", "text": "More"}]),
        );
        assert!(TaskDetailCardInput::from_json_value(&completed_steps).is_err());
        completed_steps["next_steps"] = json!([]);
        completed_steps["failure"] = json!({"reason": "Late"});
        assert!(TaskDetailCardInput::from_json_value(&completed_steps).is_err());

        // Failed must carry a failure reason.
        let failed_missing = detail_json("failed", json!([{"text": "One"}]), json!([]));
        assert!(TaskDetailCardInput::from_json_value(&failed_missing).is_err());

        // Blocked carries no Bot next step.
        let blocked_bot = detail_json(
            "blocked",
            json!([{"text": "One"}]),
            json!([{"owner": "bot", "text": "Keep going"}]),
        );
        assert!(TaskDetailCardInput::from_json_value(&blocked_bot).is_err());

        // A Bot next step never carries a link.
        let bot_link = detail_json(
            "in_progress",
            json!([{"text": "One"}]),
            json!([{
                "owner": "bot",
                "text": "Run tests",
                "link": {"label": "Log", "url": "https://example.com/log"}
            }]),
        );
        assert!(TaskDetailCardInput::from_json_value(&bot_link).is_err());

        for link in [
            json!({"label": "x".repeat(MAX_TASK_DETAIL_LINK_LABEL_CHARS + 1), "url": "https://example.com"}),
            json!({"label": "0190a5b0-0000-7000-8000-000000000001", "url": "https://example.com"}),
            json!({"label": "neha:page/x", "url": "https://example.com"}),
            json!({"label": "Insecure", "url": "http://example.com/log"}),
            json!({"label": "Creds", "url": "https://user:pass@example.com/log"}),
            json!({"label": "Space", "url": "https://example.com/a b"}),
            json!({"label": "Bidi", "url": "https://example.com/\u{202e}"}),
            json!({"label": "Bad entity", "url": "neha:page/not-a-uuid"}),
            json!({"label": "Bad entity kind", "url": format!("neha:unknown/{}", Id::new())}),
            json!({"label": "Too long", "url": format!("https://example.com/{}", "x".repeat(MAX_TASK_DETAIL_LINK_URL_CHARS))}),
        ] {
            let input = detail_json(
                "in_progress",
                json!([{"text": "One"}, {"text": "Fact", "link": link}]),
                json!([]),
            );
            assert!(
                TaskDetailCardInput::from_json_value(&input).is_err(),
                "{input}"
            );
        }

        let mut long_reason = detail_json("failed", json!([{"text": "One"}]), json!([]));
        long_reason["failure"] =
            json!({"reason": "x".repeat(MAX_TASK_DETAIL_FAILURE_REASON_CHARS + 1)});
        assert!(TaskDetailCardInput::from_json_value(&long_reason).is_err());

        let too_many_completed = detail_json(
            "in_progress",
            Value::Array(
                (0..=MAX_TASK_DETAIL_COMPLETED)
                    .map(|index| json!({"text": format!("Fact {index}")}))
                    .collect(),
            ),
            json!([]),
        );
        assert!(TaskDetailCardInput::from_json_value(&too_many_completed).is_err());

        let too_many_steps = detail_json(
            "in_progress",
            json!([{"text": "One"}]),
            json!([
                {"owner": "user", "text": "A"},
                {"owner": "user", "text": "B"},
                {"owner": "user", "text": "C"}
            ]),
        );
        assert!(TaskDetailCardInput::from_json_value(&too_many_steps).is_err());
    }

    #[test]
    fn link_url_validation_accepts_only_safe_shapes() {
        let page = Id::new();
        assert!(validate_task_status_link_url(&format!("neha:page/{page}")).is_ok());
        assert!(validate_task_status_link_url("https://example.com/a?b=c").is_ok());
        assert!(validate_task_status_link_url("https://example.com").is_ok());
        assert!(validate_task_status_link_url("https://GitHub.com/org/repo").is_ok());
        assert!(validate_task_status_link_url("https://example.com/文档").is_ok());
        assert!(validate_task_status_link_url("https://example.com:443/a").is_ok());
        assert!(validate_task_status_link_url("http://localhost:8080/x").is_ok());
        assert!(validate_task_status_link_url("http://LOCALHOST:8080/x").is_ok());
        assert!(validate_task_status_link_url("http://localhost?x=1").is_ok());
        assert!(validate_task_status_link_url("http://127.0.0.1/x").is_ok());
        assert!(validate_task_status_link_url("http://[::1]:3000/x").is_ok());
        for bad in [
            "",
            "http://example.com",
            "https://user@example.com",
            "https://:pass@example.com",
            "https://@example.com/a",
            "https://example.com\\evil",
            "https:example.com",
            "https:\\example.com/a",
            "https:\\\\example.com/a",
            "http://0x7f000001/a",
            "http://2130706433/a",
            "javascript:alert(1)",
            "neha://page/x",
            "neha:page/not-a-uuid",
            "NEHA:page/0190a5b0-0000-7000-8000-000000000001",
            "https://example.com/a b",
            "https://example.com/\u{0000}",
        ] {
            assert!(validate_task_status_link_url(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn unicode_bounds_count_characters_not_bytes_and_labels_reject_neha_case_insensitively() {
        let ok = detail_json(
            "in_progress",
            json!([
                {"text": "一".repeat(MAX_TASK_DETAIL_ITEM_CHARS)},
                {"text": "二"}
            ]),
            json!([]),
        );
        assert!(TaskDetailCardInput::from_json_value(&ok).is_ok());
        let too_long = detail_json(
            "in_progress",
            json!([
                {"text": "一".repeat(MAX_TASK_DETAIL_ITEM_CHARS + 1)},
                {"text": "二"}
            ]),
            json!([]),
        );
        assert!(TaskDetailCardInput::from_json_value(&too_long).is_err());

        for label in ["NEHA:page/1".to_owned(), "neha:page/1".to_owned()] {
            let input = detail_json(
                "in_progress",
                json!([
                    {"text": "One"},
                    {"text": "Fact", "link": {"label": label, "url": "https://example.com"}}
                ]),
                json!([]),
            );
            let error = TaskDetailCardInput::from_json_value(&input)
                .expect_err("a neha: URI label must be refused");
            assert!(
                error.to_string().contains("not a UUID or neha: URI"),
                "label {label:?} must reach the readable-label check: {error}"
            );
        }
    }
    #[test]
    fn task_ref_keeps_exactly_five_keys_and_refuses_extra_or_null_fields() {
        let task = Id::new();
        let group = Id::new();
        let thread = Id::new();
        let valid = json!({
            "task": task,
            "group": group,
            "thread": thread,
            "title": "Ship login",
            "state": "in_progress",
        });
        let reference =
            crate::record::TaskCardReference::from_json_value(&valid).expect("valid task_ref");
        let encoded = serde_json::to_value(&reference).expect("serialize task_ref");
        let keys: Vec<&str> = encoded
            .as_object()
            .expect("object")
            .keys()
            .map(String::as_str)
            .collect();
        let mut sorted = keys.clone();
        sorted.sort_unstable();
        assert_eq!(sorted, ["group", "state", "task", "thread", "title"]);

        let mut extra = valid.clone();
        extra["note"] = json!("extra");
        assert!(crate::record::TaskCardReference::from_json_value(&extra).is_err());
        let mut null = valid.clone();
        null["title"] = Value::Null;
        assert!(crate::record::TaskCardReference::from_json_value(&null).is_err());
    }
}
