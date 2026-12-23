//! Computer-local MCP denial, dispatch, and scrubbed result conversion.

use super::*;

/// Returns why this Run may not call one Computer's local MCP servers.
///
/// Re-checked at approval, when an answered card resumes, and at dispatch:
/// only the acting User who owns the Computer may, only on the Run's Home
/// Computer, only while its owner is attending the Run, only while that
/// Computer is not paused, and only while its channel is live and speaks the
/// Computer MCP version.
pub(crate) fn computer_mcp_denial(
    state: neha_record::state::StateRef<'_>,
    acting: Id,
    run: Id,
    target: Id,
    links: &dyn neha_bot::ports::BotLinksPort,
) -> Option<String> {
    let state = match state.read() {
        Ok(state) => state,
        Err(_) => return Some("the Space state is locked".to_owned()),
    };
    let Some(run) = state.runs.get(&run) else {
        return Some("the run is gone".to_owned());
    };
    let Some(bot) = state.bots.get(&run.bot) else {
        return Some("the Bot is gone".to_owned());
    };
    neha_bot::computer_access::computer_mcp_refusal(&state, run, bot, acting, target, links)
}

/// Converts one Computer MCP result into the action result and one inline
/// picture, scrubbing the Run's secrets from its text.
pub(crate) fn computer_mcp_action_result(
    outcome: neha::computer::McpToolResult,
    scrubber: &Scrubbed,
) -> (ActionResult, Option<neha_computer::Picture>) {
    computer_mcp_action_result_with(outcome, scrubber, |wire| decode_mcp_picture(&wire))
}

/// Converts one Computer MCP result, decoding its inline picture off the
/// Tokio worker.
///
/// The wire picture is a base64 JPEG; decoding it validates the whole JPEG and
/// re-encodes nothing, so the decode runs on the blocking pool. The result's
/// text and secrets are scrubbed exactly as in [`computer_mcp_action_result`].
pub(crate) async fn computer_mcp_action_result_off_thread(
    outcome: neha::computer::McpToolResult,
    scrubber: &Scrubbed,
) -> (ActionResult, Option<neha_computer::Picture>) {
    let wires: Vec<neha::computer::WirePicture> = outcome
        .content
        .iter()
        .filter_map(|block| match block {
            neha::computer::McpContentBlock::Image { picture } => Some(picture.clone()),
            _ => None,
        })
        .collect();
    let mut decoded: Vec<Option<neha_computer::Picture>> = if wires.is_empty() {
        Vec::new()
    } else {
        let count = wires.len();
        tokio::task::spawn_blocking(move || {
            wires
                .into_iter()
                .map(|wire| decode_mcp_picture(&wire))
                .collect::<Vec<_>>()
        })
        .await
        .unwrap_or_else(|_| (0..count).map(|_| None).collect())
    };
    let mut decoded = decoded.drain(..);
    computer_mcp_action_result_with(outcome, scrubber, move |_| decoded.next().flatten())
}

/// Decodes one wire picture into the bounded JPEG picture the loop reads.
fn decode_mcp_picture(wire: &neha::computer::WirePicture) -> Option<neha_computer::Picture> {
    base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(&wire.bytes)
        .ok()
        .and_then(|bytes| {
            neha_computer::picture::from_encoded(
                &wire.media_type,
                bytes,
                wire.width,
                wire.height,
                wire.display_width,
                wire.display_height,
            )
        })
}

/// Builds the scrubbed action result, taking each inline picture from `decode`.
fn computer_mcp_action_result_with(
    outcome: neha::computer::McpToolResult,
    scrubber: &Scrubbed,
    mut decode: impl FnMut(neha::computer::WirePicture) -> Option<neha_computer::Picture>,
) -> (ActionResult, Option<neha_computer::Picture>) {
    let mut parts: Vec<String> = Vec::new();
    let mut picture: Option<neha_computer::Picture> = None;
    for block in outcome.content {
        match block {
            neha::computer::McpContentBlock::Text { text } => parts.push(text),
            neha::computer::McpContentBlock::Image { picture: wire } => match decode(wire) {
                Some(decoded) if picture.is_none() => {
                    picture = Some(decoded);
                    parts.push("[image attached]".to_owned());
                }
                Some(_) => parts.push(
                    "[an additional image was omitted: one picture per tool result]".to_owned(),
                ),
                None => {
                    parts.push("[an image from the MCP server could not be decoded]".to_owned())
                }
            },
        }
    }
    let mut text = parts.join("\n");
    if text.trim().is_empty() {
        text = "(no output)".to_owned();
    }
    let text = scrubber.text(&text);
    if scrubber.as_secret_set().contains_unredacted_in_text(&text) {
        let result = if outcome.is_error {
            ActionResult::failed(String::new())
        } else {
            ActionResult::succeeded(ToolOutput::full(String::new()))
        };
        return (withheld_vault_result(result), None);
    }
    let text = bound_mcp_text(text);
    let result = if outcome.is_error {
        ActionResult::failed(text)
    } else {
        ActionResult::succeeded(ToolOutput::full(text))
    };
    (result, picture)
}

/// Turns one Computer MCP error into a result scrubbed of the Run's secrets.
///
/// Fails closed: if the scrubber cannot prove the text is clean, the result
/// is replaced by the neutral withheld note instead of returning it.
pub(super) fn computer_mcp_failure(detail: &str, scrubber: &Scrubbed) -> ActionResult {
    let text = scrubber.text(detail);
    if scrubber.as_secret_set().contains_unredacted_in_text(&text) {
        return withheld_vault_result(ActionResult::failed(String::new()));
    }
    ActionResult::failed(bound_mcp_text(text))
}

/// Bounds one Computer MCP result or error with the same 256 KiB limit the
/// Computer applies to result text, so a failed call cannot carry more than a
/// successful one into the record or the Model.
fn bound_mcp_text(mut text: String) -> String {
    const LIMIT: usize = neha_computer::local::mcp::MAX_RESULT_TEXT_BYTES;
    const MARKER: &str = "\n[truncated]";
    if text.len() <= LIMIT {
        return text;
    }
    let mut end = LIMIT.saturating_sub(MARKER.len()).min(text.len());
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    text.truncate(end);
    text.push_str(MARKER);
    text
}

impl RedactingRuntime<'_> {
    /// Returns why this Run may not call one Computer's local MCP server.
    ///
    /// Re-checked at dispatch time, beside the app-control denial: the owner
    /// must be the acting User, the Computer must be the Run's Home Computer,
    /// the machine must not be paused, and its channel must be live and speak
    /// the Computer MCP version.
    fn computer_mcp_denial(&self, target: Id) -> Option<String> {
        let Some(log) = self.log.as_ref() else {
            return Some("this Run has no Computer channel".to_owned());
        };
        computer_mcp_denial(self.state, self.acting, self.run, target, log.links())
    }

    /// Calls one Computer-local MCP tool through its Computer's channel.
    ///
    /// Every success, failure, timeout, and refusal is scrubbed of the Run
    /// token and current and historical Vault values before the record or
    /// Model sees it; an unreadable Vault selection withholds the answer
    /// whole. The first inline picture is kept for the loop to attach beside
    /// the tool result.
    pub(crate) async fn computer_mcp_call(
        &self,
        _action: Id,
        tool: &neha_bot::run::ExposedMcpTool,
        arguments: &serde_json::Value,
    ) -> ActionResult {
        let Some(source) = &tool.computer else {
            return ActionResult::failed("this tool names no Computer MCP server");
        };
        let Some(scrubber) = self.computer_mcp_scrubber(source.computer).await else {
            return withheld_vault_result(ActionResult::failed(String::new()));
        };
        if let Some(reason) = self.computer_mcp_denial(source.computer) {
            return computer_mcp_failure(&reason, &scrubber);
        }
        let Some(log) = self.log.as_ref() else {
            return ActionResult::failed("this Run has no Computer channel");
        };
        let outcome = log
            .links()
            .mcp_call(
                source.computer,
                self.bot,
                &source.server,
                &tool.tool,
                arguments,
            )
            .await;
        let outcome = match outcome {
            Ok(outcome) => outcome,
            Err(reason) => return computer_mcp_failure(&reason, &scrubber),
        };
        let carries_picture = outcome
            .content
            .iter()
            .any(|block| matches!(block, neha::computer::McpContentBlock::Image { .. }));
        let (result, picture) = if carries_picture {
            computer_mcp_action_result_off_thread(outcome, &scrubber).await
        } else {
            computer_mcp_action_result(outcome, &scrubber)
        };
        if let Some(picture) = picture
            && let Ok(mut slot) = self.mcp_picture.lock()
        {
            *slot = Some(picture);
        }
        result
    }

    /// Resolves the scrubber for one Computer MCP answer.
    ///
    /// The set joins this action's Vault selection with every value the source
    /// Computer was exposed to before, exactly as [`Self::finalize_result`]
    /// does for Computer actions. `None` means the Space cannot name every
    /// value, so the caller withholds the text fail-closed.
    async fn computer_mcp_scrubber(&self, computer: Id) -> Option<Scrubbed> {
        let selection = self.vault_selection().await.ok()?;
        if !selection.unreadable.is_empty() {
            tracing::warn!(
                target: "neha::vault",
                event = "vault.fail",
                "an unreadable Vault entry stops a Computer MCP answer"
            );
            return None;
        }
        let values = redaction_values(
            self.state,
            self.store,
            bot_secrets(self.secrets),
            self.acting,
            computer,
            &selection,
        )
        .await?;
        Some(self.scrubbed(&values))
    }
}

#[cfg(test)]
mod tests {
    use base64::Engine as _;
    use neha::computer::{McpContentBlock, McpToolResult, WirePicture};
    use neha_bot::run::redaction::Scrubbed;

    use super::computer_mcp_action_result_off_thread;

    #[tokio::test]
    async fn an_inline_picture_decodes_off_thread_and_keeps_its_block_order() {
        let picture =
            neha_computer::picture::encode_picture(&[200_u8; 4 * 4 * 3], 4, 4).expect("a JPEG");
        let wire = WirePicture {
            media_type: picture.media_type.to_owned(),
            bytes: base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(&picture.bytes),
            width: picture.width,
            height: picture.height,
            display_width: picture.display_width,
            display_height: picture.display_height,
        };
        let scrubber = Scrubbed::new(None, &[]);
        let outcome = McpToolResult {
            content: vec![
                McpContentBlock::Text {
                    text: "before".to_owned(),
                },
                McpContentBlock::Image {
                    picture: wire.clone(),
                },
                McpContentBlock::Image { picture: wire },
            ],
            is_error: false,
        };
        let (result, picture) = computer_mcp_action_result_off_thread(outcome, &scrubber).await;
        assert_eq!(result.status, neha_computer::ActionStatus::Succeeded);
        assert!(
            result.output.text.contains("before"),
            "{}",
            result.output.text
        );
        assert!(
            result.output.text.contains("[image attached]"),
            "{}",
            result.output.text
        );
        assert!(
            result
                .output
                .text
                .contains("an additional image was omitted"),
            "{}",
            result.output.text
        );
        assert!(picture.is_some(), "the first picture reaches the loop");
    }

    #[tokio::test]
    async fn an_unreadable_inline_picture_is_ignored_without_losing_the_text() {
        let scrubber = Scrubbed::new(None, &[]);
        let outcome = McpToolResult {
            content: vec![
                McpContentBlock::Text {
                    text: "still here".to_owned(),
                },
                McpContentBlock::Image {
                    picture: WirePicture {
                        media_type: "image/jpeg".to_owned(),
                        bytes: base64::engine::general_purpose::URL_SAFE_NO_PAD
                            .encode([0xff, 0xd8, 0xff, 0xd9]),
                        width: 2,
                        height: 2,
                        display_width: 2,
                        display_height: 2,
                    },
                },
            ],
            is_error: false,
        };
        let (result, picture) = computer_mcp_action_result_off_thread(outcome, &scrubber).await;
        assert_eq!(result.status, neha_computer::ActionStatus::Succeeded);
        assert!(result.output.text.contains("still here"));
        assert!(
            result.output.text.contains("could not be decoded"),
            "{}",
            result.output.text
        );
        assert!(picture.is_none());
    }
}
