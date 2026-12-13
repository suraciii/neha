//! The Vault's shared availability, listing, and delivery rules.
//!
//! A value is sealed beside the record and opened only for the owner and
//! generation the projection names. Listing and delivery take their projection
//! snapshot under the state lock, release it before probing SQLite, and retry a
//! bounded number of generations when a replacement lands during a read.

use std::collections::HashMap;

mod collect;

/// Returns the plaintext secret fields one entry's sealed payload holds.
///
/// The scrubber must register each field's value, never the JSON envelope:
/// the field bytes are what a command can print, and the envelope's keys and
/// punctuation are not secret. `None` means the payload is not the shape the
/// schema names, so a caller that guards output must fail closed instead of
/// keeping unreadable bytes.
#[must_use]
pub(crate) fn scrub_field_values(
    schema: Option<&VaultSchema>,
    plaintext: &str,
) -> Option<Vec<String>> {
    let fields = decode_secret_values(schema, plaintext)?;
    Some(
        fields
            .into_values()
            .filter(|value| !value.is_empty())
            .collect(),
    )
}
pub(crate) use neha_mcp::redact::{
    REDACTED, SecretSet, add_connection, add_plain_connection, add_run, run as run_scope,
};
#[cfg(test)]
pub(crate) use neha_mcp::redact::{distinct_forms, percent_encoded, redaction_spans};

use neha::id::Id;
use neha::vault::{
    VaultBots, VaultKind, VaultSchema, VaultTemplate, VaultVariable, decode_secret_values,
    entry_variables,
};
use serde_json::{Value, json};

use crate::secrets::{Secrets, SecretsError};
use crate::state::State;
use crate::store::{Store, StoreError, StoredVaultValue};

/// One Vault entry a run's actions receive through their environment.
///
/// The value is unsealed only here: it enters the action's env and is scrubbed
/// from everything the run records. It never enters the record itself.
pub(super) struct SecretEnv {
    /// The entry's identifier, for the audit.
    pub(super) entry: Id,
    /// The variables the single-line secrets arrive under, with their values.
    pub(super) variables: Vec<(String, String)>,
    /// The variables the `multiline` secrets arrive under, with the file
    /// contents the Computer writes into its sandbox.
    pub(super) files: Vec<(String, String)>,
    /// The unsealed values, for the scrubber: no variable names.
    pub(super) values: Vec<String>,
}

/// One Vault entry a delivery could not read.
///
/// It names the entry, never its bytes and never the failure text: a strict
/// caller fails value-free, and a degraded caller leaves the entry out.
pub(super) struct UnreadableSecret {
    /// The entry's identifier.
    pub(super) entry: Id,
    /// The entry's name, for a value-free refusal.
    pub(super) name: String,
    /// The generation the action's selection named for the entry.
    pub(super) sealed: Option<Id>,
}

/// What one delivery found for one Vault entry.
///
/// The class is decided from one post-open snapshot: after every open attempt
/// the projection is read once more, so a replacement that commits between the
/// selection and the open can never make an entry come out neither as a value
/// nor as unreadable.
pub(super) enum VaultRead {
    /// The value the record names.
    Value(String),
    /// The entry is gone, or this Bot may no longer use it: there is nothing to
    /// deliver and nothing the Space could not read.
    Unavailable,
    /// The record names the entry, but its value cannot be read. Ordinary
    /// delivery leaves it out; a strict caller refuses value-free. It carries
    /// the generation the post-open snapshot named, so a later replacement
    /// cannot hide which value was unreadable.
    Unreadable(Option<Id>),
}

/// How many times a Vault read re-selects an entry while a replacement rotates it.
///
/// Delivery and the listing both read a generation outside the state lock and
/// check it again after; the bound keeps a stream of replacements from spinning
/// a read, and a healthy rotation needs one retry.
pub(crate) const VAULT_DELIVERY_ATTEMPTS: usize = 3;

/// The projected identity and generation of one Vault value.
#[derive(Clone, Copy)]
pub(super) struct VaultValueRef {
    pub(super) entry: Id,
    pub(super) owner: Id,
    pub(super) sealed: Option<Id>,
    /// When set, the generation the record must still name: a historical value
    /// that was unreadable in this action's selection may not be replaced by a
    /// different value and then scrubbed as if it were the old one.
    pub(super) strict: Option<Option<Id>>,
}

/// The Vault entries one run's action receives, resolved when it runs.
///
/// A run's Vault can change while it works: the User may remove an entry, or
/// answer another request. Every action resolves its own entries, and the
/// environment, the `neha.vault.used` audit, and the result scrubber all read
/// this one selection. An unreadable entry is left out of all three; a strict
/// caller refuses it before it acts.
#[derive(Default)]
pub(super) struct VaultSelection {
    /// The variables the action's env adds, after the Space's own.
    pub(super) environment: Vec<(String, String)>,
    /// The files the Computer writes into its sandbox before the action runs.
    pub(super) secret_files: Vec<(String, String)>,
    /// The entries the audit names.
    pub(super) entries: Vec<Id>,
    /// The values the recorded result must not carry.
    pub(super) values: Vec<String>,
    /// The entries this selection could not read.
    pub(super) unreadable: Vec<UnreadableSecret>,
}

/// The last recorded use of one Vault entry, as a listing shows it.
///
/// It is the `neha.vault.used` event's timestamp and Bot, plus the Bot's name
/// from the projection. No Computer, value, or generation is part of it.
struct ListedVaultUse {
    at: neha::time::Timestamp,
    bot: Id,
    bot_name: Option<String>,
}

/// One Vault entry as a listing shows it.
///
/// A value is never part of this, and neither is its sealed generation: the
/// listing reads the value only to say whether the entry is readable, after the
/// state lock is released.
pub(super) struct VaultListEntry {
    pub(super) entry: Id,
    kind: VaultKind,
    name: String,
    label: String,
    hint: String,
    bots: VaultBots,
    template: Option<VaultTemplate>,
    schema: Option<VaultSchema>,
    values: std::collections::BTreeMap<String, serde_json::Value>,
    variables: Vec<VaultVariable>,
    ephemeral_run: Option<Id>,
    pub(super) owner: Id,
    pub(super) sealed: Option<Id>,
    last_used: Option<ListedVaultUse>,
}

/// One credential request as a listing shows it.
struct VaultListRequest {
    request: Id,
    run: Id,
    chat: Id,
    bot: Id,
    kind: VaultKind,
    name: String,
    label: String,
    purpose: String,
    replace: Option<Id>,
    template: Option<VaultTemplate>,
    schema: Option<VaultSchema>,
    defaults: Option<std::collections::BTreeMap<String, serde_json::Value>>,
    ephemeral_only: bool,
    granted_entry: Option<Id>,
    saved: bool,
    declined: bool,
    expired: bool,
    expires_at: Option<neha::time::Timestamp>,
    seq: neha::seq::Seq,
}

/// The record-backed part of one Vault listing.
///
/// It is read while the state lock is held and then returned by value, so the
/// per-entry readable probes happen without holding the state lock while they
/// read stored values.
pub(super) struct VaultListing {
    pub(super) entries: Vec<VaultListEntry>,
    requests: Vec<VaultListRequest>,
}

/// Reads the entries and requests a listing shows from the projection.
///
/// The caller holds the state lock; the readable flags are filled in later by
/// [`vault_list_json`], outside it.
pub(super) fn vault_listing(state: &State, viewer: Id, chat: Option<Id>) -> VaultListing {
    let entries = state
        .vault_entries_of(viewer)
        .into_iter()
        // A one-off entry serves its Run and never joins the User's Vault.
        .filter(|entry| entry.ephemeral_run.is_none())
        .map(|entry| {
            // The Bot's name comes from the same projection snapshot as the
            // use: a Bot the record no longer holds leaves the name null.
            let last_used = state
                .vault_last_use(entry.entry)
                .map(|(at, bot)| ListedVaultUse {
                    at,
                    bot,
                    bot_name: state.bots.get(&bot).map(|bot| bot.name.clone()),
                });
            VaultListEntry {
                entry: entry.entry,
                kind: entry.kind,
                name: entry.name.clone(),
                label: entry.label.clone(),
                hint: entry.hint.clone(),
                bots: entry.bots.clone(),
                template: entry.template,
                // A built-in template names its own schema: a reader that
                // renders a form gets the resolved shape, not a name it would
                // have to know how to expand.
                schema: entry.entry_schema(),
                values: entry.values.clone().unwrap_or_default(),
                variables: entry.variables(),
                ephemeral_run: entry.ephemeral_run,
                owner: entry.owner,
                sealed: entry.sealed,
                last_used,
            }
        })
        .collect();
    let requests = match chat {
        Some(chat) => state.vault_requests_in(viewer, chat),
        None => state.vault_requests_for(viewer),
    };
    let requests = requests
        .into_iter()
        .map(|request| VaultListRequest {
            request: request.request,
            run: request.run,
            chat: request.chat,
            bot: request.bot,
            kind: request.kind,
            name: request.name.clone(),
            label: request.label.clone(),
            purpose: request.purpose.clone(),
            replace: request.replace,
            template: request.template,
            schema: request.entry_schema(),
            defaults: request.defaults.clone(),
            ephemeral_only: request.ephemeral_only,
            granted_entry: request.granted_entry,
            saved: request.saved,
            declined: request.declined,
            expired: request.expired,
            expires_at: request.expires_at,
            seq: request.seq,
        })
        .collect();

    VaultListing { entries, requests }
}

/// Answers one Vault listing, probing each entry's value.
///
/// The listed entry ids are queried in one batch. There is no value and no
/// reason in the answer: the flag is the whole signal. A healthy replacement
/// that lands during the probe re-reads only the changed row.
pub(super) async fn vault_list_json(
    listing: VaultListing,
    store: &Store,
    secrets: &Secrets,
    state: crate::state::StateRef<'_>,
) -> Value {
    let ids: Vec<Id> = listing.entries.iter().map(|entry| entry.entry).collect();
    let mut values = store.vault_values_for(&ids).await.unwrap_or_else(|error| {
        tracing::warn!(
            target: "neha::vault",
            event = "vault.listing.unreadable",
            error = %error,
            "cannot read stored Vault values; the listing marks the entries unreadable"
        );
        HashMap::new()
    });
    let mut entries = Vec::with_capacity(listing.entries.len());
    for entry in listing.entries {
        let readable = vault_entry_readable(
            store,
            secrets,
            state,
            entry.entry,
            entry.owner,
            entry.sealed,
            entry.schema.as_ref(),
            &mut values,
        )
        .await;
        let last_used = match entry.last_used {
            Some(last_used) => json!({
                "at": last_used.at,
                "bot": last_used.bot,
                "bot_name": last_used.bot_name,
            }),
            None => Value::Null,
        };
        entries.push(json!({
            "entry": entry.entry,
            "kind": entry.kind,
            "name": entry.name,
            "label": entry.label,
            "hint": entry.hint,
            "bots": entry.bots,
            "template": entry.template,
            "schema": entry.schema,
            "values": entry.values,
            "variables": entry.variables,
            "ephemeral_run": entry.ephemeral_run,
            "owner": entry.owner,
            "readable": readable,
            "last_used": last_used,
        }));
    }
    let requests: Vec<Value> = listing
        .requests
        .into_iter()
        .map(|request| {
            let mut value = json!({
                "request": request.request,
                "run": request.run,
                "chat": request.chat,
                "bot": request.bot,
                "kind": request.kind,
                "name": request.name,
                "label": request.label,
                "purpose": request.purpose,
                "replace": request.replace,
                "template": request.template,
                "schema": request.schema,
                "defaults": request.defaults,
                "granted_entry": request.granted_entry,
                "saved": request.saved,
                "declined": request.declined,
                "expired": request.expired,
                "expires_at": request.expires_at,
                "seq": request.seq,
            });
            if request.ephemeral_only {
                value["ephemeral_only"] = json!(true);
            }
            value
        })
        .collect();

    json!({"entries": entries, "requests": requests})
}

/// Whether one listed entry's current value opens.
///
/// The initial rows come from the listing's batch query. Only an entry whose
/// projection changed while it was probed is queried again.
#[allow(clippy::too_many_arguments)]
pub(super) async fn vault_entry_readable(
    store: &Store,
    secrets: &Secrets,
    state: crate::state::StateRef<'_>,
    entry: Id,
    mut owner: Id,
    mut sealed: Option<Id>,
    schema: Option<&VaultSchema>,
    values: &mut HashMap<Id, StoredVaultValue>,
) -> bool {
    // An entry whose schema declares no secret field has nothing to open, so
    // it stays readable whatever its sealed row holds: nothing is delivered.
    if schema.is_some_and(|schema| schema.secret_fields().next().is_none()) {
        return true;
    }

    for _ in 0..VAULT_DELIVERY_ATTEMPTS {
        // An entry is readable only when its plaintext is the shape its schema
        // names: a sealed row that opens to something else cannot serve a form
        // or an action, so the listing says so too.
        let readable = open_stored_vault_value(secrets, entry, owner, sealed, values)
            .is_ok_and(|plaintext| decode_secret_values(schema, &plaintext).is_some());
        let current = state.read().ok().and_then(|state| {
            state
                .vault_entry(entry)
                .map(|view| (view.owner, view.sealed))
        });
        match current {
            None => return false,
            Some((current_owner, current_sealed))
                if current_owner != owner || current_sealed != sealed =>
            {
                owner = current_owner;
                sealed = current_sealed;
                if refresh_vault_value(store, entry, values).await.is_err() {
                    return false;
                }
            }
            Some(_) => return readable,
        }
    }

    false
}

/// Opens a row only when it belongs to the projected owner and generation.
pub(super) fn open_stored_vault_value(
    secrets: &Secrets,
    entry: Id,
    owner: Id,
    sealed: Option<Id>,
    values: &HashMap<Id, StoredVaultValue>,
) -> Result<String, SecretsError> {
    let sealed = sealed.ok_or(SecretsError::Corrupt)?;
    let row = values.get(&entry).ok_or(SecretsError::Corrupt)?;
    if row.owner != owner || row.sealed != sealed {
        return Err(SecretsError::Corrupt);
    }
    secrets.open_vault_value(entry, owner, sealed, &row.ciphertext)
}

/// Re-reads one changed entry without turning a query failure into a missing row.
pub(super) async fn refresh_vault_value(
    store: &Store,
    entry: Id,
    values: &mut HashMap<Id, StoredVaultValue>,
) -> Result<(), StoreError> {
    let rows = store.vault_values_for(&[entry]).await?;
    if let Some(row) = rows.get(&entry) {
        values.insert(entry, row.clone());
    } else {
        values.remove(&entry);
    }
    Ok(())
}

/// The current value projection for an entry this delivery may use.
///
/// `None` means the entry is gone or this Bot may no longer use it.
fn current_vault_value(
    state: crate::state::StateRef<'_>,
    owner: Id,
    bot: Id,
    run: Option<Id>,
    entry: Id,
) -> Result<Option<VaultValueRef>, ()> {
    let state = state.read().map_err(|_| ())?;
    Ok(state
        .usable_vault_entries(owner, bot, run)
        .into_iter()
        .find(|view| view.entry == entry)
        .map(|view| VaultValueRef {
            entry: view.entry,
            owner: view.owner,
            sealed: view.sealed,
            strict: None,
        }))
}

/// Opens the value the record names for one entry, retrying a changed projection.
///
/// The initial rows come from the selection's batch query. Every open result is
/// classified against a projection read after it: a removed entry or revoked Bot
/// is unavailable, a stable missing or corrupt row is unreadable, and a healthy
/// replacement re-reads only this entry before the bounded retry expires.
#[allow(clippy::too_many_arguments)]
pub(super) async fn read_selected_vault_value(
    store: &Store,
    state: crate::state::StateRef<'_>,
    secrets: &Secrets,
    owner: Id,
    bot: Id,
    run: Option<Id>,
    selected: VaultValueRef,
    values: &mut HashMap<Id, StoredVaultValue>,
) -> Result<VaultRead, String> {
    read_selected_vault_value_bounded(
        store,
        state,
        secrets,
        owner,
        bot,
        run,
        selected,
        values,
        VAULT_DELIVERY_ATTEMPTS,
    )
    .await
}

/// The bounded form of [`read_selected_vault_value`], with the retry count the
/// caller allows. Tests use one attempt to pin what a final replacement leaves
/// behind.
#[allow(clippy::too_many_arguments)]
pub(super) async fn read_selected_vault_value_bounded(
    store: &Store,
    state: crate::state::StateRef<'_>,
    secrets: &Secrets,
    owner: Id,
    bot: Id,
    run: Option<Id>,
    mut selected: VaultValueRef,
    values: &mut HashMap<Id, StoredVaultValue>,
    attempts: usize,
) -> Result<VaultRead, String> {
    // The last generation an attempt actually tried, not the one the
    // projection names after a final replacement: the old value is what the
    // Computer may already hold, and the caller must be able to keep failing
    // closed on it.
    let mut attempted = selected.sealed;
    for _ in 0..attempts {
        attempted = selected.sealed;
        let opened = open_stored_vault_value(
            secrets,
            selected.entry,
            selected.owner,
            selected.sealed,
            values,
        );
        let Some(current) = current_vault_value(state, owner, bot, run, selected.entry)
            .map_err(|_| "the Space state is locked".to_owned())?
        else {
            return Ok(VaultRead::Unavailable);
        };
        if current.owner != selected.owner || current.sealed != selected.sealed {
            selected = current;
            refresh_vault_value(store, selected.entry, values)
                .await
                .map_err(|error| format!("cannot read the Vault entry: {error}"))?;
            continue;
        }

        return Ok(match opened {
            Ok(value) => VaultRead::Value(value),
            Err(_) => VaultRead::Unreadable(attempted),
        });
    }

    Ok(VaultRead::Unreadable(attempted))
}

/// One Vault secret field resolved for blind Screen or Local app typing.
///
/// The plaintext value lives only long enough to populate the outbound screen
/// command and the Run's scrubber, and is redacted in [`std::fmt::Debug`].
pub(crate) struct ResolvedSecretField {
    /// The Vault entry identifier, for `neha.vault.used` audit.
    pub(crate) entry: Id,
    /// The resolved secret field key.
    pub(crate) field: String,
    /// The unsealed secret value.
    pub(crate) value: String,
}

impl std::fmt::Debug for ResolvedSecretField {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ResolvedSecretField")
            .field("entry", &self.entry)
            .field("field", &self.field)
            .field("value", &REDACTED)
            .finish()
    }
}

/// Resolves which single-line secret field key one entry exposes for blind
/// typing, without opening its ciphertext.
pub(crate) fn resolve_secret_field_key(
    entry_name: &str,
    schema: Option<&VaultSchema>,
    field: Option<&str>,
) -> Result<String, String> {
    let Some(schema) = schema else {
        return match field {
            None | Some("value") => Ok("value".to_owned()),
            Some(other) => Err(format!(
                "the Vault entry \"{entry_name}\" has no secret field \"{other}\""
            )),
        };
    };
    if let Some(key) = field {
        let Some(spec) = schema.field(key) else {
            return Err(format!(
                "the Vault entry \"{entry_name}\" has no field \"{key}\""
            ));
        };
        if !spec.secret {
            return Err(format!(
                "the Vault field \"{key}\" on \"{entry_name}\" is not secret; type it directly instead"
            ));
        }
        if spec.is_file() {
            return Err(format!(
                "the multiline secret field \"{key}\" on \"{entry_name}\" cannot be typed into a screen"
            ));
        }
        return Ok(key.to_owned());
    }
    let single_line: Vec<&str> = schema
        .secret_fields()
        .filter(|(_, spec)| !spec.is_file())
        .map(|(key, _)| key)
        .collect();
    match single_line.as_slice() {
        [only] => Ok((*only).to_owned()),
        [] => Err(format!(
            "the Vault entry \"{entry_name}\" has no single-line secret field"
        )),
        many => Err(format!(
            "name which secret field of \"{entry_name}\" to type: {}",
            many.join(", ")
        )),
    }
}

/// Identifies one permitted secret field to open for blind Screen/app typing.
pub(crate) struct SecretFieldTarget<'a> {
    pub(crate) owner: Id,
    pub(crate) bot: Id,
    pub(crate) run: Id,
    pub(crate) entry_name: &'a str,
    pub(crate) field: Option<&'a str>,
}

/// Opens one permitted Vault entry's single-line secret field for blind typing.
///
/// Picks the newest usable entry under `target.entry_name` for
/// `(owner, bot, run)` so a Run-scoped one-off credential shadows an older
/// entry cleanly. Fails closed with a value-free error if the entry is
/// unavailable, unreadable, or lacks the requested secret field.
pub(crate) async fn resolve_secret_field(
    store: &Store,
    state: crate::state::StateRef<'_>,
    secrets: &Secrets,
    target: SecretFieldTarget<'_>,
) -> Result<ResolvedSecretField, String> {
    let SecretFieldTarget {
        owner,
        bot,
        run,
        entry_name,
        field,
    } = target;
    let (selected, schema, field_key) = {
        let guard = state
            .read()
            .map_err(|_| "the Space state is locked".to_owned())?;
        let Some(view) = guard
            .usable_vault_entries(owner, bot, Some(run))
            .into_iter()
            .rev()
            .find(|entry| entry.kind == VaultKind::Secret && entry.name == entry_name)
        else {
            return Err(format!(
                "no Vault entry named \"{entry_name}\" is available to you"
            ));
        };
        let schema = view.entry_schema();
        let field_key = resolve_secret_field_key(entry_name, schema.as_ref(), field)?;
        (
            VaultValueRef {
                entry: view.entry,
                owner: view.owner,
                sealed: view.sealed,
                strict: None,
            },
            schema,
            field_key,
        )
    };
    let mut values = store
        .vault_values_for(&[selected.entry])
        .await
        .map_err(|_| format!("the Vault entry \"{entry_name}\" cannot be read right now"))?;
    let plaintext = match read_selected_vault_value(
        store,
        state,
        secrets,
        owner,
        bot,
        Some(run),
        selected,
        &mut values,
    )
    .await?
    {
        VaultRead::Value(plaintext) => plaintext,
        VaultRead::Unavailable => {
            return Err(format!(
                "no Vault entry named \"{entry_name}\" is available to you"
            ));
        }
        VaultRead::Unreadable(_) => {
            return Err(format!(
                "the Vault entry \"{entry_name}\" needs attention and cannot be typed"
            ));
        }
    };
    let Some(mut decoded) = decode_secret_values(schema.as_ref(), &plaintext) else {
        return Err(format!(
            "the Vault entry \"{entry_name}\" needs attention and cannot be typed"
        ));
    };
    let Some(value) = decoded.remove(&field_key).filter(|value| !value.is_empty()) else {
        return Err(format!(
            "the Vault entry \"{entry_name}\" has no value for secret field \"{field_key}\""
        ));
    };
    if value.contains(['\n', '\r']) {
        return Err(format!(
            "the multiline secret field \"{field_key}\" on \"{entry_name}\" cannot be typed into a screen"
        ));
    }
    if value.chars().count() > neha_loop::tools::MAX_TYPE_CHARS {
        return Err(format!(
            "the Vault secret field \"{field_key}\" on \"{entry_name}\" is too long to type into a screen"
        ));
    }
    Ok(ResolvedSecretField {
        entry: selected.entry,
        field: field_key,
        value,
    })
}

/// Reads the Vault entries one Bot may use for one User into its actions' env.
///
/// Only entries of kind `secret` have an exit in this build: a single-line
/// secret arrives under a variable, a `multiline` one under a variable the
/// Computer turns into a sandbox file. The selected rows are queried in one
/// batch.
/// A value the Space cannot read is left out of this delivery: the other entries
/// still arrive, and the action runs. The unreadable entries are named so a
/// strict caller can refuse value-free; no value or failure text is returned. An
/// entry the User removed or a Bot may no longer use is unavailable, not
/// unreadable, and an entry whose schema cannot derive distinct delivery names
/// is left out too rather than failing the entries that can arrive.
pub(super) async fn secret_environment(
    store: &Store,
    state: crate::state::StateRef<'_>,
    secrets: &Secrets,
    owner: Id,
    bot: Id,
    run: Option<Id>,
) -> Result<(Vec<SecretEnv>, Vec<UnreadableSecret>), String> {
    let entries = vault_secret_entries(state, owner, bot, run)?;
    let ids: Vec<Id> = entries.iter().map(|(selected, _)| selected.entry).collect();
    let mut values = store
        .vault_values_for(&ids)
        .await
        .map_err(|error| format!("cannot read the Vault entries: {error}"))?;
    let mut environment = Vec::with_capacity(entries.len());
    let mut unreadable = Vec::new();
    for (selected, view) in entries {
        let name = view.name.clone();
        let schema = view.entry_schema();
        // A name the Vault accepted derives its variables: the name's
        // alphabet and the reserved-name rule were checked before the entry
        // was saved.
        let Ok(variables) = entry_variables(&name, schema.as_ref()) else {
            // A record written before the rule could hold an entry whose
            // schema declares two fields under one delivery name. That entry
            // cannot be delivered, but it must not stop the entries that can:
            // leave it out and keep the rest, values and scrubber alike.
            tracing::warn!(
                target: "neha::vault",
                event = "vault.fail",
                entry = %selected.entry,
                name = %name,
                "cannot derive a Vault entry's delivery variables; leaving it out of the delivery"
            );
            continue;
        };
        match read_selected_vault_value(
            store,
            state,
            secrets,
            owner,
            bot,
            run,
            selected,
            &mut values,
        )
        .await?
        {
            VaultRead::Value(plaintext) => {
                // The schema decides how the sealed bytes are read; a
                // plaintext that is not the shape it names is unreadable,
                // never a value to guess at.
                let Some(fields) = decode_secret_values(schema.as_ref(), &plaintext) else {
                    tracing::warn!(
                        target: "neha::vault",
                        event = "vault.fail",
                        entry = %selected.entry,
                        name = %name,
                        "cannot decode a Vault entry's sealed values; leaving it out of the delivery"
                    );
                    unreadable.push(UnreadableSecret {
                        entry: selected.entry,
                        name,
                        sealed: selected.sealed,
                    });
                    continue;
                };
                let mut delivery = SecretEnv {
                    entry: selected.entry,
                    variables: Vec::new(),
                    files: Vec::new(),
                    values: Vec::new(),
                };
                for variable in variables {
                    let Some(value) = fields.get(&variable.field) else {
                        continue;
                    };
                    if value.is_empty() {
                        continue;
                    }
                    delivery.values.push(value.clone());
                    if variable.file {
                        delivery.files.push((variable.variable, value.clone()));
                    } else {
                        delivery.variables.push((variable.variable, value.clone()));
                    }
                }
                environment.push(delivery);
            }
            VaultRead::Unreadable(sealed) => {
                tracing::warn!(
                    target: "neha::vault",
                    event = "vault.fail",
                    entry = %selected.entry,
                    name = %name,
                    "cannot read a Vault entry; leaving it out of the delivery"
                );
                unreadable.push(UnreadableSecret {
                    entry: selected.entry,
                    name,
                    sealed,
                });
            }
            VaultRead::Unavailable => {}
        }
    }

    Ok((environment, unreadable))
}

/// The Vault entries one Bot may use for one User, with their current projection.
///
/// Only entries of kind `secret` have an exit in this build. The list is read
/// from the record now, so an entry the User removed while the run works is
/// already gone.
fn vault_secret_entries(
    state: crate::state::StateRef<'_>,
    owner: Id,
    bot: Id,
    run: Option<Id>,
) -> Result<Vec<(VaultValueRef, crate::state::VaultView)>, String> {
    let state = state
        .read()
        .map_err(|_| "the Space state is locked".to_owned())?;

    Ok(state
        .usable_vault_entries(owner, bot, run)
        .into_iter()
        // A schema of public fields only seals nothing, so the entry reaches no
        // action through the environment and records no use; a Bot reads its
        // values from the listing instead.
        .filter(|entry| {
            entry.kind == VaultKind::Secret
                && entry
                    .entry_schema()
                    .is_none_or(|schema| schema.secret_fields().next().is_some())
        })
        .map(|entry| {
            (
                VaultValueRef {
                    entry: entry.entry,
                    owner: entry.owner,
                    sealed: entry.sealed,
                    strict: None,
                },
                entry.clone(),
            )
        })
        .collect())
}
