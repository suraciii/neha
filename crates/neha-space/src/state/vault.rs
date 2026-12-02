//! How Vault entries, requests, and audit events project what a User may use.
//!
//! The record never holds a Vault value. It holds the entry's metadata, the
//! request a Bot made for it, the User's answer, and which Computer may have
//! seen a value. This family keeps those views and the Run state a request or
//! answer changes; the sealed bytes stay in the Space's secret store.

use neha::record::{
    Author, CredentialExpired, Event, VaultAnswered, VaultDeclined, VaultRemoved, VaultRequested,
    VaultSaved, VaultUpdated, VaultUsed,
};

use super::{RunStatus, State, VaultRequestView, VaultView};

/// Records a Bot's request and parks its Run until the User answers.
pub(super) fn apply_requested(
    state: &mut State,
    event: &Event,
    data: VaultRequested,
) -> Result<(), String> {
    let run = state
        .runs
        .get(&data.run)
        .ok_or("a Vault request must belong to an existing run")?;
    if !matches!(run.status, RunStatus::Queued | RunStatus::Running) {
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
    if state.vault_requests.contains_key(&data.request) {
        return Err("a Vault request is recorded once".to_owned());
    }
    // The name identifies an entry to its owner: a request either adds a new
    // name or names the entry it replaces.
    match state.vault_entry_named(data.acting, &data.name) {
        Some(existing) if data.replace != Some(existing.entry) => {
            return Err("a Vault request may replace only the entry it names".to_owned());
        }
        None if data.replace.is_some() => {
            return Err("a Vault request replaces an entry its owner holds".to_owned());
        }
        _ => {}
    }
    let Some(run) = state.runs.get_mut(&data.run) else {
        return Err("a Vault request must belong to an existing run".to_owned());
    };
    run.status = RunStatus::Waiting;
    run.vault_request = Some(data.request);
    state.vault_requests.insert(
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
            saved: false,
            declined: false,
            expired: false,
            answered: false,
            expires_at: data.expires_at,
            seq: event.seq,
        },
    );
    state.follow_run(data.run);
    Ok(())
}

/// Saves an entry's metadata and resumes the Run that asked for it.
pub(super) fn apply_saved(
    state: &mut State,
    event: &Event,
    data: VaultSaved,
) -> Result<(), String> {
    if !state.users.contains_key(&data.owner) {
        return Err("a Vault entry must belong to an existing User".to_owned());
    }
    if state.vault_entry(data.entry).is_some() {
        return Err("a Vault entry is recorded once".to_owned());
    }
    let request = match data.request {
        Some(request) => {
            let view = state
                .vault_requests
                .get(&request)
                .ok_or("a Vault save must answer a recorded request")?;
            if view.saved || view.declined || view.expired {
                return Err("a Vault request is answered once".to_owned());
            }
            if view.acting != data.owner {
                return Err("a Vault save answers its own User's request".to_owned());
            }
            if view.kind != data.kind || view.name != data.name {
                return Err("a Vault save keeps the entry its request asked for".to_owned());
            }
            let run = state
                .runs
                .get(&view.run)
                .ok_or("a Vault request must belong to an existing run")?;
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
                .vault_entry(replaced)
                .ok_or("a replaced Vault entry must exist")?;
            if replaced.owner != data.owner {
                return Err("a replaced Vault entry belongs to the same User".to_owned());
            }
        }
        None => {
            if state.vault_entry_named(data.owner, &data.name).is_some() {
                return Err("one User records one Vault entry under each name".to_owned());
            }
        }
    }
    // Every check ran before anything changed.
    if let Some(replaced) = data.replaced {
        state.vault.retain(|entry| entry.entry != replaced);
        // The replaced entry is gone, and its use goes with it: the
        // replacement entry starts with no last use until a Bot uses it.
        state.vault_last_uses.remove(&replaced);
    }
    state.vault.push(VaultView {
        entry: data.entry,
        owner: data.owner,
        kind: data.kind,
        name: data.name,
        label: data.label,
        hint: data.hint,
        bots: data.bots,
        sealed: data.sealed,
        seq: event.seq,
    });
    if let Some(request) = request {
        if let Some(view) = state.vault_requests.get_mut(&request.request) {
            view.saved = true;
        }
        if let Some(run) = state.runs.get_mut(&request.run) {
            run.status = RunStatus::Running;
        }
        state.follow_run(request.run);
    }
    Ok(())
}

/// Records the Bot's answer to a Vault tool call.
pub(super) fn apply_answered(
    state: &mut State,
    event: &Event,
    data: VaultAnswered,
) -> Result<(), String> {
    let (bot, acting) = state
        .runs
        .get(&data.run)
        .map(|run| (run.bot, run.acting))
        .ok_or("a Vault answer must belong to an existing run")?;
    if !matches!(event.author, Author::Bot(author) if author == bot) {
        return Err("a Vault answer is written by the run's Bot".to_owned());
    }
    if event.acting != Some(acting) {
        return Err("a Vault answer names the User the run acts for".to_owned());
    }
    // A call the record asked a card for is answered only after the User
    // saved the entry; every other Vault call answers at once.
    let waited = state
        .vault_requests
        .values()
        .find(|view| view.run == data.run && view.step == data.step && view.call == data.call);
    if let Some(view) = waited {
        if view.declined {
            return Err("a declined Vault request takes no answer".to_owned());
        }
        if !view.saved && !view.expired {
            return Err("a Vault answer belongs to a saved or expired request".to_owned());
        }
    }
    let request = waited.map(|view| view.request);
    if state
        .vault_answers
        .insert((data.run, data.step, data.call), data.answer)
        .is_some()
    {
        return Err("a Vault answer is recorded once".to_owned());
    }
    if let Some(request) = request {
        if let Some(view) = state.vault_requests.get_mut(&request) {
            view.answered = true;
        }
        if let Some(run) = state.runs.get_mut(&data.run)
            && run.vault_request == Some(request)
        {
            run.vault_request = None;
        }
    }
    Ok(())
}

/// Expires one unattended credential request without saving an entry.
pub(super) fn apply_expired(
    state: &mut State,
    event: &Event,
    data: CredentialExpired,
) -> Result<(), String> {
    let view = state
        .vault_requests
        .get(&data.request)
        .ok_or("an expired credential request must exist")?;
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
    let run = state
        .runs
        .get(&data.run)
        .ok_or("an expired credential request must belong to a run")?;
    if run.status != RunStatus::Waiting || run.vault_request != Some(data.request) {
        return Err("a credential request expires only while its run waits for it".to_owned());
    }
    state.vault_requests.get_mut(&data.request).unwrap().expired = true;
    let run = state
        .runs
        .get_mut(&data.run)
        .ok_or("an expired credential request must belong to a run")?;
    run.vault_request = None;
    run.status = RunStatus::Running;
    state.follow_run(data.run);
    Ok(())
}

/// Declines a Vault request as its acting User.
pub(super) fn apply_declined(
    state: &mut State,
    event: &Event,
    data: VaultDeclined,
) -> Result<(), String> {
    let view = state
        .vault_requests
        .get(&data.request)
        .ok_or("a declined Vault request must exist")?;
    if view.saved || view.declined || view.expired {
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
    if let Some(view) = state.vault_requests.get_mut(&data.request) {
        view.declined = true;
    }
    if let Some(run) = state.runs.get_mut(&data.run)
        && run.vault_request == Some(data.request)
    {
        run.vault_request = None;
    }
    Ok(())
}

/// Removes a Vault entry as its owner.
pub(super) fn apply_removed(
    state: &mut State,
    event: &Event,
    data: VaultRemoved,
) -> Result<(), String> {
    let owner = state
        .vault_entry(data.entry)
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
    state.vault.retain(|entry| entry.entry != data.entry);
    state.vault_last_uses.remove(&data.entry);
    Ok(())
}

/// Records that a Computer may hold a Vault value.
pub(super) fn apply_used(state: &mut State, event: &Event, data: VaultUsed) -> Result<(), String> {
    if !state.bots.contains_key(&data.bot) {
        return Err("a Vault use must name an existing Bot".to_owned());
    }
    if !state.computers.contains_key(&data.computer) {
        return Err("a Vault use must name an existing Computer".to_owned());
    }
    state.vault_uses.insert((data.entry, data.computer));
    // A use admitted after the entry was removed between the selection and
    // the audit is still audit for the Computer's exposure, but it must not
    // give a non-existent entry a last use. A later use of a live entry
    // replaces an earlier one.
    if state.vault_entry(data.entry).is_some() {
        state
            .vault_last_uses
            .insert(data.entry, (event.at, data.bot));
    }
    Ok(())
}

/// Updates an entry's metadata or sealed generation as its owner.
pub(super) fn apply_updated(
    state: &mut State,
    event: &Event,
    data: VaultUpdated,
) -> Result<(), String> {
    let position = state
        .vault
        .iter()
        .position(|entry| entry.entry == data.entry)
        .ok_or("a Vault update names an existing entry")?;
    if !state.users.contains_key(&data.owner) {
        return Err("a Vault update names an existing User".to_owned());
    }
    if state.vault[position].owner != data.owner {
        return Err("a Vault update is its owner's".to_owned());
    }
    // The record's author rule admits any User, so the projection decides
    // that the edit is the owner's own.
    if !matches!(event.author, Author::User(author) if author == data.owner) {
        return Err("a Vault update is authored by its owner".to_owned());
    }
    let entry = &mut state.vault[position];
    entry.label = data.label;
    entry.hint = data.hint;
    entry.bots = data.bots;
    if let Some(sealed) = data.sealed {
        entry.sealed = Some(sealed);
    }
    // The last change's cursor is what a client reads to refresh the entry
    // it shows.
    entry.seq = event.seq;
    Ok(())
}
