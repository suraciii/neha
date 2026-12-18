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

use crate::entities::{EntityKindName, EntityPayload};
use crate::home::Home;
use crate::identity::Identity;
use crate::projection::{ProjectionMetadata, StoredEntityRow};
use crate::state::{GroupMemberView, State};
use crate::store::Store;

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
pub(crate) fn sql<E: Into<crate::store::StoreError>>(error: E) -> SpaceBackendError {
    SpaceBackendError::Store(error.into().to_string())
}

#[cfg(feature = "postgres")]
#[doc(hidden)]
pub mod postgres;

/// Decoded offline roster built from `space_entities` (`user` + `space_settings`).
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

    pub(crate) fn from_entity_rows(
        rows: &[StoredEntityRow],
        projection_seq: Seq,
    ) -> Option<(Self, Option<Seq>)> {
        let mut roster = Self::default();
        let mut user_order = None;
        let mut roster_seq: Option<Seq> = None;
        for row in rows {
            let kind = EntityKindName::parse(&row.kind)?;
            let dto_version = u16::try_from(row.dto_version).ok()?;
            let updated_seq = Seq::from_i64(row.updated_seq)?;
            if updated_seq > projection_seq {
                return None;
            }
            if updated_seq > Seq::ZERO {
                roster_seq = Some(roster_seq.map_or(updated_seq, |cur| cur.max(updated_seq)));
            }
            match EntityPayload::decode(kind, &row.entity_id, dto_version, &row.data_json).ok()? {
                EntityPayload::User(user) => {
                    if roster.roles.insert(user.id, user.role).is_some() {
                        return None;
                    }
                }
                EntityPayload::SpaceSettings(settings) => {
                    if user_order.is_some() {
                        return None;
                    }
                    user_order = Some(settings.user_order);
                }
                _ => return None,
            }
        }
        let user_order = user_order?;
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
        .needs_cache_validation(crate::schema::build_schema_version())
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
        if version <= 0 || version > crate::schema::SCHEMA_VERSION {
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
        let mut used_bot_workspace_dirs = Vec::new();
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
                "used_bot_workspace_dirs" => {
                    used_bot_workspace_dirs = serde_json::from_str(&value).unwrap_or_default();
                }
                _ => {}
            }
        }
        if let Some(raw) = min_reader_version {
            let Ok(reader_version) = raw.parse::<i64>() else {
                return Ok(None);
            };
            if reader_version > crate::schema::SCHEMA_VERSION {
                return Ok(None);
            }
        }
        if space_scope.as_deref() != Some(space_id.to_string().as_str()) {
            return Ok(None);
        }
        let Some(last_seq) = last_seq else {
            return Ok(None);
        };
        let additive_projections_present: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'proj_file_scopes')",
        )
        .fetch_one(&mut *connection)
        .await?;
        Ok(Some(ProjectionMetadata {
            last_seq,
            floor_seq,
            rebuild_cursor,
            projection_seq,
            manifest_version,
            max_authority_kind_version,
            additive_projections_present,
            entities: None,
            hot_projections: None,
            has_projection_rows: None,
            used_bot_workspace_dirs,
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
            let (roster, roster_seq) = if v52_tables == 2 {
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
                OfflineRoster::from_canonical_rows(&users, &settings, projection_seq)?
            } else {
                let rows = sqlx::query(
                    "SELECT kind, entity_id, dto_version, data_json, updated_seq \
                     FROM space_entities \
                     WHERE kind IN ('user', 'space_settings') \
                     ORDER BY kind, entity_id",
                )
                .fetch_all(&mut *transaction)
                .await
                .ok()?;
                let mut entity_rows = Vec::with_capacity(rows.len());
                for row in rows {
                    entity_rows.push(StoredEntityRow {
                        kind: row.try_get("kind").ok()?,
                        entity_id: row.try_get("entity_id").ok()?,
                        dto_version: row.try_get("dto_version").ok()?,
                        data_json: row.try_get("data_json").ok()?,
                        updated_seq: row.try_get("updated_seq").ok()?,
                    });
                }
                OfflineRoster::from_entity_rows(&entity_rows, projection_seq)?
            };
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
            let raw_seq: i64 = if v52_tables == 2 {
                sqlx::query_scalar(
                    "SELECT MAX( \
                       COALESCE((SELECT MAX(updated_seq) FROM space_users), 0), \
                       COALESCE((SELECT MAX(updated_seq) FROM space_settings WHERE singleton = 'singleton'), 0) \
                     )",
                )
                .fetch_one(&mut *transaction)
                .await
                .ok()?
            } else {
                sqlx::query_scalar(
                    "SELECT MAX( \
                       COALESCE((SELECT MAX(updated_seq) FROM space_entities WHERE kind = 'user'), 0), \
                       COALESCE((SELECT MAX(updated_seq) FROM space_entities WHERE kind = 'space_settings'), 0) \
                     )",
                )
                .fetch_one(&mut *transaction)
                .await
                .ok()?
            };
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
            let mut state = State::default();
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
            let mut state = State::default();
            store
                .replay(&mut state)
                .await
                .map_err(crate::space_backend::store)?;
            let identity = Identity::open(&home).await?;
            let Some(account) = identity
                .delegated_account(crate::seam::DELEGATED_ISSUER, &subject)
                .await?
            else {
                return Ok(DepartureImpact::default());
            };
            Ok(departure_impact_for_state(&state, account.id))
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
                crate::store::StoreError::Corrupt(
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
            crate::store::StoreError::Corrupt(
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

pub(crate) struct DepartureStandingWorkRow {
    pub bot: Id,
    pub creator: Id,
}

pub(crate) struct DepartureGroupRow<'a> {
    pub owner: Id,
    pub members: &'a [GroupMemberView],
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

/// Counts one Account's departure effects from a replayed projection.
pub(crate) fn departure_impact_for_state(state: &State, account: Id) -> DepartureImpact {
    departure_impact_for_rows(
        state.bots.values().map(|bot| DepartureBotRow {
            id: bot.id,
            owner: bot.owner,
            access: &bot.access,
        }),
        state
            .standing_work
            .values()
            .map(|work| DepartureStandingWorkRow {
                bot: work.bot,
                creator: work.creator,
            }),
        state.groups.values().map(|group| DepartureGroupRow {
            owner: group.owner,
            members: &group.members,
        }),
        state.boards.values().map(|board| DepartureBoardRow {
            board: board.board,
            owner: board.owner,
            standalone: board.standalone,
            members: &board.members,
            everyone: board.everyone,
        }),
        state.page_acls.values().map(|acl| DeparturePageRow {
            owner: acl.owner,
            access: &acl.access,
            source_chat: acl.source_chat,
            read_only: acl.read_only,
        }),
        account,
    )
}

/// Counts departure effects from a live `State` plus SQL-loaded Pages owned by
/// `account`, avoiding evicted Hot `State::page_acls`.
pub(crate) fn departure_impact_for_state_and_pages(
    state: &State,
    pages: &[neha::surface::PageView],
    account: Id,
) -> DepartureImpact {
    departure_impact_for_rows(
        state.bots.values().map(|bot| DepartureBotRow {
            id: bot.id,
            owner: bot.owner,
            access: &bot.access,
        }),
        state
            .standing_work
            .values()
            .map(|work| DepartureStandingWorkRow {
                bot: work.bot,
                creator: work.creator,
            }),
        state.groups.values().map(|group| DepartureGroupRow {
            owner: group.owner,
            members: &group.members,
        }),
        state.boards.values().map(|board| DepartureBoardRow {
            board: board.board,
            owner: board.owner,
            standalone: board.standalone,
            members: &board.members,
            everyone: board.everyone,
        }),
        pages.iter().map(|page| DeparturePageRow {
            owner: page.owner,
            access: &page.access,
            source_chat: page.chat,
            read_only: page.read_only,
        }),
        account,
    )
}

/// Counts departure effects from the same rows used by the replayed State.
pub(crate) fn departure_impact_for_rows<'a, B, S, G, D, P>(
    bots: B,
    standing_work: S,
    groups: G,
    boards: D,
    pages: P,
    account: Id,
) -> DepartureImpact
where
    B: IntoIterator<Item = DepartureBotRow<'a>>,
    S: IntoIterator<Item = DepartureStandingWorkRow>,
    G: IntoIterator<Item = DepartureGroupRow<'a>>,
    D: IntoIterator<Item = DepartureBoardRow<'a>>,
    P: IntoIterator<Item = DeparturePageRow<'a>>,
{
    use neha::record::{BotAccess, GroupMemberRef, PageAccess};
    let bots: Vec<DepartureBotRow<'a>> = bots.into_iter().collect();
    let boards: Vec<DepartureBoardRow<'a>> = boards.into_iter().collect();
    let pages: Vec<DeparturePageRow<'a>> = pages.into_iter().collect();
    let owned_bots: Vec<&DepartureBotRow> =
        bots.iter().filter(|bot| bot.owner == account).collect();
    let shared_bots = owned_bots
        .iter()
        .filter(|bot| bot.access != &BotAccess::OwnerOnly)
        .count();
    let affected_other_standing_work = standing_work
        .into_iter()
        .filter(|work| work.creator != account && owned_bots.iter().any(|bot| bot.id == work.bot))
        .count();
    let is_shared_board = |board: &DepartureBoardRow<'a>| {
        board.everyone.is_some()
            || board.members.iter().any(
                |member| matches!(member.member, GroupMemberRef::User { id } if id != board.owner),
            )
    };
    let solo_boards: std::collections::HashSet<Id> = boards
        .iter()
        .filter(|board| board.standalone && board.owner == account && !is_shared_board(board))
        .map(|board| board.board)
        .collect();
    let is_private_page = |page: &DeparturePageRow<'a>| {
        page.access == &PageAccess::OwnerOnly
            || (page.access == &PageAccess::Board && solo_boards.contains(&page.source_chat))
    };
    let shared_pages_to_archive = pages
        .iter()
        .filter(|page| page.owner == account && !is_private_page(page) && !page.read_only)
        .count();
    let private_pages_deleted = pages
        .iter()
        .filter(|page| page.owner == account && is_private_page(page))
        .count();
    let groups_needing_successor = groups
        .into_iter()
        .filter(|group| {
            group.owner == account
                && group.members.iter().any(
                    |member| matches!(member.member, GroupMemberRef::User { id } if id != account),
                )
        })
        .count()
        + boards
            .iter()
            .filter(|board| board.standalone && board.owner == account && is_shared_board(board))
            .count();
    DepartureImpact {
        owned_bots: owned_bots.len(),
        shared_bots,
        affected_other_standing_work,
        shared_pages_to_archive,
        private_pages_deleted,
        groups_needing_successor,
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
            .append(crate::store::AppendRequest::new(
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
    async fn sqlite_read_directory_direct_reads_space_entities_without_replay_and_falls_back() {
        let directory = tempfile::tempdir().unwrap();
        let space_id = Id::new();
        let home = Home::open(directory.path().join(space_id.to_string())).unwrap();
        let store = std::sync::Arc::new(
            Store::open_with_space(&home, Some(&space_id.to_string()))
                .await
                .unwrap(),
        );
        let projected = crate::store::ProjectedStore::open(store.clone())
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
            .append(crate::store::AppendRequest::new(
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

        let entities: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM space_entities")
            .fetch_one(&mut conn)
            .await
            .unwrap();
        assert_eq!(entities, 0, "schema 52 must leave space_entities empty");

        let direct = backend.read_directory(space_id).await.unwrap();
        let mut expected_roles = vec![(owner.id, Role::Owner), (member.id, Role::Admin)];
        expected_roles.sort_by_key(|(id, _)| *id);
        assert_eq!(direct.roles, expected_roles);
        assert_eq!(direct.accounts.get("owner-sub"), Some(&owner.id));
        assert_eq!(direct.accounts.get("member-sub"), Some(&member.id));
        assert_eq!(direct.roster_seq, Some(expected_seq));

        // Newer min_reader_version disables direct/watermark fast paths.
        sqlx::query("UPDATE meta SET value = ? WHERE key = 'min_reader_version'")
            .bind((crate::schema::SCHEMA_VERSION + 1).to_string())
            .execute(&mut conn)
            .await
            .unwrap();
        assert_eq!(backend.roster_watermark(space_id).await.unwrap(), None);
        sqlx::query("UPDATE meta SET value = ? WHERE key = 'min_reader_version'")
            .bind(crate::schema::SCHEMA_VERSION.to_string())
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
}
