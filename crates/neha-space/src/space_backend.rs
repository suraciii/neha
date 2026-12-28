//! Offline Space access for the hosting layer.
//!
//! SQLite keeps the database under a Space home. The hosting layer asks this
//! seam for the directory projection, restore cleanup, and one departing
//! Member's effect counts, so it never needs to know the database file name.
//! A PostgreSQL implementation answers the same questions from the shared
//! database, and both implementations share the [`DepartureImpact`] row
//! accounting with the live command plane.

use std::collections::{HashMap, HashSet};
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use futures_util::future::BoxFuture;
use neha::id::Id;
#[cfg(feature = "postgres")]
use neha::record::{Author, Event, EventData};
use neha::role::Role;
use neha::seq::Seq;
use sqlx::sqlite::SqliteConnectOptions;
use sqlx::{Connection as _, Row as _, SqliteConnection};

use crate::home::Home;
use crate::identity::Identity;
use neha_record::projection::{
    HydratedProjectionTrust, ProjectionMetadata, runtime_rebuild_refused,
};
use neha_record::state::{GroupMemberView, ReplayState, State};
use neha_record_sql::store::Store;

pub use neha::space_backend::{DepartureImpact, OfflineDirectory, SpaceBackend, SpaceBackendError};

impl From<crate::home::HomeError> for SpaceBackendError {
    fn from(error: crate::home::HomeError) -> Self {
        Self::Home(error.to_string())
    }
}

/// Maps a SQL backend failure into the pure Space backend error.
#[cfg(feature = "postgres")]
pub(crate) fn database<E: std::fmt::Display>(error: E) -> SpaceBackendError {
    SpaceBackendError::Database(error.to_string())
}

/// Maps a Record store failure into the pure Space backend error.
pub(crate) fn store<E: std::fmt::Display>(error: E) -> SpaceBackendError {
    SpaceBackendError::Store(error.to_string())
}

/// Maps a SQL-layer error through the Record store error it becomes.
#[cfg(feature = "postgres")]
pub(crate) fn sql<E: Into<neha_record_sql::store::StoreError>>(error: E) -> SpaceBackendError {
    SpaceBackendError::Store(error.into().to_string())
}

#[cfg(feature = "postgres")]
#[doc(hidden)]
pub mod postgres;

/// Decoded offline roster built from canonical `space_users` + `space_settings`.
#[derive(Default)]
pub(crate) struct OfflineRoster {
    roles: HashMap<Id, Role>,
}

impl OfflineRoster {
    pub(crate) fn from_canonical_rows(
        users: &[(String, String, i64)],
        settings: &[(String, i64)],
        projection_seq: Seq,
    ) -> Option<(Self, Option<Seq>)> {
        if settings.len() != 1 {
            return None;
        }
        let settings_seq = Seq::from_i64(settings[0].1)?;
        if settings_seq > projection_seq {
            return None;
        }
        let user_order: Vec<Id> = serde_json::from_str(&settings[0].0).ok()?;
        let mut roster = Self::default();
        let mut roster_seq: Option<Seq> = (settings_seq > Seq::ZERO).then_some(settings_seq);
        for (user_id, role_str, updated_seq) in users {
            let id: Id = user_id.parse().ok()?;
            let role: Role =
                serde_json::from_value(serde_json::Value::String(role_str.clone())).ok()?;
            let updated_seq = Seq::from_i64(*updated_seq)?;
            if updated_seq > projection_seq {
                return None;
            }
            if updated_seq > Seq::ZERO {
                roster_seq = Some(roster_seq.map_or(updated_seq, |cur| cur.max(updated_seq)));
            }
            if roster.roles.insert(id, role).is_some() {
                return None;
            }
        }
        let ordered: HashSet<Id> = user_order.iter().copied().collect();
        let current: HashSet<Id> = roster.roles.keys().copied().collect();
        if ordered.len() != user_order.len() || ordered != current {
            return None;
        }
        if roster.roles.values().filter(|role| role.owns()).count() > 1 {
            return None;
        }
        Some((roster, roster_seq))
    }

    /// Applies only the roster effect of one already decoded record event.
    #[cfg(feature = "postgres")]
    pub(crate) fn apply(&mut self, event: &Event) -> Option<()> {
        match event.kind.decode(&event.data).ok()? {
            EventData::UserJoined(data) => {
                let Author::User(user) = event.author else {
                    return None;
                };
                let role = data.role();
                if self.roles.contains_key(&user)
                    || (role.owns() && self.roles.values().any(|current| current.owns()))
                {
                    return None;
                }
                self.roles.insert(user, role);
            }
            EventData::UserUpdated(data) => {
                let Author::User(actor) = event.author else {
                    return None;
                };
                if !self.roles.get(&actor).is_some_and(|role| role.owns())
                    || !self.roles.get(&data.user).is_some_and(|role| !role.owns())
                {
                    return None;
                }
                self.roles.insert(data.user, data.role);
            }
            EventData::UserRemoved(data) => {
                let Author::User(user) = event.author else {
                    return None;
                };
                if data.user != user
                    || !self.roles.get(&user).is_some_and(|role| !role.owns())
                    || !self.roles.get(&data.owner).is_some_and(|role| role.owns())
                {
                    return None;
                }
                self.roles.remove(&user);
            }
            EventData::UserTransferred(data) => {
                let Author::User(owner) = event.author else {
                    return None;
                };
                if data.to == owner
                    || !self.roles.get(&owner).is_some_and(|role| role.owns())
                    || !self.roles.contains_key(&data.to)
                {
                    return None;
                }
                self.roles.insert(data.to, Role::Owner);
                self.roles.insert(owner, Role::Admin);
            }
            _ => {}
        }
        Some(())
    }

    pub(crate) fn into_roles(mut self) -> Vec<(Id, Role)> {
        let mut roles: Vec<_> = self.roles.drain().collect();
        roles.sort_by_key(|(id, _)| *id);
        roles
    }
}

/// Reuses the manifest's marker policy while allowing a non-ahead stale cursor.
pub(crate) fn offline_marker_seq(metadata: &ProjectionMetadata) -> Option<Seq> {
    let marker = metadata.projection_seq.as_deref()?;
    if marker.is_empty() || !marker.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let projection_seq = Seq::from_i64(marker.parse().ok()?)?;
    if projection_seq > metadata.last_seq || projection_seq < metadata.floor_seq {
        return None;
    }
    let at_marker = ProjectionMetadata {
        last_seq: projection_seq,
        ..metadata.clone()
    };
    at_marker
        .needs_cache_validation(neha_record_sql::schema::build_schema_version())
        .then_some(projection_seq)
}

/// The SQLite implementation of offline Space access.
#[derive(Clone, Debug)]
#[doc(hidden)]
pub struct SqliteSpaceBackend {
    spaces_root: PathBuf,
}

impl SqliteSpaceBackend {
    /// Creates the backend for `spaces/` under a hosting root.
    #[doc(hidden)]
    pub fn new(spaces_root: PathBuf) -> Self {
        Self { spaces_root }
    }

    fn space_path(&self, space_id: Id) -> PathBuf {
        self.spaces_root.join(space_id.to_string())
    }

    async fn open_read_only_db(path: &Path) -> Result<Option<SqliteConnection>, SpaceBackendError> {
        let metadata = std::fs::symlink_metadata(path).map_err(|error| {
            if error.kind() == io::ErrorKind::NotFound {
                SpaceBackendError::DirectoryUnavailable
            } else {
                SpaceBackendError::Io(error)
            }
        })?;
        if !metadata.file_type().is_dir() || metadata.file_type().is_symlink() {
            return Err(SpaceBackendError::DirectoryUnavailable);
        }
        let home = Home::resolve(path)?;
        home.validate_layout()?;
        let db_path = home.db_path();
        let db_meta = match std::fs::symlink_metadata(&db_path) {
            Ok(meta) => meta,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(SpaceBackendError::Io(error)),
        };
        if !db_meta.file_type().is_file() || db_meta.file_type().is_symlink() {
            return Ok(None);
        }
        let options = SqliteConnectOptions::new()
            .filename(&db_path)
            .read_only(true)
            .busy_timeout(Duration::from_secs(5));
        match SqliteConnection::connect_with(&options).await {
            Ok(connection) => Ok(Some(connection)),
            Err(_) => Ok(None),
        }
    }

    async fn read_sqlite_marker(
        connection: &mut SqliteConnection,
        space_id: Id,
    ) -> Result<Option<ProjectionMetadata>, sqlx::Error> {
        let version: i64 = sqlx::query_scalar("PRAGMA user_version")
            .fetch_one(&mut *connection)
            .await?;
        if version <= 0 || version > neha_record_sql::schema::SCHEMA_VERSION {
            return Ok(None);
        }
        let rows = sqlx::query(
            "SELECT key, value FROM meta WHERE key IN \
             ('last_seq', 'floor_seq', 'rebuild_cursor', 'projection_seq', \
             'hot_state_manifest_version', 'max_authority_kind_version', \
              'space_scope', 'min_reader_version')",
        )
        .fetch_all(&mut *connection)
        .await?;
        let mut last_seq = None;
        let mut floor_seq = Seq::ZERO;
        let mut rebuild_cursor = None;
        let mut projection_seq = None;
        let mut manifest_version = None;
        let mut max_authority_kind_version = None;
        let mut space_scope = None;
        let mut min_reader_version = None;
        for row in rows {
            let key: String = row.try_get("key")?;
            let value: String = row.try_get("value")?;
            match key.as_str() {
                "last_seq" => last_seq = parse_ascii_seq(&value),
                "floor_seq" => {
                    let Some(parsed) = parse_ascii_seq(&value) else {
                        return Ok(None);
                    };
                    floor_seq = parsed;
                }
                "rebuild_cursor" => {
                    let Some(parsed) = parse_ascii_seq(&value) else {
                        return Ok(None);
                    };
                    rebuild_cursor = Some(parsed);
                }
                "projection_seq" => projection_seq = Some(value),
                "hot_state_manifest_version" => manifest_version = Some(value),
                "max_authority_kind_version" => max_authority_kind_version = Some(value),
                "space_scope" => space_scope = Some(value),
                "min_reader_version" => min_reader_version = Some(value),
                _ => {}
            }
        }
        if let Some(raw) = min_reader_version {
            let Ok(reader_version) = raw.parse::<i64>() else {
                return Ok(None);
            };
            if reader_version > neha_record_sql::schema::SCHEMA_VERSION {
                return Ok(None);
            }
        }
        if space_scope.as_deref() != Some(space_id.to_string().as_str()) {
            return Ok(None);
        }
        let Some(last_seq) = last_seq else {
            return Ok(None);
        };
        Ok(Some(ProjectionMetadata {
            last_seq,
            floor_seq,
            rebuild_cursor,
            projection_seq,
            manifest_version,
            max_authority_kind_version,
            hot_projections: None,
            has_projection_rows: None,
        }))
    }

    async fn read_directory_direct(
        path: &Path,
        space_id: Id,
    ) -> Result<Option<OfflineDirectory>, SpaceBackendError> {
        let Some(mut connection) = Self::open_read_only_db(path).await? else {
            return Ok(None);
        };
        let Ok(mut transaction) = connection.begin().await else {
            return Ok(None);
        };
        let direct = async {
            let Ok(Some(metadata)) = Self::read_sqlite_marker(&mut transaction, space_id).await
            else {
                return None;
            };
            let projection_seq = offline_marker_seq(&metadata)?;
            if projection_seq != metadata.last_seq {
                return None;
            }
            let v52_tables: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM sqlite_master \
                 WHERE type = 'table' AND name IN ('space_users', 'space_settings')",
            )
            .fetch_one(&mut *transaction)
            .await
            .ok()?;
            if v52_tables != 2 {
                return None;
            }
            let users: Vec<(String, String, i64)> = sqlx::query_as(
                "SELECT user_id, role, updated_seq FROM space_users ORDER BY user_id",
            )
            .fetch_all(&mut *transaction)
            .await
            .ok()?;
            let settings: Vec<(String, i64)> = sqlx::query_as(
                "SELECT user_order_json, updated_seq FROM space_settings \
                 WHERE singleton = 'singleton'",
            )
            .fetch_all(&mut *transaction)
            .await
            .ok()?;
            let (roster, roster_seq) =
                OfflineRoster::from_canonical_rows(&users, &settings, projection_seq)?;
            let identity_rows =
                sqlx::query("SELECT subject, account_id FROM account_identities WHERE issuer = ?")
                    .bind(crate::seam::DELEGATED_ISSUER)
                    .fetch_all(&mut *transaction)
                    .await
                    .ok()?;
            let mut accounts = HashMap::with_capacity(identity_rows.len());
            for row in identity_rows {
                let subject: String = row.try_get("subject").ok()?;
                let account_id: String = row.try_get("account_id").ok()?;
                let account_id: Id = account_id.parse().ok()?;
                accounts.insert(subject, account_id);
            }
            Some(OfflineDirectory {
                roles: roster.into_roles(),
                accounts,
                roster_seq,
            })
        }
        .await;
        let _ = transaction.commit().await;
        Ok(direct)
    }

    async fn read_roster_watermark(
        path: &Path,
        space_id: Id,
    ) -> Result<Option<Seq>, SpaceBackendError> {
        let Some(mut connection) = Self::open_read_only_db(path).await? else {
            return Ok(None);
        };
        let Ok(mut transaction) = connection.begin().await else {
            return Ok(None);
        };
        let watermark = async {
            let Ok(Some(metadata)) = Self::read_sqlite_marker(&mut transaction, space_id).await
            else {
                return None;
            };
            let projection_seq = offline_marker_seq(&metadata)?;
            if projection_seq != metadata.last_seq {
                return None;
            }
            let v52_tables: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM sqlite_master \
                 WHERE type = 'table' AND name IN ('space_users', 'space_settings')",
            )
            .fetch_one(&mut *transaction)
            .await
            .ok()?;
            if v52_tables != 2 {
                return None;
            }
            let raw_seq: i64 = sqlx::query_scalar(
                "SELECT MAX( \
                   COALESCE((SELECT MAX(updated_seq) FROM space_users), 0), \
                   COALESCE((SELECT MAX(updated_seq) FROM space_settings WHERE singleton = 'singleton'), 0) \
                 )",
            )
            .fetch_one(&mut *transaction)
            .await
            .ok()?;
            let seq = Seq::from_i64(raw_seq)?;
            (seq > Seq::ZERO && seq <= metadata.last_seq).then_some(seq)
        }
        .await;
        let _ = transaction.commit().await;
        Ok(watermark)
    }
}

impl SpaceBackend for SqliteSpaceBackend {
    fn directory_available(
        &self,
        space_id: Id,
    ) -> BoxFuture<'static, Result<bool, SpaceBackendError>> {
        let path = self.space_path(space_id);
        let spaces_root = self.spaces_root.clone();
        Box::pin(async move {
            let metadata = match tokio::fs::symlink_metadata(&path).await {
                Ok(metadata) => metadata,
                Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
                Err(error) => return Err(SpaceBackendError::Io(error)),
            };
            if !metadata.file_type().is_dir() || metadata.file_type().is_symlink() {
                return Ok(false);
            }
            let Some(root) = spaces_root.parent() else {
                return Ok(false);
            };
            let root = tokio::fs::canonicalize(root)
                .await
                .map_err(|_| SpaceBackendError::DirectoryUnavailable)?;
            let spaces_root = tokio::fs::canonicalize(&spaces_root)
                .await
                .map_err(|_| SpaceBackendError::DirectoryUnavailable)?;
            let canonical = tokio::fs::canonicalize(&path)
                .await
                .map_err(|_| SpaceBackendError::DirectoryUnavailable)?;
            Ok(spaces_root.parent() == Some(root.as_path())
                && canonical == spaces_root.join(space_id.to_string()))
        })
    }

    fn read_directory(
        &self,
        space_id: Id,
    ) -> BoxFuture<'static, Result<OfflineDirectory, SpaceBackendError>> {
        let path = self.space_path(space_id);
        Box::pin(async move {
            if let Some(direct) = Self::read_directory_direct(&path, space_id).await? {
                return Ok(direct);
            }
            let metadata = std::fs::symlink_metadata(&path).map_err(|error| {
                if error.kind() == io::ErrorKind::NotFound {
                    SpaceBackendError::DirectoryUnavailable
                } else {
                    SpaceBackendError::Io(error)
                }
            })?;
            if !metadata.file_type().is_dir() || metadata.file_type().is_symlink() {
                return Err(SpaceBackendError::DirectoryUnavailable);
            }
            let home = Home::resolve(path)?;
            let store = Store::open_with_space(&home, Some(&space_id.to_string()))
                .await
                .map_err(crate::space_backend::store)?;
            let mut state = ReplayState::default();
            store
                .replay(&mut state)
                .await
                .map_err(crate::space_backend::store)?;
            let roles = state
                .users
                .values()
                .map(|user| (user.id, user.role))
                .collect();
            let identity = Identity::open(&home).await?;
            let accounts = identity
                .delegated_accounts(crate::seam::DELEGATED_ISSUER)
                .await?;

            Ok(OfflineDirectory {
                roles,
                accounts,
                roster_seq: None,
            })
        })
    }

    fn landing_title(
        &self,
        space_id: Id,
        kind: &str,
        landing_id: Id,
    ) -> BoxFuture<'static, Result<Option<String>, SpaceBackendError>> {
        let path = self.space_path(space_id);
        let kind = kind.to_owned();
        Box::pin(async move {
            let sql = match kind.as_str() {
                "board" => "SELECT name FROM boards WHERE board_id = ? AND archived = 0",
                "group" => "SELECT name FROM groups WHERE group_id = ? AND archived = 0",
                "bot" => "SELECT name FROM bots WHERE bot_id = ?",
                _ => return Ok(None),
            };
            let mut connection = match Self::open_read_only_db(&path).await {
                Ok(Some(connection)) => connection,
                Ok(None) | Err(SpaceBackendError::DirectoryUnavailable) => return Ok(None),
                Err(error) => return Err(error),
            };
            let name: Option<String> = sqlx::query_scalar(sql)
                .bind(landing_id.to_string())
                .fetch_optional(&mut connection)
                .await
                .ok()
                .flatten();
            Ok(name)
        })
    }

    fn roster_watermark(
        &self,
        space_id: Id,
    ) -> BoxFuture<'static, Result<Option<Seq>, SpaceBackendError>> {
        let path = self.space_path(space_id);
        Box::pin(async move { Self::read_roster_watermark(&path, space_id).await })
    }

    fn roster_watermarks(
        &self,
        spaces: &[Id],
    ) -> BoxFuture<'static, Result<HashMap<Id, Seq>, SpaceBackendError>> {
        let mut unique = Vec::with_capacity(spaces.len());
        let mut seen = HashSet::with_capacity(spaces.len());
        for &space_id in spaces {
            if seen.insert(space_id) {
                unique.push((space_id, self.space_path(space_id)));
            }
        }
        Box::pin(async move {
            let mut watermarks = HashMap::with_capacity(unique.len());
            for (space_id, path) in unique {
                match Self::read_roster_watermark(&path, space_id).await {
                    Ok(Some(seq)) => {
                        watermarks.insert(space_id, seq);
                    }
                    Ok(None) | Err(SpaceBackendError::DirectoryUnavailable) => {}
                    Err(error) => return Err(error),
                }
            }
            Ok(watermarks)
        })
    }

    fn departure_impact(
        &self,
        space_id: Id,
        subject: &str,
    ) -> BoxFuture<'static, Result<DepartureImpact, SpaceBackendError>> {
        let path = self.space_path(space_id);
        let subject = subject.to_owned();
        Box::pin(async move {
            let home = Home::resolve(path)?;
            let store = Store::open_with_space(&home, Some(&space_id.to_string()))
                .await
                .map_err(crate::space_backend::store)?;
            let identity = Identity::open(&home).await?;
            let Some(account) = identity
                .delegated_account(crate::seam::DELEGATED_ISSUER, &subject)
                .await?
            else {
                return Ok(DepartureImpact::default());
            };
            let metadata = store
                .projection_metadata()
                .await
                .map_err(crate::space_backend::store)?;
            match metadata.trust_and_hydrate(store.build_schema_version()) {
                HydratedProjectionTrust::Fresh => Ok(DepartureImpact::default()),
                HydratedProjectionTrust::Trusted(state) => {
                    let mut tally = DeparturePageTally::new(&state, account.id);
                    let reader = store.reader();
                    tally_owned_departure_pages(&reader, account.id, &mut tally)
                        .await
                        .map_err(crate::space_backend::store)?;
                    let containers = departure_orphan_task_containers(&state, account.id);
                    let mut impact = tally.finish(&state);
                    impact.open_tasks_to_cancel = Some(
                        count_departing_tasks_to_cancel(&reader, &containers, account.id)
                            .await
                            .map_err(crate::space_backend::store)?,
                    );
                    Ok(impact)
                }
                HydratedProjectionTrust::CatchUp { state, from_seq } => {
                    let (state, _) = store
                        .catch_up_projections(*state, from_seq)
                        .await
                        .map_err(crate::space_backend::store)?;
                    let mut tally = DeparturePageTally::new(&state, account.id);
                    let reader = store.reader();
                    tally_owned_departure_pages(&reader, account.id, &mut tally)
                        .await
                        .map_err(crate::space_backend::store)?;
                    let containers = departure_orphan_task_containers(&state, account.id);
                    let mut impact = tally.finish(&state);
                    impact.open_tasks_to_cancel = Some(
                        count_departing_tasks_to_cancel(&reader, &containers, account.id)
                            .await
                            .map_err(crate::space_backend::store)?,
                    );
                    Ok(impact)
                }
                HydratedProjectionTrust::Rebuild(reason) => {
                    if !store.runtime_projection_rebuild_supported() {
                        tracing::error!(
                            target: "neha::startup",
                            event = "projection.rebuild_refused",
                            reason = %reason,
                            "refusing runtime seq0 projection replay for departure impact"
                        );
                        return Err(crate::space_backend::store(runtime_rebuild_refused(
                            &reason,
                        )));
                    }
                    // SQLite replays its local cache from seq0 to rebuild
                    // projections; PostgreSQL uses PgSpaceBackend and never
                    // reaches this branch.
                    let mut state = ReplayState::default();
                    store
                        .replay(&mut state)
                        .await
                        .map_err(crate::space_backend::store)?;
                    Ok(departure_impact_for_state(&state, account.id))
                }
                HydratedProjectionTrust::Corrupt(reason) => Err(crate::space_backend::store(
                    neha_record_sql::store::StoreError::Corrupt(reason),
                )),
            }
        })
    }

    fn prepare_restore(&self, space_id: Id) -> BoxFuture<'static, Result<u64, SpaceBackendError>> {
        let path = self.space_path(space_id);
        Box::pin(async move {
            let metadata = std::fs::symlink_metadata(&path).map_err(|error| {
                if error.kind() == io::ErrorKind::NotFound {
                    SpaceBackendError::DirectoryUnavailable
                } else {
                    SpaceBackendError::Io(error)
                }
            })?;
            if !metadata.file_type().is_dir() || metadata.file_type().is_symlink() {
                return Err(SpaceBackendError::DirectoryUnavailable);
            }
            let home = Home::resolve(path)?;
            crate::deployment::prepare_restored_credentials(
                home.root(),
                Some(&space_id.to_string()),
            )
            .await
            .map_err(crate::space_backend::store)?;
            remove_worker_tokens(home.root()).await?;
            Ok(0)
        })
    }
}

/// Removes legacy Worker token files after their database rows are gone.
async fn remove_worker_tokens(root: &Path) -> Result<(), SpaceBackendError> {
    let state = root.join("state");
    match tokio::fs::symlink_metadata(&state).await {
        Ok(metadata) if metadata.file_type().is_dir() => {}
        Ok(_) => {
            return Err(crate::space_backend::store(
                neha_record_sql::store::StoreError::Corrupt(
                    "the restored Space Worker state is not a real directory".to_owned(),
                ),
            ));
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    }
    let directory = state.join("workers");
    let metadata = match tokio::fs::symlink_metadata(&directory).await {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    if !metadata.file_type().is_dir() || metadata.file_type().is_symlink() {
        return Err(crate::space_backend::store(
            neha_record_sql::store::StoreError::Corrupt(
                "the restored Space Worker state is not a real directory".to_owned(),
            ),
        ));
    }
    let mut entries = tokio::fs::read_dir(&directory).await?;
    while let Some(entry) = entries.next_entry().await? {
        let path = entry.path();
        if path
            .extension()
            .is_some_and(|extension| extension == "token")
        {
            tokio::fs::remove_file(path).await?;
        }
    }
    Ok(())
}

pub(crate) struct DepartureBotRow<'a> {
    pub id: Id,
    pub owner: Id,
    pub access: &'a neha::record::BotAccess,
}

pub(crate) struct DepartureAutomationRow {
    pub bot: Id,
    pub creator: Id,
}

pub(crate) struct DepartureGroupRow<'a> {
    pub group: Id,
    pub owner: Id,
    pub members: &'a [GroupMemberView],
    pub everyone: Option<neha::record::GroupRole>,
}

pub(crate) struct DepartureBoardRow<'a> {
    pub board: Id,
    pub owner: Id,
    pub standalone: bool,
    pub members: &'a [GroupMemberView],
    pub everyone: Option<neha::record::GroupRole>,
}

pub(crate) struct DeparturePageRow<'a> {
    pub owner: Id,
    pub access: &'a neha::record::PageAccess,
    pub source_chat: Id,
    pub read_only: bool,
}

/// One open Task the departing Member owns, reduced to the facts that decide
/// whether it becomes unclaimable.
pub(crate) struct DepartureTaskRow {
    pub group: Id,
    pub owner: Id,
    pub state: neha::record::TaskState,
}

pub(crate) fn departure_board_is_shared(
    owner: Id,
    everyone: Option<neha::record::GroupRole>,
    members: &[GroupMemberView],
) -> bool {
    everyone.is_some()
        || members.iter().any(
            |member| matches!(member.member, neha::record::GroupMemberRef::User { id } if id != owner),
        )
}

/// Whether a Group loses the departing Member's Post role after `UserRemoved`.
///
/// A Group whose Owner leaves with no remaining User member is deleted;
/// otherwise the departing Member keeps only an `Everyone` Grant, if any.
fn departure_group_loses_post(group: &DepartureGroupRow<'_>, account: Id) -> bool {
    use neha::record::{GroupMemberRef, GroupRole};
    let vanishes = group.owner == account
        && !group
            .members
            .iter()
            .any(|member| matches!(member.member, GroupMemberRef::User { id } if id != account));
    vanishes
        || !group
            .everyone
            .is_some_and(|role| role.includes(GroupRole::Post))
}

/// Whether a standalone Board keeps the departing Member's Post role through
/// an `Everyone` Grant after `UserRemoved`.
///
/// A solo Board is deleted with its Owner (and its Tasks with it), so only a
/// shared Board whose `Everyone` role lacks Post loses the Member's access.
fn departure_board_loses_post(board: &DepartureBoardRow<'_>) -> bool {
    use neha::record::GroupRole;
    board.standalone
        && departure_board_is_shared(board.owner, board.everyone, board.members)
        && !board
            .everyone
            .is_some_and(|role| role.includes(GroupRole::Post))
}

fn departure_task_is_orphan_row(
    task: &DepartureTaskRow,
    groups: &[DepartureGroupRow<'_>],
    boards: &[DepartureBoardRow<'_>],
    account: Id,
) -> bool {
    if task.owner != account || !departure_task_is_open(task.state) {
        return false;
    }
    if let Some(group) = groups.iter().find(|group| group.group == task.group) {
        return departure_group_loses_post(group, account);
    }
    boards
        .iter()
        .find(|board| board.board == task.group)
        .is_some_and(departure_board_loses_post)
}

/// Returns the containers where the departing Member's unfinished Tasks
/// become unclaimable, read from the live Hot `State`.
pub(crate) fn departure_orphan_task_containers(state: &State, account: Id) -> HashSet<Id> {
    use neha::record::{GroupMemberRef, GroupRole};
    let mut containers = HashSet::new();
    for group in state.groups.values() {
        let vanishes = group.owner == account
            && !group.members.iter().any(
                |member| matches!(member.member, GroupMemberRef::User { id } if id != account),
            );
        let keeps_post = group
            .everyone
            .is_some_and(|role| role.includes(GroupRole::Post));
        if vanishes || !keeps_post {
            containers.insert(group.id);
        }
    }
    for board in state.boards.values() {
        if board.standalone
            && departure_board_is_shared(board.owner, board.everyone, &board.members)
            && !board
                .everyone
                .is_some_and(|role| role.includes(GroupRole::Post))
        {
            containers.insert(board.board);
        }
    }
    containers
}

/// Whether a Task state is still open when its owner leaves: `Waiting` and
/// `Ready` stay queued for the membership commit, while a bound `Claimed` or
/// `Blocked` claim is canceled by the stop transaction that ends it.
pub(crate) fn departure_task_is_open(state: neha::record::TaskState) -> bool {
    matches!(
        state,
        neha::record::TaskState::Draft
            | neha::record::TaskState::Waiting
            | neha::record::TaskState::Ready
            | neha::record::TaskState::Claimed
            | neha::record::TaskState::Blocked
    )
}

/// Whether one Task is canceled when the Member leaves: open, owned by them,
/// and inside a container they lose Post permission in.
pub(crate) fn departure_task_is_orphan(
    task: &neha_record::state::TaskView,
    containers: &HashSet<Id>,
    account: Id,
) -> bool {
    task.owner == account && departure_task_is_open(task.state) && containers.contains(&task.group)
}

/// Whether one Task is still `Waiting` or `Ready` for the membership-commit
/// cancellation. Bound claims are canceled by the stop transaction instead.
pub(crate) fn departure_task_is_pending_orphan(
    task: &neha_record::state::TaskView,
    containers: &HashSet<Id>,
    account: Id,
) -> bool {
    task.owner == account
        && matches!(
            task.state,
            neha::record::TaskState::Draft
                | neha::record::TaskState::Waiting
                | neha::record::TaskState::Ready
        )
        && containers.contains(&task.group)
}

/// Counts the departing Member's open Tasks in the containers they will lose
/// Post permission in, including bound claims the stop transaction cancels.
pub(crate) async fn count_departing_tasks_to_cancel(
    reader: &neha_record_sql::store::StoreReader,
    containers: &HashSet<Id>,
    account: Id,
) -> Result<usize, neha_record_sql::store::StoreError> {
    if containers.is_empty() {
        return Ok(0);
    }
    let mut groups: Vec<Id> = containers.iter().copied().collect();
    groups.sort_unstable();
    let tasks = reader.tasks_for_groups(&groups, false).await?;
    Ok(tasks
        .iter()
        .filter(|task| departure_task_is_orphan(task, containers, account))
        .count())
}

fn departure_page_is_private(
    access: &neha::record::PageAccess,
    source_chat: Id,
    solo_boards: &HashSet<Id>,
) -> bool {
    *access == neha::record::PageAccess::OwnerOnly
        || (*access == neha::record::PageAccess::Board && solo_boards.contains(&source_chat))
}

/// Counts departure Page effects while Pages arrive in bounded batches.
///
/// The live `State` supplies the solo Boards that decide whether a Board Page
/// is private; each batch contributes counts only, so a large owner's Pages
/// never stay resident in one result set.
pub(crate) struct DeparturePageTally {
    account: Id,
    solo_boards: HashSet<Id>,
    shared_pages_to_archive: usize,
    private_pages_deleted: usize,
}

impl DeparturePageTally {
    /// Starts a tally for `account` from the live `State`'s Boards.
    pub(crate) fn new(state: &State, account: Id) -> Self {
        let solo_boards = state
            .boards
            .values()
            .filter(|board| {
                board.standalone
                    && board.owner == account
                    && !departure_board_is_shared(board.owner, board.everyone, &board.members)
            })
            .map(|board| board.board)
            .collect();
        Self::from_solo_boards(account, solo_boards)
    }

    /// Starts a tally whose solo Boards were already derived from rows.
    pub(crate) fn from_solo_boards(account: Id, solo_boards: HashSet<Id>) -> Self {
        Self {
            account,
            solo_boards,
            shared_pages_to_archive: 0,
            private_pages_deleted: 0,
        }
    }

    /// Adds one Page row to the running departure counts.
    pub(crate) fn add_page(
        &mut self,
        owner: Id,
        access: &neha::record::PageAccess,
        source_chat: Id,
        read_only: bool,
    ) {
        if owner != self.account {
            return;
        }
        if departure_page_is_private(access, source_chat, &self.solo_boards) {
            self.private_pages_deleted += 1;
        } else if !read_only {
            self.shared_pages_to_archive += 1;
        }
    }

    /// Adds one batch of Pages to the running departure counts.
    pub(crate) fn add_pages<'a>(
        &mut self,
        pages: impl IntoIterator<Item = &'a neha::surface::PageView>,
    ) {
        for page in pages {
            self.add_page(page.owner, &page.access, page.chat, page.read_only);
        }
    }

    /// Completes the counts against the live `State`'s non-Page rows.
    pub(crate) fn finish(self, state: &State) -> DepartureImpact {
        let impact = departure_impact_for_state_rows(
            state,
            self.account,
            std::iter::empty(),
            std::iter::empty(),
        );
        self.finish_with(impact)
    }

    /// Applies the tallied Page counts to an impact computed from other rows.
    pub(crate) fn finish_with(self, mut impact: DepartureImpact) -> DepartureImpact {
        impact.shared_pages_to_archive = self.shared_pages_to_archive;
        impact.private_pages_deleted = self.private_pages_deleted;
        impact
    }
}

/// Feeds every Page `account` owns from bounded keyset SQL windows into `tally`.
pub(crate) async fn tally_owned_departure_pages(
    reader: &neha_record_sql::store::StoreReader,
    account: Id,
    tally: &mut DeparturePageTally,
) -> Result<(), neha_record_sql::store::StoreError> {
    let mut after = None;
    loop {
        let window = reader
            .pages_by_owner_page(account, after, neha_record::store::read::READ_BATCH_ROWS)
            .await?;
        tally.add_pages(&window.pages);
        match window.next {
            Some(next) => after = Some(next),
            None => break,
        }
    }
    Ok(())
}

fn departure_impact_for_state_rows<'a, P, T>(
    state: &'a State,
    account: Id,
    pages: P,
    tasks: T,
) -> DepartureImpact
where
    P: IntoIterator<Item = DeparturePageRow<'a>>,
    T: IntoIterator<Item = DepartureTaskRow>,
{
    departure_impact_for_rows(
        state.bots.values().map(|bot| DepartureBotRow {
            id: bot.id,
            owner: bot.owner,
            access: &bot.access,
        }),
        state
            .automation
            .values()
            .map(|work| DepartureAutomationRow {
                bot: work.bot,
                creator: work.creator,
            }),
        state.groups.values().map(|group| DepartureGroupRow {
            group: group.id,
            owner: group.owner,
            members: &group.members,
            everyone: group.everyone,
        }),
        state.boards.values().map(|board| DepartureBoardRow {
            board: board.board,
            owner: board.owner,
            standalone: board.standalone,
            members: &board.members,
            everyone: board.everyone,
        }),
        pages,
        tasks,
        account,
    )
}

/// Counts one Account's departure effects from a replayed projection.
pub(crate) fn departure_impact_for_state(state: &ReplayState, account: Id) -> DepartureImpact {
    let cold = state.cold();
    departure_impact_for_state_rows(
        state,
        account,
        cold.page_acls_iter().map(|(_, acl)| DeparturePageRow {
            owner: acl.owner,
            access: &acl.access,
            source_chat: acl.source_chat,
            read_only: acl.read_only,
        }),
        state.tasks().map(|task| DepartureTaskRow {
            group: task.group,
            owner: task.owner,
            state: task.state,
        }),
    )
}

/// Counts departure effects from the same rows used by the replayed State.
pub(crate) fn departure_impact_for_rows<'a, B, S, G, D, P, T>(
    bots: B,
    automation: S,
    groups: G,
    boards: D,
    pages: P,
    tasks: T,
    account: Id,
) -> DepartureImpact
where
    B: IntoIterator<Item = DepartureBotRow<'a>>,
    S: IntoIterator<Item = DepartureAutomationRow>,
    G: IntoIterator<Item = DepartureGroupRow<'a>>,
    D: IntoIterator<Item = DepartureBoardRow<'a>>,
    P: IntoIterator<Item = DeparturePageRow<'a>>,
    T: IntoIterator<Item = DepartureTaskRow>,
{
    use neha::record::{BotAccess, GroupMemberRef};
    let bots: Vec<DepartureBotRow<'a>> = bots.into_iter().collect();
    let groups: Vec<DepartureGroupRow<'a>> = groups.into_iter().collect();
    let boards: Vec<DepartureBoardRow<'a>> = boards.into_iter().collect();
    let owned_bots: Vec<&DepartureBotRow> =
        bots.iter().filter(|bot| bot.owner == account).collect();
    let shared_bots = owned_bots
        .iter()
        .filter(|bot| bot.access != &BotAccess::OwnerOnly)
        .count();
    let affected_other_automations = automation
        .into_iter()
        .filter(|work| work.creator != account && owned_bots.iter().any(|bot| bot.id == work.bot))
        .count();
    let solo_boards: std::collections::HashSet<Id> = boards
        .iter()
        .filter(|board| {
            board.standalone
                && board.owner == account
                && !departure_board_is_shared(board.owner, board.everyone, board.members)
        })
        .map(|board| board.board)
        .collect();
    let mut shared_pages_to_archive = 0usize;
    let mut private_pages_deleted = 0usize;
    for page in pages {
        if page.owner != account {
            continue;
        }
        if departure_page_is_private(page.access, page.source_chat, &solo_boards) {
            private_pages_deleted += 1;
        } else if !page.read_only {
            shared_pages_to_archive += 1;
        }
    }
    let groups_needing_successor = groups
        .iter()
        .filter(|group| {
            group.owner == account
                && group.members.iter().any(
                    |member| matches!(member.member, GroupMemberRef::User { id } if id != account),
                )
        })
        .count()
        + boards
            .iter()
            .filter(|board| {
                board.standalone
                    && board.owner == account
                    && departure_board_is_shared(board.owner, board.everyone, board.members)
            })
            .count();
    let open_tasks_to_cancel = tasks
        .into_iter()
        .filter(|task| departure_task_is_orphan_row(task, &groups, &boards, account))
        .count();
    DepartureImpact {
        owned_bots: owned_bots.len(),
        shared_bots,
        affected_other_automations,
        shared_pages_to_archive,
        private_pages_deleted,
        groups_needing_successor,
        open_tasks_to_cancel: Some(open_tasks_to_cancel),
    }
}

/// Parses a canonical non-negative ASCII-digit sequence cursor from `meta`.
fn parse_ascii_seq(value: &str) -> Option<Seq> {
    if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    value.parse::<i64>().ok().and_then(Seq::from_i64)
}

#[cfg(test)]
mod tests {
    use super::*;
    use neha::record::{Author, EventDraft, EventKind};
    use serde_json::json;

    #[test]
    fn departure_impact_counts_bound_owned_tasks_where_member_loses_post() {
        let owner = Id::new();
        let member = Id::new();
        let affected = Id::new();
        let public = Id::new();
        let groups = [
            DepartureGroupRow {
                group: affected,
                owner,
                members: &[],
                everyone: None,
            },
            DepartureGroupRow {
                group: public,
                owner,
                members: &[],
                everyone: Some(neha::record::GroupRole::Post),
            },
        ];
        let tasks = [
            DepartureTaskRow {
                group: affected,
                owner: member,
                state: neha::record::TaskState::Waiting,
            },
            DepartureTaskRow {
                group: affected,
                owner: member,
                state: neha::record::TaskState::Ready,
            },
            DepartureTaskRow {
                group: affected,
                owner: member,
                state: neha::record::TaskState::Claimed,
            },
            DepartureTaskRow {
                group: affected,
                owner: member,
                state: neha::record::TaskState::Blocked,
            },
            DepartureTaskRow {
                group: affected,
                owner: member,
                state: neha::record::TaskState::Completed,
            },
            DepartureTaskRow {
                group: affected,
                owner: member,
                state: neha::record::TaskState::Failed,
            },
            DepartureTaskRow {
                group: affected,
                owner: member,
                state: neha::record::TaskState::Canceled,
            },
            DepartureTaskRow {
                group: affected,
                owner,
                state: neha::record::TaskState::Claimed,
            },
            DepartureTaskRow {
                group: public,
                owner: member,
                state: neha::record::TaskState::Claimed,
            },
        ];
        let impact = departure_impact_for_rows(
            std::iter::empty::<DepartureBotRow<'_>>(),
            std::iter::empty::<DepartureAutomationRow>(),
            groups,
            std::iter::empty::<DepartureBoardRow<'_>>(),
            std::iter::empty::<DeparturePageRow<'_>>(),
            tasks,
            member,
        );
        assert_eq!(
            impact.open_tasks_to_cancel,
            Some(4),
            "Waiting, Ready, Claimed, and Blocked Tasks count; settled Tasks, other owners, and containers keeping Post do not"
        );
    }

    #[tokio::test]
    async fn offline_reads_the_record_and_delegated_memberships() {
        let directory = tempfile::tempdir().unwrap();
        let space_id = Id::new();
        let home = Home::open(directory.path().join(space_id.to_string())).unwrap();
        let store = Store::open_with_space(&home, Some(&space_id.to_string()))
            .await
            .unwrap();
        let identity = Identity::open(&home).await.unwrap();
        let account = identity
            .create_delegated_account(
                crate::seam::DELEGATED_ISSUER,
                "subject-1",
                "Ada",
                Role::Owner,
            )
            .await
            .unwrap();
        store
            .append(neha_record_sql::store::AppendRequest::new(
                Id::new(),
                "offline-directory".to_owned(),
                vec![EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(account.id),
                    json!({"display_name": "Ada", "is_admin": true}),
                )],
            ))
            .await
            .unwrap();
        drop(identity);
        drop(store);

        let backend = SqliteSpaceBackend::new(directory.path().to_path_buf());
        let offline = backend.read_directory(space_id).await.unwrap();
        assert_eq!(offline.roles, vec![(account.id, Role::Owner)]);
        assert_eq!(offline.accounts.get("subject-1"), Some(&account.id));
    }

    #[tokio::test]
    async fn sqlite_marker_reads_the_used_bot_folder_list() {
        let directory = tempfile::tempdir().unwrap();
        let space_id = Id::new();
        let home = Home::open(directory.path().join(space_id.to_string())).unwrap();
        let store = std::sync::Arc::new(
            Store::open_with_space(&home, Some(&space_id.to_string()))
                .await
                .unwrap(),
        );
        let projected = neha_record_sql::store::ProjectedStore::open(store.clone())
            .await
            .unwrap();
        let owner = Id::new();
        let computer = Id::new();
        let bot = Id::new();
        projected
            .append(neha_record_sql::store::AppendRequest::new(
                Id::new(),
                "marker-used-bot-folders".to_owned(),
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
                            "kind": "local",
                            "workspace": "/tmp/space",
                            "name": "Laptop",
                            "sharing": "shared",
                        }),
                    ),
                    EventDraft::new(
                        EventKind::BotCreated,
                        Author::User(owner),
                        json!({
                            "bot": bot,
                            "owner": owner,
                            "name": "Scout",
                            "computer": computer,
                            "chat": Id::new(),
                            "workspace_dir": "Scout",
                        }),
                    ),
                    EventDraft::new(
                        EventKind::BotDeleted,
                        Author::User(owner),
                        json!({"bot": bot, "deleted_by": owner, "groups": []}),
                    ),
                ],
            ))
            .await
            .unwrap();
        drop(projected);
        drop(store);

        let mut connection =
            SqliteSpaceBackend::open_read_only_db(&directory.path().join(space_id.to_string()))
                .await
                .unwrap()
                .expect("a readable Space database");
        let metadata = SqliteSpaceBackend::read_sqlite_marker(&mut connection, space_id)
            .await
            .unwrap()
            .expect("a projection marker");
        assert!(metadata.projection_seq.is_some());
        let folders: Vec<String> = sqlx::query_scalar(
            "SELECT folder_name FROM bot_workspace_dir_reservations ORDER BY folder_name",
        )
        .fetch_all(&mut connection)
        .await
        .unwrap();
        assert_eq!(folders, vec!["scout".to_owned()]);
    }

    #[tokio::test]
    async fn sqlite_landing_title_reads_canonical_board_and_group_names() {
        let directory = tempfile::tempdir().unwrap();
        let space_id = Id::new();
        let home = Home::open(directory.path().join(space_id.to_string())).unwrap();
        let store = std::sync::Arc::new(
            Store::open_with_space(&home, Some(&space_id.to_string()))
                .await
                .unwrap(),
        );
        let projected = neha_record_sql::store::ProjectedStore::open(store.clone())
            .await
            .unwrap();
        let owner = Id::new();
        let board = Id::new();
        let archived_board = Id::new();
        let group = Id::new();
        let computer = Id::new();
        let bot = Id::new();
        let bot_chat = Id::new();
        let deleted_bot = Id::new();
        let deleted_chat = Id::new();
        projected
            .append(neha_record_sql::store::AppendRequest::new(
                Id::new(),
                "landing-title".to_owned(),
                vec![
                    EventDraft::new(
                        EventKind::UserJoined,
                        Author::User(owner),
                        json!({"display_name": "Owner", "is_admin": true}),
                    ),
                    EventDraft::new(
                        EventKind::BoardCreated,
                        Author::User(owner),
                        json!({
                            "board": board,
                            "owner": owner,
                            "name": "Roadmap",
                            "standalone": true,
                            "claimants": [],
                            "tags": [],
                        }),
                    ),
                    EventDraft::new(
                        EventKind::BoardCreated,
                        Author::User(owner),
                        json!({
                            "board": archived_board,
                            "owner": owner,
                            "name": "Archive",
                            "standalone": true,
                            "claimants": [],
                            "tags": [],
                        }),
                    ),
                    EventDraft::new(
                        EventKind::BoardArchived,
                        Author::User(owner),
                        json!({"board": archived_board, "archived": true}),
                    ),
                    EventDraft::new(
                        EventKind::GroupCreated,
                        Author::User(owner),
                        json!({"group": group, "owner": owner, "name": "Research"}),
                    ),
                    EventDraft::new(
                        EventKind::ComputerCreated,
                        Author::User(owner),
                        json!({
                            "computer": computer,
                            "owner": owner,
                            "kind": "hosted",
                            "sharing": "shared",
                            "workspace": "/tmp/workspace",
                        }),
                    ),
                    EventDraft::new(
                        EventKind::BotCreated,
                        Author::User(owner),
                        json!({
                            "bot": bot,
                            "owner": owner,
                            "name": "Physics Tutor",
                            "computer": computer,
                            "chat": bot_chat,
                        }),
                    ),
                    EventDraft::new(
                        EventKind::BotCreated,
                        Author::User(owner),
                        json!({
                            "bot": deleted_bot,
                            "owner": owner,
                            "name": "Old Helper",
                            "computer": computer,
                            "chat": deleted_chat,
                        }),
                    ),
                    EventDraft::new(
                        EventKind::BotDeleted,
                        Author::User(owner),
                        json!({"bot": deleted_bot, "deleted_by": owner, "groups": []}),
                    ),
                ],
            ))
            .await
            .unwrap();
        drop(projected);
        drop(store);

        let backend = SqliteSpaceBackend::new(directory.path().to_path_buf());
        assert_eq!(
            backend
                .landing_title(space_id, "board", board)
                .await
                .unwrap(),
            Some("Roadmap".to_owned())
        );
        assert_eq!(
            backend
                .landing_title(space_id, "board", archived_board)
                .await
                .unwrap(),
            None,
            "an archived Board is not a readable landing target"
        );
        assert_eq!(
            backend
                .landing_title(space_id, "group", group)
                .await
                .unwrap(),
            Some("Research".to_owned())
        );
        assert_eq!(
            backend.landing_title(space_id, "bot", bot).await.unwrap(),
            Some("Physics Tutor".to_owned())
        );
        assert_eq!(
            backend
                .landing_title(space_id, "bot", deleted_bot)
                .await
                .unwrap(),
            None,
            "a deleted Bot is not a readable landing target"
        );
        assert_eq!(
            backend
                .landing_title(space_id, "board", Id::new())
                .await
                .unwrap(),
            None
        );
        assert_eq!(
            backend
                .landing_title(space_id, "chat", group)
                .await
                .unwrap(),
            None
        );
        assert_eq!(
            backend
                .landing_title(Id::new(), "board", board)
                .await
                .unwrap(),
            None,
            "a missing Space is not an error"
        );
    }

    #[tokio::test]
    async fn restore_removes_legacy_worker_tokens_through_the_backend() {
        let directory = tempfile::tempdir().unwrap();
        let space_id = Id::new();
        let home = Home::open(directory.path().join(space_id.to_string())).unwrap();
        let store = Store::open_with_space(&home, Some(&space_id.to_string()))
            .await
            .unwrap();
        drop(store);
        let workers = home.root().join("state").join("workers");
        std::fs::create_dir_all(&workers).unwrap();
        std::fs::write(workers.join("computer.token"), b"old token").unwrap();

        let backend = SqliteSpaceBackend::new(directory.path().to_path_buf());
        backend.prepare_restore(space_id).await.unwrap();
        assert!(!workers.join("computer.token").exists());
    }

    #[tokio::test]
    async fn a_missing_space_directory_is_unavailable() {
        let directory = tempfile::tempdir().unwrap();
        let backend = SqliteSpaceBackend::new(directory.path().to_path_buf());
        assert!(matches!(
            backend.read_directory(Id::new()).await,
            Err(SpaceBackendError::DirectoryUnavailable)
        ));
    }

    #[tokio::test]
    async fn a_missing_space_directory_is_not_available() {
        let directory = tempfile::tempdir().unwrap();
        let backend = SqliteSpaceBackend::new(directory.path().join("spaces"));

        assert!(!backend.directory_available(Id::new()).await.unwrap());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_symlinked_space_directory_is_not_available() {
        let directory = tempfile::tempdir().unwrap();
        let spaces = directory.path().join("spaces");
        let outside = directory.path().join("outside");
        std::fs::create_dir_all(&spaces).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        let space_id = Id::new();
        std::os::unix::fs::symlink(&outside, spaces.join(space_id.to_string())).unwrap();
        let backend = SqliteSpaceBackend::new(spaces);

        assert!(!backend.directory_available(space_id).await.unwrap());
    }

    #[tokio::test]
    async fn sqlite_read_directory_direct_reads_canonical_tables_without_replay_and_falls_back() {
        let directory = tempfile::tempdir().unwrap();
        let space_id = Id::new();
        let home = Home::open(directory.path().join(space_id.to_string())).unwrap();
        let store = std::sync::Arc::new(
            Store::open_with_space(&home, Some(&space_id.to_string()))
                .await
                .unwrap(),
        );
        let projected = neha_record_sql::store::ProjectedStore::open(store.clone())
            .await
            .unwrap();
        let identity = Identity::open(&home).await.unwrap();
        let owner = identity
            .create_delegated_account(
                crate::seam::DELEGATED_ISSUER,
                "owner-sub",
                "Owner",
                Role::Owner,
            )
            .await
            .unwrap();
        let member = identity
            .create_delegated_account(
                crate::seam::DELEGATED_ISSUER,
                "member-sub",
                "Member",
                Role::Member,
            )
            .await
            .unwrap();
        projected
            .append(neha_record_sql::store::AppendRequest::new(
                Id::new(),
                "sqlite-direct-roster".to_owned(),
                vec![
                    EventDraft::new(
                        EventKind::UserJoined,
                        Author::User(owner.id),
                        json!({"display_name": "Owner", "is_admin": true}),
                    ),
                    EventDraft::new(
                        EventKind::UserJoined,
                        Author::User(member.id),
                        json!({"display_name": "Member", "is_admin": false}),
                    ),
                    EventDraft::new(
                        EventKind::UserUpdated,
                        Author::User(owner.id),
                        json!({"user": member.id, "role": "admin"}),
                    ),
                ],
            ))
            .await
            .unwrap();
        let expected_seq = projected.seq();
        drop(identity);
        drop(projected);
        drop(store);

        let backend = SqliteSpaceBackend::new(directory.path().to_path_buf());
        assert_eq!(
            backend.roster_watermark(space_id).await.unwrap(),
            Some(expected_seq)
        );

        // Corrupt pre-marker event #1 so any full replay from Seq::ZERO would fail.
        let mut conn =
            SqliteConnection::connect_with(&SqliteConnectOptions::new().filename(home.db_path()))
                .await
                .unwrap();
        let original_data: String = sqlx::query_scalar("SELECT data FROM events WHERE seq = 1")
            .fetch_one(&mut conn)
            .await
            .unwrap();
        sqlx::query("UPDATE events SET data = '{' WHERE seq = 1")
            .execute(&mut conn)
            .await
            .unwrap();

        let has_entities: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'space_entities'",
        )
        .fetch_one(&mut conn)
        .await
        .unwrap();
        assert_eq!(has_entities, 0, "schema 53 must drop space_entities");

        let direct = backend.read_directory(space_id).await.unwrap();
        let mut expected_roles = vec![(owner.id, Role::Owner), (member.id, Role::Admin)];
        expected_roles.sort_by_key(|(id, _)| *id);
        assert_eq!(direct.roles, expected_roles);
        assert_eq!(direct.accounts.get("owner-sub"), Some(&owner.id));
        assert_eq!(direct.accounts.get("member-sub"), Some(&member.id));
        assert_eq!(direct.roster_seq, Some(expected_seq));

        // Newer min_reader_version disables direct/watermark fast paths.
        sqlx::query("UPDATE meta SET value = ? WHERE key = 'min_reader_version'")
            .bind((neha_record_sql::schema::SCHEMA_VERSION + 1).to_string())
            .execute(&mut conn)
            .await
            .unwrap();
        assert_eq!(backend.roster_watermark(space_id).await.unwrap(), None);
        sqlx::query("UPDATE meta SET value = ? WHERE key = 'min_reader_version'")
            .bind(neha_record_sql::schema::SCHEMA_VERSION.to_string())
            .execute(&mut conn)
            .await
            .unwrap();
        assert_eq!(
            backend.roster_watermark(space_id).await.unwrap(),
            Some(expected_seq)
        );

        // Restore event #1 and drop the projection marker to prove fallback to store.replay.
        sqlx::query("UPDATE events SET data = ? WHERE seq = 1")
            .bind(&original_data)
            .execute(&mut conn)
            .await
            .unwrap();
        sqlx::query("DELETE FROM meta WHERE key = 'projection_seq'")
            .execute(&mut conn)
            .await
            .unwrap();
        drop(conn);

        assert_eq!(backend.roster_watermark(space_id).await.unwrap(), None);
        let fallback = backend.read_directory(space_id).await.unwrap();
        let mut fallback_roles = fallback.roles;
        fallback_roles.sort_by_key(|(id, _)| *id);
        assert_eq!(fallback_roles, expected_roles);
        assert_eq!(fallback.roster_seq, None);
    }

    #[tokio::test]
    async fn sqlite_departure_impact_succeeds_on_pruned_space_without_replay() {
        let directory = tempfile::tempdir().unwrap();
        let space_id = Id::new();
        let home = Home::open(directory.path().join(space_id.to_string())).unwrap();
        let store = std::sync::Arc::new(
            Store::open_with_space(&home, Some(&space_id.to_string()))
                .await
                .unwrap(),
        );
        let projected = neha_record_sql::store::ProjectedStore::open(store.clone())
            .await
            .unwrap();
        let identity = Identity::open(&home).await.unwrap();
        let owner = identity
            .create_delegated_account(
                crate::seam::DELEGATED_ISSUER,
                "owner-sub",
                "Owner",
                Role::Owner,
            )
            .await
            .unwrap();
        let member = identity
            .create_delegated_account(
                crate::seam::DELEGATED_ISSUER,
                "member-sub",
                "Member",
                Role::Member,
            )
            .await
            .unwrap();
        let computer = Id::new();
        let bot = Id::new();
        let chat = Id::new();
        let shared_page = Id::new();
        let private_page = Id::new();
        let old_ts = neha::time::Timestamp::from_microseconds(1_700_000_000_000_000).unwrap();
        let now = neha::time::Timestamp::from_microseconds(
            old_ts.as_microseconds() + 30 * 86_400 * 1_000_000,
        )
        .unwrap();
        projected
            .append(
                neha_record_sql::store::AppendRequest::new(
                    Id::new(),
                    "sqlite-pruned-departure".to_owned(),
                    vec![
                        EventDraft::new(
                            EventKind::UserJoined,
                            Author::User(owner.id),
                            json!({"display_name": "Owner", "is_admin": true}),
                        ),
                        EventDraft::new(
                            EventKind::UserJoined,
                            Author::User(member.id),
                            json!({"display_name": "Member", "is_admin": false}),
                        ),
                        EventDraft::new(
                            EventKind::ComputerCreated,
                            Author::User(member.id),
                            json!({
                                "computer": computer,
                                "owner": member.id,
                                "kind": "hosted",
                                "workspace": "/tmp/ws",
                            }),
                        ),
                        EventDraft::new(
                            EventKind::BotCreated,
                            Author::User(member.id),
                            json!({
                                "bot": bot,
                                "owner": member.id,
                                "name": "SharedBot",
                                "computer": computer,
                                "chat": chat,
                            }),
                        ),
                        EventDraft::new(
                            EventKind::BotAccessChanged,
                            Author::User(member.id),
                            json!({
                                "bot": bot,
                                "access": {"kind": "everyone"},
                            }),
                        ),
                        EventDraft::new(
                            EventKind::ChatCreated,
                            Author::User(member.id),
                            json!({"chat": chat, "owner": member.id, "bot": bot}),
                        ),
                        EventDraft::new(
                            EventKind::PageCreated,
                            Author::Bot(bot),
                            json!({
                                "page": shared_page,
                                "owner": member.id,
                                "bot": bot,
                                "source_chat": chat,
                                "title": "Shared Page",
                            }),
                        )
                        .acting(member.id),
                        EventDraft::new(
                            EventKind::PageAccessChanged,
                            Author::User(member.id),
                            json!({
                                "page": shared_page,
                                "previous": {"kind": "owner_only"},
                                "access": {"kind": "space"},
                            }),
                        ),
                        EventDraft::new(
                            EventKind::PageCreated,
                            Author::Bot(bot),
                            json!({
                                "page": private_page,
                                "owner": member.id,
                                "bot": bot,
                                "source_chat": chat,
                                "title": "Private Page",
                            }),
                        )
                        .acting(member.id),
                    ],
                )
                .with_at(old_ts),
            )
            .await
            .unwrap();
        let pruned = projected.prune_events(7, 2, now).await.unwrap();
        assert!(
            pruned.floor_seq > Seq::ZERO && pruned.deleted_events > 0,
            "expected events to be pruned before departure_impact"
        );
        drop(identity);
        drop(projected);
        drop(store);

        let backend = SqliteSpaceBackend::new(directory.path().to_path_buf());
        let impact = backend
            .departure_impact(space_id, "member-sub")
            .await
            .expect("departure_impact must hydrate canonical tables on a pruned SQLite Space");
        assert_eq!(impact.shared_bots, 1);
        assert_eq!(impact.shared_pages_to_archive, 1);
        assert_eq!(impact.private_pages_deleted, 1);
    }

    #[tokio::test]
    async fn sqlite_departure_impact_replays_untrusted_unpruned_projection() {
        let directory = tempfile::tempdir().unwrap();
        let space_id = Id::new();
        let home = Home::open(directory.path().join(space_id.to_string())).unwrap();
        let store = std::sync::Arc::new(
            Store::open_with_space(&home, Some(&space_id.to_string()))
                .await
                .unwrap(),
        );
        let projected = neha_record_sql::store::ProjectedStore::open(store.clone())
            .await
            .unwrap();
        let identity = Identity::open(&home).await.unwrap();
        let owner = identity
            .create_delegated_account(
                crate::seam::DELEGATED_ISSUER,
                "owner-sub",
                "Owner",
                Role::Owner,
            )
            .await
            .unwrap();
        let member = identity
            .create_delegated_account(
                crate::seam::DELEGATED_ISSUER,
                "member-sub",
                "Member",
                Role::Member,
            )
            .await
            .unwrap();
        let computer = Id::new();
        let bot = Id::new();
        let chat = Id::new();
        let shared_page = Id::new();
        let private_page = Id::new();
        projected
            .append(neha_record_sql::store::AppendRequest::new(
                Id::new(),
                "sqlite-untrusted-departure".to_owned(),
                vec![
                    EventDraft::new(
                        EventKind::UserJoined,
                        Author::User(owner.id),
                        json!({"display_name": "Owner", "is_admin": true}),
                    ),
                    EventDraft::new(
                        EventKind::UserJoined,
                        Author::User(member.id),
                        json!({"display_name": "Member", "is_admin": false}),
                    ),
                    EventDraft::new(
                        EventKind::ComputerCreated,
                        Author::User(member.id),
                        json!({
                            "computer": computer,
                            "owner": member.id,
                            "kind": "hosted",
                            "workspace": "/tmp/ws",
                        }),
                    ),
                    EventDraft::new(
                        EventKind::BotCreated,
                        Author::User(member.id),
                        json!({
                            "bot": bot,
                            "owner": member.id,
                            "name": "SharedBot",
                            "computer": computer,
                            "chat": chat,
                        }),
                    ),
                    EventDraft::new(
                        EventKind::BotAccessChanged,
                        Author::User(member.id),
                        json!({
                            "bot": bot,
                            "access": {"kind": "everyone"},
                        }),
                    ),
                    EventDraft::new(
                        EventKind::ChatCreated,
                        Author::User(member.id),
                        json!({"chat": chat, "owner": member.id, "bot": bot}),
                    ),
                    EventDraft::new(
                        EventKind::PageCreated,
                        Author::Bot(bot),
                        json!({
                            "page": shared_page,
                            "owner": member.id,
                            "bot": bot,
                            "source_chat": chat,
                            "title": "Shared Page",
                        }),
                    )
                    .acting(member.id),
                    EventDraft::new(
                        EventKind::PageAccessChanged,
                        Author::User(member.id),
                        json!({
                            "page": shared_page,
                            "previous": {"kind": "owner_only"},
                            "access": {"kind": "space"},
                        }),
                    ),
                    EventDraft::new(
                        EventKind::PageCreated,
                        Author::Bot(bot),
                        json!({
                            "page": private_page,
                            "owner": member.id,
                            "bot": bot,
                            "source_chat": chat,
                            "title": "Private Page",
                        }),
                    )
                    .acting(member.id),
                ],
            ))
            .await
            .unwrap();
        drop(identity);
        drop(projected);
        drop(store);

        // Dropping the cursor leaves an unpruned local SQLite Space whose
        // projection markers are untrusted; departure impact must still replay.
        let mut conn =
            SqliteConnection::connect_with(&SqliteConnectOptions::new().filename(home.db_path()))
                .await
                .unwrap();
        sqlx::query("DELETE FROM meta WHERE key = 'projection_seq'")
            .execute(&mut conn)
            .await
            .unwrap();
        drop(conn);

        let backend = SqliteSpaceBackend::new(directory.path().to_path_buf());
        let impact = backend
            .departure_impact(space_id, "member-sub")
            .await
            .expect("local SQLite departure impact must replay an untrusted unpruned projection");
        assert_eq!(impact.shared_bots, 1);
        assert_eq!(impact.shared_pages_to_archive, 1);
        assert_eq!(impact.private_pages_deleted, 1);
        assert_eq!(impact.owned_bots, 1);
        assert_eq!(impact.affected_other_automations, 0);
        assert_eq!(impact.groups_needing_successor, 0);
    }
}
