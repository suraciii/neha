//! How Vault entries, requests, and audit events project what a User may use.
//!
//! The record never holds a Vault value. It holds the entry's metadata, the
//! request a Bot made for it, the User's answer, and which Computer may have
//! seen a value. This family keeps those views and the Run state a request or
//! answer changes; the sealed bytes stay in the Space's secret store.

use neha::id::Id;
use neha::record::{
    Author, CredentialExpired, Event, VaultAnswered, VaultDeclined, VaultRemoved,
    VaultRequestGranted, VaultRequested, VaultSaved, VaultUpdated, VaultUsed,
};

use neha::time::Timestamp;
use neha::vault::{
    VaultBots, VaultSchema, VaultTemplate, VaultVariable, check_bots, entry_variables,
};

use super::waits::{self, WaitTransition};
use super::{
    ColdAccess, RunStatus, State, StateAccess, StateCollections, VaultRequestView, VaultView,
    optional, present, required, required_run, run_at, run_mut_at,
};

/// Records a Bot's request and parks its Run until the User answers.
pub(super) fn apply_requested<S, C>(
    state: &mut S,
    cold: &mut C,
    event: &Event,
    data: VaultRequested,
) -> Result<(), String>
where
    S: StateAccess,
    C: ColdAccess,
{
    let run = required_run(
        state,
        cold,
        data.run,
        "a Vault request must belong to an existing run",
    )?;
    if !waits::can_enter_request_status(run.status) {
        return Err("a Vault request belongs to a working run".to_owned());
    }
    if data.bot != run.bot || data.chat != run.chat || data.acting != run.acting {
        return Err("a Vault request must name its run's Bot, Chat, and User".to_owned());
    }
    if !matches!(event.author, Author::Bot(author) if author == run.bot) {
        return Err("a Vault request is written by the run's Bot".to_owned());
    }
    if event.acting != Some(run.acting) {
        return Err("a Vault request names the User the Bot acts for".to_owned());
    }
    if present(cold.vault_request(&data.request))? {
        return Err("a Vault request is recorded once".to_owned());
    }
    // The name identifies an entry to its owner: a request either adds a new
    // name, names the entry it replaces, or asks for an entry the owner already
    // holds (to reuse it or to save a one-off entry beside it).
    match (
        state.vault_entry_named(data.acting, &data.name),
        data.replace,
    ) {
        (Some(existing), Some(replaced)) if existing.entry != replaced => {
            return Err("a Vault request may replace only the entry it names".to_owned());
        }
        (None, Some(_)) => {
            return Err("a Vault request replaces an entry its owner holds".to_owned());
        }
        _ => {}
    }
    let run = run_mut_at(
        state,
        cold,
        data.run,
        "a Vault request must belong to an existing run",
    )?;
    waits::transition(
        run,
        WaitTransition::EnterVaultRequest {
            request: data.request,
            step: data.step,
            call: data.call.clone(),
        },
    )?;
    cold.insert_vault_request(
        data.request,
        VaultRequestView {
            request: data.request,
            run: data.run,
            chat: data.chat,
            bot: data.bot,
            acting: data.acting,
            step: data.step,
            index: data.index,
            call: data.call,
            kind: data.kind,
            name: data.name,
            label: data.label,
            purpose: data.purpose,
            replace: data.replace,
            template: data.template,
            schema: data.schema,
            defaults: data.defaults,
            ephemeral_only: data.ephemeral_only,
            granted_entry: None,
            granted_persistent: false,
            saved: false,
            declined: false,
            expired: false,
            answered: false,
            expires_at: data.expires_at,
            seq: event.seq,
        },
    );
    state.follow_run(data.run)?;
    Ok(())
}

/// Saves an entry's metadata and resumes the Run that asked for it.
pub(super) fn apply_saved<S, C>(
    state: &mut S,
    cold: &mut C,
    event: &Event,
    data: VaultSaved,
) -> Result<(), String>
where
    S: StateAccess,
    C: ColdAccess,
{
    if state.user(&data.owner).is_none() {
        return Err("a Vault entry must belong to an existing User".to_owned());
    }
    if state.vault_entry(&data.entry).is_some() {
        return Err("a Vault entry is recorded once".to_owned());
    }
    let request = match data.request {
        Some(request) => {
            let view = required(
                cold.vault_request(&request),
                "a Vault save must answer a recorded request",
            )?;
            if view.saved || view.declined || view.expired || view.granted_entry.is_some() {
                return Err("a Vault request is answered once".to_owned());
            }
            if view.acting != data.owner {
                return Err("a Vault save answers its own User's request".to_owned());
            }
            if view.kind != data.kind || view.name != data.name {
                return Err("a Vault save keeps the entry its request asked for".to_owned());
            }
            if view.ephemeral_only && data.ephemeral_run.is_none() {
                return Err(
                    "an ephemeral-only Vault request must be answered with a one-off entry"
                        .to_owned(),
                );
            }
            let run = required_run(
                state,
                cold,
                view.run,
                "a Vault request must belong to an existing run",
            )?;
            if run.acting != data.owner {
                return Err("a Vault save names the request's User".to_owned());
            }
            Some(view.clone())
        }
        None => None,
    };
    match data.replaced {
        Some(replaced) => {
            let Some(request) = &request else {
                return Err("a Vault replacement names the request it answers".to_owned());
            };
            if request.replace != Some(replaced) {
                return Err("a Vault save replaces the entry its request named".to_owned());
            }
            let replaced = state
                .vault_entry(&replaced)
                .ok_or("a replaced Vault entry must exist")?;
            if replaced.owner != data.owner {
                return Err("a replaced Vault entry belongs to the same User".to_owned());
            }
        }
        None => {
            // A one-off entry is limited to its Run, so it may repeat the name
            // of an entry the owner already holds without shadowing it; a
            // persistent entry may not.
            if data.ephemeral_run.is_none()
                && state.vault_entry_named(data.owner, &data.name).is_some()
            {
                return Err("one User records one Vault entry under each name".to_owned());
            }
        }
    }
    // Every check ran before anything changed.
    if let Some(replaced) = data.replaced {
        state.retain_vault(|entry| entry.entry != replaced);
        // The replaced entry is gone, and its use goes with it: the
        // replacement entry starts with no last use until a Bot uses it.
        state.remove_vault_last_use(&replaced);
    }
    state.push_vault_entry(VaultView {
        entry: data.entry,
        owner: data.owner,
        kind: data.kind,
        name: data.name,
        label: data.label,
        hint: data.hint,
        bots: data.bots,
        template: data.template,
        schema: data.schema,
        values: data.values,
        ephemeral_run: data.ephemeral_run,
        sealed: data.sealed,
        seq: event.seq,
    });
    if let Some(request) = request {
        if let Some(view) = optional(cold.vault_request_mut(&request.request))? {
            view.saved = true;
        }
        if run_at(state, cold, request.run)?.is_some() {
            let run = run_mut_at(
                state,
                cold,
                request.run,
                "a Vault request must belong to an existing run",
            )?;
            waits::transition(run, WaitTransition::SaveVault(request.request))?;
        }
        state.follow_run(request.run)?;
    }
    Ok(())
}

/// Grants an entry the User already holds to the request it answers.
///
/// A persistent grant joins the Bot to the entry's `bots`; a one-off grant
/// admits the entry only while the run works. Either way the request is
/// fulfilled and the Run resumes like a save.
pub(super) fn apply_request_granted<S, C>(
    state: &mut S,
    cold: &mut C,
    event: &Event,
    data: VaultRequestGranted,
) -> Result<(), String>
where
    S: StateAccess,
    C: ColdAccess,
{
    let view = required(
        cold.vault_request(&data.request),
        "a Vault grant must answer a recorded request",
    )?
    .clone();
    if view.saved || view.declined || view.expired || view.granted_entry.is_some() {
        return Err("a Vault request is answered once".to_owned());
    }
    if view.ephemeral_only {
        return Err(
            "an ephemeral-only Vault request cannot be answered with a saved entry".to_owned(),
        );
    }
    if view.run != data.run || view.bot != data.bot {
        return Err("a Vault grant names its request's Run and Bot".to_owned());
    }
    if event.acting != Some(view.acting)
        || !matches!(event.author, Author::User(author) if author == view.acting)
    {
        return Err("a Vault grant is written by the request's acting User".to_owned());
    }
    let entry = state
        .vault_entry(&data.entry)
        .ok_or("a Vault grant names an existing entry")?;
    if entry.owner != view.acting {
        return Err("a Vault grant names the User's own entry".to_owned());
    }
    if entry.ephemeral_run.is_some() && entry.ephemeral_run != Some(view.run) {
        return Err("a one-off Vault entry belongs to its own Run".to_owned());
    }
    let run = required_run(
        state,
        cold,
        view.run,
        "a Vault grant must belong to an existing run",
    )?;
    if run.acting != view.acting {
        return Err("a Vault grant names the request's User".to_owned());
    }
    let bots = if data.persistent {
        let entry = state
            .vault_entry(&data.entry)
            .ok_or("a Vault grant names an existing entry")?;
        match &entry.bots {
            VaultBots::All => VaultBots::All,
            VaultBots::Chosen(chosen) => {
                let mut chosen = chosen.clone();
                if !chosen.contains(&data.bot) {
                    chosen.push(data.bot);
                }
                VaultBots::Chosen(chosen)
            }
        }
    } else {
        state.insert_vault_run_grant((data.run, data.entry));
        VaultBots::All
    };
    if data.persistent {
        check_bots(&bots).map_err(|error| error.to_string())?;
        state
            .vault_entry_mut(&data.entry)
            .ok_or("a Vault grant names an existing entry")?
            .bots = bots;
    }
    let view = required(
        cold.vault_request_mut(&data.request),
        "a Vault grant must answer a recorded request",
    )?;
    view.granted_entry = Some(data.entry);
    view.granted_persistent = data.persistent;
    if run_at(state, cold, data.run)?.is_some() {
        let run = run_mut_at(
            state,
            cold,
            data.run,
            "a Vault grant must belong to an existing run",
        )?;
        waits::transition(run, WaitTransition::SaveVault(data.request))?;
    }
    state.follow_run(data.run)?;
    Ok(())
}

/// Records the Bot's answer to a Vault tool call.
pub(super) fn apply_answered<S, C>(
    state: &mut S,
    cold: &mut C,
    event: &Event,
    data: VaultAnswered,
) -> Result<(), String>
where
    S: StateAccess,
    C: ColdAccess,
{
    let run = required_run(
        state,
        cold,
        data.run,
        "a Vault answer must belong to an existing run",
    )?;
    let (bot, acting) = (run.bot, run.acting);
    if !matches!(event.author, Author::Bot(author) if author == bot) {
        return Err("a Vault answer is written by the run's Bot".to_owned());
    }
    if event.acting != Some(acting) {
        return Err("a Vault answer names the User the run acts for".to_owned());
    }
    // A call the record asked a card for is answered only after the User
    // saved the entry; every other Vault call answers at once.
    let waited = cold.vault_request_by_call(data.run, data.step, &data.call);
    if let Some(view) = waited
        && !view.saved
        && !view.expired
        && !view.declined
        && view.granted_entry.is_none()
    {
        return Err("a Vault answer belongs to an answered request".to_owned());
    }
    let request = waited.map(|view| view.request);
    let step = data.step;
    let call = data.call.clone();
    if state
        .insert_vault_answer((data.run, data.step, data.call), data.answer)
        .is_some()
    {
        return Err("a Vault answer is recorded once".to_owned());
    }
    if let Some(request) = request {
        if let Some(view) = optional(cold.vault_request_mut(&request))? {
            view.answered = true;
        }
        if run_at(state, cold, data.run)?.is_some() {
            let run = run_mut_at(
                state,
                cold,
                data.run,
                "a Vault answer must belong to an existing run",
            )?;
            waits::transition(
                run,
                WaitTransition::AnswerVault {
                    request: Some(request),
                    step,
                    call: &call,
                },
            )?;
        }
    }
    Ok(())
}

/// Expires one unattended credential request without saving an entry.
pub(super) fn apply_expired<S, C>(
    state: &mut S,
    cold: &mut C,
    event: &Event,
    data: CredentialExpired,
) -> Result<(), String>
where
    S: StateAccess,
    C: ColdAccess,
{
    let view = required(
        cold.vault_request(&data.request),
        "an expired credential request must exist",
    )?
    .clone();
    if !view.pending() {
        return Err("a credential request expires only while it is pending".to_owned());
    }
    if view.run != data.run {
        return Err("an expired credential request names its run".to_owned());
    }
    if !matches!(event.author, Author::Bot(bot) if bot == view.bot)
        || event.acting != Some(view.acting)
    {
        return Err("a credential request expires as its run's Bot".to_owned());
    }
    let run = run_mut_at(
        state,
        cold,
        data.run,
        "an expired credential request must belong to a run",
    )?;
    waits::transition(run, WaitTransition::ExpireCredential(data.request))?;
    required(
        cold.vault_request_mut(&data.request),
        "an expired credential request must exist",
    )?
    .expired = true;
    super::board::reclaim_expiry_blocked_task(cold, data.run);
    state.follow_run(data.run)?;
    Ok(())
}

/// Declines a Vault request as its acting User.
///
/// The decline ends the card and resumes the Run; the Bot's tool call is
/// answered when its Run next records `neha.vault.answered`. A record written
/// before the graceful decline holds a `RunFinished(Failed)` after this event,
/// which replays on top of the same transition.
pub(super) fn apply_declined<S, C>(
    state: &mut S,
    cold: &mut C,
    event: &Event,
    data: VaultDeclined,
) -> Result<(), String>
where
    S: StateAccess,
    C: ColdAccess,
{
    let view = required(
        cold.vault_request(&data.request),
        "a declined Vault request must exist",
    )?
    .clone();
    if view.saved || view.expired || view.granted_entry.is_some() {
        return Err("a Vault request is answered once".to_owned());
    }
    if view.run != data.run {
        return Err("a declined Vault request names its run".to_owned());
    }
    if view.acting != data.user
        || event.acting != Some(data.user)
        || !matches!(event.author, Author::User(author) if author == data.user)
    {
        return Err("a Vault request is answered by its acting User".to_owned());
    }
    if view.declined {
        // A record whose Run already ended replays the decline idempotently.
        return Ok(());
    }
    if let Some(view) = optional(cold.vault_request_mut(&data.request))? {
        view.declined = true;
    }
    let waiting = run_at(state, cold, data.run)?.is_some_and(|run| {
        run.status == RunStatus::Waiting && run.vault_request == Some(data.request)
    });
    if waiting {
        let run = run_mut_at(
            state,
            cold,
            data.run,
            "a declined Vault request must belong to a run",
        )?;
        waits::transition(run, WaitTransition::DeclineVault(data.request))?;
    }
    state.follow_run(data.run)?;
    Ok(())
}

/// Removes a Vault entry as its owner.
pub(super) fn apply_removed<S>(
    state: &mut S,
    event: &Event,
    data: VaultRemoved,
) -> Result<(), String>
where
    S: StateAccess,
{
    let owner = state
        .vault_entry(&data.entry)
        .map(|entry| entry.owner)
        .ok_or("a removed Vault entry must exist")?;
    let remover = match event.author {
        Author::User(user) => event.acting.unwrap_or(user),
        Author::Bot(_) => event
            .acting
            .ok_or("a Bot's Vault removal names the User it acts for")?,
    };
    if remover != owner {
        return Err("only a Vault entry's owner removes it".to_owned());
    }
    state.retain_vault(|entry| entry.entry != data.entry);
    state.remove_vault_last_use(&data.entry);
    Ok(())
}

/// Records that a Computer may hold a Vault value.
pub(super) fn apply_used<S: StateAccess, C: ColdAccess>(
    state: &mut S,
    cold: &mut C,
    event: &Event,
    data: VaultUsed,
) -> Result<(), String> {
    if state.bot(&data.bot).is_none() {
        return Err("a Vault use must name an existing Bot".to_owned());
    }
    if state.computer(&data.computer).is_none() {
        return Err("a Vault use must name an existing Computer".to_owned());
    }
    cold.insert_vault_use(data.entry, data.computer);
    // A use admitted after the entry was removed between the selection and
    // the audit is still audit for the Computer's exposure, but it must not
    // give a non-existent entry a last use. A later use of a live entry
    // replaces an earlier one.
    if state.vault_entry(&data.entry).is_some() {
        state.insert_vault_last_use(data.entry, (event.at, data.bot));
    }
    Ok(())
}

/// Updates an entry's metadata or sealed generation as its owner.
pub(super) fn apply_updated<S>(
    state: &mut S,
    event: &Event,
    data: VaultUpdated,
) -> Result<(), String>
where
    S: StateAccess,
{
    let entry = state
        .vault_entry(&data.entry)
        .ok_or("a Vault update names an existing entry")?;
    if state.user(&data.owner).is_none() {
        return Err("a Vault update names an existing User".to_owned());
    }
    if entry.owner != data.owner {
        return Err("a Vault update is its owner's".to_owned());
    }
    // The record's author rule admits any User, so the projection decides
    // that the edit is the owner's own.
    if !matches!(event.author, Author::User(author) if author == data.owner) {
        return Err("a Vault update is authored by its owner".to_owned());
    }
    let structured = entry.schema.is_some() || entry.template.is_some();
    if data.values.is_some() && !structured {
        return Err("a Vault entry without a schema holds no public values".to_owned());
    }
    let entry = state
        .vault_entry_mut(&data.entry)
        .ok_or("a Vault update names an existing entry")?;
    entry.label = data.label;
    entry.hint = data.hint;
    entry.bots = data.bots;
    if let Some(values) = data.values {
        entry.values = Some(values);
    }
    if let Some(sealed) = data.sealed {
        entry.sealed = Some(sealed);
    }
    // The last change's cursor is what a client reads to refresh the entry
    // it shows.
    entry.seq = event.seq;
    Ok(())
}

/// Why one account may not answer a credential request, when it may not.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CredentialRefusal {
    /// Refused: the request waits for another User; only its acting User
    /// answers.
    Acting,
    /// Refused: the account cannot reach the Conversation or its Bot.
    Unreachable,
}

impl State {
    /// Returns the Vault redaction epoch: one more for every event that can
    /// change what a Vault scrubber must match.
    ///
    /// Redaction caches compare this value and rebuild their compiled
    /// [`SecretSet`](neha::redact::SecretSet) only when it moves, so a Vault
    /// grant, value rotation, removal, or one-off credential takes effect on
    /// the next scrub.
    #[must_use]
    pub fn vault_redaction_epoch(&self) -> u64 {
        self.vault_redaction_epoch
    }

    /// Returns the Vault entries one User holds, in record order.
    #[must_use]
    pub fn vault_entries_of(&self, owner: Id) -> Vec<&VaultView> {
        self.vault
            .iter()
            .filter(|entry| entry.owner == owner)
            .collect()
    }

    /// Returns one User's Vault entry under a name.
    #[must_use]
    pub fn vault_entry_named(&self, owner: Id, name: &str) -> Option<&VaultView> {
        self.vault.iter().find(|entry| {
            entry.owner == owner && entry.name == name && entry.ephemeral_run.is_none()
        })
    }

    /// Returns a Vault entry by identifier.
    #[must_use]
    pub fn vault_entry(&self, entry: Id) -> Option<&VaultView> {
        StateCollections::vault_entry(self, &entry)
    }

    /// Returns why one account may not answer a credential request.
    ///
    /// `vault_submit` and `vault_decline` map a refusal to the error they have
    /// always reported, and the attention projection offers only the requests
    /// this rule admits. A credential request belongs to the User the Bot acts
    /// for, and even in a Group no other member reads it.
    pub fn credential_refusal(
        &self,
        request: &VaultRequestView,
        account: Id,
    ) -> Option<CredentialRefusal> {
        if request.acting != account {
            return Some(CredentialRefusal::Acting);
        }
        // A Board credential request requires live access to its container.
        let allowed = if self.is_threaded_container(request.chat) {
            self.can_act_in_conversation(request.chat, request.bot, account)
        } else {
            self.can_use_bot(request.bot, account).is_some()
        };
        (!allowed).then_some(CredentialRefusal::Unreachable)
    }

    /// Returns the answer one Vault tool call recorded, when it has one.
    ///
    /// The answer is keyed by the run, the step, and the call's identifier, so
    /// a replay finds the exact text the Model read and does not ask for the
    /// credential again.
    #[must_use]
    pub fn vault_answer(&self, run: Id, step: u32, call: &str) -> Option<&str> {
        self.vault_answers
            .get(&(run, step, call.to_owned()))
            .map(String::as_str)
    }

    /// Returns the Vault entries one Bot may use for one User.
    ///
    /// The entry is the User's own and its `bots` admits this Bot; the record
    /// order is the order the record saved them.
    #[must_use]
    pub fn usable_vault_entries(&self, owner: Id, bot: Id, run: Option<Id>) -> Vec<&VaultView> {
        self.vault
            .iter()
            .filter(|entry| entry.owner == owner)
            .filter(|entry| match entry.ephemeral_run {
                Some(ephemeral) => Some(ephemeral) == run,
                None => {
                    entry.bots.allows(bot)
                        || run
                            .is_some_and(|run| self.vault_run_grants.contains(&(run, entry.entry)))
                }
            })
            .collect()
    }

    /// Returns the one-off entries one Run saved, in record order.
    #[must_use]
    pub fn ephemeral_vault_entries(&self, run: Id) -> Vec<&VaultView> {
        self.vault
            .iter()
            .filter(|entry| entry.ephemeral_run == Some(run))
            .collect()
    }

    /// Returns the latest recorded use of one Vault entry.
    ///
    /// The projection keeps the `neha.vault.used` event's timestamp and the Bot
    /// whose action delivered the entry; the listing shows them. A replaced
    /// value keeps the use, because the entry was used whichever value it held.
    #[must_use]
    pub fn vault_last_use(&self, entry: Id) -> Option<(Timestamp, Id)> {
        self.vault_last_uses.get(&entry).copied()
    }

    /// Returns how many Vault entries one User holds.
    #[must_use]
    pub fn vault_count(&self, owner: Id) -> usize {
        self.vault
            .iter()
            .filter(|entry| entry.owner == owner && entry.ephemeral_run.is_none())
            .count()
    }
}

/// Drops what one finished Run's end removes from the Vault projection.
///
/// A one-off entry lives only for its Run, and a one-off grant admits an entry
/// only while the Run works; both end with it. The record keeps the events.
pub(super) fn apply_finished<S: StateAccess>(state: &mut S, run: Id) -> Result<(), String> {
    let ephemeral: Vec<Id> = state
        .vault()
        .filter(|entry| entry.ephemeral_run == Some(run))
        .map(|entry| entry.entry)
        .collect();
    for entry in ephemeral {
        state.remove_vault_entry(&entry);
        state.remove_vault_last_use(&entry);
    }
    state.retain_vault_run_grants(|(granted_run, _)| *granted_run != run);
    Ok(())
}

impl VaultView {
    /// Returns the schema that validates the entry's sealed values.
    #[must_use]
    pub fn entry_schema(&self) -> Option<VaultSchema> {
        self.schema
            .as_deref()
            .cloned()
            .or_else(|| self.template.and_then(VaultTemplate::schema))
    }

    /// Returns whether this entry's secret fields may be injected into Shell
    /// and Skill script environments.
    #[must_use]
    pub fn allows_shell_delivery(&self) -> bool {
        self.template
            .is_none_or(VaultTemplate::allows_shell_delivery)
    }

    /// Returns the environment variables the entry's secrets reach an action
    /// under.
    ///
    /// Entries excluded from shell delivery (such as payment cards) return no
    /// variables. For all other entries, the names were checked when the entry
    /// was saved, so a record that names a reserved variable reads as no
    /// delivery rather than refusing to replay.
    #[must_use]
    pub fn variables(&self) -> Vec<VaultVariable> {
        if !self.allows_shell_delivery() {
            return Vec::new();
        }
        entry_variables(&self.name, self.entry_schema().as_ref()).unwrap_or_default()
    }
}
