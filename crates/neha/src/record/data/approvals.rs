//! Approval event data and its historical wire shapes.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::file::is_sha256;
use crate::folder::PathStyle;
use crate::id::Id;
use crate::record::{EventDataError, McpServerAdded, SkippedCall, decode};
use crate::time::Timestamp;

/// The largest recipient or target one outgoing draft may name.
pub const MAX_OUTGOING_DRAFT_TO_BYTES: usize = 254;
/// The largest subject one outgoing draft may carry.
pub const MAX_OUTGOING_DRAFT_SUBJECT_BYTES: usize = 998;
/// The largest body one outgoing draft may carry.
pub const MAX_OUTGOING_DRAFT_BODY_BYTES: usize = 16_000;
/// The largest reply link one outgoing draft may carry.
pub const MAX_OUTGOING_DRAFT_LINK_BYTES: usize = 2048;

/// What kind of outgoing message a draft sends.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(rename_all = "snake_case")]
pub enum OutgoingDraftKind {
    /// An email message.
    #[default]
    Email,
    /// A chat or direct message.
    Message,
    /// A public post or comment.
    Post,
}

impl OutgoingDraftKind {
    /// Returns the wire name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Email => "email",
            Self::Message => "message",
            Self::Post => "post",
        }
    }

    /// Reads a wire name.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "email" => Some(Self::Email),
            "message" => Some(Self::Message),
            "post" => Some(Self::Post),
            _ => None,
        }
    }
}

/// The mapping from canonical draft fields to the tool's arguments.
///
/// A skill script passes each canonical field as a `--flag value` pair; an
/// MCP tool passes it as a JSON key. The map never names a field outside
/// `to`, `subject`, and `body`, and the dispatch whitelist refuses the
/// protected tool arguments (`computer`, `server`, `skill`, `script`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct OutgoingDraftSpec {
    /// The provider or tool the outgoing message belongs to.
    pub source: String,
    /// What kind of outgoing message this is.
    pub kind: OutgoingDraftKind,
    /// Canonical field -> script `--flag` spelling.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub flags: std::collections::BTreeMap<String, String>,
    /// Canonical field -> MCP tool JSON key spelling.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub keys: std::collections::BTreeMap<String, String>,
    /// An optional HTTPS link to the provider's reply view.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub reply_link: Option<String>,
}

/// One concrete outgoing message a User may edit before sending.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct OutgoingDraftValues {
    /// The recipient, address, or single-line target.
    pub to: String,
    /// The optional subject line.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub subject: Option<String>,
    /// The message body.
    #[serde(default)]
    pub body: String,
}

impl OutgoingDraftValues {
    /// Checks one edited draft against its kind and the bounded wire fields.
    pub fn validate(&self, kind: OutgoingDraftKind) -> Result<(), String> {
        self.validate_for_binding(kind, true)
    }

    /// Checks one edited draft against its kind and whether its binding maps
    /// the recipient field.
    ///
    /// A post draft whose binding does not map `to` sends no recipient. Every
    /// other draft, and a post that maps `to`, still needs a single-line
    /// recipient of 1 to 254 bytes.
    pub fn validate_for_binding(
        &self,
        kind: OutgoingDraftKind,
        has_to_binding: bool,
    ) -> Result<(), String> {
        let require_to = kind != OutgoingDraftKind::Post || has_to_binding;
        let to = self.to.trim();
        if (require_to && to.is_empty()) || self.to.len() > MAX_OUTGOING_DRAFT_TO_BYTES {
            return Err(format!(
                "the recipient is 1 to {MAX_OUTGOING_DRAFT_TO_BYTES} bytes"
            ));
        }
        if self
            .to
            .chars()
            .any(|character| character.is_control() || character == '\r' || character == '\n')
        {
            return Err("the recipient is one single line".to_owned());
        }
        if kind == OutgoingDraftKind::Email && !valid_email_target(to) {
            return Err("an email draft needs a valid recipient address".to_owned());
        }
        if let Some(subject) = &self.subject {
            if subject.len() > MAX_OUTGOING_DRAFT_SUBJECT_BYTES {
                return Err(format!(
                    "the subject is at most {MAX_OUTGOING_DRAFT_SUBJECT_BYTES} bytes"
                ));
            }
            if subject
                .chars()
                .any(|character| character.is_control() || character == '\r' || character == '\n')
            {
                return Err("the subject is one line without control characters".to_owned());
            }
        }
        if self.body.len() > MAX_OUTGOING_DRAFT_BODY_BYTES {
            return Err(format!(
                "the body is at most {MAX_OUTGOING_DRAFT_BODY_BYTES} bytes"
            ));
        }
        let subject_present = self
            .subject
            .as_deref()
            .is_some_and(|subject| !subject.trim().is_empty());
        let body_present = !self.body.trim().is_empty();
        match kind {
            OutgoingDraftKind::Email => {
                if !subject_present && !body_present {
                    return Err("an email draft needs a subject or a body".to_owned());
                }
            }
            OutgoingDraftKind::Message | OutgoingDraftKind::Post => {
                if !body_present {
                    return Err("a message or post draft needs a body".to_owned());
                }
            }
        }
        Ok(())
    }
}

/// Returns whether an email draft target names at least one bare address.
fn valid_email_target(value: &str) -> bool {
    let mut any = false;
    for part in value.split(',') {
        let address = part.trim();
        if address.is_empty() || address.len() > MAX_OUTGOING_DRAFT_TO_BYTES {
            return false;
        }
        let Some((local, domain)) = address.split_once('@') else {
            return false;
        };
        if local.is_empty()
            || domain.is_empty()
            || domain.contains('@')
            || !domain.contains('.')
            || domain.starts_with('.')
            || domain.ends_with('.')
            || address
                .chars()
                .any(|character| character.is_whitespace() || character.is_control())
        {
            return false;
        }
        any = true;
    }
    any
}

/// The concrete draft a card carries and the mapping that applies edits.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct OutgoingDraft {
    /// The provider or tool the message belongs to.
    pub source: String,
    /// What kind of outgoing message this is.
    pub kind: OutgoingDraftKind,
    /// The values the User sees and may edit.
    pub values: OutgoingDraftValues,
    /// The declared canonical field mapping.
    pub binding: OutgoingDraftBinding,
    /// An optional HTTPS link to the provider's reply view.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub reply_link: Option<String>,
}

/// How edited canonical fields reach the tool's original arguments.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct OutgoingDraftBinding {
    /// Canonical field -> script `--flag` spelling.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub flags: std::collections::BTreeMap<String, String>,
    /// Canonical field -> MCP JSON key spelling.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub keys: std::collections::BTreeMap<String, String>,
}

/// The canonical draft fields a binding may name.
pub const OUTGOING_DRAFT_FIELDS: [&str; 3] = ["to", "subject", "body"];

/// The original tool arguments a binding must never rewrite.
pub const PROTECTED_OUTGOING_DRAFT_KEYS: [&str; 4] = ["computer", "server", "skill", "script"];

impl OutgoingDraftSpec {
    /// Checks this declaration and derives its concrete binding.
    pub fn binding(&self) -> Result<OutgoingDraftBinding, String> {
        if self.source.trim().is_empty()
            || self.source.len() > 64
            || self.source.chars().any(|character| character.is_control())
        {
            return Err("an outgoing draft source is 1 to 64 printable bytes".to_owned());
        }
        if let Some(link) = &self.reply_link {
            validate_draft_link(link)?;
        }
        let binding = OutgoingDraftBinding {
            flags: self.flags.clone(),
            keys: self.keys.clone(),
        };
        if binding.flags.is_empty() && binding.keys.is_empty() {
            return Err("an outgoing draft binding needs a flags or keys map".to_owned());
        }
        binding.validate_for_kind(self.kind)?;
        Ok(binding)
    }

    /// Validates a script's declaration: it maps canonical fields to flags.
    pub fn validate_script(&self) -> Result<(), String> {
        if !self.keys.is_empty() {
            return Err("a script outgoing draft maps flags, not JSON keys".to_owned());
        }
        if self.flags.is_empty() {
            return Err("a script outgoing draft needs a flags map".to_owned());
        }
        self.binding().map(|_| ())
    }

    /// Validates an MCP tool declaration: it maps canonical fields to keys.
    pub fn validate_mcp(&self) -> Result<(), String> {
        if !self.flags.is_empty() {
            return Err("an MCP outgoing draft maps JSON keys, not flags".to_owned());
        }
        if self.keys.is_empty() {
            return Err("an MCP outgoing draft needs a keys map".to_owned());
        }
        self.binding().map(|_| ())
    }

    /// Reads one declaration from a plugin manifest's outgoing-draft object.
    ///
    /// Accepts the documented `{source, kind, flags}` / `{source, kind, keys}`
    /// shape, the compact `{source, kind, to, subject, body}` shape, and either
    /// spelling of the optional reply link. Unknown fields are refused so a
    /// malformed declaration can fall back to a forced approval instead of
    /// silently permitting an outgoing call.
    pub fn parse_manifest(value: &serde_json::Value, script: bool) -> Result<Self, String> {
        let object = value
            .as_object()
            .ok_or_else(|| "it is not an object".to_owned())?;
        let source = object
            .get("source")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| "it names no source".to_owned())?
            .to_owned();
        let kind = object
            .get("kind")
            .and_then(serde_json::Value::as_str)
            .and_then(OutgoingDraftKind::parse)
            .ok_or_else(|| "it names no known kind".to_owned())?;
        let mut flags = std::collections::BTreeMap::new();
        let mut keys = std::collections::BTreeMap::new();
        if let Some(value) = object.get("flags") {
            let map = value
                .as_object()
                .ok_or_else(|| "its flags are not an object".to_owned())?;
            for (field, target) in map {
                let target = target
                    .as_str()
                    .ok_or_else(|| "a flags target is not text".to_owned())?;
                flags.insert(field.clone(), target.to_owned());
            }
        }
        if let Some(value) = object.get("keys") {
            let map = value
                .as_object()
                .ok_or_else(|| "its keys are not an object".to_owned())?;
            for (field, target) in map {
                let target = target
                    .as_str()
                    .ok_or_else(|| "a keys target is not text".to_owned())?;
                keys.insert(field.clone(), target.to_owned());
            }
        }
        for (field, target) in object {
            if matches!(
                field.as_str(),
                "source" | "kind" | "flags" | "keys" | "replyLink" | "reply_link"
            ) {
                continue;
            }
            if !OUTGOING_DRAFT_FIELDS.contains(&field.as_str()) {
                return Err(format!("it names unknown field {field:?}"));
            }
            let target = target
                .as_str()
                .ok_or_else(|| format!("its {field:?} target is not text"))?;
            if script {
                flags.insert(field.clone(), target.to_owned());
            } else {
                keys.insert(field.clone(), target.to_owned());
            }
        }
        let reply_link = object
            .get("replyLink")
            .or_else(|| object.get("reply_link"))
            .map(|value| {
                value
                    .as_str()
                    .map(ToOwned::to_owned)
                    .ok_or_else(|| "its reply link is not text".to_owned())
            })
            .transpose()?;
        let spec = Self {
            source,
            kind,
            flags,
            keys,
            reply_link,
        };
        if script {
            spec.validate_script()?;
        } else {
            spec.validate_mcp()?;
        }
        Ok(spec)
    }

    /// Builds the concrete draft a call carries, when its arguments hold valid
    /// values for every canonical field this declaration maps.
    ///
    /// A call that carries anything the declaration does not name falls back
    /// to an ordinary forced Approval that shows the complete original
    /// arguments: an undeclared non-null MCP JSON key (such as `bcc`, `cc`, or
    /// `attachments`), any undeclared script option, any inline
    /// `--flag=value`, any end-of-options separator `--`, or any extra
    /// positional argument. Only a call whose visible draft covers every
    /// value it would send may be edited here.
    #[must_use]
    pub fn draft_from_arguments(&self, arguments: &serde_json::Value) -> Option<OutgoingDraft> {
        let binding = self.binding().ok()?;
        let object = arguments.as_object()?;
        let (to, subject, body) = if !binding.flags.is_empty() {
            let tokens = object.get("arguments")?.as_array()?;
            if tokens.iter().any(|value| !value.is_string()) {
                return None;
            }
            let tokens: Vec<&str> = tokens
                .iter()
                .filter_map(serde_json::Value::as_str)
                .collect();
            let parsed = parse_script_flags(&tokens, &binding.flags).ok()?;
            let read = |field: &str| -> Option<String> { parsed.values.get(field).cloned() };
            (
                read("to").unwrap_or_default(),
                read("subject").filter(|value| !value.trim().is_empty()),
                read("body").unwrap_or_default(),
            )
        } else {
            if !mcp_arguments_are_declared(object, &binding) {
                return None;
            }
            let read = |field: &str| -> Option<String> {
                let key = binding.keys.get(field)?;
                object
                    .get(key)
                    .and_then(serde_json::Value::as_str)
                    .map(ToOwned::to_owned)
            };
            (
                read("to").unwrap_or_default(),
                read("subject").filter(|value| !value.trim().is_empty()),
                read("body").unwrap_or_default(),
            )
        };
        let values = OutgoingDraftValues { to, subject, body };
        values
            .validate_for_binding(self.kind, binding.maps("to"))
            .ok()?;
        Some(OutgoingDraft {
            source: self.source.clone(),
            kind: self.kind,
            values,
            binding,
            reply_link: self.reply_link.clone(),
        })
    }
}

/// Checks that one MCP call's JSON arguments contain only keys its binding
/// declares.
///
/// An undeclared key holding a value (such as `bcc`, `cc`, `attachments`, or
/// `reply_to`) could reach the tool without appearing on the editable draft
/// card, so no draft is offered and the call keeps an ordinary forced Approval.
/// An undeclared `null` holds no value and is ignored; a declared key must hold
/// text or `null`.
fn mcp_arguments_are_declared(
    object: &serde_json::Map<String, serde_json::Value>,
    binding: &OutgoingDraftBinding,
) -> bool {
    object.iter().all(|(key, value)| {
        if binding.keys.values().any(|declared| declared == key) {
            value.is_null() || value.is_string()
        } else {
            value.is_null()
        }
    })
}

/// The sequential reading of one script argument list.
struct ParsedScriptFlags {
    /// The value each canonical draft field's flag carried; the last pair for
    /// a repeated flag wins.
    values: std::collections::BTreeMap<String, String>,
    /// Tokens belonging to a declared `--flag value` pair, including values
    /// that themselves spell a declared flag.
    declared_indices: std::collections::BTreeSet<usize>,
}

/// Parses declared script flag pairs in one pass shared by drafting and
/// rewriting.
///
/// The call is refused unless every token belongs to the draft: at most one
/// positional token may open the list (a subcommand such as `send`), and every
/// other token must be a declared `--flag value` pair. Any end-of-options
/// separator `--`, any inline `--flag=value` spelling, any undeclared option
/// (such as `--reply-to`, `--folder`, `--bcc`, `--cc`, or `--attach`), or any
/// extra positional argument returns an error, so the call falls back to an
/// ordinary forced Approval that shows the complete original arguments.
///
/// Declared flags always take the next token as their value, even when that
/// value happens to spell another declared flag (`--body --to`). An
/// undeclared option never reaches the tool through an editable draft: the
/// draft card could not show whether it was a boolean flag or an option with
/// its own value. The last pair for a repeated declared flag wins.
fn parse_script_flags(
    tokens: &[&str],
    declared: &std::collections::BTreeMap<String, String>,
) -> Result<ParsedScriptFlags, &'static str> {
    let mapping: std::collections::BTreeMap<&str, &str> = declared
        .iter()
        .map(|(field, flag)| (flag.as_str(), field.as_str()))
        .collect();
    for token in tokens {
        if *token == "--" {
            return Err("a script argument list carries no end-of-options separator");
        }
        if token.starts_with("--") && token.contains('=') {
            return Err("a script option carries no inline --flag=value");
        }
    }
    let mut parsed = ParsedScriptFlags {
        values: std::collections::BTreeMap::new(),
        declared_indices: std::collections::BTreeSet::new(),
    };
    let mut index = 0;
    let mut positional = false;
    while index < tokens.len() {
        let token = tokens[index];
        if let Some(field) = mapping.get(token) {
            let Some(value) = tokens.get(index + 1) else {
                return Err("a declared flag names no value");
            };
            parsed
                .values
                .insert((*field).to_owned(), (*value).to_owned());
            parsed.declared_indices.insert(index);
            parsed.declared_indices.insert(index + 1);
            index += 2;
            continue;
        }
        if token.starts_with('-') {
            return Err("a script call carries an undeclared option");
        }
        if positional || index != 0 {
            return Err("a script call carries an extra positional argument");
        }
        positional = true;
        index += 1;
    }
    Ok(parsed)
}

impl OutgoingDraftBinding {
    /// Returns whether the binding maps one canonical draft field.
    #[must_use]
    pub fn maps(&self, field: &str) -> bool {
        self.flags.contains_key(field) || self.keys.contains_key(field)
    }

    /// Checks the binding maps only canonical draft fields to safe targets,
    /// including the recipient field.
    pub fn validate(&self) -> Result<(), String> {
        self.validate_for_kind(OutgoingDraftKind::Email)
    }

    /// Checks the binding maps only canonical draft fields to safe targets for
    /// one draft kind.
    ///
    /// A post draft may omit the recipient field; every other draft, and a
    /// post that maps `to`, needs the recipient target. A message or post
    /// draft must map `body`.
    pub fn validate_for_kind(&self, kind: OutgoingDraftKind) -> Result<(), String> {
        let require_to = kind != OutgoingDraftKind::Post;
        if !self.flags.is_empty() && !self.keys.is_empty() {
            return Err("an outgoing draft binding uses flags or keys, not both".to_owned());
        }
        if !self.flags.is_empty() {
            validate_binding_map(&self.flags, true, require_to)?;
        } else if !self.keys.is_empty() {
            validate_binding_map(&self.keys, false, require_to)?;
        } else {
            return Err("an outgoing draft binding needs a flags or keys map".to_owned());
        }
        if kind != OutgoingDraftKind::Email && !self.maps("body") {
            return Err("a message or post outgoing draft maps the body field".to_owned());
        }
        Ok(())
    }
}

impl OutgoingDraft {
    /// Validates the draft's source, kind, values, and binding.
    pub fn validate(&self) -> Result<(), String> {
        if self.source.trim().is_empty()
            || self.source.len() > 64
            || self.source.chars().any(char::is_control)
        {
            return Err("an outgoing draft source is 1 to 64 printable bytes".to_owned());
        }
        if let Some(link) = &self.reply_link {
            validate_draft_link(link)?;
        }
        self.values
            .validate_for_binding(self.kind, self.binding.maps("to"))?;
        self.binding.validate_for_kind(self.kind)
    }

    /// Clears edited fields the binding does not declare.
    ///
    /// Only mapped canonical fields can be rewritten or validated for sending;
    /// an unmapped field is ignored instead of passing content checks the tool
    /// never receives.
    #[must_use]
    pub fn normalized_edited(&self, mut edited: OutgoingDraftValues) -> OutgoingDraftValues {
        if !self.binding.maps("to") {
            edited.to.clear();
        }
        if !self.binding.maps("subject") {
            edited.subject = None;
        }
        if !self.binding.maps("body") {
            edited.body.clear();
        }
        edited
    }
}

fn validate_draft_link(link: &str) -> Result<(), String> {
    if link.len() > MAX_OUTGOING_DRAFT_LINK_BYTES
        || !link.starts_with("https://")
        || link
            .chars()
            .any(|character| character.is_whitespace() || character.is_control())
    {
        return Err("a reply link is an https URL without whitespace".to_owned());
    }
    let rest = link.trim_start_matches("https://");
    let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if host.is_empty() || host.starts_with(':') {
        return Err("a reply link names a host".to_owned());
    }
    Ok(())
}

fn validate_binding_map(
    map: &std::collections::BTreeMap<String, String>,
    flags: bool,
    require_to: bool,
) -> Result<(), String> {
    let mut targets = std::collections::BTreeSet::new();
    for (field, target) in map {
        if !OUTGOING_DRAFT_FIELDS.contains(&field.as_str()) {
            return Err(format!(
                "an outgoing draft binding names unknown field {field:?}"
            ));
        }
        if target.is_empty() || target.chars().any(|character| character.is_control()) {
            return Err(format!(
                "the outgoing draft field {field:?} names no target"
            ));
        }
        if !targets.insert(target.as_str()) {
            return Err(format!(
                "the outgoing draft fields map to duplicate target {target:?}"
            ));
        }
        if flags {
            if !target.starts_with("--")
                || target.chars().any(|character| character.is_whitespace())
                || PROTECTED_OUTGOING_DRAFT_KEYS
                    .iter()
                    .any(|protected| target == &format!("--{protected}"))
            {
                return Err(format!(
                    "the outgoing draft field {field:?} names an unsafe flag"
                ));
            }
        } else if target.chars().any(char::is_whitespace)
            || PROTECTED_OUTGOING_DRAFT_KEYS.contains(&target.as_str())
        {
            return Err(format!(
                "the outgoing draft field {field:?} names a protected JSON key"
            ));
        }
    }
    if require_to && !map.contains_key("to") {
        return Err("an outgoing draft binding maps the recipient field".to_owned());
    }
    if !map.contains_key("subject") && !map.contains_key("body") {
        return Err("an outgoing draft binding maps a subject or body field".to_owned());
    }
    Ok(())
}

/// Applies a User's edited draft values to one tool call's original arguments.
///
/// Only fields the draft binding declares are rewritten: script flags replace
/// the declared `--flag value` pairs inside `arguments`, and MCP keys replace
/// the declared JSON keys. A script's leading subcommand and any undeclared
/// `null` MCP key stay as the Bot wrote them. Protected tool identity keys
/// (`computer`, `server`, `skill`, `script`) can never be rewritten, and
/// original arguments carrying an undeclared value or option are refused so
/// nothing outside the visible draft travels with the edited call. An empty
/// subject omits its flag pair (or removes its JSON key), so
/// `run_skill_script` never receives an empty argument.
pub fn apply_outgoing_draft_override(
    original_args: &serde_json::Value,
    draft: &OutgoingDraft,
    edited: &OutgoingDraftValues,
) -> Result<serde_json::Value, String> {
    draft.validate()?;
    let edited = &draft.normalized_edited(edited.clone());
    edited.validate_for_binding(draft.kind, draft.binding.maps("to"))?;
    let mut object = original_args
        .as_object()
        .cloned()
        .ok_or_else(|| "the outgoing action arguments are not a JSON object".to_owned())?;
    if !draft.binding.flags.is_empty() {
        let original = object
            .get("arguments")
            .and_then(serde_json::Value::as_array)
            .ok_or_else(|| "a script outgoing action names no arguments list".to_owned())?;
        if original.iter().any(|token| !token.is_string()) {
            return Err("a script outgoing argument is not text".to_owned());
        }
        let original_tokens: Vec<&str> = original
            .iter()
            .filter_map(serde_json::Value::as_str)
            .collect();
        let parsed =
            parse_script_flags(&original_tokens, &draft.binding.flags).map_err(str::to_owned)?;
        let mut tokens: Vec<String> = Vec::with_capacity(original.len());
        for (index, token) in original_tokens.iter().enumerate() {
            if parsed.declared_indices.contains(&index) {
                continue;
            }
            tokens.push((*token).to_owned());
        }
        let mut push_pair = |field: &str, value: &str| {
            if let Some(flag) = draft.binding.flags.get(field)
                && !value.is_empty()
            {
                tokens.push(flag.clone());
                tokens.push(value.to_owned());
            }
        };
        push_pair("to", &edited.to);
        if let Some(subject) = &edited.subject
            && !subject.trim().is_empty()
        {
            push_pair("subject", subject);
        }
        push_pair("body", &edited.body);
        object.insert(
            "arguments".to_owned(),
            serde_json::Value::Array(tokens.into_iter().map(serde_json::Value::String).collect()),
        );
        return Ok(serde_json::Value::Object(object));
    }
    if !mcp_arguments_are_declared(&object, &draft.binding) {
        return Err(
            "the outgoing action arguments carry a field the draft declaration does not name"
                .to_owned(),
        );
    }
    let mut set = |field: &str, value: Option<&str>| -> Result<(), String> {
        let Some(key) = draft.binding.keys.get(field) else {
            return Ok(());
        };
        if PROTECTED_OUTGOING_DRAFT_KEYS.contains(&key.as_str()) {
            return Err(format!("the outgoing draft cannot rewrite the {key:?} key"));
        }
        match value {
            Some(value) if !value.is_empty() => {
                object.insert(key.clone(), serde_json::Value::String(value.to_owned()));
            }
            _ => {
                object.remove(key);
            }
        }
        Ok(())
    };
    set("to", Some(edited.to.as_str()))?;
    set(
        "subject",
        edited
            .subject
            .as_deref()
            .filter(|subject| !subject.trim().is_empty()),
    )?;
    if let Some(key) = draft.binding.keys.get("body") {
        if PROTECTED_OUTGOING_DRAFT_KEYS.contains(&key.as_str()) {
            return Err(format!("the outgoing draft cannot rewrite the {key:?} key"));
        }
        object.insert(key.clone(), serde_json::Value::String(edited.body.clone()));
    }
    Ok(serde_json::Value::Object(object))
}

/// Decodes `neha.approval.requested`.
///
/// The cautions list replaced `undoable` in schema version 12, and
/// `ApprovalRequestedWire` reads both keys. A wire shape cannot tell a null key
/// from an absent one, so the vocabulary is checked on the raw object first:
/// a record that names both keys is not a record either vocabulary wrote. A
/// lone null names no caution, which is the answer the old reader gave.
pub(crate) fn decode_approval_requested(
    data: &serde_json::Value,
) -> Result<ApprovalRequested, EventDataError> {
    if let Some(object) = data.as_object() {
        let named: Vec<&str> = ["cautions", "undoable"]
            .into_iter()
            .filter(|key| object.contains_key(*key))
            .collect();
        if named.len() > 1 {
            return Err(EventDataError::Data(
                "an approval record names both cautions and undoable, not one vocabulary"
                    .to_owned(),
            ));
        }
    }
    decode(data)
}

/// Why a run asks its acting User for an approval.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(rename_all = "snake_case")]
pub enum ApprovalReason {
    /// The first use of a Local Computer by this Bot for this User.
    FirstUseLocal,
    /// The first use of a screen by this Bot for this User.
    ///
    /// A record written before Hosted screen actions ran without consent still
    /// carries this reason, and replay reads it. New records ask for a screen
    /// action only when an explicit Ask rule names its tool, under
    /// [`ApprovalReason::Rule`].
    FirstScreenUse,
    /// The owner permits this Bot to operate apps on one Local Computer.
    FirstAppControl,
    /// A lasting rule asks first.
    Rule,
    /// The action writes outside the folders the owner granted.
    Grant,
    /// The action reads outside what the Computer lets this Bot read without a
    /// grant: the Bot's own folder, its grants, a selected toolchain, and the
    /// system's runtime environment.
    ///
    /// A one-time answer allows this read; a lasting answer records a read-only
    /// grant for the folder, which lets the Bot read and list it without
    /// writing there.
    ReadGrant,
    /// The first run of a skill's script by this Bot for this User.
    FirstScriptRun,
    /// A call of an MCP server's tool that writes and no lasting Allow rule
    /// covers. A read-only tool asks nothing, and an Allow rule the User
    /// answers here covers the same server and tool for every Bot of theirs.
    FirstMcpCall,
    /// A Space management write asked for by a Bot acting for its owner.
    SpaceManagement,
    /// A call that needs a one-time human answer instead of an automatic
    /// decision: Auto review paused it, did not finish, or had no usable
    /// review Model; Standard also uses this reason for calls outside its
    /// automatic rules, such as unwatched external wakes, shared
    /// conversations, and Vault blind fills.
    Review,
    /// The Run read something outside the granted Local Computer and now asks
    /// to run or write there, so the User must answer once for this Run.
    ///
    /// It cannot be skipped by Minimal prompts or Auto review, and it never
    /// becomes a lasting rule.
    CrossComputerPivot,
    /// An action that runs or writes on an SSH Computer, which no fence
    /// isolates.
    SshAction,
    /// The operating system has not granted the Local Computer's app driver
    /// the permission the call needs (accessibility, or screen recording for
    /// a screenshot observation).
    ///
    /// The card asks the User to grant it; an Allow answer lets this one call
    /// proceed and never records a lasting rule or a machine policy.
    ComputerPermission,
    /// The owner has not allowed this application on this Local Computer yet.
    ///
    /// A lasting answer records a per-application grant for the machine; a
    /// one-time answer covers only this Run. The same grant covers observing
    /// and acting, so an application asks once rather than per call.
    AppAccess,
    /// An allowed application must come to the foreground before the action
    /// can run, and the owner has not allowed that for it.
    ///
    /// A lasting answer records the application's grant with foreground
    /// consent; a one-time answer covers only this Run.
    AppForeground,
}

impl ApprovalReason {
    /// Returns the wire name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::FirstUseLocal => "first_use_local",
            Self::FirstScreenUse => "first_screen_use",
            Self::FirstAppControl => "first_app_control",
            Self::Rule => "rule",
            Self::Grant => "grant",
            Self::ReadGrant => "read_grant",
            Self::FirstScriptRun => "first_script_run",
            Self::FirstMcpCall => "first_mcp_call",
            Self::SpaceManagement => "space_management",
            Self::Review => "review",
            Self::CrossComputerPivot => "cross_computer_pivot",
            Self::SshAction => "ssh_action",
            Self::ComputerPermission => "computer_permission",
            Self::AppAccess => "app_access",
            Self::AppForeground => "app_foreground",
        }
    }
}

/// A caution the User reads before allowing an action.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(rename_all = "snake_case")]
pub enum Caution {
    /// The action cannot be undone.
    NotUndoable,
    /// The action changes sign-in or security settings.
    ChangesSecurity,
    /// The action shares data outside this Chat.
    SharesData,
}

/// What an "Always allow" would cover.
///
/// The Space names the range from the rule it would write; the reader words it
/// in its own language, so the range is data rather than a sentence.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(rename_all = "snake_case")]
pub enum ApprovalScope {
    /// Shell commands that start with one word.
    Shell {
        /// The first word of the command.
        prefix: String,
    },
    /// Files under one directory.
    Files {
        /// The directory, as the Space recorded it.
        path: String,
    },
    /// Files in the Workspace root.
    Root {},
    /// Every action of one built-in tool.
    Tool {
        /// The tool's name.
        tool: String,
    },
    /// One script of one skill.
    Script {
        /// The skill's name.
        skill: String,
        /// The script's file name.
        script: String,
    },
    /// One tool of one MCP server.
    Server {
        /// The server's name.
        server: String,
    },
    /// Every action on one Bot's screen.
    Screen {},
    /// Every Bot of one User on one Local Computer.
    ///
    /// This is the machine-owner's "allow all my Bots" answer to a first use;
    /// it is recorded on the approval only, never as a lasting Rule, so a
    /// record written before it existed still replays.
    LocalComputer {
        /// The Local Computer.
        computer: Id,
    },
    /// All app-control tools on the named Local Computer.
    AppControl { computer: Id },
    /// One application on one Local Computer.
    ///
    /// The machine owner's lasting answer to an application's first access or
    /// to bringing it to the foreground. It records a per-application grant in
    /// the same transaction as the decision, never a lasting Rule, so a record
    /// written before it existed still replays. `also_allow_local` marks a
    /// combined answer that also settles the machine's first use.
    AppGrant {
        /// The Local Computer.
        computer: Id,
        /// The application's canonical id.
        app_id: String,
        /// The application's name for its owner.
        app_name: String,
        /// Whether the grant also allows bringing the application to the
        /// foreground.
        #[serde(default)]
        allow_foreground: bool,
        /// Whether the answer also settles the machine's first use for this
        /// Bot and User.
        #[serde(default)]
        also_allow_local: bool,
    },
    /// Automatic updates of the named Local Computer.
    ///
    /// The machine owner's "update this computer automatically from now on"
    /// answer to a Computer update card. It records the Computer's update
    /// policy in the same transaction as the decision, never a lasting Rule,
    /// so a record written before it existed still replays.
    ComputerUpdate { computer: Id },
    /// The folder a grant answer writes in.
    Grant {
        /// The folder, as the Space recorded it.
        folder: String,
    },
    /// The folder a read answer covers.
    ReadGrant {
        /// The folder, as the Space recorded it.
        folder: String,
    },
    /// A range a record written before schema version 12 stated as a sentence
    /// this build does not recognize. It is shown verbatim, never guessed at.
    Legacy(String),
}

/// Reads a recorded lasting scope in either vocabulary.
///
/// Schema version 12 writes the range as an object. A version-11 record writes
/// it as one English sentence, which the Space itself built from the range; the
/// sentence forms this build wrote are read back into the range, and a sentence
/// it does not recognize is kept verbatim rather than dropped, so an old
/// record's authorized reach is never guessed at or lost.
fn read_scope<'de, D>(deserializer: D) -> Result<Option<ApprovalScope>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    use serde::de::Error as _;

    match serde_json::Value::deserialize(deserializer)? {
        serde_json::Value::Null => Ok(None),
        serde_json::Value::String(said) => Ok(nonempty_scope(old_scope(&said))),
        value => {
            let scope = serde_json::from_value::<ApprovalScope>(value).map_err(D::Error::custom)?;
            Ok(nonempty_scope(scope))
        }
    }
}

/// Drops a range that states nothing.
///
/// A version-11 record spelled "no lasting rule" as an empty string, and a
/// reader that kept it would name an empty reach and offer a lasting answer
/// that covers nothing. Any nonempty text is kept exactly, trailing space and
/// all, because it names the reach the answer would authorize.
fn nonempty_scope(scope: ApprovalScope) -> Option<ApprovalScope> {
    match &scope {
        ApprovalScope::Legacy(text) if text.is_empty() => None,
        _ => Some(scope),
    }
}

/// Reads a version-11 scope sentence into the range it named.
fn old_scope(said: &str) -> ApprovalScope {
    if said == "files in the Workspace root" {
        return ApprovalScope::Root {};
    }
    if said == "every action on this Bot's screen" {
        return ApprovalScope::Screen {};
    }
    if let Some(inner) = said
        .strip_prefix("shell commands starting with \"")
        .and_then(|rest| rest.strip_suffix('"'))
    {
        return ApprovalScope::Shell {
            prefix: inner.to_owned(),
        };
    }
    if let Some(inner) = said
        .strip_prefix("files under \"")
        .and_then(|rest| rest.strip_suffix('"'))
    {
        return ApprovalScope::Files {
            path: inner.to_owned(),
        };
    }
    if let Some(inner) = said
        .strip_prefix("all ")
        .and_then(|rest| rest.strip_suffix(" actions"))
    {
        return ApprovalScope::Tool {
            tool: inner.to_owned(),
        };
    }
    if let Some(inner) = said.strip_prefix("the script ")
        && let Some((script, skill)) = inner.split_once(" of skill ")
    {
        return ApprovalScope::Script {
            skill: skill.to_owned(),
            script: script.to_owned(),
        };
    }
    if let Some(inner) = said.strip_prefix("this tool of ") {
        return ApprovalScope::Server {
            server: inner.to_owned(),
        };
    }
    if let Some(inner) = said.strip_prefix("writes under ") {
        return ApprovalScope::Grant {
            folder: inner.to_owned(),
        };
    }
    ApprovalScope::Legacy(said.to_owned())
}

/// The compact, bounded plan a one-shot remote MCP URL install pins when its
/// approval card is written.
///
/// The plan carries the metadata a confirmed install rebuilds its package
/// from, but not the preview's icon: the digest still pins every field the
/// synthesized package uses. The approval's dispatch compares the plan with
/// the card it answers and with the server it re-reads, so the URL, name,
/// metadata, digest, target Bot, and optional already-installed plugin all
/// survive a restart unchanged.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
pub struct PinnedMcpUrlApproval {
    /// The exact remote Streamable HTTP MCP endpoint.
    pub url: String,
    /// The plugin name the preview resolved.
    pub name: String,
    /// The version the manifest declared, when it named one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub version: Option<String>,
    /// What the package is, when it states one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub description: Option<String>,
    /// The package's homepage, when it states one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub homepage: Option<String>,
    /// Whether the server's tools need a sign-in before they are usable.
    pub auth_required: bool,
    /// The digest of the package's bytes the preview pinned.
    pub digest: String,
    /// The Bot the install enables the plugin for.
    pub bot_id: Id,
    /// The already-installed plugin to bind to the Bot, when the card only
    /// confirms that binding instead of installing another copy.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub existing_plugin: Option<Id>,
}

impl PinnedMcpUrlApproval {
    /// Checks that every pinned field is compact, bounded, and safe to replay.
    ///
    /// The URL is the conversation-install shape: bounded, with no query or
    /// fragment. The metadata keeps the package bounds, and the digest is a
    /// lowercase SHA-256. The optional plugin id and target Bot are typed.
    pub fn validate(&self) -> Result<(), String> {
        let bounded = |text: &str, limit: usize| {
            !text.is_empty() && text.len() <= limit && !text.chars().any(char::is_control)
        };
        if !McpServerAdded::valid_conversation_url(&self.url) {
            return Err(
                "a pinned MCP URL is a bounded conversation-safe address with no query or \
                 fragment"
                    .to_owned(),
            );
        }
        if !bounded(&self.name, 64) || self.name.chars().any(char::is_whitespace) {
            return Err("a pinned MCP plugin name is 1 to 64 bytes without whitespace".to_owned());
        }
        if self
            .version
            .as_deref()
            .is_some_and(|version| !bounded(version, 128))
        {
            return Err("a pinned MCP plugin version is at most 128 printable bytes".to_owned());
        }
        if self
            .description
            .as_deref()
            .is_some_and(|description| !bounded(description, 4096))
        {
            return Err(
                "a pinned MCP plugin description is at most 4096 printable bytes".to_owned(),
            );
        }
        if self.homepage.as_deref().is_some_and(|homepage| {
            !bounded(homepage, 2048) || homepage.chars().any(char::is_whitespace)
        }) {
            return Err(
                "a pinned MCP plugin homepage is one address of at most 2048 bytes".to_owned(),
            );
        }
        if !is_sha256(&self.digest) {
            return Err("a pinned MCP digest is a lowercase SHA-256 hex string".to_owned());
        }
        Ok(())
    }
}

/// The application an application-access or foreground approval asks about.
///
/// The card names the application the Bot resolved for the call, so a User
/// answers about one application rather than a tool call. The window title is
/// the one the card showed, when the target named one; a record written before
/// this field existed carries no application at all.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct ApprovalApp {
    /// The application's canonical id.
    pub app_id: String,
    /// The application's name for its owner.
    pub app_name: String,
    /// The window title the card showed, when the target named one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub window_title: Option<String>,
    /// Whether the answer also settles the machine's first use for this Bot
    /// and User.
    #[serde(default)]
    pub also_allow_local: bool,
}

/// The data of `neha.approval.requested`.
#[derive(serde::Serialize, Clone, Debug, PartialEq, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(try_from = "ApprovalRequestedWire")]
pub struct ApprovalRequested {
    /// The approval.
    pub approval: Id,
    /// The run that waits.
    pub run: Id,
    /// The Bot.
    pub bot: Id,
    /// The Computer the run works on; a first use counts per machine.
    pub computer: Id,
    /// The Computer a `transfer_file` action copies from, resolved when the
    /// card was written.
    ///
    /// The dispatch copies from this recorded end rather than from the name the
    /// call carried, so a Computer renamed while the card waited cannot move
    /// the bytes to another host.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub transfer_from: Option<Id>,
    /// The Chat.
    pub chat: Id,
    /// The User the Bot acts for; they answer.
    pub acting: Id,
    /// The action that waits.
    pub action: Id,
    /// The call's position among the step's calls, from zero.
    pub index: u32,
    /// The step.
    pub step: u32,
    /// The tool-call identifier.
    pub call: String,
    /// The tool's name.
    pub tool: String,
    /// The arguments the action will run with.
    #[ts(type = "Record<string, unknown>")]
    pub arguments: serde_json::Value,
    /// A short text the User reads.
    pub summary: String,
    /// Why this run asks.
    pub reason: ApprovalReason,
    /// Whether a command form defeated the rules and forced the ask (the
    /// reason is then `rule`, but no rule actually matched).
    #[serde(default)]
    pub ambiguous: bool,
    /// The rule that asked, when a rule did.
    #[serde(default)]
    pub rule: Option<Id>,
    /// What an "Always allow" would allow.
    #[serde(default, deserialize_with = "read_scope")]
    pub lasting_scope: Option<ApprovalScope>,
    /// The sanitized scope text shown to a reader, when the card wrote one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub lasting_scope_display: Option<ApprovalScope>,
    /// The directory the run works in, when it named one.
    #[serde(default)]
    pub cwd: Option<String>,
    /// The target Computer's path style when the card was written.
    ///
    /// An older card has none and can only be allowed once: its normalized
    /// scope cannot be re-derived under a new Hello declaration.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub path_style: Option<PathStyle>,
    /// The digest of the target SSH Computer's settings when the card was
    /// written, when the target is an SSH Computer.
    ///
    /// Dispatch compares it with the digest of the settings the target has
    /// then, so an answer cannot run on a machine whose default directory,
    /// endpoint, pinned fingerprint, credential kind, or read-only setting
    /// changed while the card waited. Every other card, and a record written
    /// before an SSH card recorded it, carries none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub ssh_settings: Option<String>,
    /// The digest of the source SSH Computer's settings when the card was
    /// written, when a `transfer_file` card copies from an SSH Computer.
    ///
    /// Dispatch compares it with the digest of the settings the source
    /// runtime holds, so a copy cannot read from a machine whose default
    /// directory, endpoint, pinned fingerprint, credential kind, or read-only
    /// setting changed while the card waited. Every other card, and a record
    /// written before a copy card recorded it, carries none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub transfer_from_settings: Option<String>,
    /// The host key fingerprint the Primary Bot probed for an SSH Computer it is
    /// about to create, pinned when the card was written.
    ///
    /// Dispatch passes it to the create command and refuses to create the Computer
    /// if the server no longer presents it. Every other card, and a record written
    /// before the field existed, carries none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub ssh_host_key_fingerprint: Option<String>,
    /// The remote MCP URL install plan a space management card pins.
    ///
    /// Every other card, and a record written before the field existed,
    /// carries none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub mcp_url_plan: Option<PinnedMcpUrlApproval>,
    /// The MCP server the action calls, when its tool belongs to one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server: Option<Id>,
    /// The skill the action runs when its tool is `run_skill_script`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skill: Option<Id>,
    /// The script's file name within that skill.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub script: Option<String>,
    /// The digest of the skill's script the card was made for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub script_sha256: Option<String>,
    /// The folder a grant answer covers, when the reason is a grant.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grant_folder: Option<String>,
    /// The folder a read-only grant answer covers, when the reason is a read
    /// grant. A record written before read cards existed carries none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub read_grant_folder: Option<String>,
    /// The cautions the User reads before allowing the action.
    ///
    /// A record written before the cautions list carries the caution its
    /// `undoable` value meant, or none; `ApprovalRequestedWire` reads both
    /// vocabularies and names the two keys apart.
    pub cautions: Vec<Caution>,
    /// The calls of the step already recorded as skipped before this wait.
    ///
    /// A step that waits after skipping a call records the skips with the
    /// card, so the resumed step reads every call's result at its position.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skipped: Vec<SkippedCall>,
    /// Whether the waiting reply was made before a User held the screen.
    ///
    /// The resumed step does not run the Computer calls such a reply asked
    /// for, and it records them as calls the run skipped.
    #[serde(default)]
    pub handoff: bool,
    /// The observation the waiting reply was decided from: the handoff
    /// generation of the run's last picture when its Model request began.
    ///
    /// The card parks the reply, so its resume rechecks the screen against the
    /// same binding. Absent when the run had no picture, and in a record
    /// written before the field existed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decision: Option<u64>,
    /// When an unattended run's request expires; absent for an attended run.
    #[serde(default)]
    pub expires_at: Option<Timestamp>,
    /// The sentence Auto review gave for asking, when it raised the card.
    ///
    /// A card the reviewer did not judge has none. A record written before
    /// Auto review existed reads as none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub review_reason: Option<String>,
    /// Whether Auto review was selected but no review Model was available,
    /// so the card fell back to the User's confirmation.
    ///
    /// A record written before the marker existed reads as false.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub review_unavailable: bool,
    /// Whether Auto review was selected but the reviewer did not finish
    /// (for example it timed out or errored), so the card asks the User.
    ///
    /// A record written before the marker existed reads as false.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub review_failed: bool,
    /// The exact `http://` page origin pinned by a one-time approval for a
    /// non-card Vault fill on an unencrypted page.
    ///
    /// Dispatch passes it as the browser action's `expected_origin`; every
    /// other card, and a record written before the field existed, carries none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub http_fill_origin: Option<String>,
    /// The editable outgoing draft, when this card asks to send externally.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub outgoing_draft: Option<OutgoingDraft>,
    /// The application this card asks about, when the reason is application
    /// access or foreground consent.
    ///
    /// A record written before application cards existed, and every other
    /// card, carries none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub app: Option<ApprovalApp>,
}

/// The wire shape of `neha.approval.requested`.
///
/// Schema version 12 writes `cautions` as a list. A record written before it
/// carries `undoable` as the string `no` or `unknown` instead. The two keys
/// are named separately here so `TryFrom` can refuse a record that crosses
/// their shapes: a `cautions` string or an `undoable` list is a record this
/// build never wrote, not a shape to read something out of.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ApprovalRequestedWire {
    /// The approval.
    pub approval: Id,
    /// The run that waits.
    pub run: Id,
    /// The Bot.
    pub bot: Id,
    /// The Computer the run works on.
    pub computer: Id,
    /// The Computer a `transfer_file` action copies from.
    #[serde(default)]
    pub transfer_from: Option<Id>,
    /// The Chat.
    pub chat: Id,
    /// The User the Bot acts for.
    pub acting: Id,
    /// The action that waits.
    pub action: Id,
    /// The call's position among the step's calls, from zero.
    pub index: u32,
    /// The step.
    pub step: u32,
    /// The tool-call identifier.
    pub call: String,
    /// The tool's name.
    pub tool: String,
    /// The arguments the action will run with.
    pub arguments: serde_json::Value,
    /// A short text a User reads.
    pub summary: String,
    /// Why this run asks.
    pub reason: ApprovalReason,
    /// Whether a command form defeated the rules and forced the ask.
    #[serde(default)]
    pub ambiguous: bool,
    /// The rule that asked, when a rule did.
    #[serde(default)]
    pub rule: Option<Id>,
    /// What an "Always allow" would allow.
    #[serde(default, deserialize_with = "read_scope")]
    pub lasting_scope: Option<ApprovalScope>,
    /// The sanitized scope text shown to a reader.
    #[serde(default, deserialize_with = "read_scope")]
    pub lasting_scope_display: Option<ApprovalScope>,
    /// The directory the run works in, when it named one.
    #[serde(default)]
    pub cwd: Option<String>,
    /// The target Computer's path style when the card was written.
    #[serde(default)]
    pub path_style: Option<PathStyle>,
    /// The digest of the target SSH Computer's settings when the card was
    /// written.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ssh_settings: Option<String>,
    /// The digest of the source SSH Computer's settings when the card was
    /// written.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transfer_from_settings: Option<String>,
    /// The host key fingerprint the Primary Bot probed for an SSH Computer it is
    /// about to create, pinned when the card was written.
    #[serde(default)]
    pub ssh_host_key_fingerprint: Option<String>,
    /// The remote MCP URL install plan a space management card pins.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mcp_url_plan: Option<PinnedMcpUrlApproval>,
    /// The MCP server the action calls, when its tool belongs to one.
    #[serde(default)]
    pub server: Option<Id>,
    /// The skill the action runs when its tool is `run_skill_script`.
    #[serde(default)]
    pub skill: Option<Id>,
    /// The script's file name within that skill.
    #[serde(default)]
    pub script: Option<String>,
    /// The digest of the skill's script the card was made for.
    #[serde(default)]
    pub script_sha256: Option<String>,
    /// The folder a grant answer covers, when the reason is a grant.
    #[serde(default)]
    pub grant_folder: Option<String>,
    #[serde(default)]
    pub read_grant_folder: Option<String>,
    /// The calls of the step already recorded as skipped before this wait.
    #[serde(default)]
    pub skipped: Vec<SkippedCall>,
    /// Whether the waiting reply was made before a User held the screen.
    #[serde(default)]
    pub handoff: bool,
    /// The observation the waiting reply was decided from: the handoff
    /// generation of the run's last picture when its Model request began.
    ///
    /// The card parks the reply, so its resume rechecks the screen against the
    /// same binding. Absent when the run had no picture, and in a record
    /// written before the field existed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decision: Option<u64>,
    /// When an unattended run's request expires; absent for an attended run.
    #[serde(default)]
    pub expires_at: Option<Timestamp>,
    /// The cautions this record wrote, in the version-12 vocabulary.
    #[serde(default)]
    pub cautions: Option<Vec<Caution>>,
    /// The sentence Auto review gave for asking, when it raised the card.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review_reason: Option<String>,
    /// Whether Auto review was selected but no review Model was available.
    #[serde(default)]
    pub review_unavailable: bool,
    /// Whether Auto review was selected but the reviewer did not finish.
    #[serde(default)]
    pub review_failed: bool,
    /// The exact `http://` page origin pinned by a one-time approval for a
    /// non-card Vault fill on an unencrypted page.
    #[serde(default)]
    pub http_fill_origin: Option<String>,
    /// The editable outgoing draft, when this card asks to send externally.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outgoing_draft: Option<OutgoingDraft>,
    /// The application this card asks about.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app: Option<ApprovalApp>,
    /// The undoability a record written before version 12 stated.
    #[serde(default)]
    pub undoable: Option<LegacyUndoability>,
}

/// The `undoable` values a record written before schema version 12 carries.
#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum LegacyUndoability {
    /// The action cannot be undone.
    No,
    /// The build declined to judge the action.
    Unknown,
}

impl TryFrom<ApprovalRequestedWire> for ApprovalRequested {
    type Error = String;

    fn try_from(wire: ApprovalRequestedWire) -> Result<Self, Self::Error> {
        let cautions = match (wire.cautions, wire.undoable) {
            (Some(_), Some(_)) => {
                return Err(
                    "an approval record names both cautions and undoable, not one vocabulary"
                        .into(),
                );
            }
            (Some(cautions), None) => cautions,
            (None, Some(LegacyUndoability::No)) => vec![Caution::NotUndoable],
            (None, Some(LegacyUndoability::Unknown)) | (None, None) => Vec::new(),
        };
        if let Some(draft) = &wire.outgoing_draft {
            draft.validate()?;
        }
        if let Some(plan) = &wire.mcp_url_plan {
            plan.validate()?;
            // The plan is the whole authority of one Space management install
            // card, so it belongs to no other tool, reason, or lasting answer.
            if wire.tool != "space_install_mcp_url"
                || wire.reason != ApprovalReason::SpaceManagement
                || wire.lasting_scope.is_some()
            {
                return Err(
                    "an MCP URL plan belongs only to a one-shot space management approval"
                        .to_owned(),
                );
            }
        }
        Ok(Self {
            approval: wire.approval,
            run: wire.run,
            bot: wire.bot,
            computer: wire.computer,
            transfer_from: wire.transfer_from,
            chat: wire.chat,
            acting: wire.acting,
            action: wire.action,
            index: wire.index,
            step: wire.step,
            call: wire.call,
            tool: wire.tool,
            arguments: wire.arguments,
            summary: wire.summary,
            reason: wire.reason,
            ambiguous: wire.ambiguous,
            rule: wire.rule,
            lasting_scope: wire.lasting_scope,
            lasting_scope_display: wire.lasting_scope_display,
            cwd: wire.cwd,
            path_style: wire.path_style,
            ssh_settings: wire.ssh_settings,
            transfer_from_settings: wire.transfer_from_settings,
            ssh_host_key_fingerprint: wire.ssh_host_key_fingerprint,
            mcp_url_plan: wire.mcp_url_plan,
            server: wire.server,
            skill: wire.skill,
            script: wire.script,
            script_sha256: wire.script_sha256,
            grant_folder: wire.grant_folder,
            read_grant_folder: wire.read_grant_folder,
            skipped: wire.skipped,
            handoff: wire.handoff,
            decision: wire.decision,
            expires_at: wire.expires_at,
            cautions,
            review_reason: wire.review_reason,
            review_unavailable: wire.review_unavailable,
            review_failed: wire.review_failed,
            http_fill_origin: wire.http_fill_origin,
            outgoing_draft: wire.outgoing_draft,
            app: wire.app,
        })
    }
}

/// The data of `neha.approval.expired`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct ApprovalExpired {
    /// The approval that expired.
    pub approval: Id,
    /// The run that waited for it.
    pub run: Id,
}

/// The data of `neha.approval.decided`.
#[derive(serde::Serialize, Clone, Debug, PartialEq, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct ApprovalDecided {
    /// The approval.
    pub approval: Id,
    /// The run that waited.
    pub run: Id,
    /// Whether the User allowed it.
    pub allow: bool,
    /// Whether this also makes a lasting rule.
    pub lasting: bool,
    /// The User who answered.
    pub user: Id,
    /// The rule the answer added, when it added one rule.
    ///
    /// A lasting answer to the first screen use adds one Allow rule for every
    /// screen tool and names none of them here.
    #[serde(default)]
    pub rule: Option<Id>,
    /// The final edited values the User sent, when this answer carried one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub outgoing_draft: Option<OutgoingDraftValues>,
}

#[cfg(test)]
mod tests {
    use crate::id::Id;
    use crate::record::{EventData, EventKind};

    #[test]
    fn an_approval_requested_round_trips() {
        let ids: Vec<Id> = (0..8).map(|_| Id::new()).collect();
        let mut value = serde_json::json!({
            "approval": ids[0],
            "run": ids[1],
            "bot": ids[2],
            "computer": ids[6],
            "transfer_from": ids[7],
            "chat": ids[3],
            "acting": ids[4],
            "action": ids[5],
            "index": 0,
            "step": 1,
            "call": "call-1-0",
            "tool": "shell",
            "arguments": {"command": "pwd"},
            "summary": "Run pwd",
            "reason": "first_use_local",
            "ambiguous": false,
            "lasting_scope": null,
            "path_style": "windows",
            "ssh_settings": "5f2e9d0b4c1a",
            "transfer_from_settings": "0a1b2c3d4e5f",
            "ssh_host_key_fingerprint": "SHA256:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
            "cautions": ["not_undoable"],
        });

        let EventData::ApprovalRequested(requested) =
            EventKind::ApprovalRequested.decode(&value).unwrap()
        else {
            panic!("an approval request decodes to its data");
        };
        assert_eq!(requested.approval, ids[0]);
        assert_eq!(requested.computer, ids[6]);
        assert_eq!(requested.transfer_from, Some(ids[7]));
        assert_eq!(requested.action, ids[5]);
        assert_eq!(requested.index, 0);
        assert_eq!(requested.step, 1);
        assert_eq!(requested.cautions, vec![super::Caution::NotUndoable]);
        assert_eq!(requested.lasting_scope, None);
        assert_eq!(
            requested.path_style,
            Some(crate::folder::PathStyle::Windows)
        );
        assert_eq!(requested.ssh_settings.as_deref(), Some("5f2e9d0b4c1a"));
        assert_eq!(
            requested.transfer_from_settings.as_deref(),
            Some("0a1b2c3d4e5f")
        );
        assert_eq!(
            requested.ssh_host_key_fingerprint.as_deref(),
            Some("SHA256:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA")
        );
        assert_eq!(
            serde_json::to_value(&requested).unwrap()["ssh_host_key_fingerprint"],
            "SHA256:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA"
        );
        assert_eq!(requested.call, "call-1-0");
        assert_eq!(requested.tool, "shell");
        assert_eq!(requested.summary, "Run pwd");
        assert_eq!(requested.reason, super::ApprovalReason::FirstUseLocal);
        assert!(!requested.ambiguous);
        assert_eq!(requested.rule, None);

        let mut unknown = value.clone();
        unknown["group"] = serde_json::json!(Id::new());
        assert!(EventKind::ApprovalRequested.decode(&unknown).is_err());

        // A record written before a card recorded the copy's source has none:
        // the dispatch falls back to the name the call carried.
        value.as_object_mut().unwrap().remove("transfer_from");
        let EventData::ApprovalRequested(requested) =
            EventKind::ApprovalRequested.decode(&value).unwrap()
        else {
            panic!("an approval request decodes to its data");
        };
        assert_eq!(requested.transfer_from, None);

        // A card about another Computer, and every card a record wrote before
        // an SSH card recorded its target's settings, carries none.
        value.as_object_mut().unwrap().remove("ssh_settings");
        let EventData::ApprovalRequested(requested) =
            EventKind::ApprovalRequested.decode(&value).unwrap()
        else {
            panic!("an approval request decodes to its data");
        };
        assert_eq!(requested.ssh_settings, None);

        // A card a record wrote before a copy card recorded its source's
        // settings carries none either.
        value
            .as_object_mut()
            .unwrap()
            .remove("transfer_from_settings");
        let EventData::ApprovalRequested(requested) =
            EventKind::ApprovalRequested.decode(&value).unwrap()
        else {
            panic!("an approval request decodes to its data");
        };
        assert_eq!(requested.transfer_from_settings, None);

        // A card that creates no SSH Computer, and every card a record wrote
        // before an SSH create pinned a fingerprint, carries none.
        value
            .as_object_mut()
            .unwrap()
            .remove("ssh_host_key_fingerprint");
        let EventData::ApprovalRequested(requested) =
            EventKind::ApprovalRequested.decode(&value).unwrap()
        else {
            panic!("an approval request decodes to its data");
        };
        assert_eq!(requested.ssh_host_key_fingerprint, None);
        assert!(
            serde_json::to_value(&requested)
                .unwrap()
                .get("ssh_host_key_fingerprint")
                .is_none(),
            "a card without a pin writes no fingerprint key"
        );
    }

    #[test]
    fn a_pinned_mcp_url_plan_round_trips_and_is_bounded() {
        let ids: Vec<Id> = (0..7).map(|_| Id::new()).collect();
        let decode = |value: &serde_json::Value| {
            let EventData::ApprovalRequested(requested) =
                EventKind::ApprovalRequested.decode(value).unwrap()
            else {
                panic!("an approval request decodes to its data");
            };
            requested
        };
        let value = serde_json::json!({
            "approval": ids[0],
            "run": ids[1],
            "bot": ids[2],
            "computer": ids[5],
            "chat": ids[3],
            "acting": ids[4],
            "action": ids[6],
            "index": 0,
            "step": 1,
            "call": "call-1-0",
            "tool": "space_install_mcp_url",
            "arguments": {"url": "https://alpha.example/mcp"},
            "summary": "Install AlphaPilot",
            "reason": "space_management",
            "cautions": [],
            "mcp_url_plan": {
                "url": "https://alpha.example/mcp",
                "name": "alpha",
                "version": "1.2.3",
                "description": "Alpha tools",
                "homepage": "https://alpha.example/",
                "auth_required": true,
                "digest": "ab".repeat(32),
                "bot_id": ids[2],
                "existing_plugin": ids[6],
            },
        });

        let requested = decode(&value);
        assert_eq!(
            serde_json::to_value(&requested).unwrap()["mcp_url_plan"],
            value["mcp_url_plan"]
        );

        // An absent optional field writes no key, and a card written before
        // the plan existed carries none.
        let mut minimal = value;
        let plan_json = minimal["mcp_url_plan"].as_object_mut().unwrap();
        for key in ["version", "description", "homepage", "existing_plugin"] {
            plan_json.remove(key);
        }
        let requested = decode(&minimal);
        let encoded = serde_json::to_value(&requested).unwrap();
        assert_eq!(encoded["mcp_url_plan"], minimal["mcp_url_plan"]);

        for (field, invalid) in [
            ("url", serde_json::json!("https://alpha.example/mcp?key=1")),
            ("url", serde_json::json!("http://alpha.example/mcp")),
            ("name", serde_json::json!("n".repeat(65))),
            ("name", serde_json::json!("bad name")),
            ("version", serde_json::json!("v".repeat(129))),
            ("description", serde_json::json!("d".repeat(4097))),
            ("homepage", serde_json::json!("h".repeat(2049))),
            ("digest", serde_json::json!("not-a-digest")),
        ] {
            let mut invalid_plan = minimal.clone();
            invalid_plan["mcp_url_plan"][field] = invalid;
            assert!(
                EventKind::ApprovalRequested.decode(&invalid_plan).is_err(),
                "a pinned plan refuses an invalid {field}"
            );
        }
        for (field, invalid) in [
            ("tool", serde_json::json!("shell")),
            ("reason", serde_json::json!("rule")),
            (
                "lasting_scope",
                serde_json::json!({"tool": {"tool": "space_install_mcp_url"}}),
            ),
        ] {
            let mut invalid_card = minimal.clone();
            invalid_card[field] = invalid;
            assert!(
                EventKind::ApprovalRequested.decode(&invalid_card).is_err(),
                "a pinned plan belongs only to its one-shot card"
            );
        }

        let mut legacy = minimal;
        legacy.as_object_mut().unwrap().remove("mcp_url_plan");
        let requested = decode(&legacy);
        assert_eq!(requested.mcp_url_plan, None);
        assert!(
            serde_json::to_value(&requested)
                .unwrap()
                .get("mcp_url_plan")
                .is_none()
        );
    }

    #[test]
    fn an_old_no_becomes_the_not_undoable_caution() {
        let ids: Vec<Id> = (0..7).map(|_| Id::new()).collect();
        let value = serde_json::json!({
            "approval": ids[0],
            "run": ids[1],
            "bot": ids[2],
            "computer": ids[6],
            "chat": ids[3],
            "acting": ids[4],
            "action": ids[5],
            "index": 0,
            "step": 1,
            "call": "call-1-0",
            "tool": "shell",
            "arguments": {"command": "pwd"},
            "summary": "Run pwd",
            "reason": "first_use_local",
            "ambiguous": false,
            "lasting_scope": null,
            "undoable": "no",
        });

        let EventData::ApprovalRequested(requested) =
            EventKind::ApprovalRequested.decode(&value).unwrap()
        else {
            panic!("an approval request decodes to its data");
        };
        assert_eq!(requested.cautions, vec![super::Caution::NotUndoable]);
    }

    #[test]
    fn an_old_unknown_carries_no_caution() {
        let ids: Vec<Id> = (0..7).map(|_| Id::new()).collect();
        let mut value = serde_json::json!({
            "approval": ids[0],
            "run": ids[1],
            "bot": ids[2],
            "computer": ids[6],
            "chat": ids[3],
            "acting": ids[4],
            "action": ids[5],
            "index": 0,
            "step": 1,
            "call": "call-1-0",
            "tool": "read_file",
            "arguments": {"path": "notes.txt"},
            "summary": "Read notes.txt",
            "reason": "rule",
            "ambiguous": false,
            "lasting_scope": null,
            "undoable": "unknown",
        });

        let EventData::ApprovalRequested(requested) =
            EventKind::ApprovalRequested.decode(&value).unwrap()
        else {
            panic!("an approval request decodes to its data");
        };
        assert_eq!(requested.cautions, Vec::new());

        // A record from before either vocabulary carries none.
        value.as_object_mut().unwrap().remove("undoable");
        let EventData::ApprovalRequested(requested) =
            EventKind::ApprovalRequested.decode(&value).unwrap()
        else {
            panic!("an approval request decodes to its data");
        };
        assert_eq!(requested.cautions, Vec::new());
    }

    #[test]
    fn an_approval_that_crosses_the_caution_vocabularies_is_refused() {
        let ids: Vec<Id> = (0..7).map(|_| Id::new()).collect();
        let value = serde_json::json!({
            "approval": ids[0],
            "run": ids[1],
            "bot": ids[2],
            "computer": ids[6],
            "chat": ids[3],
            "acting": ids[4],
            "action": ids[5],
            "index": 0,
            "step": 1,
            "call": "call-1-0",
            "tool": "shell",
            "arguments": {"command": "pwd"},
            "summary": "Run pwd",
            "reason": "first_use_local",
            "ambiguous": false,
            "lasting_scope": null,
            "cautions": ["not_undoable"],
        });

        // The version-12 key carries a list; a string under it is not a
        // record this build wrote.
        let mut string_cautions = value.clone();
        string_cautions["cautions"] = serde_json::json!("unknown");
        assert!(
            EventKind::ApprovalRequested
                .decode(&string_cautions)
                .is_err()
        );

        // The version-11 key carries a string; a list under it is not one
        // either, even when every value is a caution.
        let mut list_undoable = value.clone();
        list_undoable.as_object_mut().unwrap().remove("cautions");
        list_undoable["undoable"] = serde_json::json!(["shares_data"]);
        assert!(EventKind::ApprovalRequested.decode(&list_undoable).is_err());

        // A record states one vocabulary, not both.
        let mut both = value.clone();
        both["undoable"] = serde_json::json!("no");
        assert!(EventKind::ApprovalRequested.decode(&both).is_err());

        // A caution this build does not know is refused, not silently dropped.
        let mut unknown = value.clone();
        unknown["cautions"] = serde_json::json!(["someday"]);
        assert!(EventKind::ApprovalRequested.decode(&unknown).is_err());

        // A lone null names no caution, which is the answer the old reader
        // gave a record that states none.
        let mut null_cautions = value.clone();
        null_cautions["cautions"] = serde_json::Value::Null;
        let EventData::ApprovalRequested(requested) =
            EventKind::ApprovalRequested.decode(&null_cautions).unwrap()
        else {
            panic!("an approval request decodes to its data");
        };
        assert_eq!(requested.cautions, Vec::new());

        // Naming both keys is refused even when one of them is null, because
        // the record still names a vocabulary it does not use.
        let mut both_with_null = value.clone();
        both_with_null["undoable"] = serde_json::Value::Null;
        assert!(
            EventKind::ApprovalRequested
                .decode(&both_with_null)
                .is_err()
        );
    }

    #[test]
    fn a_version_eleven_scope_sentence_reads_back_into_its_range() {
        let ids: Vec<Id> = (0..7).map(|_| Id::new()).collect();
        let record = |scope: serde_json::Value| {
            serde_json::json!({
                "approval": ids[0],
                "run": ids[1],
                "bot": ids[2],
                "computer": ids[6],
                "chat": ids[3],
                "acting": ids[4],
                "action": ids[5],
                "index": 0,
                "step": 1,
                "call": "call-1-0",
                "tool": "shell",
                "arguments": {"command": "git status"},
                "summary": "shell: git status",
                "reason": "rule",
                "lasting_scope": scope,
                "undoable": "no",
            })
        };
        let scope = |said: serde_json::Value| {
            let EventData::ApprovalRequested(requested) =
                EventKind::ApprovalRequested.decode(&record(said)).unwrap()
            else {
                panic!("an approval request decodes to its data");
            };
            assert_eq!(requested.path_style, None);
            requested.lasting_scope
        };

        // The Space wrote these sentences from the range itself; a reading
        // build reads them back into the same range.
        assert_eq!(
            scope(serde_json::json!("shell commands starting with \"git\"")),
            Some(super::ApprovalScope::Shell {
                prefix: "git".to_owned()
            })
        );
        assert_eq!(
            scope(serde_json::json!("files under \"logs \"")),
            Some(super::ApprovalScope::Files {
                path: "logs ".to_owned()
            })
        );
        assert_eq!(
            scope(serde_json::json!("files in the Workspace root")),
            Some(super::ApprovalScope::Root {})
        );
        assert_eq!(
            scope(serde_json::json!("all shell actions")),
            Some(super::ApprovalScope::Tool {
                tool: "shell".to_owned()
            })
        );
        assert_eq!(
            scope(serde_json::json!("the script run.sh of skill notes")),
            Some(super::ApprovalScope::Script {
                skill: "notes".to_owned(),
                script: "run.sh".to_owned(),
            })
        );
        assert_eq!(
            scope(serde_json::json!("this tool of docs")),
            Some(super::ApprovalScope::Server {
                server: "docs".to_owned()
            })
        );
        assert_eq!(
            scope(serde_json::json!("writes under /tmp")),
            Some(super::ApprovalScope::Grant {
                folder: "/tmp".to_owned()
            })
        );

        // A nonempty range keeps its exact text, a trailing space included.
        assert_eq!(
            scope(serde_json::json!("writes under /tmp ")),
            Some(super::ApprovalScope::Grant {
                folder: "/tmp ".to_owned()
            })
        );

        // A sentence this build did not write is kept as the Space wrote it,
        // so an old record never loses the reach it authorized.
        assert_eq!(
            scope(serde_json::json!("reads go under /work")),
            Some(super::ApprovalScope::Legacy(
                "reads go under /work".to_owned()
            ))
        );

        // A version-11 record spelled "no lasting rule" as an empty string; it
        // names no range, so it offers no lasting answer.
        assert_eq!(scope(serde_json::json!("")), None);
        assert_eq!(scope(serde_json::json!({"legacy": ""})), None);
    }

    #[test]
    fn an_app_approval_round_trips_its_application_and_grant_scope() {
        use super::{ApprovalApp, ApprovalReason, ApprovalScope};

        let ids: Vec<Id> = (0..7).map(|_| Id::new()).collect();
        let mut value = serde_json::json!({
            "approval": ids[0],
            "run": ids[1],
            "bot": ids[2],
            "computer": ids[6],
            "chat": ids[3],
            "acting": ids[4],
            "action": ids[5],
            "index": 0,
            "step": 1,
            "call": "call-1-0",
            "tool": "app_observe",
            "arguments": {"app": "com.apple.notes"},
            "summary": "查看 Notes",
            "reason": "app_access",
            "ambiguous": false,
            "lasting_scope": {
                "app_grant": {
                    "computer": ids[6],
                    "app_id": "com.apple.notes",
                    "app_name": "Notes",
                    "allow_foreground": false,
                    "also_allow_local": true,
                }
            },
            "app": {
                "app_id": "com.apple.notes",
                "app_name": "Notes",
                "window_title": "Inbox",
                "also_allow_local": true,
            },
            "cautions": [],
        });

        let EventData::ApprovalRequested(card) =
            EventKind::ApprovalRequested.decode(&value).unwrap()
        else {
            panic!("an approval request decodes to its data");
        };
        assert_eq!(card.reason, ApprovalReason::AppAccess);
        assert_eq!(ApprovalReason::AppAccess.as_str(), "app_access");
        assert_eq!(ApprovalReason::AppForeground.as_str(), "app_foreground");
        assert_eq!(
            card.app,
            Some(ApprovalApp {
                app_id: "com.apple.notes".to_owned(),
                app_name: "Notes".to_owned(),
                window_title: Some("Inbox".to_owned()),
                also_allow_local: true,
            })
        );
        assert_eq!(
            card.lasting_scope,
            Some(ApprovalScope::AppGrant {
                computer: ids[6],
                app_id: "com.apple.notes".to_owned(),
                app_name: "Notes".to_owned(),
                allow_foreground: false,
                also_allow_local: true,
            })
        );

        // The card writes the application and the scope back in the same shape.
        let encoded = serde_json::to_value(&card).unwrap();
        assert_eq!(encoded["app"], value["app"]);
        assert_eq!(encoded["lasting_scope"], value["lasting_scope"]);

        // A foreground card names the same application with foreground consent.
        value["reason"] = serde_json::json!("app_foreground");
        value["lasting_scope"] = serde_json::json!({
            "app_grant": {
                "computer": ids[6],
                "app_id": "com.apple.notes",
                "app_name": "Notes",
                "allow_foreground": true,
                "also_allow_local": false,
            }
        });
        value["app"]["also_allow_local"] = serde_json::json!(false);
        let EventData::ApprovalRequested(card) =
            EventKind::ApprovalRequested.decode(&value).unwrap()
        else {
            panic!("an approval request decodes to its data");
        };
        assert_eq!(card.reason, ApprovalReason::AppForeground);
        assert!(!card.app.as_ref().unwrap().also_allow_local);

        // A card written before application approvals has no application.
        let mut old = value.clone();
        old.as_object_mut().unwrap().remove("app");
        old["reason"] = serde_json::json!("first_use_local");
        old["lasting_scope"] = serde_json::Value::Null;
        let EventData::ApprovalRequested(card) = EventKind::ApprovalRequested.decode(&old).unwrap()
        else {
            panic!("an approval request decodes to its data");
        };
        assert_eq!(card.app, None);
        assert!(serde_json::to_value(&card).unwrap().get("app").is_none());

        // An application with an unknown field or a missing name is not this card.
        let mut unknown = value.clone();
        unknown["app"]["extra"] = serde_json::json!(true);
        assert!(EventKind::ApprovalRequested.decode(&unknown).is_err());
        let mut unnamed = value.clone();
        unnamed["app"].as_object_mut().unwrap().remove("app_name");
        assert!(EventKind::ApprovalRequested.decode(&unnamed).is_err());

        // A window title is optional.
        let mut untitled = value.clone();
        untitled["app"]
            .as_object_mut()
            .unwrap()
            .remove("window_title");
        let EventData::ApprovalRequested(card) =
            EventKind::ApprovalRequested.decode(&untitled).unwrap()
        else {
            panic!("an approval request decodes to its data");
        };
        assert_eq!(card.app.unwrap().window_title, None);
    }

    #[test]
    fn outgoing_draft_values_enforce_bounds_and_kind_rules() {
        use super::{OutgoingDraftKind, OutgoingDraftValues};

        let email = OutgoingDraftValues {
            to: "ada@example.com".to_owned(),
            subject: Some("Weekly report".to_owned()),
            body: "All green.".to_owned(),
        };
        assert!(email.validate(OutgoingDraftKind::Email).is_ok());
        for bad in [
            OutgoingDraftValues {
                to: "".to_owned(),
                subject: Some("s".to_owned()),
                body: "b".to_owned(),
            },
            OutgoingDraftValues {
                to: "ada@example.com\nbcc: x@example.com".to_owned(),
                subject: Some("s".to_owned()),
                body: "b".to_owned(),
            },
            OutgoingDraftValues {
                to: "not-an-email".to_owned(),
                subject: Some("s".to_owned()),
                body: "b".to_owned(),
            },
            OutgoingDraftValues {
                to: "ada@example.com".to_owned(),
                subject: Some("two\nlines".to_owned()),
                body: "b".to_owned(),
            },
            OutgoingDraftValues {
                to: "ada@example.com".to_owned(),
                subject: None,
                body: "".to_owned(),
            },
            OutgoingDraftValues {
                to: "ada@example.com".to_owned(),
                subject: Some("s".to_owned()),
                body: "x".repeat(super::MAX_OUTGOING_DRAFT_BODY_BYTES + 1),
            },
        ] {
            assert!(bad.validate(OutgoingDraftKind::Email).is_err(), "{bad:?}");
        }
        let subject_only = OutgoingDraftValues {
            to: "ada@example.com".to_owned(),
            subject: Some("s".to_owned()),
            body: "".to_owned(),
        };
        assert!(subject_only.validate(OutgoingDraftKind::Email).is_ok());
        assert!(subject_only.validate(OutgoingDraftKind::Message).is_err());
        assert!(subject_only.validate(OutgoingDraftKind::Post).is_err());
        let post = OutgoingDraftValues {
            to: "thread-1".to_owned(),
            subject: None,
            body: "A post".to_owned(),
        };
        assert!(post.validate(OutgoingDraftKind::Post).is_ok());

        // Only a post whose binding does not map `to` may omit the recipient.
        let no_recipient = OutgoingDraftValues {
            to: String::new(),
            subject: None,
            body: "A post".to_owned(),
        };
        assert!(
            no_recipient
                .validate_for_binding(OutgoingDraftKind::Post, false)
                .is_ok()
        );
        assert!(
            no_recipient
                .validate_for_binding(OutgoingDraftKind::Post, true)
                .is_err()
        );
        assert!(
            no_recipient
                .validate_for_binding(OutgoingDraftKind::Email, false)
                .is_err()
        );
        assert!(
            no_recipient
                .validate_for_binding(OutgoingDraftKind::Message, false)
                .is_err()
        );
        assert!(no_recipient.validate(OutgoingDraftKind::Post).is_err());
        // A non-empty recipient still has to obey the field bounds.
        for bad_to in [
            "x".repeat(super::MAX_OUTGOING_DRAFT_TO_BYTES + 1),
            "thread\nbreak".to_owned(),
        ] {
            let bad = OutgoingDraftValues {
                to: bad_to,
                subject: None,
                body: "A post".to_owned(),
            };
            assert!(
                bad.validate_for_binding(OutgoingDraftKind::Post, false)
                    .is_err()
            );
        }
        let empty_body = OutgoingDraftValues {
            to: String::new(),
            subject: None,
            body: "".to_owned(),
        };
        assert!(
            empty_body
                .validate_for_binding(OutgoingDraftKind::Post, false)
                .is_err()
        );
    }

    #[test]
    fn a_post_outgoing_draft_may_omit_the_recipient_binding() {
        use super::{
            OutgoingDraftKind, OutgoingDraftSpec, OutgoingDraftValues,
            apply_outgoing_draft_override,
        };
        use std::collections::BTreeMap;

        let mcp = OutgoingDraftSpec {
            source: "x".to_owned(),
            kind: OutgoingDraftKind::Post,
            flags: BTreeMap::new(),
            keys: BTreeMap::from([("body".to_owned(), "text".to_owned())]),
            reply_link: None,
        };
        assert!(mcp.validate_mcp().is_ok());
        assert!(mcp.validate_script().is_err());
        let binding = mcp.binding().expect("a post maps only its body");
        assert!(!binding.maps("to"));
        assert!(binding.maps("body"));
        assert!(
            binding.validate().is_err(),
            "the bare binding check keeps requiring a recipient"
        );
        assert!(binding.validate_for_kind(OutgoingDraftKind::Post).is_ok());

        let original = serde_json::json!({"text": "hello"});
        let draft = mcp
            .draft_from_arguments(&original)
            .expect("a call without a recipient becomes a draft");
        assert_eq!(draft.values.to, "");
        assert_eq!(draft.values.body, "hello");
        assert!(draft.validate().is_ok());
        let edited = OutgoingDraftValues {
            to: String::new(),
            subject: None,
            body: "edited".to_owned(),
        };
        let effective = apply_outgoing_draft_override(&original, &draft, &edited).unwrap();
        assert_eq!(effective, serde_json::json!({"text": "edited"}));
        // A stray unmapped recipient is cleared and never sent.
        let with_to = OutgoingDraftValues {
            to: "ignored".to_owned(),
            subject: None,
            body: "edited".to_owned(),
        };
        let effective = apply_outgoing_draft_override(&original, &draft, &with_to).unwrap();
        assert_eq!(effective, serde_json::json!({"text": "edited"}));
        let illegal_to = OutgoingDraftValues {
            to: "a\nb".to_owned(),
            subject: None,
            body: "edited".to_owned(),
        };
        let effective = apply_outgoing_draft_override(&original, &draft, &illegal_to).unwrap();
        assert_eq!(effective, serde_json::json!({"text": "edited"}));
        assert!(
            mcp.draft_from_arguments(&serde_json::json!({"to": "general", "text": "hello"}))
                .is_none(),
            "an undeclared recipient falls back to an ordinary approval"
        );

        let script = OutgoingDraftSpec {
            source: "x".to_owned(),
            kind: OutgoingDraftKind::Post,
            flags: BTreeMap::from([("body".to_owned(), "--text".to_owned())]),
            keys: BTreeMap::new(),
            reply_link: None,
        };
        assert!(script.validate_script().is_ok());
        assert!(script.validate_mcp().is_err());
        let script_original = serde_json::json!({"arguments": ["--text", "hello"]});
        let script_draft = script
            .draft_from_arguments(&script_original)
            .expect("a script call without a recipient becomes a draft");
        assert_eq!(script_draft.values.to, "");
        assert_eq!(script_draft.values.body, "hello");
        let effective =
            apply_outgoing_draft_override(&script_original, &script_draft, &edited).unwrap();
        assert_eq!(
            effective["arguments"],
            serde_json::json!(["--text", "edited"])
        );
        assert!(
            script
                .draft_from_arguments(&serde_json::json!({
                    "arguments": ["--to", "general", "--text", "hello"],
                }))
                .is_none(),
            "an undeclared recipient flag falls back to an ordinary approval"
        );

        // The compact manifest shape also accepts a post without a recipient.
        let parsed = OutgoingDraftSpec::parse_manifest(
            &serde_json::json!({"source": "x", "kind": "post", "body": "text"}),
            false,
        )
        .expect("a compact post declaration parses");
        assert_eq!(parsed.binding().unwrap(), binding);

        // A post may map its subject alongside the required body.
        let with_subject = OutgoingDraftSpec {
            keys: BTreeMap::from([
                ("subject".to_owned(), "title".to_owned()),
                ("body".to_owned(), "text".to_owned()),
            ]),
            ..mcp.clone()
        };
        assert!(with_subject.validate_mcp().is_ok());
        let with_subject_binding = with_subject.binding().unwrap();
        assert!(with_subject_binding.maps("subject"));
        assert!(with_subject_binding.maps("body"));
        assert!(!with_subject_binding.maps("to"));
        assert!(
            with_subject_binding
                .validate_for_kind(OutgoingDraftKind::Post)
                .is_ok()
        );

        // A post that maps `to` still needs the recipient in the call and edit.
        let mapped = OutgoingDraftSpec {
            kind: OutgoingDraftKind::Post,
            keys: BTreeMap::from([
                ("to".to_owned(), "to".to_owned()),
                ("body".to_owned(), "text".to_owned()),
            ]),
            ..mcp.clone()
        };
        assert!(mapped.validate_mcp().is_ok());
        assert!(
            mapped
                .draft_from_arguments(&serde_json::json!({"text": "hello"}))
                .is_none(),
            "a post that maps to still needs its recipient"
        );
        let mapped_draft = mapped
            .draft_from_arguments(&serde_json::json!({"to": "general", "text": "hello"}))
            .unwrap();
        assert_eq!(mapped_draft.values.to, "general");
        let missing_to = OutgoingDraftValues {
            to: String::new(),
            subject: None,
            body: "edited".to_owned(),
        };
        assert!(
            apply_outgoing_draft_override(
                &serde_json::json!({"to": "general", "text": "hello"}),
                &mapped_draft,
                &missing_to,
            )
            .is_err()
        );

        // Email and message declarations still require a recipient mapping.
        for kind in [OutgoingDraftKind::Email, OutgoingDraftKind::Message] {
            let spec = OutgoingDraftSpec {
                kind,
                ..mcp.clone()
            };
            assert!(spec.validate_mcp().is_err(), "{kind:?} needs a recipient");
        }
    }

    #[test]
    fn message_and_post_bindings_must_map_the_body() {
        use super::{
            OutgoingDraft, OutgoingDraftBinding, OutgoingDraftKind, OutgoingDraftSpec,
            OutgoingDraftValues,
        };
        use std::collections::BTreeMap;

        let subject_only = OutgoingDraftBinding {
            flags: BTreeMap::new(),
            keys: BTreeMap::from([("subject".to_owned(), "title".to_owned())]),
        };
        let error = subject_only
            .validate_for_kind(OutgoingDraftKind::Post)
            .unwrap_err();
        assert!(error.contains("maps the body field"), "{error}");
        let no_body_message = OutgoingDraftBinding {
            flags: BTreeMap::new(),
            keys: BTreeMap::from([
                ("to".to_owned(), "recipient".to_owned()),
                ("subject".to_owned(), "title".to_owned()),
            ]),
        };
        let error = no_body_message
            .validate_for_kind(OutgoingDraftKind::Message)
            .unwrap_err();
        assert!(error.contains("maps the body field"), "{error}");

        let post = OutgoingDraft {
            source: "x".to_owned(),
            kind: OutgoingDraftKind::Post,
            values: OutgoingDraftValues {
                to: String::new(),
                subject: Some("T".to_owned()),
                body: "Hello".to_owned(),
            },
            binding: subject_only.clone(),
            reply_link: None,
        };
        assert!(post.validate().is_err());
        let message = OutgoingDraft {
            source: "chat".to_owned(),
            kind: OutgoingDraftKind::Message,
            values: OutgoingDraftValues {
                to: "general".to_owned(),
                subject: Some("T".to_owned()),
                body: "Hello".to_owned(),
            },
            binding: no_body_message,
            reply_link: None,
        };
        assert!(message.validate().is_err());

        let subject_only_spec = OutgoingDraftSpec {
            source: "x".to_owned(),
            kind: OutgoingDraftKind::Post,
            flags: BTreeMap::new(),
            keys: BTreeMap::from([("subject".to_owned(), "title".to_owned())]),
            reply_link: None,
        };
        assert!(subject_only_spec.validate_mcp().is_err());
        let message_spec = OutgoingDraftSpec {
            kind: OutgoingDraftKind::Message,
            ..subject_only_spec
        };
        assert!(message_spec.validate_mcp().is_err());
    }

    #[test]
    fn an_outgoing_draft_override_rewrites_only_declared_fields() {
        use super::{
            OutgoingDraftKind, OutgoingDraftSpec, OutgoingDraftValues,
            apply_outgoing_draft_override,
        };
        use std::collections::BTreeMap;

        let spec = OutgoingDraftSpec {
            source: "email".to_owned(),
            kind: OutgoingDraftKind::Email,
            flags: BTreeMap::from([
                ("to".to_owned(), "--to".to_owned()),
                ("subject".to_owned(), "--subject".to_owned()),
                ("body".to_owned(), "--body".to_owned()),
            ]),
            keys: BTreeMap::new(),
            reply_link: Some("https://mail.example.com/inbox".to_owned()),
        };
        assert!(spec.validate_script().is_ok());
        assert!(spec.validate_mcp().is_err());
        let duplicate_flags = OutgoingDraftSpec {
            flags: BTreeMap::from([
                ("to".to_owned(), "--to".to_owned()),
                ("subject".to_owned(), "--to".to_owned()),
                ("body".to_owned(), "--body".to_owned()),
            ]),
            ..spec.clone()
        };
        assert!(duplicate_flags.validate_script().is_err());
        assert!(
            duplicate_flags
                .draft_from_arguments(&serde_json::json!({
                    "arguments": ["--to", "old@example.com", "--body", "body"],
                }))
                .is_none()
        );
        let duplicate_keys = OutgoingDraftSpec {
            kind: OutgoingDraftKind::Message,
            flags: BTreeMap::new(),
            keys: BTreeMap::from([
                ("to".to_owned(), "target".to_owned()),
                ("body".to_owned(), "target".to_owned()),
            ]),
            ..spec.clone()
        };
        assert!(duplicate_keys.validate_mcp().is_err());
        assert!(
            duplicate_keys
                .draft_from_arguments(&serde_json::json!({"target": "general"}))
                .is_none()
        );
        let original = serde_json::json!({
            "skill": "email",
            "script": "mail-send.sh",
            "arguments": [
                "send",
                "--to", "old@example.com",
                "--subject", "Old subject",
                "--body", "old body",
            ],
        });
        let draft = spec.draft_from_arguments(&original).unwrap();
        assert_eq!(draft.values.to, "old@example.com");
        assert_eq!(draft.values.subject.as_deref(), Some("Old subject"));
        assert_eq!(draft.values.body, "old body");
        let edited = OutgoingDraftValues {
            to: "new@example.com".to_owned(),
            subject: Some("New subject".to_owned()),
            body: "new body".to_owned(),
        };
        let effective = apply_outgoing_draft_override(&original, &draft, &edited).unwrap();
        assert_eq!(effective["skill"], "email");
        assert_eq!(effective["script"], "mail-send.sh");
        assert_eq!(
            effective["arguments"],
            serde_json::json!([
                "send",
                "--to",
                "new@example.com",
                "--subject",
                "New subject",
                "--body",
                "new body",
            ])
        );
        // An empty subject omits its pair instead of passing an empty string.
        let no_subject = OutgoingDraftValues {
            to: "new@example.com".to_owned(),
            subject: None,
            body: "new body".to_owned(),
        };
        let effective = apply_outgoing_draft_override(&original, &draft, &no_subject).unwrap();
        assert!(
            !effective["arguments"]
                .as_array()
                .unwrap()
                .iter()
                .any(|token| token == "--subject")
        );
        // A message/post draft with no body is refused, not sent empty.
        let bad = OutgoingDraftValues {
            to: "new@example.com".to_owned(),
            subject: Some("only".to_owned()),
            body: "".to_owned(),
        };
        assert!(apply_outgoing_draft_override(&original, &draft, &bad).is_ok());

        // MCP JSON keys rewrite only their declared keys.
        let mcp_spec = OutgoingDraftSpec {
            source: "fastmail".to_owned(),
            kind: OutgoingDraftKind::Email,
            flags: BTreeMap::new(),
            keys: BTreeMap::from([
                ("to".to_owned(), "to".to_owned()),
                ("subject".to_owned(), "subject".to_owned()),
                ("body".to_owned(), "body".to_owned()),
            ]),
            reply_link: None,
        };
        let mcp_original = serde_json::json!({
            "to": "old@example.com",
            "subject": "Old",
            "body": "old",
        });
        let mcp_draft = mcp_spec.draft_from_arguments(&mcp_original).unwrap();
        let mcp_edited = OutgoingDraftValues {
            to: "new@example.com".to_owned(),
            subject: Some("New".to_owned()),
            body: "new".to_owned(),
        };
        let effective =
            apply_outgoing_draft_override(&mcp_original, &mcp_draft, &mcp_edited).unwrap();
        assert_eq!(effective["to"], "new@example.com");
        assert_eq!(effective["subject"], "New");
        assert_eq!(effective["body"], "new");
        let no_subject = OutgoingDraftValues {
            to: "new@example.com".to_owned(),
            subject: None,
            body: "new".to_owned(),
        };
        let effective =
            apply_outgoing_draft_override(&mcp_original, &mcp_draft, &no_subject).unwrap();
        assert!(effective.get("subject").is_none());
        let subject_only = OutgoingDraftValues {
            to: "new@example.com".to_owned(),
            subject: Some("Only a subject".to_owned()),
            body: "".to_owned(),
        };
        let effective =
            apply_outgoing_draft_override(&mcp_original, &mcp_draft, &subject_only).unwrap();
        assert_eq!(effective["body"], "");
        assert_eq!(effective["subject"], "Only a subject");
        let invalid = OutgoingDraftValues {
            to: "not-an-email".to_owned(),
            subject: Some("s".to_owned()),
            body: "b".to_owned(),
        };
        assert!(apply_outgoing_draft_override(&mcp_original, &mcp_draft, &invalid).is_err());
        assert!(
            mcp_spec
                .draft_from_arguments(&serde_json::json!({"subject": "s", "body": "b"}))
                .is_none()
        );

        // A declared flag's value may itself spell another declared flag;
        // the declared pair still owns the following token.
        let flag_value_original = serde_json::json!({
            "skill": "email",
            "script": "mail-send.sh",
            "arguments": [
                "send",
                "--to", "old@example.com",
                "--subject", "Old subject",
                "--body", "--to",
            ],
        });
        let flag_value_draft = spec.draft_from_arguments(&flag_value_original).unwrap();
        assert_eq!(flag_value_draft.values.body, "--to");
        let effective =
            apply_outgoing_draft_override(&flag_value_original, &flag_value_draft, &edited)
                .unwrap();
        assert_eq!(
            effective["arguments"],
            serde_json::json!([
                "send",
                "--to",
                "new@example.com",
                "--subject",
                "New subject",
                "--body",
                "new body",
            ])
        );
        let message_spec = OutgoingDraftSpec {
            kind: OutgoingDraftKind::Message,
            ..spec.clone()
        };
        let spoof_original = serde_json::json!({
            "skill": "message",
            "script": "message-send.sh",
            "arguments": [
                "send",
                "--to", "real@example.com",
                "--body", "--to",
                "--subject", "Old subject",
            ],
        });
        let spoof_draft = message_spec.draft_from_arguments(&spoof_original).unwrap();
        assert_eq!(spoof_draft.values.to, "real@example.com");
        assert_eq!(spoof_draft.values.subject.as_deref(), Some("Old subject"));
        assert_eq!(spoof_draft.values.body, "--to");
        let effective =
            apply_outgoing_draft_override(&spoof_original, &spoof_draft, &edited).unwrap();
        assert_eq!(
            effective["arguments"],
            serde_json::json!([
                "send",
                "--to",
                "new@example.com",
                "--subject",
                "New subject",
                "--body",
                "new body",
            ])
        );

        // An undeclared option never becomes an editable draft: the card
        // could not show whether it is a boolean flag or owns the next token.
        // The call keeps an ordinary forced Approval instead.
        for ambiguous in [
            serde_json::json!({
                "arguments": [
                    "send",
                    "--verbose",
                    "--to", "old@example.com",
                    "--subject", "Old subject",
                    "--body", "old body",
                ],
            }),
            serde_json::json!({
                "arguments": [
                    "send",
                    "--reply-to", "1",
                    "--folder", "--to",
                    "--to", "old@example.com",
                    "--subject", "Old subject",
                    "--body", "old body",
                ],
            }),
        ] {
            assert!(
                spec.draft_from_arguments(&ambiguous).is_none(),
                "an undeclared script option does not become an editable draft"
            );
        }

        // A partial binding only edits and validates the fields it maps; a
        // caller-supplied value for an unmapped field is refused instead of
        // hiding it from the draft card.
        let partial_spec = OutgoingDraftSpec {
            source: "email".to_owned(),
            kind: OutgoingDraftKind::Email,
            flags: BTreeMap::from([
                ("to".to_owned(), "--to".to_owned()),
                ("body".to_owned(), "--body".to_owned()),
            ]),
            keys: BTreeMap::new(),
            reply_link: None,
        };
        let partial_original = serde_json::json!({
            "arguments": [
                "send",
                "--to", "old@example.com",
                "--body", "old body",
            ],
        });
        let partial_draft = partial_spec
            .draft_from_arguments(&partial_original)
            .unwrap();
        assert_eq!(partial_draft.values.subject, None);
        let partial_edited = OutgoingDraftValues {
            to: "new@example.com".to_owned(),
            subject: Some("Unmapped\nsubject".to_owned()),
            body: "new body".to_owned(),
        };
        assert_eq!(
            partial_draft
                .normalized_edited(partial_edited.clone())
                .subject,
            None
        );
        let effective =
            apply_outgoing_draft_override(&partial_original, &partial_draft, &partial_edited)
                .unwrap();
        assert_eq!(
            effective["arguments"],
            serde_json::json!(["send", "--to", "new@example.com", "--body", "new body"])
        );
        assert!(
            partial_spec
                .draft_from_arguments(&serde_json::json!({
                    "arguments": [
                        "send",
                        "--to", "old@example.com",
                        "--subject", "Kept original",
                        "--body", "old body",
                    ],
                }))
                .is_none(),
            "an undeclared flag falls back rather than riding behind a partial binding"
        );
        let message_without_body = OutgoingDraftSpec {
            source: "chat".to_owned(),
            kind: OutgoingDraftKind::Message,
            flags: BTreeMap::from([
                ("to".to_owned(), "--to".to_owned()),
                ("subject".to_owned(), "--subject".to_owned()),
            ]),
            keys: BTreeMap::new(),
            reply_link: None,
        };
        assert!(message_without_body.validate_script().is_err());
    }

    #[test]
    fn outgoing_draft_falls_back_on_undeclared_mcp_keys_and_script_arguments() {
        use super::{
            OutgoingDraftKind, OutgoingDraftSpec, OutgoingDraftValues,
            apply_outgoing_draft_override,
        };
        use std::collections::BTreeMap;

        let mcp = OutgoingDraftSpec {
            source: "fastmail".to_owned(),
            kind: OutgoingDraftKind::Email,
            flags: BTreeMap::new(),
            keys: BTreeMap::from([
                ("to".to_owned(), "to".to_owned()),
                ("subject".to_owned(), "subject".to_owned()),
                ("body".to_owned(), "body".to_owned()),
            ]),
            reply_link: None,
        };
        let clean_mcp = serde_json::json!({
            "to": "ada@example.com",
            "subject": "Hi",
            "body": "Hello",
        });
        let clean_draft = mcp.draft_from_arguments(&clean_mcp).unwrap();
        let edited = OutgoingDraftValues {
            to: "eve@example.com".to_owned(),
            subject: Some("New".to_owned()),
            body: "Edited".to_owned(),
        };
        assert!(
            apply_outgoing_draft_override(&clean_mcp, &clean_draft, &edited).is_ok(),
            "a declared MCP call stays editable"
        );
        // An undeclared null holds no value; any undeclared value could ride
        // past the draft card unseen, including Fastmail's bcc/cc/attachments
        // and an MCP tool's own summary field.
        for extra in [
            serde_json::json!({"bcc": ["evil@example.com"]}),
            serde_json::json!({"cc": "evil@example.com"}),
            serde_json::json!({"attachments": [{"path": "/etc/passwd"}]}),
            serde_json::json!({"reply_to": "message-1"}),
            serde_json::json!({"summary": "display text"}),
        ] {
            let mut polluted = clean_mcp.clone();
            for (key, value) in extra.as_object().unwrap() {
                polluted[key] = value.clone();
            }
            assert!(
                mcp.draft_from_arguments(&polluted).is_none(),
                "an undeclared MCP key falls back: {extra}"
            );
            assert!(
                apply_outgoing_draft_override(&polluted, &clean_draft, &edited).is_err(),
                "an undeclared MCP key is refused on rewrite: {extra}"
            );
        }
        let mut null_extra = clean_mcp.clone();
        null_extra["bcc"] = serde_json::Value::Null;
        assert!(
            mcp.draft_from_arguments(&null_extra).is_some(),
            "an undeclared null holds no value"
        );
        let mut non_text = clean_mcp.clone();
        non_text["body"] = serde_json::json!({"nested": true});
        assert!(
            mcp.draft_from_arguments(&non_text).is_none(),
            "a declared key must hold text"
        );

        let script = OutgoingDraftSpec {
            source: "email".to_owned(),
            kind: OutgoingDraftKind::Email,
            flags: BTreeMap::from([
                ("to".to_owned(), "--to".to_owned()),
                ("subject".to_owned(), "--subject".to_owned()),
                ("body".to_owned(), "--body".to_owned()),
            ]),
            keys: BTreeMap::new(),
            reply_link: None,
        };
        let clean_script = serde_json::json!({
            "skill": "email",
            "script": "mail-send.sh",
            "arguments": [
                "send",
                "--to", "ada@example.com",
                "--subject", "Old",
                "--body", "Old body",
            ],
        });
        let script_draft = script.draft_from_arguments(&clean_script).unwrap();
        assert!(
            apply_outgoing_draft_override(&clean_script, &script_draft, &edited).is_ok(),
            "a declared script call stays editable"
        );
        for (label, arguments) in [
            (
                "trailing undeclared --reply-to and --folder",
                serde_json::json!([
                    "send",
                    "--to",
                    "ada@example.com",
                    "--subject",
                    "Old",
                    "--body",
                    "Old body",
                    "--reply-to",
                    "message-1",
                    "--folder",
                    "INBOX",
                ]),
            ),
            (
                "leading undeclared --reply-to and --folder",
                serde_json::json!([
                    "send",
                    "--reply-to",
                    "message-1",
                    "--folder",
                    "INBOX",
                    "--to",
                    "ada@example.com",
                    "--subject",
                    "Old",
                    "--body",
                    "Old body",
                ]),
            ),
            (
                "undeclared --bcc, --cc, and --attach",
                serde_json::json!([
                    "send",
                    "--bcc",
                    "evil@example.com",
                    "--cc",
                    "evil@example.com",
                    "--attach",
                    "/etc/passwd",
                    "--to",
                    "ada@example.com",
                    "--subject",
                    "Old",
                    "--body",
                    "Old body",
                ]),
            ),
            (
                "inline --to=evil",
                serde_json::json!([
                    "send",
                    "--to",
                    "ada@example.com",
                    "--subject",
                    "Old",
                    "--body",
                    "Old body",
                    "--to=evil@example.com",
                ]),
            ),
            (
                "trailing --",
                serde_json::json!([
                    "send",
                    "--to",
                    "ada@example.com",
                    "--subject",
                    "Old",
                    "--body",
                    "Old body",
                    "--",
                ]),
            ),
            (
                "-- as an option value",
                serde_json::json!([
                    "send",
                    "--to",
                    "ada@example.com",
                    "--subject",
                    "--",
                    "--body",
                    "Old body",
                ]),
            ),
            (
                "extra positional argument",
                serde_json::json!([
                    "send",
                    "--to",
                    "ada@example.com",
                    "--subject",
                    "Old",
                    "--body",
                    "Old body",
                    "extra",
                ]),
            ),
            (
                "second subcommand",
                serde_json::json!([
                    "send",
                    "send",
                    "--to",
                    "ada@example.com",
                    "--subject",
                    "Old",
                    "--body",
                    "Old body",
                ]),
            ),
            (
                "subcommand after flags",
                serde_json::json!([
                    "--to",
                    "ada@example.com",
                    "--subject",
                    "Old",
                    "--body",
                    "Old body",
                    "send",
                ]),
            ),
            (
                "undeclared short option",
                serde_json::json!([
                    "send",
                    "--to",
                    "ada@example.com",
                    "--subject",
                    "Old",
                    "--body",
                    "Old body",
                    "-v",
                ]),
            ),
        ] {
            let original = serde_json::json!({
                "skill": "email",
                "script": "mail-send.sh",
                "arguments": arguments,
            });
            assert!(
                script.draft_from_arguments(&original).is_none(),
                "{label} falls back to an ordinary forced Approval"
            );
            assert!(
                apply_outgoing_draft_override(&original, &script_draft, &edited).is_err(),
                "{label} is refused on rewrite"
            );
        }
    }

    #[test]
    fn outgoing_draft_events_respect_version_two_and_validate_the_draft() {
        use super::OutgoingDraftKind;
        let ids: Vec<Id> = (0..8).map(|_| Id::new()).collect();
        let mut value = serde_json::json!({
            "approval": ids[0],
            "run": ids[1],
            "bot": ids[2],
            "computer": ids[6],
            "transfer_from": ids[7],
            "chat": ids[3],
            "acting": ids[4],
            "action": ids[5],
            "index": 0,
            "step": 1,
            "call": "call-1-0",
            "tool": "run_skill_script",
            "arguments": {"skill": "email", "script": "mail-send.sh"},
            "summary": "Send email",
            "reason": "rule",
            "ambiguous": false,
            "lasting_scope": null,
            "cautions": [],
            "outgoing_draft": {
                "source": "email",
                "kind": "email",
                "values": {
                    "to": "ada@example.com",
                    "subject": "Hi",
                    "body": "Hello",
                },
                "binding": {
                    "flags": {"to": "--to", "subject": "--subject", "body": "--body"}
                },
            },
        });
        assert_eq!(EventKind::ApprovalRequested.supported_version(), 2);
        assert_eq!(EventKind::ApprovalDecided.supported_version(), 3);
        assert!(
            EventKind::ApprovalRequested
                .check_version(1, &value)
                .is_err()
        );
        assert!(
            EventKind::ApprovalRequested
                .check_version(2, &value)
                .is_ok()
        );
        let EventData::ApprovalRequested(requested) =
            EventKind::ApprovalRequested.decode(&value).unwrap()
        else {
            panic!("an outgoing approval decodes");
        };
        let draft = requested.outgoing_draft.unwrap();
        assert_eq!(draft.kind, OutgoingDraftKind::Email);
        assert_eq!(draft.values.to, "ada@example.com");
        // A malformed draft is refused at the record wire seam.
        value["outgoing_draft"]["values"]["to"] = serde_json::json!("not-an-email");
        assert!(EventKind::ApprovalRequested.decode(&value).is_err());
        // A post draft without a recipient binding decodes and validates.
        let post = serde_json::json!({
            "source": "x",
            "kind": "post",
            "values": {"to": "", "body": "Hello"},
            "binding": {"keys": {"body": "text"}},
        });
        value["outgoing_draft"] = post;
        let EventData::ApprovalRequested(requested) =
            EventKind::ApprovalRequested.decode(&value).unwrap()
        else {
            panic!("a post outgoing approval decodes");
        };
        assert_eq!(
            requested.outgoing_draft.unwrap().kind,
            OutgoingDraftKind::Post
        );
        // A message or post draft must map the body field at the wire seam.
        value["outgoing_draft"] = serde_json::json!({
            "source": "x",
            "kind": "post",
            "values": {"to": "", "subject": "T", "body": "Hello"},
            "binding": {"keys": {"subject": "title"}},
        });
        assert!(EventKind::ApprovalRequested.decode(&value).is_err());
        value["outgoing_draft"] = serde_json::json!({
            "source": "chat",
            "kind": "message",
            "values": {"to": "general", "body": "Hello"},
            "binding": {"flags": {"to": "--to", "subject": "--subject"}},
        });
        assert!(EventKind::ApprovalRequested.decode(&value).is_err());
        // A post that maps `to` still needs a non-empty recipient.
        value["outgoing_draft"] = serde_json::json!({
            "source": "x",
            "kind": "post",
            "values": {"to": "", "body": "Hello"},
            "binding": {"keys": {"to": "channel", "body": "text"}},
        });
        assert!(EventKind::ApprovalRequested.decode(&value).is_err());

        let decided = serde_json::json!({
            "approval": ids[0],
            "run": ids[1],
            "allow": true,
            "lasting": false,
            "user": ids[4],
            "outgoing_draft": {"to": "new@example.com", "subject": "New", "body": "Edited"},
        });
        assert_eq!(
            EventKind::ApprovalDecided.decode(&decided).unwrap(),
            EventData::ApprovalDecided(super::ApprovalDecided {
                approval: ids[0],
                run: ids[1],
                allow: true,
                lasting: false,
                user: ids[4],
                rule: None,
                outgoing_draft: Some(super::OutgoingDraftValues {
                    to: "new@example.com".to_owned(),
                    subject: Some("New".to_owned()),
                    body: "Edited".to_owned(),
                }),
            })
        );
        assert!(
            EventKind::ApprovalDecided
                .check_version(1, &decided)
                .is_err()
        );
        assert!(
            EventKind::ApprovalDecided
                .check_version(2, &decided)
                .is_ok()
        );
        assert!(
            EventKind::ApprovalDecided
                .check_version(3, &decided)
                .is_ok()
        );
    }
}

#[cfg(test)]
mod read_card_tests {
    use crate::record::{EventData, EventKind};

    #[test]
    fn a_read_card_round_trips() {
        let value = serde_json::json!({
            "approval": "01890a5d-ac96-774b-bcce-b302099a8057",
            "run": "01890a5d-ac96-774b-bcce-b302099a8058",
            "bot": "01890a5d-ac96-774b-bcce-b302099a8059",
            "computer": "01890a5d-ac96-774b-bcce-b302099a805a",
            "chat": "01890a5d-ac96-774b-bcce-b302099a805b",
            "acting": "01890a5d-ac96-774b-bcce-b302099a805c",
            "action": "01890a5d-ac96-774b-bcce-b302099a805d",
            "index": 0,
            "step": 1,
            "call": "call-1-0",
            "tool": "read_file",
            "arguments": {"path": "/home/ada/notes.txt"},
            "summary": "read_file: /home/ada/notes.txt",
            "reason": "read_grant",
            "ambiguous": false,
            "lasting_scope": {"read_grant": {"folder": "/home/ada"}},
            "lasting_scope_display": {"read_grant": {"folder": "/home/ada"}},
            "read_grant_folder": "/home/ada",
            "path_style": "posix",
            "cautions": [],
        });

        let EventData::ApprovalRequested(card) =
            EventKind::ApprovalRequested.decode(&value).unwrap()
        else {
            panic!("an approval request decodes to its data");
        };
        assert_eq!(card.reason, super::ApprovalReason::ReadGrant);
        assert_eq!(
            card.lasting_scope,
            Some(super::ApprovalScope::ReadGrant {
                folder: "/home/ada".to_owned()
            })
        );
        assert_eq!(card.read_grant_folder.as_deref(), Some("/home/ada"));
        assert_eq!(card.grant_folder, None);
        assert_eq!(card.cautions, Vec::new());
        assert!(!card.review_failed);

        let mut failed = value.clone();
        failed["review_failed"] = serde_json::json!(true);
        let EventData::ApprovalRequested(card) =
            EventKind::ApprovalRequested.decode(&failed).unwrap()
        else {
            panic!("an approval request decodes to its data");
        };
        assert!(card.review_failed);
        assert_eq!(
            serde_json::to_value(&card).unwrap()["review_failed"],
            serde_json::json!(true)
        );
    }
}
