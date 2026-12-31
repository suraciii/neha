//! The Vault tools: the credential request and listing, their schemas,
//! the calls they parse into, and the text the Model reads back.

use std::collections::BTreeMap;

use neha::vault::{VaultKind, VaultSchema, VaultTemplate, VaultVariable};
use serde::Deserialize;
use serde_json::json;

use crate::model::ToolSpec;
use neha::tool::{DELETE_CREDENTIAL, LIST_CREDENTIALS, REQUEST_CREDENTIAL};

use super::EmptyArguments;

/// The credential tools, which the Space answers from its Vault.
pub const CREDENTIAL_NAMES: [&str; 2] = [REQUEST_CREDENTIAL, LIST_CREDENTIALS];

/// What one Vault tool call asks for.
#[derive(Clone, Debug, PartialEq)]
pub enum VaultCall {
    /// Ask the acting User for one entry.
    Request {
        /// The card's title.
        label: String,
        /// Why the Bot asks.
        purpose: String,
        /// The kind of entry.
        kind: VaultKind,
        /// The name the entry takes; absent when `ephemeral_only` lets the
        /// Space derive a one-off identifier.
        name: Option<String>,
        /// Whether the request may replace an entry of this name.
        replace: bool,
        /// Whether the request collects a one-off value that must never be
        /// saved to the Vault or reuse an existing entry.
        ephemeral_only: bool,
        /// The built-in shape the request starts from, when it names one.
        ///
        /// `None` is the single-value `secret` entry every earlier request
        /// asked for; `Some(VaultTemplate::Custom)` takes its shape from
        /// [`Self::Request::schema`].
        template: Option<VaultTemplate>,
        /// The fields a custom entry declares.
        ///
        /// The loop parses and keeps this shape; whether it is usable next to
        /// a template is the Space's decision.
        schema: Option<VaultSchema>,
        /// The non-secret values a card starts with, keyed by property name.
        defaults: Option<BTreeMap<String, serde_json::Value>>,
    },
    /// List the entries the Bot may use.
    List,
    /// Delete one entry the Bot may use.
    Delete {
        /// The entry's name.
        name: String,
    },
}

// A schema holds JSON values, which compare totally. The marker keeps the
// calls comparable by `Eq` for the record tools that carry them.
impl Eq for VaultCall {}

/// The text the Model reads after the User saved a credential request.
///
/// The saved request's answer is derived from its name the same way every
/// time, so a replay returns the result the Model read first.
#[must_use]
pub fn request_output(name: &str) -> String {
    format!("Saved the Vault entry \"{name}\". Its value never enters this conversation.")
}

/// One entry a Bot may use, as the Vault tools report it.
///
/// It holds only what a Bot may read: the entry's name, its label, its
/// template, its hint, its non-secret values, and where its secret fields are
/// delivered. No secret value is part of it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ListedCredential {
    /// The entry's name, which also derives its variables.
    pub name: String,
    /// The title the User gave the entry.
    pub label: String,
    /// The built-in shape, or `None` for the single-value secret entry.
    pub template: Option<VaultTemplate>,
    /// When to use the entry.
    pub hint: String,
    /// The non-secret fields the entry holds.
    pub values: BTreeMap<String, serde_json::Value>,
    /// Where the entry's secret fields reach an action.
    pub variables: Vec<VaultVariable>,
}

/// The text the Model reads for one Vault listing.
///
/// A listing with no entry says so directly instead of returning an empty
/// header; the Bot reads the difference without parsing. Every other listing
/// names each entry's name, template, label, hint, non-secret values, and
/// delivery in a fixed order, so a replay reads the same text. A missing label
/// drops the label and its separator, a missing hint drops the dash that
/// introduces it, and an entry with neither ends its line at the template.
#[must_use]
pub fn list_output(entries: &[ListedCredential]) -> String {
    if entries.is_empty() {
        return "The Vault holds no entry you may use.".to_owned();
    }
    let mut text = String::from("The Vault holds these entries you may use:");
    for entry in entries {
        let template = entry.template.unwrap_or(VaultTemplate::Secret);
        text.push_str(&format!("\n- {} ({template})", entry.name));
        match (entry.label.is_empty(), entry.hint.is_empty()) {
            (false, false) => {
                text.push_str(&format!(": {} — {}", entry.label, entry.hint));
            }
            (false, true) => text.push_str(&format!(": {}", entry.label)),
            (true, false) => text.push_str(&format!(": {}", entry.hint)),
            (true, true) => {}
        }
        push_values(&mut text, &entry.values, "  ");
        push_variables(&mut text, &entry.variables, "  ");
    }

    text
}

/// The text the Model reads when a request is answered by an entry.
///
/// The same text answers a newly saved entry and an existing entry the User
/// let this Run reuse: the Bot reads where the secret fields arrive, never
/// their values.
#[must_use]
pub fn granted_output(entry: &ListedCredential) -> String {
    let mut text = format!(
        "The Vault entry \"{}\" is saved and authorized.",
        entry.name
    );
    push_values(&mut text, &entry.values, "");
    push_variables(&mut text, &entry.variables, "");
    text.push_str("\nIts secret values never enter this conversation.");

    text
}

/// Appends one entry's non-secret values, sorted by key and rendered as JSON.
fn push_values(text: &mut String, values: &BTreeMap<String, serde_json::Value>, indent: &str) {
    if values.is_empty() {
        return;
    }
    let rendered: Vec<String> = values
        .iter()
        .map(|(key, value)| format!("{key}={value}"))
        .collect();
    text.push_str(&format!("\n{indent}values: {}", rendered.join(", ")));
}

/// Appends where one entry's secret fields are delivered, in a fixed order.
fn push_variables(text: &mut String, variables: &[VaultVariable], indent: &str) {
    let mut variables: Vec<&VaultVariable> = variables.iter().collect();
    variables.sort_by(|left, right| {
        left.variable
            .cmp(&right.variable)
            .then(left.file.cmp(&right.file))
    });
    for variable in variables {
        let delivery = if variable.file { "file_env" } else { "env" };
        text.push_str(&format!("\n{indent}{delivery}: {}", variable.variable));
    }
}

/// Returns the Vault tool schemas.
pub(super) fn vault_specs() -> Vec<ToolSpec> {
    vec![
        ToolSpec {
            name: REQUEST_CREDENTIAL.to_owned(),
            description: "Ask the User for a credential, contact details, or one-off \
                          secure input. For multi-step login, ask only the current step's \
                          fields; after an authentication failure, re-request with \
                          `replace: true` and a clear `label`. Use `ephemeral_only: true` \
                          for one-time codes."
                .to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "label": {
                        "type": "string",
                        "description": "The card's title the User reads; use a clear, specific title, especially when re-requesting after an authentication failure."
                    },
                    "purpose": {
                        "type": "string",
                        "description": "Why you need it and what you will use it for."
                    },
                    "kind": {
                        "type": "string",
                        "enum": ["secret"],
                        "description": "Optional entry kind; defaults to `secret`."
                    },
                    "name": {
                        "type": "string",
                        "description": "The entry's name (lower-case letters, digits, and dashes). Required unless `ephemeral_only` is true."
                    },
                    "replace": {
                        "type": "boolean",
                        "description": "Set true to replace an existing entry of this name instead of refusing the request; required when re-requesting a login after an authentication failure, with a clear `label`."
                    },
                    "ephemeral_only": {
                        "type": "boolean",
                        "description": "Collect a one-off answer for this Run only (such as an SMS/email OTP or single-step confirmation). Never saved to the Vault and never reuses an existing entry; `name` may be omitted."
                    },
                    "template": {
                        "type": "string",
                        "enum": ["secret", "ssh", "login", "database", "contact", "card", "custom"],
                        "description": "A built-in entry shape; use `contact` for plain contact details (name, phone, email, address), or omit it for a single secret value."
                    },
                    "schema": {
                        "type": "object",
                        "description": "A custom entry's flat JSON Schema: object type, an ordered `fields` array, and required names. Do not combine with a built-in `template` (omit `template` or use `custom`).",
                        "properties": {
                            "type": {
                                "type": "string",
                                "enum": ["object"]
                            },
                            "fields": {
                                "type": "array",
                                "minItems": 1,
                                "maxItems": 12,
                                "items": {
                                    "type": "object",
                                    "properties": {
                                        "key": {"type": "string"},
                                        "type": {
                                            "type": "string",
                                            "enum": ["string", "integer", "number", "boolean"]
                                        },
                                        "title": {"type": "string"},
                                        "description": {"type": "string"},
                                        "default": {},
                                        "enum": {
                                            "type": "array",
                                            "items": {"type": "string"}
                                        },
                                        "format": {
                                            "type": "string",
                                            "enum": ["uri", "email", "multiline", "one_time_code", "card_number", "plain_secret"],
                                            "description": "Field format hint; use `one_time_code` for SMS or email verification codes (OTP) and `plain_secret` for long secret numbers such as government ID or passport numbers that stay visible while typed and are sealed on submit."
                                        },
                                        "x-secret": {
                                            "type": "boolean",
                                            "description": "Set true ONLY for values whose exposure risks misuse or loss: passwords, tokens, API keys, private keys, OTP codes, payment card numbers/CVV, and government ID numbers (such as national ID or passport). Leave false (default) for ordinary readable details such as name, phone number, email, address, username, or site URL so the User types them in plain text and you can read and reuse them."
                                        }
                                    },
                                    "required": ["key", "title", "type"],
                                    "additionalProperties": false
                                }
                            },
                            "required": {
                                "type": "array",
                                "items": {"type": "string"}
                            }
                        },
                        "required": ["type", "fields"],
                        "additionalProperties": false
                    },
                    "defaults": {
                        "type": "object",
                        "description": "Prefilled values for known non-secret fields (such as site URL, name, phone, or email the User already shared), keyed by property name."
                    }
                },
                "required": ["label", "purpose"],
                "additionalProperties": false
            }),
        },
        ToolSpec {
            name: LIST_CREDENTIALS.to_owned(),
            description: "List the Vault entries you may use, with their names, labels, \
                          templates, hints, public values, and where secret values arrive. \
                          Secret values are never shown."
                .to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }),
        },
    ]
}

/// Turns one raw Vault tool call into what it asks for.
///
/// The Space parses a recorded Vault call again with this, so the arguments
/// the record kept are read by the rules the first run used.
pub fn vault(name: &str, arguments: &str) -> Result<VaultCall, String> {
    match name {
        REQUEST_CREDENTIAL => {
            let arguments: RequestCredentialArguments =
                serde_json::from_str(arguments).map_err(|error| error.to_string())?;
            if arguments.name.is_none() && !arguments.ephemeral_only {
                return Err(
                    "request_credential needs a name unless ephemeral_only is true".to_owned(),
                );
            }
            Ok(VaultCall::Request {
                label: arguments.label,
                purpose: arguments.purpose,
                kind: arguments.kind,
                name: arguments.name,
                replace: arguments.replace,
                ephemeral_only: arguments.ephemeral_only,
                template: arguments.template,
                schema: arguments.schema,
                defaults: arguments.defaults,
            })
        }
        LIST_CREDENTIALS => {
            serde_json::from_str::<EmptyArguments>(arguments).map_err(|error| error.to_string())?;
            Ok(VaultCall::List)
        }
        DELETE_CREDENTIAL => {
            let arguments: DeleteCredentialArguments =
                serde_json::from_str(arguments).map_err(|error| error.to_string())?;
            Ok(VaultCall::Delete {
                name: arguments.name,
            })
        }
        _ => Err(format!("there is no Vault tool named {name}")),
    }
}

fn default_vault_kind() -> VaultKind {
    VaultKind::Secret
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RequestCredentialArguments {
    label: String,
    purpose: String,
    #[serde(default = "default_vault_kind")]
    kind: VaultKind,
    name: Option<String>,
    #[serde(default)]
    replace: bool,
    #[serde(default)]
    ephemeral_only: bool,
    template: Option<VaultTemplate>,
    schema: Option<VaultSchema>,
    defaults: Option<BTreeMap<String, serde_json::Value>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DeleteCredentialArguments {
    name: String,
}
