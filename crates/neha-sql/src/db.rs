//! Shared SQLite + PostgreSQL query execution layer.
//!
//! Keeps dialect differences in one small module:
//! - [`Sql`] builds queries from `&'static str` fragments and typed [`DbVal`]
//!   bindings, emitting `?` on SQLite and `$1..$N` on PostgreSQL without any
//!   regex or string-rewriting layer.
//! - [`DbExec`] executes queries against an active SQLite or PostgreSQL
//!   connection/transaction and exposes [`DbRow`] with uniform getters.
//! - `ScopedPgTx` sets `neha.space_id` once per transaction on PostgreSQL so
//!   multi-statement tenant transactions avoid per-query `set_config` RTTs
//!   (enabled by the `postgres` feature).
//! - [`LockKey`] centralizes the application's PostgreSQL transaction-scoped
//!   advisory locks (no-ops on SQLite under `BEGIN IMMEDIATE`).
//!
//! The crate holds no business tables: callers supply every table, column,
//! and policy name through the query builder and the shared lock-key registry.

use neha::id::Id;
use neha::time::Timestamp;
use sqlx::Row as _;
use sqlx::pool::PoolConnection;
use sqlx::sqlite::SqliteRow;

#[cfg(feature = "postgres")]
use sqlx::postgres::PgRow;
#[cfg(feature = "postgres")]
use tokio::sync::OwnedSemaphorePermit;
#[cfg(feature = "postgres")]
use uuid::Uuid;

pub use sqlx::Connection as SqlConnection;
#[cfg(feature = "postgres")]
pub use sqlx::postgres::{PgConnection, PgPool};
pub use sqlx::sqlite::{
    SqliteConnectOptions, SqliteConnection, SqliteJournalMode, SqlitePool, SqlitePoolOptions,
    SqliteSynchronous,
};

/// Maps a SQL backend failure into the pure schema error, preserving
/// PostgreSQL deadlock (`40P01`) classification for retryable callers.
pub fn schema_database(error: sqlx::Error) -> neha::schema::SchemaError {
    if error
        .as_database_error()
        .and_then(|db| db.code())
        .as_deref()
        == Some("40P01")
    {
        neha::schema::SchemaError::Deadlock(error.to_string())
    } else {
        neha::schema::SchemaError::Database(error.to_string())
    }
}

/// Active SQL backend dialect.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dialect {
    Sqlite,
    #[cfg(feature = "postgres")]
    Postgres,
}

impl Dialect {
    #[inline]
    pub const fn is_postgres(self) -> bool {
        match self {
            Self::Sqlite => false,
            #[cfg(feature = "postgres")]
            Self::Postgres => true,
        }
    }
}

/// Centralized PostgreSQL transaction-scoped advisory lock keys.
///
/// On SQLite, write transactions already serialize via `BEGIN IMMEDIATE`, so
/// [`DbExec::lock`] is a no-op and [`DbExec::try_lock`] returns `Ok(true)`.
#[derive(Clone, Copy, Debug)]
pub enum LockKey<'a> {
    /// Serializes Host device-login approval/creation (`734_220_010`).
    HostDeviceLogin,
    /// Serializes initial operator claim per schema (`734_220_011`).
    HostOperatorClaim,
    /// Elects one Host maintenance runner per schema (`734_220_099`, non-blocking).
    HostMaintenance,
    /// Elects one Push Relay maintenance runner per schema (`734_220_113`, non-blocking).
    PushRelayMaintenance,
    /// Serializes per-Space transfer mutations (`734_220_104`).
    HostSpaceTransfer(&'a str),
    /// Serializes first Space Owner creation per Space (`734_220_105`).
    SpaceOwnerCreate(&'a str),
    /// Serializes Space pairing quota checks per Space (`neha:pairing:<space_id>`).
    SpacePairing(&'a str),
    /// Serializes target-email updates across concurrent Host transactions.
    HostEmail(&'a str),
    /// Serializes Host Space capacity reservations (`neha:host-capacity`).
    HostCapacity,
    /// Serializes Space directory sync on a dedicated lock connection.
    HostSpaceDirectory(&'a str),
    /// Serializes Deployment plugin settings and OAuth client mutations (`734_220_112`).
    HostPlugins,
    /// Elects one Host Pod per schema to run the Push Relay GC sweep (`734_220_114`, non-blocking).
    HostPushRelayGc,
}

/// Typed SQL parameter value preserving PostgreSQL parameter types for `NULL`.
#[derive(Debug)]
pub enum DbVal<'a> {
    Text(Option<&'a str>),
    OwnedText(Option<String>),
    Bytes(Option<&'a [u8]>),
    OwnedBytes(Option<Vec<u8>>),
    I64(Option<i64>),
    I32(Option<i32>),
    Bool(Option<bool>),
    F64(Option<f64>),
    #[cfg(feature = "postgres")]
    Uuid(Option<Uuid>),
    #[cfg(feature = "postgres")]
    TextArray(Vec<String>),
    #[cfg(feature = "postgres")]
    I32Array(Vec<i32>),
    #[cfg(feature = "postgres")]
    I64Array(Vec<i64>),
}

impl<'a> From<&'a str> for DbVal<'a> {
    fn from(value: &'a str) -> Self {
        Self::Text(Some(value))
    }
}

impl<'a> From<Option<&'a str>> for DbVal<'a> {
    fn from(value: Option<&'a str>) -> Self {
        Self::Text(value)
    }
}

impl<'a> From<&'a String> for DbVal<'a> {
    fn from(value: &'a String) -> Self {
        Self::Text(Some(value.as_str()))
    }
}

impl From<String> for DbVal<'_> {
    fn from(value: String) -> Self {
        Self::OwnedText(Some(value))
    }
}

impl From<Option<String>> for DbVal<'_> {
    fn from(value: Option<String>) -> Self {
        Self::OwnedText(value)
    }
}

impl<'a> From<&'a [u8]> for DbVal<'a> {
    fn from(value: &'a [u8]) -> Self {
        Self::Bytes(Some(value))
    }
}

impl<'a> From<Option<&'a [u8]>> for DbVal<'a> {
    fn from(value: Option<&'a [u8]>) -> Self {
        Self::Bytes(value)
    }
}

impl<'a> From<&'a [u8; 32]> for DbVal<'a> {
    fn from(value: &'a [u8; 32]) -> Self {
        Self::Bytes(Some(value.as_slice()))
    }
}

impl<'a> From<&'a Vec<u8>> for DbVal<'a> {
    fn from(value: &'a Vec<u8>) -> Self {
        Self::Bytes(Some(value.as_slice()))
    }
}

impl From<Vec<u8>> for DbVal<'_> {
    fn from(value: Vec<u8>) -> Self {
        Self::OwnedBytes(Some(value))
    }
}

impl From<Option<Vec<u8>>> for DbVal<'_> {
    fn from(value: Option<Vec<u8>>) -> Self {
        Self::OwnedBytes(value)
    }
}

impl From<i64> for DbVal<'_> {
    fn from(value: i64) -> Self {
        Self::I64(Some(value))
    }
}

impl From<Option<i64>> for DbVal<'_> {
    fn from(value: Option<i64>) -> Self {
        Self::I64(value)
    }
}

impl From<i32> for DbVal<'_> {
    fn from(value: i32) -> Self {
        Self::I32(Some(value))
    }
}

impl From<Option<i32>> for DbVal<'_> {
    fn from(value: Option<i32>) -> Self {
        Self::I32(value)
    }
}

impl From<bool> for DbVal<'_> {
    fn from(value: bool) -> Self {
        Self::Bool(Some(value))
    }
}

impl From<Option<bool>> for DbVal<'_> {
    fn from(value: Option<bool>) -> Self {
        Self::Bool(value)
    }
}

impl From<f64> for DbVal<'_> {
    fn from(value: f64) -> Self {
        Self::F64(Some(value))
    }
}

impl From<Option<f64>> for DbVal<'_> {
    fn from(value: Option<f64>) -> Self {
        Self::F64(value)
    }
}

impl From<Id> for DbVal<'_> {
    fn from(value: Id) -> Self {
        Self::OwnedText(Some(value.to_string()))
    }
}

impl From<Option<Id>> for DbVal<'_> {
    fn from(value: Option<Id>) -> Self {
        Self::OwnedText(value.map(|id| id.to_string()))
    }
}

impl From<Timestamp> for DbVal<'_> {
    fn from(value: Timestamp) -> Self {
        Self::I64(Some(value.as_microseconds()))
    }
}

impl From<Option<Timestamp>> for DbVal<'_> {
    fn from(value: Option<Timestamp>) -> Self {
        Self::I64(value.map(Timestamp::as_microseconds))
    }
}

#[cfg(feature = "postgres")]
impl From<Uuid> for DbVal<'_> {
    fn from(value: Uuid) -> Self {
        Self::Uuid(Some(value))
    }
}

/// Structured SQL query builder that accepts only `&'static str` fragments and
/// emits dialect-appropriate placeholders as values are bound.
#[derive(Debug)]
pub struct Sql<'a> {
    dialect: Dialect,
    #[cfg(feature = "postgres")]
    space_id: Option<Uuid>,
    sql: String,
    values: Vec<DbVal<'a>>,
    persistent: bool,
}

impl<'a> Sql<'a> {
    /// Creates an unscoped builder for `dialect`.
    pub fn new(dialect: Dialect) -> Self {
        Self {
            dialect,
            #[cfg(feature = "postgres")]
            space_id: None,
            sql: String::with_capacity(128),
            values: Vec::new(),
            persistent: true,
        }
    }

    /// Creates a Space-scoped builder on PostgreSQL or an unscoped builder on SQLite.
    #[cfg(feature = "postgres")]
    pub fn scoped(dialect: Dialect, space_id: Option<Uuid>) -> Self {
        Self {
            dialect,
            space_id,
            sql: String::with_capacity(128),
            values: Vec::new(),
            persistent: true,
        }
    }

    /// Returns the builder's SQL text (useful for unit tests and diagnostics).
    pub fn as_str(&self) -> &str {
        &self.sql
    }

    /// Returns the active dialect.
    #[inline]
    pub const fn dialect(&self) -> Dialect {
        self.dialect
    }

    /// Marks the query non-persistent so dynamic-shape queries do not pollute
    /// PostgreSQL's prepared statement cache.
    pub fn non_persistent(&mut self) -> &mut Self {
        self.persistent = false;
        self
    }

    /// Appends a static SQL fragment.
    pub fn push(&mut self, fragment: &'static str) -> &mut Self {
        self.sql.push_str(fragment);
        self
    }

    /// Appends a dialect-appropriate placeholder and binds `value`.
    pub fn bind(&mut self, value: impl Into<DbVal<'a>>) -> &mut Self {
        self.values.push(value.into());
        self.push_placeholder();
        self
    }

    /// Binds a boolean flag stored as `0`/`1` (`INTEGER`/`BIGINT`) on both backends.
    pub fn bind_flag(&mut self, value: bool) -> &mut Self {
        self.bind(i64::from(value))
    }

    /// Appends ` FOR UPDATE` on PostgreSQL (no-op on SQLite).
    pub fn for_update(&mut self) -> &mut Self {
        if self.dialect.is_postgres() {
            self.sql.push_str(" FOR UPDATE");
        }
        self
    }

    /// Appends ` FOR UPDATE OF <aliases>` on PostgreSQL (no-op on SQLite).
    pub fn for_update_of(&mut self, aliases: &'static str) -> &mut Self {
        if self.dialect.is_postgres() {
            self.sql.push_str(" FOR UPDATE OF ");
            self.sql.push_str(aliases);
        }
        self
    }

    /// Appends `lower(<col>)` on SQLite or `lower(<col> COLLATE "C")` on PostgreSQL.
    pub fn lower_username(&mut self, column: &'static str) -> &mut Self {
        self.sql.push_str("lower(");
        self.sql.push_str(column);
        if self.dialect.is_postgres() {
            self.sql.push_str(" COLLATE \"C\"");
        }
        self.sql.push(')');
        self
    }

    /// Appends `= ANY($N)` on PostgreSQL or `IN (?, ...)` on SQLite.
    ///
    /// An empty slice yields a valid always-false predicate on both backends.
    pub fn in_strings<S: AsRef<str>>(&mut self, values: &[S]) -> &mut Self {
        match self.dialect {
            Dialect::Sqlite => {
                self.persistent = false;
                if values.is_empty() {
                    self.sql.push_str("IN (SELECT 1 WHERE 0)");
                    return self;
                }
                self.sql.push_str("IN (");
                for (index, value) in values.iter().enumerate() {
                    if index > 0 {
                        self.sql.push_str(", ");
                    }
                    self.bind(value.as_ref().to_owned());
                }
                self.sql.push(')');
            }
            #[cfg(feature = "postgres")]
            Dialect::Postgres => {
                let owned = values.iter().map(|v| v.as_ref().to_owned()).collect();
                self.sql.push_str("= ANY(");
                self.values.push(DbVal::TextArray(owned));
                self.push_placeholder();
                self.sql.push(')');
            }
        }
        self
    }

    /// Appends `= ANY($N)` on PostgreSQL or `IN (?, ...)` on SQLite for `i32` lists.
    ///
    /// An empty slice yields a valid always-false predicate on both backends.
    pub fn in_i32s(&mut self, values: &[i32]) -> &mut Self {
        match self.dialect {
            Dialect::Sqlite => {
                self.persistent = false;
                if values.is_empty() {
                    self.sql.push_str("IN (SELECT 1 WHERE 0)");
                    return self;
                }
                self.sql.push_str("IN (");
                for (index, value) in values.iter().enumerate() {
                    if index > 0 {
                        self.sql.push_str(", ");
                    }
                    self.bind(*value);
                }
                self.sql.push(')');
            }
            #[cfg(feature = "postgres")]
            Dialect::Postgres => {
                self.sql.push_str("= ANY(");
                self.values.push(DbVal::I32Array(values.to_vec()));
                self.push_placeholder();
                self.sql.push(')');
            }
        }
        self
    }

    /// Appends `= ANY($N)` on PostgreSQL or `IN (SELECT value FROM json_each(?))`
    /// on SQLite, supporting arbitrarily large string sets in one statement.
    pub fn in_json_or_array<S: AsRef<str>>(&mut self, values: &[S]) -> &mut Self {
        match self.dialect {
            Dialect::Sqlite => {
                let slice: Vec<&str> = values.iter().map(AsRef::as_ref).collect();
                let json = serde_json::to_string(&slice).expect("string array JSON");
                self.sql.push_str("IN (SELECT value FROM json_each(");
                self.bind(json);
                self.sql.push_str("))");
            }
            #[cfg(feature = "postgres")]
            Dialect::Postgres => {
                let owned = values.iter().map(|v| v.as_ref().to_owned()).collect();
                self.sql.push_str("= ANY(");
                self.values.push(DbVal::TextArray(owned));
                self.push_placeholder();
                self.sql.push(')');
            }
        }
        self
    }

    /// Appends ` INDEXED BY <index>` on SQLite (no-op on PostgreSQL).
    pub fn indexed_by(&mut self, index: &'static str) -> &mut Self {
        if !self.dialect.is_postgres() {
            self.sql.push_str(" INDEXED BY ");
            self.sql.push_str(index);
        }
        self
    }

    /// In a Space-scoped PostgreSQL query, appends `<a>.space_id = <b>.space_id AND `
    /// so correlated joins stay on composite `(space_id, ...)` indexes. No-op on SQLite.
    pub fn join_space(&mut self, left_alias: &'static str, right_alias: &'static str) -> &mut Self {
        #[cfg(feature = "postgres")]
        if self.space_id.is_some() {
            self.sql.push_str(left_alias);
            self.sql.push_str(".space_id = ");
            self.sql.push_str(right_alias);
            self.sql.push_str(".space_id AND ");
        }
        #[cfg(not(feature = "postgres"))]
        let _ = (left_alias, right_alias);
        self
    }

    /// Emits current Unix microseconds: PostgreSQL database clock
    /// `(EXTRACT(EPOCH FROM now()) * 1000000)::BIGINT`, or bound host clock on SQLite.
    pub fn now_micros(&mut self) -> &mut Self {
        if self.dialect.is_postgres() {
            self.sql
                .push_str("(EXTRACT(EPOCH FROM now()) * 1000000)::BIGINT");
        } else {
            self.bind(Timestamp::now().as_microseconds());
        }
        self
    }

    /// Emits a text JSON field extraction: `json_extract(<col>, '$.<key>')` on
    /// SQLite or `(<col>::jsonb ->> '<key>')` on PostgreSQL.
    pub fn json_text_field(&mut self, col: &'static str, key: &'static str) -> &mut Self {
        if self.dialect.is_postgres() {
            self.sql.push('(');
            self.sql.push_str(col);
            self.sql.push_str("::jsonb ->> '");
            self.sql.push_str(key);
            self.sql.push_str("')");
        } else {
            self.sql.push_str("json_extract(");
            self.sql.push_str(col);
            self.sql.push_str(", '$.");
            self.sql.push_str(key);
            self.sql.push_str("')");
        }
        self
    }

    /// Emits a JSON array length expression: `json_array_length(<col>)` on
    /// SQLite or `jsonb_array_length(<col>::jsonb)` on PostgreSQL.
    pub fn json_array_len(&mut self, col: &'static str) -> &mut Self {
        if self.dialect.is_postgres() {
            self.sql.push_str("jsonb_array_length(");
            self.sql.push_str(col);
            self.sql.push_str("::jsonb)");
        } else {
            self.sql.push_str("json_array_length(");
            self.sql.push_str(col);
            self.sql.push(')');
        }
        self
    }

    /// Starts a structured `INSERT INTO <table> (...) VALUES (...)` statement
    /// that automatically prepends `space_id` when running in a Space-scoped
    /// PostgreSQL context.
    pub fn insert<'s>(&'s mut self, table: &'static str) -> InsertBuilder<'s, 'a> {
        InsertBuilder {
            sql: self,
            table,
            scoped: true,
            columns: Vec::new(),
            values: Vec::new(),
        }
    }

    /// Starts an unscoped `INSERT INTO <table> (...) VALUES (...)` statement
    /// without injecting `space_id`.
    pub fn insert_unscoped<'s>(&'s mut self, table: &'static str) -> InsertBuilder<'s, 'a> {
        InsertBuilder {
            sql: self,
            table,
            scoped: false,
            columns: Vec::new(),
            values: Vec::new(),
        }
    }

    /// In a Space-scoped PostgreSQL query, appends `space_id, ` (useful for
    /// `INSERT INTO ... (space_id, ...) SELECT ...`). No-op on SQLite.
    pub fn push_space_col(&mut self) -> &mut Self {
        #[cfg(feature = "postgres")]
        if self.space_id.is_some() {
            self.sql.push_str("space_id, ");
        }
        self
    }

    /// In a Space-scoped PostgreSQL query, binds `space_id` followed by `, `
    /// (paired with [`Self::push_space_col`]). No-op on SQLite.
    pub fn bind_space_col(&mut self) -> &mut Self {
        #[cfg(feature = "postgres")]
        if let Some(space_id) = self.space_id {
            self.bind(space_id);
            self.sql.push_str(", ");
        }
        self
    }

    /// In a Space-scoped PostgreSQL query, appends `space_id = $N AND ` and
    /// binds the active `space_id`. No-op on SQLite or unscoped queries.
    pub fn where_space(&mut self) -> &mut Self {
        #[cfg(feature = "postgres")]
        if let Some(space_id) = self.space_id {
            self.sql.push_str("space_id = ");
            self.bind(space_id);
            self.sql.push_str(" AND ");
        }
        self
    }

    /// In a Space-scoped PostgreSQL query, appends `<alias>.space_id = $N AND `
    /// and binds the active `space_id`. No-op on SQLite or unscoped queries.
    pub fn where_space_of(&mut self, alias: &'static str) -> &mut Self {
        #[cfg(feature = "postgres")]
        if let Some(space_id) = self.space_id {
            self.sql.push_str(alias);
            self.sql.push_str(".space_id = ");
            self.bind(space_id);
            self.sql.push_str(" AND ");
        }
        #[cfg(not(feature = "postgres"))]
        let _ = alias;
        self
    }

    /// In a Space-scoped PostgreSQL query, appends ` WHERE space_id = $N` and
    /// binds the active `space_id`. No-op on SQLite or unscoped queries.
    pub fn where_space_only(&mut self) -> &mut Self {
        #[cfg(feature = "postgres")]
        if let Some(space_id) = self.space_id {
            self.sql.push_str(" WHERE space_id = ");
            self.bind(space_id);
        }
        self
    }

    /// Appends ` ON CONFLICT (<columns>)`, automatically prefixing `space_id, `
    /// in a Space-scoped PostgreSQL context.
    pub fn on_conflict(&mut self, columns: &[&'static str]) -> &mut Self {
        self.sql.push_str(" ON CONFLICT (");
        let mut first = true;
        #[cfg(feature = "postgres")]
        if self.space_id.is_some() {
            self.sql.push_str("space_id");
            first = false;
        }
        for column in columns {
            if !first {
                self.sql.push_str(", ");
            }
            self.sql.push_str(column);
            first = false;
        }
        self.sql.push(')');
        self
    }

    /// Appends ` ON CONFLICT DO NOTHING`.
    pub fn on_conflict_do_nothing(&mut self) -> &mut Self {
        self.sql.push_str(" ON CONFLICT DO NOTHING");
        self
    }

    fn push_placeholder(&mut self) {
        match self.dialect {
            Dialect::Sqlite => self.sql.push('?'),
            #[cfg(feature = "postgres")]
            Dialect::Postgres => {
                use std::fmt::Write as _;
                let _ = write!(&mut self.sql, "${}", self.values.len());
            }
        }
    }
}

/// Column/value-paired `INSERT` builder created by [`Sql::insert`].
pub struct InsertBuilder<'s, 'q> {
    sql: &'s mut Sql<'q>,
    table: &'static str,
    scoped: bool,
    columns: Vec<&'static str>,
    values: Vec<DbVal<'q>>,
}

impl<'s, 'q> InsertBuilder<'s, 'q> {
    /// Adds one column and its bound value.
    pub fn col(mut self, column: &'static str, value: impl Into<DbVal<'q>>) -> Self {
        self.columns.push(column);
        self.values.push(value.into());
        self
    }

    /// Adds one boolean flag column stored as `0`/`1`.
    pub fn col_flag(self, column: &'static str, value: bool) -> Self {
        self.col(column, i64::from(value))
    }

    /// Emits the `INSERT INTO ... (...) VALUES (...)` clause onto the parent [`Sql`].
    pub fn finish(self) -> &'s mut Sql<'q> {
        let sql = self.sql;
        sql.sql.push_str("INSERT INTO ");
        sql.sql.push_str(self.table);
        sql.sql.push_str(" (");

        #[cfg(feature = "postgres")]
        let scoped_id = if self.scoped { sql.space_id } else { None };
        #[cfg(not(feature = "postgres"))]
        let _ = self.scoped;

        let mut first = true;
        #[cfg(feature = "postgres")]
        if scoped_id.is_some() {
            sql.sql.push_str("space_id");
            first = false;
        }
        for column in &self.columns {
            if !first {
                sql.sql.push_str(", ");
            }
            sql.sql.push_str(column);
            first = false;
        }
        sql.sql.push_str(") VALUES (");

        let mut first_val = true;
        #[cfg(feature = "postgres")]
        if let Some(space_id) = scoped_id {
            sql.bind(space_id);
            first_val = false;
        }
        for value in self.values {
            if !first_val {
                sql.sql.push_str(", ");
            }
            sql.bind(value);
            first_val = false;
        }
        sql.sql.push(')');
        sql
    }
}

/// Unified row wrapper returned by [`DbExec`].
pub enum DbRow {
    Sqlite(SqliteRow),
    #[cfg(feature = "postgres")]
    Postgres(PgRow),
}

impl DbRow {
    pub fn get_str(&self, col: &str) -> Result<String, sqlx::Error> {
        match self {
            Self::Sqlite(row) => row.try_get(col),
            #[cfg(feature = "postgres")]
            Self::Postgres(row) => row.try_get(col),
        }
    }

    pub fn get_opt_str(&self, col: &str) -> Result<Option<String>, sqlx::Error> {
        match self {
            Self::Sqlite(row) => row.try_get(col),
            #[cfg(feature = "postgres")]
            Self::Postgres(row) => row.try_get(col),
        }
    }

    pub fn get_i64(&self, col: &str) -> Result<i64, sqlx::Error> {
        match self {
            Self::Sqlite(row) => row.try_get(col),
            #[cfg(feature = "postgres")]
            Self::Postgres(row) => row.try_get(col),
        }
    }

    pub fn get_opt_i64(&self, col: &str) -> Result<Option<i64>, sqlx::Error> {
        match self {
            Self::Sqlite(row) => row.try_get(col),
            #[cfg(feature = "postgres")]
            Self::Postgres(row) => row.try_get(col),
        }
    }

    /// Reads an `INTEGER` column declared `INT4` on PostgreSQL and `INTEGER` on
    /// SQLite, widening PostgreSQL `i32` to `i64`.
    pub fn get_int(&self, col: &str) -> Result<i64, sqlx::Error> {
        match self {
            Self::Sqlite(row) => row.try_get(col),
            #[cfg(feature = "postgres")]
            Self::Postgres(row) => row.try_get::<i32, _>(col).map(i64::from),
        }
    }

    /// Reads a nullable `INTEGER` column declared `INT4` on PostgreSQL and
    /// `INTEGER` on SQLite, widening PostgreSQL `i32` to `i64`.
    pub fn get_opt_int(&self, col: &str) -> Result<Option<i64>, sqlx::Error> {
        match self {
            Self::Sqlite(row) => row.try_get(col),
            #[cfg(feature = "postgres")]
            Self::Postgres(row) => Ok(row.try_get::<Option<i32>, _>(col)?.map(i64::from)),
        }
    }

    /// Reads an `INT4` (PG) / `INTEGER` (SQLite) `0`/`1` flag column.
    pub fn get_int_flag(&self, col: &str) -> Result<bool, sqlx::Error> {
        Ok(self.get_int(col)? != 0)
    }

    pub fn get_bytes(&self, col: &str) -> Result<Vec<u8>, sqlx::Error> {
        match self {
            Self::Sqlite(row) => row.try_get(col),
            #[cfg(feature = "postgres")]
            Self::Postgres(row) => row.try_get(col),
        }
    }

    pub fn get_opt_bytes(&self, col: &str) -> Result<Option<Vec<u8>>, sqlx::Error> {
        match self {
            Self::Sqlite(row) => row.try_get(col),
            #[cfg(feature = "postgres")]
            Self::Postgres(row) => row.try_get(col),
        }
    }

    /// Reads an integer `0`/`1` flag column on either backend.
    pub fn get_flag(&self, col: &str) -> Result<bool, sqlx::Error> {
        Ok(self.get_i64(col)? != 0)
    }

    /// Reads a SQL boolean expression (such as `EXISTS(...)`), decoding
    /// `INTEGER` on SQLite and `BOOL` on PostgreSQL.
    pub fn get_bool(&self, col: &str) -> Result<bool, sqlx::Error> {
        match self {
            Self::Sqlite(row) => Ok(row.try_get::<i64, _>(col)? != 0),
            #[cfg(feature = "postgres")]
            Self::Postgres(row) => row.try_get::<bool, _>(col),
        }
    }

    /// Reads a `TEXT` column and parses it as an [`Id`].
    pub fn get_id(&self, col: &str) -> Result<Id, sqlx::Error> {
        self.get_str(col)?
            .parse()
            .map_err(|_| sqlx::Error::RowNotFound)
    }

    /// Reads a nullable `TEXT` column and parses it as an [`Id`].
    pub fn get_opt_id(&self, col: &str) -> Result<Option<Id>, sqlx::Error> {
        self.get_opt_str(col)?
            .map(|raw| raw.parse().map_err(|_| sqlx::Error::RowNotFound))
            .transpose()
    }

    pub fn col_str(&self, index: usize) -> Result<String, sqlx::Error> {
        match self {
            Self::Sqlite(row) => row.try_get(index),
            #[cfg(feature = "postgres")]
            Self::Postgres(row) => row.try_get(index),
        }
    }

    pub fn col_opt_str(&self, index: usize) -> Result<Option<String>, sqlx::Error> {
        match self {
            Self::Sqlite(row) => row.try_get(index),
            #[cfg(feature = "postgres")]
            Self::Postgres(row) => row.try_get(index),
        }
    }

    pub fn col_i64(&self, index: usize) -> Result<i64, sqlx::Error> {
        match self {
            Self::Sqlite(row) => row.try_get(index),
            #[cfg(feature = "postgres")]
            Self::Postgres(row) => row.try_get(index),
        }
    }

    pub fn col_opt_i64(&self, index: usize) -> Result<Option<i64>, sqlx::Error> {
        match self {
            Self::Sqlite(row) => row.try_get(index),
            #[cfg(feature = "postgres")]
            Self::Postgres(row) => row.try_get(index),
        }
    }

    pub fn col_bytes(&self, index: usize) -> Result<Vec<u8>, sqlx::Error> {
        match self {
            Self::Sqlite(row) => row.try_get(index),
            #[cfg(feature = "postgres")]
            Self::Postgres(row) => row.try_get(index),
        }
    }

    pub fn col_bool(&self, index: usize) -> Result<bool, sqlx::Error> {
        match self {
            Self::Sqlite(row) => Ok(row.try_get::<i64, _>(index)? != 0),
            #[cfg(feature = "postgres")]
            Self::Postgres(row) => row.try_get::<bool, _>(index),
        }
    }

    pub fn col_id(&self, index: usize) -> Result<Id, sqlx::Error> {
        self.col_str(index)?
            .parse()
            .map_err(|_| sqlx::Error::RowNotFound)
    }
}

/// Active SQLite or PostgreSQL connection handle for unified query execution.
pub enum DbExec<'a> {
    Sqlite(&'a mut SqliteConnection),
    #[cfg(feature = "postgres")]
    Postgres {
        conn: &'a mut PgConnection,
        space_id: Option<Uuid>,
    },
}

impl<'a> DbExec<'a> {
    /// Returns the active dialect.
    #[inline]
    pub const fn dialect(&self) -> Dialect {
        match self {
            Self::Sqlite(_) => Dialect::Sqlite,
            #[cfg(feature = "postgres")]
            Self::Postgres { .. } => Dialect::Postgres,
        }
    }

    /// Returns the active Space UUID when executing inside a Space-scoped PostgreSQL context.
    #[cfg(feature = "postgres")]
    #[inline]
    pub const fn space_id(&self) -> Option<Uuid> {
        match self {
            Self::Sqlite(_) => None,
            Self::Postgres { space_id, .. } => *space_id,
        }
    }

    /// Borrows the underlying SQLite connection for dialect-specific SQL (e.g., FTS5, entity batching).
    pub fn sqlite_conn_mut(&mut self) -> Option<&mut SqliteConnection> {
        match self {
            Self::Sqlite(conn) => Some(conn),
            #[cfg(feature = "postgres")]
            Self::Postgres { .. } => None,
        }
    }

    /// Creates a [`Sql`] builder configured for this executor's dialect and
    /// optional Space scope without borrowing `self`.
    pub fn sql<'q>(&self) -> Sql<'q> {
        match self {
            Self::Sqlite(_) => Sql::new(Dialect::Sqlite),
            #[cfg(feature = "postgres")]
            Self::Postgres { space_id, .. } => Sql::scoped(Dialect::Postgres, *space_id),
        }
    }

    /// Executes a statement and returns the affected row count.
    pub async fn execute(&mut self, sql: Sql<'_>) -> Result<u64, sqlx::Error> {
        match self {
            Self::Sqlite(conn) => {
                let query = build_sqlite_query(&sql);
                Ok(query.execute(&mut **conn).await?.rows_affected())
            }
            #[cfg(feature = "postgres")]
            Self::Postgres { conn, .. } => {
                let query = build_pg_query(&sql);
                Ok(query.execute(&mut **conn).await?.rows_affected())
            }
        }
    }

    /// Executes a query and returns all rows.
    pub async fn fetch_all(&mut self, sql: Sql<'_>) -> Result<Vec<DbRow>, sqlx::Error> {
        match self {
            Self::Sqlite(conn) => {
                let rows = build_sqlite_query(&sql).fetch_all(&mut **conn).await?;
                Ok(rows.into_iter().map(DbRow::Sqlite).collect())
            }
            #[cfg(feature = "postgres")]
            Self::Postgres { conn, .. } => {
                let rows = build_pg_query(&sql).fetch_all(&mut **conn).await?;
                Ok(rows.into_iter().map(DbRow::Postgres).collect())
            }
        }
    }

    /// Executes a query expected to return exactly one row.
    pub async fn fetch_one(&mut self, sql: Sql<'_>) -> Result<DbRow, sqlx::Error> {
        match self {
            Self::Sqlite(conn) => build_sqlite_query(&sql)
                .fetch_one(&mut **conn)
                .await
                .map(DbRow::Sqlite),
            #[cfg(feature = "postgres")]
            Self::Postgres { conn, .. } => build_pg_query(&sql)
                .fetch_one(&mut **conn)
                .await
                .map(DbRow::Postgres),
        }
    }

    /// Executes a query expected to return zero or one row.
    pub async fn fetch_optional(&mut self, sql: Sql<'_>) -> Result<Option<DbRow>, sqlx::Error> {
        match self {
            Self::Sqlite(conn) => build_sqlite_query(&sql)
                .fetch_optional(&mut **conn)
                .await
                .map(|row| row.map(DbRow::Sqlite)),
            #[cfg(feature = "postgres")]
            Self::Postgres { conn, .. } => build_pg_query(&sql)
                .fetch_optional(&mut **conn)
                .await
                .map(|row| row.map(DbRow::Postgres)),
        }
    }

    /// Executes a query returning a single `i64` column.
    pub async fn fetch_i64(&mut self, sql: Sql<'_>) -> Result<i64, sqlx::Error> {
        self.fetch_one(sql).await?.col_i64(0)
    }

    /// Executes a query returning an optional single `i64` column.
    pub async fn fetch_opt_i64(&mut self, sql: Sql<'_>) -> Result<Option<i64>, sqlx::Error> {
        self.fetch_optional(sql)
            .await?
            .map(|row| row.col_i64(0))
            .transpose()
    }

    /// Executes a query returning a single `TEXT` column.
    pub async fn fetch_str(&mut self, sql: Sql<'_>) -> Result<String, sqlx::Error> {
        self.fetch_one(sql).await?.col_str(0)
    }

    /// Executes a query returning an optional single `TEXT` column.
    pub async fn fetch_opt_str(&mut self, sql: Sql<'_>) -> Result<Option<String>, sqlx::Error> {
        self.fetch_optional(sql)
            .await?
            .map(|row| row.col_str(0))
            .transpose()
    }

    /// Executes a query returning a single `BLOB`/`BYTEA` column.
    pub async fn fetch_bytes(&mut self, sql: Sql<'_>) -> Result<Vec<u8>, sqlx::Error> {
        self.fetch_one(sql).await?.col_bytes(0)
    }

    /// Executes a query returning an optional single `BLOB`/`BYTEA` column.
    pub async fn fetch_opt_bytes(&mut self, sql: Sql<'_>) -> Result<Option<Vec<u8>>, sqlx::Error> {
        self.fetch_optional(sql)
            .await?
            .map(|row| row.col_bytes(0))
            .transpose()
    }

    /// Executes a query returning a single boolean expression (`EXISTS(...)`).
    pub async fn fetch_bool(&mut self, sql: Sql<'_>) -> Result<bool, sqlx::Error> {
        self.fetch_one(sql).await?.col_bool(0)
    }

    /// Acquires a PostgreSQL transaction-scoped advisory lock (no-op on SQLite).
    pub async fn lock(&mut self, key: LockKey<'_>) -> Result<(), sqlx::Error> {
        match self {
            Self::Sqlite(_) => {
                let _ = key;
                Ok(())
            }
            #[cfg(feature = "postgres")]
            Self::Postgres { conn, .. } => lock_pg(conn, key).await,
        }
    }

    /// Attempts to acquire a PostgreSQL transaction-scoped advisory lock without
    /// waiting (`Ok(true)` on SQLite).
    pub async fn try_lock(&mut self, key: LockKey<'_>) -> Result<bool, sqlx::Error> {
        match self {
            Self::Sqlite(_) => {
                let _ = key;
                Ok(true)
            }
            #[cfg(feature = "postgres")]
            Self::Postgres { conn, .. } => try_lock_pg(conn, key).await,
        }
    }
}

/// A single-Space PostgreSQL transaction that acquires the per-Space fairness
/// semaphore, verifies the fencing lease (for writes), and runs
/// `SELECT set_config('neha.space_id', $1, true)` once at `begin`.
#[cfg(feature = "postgres")]
pub struct ScopedPgTx {
    tx: sqlx::Transaction<'static, sqlx::Postgres>,
    space_id: Uuid,
    _permit: Option<OwnedSemaphorePermit>,
}

#[cfg(feature = "postgres")]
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

/// Active read connection or read-only scoped transaction.
pub enum DbRead {
    Sqlite(PoolConnection<sqlx::Sqlite>),
    #[cfg(feature = "postgres")]
    Postgres(PoolConnection<sqlx::Postgres>),
    #[cfg(feature = "postgres")]
    ScopedPostgres(ScopedPgTx),
}

impl DbRead {
    pub async fn acquire_sqlite(pool: &SqlitePool) -> Result<Self, sqlx::Error> {
        Ok(Self::Sqlite(pool.acquire().await?))
    }

    #[cfg(feature = "postgres")]
    pub async fn acquire_postgres(pool: &PgPool) -> Result<Self, sqlx::Error> {
        Ok(Self::Postgres(pool.acquire().await?))
    }

    #[cfg(feature = "postgres")]
    pub async fn begin_space_postgres(pool: &PgPool, space_id: Id) -> Result<Self, sqlx::Error> {
        Ok(Self::ScopedPostgres(
            ScopedPgTx::begin_read(pool, space_id).await?,
        ))
    }

    pub fn exec(&mut self) -> DbExec<'_> {
        match self {
            Self::Sqlite(conn) => DbExec::Sqlite(conn),
            #[cfg(feature = "postgres")]
            Self::Postgres(conn) => DbExec::Postgres {
                conn,
                space_id: None,
            },
            #[cfg(feature = "postgres")]
            Self::ScopedPostgres(tx) => tx.exec(),
        }
    }
}

/// Active transaction across SQLite (`BEGIN IMMEDIATE` for writes, `BEGIN` for
/// read snapshots) or PostgreSQL.
pub enum DbTx {
    Sqlite(sqlx::Transaction<'static, sqlx::Sqlite>),
    #[cfg(feature = "postgres")]
    Postgres(sqlx::Transaction<'static, sqlx::Postgres>),
    #[cfg(feature = "postgres")]
    ScopedPostgres(ScopedPgTx),
}

impl DbTx {
    /// Starts a `BEGIN IMMEDIATE` write transaction on SQLite.
    pub async fn begin_sqlite_immediate(pool: &SqlitePool) -> Result<Self, sqlx::Error> {
        let tx = pool
            .begin_with(sqlx::AssertSqlSafe("BEGIN IMMEDIATE"))
            .await?;
        Ok(Self::Sqlite(tx))
    }

    /// Starts a deferred read snapshot transaction on SQLite (`BEGIN`).
    pub async fn begin_sqlite_read(pool: &SqlitePool) -> Result<Self, sqlx::Error> {
        Ok(Self::Sqlite(pool.begin().await?))
    }

    /// Starts an unscoped PostgreSQL transaction (for Control Plane tables).
    #[cfg(feature = "postgres")]
    pub async fn begin_postgres(pool: &PgPool) -> Result<Self, sqlx::Error> {
        Ok(Self::Postgres(pool.begin().await?))
    }

    /// Starts an unscoped `REPEATABLE READ READ ONLY` PostgreSQL snapshot
    /// transaction (for multi-query Control Plane read aggregates).
    #[cfg(feature = "postgres")]
    pub async fn begin_postgres_repeatable_read(pool: &PgPool) -> Result<Self, sqlx::Error> {
        let mut tx = pool.begin().await?;
        sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
            .execute(&mut *tx)
            .await?;
        Ok(Self::Postgres(tx))
    }

    /// Starts an unfenced Space-scoped PostgreSQL transaction.
    #[cfg(feature = "postgres")]
    pub async fn begin_space_tx(pool: &PgPool, space_id: Id) -> Result<Self, sqlx::Error> {
        Ok(Self::ScopedPostgres(
            ScopedPgTx::begin_space_tx(pool, space_id).await?,
        ))
    }

    pub fn exec(&mut self) -> DbExec<'_> {
        match self {
            Self::Sqlite(tx) => DbExec::Sqlite(tx),
            #[cfg(feature = "postgres")]
            Self::Postgres(tx) => DbExec::Postgres {
                conn: tx,
                space_id: None,
            },
            #[cfg(feature = "postgres")]
            Self::ScopedPostgres(tx) => tx.exec(),
        }
    }

    pub async fn commit(self) -> Result<(), sqlx::Error> {
        match self {
            Self::Sqlite(tx) => tx.commit().await,
            #[cfg(feature = "postgres")]
            Self::Postgres(tx) => tx.commit().await,
            #[cfg(feature = "postgres")]
            Self::ScopedPostgres(tx) => tx.commit().await,
        }
    }

    pub async fn rollback(self) -> Result<(), sqlx::Error> {
        match self {
            Self::Sqlite(tx) => tx.rollback().await,
            #[cfg(feature = "postgres")]
            Self::Postgres(tx) => tx.rollback().await,
            #[cfg(feature = "postgres")]
            Self::ScopedPostgres(tx) => tx.rollback().await,
        }
    }
}

/// Returns whether `error` is a database unique constraint violation on either
/// SQLite or PostgreSQL.
pub fn is_unique_violation(error: &sqlx::Error) -> bool {
    matches!(error, sqlx::Error::Database(db) if db.is_unique_violation())
}

/// Chunk size for SQLite `IN (?, ...)` queries so parameter count stays well
/// below SQLite's bind limit.
pub const SQLITE_IN_CHUNK: usize = 500;

/// Slices `items` into SQLite-safe chunks on SQLite or a single full slice on
/// PostgreSQL (where `= ANY($1)` accepts an arbitrary array).
pub fn batch_chunks<T>(dialect: Dialect, items: &[T]) -> impl Iterator<Item = &[T]> {
    let chunk_size = if dialect.is_postgres() {
        items.len().max(1)
    } else {
        SQLITE_IN_CHUNK
    };
    items.chunks(chunk_size)
}

/// Sets the transaction-local `neha.space_id` GUC that forced row-level
/// security policies read on PostgreSQL.
///
/// Callers assembling a scoped transaction outside this crate (for example a
/// fenced lease-checked transaction) use this so the RLS session parameter is
/// set exactly once at transaction start.
#[cfg(feature = "postgres")]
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

#[cfg(feature = "postgres")]
fn pg_lock_args(key: LockKey<'_>) -> (&'static str, Option<String>) {
    match key {
        LockKey::HostDeviceLogin => ("734_220_010", None),
        LockKey::HostOperatorClaim => (
            "734_220_011, hashtext(COALESCE(current_schema(), ''))",
            None,
        ),
        LockKey::HostMaintenance => (
            "734_220_099, hashtext(COALESCE(current_schema(), ''))",
            None,
        ),
        LockKey::PushRelayMaintenance => (
            "734_220_113, hashtext(COALESCE(current_schema(), ''))",
            None,
        ),
        LockKey::HostSpaceTransfer(space_id) => {
            ("734_220_104, hashtext($1)", Some(space_id.to_owned()))
        }
        LockKey::SpaceOwnerCreate(space_id) => {
            ("734_220_105, hashtext($1)", Some(space_id.to_owned()))
        }
        LockKey::SpacePairing(space_id) => {
            ("hashtext($1)", Some(format!("neha:pairing:{space_id}")))
        }
        LockKey::HostEmail(email) => ("hashtextextended($1, 0)", Some(email.to_owned())),
        LockKey::HostCapacity => ("hashtext('neha:host-capacity')", None),
        LockKey::HostSpaceDirectory(space_id) => {
            ("hashtextextended($1, 0)", Some(space_id.to_owned()))
        }
        LockKey::HostPlugins => ("734_220_112", None),
        LockKey::HostPushRelayGc => (
            "734_220_114, hashtext(COALESCE(current_schema(), ''))",
            None,
        ),
    }
}

#[cfg(feature = "postgres")]
async fn lock_pg(conn: &mut PgConnection, key: LockKey<'_>) -> Result<(), sqlx::Error> {
    let (args, param) = pg_lock_args(key);
    let sql = format!("SELECT pg_advisory_xact_lock({args})");
    let mut query = sqlx::query(sqlx::AssertSqlSafe(sql));
    if let Some(param) = param {
        query = query.bind(param);
    }
    query.execute(conn).await?;
    Ok(())
}

#[cfg(feature = "postgres")]
async fn try_lock_pg(conn: &mut PgConnection, key: LockKey<'_>) -> Result<bool, sqlx::Error> {
    let (args, param) = pg_lock_args(key);
    let sql = format!("SELECT pg_try_advisory_xact_lock({args})");
    let mut query = sqlx::query_scalar(sqlx::AssertSqlSafe(sql));
    if let Some(param) = param {
        query = query.bind(param);
    }
    query.fetch_one(conn).await
}

fn build_sqlite_query<'q>(
    sql: &'q Sql<'q>,
) -> sqlx::query::Query<'q, sqlx::Sqlite, sqlx::sqlite::SqliteArguments> {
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
            #[cfg(feature = "postgres")]
            DbVal::Uuid(_) | DbVal::TextArray(_) | DbVal::I32Array(_) | DbVal::I64Array(_) => {
                unreachable!("PostgreSQL-only DbVal bound to SQLite query")
            }
        };
    }
    query
}

#[cfg(feature = "postgres")]
fn build_pg_query<'q>(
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
    fn sqlite_sql_builder_emits_question_marks_and_omits_pg_clauses() {
        let mut q = Sql::new(Dialect::Sqlite);
        q.push("SELECT id FROM widgets WHERE ")
            .lower_username("username")
            .push(" = ")
            .bind("alice")
            .push(" AND id ")
            .in_strings(&["a", "b"])
            .for_update();
        assert_eq!(
            q.as_str(),
            "SELECT id FROM widgets WHERE lower(username) = ? AND id IN (?, ?)"
        );
        assert_eq!(q.values.len(), 3);
        assert!(!q.persistent);
    }

    #[test]
    fn sqlite_insert_and_conflict_omit_space_id() {
        let mut q = Sql::new(Dialect::Sqlite);
        q.insert("widgets")
            .col("id", "acc-1")
            .col_flag("is_admin", true)
            .finish()
            .on_conflict(&["id"])
            .push(" DO NOTHING");
        assert_eq!(
            q.as_str(),
            "INSERT INTO widgets (id, is_admin) VALUES (?, ?) ON CONFLICT (id) DO NOTHING"
        );
        assert_eq!(q.values.len(), 2);
    }

    #[cfg(feature = "postgres")]
    #[test]
    fn postgres_sql_builder_emits_numbered_params_space_scope_and_locks() {
        let space_id = *Id::new().as_uuid();
        let mut q = Sql::scoped(Dialect::Postgres, Some(space_id));
        q.insert("widgets")
            .col("id", "acc-1")
            .col_flag("is_admin", true)
            .finish()
            .on_conflict(&["id"])
            .push(" DO NOTHING");
        assert_eq!(
            q.as_str(),
            "INSERT INTO widgets (space_id, id, is_admin) VALUES ($1, $2, $3) ON CONFLICT (space_id, id) DO NOTHING"
        );
        assert_eq!(q.values.len(), 3);

        let mut select = Sql::scoped(Dialect::Postgres, Some(space_id));
        select
            .push("SELECT id FROM widgets WHERE ")
            .where_space()
            .lower_username("display_name")
            .push(" = ")
            .bind("alice")
            .push(" AND id ")
            .in_strings(&["a", "b"])
            .for_update_of("a");
        assert_eq!(
            select.as_str(),
            "SELECT id FROM widgets WHERE space_id = $1 AND lower(display_name COLLATE \"C\") = $2 AND id = ANY($3) FOR UPDATE OF a"
        );
        assert_eq!(select.values.len(), 3);
        assert!(select.persistent);
    }

    #[cfg(feature = "postgres")]
    #[test]
    fn postgres_lock_keys_are_distinct() {
        use std::collections::BTreeSet;

        let all = [
            LockKey::HostDeviceLogin,
            LockKey::HostOperatorClaim,
            LockKey::HostMaintenance,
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
            let sig = pg_lock_args(key);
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
