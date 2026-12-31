//! The Vault commands: a User's entries, a Bot's credential requests, and the
//! listings both read.
//!
//! A Vault value never enters the record: the handlers seal it beside the
//! record and write an event that names only the sealed generation. Shared
//! availability, listing, and delivery rules live in [`crate::vault`].

use std::collections::BTreeMap;

use neha::id::Id;
use neha::record::{Author, EventDraft, EventKind, VaultRequestGranted};
use neha::surface::{VaultGrant, VaultSecret, VaultSet, VaultUpdate};
use neha::vault::{
    MAX_ENTRIES as MAX_VAULT_ENTRIES, SecretString, VaultBots, VaultError, VaultSchema,
    VaultTemplate, check_bots, check_card_public_patch, check_hint, check_kind_usable, check_label,
    check_name, check_value, decode_secret_values_clearing, encode_secret_values, entry_variables,
    normalize_card_entry,
};
use serde_json::{Value, json};

use crate::error::ApiError;
use crate::identity::Account;
use neha_record::state::{CredentialRefusal, RunStatus, VaultView};
use neha_record_sql::store::VaultValueWrite;
use neha_space_api::responses::{
    VaultDeclineResult, VaultEntryResult, VaultExpiredStatus, VaultSubmitResult,
};

#[cfg(test)]
pub(super) use crate::vault::vault_entry_readable;
pub(super) use crate::vault::{vault_list_json, vault_listing};

use super::{
    Outcome, VaultEnv, append, append_with_vault, json_error, recorded_outcome, replay_owned,
    store_error,
};

/// Returns the refusal a Vault rule gives, in words a caller reads.
///
/// The validation text is the Model's own tool error, so it never names a
/// value: `check_value` refuses the shape, not the bytes.
fn vault_refusal(error: VaultError) -> ApiError {
    ApiError::invalid_argument(error.to_string())
}

/// The shape one Vault entry takes after its template and schema agree.
#[derive(Clone)]
struct EntryShape {
    /// The template the event records; absent for the legacy single value.
    template: Option<VaultTemplate>,
    /// The custom schema the event records; absent for a built-in template.
    schema: Option<VaultSchema>,
    /// The schema that validates and encodes the entry's values.
    resolved: Option<VaultSchema>,
}

impl EntryShape {
    /// Returns the legacy single value every record written before schemas
    /// holds.
    fn legacy() -> Self {
        Self {
            template: None,
            schema: None,
            resolved: None,
        }
    }

    /// Normalizes one template and schema pair.
    ///
    /// A custom template carries its schema; a built-in template is its own
    /// schema and names none. A schema without a template is the custom one.
    fn new(
        template: Option<VaultTemplate>,
        schema: Option<Box<VaultSchema>>,
    ) -> Result<Self, ApiError> {
        let schema = schema.map(|schema| *schema);
        let (template, schema, resolved) = match (template, schema) {
            (Some(VaultTemplate::Custom), Some(schema)) => (
                Some(VaultTemplate::Custom),
                Some(schema.clone()),
                Some(schema),
            ),
            (Some(VaultTemplate::Custom), None) => {
                return Err(ApiError::invalid_argument(
                    "a custom Vault entry names the fields it declares",
                ));
            }
            (Some(_), Some(_)) => {
                return Err(ApiError::invalid_argument(
                    "a built-in Vault template names its fields itself",
                ));
            }
            (Some(template), None) => (Some(template), None, template.schema()),
            (None, Some(schema)) => (
                Some(VaultTemplate::Custom),
                Some(schema.clone()),
                Some(schema),
            ),
            (None, None) => return Ok(Self::legacy()),
        };

        Ok(Self {
            template,
            schema,
            resolved,
        })
    }

    /// Returns the shape a recorded entry or request names.
    fn of_record(template: Option<VaultTemplate>, schema: Option<Box<VaultSchema>>) -> Self {
        let resolved = schema
            .as_deref()
            .cloned()
            .or_else(|| template.and_then(VaultTemplate::schema));
        Self {
            template,
            schema: schema.map(|schema| *schema),
            resolved,
        }
    }

    /// Returns the schema that validates one entry of this shape.
    fn schema(&self) -> Option<&VaultSchema> {
        self.resolved.as_ref()
    }

    /// Returns whether the shape is the legacy single value.
    fn is_legacy(&self) -> bool {
        self.template.is_none() && self.schema.is_none()
    }

    /// Returns whether two shapes hold the same fields.
    ///
    /// The legacy single value and the built-in `secret` schema are the same
    /// shape under two spellings; anything else must match exactly.
    fn matches(&self, other: &Self) -> bool {
        match (self.schema(), other.schema()) {
            (None, None) => true,
            (None, Some(schema)) | (Some(schema), None) => schema.is_single_value(),
            (Some(left), Some(right)) => left == right,
        }
    }
}

/// Checks the metadata every Vault write carries.
fn check_entry_metadata(
    kind: neha::vault::VaultKind,
    name: &str,
    label: &str,
    hint: &str,
    bots: &VaultBots,
) -> Result<(), ApiError> {
    check_kind_usable(kind).map_err(vault_refusal)?;
    check_name(name).map_err(vault_refusal)?;
    check_label(label).map_err(vault_refusal)?;
    check_hint(hint).map_err(vault_refusal)?;
    check_bots(bots).map_err(vault_refusal)?;
    Ok(())
}

/// Checks a Bot list names Bots the Space has.
///
/// An identifier that names nothing would leave the entry usable by nobody and
/// hide the typo until the entry is used.
fn check_bots_exist(state: &neha_record::state::State, bots: &VaultBots) -> Result<(), ApiError> {
    if let VaultBots::Chosen(chosen) = bots
        && let Some(missing) = chosen.iter().find(|bot| !state.bots.contains_key(bot))
    {
        return Err(ApiError::invalid_argument(format!(
            "no such Bot: {missing}"
        )));
    }
    Ok(())
}

/// Returns whether a Bot list names no Bot at all.
///
/// An empty `chosen` list is the `--no-bots` share: a save or an edit may leave
/// every Bot paused. A reader from before the Vault workspace rejects that
/// share, so an event carrying it is written at version 2 even when it has no
/// other version 2 field.
fn shares_with_no_bot(bots: &VaultBots) -> bool {
    matches!(bots, VaultBots::Chosen(chosen) if chosen.is_empty())
}

/// Validates and normalizes one structured write against its schema.
fn prepare_structured(
    name: &str,
    shape: &EntryShape,
    values: &mut BTreeMap<String, Value>,
    secrets: &mut BTreeMap<String, SecretString>,
) -> Result<(), ApiError> {
    let Some(schema) = shape.schema() else {
        return Err(ApiError::invalid_argument(
            "a custom Vault entry names the fields it declares",
        ));
    };
    schema.check().map_err(vault_refusal)?;
    if shape
        .template
        .is_none_or(VaultTemplate::allows_shell_delivery)
    {
        entry_variables(name, Some(schema)).map_err(vault_refusal)?;
    }
    if shape.template == Some(VaultTemplate::Card) {
        normalize_card_entry(values, secrets).map_err(vault_refusal)?;
    }
    schema
        .check_values_clearing(values, secrets)
        .map_err(vault_refusal)?;
    Ok(())
}

/// Collects the secret fields of one command, dropping the empty ones.
fn secret_values(
    secrets: Option<BTreeMap<String, neha::surface::VaultSecret>>,
) -> BTreeMap<String, SecretString> {
    secrets
        .unwrap_or_default()
        .into_iter()
        .filter(|(_, value)| !value.as_str().is_empty())
        .map(|(field, value)| (field, SecretString::from(value.into_inner())))
        .collect()
}

/// Fills a value map's absent keys from a request's defaults.
fn with_defaults(
    mut values: BTreeMap<String, Value>,
    defaults: Option<&BTreeMap<String, Value>>,
) -> BTreeMap<String, Value> {
    if let Some(defaults) = defaults {
        for (key, value) in defaults {
            values.entry(key.clone()).or_insert_with(|| value.clone());
        }
    }
    values
}

/// Applies one submitted public-value patch on top of base values and request
/// defaults.
///
/// Defaults fill absent keys before the patch applies, so a `null` patch
/// clears a field instead of a default putting it back.
fn apply_submitted_public_values(
    base: BTreeMap<String, Value>,
    defaults: Option<&BTreeMap<String, Value>>,
    patch: BTreeMap<String, Value>,
) -> BTreeMap<String, Value> {
    let mut public = with_defaults(base, defaults);
    for (key, value) in patch {
        if value.is_null() {
            public.remove(&key);
        } else {
            public.insert(key, value);
        }
    }
    public
}

/// Returns the shape one request names.
fn request_shape(request: &neha_record::state::VaultRequestView) -> EntryShape {
    EntryShape::of_record(request.template, request.schema.clone())
}

/// Returns the secret patch a replacement of one structured entry names.
///
/// A single-value shape (the built-in `secret` template) takes the legacy
/// `value` the card sends for it: it is the one `value` secret field the shape
/// declares. Every other shape names its secret fields.
fn replacement_secret_patch(
    schema: &VaultSchema,
    value: Option<neha::surface::VaultSecret>,
    secrets: Option<BTreeMap<String, neha::surface::VaultSecret>>,
) -> Result<BTreeMap<String, SecretString>, ApiError> {
    let secrets = if schema.is_single_value() {
        match (value, secrets) {
            (Some(value), None) => BTreeMap::from([("value".to_owned(), value)]),
            (Some(_), Some(_)) => {
                return Err(ApiError::invalid_argument(
                    "a Vault replacement names its new value once",
                ));
            }
            (None, secrets) => secrets.unwrap_or_default(),
        }
    } else {
        if value.is_some() {
            return Err(ApiError::invalid_argument(
                "a schema-shaped Vault entry names its secret fields, not one value",
            ));
        }
        secrets.unwrap_or_default()
    };

    Ok(secrets
        .into_iter()
        .map(|(field, value)| (field, SecretString::from(value.into_inner())))
        .collect())
}

/// Checks a replacement patch names the entry's secret fields.
///
/// The patch is merged over the stored payload, so an empty string is a valid
/// clear of an optional secret; the merge and its schema check refuse a
/// required one. A patch that names no field, an unknown field, or a public one
/// changes nothing the entry seals.
fn check_secret_patch(
    schema: &VaultSchema,
    patch: &BTreeMap<String, SecretString>,
) -> Result<(), ApiError> {
    // A schema of public fields only has no secret value to rotate; its fields
    // change through an update instead of a replacement.
    if schema.secret_fields().next().is_none() {
        return Err(ApiError::invalid_argument(
            "the Vault entry declares no secret field; change its public fields with an update",
        ));
    }
    if patch.is_empty() {
        return Err(ApiError::invalid_argument(
            "a Vault replacement changes at least one secret field",
        ));
    }
    for field in patch.keys() {
        if !schema.field(field).is_some_and(|spec| spec.secret) {
            return Err(ApiError::invalid_argument(format!(
                "the Vault schema holds no secret field {field:?}"
            )));
        }
    }
    Ok(())
}

/// Saves one Vault entry for the caller.
///
/// The sealed value and the event that names it commit in one transaction.
pub(super) async fn vault_set(
    context: &VaultEnv<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    arguments: VaultSet,
) -> Result<Outcome, ApiError> {
    // The name, the limit, and the append are one decision: two saves must not
    // both see the same name free or both cross the limit.
    let _answers = context.core.locks.approvals().await;
    if let Some(outcome) =
        replay_owned(context.core.store, command_id, &fingerprint, account).await?
    {
        return Ok(outcome);
    }
    let VaultSet {
        kind,
        name,
        label,
        hint,
        value,
        template,
        schema,
        values,
        secrets,
        bots,
    } = arguments;
    let bots = bots.unwrap_or(VaultBots::All);
    // The shape is the one the value arrives in: the legacy single string, or
    // the schema the command names.
    let shape = EntryShape::new(template, schema)?;
    check_entry_metadata(kind, &name, &label, &hint, &bots)?;
    let (plaintext, public_values) = if shape.is_legacy() {
        let Some(value) = value else {
            return Err(ApiError::invalid_argument("a Vault entry names its value"));
        };
        if secrets.is_some() || values.is_some() {
            return Err(ApiError::invalid_argument(
                "a single-value Vault entry names no fields",
            ));
        }
        let value = SecretString::from(value.into_inner());
        check_value(&value).map_err(vault_refusal)?;
        entry_variables(&name, None).map_err(vault_refusal)?;
        (value, BTreeMap::new())
    } else {
        if value.is_some() {
            return Err(ApiError::invalid_argument(
                "a schema-shaped Vault entry names its secret fields, not one value",
            ));
        }
        let mut values = values.unwrap_or_default();
        if shape.template == Some(VaultTemplate::Card) {
            neha::vault::check_card_public_patch(&values).map_err(vault_refusal)?;
        }
        let mut secrets = secret_values(secrets);
        prepare_structured(&name, &shape, &mut values, &mut secrets)?;
        (
            encode_secret_values(shape.schema(), &secrets).map_err(vault_refusal)?,
            values,
        )
    };
    {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        check_bots_exist(&state, &bots)?;
        if state.vault_count(account.id) >= MAX_VAULT_ENTRIES {
            return Err(ApiError::conflict(
                "the Vault holds its most entries, so remove one first",
            ));
        }
        if state.vault_entry_named(account.id, &name).is_some() {
            return Err(ApiError::invalid_argument(
                "the Vault already holds an entry under that name",
            ));
        }
    };
    let entry = Id::new();
    let sealed = Id::new();
    let ciphertext = context
        .secrets
        .provider_keys
        .seal_vault_value(entry, account.id, sealed, &plaintext)
        .map_err(|_| ApiError::internal("cannot store the Vault entry"))?;
    let no_bots = shares_with_no_bot(&bots);
    let mut data = json!({
        "entry": entry,
        "owner": account.id,
        "kind": kind,
        "name": name,
        "label": label,
        "hint": hint,
        "bots": bots,
        "request": null,
        "replaced": null,
        "sealed": sealed,
    });
    let structured = !shape.is_legacy();
    if structured {
        let object = data.as_object_mut().expect("a Vault save is an object");
        object.insert("template".to_owned(), json!(shape.template));
        object.insert("schema".to_owned(), json!(shape.schema));
        object.insert("values".to_owned(), json!(public_values));
    }
    let mut draft =
        EventDraft::new(EventKind::VaultSaved, Author::User(account.id), data).acting(account.id);
    if structured || no_bots || hint.is_empty() {
        draft = draft.at_version(2);
    }
    let result = serde_json::to_value(VaultEntryResult {
        entry,
        user: account.id,
    })
    .map_err(json_error)?;
    let appended = append_with_vault(
        context.core.store,
        account.id,
        command_id,
        fingerprint,
        vec![draft],
        Some(result.clone()),
        vec![VaultValueWrite::Upsert {
            entry,
            owner: account.id,
            sealed,
            ciphertext,
        }],
    )
    .await?;
    if appended.existing {
        return recorded_outcome(context.core.store, command_id).await;
    }

    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result,
        queued: Vec::new(),
        events: appended.events,
    })
}

/// Removes one of the caller's Vault entries.
///
/// The entry answers as absent to anyone else, and its stored value is deleted
/// in the same transaction as the removal event.
pub(super) async fn vault_remove(
    context: &VaultEnv<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    entry: Id,
) -> Result<Outcome, ApiError> {
    let _answers = context.core.locks.approvals().await;
    if let Some(outcome) =
        replay_owned(context.core.store, command_id, &fingerprint, account).await?
    {
        return Ok(outcome);
    }
    let entry = {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        state
            .vault_entry(entry)
            .filter(|view| view.owner == account.id)
            .map(|view| view.entry)
            .ok_or_else(|| ApiError::not_found("no such Vault entry"))?
    };
    let draft = EventDraft::new(
        EventKind::VaultRemoved,
        Author::User(account.id),
        json!({"entry": entry}),
    )
    .acting(account.id);
    let result = serde_json::to_value(VaultEntryResult {
        entry,
        user: account.id,
    })
    .map_err(json_error)?;
    let appended = append_with_vault(
        context.core.store,
        account.id,
        command_id,
        fingerprint,
        vec![draft],
        Some(result.clone()),
        vec![VaultValueWrite::Delete { entry }],
    )
    .await?;
    if appended.existing {
        return recorded_outcome(context.core.store, command_id).await;
    }

    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result,
        queued: Vec::new(),
        events: appended.events,
    })
}

/// Changes what a User reads for one of their Vault entries and which Bots may
/// use it.
///
/// The name and kind identify the entry to tools and its value is sealed in
/// the Space's store, so an edit changes only the metadata the record keeps and
/// the non-secret values a Bot may read: no secret is read or written.
pub(super) async fn vault_update(
    context: &VaultEnv<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    arguments: VaultUpdate,
) -> Result<Outcome, ApiError> {
    // The read, the merge, and the append are one decision: an edit must not
    // race another edit or a removal into a record the projection refuses.
    let _answers = context.core.locks.approvals().await;
    if let Some(outcome) =
        replay_owned(context.core.store, command_id, &fingerprint, account).await?
    {
        return Ok(outcome);
    }
    let VaultUpdate {
        entry,
        label,
        hint,
        bots,
        values,
        expected_bots,
    } = arguments;
    let view = {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        state
            .vault_entry(entry)
            .filter(|view| view.owner == account.id)
            .cloned()
            .ok_or_else(|| ApiError::not_found("no such Vault entry"))?
    };
    // The lock above covers the read, the merge, and the append, so comparing
    // the caller's snapshot here refuses a write based on a list that has
    // already changed instead of overwriting it.
    if expected_bots.is_some_and(|expected| expected != view.bots) {
        return Err(ApiError::conflict(
            "the entry's Bots changed; read it again",
        ));
    }
    if label.is_none() && hint.is_none() && bots.is_none() && values.is_none() {
        return Err(ApiError::invalid_argument(
            "update a label, a hint, the values, or the Bots",
        ));
    }
    let label = label.unwrap_or(view.label.clone());
    let hint = hint.unwrap_or(view.hint.clone());
    let bots = bots.unwrap_or(view.bots.clone());
    check_label(&label).map_err(vault_refusal)?;
    check_hint(&hint).map_err(vault_refusal)?;
    check_bots(&bots).map_err(vault_refusal)?;
    // A list of Bots that may use the entry must name Bots the Space has.
    {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        check_bots_exist(&state, &bots)?;
    }
    // A structured entry publishes non-secret values; a legacy one has none.
    let shape = EntryShape::of_record(view.template, view.schema.clone());
    let no_bots = shares_with_no_bot(&bots);
    let data = json!({
        "entry": view.entry,
        "owner": account.id,
        "label": label,
        "hint": hint,
        "bots": bots,
        "value_replaced": false,
    });
    let mut draft = EventDraft::new(EventKind::VaultUpdated, Author::User(account.id), data);
    if no_bots || hint.is_empty() {
        draft = draft.at_version(2);
    }
    if let Some(patch) = values {
        let Some(schema) = shape.schema() else {
            return Err(ApiError::invalid_argument(
                "a single-value Vault entry has no fields to change",
            ));
        };
        if shape.template == Some(VaultTemplate::Card) {
            check_card_public_patch(&patch).map_err(vault_refusal)?;
        }
        schema.check_public_patch(&patch).map_err(vault_refusal)?;
        let current = view.values.clone().unwrap_or_default();
        let full = schema.apply_public_patch(&current, &patch);
        schema.check_public_save(&full).map_err(vault_refusal)?;
        let data = serde_json::to_value(neha::record::VaultUpdated {
            entry: view.entry,
            owner: account.id,
            label: label.clone(),
            hint: hint.clone(),
            bots: bots.clone(),
            value_replaced: false,
            sealed: None,
            values: Some(full),
        })
        .map_err(super::json_error)?;
        draft =
            EventDraft::new(EventKind::VaultUpdated, Author::User(account.id), data).at_version(2);
    }
    let result = serde_json::to_value(VaultEntryResult {
        entry: view.entry,
        user: account.id,
    })
    .map_err(json_error)?;
    let appended = append(
        context.core.store,
        account.id,
        command_id,
        fingerprint,
        vec![draft],
        Some(result.clone()),
        None,
    )
    .await?;
    if appended.existing {
        return recorded_outcome(context.core.store, command_id).await;
    }

    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result,
        queued: Vec::new(),
        events: appended.events,
    })
}

/// Opens one entry's current sealed value.
///
/// `None` means the value the record names cannot be opened: the row is
/// missing or belongs to another generation. The caller never guesses at the
/// bytes and never records them.
async fn open_entry_value(
    context: &VaultEnv<'_>,
    view: &VaultView,
) -> Result<Option<SecretString>, ApiError> {
    let store = context.core.store.record();
    let rows = store
        .vault_values_for(&[view.entry])
        .await
        .map_err(store_error)?;
    let opened: Result<SecretString, crate::vault::VaultOpenError> =
        crate::vault::open_stored_vault_value(
            context.secrets.provider_keys,
            view.entry,
            view.owner,
            view.sealed,
            &rows,
        );
    Ok(opened.ok())
}

/// Replaces one Vault entry's value with a new sealed generation.
///
/// A structured entry names only the secret fields the User changed: the Space
/// opens the stored payload, merges the patch, validates the result against the
/// entry's schema, and seals it again. A legacy entry replaces its one value.
pub(super) async fn vault_replace(
    context: &VaultEnv<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    entry: Id,
    value: Option<VaultSecret>,
    secrets: Option<BTreeMap<String, VaultSecret>>,
) -> Result<Outcome, ApiError> {
    // The read, the write, and the append are one decision: a replacement must
    // not race a removal or another change into a record it cannot replay.
    let _answers = context.core.locks.approvals().await;
    if let Some(outcome) =
        replay_owned(context.core.store, command_id, &fingerprint, account).await?
    {
        return Ok(outcome);
    }
    let view = {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        state
            .vault_entry(entry)
            .filter(|view| view.owner == account.id)
            .cloned()
            .ok_or_else(|| ApiError::not_found("no such Vault entry"))?
    };
    let shape = EntryShape::of_record(view.template, view.schema.clone());
    let (plaintext, values_changed) = if shape.is_legacy() {
        if secrets.is_some() {
            return Err(ApiError::invalid_argument(
                "a single-value Vault entry names its new value",
            ));
        }
        let Some(value) = value else {
            return Err(ApiError::invalid_argument(
                "a Vault replacement names its new value",
            ));
        };
        let value = SecretString::from(value.into_inner());
        check_value(&value).map_err(vault_refusal)?;
        (value, None)
    } else {
        let Some(schema) = shape.schema() else {
            return Err(ApiError::internal("a Vault entry lost its schema"));
        };
        let patch = replacement_secret_patch(schema, value, secrets)?;
        // A patch that names no secret field would rotate the sealed
        // generation without changing what it holds, so it is refused rather
        // than recorded as an update.
        check_secret_patch(schema, &patch)?;
        // The stored payload holds the fields the User did not touch; a value
        // that cannot be opened leaves only the submitted fields, so a repair
        // must name every required secret.
        let current = match open_entry_value(context, &view).await? {
            Some(plaintext) => {
                decode_secret_values_clearing(Some(schema), &plaintext).unwrap_or_default()
            }
            None => BTreeMap::new(),
        };
        let mut merged: BTreeMap<String, SecretString> = current
            .into_iter()
            .filter(|(_, value)| !value.as_ref().is_empty())
            .collect();
        // An empty field clears an optional secret, so the patch keeps its
        // empty values instead of dropping them like a save does.
        for (field, value) in patch {
            if value.as_ref().is_empty() {
                merged.remove(&field);
            } else {
                merged.insert(field, value);
            }
        }
        let mut public = view.values.clone().unwrap_or_default();
        prepare_structured(&view.name, &shape, &mut public, &mut merged)?;
        let plaintext = encode_secret_values(Some(schema), &merged).map_err(vault_refusal)?;
        (plaintext, Some(public))
    };
    let sealed = Id::new();
    let ciphertext = context
        .secrets
        .provider_keys
        .seal_vault_value(view.entry, account.id, sealed, &plaintext)
        .map_err(|_| ApiError::internal("cannot store the Vault entry"))?;
    let no_bots = shares_with_no_bot(&view.bots);
    let mut data = json!({
        "entry": view.entry,
        "owner": account.id,
        "label": view.label,
        "hint": view.hint,
        "bots": view.bots,
        "value_replaced": true,
        "sealed": sealed,
    });
    let structured = !shape.is_legacy();
    if let Some(values) = values_changed {
        data["values"] = json!(values);
    }
    let mut draft = EventDraft::new(EventKind::VaultUpdated, Author::User(account.id), data);
    if structured || no_bots || view.hint.is_empty() {
        draft = draft.at_version(2);
    }
    let result = serde_json::to_value(VaultEntryResult {
        entry: view.entry,
        user: account.id,
    })
    .map_err(json_error)?;
    let appended = append_with_vault(
        context.core.store,
        account.id,
        command_id,
        fingerprint,
        vec![draft],
        Some(result.clone()),
        vec![VaultValueWrite::Upsert {
            entry: view.entry,
            owner: account.id,
            sealed,
            ciphertext,
        }],
    )
    .await?;
    if appended.existing {
        return recorded_outcome(context.core.store, command_id).await;
    }

    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result,
        queued: Vec::new(),
        events: appended.events,
    })
}

/// Answers a credential request with a new value, a replacement, or an entry
/// the User already holds.
///
/// The save is the request's entry: its name, kind, label, and purpose come
/// from the card, and the entry names the request so the projection can resume
/// the run. Only the User the Bot acts for answers, and only once.
#[allow(clippy::too_many_arguments)]
pub(super) async fn vault_submit(
    context: &VaultEnv<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    request_id: Id,
    value: Option<VaultSecret>,
    secrets: Option<BTreeMap<String, VaultSecret>>,
    values: Option<BTreeMap<String, Value>>,
    grant: Option<VaultGrant>,
    ephemeral: bool,
) -> Result<Outcome, ApiError> {
    // The answer, the entry, and the append are one decision: a second answer
    // must conflict instead of saving a second entry.
    let _answers = context.core.locks.approvals().await;
    if let Some(outcome) =
        replay_owned(context.core.store, command_id, &fingerprint, account).await?
    {
        return Ok(outcome);
    }
    let loaded = context
        .core
        .store
        .reader()
        .vault_request(request_id)
        .await
        .map_err(store_error)?
        .ok_or_else(|| ApiError::not_found("no such credential request"))?;
    let request = {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        match state.credential_refusal(&loaded, account.id) {
            None => {}
            Some(CredentialRefusal::Acting) => {
                return Err(ApiError::forbidden(
                    "only the User the Bot acts for answers a credential request",
                ));
            }
            Some(CredentialRefusal::Unreachable) => {
                return Err(ApiError::not_found("no such credential request"));
            }
        }
        if !loaded.pending() {
            return Err(ApiError::conflict(
                "the credential request is already answered",
            ));
        }
        if state
            .runs
            .get(&loaded.run)
            .is_none_or(|run| run.status != RunStatus::Waiting)
        {
            return Err(ApiError::conflict(
                "the run that asked for the credential is no longer waiting",
            ));
        }
        loaded
    };
    // The status read above and this answer are one step under the Bot's
    // gate: a stop that ended the run first is seen here, and the answer
    // never resumes a stopped run.
    let _gate = context.core.runs.gate(request.bot).await;
    let current = context
        .core
        .store
        .reader()
        .vault_request(request.request)
        .await
        .map_err(store_error)?
        .ok_or_else(|| ApiError::not_found("no such credential request"))?;
    let due = {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        if !current.pending() {
            return Err(ApiError::conflict(
                "the credential request is already answered",
            ));
        }
        let waits = state.runs.get(&request.run).is_some_and(|run| {
            run.status == RunStatus::Waiting && run.vault_request == Some(request.request)
        });
        if !waits {
            return Err(ApiError::conflict(
                "the run that asked for the credential is no longer waiting",
            ));
        }
        neha_bot::expiry::due_request_with(
            &state,
            &context.core.expiry,
            neha_record::state::waits::ExpirableWait::Credential(request.request),
            None,
            Some(&current),
        )
    };
    if let Some(due) = due {
        let result = serde_json::to_value(VaultSubmitResult::Expired {
            request: request.request,
            run: request.run,
            user: account.id,
            status: VaultExpiredStatus::Expired,
        })
        .map_err(json_error)?;
        let appended = append(
            context.core.store,
            account.id,
            command_id,
            fingerprint,
            vec![neha_bot::expiry::expiry_draft(due)],
            Some(result.clone()),
            None,
        )
        .await?;
        if appended.existing {
            return recorded_outcome(context.core.store, command_id).await;
        }
        return Ok(Outcome {
            committed: appended.events.last().map(|event| event.seq),
            result,
            queued: vec![request.bot],
            events: appended.events,
        });
    }
    // A one-off-only request (such as a verification code) never reuses a saved
    // entry and never persists to the Vault, even if an older client omitted
    // `ephemeral: true`.
    if request.ephemeral_only && grant.is_some() {
        return Err(ApiError::invalid_argument(
            "a one-off request cannot reuse a saved entry",
        ));
    }
    let ephemeral = ephemeral || request.ephemeral_only;
    let mut drafts = Vec::new();
    let mut writes = Vec::new();
    let result;
    // One shape decides the command: a grant reuses what the User holds, a
    // replacement upgrades the entry the request names, and a save creates the
    // request's entry.
    if let Some(grant) = grant {
        if value.is_some() || secrets.is_some() || values.is_some() || ephemeral {
            return Err(ApiError::invalid_argument(
                "a Vault grant names no new value and no one-off save",
            ));
        }
        let entry = {
            let state = context
                .core
                .state
                .read()
                .map_err(|_| ApiError::internal("state lock"))?;
            state
                .vault_entry(grant.entry)
                .filter(|entry| entry.owner == request.acting)
                .cloned()
                .ok_or_else(|| ApiError::not_found("no such Vault entry"))?
        };
        if entry
            .ephemeral_run
            .is_some_and(|ephemeral| ephemeral != request.run)
        {
            return Err(ApiError::invalid_argument(
                "a one-off Vault entry belongs to its own Run",
            ));
        }
        // A persistent grant writes the entry's sharing; the projection adds
        // the Bot, so the record's event alone states the widening.
        if grant.persistent {
            let bots = match &entry.bots {
                VaultBots::All => VaultBots::All,
                VaultBots::Chosen(chosen) => {
                    let mut chosen = chosen.clone();
                    if !chosen.contains(&request.bot) {
                        chosen.push(request.bot);
                    }
                    VaultBots::Chosen(chosen)
                }
            };
            check_bots(&bots).map_err(vault_refusal)?;
        }
        let data = VaultRequestGranted {
            request: request.request,
            run: request.run,
            entry: entry.entry,
            bot: request.bot,
            persistent: grant.persistent,
        };
        drafts.push(
            EventDraft::new(
                EventKind::VaultRequestGranted,
                Author::User(account.id),
                serde_json::to_value(data).map_err(super::json_error)?,
            )
            .acting(account.id),
        );
        result = serde_json::to_value(VaultSubmitResult::Saved {
            request: request.request,
            entry: entry.entry,
            run: request.run,
            user: account.id,
            granted: true,
            ephemeral: false,
            persistent: Some(grant.persistent),
            status: None,
        })
        .map_err(json_error)?;
    } else if let Some(replaced) = request.replace {
        // The entry the card names is read again under the answer lock: an
        // entry removed while the card waited is a conflict, not a save.
        let existing = {
            let state = context
                .core
                .state
                .read()
                .map_err(|_| ApiError::internal("state lock"))?;
            let held = state.vault_entry(replaced);
            if !held
                .is_some_and(|entry| entry.owner == request.acting && entry.name == request.name)
            {
                return Err(ApiError::conflict(
                    "the Vault entry this request replaces changed, so ask for the credential again",
                ));
            }
            held.expect("a checked Vault entry is present").clone()
        };
        if ephemeral {
            return Err(ApiError::invalid_argument(
                "a replaced Vault entry outlives the run",
            ));
        }
        let shape = EntryShape::of_record(existing.template, existing.schema.clone());
        // An entry keeps its shape when it is upgraded in place, so the card
        // must have asked for the same fields. A different template would
        // leave the entry's schema and its sealed fields disagreeing.
        if !shape.matches(&request_shape(&request)) {
            return Err(ApiError::conflict(
                "the Vault entry under this name has a different shape, so remove it or save under another name",
            ));
        }
        let bots = match &existing.bots {
            VaultBots::All => VaultBots::All,
            VaultBots::Chosen(chosen) => {
                let mut chosen = chosen.clone();
                if !chosen.contains(&request.bot) {
                    chosen.push(request.bot);
                }
                VaultBots::Chosen(chosen)
            }
        };
        // The Bot joins the entry's sharing, so a save that would exceed the
        // chosen boundary is refused here with a readable error rather than at
        // the append.
        check_bots(&bots).map_err(vault_refusal)?;
        let (public, plaintext) =
            submitted_replacement(&request, &shape, &existing, value, secrets, values)?;
        let sealed = Id::new();
        let ciphertext = context
            .secrets
            .provider_keys
            .seal_vault_value(existing.entry, request.acting, sealed, &plaintext)
            .map_err(|_| ApiError::internal("cannot store the Vault entry"))?;
        let mut data = json!({
            "entry": existing.entry,
            "owner": request.acting,
            "label": existing.label,
            "hint": existing.hint,
            "bots": bots,
            "value_replaced": true,
            "sealed": sealed,
        });
        let structured = !shape.is_legacy();
        if let Some(public) = public {
            data["values"] = json!(public);
        }
        let mut draft = EventDraft::new(EventKind::VaultUpdated, Author::User(account.id), data);
        if structured || existing.hint.is_empty() {
            draft = draft.at_version(2);
        }
        drafts.push(draft);
        drafts.push(
            EventDraft::new(
                EventKind::VaultRequestGranted,
                Author::User(account.id),
                serde_json::to_value(VaultRequestGranted {
                    request: request.request,
                    run: request.run,
                    entry: existing.entry,
                    bot: request.bot,
                    persistent: true,
                })
                .map_err(super::json_error)?,
            )
            .acting(account.id),
        );
        writes.push(VaultValueWrite::Upsert {
            entry: existing.entry,
            owner: request.acting,
            sealed,
            ciphertext,
        });
        result = serde_json::to_value(VaultSubmitResult::Saved {
            request: request.request,
            entry: existing.entry,
            run: request.run,
            user: account.id,
            granted: false,
            ephemeral: false,
            persistent: None,
            status: None,
        })
        .map_err(json_error)?;
    } else {
        // A persistent save takes a name and a slot the owner's Vault must
        // have free: the card can wait while the Vault fills. A one-off entry
        // lives only for the request's Run, so it takes neither and may sit
        // beside an entry with the same name. Checking here, not when the card
        // is answered, keeps a grant or a one-off save working on a full
        // Vault.
        if !ephemeral {
            let state = context
                .core
                .state
                .read()
                .map_err(|_| ApiError::internal("state lock"))?;
            if state.vault_count(request.acting) >= MAX_VAULT_ENTRIES {
                return Err(ApiError::conflict(
                    "the Vault holds its most entries, so remove one first",
                ));
            }
            if state
                .vault_entry_named(request.acting, &request.name)
                .is_some()
            {
                return Err(ApiError::conflict(
                    "the Vault holds an entry under this name now, so ask for the credential again",
                ));
            }
        }
        let shape = request_shape(&request);
        let (public, plaintext) =
            submitted_new_value(&request, &shape, value, secrets, values).await?;
        // The request is the entry: the record already names it, so the sealed
        // value lands on the identifier the resume path reads.
        let entry = request.request;
        let sealed = Id::new();
        let ciphertext = context
            .secrets
            .provider_keys
            .seal_vault_value(entry, request.acting, sealed, &plaintext)
            .map_err(|_| ApiError::internal("cannot store the Vault entry"))?;
        let ephemeral_run = ephemeral.then_some(request.run);
        let mut data = json!({
            "entry": entry,
            "owner": request.acting,
            "kind": request.kind,
            "name": request.name,
            "label": request.label,
            "hint": request.purpose,
            "bots": VaultBots::Chosen(vec![request.bot]),
            "request": request.request,
            "replaced": null,
            "sealed": sealed,
        });
        let structured = !shape.is_legacy();
        if ephemeral_run.is_some() {
            data["ephemeral_run"] = json!(ephemeral_run);
        }
        if structured {
            data["template"] = json!(shape.template);
            data["schema"] = json!(shape.schema);
            data["values"] = json!(public);
        }
        let mut draft = EventDraft::new(EventKind::VaultSaved, Author::User(account.id), data)
            .acting(account.id);
        if structured || ephemeral_run.is_some() {
            draft = draft.at_version(2);
        }
        drafts.push(draft);
        writes.push(VaultValueWrite::Upsert {
            entry,
            owner: request.acting,
            sealed,
            ciphertext,
        });
        result = serde_json::to_value(VaultSubmitResult::Saved {
            request: request.request,
            entry,
            run: request.run,
            user: account.id,
            granted: false,
            ephemeral,
            persistent: None,
            status: None,
        })
        .map_err(json_error)?;
    }
    let appended = append_with_vault(
        context.core.store,
        account.id,
        command_id,
        fingerprint,
        drafts,
        Some(result.clone()),
        writes,
    )
    .await?;
    if appended.existing {
        return recorded_outcome(context.core.store, command_id).await;
    }

    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result,
        // The saved or granted entry lets the run continue.
        queued: vec![request.bot],
        events: appended.events,
    })
}

/// Validates one new entry's submitted value against the request's schema.
async fn submitted_new_value(
    request: &neha_record::state::VaultRequestView,
    shape: &EntryShape,
    value: Option<neha::surface::VaultSecret>,
    secrets: Option<BTreeMap<String, neha::surface::VaultSecret>>,
    values: Option<BTreeMap<String, Value>>,
) -> Result<(BTreeMap<String, Value>, SecretString), ApiError> {
    // A card may send an empty value map for a shape with no public fields.
    let values = values.filter(|values| !values.is_empty());
    if shape.is_legacy() {
        if secrets.is_some() || values.is_some() {
            return Err(ApiError::invalid_argument(
                "a single-value credential names its one value",
            ));
        }
        let Some(value) = value else {
            return Err(ApiError::invalid_argument(
                "a single-value credential request names its value",
            ));
        };
        let value = SecretString::from(value.into_inner());
        check_value(&value).map_err(vault_refusal)?;
        return Ok((BTreeMap::new(), value));
    }
    if value.is_some() {
        return Err(ApiError::invalid_argument(
            "a schema-shaped credential names its secret fields, not one value",
        ));
    }
    let patch = values.unwrap_or_default();
    if shape.template == Some(VaultTemplate::Card) {
        neha::vault::check_card_public_patch(&patch).map_err(vault_refusal)?;
    }
    let mut values =
        apply_submitted_public_values(BTreeMap::new(), request.defaults.as_ref(), patch);
    let mut secrets = secret_values(secrets);
    prepare_structured(&request.name, shape, &mut values, &mut secrets)?;
    let plaintext = encode_secret_values(shape.schema(), &secrets).map_err(vault_refusal)?;
    Ok((values, plaintext))
}

/// Validates one replacement of the entry a request names.
///
/// The entry keeps its identifier, kind, label, hint, schema, and Bots; only
/// the sealed value and the full public values change. The submitted fields are
/// checked against the entry's own schema, so the sealed payload can never
/// disagree with the shape the record holds.
fn submitted_replacement(
    request: &neha_record::state::VaultRequestView,
    shape: &EntryShape,
    existing: &VaultView,
    value: Option<neha::surface::VaultSecret>,
    secrets: Option<BTreeMap<String, neha::surface::VaultSecret>>,
    values: Option<BTreeMap<String, Value>>,
) -> Result<(Option<BTreeMap<String, Value>>, SecretString), ApiError> {
    // A card may send an empty value map for a shape with no public fields.
    let values = values.filter(|values| !values.is_empty());
    if shape.is_legacy() {
        if values.is_some() {
            return Err(ApiError::invalid_argument(
                "a single-value Vault entry names no fields",
            ));
        }
        // A structured card names the single value as its `value` secret; the
        // legacy command names it directly.
        let value = match (value, secrets) {
            (Some(value), _) => value.into_inner(),
            (None, Some(mut secrets)) => {
                let Some(value) = secrets.remove("value") else {
                    return Err(ApiError::invalid_argument(
                        "a Vault replacement names its new value",
                    ));
                };
                if !secrets.is_empty() {
                    return Err(ApiError::invalid_argument(
                        "a single-value Vault entry holds one field",
                    ));
                }
                value.into_inner()
            }
            (None, None) => {
                return Err(ApiError::invalid_argument(
                    "a Vault replacement names its new value",
                ));
            }
        };
        let value = SecretString::from(value);
        check_value(&value).map_err(vault_refusal)?;
        return Ok((None, value));
    }
    // The card filled the request's schema; the entry keeps its own. A shape
    // that cannot hold the submitted fields is a conflict the User can see
    // by asking again.
    let Some(schema) = shape.schema() else {
        return Err(ApiError::internal("a Vault entry lost its schema"));
    };
    // The legacy single value and the built-in `secret` template are the same
    // shape under two spellings; any other pair must match exactly.
    if !shape.matches(&request_shape(request)) {
        return Err(ApiError::conflict(
            "the Vault entry this request replaces has a different shape, so it cannot take these values",
        ));
    }
    // A single-value shape takes the legacy `value` the card sends for it,
    // sealed as the one `value` field the shape declares. It publishes no
    // non-secret values.
    if schema.is_single_value() {
        if values.is_some() {
            return Err(ApiError::invalid_argument(
                "a single-value Vault entry names no fields",
            ));
        }
        let secrets = replacement_secret_patch(schema, value, secrets)?;
        // A save drops the empty secret fields a card left blank, like every
        // other save; a replacement patch keeps them to clear an optional one.
        let mut secrets: BTreeMap<String, SecretString> = secrets
            .into_iter()
            .filter(|(_, value)| !value.as_ref().is_empty())
            .collect();
        let mut empty = BTreeMap::new();
        prepare_structured(&existing.name, shape, &mut empty, &mut secrets)?;
        let plaintext = encode_secret_values(Some(schema), &secrets).map_err(vault_refusal)?;
        return Ok((None, plaintext));
    }
    if value.is_some() {
        return Err(ApiError::invalid_argument(
            "a schema-shaped Vault entry names its secret fields, not one value",
        ));
    }
    let patch = values.unwrap_or_default();
    if shape.template == Some(VaultTemplate::Card) {
        neha::vault::check_card_public_patch(&patch).map_err(vault_refusal)?;
    }
    let mut public = apply_submitted_public_values(
        existing.values.clone().unwrap_or_default(),
        request.defaults.as_ref(),
        patch,
    );
    let mut secrets = secret_values(secrets);
    prepare_structured(&existing.name, shape, &mut public, &mut secrets)?;
    let plaintext = encode_secret_values(Some(schema), &secrets).map_err(vault_refusal)?;
    Ok((Some(public), plaintext))
}

/// Declines a credential request and resumes the Run that waited on it.
///
/// The decline ends the card only: the Run continues, and the Bot's tool call
/// answers with the refusal when the loop resumes. A record written before the
/// graceful decline holds a `RunFinished(Failed)` after this event and replays
/// on top of the resumed Run.
pub(super) async fn vault_decline(
    context: &VaultEnv<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    request: Id,
) -> Result<Outcome, ApiError> {
    let _answers = context.core.locks.approvals().await;
    if let Some(outcome) =
        replay_owned(context.core.store, command_id, &fingerprint, account).await?
    {
        return Ok(outcome);
    }
    let request = context
        .core
        .store
        .reader()
        .vault_request(request)
        .await
        .map_err(store_error)?
        .ok_or_else(|| ApiError::not_found("no such credential request"))?;
    {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        match state.credential_refusal(&request, account.id) {
            None => {}
            Some(CredentialRefusal::Acting) => {
                return Err(ApiError::forbidden(
                    "only the User the Bot acts for answers a credential request",
                ));
            }
            Some(CredentialRefusal::Unreachable) => {
                return Err(ApiError::not_found("no such credential request"));
            }
        }
    }
    if !request.pending() {
        return Err(ApiError::conflict(
            "the credential request is already answered",
        ));
    }
    // The status read and the answer are one step under the Bot's gate: a stop
    // that ended the run first is seen here, and the decline never resumes a
    // stopped run.
    let _gate = context.core.runs.gate(request.bot).await;
    let current = context
        .core
        .store
        .reader()
        .vault_request(request.request)
        .await
        .map_err(store_error)?
        .ok_or_else(|| ApiError::not_found("no such credential request"))?;
    let due = {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        if !current.pending() {
            return Err(ApiError::conflict(
                "the credential request is already answered",
            ));
        }
        let waits = state.runs.get(&current.run).is_some_and(|run| {
            run.status == RunStatus::Waiting && run.vault_request == Some(current.request)
        });
        if !waits {
            return Err(ApiError::conflict(
                "the run that asked for the credential is no longer waiting",
            ));
        }

        neha_bot::expiry::due_request_with(
            &state,
            &context.core.expiry,
            neha_record::state::waits::ExpirableWait::Credential(current.request),
            None,
            Some(&current),
        )
    };
    if let Some(due) = due {
        let result = serde_json::to_value(VaultDeclineResult::Expired {
            request: request.request,
            run: request.run,
            user: account.id,
            status: VaultExpiredStatus::Expired,
        })
        .map_err(json_error)?;
        let appended = append(
            context.core.store,
            account.id,
            command_id,
            fingerprint,
            vec![neha_bot::expiry::expiry_draft(due)],
            Some(result.clone()),
            None,
        )
        .await?;
        if appended.existing {
            return recorded_outcome(context.core.store, command_id).await;
        }
        return Ok(Outcome {
            committed: appended.events.last().map(|event| event.seq),
            result,
            queued: vec![request.bot],
            events: appended.events,
        });
    }
    let draft = EventDraft::new(
        EventKind::VaultDeclined,
        Author::User(account.id),
        json!({
            "request": request.request,
            "run": request.run,
            "user": account.id,
        }),
    )
    .acting(account.id);
    let result = serde_json::to_value(VaultDeclineResult::Declined {
        request: request.request,
        run: request.run,
        user: account.id,
        status: None,
    })
    .map_err(json_error)?;
    let appended = append(
        context.core.store,
        account.id,
        command_id,
        fingerprint,
        vec![draft],
        Some(result.clone()),
        None,
    )
    .await?;
    if appended.existing {
        return recorded_outcome(context.core.store, command_id).await;
    }

    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result,
        // The resumed run answers the Bot's call and continues.
        queued: vec![request.bot],
        events: appended.events,
    })
}

/// Answers `vault_list`: the caller's Vault requests and entries in one
/// Chat, or every pending request when no Chat is named.
pub(crate) async fn vault_list_command(
    context: &VaultEnv<'_>,
    account: &Account,
    chat: Option<Id>,
) -> Result<Outcome, ApiError> {
    let requests = match chat {
        Some(chat) => context
            .core
            .store
            .reader()
            .vault_requests_in_chat(account.id, chat, None)
            .await
            .map_err(store_error)?,
        None => context
            .core
            .store
            .reader()
            .pending_vault_requests(Some(account.id), None, false)
            .await
            .map_err(store_error)?,
    };
    // The projection is read under the lock; the readable probes query
    // SQLite after it is released and re-read only changed entries.
    let listing = {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        vault_listing(&state, account.id, chat, &requests)
    };
    Ok(Outcome {
        committed: None,
        result: vault_list_json(
            listing,
            context.core.store.backend(),
            context.secrets.provider_keys,
            context.core.state,
        )
        .await,
        queued: Vec::new(),
        events: Vec::new(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replace_merge_values_are_clearing_owners() {
        use zeroize::Zeroize as _;

        fn clearing<T: zeroize::Zeroize + zeroize::ZeroizeOnDrop>() {}
        clearing::<SecretString>();
        assert!(std::mem::needs_drop::<VaultSecret>());

        let mut merged: BTreeMap<String, SecretString> =
            decode_secret_values_clearing(None, "replace-secret").expect("the value decodes");
        let encoded = encode_secret_values(None, &merged).expect("the value encodes");
        assert_eq!(encoded.as_str(), "replace-secret");
        merged.get_mut("value").expect("the value field").zeroize();
        assert!(merged["value"].as_str().is_empty());
    }
}
