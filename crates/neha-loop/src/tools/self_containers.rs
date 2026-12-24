//! Private solo Board and Group creation tools for non-Primary Bots.
//!
//! In an owner's 1:1 attended Chat, a non-Primary Bot may upgrade the current
//! work into a private Board (owned by the acting User, with this Bot as the
//! sole claimant/member) or a private Group (owned by the acting User, with
//! this Bot as the sole Bot member). Neither tool exposes the Space directory,
//! other Users, other Bots, or public sharing—those stay strictly with the
//! Primary Bot's Space management.

use neha::record::{MAX_BOARD_CANVAS_BYTES, MAX_DESCRIPTION_CHARS};
use serde::Deserialize;
use serde_json::json;

use super::ToolSpec;

/// Creates a private Board owned by the acting User with this Bot as claimant.
pub const CREATE_BOARD: &str = "create_board";

/// Creates a private Group owned by the acting User with this Bot as member.
pub const CREATE_GROUP: &str = "create_group";

/// Every self-container creation tool, in offer order.
pub const SELF_CONTAINER_NAMES: [&str; 2] = [CREATE_BOARD, CREATE_GROUP];

/// Returns whether a tool name is one of the self-container creation tools.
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
}

/// One parsed self-container creation call.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SelfContainerCall {
    /// Creates a private solo Board with this Bot as claimant.
    CreateBoard(SelfCreateBoardArguments),
    /// Creates a private solo Group with this Bot as member.
    CreateGroup(SelfCreateGroupArguments),
}

/// Returns the schemas for `create_board` and `create_group`.
#[must_use]
pub fn self_container_specs() -> Vec<ToolSpec> {
    vec![create_board_spec(), create_group_spec()]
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
        description: "Create a private Group containing the User and this Bot (for organizing \
                      work into separate Threads). To add other Bots or teammates, follow up \
                      with `present_action` (`group`, `open: \"members\"`) or ask the Primary Bot."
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
                }
            },
            "required": ["name"],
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

/// Parses and validates one `create_board` or `create_group` call strictly.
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
            Ok(SelfContainerCall::CreateGroup(args))
        }
        _ => Err(format!("unknown self-container tool {name}")),
    }
}
