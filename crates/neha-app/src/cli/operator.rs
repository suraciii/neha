//! Deployment Operators manage Accounts, Spaces, and Account invitations.

use anyhow::{Context as _, Result, bail};
use clap::Subcommand;
use neha::id::Id;
use neha::surface::ProviderProtocol;
use neha::time::Timestamp;
use neha::usage::{
    ModelPricing, format_micro_usd, format_signed_micro_usd, parse_usd_to_micro_usd,
};
use neha_space::hosting::{AdminCreditsOverview, AdminUsageSummary};
use serde_json::{Value, json};

use crate::cli::providers::{parse_protocol, provider_key};
use crate::cli::usage::UsageKind;
use crate::cli::{compute_usage_text, escape_text, format_compute_price, format_duration};
use crate::host::{self, HostCredential, HostInvitation};

#[derive(Subcommand)]
pub(super) enum OperatorCommand {
    /// List every deployment Account.
    Accounts,
    /// Disable or restore a deployment Account.
    Account {
        #[command(subcommand)]
        command: AccountCommand,
    },
    /// List every deployment Space.
    Spaces,
    /// Disable or restore a deployment Space.
    Space {
        #[command(subcommand)]
        command: SpaceCommand,
    },
    /// Release a sealed address. A Space row that still holds it keeps it until purge.
    Address {
        #[command(subcommand)]
        command: AddressCommand,
    },
    /// Create a one-time link that grants an Account its Space quota.
    Invite {
        /// How many Spaces the invitation grants.
        #[arg(long, default_value_t = 3)]
        quota: u32,
    },
    /// List Account invitations and whether they are pending, used, or expired.
    Invitations,
    /// Revoke an unused Account invitation.
    Revoke {
        /// The full invitation identifier from `neha operator invitations`.
        id: String,
    },
    /// Apply an invitation to the signed-in deployment Account.
    Accept {
        /// The invitation link or its token.
        link_or_token: String,
    },
    /// Send a test message through the configured mail gateway.
    Mail {
        #[command(subcommand)]
        command: OperatorMailCommand,
    },
    /// Manage Deployment hosted Providers (multi-Space Operators only).
    Provider {
        #[command(subcommand)]
        command: OperatorProviderCommand,
    },
    /// Manage Deployment hosted Models, pricing, publish state, and default.
    Model {
        #[command(subcommand)]
        command: OperatorModelCommand,
    },
    /// Manage per-Space Deployment credit balances, initial credits, and global pause.
    Credit {
        #[command(subcommand)]
        command: OperatorCreditCommand,
    },
    /// Show or price Hosted Compute, or pause it deployment-wide.
    Compute {
        #[command(subcommand)]
        command: OperatorComputeCommand,
    },
    /// Show or update the Deployment registration admission policy.
    Admission {
        /// Registration mode: invite-only (or invite_only) or open.
        #[arg(long)]
        mode: Option<String>,
        /// Default Space quota granted to openly registered Accounts.
        #[arg(long)]
        default_space_quota: Option<u32>,
        /// Print raw JSON instead of text.
        #[arg(long)]
        json: bool,
    },
    /// Show Deployment hosted Model usage and total committed credit exposure.
    Usage {
        /// Narrow to one Space by id or address.
        #[arg(long)]
        space: Option<String>,
        /// Time window: today, 7d, month, 30d, or all.
        #[arg(long, default_value = "month")]
        period: String,
        /// Which usage families to report: all, model, or compute.
        #[arg(long, value_enum, default_value_t = UsageKind::All)]
        kind: UsageKind,
        /// Print raw JSON instead of tables.
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand)]
pub(super) enum OperatorProviderCommand {
    /// List Deployment hosted Providers.
    List,
    /// Connect a catalog vendor as a Deployment hosted Provider.
    Connect {
        /// Catalog vendor id (e.g. openai, anthropic, deepseek).
        vendor: String,
        /// Optional friendly Provider display name.
        #[arg(long)]
        name: Option<String>,
        /// Optional base URL override.
        #[arg(long)]
        base_url: Option<String>,
        /// Optional protocol override.
        #[arg(long, value_parser = parse_protocol)]
        protocol: Option<ProviderProtocol>,
        /// Model name to publish immediately (repeat for multiple).
        #[arg(long = "publish", value_name = "MODEL")]
        publish: Vec<String>,
    },
    /// Add a custom Deployment hosted Provider.
    Add {
        /// Friendly Provider display name.
        #[arg(long)]
        name: Option<String>,
        /// Provider base URL.
        #[arg(long)]
        base_url: String,
        /// Protocol: chat-completions, openai-responses, or anthropic-messages.
        #[arg(long, default_value = "chat-completions", value_parser = parse_protocol)]
        protocol: ProviderProtocol,
        /// Declared Model name (repeat for multiple, or pass --discover).
        #[arg(
            long = "model",
            value_name = "NAME",
            required_unless_present = "discover"
        )]
        models: Vec<String>,
        /// Discover Models from the endpoint.
        #[arg(long, conflicts_with = "models")]
        discover: bool,
    },
    /// Remove a Deployment hosted Provider and its Models.
    Remove {
        /// Deployment Provider identifier.
        id: Id,
    },
}

#[derive(Subcommand)]
pub(super) enum OperatorModelCommand {
    /// List all Deployment hosted Models with publish state and pricing.
    List,
    /// Publish a priced Deployment Model so funded Spaces can use it.
    Publish {
        /// Deployment Model id or exact name.
        model: String,
    },
    /// Unpublish a Deployment Model.
    Unpublish {
        /// Deployment Model id or exact name.
        model: String,
    },
    /// Set authoritative pricing on a Deployment Model.
    Price {
        /// Deployment Model id or exact name.
        model: String,
        /// Input price in USD per 1M tokens.
        #[arg(long, value_name = "USD", conflicts_with = "free")]
        input_price: Option<String>,
        /// Output price in USD per 1M tokens.
        #[arg(long, value_name = "USD", conflicts_with = "free")]
        output_price: Option<String>,
        /// Optional prompt cache read price in USD per 1M tokens.
        #[arg(long, value_name = "USD", conflicts_with = "free")]
        cache_read_price: Option<String>,
        /// Optional prompt cache write price in USD per 1M tokens.
        #[arg(long, value_name = "USD", conflicts_with = "free")]
        cache_write_price: Option<String>,
        /// Mark this Deployment Model explicitly free ($0 / $0).
        #[arg(long)]
        free: bool,
    },
    /// Set a published tool-capable Deployment Model as the recommended default.
    Default {
        /// Deployment Model id or exact name.
        model: String,
    },
}

#[derive(Subcommand)]
pub(super) enum OperatorCreditCommand {
    /// List every Space's credit balance and total remaining exposure.
    List {
        /// Print raw JSON.
        #[arg(long)]
        json: bool,
    },
    /// Show one Space's credit balance and immutable grant/revoke ledger.
    Show {
        /// Space id or address.
        space: String,
        /// Print raw JSON.
        #[arg(long)]
        json: bool,
    },
    /// Grant positive Deployment credit to a Space.
    Grant {
        /// Space id or address.
        space: String,
        /// Dollar amount to grant (e.g. 100 or 25.50).
        #[arg(long, value_name = "USD")]
        amount: String,
        /// Audit note recorded in the credit ledger.
        #[arg(long)]
        note: Option<String>,
    },
    /// Revoke remaining Deployment credit from a Space.
    Revoke {
        /// Space id or address.
        space: String,
        /// Dollar amount to revoke (cannot exceed remaining balance).
        #[arg(long, value_name = "USD")]
        amount: String,
        /// Audit note recorded in the credit ledger.
        #[arg(long)]
        note: Option<String>,
    },
    /// Suspend a Space's access to Deployment hosted Models.
    Suspend {
        /// Space id or address.
        space: String,
    },
    /// Resume a suspended Space's access to Deployment hosted Models.
    Resume {
        /// Space id or address.
        space: String,
    },
    /// Set the one-time initial Deployment credit granted to each new Account's first Space.
    DefaultInitial {
        /// Dollar amount (e.g. 5 or 0 to disable).
        #[arg(long, value_name = "USD")]
        amount: String,
    },
    /// Pause Deployment hosted Models globally across every Space.
    Pause,
    /// Resume Deployment hosted Models globally.
    Unpause,
}

#[derive(Subcommand)]
pub(super) enum OperatorComputeCommand {
    /// Show the Hosted Compute hourly rate, pause state, and billed totals.
    Show,
    /// Set the Hosted Compute hourly rate in USD (0 = explicitly Free).
    Price {
        /// Hourly rate in USD per Computer (e.g. 0.06; 0 is Free).
        #[arg(long, value_name = "USD")]
        per_hour: String,
    },
    /// Pause every Hosted Computer in the Deployment.
    Pause,
    /// Resume Hosted Computers after a pause.
    Unpause,
}

#[derive(Subcommand)]
pub(super) enum AccountCommand {
    /// Remove another Account's Authenticator under Operator authority.
    ResetAuthenticator {
        /// The Account identifier or email.
        account: String,
    },
    /// Disable an Account and revoke its deployment Sessions.
    Disable {
        /// The Account identifier or email.
        account: String,
    },
    /// Restore a disabled Account.
    Resume {
        /// The Account identifier or email.
        account: String,
    },
}

#[derive(Subcommand)]
pub(super) enum SpaceCommand {
    /// Disable a Space and stop serving it.
    Disable {
        /// The Space identifier or address.
        space: String,
    },
    /// Restore a disabled Space.
    Resume {
        /// The Space identifier or address.
        space: String,
    },
    /// Restore a deleted Space within 7 days; its old credentials stay invalid.
    Restore {
        /// The Space identifier or address.
        space: String,
    },
}

#[derive(Subcommand)]
pub(super) enum AddressCommand {
    /// Release a sealed address. A Space row that still holds it keeps it until purge.
    Release {
        /// The reserved subdomain prefix.
        address: String,
    },
}

#[derive(Subcommand)]
pub(super) enum OperatorMailCommand {
    /// Send one test message to an address and report the upstream answer.
    Test {
        /// The recipient address that should receive the test message.
        to: String,
        /// Print raw JSON instead of text.
        #[arg(long)]
        json: bool,
    },
}

pub(super) async fn run(command: OperatorCommand) -> Result<()> {
    match command {
        OperatorCommand::Accounts => accounts().await,
        OperatorCommand::Account { command } => account(command).await,
        OperatorCommand::Spaces => spaces().await,
        OperatorCommand::Space { command } => space(command).await,
        OperatorCommand::Address { command } => address(command).await,
        OperatorCommand::Invite { quota } => invite(quota).await,
        OperatorCommand::Invitations => invitations().await,
        OperatorCommand::Revoke { id } => revoke(&id).await,
        OperatorCommand::Accept { link_or_token } => accept(&link_or_token).await,
        OperatorCommand::Mail { command } => operator_mail(command).await,
        OperatorCommand::Provider { command } => operator_provider(command).await,
        OperatorCommand::Model { command } => operator_model(command).await,
        OperatorCommand::Credit { command } => operator_credit(command).await,
        OperatorCommand::Compute { command } => operator_compute(command).await,
        OperatorCommand::Admission {
            mode,
            default_space_quota,
            json,
        } => operator_admission(mode, default_space_quota, json).await,
        OperatorCommand::Usage {
            space,
            period,
            kind,
            json,
        } => operator_usage(space, &period, kind, json).await,
    }
}

async fn accounts() -> Result<()> {
    let credential = load_operator().await?;
    let accounts = host::admin_accounts(&credential).await?;
    if accounts.is_empty() {
        println!("No Accounts.");
        return Ok(());
    }
    println!(
        "{:<40} {:<30} {:<24} {:<9} {:<9} {:<5}",
        "ID", "IDENTIFIER", "DISPLAY", "ROLE", "STATUS", "QUOTA"
    );
    for account in accounts {
        println!(
            "{:<40} {:<30} {:<24} {:<9} {:<9} {:<5}",
            account.account.id,
            escape_text(host::identifier(&account.account)),
            escape_text(&account.account.display_name),
            if account.account.is_operator {
                "operator"
            } else {
                "member"
            },
            escape_text(&account.account.status),
            account.account.space_quota
        );
    }
    Ok(())
}

async fn account(command: AccountCommand) -> Result<()> {
    let credential = load_operator().await?;
    let (target, disabled) = match command {
        AccountCommand::ResetAuthenticator { account } => {
            let id = match account.parse::<Id>() {
                Ok(id) => id.to_string(),
                Err(_) => account_id(&credential, &account).await?,
            };
            host::reset_authenticator(&credential, &id).await?;
            println!("Reset the Authenticator for Account {id}.");
            return Ok(());
        }
        AccountCommand::Disable { account } => (account, true),
        AccountCommand::Resume { account } => (account, false),
    };
    let id = match target.parse::<Id>() {
        Ok(id) => id.to_string(),
        Err(_) => account_id(&credential, &target).await?,
    };
    let account = host::set_account_disabled(&credential, &id, disabled).await?;
    if disabled {
        println!(
            "Disabled Account {} ({}).",
            escape_text(host::identifier(&account.account)),
            account.account.id
        );
    } else {
        println!(
            "Resumed Account {} ({}).",
            escape_text(host::identifier(&account.account)),
            account.account.id
        );
    }
    Ok(())
}

async fn account_id(credential: &HostCredential, target: &str) -> Result<String> {
    let accounts = host::admin_accounts(credential).await?;
    accounts
        .into_iter()
        .find(|account| host::identifier(&account.account).eq_ignore_ascii_case(target.trim()))
        .map(|account| account.account.id)
        .map(|id| id.to_string())
        .with_context(|| format!("no Account with identifier {target}"))
}

async fn spaces() -> Result<()> {
    let credential = load_operator().await?;
    let spaces = host::admin_spaces(&credential).await?;
    if spaces.is_empty() {
        println!("No Spaces.");
        return Ok(());
    }
    println!(
        "{:<40} {:<24} {:<24} {:<30} {:<9} {:<27}",
        "ID", "ADDRESS", "NAME", "OWNER EMAIL", "STATUS", "DELETED AT"
    );
    for space in spaces {
        let deleted_at = space.deleted_at.map(instant).unwrap_or_default();
        println!(
            "{:<40} {:<24} {:<24} {:<30} {:<9} {:<27}",
            space.id.to_string(),
            escape_text(&space.address),
            escape_text(&space.name),
            escape_text(&space.owner_email),
            escape_text(&space.status),
            deleted_at
        );
    }
    Ok(())
}

async fn space(command: SpaceCommand) -> Result<()> {
    let credential = load_operator().await?;
    if let SpaceCommand::Restore { space } = command {
        let id = space_target(&credential, &space).await?;
        host::restore_deleted_space(&credential, &id).await?;
        println!("Restored Space {id}. Old credentials remain invalid; open it normally to enter.");
        return Ok(());
    }
    let (target, disabled) = match command {
        SpaceCommand::Disable { space } => (space, true),
        SpaceCommand::Resume { space } => (space, false),
        SpaceCommand::Restore { .. } => unreachable!("a restore was handled above"),
    };
    let id = space_target(&credential, &target).await?;
    let space = host::set_space_disabled(&credential, &id, disabled).await?;
    if disabled {
        println!(
            "Disabled Space {} ({}).",
            escape_text(&space.address),
            space.id
        );
    } else {
        println!(
            "Resumed Space {} ({}).",
            escape_text(&space.address),
            space.id
        );
    }
    Ok(())
}

async fn space_target(credential: &HostCredential, target: &str) -> Result<String> {
    let spaces = host::admin_spaces(credential).await?;
    let by_address = spaces
        .iter()
        .find(|space| space.address == target)
        .map(|space| space.id.to_string());
    let by_id = spaces
        .iter()
        .find(|space| space.id.to_string() == target)
        .map(|space| space.id.to_string());
    if let (Some(address), Some(id)) = (&by_address, &by_id)
        && address != id
    {
        bail!("{target} names two different Spaces; pass an unambiguous ID or full address");
    }
    by_address
        .or(by_id)
        .or_else(|| target.parse::<Id>().ok().map(|id| id.to_string()))
        .ok_or_else(|| anyhow::anyhow!("no Space with address or identifier {target}"))
}

async fn address(command: AddressCommand) -> Result<()> {
    let AddressCommand::Release { address } = command;
    let credential = load_operator().await?;
    host::release_sealed_address(&credential, &address).await?;
    println!(
        "Released address {}. A retained deleted Space still holds it until purge; only then may a new Space use it.",
        escape_text(&address)
    );
    Ok(())
}

async fn invite(quota: u32) -> Result<()> {
    let credential = load_operator().await?;
    let (url, invitation) = host::invite(&credential, quota).await?;
    println!("Invitation: {url}");
    println!("Quota: {}", invitation.quota);
    println!("The link grants one deployment Account its quota and is shown only once.");
    Ok(())
}

async fn invitations() -> Result<()> {
    let credential = load_operator().await?;
    let invitations = host::invitations(&credential).await?;
    if invitations.is_empty() {
        println!("No Account invitations.");
        return Ok(());
    }
    println!(
        "{:<40} {:<7} {:<9} {:<27} {:<27}",
        "ID", "QUOTA", "STATUS", "CREATED", "EXPIRES"
    );
    let now = Timestamp::now().as_microseconds();
    for invitation in invitations {
        println!(
            "{:<40} {:<7} {:<9} {:<27} {:<27}",
            invitation.id,
            invitation.quota,
            invitation_status(&invitation, now),
            instant(invitation.created_at),
            instant(invitation.expires_at)
        );
    }
    Ok(())
}

async fn revoke(id: &str) -> Result<()> {
    let credential = load_operator().await?;
    let id: Id = id
        .parse()
        .context("an invitation identifier looks like an Id")?;
    host::revoke(&credential, &id.to_string()).await?;
    println!("Revoked Account invitation {id}.");
    Ok(())
}

async fn accept(link_or_token: &str) -> Result<()> {
    let mut credential = HostCredential::load()?;
    let token = invitation_token(link_or_token, &credential.url)?;
    let (account, consumed) = host::accept(&credential, &token).await?;
    credential.account = account;
    credential.save()?;
    if consumed {
        println!(
            "Accepted. New Space quota: {}.",
            credential.account.space_quota
        );
    } else {
        println!(
            "The quota is already {}. The invitation was not used and remains valid.",
            credential.account.space_quota
        );
    }
    Ok(())
}

async fn operator_mail(command: OperatorMailCommand) -> Result<()> {
    let OperatorMailCommand::Test { to, json } = command;
    let credential = load_operator().await?;
    let answer = host::mail_test(&credential, &to).await?;
    if json {
        println!("{}", serde_json::to_string_pretty(&answer)?);
    } else {
        println!("Sent a test email to {}.", escape_text(&to));
    }
    Ok(())
}

async fn load_operator() -> Result<HostCredential> {
    let mut credential = HostCredential::load()?;
    credential.account = host::me(&credential).await?;
    credential.save()?;
    if !credential.account.is_operator {
        bail!("only an Operator can manage Accounts, Spaces, and Account invitations");
    }
    Ok(credential)
}

async fn operator_provider(command: OperatorProviderCommand) -> Result<()> {
    let credential = load_operator().await?;
    match command {
        OperatorProviderCommand::List => {
            let body = host::admin_providers(&credential).await?;
            let providers = &body.providers;
            if providers.is_empty() {
                println!("No Deployment hosted Providers.");
                return Ok(());
            }
            println!(
                "{:<38} {:<20} {:<18} {:<10} BASE URL",
                "ID", "NAME", "PROTOCOL", "PUBLISHED"
            );
            for p in providers {
                println!(
                    "{:<38} {:<20} {:<18} {:<10} {}",
                    p.id,
                    escape_text(&p.name),
                    p.protocol,
                    format!("{}/{}", p.published_count, p.model_count),
                    escape_text(&p.base_url),
                );
            }
        }
        OperatorProviderCommand::Connect {
            vendor,
            name,
            base_url,
            protocol,
            publish,
        } => {
            let api_key = provider_key()?;
            let body = host::admin_add_provider(
                &credential,
                &json!({
                    "name": name,
                    "vendor": vendor,
                    "base_url": base_url,
                    "protocol": protocol,
                    "api_key": api_key,
                    "publish_models": publish,
                }),
            )
            .await?;
            println!(
                "Added Deployment Provider {} ({}) with {} model(s) ({} published).",
                body.provider.id,
                escape_text(&body.provider.name),
                body.provider.model_count,
                body.provider.published_count,
            );
        }
        OperatorProviderCommand::Add {
            name,
            base_url,
            protocol,
            models,
            discover,
        } => {
            let api_key = provider_key()?;
            let declarations: Vec<Value> = models.into_iter().map(|m| json!({"name": m})).collect();
            let body = host::admin_add_provider(
                &credential,
                &json!({
                    "name": name,
                    "base_url": base_url,
                    "protocol": protocol,
                    "api_key": api_key,
                    "discover": discover,
                    "models": declarations,
                }),
            )
            .await?;
            println!(
                "Added Deployment Provider {} ({}) with {} model(s). Set pricing and publish with `neha operator model`.",
                body.provider.id,
                escape_text(&body.provider.name),
                body.provider.model_count,
            );
        }
        OperatorProviderCommand::Remove { id } => {
            host::admin_delete_provider(&credential, &id.to_string()).await?;
            println!("Removed Deployment Provider {id}.");
        }
    }
    Ok(())
}

async fn resolve_operator_model(credential: &HostCredential, target: &str) -> Result<String> {
    if let Ok(id) = target.parse::<Id>() {
        return Ok(id.to_string());
    }
    let body = host::admin_models(credential).await?;
    let matches: Vec<String> = body
        .models
        .iter()
        .filter(|model| model.name == target)
        .map(|model| model.id.to_string())
        .collect();
    match matches.as_slice() {
        [id] => Ok(id.clone()),
        [] => bail!("no Deployment Model is named {target:?}"),
        _ => bail!("Deployment Model {target:?} is ambiguous; pass its Model id"),
    }
}

async fn operator_model(command: OperatorModelCommand) -> Result<()> {
    let credential = load_operator().await?;
    match command {
        OperatorModelCommand::List => {
            let body = host::admin_models(&credential).await?;
            let models = &body.models;
            if models.is_empty() {
                println!("No Deployment hosted Models.");
                return Ok(());
            }
            println!(
                "{:<38} {:<16} {:<26} {:<10} {:<18} DEFAULT",
                "ID", "PROVIDER", "MODEL", "STATE", "PRICE (/1M)"
            );
            for m in models {
                let price = m
                    .pricing
                    .as_ref()
                    .map(|p| {
                        if p.input == 0 && p.output == 0 {
                            "free".to_owned()
                        } else {
                            format!(
                                "{}/{}",
                                format_micro_usd(p.input),
                                format_micro_usd(p.output)
                            )
                        }
                    })
                    .unwrap_or_else(|| "unpriced".to_owned());
                println!(
                    "{:<38} {:<16} {:<26} {:<10} {:<18} {}",
                    m.id,
                    escape_text(&m.provider_name),
                    escape_text(&m.name),
                    if m.published { "published" } else { "draft" },
                    price,
                    if m.is_default { "default" } else { "" }
                );
            }
        }
        OperatorModelCommand::Publish { model } => {
            let id = resolve_operator_model(&credential, &model).await?;
            let updated =
                host::admin_update_model(&credential, &id, &json!({"published": true})).await?;
            println!(
                "Published Deployment Model {} ({}).",
                id,
                escape_text(&updated.model.name)
            );
        }
        OperatorModelCommand::Unpublish { model } => {
            let id = resolve_operator_model(&credential, &model).await?;
            let updated =
                host::admin_update_model(&credential, &id, &json!({"published": false})).await?;
            println!(
                "Unpublished Deployment Model {} ({}).",
                id,
                escape_text(&updated.model.name)
            );
        }
        OperatorModelCommand::Price {
            model,
            input_price,
            output_price,
            cache_read_price,
            cache_write_price,
            free,
        } => {
            let id = resolve_operator_model(&credential, &model).await?;
            let pricing = if free {
                ModelPricing::free()
            } else {
                let input = parse_usd_to_micro_usd(
                    input_price
                        .as_deref()
                        .context("provide --input-price and --output-price, or --free")?,
                )
                .map_err(|e| anyhow::anyhow!("invalid --input-price: {e}"))?;
                let output = parse_usd_to_micro_usd(
                    output_price
                        .as_deref()
                        .context("provide --input-price and --output-price, or --free")?,
                )
                .map_err(|e| anyhow::anyhow!("invalid --output-price: {e}"))?;
                let cache_read = cache_read_price
                    .as_deref()
                    .map(|raw| {
                        parse_usd_to_micro_usd(raw)
                            .map_err(|e| anyhow::anyhow!("invalid --cache-read-price: {e}"))
                    })
                    .transpose()?;
                let cache_write = cache_write_price
                    .as_deref()
                    .map(|raw| {
                        parse_usd_to_micro_usd(raw)
                            .map_err(|e| anyhow::anyhow!("invalid --cache-write-price: {e}"))
                    })
                    .transpose()?;
                ModelPricing {
                    input,
                    output,
                    cache_read,
                    cache_write,
                    reasoning: None,
                    context_over_200k: None,
                }
            };
            let updated =
                host::admin_update_model(&credential, &id, &json!({"pricing": pricing})).await?;
            println!(
                "Updated pricing for Deployment Model {} ({}).",
                id,
                escape_text(&updated.model.name)
            );
        }
        OperatorModelCommand::Default { model } => {
            let id = resolve_operator_model(&credential, &model).await?;
            let updated =
                host::admin_update_model(&credential, &id, &json!({"is_default": true})).await?;
            println!(
                "Deployment default Model is now {} ({}).",
                id,
                escape_text(&updated.model.name)
            );
        }
    }
    Ok(())
}

async fn operator_credit(command: OperatorCreditCommand) -> Result<()> {
    let credential = load_operator().await?;
    match command {
        OperatorCreditCommand::List { json } => {
            let overview = host::admin_credits(&credential).await?;
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::to_value(&overview)?)?
                );
                return Ok(());
            }
            let cfg = &overview.config;
            println!(
                "Deployment Credits  (hosted models: {}, default initial credit: {})",
                if cfg.managed_models_paused {
                    "PAUSED"
                } else {
                    "active"
                },
                format_micro_usd(cfg.default_initial_credit_micro_usd)
            );
            println!(
                "  Total spent: {}  |  Active remaining exposure: {}  |  Deleted frozen: {}",
                format_micro_usd(overview.total_spent_micro_usd),
                format_micro_usd(overview.active_remaining_exposure_micro_usd),
                format_micro_usd(overview.deleted_frozen_remaining_micro_usd),
            );
            if !overview.spaces.is_empty() {
                println!();
                println!(
                    "{:<38} {:<18} {:<10} {:<12} {:<12} {:<12}",
                    "SPACE ID", "ADDRESS", "STATUS", "GRANTED", "SPENT", "REMAINING"
                );
                for space in &overview.spaces {
                    let status = if space.suspended {
                        "suspended"
                    } else {
                        space.space_status.as_str()
                    };
                    println!(
                        "{:<38} {:<18} {:<10} {:<12} {:<12} {:<12}",
                        space.space_id,
                        escape_text(&space.space_address),
                        status,
                        format_micro_usd(space.granted_micro_usd),
                        format_micro_usd(space.spent_micro_usd),
                        format_micro_usd(space.remaining_micro_usd),
                    );
                }
            }
        }
        OperatorCreditCommand::Show { space, json } => {
            let id = space_target(&credential, &space).await?;
            let detail = host::admin_credit_detail(&credential, &id).await?;
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::to_value(&detail)?)?
                );
                return Ok(());
            }
            let space = &detail.space;
            println!(
                "Space {} ({})",
                escape_text(&space.space_name),
                space.space_id
            );
            println!(
                "  Granted: {}  |  Spent: {}  |  Remaining: {}  |  Suspended: {}",
                format_micro_usd(space.granted_micro_usd),
                format_micro_usd(space.spent_micro_usd),
                format_micro_usd(space.remaining_micro_usd),
                space.suspended,
            );
            if !detail.grants.is_empty() {
                println!("\nLedger:");
                for grant in &detail.grants {
                    println!("{}", credit_grant_row(grant));
                }
            }
        }
        OperatorCreditCommand::Grant {
            space,
            amount,
            note,
        } => {
            let id = space_target(&credential, &space).await?;
            let body = host::admin_grant_credit(&credential, &id, &amount, note.as_deref()).await?;
            let remaining = body
                .credit
                .granted_micro_usd
                .saturating_sub(body.credit.spent_micro_usd);
            println!(
                "Granted ${amount} to Space {id}. Remaining balance: {}.",
                format_micro_usd(remaining)
            );
        }
        OperatorCreditCommand::Revoke {
            space,
            amount,
            note,
        } => {
            let id = space_target(&credential, &space).await?;
            let body =
                host::admin_revoke_credit(&credential, &id, &amount, note.as_deref()).await?;
            let remaining = body
                .credit
                .granted_micro_usd
                .saturating_sub(body.credit.spent_micro_usd);
            println!(
                "Revoked ${amount} from Space {id}. Remaining balance: {}.",
                format_micro_usd(remaining)
            );
        }
        OperatorCreditCommand::Suspend { space } => {
            let id = space_target(&credential, &space).await?;
            host::admin_set_credit_suspended(&credential, &id, true).await?;
            println!("Suspended Deployment hosted Model access for Space {id}.");
        }
        OperatorCreditCommand::Resume { space } => {
            let id = space_target(&credential, &space).await?;
            host::admin_set_credit_suspended(&credential, &id, false).await?;
            println!("Resumed Deployment hosted Model access for Space {id}.");
        }
        OperatorCreditCommand::DefaultInitial { amount } => {
            let micro = parse_usd_to_micro_usd(&amount)
                .map_err(|e| anyhow::anyhow!("invalid --amount: {e}"))?;
            host::admin_update_billing_config(
                &credential,
                &json!({"default_initial_credit_micro_usd": micro}),
            )
            .await?;
            println!(
                "Default one-time Account initial credit set to {}.",
                format_micro_usd(micro)
            );
        }
        OperatorCreditCommand::Pause => {
            host::admin_update_billing_config(&credential, &json!({"managed_models_paused": true}))
                .await?;
            println!("Paused Deployment hosted Models globally.");
        }
        OperatorCreditCommand::Unpause => {
            host::admin_update_billing_config(
                &credential,
                &json!({"managed_models_paused": false}),
            )
            .await?;
            println!("Resumed Deployment hosted Models globally.");
        }
    }
    Ok(())
}

async fn operator_compute(command: OperatorComputeCommand) -> Result<()> {
    let credential = load_operator().await?;
    match command {
        OperatorComputeCommand::Show => {
            let overview = host::admin_credits(&credential).await?;
            print!("{}", hosted_compute_text(&overview));
        }
        OperatorComputeCommand::Price { per_hour } => {
            let rate = parse_usd_to_micro_usd(&per_hour)
                .map_err(|error| anyhow::anyhow!("invalid --per-hour: {error}"))?;
            host::admin_update_billing_config(
                &credential,
                &json!({"hosted_compute_rate_micro_usd_per_hour": rate}),
            )
            .await?;
            if rate == 0 {
                println!("Hosted Compute is Free ($0/hr).");
            } else {
                println!(
                    "Hosted Compute hourly rate set to {}.",
                    format_compute_price(rate)
                );
            }
        }
        OperatorComputeCommand::Pause => {
            host::admin_update_billing_config(&credential, &json!({"hosted_compute_paused": true}))
                .await?;
            println!("Paused Hosted Compute deployment-wide.");
        }
        OperatorComputeCommand::Unpause => {
            host::admin_update_billing_config(
                &credential,
                &json!({"hosted_compute_paused": false}),
            )
            .await?;
            println!("Resumed Hosted Compute deployment-wide.");
        }
    }
    Ok(())
}

/// One credit-ledger line: when, how much the grant changed the balance, and
/// the note the Operator gave.
///
/// The Space records the signed amount of each grant or revoke; reading the
/// ledger's old `delta_micro_usd` spelling always found nothing and printed
/// $0.00 for every row.
fn credit_grant_row(grant: &neha_space::hosting::HostSpaceCreditGrant) -> String {
    format!(
        "  {}  {:<12}  {}",
        instant(grant.created_at),
        format_signed_micro_usd(grant.amount_micro_usd),
        escape_text(grant.note.as_deref().unwrap_or("-"))
    )
}

/// Renders the Operator's Hosted Compute overview.
fn hosted_compute_text(overview: &AdminCreditsOverview) -> String {
    let config = &overview.config;
    let rate = config.hosted_compute_rate_micro_usd_per_hour;
    let paused = config.hosted_compute_paused;
    let mut out = format!(
        "Hosted Compute: {}\n  Paused:        {}\n  Total spent:   {}\n  Total runtime: {}\n",
        format_compute_price(rate),
        if paused { "yes" } else { "no" },
        format_micro_usd(overview.total_compute_spent_micro_usd),
        format_duration(overview.total_compute_seconds),
    );
    if !overview.spaces.is_empty() {
        out.push_str("\nBy Space:\n");
        out.push_str(&format!(
            "  {:<38} {:<20} {:<10} {:<12}\n",
            "SPACE ID", "ADDRESS", "RUNTIME", "COMPUTE"
        ));
        for space in &overview.spaces {
            out.push_str(&format!(
                "  {:<38} {:<20} {:<10} {:<12}\n",
                space.space_id,
                escape_text(&space.space_address),
                format_duration(space.compute_seconds),
                format_micro_usd(space.compute_spent_micro_usd),
            ));
        }
    }
    out
}

async fn operator_usage(
    space: Option<String>,
    period: &str,
    kind: UsageKind,
    json: bool,
) -> Result<()> {
    let credential = load_operator().await?;
    let space_id = match space.as_deref() {
        Some(target) => Some(space_target(&credential, target).await?),
        None => None,
    };
    let summary =
        host::admin_usage(&credential, period, space_id.as_deref(), kind.as_query()).await?;
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::to_value(&summary)?)?
        );
        return Ok(());
    }
    print!("{}", operator_usage_text(&summary, period, kind));
    Ok(())
}

/// Renders the Deployment's usage summary, showing the Model and Compute
/// columns the Operator asked for.
fn operator_usage_text(summary: &AdminUsageSummary, period: &str, kind: UsageKind) -> String {
    let show_models = kind != UsageKind::Compute;
    let show_compute = kind != UsageKind::Model;
    let model_cost = summary.model_cost_micro_usd;
    let compute_cost = summary.compute_cost_micro_usd;
    let compute_seconds = summary.compute_seconds;
    let compute_sessions = summary.compute_sessions;
    let total_cost = match kind {
        UsageKind::All => summary.total_cost_micro_usd,
        UsageKind::Model => model_cost,
        UsageKind::Compute => compute_cost,
    };
    let mut out = format!(
        "Deployment Hosted Usage ({period})\n  Total cost:                {}\n",
        format_micro_usd(total_cost)
    );
    // The split only earns its line once Hosted Compute contributes, matching
    // the Space and User reports.
    if show_compute && (compute_cost > 0 || compute_sessions > 0) {
        if show_models {
            out.push_str(&format!(
                "    Models {} · Computers {}\n",
                format_micro_usd(model_cost),
                format_micro_usd(compute_cost)
            ));
        } else {
            out.push_str(&format!(
                "    Computers {}\n",
                format_micro_usd(compute_cost)
            ));
        }
    }
    if show_compute && (compute_seconds > 0 || compute_sessions > 0) {
        out.push_str(&format!(
            "  Hosted Compute:            {}\n",
            compute_usage_text(
                compute_seconds,
                compute_sessions,
                (compute_cost > 0).then_some(compute_cost),
            )
        ));
    }
    if show_models {
        out.push_str(&format!(
            "  Cache savings:             {}\n",
            format_micro_usd(summary.cache_savings_micro_usd)
        ));
        out.push_str(&format!("  Calls:                     {}\n", summary.calls));
    }
    out.push_str(&format!(
        "  Active remaining exposure: {}\n",
        format_micro_usd(summary.active_remaining_exposure_micro_usd)
    ));
    if !summary.by_space.is_empty() {
        out.push_str("\nBy Space:\n");
        match kind {
            UsageKind::All => {
                out.push_str(&format!(
                    "  {:<22} {:<16} {:<12} {:<12} {:<12} {:<12}\n",
                    "SPACE", "ADDRESS", "MODELS", "COMPUTERS", "TOTAL", "REMAINING"
                ));
                for row in &summary.by_space {
                    let total = row.cost_micro_usd;
                    let computers = row.compute_cost_micro_usd;
                    // `cost_micro_usd` is the per-Space total; Models is the
                    // remainder after its itemized Hosted Compute share.
                    let models = total.saturating_sub(computers);
                    out.push_str(&format!(
                        "  {:<22} {:<16} {:<12} {:<12} {:<12} {:<12}\n",
                        escape_text(&row.space_name),
                        escape_text(&row.space_address),
                        format_micro_usd(models),
                        format_micro_usd(computers),
                        format_micro_usd(total),
                        format_micro_usd(row.remaining_micro_usd),
                    ));
                }
            }
            UsageKind::Model => {
                out.push_str(&format!(
                    "  {:<22} {:<16} {:<8} {:<12} {:<12}\n",
                    "SPACE", "ADDRESS", "CALLS", "SPENT", "REMAINING"
                ));
                for row in &summary.by_space {
                    out.push_str(&format!(
                        "  {:<22} {:<16} {:<8} {:<12} {:<12}\n",
                        escape_text(&row.space_name),
                        escape_text(&row.space_address),
                        row.calls,
                        format_micro_usd(row.cost_micro_usd),
                        format_micro_usd(row.remaining_micro_usd),
                    ));
                }
            }
            UsageKind::Compute => {
                out.push_str(&format!(
                    "  {:<22} {:<16} {:<10} {:<12} {:<12}\n",
                    "SPACE", "ADDRESS", "RUNTIME", "COMPUTE", "REMAINING"
                ));
                for row in &summary.by_space {
                    out.push_str(&format!(
                        "  {:<22} {:<16} {:<10} {:<12} {:<12}\n",
                        escape_text(&row.space_name),
                        escape_text(&row.space_address),
                        format_duration(row.compute_seconds),
                        format_micro_usd(row.compute_cost_micro_usd),
                        format_micro_usd(row.remaining_micro_usd),
                    ));
                }
            }
        }
    }
    if show_compute && !summary.by_computer.is_empty() {
        out.push_str("\nBy Computer:\n");
        out.push_str(&format!(
            "  {:<38} {:<38} {:<8} {:<10} {:<12}\n",
            "SPACE ID", "COMPUTER ID", "SESSIONS", "RUNTIME", "COST"
        ));
        for row in &summary.by_computer {
            out.push_str(&format!(
                "  {:<38} {:<38} {:<8} {:<10} {:<12}\n",
                row.space_id,
                row.computer_id,
                row.sessions,
                format_duration(row.seconds),
                format_micro_usd(row.cost_micro_usd),
            ));
        }
    }
    if show_models && !summary.by_model.is_empty() {
        out.push_str("\nBy Model:\n");
        out.push_str(&format!(
            "  {:<18} {:<26} {:<8} {:<12}\n",
            "PROVIDER", "MODEL", "CALLS", "COST"
        ));
        for row in &summary.by_model {
            out.push_str(&format!(
                "  {:<18} {:<26} {:<8} {:<12}\n",
                escape_text(&row.provider_name),
                escape_text(&row.model_name),
                row.calls,
                format_micro_usd(row.cost_micro_usd),
            ));
        }
    }
    out
}

async fn operator_admission(
    mode: Option<String>,
    default_space_quota: Option<u32>,
    raw_json: bool,
) -> Result<()> {
    let credential = load_operator().await?;
    let settings = if mode.is_none() && default_space_quota.is_none() {
        host::admin_admission(&credential).await?
    } else {
        let mut patch = serde_json::Map::new();
        if let Some(raw_mode) = mode {
            let normalized = match raw_mode.trim().to_ascii_lowercase().as_str() {
                "invite_only" | "invite-only" | "closed" => "invite_only",
                "open" => "open",
                other => {
                    bail!("unknown registration mode {other:?}; choose `invite-only` or `open`")
                }
            };
            patch.insert("registration_mode".to_owned(), json!(normalized));
        }
        if let Some(quota) = default_space_quota {
            patch.insert("default_space_quota".to_owned(), json!(quota));
        }
        host::admin_update_admission(&credential, &Value::Object(patch)).await?
    };
    if raw_json {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::to_value(settings)?)?
        );
    } else {
        println!("Registration mode: {}", settings.registration_mode.as_str());
        println!("Default Space quota: {}", settings.default_space_quota);
    }
    Ok(())
}

/// Reads the bearer token from a raw token or an invitation URL.
fn invitation_token(link_or_token: &str, deployment: &str) -> Result<String> {
    if !link_or_token.contains('#') && !link_or_token.contains("://") {
        let token = link_or_token.trim();
        if token.is_empty() {
            bail!("the invitation token is empty");
        }
        return Ok(token.to_owned());
    }

    let url = reqwest::Url::parse(link_or_token).context("the invitation link is not a URL")?;
    if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
        bail!("the invitation link must start with http:// or https://");
    }
    if url.path() != "/invite"
        || url.query().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        bail!("the invitation link is not a deployment join link");
    }
    let expected =
        reqwest::Url::parse(deployment).context("the saved deployment URL is not valid")?;
    if url.origin() != expected.origin() {
        bail!("the invitation belongs to another deployment");
    }
    let token = url
        .fragment()
        .filter(|token| !token.is_empty())
        .context("the invitation link has no token")?;
    Ok(token.to_owned())
}

fn invitation_status(invitation: &HostInvitation, now: i64) -> &'static str {
    if invitation.used_at.is_some() {
        "used"
    } else if invitation.expires_at <= now {
        "expired"
    } else {
        "pending"
    }
}

fn instant(microseconds: i64) -> String {
    Timestamp::from_microseconds(microseconds)
        .map_or_else(|| "unknown".to_owned(), |at| at.to_string())
}

#[cfg(test)]
mod tests {
    use clap::Parser as _;

    use serde_json::json;

    use super::{
        AccountCommand, AddressCommand, OperatorCommand, OperatorComputeCommand,
        OperatorMailCommand, SpaceCommand, credit_grant_row, hosted_compute_text,
        invitation_status, invitation_token, operator_usage_text,
    };
    use crate::cli::usage::UsageKind;
    use crate::cli::{Cli, Top};
    use crate::host::HostInvitation;
    use neha::id::Id;
    use neha_space::hosting::HostSpaceCreditGrant;
    use neha_space::hosting::{AdminCreditsOverview, AdminUsageSummary};

    #[test]
    fn operator_commands_parse() {
        assert!(matches!(
            Cli::try_parse_from(["neha", "operator", "accounts"])
                .unwrap()
                .command,
            Top::Operator {
                command: OperatorCommand::Accounts
            }
        ));

        assert!(matches!(
            Cli::try_parse_from(["neha", "operator", "account", "disable", "member@example.com"])
                .unwrap()
                .command,
            Top::Operator {
                command: OperatorCommand::Account {
                    command: AccountCommand::Disable { account }
                }
            } if account == "member@example.com"
        ));

        assert!(matches!(
            Cli::try_parse_from(["neha", "operator", "account", "resume", "account-id"])
                .unwrap()
                .command,
            Top::Operator {
                command: OperatorCommand::Account {
                    command: AccountCommand::Resume { account }
                }
            } if account == "account-id"
        ));

        assert!(matches!(
            Cli::try_parse_from([
                "neha",
                "operator",
                "account",
                "reset-authenticator",
                "member@example.com",
            ])
            .unwrap()
            .command,
            Top::Operator {
                command: OperatorCommand::Account {
                    command: AccountCommand::ResetAuthenticator { account }
                }
            } if account == "member@example.com"
        ));

        assert!(matches!(
            Cli::try_parse_from(["neha", "operator", "spaces"])
                .unwrap()
                .command,
            Top::Operator {
                command: OperatorCommand::Spaces
            }
        ));

        assert!(matches!(
            Cli::try_parse_from(["neha", "operator", "space", "disable", "work"])
                .unwrap()
                .command,
            Top::Operator {
                command: OperatorCommand::Space {
                    command: SpaceCommand::Disable { space }
                }
            } if space == "work"
        ));

        assert!(matches!(
            Cli::try_parse_from(["neha", "operator", "space", "resume", "space-id"])
                .unwrap()
                .command,
            Top::Operator {
                command: OperatorCommand::Space {
                    command: SpaceCommand::Resume { space }
                }
            } if space == "space-id"
        ));

        assert!(matches!(
            Cli::try_parse_from(["neha", "operator", "space", "restore", "work"])
                .unwrap()
                .command,
            Top::Operator {
                command: OperatorCommand::Space {
                    command: SpaceCommand::Restore { space }
                }
            } if space == "work"
        ));

        assert!(matches!(
            Cli::try_parse_from(["neha", "operator", "address", "release", "work"])
                .unwrap()
                .command,
            Top::Operator {
                command: OperatorCommand::Address {
                    command: AddressCommand::Release { address }
                }
            } if address == "work"
        ));

        let command = Cli::try_parse_from(["neha", "operator", "invite"])
            .unwrap()
            .command;
        assert!(matches!(
            command,
            Top::Operator {
                command: OperatorCommand::Invite { quota: 3 }
            }
        ));

        let command = Cli::try_parse_from(["neha", "operator", "invite", "--quota", "8"])
            .unwrap()
            .command;
        assert!(matches!(
            command,
            Top::Operator {
                command: OperatorCommand::Invite { quota: 8 }
            }
        ));

        assert!(matches!(
            Cli::try_parse_from(["neha", "operator", "invitations"])
                .unwrap()
                .command,
            Top::Operator {
                command: OperatorCommand::Invitations
            }
        ));

        let command = Cli::try_parse_from(["neha", "operator", "revoke", "invitation-id"])
            .unwrap()
            .command;
        assert!(matches!(
            command,
            Top::Operator {
                command: OperatorCommand::Revoke { id }
            } if id == "invitation-id"
        ));

        let command = Cli::try_parse_from([
            "neha",
            "operator",
            "admission",
            "--mode",
            "open",
            "--default-space-quota",
            "2",
        ])
        .unwrap()
        .command;
        assert!(matches!(
            command,
            Top::Operator {
                command: OperatorCommand::Admission {
                    mode,
                    default_space_quota: Some(2),
                    json: false,
                }
            } if mode.as_deref() == Some("open")
        ));

        let command = Cli::try_parse_from(["neha", "operator", "accept", "token"])
            .unwrap()
            .command;
        assert!(matches!(
            command,
            Top::Operator {
                command: OperatorCommand::Accept { link_or_token }
            } if link_or_token == "token"
        ));

        let command = Cli::try_parse_from([
            "neha",
            "operator",
            "mail",
            "test",
            "ops@example.test",
            "--json",
        ])
        .unwrap()
        .command;
        assert!(matches!(
            command,
            Top::Operator {
                command: OperatorCommand::Mail {
                    command: OperatorMailCommand::Test { to, json: true }
                }
            } if to == "ops@example.test"
        ));
    }

    #[test]
    fn an_invitation_token_comes_from_a_link_or_the_token_itself() {
        assert_eq!(
            invitation_token("raw-token", "https://neha.example").unwrap(),
            "raw-token"
        );
        assert_eq!(
            invitation_token(
                "https://neha.example/invite#one-time-token",
                "https://neha.example"
            )
            .unwrap(),
            "one-time-token"
        );
        assert!(invitation_token("https://neha.example/invite", "https://neha.example").is_err());
        assert!(invitation_token("https://neha.example/invite#", "https://neha.example").is_err());
        assert!(
            invitation_token("ftp://neha.example/invite#token", "https://neha.example").is_err()
        );
        assert!(
            invitation_token("https://other.example/invite#token", "https://neha.example").is_err()
        );
        assert!(invitation_token("  ", "https://neha.example").is_err());
    }

    #[test]
    fn invitation_status_prefers_use_then_expiry() {
        let mut invitation: HostInvitation = serde_json::from_value(json!({
            "id": "01890a5d-ac96-774b-bcce-b302099a805f",
            "quota": 3,
            "created_by": "01890a5d-ac96-774b-bcce-b302099a8060",
            "created_at": 1,
            "expires_at": 10,
            "used_at": null,
            "used_by": null,
            "expires": false,
        }))
        .expect("an invitation");
        assert_eq!(invitation_status(&invitation, 9), "pending");
        assert_eq!(invitation_status(&invitation, 10), "expired");
        invitation.used_at = Some(11);
        assert_eq!(invitation_status(&invitation, 12), "used");
    }

    #[test]
    fn compute_commands_parse() {
        let command = Cli::try_parse_from(["neha", "operator", "compute", "show"])
            .unwrap()
            .command;
        assert!(matches!(
            command,
            Top::Operator {
                command: OperatorCommand::Compute {
                    command: OperatorComputeCommand::Show
                }
            }
        ));

        let command =
            Cli::try_parse_from(["neha", "operator", "compute", "price", "--per-hour", "0.06"])
                .unwrap()
                .command;
        assert!(matches!(
            command,
            Top::Operator {
                command: OperatorCommand::Compute {
                    command: OperatorComputeCommand::Price { per_hour }
                }
            } if per_hour == "0.06"
        ));

        let command = Cli::try_parse_from(["neha", "operator", "usage", "--kind", "compute"])
            .unwrap()
            .command;
        assert!(matches!(
            command,
            Top::Operator {
                command: OperatorCommand::Usage {
                    kind: UsageKind::Compute,
                    ..
                }
            }
        ));
    }

    #[test]
    fn a_credit_ledger_row_prints_its_signed_amount() {
        // The ledger records each change as a signed `amount_micro_usd`; the
        // old `delta_micro_usd` spelling read nothing and printed $0.00.
        let grant = HostSpaceCreditGrant {
            id: Id::new(),
            space_id: Id::new(),
            kind: "grant".to_owned(),
            amount_micro_usd: 5_000_000,
            note: Some("Launch credit".to_owned()),
            created_by: Some(Id::new()),
            created_at: 0,
        };
        let row = credit_grant_row(&grant);
        assert!(row.contains("+$5.00"), "{row}");
        assert!(row.contains("Launch credit"), "{row}");

        let revoke = HostSpaceCreditGrant {
            amount_micro_usd: -2_000_000,
            kind: "revoke".to_owned(),
            note: None,
            ..grant
        };
        let row = credit_grant_row(&revoke);
        assert!(row.contains("-$2.00"), "{row}");
        assert!(row.ends_with('-'), "{row}");
    }

    #[test]
    fn a_hosted_compute_overview_names_its_price_and_totals() {
        let mut overview: AdminCreditsOverview = serde_json::from_value(json!({
            "config": {
                "managed_models_paused": false,
                "hosted_compute_rate_micro_usd_per_hour": 60_000,
                "hosted_compute_rate_configured": true,
                "hosted_compute_paused": false,
                "default_initial_credit_micro_usd": 0,
                "default_model_id": null,
                "registration_mode": null,
                "default_space_quota": null,
                "updated_at": 0
            },
            "compute_supported": true,
            "total_granted_micro_usd": 0,
            "total_spent_micro_usd": 4_200_000,
            "total_compute_spent_micro_usd": 4_200_000,
            "total_compute_seconds": 45_300,
            "active_remaining_exposure_micro_usd": 0,
            "deleted_frozen_remaining_micro_usd": 0,
            "spaces": [{
                "space_id": "01890a5d-ac96-774b-bcce-b302099a805f",
                "space_name": "Work",
                "space_address": "work",
                "space_status": "active",
                "owner_email": "owner@example.com",
                "granted_micro_usd": 0,
                "spent_micro_usd": 4_200_000,
                "compute_spent_micro_usd": 4_200_000,
                "compute_seconds": 45_300,
                "remaining_micro_usd": 0,
                "suspended": false,
                "updated_at": 0
            }]
        }))
        .expect("a credits overview");

        let text = hosted_compute_text(&overview);
        assert!(text.contains("Hosted Compute: $0.06/hr"), "{text}");
        assert!(text.contains("Total spent:   $4.20"), "{text}");
        assert!(text.contains("Total runtime: 12h 35m"), "{text}");
        assert!(text.contains("work"), "{text}");
        assert!(text.contains("12h 35m"), "{text}");

        // `operator compute show` keeps a sub-cent rate's own precision.
        overview.config.hosted_compute_rate_micro_usd_per_hour = 65_000;
        assert!(
            hosted_compute_text(&overview).contains("Hosted Compute: $0.065/hr"),
            "{}",
            hosted_compute_text(&overview)
        );
    }

    #[test]
    fn operator_usage_shows_the_family_it_was_asked_for() {
        let summary: AdminUsageSummary = serde_json::from_value(json!({
            "period": "month",
            "kind": "all",
            "total_cost_micro_usd": 5_200_000,
            "model_cost_micro_usd": 1_000_000,
            "compute_cost_micro_usd": 4_200_000,
            "compute_seconds": 45_300,
            "compute_sessions": 8,
            "cache_savings_micro_usd": 0,
            "calls": 2,
            "active_remaining_exposure_micro_usd": 0,
            "usage": {"uncached_input": 0, "cache_read": 0, "cache_write": 0, "output": 0, "reasoning": 0},
            "daily": [],
            "by_space": [{
                "space_id": "01890a5d-ac96-774b-bcce-b302099a805f",
                "space_name": "Work",
                "space_address": "work",
                "calls": 2,
                "usage": {"uncached_input": 0, "cache_read": 0, "cache_write": 0, "output": 0, "reasoning": 0},
                "cost_micro_usd": 5_200_000,
                "compute_cost_micro_usd": 4_200_000,
                "compute_seconds": 45_300,
                "remaining_micro_usd": 0
            }],
            "by_computer": [{
                "space_id": "01890a5d-ac96-774b-bcce-b302099a805f",
                "computer_id": "01890a5d-ac96-774b-bcce-b302099a8060",
                "sessions": 8,
                "seconds": 45_300,
                "cost_micro_usd": 4_200_000
            }],
            "by_model": [{
                "provider_id": "01890a5d-ac96-774b-bcce-b302099a8061",
                "provider_name": "Deployment",
                "model_name": "test-model",
                "calls": 2,
                "usage": {"uncached_input": 0, "cache_read": 0, "cache_write": 0, "output": 0, "reasoning": 0},
                "cost_micro_usd": 1_000_000,
                "cache_savings_micro_usd": 0
            }]
        }))
        .expect("a usage summary");

        let all = operator_usage_text(&summary, "month", UsageKind::All);
        assert!(all.contains("Models $1.00 · Computers $4.20"), "{all}");
        let work_row = all
            .lines()
            .find(|line| line.contains("Work"))
            .expect("the per-Space row");
        assert!(
            work_row.contains("$1.00") && work_row.contains("$4.20") && work_row.contains("$5.20"),
            "Models and TOTAL split the per-Space total: {work_row}"
        );
        assert!(
            all.contains("Hosted Compute:            12h 35m · 8 sessions · $4.20"),
            "{all}"
        );
        assert!(all.contains("By Computer:"), "{all}");
        assert!(all.contains("By Model:"), "{all}");

        // The server filters one family, so its per-Space cost is that family's
        // spend alone.
        let mut compute_summary = summary.clone();
        compute_summary.total_cost_micro_usd = 4_200_000;
        compute_summary.model_cost_micro_usd = 0;
        compute_summary.calls = 0;
        compute_summary.by_space[0].cost_micro_usd = 4_200_000;
        compute_summary.by_model = Vec::new();
        let compute = operator_usage_text(&compute_summary, "month", UsageKind::Compute);
        assert!(
            compute.contains("Total cost:                $4.20"),
            "{compute}"
        );
        assert!(compute.contains("By Computer:"), "{compute}");
        assert!(!compute.contains("By Model:"), "{compute}");
        assert!(!compute.contains("Calls:"), "{compute}");

        let mut models_summary = summary.clone();
        models_summary.total_cost_micro_usd = 1_000_000;
        models_summary.compute_cost_micro_usd = 0;
        models_summary.compute_seconds = 0;
        models_summary.compute_sessions = 0;
        models_summary.by_space[0].cost_micro_usd = 1_000_000;
        models_summary.by_space[0].compute_cost_micro_usd = 0;
        models_summary.by_space[0].compute_seconds = 0;
        models_summary.by_computer = Vec::new();
        let models = operator_usage_text(&models_summary, "month", UsageKind::Model);
        assert!(
            models.contains("Total cost:                $1.00"),
            "{models}"
        );
        assert!(!models.contains("Hosted Compute:"), "{models}");
        assert!(models.contains("By Model:"), "{models}");
    }
}
