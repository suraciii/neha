use neha::clock::Clock as _;
use neha::record::{Author, Event, EventKind, RunStatus};
use neha::seq::Seq;
use neha::time::Timestamp;

use super::*;
use crate::home::Home;
use crate::secrets::Secrets;
use neha_record::state::{
    BoardView, BotView, ChatView, ColdAccess as _, ColdStore, GroupMemberView, GroupView,
    MessageLog, MessageView, ReadSet, ReplayState, RunView, TaskView, UserView,
};

/// Replaces the replay Messages with one complete snapshot.
fn set_messages(state: &mut ReplayState, messages: impl IntoIterator<Item = MessageView>) {
    let mut snapshot = state.cold_snapshot();
    snapshot.messages = MessageLog::from_complete(messages);
    *state.cold_mut() = ColdStore::from_snapshot(snapshot, ReadSet::all());
}

const P256DH: &str =
    "BLn9b-VR0ca83knDNZ32dCHGyjJp-1riX9ZTN40MqV8K_LpQmLqxC_DoHvqvFXO_nGdAB4W9dogZb_sM-uV4JbY";
const AUTH: &str = "_ordMnz7uTCmrpBTeUV4Bw";

async fn fake_push_service(status: u16, requests: usize) -> (String, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        for _ in 0..requests {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            loop {
                let mut chunk = [0_u8; 4096];
                let read = tokio::io::AsyncReadExt::read(&mut socket, &mut chunk)
                    .await
                    .unwrap();
                request.extend_from_slice(&chunk[..read]);
                if read == 0 || request.windows(4).any(|window| window == b"\r\n\r\n") {
                    break;
                }
            }
            let response =
                format!("HTTP/1.1 {status} Test\r\ncontent-length: 0\r\nconnection: close\r\n\r\n");
            tokio::io::AsyncWriteExt::write_all(&mut socket, response.as_bytes())
                .await
                .unwrap();
        }
    });
    (format!("http://{address}/push"), server)
}

async fn push() -> (tempfile::TempDir, Arc<Push>) {
    let directory = tempfile::tempdir().unwrap();
    let home = Home::open(directory.path()).unwrap();
    let store = Arc::new(DatabaseStore::open_fast_for_test(&home).await.unwrap());
    let secrets = Arc::new(
        Secrets::load_fast_for_test(&home, store.backend(), store.space_scope().to_owned())
            .await
            .unwrap(),
    );
    let push = Push::open(
        store.backend(),
        secrets,
        "mailto:test@example.com".to_owned(),
    )
    .await;
    push.set_address_policy_for_test(AddressPolicy::with_loopback());
    (directory, push)
}

/// A state with one Bot, Chat, and acting User.
fn state() -> (ReplayState, Id, Id, Id, Id) {
    let user = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let run = Id::new();
    let message = Id::new();
    let reply = Id::new();
    let computer = Id::new();
    let mut state = ReplayState::default();
    state.users.insert(
        user,
        UserView {
            id: user,
            display_name: "Ada".to_owned(),
            role: neha::role::Role::Member,
            authenticator: false,
        },
    );
    state.bots.insert(
        bot,
        BotView {
            working_dir: None,
            description: None,
            id: bot,
            owner: user,
            access: neha::record::BotAccess::OwnerOnly,
            manage_bots: false,
            name: "Scout".to_owned(),
            computer,
            chat,
            starter_prompts: Vec::new(),
            created: neha::time::Timestamp::UNIX_EPOCH,
            full_access: false,
            grants: Vec::new(),
            read_grants: Vec::new(),
            thinking: None,
            model: None,
            model_name: None,
            skills: Vec::new(),
            mcps: Vec::new(),
            mcp_bot_credentials: Vec::new(),
            picture: None,
            response_mode: neha::surface::BotResponseMode::Mentions,
            usage: Default::default(),
            owner_memory_count: None,
            uses_personal_model: None,

            instructions: None,
            computer_access: Default::default(),
            granted_computers: Vec::new(),
        },
    );
    state.chats.insert(
        chat,
        ChatView {
            id: chat,
            owner: user,
            bot,
            status: neha_record::state::ChatStatus::Idle,
            active_run: None,
            plan: None,
            waiting: None,
            background: None,
            last_message_preview: None,
            work_plan: None,
            work_plan_summary: None,
        },
    );
    for (id, author, text) in [
        (message, Author::User(user), "hello"),
        (reply, Author::Bot(bot), "done"),
    ] {
        state
            .cold_mut()
            .push_message(neha_record::state::MessageView {
                task_status: None,
                id,
                chat,
                author,
                acting: None,
                text: text.to_owned(),
                file: None,
                files: Vec::new(),
                card: None,
                at: Timestamp::UNIX_EPOCH,
                seq: Seq::ZERO,
                run: None,
                runs: Vec::new(),
                mentions: Vec::new(),
                all_bots: false,
                thread_id: None,
                reply_to: None,
                handoff: None,
                compacted: Some(false),
                compacted_summary: None,
                run_summary: None,

                automation: None,
                app_context: Vec::new(),
                source_channel: None,
            });
    }
    state.runs.insert(
        run,
        RunView {
            queued_at: None,
            cwd_configured: false,
            thread_id: None,
            result: None,
            delivered: false,
            tainted: None,
            external_taint: None,
            subagent: None,
            subagent_title: None,
            subagent_parent: None,
            input: None,
            id: run,
            chat,
            bot,
            acting: user,
            command: Id::new(),
            settles_command: true,
            origin: neha::record::RunOrigin::User,
            origin_attended: false,
            origin_automation: None,
            automation: None,
            quiet: false,
            automation_command: None,
            automation_interval: None,
            automation_generation: None,
            automation_scheduled_at: None,
            automation_manual: false,
            automation_instruction: None,
            session_time_zone: None,
            budget_deadline: None,
            message,
            seq: Seq::ZERO,
            started: None,
            started_at: None,
            finished_at: None,
            status: RunStatus::Succeeded,
            reply: Some(reply),
            usage: None,
            usage_seq: Seq::ZERO,
            error: None,
            error_code: None,
            approval: None,
            vault_request: None,
            question: None,
            cwd: None,
            cwd_writable: false,
            once_grant: None,
            once_read_grant: None,
            computer: None,
            access: None,
            steps: Vec::new(),
            actions: Vec::new(),
            plan: Vec::new(),
            waiting: None,
            allow_silent: false,
            locale: None,
        },
    );
    (state, user, bot, chat, run)
}

fn event(kind: EventKind, acting: Id, data: serde_json::Value) -> Event {
    Event {
        seq: Seq::ZERO,
        kind,
        version: 1,
        at: Timestamp::from_microseconds(0).unwrap(),
        author: Author::Bot(Id::new()),
        acting: Some(acting),
        command: None,
        data,
    }
}

#[test]
fn push_requests_skip_batches_that_cannot_notify() {
    let empty = push_request(&[Arc::new(event(
        EventKind::RunStep,
        Id::new(),
        serde_json::json!({"run": Id::new(), "step": 1, "tool_calls": 0}),
    ))]);
    assert!(empty.runs.is_empty() && empty.messages.is_empty() && empty.bots.is_empty());

    let chat = Id::new();
    let message = Id::new();
    let ordinary = push_request(&[Arc::new(event(
        EventKind::MessageAdded,
        Id::new(),
        serde_json::json!({"message": message, "chat": chat, "text": "ordinary"}),
    ))]);
    assert!(ordinary.runs.is_empty() && ordinary.messages.is_empty() && ordinary.bots.is_empty());

    let user = Id::new();
    let bot = Id::new();
    let mut mentioned = event(
        EventKind::MessageAdded,
        user,
        serde_json::json!({"message": message, "chat": chat, "text": "@user", "mentions": [user]}),
    );
    mentioned.author = Author::Bot(bot);
    let request = push_request(&[Arc::new(mentioned)]);
    assert_eq!(request.messages, vec![message]);
    assert_eq!(request.bots, vec![bot]);

    // A Task transition names its Bot through the event's author; the notice
    // reads that Bot's current name from the projection.
    let mut transition = event(
        EventKind::TaskStateChanged,
        Id::new(),
        serde_json::json!({"task": Id::new(), "state": "completed", "by": user}),
    );
    transition.author = Author::Bot(bot);
    let request = push_request(&[Arc::new(transition)]);
    assert_eq!(request.bots, vec![bot]);
}

#[tokio::test]
async fn mute_scopes_cover_the_space_group_or_bot_without_changing_state() {
    use neha::record::NotificationScope::{Bot, Group, Space};
    let (state, user, bot, group, _) = state();
    let other = Id::new();
    let mut state = state;
    assert!(!state.muted(user, Space));
    state.notification_mutes.insert((user, Space), true);
    assert!(state.muted(user, Group { group }));
    assert!(state.muted(user, Bot { bot }));
    assert!(!state.muted(other, Space));
    state.notification_mutes.insert((user, Space), false);
    state
        .notification_mutes
        .insert((user, Group { group }), true);
    assert!(state.muted(user, Group { group }));
    assert!(!state.muted(user, Bot { bot }));
    state.notification_mutes.insert((user, Bot { bot }), true);
    assert!(state.notification_muted(user, Group { group }, Some(bot)));
    state
        .notification_mutes
        .insert((user, Group { group }), false);
    assert!(state.notification_muted(user, Group { group }, Some(bot)));
    assert!(!state.notification_muted(user, Group { group }, Some(Id::new())));
}

#[tokio::test]
async fn concurrent_first_uses_keep_one_vapid_key_in_the_database() {
    let directory = tempfile::tempdir().unwrap();
    let home = Home::open(directory.path()).unwrap();
    let secrets = Arc::new(Secrets::for_test(&home).await.unwrap());
    let (first, second) = tokio::join!(secrets.vapid_private_key(), secrets.vapid_private_key());
    let first = first.unwrap();
    let second = second.unwrap();
    assert_eq!(first, second);
    assert!(!home.root().join("secrets/vapid.key").exists());
}

#[tokio::test]
async fn a_private_push_destination_is_refused() {
    for endpoint in [
        "https://127.0.0.1/push",
        "https://localhost/push",
        "https://10.0.0.1/push",
        "https://169.254.169.254/latest",
        "https://100.64.0.1/push",
        "https://198.18.0.1/push",
        "https://192.0.2.1/push",
        "https://0.0.0.0/push",
        "https://[::1]/push",
        "https://[fec0::1]/push",
        "https://[100::1]/push",
        "https://[2001:db8::1]/push",
        "https://[3fff::1]/push",
        "https://[2002::1]/push",
        "https://device.local/push",
    ] {
        assert!(
            validate_subscription_with_policy(endpoint, P256DH, AUTH, AddressPolicy::default())
                .is_err(),
            "{endpoint} must not be a push destination"
        );
    }
    assert!(
        validate_subscription_with_policy(
            "https://push.example.com/a",
            P256DH,
            AUTH,
            AddressPolicy::default(),
        )
        .is_ok()
    );
    assert!(
        validate_subscription_with_policy(
            "http://127.0.0.1/push",
            P256DH,
            AUTH,
            AddressPolicy::default(),
        )
        .is_err(),
        "loopback HTTP is refused unless the Space explicitly admits loopback"
    );
    assert!(
        validate_subscription_with_policy(
            "http://127.0.0.1/push",
            P256DH,
            AUTH,
            AddressPolicy::with_loopback(),
        )
        .is_ok()
    );
}

#[tokio::test]
async fn the_push_client_resolves_only_public_addresses() {
    use reqwest::dns::Resolve as _;

    let name = "127.0.0.1".parse::<reqwest::dns::Name>().unwrap();
    assert!(
        PublicResolver {
            policy: AddressPolicy {
                allow_loopback: false,
                allow_benchmark: false,
            },
        }
        .resolve(name)
        .await
        .is_err()
    );
    let name = "127.0.0.1".parse::<reqwest::dns::Name>().unwrap();
    assert!(
        PublicResolver {
            policy: AddressPolicy {
                allow_loopback: true,
                allow_benchmark: false,
            },
        }
        .resolve(name)
        .await
        .is_ok()
    );
}

#[tokio::test]
async fn the_benchmark_exception_is_explicit_and_never_includes_private_addresses() {
    use reqwest::dns::Resolve as _;

    let resolve = |address: &str, allow_benchmark| {
        let name = address.parse::<reqwest::dns::Name>().unwrap();
        PublicResolver {
            policy: AddressPolicy {
                allow_loopback: false,
                allow_benchmark,
            },
        }
        .resolve(name)
    };
    let error = resolve("198.18.3.185", false)
        .await
        .err()
        .expect("the benchmark range is refused by default");
    assert!(error.downcast_ref::<NonPublicAddress>().is_some());
    assert!(resolve("198.18.3.185", true).await.is_ok());
    for address in ["127.0.0.1", "10.0.0.1", "169.254.169.254"] {
        assert!(resolve(address, true).await.is_err(), "{address}");
    }
}

#[test]
fn mixed_public_and_private_dns_answers_are_refused() {
    let policy = AddressPolicy {
        allow_loopback: false,
        allow_benchmark: false,
    };
    for addresses in [
        vec!["1.1.1.1".parse().unwrap(), "10.0.0.1".parse().unwrap()],
        vec![
            "2606:4700:4700::1111".parse().unwrap(),
            "::1".parse().unwrap(),
        ],
    ] {
        assert!(matches!(
            super::check_public_addresses(addresses, policy),
            Err(FailureKind::DnsNonPublic)
        ));
    }
    assert!(matches!(
        super::check_public_addresses(std::iter::empty(), policy),
        Err(FailureKind::DnsNonPublic)
    ));
}

#[test]
fn a_dns_non_public_failure_logs_only_its_classification_and_hint() {
    use std::sync::Mutex;
    use tracing::Subscriber;
    use tracing::field::{Field, Visit};
    use tracing_subscriber::layer::{Context, Layer, SubscriberExt as _};

    #[derive(Clone, Default)]
    struct Fields(Arc<Mutex<Vec<Vec<String>>>>);
    struct Record(Vec<String>);
    impl Visit for Record {
        fn record_str(&mut self, field: &Field, value: &str) {
            self.0.push(format!("{}={value}", field.name()));
        }
        fn record_u64(&mut self, field: &Field, value: u64) {
            self.0.push(format!("{}={value}", field.name()));
        }
        fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
            self.0.push(format!("{}={value:?}", field.name()));
        }
    }
    impl<S: Subscriber> Layer<S> for Fields {
        fn on_event(&self, event: &tracing::Event<'_>, _context: Context<'_, S>) {
            let mut record = Record(vec![format!("level={}", event.metadata().level())]);
            event.record(&mut record);
            self.0.lock().unwrap().push(record.0);
        }
    }

    let fields = Fields::default();
    let subscriber = tracing_subscriber::registry().with(fields.clone());
    let _guard = tracing::subscriber::set_default(subscriber);
    super::log_failure("push.example.com", FailureKind::DnsNonPublic);
    let events = fields.0.lock().unwrap();
    assert_eq!(events.len(), 1);
    for field in [
        "level=WARN",
        "event=push.fail",
        "endpoint_host=push.example.com",
        "error_kind=dns_non_public",
        "status=0",
        "hint=docs/notifications.md#self-hosting-proxies",
    ] {
        assert!(
            events[0].iter().any(|recorded| recorded == field),
            "{field}"
        );
    }
    assert!(!events[0].iter().any(|field| field.contains("auth=")));
}

#[test]
fn benchmark_environment_probe_child() {
    assert_eq!(
        AddressPolicy::from_environment().allow_benchmark,
        std::env::var("NEHA_PUSH_ALLOW_BENCHMARK_IP").as_deref() == Ok("1")
    );
}

#[test]
fn standard_proxy_environment_probe_child() {
    assert_eq!(
        super::standard_proxy_configured(),
        std::env::var("NEHA_TEST_STANDARD_PROXY").as_deref() == Ok("1")
    );
}

#[test]
fn backoff_schedule_is_bounded() {
    let mut backoff = Backoff::default();
    let now = tokio::time::Instant::now();
    for _ in 0..2 {
        backoff.record_failure(now);
    }
    assert_eq!(backoff.retry_delay(now), None);
    backoff.record_failure(now);
    assert_eq!(backoff.retry_delay(now), Some(Duration::from_secs(60)));
    backoff.record_failure(now);
    assert_eq!(backoff.retry_delay(now), Some(Duration::from_secs(300)));
    backoff.record_failure(now);
    assert_eq!(backoff.retry_delay(now), Some(Duration::from_secs(900)));
}

#[tokio::test]
async fn the_failure_table_is_bounded_and_pruned_with_subscriptions() {
    let (_directory, push) = push().await;
    for index in 0..(MAX_BACKOFF_ENTRIES + 8) {
        push.failed(
            &Subscription {
                endpoint: format!("https://push.example.com/{index}"),
                p256dh: P256DH.to_owned(),
                auth: AUTH.to_owned(),
                account: Id::new(),
                session: None,
            },
            FailureKind::Transport,
        );
    }
    assert_eq!(push.backoff.lock().unwrap().len(), MAX_BACKOFF_ENTRIES);
    let kept = "https://push.example.com/0".to_owned();
    push.backoff.lock().unwrap().clear();
    push.failed(
        &Subscription {
            endpoint: kept.clone(),
            p256dh: P256DH.to_owned(),
            auth: AUTH.to_owned(),
            account: Id::new(),
            session: None,
        },
        FailureKind::Transport,
    );
    push.store.lock().await.subscriptions.push(Subscription {
        endpoint: kept.clone(),
        p256dh: P256DH.to_owned(),
        auth: AUTH.to_owned(),
        account: Id::new(),
        session: None,
    });
    let store = push.store.lock().await;
    push.prune_backoff(&store);
    let backoff = push.backoff.lock().unwrap();
    assert_eq!(backoff.len(), 1);
    assert!(backoff.contains_key(&kept));
}

#[tokio::test]
async fn three_real_failures_start_a_cooldown_without_a_fourth_request() {
    let (endpoint, server) = fake_push_service(500, 3).await;
    let (_directory, push) = push().await;
    let subscription = Subscription {
        endpoint,
        p256dh: P256DH.to_owned(),
        auth: AUTH.to_owned(),
        account: Id::new(),
        session: None,
    };
    for _ in 0..3 {
        assert!(matches!(
            push.deliver(&subscription, br#"{"kind":"finished"}"#).await,
            Delivery::Failed(FailureKind::HttpStatus(500))
        ));
    }
    assert!(matches!(
        push.deliver(&subscription, br#"{"kind":"finished"}"#).await,
        Delivery::CoolingDown { .. }
    ));
    server.await.unwrap();
}

#[tokio::test]
async fn gone_subscriptions_clear_the_cooldown_instead_of_failing() {
    for status in [404, 410] {
        let (endpoint, server) = fake_push_service(status, 1).await;
        let (_directory, push) = push().await;
        let subscription = Subscription {
            endpoint,
            p256dh: P256DH.to_owned(),
            auth: AUTH.to_owned(),
            account: Id::new(),
            session: None,
        };
        push.failed(&subscription, FailureKind::Transport);
        push.failed(&subscription, FailureKind::Transport);
        assert!(matches!(
            push.deliver(&subscription, br#"{"kind":"finished"}"#).await,
            Delivery::Gone
        ));
        assert!(push.backoff.lock().unwrap().is_empty());
        server.await.unwrap();
    }
}

#[tokio::test]
async fn a_successful_delivery_clears_an_expired_cooldown() {
    let (endpoint, server) = fake_push_service(201, 1).await;
    let (_directory, push) = push().await;
    let subscription = Subscription {
        endpoint,
        p256dh: P256DH.to_owned(),
        auth: AUTH.to_owned(),
        account: Id::new(),
        session: None,
    };
    for _ in 0..3 {
        push.failed(&subscription, FailureKind::Transport);
    }
    push.backoff
        .lock()
        .unwrap()
        .get_mut(&subscription.endpoint)
        .unwrap()
        .retry_at = Some(tokio::time::Instant::now() - Duration::from_secs(1));
    assert!(matches!(
        push.deliver(&subscription, br#"{"kind":"finished"}"#).await,
        Delivery::Sent
    ));
    assert!(push.backoff.lock().unwrap().is_empty());
    server.await.unwrap();
}

#[tokio::test]
async fn the_address_policy_is_global_unicast() {
    for address in [
        "127.0.0.1",
        "10.0.0.1",
        "100.64.0.1",
        "169.254.1.1",
        "192.0.2.1",
        "198.18.0.1",
        "224.0.0.1",
        "0.0.0.0",
        "::1",
        "::",
        "fec0::1",
        "100::1",
        "fe80::1",
        "fc00::1",
        "2001:db8::1",
        "2001::1",
        "2001:2::1",
        "2001:10::1",
        "2001:20::1",
        "2002::1",
        "3fff::1",
        "64:ff9b::1",
    ] {
        let address = address.parse().unwrap();
        assert!(!public_address(address), "{address} must not be public");
    }
    for address in ["1.1.1.1", "2606:4700:4700::1111", "2001:4860:4860::8888"] {
        let address = address.parse().unwrap();
        assert!(public_address(address), "{address} must be public");
    }
}

#[tokio::test]
async fn a_subscription_survives_a_restart() {
    let (directory, push) = push().await;
    let account = Id::new();
    push.subscribe(
        account,
        Id::new(),
        "https://push.example.com/a".to_owned(),
        P256DH.to_owned(),
        AUTH.to_owned(),
        None,
    )
    .await
    .unwrap();
    drop(push);
    let home = Home::open(directory.path()).unwrap();
    let store = Arc::new(DatabaseStore::open_fast_for_test(&home).await.unwrap());
    let secrets = Arc::new(
        Secrets::load_fast_for_test(&home, store.backend(), store.space_scope().to_owned())
            .await
            .unwrap(),
    );
    let reopened = Push::open(
        store.backend(),
        secrets,
        "mailto:test@example.com".to_owned(),
    )
    .await;
    // Reopening keeps the key and the device.
    let before = reopened.status().await.unwrap().key;
    assert!(before.len() > 80);
    assert!(
        reopened
            .store
            .lock()
            .await
            .subscriptions
            .iter()
            .any(|subscription| subscription.endpoint == "https://push.example.com/a")
    );
}

#[tokio::test]
async fn a_startup_subscription_read_failure_retries_on_a_later_request() {
    let directory = tempfile::tempdir().unwrap();
    let home = Home::open(directory.path()).unwrap();
    let store = Arc::new(DatabaseStore::open_fast_for_test(&home).await.unwrap());
    let secrets = Arc::new(
        Secrets::load_fast_for_test(&home, store.backend(), store.space_scope().to_owned())
            .await
            .unwrap(),
    );

    // Seed one stored device through a healthy start.
    let account = Id::new();
    let seeded = Push::open(
        store.backend(),
        Arc::clone(&secrets),
        "mailto:test@example.com".to_owned(),
    )
    .await;
    seeded
        .subscribe(
            account,
            Id::new(),
            "https://push.example.com/a".to_owned(),
            P256DH.to_owned(),
            AUTH.to_owned(),
            None,
        )
        .await
        .unwrap();
    drop(seeded);

    // A missing table makes the startup subscription read fail once.
    use sqlx::Connection as _;
    let options = sqlx::sqlite::SqliteConnectOptions::new().filename(home.db_path());
    let mut conn = sqlx::SqliteConnection::connect_with(&options)
        .await
        .unwrap();
    sqlx::query("ALTER TABLE push_subscriptions RENAME TO push_subscriptions_unavailable")
        .execute(&mut conn)
        .await
        .unwrap();
    let push = Push::open(
        store.backend(),
        Arc::clone(&secrets),
        "mailto:test@example.com".to_owned(),
    )
    .await;
    assert!(
        push.store.lock().await.subscriptions.is_empty(),
        "the failed startup read installed no snapshot"
    );
    sqlx::query("ALTER TABLE push_subscriptions_unavailable RENAME TO push_subscriptions")
        .execute(&mut conn)
        .await
        .unwrap();
    conn.close().await.unwrap();

    // A later request retries the load instead of staying disabled forever.
    let other = Id::new();
    push.subscribe(
        other,
        Id::new(),
        "https://push.example.com/b".to_owned(),
        P256DH.to_owned(),
        AUTH.to_owned(),
        None,
    )
    .await
    .unwrap();
    let subscriptions = push.store.lock().await.subscriptions.clone();
    assert_eq!(subscriptions.len(), 2, "the stored device was loaded");
    assert!(
        subscriptions
            .iter()
            .any(|subscription| subscription.account == account
                && subscription.endpoint == "https://push.example.com/a")
    );
    assert!(
        subscriptions
            .iter()
            .any(|subscription| subscription.account == other
                && subscription.endpoint == "https://push.example.com/b")
    );
}

#[tokio::test]
async fn a_startup_failure_of_subscriptions_and_secrets_recovers_together() {
    let directory = tempfile::tempdir().unwrap();
    let home = Home::open(directory.path()).unwrap();
    let store = Arc::new(DatabaseStore::open_fast_for_test(&home).await.unwrap());
    let secrets = Arc::new(
        Secrets::load_fast_for_test(&home, store.backend(), store.space_scope().to_owned())
            .await
            .unwrap(),
    );

    // Seed one stored device and the VAPID key through a healthy start.
    let account = Id::new();
    let seeded = Push::open(
        store.backend(),
        Arc::clone(&secrets),
        "mailto:test@example.com".to_owned(),
    )
    .await;
    seeded
        .subscribe(
            account,
            Id::new(),
            "https://push.example.com/a".to_owned(),
            P256DH.to_owned(),
            AUTH.to_owned(),
            None,
        )
        .await
        .unwrap();
    let key = seeded
        .status()
        .await
        .expect("a healthy start has a key")
        .key;
    drop(seeded);

    // Both tables the startup load reads are unavailable when the Space opens.
    use sqlx::Connection as _;
    let options = sqlx::sqlite::SqliteConnectOptions::new().filename(home.db_path());
    let mut conn = sqlx::SqliteConnection::connect_with(&options)
        .await
        .unwrap();
    sqlx::query("ALTER TABLE push_subscriptions RENAME TO push_subscriptions_unavailable")
        .execute(&mut conn)
        .await
        .unwrap();
    sqlx::query("ALTER TABLE space_secrets RENAME TO space_secrets_unavailable")
        .execute(&mut conn)
        .await
        .unwrap();
    let push = Push::open(
        store.backend(),
        Arc::clone(&secrets),
        "mailto:test@example.com".to_owned(),
    )
    .await;
    push.set_address_policy_for_test(AddressPolicy::with_loopback());
    assert!(
        push.status().await.is_none(),
        "a failed load installs no VAPID key"
    );
    assert!(
        push.store.lock().await.subscriptions.is_empty(),
        "a failed load installs no subscription snapshot"
    );

    // The subscription table recovers first; the key table still fails, so a
    // later request must keep retrying instead of settling on a partial load.
    sqlx::query("ALTER TABLE push_subscriptions_unavailable RENAME TO push_subscriptions")
        .execute(&mut conn)
        .await
        .unwrap();
    let other = Id::new();
    assert!(
        push.status().await.is_none(),
        "the key table is still unavailable"
    );
    assert!(matches!(
        push.subscribe(
            other,
            Id::new(),
            "https://push.example.com/b".to_owned(),
            P256DH.to_owned(),
            AUTH.to_owned(),
            None,
        )
        .await,
        Err(SubscribeError::Store)
    ));
    assert!(push.store.lock().await.subscriptions.is_empty());

    sqlx::query("ALTER TABLE space_secrets_unavailable RENAME TO space_secrets")
        .execute(&mut conn)
        .await
        .unwrap();
    conn.close().await.unwrap();

    // A status read (`GET /api/push`) recovers both the VAPID key and the
    // stored subscriptions before any client calls `subscribe`.
    assert_eq!(
        push.status().await.expect("status read recovers push").key,
        key
    );
    assert_eq!(
        push.store.lock().await.subscriptions.len(),
        1,
        "status read loaded the existing subscription snapshot"
    );

    // A later subscription then succeeds alongside the reloaded device.
    push.subscribe(
        other,
        Id::new(),
        "https://push.example.com/b".to_owned(),
        P256DH.to_owned(),
        AUTH.to_owned(),
        None,
    )
    .await
    .unwrap();
    assert_eq!(push.status().await.expect("push recovered").key, key);
    let subscriptions = push.store.lock().await.subscriptions.clone();
    assert_eq!(subscriptions.len(), 2, "the stored device was loaded");
    assert!(
        subscriptions
            .iter()
            .any(|subscription| subscription.account == account
                && subscription.endpoint == "https://push.example.com/a")
    );
    assert!(
        subscriptions
            .iter()
            .any(|subscription| subscription.account == other
                && subscription.endpoint == "https://push.example.com/b")
    );

    // Delivery signs with the reloaded key.
    let (endpoint, server) = fake_push_service(201, 1).await;
    let subscription = Subscription {
        endpoint,
        p256dh: P256DH.to_owned(),
        auth: AUTH.to_owned(),
        account: other,
        session: Some(Id::new()),
    };
    let delivery = push.deliver(&subscription, br#"{"kind":"finished"}"#).await;
    assert!(matches!(delivery, Delivery::Sent), "{delivery:?}");
    server.await.unwrap();
}

#[tokio::test]
async fn one_members_registrations_never_prune_or_replace_another_members_devices() {
    let (_directory, push) = push().await;
    let first = Id::new();
    let second = Id::new();
    let first_session = Id::new();
    let second_session = Id::new();
    let live = std::collections::HashSet::from([first_session, second_session]);
    push.subscribe(
        first,
        first_session,
        "https://push.example.com/first".to_owned(),
        P256DH.to_owned(),
        AUTH.to_owned(),
        Some(&live),
    )
    .await
    .unwrap();
    push.subscribe(
        second,
        second_session,
        "https://push.example.com/second".to_owned(),
        P256DH.to_owned(),
        AUTH.to_owned(),
        Some(&live),
    )
    .await
    .unwrap();
    assert_eq!(push.store.lock().await.subscriptions.len(), 2);

    let replacement_session = Id::new();
    let live = std::collections::HashSet::from([replacement_session, second_session]);
    push.subscribe(
        first,
        replacement_session,
        "https://push.example.com/first-new".to_owned(),
        P256DH.to_owned(),
        AUTH.to_owned(),
        Some(&live),
    )
    .await
    .unwrap();
    let store = push.store.lock().await;
    assert_eq!(store.subscriptions.len(), 2);
    assert!(
        store
            .subscriptions
            .iter()
            .any(|subscription| subscription.account == second
                && subscription.session == Some(second_session))
    );
    assert!(
        store
            .subscriptions
            .iter()
            .any(|subscription| subscription.account == first
                && subscription.session == Some(replacement_session))
    );
}

#[tokio::test]
async fn a_shared_pool_keeps_subscriptions_and_vapid_keys_per_space() {
    let client = Arc::new(build_http_client());
    let open = |name: &str| {
        let client = Arc::clone(&client);
        let name = name.to_owned();
        async move {
            let directory = tempfile::tempdir().unwrap();
            let home = Home::open(directory.path()).unwrap();
            let store = Arc::new(DatabaseStore::open_fast_for_test(&home).await.unwrap());
            let secrets = Arc::new(
                Secrets::load_fast_for_test(&home, store.backend(), store.space_scope().to_owned())
                    .await
                    .unwrap(),
            );
            let push = Push::with_http(
                store.backend(),
                secrets,
                format!("mailto:{name}@example.com"),
                client,
            )
            .await;
            (directory, push)
        }
    };
    let (_first_directory, first) = open("first").await;
    let (_second_directory, second) = open("second").await;
    assert!(Arc::ptr_eq(first.http_for_test(), second.http_for_test()));
    assert_ne!(
        first.status().await.unwrap().key,
        second.status().await.unwrap().key
    );

    first
        .subscribe(
            Id::new(),
            Id::new(),
            "https://push.example.com/first".to_owned(),
            P256DH.to_owned(),
            AUTH.to_owned(),
            None,
        )
        .await
        .unwrap();
    assert_eq!(first.store.lock().await.subscriptions.len(), 1);
    assert!(second.store.lock().await.subscriptions.is_empty());
}

#[tokio::test]
async fn a_new_subscription_reclaims_dead_slots() {
    let (_directory, push) = push().await;
    {
        // Ten rows a dispatch can never reach, as an upgraded Space may
        // hold: legacy rows without a session, and rows whose session is
        // gone.
        let mut store = push.store.lock().await;
        store.subscriptions = (0..10)
            .map(|index| Subscription {
                endpoint: format!("https://push.example.com/{index}"),
                p256dh: P256DH.to_owned(),
                auth: AUTH.to_owned(),
                account: Id::new(),
                // Half are legacy rows from another account, half name a
                // session that is gone.
                session: (index % 2 == 1).then(Id::new),
            })
            .collect();
    }
    let account = Id::new();
    let session = Id::new();
    let live = std::collections::HashSet::from([session]);
    push.subscribe(
        account,
        session,
        "https://push.example.com/new".to_owned(),
        P256DH.to_owned(),
        AUTH.to_owned(),
        Some(&live),
    )
    .await
    .unwrap();
    let store = push.store.lock().await;
    assert_eq!(
        store.subscriptions.len(),
        1,
        "rows no live session reaches are reclaimed"
    );
    assert_eq!(store.subscriptions[0].session, Some(session));
}

#[tokio::test]
async fn a_new_subscription_keeps_another_accounts_live_device() {
    let (_directory, push) = push().await;
    let other_session = Id::new();
    let other_account = Id::new();
    {
        let mut store = push.store.lock().await;
        store.subscriptions.push(Subscription {
            endpoint: "https://push.example.com/other".to_owned(),
            p256dh: P256DH.to_owned(),
            auth: AUTH.to_owned(),
            account: other_account,
            session: Some(other_session),
        });
        for index in 0..9 {
            store.subscriptions.push(Subscription {
                endpoint: format!("https://push.example.com/dead/{index}"),
                p256dh: P256DH.to_owned(),
                auth: AUTH.to_owned(),
                account: other_account,
                session: None,
            });
        }
    }
    let account = Id::new();
    let session = Id::new();
    let live = std::collections::HashSet::from([session, other_session]);
    push.subscribe(
        account,
        session,
        "https://push.example.com/new".to_owned(),
        P256DH.to_owned(),
        AUTH.to_owned(),
        Some(&live),
    )
    .await
    .unwrap();
    let store = push.store.lock().await;
    assert_eq!(store.subscriptions.len(), 2);
    assert!(
        store
            .subscriptions
            .iter()
            .any(|row| { row.account == other_account && row.session == Some(other_session) })
    );
}

fn automation_state() -> (ReplayState, Id, Id, Id, Id, Id) {
    let (mut state, user, bot, chat, run) = state();
    let work = Id::new();
    state.runs.get_mut(&run).unwrap().origin = neha::record::RunOrigin::Automation;
    state.runs.get_mut(&run).unwrap().automation = Some(work);
    state.automation.insert(
        work,
        neha_record::state::AutomationView {
            work,
            bot,
            conversation: chat,
            creator: user,
            name: "daily".to_owned(),
            trigger: neha::record::AutomationTrigger::Schedule(neha::record::AutomationSchedule {
                every_seconds: Some(300),
                ..Default::default()
            }),
            prompt: "do it".to_owned(),
            prompt_author: Some(user),
            time_zone: "UTC".to_owned(),
            paused: false,
            done: false,
            next_due: None,
            failures: 0,
            seq: Seq::ZERO,
            fingerprint: None,
            trigger_generation: 0,
            last_failed_run: None,
            can_manage: None,
            workday_calendar_known: None,
            webhook_secret_configured: false,
            webhook_queued_count: 0,
        },
    );
    (state, user, bot, chat, run, work)
}

#[tokio::test]
async fn an_automation_result_is_addressed_only_to_its_creator() {
    let (mut state, user, _bot, _chat, run, _work) = automation_state();
    let (_directory, push) = push().await;
    push.subscribe(
        user,
        Id::new(),
        "https://push.example.com/a".to_owned(),
        P256DH.to_owned(),
        AUTH.to_owned(),
        None,
    )
    .await
    .unwrap();
    let notice = push
        .notices(
            &event(
                EventKind::RunFinished,
                user,
                serde_json::json!({"run": run, "status": "succeeded"}),
            ),
            &state,
        )
        .into_iter()
        .next()
        .unwrap();
    assert_eq!(notice.account, user);
    assert_eq!(notice.kind, "finished");
    state.runs.get_mut(&run).unwrap().quiet = true;
    assert!(
        push.notices(
            &event(
                EventKind::RunFinished,
                user,
                serde_json::json!({"run": run, "status": "succeeded"}),
            ),
            &state,
        )
        .is_empty()
    );
}

#[test]
fn a_silent_automation_notifies_only_when_it_answers_or_fails() {
    let (mut state, user, _bot, _chat, run, _work) = automation_state();
    let reply = state.runs[&run].reply.expect("the fixture reply");
    state.runs.get_mut(&run).unwrap().reply = None;
    let silent = event(
        EventKind::RunFinished,
        user,
        serde_json::json!({"run": run, "status": "succeeded"}),
    );
    assert!(
        super::finished(&silent, &state, &projections_from_state(&state)).is_none(),
        "a silent Automation Run sends no notification"
    );

    state.runs.get_mut(&run).unwrap().reply = Some(reply);
    let answered = event(
        EventKind::RunFinished,
        user,
        serde_json::json!({"run": run, "status": "succeeded", "reply": reply}),
    );
    let notice = super::finished(&answered, &state, &projections_from_state(&state))
        .expect("an answered Automation Run notifies its creator");
    assert_eq!(notice.kind, "finished");

    state.runs.get_mut(&run).unwrap().reply = None;
    let failed = event(
        EventKind::RunFinished,
        user,
        serde_json::json!({"run": run, "status": "failed", "error": "boom"}),
    );
    let notice = super::finished(&failed, &state, &projections_from_state(&state))
        .expect("a failed Automation Run still notifies");
    assert_eq!(notice.kind, "failed");

    let busy = event(
        EventKind::RunFinished,
        user,
        serde_json::json!({
            "run": run,
            "status": "failed",
            "error": neha::computer::HOSTED_COMPUTER_BUSY_REFUSAL,
        }),
    );
    assert!(
        super::finished(&busy, &state, &projections_from_state(&state)).is_none(),
        "an Automation Run the Hosted Worker queue refused sends no notification"
    );

    // An ordinary User Run keeps notifying on the same failure.
    let mut user_state = state.clone();
    user_state.runs.get_mut(&run).unwrap().origin = neha::record::RunOrigin::User;
    let user_busy = event(
        EventKind::RunFinished,
        user,
        serde_json::json!({
            "run": run,
            "status": "failed",
            "error": neha::computer::HOSTED_COMPUTER_BUSY_REFUSAL,
        }),
    );
    assert!(
        super::finished(
            &user_busy,
            &user_state,
            &projections_from_state(&user_state)
        )
        .is_some(),
        "a User Run must still notify when the queue was busy"
    );

    state
        .runs
        .get_mut(&run)
        .unwrap()
        .actions
        .push(neha_record::state::ActionView {
            id: Id::new(),
            step: 1,
            tool: neha::tool::PRESENT_CARD.to_owned(),
            arguments: serde_json::json!({}),
            server: None,
            computer: None,
            skill: None,
            script: None,
            script_sha256: None,
            finished: true,
            status: neha::record::ActionStatus::Succeeded,
            output: String::new(),
            shell: None,
            truncated: false,
            omitted_bytes: 0,
            error: None,
            image: None,
            refused_reason: None,
            refused_computer: None,
        });
    let card_only = event(
        EventKind::RunFinished,
        user,
        serde_json::json!({"run": run, "status": "succeeded"}),
    );
    assert!(
        super::finished(&card_only, &state, &projections_from_state(&state)).is_some(),
        "an Automation Run that presented a card still notifies"
    );
}

#[tokio::test]
async fn a_finished_run_names_its_chat_and_reply() {
    let (state, user, _, chat, run) = state();
    let (_directory, push) = push().await;
    push.subscribe(
        user,
        Id::new(),
        "https://push.example.com/a".to_owned(),
        P256DH.to_owned(),
        AUTH.to_owned(),
        None,
    )
    .await
    .unwrap();
    let notice = push
        .notices(
            &event(
                EventKind::RunFinished,
                user,
                serde_json::json!({
                    "run": run,
                    "status": "succeeded",
                }),
            ),
            &state,
        )
        .into_iter()
        .next()
        .unwrap();
    assert_eq!(notice.account, user);
    assert_eq!(notice.kind, "finished");
    assert_eq!(notice.title, "Scout");
    assert!(notice.url.contains(&format!("chat={chat}")));
    assert!(notice.url.contains("message="));
}

#[tokio::test]
async fn the_next_send_rechecks_mute_and_the_subscription() {
    use Readiness::{Gone, Muted, Ready};

    let (_directory, push) = push().await;
    let account = Id::new();
    push.subscribe(
        account,
        Id::new(),
        "https://push.example.com/first".to_owned(),
        P256DH.to_owned(),
        AUTH.to_owned(),
        None,
    )
    .await
    .unwrap();
    push.subscribe(
        account,
        Id::new(),
        "https://push.example.com/second".to_owned(),
        P256DH.to_owned(),
        AUTH.to_owned(),
        None,
    )
    .await
    .unwrap();
    let (first, second, live) = {
        let store = push.store.lock().await;
        let live = store
            .subscriptions
            .iter()
            .filter_map(|subscription| subscription.session)
            .collect();
        (
            store.subscriptions[0].clone(),
            store.subscriptions[1].clone(),
            live,
        )
    };
    let notice = Notice {
        account,
        actor: None,
        bot: None,
        conversation: Id::new(),
        thread: None,
        scope: neha::record::NotificationScope::Space,
        attention: crate::presence::NoticeKind::Result,
        title: "Scout".to_owned(),
        kind: "finished",
        url: "/?chat=1".to_owned(),
        tag: "chat-1".to_owned(),
        run: None,
        source_run: None,
        tier: NoticeTier::T2,
        count: None,
    };
    assert!(matches!(
        push.readiness(&notice, &first, &live, false).await,
        Ready
    ));
    push.unsubscribe(account, &second.endpoint).await.unwrap();
    assert!(matches!(
        push.readiness(&notice, &second, &live, false).await,
        Gone
    ));
    assert!(matches!(
        push.readiness(&notice, &first, &live, false).await,
        Ready
    ));
    assert!(matches!(
        push.readiness(&notice, &first, &live, true).await,
        Muted
    ));
}

#[tokio::test]
async fn a_revoked_session_receives_no_notice() {
    let (_directory, push) = push().await;
    let account = Id::new();
    let session = Id::new();
    push.subscribe(
        account,
        session,
        "https://push.example.com/a".to_owned(),
        P256DH.to_owned(),
        AUTH.to_owned(),
        None,
    )
    .await
    .unwrap();
    let notice = Notice {
        account,
        actor: None,
        bot: None,
        conversation: Id::new(),
        thread: None,
        scope: neha::record::NotificationScope::Space,
        attention: crate::presence::NoticeKind::Result,
        title: "Scout".to_owned(),
        kind: "finished",
        url: "/?chat=1".to_owned(),
        tag: "chat-1".to_owned(),
        run: None,
        source_run: None,
        tier: NoticeTier::T2,
        count: None,
    };
    let dead = std::collections::HashSet::new();
    assert!(
        push.jobs(&notice, &dead).await.is_none(),
        "a device whose session is gone receives nothing"
    );
    let subscription = push.store.lock().await.subscriptions[0].clone();
    assert!(matches!(
        push.readiness(&notice, &subscription, &dead, false).await,
        Readiness::Gone
    ));

    let live = std::collections::HashSet::from([session]);
    assert!(push.jobs(&notice, &live).await.is_some());
    let subscription = push.store.lock().await.subscriptions[0].clone();
    assert!(matches!(
        push.readiness(&notice, &subscription, &live, false).await,
        Readiness::Ready
    ));
}

#[tokio::test]
async fn a_muted_space_builds_no_notice() {
    let (mut state, user, _, _, run) = state();
    let (_directory, push) = push().await;
    push.subscribe(
        user,
        Id::new(),
        "https://push.example.com/a".to_owned(),
        P256DH.to_owned(),
        AUTH.to_owned(),
        None,
    )
    .await
    .unwrap();
    state
        .notification_mutes
        .insert((user, neha::record::NotificationScope::Space), true);
    let finished = event(
        EventKind::RunFinished,
        user,
        serde_json::json!({"run": run, "status": "succeeded"}),
    );
    assert!(push.notices(&finished, &state).is_empty());
    state
        .notification_mutes
        .insert((user, neha::record::NotificationScope::Space), false);
    assert_eq!(push.notices(&finished, &state).len(), 1);
}

#[tokio::test]
async fn an_approval_names_its_chat_and_card() {
    let (state, user, bot, chat, run) = state();
    let (_directory, push) = push().await;
    push.subscribe(
        user,
        Id::new(),
        "https://push.example.com/a".to_owned(),
        P256DH.to_owned(),
        AUTH.to_owned(),
        None,
    )
    .await
    .unwrap();
    let approval = Id::new();
    let notice = push
        .notices(
            &event(
                EventKind::ApprovalRequested,
                user,
                serde_json::json!({
                    "approval": approval,
                    "run": run,
                    "bot": bot,
                    "computer": Id::new(),
                    "chat": chat,
                    "acting": user,
                    "action": Id::new(),
                    "index": 0,
                    "step": 1,
                    "call": "call",
                    "tool": "shell",
                    "arguments": {},
                    "summary": "Run a command",
                    "reason": "rule",
                    "ambiguous": false,
                    "rule": null,
                    "lasting_scope": null,
                    "grant_folder": null,
                    "cautions": ["not_undoable"],
                }),
            ),
            &state,
        )
        .into_iter()
        .next()
        .unwrap();
    assert_eq!(notice.kind, "approval");
    assert_eq!(notice.url, format!("/?chat={chat}&approval={approval}"));
}

#[tokio::test]
async fn a_group_question_notices_its_acting_member() {
    let (mut state, user, bot, chat, run) = state();
    let other = Id::new();
    state.chats.clear();
    let source_id = state.runs[&run].message;
    let mut source = state
        .cold()
        .message_values()
        .into_iter()
        .find(|message| message.id == source_id)
        .unwrap()
        .clone();
    source.thread_id = Some(chat);
    set_messages(&mut state, [source]);
    state.runs.get_mut(&run).unwrap().reply = None;
    state.users.insert(
        user,
        UserView {
            id: user,
            display_name: "Ada".to_owned(),
            role: neha::role::Role::Member,
            authenticator: false,
        },
    );
    state.users.insert(
        other,
        UserView {
            id: other,
            display_name: "Grace".to_owned(),
            role: neha::role::Role::Member,
            authenticator: false,
        },
    );
    state.groups.insert(
        chat,
        neha_record::state::GroupView {
            description: None,
            id: chat,
            owner: user,
            name: "Team".to_owned(),
            created: Timestamp::UNIX_EPOCH,
            members: vec![
                neha_record::state::GroupMemberView {
                    member: neha::record::GroupMemberRef::User { id: user },
                    added_by: None,
                    role: neha::record::GroupRole::Post,
                    subscription: None,
                },
                neha_record::state::GroupMemberView {
                    member: neha::record::GroupMemberRef::Bot { id: bot },
                    added_by: Some(user),
                    role: neha::record::GroupRole::Post,
                    subscription: Some(neha::record::GroupBotSubscription::Mentions),
                },
                neha_record::state::GroupMemberView {
                    member: neha::record::GroupMemberRef::User { id: other },
                    added_by: Some(user),
                    role: neha::record::GroupRole::Post,
                    subscription: None,
                },
            ],
            everyone: None,
            status: neha_record::state::ChatStatus::Idle,
            active_runs: Vec::new(),
            deleted_bots: Vec::new(),
            board_id: None,
            archived: false,
            background: None,
            canvas: None,
            canvas_present: None,
            last_message_preview: None,

            has_archived_tasks: None,
        },
    );
    let (_directory, push) = push().await;
    push.subscribe(
        user,
        Id::new(),
        "https://push.example.com/a".to_owned(),
        P256DH.to_owned(),
        AUTH.to_owned(),
        None,
    )
    .await
    .unwrap();
    push.subscribe(
        other,
        Id::new(),
        "https://push.example.com/b".to_owned(),
        P256DH.to_owned(),
        AUTH.to_owned(),
        None,
    )
    .await
    .unwrap();
    let question = Id::new();
    let notices = push.notices(
        &event(
            EventKind::QuestionRequested,
            user,
            serde_json::json!({
                "question": question,
                "message": Id::new(),
                "run": run,
                "chat": chat,
                "bot": bot,
                "acting": user,
                "step": 1,
                "index": 0,
                "call": "call",
                "input": {"text": "Continue?"},
                "expires_at": null,
            }),
        ),
        &state,
    );
    // The other Post member may cover the Question (L2) but never receives a
    // push notification for it.
    assert_eq!(notices.len(), 1);
    assert_eq!(notices[0].account, user);
    let notice = &notices[0];
    assert_eq!(notice.kind, "question");
    assert_eq!(
        notice.url,
        format!("/?chat={chat}&thread={chat}&question={question}")
    );
}

#[tokio::test]
async fn a_credential_request_names_its_chat_and_card() {
    let (state, user, bot, chat, run) = state();
    let (_directory, push) = push().await;
    push.subscribe(
        user,
        Id::new(),
        "https://push.example.com/a".to_owned(),
        P256DH.to_owned(),
        AUTH.to_owned(),
        None,
    )
    .await
    .unwrap();
    let request = Id::new();
    let notice = push
        .notices(
            &event(
                EventKind::VaultRequested,
                user,
                serde_json::json!({
                    "request": request,
                    "run": run,
                    "chat": chat,
                    "bot": bot,
                    "acting": user,
                    "step": 1,
                    "index": 0,
                    "call": "call",
                    "kind": "secret",
                    "name": "site-api-key",
                    "label": "Deploy key",
                    "purpose": "Push the release",
                    "replace": null,
                }),
            ),
            &state,
        )
        .into_iter()
        .next()
        .unwrap();
    assert_eq!(notice.account, user);
    assert_eq!(notice.kind, "credential");
    assert_eq!(
        notice.title, "Scout",
        "the payload names the Bot, not the work it does"
    );
    assert!(
        !format!("{}{}", notice.title, notice.url).contains("Deploy key"),
        "the request's label stays in the Chat: {} {}",
        notice.title,
        notice.url
    );
    assert_eq!(
        notice.url,
        format!("/?chat={chat}&credential={request}"),
        "the link opens the Chat where the User answers"
    );
    assert_eq!(notice.tag, format!("summon:{chat}"));
}

#[tokio::test]
async fn a_stopped_automation_notice_survives_its_conversation() {
    let (state, user, bot, _chat, _run) = state();
    let missing = Id::new();
    let stopped_event = event(
        EventKind::AutomationStopped,
        user,
        serde_json::json!({
            "work": Id::new(),
            "bot": bot,
            "creator": user,
            "conversation": missing,
        }),
    );
    let notice = super::stopped(&stopped_event, &state).unwrap();
    assert_eq!(notice.account, user);
    assert_eq!(notice.kind, "automation_stopped");
    assert_eq!(notice.title, "Automation stopped");
    assert_eq!(notice.url, "/");
    assert!(notice.actor.is_none());
    assert_eq!(notice.bot, Some(bot));
    assert!(matches!(notice.scope, NotificationScope::Space));
}

#[tokio::test]
async fn progress_and_other_users_are_not_noticed() {
    let (state, user, _, _, run) = state();
    let (_directory, push) = push().await;
    push.subscribe(
        user,
        Id::new(),
        "https://push.example.com/a".to_owned(),
        P256DH.to_owned(),
        AUTH.to_owned(),
        None,
    )
    .await
    .unwrap();
    assert!(
        push.notices(
            &event(EventKind::RunStep, user, serde_json::json!({})),
            &state
        )
        .is_empty()
    );
    assert!(
        push.notices(
            &event(
                EventKind::RunFinished,
                Id::new(),
                serde_json::json!({"run": Id::new(), "status": "failed"}),
            ),
            &state
        )
        .is_empty()
    );
    assert!(
        push.notices(
            &event(
                EventKind::RunFinished,
                user,
                serde_json::json!({"run": run, "status": "cancelled"}),
            ),
            &state
        )
        .is_empty()
    );
}

#[tokio::test]
async fn group_audiences_follow_explicit_addresses_and_user_mentions() {
    let (mut state, owner, bot, group, run) = state();
    let other = Id::new();
    state.chats.clear();
    *state.cold_mut() = ColdStore::complete();
    // The fixture's reply Message did not survive the replaced cold history.
    // Give the Run a real Bot answer in this Group: the case under test is the
    // audience rule, and a silently finished Run is a different behavior.
    let answer = Id::new();
    state
        .cold_mut()
        .push_message(board_message(answer, group, Author::Bot(bot), Vec::new()));
    state.runs.get_mut(&run).unwrap().reply = Some(answer);
    state.groups.insert(
        group,
        neha_record::state::GroupView {
            description: None,
            id: group,
            owner,
            name: "Team".to_owned(),
            created: Timestamp::UNIX_EPOCH,
            members: vec![
                neha_record::state::GroupMemberView {
                    member: neha::record::GroupMemberRef::User { id: owner },
                    added_by: None,
                    role: neha::record::GroupRole::Post,
                    subscription: None,
                },
                neha_record::state::GroupMemberView {
                    member: neha::record::GroupMemberRef::User { id: other },
                    added_by: None,
                    role: neha::record::GroupRole::Post,
                    subscription: None,
                },
                neha_record::state::GroupMemberView {
                    member: neha::record::GroupMemberRef::Bot { id: bot },
                    added_by: Some(owner),
                    role: neha::record::GroupRole::Post,
                    subscription: Some(neha::record::GroupBotSubscription::Mentions),
                },
            ],
            everyone: None,
            status: neha_record::state::ChatStatus::Idle,
            active_runs: Vec::new(),
            deleted_bots: Vec::new(),
            board_id: None,
            archived: false,
            background: None,
            canvas: None,
            canvas_present: None,
            last_message_preview: None,

            has_archived_tasks: None,
        },
    );
    let source = Id::new();
    state.runs.get_mut(&run).unwrap().message = source;
    state
        .cold_mut()
        .push_message(neha_record::state::MessageView {
            task_status: None,
            id: source,
            chat: group,
            author: Author::User(owner),
            acting: None,
            text: "work".to_owned(),
            file: None,
            files: Vec::new(),
            card: None,
            at: Timestamp::UNIX_EPOCH,
            seq: Seq::ZERO,
            run: None,
            runs: Vec::new(),
            mentions: vec![bot],
            all_bots: false,
            thread_id: Some(source),
            reply_to: None,
            handoff: None,
            compacted: Some(false),
            compacted_summary: None,
            run_summary: None,

            automation: None,
            app_context: Vec::new(),
            source_channel: None,
        });
    let (_directory, push) = push().await;
    for user in [owner, other] {
        push.subscribe(
            user,
            Id::new(),
            format!("https://push.example.com/{user}"),
            P256DH.to_owned(),
            AUTH.to_owned(),
            None,
        )
        .await
        .unwrap();
    }
    let finished = event(
        EventKind::RunFinished,
        owner,
        serde_json::json!({"run": run, "status": "succeeded"}),
    );
    assert!(
        push.notices(&finished, &state).is_empty(),
        "an ordinary Group RunFinished is T3a"
    );
    let source_id = state.runs[&run].message;
    let mut source = state
        .cold()
        .message_values()
        .into_iter()
        .find(|message| message.id == source_id)
        .unwrap()
        .clone();
    source.mentions.clear();
    state.cold_mut().push_message(source.clone());
    assert!(push.notices(&finished, &state).is_empty());
    let bot_reply = Id::new();
    let mut replied = source.clone();
    replied.id = bot_reply;
    replied.author = Author::Bot(bot);
    state.cold_mut().push_message(replied);
    source.reply_to = Some(bot_reply);
    state.cold_mut().push_message(source);
    assert!(push.notices(&finished, &state).is_empty());

    let mut mentioned_message = state
        .cold()
        .message_values()
        .into_iter()
        .find(|message| message.id == source_id)
        .unwrap()
        .clone();
    mentioned_message.id = Id::new();
    mentioned_message.thread_id = Some(mentioned_message.id);
    mentioned_message.mentions = vec![other];
    let mentioned_id = mentioned_message.id;
    state.cold_mut().push_message(mentioned_message);
    let mut mentioned = event(
        EventKind::MessageAdded,
        owner,
        serde_json::json!({
            "message": mentioned_id,
            "chat": group,
            "text": "@Eve look",
            "mentions": [other],
        }),
    );
    mentioned.author = Author::User(owner);
    mentioned.acting = None;
    let notices = push.notices(&mentioned, &state);
    assert_eq!(notices.len(), 1);
    assert_eq!(notices[0].account, other);
    assert_eq!(notices[0].kind, "message");
    assert_eq!(notices[0].tag, format!("summon:{group}:{mentioned_id}"));

    let mut all = mentioned.clone();
    all.data["text"] = serde_json::json!("@all look");
    all.data["mentions"] = serde_json::json!([owner, other]);
    let notices = push.notices(&all, &state);
    assert_eq!(notices.len(), 1, "@all is a T2 broadcast to other readers");
    assert_eq!(notices[0].account, other);
    assert_eq!(notices[0].kind, "announcement");
    assert_eq!(notices[0].tag, format!("update:{group}"));
    assert_eq!(
        notices[0].attention,
        crate::presence::NoticeKind::Result,
        "a T2 announcement is suppressed by any active desktop lease"
    );
    let clock = std::sync::Arc::new(neha_record::clock::ManualClock::default());
    let presence = crate::presence::Presence::with_clock(clock);
    let session = Id::new();
    let connection = Id::new();
    presence.connect(other, session, connection, None);
    presence.report(other, connection, true, Some(Id::new()));
    assert!(
        presence.suppresses_thread(
            other,
            notices[0].attention,
            notices[0].conversation,
            notices[0].thread,
        ),
        "a lease on another conversation suppresses @all"
    );

    let mut direct_all = mentioned.clone();
    direct_all.data["text"] = serde_json::json!("@all direct");
    direct_all.data["all_bots"] = serde_json::json!(true);
    direct_all.data["mentions"] = serde_json::json!([]);
    let notices = push.notices(&direct_all, &state);
    assert_eq!(
        notices.len(),
        1,
        "all_bots broadcasts directly without naming every reader in mentions"
    );
    assert_eq!(notices[0].account, other);
    assert_eq!(notices[0].kind, "announcement");

    let mut self_mention = mentioned.clone();
    self_mention.data["text"] = serde_json::json!("@Ada note");
    self_mention.data["mentions"] = serde_json::json!([owner]);
    assert!(
        push.notices(&self_mention, &state).is_empty(),
        "a non-broadcast mention never notifies its own author"
    );

    all.data["text"] = serde_json::json!("ordinary post");
    all.data["mentions"] = serde_json::json!([]);
    assert!(push.notices(&all, &state).is_empty());
}

#[tokio::test]
async fn the_benchmark_switch_is_opt_in() {
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "push::tests::benchmark_environment_probe_child"])
        .env("NEHA_PUSH_ALLOW_BENCHMARK_IP", "1")
        .status()
        .unwrap();
    assert!(status.success());
}

#[tokio::test]
async fn a_standard_proxy_variable_is_not_discarded() {
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "push::tests::standard_proxy_environment_probe_child",
        ])
        .env("NEHA_TEST_STANDARD_PROXY", "1")
        .env("HTTPS_PROXY", "http://127.0.0.1:9")
        .status()
        .unwrap();
    assert!(status.success());
}

#[tokio::test]
async fn an_explicit_push_proxy_receives_the_delivery() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut request = Vec::new();
        loop {
            let mut chunk = [0_u8; 4096];
            let read = tokio::io::AsyncReadExt::read(&mut socket, &mut chunk)
                .await
                .unwrap();
            request.extend_from_slice(&chunk[..read]);
            if read == 0 || request.windows(4).any(|window| window == b"\r\n\r\n") {
                break;
            }
        }
        assert!(String::from_utf8_lossy(&request).starts_with("POST http://1.1.1.1/push HTTP/1.1"));
        tokio::io::AsyncWriteExt::write_all(
            &mut socket,
            b"HTTP/1.1 201 Created\r\ncontent-length: 0\r\n\r\n",
        )
        .await
        .unwrap();
    });
    let status = tokio::task::spawn_blocking(move || {
        std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "push::tests::proxy_probe_child", "--nocapture"])
            .env("NEHA_TEST_PROXY_PROBE", "1")
            .env("NEHA_PUSH_PROXY", format!("http://{address}"))
            .env("NO_PROXY", "")
            .env_remove("HTTPS_PROXY")
            .env_remove("ALL_PROXY")
            .status()
            .unwrap()
    })
    .await
    .unwrap();
    assert!(
        status.success(),
        "the explicit proxy must receive push delivery"
    );
    tokio::time::timeout(Duration::from_secs(10), server)
        .await
        .expect("the mock push proxy must receive the child request within 10s")
        .unwrap();
}

#[tokio::test]
async fn an_explicit_proxy_does_not_bypass_private_address_refusal() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let proxy = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut request = Vec::new();
        loop {
            let mut chunk = [0_u8; 4096];
            let read = tokio::io::AsyncReadExt::read(&mut socket, &mut chunk)
                .await
                .unwrap();
            request.extend_from_slice(&chunk[..read]);
            if read == 0 || request.windows(4).any(|window| window == b"\r\n\r\n") {
                break;
            }
        }
        tokio::io::AsyncWriteExt::write_all(
            &mut socket,
            b"HTTP/1.1 201 Created\r\ncontent-length: 0\r\n\r\n",
        )
        .await
        .unwrap();
    });
    let client = Arc::new(
        reqwest::Client::builder()
            .proxy(reqwest::Proxy::all(format!("http://{address}")).unwrap())
            .build()
            .unwrap(),
    );
    let directory = tempfile::tempdir().unwrap();
    let home = Home::open(directory.path()).unwrap();
    let store = Arc::new(DatabaseStore::open_fast_for_test(&home).await.unwrap());
    let secrets = Arc::new(
        Secrets::load_fast_for_test(&home, store.backend(), store.space_scope().to_owned())
            .await
            .unwrap(),
    );
    let mut push = Push::with_http(
        store.backend(),
        secrets,
        "mailto:test@example.com".to_owned(),
        client,
    )
    .await;
    let push = Arc::get_mut(&mut push).unwrap();
    push.set_address_policy_for_test(AddressPolicy {
        allow_loopback: false,
        allow_benchmark: false,
    });
    let subscription = Subscription {
        endpoint: "http://localhost/push".to_owned(),
        p256dh: P256DH.to_owned(),
        auth: AUTH.to_owned(),
        account: Id::new(),
        session: None,
    };
    assert!(matches!(
        push.deliver(&subscription, br#"{"kind":"finished"}"#).await,
        Delivery::Failed(FailureKind::DnsNonPublic)
    ));
    proxy.abort();
    let _ = proxy.await;
}

#[test]
fn proxy_probe_child() {
    if std::env::var("NEHA_TEST_PROXY_PROBE").as_deref() != Ok("1") {
        return;
    }
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let (_directory, push) = push().await;
        let subscription = Subscription {
            endpoint: "http://1.1.1.1/push".to_owned(),
            p256dh: P256DH.to_owned(),
            auth: AUTH.to_owned(),
            account: Id::new(),
            session: None,
        };
        assert!(matches!(
            push.deliver(&subscription, br#"{"kind":"finished"}"#).await,
            Delivery::Sent
        ));
    });
}

#[tokio::test]
async fn projected_finish_keeps_its_thread_and_fails_closed_after_deletion() {
    let (mut state, owner, bot, group, run) = state();
    let thread = Id::new();
    let reply = state.runs[&run].reply.unwrap();
    state.chats.clear();
    let messages: Vec<_> = state
        .cold()
        .message_values()
        .into_iter()
        .cloned()
        .map(|mut message| {
            message.chat = group;
            message.thread_id = Some(thread);
            message
        })
        .collect();
    set_messages(&mut state, messages);
    state.runs.get_mut(&run).unwrap().chat = group;
    state.groups.insert(
        group,
        neha_record::state::GroupView {
            description: None,
            id: group,
            owner,
            name: "Team".to_owned(),
            created: Timestamp::UNIX_EPOCH,
            members: vec![neha_record::state::GroupMemberView {
                member: neha::record::GroupMemberRef::User { id: owner },
                added_by: None,
                role: neha::record::GroupRole::Post,
                subscription: None,
            }],
            everyone: None,
            status: neha_record::state::ChatStatus::Idle,
            active_runs: Vec::new(),
            deleted_bots: Vec::new(),
            board_id: None,
            archived: false,
            background: None,
            canvas: None,
            canvas_present: None,
            last_message_preview: None,

            has_archived_tasks: None,
        },
    );
    let source_id = state.runs[&run].message;
    let mut source = state
        .cold()
        .message_values()
        .into_iter()
        .find(|message| message.id == source_id)
        .unwrap()
        .clone();
    source.mentions.push(bot);
    state.cold_mut().push_message(source);
    let mut finished = event(
        EventKind::RunFinished,
        owner,
        serde_json::json!({"run": run, "status": "failed", "reply": reply}),
    );
    finished.author = Author::Bot(bot);
    let notice = super::finished(&finished, &state, &projections_from_state(&state)).unwrap();
    assert_eq!(notice.account, owner);
    assert_eq!(notice.title, "Scout · Team");
    assert!(matches!(notice.scope, NotificationScope::Group { group: id } if id == group));
    assert_eq!(notice.kind, "failed");
    assert_eq!(notice.tag, format!("summon:{group}:{thread}"));
    assert_eq!(
        notice.url,
        format!("/?chat={group}&thread={thread}&message={reply}")
    );

    // Identical Bot and Group names deduplicate to one segment.
    let mut same_name_state = state.clone();
    same_name_state.groups.get_mut(&group).unwrap().name = "Scout".to_owned();
    let dedup_notice = super::finished(
        &finished,
        &same_name_state,
        &projections_from_state(&same_name_state),
    )
    .unwrap();
    assert_eq!(dedup_notice.title, "Scout");

    let mut wrong_actor = finished.clone();
    wrong_actor.acting = Some(Id::new());
    assert!(super::finished(&wrong_actor, &state, &projections_from_state(&state)).is_none());

    let mut missing_run = projections_from_state(&state);
    missing_run.runs.clear();
    assert!(super::finished(&finished, &state, &missing_run).is_none());
    let mut missing_source = projections_from_state(&state);
    missing_source.messages.remove(&state.runs[&run].message);
    assert!(super::finished(&finished, &state, &missing_source).is_none());
    let mut missing_reply = projections_from_state(&state);
    missing_reply.messages.remove(&reply);
    assert!(super::finished(&finished, &state, &missing_reply).is_none());
    let mut deleted_bot = projections_from_state(&state);
    deleted_bot.bot_names.clear();
    assert!(super::finished(&finished, &state, &deleted_bot).is_none());
    state.groups.clear();
    assert!(super::finished(&finished, &state, &projections_from_state(&state)).is_none());
}

#[test]
fn a_push_request_has_a_vapid_and_encrypted_body() {
    use aes_gcm::aead::{Aead as _, KeyInit as _};
    use aes_gcm::{Aes128Gcm, Nonce};
    use hkdf::Hkdf;
    use p256::SecretKey;
    use p256::ecdh::diffie_hellman;
    use p256::elliptic_curve::Generate as _;
    use p256::elliptic_curve::sec1::ToSec1Point as _;
    use sha2::Sha256;

    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            let mut body = Vec::new();
            loop {
                let mut chunk = [0_u8; 4096];
                let read = tokio::io::AsyncReadExt::read(&mut socket, &mut chunk)
                    .await
                    .unwrap();
                request.extend_from_slice(&chunk[..read]);
                if request.windows(4).any(|window| window == b"\r\n\r\n") {
                    break;
                }
            }
            let split = request
                .windows(4)
                .position(|window| window == b"\r\n\r\n")
                .unwrap()
                + 4;
            let headers = String::from_utf8_lossy(&request[..split]).to_string();
            let length = headers
                .lines()
                .find_map(|line| line.strip_prefix("content-length: "))
                .and_then(|value| value.trim().parse::<usize>().ok())
                .unwrap_or(0);
            body.extend_from_slice(&request[split..]);
            while body.len() < length {
                let mut chunk = [0_u8; 4096];
                let read = tokio::io::AsyncReadExt::read(&mut socket, &mut chunk)
                    .await
                    .unwrap();
                if read == 0 {
                    break;
                }
                body.extend_from_slice(&chunk[..read]);
            }
            tokio::io::AsyncWriteExt::write_all(
                &mut socket,
                b"HTTP/1.1 201 Created\r\ncontent-length: 0\r\n\r\n",
            )
            .await
            .unwrap();
            (headers, body)
        });

        let browser = SecretKey::generate();
        let ua_public = browser
            .public_key()
            .to_sec1_point(false)
            .as_bytes()
            .to_vec();
        let auth: [u8; 16] = rand::random();
        let payload = br#"{"kind":"finished"}"#;
        let (_directory, push) = push().await;
        let subscription = Subscription {
            endpoint: format!("http://{address}/push"),
            p256dh: URL_SAFE_NO_PAD.encode(&ua_public),
            auth: URL_SAFE_NO_PAD.encode(auth),
            account: Id::new(),
            session: None,
        };
        let delivery = push.deliver(&subscription, payload).await;
        assert!(matches!(delivery, Delivery::Sent), "{delivery:?}");
        let (headers, body) = server.await.unwrap();
        assert!(headers.to_lowercase().contains("authorization: vapid t="));
        assert!(
            headers
                .to_lowercase()
                .contains("content-encoding: aes128gcm")
        );
        let public = push
            .vapid
            .lock()
            .unwrap()
            .as_ref()
            .map(|vapid| vapid.public.clone())
            .expect("a VAPID public key");
        assert!(headers.contains(&format!("k={public}")));
        assert_eq!(push.status().await.expect("push status").key, public);

        // Browser-side RFC8291 decryption: prove the body carries the
        // notification, not just that it has the expected headers.
        assert_eq!(u32::from_be_bytes(body[16..20].try_into().unwrap()), 4096);
        let id_length = body[20] as usize;
        assert_eq!(id_length, 65);
        let as_public = &body[21..21 + id_length];
        let ciphertext = &body[21 + id_length..];
        let ephemeral = p256::PublicKey::from_sec1_bytes(as_public).unwrap();
        let shared = diffie_hellman(browser.to_nonzero_scalar(), ephemeral.as_affine());
        let mut key_info = Vec::with_capacity(14 + 130);
        key_info.extend_from_slice(b"WebPush: info\0");
        key_info.extend_from_slice(&ua_public);
        key_info.extend_from_slice(as_public);
        let prk_key = Hkdf::<Sha256>::new(Some(&auth), shared.raw_secret_bytes().as_slice());
        let mut ikm = [0_u8; 32];
        prk_key.expand(&key_info, &mut ikm).unwrap();
        let prk = Hkdf::<Sha256>::new(Some(&body[..16]), &ikm);
        let mut cek = [0_u8; 16];
        prk.expand(b"Content-Encoding: aes128gcm\0", &mut cek)
            .unwrap();
        let mut nonce = [0_u8; 12];
        prk.expand(b"Content-Encoding: nonce\0", &mut nonce)
            .unwrap();
        let plaintext = Aes128Gcm::new_from_slice(&cek)
            .unwrap()
            .decrypt(&Nonce::from(nonce), ciphertext)
            .unwrap();
        let end = plaintext
            .iter()
            .rposition(|byte| *byte == 0x02)
            .expect("the final record delimiter");
        assert_eq!(&plaintext[..end], payload);
        assert!(plaintext[end + 1..].iter().all(|byte| *byte == 0));
    });
}

#[cfg(feature = "postgres")]
#[tokio::test]
async fn postgres_catch_up_delivers_a_batch_of_finished_runs() {
    let Some(url) = neha_record_sql::postgres::test_database_url() else {
        eprintln!("skipping PostgreSQL push test: NEHA_TEST_DATABASE_URL is not set");
        return;
    };
    let (pool, _schema) = neha_record_sql::postgres::test_pool_shared_space(&url)
        .await
        .unwrap();
    let control = neha_record_sql::postgres::control_pool_from(&pool)
        .await
        .unwrap();
    let directory = tempfile::tempdir().unwrap();
    let space = Id::new();
    let server = Arc::new(
        crate::server::SpaceServer::open_postgres_for_test(
            Home::open(directory.path().join(space.to_string())).unwrap(),
            (*pool).clone(),
            control,
            space,
        )
        .await
        .unwrap(),
    );
    server
        .push
        .set_address_policy_for_test(AddressPolicy::with_loopback());
    let account = server
        .identity
        .create_delegated_account("neha-host", "test:ada", "Ada", neha::role::Role::Member)
        .await
        .unwrap();
    let session = Id::new();
    crate::server::test_support::TestSessionAuthority::add(
        server.space_id.clone(),
        String::new(),
        crate::server::DelegatedIdentity {
            host_account_id: account.id,
            subject: "test:ada".to_owned(),
            display_name: "Ada".to_owned(),
            host_session_id: session,
            kind: "test".to_owned(),
            name: String::new(),
            created_at: 0,
            last_seen: 0,
            credential_source: crate::identity::DelegatedCredentialSource::HostSession,
        },
    );
    let account = account.id;
    let bot = Id::new();
    let chat = Id::new();
    let computer = Id::new();
    let runs = [Id::new(), Id::new()];
    let messages = [Id::new(), Id::new()];
    let replies = [Id::new(), Id::new()];
    let mut drafts = vec![
        neha::record::EventDraft::new(
            EventKind::UserJoined,
            Author::User(account),
            serde_json::json!({"display_name": "Ada", "is_admin": false}),
        ),
        neha::record::EventDraft::new(
            EventKind::ComputerCreated,
            Author::User(account),
            serde_json::json!({
                "computer": computer,
                "owner": account,
                "kind": "managed",
                "workspace": "/tmp/workspace",
            }),
        ),
        neha::record::EventDraft::new(
            EventKind::BotCreated,
            Author::User(account),
            serde_json::json!({
                "bot": bot,
                "owner": account,
                "name": "Scout",
                "computer": computer,
                "chat": chat,
            }),
        ),
        neha::record::EventDraft::new(
            EventKind::ChatCreated,
            Author::User(account),
            serde_json::json!({"chat": chat, "owner": account, "bot": bot}),
        ),
    ];
    for index in 0..2 {
        drafts.extend([
            neha::record::EventDraft::new(
                EventKind::MessageAdded,
                Author::User(account),
                serde_json::json!({
                    "message": messages[index],
                    "chat": chat,
                    "text": "hello",
                    "run": runs[index],
                    "runs": [runs[index]],
                }),
            ),
            neha::record::EventDraft::new(
                EventKind::RunQueued,
                Author::Bot(bot),
                serde_json::json!({
                    "run": runs[index],
                    "chat": chat,
                    "bot": bot,
                    "command": Id::new(),
                    "message": messages[index],
                    "settles_command": false,
                }),
            )
            .acting(account),
            neha::record::EventDraft::new(
                EventKind::RunStarted,
                Author::Bot(bot),
                serde_json::json!({
                    "run": runs[index],
                    "chat": chat,
                    "bot": bot,
                    "command": Id::new(),
                    "message": messages[index],
                }),
            )
            .acting(account),
        ]);
    }
    server
        .store
        .append(neha_record_sql::store::AppendRequest::new(
            Id::new(),
            "postgres-push-seed",
            drafts,
        ))
        .await
        .unwrap();
    let cursor = server.store.last_seq().await.unwrap();
    let mut drafts = Vec::new();
    for index in 0..2 {
        drafts.extend([
            neha::record::EventDraft::new(
                EventKind::MessageAdded,
                Author::Bot(bot),
                serde_json::json!({
                    "message": replies[index],
                    "chat": chat,
                    "text": "done",
                    "run": runs[index],
                    "reply_to": messages[index],
                }),
            )
            .acting(account),
            neha::record::EventDraft::new(
                EventKind::RunFinished,
                Author::Bot(bot),
                serde_json::json!({
                    "run": runs[index],
                    "status": "succeeded",
                    "reply": replies[index],
                }),
            )
            .acting(account),
        ]);
    }
    let appended = server
        .store
        .append(neha_record_sql::store::AppendRequest::new(
            Id::new(),
            "postgres-push-finish",
            drafts,
        ))
        .await
        .unwrap();
    let finished = appended.events.last().unwrap().seq;
    let (endpoint, device) = fake_push_service(201, 2).await;
    server
        .push
        .subscribe(
            account,
            session,
            endpoint,
            P256DH.to_owned(),
            AUTH.to_owned(),
            None,
        )
        .await
        .unwrap();
    let push_task = spawn(
        PushContext {
            push: Arc::clone(&server.push),
            store: Arc::clone(&server.store),
            state: server.state.clone(),
            events: server.events.clone(),
            host: Arc::clone(&server) as Arc<dyn PushHost>,
            clock: server.clock().clone(),
        },
        cursor,
        server.subscribe_stopping(),
    );
    tokio::time::timeout(std::time::Duration::from_secs(5), device)
        .await
        .expect("PostgreSQL catch-up delivered both finished Runs")
        .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while server
            .push
            .processed
            .load(std::sync::atomic::Ordering::SeqCst)
            < finished.as_i64() as u64
        {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("push processed the finish batch");
    push_task.abort();
    server.close();
    server.runs.shutdown().await;
    server.store.drain().await;
    server.store.checkpoint().await.unwrap();
}

/// A standalone Board, its Task Root, and a Run that claimed the Task.
fn board_state() -> (ReplayState, Id, Id, Id, Id, Id) {
    let (mut state, owner, bot, _chat, run) = state();
    state.chats.clear();
    *state.cold_mut() = ColdStore::complete();
    let board = Id::new();
    let root = Id::new();
    state.boards.insert(
        board,
        BoardView {
            description: None,
            board,
            owner,
            name: "Launch".to_owned(),
            claimants: Vec::new(),
            tags: Vec::new(),
            created: Timestamp::UNIX_EPOCH,
            standalone: true,
            members: vec![GroupMemberView {
                member: neha::record::GroupMemberRef::User { id: owner },
                added_by: None,
                role: neha::record::GroupRole::Manage,
                subscription: None,
            }],
            everyone: None,
            archived: false,
            canvas: None,
            canvas_present: Some(false),
            deleted_bots: Vec::new(),

            has_archived_tasks: None,
        },
    );
    state
        .cold_mut()
        .push_message(board_message(root, board, Author::User(owner), Vec::new()));
    let run_view = state.runs.get_mut(&run).unwrap();
    run_view.chat = board;
    run_view.message = root;
    run_view.origin = neha::record::RunOrigin::BoardTask;
    run_view.reply = None;
    let task = Id::new();
    state.cold_mut().insert_task(
        task,
        TaskView {
            task,
            group: board,
            root_message: root,
            origin_message: None,
            external_taint: None,
            thread: root,
            title: None,
            owner,
            assignee: None,
            tags: Vec::new(),
            needs: Vec::new(),
            state: neha::record::TaskState::Completed,
            active_run: None,
            claimed_by: None,
            created: Timestamp::UNIX_EPOCH,
            changed_seq: Seq::ZERO,
            state_reason: None,
            state_history: None,

            archived_at: None,
            state_changed_at: None,
            work_plan_summary: None,
        },
    );
    (state, owner, bot, board, run, root)
}

/// A legacy Group Task whose Root addresses the Bot that claims it.
fn group_task_state() -> (ReplayState, Id, Id, Id, Id, Id, Id) {
    let (mut state, owner, bot, _chat, run) = state();
    state.chats.clear();
    *state.cold_mut() = ColdStore::complete();
    let group = Id::new();
    let root = Id::new();
    state.groups.insert(
        group,
        GroupView {
            description: None,
            id: group,
            owner,
            name: "Team".to_owned(),
            created: Timestamp::UNIX_EPOCH,
            members: vec![
                GroupMemberView {
                    member: neha::record::GroupMemberRef::User { id: owner },
                    added_by: None,
                    role: neha::record::GroupRole::Manage,
                    subscription: None,
                },
                GroupMemberView {
                    member: neha::record::GroupMemberRef::Bot { id: bot },
                    added_by: Some(owner),
                    role: neha::record::GroupRole::Post,
                    subscription: None,
                },
            ],
            everyone: None,
            status: neha_record::state::ChatStatus::Idle,
            active_runs: Vec::new(),
            deleted_bots: Vec::new(),
            board_id: None,
            archived: false,
            background: None,
            canvas: None,
            canvas_present: None,
            last_message_preview: None,

            has_archived_tasks: None,
        },
    );
    state
        .cold_mut()
        .push_message(board_message(root, group, Author::User(owner), vec![bot]));
    let run_view = state.runs.get_mut(&run).unwrap();
    run_view.chat = group;
    run_view.message = root;
    run_view.origin = neha::record::RunOrigin::BoardTask;
    run_view.reply = None;
    let task = Id::new();
    state.cold_mut().insert_task(
        task,
        TaskView {
            task,
            group,
            root_message: root,
            origin_message: None,
            external_taint: None,
            thread: root,
            title: None,
            owner,
            assignee: None,
            tags: Vec::new(),
            needs: Vec::new(),
            state: neha::record::TaskState::Completed,
            active_run: None,
            claimed_by: None,
            created: Timestamp::UNIX_EPOCH,
            changed_seq: Seq::ZERO,
            state_reason: None,
            state_history: None,

            archived_at: None,
            state_changed_at: None,
            work_plan_summary: None,
        },
    );
    (state, owner, bot, group, run, root, task)
}

fn board_message(id: Id, board: Id, author: Author, mentions: Vec<Id>) -> MessageView {
    MessageView {
        task_status: None,
        id,
        chat: board,
        author,
        acting: None,
        text: "work".to_owned(),
        file: None,
        files: Vec::new(),
        card: None,
        at: Timestamp::UNIX_EPOCH,
        seq: Seq::ZERO,
        run: None,
        runs: Vec::new(),
        mentions,
        all_bots: false,
        thread_id: Some(id),
        reply_to: None,
        handoff: None,
        compacted: Some(false),
        compacted_summary: None,
        run_summary: None,
        automation: None,
        source_channel: None,
        app_context: Vec::new(),
    }
}

/// One Task transition recorded by a Bot acting for the Task's owner.
fn task_event(bot: Id, acting: Id, task: Id, state: &str) -> Event {
    let mut event = event(
        EventKind::TaskStateChanged,
        acting,
        serde_json::json!({"task": task, "state": state, "by": acting}),
    );
    event.author = Author::Bot(bot);
    event
}

#[tokio::test]
async fn a_board_task_result_notifies_its_owner_without_an_addressing_message() {
    let (mut state, owner, bot, board, _run, _root) = board_state();
    let task_view = state.tasks().next().expect("the Task").clone();
    let task = task_view.task;
    let (_directory, push) = push().await;
    let completed = task_event(bot, owner, task, "completed");
    assert!(
        push.notices(&completed, &state).is_empty(),
        "a default completed Board Task is T3a"
    );

    let failed = task_event(bot, owner, task, "failed");
    let notices = push.notices(&failed, &state);
    assert_eq!(notices.len(), 1);
    assert_eq!(notices[0].account, owner);
    assert_eq!(notices[0].scope, NotificationScope::Board { board });
    assert_eq!(
        notices[0].title,
        format!("{} · {}", state.bots[&bot].name, state.boards[&board].name)
    );
    assert_eq!(notices[0].kind, "failed");
    assert_eq!(
        notices[0].tag,
        format!("summon:{board}:{}", task_view.thread),
        "a blocking Task failure uses the T1 summon tag"
    );
    assert!(notices[0].url.contains(&format!("chat={board}")));

    // A Board Mute silences the failure, and the notice follows the Board Grant
    // rather than the Bot's usability.
    state
        .notification_mutes
        .insert((owner, NotificationScope::Board { board }), true);
    assert!(push.notices(&failed, &state).is_empty());
}

#[tokio::test]
async fn a_board_task_reports_one_completion_across_its_claim_and_delivery_runs() {
    let (mut state, owner, bot, _board, claim, _root) = board_state();
    let task = state.tasks().next().expect("the Task").task;
    let delivery = Id::new();
    let mut delivery_view = state.runs[&claim].clone();
    delivery_view.id = delivery;
    delivery_view.origin = neha::record::RunOrigin::SubagentDelivery;
    // A Board Task delivery continues the claim's binding Run.
    delivery_view.subagent_parent = Some(claim);
    state.runs.insert(delivery, delivery_view);
    let (_directory, push) = push().await;
    let claim_end = event(
        EventKind::RunFinished,
        owner,
        serde_json::json!({
            "run": claim,
            "status": "succeeded",
            "subagents_pending": true,
        }),
    );
    let delivery_end = event(
        EventKind::RunFinished,
        owner,
        serde_json::json!({
            "run": delivery,
            "status": "succeeded",
            "subagents_pending": false,
        }),
    );
    let failed = task_event(bot, owner, task, "failed");
    let notices = push.notices_for(&[claim_end, delivery_end, failed], &state);
    assert_eq!(notices.len(), 1, "one claim reports one failure");
    assert_eq!(notices[0].account, owner);
    assert_eq!(notices[0].kind, "failed");
}

#[tokio::test]
async fn a_board_task_failure_survives_a_reopen_in_the_same_batch() {
    let (mut state, owner, bot, _board, run, _root) = board_state();
    let task = state.tasks().next().expect("the Task").task;
    state.cold_mut().task_mut(&task).loaded().unwrap().state = neha::record::TaskState::Ready;
    let (_directory, push) = push().await;
    let finished = event(
        EventKind::RunFinished,
        owner,
        serde_json::json!({"run": run, "status": "succeeded", "subagents_pending": false}),
    );
    let failed = task_event(bot, owner, task, "failed");
    let mut reopened = event(
        EventKind::TaskStateChanged,
        owner,
        serde_json::json!({"task": task, "state": "ready", "by": owner}),
    );
    reopened.author = Author::User(owner);
    reopened.acting = None;
    let notices = push.notices_for(&[finished, failed, reopened], &state);
    assert_eq!(
        notices.len(),
        1,
        "the failure event earns its notice before the reopen"
    );
    assert_eq!(notices[0].account, owner);
    assert_eq!(notices[0].kind, "failed");
}

#[tokio::test]
async fn a_released_board_task_sends_no_result_notice() {
    let (mut state, owner, bot, _board, run, _root) = board_state();
    let task = state.tasks().next().expect("the Task").task;
    // `task_release` returns the Task to ready while its Run keeps working and
    // later finishes normally.
    state.cold_mut().task_mut(&task).loaded().unwrap().state = neha::record::TaskState::Ready;
    let (_directory, push) = push().await;
    let finished = event(
        EventKind::RunFinished,
        owner,
        serde_json::json!({"run": run, "status": "succeeded", "subagents_pending": false}),
    );
    let released = task_event(bot, owner, task, "ready");
    assert!(
        push.notices_for(&[finished, released], &state).is_empty(),
        "a released Task has not completed"
    );
}

#[tokio::test]
async fn a_failed_board_task_notifies_with_the_failed_kind() {
    let (mut state, owner, bot, _board, run, _root) = board_state();
    let task = state.tasks().next().expect("the Task").task;
    state.cold_mut().task_mut(&task).loaded().unwrap().state = neha::record::TaskState::Failed;
    let (_directory, push) = push().await;
    // The Run can finish successfully after failing its Task.
    let finished = event(
        EventKind::RunFinished,
        owner,
        serde_json::json!({"run": run, "status": "succeeded", "subagents_pending": false}),
    );
    let failed = task_event(bot, owner, task, "failed");
    let notices = push.notices_for(&[finished, failed], &state);
    assert_eq!(notices.len(), 1);
    assert_eq!(notices[0].account, owner);
    assert_eq!(notices[0].kind, "failed");
}

#[tokio::test]
async fn a_delivery_budget_failure_notifies_the_task_owner() {
    let (mut state, owner, bot, _board, _run, _root) = board_state();
    let task = state.tasks().next().expect("the Task").task;
    state.cold_mut().task_mut(&task).loaded().unwrap().state = neha::record::TaskState::Failed;
    let (_directory, push) = push().await;
    // The budget failure records no RunFinished at all.
    let failed = task_event(bot, owner, task, "failed");
    let notices = push.notices(&failed, &state);
    assert_eq!(notices.len(), 1);
    assert_eq!(notices[0].account, owner);
    assert_eq!(notices[0].kind, "failed");
}

#[tokio::test]
async fn a_legacy_group_task_release_sends_no_result_notice() {
    let (mut state, owner, bot, _group, run, _root, task) = group_task_state();
    // `task_release` returns the Task to ready while its Run keeps working.
    state.cold_mut().task_mut(&task).loaded().unwrap().state = neha::record::TaskState::Ready;
    let (_directory, push) = push().await;
    let finished = event(
        EventKind::RunFinished,
        owner,
        serde_json::json!({"run": run, "status": "succeeded", "subagents_pending": false}),
    );
    let released = task_event(bot, owner, task, "ready");
    assert!(
        push.notices_for(&[finished, released], &state).is_empty(),
        "a released Group Task is not complete even though its Root addressed the Bot"
    );
}

#[tokio::test]
async fn a_legacy_group_task_failure_is_the_only_notice_and_says_failed() {
    let (mut state, owner, bot, _group, run, _root, task) = group_task_state();
    state.cold_mut().task_mut(&task).loaded().unwrap().state = neha::record::TaskState::Failed;
    let (_directory, push) = push().await;
    // The Bot fails its Task and then finishes its turn successfully.
    let finished = event(
        EventKind::RunFinished,
        owner,
        serde_json::json!({"run": run, "status": "succeeded", "subagents_pending": false}),
    );
    let failed = task_event(bot, owner, task, "failed");
    let notices = push.notices_for(&[finished, failed], &state);
    assert_eq!(notices.len(), 1, "a failed Task has one notice");
    assert_eq!(notices[0].account, owner);
    assert_eq!(notices[0].kind, "failed");
}

#[tokio::test]
async fn a_legacy_group_tasks_claim_and_delivery_runs_report_one_completion() {
    let (mut state, owner, bot, _group, claim, _root, task) = group_task_state();
    let delivery = Id::new();
    let mut delivery_view = state.runs[&claim].clone();
    delivery_view.id = delivery;
    delivery_view.origin = neha::record::RunOrigin::SubagentDelivery;
    // A Board Task delivery continues the claim's binding Run.
    delivery_view.subagent_parent = Some(claim);
    state.runs.insert(delivery, delivery_view);
    let (_directory, push) = push().await;
    let claim_end = event(
        EventKind::RunFinished,
        owner,
        serde_json::json!({
            "run": claim,
            "status": "succeeded",
            "subagents_pending": true,
        }),
    );
    let delivery_end = event(
        EventKind::RunFinished,
        owner,
        serde_json::json!({
            "run": delivery,
            "status": "succeeded",
            "subagents_pending": false,
        }),
    );
    let failed = task_event(bot, owner, task, "failed");
    let notices = push.notices_for(&[claim_end, delivery_end, failed], &state);
    assert_eq!(
        notices.len(),
        1,
        "the Task transition is the only failure notice"
    );
    assert_eq!(notices[0].account, owner);
    assert_eq!(notices[0].kind, "failed");
}

#[tokio::test]
async fn a_task_root_keeps_the_group_notice_for_ordinary_runs_and_deliveries() {
    let (_directory, push) = push().await;
    for (origin, parent) in [
        (neha::record::RunOrigin::User, None),
        (neha::record::RunOrigin::SubagentDelivery, None),
    ] {
        let (mut state, owner, bot, group, base, _root, _task) = group_task_state();
        let run = Id::new();
        let mut view = state.runs[&base].clone();
        view.id = run;
        view.origin = origin;
        // An ordinary Group delivery continues no Board Task claim.
        view.subagent_parent = parent;
        // A Run that succeeded must have answered (or presented a Card) to be
        // audible; the case under test is the notice route, not silence.
        let answer = Id::new();
        state
            .cold_mut()
            .push_message(board_message(answer, group, Author::Bot(bot), Vec::new()));
        view.reply = Some(answer);
        state.runs.insert(run, view);
        let finished = event(
            EventKind::RunFinished,
            owner,
            serde_json::json!({"run": run, "status": "succeeded", "subagents_pending": false}),
        );
        let notices = push.notices(&finished, &state);
        assert!(
            notices.is_empty(),
            "an ordinary succeeded {origin:?} Run on a Task Root is T3a"
        );
        let mut failed = finished.clone();
        failed.data["status"] = serde_json::json!("failed");
        let notices = push.notices(&failed, &state);
        assert_eq!(notices.len(), 1, "a failed {origin:?} Run is T1");
        assert_eq!(notices[0].account, owner);
        assert_eq!(notices[0].scope, NotificationScope::Group { group });
        assert_eq!(notices[0].kind, "failed");
    }
}

#[tokio::test]
async fn a_board_address_reaches_its_grantees_and_everyone_but_not_outsiders() {
    let (mut state, owner, _bot, board, _run, _root) = board_state();
    let member = Id::new();
    let stranger = Id::new();
    for id in [member, stranger] {
        state.users.insert(
            id,
            UserView {
                id,
                display_name: "Eve".to_owned(),
                role: neha::role::Role::Member,
                authenticator: false,
            },
        );
    }
    state
        .boards
        .get_mut(&board)
        .unwrap()
        .members
        .push(GroupMemberView {
            member: neha::record::GroupMemberRef::User { id: member },
            added_by: Some(owner),
            role: neha::record::GroupRole::Post,
            subscription: None,
        });
    let (_directory, push) = push().await;
    let addressed_id = Id::new();
    state.cold_mut().push_message(board_message(
        addressed_id,
        board,
        Author::User(owner),
        vec![member, stranger],
    ));
    let mut addressed = event(
        EventKind::MessageAdded,
        owner,
        serde_json::json!({
            "message": addressed_id,
            "chat": board,
            "text": "@Eve look",
            "mentions": [member, stranger],
        }),
    );
    addressed.author = Author::User(owner);
    addressed.acting = None;
    let notices = push.notices(&addressed, &state);
    assert_eq!(notices.len(), 1);
    assert_eq!(notices[0].account, member);
    assert_eq!(notices[0].scope, NotificationScope::Board { board });
    assert_eq!(notices[0].kind, "message");

    // An Everyone Board addresses every Space Member.
    state.boards.get_mut(&board).unwrap().everyone = Some(neha::record::GroupRole::Read);
    let notices = push.notices(&addressed, &state);
    let mut accounts = notices
        .iter()
        .map(|notice| notice.account)
        .collect::<Vec<_>>();
    accounts.sort_unstable();
    assert_eq!(accounts, vec![member, stranger]);

    // A Board Mute silences the address too.
    state
        .notification_mutes
        .insert((member, NotificationScope::Board { board }), true);
    let notices = push.notices(&addressed, &state);
    assert_eq!(notices.len(), 1);
    assert_eq!(notices[0].account, stranger);
}

#[test]
fn a_process_wake_notifies_only_when_it_answers() {
    // A silent process wake (NO_REPLY) only renewed a watch or kept waiting:
    // it must not buzz the User's phone. A real answer does reach them.
    let (mut state, user, bot, _chat, run) = state();
    let reply = state.runs[&run].reply.expect("the fixture reply");
    {
        let view = state.runs.get_mut(&run).unwrap();
        view.origin = neha::record::RunOrigin::ProcessEvent;
        view.reply = None;
    }
    let silent = event(
        EventKind::RunFinished,
        user,
        serde_json::json!({"run": run, "status": "succeeded"}),
    );
    assert!(
        super::finished(&silent, &state, &projections_from_state(&state)).is_none(),
        "a silent wake sends no notification"
    );

    state.runs.get_mut(&run).unwrap().reply = Some(reply);
    let answered = event(
        EventKind::RunFinished,
        user,
        serde_json::json!({"run": run, "status": "succeeded", "reply": reply}),
    );
    assert!(
        super::finished(&answered, &state, &projections_from_state(&state)).is_none(),
        "a succeeded ProcessEvent follow-up is T3a"
    );
    let mut failed = answered.clone();
    failed.data["status"] = serde_json::json!("failed");
    let notice = super::finished(&failed, &state, &projections_from_state(&state))
        .expect("a failed wake is T1");
    assert_eq!(notice.account, user);
    assert_eq!(notice.bot, Some(bot));
    assert_eq!(notice.kind, "failed");
}

#[test]
fn a_process_wake_answers_in_a_board_thread_without_addressing_the_bot() {
    // The wake's anchor Message never mentioned the Bot, which is exactly why
    // a Board Thread would drop an ordinary notice. The wake follows its acting
    // User instead, so the answer still reaches them.
    let (mut state, owner, bot, board, run, _root) = board_state();
    let reply = Id::new();
    state
        .cold_mut()
        .push_message(board_message(reply, board, Author::Bot(bot), Vec::new()));
    {
        let view = state.runs.get_mut(&run).unwrap();
        view.origin = neha::record::RunOrigin::ProcessEvent;
        view.reply = Some(reply);
    }
    let answered = event(
        EventKind::RunFinished,
        owner,
        serde_json::json!({"run": run, "status": "succeeded", "reply": reply}),
    );
    assert!(
        super::finished(&answered, &state, &projections_from_state(&state)).is_none(),
        "a succeeded ProcessEvent Run in a Board Thread is T3a"
    );
    let _ = (owner, board);
}

#[tokio::test]
async fn a_card_only_process_wake_notifies_after_hot_eviction() {
    use neha::record::{EventDraft, EventKind, RunOrigin};
    use neha_record_sql::store::read::PushNotificationRequest;

    let space = crate::commands::fixtures::TestSpace::open().await;
    let owner = Id::new();
    let computer = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let trigger_msg = Id::new();
    let run = Id::new();
    let command = Id::new();
    let action = Id::new();

    space
        .record_events(
            Id::new(),
            "push-card-only-process-wake",
            vec![
                EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(owner),
                    serde_json::json!({"display_name": "Ada", "is_admin": true}),
                ),
                EventDraft::new(
                    EventKind::ComputerCreated,
                    Author::User(owner),
                    serde_json::json!({
                        "computer": computer,
                        "owner": owner,
                        "kind": "hosted",
                        "workspace": "/tmp/ws",
                    }),
                ),
                EventDraft::new(
                    EventKind::BotCreated,
                    Author::User(owner),
                    serde_json::json!({
                        "bot": bot,
                        "owner": owner,
                        "name": "Watcher",
                        "computer": computer,
                        "chat": chat,
                    }),
                ),
                EventDraft::new(
                    EventKind::ChatCreated,
                    Author::User(owner),
                    serde_json::json!({"chat": chat, "owner": owner, "bot": bot}),
                ),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(owner),
                    serde_json::json!({"message": trigger_msg, "chat": chat, "text": "watch"}),
                ),
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    serde_json::json!({
                        "run": run,
                        "chat": chat,
                        "bot": bot,
                        "command": command,
                        "message": trigger_msg,
                        "origin": RunOrigin::ProcessEvent,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(bot),
                    serde_json::json!({
                        "run": run,
                        "chat": chat,
                        "bot": bot,
                        "command": command,
                        "message": trigger_msg,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::ActionStarted,
                    Author::Bot(bot),
                    serde_json::json!({
                        "run": run,
                        "action": action,
                        "step": 1,
                        "tool": neha::tool::PRESENT_CARD,
                        "arguments": {"title": "Build passed", "body": [{"kind": "divider"}]},
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::ActionFinished,
                    Author::Bot(bot),
                    serde_json::json!({
                        "run": run,
                        "action": action,
                        "step": 1,
                        "tool": neha::tool::PRESENT_CARD,
                        "status": "succeeded",
                        "output": "{\"presented\":true}",
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunFinished,
                    Author::Bot(bot),
                    serde_json::json!({"run": run, "status": "succeeded"}),
                )
                .acting(owner),
            ],
            serde_json::json!(null),
        )
        .await;

    // RunFinished evicted the terminal Run from Hot state.runs.
    let state = space.plane.state.read().unwrap().clone();
    assert!(
        !state.runs.contains_key(&run),
        "terminal Run must be evicted from Hot state.runs"
    );

    // SQL projection preserves presented_view_card on PushRun so push notification fires.
    let projections = space
        .plane
        .store
        .reader()
        .push_notifications(PushNotificationRequest {
            runs: vec![run],
            messages: Vec::new(),
            bots: vec![bot],
            tasks: Vec::new(),
            task_threads: Vec::new(),
        })
        .await
        .unwrap();
    assert!(
        projections.runs[&run].presented_view_card,
        "SQL PushRun projection must record succeeded present_card"
    );

    let finished_event = event(
        EventKind::RunFinished,
        owner,
        serde_json::json!({"run": run, "status": "succeeded"}),
    );
    assert!(
        super::finished(&finished_event, &state, &projections).is_none(),
        "a succeeded ProcessEvent Run is T3a even after Hot eviction"
    );
}

#[tokio::test]
async fn control_request_emits_web_push_and_ignores_control_or_answered_waits() {
    let (state, user, _bot, chat, run) = state();
    let (_directory, push) = push().await;
    push.subscribe(
        user,
        Id::new(),
        "https://push.example.com/a".to_owned(),
        P256DH.to_owned(),
        AUTH.to_owned(),
        None,
    )
    .await
    .unwrap();

    let takeover_event = event(
        EventKind::RunWaiting,
        user,
        serde_json::json!({
            "run": run,
            "reason": "control_request",
            "text": "Sign in to GitHub on the screen",
        }),
    );
    let notice = push
        .notices(&takeover_event, &state)
        .into_iter()
        .next()
        .expect("an unanswered Takeover wait emits a push notice");
    assert_eq!(notice.kind, "control_request");
    assert_eq!(notice.account, user);
    assert_eq!(notice.url, format!("/?chat={chat}&control_request={run}"));
    assert_eq!(notice.run, Some(run));

    // A passive Control pause or an answered Takeover emits nothing.
    let control_event = event(
        EventKind::RunWaiting,
        user,
        serde_json::json!({
            "run": run,
            "reason": "control",
        }),
    );
    assert!(push.notices(&control_event, &state).is_empty());

    let answered_event = event(
        EventKind::RunWaiting,
        user,
        serde_json::json!({
            "run": run,
            "reason": "control_request",
            "answer": "take_control",
        }),
    );
    assert!(push.notices(&answered_event, &state).is_empty());
}

#[tokio::test]
async fn failed_replyless_process_event_still_pushes_while_succeeded_stays_silent() {
    let (mut state, user, _bot, _chat, run) = state();
    state.runs.get_mut(&run).unwrap().origin = RunOrigin::ProcessEvent;
    state.runs.get_mut(&run).unwrap().reply = None;
    let (_directory, push) = push().await;
    push.subscribe(
        user,
        Id::new(),
        "https://push.example.com/a".to_owned(),
        P256DH.to_owned(),
        AUTH.to_owned(),
        None,
    )
    .await
    .unwrap();

    let succeeded = event(
        EventKind::RunFinished,
        user,
        serde_json::json!({"run": run, "status": "succeeded"}),
    );
    assert!(
        push.notices(&succeeded, &state).is_empty(),
        "a silent NO_REPLY ProcessEvent success does not push"
    );

    let failed = event(
        EventKind::RunFinished,
        user,
        serde_json::json!({"run": run, "status": "failed"}),
    );
    let notice = push
        .notices(&failed, &state)
        .into_iter()
        .next()
        .expect("a failed ProcessEvent without a reply still pushes");
    assert_eq!(notice.kind, "failed");
    assert_eq!(notice.account, user);
}

/// A User-origin Run that succeeded with no reply and no Card posted nothing:
/// NO_REPLY (or a handoff whose target answers) must not buzz the User. This
/// is the silent end the automatic ready-Computer wake produces.
#[tokio::test]
async fn a_silent_user_run_that_posts_nothing_does_not_push() {
    let (mut state, user, _bot, _chat, run) = state();
    state.runs.get_mut(&run).unwrap().reply = None;
    let (_directory, push) = push().await;
    push.subscribe(
        user,
        Id::new(),
        "https://push.example.com/a".to_owned(),
        P256DH.to_owned(),
        AUTH.to_owned(),
        None,
    )
    .await
    .unwrap();

    let silent = event(
        EventKind::RunFinished,
        user,
        serde_json::json!({"run": run, "status": "succeeded"}),
    );
    assert!(
        push.notices(&silent, &state).is_empty(),
        "a succeeded Run with no reply and no card must not notify"
    );

    // A presented Card is a visible side effect, so its Run still reaches the
    // User even when it posts no reply text.
    state
        .runs
        .get_mut(&run)
        .unwrap()
        .actions
        .push(neha_record::state::ActionView {
            id: Id::new(),
            step: 1,
            tool: neha::tool::PRESENT_CARD.to_owned(),
            arguments: serde_json::json!({}),
            server: None,
            computer: None,
            skill: None,
            script: None,
            script_sha256: None,
            finished: true,
            status: neha::record::ActionStatus::Succeeded,
            output: String::new(),
            shell: None,
            truncated: false,
            omitted_bytes: 0,
            error: None,
            image: None,
            refused_reason: None,
            refused_computer: None,
        });
    assert_eq!(
        push.notices(&silent, &state).len(),
        1,
        "a presented Card is something the notification can show"
    );
}

/// A Run that answers or fails keeps its ordinary notification: the silent-end
/// rule must not swallow visible outcomes.
#[tokio::test]
async fn answered_and_failed_runs_still_push() {
    let (mut state, user, _bot, _chat, run) = state();
    let reply = state.runs[&run].reply.expect("the fixture reply");
    let (_directory, push) = push().await;
    push.subscribe(
        user,
        Id::new(),
        "https://push.example.com/a".to_owned(),
        P256DH.to_owned(),
        AUTH.to_owned(),
        None,
    )
    .await
    .unwrap();

    let answered = event(
        EventKind::RunFinished,
        user,
        serde_json::json!({"run": run, "status": "succeeded", "reply": reply}),
    );
    let notice = push
        .notices(&answered, &state)
        .into_iter()
        .next()
        .expect("an answered Run notifies");
    assert_eq!(notice.kind, "finished");

    // A failure with no reply is still worth a notification.
    state.runs.get_mut(&run).unwrap().reply = None;
    let failed = event(
        EventKind::RunFinished,
        user,
        serde_json::json!({"run": run, "status": "failed", "error": "boom"}),
    );
    let notice = push
        .notices(&failed, &state)
        .into_iter()
        .next()
        .expect("a failed Run notifies");
    assert_eq!(notice.kind, "failed");
}

#[test]
fn computer_update_pushes_are_content_free_and_tagged_per_target() {
    let computer = Id::new();
    let (tag, payload) =
        computer_update_notice(computer, "Desk Mac", "0.15.0", Some("abc123")).unwrap();
    assert_eq!(tag, format!("computer-update:{computer}:0.15.0:abc123"));
    let value: serde_json::Value = serde_json::from_slice(&payload).unwrap();
    assert_eq!(
        value,
        serde_json::json!({
            "kind": "computer_update",
            "title": "A Computer needs an update",
            "url": "/settings/computers",
            "tag": tag,
            "actor": "Desk Mac",
        })
    );

    let (none_tag, none_payload) =
        computer_update_notice(computer, "Desk Mac", "0.15.0", None).unwrap();
    assert_eq!(none_tag, format!("computer-update:{computer}:0.15.0:none"));
    let none_value: serde_json::Value = serde_json::from_slice(&none_payload).unwrap();
    assert_eq!(none_value["tag"], none_tag);
    assert_ne!(tag, none_tag);
}

#[test]
fn a_muted_owner_receives_no_computer_update_push() {
    let (mut state, user, _bot, _chat, _run) = state();
    assert!(computer_update_notice_allowed(&state, user));
    state
        .notification_mutes
        .insert((user, neha::record::NotificationScope::Space), true);
    assert!(!computer_update_notice_allowed(&state, user));
    assert!(
        computer_update_notice_allowed(&state, Id::new()),
        "one User's Space mute never suppresses another User"
    );
}

#[tokio::test]
async fn a_computer_update_push_reaches_only_the_owners_live_devices() {
    let (endpoint, server) = fake_push_service(201, 1).await;
    let (_directory, push) = push().await;
    let owner = Id::new();
    let other = Id::new();
    let live_session = Id::new();
    let dead_session = Id::new();
    push.subscribe(
        owner,
        live_session,
        endpoint.clone(),
        P256DH.to_owned(),
        AUTH.to_owned(),
        None,
    )
    .await
    .unwrap();
    push.subscribe(
        owner,
        dead_session,
        "http://127.0.0.1:1/dead".to_owned(),
        P256DH.to_owned(),
        AUTH.to_owned(),
        None,
    )
    .await
    .unwrap();
    push.subscribe(
        other,
        live_session,
        "http://127.0.0.1:1/other".to_owned(),
        P256DH.to_owned(),
        AUTH.to_owned(),
        None,
    )
    .await
    .unwrap();

    let live = std::collections::HashSet::from([live_session]);
    push.notify_computer_update(
        owner,
        &live,
        Id::new(),
        "Desk Mac",
        "0.15.0",
        Some("abc123"),
    )
    .await;
    tokio::time::timeout(Duration::from_secs(2), server)
        .await
        .expect("the live owner device receives one delivery")
        .unwrap();
    assert!(
        push.backoff.lock().unwrap().is_empty(),
        "dead sessions and another account's device are never dialled"
    );
}

#[tokio::test]
async fn a_computer_update_410_removes_the_gone_subscription() {
    let (endpoint, server) = fake_push_service(410, 1).await;
    let (_directory, push) = push().await;
    let owner = Id::new();
    let live_session = Id::new();
    push.subscribe(
        owner,
        live_session,
        endpoint.clone(),
        P256DH.to_owned(),
        AUTH.to_owned(),
        None,
    )
    .await
    .unwrap();
    assert_eq!(push.store.lock().await.subscriptions.len(), 1);

    let live = std::collections::HashSet::from([live_session]);
    push.notify_computer_update(
        owner,
        &live,
        Id::new(),
        "Desk Mac",
        "0.15.0",
        Some("abc123"),
    )
    .await;
    server.await.unwrap();
    assert!(
        push.store.lock().await.subscriptions.is_empty(),
        "a 410 from the relay removes the stale subscription"
    );
    assert!(push.backoff.lock().unwrap().is_empty());
}

#[tokio::test]
async fn subscriptions_are_bounded_per_account_and_per_space() {
    let (_directory, push) = push().await;
    let account = Id::new();
    let other = Id::new();
    let sessions: Vec<Id> = (0..10).map(|_| Id::new()).collect();
    let eleventh_session = Id::new();
    let live: std::collections::HashSet<Id> =
        sessions.iter().copied().chain([eleventh_session]).collect();
    {
        let mut store = push.store.lock().await;
        for (index, session) in sessions.iter().enumerate() {
            store.subscriptions.push(Subscription {
                endpoint: format!("https://push.example.com/account/{index}"),
                p256dh: P256DH.to_owned(),
                auth: AUTH.to_owned(),
                account,
                session: Some(*session),
            });
        }
    }
    assert!(matches!(
        push.subscribe(
            account,
            eleventh_session,
            "https://push.example.com/account/overflow".to_owned(),
            P256DH.to_owned(),
            AUTH.to_owned(),
            Some(&live),
        )
        .await,
        Err(SubscribeError::TooMany)
    ));
    assert_eq!(push.store.lock().await.subscriptions.len(), 10);
    // Another Account still has room alongside a full one. (The assertion
    // above proves the bound; the second Account's write extends the set.)
    let other_endpoint = "https://push.example.com/other/new".to_owned();
    push.subscribe(
        other,
        eleventh_session,
        other_endpoint.clone(),
        P256DH.to_owned(),
        AUTH.to_owned(),
        Some(&live),
    )
    .await
    .expect("another Account is below its own limit");

    // A full Account cannot bypass its per-Account quota by overwriting
    // another Account's existing endpoint, while updating its own endpoint
    // still succeeds.
    assert!(matches!(
        push.subscribe(
            account,
            eleventh_session,
            other_endpoint.clone(),
            P256DH.to_owned(),
            AUTH.to_owned(),
            Some(&live),
        )
        .await,
        Err(SubscribeError::TooMany)
    ));
    assert_eq!(
        push.store
            .lock()
            .await
            .subscriptions
            .iter()
            .find(|subscription| subscription.endpoint == other_endpoint)
            .expect("other Account's subscription remains")
            .account,
        other
    );
    push.subscribe(
        account,
        eleventh_session,
        "https://push.example.com/account/0".to_owned(),
        P256DH.to_owned(),
        AUTH.to_owned(),
        Some(&live),
    )
    .await
    .expect("an Account at quota may refresh its own existing endpoint");

    // The Space-wide total is bounded separately from the per-Account limit.
    let mut space_live: std::collections::HashSet<Id> = HashSet::new();
    {
        let mut store = push.store.lock().await;
        store.subscriptions.clear();
        for index in 0..200 {
            let session = Id::new();
            space_live.insert(session);
            store.subscriptions.push(Subscription {
                endpoint: format!("https://push.example.com/space/{index}"),
                p256dh: P256DH.to_owned(),
                auth: AUTH.to_owned(),
                account: Id::new(),
                session: Some(session),
            });
        }
    }
    let fresh_session = Id::new();
    space_live.insert(fresh_session);
    assert_eq!(push.store.lock().await.subscriptions.len(), 200);
    assert!(matches!(
        push.subscribe(
            Id::new(),
            fresh_session,
            "https://push.example.com/space/overflow".to_owned(),
            P256DH.to_owned(),
            AUTH.to_owned(),
            Some(&space_live),
        )
        .await,
        Err(SubscribeError::TooMany)
    ));
}

#[tokio::test]
async fn status_reports_the_relay_url_only_when_one_is_set() {
    let (_directory, push) = push().await;
    let status = push.status().await.expect("push status");
    assert_eq!(status.relay_url, None);
    push.set_relay_url(Some("https://neha.example.com/api/push-relay/".to_owned()));
    let status = push.status().await.expect("push status");
    assert_eq!(
        status.relay_url.as_deref(),
        Some("https://neha.example.com/api/push-relay")
    );
}

#[tokio::test]
async fn a_relay_endpoint_delivers_to_the_trusted_internal_url() {
    let (_directory, push) = push().await;
    let relay = "https://neha.example.com/api/push-relay";
    let channel = "channel_0123456789_abcd";
    push.set_relay_url(Some(relay.to_owned()));
    push.set_internal_relay_url_for_test(Some("http://127.0.0.1:9/internal/base/".to_owned()));

    // A local fake relay receives exactly the encrypted Web Push request.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut request = Vec::new();
        loop {
            let mut chunk = [0_u8; 4096];
            let read = tokio::io::AsyncReadExt::read(&mut socket, &mut chunk)
                .await
                .unwrap();
            request.extend_from_slice(&chunk[..read]);
            if read == 0 || request.windows(4).any(|window| window == b"\r\n\r\n") {
                break;
            }
        }
        let head = String::from_utf8_lossy(&request).to_ascii_lowercase();
        assert!(head.starts_with("post /internal/base/push/channel_0123456789_abcd "));
        assert!(
            head.contains("host: neha.example.com\r\n"),
            "the private connection still names the public relay Host: {head}"
        );
        assert!(head.contains("content-encoding: aes128gcm"));
        assert!(head.contains("ttl: 86400"));
        assert!(head.contains("authorization: vapid "));
        let response = b"HTTP/1.1 201 Created\r\ncontent-length: 0\r\n\r\n";
        tokio::io::AsyncWriteExt::write_all(&mut socket, response)
            .await
            .unwrap();
    });
    let internal = format!("http://{address}/internal/base");
    push.set_internal_relay_url_for_test(Some(internal.clone()));

    let subscription = Subscription {
        endpoint: format!("{relay}/push/{channel}"),
        p256dh: P256DH.to_owned(),
        auth: AUTH.to_owned(),
        account: Id::new(),
        session: Some(Id::new()),
    };
    let delivery = push.deliver(&subscription, br#"{"kind":"finished"}"#).await;
    assert!(matches!(delivery, Delivery::Sent), "{delivery:?}");
    server.await.unwrap();

    // Every endpoint that is not exactly the advertised relay URL keeps the
    // strict public SSRF check: a lookalike with an extra segment or query is
    // never rewritten to the internal address.
    for endpoint in [
        format!("{relay}/push/{channel}/extra"),
        format!("{relay}/push/{channel}?x=1"),
        format!("{relay}/push/short"),
        "http://127.0.0.1:8080/push/private".to_owned(),
    ] {
        let subscription = Subscription {
            endpoint,
            p256dh: P256DH.to_owned(),
            auth: AUTH.to_owned(),
            account: Id::new(),
            session: Some(Id::new()),
        };
        let delivery = push.deliver(&subscription, br#"{"kind":"finished"}"#).await;
        assert!(
            matches!(delivery, Delivery::Failed(_)),
            "an external private or lookalike endpoint must be refused: {delivery:?}"
        );
    }
}

#[test]
fn cross_runtime_push_payload_goldens_match_the_serialized_wire_shape() {
    let fixture: serde_json::Value = serde_json::from_str(include_str!(
        "../../../neha/fixtures/cross-runtime-parity.json"
    ))
    .expect("cross-runtime parity fixture must be valid JSON");
    let payloads = fixture["json_payloads"]["push"]
        .as_array()
        .expect("json_payloads.push array");
    assert!(!payloads.is_empty());
    for entry in payloads {
        let golden = entry.as_str().expect("push payload string");
        let value: serde_json::Value = serde_json::from_str(golden).expect("push payload JSON");
        let payload = Payload {
            kind: value["kind"].as_str().expect("kind"),
            title: value["title"].as_str().expect("title"),
            url: value["url"].as_str().expect("url"),
            tag: value["tag"].as_str().expect("tag"),
            actor: value.get("actor").and_then(serde_json::Value::as_str),
            count: value
                .get("count")
                .and_then(serde_json::Value::as_u64)
                .and_then(|count| u32::try_from(count).ok()),
        };
        assert_eq!(
            serde_json::to_value(&payload).expect("serialize payload"),
            value,
            "push payload golden drifted: {golden}"
        );
    }
}

#[test]
fn summon_added_maps_every_kind_to_a_tier_one_tagged_notice() {
    let (state, user, bot, chat, run) = state();
    let cases = [
        (Some("decision"), "summon_decision"),
        (Some("advice"), "summon_advice"),
        (Some("material"), "summon_material"),
        (Some("review"), "summon_review"),
        (None, "summon"),
    ];
    for (kind, expected) in cases {
        let summon = Id::new();
        let message = Id::new();
        let event = event(
            EventKind::SummonAdded,
            user,
            serde_json::json!({
                "summon": summon,
                "message": message,
                "chat": chat,
                "thread": null,
                "bot": bot,
                "run": run,
                "acting": user,
                "kind": kind,
                "reason": "PRIVATE REASON DO NOT LEAK",
                "users": [user],
                "tasks": [],
            }),
        );
        let notice = super::summon(&event, &state, &projections_from_state(&state))
            .into_iter()
            .next()
            .unwrap_or_else(|| panic!("{expected} notice"));
        assert_eq!(notice.kind, expected);
        assert_eq!(notice.account, user);
        assert_eq!(notice.title, "Scout");
        assert_eq!(notice.tag, format!("summon:{chat}"));
        assert_eq!(notice.url, format!("/?chat={chat}&message={message}"));
        assert_eq!(notice.tier, NoticeTier::T1);
        assert_eq!(notice.scope, NotificationScope::Bot { bot });
        assert_eq!(
            notice.attention,
            crate::presence::NoticeKind::Result,
            "a soft summon is suppressed by any active desktop lease"
        );
        assert!(!notice.title.contains("PRIVATE"));
        assert!(!notice.url.contains("PRIVATE"));
        let clock = std::sync::Arc::new(neha_record::clock::ManualClock::default());
        let presence = crate::presence::Presence::with_clock(clock);
        let session = Id::new();
        let connection = Id::new();
        presence.connect(user, session, connection, None);
        presence.report(user, connection, true, Some(Id::new()));
        assert!(
            presence.suppresses_thread(user, notice.attention, notice.conversation, notice.thread),
            "a lease on another conversation suppresses the soft summon"
        );
    }
}

#[test]
fn a_blocked_task_without_ping_user_targets_its_owners_and_acting_user() {
    let (mut state, owner, bot, board, _run, _root) = board_state();
    let task = state.tasks().next().expect("the Task").task;
    state.cold_mut().task_mut(&task).loaded().unwrap().state = neha::record::TaskState::Blocked;
    let event = event(
        EventKind::SummonAdded,
        owner,
        serde_json::json!({
            "summon": Id::new(),
            "message": Id::new(),
            "chat": board,
            "thread": null,
            "bot": bot,
            "run": Id::new(),
            "acting": owner,
            "kind": null,
            "reason": "Needs details",
            "users": [],
            "tasks": [task],
        }),
    );
    let notices = super::summon(&event, &state, &projections_from_state(&state));
    assert_eq!(notices.len(), 1);
    assert_eq!(notices[0].account, owner);
    assert_eq!(notices[0].kind, "summon");
    assert_eq!(notices[0].title, "Scout · Launch");
    assert_eq!(notices[0].tier, NoticeTier::T1);
    assert!(matches!(notices[0].scope, NotificationScope::Board { board: id } if id == board));
}

#[test]
fn a_bot_authored_mention_never_pushes_a_user() {
    let (state, user, bot, chat, run) = state();
    let message = state.runs[&run].reply.expect("the reply");
    let mut event = event(
        EventKind::MessageAdded,
        user,
        serde_json::json!({
            "message": message,
            "chat": chat,
            "text": "@Ada look",
            "mentions": [user],
            "all_bots": false,
        }),
    );
    event.author = Author::Bot(bot);
    assert!(
        super::mentions(&event, &state, &projections_from_state(&state)).is_empty(),
        "a Bot free-text mention is recorded but never pushes a User"
    );
}

#[test]
fn a_follow_up_suppresses_the_one_to_one_finished_notice() {
    let (state, user, _bot, chat, run) = state();
    let reply = state.runs[&run].reply.expect("the reply");
    let finished = event(
        EventKind::RunFinished,
        user,
        serde_json::json!({
            "run": run,
            "status": "succeeded",
            "reply": reply,
            "subagents_pending": false,
        }),
    );
    let projections = projections_from_state(&state);
    let notice = super::finished(&finished, &state, &projections).expect("T2 finished");
    assert_eq!(notice.kind, "finished");
    assert_eq!(notice.tier, NoticeTier::T2);
    assert_eq!(notice.tag, format!("update:{chat}"));

    let mut pending = finished.clone();
    pending.data["subagents_pending"] = serde_json::json!(true);
    assert!(super::finished(&pending, &state, &projections).is_none());

    let mut background = projections.clone();
    background.runs.get_mut(&run).unwrap().background_running = true;
    assert!(super::finished(&finished, &state, &background).is_none());

    let mut deferred = projections;
    deferred.runs.get_mut(&run).unwrap().deferred_pending = true;
    assert!(super::finished(&finished, &state, &deferred).is_none());
}

fn storm_notice(account: Id, tag: &str, run: Option<Id>) -> Notice {
    Notice {
        account,
        actor: None,
        bot: None,
        conversation: Id::new(),
        thread: None,
        scope: NotificationScope::Space,
        attention: crate::presence::NoticeKind::Waiting,
        title: "Scout".to_owned(),
        kind: "approval",
        url: "/".to_owned(),
        tag: tag.to_owned(),
        run,
        source_run: run,
        tier: NoticeTier::T1,
        count: None,
    }
}

#[test]
fn storm_folds_later_t1_into_one_aggregate_without_reopening() {
    let account = Id::new();
    let now = tokio::time::Instant::now();
    let window = Duration::from_secs(15);
    let mut storm = Storm::default();
    assert!(!storm.has_window(account));
    storm.open_window(account, now, window);
    assert!(storm.has_window(account));
    storm.push_pending(storm_notice(account, "summon:a", None));
    storm.push_pending(storm_notice(account, "summon:b", None));
    assert!(storm.flush_due(now + Duration::from_secs(14)).is_empty());
    let due = storm.flush_due(now + window);
    assert_eq!(due.len(), 1);
    assert_eq!(due[0].0, account);
    assert_eq!(due[0].1.len(), 2);
    assert!(!storm.has_window(account));
    let aggregate = aggregate_notice(account, &due[0].1).expect("aggregate");
    assert_eq!(aggregate.kind, "summon_aggregate");
    assert_eq!(aggregate.title, "Neha");
    assert_eq!(aggregate.url, "/?requests=1");
    assert_eq!(aggregate.tag, "summon:batch");
    assert_eq!(aggregate.count, Some(2));
    assert_eq!(aggregate.tier, NoticeTier::T2);
    assert!(aggregate_notice(account, &[]).is_none());

    // An empty window closes without sending anything.
    storm.open_window(account, now + window, window);
    assert!(storm.flush_due(now + window + window).is_empty());
    assert!(!storm.has_window(account));
}

struct SuppressingHost;

impl PushHost for SuppressingHost {
    fn live_session_ids(&self, _account: Id) -> BoxFuture<'_, HashSet<Id>> {
        Box::pin(async { HashSet::new() })
    }

    fn session_exists(&self, _account: Id, _session: Id) -> BoxFuture<'_, bool> {
        Box::pin(async { false })
    }

    fn suppresses(
        &self,
        _account: Id,
        _kind: NoticeKind,
        _conversation: Id,
        _thread: Option<Id>,
    ) -> bool {
        true
    }
}

#[test]
fn aggregate_notice_is_not_dropped_by_a_lease_on_the_first_conversation() {
    let (state, account, _bot, chat, _run) = state();
    let host = SuppressingHost;
    let mut aggregate = storm_notice(account, "summon:batch", None);
    aggregate.kind = "summon_aggregate";
    aggregate.conversation = chat;
    aggregate.attention = NoticeKind::Waiting;
    aggregate.tier = NoticeTier::T2;
    assert!(
        !super::notice_suppressed(&host, state.hot(), &aggregate),
        "flush_storm already filtered every member; the aggregate itself must survive"
    );
    let mut waiting = aggregate.clone();
    waiting.kind = "approval";
    assert!(super::notice_suppressed(&host, state.hot(), &waiting));
    let mut summon = storm_notice(account, "summon:x", None);
    summon.kind = "summon_decision";
    summon.attention = NoticeKind::Result;
    assert!(super::notice_suppressed(&host, state.hot(), &summon));
}

#[test]
fn shape_notices_suppresses_same_run_finished_and_keeps_newest_t1_tag() {
    let account = Id::new();
    let run = Id::new();
    let t1 = storm_notice(account, "summon:x", Some(run));
    let finished = Notice {
        kind: "finished",
        tag: "update:x".to_owned(),
        tier: NoticeTier::T2,
        source_run: Some(run),
        ..t1.clone()
    };
    let shaped = shape_notices(vec![t1.clone(), finished]);
    assert_eq!(shaped.len(), 1);
    assert_eq!(shaped[0].kind, "approval");

    let older = storm_notice(account, "summon:same", None);
    let mut newer = storm_notice(account, "summon:same", None);
    newer.url = "/newer".to_owned();
    let shaped = shape_notices(vec![older, newer]);
    assert_eq!(shaped.len(), 1);
    assert_eq!(shaped[0].url, "/newer");
}

struct LiveTestPushHost {
    session: Id,
}

impl PushHost for LiveTestPushHost {
    fn live_session_ids(&self, _account: Id) -> BoxFuture<'_, HashSet<Id>> {
        let session = self.session;
        Box::pin(async move { HashSet::from([session]) })
    }

    fn session_exists(&self, _account: Id, session: Id) -> BoxFuture<'_, bool> {
        let expected = self.session;
        Box::pin(async move { session == expected })
    }

    fn suppresses(
        &self,
        _account: Id,
        _kind: NoticeKind,
        _conversation: Id,
        _thread: Option<Id>,
    ) -> bool {
        false
    }
}

struct CountingPushService {
    requests: Arc<std::sync::Mutex<Vec<Vec<u8>>>>,
    notify: Arc<tokio::sync::Notify>,
    task: tokio::task::JoinHandle<()>,
}

impl CountingPushService {
    async fn start() -> (Self, String) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let requests = Arc::new(std::sync::Mutex::new(Vec::new()));
        let notify = Arc::new(tokio::sync::Notify::new());
        let task_requests = Arc::clone(&requests);
        let task_notify = Arc::clone(&notify);
        let task = tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                let requests = Arc::clone(&task_requests);
                let notify = Arc::clone(&task_notify);
                tokio::spawn(async move {
                    let mut request = Vec::new();
                    loop {
                        let mut chunk = [0_u8; 4096];
                        let read = tokio::io::AsyncReadExt::read(&mut socket, &mut chunk)
                            .await
                            .unwrap_or(0);
                        if read == 0 {
                            break;
                        }
                        request.extend_from_slice(&chunk[..read]);
                        if request.windows(4).any(|window| window == b"\r\n\r\n") {
                            break;
                        }
                    }
                    requests.lock().unwrap().push(request);
                    notify.notify_waiters();
                    let _ = tokio::io::AsyncWriteExt::write_all(
                        &mut socket,
                        b"HTTP/1.1 201 Created\r\ncontent-length: 0\r\nconnection: close\r\n\r\n",
                    )
                    .await;
                });
            }
        });
        (
            Self {
                requests,
                notify,
                task,
            },
            format!("http://{address}/push"),
        )
    }

    fn count(&self) -> usize {
        self.requests.lock().unwrap().len()
    }

    async fn wait_for_count(&self, count: usize, timeout: Duration) {
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            if self.count() >= count {
                return;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "timed out waiting for {count} push requests, saw {}",
                self.count()
            );
            let _ = tokio::time::timeout(Duration::from_millis(50), self.notify.notified()).await;
        }
    }
}

impl Drop for CountingPushService {
    fn drop(&mut self) {
        self.task.abort();
    }
}

fn push_state_drafts(
    owner: Id,
    computer: Id,
    bot: Id,
    chat: Id,
    runs: &[(Id, Id)],
) -> Vec<neha::record::EventDraft> {
    let mut drafts = vec![
        neha::record::EventDraft::new(
            EventKind::UserJoined,
            Author::User(owner),
            serde_json::json!({"display_name": "Ada", "is_admin": true}),
        ),
        neha::record::EventDraft::new(
            EventKind::ComputerCreated,
            Author::User(owner),
            serde_json::json!({
                "computer": computer,
                "owner": owner,
                "kind": "local",
                "workspace": "/tmp/ws",
            }),
        ),
        neha::record::EventDraft::new(
            EventKind::BotCreated,
            Author::User(owner),
            serde_json::json!({
                "bot": bot,
                "owner": owner,
                "name": "Scout",
                "computer": computer,
                "chat": chat,
            }),
        ),
        neha::record::EventDraft::new(
            EventKind::ChatCreated,
            Author::User(owner),
            serde_json::json!({"chat": chat, "owner": owner, "bot": bot}),
        ),
    ];
    for (message, run) in runs {
        let command = Id::new();
        drafts.push(neha::record::EventDraft::new(
            EventKind::MessageAdded,
            Author::User(owner),
            serde_json::json!({
                "message": message,
                "chat": chat,
                "text": "hello",
                "run": run,
                "runs": [run],
            }),
        ));
        drafts.push(
            neha::record::EventDraft::new(
                EventKind::RunQueued,
                Author::Bot(bot),
                serde_json::json!({
                    "run": run,
                    "chat": chat,
                    "bot": bot,
                    "command": command,
                    "message": message,
                    "settles_command": false,
                }),
            )
            .acting(owner),
        );
        drafts.push(
            neha::record::EventDraft::new(
                EventKind::RunStarted,
                Author::Bot(bot),
                serde_json::json!({
                    "run": run,
                    "chat": chat,
                    "bot": bot,
                    "command": command,
                    "message": message,
                }),
            )
            .acting(owner),
        );
    }
    drafts
}

fn push_approval_draft(
    owner: Id,
    computer: Id,
    bot: Id,
    chat: Id,
    run: Id,
    approval: Id,
    summary: &str,
) -> neha::record::EventDraft {
    neha::record::EventDraft::new(
        EventKind::ApprovalRequested,
        Author::Bot(bot),
        serde_json::json!({
            "approval": approval,
            "run": run,
            "bot": bot,
            "computer": computer,
            "chat": chat,
            "acting": owner,
            "action": Id::new(),
            "index": 0,
            "step": 1,
            "call": "call",
            "tool": "shell",
            "arguments": {"command": "true"},
            "summary": summary,
            "reason": "rule",
            "ambiguous": false,
            "rule": null,
            "lasting_scope": null,
            "grant_folder": null,
            "cautions": ["not_undoable"],
            "handoff": false,
        }),
    )
    .acting(owner)
}

async fn bare_push_server(
    home: crate::home::Home,
    clock: Arc<neha::clock::ManualClock>,
) -> Arc<crate::server::SpaceServer> {
    let mut options = crate::server::SpaceOptions::from_env(home).unwrap();
    options.clock = clock;
    options.fast_sqlite_for_test = true;
    options.workers = crate::config::WorkerPlan::LocalOnly;
    let server = Arc::new(
        crate::server::SpaceServer::open_with(options)
            .await
            .unwrap(),
    );
    server
        .push
        .set_address_policy_for_test(AddressPolicy::with_loopback());
    server
}

#[tokio::test]
async fn stopping_flushes_folded_t1_storm_notices() {
    use neha_record_sql::store::AppendRequest;

    let directory = tempfile::tempdir().unwrap();
    let home = Home::open(directory.path()).unwrap();
    let clock = Arc::new(neha::clock::ManualClock::default());
    let server = bare_push_server(home, clock.clone()).await;
    let (service, endpoint) = CountingPushService::start().await;
    let owner = Id::new();
    let session = Id::new();
    server
        .push
        .subscribe(
            owner,
            session,
            endpoint,
            P256DH.to_owned(),
            AUTH.to_owned(),
            None,
        )
        .await
        .unwrap();
    server
        .push
        .set_t1_storm_window_for_test(Duration::from_secs(60));
    let computer = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let run_one = Id::new();
    let run_two = Id::new();
    let message_one = Id::new();
    let message_two = Id::new();
    let baseline = server
        .store
        .append(
            AppendRequest::new(
                Id::new(),
                "storm-baseline",
                push_state_drafts(
                    owner,
                    computer,
                    bot,
                    chat,
                    &[(message_one, run_one), (message_two, run_two)],
                ),
            )
            .with_at(clock.now()),
        )
        .await
        .unwrap();
    let context = PushContext {
        push: Arc::clone(&server.push),
        store: Arc::clone(&server.store),
        state: server.state.clone(),
        events: server.events.clone(),
        host: Arc::new(LiveTestPushHost { session }),
        clock: server.clock().clone(),
    };
    let (stopping, stopping_rx) = tokio::sync::broadcast::channel(4);
    let task = spawn(context, baseline.last_seq, stopping_rx);
    let approval_one = Id::new();
    let approval_two = Id::new();
    let first = server
        .store
        .append(
            AppendRequest::new(
                Id::new(),
                "storm-first",
                vec![push_approval_draft(
                    owner,
                    computer,
                    bot,
                    chat,
                    run_one,
                    approval_one,
                    "First wait",
                )],
            )
            .with_at(clock.now()),
        )
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        while server.push.processed.load(Ordering::SeqCst) < first.last_seq.as_i64() as u64 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the follower processed the first T1");
    assert_eq!(service.count(), 1, "the first T1 was delivered immediately");
    let second = server
        .store
        .append(
            AppendRequest::new(
                Id::new(),
                "storm-second",
                vec![push_approval_draft(
                    owner,
                    computer,
                    bot,
                    chat,
                    run_two,
                    approval_two,
                    "Second wait",
                )],
            )
            .with_at(clock.now()),
        )
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        while server.push.processed.load(Ordering::SeqCst) < second.last_seq.as_i64() as u64 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the follower folded the second T1");
    assert_eq!(
        service.count(),
        1,
        "the second T1 waits in the storm window"
    );

    let _ = stopping.send(());
    tokio::time::timeout(Duration::from_secs(5), task)
        .await
        .expect("the stopping signal ends the push follower")
        .unwrap();
    service.wait_for_count(2, Duration::from_secs(2)).await;
    assert_eq!(
        service.count(),
        2,
        "stopping flushes the folded T1 aggregate instead of aborting it"
    );
    server.close();
    server.store.checkpoint().await.unwrap();
}

#[tokio::test]
async fn restart_replay_resends_only_recent_still_pending_t1_waits() {
    use neha_record_sql::store::AppendRequest;

    let directory = tempfile::tempdir().unwrap();
    let home = Home::open(directory.path()).unwrap();
    let clock = Arc::new(neha::clock::ManualClock::default());
    let server = bare_push_server(home, clock.clone()).await;
    let (service, endpoint) = CountingPushService::start().await;
    let owner = Id::new();
    let session = Id::new();
    server
        .push
        .subscribe(
            owner,
            session,
            endpoint,
            P256DH.to_owned(),
            AUTH.to_owned(),
            None,
        )
        .await
        .unwrap();
    let computer = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let run_pending = Id::new();
    let run_decided = Id::new();
    let run_finished = Id::new();
    let message_pending = Id::new();
    let message_decided = Id::new();
    let message_finished = Id::new();
    let reply_finished = Id::new();
    let approval_pending = Id::new();
    let approval_decided = Id::new();
    let baseline = server
        .store
        .append(
            AppendRequest::new(
                Id::new(),
                "push-restart-baseline",
                push_state_drafts(
                    owner,
                    computer,
                    bot,
                    chat,
                    &[
                        (message_pending, run_pending),
                        (message_decided, run_decided),
                        (message_finished, run_finished),
                    ],
                ),
            )
            .with_at(clock.now()),
        )
        .await
        .unwrap();
    let backlog = server
        .store
        .append(
            AppendRequest::new(
                Id::new(),
                "push-restart-backlog",
                vec![
                    push_approval_draft(
                        owner,
                        computer,
                        bot,
                        chat,
                        run_pending,
                        approval_pending,
                        "Pending card",
                    ),
                    push_approval_draft(
                        owner,
                        computer,
                        bot,
                        chat,
                        run_decided,
                        approval_decided,
                        "Decided card",
                    ),
                    neha::record::EventDraft::new(
                        EventKind::ApprovalDecided,
                        Author::User(owner),
                        serde_json::json!({
                            "approval": approval_decided,
                            "run": run_decided,
                            "allow": true,
                            "lasting": false,
                            "user": owner,
                        }),
                    )
                    .acting(owner),
                    neha::record::EventDraft::new(
                        EventKind::MessageAdded,
                        Author::Bot(bot),
                        serde_json::json!({
                            "message": reply_finished,
                            "chat": chat,
                            "text": "finished reply",
                            "run": run_finished,
                            "reply_to": message_finished,
                        }),
                    )
                    .acting(owner),
                    neha::record::EventDraft::new(
                        EventKind::RunFinished,
                        Author::Bot(bot),
                        serde_json::json!({
                            "run": run_finished,
                            "status": "succeeded",
                            "reply": reply_finished,
                        }),
                    )
                    .acting(owner),
                ],
            )
            .with_at(clock.now()),
        )
        .await
        .unwrap();
    let start = crate::record_follower::FollowerStart {
        cursor: baseline.last_seq,
        resumed: true,
    };
    let mut follower = RecordFollower::new(
        Arc::clone(&server.store),
        &server.events,
        &start,
        backlog.last_seq,
        super::FOLLOWER_NAME,
        "push.cursor_expired",
    );
    let context = PushContext {
        push: Arc::clone(&server.push),
        store: Arc::clone(&server.store),
        state: server.state.clone(),
        events: server.events.clone(),
        host: Arc::new(LiveTestPushHost { session }),
        clock: server.clock().clone(),
    };
    let mut storm = Storm::default();
    let mut sink = PushSink {
        context: &context,
        storm: &mut storm,
    };
    follower.catch_up_on_restart(&mut sink, clock.now()).await;
    assert_eq!(
        service.count(),
        1,
        "only the still-pending recent T1 wait is re-sent; decided cards and finished Runs stay silent"
    );
    assert_eq!(follower.cursor(), backlog.last_seq);
    server.close();
    server.store.checkpoint().await.unwrap();
}

#[tokio::test]
async fn restart_delivers_a_recovery_failed_run_finished_as_normal() {
    use neha_record_sql::store::AppendRequest;

    let directory = tempfile::tempdir().unwrap();
    let home = Home::open(directory.path()).unwrap();
    let clock = Arc::new(neha::clock::ManualClock::default());
    let server = bare_push_server(home, clock.clone()).await;
    let (service, endpoint) = CountingPushService::start().await;
    let owner = Id::new();
    let session = Id::new();
    server
        .push
        .subscribe(
            owner,
            session,
            endpoint,
            P256DH.to_owned(),
            AUTH.to_owned(),
            None,
        )
        .await
        .unwrap();
    let computer = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let run = Id::new();
    let message = Id::new();
    let baseline = server
        .store
        .append(
            AppendRequest::new(
                Id::new(),
                "push-recovery-baseline",
                push_state_drafts(owner, computer, bot, chat, &[(message, run)]),
            )
            .with_at(clock.now()),
        )
        .await
        .unwrap();
    let start = crate::record_follower::FollowerStart {
        cursor: baseline.last_seq,
        resumed: true,
    };
    let mut follower = RecordFollower::new(
        Arc::clone(&server.store),
        &server.events,
        &start,
        baseline.last_seq,
        super::FOLLOWER_NAME,
        "push.cursor_expired",
    );
    let failed = server
        .store
        .append(
            AppendRequest::new(
                Id::new(),
                "push-recovery-failed",
                vec![
                    neha::record::EventDraft::new(
                        EventKind::RunFinished,
                        Author::Bot(bot),
                        serde_json::json!({
                            "run": run,
                            "status": "failed",
                            "reply": null,
                            "usage": null,
                            "error": "interrupted during restart",
                        }),
                    )
                    .acting(owner),
                ],
            )
            .with_at(clock.now()),
        )
        .await
        .unwrap();
    assert_eq!(failed.last_seq, baseline.last_seq.next().unwrap());
    let context = PushContext {
        push: Arc::clone(&server.push),
        store: Arc::clone(&server.store),
        state: server.state.clone(),
        events: server.events.clone(),
        host: Arc::new(LiveTestPushHost { session }),
        clock: server.clock().clone(),
    };
    let mut storm = Storm::default();
    let mut sink = PushSink {
        context: &context,
        storm: &mut storm,
    };
    follower.catch_up_on_restart(&mut sink, clock.now()).await;
    assert_eq!(
        service.count(),
        1,
        "a clean restart delivers the recovery RunFinished(Failed) as a normal T1 notice"
    );
    assert_eq!(follower.cursor(), failed.last_seq);
    server.close();
    server.store.checkpoint().await.unwrap();
}

#[tokio::test]
async fn restart_skips_an_old_notification_backlog() {
    use neha_record_sql::store::AppendRequest;

    let directory = tempfile::tempdir().unwrap();
    let home = Home::open(directory.path()).unwrap();
    let clock = Arc::new(neha::clock::ManualClock::default());
    let server = bare_push_server(home, clock.clone()).await;
    let (service, endpoint) = CountingPushService::start().await;
    let owner = Id::new();
    let session = Id::new();
    server
        .push
        .subscribe(
            owner,
            session,
            endpoint,
            P256DH.to_owned(),
            AUTH.to_owned(),
            None,
        )
        .await
        .unwrap();
    let computer = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let run = Id::new();
    let message = Id::new();
    let approval = Id::new();
    let baseline = server
        .store
        .append(
            AppendRequest::new(
                Id::new(),
                "push-old-baseline",
                push_state_drafts(owner, computer, bot, chat, &[(message, run)]),
            )
            .with_at(clock.now()),
        )
        .await
        .unwrap();
    let old_at =
        Timestamp::from_microseconds(clock.now().as_microseconds() - 10 * 60 * 1_000_000).unwrap();
    let old = server
        .store
        .append(
            AppendRequest::new(
                Id::new(),
                "push-old-backlog",
                vec![push_approval_draft(
                    owner,
                    computer,
                    bot,
                    chat,
                    run,
                    approval,
                    "Old pending card",
                )],
            )
            .with_at(old_at),
        )
        .await
        .unwrap();
    let start = crate::record_follower::FollowerStart {
        cursor: baseline.last_seq,
        resumed: true,
    };
    let mut follower = RecordFollower::new(
        Arc::clone(&server.store),
        &server.events,
        &start,
        old.last_seq,
        super::FOLLOWER_NAME,
        "push.cursor_expired",
    );
    let context = PushContext {
        push: Arc::clone(&server.push),
        store: Arc::clone(&server.store),
        state: server.state.clone(),
        events: server.events.clone(),
        host: Arc::new(LiveTestPushHost { session }),
        clock: server.clock().clone(),
    };
    let mut storm = Storm::default();
    let mut sink = PushSink {
        context: &context,
        storm: &mut storm,
    };
    follower.catch_up_on_restart(&mut sink, clock.now()).await;
    assert_eq!(
        service.count(),
        0,
        "a still-pending Approval older than the replay window must not notify after restart"
    );
    assert_eq!(follower.cursor(), old.last_seq);
    server.close();
    server.store.checkpoint().await.unwrap();
}
