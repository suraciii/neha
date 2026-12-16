//! The offline SQLite-to-PostgreSQL migration command.

use std::path::PathBuf;

use anyhow::Result;
use clap::Args;

#[derive(Args)]
pub(super) struct MigrateDb {
    /// The Hosting root or single Space home to migrate.
    #[arg(long)]
    pub data: PathBuf,
    /// Validate the source and target without writing either one.
    #[arg(long)]
    pub dry_run: bool,
    /// Replace a partial migration for the same source Spaces.
    #[arg(long)]
    pub resume: bool,
}

pub(super) async fn run(command: MigrateDb) -> Result<()> {
    let report =
        neha_deployment::migrate_database(&command.data, command.dry_run, command.resume).await?;
    print!("{report}");
    Ok(())
}
