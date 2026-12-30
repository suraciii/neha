//! Private solo Board and Group creation tools for non-Primary Bots.
//!
//! In an owner's 1:1 attended Chat, a non-Primary Bot may upgrade the current
//! work into a private Board (owned by the acting User, with this Bot as the
//! sole claimant/member) or a private Group (owned by the acting User, with
//! this Bot as the sole Bot member). Neither tool exposes the Space directory,
//! other Users, other Bots, or public sharing—those stay strictly with the
//! Primary Bot's Space management.

use neha::id::Id;
use neha::record::{
    MAX_BOARD_CANVAS_BYTES, MAX_DESCRIPTION_CHARS, MAX_GROUP_CANVAS_BYTES, MAX_MESSAGE_FILES,
    TaskState,
};
use serde::Deserialize;
use serde_json::json;

use super::ToolSpec;
use super::task::{
    check_draft_or_ready, normalize_task_title, task_backlog_state_schema, task_title_schema,
};

/// Creates a private Board owned by the acting User with this Bot as claimant.
pub const CREATE_BOARD: &str = "create_board";

/// Creates a private Group owned by the acting User with this Bot as member.
pub const CREATE_GROUP: &str = "create_group";

/// Lists Groups and standalone Boards shared between the acting User and this Bot.
pub const LIST_MY_GROUPS: &str = "list_my_groups";

/// Creates a tracked Task (and its Thread) in one of those Groups from a 1:1
/// Chat, posting a clickable Task Card back into the 1:1 Chat.
pub const CREATE_TASK: &str = "create_task";

/// Every self-container tool, in offer order.
pub const SELF_CONTAINER_NAMES: [&str; 4] =
    [CREATE_BOARD, CREATE_GROUP, LIST_MY_GROUPS, CREATE_TASK];

/// Returns whether a tool name is one of the self-container tools.
#[must_use]
pub fn is_self_container(name: &str) -> bool {
    SELF_CONTAINER_NAMES.contains(&name)
}

/// Arguments of `create_board`.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SelfCreateBoardArguments {
    /// The Board's display name.
    pub name: String,
    /// Optional short discovery description.
    #[serde(default)]
    pub description: Option<String>,
    /// Optional initial Markdown Canvas written once the Board exists.
    #[serde(default)]
    pub canvas: Option<String>,
    /// Optional short tags to organize the Board.
    #[serde(default)]
    pub tags: Vec<String>,
}

/// Arguments of `create_group`.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SelfCreateGroupArguments {
    /// The Group's display name.
    pub name: String,
    /// Optional short discovery description.
    #[serde(default)]
    pub description: Option<String>,
    /// Optional initial Markdown Canvas written once the Group exists.
    #[serde(default)]
    pub canvas: Option<String>,
}

/// Arguments of `create_task` (creating a Group Task from a 1:1 Chat).
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SelfCreateTaskArguments {
    /// The target Group (or standalone Board) shared by the User and this Bot.
    pub group: Id,
    /// Optional concise readable Task title.
    #[serde(default)]
    pub title: Option<String>,
    /// The Task's initial Thread message (self-contained context).
    pub text: String,
    /// Initial state (`draft` or `ready`), defaulting to `ready`.
    #[serde(default)]
    pub state: Option<TaskState>,
    /// When `state == draft`, queue an immediate alignment Run on the new Thread.
    #[serde(default)]
    pub start_run: bool,
    /// Optional assignee Bot (defaults to this Bot).
    #[serde(default)]
    pub assignee: Option<Id>,
    /// Optional labels.
    #[serde(default)]
    pub tags: Vec<String>,
    /// Optional dependency Task ids in the same Group.
    #[serde(default)]
    pub needs: Vec<Id>,
    /// Optional File ids from this Chat to forward onto the new Task's root Message.
    #[serde(default)]
    pub file_ids: Vec<Id>,
}

/// One parsed self-container call.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SelfContainerCall {
    /// Creates a private solo Board with this Bot as claimant.
    CreateBoard(SelfCreateBoardArguments),
    /// Creates a private solo Group with this Bot as member.
    CreateGroup(SelfCreateGroupArguments),
    /// Lists unarchived Groups where both this Bot and the acting User may post.
    ListMyGroups {
        /// Whether archived containers are included (read-only); default false.
        include_archived: bool,
    },
    /// Creates a Task + Thread in a shared Group and posts a Task Card into the 1:1 Chat.
    CreateTask(SelfCreateTaskArguments),
}

/// Returns the schemas for `create_board`, `create_group`, `list_my_groups`, and `create_task`.
#[must_use]
pub fn self_container_specs() -> Vec<ToolSpec> {
    vec![
        create_board_spec(),
        create_group_spec(),
        list_my_groups_spec(),
        create_task_spec(),
    ]
}

/// Returns the schemas of the `containers` group's write tools.
///
/// `list_my_groups` is offered directly in a 1:1 Chat, so the on-demand group
/// carries only the writes and `present_action` (added by the catalog).
#[must_use]
pub fn self_container_write_specs() -> Vec<ToolSpec> {
    vec![create_board_spec(), create_group_spec(), create_task_spec()]
}

/// Schema of `create_board`.
#[must_use]
pub fn create_board_spec() -> ToolSpec {
    ToolSpec {
        name: CREATE_BOARD.to_owned(),
        description: "Create a private Board for ongoing work with this Bot (owned by the User, \
                      with this Bot as claimant). For shared Boards, other Bots, or Space-wide \
                      management, ask the User or their Primary Bot."
            .to_owned(),
        parameters: json!({
            "type": "object",
            "properties": {
                "name": {
                    "type": "string",
                    "minLength": 1,
                    "description": "The Board's name."
                },
                "description": {
                    "type": "string",
                    "maxLength": MAX_DESCRIPTION_CHARS,
                    "description": "An optional short one-line summary of what this Board holds."
                },
                "canvas": {
                    "type": "string",
                    "description": "Optional initial Markdown Canvas content for the Board."
                },
                "tags": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": "Optional short tags for organizing the Board."
                }
            },
            "required": ["name"],
            "additionalProperties": false
        }),
    }
}

/// Schema of `create_group`.
#[must_use]
pub fn create_group_spec() -> ToolSpec {
    ToolSpec {
        name: CREATE_GROUP.to_owned(),
        description: "Create a private Group for the User and this Bot (separate Threads, \
                      optional Canvas, and Tasks). To add other Bots or members, use \
                      `present_action` or ask the Primary Bot."
            .to_owned(),
        parameters: json!({
            "type": "object",
            "properties": {
                "name": {
                    "type": "string",
                    "minLength": 1,
                    "description": "The Group's name."
                },
                "description": {
                    "type": "string",
                    "maxLength": MAX_DESCRIPTION_CHARS,
                    "description": "An optional short one-line summary of this Group's purpose."
                },
                "canvas": {
                    "type": "string",
                    "description": "Optional initial Markdown Canvas content for the Group."
                }
            },
            "required": ["name"],
            "additionalProperties": false
        }),
    }
}

/// Schema of `list_my_groups`.
#[must_use]
pub fn list_my_groups_spec() -> ToolSpec {
    ToolSpec {
        name: LIST_MY_GROUPS.to_owned(),
        description: "List Groups and standalone Boards where both this Bot and the acting User \
                      can read, so you can pick a container before reading it with group_read, \
                      group_search, canvas_read, task_list, or library_search, or before \
                      creating a Task or new Group. Archived containers are hidden unless \
                      include_archived is true."
            .to_owned(),
        parameters: json!({
            "type": "object",
            "properties": {
                "include_archived": {
                    "type": "boolean",
                    "description": "Include archived Groups and Boards (read-only); default false."
                }
            },
            "additionalProperties": false
        }),
    }
}

/// Schema of `create_task`.
#[must_use]
pub fn create_task_spec() -> ToolSpec {
    ToolSpec {
        name: CREATE_TASK.to_owned(),
        description: "Create a Task and Thread in a shared Group (from `list_my_groups` or \
                      `create_group`) and post a clickable Task Card into this Chat. Use \
                      state=\"draft\" (with optional start_run=true) or \"ready\"."
            .to_owned(),
        parameters: json!({
            "type": "object",
            "properties": {
                "group": {
                    "type": "string",
                    "description": "Target Group id from `list_my_groups` or `create_group`."
                },
                "title": task_title_schema(),
                "text": {
                    "type": "string",
                    "minLength": 1,
                    "description": "Self-contained initial Thread message describing the Task."
                },
                "state": task_backlog_state_schema(),
                "start_run": {
                    "type": "boolean",
                    "description": "When state=\"draft\", start an immediate alignment Run on the new Thread without claiming."
                },
                "assignee": {
                    "type": "string",
                    "description": "Optional Bot id in that Group (defaults to this Bot)."
                },
                "tags": {
                    "type": "array",
                    "items": { "type": "string" }
                },
                "needs": {
                    "type": "array",
                    "items": { "type": "string" }
                },
                "file_ids": {
                    "type": "array",
                    "maxItems": MAX_MESSAGE_FILES,
                    "items": { "type": "string", "format": "uuid" },
                    "description": "Optional File ids from this Chat to attach to the new Task's root Message."
                }
            },
            "required": ["group", "text"],
            "additionalProperties": false
        }),
    }
}

/// Maximum character length for a Board or Group name.
const MAX_CONTAINER_NAME_CHARS: usize = 80;
/// Maximum number of tags on a Board.
const MAX_BOARD_TAGS: usize = 16;
/// Maximum character length of a single Board tag.
const MAX_BOARD_TAG_CHARS: usize = 40;

/// Parses and validates one self-container call strictly.
pub fn parse_self_container(name: &str, arguments: &str) -> Result<SelfContainerCall, String> {
    match name {
        CREATE_BOARD => {
            let mut args: SelfCreateBoardArguments =
                serde_json::from_str(arguments).map_err(|error| error.to_string())?;
            args.name = args.name.trim().to_owned();
            if args.name.is_empty() {
                return Err("a Board needs a name".to_owned());
            }
            if args.name.chars().count() > MAX_CONTAINER_NAME_CHARS
                || args.name.chars().any(char::is_control)
            {
                return Err(format!(
                    "a Board name is at most {MAX_CONTAINER_NAME_CHARS} characters with no control characters"
                ));
            }
            if args.description.is_some() {
                neha::record::validate_description(
                    args.description.as_deref().map(str::trim),
                    false,
                )
                .map_err(|error| error.to_string())?;
                args.description = args
                    .description
                    .map(|value| value.trim().to_owned())
                    .filter(|value| !value.is_empty());
            }
            if args.canvas.as_ref().is_some_and(|content| {
                content.len() > MAX_BOARD_CANVAS_BYTES || content.contains('\0')
            }) {
                return Err(
                    "a Board Canvas holds at most 64 KiB of Markdown without NUL".to_owned(),
                );
            }
            let mut seen = std::collections::HashSet::new();
            let mut tags = Vec::with_capacity(args.tags.len());
            for raw in &args.tags {
                let tag = raw.trim();
                if tag.is_empty()
                    || tag.chars().count() > MAX_BOARD_TAG_CHARS
                    || tag.chars().any(char::is_control)
                {
                    return Err(format!(
                        "Board tags must be 1..={MAX_BOARD_TAG_CHARS} characters with no control characters"
                    ));
                }
                if seen.insert(tag.to_owned()) {
                    tags.push(tag.to_owned());
                }
            }
            if tags.len() > MAX_BOARD_TAGS {
                return Err(format!("a Board takes at most {MAX_BOARD_TAGS} tags"));
            }
            args.tags = tags;
            Ok(SelfContainerCall::CreateBoard(args))
        }
        CREATE_GROUP => {
            let mut args: SelfCreateGroupArguments =
                serde_json::from_str(arguments).map_err(|error| error.to_string())?;
            args.name = args.name.trim().to_owned();
            if args.name.is_empty() {
                return Err("a Group needs a name".to_owned());
            }
            if args.name.chars().count() > MAX_CONTAINER_NAME_CHARS
                || args.name.chars().any(char::is_control)
            {
                return Err(format!(
                    "a Group name is at most {MAX_CONTAINER_NAME_CHARS} characters with no control characters"
                ));
            }
            if args.description.is_some() {
                neha::record::validate_description(
                    args.description.as_deref().map(str::trim),
                    false,
                )
                .map_err(|error| error.to_string())?;
                args.description = args
                    .description
                    .map(|value| value.trim().to_owned())
                    .filter(|value| !value.is_empty());
            }
            if args.canvas.as_ref().is_some_and(|content| {
                content.len() > MAX_GROUP_CANVAS_BYTES || content.contains('\0')
            }) {
                return Err(
                    "a Group Canvas holds at most 64 KiB of Markdown without NUL".to_owned(),
                );
            }
            Ok(SelfContainerCall::CreateGroup(args))
        }
        LIST_MY_GROUPS => {
            #[derive(Deserialize)]
            #[serde(deny_unknown_fields)]
            struct ListMyGroupsArguments {
                #[serde(default)]
                include_archived: bool,
            }
            let args: ListMyGroupsArguments =
                serde_json::from_str(arguments).map_err(|error| error.to_string())?;
            Ok(SelfContainerCall::ListMyGroups {
                include_archived: args.include_archived,
            })
        }
        CREATE_TASK => {
            let mut args: SelfCreateTaskArguments =
                serde_json::from_str(arguments).map_err(|error| error.to_string())?;
            if args.text.trim().is_empty() {
                return Err("create_task needs text".to_owned());
            }
            args.title = normalize_task_title(args.title)?;
            if let Some(state) = args.state {
                check_draft_or_ready(state)?;
            }
            if args.start_run && args.state != Some(TaskState::Draft) {
                return Err("start_run is only valid when state is \"draft\"".to_owned());
            }
            if args.file_ids.len() > MAX_MESSAGE_FILES {
                return Err(format!(
                    "create_task accepts at most {MAX_MESSAGE_FILES} file_ids"
                ));
            }
            Ok(SelfContainerCall::CreateTask(args))
        }
        _ => Err(format!("unknown self-container tool {name}")),
    }
}
