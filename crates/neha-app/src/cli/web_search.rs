//! The `neha web-search` configuration commands.
//!
//! Keys follow the Provider convention: stdin, a file, an environment variable,
//! or a hidden terminal prompt. A key is never a raw command-line argument.

use std::io::Write;
use std::path::PathBuf;

use anyhow::Result;
use clap::{Args, Subcommand};
use neha::surface::{
    CommandCall, StoredWebSearchConfig, VaultSecret, WebSearchMode, WebSearchProviderKind,
    WebSearchSettingsView,
};

use super::resolve::read_secret;
use crate::client::{self, Credential};

#[derive(Subcommand)]
pub(super) enum WebSearchCommand {
    /// Show the Space, Personal, and effective web search configuration.
    Show {
        /// Print the settings as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Change the Space's web search configuration (Owner or Admin only).
    SetSpace {
        #[command(flatten)]
        options: WebSearchSetOptions,
    },
    /// Change your personal web search configuration for private Bots.
    SetPersonal {
        #[command(flatten)]
        options: WebSearchSetOptions,
    },
}

#[derive(Args)]
pub(super) struct WebSearchSetOptions {
    /// How to choose the search supply: auto, prefer-native, or off. Omitted
    /// keeps the scope's saved mode.
    #[arg(long, value_parser = ["auto", "prefer-native", "off"])]
    pub(super) mode: Option<String>,
    /// Dedicated search backend: auto or deepseek. Omitted keeps the scope's
    /// saved provider.
    #[arg(long, value_parser = ["auto", "deepseek"])]
    pub(super) provider: Option<String>,
    /// Read a replacement API key from stdin.
    #[arg(long, conflicts_with_all = ["api_key_file", "clear_api_key"])]
    pub(super) api_key_stdin: bool,
    /// Read a replacement API key from a file.
    #[arg(long, value_name = "PATH", conflicts_with_all = ["api_key_stdin", "clear_api_key"])]
    pub(super) api_key_file: Option<PathBuf>,
    /// Remove the saved API key.
    #[arg(long, conflicts_with_all = ["api_key_stdin", "api_key_file"])]
    pub(super) clear_api_key: bool,
}

pub(super) async fn run(command: WebSearchCommand) -> Result<()> {
    let credential = Credential::load()?;
    match command {
        WebSearchCommand::Show { json } => show(&credential, json).await,
        WebSearchCommand::SetSpace { options } => set(&credential, options, true).await,
        WebSearchCommand::SetPersonal { options } => set(&credential, options, false).await,
    }
}

async fn show(credential: &Credential, json: bool) -> Result<()> {
    let settings: WebSearchSettingsView =
        client::command_typed(credential, CommandCall::WebSearchGet).await?;
    if json {
        println!("{}", serde_json::to_string_pretty(&settings)?);
        return Ok(());
    }
    write_settings(&settings)
}

async fn set(credential: &Credential, options: WebSearchSetOptions, space: bool) -> Result<()> {
    // A flag the caller omitted keeps the saved value: removing a key or
    // changing only the mode must never silently reset the other field.
    let current: WebSearchSettingsView =
        client::command_typed(credential, CommandCall::WebSearchGet).await?;
    let saved = if space {
        current.space
    } else {
        current.personal.unwrap_or_default()
    };
    let config = StoredWebSearchConfig {
        mode: match options.mode.as_deref() {
            Some("auto") => WebSearchMode::Auto,
            Some("prefer-native") => WebSearchMode::PreferNative,
            Some("off") => WebSearchMode::Off,
            Some(_) => unreachable!("clap checked the mode"),
            None => saved.mode,
        },
        provider: match options.provider.as_deref() {
            Some("auto") => WebSearchProviderKind::Auto,
            Some("deepseek") => WebSearchProviderKind::DeepSeek,
            Some(_) => unreachable!("clap checked the provider"),
            None => saved.provider,
        },
        base_url: None,
        price_per_1k_micro_usd: None,
    };
    let api_key = read_optional_key(&options)?;
    let call = if space {
        CommandCall::SpaceWebSearchSet {
            config,
            api_key,
            clear_api_key: options.clear_api_key,
        }
    } else {
        CommandCall::PersonalWebSearchSet {
            config,
            api_key,
            clear_api_key: options.clear_api_key,
        }
    };
    let settings: WebSearchSettingsView = client::command_typed(credential, call).await?;
    println!(
        "{} web search configuration saved.",
        if space { "Space" } else { "Personal" }
    );
    write_settings(&settings)
}

/// Reads a key only when a key source was named or configured. Omitting every
/// key option keeps the existing sealed key, so changing the mode never
/// requires re-entering it.
fn read_optional_key(options: &WebSearchSetOptions) -> Result<Option<VaultSecret>> {
    if options.clear_api_key {
        return Ok(None);
    }
    let environment_has_key =
        std::env::var("NEHA_WEB_SEARCH_KEY").is_ok_and(|value| !value.trim().is_empty());
    if options.api_key_stdin || options.api_key_file.is_some() || environment_has_key {
        let key = read_secret(
            "Web search API key",
            "NEHA_WEB_SEARCH_KEY",
            options.api_key_stdin,
            options.api_key_file.as_deref(),
        )?;
        return Ok(Some(VaultSecret::from(key)));
    }
    Ok(None)
}

fn write_settings(settings: &WebSearchSettingsView) -> Result<()> {
    let mut output = std::io::stdout().lock();
    writeln!(output, "Web search:")?;
    write_scope(&mut output, "space", &settings.space)?;
    if let Some(personal) = &settings.personal {
        write_scope(&mut output, "personal", personal)?;
    }
    if let Some(deployment) = &settings.deployment {
        write_scope(&mut output, "deployment", deployment)?;
    }
    write_scope(&mut output, "effective", &settings.effective)?;
    writeln!(
        output,
        "  can edit space: {}; personal: {}",
        yes_no(settings.can_edit_space),
        yes_no(settings.can_edit_personal)
    )?;
    Ok(())
}

fn write_scope(
    output: &mut impl Write,
    label: &str,
    config: &neha::surface::WebSearchConfigView,
) -> Result<()> {
    writeln!(
        output,
        "  {label}: mode={} provider={} api key={}",
        mode_label(config.mode),
        provider_label(config.provider),
        if config.has_api_key {
            "saved"
        } else {
            "not set"
        }
    )?;
    if let Some(base_url) = &config.base_url {
        writeln!(output, "    base URL: {}", super::escape_text(base_url))?;
    }
    if let Some(price) = config.price_per_1k_micro_usd {
        writeln!(output, "    price per 1,000 searches: {price} micro-USD")?;
    }
    Ok(())
}

fn mode_label(mode: WebSearchMode) -> &'static str {
    match mode {
        WebSearchMode::Auto => "auto",
        WebSearchMode::PreferNative => "prefer-native",
        WebSearchMode::Off => "off",
    }
}

fn provider_label(provider: WebSearchProviderKind) -> &'static str {
    match provider {
        WebSearchProviderKind::Auto => "auto",
        WebSearchProviderKind::DeepSeek => "deepseek",
        WebSearchProviderKind::Tavily => "tavily",
        WebSearchProviderKind::Brave => "brave",
        WebSearchProviderKind::Searxng => "searxng",
    }
}

fn yes_no(value: bool) -> &'static str {
    if value { "yes" } else { "no" }
}
