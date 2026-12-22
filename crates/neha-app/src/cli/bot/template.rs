//! `neha bot template export` and `neha bot import`.

use std::io::{BufRead, IsTerminal as _, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, bail};
use clap::Subcommand;
use neha::surface::{BotTemplateExport, BotTemplateImport, BotTemplatePreview, CommandCall};
use neha::template::{
    MAX_BOT_TEMPLATE_BYTES, TemplateSecretHit, TemplateSecretRule, TemplateSecretSeverity,
};
use neha_space::commands::responses::{
    BotTemplateExportResult, BotTemplateImportResult, BotTemplatePluginState,
    BotTemplatePluginStatus, BotTemplatePreviewResult,
};

use super::super::resolve::{resolve_bot, resolve_computer};
use super::super::visible_text;
use crate::client;
use crate::client::Credential;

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

/// Imports a `.neha-bot` file as a new Bot after showing what it contains.
pub(super) async fn import(credential: &Credential, arguments: ImportTemplate) -> Result<()> {
    let ImportTemplate {
        file,
        name,
        computer,
        yes,
    } = arguments;
    if file.starts_with("http://") || file.starts_with("https://") {
        bail!(
            "importing a template from a URL is not supported yet; download the .neha-bot file and pass its path"
        );
    }
    let bytes = read_template_file(Path::new(&file))?;
    let digest = client::upload_bot_template(credential, &bytes).await?;
    let preview: BotTemplatePreviewResult = client::command_typed(
        credential,
        CommandCall::BotTemplatePreview(BotTemplatePreview {
            file: digest.clone(),
        }),
    )
    .await?;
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
            file: digest,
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
}
