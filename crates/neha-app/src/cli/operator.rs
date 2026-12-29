//! Deployment Operators manage Accounts, Spaces, and Account invitations.

use std::io::{BufRead as _, IsTerminal as _};
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, bail};
use clap::Subcommand;
use neha::id::Id;
use neha::surface::{
    ProviderProtocol, StoredWebSearchConfig, WebSearchMode, WebSearchProviderKind,
};
use neha::time::Timestamp;
use neha::usage::{
    ModelPricing, format_credits, format_credits_rate, format_credits_remaining,
    format_credits_remaining_with_unit, format_credits_with_unit, format_signed_credits,
    parse_catalog_credits_per_usd, parse_credits_to_milli, parse_usd_to_micro_usd,
    scale_micro_usd_to_milli_credits,
};
use neha_host::{AdminCreditsOverview, AdminUsageSummary};
use serde_json::{Value, json};

use crate::cli::providers::{parse_protocol, provider_key, read_provider_key};
use crate::cli::resolve::{confirm_destructive, read_secret};
use crate::cli::usage::UsageKind;
use crate::cli::{
    compute_credits_usage_text, escape_text, format_compute_credits_price, format_compute_price,
    format_duration,
};
use crate::host::{
    self, AdminMcpOAuthClientInput, AdminMcpOAuthClientView, AdminPluginIndex, AdminPluginSettings,
    AdminPluginSettingsView, HostCredential, HostInvitation,
};

#[derive(Subcommand)]
pub(super) enum OperatorCommand {
    /// Show the Deployment's read-only system configuration snapshot.
    System {
        /// Print raw JSON instead of text.
        #[arg(long)]
        json: bool,
    },
    /// List catalog vendors available for Deployment hosted Providers.
    Catalog {
        /// Print raw JSON instead of a table.
        #[arg(long)]
        json: bool,
    },
    /// List every deployment Account.
    Accounts {
        /// Print raw JSON instead of a table.
        #[arg(long)]
        json: bool,
    },
    /// Disable or restore a deployment Account.
    Account {
        #[command(subcommand)]
        command: AccountCommand,
    },
    /// List every deployment Space.
    Spaces {
        /// Print raw JSON instead of a table.
        #[arg(long)]
        json: bool,
    },
    /// Disable, restore, or import a deployment Space.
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
    Invitations {
        /// Print raw JSON instead of a table.
        #[arg(long)]
        json: bool,
    },
    /// Revoke an unused Account invitation.
    Revoke {
        /// The full invitation identifier from `neha operator invitations`.
        id: String,
    },
    /// Apply an invitation to the signed-in deployment Account.
    #[command(hide = true)]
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
    /// Manage the Deployment's hosted standalone web search backend.
    WebSearch {
        #[command(subcommand)]
        command: OperatorWebSearchCommand,
    },
    /// Manage Deployment hosted Models, pricing, publish state, and default.
    Model {
        #[command(subcommand)]
        command: OperatorModelCommand,
    },
    /// Manage Account credit balances, initial credits, and global pause.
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
    /// Show Deployment hosted usage and total committed credit exposure.
    Usage {
        /// Narrow to one Space by id or address.
        #[arg(long)]
        space: Option<String>,
        /// Narrow to one Account by id, email, or username.
        #[arg(long)]
        account: Option<String>,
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
    /// Show or override the Deployment plugin catalog and discovery policy.
    Plugins {
        #[command(subcommand)]
        command: OperatorPluginsCommand,
    },
    /// Manage Deployment-wide official OAuth clients for MCP plugins.
    #[command(name = "oauth-client")]
    OAuthClient {
        #[command(subcommand)]
        command: OperatorOAuthClientCommand,
    },
}

#[derive(Subcommand)]
pub(super) enum OperatorProviderCommand {
    /// List Deployment hosted Providers.
    List {
        /// Print raw JSON instead of a table.
        #[arg(long)]
        json: bool,
    },
    /// Preview the Models an endpoint lists without saving a Provider or key.
    Preview {
        /// Catalog vendor id to resolve protocol and base URL from.
        #[arg(long)]
        vendor: Option<String>,
        /// Endpoint base URL (required without --vendor).
        #[arg(long, required_unless_present = "vendor")]
        base_url: Option<String>,
        /// Protocol override: chat-completions, openai-responses, or anthropic-messages.
        #[arg(long, value_parser = parse_protocol)]
        protocol: Option<ProviderProtocol>,
        /// Read an optional API key from stdin.
        #[arg(long, conflicts_with = "api_key_file")]
        api_key_stdin: bool,
        /// Read an optional API key from a file.
        #[arg(long, value_name = "PATH", conflicts_with = "api_key_stdin")]
        api_key_file: Option<PathBuf>,
        /// Print raw JSON instead of a table.
        #[arg(long)]
        json: bool,
    },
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
        /// Restrict imported Models to these names (repeat for multiple).
        #[arg(long = "model", value_name = "MODEL")]
        selected_models: Vec<String>,
        /// Model name to publish immediately (repeat for multiple).
        #[arg(long = "publish", value_name = "MODEL")]
        publish: Vec<String>,
        /// Immediately publish every connected Model that has catalog pricing.
        #[arg(long)]
        publish_all_priced: bool,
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
        /// Optional catalog vendor id for Model specs and reference pricing.
        #[arg(long)]
        metadata_vendor: Option<String>,
        /// Optional default context window override for custom Models.
        #[arg(long)]
        context_limit: Option<u32>,
        /// Optional default max output tokens override for custom Models.
        #[arg(long)]
        max_output: Option<u32>,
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
        /// Immediately publish every connected Model that has catalog pricing.
        #[arg(long)]
        publish_all_priced: bool,
    },
    /// Edit a Deployment hosted Provider's label, base URL, protocol, metadata vendor, API key, or enabled state.
    Edit {
        /// Deployment Provider identifier.
        id: Id,
        /// New Provider display name.
        #[arg(long)]
        name: Option<String>,
        /// New endpoint base URL.
        #[arg(long)]
        base_url: Option<String>,
        /// New protocol override: chat-completions, openai-responses, or anthropic-messages.
        #[arg(long, value_parser = parse_protocol)]
        protocol: Option<ProviderProtocol>,
        /// Catalog metadata vendor id (pass empty string to clear).
        #[arg(long)]
        metadata_vendor: Option<String>,
        /// Rotate the Provider's sealed API key (reads from NEHA_PROVIDER_KEY or hidden prompt).
        #[arg(long)]
        rotate_key: bool,
        /// Read a new API key from stdin.
        #[arg(long, conflicts_with = "api_key_file")]
        api_key_stdin: bool,
        /// Read a new API key from a file.
        #[arg(long, value_name = "PATH", conflicts_with = "api_key_stdin")]
        api_key_file: Option<PathBuf>,
        /// Enable or disable the Provider (`true` or `false`).
        #[arg(long, value_name = "BOOL")]
        enabled: Option<bool>,
        /// Print raw JSON instead of text.
        #[arg(long)]
        json: bool,
    },
    /// Refresh one Deployment hosted Provider to import newly listed Models as drafts.
    Refresh {
        /// Deployment Provider identifier.
        id: Id,
        /// Print raw JSON instead of text.
        #[arg(long)]
        json: bool,
    },
    /// Test a Deployment hosted Provider's stored endpoint and sealed API key.
    Test {
        /// Deployment Provider identifier.
        id: Id,
        /// Print raw JSON instead of text.
        #[arg(long)]
        json: bool,
    },
    /// Enable a Deployment hosted Provider.
    Enable {
        /// Deployment Provider identifier.
        id: Id,
    },
    /// Disable a Deployment hosted Provider without removing it.
    Disable {
        /// Deployment Provider identifier.
        id: Id,
    },
    /// Remove a Deployment hosted Provider and its Models.
    Remove {
        /// Deployment Provider identifier.
        id: Id,
        /// Remove without asking for confirmation.
        #[arg(long)]
        yes: bool,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
pub(super) enum OperatorWebSearchMode {
    /// Reuse an enabled official DeepSeek Deployment Provider.
    Auto,
    /// Prefer the current Model's native search when it supports one.
    PreferNative,
    /// Turn off built-in web search and fetch.
    Off,
}

impl OperatorWebSearchMode {
    fn wire(self) -> WebSearchMode {
        match self {
            Self::Auto => WebSearchMode::Auto,
            Self::PreferNative => WebSearchMode::PreferNative,
            Self::Off => WebSearchMode::Off,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
pub(super) enum OperatorWebSearchProvider {
    /// Reuse an enabled official DeepSeek Deployment Provider.
    Auto,
    /// DeepSeek's standalone search API.
    Deepseek,
    /// Tavily search.
    Tavily,
    /// Brave Search.
    Brave,
    /// A self-hosted SearXNG instance.
    Searxng,
}

impl OperatorWebSearchProvider {
    fn wire(self) -> WebSearchProviderKind {
        match self {
            Self::Auto => WebSearchProviderKind::Auto,
            Self::Deepseek => WebSearchProviderKind::DeepSeek,
            Self::Tavily => WebSearchProviderKind::Tavily,
            Self::Brave => WebSearchProviderKind::Brave,
            Self::Searxng => WebSearchProviderKind::Searxng,
        }
    }
}

#[derive(Subcommand)]
pub(super) enum OperatorWebSearchCommand {
    /// Show the saved Deployment web-search configuration and key presence.
    Show {
        /// Print raw JSON instead of text.
        #[arg(long)]
        json: bool,
    },
    /// Update the saved Deployment web-search configuration.
    Set {
        /// How this Deployment chooses its search supply.
        #[arg(long, value_enum)]
        mode: Option<OperatorWebSearchMode>,
        /// Dedicated search backend, or automatic DeepSeek reuse.
        #[arg(long, value_enum)]
        provider: Option<OperatorWebSearchProvider>,
        /// SearXNG base URL (only valid with `--provider searxng`).
        #[arg(long)]
        base_url: Option<String>,
        /// Price in Credits per 1,000 successful searches (0 is Free).
        #[arg(
            long = "price-per-1k",
            value_name = "CREDITS",
            conflicts_with_all = ["price_per_1k_usd", "free"]
        )]
        price_per_1k: Option<String>,
        /// Legacy price in USD per 1,000 successful searches (0 is Free).
        #[arg(
            long = "price-per-1k-usd",
            hide = true,
            value_name = "USD",
            conflicts_with_all = ["price_per_1k", "free"]
        )]
        price_per_1k_usd: Option<String>,
        /// Mark the selected dedicated backend explicitly Free.
        #[arg(long, conflicts_with_all = ["price_per_1k", "price_per_1k_usd"])]
        free: bool,
        /// Print raw JSON instead of text.
        #[arg(long)]
        json: bool,
    },
    /// Set the sealed API key from NEHA_WEB_SEARCH_KEY, stdin, or a file.
    SetKey {
        /// Read the API key from stdin.
        #[arg(long, conflicts_with = "api_key_file")]
        api_key_stdin: bool,
        /// Read the API key from a file.
        #[arg(long, value_name = "PATH", conflicts_with = "api_key_stdin")]
        api_key_file: Option<PathBuf>,
        /// Print raw JSON instead of text.
        #[arg(long)]
        json: bool,
    },
    /// Clear the sealed API key without changing the saved configuration.
    ClearKey {
        /// Print raw JSON instead of text.
        #[arg(long)]
        json: bool,
    },
    /// Test the saved backend without recording usage or charging credit.
    Test {
        /// Print raw JSON instead of text.
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand)]
pub(super) enum OperatorModelCommand {
    /// List all Deployment hosted Models with publish state and pricing.
    List {
        /// Print raw JSON instead of a table.
        #[arg(long)]
        json: bool,
    },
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
    /// Set authoritative Credit pricing on a Deployment Model.
    Price {
        /// Deployment Model id or exact name.
        model: String,
        /// Input price in Credits per 1M tokens.
        #[arg(long, value_name = "CREDITS", conflicts_with = "free")]
        input_price: Option<String>,
        /// Output price in Credits per 1M tokens.
        #[arg(long, value_name = "CREDITS", conflicts_with = "free")]
        output_price: Option<String>,
        /// Optional prompt cache read price in Credits per 1M tokens.
        #[arg(long, value_name = "CREDITS", conflicts_with = "free")]
        cache_read_price: Option<String>,
        /// Optional prompt cache write price in Credits per 1M tokens.
        #[arg(long, value_name = "CREDITS", conflicts_with = "free")]
        cache_write_price: Option<String>,
        /// Mark this Deployment Model explicitly free (0 / 0 credits).
        #[arg(long)]
        free: bool,
    },
    /// Set a published tool-capable Deployment Model as the recommended default.
    Default {
        /// Deployment Model id or exact name.
        model: String,
    },
    /// Add one Model manually to an existing Deployment Provider.
    Add {
        /// Deployment Provider identifier.
        provider: Id,
        /// Upstream Model name.
        name: String,
        /// Optional friendly display name.
        #[arg(long)]
        display_name: Option<String>,
        /// Mark this Deployment Model explicitly free (0 / 0 credits).
        #[arg(long)]
        free: bool,
        /// Publish immediately when pricing is set or catalog pricing is known.
        #[arg(long)]
        publish: bool,
    },
    /// Remove one Deployment hosted Model.
    Remove {
        /// Deployment Model id or exact name.
        model: String,
        /// Remove without asking for confirmation.
        #[arg(long)]
        yes: bool,
    },
}

#[derive(Subcommand)]
pub(super) enum OperatorCreditCommand {
    /// List every Account's credit balance and total remaining exposure.
    List {
        /// Print raw JSON.
        #[arg(long)]
        json: bool,
    },
    /// Show one Account's credit balance and immutable grant/revoke ledger.
    Show {
        /// Account id, email, or username.
        account: String,
        /// Print raw JSON.
        #[arg(long)]
        json: bool,
    },
    /// Grant positive Account Credits to an Account.
    Grant {
        /// Account id, email, or username.
        account: String,
        /// Credits amount to grant (e.g. 2000 or 500).
        #[arg(long, value_name = "CREDITS")]
        amount: String,
        /// Audit note recorded in the credit ledger.
        #[arg(long)]
        note: Option<String>,
    },
    /// Revoke remaining Account Credits from an Account.
    Revoke {
        /// Account id, email, or username.
        account: String,
        /// Credits amount to revoke (cannot exceed remaining balance).
        #[arg(long, value_name = "CREDITS")]
        amount: String,
        /// Audit note recorded in the credit ledger.
        #[arg(long)]
        note: Option<String>,
    },
    /// Suspend an Account's access to hosted Models and Hosted Compute.
    Suspend {
        /// Account id, email, or username.
        account: String,
    },
    /// Resume a suspended Account's access to hosted Models and Hosted Compute.
    Resume {
        /// Account id, email, or username.
        account: String,
    },
    /// Set the one-time initial Credits granted to each newly eligible Account.
    DefaultInitial {
        /// Credits amount (e.g. 2000, or 0 to disable).
        #[arg(long, value_name = "CREDITS")]
        amount: String,
    },
    /// Show or set the Deployment Catalog Credit scale (Credits per $1 USD of Catalog reference price).
    Scale {
        /// Credits per $1 USD of Catalog reference price (1..=100000; e.g. 720 for ~¥1 = 100 credits, 1000 for $1 = 1000 credits).
        #[arg(long, value_name = "CREDITS")]
        per_usd: Option<String>,
        /// Also re-price existing catalog-matched Deployment Models using the active scale.
        #[arg(long)]
        resync_catalog: bool,
        /// Print raw JSON.
        #[arg(long)]
        json: bool,
    },
    /// Pause Deployment hosted Models globally across every Account.
    Pause,
    /// Resume Deployment hosted Models globally.
    Unpause,
}

#[derive(Subcommand)]
pub(super) enum OperatorComputeCommand {
    /// Show the Hosted Compute hourly rate, pause state, and billed totals.
    Show,
    /// Set the Hosted Compute hourly rate (Credits/hr on multi-Space, USD/hr on single-Space; 0 = Free).
    Price {
        /// Hourly rate per Computer (e.g. 120 credits/hr on multi-Space, or 0.06 USD/hr on single-Space; 0 is Free).
        #[arg(long, value_name = "RATE")]
        per_hour: String,
    },
    /// Pause every Hosted Computer in the Deployment.
    Pause,
    /// Resume Hosted Computers after a pause.
    Unpause,
}

/// Which public MCP directory a Deployment may query on demand.
#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
pub(super) enum PublicDirectoryFlag {
    /// Disable every public directory.
    Off,
    /// Offer the first-party integrations.sh directory.
    IntegrationsSh,
    /// Offer the official MCP Registry.
    McpRegistry,
}

impl PublicDirectoryFlag {
    /// The wire value stored in `AdminPluginSettings::public_directory_kind`.
    fn wire(self) -> Option<&'static str> {
        match self {
            Self::Off => None,
            Self::IntegrationsSh => Some("integrations_sh"),
            Self::McpRegistry => Some("mcp_registry"),
        }
    }
}

/// The flags one `operator plugins set` carries; omitted flags keep the
/// effective value the Deployment already enforces.
#[derive(clap::Args)]
pub(super) struct OperatorPluginSetFlags {
    /// Enable or disable the built-in plugin catalog (`true` or `false`).
    #[arg(long, value_name = "BOOL", value_parser = parse_bool_flag)]
    pub(super) builtin_index: Option<bool>,
    /// Hide one built-in plugin from discovery (repeat for more).
    #[arg(long = "hide-builtin", value_name = "NAME")]
    pub(super) hide_builtins: Vec<String>,
    /// Show one hidden built-in plugin again (repeat for more).
    #[arg(long = "show-builtin", value_name = "NAME")]
    pub(super) show_builtins: Vec<String>,
    /// Add one external plugin index URL (repeat for more).
    #[arg(long = "add-index", value_name = "URL")]
    pub(super) add_indexes: Vec<String>,
    /// Mark indexes added in this command as trusted official MCP plugin catalogs.
    #[arg(long)]
    pub(super) trusted: bool,
    /// Label for indexes added in this command.
    #[arg(long, value_name = "LABEL", requires = "add_indexes")]
    pub(super) label: Option<String>,
    /// Remove one configured external plugin index (repeat for more).
    #[arg(long = "remove-index", value_name = "URL")]
    pub(super) remove_indexes: Vec<String>,
    /// Mark one configured external plugin index trusted (repeat for more).
    #[arg(long = "trust-index", value_name = "URL")]
    pub(super) trust_indexes: Vec<String>,
    /// Mark one configured external plugin index untrusted (repeat for more).
    #[arg(long = "untrust-index", value_name = "URL")]
    pub(super) untrust_indexes: Vec<String>,
    /// Allow one external source prefix (repeat for more).
    #[arg(long = "add-source", value_name = "PREFIX")]
    pub(super) add_sources: Vec<String>,
    /// Remove one allowed external source prefix (repeat for more).
    #[arg(long = "remove-source", value_name = "PREFIX")]
    pub(super) remove_sources: Vec<String>,
    /// Public directory: off, integrations-sh, or mcp-registry.
    #[arg(long, value_enum, value_name = "DIRECTORY")]
    pub(super) public_directory: Option<PublicDirectoryFlag>,
    /// Public directory URL (pass an empty string to clear it).
    #[arg(long, value_name = "URL")]
    pub(super) public_directory_url: Option<String>,
    /// Whether Spaces may install from custom MCP URLs (`true` or `false`).
    #[arg(long, value_name = "BOOL", value_parser = parse_bool_flag)]
    pub(super) allow_custom_mcp_urls: Option<bool>,
}

#[derive(Subcommand)]
pub(super) enum OperatorPluginsCommand {
    /// Show effective plugin catalog settings and where they come from.
    Show {
        /// Print raw JSON.
        #[arg(long)]
        json: bool,
    },
    /// Update plugin catalog settings; only the flags you pass change.
    Set {
        #[command(flatten)]
        flags: Box<OperatorPluginSetFlags>,
        /// Print raw JSON.
        #[arg(long)]
        json: bool,
    },
    /// Clear the Console override and fall back to the deployment config.
    Reset {
        /// Print raw JSON.
        #[arg(long)]
        json: bool,
    },
}

/// How a Deployment MCP OAuth client authenticates at its token endpoint.
#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
pub(super) enum OAuthClientAuthMethod {
    /// Public client that authenticates with its client id alone.
    None,
    /// HTTP Basic authentication with the client secret.
    ClientSecretBasic,
    /// Client id and secret in the token request form body.
    ClientSecretPost,
}

impl OAuthClientAuthMethod {
    /// The wire spelling stored in `auth_method`.
    fn wire(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::ClientSecretBasic => "client_secret_basic",
            Self::ClientSecretPost => "client_secret_post",
        }
    }

    /// Parses one stored wire spelling.
    fn from_wire(value: &str) -> Result<Self> {
        match value {
            "none" => Ok(Self::None),
            "client_secret_basic" => Ok(Self::ClientSecretBasic),
            "client_secret_post" => Ok(Self::ClientSecretPost),
            other => bail!("unknown Deployment OAuth client auth method {other:?}"),
        }
    }

    /// Whether the method sends a client secret.
    fn is_confidential(self) -> bool {
        !matches!(self, Self::None)
    }
}

#[derive(Subcommand)]
pub(super) enum OperatorOAuthClientCommand {
    /// List the Deployment's official MCP OAuth clients (secrets are never shown).
    List {
        /// Print raw JSON.
        #[arg(long)]
        json: bool,
    },
    /// Create or update a Deployment-wide MCP OAuth client.
    Set {
        /// The MCP server URL the client is registered for.
        url: String,
        /// Update the client with this id instead of matching the normalized URL.
        #[arg(long)]
        id: Option<String>,
        /// The OAuth client id.
        #[arg(long)]
        client_id: String,
        /// A display label for the client (empty string clears it).
        #[arg(long)]
        label: Option<String>,
        /// Token endpoint authentication: none, client-secret-basic, or
        /// client-secret-post. Defaults to the stored method on update, to
        /// client-secret-basic when a secret is supplied on create, else none.
        #[arg(long, value_enum, value_name = "METHOD")]
        auth_method: Option<OAuthClientAuthMethod>,
        /// OAuth scopes to request (empty string restores the discovery default).
        #[arg(long)]
        scopes: Option<String>,
        /// Whether to send the protected resource indicator (true or false).
        #[arg(long, value_name = "BOOL", value_parser = parse_bool_flag)]
        send_resource: Option<bool>,
        /// Read the client secret from this environment variable (empty means none).
        #[arg(
            long = "client-secret-env",
            value_name = "VAR",
            conflicts_with = "client_secret_stdin"
        )]
        client_secret_env: Option<String>,
        /// Read the client secret as one line from standard input.
        #[arg(long = "client-secret-stdin", conflicts_with = "client_secret_env")]
        client_secret_stdin: bool,
    },
    /// Remove one Deployment-wide MCP OAuth client.
    Remove {
        /// The OAuth client identifier.
        id: String,
    },
    /// Clear the Console OAuth client override and fall back to the deployment config.
    Reset {
        /// Print raw JSON.
        #[arg(long)]
        json: bool,
    },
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
    /// Set how many Spaces one Account may own (0 through 100).
    Quota {
        /// The Account identifier or email.
        account: String,
        /// How many Spaces the Account may own.
        quota: u32,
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
    /// Set or clear a Space's custom HTTPS domain.
    Domain {
        #[command(subcommand)]
        command: SpaceDomainCommand,
    },
    /// Import a verified export archive as a new Space owned by --owner.
    Import {
        /// The exported `.tar.gz` archive, when not named with --file.
        #[arg(
            required_unless_present = "named",
            conflicts_with = "named",
            value_name = "FILE"
        )]
        file: Option<PathBuf>,
        /// The exported `.tar.gz` archive instead of the positional path.
        #[arg(long = "file", value_name = "PATH")]
        named: Option<PathBuf>,
        /// The deployment Account that becomes the new Space's Owner (id or email).
        #[arg(long, value_name = "ACCOUNT")]
        owner: String,
        /// The new Space's name; leave it out to name it "Imported Space".
        #[arg(long, value_name = "NAME")]
        name: Option<String>,
        /// The address prefix; leave it out to let the deployment choose.
        #[arg(long, value_name = "ADDRESS")]
        address: Option<String>,
    },
}

#[derive(Subcommand)]
pub(super) enum SpaceDomainCommand {
    /// Assign a custom HTTPS hostname to one Space (replaces its built-in subdomain).
    Set {
        /// The Space identifier or address.
        space: String,
        /// The bare custom HTTPS hostname (for example `team.example.com`).
        #[arg(value_name = "HOST")]
        host: String,
        /// Apply without asking for confirmation.
        #[arg(long)]
        yes: bool,
    },
    /// Clear a Space's custom domain so it returns to its built-in subdomain.
    Clear {
        /// The Space identifier or address.
        space: String,
        /// Apply without asking for confirmation.
        #[arg(long)]
        yes: bool,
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

impl OperatorCommand {
    /// Whether this command requires an Operator Account.
    ///
    /// Every command under `neha operator` is Operator-only except `accept`,
    /// which lets any signed-in deployment Member claim an Account invitation.
    fn requires_operator(&self) -> bool {
        !matches!(self, Self::Accept { .. })
    }
}

pub(super) async fn run(command: OperatorCommand) -> Result<()> {
    if !command.requires_operator() {
        let OperatorCommand::Accept { link_or_token } = command else {
            unreachable!("only `operator accept` runs without Operator authority");
        };
        return accept(&link_or_token).await;
    }
    let credential = load_operator().await?;
    match command {
        OperatorCommand::Accept { .. } => {
            unreachable!("handled before the Operator gate")
        }
        OperatorCommand::System { json } => operator_system(credential, json).await,
        OperatorCommand::Catalog { json } => operator_catalog(credential, json).await,
        OperatorCommand::Accounts { json } => accounts(credential, json).await,
        OperatorCommand::Account { command } => account(credential, command).await,
        OperatorCommand::Spaces { json } => spaces(credential, json).await,
        OperatorCommand::Space { command } => space(credential, command).await,
        OperatorCommand::Address { command } => address(credential, command).await,
        OperatorCommand::Invite { quota } => invite(credential, quota).await,
        OperatorCommand::Invitations { json } => invitations(credential, json).await,
        OperatorCommand::Revoke { id } => revoke(credential, &id).await,
        OperatorCommand::Mail { command } => operator_mail(credential, command).await,
        OperatorCommand::Provider { command } => operator_provider(credential, command).await,
        OperatorCommand::WebSearch { command } => operator_web_search(credential, command).await,
        OperatorCommand::Model { command } => operator_model(credential, command).await,
        OperatorCommand::Credit { command } => operator_credit(credential, command).await,
        OperatorCommand::Compute { command } => operator_compute(credential, command).await,
        OperatorCommand::Admission {
            mode,
            default_space_quota,
            json,
        } => operator_admission(credential, mode, default_space_quota, json).await,
        OperatorCommand::Usage {
            space,
            account,
            period,
            kind,
            json,
        } => operator_usage(credential, space, account, &period, kind, json).await,
        OperatorCommand::Plugins { command } => operator_plugins(credential, command).await,
        OperatorCommand::OAuthClient { command } => {
            operator_oauth_client(credential, command).await
        }
    }
}

async fn operator_system(credential: HostCredential, json_out: bool) -> Result<()> {
    let sys = host::admin_system(&credential).await?;
    if json_out {
        println!("{}", serde_json::to_string_pretty(&sys)?);
        return Ok(());
    }
    println!("Version: {}", escape_text(&sys.version));
    println!("Schema version: {}", sys.schema_version);
    println!("Deployment mode: {:?}", sys.deployment_mode);
    println!("Address mode: {:?}", sys.address_mode);
    println!("Domain: {}", escape_text(&sys.domain));
    println!("Origin: {}", escape_text(&sys.origin));
    println!("Database: {}", escape_text(&sys.database_backend));
    println!("Storage: {}", escape_text(&sys.storage_backend));
    println!("Require email: {}", sys.require_email);
    println!("Password login: {}", sys.password_login);
    println!("Passkey enabled: {}", sys.passkey_enabled);
    println!(
        "Initial credit invited only: {}",
        sys.initial_credit_invited_only
    );
    println!("Mail configured: {}", sys.mail_configured);
    if let Some(transport) = sys.mail_transport.as_deref() {
        println!("Mail transport: {}", escape_text(transport));
    }
    if let Some(from) = sys.mail_from.as_deref() {
        println!("Mail from: {}", escape_text(from));
    }
    println!("Workers enabled: {}", sys.workers_enabled);
    println!("Workers always on: {}", sys.workers_always_on);
    println!("Allow private endpoints: {}", sys.allow_private_endpoints);
    println!(
        "Allow custom space domains: {}",
        sys.allow_custom_space_domains
    );
    println!(
        "Outbound proxy configured: {}",
        sys.outbound_proxy_configured
    );
    if let Some(max_spaces) = sys.max_spaces {
        println!("Max spaces: {max_spaces}");
    }
    Ok(())
}

async fn operator_catalog(credential: HostCredential, json_out: bool) -> Result<()> {
    let catalog = host::admin_catalog(&credential).await?;
    if json_out {
        println!("{}", serde_json::to_string_pretty(&catalog)?);
        return Ok(());
    }
    if catalog.vendors.is_empty() {
        println!("No catalog vendors.");
        return Ok(());
    }
    println!(
        "{:<18} {:<24} {:<18} {:<8} {:<8} BASE URL",
        "VENDOR", "NAME", "PROTOCOL", "MODELS", "PRICED"
    );
    for vendor in &catalog.vendors {
        let protocol = vendor
            .protocol
            .map(|p| p.as_str().to_owned())
            .unwrap_or_else(|| "-".to_owned());
        println!(
            "{:<18} {:<24} {:<18} {:<8} {:<8} {}",
            escape_text(&vendor.id),
            escape_text(&vendor.name),
            protocol,
            vendor.model_count,
            vendor.priced_model_count,
            escape_text(vendor.base_url.as_deref().unwrap_or("-")),
        );
    }
    Ok(())
}

async fn accounts(credential: HostCredential, json_out: bool) -> Result<()> {
    let accounts = host::admin_accounts(&credential).await?;
    if json_out {
        println!("{}", serde_json::to_string_pretty(&accounts)?);
        return Ok(());
    }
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

async fn account(credential: HostCredential, command: AccountCommand) -> Result<()> {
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
        AccountCommand::Quota { account, quota } => {
            let id = match account.parse::<Id>() {
                Ok(id) => id.to_string(),
                Err(_) => account_id(&credential, &account).await?,
            };
            let updated = host::set_account_quota(&credential, &id, quota).await?;
            println!(
                "Set Space quota for Account {} ({}) to {}.",
                escape_text(host::identifier(&updated.account)),
                updated.account.id,
                updated.account.space_quota
            );
            return Ok(());
        }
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
    let target_trimmed = target.trim();
    let accounts = host::admin_accounts(credential).await?;
    accounts
        .into_iter()
        .find(|account| {
            account
                .account
                .email
                .as_deref()
                .is_some_and(|email| email.eq_ignore_ascii_case(target_trimmed))
                || account
                    .account
                    .username
                    .as_deref()
                    .is_some_and(|username| username.eq_ignore_ascii_case(target_trimmed))
        })
        .map(|account| account.account.id)
        .map(|id| id.to_string())
        .with_context(|| format!("no Account with identifier {target}"))
}

async fn spaces(credential: HostCredential, json_out: bool) -> Result<()> {
    let spaces = host::admin_spaces(&credential).await?;
    if json_out {
        println!("{}", serde_json::to_string_pretty(&spaces)?);
        return Ok(());
    }
    if spaces.is_empty() {
        println!("No Spaces.");
        return Ok(());
    }
    let show_domain = spaces.iter().any(|space| space.custom_host.is_some());
    if show_domain {
        println!(
            "{:<40} {:<24} {:<30} {:<24} {:<30} {:<9} {:<27}",
            "ID", "ADDRESS", "DOMAIN", "NAME", "OWNER EMAIL", "STATUS", "DELETED AT"
        );
    } else {
        println!(
            "{:<40} {:<24} {:<24} {:<30} {:<9} {:<27}",
            "ID", "ADDRESS", "NAME", "OWNER EMAIL", "STATUS", "DELETED AT"
        );
    }
    for space in spaces {
        let deleted_at = space.deleted_at.map(instant).unwrap_or_default();
        if show_domain {
            let domain = space
                .custom_host
                .as_deref()
                .or_else(|| {
                    space.url.as_deref().and_then(|url| {
                        url.strip_prefix("https://")
                            .or_else(|| url.strip_prefix("http://"))
                    })
                })
                .unwrap_or(&space.address);
            println!(
                "{:<40} {:<24} {:<30} {:<24} {:<30} {:<9} {:<27}",
                space.id.to_string(),
                escape_text(&space.address),
                escape_text(domain),
                escape_text(&space.name),
                escape_text(&space.owner_email),
                escape_text(space.status.as_str()),
                deleted_at
            );
        } else {
            println!(
                "{:<40} {:<24} {:<24} {:<30} {:<9} {:<27}",
                space.id.to_string(),
                escape_text(&space.address),
                escape_text(&space.name),
                escape_text(&space.owner_email),
                escape_text(space.status.as_str()),
                deleted_at
            );
        }
    }
    Ok(())
}

async fn space(credential: HostCredential, command: SpaceCommand) -> Result<()> {
    match command {
        SpaceCommand::Import {
            file,
            named,
            owner,
            name,
            address,
        } => {
            let file = file
                .or(named)
                .context("an import needs an archive file: --file <path> or one positional path")?;
            import_space(
                &credential,
                &file,
                &owner,
                name.as_deref(),
                address.as_deref(),
            )
            .await
        }
        SpaceCommand::Restore { space } => {
            let id = space_target(&credential, &space).await?;
            host::restore_deleted_space(&credential, &id).await?;
            println!(
                "Restored Space {id}. Old credentials remain invalid; open it normally to enter."
            );
            Ok(())
        }
        SpaceCommand::Disable { space } => change_space_state(&credential, &space, true).await,
        SpaceCommand::Resume { space } => change_space_state(&credential, &space, false).await,
        SpaceCommand::Domain { command } => space_domain(&credential, command).await,
    }
}

async fn space_domain(credential: &HostCredential, command: SpaceDomainCommand) -> Result<()> {
    match command {
        SpaceDomainCommand::Set { space, host, yes } => {
            let id = space_target(credential, &space).await?;
            let action = format!(
                "set custom domain of Space {} to {} (the old address will stop serving)",
                escape_text(&space),
                escape_text(&host)
            );
            confirm_destructive(yes, &action)?;
            let updated = host::set_space_custom_domain(credential, &id, Some(&host)).await?;
            println!(
                "Updated Space {} ({}) to {}.",
                escape_text(&updated.address),
                updated.id,
                escape_text(updated.custom_host.as_deref().unwrap_or(&host))
            );
            Ok(())
        }
        SpaceDomainCommand::Clear { space, yes } => {
            let id = space_target(credential, &space).await?;
            let action = format!(
                "clear the custom domain of Space {} and return it to its built-in subdomain",
                escape_text(&space)
            );
            confirm_destructive(yes, &action)?;
            let updated = host::set_space_custom_domain(credential, &id, None).await?;
            println!(
                "Cleared custom domain on Space {} ({}).",
                escape_text(&updated.address),
                updated.id
            );
            Ok(())
        }
    }
}

async fn change_space_state(
    credential: &HostCredential,
    target: &str,
    disabled: bool,
) -> Result<()> {
    let id = space_target(credential, target).await?;
    let space = host::set_space_disabled(credential, &id, disabled).await?;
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

/// Imports one export archive as a new Space owned by `--owner`.
async fn import_space(
    credential: &HostCredential,
    file: &Path,
    owner: &str,
    name: Option<&str>,
    address: Option<&str>,
) -> Result<()> {
    let owner_id = owner_account_id(credential, owner).await?;
    let imported = host::admin_import_space(credential, file, &owner_id, name, address)
        .await
        .map_err(import_refusal)?;
    println!(
        "Imported Space {} ({}).",
        escape_text(&imported.name),
        imported.space_id
    );
    println!("Address: {}.", escape_text(&imported.address));
    Ok(())
}

/// Resolves `--owner` to one deployment Account id by id, username, or email.
async fn owner_account_id(credential: &HostCredential, target: &str) -> Result<String> {
    let target = target.trim();
    if target.is_empty() {
        bail!("--owner names a deployment Account id or email");
    }
    let accounts = host::admin_accounts(credential).await?;
    select_owner_account(&accounts, target)
}

/// Picks the one deployment Account `target` names, or refuses clearly.
fn select_owner_account(accounts: &[host::AdminAccountView], target: &str) -> Result<String> {
    if let Ok(id) = target.parse::<Id>()
        && let Some(account) = accounts.iter().find(|account| account.account.id == id)
    {
        return Ok(account.account.id.to_string());
    }
    let matches: Vec<_> = accounts
        .iter()
        .filter(|account| {
            host::identifier(&account.account).eq_ignore_ascii_case(target)
                || account
                    .account
                    .email
                    .as_deref()
                    .is_some_and(|email| email.eq_ignore_ascii_case(target))
                || account
                    .account
                    .username
                    .as_deref()
                    .is_some_and(|username| username.eq_ignore_ascii_case(target))
        })
        .collect();
    match matches.as_slice() {
        [account] => Ok(account.account.id.to_string()),
        [] => bail!("no deployment Account matches {target}; pass an Account id or email"),
        _ => bail!("more than one deployment Account matches {target}; pass the Account id"),
    }
}

/// Adds the likely cause to a refused Space import.
fn import_refusal(error: anyhow::Error) -> anyhow::Error {
    let Some(refusal) = error.downcast_ref::<host::HostRefusal>() else {
        return error;
    };
    match refusal.status() {
        reqwest::StatusCode::BAD_REQUEST => error.context(
            "check that --owner names an active deployment Account, --name and --address are valid, and the archive is a complete `neha-space-export/1` export",
        ),
        reqwest::StatusCode::UNAUTHORIZED => error.context(
            "the saved deployment session is no longer valid; run `neha login --url <root>` again",
        ),
        reqwest::StatusCode::FORBIDDEN => error.context(
            "importing a Space needs an Operator Account, and the request must come from the deployment's own origin",
        ),
        reqwest::StatusCode::NOT_FOUND => {
            error.context("the deployment or the owner Account was not found; check --owner")
        }
        reqwest::StatusCode::CONFLICT => error.context(
            "that Space address is already in use, or this deployment hosts only one Space; pass a different --address or import into a multi-Space deployment",
        ),
        reqwest::StatusCode::PAYLOAD_TOO_LARGE => {
            error.context("the archive is larger than this deployment accepts")
        }
        reqwest::StatusCode::INTERNAL_SERVER_ERROR => error.context(
            "the deployment could not finish the import; check its Space list before retrying",
        ),
        _ => error,
    }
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

async fn address(credential: HostCredential, command: AddressCommand) -> Result<()> {
    let AddressCommand::Release { address } = command;
    host::release_sealed_address(&credential, &address).await?;
    println!(
        "Released address {}. A retained deleted Space still holds it until purge; only then may a new Space use it.",
        escape_text(&address)
    );
    Ok(())
}

async fn invite(credential: HostCredential, quota: u32) -> Result<()> {
    let (url, invitation) = host::invite(&credential, quota).await?;
    println!("Invitation: {url}");
    println!("Quota: {}", invitation.quota);
    println!("The link grants one deployment Account its quota and is shown only once.");
    Ok(())
}

async fn invitations(credential: HostCredential, json_out: bool) -> Result<()> {
    let invitations = host::invitations(&credential).await?;
    if json_out {
        println!("{}", serde_json::to_string_pretty(&invitations)?);
        return Ok(());
    }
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

async fn revoke(credential: HostCredential, id: &str) -> Result<()> {
    let id: Id = id
        .parse()
        .context("an invitation identifier looks like an Id")?;
    host::revoke(&credential, &id.to_string()).await?;
    println!("Revoked Account invitation {id}.");
    Ok(())
}

pub(super) async fn accept(link_or_token: &str) -> Result<()> {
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

async fn operator_mail(credential: HostCredential, command: OperatorMailCommand) -> Result<()> {
    let OperatorMailCommand::Test { to, json } = command;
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
    ensure_operator(&credential.account)?;
    Ok(credential)
}

/// Refuses a non-Operator Account before any Operator route is called.
fn ensure_operator(account: &host::HostAccount) -> Result<()> {
    if !account.is_operator {
        bail!("only an Operator can manage Accounts, Spaces, and Account invitations");
    }
    Ok(())
}

async fn operator_provider(
    credential: HostCredential,
    command: OperatorProviderCommand,
) -> Result<()> {
    match command {
        OperatorProviderCommand::List { json: json_out } => {
            let body = host::admin_providers(&credential).await?;
            if json_out {
                println!("{}", serde_json::to_string_pretty(&body)?);
                return Ok(());
            }
            let providers = &body.providers;
            if providers.is_empty() {
                println!("No Deployment hosted Providers.");
                return Ok(());
            }
            println!(
                "{:<38} {:<20} {:<18} {:<8} {:<10} BASE URL",
                "ID", "NAME", "PROTOCOL", "STATE", "PUBLISHED"
            );
            for p in providers {
                println!(
                    "{:<38} {:<20} {:<18} {:<8} {:<10} {}",
                    p.id,
                    escape_text(&p.name),
                    p.protocol,
                    if p.enabled { "enabled" } else { "disabled" },
                    format!("{}/{}", p.published_count, p.model_count),
                    escape_text(&p.base_url),
                );
            }
        }
        OperatorProviderCommand::Preview {
            vendor,
            base_url,
            protocol,
            api_key_stdin,
            api_key_file,
            json: json_out,
        } => {
            let api_key = if api_key_stdin || api_key_file.is_some() {
                Some(read_provider_key(api_key_stdin, api_key_file.as_deref())?)
            } else {
                std::env::var("NEHA_PROVIDER_KEY")
                    .ok()
                    .map(|k| k.trim().to_owned())
                    .filter(|k| !k.is_empty())
            };
            let body = host::admin_preview_provider(
                &credential,
                &json!({
                    "vendor": vendor,
                    "base_url": base_url,
                    "protocol": protocol,
                    "api_key": api_key,
                }),
            )
            .await?;
            if json_out {
                println!("{}", serde_json::to_string_pretty(&body)?);
                return Ok(());
            }
            if body.models.is_empty() {
                println!("Endpoint returned no Models.");
                return Ok(());
            }
            println!("{:<32} {:<10} {:<10} TOOLS", "MODEL", "CONTEXT", "OUTPUT");
            for m in &body.models {
                println!(
                    "{:<32} {:<10} {:<10} {}",
                    escape_text(&m.name),
                    m.context_limit
                        .map_or_else(|| "-".to_owned(), |v| v.to_string()),
                    m.max_output
                        .map_or_else(|| "-".to_owned(), |v| v.to_string()),
                    if m.tools { "yes" } else { "no" },
                );
            }
        }
        OperatorProviderCommand::Connect {
            vendor,
            name,
            base_url,
            protocol,
            selected_models,
            publish,
            publish_all_priced,
        } => {
            let api_key = provider_key()?;
            let payload = json!({
                "name": name,
                "vendor": vendor,
                "base_url": base_url,
                "protocol": protocol,
                "api_key": api_key,
                "selected_models": (!selected_models.is_empty()).then_some(selected_models),
                "publish_models": publish,
                "publish_all_priced": publish_all_priced,
            });
            let body = host::admin_add_provider(&credential, &payload).await?;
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
            metadata_vendor,
            context_limit,
            max_output,
            models,
            discover,
            publish_all_priced,
        } => {
            let api_key = provider_key()?;
            let declarations: Vec<Value> = models.into_iter().map(|m| json!({"name": m})).collect();
            let body = host::admin_add_provider(
                &credential,
                &json!({
                    "name": name,
                    "base_url": base_url,
                    "protocol": protocol,
                    "metadata_vendor": metadata_vendor,
                    "default_context_limit": context_limit,
                    "default_max_output": max_output,
                    "api_key": api_key,
                    "discover": discover,
                    "models": declarations,
                    "publish_all_priced": publish_all_priced,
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
        OperatorProviderCommand::Edit {
            id,
            name,
            base_url,
            protocol,
            metadata_vendor,
            rotate_key,
            api_key_stdin,
            api_key_file,
            enabled,
            json: json_out,
        } => {
            let api_key = if rotate_key || api_key_stdin || api_key_file.is_some() {
                Some(read_provider_key(api_key_stdin, api_key_file.as_deref())?)
            } else {
                None
            };
            let mut patch = serde_json::Map::new();
            if let Some(name) = name {
                patch.insert("name".to_owned(), json!(name));
            }
            if let Some(base_url) = base_url {
                patch.insert("base_url".to_owned(), json!(base_url));
            }
            if let Some(protocol) = protocol {
                patch.insert("protocol".to_owned(), json!(protocol));
            }
            if let Some(vendor) = metadata_vendor {
                let value = if vendor.trim().is_empty() {
                    Value::Null
                } else {
                    json!(vendor.trim())
                };
                patch.insert("metadata_vendor".to_owned(), value);
            }
            if let Some(api_key) = api_key {
                patch.insert("api_key".to_owned(), json!(api_key));
            }
            if let Some(enabled) = enabled {
                patch.insert("enabled".to_owned(), json!(enabled));
            }
            if patch.is_empty() {
                bail!(
                    "specify at least one of --name, --base-url, --protocol, --metadata-vendor, --rotate-key, --api-key-stdin, --api-key-file, or --enabled"
                );
            }
            let updated =
                host::admin_update_provider(&credential, &id.to_string(), &Value::Object(patch))
                    .await?;
            if json_out {
                println!("{}", serde_json::to_string_pretty(&updated)?);
                return Ok(());
            }
            println!(
                "Updated Deployment Provider {} ({}, {}).",
                updated.provider.id,
                escape_text(&updated.provider.name),
                if updated.provider.enabled {
                    "enabled"
                } else {
                    "disabled"
                }
            );
        }
        OperatorProviderCommand::Refresh { id, json: json_out } => {
            let refreshed = host::admin_refresh_provider(&credential, &id.to_string()).await?;
            if json_out {
                println!("{}", serde_json::to_string_pretty(&refreshed)?);
                return Ok(());
            }
            println!(
                "Refreshed Deployment Provider {} ({}): added {} new model(s) ({} total).",
                refreshed.provider.id,
                escape_text(&refreshed.provider.name),
                refreshed.added_count,
                refreshed.provider.model_count,
            );
        }
        OperatorProviderCommand::Test { id, json: json_out } => {
            let tested = host::admin_test_provider(&credential, &id.to_string()).await?;
            if json_out {
                println!("{}", serde_json::to_string_pretty(&tested)?);
                if !tested.ok {
                    bail!(
                        "Deployment Provider test failed: {}",
                        tested.error.as_deref().unwrap_or("unknown error")
                    );
                }
                return Ok(());
            }
            if tested.ok {
                println!(
                    "Deployment Provider {id} is reachable ({} model(s) listed).",
                    tested.model_count
                );
            } else {
                bail!(
                    "Deployment Provider {id} test failed: {}",
                    tested.error.as_deref().unwrap_or("unknown error")
                );
            }
        }
        OperatorProviderCommand::Enable { id } => {
            let updated = host::admin_update_provider(
                &credential,
                &id.to_string(),
                &json!({ "enabled": true }),
            )
            .await?;
            println!(
                "Enabled Deployment Provider {} ({}).",
                updated.provider.id,
                escape_text(&updated.provider.name)
            );
        }
        OperatorProviderCommand::Disable { id } => {
            let updated = host::admin_update_provider(
                &credential,
                &id.to_string(),
                &json!({ "enabled": false }),
            )
            .await?;
            println!(
                "Disabled Deployment Provider {} ({}).",
                updated.provider.id,
                escape_text(&updated.provider.name)
            );
        }
        OperatorProviderCommand::Remove { id, yes } => {
            confirm_destructive(yes, &format!("Remove Deployment Provider {id}?"))?;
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

/// Resolves the Operator's web-search price flags to stored milli-credits
/// (= micro-USD under `1,000 credits = 1,000,000 micro-USD`) per 1,000 searches.
fn resolve_web_search_price(
    price_per_1k: Option<&str>,
    price_per_1k_usd: Option<&str>,
    free: bool,
) -> Result<Option<u64>, String> {
    if free {
        Ok(Some(0))
    } else if let Some(raw) = price_per_1k {
        parse_credits_to_milli(raw).map(Some)
    } else if let Some(raw) = price_per_1k_usd {
        parse_usd_to_micro_usd(raw).map(Some)
    } else {
        Ok(None)
    }
}

fn update_web_search_config(
    current: &neha::surface::WebSearchConfigView,
    mode: Option<OperatorWebSearchMode>,
    provider: Option<OperatorWebSearchProvider>,
    base_url: Option<String>,
    price_per_1k_micro_usd: Option<u64>,
) -> StoredWebSearchConfig {
    let mut config = StoredWebSearchConfig {
        mode: current.mode,
        provider: current.provider,
        base_url: current.base_url.clone(),
        price_per_1k_micro_usd: current.price_per_1k_micro_usd,
    };
    if let Some(mode) = mode {
        config.mode = mode.wire();
    }
    if let Some(provider) = provider {
        let provider = provider.wire();
        if provider != config.provider && provider != WebSearchProviderKind::Searxng {
            config.base_url = None;
        }
        config.provider = provider;
    }
    if let Some(base_url) = base_url {
        config.base_url = Some(base_url);
    }
    if let Some(price) = price_per_1k_micro_usd {
        config.price_per_1k_micro_usd = Some(price);
    }
    if config.provider == WebSearchProviderKind::Auto {
        config.base_url = None;
        config.price_per_1k_micro_usd = None;
    }
    config
}

fn print_web_search_view(view: &neha::surface::WebSearchConfigView, json_out: bool) -> Result<()> {
    if json_out {
        println!("{}", serde_json::to_string_pretty(view)?);
        return Ok(());
    }
    let mode = match view.mode {
        WebSearchMode::Auto => "auto",
        WebSearchMode::PreferNative => "prefer-native",
        WebSearchMode::Off => "off",
    };
    let provider = match view.provider {
        WebSearchProviderKind::Auto => "automatic",
        WebSearchProviderKind::DeepSeek => "DeepSeek Search",
        WebSearchProviderKind::Tavily => "Tavily",
        WebSearchProviderKind::Brave => "Brave Search",
        WebSearchProviderKind::Searxng => "SearXNG",
    };
    println!("Mode: {mode}");
    println!("Provider: {provider}");
    println!(
        "Base URL: {}",
        view.base_url
            .as_deref()
            .map_or_else(|| "-".to_owned(), escape_text)
    );
    println!(
        "API key: {}",
        if view.has_api_key {
            "stored"
        } else {
            "not stored"
        }
    );
    println!(
        "Price per 1,000 searches: {}",
        view.price_per_1k_micro_usd.map_or_else(
            || "automatic".to_owned(),
            |price| {
                if price == 0 {
                    "Free".to_owned()
                } else if price == neha::usage::MILLI_CREDITS_PER_CREDIT {
                    "1 credit".to_owned()
                } else {
                    format!("{} credits", format_credits_rate(price))
                }
            },
        )
    );
    Ok(())
}

async fn operator_web_search(
    credential: HostCredential,
    command: OperatorWebSearchCommand,
) -> Result<()> {
    match command {
        OperatorWebSearchCommand::Show { json } => {
            print_web_search_view(&host::admin_web_search(&credential).await?, json)
        }
        OperatorWebSearchCommand::Set {
            mode,
            provider,
            base_url,
            price_per_1k,
            price_per_1k_usd,
            free,
            json,
        } => {
            if mode.is_none()
                && provider.is_none()
                && base_url.is_none()
                && price_per_1k.is_none()
                && price_per_1k_usd.is_none()
                && !free
            {
                bail!(
                    "specify at least one of --mode, --provider, --base-url, --price-per-1k, or --free"
                );
            }
            let price = resolve_web_search_price(
                price_per_1k.as_deref(),
                price_per_1k_usd.as_deref(),
                free,
            )
            .map_err(anyhow::Error::msg)?;
            let explicit_base_url = base_url.is_some();
            let explicit_price = price.is_some();
            let current = host::admin_web_search(&credential).await?;
            let config = update_web_search_config(&current, mode, provider, base_url, price);
            if config.provider == WebSearchProviderKind::Auto
                && (explicit_base_url || explicit_price)
            {
                bail!("automatic Deployment web search cannot set a base URL or price");
            }
            let update = host::AdminWebSearchUpdate { config };
            let view = host::admin_update_web_search(&credential, &update).await?;
            print_web_search_view(&view, json)
        }
        OperatorWebSearchCommand::SetKey {
            api_key_stdin,
            api_key_file,
            json,
        } => {
            let api_key = read_secret(
                "Deployment web-search API key",
                "NEHA_WEB_SEARCH_KEY",
                api_key_stdin,
                api_key_file.as_deref(),
            )?;
            let request = host::AdminWebSearchKeyRequest { api_key };
            let view = host::admin_set_web_search_key(&credential, &request).await?;
            print_web_search_view(&view, json)
        }
        OperatorWebSearchCommand::ClearKey { json } => {
            let view = host::admin_clear_web_search_key(&credential).await?;
            print_web_search_view(&view, json)
        }
        OperatorWebSearchCommand::Test { json } => {
            let result = host::admin_test_web_search(&credential).await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&result)?);
                if !result.ok {
                    bail!(
                        "Deployment web-search test failed: {}",
                        escape_text(result.error.as_deref().unwrap_or("unknown error"))
                    );
                }
            } else if result.ok {
                println!(
                    "{} is reachable ({} result(s)).",
                    escape_text(&result.provider_name),
                    result.result_count
                );
            } else {
                bail!(
                    "Deployment web-search test failed: {}",
                    escape_text(result.error.as_deref().unwrap_or("unknown error"))
                );
            }
            Ok(())
        }
    }
}

async fn operator_model(credential: HostCredential, command: OperatorModelCommand) -> Result<()> {
    match command {
        OperatorModelCommand::List { json: json_out } => {
            let body = host::admin_models(&credential).await?;
            if json_out {
                println!("{}", serde_json::to_string_pretty(&body)?);
                return Ok(());
            }
            let models = &body.models;
            if models.is_empty() {
                println!("No Deployment hosted Models.");
                return Ok(());
            }
            println!(
                "{:<38} {:<16} {:<26} {:<10} {:<18} DEFAULT",
                "ID", "PROVIDER", "MODEL", "STATE", "PRICE (CREDITS/1M)"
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
                                format_credits_rate(p.input),
                                format_credits_rate(p.output)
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
                let input = parse_credits_to_milli(
                    input_price
                        .as_deref()
                        .context("provide --input-price and --output-price, or --free")?,
                )
                .map_err(|e| anyhow::anyhow!("invalid --input-price: {e}"))?;
                let output = parse_credits_to_milli(
                    output_price
                        .as_deref()
                        .context("provide --input-price and --output-price, or --free")?,
                )
                .map_err(|e| anyhow::anyhow!("invalid --output-price: {e}"))?;
                let cache_read = cache_read_price
                    .as_deref()
                    .map(|raw| {
                        parse_credits_to_milli(raw)
                            .map_err(|e| anyhow::anyhow!("invalid --cache-read-price: {e}"))
                    })
                    .transpose()?;
                let cache_write = cache_write_price
                    .as_deref()
                    .map(|raw| {
                        parse_credits_to_milli(raw)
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
                    audio_input_per_minute: None,
                    tts_per_million_chars: None,
                    web_search_per_1k: None,
                    realtime: None,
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
        OperatorModelCommand::Add {
            provider,
            name,
            display_name,
            free,
            publish,
        } => {
            let pricing = free.then_some(ModelPricing {
                input: 0,
                output: 0,
                cache_read: None,
                cache_write: None,
                reasoning: None,
                context_over_200k: None,
                audio_input_per_minute: None,
                tts_per_million_chars: None,
                web_search_per_1k: None,
                realtime: None,
            });
            let added = host::admin_add_model(
                &credential,
                &provider.to_string(),
                &json!({
                    "name": name,
                    "display_name": display_name,
                    "pricing": pricing,
                    "published": publish,
                }),
            )
            .await?;
            println!(
                "Added Deployment Model {} ({}, {}).",
                added.model.id,
                escape_text(&added.model.name),
                if added.model.published {
                    "published"
                } else {
                    "draft"
                }
            );
        }
        OperatorModelCommand::Remove { model, yes } => {
            let id = resolve_operator_model(&credential, &model).await?;
            confirm_destructive(yes, &format!("Remove Deployment Model {model}?"))?;
            host::admin_delete_model(&credential, &id).await?;
            println!("Removed Deployment Model {id}.");
        }
    }
    Ok(())
}

async fn account_target(credential: &HostCredential, target: &str) -> Result<String> {
    let trimmed = target.trim();
    if trimmed.parse::<Id>().is_ok() {
        return Ok(trimmed.to_owned());
    }
    account_id(credential, trimmed).await
}

async fn operator_credit(credential: HostCredential, command: OperatorCreditCommand) -> Result<()> {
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
                "Account Credits  (hosted models: {}, default initial credits: {}, catalog scale: {} credits / $1)",
                if cfg.managed_models_paused {
                    "PAUSED"
                } else {
                    "active"
                },
                format_credits_with_unit(cfg.default_initial_credit_micro_usd),
                format_credits_rate(
                    cfg.catalog_credits_per_usd
                        .saturating_mul(neha::usage::MILLI_CREDITS_PER_CREDIT)
                )
            );
            println!(
                "  Total spent: {}  |  Active remaining exposure: {}",
                format_credits_with_unit(overview.total_spent_micro_usd),
                format_credits_remaining_with_unit(overview.active_remaining_exposure_micro_usd),
            );
            if !overview.accounts.is_empty() {
                println!();
                println!(
                    "{:<38} {:<26} {:<10} {:<12} {:<12} {:<12}",
                    "ACCOUNT ID", "IDENTIFIER", "STATUS", "GRANTED", "SPENT", "REMAINING"
                );
                for account in &overview.accounts {
                    let status = if account.suspended {
                        "suspended"
                    } else {
                        account.account_status.as_str()
                    };
                    let identifier = account
                        .email
                        .as_deref()
                        .or(account.username.as_deref())
                        .unwrap_or(&account.display_name);
                    println!(
                        "{:<38} {:<26} {:<10} {:<12} {:<12} {:<12}",
                        account.account_id,
                        escape_text(identifier),
                        status,
                        format_credits(account.granted_micro_usd),
                        format_credits(account.spent_micro_usd),
                        format_credits_remaining(account.remaining_micro_usd),
                    );
                }
            }
        }
        OperatorCreditCommand::Show { account, json } => {
            let id = account_target(&credential, &account).await?;
            let detail = host::admin_credit_detail(&credential, &id).await?;
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::to_value(&detail)?)?
                );
                return Ok(());
            }
            let row = &detail.account;
            let identifier = row
                .email
                .as_deref()
                .or(row.username.as_deref())
                .unwrap_or(&row.display_name);
            println!("Account {} ({})", escape_text(identifier), row.account_id);
            println!(
                "  Granted: {}  |  Spent: {}  |  Remaining: {}  |  Suspended: {}",
                format_credits_with_unit(row.granted_micro_usd),
                format_credits_with_unit(row.spent_micro_usd),
                format_credits_remaining_with_unit(row.remaining_micro_usd),
                row.suspended,
            );
            if !detail.grants.is_empty() {
                println!("\nLedger (credits):");
                for grant in &detail.grants {
                    println!("{}", credit_grant_row(grant));
                }
            }
        }
        OperatorCreditCommand::Grant {
            account,
            amount,
            note,
        } => {
            let milli = parse_credits_to_milli(&amount)
                .map_err(|e| anyhow::anyhow!("invalid amount: {e}"))?;
            let id = account_target(&credential, &account).await?;
            let body = host::admin_grant_credit(&credential, &id, milli, note.as_deref()).await?;
            let remaining = body
                .credit
                .granted_micro_usd
                .saturating_sub(body.credit.spent_micro_usd);
            println!(
                "Granted {} to Account {id}. Remaining balance: {}.",
                format_credits_with_unit(milli),
                format_credits_remaining_with_unit(remaining)
            );
        }
        OperatorCreditCommand::Revoke {
            account,
            amount,
            note,
        } => {
            let milli = parse_credits_to_milli(&amount)
                .map_err(|e| anyhow::anyhow!("invalid amount: {e}"))?;
            let id = account_target(&credential, &account).await?;
            let body = host::admin_revoke_credit(&credential, &id, milli, note.as_deref()).await?;
            let remaining = body
                .credit
                .granted_micro_usd
                .saturating_sub(body.credit.spent_micro_usd);
            println!(
                "Revoked {} from Account {id}. Remaining balance: {}.",
                format_credits_with_unit(milli),
                format_credits_remaining_with_unit(remaining)
            );
        }
        OperatorCreditCommand::Suspend { account } => {
            let id = account_target(&credential, &account).await?;
            host::admin_set_credit_suspended(&credential, &id, true).await?;
            println!("Suspended hosted access for Account {id}.");
        }
        OperatorCreditCommand::Resume { account } => {
            let id = account_target(&credential, &account).await?;
            host::admin_set_credit_suspended(&credential, &id, false).await?;
            println!("Resumed hosted access for Account {id}.");
        }
        OperatorCreditCommand::DefaultInitial { amount } => {
            let milli = parse_credits_to_milli(&amount)
                .map_err(|e| anyhow::anyhow!("invalid --amount: {e}"))?;
            host::admin_update_billing_config(
                &credential,
                &json!({"default_initial_credit_micro_usd": milli}),
            )
            .await?;
            println!(
                "Default one-time Account initial credits set to {}.",
                format_credits_with_unit(milli)
            );
        }
        OperatorCreditCommand::Scale {
            per_usd,
            resync_catalog,
            json: as_json,
        } => {
            let response = if per_usd.is_some() || resync_catalog {
                let mut patch = serde_json::Map::new();
                if let Some(raw) = per_usd {
                    let scale = parse_catalog_credits_per_usd(&raw)
                        .map_err(|e| anyhow::anyhow!("invalid --per-usd: {e}"))?;
                    patch.insert("catalog_credits_per_usd".to_owned(), json!(scale));
                }
                if resync_catalog {
                    patch.insert("resync_catalog_prices".to_owned(), json!(true));
                }
                host::admin_update_billing_config(&credential, &Value::Object(patch)).await?
            } else {
                host::admin_billing_config(&credential).await?
            };
            if as_json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::to_value(&response)?)?
                );
                return Ok(());
            }
            let scale = response.config.catalog_credits_per_usd;
            let source = if response.config.catalog_credits_per_usd_configured {
                "configured"
            } else {
                "default"
            };
            let one_usd = scale_micro_usd_to_milli_credits(1_000_000, scale);
            let sample_in = scale_micro_usd_to_milli_credits(3_000_000, scale);
            let sample_out = scale_micro_usd_to_milli_credits(15_000_000, scale);
            println!(
                "Catalog Credit scale: {} credits / $1 USD ({source})",
                format_credits_rate(one_usd)
            );
            println!(
                "  Example: $1 -> {}  |  $3 / $15 per 1M tokens -> {} / {} credits",
                format_credits_with_unit(one_usd),
                format_credits_rate(sample_in),
                format_credits_rate(sample_out),
            );
            if let Some(updated) = response.resynced_models {
                println!("  Updated {updated} catalog-matched Deployment Model(s).");
            }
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

async fn operator_compute(
    credential: HostCredential,
    command: OperatorComputeCommand,
) -> Result<()> {
    match command {
        OperatorComputeCommand::Show => {
            let multi_space =
                host::config(&credential.url).await?.ux_mode != neha::deployment::UxMode::Single;
            let overview = host::admin_credits(&credential).await?;
            print!("{}", hosted_compute_text(&overview, multi_space));
        }
        OperatorComputeCommand::Price { per_hour } => {
            let multi_space =
                host::config(&credential.url).await?.ux_mode != neha::deployment::UxMode::Single;
            let rate = if multi_space {
                parse_credits_to_milli(&per_hour)
                    .map_err(|error| anyhow::anyhow!("invalid --per-hour: {error}"))?
            } else {
                parse_usd_to_micro_usd(&per_hour)
                    .map_err(|error| anyhow::anyhow!("invalid --per-hour: {error}"))?
            };
            host::admin_update_billing_config(
                &credential,
                &json!({"hosted_compute_rate_micro_usd_per_hour": rate}),
            )
            .await?;
            if rate == 0 {
                if multi_space {
                    println!("Hosted Compute is Free (0 credits/hr).");
                } else {
                    println!("Hosted Compute is Free ($0/hr).");
                }
            } else if multi_space {
                println!(
                    "Hosted Compute hourly rate set to {}.",
                    format_compute_credits_price(rate)
                );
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
fn credit_grant_row(grant: &neha_host::HostAccountCreditGrant) -> String {
    format!(
        "  {}  {:<12}  {}",
        instant(grant.created_at),
        format_signed_credits(grant.amount_micro_usd),
        escape_text(grant.note.as_deref().unwrap_or("-"))
    )
}

/// Renders the Operator's Hosted Compute overview.
fn hosted_compute_text(overview: &AdminCreditsOverview, multi_space: bool) -> String {
    let config = &overview.config;
    let rate = config.hosted_compute_rate_micro_usd_per_hour;
    let paused = config.hosted_compute_paused;
    let (rate_text, spent_text) = if multi_space {
        (
            format_compute_credits_price(rate),
            format_credits_with_unit(overview.total_compute_spent_micro_usd),
        )
    } else {
        (
            format_compute_price(rate),
            neha::usage::format_micro_usd(overview.total_compute_spent_micro_usd),
        )
    };
    let mut out = format!(
        "Hosted Compute: {rate_text}\n  Paused:        {}\n  Total spent:   {spent_text}\n  Total runtime: {}\n",
        if paused { "yes" } else { "no" },
        format_duration(overview.total_compute_seconds),
    );
    if !overview.accounts.is_empty() {
        out.push_str(if multi_space {
            "\nBy Account (credits):\n"
        } else {
            "\nBy Account (USD):\n"
        });
        out.push_str(&format!(
            "  {:<38} {:<26} {:<10} {:<12}\n",
            "ACCOUNT ID", "IDENTIFIER", "RUNTIME", "COMPUTE"
        ));
        for account in &overview.accounts {
            let identifier = account
                .email
                .as_deref()
                .or(account.username.as_deref())
                .unwrap_or(&account.display_name);
            let amount = if multi_space {
                format_credits(account.compute_spent_micro_usd)
            } else {
                neha::usage::format_micro_usd(account.compute_spent_micro_usd)
            };
            out.push_str(&format!(
                "  {:<38} {:<26} {:<10} {:<12}\n",
                account.account_id,
                escape_text(identifier),
                format_duration(account.compute_seconds),
                amount,
            ));
        }
    }
    out
}

async fn operator_usage(
    credential: HostCredential,
    space: Option<String>,
    account: Option<String>,
    period: &str,
    kind: UsageKind,
    json: bool,
) -> Result<()> {
    let space_id = match space.as_deref() {
        Some(target) => Some(space_target(&credential, target).await?),
        None => None,
    };
    let account_id = match account.as_deref() {
        Some(target) => Some(account_target(&credential, target).await?),
        None => None,
    };
    let summary = host::admin_usage(
        &credential,
        period,
        space_id.as_deref(),
        account_id.as_deref(),
        kind.as_query(),
    )
    .await?;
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
        "Deployment Hosted Usage ({period})\n  Total spent:               {}\n",
        format_credits_with_unit(total_cost)
    );
    // The split only earns its line once Hosted Compute contributes, matching
    // the Space and User reports.
    if show_compute && (compute_cost > 0 || compute_sessions > 0) {
        if show_models {
            out.push_str(&format!(
                "    Models {} · Computers {}\n",
                format_credits_with_unit(model_cost),
                format_credits_with_unit(compute_cost)
            ));
        } else {
            out.push_str(&format!(
                "    Computers {}\n",
                format_credits_with_unit(compute_cost)
            ));
        }
    }
    if show_compute && (compute_seconds > 0 || compute_sessions > 0) {
        out.push_str(&format!(
            "  Hosted Compute:            {}\n",
            compute_credits_usage_text(
                compute_seconds,
                compute_sessions,
                (compute_cost > 0).then_some(compute_cost),
            )
        ));
    }
    if show_models {
        out.push_str(&format!(
            "  Cache savings:             {}\n",
            format_credits_with_unit(summary.cache_savings_micro_usd)
        ));
        out.push_str(&format!("  Calls:                     {}\n", summary.calls));
    }
    out.push_str(&format!(
        "  Active remaining exposure: {}\n",
        format_credits_remaining_with_unit(summary.active_remaining_exposure_micro_usd)
    ));
    if !summary.by_account.is_empty() {
        out.push_str("\nBy Account (credits):\n");
        match kind {
            UsageKind::All => {
                out.push_str(&format!(
                    "  {:<24} {:<12} {:<12} {:<12} {:<12}\n",
                    "ACCOUNT", "MODELS", "COMPUTERS", "TOTAL", "REMAINING"
                ));
                for row in &summary.by_account {
                    let identifier = row
                        .email
                        .as_deref()
                        .or(row.username.as_deref())
                        .unwrap_or(&row.display_name);
                    let total = row.cost_micro_usd;
                    let computers = row.compute_cost_micro_usd;
                    let models = total.saturating_sub(computers);
                    out.push_str(&format!(
                        "  {:<24} {:<12} {:<12} {:<12} {:<12}\n",
                        escape_text(identifier),
                        format_credits(models),
                        format_credits(computers),
                        format_credits(total),
                        format_credits_remaining(row.remaining_micro_usd),
                    ));
                }
            }
            UsageKind::Model => {
                out.push_str(&format!(
                    "  {:<24} {:<8} {:<12} {:<12}\n",
                    "ACCOUNT", "CALLS", "SPENT", "REMAINING"
                ));
                for row in &summary.by_account {
                    let identifier = row
                        .email
                        .as_deref()
                        .or(row.username.as_deref())
                        .unwrap_or(&row.display_name);
                    out.push_str(&format!(
                        "  {:<24} {:<8} {:<12} {:<12}\n",
                        escape_text(identifier),
                        row.calls,
                        format_credits(row.cost_micro_usd),
                        format_credits_remaining(row.remaining_micro_usd),
                    ));
                }
            }
            UsageKind::Compute => {
                out.push_str(&format!(
                    "  {:<24} {:<10} {:<12} {:<12}\n",
                    "ACCOUNT", "RUNTIME", "COMPUTE", "REMAINING"
                ));
                for row in &summary.by_account {
                    let identifier = row
                        .email
                        .as_deref()
                        .or(row.username.as_deref())
                        .unwrap_or(&row.display_name);
                    out.push_str(&format!(
                        "  {:<24} {:<10} {:<12} {:<12}\n",
                        escape_text(identifier),
                        format_duration(row.compute_seconds),
                        format_credits(row.compute_cost_micro_usd),
                        format_credits_remaining(row.remaining_micro_usd),
                    ));
                }
            }
        }
    }
    if !summary.by_space.is_empty() {
        out.push_str("\nBy Space (credits):\n");
        match kind {
            UsageKind::All => {
                out.push_str(&format!(
                    "  {:<22} {:<16} {:<12} {:<12} {:<12}\n",
                    "SPACE", "ADDRESS", "MODELS", "COMPUTERS", "TOTAL"
                ));
                for row in &summary.by_space {
                    let total = row.cost_micro_usd;
                    let computers = row.compute_cost_micro_usd;
                    // `cost_micro_usd` is the per-Space total; Models is the
                    // remainder after its itemized Hosted Compute share.
                    let models = total.saturating_sub(computers);
                    out.push_str(&format!(
                        "  {:<22} {:<16} {:<12} {:<12} {:<12}\n",
                        escape_text(&row.space_name),
                        escape_text(&row.space_address),
                        format_credits(models),
                        format_credits(computers),
                        format_credits(total),
                    ));
                }
            }
            UsageKind::Model => {
                out.push_str(&format!(
                    "  {:<22} {:<16} {:<8} {:<12}\n",
                    "SPACE", "ADDRESS", "CALLS", "SPENT"
                ));
                for row in &summary.by_space {
                    out.push_str(&format!(
                        "  {:<22} {:<16} {:<8} {:<12}\n",
                        escape_text(&row.space_name),
                        escape_text(&row.space_address),
                        row.calls,
                        format_credits(row.cost_micro_usd),
                    ));
                }
            }
            UsageKind::Compute => {
                out.push_str(&format!(
                    "  {:<22} {:<16} {:<10} {:<12}\n",
                    "SPACE", "ADDRESS", "RUNTIME", "COMPUTE"
                ));
                for row in &summary.by_space {
                    out.push_str(&format!(
                        "  {:<22} {:<16} {:<10} {:<12}\n",
                        escape_text(&row.space_name),
                        escape_text(&row.space_address),
                        format_duration(row.compute_seconds),
                        format_credits(row.compute_cost_micro_usd),
                    ));
                }
            }
        }
    }
    if show_compute && !summary.by_computer.is_empty() {
        out.push_str("\nBy Computer (credits):\n");
        out.push_str(&format!(
            "  {:<38} {:<38} {:<8} {:<10} {:<12}\n",
            "SPACE ID", "COMPUTER ID", "SESSIONS", "RUNTIME", "CREDITS"
        ));
        for row in &summary.by_computer {
            out.push_str(&format!(
                "  {:<38} {:<38} {:<8} {:<10} {:<12}\n",
                row.space_id,
                row.computer_id,
                row.sessions,
                format_duration(row.seconds),
                format_credits(row.cost_micro_usd),
            ));
        }
    }
    if show_models && !summary.by_model.is_empty() {
        out.push_str("\nBy Model (credits):\n");
        out.push_str(&format!(
            "  {:<18} {:<26} {:<8} {:<12}\n",
            "PROVIDER", "MODEL", "CALLS", "CREDITS"
        ));
        for row in &summary.by_model {
            out.push_str(&format!(
                "  {:<18} {:<26} {:<8} {:<12}\n",
                escape_text(&row.provider_name),
                escape_text(&row.model_name),
                row.calls,
                format_credits(row.cost_micro_usd),
            ));
        }
    }
    out
}

async fn operator_admission(
    credential: HostCredential,
    mode: Option<String>,
    default_space_quota: Option<u32>,
    raw_json: bool,
) -> Result<()> {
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

/// Parses an explicit `true` or `false` command-line value.
fn parse_bool_flag(raw: &str) -> Result<bool, String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "true" => Ok(true),
        "false" => Ok(false),
        _ => Err(format!("expected `true` or `false`, got {raw:?}")),
    }
}

/// The `operator plugins set` flags, ready to apply to an effective settings
/// value.
#[derive(Default)]
struct PluginSettingsUpdate {
    builtin_index: Option<bool>,
    hide_builtins: Vec<String>,
    show_builtins: Vec<String>,
    add_indexes: Vec<String>,
    trusted: bool,
    label: Option<String>,
    remove_indexes: Vec<String>,
    trust_indexes: Vec<String>,
    untrust_indexes: Vec<String>,
    add_sources: Vec<String>,
    remove_sources: Vec<String>,
    public_directory: Option<PublicDirectoryFlag>,
    public_directory_url: Option<String>,
    allow_custom_mcp_urls: Option<bool>,
}

impl From<OperatorPluginSetFlags> for PluginSettingsUpdate {
    fn from(flags: OperatorPluginSetFlags) -> Self {
        Self {
            builtin_index: flags.builtin_index,
            hide_builtins: flags.hide_builtins,
            show_builtins: flags.show_builtins,
            add_indexes: flags.add_indexes,
            trusted: flags.trusted,
            label: flags.label,
            remove_indexes: flags.remove_indexes,
            trust_indexes: flags.trust_indexes,
            untrust_indexes: flags.untrust_indexes,
            add_sources: flags.add_sources,
            remove_sources: flags.remove_sources,
            public_directory: flags.public_directory,
            public_directory_url: flags.public_directory_url,
            allow_custom_mcp_urls: flags.allow_custom_mcp_urls,
        }
    }
}

/// The comparison key of one configured plugin index URL, or `None` when the
/// text is not an index base.
///
/// The Deployment stores index bases through this parser, so matching by its
/// key accepts a trailing slash or `/index.json` spelling and never treats two
/// spellings of one index as two indexes.
fn plugin_index_key(raw: &str) -> Option<String> {
    neha::config::parse_base(raw)
        .ok()
        .map(|base| neha::config::base_key(&base))
}

/// Whether two plugin index URLs name the same index.
fn same_index_url(left: &str, right: &str) -> bool {
    match (plugin_index_key(left), plugin_index_key(right)) {
        (Some(left), Some(right)) => left == right,
        _ => left.trim().trim_end_matches('/') == right.trim().trim_end_matches('/'),
    }
}

/// Applies one `plugins set` invocation to the effective settings. Only the
/// flags that were passed change a value; the result is the full settings
/// body the Deployment PATCHes.
fn apply_plugin_settings_update(
    effective: &AdminPluginSettings,
    update: PluginSettingsUpdate,
) -> Result<AdminPluginSettings> {
    let mut settings = effective.clone();
    if let Some(builtin_index) = update.builtin_index {
        settings.builtin_index = builtin_index;
    }
    for raw in update.show_builtins {
        let name = raw.trim();
        if !name.is_empty() {
            settings.hidden_builtins.retain(|hidden| hidden != name);
        }
    }
    for raw in update.hide_builtins {
        let name = raw.trim();
        if !name.is_empty() && !settings.hidden_builtins.iter().any(|hidden| hidden == name) {
            settings.hidden_builtins.push(name.to_owned());
        }
    }
    for raw in &update.remove_indexes {
        let url = raw.trim();
        if !settings
            .indexes
            .iter()
            .any(|index| same_index_url(&index.base, url))
        {
            bail!("no configured plugin index matches {url:?}");
        }
    }
    if !update.remove_indexes.is_empty() {
        settings.indexes.retain(|index| {
            !update
                .remove_indexes
                .iter()
                .any(|raw| same_index_url(&index.base, raw))
        });
    }
    // A supplied label is an explicit set or clear; an omitted label keeps
    // the stored one.
    let label = update.label.map(|label| label.trim().to_owned());
    for raw in update.add_indexes {
        let url = raw.trim();
        if url.is_empty() {
            bail!("a plugin index URL is not empty");
        }
        let base = neha::config::parse_base(url)
            .map_err(|reason| anyhow::anyhow!("plugin index URL {url:?} {reason}"))?;
        if let Some(index) = settings
            .indexes
            .iter_mut()
            .find(|index| same_index_url(&index.base, url))
        {
            if update.trusted {
                index.trusted = true;
            }
            if let Some(label) = &label {
                index.label = (!label.is_empty()).then(|| label.clone());
            }
        } else {
            settings.indexes.push(AdminPluginIndex {
                base,
                label: label.clone().filter(|label| !label.is_empty()),
                trusted: update.trusted,
            });
        }
    }
    for raw in update.trust_indexes {
        let url = raw.trim();
        let index = settings
            .indexes
            .iter_mut()
            .find(|index| same_index_url(&index.base, url))
            .with_context(|| format!("no configured plugin index matches {url:?}"))?;
        index.trusted = true;
    }
    for raw in update.untrust_indexes {
        let url = raw.trim();
        let index = settings
            .indexes
            .iter_mut()
            .find(|index| same_index_url(&index.base, url))
            .with_context(|| format!("no configured plugin index matches {url:?}"))?;
        index.trusted = false;
    }
    for raw in update.add_sources {
        let source = raw.trim();
        if source.is_empty() {
            bail!("a source prefix is not empty");
        }
        if !settings.sources.iter().any(|existing| existing == source) {
            settings.sources.push(source.to_owned());
        }
    }
    for raw in update.remove_sources {
        let source = raw.trim();
        settings.sources.retain(|existing| existing != source);
    }
    if let Some(directory) = update.public_directory {
        settings.public_directory_kind = directory.wire().map(str::to_owned);
        // Turning public discovery off drops a custom base URL unless this
        // command explicitly supplies a new one: a URL without a kind is not
        // a valid Deployment setting.
        if directory == PublicDirectoryFlag::Off && update.public_directory_url.is_none() {
            settings.public_directory_url = None;
        }
    }
    if let Some(url) = update.public_directory_url {
        let url = url.trim();
        settings.public_directory_url = if url.is_empty() {
            None
        } else {
            Some(
                neha::config::parse_base(url)
                    .map_err(|reason| anyhow::anyhow!("public directory URL {url:?} {reason}"))?,
            )
        };
    }
    if let Some(allow) = update.allow_custom_mcp_urls {
        settings.allow_custom_mcp_urls = allow;
    }
    Ok(settings)
}

/// Renders where the effective plugin catalog settings came from.
fn plugin_source_label(source: &str) -> &'static str {
    if source == "console" {
        "Console override"
    } else {
        "deployment config"
    }
}

/// Renders one plugin catalog view as lines.
fn plugin_settings_lines(view: &AdminPluginSettingsView) -> Vec<String> {
    let settings = &view.effective;
    let mut lines = vec![format!(
        "Plugin catalog (source: {})",
        plugin_source_label(&view.source)
    )];
    lines.push(format!(
        "  builtin catalog: {}",
        if settings.builtin_index {
            "enabled"
        } else {
            "disabled"
        }
    ));
    if view.builtins.is_empty() {
        lines.push("  built-ins: none".to_owned());
    } else {
        let builtins = view
            .builtins
            .iter()
            .map(|builtin| {
                let hidden = settings
                    .hidden_builtins
                    .iter()
                    .any(|name| name == &builtin.name);
                format!(
                    "{} ({})",
                    escape_text(&builtin.name),
                    if hidden { "hidden" } else { "visible" }
                )
            })
            .collect::<Vec<_>>()
            .join(", ");
        lines.push(format!("  built-ins: {builtins}"));
    }
    if settings.hidden_builtins.is_empty() {
        lines.push("  hidden built-ins: none".to_owned());
    } else {
        let hidden = settings
            .hidden_builtins
            .iter()
            .map(|name| escape_text(name))
            .collect::<Vec<_>>()
            .join(", ");
        lines.push(format!("  hidden built-ins: {hidden}"));
    }
    if settings.indexes.is_empty() {
        lines.push("  indexes: none".to_owned());
    } else {
        lines.push("  indexes:".to_owned());
        for index in &settings.indexes {
            let label = index
                .label
                .as_deref()
                .map(escape_text)
                .unwrap_or_else(|| "-".to_owned());
            lines.push(format!(
                "    {} (label: {label}, trusted: {})",
                escape_text(&index.base),
                if index.trusted { "yes" } else { "no" }
            ));
        }
    }
    if settings.sources.is_empty() {
        lines.push("  sources: none".to_owned());
    } else {
        let sources = settings
            .sources
            .iter()
            .map(|source| escape_text(source))
            .collect::<Vec<_>>()
            .join(", ");
        lines.push(format!("  sources: {sources}"));
    }
    let public_directory = match settings.public_directory_kind.as_deref() {
        Some("integrations_sh") => "integrations.sh",
        Some("mcp_registry") => "mcp registry",
        Some(other) => other,
        None => "off",
    };
    lines.push(format!("  public directory: {public_directory}"));
    lines.push(format!(
        "  public directory URL: {}",
        settings
            .public_directory_url
            .as_deref()
            .map_or_else(|| "default".to_owned(), escape_text)
    ));
    lines.push(format!(
        "  allow custom MCP URLs: {}",
        if settings.allow_custom_mcp_urls {
            "yes"
        } else {
            "no"
        }
    ));
    lines
}

/// Prints one plugin catalog view as text lines or raw JSON.
fn print_plugin_settings(view: &AdminPluginSettingsView, json: bool) -> Result<()> {
    if json {
        println!("{}", serde_json::to_string_pretty(view)?);
    } else {
        for line in plugin_settings_lines(view) {
            println!("{line}");
        }
    }
    Ok(())
}

async fn operator_plugins(
    credential: HostCredential,
    command: OperatorPluginsCommand,
) -> Result<()> {
    match command {
        OperatorPluginsCommand::Show { json } => {
            let view = host::admin_plugin_settings(&credential).await?;
            print_plugin_settings(&view, json)?;
        }
        OperatorPluginsCommand::Set { flags, json } => {
            let view = host::admin_plugin_settings(&credential).await?;
            let settings =
                apply_plugin_settings_update(&view.effective, PluginSettingsUpdate::from(*flags))?;
            let updated = host::admin_update_plugin_settings(&credential, &settings).await?;
            print_plugin_settings(&updated, json)?;
        }
        OperatorPluginsCommand::Reset { json } => {
            let view = host::admin_reset_plugin_settings(&credential).await?;
            print_plugin_settings(&view, json)?;
        }
    }
    Ok(())
}

/// Normalizes one MCP server URL for matching a configured OAuth client:
/// scheme and host compare case-insensitively, default ports drop, and a
/// trailing slash does not matter.
fn normalized_client_url(url: &str) -> String {
    let trimmed = url.trim();
    neha::config::normalize_oauth_client_url(trimmed)
        .unwrap_or_else(|| trimmed.trim_end_matches('/').to_owned())
}

/// Finds the existing OAuth client one `oauth-client set` updates, matching an
/// explicit id or the normalized MCP server URL.
fn find_oauth_client<'a>(
    clients: &'a [AdminMcpOAuthClientView],
    id: Option<&str>,
    url: &str,
) -> Result<Option<&'a AdminMcpOAuthClientView>> {
    if let Some(id) = id.map(str::trim).filter(|id| !id.is_empty()) {
        return clients
            .iter()
            .find(|client| client.id == id)
            .map(Some)
            .ok_or_else(|| anyhow::anyhow!("no Deployment OAuth client has id {id:?}"));
    }
    let target = normalized_client_url(url);
    Ok(clients
        .iter()
        .find(|client| normalized_client_url(&client.url) == target))
}

/// Where `oauth-client set` takes the client secret from.
#[derive(Debug, PartialEq, Eq)]
enum OAuthSecretChoice {
    /// Send no secret: a public client, or an update keeping the stored secret.
    Omit,
    /// Send this explicit secret.
    Send(String),
    /// Ask for the secret with a hidden prompt; an empty answer keeps the
    /// stored secret only when `keep_existing` is true.
    Prompt { keep_existing: bool },
}

/// Decides how one `oauth-client set` obtains its client secret without
/// touching the terminal. `existing_has_secret` is `None` when creating a
/// client, or `Some(has_secret)` for an update.
fn oauth_secret_choice(
    existing_has_secret: Option<bool>,
    auth_method: OAuthClientAuthMethod,
    explicit_secret: Option<String>,
    stdin_is_terminal: bool,
) -> Result<OAuthSecretChoice> {
    if !auth_method.is_confidential() {
        return Ok(OAuthSecretChoice::Omit);
    }
    let keep_existing = existing_has_secret == Some(true);
    if let Some(secret) = explicit_secret {
        if !secret.is_empty() {
            return Ok(OAuthSecretChoice::Send(secret));
        }
        if keep_existing {
            return Ok(OAuthSecretChoice::Omit);
        }
        bail!(
            "a {} client without a stored secret needs a non-empty client secret; pass \
             --client-secret-env or --client-secret-stdin, or omit --auth-method for a public \
             client",
            auth_method.wire()
        );
    }
    if keep_existing {
        if stdin_is_terminal {
            Ok(OAuthSecretChoice::Prompt {
                keep_existing: true,
            })
        } else {
            Ok(OAuthSecretChoice::Omit)
        }
    } else if stdin_is_terminal {
        Ok(OAuthSecretChoice::Prompt {
            keep_existing: false,
        })
    } else {
        bail!(
            "auth method {} needs a client secret; pass --client-secret-env or \
             --client-secret-stdin when stdin is not a terminal",
            auth_method.wire()
        );
    }
}

/// Reads a client secret from an environment variable; an empty value means
/// no secret was supplied.
fn read_client_secret_env(variable: &str) -> Result<String> {
    match std::env::var(variable) {
        Ok(value) => Ok(value),
        Err(std::env::VarError::NotPresent) => {
            bail!("environment variable {variable} is not set")
        }
        Err(error) => bail!("environment variable {variable} is not usable: {error}"),
    }
}

/// Strips one line terminator from a secret read on standard input.
fn client_secret_line(raw: &str) -> String {
    let line = raw.strip_suffix('\n').unwrap_or(raw);
    line.strip_suffix('\r').unwrap_or(line).to_owned()
}

/// Reads one line of a client secret from standard input; an empty line means
/// no secret was supplied.
fn read_client_secret_stdin() -> Result<String> {
    let mut line = String::new();
    std::io::stdin()
        .lock()
        .read_line(&mut line)
        .context("cannot read the OAuth client secret from stdin")?;
    Ok(client_secret_line(&line))
}

/// Normalizes one optional text field: whitespace is trimmed and an empty
/// value becomes `None`.
fn clean_optional(value: &str) -> Option<String> {
    let value = value.trim();
    (!value.is_empty()).then(|| value.to_owned())
}

/// Builds the full input one `oauth-client set` sends, keeping the existing
/// client's label, scopes, resource flag, and auth method where the caller did
/// not pass an override.
#[allow(clippy::too_many_arguments)]
fn build_oauth_client_input(
    existing: Option<&AdminMcpOAuthClientView>,
    url: &str,
    client_id: &str,
    label: Option<&str>,
    auth_method: OAuthClientAuthMethod,
    scopes: Option<&str>,
    send_resource: Option<bool>,
    client_secret: Option<String>,
) -> Result<AdminMcpOAuthClientInput> {
    let url = url.trim();
    if url.is_empty() {
        bail!("an MCP OAuth client URL is not empty");
    }
    let client_id = client_id.trim();
    if client_id.is_empty() {
        bail!("a client id is not empty");
    }
    let label = match label {
        Some(value) => clean_optional(value),
        None => existing.and_then(|client| client.label.clone()),
    };
    let scopes = match scopes {
        Some(value) => clean_optional(value),
        None => existing.and_then(|client| client.scopes.clone()),
    };
    let send_resource =
        send_resource.unwrap_or_else(|| existing.is_none_or(|client| client.send_resource));
    Ok(AdminMcpOAuthClientInput {
        url: url.to_owned(),
        label,
        client_id: client_id.to_owned(),
        client_secret,
        auth_method: auth_method.wire().to_owned(),
        scopes,
        send_resource,
    })
}

/// Renders one Deployment OAuth client as lines. The client secret is never
/// part of the view, so it can never be printed.
fn oauth_client_lines(client: &AdminMcpOAuthClientView) -> Vec<String> {
    let label = client
        .label
        .as_deref()
        .map_or_else(|| "-".to_owned(), escape_text);
    let scopes = client
        .scopes
        .as_deref()
        .map_or_else(|| "discovery default".to_owned(), escape_text);
    vec![
        format!("  url: {}", escape_text(&client.url)),
        format!("  label: {label}"),
        format!("  client_id: {}", escape_text(&client.client_id)),
        format!("  auth_method: {}", escape_text(&client.auth_method)),
        format!(
            "  has_secret: {}",
            if client.has_secret { "yes" } else { "no" }
        ),
        format!("  scopes: {scopes}"),
        format!(
            "  send_resource: {}",
            if client.send_resource { "yes" } else { "no" }
        ),
        format!("  source: {}", escape_text(&client.source)),
    ]
}

/// Prints Deployment OAuth clients as blocks or raw JSON.
fn print_oauth_clients(clients: &[AdminMcpOAuthClientView], json: bool) -> Result<()> {
    if json {
        println!("{}", serde_json::to_string_pretty(clients)?);
        return Ok(());
    }
    if clients.is_empty() {
        println!("No Deployment OAuth clients.");
        return Ok(());
    }
    for (index, client) in clients.iter().enumerate() {
        if index > 0 {
            println!();
        }
        println!("OAuth client {}", escape_text(&client.id));
        for line in oauth_client_lines(client) {
            println!("{line}");
        }
    }
    Ok(())
}

async fn operator_oauth_client(
    credential: HostCredential,
    command: OperatorOAuthClientCommand,
) -> Result<()> {
    match command {
        OperatorOAuthClientCommand::List { json } => {
            let clients = host::admin_oauth_clients(&credential).await?;
            print_oauth_clients(&clients, json)?;
        }
        OperatorOAuthClientCommand::Set {
            url,
            id,
            client_id,
            label,
            auth_method,
            scopes,
            send_resource,
            client_secret_env,
            client_secret_stdin,
        } => {
            let clients = host::admin_oauth_clients(&credential).await?;
            let existing = find_oauth_client(&clients, id.as_deref(), &url)?;
            let stored_method = match existing {
                Some(client) => Some(OAuthClientAuthMethod::from_wire(&client.auth_method)?),
                None => None,
            };
            let requested_method = auth_method.or(stored_method);
            let explicit_source = client_secret_env.is_some() || client_secret_stdin;
            if requested_method == Some(OAuthClientAuthMethod::None) && explicit_source {
                bail!("auth method `none` does not use a client secret");
            }
            let explicit_secret = if requested_method == Some(OAuthClientAuthMethod::None) {
                None
            } else if let Some(variable) = client_secret_env.as_deref() {
                Some(read_client_secret_env(variable)?)
            } else if client_secret_stdin {
                Some(read_client_secret_stdin()?)
            } else {
                None
            };
            let method = match requested_method {
                Some(method) => method,
                None => {
                    if explicit_secret
                        .as_deref()
                        .is_some_and(|secret| !secret.is_empty())
                    {
                        OAuthClientAuthMethod::ClientSecretBasic
                    } else {
                        OAuthClientAuthMethod::None
                    }
                }
            };
            let choice = oauth_secret_choice(
                existing.map(|client| client.has_secret),
                method,
                explicit_secret,
                std::io::stdin().is_terminal(),
            )?;
            let client_secret = match choice {
                OAuthSecretChoice::Omit => None,
                OAuthSecretChoice::Send(secret) => Some(secret),
                OAuthSecretChoice::Prompt { keep_existing } => {
                    let prompt = if keep_existing {
                        "OAuth client secret (leave empty to keep the stored secret): "
                    } else {
                        "OAuth client secret: "
                    };
                    let answer = rpassword::prompt_password(prompt)
                        .context("cannot read the OAuth client secret")?;
                    if answer.is_empty() {
                        if keep_existing {
                            None
                        } else {
                            bail!(
                                "a {} client without a stored secret needs a non-empty client \
                                 secret",
                                method.wire()
                            );
                        }
                    } else {
                        Some(answer)
                    }
                }
            };
            let input = build_oauth_client_input(
                existing,
                &url,
                &client_id,
                label.as_deref(),
                method,
                scopes.as_deref(),
                send_resource,
                client_secret,
            )?;
            let saved = match existing {
                Some(client) => {
                    host::admin_update_oauth_client(&credential, &client.id, &input).await?
                }
                None => host::admin_add_oauth_client(&credential, &input).await?,
            };
            if existing.is_some() {
                println!(
                    "Updated Deployment OAuth client {}.",
                    escape_text(&saved.id)
                );
            } else {
                println!("Added Deployment OAuth client {}.", escape_text(&saved.id));
            }
            for line in oauth_client_lines(&saved) {
                println!("{line}");
            }
        }
        OperatorOAuthClientCommand::Remove { id } => {
            host::admin_delete_oauth_client(&credential, &id).await?;
            println!("Removed Deployment OAuth client {}.", escape_text(&id));
        }
        OperatorOAuthClientCommand::Reset { json } => {
            let clients = host::admin_reset_oauth_clients(&credential).await?;
            print_oauth_clients(&clients, json)?;
        }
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
        bail!("the invitation link is not an Account invitation link");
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
    use clap::{CommandFactory as _, Parser as _};

    use serde_json::json;

    use super::{
        AccountCommand, AddressCommand, OAuthClientAuthMethod, OAuthSecretChoice, OperatorCommand,
        OperatorComputeCommand, OperatorMailCommand, OperatorModelCommand,
        OperatorOAuthClientCommand, OperatorPluginsCommand, OperatorProviderCommand,
        OperatorWebSearchCommand, OperatorWebSearchMode, OperatorWebSearchProvider,
        PluginSettingsUpdate, PublicDirectoryFlag, SpaceCommand, apply_plugin_settings_update,
        build_oauth_client_input, client_secret_line, credit_grant_row, find_oauth_client,
        hosted_compute_text, import_refusal, invitation_status, invitation_token,
        normalized_client_url, oauth_client_lines, oauth_secret_choice, operator_usage_text,
        parse_bool_flag, plugin_settings_lines, resolve_web_search_price, select_owner_account,
        update_web_search_config,
    };
    use crate::cli::usage::UsageKind;
    use crate::cli::{Cli, Top};
    use crate::host::{
        AdminMcpOAuthClientView, AdminPluginSettings, AdminPluginSettingsView, HostInvitation,
    };
    use neha::id::Id;
    use neha::surface::{WebSearchMode, WebSearchProviderKind};
    use neha_host::HostAccountCreditGrant;
    use neha_host::{AdminCreditsOverview, AdminUsageSummary};

    #[test]
    fn operator_web_search_commands_parse_without_raw_secret_flags() {
        assert!(matches!(
            Cli::try_parse_from(["neha", "operator", "web-search", "show", "--json"])
                .unwrap()
                .command,
            Top::Operator {
                command: OperatorCommand::WebSearch {
                    command: OperatorWebSearchCommand::Show { json: true }
                }
            }
        ));
        assert!(matches!(
            Cli::try_parse_from([
                "neha",
                "operator",
                "web-search",
                "set",
                "--provider",
                "searxng",
                "--base-url",
                "http://127.0.0.1:8080",
                "--price-per-1k-usd",
                "0",
                "--mode",
                "prefer-native",
            ])
            .unwrap()
            .command,
            Top::Operator {
                command: OperatorCommand::WebSearch {
                    command: OperatorWebSearchCommand::Set {
                        provider: Some(OperatorWebSearchProvider::Searxng),
                        mode: Some(OperatorWebSearchMode::PreferNative),
                        price_per_1k_usd: Some(price),
                        ..
                    }
                }
            } if price == "0"
        ));
        assert!(matches!(
            Cli::try_parse_from([
                "neha",
                "operator",
                "web-search",
                "set-key",
                "--api-key-stdin",
            ])
            .unwrap()
            .command,
            Top::Operator {
                command: OperatorCommand::WebSearch {
                    command: OperatorWebSearchCommand::SetKey {
                        api_key_stdin: true,
                        ..
                    }
                }
            }
        ));
        assert!(
            Cli::try_parse_from([
                "neha",
                "operator",
                "web-search",
                "set-key",
                "--api-key",
                "raw-secret",
            ])
            .is_err()
        );
    }

    #[test]
    fn web_search_set_preserves_or_clears_the_key_binding_by_field() {
        let current = neha::surface::WebSearchConfigView {
            mode: WebSearchMode::Auto,
            provider: WebSearchProviderKind::Searxng,
            base_url: Some("http://127.0.0.1:8080".to_owned()),
            has_api_key: false,
            has_dedicated_key: false,
            price_per_1k_micro_usd: Some(0),
        };
        let price_only = update_web_search_config(&current, None, None, None, Some(25));
        assert_eq!(price_only.base_url, current.base_url);
        assert_eq!(price_only.price_per_1k_micro_usd, Some(25));

        let switched = update_web_search_config(
            &current,
            None,
            Some(OperatorWebSearchProvider::Tavily),
            None,
            None,
        );
        assert_eq!(switched.provider, WebSearchProviderKind::Tavily);
        assert_eq!(switched.base_url, None);

        let automatic = update_web_search_config(
            &current,
            None,
            Some(OperatorWebSearchProvider::Auto),
            None,
            None,
        );
        assert_eq!(automatic.provider, WebSearchProviderKind::Auto);
        assert_eq!(automatic.base_url, None);
        assert_eq!(automatic.price_per_1k_micro_usd, None);
    }

    #[test]
    fn web_search_price_flags_separate_credits_and_legacy_usd() {
        let parse_set = |args: &[&str]| {
            let Top::Operator {
                command:
                    OperatorCommand::WebSearch {
                        command:
                            OperatorWebSearchCommand::Set {
                                price_per_1k,
                                price_per_1k_usd,
                                free,
                                ..
                            },
                    },
            } = Cli::try_parse_from(args).unwrap().command
            else {
                panic!("expected operator web-search set");
            };
            resolve_web_search_price(price_per_1k.as_deref(), price_per_1k_usd.as_deref(), free)
                .unwrap()
        };

        // 500 Credits per 1,000 searches == $0.50 per 1,000 searches == 500_000 milli-credits.
        let credits_price = parse_set(&[
            "neha",
            "operator",
            "web-search",
            "set",
            "--price-per-1k",
            "500",
        ]);
        let usd_price = parse_set(&[
            "neha",
            "operator",
            "web-search",
            "set",
            "--price-per-1k-usd",
            "0.50",
        ]);
        assert_eq!(credits_price, Some(500_000));
        assert_eq!(usd_price, Some(500_000));
        assert_eq!(credits_price, usd_price);

        assert_eq!(
            resolve_web_search_price(Some("0"), None, false).unwrap(),
            Some(0)
        );
        assert_eq!(
            resolve_web_search_price(Some("1250"), None, false).unwrap(),
            Some(1_250_000)
        );
        assert_eq!(
            resolve_web_search_price(Some("0.5"), None, false).unwrap(),
            Some(500)
        );
        assert_eq!(
            resolve_web_search_price(None, Some("0"), false).unwrap(),
            Some(0)
        );
        assert_eq!(
            resolve_web_search_price(None, Some("1.25"), false).unwrap(),
            Some(1_250_000)
        );
        assert_eq!(resolve_web_search_price(None, None, true).unwrap(), Some(0));

        // Combining --price-per-1k and --price-per-1k-usd (or either with --free) is refused.
        for conflicting in [
            vec![
                "neha",
                "operator",
                "web-search",
                "set",
                "--price-per-1k",
                "500",
                "--price-per-1k-usd",
                "0.50",
            ],
            vec![
                "neha",
                "operator",
                "web-search",
                "set",
                "--price-per-1k",
                "500",
                "--free",
            ],
            vec![
                "neha",
                "operator",
                "web-search",
                "set",
                "--price-per-1k-usd",
                "0.50",
                "--free",
            ],
        ] {
            assert!(
                Cli::try_parse_from(&conflicting).is_err(),
                "conflicting flags should fail: {conflicting:?}"
            );
        }
    }

    #[test]
    fn operator_commands_parse() {
        assert!(matches!(
            Cli::try_parse_from(["neha", "operator", "accounts"])
                .unwrap()
                .command,
            Top::Operator {
                command: OperatorCommand::Accounts { json: false }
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
            Cli::try_parse_from(["neha", "operator", "account", "quota", "member@example.com", "5"])
                .unwrap()
                .command,
            Top::Operator {
                command: OperatorCommand::Account {
                    command: AccountCommand::Quota { account, quota }
                }
            } if account == "member@example.com" && quota == 5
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
                command: OperatorCommand::Spaces { json: false }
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
                command: OperatorCommand::Invitations { json: false }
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
        let wrong_path =
            invitation_token("https://neha.example/other#token", "https://neha.example")
                .unwrap_err();
        assert!(
            wrong_path
                .to_string()
                .contains("not an Account invitation link"),
            "unexpected error: {wrong_path}"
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
    fn credit_scale_command_parses() {
        use super::OperatorCreditCommand;

        let show = Cli::try_parse_from(["neha", "operator", "credit", "scale"])
            .unwrap()
            .command;
        assert!(matches!(
            show,
            Top::Operator {
                command: OperatorCommand::Credit {
                    command: OperatorCreditCommand::Scale {
                        per_usd: None,
                        resync_catalog: false,
                        json: false,
                    }
                }
            }
        ));

        let set = Cli::try_parse_from([
            "neha",
            "operator",
            "credit",
            "scale",
            "--per-usd",
            "720",
            "--resync-catalog",
            "--json",
        ])
        .unwrap()
        .command;
        assert!(matches!(
            set,
            Top::Operator {
                command: OperatorCommand::Credit {
                    command: OperatorCreditCommand::Scale {
                        per_usd: Some(ref value),
                        resync_catalog: true,
                        json: true,
                    }
                }
            } if value == "720"
        ));
    }

    #[test]
    fn a_credit_ledger_row_prints_its_signed_amount() {
        // The ledger records each change as a signed `amount_micro_usd`; the
        // old `delta_micro_usd` spelling read nothing and printed $0.00.
        let grant = HostAccountCreditGrant {
            id: Id::new(),
            account_id: Id::new(),
            kind: "grant".to_owned(),
            amount_micro_usd: 5_000_000,
            note: Some("Launch credit".to_owned()),
            created_by: Some(Id::new()),
            created_at: 0,
        };
        let row = credit_grant_row(&grant);
        assert!(row.contains("+5,000"), "{row}");
        assert!(row.contains("Launch credit"), "{row}");

        let revoke = HostAccountCreditGrant {
            amount_micro_usd: -2_000_000,
            kind: "revoke".to_owned(),
            note: None,
            ..grant
        };
        let row = credit_grant_row(&revoke);
        assert!(row.contains("-2,000"), "{row}");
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
            "accounts": [{
                "account_id": "01890a5d-ac96-774b-bcce-b302099a805f",
                "display_name": "Owner",
                "email": "owner@example.com",
                "username": null,
                "account_status": "active",
                "space_count": 1,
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

        let text = hosted_compute_text(&overview, true);
        assert!(text.contains("Hosted Compute: 60 credits/hr"), "{text}");
        assert!(text.contains("Total spent:   4,200 credits"), "{text}");
        assert!(text.contains("Total runtime: 12h 35m"), "{text}");
        assert!(text.contains("owner@example.com"), "{text}");
        assert!(text.contains("12h 35m"), "{text}");

        let single_text = hosted_compute_text(&overview, false);
        assert!(
            single_text.contains("Hosted Compute: $0.06/hr"),
            "{single_text}"
        );
        assert!(
            single_text.contains("Total spent:   $4.20"),
            "{single_text}"
        );
        assert!(single_text.contains("By Account (USD):"), "{single_text}");

        // `operator compute show` keeps a fractional Credit rate's own precision.
        overview.config.hosted_compute_rate_micro_usd_per_hour = 65_500;
        assert!(
            hosted_compute_text(&overview, true).contains("Hosted Compute: 65.5 credits/hr"),
            "{}",
            hosted_compute_text(&overview, true)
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
            "by_account": [],
            "by_space": [{
                "space_id": "01890a5d-ac96-774b-bcce-b302099a805f",
                "space_name": "Work",
                "space_address": "work",
                "calls": 2,
                "usage": {"uncached_input": 0, "cache_read": 0, "cache_write": 0, "output": 0, "reasoning": 0},
                "cost_micro_usd": 5_200_000,
                "compute_cost_micro_usd": 4_200_000,
                "compute_seconds": 45_300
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
        assert!(
            all.contains("Models 1,000 credits · Computers 4,200 credits"),
            "{all}"
        );
        let work_row = all
            .lines()
            .find(|line| line.contains("Work"))
            .expect("the per-Space row");
        assert!(
            work_row.contains("1,000") && work_row.contains("4,200") && work_row.contains("5,200"),
            "Models and TOTAL split the per-Space total: {work_row}"
        );
        assert!(
            all.contains("Hosted Compute:            12h 35m · 8 sessions · 4,200 credits"),
            "{all}"
        );
        assert!(all.contains("By Computer (credits):"), "{all}");
        assert!(all.contains("By Model (credits):"), "{all}");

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
            compute.contains("Total spent:               4,200 credits"),
            "{compute}"
        );
        assert!(compute.contains("By Computer (credits):"), "{compute}");
        assert!(!compute.contains("By Model"), "{compute}");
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
            models.contains("Total spent:               1,000 credits"),
            "{models}"
        );
        assert!(!models.contains("Hosted Compute:"), "{models}");
        assert!(models.contains("By Model (credits):"), "{models}");
    }

    fn plugin_settings_fixture() -> AdminPluginSettings {
        serde_json::from_value(json!({
            "builtin_index": true,
            "hidden_builtins": ["linear"],
            "indexes": [
                {
                    "base": "https://plugins.example.com/index.json",
                    "label": "Official",
                    "trusted": true,
                },
                {
                    "base": "https://community.example.com/index.json",
                    "trusted": false,
                },
            ],
            "sources": ["https://github.com/acme/"],
            "public_directory_kind": "integrations_sh",
            "public_directory_url": "https://integrations.sh",
            "allow_custom_mcp_urls": true,
        }))
        .expect("plugin settings")
    }

    fn oauth_client_fixture() -> AdminMcpOAuthClientView {
        serde_json::from_value(json!({
            "id": "client-1",
            "url": "https://mcp.example.com/mcp",
            "label": "Example",
            "client_id": "client-123",
            "has_secret": true,
            "auth_method": "client_secret_basic",
            "scopes": "read",
            "send_resource": true,
            "source": "console",
            "created_at": 1,
            "updated_at": 2,
        }))
        .expect("an OAuth client")
    }

    #[test]
    fn plugin_and_oauth_commands_parse() {
        assert!(parse_bool_flag("true").unwrap());
        assert!(!parse_bool_flag("FALSE").unwrap());
        assert!(parse_bool_flag("maybe").is_err());

        let command = Cli::try_parse_from(["neha", "operator", "plugins", "show", "--json"])
            .unwrap()
            .command;
        assert!(matches!(
            command,
            Top::Operator {
                command: OperatorCommand::Plugins {
                    command: OperatorPluginsCommand::Show { json: true }
                }
            }
        ));

        let command = Cli::try_parse_from([
            "neha",
            "operator",
            "plugins",
            "set",
            "--builtin-index",
            "false",
            "--hide-builtin",
            "excalidraw",
            "--show-builtin",
            "linear",
            "--add-index",
            "https://plugins.example.com/index.json",
            "--label",
            "Official",
            "--trusted",
            "--remove-index",
            "https://old.example.com/index.json",
            "--trust-index",
            "https://community.example.com/index.json",
            "--untrust-index",
            "https://plugins.example.com/index.json",
            "--add-source",
            "https://github.com/acme/",
            "--remove-source",
            "https://github.com/old/",
            "--public-directory",
            "integrations-sh",
            "--public-directory-url",
            "https://integrations.example.com",
            "--allow-custom-mcp-urls",
            "false",
        ])
        .unwrap()
        .command;
        let Top::Operator {
            command:
                OperatorCommand::Plugins {
                    command: OperatorPluginsCommand::Set { flags, json: false },
                },
        } = command
        else {
            panic!("expected plugins set");
        };
        assert_eq!(flags.builtin_index, Some(false));
        assert_eq!(flags.hide_builtins, ["excalidraw"]);
        assert_eq!(flags.show_builtins, ["linear"]);
        assert_eq!(
            flags.add_indexes,
            ["https://plugins.example.com/index.json"]
        );
        assert_eq!(flags.label.as_deref(), Some("Official"));
        assert!(flags.trusted);
        assert_eq!(flags.remove_indexes, ["https://old.example.com/index.json"]);
        assert_eq!(
            flags.trust_indexes,
            ["https://community.example.com/index.json"]
        );
        assert_eq!(
            flags.untrust_indexes,
            ["https://plugins.example.com/index.json"]
        );
        assert_eq!(flags.add_sources, ["https://github.com/acme/"]);
        assert_eq!(flags.remove_sources, ["https://github.com/old/"]);
        assert_eq!(
            flags.public_directory,
            Some(PublicDirectoryFlag::IntegrationsSh)
        );
        assert_eq!(
            flags.public_directory_url.as_deref(),
            Some("https://integrations.example.com")
        );
        assert_eq!(flags.allow_custom_mcp_urls, Some(false));

        let command = Cli::try_parse_from([
            "neha",
            "operator",
            "plugins",
            "set",
            "--public-directory",
            "off",
        ])
        .unwrap()
        .command;
        assert!(matches!(
            command,
            Top::Operator {
                command: OperatorCommand::Plugins {
                    command: OperatorPluginsCommand::Set { flags, .. }
                }
            } if flags.public_directory == Some(PublicDirectoryFlag::Off)
        ));

        let command = Cli::try_parse_from(["neha", "operator", "plugins", "reset"])
            .unwrap()
            .command;
        assert!(matches!(
            command,
            Top::Operator {
                command: OperatorCommand::Plugins {
                    command: OperatorPluginsCommand::Reset { json: false }
                }
            }
        ));

        assert!(
            Cli::try_parse_from([
                "neha",
                "operator",
                "plugins",
                "set",
                "--builtin-index",
                "maybe"
            ])
            .is_err()
        );
        assert!(
            Cli::try_parse_from([
                "neha",
                "operator",
                "plugins",
                "set",
                "--public-directory",
                "unknown",
            ])
            .is_err()
        );
        assert!(
            Cli::try_parse_from(["neha", "operator", "plugins", "set", "--label", "Official"])
                .is_err()
        );

        let command = Cli::try_parse_from([
            "neha",
            "operator",
            "oauth-client",
            "set",
            "https://mcp.example.com/mcp",
            "--client-id",
            "client-123",
            "--auth-method",
            "none",
        ])
        .unwrap()
        .command;
        let Top::Operator {
            command:
                OperatorCommand::OAuthClient {
                    command:
                        OperatorOAuthClientCommand::Set {
                            url,
                            id,
                            client_id,
                            auth_method,
                            client_secret_env,
                            client_secret_stdin,
                            ..
                        },
                },
        } = command
        else {
            panic!("expected oauth-client set");
        };
        assert_eq!(url, "https://mcp.example.com/mcp");
        assert_eq!(id, None);
        assert_eq!(client_id, "client-123");
        assert_eq!(auth_method, Some(OAuthClientAuthMethod::None));
        assert_eq!(client_secret_env, None);
        assert!(!client_secret_stdin);

        let command = Cli::try_parse_from([
            "neha",
            "operator",
            "oauth-client",
            "set",
            "https://mcp.example.com/mcp",
            "--client-id",
            "client-123",
            "--client-secret-env",
            "SLACK_CLIENT_SECRET",
        ])
        .unwrap()
        .command;
        assert!(matches!(
            command,
            Top::Operator {
                command: OperatorCommand::OAuthClient {
                    command: OperatorOAuthClientCommand::Set {
                        client_secret_env: Some(variable),
                        client_secret_stdin: false,
                        ..
                    }
                }
            } if variable == "SLACK_CLIENT_SECRET"
        ));

        let command = Cli::try_parse_from([
            "neha",
            "operator",
            "oauth-client",
            "set",
            "https://mcp.example.com/mcp",
            "--client-id",
            "client-123",
            "--client-secret-stdin",
        ])
        .unwrap()
        .command;
        assert!(matches!(
            command,
            Top::Operator {
                command: OperatorCommand::OAuthClient {
                    command: OperatorOAuthClientCommand::Set {
                        client_secret_env: None,
                        client_secret_stdin: true,
                        ..
                    }
                }
            }
        ));

        assert!(
            Cli::try_parse_from([
                "neha",
                "operator",
                "oauth-client",
                "set",
                "https://mcp.example.com/mcp",
                "--client-id",
                "client-123",
                "--client-secret-env",
                "VAR",
                "--client-secret-stdin",
            ])
            .is_err()
        );
        assert!(
            Cli::try_parse_from([
                "neha",
                "operator",
                "oauth-client",
                "set",
                "https://mcp.example.com/mcp",
                "--client-id",
                "client-123",
                "--client-secret",
                "hunter2",
            ])
            .is_err()
        );

        assert!(matches!(
            Cli::try_parse_from(["neha", "operator", "oauth-client", "list", "--json"])
                .unwrap()
                .command,
            Top::Operator {
                command: OperatorCommand::OAuthClient {
                    command: OperatorOAuthClientCommand::List { json: true }
                }
            }
        ));
        assert!(matches!(
            Cli::try_parse_from(["neha", "operator", "oauth-client", "remove", "client-1"])
                .unwrap()
                .command,
            Top::Operator {
                command: OperatorCommand::OAuthClient {
                    command: OperatorOAuthClientCommand::Remove { id }
                }
            } if id == "client-1"
        ));
        assert!(matches!(
            Cli::try_parse_from(["neha", "operator", "oauth-client", "reset"])
                .unwrap()
                .command,
            Top::Operator {
                command: OperatorCommand::OAuthClient {
                    command: OperatorOAuthClientCommand::Reset { json: false }
                }
            }
        ));
    }

    #[test]
    fn plugin_settings_update_changes_only_the_flags_it_was_given() {
        let effective = plugin_settings_fixture();

        let unchanged =
            apply_plugin_settings_update(&effective, PluginSettingsUpdate::default()).unwrap();
        assert_eq!(
            serde_json::to_value(&unchanged).unwrap(),
            serde_json::to_value(&effective).unwrap()
        );

        let off = apply_plugin_settings_update(
            &effective,
            PluginSettingsUpdate {
                public_directory: Some(PublicDirectoryFlag::Off),
                ..PluginSettingsUpdate::default()
            },
        )
        .unwrap();
        assert_eq!(off.public_directory_kind, None);
        assert_eq!(
            off.public_directory_url, None,
            "turning public discovery off clears a custom URL"
        );

        let update = PluginSettingsUpdate {
            builtin_index: Some(false),
            show_builtins: vec!["linear".to_owned()],
            hide_builtins: vec!["excalidraw".to_owned()],
            remove_indexes: vec!["https://community.example.com/index.json/".to_owned()],
            add_indexes: vec!["https://new.example.com/neha/".to_owned()],
            label: Some("Internal".to_owned()),
            trusted: true,
            add_sources: vec!["https://git.internal.example/".to_owned()],
            remove_sources: vec!["https://github.com/acme/".to_owned()],
            public_directory: Some(PublicDirectoryFlag::Off),
            public_directory_url: Some(String::new()),
            allow_custom_mcp_urls: Some(false),
            ..PluginSettingsUpdate::default()
        };
        let updated = apply_plugin_settings_update(&effective, update).unwrap();
        assert!(!updated.builtin_index);
        assert_eq!(updated.hidden_builtins, ["excalidraw"]);
        assert_eq!(updated.indexes.len(), 2);
        assert_eq!(
            updated.indexes[0].base,
            "https://plugins.example.com/index.json"
        );
        assert_eq!(updated.indexes[0].label.as_deref(), Some("Official"));
        assert!(updated.indexes[0].trusted);
        assert_eq!(updated.indexes[1].base, "https://new.example.com/neha");
        assert_eq!(updated.indexes[1].label.as_deref(), Some("Internal"));
        assert!(updated.indexes[1].trusted);
        assert_eq!(updated.sources, ["https://git.internal.example/"]);
        assert_eq!(updated.public_directory_kind, None);
        assert_eq!(updated.public_directory_url, None);
        assert!(!updated.allow_custom_mcp_urls);

        let update = PluginSettingsUpdate {
            untrust_indexes: vec!["https://plugins.example.com/index.json/".to_owned()],
            ..PluginSettingsUpdate::default()
        };
        let updated = apply_plugin_settings_update(&effective, update).unwrap();
        assert!(!updated.indexes[0].trusted);
        assert_eq!(
            updated.public_directory_kind.as_deref(),
            Some("integrations_sh")
        );

        let update = PluginSettingsUpdate {
            trust_indexes: vec!["https://community.example.com/index.json".to_owned()],
            public_directory: Some(PublicDirectoryFlag::McpRegistry),
            ..PluginSettingsUpdate::default()
        };
        let updated = apply_plugin_settings_update(&effective, update).unwrap();
        assert!(updated.indexes[1].trusted);
        assert_eq!(
            updated.public_directory_kind.as_deref(),
            Some("mcp_registry")
        );

        let update = PluginSettingsUpdate {
            remove_indexes: vec!["https://missing.example.com/index.json".to_owned()],
            ..PluginSettingsUpdate::default()
        };
        assert!(apply_plugin_settings_update(&effective, update).is_err());

        let update = PluginSettingsUpdate {
            trust_indexes: vec!["https://missing.example.com/index.json".to_owned()],
            ..PluginSettingsUpdate::default()
        };
        assert!(apply_plugin_settings_update(&effective, update).is_err());

        // An explicitly empty --label clears the stored label without
        // disturbing the index's trust or base.
        let update = PluginSettingsUpdate {
            add_indexes: vec!["https://plugins.example.com/index.json/".to_owned()],
            label: Some(String::new()),
            ..PluginSettingsUpdate::default()
        };
        let cleared = apply_plugin_settings_update(&effective, update).unwrap();
        assert_eq!(cleared.indexes.len(), 2);
        assert_eq!(
            cleared.indexes[0].label, None,
            "--label \"\" clears the index label"
        );
        assert_eq!(
            cleared.indexes[0].base,
            "https://plugins.example.com/index.json"
        );
        assert!(cleared.indexes[0].trusted);
    }

    #[test]
    fn operator_help_names_official_oauth_clients_for_mcp_plugins() {
        let mut cli = Cli::command();
        let operator = cli
            .find_subcommand_mut("operator")
            .expect("an operator command");
        let help = operator
            .render_long_help()
            .to_string()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        assert!(
            help.contains("official OAuth clients for MCP plugins"),
            "{help}"
        );
        assert!(!help.contains("Connectors"), "{help}");
        let plugins = operator
            .find_subcommand_mut("plugins")
            .expect("an operator plugins command");
        let set = plugins
            .find_subcommand_mut("set")
            .expect("an operator plugins set command");
        let help = set
            .render_long_help()
            .to_string()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        assert!(
            help.contains("trusted official MCP plugin catalogs"),
            "{help}"
        );
        assert!(!help.contains("Connectors"), "{help}");
    }

    #[test]
    fn an_index_base_written_with_index_json_is_stored_as_its_directory() {
        let effective = plugin_settings_fixture();

        let update = PluginSettingsUpdate {
            add_indexes: vec!["https://plugins.example.com/neha/index.json".to_owned()],
            ..PluginSettingsUpdate::default()
        };
        let added = apply_plugin_settings_update(&effective, update).unwrap();
        assert_eq!(added.indexes.len(), 3);
        assert_eq!(
            added.indexes[2].base, "https://plugins.example.com/neha",
            "the stored base names the directory once, so fetch appends /index.json once"
        );
        assert!(
            added
                .indexes
                .iter()
                .all(|index| !index.base.contains("/index.json/index.json"))
        );

        // Another spelling of the same directory updates it instead of adding
        // a second copy.
        let update = PluginSettingsUpdate {
            add_indexes: vec!["https://plugins.example.com/neha/".to_owned()],
            ..PluginSettingsUpdate::default()
        };
        let again = apply_plugin_settings_update(&added, update).unwrap();
        assert_eq!(again.indexes.len(), 3);

        // A removal matches an older stored base written with /index.json.
        let update = PluginSettingsUpdate {
            remove_indexes: vec!["https://plugins.example.com/index.json/".to_owned()],
            ..PluginSettingsUpdate::default()
        };
        let removed = apply_plugin_settings_update(&effective, update).unwrap();
        assert_eq!(removed.indexes.len(), 1);
        assert_eq!(
            removed.indexes[0].base,
            "https://community.example.com/index.json"
        );
    }

    #[test]
    fn plugin_settings_lines_name_the_source_and_every_field() {
        let view: AdminPluginSettingsView = serde_json::from_value(json!({
            "source": "console",
            "effective": {
                "builtin_index": false,
                "hidden_builtins": ["excalidraw"],
                "indexes": [{
                    "base": "https://plugins.example.com/index.json",
                    "label": "Official",
                    "trusted": true,
                }],
                "sources": ["https://github.com/acme/"],
                "public_directory_kind": "mcp_registry",
                "public_directory_url": "https://registry.example.com",
                "allow_custom_mcp_urls": false,
            },
            "builtins": [
                {
                    "name": "coding",
                    "description": "Coding",
                    "category": "coding",
                    "hidden": false,
                },
                {
                    "name": "excalidraw",
                    "description": "Diagrams",
                    "category": "design",
                    "hidden": true,
                },
            ],
        }))
        .expect("a plugin settings view");
        let text = plugin_settings_lines(&view).join("\n");
        assert!(text.contains("source: Console override"), "{text}");
        assert!(text.contains("builtin catalog: disabled"), "{text}");
        assert!(text.contains("coding (visible)"), "{text}");
        assert!(text.contains("excalidraw (hidden)"), "{text}");
        assert!(text.contains("hidden built-ins: excalidraw"), "{text}");
        assert!(
            text.contains("https://plugins.example.com/index.json (label: Official, trusted: yes)"),
            "{text}"
        );
        assert!(text.contains("sources: https://github.com/acme/"), "{text}");
        assert!(text.contains("public directory: mcp registry"), "{text}");
        assert!(
            text.contains("public directory URL: https://registry.example.com"),
            "{text}"
        );
        assert!(text.contains("allow custom MCP URLs: no"), "{text}");

        let mut config_view = view;
        config_view.source = "config".to_owned();
        config_view.effective.public_directory_kind = None;
        config_view.effective.public_directory_url = None;
        let text = plugin_settings_lines(&config_view).join("\n");
        assert!(text.contains("source: deployment config"), "{text}");
        assert!(text.contains("public directory: off"), "{text}");
        assert!(text.contains("public directory URL: default"), "{text}");
    }

    #[test]
    fn oauth_client_set_matches_by_normalized_url_or_id() {
        let clients = vec![oauth_client_fixture()];
        assert_eq!(
            normalized_client_url("HTTPS://MCP.Example.com:443/mcp/"),
            "https://mcp.example.com/mcp"
        );
        assert_eq!(
            find_oauth_client(&clients, None, "HTTPS://MCP.Example.com:443/mcp/")
                .unwrap()
                .map(|client| client.id.as_str()),
            Some("client-1")
        );
        assert!(
            find_oauth_client(&clients, None, "https://other.example.com/mcp")
                .unwrap()
                .is_none()
        );
        assert_eq!(
            find_oauth_client(&clients, Some("client-1"), "https://other.example.com/mcp")
                .unwrap()
                .map(|client| client.id.as_str()),
            Some("client-1")
        );
        let error = find_oauth_client(&clients, Some("missing"), "https://mcp.example.com/mcp")
            .unwrap_err()
            .to_string();
        assert!(error.contains("missing"), "{error}");
    }

    #[test]
    fn oauth_client_input_creates_with_defaults_and_merges_updates() {
        let created = build_oauth_client_input(
            None,
            "https://mcp.example.com/mcp",
            "client-123",
            Some("Slack"),
            OAuthClientAuthMethod::None,
            Some("channels:read"),
            None,
            None,
        )
        .unwrap();
        assert_eq!(created.url, "https://mcp.example.com/mcp");
        assert_eq!(created.label.as_deref(), Some("Slack"));
        assert_eq!(created.client_id, "client-123");
        assert_eq!(created.auth_method, "none");
        assert_eq!(created.scopes.as_deref(), Some("channels:read"));
        assert!(created.send_resource);
        assert_eq!(created.client_secret, None);

        let mut existing = oauth_client_fixture();
        existing.send_resource = false;
        let updated = build_oauth_client_input(
            Some(&existing),
            "https://mcp.example.com/mcp",
            "new-client",
            None,
            OAuthClientAuthMethod::ClientSecretPost,
            None,
            None,
            Some("shh".to_owned()),
        )
        .unwrap();
        assert_eq!(updated.client_id, "new-client");
        assert_eq!(updated.label.as_deref(), Some("Example"));
        assert_eq!(updated.scopes.as_deref(), Some("read"));
        assert_eq!(updated.auth_method, "client_secret_post");
        assert_eq!(updated.client_secret.as_deref(), Some("shh"));
        assert!(!updated.send_resource);

        let cleared = build_oauth_client_input(
            Some(&existing),
            "https://mcp.example.com/mcp",
            "client-123",
            Some(""),
            OAuthClientAuthMethod::None,
            Some(""),
            Some(true),
            None,
        )
        .unwrap();
        assert_eq!(cleared.label, None);
        assert_eq!(cleared.scopes, None);
        assert_eq!(cleared.client_secret, None);
        assert!(cleared.send_resource);
        assert_eq!(cleared.auth_method, "none");

        assert!(
            build_oauth_client_input(
                None,
                " ",
                "client-123",
                None,
                OAuthClientAuthMethod::None,
                None,
                None,
                None,
            )
            .is_err()
        );
        assert!(
            build_oauth_client_input(
                None,
                "https://mcp.example.com/mcp",
                "",
                None,
                OAuthClientAuthMethod::None,
                None,
                None,
                None,
            )
            .is_err()
        );
    }

    #[test]
    fn oauth_secret_choice_keeps_stored_secrets_and_never_invents_one() {
        use OAuthSecretChoice::{Omit, Prompt, Send};
        assert_eq!(
            oauth_secret_choice(None, OAuthClientAuthMethod::None, None, true).unwrap(),
            Omit
        );
        assert!(
            oauth_secret_choice(None, OAuthClientAuthMethod::ClientSecretBasic, None, false)
                .is_err()
        );
        assert_eq!(
            oauth_secret_choice(None, OAuthClientAuthMethod::ClientSecretBasic, None, true)
                .unwrap(),
            Prompt {
                keep_existing: false
            }
        );
        // An update without a stored secret cannot invent one either.
        assert!(
            oauth_secret_choice(
                Some(false),
                OAuthClientAuthMethod::ClientSecretBasic,
                None,
                false
            )
            .is_err()
        );
        assert_eq!(
            oauth_secret_choice(
                Some(false),
                OAuthClientAuthMethod::ClientSecretBasic,
                None,
                true
            )
            .unwrap(),
            Prompt {
                keep_existing: false
            }
        );
        assert_eq!(
            oauth_secret_choice(
                Some(true),
                OAuthClientAuthMethod::ClientSecretBasic,
                None,
                false
            )
            .unwrap(),
            Omit
        );
        assert_eq!(
            oauth_secret_choice(
                Some(true),
                OAuthClientAuthMethod::ClientSecretPost,
                None,
                true
            )
            .unwrap(),
            Prompt {
                keep_existing: true
            }
        );
        assert_eq!(
            oauth_secret_choice(
                None,
                OAuthClientAuthMethod::ClientSecretBasic,
                Some("hunter2".to_owned()),
                false
            )
            .unwrap(),
            Send("hunter2".to_owned())
        );
        assert_eq!(
            oauth_secret_choice(
                Some(true),
                OAuthClientAuthMethod::ClientSecretBasic,
                Some(String::new()),
                false
            )
            .unwrap(),
            Omit
        );
        assert!(
            oauth_secret_choice(
                None,
                OAuthClientAuthMethod::ClientSecretBasic,
                Some(String::new()),
                false
            )
            .is_err()
        );

        assert_eq!(client_secret_line("s3cret\n"), "s3cret");
        assert_eq!(client_secret_line("s3cret\r\n"), "s3cret");
        assert_eq!(client_secret_line(""), "");
        assert_eq!(client_secret_line(" spaced "), " spaced ");
    }

    #[test]
    fn oauth_client_lines_show_public_fields_only() {
        let text = oauth_client_lines(&oauth_client_fixture()).join("\n");
        for needle in [
            "https://mcp.example.com/mcp",
            "label: Example",
            "client_id: client-123",
            "auth_method: client_secret_basic",
            "has_secret: yes",
            "scopes: read",
            "send_resource: yes",
            "source: console",
        ] {
            assert!(text.contains(needle), "missing {needle:?} in {text}");
        }

        let mut public = oauth_client_fixture();
        public.has_secret = false;
        public.label = None;
        public.scopes = None;
        public.auth_method = "none".to_owned();
        public.send_resource = false;
        let text = oauth_client_lines(&public).join("\n");
        assert!(text.contains("has_secret: no"), "{text}");
        assert!(text.contains("label: -"), "{text}");
        assert!(text.contains("scopes: discovery default"), "{text}");
        assert!(text.contains("send_resource: no"), "{text}");
    }

    #[test]
    fn every_operator_management_command_requires_an_operator_except_accept() {
        let id = Id::new().to_string();
        for args in [
            vec!["operator", "invite"],
            vec!["operator", "invitations"],
            vec!["operator", "revoke", id.as_str()],
            vec!["operator", "accounts"],
            vec!["operator", "spaces"],
            vec!["operator", "account", "disable", id.as_str()],
            vec!["operator", "account", "resume", "member@example.com"],
            vec!["operator", "account", "reset-authenticator", id.as_str()],
            vec!["operator", "space", "disable", "work"],
            vec!["operator", "space", "resume", id.as_str()],
            vec!["operator", "space", "restore", "work"],
            vec!["operator", "address", "release", "work"],
            vec!["operator", "mail", "test", "ops@example.test"],
            vec!["operator", "provider", "list"],
            vec!["operator", "model", "list"],
            vec!["operator", "credit", "list"],
            vec!["operator", "compute", "show"],
            vec!["operator", "admission"],
            vec!["operator", "usage"],
            vec!["operator", "plugins", "show"],
            vec!["operator", "oauth-client", "list"],
        ] {
            let Top::Operator { command } =
                Cli::try_parse_from(std::iter::once("neha").chain(args.iter().copied()))
                    .unwrap_or_else(|error| panic!("{args:?}: {error}"))
                    .command
            else {
                panic!("expected operator command for {args:?}");
            };
            assert!(
                command.requires_operator(),
                "{args:?} must be gated by the Operator check"
            );
        }

        let Top::Operator { command } =
            Cli::try_parse_from(["neha", "operator", "accept", "token"])
                .unwrap()
                .command
        else {
            panic!("expected operator accept");
        };
        assert!(
            !command.requires_operator(),
            "members may accept an Account invitation"
        );

        let member: crate::host::HostAccount = serde_json::from_value(json!({
            "id": Id::new(),
            "email": "member@example.com",
            "display_name": "Member",
            "is_operator": false,
            "space_quota": 0,
            "status": "active",
            "created_at": 1,
        }))
        .unwrap();
        let error = super::ensure_operator(&member).unwrap_err().to_string();
        assert!(error.contains("only an Operator"), "{error}");

        let mut operator = member;
        operator.is_operator = true;
        super::ensure_operator(&operator).unwrap();
    }

    #[test]
    fn operator_space_import_parses_archive_owner_and_options() {
        let Top::Operator {
            command:
                OperatorCommand::Space {
                    command:
                        SpaceCommand::Import {
                            file,
                            named,
                            owner,
                            name,
                            address,
                        },
                },
        } = Cli::try_parse_from([
            "neha",
            "operator",
            "space",
            "import",
            "export.tar.gz",
            "--owner",
            "ada@example.test",
            "--name",
            "Work",
            "--address",
            "work",
        ])
        .unwrap()
        .command
        else {
            panic!("`neha operator space import` is the Import command");
        };
        assert_eq!(file, Some(std::path::PathBuf::from("export.tar.gz")));
        assert_eq!(named, None);
        assert_eq!(owner, "ada@example.test");
        assert_eq!(name.as_deref(), Some("Work"));
        assert_eq!(address.as_deref(), Some("work"));

        let Top::Operator {
            command:
                OperatorCommand::Space {
                    command:
                        SpaceCommand::Import {
                            file,
                            named,
                            owner,
                            name,
                            address,
                        },
                },
        } = Cli::try_parse_from([
            "neha",
            "operator",
            "space",
            "import",
            "--file",
            "export.tar.gz",
            "--owner",
            "01890a5d-ac96-774b-bcce-b302099a805d",
        ])
        .unwrap()
        .command
        else {
            panic!("`neha operator space import` accepts --file and --owner");
        };
        assert_eq!(file, None);
        assert_eq!(named, Some(std::path::PathBuf::from("export.tar.gz")));
        assert_eq!(owner, "01890a5d-ac96-774b-bcce-b302099a805d");
        assert_eq!(name, None);
        assert_eq!(address, None);

        assert!(
            Cli::try_parse_from(["neha", "operator", "space", "import", "export.tar.gz"]).is_err()
        );
        assert!(
            Cli::try_parse_from([
                "neha",
                "operator",
                "space",
                "import",
                "a.tar.gz",
                "--file",
                "b.tar.gz",
                "--owner",
                "ada@example.test",
            ])
            .is_err()
        );
    }

    fn admin_account(
        id: Id,
        email: Option<&str>,
        username: Option<&str>,
    ) -> crate::host::AdminAccountView {
        crate::host::AdminAccountView {
            account: neha_host::HostAccount {
                id,
                email: email.map(str::to_owned),
                username: username.map(str::to_owned),
                email_verified: true,
                display_name: "Account".to_owned(),
                is_operator: false,
                space_quota: 0,
                status: "active".to_owned(),
                created_at: 0,
            },
            has_authenticator: false,
        }
    }

    #[test]
    fn owner_selection_accepts_one_id_email_or_username_and_refuses_ambiguity() {
        let owner = Id::new();
        let accounts = vec![
            admin_account(owner, Some("ada@example.test"), None),
            admin_account(Id::new(), None, Some("grace")),
        ];
        assert_eq!(
            select_owner_account(&accounts, &owner.to_string()).unwrap(),
            owner.to_string()
        );
        assert_eq!(
            select_owner_account(&accounts, "ADA@EXAMPLE.TEST").unwrap(),
            owner.to_string()
        );
        assert_eq!(
            select_owner_account(&accounts, "GRACE").unwrap(),
            accounts[1].account.id.to_string()
        );

        let missing = select_owner_account(&accounts, "nobody@example.test").unwrap_err();
        assert!(
            missing
                .to_string()
                .contains("no deployment Account matches")
        );

        // A second account with the same identifier is refused, not guessed.
        let mut duplicated = accounts.clone();
        duplicated.push(admin_account(Id::new(), Some("ada@example.test"), None));
        let ambiguous = select_owner_account(&duplicated, "ada@example.test").unwrap_err();
        assert!(
            ambiguous
                .to_string()
                .contains("more than one deployment Account"),
            "{ambiguous}"
        );
    }

    #[test]
    fn import_refusal_names_the_likely_cause_and_keeps_the_deployment_sentence() {
        use crate::host::HostRefusal;
        use reqwest::StatusCode;

        let explained = |status: StatusCode, code: &str| {
            format!(
                "{:#}",
                import_refusal(anyhow::Error::new(HostRefusal::for_test_code(
                    status,
                    code,
                    "the deployment explains itself",
                )))
            )
        };
        let invalid = explained(StatusCode::BAD_REQUEST, "invalid_argument");
        assert!(
            invalid.contains("--owner") && invalid.contains("--address"),
            "{invalid}"
        );
        let unauthorized = explained(StatusCode::UNAUTHORIZED, "unauthorized");
        assert!(unauthorized.contains("no longer valid"), "{unauthorized}");
        let forbidden = explained(StatusCode::FORBIDDEN, "forbidden");
        assert!(forbidden.contains("Operator"), "{forbidden}");
        let missing = explained(StatusCode::NOT_FOUND, "not_found");
        assert!(missing.contains("--owner"), "{missing}");
        let conflict = explained(StatusCode::CONFLICT, "address_taken");
        assert!(
            conflict.contains("already in use") && conflict.contains("--address"),
            "{conflict}"
        );
        assert!(
            conflict.contains("the deployment explains itself"),
            "{conflict}"
        );
        let too_large = explained(StatusCode::PAYLOAD_TOO_LARGE, "too_large");
        assert!(too_large.contains("larger"), "{too_large}");
        let failed = explained(StatusCode::INTERNAL_SERVER_ERROR, "import_failed");
        assert!(
            failed.contains("could not finish the import") && failed.contains("Space list"),
            "{failed}"
        );
        // An unlisted status keeps only the deployment's own refusal.
        let unknown = explained(StatusCode::IM_A_TEAPOT, "teapot");
        assert!(
            unknown.contains("the deployment refused (teapot): the deployment explains itself"),
            "{unknown}"
        );
    }

    #[test]
    fn operator_provider_and_model_customization_flags_parse() {
        let parsed = Cli::try_parse_from([
            "neha",
            "operator",
            "provider",
            "add",
            "--name",
            "Corp Gateway",
            "--base-url",
            "https://gateway.example.test/v1",
            "--protocol",
            "openai_responses",
            "--metadata-vendor",
            "deepseek",
            "--context-limit",
            "200000",
            "--max-output",
            "16384",
            "--discover",
            "--publish-all-priced",
        ])
        .expect("provider add with customization flags");
        assert!(matches!(
            parsed.command,
            Top::Operator {
                command: OperatorCommand::Provider {
                    command: OperatorProviderCommand::Add {
                        metadata_vendor: Some(_),
                        context_limit: Some(200_000),
                        max_output: Some(16_384),
                        discover: true,
                        publish_all_priced: true,
                        ..
                    },
                },
            }
        ));

        let provider_id = Id::new().to_string();
        let refresh =
            Cli::try_parse_from(["neha", "operator", "provider", "refresh", &provider_id])
                .expect("provider refresh");
        assert!(matches!(
            refresh.command,
            Top::Operator {
                command: OperatorCommand::Provider {
                    command: OperatorProviderCommand::Refresh { .. },
                },
            }
        ));

        let add_model = Cli::try_parse_from([
            "neha",
            "operator",
            "model",
            "add",
            &provider_id,
            "deepseek-chat",
            "--display-name",
            "DeepSeek Free",
            "--free",
            "--publish",
        ])
        .expect("model add");
        assert!(matches!(
            add_model.command,
            Top::Operator {
                command: OperatorCommand::Model {
                    command: OperatorModelCommand::Add {
                        free: true,
                        publish: true,
                        ..
                    },
                },
            }
        ));

        let remove_model = Cli::try_parse_from(["neha", "operator", "model", "remove", "hm-1"])
            .expect("model remove");
        assert!(matches!(
            remove_model.command,
            Top::Operator {
                command: OperatorCommand::Model {
                    command: OperatorModelCommand::Remove { .. },
                },
            }
        ));
    }
}
