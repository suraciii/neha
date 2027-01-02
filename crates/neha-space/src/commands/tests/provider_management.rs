//! Provider edits and Model enable/disable through the command handlers.
//!
//! The handler writes one `neha.provider.updated` event for an edit and a
//! `neha.provider.models_updated` event for a Model change, so each test also
//! reads the recorded payload and replays it into a fresh `State`.

use neha::id::Id;
use neha::model::{RealtimeDialogKind, SpeechRole};
use neha::seq::Seq;
use neha::surface::{
    ModelDeclaration, ModelOverrideField, ModelOverrides, ModelSet, ModelSetEnabled, ProviderAdd,
    ProviderEdit, ProviderProtocol, Thinking, ThinkingOverride,
};

use super::super::{
    effective_space_default_model_id, model_default, model_list, model_reset, model_set,
    model_set_enabled, provider_add, provider_edit, provider_list, provider_refresh,
    provider_remove,
};
use super::test_support::*;
use crate::identity::Account;
use crate::model::deployment::try_load_deployment_catalog;
use crate::server::{ApiError, DeploymentModelCatalog};
use neha_record::billing::StoredQuotaPolicy;
use neha_record::state::{ModelView, ProviderView, State};
use neha_space_api::responses::ProviderRefreshResult;

/// Seeds the Admin and one Member the command authority checks read.
async fn seed_accounts(space: &TestSpace) -> (Account, Account) {
    let admin = account(true);
    let member = account(false);
    space
        .record(
            Id::new(),
            "seed-provider-management-users",
            vec![
                EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(admin.id),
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
    (admin, member)
}

/// Adds one manually declared Provider whose first name is its default.
///
/// The declarations make the Provider `named`, so a refresh re-reads the
/// record instead of calling the endpoint.
async fn add_provider(
    space: &TestSpace,
    admin: &Account,
    fingerprint: &str,
    base_url: &str,
    names: &[&str],
) -> (Id, Vec<Id>) {
    let default_model = names.first().expect("a Provider needs a Model");
    let outcome = provider_add(
        &space.context().providers_env(),
        admin,
        Id::new(),
        fingerprint.to_owned(),
        ProviderAdd {
            name: None,
            declarations: names
                .iter()
                .map(|name| ModelDeclaration {
                    name: (*name).to_owned(),
                    overrides: ModelOverrides::default(),
                })
                .collect(),
            metadata_vendor: None,
            protocol: ProviderProtocol::ChatCompletions,
            base_url: base_url.to_owned(),
            api_key: "sk-test".to_owned(),
            default_model: Some((*default_model).to_owned()),
            thinking: None,
            vendor: None,
            discover: false,
            selected_models: Vec::new(),
            enabled_models: Vec::new(),
            personal: false,
        },
    )
    .await
    .expect("the Provider is recorded");

    let provider: Id = serde_json::from_value(outcome.result["provider"].clone()).unwrap();
    let models = outcome.result["models"]
        .as_array()
        .unwrap()
        .iter()
        .map(|model| serde_json::from_value(model["id"].clone()).unwrap())
        .collect();
    (provider, models)
}

/// Adds one manually declared Personal Provider owned by `admin`.
async fn add_personal_provider(space: &TestSpace, admin: &Account) -> (Id, Vec<Id>) {
    let outcome = provider_add(
        &space.context().providers_env(),
        admin,
        Id::new(),
        "provider-add:personal".to_owned(),
        ProviderAdd {
            name: None,
            declarations: vec![ModelDeclaration {
                name: "mine".to_owned(),
                overrides: ModelOverrides::default(),
            }],
            metadata_vendor: None,
            protocol: ProviderProtocol::ChatCompletions,
            base_url: "http://127.0.0.1:11/v1".to_owned(),
            api_key: "sk-test".to_owned(),
            default_model: None,
            thinking: None,
            vendor: None,
            discover: false,
            selected_models: Vec::new(),
            enabled_models: Vec::new(),
            personal: true,
        },
    )
    .await
    .expect("the Personal Provider is recorded");

    let provider: Id = serde_json::from_value(outcome.result["provider"].clone()).unwrap();
    let models = outcome.result["models"]
        .as_array()
        .unwrap()
        .iter()
        .map(|model| serde_json::from_value(model["id"].clone()).unwrap())
        .collect();
    (provider, models)
}

fn provider_of(space: &TestSpace, provider: Id) -> ProviderView {
    space
        .plane
        .state
        .read()
        .unwrap()
        .providers
        .get(&provider)
        .cloned()
        .expect("the Provider is projected")
}

fn model_of(space: &TestSpace, model: Id) -> ModelView {
    space
        .plane
        .state
        .read()
        .unwrap()
        .models
        .get(&model)
        .cloned()
        .expect("the Model is projected")
}

/// Unwraps the error of a handler result whose success type has no `Debug`.
fn error_of(outcome: Result<crate::commands::Outcome, ApiError>) -> ApiError {
    match outcome {
        Ok(_) => panic!("the command is refused"),
        Err(error) => error,
    }
}

/// Returns the one recorded event of a command outcome, decoded by kind.
fn event_of(outcome: &crate::commands::Outcome, kind: EventKind) -> neha::record::Event {
    outcome
        .events
        .iter()
        .find(|event| event.kind == kind)
        .cloned()
        .unwrap_or_else(|| panic!("the command recorded a {kind:?}"))
}

/// Returns one Model entry of the recorded `ProviderModelsUpdated` event.
fn recorded_model_entry(outcome: &crate::commands::Outcome, model: Id) -> Value {
    event_of(outcome, EventKind::ProviderModelsUpdated).data["models"]
        .as_array()
        .expect("the event lists Models")
        .iter()
        .find(|entry| entry["id"] == json!(model))
        .cloned()
        .unwrap_or_else(|| panic!("the event records the Model {model}"))
}

/// Replays the whole record into a fresh projection.
async fn replay(space: &TestSpace) -> State {
    let page = space
        .plane
        .store
        .record()
        .events_from(Seq::ZERO, 10_000)
        .await
        .unwrap();
    let mut state = State::default();
    for event in page.events {
        state.apply(&event).expect("the record replays");
    }
    state
}

#[tokio::test]
async fn an_admin_renames_and_disables_a_provider_and_a_replay_keeps_both_fields() {
    let space = TestSpace::open().await;
    let (admin, _member) = seed_accounts(&space).await;
    // The first Provider added takes the Space default; a later one leaves it
    // where it was.
    let (primary, _primary_models) = add_provider(
        &space,
        &admin,
        "provider-add:primary",
        "http://127.0.0.1:9/v1",
        &["fast"],
    )
    .await;
    let (second, second_models) = add_provider(
        &space,
        &admin,
        "provider-add:second",
        "http://127.0.0.1:10/v1",
        &["slow"],
    )
    .await;

    let renamed = provider_edit(
        &space.context().providers_env(),
        &admin,
        Id::new(),
        "provider-edit:name".to_owned(),
        ProviderEdit {
            api_key: None,
            add_models: Vec::new(),
            remove_models: Vec::new(),
            provider: primary,
            name: Some("  Atlas  ".to_owned()),
            enabled: None,
            base_url: None,
            protocol: None,
            metadata_vendor: None,
        },
    )
    .await
    .unwrap();
    let event = event_of(&renamed, EventKind::ProviderUpdated);
    assert_eq!(event.data, json!({"provider": primary, "name": "Atlas"}));
    assert_eq!(renamed.result["name"], "Atlas");
    assert_eq!(renamed.result["scope"], "space");
    let view = provider_of(&space, primary);
    assert_eq!(view.name.as_deref(), Some("Atlas"));
    assert_eq!(view.enabled, None, "naming a Provider leaves it enabled");

    let disabled = provider_edit(
        &space.context().providers_env(),
        &admin,
        Id::new(),
        "provider-edit:disable".to_owned(),
        ProviderEdit {
            api_key: None,
            add_models: Vec::new(),
            remove_models: Vec::new(),
            provider: second,
            name: None,
            enabled: Some(false),
            base_url: None,
            protocol: None,
            metadata_vendor: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(
        event_of(&disabled, EventKind::ProviderUpdated).data,
        json!({"provider": second, "enabled": false})
    );
    assert_eq!(provider_of(&space, second).enabled, Some(false));

    // The disabled Provider and its Models stay readable.
    let providers = provider_list(&space.context().providers_env(), &admin)
        .await
        .unwrap()
        .result;
    let listed = providers
        .as_array()
        .unwrap()
        .iter()
        .find(|provider| provider["id"] == json!(second))
        .unwrap();
    assert_eq!(listed["enabled"], json!(false));
    let models = model_list(&space.context().providers_env(), &admin)
        .await
        .unwrap()
        .result;
    assert!(
        models
            .as_array()
            .unwrap()
            .iter()
            .any(|model| model["id"] == json!(second_models[0])),
        "a disabled Provider still lists the Models it offers"
    );

    // The projection rebuilt from the record keeps both edits.
    let replayed = replay(&space).await;
    let replayed_primary = &replayed.providers[&primary];
    assert_eq!(replayed_primary.name.as_deref(), Some("Atlas"));
    assert_eq!(replayed_primary.enabled, None);
    let replayed_second = &replayed.providers[&second];
    assert_eq!(replayed_second.name, None);
    assert_eq!(replayed_second.enabled, Some(false));
}

#[tokio::test]
async fn the_provider_or_model_holding_the_space_default_cannot_be_disabled() {
    let space = TestSpace::open().await;
    let (admin, _member) = seed_accounts(&space).await;
    let (provider, models) = add_provider(
        &space,
        &admin,
        "provider-add:default",
        "http://127.0.0.1:9/v1",
        &["fast", "slow"],
    )
    .await;
    let (default_model, other_model) = (models[0], models[1]);

    let error = error_of(
        provider_edit(
            &space.context().providers_env(),
            &admin,
            Id::new(),
            "provider-edit:default".to_owned(),
            ProviderEdit {
                api_key: None,
                add_models: Vec::new(),
                remove_models: Vec::new(),
                provider,
                name: None,
                enabled: Some(false),
                base_url: None,
                protocol: None,
                metadata_vendor: None,
            },
        )
        .await,
    );
    assert_eq!(error.code(), ErrorCode::InvalidArgument);
    assert_eq!(
        provider_of(&space, provider).enabled,
        None,
        "nothing was recorded"
    );

    let error = error_of(
        model_set(
            &space.context().providers_env(),
            &admin,
            Id::new(),
            "model-set:default".to_owned(),
            ModelSet {
                model: default_model,
                overrides: ModelOverrides {
                    enabled: Some(false),
                    ..ModelOverrides::default()
                },
            },
        )
        .await,
    );
    assert_eq!(error.code(), ErrorCode::InvalidArgument);
    assert_eq!(
        model_of(&space, default_model)
            .overrides
            .and_then(|overrides| overrides.enabled),
        None,
        "the refused edit records no override"
    );

    // A Model beside the default can be disabled.
    model_set(
        &space.context().providers_env(),
        &admin,
        Id::new(),
        "model-set:other".to_owned(),
        ModelSet {
            model: other_model,
            overrides: ModelOverrides {
                enabled: Some(false),
                ..ModelOverrides::default()
            },
        },
    )
    .await
    .unwrap();
    assert_eq!(
        model_of(&space, other_model)
            .overrides
            .and_then(|overrides| overrides.enabled),
        Some(false)
    );
    assert!(
        model_of(&space, default_model).is_default,
        "disabling another Model leaves the default where it was"
    );
}

#[tokio::test]
async fn a_disabled_model_stays_disabled_across_a_provider_refresh() {
    let space = TestSpace::open().await;
    let (admin, _member) = seed_accounts(&space).await;
    let (provider, models) = add_provider(
        &space,
        &admin,
        "provider-add:refresh",
        "http://127.0.0.1:9/v1",
        &["fast", "slow"],
    )
    .await;
    let disabled_model = models[1];

    let outcome = model_set(
        &space.context().providers_env(),
        &admin,
        Id::new(),
        "model-set:disable".to_owned(),
        ModelSet {
            model: disabled_model,
            overrides: ModelOverrides {
                enabled: Some(false),
                ..ModelOverrides::default()
            },
        },
    )
    .await
    .unwrap();
    let event = event_of(&outcome, EventKind::ProviderModelsUpdated);
    let recorded = event.data["models"]
        .as_array()
        .unwrap()
        .iter()
        .find(|model| model["id"] == json!(disabled_model))
        .unwrap();
    assert_eq!(recorded["overrides"]["enabled"], json!(false));

    provider_refresh(
        &space.context().providers_env(),
        &admin,
        Id::new(),
        "provider-refresh:keep-disabled".to_owned(),
        provider,
    )
    .await
    .unwrap();
    let refreshed = model_of(&space, disabled_model);
    assert_eq!(
        refreshed
            .overrides
            .as_ref()
            .and_then(|overrides| overrides.enabled),
        Some(false),
        "a refresh keeps the override that disables the Model"
    );
    let models = model_list(&space.context().providers_env(), &admin)
        .await
        .unwrap()
        .result;
    let listed = models
        .as_array()
        .unwrap()
        .iter()
        .find(|model| model["id"] == json!(disabled_model))
        .unwrap();
    assert_eq!(listed["overrides"]["enabled"], json!(false));
}

#[tokio::test]
async fn a_provider_edit_rejects_an_unknown_provider_a_member_and_an_empty_edit() {
    let space = TestSpace::open().await;
    let (admin, member) = seed_accounts(&space).await;
    let (provider, _models) = add_provider(
        &space,
        &admin,
        "provider-add:refusals",
        "http://127.0.0.1:9/v1",
        &["fast"],
    )
    .await;
    let before = space.plane.store.last_seq().await.unwrap();

    let unknown = error_of(
        provider_edit(
            &space.context().providers_env(),
            &admin,
            Id::new(),
            "provider-edit:unknown".to_owned(),
            ProviderEdit {
                api_key: None,
                add_models: Vec::new(),
                remove_models: Vec::new(),
                provider: Id::new(),
                name: Some("Nowhere".to_owned()),
                enabled: None,
                base_url: None,
                protocol: None,
                metadata_vendor: None,
            },
        )
        .await,
    );
    assert_eq!(unknown.code(), ErrorCode::NotFound);

    let denied = error_of(
        provider_edit(
            &space.context().providers_env(),
            &member,
            Id::new(),
            "provider-edit:member".to_owned(),
            ProviderEdit {
                api_key: None,
                add_models: Vec::new(),
                remove_models: Vec::new(),
                provider,
                name: Some("Mine".to_owned()),
                enabled: None,
                base_url: None,
                protocol: None,
                metadata_vendor: None,
            },
        )
        .await,
    );
    assert_eq!(denied.code(), ErrorCode::Forbidden);

    let empty = error_of(
        provider_edit(
            &space.context().providers_env(),
            &admin,
            Id::new(),
            "provider-edit:empty".to_owned(),
            ProviderEdit {
                api_key: None,
                add_models: Vec::new(),
                remove_models: Vec::new(),
                provider,
                name: None,
                enabled: None,
                base_url: None,
                protocol: None,
                metadata_vendor: None,
            },
        )
        .await,
    );
    assert_eq!(empty.code(), ErrorCode::InvalidArgument);

    assert_eq!(
        space.plane.store.last_seq().await.unwrap(),
        before,
        "no refused edit writes an event"
    );
    assert_eq!(provider_of(&space, provider).name, None);
}

/// An Admin may keep a Model's other overrides while pausing and resuming it.
#[tokio::test]
async fn enabling_a_model_leaves_no_enabled_override_behind() {
    let space = TestSpace::open().await;
    let (admin, _member) = seed_accounts(&space).await;
    let (_provider, models) = add_provider(
        &space,
        &admin,
        "provider-add:pause-cycle",
        "http://127.0.0.1:9/v1",
        &["fast", "slow"],
    )
    .await;
    let model = models[1];
    let overrides = |enabled: Option<bool>| ModelOverrides {
        context_limit: Some(4_321),
        enabled,
        ..ModelOverrides::default()
    };
    async fn set(
        space: &TestSpace,
        admin: &Account,
        model: Id,
        fingerprint: &str,
        overrides: ModelOverrides,
    ) -> crate::commands::Outcome {
        model_set(
            &space.context().providers_env(),
            admin,
            Id::new(),
            fingerprint.to_owned(),
            ModelSet { model, overrides },
        )
        .await
        .unwrap()
    }

    set(&space, &admin, model, "model-set:edit", overrides(None)).await;
    let paused = set(
        &space,
        &admin,
        model,
        "model-set:pause",
        overrides(Some(false)),
    )
    .await;
    assert_eq!(
        recorded_model_entry(&paused, model)["overrides"],
        json!({"context_limit": 4_321, "enabled": false}),
        "a stated pause is kept"
    );
    assert_eq!(
        model_of(&space, model).overrides,
        Some(overrides(Some(false)))
    );

    let resumed = set(
        &space,
        &admin,
        model,
        "model-set:resume",
        overrides(Some(true)),
    )
    .await;
    assert_eq!(
        recorded_model_entry(&resumed, model)["overrides"],
        json!({"context_limit": 4_321}),
        "enabling is the default, so the record keeps no enabled override"
    );
    assert_eq!(model_of(&space, model).overrides, Some(overrides(None)));
    assert_eq!(
        replay(&space).await.models[&model].overrides,
        Some(overrides(None)),
        "the record replays into the same overrides"
    );
}

#[tokio::test]
async fn a_provider_edit_validates_its_address_and_metadata_vendor() {
    let space = TestSpace::open().await;
    let (admin, _member) = seed_accounts(&space).await;
    let (provider, _models) = add_provider(
        &space,
        &admin,
        "provider-add:edit-validation",
        "http://127.0.0.1:9/v1",
        &["fast"],
    )
    .await;
    let before = space.plane.store.last_seq().await.unwrap();
    let edit = |base_url: Option<String>, metadata_vendor: Option<String>| ProviderEdit {
        api_key: None,
        add_models: Vec::new(),
        remove_models: Vec::new(),
        provider,
        name: None,
        enabled: None,
        base_url,
        protocol: None,
        metadata_vendor,
    };

    for invalid in [
        "http://",
        "https://",
        "ftp://example.com/v1",
        "not a url",
        "",
    ] {
        let error = error_of(
            provider_edit(
                &space.context().providers_env(),
                &admin,
                Id::new(),
                format!("provider-edit:url:{invalid}"),
                edit(Some(invalid.to_owned()), None),
            )
            .await,
        );
        assert_eq!(error.code(), ErrorCode::InvalidArgument, "{invalid:?}");
    }
    assert_eq!(
        provider_of(&space, provider).base_url,
        "http://127.0.0.1:9/v1",
        "no refused address is recorded"
    );
    assert_eq!(
        space.plane.store.last_seq().await.unwrap(),
        before,
        "no refused edit writes an event"
    );

    // A valid address is recorded trimmed.
    provider_edit(
        &space.context().providers_env(),
        &admin,
        Id::new(),
        "provider-edit:url".to_owned(),
        edit(Some("  http://127.0.0.1:9/v2  ".to_owned()), None),
    )
    .await
    .unwrap();
    assert_eq!(
        provider_of(&space, provider).base_url,
        "http://127.0.0.1:9/v2"
    );

    // A custom Provider may inherit a catalog vendor's metadata.
    let edited = provider_edit(
        &space.context().providers_env(),
        &admin,
        Id::new(),
        "provider-edit:metadata".to_owned(),
        edit(None, Some(" openai ".to_owned())),
    )
    .await
    .unwrap();
    assert_eq!(
        event_of(&edited, EventKind::ProviderUpdated).data,
        json!({"provider": provider, "metadata_vendor": "openai"})
    );
    assert_eq!(
        provider_of(&space, provider).metadata_vendor.as_deref(),
        Some("openai")
    );

    // An empty value clears it.
    provider_edit(
        &space.context().providers_env(),
        &admin,
        Id::new(),
        "provider-edit:metadata-clear".to_owned(),
        edit(None, Some(String::new())),
    )
    .await
    .unwrap();
    assert_eq!(provider_of(&space, provider).metadata_vendor, None);

    // The catalog does not name this vendor, so the edit is refused.
    let error = error_of(
        provider_edit(
            &space.context().providers_env(),
            &admin,
            Id::new(),
            "provider-edit:metadata-unknown".to_owned(),
            edit(None, Some("no-such-vendor".to_owned())),
        )
        .await,
    );
    assert_eq!(error.code(), ErrorCode::InvalidArgument);
}

#[tokio::test]
async fn a_catalog_provider_cannot_take_a_metadata_vendor() {
    let space = TestSpace::open().await;
    let (admin, _member) = seed_accounts(&space).await;
    let provider = Id::new();
    let model = Id::new();
    space
        .record(
            Id::new(),
            "catalog-provider",
            vec![EventDraft::new(
                EventKind::ProviderAdded,
                Author::User(admin.id),
                json!({
                    "provider": provider,
                    "protocol": "chat_completions",
                    "base_url": "https://api.openai.com/v1",
                    "models": [{
                        "id": model,
                        "name": "gpt-4o",
                        "context_limit": 1000,
                        "max_output": 100,
                        "reads_images": false,
                        "thinks": false,
                        "thinking_levels": [],
                    }],
                    "default_model": model,
                    "vendor": "openai",
                }),
            )],
            json!({}),
        )
        .await;

    let error = error_of(
        provider_edit(
            &space.context().providers_env(),
            &admin,
            Id::new(),
            "provider-edit:catalog-metadata".to_owned(),
            ProviderEdit {
                api_key: None,
                add_models: Vec::new(),
                remove_models: Vec::new(),
                provider,
                name: None,
                enabled: None,
                base_url: None,
                protocol: None,
                metadata_vendor: Some("openai".to_owned()),
            },
        )
        .await,
    );
    assert_eq!(error.code(), ErrorCode::InvalidArgument);
    assert_eq!(provider_of(&space, provider).metadata_vendor, None);
}

#[tokio::test]
async fn a_personal_provider_edit_needs_no_deployment_catalog() {
    let space = TestSpace::open().await;
    let (admin, _member) = seed_accounts(&space).await;
    let (space_provider, _models) = add_provider(
        &space,
        &admin,
        "provider-add:space-default",
        "http://127.0.0.1:9/v1",
        &["fast"],
    )
    .await;
    let (personal, _models) = add_personal_provider(&space, &admin).await;
    let deployment: std::sync::Arc<dyn crate::server::DelegatedModels> =
        std::sync::Arc::new(UnreadableCatalog);
    let context = space.context_builder().models(Some(&deployment)).build();
    let context = context.providers_env();
    let edit = |provider: Id, name: Option<String>, enabled: Option<bool>| ProviderEdit {
        api_key: None,
        add_models: Vec::new(),
        remove_models: Vec::new(),
        provider,
        name,
        enabled,
        base_url: None,
        protocol: None,
        metadata_vendor: None,
    };

    // A Personal Provider never holds the Space's default Model, so none of
    // these edits may wait on the hosting directory.
    provider_edit(
        &context,
        &admin,
        Id::new(),
        "provider-edit:personal-name".to_owned(),
        edit(personal, Some("Mine".to_owned()), None),
    )
    .await
    .unwrap();
    assert_eq!(provider_of(&space, personal).name.as_deref(), Some("Mine"));
    provider_edit(
        &context,
        &admin,
        Id::new(),
        "provider-edit:personal-pause".to_owned(),
        edit(personal, None, Some(false)),
    )
    .await
    .unwrap();
    assert_eq!(provider_of(&space, personal).enabled, Some(false));
    provider_edit(
        &context,
        &admin,
        Id::new(),
        "provider-edit:personal-resume".to_owned(),
        edit(personal, None, Some(true)),
    )
    .await
    .unwrap();
    assert_eq!(provider_of(&space, personal).enabled, None);

    // Pausing the Space Provider may move the Space default, so the unreadable
    // hosting directory surfaces instead of being guessed around.
    let error = error_of(
        provider_edit(
            &context,
            &admin,
            Id::new(),
            "provider-edit:space-pause".to_owned(),
            edit(space_provider, None, Some(false)),
        )
        .await,
    );
    assert_eq!(error.code(), ErrorCode::Unavailable);
    assert_eq!(provider_of(&space, space_provider).enabled, None);
}

#[tokio::test]
async fn a_paused_model_cannot_become_the_space_default() {
    let space = TestSpace::open().await;
    let (admin, _member) = seed_accounts(&space).await;
    let (_provider, models) = add_provider(
        &space,
        &admin,
        "provider-add:paused-default",
        "http://127.0.0.1:9/v1",
        &["fast", "paused"],
    )
    .await;
    let paused = models[1];
    model_set(
        &space.context().providers_env(),
        &admin,
        Id::new(),
        "model-set:paused-default".to_owned(),
        ModelSet {
            model: paused,
            overrides: ModelOverrides {
                enabled: Some(false),
                ..ModelOverrides::default()
            },
        },
    )
    .await
    .unwrap();
    let error = error_of(
        model_default(
            &space.context().providers_env(),
            &admin,
            Id::new(),
            "model-default:paused".to_owned(),
            paused,
        )
        .await,
    );
    assert_eq!(error.code(), ErrorCode::InvalidArgument);
    assert!(model_of(&space, models[0]).is_default);
}

#[tokio::test]
async fn connecting_a_provider_ignores_an_unresolvable_deployment_default() {
    let space = TestSpace::open().await;
    let (admin, _member) = seed_accounts(&space).await;
    let deployment_default = Id::new();
    space
        .plane
        .store
        .usage()
        .set_quota_policy(StoredQuotaPolicy {
            default_monthly_limit_micro_usd: None,
            default_deployment_model: Some(deployment_default),
            updated_at: 1,
            updated_by: Some(admin.id),
        })
        .await
        .unwrap();
    let outcome = provider_add(
        &space.context().providers_env(),
        &admin,
        Id::new(),
        "provider-add:deployment-default".to_owned(),
        ProviderAdd {
            name: None,
            declarations: vec![ModelDeclaration {
                name: "fast".to_owned(),
                overrides: ModelOverrides::default(),
            }],
            metadata_vendor: None,
            protocol: ProviderProtocol::ChatCompletions,
            base_url: "http://127.0.0.1:9/v1".to_owned(),
            api_key: "sk-test".to_owned(),
            default_model: Some("fast".to_owned()),
            thinking: None,
            vendor: None,
            discover: false,
            selected_models: Vec::new(),
            enabled_models: Vec::new(),
            personal: false,
        },
    )
    .await
    .unwrap();
    // The policy names a Deployment Model this Space cannot resolve: no
    // effective default exists, so the new Provider's default is recorded and
    // the stale policy is cleared with it.
    assert_eq!(outcome.result["default_model"], "fast");
    let policy = space.plane.store.usage().quota_policy().await.unwrap();
    assert_eq!(policy.default_deployment_model, None);
}

#[tokio::test]
async fn a_protocol_edit_adapts_thinking_mappings_to_the_new_protocol() {
    use neha::surface::{ThinkingApi, ThinkingLevel, ThinkingOption};

    let space = TestSpace::open().await;
    let (admin, _member) = seed_accounts(&space).await;

    // 1. Custom thinking mapping (with unsorted levels and blank text -> `None`):
    //    OpenAI Chat -> OpenAI Responses preserves custom effort spelling and blank
    //    `None` entries with no redundant models-updated event; moving to Anthropic
    //    adapts incompatible text values while preserving cheapest-first order,
    //    explicit `None` entries, and the Space's default Model.
    let outcome = provider_add(
        &space.context().providers_env(),
        &admin,
        Id::new(),
        "provider-add:custom-thinking".to_owned(),
        ProviderAdd {
            name: None,
            declarations: vec![
                ModelDeclaration {
                    name: "thinker".to_owned(),
                    overrides: ModelOverrides {
                        thinking: Some(ThinkingOverride::Mapping(Thinking {
                            levels: vec![
                                ThinkingOption {
                                    level: ThinkingLevel::High,
                                    api: Some(ThinkingApi::Text("xhigh".to_owned())),
                                },
                                ThinkingOption {
                                    level: ThinkingLevel::Low,
                                    api: Some(ThinkingApi::Text("   ".to_owned())),
                                },
                                ThinkingOption {
                                    level: ThinkingLevel::Off,
                                    api: Some(ThinkingApi::Text(String::new())),
                                },
                            ],
                        })),
                        ..ModelOverrides::default()
                    },
                },
                ModelDeclaration {
                    name: "quiet".to_owned(),
                    overrides: ModelOverrides {
                        thinking: Some(ThinkingOverride::Disabled),
                        ..ModelOverrides::default()
                    },
                },
            ],
            metadata_vendor: None,
            protocol: ProviderProtocol::ChatCompletions,
            base_url: "http://127.0.0.1:9/v1".to_owned(),
            api_key: "sk-test".to_owned(),
            default_model: Some("thinker".to_owned()),
            thinking: None,
            vendor: None,
            discover: false,
            selected_models: Vec::new(),
            enabled_models: Vec::new(),
            personal: false,
        },
    )
    .await
    .expect("the thinking Provider is recorded");
    let provider: Id = serde_json::from_value(outcome.result["provider"].clone()).unwrap();
    let model_id: Id = serde_json::from_value(outcome.result["models"][0]["id"].clone()).unwrap();
    let quiet_id: Id = serde_json::from_value(outcome.result["models"][1]["id"].clone()).unwrap();

    // Same-family protocol switch preserves custom effort text with no models event.
    let same_family = provider_edit(
        &space.context().providers_env(),
        &admin,
        Id::new(),
        "provider-edit:same-family".to_owned(),
        ProviderEdit {
            api_key: None,
            add_models: Vec::new(),
            remove_models: Vec::new(),
            provider,
            name: None,
            enabled: None,
            base_url: None,
            protocol: Some(ProviderProtocol::OpenAiResponses),
            metadata_vendor: None,
        },
    )
    .await
    .expect("same-family protocol switch succeeds");
    assert_eq!(same_family.events.len(), 1);
    assert_eq!(same_family.events[0].kind, EventKind::ProviderUpdated);
    {
        let state = space.state.read().unwrap();
        let model = &state.models[&model_id];
        assert_eq!(
            model
                .thinking
                .as_ref()
                .and_then(|t| t.api_for(ThinkingLevel::High)),
            Some(Some(&ThinkingApi::Text("xhigh".to_owned())))
        );
    }

    // Cross-family switch to Anthropic adapts text effort to budget tokens,
    // keeps explicit `None` and offered levels, syncs overrides, and keeps default.
    let to_anthropic = provider_edit(
        &space.context().providers_env(),
        &admin,
        Id::new(),
        "provider-edit:to-anthropic".to_owned(),
        ProviderEdit {
            api_key: None,
            add_models: Vec::new(),
            remove_models: Vec::new(),
            provider,
            name: None,
            enabled: None,
            base_url: None,
            protocol: Some(ProviderProtocol::AnthropicMessages),
            metadata_vendor: None,
        },
    )
    .await
    .expect("switching to Anthropic adapts incompatible thinking values");
    assert_eq!(to_anthropic.events.len(), 2);
    assert_eq!(to_anthropic.events[0].kind, EventKind::ProviderUpdated);
    assert_eq!(
        to_anthropic.events[1].kind,
        EventKind::ProviderModelsUpdated
    );
    {
        let state = space.state.read().unwrap();
        assert_eq!(state.providers[&provider].protocol, "anthropic_messages");
        let model = &state.models[&model_id];
        assert!(
            model.is_default,
            "protocol migration preserves the Space default"
        );
        let expected = Thinking {
            levels: vec![
                ThinkingOption {
                    level: ThinkingLevel::Off,
                    api: None,
                },
                ThinkingOption {
                    level: ThinkingLevel::Low,
                    api: None,
                },
                ThinkingOption {
                    level: ThinkingLevel::High,
                    api: Some(ThinkingApi::Tokens(8192)),
                },
            ],
        };
        assert_eq!(model.thinking.as_ref(), Some(&expected));
        assert_eq!(
            model.overrides.as_ref().and_then(|o| o.thinking.as_ref()),
            Some(&ThinkingOverride::Mapping(expected)),
            "custom thinking overrides stay synchronized with the new protocol"
        );
        let quiet = &state.models[&quiet_id];
        assert_eq!(quiet.thinking, None);
        assert_eq!(
            quiet.overrides.as_ref().and_then(|o| o.thinking.as_ref()),
            Some(&ThinkingOverride::Disabled),
            "a disabled thinking override stays disabled across protocol switches"
        );
    }

    // 3. Personal Provider protocol switch preserves owner scope and leaves the Space default untouched.
    let personal_added = provider_add(
        &space.context().providers_env(),
        &admin,
        Id::new(),
        "provider-add:personal-thinking".to_owned(),
        ProviderAdd {
            name: None,
            declarations: vec![ModelDeclaration {
                name: "personal-thinker".to_owned(),
                overrides: ModelOverrides {
                    thinking: Some(ThinkingOverride::Mapping(Thinking::defaults(
                        ProviderProtocol::AnthropicMessages,
                    ))),
                    ..ModelOverrides::default()
                },
            }],
            metadata_vendor: None,
            protocol: ProviderProtocol::AnthropicMessages,
            base_url: "http://127.0.0.1:10/v1".to_owned(),
            api_key: "sk-personal".to_owned(),
            default_model: None,
            thinking: None,
            vendor: None,
            discover: false,
            selected_models: Vec::new(),
            enabled_models: Vec::new(),
            personal: true,
        },
    )
    .await
    .expect("personal provider added");
    let personal_provider: Id =
        serde_json::from_value(personal_added.result["provider"].clone()).unwrap();
    let personal_model: Id =
        serde_json::from_value(personal_added.result["models"][0]["id"].clone()).unwrap();

    let personal_switched = provider_edit(
        &space.context().providers_env(),
        &admin,
        Id::new(),
        "provider-edit:personal-to-openai".to_owned(),
        ProviderEdit {
            api_key: None,
            add_models: Vec::new(),
            remove_models: Vec::new(),
            provider: personal_provider,
            name: None,
            enabled: None,
            base_url: None,
            protocol: Some(ProviderProtocol::OpenAiResponses),
            metadata_vendor: None,
        },
    )
    .await
    .expect("personal provider protocol switch succeeds");
    assert_eq!(personal_switched.events.len(), 2);
    assert_eq!(
        personal_switched.events[1].data["owner"],
        json!(admin.id),
        "Personal ProviderModelsUpdated keeps its owner field"
    );
    {
        let state = space.state.read().unwrap();
        assert_eq!(
            state.models[&personal_model].thinking.as_ref(),
            Some(&Thinking::defaults(ProviderProtocol::OpenAiResponses))
        );
        assert!(state.models[&model_id].is_default);
    }

    // 2. Legacy (non-custom) Anthropic Model with system-generated token budgets
    //    switches cleanly to OpenAI Responses without fabricating a custom override.
    let legacy_provider = Id::new();
    let legacy_model = Id::new();
    space
        .record(
            Id::new(),
            "seed:legacy-anthropic",
            vec![EventDraft::new(
                EventKind::ProviderAdded,
                Author::User(admin.id),
                json!({
                    "provider": legacy_provider,
                    "protocol": "anthropic_messages",
                    "base_url": "http://127.0.0.1:17840/v1",
                    "models": [{
                        "id": legacy_model,
                        "name": "deepseek-v4.1-flash",
                        "context_limit": 800_000,
                        "max_output": 12_800,
                        "reads_images": true,
                        "thinks": true,
                        "tools": true,
                        "thinking": Thinking::defaults(ProviderProtocol::AnthropicMessages),
                        "thinking_levels": [],
                        "source": { "kind": "legacy" },
                        "overrides": { "context_limit": 800_000, "max_output": 12_800, "reads_images": true },
                    }],
                    "default_model": null,
                }),
            )],
            json!({}),
        )
        .await;

    provider_edit(
        &space.context().providers_env(),
        &admin,
        Id::new(),
        "provider-edit:legacy-to-responses".to_owned(),
        ProviderEdit {
            api_key: None,
            add_models: Vec::new(),
            remove_models: Vec::new(),
            provider: legacy_provider,
            name: None,
            enabled: None,
            base_url: None,
            protocol: Some(ProviderProtocol::OpenAiResponses),
            metadata_vendor: None,
        },
    )
    .await
    .expect("legacy Anthropic model switches cleanly to OpenAI Responses");

    let state = space.state.read().unwrap();
    assert_eq!(
        state.providers[&legacy_provider].protocol,
        "openai_responses"
    );
    let migrated = &state.models[&legacy_model];
    assert_eq!(
        migrated.thinking.as_ref(),
        Some(&Thinking::defaults(ProviderProtocol::OpenAiResponses))
    );
    assert_eq!(
        migrated
            .overrides
            .as_ref()
            .and_then(|o| o.thinking.as_ref()),
        None,
        "a non-custom legacy model stays non-custom after protocol migration"
    );
    assert!(
        state.models[&model_id].is_default,
        "editing a non-default Provider must not clear another Provider's default Model"
    );
}

#[tokio::test]
async fn pausing_a_discovered_model_needs_no_endpoint() {
    let space = TestSpace::open().await;
    let (admin, _member) = seed_accounts(&space).await;
    let provider = Id::new();
    let model = Id::new();
    space
        .record(
            Id::new(),
            "seed-discovered-provider",
            vec![EventDraft::new(
                EventKind::ProviderAdded,
                Author::User(admin.id),
                json!({
                    "provider": provider,
                    "protocol": "chat_completions",
                    "base_url": "http://127.0.0.1:1/v1",
                    "models": [{
                        "id": model,
                        "name": "remote-only",
                        "context_limit": 128000,
                        "max_output": 8192,
                        "reads_images": false,
                        "thinks": false,
                        "tools": true,
                        "source": {"kind": "discovered"}
                    }],
                    "default_model": null,
                    "discovery_mode": "discover"
                }),
            )],
            json!({}),
        )
        .await;
    // The endpoint is unreachable and no key is stored. Availability is a
    // record edit, so it must not ask the endpoint to list the Model again.
    model_set(
        &space.context().providers_env(),
        &admin,
        Id::new(),
        "model-set:offline".to_owned(),
        ModelSet {
            model,
            overrides: ModelOverrides {
                enabled: Some(false),
                ..ModelOverrides::default()
            },
        },
    )
    .await
    .unwrap();
    assert_eq!(
        model_of(&space, model)
            .overrides
            .and_then(|overrides| overrides.enabled),
        Some(false)
    );
}

#[tokio::test]
async fn the_effective_default_skips_a_paused_local_and_a_withdrawn_deployment_choice() {
    let space = TestSpace::open().await;
    let (admin, _member) = seed_accounts(&space).await;
    let (provider, models) = add_provider(
        &space,
        &admin,
        "provider-add:effective-default",
        "http://127.0.0.1:9/v1",
        &["fast"],
    )
    .await;
    let local = models[0];
    let recommended = Id::new();
    let deployment_provider = Id::new();
    let mut recommended_model = model_of(&space, local);
    recommended_model.id = recommended;
    recommended_model.provider = deployment_provider;
    recommended_model.scope = neha::usage::ProviderScope::Deployment;
    recommended_model.is_default = false;
    recommended_model.overrides = None;
    let catalog = DeploymentModelCatalog {
        providers: Vec::new(),
        models: vec![recommended_model],
        default_model_id: Some(recommended),
        funded: true,
        ever_funded: true,

        web_search: Default::default(),
    };
    let withdrawn = StoredQuotaPolicy {
        default_monthly_limit_micro_usd: None,
        default_deployment_model: Some(Id::new()),
        updated_at: 1,
        updated_by: Some(admin.id),
    };
    let effective = |policy: &StoredQuotaPolicy, catalog: Option<&DeploymentModelCatalog>| {
        effective_space_default_model_id(&space.plane.state.read().unwrap(), policy, catalog)
    };
    // The local default wins while it can run.
    assert_eq!(effective(&withdrawn, Some(&catalog)), Some(local));

    // Its Provider is paused: the funded recommendation gets its chance.
    space
        .plane
        .state
        .write()
        .unwrap()
        .providers
        .get_mut(&provider)
        .unwrap()
        .enabled = Some(false);
    assert_eq!(effective(&withdrawn, Some(&catalog)), Some(recommended));

    // Neither a paused local Model nor an unfunded recommendation is usable.
    space
        .plane
        .state
        .write()
        .unwrap()
        .providers
        .get_mut(&provider)
        .unwrap()
        .enabled = None;
    space
        .plane
        .state
        .write()
        .unwrap()
        .models
        .get_mut(&local)
        .unwrap()
        .overrides = Some(ModelOverrides {
        enabled: Some(false),
        ..ModelOverrides::default()
    });
    assert_eq!(effective(&withdrawn, Some(&catalog)), Some(recommended));
    let unfunded = DeploymentModelCatalog {
        funded: false,
        ..catalog
    };
    assert_eq!(effective(&withdrawn, Some(&unfunded)), None);
}

#[tokio::test]
async fn effective_space_default_skips_voice_only_models() {
    let space = TestSpace::open().await;
    let (admin, _member) = seed_accounts(&space).await;
    let (provider, models) = add_provider(
        &space,
        &admin,
        "provider-add:voice-default",
        "http://127.0.0.1:9/v1",
        &["chat"],
    )
    .await;
    let chat = models[0];
    let voice = Id::new();
    {
        let mut state = space.plane.state.write().unwrap();
        let mut view = state.models[&chat].clone();
        view.id = voice;
        view.name = "gpt-realtime".to_owned();
        view.realtime = Some(RealtimeDialogKind::OpenAiRealtime);
        view.tools = false;
        view.is_default = false;
        state.models.insert(voice, view);
        state.models.get_mut(&chat).unwrap().is_default = true;
    }
    let policy = StoredQuotaPolicy {
        default_monthly_limit_micro_usd: None,
        default_deployment_model: None,
        updated_at: 1,
        updated_by: Some(admin.id),
    };
    let effective = |policy: &StoredQuotaPolicy, catalog: Option<&DeploymentModelCatalog>| {
        effective_space_default_model_id(&space.plane.state.read().unwrap(), policy, catalog)
    };
    assert_eq!(effective(&policy, None), Some(chat));
    let mut voice_catalog = DeploymentModelCatalog {
        providers: Vec::new(),
        models: Vec::new(),
        default_model_id: Some(voice),
        funded: true,
        ever_funded: true,
        web_search: Default::default(),
    };
    let mut voice_view = space.plane.state.read().unwrap().models[&voice].clone();
    voice_view.scope = neha::usage::ProviderScope::Deployment;
    voice_view.is_default = false;
    voice_catalog.models.push(voice_view);
    let deployment_voice = StoredQuotaPolicy {
        default_deployment_model: Some(voice),
        ..policy
    };
    assert_eq!(
        effective(&deployment_voice, Some(&voice_catalog)),
        Some(chat),
        "a voice-only Deployment default is skipped in favour of the chat default"
    );
    space
        .plane
        .state
        .write()
        .unwrap()
        .models
        .get_mut(&chat)
        .unwrap()
        .is_default = false;
    assert_eq!(
        effective(&deployment_voice, Some(&voice_catalog)),
        None,
        "no voice-only Model becomes the effective default"
    );
    assert_eq!(
        provider,
        space.plane.state.read().unwrap().models[&chat].provider
    );
}

struct UnreadableCatalog;

impl crate::server::DelegatedModels for UnreadableCatalog {
    fn catalog(
        &self,
        _space_id: Id,
        _subject: Option<String>,
    ) -> crate::server::BoxFuture<'_, Result<DeploymentModelCatalog, String>> {
        Box::pin(async { Err("the hosting directory is unavailable".to_owned()) })
    }

    fn resolve_runtime(
        &self,
        _space_id: Id,
        _model_id: Id,
    ) -> crate::server::BoxFuture<'_, Result<Option<crate::server::DeploymentModelRuntime>, String>>
    {
        Box::pin(async { Ok(None) })
    }

    fn account_credit(
        &self,
        _space_id: Id,
        _subject: Option<String>,
    ) -> crate::server::BoxFuture<'_, Result<Option<neha::surface::AccountCreditSummary>, String>>
    {
        Box::pin(async { Ok(None) })
    }

    fn record_debit(
        &self,
        _debit: crate::server::DeploymentUsageDebit,
    ) -> crate::server::BoxFuture<'_, Result<(), String>> {
        Box::pin(async { Ok(()) })
    }
}

#[tokio::test]
async fn an_unreadable_deployment_catalog_refuses_a_write_that_may_move_the_default() {
    let deployment: std::sync::Arc<dyn crate::server::DelegatedModels> =
        std::sync::Arc::new(UnreadableCatalog);
    let error = try_load_deployment_catalog(Some((Id::new(), &deployment)), None)
        .await
        .expect_err("the read failure surfaces");
    assert_eq!(error.code(), ErrorCode::Unavailable);
}

/// Starts a local endpoint for the Provider test, returning its base URL and a
/// task that keeps it listening until the test ends.
async fn provider_endpoint(app: axum::Router) -> (String, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    (format!("http://{address}"), task)
}

#[tokio::test]
async fn an_address_and_key_edit_commit_together() {
    let space = TestSpace::open().await;
    let admin = account(true);
    let (provider, _models) = add_provider(
        &space,
        &admin,
        "provider-add:atomic-address-key",
        "http://127.0.0.1:9/v1",
        &["fast"],
    )
    .await;

    let outcome = provider_edit(
        &space.context().providers_env(),
        &admin,
        Id::new(),
        "provider-edit:atomic-address-key".to_owned(),
        ProviderEdit {
            api_key: Some("sk-atomic".to_owned()),
            provider,
            name: None,
            enabled: None,
            base_url: Some("http://127.0.0.1:10/v1".to_owned()),
            protocol: None,
            metadata_vendor: None,
            add_models: Vec::new(),
            remove_models: Vec::new(),
        },
    )
    .await
    .expect("the address and key commit together");

    assert_eq!(outcome.events.len(), 2);
    for event in &outcome.events {
        assert!(!event.data.to_string().contains("sk-atomic"));
    }
    assert_eq!(
        space.plane.secrets.provider_key(provider).await.unwrap(),
        "sk-atomic"
    );
    assert_eq!(
        provider_of(&space, provider).base_url,
        "http://127.0.0.1:10/v1"
    );
}

#[tokio::test]
async fn a_paused_provider_and_a_model_key_edit_are_refused_separately() {
    let space = TestSpace::open().await;
    let admin = account(true);
    let (personal, _models) = add_personal_provider(&space, &admin).await;
    provider_edit(
        &space.context().providers_env(),
        &admin,
        Id::new(),
        "provider-edit:pause-before-models".to_owned(),
        ProviderEdit {
            api_key: None,
            provider: personal,
            name: None,
            enabled: Some(false),
            base_url: None,
            protocol: None,
            metadata_vendor: None,
            add_models: Vec::new(),
            remove_models: Vec::new(),
        },
    )
    .await
    .expect("the Personal Provider pauses");

    let error = error_of(
        provider_edit(
            &space.context().providers_env(),
            &admin,
            Id::new(),
            "provider-edit:paused-models".to_owned(),
            ProviderEdit {
                api_key: None,
                provider: personal,
                name: None,
                enabled: None,
                base_url: None,
                protocol: None,
                metadata_vendor: None,
                add_models: vec![ModelDeclaration {
                    name: "later".to_owned(),
                    overrides: ModelOverrides::default(),
                }],
                remove_models: Vec::new(),
            },
        )
        .await,
    );
    assert_eq!(error.code(), ErrorCode::InvalidArgument);

    let (active, _models) = add_personal_provider(&space, &admin).await;
    let error = error_of(
        provider_edit(
            &space.context().providers_env(),
            &admin,
            Id::new(),
            "provider-edit:model-and-key".to_owned(),
            ProviderEdit {
                api_key: Some("sk-together".to_owned()),
                provider: active,
                name: None,
                enabled: None,
                base_url: None,
                protocol: None,
                metadata_vendor: None,
                add_models: vec![ModelDeclaration {
                    name: "later".to_owned(),
                    overrides: ModelOverrides::default(),
                }],
                remove_models: Vec::new(),
            },
        )
        .await,
    );
    assert_eq!(error.code(), ErrorCode::InvalidArgument);
}

#[tokio::test]
async fn adding_a_tool_model_repairs_a_text_only_provider() {
    let space = TestSpace::open().await;
    let admin = account(true);
    let (personal, models) = add_personal_provider(&space, &admin).await;
    model_set(
        &space.context().providers_env(),
        &admin,
        Id::new(),
        "model-set:text-only-before-add".to_owned(),
        ModelSet {
            model: models[0],
            overrides: ModelOverrides {
                tools: Some(false),
                ..ModelOverrides::default()
            },
        },
    )
    .await
    .expect("the only Model becomes text only");

    let outcome = provider_edit(
        &space.context().providers_env(),
        &admin,
        Id::new(),
        "provider-edit:repair-tools".to_owned(),
        ProviderEdit {
            api_key: None,
            provider: personal,
            name: None,
            enabled: None,
            base_url: None,
            protocol: None,
            metadata_vendor: None,
            add_models: vec![ModelDeclaration {
                name: "tool".to_owned(),
                overrides: ModelOverrides::default(),
            }],
            remove_models: Vec::new(),
        },
    )
    .await
    .expect("a tool Model can repair the list");
    let models = outcome.result["models"].as_array().unwrap();
    assert!(
        models
            .iter()
            .any(|model| model["name"] == json!("tool") && model["tools"] == json!(true))
    );
}

#[tokio::test]
async fn a_whitespace_name_is_no_name_and_adds_no_update_event() {
    let space = TestSpace::open().await;
    let (admin, _member) = seed_accounts(&space).await;
    let outcome = provider_add(
        &space.context().providers_env(),
        &admin,
        Id::new(),
        "provider-add:blank-name".to_owned(),
        ProviderAdd {
            name: Some("   ".to_owned()),
            declarations: vec![ModelDeclaration {
                name: "fast".to_owned(),
                overrides: ModelOverrides::default(),
            }],
            metadata_vendor: None,
            protocol: ProviderProtocol::ChatCompletions,
            base_url: "http://127.0.0.1:9/v1".to_owned(),
            api_key: "sk-test".to_owned(),
            default_model: Some("fast".to_owned()),
            thinking: None,
            vendor: None,
            discover: false,
            selected_models: Vec::new(),
            enabled_models: Vec::new(),
            personal: false,
        },
    )
    .await
    .unwrap();
    let provider: Id = serde_json::from_value(outcome.result["provider"].clone()).unwrap();
    assert!(outcome.result["name"].is_null());
    assert!(provider_of(&space, provider).name.is_none());
    assert!(
        outcome
            .events
            .iter()
            .all(|event| event.kind != EventKind::ProviderUpdated),
        "a blank name is not an update"
    );
}

#[tokio::test]
async fn a_key_only_edit_records_a_key_replacement() {
    let space = TestSpace::open().await;
    let admin = account(true);
    let (provider, _models) = add_provider(
        &space,
        &admin,
        "provider-add:key-only",
        "http://127.0.0.1:9/v1",
        &["fast"],
    )
    .await;

    let outcome = provider_edit(
        &space.context().providers_env(),
        &admin,
        Id::new(),
        "provider-edit:key-only".to_owned(),
        ProviderEdit {
            api_key: Some("sk-key-only".to_owned()),
            provider,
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
    .expect("a key-only edit commits");

    assert_eq!(outcome.events.len(), 1);
    assert_eq!(outcome.events[0].kind, EventKind::ProviderKeyReplaced);
    assert!(!outcome.events[0].data.to_string().contains("sk-key-only"));
    assert_eq!(
        space.plane.secrets.provider_key(provider).await.unwrap(),
        "sk-key-only"
    );
}

#[tokio::test]
async fn a_model_edit_keeps_a_model_that_can_call_tools() {
    let space = TestSpace::open().await;
    let admin = account(true);
    let (personal, models) = add_personal_provider(&space, &admin).await;
    let text_only = models[0];
    provider_edit(
        &space.context().providers_env(),
        &admin,
        Id::new(),
        "provider-edit:add-tool".to_owned(),
        ProviderEdit {
            api_key: None,
            provider: personal,
            name: None,
            enabled: None,
            base_url: None,
            protocol: None,
            metadata_vendor: None,
            add_models: vec![ModelDeclaration {
                name: "tool".to_owned(),
                overrides: ModelOverrides::default(),
            }],
            remove_models: Vec::new(),
        },
    )
    .await
    .expect("the tool Model is added");
    model_set(
        &space.context().providers_env(),
        &admin,
        Id::new(),
        "model-set:text-only".to_owned(),
        ModelSet {
            model: text_only,
            overrides: ModelOverrides {
                tools: Some(false),
                ..ModelOverrides::default()
            },
        },
    )
    .await
    .expect("the non-default Model becomes text only");
    let error = error_of(
        provider_edit(
            &space.context().providers_env(),
            &admin,
            Id::new(),
            "provider-edit:remove-tool".to_owned(),
            ProviderEdit {
                api_key: None,
                provider: personal,
                name: None,
                enabled: None,
                base_url: None,
                protocol: None,
                metadata_vendor: None,
                add_models: Vec::new(),
                remove_models: vec!["tool".to_owned()],
            },
        )
        .await,
    );
    assert_eq!(error.code(), ErrorCode::InvalidArgument);
}

#[tokio::test]
async fn a_provider_test_reports_a_missing_v1_and_a_readable_listing() {
    use axum::http::header::AUTHORIZATION;
    use axum::routing::get;

    let app = axum::Router::new()
        .route(
            "/v1/models",
            get(|headers: axum::http::HeaderMap| async move {
                if headers
                    .get(AUTHORIZATION)
                    .and_then(|value| value.to_str().ok())
                    == Some("Bearer sk-test")
                {
                    (axum::http::StatusCode::OK, r#"{"data":[{"id":"model-a"}]}"#)
                } else {
                    (axum::http::StatusCode::UNAUTHORIZED, "missing key")
                }
            }),
        )
        .route(
            "/models",
            get(|| async { (axum::http::StatusCode::NOT_FOUND, "") }),
        );
    let (base, task) = provider_endpoint(app).await;
    let space = TestSpace::open().await;
    let (admin, _member) = seed_accounts(&space).await;

    let draft = crate::commands::provider_test(
        &space.context().providers_env(),
        &admin,
        neha::surface::ProviderTest {
            provider: None,
            vendor: None,
            base_url: Some(base.clone()),
            protocol: Some(ProviderProtocol::ChatCompletions),
            api_key: "sk-test".to_owned(),
            model: Some("model-a".to_owned()),
        },
    )
    .await
    .unwrap()
    .result;
    assert_eq!(draft["ok"], json!(false));
    assert_eq!(draft["status"], json!("missing_v1"));
    assert_eq!(draft["http_status"], json!(404));
    assert_eq!(draft["model_count"], json!(1));
    assert_eq!(draft["models"], json!(["model-a"]));
    assert_eq!(draft["model_found"], json!(true));
    assert_eq!(
        draft["suggested_base_url"],
        json!(format!("{base}/v1")),
        "the probe names the address that answered"
    );

    // The saved Provider reads its sealed key and answers with the listing.
    let (provider, _models) = add_provider(
        &space,
        &admin,
        "provider-add:test-endpoint",
        &format!("{base}/v1"),
        &["model-a"],
    )
    .await;
    let saved = crate::commands::provider_test(
        &space.context().providers_env(),
        &admin,
        neha::surface::ProviderTest {
            provider: Some(provider),
            vendor: None,
            base_url: None,
            protocol: None,
            api_key: String::new(),
            model: None,
        },
    )
    .await
    .unwrap()
    .result;
    assert_eq!(saved["ok"], json!(true), "{saved}");
    assert_eq!(saved["status"], json!("ok"));
    assert_eq!(saved["model_count"], json!(1));
    assert_eq!(saved["models"], json!(["model-a"]));

    // A refused key is a structured answer, not a command failure.
    let refused = crate::commands::provider_test(
        &space.context().providers_env(),
        &admin,
        neha::surface::ProviderTest {
            provider: None,
            vendor: None,
            base_url: Some(format!("{base}/v1")),
            protocol: Some(ProviderProtocol::ChatCompletions),
            api_key: "sk-bad".to_owned(),
            model: None,
        },
    )
    .await
    .unwrap()
    .result;
    assert_eq!(refused["ok"], json!(false));
    assert_eq!(refused["status"], json!("auth_failed"));
    assert_eq!(refused["http_status"], json!(401));
    task.abort();
}

#[tokio::test]
async fn a_provider_test_reports_an_unsupported_listing_as_connected() {
    use axum::routing::get;

    // A proxy with no `/models` endpoint at either level answers 404; that is
    // a reachable endpoint with an unreadable listing, not a dead address.
    let app = axum::Router::new()
        .route(
            "/models",
            get(|| async { (axum::http::StatusCode::NOT_FOUND, "") }),
        )
        .route(
            "/v1/models",
            get(|| async { (axum::http::StatusCode::NOT_FOUND, "") }),
        );
    let (base, task) = provider_endpoint(app).await;
    let space = TestSpace::open().await;
    let (admin, _member) = seed_accounts(&space).await;

    let result = crate::commands::provider_test(
        &space.context().providers_env(),
        &admin,
        neha::surface::ProviderTest {
            provider: None,
            vendor: None,
            base_url: Some(base.clone()),
            protocol: Some(ProviderProtocol::ChatCompletions),
            api_key: String::new(),
            model: None,
        },
    )
    .await
    .unwrap()
    .result;
    assert_eq!(result["status"], json!("unsupported_listing"));
    assert_eq!(
        result["ok"],
        json!(true),
        "an unreadable listing is a reachable endpoint, not a failed connection"
    );

    // A base that already ends in `/v1` has no sibling to try, so its 404 is
    // the same non-blocking unsupported listing.
    let at_v1 = crate::commands::provider_test(
        &space.context().providers_env(),
        &admin,
        neha::surface::ProviderTest {
            provider: None,
            vendor: None,
            base_url: Some(format!("{base}/v1")),
            protocol: Some(ProviderProtocol::ChatCompletions),
            api_key: String::new(),
            model: None,
        },
    )
    .await
    .unwrap()
    .result;
    assert_eq!(at_v1["status"], json!("unsupported_listing"));
    assert_eq!(at_v1["ok"], json!(true));
    assert_eq!(at_v1["http_status"], json!(404));
    task.abort();
}

#[tokio::test]
async fn a_provider_edit_adds_and_removes_models_in_one_write() {
    let space = TestSpace::open().await;
    let (admin, _member) = seed_accounts(&space).await;
    let (provider, models) = add_provider(
        &space,
        &admin,
        "provider-add:incremental",
        "http://127.0.0.1:9/v1",
        &["fast", "slow"],
    )
    .await;
    let kept_before = model_of(&space, models[0]);

    let outcome = provider_edit(
        &space.context().providers_env(),
        &admin,
        Id::new(),
        "provider-edit:incremental".to_owned(),
        ProviderEdit {
            api_key: None,
            provider,
            name: None,
            enabled: None,
            base_url: None,
            protocol: None,
            metadata_vendor: None,
            add_models: vec![ModelDeclaration {
                name: "fresh".to_owned(),
                overrides: ModelOverrides::default(),
            }],
            remove_models: vec!["slow".to_owned()],
        },
    )
    .await
    .unwrap();
    assert_eq!(
        outcome.events.len(),
        1,
        "a Model change records one models update, not one event per Model"
    );
    assert_eq!(outcome.events[0].kind, EventKind::ProviderModelsUpdated);
    let names: Vec<&str> = outcome.result["models"]
        .as_array()
        .unwrap()
        .iter()
        .map(|model| model["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, vec!["fast", "fresh"]);
    // The kept Model keeps its identity and overrides.
    let kept_after = model_of(&space, models[0]);
    assert_eq!(kept_after.id, kept_before.id);
    assert_eq!(kept_after.overrides, kept_before.overrides);
    assert!(
        replay(&space)
            .await
            .models
            .values()
            .all(|model| model.name != "slow"),
        "the removal replays"
    );
}

#[tokio::test]
async fn a_bulk_pause_keeps_the_default_model_enabled() {
    let space = TestSpace::open().await;
    let (admin, _member) = seed_accounts(&space).await;
    let (provider, models) = add_provider(
        &space,
        &admin,
        "provider-add:bulk",
        "http://127.0.0.1:9/v1",
        &["fast", "slow", "third"],
    )
    .await;
    let default = models[0];

    let outcome = crate::commands::model_set_enabled(
        &space.context().providers_env(),
        &admin,
        Id::new(),
        "model-set-enabled:pause".to_owned(),
        neha::surface::ModelSetEnabled {
            provider,
            models: models.clone(),
            enabled: false,
        },
    )
    .await
    .unwrap();
    assert_eq!(outcome.events.len(), 1);
    assert_eq!(outcome.events[0].kind, EventKind::ProviderModelsUpdated);
    assert_eq!(outcome.result["skipped_default"], json!([default]));
    assert_eq!(
        outcome.result["updated"],
        json!(2),
        "only the two non-default Models changed"
    );
    assert_eq!(
        model_of(&space, default)
            .overrides
            .and_then(|overrides| overrides.enabled),
        None,
        "the Space default Model stays enabled"
    );
    assert_eq!(
        model_of(&space, models[1])
            .overrides
            .and_then(|overrides| overrides.enabled),
        Some(false)
    );

    // Enabling the batch clears the pause overrides again; the default Model
    // was never paused, so only the other two count as changed.
    let enabled = crate::commands::model_set_enabled(
        &space.context().providers_env(),
        &admin,
        Id::new(),
        "model-set-enabled:enable".to_owned(),
        neha::surface::ModelSetEnabled {
            provider,
            models: models.clone(),
            enabled: true,
        },
    )
    .await
    .unwrap();
    assert_eq!(enabled.result["updated"], json!(2));
    assert_eq!(
        model_of(&space, models[1])
            .overrides
            .and_then(|overrides| overrides.enabled),
        None
    );
}

#[tokio::test]
async fn a_new_provider_records_the_name_the_connection_states() {
    let space = TestSpace::open().await;
    let (admin, _member) = seed_accounts(&space).await;
    let outcome = provider_add(
        &space.context().providers_env(),
        &admin,
        Id::new(),
        "provider-add:named-provider".to_owned(),
        ProviderAdd {
            name: Some("  Atlas  ".to_owned()),
            declarations: vec![ModelDeclaration {
                name: "fast".to_owned(),
                overrides: ModelOverrides::default(),
            }],
            metadata_vendor: None,
            protocol: ProviderProtocol::ChatCompletions,
            base_url: "http://127.0.0.1:9/v1".to_owned(),
            api_key: "sk-test".to_owned(),
            default_model: Some("fast".to_owned()),
            thinking: None,
            vendor: None,
            discover: false,
            selected_models: Vec::new(),
            enabled_models: Vec::new(),
            personal: false,
        },
    )
    .await
    .unwrap();
    let provider: Id = serde_json::from_value(outcome.result["provider"].clone()).unwrap();
    assert_eq!(outcome.result["name"], json!("Atlas"));
    assert_eq!(
        provider_of(&space, provider).name.as_deref(),
        Some("Atlas"),
        "the recorded Provider keeps the trimmed name"
    );
    // The add keeps its published shape; the name travels on the update that
    // every reader already decodes.
    let recorded: Vec<_> = outcome
        .events
        .iter()
        .filter(|event| {
            matches!(
                event.kind,
                EventKind::ProviderAdded | EventKind::ProviderUpdated
            )
        })
        .collect();
    assert_eq!(recorded.len(), 2);
    assert_eq!(recorded[0].kind, EventKind::ProviderAdded);
    assert!(
        recorded[0].data.get("name").is_none(),
        "ProviderAdded keeps its recorded shape"
    );
    assert_eq!(recorded[1].kind, EventKind::ProviderUpdated);
    assert_eq!(
        recorded[1].data,
        json!({"provider": provider, "name": "Atlas"})
    );
    assert_eq!(
        replay(&space)
            .await
            .providers
            .get(&provider)
            .and_then(|view| view.name.as_deref()),
        Some("Atlas"),
        "a replay applies the add and its update"
    );

    // An unnamed connection writes the add alone.
    let unnamed = provider_add(
        &space.context().providers_env(),
        &admin,
        Id::new(),
        "provider-add:unnamed-provider".to_owned(),
        ProviderAdd {
            name: None,
            declarations: vec![ModelDeclaration {
                name: "fast".to_owned(),
                overrides: ModelOverrides::default(),
            }],
            metadata_vendor: None,
            protocol: ProviderProtocol::ChatCompletions,
            base_url: "http://127.0.0.1:9/v2".to_owned(),
            api_key: "sk-test".to_owned(),
            default_model: None,
            thinking: None,
            vendor: None,
            discover: false,
            selected_models: Vec::new(),
            enabled_models: Vec::new(),
            personal: false,
        },
    )
    .await
    .unwrap();
    let unnamed_events: Vec<_> = unnamed
        .events
        .iter()
        .filter(|event| {
            matches!(
                event.kind,
                EventKind::ProviderAdded | EventKind::ProviderUpdated
            )
        })
        .collect();
    assert_eq!(unnamed_events.len(), 1);
    assert_eq!(unnamed_events[0].kind, EventKind::ProviderAdded);
}

#[tokio::test]
async fn a_named_refresh_says_it_read_local_metadata() {
    let space = TestSpace::open().await;
    let (admin, _member) = seed_accounts(&space).await;
    let (provider, _models) = add_provider(
        &space,
        &admin,
        "provider-add:named-refresh",
        "http://127.0.0.1:9/v1",
        &["fast"],
    )
    .await;

    let refreshed = provider_refresh(
        &space.context().providers_env(),
        &admin,
        Id::new(),
        "provider-refresh:named".to_owned(),
        provider,
    )
    .await
    .unwrap();
    assert_eq!(
        refreshed.result["refreshed_from"],
        json!("named"),
        "a local refresh never claims the endpoint answered"
    );
}

#[tokio::test]
async fn custom_metadata_reference_finds_an_unlisted_vision_model_and_keeps_overrides() {
    let space = TestSpace::open().await;
    space.plane.catalog.use_full_seed_for_test();
    let (admin, _member) = seed_accounts(&space).await;
    let add = |overrides: ModelOverrides| ProviderAdd {
        name: None,
        declarations: vec![ModelDeclaration {
            name: "deepseek-v4.1-flash".to_owned(),
            overrides,
        }],
        metadata_vendor: Some("deepseek".to_owned()),
        protocol: ProviderProtocol::ChatCompletions,
        base_url: "http://127.0.0.1:9/v1".to_owned(),
        api_key: "sk-test".to_owned(),
        default_model: Some("deepseek-v4.1-flash".to_owned()),
        thinking: None,
        vendor: None,
        discover: false,
        selected_models: Vec::new(),
        enabled_models: Vec::new(),
        personal: false,
    };

    let outcome = provider_add(
        &space.context().providers_env(),
        &admin,
        Id::new(),
        "provider-add:deepseek-vision-reference".to_owned(),
        add(ModelOverrides::default()),
    )
    .await
    .expect("the declared Model resolves through the catalog reference");
    let model = &outcome.result["models"][0];
    assert_eq!(model["reads_images"], json!(true));
    assert_eq!(model["tools"], json!(true));
    assert_eq!(model["context_limit"], json!(1_000_000));
    assert_eq!(model["max_output"], json!(384_000));
    assert_eq!(model["field_sources"]["reads_images"], json!("catalog"));

    let explicit = provider_add(
        &space.context().providers_env(),
        &admin,
        Id::new(),
        "provider-add:deepseek-vision-override".to_owned(),
        add(ModelOverrides {
            reads_images: Some(false),
            ..ModelOverrides::default()
        }),
    )
    .await
    .expect("an explicit override still resolves");
    assert_eq!(
        explicit.result["models"][0]["reads_images"],
        json!(false),
        "a manual reads_images choice is never replaced by catalog metadata"
    );
}

#[tokio::test]
async fn a_replayed_refresh_keeps_the_source_it_recorded() {
    let space = TestSpace::open().await;
    let (admin, _member) = seed_accounts(&space).await;
    let (provider, _models) = add_provider(
        &space,
        &admin,
        "provider-add:replayed-refresh",
        "http://127.0.0.1:9/v1",
        &["fast"],
    )
    .await;
    let command_id = Id::new();
    let fingerprint = "provider-refresh:replayed".to_owned();
    let first = provider_refresh(
        &space.context().providers_env(),
        &admin,
        command_id,
        fingerprint.clone(),
        provider,
    )
    .await
    .unwrap();
    assert_eq!(first.result["refreshed_from"], json!("named"));

    // A delivery that finished while this one ran replays the recorded answer;
    // the source is part of that answer, not a field added after recording.
    let replayed = provider_refresh(
        &space.context().providers_env(),
        &admin,
        command_id,
        fingerprint,
        provider,
    )
    .await
    .unwrap();
    assert_eq!(
        replayed.result, first.result,
        "a replayed refresh confirms the recorded source"
    );
    let answer: ProviderRefreshResult =
        serde_json::from_value(replayed.result).expect("the replayed answer reads as its type");
    assert_eq!(answer.refreshed_from.as_deref(), Some("named"));
}

#[tokio::test]
async fn a_provider_edit_keeps_the_default_and_at_least_one_model() {
    let space = TestSpace::open().await;
    let (admin, _member) = seed_accounts(&space).await;
    let (provider, models) = add_provider(
        &space,
        &admin,
        "provider-add:guards",
        "http://127.0.0.1:9/v1",
        &["fast", "slow"],
    )
    .await;
    async fn remove(
        space: &TestSpace,
        admin: &Account,
        provider: Id,
        names: &[&str],
    ) -> Result<crate::commands::Outcome, ApiError> {
        provider_edit(
            &space.context().providers_env(),
            admin,
            Id::new(),
            "provider-edit:guards".to_owned(),
            ProviderEdit {
                api_key: None,
                provider,
                name: None,
                enabled: None,
                base_url: None,
                protocol: None,
                metadata_vendor: None,
                add_models: Vec::new(),
                remove_models: names.iter().map(|name| (*name).to_owned()).collect(),
            },
        )
        .await
    }

    let error = error_of(remove(&space, &admin, provider, &["fast"]).await);
    assert_eq!(error.code(), ErrorCode::InvalidArgument);
    assert_eq!(
        space
            .state
            .read()
            .unwrap()
            .models
            .values()
            .filter(|model| model.provider == provider)
            .count(),
        2,
        "a refused removal records nothing"
    );

    let (second, _second_models) = add_provider(
        &space,
        &admin,
        "provider-add:guards-second",
        "http://127.0.0.1:9/v2",
        &["one", "two"],
    )
    .await;
    assert_ne!(second, provider);
    let error = error_of(remove(&space, &admin, second, &["one", "two"]).await);
    assert_eq!(error.code(), ErrorCode::InvalidArgument);
    assert!(
        models
            .iter()
            .all(|model| space.state.read().unwrap().models.contains_key(model))
    );
}

#[tokio::test]
async fn a_provider_test_checks_saved_provider_permissions() {
    let space = TestSpace::open().await;
    let (admin, member) = seed_accounts(&space).await;
    let (space_provider, _models) = add_provider(
        &space,
        &admin,
        "provider-add:test-permission",
        "http://127.0.0.1:9/v1",
        &["fast"],
    )
    .await;
    let saved = |provider: Id| neha::surface::ProviderTest {
        provider: Some(provider),
        vendor: None,
        base_url: None,
        protocol: None,
        api_key: String::new(),
        model: None,
    };

    // A Member cannot probe a Space Provider.
    let error = error_of(
        crate::commands::provider_test(
            &space.context().providers_env(),
            &member,
            saved(space_provider),
        )
        .await,
    );
    assert_eq!(error.code(), ErrorCode::Forbidden);

    // A Personal Provider belongs to its owner alone; the probe returns a
    // structured answer instead of failing on the unreachable endpoint.
    let (personal, _personal_models) = add_personal_provider(&space, &member).await;
    let answer =
        crate::commands::provider_test(&space.context().providers_env(), &member, saved(personal))
            .await
            .expect("the owner may test a Personal Provider")
            .result;
    assert_eq!(answer["ok"], json!(false));
    assert_eq!(answer["status"], json!("unreachable"));

    // Another User cannot learn that the Provider exists.
    let error = error_of(
        crate::commands::provider_test(&space.context().providers_env(), &admin, saved(personal))
            .await,
    );
    assert_eq!(error.code(), ErrorCode::NotFound);

    // While Personal Providers are disabled, even the owner cannot test one.
    super::super::accounts::space_update(
        &space.context().accounts_env(),
        &admin,
        Id::new(),
        "space-update:no-personal-providers".to_owned(),
        Some(false),
        Some(false),
        Some(false),
    )
    .await
    .unwrap();
    let error = error_of(
        crate::commands::provider_test(&space.context().providers_env(), &member, saved(personal))
            .await,
    );
    assert_eq!(error.code(), ErrorCode::Forbidden);
}

/// A Deployment directory that always answers with one fixed catalog.
struct FixedDeploymentCatalog(DeploymentModelCatalog);

impl crate::server::DelegatedModels for FixedDeploymentCatalog {
    fn catalog(
        &self,
        _space_id: Id,
        _subject: Option<String>,
    ) -> crate::server::BoxFuture<'_, Result<DeploymentModelCatalog, String>> {
        let catalog = self.0.clone();
        Box::pin(async move { Ok(catalog) })
    }

    fn resolve_runtime(
        &self,
        _space_id: Id,
        _model_id: Id,
    ) -> crate::server::BoxFuture<'_, Result<Option<crate::server::DeploymentModelRuntime>, String>>
    {
        Box::pin(async { Ok(None) })
    }

    fn account_credit(
        &self,
        _space_id: Id,
        _subject: Option<String>,
    ) -> crate::server::BoxFuture<'_, Result<Option<neha::surface::AccountCreditSummary>, String>>
    {
        Box::pin(async { Ok(None) })
    }

    fn record_debit(
        &self,
        _debit: crate::server::DeploymentUsageDebit,
    ) -> crate::server::BoxFuture<'_, Result<(), String>> {
        Box::pin(async { Ok(()) })
    }
}

#[tokio::test]
async fn a_deployment_model_default_receipt_names_the_acting_admin() {
    let space = TestSpace::open().await;
    let (admin, _member) = seed_accounts(&space).await;
    let (_provider, models) = add_provider(
        &space,
        &admin,
        "provider-add:deployment-default-receipt",
        "http://127.0.0.1:9/v1",
        &["fast"],
    )
    .await;
    let deployment_model = Id::new();
    let mut view = model_of(&space, models[0]);
    view.id = deployment_model;
    view.provider = Id::new();
    view.scope = neha::usage::ProviderScope::Deployment;
    view.is_default = false;
    view.overrides = None;
    let catalog = DeploymentModelCatalog {
        providers: Vec::new(),
        models: vec![view],
        default_model_id: Some(deployment_model),
        funded: true,
        ever_funded: true,
        web_search: Default::default(),
    };
    let delegated: std::sync::Arc<dyn crate::server::DelegatedModels> =
        std::sync::Arc::new(FixedDeploymentCatalog(catalog));
    let context = space.context_builder().models(Some(&delegated)).build();
    let context = context.providers_env();
    let command = Id::new();

    model_default(
        &context,
        &admin,
        command,
        "model-default:deployment-receipt".to_owned(),
        deployment_model,
    )
    .await
    .unwrap();

    assert_eq!(
        space
            .plane
            .store
            .usage()
            .quota_policy()
            .await
            .unwrap()
            .default_deployment_model,
        Some(deployment_model)
    );
    assert_eq!(
        space
            .plane
            .store
            .command(command)
            .await
            .unwrap()
            .unwrap()
            .actor_id,
        Some(admin.id)
    );
}

#[tokio::test]
async fn a_bulk_pause_may_pause_a_local_default_the_deployment_default_overrides() {
    let space = TestSpace::open().await;
    let (admin, _member) = seed_accounts(&space).await;
    let (provider, models) = add_provider(
        &space,
        &admin,
        "provider-add:deployment-overrides-local-default",
        "http://127.0.0.1:9/v1",
        &["fast", "slow"],
    )
    .await;
    let local_default = models[0];
    assert!(model_of(&space, local_default).is_default);

    // The Deployment publishes its own default and this Space chose it. The
    // local Model keeps its recorded default flag, but it is no longer the
    // effective default, so pausing it cannot move the Space's default.
    let recommended = Id::new();
    let mut recommended_model = model_of(&space, local_default);
    recommended_model.id = recommended;
    recommended_model.provider = Id::new();
    recommended_model.scope = neha::usage::ProviderScope::Deployment;
    recommended_model.is_default = false;
    recommended_model.overrides = None;
    let catalog = DeploymentModelCatalog {
        providers: Vec::new(),
        models: vec![recommended_model],
        default_model_id: Some(recommended),
        funded: true,
        ever_funded: true,

        web_search: Default::default(),
    };
    space
        .plane
        .store
        .usage()
        .set_quota_policy(StoredQuotaPolicy {
            default_monthly_limit_micro_usd: None,
            default_deployment_model: Some(recommended),
            updated_at: 1,
            updated_by: Some(admin.id),
        })
        .await
        .unwrap();
    let delegated: std::sync::Arc<dyn crate::server::DelegatedModels> =
        std::sync::Arc::new(FixedDeploymentCatalog(catalog));
    let context = space.context_builder().models(Some(&delegated)).build();
    let context = context.providers_env();

    let outcome = model_set_enabled(
        &context,
        &admin,
        Id::new(),
        "model-set-enabled:deployment-overrides-local-default".to_owned(),
        ModelSetEnabled {
            provider,
            models: vec![local_default],
            enabled: false,
        },
    )
    .await
    .unwrap();

    // An implementation that consulted only the local `is_default` flag would
    // skip the pause and report no update.
    assert_eq!(outcome.result["skipped_default"], json!([]));
    assert_eq!(outcome.result["updated"], json!(1));
    assert_eq!(
        model_of(&space, local_default)
            .overrides
            .and_then(|overrides| overrides.enabled),
        Some(false),
        "the shadowed local default may pause"
    );
}

#[tokio::test]
async fn model_list_marks_speech_models_and_keeps_them_out_of_the_chat_default() {
    let space = TestSpace::open().await;
    let (admin, _member) = seed_accounts(&space).await;
    // A chattable Model is declared first, so it is the Provider's default;
    // the speech Models follow with names the one classifier knows.
    let (provider, models) = add_provider(
        &space,
        &admin,
        "provider-add:speech",
        "http://127.0.0.1:9/v1",
        &["chat-model", "whisper-1", "tts-1"],
    )
    .await;
    let (chat, transcribe, synthesize) = (models[0], models[1], models[2]);

    let listed = model_list(&space.context().providers_env(), &admin)
        .await
        .unwrap()
        .result;
    let speech_of = |model: Id| {
        listed
            .as_array()
            .unwrap()
            .iter()
            .find(|entry| entry["id"] == json!(model))
            .and_then(|entry| entry.get("speech").cloned())
            .unwrap_or(Value::Null)
    };
    assert_eq!(speech_of(transcribe), json!("transcribe"));
    assert_eq!(speech_of(synthesize), json!("synthesize"));
    assert_eq!(
        speech_of(chat),
        Value::Null,
        "a conversational Model carries no speech role"
    );

    // The speech Models stay listed — an Admin can still pause or remove one —
    // but the Space's default is the conversational Model, because only a
    // Model that calls tools may hold that role.
    assert!(
        model_of(&space, chat).is_default,
        "the declared default is the conversational Model"
    );
    for speech in [transcribe, synthesize] {
        let view = model_of(&space, speech);
        assert!(!view.tools, "a speech Model cannot call tools");
        assert!(!view.is_default, "a speech Model is never the default");
    }

    // A replay derives the same role, so the field never depends on which
    // path built the view.
    let replayed = replay(&space).await;
    assert_eq!(
        replayed.models[&transcribe].speech,
        Some(neha::model::SpeechRole::Transcribe)
    );
    assert_eq!(
        replayed.models[&synthesize].speech,
        Some(neha::model::SpeechRole::Synthesize)
    );
    assert_eq!(replayed.models[&chat].speech, None);
    assert!(
        replayed.providers[&provider].id == provider,
        "the replay keeps the Provider the Models belong to"
    );
}

#[tokio::test]
async fn speech_only_provider_connects_refreshes_and_edits_without_a_default_or_tools() {
    let space = TestSpace::open().await;
    let (admin, _member) = seed_accounts(&space).await;
    let speech_declaration = |name: &str| ModelDeclaration {
        name: name.to_owned(),
        overrides: ModelOverrides {
            speech: Some(SpeechRole::Transcribe),
            ..ModelOverrides::default()
        },
    };
    let add = |declarations: Vec<ModelDeclaration>, default_model: Option<String>| ProviderAdd {
        name: None,
        declarations,
        metadata_vendor: None,
        protocol: ProviderProtocol::ChatCompletions,
        base_url: "http://127.0.0.1:12/v1".to_owned(),
        api_key: "sk-speech-only".to_owned(),
        default_model,
        thinking: None,
        vendor: None,
        discover: false,
        selected_models: Vec::new(),
        enabled_models: Vec::new(),
        personal: false,
    };

    // A speech Model can never be named the default, even when it is the only
    // Model the Provider declares.
    let refused = provider_add(
        &space.context().providers_env(),
        &admin,
        Id::new(),
        "provider-add:speech-default".to_owned(),
        add(
            vec![speech_declaration("custom-voice")],
            Some("custom-voice".to_owned()),
        ),
    )
    .await;
    let error = error_of(refused);
    assert_eq!(error.code(), ErrorCode::InvalidArgument);
    assert!(error.message().contains("speech"), "{error:?}");
    assert!(space.plane.state.read().unwrap().providers.is_empty());

    // Without a chat Model the Provider connects with no default and no tool
    // capability, and the explicit speech role is persisted.
    let outcome = provider_add(
        &space.context().providers_env(),
        &admin,
        Id::new(),
        "provider-add:speech-only".to_owned(),
        add(vec![speech_declaration("custom-voice")], None),
    )
    .await
    .unwrap();
    assert_eq!(outcome.result["default_model"], Value::Null);
    let provider: Id = serde_json::from_value(outcome.result["provider"].clone()).unwrap();
    let model: Id = serde_json::from_value(outcome.result["models"][0]["id"].clone()).unwrap();
    assert_eq!(outcome.result["models"][0]["tools"], json!(false));
    assert_eq!(
        outcome.result["models"][0]["field_sources"]["speech"]["source"],
        json!("custom")
    );
    let view = model_of(&space, model);
    assert_eq!(view.speech, Some(SpeechRole::Transcribe));
    assert!(!view.tools);
    assert!(!view.is_default);
    let replayed = replay(&space).await;
    assert_eq!(replayed.models[&model].speech, Some(SpeechRole::Transcribe));
    assert_eq!(
        replayed.models[&model]
            .field_sources
            .as_ref()
            .and_then(|sources| sources.speech.as_ref())
            .map(|speech| speech.source.as_str()),
        Some("custom")
    );

    // A named refresh keeps the speech-only Provider without a default.
    let refreshed = provider_refresh(
        &space.context().providers_env(),
        &admin,
        Id::new(),
        "provider-refresh:speech-only".to_owned(),
        provider,
    )
    .await
    .unwrap();
    assert_eq!(refreshed.result["default_model"], Value::Null);
    assert_eq!(model_of(&space, model).speech, Some(SpeechRole::Transcribe));

    // Another speech Model may be added without a tools Model.
    provider_edit(
        &space.context().providers_env(),
        &admin,
        Id::new(),
        "provider-edit:speech-add".to_owned(),
        ProviderEdit {
            provider,
            name: None,
            enabled: None,
            base_url: None,
            protocol: None,
            metadata_vendor: None,
            api_key: None,
            add_models: vec![speech_declaration("second-voice")],
            remove_models: Vec::new(),
        },
    )
    .await
    .unwrap();

    // A mixed Provider still needs at least one tools Model.
    let refused = provider_edit(
        &space.context().providers_env(),
        &admin,
        Id::new(),
        "provider-edit:mixed-no-tools".to_owned(),
        ProviderEdit {
            provider,
            name: None,
            enabled: None,
            base_url: None,
            protocol: None,
            metadata_vendor: None,
            api_key: None,
            add_models: vec![ModelDeclaration {
                name: "chat-without-tools".to_owned(),
                overrides: ModelOverrides {
                    tools: Some(false),
                    ..ModelOverrides::default()
                },
            }],
            remove_models: Vec::new(),
        },
    )
    .await;
    let error = error_of(refused);
    assert_eq!(error.code(), ErrorCode::InvalidArgument);

    // Removing one speech Model leaves the speech-only Provider valid.
    provider_edit(
        &space.context().providers_env(),
        &admin,
        Id::new(),
        "provider-edit:speech-remove".to_owned(),
        ProviderEdit {
            provider,
            name: None,
            enabled: None,
            base_url: None,
            protocol: None,
            metadata_vendor: None,
            api_key: None,
            add_models: Vec::new(),
            remove_models: vec!["custom-voice".to_owned()],
        },
    )
    .await
    .unwrap();
    assert!(
        space
            .plane
            .state
            .read()
            .unwrap()
            .models
            .values()
            .any(|model| model.name == "second-voice")
    );

    // Adding a tools Model makes the Provider mixed and still succeeds.
    provider_edit(
        &space.context().providers_env(),
        &admin,
        Id::new(),
        "provider-edit:mixed-with-tools".to_owned(),
        ProviderEdit {
            provider,
            name: None,
            enabled: None,
            base_url: None,
            protocol: None,
            metadata_vendor: None,
            api_key: None,
            add_models: vec![ModelDeclaration {
                name: "chat-with-tools".to_owned(),
                overrides: ModelOverrides {
                    tools: Some(true),
                    ..ModelOverrides::default()
                },
            }],
            remove_models: Vec::new(),
        },
    )
    .await
    .unwrap();
    assert!(
        space
            .plane
            .state
            .read()
            .unwrap()
            .models
            .values()
            .filter(|model| model.provider == provider)
            .all(|model| !model.is_default),
        "adding a tools Model does not silently move the Space default"
    );
}

#[tokio::test]
async fn speech_override_edits_reset_and_default_refusal() {
    let space = TestSpace::open().await;
    let (admin, _member) = seed_accounts(&space).await;
    let (provider, models) = add_provider(
        &space,
        &admin,
        "provider-add:speech-edit",
        "http://127.0.0.1:13/v1",
        &["chat-model", "custom-voice"],
    )
    .await;
    let (chat, custom) = (models[0], models[1]);
    assert!(model_of(&space, chat).is_default);

    // A non-name Model becomes a speech Model through its explicit override;
    // the Provider keeps its chat default.
    model_set(
        &space.context().providers_env(),
        &admin,
        Id::new(),
        "model-set:custom-speech".to_owned(),
        ModelSet {
            model: custom,
            overrides: ModelOverrides {
                speech: Some(SpeechRole::Transcribe),
                ..ModelOverrides::default()
            },
        },
    )
    .await
    .unwrap();
    let view = model_of(&space, custom);
    assert_eq!(view.speech, Some(SpeechRole::Transcribe));
    assert!(!view.tools, "a speech Model defaults tools off");
    assert_eq!(
        view.field_sources
            .as_ref()
            .and_then(|sources| sources.speech.as_ref())
            .map(|speech| (speech.role, speech.source.as_str())),
        Some((Some(SpeechRole::Transcribe), "custom"))
    );
    assert_eq!(model_of(&space, chat).speech, None);
    assert!(model_of(&space, chat).is_default);
    assert_eq!(
        replay(&space).await.models[&custom].speech,
        Some(SpeechRole::Transcribe)
    );

    // tools=true and an explicit speech role are refused together.
    let refused = model_set(
        &space.context().providers_env(),
        &admin,
        Id::new(),
        "model-set:speech-tools-conflict".to_owned(),
        ModelSet {
            model: custom,
            overrides: ModelOverrides {
                speech: Some(SpeechRole::Transcribe),
                tools: Some(true),
                ..ModelOverrides::default()
            },
        },
    )
    .await;
    let error = error_of(refused);
    assert_eq!(error.code(), ErrorCode::InvalidArgument);
    assert!(error.message().contains("speech"), "{error:?}");

    // The default Model cannot be made a speech Model.
    let refused = model_set(
        &space.context().providers_env(),
        &admin,
        Id::new(),
        "model-set:default-speech".to_owned(),
        ModelSet {
            model: chat,
            overrides: ModelOverrides {
                speech: Some(SpeechRole::Transcribe),
                ..ModelOverrides::default()
            },
        },
    )
    .await;
    let error = error_of(refused);
    assert_eq!(error.code(), ErrorCode::InvalidArgument);
    assert!(error.message().contains("default"), "{error:?}");
    assert_eq!(model_of(&space, chat).speech, None);
    assert!(model_of(&space, chat).is_default);

    // A speech Model cannot be selected as the Space default.
    let refused = model_default(
        &space.context().providers_env(),
        &admin,
        Id::new(),
        "model-default:speech".to_owned(),
        custom,
    )
    .await;
    let error = error_of(refused);
    assert_eq!(error.code(), ErrorCode::InvalidArgument);
    assert!(error.message().contains("speech"), "{error:?}");
    assert!(model_of(&space, chat).is_default);

    // Resetting Speech restores the non-name Model's inherited chat role and
    // tools capability, and replay agrees.
    model_reset(
        &space.context().providers_env(),
        &admin,
        Id::new(),
        "model-reset:speech".to_owned(),
        custom,
        vec![ModelOverrideField::Speech],
    )
    .await
    .unwrap();
    let view = model_of(&space, custom);
    assert_eq!(view.speech, None);
    assert!(view.tools);
    assert_eq!(
        view.overrides
            .as_ref()
            .and_then(|overrides| overrides.speech),
        None
    );
    let replayed = replay(&space).await;
    assert_eq!(replayed.models[&custom].speech, None);
    assert!(replayed.models[&custom].tools);
    assert_eq!(replayed.providers[&provider].id, provider);
}

#[tokio::test]
async fn protocol_change_recomputes_speech_roles_and_gates_explicit_ones() {
    let space = TestSpace::open().await;
    let (admin, _member) = seed_accounts(&space).await;
    let (provider, model) = {
        let outcome = provider_add(
            &space.context().providers_env(),
            &admin,
            Id::new(),
            "provider-add:protocol-speech-name".to_owned(),
            ProviderAdd {
                name: None,
                declarations: vec![ModelDeclaration {
                    name: "whisper-1".to_owned(),
                    overrides: ModelOverrides::default(),
                }],
                metadata_vendor: None,
                protocol: ProviderProtocol::ChatCompletions,
                base_url: "http://127.0.0.1:14/v1".to_owned(),
                api_key: "sk-protocol".to_owned(),
                default_model: None,
                thinking: None,
                vendor: None,
                discover: false,
                selected_models: Vec::new(),
                enabled_models: Vec::new(),
                personal: false,
            },
        )
        .await
        .unwrap();
        (
            serde_json::from_value(outcome.result["provider"].clone()).unwrap(),
            serde_json::from_value(outcome.result["models"][0]["id"].clone()).unwrap(),
        )
    };
    assert_eq!(model_of(&space, model).speech, Some(SpeechRole::Transcribe));

    // A name-derived role disappears on a protocol without speech endpoints
    // and returns when the protocol serves speech again.
    provider_edit(
        &space.context().providers_env(),
        &admin,
        Id::new(),
        "provider-edit:protocol-anthropic".to_owned(),
        ProviderEdit {
            provider,
            name: None,
            enabled: None,
            base_url: None,
            protocol: Some(ProviderProtocol::AnthropicMessages),
            metadata_vendor: None,
            api_key: None,
            add_models: Vec::new(),
            remove_models: Vec::new(),
        },
    )
    .await
    .unwrap();
    assert_eq!(model_of(&space, model).speech, None);
    assert_eq!(replay(&space).await.models[&model].speech, None);
    provider_edit(
        &space.context().providers_env(),
        &admin,
        Id::new(),
        "provider-edit:protocol-openai".to_owned(),
        ProviderEdit {
            provider,
            name: None,
            enabled: None,
            base_url: None,
            protocol: Some(ProviderProtocol::OpenAiResponses),
            metadata_vendor: None,
            api_key: None,
            add_models: Vec::new(),
            remove_models: Vec::new(),
        },
    )
    .await
    .unwrap();
    assert_eq!(model_of(&space, model).speech, Some(SpeechRole::Transcribe));
    assert_eq!(
        replay(&space).await.models[&model].speech,
        Some(SpeechRole::Transcribe)
    );

    // An explicit custom speech role is refused when the protocol can no
    // longer serve speech, and the Provider keeps its previous protocol.
    let outcome = provider_add(
        &space.context().providers_env(),
        &admin,
        Id::new(),
        "provider-add:protocol-speech-custom".to_owned(),
        ProviderAdd {
            name: None,
            declarations: vec![ModelDeclaration {
                name: "custom-voice".to_owned(),
                overrides: ModelOverrides {
                    speech: Some(SpeechRole::Synthesize),
                    ..ModelOverrides::default()
                },
            }],
            metadata_vendor: None,
            protocol: ProviderProtocol::ChatCompletions,
            base_url: "http://127.0.0.1:15/v1".to_owned(),
            api_key: "sk-protocol".to_owned(),
            default_model: None,
            thinking: None,
            vendor: None,
            discover: false,
            selected_models: Vec::new(),
            enabled_models: Vec::new(),
            personal: false,
        },
    )
    .await
    .unwrap();
    let custom_provider: Id = serde_json::from_value(outcome.result["provider"].clone()).unwrap();
    let refused = provider_edit(
        &space.context().providers_env(),
        &admin,
        Id::new(),
        "provider-edit:protocol-custom-anthropic".to_owned(),
        ProviderEdit {
            provider: custom_provider,
            name: None,
            enabled: None,
            base_url: None,
            protocol: Some(ProviderProtocol::AnthropicMessages),
            metadata_vendor: None,
            api_key: None,
            add_models: Vec::new(),
            remove_models: Vec::new(),
        },
    )
    .await;
    let error = error_of(refused);
    assert_eq!(error.code(), ErrorCode::InvalidArgument);
    assert_eq!(
        provider_of(&space, custom_provider).protocol,
        "chat_completions"
    );
}

/// Records a pre-speech-metadata Provider whose name-derived speech Model
/// still carries `overrides.tools=true` and holds the Space default.
async fn record_old_whisper_provider(
    space: &TestSpace,
    admin: &Account,
    provider: Id,
    model: Id,
    fingerprint: &str,
    source: Option<Value>,
) {
    let mut model_json = json!({
        "id": model,
        "name": "whisper-old",
        "context_limit": 16_000,
        "max_output": 2_000,
        "reads_images": false,
        "thinks": false,
        "tools": true,
        "thinking_levels": [],
        "overrides": {"tools": true},
        "field_sources": {
            "context_limit": "legacy",
            "max_output": "legacy",
            "reads_images": "legacy",
            "tools": "custom",
            "thinking": "legacy",
            "pricing": "unpriced",
        },
    });
    if let Some(source) = source {
        model_json["source"] = source;
    }
    space
        .record(
            Id::new(),
            fingerprint,
            vec![EventDraft::new(
                EventKind::ProviderAdded,
                Author::User(admin.id),
                json!({
                    "provider": provider,
                    "protocol": "chat_completions",
                    "base_url": "http://127.0.0.1:17/v1",
                    "discovery_mode": "named",
                    "models": [model_json],
                    "default_model": model,
                }),
            )],
            json!({}),
        )
        .await;
    space
        .plane
        .secrets
        .store_provider_key(provider, "sk-old-whisper")
        .await
        .unwrap();
}

#[tokio::test]
async fn old_whisper_tools_override_heals_across_refresh_edit_reset_and_protocol_edit() {
    let space = TestSpace::open().await;
    let (admin, _member) = seed_accounts(&space).await;

    // Refresh an old legacy record: its stale tools override is dropped, the
    // speech Model loses tools, and its all-speech default clears instead of
    // failing the refresh.
    let (refresh_provider, refresh_model) = (Id::new(), Id::new());
    record_old_whisper_provider(
        &space,
        &admin,
        refresh_provider,
        refresh_model,
        "seed-old-whisper-refresh",
        None,
    )
    .await;
    assert!(model_of(&space, refresh_model).is_default);
    assert!(
        !model_of(&space, refresh_model).tools,
        "the projection masks a speech Model's stale tools override even before refresh heals it"
    );
    assert_eq!(
        model_of(&space, refresh_model).speech,
        Some(SpeechRole::Transcribe)
    );
    let refreshed = provider_refresh(
        &space.context().providers_env(),
        &admin,
        Id::new(),
        "provider-refresh:old-whisper".to_owned(),
        refresh_provider,
    )
    .await
    .unwrap();
    assert_eq!(refreshed.result["default_model"], Value::Null);
    let view = model_of(&space, refresh_model);
    assert_eq!(view.speech, Some(SpeechRole::Transcribe));
    assert!(!view.tools, "derived speech forces tools false");
    assert!(
        !view.is_default,
        "an all-speech Provider clears its old default"
    );
    assert_eq!(
        view.overrides
            .as_ref()
            .and_then(|overrides| overrides.tools),
        None,
        "the stale tools override is cleared"
    );
    assert_ne!(
        view.field_sources
            .as_ref()
            .map(|sources| sources.tools.as_str()),
        Some("custom")
    );
    let replayed = replay(&space).await;
    assert_eq!(
        replayed.models[&refresh_model].speech,
        Some(SpeechRole::Transcribe)
    );
    assert!(!replayed.models[&refresh_model].tools);
    assert!(!replayed.models[&refresh_model].is_default);

    // A mixed Provider with another tools Model migrates the old speech
    // default to that Model instead of failing or leaving a speech default.
    let (mixed_provider, mixed_whisper, mixed_chat) = (Id::new(), Id::new(), Id::new());
    space
        .record(
            Id::new(),
            "seed-old-whisper-mixed",
            vec![EventDraft::new(
                EventKind::ProviderAdded,
                Author::User(admin.id),
                json!({
                    "provider": mixed_provider,
                    "protocol": "chat_completions",
                    "base_url": "http://127.0.0.1:17/v1",
                    "discovery_mode": "named",
                    "models": [
                        {
                            "id": mixed_whisper,
                            "name": "whisper-old",
                            "context_limit": 16_000,
                            "max_output": 2_000,
                            "reads_images": false,
                            "thinks": false,
                            "tools": true,
                            "thinking_levels": [],
                            "overrides": {"tools": true},
                        },
                        {
                            "id": mixed_chat,
                            "name": "chat-model",
                            "context_limit": 128_000,
                            "max_output": 8_192,
                            "reads_images": false,
                            "thinks": false,
                            "tools": true,
                            "thinking_levels": [],
                        }
                    ],
                    "default_model": mixed_whisper,
                }),
            )],
            json!({}),
        )
        .await;
    space
        .plane
        .secrets
        .store_provider_key(mixed_provider, "sk-old-whisper")
        .await
        .unwrap();
    let refreshed = provider_refresh(
        &space.context().providers_env(),
        &admin,
        Id::new(),
        "provider-refresh:old-whisper-mixed".to_owned(),
        mixed_provider,
    )
    .await
    .unwrap();
    assert_eq!(refreshed.result["default_model"], json!(mixed_chat));
    assert!(model_of(&space, mixed_chat).is_default);
    assert!(!model_of(&space, mixed_whisper).is_default);
    assert!(!model_of(&space, mixed_whisper).tools);

    // A mixed Provider that still has no tools Model remains refused.
    let (blocked_provider, blocked_whisper, blocked_chat) = (Id::new(), Id::new(), Id::new());
    space
        .record(
            Id::new(),
            "seed-old-whisper-mixed-no-tools",
            vec![EventDraft::new(
                EventKind::ProviderAdded,
                Author::User(admin.id),
                json!({
                    "provider": blocked_provider,
                    "protocol": "chat_completions",
                    "base_url": "http://127.0.0.1:17/v1",
                    "discovery_mode": "named",
                    "models": [
                        {
                            "id": blocked_whisper,
                            "name": "whisper-old",
                            "context_limit": 16_000,
                            "max_output": 2_000,
                            "reads_images": false,
                            "thinks": false,
                            "tools": true,
                            "thinking_levels": [],
                            "overrides": {"tools": true},
                        },
                        {
                            "id": blocked_chat,
                            "name": "chat-model",
                            "context_limit": 128_000,
                            "max_output": 8_192,
                            "reads_images": false,
                            "thinks": false,
                            "tools": false,
                            "thinking_levels": [],
                        }
                    ],
                    "default_model": blocked_whisper,
                }),
            )],
            json!({}),
        )
        .await;
    space
        .plane
        .secrets
        .store_provider_key(blocked_provider, "sk-old-whisper")
        .await
        .unwrap();
    let refused = provider_refresh(
        &space.context().providers_env(),
        &admin,
        Id::new(),
        "provider-refresh:old-whisper-mixed-no-tools".to_owned(),
        blocked_provider,
    )
    .await;
    let error = error_of(refused);
    assert_eq!(error.code(), ErrorCode::InvalidArgument);
    assert!(error.message().contains("tools"), "{error:?}");

    // ModelSet on an old fallback-source record heals and clears the default.
    let (edit_provider, edit_model) = (Id::new(), Id::new());
    record_old_whisper_provider(
        &space,
        &admin,
        edit_provider,
        edit_model,
        "seed-old-whisper-edit",
        Some(json!({"kind": "fallback"})),
    )
    .await;
    model_set(
        &space.context().providers_env(),
        &admin,
        Id::new(),
        "model-set:old-whisper".to_owned(),
        ModelSet {
            model: edit_model,
            overrides: ModelOverrides {
                context_limit: Some(32_000),
                ..ModelOverrides::default()
            },
        },
    )
    .await
    .unwrap();
    let view = model_of(&space, edit_model);
    assert_eq!(view.context_limit, 32_000);
    assert_eq!(view.speech, Some(SpeechRole::Transcribe));
    assert!(!view.tools);
    assert!(!view.is_default);
    assert_eq!(
        view.overrides
            .as_ref()
            .and_then(|overrides| overrides.tools),
        None
    );

    // Pausing an old record takes the availability-only edit path; it also
    // heals the stale tools override and clears the derived-speech default.
    let (pause_provider, pause_model) = (Id::new(), Id::new());
    record_old_whisper_provider(
        &space,
        &admin,
        pause_provider,
        pause_model,
        "seed-old-whisper-pause",
        Some(json!({"kind": "fallback"})),
    )
    .await;
    model_set(
        &space.context().providers_env(),
        &admin,
        Id::new(),
        "model-set:old-whisper-pause".to_owned(),
        ModelSet {
            model: pause_model,
            overrides: ModelOverrides {
                enabled: Some(false),
                ..ModelOverrides::default()
            },
        },
    )
    .await
    .unwrap();
    let view = model_of(&space, pause_model);
    assert_eq!(
        view.overrides
            .as_ref()
            .and_then(|overrides| overrides.enabled),
        Some(false)
    );
    assert_eq!(
        view.overrides
            .as_ref()
            .and_then(|overrides| overrides.tools),
        None
    );
    assert!(!view.tools);
    assert!(!view.is_default);

    // Resetting the stale Tools override on a legacy record succeeds and
    // keeps speech's tools invariant; the old default clears.
    let (tools_provider, tools_model) = (Id::new(), Id::new());
    record_old_whisper_provider(
        &space,
        &admin,
        tools_provider,
        tools_model,
        "seed-old-whisper-reset-tools",
        None,
    )
    .await;
    model_reset(
        &space.context().providers_env(),
        &admin,
        Id::new(),
        "model-reset:old-whisper-tools".to_owned(),
        tools_model,
        vec![ModelOverrideField::Tools],
    )
    .await
    .unwrap();
    let view = model_of(&space, tools_model);
    assert_eq!(view.speech, Some(SpeechRole::Transcribe));
    assert!(!view.tools);
    assert!(!view.is_default);
    assert_eq!(
        view.overrides
            .as_ref()
            .and_then(|overrides| overrides.tools),
        None
    );

    // Resetting Speech backfills the resolved role from the name (P2-2) and
    // synchronizes tools, instead of only rewriting field_sources.
    let (speech_provider, speech_model) = (Id::new(), Id::new());
    record_old_whisper_provider(
        &space,
        &admin,
        speech_provider,
        speech_model,
        "seed-old-whisper-reset-speech",
        None,
    )
    .await;
    model_reset(
        &space.context().providers_env(),
        &admin,
        Id::new(),
        "model-reset:old-whisper-speech".to_owned(),
        speech_model,
        vec![ModelOverrideField::Speech],
    )
    .await
    .unwrap();
    let view = model_of(&space, speech_model);
    assert_eq!(view.speech, Some(SpeechRole::Transcribe));
    assert!(!view.tools);
    assert!(!view.is_default);
    assert_eq!(
        view.field_sources
            .as_ref()
            .and_then(|sources| sources.speech.as_ref())
            .map(|speech| (speech.role, speech.source.as_str())),
        Some((Some(SpeechRole::Transcribe), "name"))
    );

    // Adding a Model to an old record's Provider heals the kept speech Model
    // and clears its derived-speech default in the same write.
    let (add_provider, add_model) = (Id::new(), Id::new());
    record_old_whisper_provider(
        &space,
        &admin,
        add_provider,
        add_model,
        "seed-old-whisper-add-model",
        Some(json!({"kind": "fallback"})),
    )
    .await;
    provider_edit(
        &space.context().providers_env(),
        &admin,
        Id::new(),
        "provider-edit:old-whisper-add-model".to_owned(),
        ProviderEdit {
            provider: add_provider,
            name: None,
            enabled: None,
            base_url: None,
            protocol: None,
            metadata_vendor: None,
            api_key: None,
            add_models: vec![ModelDeclaration {
                name: "chat-added".to_owned(),
                overrides: ModelOverrides::default(),
            }],
            remove_models: Vec::new(),
        },
    )
    .await
    .unwrap();
    let view = model_of(&space, add_model);
    assert!(!view.tools);
    assert!(!view.is_default);
    assert_eq!(
        view.overrides
            .as_ref()
            .and_then(|overrides| overrides.tools),
        None
    );
    assert!(
        !space
            .plane
            .state
            .read()
            .unwrap()
            .models
            .values()
            .any(|model| model.provider == add_provider && model.is_default),
        "the old derived-speech default clears instead of moving silently"
    );

    // Changing the protocol to another speech-capable one heals the override,
    // clears the derived-speech default, and does not fail the edit.
    let (protocol_provider, protocol_model) = (Id::new(), Id::new());
    record_old_whisper_provider(
        &space,
        &admin,
        protocol_provider,
        protocol_model,
        "seed-old-whisper-protocol",
        Some(json!({"kind": "fallback"})),
    )
    .await;
    provider_edit(
        &space.context().providers_env(),
        &admin,
        Id::new(),
        "provider-edit:old-whisper-protocol".to_owned(),
        ProviderEdit {
            provider: protocol_provider,
            name: None,
            enabled: None,
            base_url: None,
            protocol: Some(ProviderProtocol::OpenAiResponses),
            metadata_vendor: None,
            api_key: None,
            add_models: Vec::new(),
            remove_models: Vec::new(),
        },
    )
    .await
    .unwrap();
    let view = model_of(&space, protocol_model);
    assert_eq!(view.speech, Some(SpeechRole::Transcribe));
    assert!(!view.tools);
    assert!(!view.is_default);
    assert_eq!(
        view.overrides
            .as_ref()
            .and_then(|overrides| overrides.tools),
        None
    );
    assert_eq!(
        provider_of(&space, protocol_provider).protocol,
        "openai_responses"
    );
}

#[tokio::test]
async fn realtime_models_are_voice_only_and_never_the_space_default() {
    let space = TestSpace::open().await;
    let (admin, _member) = seed_accounts(&space).await;
    let add = |declarations: Vec<ModelDeclaration>, default_model: Option<&str>| -> ProviderAdd {
        ProviderAdd {
            name: None,
            declarations,
            metadata_vendor: None,
            protocol: ProviderProtocol::ChatCompletions,
            base_url: "http://127.0.0.1:9/v1".to_owned(),
            api_key: "sk-test".to_owned(),
            default_model: default_model.map(str::to_owned),
            thinking: None,
            vendor: None,
            discover: false,
            selected_models: Vec::new(),
            enabled_models: Vec::new(),
            personal: false,
        }
    };
    let realtime_declaration = |name: &str, tools: Option<bool>| ModelDeclaration {
        name: name.to_owned(),
        overrides: ModelOverrides {
            tools,
            ..ModelOverrides::default()
        },
    };
    let chat_declaration = || ModelDeclaration {
        name: "chat".to_owned(),
        overrides: ModelOverrides::default(),
    };

    let mixed = provider_add(
        &space.context().providers_env(),
        &admin,
        Id::new(),
        "provider-add:realtime-mixed".to_owned(),
        add(
            vec![
                realtime_declaration("gpt-realtime", Some(true)),
                chat_declaration(),
            ],
            None,
        ),
    )
    .await
    .expect("a mixed Provider resolves a chat default");
    let mixed_models = mixed.result["models"].as_array().unwrap();
    let realtime_id: Id = serde_json::from_value(
        mixed_models
            .iter()
            .find(|model| model["name"] == "gpt-realtime")
            .unwrap()["id"]
            .clone(),
    )
    .unwrap();
    let realtime = model_of(&space, realtime_id);
    assert_eq!(realtime.realtime, Some(RealtimeDialogKind::OpenAiRealtime));
    assert_eq!(realtime.speech, None, "a realtime Model is not STT/TTS");
    assert!(!realtime.tools, "a realtime Model cannot call chat tools");
    assert!(!realtime.is_default);
    assert_eq!(
        realtime
            .overrides
            .as_ref()
            .and_then(|overrides| overrides.tools),
        None,
        "the stale tools override is cleared"
    );
    let replayed = replay(&space).await;
    assert_eq!(
        replayed.models[&realtime_id].realtime,
        Some(RealtimeDialogKind::OpenAiRealtime)
    );
    assert_eq!(replayed.models[&realtime_id].speech, None);
    assert!(!replayed.models[&realtime_id].tools);
    assert_eq!(
        mixed.result["default_model"],
        json!("chat"),
        "the chat Model is the default"
    );

    let refused = error_of(
        model_default(
            &space.context().providers_env(),
            &admin,
            Id::new(),
            "model-default:realtime".to_owned(),
            realtime_id,
        )
        .await,
    );
    assert_eq!(refused.code(), ErrorCode::InvalidArgument);
    assert!(refused.message().contains("realtime"), "{refused:?}");

    let voice_only = provider_add(
        &space.context().providers_env(),
        &admin,
        Id::new(),
        "provider-add:realtime-only".to_owned(),
        add(vec![realtime_declaration("gpt-realtime-mini", None)], None),
    )
    .await
    .expect("a realtime-only Provider connects without a default");
    assert_eq!(voice_only.result["default_model"], Value::Null);
    let realtime_mini: Id =
        serde_json::from_value(voice_only.result["models"][0]["id"].clone()).unwrap();
    let mini = model_of(&space, realtime_mini);
    assert_eq!(mini.realtime, Some(RealtimeDialogKind::OpenAiRealtime));
    assert_eq!(mini.speech, None);
    assert!(!mini.tools);
    let realtime_provider: Id =
        serde_json::from_value(voice_only.result["provider"].clone()).unwrap();
    let refreshed = provider_refresh(
        &space.context().providers_env(),
        &admin,
        Id::new(),
        "provider-refresh:realtime-only".to_owned(),
        realtime_provider,
    )
    .await
    .expect("a realtime-only Provider refreshes without a default");
    assert_eq!(refreshed.result["default_model"], Value::Null);
    let refreshed_model = model_of(&space, realtime_mini);
    assert_eq!(
        refreshed_model.realtime,
        Some(RealtimeDialogKind::OpenAiRealtime)
    );
    assert_eq!(refreshed_model.speech, None);
    assert!(!refreshed_model.tools);
    assert!(!refreshed_model.is_default);

    let refused = error_of(
        provider_add(
            &space.context().providers_env(),
            &admin,
            Id::new(),
            "provider-add:realtime-default".to_owned(),
            add(
                vec![realtime_declaration("gpt-realtime", None)],
                Some("gpt-realtime"),
            ),
        )
        .await,
    );
    assert_eq!(refused.code(), ErrorCode::InvalidArgument);
    assert!(refused.message().contains("realtime"), "{refused:?}");
}

#[tokio::test]
async fn a_model_that_cannot_call_tools_cannot_be_the_default() {
    let space = TestSpace::open().await;
    let (admin, _member) = seed_accounts(&space).await;
    let outcome = provider_add(
        &space.context().providers_env(),
        &admin,
        Id::new(),
        "provider-add:no-tools".to_owned(),
        ProviderAdd {
            name: None,
            declarations: vec![
                ModelDeclaration {
                    name: "fast".to_owned(),
                    overrides: ModelOverrides::default(),
                },
                ModelDeclaration {
                    name: "no-tools".to_owned(),
                    overrides: ModelOverrides {
                        tools: Some(false),
                        ..ModelOverrides::default()
                    },
                },
            ],
            metadata_vendor: None,
            protocol: ProviderProtocol::ChatCompletions,
            base_url: "http://127.0.0.1:9/v1".to_owned(),
            api_key: "sk-test".to_owned(),
            default_model: Some("fast".to_owned()),
            thinking: None,
            vendor: None,
            discover: false,
            selected_models: Vec::new(),
            enabled_models: Vec::new(),
            personal: false,
        },
    )
    .await
    .expect("the Provider records");
    let fast: Id = serde_json::from_value(outcome.result["models"][0]["id"].clone()).unwrap();
    let no_tools: Id = serde_json::from_value(outcome.result["models"][1]["id"].clone()).unwrap();
    let before = space.plane.store.last_seq().await.unwrap();
    let error = error_of(
        model_default(
            &space.context().providers_env(),
            &admin,
            Id::new(),
            "model-default:no-tools".to_owned(),
            no_tools,
        )
        .await,
    );
    assert_eq!(error.code(), ErrorCode::InvalidArgument);
    assert_eq!(space.plane.store.last_seq().await.unwrap(), before);
    assert!(!model_of(&space, no_tools).is_default);
    assert!(model_of(&space, fast).is_default);
}

#[tokio::test]
async fn provider_key_edit_and_removal_are_admin_only_and_need_a_known_provider() {
    let space = TestSpace::open().await;
    let (admin, member) = seed_accounts(&space).await;
    let (provider, _models) = add_provider(
        &space,
        &admin,
        "provider-add:admin-only",
        "http://127.0.0.1:9/v1",
        &["fast"],
    )
    .await;
    let before = space.plane.store.last_seq().await.unwrap();

    let denied = error_of(
        provider_edit(
            &space.context().providers_env(),
            &member,
            Id::new(),
            "provider-edit:member-key".to_owned(),
            ProviderEdit {
                api_key: Some("sk-stolen".to_owned()),
                add_models: Vec::new(),
                remove_models: Vec::new(),
                provider,
                name: None,
                enabled: None,
                base_url: None,
                protocol: None,
                metadata_vendor: None,
            },
        )
        .await,
    );
    assert_eq!(denied.code(), ErrorCode::Forbidden);
    let denied = error_of(
        provider_remove(
            &space.context().providers_env(),
            &member,
            Id::new(),
            "provider-remove:member".to_owned(),
            provider,
        )
        .await,
    );
    assert_eq!(denied.code(), ErrorCode::Forbidden);
    assert_eq!(
        space.plane.store.last_seq().await.unwrap(),
        before,
        "a refused command records nothing"
    );
    assert_eq!(
        space.plane.secrets.provider_key(provider).await.unwrap(),
        "sk-test",
        "a refused command leaves the key alone"
    );

    let unknown = Id::new();
    let missing_key = error_of(
        provider_edit(
            &space.context().providers_env(),
            &admin,
            Id::new(),
            "provider-edit:unknown-key".to_owned(),
            ProviderEdit {
                api_key: Some("sk-new".to_owned()),
                add_models: Vec::new(),
                remove_models: Vec::new(),
                provider: unknown,
                name: None,
                enabled: None,
                base_url: None,
                protocol: None,
                metadata_vendor: None,
            },
        )
        .await,
    );
    assert_eq!(missing_key.code(), ErrorCode::NotFound);
    let missing_remove = error_of(
        provider_remove(
            &space.context().providers_env(),
            &admin,
            Id::new(),
            "provider-remove:unknown".to_owned(),
            unknown,
        )
        .await,
    );
    assert_eq!(missing_remove.code(), ErrorCode::NotFound);
    assert_eq!(
        space.plane.store.last_seq().await.unwrap(),
        before,
        "an unknown Provider records nothing"
    );
    assert!(
        space.plane.secrets.provider_key(unknown).await.is_err(),
        "an unknown Provider has no key"
    );
}
