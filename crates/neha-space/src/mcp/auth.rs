//! The one rule that decides whether an anonymous MCP server needs a sign-in.

use crate::config::OAuthClientConfig;
use neha::id::Id;
use neha_record::state::McpServerView;

/// Whether a server without a bearer must ask its reader to sign in.
///
/// A successful anonymous handshake is not proof that the tools work: a
/// lazy-auth server answers the handshake and the tool list, then refuses the
/// call. RFC 9728 metadata is also not proof of the opposite: a public server
/// may publish it only to offer optional sign-in. The rule therefore takes
/// three explicit signals:
///
/// - the package declared that its server needs a sign-in;
/// - an Admin configured the Space's OAuth client for the server;
/// - the Deployment configured a client for the server's URL.
///
/// A server with none of them stays anonymously reachable, as Context7 and
/// other optional-auth public servers are.
pub(crate) fn anonymous_requires_sign_in(
    server: &McpServerView,
    deployment: &[OAuthClientConfig],
    reader: Option<Id>,
) -> bool {
    if server.auth_required
        || server.oauth_client.is_some()
        || reader.is_some_and(|user| server.user_oauth_clients.contains_key(&user))
    {
        return true;
    }
    let Some(url) = server.url.as_deref() else {
        return false;
    };
    deployment.iter().any(|client| client.matches(url))
}

#[cfg(test)]
mod tests {
    use super::*;
    use neha::record::{McpScope, OAuthTokenAuthMethod};
    use neha::seq::Seq;
    use neha_record::state::{McpOAuthClientSource, McpOAuthClientView};

    fn server(auth_required: bool) -> McpServerView {
        McpServerView {
            server: Id::new(),
            name: "docs".to_owned(),
            url: Some("https://mcp.example.com/docs".to_owned()),
            command: None,
            args: Vec::new(),
            env: Default::default(),
            cwd: None,
            data_cwd: false,
            scope: McpScope::Space,
            user: None,
            by: Id::new(),
            plugin: None,
            headers: Default::default(),
            oauth_client: None,
            user_oauth_clients: Default::default(),
            auth_required,
            seq: Seq::ZERO,
        }
    }

    fn override_client() -> McpOAuthClientView {
        McpOAuthClientView {
            client_id: "member-client".to_owned(),
            has_secret: false,
            auth_method: OAuthTokenAuthMethod::None,
            send_resource: true,
            scopes: None,
            source: McpOAuthClientSource::User,
            generation: None,
        }
    }

    #[test]
    fn a_members_personal_override_requires_their_own_sign_in() {
        let alice = Id::new();
        let bob = Id::new();
        let mut view = server(false);
        assert!(!anonymous_requires_sign_in(&view, &[], None));
        assert!(!anonymous_requires_sign_in(&view, &[], Some(alice)));

        view.user_oauth_clients.insert(alice, override_client());
        assert!(
            anonymous_requires_sign_in(&view, &[], Some(alice)),
            "the member's own override needs their sign-in"
        );
        assert!(
            !anonymous_requires_sign_in(&view, &[], Some(bob)),
            "another member's override leaves this reader anonymous"
        );
        assert!(!anonymous_requires_sign_in(&view, &[], None));
    }

    #[test]
    fn a_declared_or_configured_client_still_requires_sign_in() {
        let mut view = server(true);
        assert!(anonymous_requires_sign_in(&view, &[], None));
        view.auth_required = false;
        view.oauth_client = Some(override_client());
        assert!(anonymous_requires_sign_in(&view, &[], None));
    }
}
