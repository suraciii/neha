//! The shared rules for previewing and admitting a remote MCP URL.
//!
//! A remote MCP server is added either directly or through a URL Plugin, and
//! its preview is read by both the MCP commands and the Plugin commands. The
//! Deployment's URL policy, the public directory's provenance check, the
//! preview text and tool bounds, and the discovery error mapping therefore
//! live here instead of in either command domain.

use std::collections::BTreeMap;

use neha::plugin::UrlToolView;

use crate::commands::CommandContext;
use crate::error::ApiError;

/// The most tool summaries a URL preview states.
const MAX_PREVIEW_TOOLS: usize = 20;
/// The most characters one previewed tool name may carry.
const MAX_PREVIEW_TOOL_NAME_CHARS: usize = 128;
/// The most characters one previewed tool description may carry.
const MAX_PREVIEW_TOOL_DESCRIPTION_CHARS: usize = 200;
/// The most characters one previewed description or resource name may carry.
pub(super) const MAX_PREVIEW_TEXT_CHARS: usize = 500;

/// Clips probed public tools to the preview frame budget.
pub(super) fn preview_url_tools(tools: &[crate::discovery::RemoteTool]) -> Vec<UrlToolView> {
    tools
        .iter()
        .take(MAX_PREVIEW_TOOLS)
        .map(|tool| UrlToolView {
            name: clip_chars(&tool.name, MAX_PREVIEW_TOOL_NAME_CHARS),
            description: clip_chars(&tool.description, MAX_PREVIEW_TOOL_DESCRIPTION_CHARS),
        })
        .collect()
}

/// Returns at most `max_chars` characters, cut at a character boundary.
pub(super) fn clip_chars(text: &str, max_chars: usize) -> String {
    text.chars().take(max_chars).collect()
}

/// Clips and flattens one preview-supplied piece of display text.
///
/// Control characters are dropped, runs of whitespace become one space, and
/// the text is clipped to `max_chars`; empty text is `None`. The server's own
/// discovery applies the same rule, so a directory hint and a probe answer read
/// the same way.
pub(super) fn clean_preview_text(text: &str, max_chars: usize) -> Option<String> {
    neha::record::clean_display_text(text, max_chars)
}

/// Refuses a remote MCP URL whose host is not permitted by
/// `[mcp] allowed_domains` / `NEHA_ALLOWED_MCP_DOMAINS`.
pub(super) fn check_mcp_allowed_domain(
    allowed_domains: &[String],
    url: &str,
) -> Result<(), ApiError> {
    if crate::config::mcp_url_matches_allowed_domains(url, allowed_domains) {
        Ok(())
    } else {
        Err(ApiError::forbidden(
            "this Deployment does not allow connecting to that MCP server domain",
        ))
    }
}

/// Enforces the Deployment's policy on a URL preview or install.
///
/// When the Operator disables custom MCP URLs, a manual URL is refused and
/// only an address the public directory actually offers may pass: the caller's
/// `from_public_directory` claim is checked against a fresh directory search
/// by [`verify_directory_provenance`], and only while the directory itself is
/// enabled.
pub(super) fn check_url_policy(
    plugins: &crate::config::PluginsConfig,
    from_public_directory: bool,
) -> Result<(), ApiError> {
    if plugins.allow_custom_mcp_urls {
        return Ok(());
    }
    if !from_public_directory {
        return Err(ApiError::forbidden(
            "this Deployment does not allow adding a custom MCP URL",
        ));
    }
    if plugins.public_directory_kind.is_none() {
        return Err(ApiError::forbidden(
            "this Deployment does not enable a public MCP directory",
        ));
    }

    Ok(())
}

/// The most directory searches one provenance check sends.
const MAX_PROVENANCE_SEARCHES: usize = 3;
/// The most characters one provenance query carries.
pub(super) const MAX_PROVENANCE_QUERY_CHARS: usize = 200;

/// Returns the queries a directory provenance check searches.
///
/// The hint a caller carried, the endpoint's host, and the plugin name, each
/// trimmed, at least the directory's minimum length, deduplicated without case,
/// and at most three. They are only search words: the entry the directory
/// answers is what has to match the URL and headers.
pub(super) fn provenance_queries(hint: Option<&str>, url: &str, name: Option<&str>) -> Vec<String> {
    let host = reqwest::Url::parse(url.trim())
        .ok()
        .and_then(|address| address.host_str().map(str::to_owned));
    let mut queries: Vec<String> = Vec::new();
    for candidate in [hint, host.as_deref(), name].into_iter().flatten() {
        let trimmed = candidate.trim();
        if trimmed.chars().count() < crate::public_directory::MIN_QUERY_CHARS {
            continue;
        }
        let query = clip_chars(trimmed, MAX_PROVENANCE_QUERY_CHARS);
        if queries
            .iter()
            .any(|known| known.eq_ignore_ascii_case(query.as_str()))
        {
            continue;
        }
        queries.push(query);
        if queries.len() == MAX_PROVENANCE_SEARCHES {
            break;
        }
    }

    queries
}

/// Confirms that the configured public directory offers this exact URL and
/// its fixed headers, re-running the directory's search for the candidate
/// queries.
///
/// The directory is searched only while it is enabled. A URL the directory
/// does not return, other headers, or a directory that cannot be read are all
/// refused: the Space does not trust a client's provenance claim.
pub(super) async fn verify_directory_provenance(
    context: &CommandContext<'_>,
    plugins: &crate::config::PluginsConfig,
    url: &str,
    headers: &BTreeMap<String, String>,
    hint: Option<&str>,
    name: Option<&str>,
) -> Result<(), ApiError> {
    let Some(kind) = plugins.public_directory_kind else {
        return Err(ApiError::forbidden(
            "this Deployment does not enable a public MCP directory",
        ));
    };
    let base = plugins.public_directory_url.as_deref().unwrap_or_default();
    for query in provenance_queries(hint, url, name) {
        let entries =
            crate::public_directory::search(kind, base, &query, &context.config().policy.security)
                .await
                .map_err(|error| ApiError::forbidden(error.to_string()))?;
        if crate::public_directory::offers(&entries, url, headers) {
            return Ok(());
        }
    }

    Err(ApiError::forbidden(
        "the URL is not one the public MCP directory returned; review it in Discover before adding it",
    ))
}

/// Maps one discovery refusal to the answer its caller sees.
pub(super) fn discovery_error(error: crate::discovery::DiscoveryError) -> ApiError {
    use crate::discovery::DiscoveryError;

    match error {
        DiscoveryError::InvalidUrl => ApiError::invalid_argument(error.to_string()),
        DiscoveryError::PolicyRefused => ApiError::forbidden(error.to_string()),
        DiscoveryError::ClientUnavailable => ApiError::internal(error.to_string()),
    }
}
