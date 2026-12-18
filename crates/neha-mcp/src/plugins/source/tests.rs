use std::collections::BTreeMap;
use std::time::Duration;

#[cfg(target_os = "linux")]
use super::open_child_file;
use super::{
    ArchiveTooLarge, CappedReader, MAX_MONOREPO_ARCHIVE_BYTES, MAX_MONOREPO_ENTRIES,
    MAX_PACKAGE_BYTES, MAX_PACKAGE_ENTRIES, MAX_PACKAGE_FILE_BYTES, MAX_PACKAGE_FILES, PluginError,
    Source, authorize_source, digest, extract_archive, extract_archive_subdir, fetch_archive,
    fetch_archive_within, parse_source, read_authorized_directory, read_directory,
    read_installed_package, repository_archive_url,
};
use crate::plugins::{
    PLUGIN_SCHEMA, repository_source_identity, repository_subdir_source_identity, validate,
};

/// One commit object id: a git SHA-1 in lowercase hexadecimal.
const COMMIT: &str = "0123456789abcdef0123456789abcdef01234567";

/// Builds a package file map from `(path, text)` pairs.
fn package(entries: &[(&str, &str)]) -> BTreeMap<String, Vec<u8>> {
    entries
        .iter()
        .map(|(path, text)| ((*path).to_owned(), text.as_bytes().to_vec()))
        .collect()
}
/// The `plugin.json` of a valid package.
fn plugin_json(name: &str) -> String {
    format!("{{\"$schema\":\"{PLUGIN_SCHEMA}\",\"name\":\"{name}\"}}")
}

/// One `SKILL.md`.
fn skill_md(name: &str, description: &str) -> String {
    format!("---\nname: {name}\ndescription: {description}\n---\n\nFollow the steps.\n")
}

/// Compresses one tarball.
fn gzip(bytes: Vec<u8>) -> Vec<u8> {
    use std::io::Write as _;

    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    encoder.write_all(&bytes).unwrap();

    encoder.finish().unwrap()
}

/// Builds a `.tar.gz` of regular files.
fn tarball(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut builder = tar::Builder::new(Vec::new());
    for (path, bytes) in entries {
        let mut header = tar::Header::new_gnu();
        header.set_entry_type(tar::EntryType::Regular);
        header.set_size(bytes.len() as u64);
        header.set_mode(0o644);
        builder.append_data(&mut header, path, *bytes).unwrap();
    }
    builder.finish().unwrap();

    gzip(builder.into_inner().unwrap())
}

/// Appends one regular file to a tar builder.
fn append_file(builder: &mut tar::Builder<Vec<u8>>, path: &str, bytes: &[u8]) {
    let mut header = tar::Header::new_gnu();
    header.set_entry_type(tar::EntryType::Regular);
    header.set_size(bytes.len() as u64);
    header.set_mode(0o644);
    builder.append_data(&mut header, path, bytes).unwrap();
}

/// Appends one symlink to a tar builder.
fn append_symlink(builder: &mut tar::Builder<Vec<u8>>, path: &str, target: &str) {
    let mut header = tar::Header::new_gnu();
    header.set_entry_type(tar::EntryType::Symlink);
    header.set_size(0);
    header.set_mode(0o777);
    builder.append_link(&mut header, path, target).unwrap();
}

/// Appends one empty directory to a tar builder.
fn append_directory(builder: &mut tar::Builder<Vec<u8>>, path: &str) {
    let mut header = tar::Header::new_gnu();
    header.set_entry_type(tar::EntryType::Directory);
    header.set_size(0);
    header.set_mode(0o755);
    builder
        .append_data(&mut header, path, std::io::empty())
        .unwrap();
}

/// Builds a `.tar.gz` whose entry names are written straight into the
/// header, so a test can name a path the builder itself refuses.
fn raw_tarball(entries: &[(&[u8], &[u8])]) -> Vec<u8> {
    let mut builder = tar::Builder::new(Vec::new());
    for (name, bytes) in entries {
        assert!(name.len() <= 100, "a header holds 100 name bytes");
        let mut header = tar::Header::new_gnu();
        header.as_old_mut().name[..name.len()].copy_from_slice(name);
        header.set_entry_type(tar::EntryType::Regular);
        header.set_size(bytes.len() as u64);
        header.set_mode(0o644);
        header.set_cksum();
        builder.append(&header, *bytes).unwrap();
    }
    builder.finish().unwrap();

    gzip(builder.into_inner().unwrap())
}
#[test]
fn reads_a_repository_pinned_to_a_commit() {
    let source = parse_source(&format!("https://github.com/acme/weekly-tools@{COMMIT}"))
        .expect("a pinned repository is a source");
    assert_eq!(
        source,
        Source::Repository {
            url: "https://github.com/acme/weekly-tools".to_owned(),
            commit: COMMIT.to_owned(),
            subdir: None,
        }
    );
    // A trailing slash names the same repository.
    assert_eq!(
        parse_source(&format!("https://github.com/acme/weekly-tools/@{COMMIT}")).unwrap(),
        source
    );
    // A SHA-256 object id is a commit too.
    let sha256 = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
    assert_eq!(
        parse_source(&format!("https://github.com/acme/weekly-tools@{sha256}")).unwrap(),
        Source::Repository {
            url: "https://github.com/acme/weekly-tools".to_owned(),
            commit: sha256.to_owned(),
            subdir: None,
        }
    );
}

#[test]
fn reads_a_directory_path() {
    assert_eq!(
        parse_source("./plugins/weekly").unwrap(),
        Source::Directory {
            path: std::path::PathBuf::from("./plugins/weekly")
        }
    );
    assert_eq!(
        parse_source("/srv/plugins/weekly").unwrap(),
        Source::Directory {
            path: std::path::PathBuf::from("/srv/plugins/weekly")
        }
    );
    // A path with no scheme is a directory however it is spelled.
    assert_eq!(
        parse_source("plugins/weekly").unwrap(),
        Source::Directory {
            path: std::path::PathBuf::from("plugins/weekly")
        }
    );
}

#[test]
fn refuses_a_source_that_names_no_commit() {
    for raw in [
        "",
        "   ",
        "https://github.com/acme/weekly-tools",
        "https://github.com/acme/weekly-tools@",
        "https://github.com/acme/weekly-tools @0123456789abcdef",
        "https://github.com/acme/weekly-tools@0123456 789",
    ] {
        let error = parse_source(raw).unwrap_err();
        assert!(
            matches!(error, PluginError::InvalidSource(_)),
            "{raw:?} must be refused, answered {error}"
        );
    }
}

#[test]
fn refuses_a_branch_or_tag_in_place_of_a_commit() {
    // A repository source names one immutable object id. A branch or tag
    // may name different bytes tomorrow, so it is not a commit source.
    for name in [
        "main",
        "master",
        "v1.2.3",
        "release/1.0",
        "feature/weekly",
        "HEAD",
        "0123456",
    ] {
        let error = parse_source(&format!("https://github.com/acme/weekly@{name}")).unwrap_err();
        assert!(
            matches!(error, PluginError::InvalidSource(_)),
            "{name:?} must be refused, answered {error}"
        );
        assert!(
            error.to_string().contains("commit object id"),
            "the refusal names the commit rule, answered {error}"
        );
    }
}

#[test]
fn refuses_a_commit_outside_its_shape() {
    for commit in [
        "0".repeat(39),
        "0".repeat(41),
        "0".repeat(63),
        "0".repeat(65),
        format!("{}g", "0".repeat(39)),
        "A".repeat(40),
        format!("{};rm", "0".repeat(37)),
        "0123456789abcdef\n0123456789abcdef\n0123456789".to_owned(),
    ] {
        let error = parse_source(&format!("https://github.com/acme/weekly@{commit}")).unwrap_err();
        assert!(
            matches!(error, PluginError::InvalidSource(_)),
            "{commit:?} must be refused, answered {error}"
        );
    }
}

#[test]
fn refuses_a_repository_url_that_is_not_an_address() {
    for raw in [
        format!("git://github.com/acme/weekly@{COMMIT}"),
        format!("https://@{COMMIT}"),
        format!("https://someone:secret@github.com/acme/weekly@{COMMIT}"),
        format!("file:///srv/weekly@{COMMIT}"),
        format!("https://github.com/acme/weekly#fragment@{COMMIT}"),
    ] {
        let error = parse_source(&raw).unwrap_err();
        assert!(
            matches!(error, PluginError::InvalidSource(_)),
            "{raw:?} must be refused, answered {error}"
        );
        assert!(
            !error.to_string().contains("secret"),
            "a URL's user information is not repeated, answered {error}"
        );
    }
}

#[test]
fn refuses_a_repository_url_that_carries_a_query() {
    // A query names something other than the repository the commit pins:
    // what the archive URL would drop, the source must not keep.
    let raw = format!("https://github.com/acme/weekly?token=supersecret@{COMMIT}");
    let error = parse_source(&raw).unwrap_err();

    assert!(
        matches!(error, PluginError::InvalidSource(_)),
        "a URL with a query is refused, answered {error}"
    );
    assert!(
        !error.to_string().contains("supersecret"),
        "a URL's query is not repeated, answered {error}"
    );
}

#[test]
fn reads_a_repository_pinned_to_a_subdirectory() {
    let source = parse_source(&format!(
        "https://github.com/acme/weekly-tools@{COMMIT}#plugins/weekly"
    ))
    .expect("a pinned repository with a subdirectory is a source");

    assert_eq!(
        source,
        Source::Repository {
            url: "https://github.com/acme/weekly-tools".to_owned(),
            commit: COMMIT.to_owned(),
            subdir: Some("plugins/weekly".to_owned()),
        }
    );
    // A trailing slash on the URL and dot-led components are read as written.
    assert_eq!(
        parse_source(&format!(
            "https://github.com/acme/weekly-tools/@{COMMIT}#.claude-plugin/plugin"
        ))
        .unwrap(),
        Source::Repository {
            url: "https://github.com/acme/weekly-tools".to_owned(),
            commit: COMMIT.to_owned(),
            subdir: Some(".claude-plugin/plugin".to_owned()),
        }
    );
    // The repository root source is unchanged: it names no subdirectory.
    assert_eq!(
        parse_source(&format!("https://github.com/acme/weekly-tools@{COMMIT}")).unwrap(),
        Source::Repository {
            url: "https://github.com/acme/weekly-tools".to_owned(),
            commit: COMMIT.to_owned(),
            subdir: None,
        }
    );
}

#[test]
fn refuses_a_subdirectory_that_is_not_a_safe_relative_path() {
    for subdir in [
        "",
        "/plugins/weekly",
        "../plugins",
        "plugins/../../escape",
        "plugins/../other",
        ".",
        "plugins/./weekly",
        "plugins//weekly",
        "plugins/weekly/",
        "plugins\\weekly",
        r"\plugins",
        "plugins weekly",
        "plugins/we@kly",
        "plugins/weekly#extra",
    ] {
        let raw = format!("https://github.com/acme/weekly-tools@{COMMIT}#{subdir}");
        let error = parse_source(&raw).unwrap_err();
        assert!(
            matches!(error, PluginError::InvalidSource(_)),
            "{subdir:?} must be refused, answered {error}"
        );
    }
}

#[test]
fn allows_a_repository_subdirectory_with_a_repeated_component() {
    // A repository may nest `plugins/github/github`: a repeated component is
    // a directory name like any other.
    let source = parse_source(&format!(
        "https://github.com/acme/weekly-tools@{COMMIT}#plugins/github/github"
    ))
    .expect("a repeated component names a nested package directory");

    assert_eq!(
        source,
        Source::Repository {
            url: "https://github.com/acme/weekly-tools".to_owned(),
            commit: COMMIT.to_owned(),
            subdir: Some("plugins/github/github".to_owned()),
        }
    );

    let bytes = tarball(&[(
        "repo-0123456/plugins/github/github/plugin.json",
        plugin_json("github.tools").as_bytes(),
    )]);
    let files = extract_archive_subdir(&bytes, Some("plugins/github/github"), &mut Vec::new())
        .expect("the nested package selects its own directory");

    assert_eq!(
        files.keys().map(String::as_str).collect::<Vec<_>>(),
        ["plugin.json"]
    );
}

#[test]
fn a_subdirectory_sets_a_distinct_source_identity() {
    let url = "https://github.com/acme/weekly-tools";

    // A repository root package keeps the identity existing packages hold.
    assert_eq!(
        repository_subdir_source_identity(url, None),
        repository_source_identity(url)
    );
    assert_eq!(repository_source_identity(url), format!("repository:{url}"));
    // A subdirectory package has its own identity: the root package and a
    // package in a subdirectory never collide or update each other.
    assert_eq!(
        repository_subdir_source_identity(url, Some("plugins/weekly")),
        format!("repository:{url}#plugins/weekly")
    );
    assert_ne!(
        repository_subdir_source_identity(url, Some("plugins/weekly")),
        repository_source_identity(url)
    );
}

#[test]
fn a_package_digest_is_stable_and_names_its_content() {
    let files = package(&[
        ("plugin.json", &plugin_json("weekly.tools")),
        ("LICENSE", "MIT"),
    ]);
    let same = package(&[
        ("LICENSE", "MIT"),
        ("plugin.json", &plugin_json("weekly.tools")),
    ]);
    let other = package(&[
        ("plugin.json", &plugin_json("weekly.tools")),
        ("LICENSE", "APACHE"),
    ]);
    let more = package(&[
        ("plugin.json", &plugin_json("weekly.tools")),
        ("LICENSE", "MIT"),
        ("CHANGELOG.md", "1.0.0"),
    ]);

    assert_eq!(digest(&files), digest(&files));
    assert_eq!(
        digest(&files),
        digest(&same),
        "a map is read in sorted order"
    );
    assert_ne!(digest(&files), digest(&other));
    assert_ne!(digest(&files), digest(&more));
    // An empty package is a digest of nothing, not a panic.
    assert_eq!(digest(&BTreeMap::new()), digest(&BTreeMap::new()));
}

#[test]
fn a_package_digest_is_one_sha256_over_the_canonical_buffer() {
    // The canonical buffer is, per entry in sorted order: the path bytes, a
    // NUL, the length in decimal, a NUL, and the bytes. This SHA-256 was
    // computed over exactly that buffer for these two entries, so a double
    // hash or a different framing would not answer it.
    let files = package(&[("b", "two"), ("a", "one")]);

    assert_eq!(
        digest(&files),
        "d4fcad726c5fe31fb48171feca00869c5522b7f88db0b0fe379309ca927fab7f"
    );
    // The digest of no entries is the SHA-256 of the empty buffer.
    assert_eq!(
        digest(&BTreeMap::new()),
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
}

#[test]
fn unpacks_a_gzipped_tarball_and_strips_the_shared_root() {
    let bytes = tarball(&[
        (
            "repo-0123456/plugin.json",
            plugin_json("weekly.tools").as_bytes(),
        ),
        (
            "repo-0123456/skills/summarize/SKILL.md",
            skill_md("summarize", "Report.").as_bytes(),
        ),
    ]);
    let mut skipped = Vec::new();

    let files = extract_archive(&bytes, &mut skipped).expect("a package archive unpacks");

    assert!(skipped.is_empty(), "{skipped:?}");
    assert_eq!(
        files.keys().map(String::as_str).collect::<Vec<_>>(),
        ["plugin.json", "skills/summarize/SKILL.md"]
    );
}

#[test]
fn unpacks_only_the_package_under_a_subdirectory_of_a_wrapped_archive() {
    let bytes = tarball(&[
        ("repo-0123456/README.md", b"the repository readme"),
        (
            "repo-0123456/plugins/weekly/plugin.json",
            plugin_json("weekly.tools").as_bytes(),
        ),
        (
            "repo-0123456/plugins/weekly/skills/summarize/SKILL.md",
            skill_md("summarize", "Report.").as_bytes(),
        ),
        (
            "repo-0123456/plugins/other/plugin.json",
            plugin_json("other.tools").as_bytes(),
        ),
    ]);
    let mut skipped = Vec::new();

    let files = extract_archive_subdir(&bytes, Some("plugins/weekly"), &mut skipped)
        .expect("the package under the subdirectory unpacks");

    assert!(skipped.is_empty(), "{skipped:?}");
    assert_eq!(
        files.keys().map(String::as_str).collect::<Vec<_>>(),
        ["plugin.json", "skills/summarize/SKILL.md"]
    );
    assert_eq!(
        validate(&files).unwrap().manifest.name,
        "weekly.tools",
        "the selected package is re-rooted and validates"
    );
}

#[test]
fn the_wrapper_root_is_stripped_before_the_subdirectory_is_selected() {
    let bytes = tarball(&[(
        "repo-0123456/plugins/weekly/plugin.json",
        plugin_json("weekly.tools").as_bytes(),
    )]);

    // The wrapper root is not part of the repository path the source names:
    // after the wrapper is stripped, the package sits under `plugins/weekly`.
    let files = extract_archive_subdir(&bytes, Some("plugins/weekly"), &mut Vec::new())
        .expect("the subdirectory is read below the wrapper root");
    assert_eq!(
        files.keys().map(String::as_str).collect::<Vec<_>>(),
        ["plugin.json"]
    );
    // Naming the wrapper root as part of the subdirectory selects nothing.
    let error =
        extract_archive_subdir(&bytes, Some("repo-0123456/plugins/weekly"), &mut Vec::new())
            .unwrap_err();
    assert!(matches!(error, PluginError::Subdir(_)), "answered {error}");
}

#[test]
fn unpacks_a_subdirectory_whose_archive_has_no_wrapper_root() {
    // Two top-level entries mean no single directory wraps every file, so
    // nothing is stripped before the subdirectory is selected.
    let bytes = tarball(&[
        (
            "packages/weekly/plugin.json",
            plugin_json("weekly.tools").as_bytes(),
        ),
        ("README.md", b"the repository readme"),
    ]);

    let files = extract_archive_subdir(&bytes, Some("packages/weekly"), &mut Vec::new())
        .expect("a package tree with no wrapper root still selects its subdirectory");

    assert_eq!(
        files.keys().map(String::as_str).collect::<Vec<_>>(),
        ["plugin.json"]
    );
}

#[test]
fn refuses_a_subdirectory_the_archive_does_not_hold() {
    let bytes = tarball(&[(
        "repo-0123456/plugin.json",
        plugin_json("weekly.tools").as_bytes(),
    )]);

    let error =
        extract_archive_subdir(&bytes, Some("plugins/absent"), &mut Vec::new()).unwrap_err();

    assert!(matches!(error, PluginError::Subdir(_)), "answered {error}");
    assert!(
        error.to_string().contains("plugins/absent"),
        "the refusal names the subdirectory: {error}"
    );
    // A directory entry alone names no package file, so the subdirectory is
    // empty and refused whole rather than yielding a partial package.
    let mut builder = tar::Builder::new(Vec::new());
    let mut directory = tar::Header::new_gnu();
    directory.set_entry_type(tar::EntryType::Directory);
    directory.set_size(0);
    directory.set_mode(0o755);
    builder
        .append_data(
            &mut directory,
            "repo-0123456/plugins/empty/",
            std::io::empty(),
        )
        .unwrap();
    builder.finish().unwrap();
    let empty = gzip(builder.into_inner().unwrap());
    assert!(matches!(
        extract_archive_subdir(&empty, Some("plugins/empty"), &mut Vec::new()),
        Err(PluginError::Subdir(_))
    ));
}

#[test]
fn a_subdirectory_extraction_still_refuses_an_escaping_entry() {
    // Path normalization applies to every entry of the archive, including one
    // outside the selected subdirectory: a traversal is refused, not ignored.
    let bytes = raw_tarball(&[
        (b"../outside", b"escaped"),
        (b"repo/sub/plugin.json", b"{}"),
    ]);

    let error = extract_archive_subdir(&bytes, Some("sub"), &mut Vec::new()).unwrap_err();

    assert!(matches!(error, PluginError::Escape(_)), "answered {error}");
    let bytes = raw_tarball(&[(&b"/etc/plugin.json"[..], b"{}")]);
    let error = extract_archive_subdir(&bytes, Some("sub"), &mut Vec::new()).unwrap_err();
    assert!(matches!(error, PluginError::Escape(_)), "answered {error}");
}

#[test]
fn a_subdirectory_extraction_refuses_an_unsafe_subdirectory() {
    let bytes = tarball(&[("repo-0123456/plugin.json", b"{}")]);

    for subdir in ["../escape", "/absolute", "a//b", ""] {
        let error = extract_archive_subdir(&bytes, Some(subdir), &mut Vec::new()).unwrap_err();
        assert!(
            matches!(error, PluginError::InvalidSource(_)),
            "{subdir:?} must be refused, answered {error}"
        );
    }
}

#[test]
fn a_subdirectory_extraction_keeps_links_skipped() {
    let mut builder = tar::Builder::new(Vec::new());
    let mut regular = tar::Header::new_gnu();
    regular.set_entry_type(tar::EntryType::Regular);
    regular.set_size(2);
    regular.set_mode(0o644);
    builder
        .append_data(&mut regular, "repo/sub/plugin.json", &b"{}"[..])
        .unwrap();
    let mut link = tar::Header::new_gnu();
    link.set_entry_type(tar::EntryType::Symlink);
    link.set_size(0);
    link.set_mode(0o777);
    builder
        .append_link(&mut link, "repo/sub/linked.md", "../outside.md")
        .unwrap();
    builder.finish().unwrap();
    let bytes = gzip(builder.into_inner().unwrap());
    let mut skipped = Vec::new();

    let files = extract_archive_subdir(&bytes, Some("sub"), &mut skipped)
        .expect("a link is skipped, not fatal");

    assert_eq!(
        files.keys().map(String::as_str).collect::<Vec<_>>(),
        ["plugin.json"]
    );
    assert_eq!(skipped.len(), 1, "{skipped:?}");
    assert!(skipped[0].contains("linked.md"), "{skipped:?}");
}

#[test]
fn reads_a_monorepo_subdirectory_past_the_single_package_quotas() {
    // 250 regular files in the repository, only five under the selected
    // subdirectory. Sibling entries are outside the package: they count
    // toward neither the package limits nor its skipped report, and the
    // repository archive limits, not the package limits, bound them.
    use std::io::Read as _;

    let manifest = plugin_json("weekly.tools");
    let mut builder = tar::Builder::new(Vec::new());
    append_file(
        &mut builder,
        "repo-0123456/plugins/weekly/plugin.json",
        manifest.as_bytes(),
    );
    for index in 1..5 {
        append_file(
            &mut builder,
            &format!("repo-0123456/plugins/weekly/file-{index}.md"),
            b"x",
        );
    }
    append_symlink(
        &mut builder,
        "repo-0123456/plugins/weekly/linked.md",
        "../outside.md",
    );
    for index in 5..250 {
        let path = format!("repo-0123456/plugins/other/file-{index}.md");
        if index == 5 {
            // Larger than the whole-package byte budget, so only the
            // repository stream cap can bound it.
            let size = MAX_MONOREPO_ARCHIVE_BYTES / 2;
            let mut header = tar::Header::new_gnu();
            header.set_entry_type(tar::EntryType::Regular);
            header.set_size(size);
            header.set_mode(0o644);
            builder
                .append_data(&mut header, &path, std::io::repeat(b's').take(size))
                .unwrap();
        } else {
            append_file(&mut builder, &path, b"x");
        }
    }
    // More sibling entries than one package may hold: only the repository
    // archive entry cap counts them.
    for index in 0..MAX_PACKAGE_ENTRIES {
        append_directory(
            &mut builder,
            &format!("repo-0123456/plugins/other/dir-{index}/"),
        );
    }
    append_symlink(
        &mut builder,
        "repo-0123456/plugins/other/sibling.md",
        "../weekly/plugin.json",
    );
    builder.finish().unwrap();
    let bytes = gzip(builder.into_inner().unwrap());
    assert!(
        bytes.len() < MAX_PACKAGE_BYTES as usize,
        "a monorepo archive still fetches within the repository body limit"
    );
    let mut skipped = Vec::new();

    let files = extract_archive_subdir(&bytes, Some("plugins/weekly"), &mut skipped)
        .expect("only the selected subdirectory counts toward the package limits");

    assert_eq!(
        files.keys().map(String::as_str).collect::<Vec<_>>(),
        [
            "file-1.md",
            "file-2.md",
            "file-3.md",
            "file-4.md",
            "plugin.json"
        ]
    );
    assert_eq!(
        validate(&files).unwrap().manifest.name,
        "weekly.tools",
        "the selected package is re-rooted and validates"
    );
    assert_eq!(skipped.len(), 1, "{skipped:?}");
    assert!(skipped[0].starts_with("linked.md: "), "{skipped:?}");
    assert!(
        skipped.iter().all(|report| !report.contains("other")),
        "a sibling entry is not reported: {skipped:?}"
    );
}

#[test]
fn refuses_a_monorepo_past_its_overall_limits() {
    // More entries than a repository archive may hold, even outside the
    // selected subdirectory.
    let mut builder = tar::Builder::new(Vec::new());
    for index in 0..MAX_MONOREPO_ENTRIES + 1 {
        append_directory(
            &mut builder,
            &format!("repo-0123456/plugins/other/dir-{index}/"),
        );
    }
    builder.finish().unwrap();
    let bytes = gzip(builder.into_inner().unwrap());
    let error =
        extract_archive_subdir(&bytes, Some("plugins/weekly"), &mut Vec::new()).unwrap_err();
    assert!(
        matches!(error, PluginError::TooLarge(_)) && error.to_string().contains("entries"),
        "answered {error}"
    );

    // A repository archive that expands past the hard cap is refused before
    // its siblings are decompressed whole.
    use std::io::Read as _;

    let mut builder = tar::Builder::new(Vec::new());
    let size = MAX_MONOREPO_ARCHIVE_BYTES + 1;
    let mut header = tar::Header::new_gnu();
    header.set_entry_type(tar::EntryType::Regular);
    header.set_size(size);
    header.set_mode(0o644);
    builder
        .append_data(
            &mut header,
            "repo-0123456/plugins/other/big.bin",
            std::io::repeat(0).take(size),
        )
        .unwrap();
    builder.finish().unwrap();
    let bytes = gzip(builder.into_inner().unwrap());
    let error =
        extract_archive_subdir(&bytes, Some("plugins/weekly"), &mut Vec::new()).unwrap_err();
    assert!(
        matches!(error, PluginError::TooLarge(_)),
        "answered {error}"
    );
}

#[test]
fn a_subdirectory_package_still_enforces_its_own_limits() {
    // Sibling files do not raise the package's limits, and the files under
    // the selected subdirectory still meet them.
    let mut builder = tar::Builder::new(Vec::new());
    for index in 0..MAX_PACKAGE_FILES + 1 {
        append_file(
            &mut builder,
            &format!("repo/plugins/weekly/file-{index}.md"),
            b"x",
        );
    }
    builder.finish().unwrap();
    let bytes = gzip(builder.into_inner().unwrap());
    let error =
        extract_archive_subdir(&bytes, Some("plugins/weekly"), &mut Vec::new()).unwrap_err();
    assert!(
        matches!(error, PluginError::TooLarge(_)) && error.to_string().contains("files"),
        "answered {error}"
    );

    let big = vec![b'x'; MAX_PACKAGE_FILE_BYTES as usize + 1];
    let bytes = tarball(&[("repo/plugins/weekly/plugin.json", &big)]);
    let error =
        extract_archive_subdir(&bytes, Some("plugins/weekly"), &mut Vec::new()).unwrap_err();
    assert!(
        matches!(error, PluginError::TooLarge(_)),
        "answered {error}"
    );

    // Directories under the selected subdirectory count toward its entry
    // limit, like every other package entry.
    let mut builder = tar::Builder::new(Vec::new());
    for index in 0..MAX_PACKAGE_ENTRIES {
        append_directory(&mut builder, &format!("repo/plugins/weekly/dir-{index}/"));
    }
    append_file(&mut builder, "repo/plugins/weekly/plugin.json", b"{}");
    builder.finish().unwrap();
    let bytes = gzip(builder.into_inner().unwrap());
    let error =
        extract_archive_subdir(&bytes, Some("plugins/weekly"), &mut Vec::new()).unwrap_err();
    assert!(
        matches!(error, PluginError::TooLarge(_)) && error.to_string().contains("entries"),
        "answered {error}"
    );
}

#[test]
fn a_tarball_of_one_package_root_keeps_every_path() {
    // A package tarball has no wrapping directory, so nothing is stripped.
    let bytes = tarball(&[
        ("plugin.json", plugin_json("weekly.tools").as_bytes()),
        (
            "skills/summarize/SKILL.md",
            skill_md("summarize", "Report.").as_bytes(),
        ),
    ]);
    let mut skipped = Vec::new();

    let files = extract_archive(&bytes, &mut skipped).unwrap();

    assert_eq!(
        files.keys().map(String::as_str).collect::<Vec<_>>(),
        ["plugin.json", "skills/summarize/SKILL.md"]
    );
}

#[test]
fn refuses_a_path_that_leaves_the_plugin_root() {
    for name in [
        &b"../plugin.json"[..],
        &b"/etc/plugin.json"[..],
        &b"a/../../b"[..],
    ] {
        let bytes = raw_tarball(&[(name, b"{}")]);
        let mut skipped = Vec::new();

        let error = extract_archive(&bytes, &mut skipped).unwrap_err();

        assert!(
            matches!(error, PluginError::Escape(_)),
            "{} must be refused, answered {error}",
            String::from_utf8_lossy(name)
        );
        assert!(
            !error.to_string().contains("{}"),
            "no file contents in a report"
        );
    }
}

#[test]
fn skips_a_link_and_reports_it() {
    let mut builder = tar::Builder::new(Vec::new());
    let mut regular = tar::Header::new_gnu();
    regular.set_entry_type(tar::EntryType::Regular);
    regular.set_size(2);
    regular.set_mode(0o644);
    builder
        .append_data(&mut regular, "plugin.json", &b"{}"[..])
        .unwrap();
    for (kind, target) in [
        (tar::EntryType::Symlink, "../outside.md"),
        (tar::EntryType::Link, "plugin.json"),
    ] {
        let mut link = tar::Header::new_gnu();
        link.set_entry_type(kind);
        link.set_size(0);
        link.set_mode(0o777);
        builder.append_link(&mut link, "linked.md", target).unwrap();
    }
    builder.finish().unwrap();
    let bytes = gzip(builder.into_inner().unwrap());
    let mut skipped = Vec::new();

    let files = extract_archive(&bytes, &mut skipped).expect("a link is skipped, not fatal");

    assert_eq!(
        files.keys().map(String::as_str).collect::<Vec<_>>(),
        ["plugin.json"]
    );
    assert_eq!(skipped.len(), 2, "{skipped:?}");
    assert!(skipped.iter().all(|report| report.contains("linked.md")));
}

#[test]
fn refuses_a_package_of_too_many_files() {
    // One file past the limit is under the entry limit: it is the file
    // count, not the entry count, that must refuse this package.
    let entries: Vec<(String, &[u8])> = (0..MAX_PACKAGE_FILES + 1)
        .map(|index| (format!("file-{index}.md"), &b"x"[..]))
        .collect();
    let bytes = tarball(
        &entries
            .iter()
            .map(|(path, bytes)| (path.as_str(), *bytes))
            .collect::<Vec<_>>(),
    );
    let mut skipped = Vec::new();

    let error = extract_archive(&bytes, &mut skipped).unwrap_err();

    assert!(
        matches!(error, PluginError::TooLarge(_)) && error.to_string().contains("files"),
        "answered {error}"
    );
}

#[test]
fn refuses_a_file_larger_than_the_limit() {
    let big = vec![b'x'; MAX_PACKAGE_FILE_BYTES as usize + 1];
    let bytes = tarball(&[("plugin.json", &big)]);
    let mut skipped = Vec::new();

    let error = extract_archive(&bytes, &mut skipped).unwrap_err();

    assert!(
        matches!(error, PluginError::TooLarge(_)),
        "answered {error}"
    );
}

#[test]
fn refuses_a_tarball_that_would_expand_past_the_package_limit() {
    // Five mebibytes of one byte compresses to a few kilobytes, so the
    // uncompressed size is what refuses it, before it is read.
    let big = vec![0_u8; 5 * 1024 * 1024];
    let bytes = tarball(&[("bomb.bin", &big)]);

    assert!(
        bytes.len() < big.len() / 10,
        "the test archive is a compression bomb"
    );
    let mut skipped = Vec::new();
    let error = extract_archive(&bytes, &mut skipped).unwrap_err();

    assert!(
        matches!(error, PluginError::TooLarge(_)),
        "answered {error}"
    );
}

#[test]
fn refuses_a_package_of_too_many_entries() {
    // Empty directories are entries too, so a tarball of them is bounded.
    let mut builder = tar::Builder::new(Vec::new());
    for index in 0..MAX_PACKAGE_ENTRIES + 1 {
        let mut header = tar::Header::new_gnu();
        header.set_entry_type(tar::EntryType::Directory);
        header.set_size(0);
        header.set_mode(0o755);
        builder
            .append_data(&mut header, format!("dir-{index}/"), std::io::empty())
            .unwrap();
    }
    builder.finish().unwrap();
    let bytes = gzip(builder.into_inner().unwrap());
    let mut skipped = Vec::new();

    let error = extract_archive(&bytes, &mut skipped).unwrap_err();

    assert!(
        matches!(error, PluginError::TooLarge(_)) && error.to_string().contains("entries"),
        "answered {error}"
    );
}

#[test]
fn a_capped_reader_refuses_to_expand_past_its_cap() {
    use std::io::Read as _;

    let mut reader = CappedReader::new(std::io::repeat(b'x'), 16);
    let mut bytes = Vec::new();

    let error = reader.read_to_end(&mut bytes).unwrap_err();

    assert!(
        error
            .get_ref()
            .is_some_and(|cause| cause.is::<ArchiveTooLarge>()),
        "a read past the cap fails with the marker, answered {error}"
    );
    assert!(bytes.len() <= 16, "at most the cap is read");
}

#[test]
fn refuses_a_package_of_too_many_bytes() {
    // Forty-two files of the most one file may carry.
    let file = vec![b'x'; MAX_PACKAGE_FILE_BYTES as usize];
    let entries: Vec<(String, &[u8])> = (0..42)
        .map(|index| (format!("file-{index}.md"), file.as_slice()))
        .collect();
    let bytes = tarball(
        &entries
            .iter()
            .map(|(path, bytes)| (path.as_str(), *bytes))
            .collect::<Vec<_>>(),
    );
    let mut skipped = Vec::new();

    let error = extract_archive(&bytes, &mut skipped).unwrap_err();

    assert!(
        matches!(error, PluginError::TooLarge(_)) && error.to_string().contains("package"),
        "answered {error}"
    );
}

#[test]
fn refuses_bytes_that_are_not_a_gzipped_tarball() {
    let mut skipped = Vec::new();

    assert!(matches!(
        extract_archive(b"not an archive", &mut skipped),
        Err(PluginError::Archive(_))
    ));
    // A gzipped block that is no tar header fails the header checksum.
    assert!(matches!(
        extract_archive(&gzip(vec![b'a'; 1024]), &mut skipped),
        Err(PluginError::Archive(_))
    ));
}

#[test]
fn reads_a_directory_into_a_package() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("weekly");
    std::fs::create_dir_all(root.join("skills/summarize")).unwrap();
    std::fs::write(root.join("plugin.json"), plugin_json("weekly.tools")).unwrap();
    std::fs::write(
        root.join("skills/summarize/SKILL.md"),
        skill_md("summarize", "Report."),
    )
    .unwrap();
    let mut skipped = Vec::new();

    let files = read_directory(&root, &mut skipped).expect("a package directory reads");

    assert!(skipped.is_empty(), "{skipped:?}");
    assert_eq!(
        files.keys().map(String::as_str).collect::<Vec<_>>(),
        ["plugin.json", "skills/summarize/SKILL.md"]
    );
}

/// One directory path as the only entry the Admin allows.
fn allowed_entries(directory: &std::path::Path) -> Vec<String> {
    vec![
        directory
            .to_str()
            .expect("a tempdir path is text")
            .to_owned(),
    ]
}

#[cfg(target_os = "linux")]
#[test]
fn reads_a_directory_only_after_authorizing_its_root() {
    let dir = tempfile::tempdir().unwrap();
    let allowed = dir.path().join("packages");
    let root = allowed.join("weekly");
    std::fs::create_dir_all(root.join("skills/summarize")).unwrap();
    std::fs::write(root.join("plugin.json"), plugin_json("weekly.tools")).unwrap();
    std::fs::write(
        root.join("skills/summarize/SKILL.md"),
        skill_md("summarize", "Report."),
    )
    .unwrap();
    let mut skipped = Vec::new();

    let files = read_authorized_directory(&root, &allowed_entries(&allowed), &mut skipped)
        .expect("an allowed package directory reads");

    assert!(skipped.is_empty(), "{skipped:?}");
    assert_eq!(
        files.keys().map(String::as_str).collect::<Vec<_>>(),
        ["plugin.json", "skills/summarize/SKILL.md"]
    );
}

#[test]
fn refuses_a_directory_source_the_admin_does_not_allow() {
    let dir = tempfile::tempdir().unwrap();
    let allowed = dir.path().join("packages");
    let outside = dir.path().join("outside");
    std::fs::create_dir_all(&allowed).unwrap();
    std::fs::create_dir_all(&outside).unwrap();
    let entries = allowed_entries(&allowed);
    let mut skipped = Vec::new();

    // A directory outside the allowed root is refused.
    let error = read_authorized_directory(&outside, &entries, &mut skipped).unwrap_err();
    assert!(matches!(error, PluginError::NotAllowed(_)), "{error}");
    // A `..` traversal that resolves outside the allowed root is refused
    // after it is resolved, not by looking at the text.
    let escaped = allowed.join("..").join("outside");
    let error = read_authorized_directory(&escaped, &entries, &mut skipped).unwrap_err();
    assert!(matches!(error, PluginError::NotAllowed(_)), "{error}");
    // A directory that does not exist is a read error, not an allowed one.
    let error =
        read_authorized_directory(&dir.path().join("absent"), &entries, &mut skipped).unwrap_err();
    assert!(matches!(error, PluginError::Read(_)), "{error}");
}

#[cfg(unix)]
#[test]
fn refuses_a_symlinked_root_that_leaves_the_allowed_directory() {
    let dir = tempfile::tempdir().unwrap();
    let allowed = dir.path().join("packages");
    let outside = dir.path().join("outside");
    std::fs::create_dir_all(&allowed).unwrap();
    std::fs::create_dir_all(&outside).unwrap();
    let link = dir.path().join("linked");
    std::os::unix::fs::symlink(&outside, &link).unwrap();
    let mut skipped = Vec::new();

    let error =
        read_authorized_directory(&link, &allowed_entries(&allowed), &mut skipped).unwrap_err();

    assert!(matches!(error, PluginError::NotAllowed(_)), "{error}");
}

#[cfg(target_os = "linux")]
#[test]
fn reads_a_root_that_is_a_symlink_inside_the_allowed_directory() {
    let dir = tempfile::tempdir().unwrap();
    let allowed = dir.path().join("packages");
    let root = allowed.join("weekly");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("plugin.json"), plugin_json("weekly.tools")).unwrap();
    let link = allowed.join("linked-weekly");
    std::os::unix::fs::symlink(&root, &link).unwrap();
    let mut skipped = Vec::new();

    let files = read_authorized_directory(&link, &allowed_entries(&allowed), &mut skipped)
        .expect("a link inside the allowed directory is read as its target");

    assert_eq!(
        files.keys().map(String::as_str).collect::<Vec<_>>(),
        ["plugin.json"]
    );
}

#[cfg(unix)]
#[test]
fn a_symlink_in_a_package_directory_is_skipped_and_reported() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("plugin.json"), plugin_json("weekly.tools")).unwrap();
    std::os::unix::fs::symlink("/etc/passwd", dir.path().join("stolen.md")).unwrap();
    let mut skipped = Vec::new();

    let files = read_directory(dir.path(), &mut skipped).expect("a symlink is skipped, not fatal");

    assert_eq!(
        files.keys().map(String::as_str).collect::<Vec<_>>(),
        ["plugin.json"]
    );
    assert_eq!(skipped.len(), 1, "{skipped:?}");
    assert!(skipped[0].contains("stolen.md"), "{skipped:?}");
    assert!(skipped[0].contains("symbolic link"), "{skipped:?}");
}

#[cfg(target_os = "linux")]
#[test]
fn a_symlinked_component_is_skipped_and_not_followed() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::create_dir_all(root.join("real")).unwrap();
    std::fs::write(root.join("real/notes.md"), "notes").unwrap();
    std::os::unix::fs::symlink("real", root.join("link")).unwrap();
    let mut skipped = Vec::new();

    let files = read_authorized_directory(root, &allowed_entries(root), &mut skipped)
        .expect("a symlink is skipped, not followed");

    assert_eq!(
        files.keys().map(String::as_str).collect::<Vec<_>>(),
        ["real/notes.md"],
        "the link's target is read once, through its own name"
    );
    assert_eq!(skipped.len(), 1, "{skipped:?}");
    assert!(skipped[0].contains("link"), "{skipped:?}");
    assert!(skipped[0].contains("symbolic link"), "{skipped:?}");
}

#[cfg(target_os = "linux")]
#[test]
fn a_symlink_swapped_in_for_a_file_is_not_opened() {
    let dir = tempfile::tempdir().unwrap();
    let directory = std::fs::File::open(dir.path()).unwrap();
    std::fs::write(dir.path().join("report.md"), "report").unwrap();
    assert!(
        open_child_file(&directory, std::ffi::OsStr::new("report.md"), "report.md").is_ok(),
        "a regular file opens through its parent's descriptor"
    );
    // The metadata check saw a regular file; before it is opened the name
    // is replaced by a symlink. `O_NOFOLLOW` refuses that open instead of
    // reading the link's target.
    std::fs::remove_file(dir.path().join("report.md")).unwrap();
    std::os::unix::fs::symlink("/etc/passwd", dir.path().join("report.md")).unwrap();
    let error =
        open_child_file(&directory, std::ffi::OsStr::new("report.md"), "report.md").unwrap_err();
    assert!(matches!(error, PluginError::Read(_)), "answered {error}");
    assert!(
        error.to_string().contains("symbolic link"),
        "the refusal names the symlink, answered {error}"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn a_fifo_in_a_package_directory_is_skipped_and_reported() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::write(root.join("plugin.json"), plugin_json("weekly.tools")).unwrap();
    let status = std::process::Command::new("mkfifo")
        .arg(root.join("pipe"))
        .status()
        .expect("mkfifo runs");
    assert!(status.success(), "mkfifo creates a FIFO");
    let mut skipped = Vec::new();

    let files = read_authorized_directory(root, &allowed_entries(root), &mut skipped)
        .expect("a FIFO is skipped, not fatal");

    assert_eq!(
        files.keys().map(String::as_str).collect::<Vec<_>>(),
        ["plugin.json"]
    );
    assert_eq!(skipped.len(), 1, "{skipped:?}");
    assert!(skipped[0].contains("pipe"), "{skipped:?}");
    assert!(skipped[0].contains("not a regular file"), "{skipped:?}");
}

#[cfg(target_os = "linux")]
#[test]
fn refuses_a_fifo_supplied_as_the_source_root() {
    // The root is opened as a directory before anything is read from it, so
    // a FIFO names a refusal rather than blocking for a writer forever.
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("pipe");
    let status = std::process::Command::new("mkfifo")
        .arg(&root)
        .status()
        .expect("mkfifo runs");
    assert!(status.success(), "mkfifo creates a FIFO");
    let mut skipped = Vec::new();

    let error =
        read_authorized_directory(&root, &allowed_entries(dir.path()), &mut skipped).unwrap_err();

    assert!(matches!(error, PluginError::Read(_)), "answered {error}");
    assert!(
        error.to_string().contains("pipe"),
        "the refusal names the source, answered {error}"
    );
}

#[cfg(not(target_os = "linux"))]
#[test]
fn refuses_a_directory_source_on_a_platform_that_is_not_linux() {
    // Every platform other than Linux, macOS among them: the install path
    // refuses a directory before it opens anything, and points at the
    // repository source that installs the same package.
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("plugin.json"), plugin_json("weekly.tools")).unwrap();
    let mut skipped = Vec::new();

    let error = read_authorized_directory(dir.path(), &allowed_entries(dir.path()), &mut skipped)
        .unwrap_err();

    assert!(matches!(error, PluginError::Read(_)), "answered {error}");
    let report = error.to_string();
    assert!(
        report.contains("supported only on Linux"),
        "the refusal names the platform limit, answered {report}"
    );
    assert!(
        report.contains("repository source"),
        "the refusal names the source that works, answered {report}"
    );
}

#[test]
fn refuses_a_directory_past_a_limit() {
    let files = tempfile::tempdir().unwrap();
    for index in 0..MAX_PACKAGE_FILES + 1 {
        std::fs::write(files.path().join(format!("file-{index}.md")), "x").unwrap();
    }
    let mut skipped = Vec::new();

    // A directory of one file past the file limit is refused for its
    // files, even though its entries are below the entry limit.
    let error = read_directory(files.path(), &mut skipped).unwrap_err();
    assert!(
        matches!(error, PluginError::TooLarge(_)) && error.to_string().contains("files"),
        "answered {error}"
    );

    // Empty directories are entries too, so a tree of them is refused for
    // its entries, even though it holds no file.
    let directories = tempfile::tempdir().unwrap();
    for index in 0..MAX_PACKAGE_ENTRIES + 1 {
        std::fs::create_dir(directories.path().join(format!("dir-{index}"))).unwrap();
    }
    let error = read_directory(directories.path(), &mut skipped).unwrap_err();
    assert!(
        matches!(error, PluginError::TooLarge(_)) && error.to_string().contains("entries"),
        "answered {error}"
    );

    let big = tempfile::tempdir().unwrap();
    for index in 0..42 {
        std::fs::write(
            big.path().join(format!("file-{index}.md")),
            vec![b'x'; MAX_PACKAGE_FILE_BYTES as usize],
        )
        .unwrap();
    }

    assert!(matches!(
        read_directory(big.path(), &mut skipped),
        Err(PluginError::TooLarge(_))
    ));
}

#[test]
fn refuses_a_huge_local_file_without_reading_it() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("plugin.json"), plugin_json("weekly.tools")).unwrap();
    std::fs::write(
        dir.path().join("huge.md"),
        vec![b'x'; MAX_PACKAGE_FILE_BYTES as usize + 1],
    )
    .unwrap();
    let mut skipped = Vec::new();

    let error = read_directory(dir.path(), &mut skipped).unwrap_err();

    assert!(
        matches!(error, PluginError::TooLarge(_)),
        "answered {error}"
    );
}

#[test]
fn refuses_a_path_that_is_not_a_directory() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("plugin.json");
    std::fs::write(&file, plugin_json("weekly.tools")).unwrap();
    let mut skipped = Vec::new();

    assert!(matches!(
        read_directory(&file, &mut skipped),
        Err(PluginError::Read(_))
    ));
    assert!(matches!(
        read_directory(&dir.path().join("absent"), &mut skipped),
        Err(PluginError::Read(_))
    ));
}

/// One repository source at the test commit.
fn repository(url: &str) -> Source {
    Source::Repository {
        url: url.to_owned(),
        commit: COMMIT.to_owned(),
        subdir: None,
    }
}

/// The test deployment's outbound policy: private endpoints admitted.
fn permissive() -> crate::SecurityPolicy {
    crate::SecurityPolicy::default()
}

#[test]
fn authorizes_a_directory_source_at_or_below_an_allowed_directory() {
    let dir = tempfile::tempdir().unwrap();
    let allowed = dir.path().join("packages");
    let package = allowed.join("weekly");
    std::fs::create_dir_all(&package).unwrap();
    std::fs::create_dir(dir.path().join("packages-other")).unwrap();
    std::fs::create_dir(dir.path().join("outside")).unwrap();
    let allowed_entry = allowed.to_str().unwrap().to_owned();

    // The allowed directory itself and a package below it are allowed.
    assert!(
        authorize_source(
            &Source::Directory {
                path: allowed.clone()
            },
            std::slice::from_ref(&allowed_entry)
        )
        .is_ok()
    );
    assert!(
        authorize_source(
            &Source::Directory {
                path: package.clone()
            },
            std::slice::from_ref(&allowed_entry)
        )
        .is_ok()
    );
    // A sibling whose name only starts with the allowed path is not below
    // it: the comparison is on a path-component boundary.
    assert!(matches!(
        authorize_source(
            &Source::Directory {
                path: dir.path().join("packages-other")
            },
            std::slice::from_ref(&allowed_entry)
        ),
        Err(PluginError::NotAllowed(_))
    ));
    // A `..` traversal that resolves outside the allowed directory is
    // refused after it is resolved, not by looking at the text.
    let escaped = Source::Directory {
        path: package.join("..").join("..").join("outside"),
    };
    assert!(matches!(
        authorize_source(&escaped, std::slice::from_ref(&allowed_entry)),
        Err(PluginError::NotAllowed(_))
    ));
    // A missing allowed entry is an error for that entry only; another
    // entry may still match.
    let missing = dir.path().join("absent").to_str().unwrap().to_owned();
    assert!(
        authorize_source(
            &Source::Directory {
                path: package.clone()
            },
            &[missing.clone(), allowed_entry.clone()]
        )
        .is_ok()
    );
    assert!(matches!(
        authorize_source(
            &Source::Directory {
                path: package.clone()
            },
            &[missing]
        ),
        Err(PluginError::NotAllowed(_))
    ));
    // A URL entry is a repository entry, never a directory entry.
    assert!(matches!(
        authorize_source(
            &Source::Directory {
                path: package.clone()
            },
            &["https://github.com/acme/".to_owned()]
        ),
        Err(PluginError::NotAllowed(_))
    ));
}

#[cfg(unix)]
#[test]
fn a_symlink_at_the_source_root_is_resolved_before_it_is_allowed() {
    let dir = tempfile::tempdir().unwrap();
    let allowed = dir.path().join("packages");
    let package = allowed.join("weekly");
    std::fs::create_dir_all(&package).unwrap();
    let outside = dir.path().join("outside");
    std::fs::create_dir(&outside).unwrap();
    let allowed_entry = allowed.to_str().unwrap().to_owned();

    // A root that is a symlink inside the allowed directory is read as its
    // target, which is below the allowed directory.
    let inside_link = dir.path().join("inside-link");
    std::os::unix::fs::symlink(&package, &inside_link).unwrap();
    assert!(
        authorize_source(
            &Source::Directory { path: inside_link },
            std::slice::from_ref(&allowed_entry)
        )
        .is_ok()
    );

    // A root that resolves outside the allowed directory is refused.
    let outside_link = dir.path().join("outside-link");
    std::os::unix::fs::symlink(&outside, &outside_link).unwrap();
    assert!(matches!(
        authorize_source(&Source::Directory { path: outside_link }, &[allowed_entry]),
        Err(PluginError::NotAllowed(_))
    ));
}

#[test]
fn authorizes_a_repository_source_at_or_below_an_allowed_url() {
    let source = repository("https://github.com/acme/reports");
    for allowed in [
        "https://github.com/",
        "https://github.com/acme",
        "https://github.com/acme/",
        "https://github.com/acme/reports",
    ] {
        assert!(
            authorize_source(&source, &[allowed.to_owned()]).is_ok(),
            "{allowed} allows the source"
        );
    }
    for allowed in [
        // A path-component boundary, not a raw prefix.
        "https://github.com/acmex/",
        // A different scheme, host, or port is a different origin.
        "http://github.com/acme/",
        "https://gitlab.com/acme/",
        "https://github.com:8443/acme/",
        // User information, a query string, and a fragment never name an
        // allowed prefix.
        "https://someone:secret@github.com/acme/",
        "https://github.com/acme/?access_token=supersecret",
        "https://github.com/acme/#fragment",
        // A path entry is not a URL entry.
        "/srv/neha-packages",
    ] {
        assert!(
            authorize_source(&source, &[allowed.to_owned()]).is_err(),
            "{allowed} must not allow the source"
        );
    }

    // A source URL that carries user information is refused, and the
    // refusal does not repeat the secret.
    let secret = repository("https://someone:secret@github.com/acme/reports");
    let error = authorize_source(&secret, &["https://github.com/acme/".to_owned()]).unwrap_err();
    assert!(matches!(error, PluginError::NotAllowed(_)), "{error}");
    assert!(!error.to_string().contains("secret"), "{error}");
    // A non-loopback HTTP source is not one this Space fetches.
    assert!(
        authorize_source(
            &repository("http://example.com/acme/reports"),
            &["http://example.com/acme/".to_owned()]
        )
        .is_err()
    );
}

#[test]
fn authorizes_a_subdirectory_source_by_its_repository_url() {
    let source = Source::Repository {
        url: "https://github.com/acme/reports".to_owned(),
        commit: COMMIT.to_owned(),
        subdir: Some("plugins/weekly".to_owned()),
    };
    // Authorization stays on the repository URL: the subdirectory is inside
    // the archive the allowed URL already covers.
    assert!(
        authorize_source(&source, &["https://github.com/acme/".to_owned()]).is_ok(),
        "the repository's allowed prefix covers a package in its subdirectory"
    );
    assert!(matches!(
        authorize_source(&source, &["https://github.com/other/".to_owned()]),
        Err(PluginError::NotAllowed(_))
    ));
    // The subdirectory does not move the archive address.
    assert_eq!(
        repository_archive_url(&source).unwrap().as_str(),
        format!("https://github.com/acme/reports/archive/{COMMIT}.tar.gz")
    );
}

#[test]
fn names_the_archive_of_a_repository_source() {
    let source = repository("https://github.com/acme/reports/");
    let address = repository_archive_url(&source).unwrap();

    assert_eq!(
        address.as_str(),
        format!("https://github.com/acme/reports/archive/{COMMIT}.tar.gz")
    );
    // The commit is the archive path's last segment, not text appended to
    // a serialized URL.
    let expected = format!("{COMMIT}.tar.gz");
    assert_eq!(
        address.path_segments().unwrap().next_back(),
        Some(expected.as_str())
    );
    assert!(address.query().is_none());
    assert!(address.fragment().is_none());
    assert!(matches!(
        repository_archive_url(&Source::Directory {
            path: std::path::PathBuf::from("/srv/weekly")
        }),
        Err(PluginError::NotFetched)
    ));
}

#[test]
fn builds_the_archive_path_from_the_urls_segments() {
    // A source built by hand may carry a query; the archive address is
    // built from the URL's parsed path, so the commit stays the last
    // segment and no query survives.
    let source = repository("https://github.com/acme/reports?ref=main");
    let address = repository_archive_url(&source).unwrap();

    assert_eq!(
        address.as_str(),
        format!("https://github.com/acme/reports/archive/{COMMIT}.tar.gz")
    );
    let expected = format!("{COMMIT}.tar.gz");
    assert_eq!(
        address.path_segments().unwrap().next_back(),
        Some(expected.as_str())
    );
    assert!(address.query().is_none());
}

#[test]
fn reads_an_installed_package_from_its_published_directory() {
    let directory = tempfile::tempdir().expect("a temporary directory");
    std::fs::write(directory.path().join("plugin.json"), plugin_json("weekly"))
        .expect("the manifest is written");
    let mut skipped = Vec::new();

    let files = read_installed_package(directory.path(), &mut skipped)
        .expect("the published package reads");

    assert_eq!(
        files.get("plugin.json"),
        Some(&plugin_json("weekly").into_bytes())
    );
    assert!(skipped.is_empty(), "{skipped:?}");
    assert_eq!(validate(&files).unwrap().manifest.name, "weekly");
}

/// Serves one scripted archive fetch.
async fn archive_server() -> String {
    use axum::extract::Path;
    use axum::http::header::LOCATION;
    use axum::http::{HeaderValue, StatusCode};
    use axum::response::Response;
    use axum::routing::get;
    use axum::{Router, body::Body};

    let app = Router::new().route(
        "/{*name}",
        get(|Path(name): Path<String>| async move {
            let route = name.split('/').next().unwrap_or_default();
            // One route answers late, so a fetch's total timeout can be
            // observed without a long test.
            if route == "slow" {
                tokio::time::sleep(std::time::Duration::from_millis(250)).await;
            }
            let (status, headers) = match route {
                "ok" | "slow" => (StatusCode::OK, Vec::new()),
                "one" => (StatusCode::FOUND, vec![(LOCATION, "/two")]),
                "two" => (StatusCode::SEE_OTHER, vec![(LOCATION, "/three")]),
                "three" => (StatusCode::TEMPORARY_REDIRECT, vec![(LOCATION, "/ok")]),
                "loop" => (StatusCode::FOUND, vec![(LOCATION, "/loop")]),
                "away" => (
                    StatusCode::FOUND,
                    vec![(LOCATION, "http://deploy.example.com/archive/abc.tar.gz")],
                ),
                "nowhere" => (StatusCode::FOUND, Vec::new()),
                "big" => (StatusCode::OK, Vec::new()),
                _ => (StatusCode::NOT_FOUND, Vec::new()),
            };
            let body = if route == "big" {
                Body::from(vec![0u8; MAX_PACKAGE_BYTES as usize + 1])
            } else if route == "ok" || route == "slow" {
                Body::from(tarball(&[(
                    "plugin.json",
                    plugin_json("weekly.tools").as_bytes(),
                )]))
            } else {
                Body::empty()
            };
            let mut response = Response::builder().status(status);
            for (name, value) in headers {
                response = response.header(name, HeaderValue::from_static(value));
            }

            response.body(body).unwrap()
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    format!("http://{address}")
}

#[tokio::test]
async fn fetches_the_archive_of_a_repository_source() {
    let server = archive_server().await;
    let source = parse_source(&format!("{server}/ok@{COMMIT}")).unwrap();
    let allowed = [server.clone()];

    let bytes = fetch_archive(&source, &allowed, &permissive())
        .await
        .expect("an archive fetches");

    let mut skipped = Vec::new();
    let files = extract_archive(&bytes, &mut skipped).unwrap();
    assert_eq!(
        files.keys().map(String::as_str).collect::<Vec<_>>(),
        ["plugin.json"]
    );
}

#[tokio::test]
async fn follows_three_redirects_and_no_more() {
    let server = archive_server().await;
    let allowed = [server.clone()];
    let source = parse_source(&format!("{server}/ok@{COMMIT}")).unwrap();
    let redirected = repository(&format!("{server}/one"));
    let looped = repository(&format!("{server}/loop"));

    assert_eq!(
        fetch_archive(&redirected, &allowed, &permissive())
            .await
            .unwrap(),
        fetch_archive(&source, &allowed, &permissive())
            .await
            .unwrap(),
        "three redirects are followed"
    );
    assert!(matches!(
        fetch_archive(&looped, &allowed, &permissive()).await,
        Err(PluginError::Fetch(_))
    ));
}

#[tokio::test]
async fn fetches_a_redirect_only_within_the_allowed_urls() {
    let server = archive_server().await;
    // The source and every redirect answer an allowed prefix, so the chain
    // to `/ok` is followed.
    let allowed = [
        format!("{server}/one"),
        format!("{server}/two"),
        format!("{server}/three"),
        format!("{server}/ok"),
    ];
    let bytes = fetch_archive(
        &repository(&format!("{server}/one")),
        &allowed,
        &permissive(),
    )
    .await
    .expect("every redirect is below an allowed URL");
    let mut skipped = Vec::new();
    extract_archive(&bytes, &mut skipped).expect("the fetched archive unpacks");

    // A redirect outside the allowed prefix is refused before it is
    // followed, even on the same origin.
    let error = fetch_archive(
        &repository(&format!("{server}/one")),
        &[format!("{server}/one")],
        &permissive(),
    )
    .await
    .unwrap_err();
    assert!(
        matches!(error, PluginError::NotAllowed(_)),
        "answered {error}"
    );

    // A redirect to a different origin is refused as well.
    let error = fetch_archive(
        &repository(&format!("{server}/away")),
        &[server],
        &permissive(),
    )
    .await
    .unwrap_err();
    assert!(
        matches!(error, PluginError::NotAllowed(_) | PluginError::Fetch(_)),
        "answered {error}"
    );
}

#[tokio::test]
async fn refuses_what_a_fetch_may_not_answer() {
    let server = archive_server().await;
    let allowed = [server.clone()];
    for url in [
        format!("{server}/nowhere"),
        format!("{server}/absent"),
        format!("{server}/away"),
        "http://deploy.example.com/weekly".to_owned(),
    ] {
        let error = fetch_archive(&repository(&url), &allowed, &permissive())
            .await
            .unwrap_err();
        assert!(
            matches!(error, PluginError::Fetch(_) | PluginError::NotAllowed(_)),
            "answered {error}"
        );
    }

    // A source no allowed URL covers is refused before any request.
    let error = fetch_archive(
        &repository(&format!("{server}/ok")),
        &[format!("{server}/absent")],
        &permissive(),
    )
    .await
    .unwrap_err();
    assert!(
        matches!(error, PluginError::NotAllowed(_)),
        "answered {error}"
    );

    let big = repository(&format!("{server}/big"));
    assert!(matches!(
        fetch_archive(&big, &allowed, &permissive()).await,
        Err(PluginError::TooLarge(_))
    ));
}

#[tokio::test]
async fn an_archive_fetch_times_out() {
    let server = archive_server().await;
    let allowed = [server.clone()];
    let source = repository(&format!("{server}/slow"));

    let error = fetch_archive_within(&source, &allowed, &permissive(), Duration::from_millis(50))
        .await
        .unwrap_err();

    assert!(matches!(error, PluginError::Fetch(_)), "answered {error}");
}

#[tokio::test]
async fn a_directory_source_is_not_fetched() {
    let dir = tempfile::tempdir().unwrap();

    assert!(matches!(
        fetch_archive(
            &Source::Directory {
                path: dir.path().to_owned()
            },
            &[],
            &permissive()
        )
        .await,
        Err(PluginError::NotFetched)
    ));
}

#[tokio::test]
async fn an_archive_fetch_obeys_the_deployment_outbound_policy() {
    let server = archive_server().await;
    let allowed = [server.clone()];
    let source = repository(&format!("{server}/ok"));
    let strict = crate::SecurityPolicy {
        allow_private_endpoints: false,
        ..permissive()
    };

    let error = fetch_archive(&source, &allowed, &strict).await.unwrap_err();

    assert!(
        matches!(&error, PluginError::Fetch(reason) if reason.contains("will not reach")),
        "answered {error}"
    );
}

#[test]
fn directory_authorization_does_not_probe_filesystem_when_no_directory_sources_are_allowed() {
    let dir = tempfile::tempdir().unwrap();
    let existing = dir.path().join("exists");
    std::fs::create_dir_all(&existing).unwrap();
    let absent = dir.path().join("does-not-exist");

    for allowed in [
        Vec::<String>::new(),
        vec!["https://github.com/acme/".to_owned()],
        vec![dir.path().join("missing-root").display().to_string()],
    ] {
        for path in [&existing, &absent] {
            let source = Source::Directory {
                path: path.to_path_buf(),
            };
            assert!(
                matches!(
                    authorize_source(&source, &allowed),
                    Err(PluginError::NotAllowed(_))
                ),
                "authorize_source must return NotAllowed without probing {}",
                path.display()
            );
            let mut skipped = Vec::new();
            assert!(
                matches!(
                    read_authorized_directory(path, &allowed, &mut skipped),
                    Err(PluginError::NotAllowed(_))
                ),
                "read_authorized_directory must return NotAllowed without probing {}",
                path.display()
            );
        }
    }
}

#[test]
fn a_tarball_with_a_pax_size_past_the_file_limit_is_refused() {
    let oversized = super::MAX_PACKAGE_FILE_BYTES + 1;
    let pax_record = format!("size={oversized}\n");
    let pax_len = pax_record.len();
    // Compute total PAX record length `len key=value\n` including the length digits and space.
    let mut total = pax_len + 2;
    loop {
        let candidate = format!("{total} {pax_record}");
        if candidate.len() == total {
            break;
        }
        total = candidate.len();
    }
    let pax_payload = format!("{total} {pax_record}");
    let mut tar_bytes = Vec::new();
    {
        let mut builder = tar::Builder::new(&mut tar_bytes);
        let mut pax_header = tar::Header::new_ustar();
        pax_header.set_entry_type(tar::EntryType::XHeader);
        pax_header.set_size(pax_payload.len() as u64);
        pax_header.set_mode(0o644);
        pax_header.set_path("PaxHeaders/huge.txt").unwrap();
        pax_header.set_cksum();
        builder.append(&pax_header, pax_payload.as_bytes()).unwrap();

        // Raw tar header declares size 0 while PAX declares > MAX_PACKAGE_FILE_BYTES.
        let mut file_header = tar::Header::new_ustar();
        file_header.set_entry_type(tar::EntryType::Regular);
        file_header.set_size(0);
        file_header.set_mode(0o644);
        file_header.set_path("pkg/huge.txt").unwrap();
        file_header.set_cksum();
        builder.append(&file_header, &[][..]).unwrap();
        builder.finish().unwrap();
    }
    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    std::io::Write::write_all(&mut encoder, &tar_bytes).unwrap();
    let gz = encoder.finish().unwrap();

    let mut skipped = Vec::new();
    let error = extract_archive(&gz, &mut skipped).unwrap_err();
    assert!(
        matches!(error, PluginError::TooLarge(_)),
        "PAX size override past MAX_PACKAGE_FILE_BYTES must be rejected as TooLarge, got {error}"
    );
}
