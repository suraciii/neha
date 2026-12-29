//! The 24-hour temporary Bot chat link commands: creating, reading, and
//! revoking one owner's anonymous chat link, plus the per-Space in-memory
//! message-cap and rate-limit guard.
//!
//! Temporary chat links stay outside the append-only Space Record: a link's
//! pointer JSON lives under `public-temp-chats/<sha256(token)>.json` in Blobs,
//! and the raw bearer token plus metadata are sealed in auxiliary secrets
//! under `bot-temp-chat-link:<bot_id>`. Every `/c/` request validates both
//! the blob pointer and the current sealed secret so revocation is immediate
//! and fail-closed even on eventually-consistent object stores. A periodic
//! Space maintenance pass reclaims expired link blobs, sealed secrets, and
//! their in-memory rate buckets.

use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use neha::flags::FeatureFlag;
use neha::id::Id;
use neha::memory::{MemoryKind, MemoryScope};
use neha::surface::{BotTempChatCreate, BotTempChatRevoke, BotTempChatStatus};
use neha::template::{BOT_TEMPLATE_FORMAT, BOT_TEMPLATE_VERSION, BotTemplate};
use neha::time::Timestamp;
use neha_blob::blobs::Blobs;
use rand::Rng as _;
use serde::{Deserialize, Serialize};

use crate::commands::plane::CommandPlane;
use crate::error::ApiError;
use crate::identity::Account;
use crate::secrets::Secrets;
use neha_space_api::responses::{BotTempChatRevokeResult, BotTempChatStatusResult};

use super::authority::{evaluate_flag, require_flag};
use super::bot_template::refuse_hard_blocks;
use super::{BotsEnv, Outcome, json_error, store_error};

/// Fixed 24-hour lifetime of one temporary chat link, in microseconds.
pub(crate) const TEMP_CHAT_TTL_MICROS: i64 = 24 * 60 * 60 * 1_000_000;
/// Maximum visitor messages allowed over one temporary chat link's lifetime.
pub(crate) const TEMP_CHAT_MAX_MESSAGES: u32 = 100;
/// Maximum messages carried in one stateless visitor turn request.
pub(crate) const TEMP_CHAT_MAX_TURNS: usize = 30;
/// Maximum characters accepted in one visitor or assistant message.
pub(crate) const TEMP_CHAT_MAX_MESSAGE_CHARS: usize = 4_000;
/// Maximum output tokens requested from the Model for one temporary chat reply.
pub(crate) const TEMP_CHAT_MAX_OUTPUT_TOKENS: u32 = 2_048;
/// Maximum visitor requests per minute per `(token_hash, client_ip)`.
const TEMP_CHAT_RATE_LIMIT_PER_MIN: usize = 10;
/// Sliding window duration for per-IP rate limiting.
const TEMP_CHAT_RATE_WINDOW: Duration = Duration::from_secs(60);
/// Upper bound on tracked in-memory guard buckets. Expired buckets are pruned
/// first, then the least recently seen buckets are evicted before inserting.
pub(crate) const MAX_GUARD_ENTRIES: usize = 4_096;

/// Auxiliary-secret prefix sealing one Bot's active temporary chat link.
const TEMP_CHAT_LINK_SECRET_PREFIX: &str = "bot-temp-chat-link:";

pub(crate) fn temp_chat_link_secret_name(bot: Id) -> String {
    format!("{TEMP_CHAT_LINK_SECRET_PREFIX}{bot}")
}

/// Public blob pointer stored at `public-temp-chats/<token_hash>.json`.
///
/// Carries only the opaque Bot id and lifetime timestamps — never Space,
/// Owner, or token material.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct PublicTempChatPointer {
    pub(crate) bot: Id,
    pub(crate) created_at: Timestamp,
    pub(crate) expires_at: Timestamp,
}

/// Sealed auxiliary secret stored under `bot-temp-chat-link:<bot_id>`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct SealedTempChatLink {
    pub(crate) token: String,
    pub(crate) token_hash: String,
    pub(crate) created_at: Timestamp,
    pub(crate) expires_at: Timestamp,
    /// Persisted lifetime visitor message count across restarts and passivations.
    #[serde(default)]
    pub(crate) used_messages: u32,
}

/// Why one temporary chat turn was refused by [`TempChatGuard`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TempChatLimitError {
    /// Per-IP rate limit exceeded (`10/min`).
    RateLimited,
}

/// Why incrementing the persisted per-link message counter failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TempChatConsumeError {
    /// The link was revoked, rotated, or expired.
    NotFound,
    /// Per-link lifetime message fuse reached (`100` messages).
    MessageLimitReached,
    /// Transient storage failure or persistent CAS contention.
    Unavailable,
}

/// Maximum CAS attempts when incrementing a temporary chat link's message count.
const MAX_TEMP_CHAT_CAS_RETRIES: usize = 16;

/// Process-local per-IP sliding-window rate limiter (`10/min`) for temporary
/// chat links, owned by [`crate::commands::plane::CommandPlane`].
///
/// The lifetime 100-message fuse is persisted in [`SealedTempChatLink`] via
/// `replace_secret` CAS so restarts and Cluster passivations never reset it.
#[derive(Default)]
pub(crate) struct TempChatGuard {
    state: Mutex<TempChatGuardState>,
}

#[derive(Default)]
struct TempChatGuardState {
    rates: HashMap<(String, String), VecDeque<Instant>>,
}

impl TempChatGuard {
    /// Checks the per-IP sliding-window rate limit (`10/min`), recording the
    /// accepted timestamp without mutating buckets on rejected calls.
    pub(crate) fn check_and_record_rate(
        &self,
        token_hash: &str,
        client_key: &str,
        now: Instant,
    ) -> Result<(), TempChatLimitError> {
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let cutoff = now.checked_sub(TEMP_CHAT_RATE_WINDOW);
        let rate_key = (token_hash.to_owned(), client_key.to_owned());
        if let Some(window) = guard.rates.get_mut(&rate_key) {
            if let Some(cutoff) = cutoff {
                while window.front().is_some_and(|instant| *instant < cutoff) {
                    window.pop_front();
                }
            }
            if window.len() >= TEMP_CHAT_RATE_LIMIT_PER_MIN {
                return Err(TempChatLimitError::RateLimited);
            }
            window.push_back(now);
            return Ok(());
        }
        // A flood of distinct IPs must not grow the map without bound: prune
        // expired buckets first, then evict the least recently seen buckets
        // until the new one fits.
        if guard.rates.len() >= MAX_GUARD_ENTRIES {
            if let Some(cutoff) = cutoff {
                guard
                    .rates
                    .retain(|_, window| window.back().is_some_and(|last| *last >= cutoff));
            }
            if guard.rates.len() >= MAX_GUARD_ENTRIES
                && let Some(oldest) = guard
                    .rates
                    .iter()
                    .min_by_key(|(_, instants)| instants.back().copied())
                    .map(|(key, _)| key.clone())
            {
                guard.rates.remove(&oldest);
            }
        }
        guard.rates.entry(rate_key).or_default().push_back(now);
        Ok(())
    }

    /// Clears rate-limit buckets associated with one `token_hash`.
    pub(crate) fn clear(&self, token_hash: &str) {
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.rates.retain(|(hash, _), _| hash != token_hash);
    }

    /// Number of tracked rate-limit buckets, for tests.
    #[cfg(test)]
    pub(crate) fn tracked_rate_buckets(&self) -> usize {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .rates
            .len()
    }
}

/// Parses and validates one decoded `SealedTempChatLink` JSON payload.
fn parse_sealed_link(raw: &str) -> Option<SealedTempChatLink> {
    let parsed = serde_json::from_str::<SealedTempChatLink>(raw).ok()?;
    let decoded = URL_SAFE_NO_PAD.decode(parsed.token.as_bytes()).ok()?;
    if decoded.len() != 32
        || super::public_links::public_link_token_hash(&decoded) != parsed.token_hash
    {
        return None;
    }
    Some(parsed)
}

/// Atomically increments a temporary chat link's persisted `used_messages`
/// counter via `replace_secret` CAS, enforcing `<= TEMP_CHAT_MAX_MESSAGES`.
pub(crate) async fn consume_temp_chat_message(
    secrets: &Secrets,
    bot: Id,
    expected_token_hash: &str,
    now: Timestamp,
) -> Result<u32, TempChatConsumeError> {
    let secret_name = temp_chat_link_secret_name(bot);
    for _ in 0..MAX_TEMP_CHAT_CAS_RETRIES {
        let Some((raw, expected_ciphertext)) = secrets
            .get_named_secret_slot(&secret_name)
            .await
            .map_err(|_| TempChatConsumeError::Unavailable)?
        else {
            return Err(TempChatConsumeError::NotFound);
        };
        let Some(mut parsed) = parse_sealed_link(&raw) else {
            return Err(TempChatConsumeError::NotFound);
        };
        if parsed.token_hash != expected_token_hash || now >= parsed.expires_at {
            return Err(TempChatConsumeError::NotFound);
        }
        if parsed.used_messages >= TEMP_CHAT_MAX_MESSAGES {
            return Err(TempChatConsumeError::MessageLimitReached);
        }
        parsed.used_messages = parsed.used_messages.saturating_add(1);
        let next_used = parsed.used_messages;
        let next_bytes =
            serde_json::to_vec(&parsed).map_err(|_| TempChatConsumeError::Unavailable)?;
        let replaced = secrets
            .replace_named_secret(&secret_name, &expected_ciphertext, &next_bytes)
            .await
            .map_err(|_| TempChatConsumeError::Unavailable)?;
        if replaced {
            return Ok(next_used);
        }
    }
    Err(TempChatConsumeError::Unavailable)
}

/// Whether this Space can generate and serve public temporary chat links now.
fn links_available(context: &BotsEnv<'_>) -> bool {
    context
        .core
        .config
        .public_pages_enabled(context.core.deployment)
        && context.core.config.public_pages.origin.is_some()
}

/// Reads and parses the sealed temporary chat link for `bot`, if any.
pub(crate) async fn read_sealed_link(
    secrets: &Secrets,
    bot: Id,
) -> Result<Option<SealedTempChatLink>, ApiError> {
    let secret_name = temp_chat_link_secret_name(bot);
    let Some(raw) = secrets
        .get_named_secret(&secret_name)
        .await
        .map_err(|_| ApiError::internal("the temporary chat link could not be read"))?
    else {
        return Ok(None);
    };
    Ok(parse_sealed_link(&raw))
}

/// Removes one Bot's temporary chat link sealed secret, blob pointer, and
/// in-memory counters.
///
/// Deletes the authoritative sealed secret first so revocation takes effect
/// immediately and fail-closed even if the subsequent blob deletion fails
/// transiently (e.g., on S3). Safe to call when no link exists.
pub(crate) async fn delete_temp_chat_link_assets(
    blobs: &Blobs,
    secrets: &Secrets,
    guard: &TempChatGuard,
    bot: Id,
    now: Timestamp,
) -> Result<bool, ApiError> {
    let secret_name = temp_chat_link_secret_name(bot);
    let existing = read_sealed_link(secrets, bot).await?;
    let was_active = existing.as_ref().is_some_and(|link| now < link.expires_at);
    secrets
        .delete_named_secret(&secret_name)
        .await
        .map_err(|_| ApiError::internal("the temporary chat link could not be removed"))?;
    if let Some(link) = &existing {
        guard.clear(&link.token_hash);
        if let Err(error) = blobs.delete_public_temp_chat(&link.token_hash).await {
            tracing::warn!(
                target: "neha::space",
                event = "temp_chat.blob_delete_failed",
                %bot,
                error = %error,
                "revoked sealed temporary chat link secret, but removing its blob pointer failed"
            );
        }
    }
    Ok(was_active)
}

/// Reclaims expired temporary chat link blobs, sealed secrets, and in-memory
/// rate buckets for every Bot in this Space.
///
/// Batch the lookup outside the library lock. A rotated link has a new blob
/// key, but shares the Bot's secret name, so recheck it under the creation lock.
pub(crate) async fn sweep_expired_temp_chat_links(plane: &CommandPlane, now: Timestamp) -> usize {
    let names = {
        let Ok(state) = plane.state.read() else {
            return 0;
        };
        state
            .bots
            .keys()
            .copied()
            .map(temp_chat_link_secret_name)
            .collect::<Vec<_>>()
    };
    let Ok(secrets) = plane.secrets.open_secrets_batch(&names).await else {
        tracing::warn!(target: "neha::space", "could not read temporary chat links for expiry");
        return 0;
    };
    let mut reclaimed = 0;
    for (name, raw) in secrets {
        let Some(link) = raw.ok().and_then(|raw| parse_sealed_link(&raw)) else {
            continue;
        };
        if now < link.expires_at {
            continue;
        }
        plane.temp_chat.clear(&link.token_hash);
        // Expiry already denies access. Keep the pointer discoverable for the
        // next sweep if remote deletion fails; don't hold the lock over S3.
        if let Err(error) = plane.blobs.delete_public_temp_chat(&link.token_hash).await {
            tracing::warn!(target: "neha::space", %error, "could not remove expired temporary chat blob");
            continue;
        }
        let removed = crate::commands::command_root(async {
            let _library = plane.locks.library().await;
            let current = plane.secrets.get_named_secret(&name).await?;
            if !current
                .as_deref()
                .and_then(parse_sealed_link)
                .is_some_and(|current| current.token_hash == link.token_hash)
            {
                return Ok(false);
            }
            plane
                .secrets
                .delete_named_secret(&name)
                .await
                .map(|()| true)
        })
        .await;
        match removed {
            Ok(true) => reclaimed += 1,
            Ok(false) => {}
            Err(error) => {
                tracing::warn!(target: "neha::space", %error, "could not remove expired temporary chat secret")
            }
        }
    }
    reclaimed
}

/// Checks that `account` owns `bot`.
fn check_owned_bot(context: &BotsEnv<'_>, account: &Account, bot: Id) -> Result<(), ApiError> {
    let state = context
        .core
        .state
        .read()
        .map_err(|_| ApiError::internal("state lock"))?;
    if state.owned_bot(bot, account.id).is_none() {
        return Err(ApiError::not_found("no such Bot"));
    }
    Ok(())
}

/// Checks that `account` owns `bot` and that `bot` is eligible for a temporary
/// chat link (neither Primary Bot nor backed by a Personal Model).
fn check_shareable_bot(
    context: &BotsEnv<'_>,
    account: &Account,
    bot: Id,
) -> Result<(String, String, String), ApiError> {
    let state = context
        .core
        .state
        .read()
        .map_err(|_| ApiError::internal("state lock"))?;
    let Some(view) = state.owned_bot(bot, account.id) else {
        return Err(ApiError::not_found("no such Bot"));
    };
    if state.primary_bot(view.owner) == Some(bot) || state.manages_space(bot, account.id) {
        return Err(ApiError::forbidden(
            "the Primary Bot cannot be shared through a temporary chat link",
        ));
    }
    if crate::model::personal::uses(&state, view) {
        return Err(ApiError::invalid_argument(
            "this Bot uses a Personal Model and cannot be shared through a temporary chat link; switch it to a Space or Deployment Model first",
        ));
    }
    Ok((
        view.name.clone(),
        view.description.clone().unwrap_or_default(),
        view.instructions.clone().unwrap_or_default(),
    ))
}

fn inactive_status(bot: Id) -> BotTempChatStatusResult {
    BotTempChatStatusResult {
        bot,
        active: false,
        url: None,
        created_at: None,
        expires_at: None,
        used_messages: 0,
        max_messages: TEMP_CHAT_MAX_MESSAGES,
    }
}

fn status_outcome(result: BotTempChatStatusResult) -> Result<Outcome, ApiError> {
    Outcome::read(result)
}

/// Creates (or returns an already active) 24-hour temporary chat link for one
/// owned Bot.
pub(super) async fn bot_temp_chat_create(
    context: &BotsEnv<'_>,
    account: &Account,
    _command_id: Id,
    _fingerprint: String,
    arguments: BotTempChatCreate,
) -> Result<Outcome, ApiError> {
    require_flag(
        context.core.state,
        &context.plugins.ruleset(context.core.config),
        FeatureFlag::BotTempChatLink,
        account,
    )?;
    let _library = context.core.locks.library().await;
    let bot = arguments.bot;
    let (name, description, instructions) = check_shareable_bot(context, account, bot)?;
    if !links_available(context) {
        return Err(ApiError::invalid_argument(
            "public temporary chat links are not enabled for this Space",
        ));
    }

    let now = context.core.expiry.clock().now();
    // Enforce at most one active temporary link per Bot without silently
    // extending its 24-hour TTL.
    if let Some(existing) = read_sealed_link(context.secrets.provider_keys, bot).await? {
        if now < existing.expires_at
            && context
                .files
                .blobs
                .get_public_temp_chat(&existing.token_hash)
                .await?
                .is_some()
        {
            let url = context.core.config.public_temp_chat_link(
                context.core.deployment,
                context.core.space_id,
                &existing.token,
            );
            return status_outcome(BotTempChatStatusResult {
                bot,
                active: true,
                url,
                created_at: Some(existing.created_at),
                expires_at: Some(existing.expires_at),
                used_messages: existing.used_messages,
                max_messages: TEMP_CHAT_MAX_MESSAGES,
            });
        }
        // Clean up expired or orphaned link assets before minting a new link.
        let _ = context
            .files
            .blobs
            .delete_public_temp_chat(&existing.token_hash)
            .await;
        context.delivery.temp_chat.clear(&existing.token_hash);
    }

    // Scan the Bot's exposed prompt surface (name, description, instructions,
    // and owner-scope Rule Guidelines) for hard-blocked credentials before
    // minting a public link.
    let guidelines = context
        .core
        .store
        .reader()
        .bot_memories_where(bot, true, Some(MemoryKind::Rule), Some(MemoryScope::Owner))
        .await
        .map_err(store_error)?
        .into_iter()
        .map(|memory| memory.text)
        .collect::<Vec<_>>();
    let scan_template = BotTemplate {
        format: BOT_TEMPLATE_FORMAT.to_owned(),
        version: BOT_TEMPLATE_VERSION,
        name,
        description,
        picture: None,
        instructions: (!instructions.is_empty()).then_some(instructions),
        guidelines,
        starter_prompts: Vec::new(),
        skills: Vec::new(),
        recommended_plugins: Vec::new(),
        setup_notes: Vec::new(),
    };
    let _scan = refuse_hard_blocks(&scan_template)?;

    let mut raw = [0_u8; 32];
    rand::rng().fill_bytes(&mut raw);
    let token_hash = super::public_links::public_link_token_hash(&raw);
    let token = URL_SAFE_NO_PAD.encode(raw);
    let created_at = now;
    let expires_at = Timestamp::from_microseconds(
        created_at
            .as_microseconds()
            .saturating_add(TEMP_CHAT_TTL_MICROS),
    )
    .ok_or_else(|| ApiError::internal("temporary chat expiry overflow"))?;

    let pointer = PublicTempChatPointer {
        bot,
        created_at,
        expires_at,
    };
    let pointer_bytes = serde_json::to_vec(&pointer).map_err(json_error)?;
    let sealed = SealedTempChatLink {
        token: token.clone(),
        token_hash: token_hash.clone(),
        created_at,
        expires_at,
        used_messages: 0,
    };
    let sealed_bytes = serde_json::to_vec(&sealed).map_err(json_error)?;
    let secret_name = temp_chat_link_secret_name(bot);

    context
        .files
        .blobs
        .put_public_temp_chat(&token_hash, &pointer_bytes)
        .await?;
    if let Err(error) = context
        .secrets
        .provider_keys
        .put_named_secret(&secret_name, &sealed_bytes)
        .await
    {
        let _ = context
            .files
            .blobs
            .delete_public_temp_chat(&token_hash)
            .await;
        tracing::warn!(
            target: "neha::space",
            event = "temp_chat.secret_write_failed",
            %bot,
            error = %error,
            "failed to store sealed temporary chat link secret"
        );
        return Err(ApiError::internal(
            "the temporary chat link could not be stored",
        ));
    }

    let url = context.core.config.public_temp_chat_link(
        context.core.deployment,
        context.core.space_id,
        &token,
    );
    status_outcome(BotTempChatStatusResult {
        bot,
        active: true,
        url,
        created_at: Some(created_at),
        expires_at: Some(expires_at),
        used_messages: 0,
        max_messages: TEMP_CHAT_MAX_MESSAGES,
    })
}

/// Returns one owned Bot's current temporary chat link state.
pub(super) async fn bot_temp_chat_status(
    context: &BotsEnv<'_>,
    account: &Account,
    _command_id: Id,
    _fingerprint: String,
    arguments: BotTempChatStatus,
) -> Result<Outcome, ApiError> {
    let bot = arguments.bot;
    let uses_personal = {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let Some(view) = state.owned_bot(bot, account.id) else {
            return Err(ApiError::not_found("no such Bot"));
        };
        crate::model::personal::uses(&state, view)
    };
    if uses_personal
        || !evaluate_flag(
            context.core.state,
            &context.plugins.ruleset(context.core.config),
            FeatureFlag::BotTempChatLink,
            account,
        )
        .enabled
    {
        return status_outcome(inactive_status(bot));
    }
    let Some(existing) = read_sealed_link(context.secrets.provider_keys, bot).await? else {
        return status_outcome(inactive_status(bot));
    };
    let now = context.core.expiry.clock().now();
    if now >= existing.expires_at {
        return status_outcome(inactive_status(bot));
    }
    let has_blob = context
        .files
        .blobs
        .get_public_temp_chat(&existing.token_hash)
        .await?
        .is_some();
    if !has_blob {
        return status_outcome(inactive_status(bot));
    }
    let url = context.core.config.public_temp_chat_link(
        context.core.deployment,
        context.core.space_id,
        &existing.token,
    );
    status_outcome(BotTempChatStatusResult {
        bot,
        active: true,
        url,
        created_at: Some(existing.created_at),
        expires_at: Some(existing.expires_at),
        used_messages: existing.used_messages,
        max_messages: TEMP_CHAT_MAX_MESSAGES,
    })
}

/// Revokes one owned Bot's active temporary chat link immediately.
pub(super) async fn bot_temp_chat_revoke(
    context: &BotsEnv<'_>,
    account: &Account,
    _command_id: Id,
    _fingerprint: String,
    arguments: BotTempChatRevoke,
) -> Result<Outcome, ApiError> {
    let _library = context.core.locks.library().await;
    let bot = arguments.bot;
    check_owned_bot(context, account, bot)?;
    let now = context.core.expiry.clock().now();
    let revoked = delete_temp_chat_link_assets(
        context.files.blobs,
        context.secrets.provider_keys,
        context.delivery.temp_chat,
        bot,
        now,
    )
    .await?;
    let result = BotTempChatRevokeResult { bot, revoked };
    Outcome::read(result)
}
