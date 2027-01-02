//! Shared transaction and helper layer for the SQLite and PostgreSQL Record stores.
//!
//! Both backends implement the same [`RecordBackend`](super::RecordBackend)
//! operations over [`DbExec`]. [`StoreTx`] names the few transaction
//! boundaries that genuinely differ between SQLite and PostgreSQL: read
//! snapshots, repeatable-read snapshots, plain writer reads, lease-fenced
//! auxiliary writes (Tier A: `begin_fenced` only on PostgreSQL), and
//! writer-serialized lease-fenced writes (Tier B: `write_lock` + `begin_fenced`
//! on PostgreSQL without `space_cursors FOR UPDATE`).
//! Every operation whose query logic and transaction semantics are identical
//! is generated once by [`common_record_backend_methods!`]; backend-specific
//! gates, wakeup refreshes, lease handling, and connection ownership stay in
//! `sqlite.rs` and `postgres.rs`.

use futures_util::future::BoxFuture;
use neha::seq::Seq;

use crate::db::DbExec;

use super::sql_error::SqlError;

/// One record page.
pub(crate) const PAGE_SIZE: usize = 256;

/// Builds a corrupt-record error.
pub(crate) fn corrupt(reason: impl Into<String>) -> SqlError {
    SqlError::Corrupt(reason.into())
}

/// Replays committed events through `projection` inside the caller's read
/// snapshot, returning the final cursor.
pub(crate) async fn replay_events(
    exec: &mut DbExec<'_>,
    projection: &mut dyn super::Projection,
) -> Result<Seq, SqlError> {
    let floor_seq = super::auxiliary::read_floor_seq(exec).await?;
    if floor_seq > Seq::ZERO {
        return Err(corrupt(format!(
            "cannot replay Space from seq0 after event pruning (floor_seq={})",
            floor_seq.as_i64()
        )));
    }
    let mut cursor = Seq::ZERO;
    loop {
        let page = super::reads::read_events_from(exec, cursor, PAGE_SIZE).await?;
        projection
            .apply_batch(&page.events)
            .map_err(SqlError::Corrupt)?;
        if page.next <= cursor {
            break;
        }
        cursor = page.next;
    }
    Ok(cursor)
}

/// The transaction boundaries a Record SQL backend exposes to shared
/// backend-neutral operations.
pub(crate) trait StoreTx: Send + Sync {
    /// Runs `op` in a read snapshot.
    fn read_op<'a, T, F>(&'a self, op: F) -> BoxFuture<'a, Result<T, SqlError>>
    where
        T: Send + 'static,
        F: for<'c> FnOnce(DbExec<'c>) -> BoxFuture<'c, Result<T, SqlError>> + Send + 'static;

    /// Runs `op` in a repeatable-read snapshot.
    fn repeatable_read_op<'a, T, F>(&'a self, op: F) -> BoxFuture<'a, Result<T, SqlError>>
    where
        T: Send + 'static,
        F: for<'c> FnOnce(DbExec<'c>) -> BoxFuture<'c, Result<T, SqlError>> + Send + 'static,
    {
        self.read_op(op)
    }

    /// Runs `op` on the writer connection without an explicit transaction
    /// (SQLite), which PostgreSQL serves from a read snapshot.
    fn writer_read_op<'a, T, F>(&'a self, op: F) -> BoxFuture<'a, Result<T, SqlError>>
    where
        T: Send + 'static,
        F: for<'c> FnOnce(DbExec<'c>) -> BoxFuture<'c, Result<T, SqlError>> + Send + 'static,
    {
        self.read_op(op)
    }

    /// Tier A: runs `op` in a lease-fenced auxiliary write transaction.
    ///
    /// On PostgreSQL this runs `begin_fenced` (`space_leases FOR SHARE`) with
    /// no `write_lock` and no `space_cursors FOR UPDATE`, so disjoint auxiliary
    /// writes proceed concurrently with Record appends while staying fenced by
    /// the Space lease. On SQLite this delegates to the single-writer
    /// transaction.
    fn fenced_aux_write_op<'a, T, F>(&'a self, op: F) -> BoxFuture<'a, Result<T, SqlError>>
    where
        T: Send + 'static,
        F: for<'c> FnOnce(DbExec<'c>) -> BoxFuture<'c, Result<T, SqlError>> + Send + 'static;

    /// Tier B: runs `op` in a writer-serialized, lease-fenced write transaction.
    ///
    /// On PostgreSQL this acquires `write_lock` and runs `begin_fenced`
    /// (`space_leases FOR SHARE`) without locking `space_cursors FOR UPDATE`,
    /// preserving serialization for check-then-insert writes and multi-table
    /// lifecycle mutators while decoupling them from the cursor row lock. On
    /// SQLite this delegates to the single-writer transaction.
    fn serialized_fenced_write_op<'a, T, F>(&'a self, op: F) -> BoxFuture<'a, Result<T, SqlError>>
    where
        T: Send + 'static,
        F: for<'c> FnOnce(DbExec<'c>) -> BoxFuture<'c, Result<T, SqlError>> + Send + 'static;
}

/// Common [`ProcessStore`](super::ProcessStore) methods whose SQL operation and
/// transaction semantics are identical on both SQL backends.
#[rustfmt::skip]
macro_rules! common_process_methods {
    () => {

    fn background_process( &self, computer: Id, session: String, ) -> BoxFuture<'_, Result<Option<background::BackgroundProcessRow>, StoreError>> {
        Box::pin(async move {
            self.read_op(move |mut exec| Box::pin(async move { background::background_process(&mut exec, computer, &session).await }))
                .await
                .map_err(StoreError::from)
        })
    }


    fn background_processes_all( &self, ) -> BoxFuture<'_, Result<Vec<background::BackgroundProcessRow>, StoreError>> {
        Box::pin(async move {
            self.read_op(move |mut exec| Box::pin(async move { background::background_processes_all(&mut exec).await }))
                .await
                .map_err(StoreError::from)
        })
    }


    fn background_processes_all_summaries( &self, ) -> BoxFuture<'_, Result<Vec<background::BackgroundProcessSummary>, StoreError>> {
        Box::pin(async move {
            self.read_op(move |mut exec| Box::pin(async move { background::background_processes_all_summaries(&mut exec).await }))
                .await
                .map_err(StoreError::from)
        })
    }

    fn background_processes_list_window( &self, query: background::BackgroundProcessListQuery, ) -> BoxFuture<'_, Result<background::BackgroundProcessListWindow, StoreError>> {
        Box::pin(async move {
            self.read_op(move |mut exec| Box::pin(async move { background::background_processes_list_window(&mut exec, &query).await }))
                .await
                .map_err(StoreError::from)
        })
    }

    fn background_processes_for_bot( &self, bot: Id, ) -> BoxFuture<'_, Result<Vec<background::BackgroundProcessRow>, StoreError>> {
        Box::pin(async move {
            self.read_op(move |mut exec| Box::pin(async move { background::background_processes_for_bot(&mut exec, bot).await }))
                .await
                .map_err(StoreError::from)
        })
    }


    fn background_processes_for_computer( &self, computer: Id, ) -> BoxFuture<'_, Result<Vec<background::BackgroundProcessRow>, StoreError>> {
        Box::pin(async move {
            self.read_op(move |mut exec| Box::pin(async move { background::background_processes_for_computer(&mut exec, computer).await }))
                .await
                .map_err(StoreError::from)
        })
    }


    fn background_processes_for_chat( &self, chat: Id, ) -> BoxFuture<'_, Result<Vec<background::BackgroundProcessRow>, StoreError>> {
        Box::pin(async move {
            self.read_op(move |mut exec| Box::pin(async move { background::background_processes_for_chat(&mut exec, chat).await }))
                .await
                .map_err(StoreError::from)
        })
    }

    fn background_processes_for_chats( &self, chats: &[Id], ) -> BoxFuture<'_, Result<Vec<background::BackgroundProcessRow>, StoreError>> {
        let chats = chats.to_vec();
        Box::pin(async move {
            self.read_op(move |mut exec| Box::pin(async move { background::background_processes_for_chats(&mut exec, &chats).await }))
                .await
                .map_err(StoreError::from)
        })
    }


    fn background_processes_for_acting_user( &self, acting_user: Id, ) -> BoxFuture<'_, Result<Vec<background::BackgroundProcessRow>, StoreError>> {
        Box::pin(async move {
            self.read_op(move |mut exec| Box::pin(async move { background::background_processes_for_acting_user(&mut exec, acting_user).await }))
                .await
                .map_err(StoreError::from)
        })
    }


    #[allow(clippy::too_many_arguments)]
    fn background_processes_for_conversation( &self, computer: Id, acting_user_id: Id, chat_id: Id, bot_id: Id,
        thread_id: Option<Id>, agent_tool: String, agent_session_id: String, limit: usize, ) -> BoxFuture<'_, Result<Vec<background::BackgroundProcessRow>, StoreError>> {
        Box::pin(async move {
            self.read_op(move |mut exec| Box::pin(async move { background::background_processes_for_conversation(&mut exec, computer, acting_user_id, chat_id, bot_id, thread_id, &agent_tool, &agent_session_id, limit).await }))
                .await
                .map_err(StoreError::from)
        })
    }


    fn background_processes_for_owner( &self, bot: Id, owner_key: String, ) -> BoxFuture<'_, Result<Vec<background::BackgroundProcessRow>, StoreError>> {
        Box::pin(async move {
            self.read_op(move |mut exec| Box::pin(async move { background::background_processes_for_owner(&mut exec, bot, &owner_key).await }))
                .await
                .map_err(StoreError::from)
        })
    }


    fn bump_background_process_auto_wakes( &self, computer: Id, session: String, ) -> BoxFuture<'_, Result<u32, StoreError>> {
        Box::pin(async move {
            self.fenced_aux_write_op(move |mut exec| Box::pin(async move { background::bump_background_process_auto_wakes(
                                &mut exec, computer, &session,
                            )
                            .await }))
                .await
                .map_err(StoreError::from)
        })
    }


    fn clear_background_process_watch( &self, computer: Id, session: String, watch_id: u64, ) -> BoxFuture<'_, Result<u64, StoreError>> {
        Box::pin(async move {
            self.fenced_aux_write_op(move |mut exec| Box::pin(async move { background::clear_background_process_watch(
                                &mut exec, computer, &session, watch_id,
                            )
                            .await }))
                .await
                .map_err(StoreError::from)
        })
    }


    fn delete_background_process( &self, computer: Id, session: String, ) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(async move {
            self.fenced_aux_write_op(move |mut exec| Box::pin(async move { background::delete_background_process(&mut exec, computer, &session)
                                .await }))
                .await
                .map_err(StoreError::from)
        })
    }


    fn insert_background_process( &self, row: background::BackgroundProcessRow, ) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(async move {
            self.fenced_aux_write_op(move |mut exec| Box::pin(async move { background::insert_background_process(&mut exec, &row).await }))
                .await
                .map_err(StoreError::from)
        })
    }


    fn set_background_conversation( &self, computer: Id, session: String, agent_session_id: Option<String>, snapshot: Option<String>, ) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(async move {
            self.fenced_aux_write_op(move |mut exec| Box::pin(async move { background::set_background_conversation(
                                &mut exec,
                                computer,
                                &session,
                                agent_session_id.as_deref(),
                                snapshot.as_deref(),
                            )
                            .await }))
                .await
                .map_err(StoreError::from)
        })
    }


    fn mark_background_process_exited( &self, computer: Id, session: String, exit_code: Option<i32>, exited_at: i64, ) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(async move {
            self.fenced_aux_write_op(move |mut exec| Box::pin(async move { background::mark_background_process_exited(
                                &mut exec, computer, &session, exit_code, exited_at,
                            )
                            .await }))
                .await
                .map_err(StoreError::from)
        })
    }


    fn mark_background_process_externally_tainted(
        &self,
        computer: Id,
        session: String,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(async move {
            self.fenced_aux_write_op(move |mut exec| {
                Box::pin(async move {
                    background::mark_background_process_externally_tainted(
                        &mut exec, computer, &session,
                    )
                    .await
                })
            })
            .await
            .map_err(StoreError::from)
        })
    }


    fn reset_background_process_auto_wakes( &self, owner_key: String, ) -> BoxFuture<'_, Result<u64, StoreError>> {
        Box::pin(async move {
            self.fenced_aux_write_op(move |mut exec| Box::pin(async move { background::reset_background_process_auto_wakes(&mut exec, &owner_key)
                                .await }))
                .await
                .map_err(StoreError::from)
        })
    }


    fn update_background_process_watch( &self, computer: Id, session: String, watch_id: Option<u64>, watch_idle_secs: Option<u32>, watch_max_secs: Option<u32>, ) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(async move {
            self.fenced_aux_write_op(move |mut exec| Box::pin(async move { background::update_background_process_watch(
                                &mut exec,
                                computer,
                                &session,
                                watch_id,
                                watch_idle_secs,
                                watch_max_secs,
                            )
                            .await }))
                .await
                .map_err(StoreError::from)
        })
    }

    };
}
/// Common [`ChannelStore`](super::ChannelStore) methods whose SQL operation and
/// transaction semantics are identical on both SQL backends.
#[rustfmt::skip]
macro_rules! common_channel_methods {
    () => {

    fn begin_channel_inbound( &self, connection: Id, message_id: String, created_at: i64, ) -> BoxFuture<'_, Result<neha_record::store::InboundClaim, StoreError>> {
        Box::pin(async move {
            self.fenced_aux_write_op(move |mut exec| Box::pin(async move { channel::begin_channel_inbound(
                                &mut exec,
                                connection,
                                &message_id,
                                created_at,
                            )
                            .await }))
                .await
                .map_err(StoreError::from)
        })
    }


    fn channel_approval_for_tag( &self, connection: Id, tag: String, ) -> BoxFuture<'_, Result<Option<Id>, StoreError>> {
        Box::pin(async move {
            self.writer_read_op(move |mut exec| Box::pin(async move { channel::channel_approval_for_tag(&mut exec, connection, &tag).await }))
                .await
                .map_err(StoreError::from)
        })
    }


    fn channel_approval_tag( &self, connection: Id, approval: Id, ) -> BoxFuture<'_, Result<Option<String>, StoreError>> {
        Box::pin(async move {
            self.writer_read_op(move |mut exec| Box::pin(async move { channel::channel_approval_tag(&mut exec, connection, approval).await }))
                .await
                .map_err(StoreError::from)
        })
    }


    fn channel_connection( &self, id: Id, ) -> BoxFuture<'_, Result<Option<StoredChannelConnection>, StoreError>> {
        Box::pin(async move {
            self.read_op(move |mut exec| Box::pin(async move { channel::channel_connection(&mut exec, id).await }))
                .await
                .map_err(StoreError::from)
        })
    }


    fn channel_connections( &self, ) -> BoxFuture<'_, Result<Vec<StoredChannelConnection>, StoreError>> {
        Box::pin(async move {
            self.read_op(move |mut exec| Box::pin(async move { channel::channel_connections(&mut exec).await }))
                .await
                .map_err(StoreError::from)
        })
    }


    fn channel_inbound_seen( &self, connection: Id, message_id: String, ) -> BoxFuture<'_, Result<bool, StoreError>> {
        Box::pin(async move {
            self.writer_read_op(move |mut exec| Box::pin(async move { channel::channel_inbound_seen(&mut exec, connection, &message_id).await }))
                .await
                .map_err(StoreError::from)
        })
    }


    fn channel_run_origin(&self, run: Id) -> BoxFuture<'_, Result<Option<Id>, StoreError>> {
        Box::pin(async move {
            self.read_op(move |mut exec| Box::pin(async move { channel::channel_run_origin(&mut exec, run).await }))
                .await
                .map_err(StoreError::from)
        })
    }


    fn delete_channel_connection(&self, id: Id) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(async move {
            self.serialized_fenced_write_op(move |mut exec| Box::pin(async move { channel::delete_channel_connection(&mut exec, id).await }))
                .await
                .map_err(StoreError::from)
        })
    }


    fn delete_channel_connection_with_secret( &self, id: Id, secret_name: String, ) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(async move {
            self.serialized_fenced_write_op(move |mut exec| Box::pin(async move { channel::delete_channel_connection_with_secret(
                                &mut exec,
                                id,
                                &secret_name,
                            )
                            .await }))
                .await
                .map_err(StoreError::from)
        })
    }


    fn delete_channel_connections_for_user( &self, user: Id, ) -> BoxFuture<'_, Result<Vec<Id>, StoreError>> {
        Box::pin(async move {
            self.serialized_fenced_write_op(move |mut exec| Box::pin(async move { channel::delete_channel_connections_for_user(&mut exec, user).await }))
                .await
                .map_err(StoreError::from)
        })
    }


    fn save_channel_delivered_cards(
        &self,
        cards: Vec<super::StoredChannelDeliveredCard>,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(async move {
            self.serialized_fenced_write_op(move |mut exec| {
                Box::pin(async move {
                    channel::save_channel_delivered_cards(&mut exec, &cards).await
                })
            })
            .await
            .map_err(StoreError::from)
        })
    }


    fn channel_delivered_cards_for_connection(
        &self,
        connection: Id,
    ) -> BoxFuture<'_, Result<Vec<super::StoredChannelDeliveredCard>, StoreError>> {
        Box::pin(async move {
            self.read_op(move |mut exec| {
                Box::pin(async move {
                    channel::channel_delivered_cards_for_connection(&mut exec, connection).await
                })
            })
            .await
            .map_err(StoreError::from)
        })
    }


    fn channel_delivered_cards_for_card(
        &self,
        card_kind: String,
        card_id: Id,
    ) -> BoxFuture<'_, Result<Vec<super::StoredChannelDeliveredCard>, StoreError>> {
        Box::pin(async move {
            self.read_op(move |mut exec| {
                Box::pin(async move {
                    channel::channel_delivered_cards_for_card(&mut exec, &card_kind, card_id).await
                })
            })
            .await
            .map_err(StoreError::from)
        })
    }


    fn delete_channel_delivered_card(
        &self,
        card_kind: String,
        card_id: Id,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(async move {
            self.serialized_fenced_write_op(move |mut exec| {
                Box::pin(async move {
                    channel::delete_channel_delivered_card(&mut exec, &card_kind, card_id).await
                })
            })
            .await
            .map_err(StoreError::from)
        })
    }


    fn delete_channel_delivered_card_for_connection(
        &self,
        connection: Id,
        card_kind: String,
        card_id: Id,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(async move {
            self.serialized_fenced_write_op(move |mut exec| {
                Box::pin(async move {
                    channel::delete_channel_delivered_card_for_connection(
                        &mut exec,
                        connection,
                        &card_kind,
                        card_id,
                    )
                    .await
                })
            })
            .await
            .map_err(StoreError::from)
        })
    }


    fn append_channel_missed_notice(
        &self,
        notice: super::StoredChannelMissedNotice,
        max_per_connection: usize,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(async move {
            self.serialized_fenced_write_op(move |mut exec| {
                Box::pin(async move {
                    channel::append_channel_missed_notice(&mut exec, &notice, max_per_connection)
                        .await
                })
            })
            .await
            .map_err(StoreError::from)
        })
    }


    fn channel_missed_notices(
        &self,
        connection: Id,
    ) -> BoxFuture<'_, Result<Vec<super::StoredChannelMissedNotice>, StoreError>> {
        Box::pin(async move {
            self.read_op(move |mut exec| {
                Box::pin(async move { channel::channel_missed_notices(&mut exec, connection).await })
            })
            .await
            .map_err(StoreError::from)
        })
    }

    fn delete_channel_missed_notices(
        &self,
        connection: Id,
        ids: Vec<Id>,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(async move {
            self.fenced_aux_write_op(move |mut exec| {
                Box::pin(async move {
                    channel::delete_channel_missed_notices(&mut exec, connection, &ids).await
                })
            })
            .await
            .map_err(StoreError::from)
        })
    }

    fn prune_expired_channel_inbound(
        &self,
        ttl_days: u32,
        now: neha::time::Timestamp,
    ) -> BoxFuture<'_, Result<u64, StoreError>> {
        Box::pin(async move {
            if ttl_days == 0 {
                return Ok(0);
            }
            let ttl_us = i64::from(ttl_days).saturating_mul(86_400_000_000);
            let cutoff_us = now.as_microseconds().saturating_sub(ttl_us);
            self.fenced_aux_write_op(move |mut exec| {
                Box::pin(async move {
                    channel::prune_expired_channel_inbound(&mut exec, cutoff_us).await
                })
            })
            .await
            .map_err(StoreError::from)
        })
    }


    fn user_locale(&self, user: Id) -> BoxFuture<'_, Result<Option<String>, StoreError>> {
        Box::pin(async move {
            self.read_op(move |mut exec| {
                Box::pin(async move { channel::user_locale(&mut exec, user).await })
            })
            .await
            .map_err(StoreError::from)
        })
    }


    fn set_user_locale(
        &self,
        user: Id,
        locale: String,
        updated_at: i64,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(async move {
            self.fenced_aux_write_op(move |mut exec| {
                Box::pin(async move {
                    channel::set_user_locale(&mut exec, user, &locale, updated_at).await
                })
            })
            .await
            .map_err(StoreError::from)
        })
    }


    fn delete_user_locale(&self, user: Id) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(async move {
            self.fenced_aux_write_op(move |mut exec| {
                Box::pin(async move { channel::delete_user_locale(&mut exec, user).await })
            })
            .await
            .map_err(StoreError::from)
        })
    }


    fn delete_channel_inbound(&self, connection: Id) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(async move {
            self.fenced_aux_write_op(move |mut exec| Box::pin(async move { channel::delete_channel_inbound(&mut exec, connection).await }))
                .await
                .map_err(StoreError::from)
        })
    }


    fn delete_channel_run_origin(&self, run: Id) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(async move {
            self.fenced_aux_write_op(move |mut exec| Box::pin(async move { channel::delete_channel_run_origin(&mut exec, run).await }))
                .await
                .map_err(StoreError::from)
        })
    }


    fn delete_channel_run_origins(&self, connection: Id) -> BoxFuture<'_, Result<u64, StoreError>> {
        Box::pin(async move {
            self.fenced_aux_write_op(move |mut exec| Box::pin(async move { channel::delete_channel_run_origins(&mut exec, connection).await }))
                .await
                .map_err(StoreError::from)
        })
    }


    fn mark_channel_inbound( &self, connection: Id, message_id: String, action: String, created_at: i64, ) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(async move {
            self.fenced_aux_write_op(move |mut exec| Box::pin(async move { channel::mark_channel_inbound(
                                &mut exec,
                                connection,
                                &message_id,
                                &action,
                                created_at,
                            )
                            .await }))
                .await
                .map_err(StoreError::from)
        })
    }


    fn record_channel_approval_tag( &self, connection: Id, approval: Id, tag: String, created_at: i64, ) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(async move {
            self.fenced_aux_write_op(move |mut exec| Box::pin(async move { channel::record_channel_approval_tag(
                                &mut exec, connection, approval, &tag, created_at,
                            )
                            .await }))
                .await
                .map_err(StoreError::from)
        })
    }


    fn record_channel_inbound( &self, id: Id, context_token: String, last_inbound_at: i64, updated_at: i64, ) -> BoxFuture<'_, Result<bool, StoreError>> {
        Box::pin(async move {
            self.fenced_aux_write_op(move |mut exec| Box::pin(async move { channel::record_channel_inbound(
                                &mut exec,
                                id,
                                &context_token,
                                last_inbound_at,
                                updated_at,
                            )
                            .await }))
                .await
                .map_err(StoreError::from)
        })
    }


    fn record_channel_run_origin( &self, run: Id, connection: Id, ) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(async move {
            self.fenced_aux_write_op(move |mut exec| Box::pin(async move { channel::record_channel_run_origin(&mut exec, run, connection).await }))
                .await
                .map_err(StoreError::from)
        })
    }


    fn resume_channel_inbound( &self, id: Id, generation: i64, now: i64, ) -> BoxFuture<'_, Result<bool, StoreError>> {
        Box::pin(async move {
            self.fenced_aux_write_op(move |mut exec| Box::pin(async move { channel::resume_channel_inbound(&mut exec, id, generation, now).await }))
                .await
                .map_err(StoreError::from)
        })
    }


    fn save_channel_connection( &self, connection: StoredChannelConnection, ) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(async move {
            self.serialized_fenced_write_op(move |mut exec| Box::pin(async move { channel::save_channel_connection(&mut exec, &connection).await }))
                .await
                .map_err(StoreError::from)
        })
    }


    fn save_channel_connection_with_secret(
        &self,
        row: StoredChannelConnection,
        secret_name: String,
        sealed: Vec<u8>,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(async move {
            self.serialized_fenced_write_op(move |mut exec| {
                Box::pin(async move {
                    channel::save_channel_connection_with_secret(
                        &mut exec,
                        &row,
                        &secret_name,
                        &sealed,
                    )
                    .await
                })
            })
            .await
            .map_err(StoreError::from)
        })
    }


    fn unmark_channel_inbound( &self, connection: Id, message_id: String, ) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(async move {
            self.fenced_aux_write_op(move |mut exec| Box::pin(async move { channel::unmark_channel_inbound(&mut exec, connection, &message_id)
                                .await }))
                .await
                .map_err(StoreError::from)
        })
    }


    fn update_channel_cursor( &self, id: Id, generation: i64, pod_id: String, cursor: String, ) -> BoxFuture<'_, Result<bool, StoreError>> {
        Box::pin(async move {
            self.fenced_aux_write_op(move |mut exec| Box::pin(async move { channel::update_channel_cursor(
                                &mut exec, id, generation, &pod_id, &cursor,
                            )
                            .await }))
                .await
                .map_err(StoreError::from)
        })
    }


    fn update_channel_settings( &self, id: Id, target: Option<Option<Id>>, sync_mode: Option<String>, ) -> BoxFuture<'_, Result<bool, StoreError>> {
        Box::pin(async move {
            self.fenced_aux_write_op(move |mut exec| Box::pin(async move { channel::update_channel_settings(
                                &mut exec,
                                id,
                                target,
                                sync_mode.as_deref(),
                            )
                            .await }))
                .await
                .map_err(StoreError::from)
        })
    }


    fn update_channel_status( &self, id: Id, generation: i64, status: String, last_error: Option<String>, paused_until: Option<i64>, ) -> BoxFuture<'_, Result<bool, StoreError>> {
        Box::pin(async move {
            self.fenced_aux_write_op(move |mut exec| Box::pin(async move { channel::update_channel_status(
                                &mut exec,
                                id,
                                generation,
                                &status,
                                last_error.as_deref(),
                                paused_until,
                            )
                            .await }))
                .await
                .map_err(StoreError::from)
        })
    }

    fn update_channel_last_error(
        &self,
        id: Id,
        generation: i64,
        pod_id: String,
        last_error: Option<String>,
    ) -> BoxFuture<'_, Result<bool, StoreError>> {
        Box::pin(async move {
            self.fenced_aux_write_op(move |mut exec| {
                Box::pin(async move {
                    channel::update_channel_last_error(
                        &mut exec,
                        id,
                        generation,
                        &pod_id,
                        last_error.as_deref(),
                    )
                    .await
                })
            })
            .await
            .map_err(StoreError::from)
        })
    }


    fn claim_channel_connection<'a>(
        &'a self,
        id: Id,
        generation: i64,
        pod_id: &'a str,
        lease_us: i64,
    ) -> BoxFuture<'a, Result<bool, StoreError>> {
        let pod_id = pod_id.to_owned();
        Box::pin(async move {
            self.fenced_aux_write_op(move |mut exec| {
                Box::pin(async move {
                    channel::claim_channel_connection(&mut exec, id, generation, &pod_id, lease_us)
                        .await
                })
            })
            .await
            .map_err(StoreError::from)
        })
    }


    fn release_channel_poll<'a>(
        &'a self,
        id: Id,
        pod_id: &'a str,
        generation: i64,
    ) -> BoxFuture<'a, Result<bool, StoreError>> {
        let pod_id = pod_id.to_owned();
        Box::pin(async move {
            self.fenced_aux_write_op(move |mut exec| {
                Box::pin(async move {
                    channel::release_channel_poll(&mut exec, id, &pod_id, generation).await
                })
            })
            .await
            .map_err(StoreError::from)
        })
    }

    };
}
/// Common [`UsageLedger`](super::UsageLedger) methods whose SQL operation and
/// transaction semantics are identical on both SQL backends.
#[rustfmt::skip]
macro_rules! common_usage_methods {
    () => {

    fn all_members_month_space_spend( &self, month_key: String, include_compute: bool, ) -> BoxFuture<'_, Result<HashMap<Id, u64>, StoreError>> {
        Box::pin(async move {
            self.read_op(move |mut exec| Box::pin(async move { billing::all_members_month_space_spend(&mut exec, &month_key, include_compute).await }))
                .await
                .map_err(StoreError::from)
        })
    }


    fn bot_usage_costs( &self, acting_user: Id, bot: Option<Id>, now_micros: i64, ) -> BoxFuture<'_, Result<HashMap<Id, BotCostTotals>, StoreError>> {
        Box::pin(async move {
            self.repeatable_read_op(move |mut exec| Box::pin(async move { billing::bot_usage_costs(&mut exec, acting_user, bot, now_micros).await }))
                .await
                .map_err(StoreError::from)
        })
    }


    fn compute_totals_by_member( &self, since: Option<i64>, ) -> BoxFuture<'_, Result<HashMap<Id, neha_record::billing::MemberComputeTotals>, StoreError>> {
        Box::pin(async move {
            self.read_op(move |mut exec| Box::pin(async move { billing::compute_totals_by_member(&mut exec, since).await }))
                .await
                .map_err(StoreError::from)
        })
    }


    fn compute_usage_records( &self, since: Option<i64>, owner: Option<Id>, ) -> BoxFuture<'_, Result<Vec<ComputeUsageRecordRow>, StoreError>> {
        Box::pin(async move {
            self.read_op(move |mut exec| Box::pin(async move { billing::compute_usage_records(&mut exec, since, owner).await }))
                .await
                .map_err(StoreError::from)
        })
    }


    #[cfg(any(test, feature = "test-support"))]
    fn delete_member_quota(&self, user: Id) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(async move {
            self.fenced_aux_write_op(move |mut exec| Box::pin(async move { billing::delete_member_quota(&mut exec, user).await }))
                .await
                .map_err(StoreError::from)
        })
    }


    fn mark_compute_usage_synced(&self, id: Id) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(async move {
            self.fenced_aux_write_op(move |mut exec| Box::pin(async move { billing::mark_compute_usage_synced(&mut exec, id).await }))
                .await
                .map_err(StoreError::from)
        })
    }


    fn mark_deployment_usage_synced(&self, id: Id) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(async move {
            self.fenced_aux_write_op(move |mut exec| Box::pin(async move { billing::mark_deployment_usage_synced(&mut exec, id).await }))
                .await
                .map_err(StoreError::from)
        })
    }


    fn member_month_space_spend( &self, user: Id, month_key: String, include_compute: bool, ) -> BoxFuture<'_, Result<u64, StoreError>> {
        Box::pin(async move {
            self.read_op(move |mut exec| Box::pin(async move { billing::member_month_space_spend(&mut exec, user, &month_key, include_compute).await }))
                .await
                .map_err(StoreError::from)
        })
    }


    fn member_quotas(&self) -> BoxFuture<'_, Result<Vec<StoredMemberQuota>, StoreError>> {
        Box::pin(async move {
            self.read_op(move |mut exec| Box::pin(async move { billing::member_quotas(&mut exec).await }))
                .await
                .map_err(StoreError::from)
        })
    }


    fn quota_policy(&self) -> BoxFuture<'_, Result<StoredQuotaPolicy, StoreError>> {
        Box::pin(async move {
            self.read_op(move |mut exec| Box::pin(async move { billing::quota_policy(&mut exec).await }))
                .await
                .map_err(StoreError::from)
        })
    }


    fn record_compute_usage( &self, row: ComputeUsageRecordRow, ) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(async move {
            self.fenced_aux_write_op(move |mut exec| Box::pin(async move { billing::record_compute_usage(&mut exec, &row).await }))
                .await
                .map_err(StoreError::from)
        })
    }


    fn record_usage(&self, row: UsageRecordRow) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(async move {
            self.fenced_aux_write_op(move |mut exec| Box::pin(async move { billing::record_usage(&mut exec, &row).await }))
                .await
                .map_err(StoreError::from)
        })
    }


    fn run_costs( &self, runs: Vec<Id>, ) -> BoxFuture<'_, Result<HashMap<Id, RunCostTotals>, StoreError>> {
        Box::pin(async move {
            self.read_op(move |mut exec| Box::pin(async move { billing::run_costs(&mut exec, &runs).await }))
                .await
                .map_err(StoreError::from)
        })
    }


    #[cfg(any(test, feature = "test-support"))]
    fn set_member_quota(&self, quota: StoredMemberQuota) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(async move {
            self.fenced_aux_write_op(move |mut exec| Box::pin(async move { billing::set_member_quota(&mut exec, &quota).await }))
                .await
                .map_err(StoreError::from)
        })
    }


    #[cfg(any(test, feature = "test-support"))]
    fn set_quota_policy(&self, policy: StoredQuotaPolicy) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(async move {
            self.fenced_aux_write_op(move |mut exec| Box::pin(async move { billing::set_quota_policy(&mut exec, &policy).await }))
                .await
                .map_err(StoreError::from)
        })
    }


    fn unsynced_compute_usage( &self, ) -> BoxFuture<'_, Result<Vec<ComputeUsageRecordRow>, StoreError>> {
        Box::pin(async move {
            self.read_op(move |mut exec| Box::pin(async move { billing::unsynced_compute_usage(&mut exec).await }))
                .await
                .map_err(StoreError::from)
        })
    }


    fn unsynced_deployment_pending(&self) -> BoxFuture<'_, Result<bool, StoreError>> {
        Box::pin(async move {
            self.read_op(move |mut exec| Box::pin(async move { billing::unsynced_deployment_pending(&mut exec).await }))
                .await
                .map_err(StoreError::from)
        })
    }


    fn unsynced_deployment_spend_micro_usd(&self, user: Option<Id>) -> BoxFuture<'_, Result<u64, StoreError>> {
        Box::pin(async move {
            self.read_op(move |mut exec| Box::pin(async move { billing::unsynced_deployment_spend_micro_usd(&mut exec, user).await }))
                .await
                .map_err(StoreError::from)
        })
    }


    fn unsynced_deployment_usage(&self) -> BoxFuture<'_, Result<Vec<UsageRecordRow>, StoreError>> {
        Box::pin(async move {
            self.read_op(move |mut exec| Box::pin(async move { billing::unsynced_deployment_usage(&mut exec).await }))
                .await
                .map_err(StoreError::from)
        })
    }


    fn usage_records( &self, acting_user: Option<Id>, since_micros: Option<i64>, exclude_personal: bool, ) -> BoxFuture<'_, Result<Vec<UsageRecordRow>, StoreError>> {
        Box::pin(async move {
            self.read_op(move |mut exec| Box::pin(async move { billing::usage_records(
                    &mut exec,
                    acting_user,
                    since_micros,
                    exclude_personal,
                )
                .await }))
                .await
                .map_err(StoreError::from)
        })
    }


    fn usage_summary_aggregates( &self, query: neha_record::billing::UsageSummaryQuery, ) -> BoxFuture<'_, Result<neha_record::billing::UsageSummaryAggregates, StoreError>> {
        Box::pin(async move {
            self.repeatable_read_op(move |mut exec| Box::pin(async move { billing::usage_summary_aggregates(&mut exec, &query).await }))
                .await
                .map_err(StoreError::from)
        })
    }


    fn set_quota_policy_with_command(
        &self,
        write: QuotaPolicyWrite,
        command: Id,
        fingerprint: String,
        actor: Id,
        result: serde_json::Value,
    ) -> BoxFuture<'_, Result<Option<CommandRecord>, StoreError>> {
        Box::pin(async move {
            let refuse_before_commit = self.take_refuse_before_commit(&fingerprint);
            self.serialized_fenced_write_op(move |mut exec| {
                Box::pin(async move {
                    if let Some(record) = billing::set_quota_policy_with_command(
                        &mut exec,
                        &write,
                        command,
                        &fingerprint,
                        actor,
                        &result,
                    )
                    .await?
                    {
                        return Ok(Some(record));
                    }
                    if refuse_before_commit {
                        return Err(SqlError::Corrupt(
                            "a test refused this append before commit".to_owned(),
                        ));
                    }
                    Ok(None)
                })
            })
            .await
            .map_err(StoreError::from)
        })
    }


    fn set_member_quota_with_command(
        &self,
        write: MemberQuotaWrite,
        command: Id,
        fingerprint: String,
        actor: Id,
        result: serde_json::Value,
    ) -> BoxFuture<'_, Result<Option<CommandRecord>, StoreError>> {
        Box::pin(async move {
            let refuse_before_commit = self.take_refuse_before_commit(&fingerprint);
            self.serialized_fenced_write_op(move |mut exec| {
                Box::pin(async move {
                    if let Some(record) = billing::set_member_quota_with_command(
                        &mut exec,
                        &write,
                        command,
                        &fingerprint,
                        actor,
                        &result,
                    )
                    .await?
                    {
                        return Ok(Some(record));
                    }
                    if refuse_before_commit {
                        return Err(SqlError::Corrupt(
                            "a test refused this append before commit".to_owned(),
                        ));
                    }
                    Ok(None)
                })
            })
            .await
            .map_err(StoreError::from)
        })
    }

    };
}
/// Common [`ArchiveStore`](super::ArchiveStore) methods whose SQL operation and
/// transaction semantics are identical on both SQL backends.
#[rustfmt::skip]
macro_rules! common_archive_methods {
    () => {

    fn set_workspace_archive_policy(&self, policy: WorkspaceArchivePolicy) {
        self.workspace_archive_idle_days
            .store(u64::from(policy.idle_days), Ordering::Release);
        self.workspace_archive_enabled
            .store(policy.enabled, Ordering::Release);
    }


    fn workspace_archive_policy(&self) -> WorkspaceArchivePolicy {
        WorkspaceArchivePolicy {
            idle_days: u32::try_from(self.workspace_archive_idle_days.load(Ordering::Acquire))
                .unwrap_or(u32::MAX),
            enabled: self.workspace_archive_enabled.load(Ordering::Acquire),
        }
    }

    };
}
/// Common [`RecordBackend`](super::RecordBackend) methods whose SQL operation
/// and transaction semantics are identical on both SQL backends.
#[rustfmt::skip]
macro_rules! common_record_backend_methods {
    () => {

    fn claim_command( &self, command: Id, fingerprint: String, actor: Id, ) -> BoxFuture<'_, Result<Option<CommandRecord>, StoreError>> {
        Box::pin(async move {
            self.serialized_fenced_write_op(move |mut exec| Box::pin(async move { auxiliary::claim_command(&mut exec, command, &fingerprint, actor).await }))
                .await
                .map_err(StoreError::from)
        })
    }


    fn command(&self, command: Id) -> BoxFuture<'_, Result<Option<CommandRecord>, StoreError>> {
        Box::pin(async move {
            self.read_op(move |mut exec| Box::pin(async move { auxiliary::command(&mut exec, command).await }))
                .await
                .map_err(StoreError::from)
        })
    }


    fn continuation( &self, run: Id, step: u32, ) -> BoxFuture<'_, Result<Option<neha::Continuation>, StoreError>> {
        Box::pin(async move {
            self.read_op(move |mut exec| Box::pin(async move { auxiliary::continuation(&mut exec, run, step).await }))
                .await
                .map_err(StoreError::from)
        })
    }


    fn delete_secret(&self, name: String) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(async move {
            self.fenced_aux_write_op(move |mut exec| Box::pin(async move { auxiliary::delete_secret(&mut exec, &name).await }))
                .await
                .map_err(StoreError::from)
        })
    }


    #[cfg(any(test, feature = "test-support"))]
    fn delete_secrets(&self, prefix: String) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(async move {
            self.fenced_aux_write_op(move |mut exec| Box::pin(async move { auxiliary::delete_secrets(&mut exec, &prefix).await }))
                .await
                .map_err(StoreError::from)
        })
    }


    fn get_or_create_secret( &self, name: String, ciphertext: Vec<u8>, ) -> BoxFuture<'_, Result<Vec<u8>, StoreError>> {
        Box::pin(async move {
            self.fenced_aux_write_op(move |mut exec| Box::pin(async move { auxiliary::get_or_create_secret(&mut exec, &name, &ciphertext).await }))
                .await
                .map_err(StoreError::from)
        })
    }


    fn has_encrypted_rows(&self) -> BoxFuture<'_, Result<bool, StoreError>> {
        Box::pin(async move {
            self.read_op(move |mut exec| Box::pin(async move { auxiliary::has_encrypted_rows(&mut exec).await }))
                .await
                .map_err(StoreError::from)
        })
    }


    fn workspace_archive_multipart_writable(&self) -> BoxFuture<'_, Result<bool, StoreError>> {
        Box::pin(async move {
            self.read_op(move |mut exec| Box::pin(async move { crate::store::workspace_archive_multipart_writable(&mut exec).await }))
                .await
                .map_err(StoreError::from)
        })
    }

    fn space_limits_writable(&self) -> BoxFuture<'_, Result<bool, StoreError>> {
        Box::pin(async move {
            self.read_op(move |mut exec| Box::pin(async move { crate::store::space_limits_writable(&mut exec).await }))
                .await
                .map_err(StoreError::from)
        })
    }

    fn computer_app_policy_writable(&self) -> BoxFuture<'_, Result<bool, StoreError>> {
        Box::pin(async move {
            self.read_op(move |mut exec| Box::pin(async move { crate::store::computer_app_policy_writable(&mut exec).await }))
                .await
                .map_err(StoreError::from)
        })
    }

    fn thread_archive_writable(&self) -> BoxFuture<'_, Result<bool, StoreError>> {
        Box::pin(async move {
            self.read_op(move |mut exec| Box::pin(async move { crate::store::thread_archive_writable(&mut exec).await }))
                .await
                .map_err(StoreError::from)
        })
    }


    fn task_status_honesty_writable(&self) -> BoxFuture<'_, Result<bool, StoreError>> {
        Box::pin(async move {
            self.read_op(move |mut exec| Box::pin(async move { crate::store::task_status_honesty_writable(&mut exec).await }))
                .await
                .map_err(StoreError::from)
        })
    }

    fn paused_task_writable(&self) -> BoxFuture<'_, Result<bool, StoreError>> {
        Box::pin(async move {
            self.read_op(move |mut exec| Box::pin(async move { crate::store::paused_task_writable(&mut exec).await }))
                .await
                .map_err(StoreError::from)
        })
    }

    fn mcp_user_oauth_clients_writable(&self) -> BoxFuture<'_, Result<bool, StoreError>> {
        Box::pin(async move {
            self.read_op(move |mut exec| Box::pin(async move { crate::store::mcp_user_oauth_clients_writable(&mut exec).await }))
                .await
                .map_err(StoreError::from)
        })
    }


    fn last_seq(&self) -> BoxFuture<'_, Result<Seq, StoreError>> {
        Box::pin(async move {
            self.read_op(move |mut exec| Box::pin(async move { auxiliary::read_last_seq(&mut exec).await }))
                .await
                .map_err(StoreError::from)
        })
    }

    fn follower_cursor<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Result<Option<Seq>, StoreError>> {
        let name = name.to_owned();
        Box::pin(async move {
            self.read_op(move |mut exec| {
                Box::pin(async move { auxiliary::read_follower_cursor(&mut exec, &name).await })
            })
            .await
            .map_err(StoreError::from)
        })
    }

    fn set_follower_cursor<'a>(&'a self, name: &'a str, seq: Seq) -> BoxFuture<'a, Result<(), StoreError>> {
        let name = name.to_owned();
        Box::pin(async move {
            self.fenced_aux_write_op(move |mut exec| {
                Box::pin(async move { auxiliary::write_follower_cursor(&mut exec, &name, seq).await })
            })
            .await
            .map_err(StoreError::from)
        })
    }


    fn push_subscriptions(&self) -> BoxFuture<'_, Result<Vec<StoredPushSubscription>, StoreError>> {
        Box::pin(async move {
            self.read_op(move |mut exec| Box::pin(async move { auxiliary::push_subscriptions(&mut exec).await }))
                .await
                .map_err(StoreError::from)
        })
    }


    fn reasoning( &self, run: Id, step: u32, ) -> BoxFuture<'_, Result<Option<StoredReasoning>, StoreError>> {
        Box::pin(async move {
            self.read_op(move |mut exec| Box::pin(async move { auxiliary::reasoning(&mut exec, run, step).await }))
                .await
                .map_err(StoreError::from)
        })
    }


    fn reasoning_summaries<'a>( &'a self, run: Id, steps: &'a [u32], ) -> BoxFuture<'a, Result<HashMap<u32, ReasoningSummary>, StoreError>> {
        let steps = steps.to_vec();
        Box::pin(async move {
            self.read_op(move |mut exec| Box::pin(async move { auxiliary::reasoning_summaries(&mut exec, run, &steps).await }))
                .await
                .map_err(StoreError::from)
        })
    }


    fn reasoning_texts<'a>( &'a self, run: Id, steps: &'a [u32], ) -> BoxFuture<'a, Result<HashMap<u32, String>, StoreError>> {
        let steps = steps.to_vec();
        Box::pin(async move {
            self.read_op(move |mut exec| Box::pin(async move { auxiliary::reasoning_texts(&mut exec, run, &steps).await }))
                .await
                .map_err(StoreError::from)
        })
    }


    fn record_command_result( &self, command: Id, fingerprint: String, actor: Id, result: serde_json::Value, ) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(async move {
            self.serialized_fenced_write_op(move |mut exec| Box::pin(async move { auxiliary::record_command_result(
                                &mut exec,
                                command,
                                &fingerprint,
                                actor,
                                &result,
                            )
                            .await }))
                .await
                .map_err(StoreError::from)
        })
    }


    fn run_metadata<'a>( &'a self, runs: &'a [Id], ) -> BoxFuture<'a, Result<HashMap<Id, StoredRunMetadata>, StoreError>> {
        let runs = runs.to_vec();
        Box::pin(async move {
            self.read_op(move |mut exec| Box::pin(async move { auxiliary::run_metadata(&mut exec, &runs).await }))
                .await
                .map_err(StoreError::from)
        })
    }


    fn secret<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Result<Option<Vec<u8>>, StoreError>> {
        let name = name.to_owned();
        Box::pin(async move {
            self.read_op(move |mut exec| Box::pin(async move { auxiliary::secret(&mut exec, &name).await }))
                .await
                .map_err(StoreError::from)
        })
    }


    fn set_library_pin( &self, user: Id, scope: Id, item_kind: neha::surface::LibraryPinKind, item_id: Id, pinned: bool, pinned_at: neha::time::Timestamp, ) -> BoxFuture<'_, Result<bool, StoreError>> {
        Box::pin(async move {
            self.serialized_fenced_write_op(move |mut exec| Box::pin(async move { auxiliary::set_library_pin(
                                &mut exec, user, scope, item_kind, item_id, pinned, pinned_at,
                            )
                            .await }))
                .await
                .map_err(StoreError::from)
        })
    }


    fn set_digest_watermark( &self, user: Id, seq: Seq, at: neha::time::Timestamp, ) -> BoxFuture<'_, Result<crate::store::DigestWatermark, StoreError>> {
        Box::pin(async move {
            self.serialized_fenced_write_op(move |mut exec| Box::pin(async move { auxiliary::set_digest_watermark(
                                &mut exec, user, seq, at,
                            )
                            .await }))
                .await
                .map_err(StoreError::from)
        })
    }


    fn ensure_read_baseline(
        &self,
        user: Id,
        baseline_seq: Seq,
        at: neha::time::Timestamp,
    ) -> BoxFuture<'_, Result<Seq, StoreError>> {
        Box::pin(async move {
            self.fenced_aux_write_op(move |mut exec| {
                Box::pin(async move {
                    auxiliary::ensure_read_baseline(&mut exec, user, baseline_seq, at).await
                })
            })
            .await
            .map_err(StoreError::from)
        })
    }


    fn set_read_watermark(
        &self,
        user: Id,
        conversation: Id,
        thread: Option<Id>,
        seq: Seq,
        at: neha::time::Timestamp,
    ) -> BoxFuture<'_, Result<neha_record::store::ReadWatermark, StoreError>> {
        Box::pin(async move {
            self.fenced_aux_write_op(move |mut exec| {
                Box::pin(async move {
                    auxiliary::set_read_watermark(&mut exec, user, conversation, thread, seq, at)
                        .await
                })
            })
            .await
            .map_err(StoreError::from)
        })
    }


    fn set_manual_unread(
        &self,
        user: Id,
        conversation: Id,
        thread: Option<Id>,
        manual_unread: bool,
        at: neha::time::Timestamp,
    ) -> BoxFuture<'_, Result<neha_record::store::ReadWatermark, StoreError>> {
        Box::pin(async move {
            self.fenced_aux_write_op(move |mut exec| {
                Box::pin(async move {
                    auxiliary::set_manual_unread(
                        &mut exec,
                        user,
                        conversation,
                        thread,
                        manual_unread,
                        at,
                    )
                    .await
                })
            })
            .await
            .map_err(StoreError::from)
        })
    }


    fn set_read_watermarks_batch(
        &self,
        user: Id,
        conversation: Id,
        threads: Vec<(Id, Seq)>,
        at: neha::time::Timestamp,
    ) -> BoxFuture<'_, Result<Vec<neha_record::store::ReadWatermark>, StoreError>> {
        Box::pin(async move {
            self.fenced_aux_write_op(move |mut exec| {
                Box::pin(async move {
                    auxiliary::set_read_watermarks_batch(&mut exec, user, conversation, &threads, at)
                        .await
                })
            })
            .await
            .map_err(StoreError::from)
        })
    }


    fn upsert_p2p_peer( &self, peer: crate::store::P2pPeer, ) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(async move {
            self.fenced_aux_write_op(move |mut exec| Box::pin(async move { auxiliary::upsert_p2p_peer(
                                &mut exec, &peer,
                            )
                            .await }))
                .await
                .map_err(StoreError::from)
        })
    }


    fn p2p_peers( &self, ) -> BoxFuture<'_, Result<Vec<crate::store::P2pPeer>, StoreError>> {
        Box::pin(async move {
            self.read_op(move |mut exec| Box::pin(async move { auxiliary::p2p_peers(&mut exec).await }))
                .await
                .map_err(StoreError::from)
        })
    }


    fn active_p2p_peers( &self, ) -> BoxFuture<'_, Result<Vec<crate::store::P2pPeer>, StoreError>> {
        Box::pin(async move {
            self.read_op(move |mut exec| Box::pin(async move { auxiliary::active_p2p_peers(&mut exec).await }))
                .await
                .map_err(StoreError::from)
        })
    }


    fn revoke_p2p_peers_for_session( &self, session: Id, now: neha::time::Timestamp, ) -> BoxFuture<'_, Result<Vec<String>, StoreError>> {
        Box::pin(async move {
            self.fenced_aux_write_op(move |mut exec| Box::pin(async move { auxiliary::revoke_p2p_peers_for_session(
                                &mut exec, session, now,
                            )
                            .await }))
                .await
                .map_err(StoreError::from)
        })
    }


    fn revoke_p2p_peers_for_computer( &self, computer: Id, now: neha::time::Timestamp, ) -> BoxFuture<'_, Result<Vec<String>, StoreError>> {
        Box::pin(async move {
            self.fenced_aux_write_op(move |mut exec| Box::pin(async move { auxiliary::revoke_p2p_peers_for_computer(
                                &mut exec, computer, now,
                            )
                            .await }))
                .await
                .map_err(StoreError::from)
        })
    }


    fn revoke_p2p_peers_for_owner( &self, owner: Id, now: neha::time::Timestamp, ) -> BoxFuture<'_, Result<Vec<String>, StoreError>> {
        Box::pin(async move {
            self.fenced_aux_write_op(move |mut exec| Box::pin(async move { auxiliary::revoke_p2p_peers_for_owner(
                                &mut exec, owner, now,
                            )
                            .await }))
                .await
                .map_err(StoreError::from)
        })
    }


    #[cfg(any(test, feature = "test-support"))]
    fn set_min_reader_version(&self, version: i64) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(async move {
            self.fenced_aux_write_op(move |mut exec| Box::pin(async move { auxiliary::set_min_reader_version(&mut exec, version).await }))
                .await
                .map_err(StoreError::from)
        })
    }


    fn settle_command( &self, command: Id, result: serde_json::Value, ) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(async move {
            self.fenced_aux_write_op(move |mut exec| Box::pin(async move { auxiliary::settle_command(&mut exec, command, &result).await }))
                .await
                .map_err(StoreError::from)
        })
    }


    fn vault_values_for<'a>( &'a self, entries: &'a [Id], ) -> BoxFuture<'a, Result<HashMap<Id, StoredVaultValue>, StoreError>> {
        let entries = entries.to_vec();
        Box::pin(async move {
            self.read_op(move |mut exec| Box::pin(async move { auxiliary::vault_values_for(&mut exec, &entries).await }))
                .await
                .map_err(StoreError::from)
        })
    }


    fn build_schema_version(&self) -> i64 {
        crate::schema::build_schema_version()
    }


    #[cfg(any(test, feature = "test-support"))]
    fn append(&self, request: AppendRequest) -> BoxFuture<'_, Result<AppendResult, StoreError>> {
        Box::pin(async move {
            let planned = self.append_inner(request, None).await.map_err(StoreError::from)?;
            Ok(planned.result)
        })
    }


    fn append_planned(
        &self,
        request: AppendRequest,
        planner: AppendPlanner,
    ) -> BoxFuture<'_, Result<PlannedAppend, StoreError>> {
        Box::pin(async move {
            self.append_inner(request, Some(planner))
                .await
                .map_err(StoreError::from)
        })
    }


    fn put_secret(
        &self,
        name: String,
        ciphertext: Vec<u8>,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(async move {
            self.fenced_aux_write_op(move |mut exec| {
                Box::pin(async move {
                    auxiliary::put_secret_at(
                        &mut exec,
                        &name,
                        &ciphertext,
                        Timestamp::now().as_microseconds(),
                    )
                    .await
                })
            })
            .await
            .map_err(StoreError::from)
        })
    }


    fn replace_secret<'a>(
        &'a self,
        name: &'a str,
        expected: &'a [u8],
        ciphertext: Vec<u8>,
    ) -> BoxFuture<'a, Result<bool, StoreError>> {
        let name = name.to_owned();
        let expected = expected.to_vec();
        Box::pin(async move {
            self.fenced_aux_write_op(move |mut exec| {
                Box::pin(async move {
                    auxiliary::replace_secret(&mut exec, &name, &expected, &ciphertext).await
                })
            })
            .await
            .map_err(StoreError::from)
        })
    }


    fn master_key<'a>(
        &'a self,
        space_scope: &'a str,
    ) -> BoxFuture<'a, Result<Option<Vec<u8>>, StoreError>> {
        let space_scope = space_scope.to_owned();
        Box::pin(async move {
            if space_scope != <Self as RecordBackend>::space_scope(self) {
                return Err(StoreError::Corrupt(
                    "the master-key scope does not belong to this Space".to_owned(),
                ));
            }
            self.read_op(move |mut exec| {
                Box::pin(async move { auxiliary::master_key(&mut exec, &space_scope).await })
            })
            .await
            .map_err(StoreError::from)
        })
    }


    fn get_or_create_master_key(
        &self,
        space_scope: String,
        ciphertext: Vec<u8>,
    ) -> BoxFuture<'_, Result<Vec<u8>, StoreError>> {
        Box::pin(async move {
            if space_scope != <Self as RecordBackend>::space_scope(self) {
                return Err(StoreError::Corrupt(
                    "the master-key scope does not belong to this Space".to_owned(),
                ));
            }
            self.fenced_aux_write_op(move |mut exec| {
                Box::pin(async move {
                    auxiliary::get_or_create_master_key(&mut exec, &space_scope, &ciphertext).await
                })
            })
            .await
            .map_err(StoreError::from)
        })
    }


    fn secrets_for<'a>(
        &'a self,
        names: &'a [String],
    ) -> BoxFuture<'a, Result<HashMap<String, Vec<u8>>, StoreError>> {
        let names = names.to_vec();
        Box::pin(async move {
            if names.is_empty() {
                return Ok(HashMap::new());
            }
            self.read_op(move |mut exec| {
                Box::pin(async move { auxiliary::secrets_for(&mut exec, &names).await })
            })
            .await
            .map_err(StoreError::from)
        })
    }


    fn projection_metadata(&self) -> BoxFuture<'_, Result<ProjectionMetadata, StoreError>> {
        Box::pin(async move {
            self.repeatable_read_op(move |mut exec| {
                Box::pin(async move {
                    projection_metadata::read_projection_metadata(&mut exec).await
                })
            })
            .await
            .map_err(StoreError::from)
        })
    }

    };
}
/// Common inherent helpers whose state fields and behavior are identical on
/// both SQL backends.
macro_rules! common_store_inherent_methods {
    () => {
        #[cfg_attr(not(any(test, feature = "test-support")), allow(unused_variables))]
        fn take_refuse_before_commit(&self, fingerprint: &str) -> bool {
            #[cfg(any(test, feature = "test-support"))]
            if let Ok(mut refused) = self.refused_appends_before_commit.lock() {
                return refused
                    .iter()
                    .position(|prefix| fingerprint.starts_with(prefix.as_str()))
                    .map(|index| refused.remove(index))
                    .is_some();
            }
            false
        }

        /// Sets the Workspace archive idle-days policy.
        pub fn set_workspace_archive_idle_days(&self, idle_days: u32) {
            let mut policy = <Self as ArchiveStore>::workspace_archive_policy(self);
            policy.idle_days = idle_days;
            <Self as ArchiveStore>::set_workspace_archive_policy(self, policy);
        }

        /// Enables or disables Workspace archiving.
        pub fn set_workspace_archive_enabled(&self, enabled: bool) {
            let mut policy = <Self as ArchiveStore>::workspace_archive_policy(self);
            policy.enabled = enabled;
            <Self as ArchiveStore>::set_workspace_archive_policy(self, policy);
        }
    };
}

macro_rules! common_deferred_wake_read_methods {
    () => {
        fn deferred_wake(
            &self,
            bot: Id,
            chat: Id,
            thread: Option<Id>,
        ) -> BoxFuture<'_, Result<Option<deferred_wake::DeferredWakeRow>, StoreError>> {
            Box::pin(async move {
                self.read_op(move |mut exec| {
                    Box::pin(async move {
                        deferred_wake::deferred_wake(&mut exec, bot, chat, thread).await
                    })
                })
                .await
                .map_err(StoreError::from)
            })
        }

        fn pending_deferred_wakes_for_scope(
            &self,
            chat: Id,
            thread: Option<Id>,
        ) -> BoxFuture<'_, Result<Vec<deferred_wake::DeferredWakeRow>, StoreError>> {
            Box::pin(async move {
                self.read_op(move |mut exec| {
                    Box::pin(async move {
                        deferred_wake::pending_deferred_wakes_for_scope(&mut exec, chat, thread)
                            .await
                    })
                })
                .await
                .map_err(StoreError::from)
            })
        }

        fn pending_deferred_wakes_for_chat(
            &self,
            chat: Id,
        ) -> BoxFuture<'_, Result<Vec<deferred_wake::DeferredWakeRow>, StoreError>> {
            Box::pin(async move {
                self.read_op(move |mut exec| {
                    Box::pin(async move {
                        deferred_wake::pending_deferred_wakes_for_chat(&mut exec, chat).await
                    })
                })
                .await
                .map_err(StoreError::from)
            })
        }

        fn pending_deferred_wakes_all(
            &self,
        ) -> BoxFuture<'_, Result<Vec<deferred_wake::DeferredWakeRow>, StoreError>> {
            Box::pin(async move {
                self.read_op(move |mut exec| {
                    Box::pin(
                        async move { deferred_wake::pending_deferred_wakes_all(&mut exec).await },
                    )
                })
                .await
                .map_err(StoreError::from)
            })
        }

        fn due_deferred_wakes(
            &self,
            now: neha::time::Timestamp,
        ) -> BoxFuture<'_, Result<Vec<deferred_wake::DeferredWakeRow>, StoreError>> {
            Box::pin(async move {
                self.read_op(move |mut exec| {
                    Box::pin(async move { deferred_wake::due_deferred_wakes(&mut exec, now).await })
                })
                .await
                .map_err(StoreError::from)
            })
        }

        fn earliest_deferred_wake_due_at(
            &self,
        ) -> BoxFuture<'_, Result<Option<neha::time::Timestamp>, StoreError>> {
            Box::pin(async move {
                self.read_op(move |mut exec| {
                    Box::pin(async move {
                        deferred_wake::earliest_deferred_wake_due_at(&mut exec).await
                    })
                })
                .await
                .map_err(StoreError::from)
            })
        }

        fn earliest_deferred_wake_due_after(
            &self,
            after: neha::time::Timestamp,
        ) -> BoxFuture<'_, Result<Option<neha::time::Timestamp>, StoreError>> {
            Box::pin(async move {
                self.read_op(move |mut exec| {
                    Box::pin(async move {
                        deferred_wake::earliest_deferred_wake_due_after(&mut exec, after).await
                    })
                })
                .await
                .map_err(StoreError::from)
            })
        }

        fn has_pending_deferred_wake_for_automation(
            &self,
            automation_id: Id,
        ) -> BoxFuture<'_, Result<bool, StoreError>> {
            Box::pin(async move {
                self.read_op(move |mut exec| {
                    Box::pin(async move {
                        deferred_wake::has_pending_deferred_wake_for_automation(
                            &mut exec,
                            automation_id,
                        )
                        .await
                    })
                })
                .await
                .map_err(StoreError::from)
            })
        }
    };
}

macro_rules! common_deferred_wake_methods {
    () => {
        crate::store::shared::common_deferred_wake_read_methods!();

        fn upsert_deferred_wake(
            &self,
            row: deferred_wake::DeferredWakeRow,
        ) -> BoxFuture<'_, Result<(), StoreError>> {
            Box::pin(async move {
                self.fenced_aux_write_op(move |mut exec| {
                    Box::pin(
                        async move { deferred_wake::upsert_deferred_wake(&mut exec, &row).await },
                    )
                })
                .await
                .map_err(StoreError::from)
            })
        }

        fn claim_due_deferred_wake(
            &self,
            bot: Id,
            chat: Id,
            thread: Option<Id>,
            expected_due_at: neha::time::Timestamp,
            now: neha::time::Timestamp,
        ) -> BoxFuture<'_, Result<Option<deferred_wake::DeferredWakeRow>, StoreError>> {
            Box::pin(async move {
                self.fenced_aux_write_op(move |mut exec| {
                    Box::pin(async move {
                        deferred_wake::claim_due_deferred_wake(
                            &mut exec,
                            bot,
                            chat,
                            thread,
                            expected_due_at,
                            now,
                        )
                        .await
                    })
                })
                .await
                .map_err(StoreError::from)
            })
        }

        fn cancel_pending_deferred_wakes(
            &self,
            chat: Id,
            thread: Option<Id>,
            bot: Option<Id>,
            exclude_origin_run: Option<Id>,
            now: neha::time::Timestamp,
        ) -> BoxFuture<'_, Result<u64, StoreError>> {
            Box::pin(async move {
                self.fenced_aux_write_op(move |mut exec| {
                    Box::pin(async move {
                        deferred_wake::cancel_pending_deferred_wakes(
                            &mut exec,
                            chat,
                            thread,
                            bot,
                            exclude_origin_run,
                            now,
                        )
                        .await
                    })
                })
                .await
                .map_err(StoreError::from)
            })
        }

        fn reset_deferred_wakes_for_scope(
            &self,
            chat: Id,
            thread: Option<Id>,
        ) -> BoxFuture<'_, Result<u64, StoreError>> {
            Box::pin(async move {
                self.fenced_aux_write_op(move |mut exec| {
                    Box::pin(async move {
                        deferred_wake::reset_deferred_wakes_for_scope(&mut exec, chat, thread).await
                    })
                })
                .await
                .map_err(StoreError::from)
            })
        }

        fn delete_deferred_wakes_for_chat(
            &self,
            chat: Id,
        ) -> BoxFuture<'_, Result<u64, StoreError>> {
            Box::pin(async move {
                self.fenced_aux_write_op(move |mut exec| {
                    Box::pin(async move {
                        deferred_wake::delete_deferred_wakes_for_chat(&mut exec, chat).await
                    })
                })
                .await
                .map_err(StoreError::from)
            })
        }

        fn delete_deferred_wakes_for_bot(&self, bot: Id) -> BoxFuture<'_, Result<u64, StoreError>> {
            Box::pin(async move {
                self.fenced_aux_write_op(move |mut exec| {
                    Box::pin(async move {
                        deferred_wake::delete_deferred_wakes_for_bot(&mut exec, bot).await
                    })
                })
                .await
                .map_err(StoreError::from)
            })
        }

        fn delete_deferred_wakes_for_user(
            &self,
            user: Id,
        ) -> BoxFuture<'_, Result<u64, StoreError>> {
            Box::pin(async move {
                self.fenced_aux_write_op(move |mut exec| {
                    Box::pin(async move {
                        deferred_wake::delete_deferred_wakes_for_user(&mut exec, user).await
                    })
                })
                .await
                .map_err(StoreError::from)
            })
        }
    };
}

pub(crate) use common_archive_methods;
pub(crate) use common_channel_methods;
pub(crate) use common_deferred_wake_methods;
pub(crate) use common_deferred_wake_read_methods;
pub(crate) use common_process_methods;
pub(crate) use common_record_backend_methods;
pub(crate) use common_store_inherent_methods;
pub(crate) use common_usage_methods;
