//! The anti-exfiltration gate for one conversation-proposed MCP URL.
//!
//! Both the approval preflight of `space_install_mcp_url` and the
//! `present_action` preview of a Plugins URL call this before any network
//! probe. The address must be a conversation URL, must carry no Vault secret
//! in raw or percent-decoded form, and in a Run that already read outside
//! content its host must be grounded by the User's verified words or the Run's
//! web evidence.

use super::RunLog;
use super::recorder::percent_decode_url;

/// Refuses an MCP URL that the Run may not pass to a network probe or a card.
///
/// `external_taint` is the Run's live taint. The check takes no command-plane
/// lock and holds no state lock while it awaits the record or the Vault. A
/// tainted Run may only reach a host its User or web evidence already
/// grounded.
pub async fn check_mcp_url_for_log(
    log: &RunLog<'_>,
    url: &str,
    external_taint: bool,
    display: &[&str],
) -> Result<(), String> {
    if !neha::record::McpServerAdded::valid_conversation_url(url) {
        return Err(
            "an MCP URL must be a remote HTTPS Streamable HTTP endpoint with no query, fragment, or credentials"
                .to_owned(),
        );
    }
    check_texts(log, std::iter::once(url).chain(display.iter().copied())).await?;
    if !external_taint {
        return Ok(());
    }
    let target = neha_loop::tools::validate_web_fetch_url(url)
        .map_err(|_| "the MCP URL names no valid host".to_owned())?;
    if crate::run::auto_review::grounded_web_hosts_for_log(log)
        .await
        .contains(&target.host)
    {
        return Ok(());
    }
    Err(format!(
        "this Run read content from outside the Space, so the MCP host {:?} must be named by the user or grounded by the Run before it can be used; ask the user to confirm the address in the conversation or add it in Plugins",
        target.host
    ))
}

/// Refuses conversation MCP URL text that carries one of the Run's Vault values.
///
/// The URL and the display name, label, or description that accompanies it on
/// a preview all pass here. Every text is checked raw and percent-decoded; a
/// Space that cannot name every Vault value fails closed.
pub(super) async fn check_texts<'a>(
    log: &RunLog<'_>,
    texts: impl IntoIterator<Item = &'a str>,
) -> Result<(), String> {
    let Some(scrubber) = mcp_url_scrubber(log).await else {
        return Err(
            "the Space could not verify the MCP URL against its Vault, so it was not used"
                .to_owned(),
        );
    };
    for text in texts {
        let decoded = percent_decode_url(text);
        if scrubber.text(text) != text || scrubber.text(&decoded) != decoded {
            return Err(
                "the MCP URL request carries a Vault secret, so it was not used".to_owned(),
            );
        }
    }
    Ok(())
}

/// Builds the Run's Vault scrubber for one conversation MCP URL check.
async fn mcp_url_scrubber(log: &RunLog<'_>) -> Option<crate::run::redaction::Scrubbed> {
    let token = log
        .plane
        .runtime
        .lock()
        .ok()?
        .bot_tokens
        .iter()
        .find(|(_, binding)| binding.run == log.run)
        .map(|(token, _)| token.clone());
    let computer = {
        let state = log.state().read().ok()?;
        let run = state.runs.get(&log.run)?;
        crate::computer_access::home_computer(run, state.bots.get(&run.bot)?)
    };
    crate::run::redaction::computer_mcp_discovery_scrubber(
        log.state(),
        log.store().backend(),
        Some(log.plane.secrets.as_ref()),
        log.acting,
        log.bot,
        Some(log.run),
        computer,
        token.as_deref(),
    )
    .await
}
