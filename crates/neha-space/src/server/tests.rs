use neha::id::Id;
use neha::surface::{ClientFrame, CommandCall};

use crate::computer_link::AccessCapabilities;

/// A demotion between two catch-up pages hides the later invitation
/// changes, because each page asks for the account's current role.
#[tokio::test]
async fn a_demotion_between_catch_up_pages_hides_later_invitation_changes() {
    use std::collections::HashSet;
    use std::sync::atomic::{AtomicBool, Ordering};

    let directory = tempfile::tempdir().unwrap();
    let home = crate::home::Home::open(directory.path()).unwrap();
    let store = neha_record_sql::store::Store::open(&home).await.unwrap();
    let user = Id::new();
    let other = Id::new();
    let invitation = || {
        neha::record::EventDraft::new(
            neha::record::EventKind::InvitationChanged,
            neha::record::Author::User(user),
            serde_json::json!({}),
        )
    };
    store
        .append(neha_record_sql::store::AppendRequest::new(
            Id::new(),
            "seed",
            vec![
                invitation(),
                neha::record::EventDraft::new(
                    neha::record::EventKind::UserUpdated,
                    neha::record::Author::User(user),
                    serde_json::json!({"user": other, "role": "member"}),
                ),
                invitation(),
            ],
        ))
        .await
        .unwrap();
    let reader = store.reader();
    let (out, mut frames) = tokio::sync::mpsc::channel(8);
    let admin = AtomicBool::new(true);
    let allows = || crate::server::Visibility {
        administers: admin.swap(false, Ordering::SeqCst),
        usable_bots: std::collections::HashSet::new(),
        readable_chats: std::collections::HashSet::new(),
        readable_runs: std::collections::HashSet::new(),
        readable_pages: std::collections::HashSet::new(),
        readable_chats_known: false,
        ..Default::default()
    };
    super::catch_up(
        &reader,
        &out,
        neha::seq::Seq::ZERO,
        Some(1),
        user,
        &HashSet::new(),
        &allows,
    )
    .await
    .unwrap();
    drop(out);
    let mut changes = 0;
    while let Ok(neha::surface::ServerFrame::Snapshot { events, .. }) = frames.try_recv() {
        changes += events
            .iter()
            .filter(|event| event.kind == neha::record::EventKind::InvitationChanged)
            .count();
    }
    assert_eq!(
        changes, 1,
        "only the page read while the account administered"
    );
    store.close().await.unwrap();
}

#[test]
fn a_greeting_written_before_access_fields_derives_them_from_sandbox() {
    assert_eq!(
        super::hello_access(false, None, None, None, None),
        AccessCapabilities {
            grants: false,
            full_access: false,
            supports_cwd: false,
            path_style: Default::default(),
            sandboxed: false,
        }
    );
    assert_eq!(
        super::hello_access(true, None, None, None, None),
        AccessCapabilities::SUPPORTED
    );
    // A newer greeting declares each capability itself.
    assert_eq!(
        super::hello_access(true, Some(false), Some(true), None, None),
        AccessCapabilities {
            grants: false,
            full_access: true,
            supports_cwd: false,
            path_style: Default::default(),
            sandboxed: true,
        }
    );
    // An unsandboxed greeting says so, whatever its capabilities claim.
    assert_eq!(
        super::hello_access(false, Some(false), Some(false), None, None),
        AccessCapabilities {
            grants: false,
            full_access: false,
            supports_cwd: false,
            path_style: Default::default(),
            sandboxed: false,
        }
    );
}

#[test]
fn a_v10_greeting_keeps_windows_paths_and_cwd_independent() {
    let access = super::hello_access(
        true,
        Some(false),
        Some(false),
        Some(false),
        Some(neha::folder::PathStyle::Windows),
    );
    assert_eq!(
        access,
        AccessCapabilities {
            grants: false,
            full_access: false,
            supports_cwd: false,
            path_style: neha::folder::PathStyle::Windows,
            sandboxed: true,
        }
    );
}

#[test]
fn a_public_origin_keeps_an_explicit_port() {
    assert_eq!(
        super::normalize_public_url(Some("https://space.example.com:443/".to_owned()))
            .unwrap()
            .unwrap(),
        "https://space.example.com"
    );
    assert_eq!(
        super::normalize_public_url(Some("https://space.example.com:8443".to_owned()))
            .unwrap()
            .unwrap(),
        "https://space.example.com:8443"
    );
    assert!(super::normalize_public_url(Some("http://space.example.com".to_owned())).is_err());
    assert!(
        super::normalize_public_url(Some("https://space.example.com/path".to_owned())).is_err()
    );
    assert!(
        super::normalize_public_url(Some("https://user@space.example.com".to_owned())).is_err()
    );
    assert!(super::normalize_public_url(None).unwrap().is_none());
}

#[test]
fn an_authority_omits_only_its_default_port() {
    assert!(super::same_authority(
        "https://space.example.com",
        "space.example.com:443",
        "https"
    ));
    assert!(super::same_authority(
        "https://space.example.com:8443",
        "space.example.com:8443",
        "https"
    ));
    assert!(super::same_authority(
        "https://space.example.com",
        "SPACE.EXAMPLE.COM",
        "https"
    ));
    assert!(super::same_authority(
        "http://neha-abc.localhost:7337",
        "neha-abc.localhost:7337",
        "http"
    ));
    assert!(!super::same_authority(
        "https://space.example.com",
        "space.example.com:8443",
        "https"
    ));
    assert!(!super::same_authority(
        "https://space.example.com",
        "space.example.com",
        "http"
    ));
    assert!(!super::same_authority(
        "https://space.example.com:notaport",
        "space.example.com",
        "https"
    ));
    assert!(!super::same_authority(
        "https://space.example.com",
        "127.0.0.1:443",
        "https"
    ));
}

#[test]
fn a_listener_beyond_the_machine_needs_a_public_origin() {
    let loopback: std::net::SocketAddr = "127.0.0.1:7337".parse().unwrap();
    let ipv6_loopback: std::net::SocketAddr = "[::1]:7337".parse().unwrap();
    let beyond: std::net::SocketAddr = "0.0.0.0:7337".parse().unwrap();
    let public = "https://space.example.com";

    assert!(super::refuse_unencrypted_listener(loopback, None).is_ok());
    assert!(super::refuse_unencrypted_listener(ipv6_loopback, None).is_ok());
    assert!(super::refuse_unencrypted_listener(beyond, Some(public)).is_ok());
    let error = super::refuse_unencrypted_listener(beyond, None).unwrap_err();
    assert!(error.to_string().contains("TLS proxy"));
}

#[test]
fn pairing_attempts_are_reserved_atomically_and_settled_by_outcome() {
    let mut attempts = super::PairingAttempts::default();
    let ada = Id::new();
    let grace = Id::new();

    // A successful attempt frees its place at once: ten bursts of ten may
    // all start, one at a time.
    for _ in 0..10 {
        for _ in 0..10 {
            assert!(attempts.reserve(ada));
        }
        for _ in 0..10 {
            attempts.settle(ada, false);
        }
    }
    // A failed one stays counted: after ten failures the window is full.
    for _ in 0..10 {
        assert!(attempts.reserve(ada));
        attempts.settle(ada, true);
    }
    assert!(
        !attempts.reserve(ada),
        "a full window admits no more attempts"
    );
    // Another account has its own window.
    assert!(
        attempts.reserve(grace),
        "accounts are counted apart from each other"
    );
    assert!(!attempts.reserve(ada));
}

/// Decodes one command frame exactly where the socket decodes it.
///
/// The browser builds the command object as JSON text; this test anchors
/// the shapes it sends to the production `ClientFrame` decoder instead of
/// a mock.
fn decode_command_frame(command: &str) -> Result<ClientFrame, serde_json::Error> {
    serde_json::from_str(&format!(
        r#"{{"type":"command","id":"{}","command":{command}}}"#,
        Id::new()
    ))
}

#[test]
fn browser_command_frames_decode_exactly_where_the_socket_decodes_them() {
    // A command with no parameters is sent without `args`: an empty object
    // is not the unit variant's shape.
    assert!(matches!(
        decode_command_frame(r#"{"name":"provider_list"}"#),
        Ok(ClientFrame::Command {
            command: CommandCall::ProviderList,
            ..
        })
    ));
    assert!(
        decode_command_frame(r#"{"name":"provider_list","args":{}}"#).is_err(),
        "a unit command that carries args is not a frame this Space takes"
    );
    // A command whose parameters are all optional takes an empty object,
    // the shape the browser sends for a parameterless struct argument.
    assert!(matches!(
        decode_command_frame(r#"{"name":"skill_list","args":{}}"#),
        Ok(ClientFrame::Command {
            command: CommandCall::SkillList { bot: None },
            ..
        })
    ));
    let skill = Id::new();
    assert!(matches!(
        decode_command_frame(&format!(
            r#"{{"name":"mcp_tools","args":{{"server":"{skill}"}}}}"#
        )),
        Ok(ClientFrame::Command {
            command: CommandCall::McpTools { server: found },
            ..
        }) if found == skill
    ));
    assert!(matches!(
        decode_command_frame(&format!(
            r#"{{"name":"skill_detail","args":{{"skill":"{skill}"}}}}"#
        )),
        Ok(ClientFrame::Command {
            command: CommandCall::SkillDetail {
                skill: found,
                script: None,
            },
            ..
        }) if found == skill
    ));
    assert!(matches!(
        decode_command_frame(&format!(
            r#"{{"name":"skill_detail","args":{{"skill":"{skill}","script":"run.sh"}}}}"#
        )),
        Ok(ClientFrame::Command {
            command: CommandCall::SkillDetail {
                skill: found,
                script: Some(script),
            },
            ..
        }) if found == skill && script == "run.sh"
    ));
    assert!(matches!(
        decode_command_frame(&format!(
            r#"{{"name":"skill_update","args":{{"skill":"{skill}","description":"d","body":"b"}}}}"#
        )),
        Ok(ClientFrame::Command {
            command: CommandCall::SkillUpdate(arguments),
            ..
        }) if arguments.skill == skill && arguments.scripts.is_none()
    ));
}

#[test]
fn a_sign_in_cookie_is_scoped_to_the_flow() {
    let sign_in = Id::new();
    let name = super::sign_in_cookie_name(sign_in);
    // The name carries the sign-in, and a UUID's text is a cookie-name
    // token: letters, digits, and hyphens.
    assert_eq!(name, format!("neha_signin_{sign_in}"));
    assert!(
        sign_in
            .to_string()
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || character == '-'),
        "a UUID's text is a cookie-name token"
    );
    let cookie = super::sign_in_cookie(sign_in, "a-nonce", false);
    assert!(
        cookie.starts_with(&format!("{name}=a-nonce;")),
        "the cookie's name is the flow's and carries its nonce: {cookie}"
    );
    for attribute in [
        "HttpOnly",
        "SameSite=Lax",
        "Path=/api/mcp/signin",
        "Max-Age=600",
    ] {
        assert!(
            cookie.contains(attribute),
            "{attribute} missing from {cookie}"
        );
    }
    assert!(
        !cookie.contains("Secure"),
        "a plain-HTTP Space sets no Secure cookie: {cookie}"
    );
    assert!(super::sign_in_cookie(sign_in, "a-nonce", true).contains("; Secure"));
    let cleared = super::sign_in_cookie_cleared(sign_in, true);
    assert!(
        cleared.starts_with(&format!("{name}=;")),
        "the clearing header names the flow's cookie: {cleared}"
    );
    assert!(cleared.contains("Max-Age=0"), "{cleared}");
    assert!(cleared.contains("; Secure"), "{cleared}");
    // Two flows never share a name, so one flow's binding is another's
    // never to write or clear.
    assert_ne!(name, super::sign_in_cookie_name(Id::new()));
}
#[test]
fn a_workspace_path_may_come_from_another_platform() {
    assert!(super::is_absolute_path("/home/ada/.neha/workspace"));
    assert!(super::is_absolute_path(r"C:\Users\ada\neha\workspace"));
    assert!(super::is_absolute_path(r"\\server\share\workspace"));
    assert!(!super::is_absolute_path("relative/workspace"));
    assert!(!super::is_absolute_path("C:relative"));
}

#[tokio::test]
async fn each_5xx_logs_one_correlated_error_with_its_cause() {
    use std::sync::{Arc, Mutex};

    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use tower::ServiceExt as _;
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

    async fn send(path: &str) -> (StatusCode, String) {
        let app = axum::Router::new()
            .route(
                "/plain",
                axum::routing::get(|| async { StatusCode::INTERNAL_SERVER_ERROR }),
            )
            .route(
                "/classified",
                axum::routing::get(|| async { super::ApiError::unavailable("push is off") }),
            )
            .layer(axum::middleware::from_fn(super::trace_request));
        let response = app
            .oneshot(Request::builder().uri(path).body(Body::empty()).unwrap())
            .await
            .unwrap();
        let status = response.status();
        let request_id = response
            .headers()
            .get("x-request-id")
            .expect("the response names its request")
            .to_str()
            .unwrap()
            .to_owned();
        (status, request_id)
    }

    let (plain_status, plain_id) = send("/plain").await;
    assert_eq!(plain_status, StatusCode::INTERNAL_SERVER_ERROR);
    let (classified_status, classified_id) = send("/classified").await;
    assert_eq!(classified_status, StatusCode::SERVICE_UNAVAILABLE);

    let events = fields.0.lock().unwrap();
    let errors: Vec<&Vec<String>> = events
        .iter()
        .filter(|record| record.iter().any(|field| field == "level=ERROR"))
        .collect();
    assert_eq!(
        errors.len(),
        2,
        "each 5xx logs exactly one error: {events:?}"
    );
    let find = |request_id: &str| {
        errors
            .iter()
            .find(|record| {
                record
                    .iter()
                    .any(|field| field == &format!("request_id={request_id}"))
            })
            .unwrap_or_else(|| panic!("no error names {request_id}: {errors:?}"))
    };
    let plain = find(&plain_id);
    assert!(plain.iter().any(|field| field == "event=http.failed"));
    assert!(plain.iter().any(|field| field == "status=500"));
    assert!(plain.iter().any(|field| field == "error_kind=internal"));
    let classified = find(&classified_id);
    assert!(classified.iter().any(|field| field == "event=http.failed"));
    assert!(classified.iter().any(|field| field == "status=503"));
    assert!(
        classified
            .iter()
            .any(|field| field == "error_kind=unavailable")
    );
}

/// The `VaultSaved` shape a client published before `sealed` existed. Its
/// decoder rejects any field it does not name, so projecting the generated
/// reference away is what keeps the event readable for that client.
///
/// The fields exist so the published decoder can accept the projected
/// event; decoding is the assertion, so none is read afterwards.
#[allow(dead_code)]
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct BaselineVaultSaved {
    entry: Id,
    owner: Id,
    kind: neha::vault::VaultKind,
    name: String,
    label: String,
    hint: String,
    bots: neha::vault::VaultBots,
    #[serde(default)]
    request: Option<Id>,
    #[serde(default)]
    replaced: Option<Id>,
}

#[tokio::test]
async fn a_baseline_vault_reader_never_sees_the_generation_reference() {
    use std::collections::HashSet;

    use neha::record::{Author, EventDraft, EventKind};
    use neha::seq::Seq;

    let directory = tempfile::tempdir().unwrap();
    let home = crate::home::Home::open(directory.path()).unwrap();
    let store = neha_record_sql::store::Store::open(&home).await.unwrap();
    let user = Id::new();
    let entry = Id::new();
    let generation = Id::new();
    store
        .append(neha_record_sql::store::AppendRequest::new(
            Id::new(),
            "seed",
            vec![
                EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(user),
                    serde_json::json!({"display_name": "Ada", "is_admin": true}),
                ),
                EventDraft::new(
                    EventKind::VaultSaved,
                    Author::User(user),
                    serde_json::json!({
                        "entry": entry,
                        "owner": user,
                        "kind": "secret",
                        "name": "site-api-key",
                        "label": "Site API key",
                        "hint": "Call the site.",
                        "bots": "all",
                        "sealed": generation,
                        "template": "secret",
                        "values": {},
                    }),
                )
                .acting(user)
                .at_version(2),
            ],
        ))
        .await
        .unwrap();
    let page = store.events_from(Seq::ZERO, 10).await.unwrap();
    let saved = page
        .events
        .into_iter()
        .find(|event| event.kind == EventKind::VaultSaved)
        .expect("the saved event");

    // A subscriber that declared only the original vault capability reads
    // the published shape: no generation key, and its strict decoder is
    // satisfied.
    let baseline: HashSet<String> = [neha::surface::VAULT_CAPABILITY.to_owned()]
        .into_iter()
        .collect();
    let projected = super::project_event(saved.clone(), &baseline);
    assert_eq!(
        projected.version,
        neha::record::KIND_VERSION,
        "a baseline reader reads the version the shape was published at"
    );
    assert!(
        projected.data.get("sealed").is_none(),
        "a baseline reader never sees the generation: {}",
        projected.data
    );
    for key in ["template", "schema", "values", "ephemeral_run"] {
        assert!(
            projected.data.get(key).is_none(),
            "a baseline reader never sees {key}: {}",
            projected.data
        );
    }
    // The crafted event is one this build would record and replay: its
    // version admits its payload, and its kind decodes it strictly.
    projected
        .kind
        .check_version(projected.version, &projected.data)
        .expect("the projected baseline shape is a valid event");
    projected
        .kind
        .decode(&projected.data)
        .expect("the projected baseline shape decodes");
    let decoded: BaselineVaultSaved =
        serde_json::from_value(projected.data).expect("a baseline shape decodes");
    assert_eq!(decoded.entry, entry);
    assert_eq!(decoded.owner, user);

    // A caller that named `vault_update` reads the generation the record
    // keeps, and the record itself still holds it.
    let capable: HashSet<String> = [
        neha::surface::VAULT_CAPABILITY.to_owned(),
        neha::surface::VAULT_UPDATE_CAPABILITY.to_owned(),
    ]
    .into_iter()
    .collect();
    let projected = super::project_event(saved.clone(), &capable);
    assert_eq!(projected.data["sealed"], serde_json::json!(generation));
    assert_eq!(projected.version, neha::record::KIND_VERSION);
    // Naming `vault_update` alone still reads the shape before schemas.
    for key in ["template", "schema", "values", "ephemeral_run"] {
        assert!(
            projected.data.get(key).is_none(),
            "a reader without `vault_structured` never sees {key}: {}",
            projected.data
        );
    }
    projected
        .kind
        .check_version(projected.version, &projected.data)
        .expect("the downgraded v2 shape is a valid v1 event");
    let decoded = projected
        .kind
        .decode(&projected.data)
        .expect("the downgraded shape decodes strictly");
    assert!(matches!(
        decoded,
        neha::record::EventData::VaultSaved(data) if data.sealed == Some(generation)
    ));
    let structured: HashSet<String> = [
        neha::surface::VAULT_CAPABILITY.to_owned(),
        neha::surface::VAULT_UPDATE_CAPABILITY.to_owned(),
        neha::surface::VAULT_STRUCTURED_CAPABILITY.to_owned(),
    ]
    .into_iter()
    .collect();
    let projected = super::project_event(saved, &structured);
    assert_eq!(projected.version, 2);
    assert_eq!(projected.data["template"], serde_json::json!("secret"));
    assert_eq!(projected.data["values"], serde_json::json!({}));
    assert_eq!(projected.data["sealed"], serde_json::json!(generation));
}

#[test]
fn a_projected_vault_event_reads_at_the_version_it_is_crafted_for() {
    use std::collections::HashSet;

    use neha::record::{Author, Event, EventKind};
    use neha::seq::Seq;

    let owner = Id::new();
    let bot = Id::new();
    let event =
        |kind: EventKind, author: Author, acting: Option<Id>, data: serde_json::Value| Event {
            seq: Seq::from_i64(1).unwrap(),
            kind,
            version: 2,
            at: neha::time::Timestamp::UNIX_EPOCH,
            author,
            acting,
            command: None,
            data,
        };
    let baseline: HashSet<String> = [neha::surface::VAULT_CAPABILITY.to_owned()]
        .into_iter()
        .collect();
    let structured: HashSet<String> = [
        neha::surface::VAULT_CAPABILITY.to_owned(),
        neha::surface::VAULT_STRUCTURED_CAPABILITY.to_owned(),
    ]
    .into_iter()
    .collect();

    // The schema-aware projection fills the built-in template's resolved
    // shape; the crafted event still carries the version that admits it.
    let requested = event(
        EventKind::VaultRequested,
        Author::Bot(bot),
        Some(owner),
        serde_json::json!({
            "request": Id::new(),
            "run": Id::new(),
            "chat": Id::new(),
            "bot": bot,
            "acting": owner,
            "step": 1,
            "index": 0,
            "call": "call-1",
            "kind": "secret",
            "name": "site-api-key",
            "label": "Site API key",
            "purpose": "Call the site",
            "template": "ssh",
            "schema": null,
            "defaults": {"host": "10.0.1.5", "username": "ubuntu"},
        }),
    );
    let projected = super::project_event(requested.clone(), &structured);
    assert_eq!(projected.version, 2);
    let fields = projected.data["schema"]["fields"].as_array().unwrap();
    let host = fields
        .iter()
        .find(|field| field["key"] == serde_json::json!("host"))
        .expect("the resolved schema names the host");
    assert_eq!(host["type"], serde_json::json!("string"));
    projected
        .kind
        .check_version(projected.version, &projected.data)
        .expect("the resolved schema is a valid v2 request");
    projected
        .kind
        .decode(&projected.data)
        .expect("the resolved schema decodes strictly");

    for (mut event, name) in [
        (requested, "a request"),
        (
            event(
                EventKind::VaultSaved,
                Author::User(owner),
                Some(owner),
                serde_json::json!({
                    "entry": Id::new(),
                    "owner": owner,
                    "kind": "secret",
                    "name": "site-api-key",
                    "label": "Site API key",
                    "hint": "Call the site",
                    "bots": "all",
                    "sealed": Id::new(),
                    "template": "secret",
                    "values": {},
                }),
            ),
            "a save",
        ),
        (
            event(
                EventKind::VaultUpdated,
                Author::User(owner),
                None,
                serde_json::json!({
                    "entry": Id::new(),
                    "owner": owner,
                    "label": "Site API key",
                    "hint": "Call the site",
                    "bots": "all",
                    "value_replaced": false,
                    "values": {"host": "10.0.1.5"},
                }),
            ),
            "an update",
        ),
    ] {
        event.version = 2;
        let projected = super::project_event(event, &baseline);
        assert_eq!(
            projected.version,
            neha::record::KIND_VERSION,
            "{name} is downgraded for a reader without the capability"
        );
        for key in ["template", "schema", "values", "defaults", "ephemeral_run"] {
            assert!(
                projected.data.get(key).is_none(),
                "{name} keeps no {key} for a baseline reader: {}",
                projected.data
            );
        }
        projected
            .kind
            .check_version(projected.version, &projected.data)
            .unwrap_or_else(|error| panic!("{name} is not a valid v1 event: {error}"));
        projected
            .kind
            .decode(&projected.data)
            .unwrap_or_else(|error| panic!("{name} does not decode as v1: {error}"));
    }
}

#[tokio::test]
async fn a_start_warns_about_legacy_vault_files_and_leaves_them() {
    use std::sync::{Arc, Mutex};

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

    let directory = tempfile::tempdir().unwrap();
    let home = crate::home::Home::open(directory.path()).unwrap();
    let legacy = home
        .root()
        .join("secrets")
        .join(format!("vault-{}.key", Id::new()));
    std::fs::create_dir_all(legacy.parent().unwrap()).unwrap();
    std::fs::write(&legacy, b"old sealed value").unwrap();
    let fields = Fields::default();
    let subscriber = tracing_subscriber::registry().with(fields.clone());
    let _guard = tracing::subscriber::set_default(subscriber);

    let server = super::SpaceServer::open(home)
        .await
        .expect("old Vault files do not fail the start");
    drop(server);

    assert!(legacy.exists(), "the old value is never deleted");
    let events = fields.0.lock().unwrap();
    assert!(events.iter().any(|record| {
        record
            .iter()
            .any(|field| field == "event=vault.legacy_files")
    }));
    assert!(
        events
            .iter()
            .any(|record| record.iter().any(|field| field == "level=WARN"))
    );
}

#[tokio::test]
async fn a_stop_waits_for_a_live_socket_before_it_returns() {
    let directory = tempfile::tempdir().unwrap();
    let home = crate::home::Home::open(directory.path()).unwrap();
    let server = std::sync::Arc::new(super::SpaceServer::open(home).await.unwrap());
    let live = super::AcceptedSocket::enter(std::sync::Arc::clone(&server));
    let mut wait = Box::pin(server.wait_for_accepted_sockets());

    // One poll and no sleep: the wait must be pending while a socket is
    // live, not complete on a guess.
    let polled = futures_util::future::poll_immediate(wait.as_mut()).await;
    assert!(
        polled.is_none(),
        "the wait completed while a socket was live"
    );
    assert_eq!(
        server
            .live_sockets
            .load(std::sync::atomic::Ordering::SeqCst),
        1
    );

    drop(live);
    tokio::time::timeout(std::time::Duration::from_secs(1), wait)
        .await
        .expect("the wait completes once the socket ends");
    assert_eq!(
        server
            .live_sockets
            .load(std::sync::atomic::Ordering::SeqCst),
        0,
        "the wait leaves no live socket behind"
    );
    drop(server);
}

#[tokio::test]
async fn an_accepted_socket_is_counted_until_its_handler_returns() {
    let directory = tempfile::tempdir().unwrap();
    let home = crate::home::Home::open(directory.path()).unwrap();
    let server = std::sync::Arc::new(super::SpaceServer::open(home).await.unwrap());
    assert_eq!(
        server
            .live_sockets
            .load(std::sync::atomic::Ordering::SeqCst),
        0,
        "a new server has no accepted socket"
    );

    let live = super::AcceptedSocket::enter(std::sync::Arc::clone(&server));
    assert_eq!(
        server
            .live_sockets
            .load(std::sync::atomic::Ordering::SeqCst),
        1,
        "an accepted socket is counted while its handler runs"
    );
    drop(live);
    assert_eq!(
        server
            .live_sockets
            .load(std::sync::atomic::Ordering::SeqCst),
        0,
        "the count returns to zero when the handler ends"
    );
    drop(server);
}

#[tokio::test]
async fn a_second_space_on_one_home_is_refused() {
    let directory = tempfile::tempdir().unwrap();
    let home = crate::home::Home::open(directory.path()).unwrap();
    let record = home.db_path();
    let server = super::SpaceServer::open(home.clone()).await.unwrap();
    let before = std::fs::read(&record).unwrap_or_default();

    // A second server on the same home stops at the home lock: it opens no
    // record, so a stale replay cannot undo what the first Space appends.
    let error = super::SpaceServer::open(home.clone())
        .await
        .err()
        .expect("a second Space on the same home must be refused");
    assert!(
        matches!(
            error,
            super::ServerError::HomeLock(crate::home::HomeLockError::Busy)
        ),
        "the refusal is the occupied-home error: {error:?}"
    );
    assert_eq!(
        std::fs::read(&record).unwrap_or_default(),
        before,
        "the refused start leaves the record untouched"
    );

    // The first Space keeps the home while it lives; once it drops, the OS
    // releases the lock and the same home opens again.
    drop(server);
    super::SpaceServer::open(home).await.unwrap();
}

#[test]
fn a_schema_aware_reader_gets_a_builtin_requests_resolved_schema() {
    use std::collections::HashSet;

    use neha::record::{Author, Event, EventKind};
    use neha::seq::Seq;
    use neha::surface::{VAULT_CAPABILITY, VAULT_STRUCTURED_CAPABILITY};
    use neha::time::Timestamp;

    let event = Event {
        seq: Seq::ZERO,
        kind: EventKind::VaultRequested,
        version: 2,
        at: Timestamp::UNIX_EPOCH,
        author: Author::Bot(Id::new()),
        acting: Some(Id::new()),
        command: None,
        data: serde_json::json!({
            "request": Id::new(),
            "run": Id::new(),
            "chat": Id::new(),
            "bot": Id::new(),
            "acting": Id::new(),
            "step": 1,
            "index": 0,
            "call": "call-0",
            "kind": "secret",
            "name": "prod-bastion",
            "label": "Bastion",
            "purpose": "Reach it",
            "replace": null,
            "expires_at": null,
            "template": "ssh",
            "schema": null,
            "defaults": null,
        }),
    };

    // A client before the structured capability reads the shape it published.
    let baseline: HashSet<String> = [VAULT_CAPABILITY.to_owned()].into_iter().collect();
    let projected = super::project_event(event.clone(), &baseline);
    for key in ["template", "schema", "defaults"] {
        assert!(
            projected.data.get(key).is_none(),
            "a baseline reader never sees {key}: {}",
            projected.data
        );
    }

    // A schema-aware client renders the form, so a built-in template answers
    // the shape it stands for.
    let capable: HashSet<String> = [
        VAULT_CAPABILITY.to_owned(),
        VAULT_STRUCTURED_CAPABILITY.to_owned(),
    ]
    .into_iter()
    .collect();
    let projected = super::project_event(event, &capable);
    assert_eq!(projected.data["template"], serde_json::json!("ssh"));
    assert_eq!(
        projected.data["schema"],
        serde_json::to_value(neha::vault::VaultSchema::ssh()).unwrap(),
        "the resolved shape answers the template"
    );
}

#[tokio::test]
async fn request_origin_follows_each_served_origin_and_falls_back_to_browser_origin() {
    use axum::http::{HeaderMap, header::HOST};

    let host_headers = |host: &str| {
        let mut headers = HeaderMap::new();
        headers.insert(HOST, host.parse().unwrap());
        headers
    };
    let open = |root: &std::path::Path,
                public_url: Option<&str>,
                external_origin: Option<&str>,
                proxy: neha_net::proxy::ProxyConfig| {
        let home = crate::home::Home::open(root).unwrap();
        let mut options = super::SpaceOptions::from_env(home).expect("test options");
        options.public_url = public_url.map(str::to_owned);
        options.external_origin = external_origin.map(str::to_owned);
        options.proxy = proxy;
        options.workers = crate::config::WorkerPlan::LocalOnly;
        options.database_plan = Some(crate::config::DatabasePlan::Sqlite);
        options.delegated = None;
        options
    };

    // A Local Space with one external HTTPS origin.
    let local_dir = tempfile::tempdir().unwrap();
    let local = crate::OpeningSpace::open(open(
        local_dir.path(),
        None,
        Some("https://remote.neha.test"),
        neha_net::proxy::ProxyConfig::local_for_test(),
    ))
    .await
    .unwrap();
    let server = local.server();
    let browser_origin = server.browser_origin();
    let browser_host = server.browser_host.clone();
    assert!(
        browser_origin.starts_with("http://"),
        "a Local Space defaults to its loopback browser origin: {browser_origin}"
    );

    assert_eq!(
        super::request_origin(server, &host_headers(&browser_host)),
        browser_origin
    );
    assert_eq!(
        super::request_origin(server, &host_headers("127.0.0.1")),
        browser_origin,
        "a bare loopback alias still addresses the browser origin"
    );
    assert_eq!(
        super::request_origin(server, &host_headers("foreign.example.com")),
        browser_origin,
        "an unserved Host falls back to the browser origin"
    );
    assert_eq!(
        super::request_origin(server, &host_headers("remote.neha.test")),
        "https://remote.neha.test",
        "the configured external HTTPS origin is the request's origin"
    );
    assert_eq!(
        super::request_origin(server, &host_headers(&browser_host)),
        browser_origin,
        "the loopback browser host keeps its own origin"
    );
    drop(local);

    // A Hosted Space whose Host names its public origin.
    let hosted_dir = tempfile::tempdir().unwrap();
    let hosted = crate::OpeningSpace::open(open(
        hosted_dir.path(),
        Some("https://hosted.example.com"),
        None,
        neha_net::proxy::ProxyConfig::standalone_for_test(),
    ))
    .await
    .unwrap();
    assert_eq!(
        super::request_origin(hosted.server(), &host_headers("hosted.example.com")),
        "https://hosted.example.com",
        "a Hosted Space addresses its public origin"
    );
    drop(hosted);
}

#[tokio::test]
async fn the_client_metadata_route_serves_a_stateless_document_on_a_public_https_origin() {
    use axum::body::Body;
    use axum::http::{Request, StatusCode, header::HOST};
    use serde_json::{Value, json};
    use tower::ServiceExt as _;

    let home = tempfile::tempdir().unwrap();
    let mut options = super::SpaceOptions::from_env(crate::home::Home::open(home.path()).unwrap())
        .expect("test options");
    options.public_url = None;
    options.external_origin = Some("https://remote.neha.test".to_owned());
    options.proxy = neha_net::proxy::ProxyConfig::local_for_test();
    options.workers = crate::config::WorkerPlan::LocalOnly;
    options.database_plan = Some(crate::config::DatabasePlan::Sqlite);
    options.delegated = None;
    let local = crate::OpeningSpace::open(options).await.unwrap();
    let browser_host = local.server().browser_host.clone();
    let app = local.server().router();
    let key = crate::oauth::issuer_key("https://auth.example");
    let request =
        |path: String, host: String| {
            let mut request = Request::builder()
                .uri(path)
                .header(HOST, host)
                .body(Body::empty())
                .unwrap();
            request.extensions_mut().insert(axum::extract::ConnectInfo(
                std::net::SocketAddr::from(([127, 0, 0, 1], 12345)),
            ));
            request
        };
    let origin = "https://remote.neha.test";

    let response = app
        .clone()
        .oneshot(request(
            format!("/.well-known/neha-oauth-client/{key}.json"),
            "remote.neha.test".to_owned(),
        ))
        .await
        .unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 4096)
        .await
        .unwrap();
    assert_eq!(
        status,
        StatusCode::OK,
        "{}",
        String::from_utf8_lossy(&bytes)
    );
    let document: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(
        document["client_id"],
        format!("{origin}/.well-known/neha-oauth-client/{key}.json")
    );
    assert_eq!(document["client_name"], "Neha");
    assert_eq!(document["client_uri"], origin);
    assert_eq!(
        document["redirect_uris"],
        json!([format!("{origin}/api/mcp/signin/{key}/callback")])
    );
    assert_eq!(
        document["grant_types"],
        json!(["authorization_code", "refresh_token"])
    );
    assert_eq!(document["response_types"], json!(["code"]));
    assert_eq!(document["token_endpoint_auth_method"], "none");

    // The loopback browser origin is HTTP, so it serves no client metadata.
    let response = app
        .clone()
        .oneshot(request(
            format!("/.well-known/neha-oauth-client/{key}.json"),
            browser_host,
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);

    // The key is a fixed public issuer key; anything else is not a document.
    for bad in [
        "not-a-key.json",
        &format!("{}.json", key.to_uppercase()),
        key.as_str(),
    ] {
        let response = app
            .clone()
            .oneshot(request(
                format!("/.well-known/neha-oauth-client/{bad}"),
                "remote.neha.test".to_owned(),
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NOT_FOUND, "{bad}");
    }
}
