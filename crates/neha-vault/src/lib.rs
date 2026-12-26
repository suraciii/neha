//! The Vault domain's shared availability, listing, and delivery rules.
//!
//! A value is sealed beside the record and opened only for the owner and
//! generation the projection names. Listing and delivery take their projection
//! snapshot under the state lock, release it before probing the sealed value
//! store, and retry a bounded number of generations when a replacement lands
//! during a read.
//!
//! The engine is pure domain code: the cryptographic open, the SSH key check,
//! and the stored sealed-row read arrive through the narrow [`VaultSealer`],
//! [`SshKeyValidator`], and [`VaultValueSource`] ports the hosting Space wires.

use std::collections::HashMap;

use futures_util::future::BoxFuture;
use neha::id::Id;
use neha::surface::SshAuthInput;
use neha::vault::{
    VaultBots, VaultFieldFormat, VaultFieldType, VaultKind, VaultSchema, VaultTemplate,
    VaultVariable, decode_secret_values_clearing, entry_variables,
};
use neha_record::state::{
    RunStatus, State, StateAccess as _, StateRef, VaultRequestView, VaultView,
};
use neha_record::store::{RecordBackend, StoreError, StoredVaultValue};
use serde_json::{Value, json};

mod collect;

pub use neha::redact::{
    REDACTED, SecretSet, add_connection, add_plain_connection, add_run, run as run_scope,
};
pub use neha::vault::SecretString;

/// Opens a sealed Vault value only for the identity and generation that sealed it.
///
/// The hosting Space implements this port over its cryptographic key; the
/// Vault domain never holds a key or links an encryption library.
pub trait VaultSealer: Send + Sync {
    /// Opens `ciphertext` for `(entry, owner, sealed)`.
    ///
    /// # Errors
    ///
    /// Returns [`VaultOpenError`] when the value cannot be opened; the error
    /// carries no plaintext, ciphertext, or failure text.
    fn open_vault_value(
        &self,
        entry: Id,
        owner: Id,
        sealed: Id,
        ciphertext: &[u8],
    ) -> Result<SecretString, VaultOpenError>;
}

/// Why one selected Vault value cannot be opened.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum VaultOpenError {
    /// The stored row does not name the projected owner and generation, or the
    /// projection names no generation to open.
    #[error("the Vault value is not the one this selection names")]
    Mismatch,
    /// The sealer could not open the stored ciphertext to its text.
    #[error("the Vault value cannot be opened")]
    Unreadable,
}

/// Check that one Vault entry's SSH authentication material can sign in.
///
/// The Vault domain decides which fields an entry exposes and what an error
/// means; the hosting Space supplies the protocol adapter's key check.
pub trait SshKeyValidator: Send + Sync {
    /// Returns a value-free sentence when `auth` cannot sign in over SSH.
    fn validate(&self, auth: &SshAuthInput) -> Result<(), String>;
}

/// Read the stored sealed Vault rows one listing or delivery names.
///
/// The Vault engine only asks for the rows of entries a projection names; the
/// hosting Space supplies its Record backend through this narrow port, and
/// every [`RecordBackend`] implements it.
pub trait VaultValueSource: Send + Sync {
    /// Reads the stored rows for the `entries` that exist.
    fn vault_values_for<'a>(
        &'a self,
        entries: &'a [Id],
    ) -> BoxFuture<'a, Result<HashMap<Id, StoredVaultValue>, StoreError>>;
}

impl<T: RecordBackend + ?Sized> VaultValueSource for T {
    fn vault_values_for<'a>(
        &'a self,
        entries: &'a [Id],
    ) -> BoxFuture<'a, Result<HashMap<Id, StoredVaultValue>, StoreError>> {
        RecordBackend::vault_values_for(self, entries)
    }
}

/// Returns the plaintext secret fields one entry's sealed payload holds.
///
/// The scrubber must register each field's value, never the JSON envelope:
/// the field bytes are what a command can print, and the envelope's keys and
/// punctuation are not secret. `None` means the payload is not the shape the
/// schema names, so a caller that guards output must fail closed instead of
/// keeping unreadable bytes.
#[must_use]
pub fn scrub_field_values(
    schema: Option<&VaultSchema>,
    plaintext: &str,
) -> Option<Vec<SecretString>> {
    let fields = decode_secret_values_clearing(schema, plaintext)?;
    Some(
        fields
            .into_values()
            .filter(|value| !value.as_str().is_empty())
            .collect(),
    )
}

/// One Vault entry a run's actions receive through their environment.
///
/// The value is unsealed only here: it enters the action's env and is scrubbed
/// from everything the run records. It never enters the record itself.
pub struct SecretEnv {
    /// The entry's identifier, for the audit.
    pub entry: Id,
    /// The variables the single-line secrets arrive under, with their values.
    pub variables: Vec<(String, SecretString)>,
    /// The variables the `multiline` secrets arrive under, with the file
    /// contents the Computer writes into its sandbox.
    pub files: Vec<(String, SecretString)>,
    /// The unsealed values, for the scrubber: no variable names.
    pub values: Vec<SecretString>,
}

/// One Vault entry a delivery could not read.
///
/// It names the entry, never its bytes and never the failure text: a strict
/// caller fails value-free, and a degraded caller leaves the entry out.
pub struct UnreadableSecret {
    /// The entry's identifier.
    pub entry: Id,
    /// The entry's name, for a value-free refusal.
    pub name: String,
    /// The generation the action's selection named for the entry.
    pub sealed: Option<Id>,
}

/// What one delivery found for one Vault entry.
///
/// The class is decided from one post-open snapshot: after every open attempt
/// the projection is read once more, so a replacement that commits between the
/// selection and the open can never make an entry come out neither as a value
/// nor as unreadable.
pub enum VaultRead {
    /// The value the record names.
    Value(SecretString),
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
pub const VAULT_DELIVERY_ATTEMPTS: usize = 3;

/// The projected identity and generation of one Vault value.
#[derive(Clone, Copy)]
pub struct VaultValueRef {
    pub entry: Id,
    pub owner: Id,
    pub sealed: Option<Id>,
    /// When set, the generation the record must still name: a historical value
    /// that was unreadable in this action's selection may not be replaced by a
    /// different value and then scrubbed as if it were the old one.
    pub strict: Option<Option<Id>>,
}

/// The Vault entries one run's action receives, resolved when it runs.
///
/// A run's Vault can change while it works: the User may remove an entry, or
/// answer another request. Every action resolves its own entries, and the
/// environment, the `neha.vault.used` audit, and the result scrubber all read
/// this one selection. An unreadable entry is left out of all three; a strict
/// caller refuses it before it acts.
#[derive(Default)]
pub struct VaultSelection {
    /// The variables the action's env adds, after the Space's own.
    pub environment: Vec<(String, SecretString)>,
    /// The files the Computer writes into its sandbox before the action runs.
    pub secret_files: Vec<(String, SecretString)>,
    /// The entries the audit names.
    pub entries: Vec<Id>,
    /// The values the recorded result must not carry.
    pub values: Vec<SecretString>,
    /// The entries this selection could not read.
    pub unreadable: Vec<UnreadableSecret>,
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
pub struct VaultListEntry {
    pub entry: Id,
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
    pub owner: Id,
    pub sealed: Option<Id>,
    last_used: Option<ListedVaultUse>,
}

/// One credential request as a listing shows it.
struct VaultListRequest {
    request: Id,
    run: Id,
    chat: Id,
    thread: Option<Id>,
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
pub struct VaultListing {
    pub entries: Vec<VaultListEntry>,
    requests: Vec<VaultListRequest>,
}

/// Reads the entries and filters pre-fetched SQL credential requests against
/// live Hot Run status under the state lock.
///
/// The caller fetches `requests` from SQL before acquiring the state lock
/// (`vault_requests_in_chat` when `chat` is `Some`, or `pending_vault_requests`
/// when `chat` is `None`); the readable flags are filled in later by
/// [`vault_list_json`], outside the lock.
pub fn vault_listing(
    state: &State,
    viewer: Id,
    chat: Option<Id>,
    requests: &[VaultRequestView],
) -> VaultListing {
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
    let mut requests: Vec<&VaultRequestView> = match chat {
        Some(chat) => requests
            .iter()
            .filter(|view| view.acting == viewer && view.chat == chat)
            .filter(|view| {
                !view.pending()
                    || state
                        .runs
                        .get(&view.run)
                        .is_some_and(|run| run.status == RunStatus::Waiting)
            })
            .collect(),
        None => requests
            .iter()
            .filter(|view| {
                view.acting == viewer
                    && view.pending()
                    && state
                        .runs
                        .get(&view.run)
                        .is_some_and(|run| run.status == RunStatus::Waiting)
            })
            .collect(),
    };
    requests.sort_by_key(|view| view.seq);
    let requests = requests
        .into_iter()
        .map(|request| {
            let thread = state
                .is_threaded_container(request.chat)
                .then(|| {
                    state
                        .runs
                        .get(&request.run)
                        .map(|run| state.run_thread(run))
                })
                .flatten();
            VaultListRequest {
                request: request.request,
                run: request.run,
                chat: request.chat,
                thread,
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
            }
        })
        .collect();

    VaultListing { entries, requests }
}

/// Answers one Vault listing, probing each entry's value.
///
/// The listed entry ids are queried in one batch. There is no value and no
/// reason in the answer: the flag is the whole signal. A healthy replacement
/// that lands during the probe re-reads only the changed row.
pub async fn vault_list_json<S: VaultValueSource + ?Sized>(
    listing: VaultListing,
    store: &S,
    sealer: &dyn VaultSealer,
    state: StateRef<'_>,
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
            sealer,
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
            if let Some(thread) = request.thread {
                value["thread"] = json!(thread);
            }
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
pub async fn vault_entry_readable<S: VaultValueSource + ?Sized>(
    store: &S,
    sealer: &dyn VaultSealer,
    state: StateRef<'_>,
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
        let readable =
            open_stored_vault_value(sealer, entry, owner, sealed, values).is_ok_and(|plaintext| {
                let Some(fields) = decode_secret_values_clearing(schema, &plaintext) else {
                    return false;
                };
                // The probe only checks the payload's shape; every decoded
                // field clears when it drops.
                drop(fields);
                true
            });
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
///
/// The opened plaintext is returned as a [`SecretString`], so the sealer's
/// string moves straight into a clearing owner on success; a failed open
/// leaves no ordinary string here.
pub fn open_stored_vault_value(
    sealer: &dyn VaultSealer,
    entry: Id,
    owner: Id,
    sealed: Option<Id>,
    values: &HashMap<Id, StoredVaultValue>,
) -> Result<SecretString, VaultOpenError> {
    let sealed = sealed.ok_or(VaultOpenError::Mismatch)?;
    let row = values.get(&entry).ok_or(VaultOpenError::Mismatch)?;
    if row.owner != owner || row.sealed != sealed {
        return Err(VaultOpenError::Mismatch);
    }
    sealer.open_vault_value(entry, owner, sealed, &row.ciphertext)
}

/// Re-reads one changed entry without turning a query failure into a missing row.
pub async fn refresh_vault_value<S: VaultValueSource + ?Sized>(
    store: &S,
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
    state: StateRef<'_>,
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
pub async fn read_selected_vault_value<S: VaultValueSource + ?Sized>(
    store: &S,
    state: StateRef<'_>,
    sealer: &dyn VaultSealer,
    owner: Id,
    bot: Id,
    run: Option<Id>,
    selected: VaultValueRef,
    values: &mut HashMap<Id, StoredVaultValue>,
) -> Result<VaultRead, String> {
    read_selected_vault_value_bounded(
        store,
        state,
        sealer,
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
pub async fn read_selected_vault_value_bounded<S: VaultValueSource + ?Sized>(
    store: &S,
    state: StateRef<'_>,
    sealer: &dyn VaultSealer,
    owner: Id,
    bot: Id,
    run: Option<Id>,
    selected: VaultValueRef,
    values: &mut HashMap<Id, StoredVaultValue>,
    attempts: usize,
) -> Result<VaultRead, String> {
    read_vault_value_bounded(store, sealer, selected, values, attempts, |entry| {
        current_vault_value(state, owner, bot, run, entry)
            .map_err(|_| "the Space state is locked".to_owned())
    })
    .await
}

/// Opens the value one selection names while `current` keeps the projection
/// check right.
///
/// Every attempt opens the projected row, then reads the entry's projection
/// through `current`. A removed entry is unavailable, a stable missing or
/// corrupt row is unreadable, and a changed generation refreshes only this
/// entry before the bounded retry expires.
async fn read_vault_value_bounded<S: VaultValueSource + ?Sized, F>(
    store: &S,
    sealer: &dyn VaultSealer,
    mut selected: VaultValueRef,
    values: &mut HashMap<Id, StoredVaultValue>,
    attempts: usize,
    current: F,
) -> Result<VaultRead, String>
where
    F: Fn(Id) -> Result<Option<VaultValueRef>, String>,
{
    // The last generation an attempt actually tried, not the one the
    // projection names after a final replacement: the old value is what the
    // Computer may already hold, and the caller must be able to keep failing
    // closed on it.
    let mut attempted = selected.sealed;
    for _ in 0..attempts {
        attempted = selected.sealed;
        // A changed projection discards this attempt's plaintext; the opener
        // returns a clearing owner so the retry, unavailable, and error paths
        // clear it on drop just like the returned value.
        let opened: Result<SecretString, VaultOpenError> = open_stored_vault_value(
            sealer,
            selected.entry,
            selected.owner,
            selected.sealed,
            values,
        );
        let Some(current) = current(selected.entry)? else {
            return Ok(VaultRead::Unavailable);
        };
        if current.owner != selected.owner || current.sealed != selected.sealed {
            selected = current;
            // Clear the stale plaintext before awaiting the replacement row.
            drop(opened);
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
pub struct ResolvedSecretField {
    /// The Vault entry identifier, for `neha.vault.used` audit.
    pub entry: Id,
    /// The resolved secret field key.
    pub field: String,
    /// The unsealed secret value.
    pub value: SecretString,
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
pub fn resolve_secret_field_key(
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
pub struct SecretFieldTarget<'a> {
    pub owner: Id,
    pub bot: Id,
    pub run: Id,
    pub entry_name: &'a str,
    pub field: Option<&'a str>,
}

/// Opens one permitted Vault entry's single-line secret field for blind typing.
///
/// Picks the newest usable entry under `target.entry_name` for
/// `(owner, bot, run)` so a Run-scoped one-off credential shadows an older
/// entry cleanly. Fails closed with a value-free error if the entry is
/// unavailable, unreadable, or lacks the requested secret field.
pub async fn resolve_secret_field<S: VaultValueSource + ?Sized>(
    store: &S,
    state: StateRef<'_>,
    sealer: &dyn VaultSealer,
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
        sealer,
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
    let Some(mut decoded) = decode_secret_values_clearing(schema.as_ref(), &plaintext) else {
        return Err(format!(
            "the Vault entry \"{entry_name}\" needs attention and cannot be typed"
        ));
    };
    let Some(value) = decoded
        .remove(&field_key)
        .filter(|value| !value.as_str().is_empty())
    else {
        return Err(format!(
            "the Vault entry \"{entry_name}\" has no value for secret field \"{field_key}\""
        ));
    };
    if value.contains(['\n', '\r']) {
        return Err(format!(
            "the multiline secret field \"{field_key}\" on \"{entry_name}\" cannot be typed into a screen"
        ));
    }
    if value.chars().count() > neha::computer::MAX_TYPE_CHARS {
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

/// One Vault field resolved for the authenticated owner's screen fill.
///
/// The plaintext value lives only long enough to reach the Computer's input
/// channel and is redacted in [`std::fmt::Debug`].
pub struct ResolvedVaultField {
    /// The Vault entry the value came from.
    pub entry: Id,
    /// The resolved field key.
    pub field: String,
    /// The value to type into the screen; clearing it on drop keeps the
    /// plaintext from lingering after the fill.
    pub value: SecretString,
}

impl std::fmt::Debug for ResolvedVaultField {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ResolvedVaultField")
            .field("entry", &self.entry)
            .field("field", &self.field)
            .field("value", &REDACTED)
            .finish()
    }
}

/// Where one requested Vault field's value comes from.
enum FillableField {
    /// A sealed field, resolved by unsealing the entry.
    Secret(String),
    /// A public field, resolved from the entry's `values` projection.
    Public {
        key: String,
        field_type: VaultFieldType,
    },
}

impl FillableField {
    fn key(&self) -> &str {
        match self {
            Self::Secret(key) | Self::Public { key, .. } => key,
        }
    }
}

/// Resolves which field key one screen fill may type and where its value
/// lives.
///
/// Only a single-line string, integer, or number field may be typed into a
/// screen. A schema-less entry is its one sealed `value`; a multiline field
/// (the file secret) and a boolean are refused.
fn fillable_field(
    entry_name: &str,
    schema: Option<&VaultSchema>,
    field: &str,
) -> Result<FillableField, String> {
    let Some(schema) = schema else {
        if field == "value" {
            return Ok(FillableField::Secret("value".to_owned()));
        }
        return Err(format!(
            "the Vault entry \"{entry_name}\" has no field \"{field}\""
        ));
    };
    let Some(spec) = schema.field(field) else {
        return Err(format!(
            "the Vault entry \"{entry_name}\" has no field \"{field}\""
        ));
    };
    // A multiline secret is the file field: the Computer writes it to a file
    // instead of typing it, and a screen fill has no file input.
    if spec.format == Some(VaultFieldFormat::Multiline) || spec.is_file() {
        return Err(format!(
            "the multiline Vault field \"{field}\" on \"{entry_name}\" cannot be typed into a screen"
        ));
    }
    if spec.field_type == VaultFieldType::Boolean {
        return Err(format!(
            "the Vault field \"{field}\" on \"{entry_name}\" is not a text or number field"
        ));
    }
    if spec.secret {
        Ok(FillableField::Secret(field.to_owned()))
    } else {
        Ok(FillableField::Public {
            key: field.to_owned(),
            field_type: spec.field_type,
        })
    }
}

/// Returns the text a public Vault field contributes to a screen fill.
///
/// The value is read from the entry's public projection, never from the
/// sealed bytes, and only its declared string, integer, or number type is
/// accepted.
fn public_field_text(
    entry_name: &str,
    key: &str,
    field_type: VaultFieldType,
    value: &Value,
) -> Result<SecretString, String> {
    let text = match (field_type, value) {
        (VaultFieldType::String, Value::String(text)) => text.clone(),
        (VaultFieldType::Integer | VaultFieldType::Number, Value::Number(number)) => {
            number.to_string()
        }
        _ => {
            return Err(format!(
                "the Vault field \"{key}\" on \"{entry_name}\" is not a text or number field"
            ));
        }
    };
    check_fill_text(entry_name, key, &text)?;
    Ok(SecretString::from(text))
}

/// Checks one resolved value may be typed into a screen as one text event.
///
/// The value is one non-empty single line within the typing bound: a control
/// character would be refused at the text input boundary, and a value over
/// the bound cannot be sent as one event.
fn check_fill_text(entry_name: &str, field: &str, value: &str) -> Result<(), String> {
    if value.is_empty() {
        return Err(format!(
            "the Vault entry \"{entry_name}\" has no value for field \"{field}\""
        ));
    }
    if value.chars().any(char::is_control) {
        return Err(format!(
            "the Vault field \"{field}\" on \"{entry_name}\" is not a single-line value"
        ));
    }
    if value.chars().count() > neha::computer::MAX_TYPE_CHARS {
        return Err(format!(
            "the Vault field \"{field}\" on \"{entry_name}\" is too long to type into a screen"
        ));
    }
    Ok(())
}

/// The current projection of one owner's persistent entry, for a fill read.
fn current_owner_vault_value(
    state: StateRef<'_>,
    owner: Id,
    entry_name: &str,
    entry: Id,
) -> Result<Option<VaultValueRef>, String> {
    let state = state
        .read()
        .map_err(|_| "the Space state is locked".to_owned())?;
    Ok(state
        .vault_entry(entry)
        .filter(|view| {
            view.owner == owner && view.name == entry_name && view.ephemeral_run.is_none()
        })
        .map(|view| VaultValueRef {
            entry: view.entry,
            owner: view.owner,
            sealed: view.sealed,
            strict: None,
        }))
}

/// Resolves one field of the owner's own Vault entry for a screen fill.
///
/// Only the signed-in owner's persistent entry named `entry_name` is
/// considered, so no Bot permission is required and a one-off entry never
/// serves a view. A public field resolves from the entry's `values` projection
/// without opening its sealed bytes; a secret field is unsealed in memory,
/// retrying a bounded number of generations when a replacement lands during
/// the read. Payment cards also accept the formatted `"expiry"` field (`MM/YY`)
/// computed from `exp_month` and `exp_year`. Every failure is value-free: it
/// names the entry or field, never a value or ciphertext.
pub async fn resolve_owner_vault_field<S: VaultValueSource + ?Sized>(
    store: &S,
    state: StateRef<'_>,
    sealer: &dyn VaultSealer,
    owner: Id,
    entry_name: &str,
    field: &str,
) -> Result<ResolvedVaultField, String> {
    let (view, field) = {
        let guard = state
            .read()
            .map_err(|_| "the Space state is locked".to_owned())?;
        let Some(view) = guard
            .vault_entries_of(owner)
            .into_iter()
            .rev()
            .find(|entry| entry.name == entry_name && entry.ephemeral_run.is_none())
        else {
            return Err(format!(
                "no Vault entry named \"{entry_name}\" is available to you"
            ));
        };
        if view.template == Some(VaultTemplate::Card) && field == "expiry" {
            let month = view
                .values
                .as_ref()
                .and_then(|values| values.get("exp_month"))
                .and_then(Value::as_i64);
            let year = view
                .values
                .as_ref()
                .and_then(|values| values.get("exp_year"))
                .and_then(Value::as_i64);
            let (Some(month), Some(year)) = (month, year) else {
                return Err(format!(
                    "the Vault entry \"{entry_name}\" has no value for field \"expiry\""
                ));
            };
            let formatted = format!("{month:02}/{:02}", year.rem_euclid(100));
            return Ok(ResolvedVaultField {
                entry: view.entry,
                field: "expiry".to_owned(),
                value: SecretString::from(formatted),
            });
        }
        let schema = view.entry_schema();
        let field = fillable_field(entry_name, schema.as_ref(), field)?;
        (view.clone(), field)
    };
    let field_key = field.key().to_owned();
    let value = match field {
        FillableField::Public { key, field_type } => {
            let Some(value) = view.values.as_ref().and_then(|values| values.get(&key)) else {
                return Err(format!(
                    "the Vault entry \"{entry_name}\" has no value for field \"{key}\""
                ));
            };
            public_field_text(entry_name, &key, field_type, value)?
        }
        FillableField::Secret(key) => {
            let schema = view.entry_schema();
            let selected = VaultValueRef {
                entry: view.entry,
                owner: view.owner,
                sealed: view.sealed,
                strict: None,
            };
            let mut values = store
                .vault_values_for(&[selected.entry])
                .await
                .map_err(|_| {
                    format!("the Vault entry \"{entry_name}\" cannot be read right now")
                })?;
            let plaintext = read_vault_value_bounded(
                store,
                sealer,
                selected,
                &mut values,
                VAULT_DELIVERY_ATTEMPTS,
                |entry| current_owner_vault_value(state, owner, entry_name, entry),
            )
            .await
            .map_err(|_| format!("the Vault entry \"{entry_name}\" cannot be read right now"))?;
            let plaintext = match plaintext {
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
            let Some(mut decoded) = decode_secret_values_clearing(schema.as_ref(), &plaintext)
            else {
                return Err(format!(
                    "the Vault entry \"{entry_name}\" needs attention and cannot be typed"
                ));
            };
            let Some(value) = decoded.remove(&key) else {
                return Err(format!(
                    "the Vault entry \"{entry_name}\" has no value for field \"{key}\""
                ));
            };
            check_fill_text(entry_name, &key, &value)?;
            value
        }
    };
    Ok(ResolvedVaultField {
        entry: view.entry,
        field: field_key,
        value,
    })
}

/// The public metadata of one Vault entry that can back an SSH Computer.
///
/// It names the entry, its owner and sealed generation, and the non-secret
/// endpoint values a planner may read without opening the ciphertext. No
/// secret field ever enters this value.
#[derive(Clone, Debug)]
pub struct SshVaultCredential {
    /// The entry identifier.
    pub entry: Id,
    /// The User whose Vault holds the entry.
    pub owner: Id,
    /// The sealed generation the projection names.
    pub sealed: Option<Id>,
    /// The Run a one-off entry belongs to; `None` for a persistent entry.
    pub ephemeral_run: Option<Id>,
    /// The entry's public host, when it stores one.
    pub host: Option<String>,
    /// The entry's public port, when it stores one.
    pub port: Option<u16>,
    /// The entry's public username, when it stores one.
    pub username: Option<String>,
    /// The schema that shapes the entry's fields.
    pub schema: VaultSchema,
    /// The built-in template that owns the schema, when the entry names one.
    pub template: Option<VaultTemplate>,
}

/// Returns the schema of one Vault entry that can back an SSH Computer.
///
/// A usable credential is a `secret` entry whose resolved schema declares
/// public `host` and `username` text fields and a secret `private_key` or
/// `password` field. A passphrase alone never signs in. A built-in template
/// other than `ssh` is refused even when its fields happen to overlap, so a
/// database login is not mistaken for an SSH Computer.
fn ssh_credential_schema(
    name: &str,
    kind: VaultKind,
    template: Option<VaultTemplate>,
    schema: Option<VaultSchema>,
) -> Result<VaultSchema, String> {
    if kind != VaultKind::Secret {
        return Err(format!("the Vault entry \"{name}\" is not a secret entry"));
    }
    if !matches!(
        template,
        Some(VaultTemplate::Ssh | VaultTemplate::Custom) | None
    ) {
        return Err(format!(
            "the Vault entry \"{name}\" is not an SSH credential"
        ));
    }
    let Some(schema) = schema else {
        return Err(format!(
            "the Vault entry \"{name}\" is not an SSH credential: it has no SSH schema"
        ));
    };
    let public_text = |key: &str| {
        schema
            .field(key)
            .is_some_and(|field| !field.secret && field.field_type == VaultFieldType::String)
    };
    if !public_text("host") {
        return Err(format!(
            "the Vault entry \"{name}\" is not an SSH credential: its schema needs a public host field"
        ));
    }
    if !public_text("username") {
        return Err(format!(
            "the Vault entry \"{name}\" is not an SSH credential: its schema needs a public username field"
        ));
    }
    let secret = |key: &str| {
        schema
            .field(key)
            .is_some_and(|field| field.secret && field.field_type == VaultFieldType::String)
    };
    if !secret("private_key") && !secret("password") {
        return Err(format!(
            "the Vault entry \"{name}\" is not an SSH credential: its schema needs a secret private_key or password field"
        ));
    }
    Ok(schema)
}

/// Reads one public text value from an SSH entry's non-secret values.
fn ssh_public_text(
    name: &str,
    values: Option<&std::collections::BTreeMap<String, serde_json::Value>>,
    key: &str,
) -> Result<Option<String>, String> {
    let Some(value) = values.and_then(|values| values.get(key)) else {
        return Ok(None);
    };
    if value.is_null() {
        return Ok(None);
    }
    let Some(text) = value.as_str() else {
        return Err(format!(
            "the Vault entry \"{name}\" has an invalid \"{key}\" value"
        ));
    };
    let text = text.trim();
    Ok((!text.is_empty()).then(|| text.to_owned()))
}

/// Reads the public port an SSH entry stores, if any.
///
/// A missing port is `None`: the caller decides whether to default to 22 or to
/// use an explicit port. A stored port must fit `u16` and be non-zero.
fn ssh_public_port(
    name: &str,
    values: Option<&std::collections::BTreeMap<String, serde_json::Value>>,
) -> Result<Option<u16>, String> {
    let Some(value) = values.and_then(|values| values.get("port")) else {
        return Ok(None);
    };
    if value.is_null() {
        return Ok(None);
    }
    let port = value
        .as_u64()
        .and_then(|port| u16::try_from(port).ok())
        .filter(|port| *port != 0)
        .ok_or_else(|| {
            format!(
                "the Vault entry \"{name}\" has an invalid \"port\" value; it must be between 1 and 65535"
            )
        })?;
    Ok(Some(port))
}

/// Reads one Run-usable Vault entry's SSH metadata without opening its ciphertext.
///
/// Resolves the newest entry named `name` for `(owner, bot, Some(run))`, so a
/// one-off entry shadows a persistent entry of the same name. The entry must
/// be a `secret` with an SSH-shaped schema; the returned endpoint values are
/// the non-secret public values a planner can compare with explicit arguments.
/// This function never reads the sealed row or decrypts a secret field.
pub fn usable_ssh_credential(
    state: StateRef<'_>,
    owner: Id,
    bot: Id,
    run: Id,
    name: &str,
) -> Result<SshVaultCredential, String> {
    let state = state
        .read()
        .map_err(|_| "the Space state is locked".to_owned())?;
    let Some(view) = state
        .usable_vault_entries(owner, bot, Some(run))
        .into_iter()
        .rev()
        .find(|entry| entry.name == name)
    else {
        return Err(format!(
            "no Vault entry named \"{name}\" is available to you"
        ));
    };
    let schema = ssh_credential_schema(&view.name, view.kind, view.template, view.entry_schema())?;
    let host = ssh_public_text(&view.name, view.values.as_ref(), "host")?;
    let port = ssh_public_port(&view.name, view.values.as_ref())?;
    let username = ssh_public_text(&view.name, view.values.as_ref(), "username")?;
    Ok(SshVaultCredential {
        entry: view.entry,
        owner: view.owner,
        sealed: view.sealed,
        ephemeral_run: view.ephemeral_run,
        host,
        port,
        username,
        schema,
        template: view.template,
    })
}

/// Opens one Vault entry's SSH authentication material for one Run.
///
/// The entry is re-read from the live projection, so a removed, revoked, or
/// no-longer-SSH entry is refused with a value-free error. The sealed row is
/// opened only when it still names the projected owner and generation, and the
/// decoded secret fields must be the fields the entry's schema declares.
/// Private key bytes are preserved exactly; an empty passphrase or password is
/// treated as absent. The credential is validated before it is returned, and
/// it is never repeated in an error.
#[allow(clippy::too_many_arguments)]
pub async fn ssh_auth_from_credential<S: VaultValueSource + ?Sized>(
    store: &S,
    state: StateRef<'_>,
    sealer: &dyn VaultSealer,
    validator: &dyn SshKeyValidator,
    owner: Id,
    bot: Id,
    run: Id,
    entry: Id,
) -> Result<SshAuthInput, String> {
    let (name, entry_owner, schema, sealed) = {
        let state = state
            .read()
            .map_err(|_| "the Space state is locked".to_owned())?;
        let Some(view) = state
            .usable_vault_entries(owner, bot, Some(run))
            .into_iter()
            .find(|view| view.entry == entry)
        else {
            return Err(format!(
                "the Vault entry {entry} is no longer available to this Run"
            ));
        };
        let schema =
            ssh_credential_schema(&view.name, view.kind, view.template, view.entry_schema())?;
        (view.name.clone(), view.owner, schema, view.sealed)
    };
    let rows = store
        .vault_values_for(&[entry])
        .await
        .map_err(|_| format!("the Vault entry \"{name}\" cannot be read right now"))?;
    let plaintext: SecretString =
        open_stored_vault_value(sealer, entry, entry_owner, sealed, &rows).map_err(|_| {
            format!("the Vault entry \"{name}\" needs attention and cannot be opened")
        })?;
    let Some(decoded) =
        decode_secret_values_clearing(Some(&schema), &plaintext).filter(|decoded| {
            decoded
                .keys()
                .all(|key| schema.field(key).is_some_and(|field| field.secret))
        })
    else {
        return Err(format!(
            "the Vault entry \"{name}\" needs attention and cannot be decoded"
        ));
    };
    let secret = |key: &str| {
        schema
            .field(key)
            .filter(|field| field.secret)
            .and_then(|_| decoded.get(key))
            .filter(|value| !value.as_str().is_empty())
            .map(|value| value.as_str().to_owned())
    };
    let auth = if let Some(private_key) = secret("private_key") {
        SshAuthInput::PrivateKey {
            private_key,
            passphrase: secret("passphrase"),
        }
    } else if let Some(password) = secret("password") {
        SshAuthInput::Password { password }
    } else {
        return Err(format!(
            "the Vault entry \"{name}\" has no SSH private key or password"
        ));
    };
    validator.validate(&auth).map_err(|reason| {
        format!("the Vault entry \"{name}\" cannot sign in over SSH: {reason}")
    })?;
    Ok(auth)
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
pub async fn secret_environment<S: VaultValueSource + ?Sized>(
    store: &S,
    state: StateRef<'_>,
    sealer: &dyn VaultSealer,
    owner: Id,
    bot: Id,
    run: Option<Id>,
) -> Result<(Vec<SecretEnv>, Vec<UnreadableSecret>), String> {
    let entries: Vec<_> = vault_secret_entries(state, owner, bot, run)?
        .into_iter()
        .filter(|(_, view)| view.allows_shell_delivery())
        .collect();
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
            sealer,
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
                let Some(fields) = decode_secret_values_clearing(schema.as_ref(), &plaintext)
                else {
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
                    if value.as_str().is_empty() {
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

/// Resolves both shell/script delivery and full output-redaction values in one
/// batch store query.
///
/// Entries excluded from shell delivery (such as payment cards) never enter
/// `environment`, `secret_files`, or shell-delivery `entries`, while their
/// secret fields still enter `values` (and `unreadable` when corrupt) so every
/// shell, web, MCP, subagent, and reasoning output redacts them.
#[allow(clippy::too_many_arguments)]
pub async fn secret_action_selection<S: VaultValueSource + ?Sized>(
    store: &S,
    state: StateRef<'_>,
    sealer: &dyn VaultSealer,
    owner: Id,
    bot: Id,
    run: Option<Id>,
) -> Result<VaultSelection, String> {
    let entries = vault_secret_entries(state, owner, bot, run)?;
    let ids: Vec<Id> = entries.iter().map(|(selected, _)| selected.entry).collect();
    let mut values = store
        .vault_values_for(&ids)
        .await
        .map_err(|error| format!("cannot read the Vault entries: {error}"))?;
    let mut selection = VaultSelection::default();
    for (selected, view) in entries {
        let name = view.name.clone();
        let schema = view.entry_schema();
        let shell_deliverable = view.allows_shell_delivery();
        let variables = if shell_deliverable {
            match entry_variables(&name, schema.as_ref()) {
                Ok(variables) => Some(variables),
                Err(_) => {
                    tracing::warn!(
                        target: "neha::vault",
                        event = "vault.fail",
                        entry = %selected.entry,
                        name = %name,
                        "cannot derive a Vault entry's delivery variables; leaving it out of the delivery"
                    );
                    continue;
                }
            }
        } else {
            None
        };
        match read_selected_vault_value(
            store,
            state,
            sealer,
            owner,
            bot,
            run,
            selected,
            &mut values,
        )
        .await?
        {
            VaultRead::Value(plaintext) => {
                if let Some(variables) = variables {
                    let Some(fields) = decode_secret_values_clearing(schema.as_ref(), &plaintext)
                    else {
                        tracing::warn!(
                            target: "neha::vault",
                            event = "vault.fail",
                            entry = %selected.entry,
                            name = %name,
                            "cannot decode a Vault entry's sealed values; leaving it out of the delivery"
                        );
                        selection.unreadable.push(UnreadableSecret {
                            entry: selected.entry,
                            name,
                            sealed: selected.sealed,
                        });
                        continue;
                    };
                    for variable in variables {
                        let Some(value) = fields.get(&variable.field) else {
                            continue;
                        };
                        if value.as_str().is_empty() {
                            continue;
                        }
                        selection.values.push(value.clone());
                        if variable.file {
                            selection
                                .secret_files
                                .push((variable.variable, value.clone()));
                        } else {
                            selection
                                .environment
                                .push((variable.variable, value.clone()));
                        }
                    }
                    selection.entries.push(selected.entry);
                } else {
                    let Some(fields) = scrub_field_values(schema.as_ref(), &plaintext) else {
                        tracing::warn!(
                            target: "neha::vault",
                            event = "vault.fail",
                            entry = %selected.entry,
                            name = %name,
                            "cannot decode a Vault entry's sealed values; leaving it out of the scrubber"
                        );
                        selection.unreadable.push(UnreadableSecret {
                            entry: selected.entry,
                            name,
                            sealed: selected.sealed,
                        });
                        continue;
                    };
                    selection.values.extend(fields);
                }
            }
            VaultRead::Unreadable(sealed) => {
                tracing::warn!(
                    target: "neha::vault",
                    event = "vault.fail",
                    entry = %selected.entry,
                    name = %name,
                    "cannot read a Vault entry; leaving it out of the selection"
                );
                selection.unreadable.push(UnreadableSecret {
                    entry: selected.entry,
                    name,
                    sealed,
                });
            }
            VaultRead::Unavailable => {}
        }
    }
    Ok(selection)
}

/// Resolves only the Vault values and audit entries a scrubber needs, without
/// building or holding shell environment and secret-file deliveries.
///
/// Actions that never hand Vault values to a shell or script (File, Screen,
/// browser, and app actions) use this selection: the unsealed values still
/// clear on drop, the audit entries and unreadable-entry set match
/// [`secret_environment`], and no delivery variables or file contents are
/// materialized.
#[allow(clippy::too_many_arguments)]
pub async fn secret_scrubber_selection<S: VaultValueSource + ?Sized>(
    store: &S,
    state: StateRef<'_>,
    sealer: &dyn VaultSealer,
    owner: Id,
    bot: Id,
    run: Option<Id>,
) -> Result<VaultSelection, String> {
    let entries = vault_secret_entries(state, owner, bot, run)?;
    let ids: Vec<Id> = entries.iter().map(|(selected, _)| selected.entry).collect();
    let mut values = store
        .vault_values_for(&ids)
        .await
        .map_err(|error| format!("cannot read the Vault entries: {error}"))?;
    let mut selection = VaultSelection::default();
    for (selected, view) in entries {
        let name = view.name.clone();
        let schema = view.entry_schema();
        match read_selected_vault_value(
            store,
            state,
            sealer,
            owner,
            bot,
            run,
            selected,
            &mut values,
        )
        .await?
        {
            VaultRead::Value(plaintext) => {
                let Some(fields) = scrub_field_values(schema.as_ref(), &plaintext) else {
                    tracing::warn!(
                        target: "neha::vault",
                        event = "vault.fail",
                        entry = %selected.entry,
                        name = %name,
                        "cannot decode a Vault entry's sealed values; leaving it out of the scrubber"
                    );
                    selection.unreadable.push(UnreadableSecret {
                        entry: selected.entry,
                        name,
                        sealed: selected.sealed,
                    });
                    continue;
                };
                selection.values.extend(fields);
                selection.entries.push(selected.entry);
            }
            VaultRead::Unreadable(sealed) => {
                tracing::warn!(
                    target: "neha::vault",
                    event = "vault.fail",
                    entry = %selected.entry,
                    name = %name,
                    "cannot read a Vault entry; leaving it out of the scrubber"
                );
                selection.unreadable.push(UnreadableSecret {
                    entry: selected.entry,
                    name,
                    sealed,
                });
            }
            VaultRead::Unavailable => {}
        }
    }
    Ok(selection)
}

/// The Vault entries one Bot may use for one User, with their current projection.
///
/// Only entries of kind `secret` have an exit in this build. The list is read
/// from the record now, so an entry the User removed while the run works is
/// already gone.
fn vault_secret_entries(
    state: StateRef<'_>,
    owner: Id,
    bot: Id,
    run: Option<Id>,
) -> Result<Vec<(VaultValueRef, VaultView)>, String> {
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

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, HashMap};
    use std::sync::Arc;

    use futures_util::future::BoxFuture;
    use neha::record::{Author, Event, EventKind};
    use neha::seq::Seq;
    use neha::time::Timestamp;
    use neha::vault::{VaultFieldSpec, VaultTemplate};
    use neha_record::state::{FatalHandlers, SharedState, State, apply_event};
    use neha_record::store::{StoreError, StoredVaultValue};
    use serde_json::json;

    use super::*;

    /// The Vault's narrow read port over an in-memory row map.
    struct MemoryVaultValues {
        rows: HashMap<Id, StoredVaultValue>,
    }

    impl VaultValueSource for MemoryVaultValues {
        fn vault_values_for<'a>(
            &'a self,
            entries: &'a [Id],
        ) -> BoxFuture<'a, Result<HashMap<Id, StoredVaultValue>, StoreError>> {
            let rows = entries
                .iter()
                .filter_map(|entry| self.rows.get(entry).map(|row| (*entry, row.clone())))
                .collect();
            Box::pin(async move { Ok(rows) })
        }
    }

    /// Reads the fixture's raw plaintext bytes as its "ciphertext".
    struct PlaintextSealer;

    impl VaultSealer for PlaintextSealer {
        fn open_vault_value(
            &self,
            _entry: Id,
            _owner: Id,
            _sealed: Id,
            ciphertext: &[u8],
        ) -> Result<SecretString, VaultOpenError> {
            String::from_utf8(ciphertext.to_vec())
                .map(SecretString::from)
                .map_err(|_| VaultOpenError::Unreadable)
        }
    }

    /// One owner's projected Vault beside its in-memory sealed rows.
    struct VaultFixture {
        state: SharedState,
        store: MemoryVaultValues,
        owner: Id,
        seq: i64,
    }

    impl VaultFixture {
        /// Builds an empty record with one signed-in owner.
        fn new() -> Self {
            let owner = Id::new();
            let mut fixture = Self {
                state: SharedState::new(State::default(), Arc::new(FatalHandlers::default())),
                store: MemoryVaultValues {
                    rows: HashMap::new(),
                },
                owner,
                seq: 0,
            };
            fixture.apply(
                EventKind::UserJoined,
                1,
                Author::User(owner),
                None,
                json!({"display_name": "Ada", "is_admin": true}),
            );
            fixture
        }

        fn apply(
            &mut self,
            kind: EventKind,
            version: u16,
            author: Author,
            acting: Option<Id>,
            data: Value,
        ) {
            self.seq += 1;
            let event = Event {
                seq: Seq::from_i64(self.seq).expect("a positive sequence"),
                kind,
                version,
                at: Timestamp::from_microseconds(0).expect("a valid timestamp"),
                author,
                acting,
                command: None,
                data,
            };
            apply_event::<State, neha_record::state::ColdStore>(
                &mut self.state.write().unwrap(),
                &mut neha_record::state::ColdStore::complete(),
                &event,
            )
            .expect("the fixture event is valid");
        }

        /// Records one owner's Vault entry with the exact sealed plaintext given.
        #[allow(clippy::too_many_arguments)]
        fn record_entry(
            &mut self,
            name: &str,
            template: Option<VaultTemplate>,
            schema: Option<&VaultSchema>,
            values: Option<Value>,
            plaintext: &str,
        ) -> Id {
            let entry = Id::new();
            let sealed = Id::new();
            let structured = template.is_some() || schema.is_some();
            let mut data = json!({
                "entry": entry,
                "owner": self.owner,
                "kind": "secret",
                "name": name,
                "label": name,
                "hint": "Test entry",
                "bots": "all",
                "request": null,
                "replaced": null,
                "sealed": sealed,
            });
            if let Some(template) = template {
                data["template"] = json!(template);
            }
            if let Some(schema) = schema {
                data["schema"] = json!(schema);
            }
            if let Some(values) = values {
                data["values"] = values;
            }
            self.apply(
                EventKind::VaultSaved,
                if structured { 2 } else { 1 },
                Author::User(self.owner),
                Some(self.owner),
                data,
            );
            self.store.rows.insert(
                entry,
                StoredVaultValue {
                    owner: self.owner,
                    sealed,
                    ciphertext: plaintext.as_bytes().to_vec(),
                },
            );
            entry
        }

        async fn resolve(
            &self,
            owner: Id,
            entry: &str,
            field: &str,
        ) -> Result<ResolvedVaultField, String> {
            resolve_owner_vault_field(
                &self.store,
                &self.state,
                &PlaintextSealer,
                owner,
                entry,
                field,
            )
            .await
        }
    }

    fn sealed_json(fields: &[(&str, &str)]) -> String {
        serde_json::to_string(
            &fields
                .iter()
                .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
                .collect::<BTreeMap<_, _>>(),
        )
        .unwrap()
    }

    #[test]
    fn a_selected_row_opens_only_for_its_owner_and_generation() {
        use zeroize::{Zeroize, ZeroizeOnDrop};

        fn clearing<T: Zeroize + ZeroizeOnDrop>() {}
        clearing::<SecretString>();
        assert!(
            std::mem::needs_drop::<neha::surface::SshAuthInput>(),
            "SSH credentials clear their string fields on drop"
        );
        let entry = Id::new();
        let owner = Id::new();
        let sealed = Id::new();
        let rows = HashMap::from([(
            entry,
            StoredVaultValue {
                owner,
                sealed,
                ciphertext: b"plain".to_vec(),
            },
        )]);

        let opened: SecretString =
            open_stored_vault_value(&PlaintextSealer, entry, owner, Some(sealed), &rows).unwrap();
        assert_eq!(opened, "plain");
        assert_eq!(
            open_stored_vault_value(&PlaintextSealer, entry, Id::new(), Some(sealed), &rows),
            Err(VaultOpenError::Mismatch)
        );
        assert_eq!(
            open_stored_vault_value(&PlaintextSealer, entry, owner, Some(Id::new()), &rows),
            Err(VaultOpenError::Mismatch)
        );
        assert_eq!(
            open_stored_vault_value(&PlaintextSealer, entry, owner, None, &rows),
            Err(VaultOpenError::Mismatch)
        );
        assert_eq!(
            open_stored_vault_value(
                &PlaintextSealer,
                entry,
                owner,
                Some(sealed),
                &HashMap::from([(
                    entry,
                    StoredVaultValue {
                        owner,
                        sealed,
                        ciphertext: vec![0xff],
                    },
                )])
            ),
            Err(VaultOpenError::Unreadable)
        );
    }

    #[tokio::test]
    async fn an_owner_fill_resolves_only_the_owners_own_eligible_fields() {
        use zeroize::Zeroize as _;

        let mut fixture = VaultFixture::new();
        let owner = fixture.owner;
        let secret = "Unit-Pass-321!";
        let entry = fixture.record_entry(
            "bank",
            Some(VaultTemplate::Login),
            None,
            Some(json!({
                "url": "https://bank.example.test",
                "username": "ada@example.test",
            })),
            &sealed_json(&[("password", secret)]),
        );

        let mut resolved = fixture.resolve(owner, "bank", "password").await.unwrap();
        assert_eq!(resolved.entry, entry);
        assert_eq!(resolved.field, "password");
        assert_eq!(resolved.value.as_str(), secret);
        assert!(
            !format!("{resolved:?}").contains(secret),
            "the resolver result redacts its value: {resolved:?}"
        );
        assert_eq!(resolved.value.as_str(), secret);
        resolved.value.zeroize();
        assert!(
            resolved.value.as_str().is_empty(),
            "the resolved secret clears in place"
        );

        // The public field comes from the projection.
        let public = fixture.resolve(owner, "bank", "username").await.unwrap();
        assert_eq!(public.value.as_str(), "ada@example.test");

        // Another owner cannot reach the entry, and an unknown field is not
        // resolved.
        assert!(
            fixture
                .resolve(Id::new(), "bank", "password")
                .await
                .is_err()
        );
        assert!(fixture.resolve(owner, "bank", "missing").await.is_err());
    }

    #[tokio::test]
    async fn an_empty_sealed_field_is_refused() {
        let mut fixture = VaultFixture::new();
        let owner = fixture.owner;
        let schema = VaultSchema::new(
            vec![VaultFieldSpec::secret_text("password", "Password")],
            vec!["password".to_owned()],
        );
        fixture.record_entry(
            "empty",
            Some(VaultTemplate::Custom),
            Some(&schema),
            Some(json!({})),
            &sealed_json(&[("password", "")]),
        );

        let refused = fixture.resolve(owner, "empty", "password").await;
        assert!(refused.is_err(), "an empty sealed value is not typed");
    }

    #[tokio::test]
    async fn number_fields_fill_as_text_and_a_boolean_is_refused() {
        let mut fixture = VaultFixture::new();
        let owner = fixture.owner;
        let schema = VaultSchema::new(
            vec![
                VaultFieldSpec::integer("port", "Port"),
                VaultFieldSpec {
                    field_type: VaultFieldType::Number,
                    ..VaultFieldSpec::text("ratio", "Ratio")
                },
                VaultFieldSpec {
                    field_type: VaultFieldType::Boolean,
                    ..VaultFieldSpec::text("enabled", "Enabled")
                },
                VaultFieldSpec::secret_text("password", "Password"),
            ],
            vec!["password".to_owned()],
        );
        fixture.record_entry(
            "shape",
            Some(VaultTemplate::Custom),
            Some(&schema),
            Some(json!({"port": 22, "ratio": 1.5, "enabled": true})),
            &sealed_json(&[("password", "Shape-Pass-654!")]),
        );

        assert_eq!(
            fixture
                .resolve(owner, "shape", "port")
                .await
                .unwrap()
                .value
                .as_str(),
            "22"
        );
        assert_eq!(
            fixture
                .resolve(owner, "shape", "ratio")
                .await
                .unwrap()
                .value
                .as_str(),
            "1.5"
        );
        assert!(
            fixture.resolve(owner, "shape", "enabled").await.is_err(),
            "a boolean is not typed into a screen"
        );
        assert_eq!(
            fixture
                .resolve(owner, "shape", "password")
                .await
                .unwrap()
                .value
                .as_str(),
            "Shape-Pass-654!"
        );
    }

    #[tokio::test]
    async fn resolve_secret_field_returns_a_clearing_owner_and_refuses_value_free() {
        use zeroize::Zeroize as _;

        let mut fixture = VaultFixture::new();
        let owner = fixture.owner;
        fixture.record_entry("bank", None, None, None, "Secret-Pass-1");
        let mut resolved = resolve_secret_field(
            &fixture.store,
            &fixture.state,
            &PlaintextSealer,
            SecretFieldTarget {
                owner,
                bot: Id::new(),
                run: Id::new(),
                entry_name: "bank",
                field: None,
            },
        )
        .await
        .expect("the legacy entry resolves");
        assert_eq!(resolved.value.as_str(), "Secret-Pass-1");
        assert!(!format!("{resolved:?}").contains("Secret-Pass-1"));
        resolved.value.zeroize();
        assert!(resolved.value.as_str().is_empty());
        let refused = resolve_secret_field(
            &fixture.store,
            &fixture.state,
            &PlaintextSealer,
            SecretFieldTarget {
                owner,
                bot: Id::new(),
                run: Id::new(),
                entry_name: "bank",
                field: Some("missing"),
            },
        )
        .await
        .expect_err("an unknown field is refused");
        assert!(!refused.contains("Secret-Pass-1"), "{refused}");
    }

    #[tokio::test]
    async fn ssh_credential_decode_returns_a_clearing_wire_credential() {
        struct AcceptingValidator;
        impl SshKeyValidator for AcceptingValidator {
            fn validate(&self, _auth: &SshAuthInput) -> Result<(), String> {
                Ok(())
            }
        }

        let mut fixture = VaultFixture::new();
        let owner = fixture.owner;
        let entry = fixture.record_entry(
            "ssh",
            Some(VaultTemplate::Ssh),
            None,
            Some(json!({"host": "build.example.test", "username": "deploy"})),
            &sealed_json(&[("password", "ssh-secret-pass")]),
        );
        let auth = ssh_auth_from_credential(
            &fixture.store,
            &fixture.state,
            &PlaintextSealer,
            &AcceptingValidator,
            owner,
            Id::new(),
            Id::new(),
            entry,
        )
        .await
        .expect("the SSH credential resolves");
        assert_eq!(
            auth,
            SshAuthInput::Password {
                password: "ssh-secret-pass".to_owned(),
            }
        );
        assert!(
            !format!("{auth:?}").contains("ssh-secret-pass"),
            "the decoded credential redacts its secret"
        );
        assert!(
            std::mem::needs_drop::<SshAuthInput>(),
            "the decoded credential clears its strings on drop"
        );
    }

    #[test]
    fn clearing_decoder_keeps_decoded_secret_fields_in_clearing_owners() {
        use neha::vault::{SecretString, decode_secret_values_clearing};
        use zeroize::{Zeroize, ZeroizeOnDrop};

        fn clearing<T: Zeroize + ZeroizeOnDrop>() {}
        clearing::<SecretString>();

        let schema = VaultSchema::new(
            vec![VaultFieldSpec::secret_text("password", "Password")],
            vec!["password".to_owned()],
        );
        let mut fields = decode_secret_values_clearing(
            Some(&schema),
            r#"{"password":"decoded-secret","other":"other-secret"}"#,
        )
        .expect("the payload decodes");
        let mut password = fields.remove("password").expect("password field");
        assert_eq!(password.as_str(), "decoded-secret");
        password.zeroize();
        assert!(password.as_str().is_empty());
        let other: &SecretString = &fields["other"];
        assert_eq!(other.as_str(), "other-secret");
        assert!(decode_secret_values_clearing(Some(&schema), "not-json").is_none());
        let selection = VaultSelection {
            values: vec![SecretString::from("selection-secret")],
            ..VaultSelection::default()
        };
        let values: &[SecretString] = &selection.values;
        assert_eq!(values[0].as_str(), "selection-secret");
    }

    #[tokio::test]
    async fn payment_cards_never_enter_shell_env_but_are_scrubbed_and_fill_expiry() {
        let mut fixture = VaultFixture::new();
        let owner = fixture.owner;
        let bot = Id::new();
        let _card = fixture.record_entry(
            "travel-card",
            Some(VaultTemplate::Card),
            None,
            Some(json!({
                "exp_month": 8,
                "exp_year": 2028,
                "brand": "Visa",
                "last4": "4242",
            })),
            &sealed_json(&[("card_number", "4242424242424242"), ("cvv", "987")]),
        );

        let (env, unreadable) = secret_environment(
            &fixture.store,
            &fixture.state,
            &PlaintextSealer,
            owner,
            bot,
            None,
        )
        .await
        .unwrap();
        assert!(env.is_empty(), "payment cards must never enter shell env");
        assert!(unreadable.is_empty());

        let scrubbed = secret_scrubber_selection(
            &fixture.store,
            &fixture.state,
            &PlaintextSealer,
            owner,
            bot,
            None,
        )
        .await
        .unwrap();
        let scrub_values: Vec<&str> = scrubbed.values.iter().map(SecretString::as_str).collect();
        assert!(scrub_values.contains(&"4242424242424242"));
        assert!(scrub_values.contains(&"987"));

        // Combined action selection excludes payment cards from shell env/files/audit
        // while keeping card secrets in `values` so shell, web, MCP, and reasoning scrub them.
        let action = secret_action_selection(
            &fixture.store,
            &fixture.state,
            &PlaintextSealer,
            owner,
            bot,
            None,
        )
        .await
        .unwrap();
        assert!(action.environment.is_empty());
        assert!(action.secret_files.is_empty());
        assert!(action.entries.is_empty());
        let action_scrub: Vec<&str> = action.values.iter().map(SecretString::as_str).collect();
        assert!(action_scrub.contains(&"4242424242424242"));
        assert!(action_scrub.contains(&"987"));

        let expiry = resolve_owner_vault_field(
            &fixture.store,
            &fixture.state,
            &PlaintextSealer,
            owner,
            "travel-card",
            "expiry",
        )
        .await
        .unwrap();
        assert_eq!(expiry.value.as_str(), "08/28");
        let pan = resolve_owner_vault_field(
            &fixture.store,
            &fixture.state,
            &PlaintextSealer,
            owner,
            "travel-card",
            "card_number",
        )
        .await
        .unwrap();
        assert_eq!(pan.value.as_str(), "4242424242424242");
    }
}
