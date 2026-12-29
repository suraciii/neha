//! Provider and quota command atomicity.

use neha::surface::{ProviderAdd, ProviderProtocol};

#[tokio::test]
async fn provider_and_quota_commands_commit_and_roll_back_atomically() {
    use super::test_support::*;
    use neha::surface::{
        MemberQuotaMode, ModelDeclaration, ModelOverrides, ProviderEdit, SpaceQuotaDefaultSet,
        SpaceQuotaMemberSet,
    };
    use neha_record::billing::StoredQuotaPolicy;

    let space = TestSpace::open().await;
    let owner = account(true);
    let member = account(false);
    space
        .record(
            Id::new(),
            "seed-users",
            vec![
                EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(owner.id),
                    json!({"display_name": "Ada", "is_admin": true}),
                ),
                EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(member.id),
                    json!({"display_name": "Eve", "is_admin": false}),
                ),
            ],
            json!({}),
        )
        .await;

    // Seed a Space quota policy with both a monthly limit and a Deployment default Model.
    let dep_model = Id::new();
    space
        .plane
        .store
        .usage()
        .set_quota_policy(StoredQuotaPolicy {
            default_monthly_limit_micro_usd: Some(500_000),
            default_deployment_model: Some(dep_model),
            updated_at: 10,
            updated_by: Some(owner.id),
        })
        .await
        .unwrap();

    let named_add = |key: &str, model_name: &str| ProviderAdd {
        name: None,
        metadata_vendor: None,
        protocol: ProviderProtocol::ChatCompletions,
        base_url: "http://127.0.0.1:8000/v1".to_owned(),
        api_key: key.to_owned(),
        declarations: vec![ModelDeclaration {
            name: model_name.to_owned(),
            overrides: ModelOverrides::default(),
        }],
        default_model: Some(model_name.to_owned()),
        thinking: None,
        vendor: None,
        discover: false,
        selected_models: Vec::new(),
        enabled_models: Vec::new(),
        personal: false,
    };
    let context = space.context();

    // 1. `provider_add`: rollback before commit leaves Event, secret, AND default_deployment_model intact.
    let seq_before = space.plane.store.last_seq().await.unwrap();
    space
        .record
        .refuse_next_append_before_commit_for_test("provider-add:rollback");
    assert!(
        super::super::provider_add(
            &context.providers_env(),
            &owner,
            Id::new(),
            "provider-add:rollback".to_owned(),
            named_add("sk-rollback", "atlas"),
        )
        .await
        .is_err()
    );
    assert_eq!(space.plane.store.last_seq().await.unwrap(), seq_before);
    assert!(space.plane.state.read().unwrap().providers.is_empty());
    let policy = space.plane.store.usage().quota_policy().await.unwrap();
    assert_eq!(policy.default_deployment_model, Some(dep_model));
    assert_eq!(policy.default_monthly_limit_micro_usd, Some(500_000));

    // Committing `provider_add` stores the Provider key and leaves the
    // Deployment default alone: connecting a Provider is not a default change.
    let added = super::super::provider_add(
        &context.providers_env(),
        &owner,
        Id::new(),
        "provider-add:ok".to_owned(),
        named_add("sk-initial", "atlas"),
    )
    .await
    .unwrap();
    let provider: Id = serde_json::from_value(added.result["provider"].clone()).unwrap();
    let model: Id = serde_json::from_value(added.result["models"][0]["id"].clone()).unwrap();
    assert_eq!(
        space.plane.secrets.provider_key(provider).await.unwrap(),
        "sk-initial"
    );
    assert_eq!(added.result["default_model"], "atlas");
    let policy = space.plane.store.usage().quota_policy().await.unwrap();
    // Without a Deployment catalog the stale policy names nothing usable.
    assert_eq!(policy.default_deployment_model, None);
    assert_eq!(policy.default_monthly_limit_micro_usd, Some(500_000));

    // 2. `provider_update`: rollback leaves old key intact, AND overwriting a corrupt secret self-heals!
    let seq_before = space.plane.store.last_seq().await.unwrap();
    space
        .record
        .refuse_next_append_before_commit_for_test("provider-update:rollback");
    assert!(
        super::super::provider_edit(
            &context.providers_env(),
            &owner,
            Id::new(),
            "provider-update:rollback".to_owned(),
            ProviderEdit {
                provider,
                api_key: Some("sk-failed-update".to_owned()),
                name: None,
                enabled: None,
                base_url: None,
                protocol: None,
                metadata_vendor: None,
                add_models: Vec::new(),
                remove_models: Vec::new(),
            },
        )
        .await
        .is_err()
    );
    assert_eq!(space.plane.store.last_seq().await.unwrap(), seq_before);
    assert_eq!(
        space.plane.secrets.provider_key(provider).await.unwrap(),
        "sk-initial"
    );

    space.corrupt_secret(&format!("provider:{provider}")).await;
    assert!(space.plane.secrets.provider_key(provider).await.is_err());
    super::super::provider_edit(
        &context.providers_env(),
        &owner,
        Id::new(),
        "provider-update:heal".to_owned(),
        ProviderEdit {
            provider,
            api_key: Some("sk-healed".to_owned()),
            name: None,
            enabled: None,
            base_url: None,
            protocol: None,
            metadata_vendor: None,
            add_models: Vec::new(),
            remove_models: Vec::new(),
        },
    )
    .await
    .unwrap();
    assert_eq!(
        space.plane.secrets.provider_key(provider).await.unwrap(),
        "sk-healed"
    );

    // 3. `model_default` (Space branch): clears default_deployment_model atomically and rolls back on failure.
    space
        .plane
        .store
        .usage()
        .set_quota_policy(StoredQuotaPolicy {
            default_monthly_limit_micro_usd: Some(500_000),
            default_deployment_model: Some(dep_model),
            updated_at: 20,
            updated_by: Some(owner.id),
        })
        .await
        .unwrap();
    let seq_before = space.plane.store.last_seq().await.unwrap();
    space
        .record
        .refuse_next_append_before_commit_for_test("model-default:rollback");
    assert!(
        super::super::model_default(
            &context.providers_env(),
            &owner,
            Id::new(),
            "model-default:rollback".to_owned(),
            model,
        )
        .await
        .is_err()
    );
    assert_eq!(space.plane.store.last_seq().await.unwrap(), seq_before);
    assert_eq!(
        space
            .plane
            .store
            .usage()
            .quota_policy()
            .await
            .unwrap()
            .default_deployment_model,
        Some(dep_model)
    );
    super::super::model_default(
        &context.providers_env(),
        &owner,
        Id::new(),
        "model-default:ok".to_owned(),
        model,
    )
    .await
    .unwrap();
    let policy = space.plane.store.usage().quota_policy().await.unwrap();
    assert_eq!(policy.default_deployment_model, None);
    assert_eq!(policy.default_monthly_limit_micro_usd, Some(500_000));

    // 4. `space_quota_default_set` and `space_quota_member_set`: rollback leaves policy/overrides and command table untouched.
    let quota_rollback_cmd = Id::new();
    space
        .record
        .refuse_next_append_before_commit_for_test("quota-default:rollback");
    assert!(
        super::super::billing::space_quota_default_set(
            &context.accounts_env(),
            &owner,
            quota_rollback_cmd,
            "quota-default:rollback".to_owned(),
            SpaceQuotaDefaultSet {
                monthly_limit_micro_usd: Some(999_000),
            },
        )
        .await
        .is_err()
    );
    assert!(
        space
            .plane
            .store
            .command(quota_rollback_cmd)
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(
        space
            .plane
            .store
            .usage()
            .quota_policy()
            .await
            .unwrap()
            .default_monthly_limit_micro_usd,
        Some(500_000)
    );

    let member_rollback_cmd = Id::new();
    space
        .record
        .refuse_next_append_before_commit_for_test("quota-member:rollback");
    assert!(
        super::super::billing::space_quota_member_set(
            &context.accounts_env(),
            &owner,
            member_rollback_cmd,
            "quota-member:rollback".to_owned(),
            SpaceQuotaMemberSet {
                user: member.id,
                mode: MemberQuotaMode::Custom,
                monthly_limit_micro_usd: Some(123_000),
            },
        )
        .await
        .is_err()
    );
    assert!(
        space
            .plane
            .store
            .command(member_rollback_cmd)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        space
            .plane
            .store
            .usage()
            .member_quotas()
            .await
            .unwrap()
            .is_empty()
    );

    let quota_default_cmd = Id::new();
    super::super::billing::space_quota_default_set(
        &context.accounts_env(),
        &owner,
        quota_default_cmd,
        "quota-default:ok".to_owned(),
        SpaceQuotaDefaultSet {
            monthly_limit_micro_usd: Some(750_000),
        },
    )
    .await
    .unwrap();
    assert_eq!(
        space
            .plane
            .store
            .command(quota_default_cmd)
            .await
            .unwrap()
            .unwrap()
            .actor_id,
        Some(owner.id)
    );

    let quota_member_cmd = Id::new();
    super::super::billing::space_quota_member_set(
        &context.accounts_env(),
        &owner,
        quota_member_cmd,
        "quota-member:ok".to_owned(),
        SpaceQuotaMemberSet {
            user: member.id,
            mode: MemberQuotaMode::Custom,
            monthly_limit_micro_usd: Some(123_000),
        },
    )
    .await
    .unwrap();
    assert_eq!(
        space
            .plane
            .store
            .command(quota_member_cmd)
            .await
            .unwrap()
            .unwrap()
            .actor_id,
        Some(owner.id)
    );

    // 5. `provider_remove`: rolls back BOTH Event and key on failure, deletes BOTH on commit.
    let seq_before = space.plane.store.last_seq().await.unwrap();
    space
        .record
        .refuse_next_append_before_commit_for_test("provider-remove:rollback");
    assert!(
        super::super::provider_remove(
            &context.providers_env(),
            &owner,
            Id::new(),
            "provider-remove:rollback".to_owned(),
            provider,
        )
        .await
        .is_err()
    );
    assert_eq!(space.plane.store.last_seq().await.unwrap(), seq_before);
    assert_eq!(
        space.plane.secrets.provider_key(provider).await.unwrap(),
        "sk-healed"
    );

    super::super::provider_remove(
        &context.providers_env(),
        &owner,
        Id::new(),
        "provider-remove:ok".to_owned(),
        provider,
    )
    .await
    .unwrap();
    assert!(space.plane.state.read().unwrap().providers.is_empty());
    assert!(matches!(
        space.plane.secrets.provider_key(provider).await,
        Err(crate::secrets::SecretsError::NotFound)
    ));
}
