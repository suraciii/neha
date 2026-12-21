//! Feature flag evaluation helpers and the authenticated `feature_flags` command.

use std::collections::BTreeMap;

use neha::flags::{FeatureFlag, FlagEvaluation, FlagStage, LabsOverride, LabsScope, RunFlags};
use neha_space_api::responses::{FeatureFlagDetailView, FeatureFlagsResult, LabFlagView};
use serde_json::json;

use crate::error::ApiError;
use crate::identity::Account;

use super::{CommandContext, Outcome};

/// Evaluates one [`FeatureFlag`] for `account` against one captured ruleset.
fn evaluate_flag_with(
    ruleset: &neha::flags::FlagRuleSet,
    flag: FeatureFlag,
    _account: &Account,
) -> FlagEvaluation {
    // PR 1 evaluates deployment-layer seeds and defaults; persisted Labs
    // overrides enter here once Space Labs persistence lands.
    ruleset.evaluate(flag, LabsOverride::default())
}

/// Evaluates one [`FeatureFlag`] for `account` inside this Space.
pub(crate) fn evaluate_flag(
    context: &CommandContext<'_>,
    flag: FeatureFlag,
    account: &Account,
) -> FlagEvaluation {
    let ruleset = context.deployment_flags();
    evaluate_flag_with(&ruleset, flag, account)
}

/// Authoritative backend gate enforcing that `flag` is enabled for `account`.
///
/// - Disabled `Wip` flags return `NotFound` so unfinished work stays invisible.
/// - Disabled `Labs` or `Ops` flags return `Forbidden`.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn require_flag(
    context: &CommandContext<'_>,
    flag: FeatureFlag,
    account: &Account,
) -> Result<(), ApiError> {
    let eval = evaluate_flag(context, flag, account);
    if eval.enabled {
        return Ok(());
    }
    match flag.meta().stage {
        FlagStage::Wip => Err(ApiError::not_found("not found")),
        FlagStage::Labs { .. } => Err(ApiError::forbidden(
            "this experimental feature is not enabled",
        )),
        FlagStage::Ops => Err(ApiError::forbidden("this feature is disabled")),
    }
}

/// Captures a frozen [`RunFlags`] snapshot for a Bot Run acting for `acting`.
pub(crate) fn snapshot_run_flags(
    ruleset: &neha::flags::FlagRuleSet,
    _acting: neha::id::Id,
) -> RunFlags {
    ruleset.snapshot_run_flags(|_flag| LabsOverride::default())
}

/// Builds the authenticated [`FeatureFlagsResult`] snapshot for `account`.
pub(crate) fn resolve_feature_flags(
    context: &CommandContext<'_>,
    account: &Account,
) -> FeatureFlagsResult {
    let ruleset = context.deployment_flags();
    let mut flags = BTreeMap::new();
    let mut labs = Vec::new();
    let mut details = Vec::new();

    for &flag in FeatureFlag::ALL {
        let meta = flag.meta();
        let eval = evaluate_flag_with(&ruleset, flag, account);
        match meta.stage {
            FlagStage::Wip => {
                // Never expose disabled WIP keys to clients.
                if eval.enabled {
                    flags.insert(meta.key.to_owned(), true);
                    details.push(FeatureFlagDetailView {
                        key: meta.key.to_owned(),
                        stage: meta.stage,
                        enabled: true,
                        locked_off: eval.locked_off,
                        reason: eval.reason,
                    });
                }
            }
            FlagStage::Ops => {
                flags.insert(meta.key.to_owned(), eval.enabled);
                details.push(FeatureFlagDetailView {
                    key: meta.key.to_owned(),
                    stage: meta.stage,
                    enabled: eval.enabled,
                    locked_off: eval.locked_off,
                    reason: eval.reason,
                });
            }
            FlagStage::Labs { scope } => {
                flags.insert(meta.key.to_owned(), eval.enabled);
                let can_edit = match scope {
                    LabsScope::User => true,
                    LabsScope::Space => account.administers(),
                };
                labs.push(LabFlagView {
                    key: meta.key.to_owned(),
                    scope,
                    enabled: eval.enabled,
                    base_enabled: eval.base_enabled,
                    override_enabled: None,
                    can_edit,
                    locked_off: eval.locked_off,
                    reason: eval.reason,
                });
                details.push(FeatureFlagDetailView {
                    key: meta.key.to_owned(),
                    stage: meta.stage,
                    enabled: eval.enabled,
                    locked_off: eval.locked_off,
                    reason: eval.reason,
                });
            }
        }
    }

    FeatureFlagsResult {
        revision: ruleset.revision,
        flags,
        labs,
        details,
    }
}

/// Answers `CommandCall::FeatureFlags` with the caller's resolved flag snapshot.
pub(super) async fn feature_flags_command(
    context: &CommandContext<'_>,
    account: &Account,
) -> Result<Outcome, ApiError> {
    let result = resolve_feature_flags(context, account);
    Ok(Outcome {
        committed: None,
        result: json!(result),
        queued: Vec::new(),
        events: Vec::new(),
    })
}

#[cfg(test)]
mod tests {
    use neha::error::ErrorCode;
    use neha::flags::{FeatureFlag, FlagReason, FlagRule, FlagRuleSet, LabsScope};
    use neha::role::Role;
    use neha_space_api::responses::FeatureFlagsResult;

    use super::*;
    use crate::commands::fixtures::TestSpace;
    use crate::seam::StaticDeploymentFlags;

    #[tokio::test]
    async fn wip_flags_stay_hidden_until_enabled_and_labs_reflect_caller_authority() {
        let mut space = TestSpace::open().await;
        let owner = Account {
            id: neha::id::Id::new(),
            display_name: "Owner".to_owned(),
            is_admin: true,
            role: Role::Owner,
        };
        let member = Account {
            id: neha::id::Id::new(),
            display_name: "Member".to_owned(),
            is_admin: false,
            role: Role::Member,
        };

        // Default state: WIP is omitted from wire payload and rejected as NotFound;
        // Ops ChannelWeixin is enabled; Labs reflect User vs Space authority.
        let ctx = space.context();
        assert_eq!(
            require_flag(&ctx, FeatureFlag::TestWip, &owner)
                .unwrap_err()
                .code(),
            ErrorCode::NotFound
        );
        assert_eq!(
            require_flag(&ctx, FeatureFlag::TestUserLab, &owner)
                .unwrap_err()
                .code(),
            ErrorCode::Forbidden
        );
        require_flag(&ctx, FeatureFlag::ChannelWeixin, &owner).expect("ops default on");

        let owner_view = resolve_feature_flags(&ctx, &owner);
        assert!(!owner_view.flags.contains_key("test_wip"));
        assert!(!owner_view.details.iter().any(|item| item.key == "test_wip"));
        assert_eq!(owner_view.flags.get("channel_weixin"), Some(&true));
        let owner_space_lab = owner_view
            .labs
            .iter()
            .find(|item| item.key == "test_space_lab")
            .expect("space lab listed");
        assert_eq!(owner_space_lab.scope, LabsScope::Space);
        assert!(owner_space_lab.can_edit);

        let member_view = resolve_feature_flags(&ctx, &member);
        assert_eq!(member.role, Role::Member);
        let member_user_lab = member_view
            .labs
            .iter()
            .find(|item| item.key == "test_user_lab")
            .expect("user lab listed");
        assert!(member_user_lab.can_edit);
        let member_space_lab = member_view
            .labs
            .iter()
            .find(|item| item.key == "test_space_lab")
            .expect("space lab listed");
        assert!(!member_space_lab.can_edit);

        // Enable TestWip and ForceOff TestUserLab through DeploymentFlags seam.
        let mut rules = FlagRuleSet::new();
        rules.revision = 3;
        rules.set(FeatureFlag::TestWip, FlagRule::DefaultOn);
        rules.set(FeatureFlag::TestUserLab, FlagRule::ForceOff);
        rules.set(FeatureFlag::ChannelWeixin, FlagRule::DefaultOff);
        space.set_deployment_flags(std::sync::Arc::new(StaticDeploymentFlags::new(rules)));

        let ctx = space.context();
        require_flag(&ctx, FeatureFlag::TestWip, &owner).expect("enabled WIP allowed");
        assert_eq!(
            require_flag(&ctx, FeatureFlag::ChannelWeixin, &owner)
                .unwrap_err()
                .code(),
            ErrorCode::Forbidden
        );
        let outcome = feature_flags_command(&ctx, &owner).await.unwrap();
        let parsed: FeatureFlagsResult = serde_json::from_value(outcome.result).unwrap();
        assert_eq!(parsed.revision, 3);
        assert_eq!(parsed.flags.get("test_wip"), Some(&true));
        assert_eq!(parsed.flags.get("channel_weixin"), Some(&false));
        let user_lab = parsed
            .labs
            .iter()
            .find(|item| item.key == "test_user_lab")
            .unwrap();
        assert!(user_lab.locked_off);
        assert_eq!(user_lab.reason, FlagReason::KillSwitch);

        // When a DeploymentFlags seam is installed, it is the sole authority
        // (matching DeploymentPlugins): a Space-local config rule never leaks
        // underneath an Inherit/absent rule in the seam.
        space.update_config(|config| {
            config
                .features
                .set(FeatureFlag::ChannelWeixin, FlagRule::DefaultOff);
        });
        space.set_deployment_flags(std::sync::Arc::new(StaticDeploymentFlags::new(
            FlagRuleSet::new(),
        )));
        let seam_ctx = space.context();
        require_flag(&seam_ctx, FeatureFlag::ChannelWeixin, &owner).expect(
            "empty deployment seam inherits compiled default instead of leaking space config",
        );
    }
}
