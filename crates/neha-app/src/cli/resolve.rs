//! Shared entity lookup (ID or unique exact name), secret input helpers, and
//! interactive destructive-action confirmation for CLI commands.

use std::io::{BufRead, IsTerminal as _, Read as _, Write};
use std::path::Path;

use anyhow::{Context as _, Result, bail};
use neha::id::Id;
use neha::surface::CommandCall;
use neha_record::state::{ComputerView, ProviderView};
use neha_space::commands::responses::{BotListEntry, McpServer, Skill};

use crate::client::{self, Credential};

/// Resolves an identifier or exact unique name from a slice of items.
pub(super) fn resolve_by_id_or_name<T>(
    kind: &str,
    raw: &str,
    items: &[T],
    id_of: impl Fn(&T) -> Id,
    name_of: impl Fn(&T) -> &str,
) -> Result<Id> {
    let trimmed = raw.trim();
    if let Ok(id) = trimmed.parse::<Id>() {
        return Ok(id);
    }
    let matches: Vec<Id> = items
        .iter()
        .filter(|item| name_of(item) == trimmed)
        .map(id_of)
        .collect();
    match matches.as_slice() {
        [id] => Ok(*id),
        [] => bail!("no {kind} named {trimmed:?}; pass its identifier or exact name"),
        _ => bail!("more than one {kind} is named {trimmed:?}; pass its identifier"),
    }
}

/// Resolves a Bot by identifier or exact unique name.
pub(super) async fn resolve_bot(credential: &Credential, raw: &str) -> Result<Id> {
    if let Ok(id) = raw.trim().parse::<Id>() {
        return Ok(id);
    }
    let bots: Vec<BotListEntry> = client::command_typed(credential, CommandCall::BotList)
        .await
        .context("cannot list Bots")?;
    resolve_by_id_or_name(
        "Bot",
        raw,
        &bots,
        |entry| entry.bot.id,
        |entry| &entry.bot.name,
    )
}

/// Resolves a Computer by identifier or exact unique name.
pub(super) async fn resolve_computer(credential: &Credential, raw: &str) -> Result<Id> {
    if let Ok(id) = raw.trim().parse::<Id>() {
        return Ok(id);
    }
    let computers: Vec<ComputerView> = client::command_typed(credential, CommandCall::ComputerList)
        .await
        .context("cannot list Computers")?;
    resolve_by_id_or_name("Computer", raw, &computers, |c| c.id, |c| &c.name)
}

/// Resolves a Provider by identifier or exact unique name.
pub(super) async fn resolve_provider(credential: &Credential, raw: &str) -> Result<Id> {
    if let Ok(id) = raw.trim().parse::<Id>() {
        return Ok(id);
    }
    let providers: Vec<ProviderView> = client::command_typed(credential, CommandCall::ProviderList)
        .await
        .context("cannot list Providers")?;
    resolve_by_id_or_name(
        "Provider",
        raw,
        &providers,
        |p| p.id,
        |p| p.name.as_deref().unwrap_or(p.base_url.as_str()),
    )
}

/// Resolves a Skill by identifier or exact unique name.
pub(super) async fn resolve_skill(credential: &Credential, raw: &str) -> Result<Id> {
    if let Ok(id) = raw.trim().parse::<Id>() {
        return Ok(id);
    }
    let skills: Vec<Skill> =
        client::command_typed(credential, CommandCall::SkillList { bot: None })
            .await
            .context("cannot list Skills")?;
    resolve_by_id_or_name("Skill", raw, &skills, |s| s.id, |s| &s.name)
}

/// Resolves an MCP server by identifier or exact unique name.
pub(super) async fn resolve_mcp(credential: &Credential, raw: &str) -> Result<Id> {
    if let Ok(id) = raw.trim().parse::<Id>() {
        return Ok(id);
    }
    let servers: Vec<McpServer> = client::command_typed(credential, CommandCall::McpList)
        .await
        .context("cannot list MCP servers")?;
    resolve_by_id_or_name("MCP server", raw, &servers, |s| s.server, |s| &s.name)
}

/// Prompts for confirmation on destructive actions only when attached to an
/// interactive terminal and `--yes` was not supplied. Non-interactive pipes
/// proceed without blocking so scripts keep working.
pub(super) fn confirm_destructive(yes: bool, prompt: &str) -> Result<()> {
    if yes || !std::io::stdin().is_terminal() {
        return Ok(());
    }
    confirm_destructive_with(
        prompt,
        &mut std::io::stdin().lock(),
        &mut std::io::stdout().lock(),
    )
}

fn confirm_destructive_with(
    prompt: &str,
    input: &mut impl BufRead,
    output: &mut impl Write,
) -> Result<()> {
    write!(output, "{prompt} [y/N]: ")?;
    output.flush()?;
    let mut answer = String::new();
    if input.read_line(&mut answer)? == 0 {
        bail!("cancelled");
    }
    let answer = answer.trim();
    if answer.eq_ignore_ascii_case("y") || answer.eq_ignore_ascii_case("yes") {
        Ok(())
    } else {
        bail!("cancelled")
    }
}

/// Reads a secret from `--*-stdin`, `--*-file`, an environment variable, or a
/// hidden TTY prompt — never from a raw command-line flag.
pub(super) fn read_secret(
    label: &str,
    env_var: &str,
    from_stdin: bool,
    from_file: Option<&Path>,
) -> Result<String> {
    if from_stdin {
        let mut raw = String::new();
        std::io::stdin()
            .read_to_string(&mut raw)
            .with_context(|| format!("cannot read {label} from stdin"))?;
        let trimmed = raw.trim_end_matches(['\r', '\n']).to_owned();
        if trimmed.trim().is_empty() {
            bail!("{label} read from stdin is empty");
        }
        return Ok(trimmed);
    }
    if let Some(path) = from_file {
        let raw = std::fs::read_to_string(path)
            .with_context(|| format!("cannot read {label} from {}", path.display()))?;
        let trimmed = raw.trim_end_matches(['\r', '\n']).to_owned();
        if trimmed.trim().is_empty() {
            bail!("{label} read from {} is empty", path.display());
        }
        return Ok(trimmed);
    }
    if let Ok(value) = std::env::var(env_var)
        && !value.trim().is_empty()
    {
        return Ok(value);
    }
    if std::io::stdin().is_terminal() {
        let value = rpassword::prompt_password(format!("{label}: "))
            .with_context(|| format!("cannot read {label}"))?;
        if value.trim().is_empty() {
            bail!("{label} cannot be empty");
        }
        return Ok(value);
    }
    bail!("{label} is required; set {env_var}, pass it on stdin, or run in an interactive terminal")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_by_id_or_name_handles_id_unique_ambiguous_and_missing() {
        let a = Id::new();
        let b = Id::new();
        let c = Id::new();
        let items = vec![(a, "alpha"), (b, "dup"), (c, "dup")];

        assert_eq!(
            resolve_by_id_or_name("Bot", &a.to_string(), &items, |x| x.0, |x| x.1).unwrap(),
            a
        );
        assert_eq!(
            resolve_by_id_or_name("Bot", "alpha", &items, |x| x.0, |x| x.1).unwrap(),
            a
        );
        let amb = resolve_by_id_or_name("Bot", "dup", &items, |x| x.0, |x| x.1)
            .unwrap_err()
            .to_string();
        assert!(amb.contains("more than one Bot"), "{amb}");
        let missing = resolve_by_id_or_name("Bot", "ghost", &items, |x| x.0, |x| x.1)
            .unwrap_err()
            .to_string();
        assert!(missing.contains("no Bot named"), "{missing}");
    }

    #[test]
    fn confirm_destructive_with_accepts_yes_and_rejects_default() {
        let mut out = Vec::new();
        assert!(confirm_destructive_with("Delete?", &mut b"y\n".as_slice(), &mut out).is_ok());
        assert!(confirm_destructive_with("Delete?", &mut b"YES\n".as_slice(), &mut out).is_ok());
        assert!(confirm_destructive_with("Delete?", &mut b"\n".as_slice(), &mut out).is_err());
        assert!(confirm_destructive_with("Delete?", &mut b"n\n".as_slice(), &mut out).is_err());
    }
}
