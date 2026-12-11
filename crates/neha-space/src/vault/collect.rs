//! Space-side secret set constructors backed by [`neha_mcp::redact`].

#[cfg(test)]
mod tests {
    use crate::vault::{SecretSet, add_connection, run_scope};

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
        let secrets = run_scope(Some("run-token-value"), &values);
        let text = secrets.scrub_text("run-token-value vault-value-one vault-value-two");
        assert_eq!(text.matches(crate::vault::REDACTED).count(), 3);
        assert!(!text.contains("run-token-value"));
        assert!(!text.contains("vault-value"));
    }
}
