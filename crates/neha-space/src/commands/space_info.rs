//! The Space summary read shared by the `space_info` tool and `neha space info`.

use crate::commands::computers::hosted_computer_available;
use crate::commands::responses::{SpaceInfoComputers, SpaceInfoResult, SpaceInfoSsh};
use crate::commands::{CommandContext, Outcome};
use crate::error::ApiError;

/// Reads the Space's name, authoritative origin, and Computer support.
///
/// The answer is one authority for both the Bot tool and the CLI command:
/// the directory names the Space, the deployment decides the origin a Computer
/// pairs through, and the existing Hosted, Local, and SSH checks decide each
/// kind's availability.
pub(crate) async fn space_info(context: &CommandContext<'_>) -> SpaceInfoResult {
    // The name only labels the answer, so a directory read failure falls back
    // to `null` instead of failing the whole read.
    let name = context
        .authority
        .space_name(context.space_id)
        .await
        .ok()
        .flatten();
    // A Local deployment may serve its loopback page and an external HTTPS
    // origin at once. A Computer pairs through the external origin when one is
    // configured: another machine or a phone cannot open the loopback page.
    let origin = context
        .external_origin
        .as_deref()
        .unwrap_or(&context.browser_origin)
        .trim_end_matches('/')
        .to_owned();
    let refusal_reason = context.ssh.dial_refusal().map(str::to_owned);
    SpaceInfoResult {
        name,
        origin,
        computers: SpaceInfoComputers {
            hosted: hosted_computer_available(context),
            // Pairing routes are registered on every deployment, so a Local
            // Computer can always pair; only a Hosted or SSH Computer depends
            // on a backend or egress policy.
            local: true,
            ssh: SpaceInfoSsh {
                available: refusal_reason.is_none(),
                public_hosts_only: !context.config.policy.security.allow_private_endpoints,
                refusal_reason,
            },
        },
    }
}

/// Reads the Space info as a command result.
pub(super) async fn space_info_command(context: &CommandContext<'_>) -> Result<Outcome, ApiError> {
    let result =
        serde_json::to_value(space_info(context).await).map_err(crate::commands::json_error)?;
    Ok(Outcome {
        committed: None,
        result,
        queued: Vec::new(),
        events: Vec::new(),
    })
}
