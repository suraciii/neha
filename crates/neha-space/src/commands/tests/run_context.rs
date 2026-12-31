//! `run_context` command contracts through the real command dispatcher.

use std::sync::Arc;

use neha::surface::CommandCall;
use neha_record::state::UserView;
use neha_record_sql::store::{AppendRequest, RunMetadataWrite};

use super::super::{self as commands, ApiError};
use super::test_support::*;
use crate::identity::Account;
use crate::seam::{BoxFuture, DelegatedModels, DeploymentModelCatalog, DeploymentModelRuntime};

struct Fixture {
    space: TestSpace,
    owner: Account,
    bot: Id,
    chat: Id,
    message: Id,
}

async fn append(space: &TestSpace, drafts: Vec<EventDraft>, metadata: Option<RunMetadataWrite>) {
    let mut request = AppendRequest::new(Id::new(), "run-context-fixture".to_owned(), drafts)
        .with_result(json!({}));
    if let Some(metadata) = metadata {
        request = request.with_run_metadata(metadata);
    }
    space.plane.store.append(request).await.unwrap();
}

async fn open_fixture(space: TestSpace) -> Fixture {
    let owner = account(true);
    let bot = Id::new();
    let chat = Id::new();
    let message = Id::new();
    let computer = Id::new();
    append(
        &space,
        vec![
            EventDraft::new(
                EventKind::UserJoined,
                Author::User(owner.id),
                json!({"display_name": owner.display_name, "is_admin": true}),
            ),
            EventDraft::new(
                EventKind::ComputerCreated,
                Author::User(owner.id),
                json!({
                    "computer": computer,
                    "owner": owner.id,
                    "kind": "hosted",
                    "workspace": "/tmp/workspace",
                }),
            ),
            EventDraft::new(
                EventKind::BotCreated,
                Author::User(owner.id),
                json!({
                    "bot": bot,
                    "owner": owner.id,
                    "name": "Scout",
                    "computer": computer,
                    "chat": chat,
                }),
            ),
            EventDraft::new(
                EventKind::ChatCreated,
                Author::User(owner.id),
                json!({"chat": chat, "owner": owner.id, "bot": bot}),
            ),
            EventDraft::new(
                EventKind::MessageAdded,
                Author::User(owner.id),
                json!({"message": message, "chat": chat, "text": "hello"}),
            ),
        ],
        None,
    )
    .await;
    Fixture {
        space,
        owner,
        bot,
        chat,
        message,
    }
}

impl Fixture {
    fn model_metadata(&self, run: Id, model_name: &str) -> RunMetadataWrite {
        RunMetadataWrite {
            run,
            model_name: model_name.to_owned(),
            thinking_level: None,
        }
    }

    async fn start_run(&self, model_name: Option<&str>) -> Id {
        self.start_run_with(model_name, None).await
    }

    async fn start_run_with(&self, model_name: Option<&str>, subagent: Option<(Id, &str)>) -> Id {
        let run = Id::new();
        let command = Id::new();
        let mut queued = json!({
            "run": run,
            "chat": self.chat,
            "bot": self.bot,
            "command": command,
            "message": self.message,
            "settles_command": false,
        });
        let mut started = json!({
            "run": run,
            "chat": self.chat,
            "bot": self.bot,
            "command": command,
            "message": self.message,
        });
        if let Some((subagent, input)) = subagent {
            queued["origin"] = json!("subagent");
            queued["subagent"] = json!(subagent);
            queued["subagent_title"] = json!("Research");
            queued["subagent_parent"] = json!(Id::new());
            queued["input"] = json!(input);
            started["subagent"] = json!(subagent);
        }
        append(
            &self.space,
            vec![
                EventDraft::new(EventKind::RunQueued, Author::Bot(self.bot), queued)
                    .acting(self.owner.id),
                EventDraft::new(EventKind::RunStarted, Author::Bot(self.bot), started)
                    .acting(self.owner.id),
            ],
            model_name.map(|name| self.model_metadata(run, name)),
        )
        .await;
        run
    }

    async fn add_step(
        &self,
        run: Id,
        step: u32,
        usage: neha::usage::Usage,
        tool_calls: u32,
        model_name: Option<&str>,
    ) {
        append(
            &self.space,
            vec![
                EventDraft::new(
                    EventKind::RunStep,
                    Author::Bot(self.bot),
                    json!({
                        "run": run,
                        "step": step,
                        "usage": usage,
                        "tool_calls": tool_calls,
                    }),
                )
                .acting(self.owner.id),
            ],
            model_name.map(|name| self.model_metadata(run, name)),
        )
        .await;
    }

    async fn add_action(&self, run: Id, step: u32, tool: &str, output: &str) {
        let action = Id::new();
        append(
            &self.space,
            vec![
                EventDraft::new(
                    EventKind::ActionStarted,
                    Author::Bot(self.bot),
                    json!({
                        "run": run,
                        "step": step,
                        "action": action,
                        "tool": tool,
                        "arguments": {"command": "echo hi"},
                    }),
                )
                .acting(self.owner.id),
                EventDraft::new(
                    EventKind::ActionFinished,
                    Author::Bot(self.bot),
                    json!({
                        "run": run,
                        "step": step,
                        "action": action,
                        "tool": tool,
                        "status": "succeeded",
                        "output": output,
                    }),
                )
                .acting(self.owner.id),
            ],
            None,
        )
        .await;
    }

    async fn finish(&self, run: Id, status: &str) {
        append(
            &self.space,
            vec![
                EventDraft::new(
                    EventKind::RunFinished,
                    Author::Bot(self.bot),
                    json!({
                        "run": run,
                        "status": status,
                        "reply": null,
                        "usage": null,
                        "error": null,
                    }),
                )
                .acting(self.owner.id),
            ],
            None,
        )
        .await;
    }

    fn install_model(&self, name: &str, limit: u32) -> Id {
        let provider_id = Id::new();
        let model_id = Id::new();
        let provider: ProviderView = serde_json::from_value(json!({
            "id": provider_id,
            "protocol": "chat_completions",
            "base_url": "http://127.0.0.1:9/v1",
            "enabled": true,
            "scope": "space",
        }))
        .unwrap();
        let model: ModelView = serde_json::from_value(json!({
            "id": model_id,
            "provider": provider_id,
            "name": name,
            "context_limit": limit,
            "max_output": 100,
            "reads_images": false,
            "thinks": false,
            "tools": true,
            "scope": "space",
            "is_default": false,
        }))
        .unwrap();
        let mut state = self.space.plane.state.write().unwrap();
        state.providers.insert(provider_id, provider);
        state.models.insert(model_id, model);
        model_id
    }

    async fn call(&self, caller: &Account, run: Id) -> Result<serde_json::Value, ApiError> {
        let session = crate::identity::Session {
            id: Id::new(),
            kind: "cli".to_owned(),
            name: String::new(),
            created_at: 0,
            last_seen: 0,
            credential_source: None,
            channel_kind: None,
        };
        commands::execute(
            &self.space.context(),
            caller,
            &session,
            Id::new(),
            CommandCall::RunContext { run },
        )
        .await
        .map(|outcome| outcome.result)
    }
}

fn input_usage(uncached: u64, cache_read: u64, cache_write: u64) -> neha::usage::Usage {
    neha::usage::Usage {
        uncached_input: uncached,
        cache_read,
        cache_write,
        output: 5_000,
        reasoning: 1_000,
        web_search_requests: 0,
    }
}

fn context_of(value: &serde_json::Value) -> Option<&serde_json::Value> {
    value.get("context").filter(|context| !context.is_null())
}

fn assert_conserved(context: &serde_json::Value, expected_used: u64) {
    let used = context["used"].as_u64().unwrap();
    let fixed = context["fixed"].as_u64().unwrap();
    let memory = context["memory"].as_u64().unwrap();
    let conversation = context["conversation"].as_u64().unwrap();
    let actions = context["actions"].as_u64().unwrap();
    assert_eq!(used, expected_used, "{context}");
    assert_eq!(fixed + memory + conversation + actions, used, "{context}");
}

#[tokio::test]
async fn an_active_run_reports_a_conserved_breakdown_from_its_last_usage_step() {
    let fixture = open_fixture(TestSpace::open().await).await;
    let model = fixture.install_model("test-model", 128_000);
    {
        let mut state = fixture.space.plane.state.write().unwrap();
        state.bots.get_mut(&fixture.bot).unwrap().model = Some(model);
    }
    let run = fixture.start_run(Some("test-model")).await;
    fixture
        .add_action(run, 1, "shell", "first action output")
        .await;
    fixture
        .add_step(run, 1, input_usage(300, 100, 0), 1, Some("test-model"))
        .await;
    fixture
        .add_step(run, 2, input_usage(300, 150, 50), 0, Some("test-model"))
        .await;
    // The Run's aggregate usage includes both Steps; the context must use
    // only the last Step's 500 input tokens.
    let shown = fixture.call(&fixture.owner, run).await.unwrap();
    assert_eq!(shown["run"], json!(run));
    let context = context_of(&shown).expect("the active Run reports context");
    assert_eq!(context["step"], json!(2));
    assert_eq!(context["limit"], json!(128_000));
    assert_conserved(context, 500);
    assert!(context["fixed"].as_u64().unwrap() > 0);
    assert!(context["conversation"].as_u64().unwrap() > 0);
    assert!(context["actions"].as_u64().unwrap() > 0);
}

#[tokio::test]
async fn a_completed_projected_run_reports_its_last_usage_step() {
    let fixture = open_fixture(TestSpace::open().await).await;
    fixture.install_model("test-model", 64_000);
    let run = fixture.start_run(Some("test-model")).await;
    fixture
        .add_step(run, 1, input_usage(100, 0, 0), 0, Some("test-model"))
        .await;
    fixture
        .add_step(run, 2, input_usage(400, 100, 0), 0, Some("test-model"))
        .await;
    fixture.finish(run, "succeeded").await;
    // Evict the terminal Run from Hot state so the command reads the
    // projected Run and its stored metadata.
    fixture.space.plane.state.write().unwrap().runs.remove(&run);
    let shown = fixture.call(&fixture.owner, run).await.unwrap();
    let context = context_of(&shown).expect("the completed Run reports context");
    assert_eq!(context["step"], json!(2));
    assert_eq!(context["limit"], json!(64_000));
    assert_conserved(context, 500);
}

#[tokio::test]
async fn a_subagent_run_reports_its_own_input_and_breakdown() {
    let fixture = open_fixture(TestSpace::open().await).await;
    fixture.install_model("test-model", 128_000);
    let subagent = Id::new();
    let run = fixture
        .start_run_with(Some("test-model"), Some((subagent, "Find the receipt")))
        .await;
    fixture
        .add_step(run, 1, input_usage(20_000, 5_000, 0), 0, Some("test-model"))
        .await;
    append(
        &fixture.space,
        vec![
            EventDraft::new(
                EventKind::RunReply,
                Author::Bot(fixture.bot),
                json!({
                    "run": run,
                    "step": 1,
                    "content": "Found the receipt",
                    "calls": [],
                    "usage": null,
                }),
            )
            .acting(fixture.owner.id),
        ],
        None,
    )
    .await;
    fixture.finish(run, "succeeded").await;
    let shown = fixture.call(&fixture.owner, run).await.unwrap();
    let context = context_of(&shown).expect("the Subagent Run reports context");
    assert_eq!(context["step"], json!(1));
    assert_eq!(context["limit"], json!(128_000));
    assert_conserved(context, 25_000);
    assert!(context["conversation"].as_u64().unwrap() > 0);
}

#[tokio::test]
async fn missing_metadata_or_step_usage_returns_no_context() {
    let fixture = open_fixture(TestSpace::open().await).await;
    fixture.install_model("test-model", 64_000);

    // No stored metadata: fail closed even with a measured Step.
    let without_metadata = fixture.start_run(None).await;
    fixture
        .add_step(without_metadata, 1, input_usage(100, 0, 0), 0, None)
        .await;
    let shown = fixture
        .call(&fixture.owner, without_metadata)
        .await
        .unwrap();
    assert!(context_of(&shown).is_none(), "{shown}");

    // Queued / started with no Step usage: fail closed.
    let without_usage = fixture.start_run(Some("test-model")).await;
    let shown = fixture.call(&fixture.owner, without_usage).await.unwrap();
    assert!(context_of(&shown).is_none(), "{shown}");

    // A zero-input Step is not measurable either.
    let zero_usage = fixture.start_run(Some("test-model")).await;
    fixture
        .add_step(
            zero_usage,
            1,
            neha::usage::Usage {
                output: 100,
                ..neha::usage::Usage::default()
            },
            0,
            Some("test-model"),
        )
        .await;
    let shown = fixture.call(&fixture.owner, zero_usage).await.unwrap();
    assert!(context_of(&shown).is_none(), "{shown}");
}

#[tokio::test]
async fn zero_or_ambiguous_limits_return_no_context() {
    let fixture = open_fixture(TestSpace::open().await).await;
    fixture.install_model("test-model", 0);
    let zero_limit = fixture.start_run(Some("test-model")).await;
    fixture
        .add_step(zero_limit, 1, input_usage(100, 0, 0), 0, Some("test-model"))
        .await;
    let shown = fixture.call(&fixture.owner, zero_limit).await.unwrap();
    assert!(context_of(&shown).is_none(), "{shown}");

    // Two same-name Space Models with different limits are ambiguous.
    let fixture = open_fixture(TestSpace::open().await).await;
    fixture.install_model("test-model", 64_000);
    fixture.install_model("test-model", 128_000);
    let ambiguous = fixture.start_run(Some("test-model")).await;
    fixture
        .add_step(ambiguous, 1, input_usage(100, 0, 0), 0, Some("test-model"))
        .await;
    let shown = fixture.call(&fixture.owner, ambiguous).await.unwrap();
    assert!(context_of(&shown).is_none(), "{shown}");
}

#[tokio::test]
async fn an_outsider_gets_not_found_and_another_users_personal_model_does_not_leak() {
    let fixture = open_fixture(TestSpace::open().await).await;
    let run = fixture.start_run(Some("test-model")).await;
    fixture
        .add_step(run, 1, input_usage(100, 0, 0), 0, Some("test-model"))
        .await;
    let outsider = account(false);
    fixture.space.plane.state.write().unwrap().users.insert(
        outsider.id,
        UserView {
            id: outsider.id,
            display_name: outsider.display_name.clone(),
            role: outsider.role,
            authenticator: false,
        },
    );
    let refused = fixture.call(&outsider, run).await.unwrap_err();
    assert_eq!(refused.code(), ErrorCode::NotFound);

    // Another Account's Personal Model with the same name must not supply a
    // limit to this Run.
    let other = Id::new();
    let provider_id = Id::new();
    let model_id = Id::new();
    let provider: ProviderView = serde_json::from_value(json!({
        "id": provider_id,
        "protocol": "chat_completions",
        "base_url": "http://127.0.0.1:9/v1",
        "enabled": true,
        "owner": other,
        "scope": "personal",
    }))
    .unwrap();
    let model: ModelView = serde_json::from_value(json!({
        "id": model_id,
        "provider": provider_id,
        "name": "test-model",
        "context_limit": 64_000,
        "max_output": 100,
        "reads_images": false,
        "thinks": false,
        "tools": true,
        "scope": "personal",
        "is_default": false,
    }))
    .unwrap();
    {
        let mut state = fixture.space.plane.state.write().unwrap();
        state.providers.insert(provider_id, provider);
        state.models.insert(model_id, model);
    }
    let shown = fixture.call(&fixture.owner, run).await.unwrap();
    assert!(context_of(&shown).is_none(), "{shown}");
}

struct DeploymentStub {
    catalog: DeploymentModelCatalog,
}

impl DelegatedModels for DeploymentStub {
    fn catalog(
        &self,
        _space_id: Id,
        _subject: Option<String>,
    ) -> BoxFuture<'_, Result<DeploymentModelCatalog, String>> {
        let catalog = self.catalog.clone();
        Box::pin(async move { Ok(catalog) })
    }

    fn resolve_runtime(
        &self,
        _space_id: Id,
        _model_id: Id,
    ) -> BoxFuture<'_, Result<Option<DeploymentModelRuntime>, String>> {
        Box::pin(async { Ok(None) })
    }

    fn account_credit(
        &self,
        _space_id: Id,
        _subject: Option<String>,
    ) -> BoxFuture<'_, Result<Option<neha::surface::AccountCreditSummary>, String>> {
        Box::pin(async { Ok(None) })
    }

    fn record_debit(
        &self,
        _debit: crate::seam::DeploymentUsageDebit,
    ) -> BoxFuture<'_, Result<(), String>> {
        Box::pin(async { Ok(()) })
    }
}

#[tokio::test]
async fn a_deployment_model_limit_resolves_from_the_deployment_catalog() {
    let provider_id = Id::new();
    let model_id = Id::new();
    let provider: ProviderView = serde_json::from_value(json!({
        "id": provider_id,
        "protocol": "chat_completions",
        "base_url": "http://127.0.0.1:9/v1",
        "enabled": true,
        "scope": "deployment",
    }))
    .unwrap();
    let model: ModelView = serde_json::from_value(json!({
        "id": model_id,
        "provider": provider_id,
        "name": "deployment-model",
        "context_limit": 200_000,
        "max_output": 100,
        "reads_images": false,
        "thinks": false,
        "tools": true,
        "scope": "deployment",
        "is_default": true,
    }))
    .unwrap();
    let delegated: Arc<dyn DelegatedModels> = Arc::new(DeploymentStub {
        catalog: DeploymentModelCatalog {
            providers: vec![provider],
            models: vec![model],
            default_model_id: Some(model_id),
            funded: true,
            ever_funded: true,
            web_search: Default::default(),
        },
    });
    let space = TestSpace::builder()
        .delegated_models(delegated)
        .open()
        .await;
    let fixture = open_fixture(space).await;
    {
        let mut state = fixture.space.plane.state.write().unwrap();
        state.bots.get_mut(&fixture.bot).unwrap().model = Some(model_id);
    }
    let run = fixture.start_run(Some("deployment-model")).await;
    fixture
        .add_step(run, 1, input_usage(100, 0, 0), 0, Some("deployment-model"))
        .await;
    let shown = fixture.call(&fixture.owner, run).await.unwrap();
    let context = context_of(&shown).expect("the Deployment limit resolves");
    assert_eq!(context["limit"], json!(200_000));
    assert_conserved(context, 100);
}

#[tokio::test]
async fn a_queued_run_and_an_unknown_run_hide_the_context() {
    let fixture = open_fixture(TestSpace::open().await).await;
    fixture.install_model("test-model", 64_000);
    let queued = Id::new();
    append(
        &fixture.space,
        vec![
            EventDraft::new(
                EventKind::RunQueued,
                Author::Bot(fixture.bot),
                json!({
                    "run": queued,
                    "chat": fixture.chat,
                    "bot": fixture.bot,
                    "command": Id::new(),
                    "message": fixture.message,
                    "settles_command": false,
                }),
            )
            .acting(fixture.owner.id),
        ],
        Some(fixture.model_metadata(queued, "test-model")),
    )
    .await;
    let shown = fixture.call(&fixture.owner, queued).await.unwrap();
    assert!(context_of(&shown).is_none(), "{shown}");

    let missing = fixture.call(&fixture.owner, Id::new()).await.unwrap_err();
    assert_eq!(missing.code(), ErrorCode::NotFound);
}
