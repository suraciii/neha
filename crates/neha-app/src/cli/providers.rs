//! The `neha provider`, `neha catalog`, and `neha model` command families.

use anyhow::{Context as _, Result, bail};
use clap::{ArgGroup, Subcommand};
use neha::id::Id;
use neha::surface::{
    CommandCall, ModelDeclaration, ModelOverrideField, ModelOverrides, ModelSet, ModelSetEnabled,
    ProviderAdd, ProviderConnect, ProviderEdit, ProviderPreview, ProviderProtocol, ProviderTest,
    Thinking, ThinkingApi, ThinkingLevel, ThinkingLevelInput, ThinkingOption, ThinkingOverride,
};
use neha::usage::{ModelPricing, format_micro_usd, parse_usd_to_micro_usd};
use serde_json::Value;

use super::{id_of, parse_thinking, text_of, visible_text};
use crate::client::{self, Credential};

#[derive(Subcommand)]
pub(super) enum ProviderCommand {
    /// Connect a Provider.
    Add {
        /// The Provider's base URL, such as http://127.0.0.1:8000/v1.
        #[arg(long)]
        base_url: String,
        /// A friendly name for the Provider.
        #[arg(long)]
        name: Option<String>,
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
        /// The Model's context window in tokens (deprecated; prefers catalog metadata).
        #[arg(long)]
        context_limit: Option<u32>,
        /// The Model's largest reply in tokens (deprecated; prefers catalog metadata).
        #[arg(long)]
        max_output: Option<u32>,
        /// The Model does not read images (deprecated; prefers catalog metadata).
        #[arg(long)]
        no_images: bool,
        /// The Model cannot call tools (deprecated; prefers catalog metadata).
        #[arg(long)]
        no_tools: bool,
        /// The Model can think before it answers (deprecated; prefers catalog metadata).
        #[arg(long)]
        thinks: bool,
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
    /// Preview a custom Provider without connecting it or saving its key.
    Preview {
        /// The Provider's base URL, such as http://127.0.0.1:8000/v1.
        #[arg(long)]
        base_url: String,
        /// The protocol: chat-completions, openai-responses, or anthropic-messages.
        #[arg(long, default_value = "chat-completions", value_parser = parse_protocol)]
        protocol: ProviderProtocol,
        /// The catalog vendor whose metadata the Models inherit.
        #[arg(long)]
        metadata_vendor: Option<String>,
        /// A Model name at the Provider; repeat for more, or use --discover.
        #[arg(
            long = "model",
            value_name = "NAME",
            required_unless_present = "discover"
        )]
        models: Vec<String>,
        /// Ask the endpoint for its Models instead of naming them.
        #[arg(long, conflicts_with = "models")]
        discover: bool,
        /// Show the default Model's closest effective level for this preference.
        #[arg(long, value_parser = parse_thinking)]
        default_thinking: Option<ThinkingLevel>,
    },
    /// Test a connected Provider without changing it.
    Test {
        /// The Provider identifier.
        provider: Id,
    },
    /// Connect a Provider the catalog knows.
    Connect {
        /// The catalog id of the Provider, such as openai or deepseek.
        vendor: String,
        /// A friendly name for the Provider.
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
        /// Connect as a Personal Provider visible only to you on private Bots.
        #[arg(long)]
        personal: bool,
    },
    /// Enable a disabled Provider again.
    Enable {
        /// The Provider identifier.
        provider: Id,
    },
    /// Disable a Provider without removing it or its saved key.
    Disable {
        /// The Provider identifier.
        provider: Id,
    },
    /// Change a Provider's name, address, protocol, or metadata vendor.
    Edit {
        /// The Provider identifier.
        provider: Id,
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
        /// A Model to add by name; repeat for more.
        #[arg(long = "add-model", value_name = "NAME")]
        add_models: Vec<String>,
        /// A Model to remove by name; repeat for more.
        #[arg(long = "remove-model", value_name = "NAME")]
        remove_models: Vec<String>,
    },
    /// Refresh a Provider's Models from its endpoint or the catalog.
    Refresh {
        /// The Provider identifier.
        provider: Id,
    },
    /// Remove a Provider, its Models, and its saved key.
    Remove {
        /// The Provider identifier.
        provider: Id,
    },
    /// List connected Providers.
    List,
}

#[derive(Subcommand)]
pub(super) enum CatalogCommand {
    /// List the Providers the catalog knows.
    List,
    /// Show how a catalog vendor's Models resolve, without writing.
    Show {
        /// The catalog id of the Provider, such as openai or deepseek.
        vendor: String,
        /// Override the preset protocol.
        #[arg(long, value_parser = parse_protocol)]
        protocol: Option<ProviderProtocol>,
    },
    /// Show the catalog cache state.
    Status,
    /// Fetch the catalog from models.dev.
    Refresh,
}

#[derive(Subcommand)]
pub(super) enum ModelCommand {
    /// List the Models the Space offers.
    List,
    /// Make a Model the Space's default Model.
    Default {
        /// The Model identifier or exact Model name.
        model: String,
    },
    /// Enable a disabled Model again.
    Enable {
        /// The Model identifier or exact Model name.
        model: String,
    },
    /// Disable a Model without removing it.
    Disable {
        /// The Model identifier or exact Model name.
        model: String,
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
    /// Enable or disable several Models of one Provider at once.
    #[command(group(
        ArgGroup::new("state")
            .required(true)
            .args(["enable", "disable"])
    ))]
    SetEnabled {
        /// The Provider identifier.
        #[arg(long)]
        provider: Id,
        /// A Model identifier; repeat for more.
        #[arg(long = "model", value_name = "ID", required = true)]
        models: Vec<Id>,
        /// Enable the Models.
        #[arg(long, conflicts_with = "disable")]
        enable: bool,
        /// Disable the Models.
        #[arg(long, conflicts_with = "enable")]
        disable: bool,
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
            base_url,
            name,
            protocol,
            models,
            metadata_vendor,
            default_model,
            select,
            context_limit,
            max_output,
            no_images,
            no_tools,
            thinks,
            thinking,
            discover,
            personal,
        } => {
            let api_key = provider_key()?;
            let overrides = provider_add_overrides(
                protocol,
                context_limit,
                max_output,
                no_images,
                no_tools,
                thinks,
            );
            let declarations = models
                .into_iter()
                .map(|name| ModelDeclaration {
                    name,
                    overrides: overrides.clone(),
                })
                .collect();
            let result = client::command(
                &credential,
                CommandCall::ProviderAdd(ProviderAdd {
                    declarations,
                    metadata_vendor,
                    protocol,
                    base_url: base_url.clone(),
                    api_key,
                    models: Vec::new(),
                    default_model,
                    selected_models: select,
                    thinking,
                    vendor: None,
                    discover,
                    personal,
                    name,
                }),
            )
            .await?;
            println!(
                "Connected Provider {} to {base_url}.",
                id_of(&result, "provider")?
            );
            for model in result["models"]
                .as_array()
                .context("no Models in the answer")?
            {
                println!(
                    "  Model {} ({})",
                    id_of(model, "id")?,
                    text_of(model, "name")?
                );
            }
        }
        ProviderCommand::Preview {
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
            let result = client::command(
                &credential,
                CommandCall::ProviderPreview(ProviderPreview {
                    base_url,
                    protocol,
                    api_key: discover.then(provider_key_optional).flatten(),
                    metadata_vendor,
                    models: declarations,
                    discover,
                }),
            )
            .await?;
            print_resolved_provider(&result, "Provider preview")?;
            if let Some(wanted) = default_thinking {
                let effective = result["default_model"]
                    .as_str()
                    .and_then(|name| preview_model_named(&result, name))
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
        ProviderCommand::Test { provider } => {
            let result = client::command(&credential, provider_test(provider)).await?;
            print_provider_test(provider, &result)?;
        }
        ProviderCommand::Connect {
            vendor,
            name,
            base_url,
            protocol,
            thinking,
            personal,
        } => {
            let api_key = provider_key()?;
            let result = client::command(
                &credential,
                CommandCall::ProviderConnect(ProviderConnect {
                    vendor: vendor.clone(),
                    api_key,
                    base_url,
                    protocol,
                    thinking,
                    personal,
                    name,
                }),
            )
            .await?;
            println!(
                "Connected Provider {} from {vendor}.",
                id_of(&result, "provider")?
            );
            for model in result["models"]
                .as_array()
                .context("no Models in the answer")?
            {
                println!(
                    "  Model {} ({})",
                    id_of(model, "id")?,
                    text_of(model, "name")?
                );
            }
        }
        ProviderCommand::Refresh { provider } => {
            let result =
                client::command(&credential, CommandCall::ProviderRefresh { provider }).await?;
            for model in result["models"]
                .as_array()
                .context("no Models in the answer")?
            {
                println!(
                    "  Model {} ({})",
                    id_of(model, "id")?,
                    text_of(model, "name")?
                );
            }
        }
        ProviderCommand::Enable { provider } | ProviderCommand::Disable { provider } => {
            let enabled = matches!(command, ProviderCommand::Enable { .. });
            let result = client::command(
                &credential,
                CommandCall::ProviderEdit(provider_state_edit(provider, enabled)),
            )
            .await?;
            println!(
                "{} Provider {}.",
                if enabled { "Enabled" } else { "Disabled" },
                id_of(&result, "provider")?
            );
        }
        ProviderCommand::Edit {
            provider,
            name,
            base_url,
            protocol,
            metadata_vendor,
            add_models,
            remove_models,
        } => {
            let edit = provider_edit(
                provider,
                name,
                base_url,
                protocol,
                metadata_vendor,
                add_models,
                remove_models,
            )?;
            let result = client::command(&credential, CommandCall::ProviderEdit(edit)).await?;
            println!("Updated Provider {}.", id_of(&result, "provider")?);
        }
        ProviderCommand::Remove { provider } => {
            client::command(&credential, CommandCall::ProviderRemove { provider }).await?;
            println!("Removed Provider {provider}.");
        }
        ProviderCommand::List => {
            let result = client::command(&credential, CommandCall::ProviderList).await?;
            for provider in result.as_array().context("no Providers in the answer")? {
                let scope = provider["scope"].as_str().unwrap_or("space");
                let name = provider["name"]
                    .as_str()
                    .map(visible_text)
                    .unwrap_or_else(|| "-".to_owned());
                println!(
                    "{}  {}  {}  {}  {}  {}{}",
                    id_of(provider, "id")?,
                    scope,
                    name,
                    provider["vendor"].as_str().unwrap_or("-"),
                    text_of(provider, "protocol")?,
                    text_of(provider, "base_url")?,
                    if provider["enabled"].as_bool() == Some(false) {
                        "  paused"
                    } else {
                        ""
                    }
                );
            }
        }
    }

    Ok(())
}

pub(super) async fn catalog(command: CatalogCommand) -> Result<()> {
    let credential = Credential::load()?;
    match command {
        CatalogCommand::List => {
            let result = client::command(&credential, CommandCall::CatalogList).await?;
            for provider in result.as_array().context("no Providers in the answer")? {
                let protocol = provider["protocol"].as_str().unwrap_or("unsupported");
                let selectable = provider["selectable"].as_bool().unwrap_or(false);
                println!(
                    "{}  {}  {}  {} models{}",
                    text_of(provider, "id")?,
                    text_of(provider, "name")?,
                    protocol,
                    provider["model_count"].as_u64().unwrap_or_default(),
                    if selectable {
                        ""
                    } else {
                        "  (not connectable)"
                    }
                );
            }
        }
        CatalogCommand::Show { vendor, protocol } => {
            let title = format!("Catalog {vendor}");
            let result =
                client::command(&credential, CommandCall::CatalogShow { vendor, protocol }).await?;
            print_resolved_provider(&result, &title)?;
        }
        CatalogCommand::Status => {
            let status = client::command(&credential, CommandCall::CatalogStatus).await?;
            println!(
                "Catalog: {} ({} Providers, {} Models)",
                text_of(&status, "source")?,
                status["provider_count"].as_u64().unwrap_or_default(),
                status["model_count"].as_u64().unwrap_or_default()
            );
            if status["builtin"].as_bool().unwrap_or(false) {
                println!("  Built-in snapshot; run `neha catalog refresh` to cache a fresh one.");
            } else {
                println!(
                    "  Cache: {}",
                    status["cache_path"].as_str().unwrap_or_default()
                );
                if let Some(age) = status["age_seconds"].as_u64() {
                    println!(
                        "  Age: {age}s; stale: {}",
                        status["stale"].as_bool().unwrap_or(false)
                    );
                }
                if let Some(etag) = status["etag"].as_str() {
                    println!("  ETag: {etag}");
                }
            }
        }
        CatalogCommand::Refresh => {
            let result = client::command(&credential, CommandCall::CatalogRefresh).await?;
            let status = &result["status"];
            println!(
                "Catalog refreshed: {} Providers, {} Models (changed: {}).",
                status["provider_count"].as_u64().unwrap_or_default(),
                status["model_count"].as_u64().unwrap_or_default(),
                result["changed"].as_bool().unwrap_or(false)
            );
        }
    }

    Ok(())
}

pub(super) async fn model(command: ModelCommand) -> Result<()> {
    let credential = Credential::load()?;
    match command {
        ModelCommand::List => {
            let result = client::command(&credential, CommandCall::ModelList).await?;
            let models = result.as_array().context("no Models in the answer")?;
            let settings = client::command(&credential, CommandCall::SpaceSettings).await?;
            let default = models
                .iter()
                .find(|model| model["is_default"].as_bool().unwrap_or(false));
            match default {
                Some(model) => println!(
                    "Default Model: {} ({})",
                    id_of(model, "id")?,
                    visible_text(text_of(model, "name")?)
                ),
                None => println!("Default Model: none"),
            }
            let wanted = settings["default_thinking_preference"]
                .as_str()
                .or_else(|| settings["default_thinking"].as_str())
                .map(parse_thinking)
                .transpose()?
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
            for model in models {
                let default = if model["is_default"].as_bool().unwrap_or(false) {
                    "  default"
                } else {
                    ""
                };
                println!(
                    "{}  {}  {}{}{}",
                    id_of(model, "id")?,
                    visible_text(text_of(model, "name")?),
                    model_summary(model),
                    model_markers(model),
                    default
                );
            }
        }
        ModelCommand::Default { model } => {
            let model = resolve_model(&credential, &model).await?;
            let result = client::command(&credential, CommandCall::ModelDefault { model }).await?;
            let selected =
                response_model(&result, model).context("no default Model in the answer")?;
            println!(
                "The default Model is now {model} ({}).",
                visible_text(text_of(selected, "name")?)
            );
        }
        ModelCommand::Enable { model } => set_model_enabled(&credential, &model, true).await?,
        ModelCommand::Disable { model } => set_model_enabled(&credential, &model, false).await?,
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
                    .find(|view| view["id"].as_str() == Some(model.to_string().as_str()))
                    .and_then(|view| view.get("pricing").cloned())
                    .and_then(|value| serde_json::from_value::<ModelPricing>(value).ok());
                let input = match input_price.as_deref() {
                    Some(raw) => parse_usd_to_micro_usd(raw)
                        .map_err(|e| anyhow::anyhow!("invalid --input-price: {e}"))?,
                    None => existing.as_ref().map(|p| p.input).context(
                        "provide --input-price when setting pricing on an unpriced Model",
                    )?,
                };
                let output = match output_price.as_deref() {
                    Some(raw) => parse_usd_to_micro_usd(raw)
                        .map_err(|e| anyhow::anyhow!("invalid --output-price: {e}"))?,
                    None => existing.as_ref().map(|p| p.output).context(
                        "provide --output-price when setting pricing on an unpriced Model",
                    )?,
                };
                let cache_read = match cache_read_price.as_deref() {
                    Some(raw) => Some(
                        parse_usd_to_micro_usd(raw)
                            .map_err(|e| anyhow::anyhow!("invalid --cache-read-price: {e}"))?,
                    ),
                    None => existing.as_ref().and_then(|p| p.cache_read),
                };
                let cache_write = match cache_write_price.as_deref() {
                    Some(raw) => Some(
                        parse_usd_to_micro_usd(raw)
                            .map_err(|e| anyhow::anyhow!("invalid --cache-write-price: {e}"))?,
                    ),
                    None => existing.as_ref().and_then(|p| p.cache_write),
                };
                Some(ModelPricing {
                    input,
                    output,
                    cache_read,
                    cache_write,
                    reasoning: existing.as_ref().and_then(|p| p.reasoning),
                    context_over_200k: existing.as_ref().and_then(|p| p.context_over_200k.clone()),
                })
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
            let result = client::command(
                &credential,
                CommandCall::ModelSet(ModelSet { model, overrides }),
            )
            .await?;
            print_model_update(&result, model, None)?;
        }
        ModelCommand::Reset { model, fields } => {
            let model = resolve_model(&credential, &model).await?;
            let result =
                client::command(&credential, CommandCall::ModelReset { model, fields }).await?;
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
            let result =
                client::command(&credential, CommandCall::ModelThinkingSet { model, levels })
                    .await?;
            let selected = response_model(&result, model).context("no Model in the answer")?;
            let name = visible_text(text_of(selected, "name")?);
            let thinking = selected.get("thinking");
            let sends = match thinking.and_then(thinking_mapping_text) {
                Some(text) => format!("it sends {text}"),
                None => "it sends no reasoning control".to_owned(),
            };
            println!("The thinking levels of {name} are updated; {sends}.");
        }
        ModelCommand::SetEnabled {
            provider,
            models,
            enable,
            disable,
        } => {
            let enabled = match (enable, disable) {
                (true, false) => true,
                (false, true) => false,
                _ => bail!("choose exactly one of --enable or --disable"),
            };
            let requested = models.len();
            let result =
                client::command(&credential, model_set_enabled(provider, models, enabled)).await?;
            print_model_state(&result, requested, enabled)?;
        }
    }

    Ok(())
}

/// Reads the Models the Space offers.
async fn model_list(credential: &Credential) -> Result<Vec<Value>> {
    let result = client::command(credential, CommandCall::ModelList).await?;
    Ok(result
        .as_array()
        .context("no Models in the answer")?
        .clone())
}

/// Enables or disables a Model through its stated `enabled` override.
async fn set_model_enabled(credential: &Credential, reference: &str, enabled: bool) -> Result<()> {
    let model = resolve_model(credential, reference).await?;
    let result = client::command(credential, model_state_set(model, enabled)).await?;
    print_model_update(&result, model, Some(enabled))
}

/// The `model_set` call that states only whether a Model is enabled.
fn model_state_set(model: Id, enabled: bool) -> CommandCall {
    CommandCall::ModelSet(ModelSet {
        model,
        overrides: ModelOverrides {
            enabled: Some(enabled),
            ..ModelOverrides::default()
        },
    })
}

/// The `model_set_enabled` call that changes several Models at once.
fn model_set_enabled(provider: Id, models: Vec<Id>, enabled: bool) -> CommandCall {
    CommandCall::ModelSetEnabled(ModelSetEnabled {
        provider,
        models,
        enabled,
    })
}

/// Prints the result of a multi-Model state change.
fn print_model_state(result: &Value, requested: usize, enabled: bool) -> Result<()> {
    let kept: Vec<&str> = result["kept_enabled"]
        .as_array()
        .map(|ids| ids.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    println!(
        "{} {} Model(s) of Provider {}.",
        if enabled { "Enabled" } else { "Disabled" },
        requested.saturating_sub(kept.len()),
        text_of(result, "provider")?
    );
    if !kept.is_empty() {
        println!(
            "Kept the Space's default Model enabled: {}.",
            kept.join(", ")
        );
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
        .filter(|model| model["name"].as_str() == Some(reference))
        .collect::<Vec<_>>();
    match matching.as_slice() {
        [model] => id_of(model, "id"),
        [] => bail!("no Model is named {reference:?}"),
        _ => {
            let candidates = matching
                .iter()
                .map(|model| {
                    let id = id_of(model, "id")?;
                    let provider = id_of(model, "provider")?;
                    Ok::<_, anyhow::Error>(format!("{id} (Provider {provider})"))
                })
                .collect::<Result<Vec<_>>>()?
                .join(", ");
            bail!("Model name {reference:?} is ambiguous; use a Model id. Candidates: {candidates}")
        }
    }
}

/// Finds one Model in a command answer.
fn response_model(result: &Value, model: Id) -> Option<&Value> {
    let wanted = model.to_string();
    result["models"]
        .as_array()?
        .iter()
        .find(|view| view["id"].as_str() == Some(wanted.as_str()))
}

/// Finds one named Model in a preview answer.
fn preview_model_named<'a>(result: &'a Value, name: &str) -> Option<&'a Value> {
    result["models"]
        .as_array()?
        .iter()
        .find(|model| model["name"].as_str() == Some(name))
}

/// Reads the protocol of the Provider that offers one Model.
async fn model_protocol(credential: &Credential, model: Id) -> Result<ProviderProtocol> {
    let models = model_list(credential).await?;
    let selected = models
        .iter()
        .find(|view| view["id"].as_str() == Some(model.to_string().as_str()))
        .context("no such Model")?;
    let provider = id_of(selected, "provider")?;
    let result = client::command(credential, CommandCall::ProviderList).await?;
    let selected = result
        .as_array()
        .context("no Providers in the answer")?
        .iter()
        .find(|view| view["id"].as_str() == Some(provider.to_string().as_str()))
        .context("the Model has no Provider")?;
    parse_protocol(text_of(selected, "protocol")?)
}

/// Prints the resolved fields shared by catalog and custom previews.
fn print_resolved_provider(result: &Value, title: &str) -> Result<()> {
    println!("{title}");
    println!("  Protocol: {}", text_of(result, "protocol")?);
    println!("  Base URL: {}", result["base_url"].as_str().unwrap_or("-"));
    if let Some(vendor) = result["metadata_vendor"].as_str() {
        println!("  Metadata vendor: {vendor}");
    }
    if let Some(mode) = result["discovery_mode"].as_str() {
        println!("  Discovery: {mode}");
    }
    println!(
        "  Default Model: {}",
        result["default_model"].as_str().unwrap_or("none")
    );
    let default = result["default_model"].as_str();
    for model in result["models"]
        .as_array()
        .context("no Models in the answer")?
    {
        let is_default = default == model["name"].as_str();
        println!(
            "  {}  {}{}{}",
            visible_text(text_of(model, "name")?),
            model_summary(model),
            model_markers(model),
            if is_default { "  default" } else { "" }
        );
    }
    Ok(())
}

/// The capability fields and source printed for one resolved Model.
fn model_summary(model: &Value) -> String {
    let images = if model["reads_images"].as_bool().unwrap_or(false) {
        "images"
    } else {
        "no images"
    };
    let tools = if model["tools"].as_bool().unwrap_or(true) {
        "tools"
    } else {
        "no tools"
    };
    format!(
        "context {}  max output {}  {images}  {}  {tools}  source {}",
        model["context_limit"].as_u64().unwrap_or_default(),
        model["max_output"].as_u64().unwrap_or_default(),
        thinking_text(model),
        model_source(model)
    )
}

/// Stable markers that follow a Model's resolved fields.
fn model_markers(model: &Value) -> String {
    let mut markers = Vec::new();
    match model["scope"].as_str() {
        Some("deployment") => markers.push("deployment".to_owned()),
        Some("personal") => markers.push("personal".to_owned()),
        _ => {}
    }
    if let Some(pricing) = model
        .get("pricing")
        .filter(|value| !value.is_null())
        .and_then(|value| serde_json::from_value::<ModelPricing>(value.clone()).ok())
    {
        if pricing.input == 0 && pricing.output == 0 {
            markers.push("free".to_owned());
        } else {
            markers.push(format!(
                "{}/{}/1M",
                format_micro_usd(pricing.input),
                format_micro_usd(pricing.output)
            ));
        }
    }
    if let Some(overrides) = model
        .get("overrides")
        .filter(|value| !value.is_null())
        .and_then(|value| serde_json::from_value::<ModelOverrides>(value.clone()).ok())
    {
        if !overrides.is_empty_except_enabled() {
            markers.push("custom".to_owned());
        }
        if overrides.enabled == Some(false) {
            markers.push("disabled".to_owned());
        }
    }
    if model["status"].as_str() == Some("deprecated") {
        markers.push("deprecated".to_owned());
    }
    if model["metadata_unavailable"]
        .as_bool()
        .unwrap_or_else(|| model_source(model) == "fallback")
    {
        markers.push("metadata unavailable".to_owned());
    }
    if let Some(display_name) = model["display_name"].as_str()
        && display_name != model["name"].as_str().unwrap_or_default()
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
fn model_source(model: &Value) -> &'static str {
    match model["source"]["kind"].as_str() {
        Some("catalog") => "catalog",
        Some("discovered") => "discovered",
        Some("fallback") => "fallback",
        Some("legacy") => "legacy",
        None => "legacy",
        _ => "unknown",
    }
}

/// The thinking capabilities printed for one Model.
fn thinking_text(model: &Value) -> String {
    if !model["thinks"].as_bool().unwrap_or(false) {
        return "no thinking".to_owned();
    }
    if let Some(thinking) = model.get("thinking").filter(|value| !value.is_null()) {
        let text = thinking_line(Some(thinking));
        if text != "thinks" {
            return text;
        }
    }
    // A record written before mappings existed names its levels the old way.
    if let Some(levels) = model["thinking_levels"].as_array()
        && !levels.is_empty()
    {
        return format!(
            "thinks ({})",
            levels
                .iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(",")
        );
    }
    "thinks".to_owned()
}

/// The closest thinking level the default Model accepts.
fn effective_thinking(model: &Value, wanted: ThinkingLevel) -> Option<ThinkingLevel> {
    if !model["thinks"].as_bool().unwrap_or(false) {
        return None;
    }
    let mut levels = model["thinking"]["levels"]
        .as_array()
        .map(|options| {
            options
                .iter()
                .filter_map(|option| option["level"].as_str())
                .filter_map(|level| parse_thinking(level).ok())
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    if levels.is_empty() {
        levels = model["thinking_levels"]
            .as_array()
            .map(|levels| {
                levels
                    .iter()
                    .filter_map(Value::as_str)
                    .filter_map(|level| parse_thinking(level).ok())
                    .collect()
            })
            .unwrap_or_default();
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
fn print_model_update(result: &Value, model: Id, state: Option<bool>) -> Result<()> {
    let selected = response_model(result, model).context("no updated Model in the answer")?;
    let name = visible_text(text_of(selected, "name")?);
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

/// Builds the sparse overrides of a custom Provider declaration.
fn provider_add_overrides(
    protocol: ProviderProtocol,
    context_limit: Option<u32>,
    max_output: Option<u32>,
    no_images: bool,
    no_tools: bool,
    thinks: bool,
) -> ModelOverrides {
    ModelOverrides {
        context_limit,
        max_output,
        reads_images: no_images.then_some(false),
        tools: no_tools.then_some(false),
        thinking: thinks.then(|| ThinkingOverride::Mapping(Thinking::defaults(protocol))),
        pricing: None,
        enabled: None,
    }
}

/// The `provider_edit` parameters that state only whether a Provider is enabled.
fn provider_state_edit(provider: Id, enabled: bool) -> ProviderEdit {
    ProviderEdit {
        api_key: None,
        add_models: Vec::new(),
        remove_models: Vec::new(),
        provider,
        name: None,
        enabled: Some(enabled),
        base_url: None,
        protocol: None,
        metadata_vendor: None,
    }
}

/// The `provider_test` parameters of `neha provider test`.
///
/// The test addresses one stored Provider, so the ad-hoc fields stay absent
/// and the Space reads the saved address, protocol, and key itself.
fn provider_test(provider: Id) -> CommandCall {
    CommandCall::ProviderTest(ProviderTest {
        provider: Some(provider),
        base_url: None,
        protocol: None,
        api_key: None,
        metadata_vendor: None,
    })
}

/// Prints what one Provider connection test found.
///
/// A failed test still answers the command, so the CLI turns the reported
/// error into its exit status instead of asking the Space again.
fn print_provider_test(provider: Id, result: &Value) -> Result<()> {
    let latency_ms = result["latency_ms"].as_u64().unwrap_or_default();
    if result["ok"].as_bool() == Some(true) {
        println!(
            "Provider {provider}: ok ({} Models in {latency_ms} ms).",
            result["model_count"].as_u64().unwrap_or_default()
        );
        return Ok(());
    }
    bail!(
        "Provider {provider}: {} after {latency_ms} ms: {}",
        text_of(result, "error_kind")?,
        text_of(result, "message")?
    )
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
fn thinking_mapping_text(thinking: &Value) -> Option<String> {
    let levels = thinking.get("levels")?.as_array()?;
    Some(
        levels
            .iter()
            .map(|option| {
                let level = option["level"].as_str().unwrap_or_default();
                match option.get("api") {
                    Some(Value::String(value)) => format!("{level}={value}"),
                    Some(Value::Number(value)) => format!("{level}={value}t"),
                    _ => level.to_owned(),
                }
            })
            .collect::<Vec<_>>()
            .join(","),
    )
}

/// Prints what one Model's thinking mapping sends.
fn thinking_line(thinking: Option<&Value>) -> String {
    match thinking.and_then(thinking_mapping_text) {
        Some(text) => format!("thinks ({text})"),
        None => "thinks".to_owned(),
    }
}

pub(super) fn provider_key() -> Result<String> {
    if let Ok(key) = std::env::var("NEHA_PROVIDER_KEY")
        && !key.trim().is_empty()
    {
        return Ok(key);
    }

    rpassword::prompt_password("Provider API key: ").context("cannot read the API key")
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
    use super::provider_add_overrides;
    use super::{
        model_markers, model_set_enabled, model_state_set, provider_edit, provider_state_edit,
        provider_test,
    };
    use neha::id::Id;
    use neha::surface::{
        CommandCall, ModelOverrideField, ModelOverrides, ModelSet, ProviderProtocol,
        ThinkingOverride,
    };
    use serde_json::json;

    /// Parses one CLI command line.
    fn parse(args: &[&str]) -> crate::cli::Top {
        use clap::Parser as _;

        crate::cli::Cli::try_parse_from(std::iter::once("neha").chain(args.iter().copied()))
            .unwrap()
            .command
    }

    #[test]
    fn a_provider_declaration_without_capability_flags_inherits_everything() {
        let overrides = provider_add_overrides(
            ProviderProtocol::ChatCompletions,
            None,
            None,
            false,
            false,
            false,
        );
        assert!(overrides.is_empty(), "{overrides:?}");
    }

    #[test]
    fn old_provider_capability_flags_become_explicit_sparse_overrides() {
        let overrides = provider_add_overrides(
            ProviderProtocol::ChatCompletions,
            Some(64_000),
            Some(1_234),
            true,
            true,
            true,
        );
        assert_eq!(overrides.context_limit, Some(64_000));
        assert_eq!(overrides.max_output, Some(1_234));
        assert_eq!(overrides.reads_images, Some(false));
        assert_eq!(overrides.tools, Some(false));
        assert!(matches!(
            overrides.thinking,
            Some(ThinkingOverride::Mapping(_))
        ));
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

        // A Model list change alone is an edit the CLI sends.
        let models = provider_edit(
            provider,
            None,
            None,
            None,
            None,
            vec!["atlas".to_owned()],
            vec!["old".to_owned()],
        )
        .unwrap();
        assert_eq!(models.add_models.len(), 1);
        assert_eq!(models.add_models[0].name, "atlas");
        assert!(models.add_models[0].overrides.is_empty());
        assert_eq!(models.remove_models, vec!["old".to_owned()]);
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
    fn a_provider_test_addresses_only_the_stored_provider() {
        let provider = Id::new();
        let call = provider_test(provider);
        let CommandCall::ProviderTest(test) = &call else {
            panic!("expected a Provider test");
        };
        assert_eq!(test.provider, Some(provider));
        assert_eq!(test.base_url, None);
        assert_eq!(test.protocol, None);
        assert_eq!(test.api_key, None);
        assert_eq!(test.metadata_vendor, None);
        assert_eq!(
            serde_json::to_value(&call).unwrap()["name"],
            "provider_test"
        );
    }

    #[test]
    fn a_new_provider_takes_its_name_from_the_command_line() {
        let crate::cli::Top::Provider {
            command: super::ProviderCommand::Add { name, models, .. },
        } = parse(&[
            "provider",
            "add",
            "--base-url",
            "http://127.0.0.1:9/v1",
            "--model",
            "alpha",
            "--name",
            "Atlas",
        ])
        else {
            panic!("the provider add command parses");
        };
        assert_eq!(name.as_deref(), Some("Atlas"));
        assert_eq!(models, vec!["alpha".to_owned()]);

        let crate::cli::Top::Provider {
            command: super::ProviderCommand::Connect { name, .. },
        } = parse(&["provider", "connect", "openai", "--name", "Primary"])
        else {
            panic!("the provider connect command parses");
        };
        assert_eq!(name.as_deref(), Some("Primary"));
    }

    #[test]
    fn model_set_enabled_takes_its_provider_models_and_state() {
        let provider = Id::new();
        let (first, second) = (Id::new(), Id::new());
        let crate::cli::Top::Model {
            command:
                super::ModelCommand::SetEnabled {
                    provider: parsed,
                    models,
                    enable,
                    disable,
                },
        } = parse(&[
            "model",
            "set-enabled",
            "--provider",
            &provider.to_string(),
            "--model",
            &first.to_string(),
            "--model",
            &second.to_string(),
            "--disable",
        ])
        else {
            panic!("the model set-enabled command parses");
        };
        assert_eq!(parsed, provider);
        assert_eq!(models, vec![first, second]);
        assert!(!enable);
        assert!(disable);

        // Exactly one state and at least one Model are required.
        let provider_text = Id::new().to_string();
        let model_text = Id::new().to_string();
        for invalid in [
            vec![
                "model",
                "set-enabled",
                "--provider",
                &provider_text,
                "--model",
                &model_text,
            ],
            vec![
                "model",
                "set-enabled",
                "--provider",
                &provider_text,
                "--model",
                &model_text,
                "--enable",
                "--disable",
            ],
        ] {
            use clap::Parser as _;

            assert!(
                crate::cli::Cli::try_parse_from(std::iter::once("neha").chain(invalid)).is_err()
            );
        }
    }

    #[test]
    fn model_enable_and_disable_state_only_enabled() {
        let model = Id::new();
        for (enabled, stated) in [(true, Some(true)), (false, Some(false))] {
            let CommandCall::ModelSet(ModelSet {
                model: selected,
                overrides,
            }) = model_state_set(model, enabled)
            else {
                panic!("expected model set");
            };
            assert_eq!(selected, model);
            assert_eq!(
                overrides,
                ModelOverrides {
                    enabled: stated,
                    ..ModelOverrides::default()
                }
            );
        }
    }

    #[test]
    fn a_multi_model_state_change_names_its_provider_models_and_state() {
        let provider = Id::new();
        let models = vec![Id::new(), Id::new()];
        let call = model_set_enabled(provider, models.clone(), false);
        let CommandCall::ModelSetEnabled(set) = &call else {
            panic!("expected a multi-Model state change");
        };
        assert_eq!(set.provider, provider);
        assert_eq!(set.models, models);
        assert!(!set.enabled);
        assert_eq!(
            serde_json::to_value(&call).unwrap()["name"],
            "model_set_enabled"
        );
    }

    #[test]
    fn a_paused_model_is_marked_disabled_without_claiming_a_custom_override() {
        assert_eq!(model_markers(&json!({"name": "alpha"})), "");
        assert_eq!(
            model_markers(&json!({"name": "alpha", "overrides": {"enabled": false}})),
            "  disabled"
        );
        assert_eq!(
            model_markers(&json!({"name": "alpha", "overrides": {"enabled": true}})),
            "",
            "enabled is the default and never marks a Model custom"
        );
        assert_eq!(
            model_markers(&json!({"name": "alpha", "overrides": {"context_limit": 4_321}})),
            "  custom"
        );
        assert_eq!(
            model_markers(
                &json!({"name": "alpha", "overrides": {"context_limit": 4_321, "enabled": false}})
            ),
            "  custom  disabled"
        );
    }
}
