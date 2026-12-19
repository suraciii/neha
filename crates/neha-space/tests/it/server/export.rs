use super::*;

fn tar_entries(bytes: &[u8]) -> Vec<(String, Vec<u8>)> {
    let decoder = flate2::read::GzDecoder::new(bytes);
    let mut archive = tar::Archive::new(decoder);
    archive
        .entries()
        .expect("the archive entries")
        .map(|entry| {
            let mut entry = entry.expect("one archive entry");
            let path = entry
                .path()
                .expect("an entry path")
                .to_string_lossy()
                .into_owned();
            let mut body = Vec::new();
            std::io::Read::read_to_end(&mut entry, &mut body).expect("the entry bytes");
            (path, body)
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn export_streams_a_valid_archive_only_to_the_owner_or_admin() {
    let (directory, running, invite) = running().await;
    let (_socket, owner_token) = admin(&running, &invite).await;
    let (_member, member_token) = add_joined_member(&running, "Grace").await;
    let client = crate::server::http_client();
    let url = format!("{}/api/space/export", running.url());

    let anonymous = client.get(&url).send().await.unwrap();
    assert_eq!(anonymous.status(), reqwest::StatusCode::UNAUTHORIZED);
    let member = client
        .get(&url)
        .bearer_auth(&member_token)
        .send()
        .await
        .unwrap();
    assert_eq!(member.status(), reqwest::StatusCode::FORBIDDEN);

    let exported = client
        .get(&url)
        .bearer_auth(&owner_token)
        .send()
        .await
        .unwrap();
    assert_eq!(exported.status(), reqwest::StatusCode::OK);
    assert_eq!(exported.headers()["content-type"], "application/gzip");
    assert_eq!(
        exported.headers()["content-disposition"],
        "attachment; filename=\"neha-space-export.tar.gz\""
    );
    assert_eq!(exported.headers()["cache-control"], "no-store");
    let archive = exported.bytes().await.unwrap();
    let entries = tar_entries(&archive);
    let manifest = entries
        .iter()
        .find(|(path, _)| path == "manifest.json")
        .expect("the manifest");
    assert_eq!(
        entries.last().map(|(path, _)| path.as_str()),
        Some("manifest.json"),
        "the manifest is the last entry"
    );
    let manifest: neha_space::transfer::ExportManifest =
        serde_json::from_slice(&manifest.1).expect("a manifest");
    assert_eq!(manifest.format, neha_space::transfer::EXPORT_FORMAT);
    assert_eq!(
        manifest.tables.len(),
        neha_space::transfer::EXPORT_TABLES.len()
    );
    assert!(
        entries
            .iter()
            .any(|(path, _)| path == "data/space_users.jsonl")
    );

    // The streamed bytes are a complete archive the importer accepts.
    let target = directory.path().join("imported");
    let imported = neha_space::transfer::import_sqlite_archive(
        &target,
        archive.as_ref(),
        Id::new(),
        "neha-host:test-subject",
        "Owner",
    )
    .await;
    assert!(imported.is_ok(), "{imported:?}");

    // The temporary export file and staging directories are removed once the body finished.
    let leftover = std::fs::read_dir(running.server_home().join("tmp"))
        .expect("the Space tmp directory")
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with("export-") || name.starts_with(".export-staging-"))
        .collect::<Vec<_>>();
    assert!(
        leftover.is_empty(),
        "leftover export artifacts: {leftover:?}"
    );
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn export_returns_429_when_another_export_is_in_progress_and_streams_blobs_after_release() {
    let (directory, running, invite) = running().await;
    let (mut socket, owner_token) = admin(&running, &invite).await;
    let (_bot, chat, _computer) = create_bot(&mut socket).await;
    let payload = b"streamed archive blob payload".to_vec();
    let uploaded = upload(
        &running,
        &owner_token,
        chat,
        "notes.txt",
        "text/plain",
        payload.clone(),
    )
    .await;
    assert_eq!(uploaded.status(), reqwest::StatusCode::OK);

    let client = crate::server::http_client();
    let url = format!("{}/api/space/export", running.url());

    // Hold the single-Space export permit to prove concurrent exports return 429.
    let held = running.acquire_export_gate_for_test().await;
    let busy = client
        .get(&url)
        .bearer_auth(&owner_token)
        .send()
        .await
        .unwrap();
    assert_eq!(busy.status(), reqwest::StatusCode::TOO_MANY_REQUESTS);
    drop(held);

    // Releasing the permit allows the streamed export to succeed and re-import cleanly.
    let exported = client
        .get(&url)
        .bearer_auth(&owner_token)
        .send()
        .await
        .unwrap();
    assert_eq!(exported.status(), reqwest::StatusCode::OK);
    let archive = exported.bytes().await.unwrap();
    let entries = tar_entries(&archive);
    let expected_blob_path = format!(
        "blobs/{}",
        neha_space::transfer::format::content_blob_path(&neha_space::blobs::digest(&payload))
            .expect("content blob path")
    );
    assert!(
        entries
            .iter()
            .any(|(path, body)| path == &expected_blob_path && body == &payload),
        "streamed archive must carry the uploaded blob"
    );
    let target = directory.path().join("reimported");
    let summary = neha_space::transfer::import_sqlite_archive(
        &target,
        archive.as_ref(),
        Id::new(),
        "neha-host:streamed-owner",
        "Owner",
    )
    .await
    .expect("streamed export re-imports cleanly");
    assert!(summary.blobs >= 1);

    let leftover = std::fs::read_dir(running.server_home().join("tmp"))
        .expect("the Space tmp directory")
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with("export-") || name.starts_with(".export-staging-"))
        .collect::<Vec<_>>();
    assert!(
        leftover.is_empty(),
        "leftover export artifacts after streamed export: {leftover:?}"
    );
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn startup_sweeps_stale_export_tmp_entries_only() {
    let dir = tempfile::tempdir().unwrap();
    let home = test_home(dir.path());
    let tmp_dir = home.root().join("tmp");
    std::fs::create_dir_all(tmp_dir.join(".export-staging-stale")).unwrap();
    std::fs::write(
        tmp_dir.join(".export-staging-stale").join("messages.spool"),
        b"stale spool",
    )
    .unwrap();
    std::fs::write(tmp_dir.join("export-stale.tar.gz"), b"stale archive").unwrap();
    std::fs::write(tmp_dir.join("keep.txt"), b"unrelated").unwrap();

    let running = start(home, 0).await.unwrap();
    assert!(!tmp_dir.join("export-stale.tar.gz").exists());
    assert!(!tmp_dir.join(".export-staging-stale").exists());
    assert_eq!(
        std::fs::read(tmp_dir.join("keep.txt")).unwrap(),
        b"unrelated"
    );
    running.shutdown().await;
}
