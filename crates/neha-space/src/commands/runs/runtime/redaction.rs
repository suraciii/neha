//! Vault selection and reasoning/action redaction rules.

use super::*;

/// Replaces each Workspace directory in a tool result with the redaction
/// marker, so a non-owner acting on a Local Computer never reads its path.
pub(super) fn hide_workspace_paths(text: &str, prefixes: &[String]) -> String {
    let mut hidden = text.to_owned();
    for prefix in prefixes {
        let prefix = prefix.trim_end_matches(['/', '\\']);
        if !prefix.is_empty() && hidden.contains(prefix) {
            hidden = hidden.replace(prefix, neha::redact::REDACTED);
        }
    }
    hidden
}

/// Resolves the Vault selection shared by action and reasoning redaction.
async fn selected_vault_values(
    state: neha_record::state::StateRef<'_>,
    store: &dyn neha_record_sql::store::RecordBackend,
    secrets: Option<&Secrets>,
    system_env: &[(String, String)],
    acting: Id,
    bot: Id,
    run: Id,
) -> Result<VaultSelection, String> {
    let Some(secrets) = secrets else {
        return Ok(VaultSelection {
            environment: secret_pairs_from_plain(system_env),
            ..VaultSelection::default()
        });
    };
    let (environment, unreadable) =
        secret_environment(store, state, secrets, acting, bot, Some(run)).await?;
    let mut selection = VaultSelection {
        environment: secret_pairs_from_plain(system_env),
        secret_files: Vec::new(),
        entries: Vec::with_capacity(environment.len()),
        values: Vec::new(),
        unreadable,
    };
    for secret in environment {
        selection.environment.extend(secret.variables);
        selection.secret_files.extend(secret.files);
        selection.entries.push(secret.entry);
        selection.values.extend(secret.values);
    }

    Ok(selection)
}

/// The Vault-aware reasoning scrubber used by one Run execution.
pub(crate) struct VaultReasoningRedactor<'a> {
    secret: Option<String>,
    system_env: Vec<(String, String)>,
    state: neha_record::state::StateRef<'a>,
    store: &'a dyn neha_record_sql::store::RecordBackend,
    secrets: Option<&'a Secrets>,
    computer: Id,
    bot: Id,
    acting: Id,
    run: Id,
}

impl<'a> VaultReasoningRedactor<'a> {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        secret: Option<String>,
        system_env: Vec<(String, String)>,
        state: neha_record::state::StateRef<'a>,
        store: &'a dyn neha_record_sql::store::RecordBackend,
        secrets: Option<&'a Secrets>,
        computer: Id,
        bot: Id,
        acting: Id,
        run: Id,
    ) -> Self {
        Self {
            secret,
            system_env,
            state,
            store,
            secrets,
            computer,
            bot,
            acting,
            run,
        }
    }
}

impl ReasoningRedactor for VaultReasoningRedactor<'_> {
    fn row(
        &self,
        capture: ReasoningCapture,
    ) -> std::pin::Pin<
        Box<
            dyn std::future::Future<
                    Output = Result<neha_record_sql::store::ReasoningRow, LoopError>,
                > + Send
                + '_,
        >,
    > {
        Box::pin(async move {
            if capture.text.is_none() {
                return Ok(reasoning_row(capture));
            }
            let selection = selected_vault_values(
                self.state,
                self.store,
                self.secrets,
                &self.system_env,
                self.acting,
                self.bot,
                self.run,
            )
            .await;
            let Ok(selection) = selection else {
                return Ok(reasoning_row(ReasoningCapture {
                    text: None,
                    redacted: capture.redacted,
                }));
            };
            let Some(values) = redaction_values(
                self.state,
                self.store,
                bot_secrets(self.secrets),
                self.acting,
                self.computer,
                &selection,
            )
            .await
            else {
                // The reply still commits; only its reasoning is hidden when
                // the Space cannot name every value it must erase.
                return Ok(reasoning_row(ReasoningCapture {
                    text: None,
                    redacted: capture.redacted,
                }));
            };
            let scrubbed = Scrubbed::from_secret_values(self.secret.as_deref(), &values);
            Ok(reasoning_row_with(capture, &scrubbed))
        })
    }

    fn review_texts<'a>(
        &'a self,
        texts: Vec<String>,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Option<Vec<String>>> + Send + 'a>> {
        Box::pin(async move {
            // Reviewing is never worth a partial scrub: when the Space cannot
            // name every value the Computer holds, the caller asks the User.
            let selection = selected_vault_values(
                self.state,
                self.store,
                self.secrets,
                &self.system_env,
                self.acting,
                self.bot,
                self.run,
            )
            .await
            .ok()?;
            let values = redaction_values(
                self.state,
                self.store,
                bot_secrets(self.secrets),
                self.acting,
                self.computer,
                &selection,
            )
            .await?;
            let scrubbed = Scrubbed::from_secret_values(self.secret.as_deref(), &values);

            Some(texts.into_iter().map(|text| scrubbed.text(&text)).collect())
        })
    }

    fn scrub_summary<'a>(
        &'a self,
        text: &'a str,
        limit: usize,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Option<String>> + Send + 'a>> {
        Box::pin(async move {
            // Free-text display summaries fail closed: a Space that cannot
            // name every value this Run must erase drops the summary so the
            // caller falls back to its deterministic rule summary.
            let selection = selected_vault_values(
                self.state,
                self.store,
                self.secrets,
                &self.system_env,
                self.acting,
                self.bot,
                self.run,
            )
            .await
            .ok()?;
            let values = redaction_values(
                self.state,
                self.store,
                bot_secrets(self.secrets),
                self.acting,
                self.computer,
                &selection,
            )
            .await?;
            let scrubbed = Scrubbed::from_secret_values(self.secret.as_deref(), &values);
            sanitize_summary(text, &scrubbed, limit)
        })
    }
}

impl RedactingRuntime<'_> {
    /// Resolves the Vault entries one action receives now.
    ///
    /// It reads the record and the sealed store each time, on purpose: the
    /// Vault is the User's, and the User may remove an entry while the Bot
    /// works. A value the Space cannot read is left out of the environment:
    /// the action still runs with the other entries. A strict caller (an MCP
    /// call, a recovered output) checks `unreadable` and refuses value-free
    /// instead of acting on a partial selection.
    pub(crate) async fn vault_selection(&self) -> Result<VaultSelection, String> {
        selected_vault_values(
            self.state,
            self.store,
            self.secrets,
            &self.system_env,
            self.acting,
            self.bot,
            self.run,
        )
        .await
    }

    /// Resolves only the Vault values a non-delivering action's scrubber
    /// needs; shell and process delivery stays on [`Self::vault_selection`].
    pub(super) async fn vault_scrubber_selection(&self) -> Result<VaultSelection, String> {
        let Some(secrets) = self.secrets else {
            return Ok(VaultSelection::default());
        };
        secret_scrubber_selection(
            self.store,
            self.state,
            secrets,
            self.acting,
            self.bot,
            Some(self.run),
        )
        .await
    }

    /// Finalizes one Computer action's result: scrubs it or withholds it.
    ///
    /// The scrubber gets this action's delivered values plus every value the
    /// acting Computer was exposed to before. A historical value is
    /// redaction-only: opening it here never places it in the environment, the
    /// audit, the log, or the record; it only lets the result lose a copy the
    /// Computer's shared workspace may still hold, which a Bot that never
    /// selected the entry could otherwise echo.
    ///
    /// A historical entry that cannot be read now already has a value on the
    /// Computer that the Space cannot name, so the result is withheld whole
    /// with the neutral note instead of being scrubbed. The same withholding
    /// applies when the action's own selection named an entry this Computer was
    /// delivered before and that entry cannot be read now: its earlier value is
    /// unknown.
    #[cfg(test)]
    pub(crate) async fn finalize_result(
        &self,
        result: neha_computer::ActionResult,
        selection: &VaultSelection,
    ) -> neha_computer::ActionResult {
        self.finalize_result_for(self.computer, result, selection)
            .await
    }

    /// Finalizes one Computer action's result for `target`.
    ///
    /// A User acting for a Local Computer's owner sees the machine's
    /// directories; another User acting through a shared Bot does not.
    pub(crate) async fn finalize_result_for(
        &self,
        target: Id,
        result: neha_computer::ActionResult,
        selection: &VaultSelection,
    ) -> neha_computer::ActionResult {
        self.finalize_result_with_extra(target, result, selection, &[])
            .await
    }

    /// Finalizes one Computer action's result, also scrubbing any borrowed
    /// secret owner that was not copied into the ordinary selection values.
    pub(super) async fn finalize_result_with_extra(
        &self,
        target: Id,
        result: neha_computer::ActionResult,
        selection: &VaultSelection,
        extra: &[&str],
    ) -> neha_computer::ActionResult {
        let Some(values) = redaction_values(
            self.state,
            self.store,
            bot_secrets(self.secrets),
            self.acting,
            self.computer,
            selection,
        )
        .await
        else {
            return withheld_vault_result(result);
        };
        let scrubber = if extra.is_empty() {
            self.scrubbed(&values)
        } else {
            Scrubbed::new_with_extra(self.secret.as_deref(), &values, extra)
        };
        let result = self.hide_local_workspace(target, result);
        redacted_result(result, &scrubber)
    }

    /// Returns the Local Computer Workspace directories a non-owner acting for
    /// this Run must not see in a tool result.
    pub(super) fn hidden_workspace_prefixes(&self, target: Id) -> Vec<String> {
        let computer = self
            .state
            .read()
            .ok()
            .and_then(|state| state.computers.get(&target).cloned());
        let Some(computer) = computer else {
            return Vec::new();
        };
        if computer.kind != "local" || computer.owner == self.acting {
            return Vec::new();
        }
        let mut prefixes = Vec::new();
        let pinned = if target == self.computer {
            self.inner.pinned_workspace()
        } else {
            self.granted.lock().ok().and_then(|granted| {
                granted
                    .get(&target)
                    .and_then(|(_, runtime)| runtime.pinned_workspace())
            })
        };
        if let Some(pinned) = pinned {
            prefixes.push(pinned);
        }
        if !computer.workspace.trim().is_empty() {
            prefixes.push(computer.workspace);
        }
        prefixes
    }

    /// Replaces the owner's Local Workspace paths in a tool result with the
    /// neutral redaction marker.
    pub(super) fn hide_local_workspace(
        &self,
        target: Id,
        mut result: neha_computer::ActionResult,
    ) -> neha_computer::ActionResult {
        let prefixes = self.hidden_workspace_prefixes(target);
        if prefixes.is_empty() {
            return result;
        }
        result.output.text = hide_workspace_paths(&result.output.text, &prefixes);
        if let Some(error) = &mut result.error {
            *error = hide_workspace_paths(error, &prefixes);
        }
        if let Some(shell) = result.output.shell.as_mut() {
            shell.stdout = hide_workspace_paths(&shell.stdout, &prefixes);
        }
        result
    }

    /// Builds the scrubber one session answer is read through.
    ///
    /// The rules the session started under join the target Computer's current
    /// ones. The startup Bot token is added as a value too: a Run recovery may
    /// issue a new token, and the old one is still a secret the session holds.
    pub(super) fn process_scrubber(
        &self,
        launch: &LaunchSecrets,
        current: &[SecretString],
    ) -> Scrubbed {
        process_scrubber(self.secret.as_deref(), launch, current)
    }

    /// Resolves the redaction rules a session's start pins.
    ///
    /// The set is the same one the start's answer is scrubbed with: the
    /// selection this call delivers plus the historical values the target
    /// Computer may already hold. `None` means the Space cannot name every
    /// value, so the start must not happen.
    pub(super) async fn startup_redaction_values(
        &self,
        computer: Id,
        selection: &VaultSelection,
    ) -> Option<Vec<SecretString>> {
        redaction_values(
            self.state,
            self.store,
            bot_secrets(self.secrets),
            self.acting,
            computer,
            selection,
        )
        .await
    }

    /// Opens the historical values this Computer may still hold.
    ///
    /// `None` means the output must be withheld: a batch query failed, or a
    /// still-owned historical entry no longer opens or changed generation.
    /// Entries deleted or owned by another User are skipped.
    #[cfg(test)]
    pub(crate) async fn historical_values(
        &self,
        secrets: &Secrets,
        previous: Vec<VaultValueRef>,
    ) -> Option<Vec<SecretString>> {
        historical_values(self.state, self.store, secrets, self.acting, previous).await
    }

    /// The values a recovered action's output is scrubbed with.
    ///
    /// A recovered action's output can repeat a Vault value an earlier action
    /// received, so the selection must be readable before the output enters
    /// the record. When it cannot be read the action records a value-free
    /// failure instead of the unscrubbed output.
    pub(crate) async fn recovered_action_values(&self) -> Result<Vec<SecretString>, String> {
        let selection = self.vault_selection().await?;
        // A recovered output can repeat a value an earlier action received, so
        // the selection must be whole: a partial scrubber would record the
        // unreadable entry's value in plain text.
        if let Some(unreadable) = selection.unreadable.first() {
            tracing::warn!(
                target: "neha::vault",
                event = "vault.fail",
                entry = %unreadable.entry,
                name = %unreadable.name,
                "an unreadable Vault entry stops a recovered action"
            );
            return Err(format!(
                "I could not read the Vault entry \"{}\".",
                unreadable.name
            ));
        }

        Ok(selection.values)
    }

    /// Records one `neha.vault.used` per entry this action carries.
    ///
    /// The audit is written before the action runs: a use that cannot be
    /// recorded stops the action, so a credential never runs unaudited. An
    /// action whose selection is empty records nothing.
    pub(crate) async fn audit_vault_use(
        &self,
        entries: &[Id],
        computer: Id,
    ) -> Result<(), LoopError> {
        if entries.is_empty() {
            return Ok(());
        }
        let Some(log) = &self.log else {
            return Err(LoopError::Record(
                "this runtime cannot record a Vault use".to_owned(),
            ));
        };
        let drafts = entries
            .iter()
            .map(|entry| {
                log.bot_draft(
                    EventKind::VaultUsed,
                    json!({"entry": entry, "bot": self.bot, "computer": computer}),
                )
            })
            .collect();

        log.append(drafts).await
    }
}
