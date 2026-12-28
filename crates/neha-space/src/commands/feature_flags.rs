//! Feature flag evaluation helpers and the authenticated `feature_flags` /
//! `labs_set` commands.

use std::collections::BTreeMap;

use neha::flags::{FeatureFlag, FlagEvaluation, FlagStage, LabsOverride, LabsScope, RunFlags};
use neha::id::Id;
use neha::record::{Author, EventDraft, EventKind, LabsFlagSet};
use neha::surface::LabsSet;
use neha_record::state::State;
use neha_space_api::responses::{
    FeatureFlagDetailView, FeatureFlagsResult, LabFlagView, LabsSetResult,
};
use serde_json::{Value, json};

use crate::error::ApiError;
use crate::identity::Account;

use super::authority::require_still_administers;
use super::{CommandContext, Outcome, append, recorded_outcome, replay_owned};

/// Evaluates one [`FeatureFlag`] for `account` against one captured ruleset
/// and optional Space state snapshot.
fn evaluate_flag_with(
    ruleset: &neha::flags::FlagRuleSet,
    state: Option<&State>,
    flag: FeatureFlag,
    account: &Account,
) -> FlagEvaluation {
    let labs = state.map_or_else(LabsOverride::default, |s| {
        s.labs_override_for(account.id, flag.meta().key)
    });
    ruleset.evaluate(flag, labs)
}

/// Evaluates one [`FeatureFlag`] for `account` inside this Space.
pub(crate) fn evaluate_flag(
    context: &CommandContext<'_>,
    flag: FeatureFlag,
    account: &Account,
) -> FlagEvaluation {
    let ruleset = context.deployment_flags();
    let state = context.state().read().ok();
    evaluate_flag_with(&ruleset, state.as_deref(), flag, account)
}

/// Authoritative backend gate enforcing that `flag` is enabled for `account`.
///
/// - Disabled `Wip` flags return `NotFound` so unfinished work stays invisible.
/// - Disabled `Labs` or `Ops` flags return `Forbidden` (with HTTP wire code
///   `"feature_disabled"`).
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
        )
        .with_wire_code("feature_disabled")),
        FlagStage::Ops => {
            Err(ApiError::forbidden("this feature is disabled").with_wire_code("feature_disabled"))
        }
    }
}

/// Captures a frozen [`RunFlags`] snapshot for a Bot Run acting for `acting`.
pub(crate) fn snapshot_run_flags(
    ruleset: &neha::flags::FlagRuleSet,
    state: Option<&State>,
    acting: Id,
) -> RunFlags {
    ruleset.snapshot_run_flags(|flag| {
        state.map_or_else(LabsOverride::default, |s| {
            s.labs_override_for(acting, flag.meta().key)
        })
    })
}

/// Builds one [`LabFlagView`] from a captured deployment ruleset, persisted
/// override, and caller authority.
fn lab_flag_view(
    ruleset: &neha::flags::FlagRuleSet,
    flag: FeatureFlag,
    scope: LabsScope,
    override_enabled: Option<bool>,
    can_edit: bool,
) -> LabFlagView {
    let labs = match scope {
        LabsScope::Space => LabsOverride {
            space_enabled: override_enabled,
            user_enabled: None,
        },
        LabsScope::User => LabsOverride {
            space_enabled: None,
            user_enabled: override_enabled,
        },
    };
    let eval = ruleset.evaluate(flag, labs);
    LabFlagView {
        key: flag.meta().key.to_owned(),
        scope,
        enabled: eval.enabled,
        base_enabled: eval.base_enabled,
        override_enabled,
        can_edit,
        locked_off: eval.locked_off,
        reason: eval.reason,
    }
}

/// Builds the authenticated [`FeatureFlagsResult`] snapshot for `account`.
pub(crate) fn resolve_feature_flags(
    context: &CommandContext<'_>,
    account: &Account,
) -> FeatureFlagsResult {
    let ruleset = context.deployment_flags();
    let state = context.state().read().ok();
    let state_ref = state.as_deref();
    let mut flags = BTreeMap::new();
    let mut labs = Vec::new();
    let mut details = Vec::new();

    for &flag in FeatureFlag::ALL {
        let meta = flag.meta();
        let eval = evaluate_flag_with(&ruleset, state_ref, flag, account);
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
                let override_enabled = state_ref.and_then(|s| match scope {
                    LabsScope::Space => s.space_lab_override(meta.key),
                    LabsScope::User => s.user_lab_override(account.id, meta.key),
                });
                let can_edit = match scope {
                    LabsScope::User => true,
                    LabsScope::Space => account.administers(),
                };
                labs.push(LabFlagView {
                    key: meta.key.to_owned(),
                    scope,
                    enabled: eval.enabled,
                    base_enabled: eval.base_enabled,
                    override_enabled,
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

/// Builds the public and recorded result pair for `labs_set`.
///
/// The recorded copy tags `"user": account` so [`replay_owned`] authorizes
/// retries; [`public_outcome`] strips `"user"` before answering clients.
fn answer(account: Id, result: &LabsSetResult) -> (Value, Value) {
    let public = json!(result);
    let mut recorded = public.clone();
    recorded["user"] = json!(account);
    (public, recorded)
}

/// Strips the internal `"user"` replay-ownership tag from an outcome.
fn public_outcome(mut outcome: Outcome) -> Outcome {
    if let Some(object) = outcome.result.as_object_mut() {
        object.remove("user");
    }
    outcome
}

/// Answers `CommandCall::LabsSet`: toggles or resets a User- or Space-scoped
/// experimental (`Labs`) feature flag.
pub(super) async fn labs_set_command(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    input: LabsSet,
) -> Result<Outcome, ApiError> {
    if let Some(outcome) = replay_owned(context.store(), command_id, &fingerprint, account).await? {
        return Ok(public_outcome(outcome));
    }

    // Only registered `Stage::Labs` flags are mutable here; Wip, Ops, and
    // unknown keys return NotFound so unfinished or internal flags stay hidden.
    let Some(flag) = FeatureFlag::parse_key(&input.key) else {
        return Err(ApiError::not_found("not found"));
    };
    let FlagStage::Labs { scope } = flag.meta().stage else {
        return Err(ApiError::not_found("not found"));
    };

    // Serialize Space-scoped writes with role changes so a concurrent demotion
    // cannot interleave between authority check and append; serialize User-
    // scoped writes to prevent conflicting concurrent updates from two devices.
    let _roles_guard;
    let _user_guard;
    match scope {
        LabsScope::Space => {
            _roles_guard = context.locks().roles().await;
            if let Some(outcome) =
                replay_owned(context.store(), command_id, &fingerprint, account).await?
            {
                return Ok(public_outcome(outcome));
            }
            require_still_administers(
                context,
                account,
                "only the Space Owner or an Admin changes Space experimental features",
            )?;
        }
        LabsScope::User => {
            _user_guard = context.locks().approvals().await;
            if let Some(outcome) =
                replay_owned(context.store(), command_id, &fingerprint, account).await?
            {
                return Ok(public_outcome(outcome));
            }
        }
    }

    let ruleset = context.deployment_flags();
    let base = ruleset.evaluate_deployment(flag);
    if input.enabled == Some(true) && base.locked_off {
        return Err(ApiError::forbidden(
            "this experimental feature is disabled on this deployment",
        ));
    }

    let meta = flag.meta();
    let event_payload = LabsFlagSet {
        scope,
        user: match scope {
            LabsScope::User => Some(account.id),
            LabsScope::Space => None,
        },
        key: meta.key.to_owned(),
        enabled: input.enabled,
    };
    let draft = EventDraft::new(
        EventKind::LabsFlagSet,
        Author::User(account.id),
        serde_json::to_value(&event_payload)
            .map_err(|_| ApiError::internal("serialize labs event"))?,
    );

    let result = LabsSetResult {
        revision: ruleset.revision,
        lab: lab_flag_view(&ruleset, flag, scope, input.enabled, true),
    };
    let (public, recorded) = answer(account.id, &result);
    let appended = append(
        context.store(),
        command_id,
        fingerprint,
        vec![draft],
        Some(recorded),
        None,
    )
    .await?;
    if appended.existing {
        return Ok(public_outcome(
            recorded_outcome(context.store(), command_id).await?,
        ));
    }

    let scope_label = match scope {
        LabsScope::Space => "space",
        LabsScope::User => "user",
    };
    let enabled_label = match input.enabled {
        Some(true) => "on",
        Some(false) => "off",
        None => "reset",
    };
    tracing::info!(
        target: "neha::space",
        event = "labs.flag.updated",
        flag_key = meta.key,
        scope = scope_label,
        enabled = enabled_label,
        "updated experimental feature flag"
    );

    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result: public,
        queued: Vec::new(),
        events: appended.events,
    })
}

#[cfg(test)]
mod tests {
    use neha::error::ErrorCode;
    use neha::flags::{FeatureFlag, FlagReason, FlagRule, FlagRuleSet, LabsScope};
    use neha::record::{Author, EventDraft, EventKind};
    use neha::role::Role;
    use neha::surface::LabsSet;
    use neha_space_api::responses::{FeatureFlagsResult, LabsSetResult};

    use super::*;
    use crate::commands::fixtures::TestSpace;
    use crate::seam::StaticDeploymentFlags;

    async fn seed_user(space: &TestSpace, name: &str, role: Role) -> Account {
        let id = Id::new();
        let draft = EventDraft::new(
            EventKind::UserJoined,
            Author::User(id),
            json!({
                "display_name": name,
                "is_admin": role.administers(),
            }),
        );
        space
            .record(
                Id::new(),
                &format!("seed-user:{id}"),
                vec![draft],
                json!({}),
            )
            .await;
        Account {
            id,
            display_name: name.to_owned(),
            is_admin: role.administers(),
            role,
        }
    }

    #[tokio::test]
    async fn wip_flags_stay_hidden_until_enabled_and_labs_reflect_caller_authority() {
        let mut space = TestSpace::open().await;
        let owner = seed_user(&space, "Owner", Role::Owner).await;
        let member = seed_user(&space, "Member", Role::Member).await;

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
        require_flag(&ctx, FeatureFlag::ChannelTelegram, &owner).expect("ops default on");
        assert_eq!(
            require_flag(&ctx, FeatureFlag::VoiceRealtime, &owner)
                .unwrap_err()
                .code(),
            ErrorCode::Forbidden
        );
        assert_eq!(
            require_flag(&ctx, FeatureFlag::LocalAppControl, &owner)
                .unwrap_err()
                .code(),
            ErrorCode::Forbidden
        );
        assert_eq!(
            require_flag(&ctx, FeatureFlag::InteractiveWidgets, &owner)
                .unwrap_err()
                .code(),
            ErrorCode::Forbidden
        );

        let owner_view = resolve_feature_flags(&ctx, &owner);
        assert!(!owner_view.flags.contains_key("test_wip"));
        assert!(!owner_view.details.iter().any(|item| item.key == "test_wip"));
        assert_eq!(owner_view.flags.get("channel_weixin"), Some(&true));
        assert_eq!(owner_view.flags.get("channel_telegram"), Some(&true));
        assert_eq!(owner_view.flags.get("voice_realtime"), Some(&false));
        assert_eq!(owner_view.flags.get("local_app_control"), Some(&false));
        assert_eq!(owner_view.flags.get("interactive_widgets"), Some(&false));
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
        rules.set(FeatureFlag::ChannelTelegram, FlagRule::DefaultOff);
        // A context owns its lock holds, so it ends before the Space changes.
        drop(ctx);
        space.set_deployment_flags(std::sync::Arc::new(StaticDeploymentFlags::new(rules)));

        let ctx = space.context();
        require_flag(&ctx, FeatureFlag::TestWip, &owner).expect("enabled WIP allowed");
        assert_eq!(
            require_flag(&ctx, FeatureFlag::ChannelWeixin, &owner)
                .unwrap_err()
                .code(),
            ErrorCode::Forbidden
        );
        assert_eq!(
            require_flag(&ctx, FeatureFlag::ChannelTelegram, &owner)
                .unwrap_err()
                .code(),
            ErrorCode::Forbidden
        );
        let outcome = feature_flags_command(&ctx, &owner).await.unwrap();
        let parsed: FeatureFlagsResult = serde_json::from_value(outcome.result).unwrap();
        assert_eq!(parsed.revision, 3);
        assert_eq!(parsed.flags.get("test_wip"), Some(&true));
        assert_eq!(parsed.flags.get("channel_weixin"), Some(&false));
        assert_eq!(parsed.flags.get("channel_telegram"), Some(&false));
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
        drop(ctx);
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

    #[tokio::test]
    async fn labs_set_persists_user_and_space_overrides_enforces_authority_and_replays() {
        let mut space = TestSpace::open().await;
        let owner = seed_user(&space, "Owner", Role::Owner).await;
        let member = seed_user(&space, "Member", Role::Member).await;

        let ctx = space.context();

        // Unknown, Wip, and Ops keys are rejected as NotFound.
        for bad_key in ["nonexistent_lab", "test_wip", "channel_weixin"] {
            let err = labs_set_command(
                &ctx,
                &owner,
                Id::new(),
                format!("bad:{bad_key}"),
                LabsSet {
                    key: bad_key.to_owned(),
                    enabled: Some(true),
                },
            )
            .await
            .err()
            .expect("non-labs key must fail");
            assert_eq!(err.code(), ErrorCode::NotFound, "{bad_key}");
        }

        // Member cannot toggle a Space-scoped Labs flag.
        let err = labs_set_command(
            &ctx,
            &member,
            Id::new(),
            "member-space-lab".to_owned(),
            LabsSet {
                key: "test_space_lab".to_owned(),
                enabled: Some(true),
            },
        )
        .await
        .err()
        .expect("member cannot toggle space lab");
        assert_eq!(err.code(), ErrorCode::Forbidden);

        // Member CAN toggle their own User-scoped Labs flag; Owner does not see it enabled.
        let cmd_id = Id::new();
        let fp = "member-user-lab-on".to_owned();
        let outcome = labs_set_command(
            &ctx,
            &member,
            cmd_id,
            fp.clone(),
            LabsSet {
                key: "test_user_lab".to_owned(),
                enabled: Some(true),
            },
        )
        .await
        .unwrap();
        assert!(
            outcome.result.get("user").is_none(),
            "internal replay ownership tag must be stripped from public result"
        );
        let parsed: LabsSetResult = serde_json::from_value(outcome.result.clone()).unwrap();
        assert!(parsed.lab.enabled);
        assert_eq!(parsed.lab.override_enabled, Some(true));
        assert_eq!(parsed.lab.reason, FlagReason::LabsOptIn);

        // Replaying the same command_id + fingerprint returns the exact public result
        // without recording a duplicate event; another User gets Forbidden.
        let replayed = labs_set_command(
            &ctx,
            &member,
            cmd_id,
            fp.clone(),
            LabsSet {
                key: "test_user_lab".to_owned(),
                enabled: Some(true),
            },
        )
        .await
        .unwrap();
        assert_eq!(replayed.result, outcome.result);
        assert!(replayed.events.is_empty());
        let foreign_replay = labs_set_command(
            &ctx,
            &owner,
            cmd_id,
            fp,
            LabsSet {
                key: "test_user_lab".to_owned(),
                enabled: Some(true),
            },
        )
        .await
        .err()
        .expect("foreign replay must fail");
        assert_eq!(foreign_replay.code(), ErrorCode::Forbidden);

        // Isolation check: enabled for member, still disabled for owner.
        require_flag(&ctx, FeatureFlag::TestUserLab, &member).expect("member opted in");
        assert_eq!(
            require_flag(&ctx, FeatureFlag::TestUserLab, &owner)
                .unwrap_err()
                .code(),
            ErrorCode::Forbidden
        );
        let run_flags_member = {
            let state = space.plane.state.read().unwrap();
            snapshot_run_flags(&FlagRuleSet::new(), Some(&state), member.id)
        };
        assert!(run_flags_member.is_enabled(FeatureFlag::TestUserLab));

        // Owner enables Space-scoped Labs flag -> visible to both Owner and Member.
        let space_outcome = labs_set_command(
            &ctx,
            &owner,
            Id::new(),
            "owner-space-lab-on".to_owned(),
            LabsSet {
                key: "test_space_lab".to_owned(),
                enabled: Some(true),
            },
        )
        .await
        .unwrap();
        let space_parsed: LabsSetResult = serde_json::from_value(space_outcome.result).unwrap();
        assert!(space_parsed.lab.enabled);
        require_flag(&ctx, FeatureFlag::TestSpaceLab, &member).expect("member inherits space lab");

        // Owner resets Space-scoped Labs flag (`enabled: None`) -> returns to default off.
        let reset_outcome = labs_set_command(
            &ctx,
            &owner,
            Id::new(),
            "owner-space-lab-reset".to_owned(),
            LabsSet {
                key: "test_space_lab".to_owned(),
                enabled: None,
            },
        )
        .await
        .unwrap();
        let reset_parsed: LabsSetResult = serde_json::from_value(reset_outcome.result).unwrap();
        assert!(!reset_parsed.lab.enabled);
        assert_eq!(reset_parsed.lab.override_enabled, None);
        assert_eq!(reset_parsed.lab.reason, FlagReason::Default);

        // Deployment ForceOff blocks opting in (`Some(true)`), while allowing reset (`None`).
        let mut kill_rules = FlagRuleSet::new();
        kill_rules.set(FeatureFlag::TestUserLab, FlagRule::ForceOff);
        drop(ctx);
        space.set_deployment_flags(std::sync::Arc::new(StaticDeploymentFlags::new(kill_rules)));
        let kill_ctx = space.context();
        let locked_err = labs_set_command(
            &kill_ctx,
            &owner,
            Id::new(),
            "locked-opt-in".to_owned(),
            LabsSet {
                key: "test_user_lab".to_owned(),
                enabled: Some(true),
            },
        )
        .await
        .err()
        .expect("locked opt-in must fail");
        assert_eq!(locked_err.code(), ErrorCode::Forbidden);
        let reset_while_locked = labs_set_command(
            &kill_ctx,
            &member,
            Id::new(),
            "locked-reset".to_owned(),
            LabsSet {
                key: "test_user_lab".to_owned(),
                enabled: None,
            },
        )
        .await
        .unwrap();
        let locked_parsed: LabsSetResult =
            serde_json::from_value(reset_while_locked.result).unwrap();
        assert!(!locked_parsed.lab.enabled);
        assert!(locked_parsed.lab.locked_off);
        assert_eq!(locked_parsed.lab.override_enabled, None);
    }
}
