//! Vault CLI commands, secret prompts, and terminal output.

//! The `neha vault` command family.

use std::io::IsTerminal as _;

use anyhow::{Context as _, Result, anyhow, bail};
use clap::Subcommand;
use neha::id::Id;
use neha::surface::{CommandCall, VaultSet, VaultUpdate};
use neha::vault::{VaultBots, VaultKind};
use serde_json::Value;

use super::{credential_card, id_of, prompt_vault_value, submitted_line, text_of, visible_text};
use crate::client::{self, Credential};

#[derive(Subcommand)]
pub(super) enum VaultCommand {
    /// List your Vault entries.
    List,
    /// List the credential requests waiting for you.
    Requests,
    /// Save a secret entry.
    ///
    /// The value comes from NEHA_VAULT_VALUE or a prompt that hides it at a
    /// terminal; it is never an argument. Only a secret is available in this
    /// build.
    Set {
        /// The kind of entry to save; only `secret` is available.
        #[arg(value_parser = parse_vault_kind)]
        kind: VaultKind,
        /// The name a tool names and a secret's shell variable derives from:
        /// lower-case letters, digits, and dashes.
        name: String,
        /// The text you read for the entry.
        #[arg(long)]
        label: String,
        /// When a Bot should use the entry.
        #[arg(long)]
        hint: String,
    },
    /// Change one of your Vault entries' label, hint, or Bots.
    ///
    /// The entry's name never changes: it is the shell variable a Bot reads and
    /// the name its tools use. An edit names at least one change.
    Edit {
        /// The entry identifier.
        entry: Id,
        /// The new label you read for the entry.
        #[arg(long)]
        label: Option<String>,
        /// The new hint that tells a Bot when to use the entry.
        #[arg(long)]
        hint: Option<String>,
        /// Offer the entry to every Bot.
        #[arg(long = "all-bots", conflicts_with = "bot")]
        all_bots: bool,
        /// Offer the entry to this Bot, repeatable; replaces the recorded list.
        #[arg(long = "bot", value_name = "BOT")]
        bot: Vec<Id>,
    },
    /// Replace the value of one of your Vault entries.
    ///
    /// The value comes from NEHA_VAULT_VALUE or a prompt that hides it at a
    /// terminal; it is never an argument. The entry's name, label, hint, and
    /// Bots stay as they are.
    Replace {
        /// The entry identifier.
        entry: Id,
    },
    /// Remove one of your Vault entries.
    Remove {
        /// The entry identifier.
        entry: Id,
    },
    /// Submit a value for a waiting credential request.
    ///
    /// The value comes from NEHA_VAULT_VALUE or a prompt that hides it at a
    /// terminal; it is never an argument.
    Submit {
        /// The request identifier, as `neha vault requests` or a waiting
        /// `neha chat send` printed it.
        request: Id,
    },
}

/// Parses the kind `neha vault set` names.
///
/// The whole Vault vocabulary is accepted here; the command refuses a kind this
/// build cannot store, so the refusal can say which one is available.
fn parse_vault_kind(value: &str) -> Result<VaultKind> {
    value
        .parse()
        .map_err(|error: neha::vault::UnknownVaultKind| {
            anyhow!("{error}; a Vault entry kind is key, login, card, contact, or secret")
        })
}

/// Lists Vault entries and credential requests, saves, edits, replaces the
/// value of, and removes entries, and answers a waiting credential request.
pub(super) async fn run(command: VaultCommand) -> Result<()> {
    let credential = Credential::load()?;
    match command {
        VaultCommand::List => {
            let list = client::command(&credential, CommandCall::VaultList { chat: None }).await?;
            for row in vault_entry_rows(&list)? {
                println!("{row}");
            }
        }
        VaultCommand::Requests => {
            let list = client::command(&credential, CommandCall::VaultList { chat: None }).await?;
            for row in vault_request_rows(&list)? {
                println!("{row}");
            }
        }
        VaultCommand::Set {
            kind,
            name,
            label,
            hint,
        } => {
            // Refuse a kind this build cannot store before the value is asked
            // for: a prompt must not collect a value that cannot be saved.
            accept_vault_kind(kind)?;
            let value = vault_value(&format!("Vault value for {name}: "))?;
            let shown = format!("{name}, {kind}");
            let result = client::command(
                &credential,
                CommandCall::VaultSet(VaultSet {
                    kind,
                    name,
                    label,
                    hint,
                    value: value.into(),
                }),
            )
            .await?;
            println!("Saved Vault entry {} ({shown}).", id_of(&result, "entry")?);
        }
        VaultCommand::Edit {
            entry,
            label,
            hint,
            all_bots,
            bot,
        } => {
            // The Space refuses an edit that names no change too, but the
            // command answers with the flags a User typed here.
            let update = vault_edit(entry, label, hint, all_bots, bot)?;
            let result = client::command(&credential, CommandCall::VaultUpdate(update)).await?;
            println!("Updated Vault entry {}.", id_of(&result, "entry")?);
        }
        VaultCommand::Replace { entry } => {
            // Name the entry in the prompt: a value is written once, and the
            // User checks which entry receives it before typing it.
            let (label, name) = vault_entry_naming(&credential, entry).await?;
            let value = vault_value(&format!("New value for {label} ({name}): "))?;
            let result = client::command(
                &credential,
                CommandCall::VaultReplace {
                    entry,
                    value: value.into(),
                },
            )
            .await?;
            println!(
                "Replaced the value of Vault entry {}.",
                id_of(&result, "entry")?
            );
        }
        VaultCommand::Remove { entry } => {
            let result = client::command(&credential, CommandCall::VaultRemove { entry }).await?;
            println!("Removed Vault entry {}.", id_of(&result, "entry")?);
        }
        VaultCommand::Submit { request } => {
            // Present the request before asking for the value, so the User
            // checks what they answer; a request that already ended adds no
            // value to the Vault.
            let card = credential_card(&credential, request).await?;
            println!("{}", card.render());
            let value = vault_value(&card.prompt())?;
            let result = client::command(
                &credential,
                CommandCall::VaultSubmit {
                    request,
                    value: value.into(),
                },
            )
            .await?;
            println!("{}", submitted_line(&result, request)?);
        }
    }

    Ok(())
}

/// Refuses a Vault kind this build cannot store, naming the kind it can.
fn accept_vault_kind(kind: VaultKind) -> Result<()> {
    if kind.is_usable() {
        return Ok(());
    }
    bail!("`neha vault set` saves a secret entry; this build cannot store a {kind} Vault entry")
}

/// Builds the `vault_update` an edit sends.
///
/// Only the fields the command named change; an edit that names none is
/// refused here rather than sent as a command the Space would refuse anyway.
fn vault_edit(
    entry: Id,
    label: Option<String>,
    hint: Option<String>,
    all_bots: bool,
    bot: Vec<Id>,
) -> Result<VaultUpdate> {
    if label.is_none() && hint.is_none() && !all_bots && bot.is_empty() {
        bail!("a Vault edit changes --label, --hint, --all-bots, or --bot");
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
    })
}

/// Reads the label and name of one of the caller's Vault entries, for a
/// prompt.
///
/// An entry the caller does not hold is refused here rather than as a Space
/// error: a replacement would otherwise collect a value it cannot store.
async fn vault_entry_naming(credential: &Credential, entry: Id) -> Result<(String, String)> {
    let list = client::command(credential, CommandCall::VaultList { chat: None }).await?;
    let wanted = entry.to_string();
    let found = list["entries"]
        .as_array()
        .context("no Vault entries in the answer")?
        .iter()
        .find(|view| view["entry"].as_str() == Some(wanted.as_str()))
        .with_context(|| format!("Vault entry {entry} is not found in your Vault"))?;

    Ok((
        visible_text(text_of(found, "label")?),
        visible_text(text_of(found, "name")?),
    ))
}

/// One row per Vault entry: entry, label, kind, hint, and who may use it.
fn vault_entry_rows(list: &Value) -> Result<Vec<String>> {
    list["entries"]
        .as_array()
        .context("no Vault entries in the answer")?
        .iter()
        .map(vault_entry_row)
        .collect()
}

/// Formats one Vault entry as a single line.
///
/// An entry whose sealed value the Space cannot read is marked as needing
/// attention: its other fields still print, and replacing the value repairs it.
/// The line ends with when a Bot last used the entry, or that it never did.
///
/// A Space written before it answered last use omits the field; the row then
/// ends after the metadata instead of claiming the entry was never used.
fn vault_entry_row(entry: &Value) -> Result<String> {
    let mut row = format!(
        "{}  {}  {}  {}  {}",
        id_of(entry, "entry")?,
        visible_text(text_of(entry, "label")?),
        text_of(entry, "kind")?,
        visible_text(text_of(entry, "hint")?),
        vault_bots_label(&entry["bots"])?,
    );
    if entry["readable"].as_bool() == Some(false) {
        row.push_str("  needs attention");
    }
    if let Some(last_used) = entry.get("last_used") {
        row.push_str("  ");
        row.push_str(&vault_last_used_label(last_used)?);
    }

    Ok(row)
}

/// The way one Vault entry says when a Bot last used it.
///
/// The timestamp is the Space's RFC 3339 UTC instant. The Bot's current name
/// follows when the record still holds that Bot; a removed Bot leaves the
/// timestamp alone.
fn vault_last_used_label(last_used: &Value) -> Result<String> {
    if last_used.is_null() {
        return Ok("never used".to_owned());
    }
    let at = text_of(last_used, "at")?;

    Ok(match last_used["bot_name"].as_str() {
        Some(name) => format!("last used {at} by {}", visible_text(name)),
        None => format!("last used {at}"),
    })
}

/// The way one Vault entry says which Bots may use it.
fn vault_bots_label(bots: &Value) -> Result<String> {
    let bots: VaultBots =
        serde_json::from_value(bots.clone()).context("the answer's bots are not a Bot list")?;
    Ok(match bots {
        VaultBots::All => "bots all".to_owned(),
        VaultBots::Chosen(bots) => format!(
            "bots {}",
            bots.iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(",")
        ),
    })
}

/// One row per pending credential request: request, Bot, Chat, label, purpose.
fn vault_request_rows(list: &Value) -> Result<Vec<String>> {
    list["requests"]
        .as_array()
        .context("no credential requests in the answer")?
        .iter()
        .map(vault_request_row)
        .collect()
}

/// Formats one credential request as a single line.
fn vault_request_row(request: &Value) -> Result<String> {
    Ok(format!(
        "{}  bot {}  chat {}  {}  {}",
        id_of(request, "request")?,
        id_of(request, "bot")?,
        id_of(request, "chat")?,
        visible_text(text_of(request, "label")?),
        visible_text(text_of(request, "purpose")?),
    ))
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
    use clap::Parser as _;
    use neha::id::Id;
    use neha::surface::VaultUpdate;
    use neha::vault::{VaultBots, VaultKind};
    use serde_json::json;

    use super::super::{Cli, Top};
    use super::{
        VaultCommand, accept_vault_kind, parse_vault_kind, vault_edit, vault_entry_row,
        vault_request_row,
    };

    /// Parses a CLI command line.
    fn parse(args: &[&str]) -> Top {
        Cli::try_parse_from(std::iter::once("neha").chain(args.iter().copied()))
            .unwrap()
            .command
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

        // `vault set` names its kind and name as arguments and its text as
        // options.
        match parse(&[
            "vault",
            "set",
            "secret",
            "site-api-key",
            "--label",
            "Deploy key",
            "--hint",
            "Use it for deploys",
        ]) {
            Top::Vault {
                command:
                    VaultCommand::Set {
                        kind,
                        name,
                        label,
                        hint,
                    },
            } => {
                assert_eq!(kind, VaultKind::Secret);
                assert_eq!(name, "site-api-key");
                assert_eq!(label, "Deploy key");
                assert_eq!(hint, "Use it for deploys");
            }
            _ => panic!("vault set did not parse its contract shape"),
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
                "secret",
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
        // Every part of the shape is required.
        for arguments in [
            vec!["neha", "vault", "set"],
            vec!["neha", "vault", "set", "secret"],
            vec!["neha", "vault", "set", "secret", "site-api-key"],
            vec![
                "neha",
                "vault",
                "set",
                "secret",
                "site-api-key",
                "--label",
                "Deploy key",
            ],
        ] {
            assert!(
                Cli::try_parse_from(arguments).is_err(),
                "a partial shape parses"
            );
        }

        // An unknown kind is refused, and the build names the kind it stores.
        let unknown = Cli::try_parse_from([
            "neha",
            "vault",
            "set",
            "password",
            "site-api-key",
            "--label",
            "x",
            "--hint",
            "y",
        ])
        .err()
        .expect("an unknown kind is refused")
        .to_string();
        assert!(unknown.contains("kind"), "{unknown}");
        assert!(parse_vault_kind("secret").is_ok());
        let refusal = accept_vault_kind(VaultKind::Login).unwrap_err().to_string();
        assert!(refusal.contains("secret"), "{refusal}");
        assert!(accept_vault_kind(VaultKind::Secret).is_ok());

        // The other commands name one id.
        match parse(&["vault", "remove", &entry.to_string()]) {
            Top::Vault {
                command: VaultCommand::Remove { entry: removed },
            } => assert_eq!(removed, entry),
            _ => panic!("vault remove did not parse"),
        }
        match parse(&["vault", "submit", &request.to_string()]) {
            Top::Vault {
                command: VaultCommand::Submit { request: answered },
            } => assert_eq!(answered, request),
            _ => panic!("vault submit did not parse"),
        }
        assert!(Cli::try_parse_from(["neha", "vault", "remove"]).is_err());
        assert!(Cli::try_parse_from(["neha", "vault", "submit"]).is_err());

        // `vault edit` changes only the fields it names.
        let first_bot = Id::new();
        let second_bot = Id::new();
        let entry_text = entry.to_string();
        match parse(&["vault", "edit", &entry_text, "--label", "Deploy key v2"]) {
            Top::Vault {
                command:
                    VaultCommand::Edit {
                        entry: changed,
                        label,
                        hint,
                        all_bots,
                        bot,
                    },
            } => {
                assert_eq!(changed, entry);
                assert_eq!(label.as_deref(), Some("Deploy key v2"));
                assert!(hint.is_none(), "an unnamed hint stays");
                assert!(!all_bots, "the Bots are not named");
                assert!(bot.is_empty(), "the Bots are not named");
            }
            _ => panic!("vault edit did not parse its contract shape"),
        }
        match parse(&["vault", "edit", &entry_text, "--all-bots"]) {
            Top::Vault {
                command:
                    VaultCommand::Edit {
                        all_bots,
                        bot,
                        label,
                        hint,
                        ..
                    },
            } => {
                assert!(all_bots);
                assert!(bot.is_empty());
                assert!(label.is_none() && hint.is_none());
            }
            _ => panic!("vault edit --all-bots did not parse"),
        }
        match parse(&[
            "vault",
            "edit",
            &entry_text,
            "--bot",
            &first_bot.to_string(),
            "--bot",
            &second_bot.to_string(),
        ]) {
            Top::Vault {
                command: VaultCommand::Edit { all_bots, bot, .. },
            } => {
                assert!(!all_bots);
                assert_eq!(bot, vec![first_bot, second_bot]);
            }
            _ => panic!("vault edit --bot did not parse"),
        }
        // `--all-bots` and `--bot` answer the same question two ways.
        assert!(
            Cli::try_parse_from([
                "neha",
                "vault",
                "edit",
                &entry_text,
                "--all-bots",
                "--bot",
                &first_bot.to_string(),
            ])
            .is_err(),
            "--all-bots and --bot contradict each other"
        );
        // Every edit names the entry.
        assert!(Cli::try_parse_from(["neha", "vault", "edit"]).is_err());

        // `vault replace` names the entry and takes no value.
        match parse(&["vault", "replace", &entry_text]) {
            Top::Vault {
                command: VaultCommand::Replace { entry: replaced },
            } => assert_eq!(replaced, entry),
            _ => panic!("vault replace did not parse"),
        }
        let help = Cli::try_parse_from(["neha", "vault", "replace", "--help"])
            .err()
            .expect("--help is reported as an error")
            .to_string();
        assert!(help.contains("NEHA_VAULT_VALUE"), "{help}");
        assert!(!help.contains("--value"), "{help}");
        assert!(
            Cli::try_parse_from(["neha", "vault", "replace", &entry_text, "--value", "x"]).is_err(),
            "the value is never an argument"
        );
        assert!(
            Cli::try_parse_from(["neha", "vault", "edit", &entry_text, "--value", "x"]).is_err(),
            "the value is never an argument"
        );
    }

    #[test]
    fn a_vault_edit_names_at_least_one_change() {
        let entry = Id::new();
        let bot = Id::new();

        // An edit that names no change is refused before anything is sent.
        let refused = vault_edit(entry, None, None, false, Vec::new())
            .unwrap_err()
            .to_string();
        assert!(refused.contains("--label"), "{refused}");
        assert!(refused.contains("--hint"), "{refused}");
        assert!(refused.contains("--all-bots"), "{refused}");
        assert!(refused.contains("--bot"), "{refused}");

        // Only the named fields change; an unnamed Bots list stays absent.
        let label_only = vault_edit(
            entry,
            Some("Deploy key v2".to_owned()),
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
            }
        );

        // The Bots change only when the edit names them.
        let every = vault_edit(entry, None, None, true, Vec::new()).unwrap();
        assert_eq!(every.bots, Some(VaultBots::All));
        let chosen = vault_edit(entry, None, None, false, vec![bot]).unwrap();
        assert_eq!(chosen.bots, Some(VaultBots::Chosen(vec![bot])));

        // A label, a hint, and Bots can change together.
        let both = vault_edit(
            entry,
            Some("Deploy key v2".to_owned()),
            Some("Use it for releases".to_owned()),
            false,
            vec![bot],
        )
        .unwrap();
        assert_eq!(both.label.as_deref(), Some("Deploy key v2"));
        assert_eq!(both.hint.as_deref(), Some("Use it for releases"));
        assert_eq!(both.bots, Some(VaultBots::Chosen(vec![bot])));
    }

    #[test]
    fn vault_rows_print_metadata_only() {
        let entry = Id::new();
        let bot = Id::new();
        let other = Id::new();
        let shared = vault_entry_row(&json!({
            "entry": entry,
            "owner": Id::new(),
            "kind": "secret",
            "name": "site-api-key",
            "label": "Deploy key",
            "hint": "Use it for deploys",
            "bots": "all",
            "readable": true,
            "last_used": null,
        }))
        .unwrap();
        assert_eq!(
            shared,
            format!("{entry}  Deploy key  secret  Use it for deploys  bots all  never used")
        );

        // A Space written before it answered last use omits the field; the row
        // does not claim the entry was never used.
        let older = vault_entry_row(&json!({
            "entry": entry,
            "owner": Id::new(),
            "kind": "secret",
            "name": "site-api-key",
            "label": "Deploy key",
            "hint": "Use it for deploys",
            "bots": "all",
            "readable": true,
        }))
        .unwrap();
        assert_eq!(
            older,
            format!("{entry}  Deploy key  secret  Use it for deploys  bots all")
        );
        let older_unreadable = vault_entry_row(&json!({
            "entry": entry,
            "owner": Id::new(),
            "kind": "secret",
            "name": "site-api-key",
            "label": "Deploy key",
            "hint": "Use it for deploys",
            "bots": "all",
            "readable": false,
        }))
        .unwrap();
        assert_eq!(
            older_unreadable,
            format!("{entry}  Deploy key  secret  Use it for deploys  bots all  needs attention")
        );

        // An entry whose value cannot be read keeps its fields and says it
        // needs attention; no value or reason is printed.
        let unreadable = vault_entry_row(&json!({
            "entry": entry,
            "owner": Id::new(),
            "kind": "secret",
            "name": "site-api-key",
            "label": "Deploy key",
            "hint": "Use it for deploys",
            "bots": "all",
            "readable": false,
            "last_used": null,
        }))
        .unwrap();
        assert_eq!(
            unreadable,
            format!(
                "{entry}  Deploy key  secret  Use it for deploys  bots all  needs attention  \
                 never used"
            )
        );

        // A use ends the row with its RFC 3339 instant and the Bot's current
        // name; no value is printed.
        let at = "2026-11-29T11:33:00.123456Z";
        let used = vault_entry_row(&json!({
            "entry": entry,
            "owner": Id::new(),
            "kind": "secret",
            "name": "site-api-key",
            "label": "Deploy key",
            "hint": "Use it for deploys",
            "bots": "all",
            "readable": true,
            "last_used": {"at": at, "bot": bot, "bot_name": "Scout"},
        }))
        .unwrap();
        assert_eq!(
            used,
            format!(
                "{entry}  Deploy key  secret  Use it for deploys  bots all  last used {at} by Scout"
            )
        );

        // A Bot the record no longer holds leaves the name out, keeping the
        // instant.
        let removed_bot = vault_entry_row(&json!({
            "entry": entry,
            "owner": Id::new(),
            "kind": "secret",
            "name": "site-api-key",
            "label": "Deploy key",
            "hint": "Use it for deploys",
            "bots": "all",
            "readable": true,
            "last_used": {"at": at, "bot": other, "bot_name": null},
        }))
        .unwrap();
        assert_eq!(
            removed_bot,
            format!("{entry}  Deploy key  secret  Use it for deploys  bots all  last used {at}")
        );

        // Both signals keep their order: `needs attention` follows the Bots,
        // and the use stays last.
        let both = vault_entry_row(&json!({
            "entry": entry,
            "owner": Id::new(),
            "kind": "secret",
            "name": "site-api-key",
            "label": "Deploy key",
            "hint": "Use it for deploys",
            "bots": "all",
            "readable": false,
            "last_used": {"at": at, "bot": bot, "bot_name": "Scout"},
        }))
        .unwrap();
        assert_eq!(
            both,
            format!(
                "{entry}  Deploy key  secret  Use it for deploys  bots all  needs attention  \
                 last used {at} by Scout"
            )
        );

        // A chosen list names its Bots, and text that carries a line break
        // stays one line.
        let chosen = vault_entry_row(&json!({
            "entry": entry,
            "owner": Id::new(),
            "kind": "secret",
            "name": "site-api-key",
            "label": "Deploy\nkey",
            "hint": "Use it",
            "bots": {"chosen": [bot, other]},
            "last_used": null,
        }))
        .unwrap();
        assert!(
            chosen.contains(&format!("bots {bot},{other}  never used")),
            "{chosen}"
        );
        assert!(chosen.contains("Deploy\\nkey"), "{chosen}");
        assert!(!chosen.contains("needs attention"), "{chosen}");

        // A request row names its Bot and Chat, and no value appears anywhere:
        // the answers carry metadata only.
        let request = Id::new();
        let chat = Id::new();
        let row = vault_request_row(&json!({
            "request": request,
            "run": Id::new(),
            "chat": chat,
            "bot": bot,
            "kind": "secret",
            "name": "site-api-key",
            "label": "Deploy key",
            "purpose": "Deploy the site",
            "replace": null,
        }))
        .unwrap();
        assert_eq!(
            row,
            format!("{request}  bot {bot}  chat {chat}  Deploy key  Deploy the site")
        );
    }
}
