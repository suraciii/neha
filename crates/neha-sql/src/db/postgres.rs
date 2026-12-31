//! PostgreSQL-only leaf primitives for [`super`].
//!
//! Every item here depends on `sqlx::Postgres` or a PostgreSQL connection
//! type, so the file is compiled behind the single `postgres` gate in
//! [`super`]. The dialect-aware query builder and the shared row, executor,
//! read, and transaction enums stay available to default builds.

use neha::id::Id;
use tokio::sync::OwnedSemaphorePermit;
use uuid::Uuid;

pub use sqlx::postgres::{PgConnection, PgPool};

use super::{DbExec, DbRead, DbTx, DbVal, LockKey, Sql};

/// A single-Space PostgreSQL transaction that acquires the per-Space fairness
/// semaphore, verifies the fencing lease (for writes), and runs
/// `SELECT set_config('neha.space_id', $1, true)` once at `begin`.
pub struct ScopedPgTx {
    tx: sqlx::Transaction<'static, sqlx::Postgres>,
    space_id: Uuid,
    _permit: Option<OwnedSemaphorePermit>,
}

impl ScopedPgTx {
    /// Opens a read-only Space-scoped PostgreSQL transaction with RLS active.
    ///
    /// `BEGIN READ ONLY` runs before `set_config` so the database engine itself
    /// rejects any write attempted through this transaction.
    pub async fn begin_read(pool: &PgPool, space_id: Id) -> Result<Self, sqlx::Error> {
        let permit = crate::postgres::space_semaphore(space_id)
            .acquire_owned()
            .await
            .map_err(|_| sqlx::Error::PoolClosed)?;
        let mut tx = pool
            .begin_with(sqlx::AssertSqlSafe("BEGIN READ ONLY"))
            .await?;
        let uuid = *space_id.as_uuid();
        set_space_config(&mut tx, uuid).await?;
        Ok(Self {
            tx,
            space_id: uuid,
            _permit: Some(permit),
        })
    }

    /// Opens a `REPEATABLE READ READ ONLY` Space-scoped PostgreSQL snapshot
    /// transaction. `SET TRANSACTION` runs before `set_config` because
    /// PostgreSQL requires isolation level setup before the first statement.
    pub async fn begin_repeatable_read(pool: &PgPool, space_id: Id) -> Result<Self, sqlx::Error> {
        let permit = crate::postgres::space_semaphore(space_id)
            .acquire_owned()
            .await
            .map_err(|_| sqlx::Error::PoolClosed)?;
        let mut tx = pool.begin().await?;
        sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
            .execute(&mut *tx)
            .await?;
        let uuid = *space_id.as_uuid();
        set_space_config(&mut tx, uuid).await?;
        Ok(Self {
            tx,
            space_id: uuid,
            _permit: Some(permit),
        })
    }

    /// Opens an unfenced Space-scoped PostgreSQL read-write transaction (used
    /// for offline/channel maintenance that does not hold a Space writer lease).
    pub async fn begin_space_tx(pool: &PgPool, space_id: Id) -> Result<Self, sqlx::Error> {
        let permit = crate::postgres::space_semaphore(space_id)
            .acquire_owned()
            .await
            .map_err(|_| sqlx::Error::PoolClosed)?;
        let mut tx = pool.begin().await?;
        let uuid = *space_id.as_uuid();
        set_space_config(&mut tx, uuid).await?;
        Ok(Self {
            tx,
            space_id: uuid,
            _permit: Some(permit),
        })
    }

    /// Opens a Space-scoped control-pool transaction without acquiring the
    /// per-Space business fairness semaphore (used for lease/fencing checks).
    pub async fn begin_control(control_pool: &PgPool, space_id: Id) -> Result<Self, sqlx::Error> {
        let mut tx = control_pool.begin().await?;
        let uuid = *space_id.as_uuid();
        set_space_config(&mut tx, uuid).await?;
        Ok(Self {
            tx,
            space_id: uuid,
            _permit: None,
        })
    }

    /// Builds a Space-scoped transaction from already-acquired parts.
    ///
    /// Callers that enforce fencing leases (the Space lease in `neha-space`)
    /// keep that check outside this crate and hand the begun transaction, its
    /// Space UUID, and the optional fairness permit to this constructor. A
    /// `Some` permit keeps the per-Space fairness capacity held until the
    /// transaction commits, rolls back, or is dropped.
    pub fn from_parts(
        tx: sqlx::Transaction<'static, sqlx::Postgres>,
        space_id: Uuid,
        permit: Option<OwnedSemaphorePermit>,
    ) -> Self {
        Self {
            tx,
            space_id,
            _permit: permit,
        }
    }

    /// Returns the Space this transaction is scoped to.
    pub fn space_id(&self) -> Id {
        Id::from_uuid(self.space_id).expect("ScopedPgTx space ids come from Id")
    }

    /// Returns a Space-scoped [`DbExec`] borrowing this transaction.
    pub fn exec(&mut self) -> DbExec<'_> {
        DbExec::Postgres {
            conn: &mut self.tx,
            space_id: Some(self.space_id),
        }
    }

    /// Borrows the underlying PostgreSQL connection for dialect-specific SQL.
    pub fn conn_mut(&mut self) -> &mut PgConnection {
        &mut self.tx
    }

    /// Commits the transaction.
    pub async fn commit(self) -> Result<(), sqlx::Error> {
        self.tx.commit().await
    }

    /// Rolls back the transaction.
    pub async fn rollback(self) -> Result<(), sqlx::Error> {
        self.tx.rollback().await
    }
}

impl DbRead {
    /// Acquires an unscoped PostgreSQL read connection.
    pub async fn acquire_postgres(pool: &PgPool) -> Result<Self, sqlx::Error> {
        Ok(Self::Postgres(pool.acquire().await?))
    }

    /// Opens a read-only Space-scoped PostgreSQL read transaction.
    pub async fn begin_space_postgres(pool: &PgPool, space_id: Id) -> Result<Self, sqlx::Error> {
        Ok(Self::ScopedPostgres(
            ScopedPgTx::begin_read(pool, space_id).await?,
        ))
    }
}

impl DbTx {
    /// Starts an unscoped PostgreSQL transaction (for Control Plane tables).
    pub async fn begin_postgres(pool: &PgPool) -> Result<Self, sqlx::Error> {
        Ok(Self::Postgres(pool.begin().await?))
    }

    /// Starts an unscoped `REPEATABLE READ READ ONLY` PostgreSQL snapshot
    /// transaction (for multi-query Control Plane read aggregates).
    pub async fn begin_postgres_repeatable_read(pool: &PgPool) -> Result<Self, sqlx::Error> {
        let mut tx = pool.begin().await?;
        sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
            .execute(&mut *tx)
            .await?;
        Ok(Self::Postgres(tx))
    }

    /// Starts an unfenced Space-scoped PostgreSQL transaction.
    pub async fn begin_space_tx(pool: &PgPool, space_id: Id) -> Result<Self, sqlx::Error> {
        Ok(Self::ScopedPostgres(
            ScopedPgTx::begin_space_tx(pool, space_id).await?,
        ))
    }
}

/// Sets the transaction-local `neha.space_id` GUC that forced row-level
/// security policies read on PostgreSQL.
///
/// Callers assembling a scoped transaction outside this crate (for example a
/// fenced lease-checked transaction) use this so the RLS session parameter is
/// set exactly once at transaction start.
pub async fn set_space_config(conn: &mut PgConnection, space_id: Uuid) -> Result<(), sqlx::Error> {
    // The transaction-local statement_timeout replaces the removed startup
    // `options=-c statement_timeout` parameter (PgBouncer transaction pooling
    // rejects startup options); it is set in the same round trip as the RLS
    // Space id.
    let statement_timeout = crate::postgres::SPACE_STATEMENT_TIMEOUT_MS.to_string();
    sqlx::query(
        "SELECT set_config('neha.space_id', $1, true), \
         set_config('statement_timeout', $2, true)",
    )
    .bind(space_id.to_string())
    .bind(statement_timeout)
    .execute(conn)
    .await?;
    Ok(())
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
enum PgLockBind<'a> {
    Key1(i64),
    Key2Schema(i32),
    Key2SchemaPool(i32, &'a str),
    Key2Hash(i32, &'a str),
    HashText(String),
    HashTextExtended(&'a str),
    HostCapacity,
}

fn pg_lock_bind(key: LockKey<'_>) -> PgLockBind<'_> {
    use crate::advisory_locks as locks;

    match key {
        LockKey::HostDeviceLogin => PgLockBind::Key1(locks::HOST_DEVICE_LOGIN_LOCK),
        LockKey::HostOperatorClaim => PgLockBind::Key2Schema(locks::HOST_OPERATOR_CLAIM_LOCK),
        LockKey::HostMaintenance => PgLockBind::Key2Schema(locks::HOST_MAINTENANCE_LOCK),
        LockKey::HostPoolMaintenance(pool) => {
            PgLockBind::Key2SchemaPool(locks::HOST_MAINTENANCE_LOCK, pool)
        }
        LockKey::PushRelayMaintenance => PgLockBind::Key2Schema(locks::PUSH_RELAY_MAINTENANCE_LOCK),
        LockKey::HostSpaceTransfer(space_id) => {
            PgLockBind::Key2Hash(locks::SPACE_TRANSFER_LOCK, space_id)
        }
        LockKey::SpaceOwnerCreate(space_id) => {
            PgLockBind::Key2Hash(locks::SPACE_FIRST_OWNER_LOCK, space_id)
        }
        LockKey::SpacePairing(space_id) => PgLockBind::HashText(format!("neha:pairing:{space_id}")),
        LockKey::HostEmail(email) => PgLockBind::HashTextExtended(email),
        LockKey::HostCapacity => PgLockBind::HostCapacity,
        LockKey::HostSpaceDirectory(space_id) => PgLockBind::HashTextExtended(space_id),
        LockKey::HostPlugins => PgLockBind::Key1(locks::HOST_PLUGINS_LOCK),
        LockKey::HostPushRelayGc => PgLockBind::Key2Schema(locks::PUSH_RELAY_GC_LOCK),
    }
}

pub(super) async fn lock_pg(conn: &mut PgConnection, key: LockKey<'_>) -> Result<(), sqlx::Error> {
    match pg_lock_bind(key) {
        PgLockBind::Key1(id) => {
            sqlx::query("SELECT pg_advisory_xact_lock($1)")
                .bind(id)
                .execute(conn)
                .await?;
        }
        PgLockBind::Key2Schema(id) => {
            sqlx::query(
                "SELECT pg_advisory_xact_lock($1, hashtext(COALESCE(current_schema(), '')))",
            )
            .bind(id)
            .execute(conn)
            .await?;
        }
        PgLockBind::Key2SchemaPool(id, pool) => {
            sqlx::query(
                "SELECT pg_advisory_xact_lock($1, hashtext(COALESCE(current_schema(), '') || ':' || $2))",
            )
            .bind(id)
            .bind(pool)
            .execute(conn)
            .await?;
        }
        PgLockBind::Key2Hash(id, value) => {
            sqlx::query("SELECT pg_advisory_xact_lock($1, hashtext($2))")
                .bind(id)
                .bind(value)
                .execute(conn)
                .await?;
        }
        PgLockBind::HashText(value) => {
            sqlx::query("SELECT pg_advisory_xact_lock(hashtext($1))")
                .bind(value)
                .execute(conn)
                .await?;
        }
        PgLockBind::HashTextExtended(value) => {
            sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
                .bind(value)
                .execute(conn)
                .await?;
        }
        PgLockBind::HostCapacity => {
            sqlx::query("SELECT pg_advisory_xact_lock(hashtext('neha:host-capacity'))")
                .execute(conn)
                .await?;
        }
    }
    Ok(())
}

pub(super) async fn try_lock_pg(
    conn: &mut PgConnection,
    key: LockKey<'_>,
) -> Result<bool, sqlx::Error> {
    match pg_lock_bind(key) {
        PgLockBind::Key1(id) => {
            sqlx::query_scalar("SELECT pg_try_advisory_xact_lock($1)")
                .bind(id)
                .fetch_one(conn)
                .await
        }
        PgLockBind::Key2Schema(id) => {
            sqlx::query_scalar(
                "SELECT pg_try_advisory_xact_lock($1, hashtext(COALESCE(current_schema(), '')))",
            )
            .bind(id)
            .fetch_one(conn)
            .await
        }
        PgLockBind::Key2SchemaPool(id, pool) => {
            sqlx::query_scalar(
                "SELECT pg_try_advisory_xact_lock($1, hashtext(COALESCE(current_schema(), '') || ':' || $2))",
            )
            .bind(id)
            .bind(pool)
            .fetch_one(conn)
            .await
        }
        PgLockBind::Key2Hash(id, value) => {
            sqlx::query_scalar("SELECT pg_try_advisory_xact_lock($1, hashtext($2))")
                .bind(id)
                .bind(value)
                .fetch_one(conn)
                .await
        }
        PgLockBind::HashText(value) => {
            sqlx::query_scalar("SELECT pg_try_advisory_xact_lock(hashtext($1))")
                .bind(value)
                .fetch_one(conn)
                .await
        }
        PgLockBind::HashTextExtended(value) => {
            sqlx::query_scalar("SELECT pg_try_advisory_xact_lock(hashtextextended($1, 0))")
                .bind(value)
                .fetch_one(conn)
                .await
        }
        PgLockBind::HostCapacity => {
            sqlx::query_scalar("SELECT pg_try_advisory_xact_lock(hashtext('neha:host-capacity'))")
                .fetch_one(conn)
                .await
        }
    }
}

pub(super) fn build_pg_query<'q>(
    sql: &'q Sql<'q>,
) -> sqlx::query::Query<'q, sqlx::Postgres, sqlx::postgres::PgArguments> {
    let mut query = sqlx::query(sqlx::AssertSqlSafe(sql.sql.as_str())).persistent(sql.persistent);
    for value in &sql.values {
        query = match value {
            DbVal::Text(v) => query.bind(*v),
            DbVal::OwnedText(v) => query.bind(v.as_deref()),
            DbVal::Bytes(v) => query.bind(*v),
            DbVal::OwnedBytes(v) => query.bind(v.as_deref()),
            DbVal::I64(v) => query.bind(*v),
            DbVal::I32(v) => query.bind(*v),
            DbVal::Bool(v) => query.bind(*v),
            DbVal::F64(v) => query.bind(*v),
            DbVal::Uuid(v) => query.bind(*v),
            DbVal::TextArray(v) => query.bind(v.as_slice()),
            DbVal::I32Array(v) => query.bind(v.as_slice()),
            DbVal::I64Array(v) => query.bind(v.as_slice()),
        };
    }
    query
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn postgres_lock_keys_are_distinct() {
        use std::collections::BTreeSet;

        let all = [
            LockKey::HostDeviceLogin,
            LockKey::HostOperatorClaim,
            LockKey::HostMaintenance,
            LockKey::HostPoolMaintenance("sample"),
            LockKey::PushRelayMaintenance,
            LockKey::HostSpaceTransfer("sample"),
            LockKey::SpaceOwnerCreate("sample"),
            LockKey::SpacePairing("sample"),
            LockKey::HostEmail("sample"),
            LockKey::HostCapacity,
            LockKey::HostSpaceDirectory("sample"),
            LockKey::HostPlugins,
            LockKey::HostPushRelayGc,
        ];
        // Exhaustiveness anchor: adding a new LockKey variant fails to compile
        // until it is also included in `all` above.
        for key in &all {
            match key {
                LockKey::HostDeviceLogin
                | LockKey::HostOperatorClaim
                | LockKey::HostMaintenance
                | LockKey::HostPoolMaintenance(_)
                | LockKey::PushRelayMaintenance
                | LockKey::HostSpaceTransfer(_)
                | LockKey::SpaceOwnerCreate(_)
                | LockKey::SpacePairing(_)
                | LockKey::HostEmail(_)
                | LockKey::HostCapacity
                | LockKey::HostSpaceDirectory(_)
                | LockKey::HostPlugins
                | LockKey::HostPushRelayGc => {}
            }
        }
        let mut seen = BTreeSet::new();
        for key in all {
            let sig = pg_lock_bind(key);
            // Note: HostEmail and HostSpaceDirectory share `hashtextextended($1, 0)`
            // over disjoint key domains (emails vs UUID space ids); every static
            // numeric/namespace key must be strictly unique.
            if matches!(key, LockKey::HostSpaceDirectory(_)) {
                continue;
            }
            assert!(
                seen.insert(sig.clone()),
                "duplicate PostgreSQL advisory lock key for {key:?}: {sig:?}"
            );
        }
    }
}
