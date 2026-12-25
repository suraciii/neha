//! The explicit PostgreSQL schema rollout command.

use anyhow::Result;
use clap::Args;

#[derive(Args)]
#[command(group(clap::ArgGroup::new("phase").required(true).args(["expand", "contract", "offline"])))]
pub(super) struct MigrateSchema {
    /// Add backward-compatible schema objects and admit the previous build.
    #[arg(long, group = "phase")]
    pub expand: bool,
    /// Retire the previous build after every old Pod has exited.
    #[arg(long, group = "phase")]
    pub contract: bool,
    /// Upgrade and contract a stopped deployment across multiple schema versions.
    #[arg(long, group = "phase")]
    pub offline: bool,
}

pub(super) async fn run(command: MigrateSchema) -> Result<()> {
    #[cfg(feature = "postgres")]
    {
        let phase = match (command.expand, command.contract, command.offline) {
            (true, false, false) => neha_deployment::SchemaMigration::Expand,
            (false, true, false) => neha_deployment::SchemaMigration::Contract,
            (false, false, true) => neha_deployment::SchemaMigration::Offline,
            _ => anyhow::bail!("choose exactly one of --expand, --contract, or --offline"),
        };
        let report = neha_deployment::migrate_schema(phase).await?;
        print!("{report}");
        Ok(())
    }
    #[cfg(not(feature = "postgres"))]
    {
        let _ = (command.expand, command.contract, command.offline);
        anyhow::bail!(
            "this build does not support PostgreSQL; use a server build compiled with --features postgres"
        )
    }
}
