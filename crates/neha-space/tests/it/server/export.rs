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

    // The temporary export file is removed once the body finished.
    let leftover = std::fs::read_dir(running.server_home().join("tmp"))
        .expect("the Space tmp directory")
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with("export-"))
        .collect::<Vec<_>>();
    assert!(leftover.is_empty(), "leftover export files: {leftover:?}");
}
