//! Named secret sets each surface compiles for one scrub scope.
//!
//! The boundaries stay named rather than merged: an MCP error set is not an
//! answer set, a connection value is not a Vault value, and non-secret
//! connection metadata is matched plain-only. Each constructor adds exactly
//! what its caller's threat boundary covers, so two surfaces cannot disagree
//! about which value of one server is sensitive.

use crate::state::McpServerView;

use super::SecretSet;
use super::scrub::SecretSetBuilder;

/// Adds one MCP server's credential, address, and configured header values.
pub(crate) fn add_connection<'a>(
    builder: &mut SecretSetBuilder,
    credential: Option<&str>,
    url: Option<&str>,
    headers: impl IntoIterator<Item = &'a str>,
) {
    if let Some(credential) = credential {
        builder.add_secret(credential);
    }
    if let Some(url) = url {
        builder.add_secret(url);
    }
    for value in headers {
        builder.add_secret(value);
    }
}

/// Builds the set covering one MCP server's credential, address, and headers.
pub(crate) fn connection(credential: Option<&str>, server: &McpServerView) -> SecretSet {
    let mut builder = SecretSet::builder();
    add_connection(
        &mut builder,
        credential,
        server.url.as_deref(),
        server.headers.values().map(String::as_str),
    );
    builder.build()
}

/// Adds the run token and the Vault values one Run holds.
pub(crate) fn add_run(builder: &mut SecretSetBuilder, token: Option<&str>, values: &[String]) {
    if let Some(token) = token {
        builder.add_secret(token);
    }
    builder.extend_secrets(values);
}

/// Builds the set covering one Run's token and Vault values.
pub(crate) fn run(token: Option<&str>, values: &[String]) -> SecretSet {
    let mut builder = SecretSet::builder();
    add_run(&mut builder, token, values);
    builder.build()
}

/// Adds non-secret connection metadata for plain-only matching.
pub(crate) fn add_plain_connection<'a>(
    builder: &mut SecretSetBuilder,
    values: impl IntoIterator<Item = &'a str>,
) {
    for value in values {
        builder.add_plain_only(value);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_connection_set_scrubs_its_credential_address_and_headers() {
        let mut builder = SecretSet::builder();
        add_connection(
            &mut builder,
            Some("credential-value"),
            Some("https://mcp.example.test/private"),
            ["header-value"],
        );
        let secrets = builder.build();
        let text = secrets.scrub_text(
            "credential-value https://mcp.example.test/private header-value is not repeated",
        );
        assert!(!text.contains("credential-value"));
        assert!(!text.contains("https://mcp.example.test/private"));
        assert!(!text.contains("header-value"));
        assert!(text.contains(crate::vault::REDACTED));
    }

    #[test]
    fn a_run_set_scrubs_the_token_and_every_vault_value() {
        let values = vec!["vault-value-one".to_owned(), "vault-value-two".to_owned()];
        let secrets = run(Some("run-token-value"), &values);
        let text = secrets.scrub_text("run-token-value vault-value-one vault-value-two");
        assert_eq!(text.matches(crate::vault::REDACTED).count(), 3);
        assert!(!text.contains("run-token-value"));
        assert!(!text.contains("vault-value"));
    }
}
