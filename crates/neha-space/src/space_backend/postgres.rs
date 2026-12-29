//! PostgreSQL offline Space access for Hosting.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use futures_util::future::BoxFuture;
use neha::id::Id;
use neha::record::Author;
use neha::role::Role;
use neha::seq::Seq;
use neha_record_sql::db::PgPool;

use super::{
    DepartureAutomationRow, DepartureBoardRow, DepartureBotRow, DepartureGroupRow, DepartureImpact,
    DeparturePageRow, DepartureTaskRow,
};
use crate::identity::Identity;
use neha::record::{EventDraft, EventKind};
use neha_record_sql::postgres::cluster::ClusterNode;
use neha_record_sql::store::postgres::purge;
use neha_record_sql::store::{ProjectedStore, Store};

use super::{OfflineDirectory, SpaceBackend, SpaceBackendError};

/// Maps a SQL-layer error through the Record store error it becomes.
fn sql<E: Into<neha_record_sql::store::StoreError>>(error: E) -> SpaceBackendError {
    SpaceBackendError::Store(error.into().to_string())
}

/// Maps an offline SQL error while preserving the Database/Store split.
fn offline(error: neha_record_sql::store::StoreError) -> SpaceBackendError {
    match error {
        neha_record_sql::store::StoreError::Database(message) => {
            SpaceBackendError::Database(message)
        }
        other => super::store(other),
    }
}

/// Reads and maintains cold Spaces in the shared PostgreSQL database.
#[derive(Clone)]
#[doc(hidden)]
pub struct PgSpaceBackend {
    pool: PgPool,
    control_pool: PgPool,
}

impl PgSpaceBackend {
    #[doc(hidden)]
    pub fn new(pool: PgPool, control_pool: PgPool) -> Self {
        Self { pool, control_pool }
    }

    async fn departure_impact_direct(
        &self,
        space_id: Id,
        account: Id,
    ) -> Result<DepartureImpact, SpaceBackendError> {
        let mut departure =
            neha_record_sql::offline::PostgresDepartureReader::open(&self.pool, space_id, account)
                .await
                .map_err(offline)?;
        let (solo_boards, impact) = {
            let rows = departure.rows();
            let solo_boards: HashSet<Id> = rows
                .boards
                .iter()
                .filter(|board| {
                    board.standalone
                        && board.owner == account
                        && !super::departure_board_is_shared(
                            board.owner,
                            board.everyone,
                            &board.members,
                        )
                })
                .map(|board| board.board)
                .collect();
            let impact = super::departure_impact_for_rows(
                rows.bots.iter().map(|(id, owner, access)| DepartureBotRow {
                    id: *id,
                    owner: *owner,
                    access,
                }),
                rows.automations
                    .iter()
                    .map(|(bot, creator)| DepartureAutomationRow {
                        bot: *bot,
                        creator: *creator,
                    }),
                rows.groups.iter().map(|group| DepartureGroupRow {
                    group: group.group,
                    owner: group.owner,
                    members: &group.members,
                    everyone: group.everyone,
                }),
                rows.boards.iter().map(|board| DepartureBoardRow {
                    board: board.board,
                    owner: board.owner,
                    standalone: board.standalone,
                    members: &board.members,
                    everyone: board.everyone,
                }),
                std::iter::empty::<DeparturePageRow<'_>>(),
                rows.tasks.iter().map(|task| DepartureTaskRow {
                    group: task.group,
                    owner: task.owner,
                    state: task.state,
                }),
                account,
            );
            (solo_boards, impact)
        };
        let mut page_tally = super::DeparturePageTally::from_solo_boards(account, solo_boards);
        departure
            .read_pages(|pages| {
                for page in pages {
                    page_tally.add_page(page.owner, &page.access, page.source_chat, page.read_only);
                }
            })
            .await
            .map_err(offline)?;
        departure.finish().await.map_err(offline)?;
        Ok(page_tally.finish_with(impact))
    }
}

impl PgSpaceBackend {
    /// Provisions the cold Record through a temporary, non-routable membership.
    async fn provision_cold_inner(
        &self,
        space_id: Id,
        subject: &str,
        display_name: &str,
        compute_pool: &str,
    ) -> Result<(), SpaceBackendError> {
        if !crate::config::valid_compute_pool(compute_pool) {
            return Err(SpaceBackendError::Store(
                neha_record_sql::store::StoreError::Corrupt(format!(
                    "invalid compute pool name {compute_pool:?}"
                ))
                .to_string(),
            ));
        }
        let node = ClusterNode::start_without_override(
            self.control_pool.clone(),
            String::new(),
            compute_pool,
        )
        .await
        .map_err(sql)?;
        let mut store: Option<Arc<ProjectedStore>> = None;
        let result = async {
            let record = Store::open_postgres_with_node(
                self.pool.clone(),
                self.control_pool.clone(),
                space_id,
                Some(node.clone()),
            )
            .await
            .map_err(crate::space_backend::store)?;
            #[cfg(any(test, feature = "test-support"))]
            cold_provision_pause::pause(space_id).await;
            let lease = record
                .space_lease()
                .expect("a PostgreSQL Store holds a lease");
            let opened = record
                .open_projected()
                .await
                .map_err(crate::space_backend::store)?;
            store = Some(Arc::clone(&opened));
            let identity =
                Identity::open_postgres_fenced(self.pool.clone(), space_id, lease).await?;
            let directory = self.clone().read_directory(space_id).await?;
            let owner_id = directory.accounts.get(subject).copied();
            let owner_ready = owner_id.is_some_and(|owner| {
                directory
                    .roles
                    .iter()
                    .any(|(user, role)| *user == owner && role.owns())
            });
            if owner_ready {
                return Ok(());
            }
            if directory.roles.iter().any(|(_, role)| role.owns()) {
                return Err(crate::space_backend::store(
                    neha_record_sql::store::StoreError::Corrupt(
                        "the cold Space already has a different Owner".to_owned(),
                    ),
                ));
            }
            let account = match identity
                .delegated_account(crate::seam::DELEGATED_ISSUER, subject)
                .await?
            {
                Some(account) => account,
                None => {
                    identity
                        .create_delegated_account(
                            crate::seam::DELEGATED_ISSUER,
                            subject,
                            display_name,
                            Role::Owner,
                        )
                        .await?
                }
            };
            identity.set_role(account.id, Role::Owner).await?;
            let joined = EventDraft::new(
                EventKind::UserJoined,
                Author::User(account.id),
                serde_json::json!({
                    "display_name": account.display_name,
                    "is_admin": account.is_admin,
                }),
            );
            opened
                .append(neha_record_sql::store::AppendRequest::new(
                    Id::new(),
                    format!("join:{}", account.id),
                    vec![joined],
                ))
                .await
                .map_err(crate::space_backend::store)?;
            Ok::<(), SpaceBackendError>(())
        }
        .await;
        if let Some(opened) = store {
            let _ = opened.checkpoint().await;
        }
        let _ = node.drain().await;
        let _ = neha_record_sql::postgres::cluster::delete_cluster_node(&self.pool, node.pod_id())
            .await;
        result
    }
}

impl SpaceBackend for PgSpaceBackend {
    fn directory_available(
        &self,
        space_id: Id,
    ) -> BoxFuture<'static, Result<bool, SpaceBackendError>> {
        let pool = self.pool.clone();
        Box::pin(async move {
            neha_record_sql::offline::postgres_directory_available(&pool, space_id)
                .await
                .map_err(crate::space_backend::store)
        })
    }

    fn read_directory(
        &self,
        space_id: Id,
    ) -> BoxFuture<'static, Result<OfflineDirectory, SpaceBackendError>> {
        let pool = self.pool.clone();
        Box::pin(async move {
            let (roles, roster_seq) =
                match neha_record_sql::offline::read_postgres_directory(&pool, space_id)
                    .await
                    .map_err(offline)?
                {
                    Some(direct) => (direct.roles, direct.roster_seq),
                    None => (Vec::new(), None),
                };
            let identity = Identity::open_postgres_read_only(pool, space_id);
            let accounts: HashMap<String, Id> = identity
                .delegated_accounts(crate::seam::DELEGATED_ISSUER)
                .await?;
            Ok(OfflineDirectory {
                roles,
                accounts,
                roster_seq,
            })
        })
    }

    fn landing_title(
        &self,
        space_id: Id,
        kind: &str,
        landing_id: Id,
    ) -> BoxFuture<'static, Result<Option<String>, SpaceBackendError>> {
        let pool = self.pool.clone();
        let kind = kind.to_owned();
        Box::pin(async move {
            neha_record_sql::offline::read_postgres_landing_title(
                &pool, space_id, &kind, landing_id,
            )
            .await
            .map_err(offline)
        })
    }

    fn roster_watermark(
        &self,
        space_id: Id,
    ) -> BoxFuture<'static, Result<Option<Seq>, SpaceBackendError>> {
        let pool = self.pool.clone();
        Box::pin(async move {
            neha_record_sql::offline::read_postgres_roster_watermark(&pool, space_id)
                .await
                .map_err(offline)
        })
    }

    fn roster_watermarks(
        &self,
        spaces: &[Id],
    ) -> BoxFuture<'static, Result<HashMap<Id, Seq>, SpaceBackendError>> {
        let pool = self.pool.clone();
        let spaces = spaces.to_vec();
        Box::pin(async move {
            neha_record_sql::offline::read_postgres_roster_watermarks(&pool, &spaces)
                .await
                .map_err(offline)
        })
    }

    fn departure_impact(
        &self,
        space_id: Id,
        subject: &str,
    ) -> BoxFuture<'static, Result<DepartureImpact, SpaceBackendError>> {
        let pool = self.pool.clone();
        let subject = subject.to_owned();
        let this = self.clone();
        Box::pin(async move {
            let identity = Identity::open_postgres_read_only(pool.clone(), space_id);
            let Some(account) = identity
                .delegated_account(crate::seam::DELEGATED_ISSUER, &subject)
                .await?
            else {
                return Ok(DepartureImpact::default());
            };
            this.departure_impact_direct(space_id, account.id).await
        })
    }

    fn prepare_restore(&self, space_id: Id) -> BoxFuture<'static, Result<u64, SpaceBackendError>> {
        let pool = self.pool.clone();
        Box::pin(async move {
            neha_record_sql::offline::postgres_prepare_restore(&pool, space_id)
                .await
                .map_err(offline)
        })
    }

    fn purge(&self, space_id: Id) -> BoxFuture<'static, Result<(), SpaceBackendError>> {
        let pool = self.pool.clone();
        Box::pin(async move {
            purge(&pool, space_id).await.map_err(sql)?;
            Ok(())
        })
    }

    fn provision_cold(
        &self,
        space_id: Id,
        subject: &str,
        display_name: &str,
        compute_pool: &str,
    ) -> BoxFuture<'static, Result<(), SpaceBackendError>> {
        let subject = subject.to_owned();
        let display_name = display_name.to_owned();
        let compute_pool = compute_pool.to_owned();
        let this = self.clone();
        Box::pin(async move {
            this.provision_cold_inner(space_id, &subject, &display_name, &compute_pool)
                .await
        })
    }
}

/// A deterministic pause between a cold provision's temporary Cluster node and
/// its Record work, so a test can observe the node and lease while they exist.
#[cfg(any(test, feature = "test-support"))]
mod cold_provision_pause {
    use std::collections::HashMap;
    use std::sync::{Arc, LazyLock, Mutex};

    use neha::id::Id;
    use tokio::sync::Notify;

    type Pause = (Arc<Notify>, Arc<Notify>);

    static PAUSES: LazyLock<Mutex<HashMap<Id, Pause>>> =
        LazyLock::new(|| Mutex::new(HashMap::new()));

    /// Installs one pause and returns `(reached, resume)`.
    #[cfg(test)]
    pub(super) fn install(space_id: Id) -> (Arc<Notify>, Arc<Notify>) {
        let reached = Arc::new(Notify::new());
        let resume = Arc::new(Notify::new());
        PAUSES
            .lock()
            .expect("cold provision pauses")
            .insert(space_id, (Arc::clone(&reached), Arc::clone(&resume)));
        (reached, resume)
    }

    /// Waits for the installed pause, if any.
    pub(super) async fn pause(space_id: Id) {
        let pause = PAUSES
            .lock()
            .expect("cold provision pauses")
            .remove(&space_id);
        let Some((reached, resume)) = pause else {
            return;
        };
        reached.notify_one();
        resume.notified().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use neha_record::projection::{HOT_STATE_MANIFEST_VERSION, MAX_AUTHORITY_KIND_VERSION};
    use neha_record_sql::store::AppendRequest;
    use neha_sql::db::ScopedPgTx;
    use serde_json::json;
    use sqlx::Row as _;
    use sqlx::postgres::PgRow;

    struct ScopedTestQuery {
        space: Id,
        sql: &'static str,
        args: sqlx::postgres::PgArguments,
    }

    fn scoped_query(space: Id, sql: &'static str) -> ScopedTestQuery {
        ScopedTestQuery {
            space,
            sql,
            args: sqlx::postgres::PgArguments::default(),
        }
    }

    impl ScopedTestQuery {
        fn bind<'q, T>(mut self, value: T) -> Self
        where
            T: sqlx::Encode<'q, sqlx::Postgres> + sqlx::Type<sqlx::Postgres>,
        {
            use sqlx::Arguments as _;
            self.args.add(value).expect("PostgreSQL argument encoding");
            self
        }

        async fn execute(
            self,
            pool: &PgPool,
        ) -> Result<sqlx::postgres::PgQueryResult, sqlx::Error> {
            let mut tx = ScopedPgTx::begin_space_tx(pool, self.space).await?;
            let result = sqlx::query_with(self.sql, self.args)
                .execute(tx.conn_mut())
                .await?;
            tx.commit().await?;
            Ok(result)
        }

        async fn fetch_all(self, pool: &PgPool) -> Result<Vec<PgRow>, sqlx::Error> {
            let mut tx = ScopedPgTx::begin_space_tx(pool, self.space).await?;
            let rows = sqlx::query_with(self.sql, self.args)
                .fetch_all(tx.conn_mut())
                .await?;
            tx.commit().await?;
            Ok(rows)
        }

        async fn fetch_scalar_one<O>(self, pool: &PgPool) -> Result<O, sqlx::Error>
        where
            O: Send + Unpin + for<'r> sqlx::Decode<'r, sqlx::Postgres> + sqlx::Type<sqlx::Postgres>,
        {
            let mut tx = ScopedPgTx::begin_space_tx(pool, self.space).await?;
            let value = sqlx::query_scalar_with::<_, O, _>(self.sql, self.args)
                .fetch_one(tx.conn_mut())
                .await?;
            tx.commit().await?;
            Ok(value)
        }
    }

    struct Fixture {
        pool: Arc<PgPool>,
        /// The owner pool used to inject physical history corruption: the
        /// runtime role may append events but never rewrite them.
        admin: PgPool,
        backend: PgSpaceBackend,
        space: Id,
        record: Arc<Store>,
        projected: Arc<ProjectedStore>,
        owner: Id,
        member: Id,
        isolated_schema: Option<(String, String)>,
    }

    impl Fixture {
        async fn close(self) {
            drop(self.backend);
            drop(self.projected);
            Arc::try_unwrap(self.record)
                .ok()
                .expect("the record is no longer shared")
                .close()
                .await
                .unwrap();
            self.admin.close().await;
            self.pool.close().await;
            if let Some((url, schema)) = self.isolated_schema {
                neha_record_sql::postgres::drop_test_schema(&url, &schema)
                    .await
                    .unwrap();
            }
        }
    }

    async fn fixture() -> Option<Fixture> {
        fixture_with_isolation(false).await
    }

    async fn isolated_fixture() -> Option<Fixture> {
        fixture_with_isolation(true).await
    }

    async fn fixture_with_isolation(isolated: bool) -> Option<Fixture> {
        let url = neha_record_sql::postgres::test_database_url()?;
        let (pool, schema) = if isolated {
            neha_record_sql::postgres::test_pool(&url).await.unwrap()
        } else {
            neha_record_sql::postgres::test_pool_shared_space(&url)
                .await
                .unwrap()
        };
        let isolated_schema = isolated.then(|| (url.clone(), schema.clone()));
        let admin = neha_record_sql::postgres::test_admin_pool(&url, &schema)
            .await
            .unwrap();
        let control_pool = neha_record_sql::postgres::control_pool_from(&pool)
            .await
            .unwrap();
        let space = Id::new();
        let record = Arc::new(Store::open_postgres((*pool).clone(), space).await.unwrap());
        let projected = record.open_projected().await.unwrap();
        let identity = Identity::open_postgres_fenced(
            (*pool).clone(),
            space,
            record
                .space_lease()
                .expect("a PostgreSQL Store holds a lease"),
        )
        .await
        .unwrap();
        let owner = identity
            .create_delegated_account(
                crate::seam::DELEGATED_ISSUER,
                "owner-subject",
                "Owner",
                Role::Owner,
            )
            .await
            .unwrap();
        let member = identity
            .create_delegated_account(
                crate::seam::DELEGATED_ISSUER,
                "member-subject",
                "Member",
                Role::Member,
            )
            .await
            .unwrap();
        drop(identity);
        projected
            .append(AppendRequest::new(
                Id::new(),
                "offline:members".to_owned(),
                vec![
                    joined(owner.id, "Owner", true),
                    joined(member.id, "Member", false),
                ],
            ))
            .await
            .unwrap();
        let role: String = sqlx::query_scalar("SELECT current_user")
            .fetch_one(&*pool)
            .await
            .unwrap();
        assert_eq!(role, "neha_runtime");
        let (superuser, bypass_rls): (bool, bool) = sqlx::query_as(
            "SELECT rolsuper, rolbypassrls FROM pg_roles WHERE rolname = current_user",
        )
        .fetch_one(&*pool)
        .await
        .unwrap();
        assert!(!superuser, "the test runtime role must not be a superuser");
        assert!(!bypass_rls, "the test runtime role must not bypass RLS");
        Some(Fixture {
            pool: pool.clone(),
            admin,
            backend: PgSpaceBackend::new((*pool).clone(), control_pool),
            space,
            record,
            projected,
            owner: owner.id,
            member: member.id,
            isolated_schema,
        })
    }

    fn joined(user: Id, display_name: &str, is_admin: bool) -> EventDraft {
        EventDraft::new(
            EventKind::UserJoined,
            Author::User(user),
            json!({"display_name":display_name,"is_admin":is_admin}),
        )
    }

    fn departure_corpus(owner: Id, member: Id) -> Vec<EventDraft> {
        let owner_computer = Id::new();
        let shared_computer = Id::new();
        let private_computer = Id::new();
        let owner_bot = Id::new();
        let shared_bot = Id::new();
        let private_bot = Id::new();
        let owner_chat = Id::new();
        let shared_chat = Id::new();
        let private_chat = Id::new();
        let member_on_owner_chat = Id::new();
        let group = Id::new();
        let solo_group = Id::new();
        let private_page = Id::new();
        let space_page = Id::new();
        let people_page = Id::new();
        let group_page = Id::new();
        let read_only_page = Id::new();
        let mut drafts = vec![
            EventDraft::new(
                EventKind::ComputerCreated,
                Author::User(owner),
                json!({"computer":owner_computer,"owner":owner,"kind":"hosted","workspace":"/tmp/owner"}),
            ),
            EventDraft::new(
                EventKind::ComputerCreated,
                Author::User(member),
                json!({"computer":shared_computer,"owner":member,"kind":"hosted","workspace":"/tmp/shared"}),
            ),
            EventDraft::new(
                EventKind::ComputerCreated,
                Author::User(member),
                json!({"computer":private_computer,"owner":member,"kind":"hosted","workspace":"/tmp/private"}),
            ),
            EventDraft::new(
                EventKind::BotCreated,
                Author::User(owner),
                json!({"bot":owner_bot,"owner":owner,"name":"Owner Bot","computer":owner_computer,"chat":owner_chat}),
            ),
            EventDraft::new(
                EventKind::BotAccessChanged,
                Author::User(owner),
                json!({"bot":owner_bot,"access":{"kind":"everyone"}}),
            ),
            EventDraft::new(
                EventKind::ChatCreated,
                Author::User(owner),
                json!({"chat":owner_chat,"owner":owner,"bot":owner_bot}),
            ),
            EventDraft::new(
                EventKind::BotCreated,
                Author::User(member),
                json!({"bot":shared_bot,"owner":member,"name":"Shared Bot","computer":shared_computer,"chat":shared_chat}),
            ),
            EventDraft::new(
                EventKind::BotAccessChanged,
                Author::User(member),
                json!({"bot":shared_bot,"access":{"kind":"everyone"}}),
            ),
            EventDraft::new(
                EventKind::ChatCreated,
                Author::User(member),
                json!({"chat":shared_chat,"owner":member,"bot":shared_bot}),
            ),
            EventDraft::new(
                EventKind::BotCreated,
                Author::User(member),
                json!({"bot":private_bot,"owner":member,"name":"Private Bot","computer":private_computer,"chat":private_chat}),
            ),
            EventDraft::new(
                EventKind::ChatCreated,
                Author::User(member),
                json!({"chat":private_chat,"owner":member,"bot":private_bot}),
            ),
            EventDraft::new(
                EventKind::ChatCreated,
                Author::User(member),
                json!({"chat":member_on_owner_chat,"owner":member,"bot":owner_bot}),
            ),
            EventDraft::new(
                EventKind::GroupCreated,
                Author::User(member),
                json!({"group":group,"owner":member,"name":"Shared Group"}),
            ),
            EventDraft::new(
                EventKind::GroupMemberAdded,
                Author::User(member),
                json!({"group":group,"member":{"kind":"user","id":owner},"added_by":member}),
            ),
            EventDraft::new(
                EventKind::GroupMemberAdded,
                Author::User(member),
                json!({"group":group,"member":{"kind":"bot","id":shared_bot},"added_by":member}),
            ),
            EventDraft::new(
                EventKind::GroupCreated,
                Author::User(member),
                json!({"group":solo_group,"owner":member,"name":"Solo Group"}),
            ),
            EventDraft::new(
                EventKind::AutomationAdded,
                Author::Bot(shared_bot),
                json!({
                    "work":Id::new(),"bot":shared_bot,"creator":owner,"conversation":group,
                    "name":"Other Work","trigger":{"kind":"schedule","every_seconds":900},
                    "prompt":"Check","time_zone":"UTC",
                }),
            )
            .acting(owner),
            EventDraft::new(
                EventKind::AutomationAdded,
                Author::Bot(shared_bot),
                json!({
                    "work":Id::new(),"bot":shared_bot,"creator":member,"conversation":group,
                    "name":"Own Work","trigger":{"kind":"schedule","every_seconds":900},
                    "prompt":"Check","time_zone":"UTC",
                }),
            )
            .acting(member),
            EventDraft::new(
                EventKind::AutomationAdded,
                Author::Bot(owner_bot),
                json!({
                    "work":Id::new(),"bot":owner_bot,"creator":owner,"conversation":owner_chat,
                    "name":"Unrelated Work","trigger":{"kind":"schedule","every_seconds":900},
                    "prompt":"Check","time_zone":"UTC",
                }),
            )
            .acting(owner),
        ];
        for (page, source_chat, bot) in [
            (private_page, shared_chat, shared_bot),
            (space_page, shared_chat, shared_bot),
            (people_page, shared_chat, shared_bot),
            (group_page, group, shared_bot),
            (read_only_page, member_on_owner_chat, owner_bot),
        ] {
            drafts.push(
                EventDraft::new(
                    EventKind::PageCreated,
                    Author::Bot(bot),
                    json!({
                        "page":page,"owner":member,"bot":bot,
                        "source_chat":source_chat,"title":"Page",
                    }),
                )
                .acting(member),
            );
        }
        drafts.extend([
            EventDraft::new(
                EventKind::PageAccessChanged,
                Author::User(member),
                json!({
                    "page":space_page,"previous":{"kind":"owner_only"},
                    "access":{"kind":"space"},
                }),
            ),
            EventDraft::new(
                EventKind::PageAccessChanged,
                Author::User(member),
                json!({
                    "page":people_page,"previous":{"kind":"owner_only"},
                    "access":{"kind":"people","users":[owner]},
                }),
            ),
            EventDraft::new(
                EventKind::PageAccessChanged,
                Author::User(member),
                json!({
                    "page":read_only_page,"previous":{"kind":"owner_only"},
                    "access":{"kind":"space"},
                }),
            ),
            EventDraft::new(
                EventKind::PageArchived,
                Author::User(owner),
                json!({"page":read_only_page,"bot":owner_bot,"archived_by":owner}),
            ),
        ]);
        drafts
    }

    async fn append_departure_corpus(fixture: &Fixture) {
        fixture
            .projected
            .append(AppendRequest::new(
                Id::new(),
                "offline:departure".to_owned(),
                departure_corpus(fixture.owner, fixture.member),
            ))
            .await
            .unwrap();
    }

    async fn database_snapshot(pool: &PgPool, space: Id) -> String {
        scoped_query(
            space,
            "SELECT jsonb_build_object( \
               'cursor', (SELECT to_jsonb(c) FROM space_cursors c WHERE c.space_id = $1), \
               'markers', (SELECT jsonb_object_agg(key, value) FROM meta WHERE space_id = $1), \
               'lease', (SELECT to_jsonb(l) FROM space_leases l WHERE l.space_id = $1), \
               'event_count', (SELECT count(*) FROM events WHERE space_id = $1), \
               'space_users', (SELECT jsonb_agg(to_jsonb(u) ORDER BY u.user_id) FROM space_users u WHERE u.space_id = $1), \
               'space_settings', (SELECT to_jsonb(s) FROM space_settings s WHERE s.space_id = $1), \
               'pages', (SELECT jsonb_agg(to_jsonb(p) ORDER BY p.page_id) FROM pages p WHERE p.space_id = $1) \
             )::text",
        )
        .bind(*space.as_uuid())
        .fetch_scalar_one::<String>(pool)
        .await
        .unwrap()
    }

    async fn break_history_before_marker(pool: &PgPool, space: Id) -> String {
        let original: String = scoped_query(
            space,
            "SELECT data FROM events WHERE space_id = $1 AND seq = 1",
        )
        .bind(*space.as_uuid())
        .fetch_scalar_one(pool)
        .await
        .unwrap();
        scoped_query(
            space,
            "UPDATE events SET data = '{' WHERE space_id = $1 AND seq = 1",
        )
        .bind(*space.as_uuid())
        .execute(pool)
        .await
        .unwrap();
        original
    }

    async fn restore_history_event(pool: &PgPool, space: Id, data: String) {
        scoped_query(
            space,
            "UPDATE events SET data = $2 WHERE space_id = $1 AND seq = 1",
        )
        .bind(*space.as_uuid())
        .bind(data)
        .execute(pool)
        .await
        .unwrap();
    }

    type SpaceSettingsSnapshotRow = (
        String,
        Option<String>,
        Option<String>,
        Option<i32>,
        i32,
        Option<i32>,
        Option<String>,
        String,
        String,
        String,
        i64,
    );

    struct RosterSnapshot {
        users: Vec<(String, String, String, i32, i64)>,
        settings: Vec<SpaceSettingsSnapshotRow>,
    }

    async fn roster_rows(pool: &PgPool, space: Id) -> RosterSnapshot {
        let users = scoped_query(
            space,
            "SELECT user_id, display_name, role, authenticator, updated_seq \
             FROM space_users WHERE space_id = $1 ORDER BY user_id",
        )
        .bind(*space.as_uuid())
        .fetch_all(pool)
        .await
        .unwrap()
        .iter()
        .map(|row| {
            (
                row.try_get("user_id").unwrap(),
                row.try_get("display_name").unwrap(),
                row.try_get("role").unwrap(),
                row.try_get("authenticator").unwrap(),
                row.try_get("updated_seq").unwrap(),
            )
        })
        .collect();
        let settings = scoped_query(
            space,
            "SELECT singleton, default_thinking, review_model_id, welcome_bot_setting, \
                    standing_work_paused, allow_personal_providers_setting, desktop_quotas_json, \
                    user_order_json, computer_order_json, group_order_json, updated_seq \
             FROM space_settings WHERE space_id = $1 ORDER BY singleton",
        )
        .bind(*space.as_uuid())
        .fetch_all(pool)
        .await
        .unwrap()
        .iter()
        .map(|row| {
            (
                row.try_get("singleton").unwrap(),
                row.try_get("default_thinking").unwrap(),
                row.try_get("review_model_id").unwrap(),
                row.try_get("welcome_bot_setting").unwrap(),
                row.try_get("standing_work_paused").unwrap(),
                row.try_get("allow_personal_providers_setting").unwrap(),
                row.try_get("desktop_quotas_json").unwrap(),
                row.try_get("user_order_json").unwrap(),
                row.try_get("computer_order_json").unwrap(),
                row.try_get("group_order_json").unwrap(),
                row.try_get("updated_seq").unwrap(),
            )
        })
        .collect();
        RosterSnapshot { users, settings }
    }

    async fn restore_roster_rows(pool: &PgPool, space: Id, snapshot: &RosterSnapshot) {
        scoped_query(space, "DELETE FROM space_users WHERE space_id = $1")
            .bind(*space.as_uuid())
            .execute(pool)
            .await
            .unwrap();
        scoped_query(space, "DELETE FROM space_settings WHERE space_id = $1")
            .bind(*space.as_uuid())
            .execute(pool)
            .await
            .unwrap();
        for (user_id, display_name, role, authenticator, updated_seq) in &snapshot.users {
            scoped_query(
                space,
                "INSERT INTO space_users \
                 (space_id, user_id, display_name, role, authenticator, updated_seq) \
                 VALUES ($1, $2, $3, $4, $5, $6)",
            )
            .bind(*space.as_uuid())
            .bind(user_id.clone())
            .bind(display_name.clone())
            .bind(role.clone())
            .bind(*authenticator)
            .bind(*updated_seq)
            .execute(pool)
            .await
            .unwrap();
        }
        for (
            singleton,
            default_thinking,
            review_model_id,
            welcome_bot_setting,
            automations_paused,
            allow_personal_providers_setting,
            desktop_quotas_json,
            user_order_json,
            computer_order_json,
            group_order_json,
            updated_seq,
        ) in &snapshot.settings
        {
            scoped_query(
                space,
                "INSERT INTO space_settings \
                 (space_id, singleton, default_thinking, review_model_id, welcome_bot_setting, \
                  standing_work_paused, allow_personal_providers_setting, desktop_quotas_json, \
                  user_order_json, computer_order_json, group_order_json, updated_seq) \
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12)",
            )
            .bind(*space.as_uuid())
            .bind(singleton.clone())
            .bind(default_thinking.clone())
            .bind(review_model_id.clone())
            .bind(*welcome_bot_setting)
            .bind(*automations_paused)
            .bind(*allow_personal_providers_setting)
            .bind(desktop_quotas_json.clone())
            .bind(user_order_json.clone())
            .bind(computer_order_json.clone())
            .bind(group_order_json.clone())
            .bind(*updated_seq)
            .execute(pool)
            .await
            .unwrap();
        }
    }

    async fn set_marker(pool: &PgPool, space: Id, key: &str, value: Option<&str>) {
        let _ = match value {
            Some(value) => scoped_query(
                space,
                "INSERT INTO meta (space_id, key, value) VALUES ($1, $2, $3) \
                 ON CONFLICT (space_id, key) DO UPDATE SET value = excluded.value",
            )
            .bind(*space.as_uuid())
            .bind(key)
            .bind(value)
            .execute(pool)
            .await
            .unwrap(),
            None => scoped_query(space, "DELETE FROM meta WHERE space_id = $1 AND key = $2")
                .bind(*space.as_uuid())
                .bind(key)
                .execute(pool)
                .await
                .unwrap(),
        };
    }

    async fn restore_markers(pool: &PgPool, space: Id, last_seq: i64) {
        scoped_query(
            space,
            "INSERT INTO meta (space_id, key, value) VALUES \
               ($1, 'projection_seq', $2), \
               ($1, 'hot_state_manifest_version', $3), \
               ($1, 'max_authority_kind_version', $4) \
             ON CONFLICT (space_id, key) DO UPDATE SET value = excluded.value",
        )
        .bind(*space.as_uuid())
        .bind(last_seq.to_string())
        .bind(HOT_STATE_MANIFEST_VERSION)
        .bind(MAX_AUTHORITY_KIND_VERSION.to_string())
        .execute(pool)
        .await
        .unwrap();
    }

    fn sorted_roles(mut roles: Vec<(Id, Role)>) -> Vec<(Id, Role)> {
        roles.sort_by_key(|(id, _)| *id);
        roles
    }

    #[tokio::test]
    async fn postgres_offline_current_reads_are_consistent_read_only_and_rls_scoped() {
        let Some(fixture) = fixture().await else {
            return;
        };
        append_departure_corpus(&fixture).await;
        let expected = DepartureImpact {
            owned_bots: 2,
            shared_bots: 1,
            affected_other_automations: 1,
            shared_pages_to_archive: 3,
            private_pages_deleted: 1,
            groups_needing_successor: 1,
            open_tasks_to_cancel: Some(0),
        };
        let mut tally = {
            let shared_state = fixture.projected.shared_state();
            let state = shared_state.read().unwrap();
            crate::space_backend::DeparturePageTally::new(&state, fixture.member)
        };
        crate::space_backend::tally_owned_departure_pages(
            &fixture.projected.reader(),
            fixture.member,
            &mut tally,
        )
        .await
        .unwrap();
        assert_eq!(
            tally.finish(&fixture.projected.shared_state().read().unwrap()),
            expected
        );
        break_history_before_marker(&fixture.admin, fixture.space).await;
        let before = database_snapshot(&fixture.pool, fixture.space).await;
        let directory = fixture.backend.read_directory(fixture.space).await.unwrap();
        assert_eq!(
            sorted_roles(directory.roles),
            sorted_roles(vec![
                (fixture.owner, Role::Owner),
                (fixture.member, Role::Member),
            ])
        );
        assert_eq!(
            directory.accounts.get("owner-subject"),
            Some(&fixture.owner)
        );
        assert_eq!(
            directory.accounts.get("member-subject"),
            Some(&fixture.member)
        );
        assert_eq!(
            fixture
                .backend
                .departure_impact(fixture.space, "member-subject")
                .await
                .unwrap(),
            expected
        );
        assert_eq!(
            fixture
                .backend
                .departure_impact(fixture.space, "missing-subject")
                .await
                .unwrap(),
            DepartureImpact::default()
        );
        assert_eq!(
            database_snapshot(&fixture.pool, fixture.space).await,
            before
        );

        let wrong_space = Id::new();
        let wrong = fixture.backend.read_directory(wrong_space).await.unwrap();
        assert!(wrong.roles.is_empty());
        assert!(wrong.accounts.is_empty());
        assert_eq!(
            fixture
                .backend
                .departure_impact(wrong_space, "member-subject")
                .await
                .unwrap(),
            DepartureImpact::default()
        );
        let wrong_account = Identity::open_postgres_read_only((*fixture.pool).clone(), wrong_space)
            .delegated_account(crate::seam::DELEGATED_ISSUER, "member-subject")
            .await
            .unwrap();
        assert!(
            wrong_account.is_none(),
            "a real Subject in another Space must not leak through Identity RLS"
        );
        let leaked_accounts: i64 = scoped_query(
            wrong_space,
            "SELECT count(*) FROM account_identities i \
             JOIN accounts a ON a.space_id = i.space_id AND a.id = i.account_id \
             WHERE i.space_id = $1 AND i.issuer = $2 AND i.subject = $3",
        )
        .bind(*fixture.space.as_uuid())
        .bind(crate::seam::DELEGATED_ISSUER)
        .bind("member-subject")
        .fetch_scalar_one(&fixture.pool)
        .await
        .unwrap();
        assert_eq!(leaked_accounts, 0, "RLS must hide another Space's Subject");
        let leaked: i64 = scoped_query(
            wrong_space,
            "SELECT count(*) FROM space_users WHERE space_id = $1",
        )
        .bind(*fixture.space.as_uuid())
        .fetch_scalar_one(&fixture.pool)
        .await
        .unwrap();
        assert_eq!(leaked, 0, "RLS must hide another Space's user rows");
        let leaked_pages: i64 = scoped_query(
            wrong_space,
            "SELECT count(*) FROM pages WHERE space_id = $1",
        )
        .bind(*fixture.space.as_uuid())
        .fetch_scalar_one(&fixture.pool)
        .await
        .unwrap();
        assert_eq!(leaked_pages, 0, "RLS must hide another Space's Pages");

        fixture.close().await;
    }
    #[tokio::test]
    async fn postgres_offline_directory_ignores_retired_markers_and_rejects_bad_rows() {
        let Some(fixture) = fixture().await else {
            return;
        };
        let original_roster = roster_rows(&fixture.pool, fixture.space).await;
        let last_seq = fixture.projected.seq().as_i64();
        let expected = sorted_roles(vec![
            (fixture.owner, Role::Owner),
            (fixture.member, Role::Member),
        ]);
        for case in [
            "missing",
            "stale",
            "ahead",
            "corrupt",
            "negative_cursor",
            "overflow_cursor",
            "manifest",
            "missing_manifest",
            "authority",
            "missing_authority",
            "malformed_authority",
            "negative_authority",
        ] {
            match case {
                "missing" => {
                    set_marker(&fixture.pool, fixture.space, "projection_seq", None).await;
                }
                "stale" | "ahead" | "corrupt" | "negative_cursor" | "overflow_cursor" => {
                    let value = match case {
                        "stale" => "0",
                        "ahead" => "999",
                        "negative_cursor" => "-1",
                        "overflow_cursor" => "9223372036854775808",
                        _ => "broken",
                    };
                    set_marker(&fixture.pool, fixture.space, "projection_seq", Some(value)).await;
                }
                "manifest" => {
                    set_marker(
                        &fixture.pool,
                        fixture.space,
                        "hot_state_manifest_version",
                        Some("31"),
                    )
                    .await;
                }
                "missing_manifest" => {
                    set_marker(
                        &fixture.pool,
                        fixture.space,
                        "hot_state_manifest_version",
                        None,
                    )
                    .await;
                }
                "authority" => {
                    set_marker(
                        &fixture.pool,
                        fixture.space,
                        "max_authority_kind_version",
                        Some("999"),
                    )
                    .await;
                }
                "missing_authority" => {
                    set_marker(
                        &fixture.pool,
                        fixture.space,
                        "max_authority_kind_version",
                        None,
                    )
                    .await;
                }
                "malformed_authority" => {
                    set_marker(
                        &fixture.pool,
                        fixture.space,
                        "max_authority_kind_version",
                        Some("broken"),
                    )
                    .await;
                }
                "negative_authority" => {
                    set_marker(
                        &fixture.pool,
                        fixture.space,
                        "max_authority_kind_version",
                        Some("-1"),
                    )
                    .await;
                }
                _ => unreachable!(),
            }
            let before = database_snapshot(&fixture.pool, fixture.space).await;
            let directory = fixture.backend.read_directory(fixture.space).await.unwrap();
            assert_eq!(sorted_roles(directory.roles), expected, "{case}");
            assert_eq!(
                database_snapshot(&fixture.pool, fixture.space).await,
                before,
                "{case}"
            );
            restore_markers(&fixture.pool, fixture.space, last_seq).await;
        }
        for case in [
            "bad_role",
            "bad_user_id",
            "updated_seq_ahead",
            "missing_user",
            "missing_settings",
            "bad_user_order",
            "extra_user_order",
            "duplicate_user_order",
        ] {
            match case {
                "bad_role" => {
                    scoped_query(
                        fixture.space,
                        "UPDATE space_users SET role = 'not-a-role' WHERE space_id = $1",
                    )
                    .bind(*fixture.space.as_uuid())
                    .execute(&fixture.pool)
                    .await
                    .unwrap();
                }
                "bad_user_id" => {
                    scoped_query(
                        fixture.space,
                        "UPDATE space_users SET user_id = 'not-a-uuid' \
                         WHERE space_id = $1 AND user_id = $2",
                    )
                    .bind(*fixture.space.as_uuid())
                    .bind(fixture.member.to_string())
                    .execute(&fixture.pool)
                    .await
                    .unwrap();
                }
                "updated_seq_ahead" => {
                    scoped_query(
                        fixture.space,
                        "UPDATE space_users SET updated_seq = $2 \
                         WHERE space_id = $1 AND user_id = $3",
                    )
                    .bind(*fixture.space.as_uuid())
                    .bind(last_seq + 1)
                    .bind(fixture.member.to_string())
                    .execute(&fixture.pool)
                    .await
                    .unwrap();
                }
                "missing_user" => {
                    scoped_query(
                        fixture.space,
                        "DELETE FROM space_users WHERE space_id = $1 AND user_id = $2",
                    )
                    .bind(*fixture.space.as_uuid())
                    .bind(fixture.member.to_string())
                    .execute(&fixture.pool)
                    .await
                    .unwrap();
                }
                "missing_settings" => {
                    scoped_query(
                        fixture.space,
                        "DELETE FROM space_settings WHERE space_id = $1",
                    )
                    .bind(*fixture.space.as_uuid())
                    .execute(&fixture.pool)
                    .await
                    .unwrap();
                }
                "bad_user_order" => {
                    scoped_query(
                        fixture.space,
                        "UPDATE space_settings SET user_order_json = '{' WHERE space_id = $1",
                    )
                    .bind(*fixture.space.as_uuid())
                    .execute(&fixture.pool)
                    .await
                    .unwrap();
                }
                "extra_user_order" => {
                    scoped_query(
                        fixture.space,
                        "UPDATE space_settings \
                         SET user_order_json = ((user_order_json::jsonb) || to_jsonb($2::text))::text \
                         WHERE space_id = $1",
                    )
                    .bind(*fixture.space.as_uuid())
                    .bind(Id::new().to_string())
                    .execute(&fixture.pool)
                    .await
                    .unwrap();
                }
                "duplicate_user_order" => {
                    scoped_query(
                        fixture.space,
                        "UPDATE space_settings \
                         SET user_order_json = ((user_order_json::jsonb) || \
                           jsonb_build_array((user_order_json::jsonb)->0))::text \
                         WHERE space_id = $1",
                    )
                    .bind(*fixture.space.as_uuid())
                    .execute(&fixture.pool)
                    .await
                    .unwrap();
                }
                _ => unreachable!(),
            }
            let before = database_snapshot(&fixture.pool, fixture.space).await;
            let error = fixture
                .backend
                .read_directory(fixture.space)
                .await
                .unwrap_err();
            assert!(
                matches!(error, SpaceBackendError::Store(_)),
                "{case}: unexpected error {error}"
            );
            assert_eq!(
                database_snapshot(&fixture.pool, fixture.space).await,
                before,
                "{case}"
            );
            restore_roster_rows(&fixture.pool, fixture.space, &original_roster).await;
            restore_markers(&fixture.pool, fixture.space, last_seq).await;
        }
        fixture.close().await;
    }

    #[tokio::test]
    async fn postgres_offline_directory_uses_canonical_roster_not_event_history() {
        let Some(fixture) = fixture().await else {
            return;
        };
        let initial_roster = roster_rows(&fixture.pool, fixture.space).await;
        let initial_seq = fixture.projected.seq();
        let transient = Id::new();
        fixture
            .projected
            .append(AppendRequest::new(
                Id::new(),
                "offline:roster-tail".to_owned(),
                vec![
                    joined(transient, "Transient", false),
                    EventDraft::new(
                        EventKind::UserUpdated,
                        Author::User(fixture.owner),
                        json!({"user":transient,"role":"admin"}),
                    ),
                    EventDraft::new(
                        EventKind::UserRemoved,
                        Author::User(transient),
                        json!({"user":transient,"owner":fixture.owner}),
                    ),
                    EventDraft::new(
                        EventKind::UserTransferred,
                        Author::User(fixture.owner),
                        json!({"to":fixture.member}),
                    ),
                    EventDraft::new(
                        EventKind::UserTransferred,
                        Author::User(fixture.member),
                        json!({"to":fixture.owner}),
                    ),
                    EventDraft::new(
                        EventKind::InvitationChanged,
                        Author::User(fixture.owner),
                        json!({}),
                    ),
                ],
            ))
            .await
            .unwrap();
        restore_roster_rows(&fixture.pool, fixture.space, &initial_roster).await;
        set_marker(
            &fixture.pool,
            fixture.space,
            "projection_seq",
            Some(&initial_seq.as_i64().to_string()),
        )
        .await;
        let original_history = break_history_before_marker(&fixture.admin, fixture.space).await;
        let before = database_snapshot(&fixture.pool, fixture.space).await;
        let directory = fixture.backend.read_directory(fixture.space).await.unwrap();
        assert_eq!(
            sorted_roles(directory.roles),
            sorted_roles(vec![
                (fixture.owner, Role::Owner),
                (fixture.member, Role::Member),
            ]),
            "offline directory reads the canonical roster at last_seq"
        );
        assert_eq!(
            database_snapshot(&fixture.pool, fixture.space).await,
            before
        );
        restore_history_event(&fixture.admin, fixture.space, original_history).await;

        let unknown_seq = fixture.projected.seq().as_i64() + 1;
        scoped_query(
            fixture.space,
            "INSERT INTO events \
             (space_id, seq, kind, class, version, at, author, acting, command, data) \
             VALUES ($1, $2, 'neha.future.authority', 'authority', 1, 0, '{}', NULL, NULL, '{}')",
        )
        .bind(*fixture.space.as_uuid())
        .bind(unknown_seq)
        .execute(&fixture.pool)
        .await
        .unwrap();
        scoped_query(
            fixture.space,
            "UPDATE space_cursors SET last_seq = $2 WHERE space_id = $1",
        )
        .bind(*fixture.space.as_uuid())
        .bind(unknown_seq)
        .execute(&fixture.pool)
        .await
        .unwrap();
        let before = database_snapshot(&fixture.pool, fixture.space).await;
        let directory = fixture.backend.read_directory(fixture.space).await.unwrap();
        assert_eq!(
            sorted_roles(directory.roles),
            sorted_roles(vec![
                (fixture.owner, Role::Owner),
                (fixture.member, Role::Member),
            ])
        );
        assert_eq!(
            database_snapshot(&fixture.pool, fixture.space).await,
            before
        );
        fixture.close().await;
    }
    #[tokio::test]
    async fn postgres_offline_departure_reads_v51_tables_and_falls_back_when_pre_contract_lagging()
    {
        let Some(fixture) = isolated_fixture().await else {
            return;
        };
        append_departure_corpus(&fixture).await;
        let expected = DepartureImpact {
            owned_bots: 2,
            shared_bots: 1,
            affected_other_automations: 1,
            shared_pages_to_archive: 3,
            private_pages_deleted: 1,
            groups_needing_successor: 1,
            open_tasks_to_cancel: Some(0),
        };
        // Break pre-marker history so any accidental fallback to full event
        // replay fails loudly instead of masking a direct-read regression.
        break_history_before_marker(&fixture.admin, fixture.space).await;

        assert_eq!(
            fixture
                .backend
                .departure_impact(fixture.space, "member-subject")
                .await
                .unwrap(),
            expected,
            "departure impact must read directly from canonical v51 tables"
        );
        fixture.close().await;
    }

    #[tokio::test]
    async fn postgres_offline_directory_reads_v52_tables_directly_without_replay() {
        let Some(fixture) = isolated_fixture().await else {
            return;
        };
        let last_seq = fixture.projected.seq();

        break_history_before_marker(&fixture.admin, fixture.space).await;
        let directory = fixture.backend.read_directory(fixture.space).await.unwrap();
        assert_eq!(
            sorted_roles(directory.roles),
            sorted_roles(vec![
                (fixture.owner, Role::Owner),
                (fixture.member, Role::Member),
            ])
        );
        assert_eq!(directory.roster_seq, Some(last_seq));
        assert_eq!(
            fixture
                .backend
                .roster_watermark(fixture.space)
                .await
                .unwrap(),
            Some(last_seq)
        );
        fixture.close().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn postgres_cold_reads_tolerate_concurrent_appends() {
        let Some(fixture) = fixture().await else {
            return;
        };
        append_departure_corpus(&fixture).await;
        let expected = DepartureImpact {
            owned_bots: 2,
            shared_bots: 1,
            affected_other_automations: 1,
            shared_pages_to_archive: 3,
            private_pages_deleted: 1,
            groups_needing_successor: 1,
            open_tasks_to_cancel: Some(0),
        };
        break_history_before_marker(&fixture.admin, fixture.space).await;
        let writer = {
            let projected = fixture.projected.clone();
            tokio::spawn(async move {
                for batch in 0..20 {
                    let drafts = (0..25)
                        .map(|index| {
                            let user = Id::new();
                            EventDraft::new(
                                EventKind::UserJoined,
                                Author::User(user),
                                serde_json::json!({
                                    "display_name":format!("Cold {batch}-{index}"),
                                    "is_admin":false,
                                }),
                            )
                        })
                        .collect();
                    projected
                        .append(AppendRequest::new(
                            Id::new(),
                            format!("cold-read:batch:{batch}"),
                            drafts,
                        ))
                        .await
                        .unwrap();
                }
            })
        };
        for _ in 0..100 {
            let directory = fixture.backend.read_directory(fixture.space).await.unwrap();
            assert!(
                directory
                    .roles
                    .iter()
                    .any(|(id, role)| *id == fixture.owner && *role == Role::Owner),
                "every concurrent directory must include the Owner"
            );
            let count = directory.roles.len();
            assert!(
                (2..=502).contains(&count) && (count - 2) % 25 == 0,
                "directory size {count} is not a committed batch boundary"
            );
            assert_eq!(
                directory.accounts.get("member-subject"),
                Some(&fixture.member)
            );
            assert_eq!(
                fixture
                    .backend
                    .departure_impact(fixture.space, "member-subject")
                    .await
                    .unwrap(),
                expected
            );
        }
        writer.await.unwrap();
        let directory = fixture.backend.read_directory(fixture.space).await.unwrap();
        assert_eq!(directory.roles.len(), 502);
        fixture.close().await;
    }

    #[tokio::test]
    async fn postgres_roster_watermark_tracks_certified_roster_changes_and_ignores_retired_markers()
    {
        let Some(fixture) = fixture().await else {
            return;
        };
        let initial_seq = fixture.projected.seq();
        assert_eq!(
            fixture
                .backend
                .roster_watermark(fixture.space)
                .await
                .unwrap(),
            Some(initial_seq)
        );
        // Roster role update advances watermark to the role event's seq.
        fixture
            .projected
            .append(AppendRequest::new(
                Id::new(),
                "watermark:role-update".to_owned(),
                vec![EventDraft::new(
                    EventKind::UserUpdated,
                    Author::User(fixture.owner),
                    json!({"user": fixture.member, "role": "admin"}),
                )],
            ))
            .await
            .unwrap();
        let updated_seq = fixture.projected.seq();
        assert!(updated_seq > initial_seq);
        assert_eq!(
            fixture
                .backend
                .roster_watermark(fixture.space)
                .await
                .unwrap(),
            Some(updated_seq)
        );
        let dir = fixture.backend.read_directory(fixture.space).await.unwrap();
        assert_eq!(dir.roster_seq, Some(updated_seq));

        // The retired marker is not consulted: canonical rows still certify the
        // watermark at the record cursor.
        set_marker(&fixture.pool, fixture.space, "projection_seq", None).await;
        assert_eq!(
            fixture
                .backend
                .roster_watermark(fixture.space)
                .await
                .unwrap(),
            Some(updated_seq)
        );
        restore_markers(&fixture.pool, fixture.space, updated_seq.as_i64()).await;
        fixture.close().await;
    }

    #[tokio::test]
    async fn postgres_roster_watermarks_batches_multiple_spaces_under_forced_rls() {
        let Some(fixture) = fixture().await else {
            return;
        };
        let space_a = fixture.space;
        let seq_a = fixture.projected.seq();

        // Create a second Space in the same schema with a higher roster sequence.
        let space_b = Id::new();
        let record_b = Arc::new(
            Store::open_postgres((*fixture.pool).clone(), space_b)
                .await
                .unwrap(),
        );
        let projected_b = record_b.open_projected().await.unwrap();
        let owner_b = Id::new();
        let member_b = Id::new();
        projected_b
            .append(AppendRequest::new(
                Id::new(),
                "batch:b:join".to_owned(),
                vec![
                    joined(owner_b, "Owner B", true),
                    joined(member_b, "Member B", false),
                ],
            ))
            .await
            .unwrap();
        projected_b
            .append(AppendRequest::new(
                Id::new(),
                "batch:b:promote".to_owned(),
                vec![EventDraft::new(
                    EventKind::UserUpdated,
                    Author::User(owner_b),
                    json!({"user": member_b, "role": "admin"}),
                )],
            ))
            .await
            .unwrap();
        let seq_b = projected_b.seq();
        assert!(seq_b > seq_a);

        let missing_space = Id::new();
        assert!(
            fixture
                .backend
                .roster_watermarks(&[])
                .await
                .unwrap()
                .is_empty()
        );
        let batch = fixture
            .backend
            .roster_watermarks(&[space_a, space_b, missing_space, space_a])
            .await
            .unwrap();
        assert_eq!(batch.len(), 2);
        assert_eq!(batch.get(&space_a), Some(&seq_a));
        assert_eq!(batch.get(&space_b), Some(&seq_b));
        assert!(!batch.contains_key(&missing_space));

        // Retired markers are ignored; canonical rows keep both Spaces readable
        // under RLS isolation.
        set_marker(&fixture.pool, space_a, "projection_seq", None).await;
        let both = fixture
            .backend
            .roster_watermarks(&[space_a, space_b])
            .await
            .unwrap();
        assert_eq!(both.len(), 2);
        assert_eq!(both.get(&space_a), Some(&seq_a));
        assert_eq!(both.get(&space_b), Some(&seq_b));

        drop(projected_b);
        Arc::try_unwrap(record_b)
            .ok()
            .expect("second record unshared")
            .close()
            .await
            .unwrap();
        fixture.close().await;
    }

    #[tokio::test]
    async fn postgres_cold_provision_uses_the_space_compute_pool() {
        let Some(url) = neha_record_sql::postgres::test_database_url() else {
            eprintln!("skipping PostgreSQL cold provision test: NEHA_TEST_DATABASE_URL is not set");
            return;
        };
        let (pool, schema) = neha_record_sql::postgres::test_pool_shared_space(&url)
            .await
            .unwrap();
        let admin = neha_record_sql::postgres::test_admin_pool(&url, &schema)
            .await
            .unwrap();
        let control_pool = neha_record_sql::postgres::control_pool_from(&pool)
            .await
            .unwrap();
        let backend = PgSpaceBackend::new((*pool).clone(), control_pool);
        let space = Id::new();
        let compute_pool = format!("pool-{}", &space.to_string()[..8]);
        // The Host process's own `NEHA_COMPUTE_POOL` is not installed here; the
        // explicit Space pool is the only source the temporary node may use.
        let (reached, resume) = super::cold_provision_pause::install(space);
        let task = tokio::spawn({
            let backend = backend.clone();
            let compute_pool = compute_pool.clone();
            async move {
                backend
                    .provision_cold(space, "owner-subject", "Owner", &compute_pool)
                    .await
            }
        });
        tokio::time::timeout(std::time::Duration::from_secs(5), reached.notified())
            .await
            .expect("cold provision reaches the pause before failing");
        let temporary: (String, Option<String>) = sqlx::query_as(
            "SELECT n.compute_pool, l.owner_pod_id::text FROM cluster_nodes n \
             JOIN space_leases l ON l.owner_pod_id = n.pod_id \
             WHERE l.space_id = $1",
        )
        .bind(*space.as_uuid())
        .fetch_one(&admin)
        .await
        .unwrap();
        assert_eq!(
            temporary.0, compute_pool,
            "the temporary cold-start node must belong to the Space's pool"
        );
        assert!(
            temporary.1.is_some(),
            "the temporary cold-start node owns the Space lease"
        );

        resume.notify_one();
        tokio::time::timeout(std::time::Duration::from_secs(5), task)
            .await
            .expect("cold provision finishes after resume")
            .expect("cold provision task")
            .expect("cold provision result");
        let remaining: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM cluster_nodes WHERE compute_pool = $1")
                .bind(&compute_pool)
                .fetch_one(&admin)
                .await
                .unwrap();
        assert_eq!(
            remaining, 0,
            "the temporary node must not outlive cold provisioning"
        );
        admin.close().await;
    }

    #[tokio::test]
    async fn postgres_cold_provision_refuses_an_invalid_compute_pool() {
        let Some(url) = neha_record_sql::postgres::test_database_url() else {
            eprintln!(
                "skipping PostgreSQL invalid cold pool test: NEHA_TEST_DATABASE_URL is not set"
            );
            return;
        };
        let (pool, schema) = neha_record_sql::postgres::test_pool(&url).await.unwrap();
        let control_pool = neha_record_sql::postgres::control_pool_from(&pool)
            .await
            .unwrap();
        let backend = PgSpaceBackend::new((*pool).clone(), control_pool);
        for invalid in ["", "Pool_B", "-a", "a_b", &"a".repeat(33)] {
            let error = backend
                .provision_cold(Id::new(), "owner-subject", "Owner", invalid)
                .await
                .unwrap_err();
            assert!(
                matches!(&error, SpaceBackendError::Store(message) if message.starts_with("record is corrupt:")),
                "{invalid:?}: {error}"
            );
        }
        let nodes: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM cluster_nodes")
            .fetch_one(&*pool)
            .await
            .unwrap();
        assert_eq!(
            nodes, 0,
            "an invalid compute pool is refused before any node is registered"
        );
        pool.close().await;
        neha_record_sql::postgres::drop_test_schema(&url, &schema)
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn postgres_departure_pages_stream_per_batch_for_large_owner_page_sets() {
        let Some(fixture) = fixture().await else {
            return;
        };
        let batch = neha_record::store::read::READ_BATCH_ROWS;
        let private_pages = batch * 2 + 2;
        let shared_pages = batch / 2 + 3;
        let total_pages = private_pages + shared_pages;
        let computer = Id::new();
        let bot = Id::new();
        let chat = Id::new();
        let mut drafts = vec![
            EventDraft::new(
                EventKind::ComputerCreated,
                Author::User(fixture.member),
                json!({
                    "computer": computer,
                    "owner": fixture.member,
                    "kind": "hosted",
                    "workspace": "/tmp/large-departure-pages",
                }),
            ),
            EventDraft::new(
                EventKind::BotCreated,
                Author::User(fixture.member),
                json!({
                    "bot": bot,
                    "owner": fixture.member,
                    "name": "Large Pages Bot",
                    "computer": computer,
                    "chat": chat,
                }),
            ),
            EventDraft::new(
                EventKind::ChatCreated,
                Author::User(fixture.member),
                json!({"chat": chat, "owner": fixture.member, "bot": bot}),
            ),
        ];
        for index in 0..total_pages {
            let page = Id::new();
            drafts.push(
                EventDraft::new(
                    EventKind::PageCreated,
                    Author::Bot(bot),
                    json!({
                        "page": page,
                        "owner": fixture.member,
                        "bot": bot,
                        "source_chat": chat,
                        "title": format!("Page {index}"),
                    }),
                )
                .acting(fixture.member),
            );
            if index < shared_pages {
                drafts.push(EventDraft::new(
                    EventKind::PageAccessChanged,
                    Author::User(fixture.member),
                    json!({
                        "page": page,
                        "previous": {"kind": "owner_only"},
                        "access": {"kind": "space"},
                    }),
                ));
            }
        }
        for (index, chunk) in drafts.chunks(200).enumerate() {
            fixture
                .projected
                .append(AppendRequest::new(
                    Id::new(),
                    format!("large-departure-pages:{index}"),
                    chunk.to_vec(),
                ))
                .await
                .unwrap();
        }

        // The reader streams Pages in keyset windows through a callback and
        // never retains them on the non-Page departure rows.
        let mut departure = neha_record_sql::offline::PostgresDepartureReader::open(
            &fixture.pool,
            fixture.space,
            fixture.member,
        )
        .await
        .unwrap();
        let mut batch_sizes = Vec::new();
        let mut total = 0usize;
        departure
            .read_pages(|pages| {
                batch_sizes.push(pages.len());
                total += pages.len();
            })
            .await
            .unwrap();
        departure.finish().await.unwrap();
        assert_eq!(total, total_pages);
        assert_eq!(
            batch_sizes,
            vec![batch, batch, total_pages - 2 * batch],
            "owner Pages must stream one READ_BATCH_ROWS window per callback"
        );
        assert!(
            batch_sizes.iter().all(|len| *len <= batch),
            "each batch stays bounded: {batch_sizes:?}"
        );

        let impact = fixture
            .backend
            .departure_impact(fixture.space, "member-subject")
            .await
            .unwrap();
        assert_eq!(impact.private_pages_deleted, private_pages);
        assert_eq!(impact.shared_pages_to_archive, shared_pages);
        fixture.close().await;
    }

    #[tokio::test]
    async fn postgres_landing_title_reads_canonical_board_and_group_names() {
        let Some(fixture) = fixture().await else {
            return;
        };
        let board = Id::new();
        let archived_board = Id::new();
        let group = Id::new();
        fixture
            .projected
            .append(AppendRequest::new(
                Id::new(),
                "landing-title".to_owned(),
                vec![
                    EventDraft::new(
                        EventKind::BoardCreated,
                        Author::User(fixture.owner),
                        json!({
                            "board": board,
                            "owner": fixture.owner,
                            "name": "Roadmap",
                            "standalone": true,
                            "claimants": [],
                            "tags": [],
                        }),
                    ),
                    EventDraft::new(
                        EventKind::BoardCreated,
                        Author::User(fixture.owner),
                        json!({
                            "board": archived_board,
                            "owner": fixture.owner,
                            "name": "Archive",
                            "standalone": true,
                            "claimants": [],
                            "tags": [],
                        }),
                    ),
                    EventDraft::new(
                        EventKind::BoardArchived,
                        Author::User(fixture.owner),
                        json!({"board": archived_board, "archived": true}),
                    ),
                    EventDraft::new(
                        EventKind::GroupCreated,
                        Author::User(fixture.owner),
                        json!({"group": group, "owner": fixture.owner, "name": "Research"}),
                    ),
                ],
            ))
            .await
            .unwrap();
        assert_eq!(
            fixture
                .backend
                .landing_title(fixture.space, "board", board)
                .await
                .unwrap(),
            Some("Roadmap".to_owned())
        );
        assert_eq!(
            fixture
                .backend
                .landing_title(fixture.space, "board", archived_board)
                .await
                .unwrap(),
            None,
            "an archived Board is not a readable landing target"
        );
        assert_eq!(
            fixture
                .backend
                .landing_title(fixture.space, "group", group)
                .await
                .unwrap(),
            Some("Research".to_owned())
        );
        assert_eq!(
            fixture
                .backend
                .landing_title(fixture.space, "board", Id::new())
                .await
                .unwrap(),
            None
        );
        fixture.close().await;
    }
}
