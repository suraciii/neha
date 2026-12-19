//! Vault credential requests and answers of one Run.
//!
//! Plans and records one `request_credential` call, answers a User's Vault
//! decision, lists usable entries, and forgets an entry.

use neha::id::Id;
use neha::record::{EventDraft, EventKind};
use neha::vault::VaultTemplate;
use neha_loop::tools::{ListedCredential, granted_output};
use neha_loop::{LoopError, RecordedCall as LoopCall, VaultAnswer};
use neha_record::state::VaultRequestView;
use neha_record::store::VaultValueWrite;
use serde_json::json;

use super::answers::{CredentialRequest, plan_credential_request_with_pending};
use super::recorder::RunRecorder;

impl RunRecorder<'_> {
    /// Answers one Vault call from the request it already made.
    pub async fn answer_vault_request(
        &mut self,
        step: u32,
        call: &LoopCall,
        request: &VaultRequestView,
    ) -> Result<VaultAnswer, LoopError> {
        if request.expired {
            let answer = "expired".to_owned();
            self.answer_vault_call(step, call, &answer).await?;
            return Ok(VaultAnswer::Answered(answer));
        }
        // A decline ends the card and resumes the Run; the Bot's call reads the
        // refusal and continues.
        if request.declined {
            let answer = format!(
                "The user declined to provide the credential \"{}\".",
                request.name
            );
            self.answer_vault_call(step, call, &answer).await?;
            return Ok(VaultAnswer::Answered(answer));
        }
        // A grant names the entry the User authorized, never the name the card
        // asked for: the Bot receives that entry's own name and values.
        if let Some(entry) = request.granted_entry {
            let granted = {
                let state = self
                    .log
                    .state()
                    .read()
                    .map_err(|_| LoopError::Record("the Space state is locked".to_owned()))?;
                state.vault_entry(entry).map(Self::listed_credential)
            };
            let Some(granted) = granted else {
                return Err(LoopError::Record(
                    "the granted Vault entry is gone".to_owned(),
                ));
            };
            let answer = granted_output(&granted);
            self.answer_vault_call(step, call, &answer).await?;
            return Ok(VaultAnswer::Answered(answer));
        }
        if !request.saved {
            return Ok(VaultAnswer::Wait);
        }
        // A structured entry answers with its variables and public values; the
        // legacy single value keeps the answer every earlier record holds.
        let answer = if request.entry_schema().is_some() {
            let saved = {
                let state = self
                    .log
                    .state()
                    .read()
                    .map_err(|_| LoopError::Record("the Space state is locked".to_owned()))?;
                state
                    .vault_entry(request.request)
                    .map(Self::listed_credential)
            };
            match saved {
                Some(saved) => granted_output(&saved),
                None => neha_loop::tools::request_output(&request.name),
            }
        } else {
            neha_loop::tools::request_output(&request.name)
        };
        self.answer_vault_call(step, call, &answer).await?;

        Ok(VaultAnswer::Answered(answer))
    }

    /// Returns one Vault entry as the Bot's tools name it.
    fn listed_credential(view: &neha_record::state::VaultView) -> ListedCredential {
        ListedCredential {
            name: view.name.clone(),
            label: view.label.clone(),
            template: view.template,
            hint: view.hint.clone(),
            values: view.values.clone().unwrap_or_default(),
            variables: view.variables(),
        }
    }

    /// Plans one credential request, records it, and returns a refusal when
    /// the request cannot be made.
    pub async fn request_credential(
        &mut self,
        step: u32,
        call: &LoopCall,
        request: &neha_loop::tools::VaultCall,
    ) -> Result<Option<String>, LoopError> {
        let neha_loop::tools::VaultCall::Request {
            label,
            purpose,
            kind,
            name,
            replace,
            ephemeral_only,
            template,
            schema,
            defaults,
        } = request
        else {
            return Err(LoopError::Record(
                "a credential request is not a request".to_owned(),
            ));
        };
        let request_id = Id::new();
        let derived_name = match name {
            Some(name) => name.clone(),
            None if *ephemeral_only => {
                let suffix: String = request_id
                    .to_string()
                    .chars()
                    .filter(char::is_ascii_alphanumeric)
                    .take(12)
                    .map(|c| c.to_ascii_lowercase())
                    .collect();
                format!("once-{suffix}")
            }
            None => {
                return Ok(Some(
                    "request_credential needs a name unless ephemeral_only is true".to_owned(),
                ));
            }
        };
        let (label, purpose, name) = (label.as_str(), purpose.as_str(), derived_name.as_str());
        let (kind, replace, ephemeral_only) = (*kind, *replace, *ephemeral_only);
        let pending_requests = self
            .log
            .store()
            .reader()
            .pending_vault_requests(Some(self.log.acting), None, false)
            .await
            .map_err(|error| LoopError::Record(error.to_string()))?;
        let replaced = {
            let state = self
                .log
                .state()
                .read()
                .map_err(|_| LoopError::Record("the Space state is locked".to_owned()))?;
            match plan_credential_request_with_pending(
                &state,
                &pending_requests,
                CredentialRequest {
                    acting: self.log.acting,
                    bot: self.log.bot,
                    kind,
                    name,
                    label,
                    purpose,
                    replace,
                    ephemeral_only,
                    template: *template,
                    schema: schema.as_ref(),
                    defaults: defaults.as_ref(),
                },
            ) {
                Ok(replaced) => replaced,
                Err(refusal) => return Ok(Some(refusal)),
            }
        };
        let index = self.call_index(step, call)?;
        let request = request_id;
        // The request names the call it answers and the entry it replaces; the
        // projection records the run as waiting for the User.
        // A schema without a template is the custom one; the event names both
        // the way its own validation asks.
        let (template, schema) = match (template, schema) {
            (Some(template), schema) => (Some(*template), (*schema).clone()),
            (None, Some(schema)) => (Some(VaultTemplate::Custom), Some((*schema).clone())),
            (None, None) => (None, None),
        };
        let structured =
            template.is_some() || schema.is_some() || defaults.is_some() || ephemeral_only;
        let mut data = json!({
            "request": request,
            "run": self.log.run,
            "chat": self.log.chat,
            "bot": self.log.bot,
            "acting": self.log.acting,
            "step": step,
            "index": index,
            "call": call.call,
            "kind": kind,
            "name": name,
            "label": label,
            "purpose": purpose,
            "replace": replaced,
            "expires_at": self.log.expires_at().await?,
        });
        if structured {
            data["template"] = json!(template);
            data["schema"] = json!(schema);
            data["defaults"] = json!(defaults);
            if ephemeral_only {
                data["ephemeral_only"] = json!(true);
            }
        }
        let mut draft = self.log.bot_draft(EventKind::VaultRequested, data);
        if structured {
            draft = draft.at_version(2);
        }
        let drafts = vec![draft];
        self.log.append(drafts).await?;

        Ok(None)
    }

    /// Returns the answer to one `list_credentials` call.
    pub fn vault_list_answer(&self) -> Result<String, LoopError> {
        let state = self
            .log
            .state()
            .read()
            .map_err(|_| LoopError::Record("the Space state is locked".to_owned()))?;
        let entries: Vec<ListedCredential> = state
            .usable_vault_entries(self.log.acting, self.log.bot, Some(self.log.run))
            .into_iter()
            .map(Self::listed_credential)
            .collect();

        Ok(neha_loop::tools::list_output(&entries))
    }

    /// Plans one `delete_credential` call: its removal event and its answer,
    /// or the refusal when the Bot may not use that entry.
    pub fn delete_credential(
        &self,
        name: &str,
    ) -> Result<(Vec<EventDraft>, String, Vec<VaultValueWrite>), LoopError> {
        let entry = {
            let state = self
                .log
                .state()
                .read()
                .map_err(|_| LoopError::Record("the Space state is locked".to_owned()))?;
            state
                .usable_vault_entries(self.log.acting, self.log.bot, Some(self.log.run))
                .into_iter()
                // A one-off grant admits the entry to this Run; it does not
                // give the Bot the entry, so it may not delete it.
                .filter(|entry| entry.bots.allows(self.log.bot))
                .find(|entry| entry.name == name)
                .map(|entry| entry.entry)
        };
        let Some(entry) = entry else {
            return Ok((
                Vec::new(),
                format!("The Vault holds no entry named \"{name}\" that you may forget."),
                Vec::new(),
            ));
        };
        let draft = self
            .log
            .bot_draft(EventKind::VaultRemoved, json!({"entry": entry}));

        Ok((
            vec![draft],
            format!("Forgot the Vault entry \"{name}\"."),
            vec![VaultValueWrite::Delete { entry }],
        ))
    }

    /// Appends the answer one Vault tool call gives its Bot.
    pub async fn answer_vault_call(
        &mut self,
        step: u32,
        call: &LoopCall,
        answer: &str,
    ) -> Result<(), LoopError> {
        let draft = self.vault_answered(step, call, answer)?;
        self.log.append(vec![draft]).await
    }

    /// Returns the event that records one Vault call's answer.
    pub fn vault_answered(
        &self,
        step: u32,
        call: &LoopCall,
        answer: &str,
    ) -> Result<EventDraft, LoopError> {
        Ok(self.log.bot_draft(
            EventKind::VaultAnswered,
            json!({
                "run": self.log.run,
                "step": step,
                "call": call.call,
                "answer": answer,
            }),
        ))
    }
}
