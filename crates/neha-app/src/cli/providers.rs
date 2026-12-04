//! The `neha provider`, `neha catalog`, and `neha model` command families.

use anyhow::{Context as _, Result, bail};
use clap::Subcommand;
use neha::id::Id;
use neha::surface::{
    CommandCall, ModelSpec, ProviderAdd, ProviderConnect, ProviderProtocol, ThinkingLevel,
    ThinkingLevelInput,
};
use serde_json::Value;

use super::{id_of, parse_thinking, text_of};
use crate::client::{self, Credential};

#[derive(Subcommand)]
pub(super) enum ProviderCommand {
    /// Connect a Provider.
    Add {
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
        /// The Model's context window in tokens.
        #[arg(long, default_value_t = 128_000)]
        context_limit: u32,
        /// The Model's largest reply in tokens.
        #[arg(long, default_value_t = 8_192)]
        max_output: u32,
        /// The Model does not read images.
        #[arg(long)]
        no_images: bool,
        /// The Model cannot call tools.
        #[arg(long)]
        no_tools: bool,
        /// The Model can think before it answers.
        #[arg(long)]
        thinks: bool,
        /// The Space's default thinking level: off, minimal, low, medium, high, or max.
        #[arg(long, value_parser = parse_thinking)]
        thinking: Option<ThinkingLevel>,
        /// Ask the endpoint for its Models instead of naming them.
        #[arg(long, conflicts_with = "models")]
        discover: bool,
    },
    /// Connect a Provider the catalog knows.
    Connect {
        /// The catalog id of the Provider, such as openai or deepseek.
        vendor: String,
        /// Override the preset base URL.
        #[arg(long)]
        base_url: Option<String>,
        /// Override the preset protocol.
        #[arg(long, value_parser = parse_protocol)]
        protocol: Option<ProviderProtocol>,
        /// The Space's default thinking level.
        #[arg(long, value_parser = parse_thinking)]
        thinking: Option<ThinkingLevel>,
    },
    /// Refresh a Provider's Models from its endpoint or the catalog.
    Refresh {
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
        /// The Model the Space uses by default from now on.
        model: Id,
    },
    /// Change the values a manual Model sends for its thinking levels.
    Thinking {
        #[command(subcommand)]
        action: ModelThinkingCommand,
    },
}

#[derive(Subcommand)]
pub(super) enum ModelThinkingCommand {
    /// Replace the value each thinking level sends to the Provider API.
    Set {
        /// The Model identifier.
        model: Id,
        /// One LEVEL or LEVEL=API per level, replacing the whole mapping: a
        /// level it does not name is removed. An empty API sends no value, and
        /// off sends none.
        #[arg(long = "level", value_name = "LEVEL[=API]", required = true)]
        levels: Vec<String>,
    },
    /// Restore a Model that has a thinking mapping to its Provider
    /// protocol's default values.
    Reset {
        /// The Model identifier.
        model: Id,
    },
}

pub(super) async fn provider(command: ProviderCommand) -> Result<()> {
    let credential = Credential::load()?;
    match command {
        ProviderCommand::Add {
            base_url,
            protocol,
            models,
            context_limit,
            max_output,
            no_images,
            no_tools,
            thinks,
            thinking,
            discover,
        } => {
            let api_key = provider_key()?;
            let default = models.first().cloned();
            let result = client::command(
                &credential,
                CommandCall::ProviderAdd(ProviderAdd {
                    declarations: Vec::new(),
                    metadata_vendor: None,
                    protocol,
                    base_url: base_url.clone(),
                    api_key,
                    models: models
                        .into_iter()
                        .map(|name| ModelSpec {
                            name,
                            context_limit,
                            max_output,
                            reads_images: !no_images,
                            thinks,
                            tools: !no_tools,
                            thinking: None,
                            thinking_levels: Vec::new(),
                        })
                        .collect(),
                    default_model: default,
                    thinking,
                    vendor: None,
                    discover,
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
        ProviderCommand::Connect {
            vendor,
            base_url,
            protocol,
            thinking,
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
        ProviderCommand::List => {
            let result = client::command(&credential, CommandCall::ProviderList).await?;
            for provider in result.as_array().context("no Providers in the answer")? {
                println!(
                    "{}  {}  {}  {}",
                    id_of(provider, "id")?,
                    provider["vendor"].as_str().unwrap_or("-"),
                    text_of(provider, "protocol")?,
                    text_of(provider, "base_url")?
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
            for model in result.as_array().context("no Models in the answer")? {
                let default = if model["is_default"].as_bool().unwrap_or(false) {
                    "  default"
                } else {
                    ""
                };
                let images = if model["reads_images"].as_bool().unwrap_or(false) {
                    "images"
                } else {
                    "no images"
                };
                let thinks = if model["thinks"].as_bool().unwrap_or(false) {
                    match thinking_line(model.get("thinking").filter(|value| !value.is_null())) {
                        text if text != "thinks" => text,
                        _ => {
                            // A record written before mappings existed names
                            // its levels the old way.
                            if let Some(levels) = model["thinking_levels"].as_array()
                                && !levels.is_empty()
                            {
                                format!(
                                    "thinks ({})",
                                    levels
                                        .iter()
                                        .filter_map(Value::as_str)
                                        .collect::<Vec<_>>()
                                        .join(",")
                                )
                            } else {
                                "thinks".to_owned()
                            }
                        }
                    }
                } else {
                    "no thinking".to_owned()
                };
                let tools = if model["tools"].as_bool().unwrap_or(true) {
                    "tools"
                } else {
                    "no tools"
                };
                println!(
                    "{}  {}  context {}  max output {}  {images}  {thinks}  {tools}{default}",
                    id_of(model, "id")?,
                    text_of(model, "name")?,
                    model["context_limit"].as_u64().unwrap_or_default(),
                    model["max_output"].as_u64().unwrap_or_default()
                );
            }
        }
        ModelCommand::Default { model } => {
            let result = client::command(&credential, CommandCall::ModelDefault { model }).await?;
            let name = result["models"]
                .as_array()
                .and_then(|models| {
                    models
                        .iter()
                        .find(|view| view["id"] == serde_json::json!(model))
                })
                .and_then(|view| view["name"].as_str())
                .unwrap_or_default();
            println!("The default Model is now {model} ({name}).");
        }
        ModelCommand::Thinking { action } => {
            let (model, levels) = match action {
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
            let result =
                client::command(&credential, CommandCall::ModelThinkingSet { model, levels })
                    .await?;
            let selected = result["models"].as_array().and_then(|models| {
                models
                    .iter()
                    .find(|view| view["id"] == serde_json::json!(model))
            });
            let name = selected
                .and_then(|view| view["name"].as_str())
                .unwrap_or_default();
            let thinking = selected.and_then(|view| view.get("thinking"));
            let sends = match thinking.and_then(thinking_mapping_text) {
                Some(text) => format!("it sends {text}"),
                None => "it sends no reasoning control".to_owned(),
            };
            println!("The thinking levels of {name} are updated; {sends}.");
        }
    }

    Ok(())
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

fn provider_key() -> Result<String> {
    if let Ok(key) = std::env::var("NEHA_PROVIDER_KEY")
        && !key.trim().is_empty()
    {
        return Ok(key);
    }

    rpassword::prompt_password("Provider API key: ").context("cannot read the API key")
}
