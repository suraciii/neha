//! PostgreSQL query adaptation for the backend-neutral SQL strings.
//!
//! The SQLite and PostgreSQL backends keep the same operation bodies. This
//! module translates positional placeholders and the few SQLite spellings, and
//! adds an explicit `space_id` predicate to every Space-table statement. The
//! predicates are the application-level isolation boundary; row-level security
//! is a second, fail-closed boundary.

use sqlx::postgres::{PgArguments, PgConnection, PgPool, PgQueryResult, PgRow};
use sqlx::{Acquire, Arguments, Encode, Type};
use tokio::sync::OwnedSemaphorePermit;
use uuid::Uuid;

use super::schema::SPACE_TABLES;

pub(crate) enum Target<'a> {
    Pool(&'a PgPool),
    Connection(&'a mut PgConnection),
}

impl<'a> From<&'a PgPool> for Target<'a> {
    fn from(pool: &'a PgPool) -> Self {
        Self::Pool(pool)
    }
}

impl<'a> From<&'a mut PgConnection> for Target<'a> {
    fn from(connection: &'a mut PgConnection) -> Self {
        Self::Connection(connection)
    }
}

/// A PostgreSQL query with an optional Space scope.
pub struct PgQuery {
    sql: String,
    arguments: PgArguments,
    space_id: Option<Uuid>,
    fair: bool,
}

/// A PostgreSQL row query with an optional Space scope.
pub struct PgQueryAs<O> {
    sql: String,
    arguments: PgArguments,
    space_id: Option<Uuid>,
    fair: bool,
    output: std::marker::PhantomData<O>,
}

/// A PostgreSQL scalar query with an optional Space scope.
pub struct PgQueryScalar<O> {
    sql: String,
    arguments: PgArguments,
    space_id: Option<Uuid>,
    fair: bool,
    output: std::marker::PhantomData<O>,
}

impl PgQuery {
    fn new(sql: &str, space_id: Option<Uuid>) -> Self {
        Self::new_with_fairness(sql, space_id, true)
    }

    fn new_with_fairness(sql: &str, space_id: Option<Uuid>, fair: bool) -> Self {
        let (sql, scoped) = adapt_sql(sql);
        let mut arguments = PgArguments::default();
        if scoped {
            arguments
                .add(space_id.expect("a scoped query has a Space id"))
                .expect("Space id encoding");
        }
        Self {
            sql,
            arguments,
            space_id,
            fair,
        }
    }

    #[allow(dead_code)]
    fn new_raw(sql: &str, space_id: Uuid) -> Self {
        Self {
            sql: sql.to_owned(),
            arguments: PgArguments::default(),
            space_id: Some(space_id),
            fair: true,
        }
    }

    /// Adds one bound value.
    pub fn bind<'q, T>(mut self, value: T) -> Self
    where
        T: Encode<'q, sqlx::Postgres> + Type<sqlx::Postgres>,
    {
        self.arguments
            .add(value)
            .expect("PostgreSQL argument encoding");
        self
    }

    /// Executes a statement, committing a pool-backed transaction.
    pub async fn execute<'a>(
        self,
        executor: impl Into<Target<'a>>,
    ) -> Result<PgQueryResult, sqlx::Error> {
        let (sql, arguments, space_id, fair) = self.into_parts();
        match executor.into() {
            Target::Pool(pool) => {
                let _permit = acquire_permit(space_id, fair).await?;
                let mut connection = pool.acquire().await?;
                let mut transaction = connection.begin().await?;
                set_space(&mut transaction, space_id).await?;
                let result = sqlx::query_with(sqlx::AssertSqlSafe(sql), arguments)
                    .execute(&mut *transaction)
                    .await;
                finish(transaction, result).await
            }
            Target::Connection(connection) => {
                set_space(connection, space_id).await?;
                sqlx::query_with(sqlx::AssertSqlSafe(sql), arguments)
                    .execute(connection)
                    .await
            }
        }
    }

    /// Fetches one row.
    pub async fn fetch_one<'a>(
        self,
        executor: impl Into<Target<'a>>,
    ) -> Result<PgRow, sqlx::Error> {
        let (sql, arguments, space_id, fair) = self.into_parts();
        match executor.into() {
            Target::Pool(pool) => {
                let _permit = acquire_permit(space_id, fair).await?;
                let mut connection = pool.acquire().await?;
                let mut transaction = connection.begin().await?;
                set_space(&mut transaction, space_id).await?;
                let result = sqlx::query_with(sqlx::AssertSqlSafe(sql), arguments)
                    .fetch_one(&mut *transaction)
                    .await;
                finish(transaction, result).await
            }
            Target::Connection(connection) => {
                set_space(connection, space_id).await?;
                sqlx::query_with(sqlx::AssertSqlSafe(sql), arguments)
                    .fetch_one(connection)
                    .await
            }
        }
    }

    /// Fetches zero or one row.
    pub async fn fetch_optional<'a>(
        self,
        executor: impl Into<Target<'a>>,
    ) -> Result<Option<PgRow>, sqlx::Error> {
        let (sql, arguments, space_id, fair) = self.into_parts();
        match executor.into() {
            Target::Pool(pool) => {
                let _permit = acquire_permit(space_id, fair).await?;
                let mut connection = pool.acquire().await?;
                let mut transaction = connection.begin().await?;
                set_space(&mut transaction, space_id).await?;
                let result = sqlx::query_with(sqlx::AssertSqlSafe(sql), arguments)
                    .fetch_optional(&mut *transaction)
                    .await;
                finish(transaction, result).await
            }
            Target::Connection(connection) => {
                set_space(connection, space_id).await?;
                sqlx::query_with(sqlx::AssertSqlSafe(sql), arguments)
                    .fetch_optional(connection)
                    .await
            }
        }
    }

    /// Fetches every row.
    pub async fn fetch_all<'a>(
        self,
        executor: impl Into<Target<'a>>,
    ) -> Result<Vec<PgRow>, sqlx::Error> {
        let (sql, arguments, space_id, fair) = self.into_parts();
        match executor.into() {
            Target::Pool(pool) => {
                let _permit = acquire_permit(space_id, fair).await?;
                let mut connection = pool.acquire().await?;
                let mut transaction = connection.begin().await?;
                set_space(&mut transaction, space_id).await?;
                let result = sqlx::query_with(sqlx::AssertSqlSafe(sql), arguments)
                    .fetch_all(&mut *transaction)
                    .await;
                finish(transaction, result).await
            }
            Target::Connection(connection) => {
                set_space(connection, space_id).await?;
                sqlx::query_with(sqlx::AssertSqlSafe(sql), arguments)
                    .fetch_all(connection)
                    .await
            }
        }
    }

    fn into_parts(self) -> (String, PgArguments, Option<Uuid>, bool) {
        (self.sql, self.arguments, self.space_id, self.fair)
    }
}

impl<O> PgQueryAs<O>
where
    O: for<'r> sqlx::FromRow<'r, PgRow> + Send + Unpin,
{
    fn new(sql: &str, space_id: Option<Uuid>) -> Self {
        Self::new_with_fairness(sql, space_id, true)
    }

    fn new_with_fairness(sql: &str, space_id: Option<Uuid>, fair: bool) -> Self {
        let (sql, scoped) = adapt_sql(sql);
        let mut arguments = PgArguments::default();
        if scoped {
            arguments
                .add(space_id.expect("a scoped query has a Space id"))
                .expect("Space id encoding");
        }
        Self {
            sql,
            arguments,
            space_id,
            fair,
            output: std::marker::PhantomData,
        }
    }

    #[allow(dead_code)]
    fn new_raw(sql: &str, space_id: Uuid) -> Self {
        Self {
            sql: sql.to_owned(),
            arguments: PgArguments::default(),
            space_id: Some(space_id),
            fair: true,
            output: std::marker::PhantomData,
        }
    }

    /// Adds one bound value.
    pub fn bind<'q, T>(mut self, value: T) -> Self
    where
        T: Encode<'q, sqlx::Postgres> + Type<sqlx::Postgres>,
    {
        self.arguments
            .add(value)
            .expect("PostgreSQL argument encoding");
        self
    }

    /// Fetches zero or one typed row.
    pub async fn fetch_optional<'a>(
        self,
        executor: impl Into<Target<'a>>,
    ) -> Result<Option<O>, sqlx::Error> {
        let (sql, arguments, space_id, fair) = (self.sql, self.arguments, self.space_id, self.fair);
        match executor.into() {
            Target::Pool(pool) => {
                let _permit = acquire_permit(space_id, fair).await?;
                let mut connection = pool.acquire().await?;
                let mut transaction = connection.begin().await?;
                set_space(&mut transaction, space_id).await?;
                let result = sqlx::query_as_with::<_, O, _>(sqlx::AssertSqlSafe(sql), arguments)
                    .fetch_optional(&mut *transaction)
                    .await;
                finish(transaction, result).await
            }
            Target::Connection(connection) => {
                set_space(connection, space_id).await?;
                sqlx::query_as_with::<_, O, _>(sqlx::AssertSqlSafe(sql), arguments)
                    .fetch_optional(connection)
                    .await
            }
        }
    }

    /// Fetches one typed row.
    pub async fn fetch_one<'a>(self, executor: impl Into<Target<'a>>) -> Result<O, sqlx::Error> {
        let (sql, arguments, space_id, fair) = (self.sql, self.arguments, self.space_id, self.fair);
        match executor.into() {
            Target::Pool(pool) => {
                let _permit = acquire_permit(space_id, fair).await?;
                let mut connection = pool.acquire().await?;
                let mut transaction = connection.begin().await?;
                set_space(&mut transaction, space_id).await?;
                let result = sqlx::query_as_with::<_, O, _>(sqlx::AssertSqlSafe(sql), arguments)
                    .fetch_one(&mut *transaction)
                    .await;
                finish(transaction, result).await
            }
            Target::Connection(connection) => {
                set_space(connection, space_id).await?;
                sqlx::query_as_with::<_, O, _>(sqlx::AssertSqlSafe(sql), arguments)
                    .fetch_one(connection)
                    .await
            }
        }
    }
    /// Fetches every typed row.
    pub async fn fetch_all<'a>(
        self,
        executor: impl Into<Target<'a>>,
    ) -> Result<Vec<O>, sqlx::Error> {
        let (sql, arguments, space_id, fair) = (self.sql, self.arguments, self.space_id, self.fair);
        match executor.into() {
            Target::Pool(pool) => {
                let _permit = acquire_permit(space_id, fair).await?;
                let mut connection = pool.acquire().await?;
                let mut transaction = connection.begin().await?;
                set_space(&mut transaction, space_id).await?;
                let result = sqlx::query_as_with::<_, O, _>(sqlx::AssertSqlSafe(sql), arguments)
                    .fetch_all(&mut *transaction)
                    .await;
                finish(transaction, result).await
            }
            Target::Connection(connection) => {
                set_space(connection, space_id).await?;
                sqlx::query_as_with::<_, O, _>(sqlx::AssertSqlSafe(sql), arguments)
                    .fetch_all(connection)
                    .await
            }
        }
    }
}

impl<O> PgQueryScalar<O>
where
    O: Send + Unpin,
    for<'r> O: sqlx::Decode<'r, sqlx::Postgres> + Type<sqlx::Postgres>,
{
    fn new(sql: &str, space_id: Option<Uuid>) -> Self {
        Self::new_with_fairness(sql, space_id, true)
    }

    fn new_with_fairness(sql: &str, space_id: Option<Uuid>, fair: bool) -> Self {
        let (sql, scoped) = adapt_sql(sql);
        let mut arguments = PgArguments::default();
        if scoped {
            arguments
                .add(space_id.expect("a scoped query has a Space id"))
                .expect("Space id encoding");
        }
        Self {
            sql,
            arguments,
            space_id,
            fair,
            output: std::marker::PhantomData,
        }
    }

    #[allow(dead_code)]
    fn new_raw(sql: &str, space_id: Uuid) -> Self {
        Self {
            sql: sql.to_owned(),
            arguments: PgArguments::default(),
            space_id: Some(space_id),
            fair: true,
            output: std::marker::PhantomData,
        }
    }

    /// Adds one bound value.
    pub fn bind<'q, T>(mut self, value: T) -> Self
    where
        T: Encode<'q, sqlx::Postgres> + Type<sqlx::Postgres>,
    {
        self.arguments
            .add(value)
            .expect("PostgreSQL argument encoding");
        self
    }

    /// Fetches zero or one scalar.
    pub async fn fetch_optional<'a>(
        self,
        executor: impl Into<Target<'a>>,
    ) -> Result<Option<O>, sqlx::Error> {
        let (sql, arguments, space_id, fair) = (self.sql, self.arguments, self.space_id, self.fair);
        match executor.into() {
            Target::Pool(pool) => {
                let _permit = acquire_permit(space_id, fair).await?;
                let mut connection = pool.acquire().await?;
                let mut transaction = connection.begin().await?;
                set_space(&mut transaction, space_id).await?;
                let result =
                    sqlx::query_scalar_with::<_, O, _>(sqlx::AssertSqlSafe(sql), arguments)
                        .fetch_optional(&mut *transaction)
                        .await;
                finish(transaction, result).await
            }
            Target::Connection(connection) => {
                set_space(connection, space_id).await?;
                sqlx::query_scalar_with::<_, O, _>(sqlx::AssertSqlSafe(sql), arguments)
                    .fetch_optional(connection)
                    .await
            }
        }
    }

    /// Fetches one scalar.
    pub async fn fetch_one<'a>(self, executor: impl Into<Target<'a>>) -> Result<O, sqlx::Error> {
        let (sql, arguments, space_id, fair) = (self.sql, self.arguments, self.space_id, self.fair);
        match executor.into() {
            Target::Pool(pool) => {
                let _permit = acquire_permit(space_id, fair).await?;
                let mut connection = pool.acquire().await?;
                let mut transaction = connection.begin().await?;
                set_space(&mut transaction, space_id).await?;
                let result =
                    sqlx::query_scalar_with::<_, O, _>(sqlx::AssertSqlSafe(sql), arguments)
                        .fetch_one(&mut *transaction)
                        .await;
                finish(transaction, result).await
            }
            Target::Connection(connection) => {
                set_space(connection, space_id).await?;
                sqlx::query_scalar_with::<_, O, _>(sqlx::AssertSqlSafe(sql), arguments)
                    .fetch_one(connection)
                    .await
            }
        }
    }

    /// Fetches every scalar.
    pub async fn fetch_all<'a>(
        self,
        executor: impl Into<Target<'a>>,
    ) -> Result<Vec<O>, sqlx::Error> {
        let (sql, arguments, space_id, fair) = (self.sql, self.arguments, self.space_id, self.fair);
        match executor.into() {
            Target::Pool(pool) => {
                let _permit = acquire_permit(space_id, fair).await?;
                let mut connection = pool.acquire().await?;
                let mut transaction = connection.begin().await?;
                set_space(&mut transaction, space_id).await?;
                let result =
                    sqlx::query_scalar_with::<_, O, _>(sqlx::AssertSqlSafe(sql), arguments)
                        .fetch_all(&mut *transaction)
                        .await;
                finish(transaction, result).await
            }
            Target::Connection(connection) => {
                set_space(connection, space_id).await?;
                sqlx::query_scalar_with::<_, O, _>(sqlx::AssertSqlSafe(sql), arguments)
                    .fetch_all(connection)
                    .await
            }
        }
    }
}

/// Starts an unscoped PostgreSQL query.
pub fn pg_query(sql: &str) -> PgQuery {
    PgQuery::new(sql, None)
}

/// Starts a PostgreSQL row query.
pub fn pg_query_as<O>(sql: &str) -> PgQueryAs<O>
where
    O: for<'r> sqlx::FromRow<'r, PgRow> + Send + Unpin,
{
    PgQueryAs::new(sql, None)
}

/// Starts an unscoped PostgreSQL scalar query.
pub fn pg_query_scalar<O>(sql: &str) -> PgQueryScalar<O>
where
    O: Send + Unpin,
    for<'r> O: sqlx::Decode<'r, sqlx::Postgres> + Type<sqlx::Postgres>,
{
    PgQueryScalar::new(sql, None)
}

/// Starts a query explicitly scoped to one Space.
pub fn space_query(space_id: neha::id::Id, sql: &str) -> PgQuery {
    PgQuery::new(sql, Some(*space_id.as_uuid()))
}

/// Starts a native PostgreSQL statement without SQL adaptation.
///
/// The caller supplies every placeholder, including an explicit `space_id`
/// predicate. Execution still takes the fairness permit, starts a transaction
/// for pool targets, and sets the transaction-local RLS Space.
pub fn space_raw_query(space_id: neha::id::Id, sql: &str) -> PgQuery {
    PgQuery::new_raw(sql, *space_id.as_uuid())
}

/// Starts a native typed row query with the same RLS guarantees as
/// [`space_raw_query`].
#[allow(dead_code)]
pub fn space_raw_query_as<O>(space_id: neha::id::Id, sql: &str) -> PgQueryAs<O>
where
    O: for<'r> sqlx::FromRow<'r, PgRow> + Send + Unpin,
{
    PgQueryAs::new_raw(sql, *space_id.as_uuid())
}

/// Starts a native scalar query with the same RLS guarantees as
/// [`space_raw_query`].
#[allow(dead_code)]
pub fn space_raw_query_scalar<O>(space_id: neha::id::Id, sql: &str) -> PgQueryScalar<O>
where
    O: Send + Unpin,
    for<'r> O: sqlx::Decode<'r, sqlx::Postgres> + Type<sqlx::Postgres>,
{
    PgQueryScalar::new_raw(sql, *space_id.as_uuid())
}

/// Starts a scoped control-plane query that uses reserved pool capacity.
pub fn space_query_control(space_id: neha::id::Id, sql: &str) -> PgQuery {
    PgQuery::new_with_fairness(sql, Some(*space_id.as_uuid()), false)
}

/// Starts a row query explicitly scoped to one Space.
pub fn space_query_as<O>(space_id: neha::id::Id, sql: &str) -> PgQueryAs<O>
where
    O: for<'r> sqlx::FromRow<'r, PgRow> + Send + Unpin,
{
    PgQueryAs::new(sql, Some(*space_id.as_uuid()))
}

/// Starts a scalar query explicitly scoped to one Space.
pub fn space_query_scalar<O>(space_id: neha::id::Id, sql: &str) -> PgQueryScalar<O>
where
    O: Send + Unpin,
    for<'r> O: sqlx::Decode<'r, sqlx::Postgres> + Type<sqlx::Postgres>,
{
    PgQueryScalar::new(sql, Some(*space_id.as_uuid()))
}

async fn set_space(
    connection: &mut PgConnection,
    space_id: Option<Uuid>,
) -> Result<(), sqlx::Error> {
    if let Some(space_id) = space_id {
        sqlx::query("SELECT set_config('neha.space_id', $1, true)")
            .bind(space_id.to_string())
            .execute(connection)
            .await?;
    }
    Ok(())
}

async fn finish<T>(
    transaction: sqlx::Transaction<'_, sqlx::Postgres>,
    result: Result<T, sqlx::Error>,
) -> Result<T, sqlx::Error> {
    match result {
        Ok(value) => {
            transaction.commit().await?;
            Ok(value)
        }
        Err(error) => {
            let _ = transaction.rollback().await;
            Err(error)
        }
    }
}

async fn acquire_permit(
    space_id: Option<Uuid>,
    fair: bool,
) -> Result<Option<OwnedSemaphorePermit>, sqlx::Error> {
    let (Some(space_id), true) = (space_id, fair) else {
        return Ok(None);
    };
    let space_id = neha::id::Id::from_uuid(space_id).expect("Space ids are UUID version 7");
    super::space_semaphore(space_id)
        .clone()
        .acquire_owned()
        .await
        .map(Some)
        .map_err(|_| sqlx::Error::PoolClosed)
}

#[derive(Debug)]
struct Token<'a> {
    text: &'a str,
    start: usize,
    end: usize,
    depth: usize,
    scope: usize,
}

#[derive(Debug)]
struct Edit {
    start: usize,
    end: usize,
    replacement: String,
}

fn adapt_sql(sql: &str) -> (String, bool) {
    let mut sql = sql.replace("BEGIN IMMEDIATE", "BEGIN");
    let mut ignored_insert = false;
    if sql.contains("INSERT OR IGNORE") {
        sql = sql.replacen("INSERT OR IGNORE", "INSERT", 1);
        ignored_insert = true;
    }
    let tokens = tokenize(&sql);
    let mut edits = Vec::new();
    let mut scoped = false;

    for (index, token) in tokens.iter().enumerate() {
        if token.text.eq_ignore_ascii_case("SELECT")
            && let Some(next) = tokens.get(index + 1)
            && next.text == "1"
            && !tokens
                .get(index + 2)
                .is_some_and(|token| token.text == "::")
        {
            edits.push(Edit {
                start: next.start,
                end: next.end,
                replacement: "1::bigint".to_owned(),
            });
        }
    }

    for (index, token) in tokens.iter().enumerate() {
        if !token.text.eq_ignore_ascii_case("INTO") {
            continue;
        }
        let Some(_table) = tokens
            .get(index + 1)
            .filter(|token| is_space_table(token.text))
        else {
            continue;
        };
        scoped = true;
        let values = tokens
            .iter()
            .enumerate()
            .skip(index + 2)
            .find(|(_, candidate)| {
                candidate.depth == token.depth && candidate.text.eq_ignore_ascii_case("VALUES")
            })
            .map(|(position, _)| position);
        if let Some(values) = values {
            if let Some(columns_open) = indexed_column_open(&tokens, index + 2, values, token.depth)
            {
                edits.push(Edit {
                    start: columns_open.end,
                    end: columns_open.end,
                    replacement: "space_id, ".to_owned(),
                });
            }
            if let Some(values_open) = tokens
                .iter()
                .enumerate()
                .skip(values + 1)
                .find(|(_, candidate)| candidate.depth == token.depth && candidate.text == "(")
                .map(|(_, candidate)| candidate)
            {
                edits.push(Edit {
                    start: values_open.end,
                    end: values_open.end,
                    replacement: "$1, ".to_owned(),
                });
            }
        } else if let Some(select) = tokens
            .iter()
            .enumerate()
            .skip(index + 2)
            .find(|(_, candidate)| {
                candidate.depth == token.depth && candidate.text.eq_ignore_ascii_case("SELECT")
            })
            .map(|(_, candidate)| candidate)
        {
            if let Some(columns_open) =
                indexed_column_open(&tokens, index + 2, tokens.len(), token.depth)
            {
                edits.push(Edit {
                    start: columns_open.end,
                    end: columns_open.end,
                    replacement: "space_id, ".to_owned(),
                });
            }
            edits.push(Edit {
                start: select.end,
                end: select.end,
                replacement: " $1,".to_owned(),
            });
        }
    }

    let mut by_scope: std::collections::BTreeMap<usize, Vec<(usize, String)>> =
        std::collections::BTreeMap::new();
    for (index, token) in tokens.iter().enumerate() {
        let keyword = token.text.to_ascii_uppercase();
        if !matches!(keyword.as_str(), "FROM" | "JOIN" | "UPDATE") {
            continue;
        }
        let Some(table) = tokens
            .get(index + 1)
            .filter(|candidate| is_space_table(candidate.text))
        else {
            continue;
        };
        let alias = tokens
            .get(index + 2)
            .filter(|candidate| {
                candidate.depth == token.depth
                    && is_identifier(candidate.text)
                    && !is_clause(candidate.text)
            })
            .map_or_else(
                || table.text.to_owned(),
                |candidate| candidate.text.to_owned(),
            );
        by_scope
            .entry(token.scope)
            .or_default()
            .push((index, format!("{alias}.space_id = $1")));
        scoped = true;
    }

    for (scope, references) in by_scope {
        let first = references[0].0;
        let scope_depth = tokens[first].depth;
        let where_index = tokens
            .iter()
            .enumerate()
            .skip(first)
            .find(|(_, candidate)| {
                candidate.scope == scope && candidate.text.eq_ignore_ascii_case("WHERE")
            })
            .map(|(index, _)| index);
        let search_from = where_index.unwrap_or(first);
        let end = tokens
            .iter()
            .enumerate()
            .skip(search_from + 1)
            .find(|(_, candidate)| {
                candidate.depth < scope_depth
                    || (candidate.depth == scope_depth
                        && candidate.scope == scope
                        && matches!(
                            candidate.text.to_ascii_uppercase().as_str(),
                            "GROUP" | "ORDER" | "LIMIT" | "UNION" | "RETURNING" | "HAVING" | "FOR"
                        ))
            })
            .map_or(sql.len(), |(_, candidate)| candidate.start);
        let conditions = references
            .into_iter()
            .map(|(_, condition)| condition)
            .collect::<Vec<_>>()
            .join(" AND ");
        let replacement = if where_index.is_some() {
            format!(" AND {conditions} ")
        } else {
            format!(" WHERE {conditions} ")
        };
        edits.push(Edit {
            start: end,
            end,
            replacement,
        });
    }

    if ignored_insert {
        edits.push(Edit {
            start: sql.len(),
            end: sql.len(),
            replacement: " ON CONFLICT DO NOTHING".to_owned(),
        });
    }
    edits.sort_by(|left, right| {
        right
            .start
            .cmp(&left.start)
            .then_with(|| right.end.cmp(&left.end))
    });
    for edit in edits {
        sql.replace_range(edit.start..edit.end, &edit.replacement);
    }

    let first_parameter = if scoped { 2 } else { 1 };
    let sql = replace_placeholders(&sql, first_parameter);
    (sql, scoped)
}

fn indexed_column_open<'a>(
    tokens: &'a [Token<'a>],
    start: usize,
    end: usize,
    depth: usize,
) -> Option<&'a Token<'a>> {
    tokens
        .iter()
        .enumerate()
        .skip(start)
        .take(end.saturating_sub(start))
        .find(|(_, candidate)| candidate.depth == depth && candidate.text == "(")
        .map(|(_, candidate)| candidate)
}

fn tokenize(sql: &str) -> Vec<Token<'_>> {
    let bytes = sql.as_bytes();
    let mut tokens = Vec::new();
    let mut index = 0;
    let mut depth = 0_usize;
    let mut scopes = vec![0_usize];
    let mut next_scope = 1_usize;
    while index < bytes.len() {
        let byte = bytes[index];
        if byte.is_ascii_whitespace() {
            index += 1;
            continue;
        }
        let start = index;
        if byte == b'\'' || byte == b'"' {
            let quote = byte;
            index += 1;
            while index < bytes.len() {
                if bytes[index] == quote {
                    index += 1;
                    if index < bytes.len() && bytes[index] == quote {
                        index += 1;
                        continue;
                    }
                    break;
                }
                index += 1;
            }
        } else if byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'$' {
            index += 1;
            while index < bytes.len()
                && (bytes[index].is_ascii_alphanumeric()
                    || bytes[index] == b'_'
                    || bytes[index] == b'$')
            {
                index += 1;
            }
        } else if byte == b'?' {
            index += 1;
        } else {
            if byte == b')' {
                depth = depth.saturating_sub(1);
                scopes.pop();
            }
            index += 1;
            let scope = *scopes.last().unwrap_or(&0);
            tokens.push(Token {
                text: &sql[start..index],
                start,
                end: index,
                depth,
                scope,
            });
            if byte == b'(' {
                depth += 1;
                scopes.push(next_scope);
                next_scope += 1;
            }
            continue;
        }
        tokens.push(Token {
            text: &sql[start..index],
            start,
            end: index,
            depth,
            scope: *scopes.last().unwrap_or(&0),
        });
    }
    tokens
}

fn replace_placeholders(sql: &str, first: usize) -> String {
    let mut output = String::with_capacity(sql.len());
    let mut parameter = first;
    let mut quoted = false;
    let chars = sql.chars();
    for character in chars {
        if character == '\'' {
            quoted = !quoted;
            output.push(character);
            continue;
        }
        if character == '?' && !quoted {
            output.push('$');
            output.push_str(&parameter.to_string());
            parameter += 1;
            continue;
        }
        output.push(character);
    }
    output
}

fn is_space_table(text: &str) -> bool {
    SPACE_TABLES
        .iter()
        .any(|table| text.eq_ignore_ascii_case(table))
}

fn is_identifier(text: &str) -> bool {
    text.as_bytes()
        .first()
        .is_some_and(|byte| byte.is_ascii_alphabetic() || *byte == b'_')
}

fn is_clause(text: &str) -> bool {
    matches!(
        text.to_ascii_uppercase().as_str(),
        "SET"
            | "WHERE"
            | "ON"
            | "GROUP"
            | "ORDER"
            | "LIMIT"
            | "UNION"
            | "RETURNING"
            | "HAVING"
            | "FOR"
            | "VALUES"
            | "SELECT"
    )
}

#[cfg(test)]
mod tests {
    use super::{
        SPACE_TABLES, adapt_sql, space_raw_query, space_raw_query_as, space_raw_query_scalar,
    };

    #[test]
    fn raw_queries_keep_native_placeholders_and_space_scope() {
        let space = neha::id::Id::new();
        let query = space_raw_query(space, "SELECT $1::text, $2::bigint");
        assert_eq!(query.sql, "SELECT $1::text, $2::bigint");
        assert_eq!(query.space_id, Some(*space.as_uuid()));
        let query = space_raw_query_as::<(i64,)>(space, "SELECT $1::bigint");
        assert_eq!(query.sql, "SELECT $1::bigint");
        assert_eq!(query.space_id, Some(*space.as_uuid()));
        let query = space_raw_query_scalar::<i64>(space, "SELECT $1::bigint");
        assert_eq!(query.sql, "SELECT $1::bigint");
        assert_eq!(query.space_id, Some(*space.as_uuid()));
    }

    #[test]
    fn scopes_every_table_in_the_shared_space_catalog() {
        for table in SPACE_TABLES {
            let (sql, scoped) = adapt_sql(&format!("SELECT * FROM {table}"));
            assert!(scoped, "{table} lost its Space scope");
            assert!(
                sql.contains(&format!("{table}.space_id = $1")),
                "{table} lost its explicit predicate: {sql}"
            );
        }
    }

    #[test]
    fn scopes_reads_updates_deletes_and_inserts() {
        assert_eq!(
            adapt_sql("SELECT * FROM events WHERE seq > ? ORDER BY seq LIMIT ?").0,
            "SELECT * FROM events WHERE seq > $2  AND events.space_id = $1 ORDER BY seq LIMIT $3"
        );
        assert_eq!(
            adapt_sql("UPDATE meta SET value = ? WHERE key = ?").0,
            "UPDATE meta SET value = $2 WHERE key = $3 AND meta.space_id = $1 "
        );
        assert_eq!(
            adapt_sql("DELETE FROM space_secrets").0,
            "DELETE FROM space_secrets WHERE space_secrets.space_id = $1 "
        );
        assert_eq!(
            adapt_sql("UPDATE space_leases SET heartbeat_at = now() WHERE owner_id = ?").0,
            "UPDATE space_leases SET heartbeat_at = now() WHERE owner_id = $2 AND space_leases.space_id = $1 "
        );
        assert_eq!(
            adapt_sql("INSERT INTO meta (key, value) VALUES (?, ?)").0,
            "INSERT INTO meta (space_id, key, value) VALUES ($1, $2, $3)"
        );
        assert_eq!(
            adapt_sql(
                "INSERT INTO space_entities (kind, entity_id, dto_version, data_json, updated_seq) VALUES (?, ?, ?, ?, ?)"
            )
            .0,
            "INSERT INTO space_entities (space_id, kind, entity_id, dto_version, data_json, updated_seq) VALUES ($1, $2, $3, $4, $5, $6)"
        );
        assert_eq!(
            adapt_sql("UPDATE proj_messages SET text = ? WHERE message_id = ?").0,
            "UPDATE proj_messages SET text = $2 WHERE message_id = $3 AND proj_messages.space_id = $1 "
        );
    }

    #[test]
    fn scopes_joins_and_subqueries_at_their_own_depth() {
        assert_eq!(
            adapt_sql(
                "SELECT a.id FROM sessions s JOIN accounts a ON a.id = s.account_id WHERE s.id = ?"
            )
            .0,
            "SELECT a.id FROM sessions s JOIN accounts a ON a.id = s.account_id WHERE s.id = $2 AND s.space_id = $1 AND a.space_id = $1 "
        );
        assert_eq!(
            adapt_sql(
                "SELECT ? FROM accounts WHERE EXISTS (SELECT 1 FROM sessions WHERE account_id = ?)"
            )
            .0,
            "SELECT $2 FROM accounts WHERE EXISTS (SELECT 1::bigint FROM sessions WHERE account_id = $3 AND sessions.space_id = $1 ) AND accounts.space_id = $1 "
        );
    }

    #[test]
    fn translates_sqlite_insert_and_begin() {
        assert_eq!(
            adapt_sql("INSERT OR IGNORE INTO tokens (token_hash) VALUES (?)").0,
            "INSERT INTO tokens (space_id, token_hash) VALUES ($1, $2) ON CONFLICT DO NOTHING"
        );
        assert_eq!(adapt_sql("BEGIN IMMEDIATE").0, "BEGIN");
    }

    #[test]
    fn scopes_insert_select_without_a_values_clause() {
        assert_eq!(
            adapt_sql(
                "INSERT INTO accounts (id, display_name) SELECT ?, ? WHERE NOT EXISTS (SELECT 1 FROM accounts)"
            )
            .0,
            "INSERT INTO accounts (space_id, id, display_name) SELECT $1, $2, $3 WHERE NOT EXISTS (SELECT 1::bigint FROM accounts WHERE accounts.space_id = $1 )"
        );
    }
}
