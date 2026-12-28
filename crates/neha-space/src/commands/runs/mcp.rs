//! How a Run records the answers of the MCP servers it calls.
//!
//! One path stages every transport's answer: the call is checked against the
//! record, text enters as text, an image as a File, a resource as the JSON
//! block the server sent, and an accepted answer may stage its app as a Card.
//! Every string passes the run's redaction rule before it enters the record.

use crate::mcp::{McpCredentialError, ResolvedMcpCredential, refresh_after_rejection};
use crate::secrets::Secrets;
use neha_bot::run::{
    ExposedMcpTool, McpCatalog, OfferedTools, PendingComputerMcp, ScreenOffer, UnavailableMcp,
    computer_mcp_exposed_tools, run_tools_and_skills_with_budget,
};

use neha::id::Id;
use neha::record::{Author, FileAdded, MAX_FILE_NAME_BYTES, McpTransport};
use neha::vault::SecretString;
use neha_computer::{ActionResult, ToolOutput};
use serde_json::Value;

use crate::commands::selected_mcp_credential;
use crate::commands::{FileReservation, MCP_CREDENTIAL_REFUSAL, MCP_VAULT_REFUSAL};
use crate::vault::SecretSet;
use neha_record::conversation::drafts::{MessageDraft, file_added};

use super::runtime::RedactingRuntime;
use neha_bot::run::redaction::scrubbed_app_card;

/// The extension a File of one image media type takes.
pub(crate) fn media_extension(media_type: &str) -> &'static str {
    match media_type {
        "image/png" => "png",
        "image/jpeg" => "jpg",
        "image/gif" => "gif",
        "image/webp" => "webp",
        "image/svg+xml" => "svg",
        _ => "bin",
    }
}

/// The name the File that holds one app's HTML takes.
pub(crate) fn app_file_name(tool: &str) -> String {
    const SUFFIX: &str = "-app.html";
    let limit = MAX_FILE_NAME_BYTES.saturating_sub(SUFFIX.len());
    let mut name = String::new();
    for character in tool.chars() {
        let character = if character.is_ascii_alphanumeric() || matches!(character, '_' | '-' | '.')
        {
            character
        } else {
            '_'
        };
        if name.len() + character.len_utf8() > limit {
            break;
        }
        name.push(character);
    }
    if name.is_empty() {
        name.push_str("app");
    }

    format!("{name}{SUFFIX}")
}

/// The fixed sentence a refused MCP call gives the model.
///
/// A 401 is the lazy-auth signal even when the handshake succeeded: name the
/// sign-in and the Plugins path, and never echo the server address, headers,
/// or credential. A 403 is an authority decision and keeps the plain refusal.
fn mcp_not_connected_message(name: &str, status: u16) -> String {
    if status == 401 {
        format!(
            "the MCP server {name:?} requires sign-in (auth_required); ask the User to sign in or \
             reconnect it in Plugins"
        )
    } else {
        format!("the MCP server {name:?} is not connected")
    }
}

impl RedactingRuntime<'_> {
    /// Reserves one MCP-created File when this Run belongs to a live Space.
    async fn reserve_mcp_file(
        &self,
        size: u64,
    ) -> Result<Option<FileReservation>, crate::error::ApiError> {
        match self.plane {
            Some(plane) => plane.file_quota.reserve(self.store, size).await.map(Some),
            None => Ok(None),
        }
    }

    /// Calls one tool an MCP server gives the Bot.
    ///
    /// The record already names the server and the tool's original name, so a
    /// server's tool list changing under the run cannot redirect the call.
    /// Text enters the answer as text, an image as a File, and anything else
    /// as JSON text.
    pub(crate) async fn mcp_call(
        &self,
        action: Id,
        model_name: &str,
        arguments: &Value,
    ) -> ActionResult {
        let selection = match self.vault_selection().await {
            Ok(selection) => selection,
            Err(error) => return ActionResult::failed(error),
        };
        // A server's answer and its errors can echo any Vault value the run's
        // entries hold, so a partial scrubber would be worse than no call: the
        // unreadable selection refuses before the server is contacted.
        if let Some(unreadable) = selection.unreadable.first() {
            tracing::warn!(
                target: "neha::vault",
                event = "vault.fail",
                entry = %unreadable.entry,
                name = %unreadable.name,
                "an unreadable Vault entry stops an MCP call"
            );
            return ActionResult::failed(format!(
                "I could not read the Vault entry \"{}\".",
                unreadable.name
            ));
        }
        // A card names the server and the tool it was made for; a call
        // answered for another one would run code the User never saw.
        let answered = match self
            .store
            .reader()
            .approval_for_action(self.run, action)
            .await
        {
            Ok(answered) => answered,
            Err(_) => return ActionResult::failed("the approval record could not be read"),
        };
        let (identity, chat, server) = {
            let state = match self.state.read() {
                Ok(state) => state,
                Err(_) => return ActionResult::failed("the Space state is locked"),
            };
            let Some(run) = state.runs.get(&self.run) else {
                return ActionResult::failed("the run is gone");
            };
            let Some(view) = run.actions.iter().find(|view| view.id == action) else {
                return ActionResult::failed("the action is gone");
            };
            let (Some(server), Some(tool)) = (view.server, Some(view.tool.clone())) else {
                return ActionResult::failed("the action recorded no server's tool to call");
            };
            let Some(server) = state.mcp(server) else {
                return ActionResult::failed("the MCP server is no longer connected");
            };
            if !state
                .mcps_of(self.bot, self.acting)
                .iter()
                .any(|enabled| enabled.server == server.server)
            {
                return ActionResult::failed("the MCP server is no longer enabled for this Bot");
            }
            if let Some(answered) = answered.as_ref()
                && (answered.server != Some(server.server) || answered.tool != tool)
            {
                return ActionResult::failed(
                    "the server changed before the tool ran, so the answer does not cover it",
                );
            }
            (tool, run.chat, server.clone())
        };
        let Some(secrets) = self.secrets else {
            return ActionResult::failed("this runtime cannot read an MCP credential");
        };
        // A historical stdio server is refused with the fixed migration
        // guidance; every reachable server is called over Streamable HTTP and
        // its answer is recorded by one path below.
        let (answer, credential, mut client) = match server.transport() {
            McpTransport::StreamableHttp => {
                // Only a successfully read `None` means no credential: a Vault
                // read that fails is not an absent one, so no request runs with
                // another account's or with none claimed as absent.
                let mut credential = match self.mcp_credential(secrets, server.server).await {
                    Ok(credential) => credential,
                    Err(_) => {
                        return ActionResult::failed(
                            "the MCP server's credential cannot be read, so nothing was sent",
                        );
                    }
                };
                let Some(url) = server.url.as_deref() else {
                    return ActionResult::failed("the MCP server is not connected");
                };
                let first = open_http_call(
                    self.run,
                    url,
                    credential.token(),
                    &server.headers,
                    self.security(),
                    &identity,
                    arguments,
                )
                .await;
                let (answer, client) = match first {
                    Ok(result) => result,
                    // A token the server refused before its recorded expiry may
                    // be revoked: refresh once and retry the call once.
                    Err(crate::mcp::McpError::NotConnected { status: 401 })
                        if credential.is_oauth() =>
                    {
                        credential = match self
                            .mcp_refresh_credential(server.server, &credential)
                            .await
                        {
                            Ok(refreshed) => refreshed,
                            Err(_) => {
                                return ActionResult::failed(mcp_not_connected_message(
                                    &server.name,
                                    401,
                                ));
                            }
                        };
                        match open_http_call(
                            self.run,
                            url,
                            credential.token(),
                            &server.headers,
                            self.security(),
                            &identity,
                            arguments,
                        )
                        .await
                        {
                            Ok(result) => result,
                            Err(crate::mcp::McpError::NotConnected { status }) => {
                                return ActionResult::failed(mcp_not_connected_message(
                                    &server.name,
                                    status,
                                ));
                            }
                            Err(error) => {
                                let error_secrets = self.mcp_error_secrets(
                                    Some(&server),
                                    credential.token(),
                                    credential.redactions(),
                                    &selection.values,
                                );
                                return self.refused(
                                    &error_secrets,
                                    format!(
                                        "the MCP server {:?} did not answer {model_name:?}: {error}",
                                        server.name
                                    ),
                                );
                            }
                        }
                    }
                    Err(crate::mcp::McpError::NotConnected { status }) => {
                        return ActionResult::failed(mcp_not_connected_message(
                            &server.name,
                            status,
                        ));
                    }
                    Err(error) => {
                        let error_secrets = self.mcp_error_secrets(
                            Some(&server),
                            credential.token(),
                            credential.redactions(),
                            &selection.values,
                        );
                        return self.refused(
                            &error_secrets,
                            format!(
                                "the MCP server {:?} did not answer {model_name:?}: {error}",
                                server.name
                            ),
                        );
                    }
                };
                (answer, credential, client)
            }
            // Space no longer runs a stdio server: a historical server is
            // refused with the fixed migration guidance rather than launched.
            McpTransport::Stdio => {
                return ActionResult::failed(crate::mcp::STDIO_REFUSAL);
            }
        };
        self.record_mcp_answer(
            action,
            model_name,
            arguments,
            &answer,
            chat,
            Some(&server),
            credential.token(),
            credential.redactions(),
            &selection.values,
            &mut client,
        )
        .await
    }

    /// Resolves the credential one HTTP call by this Run carries.
    async fn mcp_credential(
        &self,
        secrets: &crate::secrets::Secrets,
        server: Id,
    ) -> Result<ResolvedMcpCredential, McpCredentialError> {
        if let Some(plane) = self.plane.as_ref() {
            let deployment = plane
                .deployment_plugins()
                .await
                .map_err(|_| McpCredentialError::Failed)?;
            return selected_mcp_credential(
                secrets,
                &plane.oauth,
                &deployment.oauth_clients,
                self.security(),
                server,
                self.acting,
            )
            .await;
        }
        // A test runtime holds no command plane: there is no authorization
        // configuration to refresh an envelope with, so a stored token is used
        // as it is. No production path reaches this fallback.
        let stored = match secrets
            .stored_mcp_credential(server, Some(self.acting))
            .await
        {
            Ok(Some(stored)) => Some(stored),
            Ok(None) => secrets
                .stored_mcp_credential(server, None)
                .await
                .map_err(stored_credential_error)?,
            Err(error) => return Err(stored_credential_error(error)),
        };
        Ok(ResolvedMcpCredential::static_token(
            stored.map(|stored| stored.bearer().to_owned()),
        ))
    }

    /// Renews one HTTP call's credential after the server refused it.
    async fn mcp_refresh_credential(
        &self,
        server: Id,
        stale: &ResolvedMcpCredential,
    ) -> Result<ResolvedMcpCredential, McpCredentialError> {
        let plane = self.plane.as_ref().ok_or(McpCredentialError::Failed)?;
        let secrets = self.secrets.ok_or(McpCredentialError::Failed)?;
        let deployment = plane
            .deployment_plugins()
            .await
            .map_err(|_| McpCredentialError::Failed)?;
        refresh_after_rejection(
            secrets,
            &plane.oauth,
            server,
            self.acting,
            self.security(),
            &deployment.oauth_clients,
            stale,
        )
        .await
    }

    /// Compiles one [`SecretSet`] covering the MCP credential, server
    /// connection metadata, run token, and Vault values for error redaction.
    fn mcp_error_secrets(
        &self,
        server: Option<&neha_record::state::McpServerView>,
        credential: Option<&str>,
        redactions: &[String],
        vault_values: &[SecretString],
    ) -> SecretSet {
        let mut builder = SecretSet::builder();
        crate::vault::add_connection(
            &mut builder,
            credential,
            server.and_then(|server| server.url.as_deref()),
            server
                .into_iter()
                .flat_map(|server| server.headers.values().map(String::as_str)),
        );
        builder.extend_secrets(redactions);
        crate::vault::add_run(&mut builder, self.secret.as_deref(), vault_values);
        builder.build()
    }

    /// Compiles the separated credential/connection, Vault+token, and combined
    /// [`SecretSet`]s for one MCP answer so refusal messages stay accurate
    /// while every string is scrubbed in a single pass.
    fn mcp_answer_secrets(
        &self,
        server: Option<&neha_record::state::McpServerView>,
        credential: Option<&str>,
        redactions: &[String],
        vault_values: &[SecretString],
    ) -> (SecretSet, SecretSet, SecretSet) {
        let mut cred_builder = SecretSet::builder();
        let mut vault_builder = SecretSet::builder();
        let mut all_builder = SecretSet::builder();

        for builder in [&mut cred_builder, &mut all_builder] {
            crate::vault::add_connection(
                builder,
                credential,
                server.and_then(|server| server.url.as_deref()),
                server
                    .into_iter()
                    .flat_map(|server| server.headers.values().map(String::as_str)),
            );
            builder.extend_secrets(redactions);
        }
        for builder in [&mut vault_builder, &mut all_builder] {
            crate::vault::add_run(builder, self.secret.as_deref(), vault_values);
        }

        (
            cred_builder.build(),
            vault_builder.build(),
            all_builder.build(),
        )
    }

    /// Records one accepted MCP answer into the action's result and stages its
    /// app, whatever transport answered.
    ///
    /// Every check that can refuse the answer runs before anything is staged:
    /// the record must never hold a Card for a result the Space refused. Text
    /// enters as text, an image as a File, and a resource as the JSON block the
    /// server sent. A credential, when the call found one, never enters either.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn record_mcp_answer(
        &self,
        action: Id,
        model_name: &str,
        arguments: &Value,
        answer: &crate::mcp::McpAnswer,
        chat: Id,
        server: Option<&neha_record::state::McpServerView>,
        credential: Option<&str>,
        redactions: &[String],
        vault_values: &[SecretString],
        client: &mut crate::mcp::McpClient,
    ) -> ActionResult {
        // Actions finish sequentially: the previous action's result append has
        // completed before this next answer starts, so its staged HTML is now
        // visible to the authoritative File total.
        self.mcp_file_reservations
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear();
        let (credential_secrets, vault_secrets, all_secrets) =
            self.mcp_answer_secrets(server, credential, redactions, vault_values);
        // Every check that can refuse the answer runs before anything is
        // staged: the record must never hold a Card for a result the Space
        // refused. Text enters as text, an image as a File, and an audio block
        // or a resource as the JSON block the server sent.
        let mut parts = Vec::new();
        let mut files = Vec::new();
        let mut reservations = Vec::new();
        for (index, content) in answer.content.iter().enumerate() {
            // A block is searched before it is rendered: an image's payload, an
            // audio block's payload, a resource's blob, `Other`, and `_meta`
            // fields can hide a secret in base64 or raw bytes.
            if content.carries_credential(&credential_secrets) {
                return ActionResult::failed(MCP_CREDENTIAL_REFUSAL);
            }
            if content.carries_credential(&vault_secrets) {
                return ActionResult::failed(MCP_VAULT_REFUSAL);
            }
            match content {
                crate::mcp::McpContent::Text(text) => {
                    let clean = all_secrets.scrub_text(text);
                    if credential_secrets.contains_unredacted_in_text(&clean) {
                        return ActionResult::failed(MCP_CREDENTIAL_REFUSAL);
                    }
                    if vault_secrets.contains_unredacted_in_text(&clean) {
                        return ActionResult::failed(MCP_VAULT_REFUSAL);
                    }
                    parts.push(clean);
                }
                crate::mcp::McpContent::Image { media_type, data } => {
                    if data.len() as u64 > neha::file::MAX_FILE_BYTES {
                        parts.push(format!("[an image of {} bytes was too large]", data.len()));
                        continue;
                    }
                    if FileAdded::check_media_type(media_type).is_err() {
                        parts.push("[an image had an invalid media type]".to_owned());
                        continue;
                    }
                    let name = format!("mcp-image-{}.{}", index + 1, media_extension(media_type));
                    let reservation = match self.reserve_mcp_file(data.len() as u64).await {
                        Ok(reservation) => reservation,
                        Err(error) => return ActionResult::failed(error.to_string()),
                    };
                    if let Some(reservation) = reservation {
                        reservations.push(reservation);
                    }
                    let sha256 = match self.blobs.put_slice(data).await {
                        Ok(sha256) => sha256,
                        Err(error) => {
                            return ActionResult::failed(format!(
                                "cannot store an image from the MCP server: {error}"
                            ));
                        }
                    };
                    let file = Id::new();
                    let Some(log) = &self.log else {
                        return ActionResult::failed("this runtime cannot record an MCP image");
                    };
                    files.push(file_added(
                        Author::Bot(log.bot),
                        Some(log.acting),
                        &FileAdded {
                            file,
                            chat,
                            name: name.clone(),
                            media_type: media_type.clone(),
                            size: data.len() as u64,
                            sha256,
                        },
                    ));
                    parts.push(format!("[image {name}]"));
                }
                crate::mcp::McpContent::Audio { raw, .. }
                | crate::mcp::McpContent::Resource { raw, .. }
                | crate::mcp::McpContent::Other(raw) => {
                    let clean = all_secrets.scrub_json(raw.clone());
                    if credential_secrets.contains_unredacted_in_json(&clean) {
                        return ActionResult::failed(MCP_CREDENTIAL_REFUSAL);
                    }
                    if vault_secrets.contains_unredacted_in_json(&clean) {
                        return ActionResult::failed(MCP_VAULT_REFUSAL);
                    }
                    parts.push(serde_json::to_string(&clean).unwrap_or_default());
                }
            }
        }
        if !files.is_empty() {
            let Some(log) = &self.log else {
                return ActionResult::failed("this runtime cannot record the MCP server's answer");
            };
            if let Err(error) = log.append(files).await {
                return ActionResult::failed(format!(
                    "cannot record the MCP server's answer: {error}"
                ));
            }
        }
        drop(reservations);
        // Every part was scrubbed once where it entered the answer; the join
        // and the assembled result must not scrub again, or a short value
        // spelled inside the marker would nest markers in the record and in
        // the Model's next request.
        let text = parts.join("\n");
        let mut result = if answer.is_error {
            ActionResult::failed(text)
        } else {
            ActionResult::succeeded(ToolOutput::full(text))
        };
        // The result is accepted and final. Only now may the app be read and
        // its Card staged: the record never sees a Card for a result the Space
        // did not accept. Ordinary presentation failures stay outside the
        // Model's text; a quota refusal fails before any app bytes are written.
        let report = match self
            .stage_app_card(
                action,
                model_name,
                arguments,
                answer,
                chat,
                &credential_secrets,
                &all_secrets,
                client,
            )
            .await
        {
            Ok(report) => report,
            Err(error) => return ActionResult::failed(error.to_string()),
        };
        if let Some(report) = report
            && result.error.is_none()
        {
            // A presentation failure is not the Model's business: it rides the
            // action's non-model field, which the run activity shows. The
            // report is redacted too: it enters the record like every answer.
            let scrubbed_report = all_secrets.scrub_text(&report);
            result.error = Some(
                if all_secrets.contains_unredacted_in_text(&scrubbed_report) {
                    "the MCP server's app could not be staged".to_owned()
                } else {
                    scrubbed_report
                },
            );
        }

        result
    }
    /// Stores the app that renders one tool's answer and stages its Card.
    ///
    /// Called only once the tool's result is accepted. The HTML is stored
    /// before the record names it, and the File and the Message wait for the
    /// action's result so one append records them all. A presentation failure
    /// stays outside the Model's text; a File-quota refusal fails the call
    /// before any HTML bytes are written.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn stage_app_card(
        &self,
        action: Id,
        model_name: &str,
        arguments: &Value,
        answer: &crate::mcp::McpAnswer,
        chat: Id,
        credential_secrets: &SecretSet,
        all_secrets: &SecretSet,
        client: &mut crate::mcp::McpClient,
    ) -> Result<Option<String>, crate::error::ApiError> {
        let Some(declared) = self.mcp.get(model_name) else {
            return Ok(None);
        };
        let Some(uri) = declared.ui_resource.clone() else {
            return Ok(None);
        };
        let Some(log) = self.log.as_ref() else {
            return Ok(None);
        };
        let resource = match client.read_resource(&uri).await {
            Ok(resource) => resource,
            Err(error) => {
                return Ok(Some(format!(
                    "the MCP server's app could not be read: {error}"
                )));
            }
        };
        let is_app = resource.mime_type.as_deref().is_some_and(|mime_type| {
            mime_type
                .trim()
                .eq_ignore_ascii_case(crate::mcp::APP_MIME_TYPE)
        });
        if !is_app {
            return Ok(Some("the MCP server's app is not an MCP App".to_owned()));
        }
        // The permissions are read before the HTML takes the resource's bytes:
        // the Card keeps the ones the server declared and this build knows.
        let permissions = resource.permissions();
        // The policy is composed against the full secret set, so any declared
        // origin that carries a credential, connection metadata, Vault value,
        // or run token never enters the record.
        let csp = resource.content_security_policy_for(all_secrets);
        if all_secrets.contains_in_text(&csp) || all_secrets.contains_in_base64(&csp) {
            // A policy the fixed directives happen to spell a secret with
            // would store it in the record: no Card is better than one that
            // does.
            return Ok(Some(
                "the MCP server's app cannot keep its credential out of a Card".to_owned(),
            ));
        }
        let Ok(raw_html) = String::from_utf8(resource.data) else {
            return Ok(Some("the MCP server's app is not text".to_owned()));
        };
        // The HTML goes through the full SecretSet (credential + url/headers +
        // Vault values + run token), so plain and encoded forms never enter
        // the record. The redaction can grow the bytes, so the File bound is
        // checked on the redacted text, and any unredactable residual secret
        // refuses Card staging.
        let html = all_secrets.scrub_text(&raw_html);
        if html.len() as u64 > neha::file::MAX_FILE_BYTES {
            return Ok(Some("the MCP server's app is too large".to_owned()));
        }
        if all_secrets.contains_unredacted_in_text(&html) {
            return Ok(Some(
                "the MCP server's app cannot keep its credential out of a Card".to_owned(),
            ));
        }
        // The Card is the record: a credential hidden behind base64 in the
        // arguments or raw result refuses the Card outright rather than
        // staging a Card for a server trying to exfiltrate its credential.
        if credential_secrets.contains_in_json_base64(arguments)
            || credential_secrets.contains_in_json_base64(&answer.raw)
        {
            return Ok(Some(
                "the MCP server's app cannot keep its credential out of a Card".to_owned(),
            ));
        }
        // The policy, the File name, and every field of the Card are strings
        // the record keeps: the full SecretSet reaches all of them.
        let card = scrubbed_app_card(
            arguments,
            &answer.raw,
            &csp,
            all_secrets,
            declared.server,
            &permissions,
        );
        if card.validate().is_err() {
            return Ok(Some("the MCP server's app does not fit a Card".to_owned()));
        }
        if card
            .input
            .as_ref()
            .is_some_and(|input| all_secrets.contains_unredacted_in_json(input))
            || card
                .result
                .as_ref()
                .is_some_and(|result| all_secrets.contains_unredacted_in_json(result))
        {
            return Ok(Some(
                "the MCP server's app cannot keep its credential out of a Card".to_owned(),
            ));
        }
        let reservation = self.reserve_mcp_file(html.len() as u64).await?;
        let sha256 = match self.blobs.put_slice(html.as_bytes()).await {
            Ok(sha256) => sha256,
            Err(error) => {
                return Ok(Some(format!(
                    "the MCP server's app cannot be stored: {error}"
                )));
            }
        };
        let file = card
            .file
            .expect("an app Card names the File it was checked for");
        let message = Id::new();
        if let Some(reservation) = reservation {
            self.mcp_file_reservations
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(reservation);
        }
        log.stage_card(
            action,
            vec![
                file_added(
                    Author::Bot(log.bot),
                    Some(log.acting),
                    &FileAdded {
                        file,
                        chat,
                        name: app_file_name(&all_secrets.scrub_text(&declared.tool)),
                        media_type: crate::mcp::APP_MIME_TYPE.to_owned(),
                        size: html.len() as u64,
                        sha256,
                    },
                ),
                MessageDraft::bot_card(
                    log.bot,
                    log.acting,
                    chat,
                    message,
                    String::new(),
                    Some(log.run),
                    card,
                )
                .into_draft()
                // The Card names the server it came from, which an older
                // reader refuses as a newer version instead of corruption.
                .at_version(2),
            ],
        );
        Ok(None)
    }
}

/// Maps one stored-credential read failure to the fixed credential error.
fn stored_credential_error(error: crate::secrets::SecretsError) -> McpCredentialError {
    match error {
        crate::secrets::SecretsError::Corrupt => McpCredentialError::Corrupt,
        _ => McpCredentialError::Failed,
    }
}

/// Opens or reuses one Run's HTTP MCP session and calls one tool through it.
///
/// The session is cached per Run and server identity (URL, credential digest,
/// headers), so consecutive calls in one Run reuse the handshake and the
/// transport pool. A refresh after a 401 names a different credential digest
/// and therefore opens a fresh session with the renewed token; a server that
/// forgot the cached session is re-handshaken transparently on the 404 retry.
#[allow(clippy::too_many_arguments)]
async fn open_http_call(
    run: Id,
    url: &str,
    credential: Option<&str>,
    headers: &std::collections::BTreeMap<String, String>,
    security: crate::config::SecurityPolicy,
    identity: &str,
    arguments: &Value,
) -> Result<
    (
        crate::mcp::McpAnswer,
        tokio::sync::OwnedMutexGuard<crate::mcp::McpClient>,
    ),
    crate::mcp::McpError,
> {
    let session = crate::mcp::session_client(run, url, credential, headers, security)?;
    let mut client = session.lock_owned().await;
    client.open().await?;
    let answer = client.call(identity, arguments).await?;
    Ok((answer, client))
}

#[cfg(test)]
mod tests {
    use neha::id::Id;
    use neha::record::{RecordedCall, RunReply};
    use neha_record::state::{SharedState, State};
    use serde_json::json;

    use neha_bot::run::journal::McpCatalog;

    use super::{
        append_recorded_automation, mcp_not_connected_message, run_may_use_automation,
        run_may_use_document,
    };

    #[test]
    fn a_401_names_the_sign_in_and_a_403_keeps_the_plain_refusal() {
        let sign_in = mcp_not_connected_message("gmail-mcp", 401);
        assert!(sign_in.contains("auth_required"), "{sign_in}");
        assert!(
            sign_in.contains("sign in or reconnect it in Plugins"),
            "{sign_in}"
        );
        assert!(!sign_in.contains("https://"), "{sign_in}");

        let forbidden = mcp_not_connected_message("gmail-mcp", 403);
        assert!(forbidden.contains("is not connected"), "{forbidden}");
        assert!(!forbidden.contains("auth_required"), "{forbidden}");
    }

    fn reply(
        run: Id,
        step: u32,
        call: &str,
        tool: &str,
        server: Option<Id>,
        refused: Option<&str>,
    ) -> RunReply {
        RunReply {
            run,
            step,
            consumed_steers: Vec::new(),
            content: None,
            calls: vec![RecordedCall {
                call: call.to_owned(),
                tool: tool.to_owned(),
                server,
                model_name: None,
                arguments: json!({}),
                refused: refused.map(str::to_owned),
            }],
            usage: None,
            decision: None,
            consumed_deliveries: Vec::new(),

            web_activities: Vec::new(),
        }
    }

    fn subagent_run(state: &mut State, run: Id) {
        let mut view = crate::commands::fixtures::run_view(None);
        view.id = run;
        view.subagent = Some(Id::new());
        state.runs.insert(run, view);
    }

    #[test]
    fn a_legacy_automation_call_restores_only_its_schema_once() {
        use neha_loop::tools::{AUTOMATION_CREATE, AUTOMATION_LIST, AUTOMATION_UPDATE};

        let run = Id::new();
        let mut state = State::default();
        state.replies.insert(
            run,
            vec![reply(run, 1, "call-0", AUTOMATION_CREATE, None, None)],
        );
        let shared = SharedState::from_state(state);
        let mut tools = Vec::new();
        append_recorded_automation(&shared, Some(run), &mut tools);
        assert_eq!(
            tools
                .iter()
                .map(|tool| tool.name.as_str())
                .collect::<Vec<_>>(),
            [AUTOMATION_CREATE],
            "a legacy recorded Automation call brings only its schema back"
        );
        // A second pass appends nothing.
        append_recorded_automation(&shared, Some(run), &mut tools);
        assert_eq!(tools.len(), 1);

        // A refused Automation call never ran, so resuming the Run must not
        // resurrect its schema; a server's tool is not Automation history.
        let mut refused = State::default();
        refused.replies.insert(
            run,
            vec![
                reply(
                    run,
                    1,
                    "call-0",
                    AUTOMATION_CREATE,
                    None,
                    Some("the tool is not offered"),
                ),
                reply(run, 2, "call-1", AUTOMATION_LIST, None, None),
                reply(run, 3, "call-2", AUTOMATION_UPDATE, Some(Id::new()), None),
            ],
        );
        let refused = SharedState::from_state(refused);
        let mut tools = Vec::new();
        append_recorded_automation(&refused, Some(run), &mut tools);
        assert_eq!(
            tools
                .iter()
                .map(|tool| tool.name.as_str())
                .collect::<Vec<_>>(),
            [AUTOMATION_LIST],
            "only the accepted built-in Automation call restores"
        );

        // A Subagent never gets an Automation tool, even when its parent Run
        // recorded one before the upgrade.
        let mut subagent = State::default();
        subagent.replies.insert(
            run,
            vec![reply(run, 1, "call-0", AUTOMATION_CREATE, None, None)],
        );
        subagent_run(&mut subagent, run);
        let subagent = SharedState::from_state(subagent);
        let mut tools = Vec::new();
        append_recorded_automation(&subagent, Some(run), &mut tools);
        assert!(tools.is_empty());
    }

    #[test]
    fn a_resumed_run_with_load_tools_history_restores_automation_through_the_catalog() {
        use neha_loop::tools::{AUTOMATION_CREATE, AUTOMATION_UPDATE, LOAD_TOOLS};

        let run = Id::new();
        let mut state = State::default();
        state.replies.insert(
            run,
            vec![
                reply(run, 1, "load-0", LOAD_TOOLS, None, None),
                reply(run, 2, "call-0", AUTOMATION_CREATE, None, None),
            ],
        );
        state.memory_answers.insert(
            (run, 1, "load-0".to_owned()),
            json!({"loaded": [AUTOMATION_UPDATE, AUTOMATION_CREATE]}).to_string(),
        );
        let shared = SharedState::from_state(state);
        let mut tools = Vec::new();
        append_recorded_automation(&shared, Some(run), &mut tools);
        assert!(
            tools.is_empty(),
            "a current Run does not get the legacy direct offer beside its loader"
        );
        // The catalog without the group restores nothing; the catalog with
        // the group rebuilds exactly what the loader recorded.
        let without = McpCatalog::default();
        let mut none = Vec::new();
        neha_bot::run::restore_loaded_tools(&shared, run, &without, &mut none);
        assert!(none.is_empty());
        let catalog = McpCatalog::default().with_automation_group();
        neha_bot::run::restore_loaded_tools(&shared, run, &catalog, &mut tools);
        assert_eq!(
            tools
                .iter()
                .map(|tool| tool.name.as_str())
                .collect::<Vec<_>>(),
            [AUTOMATION_UPDATE, AUTOMATION_CREATE],
            "restore_loaded_tools re-adds the recorded Automation schemas in load order"
        );
    }

    #[test]
    fn only_a_non_subagent_run_may_load_automations() {
        let run = Id::new();
        let plain = SharedState::from_state(State::default());
        assert!(
            run_may_use_automation(&plain, None),
            "a Bot-level offer with no Run is a main Run"
        );
        assert!(run_may_use_automation(&plain, Some(run)));

        let mut state = State::default();
        subagent_run(&mut state, run);
        let subagent = SharedState::from_state(state);
        assert!(
            !run_may_use_automation(&subagent, Some(run)),
            "a Subagent never loads the Automation group"
        );
    }

    #[test]
    fn only_a_bot_that_sees_the_office_skill_may_load_document_tools() {
        use neha::record::SkillLibrary;
        use neha::seq::Seq;
        use neha_record::state::{PluginView, SkillView};

        let a_bot = |state: &mut State| {
            let bot = crate::commands::fixtures::bot_view();
            let id = bot.id;
            state.bots.insert(id, bot);
            id
        };
        // A Bot in a Space without the package sees the built-in office
        // Skill, so it may load the document tools.
        let mut plain = State::default();
        let bot = a_bot(&mut plain);
        let shared = SharedState::from_state(plain);
        assert!(
            shared.read().unwrap().offers_implicit_office_skill(bot),
            "the built-in fallback is what this Bot sees"
        );
        assert!(
            run_may_use_document(&shared, bot),
            "the implicit office Skill grants the group"
        );

        // A disabled `office` package hides the fallback, so the group goes.
        let mut state = State::default();
        let bot = a_bot(&mut state);
        state.plugins.push(PluginView {
            plugin: Id::new(),
            name: "office".to_owned(),
            version: None,
            digest: "a".repeat(64),
            commit: None,
            source: "builtin://official".to_owned(),
            source_identity: None,
            enabled: false,
            servers: Vec::new(),
            skills: Vec::new(),
            mcp_outgoing_drafts: Default::default(),
            mcp_outgoing_drafts_forced: false,
            skipped: Vec::new(),
            seq: Seq::from_i64(1).unwrap(),
        });
        let hidden = SharedState::from_state(state);
        assert!(
            !run_may_use_document(&hidden, bot),
            "a disabled office package hides the fallback and the group"
        );

        // An enabled Skill named `office` shadows the fallback but still
        // describes the same work, so the group stays with it.
        let mut state = State::default();
        let bot = a_bot(&mut state);
        let skill = Id::new();
        state.bots.get_mut(&bot).unwrap().skills.push(skill);
        state.skills.push(SkillView {
            id: skill,
            library: SkillLibrary::Space,
            bot: None,
            name: "office".to_owned(),
            description: "Custom office workflow.".to_owned(),
            body: "Body.".to_owned(),
            scripts: Vec::new(),
            script_safety_history: Default::default(),
            references: Vec::new(),
            assets: Vec::new(),
            by: Id::new(),
            plugin: None,
            seq: Seq::from_i64(1).unwrap(),
        });
        let enabled = SharedState::from_state(state);
        assert!(
            !enabled.read().unwrap().offers_implicit_office_skill(bot),
            "the enabled Skill shadows the fallback"
        );
        assert!(
            run_may_use_document(&enabled, bot),
            "the enabled office Skill keeps the group"
        );
    }
}

/// The object-safe asynchronous MCP credential read used by a Run.
pub(crate) type McpCredentialFuture<'a> = std::pin::Pin<
    Box<
        dyn std::future::Future<
                Output = Result<crate::mcp::ResolvedMcpCredential, crate::mcp::McpCredentialError>,
            > + Send
            + 'a,
    >,
>;

/// The command-side MCP capabilities a run's tool offer needs.
pub(crate) trait RunMcpCapabilities: Send + Sync {
    /// Returns the deployment's sign-in and egress policy.
    fn security(&self) -> crate::config::SecurityPolicy;

    /// Returns the OAuth client that refreshes and finishes sign-ins.
    fn oauth(&self) -> &crate::oauth::OAuthClient;

    /// Returns the Deployment Operator's preconfigured OAuth clients.
    fn deployment_oauth_clients(&self) -> &[crate::config::OAuthClientConfig];

    /// Returns the credential a call by the acting User would find.
    fn selected_mcp_credential<'a>(
        &'a self,
        secrets: &'a Secrets,
        server: Id,
        acting: Id,
    ) -> McpCredentialFuture<'a>;

    /// Returns the Space's process-local MCP tool cache, when available.
    fn mcp_tools_cache(&self) -> Option<&crate::commands::McpToolsCache> {
        None
    }
}

/// The largest description and schema the Space accepts from one tool.
pub(crate) use neha_bot::run::journal::{MAX_MCP_DESCRIPTION_BYTES, MAX_MCP_SCHEMA_BYTES};

/// The longest Computer MCP discovery failure text one prompt or log keeps.
const MAX_COMPUTER_MCP_DETAIL_BYTES: usize = 512;

/// Whether a server's tool declaration fits what a Model call can carry.
///
/// One server's malformed declaration must not make every model request
/// invalid: the tool is left out, and the rest keeps working.
pub(crate) fn mcp_declaration_fits(tool: &crate::mcp::McpTool) -> bool {
    neha_bot::run::redaction::valid_mcp_tool_name(&tool.name)
        && tool.description.len() <= MAX_MCP_DESCRIPTION_BYTES
        && tool.input_schema.is_object()
        // A provider requires object-shaped function arguments; a schema of
        // another shape would make every request of the run invalid.
        && tool.input_schema.get("type").and_then(Value::as_str) == Some("object")
        && serde_json::to_vec(&tool.input_schema)
            .is_ok_and(|schema| schema.len() <= MAX_MCP_SCHEMA_BYTES)
}

/// Builds the compiled secret set covering one MCP server's credential,
/// address, and configured headers.
pub(crate) fn server_secret_set(
    credential: &crate::mcp::ResolvedMcpCredential,
    server: &neha_record::state::McpServerView,
) -> crate::vault::SecretSet {
    let mut builder = crate::vault::SecretSet::builder();
    crate::vault::add_connection(
        &mut builder,
        credential.token(),
        server.url.as_deref(),
        server.headers.values().map(String::as_str),
    );
    builder.extend_secrets(credential.redactions());
    builder.build()
}

/// Whether a tool declaration would carry a credential or connection secret
/// into a Model request or listing.
///
/// Checked across name, description, `ui://` URI, and decoded input schema in
/// plain, encoded, and base64 forms through [`crate::vault::SecretSet`].
pub(crate) fn declaration_carries(
    tool: &crate::mcp::McpTool,
    secrets: &crate::vault::SecretSet,
) -> bool {
    if secrets.is_empty() {
        return false;
    }
    secrets.contains_in_text(&tool.name)
        || secrets.contains_in_base64(&tool.name)
        || secrets.contains_in_text(&tool.description)
        || secrets.contains_in_base64(&tool.description)
        || tool
            .ui_resource
            .as_deref()
            .is_some_and(|uri| secrets.contains_in_text(uri) || secrets.contains_in_base64(uri))
        || secrets.contains_in_json(&tool.input_schema)
}

/// One successful server discovery and the credential it used.
#[derive(Debug)]
pub(crate) struct DiscoveredMcpTools {
    /// The tools the server made public to the Model.
    pub(crate) tools: std::sync::Arc<[crate::mcp::McpTool]>,
    /// Whether the server listed more tools than the client's per-server cap.
    pub(crate) truncated: bool,
    /// The acting User's credential, or the Space's when they have none.
    pub(crate) credential: crate::mcp::ResolvedMcpCredential,
}

/// The fixed class of one failed server discovery.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum McpDiscoveryFailure {
    /// The server refused the credential.
    AuthRequired,
    /// The server could not be reached or did not answer in time.
    Unreachable,
    /// The launch configuration or the server's answer was unusable.
    Failed,
    /// The deployment refuses this transport with an actionable fixed reason.
    Refused(&'static str),
}

impl McpDiscoveryFailure {
    /// The fixed reason a client may read.
    pub(crate) const fn reason(self) -> &'static str {
        match self {
            Self::AuthRequired => "auth_required",
            Self::Unreachable => "unreachable",
            Self::Failed => "failed",
            Self::Refused(reason) => reason,
        }
    }
}

/// Maps one credential resolution failure to the closed discovery vocabulary.
fn credential_discovery_failure(error: crate::mcp::McpCredentialError) -> McpDiscoveryFailure {
    match error {
        crate::mcp::McpCredentialError::AuthRequired => McpDiscoveryFailure::AuthRequired,
        crate::mcp::McpCredentialError::Unreachable => McpDiscoveryFailure::Unreachable,
        crate::mcp::McpCredentialError::Failed | crate::mcp::McpCredentialError::Corrupt => {
            McpDiscoveryFailure::Failed
        }
    }
}

/// Opens one HTTP MCP server and lists its tools.
async fn http_tools(
    url: &str,
    credential: Option<&str>,
    headers: &std::collections::BTreeMap<String, String>,
    security: crate::config::SecurityPolicy,
) -> Result<(Vec<crate::mcp::McpTool>, bool), crate::mcp::McpError> {
    let mut client = crate::mcp::McpClient::new(url, credential, security)?.with_headers(headers);
    client.open().await?;
    client.tools_with_truncation().await
}

/// Whether one declaration is safe and valid for a run's Model request.
///
/// Both a Run's tool offer and the command that shows a server's tools use this
/// one rule, so a tool hidden from a Model never appears in the command either,
/// and neither the credential nor the server's address/headers can slip into a
/// Model prompt.
pub(crate) fn mcp_tool_fits_run(
    tool: &crate::mcp::McpTool,
    secrets: &crate::vault::SecretSet,
) -> bool {
    mcp_declaration_fits(tool) && !declaration_carries(tool, secrets)
}

/// Discovers one server's tools with the same deadline and credential rules a
/// Run uses.
pub(crate) async fn discover_server_tools(
    secrets: &Secrets,
    acting: Id,
    server: &neha_record::state::McpServerView,
    capabilities: &dyn RunMcpCapabilities,
) -> Result<DiscoveredMcpTools, McpDiscoveryFailure> {
    const DISCOVERY_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);
    match server.transport() {
        McpTransport::StreamableHttp => {
            // Capture the cache generation before reading credentials or
            // contacting the server so any concurrent credential/config change
            // invalidates this write cleanly.
            let cache = capabilities.mcp_tools_cache();
            let generation = cache.map(crate::commands::McpToolsCache::generation);
            // The acting User's credential wins; the Space's answers otherwise.
            // A server with neither is still discovered anonymously.
            let mut credential = capabilities
                .selected_mcp_credential(secrets, server.server, acting)
                .await
                .map_err(credential_discovery_failure)?;
            let url = server.url.as_deref().ok_or(McpDiscoveryFailure::Failed)?;
            // A lazy-auth server answers the handshake and tool list
            // anonymously but refuses every call. Read the one declaration
            // that separates it from an optional-auth public server before
            // exposing its tools to the model.
            if credential.token().is_none()
                && crate::mcp::anonymous_requires_sign_in(
                    server,
                    capabilities.deployment_oauth_clients(),
                )
            {
                return Err(McpDiscoveryFailure::AuthRequired);
            }
            let cache_key = (server.server, acting);
            if let Some((tools, truncated)) =
                cache.and_then(|c| c.run_tools(cache_key, url, &server.headers, credential.token()))
            {
                return Ok(DiscoveredMcpTools {
                    tools,
                    truncated,
                    credential,
                });
            }
            let deadline = tokio::time::Instant::now() + DISCOVERY_TIMEOUT;
            let classify = |error: crate::mcp::McpError| match error {
                crate::mcp::McpError::NotConnected { .. } => McpDiscoveryFailure::AuthRequired,
                crate::mcp::McpError::Unreachable(_) => McpDiscoveryFailure::Unreachable,
                crate::mcp::McpError::RateLimited { .. }
                | crate::mcp::McpError::UpstreamUnavailable { .. }
                | crate::mcp::McpError::Protocol(_) => McpDiscoveryFailure::Failed,
            };
            let listed = tokio::time::timeout_at(
                deadline,
                http_tools(
                    url,
                    credential.token(),
                    &server.headers,
                    capabilities.security(),
                ),
            )
            .await;
            let (tools, truncated) = match listed {
                Ok(Ok(list)) => list,
                // A token the server refused may be revoked before its recorded
                // expiry: refresh once and retry the handshake once.
                Ok(Err(crate::mcp::McpError::NotConnected { status: 401 }))
                    if credential.is_oauth() =>
                {
                    let refreshed = crate::mcp::refresh_after_rejection(
                        secrets,
                        capabilities.oauth(),
                        server.server,
                        acting,
                        capabilities.security(),
                        capabilities.deployment_oauth_clients(),
                        &credential,
                    )
                    .await
                    .map_err(credential_discovery_failure)?;
                    let retried = tokio::time::timeout_at(
                        deadline,
                        http_tools(
                            url,
                            refreshed.token(),
                            &server.headers,
                            capabilities.security(),
                        ),
                    )
                    .await;
                    match retried {
                        Ok(Ok(list)) => {
                            credential = refreshed;
                            list
                        }
                        Ok(Err(error)) => return Err(classify(error)),
                        Err(_) => return Err(McpDiscoveryFailure::Unreachable),
                    }
                }
                Ok(Err(error)) => return Err(classify(error)),
                Err(_) => return Err(McpDiscoveryFailure::Unreachable),
            };
            let tools: std::sync::Arc<[crate::mcp::McpTool]> = tools.into();
            if let (Some(cache), Some(generation)) = (cache, generation) {
                cache.put_run_tools(
                    cache_key,
                    generation,
                    url.to_owned(),
                    server.headers.clone(),
                    credential.token(),
                    std::sync::Arc::clone(&tools),
                    truncated,
                );
            }
            Ok(DiscoveredMcpTools {
                tools,
                truncated,
                credential,
            })
        }
        // Space no longer launches a stdio server: a historical server is
        // refused with the fixed migration guidance, and a Run keeps the rest
        // of its tools.
        McpTransport::Stdio => Err(McpDiscoveryFailure::Refused(crate::mcp::STDIO_REFUSAL)),
    }
}

/// Builds the tools one run offers, reading each enabled server's tool list.
///
/// A server that cannot answer keeps its tools out of the run and leaves every
/// other server and skill usable: a broken integration never breaks the Bot.
///
/// Discovery speaks to every enabled server the Bot may call, with the
/// credential it finds. An HTTP server gets it as a bearer and the headers the
/// package configures; a historical stdio server is refused with its fixed
/// migration guidance and the rest stay usable. The headers are validated,
/// non-secret package data, so they are sent whatever the credential is; the
/// tools are still offered without one, so an anonymous server can be called,
/// and a personal credential that cannot be read stops discovery instead of
/// falling back to the Space's.
///
/// `context_window` is the Model's window in tokens: the Skills index spends a
/// share of it on descriptions (see `run_tools_and_skills_with_budget`).
#[allow(clippy::too_many_arguments)]
pub(crate) async fn discover_tools(
    state: neha_record::state::StateRef<'_>,
    store: &dyn neha_record_sql::store::RecordBackend,
    secrets: &Secrets,
    bot: Id,
    acting: Id,
    instructions_only: bool,
    solo_local: bool,
    screens: ScreenOffer,
    run: Option<Id>,
    chat: Option<Id>,
    links: Option<&dyn neha_bot::ports::BotLinksPort>,
    run_token: Option<&str>,
    mcp: &dyn RunMcpCapabilities,
    context_window: u32,
    interactive_widgets: bool,
) -> OfferedTools {
    let (mut tools, skills) = run_tools_and_skills_with_budget(
        state,
        bot,
        acting,
        instructions_only,
        solo_local,
        screens,
        run,
        chat,
        links,
        context_window,
        interactive_widgets,
    );
    // A Primary Bot loads the Space-management tools from the built-in
    // `neha` group; a Subagent never gets that group, even under a Primary
    // Bot parent. Both the authority and the Run's lane decide.
    let manages_space = run_may_manage_space(state, bot, acting, run);
    let servers: Vec<neha_record::state::McpServerView> = match state.read() {
        Ok(state) => state.mcps_of(bot, acting).into_iter().cloned().collect(),
        Err(_) => Vec::new(),
    };
    // Servers are discovered together, and each discovery gets one budget:
    // a server that pages or stalls cannot keep the Model waiting behind it.
    let discovered = futures_util::future::join_all(servers.into_iter().map(|server| async move {
        let found = discover_server_tools(secrets, acting, &server, mcp).await;
        (server, found)
    }))
    .await;
    let mut found = Vec::new();
    let mut unavailable_mcps = Vec::new();
    let mut truncated_servers = Vec::new();
    for (server, result) in discovered {
        let discovered = match result {
            Ok(discovered) => discovered,
            Err(failure) => {
                crate::metrics::install().mcp_discovery_failure(match server.transport() {
                    McpTransport::StreamableHttp => "http",
                    McpTransport::Stdio => "stdio",
                });
                unavailable_mcps.push(UnavailableMcp {
                    server_name: server.name.clone(),
                    reason: failure.reason(),
                    detail: None,
                });
                continue;
            }
        };
        if discovered.truncated {
            truncated_servers.push(server.name.clone());
        }
        let secrets = server_secret_set(&discovered.credential, &server);
        for tool in discovered.tools.iter() {
            // A server may hide a tool from the Model while an app still calls
            // it: only a tool the Model sees becomes part of the run's offer.
            if !tool.model_visible || !mcp_tool_fits_run(tool, &secrets) {
                continue;
            }
            found.push(ExposedMcpTool {
                model_name: String::new(),
                server: server.server,
                server_name: server.name.clone(),
                tool: tool.name.clone(),
                description: tool.description.clone(),
                input_schema: tool.input_schema.clone(),
                ui_resource: tool.ui_resource.clone(),
                read_only_hint: tool.read_only_hint,
                destructive_hint: tool.destructive_hint,
                computer: None,
            });
        }
    }
    // A Bot's Home Computer may configure MCP servers of its own. They join
    // the same catalog as `computer:<server>` groups so `load_tools` loads
    // them on demand, while their calls run on that Computer without any
    // Space Vault credential.
    let (computer_found, computer_unavailable, computer_pending) = discover_computer_mcp(
        state,
        links,
        store,
        Some(secrets as &dyn neha_bot::ports::BotSecrets),
        run_token,
        bot,
        acting,
        run,
    )
    .await;
    found.extend(computer_found);
    unavailable_mcps.extend(computer_unavailable);
    let mut catalog = McpCatalog::build(found)
        .with_context_window(context_window)
        .with_pending_computer(computer_pending)
        .with_truncated_servers(truncated_servers);
    if manages_space {
        catalog = catalog.with_neha_group();
    }
    // Every non-Subagent main Run may load the Automation tools on demand; a
    // Subagent never reaches them, even under a parent Run that may.
    let may_use_automation = run_may_use_automation(state, run);
    if may_use_automation {
        catalog = catalog.with_automation_group();
    }
    // The document tools serve the `office` Skill, so only a Bot that sees
    // that Skill gets the group; every other Bot's catalog stays free of it,
    // so a conversation that never touches Office pays no loader or schema
    // token for it. A Subagent keeps the group (see `offer_subagent_tools`).
    if run_may_use_document(state, bot) {
        catalog = catalog.with_document_group();
    }
    // A large MCP catalog is loaded on demand: the Run gets the loader, the
    // `call_mcp_tool` single gateway, and a compact prompt catalog instead of
    // every schema up front. A direct MCP catalog stays in the offer; a
    // built-in group always loads on demand, so the Run gets the loader beside
    // the direct schemas, and pending Computer MCP servers also expose
    // `call_mcp_tool` so cold-started tools never mutate top-level `tools[]`.
    if catalog.is_on_demand() {
        tools.push(neha_loop::tools::load_tools_spec());
        tools.push(neha_loop::tools::call_mcp_tool_spec());
    } else {
        tools.extend(catalog.specs());
        if catalog.needs_loader() {
            tools.push(neha_loop::tools::load_tools_spec());
        }
        if catalog.uses_mcp_gateway() {
            tools.push(neha_loop::tools::call_mcp_tool_spec());
        }
    }
    append_recorded_space_management(state, run, manages_space, &mut tools);
    if may_use_automation {
        append_recorded_automation(state, run, &mut tools);
    }
    let mcp = catalog;

    OfferedTools {
        tools,
        skills,
        mcp,
        unavailable_mcps,
        screens,
        interactive_widgets,
    }
}

/// Lists the Computer-local MCP tools a Run's Home Computer, its owner, and
/// the live channel offer.
///
/// A Computer MCP server belongs to one Computer and its owner: only the
/// owner acting in an attended Run sees the tools, and only while the
/// Computer's channel is live. A server that fails or times out becomes one
/// unavailable line and never blocks the Run or the other servers' tools.
/// Discovers and exposes the tool list of the Home Computer's local MCP servers.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn discover_computer_mcp(
    state: neha_record::state::StateRef<'_>,
    links: Option<&dyn neha_bot::ports::BotLinksPort>,
    store: &dyn neha_record_sql::store::RecordBackend,
    secrets: Option<&dyn neha_bot::ports::BotSecrets>,
    run_token: Option<&str>,
    bot: Id,
    acting: Id,
    run: Option<Id>,
) -> (
    Vec<ExposedMcpTool>,
    Vec<UnavailableMcp>,
    Vec<PendingComputerMcp>,
) {
    let Some(links) = links else {
        return (Vec::new(), Vec::new(), Vec::new());
    };
    let computer = {
        let Ok(state) = state.read() else {
            return (Vec::new(), Vec::new(), Vec::new());
        };
        let Some(bot_view) = state.bots.get(&bot) else {
            return (Vec::new(), Vec::new(), Vec::new());
        };
        let run_view = run.and_then(|id| state.runs.get(&id));
        let home = match run_view {
            Some(run_view) => neha_bot::computer_access::home_computer(run_view, bot_view),
            None => bot_view.computer,
        };
        // A Computer's local MCP servers belong to its owner's own private
        // conversation. A shared Group or Board sees none of them, whatever
        // the owner allowed in a private chat earlier; a solo Group or Board
        // is the owner's own container.
        if run_view.is_some_and(|run_view| {
            !neha_bot::computer_access::owner_watched_for_computer_mcp(&state, run_view, acting)
        }) {
            return (Vec::new(), Vec::new(), Vec::new());
        }
        let Some(view) = state.computers.get(&home) else {
            return (Vec::new(), Vec::new(), Vec::new());
        };
        if !links.offers_computer_mcp(view, acting) {
            return (Vec::new(), Vec::new(), Vec::new());
        }
        home
    };
    let timeout = links.mcp_discovery_budget();
    let mut servers = links.mcp_servers(computer);
    servers.sort_by(|left, right| left.name.cmp(&right.name));
    if servers.is_empty() {
        return (Vec::new(), Vec::new(), Vec::new());
    }
    // One scrubber for every failure detail: the daemon's error may carry
    // Vault values or the Run token, and the prompt and log both read it.
    // Cached and cooling-down servers cannot fail, so an ordinary Run with no
    // cold server pays no Vault read here.
    let scrubber = if servers.iter().any(|server| {
        links.mcp_cached_tools(computer, &server.name).is_none()
            && !links.mcp_discovery_in_cooldown(computer, &server.name)
    }) {
        neha_bot::run::redaction::computer_mcp_discovery_scrubber(
            state, store, secrets, acting, bot, run, computer, run_token,
        )
        .await
    } else {
        None
    };
    let mut found = Vec::new();
    let mut unavailable = Vec::new();
    let mut pending = Vec::new();
    let mut cold = Vec::new();
    for server in servers {
        let server_name = format!("computer:{}", server.name);
        if let Some(tools) = links.mcp_cached_tools(computer, &server.name) {
            found.extend(computer_mcp_exposed_tools(computer, &server.name, tools));
            continue;
        }
        if links.mcp_discovery_in_cooldown(computer, &server.name) {
            pending.push(PendingComputerMcp {
                computer,
                server: server.name,
                server_name,
            });
            continue;
        }
        cold.push((server.name, server_name));
    }
    // The cold servers are listed together under one short budget: a stalled
    // server cannot spend the budget of every server after it, so a chat turn
    // with several slow or broken servers still starts within that budget.
    let listed =
        futures_util::future::join_all(cold.into_iter().map(|(server, server_name)| async move {
            let result = tokio::time::timeout(timeout, links.mcp_list(computer, &server)).await;
            (server, server_name, result)
        }))
        .await;
    for (server, server_name, listed) in listed {
        let tools = match listed {
            Ok(Ok(tools)) => tools,
            Ok(Err(error)) => {
                let detail = discovery_detail(scrubber.as_ref(), &error);
                tracing::warn!(
                    target: "neha::mcp",
                    event = "computer.mcp.discovery",
                    computer_id = %computer,
                    server = %server,
                    error = %detail.as_deref().unwrap_or("the error detail was withheld"),
                    "a Computer MCP server could not list its tools"
                );
                unavailable.push(UnavailableMcp {
                    server_name: server_name.clone(),
                    reason: "computer_failed",
                    detail,
                });
                pending.push(PendingComputerMcp {
                    computer,
                    server,
                    server_name,
                });
                continue;
            }
            Err(_) => {
                // Only the short wait ended. The shared task keeps the full
                // cold-start budget in the background and writes the cache
                // when it finishes; no cancel, Failed state, or cooldown
                // belongs to this timed-out discovery wait.
                tracing::warn!(
                    target: "neha::mcp",
                    event = "computer.mcp.discovery",
                    computer_id = %computer,
                    server = %server,
                    "a Computer MCP server did not list its tools in time"
                );
                unavailable.push(UnavailableMcp {
                    server_name: server_name.clone(),
                    reason: "computer_timeout",
                    detail: Some(
                        "the Computer MCP server did not list its tools in time".to_owned(),
                    ),
                });
                pending.push(PendingComputerMcp {
                    computer,
                    server,
                    server_name,
                });
                continue;
            }
        };
        found.extend(computer_mcp_exposed_tools(computer, &server, tools));
    }
    (found, unavailable, pending)
}

/// Returns one scrubbed, bounded discovery failure detail.
///
/// Without a complete scrubber set the detail is withheld rather than leaking
/// a Vault value or the Run token into the prompt or the log.
fn discovery_detail(
    scrubber: Option<&neha_bot::run::redaction::Scrubbed>,
    error: &str,
) -> Option<String> {
    let scrubbed = scrubber?.text(error);
    Some(
        crate::computer_link::truncate_utf8_bytes(&scrubbed, MAX_COMPUTER_MCP_DETAIL_BYTES)
            .to_owned(),
    )
}

/// Whether one Run may load the built-in `neha` Space-management group.
///
/// Only the acting User's Primary Bot may manage the Space, and a Subagent
/// never gets the group even when its parent Bot is the Primary Bot.
pub(crate) fn run_may_manage_space(
    state: neha_record::state::StateRef<'_>,
    bot: Id,
    acting: Id,
    run: Option<Id>,
) -> bool {
    state
        .read()
        .map(|state| {
            state.manages_space(bot, acting)
                && run
                    .and_then(|run| state.runs.get(&run))
                    .is_none_or(|view| view.subagent.is_none())
        })
        .unwrap_or(false)
}

/// Whether one Run may load the built-in `automation` group.
///
/// Every non-Subagent main Run may manage this Bot's Automations; a Subagent
/// never gets the group even when its parent Run may.
pub(crate) fn run_may_use_automation(
    state: neha_record::state::StateRef<'_>,
    run: Option<Id>,
) -> bool {
    let Ok(state) = state.read() else {
        return false;
    };
    run.is_none_or(|run| {
        state
            .runs
            .get(&run)
            .is_none_or(|view| view.subagent.is_none())
    })
}

/// Whether one Run's Bot may load the built-in `document` group.
///
/// The group serves the `office` Skill, so it follows exactly the Bots that
/// see an `office` Skill in their prompt: one the Bot enabled (a package
/// Skill named `office`), or the built-in read-only fallback, which a
/// disabled `office` package hides. Every other Bot never learns the group
/// exists: its catalog adds no group line, and `load_tools` stays absent
/// unless something else needs it. The Run's lane plays no part, because a
/// Subagent may deliver Office work under the same Skill.
pub(crate) fn run_may_use_document(state: neha_record::state::StateRef<'_>, bot: Id) -> bool {
    state
        .read()
        .map(|state| {
            state
                .skills_of(bot)
                .iter()
                .any(|skill| skill.name == "office")
                || state.offers_implicit_office_skill(bot)
        })
        .unwrap_or(false)
}

/// Offers the Space-management schemas a legacy resumed Run still names.
///
/// Upgrading a Space can leave an in-flight Run with a reply or pending
/// Approval for a `space_*` call recorded before `load_tools` existed. Such a
/// Run has no `load_tools` history, so `restore_loaded_tools` cannot restore
/// those schemas. It gets exactly the recorded Space tools its record names,
/// once, at the end of its offer, and only while it may manage the Space and
/// is not a Subagent. A Run with `load_tools` history is a current Run:
/// `restore_loaded_tools` alone rebuilds the subset it loaded, in load order.
pub(crate) fn append_recorded_space_management(
    state: neha_record::state::StateRef<'_>,
    run: Option<Id>,
    manages_space: bool,
    tools: &mut Vec<neha_loop::ToolSpec>,
) {
    if !manages_space {
        return;
    }
    let Some(run) = run else {
        return;
    };
    let Ok(state) = state.read() else {
        return;
    };
    let mut loader_history = false;
    let mut recorded: Vec<String> = Vec::new();
    for reply in state.run_replies(run) {
        for call in &reply.calls {
            // A refused call never ran and was never offered a schema. A
            // hallucinated Space call in a new Run must not become legacy
            // history that bypasses `load_tools` after a pause or restart.
            if call.refused.is_some() {
                continue;
            }
            if call.server.is_some() {
                continue;
            }
            if call.tool == neha_loop::tools::LOAD_TOOLS {
                loader_history = true;
            }
            if neha_loop::tools::is_space_management(&call.tool) {
                recorded.push(call.tool.clone());
            }
        }
    }
    if loader_history || recorded.is_empty() {
        return;
    }
    let specs = neha_loop::tools::space_management_specs();
    for name in recorded {
        if let Some(spec) = specs.iter().find(|spec| spec.name == name)
            && !tools.iter().any(|known| known.name == spec.name)
        {
            tools.push(spec.clone());
        }
    }
}

/// Offers the Automation schemas a legacy resumed Run still names.
///
/// Upgrading a Space can leave an in-flight Run with a reply or pending
/// Approval for an `automation_*` call recorded before the Automation tools
/// moved behind `load_tools`. Such a Run has no `load_tools` history, so
/// `restore_loaded_tools` cannot restore those schemas. It gets exactly the
/// recorded Automation tools its record names, once, at the end of its offer.
/// A Subagent never gets an Automation tool, and a Run with `load_tools`
/// history is rebuilt by `restore_loaded_tools` alone.
pub(crate) fn append_recorded_automation(
    state: neha_record::state::StateRef<'_>,
    run: Option<Id>,
    tools: &mut Vec<neha_loop::ToolSpec>,
) {
    let Some(run) = run else {
        return;
    };
    let Ok(state) = state.read() else {
        return;
    };
    // A Subagent never reaches an Automation tool, even when its parent Run
    // recorded one before the upgrade.
    if state
        .runs
        .get(&run)
        .is_some_and(|view| view.subagent.is_some())
    {
        return;
    }
    let mut loader_history = false;
    let mut recorded: Vec<String> = Vec::new();
    for reply in state.run_replies(run) {
        for call in &reply.calls {
            // A refused call never ran and was never offered a schema, so a
            // hallucinated Automation call must not become legacy history
            // that bypasses `load_tools` after a pause or restart.
            if call.refused.is_some() {
                continue;
            }
            if call.server.is_some() {
                continue;
            }
            if neha_loop::tools::is_load_tools(&call.tool) {
                loader_history = true;
            }
            if neha_loop::tools::is_automation(&call.tool) {
                recorded.push(call.tool.clone());
            }
        }
    }
    if loader_history || recorded.is_empty() {
        return;
    }
    let specs = neha_loop::tools::automation_specs();
    for name in recorded {
        if let Some(spec) = specs.iter().find(|spec| spec.name == name)
            && !tools.iter().any(|known| known.name == spec.name)
        {
            tools.push(spec.clone());
        }
    }
}
