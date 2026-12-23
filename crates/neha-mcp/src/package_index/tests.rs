use std::time::{Duration, Instant};

use neha::time::Timestamp;
use serde_json::json;

use crate::plugins::{index_source_identity, repository_source_identity};

use super::{
    CachedIndex, INDEX_CACHE_TTL, IndexDocument, IndexIcon, IndexPayload, InlineMcpServer,
    InstalledPackage, MAX_BROWSE_PACKAGES, MAX_ICON_BYTES, MAX_ICON_FETCHES, MAX_ICON_TOTAL_BYTES,
    MAX_INDEX_PACKAGES, PackageIndexCache, base_key, base_parts, browse, builtin_digest,
    builtin_update_needed, fetch_index, parse_base, parse_document, resolve_archive,
    resolve_icons_within,
};

/// A digest an index may name.
const SHA: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

/// The validated form of one valid package entry.
fn valid_package(name: &str) -> IndexDocument {
    parse_document(&document(1, vec![package(name)])).unwrap()
}

/// One package entry as an index document writes it.
fn package(name: &str) -> serde_json::Value {
    json!({
        "name": name,
        "version": "1.2.0",
        "description": "Weekly reports.",
        "category": "productivity",
        "keywords": ["reports", "weekly"],
        "archive": "packages/reports-1.2.0.tar.gz",
        "sha256": SHA,
    })
}

/// One document's bytes.
fn document(version: u32, packages: Vec<serde_json::Value>) -> Vec<u8> {
    serde_json::to_vec(&json!({"version": version, "packages": packages})).unwrap()
}

/// Reads one document built from `packages`.
fn parse(version: u32, packages: Vec<serde_json::Value>) -> Result<IndexDocument, String> {
    parse_document(&document(version, packages))
}

#[test]
fn a_valid_index_names_its_packages() {
    let parsed = parse(1, vec![package("reports")]).unwrap();

    assert_eq!(parsed.version, 1);
    assert_eq!(parsed.packages.len(), 1);
    let package = &parsed.packages[0];
    assert_eq!(package.name, "reports");
    assert_eq!(package.version.as_deref(), Some("1.2.0"));
    assert_eq!(package.description.as_deref(), Some("Weekly reports."));
    assert_eq!(package.category.as_deref(), Some("productivity"));
    assert_eq!(package.keywords, ["reports", "weekly"]);
    assert_eq!(
        package.payload,
        IndexPayload::Archive {
            archive: "packages/reports-1.2.0.tar.gz".to_owned(),
            sha256: SHA.to_owned(),
        }
    );
    assert_eq!(package.icon, None);
    assert_eq!(package.homepage, None);
}

#[test]
fn an_absent_optional_field_reads_as_none() {
    let parsed = parse(
        1,
        vec![json!({
            "name": "reports",
            "archive": "reports.tar.gz",
            "sha256": SHA,
        })],
    )
    .unwrap();

    let package = &parsed.packages[0];
    assert_eq!(package.version, None);
    assert_eq!(package.description, None);
    assert_eq!(package.category, None);
    assert!(package.keywords.is_empty());
    assert!(matches!(
        package.payload,
        IndexPayload::Archive { ref archive, ref sha256 }
            if archive == "reports.tar.gz" && sha256 == SHA
    ));
}

#[test]
fn another_document_version_makes_the_index_unavailable() {
    for version in [0_u32, 3] {
        let error = parse(version, vec![package("reports")]).unwrap_err();

        assert!(error.contains("version"), "{error}");
    }
}

#[test]
fn a_duplicate_name_makes_the_index_unavailable() {
    let error = parse(1, vec![package("reports"), package("reports")]).unwrap_err();

    assert!(error.contains("reports"), "{error}");
    assert!(error.contains("more than once"), "{error}");
}

#[test]
fn an_index_entry_must_name_a_package_relative_archive() {
    for archive in [
        "",
        "/packages/reports.tar.gz",
        "../reports.tar.gz",
        "packages/../reports.tar.gz",
        "https://evil.example.com/reports.tar.gz",
        "//evil.example.com/reports.tar.gz",
        "ftp://evil.example.com/reports.tar.gz",
        "packages\\reports.tar.gz",
        "packages/reports.tar.gz?download=1",
        "packages/reports.tar.gz#frag",
        &"a".repeat(513),
    ] {
        let mut entry = package("reports");
        entry["archive"] = json!(archive);

        let error = parse(1, vec![entry]).unwrap_err();

        assert!(
            error.contains("reports") && error.contains("archive"),
            "{archive:?}: {error}"
        );
    }
}

#[test]
fn an_index_entry_must_carry_a_lowercase_digest() {
    for sha256 in [
        "A".repeat(64),
        "a".repeat(63),
        "a".repeat(65),
        "g".repeat(64),
        String::new(),
    ] {
        let mut entry = package("reports");
        entry["sha256"] = json!(sha256);

        let error = parse(1, vec![entry]).unwrap_err();

        assert!(error.contains("digest"), "{sha256:?}: {error}");
    }
}

#[test]
fn an_index_entry_is_bounded() {
    let long = "x".repeat(65);
    let cases: Vec<(&str, serde_json::Value)> = vec![
        ("name", json!("")),
        ("name", json!(long)),
        ("name", json!("a\u{7}b")),
        ("version", json!("1".repeat(129))),
        ("description", json!("x".repeat(1001))),
        ("description", json!("a\nb")),
        ("category", json!("x".repeat(65))),
        (
            "keywords",
            json!(["a", "b", "c", "d", "e", "f", "g", "h", "i", "j", "k"]),
        ),
        ("keywords", json!(["x".repeat(33)])),
        ("keywords", json!([""])),
    ];
    for (field, value) in cases {
        let mut entry = package("reports");
        entry[field] = value;

        assert!(
            parse(1, vec![entry]).is_err(),
            "an entry with an invalid {field} must be refused"
        );
    }
}

#[test]
fn an_index_names_at_most_the_package_limit() {
    let packages = |count: usize| {
        (0..count)
            .map(|index| package(&format!("reports-{index}")))
            .collect::<Vec<_>>()
    };

    assert!(parse(1, packages(MAX_INDEX_PACKAGES)).is_ok());
    let error = parse(1, packages(MAX_INDEX_PACKAGES + 1)).unwrap_err();
    assert!(error.contains(&MAX_INDEX_PACKAGES.to_string()), "{error}");
}

#[test]
fn an_index_document_is_closed() {
    let mut entry = package("reports");
    entry["homepage"] = json!("https://example.com/reports");
    assert!(parse(1, vec![entry]).is_err(), "an unknown entry field");

    let error = parse_document(
        &serde_json::to_vec(&json!({"version": 1, "packages": [], "count": 0})).unwrap(),
    )
    .unwrap_err();
    assert!(error.contains("JSON"), "{error}");
}

#[test]
fn an_index_base_is_https_without_a_query_or_fragment() {
    for (raw, normalized) in [
        (
            "https://packages.example.com",
            "https://packages.example.com",
        ),
        (
            "https://packages.example.com/",
            "https://packages.example.com",
        ),
        (
            "https://packages.example.com/team///",
            "https://packages.example.com/team",
        ),
        (
            "https://packages.example.com:8443/team",
            "https://packages.example.com:8443/team",
        ),
        ("http://127.0.0.1:8099/", "http://127.0.0.1:8099"),
        ("http://localhost:8099/index", "http://localhost:8099/index"),
        ("http://[::1]:8099", "http://[::1]:8099"),
    ] {
        assert_eq!(parse_base(raw).unwrap(), normalized, "{raw}");
    }

    for raw in [
        "",
        "not a URL",
        "packages.example.com",
        "ftp://packages.example.com",
        "http://packages.example.com",
        "https://packages.example.com?download=1",
        "https://packages.example.com/#index",
        "https://",
        &format!("https://packages.example.com/{}", "a".repeat(2048)),
    ] {
        assert!(parse_base(raw).is_err(), "{raw}");
    }
    assert!(
        parse_base("https://packages.example.com/a\nb").is_err(),
        "a control character"
    );
}

#[test]
fn an_archive_resolves_below_its_base() {
    for (base, archive, expected) in [
        (
            "https://packages.example.com",
            "packages/reports-1.2.0.tar.gz",
            "https://packages.example.com/packages/reports-1.2.0.tar.gz",
        ),
        (
            "https://packages.example.com/team",
            "packages/reports.tar.gz",
            "https://packages.example.com/team/packages/reports.tar.gz",
        ),
        (
            "https://packages.example.com:8443/team/",
            "reports.tar.gz",
            "https://packages.example.com:8443/team/reports.tar.gz",
        ),
        (
            "http://127.0.0.1:8099",
            "reports.tar.gz",
            "http://127.0.0.1:8099/reports.tar.gz",
        ),
        (
            "http://localhost:8099/registry",
            "packages/a.tar.gz",
            "http://localhost:8099/registry/packages/a.tar.gz",
        ),
    ] {
        assert_eq!(resolve_archive(base, archive).unwrap().as_str(), expected);
    }
}

#[test]
fn an_archive_may_not_leave_its_base() {
    for archive in [
        "",
        "/packages/reports.tar.gz",
        "//evil.example.com/reports.tar.gz",
        "https://evil.example.com/reports.tar.gz",
        "../reports.tar.gz",
        "packages/../reports.tar.gz",
        "..",
        "packages/reports.tar.gz?download=1",
        "packages/reports.tar.gz#frag",
        "packages\\reports.tar.gz",
        &"a".repeat(513),
    ] {
        assert!(
            resolve_archive("https://packages.example.com/team", archive).is_err(),
            "{archive:?}"
        );
    }
    for base in [
        "http://packages.example.com",
        "ftp://packages.example.com",
        "not a base",
    ] {
        assert!(
            resolve_archive(base, "packages/reports.tar.gz").is_err(),
            "{base}"
        );
    }
}

/// A cache with the given entries already read at `fetched_at`.
fn cache_with(entries: &[(&str, IndexDocument, Instant)]) -> PackageIndexCache {
    let cache = PackageIndexCache::default();
    let mut inner = cache.inner.lock().unwrap();
    for (base, document, fetched_at) in entries {
        inner.insert(
            (*base).to_owned(),
            CachedIndex {
                fetched_at: *fetched_at,
                fetched_at_wall: Timestamp::from_microseconds(1_000_000).unwrap(),
                document: document.clone(),
            },
        );
    }
    drop(inner);

    cache
}

#[tokio::test]
async fn a_fresh_cached_index_is_served_without_a_fetch() {
    // The base is not a URL, so any attempt to fetch it fails: a served
    // answer proves the cache answered.
    let base = "a base no URL names";
    let document = valid_package("reports");
    let cache = cache_with(&[(base, document.clone(), Instant::now())]);

    let (served, fetched_at) = cache
        .document(base, false, crate::SecurityPolicy::default())
        .await
        .unwrap();

    assert_eq!(served, document);
    assert_eq!(
        fetched_at,
        Some(Timestamp::from_microseconds(1_000_000).unwrap())
    );
}

#[tokio::test]
async fn a_stale_cached_index_is_read_again() {
    let base = "a base no URL names";
    let stale = Instant::now()
        .checked_sub(INDEX_CACHE_TTL + Duration::from_secs(1))
        .unwrap();
    let cache = cache_with(&[(base, valid_package("reports"), stale)]);

    assert!(
        cache
            .document(base, false, crate::SecurityPolicy::default())
            .await
            .is_err()
    );
    assert!(
        cache.inner.lock().unwrap().contains_key(base),
        "a failed fetch leaves the cached answer alone"
    );
}

#[tokio::test]
async fn a_refresh_reads_the_index_again() {
    let base = "a base no URL names";
    let cache = cache_with(&[(base, valid_package("reports"), Instant::now())]);

    assert!(
        cache
            .document(base, true, crate::SecurityPolicy::default())
            .await
            .is_err(),
        "a refresh asks the index, and this base cannot be fetched"
    );
    assert!(cache.inner.lock().unwrap().contains_key(base));
}

#[tokio::test]
async fn browsing_keeps_configured_order_and_merges_the_indexes_that_answered() {
    let mut documented = package("alpha");
    documented["description"] = json!("x".repeat(350));
    let ready = parse(1, vec![documented, package("beta")]).unwrap();
    let cache = cache_with(&[("a base no URL names", ready, Instant::now())]);
    let indexes = ["not a base".to_owned(), "a base no URL names".to_owned()];

    let installed = [InstalledPackage {
        name: "beta".to_owned(),
        version: Some("1.0.0".to_owned()),
        digest: "a".repeat(64),
        source: "https://example.com/beta.tar.gz".to_owned(),
        source_identity: None,
    }];
    let page = browse(
        &indexes,
        &[],
        &cache,
        &installed,
        false,
        &[],
        false,
        crate::SecurityPolicy::default(),
    )
    .await;

    assert_eq!(page.indexes.len(), 2);
    assert_eq!(page.indexes[0].url, "not a base");
    assert_eq!(page.indexes[0].state, "unavailable");
    assert!(page.indexes[0].error.is_some());
    assert_eq!(page.indexes[0].fetched_at, None);
    assert_eq!(page.indexes[1].url, "a base no URL names");
    assert_eq!(page.indexes[1].state, "ready");
    assert_eq!(page.indexes[1].error, None);
    assert!(page.indexes[1].fetched_at.is_some());

    assert_eq!(page.packages.len(), 2);
    assert_eq!(page.packages[0].index, 1);
    assert_eq!(page.packages[0].name, "alpha");
    assert!(!page.packages[0].installed);
    let description = page.packages[0].description.as_deref().unwrap();
    assert_eq!(description.chars().count(), 301, "{description}");
    assert!(description.ends_with('…'), "{description}");
    assert_eq!(page.packages[1].name, "beta");
    assert!(page.packages[1].installed);
}

#[tokio::test]
async fn browsing_caps_the_packages_it_shows() {
    let packages = |prefix: &str| {
        (0..MAX_INDEX_PACKAGES)
            .map(|index| package(&format!("{prefix}-{index}")))
            .collect::<Vec<_>>()
    };
    let first = parse(1, packages("first")).unwrap();
    let second = parse(1, packages("second")).unwrap();
    let cache = cache_with(&[
        ("first", first, Instant::now()),
        ("second", second, Instant::now()),
    ]);
    let indexes = ["first".to_owned(), "second".to_owned()];

    let page = browse(
        &indexes,
        &[],
        &cache,
        &[],
        true,
        &[],
        false,
        crate::SecurityPolicy::default(),
    )
    .await;

    assert_eq!(page.packages.len(), MAX_BROWSE_PACKAGES);
    assert!(page.truncated, "a capped page says it left packages out");
    let builtin = crate::builtin_plugins::entries().len();
    assert_eq!(page.packages[0].index, 0);
    assert_eq!(page.packages[builtin].index, 1);
    assert_eq!(page.packages[MAX_BROWSE_PACKAGES - 1].index, 2);
}

#[tokio::test]
async fn browsing_puts_builtin_first_and_derives_installed_and_update_fields() {
    const BASE: &str = "https://packages.example.com/team";
    // The installed archive has an older name: identity is the index base,
    // not the current entry's complete archive URL.
    let remote_source = "https://packages.example.com/team/packages/reports-1.0.0.tar.gz";
    let mut reports = package("reports");
    reports["version"] = json!("1.3.0");
    let mut same = package("same");
    same["version"] = json!("1.2.0");
    let mut unknown = package("unknown");
    unknown.as_object_mut().unwrap().remove("version");
    let mut older = package("older");
    older["version"] = json!("1.0.0");
    let mut elsewhere = package("elsewhere");
    elsewhere["version"] = json!("2.0.0");
    let mut other_base = package("other-base");
    other_base["version"] = json!("2.0.0");
    let mut unknown_current = package("unknown-current");
    unknown_current["version"] = json!("2.0.0");
    let mut invalid = package("invalid");
    invalid["version"] = json!("not-semver");
    let mut build = package("build");
    build["version"] = json!("1.3.0+build.2");
    let mut legacy = package("legacy");
    legacy["version"] = json!("2.0.0");
    let ready = parse(
        1,
        vec![
            reports,
            same,
            unknown,
            older,
            elsewhere,
            other_base,
            unknown_current,
            invalid,
            build,
            legacy,
        ],
    )
    .unwrap();
    let cache = cache_with(&[(BASE, ready, Instant::now())]);
    let held = |name: &str, version: Option<&str>, source: &str, identity: Option<String>| {
        InstalledPackage {
            name: name.to_owned(),
            version: version.map(str::to_owned),
            digest: "a".repeat(64),
            source: source.to_owned(),
            source_identity: identity,
        }
    };
    let official = crate::builtin_plugins::OFFICIAL;
    let version = crate::builtin_plugins::VERSION;
    let current_linear_digest = builtin_digest("linear").unwrap().to_owned();
    let mut linear = held("linear", Some("1.0.1"), official, Some(official.to_owned()));
    linear.digest = current_linear_digest;
    let installed = [
        held(
            "context7",
            Some("1.0.0"),
            official,
            Some(official.to_owned()),
        ),
        linear,
        held("sentry", Some("0.9.0"), official, Some(official.to_owned())),
        held(
            "excalidraw",
            Some(version),
            official,
            Some(official.to_owned()),
        ),
        held(
            "drawio",
            Some("2099.1.0"),
            official,
            Some(official.to_owned()),
        ),
        held(
            "reports",
            Some("1.2.0"),
            remote_source,
            Some(index_source_identity(BASE)),
        ),
        held(
            "same",
            Some("1.2.0"),
            remote_source,
            Some(index_source_identity(BASE)),
        ),
        held(
            "unknown",
            None,
            remote_source,
            Some(index_source_identity(BASE)),
        ),
        held(
            "older",
            Some("2.0.0"),
            remote_source,
            Some(index_source_identity(BASE)),
        ),
        held(
            "elsewhere",
            Some("1.0.0"),
            "https://other.example.com/packages/reports-1.2.0.tar.gz",
            Some(index_source_identity("https://other.example.com/catalog")),
        ),
        held(
            "other-base",
            Some("1.0.0"),
            "https://packages.example.com/other/packages/reports-1.2.0.tar.gz",
            Some(index_source_identity("https://packages.example.com/other")),
        ),
        held(
            "unknown-current",
            None,
            remote_source,
            Some(index_source_identity(BASE)),
        ),
        held(
            "invalid",
            Some("1.0.0"),
            remote_source,
            Some(index_source_identity(BASE)),
        ),
        held(
            "build",
            Some("1.3.0+build.1"),
            remote_source,
            Some(index_source_identity(BASE)),
        ),
        held("legacy", Some("1.0.0"), remote_source, None),
    ];

    let page = browse(
        &[BASE.to_owned()],
        &[],
        &cache,
        &installed,
        true,
        &[],
        false,
        crate::SecurityPolicy::default(),
    )
    .await;

    assert_eq!(page.indexes.len(), 2);
    assert_eq!(page.indexes[0].url, crate::builtin_plugins::OFFICIAL);
    assert_eq!(page.indexes[0].state, "ready");
    assert_eq!(page.indexes[0].error, None);
    assert_eq!(page.indexes[0].fetched_at, None);
    assert!(
        !page.indexes[0].trusted,
        "the built-in directory is its own case"
    );
    assert_eq!(page.indexes[1].url, BASE);
    assert!(page.indexes[1].fetched_at.is_some());
    assert!(!page.indexes[1].trusted);
    assert!(!page.truncated);

    let entry = |name: &str| {
        page.packages
            .iter()
            .find(|entry| entry.name == name)
            .unwrap()
    };
    assert_eq!(page.packages[0].index, 0);
    assert_eq!(page.packages[0].name, "linear");
    assert!(
        page.packages[0]
            .icon
            .as_ref()
            .unwrap()
            .starts_with("data:image/svg+xml;base64,")
    );
    assert!(entry("notion").icon.is_some());
    assert!(!entry("notion").installed);
    assert_eq!(entry("notion").installed_version, None);
    assert!(!entry("notion").update_available);
    assert_eq!(entry("context7").version.as_deref(), Some(version));

    assert!(entry("context7").installed);
    assert_eq!(
        entry("context7").installed_version.as_deref(),
        Some("1.0.0")
    );
    assert!(
        entry("context7").update_available,
        "a built-in content change updates over an older install"
    );
    assert!(entry("linear").installed);
    assert!(
        !entry("linear").update_available,
        "the same content digest is current"
    );
    assert!(
        entry("sentry").update_available,
        "a newer version from the same source is an update"
    );
    assert!(
        entry("excalidraw").update_available,
        "changed content at the same release version is an update"
    );
    assert!(
        !entry("drawio").update_available,
        "an installed version newer than this release is not downgraded"
    );

    for name in [
        "reports",
        "same",
        "unknown",
        "older",
        "elsewhere",
        "other-base",
        "unknown-current",
        "invalid",
        "build",
        "legacy",
    ] {
        assert_eq!(entry(name).index, 1);
        assert_eq!(entry(name).icon, None, "a remote entry carries no icon");
        assert!(entry(name).installed);
    }
    assert_eq!(entry("reports").installed_version.as_deref(), Some("1.2.0"));
    assert!(
        entry("reports").update_available,
        "a newer version from the same source is an update"
    );
    assert!(!entry("same").update_available);
    assert_eq!(entry("unknown").installed_version, None);
    assert!(
        !entry("unknown").update_available,
        "unknown versions cannot be compared"
    );
    assert!(
        !entry("older").update_available,
        "an older version is not an update"
    );
    assert!(
        !entry("elsewhere").update_available,
        "another source is not an update"
    );
    assert!(
        !entry("other-base").update_available,
        "another base path on the same host is not an update"
    );
    assert_eq!(entry("unknown-current").installed_version, None);
    assert!(
        !entry("unknown-current").update_available,
        "an unknown installed version cannot be compared"
    );
    assert!(
        !entry("invalid").update_available,
        "versions that are not SemVer cannot be compared"
    );
    assert!(
        !entry("build").update_available,
        "build metadata does not change SemVer precedence"
    );
    assert!(
        !entry("legacy").update_available,
        "an old record without a source identity never claims an update"
    );
}

#[test]
fn builtin_updates_follow_the_content_digest_and_a_monotonic_release_version() {
    let old = "1".repeat(64);
    let new = "2".repeat(64);

    assert!(
        builtin_update_needed(&new, Some("2026.12.1"), &old, Some("1.3.3")),
        "an older SemVer install updates to the embedded content"
    );
    assert!(
        builtin_update_needed(&new, Some("2026.12.1"), &old, Some("2026.12.1")),
        "changed content at the same release version updates"
    );
    assert!(
        !builtin_update_needed(&old, Some("2026.12.2"), &old, Some("2026.12.1")),
        "the same digest is current even across releases"
    );
    assert!(
        !builtin_update_needed(&new, Some("2026.12.1"), &old, Some("2026.12.2")),
        "an installed version newer than the offered one is never downgraded"
    );
}

#[tokio::test]
async fn nested_indexes_do_not_share_an_update_identity() {
    const PARENT: &str = "https://packages.example.com/catalog";
    const CHILD: &str = "https://packages.example.com/catalog/team";
    let document = valid_package("reports");
    let cache = cache_with(&[
        (PARENT, document.clone(), Instant::now()),
        (CHILD, document, Instant::now()),
    ]);
    let installed = [InstalledPackage {
        name: "reports".to_owned(),
        version: Some("1.0.0".to_owned()),
        digest: "a".repeat(64),
        source: format!("{CHILD}/packages/reports-1.0.0.tar.gz"),
        source_identity: Some(index_source_identity(CHILD)),
    }];

    let page = browse(
        &[PARENT.to_owned(), CHILD.to_owned()],
        &[],
        &cache,
        &installed,
        false,
        &[],
        false,
        crate::SecurityPolicy::default(),
    )
    .await;

    assert_eq!(page.packages.len(), 2);
    assert_eq!(page.packages[0].index, 0);
    assert_eq!(page.packages[0].name, "reports");
    assert!(
        !page.packages[0].update_available,
        "the parent index did not install this package"
    );
    assert_eq!(page.packages[1].index, 1);
    assert_eq!(page.packages[1].name, "reports");
    assert!(
        page.packages[1].update_available,
        "the child index offers a newer version of what it installed"
    );
}

#[tokio::test]
async fn repository_and_index_identities_do_not_cross_match() {
    const BASE: &str = "https://packages.example.com/catalog";
    let cache = cache_with(&[(BASE, valid_package("reports"), Instant::now())]);
    let installed = |source: String, identity: String| InstalledPackage {
        name: "reports".to_owned(),
        version: Some("1.0.0".to_owned()),
        digest: "a".repeat(64),
        source,
        source_identity: Some(identity),
    };

    let repository = installed(
        format!("{BASE}/repo@{}", "a".repeat(40)),
        repository_source_identity(BASE),
    );
    let page = browse(
        &[BASE.to_owned()],
        &[],
        &cache,
        std::slice::from_ref(&repository),
        false,
        &[],
        false,
        crate::SecurityPolicy::default(),
    )
    .await;
    assert!(
        !page.packages[0].update_available,
        "a repository at the index URL is not an index installation"
    );

    let index = installed(
        format!("{BASE}/packages/reports-1.0.0.tar.gz"),
        index_source_identity(BASE),
    );
    let page = browse(
        &[BASE.to_owned()],
        &[],
        &cache,
        std::slice::from_ref(&index),
        false,
        &[],
        false,
        crate::SecurityPolicy::default(),
    )
    .await;
    assert!(
        page.packages[0].update_available,
        "the same URL as an index identity is an index installation"
    );
}

#[tokio::test]
async fn disabling_the_builtin_directory_leaves_remote_indexes_in_place() {
    let cache = cache_with(&[("remote", valid_package("reports"), Instant::now())]);

    let page = browse(
        &["remote".to_owned()],
        &[],
        &cache,
        &[],
        false,
        &[],
        false,
        crate::SecurityPolicy::default(),
    )
    .await;

    assert_eq!(page.indexes.len(), 1);
    assert_eq!(page.indexes[0].url, "remote");
    assert_eq!(page.indexes[0].state, "ready");
    assert_eq!(page.packages.len(), 1);
    assert_eq!(page.packages[0].index, 0);
    assert_eq!(page.packages[0].name, "reports");
    assert_eq!(page.packages[0].icon, None);
}

#[test]
fn an_archive_path_is_plain_relative_components() {
    for path in [
        "packages/reports-1.2.0.tar.gz",
        "reports_1.2.0+build.tar.gz",
        "a/b/c@sale.tar.gz",
    ] {
        assert!(
            resolve_archive("https://packages.example.com/team", path).is_ok(),
            "{path}"
        );
    }
    for path in [
        "",
        "/packages/reports.tar.gz",
        "https://elsewhere.example.com/reports.tar.gz",
        "//elsewhere.example.com/reports.tar.gz",
        "packages/../../reports.tar.gz",
        "packages/./reports.tar.gz",
        "packages//reports.tar.gz",
        "packages/reports.tar.gz/",
        "packages/%2e%2e/reports.tar.gz",
        "packages/%252e%252e/reports.tar.gz",
        "packages/repo%2frts.tar.gz",
        "packages/reports.tar.gz?x=1",
        "packages/reports.tar.gz#frag",
        "packages\\reports.tar.gz",
        "packages/ reports.tar.gz",
    ] {
        assert!(
            resolve_archive("https://packages.example.com/team", path).is_err(),
            "{path}"
        );
    }
}

#[test]
fn a_base_key_decides_when_two_spellings_name_one_index() {
    // An encoded unreserved byte names the same address.
    assert_eq!(
        base_key("https://packages.example.com/%7E"),
        base_key("https://packages.example.com/~")
    );
    // An escape keeps one case; a reserved byte stays an escape, because
    // the two need not name one path to the server.
    assert_eq!(
        base_key("https://packages.example.com/a%2fb"),
        base_key("https://packages.example.com/a%2Fb")
    );
    assert_ne!(
        base_key("https://packages.example.com/a%2Fb"),
        base_key("https://packages.example.com/a/b")
    );
    // A malformed escape is not one, so two of them stay distinct paths.
    assert_ne!(
        base_key("https://packages.example.com/team%zz"),
        base_key("https://packages.example.com/team%yy")
    );
    // A malformed escape stays apart from a valid escape that spells the
    // same following text.
    assert_ne!(
        base_key("https://packages.example.com/a%2%46b"),
        base_key("https://packages.example.com/a%2Fb")
    );
}

#[test]
fn a_base_names_no_credentials_and_stays_within_its_length() {
    assert!(parse_base("https://user:secret@packages.example.com/team").is_err());
    assert!(parse_base("https://user@packages.example.com/team").is_err());
    // The operator's text is short, and the address a fetch and a record
    // hold is the percent-encoded one: the limit is on what is kept.
    let long = format!("https://packages.example.com/{}", "é".repeat(700));
    assert!(long.len() <= 2048);
    assert!(parse_base(&long).is_err());
}

#[test]
fn a_base_names_a_path_that_an_archive_resolves_below() {
    let (text, address, path) = base_parts("https://packages.example.com/team/").unwrap();

    assert_eq!(text, "https://packages.example.com/team");
    assert_eq!(address.as_str(), "https://packages.example.com/team");
    assert_eq!(path, "/team");
}

/// The leading bytes of a PNG image.
const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR";
/// A safe icon SVG.
const SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg"><rect width="1" height="1"/></svg>"#;

/// One icon's data URL.
fn icon_data_url(media_type: &str, bytes: &[u8]) -> String {
    use base64::Engine as _;
    use base64::engine::general_purpose::STANDARD;

    format!("data:{media_type};base64,{}", STANDARD.encode(bytes))
}

/// One version 2 document's bytes.
fn document_v2(entries: Vec<serde_json::Value>) -> Vec<u8> {
    serde_json::to_vec(&json!({"version": 2, "packages": entries})).unwrap()
}

/// Reads one version 2 document built from `entries`.
fn parse_v2(entries: Vec<serde_json::Value>) -> Result<IndexDocument, String> {
    parse_document(&document_v2(entries))
}

/// One minimal inline MCP entry.
fn mcp_entry(name: &str) -> serde_json::Value {
    json!({
        "name": name,
        "mcp": {"url": "https://mcp.draw.io/mcp"},
    })
}

/// One v1-shaped archive entry, which a version 2 document may carry.
fn archive_entry(name: &str) -> serde_json::Value {
    json!({
        "name": name,
        "version": "1.2.0",
        "description": "Weekly reports.",
        "category": "productivity",
        "keywords": ["reports", "weekly"],
        "archive": "packages/reports-1.2.0.tar.gz",
        "sha256": SHA,
    })
}

#[test]
fn a_version_two_index_reads_inline_mcp_entries_and_icons() {
    let mut drawio = mcp_entry("drawio");
    drawio["version"] = json!("1.2.0");
    drawio["description"] = json!("Create and edit diagrams.");
    drawio["category"] = json!("design");
    drawio["keywords"] = json!(["diagram", "flowchart"]);
    drawio["homepage"] = json!("https://www.drawio.com/");
    drawio["icon"] = json!(icon_data_url("image/svg+xml", SVG));
    drawio["mcp"] = json!({
        "url": "https://mcp.draw.io/mcp",
        "headers": {"X-Tenant": "public-tenant"},
        "auth_required": true,
    });
    let mut reports = archive_entry("reports");
    reports["icon"] = json!(icon_data_url("image/png", PNG));
    reports["homepage"] = json!("https://example.com/reports");
    let mut bare = archive_entry("bare");
    bare.as_object_mut().unwrap().remove("description");

    let document = parse_v2(vec![drawio, reports, bare]).unwrap();

    assert_eq!(document.version, 2);
    assert_eq!(document.packages.len(), 3);
    let package = &document.packages[0];
    assert_eq!(package.name, "drawio");
    assert_eq!(package.version.as_deref(), Some("1.2.0"));
    assert_eq!(
        package.description.as_deref(),
        Some("Create and edit diagrams.")
    );
    assert_eq!(package.category.as_deref(), Some("design"));
    assert_eq!(package.keywords, ["diagram", "flowchart"]);
    assert_eq!(package.homepage.as_deref(), Some("https://www.drawio.com/"));
    assert_eq!(
        package.payload,
        IndexPayload::Mcp(InlineMcpServer {
            url: "https://mcp.draw.io/mcp".to_owned(),
            headers: [("X-Tenant".to_owned(), "public-tenant".to_owned())]
                .into_iter()
                .collect(),
            auth_required: true,
        })
    );
    let icon = package.icon.as_ref().expect("the data URL icon resolves");
    assert_eq!(icon.media_type, crate::plugins::AssetMediaType::Svg);
    assert_eq!(icon.bytes, SVG);
    assert_eq!(icon.data_url(), icon_data_url("image/svg+xml", SVG));
    assert_eq!(
        icon.asset(),
        (crate::plugins::AssetMediaType::Svg, SVG.to_vec())
    );

    // An archive entry keeps its archive payload and carries the optional
    // icon and homepage a version 2 entry may add.
    let package = &document.packages[1];
    assert_eq!(
        package.payload,
        IndexPayload::Archive {
            archive: "packages/reports-1.2.0.tar.gz".to_owned(),
            sha256: SHA.to_owned(),
        }
    );
    assert_eq!(
        package.icon.as_ref().map(IndexIcon::data_url),
        Some(icon_data_url("image/png", PNG))
    );
    assert_eq!(
        package.homepage.as_deref(),
        Some("https://example.com/reports")
    );
    assert_eq!(document.packages[2].icon, None);
    assert_eq!(document.packages[2].homepage, None);
    assert_eq!(document.packages[2].description, None);
}

#[test]
fn a_version_two_entry_reads_empty_optional_text_as_absent() {
    let mut entry = mcp_entry("drawio");
    entry["version"] = json!("");
    entry["description"] = json!("");
    entry["homepage"] = json!("");
    entry["category"] = json!("design");
    entry["keywords"] = json!([]);
    entry["mcp"]["auth_required"] = json!(false);
    entry["mcp"]["headers"] = json!({});

    let document = parse_v2(vec![entry]).unwrap();

    let package = &document.packages[0];
    assert_eq!(package.version, None);
    assert_eq!(package.description, None);
    assert_eq!(package.homepage, None);
    assert_eq!(
        package.payload,
        IndexPayload::Mcp(InlineMcpServer {
            url: "https://mcp.draw.io/mcp".to_owned(),
            headers: std::collections::BTreeMap::new(),
            auth_required: false,
        })
    );
}

#[test]
fn a_version_two_entry_names_one_payload() {
    let mut both = archive_entry("reports");
    both["mcp"] = json!({"url": "https://mcp.example.com/mcp"});
    for (entry, expected) in [
        (both, "both an archive and an `mcp`"),
        (
            {
                let mut neither = mcp_entry("drawio");
                neither.as_object_mut().unwrap().remove("mcp");
                neither
            },
            "neither an archive nor an `mcp`",
        ),
        (
            {
                let mut archive = archive_entry("reports");
                archive.as_object_mut().unwrap().remove("sha256");
                archive
            },
            "without its `sha256`",
        ),
        (
            {
                let mut sha = archive_entry("reports");
                sha.as_object_mut().unwrap().remove("archive");
                sha
            },
            "without an `archive`",
        ),
    ] {
        let name = entry["name"].as_str().unwrap().to_owned();
        let error = parse_v2(vec![entry]).unwrap_err();

        assert!(error.contains(&name), "{error}");
        assert!(error.contains(expected), "{error}");
    }
}

#[test]
fn a_version_two_document_is_closed() {
    let error = parse_document(
        &serde_json::to_vec(&json!({
            "version": 2,
            "packages": [],
            "count": 0,
        }))
        .unwrap(),
    )
    .unwrap_err();
    assert!(error.contains("count"), "{error}");

    let mut entry = mcp_entry("drawio");
    entry["license"] = json!("MIT");
    let error = parse_v2(vec![entry]).unwrap_err();
    assert!(error.contains("drawio"), "{error}");
    assert!(error.contains("license"), "{error}");

    let mut entry = mcp_entry("drawio");
    entry["mcp"]["timeout"] = json!(5);
    let error = parse_v2(vec![entry]).unwrap_err();
    assert!(error.contains("drawio"), "{error}");
    assert!(error.contains("timeout"), "{error}");

    let error = parse_v2(vec![json!("not an object")]).unwrap_err();
    assert!(error.contains("position 0"), "{error}");

    let error = parse_v2(vec![json!({"mcp": {"url": "https://mcp.example.com/mcp"}})]).unwrap_err();
    assert!(error.contains("position 0"), "{error}");
    assert!(error.contains("`name`"), "{error}");

    let error = parse_v2(vec![
        json!({"name": "a\u{7}b", "mcp": {"url": "https://mcp.example.com/mcp"}}),
    ])
    .unwrap_err();
    assert!(error.contains("position 0"), "{error}");

    let error = parse_v2(vec![mcp_entry("drawio"), mcp_entry("drawio")]).unwrap_err();
    assert!(error.contains("more than once"), "{error}");

    let packages: Vec<_> = (0..MAX_INDEX_PACKAGES)
        .map(|index| mcp_entry(&format!("package-{index}")))
        .collect();
    assert!(parse_v2(packages).is_ok());
    let too_many: Vec<_> = (0..=MAX_INDEX_PACKAGES)
        .map(|index| mcp_entry(&format!("package-{index}")))
        .collect();
    let error = parse_v2(too_many).unwrap_err();
    assert!(error.contains(&MAX_INDEX_PACKAGES.to_string()), "{error}");
}

#[test]
fn a_version_two_entry_is_bounded() {
    let long_version = "v".repeat(129);
    let long_description = "d".repeat(1001);
    let long_category = "c".repeat(65);
    let long_keyword = "k".repeat(33);
    let long_homepage = format!("https://example.com/{}", "h".repeat(2048));
    let too_many_keywords: Vec<_> = (0..11).map(|i| format!("k{i}")).collect();
    let cases: Vec<(&str, serde_json::Value)> = vec![
        ("name", json!("")),
        ("name", json!("n".repeat(65))),
        ("name", json!("a\u{7}b")),
        ("version", json!(long_version)),
        ("version", json!("1.0\n")),
        ("description", json!(long_description)),
        ("description", json!("a\nb")),
        ("category", json!(long_category)),
        ("category", json!("")),
        ("keywords", json!(too_many_keywords)),
        ("keywords", json!([long_keyword])),
        ("keywords", json!([""])),
        ("keywords", json!([1])),
        ("keywords", json!("not a list")),
        ("homepage", json!(long_homepage)),
        ("homepage", json!("a\nb")),
        ("homepage", json!(3)),
        ("homepage", json!("javascript:alert(1)")),
        ("homepage", json!("data:text/html,hello")),
        ("homepage", json!("https://user:secret@example.com/")),
        ("homepage", json!("not a url")),
        ("version", json!(1)),
        ("description", json!(3)),
        ("category", json!(3)),
    ];
    for (field, value) in cases {
        let mut entry = mcp_entry("drawio");
        entry[field] = value;
        let error = parse_v2(vec![entry]).unwrap_err();

        if field == "name" {
            assert!(
                error.contains("position 0") && error.contains("name"),
                "an invalid name names the entry's position: {error}"
            );
        } else {
            assert!(
                error.contains("drawio"),
                "an invalid {field} names the entry: {error}"
            );
        }
    }
}

#[test]
fn a_version_two_mcp_server_follows_the_package_rules() {
    for mcp in [
        json!("https://mcp.example.com/mcp"),
        json!({"url": 3}),
        json!({"url": "https://mcp.example.com/mcp", "headers": []}),
        json!({"url": "https://mcp.example.com/mcp", "headers": {"X-Tenant": 3}}),
        json!({"url": "https://mcp.example.com/mcp", "auth_required": "yes"}),
        json!({"url": "https://mcp.example.com/mcp", "retries": 3}),
    ] {
        let entry = json!({"name": "drawio", "mcp": mcp});
        let error = parse_v2(vec![entry]).unwrap_err();

        assert!(error.contains("drawio"), "{mcp}: {error}");
    }

    for url in [
        "",
        "http://mcp.example.com/mcp",
        "https://user:secret@mcp.example.com/mcp",
        "https://mcp.example.com/mcp?access_token=secret",
        "https://mcp.example.com/mcp#fragment",
        "ftp://mcp.example.com/mcp",
    ] {
        let mut entry = mcp_entry("drawio");
        entry["mcp"]["url"] = json!(url);
        let error = parse_v2(vec![entry]).unwrap_err();

        assert!(error.contains("drawio"), "{url:?}: {error}");
        assert!(error.contains("`url`"), "{url:?}: {error}");
        assert!(!error.contains("secret"), "{url:?}: {error}");
    }

    // Loopback HTTP stays available for a local server.
    let mut entry = mcp_entry("drawio");
    entry["mcp"]["url"] = json!("http://127.0.0.1:9000/mcp");
    assert!(parse_v2(vec![entry]).is_ok());

    for (name, value, expected) in [
        ("Authorization", "Bearer secret", "credential"),
        ("X-Api-Key", "secret", "credential"),
        ("Accept", "application/json", "supplies itself"),
        ("X-Tenant", "one\nX-Evil: two", "valid HTTP header"),
        ("X Tenant", "ok", "valid HTTP header"),
    ] {
        let mut entry = mcp_entry("drawio");
        entry["mcp"]["headers"] = json!({name: value});
        let error = parse_v2(vec![entry]).unwrap_err();

        assert!(error.contains("drawio"), "{name:?}: {error}");
        assert!(error.contains(expected), "{name:?}: {error}");
        assert!(
            !error.contains("Bearer secret"),
            "a header value is never echoed: {error}"
        );
    }

    let mut entry = mcp_entry("drawio");
    entry["mcp"]["headers"] = json!({"X-Tenant": "one", "x-tenant": "two"});
    let error = parse_v2(vec![entry]).unwrap_err();
    assert!(error.contains("named twice"), "{error}");
}

#[test]
fn a_version_two_icon_must_be_a_safe_bounded_image() {
    for icon in [
        json!("data:image/gif;base64,R0lGODlh"),
        json!("data:image/png;base64,not base64!"),
        json!("data:image/png;base64,***"),
        json!("data:image/png;base64,"),
        json!(icon_data_url("image/png", SVG)),
        json!(icon_data_url("image/svg+xml", PNG)),
        json!(icon_data_url(
            "image/svg+xml",
            br#"<svg xmlns="http://www.w3.org/2000/svg"><script>alert(1)</script></svg>"#
        )),
        json!(icon_data_url(
            "image/svg+xml",
            br#"<svg xmlns="http://www.w3.org/2000/svg" onload="alert(1)"/>"#
        )),
        json!(icon_data_url(
            "image/svg+xml",
            br#"<svg xmlns="http://www.w3.org/2000/svg"><foreignObject/></svg>"#
        )),
        json!(icon_data_url(
            "image/svg+xml",
            br#"<svg xmlns="http://www.w3.org/2000/svg"><image href="javascript:alert(1)"/></svg>"#
        )),
        json!("icons/drawio.gif"),
        json!("../drawio.svg"),
        json!("/icons/drawio.svg"),
        json!("https://evil.example.com/drawio.svg"),
        json!("icons/drawio.svg?x=1"),
        json!(""),
        json!(3),
    ] {
        let mut entry = mcp_entry("drawio");
        entry["icon"] = icon.clone();
        let error = parse_v2(vec![entry]).unwrap_err();

        assert!(error.contains("drawio"), "{icon}: {error}");
        assert!(error.contains("icon"), "{icon}: {error}");
    }

    // A data URL past the icon byte bound is refused, while one at the bound
    // is an image of that size.
    let mut at_bound = PNG.to_vec();
    at_bound.resize(MAX_ICON_BYTES as usize, 0);
    let mut entry = mcp_entry("at-bound");
    entry["icon"] = json!(icon_data_url("image/png", &at_bound));
    assert!(parse_v2(vec![entry]).is_ok());
    let mut past_bound = at_bound;
    past_bound.push(0);
    let mut entry = mcp_entry("past-bound");
    entry["icon"] = json!(icon_data_url("image/png", &past_bound));
    let error = parse_v2(vec![entry]).unwrap_err();
    assert!(error.contains("past-bound"), "{error}");
    assert!(error.contains("icon"), "{error}");
}

#[tokio::test]
async fn a_relative_icon_is_fetched_below_the_index_base() {
    use axum::Router;
    use axum::http::{StatusCode, header};
    use axum::routing::get;

    let entries = [
        ("good-svg", "icons/good.svg"),
        ("good-png", "icons/good.png"),
        ("missing", "icons/missing.svg"),
        ("unsafe", "icons/unsafe.svg"),
        ("mismatch", "icons/mismatch.png"),
        ("large", "icons/large.png"),
        ("redirect", "icons/redirect.svg"),
    ]
    .into_iter()
    .map(|(name, icon)| {
        let mut entry = mcp_entry(name);
        entry["icon"] = json!(icon);
        entry
    })
    .collect::<Vec<_>>();
    let document = document_v2(entries);
    let large = vec![0_u8; MAX_ICON_BYTES as usize + 1];
    let app = Router::new()
        .route(
            "/index.json",
            get(move || {
                let document = document.clone();
                async move { document }
            }),
        )
        .route("/icons/good.svg", get(|| async { SVG }))
        .route("/icons/good.png", get(|| async { PNG }))
        .route(
            "/icons/unsafe.svg",
            get(|| async {
                br#"<svg xmlns="http://www.w3.org/2000/svg"><script>alert(1)</script></svg>"#
                    .as_slice()
            }),
        )
        .route("/icons/mismatch.png", get(|| async { SVG }))
        .route(
            "/icons/large.png",
            get(move || {
                let large = large.clone();
                async move { large }
            }),
        )
        .route(
            "/icons/redirect.svg",
            get(|| async { (StatusCode::FOUND, [(header::LOCATION, "/icons/good.svg")]) }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let base = format!("http://{address}");

    let document = fetch_index(&base, crate::SecurityPolicy::default())
        .await
        .expect("an unreadable icon does not fail the index");
    let icon = |name: &str| {
        document
            .packages
            .iter()
            .find(|package| package.name == name)
            .unwrap()
            .icon
            .clone()
    };

    assert_eq!(
        icon("good-svg"),
        Some(IndexIcon {
            media_type: crate::plugins::AssetMediaType::Svg,
            bytes: SVG.to_vec(),
        })
    );
    assert_eq!(
        icon("good-png"),
        Some(IndexIcon {
            media_type: crate::plugins::AssetMediaType::Png,
            bytes: PNG.to_vec(),
        })
    );
    for name in ["missing", "unsafe", "mismatch", "large", "redirect"] {
        assert_eq!(
            icon(name),
            None,
            "{name} keeps the index and loses its icon"
        );
    }
}

#[tokio::test]
async fn browsing_marks_trusted_indexes_and_shows_version_two_icons() {
    const BASE: &str = "https://packages.example.com/team";
    let mut sketch = mcp_entry("sketch");
    sketch["version"] = json!("1.2.0");
    sketch["description"] = json!("Create and edit diagrams.");
    sketch["category"] = json!("design");
    sketch["keywords"] = json!(["diagram"]);
    sketch["icon"] = json!(icon_data_url("image/svg+xml", SVG));
    let mut reports = archive_entry("reports");
    reports["icon"] = json!(icon_data_url("image/png", PNG));
    let document = parse_v2(vec![sketch, reports]).unwrap();
    let cache = cache_with(&[(BASE, document, Instant::now())]);
    let installed = [InstalledPackage {
        name: "sketch".to_owned(),
        version: Some("1.0.0".to_owned()),
        digest: "a".repeat(64),
        source: "https://mcp.draw.io/mcp".to_owned(),
        source_identity: Some(index_source_identity(BASE)),
    }];
    // One spelling of the trusted base decodes to the configured spelling.
    let trusted = ["https://packages.example.com/%74eam".to_owned()];

    let page = browse(
        &[BASE.to_owned(), "http://127.0.0.1:1".to_owned()],
        &trusted,
        &cache,
        &installed,
        true,
        &[],
        false,
        crate::SecurityPolicy::default(),
    )
    .await;

    assert_eq!(page.indexes.len(), 3);
    assert_eq!(page.indexes[0].url, crate::builtin_plugins::OFFICIAL);
    assert!(
        !page.indexes[0].trusted,
        "the built-in directory is its own case"
    );
    assert_eq!(page.indexes[1].url, BASE);
    assert_eq!(page.indexes[1].state, "ready");
    assert!(
        page.indexes[1].trusted,
        "a trusted index matches by normalized base"
    );
    assert_eq!(page.indexes[2].state, "unavailable");
    assert!(!page.indexes[2].trusted);

    let entry = |name: &str| {
        page.packages
            .iter()
            .find(|entry| entry.name == name)
            .unwrap()
    };
    let sketch = entry("sketch");
    assert_eq!(sketch.version.as_deref(), Some("1.2.0"));
    assert_eq!(
        sketch.description.as_deref(),
        Some("Create and edit diagrams.")
    );
    assert_eq!(sketch.category.as_deref(), Some("design"));
    assert_eq!(sketch.keywords, ["diagram"]);
    assert_eq!(sketch.icon, Some(icon_data_url("image/svg+xml", SVG)));
    assert!(sketch.installed);
    assert_eq!(sketch.installed_version.as_deref(), Some("1.0.0"));
    assert!(sketch.update_available);

    let reports = entry("reports");
    assert_eq!(reports.icon, Some(icon_data_url("image/png", PNG)));
    assert!(!reports.installed);
    assert_eq!(reports.installed_version, None);
}

#[test]
fn a_relative_icon_path_is_read_below_the_base() {
    // A relative icon path is validated with the archive path rule: plain
    // components below the base, never a URL, query, fragment, or escape.
    for icon in [
        "icons/drawio.svg",
        "icons/drawio.png",
        "icons/drawio.jpg",
        "icons/drawio.jpeg",
        "icons/drawio.webp",
    ] {
        let mut entry = mcp_entry("drawio");
        entry["icon"] = json!(icon);
        assert!(parse_v2(vec![entry]).is_ok(), "{icon}");
    }
    for icon in [
        "",
        "../icons/drawio.svg",
        "/icons/drawio.svg",
        "icons/../drawio.svg",
        "icons//drawio.svg",
        "icons/drawio.svg?x=1",
        "icons/drawio.svg#frag",
        "https://elsewhere.example.com/drawio.svg",
        "icons\\drawio.svg",
        "icons/not-an-image.txt",
        &format!("icons/{}.svg", "a".repeat(512)),
    ] {
        let mut entry = mcp_entry("drawio");
        entry["icon"] = json!(icon);
        assert!(parse_v2(vec![entry]).is_err(), "{icon:?}");
    }
}

/// Serves one index whose entries each name a relative icon, counting every
/// icon request and answering `icon` bytes for each.
async fn serve_icon_index(
    entries: usize,
    icon: Vec<u8>,
) -> (
    String,
    std::sync::Arc<std::sync::Mutex<Vec<String>>>,
    tokio::task::JoinHandle<()>,
) {
    use std::sync::{Arc, Mutex};

    use axum::Router;
    use axum::body::Body;
    use axum::extract::Path;
    use axum::http::header;
    use axum::response::Response;
    use axum::routing::get;

    let document = document_v2(
        (0..entries)
            .map(|index| {
                let mut entry = mcp_entry(&format!("pkg{index}"));
                entry["icon"] = json!(format!("icons/{index}.png"));
                entry
            })
            .collect(),
    );
    let log = Arc::new(Mutex::new(Vec::new()));
    let seen = log.clone();
    let app = Router::new()
        .route(
            "/index.json",
            get(move || {
                let document = document.clone();
                async move { document }
            }),
        )
        .route(
            "/icons/{name}",
            get(move |Path(name): Path<String>| {
                let log = seen.clone();
                let body = icon.clone();
                async move {
                    log.lock().unwrap().push(name);
                    Response::builder()
                        .header(header::CONTENT_TYPE, "image/png")
                        .body(Body::from(body))
                        .unwrap()
                }
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (format!("http://{address}"), log, task)
}

#[tokio::test]
async fn relative_icon_fetches_are_bounded_in_count_and_bytes() {
    // More entries than the fetch budget: only the first icon paths are
    // requested, and the rest keep their package without an icon.
    let (base, log, task) = serve_icon_index(MAX_ICON_FETCHES + 8, PNG.to_vec()).await;
    let document = fetch_index(&base, crate::SecurityPolicy::default())
        .await
        .expect("a bounded icon budget keeps the index readable");
    assert_eq!(log.lock().unwrap().len(), MAX_ICON_FETCHES);
    let with_icon = document
        .packages
        .iter()
        .filter(|package| package.icon.is_some())
        .count();
    assert_eq!(with_icon, MAX_ICON_FETCHES);
    for package in &document.packages[MAX_ICON_FETCHES..] {
        assert_eq!(package.icon, None, "{} lost only its icon", package.name);
        assert_eq!(
            package.icon_path, None,
            "{} keeps no path to fetch later",
            package.name
        );
    }
    task.abort();

    // Many large icons: the retained bytes decide, not the count. Each icon is
    // an eighth of the budget, so sixteen fill it and no further request is made.
    let mut large = PNG.to_vec();
    large.resize(128 * 1024, 0);
    let expected = MAX_ICON_TOTAL_BYTES / large.len();
    let (base, log, task) = serve_icon_index(MAX_ICON_FETCHES, large).await;
    let document = fetch_index(&base, crate::SecurityPolicy::default())
        .await
        .expect("the byte budget keeps the index readable");
    let with_icon = document
        .packages
        .iter()
        .filter(|package| package.icon.is_some())
        .count();
    assert_eq!(with_icon, expected);
    assert_eq!(log.lock().unwrap().len(), expected);
    task.abort();
}

#[tokio::test]
async fn a_base_written_as_its_index_document_reads_the_same_document() {
    use std::sync::{Arc, Mutex};

    use axum::Router;
    use axum::http::StatusCode;
    use axum::routing::get;

    let document = document_v2(vec![mcp_entry("drawio")]);
    let log = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&log);
    let app = Router::new()
        .route(
            "/team/index.json",
            get(move || {
                let document = document.clone();
                let seen = Arc::clone(&seen);
                async move {
                    seen.lock().unwrap().push("/team/index.json".to_owned());
                    document
                }
            }),
        )
        .fallback(|| async { (StatusCode::NOT_FOUND, "wrong path") });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let bases = [
        format!("http://{address}/team"),
        format!("http://{address}/team/index.json"),
        format!("http://{address}/team/index.json/"),
        format!("http://{address}/team///index.json"),
    ];
    for base in &bases {
        let document = fetch_index(base, crate::SecurityPolicy::default())
            .await
            .unwrap_or_else(|error| panic!("{base}: {error}"));
        assert_eq!(document.packages.len(), 1, "{base}");
        assert_eq!(
            resolve_archive(base, "pkg.tar.gz").unwrap().as_str(),
            format!("http://{address}/team/pkg.tar.gz"),
            "{base}"
        );
    }
    assert_eq!(
        *log.lock().unwrap(),
        vec!["/team/index.json".to_owned(); bases.len()],
        "the document is requested once per base, never under index.json/"
    );
    task.abort();
}

#[test]
fn optional_metadata_fields_may_be_null() {
    let entry = json!({
        "name": "drawio",
        "version": null,
        "description": null,
        "category": null,
        "keywords": null,
        "homepage": null,
        "icon": null,
        "mcp": {"url": "https://mcp.draw.io/mcp", "headers": null, "auth_required": null},
    });
    let document = parse_v2(vec![entry]).unwrap();
    let package = &document.packages[0];
    assert_eq!(package.version, None);
    assert_eq!(package.description, None);
    assert_eq!(package.category, None);
    assert!(package.keywords.is_empty());
    assert_eq!(package.homepage, None);
    assert_eq!(package.icon, None);
    assert_eq!(
        package.payload,
        IndexPayload::Mcp(InlineMcpServer {
            url: "https://mcp.draw.io/mcp".to_owned(),
            headers: std::collections::BTreeMap::new(),
            auth_required: false,
        })
    );

    // A required payload field still refuses null.
    let mut entry = mcp_entry("drawio");
    entry["mcp"]["url"] = serde_json::Value::Null;
    assert!(parse_v2(vec![entry]).is_err(), "`mcp.url` null");
    let mut entry = archive_entry("reports");
    entry["archive"] = serde_json::Value::Null;
    assert!(parse_v2(vec![entry]).is_err(), "`archive` null");
    let mut entry = archive_entry("reports");
    entry["sha256"] = serde_json::Value::Null;
    assert!(parse_v2(vec![entry]).is_err(), "`sha256` null");
}

#[test]
fn inline_mcp_entries_must_be_synthesizable_and_use_record_urls() {
    let long = "a".repeat(29);
    let error = parse_v2(vec![mcp_entry(&long)]).unwrap_err();
    assert!(error.contains(&long), "{error}");
    assert!(error.contains("too long"), "{error}");

    for name in ["draw io", "-drawio", "draw--io"] {
        let error = parse_v2(vec![mcp_entry(name)]).unwrap_err();
        assert!(
            error.contains("inline MCP package") && error.contains("name"),
            "{name}: {error}"
        );
    }
    for name in ["Draw.IO", " drawio ", "DrawIO"] {
        let error = parse_v2(vec![mcp_entry(name)]).unwrap_err();
        assert!(
            error.contains("inline MCP package") && error.contains("written as"),
            "{name}: {error}"
        );
    }

    // A normalized name, including one with a period, still parses.
    assert!(parse_v2(vec![mcp_entry("draw.io")]).is_ok());

    // A URL the package rule accepts but the record rule refuses is refused.
    let mut entry = mcp_entry("drawio");
    entry["mcp"]["url"] = json!("HTTPS://mcp.draw.io/mcp");
    let error = parse_v2(vec![entry]).unwrap_err();
    assert!(error.contains("drawio"), "{error}");
    assert!(error.contains("`url`"), "{error}");

    // Archive entries keep the 64-byte package name rule.
    assert!(parse_v2(vec![archive_entry(&"a".repeat(60))]).is_ok());
}

#[tokio::test]
async fn slow_icons_are_skipped_without_failing_the_index() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};

    use axum::Router;
    use axum::body::Body;
    use axum::extract::Path;
    use axum::http::{StatusCode, header};
    use axum::response::Response;
    use axum::routing::get;

    let requested = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&requested);
    let started = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&started);
    let app = Router::new().route(
        "/icons/{name}",
        get(move |Path(name): Path<String>| {
            let seen = Arc::clone(&seen);
            let counter = Arc::clone(&counter);
            async move {
                seen.lock().unwrap().push(name.clone());
                counter.fetch_add(1, Ordering::SeqCst);
                if name.starts_with("slow") {
                    tokio::time::sleep(Duration::from_secs(30)).await;
                }
                Response::builder()
                    .status(StatusCode::OK)
                    .header(header::CONTENT_TYPE, "image/png")
                    .body(Body::from(PNG.to_vec()))
                    .unwrap()
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let base = format!("http://{address}");
    let entry = |name: &str| {
        let mut entry = mcp_entry(name);
        entry["icon"] = json!(format!("icons/{name}.png"));
        entry
    };

    // One slow icon is bounded by the per-icon timeout while the fast icons
    // in the same chunk still resolve.
    let mut document = parse_v2(vec![
        entry("fast0"),
        entry("fast1"),
        entry("slow0"),
        entry("fast2"),
    ])
    .unwrap();
    resolve_icons_within(
        &base,
        &mut document,
        crate::SecurityPolicy::default(),
        Duration::from_millis(250),
        Duration::from_millis(600),
    )
    .await;
    let icon = |name: &str| {
        document
            .packages
            .iter()
            .find(|package| package.name == name)
            .unwrap()
            .icon
            .clone()
    };
    assert!(icon("fast0").is_some());
    assert!(icon("fast1").is_some());
    assert!(icon("fast2").is_some());
    assert_eq!(icon("slow0"), None, "a slow icon loses only its icon");

    // A stage of slow icons is bounded by the stage budget: requests stop
    // once the budget is spent and the document still has every package.
    requested.lock().unwrap().clear();
    let mut document = parse_v2(
        (0..16)
            .map(|index| entry(&format!("slow{index}")))
            .collect(),
    )
    .unwrap();
    let began = Instant::now();
    resolve_icons_within(
        &base,
        &mut document,
        crate::SecurityPolicy::default(),
        Duration::from_millis(120),
        Duration::from_millis(300),
    )
    .await;
    let elapsed = began.elapsed();
    assert_eq!(document.packages.len(), 16);
    assert!(
        document
            .packages
            .iter()
            .all(|package| package.icon.is_none())
    );
    let requests = requested.lock().unwrap().len();
    assert!(
        (4..16).contains(&requests),
        "the budget stops requesting icons: {requests} requested"
    );
    assert!(
        elapsed < Duration::from_secs(3),
        "the icon stage is bounded: {elapsed:?}"
    );

    // When the remaining stage budget is shorter than icon_timeout on the last
    // chunk, fast icons in that chunk are still retained even when a sibling
    // hits the deadline (no racing outer timeout around join_all).
    let mut final_chunk = parse_v2(vec![
        entry("fast0"),
        entry("fast1"),
        entry("fast2"),
        entry("slow0"),
    ])
    .unwrap();
    resolve_icons_within(
        &base,
        &mut final_chunk,
        crate::SecurityPolicy::default(),
        Duration::from_secs(4),
        Duration::from_millis(250),
    )
    .await;
    let retained: Vec<&str> = final_chunk
        .packages
        .iter()
        .filter(|package| package.icon.is_some())
        .map(|package| package.name.as_str())
        .collect();
    assert_eq!(retained, vec!["fast0", "fast1", "fast2"]);

    task.abort();
}
