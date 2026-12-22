//! `neha bot template ...` and `neha bot import`.

use std::io::{BufRead, IsTerminal as _, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, bail};
use clap::Subcommand;
use neha::surface::{
    BotTemplateExport, BotTemplateImport, BotTemplatePreview, BotTemplatePublish,
    BotTemplateRevoke, BotTemplateStatus, CommandCall,
};
use neha::template::{
    MAX_BOT_TEMPLATE_BYTES, TemplateSecretHit, TemplateSecretRule, TemplateSecretSeverity,
};
use neha_space::commands::responses::{
    BotTemplateExportResult, BotTemplateImportResult, BotTemplatePluginState,
    BotTemplatePluginStatus, BotTemplatePreviewResult, BotTemplatePublishResult,
    BotTemplateRevokeResult, BotTemplateStatusResult,
};

use super::super::resolve::{resolve_bot, resolve_computer};
use super::super::visible_text;
use crate::client::{self, Credential, SpaceRefusal};

#[derive(Subcommand)]
pub(in crate::cli) enum TemplateCommand {
    /// Export a Bot as a `.neha-bot` template file.
    Export {
        /// The Bot identifier or exact name.
        bot: String,
        /// Build the template from the Bot's own snapshot instead of a Chat draft.
        #[arg(long)]
        raw: bool,
        /// The file to write the template to.
        #[arg(long, value_name = "FILE")]
        out: PathBuf,
    },
    /// Publish a Bot's template as a public read-only link.
    Publish {
        /// The Bot identifier or exact name.
        bot: String,
        /// A local `.neha-bot` template file to publish instead of the newest draft.
        #[arg(long, value_name = "FILE")]
        file: Option<PathBuf>,
    },
    /// Show a Bot's public template link state.
    Status {
        /// The Bot identifier or exact name.
        bot: String,
    },
    /// Revoke a Bot's public template link.
    Revoke {
        /// The Bot identifier or exact name.
        bot: String,
        /// Revoke without asking for confirmation.
        #[arg(long)]
        yes: bool,
    },
}

/// What `neha bot import` names.
pub(super) struct ImportTemplate {
    pub file: String,
    pub name: Option<String>,
    pub computer: Option<String>,
    pub yes: bool,
}

/// Runs `neha bot template ...`.
pub(super) async fn run(credential: &Credential, command: TemplateCommand) -> Result<()> {
    match command {
        TemplateCommand::Export { bot, raw, out } => export(credential, bot, raw, out).await,
        TemplateCommand::Publish { bot, file } => publish(credential, bot, file).await,
        TemplateCommand::Status { bot } => status(credential, bot).await,
        TemplateCommand::Revoke { bot, yes } => revoke(credential, bot, yes).await,
    }
}

/// Exports one Bot's template bytes to `--out`.
async fn export(credential: &Credential, bot: String, raw: bool, out: PathBuf) -> Result<()> {
    let bot = resolve_bot(credential, &bot).await?;
    let result: BotTemplateExportResult = client::command_typed(
        credential,
        CommandCall::BotTemplateExport(BotTemplateExport {
            bot,
            raw,
            file: None,
        }),
    )
    .await?;
    let warnings = warning_rows(&result.warnings);
    if !warnings.is_empty() {
        println!("Warning: potential personal details in this template:");
        for row in warnings {
            println!("{row}");
        }
    }
    let bytes = client::download_bot_template(credential, &result.file).await?;
    if bytes.len() as u64 != result.size || neha::blob::digest(&bytes) != result.file {
        bail!("the Space returned a template file that does not match its digest");
    }
    write_template_file(&out, &bytes)?;
    println!(
        "Exported template {} ({} bytes) to {}.",
        visible_text(&result.name),
        bytes.len(),
        visible_text(&out.to_string_lossy()),
    );

    Ok(())
}

/// Publishes one Bot's newest draft or one local template file as its public
/// read-only template link.
async fn publish(credential: &Credential, bot: String, file: Option<PathBuf>) -> Result<()> {
    let bot = resolve_bot(credential, &bot).await?;
    let file = match file {
        Some(path) => {
            let bytes = read_template_file(&path)?;
            client::upload_bot_template(credential, &bytes).await?
        }
        None => {
            let exported: BotTemplateExportResult = client::command_typed(
                credential,
                CommandCall::BotTemplateExport(BotTemplateExport {
                    bot,
                    raw: false,
                    file: None,
                }),
            )
            .await?;
            exported.file
        }
    };
    let _published: BotTemplatePublishResult = client::command_typed(
        credential,
        CommandCall::BotTemplatePublish(BotTemplatePublish { bot, file }),
    )
    .await?;
    let status: BotTemplateStatusResult = client::command_typed(
        credential,
        CommandCall::BotTemplateStatus(BotTemplateStatus { bot }),
    )
    .await?;
    for line in publish_lines(&status) {
        println!("{line}");
    }

    Ok(())
}

/// Shows one Bot's public template link state.
async fn status(credential: &Credential, bot: String) -> Result<()> {
    let bot = resolve_bot(credential, &bot).await?;
    let status: BotTemplateStatusResult = client::command_typed(
        credential,
        CommandCall::BotTemplateStatus(BotTemplateStatus { bot }),
    )
    .await?;
    for line in status_lines(&status) {
        println!("{line}");
    }

    Ok(())
}

/// Revokes one Bot's public template link after confirmation.
async fn revoke(credential: &Credential, bot: String, yes: bool) -> Result<()> {
    let bot = resolve_bot(credential, &bot).await?;
    let stdin = std::io::stdin();
    confirm_template_revoke(
        bot,
        yes,
        stdin.is_terminal(),
        &mut stdin.lock(),
        &mut std::io::stdout().lock(),
    )?;
    let result: BotTemplateRevokeResult = client::command_typed(
        credential,
        CommandCall::BotTemplateRevoke(BotTemplateRevoke { bot }),
    )
    .await?;
    if result.revoked {
        println!("Revoked the public template link.");
    } else {
        println!("No public template link was active.");
    }

    Ok(())
}

/// Imports a `.neha-bot` file or public template link as a new Bot after
/// showing what it contains.
pub(super) async fn import(credential: &Credential, arguments: ImportTemplate) -> Result<()> {
    let ImportTemplate {
        file,
        name,
        computer,
        yes,
    } = arguments;
    let from_url = file.starts_with("http://") || file.starts_with("https://");
    let (digest, preview) = if from_url {
        let preview: BotTemplatePreviewResult = client::command_typed(
            credential,
            CommandCall::BotTemplatePreview(BotTemplatePreview {
                file: None,
                url: Some(file.clone()),
            }),
        )
        .await
        .map_err(url_command_error)?;
        (preview.file.clone(), preview)
    } else {
        let bytes = read_template_file(Path::new(&file))?;
        let digest = client::upload_bot_template(credential, &bytes).await?;
        let preview: BotTemplatePreviewResult = client::command_typed(
            credential,
            CommandCall::BotTemplatePreview(BotTemplatePreview {
                file: Some(digest.clone()),
                url: None,
            }),
        )
        .await?;
        (digest, preview)
    };
    let blocked = preview.hard_blocked
        || preview
            .warnings
            .iter()
            .any(|hit| matches!(hit.severity, TemplateSecretSeverity::HardBlock));
    if blocked {
        // Report only the masked scan rows; never print the rejected template
        // summary before the caller removes the credentials.
        for line in warning_rows(&preview.warnings) {
            println!("{line}");
        }
        let paths = hard_blocked_paths(&preview.warnings);
        if paths.is_empty() {
            bail!(
                "the template contains credentials that must be removed before it can be imported"
            );
        }
        bail!(
            "the template contains credentials at {}; remove them and try again",
            paths.join(", ")
        );
    }
    for line in preview_lines(&preview) {
        println!("{line}");
    }
    let computer = match computer {
        Some(computer) => Some(resolve_computer(credential, &computer).await?),
        None => None,
    };
    let effective_name = name.as_deref().unwrap_or(&preview.template.name);
    let stdin = std::io::stdin();
    confirm_template_import(
        effective_name,
        yes,
        stdin.is_terminal(),
        &mut stdin.lock(),
        &mut std::io::stdout().lock(),
    )?;
    let result: BotTemplateImportResult = client::command_typed(
        credential,
        CommandCall::BotTemplateImport(BotTemplateImport {
            file: Some(digest),
            url: None,
            name,
            computer,
            plugins: None,
        }),
    )
    .await?;
    for line in import_lines(&result) {
        println!("{line}");
    }

    Ok(())
}

/// Reads one `.neha-bot` file, refusing a directory or one over the size cap.
fn read_template_file(path: &Path) -> Result<Vec<u8>> {
    let display = visible_text(&path.to_string_lossy());
    let metadata =
        std::fs::metadata(path).with_context(|| format!("cannot read template file {display}"))?;
    if !metadata.is_file() {
        bail!("{display} is not a file");
    }
    if metadata.len() > MAX_BOT_TEMPLATE_BYTES as u64 {
        bail!(
            "{display} is {} bytes; a Bot template file can be at most {} bytes (2 MiB)",
            metadata.len(),
            MAX_BOT_TEMPLATE_BYTES
        );
    }
    std::fs::read(path).with_context(|| format!("cannot read template file {display}"))
}

/// Writes one template file through a temporary file in the same directory.
fn write_template_file(path: &Path, bytes: &[u8]) -> Result<()> {
    let display = visible_text(&path.to_string_lossy());
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    if !parent.is_dir() {
        bail!(
            "cannot write template file {display}: directory {} does not exist",
            visible_text(&parent.to_string_lossy())
        );
    }
    let mut temp = tempfile::NamedTempFile::new_in(parent).with_context(|| {
        format!(
            "cannot create a temporary file in {}",
            visible_text(&parent.to_string_lossy())
        )
    })?;
    temp.write_all(bytes)
        .with_context(|| format!("cannot write template file {display}"))?;
    temp.flush()
        .with_context(|| format!("cannot flush template file {display}"))?;
    temp.as_file()
        .sync_all()
        .with_context(|| format!("cannot sync template file {display}"))?;
    temp.persist(path)
        .map_err(|error| error.error)
        .with_context(|| format!("cannot write template file {display}"))?;

    Ok(())
}

/// Asks the caller to confirm importing a template unless `--yes` was passed.
///
/// A non-terminal stdin without `--yes` refuses instead of silently creating a
/// Bot, so a script must opt in explicitly.
pub(in crate::cli) fn confirm_template_import(
    name: &str,
    yes: bool,
    interactive: bool,
    input: &mut impl BufRead,
    output: &mut impl Write,
) -> Result<()> {
    if yes {
        return Ok(());
    }
    if !interactive {
        bail!(
            "Bot import is not confirmed: stdin is not a terminal; pass --yes to import without a prompt"
        );
    }
    write!(
        output,
        "Import this template as Bot \"{}\"? [y/N]: ",
        visible_text(name)
    )?;
    output.flush()?;
    let mut answer = String::new();
    if input.read_line(&mut answer)? == 0 {
        bail!("Bot import is not confirmed: cancelled");
    }
    let answer = answer.trim();
    if answer.eq_ignore_ascii_case("y") || answer.eq_ignore_ascii_case("yes") {
        Ok(())
    } else {
        bail!("Bot import is not confirmed: cancelled")
    }
}

/// Asks the caller to confirm revoking a Bot's public template link unless
/// `--yes` was passed.
///
/// A non-terminal stdin without `--yes` refuses instead of silently ending the
/// link, so a script must opt in explicitly.
pub(in crate::cli) fn confirm_template_revoke(
    bot: neha::id::Id,
    yes: bool,
    interactive: bool,
    input: &mut impl BufRead,
    output: &mut impl Write,
) -> Result<()> {
    if yes {
        return Ok(());
    }
    if !interactive {
        bail!(
            "Bot template link revocation is not confirmed: stdin is not a terminal; pass --yes to revoke without a prompt"
        );
    }
    write!(
        output,
        "Revoke the public template link for Bot {bot}? The link stops working for everyone. [y/N]: "
    )?;
    output.flush()?;
    let mut answer = String::new();
    if input.read_line(&mut answer)? == 0 {
        bail!("Bot template link revocation is not confirmed: cancelled");
    }
    let answer = answer.trim();
    if answer.eq_ignore_ascii_case("y") || answer.eq_ignore_ascii_case("yes") {
        Ok(())
    } else {
        bail!("Bot template link revocation is not confirmed: cancelled")
    }
}

/// Returns the lines `neha bot template status` prints for one answer.
pub(in crate::cli) fn status_lines(status: &BotTemplateStatusResult) -> Vec<String> {
    let never_published = status.url.is_none()
        && status.published_at.is_none()
        && status.updated_at.is_none()
        && status.revoked_at.is_none()
        && status.snapshot.is_none();
    if never_published {
        return vec!["Not published.".to_owned()];
    }
    let mut lines = Vec::new();
    if let Some(revoked_at) = &status.revoked_at {
        lines.push("Revoked.".to_owned());
        if let Some(published_at) = &status.published_at {
            lines.push(format!("Published: {published_at}"));
        }
        if let Some(updated_at) = &status.updated_at {
            lines.push(format!("Updated: {updated_at}"));
        }
        lines.push(format!("Revoked: {revoked_at}"));
        return lines;
    }
    match &status.url {
        Some(url) => lines.push(url.clone()),
        None => lines.push("This deployment does not serve public template links.".to_owned()),
    }
    if let Some(published_at) = &status.published_at {
        lines.push(format!("Published: {published_at}"));
    }
    if let Some(updated_at) = &status.updated_at {
        lines.push(format!("Updated: {updated_at}"));
    }
    if let Some(snapshot) = &status.snapshot {
        lines.push(format!("Snapshot: {snapshot}"));
    }
    lines
}

/// Returns the lines `neha bot template publish` prints after publication.
pub(in crate::cli) fn publish_lines(status: &BotTemplateStatusResult) -> Vec<String> {
    let mut lines = Vec::new();
    match &status.url {
        Some(url) => lines.push(format!("Published the public template link: {url}")),
        None => lines
            .push("Published the template, but this deployment serves no public link.".to_owned()),
    }
    if let Some(published_at) = &status.published_at {
        lines.push(format!("Published: {published_at}"));
    }
    if let Some(updated_at) = &status.updated_at {
        lines.push(format!("Updated: {updated_at}"));
    }
    lines
}

/// Maps one URL-mode command refusal to the CLI's stable sentence.
///
/// A gone link names its unavailability; a template that is invalid or carries
/// hard-blocked credentials keeps the Space's masked template message; every
/// other invalid-argument refusal names the generic fetch failure so the
/// caller knows to download the `.neha-bot` file instead.
fn url_command_error(error: anyhow::Error) -> anyhow::Error {
    let Some(refusal) = error.downcast_ref::<SpaceRefusal>() else {
        return error;
    };
    match refusal.code.as_str() {
        "not_found" => anyhow::anyhow!("This template link is no longer available."),
        "invalid_argument"
            if refusal
                .message
                .starts_with("the template carries credentials at ")
                || refusal.message.starts_with("the template is not valid: ") =>
        {
            anyhow::anyhow!("{}", refusal.message)
        }
        "invalid_argument" => anyhow::anyhow!(
            "This link cannot be fetched from this Space. Open it in a browser, download the .neha-bot file, and upload it here instead."
        ),
        _ => error,
    }
}

/// Formats the security-scan hits of one template as warning rows.
pub(in crate::cli) fn warning_rows(hits: &[TemplateSecretHit]) -> Vec<String> {
    hits.iter()
        .map(|hit| {
            let severity = match hit.severity {
                TemplateSecretSeverity::HardBlock => "blocked",
                TemplateSecretSeverity::SoftWarning => "check",
            };
            let snippet = visible_text(hit.snippet.trim());
            if snippet.is_empty() {
                format!(
                    "  {severity} {} at {}",
                    rule_label(&hit.rule),
                    visible_text(&hit.path)
                )
            } else {
                format!(
                    "  {severity} {} at {}: {snippet}",
                    rule_label(&hit.rule),
                    visible_text(&hit.path)
                )
            }
        })
        .collect()
}

/// Returns the deduplicated paths of the hard-blocked hits, sorted.
pub(in crate::cli) fn hard_blocked_paths(hits: &[TemplateSecretHit]) -> Vec<String> {
    let mut paths: Vec<String> = hits
        .iter()
        .filter(|hit| matches!(hit.severity, TemplateSecretSeverity::HardBlock))
        .map(|hit| hit.path.clone())
        .collect();
    paths.sort();
    paths.dedup();
    paths
}

/// Returns the human summary of one preview result, ready to print.
pub(in crate::cli) fn preview_lines(preview: &BotTemplatePreviewResult) -> Vec<String> {
    let summary = &preview.template;
    let mut lines = vec![format!("Template: {}", visible_text(&summary.name))];
    let description = summary.description.trim();
    if !description.is_empty() {
        lines.push(format!("Description: {}", visible_text(description)));
    }
    lines.push(format!(
        "  {} guidelines, {} starter prompts, {} skills ({} scripts), {} recommended plugins, {} setup notes",
        summary.guidelines,
        summary.starter_prompts,
        summary.skills,
        summary.skill_scripts,
        summary.plugins,
        summary.setup_notes,
    ));
    if !preview.plugins.is_empty() {
        lines.push("Recommended plugins:".to_owned());
        for plugin in &preview.plugins {
            lines.push(format!("  - {}", plugin_line(plugin)));
        }
    }
    if preview.skills_instructions_only {
        lines.push(
            "Note: this Space treats Skills as instructions only; imported Skill scripts are kept but will not run."
                .to_owned(),
        );
    }
    if summary.skill_scripts > 0 {
        lines.push(format!(
            "Warning: this template includes {} Skill script(s); importing never runs them. Review them in the app before use.",
            summary.skill_scripts,
        ));
    }
    let warnings = warning_rows(&preview.warnings);
    if !warnings.is_empty() {
        lines.push("Security scan:".to_owned());
        lines.extend(warnings);
    }

    lines
}

/// Returns the lines `neha bot import` prints once the new Bot exists.
pub(in crate::cli) fn import_lines(result: &BotTemplateImportResult) -> Vec<String> {
    let mut lines = vec![
        format!(
            "Imported Bot {} ({}).",
            result.bot,
            visible_text(&result.name)
        ),
        format!("  Chat: {}", result.chat),
        format!("  Computer: {}", result.computer),
    ];
    if !result.enabled_plugins.is_empty() {
        lines.push(format!(
            "  Enabled plugins: {}",
            result.enabled_plugins.join(", ")
        ));
    }
    if !result.skipped_plugins.is_empty() {
        lines.push(format!(
            "  Skipped plugins: {}",
            result.skipped_plugins.join(", ")
        ));
    }
    let warnings = warning_rows(&result.warnings);
    if !warnings.is_empty() {
        lines.push("Potential personal details in this template:".to_owned());
        lines.extend(warnings);
    }

    lines
}

/// Formats one recommended plugin's state for the CLI preview.
fn plugin_line(plugin: &BotTemplatePluginStatus) -> String {
    let name = if plugin.name.trim().is_empty() {
        &plugin.plugin_id
    } else {
        &plugin.name
    };
    let state = match &plugin.state {
        BotTemplatePluginState::Installed => "installed; enabled for the new Bot",
        BotTemplatePluginState::Available if plugin.installed_plugin.is_some() => {
            "installed but disabled; skipped (enable it in Neha first)"
        }
        BotTemplatePluginState::Available if plugin.can_install => {
            "available but not installed; skipped by the CLI (install it in Neha to enable it)"
        }
        BotTemplatePluginState::Available => {
            "available but not installed; skipped (a Space Admin can install it)"
        }
        BotTemplatePluginState::Unknown => "not available in this Space; skipped",
    };
    format!(
        "{} ({}): {state}",
        visible_text(name),
        visible_text(&plugin.plugin_id)
    )
}

/// Returns the CLI label of one secret-scan rule.
fn rule_label(rule: &TemplateSecretRule) -> &'static str {
    match rule {
        TemplateSecretRule::ApiKey => "API key",
        TemplateSecretRule::PrivateKey => "private key",
        TemplateSecretRule::CredentialToken => "credential token",
        TemplateSecretRule::InlineCredentialUrl => "credential URL",
        TemplateSecretRule::Jwt => "JWT",
        TemplateSecretRule::Email => "email address",
        TemplateSecretRule::Phone => "phone number",
        TemplateSecretRule::HomePath => "home path",
        TemplateSecretRule::PrivateIp => "private IP",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use serde_json::{Value, json};

    fn fixture<T: serde::de::DeserializeOwned>(value: Value) -> T {
        serde_json::from_value(value).expect("the fixture fits its response type")
    }

    fn warning(hit: Value) -> TemplateSecretHit {
        fixture(hit)
    }

    fn summary(extra: Value) -> Value {
        let mut base = json!({
            "name": "Cart",
            "description": "Shopping helper.",
            "picture": null,
            "guidelines": 2,
            "starter_prompts": 3,
            "skills": 1,
            "skill_scripts": 1,
            "plugins": 1,
            "setup_notes": 1,
            "soft_warnings": 0,
        });
        if let (Value::Object(base), Value::Object(extra)) = (&mut base, extra) {
            for (key, value) in extra {
                base.insert(key, value);
            }
        }
        base
    }

    #[test]
    fn a_warning_row_names_the_path_rule_and_cleaned_snippet() {
        let hits = [
            warning(json!({
                "path": "guidelines[0]",
                "severity": "soft_warning",
                "rule": "email",
                "snippet": "write to user@example.com",
            })),
            warning(json!({
                "path": "skills[0].body",
                "severity": "hard_block",
                "rule": "api_key",
                "snippet": "sk-[redacted]",
            })),
        ];

        let rows = warning_rows(&hits);

        assert_eq!(
            rows,
            [
                "  check email address at guidelines[0]: write to user@example.com",
                "  blocked API key at skills[0].body: sk-[redacted]",
            ]
        );
        assert_eq!(hard_blocked_paths(&hits), vec!["skills[0].body".to_owned()]);
    }

    #[test]
    fn preview_lines_report_counts_plugin_states_and_script_review() {
        let preview: BotTemplatePreviewResult = fixture(json!({
            "file": "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
            "size": 128,
            "template": summary(json!({})),
            "plugins": [
                {
                    "plugin_id": "office",
                    "name": "Office",
                    "reason": "For spreadsheets.",
                    "state": "installed",
                    "installed_plugin": "01900000-0000-7000-8000-000000000010",
                    "can_install": false,
                },
                {
                    "plugin_id": "calendar",
                    "name": "Calendar",
                    "reason": "For schedules.",
                    "state": "available",
                    "installed_plugin": null,
                    "can_install": true,
                },
                {
                    "plugin_id": "mystery",
                    "name": "Mystery",
                    "reason": "Unknown here.",
                    "state": "unknown",
                    "installed_plugin": null,
                    "can_install": false,
                },
            ],
            "can_install_plugins": true,
            "skills_instructions_only": true,
            "warnings": [
                {
                    "path": "guidelines[0]",
                    "severity": "soft_warning",
                    "rule": "email",
                    "snippet": "user@example.com",
                },
            ],
            "hard_blocked": false,
        }));

        let lines = preview_lines(&preview);

        assert!(lines[0] == "Template: Cart", "{lines:?}");
        assert!(lines[1] == "Description: Shopping helper.", "{lines:?}");
        assert_eq!(
            lines[2],
            "  2 guidelines, 3 starter prompts, 1 skills (1 scripts), 1 recommended plugins, 1 setup notes"
        );
        assert!(
            lines.iter().any(|line| {
                line.contains("Office (office): installed; enabled for the new Bot")
            })
        );
        assert!(
            lines
                .iter()
                .any(|line| { line.contains("available but not installed; skipped by the CLI") })
        );
        assert!(lines.iter().any(|line| {
            line.contains("Mystery (mystery): not available in this Space; skipped")
        }));
        assert!(lines.iter().any(|line| {
            line.contains("treated as instructions only") || line.contains("instructions only")
        }));
        assert!(
            lines
                .iter()
                .any(|line| line.contains("1 Skill script(s); importing never runs them")),
            "{lines:?}"
        );
        assert!(
            lines
                .iter()
                .any(|line| line.contains("check email address at guidelines[0]")),
            "{lines:?}"
        );
    }

    #[test]
    fn import_lines_name_the_created_bot_and_its_plugins() {
        let result: BotTemplateImportResult = fixture(json!({
            "bot": "01900000-0000-7000-8000-000000000001",
            "chat": "01900000-0000-7000-8000-000000000002",
            "computer": "01900000-0000-7000-8000-000000000003",
            "name": "Cart",
            "warnings": [],
            "enabled_plugins": ["office"],
            "skipped_plugins": ["calendar"],
        }));

        let lines = import_lines(&result);

        assert_eq!(
            lines,
            [
                "Imported Bot 01900000-0000-7000-8000-000000000001 (Cart).",
                "  Chat: 01900000-0000-7000-8000-000000000002",
                "  Computer: 01900000-0000-7000-8000-000000000003",
                "  Enabled plugins: office",
                "  Skipped plugins: calendar",
            ]
        );
    }

    #[test]
    fn confirm_template_import_requires_yes_unless_confirmed() {
        let mut output = Vec::new();
        confirm_template_import("Cart", true, false, &mut "n\n".as_bytes(), &mut output).unwrap();
        assert!(output.is_empty(), "--yes asks no question");

        let error =
            confirm_template_import("Cart", false, false, &mut "y\n".as_bytes(), &mut output)
                .unwrap_err()
                .to_string();
        assert!(error.contains("--yes"), "{error}");

        output.clear();
        for answer in ["y\n", "YES\n"] {
            confirm_template_import("Cart", false, true, &mut answer.as_bytes(), &mut output)
                .unwrap();
        }
        let prompt = String::from_utf8(output).unwrap();
        assert!(
            prompt.contains("Import this template as Bot \"Cart\"?"),
            "{prompt}"
        );
        for answer in ["n\n", "\n", ""] {
            assert!(
                confirm_template_import(
                    "Cart",
                    false,
                    true,
                    &mut answer.as_bytes(),
                    &mut Vec::new(),
                )
                .is_err(),
                "a declined or closed confirmation must not import"
            );
        }
    }

    #[test]
    fn a_template_file_is_written_and_an_oversized_one_is_refused_early() {
        let directory = tempfile::tempdir().unwrap();
        let out = directory.path().join("cart.neha-bot");
        write_template_file(&out, b"{\"format\":\"neha-bot-template\"}").unwrap();
        assert_eq!(
            std::fs::read(&out).unwrap(),
            b"{\"format\":\"neha-bot-template\"}"
        );
        // Writing again replaces the previous file.
        write_template_file(&out, b"replacement").unwrap();
        assert_eq!(std::fs::read(&out).unwrap(), b"replacement");
        let error = write_template_file(&directory.path().join("missing/cart.neha-bot"), b"x")
            .unwrap_err()
            .to_string();
        assert!(error.contains("does not exist"), "{error}");

        let oversized = directory.path().join("oversized.neha-bot");
        let file = std::fs::File::create(&oversized).unwrap();
        file.set_len(MAX_BOT_TEMPLATE_BYTES as u64 + 1).unwrap();
        let error = read_template_file(&oversized).unwrap_err().to_string();
        assert!(error.contains("2 MiB"), "{error}");
        assert_eq!(
            read_template_file(&out).unwrap(),
            b"replacement",
            "a normal template file is read as is"
        );
    }

    fn status_fixture(extra: Value) -> BotTemplateStatusResult {
        let mut base = json!({"bot": neha::id::Id::new()});
        if let (Value::Object(base), Value::Object(extra)) = (&mut base, extra) {
            for (key, value) in extra {
                base.insert(key, value);
            }
        }
        fixture(base)
    }

    #[test]
    fn status_lines_report_never_published_active_and_revoked_links() {
        let never = status_fixture(json!({}));
        assert_eq!(status_lines(&never), ["Not published."]);

        let active = status_fixture(json!({
            "url": "https://pages.example.com/t/token",
            "published_at": "2026-12-22T10:00:01Z",
            "updated_at": "2026-12-22T10:05:02Z",
            "snapshot": "a".repeat(64),
        }));
        let lines = status_lines(&active);
        assert_eq!(lines[0], "https://pages.example.com/t/token");
        assert!(
            lines
                .iter()
                .any(|line| line == &format!("Published: {}", active.published_at.unwrap())),
            "{lines:?}"
        );
        assert!(
            lines
                .iter()
                .any(|line| line == &format!("Updated: {}", active.updated_at.unwrap())),
            "{lines:?}"
        );
        assert!(
            lines
                .iter()
                .any(|line| line == &format!("Snapshot: {}", "a".repeat(64))),
            "{lines:?}"
        );

        let unserved = status_fixture(json!({
            "published_at": "2026-12-22T10:00:01Z",
            "updated_at": "2026-12-22T10:05:02Z",
        }));
        let lines = status_lines(&unserved);
        assert_eq!(
            lines[0],
            "This deployment does not serve public template links."
        );
        assert!(lines.iter().any(|line| line.starts_with("Published: ")));
        assert!(lines.iter().any(|line| line.starts_with("Updated: ")));
        assert!(!lines.iter().any(|line| line.starts_with("Snapshot: ")));

        let revoked = status_fixture(json!({
            "published_at": "2026-12-22T10:00:01Z",
            "updated_at": "2026-12-22T10:05:02Z",
            "revoked_at": "2026-12-22T10:06:03Z",
        }));
        let lines = status_lines(&revoked);
        assert_eq!(lines[0], "Revoked.");
        assert!(lines.iter().any(|line| line.starts_with("Published: ")));
        assert!(lines.iter().any(|line| line.starts_with("Updated: ")));
        assert!(lines.iter().any(|line| line.starts_with("Revoked: ")));
        assert!(!lines.iter().any(|line| line.contains("/t/")));
    }

    #[test]
    fn publish_lines_name_the_link_or_the_unserved_deployment() {
        let active = status_fixture(json!({
            "url": "https://pages.example.com/t/token",
            "published_at": "2026-12-22T10:00:01Z",
            "updated_at": "2026-12-22T10:05:02Z",
        }));
        let lines = publish_lines(&active);
        assert!(
            lines[0].contains("https://pages.example.com/t/token"),
            "{lines:?}"
        );
        assert!(lines.iter().any(|line| line.starts_with("Published: ")));
        assert!(lines.iter().any(|line| line.starts_with("Updated: ")));

        let unserved = status_fixture(json!({
            "published_at": "2026-12-22T10:00:01Z",
            "updated_at": "2026-12-22T10:05:02Z",
        }));
        let lines = publish_lines(&unserved);
        assert!(lines[0].contains("serves no public link"), "{lines:?}");
        assert!(lines.iter().any(|line| line.starts_with("Published: ")));
    }

    #[test]
    fn confirm_template_revoke_requires_yes_unless_confirmed() {
        let bot = neha::id::Id::new();
        let mut output = Vec::new();
        confirm_template_revoke(bot, true, false, &mut "n\n".as_bytes(), &mut output).unwrap();
        assert!(output.is_empty(), "--yes asks no question");

        let error = confirm_template_revoke(bot, false, false, &mut "y\n".as_bytes(), &mut output)
            .unwrap_err()
            .to_string();
        assert!(error.contains("--yes"), "{error}");

        output.clear();
        for answer in ["y\n", "YES\n"] {
            confirm_template_revoke(bot, false, true, &mut answer.as_bytes(), &mut output).unwrap();
        }
        let prompt = String::from_utf8(output).unwrap();
        assert!(
            prompt.contains(&format!("Revoke the public template link for Bot {bot}?")),
            "{prompt}"
        );
        assert!(prompt.contains("stops working for everyone"), "{prompt}");
        for answer in ["n\n", "\n", ""] {
            assert!(
                confirm_template_revoke(bot, false, true, &mut answer.as_bytes(), &mut Vec::new(),)
                    .is_err(),
                "a declined or closed confirmation must not revoke"
            );
        }
    }

    #[test]
    fn url_command_errors_map_to_the_two_fixed_url_sentences() {
        let refusal = |code: &str, message: &str| {
            anyhow::Error::new(SpaceRefusal {
                code: code.to_owned(),
                message: message.to_owned(),
            })
        };
        let unreachable = "This link cannot be fetched from this Space. Open it in a browser, download the .neha-bot file, and upload it here instead.";

        assert_eq!(
            url_command_error(refusal("not_found", "no such template file")).to_string(),
            "This template link is no longer available."
        );
        assert_eq!(
            url_command_error(refusal("invalid_argument", unreachable)).to_string(),
            unreachable
        );
        assert_eq!(
            url_command_error(refusal("invalid_argument", "some other refusal")).to_string(),
            unreachable
        );
        assert_eq!(
            url_command_error(refusal(
                "invalid_argument",
                "the template is not valid: bad format"
            ))
            .to_string(),
            "the template is not valid: bad format"
        );
        assert_eq!(
            url_command_error(refusal(
                "invalid_argument",
                "the template carries credentials at guidelines[0]"
            ))
            .to_string(),
            "the template carries credentials at guidelines[0]"
        );
        assert_eq!(
            url_command_error(refusal("forbidden", "not your Bot")).to_string(),
            "the Space refused (forbidden): not your Bot"
        );
        assert_eq!(
            url_command_error(anyhow::anyhow!("the Space could not be reached")).to_string(),
            "the Space could not be reached"
        );
    }
}
