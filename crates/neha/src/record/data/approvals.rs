//! Approval event data and its historical wire shapes.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::folder::PathStyle;
use crate::id::Id;
use crate::record::{EventDataError, SkippedCall, decode};
use crate::time::Timestamp;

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
    /// Auto review asked about a call Standard would have run, because the
    /// Run had read untrusted text first.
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
    fn an_approval_decided_round_trips() {
        let (approval, run, user, rule) = (Id::new(), Id::new(), Id::new(), Id::new());
        let value = serde_json::json!({
            "approval": approval,
            "run": run,
            "allow": true,
            "lasting": true,
            "user": user,
            "rule": rule,
        });

        let EventData::ApprovalDecided(decided) =
            EventKind::ApprovalDecided.decode(&value).unwrap()
        else {
            panic!("a decision decodes to its data");
        };
        assert_eq!(decided.approval, approval);
        assert_eq!(decided.run, run);
        assert!(decided.allow);
        assert!(decided.lasting);
        assert_eq!(decided.user, user);
        assert_eq!(decided.rule, Some(rule));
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
    }
}
