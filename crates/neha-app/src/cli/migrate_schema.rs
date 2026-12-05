//! The explicit PostgreSQL schema rollout command.

use anyhow::Result;
use clap::Args;

#[derive(Args)]
#[command(group(clap::ArgGroup::new("phase").required(true).args(["expand", "contract"])))]
pub(super) struct MigrateSchema {
    /// Add backward-compatible schema objects and admit the previous build.
    #[arg(long, group = "phase")]
    pub expand: bool,
    /// Retire the previous build after every old Pod has exited.
    #[arg(long, group = "phase")]
    pub contract: bool,
}

pub(super) async fn run(command: MigrateSchema) -> Result<()> {
    let phase = match (command.expand, command.contract) {
        (true, false) => neha_space::SchemaMigration::Expand,
        (false, true) => neha_space::SchemaMigration::Contract,
        _ => anyhow::bail!("choose exactly one of --expand or --contract"),
    };
    let report = neha_space::migrate_schema(phase).await?;
    print!("{report}");
    Ok(())
}
