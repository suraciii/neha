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
use std::time::Instant;

use neha::error::ErrorCode;
use neha::id::Id;
use neha::record::{
    Author, EventDraft, EventKind, GroupBotSubscription, GroupRole, InFlightMode, RunOrigin,
    ThreadArchiveSource, ThreadArchived,
};
use neha::routing::{PublicSnapshotKind, classify_public_snapshot_path};
use neha::surface::{CommandCall, DispatchTarget, MessageSend, MessageSendResult};
use reqwest::Url;
use serde_json::{Value, json};

use crate::commands::bot_template_fetch::fetch_template_url;
use crate::commands::{
    GroupLocks, Outcome, SendEnv, append, append_confirming, ensure_bot_token_live, existing,
    existing_outcome, json_error, message_bot, recorded_outcome,
};
use crate::commit::store_error;
use crate::dispatch::locks::LockPlan;
use crate::error::ApiError;
use crate::identity::Account;
use crate::workers::{ClaimedQueuedBind, DeferredComputerWake, HandOffReceipt};
use neha_bot::run::RunQueue;
use neha_bot::run::admission::{self, NewRun};
use neha_bot::runtime::SharedRuntime;
use neha_record::conversation::access::{
    require_group_file, require_readable_conversation, require_reply,
};
use neha_record::conversation::drafts::MessageDraft;
use neha_record::conversation::route::{GroupRoute, resolve_group_route};
use neha_record::state::waits::{ActiveWait, active_waits_for_chat};
use neha_record::state::{QuestionView, RunStatus, RunView, State, StateAccess};
use neha_record_sql::store::read::HandoffBudgetRequest;
use neha_record_sql::store::{CommandRecord, ProjectedStore};

/// The stable wire code a voice delegation is refused with while the target
/// Chat waits on an Approval, a Credential request, or a screen wait.
pub(crate) const VOICE_DELEGATION_BLOCKED: &str = "voice_delegation_blocked";

/// The sentence a [`VOICE_DELEGATION_BLOCKED`] refusal carries.
const VOICE_DELEGATION_BLOCKED_MESSAGE: &str =
    "the Bot is waiting for an answer on screen; answer it before delegating by voice";

/// Returns whether `error` is the refusal from the voice delegation guard.
///
/// A voice caller maps this one refusal to the stable
/// [`VOICE_DELEGATION_BLOCKED`] voice error; every other failure keeps its own
/// meaning.
pub(crate) fn is_voice_delegation_blocked(error: &ApiError) -> bool {
    error.code() == ErrorCode::Conflict && error.message() == VOICE_DELEGATION_BLOCKED_MESSAGE
}

/// The authority that a voice delegation records nothing while the target Chat
/// waits on a person for something voice may not decide.
///
/// The guard runs inside the locked send, after [`stable_lock_plan`] holds the
/// target Bot's admit and gate and after the replay check, and before any
/// template import, Run plan, or append. Every writer that opens an Approval,
/// Credential request, or screen wait holds the same Bot gate, so a wait either
/// already exists when the guard reads State and blocks the send, or is
/// recorded only after the Message commits. A Question does not block: the
/// listener answers a sole Question through `QuestionDecide` instead.
#[derive(Clone, Copy, Debug)]
pub(crate) struct VoiceDelegationGuard;

impl VoiceDelegationGuard {
    /// Refuses the send while the Chat waits on an Approval, Credential
    /// request, or screen wait.
    fn check(self, state: neha_record::state::StateRef<'_>, chat: Id) -> Result<(), ApiError> {
        let state = state.read().map_err(|_| ApiError::internal("state lock"))?;
        let Some((run, wait)) = active_waits_for_chat(&*state, chat)
            .into_iter()
            .find(|(_, wait)| !matches!(wait, ActiveWait::Question(_)))
        else {
            return Ok(());
        };
        Err(voice_delegation_blocked(run, wait))
    }
}

fn voice_delegation_blocked(run: Id, wait: ActiveWait) -> ApiError {
    tracing::info!(
        target: "neha::voice",
        event = "voice.delegation.blocked",
        run_id = %run,
        wait = wait.kind(),
        "a voice delegation was refused while the Chat waits on screen"
    );
    ApiError::conflict(VOICE_DELEGATION_BLOCKED_MESSAGE).with_wire_code(VOICE_DELEGATION_BLOCKED)
}

/// Everything about a send besides its content and authority: where it came
/// from and which guard its record must pass.
#[derive(Clone, Copy, Default)]
struct SendMode {
    source_channel: Option<neha::record::MessageSourceChannel>,
    voice_guard: Option<VoiceDelegationGuard>,
}

/// Sends one User Message to its Chat or Group and starts the Runs it names.
pub(crate) async fn message_send(
    context: &SendEnv<'_>,
    account: &Account,
    session: Id,
    command_id: Id,
    fingerprint: String,
    arguments: MessageSend,
    source_channel: Option<neha::record::MessageSourceChannel>,
) -> Result<Outcome, ApiError> {
    message_send_inner(
        context,
        account,
        session,
        command_id,
        fingerprint,
        arguments,
        SendMode {
            source_channel,
            voice_guard: None,
        },
    )
    .await
}

/// Sends one Message a native voice Talker delegates to its Bot.
///
/// The transaction is the ordinary Message send, with one authority added: no
/// Message or Run is recorded while the target 1:1 Chat waits on an Approval,
/// a Credential request, or a screen wait. The fingerprint covers the same
/// `MessageSend` command an ordinary send records, so a retry replays and a
/// changed retry conflicts. The caller wakes the Bots in [`Outcome::queued`];
/// a replay returns none.
pub(crate) async fn message_send_voice(
    context: &SendEnv<'_>,
    account: &Account,
    session: Id,
    command_id: Id,
    arguments: MessageSend,
) -> Result<Outcome, ApiError> {
    let fingerprint = crate::commands::fingerprint(&CommandCall::MessageSend(arguments.clone()))?;
    message_send_inner(
        context,
        account,
        session,
        command_id,
        fingerprint,
        arguments,
        SendMode {
            source_channel: None,
            voice_guard: Some(VoiceDelegationGuard),
        },
    )
    .await
}

async fn message_send_inner(
    context: &SendEnv<'_>,
    account: &Account,
    session: Id,
    command_id: Id,
    fingerprint: String,
    arguments: MessageSend,
    mode: SendMode,
) -> Result<Outcome, ApiError> {
    let SendMode {
        source_channel,
        voice_guard,
    } = mode;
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
    if !context
        .deployment
        .member_active(context.core, account.id)
        .await?
    {
        return Err(ApiError::forbidden(
            "the acting User is no longer a Member of this Space",
        ));
    }
    if let Some(record) = existing(context.core.store, command_id, &fingerprint).await? {
        return answered_send(context, command_id, account, arguments.chat, record).await;
    }
    if arguments.text.contains('\0') {
        return Err(ApiError::invalid_argument("a Message cannot contain NUL"));
    }
    if arguments.files.is_empty() && arguments.text.trim().is_empty() {
        return Err(ApiError::invalid_argument("a Message needs text or a File"));
    }
    let is_group = context
        .core
        .state
        .read()
        .map_err(|_| ApiError::internal("state lock"))?
        .is_threaded_container(arguments.chat);
    if voice_guard.is_some() && is_group {
        // The Chat is the unit a voice session opens, and a Chat's Runs all
        // share its one Bot: that is what makes the held Bot gate cover every
        // wait the guard reads. A Group can carry Runs of other Bots.
        return Err(ApiError::invalid_argument(
            "a voice delegation is recorded only in a 1:1 Chat",
        ));
    }
    let lookups = load_send_lookups(context.core.store, &arguments, is_group).await?;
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
            .core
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
            context.core.state,
            arguments.chat,
            account.id,
            !arguments.files.is_empty(),
            lookups.files_in_scope,
        )?;
        vec![bot.id]
    };
    // A text-only Message to the Primary Bot that names one of this Space's
    // public template links is fetched before the per-Bot send locks are
    // taken. The fetch, validation, scan, and canonicalization stay in memory;
    // nothing is stored or staged until the locked path below confirms the
    // Message still applies.
    let prefetched_template_url = if !is_group && arguments.files.is_empty() {
        prepare_primary_template_url_import(context, account.id, arguments.chat, &arguments.text)
            .await
    } else {
        None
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
    if let Some(record) = existing(context.core.store, command_id, &fingerprint).await? {
        // Release before the answer: a recorded send whose Runs are still
        // queued waits for them, and they wait for these locks.
        plan.release();
        return answered_send(context, command_id, account, arguments.chat, record).await;
    }
    if let Some(guard) = voice_guard {
        guard.check(context.core.state, arguments.chat)?;
    }
    // The admit lock makes this the Bot's final Computer for the start event.
    // A queued run checks the same capability again when it actually starts.
    // The lock plan above holds the per-Bot admits and gates; assignments
    // follow in the order documented on `Locks`.
    let _assignment = if !is_group && arguments.cwd.is_some() {
        Some(context.core.locks.computer_assignments().await)
    } else {
        None
    };
    let restore_thread = if is_group && let Some(thread_id) = intended_thread {
        context
            .core
            .store
            .reader()
            .thread(Some(arguments.chat), thread_id)
            .await
            .map_err(store_error)?
            .filter(|view| view.archived_at.is_some())
            .map(|view| view.id)
    } else {
        None
    };
    if restore_thread.is_some() {
        crate::commands::require_thread_archive_writable(context.core.store).await?;
    }
    let cwd = resolve_cwd(context, &arguments, &initial_bots)?;
    #[cfg(feature = "test-support")]
    crate::commands::test_support::send_pause::before_append(command_id).await;

    let route = if is_group {
        let state = context
            .core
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
            context.core.state,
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

    // A `.neha-bot` File sent to the acting User's Primary Bot is an import
    // offer, not a prompt: a valid, clean template becomes a Primary Bot
    // `bot_template` Card in the same append as the User Message, and no Run
    // is queued. An invalid, unreadable, or hard-blocked File falls through to
    // the ordinary send path so the attachment still reaches the Bot.
    if !is_group
        && let Some((primary_bot, card)) =
            prepare_primary_template_import(context, account.id, arguments.chat, &lookups.files)
                .await?
    {
        return send_template_import(
            context,
            account,
            &arguments,
            command_id,
            fingerprint,
            &mut plan,
            primary_bot,
            card,
            source_channel,
        )
        .await;
    }
    // A text-only Message to the Primary Bot that carries one of this Space's
    // public template links is the same import offer: the first matching link
    // is fetched under the outbound policy, and a clean valid template becomes
    // an Import Card in the same append with no Run queued. Every failure
    // falls through to the ordinary send below, so a link never blocks the
    // Message or leaks what was fetched.
    if !is_group
        && arguments.files.is_empty()
        && let Some(prepared) = prefetched_template_url
        && primary_template_url_still_applies(
            context,
            account.id,
            arguments.chat,
            &arguments.text,
            prepared.primary_bot,
        )
        && let Some((primary_bot, card)) =
            finalize_primary_template_url_import(context, prepared).await
    {
        return send_template_import(
            context,
            account,
            &arguments,
            command_id,
            fingerprint,
            &mut plan,
            primary_bot,
            card,
            source_channel,
        )
        .await;
    }

    // A candidate cloned before the gates may have been answered by another
    // device while this command waited. Only still-pending Questions are
    // answered here; a lost candidate falls back to its Bot's normal route.
    let question_candidates = {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        still_pending(&state, question_candidates)
    };
    let mut recorded = plan_send(
        &SendInput {
            context,
            arguments: &arguments,
            account: account.id,
            command_id,
            session,
            is_group,
            intended_thread,
            files: &lookups.files,
            source_channel,
            restore_thread,
        },
        &route,
        cwd.as_deref(),
        question_candidates,
    )
    .await?;
    // Atomically fence every Run this Message intends to yield before staging
    // its queue seat in the background and committing its end. If a Worker
    // connected between `plan_send` and here, `try_claim_queued_bind` returns
    // `None` and this Message simply queues behind the now-executing Run
    // instead of cancelling live work or duplicating Computer actions.
    // Otherwise, the seat reserves demand immediately while the wake stays
    // uncommitted until `append_confirming` lands (both guards auto-rollback
    // on error, duplicate delivery, or future cancellation).
    let planned_yields = std::mem::take(&mut recorded.yields);
    let mut active_yields: Vec<DeferredComputerWake> = Vec::new();
    let mut claimed_binds: Vec<ClaimedQueuedBind<'_>> = Vec::new();
    let mut receipts: Vec<HandOffReceipt<'_>> = Vec::new();
    let mut unclaimed_bots: HashSet<Id> = HashSet::new();
    if !planned_yields.is_empty()
        && let Some(worker) = context.computers.worker.map(AsRef::as_ref)
    {
        for wake in planned_yields {
            let Some(claim) = worker.try_claim_queued_bind(wake.yielded_run_id, wake.computer)
            else {
                unclaimed_bots.insert(wake.bot_id);
                continue;
            };
            let Some(receipt) =
                worker.hand_off_queued_run_to_background(wake.computer, wake.clone())
            else {
                unclaimed_bots.insert(wake.bot_id);
                drop(claim);
                continue;
            };
            active_yields.push(wake);
            claimed_binds.push(claim);
            receipts.push(receipt);
        }
        if !unclaimed_bots.is_empty() {
            for target in &mut recorded.targets {
                if let DispatchTarget::Queued {
                    bot,
                    run,
                    position,
                    busy_elsewhere,
                    ..
                } = target
                    && unclaimed_bots.contains(bot)
                {
                    *position = position.saturating_add(1);
                    *busy_elsewhere = (*position == 1
                        && context.core.runs.executing_main_count(*bot, Some(*run))
                            >= context.core.effective_max_concurrent_runs_per_bot() as usize)
                        .then_some(true);
                }
            }
        }
        if !active_yields.is_empty() {
            let ends = yielded_end_drafts(context, &active_yields).await?;
            recorded.drafts.splice(0..0, ends);
        }
    }
    let result = serde_json::to_value(MessageSendResult {
        message: recorded.message,
        sender: account.id,
        targets: recorded.targets,
    })
    .map_err(json_error)?;
    let appended = append_confirming(
        context.core.store,
        account.id,
        command_id,
        fingerprint,
        recorded.drafts,
        Some(result.clone()),
        Vec::new(),
    )
    .await?;
    if appended.existing {
        // A duplicate delivery recorded this command first: dropping our
        // uncommitted `receipts` and `claimed_binds` retracts only this
        // delivery's staged entries without touching the first delivery's
        // committed wake.
        drop(receipts);
        drop(claimed_binds);
        plan.release();
        return recorded_outcome(context.core.store, command_id).await;
    }
    // The yielded Runs ended in this batch: commit the bind claims so a
    // connecting Worker can never hand out a live channel for them, promote
    // the staged wakes now that `[RunFinished(R1), MessageAdded(M2), RunQueued(R2)]`
    // has committed, and tell the ended executions to exit.
    for claim in claimed_binds {
        claim.commit();
    }
    for receipt in receipts {
        receipt.commit();
    }
    if !active_yields.is_empty() {
        crate::commands::cleanup::release_ended_executions(
            context.core.runs,
            context.computers.screens,
            &appended.events,
        );
    }
    // A human Message is the answer a process loop waits for, so it resets
    // the automatic-wake budget of its ownership domain at commit time: even
    // a Group or Board Message that names no Bot, and one whose Run is still
    // queued, lifts the budget for the next turn.
    neha_bot::process_events::clear_auto_wakes(
        context.core.store.backend(),
        arguments.chat,
        intended_thread,
        account.id,
    )
    .await;
    crate::commands::deferred_wake::reset_scope_core(context.core, arguments.chat, intended_thread)
        .await;

    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result,
        queued: recorded.queued,
        events: appended.events,
    })
}

/// Returns the acting User's Primary Bot when `chat` is that User's 1:1 Chat
/// with it.
fn primary_bot_chat(context: &SendEnv<'_>, account: Id, chat: Id) -> Result<Option<Id>, ApiError> {
    let state = context
        .core
        .state
        .read()
        .map_err(|_| ApiError::internal("state lock"))?;
    let Some(primary_bot) = state.primary_bot(account) else {
        return Ok(None);
    };
    let Some(chat_view) = state.chats.get(&chat) else {
        return Ok(None);
    };
    if chat_view.owner != account || chat_view.bot != primary_bot {
        return Ok(None);
    }
    Ok(Some(primary_bot))
}

/// Builds and validates the Primary Bot import Card for one clean template.
///
/// Returns `None` when the Card reference or the Card itself fails
/// validation, so a malformed offer is refused instead of staged.
fn template_import_card(
    template: &neha::template::BotTemplate,
    scan: &neha::template::TemplateSecretScan,
    file: String,
    size: u64,
) -> Result<Option<neha::record::CardData>, ApiError> {
    let reference = neha::record::BotTemplateCardReference {
        mode: neha::record::BotTemplateCardMode::Import,
        summary: neha::template::BotTemplateSummary::of(template, scan),
        file,
        size,
        excluded_notes: 0,
        excluded_plugins: 0,
    };
    if reference.validate().is_err() {
        return Ok(None);
    }
    let input = serde_json::to_value(&reference).map_err(json_error)?;
    let card = neha::record::CardData {
        kind: neha::record::BOT_TEMPLATE_CARD_KIND.to_owned(),
        file: None,
        input: Some(input),
        result: None,
        csp: None,
        server: None,
        permissions: None,
        question: None,
    };
    if card.validate().is_err() {
        return Ok(None);
    }
    Ok(Some(card))
}

/// Reads the first `.neha-bot` File sent to the acting User's Primary Bot.
///
/// Returns the Primary Bot and its import Card only when the File's bytes
/// parse as a valid `BotTemplate` with no hard-blocked credential and the
/// Card validates. Any other outcome returns `None` so the send continues as
/// an ordinary message: a malformed or unsafe attachment is never silently
/// turned into an import offer.
async fn prepare_primary_template_import(
    context: &SendEnv<'_>,
    account: Id,
    chat: Id,
    files: &[neha_record::state::FileView],
) -> Result<Option<(Id, neha::record::CardData)>, ApiError> {
    let Some(primary_bot) = primary_bot_chat(context, account, chat)? else {
        return Ok(None);
    };
    let Some(file) = files.iter().find(|file| {
        file.name
            .ends_with(neha::template::BOT_TEMPLATE_FILE_SUFFIX)
    }) else {
        return Ok(None);
    };
    if file.size > neha::template::MAX_BOT_TEMPLATE_BYTES as u64 {
        return Ok(None);
    }
    let file = file.clone();
    let Ok(bytes) = context.files.blobs.get(&file.sha256).await else {
        return Ok(None);
    };
    let Ok(template) = neha::template::parse_bot_template(&bytes) else {
        return Ok(None);
    };
    let scan = neha::template::scan_template_secrets(&template);
    if scan.hard_blocked() {
        return Ok(None);
    }
    let Ok(canonical) = template.to_canonical_bytes() else {
        return Ok(None);
    };
    let digest = neha::blob::digest(&canonical);
    context
        .files
        .blobs
        .put_bot_template(&digest, &canonical)
        .await
        .map_err(|error| ApiError::internal(error.to_string()))?;
    let Some(card) = template_import_card(&template, &scan, digest, canonical.len() as u64)? else {
        return Ok(None);
    };
    Ok(Some((primary_bot, card)))
}

/// One clean public template link fetched before the per-Bot send locks.
///
/// The bytes are kept in memory so the locked path can store and stage them
/// only after it re-confirms the Message still names this Space's Primary Bot
/// Chat. Nothing here writes a blob or a Card.
struct PreparedTemplateUrlImport {
    /// The acting User's Primary Bot the Message was addressed to.
    primary_bot: Id,
    /// The canonical bytes' lowercase hex SHA-256 digest.
    digest: String,
    /// The canonical bytes' length.
    size: u64,
    /// The canonical `.neha-bot` bytes.
    canonical: Vec<u8>,
    /// The parsed, validated template.
    template: neha::template::BotTemplate,
    /// The scan that found no hard-blocked credential.
    scan: neha::template::TemplateSecretScan,
}

/// Matches and fetches the first public Bot template link in a text-only
/// Message to the acting User's Primary Bot, before the per-Bot send locks.
///
/// Returns a clean candidate only when the Message names this Space's
/// configured public-pages origin in its `/t/` page form, the fetched bytes
/// parse as a valid template, and the scan finds no hard-blocked credential.
/// Any other outcome returns `None` so the Message continues as an ordinary
/// send without touching the store: an unrecognized link, a fetch refusal or
/// failure, or a malformed or hard-blocked template never blocks the Message
/// or creates an offer.
async fn prepare_primary_template_url_import(
    context: &SendEnv<'_>,
    account: Id,
    chat: Id,
    text: &str,
) -> Option<PreparedTemplateUrlImport> {
    let url = find_public_template_link(context, text)?;
    let primary_bot = primary_bot_chat(context, account, chat).ok().flatten()?;
    let bytes = fetch_template_url(&context.core.config.policy.security, url.as_str())
        .await
        .ok()?;
    let template = neha::template::parse_bot_template(&bytes).ok()?;
    let scan = neha::template::scan_template_secrets(&template);
    if scan.hard_blocked() {
        return None;
    }
    let canonical = template.to_canonical_bytes().ok()?;
    let digest = neha::blob::digest(&canonical);
    let size = canonical.len() as u64;
    Some(PreparedTemplateUrlImport {
        primary_bot,
        digest,
        size,
        canonical,
        template,
        scan,
    })
}

/// Whether a pre-fetched public template import still applies once the
/// per-Bot send locks are held.
///
/// The link must still match this Space's public origin, and the Chat must
/// still be the acting User's 1:1 Chat with the same Primary Bot; the route
/// itself is resolved under the locks just before this check.
fn primary_template_url_still_applies(
    context: &SendEnv<'_>,
    account: Id,
    chat: Id,
    text: &str,
    primary_bot: Id,
) -> bool {
    find_public_template_link(context, text).is_some()
        && primary_bot_chat(context, account, chat).ok().flatten() == Some(primary_bot)
}

/// Stores one pre-fetched clean template and builds its Import Card under the
/// send locks.
///
/// The Card is validated before the blob is written, so a malformed offer
/// stores nothing. Any storage or Card failure returns `None` so the Message
/// continues as an ordinary send without staging a Card.
async fn finalize_primary_template_url_import(
    context: &SendEnv<'_>,
    prepared: PreparedTemplateUrlImport,
) -> Option<(Id, neha::record::CardData)> {
    let PreparedTemplateUrlImport {
        primary_bot,
        digest,
        size,
        canonical,
        template,
        scan,
    } = prepared;
    let card = template_import_card(&template, &scan, digest.clone(), size)
        .ok()
        .flatten()?;
    context
        .files
        .blobs
        .put_bot_template(&digest, &canonical)
        .await
        .ok()?;
    Some((primary_bot, card))
}

/// Returns the first URL in `text` that names one of this Space's public Bot
/// template pages.
///
/// A link matches only when public Pages are enabled for this deployment, its
/// origin is the configured public-pages origin, its path classifies as a
/// `/t/<token>` or `/t/<space_id>/<token>` template page (not a `/download`
/// link), and a space-scoped link names this Space. Other URLs are ignored.
fn find_public_template_link(context: &SendEnv<'_>, text: &str) -> Option<Url> {
    if !context
        .core
        .config
        .public_pages_enabled(context.core.deployment)
    {
        return None;
    }
    let origin = Url::parse(context.core.config.public_pages.origin.as_deref()?).ok()?;
    let own_space = context.core.space_id.parse::<Id>().ok();
    for candidate in url_candidates(text) {
        let Ok(url) = Url::parse(candidate) else {
            continue;
        };
        if !url.username().is_empty() || url.password().is_some() {
            continue;
        }
        if !same_origin(&origin, &url) {
            continue;
        }
        let Some(snapshot) = classify_public_snapshot_path(url.path()) else {
            continue;
        };
        if snapshot.kind() != PublicSnapshotKind::Template || snapshot.download() {
            continue;
        }
        if let Some(link_space) = snapshot.space_id()
            && own_space != Some(link_space)
        {
            continue;
        }
        return Some(url);
    }
    None
}

/// Whether two absolute URLs have the same scheme, host, and port.
fn same_origin(expected: &Url, url: &Url) -> bool {
    expected.scheme() == url.scheme()
        && expected
            .host_str()
            .zip(url.host_str())
            .is_some_and(|(expected, host)| expected.eq_ignore_ascii_case(host))
        && expected.port_or_known_default() == url.port_or_known_default()
}

/// Returns the candidate URL substrings in one Message text.
///
/// A candidate starts at an ASCII `http://` or `https://` that does not
/// continue an earlier ASCII word, and ends at whitespace, control or
/// non-ASCII text, or a surrounding quote or angle bracket. Trailing sentence
/// punctuation is trimmed, so a link in prose or simple Markdown still parses.
fn url_candidates(text: &str) -> Vec<&str> {
    let bytes = text.as_bytes();
    let mut candidates = Vec::new();
    let mut cursor = 0;
    while let Some(offset) = scheme_offset(&bytes[cursor..]) {
        let start = cursor + offset;
        let previous = start
            .checked_sub(1)
            .and_then(|index| bytes.get(index).copied());
        if previous
            .is_some_and(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'-' | b'.'))
        {
            cursor = start + 1;
            continue;
        }
        let end = url_token_end(bytes, start);
        let candidate = text[start..end].trim_end_matches(|character: char| {
            matches!(
                character,
                '.' | ',' | ';' | ':' | '!' | '?' | ')' | ']' | '}' | '>' | '"' | '\''
            )
        });
        if !candidate.is_empty() {
            candidates.push(candidate);
        }
        cursor = end.max(start + 1);
    }
    candidates
}

/// Returns the offset of the first ASCII `http://` or `https://` in `bytes`.
fn scheme_offset(bytes: &[u8]) -> Option<usize> {
    (0..bytes.len()).find(|&index| {
        let rest = &bytes[index..];
        (rest.len() >= 8 && rest[..8].eq_ignore_ascii_case(b"https://"))
            || (rest.len() >= 7 && rest[..7].eq_ignore_ascii_case(b"http://"))
    })
}

/// Returns the end offset of the URL token that starts at `start`.
fn url_token_end(bytes: &[u8], start: usize) -> usize {
    let mut end = start;
    while let Some(&byte) = bytes.get(end) {
        let allowed =
            byte.is_ascii_graphic() && !matches!(byte, b'"' | b'\'' | b'<' | b'>' | b'`' | b'\\');
        if !allowed {
            break;
        }
        end += 1;
    }
    end
}

/// Records one Primary Bot template import offer in a single append.
///
/// The User Message and the Primary Bot's Import Card commit together with
/// the command result, and no Run is queued.
#[allow(clippy::too_many_arguments)]
async fn send_template_import(
    context: &SendEnv<'_>,
    account: &Account,
    arguments: &MessageSend,
    command_id: Id,
    fingerprint: String,
    plan: &mut LockPlan,
    primary_bot: Id,
    card: neha::record::CardData,
    source_channel: Option<neha::record::MessageSourceChannel>,
) -> Result<Outcome, ApiError> {
    let message = Id::new();
    let mut message_draft =
        MessageDraft::user_send(account.id, arguments.chat, message, arguments.text.clone())
            .run(None)
            .runs(Vec::new())
            .mentions(Vec::new())
            .all_bots(false)
            .app_context(arguments.app_context.clone())
            .files(arguments.files.clone())
            .with_source_channel(source_channel);
    if let Some(reply) = arguments.reply_to {
        message_draft = message_draft.reply_to(reply);
    }
    let card_draft = MessageDraft::bot_card(
        primary_bot,
        account.id,
        arguments.chat,
        Id::new(),
        String::new(),
        None,
        card,
    )
    .into_draft();
    let result = serde_json::to_value(MessageSendResult {
        message,
        sender: account.id,
        targets: Vec::new(),
    })
    .map_err(json_error)?;
    let appended = append_confirming(
        context.core.store,
        account.id,
        command_id,
        fingerprint,
        vec![message_draft.into_draft(), card_draft],
        Some(result.clone()),
        Vec::new(),
    )
    .await?;
    if appended.existing {
        plan.release();
        return recorded_outcome(context.core.store, command_id).await;
    }
    // The User's Message still lifts a process wake budget even though it
    // starts no Run of its own.
    neha_bot::process_events::clear_auto_wakes(
        context.core.store.backend(),
        arguments.chat,
        None,
        account.id,
    )
    .await;
    crate::commands::deferred_wake::reset_scope_core(context.core, arguments.chat, None).await;
    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result,
        queued: Vec::new(),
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
    context: &SendEnv<'_>,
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
        return existing_outcome(context.core.store, command_id, record).await;
    }
    context
        .core
        .state
        .read()
        .map_err(|_| ApiError::internal("state lock"))?
        .reads_chat(chat, account.id)
        .ok_or_else(|| ApiError::not_found("no such Chat"))?;
    existing_outcome(context.core.store, command_id, record).await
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
    context: &SendEnv<'_>,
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
            .core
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
            let label = match state.container_kind(arguments.chat) {
                Some(neha_record::state::ContainerKind::Group) => "the Group is archived",
                _ => "the Board is archived",
            };
            return Err(ApiError::conflict(label));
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
    context: &SendEnv<'_>,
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
    let deployment = match context.plugins.snapshot(context.core.config).await {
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
    let mut bot_credentials = HashSet::<(Id, Id)>::new();
    let reader = context.core.store.reader();
    for entry in entries {
        let message = reader
            .message_by_id(entry.message)
            .await
            .map_err(store_error)?
            .filter(|message| message.chat == conversation);
        let server = message
            .as_ref()
            .and_then(|message| message.card.as_ref())
            .filter(|card| card.kind == neha::record::APP_CARD_KIND)
            .and_then(|card| card.server);
        if let (Some(server), Some(message)) = (server, message.as_ref())
            && let neha::record::Author::Bot(bot) = message.author
        {
            bot_credentials.insert((server, bot));
        }
        projected_entry_servers.push(server);
    }

    let (
        entry_servers,
        mcp_servers,
        bot_credentials,
        secret_names,
        connection_values,
        vault_entries,
    ) = {
        let state = context
            .core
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

        let mut secret_names = Vec::with_capacity(
            mcp_servers.len() * 4 + bot_credentials.len() + state.providers.len(),
        );
        for server in &mcp_servers {
            let slot = Some(account);
            secret_names.push(crate::secrets::mcp_name(*server, slot));
            secret_names.push(crate::secrets::mcp_oauth_token_name(*server, slot));
            for slot in [None, Some(account)] {
                secret_names.push(crate::secrets::mcp_oauth_client_name(*server, slot));
            }
        }
        for &(server, bot) in &bot_credentials {
            secret_names.push(crate::secrets::mcp_bot_name(server, bot));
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
            bot_credentials,
            secret_names,
            connection_values,
            vault_entries,
        )
    };

    let opened_secrets = match context
        .secrets
        .provider_keys
        .open_secrets_batch(&secret_names)
        .await
    {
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
    for (server, bot) in &bot_credentials {
        match opened_secrets.get(&crate::secrets::mcp_bot_name(*server, *bot)) {
            Some(Ok(value)) => match crate::secrets::StoredMcpCredential::decode(value) {
                Ok(crate::secrets::StoredMcpCredential::OAuth(credential)) => {
                    for secret in credential.secret_values() {
                        builder.add_secret(&secret);
                    }
                }
                Ok(crate::secrets::StoredMcpCredential::Static(token)) => {
                    builder.add_secret(&token);
                }
                Err(_) => {
                    unreadable_servers.insert(*server);
                }
            },
            Some(Err(_)) => {
                unreadable_servers.insert(*server);
            }
            None => {}
        }
    }
    for server in &mcp_servers {
        let slot = Some(account);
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
        // A preconfigured client secret, Space-wide or the acting member's
        // personal override, may echo in a Card's answer too.
        for slot in [None, Some(account)] {
            match opened_secrets.get(&crate::secrets::mcp_oauth_client_name(*server, slot)) {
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
        let rows = match context.core.store.record().vault_values_for(&ids).await {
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
                crate::vault::open_stored_vault_value(
                    context.secrets.provider_keys,
                    entry,
                    owner,
                    sealed,
                    &rows,
                );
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
    context: &SendEnv<'_>,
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
                context.core.store,
                context.core.state,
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
            plan.lock_group(context.core.locks.groups(), arguments.chat)
                .await;
        }
        for bot in &lock_bots {
            plan.admit(context.core.runs, *bot).await;
        }
        for bot in &lock_bots {
            plan.gate(context.core.runs, *bot).await;
        }
        if is_group {
            let state = context
                .core
                .state
                .read()
                .map_err(|_| ApiError::internal("state lock"))?;
            if state.container_archived(arguments.chat) {
                let label = match state.container_kind(arguments.chat) {
                    Some(neha_record::state::ContainerKind::Group) => "the Group is archived",
                    _ => "the Board is archived",
                };
                return Err(ApiError::conflict(label));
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
                context.core.store,
                context.core.state,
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
    context: &SendEnv<'_>,
    arguments: &MessageSend,
    initial_bots: &[Id],
) -> Result<Option<String>, ApiError> {
    let Some(requested) = arguments.cwd.as_deref() else {
        return Ok(None);
    };
    let state = context
        .core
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
    let access = (computer.kind != "ssh")
        .then(|| context.computers.links.access_capabilities(computer.id))
        .flatten();
    resolve_cwd_for_computer(computer, access, Some(requested), arguments.cwd_writable)
}

/// Pure working-directory resolution for one Computer and its observed access
/// capabilities.
fn resolve_cwd_for_computer(
    computer: &neha_record::state::ComputerView,
    access: Option<crate::computer_link::AccessCapabilities>,
    cwd: Option<&str>,
    cwd_writable: Option<bool>,
) -> Result<Option<String>, ApiError> {
    let cwd = if let Some(requested) = cwd {
        // An SSH Computer is dialed by this process, not through a channel, so
        // its view is the whole declaration: it records a POSIX default
        // directory and accepts a run directory. Every Computer reached
        // through a channel keeps the capabilities its daemon reported.
        let (supports_cwd, path_style, hosted) = if computer.kind == "ssh" {
            (computer.supports_cwd, computer.path_style, false)
        } else {
            let access = access.unwrap_or(crate::computer_link::AccessCapabilities::UNSUPPORTED);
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
    if cwd.is_some() && cwd_writable != Some(true) {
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
    context: &'a SendEnv<'a>,
    arguments: &'a MessageSend,
    account: Id,
    command_id: Id,
    session: Id,
    is_group: bool,
    intended_thread: Option<Id>,
    files: &'a [neha_record::state::FileView],
    source_channel: Option<neha::record::MessageSourceChannel>,
    restore_thread: Option<Id>,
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
    /// The queued Hosted Computer waits this Message takes over.
    ///
    /// The caller moves each seat to the background before it appends `drafts`,
    /// which end the yielded Runs first. Empty unless a Run was blocked in a
    /// Hosted bind.
    yields: Vec<DeferredComputerWake>,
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
        source_channel,
        restore_thread,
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
    if let Some(thread) = restore_thread {
        drafts.push(EventDraft::new(
            EventKind::ThreadArchived,
            Author::User(account),
            serde_json::to_value(ThreadArchived {
                chat: arguments.chat,
                thread,
                archived: false,
                source: Some(ThreadArchiveSource::Manual),
            })
            .map_err(json_error)?,
        ));
    }
    let mut positions = BTreeMap::new();
    let mut question_answers = Vec::new();
    let mut queue_bots = Vec::new();
    let mut steered_runs: BTreeMap<Id, Id> = BTreeMap::new();
    let session_time_zone = context.delivery.presence.time_zone(account, session);
    // A User Message joins the Bot's one working Run when the User's mode is
    // steer and that Run is this Conversation's and this User's. A send that
    // names its own working directory starts its own Run: a steer cannot
    // change where an active Run works.
    let effective_mode = arguments.in_flight_mode.unwrap_or_else(|| {
        context.core.state.read().map_or_else(
            |_| InFlightMode::default(),
            |state| state.in_flight_mode(account),
        )
    });
    let may_steer = effective_mode == InFlightMode::Steer && cwd.is_none();
    let mut yields = Vec::new();
    for bot in &routing_bots {
        // A brand-new Group top-level Root message opens a fresh Thread whose
        // ID is the new Message itself (`intended_thread.is_none()` while
        // `is_group`). It never steers or queues behind an unthreaded/legacy
        // `(bot, chat, None)` lane.
        let new_group_thread = is_group && intended_thread.is_none();
        // A Run blocked inside a Hosted bind has not done any Computer work
        // yet, and it would hold this Conversation/Thread lane for as long as
        // the Supervisor queue lasts. The Message takes the front of the lane
        // and the Run's queue place moves to the background, so the Message is
        // queued and never steered into a Run that cannot answer now.
        let yielded = if cwd.is_none() && !new_group_thread {
            queued_computer_wait(input, *bot, is_group, intended_thread, locale.as_deref())
        } else {
            None
        };
        let steered = if yielded.is_none() && may_steer && !new_group_thread {
            context.core.state.read().ok().and_then(|state| {
                context
                    .core
                    .runs
                    .active_run_for_thread(&state, *bot, arguments.chat, intended_thread)
                    .filter(|run| {
                        state.runs.get(run).is_some_and(|run| {
                            same_conversation_run(
                                &state,
                                run,
                                arguments.chat,
                                account,
                                is_group,
                                intended_thread,
                            )
                        })
                    })
            })
        } else {
            None
        };
        let yielded_here = yielded.is_some();
        if let Some(wake) = yielded {
            yields.push(wake);
        }
        if let Some(run) = steered {
            steered_runs.insert(*bot, run);
            continue;
        }
        queue_bots.push(*bot);
        // Only a Bot that actually records a Run needs a queue position. The
        // send holds its admit lock, so this Conversation/Thread lane's
        // active-Run count is the place the new Run takes and cannot move
        // before the write.
        let active = if new_group_thread {
            0
        } else {
            context
                .core
                .store
                .reader()
                .active_lane_run_count(*bot, arguments.chat, intended_thread)
                .await
                .map_err(store_error)?
        };
        // A yielded Run ends in the same batch, so the place this Run takes is
        // one lower than the record still says while the batch is planned.
        let active = if yielded_here {
            active.saturating_sub(1)
        } else {
            active
        };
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
                .core
                .state
                .read()
                .map_err(|_| ApiError::internal("state lock"))?;
            neha_bot::expiry::due_request_with(
                &state,
                &context.core.expiry,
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
                .core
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
            .app_context(arguments.app_context.clone())
            .with_source_channel(source_channel);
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
            let yielded_for_bot = usize::from(yields.iter().any(|wake| wake.bot_id == *bot));
            let busy_elsewhere = (*position == 1
                && context
                    .core
                    .runs
                    .executing_main_count(*bot, Some(*run))
                    .saturating_sub(yielded_for_bot)
                    >= context.core.effective_max_concurrent_runs_per_bot() as usize)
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
        yields,
    })
}

/// Whether one Run is the Conversation's own foreground working Run for this
/// User.
///
/// A steer and a yield ask the same question of the record: one User-origin,
/// non-Subagent Run of this Conversation, started by this User, is still
/// running with something to say, and — in a threaded Conversation — it works
/// the Thread the Message lands in. Background Runs (Automation, ProcessEvent,
/// Subagent, SubagentDelivery, BoardTask, and quiet Watcher checks) carry their
/// own instructions and delivery contracts and never receive a foreground
/// steer or yield.
fn same_conversation_run(
    state: &State,
    run: &RunView,
    chat: Id,
    account: Id,
    is_group: bool,
    intended_thread: Option<Id>,
) -> bool {
    run.chat == chat
        && run.acting == account
        && run.origin == RunOrigin::User
        && run.subagent.is_none()
        && run.status == RunStatus::Running
        // A quiet Watcher check posts nothing; a Message in the Chat neither
        // joins nor interrupts it.
        && !run.quiet
        && (!is_group
            || intended_thread.is_some_and(|thread| state.run_thread_id(run) == Some(thread)))
}

/// The queued Hosted Computer wait of one Bot this Message takes over.
///
/// Only a Run the Worker is still queueing for counts: a Run that already holds
/// a channel and is executing actions is never registered as a queued bind, so
/// a newer Message can never end it.
fn queued_computer_wait(
    input: &SendInput<'_>,
    bot: Id,
    is_group: bool,
    intended_thread: Option<Id>,
    locale: Option<&str>,
) -> Option<DeferredComputerWake> {
    let SendInput {
        context,
        arguments,
        account,
        ..
    } = *input;
    let worker = context.computers.worker.map(AsRef::as_ref)?;
    let state = context.core.state.read().ok()?;
    // A Run that owns live Subagents must not end here: a User Stop ends its
    // descendants in the same batch, while this Message only ends the waiting
    // Run itself, so yielding one would take its children's answer away.
    let owned: HashSet<Id> = state
        .runs
        .values()
        .filter(|child| child.status.is_active())
        .filter_map(|child| child.subagent_parent)
        .collect();
    let mut candidates: Vec<&RunView> = state
        .runs
        .values()
        .filter(|run| {
            // `same_conversation_run` keeps background origins and Subagent
            // Runs out of the yield path as well as the steer path.
            run.bot == bot
                && !owned.contains(&run.id)
                && same_conversation_run(
                    &state,
                    run,
                    arguments.chat,
                    account,
                    is_group,
                    intended_thread,
                )
        })
        .collect();
    candidates.sort_by_key(|run| run.seq);
    for run in candidates {
        let Some(computer) = worker.queued_bind_computer(run.id) else {
            continue;
        };
        // A Group or Board Conversation names the Thread the wake resumes in;
        // a 1:1 Chat has none.
        let thread_id = if is_group {
            intended_thread.or_else(|| state.run_thread_id(run))
        } else {
            None
        };
        return Some(DeferredComputerWake {
            computer,
            chat_id: arguments.chat,
            bot_id: bot,
            acting_user_id: account,
            // The Run's own Message anchors the Wake: it is the request the
            // ready Computer re-opens, not this newer Message.
            origin_message_id: run.message,
            thread_id,
            // The Message's locale wins: the Wake answers in the language the
            // User is reading now.
            locale: locale.map(str::to_owned).or_else(|| run.locale.clone()),
            session_time_zone: run.session_time_zone.clone(),
            yielded_run_id: run.id,
            created_at: Instant::now(),
        });
    }
    None
}

/// The events that end every Run this Message yielded, in record order.
///
/// The caller holds each target Bot's gate and has already moved the queue
/// seats to the background: that order is what keeps the Computer's place. A
/// Run that already ended writes nothing.
async fn yielded_end_drafts(
    context: &SendEnv<'_>,
    wakes: &[DeferredComputerWake],
) -> Result<Vec<EventDraft>, ApiError> {
    let runs: Vec<RunView> = {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        wakes
            .iter()
            .filter_map(|wake| {
                state
                    .runs
                    .get(&wake.yielded_run_id)
                    .filter(|run| run.status.is_active())
                    .cloned()
            })
            .collect()
    };
    if runs.is_empty() {
        return Ok(Vec::new());
    }
    let ids: Vec<Id> = runs.iter().map(|run| run.id).collect();
    let pending = neha_bot::run::drafts::load_pending_approvals_for_runs(
        &context.core.store.reader(),
        context.core.state,
        &ids,
    )
    .await
    .map_err(store_error)?;
    let mut taints = std::collections::HashMap::new();
    for run in &runs {
        let taint =
            neha_bot::run::auto_review::run_taint(context.core.store, context.core.state, run.id)
                .await;
        taints.insert(run.id, taint);
    }
    let state = context
        .core
        .state
        .read()
        .map_err(|_| ApiError::internal("state lock"))?;
    let mut drafts = Vec::new();
    for run in &runs {
        drafts.extend(neha_bot::run::drafts::stop_run_drafts_with_cause_and_taint(
            &state,
            run,
            pending.get(&run.id),
            None,
            taints[&run.id],
        ));
    }
    Ok(drafts)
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
        // Only a foreground Run's Question is answered by the User's next
        // ordinary Message: a User Run anywhere, or a BoardTask Run in its
        // threaded container. A background Run's Question stays pending for
        // its Card/QuestionDock so a new instruction is never recorded as its
        // answer.
        let allowed_origin =
            run.origin == RunOrigin::User || (group && run.origin == RunOrigin::BoardTask);
        if !allowed_origin || run.subagent.is_some() || run.quiet {
            continue;
        }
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
    let (message, target_run, handoff, thread, locale, session_time_zone) = {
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
        (
            message,
            target_run,
            handoff,
            thread,
            run.locale.clone(),
            run.session_time_zone.clone(),
        )
    };
    if let Some(thread_id) = thread {
        let view = store
            .reader()
            .thread(Some(chat), thread_id)
            .await
            .map_err(store_error)?;
        if view.is_some_and(|view| view.archived_at.is_some()) {
            return Err(ApiError::conflict(
                "the Thread is archived; restore it before handing off",
            ));
        }
    }
    let position = store
        .reader()
        .active_lane_run_count(to, chat, thread)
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
                session_time_zone,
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
        request.token.acting,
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
    use std::sync::{Arc, Mutex};

    use neha::id::Id;
    use neha::record::{
        Author, BotTemplateCardMode, BotTemplateCardReference, EventDraft, EventKind, InFlightMode,
    };
    use serde_json::json;
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

    use crate::commands::Outcome;
    use crate::commands::fixtures::TestSpace;
    use crate::config::DeploymentMode;
    use crate::identity::Account;
    use crate::workers::{WorkerConfig, WorkerPhase, WorkerRuntime};

    use super::{MessageSend, MessageSendResult};

    fn account(owner: neha::id::Id) -> Account {
        Account {
            id: owner,
            display_name: "Ada".to_owned(),
            is_admin: true,
            role: neha::role::Role::Owner,
        }
    }

    /// Seeds one owner, Computer, Primary Bot, and its 1:1 Chat.
    async fn primary_fixture() -> (TestSpace, neha::id::Id, neha::id::Id, neha::id::Id) {
        let space = TestSpace::open().await;
        let (owner, bot, chat) = seed_primary(&space).await;
        (space, owner, bot, chat)
    }

    /// Seeds one owner, Computer, Primary Bot, and its 1:1 Chat in a test
    /// Space that keeps its Run pumps available.
    async fn primary_live_fixture() -> (TestSpace, neha::id::Id, neha::id::Id, neha::id::Id) {
        let space = TestSpace::builder().live_runs().open().await;
        let (owner, bot, chat) = seed_primary(&space).await;
        (space, owner, bot, chat)
    }

    async fn seed_primary(space: &TestSpace) -> (neha::id::Id, neha::id::Id, neha::id::Id) {
        let owner = neha::id::Id::new();
        let computer = neha::id::Id::new();
        let bot = neha::id::Id::new();
        let chat = neha::id::Id::new();
        space
            .record(
                neha::id::Id::new(),
                "send-primary-fixture",
                vec![
                    EventDraft::new(
                        EventKind::UserJoined,
                        Author::User(owner),
                        json!({"display_name": "Ada", "is_admin": true}),
                    ),
                    EventDraft::new(
                        EventKind::ComputerCreated,
                        Author::User(owner),
                        json!({
                            "computer": computer,
                            "owner": owner,
                            "kind": "hosted",
                            "workspace": "/tmp/workspace",
                            "sharing": "shared",
                        }),
                    ),
                    EventDraft::new(
                        EventKind::BotCreated,
                        Author::User(owner),
                        json!({
                            "bot": bot,
                            "owner": owner,
                            "name": "Neha",
                            "computer": computer,
                            "chat": chat,
                        }),
                    ),
                    EventDraft::new(
                        EventKind::ChatCreated,
                        Author::User(owner),
                        json!({"chat": chat, "owner": owner, "bot": bot}),
                    ),
                    EventDraft::new(
                        EventKind::UserPrimaryBotSet,
                        Author::User(owner),
                        json!({"user": owner, "bot": bot}),
                    ),
                ],
                json!({}),
            )
            .await;
        (owner, bot, chat)
    }

    async fn add_file(
        space: &TestSpace,
        owner: neha::id::Id,
        chat: neha::id::Id,
        name: &str,
        bytes: &[u8],
    ) -> neha::id::Id {
        let file = neha::id::Id::new();
        let sha256 = space
            .plane
            .blobs
            .put(bytes::Bytes::copy_from_slice(bytes))
            .await
            .unwrap();
        space
            .record(
                neha::id::Id::new(),
                "send-add-file",
                vec![EventDraft::new(
                    EventKind::FileAdded,
                    Author::User(owner),
                    json!({
                        "file": file,
                        "chat": chat,
                        "name": name,
                        "media_type": "application/json",
                        "size": bytes.len(),
                        "sha256": sha256,
                    }),
                )],
                json!({}),
            )
            .await;
        file
    }

    fn send_arguments(chat: neha::id::Id, files: Vec<neha::id::Id>, text: &str) -> MessageSend {
        MessageSend {
            chat,
            text: text.to_owned(),
            file: None,
            files,
            cwd: None,
            cwd_writable: None,
            mentions: Vec::new(),
            all_bots: false,
            reply_to: None,
            in_flight_mode: None,
            app_context: Vec::new(),
            locale: None,
        }
    }

    async fn send(
        space: &TestSpace,
        account: &Account,
        fingerprint: &str,
        arguments: MessageSend,
    ) -> Outcome {
        let context = space.context();
        crate::dispatch::send::message_send(
            &context.send_env(),
            account,
            neha::id::Id::new(),
            neha::id::Id::new(),
            fingerprint.to_owned(),
            arguments,
            None,
        )
        .await
        .expect("the send is accepted")
    }

    fn template_bytes(guidelines: &[&str]) -> Vec<u8> {
        json!({
            "format": "neha-bot-template",
            "version": 1,
            "name": "Trip Scout",
            "description": "Plans trips and compares options.",
            "guidelines": guidelines,
            "starter_prompts": ["Plan a weekend in Kyoto."],
        })
        .to_string()
        .into_bytes()
    }

    /// One 43-character public template token.
    const TOKEN: &str = "abcdefghijklmnopqrstuvwxyz0123456789ABCDEFG";

    /// Enables public template links on one test Space's loopback origin and
    /// admits that loopback endpoint.
    fn enable_public_template_origin(space: &mut TestSpace, origin: &str) {
        space.update_config(|config| {
            config.public_pages = crate::config::PublicPagesConfig {
                origin: Some(origin.to_owned()),
                allow_public_page_links: true,
            };
            config.policy.security = crate::config::SecurityPolicy {
                allow_private_endpoints: true,
                ..crate::config::SecurityPolicy::default()
            };
        });
    }

    /// Sends one Message through a test-chosen deployment context.
    async fn send_in_context(
        context: &crate::commands::SendEnv<'_>,
        account: &Account,
        fingerprint: &str,
        arguments: MessageSend,
    ) -> Outcome {
        super::message_send(
            context,
            account,
            neha::id::Id::new(),
            neha::id::Id::new(),
            fingerprint.to_owned(),
            arguments,
            None,
        )
        .await
        .expect("the send is accepted")
    }

    /// A loopback HTTP origin that mimics the public template endpoint.
    ///
    /// It answers the stored bytes only to a request carrying the template
    /// `Accept` media type, records every requested path, and lets a test
    /// choose the status/body or close the connection without answering.
    struct FakePublicOrigin {
        origin: String,
        requests: Arc<Mutex<Vec<String>>>,
        server: tokio::task::JoinHandle<()>,
    }

    impl Drop for FakePublicOrigin {
        fn drop(&mut self) {
            self.server.abort();
        }
    }

    impl FakePublicOrigin {
        async fn start(reply: impl Fn(&str) -> Option<(u16, Vec<u8>)> + Send + 'static) -> Self {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = listener.local_addr().unwrap();
            let requests = Arc::new(Mutex::new(Vec::new()));
            let recorded = Arc::clone(&requests);
            let server = tokio::spawn(async move {
                loop {
                    let Ok((mut socket, _)) = listener.accept().await else {
                        break;
                    };
                    let mut request = Vec::new();
                    let mut buffer = [0_u8; 1024];
                    while !request.windows(4).any(|window| window == b"\r\n\r\n") {
                        let Ok(read) = socket.read(&mut buffer).await else {
                            break;
                        };
                        if read == 0 {
                            break;
                        }
                        request.extend_from_slice(&buffer[..read]);
                    }
                    let raw = String::from_utf8_lossy(&request);
                    let first = raw.lines().next().unwrap_or("");
                    let path = first.split_whitespace().nth(1).unwrap_or("/");
                    let path = path.split('?').next().unwrap_or(path);
                    recorded.lock().unwrap().push(path.to_owned());
                    let accepts = raw
                        .to_ascii_lowercase()
                        .contains("accept: application/vnd.neha.bot-template+json");
                    let answer = if accepts {
                        reply(path)
                    } else {
                        Some((406, Vec::new()))
                    };
                    let Some((status, body)) = answer else {
                        drop(socket);
                        continue;
                    };
                    let reason = match status {
                        200 => "OK",
                        404 => "Not Found",
                        406 => "Not Acceptable",
                        410 => "Gone",
                        500 => "Internal Server Error",
                        _ => "Status",
                    };
                    let mut response = format!(
                        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/vnd.neha.bot-template+json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    )
                    .into_bytes();
                    response.extend_from_slice(&body);
                    let _ = socket.write_all(&response).await;
                    let _ = socket.shutdown().await;
                }
            });
            Self {
                origin: format!("http://{address}"),
                requests,
                server,
            }
        }

        async fn serving(body: Vec<u8>) -> Self {
            Self::start(move |_| Some((200, body.clone()))).await
        }

        async fn status(status: u16) -> Self {
            Self::start(move |_| Some((status, Vec::new()))).await
        }

        async fn closing() -> Self {
            Self::start(|_| None).await
        }

        fn requests(&self) -> Vec<String> {
            self.requests.lock().unwrap().clone()
        }
    }

    /// Asserts the outcome is one Import Card append with no Run queued and
    /// returns the Card reference and the User Message id.
    async fn import_card_reference(
        space: &TestSpace,
        outcome: &Outcome,
        primary_bot: neha::id::Id,
        owner: neha::id::Id,
    ) -> (BotTemplateCardReference, neha::id::Id) {
        let result: MessageSendResult =
            serde_json::from_value(outcome.result.clone()).expect("send result");
        assert!(
            result.targets.is_empty(),
            "no Run is queued for a template import: {:?}",
            result.targets
        );
        assert!(outcome.queued.is_empty(), "no queue wake for the import");
        assert!(
            !outcome
                .events
                .iter()
                .any(|event| event.kind == EventKind::RunQueued),
            "the import starts no Run"
        );
        let message_events: Vec<_> = outcome
            .events
            .iter()
            .filter(|event| event.kind == EventKind::MessageAdded)
            .collect();
        assert_eq!(message_events.len(), 2, "the User Message and one Card");
        let card_event = message_events
            .iter()
            .find(|event| event.data.get("card").is_some())
            .expect("the Primary Bot's Card message");
        assert_eq!(
            card_event.data["card"]["kind"],
            neha::record::BOT_TEMPLATE_CARD_KIND
        );
        let card_message_id: neha::id::Id =
            serde_json::from_value(card_event.data["message"].clone()).unwrap();
        let message = space
            .plane
            .store
            .reader()
            .message_by_id(card_message_id)
            .await
            .unwrap()
            .expect("the recorded Card message");
        assert_eq!(message.author, Author::Bot(primary_bot));
        assert_eq!(message.acting, Some(owner));
        assert_eq!(message.run, None, "the import Card belongs to no Run");
        let card = message.card.expect("the recorded Card");
        assert_eq!(card.kind, neha::record::BOT_TEMPLATE_CARD_KIND);
        let reference: BotTemplateCardReference =
            serde_json::from_value(card.input.expect("the Card input")).unwrap();
        assert_eq!(reference.mode, BotTemplateCardMode::Import);
        (reference, result.message)
    }

    /// Asserts the outcome is an ordinary text send that starts one Run and
    /// stages no Import Card.
    fn assert_ordinary_send(outcome: &Outcome) {
        assert_eq!(
            outcome.result["targets"].as_array().map(Vec::len),
            Some(1),
            "the Message starts the ordinary Run"
        );
        assert!(
            outcome
                .events
                .iter()
                .any(|event| event.kind == EventKind::RunQueued),
            "the ordinary send queues a Run"
        );
        assert!(
            !outcome.events.iter().any(|event| {
                event.kind == EventKind::MessageAdded && event.data.get("card").is_some()
            }),
            "no import Card is staged"
        );
    }

    #[tokio::test]
    async fn a_template_file_sent_to_the_primary_bot_stages_only_an_import_card() {
        let (space, owner, bot, chat) = primary_fixture().await;
        let bytes = template_bytes(&["Prefer trains to flights."]);
        let file = add_file(&space, owner, chat, "trip.neha-bot", &bytes).await;
        let account = account(owner);
        let outcome = send(
            &space,
            &account,
            "template-send",
            send_arguments(chat, vec![file], "Import this template."),
        )
        .await;
        let result: MessageSendResult =
            serde_json::from_value(outcome.result.clone()).expect("send result");
        assert!(
            result.targets.is_empty(),
            "no Run is queued for a clean template import: {:?}",
            result.targets
        );
        assert!(outcome.queued.is_empty(), "no queue wake for the import");
        assert!(
            !outcome
                .events
                .iter()
                .any(|event| event.kind == EventKind::RunQueued),
            "the import starts no Run"
        );
        let message_events: Vec<_> = outcome
            .events
            .iter()
            .filter(|event| event.kind == EventKind::MessageAdded)
            .collect();
        assert_eq!(message_events.len(), 2, "the User Message and one Card");
        let card_event = message_events
            .iter()
            .find(|event| event.data.get("card").is_some())
            .expect("the Primary Bot's Card message");
        assert_eq!(
            card_event.data["card"]["kind"],
            neha::record::BOT_TEMPLATE_CARD_KIND
        );
        let card_message_id: neha::id::Id =
            serde_json::from_value(card_event.data["message"].clone()).unwrap();
        let message = space
            .plane
            .store
            .reader()
            .message_by_id(card_message_id)
            .await
            .unwrap()
            .expect("the recorded Card message");
        assert_eq!(message.author, Author::Bot(bot));
        assert_eq!(message.acting, Some(owner));
        assert_eq!(message.run, None, "the import Card belongs to no Run");
        assert_eq!(message.chat, chat);
        let card = message.card.expect("the recorded Card");
        assert_eq!(card.kind, neha::record::BOT_TEMPLATE_CARD_KIND);
        let reference: BotTemplateCardReference =
            serde_json::from_value(card.input.expect("the Card input")).unwrap();
        assert_eq!(reference.mode, BotTemplateCardMode::Import);
        assert_eq!(reference.summary.name, "Trip Scout");
        assert_eq!(reference.excluded_notes, 0);
        assert_eq!(reference.excluded_plugins, 0);
        // The stored file is the canonical template under its digest.
        let parsed = neha::template::parse_bot_template(&bytes).unwrap();
        let canonical = parsed.to_canonical_bytes().unwrap();
        assert_eq!(reference.file, neha::blob::digest(&canonical));
        assert_eq!(reference.size as usize, canonical.len());
        assert_eq!(
            space
                .plane
                .blobs
                .get_bot_template(&reference.file)
                .await
                .unwrap()
                .expect("the canonical template is stored"),
            canonical
        );
        // The User Message carries the attachment and starts no Run.
        let user_message = space
            .plane
            .store
            .reader()
            .message_by_id(result.message)
            .await
            .unwrap()
            .expect("the recorded User Message");
        assert_eq!(user_message.text, "Import this template.");
        assert_eq!(user_message.file, Some(file));
        assert_eq!(user_message.run, None);
        assert!(user_message.runs.is_empty());
    }

    #[tokio::test]
    async fn an_invalid_or_unsafe_template_falls_through_to_the_normal_run() {
        let (space, owner, _bot, chat) = primary_fixture().await;
        let account = account(owner);
        // Not a template at all.
        let bad = add_file(&space, owner, chat, "notes.neha-bot", b"not json").await;
        let outcome = send(
            &space,
            &account,
            "invalid-template",
            send_arguments(chat, vec![bad], "Look at this file."),
        )
        .await;
        assert_eq!(
            outcome.result["targets"].as_array().map(Vec::len),
            Some(1),
            "an unreadable template still starts the ordinary Run"
        );
        assert!(
            outcome
                .events
                .iter()
                .any(|event| event.kind == EventKind::RunQueued)
        );
        assert!(!outcome.events.iter().any(|event| {
            event.kind == EventKind::MessageAdded && event.data.get("card").is_some()
        }));

        // A valid schema carrying a high-confidence credential: no offer, no
        // stored template, the attachment continues to the ordinary Run.
        let secret = "ghp_0123456789abcdefghijklmnopqrstuvwxyz";
        let hard_bytes = template_bytes(&[&format!("Use {secret} for the map API.")]);
        let hard = add_file(&space, owner, chat, "secret.neha-bot", &hard_bytes).await;
        let outcome = send(
            &space,
            &account,
            "hard-blocked-template",
            send_arguments(chat, vec![hard], "Import this template."),
        )
        .await;
        assert_eq!(
            outcome.result["targets"].as_array().map(Vec::len),
            Some(1),
            "a hard-blocked template falls through to the ordinary Run"
        );
        assert!(
            outcome
                .events
                .iter()
                .any(|event| event.kind == EventKind::RunQueued)
        );
        assert!(!outcome.events.iter().any(|event| {
            event.kind == EventKind::MessageAdded && event.data.get("card").is_some()
        }));
        let canonical = neha::template::parse_bot_template(&hard_bytes)
            .unwrap()
            .to_canonical_bytes()
            .unwrap();
        assert_eq!(
            space
                .plane
                .blobs
                .get_bot_template(&neha::blob::digest(&canonical))
                .await
                .unwrap(),
            None,
            "no hard-blocked template bytes are stored"
        );
    }

    #[tokio::test]
    async fn an_oversized_template_file_is_ignored_before_reading_blob_bytes() {
        let (space, owner, _bot, chat) = primary_fixture().await;
        let account = account(owner);
        // Store valid small template bytes but record `size` above the 2 MiB
        // template cap so removing the pre-read size guard would read the blob
        // and stage an import Card instead of falling through to a normal Run.
        let bytes = template_bytes(&["Prefer trains to flights."]);
        let sha256 = space
            .plane
            .blobs
            .put(bytes::Bytes::copy_from_slice(&bytes))
            .await
            .unwrap();
        let file = neha::id::Id::new();
        space
            .record(
                neha::id::Id::new(),
                "send-add-oversized-template",
                vec![EventDraft::new(
                    EventKind::FileAdded,
                    Author::User(owner),
                    json!({
                        "file": file,
                        "chat": chat,
                        "name": "huge.neha-bot",
                        "media_type": "application/json",
                        "size": neha::template::MAX_BOT_TEMPLATE_BYTES as u64 + 1,
                        "sha256": sha256,
                    }),
                )],
                json!({}),
            )
            .await;

        let outcome = send(
            &space,
            &account,
            "oversized-template-send",
            send_arguments(chat, vec![file], "Import this oversized template."),
        )
        .await;
        assert_ordinary_send(&outcome);
        let canonical = neha::template::parse_bot_template(&bytes)
            .unwrap()
            .to_canonical_bytes()
            .unwrap();
        assert_eq!(
            space
                .plane
                .blobs
                .get_bot_template(&neha::blob::digest(&canonical))
                .await
                .unwrap(),
            None,
            "an oversized .neha-bot attachment must not stage or store a template"
        );
    }

    #[tokio::test]
    async fn a_template_file_sent_to_another_bot_keeps_the_normal_run() {
        let (space, owner, primary, primary_chat) = primary_fixture().await;
        let scout = neha::id::Id::new();
        let scout_chat = neha::id::Id::new();
        let computer = {
            let state = space.plane.state.read().unwrap();
            state.bots.get(&primary).unwrap().computer
        };
        space
            .record(
                neha::id::Id::new(),
                "send-secondary-bot",
                vec![
                    EventDraft::new(
                        EventKind::BotCreated,
                        Author::User(owner),
                        json!({
                            "bot": scout,
                            "owner": owner,
                            "name": "Scout",
                            "computer": computer,
                            "chat": scout_chat,
                        }),
                    ),
                    EventDraft::new(
                        EventKind::ChatCreated,
                        Author::User(owner),
                        json!({"chat": scout_chat, "owner": owner, "bot": scout}),
                    ),
                ],
                json!({}),
            )
            .await;
        let bytes = template_bytes(&["Prefer trains to flights."]);
        let file = add_file(&space, owner, scout_chat, "trip.neha-bot", &bytes).await;
        let account = account(owner);
        let outcome = send(
            &space,
            &account,
            "secondary-template-send",
            send_arguments(scout_chat, vec![file], "Import this template."),
        )
        .await;
        assert_eq!(
            outcome.result["targets"].as_array().map(Vec::len),
            Some(1),
            "only the Primary Bot intercepts a .neha-bot attachment"
        );
        assert!(
            outcome
                .events
                .iter()
                .any(|event| event.kind == EventKind::RunQueued)
        );
        assert!(!outcome.events.iter().any(|event| {
            event.kind == EventKind::MessageAdded && event.data.get("card").is_some()
        }));
        let canonical = neha::template::parse_bot_template(&bytes)
            .unwrap()
            .to_canonical_bytes()
            .unwrap();
        assert_eq!(
            space
                .plane
                .blobs
                .get_bot_template(&neha::blob::digest(&canonical))
                .await
                .unwrap(),
            None,
            "a secondary Bot's Chat stores no import template"
        );
        // Keep the Primary Bot's chat referenced so the fixture stays honest.
        assert_ne!(primary_chat, scout_chat);
    }

    #[tokio::test]
    async fn a_public_template_link_sent_to_the_primary_bot_stages_only_an_import_card() {
        let (mut space, owner, bot, chat) = primary_fixture().await;
        let bytes = template_bytes(&["Prefer trains to flights."]);
        let canonical = neha::template::parse_bot_template(&bytes)
            .unwrap()
            .to_canonical_bytes()
            .unwrap();
        let server = FakePublicOrigin::serving(bytes).await;
        enable_public_template_origin(&mut space, &server.origin);
        let account = account(owner);
        let context = space.context_in_deployment(DeploymentMode::Standalone);
        let text = format!("Import this template ({}/t/{TOKEN}).", server.origin);
        let outcome = send_in_context(
            &context.send_env(),
            &account,
            "template-url-send",
            send_arguments(chat, Vec::new(), &text),
        )
        .await;
        let (reference, message) = import_card_reference(&space, &outcome, bot, owner).await;
        assert_eq!(reference.summary.name, "Trip Scout");
        assert_eq!(reference.excluded_notes, 0);
        assert_eq!(reference.excluded_plugins, 0);
        let digest = neha::blob::digest(&canonical);
        assert_eq!(reference.file, digest);
        assert_eq!(reference.size as usize, canonical.len());
        assert_eq!(
            space
                .plane
                .blobs
                .get_bot_template(&digest)
                .await
                .unwrap()
                .expect("the canonical template is stored"),
            canonical
        );
        let user_message = space
            .plane
            .store
            .reader()
            .message_by_id(message)
            .await
            .unwrap()
            .expect("the recorded User Message");
        assert_eq!(user_message.text, text);
        assert_eq!(user_message.file, None);
        assert!(user_message.files.is_empty());
        assert_eq!(user_message.run, None);
        assert!(user_message.runs.is_empty());
        assert_eq!(server.requests(), [format!("/t/{TOKEN}")]);
    }

    #[tokio::test]
    async fn a_public_template_link_fetch_does_not_hold_the_send_locks() {
        let (mut space, owner, bot, chat) = primary_fixture().await;
        let bytes = template_bytes(&["Prefer trains to flights."]);
        let canonical = neha::template::parse_bot_template(&bytes)
            .unwrap()
            .to_canonical_bytes()
            .unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let (seen_tx, seen_rx) = tokio::sync::oneshot::channel::<()>();
        let (release_tx, release_rx) = tokio::sync::oneshot::channel::<()>();
        let requests = Arc::new(Mutex::new(Vec::<String>::new()));
        let recorded = Arc::clone(&requests);
        let server = tokio::spawn(async move {
            let Ok((mut socket, _)) = listener.accept().await else {
                return;
            };
            let mut request = Vec::new();
            let mut buffer = [0_u8; 1024];
            while !request.windows(4).any(|window| window == b"\r\n\r\n") {
                let Ok(read) = socket.read(&mut buffer).await else {
                    break;
                };
                if read == 0 {
                    break;
                }
                request.extend_from_slice(&buffer[..read]);
            }
            let raw = String::from_utf8_lossy(&request);
            let first = raw.lines().next().unwrap_or("");
            let path = first.split_whitespace().nth(1).unwrap_or("/");
            recorded.lock().unwrap().push(path.to_owned());
            let _ = seen_tx.send(());
            let _ = release_rx.await;
            let mut response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/vnd.neha.bot-template+json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                bytes.len()
            )
            .into_bytes();
            response.extend_from_slice(&bytes);
            let _ = socket.write_all(&response).await;
            let _ = socket.shutdown().await;
        });
        let origin = format!("http://{address}");
        enable_public_template_origin(&mut space, &origin);
        let account = account(owner);
        let context = space.context_in_deployment(DeploymentMode::Standalone);
        let send_env = context.send_env();
        let text = format!("Import {origin}/t/{TOKEN}");
        let first = send_in_context(
            &send_env,
            &account,
            "slow-template-url",
            send_arguments(chat, Vec::new(), &text),
        );
        let second = async {
            seen_rx
                .await
                .expect("the template fetch reached its origin");
            let outcome = tokio::time::timeout(
                std::time::Duration::from_secs(2),
                send_in_context(
                    &send_env,
                    &account,
                    "ordinary-during-fetch",
                    send_arguments(chat, Vec::new(), "a normal message while fetching"),
                ),
            )
            .await;
            let _ = release_tx.send(());
            outcome.expect("the ordinary send completes without waiting for the template fetch")
        };
        let (first_outcome, second_outcome) = tokio::join!(first, second);
        let (reference, _) = import_card_reference(&space, &first_outcome, bot, owner).await;
        assert_eq!(
            reference.file,
            neha::blob::digest(&canonical),
            "the deferred fetch still stages its Import Card"
        );
        assert_ordinary_send(&second_outcome);
        let recorded = requests.lock().unwrap().clone();
        assert_eq!(recorded, [format!("/t/{TOKEN}")]);
        server.abort();
    }

    #[tokio::test]
    async fn a_space_scoped_public_template_link_must_name_this_space() {
        let (mut space, owner, bot, chat) = primary_fixture().await;
        let bytes = template_bytes(&["Prefer trains to flights."]);
        let server = FakePublicOrigin::serving(bytes).await;
        let own_space = space.context().space_id().to_owned();
        enable_public_template_origin(&mut space, &server.origin);
        let account = account(owner);
        let context = space.context_in_deployment(DeploymentMode::Standalone);
        let own_text = format!("Import {}/t/{own_space}/{TOKEN}", server.origin);
        let outcome = send_in_context(
            &context.send_env(),
            &account,
            "scoped-own-space",
            send_arguments(chat, Vec::new(), &own_text),
        )
        .await;
        let (reference, _) = import_card_reference(&space, &outcome, bot, owner).await;
        assert_eq!(reference.summary.name, "Trip Scout");
        assert_eq!(server.requests(), [format!("/t/{own_space}/{TOKEN}")]);

        let other_space = neha::id::Id::new();
        let other_text = format!("Import {}/t/{other_space}/{TOKEN}", server.origin);
        let outcome = send_in_context(
            &context.send_env(),
            &account,
            "scoped-other-space",
            send_arguments(chat, Vec::new(), &other_text),
        )
        .await;
        assert_ordinary_send(&outcome);
        assert_eq!(
            server.requests(),
            [format!("/t/{own_space}/{TOKEN}")],
            "a link naming another Space is never fetched"
        );
    }

    #[tokio::test]
    async fn public_template_links_outside_the_configured_origin_and_shape_are_ordinary_text() {
        let (mut space, owner, _bot, chat) = primary_fixture().await;
        let bytes = template_bytes(&["Prefer trains to flights."]);
        let server = FakePublicOrigin::serving(bytes).await;
        let origin = server.origin.clone();
        enable_public_template_origin(&mut space, &origin);
        let account = account(owner);
        let context = space.context_in_deployment(DeploymentMode::Standalone);
        let other_space = neha::id::Id::new();
        let cases = [
            format!("https://other.example/t/{TOKEN}"),
            format!("{origin}/p/{TOKEN}"),
            format!("{origin}/t/{TOKEN}/download"),
            format!("{origin}/t/{other_space}/{TOKEN}"),
            format!("{origin}/t/{TOKEN}/extra"),
            format!("{origin}/t/"),
            "just a message".to_owned(),
        ];
        for (index, text) in cases.iter().enumerate() {
            let outcome = send_in_context(
                &context.send_env(),
                &account,
                &format!("ignored-public-link-{index}"),
                send_arguments(chat, Vec::new(), text),
            )
            .await;
            assert_ordinary_send(&outcome);
        }
        assert!(
            server.requests().is_empty(),
            "an unrecognized link never reaches the origin: {:?}",
            server.requests()
        );
    }

    #[tokio::test]
    async fn only_the_first_matching_public_template_link_is_fetched() {
        let (mut space, owner, bot, chat) = primary_fixture().await;
        let bytes = template_bytes(&["Prefer trains to flights."]);
        let server = FakePublicOrigin::serving(bytes).await;
        enable_public_template_origin(&mut space, &server.origin);
        let account = account(owner);
        let context = space.context_in_deployment(DeploymentMode::Standalone);
        let first_link = format!("{}/t/first-token", server.origin);
        let second_link = format!("{}/t/second-token", server.origin);
        let text =
            format!("Try {first_link}, then {second_link}, not https://other.example/t/{TOKEN}");
        let outcome = send_in_context(
            &context.send_env(),
            &account,
            "multiple-public-links",
            send_arguments(chat, Vec::new(), &text),
        )
        .await;
        import_card_reference(&space, &outcome, bot, owner).await;
        assert_eq!(
            server.requests(),
            ["/t/first-token"],
            "only the first matching URL is fetched"
        );

        let external_first = format!("https://other.example/t/{TOKEN} then {first_link}");
        let outcome = send_in_context(
            &context.send_env(),
            &account,
            "external-then-public-link",
            send_arguments(chat, Vec::new(), &external_first),
        )
        .await;
        import_card_reference(&space, &outcome, bot, owner).await;
        assert_eq!(
            server.requests(),
            ["/t/first-token", "/t/first-token"],
            "an external URL is ignored and the first matching link is fetched"
        );
    }

    #[tokio::test]
    async fn unusable_public_template_links_fall_through_to_the_normal_run() {
        let secret = "ghp_0123456789abcdefghijklmnopqrstuvwxyz";
        let hard_bytes = template_bytes(&[&format!("Use {secret} for the map API.")]);
        let hard_canonical = neha::template::parse_bot_template(&hard_bytes)
            .unwrap()
            .to_canonical_bytes()
            .unwrap();
        let servers = [
            (
                "invalid-template-link",
                FakePublicOrigin::serving(b"not json".to_vec()).await,
            ),
            (
                "hard-blocked-template-link",
                FakePublicOrigin::serving(hard_bytes).await,
            ),
            ("missing-template-link", FakePublicOrigin::status(404).await),
            ("gone-template-link", FakePublicOrigin::status(410).await),
            (
                "unreachable-template-link",
                FakePublicOrigin::closing().await,
            ),
        ];
        for (fingerprint, server) in servers {
            let (mut space, owner, _bot, chat) = primary_fixture().await;
            let origin = server.origin.clone();
            enable_public_template_origin(&mut space, &origin);
            let account = account(owner);
            let context = space.context_in_deployment(DeploymentMode::Standalone);
            let text = format!("Import {origin}/t/{TOKEN}");
            let outcome = send_in_context(
                &context.send_env(),
                &account,
                fingerprint,
                send_arguments(chat, Vec::new(), &text),
            )
            .await;
            assert_ordinary_send(&outcome);
            assert_eq!(
                server.requests(),
                [format!("/t/{TOKEN}")],
                "{fingerprint} attempted the fetch once"
            );
            let serialized = serde_json::to_string(&outcome.events).unwrap();
            assert!(
                !serialized.contains(secret),
                "{fingerprint} leaked a credential"
            );
            if fingerprint == "hard-blocked-template-link" {
                assert_eq!(
                    space
                        .plane
                        .blobs
                        .get_bot_template(&neha::blob::digest(&hard_canonical))
                        .await
                        .unwrap(),
                    None,
                    "hard-blocked bytes are never stored"
                );
            }
        }
    }

    #[tokio::test]
    async fn a_public_template_link_to_another_bot_or_with_an_attachment_is_not_fetched() {
        let (mut space, owner, primary, primary_chat) = primary_fixture().await;
        let bytes = template_bytes(&["Prefer trains to flights."]);
        let server = FakePublicOrigin::serving(bytes).await;
        enable_public_template_origin(&mut space, &server.origin);
        let computer = {
            let state = space.plane.state.read().unwrap();
            state.bots.get(&primary).unwrap().computer
        };
        let scout = neha::id::Id::new();
        let scout_chat = neha::id::Id::new();
        space
            .record(
                neha::id::Id::new(),
                "send-secondary-bot",
                vec![
                    EventDraft::new(
                        EventKind::BotCreated,
                        Author::User(owner),
                        json!({
                            "bot": scout,
                            "owner": owner,
                            "name": "Scout",
                            "computer": computer,
                            "chat": scout_chat,
                        }),
                    ),
                    EventDraft::new(
                        EventKind::ChatCreated,
                        Author::User(owner),
                        json!({"chat": scout_chat, "owner": owner, "bot": scout}),
                    ),
                ],
                json!({}),
            )
            .await;
        let attachment = add_file(&space, owner, primary_chat, "notes.txt", b"attachment").await;
        let account = account(owner);
        let context = space.context_in_deployment(DeploymentMode::Standalone);
        let url = format!("{}/t/{TOKEN}", server.origin);
        let text = format!("Import {url}");

        let outcome = send_in_context(
            &context.send_env(),
            &account,
            "scout-public-link",
            send_arguments(scout_chat, Vec::new(), &text),
        )
        .await;
        assert_ordinary_send(&outcome);

        let outcome = send_in_context(
            &context.send_env(),
            &account,
            "primary-attachment-with-link",
            send_arguments(primary_chat, vec![attachment], &text),
        )
        .await;
        assert_ordinary_send(&outcome);
        assert!(
            server.requests().is_empty(),
            "a link to another Bot or with an attachment is never fetched: {:?}",
            server.requests()
        );
    }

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

    /// One 1:1 Chat whose Bot is running a Run that waits in a Hosted
    /// Computer's Supervisor queue, with the Worker runtime that says so.
    struct QueuedComputer {
        space: TestSpace,
        account: Account,
        worker: Arc<WorkerRuntime>,
        computer: Id,
        bot: Id,
        chat: Id,
        run: Id,
        message: Id,
    }

    impl QueuedComputer {
        /// Seeds the Chat, its Hosted Computer, and one started Run of it.
        async fn open(phase: WorkerPhase, tracked: bool) -> Self {
            let space = TestSpace::open().await;
            let owner = Id::new();
            let computer = Id::new();
            let bot = Id::new();
            let chat = Id::new();
            let run = Id::new();
            let message = Id::new();
            let started = json!({
                "run": run,
                "chat": chat,
                "bot": bot,
                "command": Id::new(),
                "message": message,
            });
            let mut queued = started.clone();
            queued["settles_command"] = json!(false);
            space
                .record(
                    Id::new(),
                    "queued-computer",
                    vec![
                        EventDraft::new(
                            EventKind::UserJoined,
                            Author::User(owner),
                            json!({"display_name": "Ada", "is_admin": true}),
                        ),
                        EventDraft::new(
                            EventKind::ComputerCreated,
                            Author::User(owner),
                            json!({
                                "computer": computer,
                                "owner": owner,
                                "kind": "hosted",
                                "workspace": "/tmp/workspace",
                                "sharing": "shared",
                            }),
                        ),
                        EventDraft::new(
                            EventKind::BotCreated,
                            Author::User(owner),
                            json!({
                                "bot": bot,
                                "owner": owner,
                                "name": "Neha",
                                "computer": computer,
                                "chat": chat,
                            }),
                        ),
                        EventDraft::new(
                            EventKind::ChatCreated,
                            Author::User(owner),
                            json!({"chat": chat, "owner": owner, "bot": bot}),
                        ),
                        EventDraft::new(
                            EventKind::UserPrimaryBotSet,
                            Author::User(owner),
                            json!({"user": owner, "bot": bot}),
                        ),
                        EventDraft::new(
                            EventKind::MessageAdded,
                            Author::User(owner),
                            json!({"message": message, "chat": chat, "text": "open the report"}),
                        ),
                        EventDraft::new(EventKind::RunQueued, Author::Bot(bot), queued)
                            .acting(owner),
                        EventDraft::new(EventKind::RunStarted, Author::Bot(bot), started)
                            .acting(owner),
                    ],
                    json!({}),
                )
                .await;
            let worker = WorkerRuntime::new(WorkerConfig::for_test(
                "http://127.0.0.1:9",
                "secret",
                false,
                std::time::Duration::from_secs(1),
            ))
            .unwrap();
            worker.set_phase(computer, phase);
            if tracked {
                worker.track_queued_bind_for_test(run, computer);
            }
            Self {
                space,
                account: account(owner),
                worker,
                computer,
                bot,
                chat,
                run,
                message,
            }
        }

        fn context(&self) -> crate::commands::CommandContext<'_> {
            self.space.context_with_worker(&self.worker)
        }

        /// Sends one Message to the Chat under the requested in-flight mode.
        async fn send(&self, fingerprint: &str, mode: Option<InFlightMode>) -> Outcome {
            let mut arguments = send_arguments(self.chat, Vec::new(), "what else can we do?");
            arguments.in_flight_mode = mode;
            let context = self.context();
            send_in_context(&context.send_env(), &self.account, fingerprint, arguments).await
        }
    }

    /// Asserts the send yielded the waiting Run and kept the Computer's place.
    fn assert_seat_kept(fixture: &QueuedComputer, outcome: &Outcome) {
        let ended: Vec<_> = outcome
            .events
            .iter()
            .filter(|event| event.kind == EventKind::RunFinished)
            .collect();
        assert_eq!(ended.len(), 1, "exactly the waiting Run ends");
        assert_eq!(ended[0].data["run"], json!(fixture.run));
        assert_eq!(
            ended[0].data["status"],
            json!("cancelled"),
            "a yield is a quiet cancel and never a failure"
        );
        assert!(outcome.queued.contains(&fixture.bot));
        let queued: Vec<_> = outcome
            .events
            .iter()
            .filter(|event| event.kind == EventKind::RunQueued)
            .collect();
        assert_eq!(queued.len(), 1, "the Message queues one new Run");
        assert_eq!(queued[0].data["bot"], json!(fixture.bot));
        assert_ne!(queued[0].data["run"], json!(fixture.run));
        assert!(
            !outcome
                .events
                .iter()
                .any(|event| event.kind == EventKind::RunSteered),
            "a Message never steers into a Run that cannot answer"
        );
        assert_eq!(
            outcome.result["targets"][0]["position"],
            json!(1),
            "the new Run takes the place the yielded Run left"
        );
        assert_eq!(
            fixture.worker.phase(fixture.computer),
            WorkerPhase::Queued,
            "the hand-off never resets the Computer's queue phase"
        );
        assert!(fixture.worker.has_background_wake(fixture.computer));
        let wakes = fixture
            .worker
            .take_deferred_wakes(fixture.computer, std::time::Instant::now());
        assert_eq!(wakes.len(), 1);
        let wake = &wakes[0];
        assert_eq!(wake.computer, fixture.computer);
        assert_eq!(wake.chat_id, fixture.chat);
        assert_eq!(wake.bot_id, fixture.bot);
        assert_eq!(wake.acting_user_id, fixture.account.id);
        assert_eq!(wake.origin_message_id, fixture.message);
        assert_eq!(wake.thread_id, None, "a 1:1 Chat has no Thread");
        assert_eq!(wake.yielded_run_id, fixture.run);
    }

    /// A User Message never waits behind a Run that is itself waiting for its
    /// Computer: the Run yields the foreground and the Computer keeps its place.
    #[tokio::test]
    async fn a_message_yields_a_run_queued_for_its_hosted_computer() {
        for mode in [InFlightMode::Steer, InFlightMode::Queue] {
            let fixture = QueuedComputer::open(WorkerPhase::Queued, true).await;
            let outcome = fixture.send("yield-seat", Some(mode)).await;
            assert_seat_kept(&fixture, &outcome);
        }
    }

    /// A Run that holds its Computer's channel is executing work, so a Message
    /// leaves it alone and queues behind it as before.
    #[tokio::test]
    async fn a_run_holding_its_computer_is_never_yielded() {
        // The channel came up even though the bind's registration is still in
        // place: the Worker is no longer queueing.
        let awake = QueuedComputer::open(WorkerPhase::Awake, true).await;
        let outcome = awake.send("held-channel", Some(InFlightMode::Queue)).await;
        assert!(
            !outcome
                .events
                .iter()
                .any(|event| event.kind == EventKind::RunFinished),
            "a Message never ends a Run that holds its Computer"
        );
        assert!(!awake.worker.has_background_wake(awake.computer));
        assert!(!awake.worker.has_deferred_wakes(awake.computer));

        // A Run with no queued-bind registration is executing an Action.
        let executing = QueuedComputer::open(WorkerPhase::Queued, false).await;
        let outcome = executing.send("executing", Some(InFlightMode::Queue)).await;
        assert!(
            !outcome
                .events
                .iter()
                .any(|event| event.kind == EventKind::RunFinished)
        );
        assert!(!executing.worker.has_background_wake(executing.computer));
        assert!(!executing.worker.has_deferred_wakes(executing.computer));
    }

    /// A send that records nothing does not keep a queue seat: the seat exists
    /// to hold a place for the batch that ends the yielded Run.
    #[tokio::test]
    async fn a_refused_send_gives_the_queue_seat_back() {
        let fixture = QueuedComputer::open(WorkerPhase::Queued, true).await;
        fixture
            .space
            .record
            .refuse_next_append_matching_for_test("yield-refused");
        let mut arguments = send_arguments(fixture.chat, Vec::new(), "what else can we do?");
        arguments.in_flight_mode = Some(InFlightMode::Steer);
        let context = fixture.context();
        let error = match super::message_send(
            &context.send_env(),
            &fixture.account,
            Id::new(),
            Id::new(),
            "yield-refused".to_owned(),
            arguments,
            None,
        )
        .await
        {
            Ok(_) => panic!("the refused append fails the send"),
            Err(error) => error,
        };
        assert_ne!(
            error.code(),
            neha::error::ErrorCode::InvalidArgument,
            "the refusal is a record failure, not a rejected Message"
        );
        assert!(
            !fixture.worker.has_background_wake(fixture.computer),
            "a send that wrote nothing keeps no seat"
        );
        assert!(!fixture.worker.has_deferred_wakes(fixture.computer));
        let state = fixture.space.plane.state.read().unwrap();
        assert_eq!(
            state.runs[&fixture.run].status,
            neha_record::state::RunStatus::Running,
            "the Run the send never ended still waits"
        );
    }

    /// A threaded Conversation hands the resume Thread to the background wake,
    /// and a Message in another Thread never takes the Run over.
    #[tokio::test]
    async fn a_threaded_wake_names_the_thread_the_message_replies_in() {
        let space = TestSpace::open().await;
        let owner = Id::new();
        let computer = Id::new();
        let bot = Id::new();
        let chat = Id::new();
        let group = Id::new();
        let thread_root = Id::new();
        let in_thread = Id::new();
        let run = Id::new();
        let started = json!({
            "run": run,
            "chat": group,
            "bot": bot,
            "command": Id::new(),
            "message": in_thread,
        });
        let mut queued = started.clone();
        queued["settles_command"] = json!(false);
        space
            .record(
                Id::new(),
                "threaded-wake",
                vec![
                    EventDraft::new(
                        EventKind::UserJoined,
                        Author::User(owner),
                        json!({"display_name": "Ada", "is_admin": true}),
                    ),
                    EventDraft::new(
                        EventKind::ComputerCreated,
                        Author::User(owner),
                        json!({
                            "computer": computer,
                            "owner": owner,
                            "kind": "hosted",
                            "workspace": "/tmp/workspace",
                            "sharing": "shared",
                        }),
                    ),
                    EventDraft::new(
                        EventKind::BotCreated,
                        Author::User(owner),
                        json!({
                            "bot": bot,
                            "owner": owner,
                            "name": "Neha",
                            "computer": computer,
                            "chat": chat,
                        }),
                    ),
                    EventDraft::new(
                        EventKind::ChatCreated,
                        Author::User(owner),
                        json!({"chat": chat, "owner": owner, "bot": bot}),
                    ),
                    EventDraft::new(
                        EventKind::GroupCreated,
                        Author::User(owner),
                        json!({"group": group, "owner": owner, "name": "Desk"}),
                    ),
                    EventDraft::new(
                        EventKind::GroupGrantSet,
                        Author::User(owner),
                        json!({
                            "group": group,
                            "principal": {"kind": "bot", "id": bot},
                            "role": "post",
                        }),
                    ),
                    EventDraft::new(
                        EventKind::MessageAdded,
                        Author::User(owner),
                        json!({"message": thread_root, "chat": group, "text": "thread root"}),
                    ),
                    EventDraft::new(
                        EventKind::MessageAdded,
                        Author::User(owner),
                        json!({
                            "message": in_thread,
                            "chat": group,
                            "text": "work in the thread",
                            "reply_to": thread_root,
                        }),
                    ),
                    EventDraft::new(EventKind::RunQueued, Author::Bot(bot), queued).acting(owner),
                    EventDraft::new(EventKind::RunStarted, Author::Bot(bot), started).acting(owner),
                ],
                json!({}),
            )
            .await;
        let worker = WorkerRuntime::new(WorkerConfig::for_test(
            "http://127.0.0.1:9",
            "secret",
            false,
            std::time::Duration::from_secs(1),
        ))
        .unwrap();
        worker.set_phase(computer, WorkerPhase::Queued);
        worker.track_queued_bind_for_test(run, computer);
        let arguments = send_arguments(group, Vec::new(), "and now?");
        let files: Vec<neha_record::state::FileView> = Vec::new();
        let context = space.context_with_worker(&worker);
        let context = context.send_env();
        let input = super::SendInput {
            context: &context,
            arguments: &arguments,
            account: owner,
            command_id: Id::new(),
            session: Id::new(),
            is_group: true,
            intended_thread: Some(thread_root),
            files: &files,
            source_channel: None,
            restore_thread: None,
        };

        let wake = super::queued_computer_wait(&input, bot, true, Some(thread_root), Some("zh-CN"))
            .expect("the threaded Run yields its Computer place");
        assert_eq!(wake.thread_id, Some(thread_root));
        assert_eq!(wake.origin_message_id, in_thread);
        assert_eq!(wake.locale.as_deref(), Some("zh-CN"));

        let elsewhere =
            super::queued_computer_wait(&input, bot, true, Some(Id::new()), Some("zh-CN"));
        assert!(
            elsewhere.is_none(),
            "a Message in another Thread never takes this Run over"
        );
    }

    #[tokio::test]
    async fn automation_and_subagent_delivery_runs_never_yield_to_chat() {
        for origin in [
            neha::record::RunOrigin::Automation,
            neha::record::RunOrigin::SubagentDelivery,
        ] {
            let space = TestSpace::open().await;
            let owner = Id::new();
            let computer = Id::new();
            let bot = Id::new();
            let chat = Id::new();
            let run = Id::new();
            let msg = Id::new();
            space
                .record(
                    Id::new(),
                    &format!("no-yield-{origin:?}"),
                    vec![
                        EventDraft::new(
                            EventKind::UserJoined,
                            Author::User(owner),
                            json!({"display_name": "Ada", "is_admin": true}),
                        ),
                        EventDraft::new(
                            EventKind::ComputerCreated,
                            Author::User(owner),
                            json!({"computer": computer, "owner": owner, "kind": "hosted", "workspace": "/tmp"}),
                        ),
                        EventDraft::new(
                            EventKind::BotCreated,
                            Author::User(owner),
                            json!({"bot": bot, "owner": owner, "name": "Beta", "computer": computer, "chat": chat}),
                        ),
                        EventDraft::new(
                            EventKind::ChatCreated,
                            Author::User(owner),
                            json!({"chat": chat, "owner": owner, "bot": bot}),
                        ),
                        EventDraft::new(
                            EventKind::MessageAdded,
                            Author::User(owner),
                            json!({"message": msg, "chat": chat, "text": "trigger"}),
                        ),
                        EventDraft::new(
                            EventKind::RunQueued,
                            Author::Bot(bot),
                            json!({
                                "run": run,
                                "chat": chat,
                                "bot": bot,
                                "command": Id::new(),
                                "message": msg,
                                "settles_command": false,
                                "origin": origin,
                            }),
                        )
                        .acting(owner),
                        EventDraft::new(
                            EventKind::RunStarted,
                            Author::Bot(bot),
                            json!({
                                "run": run,
                                "chat": chat,
                                "bot": bot,
                                "command": Id::new(),
                                "message": msg,
                            }),
                        )
                        .acting(owner),
                    ],
                    json!({}),
                )
                .await;
            let worker = WorkerRuntime::new(WorkerConfig::for_test(
                "http://127.0.0.1:9",
                "secret",
                false,
                std::time::Duration::from_secs(1),
            ))
            .unwrap();
            worker.set_phase(computer, WorkerPhase::Queued);
            worker.track_queued_bind_for_test(run, computer);
            let arguments = send_arguments(chat, Vec::new(), "hi there");
            let files: Vec<neha_record::state::FileView> = Vec::new();
            let context = space.context_with_worker(&worker);
            let context = context.send_env();
            let input = super::SendInput {
                context: &context,
                arguments: &arguments,
                account: owner,
                command_id: Id::new(),
                session: Id::new(),
                is_group: false,
                intended_thread: None,
                files: &files,
                source_channel: None,
                restore_thread: None,
            };
            assert!(
                super::queued_computer_wait(&input, bot, false, None, None).is_none(),
                "{origin:?} Run must never yield to a foreground Chat message"
            );
        }
    }

    /// Seeds one started Run in the 1:1 Chat that is not attached to a pump.
    async fn seed_started_run(
        space: &TestSpace,
        owner: Id,
        bot: Id,
        chat: Id,
        origin: neha::record::RunOrigin,
        subagent: Option<Id>,
        quiet: bool,
    ) -> (Id, Id) {
        let run = Id::new();
        let message = Id::new();
        let mut queued = json!({
            "run": run,
            "chat": chat,
            "bot": bot,
            "command": Id::new(),
            "message": message,
            "settles_command": false,
            "origin": origin,
        });
        let mut started = json!({
            "run": run,
            "chat": chat,
            "bot": bot,
            "command": Id::new(),
            "message": message,
        });
        if let Some(subagent) = subagent {
            queued["subagent"] = json!(subagent);
            started["subagent"] = json!(subagent);
        }
        if quiet {
            queued["quiet"] = json!(true);
        }
        space
            .record(
                Id::new(),
                &format!("started-run-{run}"),
                vec![
                    EventDraft::new(
                        EventKind::MessageAdded,
                        Author::User(owner),
                        json!({"message": message, "chat": chat, "text": "trigger"}),
                    ),
                    EventDraft::new(EventKind::RunQueued, Author::Bot(bot), queued).acting(owner),
                    EventDraft::new(EventKind::RunStarted, Author::Bot(bot), started).acting(owner),
                ],
                json!({}),
            )
            .await;
        (run, message)
    }

    /// Seeds one Run waiting on a pending Question in the 1:1 Chat.
    async fn seed_question_run(
        space: &TestSpace,
        owner: Id,
        bot: Id,
        chat: Id,
        origin: neha::record::RunOrigin,
        subagent: Option<Id>,
        quiet: bool,
    ) -> (Id, Id) {
        let run = Id::new();
        let trigger = Id::new();
        let card = Id::new();
        let question = Id::new();
        let mut queued = json!({
            "run": run,
            "chat": chat,
            "bot": bot,
            "command": Id::new(),
            "message": trigger,
            "settles_command": false,
            "origin": origin,
        });
        let mut started = json!({
            "run": run,
            "chat": chat,
            "bot": bot,
            "command": Id::new(),
            "message": trigger,
        });
        if let Some(subagent) = subagent {
            queued["subagent"] = json!(subagent);
            started["subagent"] = json!(subagent);
        }
        if quiet {
            queued["quiet"] = json!(true);
        }
        space
            .record(
                Id::new(),
                &format!("question-run-{run}"),
                vec![
                    EventDraft::new(
                        EventKind::MessageAdded,
                        Author::User(owner),
                        json!({"message": trigger, "chat": chat, "text": "trigger"}),
                    ),
                    EventDraft::new(EventKind::RunQueued, Author::Bot(bot), queued).acting(owner),
                    EventDraft::new(EventKind::RunStarted, Author::Bot(bot), started).acting(owner),
                    EventDraft::new(
                        EventKind::MessageAdded,
                        Author::Bot(bot),
                        json!({
                            "message": card,
                            "chat": chat,
                            "text": "Pick a format",
                            "run": run,
                            "card": {
                                "kind": "question",
                                "question": question,
                                "input": {"text": "Pick a format"},
                            },
                        }),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::QuestionRequested,
                        Author::Bot(bot),
                        json!({
                            "question": question,
                            "message": card,
                            "run": run,
                            "chat": chat,
                            "bot": bot,
                            "acting": owner,
                            "step": 1,
                            "index": 0,
                            "call": "ask",
                            "input": {"text": "Pick a format"},
                        }),
                    )
                    .acting(owner),
                ],
                json!({}),
            )
            .await;
        (run, question)
    }

    /// Background Runs never receive a foreground Steer; the User's Message
    /// queues a new User Run instead and leaves the background Run untouched.
    #[tokio::test]
    async fn background_runs_are_never_steered_in_a_one_to_one_chat() {
        let cases = [
            (neha::record::RunOrigin::Automation, None, false),
            (neha::record::RunOrigin::ProcessEvent, None, false),
            (neha::record::RunOrigin::SubagentDelivery, None, false),
            (neha::record::RunOrigin::Subagent, Some(Id::new()), false),
            (neha::record::RunOrigin::User, Some(Id::new()), false),
            (neha::record::RunOrigin::User, None, true),
        ];
        for (index, (origin, subagent, quiet)) in cases.into_iter().enumerate() {
            let (space, owner, bot, chat) = primary_live_fixture().await;
            let (run, message) =
                seed_started_run(&space, owner, bot, chat, origin, subagent, quiet).await;
            let pause = neha_bot::run::pause_work_for_test(bot);
            space.plane.runs.set_active_run(bot, chat, None, run, None);
            space.plane.runs.wake_main(space.deps(), bot, chat, None);

            let account = account(owner);
            let outcome = send(
                &space,
                &account,
                &format!("background-steer-{index}-{origin:?}"),
                send_arguments(chat, Vec::new(), "new foreground instruction"),
            )
            .await;
            assert!(
                !outcome
                    .events
                    .iter()
                    .any(|event| event.kind == EventKind::RunSteered),
                "{origin:?} subagent={subagent:?} quiet={quiet} Run must not receive a foreground steer"
            );
            let queued: Vec<_> = outcome
                .events
                .iter()
                .filter(|event| event.kind == EventKind::RunQueued)
                .collect();
            assert_eq!(
                queued.len(),
                1,
                "{origin:?} subagent={subagent:?} quiet={quiet} queues one new User Run"
            );
            assert_ne!(queued[0].data["run"], json!(run));
            assert_eq!(outcome.result["targets"][0]["kind"], json!("queued"));
            let new_run: Id =
                serde_json::from_value(outcome.result["targets"][0]["run"].clone()).unwrap();
            {
                let state = space.plane.state.read().unwrap();
                let background = &state.runs[&run];
                assert_eq!(background.status, neha_record::state::RunStatus::Running);
                assert_eq!(background.message, message);
                assert_eq!(background.origin, origin);
                assert_eq!(background.quiet, quiet);
                let foreground = &state.runs[&new_run];
                assert_eq!(foreground.origin, neha::record::RunOrigin::User);
                assert_eq!(foreground.status, neha_record::state::RunStatus::Queued);
            }
            space.plane.runs.stop();
            pause.release();
        }
    }

    /// The foreground Steer path stays intact for a User Run of the same Chat.
    #[tokio::test]
    async fn a_user_run_is_still_steered_in_a_one_to_one_chat() {
        let (space, owner, bot, chat) = primary_live_fixture().await;
        let (run, message) = seed_started_run(
            &space,
            owner,
            bot,
            chat,
            neha::record::RunOrigin::User,
            None,
            false,
        )
        .await;
        let pause = neha_bot::run::pause_work_for_test(bot);
        space.plane.runs.set_active_run(bot, chat, None, run, None);
        space.plane.runs.wake_main(space.deps(), bot, chat, None);

        let account = account(owner);
        let outcome = send(
            &space,
            &account,
            "foreground-steer",
            send_arguments(chat, Vec::new(), "join the foreground run"),
        )
        .await;
        let steered: Vec<_> = outcome
            .events
            .iter()
            .filter(|event| event.kind == EventKind::RunSteered)
            .collect();
        assert_eq!(steered.len(), 1);
        assert_eq!(steered[0].data["run"], json!(run));
        assert!(
            !outcome
                .events
                .iter()
                .any(|event| event.kind == EventKind::RunQueued)
        );
        assert_eq!(outcome.result["targets"][0]["kind"], json!("steered"));
        let state = space.plane.state.read().unwrap();
        assert_eq!(state.runs[&run].message, message);
        assert_eq!(
            state.runs[&run].status,
            neha_record::state::RunStatus::Running
        );
        drop(state);
        space.plane.runs.stop();
        pause.release();
    }

    /// A background Run's pending Question stays pending when the User sends a
    /// new Message, and the new Message queues a new User Run instead of being
    /// recorded as its answer.
    #[tokio::test]
    async fn background_questions_do_not_swallow_a_new_message_and_stay_answerable() {
        let cases = [
            (neha::record::RunOrigin::Automation, None, false),
            (neha::record::RunOrigin::ProcessEvent, None, false),
            (neha::record::RunOrigin::SubagentDelivery, None, false),
            (neha::record::RunOrigin::Subagent, Some(Id::new()), false),
            (neha::record::RunOrigin::User, Some(Id::new()), false),
            (neha::record::RunOrigin::User, None, true),
            (neha::record::RunOrigin::BoardTask, None, false),
        ];
        for (index, (origin, subagent, quiet)) in cases.into_iter().enumerate() {
            let (space, owner, bot, chat) = primary_fixture().await;
            let (run, question) =
                seed_question_run(&space, owner, bot, chat, origin, subagent, quiet).await;
            let account = account(owner);
            let outcome = send(
                &space,
                &account,
                &format!("background-question-{index}"),
                send_arguments(chat, Vec::new(), "a separate new instruction"),
            )
            .await;
            assert!(
                !outcome
                    .events
                    .iter()
                    .any(|event| event.kind == EventKind::QuestionDecided),
                "{origin:?} subagent={subagent:?} quiet={quiet} Question must not swallow the new Message"
            );
            let queued: Vec<_> = outcome
                .events
                .iter()
                .filter(|event| event.kind == EventKind::RunQueued)
                .collect();
            assert_eq!(queued.len(), 1);
            assert_ne!(queued[0].data["run"], json!(run));
            assert_eq!(outcome.result["targets"][0]["kind"], json!("queued"));
            {
                let state = space.plane.state.read().unwrap();
                assert!(
                    state.questions[&question].pending(),
                    "{origin:?} subagent={subagent:?} quiet={quiet} Question stays pending"
                );
                assert_eq!(
                    state.runs[&run].status,
                    neha_record::state::RunStatus::Waiting
                );
                assert_eq!(state.runs[&run].question, Some(question));
            }
            // The pending Question is still answerable through its explicit
            // answer command (the Card / QuestionDock path).
            let answered = crate::commands::questions::question_decide(
                &space.context().approvals_env(),
                &account,
                Id::new(),
                format!("background-question-answer-{index}"),
                question,
                neha::record::QuestionAnswer::Answered {
                    text: "PDF".to_owned(),
                    option: None,
                    options: None,
                    answers: None,
                },
                None,
            )
            .await
            .expect("the background Question can still be answered explicitly");
            assert!(
                answered
                    .events
                    .iter()
                    .any(|event| event.kind == EventKind::QuestionDecided)
            );
        }
    }

    /// A foreground User Run's `ask_user` Question still answers directly from
    /// the User's next typed Message.
    #[tokio::test]
    async fn a_foreground_user_question_is_still_answered_by_direct_typing() {
        let (space, owner, bot, chat) = primary_fixture().await;
        let (_run, question) = seed_question_run(
            &space,
            owner,
            bot,
            chat,
            neha::record::RunOrigin::User,
            None,
            false,
        )
        .await;
        let account = account(owner);
        let outcome = send(
            &space,
            &account,
            "direct-user-answer",
            send_arguments(chat, Vec::new(), "Use PDF"),
        )
        .await;
        assert!(
            !outcome
                .events
                .iter()
                .any(|event| event.kind == EventKind::RunQueued)
        );
        let decided: Vec<_> = outcome
            .events
            .iter()
            .filter(|event| event.kind == EventKind::QuestionDecided)
            .collect();
        assert_eq!(decided.len(), 1);
        assert_eq!(decided[0].data["question"], json!(question));
        assert_eq!(decided[0].data["decision"]["kind"], json!("answered"));
        assert_eq!(decided[0].data["decision"]["text"], json!("Use PDF"));
        assert_eq!(outcome.result["targets"][0]["kind"], json!("answered"));
        let state = space.plane.state.read().unwrap();
        assert!(!state.questions[&question].pending());
    }

    /// A foreground Question beside a background Question answers only the
    /// foreground one; the background Question stays pending for its Card.
    #[tokio::test]
    async fn mixed_foreground_and_background_questions_answer_only_the_foreground() {
        let (space, owner, bot, chat) = primary_fixture().await;
        let (_background_run, background_question) = seed_question_run(
            &space,
            owner,
            bot,
            chat,
            neha::record::RunOrigin::Automation,
            None,
            false,
        )
        .await;
        let (_foreground_run, foreground_question) = seed_question_run(
            &space,
            owner,
            bot,
            chat,
            neha::record::RunOrigin::User,
            None,
            false,
        )
        .await;
        let account = account(owner);
        let outcome = send(
            &space,
            &account,
            "mixed-questions",
            send_arguments(chat, Vec::new(), "Use PDF"),
        )
        .await;
        let decided: Vec<_> = outcome
            .events
            .iter()
            .filter(|event| event.kind == EventKind::QuestionDecided)
            .collect();
        assert_eq!(decided.len(), 1);
        assert_eq!(decided[0].data["question"], json!(foreground_question));
        assert!(
            !outcome
                .events
                .iter()
                .any(|event| event.kind == EventKind::RunQueued)
        );
        let state = space.plane.state.read().unwrap();
        assert!(!state.questions[&foreground_question].pending());
        assert!(state.questions[&background_question].pending());
    }

    /// A BoardTask Run's Question in its Group Thread still answers directly
    /// from a Message posted in that Thread.
    #[tokio::test]
    async fn a_board_task_question_in_a_thread_is_answered_by_a_thread_message() {
        let space = TestSpace::open().await;
        let owner = Id::new();
        let computer = Id::new();
        let bot = Id::new();
        let chat = Id::new();
        let group = Id::new();
        let root = Id::new();
        let card = Id::new();
        let question = Id::new();
        let run = Id::new();
        space
            .record(
                Id::new(),
                "board-task-thread-question",
                vec![
                    EventDraft::new(
                        EventKind::UserJoined,
                        Author::User(owner),
                        json!({"display_name": "Ada", "is_admin": true}),
                    ),
                    EventDraft::new(
                        EventKind::ComputerCreated,
                        Author::User(owner),
                        json!({
                            "computer": computer,
                            "owner": owner,
                            "kind": "hosted",
                            "workspace": "/tmp/workspace",
                        }),
                    ),
                    EventDraft::new(
                        EventKind::BotCreated,
                        Author::User(owner),
                        json!({
                            "bot": bot,
                            "owner": owner,
                            "name": "Neha",
                            "computer": computer,
                            "chat": chat,
                        }),
                    ),
                    EventDraft::new(
                        EventKind::ChatCreated,
                        Author::User(owner),
                        json!({"chat": chat, "owner": owner, "bot": bot}),
                    ),
                    EventDraft::new(
                        EventKind::GroupCreated,
                        Author::User(owner),
                        json!({"group": group, "owner": owner, "name": "Ops"}),
                    ),
                    EventDraft::new(
                        EventKind::GroupGrantSet,
                        Author::User(owner),
                        json!({
                            "group": group,
                            "principal": {"kind": "bot", "id": bot},
                            "role": "post",
                        }),
                    ),
                    EventDraft::new(
                        EventKind::MessageAdded,
                        Author::User(owner),
                        json!({"message": root, "chat": group, "text": "deploy build"}),
                    ),
                    EventDraft::new(
                        EventKind::RunQueued,
                        Author::Bot(bot),
                        json!({
                            "run": run,
                            "chat": group,
                            "bot": bot,
                            "command": Id::new(),
                            "message": root,
                            "settles_command": false,
                            "origin": "board_task",
                        }),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::RunStarted,
                        Author::Bot(bot),
                        json!({
                            "run": run,
                            "chat": group,
                            "bot": bot,
                            "command": Id::new(),
                            "message": root,
                        }),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::MessageAdded,
                        Author::Bot(bot),
                        json!({
                            "message": card,
                            "chat": group,
                            "text": "Pick an environment",
                            "run": run,
                            "reply_to": root,
                            "card": {
                                "kind": "question",
                                "question": question,
                                "input": {"text": "Pick an environment"},
                            },
                        }),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::QuestionRequested,
                        Author::Bot(bot),
                        json!({
                            "question": question,
                            "message": card,
                            "run": run,
                            "chat": group,
                            "bot": bot,
                            "acting": owner,
                            "step": 1,
                            "index": 0,
                            "call": "ask",
                            "input": {"text": "Pick an environment"},
                        }),
                    )
                    .acting(owner),
                ],
                json!({}),
            )
            .await;
        let account = account(owner);
        let mut arguments = send_arguments(group, Vec::new(), "Use Staging");
        arguments.reply_to = Some(root);
        let outcome = send(&space, &account, "board-task-thread-answer", arguments).await;
        let decided: Vec<_> = outcome
            .events
            .iter()
            .filter(|event| event.kind == EventKind::QuestionDecided)
            .collect();
        assert_eq!(decided.len(), 1);
        assert_eq!(decided[0].data["question"], json!(question));
        assert_eq!(decided[0].data["decision"]["text"], json!("Use Staging"));
        assert!(
            !outcome
                .events
                .iter()
                .any(|event| event.kind == EventKind::RunQueued)
        );
        assert_eq!(outcome.result["targets"][0]["kind"], json!("answered"));
        let state = space.plane.state.read().unwrap();
        assert!(!state.questions[&question].pending());
    }

    mod pure_core_tests {
        use std::collections::HashMap;

        use neha::error::ErrorCode;
        use neha::folder::PathStyle;
        use neha::id::Id;
        use neha::record::{
            APP_CARD_KIND, AppContextEntry, Author, CardData, Event, EventKind,
            MAX_APP_CONTEXT_BYTES, MAX_APP_CONTEXT_ENTRIES, MAX_APP_CONTEXT_ENTRY_BYTES,
        };
        use neha::seq::Seq;
        use neha::time::Timestamp;
        use neha_record::state::{ComputerView, MessageView, State};
        use proptest::prelude::*;
        use serde_json::json;

        use super::super::{resolve_cwd_for_computer, url_candidates, validate_app_context};
        use crate::computer_link::AccessCapabilities;

        fn make_computer(kind: &str, supports_cwd: bool, path_style: PathStyle) -> ComputerView {
            let mut state = State::default();
            let owner = Id::new();
            let computer = Id::new();
            state
                .apply(&Event {
                    seq: Seq::from_i64(1).unwrap(),
                    kind: EventKind::ComputerCreated,
                    version: 1,
                    at: Timestamp::UNIX_EPOCH,
                    author: Author::User(owner),
                    acting: None,
                    command: None,
                    data: json!({
                        "computer": computer,
                        "owner": owner,
                        "kind": "hosted",
                        "workspace": "/tmp/ws",
                        "sharing": "shared",
                    }),
                })
                .unwrap();
            let mut view = state.computers.remove(&computer).unwrap();
            view.kind = kind.to_owned();
            view.supports_cwd = supports_cwd;
            view.path_style = path_style;
            view
        }

        fn app_message(id: Id, thread_id: Option<Id>, card: Option<CardData>) -> MessageView {
            MessageView {
                task_status: None,
                id,
                chat: Id::new(),
                author: Author::Bot(Id::new()),
                acting: None,
                text: String::new(),
                file: None,
                files: Vec::new(),
                card,
                app_context: Vec::new(),
                at: Timestamp::UNIX_EPOCH,
                seq: Seq::from_i64(1).unwrap(),
                run: None,
                runs: Vec::new(),
                mentions: Vec::new(),
                all_bots: false,
                thread_id,
                reply_to: None,
                handoff: None,
                compacted: None,
                compacted_summary: None,
                run_summary: None,
                automation: None,
                source_channel: None,
            }
        }

        fn app_card(kind: &str, server: Option<Id>) -> CardData {
            CardData {
                kind: kind.to_owned(),
                file: None,
                input: None,
                result: None,
                csp: None,
                server,
                permissions: None,
                question: None,
            }
        }

        #[test]
        fn resolve_cwd_for_computer_handles_ssh_local_hosted_windows_writable_and_climb() {
            // Absent cwd always resolves to Ok(None), even without cwd_writable or capabilities.
            let hosted = make_computer("hosted", false, PathStyle::Posix);
            assert_eq!(
                resolve_cwd_for_computer(&hosted, None, None, None).unwrap(),
                None
            );

            // SSH uses ComputerView's own declaration and ignores channel access capabilities.
            let ssh = make_computer("ssh", true, PathStyle::Posix);
            assert_eq!(
                resolve_cwd_for_computer(
                    &ssh,
                    Some(AccessCapabilities::UNSUPPORTED),
                    Some("//srv//repo/./app"),
                    Some(true),
                )
                .unwrap(),
                Some("/srv/repo/app".to_owned())
            );
            let ssh_disabled = make_computer("ssh", false, PathStyle::Posix);
            assert_eq!(
                resolve_cwd_for_computer(
                    &ssh_disabled,
                    Some(AccessCapabilities::SUPPORTED),
                    Some("/srv/repo"),
                    Some(true),
                )
                .err()
                .unwrap()
                .code(),
                ErrorCode::InvalidArgument
            );

            // Local computer uses reported access capabilities; missing capabilities default to UNSUPPORTED.
            let local = make_computer("local", true, PathStyle::Posix);
            assert_eq!(
                resolve_cwd_for_computer(&local, None, Some("/tmp/repo"), Some(true))
                    .err()
                    .unwrap()
                    .code(),
                ErrorCode::InvalidArgument
            );
            assert_eq!(
                resolve_cwd_for_computer(
                    &local,
                    Some(AccessCapabilities::SUPPORTED),
                    Some("/tmp/repo"),
                    Some(true),
                )
                .unwrap(),
                Some("/tmp/repo".to_owned())
            );

            // Hosted computer refuses cwd with hosted-specific refusal when access does not allow it.
            let hosted_err = resolve_cwd_for_computer(
                &hosted,
                Some(AccessCapabilities::UNSUPPORTED),
                Some("/tmp/repo"),
                Some(true),
            )
            .err()
            .unwrap();
            assert_eq!(hosted_err.code(), ErrorCode::InvalidArgument);
            assert!(hosted_err.to_string().contains("Hosted Computer"));

            // Windows path style normalizes drive paths and rejects UNC / traversal climbs.
            let win_access = AccessCapabilities {
                path_style: PathStyle::Windows,
                ..AccessCapabilities::SUPPORTED
            };
            assert_eq!(
                resolve_cwd_for_computer(
                    &local,
                    Some(win_access),
                    Some("c:/work//repo"),
                    Some(true)
                )
                .unwrap(),
                Some(r"C:\work\repo".to_owned())
            );
            assert_eq!(
                resolve_cwd_for_computer(
                    &local,
                    Some(win_access),
                    Some(r"C:\work\..\secret"),
                    Some(true),
                )
                .err()
                .unwrap()
                .code(),
                ErrorCode::InvalidArgument
            );

            // Posix whitespace-only cwd normalizes to None without requiring supports_cwd or cwd_writable.
            assert_eq!(
                resolve_cwd_for_computer(&hosted, None, Some("   "), None).unwrap(),
                None
            );

            // Posix climb (`..`) and relative paths are refused.
            for bad in ["/tmp/../etc", "relative/dir"] {
                assert_eq!(
                    resolve_cwd_for_computer(
                        &local,
                        Some(AccessCapabilities::SUPPORTED),
                        Some(bad),
                        Some(true),
                    )
                    .err()
                    .unwrap()
                    .code(),
                    ErrorCode::InvalidArgument,
                    "expected refusal for {bad}"
                );
            }

            // Missing or false cwd_writable refuses any resolved cwd.
            for writable in [None, Some(false)] {
                assert_eq!(
                    resolve_cwd_for_computer(
                        &local,
                        Some(AccessCapabilities::SUPPORTED),
                        Some("/tmp/repo"),
                        writable,
                    )
                    .err()
                    .unwrap()
                    .code(),
                    ErrorCode::InvalidArgument
                );
            }
        }

        #[test]
        fn validate_app_context_enforces_byte_and_content_boundaries() {
            let mut messages = HashMap::new();
            let mut entries = Vec::with_capacity(MAX_APP_CONTEXT_ENTRIES);
            for _ in 0..MAX_APP_CONTEXT_ENTRIES {
                let id = Id::new();
                messages.insert(
                    id,
                    app_message(id, None, Some(app_card(APP_CARD_KIND, Some(Id::new())))),
                );
                entries.push(AppContextEntry {
                    message: id,
                    text: "a".repeat(MAX_APP_CONTEXT_ENTRY_BYTES),
                });
            }
            let total_bytes: usize = entries.iter().map(|entry| entry.text.len()).sum();
            assert_eq!(total_bytes, MAX_APP_CONTEXT_BYTES);
            assert!(
                validate_app_context(&messages, false, None, &entries).is_ok(),
                "exact MAX_APP_CONTEXT_BYTES budget ({MAX_APP_CONTEXT_BYTES} B) is accepted"
            );

            // Exceeding the per-entry and total byte budget fails with InvalidArgument.
            let mut oversized = entries.clone();
            oversized[0].text.push('a');
            assert!(
                oversized
                    .iter()
                    .map(|entry| entry.text.len())
                    .sum::<usize>()
                    > MAX_APP_CONTEXT_BYTES
            );
            assert_eq!(
                validate_app_context(&messages, false, None, &oversized)
                    .unwrap_err()
                    .code(),
                ErrorCode::InvalidArgument
            );

            // Whitespace-only and NUL-bearing entries fail closed.
            let first = entries[0].message;
            for invalid_text in ["   \n\t ", "ok\0nul"] {
                let bad = [AppContextEntry {
                    message: first,
                    text: invalid_text.to_owned(),
                }];
                assert_eq!(
                    validate_app_context(&messages, false, None, &bad)
                        .unwrap_err()
                        .code(),
                    ErrorCode::InvalidArgument
                );
            }
        }

        proptest! {
            #[test]
            fn validate_app_context_enforces_bounds_card_server_and_thread_rules(
                count in 0usize..=(MAX_APP_CONTEXT_ENTRIES + 3),
                is_group in any::<bool>(),
                has_thread in any::<bool>(),
                same_thread in any::<bool>(),
                duplicate_first in any::<bool>(),
                missing_server in any::<bool>(),
                wrong_card_kind in any::<bool>(),
                entry_len in prop_oneof![
                    3 => 1usize..64,
                    1 => Just(MAX_APP_CONTEXT_ENTRY_BYTES),
                    1 => Just(MAX_APP_CONTEXT_ENTRY_BYTES + 1),
                ],
            ) {
                let target_thread = Id::new();
                let other_thread = Id::new();
                let intended_thread = has_thread.then_some(target_thread);

                let mut messages = HashMap::new();
                let mut entries = Vec::with_capacity(count);
                let mut first_msg = None;

                for idx in 0..count {
                    let msg_id = if duplicate_first && idx == 1 && first_msg.is_some() {
                        first_msg.unwrap()
                    } else {
                        let id = Id::new();
                        if idx == 0 {
                            first_msg = Some(id);
                        }
                        id
                    };
                    let msg_thread = if is_group {
                        Some(if same_thread || idx > 0 {
                            target_thread
                        } else {
                            other_thread
                        })
                    } else {
                        None
                    };
                    let card_kind = if wrong_card_kind && idx == 0 {
                        "other"
                    } else {
                        APP_CARD_KIND
                    };
                    let server = if missing_server && idx == 0 {
                        None
                    } else {
                        Some(Id::new())
                    };
                    messages.entry(msg_id).or_insert_with(|| {
                        app_message(msg_id, msg_thread, Some(app_card(card_kind, server)))
                    });
                    entries.push(AppContextEntry {
                        message: msg_id,
                        text: "a".repeat(entry_len),
                    });
                }

                let result = validate_app_context(&messages, is_group, intended_thread, &entries);
                let total_bytes: usize = entries.iter().map(|e| e.text.len()).sum();
                let entries_within_limit = entries
                    .iter()
                    .all(|e| e.text.len() <= MAX_APP_CONTEXT_ENTRY_BYTES);
                let expected_ok = count == 0
                    || (count <= MAX_APP_CONTEXT_ENTRIES
                        && !(is_group && intended_thread.is_none())
                        && !(duplicate_first && count >= 2)
                        && !missing_server
                        && !wrong_card_kind
                        && !(is_group && !same_thread)
                        && entries_within_limit
                        && total_bytes <= MAX_APP_CONTEXT_BYTES);

                prop_assert_eq!(result.is_ok(), expected_ok);
            }

            #[test]
            fn url_candidates_returns_valid_non_empty_ascii_tokens_for_arbitrary_utf8(
                text in "\\PC{0,200}",
            ) {
                let candidates = url_candidates(&text);
                for candidate in candidates {
                    prop_assert!(!candidate.is_empty());
                    prop_assert!(text.contains(candidate));
                    let lower = candidate.to_ascii_lowercase();
                    prop_assert!(lower.starts_with("http://") || lower.starts_with("https://"));
                    let valid_bytes = candidate.bytes().all(|b| {
                        b.is_ascii_graphic()
                            && !matches!(b, b'"' | b'\'' | b'<' | b'>' | b'`' | b'\\')
                    });
                    prop_assert!(valid_bytes);
                    let no_trailing_punct = !candidate.ends_with(|c: char| {
                        matches!(
                            c,
                            '.' | ',' | ';' | ':' | '!' | '?' | ')' | ']' | '}' | '>' | '"' | '\''
                        )
                    });
                    prop_assert!(no_trailing_punct);
                }
            }

            #[test]
            fn url_candidates_extracts_clean_urls_and_ignores_prefixed_words(
                https in any::<bool>(),
                host in "[a-z]{2,10}\\.[a-z]{2,5}",
                slug in "[a-z0-9_-]{1,16}",
                prefix_word in "[a-zA-Z0-9+.-]{1,6}",
                punct in prop_oneof![Just("."), Just("),"), Just("!"), Just("?"), Just("]")],
            ) {
                let scheme = if https { "https" } else { "http" };
                let url = format!("{scheme}://{host}/t/{slug}");
                let prose = format!("Check ({url}{punct} please");
                prop_assert_eq!(url_candidates(&prose), vec![url.as_str()]);

                let glued = format!("{prefix_word}{url}");
                prop_assert!(
                    url_candidates(&glued).is_empty(),
                    "word-prefixed URL must not match: {glued}"
                );
            }
        }
    }

    #[tokio::test]
    async fn app_context_scrubs_a_bots_static_mcp_credential() {
        use neha::record::AppContextEntry;

        let space = TestSpace::open().await;
        let owner = Id::new();
        let bot = Id::new();
        let computer = Id::new();
        let chat = Id::new();
        let file = Id::new();
        let message = Id::new();
        let server = Id::new();
        let secret = "bot-app-context-secret-999";
        space
            .record(
                Id::new(),
                "bot-app-context-fixture",
                vec![
                    EventDraft::new(
                        EventKind::UserJoined,
                        Author::User(owner),
                        json!({"display_name": "Ada", "is_admin": true}),
                    ),
                    EventDraft::new(
                        EventKind::ComputerCreated,
                        Author::User(owner),
                        json!({
                            "computer": computer,
                            "owner": owner,
                            "kind": "hosted",
                            "workspace": "/tmp/workspace",
                        }),
                    ),
                    EventDraft::new(
                        EventKind::BotCreated,
                        Author::User(owner),
                        json!({
                            "bot": bot,
                            "owner": owner,
                            "name": "Triage Bot",
                            "computer": computer,
                            "chat": chat,
                        }),
                    ),
                    EventDraft::new(
                        EventKind::ChatCreated,
                        Author::User(owner),
                        json!({"chat": chat, "owner": owner, "bot": bot}),
                    ),
                    EventDraft::new(
                        EventKind::McpServerAdded,
                        Author::User(owner),
                        json!({
                            "server": server,
                            "name": "github",
                            "url": "https://api.githubcopilot.com/mcp/",
                            "scope": "space",
                            "by": owner,
                        }),
                    ),
                    EventDraft::new(
                        EventKind::FileAdded,
                        Author::User(owner),
                        json!({
                            "file": file,
                            "chat": chat,
                            "name": "search-app.html",
                            "media_type": crate::mcp::APP_MIME_TYPE,
                            "size": 4,
                            "sha256": "a".repeat(64),
                        }),
                    ),
                    EventDraft::new(
                        EventKind::MessageAdded,
                        Author::Bot(bot),
                        json!({
                            "message": message,
                            "chat": chat,
                            "text": "",
                            "card": {
                                "kind": "app",
                                "file": file,
                                "input": {},
                                "result": {"content": []},
                                "csp": "default-src 'none'",
                                "server": server,
                            },
                        }),
                    )
                    .acting(owner)
                    .at_version(2),
                ],
                json!({}),
            )
            .await;
        space
            .plane
            .secrets
            .store_bot_mcp_credential(server, bot, secret)
            .await
            .unwrap();
        let entries = [AppContextEntry {
            message,
            text: format!("leaked {secret}"),
        }];
        let sanitized =
            super::scrub_app_context(&space.context().send_env(), owner, chat, &entries)
                .await
                .unwrap();
        assert_eq!(sanitized.len(), 1, "the scrubbed entry stays");
        assert!(
            !sanitized[0].text.contains(secret),
            "a Bot's static MCP credential must be scrubbed from app_context: {:?}",
            sanitized[0].text
        );
        assert!(
            sanitized[0].text.contains("[redacted]"),
            "scrubbed text carries [redacted]: {:?}",
            sanitized[0].text
        );
    }
}
