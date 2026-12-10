//! Provider edits and Model enable/disable through the command handlers.
//!
//! The handler writes one `neha.provider.updated` event for an edit and a
//! `neha.provider.models_updated` event for a Model change, so each test also
//! reads the recorded payload and replays it into a fresh `State`.

use neha::id::Id;
use neha::seq::Seq;
use neha::surface::{
    ModelDeclaration, ModelOverrides, ModelSet, ModelSetEnabled, ProviderAdd, ProviderConnect,
    ProviderEdit, ProviderProtocol, ProviderTest, Thinking, ThinkingOverride,
};

use super::super::providers::try_load_deployment_catalog;
use super::super::{
    CommandContext, effective_space_default_model_id, model_default, model_list, model_set,
    model_set_enabled, provider_add, provider_connect, provider_edit, provider_list,
    provider_refresh, provider_test,
};
use super::test_support::*;
use crate::billing::StoredQuotaPolicy;
use crate::identity::Account;
use crate::server::{ApiError, DeploymentModelCatalog};
use crate::state::{ModelView, ProviderView, State};
use crate::store::Projection as _;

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
    add_provider_with_name(space, admin, fingerprint, base_url, names, None).await
}

/// Adds one manually declared Provider, optionally named at creation.
async fn add_provider_with_name(
    space: &TestSpace,
    admin: &Account,
    fingerprint: &str,
    base_url: &str,
    names: &[&str],
    name: Option<&str>,
) -> (Id, Vec<Id>) {
    let default_model = names.first().expect("a Provider needs a Model");
    let outcome = provider_add(
        &space.context(),
        admin,
        Id::new(),
        fingerprint.to_owned(),
        ProviderAdd {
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
            models: Vec::new(),
            default_model: Some((*default_model).to_owned()),
            thinking: None,
            vendor: None,
            discover: false,
            selected_models: Vec::new(),
            personal: false,
            name: name.map(str::to_owned),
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
async fn add_personal_provider(
    space: &TestSpace,
    admin: &Account,
    base_url: &str,
) -> (Id, Vec<Id>) {
    let outcome = provider_add(
        &space.context(),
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
            base_url: base_url.to_owned(),
            api_key: "sk-test".to_owned(),
            models: Vec::new(),
            default_model: None,
            thinking: None,
            vendor: None,
            discover: false,
            selected_models: Vec::new(),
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

/// Returns the Model id a `ProviderModelsUpdated` event records for `name`.
fn recorded_model_id(outcome: &crate::commands::Outcome, name: &str) -> Id {
    let id = event_of(outcome, EventKind::ProviderModelsUpdated).data["models"]
        .as_array()
        .expect("the event lists Models")
        .iter()
        .find(|entry| entry["name"] == json!(name))
        .unwrap_or_else(|| panic!("the event records a Model named {name:?}"))["id"]
        .clone();
    serde_json::from_value(id).expect("the recorded Model id")
}

/// Returns the Model ids a `ProviderModelsUpdated` event records, in order.
fn recorded_model_ids(outcome: &crate::commands::Outcome) -> Vec<Id> {
    event_of(outcome, EventKind::ProviderModelsUpdated).data["models"]
        .as_array()
        .expect("the event lists Models")
        .iter()
        .map(|entry| serde_json::from_value(entry["id"].clone()).expect("the recorded Model id"))
        .collect()
}

/// Replays the whole record into a fresh projection.
async fn replay(space: &TestSpace) -> State {
    let page = space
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
        &space.context(),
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
        &space.context(),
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
    let providers = provider_list(&space.context(), &admin)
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
    let models = model_list(&space.context(), &admin).await.unwrap().result;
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
            &space.context(),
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
    assert!(
        error.message().contains("default Model"),
        "the refusal names the default Model: {error}"
    );
    assert_eq!(
        provider_of(&space, provider).enabled,
        None,
        "nothing was recorded"
    );

    let error = error_of(
        model_set(
            &space.context(),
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
    assert!(
        error.message().contains("default Model"),
        "the refusal names the default Model: {error}"
    );
    assert_eq!(
        model_of(&space, default_model)
            .overrides
            .and_then(|overrides| overrides.enabled),
        None,
        "the refused edit records no override"
    );

    // A Model beside the default can be disabled.
    model_set(
        &space.context(),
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
        &space.context(),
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
        &space.context(),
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
    let models = model_list(&space.context(), &admin).await.unwrap().result;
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
    let before = space.store.last_seq().await.unwrap();

    let unknown = error_of(
        provider_edit(
            &space.context(),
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
            &space.context(),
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
            &space.context(),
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
    assert!(
        empty.message().contains("changes no field"),
        "the refusal says an edit must change a field: {empty}"
    );

    assert_eq!(
        space.store.last_seq().await.unwrap(),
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
            &space.context(),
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
    let before = space.store.last_seq().await.unwrap();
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
                &space.context(),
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
        space.store.last_seq().await.unwrap(),
        before,
        "no refused edit writes an event"
    );

    // A valid address is recorded trimmed.
    provider_edit(
        &space.context(),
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
        &space.context(),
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
        &space.context(),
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
            &space.context(),
            &admin,
            Id::new(),
            "provider-edit:metadata-unknown".to_owned(),
            edit(None, Some("no-such-vendor".to_owned())),
        )
        .await,
    );
    assert_eq!(error.code(), ErrorCode::InvalidArgument);
    assert!(
        error.message().contains("no vendor"),
        "the refusal names the unknown vendor: {error}"
    );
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
            &space.context(),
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
    assert!(
        error.message().contains("catalog Provider"),
        "the refusal names the catalog Provider: {error}"
    );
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
    let (personal, _models) = add_personal_provider(&space, &admin, "http://127.0.0.1:11/v1").await;
    let deployment: std::sync::Arc<dyn crate::server::DelegatedModels> =
        std::sync::Arc::new(UnreadableCatalog);
    let context = CommandContext {
        models: Some(&deployment),
        ..space.context()
    };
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
        &space.context(),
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
            &space.context(),
            &admin,
            Id::new(),
            "model-default:paused".to_owned(),
            paused,
        )
        .await,
    );
    assert_eq!(error.code(), ErrorCode::InvalidArgument);
    assert!(
        error.message().contains("paused Model"),
        "the refusal names the paused Model: {error}"
    );
    assert!(model_of(&space, models[0]).is_default);
}

#[tokio::test]
async fn a_provider_add_cannot_declare_a_paused_default() {
    let space = TestSpace::open().await;
    let (admin, _member) = seed_accounts(&space).await;
    let error = error_of(
        provider_add(
            &space.context(),
            &admin,
            Id::new(),
            "provider-add:paused-declaration".to_owned(),
            ProviderAdd {
                name: None,
                declarations: vec![ModelDeclaration {
                    name: "paused".to_owned(),
                    overrides: ModelOverrides {
                        enabled: Some(false),
                        ..ModelOverrides::default()
                    },
                }],
                metadata_vendor: None,
                protocol: ProviderProtocol::ChatCompletions,
                base_url: "http://127.0.0.1:9/v1".to_owned(),
                api_key: "sk-test".to_owned(),
                models: Vec::new(),
                default_model: Some("paused".to_owned()),
                thinking: None,
                vendor: None,
                discover: false,
                selected_models: Vec::new(),
                personal: false,
            },
        )
        .await,
    );
    assert_eq!(error.code(), ErrorCode::InvalidArgument);
    assert!(
        error.message().contains("paused"),
        "the refusal names the paused default: {error}"
    );
}

#[tokio::test]
async fn connecting_a_provider_ignores_an_unresolvable_deployment_default() {
    let space = TestSpace::open().await;
    let (admin, _member) = seed_accounts(&space).await;
    let deployment_default = Id::new();
    space
        .store
        .set_quota_policy(&StoredQuotaPolicy {
            default_monthly_limit_micro_usd: None,
            default_deployment_model: Some(deployment_default),
            updated_at: 1,
            updated_by: Some(admin.id),
        })
        .await
        .unwrap();
    let outcome = provider_add(
        &space.context(),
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
            models: Vec::new(),
            default_model: Some("fast".to_owned()),
            thinking: None,
            vendor: None,
            discover: false,
            selected_models: Vec::new(),
            personal: false,
        },
    )
    .await
    .unwrap();
    // The policy names a Deployment Model this Space cannot resolve: no
    // effective default exists, so the new Provider's default is recorded and
    // the stale policy is cleared with it.
    assert_eq!(outcome.result["default_model"], "fast");
    let policy = space.store.quota_policy().await.unwrap();
    assert_eq!(policy.default_deployment_model, None);
}

#[tokio::test]
async fn a_protocol_edit_refuses_a_thinking_mapping_it_cannot_read() {
    let space = TestSpace::open().await;
    let (admin, _member) = seed_accounts(&space).await;
    let (provider, _models) = add_provider_with_thinking(&space, &admin).await;
    let error = error_of(
        provider_edit(
            &space.context(),
            &admin,
            Id::new(),
            "provider-edit:protocol".to_owned(),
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
        .await,
    );
    assert_eq!(error.code(), ErrorCode::InvalidArgument);
    assert!(
        error.message().contains("thinking values"),
        "the refusal names the thinking mapping: {error}"
    );
}

/// Adds one thinking Model on the OpenAI Chat protocol, then returns its Provider.
async fn add_provider_with_thinking(space: &TestSpace, admin: &Account) -> (Id, Vec<Id>) {
    let outcome = provider_add(
        &space.context(),
        admin,
        Id::new(),
        "provider-add:thinking".to_owned(),
        ProviderAdd {
            name: None,
            declarations: vec![ModelDeclaration {
                name: "thinker".to_owned(),
                overrides: ModelOverrides {
                    thinking: Some(ThinkingOverride::Mapping(Thinking::defaults(
                        ProviderProtocol::ChatCompletions,
                    ))),
                    ..ModelOverrides::default()
                },
            }],
            metadata_vendor: None,
            protocol: ProviderProtocol::ChatCompletions,
            base_url: "http://127.0.0.1:9/v1".to_owned(),
            api_key: "sk-test".to_owned(),
            models: Vec::new(),
            default_model: Some("thinker".to_owned()),
            thinking: None,
            vendor: None,
            discover: false,
            selected_models: Vec::new(),
            personal: false,
        },
    )
    .await
    .expect("the thinking Provider is recorded");
    let provider = serde_json::from_value(outcome.result["provider"].clone()).unwrap();
    let models = outcome.result["models"]
        .as_array()
        .unwrap()
        .iter()
        .map(|model| serde_json::from_value(model["id"].clone()).unwrap())
        .collect();
    (provider, models)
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
        &space.context(),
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
    };
    let withdrawn = StoredQuotaPolicy {
        default_monthly_limit_micro_usd: None,
        default_deployment_model: Some(Id::new()),
        updated_at: 1,
        updated_by: Some(admin.id),
    };
    let effective = |policy: &StoredQuotaPolicy, catalog: Option<&DeploymentModelCatalog>| {
        effective_space_default_model_id(&space.state.read().unwrap(), policy, catalog)
    };
    // The local default wins while it can run.
    assert_eq!(effective(&withdrawn, Some(&catalog)), Some(local));

    // Its Provider is paused: the funded recommendation gets its chance.
    space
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
        .state
        .write()
        .unwrap()
        .providers
        .get_mut(&provider)
        .unwrap()
        .enabled = None;
    space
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

struct UnreadableCatalog;

impl crate::server::DelegatedModels for UnreadableCatalog {
    fn catalog(
        &self,
        _space_id: Id,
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

    fn space_credit(
        &self,
        _space_id: Id,
    ) -> crate::server::BoxFuture<'_, Result<Option<neha::surface::SpaceCreditSummary>, String>>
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
    let error = try_load_deployment_catalog(Some((Id::new(), &deployment)))
        .await
        .expect_err("the read failure surfaces");
    assert_eq!(error.code(), ErrorCode::Unavailable);
    assert!(
        error.message().contains("try again"),
        "the refusal is retryable: {error}"
    );
}

/// The `provider_test` parameters for one stored Provider.
fn stored_test(provider: Id) -> ProviderTest {
    ProviderTest {
        provider: Some(provider),
        base_url: None,
        protocol: None,
        api_key: None,
    }
}

#[tokio::test]
async fn an_address_and_key_edit_commit_together_and_keep_the_key_out_of_the_event() {
    let space = TestSpace::open().await;
    let admin = account(true);
    let (provider, _models) = add_provider(
        &space,
        &admin,
        "provider-add:atomic-key",
        "http://127.0.0.1:9/v1",
        &["fast"],
    )
    .await;

    let outcome = provider_edit(
        &space.context(),
        &admin,
        Id::new(),
        "provider-edit:atomic-key".to_owned(),
        ProviderEdit {
            provider,
            name: None,
            enabled: None,
            base_url: Some("http://127.0.0.1:10/v1".to_owned()),
            protocol: None,
            metadata_vendor: None,
            api_key: Some("sk-replacement".to_owned()),
            add_models: Vec::new(),
            remove_models: Vec::new(),
        },
    )
    .await
    .expect("the address and key commit");

    assert_eq!(
        outcome.events.len(),
        2,
        "the edit and its key commit together"
    );
    for event in &outcome.events {
        assert!(!event.data.to_string().contains("sk-replacement"));
    }
    assert_eq!(
        space.secrets.provider_key(provider).await.unwrap(),
        "sk-replacement"
    );
    assert_eq!(
        provider_of(&space, provider).base_url,
        "http://127.0.0.1:10/v1"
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
        &space.context(),
        &admin,
        Id::new(),
        "provider-edit:key-only".to_owned(),
        ProviderEdit {
            provider,
            name: None,
            enabled: None,
            base_url: None,
            protocol: None,
            metadata_vendor: None,
            api_key: Some("sk-key-only".to_owned()),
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
        space.secrets.provider_key(provider).await.unwrap(),
        "sk-key-only"
    );
}

#[tokio::test]
async fn a_model_edit_keeps_a_model_that_can_call_tools() {
    let space = TestSpace::open().await;
    let admin = account(true);
    let (personal, models) = add_personal_provider(&space, &admin, "not-a-url").await;
    let text_only = models[0];

    let added = provider_edit(
        &space.context(),
        &admin,
        Id::new(),
        "provider-edit:add-tool".to_owned(),
        ProviderEdit {
            provider: personal,
            name: None,
            enabled: None,
            base_url: None,
            protocol: None,
            metadata_vendor: None,
            api_key: None,
            add_models: vec![ModelDeclaration {
                name: "tool".to_owned(),
                overrides: ModelOverrides::default(),
            }],
            remove_models: Vec::new(),
        },
    )
    .await
    .expect("the tool Model is added");
    assert_eq!(added.result["models"].as_array().map(Vec::len), Some(2));

    model_set(
        &space.context(),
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
            &space.context(),
            &admin,
            Id::new(),
            "provider-edit:remove-tool".to_owned(),
            ProviderEdit {
                provider: personal,
                name: None,
                enabled: None,
                base_url: None,
                protocol: None,
                metadata_vendor: None,
                api_key: None,
                add_models: Vec::new(),
                remove_models: vec!["tool".to_owned()],
            },
        )
        .await,
    );
    assert_eq!(error.code(), ErrorCode::InvalidArgument);
    assert!(
        error.message().contains("tools"),
        "the refusal explains the tool requirement: {error}"
    );
}

#[tokio::test]
async fn a_provider_test_needs_a_known_provider_and_its_authority() {
    let space = TestSpace::open().await;
    let (admin, member) = seed_accounts(&space).await;
    let (provider, _models) = add_provider(
        &space,
        &admin,
        "provider-add:test-authority",
        "http://127.0.0.1:9/v1",
        &["fast"],
    )
    .await;

    let error = error_of(provider_test(&space.context(), &admin, stored_test(Id::new())).await);
    assert_eq!(error.code(), ErrorCode::NotFound);

    let error = error_of(provider_test(&space.context(), &member, stored_test(provider)).await);
    assert_eq!(error.code(), ErrorCode::Forbidden);
    assert!(
        error.message().contains("Admin"),
        "the refusal names the authority: {error}"
    );
}

#[tokio::test]
async fn a_personal_provider_is_tested_only_by_its_owner_while_they_are_allowed() {
    let space = TestSpace::open().await;
    let (admin, member) = seed_accounts(&space).await;
    // A named Provider records no discovery answer, so an invalid base URL is
    // accepted and turns the connection test into a local classification.
    let (personal, _models) = add_personal_provider(&space, &admin, "not-a-url").await;

    // Its owner may test it, and the connection failure is the answer rather
    // than a failed command.
    let outcome = provider_test(&space.context(), &admin, stored_test(personal))
        .await
        .unwrap();
    assert_eq!(outcome.result["ok"], json!(false));
    assert_eq!(outcome.result["error_kind"], json!("network"));
    assert!(outcome.result["latency_ms"].as_u64().is_some());
    assert!(outcome.committed.is_none(), "a test records no command");
    assert!(outcome.events.is_empty(), "a test writes no event");

    // Another Member cannot test a Provider they do not own.
    let error = error_of(provider_test(&space.context(), &member, stored_test(personal)).await);
    assert_eq!(error.code(), ErrorCode::NotFound);

    // Disabling Personal Providers refuses even the owner.
    space
        .state
        .write()
        .unwrap()
        .allow_personal_providers_setting = Some(false);
    let error = error_of(provider_test(&space.context(), &admin, stored_test(personal)).await);
    assert_eq!(error.code(), ErrorCode::Forbidden);
}

#[tokio::test]
async fn an_ad_hoc_provider_test_needs_an_address_and_protocol_and_writes_nothing() {
    let space = TestSpace::open().await;
    let admin = account(true);
    let ad_hoc = |base_url: Option<&str>, protocol: Option<ProviderProtocol>| ProviderTest {
        provider: None,
        base_url: base_url.map(str::to_owned),
        protocol,
        api_key: None,
    };

    for arguments in [
        ad_hoc(None, Some(ProviderProtocol::ChatCompletions)),
        ad_hoc(Some("http://127.0.0.1:9/v1"), None),
        ad_hoc(Some("   "), Some(ProviderProtocol::ChatCompletions)),
    ] {
        let error = error_of(provider_test(&space.context(), &admin, arguments).await);
        assert_eq!(error.code(), ErrorCode::InvalidArgument);
    }

    // The ad-hoc path needs the same authority as a preview: a Member may only
    // reach it while the Space allows Personal Providers.
    space
        .state
        .write()
        .unwrap()
        .allow_personal_providers_setting = Some(false);
    let member = account(false);
    let error = error_of(
        provider_test(
            &space.context(),
            &member,
            ad_hoc(
                Some("http://127.0.0.1:9/v1"),
                Some(ProviderProtocol::ChatCompletions),
            ),
        )
        .await,
    );
    assert_eq!(error.code(), ErrorCode::Forbidden);
    space
        .state
        .write()
        .unwrap()
        .allow_personal_providers_setting = Some(true);
    let outcome = provider_test(
        &space.context(),
        &member,
        ad_hoc(Some("not-a-url"), Some(ProviderProtocol::ChatCompletions)),
    )
    .await
    .unwrap();
    assert_eq!(outcome.result["ok"], json!(false));

    // A blank key is allowed: the request is sent without a credential.
    let outcome = provider_test(
        &space.context(),
        &admin,
        ad_hoc(Some("not-a-url"), Some(ProviderProtocol::ChatCompletions)),
    )
    .await
    .unwrap();
    assert_eq!(outcome.result["ok"], json!(false));
    assert_eq!(outcome.result["error_kind"], json!("network"));
    assert!(outcome.committed.is_none());
    assert!(outcome.events.is_empty());
}

#[tokio::test]
async fn a_provider_created_with_a_name_keeps_it_across_replay() {
    let space = TestSpace::open().await;
    let (admin, _member) = seed_accounts(&space).await;

    let (provider, _models) = add_provider_with_name(
        &space,
        &admin,
        "provider-add:named",
        "http://127.0.0.1:9/v1",
        &["fast"],
        Some("  Atlas  "),
    )
    .await;
    assert_eq!(provider_of(&space, provider).name.as_deref(), Some("Atlas"));
    assert_eq!(
        replay(&space).await.providers[&provider].name.as_deref(),
        Some("Atlas")
    );
    let second = provider_add(
        &space.context(),
        &admin,
        Id::new(),
        "provider-add:named-second".to_owned(),
        ProviderAdd {
            declarations: vec![ModelDeclaration {
                name: "later".to_owned(),
                overrides: ModelOverrides::default(),
            }],
            metadata_vendor: None,
            protocol: ProviderProtocol::ChatCompletions,
            base_url: "http://127.0.0.1:10/v1".to_owned(),
            api_key: "sk-test".to_owned(),
            models: Vec::new(),
            default_model: Some("later".to_owned()),
            thinking: None,
            vendor: None,
            discover: false,
            selected_models: Vec::new(),
            personal: false,
            name: Some("Second".to_owned()),
        },
    )
    .await
    .unwrap();
    assert_eq!(
        event_of(&second, EventKind::ProviderAdded).data["name"],
        json!("Second")
    );
    let second_provider: Id = serde_json::from_value(second.result["provider"].clone()).unwrap();
    assert_eq!(
        replay(&space).await.providers[&second_provider]
            .name
            .as_deref(),
        Some("Second")
    );

    // A blank name is no name; the event omits the field.
    let unnamed = provider_add(
        &space.context(),
        &admin,
        Id::new(),
        "provider-add:blank-name".to_owned(),
        ProviderAdd {
            declarations: vec![ModelDeclaration {
                name: "plain".to_owned(),
                overrides: ModelOverrides::default(),
            }],
            metadata_vendor: None,
            protocol: ProviderProtocol::ChatCompletions,
            base_url: "http://127.0.0.1:11/v1".to_owned(),
            api_key: "sk-test".to_owned(),
            models: Vec::new(),
            default_model: Some("plain".to_owned()),
            thinking: None,
            vendor: None,
            discover: false,
            selected_models: Vec::new(),
            personal: false,
            name: Some("   ".to_owned()),
        },
    )
    .await
    .unwrap();
    assert!(
        event_of(&unnamed, EventKind::ProviderAdded)
            .data
            .get("name")
            .is_none(),
        "a blank creation name records no name"
    );
    assert!(unnamed.result.get("name").is_none());
    let unnamed_provider: Id = serde_json::from_value(unnamed.result["provider"].clone()).unwrap();
    assert_eq!(provider_of(&space, unnamed_provider).name, None);

    // A catalog connection records its creation name too.
    let connected = provider_connect(
        &space.context(),
        &admin,
        Id::new(),
        "provider-connect:named".to_owned(),
        ProviderConnect {
            vendor: "openai".to_owned(),
            api_key: "sk-test".to_owned(),
            base_url: Some("http://127.0.0.1:12/v1".to_owned()),
            protocol: None,
            thinking: None,
            personal: false,
            name: Some("Catalog".to_owned()),
        },
    )
    .await
    .unwrap();
    assert_eq!(
        event_of(&connected, EventKind::ProviderAdded).data["name"],
        json!("Catalog")
    );
    let connected_provider: Id =
        serde_json::from_value(connected.result["provider"].clone()).unwrap();
    assert_eq!(
        replay(&space).await.providers[&connected_provider]
            .name
            .as_deref(),
        Some("Catalog")
    );

    // A name beyond the limit is refused before anything is recorded.
    let before = space.store.last_seq().await.unwrap();
    let error = error_of(
        provider_add(
            &space.context(),
            &admin,
            Id::new(),
            "provider-add:long-name".to_owned(),
            ProviderAdd {
                declarations: vec![ModelDeclaration {
                    name: "long".to_owned(),
                    overrides: ModelOverrides::default(),
                }],
                metadata_vendor: None,
                protocol: ProviderProtocol::ChatCompletions,
                base_url: "http://127.0.0.1:13/v1".to_owned(),
                api_key: "sk-test".to_owned(),
                models: Vec::new(),
                default_model: Some("long".to_owned()),
                thinking: None,
                vendor: None,
                discover: false,
                selected_models: Vec::new(),
                personal: false,
                name: Some("x".repeat(81)),
            },
        )
        .await,
    );
    assert_eq!(error.code(), ErrorCode::InvalidArgument);
    assert!(
        error.message().contains("too long"),
        "the refusal names the limit: {error}"
    );
    assert_eq!(space.store.last_seq().await.unwrap(), before);
}

#[tokio::test]
async fn a_custom_provider_edit_adds_and_removes_models_in_one_command() {
    let space = TestSpace::open().await;
    let (admin, _member) = seed_accounts(&space).await;
    let (provider, models) = add_provider(
        &space,
        &admin,
        "provider-add:list-edit",
        "http://127.0.0.1:9/v1",
        &["fast", "slow"],
    )
    .await;
    let (fast, slow) = (models[0], models[1]);
    model_set(
        &space.context(),
        &admin,
        Id::new(),
        "model-set:keep-on-list-edit".to_owned(),
        ModelSet {
            model: fast,
            overrides: ModelOverrides {
                context_limit: Some(4_321),
                ..ModelOverrides::default()
            },
        },
    )
    .await
    .unwrap();

    let edited = provider_edit(
        &space.context(),
        &admin,
        Id::new(),
        "provider-edit:list".to_owned(),
        ProviderEdit {
            api_key: None,
            provider,
            name: None,
            enabled: None,
            base_url: None,
            protocol: None,
            metadata_vendor: None,
            add_models: vec![ModelDeclaration {
                name: "third".to_owned(),
                overrides: ModelOverrides::default(),
            }],
            remove_models: vec!["slow".to_owned()],
        },
    )
    .await
    .unwrap();
    assert_eq!(
        edited.events.len(),
        1,
        "a pure Model list edit writes one event"
    );
    let event = event_of(&edited, EventKind::ProviderModelsUpdated);
    assert_eq!(event.data["default_model"], json!(fast));
    let ids = recorded_model_ids(&edited);
    assert_eq!(ids.len(), 2);
    assert_eq!(ids[0], fast, "the recorded Model keeps its identity");
    let third = recorded_model_id(&edited, "third");
    assert_eq!(ids[1], third);
    assert_eq!(
        recorded_model_entry(&edited, fast)["overrides"]["context_limit"],
        json!(4_321),
        "an unmentioned Model keeps its overrides"
    );
    assert_eq!(edited.result["provider"], json!(provider));
    assert_eq!(edited.result["models"].as_array().unwrap().len(), 2);
    assert!(!space.state.read().unwrap().models.contains_key(&slow));
    assert_eq!(model_of(&space, third).name, "third");
    let replayed = replay(&space).await;
    assert!(!replayed.models.contains_key(&slow));
    assert_eq!(replayed.models[&third].name, "third");
    assert_eq!(
        replayed.models[&fast].overrides,
        Some(ModelOverrides {
            context_limit: Some(4_321),
            ..ModelOverrides::default()
        })
    );
    assert_eq!(
        replayed.models[&fast].is_default,
        Some(fast) == replayed.default_model().map(|model| model.id)
    );

    // A Provider field edit and a Model list edit share one command and land
    // as `[ProviderUpdated, ProviderModelsUpdated]`.
    let fourth = "fourth".to_owned();
    let renamed = provider_edit(
        &space.context(),
        &admin,
        Id::new(),
        "provider-edit:name-and-list".to_owned(),
        ProviderEdit {
            api_key: None,
            provider,
            name: Some("Atlas".to_owned()),
            enabled: None,
            base_url: None,
            protocol: None,
            metadata_vendor: None,
            add_models: vec![ModelDeclaration {
                name: fourth.clone(),
                overrides: ModelOverrides::default(),
            }],
            remove_models: Vec::new(),
        },
    )
    .await
    .unwrap();
    assert_eq!(
        renamed
            .events
            .iter()
            .map(|event| event.kind)
            .collect::<Vec<_>>(),
        vec![EventKind::ProviderUpdated, EventKind::ProviderModelsUpdated]
    );
    assert_eq!(renamed.result["name"], json!("Atlas"));
    assert_eq!(renamed.result["models"].as_array().unwrap().len(), 3);
    assert_eq!(provider_of(&space, provider).name.as_deref(), Some("Atlas"));
    assert_eq!(
        recorded_model_id(&renamed, &fourth),
        model_of_by_name(&space, &fourth)
    );
}

/// Finds one Model of the projected Space by its Provider-side name.
fn model_of_by_name(space: &TestSpace, name: &str) -> Id {
    space
        .state
        .read()
        .unwrap()
        .models
        .values()
        .find(|model| model.name == name)
        .map(|model| model.id)
        .unwrap_or_else(|| panic!("no Model named {name:?}"))
}

#[tokio::test]
async fn a_provider_model_list_edit_refuses_catalog_providers_defaults_and_empty_lists() {
    let space = TestSpace::open().await;
    let (admin, member) = seed_accounts(&space).await;
    let (provider, models) = add_provider(
        &space,
        &admin,
        "provider-add:list-refusals",
        "http://127.0.0.1:9/v1",
        &["fast", "slow"],
    )
    .await;
    let (fast, slow) = (models[0], models[1]);
    let before = space.store.last_seq().await.unwrap();
    let edit = |provider: Id,
                add_models: Vec<ModelDeclaration>,
                remove_models: Vec<String>|
     -> ProviderEdit {
        ProviderEdit {
            api_key: None,
            provider,
            name: None,
            enabled: None,
            base_url: None,
            protocol: None,
            metadata_vendor: None,
            add_models,
            remove_models,
        }
    };
    let added = |name: &str| ModelDeclaration {
        name: name.to_owned(),
        overrides: ModelOverrides::default(),
    };

    // The Space's default Model cannot be removed.
    let error = error_of(
        provider_edit(
            &space.context(),
            &admin,
            Id::new(),
            "provider-edit:remove-default".to_owned(),
            edit(provider, Vec::new(), vec!["fast".to_owned()]),
        )
        .await,
    );
    assert_eq!(error.code(), ErrorCode::InvalidArgument);
    assert!(
        error.message().contains("default Model"),
        "the refusal names the default: {error}"
    );

    // A name the Provider does not offer, a name it already offers, and a
    // name both added and removed are all refused.
    for (fingerprint, arguments) in [
        (
            "provider-edit:remove-unknown",
            edit(provider, Vec::new(), vec!["ghost".to_owned()]),
        ),
        (
            "provider-edit:add-existing",
            edit(provider, vec![added("slow")], Vec::new()),
        ),
        (
            "provider-edit:add-and-remove",
            edit(provider, vec![added("new")], vec!["new".to_owned()]),
        ),
    ] {
        let error = error_of(
            provider_edit(
                &space.context(),
                &admin,
                Id::new(),
                fingerprint.to_owned(),
                arguments,
            )
            .await,
        );
        assert_eq!(error.code(), ErrorCode::InvalidArgument, "{fingerprint}");
    }
    assert_eq!(
        space.store.last_seq().await.unwrap(),
        before,
        "no refused list edit writes an event"
    );
    assert_eq!(model_of(&space, fast).name, "fast");
    assert_eq!(model_of(&space, slow).name, "slow");

    // A Personal Provider may not remove its last Model.
    let (personal, personal_models) =
        add_personal_provider(&space, &admin, "http://127.0.0.1:11/v1").await;
    let error = error_of(
        provider_edit(
            &space.context(),
            &admin,
            Id::new(),
            "provider-edit:personal-empty".to_owned(),
            edit(personal, Vec::new(), vec!["mine".to_owned()]),
        )
        .await,
    );
    assert_eq!(error.code(), ErrorCode::InvalidArgument);
    assert!(
        error.message().contains("at least one Model"),
        "the refusal keeps a Model list non-empty: {error}"
    );
    assert!(
        space
            .state
            .read()
            .unwrap()
            .models
            .contains_key(&personal_models[0])
    );

    // A Member cannot change the Admin's Provider list.
    let error = error_of(
        provider_edit(
            &space.context(),
            &member,
            Id::new(),
            "provider-edit:member-list".to_owned(),
            edit(provider, vec![added("member-model")], Vec::new()),
        )
        .await,
    );
    assert_eq!(error.code(), ErrorCode::Forbidden);

    // A catalog Provider takes its Models from the catalog.
    let catalog_provider = Id::new();
    let catalog_model = Id::new();
    space
        .record(
            Id::new(),
            "catalog-provider-for-list-edit",
            vec![EventDraft::new(
                EventKind::ProviderAdded,
                Author::User(admin.id),
                json!({
                    "provider": catalog_provider,
                    "protocol": "chat_completions",
                    "base_url": "https://api.openai.com/v1",
                    "models": [{
                        "id": catalog_model,
                        "name": "gpt-4o",
                        "context_limit": 1000,
                        "max_output": 100,
                        "reads_images": false,
                        "thinks": false,
                        "thinking_levels": [],
                    }],
                    "default_model": catalog_model,
                    "vendor": "openai",
                }),
            )],
            json!({}),
        )
        .await;
    let error = error_of(
        provider_edit(
            &space.context(),
            &admin,
            Id::new(),
            "provider-edit:catalog-list".to_owned(),
            edit(catalog_provider, vec![added("custom-model")], Vec::new()),
        )
        .await,
    );
    assert_eq!(error.code(), ErrorCode::InvalidArgument);
    assert!(
        error.message().contains("catalog Provider"),
        "the refusal names the catalog: {error}"
    );
}

#[tokio::test]
async fn model_set_enabled_changes_several_models_in_one_event_and_keeps_the_default() {
    let space = TestSpace::open().await;
    let (admin, member) = seed_accounts(&space).await;
    let (provider, models) = add_provider(
        &space,
        &admin,
        "provider-add:bulk-state",
        "http://127.0.0.1:9/v1",
        &["fast", "slow", "third"],
    )
    .await;
    let [fast, slow, third] = [models[0], models[1], models[2]];
    let before = space.store.last_seq().await.unwrap();
    let paused = model_set_enabled(
        &space.context(),
        &admin,
        Id::new(),
        "model-set-enabled:pause".to_owned(),
        ModelSetEnabled {
            provider,
            models: vec![slow, third, fast, slow],
            enabled: false,
        },
    )
    .await
    .unwrap();
    assert_eq!(
        space.store.last_seq().await.unwrap(),
        before.next().unwrap(),
        "the whole batch writes one event"
    );
    assert_eq!(paused.events.len(), 1);
    let event = event_of(&paused, EventKind::ProviderModelsUpdated);
    assert_eq!(event.data["default_model"], json!(fast));
    assert_eq!(paused.result["kept_enabled"], json!([fast]));
    for model in [slow, third] {
        let recorded = recorded_model_entry(&paused, model);
        assert_eq!(
            recorded["overrides"]["enabled"],
            json!(false),
            "the event records the Model's new state"
        );
    }
    assert_eq!(
        model_of(&space, fast)
            .overrides
            .and_then(|overrides| overrides.enabled),
        None,
        "the default Model stays enabled"
    );
    assert_eq!(
        model_of(&space, slow)
            .overrides
            .and_then(|overrides| overrides.enabled),
        Some(false)
    );

    // Resuming clears the pause instead of keeping a redundant override.
    let resumed = model_set_enabled(
        &space.context(),
        &admin,
        Id::new(),
        "model-set-enabled:resume".to_owned(),
        ModelSetEnabled {
            provider,
            models: vec![slow, third],
            enabled: true,
        },
    )
    .await
    .unwrap();
    assert_eq!(resumed.result["kept_enabled"], json!([]));
    assert_eq!(model_of(&space, slow).overrides, None);
    assert_eq!(model_of(&space, third).overrides, None);
    assert_eq!(
        replay(&space).await.models[&third].overrides,
        None,
        "the record replays the resume"
    );

    // The default alone stays untouched and is reported, not refused.
    let protected = model_set_enabled(
        &space.context(),
        &admin,
        Id::new(),
        "model-set-enabled:protect-default".to_owned(),
        ModelSetEnabled {
            provider,
            models: vec![fast],
            enabled: false,
        },
    )
    .await
    .unwrap();
    assert_eq!(protected.result["kept_enabled"], json!([fast]));
    assert_eq!(model_of(&space, fast).overrides, None);

    // An empty batch, an unknown Model, another Provider's Model, and a
    // Member are all refused without writing.
    let (_other_provider, other_models) = add_provider(
        &space,
        &admin,
        "provider-add:bulk-state-other",
        "http://127.0.0.1:10/v1",
        &["other"],
    )
    .await;
    let (member_provider, _member_models) =
        add_personal_provider(&space, &member, "http://127.0.0.1:11/v1").await;
    let (admin_personal, admin_personal_models) =
        add_personal_provider(&space, &admin, "http://127.0.0.1:12/v1").await;
    assert_eq!(provider_of(&space, admin_personal).owner, Some(admin.id));
    let before = space.store.last_seq().await.unwrap();
    for (index, (account, arguments, code)) in [
        (
            &admin,
            ModelSetEnabled {
                provider,
                models: Vec::new(),
                enabled: false,
            },
            ErrorCode::InvalidArgument,
        ),
        (
            &admin,
            ModelSetEnabled {
                provider,
                models: vec![Id::new()],
                enabled: false,
            },
            ErrorCode::NotFound,
        ),
        (
            &admin,
            ModelSetEnabled {
                provider,
                models: vec![other_models[0]],
                enabled: false,
            },
            ErrorCode::InvalidArgument,
        ),
        (
            &member,
            ModelSetEnabled {
                provider,
                models: vec![slow],
                enabled: false,
            },
            ErrorCode::Forbidden,
        ),
        (
            &member,
            ModelSetEnabled {
                provider: member_provider,
                models: vec![admin_personal_models[0]],
                enabled: false,
            },
            ErrorCode::NotFound,
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let error = error_of(
            model_set_enabled(
                &space.context(),
                account,
                Id::new(),
                format!("model-set-enabled:refused:{index}"),
                arguments,
            )
            .await,
        );
        assert_eq!(error.code(), code);
    }
    assert_eq!(
        space.store.last_seq().await.unwrap(),
        before,
        "no refused batch writes an event"
    );
}
