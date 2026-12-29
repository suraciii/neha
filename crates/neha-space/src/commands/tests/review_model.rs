//! The Space review Model command and the preference answer that reports it.

use neha::id::Id;
use neha::record::{Author, EventDraft, EventKind};
use neha::role::Role;
use neha::surface::ModelOverrides;
use serde_json::json;

use super::super::preferences::{preference_list, space_review_model_set};
use super::test_support::*;
use crate::identity::Account;
use neha::usage::ProviderScope;
use neha_record::state::{ModelView, ProviderView};

fn account_with(id: Id, role: Role) -> Account {
    Account {
        id,
        display_name: "User".to_owned(),
        is_admin: role.administers(),
        role,
    }
}

async fn seed_accounts(space: &TestSpace) -> (Account, Account, Account) {
    let owner = account_with(Id::new(), Role::Owner);
    let admin = account_with(Id::new(), Role::Admin);
    let member = account_with(Id::new(), Role::Member);
    space
        .record(
            Id::new(),
            "review-users",
            vec![
                EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(owner.id),
                    json!({"display_name": "Ada", "is_admin": true}),
                ),
                EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(admin.id),
                    json!({"display_name": "Grace", "is_admin": false}),
                ),
                EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(member.id),
                    json!({"display_name": "Eve", "is_admin": false}),
                ),
                EventDraft::new(
                    EventKind::UserUpdated,
                    Author::User(owner.id),
                    json!({"user": admin.id, "role": "admin"}),
                ),
            ],
            json!({}),
        )
        .await;
    (owner, admin, member)
}

fn provider(id: Id, owner: Option<Id>) -> ProviderView {
    let scope = if owner.is_some() {
        ProviderScope::Personal
    } else {
        ProviderScope::Space
    };
    serde_json::from_value(json!({
        "id": id,
        "protocol": "chat_completions",
        "base_url": "http://127.0.0.1:9/v1",
        "enabled": true,
        "owner": owner,
        "scope": scope,
    }))
    .expect("a Provider view")
}

fn model(id: Id, provider: Id, name: &str, scope: ProviderScope, is_default: bool) -> ModelView {
    serde_json::from_value(json!({
        "id": id,
        "provider": provider,
        "name": name,
        "context_limit": 1_000,
        "max_output": 100,
        "reads_images": false,
        "thinks": false,
        "tools": true,
        "scope": scope,
        "is_default": is_default,
    }))
    .expect("a Model view")
}

fn install(space: &TestSpace, provider: ProviderView, models: Vec<ModelView>) {
    let mut state = space.plane.state.write().unwrap();
    let id = provider.id;
    state.providers.insert(id, provider);
    for model in models {
        state.models.insert(model.id, model);
    }
}

async fn preferences(
    context: &crate::commands::CommandContext<'_>,
    account: &Account,
) -> serde_json::Value {
    preference_list(&context.preferences_env(), account)
        .await
        .expect("preference_list answers")
        .result
}

#[tokio::test]
async fn space_review_model_set_changes_the_space_choice_for_an_admin() {
    let space = TestSpace::open().await;
    let (owner, admin, member) = seed_accounts(&space).await;
    let provider_id = Id::new();
    let alpha = Id::new();
    let beta = Id::new();
    install(
        &space,
        provider(provider_id, None),
        vec![
            model(alpha, provider_id, "alpha", ProviderScope::Space, true),
            model(beta, provider_id, "beta", ProviderScope::Space, false),
        ],
    );

    let outcome = space_review_model_set(
        &space.context().preferences_env(),
        &owner,
        Id::new(),
        "review-model:owner".to_owned(),
        Some(beta),
    )
    .await
    .expect("the Owner sets the review Model");
    assert_eq!(outcome.result, json!({"model": beta}));
    let recorded = outcome
        .events
        .iter()
        .find(|event| event.kind == EventKind::SpaceReviewModel)
        .expect("the command records its event");
    assert_eq!(recorded.author, Author::User(owner.id));
    assert_eq!(recorded.data, json!({"model": beta}));
    assert_eq!(space.plane.state.read().unwrap().review_model, Some(beta));

    let outcome = space_review_model_set(
        &space.context().preferences_env(),
        &admin,
        Id::new(),
        "review-model:admin".to_owned(),
        Some(alpha),
    )
    .await
    .expect("an Admin sets the review Model");
    assert_eq!(outcome.result, json!({"model": alpha}));
    assert_eq!(space.plane.state.read().unwrap().review_model, Some(alpha));

    let outcome = space_review_model_set(
        &space.context().preferences_env(),
        &admin,
        Id::new(),
        "review-model:clear".to_owned(),
        None,
    )
    .await
    .expect("an Admin clears the review Model");
    assert_eq!(outcome.result, json!({"model": null}));
    assert_eq!(space.plane.state.read().unwrap().review_model, None);

    let error = refused(
        space_review_model_set(
            &space.context().preferences_env(),
            &member,
            Id::new(),
            "review-model:member".to_owned(),
            Some(alpha),
        )
        .await,
    );
    assert_eq!(error.code(), ErrorCode::Forbidden);
    assert_eq!(space.plane.state.read().unwrap().review_model, None);
}

#[tokio::test]
async fn space_review_model_set_refuses_paused_personal_and_unknown_models() {
    let space = TestSpace::open().await;
    let (owner, _admin, member) = seed_accounts(&space).await;
    let provider_id = Id::new();
    let alpha = Id::new();
    let beta = Id::new();
    install(
        &space,
        provider(provider_id, None),
        vec![
            model(alpha, provider_id, "alpha", ProviderScope::Space, true),
            model(beta, provider_id, "beta", ProviderScope::Space, false),
        ],
    );
    let personal_provider = Id::new();
    let personal_model = Id::new();
    install(
        &space,
        provider(personal_provider, Some(member.id)),
        vec![model(
            personal_model,
            personal_provider,
            "mine",
            ProviderScope::Personal,
            false,
        )],
    );
    let set = |model: Option<Id>| {
        let space = &space;
        let owner = &owner;
        async move {
            space_review_model_set(
                &space.context().preferences_env(),
                owner,
                Id::new(),
                format!("review-model:{}", Id::new()),
                model,
            )
            .await
        }
    };

    // A paused Model is refused.
    space
        .plane
        .state
        .write()
        .unwrap()
        .models
        .get_mut(&beta)
        .unwrap()
        .overrides = Some(ModelOverrides {
        enabled: Some(false),
        ..ModelOverrides::default()
    });
    assert_eq!(
        refused(set(Some(beta)).await).code(),
        ErrorCode::InvalidArgument
    );

    // A paused Provider is refused, as is a Model that cannot call tools.
    {
        let mut state = space.plane.state.write().unwrap();
        state.models.get_mut(&beta).unwrap().overrides = None;
        state.providers.get_mut(&provider_id).unwrap().enabled = Some(false);
    }
    assert_eq!(
        refused(set(Some(alpha)).await).code(),
        ErrorCode::InvalidArgument
    );
    {
        let mut state = space.plane.state.write().unwrap();
        state.providers.get_mut(&provider_id).unwrap().enabled = None;
        state.models.get_mut(&alpha).unwrap().tools = false;
    }
    assert_eq!(
        refused(set(Some(alpha)).await).code(),
        ErrorCode::InvalidArgument
    );

    // A Personal Model belongs to one User and cannot be the Space's choice.
    assert_eq!(
        refused(set(Some(personal_model)).await).code(),
        ErrorCode::InvalidArgument
    );
    assert_eq!(
        refused(set(Some(Id::new())).await).code(),
        ErrorCode::NotFound
    );
    assert_eq!(space.plane.state.read().unwrap().review_model, None);
}

#[tokio::test]
async fn preference_list_reports_configured_and_effective_for_every_source() {
    let mut space = TestSpace::open().await;
    let (owner, _admin, member) = seed_accounts(&space).await;
    let provider_id = Id::new();
    let alpha = Id::new();
    let beta = Id::new();
    install(
        &space,
        provider(provider_id, None),
        vec![
            model(alpha, provider_id, "alpha", ProviderScope::Space, true),
            model(beta, provider_id, "beta", ProviderScope::Space, false),
        ],
    );
    let personal_provider = Id::new();
    let personal_model = Id::new();
    install(
        &space,
        provider(personal_provider, Some(member.id)),
        vec![model(
            personal_model,
            personal_provider,
            "mine",
            ProviderScope::Personal,
            false,
        )],
    );
    space
        .plane
        .secrets
        .store_provider_key(provider_id, "sk-space")
        .await
        .unwrap();
    space
        .plane
        .secrets
        .store_provider_key(personal_provider, "sk-member")
        .await
        .unwrap();

    // 1. The Space default Model is the effective reviewer.
    let result = preferences(&space.context(), &owner).await;
    assert_eq!(result["auto_review_available"], true);
    assert_eq!(result["review_model_configured"], json!(null));
    assert_eq!(
        result["review_model_effective"],
        json!({"id": alpha, "name": "alpha", "source": "default"})
    );

    // 2. The deployment config names a different Model.
    space.update_config(|config| {
        config.approvals.review_model = Some("beta".to_owned());
    });
    let result = preferences(&space.context(), &owner).await;
    assert_eq!(
        result["review_model_effective"],
        json!({"id": beta, "name": "beta", "source": "config"})
    );

    // 3. The Space's explicit choice wins over the config.
    space.plane.state.write().unwrap().review_model = Some(alpha);
    let result = preferences(&space.context(), &owner).await;
    assert_eq!(result["review_model_configured"], json!(alpha));
    assert_eq!(
        result["review_model_effective"],
        json!({"id": alpha, "name": "alpha", "source": "space"})
    );

    // 4. A paused configured Model falls through to the default and still
    // reports what the Space recorded.
    space.plane.state.write().unwrap().review_model = Some(beta);
    space
        .plane
        .state
        .write()
        .unwrap()
        .models
        .get_mut(&beta)
        .unwrap()
        .overrides = Some(ModelOverrides {
        enabled: Some(false),
        ..ModelOverrides::default()
    });
    let result = preferences(&space.context(), &owner).await;
    assert_eq!(result["review_model_configured"], json!(beta));
    assert_eq!(
        result["review_model_effective"],
        json!({"id": alpha, "name": "alpha", "source": "default"})
    );
    assert_eq!(result["auto_review_available"], true);

    // 5. With no Space default or config, the acting member's own Personal
    // Model is used; the owner never borrows it.
    {
        let mut state = space.plane.state.write().unwrap();
        state.review_model = None;
        state.models.get_mut(&beta).unwrap().overrides = None;
        state.providers.get_mut(&provider_id).unwrap().enabled = Some(false);
    }
    space.update_config(|config| {
        config.approvals.review_model = None;
    });
    let result = preferences(&space.context(), &owner).await;
    assert_eq!(result["auto_review_available"], false);
    assert_eq!(result["review_model_configured"], json!(null));
    assert_eq!(result["review_model_effective"], json!(null));

    let result = preferences(&space.context(), &member).await;
    assert_eq!(result["auto_review_available"], true);
    assert_eq!(
        result["review_model_effective"],
        json!({"id": personal_model, "name": "mine", "source": "personal"})
    );
}
