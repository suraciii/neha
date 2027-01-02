use super::{denied_paths_for, resolved_path};

/// The daemon's deny list treats NEHA_HOME like its other configuration
/// roots: a missing home resolves its existing prefix lexically, and a
/// symlinked home resolves to the directory the runtime will compare.
#[test]
fn denied_paths_resolve_neha_home_even_when_missing() {
    let root = tempfile::tempdir().unwrap();
    let missing = root.path().join("neha-home").join("private");
    let credential = root.path().join("credential.json");
    let denied = denied_paths_for(None, credential.clone(), None, Some(missing.clone()));
    assert!(denied.contains(&resolved_path(&credential)));
    assert!(
        denied.contains(&resolved_path(&missing)),
        "the missing NEHA_HOME keeps its resolved path: {denied:?}"
    );
    assert!(
        denied
            .iter()
            .any(|path| path.ends_with("neha-home/private")),
        "a directory created later is covered: {denied:?}"
    );

    #[cfg(unix)]
    {
        let existing = root.path().join("existing-home");
        std::fs::create_dir(&existing).unwrap();
        let link = root.path().join("neha-home-link");
        std::os::unix::fs::symlink(&existing, &link).unwrap();
        let denied = denied_paths_for(None, credential, None, Some(link.clone()));
        let canonical = std::fs::canonicalize(&existing).unwrap();
        assert!(
            denied.contains(&canonical),
            "a symlinked NEHA_HOME resolves to its real directory: {denied:?}"
        );
        assert!(
            !denied.contains(&link),
            "the symlink spelling is not kept beside its target: {denied:?}"
        );
    }
    #[cfg(not(unix))]
    let _ = credential;
}
