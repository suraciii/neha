//! Lightweight authenticated attention summary for non-resident clients.
//!
//! Desktop shells keep at most a few live Space WebSockets open at once. Any
//! saved Space beyond that resident cap polls `GET /api/space/attention` over
//! its existing browser session cookie so badges and native notifications stay
//! up to date without keeping an extra renderer and WebSocket alive.
//!
//! Privacy invariant: this endpoint returns only identifiers, wait kinds, Bot
//! names, and the caller's mute state — never message bodies, prompts, tool
//! arguments, or private content.

use std::collections::HashSet;
use std::sync::Arc;

use axum::Json;
use axum::extract::State;
use neha::id::Id;
use neha::record::NotificationScope;
use serde::Serialize;

use crate::commands::responses::{AttentionConversationKind, AttentionKind};
use crate::commands::store_error;
use crate::error::ApiError;

use super::{Authed, SpaceServer};

#[derive(Serialize)]
pub(super) struct SpaceAttentionBody {
    waiting_bots: usize,
    items: Vec<SpaceAttentionItem>,
}

#[derive(Serialize)]
struct SpaceAttentionItem {
    id: Id,
    kind: &'static str,
    bot_name: String,
    conversation: Id,
    muted: bool,
}

/// Returns the caller's waiting count and minimal waiting items for this Space.
pub(super) async fn get(
    State(server): State<Arc<SpaceServer>>,
    Authed { account, .. }: Authed,
) -> Result<Json<SpaceAttentionBody>, ApiError> {
    let pending_approvals = server
        .store
        .reader()
        .pending_approvals(None, false)
        .await
        .map_err(store_error)?;
    let pending_requests = server
        .store
        .reader()
        .pending_vault_requests(Some(account.id), None, false)
        .await
        .map_err(store_error)?;

    let (waiting_bots, items) = {
        let state = server
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let raw_items = crate::commands::attention::waiting_items(
            &state,
            account.id,
            &pending_approvals,
            &pending_requests,
        );
        // Match the browser client's waiting-bot deduplication
        // (`ui/src/pages/chat/model/selectors.ts`): one Bot with several
        // pending waits counts once.
        let mut distinct_bots: HashSet<Id> = HashSet::with_capacity(raw_items.len());
        let mut items = Vec::with_capacity(raw_items.len());
        for item in raw_items {
            distinct_bots.insert(item.bot);
            let kind = match item.kind {
                AttentionKind::Approval => "approval",
                AttentionKind::Question => "question",
                AttentionKind::Credential => "vault",
                AttentionKind::ControlRequest => "control_request",
            };
            let bot_name = state
                .bots
                .get(&item.bot)
                .map(|bot| bot.name.clone())
                .unwrap_or_default();
            let scope = match item.conversation_kind {
                AttentionConversationKind::Chat => NotificationScope::Bot { bot: item.bot },
                AttentionConversationKind::Group => NotificationScope::Group {
                    group: item.conversation,
                },
                AttentionConversationKind::Board => NotificationScope::Board {
                    board: item.conversation,
                },
            };
            let muted = state.notification_muted(account.id, scope, Some(item.bot));
            items.push(SpaceAttentionItem {
                id: item.id,
                kind,
                bot_name,
                conversation: item.conversation,
                muted,
            });
        }
        (distinct_bots.len(), items)
    };

    Ok(Json(SpaceAttentionBody {
        waiting_bots,
        items,
    }))
}
