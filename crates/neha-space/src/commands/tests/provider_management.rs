//! Provider edits and Model enable/disable through the command handlers.
//!
//! The handler writes one `neha.provider.updated` event for an edit and a
//! `neha.provider.models_updated` event for a Model change, so each test also
//! reads the recorded payload and replays it into a fresh `State`.

use neha::id::Id;
use neha::seq::Seq;
use neha::surface::{
    ModelDeclaration, ModelOverrides, ModelSet, ProviderAdd, ProviderEdit, ProviderProtocol,
    Thinking, ThinkingOverride,
};

use super::super::providers::try_load_deployment_catalog;
use super::super::{
    effective_space_default_model_id, model_default, model_list, model_set, provider_add,
    provider_edit, provider_list, provider_refresh,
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
