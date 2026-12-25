//! Vault and credential event data, wire shapes, and validation.

use ts_rs::TS;

use serde::{Deserialize, Serialize};

use std::collections::BTreeMap;

use crate::id::Id;
use crate::record::EventDataError;
use crate::time::Timestamp;
use crate::vault::{self, VaultBots, VaultKind, VaultSchema, VaultTemplate};

/// The values a schema-shaped entry carries outside its sealed fields.
type PublicValues = BTreeMap<String, serde_json::Value>;

/// The data of `neha.vault.requested`.
///
/// One credential request: a Bot asks the acting User for a Vault entry of a
/// kind, under a name, with a label and a purpose the card reads. The request
/// waits until the User saves the entry (a `neha.vault.saved` names the request)
/// or declines it. `replace` names the entry the request replaces when the
/// owner already holds one under the name.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct VaultRequested {
    /// The request.
    pub request: Id,
    /// The run that waits for the answer.
    pub run: Id,
    /// The Chat the card appears in.
    pub chat: Id,
    /// The Bot that asks.
    pub bot: Id,
    /// The User the Bot acts for; they answer.
    pub acting: Id,
    /// The step the request belongs to.
    pub step: u32,
    /// The call's position among the step's calls, from zero.
    pub index: u32,
    /// The tool-call identifier.
    pub call: String,
    /// The kind of entry the Bot asks for.
    pub kind: VaultKind,
    /// The name the entry takes.
    pub name: String,
    /// The text the card's title reads.
    pub label: String,
    /// Why the Bot asks, in words the User reads.
    pub purpose: String,
    /// The entry this request replaces, when the name is taken.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replace: Option<Id>,
    /// When an unattended run's request expires; absent for an attended run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<Timestamp>,
    /// The built-in shape the entry takes; absent for the single-value entry a
    /// record written before schemas existed holds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub template: Option<VaultTemplate>,
    /// The fields a custom entry declares; absent for a built-in template.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schema: Option<Box<VaultSchema>>,
    /// The non-secret values a form starts with; absent for none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(type = "Record<string, unknown> | null")]
    pub defaults: Option<PublicValues>,
    /// Whether this request collects a one-off answer that must never be saved
    /// to the Vault or reuse an existing Vault entry (e.g., an OTP code).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub ephemeral_only: bool,
}

impl VaultRequested {
    /// Checks the parts of one request that its fields alone decide.
    pub fn validate(&self) -> Result<(), EventDataError> {
        vault::check_kind_usable(self.kind)?;
        vault::check_name(&self.name)?;
        vault::check_label(&self.label)?;
        vault::check_purpose(&self.purpose)?;
        if self.step == 0 {
            return Err(EventDataError::Data(
                "a Vault request starts at step 1 or later".to_owned(),
            ));
        }
        if self.call.trim().is_empty() {
            return Err(EventDataError::Data(
                "a Vault request names its call".to_owned(),
            ));
        }
        if self.ephemeral_only && self.replace.is_some() {
            return Err(EventDataError::Data(
                "a one-off Vault request cannot replace a saved entry".to_owned(),
            ));
        }
        match (&self.template, &self.schema) {
            (Some(VaultTemplate::Custom), Some(schema)) => schema.check()?,
            (Some(VaultTemplate::Custom), None) => {
                return Err(EventDataError::Data(
                    "a custom Vault request names its schema".to_owned(),
                ));
            }
            // A schema-aware projection fills a built-in template's resolved
            // shape beside the template. The two must name the same fields; a
            // different shape would render a form the record never described.
            (Some(template), Some(schema)) => {
                schema.check()?;
                if template.schema().as_ref() != Some(schema.as_ref()) {
                    return Err(EventDataError::Data(
                        "a built-in Vault template names its own schema".to_owned(),
                    ));
                }
            }
            (None, Some(_)) => {
                return Err(EventDataError::Data(
                    "a custom Vault request names its template".to_owned(),
                ));
            }
            (Some(_), None) | (None, None) => {}
        }
        if let Some(defaults) = &self.defaults {
            let schema = self
                .schema
                .as_deref()
                .cloned()
                .or_else(|| self.template.and_then(VaultTemplate::schema))
                .ok_or_else(|| {
                    EventDataError::Data(
                        "a Vault request without a schema names no defaults".to_owned(),
                    )
                })?;
            schema.check_partial_public(defaults)?;
        }

        Ok(())
    }

    /// Returns the schema the request's entry takes, if it is a structured one.
    #[must_use]
    pub fn entry_schema(&self) -> Option<VaultSchema> {
        self.schema
            .as_deref()
            .cloned()
            .or_else(|| self.template.and_then(VaultTemplate::schema))
    }
}

/// The data of `neha.vault.saved`.
///
/// One entry the acting User saved: its metadata, the request it answers when a
/// card asked for it, and the entry it replaces. The value is not here: the Space
/// seals it into SQLite, and `sealed` identifies the value generation the row
/// must match.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct VaultSaved {
    /// The entry.
    pub entry: Id,
    /// The User whose Vault holds it.
    pub owner: Id,
    /// Its kind.
    pub kind: VaultKind,
    /// The name a tool names.
    pub name: String,
    /// The text the User read for it.
    pub label: String,
    /// When a Bot should use it.
    pub hint: String,
    /// The Bots that may use it.
    pub bots: VaultBots,
    /// The request it answers, when a card asked for it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request: Option<Id>,
    /// The entry it replaces, when it replaced one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replaced: Option<Id>,
    /// The sealed generation that holds the entry's value, when this write
    /// names one; absent on a record written before generations existed. Such an
    /// old record has no imported SQLite value and needs to be filled again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sealed: Option<Id>,
    /// The built-in shape the entry takes; absent for the single-value entry a
    /// record written before schemas existed holds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub template: Option<VaultTemplate>,
    /// The fields a custom entry declares; absent for a built-in template.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schema: Option<Box<VaultSchema>>,
    /// The non-secret values the entry holds; absent for a single value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(type = "Record<string, unknown> | null")]
    pub values: Option<PublicValues>,
    /// The run the entry is limited to; absent for a persistent entry.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ephemeral_run: Option<Id>,
}

impl VaultSaved {
    /// Checks the parts of one entry that its fields alone decide.
    ///
    /// The projection checks the rest: that the owner exists, that a request it
    /// answers waits, and that no entry repeats. The public values are checked
    /// the way a record written before required strings were non-empty decodes,
    /// so an older empty value replays; a command write checks the stricter
    /// rule before it builds this event.
    pub fn validate(&self) -> Result<(), EventDataError> {
        vault::check_kind_usable(self.kind)?;
        vault::check_name(&self.name)?;
        vault::check_label(&self.label)?;
        vault::check_hint(&self.hint)?;
        vault::check_bots(&self.bots)?;
        match (&self.template, &self.schema) {
            (Some(VaultTemplate::Custom), Some(schema)) => schema.check()?,
            (Some(VaultTemplate::Custom), None) => {
                return Err(EventDataError::Data(
                    "a custom Vault entry names its schema".to_owned(),
                ));
            }
            // A schema-aware projection fills a built-in template's resolved
            // shape beside the template. The two must name the same fields.
            (Some(template), Some(schema)) => {
                schema.check()?;
                if template.schema().as_ref() != Some(schema.as_ref()) {
                    return Err(EventDataError::Data(
                        "a built-in Vault template names its own schema".to_owned(),
                    ));
                }
            }
            (None, Some(_)) => {
                return Err(EventDataError::Data(
                    "a custom Vault entry names its template".to_owned(),
                ));
            }
            (Some(_), None) | (None, None) => {}
        }
        if let Some(values) = &self.values {
            let schema = self
                .schema
                .as_deref()
                .cloned()
                .or_else(|| self.template.and_then(VaultTemplate::schema))
                .ok_or_else(|| {
                    EventDataError::Data(
                        "a Vault entry without a schema holds no public values".to_owned(),
                    )
                })?;
            schema.check_public_save_legacy(values)?;
        }
        if self.ephemeral_run.is_some() && self.request.is_none() {
            return Err(EventDataError::Data(
                "a one-off Vault entry answers a request".to_owned(),
            ));
        }

        Ok(())
    }
}

/// The data of `neha.vault.answered`.
///
/// The exact answer one Vault tool call gave its Bot: its run, step, and call,
/// and the text the Model read. The answer covers a saved entry, a removed one,
/// an empty Vault, and a refusal alike, so a replay returns it instead of
/// running the call again.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct VaultAnswered {
    /// The run.
    pub run: Id,
    /// The step the call belongs to.
    pub step: u32,
    /// The call's identifier, the one its tool result answers under.
    pub call: String,
    /// The exact text the Model read.
    pub answer: String,
}

impl VaultAnswered {
    /// Checks the parts of one answer that its fields alone decide.
    ///
    /// A call identifier is never blank: the loop gives a blank provider
    /// identifier its own stable one before the record holds the call, and the
    /// projection answers under that same identifier.
    pub fn validate(&self) -> Result<(), EventDataError> {
        if self.call.trim().is_empty() {
            return Err(EventDataError::Data(
                "a Vault answer names its call".to_owned(),
            ));
        }

        Ok(())
    }
}

/// The data of `neha.vault.declined`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct VaultDeclined {
    /// The request the User declined.
    pub request: Id,
    /// The run that waited for it.
    pub run: Id,
    /// The User who declined.
    pub user: Id,
}

/// The data of `neha.credential.expired`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct CredentialExpired {
    /// The credential request that expired.
    pub request: Id,
    /// The run that waited for it.
    pub run: Id,
}

/// The data of `neha.vault.removed`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct VaultRemoved {
    /// The entry.
    pub entry: Id,
}

/// The data of `neha.vault.used`.
///
/// One Vault entry delivered in one Computer action. The record keeps one event
/// per entry per action, and never the value.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct VaultUsed {
    /// The entry.
    pub entry: Id,
    /// The Bot whose action used it.
    pub bot: Id,
    /// The Computer the action ran on.
    pub computer: Id,
}

/// The data of `neha.vault.updated`.
///
/// One change the acting User made to an entry they own: the label and hint the
/// User reads, and the Bots that may use it. `value_replaced` says whether the
/// same command replaced the sealed value; `sealed` names the generation that
/// holds it, so the committed record selects the entry's active SQLite row. The
/// value itself is never part of an event. The entry keeps its identifier, kind,
/// and name, so a Bot's environment variable keeps naming the same entry after
/// an edit.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct VaultUpdated {
    /// The entry.
    pub entry: Id,
    /// The User whose Vault holds it.
    pub owner: Id,
    /// The text the User reads for it.
    pub label: String,
    /// When a Bot should use it.
    pub hint: String,
    /// The Bots that may use it.
    pub bots: VaultBots,
    /// Whether the same command replaced the entry's sealed value.
    pub value_replaced: bool,
    /// The sealed generation that holds the entry's value, when this update
    /// replaced it; absent for a metadata edit, which names no bytes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sealed: Option<Id>,
    /// The non-secret values the entry holds after the edit; absent keeps them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(type = "Record<string, unknown> | null")]
    pub values: Option<PublicValues>,
}

impl VaultUpdated {
    /// Checks the parts of one update that its fields alone decide.
    ///
    /// The projection checks the rest: that the owner exists, that the entry
    /// exists, and that the entry belongs to the owner the update names.
    pub fn validate(&self) -> Result<(), EventDataError> {
        vault::check_label(&self.label)?;
        vault::check_hint(&self.hint)?;
        vault::check_bots(&self.bots)?;
        match (self.value_replaced, self.sealed) {
            // A replacement names the generation it makes active; a metadata
            // edit names no bytes, so it names no generation either.
            (true, Some(_)) | (false, None) => {}
            (true, None) => {
                return Err(EventDataError::Data(
                    "a Vault value replacement names its sealed generation".to_owned(),
                ));
            }
            (false, Some(_)) => {
                return Err(EventDataError::Data(
                    "a Vault metadata edit names no sealed generation".to_owned(),
                ));
            }
        }

        Ok(())
    }
}

/// The data of `neha.vault.request_granted`.
///
/// One answer that reuses an entry the User already holds: the Bot receives the
/// entry's value through its next action instead of the User filling the card
/// again. A persistent grant adds the Bot to the entry's `bots`; a one-off grant
/// leaves the entry's sharing alone and admits the Bot only while the run works.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct VaultRequestGranted {
    /// The request the grant answers.
    pub request: Id,
    /// The run that waited for it.
    pub run: Id,
    /// The entry the User grants.
    pub entry: Id,
    /// The Bot the entry is granted to.
    pub bot: Id,
    /// Whether the grant outlives the run.
    pub persistent: bool,
}

impl VaultRequestGranted {
    /// Checks the parts of one grant that its fields alone decide.
    pub fn validate(&self) -> Result<(), EventDataError> {
        Ok(())
    }
}
