//! The `present_task_status` built-in presentation tool.
//!
//! It covers the three Task Status Card layouts: a single cross-container Task
//! (`ref`), a list of 2-20 Tasks/Threads (`list`), and a multi-item status for
//! the Task bound to the current Thread (`detail`). The parser validates every
//! bound and link pair and never echoes raw argument values in refusals.

use neha::id::Id;
use neha::record::{
    MAX_TASK_DETAIL_COMPLETED, MAX_TASK_DETAIL_FAILURE_REASON_CHARS, MAX_TASK_DETAIL_ITEM_CHARS,
    MAX_TASK_DETAIL_LINK_LABEL_CHARS, MAX_TASK_DETAIL_LINK_URL_CHARS, MAX_TASK_DETAIL_NEXT_STEPS,
    MAX_TASK_LIST_ITEMS, MAX_TASK_LIST_TITLE_CHARS, MAX_TASK_LIST_TOTAL_COUNT,
    MAX_TASK_STATUS_NOTE_CHARS, MIN_TASK_LIST_ITEMS, TaskDetailCompletedItem, TaskDetailLink,
    TaskDetailNextStep, TaskDetailNextStepOwner, check_strict_text,
};
use serde_json::{Value, json};

use super::ToolSpec;

/// The built-in Task Status Card presentation tool.
pub use neha::tool::PRESENT_TASK_STATUS;

/// One Task or Thread item requested by `mode=list`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PresentTaskStatusListItem {
    /// The Task id, when the item names a Task.
    pub task: Option<Id>,
    /// The Thread id, when the item names a plain Thread.
    pub thread: Option<Id>,
    /// The Group or Board id; required for a Thread item.
    pub group: Option<Id>,
    /// An optional one-line note.
    pub note: Option<String>,
}

/// One validated `present_task_status` call.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PresentTaskStatusCall {
    /// One Task in another container.
    Ref {
        /// The target Task.
        task: Id,
    },
    /// A 2-20 item overview.
    List {
        /// The short heading.
        title: String,
        /// The items in requested order.
        items: Vec<PresentTaskStatusListItem>,
        /// Whether the client keeps the given order.
        preserve_order: bool,
        /// The true total when truncated.
        total_count: Option<u32>,
        /// Whether the client shows a compact summary count bar above the list.
        summary_bar: bool,
    },
    /// A multi-item status for the Task bound to the current Thread, or for
    /// an explicitly named readable Task in another container.
    Detail {
        /// The target Task, when presenting outside its own Thread.
        task: Option<Id>,
        /// The delivered facts.
        completed: Vec<TaskDetailCompletedItem>,
        /// The next steps.
        next_steps: Vec<TaskDetailNextStep>,
        /// The failure reason, when the Task failed.
        failure_reason: Option<String>,
        /// The failure evidence link, when one was given.
        failure_link: Option<TaskDetailLink>,
    },
}

impl PresentTaskStatusCall {
    /// The persisted Card kind this call produces.
    #[must_use]
    pub const fn card_kind(&self) -> &'static str {
        match self {
            Self::Ref { .. } => neha::record::TASK_CARD_KIND,
            Self::List { .. } => neha::record::TASK_LIST_CARD_KIND,
            Self::Detail { .. } => neha::record::TASK_DETAIL_CARD_KIND,
        }
    }

    /// Serializes the validated call back into its tool-argument JSON shape.
    #[must_use]
    pub fn to_value(&self) -> Value {
        match self {
            Self::Ref { task } => json!({"mode": "ref", "task": task}),
            Self::List {
                title,
                items,
                preserve_order,
                total_count,
                summary_bar,
            } => {
                let items: Vec<Value> = items
                    .iter()
                    .map(|item| {
                        let mut object = serde_json::Map::new();
                        if let Some(task) = item.task {
                            object.insert("task".to_owned(), json!(task));
                        }
                        if let Some(thread) = item.thread {
                            object.insert("thread".to_owned(), json!(thread));
                        }
                        if let Some(group) = item.group {
                            object.insert("group".to_owned(), json!(group));
                        }
                        if let Some(note) = &item.note {
                            object.insert("note".to_owned(), json!(note));
                        }
                        Value::Object(object)
                    })
                    .collect();
                let mut object = serde_json::Map::new();
                object.insert("mode".to_owned(), json!("list"));
                object.insert("title".to_owned(), json!(title));
                object.insert("items".to_owned(), Value::Array(items));
                object.insert("preserve_order".to_owned(), json!(preserve_order));
                if let Some(total) = total_count {
                    object.insert("total_count".to_owned(), json!(total));
                }
                if *summary_bar {
                    object.insert("summary_bar".to_owned(), json!(true));
                }
                Value::Object(object)
            }
            Self::Detail {
                task,
                completed,
                next_steps,
                failure_reason,
                failure_link,
            } => {
                let mut object = serde_json::Map::new();
                object.insert("mode".to_owned(), json!("detail"));
                if let Some(task) = task {
                    object.insert("task".to_owned(), json!(task));
                }
                if !completed.is_empty() {
                    let completed: Vec<Value> = completed
                        .iter()
                        .map(|item| {
                            let mut entry = serde_json::Map::new();
                            entry.insert("text".to_owned(), json!(item.text));
                            if let Some(link) = &item.link {
                                entry.insert("link_label".to_owned(), json!(link.label));
                                entry.insert("link_url".to_owned(), json!(link.url));
                            }
                            Value::Object(entry)
                        })
                        .collect();
                    object.insert("completed".to_owned(), Value::Array(completed));
                }
                if !next_steps.is_empty() {
                    let next_steps: Vec<Value> = next_steps
                        .iter()
                        .map(|step| {
                            let mut entry = serde_json::Map::new();
                            entry.insert(
                                "owner".to_owned(),
                                json!(match step.owner {
                                    TaskDetailNextStepOwner::User => "user",
                                    TaskDetailNextStepOwner::Bot => "bot",
                                    TaskDetailNextStepOwner::External => "external",
                                }),
                            );
                            entry.insert("text".to_owned(), json!(step.text));
                            if let Some(link) = &step.link {
                                entry.insert("link_label".to_owned(), json!(link.label));
                                entry.insert("link_url".to_owned(), json!(link.url));
                            }
                            Value::Object(entry)
                        })
                        .collect();
                    object.insert("next_steps".to_owned(), Value::Array(next_steps));
                }
                if let Some(reason) = failure_reason {
                    object.insert("failure_reason".to_owned(), json!(reason));
                }
                if let Some(link) = failure_link {
                    object.insert("failure_link_label".to_owned(), json!(link.label));
                    object.insert("failure_link_url".to_owned(), json!(link.url));
                }
                Value::Object(object)
            }
        }
    }
}

/// Serializes one validated call into its tool-argument JSON shape.
#[must_use]
pub fn present_task_status_to_value(call: &PresentTaskStatusCall) -> Value {
    call.to_value()
}

/// Returns the schema of the built-in `present_task_status` tool.
#[must_use]
pub fn present_task_status_spec() -> ToolSpec {
    let item_schema = json!({
        "type": "object",
        "properties": {
            "task": {"type": "string", "minLength": 36, "maxLength": 36},
            "thread": {"type": "string", "minLength": 36, "maxLength": 36},
            "group": {"type": "string", "minLength": 36, "maxLength": 36},
            "note": {"type": "string", "minLength": 1, "maxLength": MAX_TASK_STATUS_NOTE_CHARS}
        },
        "additionalProperties": false
    });
    let completed_schema = json!({
        "type": "object",
        "properties": {
            "text": {"type": "string", "minLength": 1, "maxLength": MAX_TASK_DETAIL_ITEM_CHARS},
            "link_label": {"type": "string", "minLength": 1, "maxLength": MAX_TASK_DETAIL_LINK_LABEL_CHARS},
            "link_url": {"type": "string", "minLength": 1, "maxLength": MAX_TASK_DETAIL_LINK_URL_CHARS}
        },
        "required": ["text"],
        "additionalProperties": false
    });
    let next_step_schema = json!({
        "type": "object",
        "properties": {
            "owner": {"type": "string", "enum": ["user", "bot", "external"]},
            "text": {"type": "string", "minLength": 1, "maxLength": MAX_TASK_DETAIL_ITEM_CHARS},
            "link_label": {"type": "string", "minLength": 1, "maxLength": MAX_TASK_DETAIL_LINK_LABEL_CHARS},
            "link_url": {"type": "string", "minLength": 1, "maxLength": MAX_TASK_DETAIL_LINK_URL_CHARS}
        },
        "required": ["owner", "text"],
        "additionalProperties": false
    });
    ToolSpec {
        name: PRESENT_TASK_STATUS.to_owned(),
        description:
            "Task Status Card: ref one Task; list 2-20 Tasks/Threads (summary_bar); detail a \
                      Task. Never repeat items. Max 2/Run (detail 1)."
                .to_owned(),
        parameters: json!({
            "type": "object",
            "properties": {
                "mode": {
                    "type": "string",
                    "enum": ["ref", "list", "detail"],
                    "description": "ref, list, or detail."
                },
                "task": {
                    "type": "string",
                    "minLength": 36,
                    "maxLength": 36,
                    "description": "mode=ref Task UUIDv7; mode=detail optional in own Thread, else required."
                },
                "title": {
                    "type": "string",
                    "minLength": 1,
                    "maxLength": MAX_TASK_LIST_TITLE_CHARS,
                    "description": "list heading."
                },
                "items": {
                    "type": "array",
                    "minItems": MIN_TASK_LIST_ITEMS,
                    "maxItems": MAX_TASK_LIST_ITEMS,
                    "description": "task|thread+group, note<=80.",
                    "items": item_schema
                },
                "preserve_order": {
                    "type": "boolean",
                    "description": "list order."
                },
                "total_count": {
                    "type": "integer",
                    "minimum": 3,
                    "maximum": MAX_TASK_LIST_TOTAL_COUNT,
                    "description": "list true total."
                },
                "summary_bar": {
                    "type": "boolean",
                    "description": "list count bar."
                },
                "completed": {
                    "type": "array",
                    "maxItems": MAX_TASK_DETAIL_COMPLETED,
                    "description": "delivered facts; optional link.",
                    "items": completed_schema
                },
                "next_steps": {
                    "type": "array",
                    "maxItems": MAX_TASK_DETAIL_NEXT_STEPS,
                    "description": "blocked: no owner=bot.",
                    "items": next_step_schema
                },
                "failure_reason": {
                    "type": "string",
                    "minLength": 1,
                    "maxLength": MAX_TASK_DETAIL_FAILURE_REASON_CHARS,
                    "description": "root cause."
                },
                "failure_link_label": {
                    "type": "string",
                    "minLength": 1,
                    "maxLength": MAX_TASK_DETAIL_LINK_LABEL_CHARS
                },
                "failure_link_url": {
                    "type": "string",
                    "minLength": 1,
                    "maxLength": MAX_TASK_DETAIL_LINK_URL_CHARS
                }
            },
            "required": ["mode"],
            "additionalProperties": false
        }),
    }
}

fn contains_null(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::Array(items) => items.iter().any(contains_null),
        Value::Object(map) => map.values().any(contains_null),
        _ => false,
    }
}

fn fixed_error(message: &str) -> String {
    format!("present_task_status: {message}")
}

fn parse_id(value: &Value, what: &str) -> Result<Id, String> {
    let Some(raw) = value.as_str() else {
        return Err(fixed_error(&format!("{what} must be a UUIDv7 string")));
    };
    raw.parse::<Id>()
        .map_err(|_| fixed_error(&format!("{what} must be a UUIDv7 string")))
}

fn parse_text(value: &Value, max_chars: usize, what: &str) -> Result<String, String> {
    let Some(raw) = value.as_str() else {
        return Err(fixed_error(&format!("{what} must be text")));
    };
    let trimmed = raw.trim();
    check_strict_text(trimmed, max_chars, what).map_err(|error| error.to_string())?;
    Ok(trimmed.to_owned())
}

fn parse_link(
    label: Option<&Value>,
    url: Option<&Value>,
) -> Result<Option<TaskDetailLink>, String> {
    match (label, url) {
        (None, None) => Ok(None),
        (Some(_), None) | (None, Some(_)) => {
            Err(fixed_error("a link needs both link_label and link_url"))
        }
        (Some(label), Some(url)) => {
            let label = parse_text(label, MAX_TASK_DETAIL_LINK_LABEL_CHARS, "a link label")?;
            let Some(url) = url.as_str() else {
                return Err(fixed_error("a link URL must be a string"));
            };
            let link = TaskDetailLink {
                label,
                url: url.to_owned(),
            };
            link.validate().map_err(|error| error.to_string())?;
            Ok(Some(link))
        }
    }
}

fn object_keys(object: &serde_json::Map<String, Value>, allowed: &[&str]) -> Result<(), String> {
    if object.keys().any(|key| !allowed.contains(&key.as_str())) {
        return Err(fixed_error("arguments name only their documented fields"));
    }
    Ok(())
}

/// Parses and validates one `present_task_status` call from a JSON value.
pub fn parse_value(value: &Value) -> Result<PresentTaskStatusCall, String> {
    if contains_null(value) {
        return Err(fixed_error("arguments cannot carry an explicit null field"));
    }
    let Some(object) = value.as_object() else {
        return Err(fixed_error("arguments must be a JSON object"));
    };
    object_keys(
        object,
        &[
            "mode",
            "task",
            "title",
            "items",
            "preserve_order",
            "total_count",
            "summary_bar",
            "completed",
            "next_steps",
            "failure_reason",
            "failure_link_label",
            "failure_link_url",
        ],
    )?;
    let Some(mode) = object.get("mode").and_then(Value::as_str) else {
        return Err(fixed_error("mode must be ref, list, or detail"));
    };
    match mode {
        "ref" => {
            if object.len() != 2 || !object.contains_key("task") {
                return Err(fixed_error("mode=ref takes only task"));
            }
            let task = parse_id(&object["task"], "task")?;
            Ok(PresentTaskStatusCall::Ref { task })
        }
        "list" => parse_list(object),
        "detail" => parse_detail(object),
        _ => Err(fixed_error("mode must be ref, list, or detail")),
    }
}

fn parse_list(object: &serde_json::Map<String, Value>) -> Result<PresentTaskStatusCall, String> {
    for forbidden in [
        "task",
        "completed",
        "next_steps",
        "failure_reason",
        "failure_link_label",
        "failure_link_url",
    ] {
        if object.contains_key(forbidden) {
            return Err(fixed_error(
                "mode=list takes only title, items, preserve_order, summary_bar, and total_count",
            ));
        }
    }
    let Some(title) = object.get("title") else {
        return Err(fixed_error("mode=list requires title"));
    };
    let title = parse_text(title, MAX_TASK_LIST_TITLE_CHARS, "title")?;
    let Some(raw_items) = object.get("items").and_then(Value::as_array) else {
        return Err(fixed_error("mode=list requires items"));
    };
    if !(MIN_TASK_LIST_ITEMS..=MAX_TASK_LIST_ITEMS).contains(&raw_items.len()) {
        return Err(fixed_error(&format!(
            "mode=list takes {MIN_TASK_LIST_ITEMS} to {MAX_TASK_LIST_ITEMS} items"
        )));
    }
    let mut items = Vec::with_capacity(raw_items.len());
    for raw_item in raw_items {
        let Some(item) = raw_item.as_object() else {
            return Err(fixed_error("each item must be an object"));
        };
        object_keys(item, &["task", "thread", "group", "note"])?;
        let task = item
            .get("task")
            .map(|v| parse_id(v, "item task"))
            .transpose()?;
        let thread = item
            .get("thread")
            .map(|v| parse_id(v, "item thread"))
            .transpose()?;
        let group = item
            .get("group")
            .map(|v| parse_id(v, "item group"))
            .transpose()?;
        if task.is_some() == thread.is_some() {
            return Err(fixed_error("each item names exactly one of task or thread"));
        }
        if thread.is_some() && group.is_none() {
            return Err(fixed_error("a thread item requires group"));
        }
        let note = item
            .get("note")
            .map(|v| parse_text(v, MAX_TASK_STATUS_NOTE_CHARS, "item note"))
            .transpose()?;
        items.push(PresentTaskStatusListItem {
            task,
            thread,
            group,
            note,
        });
    }
    let preserve_order = match object.get("preserve_order") {
        None => false,
        Some(Value::Bool(value)) => *value,
        Some(_) => return Err(fixed_error("preserve_order must be a boolean")),
    };
    let total_count = match object.get("total_count") {
        None => None,
        Some(value) => {
            let Some(total) = value.as_u64() else {
                return Err(fixed_error("total_count must be an integer"));
            };
            if total < 3
                || total > u64::from(MAX_TASK_LIST_TOTAL_COUNT)
                || total <= items.len() as u64
            {
                return Err(fixed_error(
                    "total_count must exceed items and be at most 10000",
                ));
            }
            Some(total as u32)
        }
    };
    let summary_bar = match object.get("summary_bar") {
        None => false,
        Some(Value::Bool(value)) => *value,
        Some(_) => return Err(fixed_error("summary_bar must be a boolean")),
    };
    Ok(PresentTaskStatusCall::List {
        title,
        items,
        preserve_order,
        total_count,
        summary_bar,
    })
}

fn parse_detail(object: &serde_json::Map<String, Value>) -> Result<PresentTaskStatusCall, String> {
    for forbidden in [
        "title",
        "items",
        "preserve_order",
        "total_count",
        "summary_bar",
    ] {
        if object.contains_key(forbidden) {
            return Err(fixed_error(
                "mode=detail takes only task, completed, next_steps, and failure fields",
            ));
        }
    }
    let task = object
        .get("task")
        .map(|value| parse_id(value, "task"))
        .transpose()?;
    let mut completed = Vec::new();
    if let Some(raw) = object.get("completed") {
        let Some(raw_items) = raw.as_array() else {
            return Err(fixed_error("completed must be an array"));
        };
        if raw_items.len() > MAX_TASK_DETAIL_COMPLETED {
            return Err(fixed_error(&format!(
                "completed takes at most {MAX_TASK_DETAIL_COMPLETED} items"
            )));
        }
        for raw_item in raw_items {
            let Some(item) = raw_item.as_object() else {
                return Err(fixed_error("each completed item must be an object"));
            };
            object_keys(item, &["text", "link_label", "link_url"])?;
            let Some(text) = item.get("text") else {
                return Err(fixed_error("each completed item requires text"));
            };
            let text = parse_text(text, MAX_TASK_DETAIL_ITEM_CHARS, "completed text")?;
            let link = parse_link(item.get("link_label"), item.get("link_url"))?;
            completed.push(TaskDetailCompletedItem { text, link });
        }
    }
    let mut next_steps = Vec::new();
    if let Some(raw) = object.get("next_steps") {
        let Some(raw_items) = raw.as_array() else {
            return Err(fixed_error("next_steps must be an array"));
        };
        if raw_items.len() > MAX_TASK_DETAIL_NEXT_STEPS {
            return Err(fixed_error(&format!(
                "next_steps takes at most {MAX_TASK_DETAIL_NEXT_STEPS} items"
            )));
        }
        for raw_item in raw_items {
            let Some(item) = raw_item.as_object() else {
                return Err(fixed_error("each next step must be an object"));
            };
            object_keys(item, &["owner", "text", "link_label", "link_url"])?;
            let owner = match item.get("owner").and_then(Value::as_str) {
                Some("user") => TaskDetailNextStepOwner::User,
                Some("bot") => TaskDetailNextStepOwner::Bot,
                Some("external") => TaskDetailNextStepOwner::External,
                _ => {
                    return Err(fixed_error(
                        "a next step owner must be user, bot, or external",
                    ));
                }
            };
            let Some(text) = item.get("text") else {
                return Err(fixed_error("each next step requires text"));
            };
            let text = parse_text(text, MAX_TASK_DETAIL_ITEM_CHARS, "next step text")?;
            let link = parse_link(item.get("link_label"), item.get("link_url"))?;
            if owner == TaskDetailNextStepOwner::Bot && link.is_some() {
                return Err(fixed_error("a Bot next step carries no link"));
            }
            next_steps.push(TaskDetailNextStep { owner, text, link });
        }
    }
    let failure_reason = match object.get("failure_reason") {
        None => None,
        Some(value) => Some(parse_text(
            value,
            MAX_TASK_DETAIL_FAILURE_REASON_CHARS,
            "failure_reason",
        )?),
    };
    let failure_link = parse_link(
        object.get("failure_link_label"),
        object.get("failure_link_url"),
    )?;
    Ok(PresentTaskStatusCall::Detail {
        task,
        completed,
        next_steps,
        failure_reason,
        failure_link,
    })
}

/// Parses and validates one `present_task_status` call from raw JSON text.
pub fn parse(arguments: &str) -> Result<PresentTaskStatusCall, String> {
    let value: Value =
        serde_json::from_str(arguments).map_err(|_| fixed_error("arguments must be valid JSON"))?;
    parse_value(&value)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_no_bare_object_or_exclusive_min(schema: &Value) {
        match schema {
            Value::Object(map) => {
                assert!(
                    !map.contains_key("exclusiveMinimum"),
                    "avoid exclusiveMinimum for provider portability: {schema}"
                );
                if map.get("type").and_then(Value::as_str) == Some("object") {
                    assert!(
                        map.get("properties")
                            .and_then(Value::as_object)
                            .is_some_and(|props| !props.is_empty()),
                        "avoid bare type:object without properties: {schema}"
                    );
                }
                for value in map.values() {
                    assert_no_bare_object_or_exclusive_min(value);
                }
            }
            Value::Array(items) => {
                for item in items {
                    assert_no_bare_object_or_exclusive_min(item);
                }
            }
            _ => {}
        }
    }

    #[test]
    fn schema_is_compact_and_portable() {
        let spec = present_task_status_spec();
        assert_eq!(spec.name, PRESENT_TASK_STATUS);
        assert_eq!(spec.parameters["additionalProperties"], false);
        assert_eq!(spec.parameters["required"], json!(["mode"]));
        assert_no_bare_object_or_exclusive_min(&spec.parameters);
        let serialized = serde_json::to_string(&spec).expect("serializes");
        assert!(
            !serialized.contains("$ref"),
            "tool schema stays free of $ref"
        );
        assert!(
            serialized.len() <= 2_200,
            "present_task_status ToolSpec must stay <= 2200 bytes (was {})",
            serialized.len()
        );
    }

    #[test]
    fn parse_accepts_three_modes_and_refuses_malformed_calls_without_echo() {
        let task = Id::new();
        let group = Id::new();
        let thread = Id::new();
        let ref_call =
            parse(&json!({"mode": "ref", "task": task}).to_string()).expect("ref parses");
        assert_eq!(ref_call, PresentTaskStatusCall::Ref { task });

        let list_call = parse(
            &json!({
                "mode": "list",
                "title": "Daily",
                "items": [
                    {"task": task, "note": "checking"},
                    {"thread": thread, "group": group}
                ],
                "preserve_order": true,
                "total_count": 5
            })
            .to_string(),
        )
        .expect("list parses");
        assert!(matches!(list_call, PresentTaskStatusCall::List { .. }));

        let detail_call = parse(
            &json!({
                "mode": "detail",
                "completed": [{"text": "Done", "link_label": "PR", "link_url": "https://example.com/pr"}],
                "next_steps": [{"owner": "user", "text": "Decide"}],
                "failure_reason": "broken"
            })
            .to_string(),
        )
        .expect("detail parses");
        assert!(matches!(detail_call, PresentTaskStatusCall::Detail { .. }));

        let secret = "sk-live-do-not-echo-999";
        for leaky in [
            format!("{{\"mode\":\"ref\",\"task\":\"{secret}\"}}"),
            format!("{{\"mode\":\"list\",\"title\":\"T\",\"items\":[{{\"task\":\"{secret}\"}}]}}"),
            format!(
                "{{\"mode\":\"detail\",\"completed\":[{{\"text\":\"x\",\"link_label\":\"x\",\"link_url\":\"https://user:{secret}@example.com\"}}]}}"
            ),
            format!("{{\"mode\":\"ref\",\"task\":\"{task}\",\"{secret}\":1}}"),
            format!("{{{secret}"),
        ] {
            let error = parse(&leaky).expect_err("malformed call must fail");
            assert!(
                !error.contains(secret),
                "present_task_status refusal echoed raw input: {error}"
            );
        }
        for bad in [
            json!({"mode": "ref"}),
            json!({"mode": "ref", "task": task, "title": "x"}),
            json!({"mode": "list", "title": "T", "items": [{"task": task}]}),
            json!({"mode": "list", "title": "T", "items": [{"thread": thread}]}),
            json!({"mode": "list", "title": "T", "items": [{"task": task, "thread": thread, "group": group}]}),
            json!({"mode": "list", "title": "T", "items": [{"task": task}, {"task": task}], "total_count": 2}),
            json!({"mode": "list", "title": "T", "items": [{"task": task}, {"thread": thread, "group": group}], "summary_bar": "yes"}),
            json!({"mode": "list", "title": "T", "items": [{"task": task}, {"thread": thread, "group": group}], "summary_bar": 1}),
            json!({"mode": "list", "title": "T", "items": [{"task": task}, {"thread": thread, "group": group}], "summary_bar": null}),
            json!({"mode": "detail", "completed": [{"text": "x", "link_label": "x"}]}),
            json!({"mode": "detail", "completed": [{"text": "x"}], "next_steps": [{"owner": "bot", "text": "y", "link_label": "L", "link_url": "https://example.com"}]}),
            json!({"mode": "detail", "completed": [{"text": "x", "link_label": "x", "link_url": "javascript:alert(1)"}]}),
            json!({"mode": "detail", "completed": [{"text": "x", "link_label": "x", "link_url": "neha://page/x"}]}),
            json!({"mode": "detail", "task": null, "completed": [{"text": "x"}, {"text": "y"}]}),
            json!({"mode": "detail", "task": "not-a-uuid", "completed": [{"text": "x"}, {"text": "y"}]}),
            json!({"mode": "detail", "task": 1, "completed": [{"text": "x"}, {"text": "y"}]}),
            json!({"mode": "detail", "summary_bar": true, "completed": [{"text": "x"}, {"text": "y"}]}),
            json!({"mode": "ref", "task": task, "title": null}),
        ] {
            assert!(parse(&bad.to_string()).is_err(), "accepted {bad}");
        }
    }

    #[test]
    fn parse_roundtrips_list_summary_bar_and_detail_task() {
        let task = Id::new();
        let group = Id::new();
        let thread = Id::new();
        let items = json!([{"task": task}, {"thread": thread, "group": group}]);

        let list = parse(
            &json!({
                "mode": "list",
                "title": "Daily",
                "items": items,
                "summary_bar": true
            })
            .to_string(),
        )
        .expect("list with summary_bar parses");
        assert_eq!(
            list,
            PresentTaskStatusCall::List {
                title: "Daily".to_owned(),
                items: vec![
                    PresentTaskStatusListItem {
                        task: Some(task),
                        thread: None,
                        group: None,
                        note: None,
                    },
                    PresentTaskStatusListItem {
                        task: None,
                        thread: Some(thread),
                        group: Some(group),
                        note: None,
                    },
                ],
                preserve_order: false,
                total_count: None,
                summary_bar: true,
            }
        );
        let value = list.to_value();
        assert_eq!(value["summary_bar"], json!(true));
        assert_eq!(parse_value(&value).unwrap(), list);

        let list_default =
            parse(&json!({"mode": "list", "title": "Daily", "items": items}).to_string())
                .expect("list without summary_bar parses");
        assert!(matches!(
            list_default,
            PresentTaskStatusCall::List {
                summary_bar: false,
                ..
            }
        ));
        assert!(list_default.to_value().get("summary_bar").is_none());

        let list_false = parse(
            &json!({
                "mode": "list",
                "title": "Daily",
                "items": items,
                "summary_bar": false
            })
            .to_string(),
        )
        .expect("list with false summary_bar parses");
        assert!(matches!(
            list_false,
            PresentTaskStatusCall::List {
                summary_bar: false,
                ..
            }
        ));
        assert!(list_false.to_value().get("summary_bar").is_none());

        let detail = parse(
            &json!({
                "mode": "detail",
                "task": task,
                "completed": [{"text": "One"}, {"text": "Two"}]
            })
            .to_string(),
        )
        .expect("detail with task parses");
        assert_eq!(
            detail,
            PresentTaskStatusCall::Detail {
                task: Some(task),
                completed: vec![
                    TaskDetailCompletedItem {
                        text: "One".to_owned(),
                        link: None,
                    },
                    TaskDetailCompletedItem {
                        text: "Two".to_owned(),
                        link: None,
                    },
                ],
                next_steps: Vec::new(),
                failure_reason: None,
                failure_link: None,
            }
        );
        assert_eq!(detail.to_value()["task"], json!(task));
        assert_eq!(parse_value(&detail.to_value()).unwrap(), detail);

        let detail_default = parse(
            &json!({"mode": "detail", "completed": [{"text": "One"}, {"text": "Two"}]}).to_string(),
        )
        .expect("detail without task parses");
        assert!(matches!(
            detail_default,
            PresentTaskStatusCall::Detail { task: None, .. }
        ));
        assert!(detail_default.to_value().get("task").is_none());
    }
}
