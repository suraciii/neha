//! The one rule that decides whether an anonymous MCP server needs a sign-in.

use crate::config::OAuthClientConfig;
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
) -> bool {
    if server.auth_required || server.oauth_client.is_some() {
        return true;
    }
    let Some(url) = server.url.as_deref() else {
        return false;
    };
    deployment.iter().any(|client| client.matches(url))
}
