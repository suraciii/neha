//! Offline Space database integrity verification (`neha db verify`).
//!
//! Hot startup uses O(1) primary-key boundary probes on `events` rather than
//! scanning the whole event stream. This command runs the full offline
//! continuity check (`COUNT(*)`, `MIN(seq)`, `MAX(seq)` over the unpruned
//! `(floor_seq + 1)..=last_seq` window) plus projection/entity hydration
//! validation read-only.

use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, bail};
use clap::Subcommand;
use neha::id::Id;
use neha_record_sql::store::projection_metadata::SpaceVerifyReport;
use serde::Serialize;

#[derive(Subcommand)]
pub(super) enum DbCommand {
    /// Run full offline event-continuity and projection verification.
    Verify {
        /// Path to a SQLite Space Home directory, a Space `.sqlite3` file, or a
        /// Hosting data root containing `spaces/`. When passed explicitly,
        /// overrides `NEHA_DATABASE_URL`; otherwise falls back to
        /// `NEHA_DATABASE_URL` (PostgreSQL) or `NEHA_HOME` (SQLite).
        #[arg(long)]
        data: Option<PathBuf>,
        /// Verify only one Space ID (required for Space-only PostgreSQL schemas
        /// without `host_spaces`, or to filter a multi-Space root).
        #[arg(long)]
        space: Option<Id>,
        /// Print JSON output.
        #[arg(long)]
        json: bool,
    },
}

#[derive(Debug, Serialize)]
struct VerifiedSpaceEntry {
    space: String,
    #[serde(flatten)]
    report: SpaceVerifyReport,
}

pub(super) async fn run(command: DbCommand) -> Result<()> {
    match command {
        DbCommand::Verify { data, space, json } => verify(data.as_deref(), space, json).await,
    }
}

async fn verify(data: Option<&Path>, space: Option<Id>, json: bool) -> Result<()> {
    if data.is_none()
        && let Some(url) = postgres_url()?
    {
        return verify_postgres(&url, space, json).await;
    }

    let root = resolve_sqlite_target(data)?;
    let targets = discover_sqlite_targets(&root, space)?;
    let mut results = Vec::with_capacity(targets.len());
    let mut failures = Vec::new();
    for (label, db_path) in targets {
        match neha_record_sql::store::sqlite::verify_database(&db_path).await {
            Ok(report) => results.push(VerifiedSpaceEntry {
                space: label,
                report,
            }),
            Err(error) => failures.push(format!("{label}: {error}")),
        }
    }

    print_results(&results, json)?;
    if !failures.is_empty() {
        bail!("database verification failed:\n  {}", failures.join("\n  "));
    }
    Ok(())
}

#[cfg(feature = "postgres")]
async fn verify_postgres(url: &str, space: Option<Id>, json: bool) -> Result<()> {
    let outcomes = neha_record_sql::store::postgres::verify_database(url, space)
        .await
        .context("PostgreSQL database verification failed")?;
    let mut results = Vec::with_capacity(outcomes.len());
    let mut failures = Vec::new();
    for (space_id, outcome) in outcomes {
        match outcome {
            Ok(report) => results.push(VerifiedSpaceEntry {
                space: space_id.to_string(),
                report,
            }),
            Err(error) => failures.push(format!("{space_id}: {error}")),
        }
    }
    print_results(&results, json)?;
    if !failures.is_empty() {
        bail!("database verification failed:\n  {}", failures.join("\n  "));
    }
    Ok(())
}

#[cfg(not(feature = "postgres"))]
async fn verify_postgres(_url: &str, _space: Option<Id>, _json: bool) -> Result<()> {
    bail!("this build does not include PostgreSQL support")
}

fn print_results(results: &[VerifiedSpaceEntry], json: bool) -> Result<()> {
    if json {
        println!("{}", serde_json::to_string_pretty(results)?);
        return Ok(());
    }
    if results.is_empty() {
        println!("No Spaces found to verify.");
        return Ok(());
    }
    for entry in results {
        let report = &entry.report;
        println!(
            "Space {}: status={} last_seq={} floor_seq={} events={} projection_seq={} manifest={}",
            entry.space,
            report.status,
            report.last_seq,
            report.floor_seq,
            report.event_count,
            report
                .projection_seq
                .map_or_else(|| "none".to_owned(), |seq| seq.to_string()),
            report.manifest_version.as_deref().unwrap_or("none"),
        );
    }
    Ok(())
}

fn postgres_url() -> Result<Option<String>> {
    let Ok(value) = std::env::var("NEHA_DATABASE_URL") else {
        return Ok(None);
    };
    let value = value.trim();
    if value.is_empty() || value == "sqlite://" || value.starts_with("sqlite:") {
        return Ok(None);
    }
    if !(value.starts_with("postgres://") || value.starts_with("postgresql://")) {
        bail!("NEHA_DATABASE_URL must be a postgres:// or postgresql:// URL");
    }
    Ok(Some(value.to_owned()))
}

fn resolve_sqlite_target(data: Option<&Path>) -> Result<PathBuf> {
    if let Some(path) = data {
        return Ok(path.to_path_buf());
    }
    if let Some(home) = std::env::var_os("NEHA_HOME")
        && !home.is_empty()
    {
        return Ok(PathBuf::from(home));
    }
    bail!("pass --data <path> or set NEHA_HOME to the Space or deployment data directory")
}

fn discover_sqlite_targets(root: &Path, space: Option<Id>) -> Result<Vec<(String, PathBuf)>> {
    if root.is_file() {
        let label = space.map_or_else(|| root.display().to_string(), |id| id.to_string());
        return Ok(vec![(label, root.to_path_buf())]);
    }
    let direct_db = root.join("db").join("neha.sqlite3");
    if direct_db.is_file() {
        let label = space.map_or_else(|| root.display().to_string(), |id| id.to_string());
        return Ok(vec![(label, direct_db)]);
    }
    let spaces_dir = root.join("spaces");
    if spaces_dir.is_dir() {
        if let Some(space_id) = space {
            let db_path = spaces_dir
                .join(space_id.to_string())
                .join("db")
                .join("neha.sqlite3");
            if !db_path.is_file() {
                bail!("Space database not found at {}", db_path.display());
            }
            return Ok(vec![(space_id.to_string(), db_path)]);
        }
        let mut found = Vec::new();
        for entry in std::fs::read_dir(&spaces_dir)
            .with_context(|| format!("read {}", spaces_dir.display()))?
        {
            let entry = entry?;
            let path = entry.path();
            if !path.is_dir() {
                continue;
            }
            let db_path = path.join("db").join("neha.sqlite3");
            if db_path.is_file() {
                let label = entry.file_name().to_string_lossy().into_owned();
                found.push((label, db_path));
            }
        }
        found.sort_by(|a, b| a.0.cmp(&b.0));
        return Ok(found);
    }
    bail!(
        "no SQLite Space database found at {} (expected a SQLite database file, a Home directory containing `db/neha.sqlite3`, or a Hosting root containing `spaces/<id>/db/neha.sqlite3`)",
        root.display()
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    use neha::record::{Author, EventDraft, EventKind};
    use neha_record_sql::store::{AppendRequest, ProjectedStore, Store};
    use serde_json::json;

    async fn seed_home(root: &Path) {
        let db_dir = root.join("db");
        std::fs::create_dir_all(&db_dir).unwrap();
        let db_path = db_dir.join("neha.sqlite3");
        let store = Arc::new(Store::open(&db_path).await.unwrap());
        let projected = ProjectedStore::open(store.clone()).await.unwrap();
        let owner = Id::new();
        let bob = Id::new();
        let cara = Id::new();
        projected
            .append(AppendRequest::new(
                Id::new(),
                "cli-db-verify:seed".to_owned(),
                vec![
                    EventDraft::new(
                        EventKind::UserJoined,
                        Author::User(owner),
                        json!({"display_name": "Alice", "is_admin": true}),
                    ),
                    EventDraft::new(
                        EventKind::UserJoined,
                        Author::User(bob),
                        json!({"display_name": "Bob", "is_admin": false}),
                    ),
                    EventDraft::new(
                        EventKind::UserJoined,
                        Author::User(cara),
                        json!({"display_name": "Cara", "is_admin": false}),
                    ),
                ],
            ))
            .await
            .unwrap();
        drop(projected);
        Arc::try_unwrap(store)
            .ok()
            .expect("store released")
            .close()
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn discover_and_verify_sqlite_home_and_hosting_roots() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        seed_home(&home).await;

        let targets = discover_sqlite_targets(&home, None).unwrap();
        assert_eq!(targets.len(), 1);
        assert_eq!(targets[0].1, home.join("db").join("neha.sqlite3"));

        // Healthy Home verifies cleanly in both human and JSON modes.
        verify(Some(&home), None, false).await.unwrap();
        verify(Some(&home), None, true).await.unwrap();

        // Hosting root with two Spaces discovers both and filters by --space.
        let hosting = dir.path().join("hosting");
        let space_a = Id::new();
        let space_b = Id::new();
        seed_home(&hosting.join("spaces").join(space_a.to_string())).await;
        seed_home(&hosting.join("spaces").join(space_b.to_string())).await;
        assert_eq!(discover_sqlite_targets(&hosting, None).unwrap().len(), 2);
        let filtered = discover_sqlite_targets(&hosting, Some(space_a)).unwrap();
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].0, space_a.to_string());
        verify(Some(&hosting), None, false).await.unwrap();

        // Corrupt an interior event in space_a; Hosting verify must fail naming space_a.
        let corrupt_db = hosting
            .join("spaces")
            .join(space_a.to_string())
            .join("db")
            .join("neha.sqlite3");
        let mut conn = <sqlx::SqliteConnection as sqlx::Connection>::connect(&format!(
            "sqlite://{}",
            corrupt_db.display()
        ))
        .await
        .unwrap();
        sqlx::query("DELETE FROM events WHERE seq = 2")
            .execute(&mut conn)
            .await
            .unwrap();
        sqlx::Connection::close(conn).await.unwrap();

        let err = verify(Some(&hosting), None, false).await.unwrap_err();
        let text = err.to_string();
        assert!(text.contains(&space_a.to_string()), "{text}");
        assert!(text.contains("events shape"), "{text}");
    }
}
