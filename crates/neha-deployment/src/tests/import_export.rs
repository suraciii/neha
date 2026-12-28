//! Portable Space import through the Operator's HTTP surface.

use neha_host::store::SpaceStatus;

use super::*;

async fn local_multi_fixture() -> Fixture {
    Fixture::builder()
        .deployment(neha_space::config::DeploymentMode::Local)
        .start()
        .await
}

async fn export_space_archive(
    fixture: &Fixture,
    space_id: Id,
    name: &str,
    address: &str,
) -> Vec<u8> {
    let home = fixture._running.hosting.space_path(space_id);
    let archive_path = fixture
        ._directory
        .path()
        .join(format!("archive-{}.tar.gz", Id::new()));
    let meta = neha_space::transfer::SpaceExportMeta {
        space_id,
        name: name.to_owned(),
        address: address.to_owned(),
        schema_version: neha_record_sql::schema::SCHEMA_VERSION,
        host_schema_version: neha_host::HOST_SCHEMA_VERSION,
    };
    neha_space::transfer::export_sqlite_snapshot(
        &home.join("db").join(neha_space::SPACE_DATABASE_FILE),
        &home.join("blobs"),
        &meta,
        &archive_path,
    )
    .await
    .expect("the source Space exports");
    std::fs::read(&archive_path).expect("the archive bytes")
}

async fn post_import(
    fixture: &Fixture,
    query: &str,
    cookie: Option<&str>,
    body: &[u8],
) -> reqwest::Response {
    let mut request = fixture
        .client
        .post(format!(
            "{}/api/host/admin/spaces/import?{query}",
            fixture.base
        ))
        .header(reqwest::header::HOST, DOMAIN)
        .header(reqwest::header::ORIGIN, ORIGIN)
        .header(reqwest::header::CONTENT_TYPE, "application/gzip")
        .body(body.to_vec());
    if let Some(cookie) = cookie {
        request = request.header(reqwest::header::COOKIE, cookie);
    }
    request.send().await.expect("an import response")
}

fn listed_space_dirs(root: &std::path::Path) -> Vec<String> {
    let spaces = root.join("spaces");
    let Ok(entries) = std::fs::read_dir(spaces) else {
        return Vec::new();
    };
    let mut names: Vec<String> = entries
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

async fn sqlite_host_member_count(root: &std::path::Path) -> i64 {
    use sqlx::Connection as _;
    let options =
        sqlx::sqlite::SqliteConnectOptions::new().filename(root.join("host").join("host.db"));
    let mut connection = sqlx::SqliteConnection::connect_with(&options)
        .await
        .expect("the Host database");
    sqlx::query_scalar("SELECT COUNT(*) FROM space_members")
        .fetch_one(&mut connection)
        .await
        .expect("the Host member count")
}

/// Builds one archive from a Local multi-Space source with a Group message
/// that starts no Bot Run, and returns the archive, the Group, and the source
/// Space identity.
async fn source_archive_with_group_message(text: &str) -> (Vec<u8>, Id, Id) {
    let source = local_multi_fixture().await;
    let source_root = source.set_up().await;
    let source_space = source.create_space(&source_root, "Portable Source").await;
    let source_id: Id = serde_json::from_value(source_space["id"].clone()).unwrap();
    let source_address = source_space["address"].as_str().unwrap().to_owned();
    source
        .enter_space(&source_root, &source_id.to_string(), &source_address)
        .await;
    let server = source
        ._running
        .hosting
        .spaces
        .read()
        .await
        .get(&source_id)
        .cloned()
        .expect("the source Space runtime")
        .server
        .clone();
    let owner_local = server
        .identity
        .owner_account()
        .await
        .unwrap()
        .expect("the source Owner");
    let created = execute_test_command(
        &server,
        &owner_local,
        CommandCall::GroupCreate(neha::surface::GroupCreate {
            description: None,
            name: "Portable".to_owned(),
            users: Vec::new(),
            bots: Vec::new(),
            public: false,
        }),
    )
    .await
    .expect("a Group");
    let chat: Id = serde_json::from_value(created["group"].clone()).unwrap();
    execute_test_command(
        &server,
        &owner_local,
        CommandCall::MessageSend(neha::surface::MessageSend {
            chat,
            text: text.to_owned(),
            file: None,
            files: Vec::new(),
            cwd: None,
            cwd_writable: None,
            mentions: Vec::new(),
            all_bots: false,
            reply_to: None,
            in_flight_mode: None,
            app_context: Vec::new(),
            locale: None,
        }),
    )
    .await
    .expect("a Message");
    let history = execute_test_command(
        &server,
        &owner_local,
        CommandCall::ConversationRead {
            conversation: chat,
            from: None,
            thread: None,
            before_seq: None,
            limit: None,
            roots_only: false,
            message: None,
        },
    )
    .await
    .expect("the source history");
    assert!(history.to_string().contains(text));
    let archive =
        export_space_archive(&source, source_id, "Portable Source", &source_address).await;
    (archive, chat, source_id)
}

/// One source archive carrying both a content File blob and an installed
/// Plugin archive.
#[cfg(feature = "postgres")]
struct PortableBlobArchive {
    archive: Vec<u8>,
    file_id: Id,
    file_bytes: Vec<u8>,
    file_digest: String,
    plugin_digest: String,
}

#[cfg(feature = "postgres")]
async fn source_archive_with_blobs() -> PortableBlobArchive {
    let source = local_multi_fixture().await;
    let source_root = source.set_up().await;
    let source_space = source.create_space(&source_root, "Portable Blobs").await;
    let source_id: Id = serde_json::from_value(source_space["id"].clone()).unwrap();
    let source_address = source_space["address"].as_str().unwrap().to_owned();
    let (host, cookie) = source
        .enter_space(&source_root, &source_id.to_string(), &source_address)
        .await;
    let server = source
        ._running
        .hosting
        .spaces
        .read()
        .await
        .get(&source_id)
        .cloned()
        .expect("the source Space runtime")
        .server
        .clone();
    let owner = server
        .identity
        .owner_account()
        .await
        .unwrap()
        .expect("the source Owner");
    let created = execute_test_command(
        &server,
        &owner,
        CommandCall::BotCreate(neha::surface::BotCreate {
            description: None,
            name: "Archivist".to_owned(),
            computer: None,
            thinking: None,
            model: None,
            picture: None,
            instructions: None,
        }),
    )
    .await
    .expect("a Bot");
    let chat: Id = serde_json::from_value(created["chat"]["id"].clone()).unwrap();
    let file_bytes = b"portable content bytes".to_vec();
    let uploaded = source
        .client
        .post(format!("{}/api/chats/{chat}/files", source.base))
        .query(&[("name", "portable.txt"), ("media_type", "text/plain")])
        .header(reqwest::header::HOST, &host)
        .header(reqwest::header::COOKIE, &cookie)
        .header(reqwest::header::CONTENT_TYPE, "text/plain")
        .body(file_bytes.clone())
        .send()
        .await
        .expect("the upload response");
    assert_eq!(uploaded.status(), StatusCode::OK);
    let uploaded: Value = uploaded.json().await.expect("the uploaded File");
    let file_id: Id = serde_json::from_value(uploaded["id"].clone()).expect("a File id");
    let file_digest = neha::blob::digest(&file_bytes);

    let official = neha_space::builtin_plugins::OFFICIAL.to_owned();
    let preview = execute_test_command(
        &server,
        &owner,
        CommandCall::PluginPreviewIndex {
            index: official.clone(),
            name: "coding".to_owned(),
        },
    )
    .await
    .expect("the built-in Plugin preview");
    let plugin_digest = preview["digest"]
        .as_str()
        .expect("a Plugin digest")
        .to_owned();
    execute_test_command(
        &server,
        &owner,
        CommandCall::PluginInstallIndex {
            index: official,
            name: "coding".to_owned(),
            expected_digest: plugin_digest.clone(),
            expected_source: preview["source"]
                .as_str()
                .expect("a Plugin source")
                .to_owned(),
            expected_installed_digest: None,
        },
    )
    .await
    .expect("the built-in Plugin install");

    let archive = export_space_archive(&source, source_id, "Portable Blobs", &source_address).await;
    PortableBlobArchive {
        archive,
        file_id,
        file_bytes,
        file_digest,
        plugin_digest,
    }
}

#[test]
fn export_host_schema_version_matches_host_schema() {
    assert_eq!(
        neha_space::SPACE_EXPORT_HOST_SCHEMA_VERSION,
        neha_host::HOST_SCHEMA_VERSION
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn sqlite_local_import_activates_and_opens_a_fresh_space() {
    let (archive, chat, source_id) = source_archive_with_group_message("portable hello").await;

    let target = local_multi_fixture().await;
    let target_root = target.set_up().await;
    let (operator, _) = target
        .root_account(&target_root)
        .await
        .expect("the Operator");
    let response = post_import(
        &target,
        &format!("owner={}&name=Imported&address=imported", operator.id),
        Some(&target_root),
        &archive,
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let imported: Value = response.json().await.expect("the imported Space");
    let new_id: Id = serde_json::from_value(imported["space_id"].clone()).unwrap();
    assert_ne!(new_id, source_id);
    assert_eq!(imported["address"], "imported");
    assert_eq!(imported["name"], "Imported");

    let hosting = &target._running.hosting;
    let row = hosting
        .cp
        .store()
        .space(new_id)
        .await
        .unwrap()
        .expect("the imported Space row");
    assert_eq!(row.status, SpaceStatus::Active);
    assert_eq!(row.owner_account_id, operator.id);
    assert_eq!(row.address, "imported");
    assert_eq!(row.name, "Imported");
    let members = hosting.cp.store().space_members(new_id).await.unwrap();
    assert_eq!(members.len(), 1);
    assert_eq!(members[0].account_id, operator.id);
    assert_eq!(members[0].role, "owner");
    assert_eq!(
        members[0].subject.as_deref(),
        Some(hosting.cp.subject(new_id, operator.id).as_str())
    );
    assert!(
        hosting
            .cp
            .store()
            .spaces_by_status(SpaceStatus::Creating)
            .await
            .unwrap()
            .is_empty()
    );

    let runtime = hosting
        .spaces
        .read()
        .await
        .get(&new_id)
        .cloned()
        .expect("the imported Space opened immediately");
    let imported_owner = runtime
        .server
        .identity
        .owner_account()
        .await
        .unwrap()
        .expect("the imported Owner");
    assert_eq!(imported_owner.display_name, operator.display_name);
    let history = execute_test_command(
        &runtime.server,
        &imported_owner,
        CommandCall::ConversationRead {
            conversation: chat,
            from: None,
            thread: None,
            before_seq: None,
            limit: None,
            roots_only: false,
            message: None,
        },
    )
    .await
    .expect("the imported history");
    assert!(history.to_string().contains("portable hello"), "{history}");

    let (host, cookie) = target
        .enter_space(&target_root, &new_id.to_string(), "imported")
        .await;
    let me = target.get("/api/me", &host, Some(&cookie)).await;
    assert_eq!(me.status(), StatusCode::OK);

    let defaulted = post_import(
        &target,
        &format!("owner={}", operator.id),
        Some(&target_root),
        &archive,
    )
    .await;
    assert_eq!(defaulted.status(), StatusCode::OK);
    let defaulted: Value = defaulted.json().await.expect("the defaulted Space");
    assert_eq!(defaulted["name"], "Imported Space");
    let default_address = defaulted["address"].as_str().expect("an address");
    assert!(!default_address.is_empty());
    assert_ne!(default_address, "imported");
    assert_ne!(defaulted["space_id"], serde_json::json!(new_id));
}

#[tokio::test(flavor = "multi_thread")]
async fn import_refuses_invalid_requests_and_leaves_no_residue() {
    let fixture = local_multi_fixture().await;
    let root = fixture.set_up().await;
    let (operator, _) = fixture.root_account(&root).await.expect("the Operator");
    let hosting = &fixture._running.hosting;
    let original = fixture.create_space(&root, "Original").await;
    let original_id: Id = serde_json::from_value(original["id"].clone()).unwrap();
    let original_address = original["address"].as_str().unwrap().to_owned();
    let count_before = hosting.cp.store().all_space_rows().await.unwrap().len();
    let members_before = sqlite_host_member_count(fixture._directory.path()).await;
    let dirs_before = listed_space_dirs(fixture._directory.path());

    let anonymous = post_import(
        &fixture,
        &format!("owner={}", operator.id),
        None,
        b"archive",
    )
    .await;
    assert_eq!(anonymous.status(), StatusCode::UNAUTHORIZED);

    let (_member, member_cookie) = fixture.account_cookie("member@example.com", 1).await;
    let non_operator = post_import(
        &fixture,
        &format!("owner={}", operator.id),
        Some(&member_cookie),
        b"archive",
    )
    .await;
    assert_eq!(non_operator.status(), StatusCode::FORBIDDEN);

    let missing_owner = post_import(&fixture, "name=Broken", Some(&root), b"archive").await;
    assert_eq!(missing_owner.status(), StatusCode::BAD_REQUEST);
    let unknown_owner = post_import(
        &fixture,
        &format!("owner={}", Id::new()),
        Some(&root),
        b"archive",
    )
    .await;
    assert_eq!(unknown_owner.status(), StatusCode::NOT_FOUND);
    let disabled = hosting
        .cp
        .store()
        .create_account(
            "disabled@example.com",
            "Disabled",
            "unused-password-hash",
            false,
            1,
        )
        .await
        .unwrap();
    hosting
        .cp
        .store()
        .set_account_status(disabled.id, "disabled")
        .await
        .unwrap();
    let inactive_owner = post_import(
        &fixture,
        &format!("owner={}&name=Inactive&address=inactive", disabled.id),
        Some(&root),
        b"archive",
    )
    .await;
    assert_eq!(inactive_owner.status(), StatusCode::BAD_REQUEST);
    let cross_site = fixture
        .client
        .post(format!(
            "{}/api/host/admin/spaces/import?owner={}",
            fixture.base, operator.id
        ))
        .header(reqwest::header::HOST, DOMAIN)
        .header(reqwest::header::ORIGIN, "https://evil.test")
        .header(reqwest::header::COOKIE, &root)
        .header(reqwest::header::CONTENT_TYPE, "application/gzip")
        .body(b"archive".to_vec())
        .send()
        .await
        .unwrap();
    assert_eq!(cross_site.status(), StatusCode::FORBIDDEN);
    let bad_address = post_import(
        &fixture,
        &format!("owner={}&address=BAD%20ADDRESS", operator.id),
        Some(&root),
        b"archive",
    )
    .await;
    assert_eq!(bad_address.status(), StatusCode::BAD_REQUEST);

    let malformed = post_import(
        &fixture,
        &format!("owner={}&name=Broken&address=broken", operator.id),
        Some(&root),
        b"this is not a gzip tar archive",
    )
    .await;
    assert_eq!(malformed.status(), StatusCode::BAD_REQUEST);
    let body: Value = malformed.json().await.unwrap();
    assert_eq!(body["code"], "invalid_argument");
    assert!(
        hosting
            .cp
            .store()
            .space_by_address("broken")
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(
        hosting.cp.store().all_space_rows().await.unwrap().len(),
        count_before
    );
    assert_eq!(
        sqlite_host_member_count(fixture._directory.path()).await,
        members_before
    );
    assert!(
        hosting
            .cp
            .store()
            .spaces_by_status(SpaceStatus::Creating)
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(listed_space_dirs(fixture._directory.path()), dirs_before);

    let taken = fixture
        .create_space_with_address(&root, "Taken", "taken")
        .await;
    assert_eq!(taken.status(), StatusCode::OK);
    let taken = taken.json::<Value>().await.unwrap();
    let taken_id: Id = serde_json::from_value(taken["space"]["id"].clone()).unwrap();
    let archive = export_space_archive(&fixture, original_id, "Original", &original_address).await;
    let count_with_taken = hosting.cp.store().all_space_rows().await.unwrap().len();
    let members_with_taken = sqlite_host_member_count(fixture._directory.path()).await;
    let dirs_with_taken = listed_space_dirs(fixture._directory.path());
    let conflict = post_import(
        &fixture,
        &format!("owner={}&name=Other&address=taken", operator.id),
        Some(&root),
        &archive,
    )
    .await;
    assert_eq!(conflict.status(), StatusCode::CONFLICT);
    let body: Value = conflict.json().await.unwrap();
    assert_eq!(body["code"], "address_taken");
    assert_eq!(
        hosting.cp.store().all_space_rows().await.unwrap().len(),
        count_with_taken
    );
    assert_eq!(
        sqlite_host_member_count(fixture._directory.path()).await,
        members_with_taken
    );
    assert_eq!(
        hosting
            .cp
            .store()
            .space_by_address("taken")
            .await
            .unwrap()
            .unwrap()
            .id,
        taken_id
    );
    assert_eq!(
        listed_space_dirs(fixture._directory.path()),
        dirs_with_taken
    );

    let listed = fixture.get("/api/host/spaces", DOMAIN, Some(&root)).await;
    assert_eq!(listed.status(), StatusCode::OK);
    let (host, cookie) = fixture
        .enter_space(&root, &original_id.to_string(), &original_address)
        .await;
    let me = fixture.get("/api/me", &host, Some(&cookie)).await;
    assert_eq!(me.status(), StatusCode::OK);
}

#[tokio::test]
async fn single_origin_local_refuses_space_import() {
    let fixture = super::single_origin::SingleFixture::start(
        neha_space::config::DeploymentMode::Local,
        false,
    )
    .await;
    let operator = fixture
        ._running
        .hosting
        .cp
        .store()
        .create_account(
            "operator@example.com",
            "Operator",
            "unused-password-hash",
            true,
            1,
        )
        .await
        .expect("an Operator");
    let token = fixture
        ._running
        .hosting
        .cp
        .issue_host_session(operator.id, "browser", "")
        .await
        .expect("a Host Session");
    let response = fixture
        .client
        .post(format!(
            "{}/api/host/admin/spaces/import?owner={}&name=Imported&address=imported",
            fixture.base, operator.id
        ))
        .header(reqwest::header::HOST, &fixture.authority)
        .header(reqwest::header::ORIGIN, &fixture.origin)
        .header(reqwest::header::AUTHORIZATION, format!("Bearer {token}"))
        .header(reqwest::header::CONTENT_TYPE, "application/gzip")
        .body(Vec::new())
        .send()
        .await
        .expect("an import response");
    assert_eq!(response.status(), StatusCode::CONFLICT);
    let body: Value = response.json().await.unwrap();
    assert_eq!(body["code"], "conflict");
    assert!(
        body["message"]
            .as_str()
            .unwrap()
            .contains("single-Space deployment")
    );
    assert!(
        fixture
            ._running
            .hosting
            .cp
            .store()
            .all_space_rows()
            .await
            .unwrap()
            .is_empty()
    );
}

#[cfg(feature = "postgres")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn postgres_import_activates_an_imported_space_and_cleans_failed_imports() {
    let Some(database_url) = neha_record_sql::postgres::test_database_url() else {
        eprintln!("skipping PostgreSQL Space import: NEHA_TEST_DATABASE_URL is not set");
        return;
    };
    let (pool, schema) = crate::postgres::test_pool(&database_url).await.unwrap();
    let control = neha_record_sql::postgres::control_pool_from(&pool)
        .await
        .unwrap();

    let (archive, chat, _) = source_archive_with_group_message("pg portable hello").await;

    let directory = tempfile::tempdir().unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let running = Hosting::start_postgres_for_test(
        Config {
            root: directory.path().to_path_buf(),
            storage: Storage::Local,
            domain: DOMAIN.to_owned(),
            origin: ORIGIN.to_owned(),
            external_origin: None,
            ui: None,
            multi_space: true,
            worker_config: None,
            mailer: None,
        },
        listener,
        neha_host::Role::All,
        (*pool).clone(),
        control.clone(),
        [1; 32],
        "import-test-secret",
        "127.0.0.1/32",
    )
    .await
    .expect("PG Hosting starts");
    let token = std::fs::read_to_string(directory.path().join("host/operator-token"))
        .expect("the Operator token file");
    let (operator, _) = running
        .hosting
        .cp
        .setup_operator(
            token.trim(),
            Some("owner@example.com"),
            None,
            "Owner",
            "correct horse battery",
        )
        .await
        .expect("the Operator");
    let session_token = running
        .hosting
        .cp
        .issue_host_session(operator.id, "browser", "")
        .await
        .expect("a Host Session");
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .tls_certs_only(std::iter::empty())
        .build()
        .unwrap();
    let response = client
        .post(format!(
            "{base}/api/host/admin/spaces/import?owner={}&name=PG%20Imported&address=pg-imported",
            operator.id
        ))
        .header(reqwest::header::HOST, DOMAIN)
        .header(reqwest::header::ORIGIN, ORIGIN)
        .header(
            reqwest::header::AUTHORIZATION,
            format!("Bearer {session_token}"),
        )
        .header(reqwest::header::CONTENT_TYPE, "application/gzip")
        .body(archive.clone())
        .send()
        .await
        .expect("an import response");
    assert_eq!(response.status(), StatusCode::OK);
    let imported: Value = response.json().await.expect("the imported Space");
    let new_id: Id = serde_json::from_value(imported["space_id"].clone()).unwrap();
    assert_eq!(imported["address"], "pg-imported");
    assert_eq!(imported["name"], "PG Imported");

    let hosting = &running.hosting;
    let row = hosting
        .cp
        .store()
        .space(new_id)
        .await
        .unwrap()
        .expect("the imported Space row");
    assert_eq!(row.status, SpaceStatus::Active);
    assert_eq!(row.owner_account_id, operator.id);
    let members = hosting.cp.store().space_members(new_id).await.unwrap();
    assert_eq!(members.len(), 1);
    assert_eq!(members[0].account_id, operator.id);
    assert_eq!(members[0].role, "owner");
    assert_eq!(
        members[0].subject.as_deref(),
        Some(hosting.cp.subject(new_id, operator.id).as_str())
    );
    assert!(
        hosting
            .cp
            .store()
            .spaces_by_status(SpaceStatus::Creating)
            .await
            .unwrap()
            .is_empty()
    );
    let runtime = hosting
        .spaces
        .read()
        .await
        .get(&new_id)
        .cloned()
        .expect("the PG Space opened");
    let imported_owner = runtime
        .server
        .identity
        .owner_account()
        .await
        .unwrap()
        .expect("the imported Owner");
    let history = execute_test_command(
        &runtime.server,
        &imported_owner,
        CommandCall::ConversationRead {
            conversation: chat,
            from: None,
            thread: None,
            before_seq: None,
            limit: None,
            roots_only: false,
            message: None,
        },
    )
    .await
    .expect("the imported history");
    assert!(
        history.to_string().contains("pg portable hello"),
        "{history}"
    );

    let exported = client
        .get(format!("{base}/api/space/export"))
        .header(reqwest::header::HOST, "pg-imported.neha.test")
        .header(
            reqwest::header::AUTHORIZATION,
            format!("Bearer {session_token}"),
        )
        .send()
        .await
        .expect("a Space export response");
    assert_eq!(exported.status(), StatusCode::OK);
    assert_eq!(exported.headers()["content-type"], "application/gzip");
    assert_eq!(exported.headers()["cache-control"], "no-store");
    let archive = exported.bytes().await.unwrap();
    assert!(archive.starts_with(&[0x1f, 0x8b]), "gzip magic");

    let count_before = hosting.cp.store().all_space_rows().await.unwrap().len();
    let members_before: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM space_members")
        .fetch_one(&*pool)
        .await
        .unwrap();
    let dirs_before = listed_space_dirs(directory.path());
    let malformed = client
        .post(format!(
            "{base}/api/host/admin/spaces/import?owner={}&name=Broken&address=broken",
            operator.id
        ))
        .header(reqwest::header::HOST, DOMAIN)
        .header(reqwest::header::ORIGIN, ORIGIN)
        .header(
            reqwest::header::AUTHORIZATION,
            format!("Bearer {session_token}"),
        )
        .header(reqwest::header::CONTENT_TYPE, "application/gzip")
        .body(b"not a portable Space archive".to_vec())
        .send()
        .await
        .expect("a malformed import response");
    assert_eq!(malformed.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        hosting.cp.store().all_space_rows().await.unwrap().len(),
        count_before
    );
    let members_after: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM space_members")
        .fetch_one(&*pool)
        .await
        .unwrap();
    assert_eq!(members_after, members_before);
    assert!(
        hosting
            .cp
            .store()
            .space_by_address("broken")
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(listed_space_dirs(directory.path()), dirs_before);

    running.shutdown().await;
    drop(control);
    drop(pool);
    neha_record_sql::postgres::drop_test_schema(&database_url, &schema)
        .await
        .unwrap();
}

#[cfg(feature = "postgres")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn postgres_cluster_stateless_host_import_activates_for_a_space_pod() {
    let Some(database_url) = neha_record_sql::postgres::test_database_url() else {
        eprintln!("skipping PostgreSQL Cluster import: NEHA_TEST_DATABASE_URL is not set");
        return;
    };
    let (pool, schema) = crate::postgres::test_pool(&database_url).await.unwrap();
    let control = neha_record_sql::postgres::control_pool_from(&pool)
        .await
        .unwrap();
    let (archive, chat, _) = source_archive_with_group_message("cluster portable hello").await;
    let config = |root: &std::path::Path| Config {
        root: root.to_path_buf(),
        storage: Storage::Local,
        domain: DOMAIN.to_owned(),
        origin: ORIGIN.to_owned(),
        external_origin: None,
        ui: None,
        multi_space: true,
        worker_config: None,
        mailer: None,
    };
    let host_directory = tempfile::tempdir().unwrap();
    let host_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", host_listener.local_addr().unwrap());
    let host = Hosting::start_postgres_for_test(
        config(host_directory.path()),
        host_listener,
        neha_host::Role::Host,
        (*pool).clone(),
        control.clone(),
        [1; 32],
        "cluster-import-secret",
        "127.0.0.1/32",
    )
    .await
    .expect("the stateless Host starts");
    let space_directory = tempfile::tempdir().unwrap();
    let space_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let space_base = format!("http://{}", space_listener.local_addr().unwrap());
    let space = Hosting::start_postgres_for_test(
        config(space_directory.path()),
        space_listener,
        neha_host::Role::Space,
        (*pool).clone(),
        control.clone(),
        [1; 32],
        "cluster-import-secret",
        "127.0.0.1/32",
    )
    .await
    .expect("the Space Pod starts");
    let token = std::fs::read_to_string(host_directory.path().join("host/operator-token"))
        .expect("the Operator token file");
    let (operator, _) = host
        .hosting
        .cp
        .setup_operator(
            token.trim(),
            Some("owner@example.com"),
            None,
            "Owner",
            "correct horse battery",
        )
        .await
        .expect("the Operator");
    let session_token = host
        .hosting
        .cp
        .issue_host_session(operator.id, "browser", "")
        .await
        .expect("a Host Session");
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .tls_certs_only(std::iter::empty())
        .build()
        .unwrap();
    let response = client
        .post(format!(
            "{base}/api/host/admin/spaces/import?owner={}&name=Cluster%20Imported&address=cluster-imported",
            operator.id
        ))
        .header(reqwest::header::HOST, DOMAIN)
        .header(reqwest::header::ORIGIN, ORIGIN)
        .header(
            reqwest::header::AUTHORIZATION,
            format!("Bearer {session_token}"),
        )
        .header(reqwest::header::CONTENT_TYPE, "application/gzip")
        .body(archive)
        .send()
        .await
        .expect("an import response");
    assert_eq!(response.status(), StatusCode::OK);
    let imported: Value = response.json().await.expect("the imported Space");
    let new_id: Id = serde_json::from_value(imported["space_id"].clone()).unwrap();
    assert_eq!(imported["address"], "cluster-imported");
    let row = host
        .hosting
        .cp
        .store()
        .space(new_id)
        .await
        .unwrap()
        .expect("the imported Space row");
    assert_eq!(row.status, SpaceStatus::Active);
    assert_eq!(row.owner_account_id, operator.id);
    let members = host.hosting.cp.store().space_members(new_id).await.unwrap();
    assert_eq!(members.len(), 1);
    assert_eq!(members[0].account_id, operator.id);
    assert_eq!(members[0].role, "owner");
    assert_eq!(
        members[0].subject.as_deref(),
        Some(host.hosting.cp.subject(new_id, operator.id).as_str())
    );
    assert!(
        host.hosting
            .cp
            .store()
            .space_membership_exists(new_id, operator.id)
            .await
            .unwrap()
    );
    assert!(host.hosting.spaces.read().await.is_empty());

    let entered = client
        .post(format!("{base}/api/host/spaces/{new_id}/enter"))
        .header(reqwest::header::HOST, DOMAIN)
        .header(reqwest::header::ORIGIN, ORIGIN)
        .header(
            reqwest::header::AUTHORIZATION,
            format!("Bearer {session_token}"),
        )
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .body("{}")
        .send()
        .await
        .expect("an enter response");
    assert_eq!(entered.status(), StatusCode::OK);
    let entered: Value = entered.json().await.expect("the enter handoff");
    let handoff = reqwest::Url::parse(entered["url"].as_str().expect("a handoff URL"))
        .expect("a handoff URL");
    assert_eq!(handoff.host_str(), Some("cluster-imported.neha.test"));
    let code = handoff
        .query_pairs()
        .find(|(name, _)| name == "code")
        .map(|(_, value)| value.into_owned())
        .expect("a handoff code");
    let auth = client
        .get(format!("{space_base}/__auth?code={code}"))
        .header(reqwest::header::HOST, "cluster-imported.neha.test")
        .header(reqwest::header::REFERER, "https://neha.test/")
        .send()
        .await
        .expect("the Space handoff response");
    assert!(
        auth.status().is_redirection(),
        "the Space handoff failed: {}",
        auth.status()
    );
    assert!(
        auth.headers()
            .get(reqwest::header::LOCATION)
            .and_then(|value| value.to_str().ok())
            .is_some_and(|location| location.contains("auth=ok")),
        "the Space handoff did not authenticate: {:?}",
        auth.headers()
    );
    let cookie = auth
        .headers()
        .get_all(reqwest::header::SET_COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .find_map(|cookie| {
            let (name, value) = cookie.split_once('=')?;
            name.starts_with("__Host-neha_space_")
                .then(|| format!("{name}={}", value.split(';').next().unwrap_or("")))
        })
        .expect("a Space session cookie");
    let me = client
        .get(format!("{space_base}/api/me"))
        .header(reqwest::header::HOST, "cluster-imported.neha.test")
        .header(reqwest::header::COOKIE, cookie)
        .send()
        .await
        .expect("the Space /api/me response");
    assert_eq!(me.status(), StatusCode::OK);

    let runtime = space
        .hosting
        .open_runtime("cluster-imported")
        .await
        .expect("the Space Pod opens the imported Space");
    let imported_owner = runtime
        .server
        .identity
        .owner_account()
        .await
        .unwrap()
        .expect("the imported Owner");
    let history = execute_test_command(
        &runtime.server,
        &imported_owner,
        CommandCall::ConversationRead {
            conversation: chat,
            from: None,
            thread: None,
            before_seq: None,
            limit: None,
            roots_only: false,
            message: None,
        },
    )
    .await
    .expect("the imported history");
    assert!(
        history.to_string().contains("cluster portable hello"),
        "{history}"
    );

    let rows_before = host
        .hosting
        .cp
        .store()
        .all_space_rows()
        .await
        .unwrap()
        .len();
    let members_before: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM space_members")
        .fetch_one(&*pool)
        .await
        .unwrap();
    let dirs_before = listed_space_dirs(host_directory.path());
    let malformed = client
        .post(format!(
            "{base}/api/host/admin/spaces/import?owner={}&name=Broken&address=broken",
            operator.id
        ))
        .header(reqwest::header::HOST, DOMAIN)
        .header(reqwest::header::ORIGIN, ORIGIN)
        .header(
            reqwest::header::AUTHORIZATION,
            format!("Bearer {session_token}"),
        )
        .header(reqwest::header::CONTENT_TYPE, "application/gzip")
        .body(b"not a portable Space archive".to_vec())
        .send()
        .await
        .expect("a malformed import response");
    assert_eq!(malformed.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        host.hosting
            .cp
            .store()
            .all_space_rows()
            .await
            .unwrap()
            .len(),
        rows_before
    );
    assert!(
        host.hosting
            .cp
            .store()
            .space_by_address("broken")
            .await
            .unwrap()
            .is_none()
    );
    let members_after: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM space_members")
        .fetch_one(&*pool)
        .await
        .unwrap();
    assert_eq!(members_after, members_before);
    assert_eq!(listed_space_dirs(host_directory.path()), dirs_before);

    host.shutdown().await;
    space.shutdown().await;
    drop(control);
    drop(pool);
    neha_record_sql::postgres::drop_test_schema(&database_url, &schema)
        .await
        .unwrap();
}

#[cfg(feature = "postgres")]
async fn pg_space_row_total(admin: &sqlx::PgPool) -> i64 {
    sqlx::query_scalar(
        "SELECT (SELECT COUNT(*) FROM space_cursors) + (SELECT COUNT(*) FROM space_users) \
         + (SELECT COUNT(*) FROM space_settings) + (SELECT COUNT(*) FROM messages) \
         + (SELECT COUNT(*) FROM files) + (SELECT COUNT(*) FROM plugins) \
         + (SELECT COUNT(*) FROM accounts) + (SELECT COUNT(*) FROM bots)",
    )
    .fetch_one(admin)
    .await
    .expect("the PostgreSQL Space row total")
}

#[cfg(feature = "postgres")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn postgres_s3_import_export_round_trip_and_blob_cleanup() {
    let Some(database_url) = neha_record_sql::postgres::test_database_url() else {
        eprintln!("skipping PostgreSQL S3 Space import: NEHA_TEST_DATABASE_URL is not set");
        return;
    };
    let Some(s3) = neha_blob::blobs::test_s3::storage() else {
        eprintln!("skipping PostgreSQL S3 Space import: NEHA_TEST_S3 is not set");
        return;
    };
    let (pool, schema) = crate::postgres::test_pool(&database_url).await.unwrap();
    let admin = crate::postgres::test_admin_pool(&database_url, &schema)
        .await
        .unwrap();
    let control = neha_record_sql::postgres::control_pool_from(&pool)
        .await
        .unwrap();
    let source = source_archive_with_blobs().await;
    assert_eq!(
        neha_blob::blobs::test_s3::objects(&s3).await,
        Vec::new(),
        "the test S3 prefix starts empty"
    );

    let directory = tempfile::tempdir().unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let running = Hosting::start_postgres_for_test(
        Config {
            root: directory.path().to_path_buf(),
            storage: Storage::S3(s3.clone()),
            domain: DOMAIN.to_owned(),
            origin: ORIGIN.to_owned(),
            external_origin: None,
            ui: None,
            multi_space: true,
            worker_config: None,
            mailer: None,
        },
        listener,
        neha_host::Role::All,
        (*pool).clone(),
        control.clone(),
        [1; 32],
        "s3-import-test-secret",
        "127.0.0.1/32",
    )
    .await
    .expect("the PG+S3 Hosting starts");
    let token = std::fs::read_to_string(directory.path().join("host/operator-token"))
        .expect("the Operator token file");
    let (operator, _) = running
        .hosting
        .cp
        .setup_operator(
            token.trim(),
            Some("owner@example.com"),
            None,
            "Owner",
            "correct horse battery",
        )
        .await
        .expect("the Operator");
    let session_token = running
        .hosting
        .cp
        .issue_host_session(operator.id, "browser", "")
        .await
        .expect("a Host Session");
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .tls_certs_only(std::iter::empty())
        .build()
        .unwrap();
    let import_url = |name: &str, address: &str| {
        format!(
            "{base}/api/host/admin/spaces/import?owner={}&name={name}&address={address}",
            operator.id
        )
    };
    let response = client
        .post(import_url("S3%20Imported", "s3-imported"))
        .header(reqwest::header::HOST, DOMAIN)
        .header(reqwest::header::ORIGIN, ORIGIN)
        .header(
            reqwest::header::AUTHORIZATION,
            format!("Bearer {session_token}"),
        )
        .header(reqwest::header::CONTENT_TYPE, "application/gzip")
        .body(source.archive.clone())
        .send()
        .await
        .expect("an import response");
    assert_eq!(response.status(), StatusCode::OK);
    let imported: Value = response.json().await.expect("the imported Space");
    let new_id: Id = serde_json::from_value(imported["space_id"].clone()).unwrap();
    assert_eq!(imported["address"], "s3-imported");
    assert_eq!(imported["name"], "S3 Imported");
    let hosting = &running.hosting;
    let row = hosting
        .cp
        .store()
        .space(new_id)
        .await
        .unwrap()
        .expect("the imported Space row");
    assert_eq!(row.status, SpaceStatus::Active);
    assert_eq!(row.owner_account_id, operator.id);
    assert!(
        hosting
            .cp
            .store()
            .space_membership_exists(new_id, operator.id)
            .await
            .unwrap()
    );
    let runtime = hosting
        .spaces
        .read()
        .await
        .get(&new_id)
        .cloned()
        .expect("the PG+S3 Space opens");
    let imported_owner = runtime
        .server
        .identity
        .owner_account()
        .await
        .unwrap()
        .expect("the imported Owner");
    let plugins = execute_test_command(&runtime.server, &imported_owner, CommandCall::PluginList)
        .await
        .expect("the imported Plugin list");
    assert_eq!(plugins[0]["digest"], source.plugin_digest);

    let content_path = format!(
        "spaces/{new_id}/{}/{}",
        &source.file_digest[..2],
        source.file_digest
    );
    let plugin_path = format!("spaces/{new_id}/plugins/{}.tar.gz", source.plugin_digest);
    let objects = neha_blob::blobs::test_s3::objects(&s3).await;
    assert!(
        objects.iter().any(|(path, size)| {
            path == &content_path && *size == source.file_bytes.len() as u64
        }),
        "missing content object {content_path}: {objects:?}"
    );
    assert!(
        objects.iter().any(|(path, _)| path == &plugin_path),
        "missing plugin object {plugin_path}: {objects:?}"
    );

    let entered = client
        .post(format!("{base}/api/host/spaces/{new_id}/enter"))
        .header(reqwest::header::HOST, DOMAIN)
        .header(reqwest::header::ORIGIN, ORIGIN)
        .header(
            reqwest::header::AUTHORIZATION,
            format!("Bearer {session_token}"),
        )
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .body("{}")
        .send()
        .await
        .expect("an enter response");
    assert_eq!(entered.status(), StatusCode::OK);
    let entered: Value = entered.json().await.expect("the enter handoff");
    let handoff =
        reqwest::Url::parse(entered["url"].as_str().expect("a handoff URL")).expect("a URL");
    assert_eq!(handoff.host_str(), Some("s3-imported.neha.test"));
    let code = handoff
        .query_pairs()
        .find(|(name, _)| name == "code")
        .map(|(_, value)| value.into_owned())
        .expect("a handoff code");
    let auth = client
        .get(format!("{base}/__auth?code={code}"))
        .header(reqwest::header::HOST, "s3-imported.neha.test")
        .header(reqwest::header::REFERER, "https://neha.test/")
        .send()
        .await
        .expect("the Space handoff response");
    assert!(auth.status().is_redirection());
    let cookie = auth
        .headers()
        .get_all(reqwest::header::SET_COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .find_map(|cookie| {
            let (name, value) = cookie.split_once('=')?;
            name.starts_with("__Host-neha_space_")
                .then(|| format!("{name}={}", value.split(';').next().unwrap_or("")))
        })
        .expect("a Space session cookie");
    let downloaded = client
        .get(format!("{base}/api/files/{}", source.file_id))
        .header(reqwest::header::HOST, "s3-imported.neha.test")
        .header(reqwest::header::COOKIE, &cookie)
        .send()
        .await
        .expect("the imported File download");
    assert_eq!(downloaded.status(), StatusCode::OK);
    assert_eq!(
        downloaded.bytes().await.unwrap().as_ref(),
        source.file_bytes.as_slice()
    );

    let exported = client
        .get(format!("{base}/api/space/export"))
        .header(reqwest::header::HOST, "s3-imported.neha.test")
        .header(
            reqwest::header::AUTHORIZATION,
            format!("Bearer {session_token}"),
        )
        .send()
        .await
        .expect("a PG+S3 Space export response");
    assert_eq!(exported.status(), StatusCode::OK);
    assert_eq!(exported.headers()["content-type"], "application/gzip");
    assert_eq!(exported.headers()["cache-control"], "no-store");
    let exported = exported.bytes().await.unwrap();
    assert!(exported.starts_with(&[0x1f, 0x8b]), "gzip magic");
    let roundtrip = client
        .post(import_url("S3%20Roundtrip", "s3-roundtrip"))
        .header(reqwest::header::HOST, DOMAIN)
        .header(reqwest::header::ORIGIN, ORIGIN)
        .header(
            reqwest::header::AUTHORIZATION,
            format!("Bearer {session_token}"),
        )
        .header(reqwest::header::CONTENT_TYPE, "application/gzip")
        .body(exported.to_vec())
        .send()
        .await
        .expect("the round-trip import response");
    assert_eq!(roundtrip.status(), StatusCode::OK);
    let roundtrip: Value = roundtrip.json().await.expect("the round-trip Space");
    let second_id: Id = serde_json::from_value(roundtrip["space_id"].clone()).unwrap();
    assert_ne!(second_id, new_id);
    assert_eq!(roundtrip["address"], "s3-roundtrip");
    assert!(
        hosting
            .cp
            .store()
            .space_membership_exists(second_id, operator.id)
            .await
            .unwrap()
    );
    let objects = neha_blob::blobs::test_s3::objects(&s3).await;
    assert!(
        objects.iter().any(|(path, size)| {
            path == &format!(
                "spaces/{second_id}/{}/{}",
                &source.file_digest[..2],
                source.file_digest
            ) && *size == source.file_bytes.len() as u64
        }),
        "missing round-trip content object: {objects:?}"
    );
    assert!(
        objects.iter().any(|(path, _)| {
            path == &format!("spaces/{second_id}/plugins/{}.tar.gz", source.plugin_digest)
        }),
        "missing round-trip plugin object: {objects:?}"
    );

    let objects_before = neha_blob::blobs::test_s3::objects(&s3).await;
    let rows_before = hosting.cp.store().all_space_rows().await.unwrap().len();
    let members_before: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM space_members")
        .fetch_one(&*pool)
        .await
        .unwrap();
    let pg_rows_before = pg_space_row_total(&admin).await;
    let dirs_before = listed_space_dirs(directory.path());
    let mut truncated = source.archive.clone();
    truncated.truncate(truncated.len().saturating_sub(32));
    let failed = client
        .post(import_url("Broken%20S3", "broken-s3"))
        .header(reqwest::header::HOST, DOMAIN)
        .header(reqwest::header::ORIGIN, ORIGIN)
        .header(
            reqwest::header::AUTHORIZATION,
            format!("Bearer {session_token}"),
        )
        .header(reqwest::header::CONTENT_TYPE, "application/gzip")
        .body(truncated)
        .send()
        .await
        .expect("the truncated import response");
    assert!(
        failed.status() == StatusCode::BAD_REQUEST
            || failed.status() == StatusCode::INTERNAL_SERVER_ERROR,
        "truncated archive status {}",
        failed.status()
    );
    assert_eq!(
        hosting.cp.store().all_space_rows().await.unwrap().len(),
        rows_before
    );
    assert!(
        hosting
            .cp
            .store()
            .space_by_address("broken-s3")
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        hosting
            .cp
            .store()
            .spaces_by_status(SpaceStatus::Creating)
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM space_members")
            .fetch_one(&*pool)
            .await
            .unwrap(),
        members_before
    );
    assert_eq!(pg_space_row_total(&admin).await, pg_rows_before);
    assert_eq!(
        neha_blob::blobs::test_s3::objects(&s3).await,
        objects_before,
        "a failed import leaves no S3 objects for its new Space prefix"
    );
    assert_eq!(listed_space_dirs(directory.path()), dirs_before);

    running.shutdown().await;
    drop(control);
    drop(pool);
    admin.close().await;
    neha_record_sql::postgres::drop_test_schema(&database_url, &schema)
        .await
        .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn import_cancellation_cleans_up_reserved_space_and_directory() {
    let fixture = local_multi_fixture().await;
    let root = fixture.set_up().await;
    let (operator, _) = fixture.root_account(&root).await.expect("the Operator");
    let hosting = &fixture._running.hosting;
    let dirs_before = listed_space_dirs(fixture._directory.path());

    let (tx, rx) = tokio::sync::mpsc::channel::<Result<Vec<u8>, std::io::Error>>(4);
    // Send valid gzip header bytes so the handler reserves the Space, arms
    // `ImportCleanupGuard`, and enters `import_sqlite_archive` waiting for more
    // body bytes while the client remains connected.
    tx.send(Ok(vec![0x1f, 0x8b, 0x08, 0x00, 0x00, 0x00, 0x00, 0x00]))
        .await
        .unwrap();
    let stream = futures_util::stream::unfold(rx, |mut rx| async move {
        rx.recv().await.map(|item| (item, rx))
    });
    let client = fixture.client.clone();
    let url = format!(
        "{}/api/host/admin/spaces/import?owner={}&name=Cancelled&address=cancelled-import",
        fixture.base, operator.id
    );
    let cookie = root.clone();
    let request_task = tokio::spawn(async move {
        let _ = client
            .post(url)
            .header(reqwest::header::HOST, DOMAIN)
            .header(reqwest::header::ORIGIN, ORIGIN)
            .header(reqwest::header::COOKIE, cookie)
            .header(reqwest::header::CONTENT_TYPE, "application/gzip")
            .body(reqwest::Body::wrap_stream(stream))
            .send()
            .await;
    });

    // Wait until the import has reserved its `creating` Space and registered
    // itself in `in_flight_imports`.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    let reserved_id = loop {
        let creating = hosting
            .cp
            .store()
            .spaces_by_status(SpaceStatus::Creating)
            .await
            .unwrap();
        if let Some(space) = creating.iter().find(|s| s.address == "cancelled-import")
            && hosting
                .in_flight_imports
                .lock()
                .unwrap()
                .contains(&space.id)
        {
            break space.id;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for import to reserve space"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    };

    // Simulate client disconnect by aborting the HTTP request and dropping the sender.
    request_task.abort();
    drop(tx);

    // ImportCleanupGuard::drop must clean up the reserved Host row, local dirs,
    // and in_flight_imports entry.
    let cleanup_deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let creating_empty = hosting
            .cp
            .store()
            .spaces_by_status(SpaceStatus::Creating)
            .await
            .unwrap()
            .is_empty();
        let in_flight_empty = !hosting
            .in_flight_imports
            .lock()
            .unwrap()
            .contains(&reserved_id);
        let address_free = hosting
            .cp
            .store()
            .space_by_address("cancelled-import")
            .await
            .unwrap()
            .is_none();
        let dirs_clean = listed_space_dirs(fixture._directory.path()) == dirs_before;
        if creating_empty && in_flight_empty && address_free && dirs_clean {
            break;
        }
        assert!(
            tokio::time::Instant::now() < cleanup_deadline,
            "timed out waiting for cancellation cleanup: creating_empty={creating_empty}, in_flight_empty={in_flight_empty}, address_free={address_free}, dirs_clean={dirs_clean}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn orphan_creating_sweep_purges_artifacts_and_skips_in_flight_imports() {
    let fixture = local_multi_fixture().await;
    let root = fixture.set_up().await;
    let (operator, _) = fixture.root_account(&root).await.expect("the Operator");
    let hosting = &fixture._running.hosting;

    let orphan_id = Id::new();
    hosting
        .cp
        .store()
        .reserve_space(orphan_id, "orphan-sweep", "Orphan", operator.id, 10, None)
        .await
        .unwrap();
    let in_flight_id = Id::new();
    hosting
        .cp
        .store()
        .reserve_space(
            in_flight_id,
            "inflight-sweep",
            "InFlight",
            operator.id,
            10,
            None,
        )
        .await
        .unwrap();

    let orphan_dir = hosting.space_path(orphan_id);
    let orphan_staging = fixture
        ._directory
        .path()
        .join("spaces")
        .join(format!("{orphan_id}.import-staging"));
    let in_flight_dir = hosting.space_path(in_flight_id);
    std::fs::create_dir_all(&orphan_dir).unwrap();
    std::fs::write(orphan_dir.join("marker"), b"orphan").unwrap();
    std::fs::create_dir_all(&orphan_staging).unwrap();
    std::fs::write(orphan_staging.join("marker"), b"staging").unwrap();
    std::fs::create_dir_all(&in_flight_dir).unwrap();
    std::fs::write(in_flight_dir.join("marker"), b"inflight").unwrap();

    // Age both rows past the 10-minute orphan window using `touch_creating_space`.
    let stale_ts = neha::time::Timestamp::now().as_microseconds() - 15 * 60 * 1_000_000;
    hosting
        .cp
        .spaces()
        .touch_creating_space(orphan_id, stale_ts)
        .await
        .unwrap();
    hosting
        .cp
        .spaces()
        .touch_creating_space(in_flight_id, stale_ts)
        .await
        .unwrap();

    // Mark `in_flight_id` as an active local import.
    hosting
        .in_flight_imports
        .lock()
        .unwrap()
        .insert(in_flight_id);
    hosting.forget_orphaned_creating_spaces().await.unwrap();

    // The orphan row and all of its local/staging directories must be purged.
    assert!(hosting.cp.store().space(orphan_id).await.unwrap().is_none());
    assert!(!orphan_dir.exists(), "orphan Space dir must be removed");
    assert!(
        !orphan_staging.exists(),
        "orphan SQLite .import-* staging dir must be removed"
    );

    // The in-flight import must be skipped and keep both its Host row and directory.
    assert!(
        hosting
            .cp
            .store()
            .space(in_flight_id)
            .await
            .unwrap()
            .is_some()
    );
    assert!(in_flight_dir.exists());

    // Refreshing created_at via touch_creating_space keeps the row alive even
    // after it is no longer in local `in_flight_imports` (simulating another Pod).
    hosting
        .in_flight_imports
        .lock()
        .unwrap()
        .remove(&in_flight_id);
    hosting
        .cp
        .spaces()
        .touch_creating_space(in_flight_id, neha::time::Timestamp::now().as_microseconds())
        .await
        .unwrap();
    hosting.forget_orphaned_creating_spaces().await.unwrap();
    assert!(
        hosting
            .cp
            .store()
            .space(in_flight_id)
            .await
            .unwrap()
            .is_some()
    );
    assert!(in_flight_dir.exists());

    // Once stale again and no longer in-flight, the sweep cleans it up completely.
    hosting
        .cp
        .spaces()
        .touch_creating_space(in_flight_id, stale_ts)
        .await
        .unwrap();
    hosting.forget_orphaned_creating_spaces().await.unwrap();
    assert!(
        hosting
            .cp
            .store()
            .space(in_flight_id)
            .await
            .unwrap()
            .is_none()
    );
    assert!(!in_flight_dir.exists());
}
