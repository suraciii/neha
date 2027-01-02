//! The `present_action` built-in presentation tool.
//!
//! It paints one quiet navigation bar in the conversation. The target is a
//! closed typed whitelist of real application routes: no free-form URL is
//! accepted, and using one never submits a write.

use neha::record::{
    ActionCardInput, ActionTarget, MAX_ACTION_DESCRIPTION_CHARS, MAX_ACTION_LABEL_CHARS,
    MAX_ACTION_PLUGIN_CHARS, SettingsSection,
};
use serde_json::{Value, json};

use super::ToolSpec;

/// The built-in navigation-only action bar tool.
pub const PRESENT_ACTION: &str = "present_action";

/// Returns the schema of the standalone `present_action` tool.
#[must_use]
pub fn present_action_spec() -> ToolSpec {
    ToolSpec {
        name: PRESENT_ACTION.to_owned(),
        description: "Show a quiet one-line action bar that opens a typed Settings, Plugins, \
                      Automations, Board, Group, or remote-access surface when the User taps it. \
                      Use it when the User must finish a step in the app themselves; tapping \
                      only navigates and never submits a write."
            .to_owned(),
        parameters: json!({
            "type": "object",
            "properties": {
                "target": {
                    "description": "The typed surface the bar opens.",
                    "oneOf": [
                        {
                            "type": "object",
                            "properties": {
                                "kind": {"const": "settings"},
                                "section": {
                                    "type": "string",
                                    "enum": [
                                        "preferences", "models", "computers", "channels",
                                        "approvals", "usage", "vault", "account", "members",
                                        "labs"
                                    ]
                                }
                            },
                            "required": ["kind", "section"],
                            "additionalProperties": false
                        },
                        {
                            "type": "object",
                            "properties": {
                                "kind": {"const": "settings"},
                                "section": {"const": "computers"},
                                "add": {"const": true}
                            },
                            "required": ["kind", "section", "add"],
                            "additionalProperties": false
                        },
                        {
                            "type": "object",
                            "properties": {
                                "kind": {"const": "settings"},
                                "section": {"const": "computers"},
                                "computer_id": {"type": "string", "format": "uuid"}
                            },
                            "required": ["kind", "section", "computer_id"],
                            "additionalProperties": false
                        },
                        {
                            "type": "object",
                            "properties": {"kind": {"const": "remote_access"}},
                            "required": ["kind"],
                            "additionalProperties": false
                        },
                        {
                            "type": "object",
                            "properties": {
                                "kind": {"const": "plugins"},
                                "tab": {"type": "string", "enum": ["discover", "added"]}
                            },
                            "required": ["kind", "tab"],
                            "additionalProperties": false
                        },
                        {
                            "type": "object",
                            "properties": {
                                "kind": {"const": "plugins"},
                                "plugin": {
                                    "type": "string",
                                    "minLength": 1,
                                    "maxLength": MAX_ACTION_PLUGIN_CHARS
                                }
                            },
                            "required": ["kind", "plugin"],
                            "additionalProperties": false
                        },
                        {
                            "type": "object",
                            "properties": {
                                "kind": {"const": "plugins"},
                                "add_url": {
                                    "type": "string",
                                    "maxLength": 512,
                                    "description": "Remote Streamable HTTP MCP server URL (https://, no query, fragment, or credentials)."
                                },
                                "name": {
                                    "type": "string",
                                    "minLength": 1,
                                    "maxLength": MAX_ACTION_PLUGIN_CHARS,
                                    "description": "An optional plugin name to use instead of the discovered one."
                                }
                            },
                            "required": ["kind", "add_url"],
                            "additionalProperties": false
                        },
                        {
                            "type": "object",
                            "properties": {"kind": {"const": "automations"}},
                            "required": ["kind"],
                            "additionalProperties": false
                        },
                        {
                            "type": "object",
                            "properties": {
                                "kind": {"const": "board"},
                                "board_id": {"type": "string", "format": "uuid"},
                                "open": {"type": "string", "enum": ["view", "share"]}
                            },
                            "required": ["kind", "board_id"],
                            "additionalProperties": false
                        },
                        {
                            "type": "object",
                            "properties": {
                                "kind": {"const": "group"},
                                "group_id": {"type": "string", "format": "uuid"},
                                "open": {"type": "string", "enum": ["view", "members"]}
                            },
                            "required": ["kind", "group_id"],
                            "additionalProperties": false
                        }
                    ]
                },
                "label": {
                    "type": "string",
                    "minLength": 1,
                    "maxLength": MAX_ACTION_LABEL_CHARS,
                    "description": "The short label the bar shows."
                },
                "description": {
                    "type": "string",
                    "maxLength": MAX_ACTION_DESCRIPTION_CHARS,
                    "description": "An optional one-line explanation."
                }
            },
            "required": ["target", "label"],
            "additionalProperties": false
        }),
    }
}

/// Parses and validates one `present_action` call strictly.
///
/// The retired `general` Settings section still decodes, so an older Card
/// replays; this gate refuses it so no new Card opens a section the app no
/// longer has.
pub fn parse(arguments: &str) -> Result<ActionCardInput, String> {
    let mut value: Value = serde_json::from_str(arguments).map_err(|error| error.to_string())?;
    if !value.is_object() {
        return Err("present_action arguments must be a JSON object".to_owned());
    }
    if let Some(Value::String(plugin)) = value.pointer_mut("/target/plugin") {
        *plugin = plugin.trim().to_owned();
    }
    let input = ActionCardInput::from_json_value(&value).map_err(|error| error.to_string())?;
    let input = input.normalized();
    input.validate().map_err(|error| error.to_string())?;
    if matches!(
        input.target,
        ActionTarget::Settings {
            section: SettingsSection::General,
            ..
        }
    ) {
        return Err(
            "present_action no longer opens the general Settings section; open `members` for a \
             Space's Members or `preferences` for a personal Local Space"
                .to_owned(),
        );
    }
    Ok(input)
}

#[cfg(test)]
mod tests {
    use super::*;
    use neha::record::{ActionTarget, BoardOpen, GroupOpen, PluginsTab, SettingsSection};

    /// The Settings sections the schema still offers.
    fn offered_sections() -> Vec<String> {
        let spec = present_action_spec();
        spec.parameters["properties"]["target"]["oneOf"][0]["properties"]["section"]["enum"]
            .as_array()
            .expect("the settings section enum")
            .iter()
            .map(|section| section.as_str().expect("a section name").to_owned())
            .collect()
    }

    #[test]
    fn the_schema_is_strict_and_names_every_target_shape() {
        let spec = present_action_spec();
        assert_eq!(spec.name, PRESENT_ACTION);
        assert!(!super::super::is_space_management(PRESENT_ACTION));
        assert_eq!(spec.parameters["additionalProperties"], false);
        assert_eq!(spec.parameters["required"], json!(["target", "label"]));
        let shapes = spec.parameters["properties"]["target"]["oneOf"]
            .as_array()
            .expect("oneOf shapes");
        assert_eq!(shapes.len(), 10);
        for shape in shapes {
            assert_eq!(shape["additionalProperties"], false);
            assert!(
                shape["required"]
                    .as_array()
                    .is_some_and(|required| required.contains(&json!("kind")))
            );
        }
        assert!(shapes.iter().any(|shape| {
            shape["properties"]["kind"]["const"] == "plugins"
                && shape["properties"]["add_url"]["type"] == "string"
                && shape["required"] == json!(["kind", "add_url"])
        }));
        // The retired General section stays decodable for old Cards but is
        // no longer offered to the Model.
        assert!(!offered_sections().contains(&"general".to_owned()));
        assert!(offered_sections().contains(&"members".to_owned()));
    }

    #[test]
    fn parse_accepts_every_typed_target_and_normalizes_text() {
        let board = neha::id::Id::new();
        let group = neha::id::Id::new();
        let accepted = [
            json!({"target":{"kind":"settings","section":"preferences"},"label":" Open "}),
            json!({"target":{"kind":"settings","section":"models"},"label":"Open","description":" Choose a model "}),
            json!({"target":{"kind":"settings","section":"computers","add":true},"label":"Add"}),
            json!({"target":{"kind":"settings","section":"channels"},"label":"Connect"}),
            json!({"target":{"kind":"settings","section":"approvals"},"label":"Approve"}),
            json!({"target":{"kind":"settings","section":"usage"},"label":"Usage"}),
            json!({"target":{"kind":"settings","section":"vault"},"label":"Vault"}),
            json!({"target":{"kind":"settings","section":"account"},"label":"Account"}),
            json!({"target":{"kind":"settings","section":"members"},"label":"Members"}),
            json!({"target":{"kind":"remote_access"},"label":"Remote"}),
            json!({"target":{"kind":"plugins","tab":"discover"},"label":"Discover"}),
            json!({"target":{"kind":"plugins","tab":"added"},"label":"Added"}),
            json!({"target":{"kind":"plugins","plugin":"linear"},"label":"Linear"}),
            json!({"target":{"kind":"plugins","plugin":"my plugin"},"label":"Plugin"}),
            json!({"target":{"kind":"plugins","add_url":"https://api.alphapilot.tech/mcp"},"label":"Add"}),
            json!({"target":{"kind":"plugins","add_url":"https://api.alphapilot.tech/mcp","name":"AlphaPilot"},"label":"Add"}),
            json!({"target":{"kind":"automations"},"label":"Automations"}),
            json!({"target":{"kind":"board","board_id":board},"label":"Board"}),
            json!({"target":{"kind":"board","board_id":board,"open":"share"},"label":"Share"}),
            json!({"target":{"kind":"group","group_id":group},"label":"Group"}),
            json!({"target":{"kind":"group","group_id":group,"open":"members"},"label":"Members"}),
            json!({"target":{"kind":"settings","section":"labs"},"label":"Labs"}),
        ];
        for arguments in &accepted {
            let input = parse(&arguments.to_string()).unwrap_or_else(|error| {
                panic!("{arguments} refused: {error}");
            });
            assert_eq!(input.label, input.label.trim());
            if let Some(description) = &input.description {
                assert_eq!(description, description.trim());
            }
        }
        let input = parse(&accepted[1].to_string()).unwrap();
        assert_eq!(
            input.target,
            ActionTarget::Settings {
                section: SettingsSection::Models,
                add: false,
                computer_id: None,
            }
        );
        assert_eq!(input.description.as_deref(), Some("Choose a model"));
        assert_eq!(
            parse(&accepted[18].to_string()).unwrap().target,
            ActionTarget::Board {
                board_id: board,
                open: BoardOpen::Share,
            }
        );
        assert_eq!(
            parse(&accepted[19].to_string()).unwrap().target,
            ActionTarget::Group {
                group_id: group,
                open: GroupOpen::View,
            }
        );
        assert_eq!(
            parse(&accepted[20].to_string()).unwrap().target,
            ActionTarget::Group {
                group_id: group,
                open: GroupOpen::Members,
            }
        );
        assert_eq!(
            parse(&accepted[15].to_string()).unwrap().target,
            ActionTarget::PluginAddUrl {
                add_url: "https://api.alphapilot.tech/mcp".to_owned(),
                name: Some("AlphaPilot".to_owned()),
            }
        );
        assert_eq!(
            parse(&accepted[10].to_string()).unwrap().target,
            ActionTarget::PluginsTab {
                tab: PluginsTab::Discover,
            }
        );
        let plugin = parse(
            &json!({"target":{"kind":"plugins","plugin":" linear "},"label":"Linear"}).to_string(),
        )
        .unwrap();
        assert_eq!(
            plugin.target,
            ActionTarget::Plugin {
                plugin: "linear".to_owned(),
            }
        );
        let spaced = parse(
            &json!({"target":{"kind":"plugins","plugin":"my plugin"},"label":"Plugin"}).to_string(),
        )
        .unwrap();
        assert_eq!(
            spaced.target,
            ActionTarget::Plugin {
                plugin: "my plugin".to_owned(),
            },
            "ordinary internal spaces match the record validator and client parser"
        );
        let named = parse(
            &json!({
                "target":{
                    "kind":"plugins",
                    "add_url":"https://api.alphapilot.tech/mcp",
                    "name":" AlphaPilot ",
                },
                "label":"Add",
            })
            .to_string(),
        )
        .unwrap();
        assert_eq!(
            named.target,
            ActionTarget::PluginAddUrl {
                add_url: "https://api.alphapilot.tech/mcp".to_owned(),
                name: Some("AlphaPilot".to_owned()),
            }
        );
    }

    #[test]
    fn parse_refuses_the_retired_general_section_and_names_the_replacement() {
        let error = parse(
            &json!({"target":{"kind":"settings","section":"general"},"label":"General"})
                .to_string(),
        )
        .expect_err("the general section is retired");
        assert!(
            error.contains("no longer opens the general Settings section"),
            "{error}"
        );
        assert!(
            error.contains("`members`") && error.contains("`preferences`"),
            "{error}"
        );
        // The record still decodes the old target, so a historical Card replays.
        let old = json!({"target":{"kind":"settings","section":"general"},"label":"General"});
        let input = ActionCardInput::from_json_value(&old).expect("an old general Card decodes");
        assert_eq!(
            input.target,
            ActionTarget::Settings {
                section: SettingsSection::General,
                add: false,
                computer_id: None,
            }
        );
    }

    #[test]
    fn schema_declares_computer_id_target_variant() {
        let spec = present_action_spec();
        let variants = spec.parameters["properties"]["target"]["oneOf"]
            .as_array()
            .expect("target oneOf");
        assert!(
            variants.iter().any(|variant| {
                variant["properties"]["kind"]["const"] == "settings"
                    && variant["properties"]["section"]["const"] == "computers"
                    && variant["properties"]["computer_id"]["format"] == "uuid"
            }),
            "present_action schema must expose the computer_id settings target"
        );
    }

    #[test]
    fn parse_refuses_free_form_urls_unknown_fields_nulls_and_bad_bounds() {
        let board = neha::id::Id::new();
        for arguments in [
            json!({"target":{"kind":"settings","section":"billing"},"label":"Open"}),
            json!({"target":{"kind":"settings","section":"general"},"label":"Open"}),
            json!({"target":{"kind":"settings","section":"models","add":true},"label":"Open"}),
            json!({"target":{"kind":"settings","section":"computers","add":false},"label":"Open"}),
            json!({"target":{"kind":"remote_access","url":"https://example.com"},"label":"Open"}),
            json!({"target":{"kind":"url","url":"https://example.com"},"label":"Open"}),
            json!({"target":{"kind":"plugins"},"label":"Open"}),
            json!({"target":{"kind":"plugins","tab":"discover","plugin":"linear"},"label":"Open"}),
            json!({"target":{"kind":"plugins","plugin":""},"label":"Open"}),
            json!({"target":{"kind":"plugins","plugin":"a\nb"},"label":"Open"}),
            json!({"target":{"kind":"plugins","plugin":"a\u{200B}b"},"label":"Open"}),
            json!({"target":{"kind":"plugins","plugin":"a".repeat(81)},"label":"Open"}),
            json!({"target":{"kind":"plugins","add_url":"https://api.alphapilot.tech/mcp","tab":"discover"},"label":"Open"}),
            json!({"target":{"kind":"plugins","add_url":"https://api.alphapilot.tech/mcp","plugin":"linear"},"label":"Open"}),
            json!({"target":{"kind":"plugins","name":"AlphaPilot"},"label":"Open"}),
            json!({"target":{"kind":"plugins","add_url":"http://api.alphapilot.tech/mcp"},"label":"Open"}),
            json!({"target":{"kind":"plugins","add_url":"https://api.alphapilot.tech/mcp?key=1"},"label":"Open"}),
            json!({"target":{"kind":"plugins","add_url":"https://api.alphapilot.tech/mcp#fragment"},"label":"Open"}),
            json!({"target":{"kind":"plugins","add_url":"https://user:token@api.alphapilot.tech/mcp"},"label":"Open"}),
            json!({"target":{"kind":"plugins","add_url":"https://api.alphapilot.tech/mcp","name":"has\nnewline"},"label":"Open"}),
            json!({"target":{"kind":"automations"},"label":"Open","description":null}),
            json!({"target":null,"label":"Open"}),
            json!({"target":{"kind":"settings","section":"computers","add":null},"label":"Open"}),
            json!({"target":{"kind":"board","board_id":board,"open":null},"label":"Open"}),
            json!({"target":{"kind":"group","group_id":board,"open":null},"label":"Open"}),
            json!({"target":{"kind":"plugins","tab":null},"label":"Open"}),
            json!({"target":{"kind":"plugins","plugin":null},"label":"Open"}),
            json!({"target":{"kind":"plugins","add_url":null},"label":"Open"}),
            json!({"target":{"kind":"plugins","add_url":"https://api.alphapilot.tech/mcp","name":null},"label":"Open"}),
            json!({"target":{"kind":"board","board_id":"not-an-id"},"label":"Open"}),
            json!({"target":{"kind":"board","board_id":board,"open":"edit"},"label":"Open"}),
            json!({"target":{"kind":"board","board_id":board,"url":"https://x"},"label":"Open"}),
            json!({"target":{"kind":"group","group_id":board,"open":"share"},"label":"Open"}),
            json!({"target":{"kind":"automations"},"label":""}),
            json!({"target":{"kind":"automations"},"label":"a".repeat(41)}),
            json!({"target":{"kind":"automations"},"label":"Open","description":"a".repeat(101)}),
            json!({"target":{"kind":"automations"},"label":"Open\nnext"}),
            json!({"target":{"kind":"automations"},"label":"Open","url":"https://x"}),
            json!({"target":{"kind":"automations"},"label":"Open","extra":true}),
            json!({"label":"Open"}),
            json!({"target":{"kind":"automations"}}),
            json!(["automations"]),
        ] {
            assert!(
                parse(&arguments.to_string()).is_err(),
                "present_action accepted {arguments}"
            );
        }
        assert!(parse("not json").is_err());
        assert!(parse("[]").is_err());
    }
}
