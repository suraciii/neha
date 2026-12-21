//! The Message transactions: the User send and the Bot handoff.
//!
//! A User send validates the caller against the Conversation, resolves its
//! Bot targets, takes the Group and Bot locks in the order the queue expects,
//! plans the Runs it starts, and records the Message and those Runs in one
//! transaction. The Conversation rules live in [`neha_record::conversation`]; the
//! Run placement lives in [`neha_bot::run::admission`].
//!
//! A Bot handoff records one Bot Message that starts a Run for another Bot in
//! the same Group. It keeps the token's two liveness checks, the Group and
//! both Bot gates, the chain root/path/hop rules, and the silent finish a
//! handing-off source may use.
//!
//! Both still reach the command shell for the append and replay seams and for
//! the context the surface builds. The shell moves out of `commands` in a
//! later stage; the Conversation and Run plans no longer do.

use std::collections::{BTreeMap, HashSet};

use neha::id::Id;
use neha::record::{Author, EventDraft, EventKind, GroupBotSubscription, GroupRole, InFlightMode};
use neha::surface::{DispatchTarget, MessageSend, MessageSendResult};
use serde_json::{Value, json};

use crate::commands::{
    CommandContext, GroupLocks, Outcome, append, append_confirming, ensure_bot_token_live,
    existing, existing_outcome, json_error, message_bot, recorded_outcome,
};
use crate::commit::store_error;
use crate::dispatch::locks::LockPlan;
use crate::error::ApiError;
use crate::identity::Account;
use neha_bot::run::RunQueue;
use neha_bot::run::admission::{self, NewRun};
use neha_bot::runtime::SharedRuntime;
use neha_record::conversation::access::{
    require_group_file, require_readable_conversation, require_reply,
};
use neha_record::conversation::drafts::MessageDraft;
use neha_record::conversation::route::{GroupRoute, resolve_group_route};
use neha_record::state::{QuestionView, RunStatus, RunView, State, StateAccess};
use neha_record_sql::store::read::HandoffBudgetRequest;
use neha_record_sql::store::{CommandRecord, ProjectedStore};

/// Sends one User Message to its Chat or Group and starts the Runs it names.
pub(crate) async fn message_send(
    context: &CommandContext<'_>,
    account: &Account,
    session: Id,
    command_id: Id,
    fingerprint: String,
    arguments: MessageSend,
) -> Result<Outcome, ApiError> {
    if arguments.files.len() > neha::record::MAX_MESSAGE_FILES {
        return Err(ApiError::invalid_argument(format!(
            "a Message carries at most {} Files",
            neha::record::MAX_MESSAGE_FILES
        )));
    }
    let mut arguments = arguments;
    arguments.files = neha::record::canonical_message_files(arguments.file, &arguments.files);
    if arguments.files.len() > neha::record::MAX_MESSAGE_FILES {
        return Err(ApiError::invalid_argument(format!(
            "a Message carries at most {} Files",
            neha::record::MAX_MESSAGE_FILES
        )));
    }
    arguments.file = arguments.files.first().copied();
    if !context.delegated_member_active(account.id).await? {
        return Err(ApiError::forbidden(
            "the acting User is no longer a Member of this Space",
        ));
    }
    if let Some(record) = existing(context.store, command_id, &fingerprint).await? {
        return answered_send(context, command_id, account, arguments.chat, record).await;
    }
    if arguments.text.contains('\0') {
        return Err(ApiError::invalid_argument("a Message cannot contain NUL"));
    }
    if arguments.files.is_empty() && arguments.text.trim().is_empty() {
        return Err(ApiError::invalid_argument("a Message needs text or a File"));
    }
    let is_group = context
        .state
        .read()
        .map_err(|_| ApiError::internal("state lock"))?
        .is_threaded_container(arguments.chat);
    let lookups = load_send_lookups(context.store, &arguments, is_group).await?;
    let intended_thread = if is_group {
        lookups
            .reply
            .as_ref()
            .map(|message| message.thread_id.unwrap_or(message.id))
    } else {
        None
    };
    check_send_rules(
        context,
        &arguments,
        account.id,
        is_group,
        intended_thread,
        &lookups,
    )?;
    if !arguments.app_context.is_empty() {
        arguments.app_context =
            scrub_app_context(context, account.id, arguments.chat, &arguments.app_context).await?;
    }
    let initial_bots = if is_group {
        let state = context
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        resolve_group_route(
            &state,
            arguments.chat,
            account.id,
            &arguments,
            lookups.reply.as_ref(),
            lookups.reply_thread.as_ref(),
        )?
        .bots
    } else {
        let bot = message_bot(
            context.state,
            arguments.chat,
            account.id,
            !arguments.files.is_empty(),
            lookups.files_in_scope,
        )?;
        vec![bot.id]
    };
    let (mut plan, question_candidates) = stable_lock_plan(
        context,
        &arguments,
        account.id,
        is_group,
        &initial_bots,
        intended_thread,
    )
    .await?;
    if let Some(record) = existing(context.store, command_id, &fingerprint).await? {
        // Release before the answer: a recorded send whose Runs are still
        // queued waits for them, and they wait for these locks.
        plan.release();
        return answered_send(context, command_id, account, arguments.chat, record).await;
    }
    // The admit lock makes this the Bot's final Computer for the start event.
    // A queued run checks the same capability again when it actually starts.
    // The lock plan above holds the per-Bot admits and gates; assignments
    // follow in the order documented on `CommandContext::computer_assignments`.
    let _assignment = if !is_group && arguments.cwd.is_some() {
        Some(context.locks.computer_assignments().await)
    } else {
        None
    };
    let cwd = resolve_cwd(context, &arguments, &initial_bots)?;
    #[cfg(feature = "test-support")]
    crate::commands::test_support::send_pause::before_append(command_id).await;

    let route = if is_group {
        let state = context
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        {
            let route = resolve_group_route(
                &state,
                arguments.chat,
                account.id,
                &arguments,
                lookups.reply.as_ref(),
                lookups.reply_thread.as_ref(),
            )?;
            if route.bots != initial_bots {
                return Err(ApiError::invalid_argument("the Group changed; try again"));
            }
            route
        }
    } else {
        message_bot(
            context.state,
            arguments.chat,
            account.id,
            !arguments.files.is_empty(),
            lookups.files_in_scope,
        )?;
        GroupRoute {
            bots: initial_bots.clone(),
            mentions: Vec::new(),
            all_bots: false,
        }
    };

    // A candidate cloned before the gates may have been answered by another
    // device while this command waited. Only still-pending Questions are
    // answered here; a lost candidate falls back to its Bot's normal route.
    let question_candidates = {
        let state = context
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        still_pending(&state, question_candidates)
    };
    let recorded = plan_send(
        &SendInput {
            context,
            arguments: &arguments,
            account: account.id,
            command_id,
            session,
            is_group,
            intended_thread,
            files: &lookups.files,
        },
        &route,
        cwd.as_deref(),
        question_candidates,
    )
    .await?;
    let result = serde_json::to_value(MessageSendResult {
        message: recorded.message,
        sender: account.id,
        targets: recorded.targets,
    })
    .map_err(json_error)?;
    let appended = append_confirming(
        context.store,
        command_id,
        fingerprint,
        recorded.drafts,
        Some(result.clone()),
        Vec::new(),
    )
    .await?;
    if appended.existing {
        plan.release();
        return recorded_outcome(context.store, command_id).await;
    }
    // A human Message is the answer a process loop waits for, so it resets
    // the automatic-wake budget of its ownership domain at commit time: even
    // a Group or Board Message that names no Bot, and one whose Run is still
    // queued, lifts the budget for the next turn.
    neha_bot::process_events::clear_auto_wakes(
        context.store,
        arguments.chat,
        intended_thread,
        account.id,
    )
    .await;

    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result,
        queued: recorded.queued,
        events: appended.events,
    })
}

/// Answers a send from its record, once the caller may read it.
///
/// A record another Account wrote refuses; one with no sender names a Chat
/// only its reader may see. The caller calls this after releasing any locks
/// it holds: a recorded send whose Runs are still queued waits for them, and
/// they wait for those locks.
async fn answered_send(
    context: &CommandContext<'_>,
    command_id: Id,
    account: &Account,
    chat: Id,
    record: CommandRecord,
) -> Result<Outcome, ApiError> {
    let sender = record
        .result
        .as_ref()
        .and_then(|result| result.get("sender"))
        .and_then(Value::as_str)
        .and_then(|sender| sender.parse::<Id>().ok());
    if sender.is_some() {
        if sender != Some(account.id) {
            return Err(ApiError::idempotency_conflict(
                "the command belongs to another Account",
            ));
        }
        return existing_outcome(context.store, command_id, record).await;
    }
    context
        .state
        .read()
        .map_err(|_| ApiError::internal("state lock"))?
        .reads_chat(chat, account.id)
        .ok_or_else(|| ApiError::not_found("no such Chat"))?;
    existing_outcome(context.store, command_id, record).await
}

struct SendLookups {
    files: Vec<neha_record::state::FileView>,
    files_in_scope: bool,
    reply: Option<neha_record::state::MessageView>,
    reply_thread: Option<neha_record::state::ThreadView>,
    app_context_messages: std::collections::HashMap<Id, neha_record::state::MessageView>,
}

async fn load_send_lookups(
    store: &ProjectedStore,
    arguments: &MessageSend,
    is_group: bool,
) -> Result<SendLookups, ApiError> {
    let reader = store.reader();
    let (files, files_in_scope) = if arguments.files.is_empty() {
        (Vec::new(), true)
    } else {
        let mut fetched = reader
            .files_in_scope(arguments.chat, arguments.files.clone())
            .await
            .map_err(store_error)?;
        let files: Vec<_> = arguments
            .files
            .iter()
            .filter_map(|file| fetched.remove(file))
            .collect();
        let complete = files.len() == arguments.files.len();
        (files, complete)
    };
    let mut message_ids = Vec::new();
    if let Some(reply) = arguments.reply_to {
        message_ids.push(reply);
    }
    for entry in &arguments.app_context {
        message_ids.push(entry.message);
    }
    let mut fetched = if message_ids.is_empty() {
        std::collections::HashMap::new()
    } else {
        reader
            .steer_messages(arguments.chat, message_ids)
            .await
            .map_err(store_error)?
            .messages
    };
    let reply = arguments.reply_to.and_then(|id| fetched.get(&id).cloned());
    let reply_thread =
        if is_group && let Some(thread_id) = reply.as_ref().and_then(|message| message.thread_id) {
            reader
                .thread(Some(arguments.chat), thread_id)
                .await
                .map_err(store_error)?
        } else {
            None
        };
    let mut app_context_messages = std::collections::HashMap::new();
    for entry in &arguments.app_context {
        if let Some(message) = fetched.remove(&entry.message) {
            app_context_messages.insert(entry.message, message);
        }
    }
    Ok(SendLookups {
        files,
        files_in_scope,
        reply,
        reply_thread,
        app_context_messages,
    })
}

/// Refuses a send the Conversation's rules do not admit.
fn check_send_rules(
    context: &CommandContext<'_>,
    arguments: &MessageSend,
    account: Id,
    is_group: bool,
    intended_thread: Option<Id>,
    lookups: &SendLookups,
) -> Result<(), ApiError> {
    if is_group && arguments.cwd.is_some() {
        return Err(ApiError::invalid_argument(
            "a Group send cannot name a working directory yet",
        ));
    }
    {
        let state = context
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        if !is_group
            && let Some(chat) = state.owned_chat(arguments.chat, account)
            && state.can_use_bot(chat.bot, account).is_none()
        {
            return Err(ApiError::forbidden(
                "this Bot is no longer available to you",
            ));
        }
        require_readable_conversation(&state, arguments.chat, account)?;
        if state.container_archived(arguments.chat) {
            return Err(ApiError::conflict("the Board is archived"));
        }
        if is_group
            && !state
                .container_role(arguments.chat, account)
                .is_some_and(|role| role.includes(neha::record::GroupRole::Post))
        {
            return Err(ApiError::forbidden("a Group reader cannot post"));
        }
    }
    if is_group && !arguments.files.is_empty() {
        require_group_file(lookups.files_in_scope)?;
    }
    if !is_group && (!arguments.mentions.is_empty() || arguments.all_bots) {
        return Err(ApiError::invalid_argument(
            "a Chat send names no Group address",
        ));
    }
    if arguments.reply_to.is_some() {
        require_reply(lookups.reply.is_some())?;
    }
    validate_app_context(
        &lookups.app_context_messages,
        is_group,
        intended_thread,
        &arguments.app_context,
    )?;
    Ok(())
}

/// Checks the interactive apps' context one send attaches to its Message.
///
/// The text is bounded and never becomes Chat text. Each entry names an app
/// Card in the same Conversation (and, in a Group, in the same Thread), so a
/// client cannot attach a state to an unrelated Message or borrow another
/// Thread's open app.
fn validate_app_context(
    messages: &std::collections::HashMap<Id, neha_record::state::MessageView>,
    is_group: bool,
    intended_thread: Option<Id>,
    entries: &[neha::record::AppContextEntry],
) -> Result<(), ApiError> {
    if entries.is_empty() {
        return Ok(());
    }
    if entries.len() > neha::record::MAX_APP_CONTEXT_ENTRIES {
        return Err(ApiError::invalid_argument(format!(
            "a Message carries at most {} app context entries",
            neha::record::MAX_APP_CONTEXT_ENTRIES
        )));
    }
    if is_group && intended_thread.is_none() {
        return Err(ApiError::invalid_argument(
            "a new Group Thread carries no app context from another Thread",
        ));
    }
    let mut seen = std::collections::HashSet::new();
    for entry in entries {
        entry
            .validate()
            .map_err(|_| ApiError::invalid_argument("an app context entry is not usable"))?;
        if !seen.insert(entry.message) {
            return Err(ApiError::invalid_argument(
                "an app context Message is named once",
            ));
        }
        let named = messages.get(&entry.message).ok_or_else(|| {
            ApiError::invalid_argument("an app context Message is not in this Conversation")
        })?;
        if !named
            .card
            .as_ref()
            .is_some_and(|card| card.kind == neha::record::APP_CARD_KIND && card.server.is_some())
        {
            return Err(ApiError::invalid_argument(
                "an app context Message carries no app Card",
            ));
        }
        if is_group
            && let Some(target_thread) = intended_thread
            && named.thread_id.unwrap_or(named.id) != target_thread
        {
            return Err(ApiError::invalid_argument(
                "an app context Message is not in this Thread",
            ));
        }
    }
    // The record checks the total again; this names the limit before a write.
    neha::record::validate_app_context(entries)
        .map_err(|_| ApiError::invalid_argument("a Message's app context is too large"))?;

    Ok(())
}

/// Scrubs interactive `app_context` entries against visible MCP credentials,
/// sender Vault `secret` values (`len >= MIN_SCRUB_BYTES`), and Space/Personal
/// Provider keys (`len >= MIN_SCRUB_BYTES`).
///
/// Runs only when `entries` is non-empty so ordinary Messages pay zero
/// overhead. Any entry whose referenced MCP server credential cannot be read,
/// or whose scrubbed text still carries a residual secret, becomes empty, or
/// exceeds `MAX_APP_CONTEXT_ENTRY_BYTES`, is dropped instead of rejecting
/// `message_send` so a poisoned App Card cannot DoS the Conversation.
async fn scrub_app_context(
    context: &CommandContext<'_>,
    account: Id,
    conversation: Id,
    entries: &[neha::record::AppContextEntry],
) -> Result<Vec<neha::record::AppContextEntry>, ApiError> {
    use neha::record::McpScope;
    use neha::usage::ProviderScope;
    use neha::vault::{MIN_SCRUB_BYTES, VaultKind};

    // The Deployment settings only add preconfigured client secrets to the
    // scrubber. A Control Plane that cannot answer them must not turn an App
    // Card send into a 500: drop the entries as an unreadable Vault does.
    let deployment = match context.deployment_plugins().await {
        Ok(deployment) => deployment,
        Err(error) => {
            tracing::warn!(
                target: "neha::vault",
                event = "app_context.dropped",
                reason = "deployment_plugins_unreadable",
                error = %neha::diagnostics::scrub_error(&error.to_string()),
                "dropping app_context entries because deployment plugin settings cannot be read"
            );
            return Ok(Vec::new());
        }
    };
    let mut projected_entry_servers = Vec::with_capacity(entries.len());
    let reader = context.store.reader();
    for entry in entries {
        let server = reader
            .message_by_id(entry.message)
            .await
            .map_err(store_error)?
            .filter(|message| message.chat == conversation)
            .and_then(|message| message.card)
            .filter(|card| card.kind == neha::record::APP_CARD_KIND)
            .and_then(|card| card.server);
        projected_entry_servers.push(server);
    }

    let (entry_servers, mcp_servers, secret_names, connection_values, vault_entries) = {
        let state = context
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let entry_servers: Vec<Option<Id>> = projected_entry_servers;
        let referenced_servers: HashSet<Id> = entry_servers.iter().flatten().copied().collect();
        let mut mcp_servers: HashSet<Id> = state
            .mcps
            .iter()
            .filter(|view| match view.scope {
                McpScope::Space => true,
                McpScope::User => view.user == Some(account),
            })
            .map(|view| view.server)
            .collect();
        mcp_servers.extend(referenced_servers.iter().copied());

        let mut connection_values = Vec::new();
        for server in &referenced_servers {
            if let Some(view) = state.mcp(*server) {
                if let Some(url) = &view.url
                    && url.len() >= MIN_SCRUB_BYTES
                {
                    connection_values.push(url.clone());
                }
                for value in view.headers.values() {
                    if value.len() >= MIN_SCRUB_BYTES {
                        connection_values.push(value.clone());
                    }
                }
            }
        }

        let mut secret_names = Vec::with_capacity(mcp_servers.len() * 5 + state.providers.len());
        for server in &mcp_servers {
            for slot in [Some(account), None] {
                secret_names.push(crate::secrets::mcp_name(*server, slot));
                secret_names.push(crate::secrets::mcp_oauth_token_name(*server, slot));
            }
            secret_names.push(crate::secrets::mcp_oauth_client_name(*server));
        }
        for provider in state.providers.values() {
            if provider.scope == ProviderScope::Space
                || (provider.scope == ProviderScope::Personal && provider.owner == Some(account))
            {
                secret_names.push(crate::secrets::provider_name(provider.id));
            }
        }
        secret_names.sort_unstable();
        secret_names.dedup();

        let vault_entries: Vec<(Id, Id, Option<Id>, Option<neha::vault::VaultSchema>)> = state
            .vault_entries_of(account)
            .into_iter()
            .filter(|entry| entry.kind == VaultKind::Secret)
            .map(|entry| (entry.entry, entry.owner, entry.sealed, entry.entry_schema()))
            .collect();

        (
            entry_servers,
            mcp_servers,
            secret_names,
            connection_values,
            vault_entries,
        )
    };

    let opened_secrets = match context.secrets.open_secrets_batch(&secret_names).await {
        Ok(opened) => opened,
        Err(error) => {
            tracing::warn!(
                target: "neha::vault",
                event = "app_context.dropped",
                reason = "secrets_unreadable",
                error = %neha::diagnostics::scrub_error(&error.to_string()),
                "dropping app_context entries because Space secrets cannot be read"
            );
            return Ok(Vec::new());
        }
    };

    let mut builder = crate::vault::SecretSet::builder();
    let mut unreadable_servers = HashSet::new();
    for server in &mcp_servers {
        for slot in [Some(account), None] {
            for (key, oauth_row) in [
                (crate::secrets::mcp_name(*server, slot), false),
                (crate::secrets::mcp_oauth_token_name(*server, slot), true),
            ] {
                match opened_secrets.get(&key) {
                    // A slot holds one static token or one OAuth envelope. The
                    // envelope's own JSON is not a secret the matcher can use:
                    // add its access and refresh tokens separately, or drop
                    // the entry when the envelope does not decode. The OAuth
                    // row takes only an envelope; plaintext there is corrupt.
                    Some(Ok(value)) => match crate::secrets::StoredMcpCredential::decode(value) {
                        Ok(crate::secrets::StoredMcpCredential::OAuth(credential)) => {
                            for secret in credential.secret_values() {
                                builder.add_secret(&secret);
                            }
                        }
                        Ok(crate::secrets::StoredMcpCredential::Static(token)) if !oauth_row => {
                            builder.add_secret(&token);
                        }
                        Ok(_) | Err(_) => {
                            unreadable_servers.insert(*server);
                        }
                    },
                    Some(Err(_)) => {
                        unreadable_servers.insert(*server);
                    }
                    None => {}
                }
            }
        }
        // A preconfigured client secret may echo in a Card's answer too.
        match opened_secrets.get(&crate::secrets::mcp_oauth_client_name(*server)) {
            Some(Ok(value)) => {
                match crate::secrets::OAuthClientSecret::decode(value) {
                    Ok(client) => {
                        builder.add_secret(&client.secret);
                    }
                    // A row that does not decode is not a secret to guess at:
                    // drop the entry rather than scrub the wrong text.
                    Err(_) => {
                        unreadable_servers.insert(*server);
                    }
                }
            }
            Some(Err(_)) => {
                unreadable_servers.insert(*server);
            }
            None => {}
        }
    }
    for (name, opened) in &opened_secrets {
        if name.starts_with("provider:") {
            match opened {
                Ok(value) if value.len() >= MIN_SCRUB_BYTES => {
                    builder.add_secret(value);
                }
                Ok(_) => {}
                Err(_) => {
                    tracing::warn!(
                        target: "neha::vault",
                        event = "app_context.provider_unreadable",
                        "skipping an unreadable Provider key while scrubbing app_context"
                    );
                }
            }
        }
    }
    // A Deployment preconfigured client secret never reaches the MCP server,
    // but it is still a credential in scope for an app Card's answer.
    for client in &deployment.oauth_clients {
        if let Some(secret) = &client.client_secret {
            builder.add_secret(secret);
        }
    }
    crate::vault::add_plain_connection(&mut builder, connection_values.iter().map(String::as_str));

    if !vault_entries.is_empty() {
        let ids: Vec<Id> = vault_entries.iter().map(|(id, ..)| *id).collect();
        let rows = match context.store.record().vault_values_for(&ids).await {
            Ok(rows) => rows,
            Err(error) => {
                tracing::warn!(
                    target: "neha::vault",
                    event = "app_context.dropped",
                    reason = "vault_unreadable",
                    error = %neha::diagnostics::scrub_error(&error.to_string()),
                    "dropping app_context entries because Vault values cannot be read"
                );
                return Ok(Vec::new());
            }
        };
        for (entry, owner, sealed, schema) in vault_entries {
            let opened: Result<crate::vault::SecretString, crate::vault::VaultOpenError> =
                crate::vault::open_stored_vault_value(context.secrets, entry, owner, sealed, &rows);
            let Ok(plaintext) = opened else {
                continue;
            };
            let Some(fields) = crate::vault::scrub_field_values(schema.as_ref(), &plaintext) else {
                tracing::warn!(
                    target: "neha::vault",
                    event = "app_context.dropped",
                    reason = "vault_decode_failed",
                    "dropping app_context entries because a Vault value is not the shape its schema names"
                );
                return Ok(Vec::new());
            };
            // Short values are still secrets: the set registers every plain
            // spelling and only gates the encoded forms.
            for value in fields {
                builder.add_secret(&value);
            }
        }
    }

    let secret_set = builder.build();
    let mut sanitized = Vec::with_capacity(entries.len());
    for (entry, server) in entries.iter().zip(entry_servers) {
        let Some(server) = server else {
            tracing::warn!(
                target: "neha::vault",
                event = "app_context.dropped",
                reason = "missing_server",
                "dropped an app_context entry whose Card server is absent"
            );
            continue;
        };
        if unreadable_servers.contains(&server) {
            tracing::warn!(
                target: "neha::vault",
                event = "app_context.dropped",
                reason = "unreadable_credential",
                "dropped an app_context entry because its MCP server credential could not be read"
            );
            continue;
        }
        let scrubbed = secret_set.scrub_text(&entry.text);
        if secret_set.contains_unredacted_in_text(&scrubbed)
            || scrubbed.trim().is_empty()
            || scrubbed.len() > neha::record::MAX_APP_CONTEXT_ENTRY_BYTES
        {
            tracing::warn!(
                target: "neha::vault",
                event = "app_context.dropped",
                reason = "secret_or_bound",
                "dropped an app_context entry after secret scrubbing"
            );
            continue;
        }
        sanitized.push(neha::record::AppContextEntry {
            message: entry.message,
            text: scrubbed,
        });
    }

    Ok(sanitized)
}

/// Takes the locks a send holds until it commits, waiting for the Questions
/// it may answer to settle.
///
/// The Group lock, then every Bot's admit and gate, are taken in the order
/// the queue expects, over the Bots the send routes to and the Bots whose
/// pending Questions it may answer. A Question answered while this send
/// waited for the gates can leave the set stale, so the pending Questions are
/// read again under the locks; when they changed, the locks are released and
/// the plan is retaken, up to seven times. Returns the plan and the pending
/// Questions it was taken for.
async fn stable_lock_plan(
    context: &CommandContext<'_>,
    arguments: &MessageSend,
    account: Id,
    is_group: bool,
    initial_bots: &[Id],
    intended_thread: Option<Id>,
) -> Result<(LockPlan, Vec<(QuestionView, RunView)>), ApiError> {
    let mut question_candidates;
    let mut plan;
    let mut retries = 0;
    loop {
        question_candidates = {
            pending_question_candidates(
                context.store,
                context.state,
                arguments.chat,
                account,
                intended_thread,
            )
            .await?
        };
        let answer_bots: HashSet<Id> = question_candidates
            .iter()
            .map(|(question, _)| question.bot)
            .collect();
        let mut lock_bots = initial_bots.to_vec();
        lock_bots.extend(answer_bots.iter().copied());
        lock_bots.sort_unstable();
        lock_bots.dedup();
        #[cfg(feature = "test-support")]
        for bot in &answer_bots {
            crate::commands::question_pause::before_gate(*bot).await;
        }
        plan = LockPlan::new();
        if is_group {
            plan.lock_group(context.locks.groups(), arguments.chat)
                .await;
        }
        for bot in &lock_bots {
            plan.admit(context.runs, *bot).await;
        }
        for bot in &lock_bots {
            plan.gate(context.runs, *bot).await;
        }
        if is_group {
            let state = context
                .state
                .read()
                .map_err(|_| ApiError::internal("state lock"))?;
            if state.container_archived(arguments.chat) {
                return Err(ApiError::conflict("the Board is archived"));
            }
            if !state
                .container_role(arguments.chat, account)
                .is_some_and(|role| role.includes(neha::record::GroupRole::Post))
            {
                return Err(ApiError::forbidden("a Group reader cannot post"));
            }
        }
        let current = {
            pending_question_candidates(
                context.store,
                context.state,
                arguments.chat,
                account,
                intended_thread,
            )
            .await?
        };
        let changed = question_candidates
            .iter()
            .map(|(question, _)| question.question)
            .ne(current.iter().map(|(question, _)| question.question));
        if !changed {
            break;
        }
        // A wait was answered and its Run immediately asked another Question
        // while this Message waited for the gates. Release the now-stale lock
        // set and retry against the current pending Questions.
        plan.release();
        retries += 1;
        if retries >= 8 {
            return Err(ApiError::internal(
                "Questions kept changing while the Message waited",
            ));
        }
        tokio::task::yield_now().await;
    }
    Ok((plan, question_candidates))
}

/// Resolves the working directory a send names, and refuses one its Bot's
/// Computer cannot give a Run.
fn resolve_cwd(
    context: &CommandContext<'_>,
    arguments: &MessageSend,
    initial_bots: &[Id],
) -> Result<Option<String>, ApiError> {
    let cwd = if let Some(requested) = arguments.cwd.as_deref() {
        let state = context
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let bot = state
            .bots
            .get(&initial_bots[0])
            .ok_or_else(|| ApiError::not_found("no such Bot"))?;
        let computer = state
            .computers
            .get(&bot.computer)
            .ok_or_else(|| ApiError::internal("the Bot has no Computer"))?;
        // An SSH Computer is dialed by this process, not through a channel, so
        // its view is the whole declaration: it records a POSIX default
        // directory and accepts a run directory. Every Computer reached
        // through a channel keeps the capabilities its daemon reported.
        let (supports_cwd, path_style, hosted) = if computer.kind == "ssh" {
            (computer.supports_cwd, computer.path_style, false)
        } else {
            let access = context
                .links
                .access_capabilities(computer.id)
                .unwrap_or(crate::computer_link::AccessCapabilities::UNSUPPORTED);
            (
                access.supports_cwd,
                access.path_style,
                computer.kind == "hosted",
            )
        };
        if path_style == neha::folder::PathStyle::Posix && requested.trim().is_empty() {
            None
        } else {
            if !supports_cwd {
                return Err(ApiError::invalid_argument(if hosted {
                    "a Hosted Computer works only in its working directory"
                } else {
                    "this Computer does not support a run working directory"
                }));
            }
            Some(admission::working_directory(requested, path_style)?)
        }
    } else {
        None
    };
    if cwd.is_some() && arguments.cwd_writable != Some(true) {
        return Err(ApiError::invalid_argument(
            "a run with a working directory needs cwd_writable true; upgrade the client",
        ));
    }
    Ok(cwd)
}

/// The candidates still waiting for an answer, out of those cloned before
/// the gates were taken.
fn still_pending(
    state: &State,
    candidates: Vec<(QuestionView, RunView)>,
) -> Vec<(QuestionView, RunView)> {
    candidates
        .into_iter()
        .filter(|(question, _)| {
            state.question(question.question).is_some_and(|current| {
                current.pending()
                    && state.runs.get(&question.run).is_some_and(|run| {
                        run.status == RunStatus::Waiting && run.question == Some(question.question)
                    })
            })
        })
        .collect()
}

/// What one send is asked as, beyond its content: who sends it, under which
/// command, and where it may land.
#[derive(Clone, Copy)]
struct SendInput<'a> {
    context: &'a CommandContext<'a>,
    arguments: &'a MessageSend,
    account: Id,
    command_id: Id,
    session: Id,
    is_group: bool,
    intended_thread: Option<Id>,
    files: &'a [neha_record::state::FileView],
}

/// What one send records, decided before anything is written.
struct SendPlan {
    /// The Message the send records.
    message: Id,
    /// The events, in record order.
    drafts: Vec<EventDraft>,
    /// Where the Message went, for the client's answer.
    targets: Vec<DispatchTarget>,
    /// The Bots whose queues the record wakes, in order.
    queued: Vec<Id>,
}

/// Plans what the send records: the Runs it queues or steers, the Questions
/// it answers or lets expire, and the Message itself, in record order.
async fn plan_send(
    input: &SendInput<'_>,
    route: &GroupRoute,
    cwd: Option<&str>,
    question_candidates: Vec<(QuestionView, RunView)>,
) -> Result<SendPlan, ApiError> {
    let SendInput {
        context,
        arguments,
        account,
        command_id,
        session,
        is_group,
        intended_thread,
        files,
    } = *input;
    // Only a supported UI locale is recorded; an unknown or malformed tag is
    // ignored instead of reaching a Run or its prompt.
    let locale = admission::normalize_locale(arguments.locale.as_deref()).map(str::to_owned);
    let answer_bots: HashSet<Id> = question_candidates
        .iter()
        .map(|(question, _)| question.bot)
        .collect();
    let routing_bots: Vec<Id> = route
        .bots
        .iter()
        .copied()
        .filter(|bot| !answer_bots.contains(bot))
        .collect();

    let mut drafts = Vec::new();
    let mut positions = BTreeMap::new();
    let mut question_answers = Vec::new();
    let mut queue_bots = Vec::new();
    let mut steered_runs: BTreeMap<Id, Id> = BTreeMap::new();
    let session_time_zone = context.presence.time_zone(account, session);
    // A User Message joins the Bot's one working Run when the User's mode is
    // steer and that Run is this Conversation's and this User's. A send that
    // names its own working directory starts its own Run: a steer cannot
    // change where an active Run works.
    let effective_mode = arguments.in_flight_mode.unwrap_or_else(|| {
        context.state.read().map_or_else(
            |_| InFlightMode::default(),
            |state| state.in_flight_mode(account),
        )
    });
    let may_steer = effective_mode == InFlightMode::Steer && cwd.is_none();
    for bot in &routing_bots {
        let steered = if may_steer {
            context.runs.active_run(*bot, arguments.chat).filter(|run| {
                context.state.read().is_ok_and(|state| {
                    state.runs.get(run).is_some_and(|run| {
                        run.chat == arguments.chat
                            && run.acting == account
                            && run.status == RunStatus::Running
                            // A quiet Watcher check posts nothing; a Message
                            // in the Chat neither joins nor interrupts it.
                            && !run.quiet
                            && (!is_group
                                || intended_thread
                                    .is_some_and(|thread| state.run_thread_id(run) == Some(thread)))
                    })
                })
            })
        } else {
            None
        };
        if let Some(run) = steered {
            steered_runs.insert(*bot, run);
            continue;
        }
        queue_bots.push(*bot);
        // Only a Bot that actually records a Run needs a queue position. The
        // send holds its admit lock, so this Conversation lane's active-Run
        // count is the place the new Run takes and cannot move before the write.
        let active = context
            .store
            .reader()
            .active_lane_run_count(*bot, arguments.chat)
            .await
            .map_err(store_error)?;
        let position = u32::try_from(active)
            .ok()
            .and_then(|active| active.checked_add(1))
            .ok_or_else(|| ApiError::internal("too many Runs are active"))?;
        positions.insert(*bot, position);
    }

    let mut question_expiries = Vec::new();
    for (question, run) in question_candidates {
        let due = {
            let state = context
                .state
                .read()
                .map_err(|_| ApiError::internal("state lock"))?;
            neha_bot::expiry::due_request_with(
                &state,
                &context.expiry,
                neha_record::state::waits::ExpirableWait::Question(question.question),
                None,
                None,
            )
        };
        if let Some(due) = due {
            question_expiries.push(due);
            continue;
        }
        let answer_text = neha_record::state::format_message_text(&arguments.text, files.iter());
        question_answers.push((question, run, answer_text));
    }

    let message_at = drafts.len();
    let message = Id::new();
    let mut run_ids = Vec::new();
    let mut queued = BTreeMap::new();
    for bot in &queue_bots {
        let run = Id::new();
        run_ids.push(run);
        let position = positions
            .get(bot)
            .copied()
            .ok_or_else(|| ApiError::internal("the queue position is missing"))?;
        queued.insert(*bot, (run, position));
        // Only an unaddressed top-level Message admits a silent answer. A
        // User who names a Bot, all Bots, or a Reply expects that Bot to
        // answer, so the Run keeps the ordinary reply path.
        let allow_silent = is_group
            && arguments.reply_to.is_none()
            && route.mentions.is_empty()
            && !route.all_bots
            && context
                .state
                .read()
                .map_err(|_| ApiError::internal("state lock"))?
                .bot_subscription(arguments.chat, *bot)
                == Some(GroupBotSubscription::NewThreads);
        drafts.push(admission::queued_draft(
            &NewRun {
                bot: *bot,
                run,
                chat: arguments.chat,
                message,
                command: command_id,
                acting: account,
                settles_command: false,
                session_time_zone: session_time_zone.clone(),
                locale: locale.clone(),
            },
            allow_silent,
        ));
        if let Some(cwd) = cwd {
            drafts.push(admission::context_draft(
                *bot,
                run,
                cwd,
                arguments.cwd_writable == Some(true),
                account,
            ));
        }
    }
    for run in steered_runs.values() {
        drafts.push(EventDraft::new(
            EventKind::RunSteered,
            Author::User(account),
            json!({"run": run, "message": message}),
        ));
    }
    let first_run = run_ids
        .first()
        .copied()
        .or_else(|| question_answers.first().map(|(_, run, _)| run.id));
    let mut message_draft =
        MessageDraft::user_send(account, arguments.chat, message, arguments.text.clone())
            .run(if is_group { None } else { first_run })
            .runs(run_ids)
            .mentions(route.mentions.clone())
            .all_bots(route.all_bots)
            .app_context(arguments.app_context.clone());
    message_draft = message_draft.files(arguments.files.clone());
    if let Some(reply) = arguments.reply_to {
        message_draft = message_draft.reply_to(reply);
    }
    drafts.insert(message_at, message_draft.into_draft());
    drafts.extend(
        question_expiries
            .iter()
            .copied()
            .map(neha_bot::expiry::expiry_draft),
    );
    for (question, run, text) in &question_answers {
        drafts.push(
            EventDraft::new(
                EventKind::QuestionDecided,
                Author::User(account),
                json!({
                    "question": question.question,
                    "run": run.id,
                    "user": account,
                    "message": message,
                    "decision": {"kind": "answered", "text": text},
                }),
            )
            .acting(account),
        );
    }
    let mut targets = Vec::new();
    for bot in &routing_bots {
        if let Some(run) = steered_runs.get(bot) {
            targets.push(DispatchTarget::Steered {
                bot: *bot,
                run: *run,
            });
        } else if let Some((run, position)) = queued.get(bot) {
            let busy_elsewhere = (*position == 1
                && context.runs.executing_main_count(*bot, Some(*run))
                    >= context.config.limits.max_concurrent_runs_per_bot as usize)
                .then_some(true);
            targets.push(DispatchTarget::Queued {
                bot: *bot,
                run: *run,
                position: *position,
                cwd: cwd.map(ToOwned::to_owned),
                busy_elsewhere,
            });
        }
    }
    targets.extend(
        question_answers
            .iter()
            .map(|(question, run, _)| DispatchTarget::Answered {
                bot: run.bot,
                run: run.id,
                question: question.question,
            }),
    );
    targets.extend(question_expiries.iter().map(|due| DispatchTarget::Expired {
        bot: due.bot(),
        run: due.run(),
        question: due.id(),
    }));
    if !is_group && targets.is_empty() {
        return Err(ApiError::internal("a Chat send has no target"));
    }
    let mut woken = queue_bots;
    woken.extend(question_answers.iter().map(|(_, run, _)| run.bot));
    woken.extend(question_expiries.iter().map(|due| due.bot()));
    woken.sort_unstable();
    woken.dedup();
    Ok(SendPlan {
        message,
        drafts,
        targets,
        queued: woken,
    })
}

async fn pending_question_candidates(
    store: &ProjectedStore,
    state: neha_record::state::StateRef<'_>,
    chat: Id,
    account: Id,
    thread: Option<Id>,
) -> Result<Vec<(QuestionView, RunView)>, ApiError> {
    // The projection names this Conversation's pending Questions without
    // walking the Hot Question map; Hot stays the authority for the answer
    // path and rechecks each row under the same read that clones it.
    let ids = store
        .reader()
        .pending_question_ids(chat)
        .await
        .map_err(store_error)?;
    let state = state.read().map_err(|_| ApiError::internal("state lock"))?;
    let group = state.is_threaded_container(chat);
    if group && thread.is_none() {
        return Ok(Vec::new());
    }
    let mut candidates: Vec<(QuestionView, RunView)> = Vec::new();
    for id in ids {
        let Some(question) = state.questions.get(&id) else {
            continue;
        };
        let eligible = if group {
            state
                .container_role(chat, account)
                .is_some_and(|role| role.includes(GroupRole::Post))
        } else {
            question.acting == account && state.can_use_bot(question.bot, account).is_some()
        };
        if !eligible || !question.pending() {
            continue;
        }
        let Some(run) = state.runs.get(&question.run) else {
            continue;
        };
        if group && state.run_thread_id(run) != thread {
            continue;
        }
        if run.status == RunStatus::Waiting && run.question == Some(question.question) {
            candidates.push((question.clone(), run.clone()));
        }
    }
    candidates.sort_by_key(|(question, _)| question.seq);
    Ok(candidates)
}

/// The services a Bot's handoff writes through.
pub(crate) struct HandoffDeps<'a> {
    pub(crate) store: &'a ProjectedStore,
    pub(crate) state: neha_record::state::StateRef<'a>,
    pub(crate) runtime: &'a SharedRuntime,
    pub(crate) groups: &'a GroupLocks,
    pub(crate) runs: &'a RunQueue,
}

/// What one Bot hands another: from which Run, to which Bot, and what it says.
pub(crate) struct HandoffRequest<'a> {
    pub(crate) token: &'a neha_record::state::BotToken,
    pub(crate) chat: Id,
    pub(crate) to: Id,
    pub(crate) text: String,
    pub(crate) file: Option<Id>,
}

/// Sends an ordinary Bot Message that hands work to another Bot in the same Group.
pub(crate) async fn bot_handoff_message(
    deps: HandoffDeps<'_>,
    request: HandoffRequest<'_>,
    command: Id,
    max_thread_handoffs: u32,
) -> Result<Outcome, ApiError> {
    let HandoffDeps {
        store,
        state,
        runtime,
        groups,
        runs,
    } = deps;
    let HandoffRequest {
        token,
        chat,
        to,
        text,
        file,
    } = request;
    if chat != token.chat {
        return Err(ApiError::forbidden(
            "a Bot's run token is bound to its own Conversation",
        ));
    }
    if to == token.bot {
        return Err(ApiError::invalid_argument(
            "a Bot cannot hand work to itself",
        ));
    }
    if text.trim().is_empty() && file.is_none() {
        return Err(ApiError::invalid_argument("a handoff needs text or a File"));
    }
    let fingerprint = format!(
        "bot.handoff:{}:{chat}:{to}:{}:{}",
        token.run,
        file.map_or_else(String::new, |file| file.to_string()),
        text
    );
    if let Some(record) = existing(store, command, &fingerprint).await? {
        let mut outcome = existing_outcome(store, command, record).await?;
        outcome.queued = vec![to];
        return Ok(outcome);
    }
    ensure_bot_token_live(state, runtime, token)?;
    let mut plan = LockPlan::new();
    plan.lock_group(groups, chat).await;
    plan.admit(runs, to).await;
    let bots = std::collections::BTreeSet::from([token.bot, to]);
    for bot in &bots {
        plan.gate(runs, *bot).await;
    }
    ensure_bot_token_live(state, runtime, token)?;
    if let Some(record) = existing(store, command, &fingerprint).await? {
        plan.release();
        let mut outcome = existing_outcome(store, command, record).await?;
        outcome.queued = vec![to];
        return Ok(outcome);
    }
    let file_in_scope = match file {
        Some(file) => store
            .reader()
            .files_in_scope(chat, vec![file])
            .await
            .map_err(store_error)?
            .contains_key(&file),
        None => true,
    };
    let source_message_id = {
        let state = state.read().map_err(|_| ApiError::internal("state lock"))?;
        state
            .runs
            .get(&token.run)
            .filter(|run| run.chat == chat && run.bot == token.bot && run.acting == token.acting)
            .map(|run| run.message)
    };
    let source_message = match source_message_id {
        Some(message_id) => store
            .reader()
            .steer_messages(chat, vec![message_id])
            .await
            .map_err(store_error)?
            .messages
            .remove(&message_id),
        None => None,
    };
    let (message, target_run, handoff, thread, locale) = {
        let state = state.read().map_err(|_| ApiError::internal("state lock"))?;
        let run = state
            .runs
            .get(&token.run)
            .cloned()
            .ok_or_else(|| ApiError::not_found("no such Run"))?;
        if run.chat != chat || run.bot != token.bot || run.acting != token.acting {
            return Err(ApiError::forbidden(
                "the run token no longer names this Run",
            ));
        }
        // A handoff stays inside the source Thread and needs both Bot Grants there.
        if !state.is_threaded_container(chat) || !state.reads_container(chat, token.acting) {
            return Err(ApiError::not_found("no such Group"));
        }
        if state.container_archived(chat)
            || !state
                .container_role(chat, token.acting)
                .is_some_and(|role| role.includes(neha::record::GroupRole::Post))
        {
            return Err(ApiError::forbidden(
                "the acting User cannot post in the Group",
            ));
        }
        let has_bot = |bot: Id| state.bot_container_role(chat, bot).is_some();
        if !has_bot(token.bot) || !has_bot(to) {
            return Err(ApiError::not_found("no such Group Bot"));
        }
        if file.is_some() && !file_in_scope {
            return Err(ApiError::invalid_argument(
                "a handoff File must belong to the same Group",
            ));
        }
        let source =
            source_message.ok_or_else(|| ApiError::internal("the source Message is gone"))?;
        let (root, mut path, hop) = source.handoff.map_or_else(
            || (source.id, vec![token.bot], 0),
            |handoff| (handoff.root, handoff.path, handoff.hop),
        );
        let thread = source.thread_id;
        let hop = hop
            .checked_add(1)
            .filter(|hop| *hop <= neha::record::MAX_HANDOFF_HOPS)
            .ok_or_else(|| {
                ApiError::invalid_argument("a request has at most thirty-two handoffs")
            })?;
        // One bounded revisit lets a chain return to its original Bot, e.g.
        // A -> B -> A. A second return is ping-pong: the tool refuses it and
        // tells the Model to finish the work itself instead of relaying it.
        if path.iter().filter(|visited| **visited == to).count() >= 2 {
            return Err(ApiError::invalid_argument(
                "this handoff returns to a Bot that already left the chain twice; stop \
                 delegating, pull the context you need (Canvas, Library, or Thread history), and \
                 deliver the result yourself",
            ));
        }
        path.push(to);
        let message = Id::new();
        let target_run = Id::new();
        let handoff = neha::record::Handoff {
            root,
            hop,
            path,
            command,
        };
        (message, target_run, handoff, thread, run.locale.clone())
    };
    let position = store
        .reader()
        .active_lane_run_count(to, chat)
        .await
        .map_err(store_error)?
        .checked_add(1)
        .and_then(|position| u32::try_from(position).ok())
        .ok_or_else(|| ApiError::internal("too many Runs are active"))?;
    // The append-only cursor projection records every recorded Message cursor,
    // so the budget counts a repeated ID exactly once per record write without
    // scanning the resident Hot history.
    let automatic = store
        .reader()
        .handoff_count(HandoffBudgetRequest { chat, thread })
        .await
        .map_err(store_error)?;
    if automatic >= u64::from(max_thread_handoffs) {
        return Err(ApiError::invalid_argument(
            "a Thread has too many automatic handoffs until a User writes",
        ));
    }
    let mut message_draft = MessageDraft::handoff(
        token.bot,
        token.acting,
        chat,
        message,
        text,
        token.run,
        handoff.clone(),
    )
    .target(target_run, to);
    if let Some(file) = file {
        message_draft = message_draft.files(vec![file]);
    }
    let allow_silent = false;
    let drafts = vec![
        message_draft.into_draft(),
        admission::queued_draft(
            &NewRun {
                bot: to,
                run: target_run,
                chat,
                message,
                command,
                acting: token.acting,
                settles_command: false,
                session_time_zone: None,
                locale,
            },
            allow_silent,
        ),
    ];
    let result = json!({
        "message": message,
        "run": target_run,
        "bot": to,
        "handoff": handoff,
        "position": position,
        "silent": true,
    });
    let appended = append(
        store,
        command,
        fingerprint,
        drafts,
        Some(result.clone()),
        None,
    )
    .await?;
    if appended.existing {
        plan.release();
        let mut outcome = recorded_outcome(store, command).await?;
        outcome.queued = vec![to];
        return Ok(outcome);
    }
    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result,
        queued: vec![to],
        events: appended.events,
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn app_context_vault_fields_are_clearing_owners() {
        fn clearing<T: zeroize::Zeroize + zeroize::ZeroizeOnDrop>() {}
        clearing::<crate::vault::SecretString>();

        let fields: Vec<crate::vault::SecretString> =
            crate::vault::scrub_field_values(None, "app-context-secret")
                .expect("the legacy value decodes");
        let mut builder = crate::vault::SecretSet::builder();
        for value in fields {
            builder.add_secret(&value);
        }
        let scrubber = builder.build();
        let scrubbed = scrubber.scrub_text("app-context-secret is here");
        assert!(!scrubbed.contains("app-context-secret"));
        assert!(scrubbed.contains(crate::vault::REDACTED));
    }
}
