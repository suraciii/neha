//! Vault CLI commands, secret prompts, and terminal output.

//! The `neha vault` command family.

use std::collections::BTreeMap;
use std::io::IsTerminal as _;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, anyhow, bail};
use clap::{Args, Subcommand};
use neha::id::Id;
use neha::surface::{CommandCall, VaultGrant, VaultSecret, VaultSet, VaultSubmission, VaultUpdate};
use neha::vault::{
    VaultBots, VaultFieldSpec, VaultFieldType, VaultKind, VaultSchema, VaultTemplate, VaultVariable,
};
use neha_space::commands::responses::{
    VaultDeclineResult, VaultEntry, VaultEntryResult, VaultList, VaultRequest, VaultSubmitResult,
    VaultUse,
};

use super::{credential_card, prompt_vault_value, submitted_line, visible_text};
use crate::client::{self, Credential};

#[derive(Subcommand)]
pub(super) enum VaultCommand {
    /// List your Vault entries.
    ///
    /// Each row names the entry, its label, template, name, hint, Bots, public
    /// values, delivery variables, and last use.
    List,
    /// List the credential requests waiting for you.
    Requests,
    /// Save a credential entry.
    ///
    /// The secret fields come from `--secret-file` or, for a single-value
    /// secret, `NEHA_VAULT_VALUE` or a prompt that hides the input at a
    /// terminal; they are never arguments. The legacy `set <kind> <name>` form
    /// is still accepted for a `secret` entry.
    Set(VaultSetArgs),
    /// Change one of your Vault entries' label, hint, public fields, or Bots.
    ///
    /// The entry's name never changes: it is the shell variable a Bot reads and
    /// the name its tools use. An edit names at least one change.
    Edit(VaultEditArgs),
    /// Replace secret fields of one of your Vault entries.
    ///
    /// The single value comes from `NEHA_VAULT_VALUE` or a prompt that hides
    /// the input at a terminal; a structured entry's secret fields come from
    /// `--secret-file` or hidden prompts. Neither is ever an argument.
    Replace(VaultReplaceArgs),
    /// Remove one of your Vault entries.
    Remove {
        /// The entry identifier.
        entry: Id,
    },
    /// Submit a value for a waiting credential request.
    ///
    /// The secret fields come from `--secret-file` or, for a single-value
    /// secret, `NEHA_VAULT_VALUE` or a prompt that hides the input at a
    /// terminal; they are never arguments. `--grant-entry` answers with an
    /// entry you already hold instead of a new value.
    Submit(VaultSubmitArgs),
    /// Decline a waiting credential request; the Run continues without it.
    Decline {
        /// The request identifier, as `neha vault requests` or a waiting
        /// `neha chat send` printed it.
        request: Id,
    },
}

/// The parameters of `neha vault set`.
#[derive(Args)]
pub(super) struct VaultSetArgs {
    /// The name a tool names and a secret's variables derive from: lower-case
    /// letters, digits, and dashes. The legacy form names the kind first.
    #[arg(value_name = "NAME", num_args = 1..=2, required = true)]
    names: Vec<String>,
    /// The text you read for the entry.
    #[arg(long)]
    label: String,
    /// When a Bot should use the entry.
    #[arg(long)]
    hint: String,
    /// The shape of the entry: secret, ssh, login, database, or custom.
    #[arg(long, value_parser = parse_vault_template, value_name = "TEMPLATE")]
    template: Option<VaultTemplate>,
    /// Set one non-secret field, as KEY=VALUE; repeatable.
    #[arg(long = "field", value_name = "KEY=VALUE")]
    field: Vec<String>,
    /// Read one secret field from a file, as KEY=PATH; repeatable. The content
    /// is never printed.
    #[arg(long = "secret-file", value_name = "KEY=PATH")]
    secret_file: Vec<String>,
    /// The local JSON schema of a custom entry.
    #[arg(long = "schema-file", value_name = "PATH")]
    schema_file: Option<PathBuf>,
    /// Offer the entry to every Bot.
    #[arg(long = "all-bots", conflicts_with = "bot")]
    all_bots: bool,
    /// Offer the entry to this Bot, repeatable; replaces the recorded list.
    #[arg(long = "bot", value_name = "BOT")]
    bot: Vec<Id>,
}

/// The parameters of `neha vault edit`.
#[derive(Args)]
pub(super) struct VaultEditArgs {
    /// The entry identifier.
    entry: Id,
    /// The new label you read for the entry.
    #[arg(long)]
    label: Option<String>,
    /// The new hint that tells a Bot when to use the entry.
    #[arg(long)]
    hint: Option<String>,
    /// Change one non-secret field, as KEY=VALUE; repeatable.
    #[arg(long = "field", value_name = "KEY=VALUE")]
    field: Vec<String>,
    /// Offer the entry to every Bot.
    #[arg(long = "all-bots", conflicts_with = "bot")]
    all_bots: bool,
    /// Offer the entry to this Bot, repeatable; replaces the recorded list.
    #[arg(long = "bot", value_name = "BOT")]
    bot: Vec<Id>,
}

/// The parameters of `neha vault replace`.
#[derive(Args)]
pub(super) struct VaultReplaceArgs {
    /// The entry identifier.
    entry: Id,
    /// Replace one secret field from a file, as KEY=PATH; repeatable. The
    /// content is never printed. A single-value entry names `value`.
    #[arg(long = "secret-file", value_name = "KEY=PATH")]
    secret_file: Vec<String>,
}

/// The parameters of `neha vault submit`.
#[derive(Args)]
pub(super) struct VaultSubmitArgs {
    /// The request identifier, as `neha vault requests` or a waiting
    /// `neha chat send` printed it.
    request: Id,
    /// Answer with an entry you already hold instead of a new value.
    #[arg(long = "grant-entry", value_name = "ENTRY_ID")]
    grant_entry: Option<Id>,
    /// Keep the entry granted to the requesting Bot beyond this Run.
    #[arg(long, conflicts_with = "ephemeral")]
    persistent: bool,
    /// Keep a newly saved entry only for the requesting Run; with
    /// `--grant-entry`, grant the entry to this Run alone.
    #[arg(long)]
    ephemeral: bool,
    /// Set one non-secret field, as KEY=VALUE; repeatable.
    #[arg(long = "field", value_name = "KEY=VALUE")]
    field: Vec<String>,
    /// Read one secret field from a file, as KEY=PATH; repeatable. The content
    /// is never printed.
    #[arg(long = "secret-file", value_name = "KEY=PATH")]
    secret_file: Vec<String>,
}

/// Parses the kind the legacy `neha vault set <kind> <name>` form names.
///
/// The whole Vault vocabulary is accepted here; the command refuses a kind this
/// build cannot store, so the refusal can name the one it can.
fn parse_vault_kind(value: &str) -> Result<VaultKind> {
    value
        .parse()
        .map_err(|error: neha::vault::UnknownVaultKind| {
            anyhow!("{error}; a Vault entry kind is key, login, card, contact, or secret")
        })
}

/// Parses the template `neha vault set --template` names.
fn parse_vault_template(value: &str) -> Result<VaultTemplate> {
    value
        .parse::<VaultTemplate>()
        .map_err(|error: neha::vault::UnknownVaultTemplate| {
            anyhow!("{error}; a Vault template is secret, ssh, login, database, or custom")
        })
}

/// Refuses a Vault kind this build cannot store.
///
/// Only a `secret` kind has an exit: every built-in template is a secret with
/// its own schema.
fn accept_vault_kind(kind: VaultKind) -> Result<()> {
    if kind.is_usable() {
        return Ok(());
    }
    bail!(
        "`neha vault set` saves a secret entry; this build cannot store a {kind} Vault entry. \
         Pass `<name> --template <secret|ssh|login|database|custom>` to shape the entry instead"
    )
}

/// Lists Vault entries and credential requests, saves, edits, replaces the
/// value of, removes, and declines entries, and answers a waiting credential
/// request.
pub(super) async fn run(command: VaultCommand) -> Result<()> {
    let credential = Credential::load()?;
    match command {
        VaultCommand::List => {
            let list: VaultList =
                client::command_typed(&credential, CommandCall::VaultList { chat: None }).await?;
            for row in vault_entry_rows(&list) {
                println!("{row}");
            }
        }
        VaultCommand::Requests => {
            let list: VaultList =
                client::command_typed(&credential, CommandCall::VaultList { chat: None }).await?;
            for row in vault_request_rows(&list) {
                println!("{row}");
            }
        }
        VaultCommand::Set(args) => {
            let (shown, set) = vault_set(args, interactive_input())?;
            let result: VaultEntryResult =
                client::command_typed(&credential, CommandCall::VaultSet(set)).await?;
            println!("Saved Vault entry {} ({shown}).", result.entry);
        }
        VaultCommand::Edit(args) => {
            let update = vault_update(&credential, args).await?;
            let result: VaultEntryResult =
                client::command_typed(&credential, CommandCall::VaultUpdate(update)).await?;
            println!("Updated Vault entry {}.", result.entry);
        }
        VaultCommand::Replace(args) => {
            let call = vault_replace(&credential, args).await?;
            let result: VaultEntryResult = client::command_typed(&credential, call).await?;
            println!("Replaced the value of Vault entry {}.", result.entry);
        }
        VaultCommand::Remove { entry } => {
            let result: VaultEntryResult =
                client::command_typed(&credential, CommandCall::VaultRemove { entry }).await?;
            println!("Removed Vault entry {}.", result.entry);
        }
        VaultCommand::Submit(args) => {
            let request = args.request;
            let call = vault_submit(&credential, args).await?;
            let result: VaultSubmitResult = client::command_typed(&credential, call).await?;
            println!("{}", submitted_line(&result, request)?);
        }
        VaultCommand::Decline { request } => {
            let result: VaultDeclineResult =
                client::command_typed(&credential, CommandCall::VaultDecline { request }).await?;
            match result {
                VaultDeclineResult::Expired { .. } => {
                    bail!("Credential request {request} expired; the Run no longer waits for it.")
                }
                VaultDeclineResult::Declined { run, .. } => println!(
                    "Declined credential request {request}; run {run} continues without it."
                ),
            }
        }
    }

    Ok(())
}

/// Reads the name and legacy kind `neha vault set` names.
///
/// The legacy form names a kind before the name; the new form names the name
/// alone. The kind is always `secret` in this build, so a legacy non-secret
/// kind is refused before a value is asked for.
fn vault_set_name(names: &[String]) -> Result<(String, VaultKind)> {
    match names {
        [name] => Ok((name.clone(), VaultKind::Secret)),
        [kind, name] => {
            let kind: VaultKind = parse_vault_kind(kind)?;
            accept_vault_kind(kind)?;
            Ok((name.clone(), kind))
        }
        _ => bail!("`neha vault set` takes a name, or the legacy form `<kind> <name>`"),
    }
}

/// The Bots a set or edit names, or `None` to keep the recorded list.
fn vault_bots(all_bots: bool, bots: Vec<Id>) -> Option<VaultBots> {
    if all_bots {
        Some(VaultBots::All)
    } else if bots.is_empty() {
        None
    } else {
        Some(VaultBots::Chosen(bots))
    }
}

/// Builds the `vault_set` one `neha vault set` sends, and the text that names
/// it.
///
/// A single-value secret whose value comes from the environment or a prompt
/// keeps the legacy shape (`value` alone), so a record written by this build
/// reads like one written before schemas existed. Every structured entry sends
/// its template, schema, public values, secret values, and Bots.
fn vault_set(args: VaultSetArgs, interactive: bool) -> Result<(String, VaultSet)> {
    let template = match (args.template, args.schema_file.is_some()) {
        (Some(template), _) => template,
        (None, true) => VaultTemplate::Custom,
        (None, false) => VaultTemplate::Secret,
    };
    let (name, kind) = vault_set_name(&args.names)?;
    let schema = vault_schema(template, args.schema_file.as_deref())?;
    let bots = vault_bots(args.all_bots, args.bot);
    let field_pairs = parse_pairs(&args.field, "--field")?;
    let secret_pairs = parse_pairs(&args.secret_file, "--secret-file")?;

    // A plain secret with no structured input keeps the legacy single-value
    // shape, so the environment source works exactly as it always has.
    let structured =
        template != VaultTemplate::Secret || !field_pairs.is_empty() || !secret_pairs.is_empty();
    if !structured {
        let value = vault_value(&format!("Vault value for {name}: "))?;
        return Ok((
            format!("{name}, {template}"),
            VaultSet {
                kind,
                name,
                label: args.label,
                hint: args.hint,
                value: Some(value.into()),
                template: None,
                schema: None,
                values: None,
                secrets: None,
                bots,
            },
        ));
    }

    let mut public = public_values(&schema, &field_pairs)?;
    let mut secret_texts = secret_values(&schema, &secret_pairs)?;
    fill_missing_public(&schema, &mut public, interactive)?;
    fill_missing_secrets(&schema, &mut secret_texts, interactive)?;
    schema
        .check_values(&public, &secret_texts)
        .map_err(|error| anyhow!("{error}"))?;
    let secrets = secret_texts
        .into_iter()
        .map(|(key, value)| (key, VaultSecret::from(value)))
        .collect();
    let custom = template == VaultTemplate::Custom;
    Ok((
        format!("{name}, {template}"),
        VaultSet {
            kind,
            name,
            label: args.label,
            hint: args.hint,
            value: None,
            template: Some(template),
            schema: custom.then(|| Box::new(schema)),
            values: Some(public),
            secrets: Some(secrets),
            bots,
        },
    ))
}

/// Reads the schema a template names, or the local JSON schema of a custom
/// entry.
fn vault_schema(template: VaultTemplate, schema_file: Option<&Path>) -> Result<VaultSchema> {
    match (template, schema_file) {
        (VaultTemplate::Custom, Some(path)) => {
            let text = std::fs::read_to_string(path)
                .with_context(|| format!("cannot read the schema file {}", path.display()))?;
            let schema: VaultSchema = serde_json::from_str(&text).with_context(|| {
                format!("the schema file {} is not a Vault schema", path.display())
            })?;
            schema.check().with_context(|| {
                format!(
                    "the schema file {} is not a valid Vault schema",
                    path.display()
                )
            })?;
            Ok(schema)
        }
        (VaultTemplate::Custom, None) => bail!("`--template custom` needs `--schema-file <path>`"),
        (_, Some(_)) => bail!(
            "`--schema-file` names the schema of a custom entry; pass `--template custom` or \
             leave `--template` out"
        ),
        (template, None) => Ok(template
            .schema()
            .expect("a built-in template owns its schema")),
    }
}

/// Splits repeated `KEY=VALUE` options into pairs.
fn parse_pairs(pairs: &[String], flag: &str) -> Result<Vec<(String, String)>> {
    pairs
        .iter()
        .map(|pair| {
            let Some((key, value)) = pair.split_once('=') else {
                bail!("`{flag}` takes KEY=VALUE (a secret file is KEY=PATH), not {pair:?}");
            };
            if key.is_empty() {
                bail!("`{flag}` names the key before `=`: {pair:?}");
            }
            Ok((key.to_owned(), value.to_owned()))
        })
        .collect()
}

/// Turns `--field` pairs into the schema's non-secret values.
fn public_values(
    schema: &VaultSchema,
    pairs: &[(String, String)],
) -> Result<BTreeMap<String, serde_json::Value>> {
    let mut values = BTreeMap::new();
    for (key, text) in pairs {
        let field = schema.field(key).ok_or_else(|| {
            anyhow!("the Vault schema has no field {key:?}; its fields are named by its template")
        })?;
        if field.secret {
            bail!("the Vault field {key:?} is secret; give it with --secret-file {key}=<path>");
        }
        let value = public_value(key, field, text)?;
        if values.insert(key.clone(), value).is_some() {
            bail!("the Vault field {key:?} is named once");
        }
    }
    Ok(values)
}

/// Converts one `--field` text into the JSON value its field's type names.
fn public_value(key: &str, field: &VaultFieldSpec, text: &str) -> Result<serde_json::Value> {
    Ok(match field.field_type {
        VaultFieldType::String => serde_json::Value::String(text.to_owned()),
        VaultFieldType::Integer => serde_json::Value::from(
            text.parse::<i64>()
                .map_err(|_| anyhow!("the Vault field {key:?} is a whole number"))?,
        ),
        VaultFieldType::Number => {
            let number = text
                .parse::<f64>()
                .map_err(|_| anyhow!("the Vault field {key:?} is a number"))?;
            if !number.is_finite() {
                bail!("the Vault field {key:?} is a number");
            }
            serde_json::json!(number)
        }
        VaultFieldType::Boolean => match text {
            "true" => serde_json::Value::Bool(true),
            "false" => serde_json::Value::Bool(false),
            _ => bail!("the Vault field {key:?} is true or false"),
        },
    })
}

/// Reads `--secret-file` pairs into the schema's secret values.
fn secret_values(
    schema: &VaultSchema,
    pairs: &[(String, String)],
) -> Result<BTreeMap<String, String>> {
    let mut values = BTreeMap::new();
    for (key, path) in pairs {
        let field = schema.field(key).ok_or_else(|| {
            anyhow!("the Vault schema has no field {key:?}; its fields are named by its template")
        })?;
        if !field.secret {
            bail!("the Vault field {key:?} is not secret; give it with --field {key}=<value>");
        }
        let text = secret_file_text(path)?;
        // A single-line secret written with a trailing newline (as `echo`
        // does) is stored without it; a multiline secret keeps every byte.
        let text = if field.is_file() {
            text
        } else {
            text.trim_end_matches(['\r', '\n']).to_owned()
        };
        if text.is_empty() {
            bail!("the secret file for {key:?} holds no value");
        }
        if values.insert(key.clone(), text).is_some() {
            bail!("the Vault field {key:?} is named once");
        }
    }
    Ok(values)
}

/// Reads one secret file as UTF-8 text, without ever printing its content.
fn secret_file_text(path: &str) -> Result<String> {
    let path = Path::new(path);
    let bytes = std::fs::read(path)
        .with_context(|| format!("cannot read the secret file {}", path.display()))?;
    String::from_utf8(bytes)
        .with_context(|| format!("the secret file {} is not UTF-8 text", path.display()))
}

/// Fills the required non-secret fields a terminal asks for.
///
/// A script names every required public field with `--field`; without a
/// terminal the command refuses instead of reading nothing.
fn fill_missing_public(
    schema: &VaultSchema,
    values: &mut BTreeMap<String, serde_json::Value>,
    interactive: bool,
) -> Result<()> {
    let missing: Vec<String> = schema
        .required
        .iter()
        .filter(|key| {
            schema
                .field(key)
                .is_some_and(|field| !field.secret && !values.contains_key(*key))
        })
        .cloned()
        .collect();
    if missing.is_empty() {
        return Ok(());
    }
    if !interactive {
        bail!(
            "the credential needs the public field(s) {}; set --field <field>=<value> \
             when stdin is not a terminal",
            missing.join(", ")
        );
    }
    for key in missing {
        let field = schema
            .field(&key)
            .expect("a required field is declared by its schema");
        let Some(text) = prompt_public_value(&key, field)? else {
            bail!("the Vault field {key:?} is required");
        };
        values.insert(key.clone(), public_value(&key, field, &text)?);
    }
    Ok(())
}

/// Fills the secret fields no `--secret-file` named.
///
/// A single-value secret also accepts `NEHA_VAULT_VALUE`, the environment
/// source a script has always used. A terminal asks for each remaining secret
/// with hidden input; without one, the command refuses and names the file
/// option instead of reading nothing.
fn fill_missing_secrets(
    schema: &VaultSchema,
    values: &mut BTreeMap<String, String>,
    interactive: bool,
) -> Result<()> {
    if schema.is_single_value()
        && !values.contains_key("value")
        && let Some(value) = vault_value_environment()?
    {
        values.insert("value".to_owned(), value);
    }
    if interactive {
        for (key, field) in schema.secret_fields() {
            if values.contains_key(key) {
                continue;
            }
            let required = schema.required.iter().any(|required| required == key);
            let prompt = format!(
                "{} ({key}{}): ",
                field.title,
                if required {
                    ", required"
                } else {
                    ", leave it empty to skip"
                }
            );
            if let Some(value) = prompt_vault_value(&prompt)? {
                values.insert(key.to_owned(), value);
            }
        }
        return Ok(());
    }
    let missing: Vec<&str> = schema
        .required
        .iter()
        .filter(|key| {
            schema.field(key).is_some_and(|field| field.secret) && !values.contains_key(*key)
        })
        .map(String::as_str)
        .collect();
    if !missing.is_empty() {
        bail!(
            "the credential needs the secret field(s) {}; set --secret-file <field>=<path> \
             when stdin is not a terminal",
            missing.join(", ")
        );
    }
    if values.is_empty() {
        bail!(
            "a Vault entry carries at least one secret value; set --secret-file <field>=<path> \
             when stdin is not a terminal (a single-value secret also accepts NEHA_VAULT_VALUE)"
        );
    }
    Ok(())
}

/// Asks for one non-secret field at a terminal.
fn prompt_public_value(key: &str, field: &VaultFieldSpec) -> Result<Option<String>> {
    use std::io::Write as _;

    let hint = match &field.default {
        Some(default) => format!(" [{}]", public_value_text(default)),
        None => String::new(),
    };
    print!("{} ({key}){hint}: ", field.title);
    std::io::stdout()
        .flush()
        .context("cannot write the Vault prompt")?;
    let mut line = String::new();
    std::io::stdin()
        .read_line(&mut line)
        .context("cannot read the Vault value")?;
    let line = line.trim_end_matches(['\r', '\n']);

    Ok((!line.is_empty()).then(|| line.to_owned()))
}

/// Builds the `vault_update` an edit sends.
///
/// Only the fields the command named change; an edit that names none is
/// refused here rather than sent as a command the Space would refuse anyway.
fn vault_edit(
    entry: Id,
    label: Option<String>,
    hint: Option<String>,
    values: Option<BTreeMap<String, serde_json::Value>>,
    all_bots: bool,
    bot: Vec<Id>,
) -> Result<VaultUpdate> {
    if label.is_none() && hint.is_none() && values.is_none() && !all_bots && bot.is_empty() {
        bail!("a Vault edit changes --label, --hint, --field, --all-bots, or --bot");
    }
    let bots = if all_bots {
        Some(VaultBots::All)
    } else if bot.is_empty() {
        None
    } else {
        Some(VaultBots::Chosen(bot))
    };

    Ok(VaultUpdate {
        entry,
        label,
        hint,
        bots,
        values,
        expected_bots: None,
    })
}

/// Reads the entry an edit changes and builds the `vault_update` it sends.
///
/// The command carries the Bots the edit read, so an edit raced by another
/// writer is refused instead of overwriting the newer list.
async fn vault_update(credential: &Credential, args: VaultEditArgs) -> Result<VaultUpdate> {
    let entry = vault_entry_view(credential, args.entry).await?;
    let values = if args.field.is_empty() {
        None
    } else {
        let schema = entry_schema(&entry).with_context(|| {
            format!(
                "Vault entry {} holds a single value; it has no public field to change",
                args.entry
            )
        })?;
        let values = public_values(&schema, &parse_pairs(&args.field, "--field")?)?;
        schema
            .check_public_patch(&values)
            .map_err(|error| anyhow!("{error}"))?;
        Some(values)
    };

    let mut update = vault_edit(
        args.entry,
        args.label,
        args.hint,
        values,
        args.all_bots,
        args.bot,
    )?;
    update.expected_bots = Some(entry.bots.clone());
    Ok(update)
}

/// Reads one of the caller's Vault entries.
async fn vault_entry_view(credential: &Credential, entry: Id) -> Result<VaultEntry> {
    let list: VaultList =
        client::command_typed(credential, CommandCall::VaultList { chat: None }).await?;
    list.entries
        .into_iter()
        .find(|view| view.entry == entry)
        .with_context(|| format!("Vault entry {entry} is not found in your Vault"))
}

/// The schema an entry stores, when it is a structured entry.
fn entry_schema(entry: &VaultEntry) -> Option<VaultSchema> {
    entry
        .schema
        .clone()
        .or_else(|| entry.template.and_then(VaultTemplate::schema))
}

/// Builds the `vault_replace` one `neha vault replace` sends.
///
/// A single-value entry keeps the legacy shape and its environment or prompt
/// source. A structured entry replaces only the secret fields the command
/// names, so a partial replacement keeps the rest.
async fn vault_replace(credential: &Credential, args: VaultReplaceArgs) -> Result<CommandCall> {
    let entry = vault_entry_view(credential, args.entry).await?;
    let label = visible_text(&entry.label);
    let name = visible_text(&entry.name);
    let pairs = parse_pairs(&args.secret_file, "--secret-file")?;
    let schema = entry_schema(&entry);
    let interactive = interactive_input();
    // Only a record written before templates existed holds the legacy single
    // `value`; a `secret` template stores the same one value as a secret field.
    let legacy = entry.template.is_none() && entry.schema.is_none();

    if legacy {
        let value = if pairs.is_empty() {
            // Name the entry in the prompt: a value is written once, and the
            // User checks which entry receives it before typing it.
            vault_value(&format!("New value for {label} ({name}): "))?
        } else if pairs.len() == 1 && pairs[0].0 == "value" {
            let text = secret_file_text(&pairs[0].1)?;
            let text = text.trim_end_matches(['\r', '\n']).to_owned();
            if text.is_empty() {
                bail!("the secret file holds no value");
            }
            text
        } else {
            bail!(
                "Vault entry {} holds a single value; pass `--secret-file value=<path>` or \
                 NEHA_VAULT_VALUE",
                args.entry
            );
        };
        return Ok(CommandCall::VaultReplace {
            entry: args.entry,
            value: Some(value.into()),
            secrets: None,
        });
    }

    let schema = schema.expect("a structured entry names its schema");
    let mut secret_texts = secret_values(&schema, &pairs)?;
    if schema.is_single_value() {
        // The one secret keeps the environment source a script has always
        // used; a hidden prompt fills it at a terminal.
        fill_missing_secrets(&schema, &mut secret_texts, interactive)?;
    } else if interactive {
        for (key, field) in schema.secret_fields() {
            if secret_texts.contains_key(key) {
                continue;
            }
            let prompt = format!("New {} ({key}; leave it empty to keep it): ", field.title);
            if let Some(value) = prompt_vault_value(&prompt)? {
                secret_texts.insert(key.to_owned(), value);
            }
        }
    } else if secret_texts.is_empty() {
        bail!(
            "replace a structured Vault entry with --secret-file <field>=<path> when stdin is \
             not a terminal; NEHA_VAULT_VALUE fills only a single value"
        );
    }
    if secret_texts.is_empty() {
        bail!("a Vault replacement changes at least one secret field");
    }

    Ok(CommandCall::VaultReplace {
        entry: args.entry,
        value: None,
        secrets: Some(
            secret_texts
                .into_iter()
                .map(|(key, value)| (key, VaultSecret::from(value)))
                .collect(),
        ),
    })
}

/// Builds the Vault answer one `neha vault submit` sends.
///
/// The card is printed before anything is asked for, so the User checks what
/// they answer. A legacy single-value answer that is saved for good keeps the
/// old `vault_submit` shape, which a Space from before schemas understands; a
/// grant, a schema-shaped answer, or a one-off save uses `vault_submit_scoped`,
/// which such a Space refuses outright instead of ignoring its scope.
async fn vault_submit(credential: &Credential, args: VaultSubmitArgs) -> Result<CommandCall> {
    let card = credential_card(credential, args.request).await?;
    println!("{}", card.render());
    let field_pairs = parse_pairs(&args.field, "--field")?;
    let secret_pairs = parse_pairs(&args.secret_file, "--secret-file")?;

    if let Some(entry) = args.grant_entry {
        // A grant answers with an entry the User already holds, so it takes no
        // value. `--ephemeral` keeps the grant to this Run; it does not save a
        // one-off entry, so the scoped command carries no one-off marker.
        if !field_pairs.is_empty() || !secret_pairs.is_empty() {
            bail!(
                "`--grant-entry` answers with an entry you already hold; it takes no `--field` \
                 or `--secret-file`"
            );
        }
        return Ok(CommandCall::VaultSubmitScoped(VaultSubmission {
            request: args.request,
            value: None,
            secrets: None,
            values: None,
            grant: Some(VaultGrant {
                entry,
                persistent: !args.ephemeral,
            }),
            ephemeral: false,
        }));
    }
    if args.persistent {
        bail!(
            "`--persistent` belongs to `--grant-entry`; a newly saved entry is saved to your \
             Vault unless `--ephemeral` names this Run alone"
        );
    }

    if card.is_legacy() {
        if !field_pairs.is_empty() {
            bail!(
                "the credential request {} asks for one value; it has no public field to fill \
                 with `--field`",
                args.request
            );
        }
        // The request a record written before templates existed holds: its one
        // value comes from a named file, the environment, or a hidden prompt.
        let value = vault_submit_value(&card.prompt(), &secret_pairs)?;
        if args.ephemeral {
            return Ok(CommandCall::VaultSubmitScoped(VaultSubmission {
                request: args.request,
                value: Some(value.into()),
                secrets: None,
                values: None,
                grant: None,
                ephemeral: true,
            }));
        }
        return Ok(CommandCall::VaultSubmit {
            request: args.request,
            value: value.into(),
        });
    }
    let Some(schema) = card.schema() else {
        bail!(
            "the credential request {} names no schema, so it cannot be filled from fields",
            args.request
        );
    };

    let mut values = card.defaults().cloned().unwrap_or_default();
    for (key, value) in public_values(&schema, &field_pairs)? {
        values.insert(key, value);
    }
    let interactive = interactive_input();
    fill_missing_public(&schema, &mut values, interactive)?;
    let mut secret_texts = secret_values(&schema, &secret_pairs)?;
    fill_missing_secrets(&schema, &mut secret_texts, interactive)?;
    schema
        .check_values(&values, &secret_texts)
        .map_err(|error| anyhow!("{error}"))?;
    let values = Some(values).filter(|values| !values.is_empty());

    Ok(CommandCall::VaultSubmitScoped(VaultSubmission {
        request: args.request,
        value: None,
        secrets: Some(
            secret_texts
                .into_iter()
                .map(|(key, value)| (key, VaultSecret::from(value)))
                .collect(),
        ),
        values,
        grant: None,
        ephemeral: args.ephemeral,
    }))
}

/// The one value a legacy credential request takes.
///
/// A `--secret-file value=<path>` names the value the command sends, so the
/// environment never supplies a different one. Without it the value comes from
/// the environment or a hidden prompt.
fn vault_submit_value(prompt: &str, secret_pairs: &[(String, String)]) -> Result<String> {
    match secret_pairs {
        [] => vault_value(prompt),
        [(key, path)] if key == "value" => {
            let text = secret_file_text(path)?;
            let text = text.trim_end_matches(['\r', '\n']).to_owned();
            if text.is_empty() {
                bail!("the secret file holds no value");
            }
            Ok(text)
        }
        _ => bail!(
            "the credential request asks for one single value; pass \
             `--secret-file value=<path>` or NEHA_VAULT_VALUE"
        ),
    }
}

/// One row per Vault entry: entry, label, template, name, hint, Bots, public
/// values, delivery variables, and state.
fn vault_entry_rows(list: &VaultList) -> Vec<String> {
    list.entries.iter().map(vault_entry_row).collect()
}

/// Formats one Vault entry as a single line.
///
/// An entry whose sealed value the Space cannot read is marked as needing
/// attention: its other fields still print, and replacing the value repairs it.
/// The line ends with when a Bot last used the entry, or that it never did. No
/// secret value or reason appears.
fn vault_entry_row(entry: &VaultEntry) -> String {
    let mut row = format!(
        "{}  {}  {}  {}  {}  {}",
        entry.entry,
        visible_text(&entry.label),
        vault_template_label(entry),
        visible_text(&entry.name),
        visible_text(&entry.hint),
        vault_bots_label(&entry.bots),
    );
    if let Some(values) = vault_values_label(&entry.values) {
        row.push_str("  ");
        row.push_str(&values);
    }
    if let Some(variables) = vault_variables_label(&entry.variables) {
        row.push_str("  ");
        row.push_str(&variables);
    }
    if !entry.readable {
        row.push_str("  needs attention");
    }
    row.push_str("  ");
    row.push_str(&vault_last_used_label(entry.last_used.as_ref()));

    row
}

/// The template one Vault entry names.
///
/// A record written before templates existed holds a single value, which is
/// the `secret` template.
fn vault_template_label(entry: &VaultEntry) -> &'static str {
    match entry.template {
        Some(template) => template.as_str(),
        None if entry.schema.is_some() => "custom",
        None => "secret",
    }
}

/// One entry's public values as `key=value` pairs, when it holds any.
fn vault_values_label(values: &BTreeMap<String, serde_json::Value>) -> Option<String> {
    if values.is_empty() {
        return None;
    }
    Some(
        values
            .iter()
            .map(|(key, value)| format!("{key}={}", public_value_text(value)))
            .collect::<Vec<_>>()
            .join(", "),
    )
}

/// One entry's delivery variables, naming whether each is a value or a file.
fn vault_variables_label(variables: &[VaultVariable]) -> Option<String> {
    if variables.is_empty() {
        return None;
    }
    Some(
        variables
            .iter()
            .map(|variable| {
                format!(
                    "{} {}",
                    if variable.file { "file_env" } else { "env" },
                    variable.variable
                )
            })
            .collect::<Vec<_>>()
            .join(", "),
    )
}

/// Renders one JSON value for a terminal line.
pub(super) fn public_value_text(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::String(text) => visible_text(text),
        value => value.to_string(),
    }
}

/// The way one Vault entry says when a Bot last used it.
///
/// The timestamp is the Space's RFC 3339 UTC instant. The Bot's current name
/// follows when the record still holds that Bot; a removed Bot leaves the
/// timestamp alone.
fn vault_last_used_label(last_used: Option<&VaultUse>) -> String {
    let Some(last_used) = last_used else {
        return "never used".to_owned();
    };
    let at = &last_used.at;

    match last_used.bot_name.as_deref() {
        Some(name) => format!("last used {at} by {}", visible_text(name)),
        None => format!("last used {at}"),
    }
}

/// The way one Vault entry says which Bots may use it.
fn vault_bots_label(bots: &VaultBots) -> String {
    match bots {
        VaultBots::All => "bots all".to_owned(),
        VaultBots::Chosen(bots) => format!(
            "bots {}",
            bots.iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(",")
        ),
    }
}

/// One row per pending credential request: request, Bot, Chat, label, purpose,
/// and the template and defaults a structured request carries.
fn vault_request_rows(list: &VaultList) -> Vec<String> {
    list.requests.iter().map(vault_request_row).collect()
}

/// Formats one credential request as a single line.
fn vault_request_row(request: &VaultRequest) -> String {
    let mut row = format!(
        "{}  bot {}  chat {}  {}  {}",
        request.request,
        request.bot,
        request.chat,
        visible_text(&request.label),
        visible_text(&request.purpose),
    );
    match request.template {
        Some(template) => {
            row.push_str("  template ");
            row.push_str(template.as_str());
        }
        None if request.schema.is_some() => row.push_str("  template custom"),
        None => {}
    }
    if let Some(defaults) = &request.defaults
        && let Some(defaults) = vault_values_label(defaults)
    {
        row.push_str("  defaults ");
        row.push_str(&defaults);
    }

    row
}

/// Whether a command may read the User's input from a terminal.
fn interactive_input() -> bool {
    std::io::stdin().is_terminal()
}

/// The value a Vault command sends: the environment's, or a hidden prompt's.
///
/// A value argument would outlive the command in a shell history and a process
/// listing, so the environment is its only non-interactive source. The value is
/// returned as written: a secret is never trimmed or rewritten.
fn vault_value(prompt: &str) -> Result<String> {
    if let Some(value) = vault_value_environment()? {
        return Ok(value);
    }
    if !std::io::stdin().is_terminal() {
        bail!("a Vault value needs NEHA_VAULT_VALUE when stdin is not a terminal");
    }
    prompt_vault_value(prompt)?.context("a Vault value is not empty")
}

/// The value `NEHA_VAULT_VALUE` carries, when the environment carries one.
fn vault_value_environment() -> Result<Option<String>> {
    match std::env::var("NEHA_VAULT_VALUE") {
        Ok(value) if value.is_empty() => bail!("NEHA_VAULT_VALUE is empty"),
        Ok(value) => Ok(Some(value)),
        Err(std::env::VarError::NotPresent) => Ok(None),
        Err(error) => bail!("NEHA_VAULT_VALUE is not usable: {error}"),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use clap::Parser as _;
    use neha::id::Id;
    use neha::vault::{VaultFieldSpec, VaultFieldType, VaultSchema, VaultTemplate};
    use neha_space::commands::responses::{VaultEntry, VaultRequest, VaultUse};

    use super::super::{Cli, Top};
    use super::{
        VaultCommand, VaultSetArgs, accept_vault_kind, parse_pairs, parse_vault_kind,
        parse_vault_template, public_value, public_values, vault_edit, vault_entry_row,
        vault_request_row, vault_schema, vault_set, vault_submit_value,
    };
    use neha::surface::VaultUpdate;
    use neha::vault::{VaultBots, VaultKind};

    /// Parses a CLI command line.
    fn parse(args: &[&str]) -> Top {
        Cli::try_parse_from(std::iter::once("neha").chain(args.iter().copied()))
            .unwrap()
            .command
    }

    /// Writes one file and returns its path.
    fn write(directory: &tempfile::TempDir, name: &str, content: &str) -> String {
        let path = directory.path().join(name);
        std::fs::write(&path, content).unwrap();
        path.display().to_string()
    }

    #[test]
    fn the_vault_commands_parse_their_contract_shapes() {
        let entry = Id::new();
        let request = Id::new();

        assert!(matches!(
            parse(&["vault", "list"]),
            Top::Vault {
                command: VaultCommand::List
            }
        ));
        assert!(matches!(
            parse(&["vault", "requests"]),
            Top::Vault {
                command: VaultCommand::Requests
            }
        ));

        // `vault set` names its name as an argument and its text as options;
        // the legacy form still names a kind first.
        match parse(&[
            "vault",
            "set",
            "site-api-key",
            "--label",
            "Deploy key",
            "--hint",
            "Use it for deploys",
        ]) {
            Top::Vault {
                command:
                    VaultCommand::Set(VaultSetArgs {
                        names, label, hint, ..
                    }),
            } => {
                assert_eq!(names, ["site-api-key"]);
                assert_eq!(label, "Deploy key");
                assert_eq!(hint, "Use it for deploys");
            }
            _ => panic!("vault set did not parse its contract shape"),
        }
        match parse(&[
            "vault",
            "set",
            "secret",
            "site-api-key",
            "--label",
            "Deploy key",
            "--hint",
            "Use it",
        ]) {
            Top::Vault {
                command: VaultCommand::Set(VaultSetArgs { names, .. }),
            } => assert_eq!(names, ["secret", "site-api-key"]),
            _ => panic!("the legacy vault set form did not parse"),
        }

        // The structured options all parse.
        match parse(&[
            "vault",
            "set",
            "prod-bastion",
            "--label",
            "Bastion",
            "--hint",
            "Use it to reach the real production host",
            "--template",
            "ssh",
            "--field",
            "host=10.0.1.5",
            "--secret-file",
            "private_key=/tmp/key",
            "--bot",
            &entry.to_string(),
        ]) {
            Top::Vault {
                command:
                    VaultCommand::Set(VaultSetArgs {
                        names,
                        template,
                        field,
                        secret_file,
                        bot,
                        ..
                    }),
            } => {
                assert_eq!(names, ["prod-bastion"]);
                assert_eq!(template, Some(VaultTemplate::Ssh));
                assert_eq!(field, ["host=10.0.1.5"]);
                assert_eq!(secret_file, ["private_key=/tmp/key"]);
                assert_eq!(bot, [entry]);
            }
            _ => panic!("the structured vault set did not parse"),
        }

        // The value never comes from the command line: no flag accepts it, and
        // the help says where it comes from instead.
        let help = Cli::try_parse_from(["neha", "vault", "set", "--help"])
            .err()
            .expect("--help is reported as an error")
            .to_string();
        assert!(help.contains("NEHA_VAULT_VALUE"), "{help}");
        assert!(
            !help.contains("--value"),
            "the value is no argument: {help}"
        );
        assert!(
            Cli::try_parse_from([
                "neha",
                "vault",
                "set",
                "site-api-key",
                "--label",
                "Deploy key",
                "--hint",
                "Use it",
                "--value",
                "not-on-the-command-line",
            ])
            .is_err(),
            "the value is never an argument"
        );
        // The positional name and both text options are required.
        for arguments in [
            vec!["neha", "vault", "set"],
            vec!["neha", "vault", "set", "site-api-key"],
            vec![
                "neha",
                "vault",
                "set",
                "site-api-key",
                "--label",
                "Deploy key",
            ],
            vec![
                "neha",
                "vault",
                "set",
                "site-api-key",
                "one-too-many",
                "one-far-too-many",
                "--label",
                "Deploy key",
                "--hint",
                "Use it",
            ],
        ] {
            assert!(
                Cli::try_parse_from(arguments).is_err(),
                "a partial or overlong shape parses"
            );
        }

        // Template and legacy kind parsing refuse what they do not know.
        assert_eq!(parse_vault_template("ssh").unwrap(), VaultTemplate::Ssh);
        assert!(parse_vault_template("password").is_err());
        assert!(parse_vault_kind("secret").is_ok());
        assert!(parse_vault_kind("password").is_err());
        let refusal = accept_vault_kind(VaultKind::Login).unwrap_err().to_string();
        assert!(refusal.contains("secret"), "{refusal}");
        assert!(
            refusal.contains("--template"),
            "the refusal names the way to shape an entry: {refusal}"
        );
        assert!(accept_vault_kind(VaultKind::Secret).is_ok());

        // The other commands name their ids and options.
        match parse(&[
            "vault",
            "edit",
            &entry.to_string(),
            "--label",
            "Deploy key v2",
            "--field",
            "host=10.0.1.6",
        ]) {
            Top::Vault {
                command:
                    VaultCommand::Edit(super::VaultEditArgs {
                        entry: changed,
                        label,
                        hint,
                        field,
                        all_bots,
                        bot,
                    }),
            } => {
                assert_eq!(changed, entry);
                assert_eq!(label.as_deref(), Some("Deploy key v2"));
                assert!(hint.is_none(), "an unnamed hint stays");
                assert_eq!(field, ["host=10.0.1.6"]);
                assert!(!all_bots, "the Bots are not named");
                assert!(bot.is_empty(), "the Bots are not named");
            }
            _ => panic!("vault edit did not parse its contract shape"),
        }
        match parse(&["vault", "replace", &entry.to_string()]) {
            Top::Vault {
                command:
                    VaultCommand::Replace(super::VaultReplaceArgs {
                        entry: replaced, ..
                    }),
            } => assert_eq!(replaced, entry),
            _ => panic!("vault replace did not parse"),
        }
        match parse(&["vault", "remove", &entry.to_string()]) {
            Top::Vault {
                command: VaultCommand::Remove { entry: removed },
            } => assert_eq!(removed, entry),
            _ => panic!("vault remove did not parse"),
        }
        match parse(&["vault", "submit", &request.to_string()]) {
            Top::Vault {
                command: VaultCommand::Submit(super::VaultSubmitArgs { request: asked, .. }),
            } => assert_eq!(asked, request),
            _ => panic!("vault submit did not parse"),
        }
        match parse(&["vault", "decline", &request.to_string()]) {
            Top::Vault {
                command: VaultCommand::Decline { request: asked },
            } => assert_eq!(asked, request),
            _ => panic!("vault decline did not parse"),
        }

        // `--all-bots` and `--bot` answer the same question two ways.
        let bot = Id::new();
        assert!(
            Cli::try_parse_from([
                "neha",
                "vault",
                "edit",
                &entry.to_string(),
                "--all-bots",
                "--bot",
                &bot.to_string(),
            ])
            .is_err(),
            "--all-bots and --bot contradict each other"
        );
        // Every edit names the entry.
        assert!(Cli::try_parse_from(["neha", "vault", "edit"]).is_err());

        // A submit grant names the entry it reuses, and its lasting flag and a
        // one-off flag contradict each other.
        match parse(&[
            "vault",
            "submit",
            &request.to_string(),
            "--grant-entry",
            &entry.to_string(),
            "--persistent",
        ]) {
            Top::Vault {
                command:
                    VaultCommand::Submit(super::VaultSubmitArgs {
                        grant_entry,
                        persistent,
                        ephemeral,
                        ..
                    }),
            } => {
                assert_eq!(grant_entry, Some(entry));
                assert!(persistent);
                assert!(!ephemeral);
            }
            _ => panic!("vault submit did not parse its grant"),
        }
        assert!(
            Cli::try_parse_from([
                "neha",
                "vault",
                "submit",
                &request.to_string(),
                "--persistent",
                "--ephemeral",
            ])
            .is_err(),
            "--persistent and --ephemeral contradict each other"
        );

        // `vault replace` names the entry and takes no value; its secret file
        // is the only structured source.
        let help = Cli::try_parse_from(["neha", "vault", "replace", "--help"])
            .err()
            .expect("--help is reported as an error")
            .to_string();
        assert!(help.contains("NEHA_VAULT_VALUE"), "{help}");
        assert!(!help.contains("--value"), "{help}");
        assert!(
            Cli::try_parse_from([
                "neha",
                "vault",
                "replace",
                &entry.to_string(),
                "--value",
                "x"
            ])
            .is_err(),
            "the value is never an argument"
        );
        assert!(
            Cli::try_parse_from(["neha", "vault", "edit", &entry.to_string(), "--value", "x"])
                .is_err(),
            "the value is never an argument"
        );
    }

    #[test]
    fn vault_pairs_and_values_are_checked_before_anything_is_sent() {
        // A pair names a key before its `=`.
        assert_eq!(
            parse_pairs(&["host=10.0.1.5".to_owned()], "--field").unwrap(),
            [("host".to_owned(), "10.0.1.5".to_owned())]
        );
        assert!(parse_pairs(&["host".to_owned()], "--field").is_err());
        assert!(parse_pairs(&["=x".to_owned()], "--field").is_err());

        // A field's declared type converts the text a User typed.
        let host = VaultFieldSpec::text("host", "Host");
        assert_eq!(
            public_value("host", &host, "10.0.1.5").unwrap(),
            serde_json::json!("10.0.1.5")
        );
        let port = VaultFieldSpec::integer("port", "Port");
        assert_eq!(
            public_value("port", &port, "22").unwrap(),
            serde_json::json!(22)
        );
        assert!(public_value("port", &port, "twenty-two").is_err());
        let mut enabled = VaultFieldSpec::text("enabled", "Enabled");
        enabled.field_type = VaultFieldType::Boolean;
        assert_eq!(
            public_value("enabled", &enabled, "false").unwrap(),
            serde_json::json!(false)
        );
        assert!(public_value("enabled", &enabled, "yes").is_err());

        // A secret field is never a public value, and an unknown field is
        // refused by name.
        let schema = VaultSchema::ssh();
        assert!(
            public_values(&schema, &[("password".to_owned(), "x".to_owned())]).is_err(),
            "a secret field is not a public value"
        );
        assert!(
            public_values(&schema, &[("nope".to_owned(), "x".to_owned())]).is_err(),
            "an unknown field is refused"
        );
        let values = public_values(&schema, &[("host".to_owned(), "10.0.1.5".to_owned())]).unwrap();
        assert_eq!(
            values,
            BTreeMap::from([("host".to_owned(), serde_json::json!("10.0.1.5"))])
        );
    }

    #[test]
    fn vault_set_builds_a_structured_entry_from_files_and_fields() {
        let directory = tempfile::tempdir().unwrap();
        let key = write(
            &directory,
            "id_ed25519",
            "-----BEGIN OPENSSH PRIVATE KEY-----\nbody\n-----END OPENSSH PRIVATE KEY-----\n",
        );
        let bot = Id::new();
        let (shown, set) = vault_set(
            VaultSetArgs {
                names: vec!["prod-bastion".to_owned()],
                label: "Production bastion".to_owned(),
                hint: "Reach the production host".to_owned(),
                template: Some(VaultTemplate::Ssh),
                field: vec![
                    "host=10.0.1.5".to_owned(),
                    "port=2222".to_owned(),
                    "username=ubuntu".to_owned(),
                ],
                secret_file: vec![format!("private_key={key}")],
                schema_file: None,
                all_bots: false,
                bot: vec![bot],
            },
            false,
        )
        .unwrap();

        assert_eq!(shown, "prod-bastion, ssh");
        assert_eq!(set.kind, VaultKind::Secret);
        assert_eq!(set.name, "prod-bastion");
        assert!(
            set.value.is_none(),
            "a structured entry names no single value"
        );
        assert_eq!(set.template, Some(VaultTemplate::Ssh));
        assert!(set.schema.is_none(), "a built-in template owns its schema");
        assert_eq!(set.bots, Some(VaultBots::Chosen(vec![bot])));
        let values = set.values.as_ref().unwrap();
        assert_eq!(
            values,
            &BTreeMap::from([
                ("host".to_owned(), serde_json::json!("10.0.1.5")),
                ("port".to_owned(), serde_json::json!(2222)),
                ("username".to_owned(), serde_json::json!("ubuntu")),
            ])
        );
        let secrets = set.secrets.as_ref().unwrap();
        assert!(
            secrets
                .values()
                .any(|value| value.as_str().contains("body")),
            "the file's bytes are the value"
        );
        assert!(
            !shown.contains("body"),
            "the output never carries the secret"
        );
    }

    #[test]
    fn a_custom_entry_reads_its_schema_from_a_file() {
        let directory = tempfile::tempdir().unwrap();
        let schema = write(
            &directory,
            "schema.json",
            r#"{
                "type": "object",
                "fields": [
                    {"key": "endpoint", "title": "Endpoint", "type": "string"},
                    {"key": "token", "title": "Token", "type": "string", "x-secret": true}
                ],
                "required": ["endpoint", "token"]
            }"#,
        );
        let path = std::path::Path::new(&schema);
        let custom = vault_schema(VaultTemplate::Custom, Some(path)).unwrap();
        assert_eq!(custom.secret_fields().count(), 1);
        assert_eq!(custom.field("token").unwrap().title, "Token");
        assert!(vault_schema(VaultTemplate::Custom, None).is_err());
        assert!(
            vault_schema(VaultTemplate::Ssh, Some(path)).is_err(),
            "a built-in template owns its schema"
        );

        // A schema file that is not a Vault schema is refused with the file's
        // name.
        let broken = write(&directory, "broken.json", r#"{"type":"object"}"#);
        let error = vault_schema(VaultTemplate::Custom, Some(std::path::Path::new(&broken)))
            .unwrap_err()
            .to_string();
        assert!(error.contains("broken.json"), "{error}");
    }

    #[test]
    fn a_structured_set_refuses_a_missing_secret_without_a_terminal() {
        let refused = vault_set(
            VaultSetArgs {
                names: vec!["prod-bastion".to_owned()],
                label: "Production bastion".to_owned(),
                hint: "Reach the production host".to_owned(),
                template: Some(VaultTemplate::Ssh),
                field: vec!["host=10.0.1.5".to_owned(), "username=ubuntu".to_owned()],
                secret_file: Vec::new(),
                schema_file: None,
                all_bots: true,
                bot: Vec::new(),
            },
            false,
        )
        .unwrap_err()
        .to_string();
        assert!(refused.contains("--secret-file"), "{refused}");
        assert!(
            refused.contains("private_key") || refused.contains("secret"),
            "{refused}"
        );
    }

    #[test]
    fn a_legacy_submit_reads_its_named_file_and_refuses_another_key() {
        let directory = tempfile::tempdir().unwrap();
        let path = write(&directory, "value", "file-secret-4f2c\n");

        // A `value` file is the answer; the trailing newline a file usually
        // carries is not part of the secret.
        assert_eq!(
            vault_submit_value(
                "Value for Deploy key: ",
                &[("value".to_owned(), path.clone())]
            )
            .unwrap(),
            "file-secret-4f2c"
        );
        // A field the request cannot take is refused instead of dropped.
        let refused = vault_submit_value(
            "Value for Deploy key: ",
            &[("private_key".to_owned(), path)],
        )
        .unwrap_err()
        .to_string();
        assert!(refused.contains("value="), "{refused}");

        // A file that holds no value is refused rather than read as empty.
        let empty = write(&directory, "empty", "\n");
        let refused = vault_submit_value("Value for Deploy key: ", &[("value".to_owned(), empty)])
            .unwrap_err()
            .to_string();
        assert!(refused.contains("no value"), "{refused}");
    }

    #[test]
    fn a_vault_edit_names_at_least_one_change() {
        let entry = Id::new();
        let bot = Id::new();

        // An edit that names no change is refused before anything is sent.
        let refused = vault_edit(entry, None, None, None, false, Vec::new())
            .unwrap_err()
            .to_string();
        assert!(refused.contains("--label"), "{refused}");
        assert!(refused.contains("--hint"), "{refused}");
        assert!(refused.contains("--field"), "{refused}");
        assert!(refused.contains("--all-bots"), "{refused}");
        assert!(refused.contains("--bot"), "{refused}");

        // Only the named fields change; an unnamed Bots list stays absent.
        let label_only = vault_edit(
            entry,
            Some("Deploy key v2".to_owned()),
            None,
            None,
            false,
            Vec::new(),
        )
        .unwrap();
        assert_eq!(
            label_only,
            VaultUpdate {
                entry,
                label: Some("Deploy key v2".to_owned()),
                hint: None,
                bots: None,
                values: None,
                expected_bots: None,
            }
        );

        // Public values change only when the edit names them.
        let public =
            vault_edit(entry, None, None, Some(BTreeMap::new()), false, Vec::new()).unwrap();
        assert_eq!(public.values, Some(BTreeMap::new()));

        // The Bots change only when the edit names them.
        let every = vault_edit(entry, None, None, None, true, Vec::new()).unwrap();
        assert_eq!(every.bots, Some(VaultBots::All));
        let chosen = vault_edit(entry, None, None, None, false, vec![bot]).unwrap();
        assert_eq!(chosen.bots, Some(VaultBots::Chosen(vec![bot])));
    }

    /// One Vault entry with every field a row reads.
    fn vault_entry(readable: bool, last_used: Option<VaultUse>) -> VaultEntry {
        VaultEntry {
            entry: Id::new(),
            kind: VaultKind::Secret,
            name: "site-api-key".to_owned(),
            label: "Deploy key".to_owned(),
            hint: "Use it for deploys".to_owned(),
            bots: VaultBots::All,
            readable,
            last_used,
            owner: Id::new(),
            template: None,
            schema: None,
            values: BTreeMap::new(),
            variables: Vec::new(),
            ephemeral_run: None,
        }
    }

    /// One credential request with every field a row reads.
    fn vault_request() -> VaultRequest {
        VaultRequest {
            request: Id::new(),
            run: Id::new(),
            chat: Id::new(),
            bot: Id::new(),
            kind: VaultKind::Secret,
            name: "site-api-key".to_owned(),
            label: "Deploy key".to_owned(),
            purpose: "Deploy the site".to_owned(),
            replace: None,
            saved: false,
            declined: false,
            expired: None,
            expires_at: None,
            seq: None,
            template: None,
            schema: None,
            defaults: None,
            granted_entry: None,
        }
    }

    #[test]
    fn vault_rows_print_metadata_only() {
        let shared_entry = vault_entry(false, None);
        let shared = vault_entry_row(&shared_entry);
        assert_eq!(
            shared,
            format!(
                "{}  Deploy key  secret  site-api-key  Use it for deploys  bots all  needs \
                 attention  never used",
                shared_entry.entry
            )
        );

        // An entry with no recorded use says so; no value or reason is printed.
        let unused = vault_entry(true, None);
        assert_eq!(
            vault_entry_row(&unused),
            format!(
                "{}  Deploy key  secret  site-api-key  Use it for deploys  bots all  never used",
                unused.entry
            )
        );

        // A use ends the row with its RFC 3339 instant and the Bot's current
        // name; no value is printed.
        let at: neha::time::Timestamp = "2026-11-29T11:33:00.123456Z".parse().expect("a time");
        let bot = Id::new();
        let used = vault_entry(
            true,
            Some(VaultUse {
                at,
                bot,
                bot_name: Some("Scout".to_owned()),
            }),
        );
        assert_eq!(
            vault_entry_row(&used),
            format!(
                "{}  Deploy key  secret  site-api-key  Use it for deploys  bots all  last used \
                 {at} by Scout",
                used.entry
            )
        );

        // A Bot the record no longer holds leaves the name out, keeping the
        // instant.
        let removed_bot = vault_entry(
            true,
            Some(VaultUse {
                at,
                bot: Id::new(),
                bot_name: None,
            }),
        );
        assert_eq!(
            vault_entry_row(&removed_bot),
            format!(
                "{}  Deploy key  secret  site-api-key  Use it for deploys  bots all  last used \
                 {at}",
                removed_bot.entry
            )
        );

        // Both signals keep their order: `needs attention` follows the Bots,
        // and the use stays last.
        let both = vault_entry(
            false,
            Some(VaultUse {
                at,
                bot,
                bot_name: Some("Scout".to_owned()),
            }),
        );
        assert_eq!(
            vault_entry_row(&both),
            format!(
                "{}  Deploy key  secret  site-api-key  Use it for deploys  bots all  needs \
                 attention  last used {at} by Scout",
                both.entry
            )
        );

        // A structured entry names its template, public values, and variables,
        // and a chosen list names its Bots; text that carries a line break
        // stays one line.
        let mut chosen_entry = vault_entry(true, None);
        chosen_entry.label = "Deploy\\nkey".to_owned();
        chosen_entry.template = Some(VaultTemplate::Ssh);
        chosen_entry.values = BTreeMap::from([("host".to_owned(), serde_json::json!("10.0.1.5"))]);
        chosen_entry.variables = vec![
            neha::vault::VaultVariable {
                field: "private_key".to_owned(),
                variable: "SITE_API_KEY_PRIVATE_KEY_FILE".to_owned(),
                file: true,
            },
            neha::vault::VaultVariable {
                field: "password".to_owned(),
                variable: "SITE_API_KEY_PASSWORD".to_owned(),
                file: false,
            },
        ];
        chosen_entry.bots = VaultBots::Chosen(vec![bot, Id::new()]);
        let chosen = vault_entry_row(&chosen_entry);
        assert!(chosen.contains("  ssh  "), "{chosen}");
        assert!(chosen.contains("host=10.0.1.5"), "{chosen}");
        assert!(
            chosen.contains("file_env SITE_API_KEY_PRIVATE_KEY_FILE"),
            "{chosen}"
        );
        assert!(chosen.contains("env SITE_API_KEY_PASSWORD"), "{chosen}");
        assert!(chosen.contains("bots "), "{chosen}");
        assert!(chosen.contains("  never used"), "{chosen}");
        assert!(chosen.contains(r"Deploy\nkey"), "{chosen}");
        assert!(!chosen.contains("needs attention"), "{chosen}");

        // A request row names its Bot and Chat, and no value appears anywhere:
        // the answers carry metadata only.
        let request = vault_request();
        let shown = request.request;
        let chat = request.chat;
        let bot = request.bot;
        assert_eq!(
            vault_request_row(&request),
            format!("{shown}  bot {bot}  chat {chat}  Deploy key  Deploy the site")
        );

        // A structured request names its template and the defaults a form
        // starts from.
        let mut structured = vault_request();
        structured.template = Some(VaultTemplate::Ssh);
        structured.defaults = Some(BTreeMap::from([(
            "host".to_owned(),
            serde_json::json!("10.0.1.5"),
        )]));
        let row = vault_request_row(&structured);
        assert!(row.contains("template ssh"), "{row}");
        assert!(row.contains("defaults host=10.0.1.5"), "{row}");
    }
}
