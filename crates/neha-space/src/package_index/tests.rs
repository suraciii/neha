use std::time::{Duration, Instant};

use neha::time::Timestamp;
use serde_json::json;

use crate::plugins::{index_source_identity, repository_source_identity};

use super::{
    CachedIndex, INDEX_CACHE_TTL, IndexDocument, InstalledPackage, MAX_BROWSE_PACKAGES,
    MAX_INDEX_PACKAGES, PackageIndexCache, base_key, base_parts, browse, parse_base,
    parse_document, resolve_archive,
};

/// A digest an index may name.
const SHA: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

#[test]
fn the_legacy_module_path_keeps_the_package_index_api() {
    let cache: crate::plugin_index::PluginIndexCache =
        crate::package_index::PackageIndexCache::default();
    let _: crate::plugin_index::PackageIndexCache = cache;
    let _: crate::plugin_index::PackageBrowseView = crate::package_index::PackageBrowseView {
        indexes: Vec::new(),
        packages: Vec::new(),
        truncated: false,
    };
}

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
    assert_eq!(package.archive, "packages/reports-1.2.0.tar.gz");
    assert_eq!(package.sha256, SHA);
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
}

#[test]
fn another_document_version_makes_the_index_unavailable() {
    for version in [0_u32, 2] {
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
        .document(base, false, crate::config::SecurityPolicy::default())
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
            .document(base, false, crate::config::SecurityPolicy::default())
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
            .document(base, true, crate::config::SecurityPolicy::default())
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
        &cache,
        &installed,
        false,
        false,
        crate::config::SecurityPolicy::default(),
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
        &cache,
        &[],
        true,
        false,
        crate::config::SecurityPolicy::default(),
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
    let installed = [
        held(
            "context7",
            Some("1.0.0"),
            official,
            Some(official.to_owned()),
        ),
        held("linear", Some("1.0.0"), official, Some(official.to_owned())),
        held("sentry", Some("0.9.0"), official, Some(official.to_owned())),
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
        &cache,
        &installed,
        true,
        false,
        crate::config::SecurityPolicy::default(),
    )
    .await;

    assert_eq!(page.indexes.len(), 2);
    assert_eq!(page.indexes[0].url, crate::builtin_plugins::OFFICIAL);
    assert_eq!(page.indexes[0].state, "ready");
    assert_eq!(page.indexes[0].error, None);
    assert_eq!(page.indexes[0].fetched_at, None);
    assert_eq!(page.indexes[1].url, BASE);
    assert!(page.indexes[1].fetched_at.is_some());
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

    assert!(entry("context7").installed);
    assert_eq!(
        entry("context7").installed_version.as_deref(),
        Some("1.0.0")
    );
    assert!(
        !entry("context7").update_available,
        "the same version at another digest is not an update"
    );
    assert!(entry("linear").installed);
    assert!(
        !entry("linear").update_available,
        "the same version and digest is current"
    );
    assert!(
        entry("sentry").update_available,
        "a newer version from the same source is an update"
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
        &cache,
        &installed,
        false,
        false,
        crate::config::SecurityPolicy::default(),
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
        &cache,
        std::slice::from_ref(&repository),
        false,
        false,
        crate::config::SecurityPolicy::default(),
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
        &cache,
        std::slice::from_ref(&index),
        false,
        false,
        crate::config::SecurityPolicy::default(),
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
        &cache,
        &[],
        false,
        false,
        crate::config::SecurityPolicy::default(),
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
