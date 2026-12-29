//! The `neha provider`, `neha catalog`, and `neha model` command families.

use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, bail};
use clap::Subcommand;
use neha::id::Id;
use neha::surface::ModelSource;
use neha::surface::{
    CatalogSearch, CommandCall, ModelDeclaration, ModelOverrideField, ModelOverrides, ModelSet,
    ModelSetEnabled, ProviderAdd, ProviderConnect, ProviderEdit, ProviderPreview, ProviderProtocol,
    ProviderTest, Thinking, ThinkingApi, ThinkingLevel, ThinkingLevelInput, ThinkingOption,
    ThinkingOverride,
};
use neha::usage::{ModelPricing, ProviderScope, format_micro_usd, parse_usd_to_micro_usd};
use neha_record::state::{ModelView, ProviderView};
use neha_space::catalog::{CatalogRefresh, CatalogStatus};
use neha_space_api::responses::{
    CatalogModelMatch, CatalogPreview, CatalogVendor, ModelDefaultResult, ModelSetEnabledResult,
    PreviewModel, ProviderEditResult, ProviderKeyResult, ProviderModelsUpdatedResult,
    ProviderPreviewResult, ProviderRefreshResult, ProviderTestResult, ProviderWriteResult,
    SpaceSettings,
};

use super::resolve::{confirm_destructive, read_secret, resolve_provider};
use super::{parse_thinking, visible_text};
use crate::client::{self, Credential};

#[derive(Subcommand)]
pub(super) enum ProviderCommand {
    /// Add a custom Provider.
    Add {
        /// A friendly name shown in the Provider list.
        #[arg(long)]
        name: Option<String>,
        /// The Provider's base URL, such as http://127.0.0.1:8000/v1.
        #[arg(long)]
        base_url: String,
        /// The protocol: chat-completions, openai-responses, or anthropic-messages.
        #[arg(long, default_value = "chat-completions", value_parser = parse_protocol)]
        protocol: ProviderProtocol,
        /// A Model name at the Provider; repeat for more, or use --discover.
        #[arg(
            long = "model",
            value_name = "NAME",
            required_unless_present = "discover"
        )]
        models: Vec<String>,
        /// The catalog vendor whose metadata the Models inherit.
        #[arg(long)]
        metadata_vendor: Option<String>,
        /// The default Model name; absent lets the Space choose.
        #[arg(long)]
        default_model: Option<String>,
        /// A discovered Model to keep; repeat for more, or omit to keep all.
        #[arg(long, value_name = "NAME", requires = "discover")]
        select: Vec<String>,
        /// A discovered Model to keep enabled while keeping the rest disabled.
        #[arg(
            long = "enable-model",
            value_name = "NAME",
            requires = "discover",
            conflicts_with = "select"
        )]
        enable_models: Vec<String>,
        /// The Space's default thinking level: off, minimal, low, medium, high, or max.
        #[arg(long, value_parser = parse_thinking)]
        thinking: Option<ThinkingLevel>,
        /// Ask the endpoint for its Models instead of naming them.
        #[arg(long, conflicts_with = "models")]
        discover: bool,
        /// Add as a Personal Provider visible only to you on private Bots.
        #[arg(long)]
        personal: bool,
    },
    /// Preview a catalog vendor or custom Provider without connecting it or saving its key.
    Preview {
        /// A catalog vendor preset to preview, such as openai or deepseek.
        #[arg(long, conflicts_with = "models")]
        vendor: Option<String>,
        /// The Provider's base URL, such as http://127.0.0.1:8000/v1.
        #[arg(long, required_unless_present = "vendor")]
        base_url: Option<String>,
        /// The protocol: chat-completions, openai-responses, or anthropic-messages.
        #[arg(long, value_parser = parse_protocol)]
        protocol: Option<ProviderProtocol>,
        /// The catalog vendor whose metadata the Models inherit.
        #[arg(long, conflicts_with = "vendor")]
        metadata_vendor: Option<String>,
        /// A Model name at the Provider; repeat for more, or use --discover.
        #[arg(
            long = "model",
            value_name = "NAME",
            required_unless_present_any = ["discover", "vendor"]
        )]
        models: Vec<String>,
        /// Ask the endpoint for its Models instead of naming them.
        #[arg(long, conflicts_with = "models")]
        discover: bool,
        /// Show the default Model's closest effective level for this preference.
        #[arg(long, value_parser = parse_thinking)]
        default_thinking: Option<ThinkingLevel>,
    },
    /// Connect a Provider the catalog knows.
    Connect {
        /// The catalog id of the Provider, such as openai or deepseek.
        vendor: String,
        /// A friendly name shown in the Provider list.
        #[arg(long)]
        name: Option<String>,
        /// Override the preset base URL.
        #[arg(long)]
        base_url: Option<String>,
        /// Override the preset protocol.
        #[arg(long, value_parser = parse_protocol)]
        protocol: Option<ProviderProtocol>,
        /// The Space's default thinking level.
        #[arg(long, value_parser = parse_thinking)]
        thinking: Option<ThinkingLevel>,
        /// Keep only these discovered Models enabled (disabling the rest); repeat for more.
        #[arg(long = "enable-model", value_name = "NAME")]
        enable_models: Vec<String>,
        /// The default Model name among the enabled Models.
        #[arg(long)]
        default_model: Option<String>,
        /// Use the local catalog snapshot instead of calling the endpoint's `/models`.
        #[arg(long)]
        offline_catalog: bool,
        /// Connect as a Personal Provider visible only to you on private Bots.
        #[arg(long)]
        personal: bool,
    },
    /// Enable a disabled Provider again.
    Enable {
        /// The Provider identifier or exact name.
        provider: String,
    },
    /// Disable a Provider without removing it or its saved key.
    Disable {
        /// The Provider identifier or exact name.
        provider: String,
    },
    /// Replace a Provider's API key (Space or Personal).
    ///
    /// Reads the new key from `--api-key-stdin`, `--api-key-file`,
    /// `NEHA_PROVIDER_KEY`, or a hidden terminal prompt.
    #[command(hide = true, alias = "set-key")]
    Update {
        /// The Provider identifier or exact name.
        provider: String,
        /// Read the new API key from stdin.
        #[arg(long, conflicts_with = "api_key_file")]
        api_key_stdin: bool,
        /// Read the new API key from a file.
        #[arg(long, value_name = "PATH", conflicts_with = "api_key_stdin")]
        api_key_file: Option<PathBuf>,
    },
    /// Change a Provider's name, address, protocol, metadata vendor, or API key.
    Edit {
        /// The Provider identifier or exact name.
        provider: String,
        /// A friendly name; an empty value clears it.
        #[arg(long)]
        name: Option<String>,
        /// The Provider's base URL, such as http://127.0.0.1:8000/v1.
        #[arg(long)]
        base_url: Option<String>,
        /// The protocol: chat-completions, openai-responses, or anthropic-messages.
        #[arg(long, value_parser = parse_protocol)]
        protocol: Option<ProviderProtocol>,
        /// The catalog vendor whose metadata its Models inherit; an empty value clears it.
        #[arg(long)]
        metadata_vendor: Option<String>,
        /// A Model to add to a custom Provider; repeat for more.
        #[arg(long = "add-model", value_name = "NAME")]
        add_models: Vec<String>,
        /// A Model name to remove from a custom Provider; repeat for more.
        #[arg(long = "remove-model", value_name = "NAME")]
        remove_models: Vec<String>,
        /// Rotate the Provider's API key (reads from NEHA_PROVIDER_KEY or a hidden prompt).
        #[arg(long)]
        rotate_key: bool,
        /// Read a new API key from stdin and rotate it.
        #[arg(long, conflicts_with = "api_key_file")]
        api_key_stdin: bool,
        /// Read a new API key from a file and rotate it.
        #[arg(long, value_name = "PATH", conflicts_with = "api_key_stdin")]
        api_key_file: Option<PathBuf>,
    },
    /// Probe a saved Provider's endpoint without changing anything.
    Test {
        /// The Provider identifier or exact name.
        provider: String,
        /// A Model name to look for in the listing.
        #[arg(long)]
        model: Option<String>,
    },
    /// Refresh a Provider's Models from its endpoint or the catalog.
    Refresh {
        /// The Provider identifier or exact name.
        provider: String,
    },
    /// Remove a Provider, its Models, and its saved key.
    Remove {
        /// The Provider identifier or exact name.
        provider: String,
        /// Remove without asking for confirmation.
        #[arg(long)]
        yes: bool,
    },
    /// List connected Providers.
    List {
        /// Print the Provider list as JSON.
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand)]
pub(super) enum CatalogCommand {
    /// List the Providers the catalog knows.
    List {
        /// Print the catalog list as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Show how a catalog vendor's Models resolve, without writing.
    Show {
        /// The catalog id of the Provider, such as openai or deepseek.
        vendor: String,
        /// Override the preset protocol.
        #[arg(long, value_parser = parse_protocol)]
        protocol: Option<ProviderProtocol>,
        /// Print the catalog preview as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Search catalog Models by id, display name, or vendor for one protocol.
    Search {
        /// Free-text search query over Model ids, display names, and vendors.
        #[arg(default_value = "")]
        query: String,
        /// The protocol to resolve thinking levels for.
        #[arg(long, default_value = "chat-completions", value_parser = parse_protocol)]
        protocol: ProviderProtocol,
        /// Maximum number of matches to return (server-capped).
        #[arg(long)]
        limit: Option<u32>,
        /// Print the answer as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Show the catalog cache state.
    Status {
        /// Print the catalog status as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Fetch the catalog from models.dev.
    Refresh,
}

#[derive(Subcommand)]
pub(super) enum ModelCommand {
    /// List the Models the Space offers.
    List {
        /// Print the Model list as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Make a Model the Space's default Model.
    Default {
        /// The Model identifier or exact Model name.
        model: String,
    },
    /// Enable disabled Models again.
    Enable {
        /// Model identifiers or exact Model names.
        #[arg(required = true)]
        models: Vec<String>,
    },
    /// Disable Models without removing them.
    Disable {
        /// Model identifiers or exact Model names.
        #[arg(required = true)]
        models: Vec<String>,
    },
    /// Override only the stated fields of a Model.
    Set {
        /// The Model identifier or exact Model name.
        model: String,
        /// The Model's context window in tokens.
        #[arg(long)]
        context_limit: Option<u32>,
        /// The Model's largest reply in tokens.
        #[arg(long)]
        max_output: Option<u32>,
        /// The Model reads images.
        #[arg(long, conflicts_with = "no_images")]
        images: bool,
        /// The Model does not read images.
        #[arg(long, conflicts_with = "images")]
        no_images: bool,
        /// The Model can call tools.
        #[arg(long, conflicts_with = "no_tools")]
        tools: bool,
        /// The Model cannot call tools.
        #[arg(long, conflicts_with = "tools")]
        no_tools: bool,
        /// One LEVEL or LEVEL=API per level, replacing the whole mapping.
        #[arg(long = "level", value_name = "LEVEL[=API]")]
        levels: Vec<String>,
        /// The Model does not think.
        #[arg(long, conflicts_with = "levels")]
        no_thinking: bool,
        /// Input price in USD per 1M tokens (e.g. 2.50).
        #[arg(long, value_name = "USD", conflicts_with = "free")]
        input_price: Option<String>,
        /// Output price in USD per 1M tokens (e.g. 10.00).
        #[arg(long, value_name = "USD", conflicts_with = "free")]
        output_price: Option<String>,
        /// Optional prompt cache read price in USD per 1M tokens.
        #[arg(long, value_name = "USD", conflicts_with = "free")]
        cache_read_price: Option<String>,
        /// Optional prompt cache write price in USD per 1M tokens.
        #[arg(long, value_name = "USD", conflicts_with = "free")]
        cache_write_price: Option<String>,
        /// Mark this Model explicitly free ($0 input / $0 output).
        #[arg(long)]
        free: bool,
    },
    /// Clear stated overrides, or every override when no field is named.
    Reset {
        /// The Model identifier or exact Model name.
        model: String,
        /// The field to restore: context_limit, max_output, reads_images, tools, thinking, or pricing.
        #[arg(long = "field", value_name = "FIELD", value_parser = parse_override_field)]
        fields: Vec<ModelOverrideField>,
    },
    /// Change a Model's thinking mapping.
    Thinking {
        #[command(subcommand)]
        action: ModelThinkingCommand,
    },
}

#[derive(Subcommand)]
pub(super) enum ModelThinkingCommand {
    /// Replace the value each thinking level sends to the Provider API.
    Set {
        /// The Model identifier or exact Model name.
        model: String,
        /// One LEVEL or LEVEL=API per level, replacing the whole mapping: a
        /// level it does not name is removed. An empty API sends no value, and
        /// off sends none.
        #[arg(long = "level", value_name = "LEVEL[=API]", required = true)]
        levels: Vec<String>,
    },
    /// Clear a catalog Model's override, or restore a manual Model's
    /// protocol defaults when it has a thinking mapping.
    Reset {
        /// The Model identifier or exact Model name.
        model: String,
    },
}

pub(super) async fn provider(command: ProviderCommand) -> Result<()> {
    let credential = Credential::load()?;
    match command {
        ProviderCommand::Add {
            name,
            base_url,
            protocol,
            models,
            metadata_vendor,
            default_model,
            select,
            enable_models,
            thinking,
            discover,
            personal,
        } => {
            let api_key = provider_key()?;
            let declarations = models
                .into_iter()
                .map(|name| ModelDeclaration {
                    name,
                    overrides: ModelOverrides::default(),
                })
                .collect();
            let result: ProviderWriteResult = client::command_typed(
                &credential,
                CommandCall::ProviderAdd(ProviderAdd {
                    name,
                    declarations,
                    metadata_vendor,
                    protocol,
                    base_url: base_url.clone(),
                    api_key,
                    default_model,
                    selected_models: select,
                    enabled_models: enable_models,
                    thinking,
                    vendor: None,
                    discover,
                    personal,
                }),
            )
            .await?;
            println!("Connected Provider {} to {base_url}.", result.provider);
            for model in &result.models {
                println!("  Model {}", visible_text(&model.name));
            }
        }
        ProviderCommand::Preview {
            vendor,
            base_url,
            protocol,
            metadata_vendor,
            models,
            discover,
            default_thinking,
        } => {
            let declarations = models
                .into_iter()
                .map(|name| ModelDeclaration {
                    name,
                    overrides: ModelOverrides::default(),
                })
                .collect();
            let protocol = if vendor.is_some() {
                protocol
            } else {
                Some(protocol.unwrap_or(ProviderProtocol::ChatCompletions))
            };
            let result: ProviderPreviewResult = client::command_typed(
                &credential,
                CommandCall::ProviderPreview(ProviderPreview {
                    vendor,
                    base_url: base_url.unwrap_or_default(),
                    protocol,
                    api_key: discover.then(provider_key_optional).flatten(),
                    metadata_vendor,
                    models: declarations,
                    discover,
                }),
            )
            .await?;
            print_resolved_provider(
                "Provider preview",
                result.protocol.as_str(),
                Some(result.base_url.as_str()),
                result.metadata_vendor.as_deref(),
                Some(result.discovery_mode.as_str()),
                result.default_model.as_deref(),
                &result.models,
            )?;
            if let Some(suggested) = &result.suggested_base_url {
                println!("  Suggested base URL: {}", visible_text(suggested));
            }
            if let Some(wanted) = default_thinking {
                let effective = result
                    .default_model
                    .as_deref()
                    .and_then(|name| result.models.iter().find(|model| model.name == name))
                    .and_then(|model| effective_thinking(model, wanted));
                match effective {
                    Some(level) => println!(
                        "  Default thinking: {} (runs at {})",
                        thinking_level_text(wanted),
                        thinking_level_text(level)
                    ),
                    None => println!(
                        "  Default thinking: {} (runs at none)",
                        thinking_level_text(wanted)
                    ),
                }
            }
            println!("No Provider was connected.");
        }
        ProviderCommand::Connect {
            vendor,
            name,
            base_url,
            protocol,
            thinking,
            enable_models,
            default_model,
            offline_catalog,
            personal,
        } => {
            let api_key = provider_key()?;
            let result: ProviderWriteResult = client::command_typed(
                &credential,
                CommandCall::ProviderConnect(ProviderConnect {
                    name,
                    vendor: vendor.clone(),
                    api_key,
                    base_url,
                    protocol,
                    thinking,
                    discover: !offline_catalog,
                    enabled_models: enable_models,
                    default_model,
                    personal,
                }),
            )
            .await?;
            println!("Connected Provider {} from {vendor}.", result.provider);
            for model in &result.models {
                println!("  Model {}", visible_text(&model.name));
            }
        }
        ProviderCommand::Refresh { provider } => {
            let provider = resolve_provider(&credential, &provider).await?;
            let result: ProviderRefreshResult =
                client::command_typed(&credential, CommandCall::ProviderRefresh { provider })
                    .await?;
            for model in &result.models {
                println!("  Model {} ({})", model.id, visible_text(&model.name));
            }
        }
        ProviderCommand::Enable { provider } => {
            let provider = resolve_provider(&credential, &provider).await?;
            let result: ProviderEditResult = client::command_typed(
                &credential,
                CommandCall::ProviderEdit(provider_state_edit(provider, true)),
            )
            .await?;
            println!("Enabled Provider {}.", result.provider);
        }
        ProviderCommand::Disable { provider } => {
            let provider = resolve_provider(&credential, &provider).await?;
            let result: ProviderEditResult = client::command_typed(
                &credential,
                CommandCall::ProviderEdit(provider_state_edit(provider, false)),
            )
            .await?;
            println!("Disabled Provider {}.", result.provider);
        }
        ProviderCommand::Update {
            provider,
            api_key_stdin,
            api_key_file,
        } => {
            let provider = resolve_provider(&credential, &provider).await?;
            let api_key = read_provider_key(api_key_stdin, api_key_file.as_deref())?;
            let result: ProviderEditResult = client::command_typed(
                &credential,
                CommandCall::ProviderEdit(provider_key_edit(provider, api_key)),
            )
            .await?;
            println!("Updated API key for Provider {}.", result.provider);
        }
        ProviderCommand::Edit {
            provider,
            name,
            base_url,
            protocol,
            metadata_vendor,
            add_models,
            remove_models,
            rotate_key,
            api_key_stdin,
            api_key_file,
        } => {
            let provider = resolve_provider(&credential, &provider).await?;
            let wants_key = rotate_key || api_key_stdin || api_key_file.is_some();
            let has_edit_fields = name.is_some()
                || base_url.is_some()
                || protocol.is_some()
                || metadata_vendor.is_some()
                || !add_models.is_empty()
                || !remove_models.is_empty();
            if has_edit_fields || !wants_key {
                let edit = provider_edit(
                    provider,
                    name,
                    base_url,
                    protocol,
                    metadata_vendor,
                    add_models,
                    remove_models,
                )?;
                let result: ProviderEditResult =
                    client::command_typed(&credential, CommandCall::ProviderEdit(edit)).await?;
                println!("Updated Provider {}.", result.provider);
                if let Some(models) = result.models.as_ref() {
                    for model in models {
                        println!("  Model {} ({})", model.id, visible_text(&model.name));
                    }
                }
            }
            if wants_key {
                let api_key = read_provider_key(api_key_stdin, api_key_file.as_deref())?;
                let result: ProviderEditResult = client::command_typed(
                    &credential,
                    CommandCall::ProviderEdit(provider_key_edit(provider, api_key)),
                )
                .await?;
                println!("Updated API key for Provider {}.", result.provider);
            }
        }
        ProviderCommand::Test { provider, model } => {
            let provider = resolve_provider(&credential, &provider).await?;
            let result: ProviderTestResult = client::command_typed(
                &credential,
                CommandCall::ProviderTest(ProviderTest {
                    provider: Some(provider),
                    vendor: None,
                    base_url: None,
                    protocol: None,
                    api_key: String::new(),
                    model,
                }),
            )
            .await?;
            print_provider_test(&result);
            if !result.ok {
                bail!("Provider test failed: {}", result.status.as_str());
            }
        }
        ProviderCommand::Remove { provider, yes } => {
            let provider = resolve_provider(&credential, &provider).await?;
            confirm_destructive(yes, &format!("Remove Provider {provider}?"))?;
            let _: ProviderKeyResult =
                client::command_typed(&credential, CommandCall::ProviderRemove { provider })
                    .await?;
            println!("Removed Provider {provider}.");
        }
        ProviderCommand::List { json } => {
            let result: Vec<ProviderView> =
                client::command_typed(&credential, CommandCall::ProviderList).await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&result)?);
                return Ok(());
            }
            for provider in &result {
                println!("{}", provider_row(provider));
            }
        }
    }

    Ok(())
}

pub(super) async fn catalog(command: CatalogCommand) -> Result<()> {
    let credential = Credential::load()?;
    match command {
        CatalogCommand::List { json } => {
            let result: Vec<CatalogVendor> =
                client::command_typed(&credential, CommandCall::CatalogList).await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&result)?);
                return Ok(());
            }
            for provider in &result {
                let protocol = provider.protocol.map_or_else(
                    || "unsupported".to_owned(),
                    |protocol| protocol.as_str().to_owned(),
                );
                println!(
                    "{}  {}  {}  {} models{}",
                    provider.id,
                    provider.name,
                    protocol,
                    provider.model_count,
                    if provider.selectable {
                        ""
                    } else {
                        "  (not connectable)"
                    }
                );
            }
        }
        CatalogCommand::Show {
            vendor,
            protocol,
            json,
        } => {
            let title = format!("Catalog {vendor}");
            let result: CatalogPreview =
                client::command_typed(&credential, CommandCall::CatalogShow { vendor, protocol })
                    .await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&result)?);
                return Ok(());
            }
            print_resolved_provider(
                &title,
                result.protocol.as_str(),
                result.base_url.as_deref(),
                None,
                None,
                result.default_model.as_deref(),
                &result.models,
            )?;
        }
        CatalogCommand::Search {
            query,
            protocol,
            limit,
            json,
        } => {
            let matches: Vec<CatalogModelMatch> = client::command_typed(
                &credential,
                CommandCall::CatalogSearch(CatalogSearch {
                    query,
                    protocol,
                    limit,
                }),
            )
            .await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&matches)?);
            } else {
                for entry in &matches {
                    println!("{}", catalog_search_row(entry));
                }
            }
        }
        CatalogCommand::Status { json } => {
            let status: CatalogStatus =
                client::command_typed(&credential, CommandCall::CatalogStatus).await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&status)?);
                return Ok(());
            }
            println!(
                "Catalog: {} ({} Providers, {} Models)",
                status.source, status.provider_count, status.model_count
            );
            if status.builtin {
                println!("  Built-in snapshot; run `neha catalog refresh` to cache a fresh one.");
            } else {
                println!("  Cache: {}", status.cache_path);
                if let Some(age) = status.age_seconds {
                    println!("  Age: {age}s; stale: {}", status.stale);
                }
                if let Some(etag) = status.etag.as_deref() {
                    println!("  ETag: {etag}");
                }
            }
        }
        CatalogCommand::Refresh => {
            let result: CatalogRefresh =
                client::command_typed(&credential, CommandCall::CatalogRefresh).await?;
            println!(
                "Catalog refreshed: {} Providers, {} Models (changed: {}).",
                result.status.provider_count, result.status.model_count, result.changed
            );
        }
    }

    Ok(())
}

/// Formats one `neha catalog search` match as a single line.
fn catalog_search_row(entry: &CatalogModelMatch) -> String {
    let mut parts = vec![visible_text(&entry.id), visible_text(&entry.vendor)];
    if let Some(name) = entry
        .display_name
        .as_deref()
        .filter(|name| !name.is_empty() && *name != entry.id)
    {
        parts.push(visible_text(name));
    }
    if let Some(context_limit) = entry.context_limit {
        parts.push(format!("ctx {context_limit}"));
    }
    if let Some(max_output) = entry.max_output {
        parts.push(format!("out {max_output}"));
    }
    let mut caps = Vec::new();
    if entry.tools {
        caps.push("tools");
    }
    if entry.reads_images {
        caps.push("vision");
    }
    if entry.thinking.is_some() {
        caps.push("thinking");
    }
    if !caps.is_empty() {
        parts.push(caps.join(","));
    }
    parts.join("  ")
}

/// Builds a Model pricing override from the explicit price flags, preserving
/// the existing non-token rates (including native realtime pricing) the CLI
/// cannot edit.
fn price_override(
    input_price: Option<&str>,
    output_price: Option<&str>,
    cache_read_price: Option<&str>,
    cache_write_price: Option<&str>,
    existing: Option<&ModelPricing>,
) -> Result<ModelPricing> {
    let input = match input_price {
        Some(raw) => parse_usd_to_micro_usd(raw)
            .map_err(|e| anyhow::anyhow!("invalid --input-price: {e}"))?,
        None => existing
            .map(|p| p.input)
            .context("provide --input-price when setting pricing on an unpriced Model")?,
    };
    let output = match output_price {
        Some(raw) => parse_usd_to_micro_usd(raw)
            .map_err(|e| anyhow::anyhow!("invalid --output-price: {e}"))?,
        None => existing
            .map(|p| p.output)
            .context("provide --output-price when setting pricing on an unpriced Model")?,
    };
    let cache_read = match cache_read_price {
        Some(raw) => Some(
            parse_usd_to_micro_usd(raw)
                .map_err(|e| anyhow::anyhow!("invalid --cache-read-price: {e}"))?,
        ),
        None => existing.and_then(|p| p.cache_read),
    };
    let cache_write = match cache_write_price {
        Some(raw) => Some(
            parse_usd_to_micro_usd(raw)
                .map_err(|e| anyhow::anyhow!("invalid --cache-write-price: {e}"))?,
        ),
        None => existing.and_then(|p| p.cache_write),
    };
    Ok(ModelPricing {
        input,
        output,
        cache_read,
        cache_write,
        reasoning: existing.and_then(|p| p.reasoning),
        context_over_200k: existing.and_then(|p| p.context_over_200k.clone()),
        audio_input_per_minute: existing.and_then(|p| p.audio_input_per_minute),
        tts_per_million_chars: existing.and_then(|p| p.tts_per_million_chars),
        web_search_per_1k: existing.and_then(|p| p.web_search_per_1k),
        realtime: existing.and_then(|p| p.realtime.clone()),
    })
}

pub(super) async fn model(command: ModelCommand) -> Result<()> {
    let credential = Credential::load()?;
    match command {
        ModelCommand::List { json } => {
            let models: Vec<ModelView> =
                client::command_typed(&credential, CommandCall::ModelList).await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&models)?);
                return Ok(());
            }
            let settings: SpaceSettings =
                client::command_typed(&credential, CommandCall::SpaceSettings).await?;
            let default = models.iter().find(|model| model.is_default);
            match default {
                Some(model) => println!(
                    "Default Model: {} ({})",
                    model.id,
                    visible_text(&model.name)
                ),
                None => println!("Default Model: none"),
            }
            let wanted = settings
                .default_thinking_preference
                .or(settings.default_thinking)
                .unwrap_or(ThinkingLevel::Medium);
            match default {
                Some(model) => match effective_thinking(model, wanted) {
                    Some(level) => println!(
                        "Default thinking: {} (runs at {})",
                        thinking_level_text(wanted),
                        thinking_level_text(level)
                    ),
                    None => println!(
                        "Default thinking: {} (runs at none)",
                        thinking_level_text(wanted)
                    ),
                },
                None => println!("Default thinking: {}", thinking_level_text(wanted)),
            }
            for model in &models {
                println!(
                    "{}  {}  {}{}{}",
                    model.id,
                    visible_text(&model.name),
                    model_summary(model),
                    model_markers(model),
                    if model.is_default { "  default" } else { "" }
                );
            }
        }
        ModelCommand::Default { model } => {
            let model = resolve_model(&credential, &model).await?;
            let result: ModelDefaultResult =
                client::command_typed(&credential, CommandCall::ModelDefault { model }).await?;
            println!("{}", model_default_line(&result)?);
        }
        ModelCommand::Enable { models } => set_models_enabled(&credential, &models, true).await?,
        ModelCommand::Disable { models } => set_models_enabled(&credential, &models, false).await?,
        ModelCommand::Set {
            model,
            context_limit,
            max_output,
            images,
            no_images,
            tools,
            no_tools,
            levels,
            no_thinking,
            input_price,
            output_price,
            cache_read_price,
            cache_write_price,
            free,
        } => {
            let has_price = free
                || input_price.is_some()
                || output_price.is_some()
                || cache_read_price.is_some()
                || cache_write_price.is_some();
            if context_limit.is_none()
                && max_output.is_none()
                && !images
                && !no_images
                && !tools
                && !no_tools
                && levels.is_empty()
                && !no_thinking
                && !has_price
            {
                bail!("model set needs at least one field to override");
            }
            let model = resolve_model(&credential, &model).await?;
            let pricing = if free {
                Some(ModelPricing::free())
            } else if has_price {
                let existing = model_list(&credential)
                    .await?
                    .into_iter()
                    .find(|view| view.id == model)
                    .and_then(|view| view.pricing);
                Some(price_override(
                    input_price.as_deref(),
                    output_price.as_deref(),
                    cache_read_price.as_deref(),
                    cache_write_price.as_deref(),
                    existing.as_ref(),
                )?)
            } else {
                None
            };
            let mut overrides = ModelOverrides {
                context_limit,
                max_output,
                reads_images: stated_bool(images, no_images),
                tools: stated_bool(tools, no_tools),
                thinking: no_thinking.then_some(ThinkingOverride::Disabled),
                pricing,
                speech: None,
                enabled: None,
            };
            if !levels.is_empty() {
                let protocol = model_protocol(&credential, model).await?;
                let options = levels
                    .iter()
                    .map(|value| {
                        let input = parse_thinking_level(value)?;
                        Ok(ThinkingOption {
                            level: input.level,
                            api: thinking_api_value(protocol, input.api)?,
                        })
                    })
                    .collect::<Result<Vec<_>>>()?;
                overrides.thinking = Some(ThinkingOverride::Mapping(Thinking { levels: options }));
            }
            let result: ProviderModelsUpdatedResult = client::command_typed(
                &credential,
                CommandCall::ModelSet(ModelSet { model, overrides }),
            )
            .await?;
            print_model_update(&result, model, None)?;
        }
        ModelCommand::Reset { model, fields } => {
            let model = resolve_model(&credential, &model).await?;
            let result: ProviderModelsUpdatedResult =
                client::command_typed(&credential, CommandCall::ModelReset { model, fields })
                    .await?;
            print_model_update(&result, model, None)?;
        }
        ModelCommand::Thinking { action } => {
            let (reference, levels) = match action {
                ModelThinkingCommand::Set { model, levels } => (
                    model,
                    Some(
                        levels
                            .iter()
                            .map(|value| parse_thinking_level(value))
                            .collect::<Result<Vec<_>>>()?,
                    ),
                ),
                ModelThinkingCommand::Reset { model } => (model, None),
            };
            let model = resolve_model(&credential, &reference).await?;
            let call = match levels {
                Some(levels) => {
                    let protocol = model_protocol(&credential, model).await?;
                    let options = levels
                        .into_iter()
                        .map(|input| {
                            Ok(ThinkingOption {
                                level: input.level,
                                api: thinking_api_value(protocol, input.api)?,
                            })
                        })
                        .collect::<Result<Vec<_>>>()?;
                    CommandCall::ModelSet(ModelSet {
                        model,
                        overrides: ModelOverrides {
                            thinking: Some(ThinkingOverride::Mapping(Thinking { levels: options })),
                            ..ModelOverrides::default()
                        },
                    })
                }
                None => {
                    let view = model_list(&credential)
                        .await?
                        .into_iter()
                        .find(|view| view.id == model)
                        .context("no such Model")?;
                    let catalog_backed = matches!(view.source, Some(ModelSource::Catalog { .. }));
                    if catalog_backed || view.thinking.is_none() {
                        // A catalog Model reads its mapping from the catalog
                        // again; a Model that never had one has nothing to
                        // restore.
                        CommandCall::ModelReset {
                            model,
                            fields: vec![ModelOverrideField::Thinking],
                        }
                    } else {
                        // A manual Model's mapping restores the defaults of
                        // its protocol rather than clearing the override.
                        let protocol = model_protocol(&credential, model).await?;
                        CommandCall::ModelSet(ModelSet {
                            model,
                            overrides: ModelOverrides {
                                thinking: Some(ThinkingOverride::Mapping(Thinking::defaults(
                                    protocol,
                                ))),
                                ..ModelOverrides::default()
                            },
                        })
                    }
                }
            };
            let result: ProviderModelsUpdatedResult =
                client::command_typed(&credential, call).await?;
            let selected = result
                .models
                .iter()
                .find(|view| view.id == model)
                .context("no Model in the answer")?;
            let name = visible_text(&selected.name);
            let sends = match selected.thinking.as_ref() {
                Some(thinking) => format!("it sends {}", thinking_mapping_text(thinking)),
                None => "it sends no reasoning control".to_owned(),
            };
            println!("The thinking levels of {name} are updated; {sends}.");
        }
    }

    Ok(())
}

/// Reads the Models the Space offers.
async fn model_list(credential: &Credential) -> Result<Vec<ModelView>> {
    client::command_typed(credential, CommandCall::ModelList).await
}

/// Enables or disables several Models, grouped into one write per Provider.
async fn set_models_enabled(
    credential: &Credential,
    references: &[String],
    enabled: bool,
) -> Result<()> {
    let listed = model_list(credential).await?;
    let mut by_provider: std::collections::BTreeMap<Id, Vec<Id>> =
        std::collections::BTreeMap::new();
    for reference in references {
        let model = resolve_model(credential, reference).await?;
        let provider = listed
            .iter()
            .find(|view| view.id == model)
            .map(|view| view.provider)
            .context("the Model has no Provider")?;
        by_provider.entry(provider).or_default().push(model);
    }
    for (provider, models) in by_provider {
        let result: ModelSetEnabledResult = client::command_typed(
            credential,
            CommandCall::ModelSetEnabled(ModelSetEnabled {
                provider,
                models,
                enabled,
            }),
        )
        .await?;
        println!(
            "{} {} Models of Provider {provider}.",
            if enabled { "Enabled" } else { "Disabled" },
            result.updated
        );
        if !result.skipped_default.is_empty() {
            let ids = result
                .skipped_default
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(", ");
            println!("  Kept the Space default Model {ids} enabled.");
        }
    }
    Ok(())
}

/// Resolves a Model id, or an exact name held by exactly one Model.
async fn resolve_model(credential: &Credential, reference: &str) -> Result<Id> {
    if let Ok(model) = reference.parse::<Id>() {
        return Ok(model);
    }
    let models = model_list(credential).await?;
    let matching = models
        .iter()
        .filter(|model| model.name == reference)
        .collect::<Vec<_>>();
    match matching.as_slice() {
        [model] => Ok(model.id),
        [] => bail!("no Model is named {reference:?}"),
        _ => {
            let candidates = matching
                .iter()
                .map(|model| format!("{} (Provider {})", model.id, model.provider))
                .collect::<Vec<_>>()
                .join(", ");
            bail!("Model name {reference:?} is ambiguous; use a Model id. Candidates: {candidates}")
        }
    }
}

/// The line `neha model default` prints for one answer.
///
/// A Space answer lists the Provider's Models, so the new default's name comes
/// from the answer itself. A Deployment answer names only its Provider and
/// scope: the Model's name lives in the Operator's catalog, which a Space's
/// answer does not repeat.
fn model_default_line(result: &ModelDefaultResult) -> Result<String> {
    match result {
        ModelDefaultResult::Space {
            models,
            default_model,
            ..
        } => {
            let selected = models
                .iter()
                .find(|view| view.id == *default_model)
                .context("no default Model in the answer")?;
            Ok(format!(
                "The default Model is now {default_model} ({}).",
                visible_text(&selected.name)
            ))
        }
        ModelDefaultResult::Deployment {
            provider,
            default_model,
            scope,
        } => Ok(format!(
            "The default Model is now {default_model} ({} Provider {provider}).",
            scope.as_str()
        )),
    }
}

/// Reads the protocol of the Provider that offers one Model.
async fn model_protocol(credential: &Credential, model: Id) -> Result<ProviderProtocol> {
    let models = model_list(credential).await?;
    let selected = models
        .iter()
        .find(|view| view.id == model)
        .context("no such Model")?;
    let result: Vec<ProviderView> =
        client::command_typed(credential, CommandCall::ProviderList).await?;
    let selected = result
        .iter()
        .find(|view| view.id == selected.provider)
        .context("the Model has no Provider")?;
    parse_protocol(&selected.protocol)
}

/// The facts one printed Model row reads.
trait ModelFacts {
    fn name(&self) -> &str;
    fn context_limit(&self) -> u32;
    fn max_output(&self) -> u32;
    fn reads_images(&self) -> bool;
    fn tools(&self) -> bool;
    fn thinks(&self) -> bool;
    fn thinking(&self) -> Option<&Thinking>;
    fn thinking_levels(&self) -> &[ThinkingLevel];
    fn source(&self) -> Option<&ModelSource>;
    fn metadata_unavailable(&self) -> Option<bool>;
    fn overrides(&self) -> Option<&ModelOverrides>;
    fn display_name(&self) -> Option<&str>;
    fn status(&self) -> Option<&str>;
    fn pricing(&self) -> Option<&ModelPricing>;
    fn scope(&self) -> Option<ProviderScope>;
}

impl ModelFacts for ModelView {
    fn name(&self) -> &str {
        &self.name
    }
    fn context_limit(&self) -> u32 {
        self.context_limit
    }
    fn max_output(&self) -> u32 {
        self.max_output
    }
    fn reads_images(&self) -> bool {
        self.reads_images
    }
    fn tools(&self) -> bool {
        self.tools
    }
    fn thinks(&self) -> bool {
        self.thinks
    }
    fn thinking(&self) -> Option<&Thinking> {
        self.thinking.as_ref()
    }
    fn thinking_levels(&self) -> &[ThinkingLevel] {
        &self.thinking_levels
    }
    fn source(&self) -> Option<&ModelSource> {
        self.source.as_ref()
    }
    fn metadata_unavailable(&self) -> Option<bool> {
        self.metadata_unavailable
    }
    fn overrides(&self) -> Option<&ModelOverrides> {
        self.overrides.as_ref()
    }
    fn display_name(&self) -> Option<&str> {
        self.display_name.as_deref()
    }
    fn status(&self) -> Option<&str> {
        self.status.as_deref()
    }
    fn pricing(&self) -> Option<&ModelPricing> {
        self.pricing.as_ref()
    }
    fn scope(&self) -> Option<ProviderScope> {
        Some(self.scope)
    }
}

impl ModelFacts for PreviewModel {
    fn name(&self) -> &str {
        &self.name
    }
    fn context_limit(&self) -> u32 {
        self.context_limit
    }
    fn max_output(&self) -> u32 {
        self.max_output
    }
    fn reads_images(&self) -> bool {
        self.reads_images
    }
    fn tools(&self) -> bool {
        self.tools
    }
    fn thinks(&self) -> bool {
        self.thinks
    }
    fn thinking(&self) -> Option<&Thinking> {
        self.thinking.as_ref()
    }
    fn thinking_levels(&self) -> &[ThinkingLevel] {
        &self.thinking_levels
    }
    fn source(&self) -> Option<&ModelSource> {
        self.source.as_ref()
    }
    fn metadata_unavailable(&self) -> Option<bool> {
        self.metadata_unavailable
    }
    fn overrides(&self) -> Option<&ModelOverrides> {
        self.overrides.as_ref()
    }
    fn display_name(&self) -> Option<&str> {
        self.display_name.as_deref()
    }
    fn status(&self) -> Option<&str> {
        self.status.as_deref()
    }
    fn pricing(&self) -> Option<&ModelPricing> {
        self.pricing.as_ref()
    }
    fn scope(&self) -> Option<ProviderScope> {
        None
    }
}

/// One `neha provider list` row: identity, scope, protocol, address, and state.
fn provider_row(provider: &ProviderView) -> String {
    let name = provider
        .name
        .as_deref()
        .map(visible_text)
        .unwrap_or_else(|| "-".to_owned());
    format!(
        "{}  {}  {}  {}  {}  {}{}",
        provider.id,
        provider.scope.as_str(),
        name,
        provider.vendor.as_deref().unwrap_or("-"),
        provider.protocol,
        provider.base_url,
        if provider.enabled == Some(false) {
            "  paused"
        } else {
            ""
        }
    )
}

/// Prints the resolved fields shared by catalog and custom previews.
fn print_resolved_provider<T: ModelFacts>(
    title: &str,
    protocol: &str,
    base_url: Option<&str>,
    metadata_vendor: Option<&str>,
    discovery_mode: Option<&str>,
    default_model: Option<&str>,
    models: &[T],
) -> Result<()> {
    println!("{title}");
    println!("  Protocol: {protocol}");
    println!("  Base URL: {}", base_url.unwrap_or("-"));
    if let Some(vendor) = metadata_vendor {
        println!("  Metadata vendor: {vendor}");
    }
    if let Some(mode) = discovery_mode {
        println!("  Discovery: {mode}");
    }
    println!("  Default Model: {}", default_model.unwrap_or("none"));
    for model in models {
        let is_default = default_model == Some(model.name());
        println!(
            "  {}  {}{}{}",
            visible_text(model.name()),
            model_summary(model),
            model_markers(model),
            if is_default { "  default" } else { "" }
        );
    }
    Ok(())
}

/// The capability fields and source printed for one resolved Model.
fn model_summary<T: ModelFacts>(model: &T) -> String {
    let images = if model.reads_images() {
        "images"
    } else {
        "no images"
    };
    let tools = if model.tools() { "tools" } else { "no tools" };
    format!(
        "context {}  max output {}  {images}  {}  {tools}  source {}",
        model.context_limit(),
        model.max_output(),
        thinking_text(model),
        model_source(model)
    )
}

/// Stable markers that follow a Model's resolved fields.
fn model_markers<T: ModelFacts>(model: &T) -> String {
    let mut markers = Vec::new();
    match model.scope() {
        Some(ProviderScope::Deployment) => markers.push("deployment".to_owned()),
        Some(ProviderScope::Personal) => markers.push("personal".to_owned()),
        Some(ProviderScope::Space) | None => {}
    }
    if let Some(pricing) = model.pricing() {
        if pricing.input == 0 && pricing.output == 0 {
            markers.push("free".to_owned());
        } else if model.scope() == Some(ProviderScope::Deployment) {
            markers.push(format!(
                "{}/{} credits/1M",
                neha::usage::format_credits_rate(pricing.input),
                neha::usage::format_credits_rate(pricing.output)
            ));
        } else {
            markers.push(format!(
                "{}/{}/1M",
                format_micro_usd(pricing.input),
                format_micro_usd(pricing.output)
            ));
        }
    }
    if let Some(overrides) = model.overrides() {
        if !overrides.is_empty_except_enabled() {
            markers.push("custom".to_owned());
        }
        if overrides.enabled == Some(false) {
            markers.push("disabled".to_owned());
        }
    }
    if model.status() == Some("deprecated") {
        markers.push("deprecated".to_owned());
    }
    if model
        .metadata_unavailable()
        .unwrap_or_else(|| model_source(model) == "fallback")
    {
        markers.push("metadata unavailable".to_owned());
    }
    if let Some(display_name) = model.display_name()
        && display_name != model.name()
    {
        markers.push(format!("display_name {}", visible_text(display_name)));
    }
    if markers.is_empty() {
        String::new()
    } else {
        format!("  {}", markers.join("  "))
    }
}

/// The source marker of one Model; an older answer names a legacy Model.
fn model_source<T: ModelFacts>(model: &T) -> &'static str {
    model.source().map_or("legacy", ModelSource::as_str)
}

/// The thinking capabilities printed for one Model.
fn thinking_text<T: ModelFacts>(model: &T) -> String {
    if !model.thinks() {
        return "no thinking".to_owned();
    }
    if let Some(thinking) = model.thinking() {
        let text = thinking_line(Some(thinking));
        if text != "thinks" {
            return text;
        }
    }
    // A record written before mappings existed names its levels the old way.
    if !model.thinking_levels().is_empty() {
        return format!(
            "thinks ({})",
            model
                .thinking_levels()
                .iter()
                .map(|level| level.as_str())
                .collect::<Vec<_>>()
                .join(",")
        );
    }
    "thinks".to_owned()
}

/// The closest thinking level the default Model accepts.
fn effective_thinking<T: ModelFacts>(model: &T, wanted: ThinkingLevel) -> Option<ThinkingLevel> {
    if !model.thinks() {
        return None;
    }
    let mut levels: Vec<ThinkingLevel> = model
        .thinking()
        .map(|thinking| thinking.levels.iter().map(|option| option.level).collect())
        .unwrap_or_default();
    if levels.is_empty() {
        levels = model.thinking_levels().to_vec();
    }
    if levels.is_empty() {
        levels = ThinkingLevel::ALL.to_vec();
    }
    levels
        .into_iter()
        .min_by_key(|level| i32::from(*level as u8).abs_diff(i32::from(wanted as u8)))
}

/// Prints the Model a state command changed.
///
/// A stated `enabled` names the new state of `neha model enable|disable`; no
/// state is a set or reset that leaves enabled as it was.
fn print_model_update(
    result: &ProviderModelsUpdatedResult,
    model: Id,
    state: Option<bool>,
) -> Result<()> {
    let selected = result
        .models
        .iter()
        .find(|view| view.id == model)
        .context("no updated Model in the answer")?;
    let name = visible_text(&selected.name);
    match state {
        Some(true) => println!("Enabled Model {model} ({name})."),
        Some(false) => println!("Disabled Model {model} ({name})."),
        None => println!("Updated Model {model} ({name})."),
    }
    Ok(())
}

/// Converts one stated pair of boolean flags to an override.
fn stated_bool(yes: bool, no: bool) -> Option<bool> {
    if yes { Some(true) } else { no.then_some(false) }
}

/// The stable CLI spelling of one thinking level.
fn thinking_level_text(level: ThinkingLevel) -> &'static str {
    match level {
        ThinkingLevel::Off => "off",
        ThinkingLevel::Minimal => "minimal",
        ThinkingLevel::Low => "low",
        ThinkingLevel::Medium => "medium",
        ThinkingLevel::High => "high",
        ThinkingLevel::Max => "max",
    }
}

/// The `provider_edit` parameters that replace only a Provider's API key.
fn provider_key_edit(provider: Id, api_key: String) -> ProviderEdit {
    ProviderEdit {
        provider,
        api_key: Some(api_key),
        name: None,
        enabled: None,
        base_url: None,
        protocol: None,
        metadata_vendor: None,
        add_models: Vec::new(),
        remove_models: Vec::new(),
    }
}

/// The `provider_edit` parameters that state only whether a Provider is enabled.
fn provider_state_edit(provider: Id, enabled: bool) -> ProviderEdit {
    ProviderEdit {
        api_key: None,
        provider,
        name: None,
        enabled: Some(enabled),
        base_url: None,
        protocol: None,
        metadata_vendor: None,
        add_models: Vec::new(),
        remove_models: Vec::new(),
    }
}

/// The `provider_edit` parameters of `neha provider edit`.
///
/// An edit that names no field is refused before the round trip. An empty
/// name or metadata vendor is a stated field: it clears what was set.
fn provider_edit(
    provider: Id,
    name: Option<String>,
    base_url: Option<String>,
    protocol: Option<ProviderProtocol>,
    metadata_vendor: Option<String>,
    add_models: Vec<String>,
    remove_models: Vec<String>,
) -> Result<ProviderEdit> {
    if name.is_none()
        && base_url.is_none()
        && protocol.is_none()
        && metadata_vendor.is_none()
        && add_models.is_empty()
        && remove_models.is_empty()
    {
        bail!("provider edit needs at least one field to change");
    }
    if (!add_models.is_empty() || !remove_models.is_empty())
        && (name.is_some() || base_url.is_some() || protocol.is_some() || metadata_vendor.is_some())
    {
        bail!("provider edit changes either the Provider's fields or its Models, not both");
    }
    Ok(ProviderEdit {
        api_key: None,
        provider,
        name,
        enabled: None,
        base_url,
        protocol,
        metadata_vendor,
        add_models: add_models
            .into_iter()
            .map(|name| ModelDeclaration {
                name,
                overrides: ModelOverrides::default(),
            })
            .collect(),
        remove_models,
    })
}

/// Prints the structured `provider test` answer.
fn print_provider_test(result: &ProviderTestResult) {
    let status = result.status.as_str();
    let latency = result.latency_ms;
    let http = result
        .http_status
        .map(|code| format!(" HTTP {code}"))
        .unwrap_or_default();
    println!("Provider test: {status}{http} in {latency}ms");
    if let Some(count) = result.model_count {
        println!("  Models: {count}");
    }
    if let Some(found) = result.model_found {
        println!("  Wanted Model listed: {found}");
    }
    if let Some(suggested) = result.suggested_base_url.as_deref() {
        println!("  Suggested base URL: {suggested}");
    }
    if let Some(message) = result.message.as_deref() {
        println!("  {message}");
    }
}

/// Converts a CLI thinking value to the typed value `model_set` carries.
fn thinking_api_value(
    protocol: ProviderProtocol,
    api: Option<String>,
) -> Result<Option<ThinkingApi>> {
    let Some(value) = api
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
    else {
        return Ok(None);
    };
    match protocol {
        ProviderProtocol::ChatCompletions | ProviderProtocol::OpenAiResponses => {
            Ok(Some(ThinkingApi::Text(value)))
        }
        ProviderProtocol::AnthropicMessages => {
            let tokens = value.parse::<u32>().map_err(|_| {
                anyhow::anyhow!(
                    "an Anthropic Messages thinking value must be a token budget, such as 2048"
                )
            })?;
            if tokens < 1024 {
                bail!("an Anthropic Messages thinking budget must be at least 1024 tokens");
            }
            Ok(Some(ThinkingApi::Tokens(tokens)))
        }
    }
}

/// Parses one field accepted by `neha model reset --field`.
fn parse_override_field(value: &str) -> Result<ModelOverrideField> {
    match value {
        "context_limit" => Ok(ModelOverrideField::ContextLimit),
        "max_output" => Ok(ModelOverrideField::MaxOutput),
        "reads_images" => Ok(ModelOverrideField::ReadsImages),
        "tools" => Ok(ModelOverrideField::Tools),
        "thinking" => Ok(ModelOverrideField::Thinking),
        "pricing" => Ok(ModelOverrideField::Pricing),
        other => bail!(
            "unknown Model field {other:?}; use context_limit, max_output, reads_images, tools, thinking, or pricing"
        ),
    }
}

/// Parses a protocol name.
pub(super) fn parse_protocol(value: &str) -> Result<ProviderProtocol> {
    match value {
        "chat-completions" | "chat_completions" => Ok(ProviderProtocol::ChatCompletions),
        "openai-responses" | "openai_responses" => Ok(ProviderProtocol::OpenAiResponses),
        "anthropic-messages" | "anthropic_messages" => Ok(ProviderProtocol::AnthropicMessages),
        other => bail!(
            "unknown protocol {other:?}; use chat-completions, openai-responses, or anthropic-messages"
        ),
    }
}

/// Parses one `LEVEL` or `LEVEL=API` pair for `neha model thinking set`.
pub(super) fn parse_thinking_level(value: &str) -> Result<ThinkingLevelInput> {
    let (level, api) = match value.split_once('=') {
        Some((level, api)) => (level, Some(api.to_owned())),
        None => (value, None),
    };
    Ok(ThinkingLevelInput {
        level: parse_thinking(level)?,
        api,
    })
}

/// Renders a thinking mapping for `neha model list`.
///
/// A level whose entry sends nothing keeps its bare name; a value renders with
/// a `t` suffix when it is a token budget.
fn thinking_mapping_text(thinking: &Thinking) -> String {
    thinking
        .levels
        .iter()
        .map(|option| {
            let level = option.level.as_str();
            match &option.api {
                Some(ThinkingApi::Text(value)) => format!("{level}={value}"),
                Some(ThinkingApi::Tokens(tokens)) => format!("{level}={tokens}t"),
                None => level.to_owned(),
            }
        })
        .collect::<Vec<_>>()
        .join(",")
}

/// Prints what one Model's thinking mapping sends.
fn thinking_line(thinking: Option<&Thinking>) -> String {
    match thinking {
        Some(thinking) => format!("thinks ({})", thinking_mapping_text(thinking)),
        None => "thinks".to_owned(),
    }
}

pub(super) fn provider_key() -> Result<String> {
    read_provider_key(false, None)
}

pub(super) fn read_provider_key(
    api_key_stdin: bool,
    api_key_file: Option<&Path>,
) -> Result<String> {
    read_secret(
        "Provider API key",
        "NEHA_PROVIDER_KEY",
        api_key_stdin,
        api_key_file,
    )
}

/// Reads a key from the environment, without a prompt or shell argument.
fn provider_key_optional() -> Option<String> {
    std::env::var("NEHA_PROVIDER_KEY")
        .ok()
        .map(|key| key.trim().to_owned())
        .filter(|key| !key.is_empty())
}

#[cfg(test)]
mod tests {
    use super::parse_override_field;
    use super::{
        model_default_line, model_markers, price_override, provider_edit, provider_row,
        provider_state_edit,
    };
    use neha::id::Id;
    use neha::surface::{ModelOverrideField, ModelOverrides, ProviderProtocol};
    use neha::usage::{ModelPricing, ProviderScope, RealtimePricing};
    use neha_record::state::{ModelView, ProviderView};
    use neha_space_api::responses::{ModelDefaultResult, RecordedModel};

    /// One Provider whose owner and scope can disagree, as a Deployment
    /// Provider's do: no owner, but the authoritative `deployment` scope.
    fn provider(scope: ProviderScope, owner: Option<Id>) -> ProviderView {
        ProviderView {
            id: Id::new(),
            protocol: "chat_completions".to_owned(),
            base_url: "https://models.example.com/v1".to_owned(),
            vendor: None,
            metadata_vendor: None,
            name: Some("Example".to_owned()),
            enabled: None,
            discovery_mode: None,
            owner,
            scope,
        }
    }

    #[test]
    fn a_provider_row_names_its_authoritative_scope() {
        // A Deployment-hosted Provider has no owner but is not a Space
        // Provider; the row reads the scope the Space assigned.
        let deployment = provider(ProviderScope::Deployment, None);
        assert!(
            provider_row(&deployment).contains("  deployment  "),
            "{}",
            provider_row(&deployment)
        );
        let space = provider(ProviderScope::Space, None);
        assert!(
            provider_row(&space).contains("  space  "),
            "{}",
            provider_row(&space)
        );
        let personal = provider(ProviderScope::Personal, Some(Id::new()));
        assert!(
            provider_row(&personal).contains("  personal  "),
            "{}",
            provider_row(&personal)
        );
        let mut paused = provider(ProviderScope::Space, None);
        paused.enabled = Some(false);
        assert!(
            provider_row(&paused).ends_with("  paused"),
            "{}",
            provider_row(&paused)
        );
    }

    #[test]
    fn model_reset_fields_use_the_wire_names() {
        for (name, field) in [
            ("context_limit", ModelOverrideField::ContextLimit),
            ("max_output", ModelOverrideField::MaxOutput),
            ("reads_images", ModelOverrideField::ReadsImages),
            ("tools", ModelOverrideField::Tools),
            ("thinking", ModelOverrideField::Thinking),
            ("pricing", ModelOverrideField::Pricing),
        ] {
            assert_eq!(parse_override_field(name).unwrap(), field);
        }
        assert!(parse_override_field("context-limit").is_err());
    }

    #[test]
    fn model_price_override_preserves_existing_realtime_rates() {
        let existing = ModelPricing {
            input: 1_000_000,
            output: 2_000_000,
            realtime: Some(Box::new(RealtimePricing {
                text_input_per_million: 4_000_000,
                text_output_per_million: 16_000_000,
                audio_input_per_million: 32_000_000,
                audio_output_per_million: 64_000_000,
                cached_text_input_per_million: Some(400_000),
                image_input_per_million: None,
                cached_image_input_per_million: None,
            })),
            ..ModelPricing::free()
        };
        let updated = price_override(Some("3"), Some("4"), None, None, Some(&existing))
            .expect("price override");
        assert_eq!(updated.input, 3_000_000);
        assert_eq!(updated.output, 4_000_000);
        assert_eq!(
            updated.realtime, existing.realtime,
            "editing token prices must not erase native realtime rates"
        );
        assert_eq!(updated.cache_read, existing.cache_read);
        assert_eq!(updated.cache_write, existing.cache_write);
        assert_eq!(updated.web_search_per_1k, existing.web_search_per_1k);
    }

    /// One recorded Model as a Provider write answer lists it.
    fn recorded_model(id: Id, name: &str) -> RecordedModel {
        RecordedModel {
            id,
            name: name.to_owned(),
            context_limit: 64_000,
            max_output: 8_000,
            reads_images: false,
            thinks: false,
            tools: true,
            thinking: None,
            thinking_levels: Vec::new(),
            source: None,
            overrides: None,
            display_name: None,
            status: None,
            release_date: None,
            metadata_unavailable: None,
            field_sources: None,
            pricing: None,
        }
    }

    #[test]
    fn a_deployment_default_model_answer_reports_its_provider_and_scope() {
        let provider = Id::new();
        let model = Id::new();
        // The wire a Space sends when a Deployment Model becomes the default:
        // it names no Model list, so the printed line cannot read a name.
        let answer: ModelDefaultResult = serde_json::from_value(serde_json::json!({
            "provider": provider,
            "default_model": model,
            "scope": "deployment",
        }))
        .expect("a Deployment default Model answer");
        let line = model_default_line(&answer).expect("the Deployment answer prints a line");
        assert!(line.contains(&model.to_string()), "{line}");
        assert!(line.contains(&provider.to_string()), "{line}");
        assert!(line.contains("deployment Provider"), "{line}");
    }

    #[test]
    fn a_space_default_model_answer_names_the_recorded_model() {
        let provider = Id::new();
        let model = Id::new();
        let answer = ModelDefaultResult::Space {
            provider,
            models: vec![recorded_model(model, "alpha")],
            default_model: model,
        };
        assert_eq!(
            model_default_line(&answer).unwrap(),
            format!("The default Model is now {model} (alpha).")
        );

        // An answer that does not list the new default is an error rather than
        // a line that guesses the Model's name.
        let missing = ModelDefaultResult::Space {
            provider,
            models: Vec::new(),
            default_model: model,
        };
        assert!(model_default_line(&missing).is_err());
    }

    #[test]
    fn provider_edit_states_only_the_fields_it_names() {
        let provider = Id::new();
        let edit = provider_edit(
            provider,
            Some(String::new()),
            Some("http://127.0.0.1:9000/v1".to_owned()),
            Some(ProviderProtocol::AnthropicMessages),
            None,
            Vec::new(),
            Vec::new(),
        )
        .unwrap();
        assert_eq!(edit.provider, provider);
        assert_eq!(edit.name.as_deref(), Some(""));
        assert_eq!(edit.enabled, None);
        assert_eq!(edit.base_url.as_deref(), Some("http://127.0.0.1:9000/v1"));
        assert_eq!(edit.protocol, Some(ProviderProtocol::AnthropicMessages));
        assert_eq!(edit.metadata_vendor, None);

        assert!(provider_edit(provider, None, None, None, None, Vec::new(), Vec::new()).is_err());
    }

    #[test]
    fn provider_enable_and_disable_state_only_enabled() {
        let provider = Id::new();
        for (enabled, stated) in [(true, Some(true)), (false, Some(false))] {
            let edit = provider_state_edit(provider, enabled);
            assert_eq!(edit.enabled, stated);
            assert_eq!(edit.name, None);
            assert_eq!(edit.base_url, None);
            assert_eq!(edit.protocol, None);
            assert_eq!(edit.metadata_vendor, None);
        }
    }

    #[test]
    fn provider_edit_adds_and_removes_models_without_provider_fields() {
        let provider = Id::new();
        let edit = provider_edit(
            provider,
            None,
            None,
            None,
            None,
            vec!["new-model".to_owned()],
            vec!["old-model".to_owned()],
        )
        .unwrap();
        assert_eq!(edit.add_models.len(), 1);
        assert_eq!(edit.add_models[0].name, "new-model");
        assert_eq!(edit.remove_models, vec!["old-model"]);
        // A field edit and a Model edit stay separate commands.
        assert!(
            provider_edit(
                provider,
                Some("Renamed".to_owned()),
                None,
                None,
                None,
                vec!["new-model".to_owned()],
                Vec::new(),
            )
            .is_err()
        );
    }

    /// One Model with every field a marker reads.
    fn model(overrides: Option<ModelOverrides>) -> ModelView {
        ModelView {
            id: Id::new(),
            provider: Id::new(),
            name: "alpha".to_owned(),
            context_limit: 64_000,
            max_output: 8_000,
            reads_images: false,
            thinks: false,
            tools: true,
            thinking: None,
            thinking_levels: Vec::new(),
            source: None,
            overrides,
            display_name: None,
            status: None,
            release_date: None,
            realtime: None,
            speech: None,
            metadata_unavailable: None,
            field_sources: None,
            pricing: None,
            scope: ProviderScope::Space,
            is_default: false,
        }
    }

    #[test]
    fn a_paused_model_is_marked_disabled_without_claiming_a_custom_override() {
        assert_eq!(model_markers(&model(None)), "");
        assert_eq!(
            model_markers(&model(Some(ModelOverrides {
                enabled: Some(false),
                ..ModelOverrides::default()
            }))),
            "  disabled"
        );
        assert_eq!(
            model_markers(&model(Some(ModelOverrides {
                enabled: Some(true),
                ..ModelOverrides::default()
            }))),
            "",
            "enabled is the default and never marks a Model custom"
        );
        assert_eq!(
            model_markers(&model(Some(ModelOverrides {
                context_limit: Some(4_321),
                ..ModelOverrides::default()
            }))),
            "  custom"
        );
        assert_eq!(
            model_markers(&model(Some(ModelOverrides {
                context_limit: Some(4_321),
                enabled: Some(false),
                ..ModelOverrides::default()
            }))),
            "  custom  disabled"
        );
    }
}
