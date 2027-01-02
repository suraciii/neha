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

async fn append_events(
    space: &TestSpace,
    drafts: Vec<EventDraft>,
    metadata: Option<RunMetadataWrite>,
) -> Vec<Event> {
    let mut request = AppendRequest::new(Id::new(), "run-context-fixture".to_owned(), drafts)
        .with_result(json!({}));
    if let Some(metadata) = metadata {
        request = request.with_run_metadata(metadata);
    }
    space.plane.store.append(request).await.unwrap().events
}

async fn append(space: &TestSpace, drafts: Vec<EventDraft>, metadata: Option<RunMetadataWrite>) {
    append_events(space, drafts, metadata).await;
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
        self.start_run_full(model_name, self.message, subagent, None, None)
            .await
    }

    async fn start_run_full(
        &self,
        model_name: Option<&str>,
        message: Id,
        subagent: Option<(Id, &str)>,
        origin: Option<&str>,
        cwd: Option<&str>,
    ) -> Id {
        let run = Id::new();
        let command = Id::new();
        let mut queued = json!({
            "run": run,
            "chat": self.chat,
            "bot": self.bot,
            "command": command,
            "message": message,
            "settles_command": false,
        });
        if let Some((subagent, input)) = subagent {
            queued["origin"] = json!("subagent");
            queued["subagent"] = json!(subagent);
            queued["subagent_title"] = json!("Research");
            queued["subagent_parent"] = json!(Id::new());
            queued["input"] = json!(input);
        }
        if let Some(origin) = origin {
            queued["origin"] = json!(origin);
        }
        let mut drafts = vec![
            EventDraft::new(EventKind::RunQueued, Author::Bot(self.bot), queued)
                .acting(self.owner.id),
        ];
        if let Some(cwd) = cwd {
            drafts.push(
                EventDraft::new(
                    EventKind::RunContext,
                    Author::Bot(self.bot),
                    json!({
                        "run": run,
                        "working_dir": cwd,
                        "writable": false,
                        "configured": true,
                    }),
                )
                .acting(self.owner.id)
                .at_version(2),
            );
        }
        let mut started = json!({
            "run": run,
            "chat": self.chat,
            "bot": self.bot,
            "command": command,
            "message": message,
        });
        if let Some((subagent, _)) = subagent {
            started["subagent"] = json!(subagent);
        }
        drafts.push(
            EventDraft::new(EventKind::RunStarted, Author::Bot(self.bot), started)
                .acting(self.owner.id),
        );
        append(
            &self.space,
            drafts,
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
        self.add_action_with_image(run, step, tool, output, None)
            .await;
    }

    async fn add_action_with_image(
        &self,
        run: Id,
        step: u32,
        tool: &str,
        output: &str,
        image: Option<&str>,
    ) {
        let action = Id::new();
        let mut finished = json!({
            "run": run,
            "step": step,
            "action": action,
            "tool": tool,
            "status": "succeeded",
            "output": output,
        });
        if let Some(image) = image {
            finished["image"] = json!(image);
        }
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
                EventDraft::new(EventKind::ActionFinished, Author::Bot(self.bot), finished)
                    .acting(self.owner.id),
            ],
            None,
        )
        .await;
    }

    async fn add_plan(&self, run: Id, step: u32, entries: serde_json::Value) {
        let call = "plan-1";
        append(
            &self.space,
            vec![
                EventDraft::new(
                    EventKind::RunReply,
                    Author::Bot(self.bot),
                    json!({
                        "run": run,
                        "step": step,
                        "content": null,
                        "calls": [{
                            "call": call,
                            "tool": "plan",
                            "arguments": {"entries": entries.clone()},
                            "refused": null,
                        }],
                        "usage": null,
                    }),
                )
                .acting(self.owner.id),
                EventDraft::new(
                    EventKind::RunPlanned,
                    Author::Bot(self.bot),
                    json!({
                        "run": run,
                        "step": step,
                        "call": call,
                        "entries": entries,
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
        self.install_model_with(name, limit, false)
    }

    fn install_model_with(&self, name: &str, limit: u32, reads_images: bool) -> Id {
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
            "reads_images": reads_images,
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

    async fn add_message(&self, text: &str, file: Option<Id>) -> (Id, Seq) {
        let message = Id::new();
        let events = append_events(
            &self.space,
            vec![EventDraft::new(
                EventKind::MessageAdded,
                Author::User(self.owner.id),
                json!({
                    "message": message,
                    "chat": self.chat,
                    "text": text,
                    "file": file,
                }),
            )],
            None,
        )
        .await;
        (message, events[0].seq)
    }

    async fn add_image(&self, media_type: &str) -> Id {
        let file = Id::new();
        append(
            &self.space,
            vec![EventDraft::new(
                EventKind::FileAdded,
                Author::User(self.owner.id),
                json!({
                    "file": file,
                    "chat": self.chat,
                    "name": "picture.png",
                    "media_type": media_type,
                    "size": 16,
                    "sha256": "a".repeat(64),
                }),
            )],
            None,
        )
        .await;
        file
    }

    async fn add_compaction(&self, up_to_seq: Seq) {
        append(
            &self.space,
            vec![
                EventDraft::new(
                    EventKind::ChatCompacted,
                    Author::Bot(self.bot),
                    json!({
                        "chat": self.chat,
                        "bot": self.bot,
                        "up_to_seq": up_to_seq,
                        "summary": "summary",
                    }),
                )
                .acting(self.owner.id),
            ],
            None,
        )
        .await;
    }

    async fn add_memory(&self, text: &str) -> Seq {
        let events = append_events(
            &self.space,
            vec![
                EventDraft::new(
                    EventKind::MemoryAdded,
                    Author::Bot(self.bot),
                    json!({
                        "memory": Id::new(),
                        "bot": self.bot,
                        "kind": MemoryKind::Note,
                        "scope": MemoryScope::Owner,
                        "author": self.bot,
                        "author_bot": true,
                        "acting": self.owner.id,
                        "source": Id::new(),
                        "source_kind": MemorySourceKind::Run,
                        "text": text,
                        "replaces": [],
                    }),
                )
                .acting(self.owner.id),
            ],
            None,
        )
        .await;
        events[0].seq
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
        .add_step(run, 1, input_usage(3_000, 1_000, 0), 1, Some("test-model"))
        .await;
    fixture
        .add_step(
            run,
            2,
            input_usage(3_000, 1_500, 500),
            0,
            Some("test-model"),
        )
        .await;
    // The Run's aggregate usage includes both Steps; the context must use
    // only the last Step's 5,000 input tokens.
    let shown = fixture.call(&fixture.owner, run).await.unwrap();
    assert_eq!(shown["run"], json!(run));
    let context = context_of(&shown).expect("the active Run reports context");
    assert_eq!(context["step"], json!(2));
    assert_eq!(context["limit"], json!(128_000));
    assert_conserved(context, 5_000);
    assert!(context["fixed"].as_u64().unwrap() > 0);
    assert!(context["conversation"].as_u64().unwrap() > 0, "{context}");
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

async fn open_local_fixture() -> Fixture {
    let space = TestSpace::open().await;
    let owner = account(true);
    let bot = Id::new();
    let chat = Id::new();
    let message = Id::new();
    let computer = Id::new();
    let other_bot = Id::new();
    let other_chat = Id::new();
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
                    "kind": "local",
                    "workspace": "",
                    "name": "This computer",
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
                EventKind::BotCreated,
                Author::User(owner.id),
                json!({
                    "bot": other_bot,
                    "owner": owner.id,
                    "name": "Other",
                    "computer": computer,
                    "chat": other_chat,
                }),
            ),
            EventDraft::new(
                EventKind::ChatCreated,
                Author::User(owner.id),
                json!({"chat": chat, "owner": owner.id, "bot": bot}),
            ),
            EventDraft::new(
                EventKind::ChatCreated,
                Author::User(owner.id),
                json!({"chat": other_chat, "owner": owner.id, "bot": other_bot}),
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

#[tokio::test]
async fn a_compaction_reaching_the_run_cutoff_hides_context_without_reading_history() {
    use neha_record_sql::store::read::{
        HistorySnapshotHook, clear_history_snapshot_hook_for_test,
        set_history_snapshot_hook_for_test,
    };
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct CountingHook(Arc<AtomicUsize>);
    impl HistorySnapshotHook for CountingHook {
        fn after_messages(&self) -> futures_util::future::BoxFuture<'static, ()> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Box::pin(async {})
        }
    }

    let fixture = open_fixture(TestSpace::open().await).await;
    fixture.install_model("test-model", 64_000);
    let run = fixture.start_run(Some("test-model")).await;
    fixture
        .add_step(run, 1, input_usage(100, 0, 0), 0, Some("test-model"))
        .await;
    // A Message written after the Run started lets a later compaction advance
    // the single `compactions` row to or past the Run's cutoff.
    let (_, message_seq) = fixture.add_message("later message", None).await;
    fixture.add_compaction(message_seq).await;

    let reads = Arc::new(AtomicUsize::new(0));
    set_history_snapshot_hook_for_test(run, Arc::new(CountingHook(Arc::clone(&reads))));
    let shown = fixture.call(&fixture.owner, run).await.unwrap();
    clear_history_snapshot_hook_for_test(run);
    assert!(context_of(&shown).is_none(), "{shown}");
    assert_eq!(
        reads.load(Ordering::SeqCst),
        0,
        "the full history snapshot must not be read"
    );
}

#[tokio::test]
async fn a_terminal_run_keeps_its_prompt_computer_and_plan_context() {
    let fixture = open_local_fixture().await;
    let model = fixture.install_model("test-model", 128_000);
    fixture
        .space
        .plane
        .state
        .write()
        .unwrap()
        .bots
        .get_mut(&fixture.bot)
        .unwrap()
        .model = Some(model);
    let run = fixture
        .start_run_full(
            Some("test-model"),
            fixture.message,
            None,
            Some("process_event"),
            Some("C:\\work"),
        )
        .await;
    fixture
        .add_plan(
            run,
            1,
            json!([
                {"title": "Inspect the report", "state": "done"},
                {"title": "Summarize findings", "state": "doing"},
            ]),
        )
        .await;
    fixture
        .add_step(run, 1, input_usage(10_000, 0, 0), 1, Some("test-model"))
        .await;
    let active = fixture.call(&fixture.owner, run).await.unwrap();
    let active_context = context_of(&active)
        .expect("the active Run reports context")
        .clone();

    fixture.finish(run, "succeeded").await;
    assert!(
        !fixture
            .space
            .plane
            .state
            .read()
            .unwrap()
            .runs
            .contains_key(&run),
        "a finished Run leaves Hot state"
    );
    let terminal = fixture.call(&fixture.owner, run).await.unwrap();
    let terminal_context = context_of(&terminal).expect("the terminal Run reports context");
    assert_eq!(terminal_context, &active_context);
}

#[tokio::test]
async fn a_terminal_subagent_run_keeps_its_subagent_prompt_and_plan() {
    let fixture = open_local_fixture().await;
    fixture.install_model("test-model", 128_000);
    let subagent = Id::new();
    let run = fixture
        .start_run_full(
            Some("test-model"),
            fixture.message,
            Some((subagent, "Find the receipt")),
            None,
            None,
        )
        .await;
    fixture
        .add_plan(
            run,
            1,
            json!([{"title": "Search the archive", "state": "doing"}]),
        )
        .await;
    fixture
        .add_step(run, 1, input_usage(10_000, 0, 0), 0, Some("test-model"))
        .await;
    let active = fixture.call(&fixture.owner, run).await.unwrap();
    let active_context = context_of(&active)
        .expect("the active Subagent reports context")
        .clone();

    fixture.finish(run, "succeeded").await;
    assert!(
        !fixture
            .space
            .plane
            .state
            .read()
            .unwrap()
            .runs
            .contains_key(&run),
        "a finished Subagent leaves Hot state"
    );
    let terminal = fixture.call(&fixture.owner, run).await.unwrap();
    let terminal_context = context_of(&terminal).expect("the terminal Subagent reports context");
    assert_eq!(terminal_context, &active_context);
}

#[tokio::test]
async fn a_continued_subagent_counts_earlier_rounds_and_the_first_user_anchor() {
    let fixture = open_fixture(TestSpace::open().await).await;
    fixture.install_model("test-model", 128_000);
    let long_anchor_text =
        "Please investigate the quarterly receipts and list every discrepancy. ".repeat(20);
    let (long_anchor, _) = fixture.add_message(&long_anchor_text, None).await;
    let (short_anchor, _) = fixture.add_message("hi", None).await;

    let subagent = Id::new();
    let prior = fixture
        .start_run_full(
            Some("test-model"),
            long_anchor,
            Some((subagent, "First task")),
            None,
            None,
        )
        .await;
    append(
        &fixture.space,
        vec![
            EventDraft::new(
                EventKind::RunReply,
                Author::Bot(fixture.bot),
                json!({
                    "run": prior,
                    "step": 1,
                    "content": "Earlier result: ".repeat(200),
                    "calls": [],
                    "usage": null,
                }),
            )
            .acting(fixture.owner.id),
        ],
        None,
    )
    .await;
    fixture.finish(prior, "succeeded").await;

    let long_run = fixture
        .start_run_full(
            Some("test-model"),
            long_anchor,
            Some((Id::new(), "Do the task.")),
            None,
            None,
        )
        .await;
    fixture
        .add_step(
            long_run,
            1,
            input_usage(100_000, 0, 0),
            0,
            Some("test-model"),
        )
        .await;
    let long_shown = fixture.call(&fixture.owner, long_run).await.unwrap();
    let long_conversation = context_of(&long_shown).unwrap()["conversation"]
        .as_u64()
        .unwrap();

    let short_run = fixture
        .start_run_full(
            Some("test-model"),
            short_anchor,
            Some((Id::new(), "Do the task.")),
            None,
            None,
        )
        .await;
    fixture
        .add_step(
            short_run,
            1,
            input_usage(100_000, 0, 0),
            0,
            Some("test-model"),
        )
        .await;
    let short_shown = fixture.call(&fixture.owner, short_run).await.unwrap();
    let short_conversation = context_of(&short_shown).unwrap()["conversation"]
        .as_u64()
        .unwrap();

    let continued_run = fixture
        .start_run_full(
            Some("test-model"),
            short_anchor,
            Some((subagent, "Do the task.")),
            None,
            None,
        )
        .await;
    fixture
        .add_step(
            continued_run,
            1,
            input_usage(100_000, 0, 0),
            0,
            Some("test-model"),
        )
        .await;
    let continued_shown = fixture.call(&fixture.owner, continued_run).await.unwrap();
    let continued_conversation = context_of(&continued_shown).unwrap()["conversation"]
        .as_u64()
        .unwrap();

    assert!(
        long_conversation > short_conversation,
        "the first turn carries the User anchor: {long_conversation} vs {short_conversation}"
    );
    assert!(
        continued_conversation > short_conversation,
        "a continuation carries its earlier rounds: {continued_conversation} vs {short_conversation}"
    );
}

#[tokio::test]
async fn pictures_are_counted_only_for_vision_models_and_uncompacted_anchors() {
    let fixture = open_fixture(TestSpace::open().await).await;
    let text_model = fixture.install_model_with("vision-model", 128_000, false);
    let vision_model = fixture.install_model_with("vision-model", 128_000, true);
    let file = fixture.add_image("image/png").await;
    let (message, _) = fixture.add_message("look at this", Some(file)).await;
    let run = fixture
        .start_run_full(Some("vision-model"), message, None, None, None)
        .await;
    fixture
        .add_action_with_image(run, 1, "screenshot", "screen output", Some("sha"))
        .await;
    fixture
        .add_step(run, 2, input_usage(100_000, 0, 0), 0, Some("vision-model"))
        .await;

    fixture
        .space
        .plane
        .state
        .write()
        .unwrap()
        .bots
        .get_mut(&fixture.bot)
        .unwrap()
        .model = Some(text_model);
    let text_shown = fixture.call(&fixture.owner, run).await.unwrap();
    let text_context = context_of(&text_shown)
        .expect("the text-only Model reports context")
        .clone();

    fixture
        .space
        .plane
        .state
        .write()
        .unwrap()
        .bots
        .get_mut(&fixture.bot)
        .unwrap()
        .model = Some(vision_model);
    let vision_shown = fixture.call(&fixture.owner, run).await.unwrap();
    let vision_context = context_of(&vision_shown).expect("the vision Model reports context");
    assert_eq!(vision_context["limit"], text_context["limit"]);
    assert!(
        vision_context["conversation"].as_u64().unwrap()
            > text_context["conversation"].as_u64().unwrap(),
        "the vision Model counts the anchor picture"
    );
    assert!(
        vision_context["actions"].as_u64().unwrap() > text_context["actions"].as_u64().unwrap(),
        "the vision Model counts the action picture"
    );

    // A compaction that ends at the anchor Message hides its picture while
    // leaving the Run's breakdown available.
    let compacted_fixture = open_fixture(TestSpace::open().await).await;
    compacted_fixture.install_model_with("vision-model", 128_000, true);
    let compacted_file = compacted_fixture.add_image("image/png").await;
    let (compacted_message, compacted_seq) = compacted_fixture
        .add_message("look at this", Some(compacted_file))
        .await;
    compacted_fixture.add_compaction(compacted_seq).await;
    let compacted_run = compacted_fixture
        .start_run_full(Some("vision-model"), compacted_message, None, None, None)
        .await;
    compacted_fixture
        .add_step(
            compacted_run,
            1,
            input_usage(100_000, 0, 0),
            0,
            Some("vision-model"),
        )
        .await;
    let compacted_shown = compacted_fixture
        .call(&compacted_fixture.owner, compacted_run)
        .await
        .unwrap();
    let compacted_context =
        context_of(&compacted_shown).expect("a compaction before the cutoff keeps the breakdown");

    let plain_fixture = open_fixture(TestSpace::open().await).await;
    plain_fixture.install_model_with("vision-model", 128_000, true);
    let plain_file = plain_fixture.add_image("image/png").await;
    let (plain_message, _) = plain_fixture
        .add_message("look at this", Some(plain_file))
        .await;
    let plain_run = plain_fixture
        .start_run_full(Some("vision-model"), plain_message, None, None, None)
        .await;
    plain_fixture
        .add_step(
            plain_run,
            1,
            input_usage(100_000, 0, 0),
            0,
            Some("vision-model"),
        )
        .await;
    let plain_shown = plain_fixture
        .call(&plain_fixture.owner, plain_run)
        .await
        .unwrap();
    let plain_conversation = context_of(&plain_shown).unwrap()["conversation"]
        .as_u64()
        .unwrap();
    let compacted_conversation = compacted_context["conversation"].as_u64().unwrap();
    assert!(
        compacted_conversation * 5 < plain_conversation,
        "the compacted anchor picture is not counted: {compacted_conversation} vs {plain_conversation}"
    );
}

#[tokio::test]
async fn a_historical_run_counts_only_memories_recorded_by_its_cutoff() {
    let fixture = open_fixture(TestSpace::open().await).await;
    fixture.install_model("test-model", 64_000);
    let run = fixture.start_run(Some("test-model")).await;
    fixture
        .add_step(run, 1, input_usage(100_000, 0, 0), 0, Some("test-model"))
        .await;
    fixture.finish(run, "succeeded").await;
    fixture
        .add_memory(&"Remember this later. ".repeat(100))
        .await;

    let historical = fixture.call(&fixture.owner, run).await.unwrap();
    let historical_context = context_of(&historical).expect("the historical Run reports context");
    assert_eq!(
        historical_context["memory"],
        json!(0),
        "{historical_context}"
    );

    let later = fixture.start_run(Some("test-model")).await;
    fixture
        .add_step(later, 1, input_usage(100_000, 0, 0), 0, Some("test-model"))
        .await;
    let later_shown = fixture.call(&fixture.owner, later).await.unwrap();
    let later_context = context_of(&later_shown).expect("the later Run reports context");
    assert!(
        later_context["memory"].as_u64().unwrap() > 0,
        "{later_context}"
    );
}

struct RevokingStub {
    revoke: Arc<std::sync::Mutex<Option<(neha_record::state::SharedState, Id)>>>,
}

impl DelegatedModels for RevokingStub {
    fn catalog(
        &self,
        _space_id: Id,
        _subject: Option<String>,
    ) -> BoxFuture<'_, Result<DeploymentModelCatalog, String>> {
        let target = self.revoke.lock().unwrap().clone();
        Box::pin(async move {
            if let Some((state, chat)) = target {
                state.write().unwrap().chats.get_mut(&chat).unwrap().owner = Id::new();
            }
            Ok(DeploymentModelCatalog {
                providers: Vec::new(),
                models: Vec::new(),
                default_model_id: None,
                funded: false,
                ever_funded: false,
                web_search: Default::default(),
            })
        })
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
async fn revoking_read_access_during_the_awaits_refuses_the_result() {
    let revoke = Arc::new(std::sync::Mutex::new(None));
    let space = TestSpace::builder()
        .delegated_models(Arc::new(RevokingStub {
            revoke: Arc::clone(&revoke),
        }))
        .open()
        .await;
    let fixture = open_fixture(space).await;
    fixture.install_model("test-model", 64_000);
    let run = fixture.start_run(Some("test-model")).await;
    fixture
        .add_step(run, 1, input_usage(100, 0, 0), 0, Some("test-model"))
        .await;
    *revoke.lock().unwrap() = Some((fixture.space.state.clone(), fixture.chat));

    let refused = fixture.call(&fixture.owner, run).await.unwrap_err();
    assert_eq!(refused.code(), ErrorCode::NotFound);
}
