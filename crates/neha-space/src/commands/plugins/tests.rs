use std::collections::{BTreeMap, HashSet};

use neha::error::ErrorCode;
use neha::id::Id;
use neha::record::{EventKind, McpScope, RuleEffect, SkillLibrary};
use neha::seq::Seq;
use neha_record::state::{McpServerView, PluginView, RuleView, SkillView, State};
use proptest::prelude::*;
use serde_json::json;

use super::super::fixtures::{TestSpace, account};
use super::{
    InstallPlan, MAX_REPORT_SKIPPED_LINE_BYTES, MAX_REPORT_SKIPPED_LINES, PreparedInstall,
    PublishedPackage, ReadPackage, StoredSkillFiles, bound_skipped, canonical_mcp_url,
    check_package_allowed_mcp_domains, component_events, install_read,
    is_non_destructive_builtin_sync, plan_install, prepare_install, rule_removals,
    stale_builtin_packages, validate,
};
use crate::plugins::{PackageServer, PackageSkill, PackageTransport};

fn make_read_package(
    name: &str,
    version: Option<&str>,
    engines: Option<&str>,
    source_identity: &str,
    servers: &[(&str, &str)],
    skills: &[&str],
) -> ReadPackage {
    let mut manifest = json!({
        "$schema": crate::plugins::PLUGIN_SCHEMA,
        "name": name,
    });
    if let Some(version) = version {
        manifest["version"] = json!(version);
    }
    if let Some(engines) = engines {
        manifest["extensions"] = json!({
            crate::plugins::CLIENT_EXTENSION: {
                "engines": { "neha": engines }
            }
        });
    }
    let mut files = BTreeMap::from([(
        "plugin.json".to_owned(),
        serde_json::to_vec(&manifest).unwrap(),
    )]);
    if !servers.is_empty() {
        let mut mcp_servers = serde_json::Map::new();
        for (server_key, url) in servers {
            mcp_servers.insert(
                (*server_key).to_owned(),
                json!({
                    "type": "streamable-http",
                    "url": url,
                }),
            );
        }
        files.insert(
            "mcp.json".to_owned(),
            serde_json::to_vec(&json!({
                "$schema": crate::plugins::MCP_SCHEMA,
                "mcpServers": mcp_servers,
            }))
            .unwrap(),
        );
    }
    for skill in skills {
        files.insert(
            format!("skills/{skill}/SKILL.md"),
            format!("---\nname: {skill}\ndescription: Skill {skill}\n---\nBody for {skill}\n")
                .into_bytes(),
        );
    }
    let package = validate(&files).unwrap();
    let digest = crate::plugins::digest(&files);
    ReadPackage {
        source: format!("https://example.com/{name}"),
        source_identity: source_identity.to_owned(),
        commit: None,
        files,
        package,
        digest,
        version: version.map(str::to_owned),
        skipped: Vec::new(),
    }
}

fn make_prepared(
    name: &str,
    version: Option<&str>,
    source_identity: &str,
    servers: &[(&str, &str)],
    skills: &[&str],
) -> PreparedInstall {
    prepare_install(
        make_read_package(name, version, None, source_identity, servers, skills),
        None,
    )
    .unwrap()
}

fn seed_plugin_in_state(
    state: &mut State,
    name: &str,
    version: Option<&str>,
    digest: &str,
    source_identity: Option<&str>,
    servers: Vec<McpServerView>,
    skills: Vec<SkillView>,
) -> Id {
    let plugin = Id::new();
    let server_ids: Vec<Id> = servers.iter().map(|s| s.server).collect();
    let skill_ids: Vec<Id> = skills.iter().map(|s| s.id).collect();
    for mut server in servers {
        server.plugin = Some(plugin);
        state.mcps.push(server);
    }
    for mut skill in skills {
        skill.plugin = Some(plugin);
        state.skills.push(skill);
    }
    state.plugins.push(PluginView {
        plugin,
        name: name.to_owned(),
        version: version.map(str::to_owned),
        digest: digest.to_owned(),
        commit: None,
        source: format!("https://example.com/{name}"),
        source_identity: source_identity.map(str::to_owned),
        enabled: true,
        servers: server_ids,
        skills: skill_ids,
        mcp_outgoing_drafts: BTreeMap::new(),
        mcp_outgoing_drafts_forced: false,
        skipped: Vec::new(),
        seq: Seq::from_i64(1).unwrap(),
    });
    plugin
}

fn mcp_view(name: &str, url: Option<&str>, command: Option<&str>) -> McpServerView {
    McpServerView {
        server: Id::new(),
        name: name.to_owned(),
        url: url.map(str::to_owned),
        command: command.map(str::to_owned),
        args: Vec::new(),
        env: BTreeMap::new(),
        cwd: None,
        data_cwd: false,
        scope: McpScope::Space,
        user: None,
        by: Id::new(),
        plugin: None,
        headers: BTreeMap::new(),
        oauth_client: None,
        user_oauth_clients: Default::default(),
        auth_required: false,
        seq: Seq::from_i64(1).unwrap(),
    }
}

fn skill_view(name: &str) -> SkillView {
    SkillView {
        id: Id::new(),
        library: SkillLibrary::Space,
        bot: None,
        name: name.to_owned(),
        description: format!("Skill {name}"),
        body: "body".to_owned(),
        scripts: Vec::new(),
        script_safety_history: BTreeMap::new(),
        references: Vec::new(),
        assets: Vec::new(),
        by: Id::new(),
        plugin: None,
        seq: Seq::from_i64(1).unwrap(),
    }
}

fn rule_view(bot: Id, user: Id, server: Option<Id>, skill: Option<Id>) -> RuleView {
    RuleView {
        rule: Id::new(),
        bot,
        user,
        effect: RuleEffect::Allow,
        tool: "tool".to_owned(),
        command_prefix: None,
        path_prefix: None,
        server,
        skill,
        script: None,
        screen: false,
        app_computer: None,
        computer: None,
        seq: Seq::from_i64(1).unwrap(),
    }
}

#[tokio::test]
async fn an_invalid_upgrade_keeps_the_installed_package() {
    let space = TestSpace::open().await;
    let admin = account(true);
    let context = space.context();
    let read = |version: &str, conflict: bool| {
        let mut files = BTreeMap::from([(
            "plugin.json".to_owned(),
            format!(
                "{{\"$schema\":\"{}\",\"name\":\"reports\",\"version\":\"{version}\"}}",
                crate::plugins::PLUGIN_SCHEMA
            )
            .into_bytes(),
        )]);
        if conflict {
            files.insert("plugin.json/child".to_owned(), b"child".to_vec());
        }
        let package = validate(&files).unwrap();
        let digest = crate::plugins::digest(&files);
        ReadPackage {
            source: "https://example.com/reports".to_owned(),
            source_identity: "repository:https://example.com/reports".to_owned(),
            commit: None,
            files,
            package,
            digest,
            version: Some(version.to_owned()),
            skipped: Vec::new(),
        }
    };

    let first = install_read(
        &context.plugins_env(),
        &admin,
        Id::new(),
        "first".to_owned(),
        read("1.0.0", false),
        None,
        None,
    )
    .await
    .unwrap();
    let cursor = space.plane.store.last_seq().await.unwrap();
    let Err(error) = install_read(
        &context.plugins_env(),
        &admin,
        Id::new(),
        "invalid-upgrade".to_owned(),
        read("2.0.0", true),
        None,
        None,
    )
    .await
    else {
        panic!("a file cannot also be a directory");
    };

    assert_eq!(error.code(), ErrorCode::InvalidArgument);
    assert_eq!(space.plane.store.last_seq().await.unwrap(), cursor);
    let state = space.plane.state.read().unwrap();
    assert_eq!(state.plugins.len(), 1);
    assert_eq!(state.plugins[0].digest, first.result["digest"]);
    assert_eq!(state.plugins[0].version.as_deref(), Some("1.0.0"));
}

#[test]
fn prepare_install_checks_digest_pin_and_engine_compatibility() {
    let read = make_read_package(
        "demo",
        Some("1.0.0"),
        None,
        "repository:https://example.com/demo",
        &[],
        &[],
    );
    let wrong_pin = prepare_install(read, Some("deadbeef"));
    assert_eq!(wrong_pin.err().unwrap().code(), ErrorCode::InvalidArgument);

    let incompatible = make_read_package(
        "demo",
        Some("1.0.0"),
        Some(">=9999.0.0"),
        "repository:https://example.com/demo",
        &[],
        &[],
    );
    let err = prepare_install(incompatible, None).err().unwrap();
    assert_eq!(err.code(), ErrorCode::InvalidArgument);

    let ok_read = make_read_package(
        "demo",
        Some("1.0.0"),
        Some(">=2020.1.0"),
        "repository:https://example.com/demo",
        &[],
        &[],
    );
    let expected = ok_read.digest.clone();
    let prepared = prepare_install(ok_read, Some(&expected)).expect("matching pin succeeds");
    assert_eq!(prepared.name, "demo");
    assert_eq!(prepared.digest, expected);
    assert!(!prepared.archive.is_empty());
}

#[test]
fn canonical_mcp_url_normalizes_host_default_port_and_trailing_slash() {
    assert_eq!(
        canonical_mcp_url("HTTPS://API.Example.COM:443/mcp/"),
        "https://api.example.com/mcp"
    );
    assert_eq!(
        canonical_mcp_url("http://127.0.0.1:80/v1/"),
        "http://127.0.0.1/v1"
    );
    assert_eq!(
        canonical_mcp_url("https://api.example.com:8443/mcp"),
        "https://api.example.com:8443/mcp"
    );
    assert_eq!(canonical_mcp_url("  not a url  "), "not a url");
}

#[test]
fn plan_install_never_downgrades_official_builtins_and_enforces_update_preconditions() {
    let mut state = State::default();
    let builtin_id = seed_plugin_in_state(
        &mut state,
        "official-demo",
        Some("9999.12.1"),
        "installed-digest",
        Some(crate::builtin_plugins::OFFICIAL),
        Vec::new(),
        Vec::new(),
    );

    let older_builtin = make_prepared(
        "official-demo",
        Some("2026.12.1"),
        crate::builtin_plugins::OFFICIAL,
        &[],
        &[],
    );
    // Refused even without an expected_installed_digest precondition.
    assert_eq!(
        plan_install(&state, &older_builtin, None)
            .err()
            .unwrap()
            .code(),
        ErrorCode::InvalidArgument
    );
    // Refused with matching expected_installed_digest too.
    assert_eq!(
        plan_install(&state, &older_builtin, Some("installed-digest"))
            .err()
            .unwrap()
            .code(),
        ErrorCode::InvalidArgument
    );

    // Same digest with expected_installed_digest is rejected as already up to date.
    state.plugins[0].version = Some("2026.12.1".to_owned());
    state.plugins[0].digest = older_builtin.digest.clone();
    assert_eq!(
        plan_install(&state, &older_builtin, Some(&older_builtin.digest))
            .err()
            .unwrap()
            .code(),
        ErrorCode::InvalidArgument
    );

    // Changed digest with same release version succeeds and keeps the plugin Id.
    state.plugins[0].digest = "older-content-digest".to_owned();
    let plan = plan_install(&state, &older_builtin, Some("older-content-digest")).unwrap();
    assert_eq!(plan.plugin, builtin_id);
    assert!(plan.align_components);

    // External source requires a strictly newer version and matching source identity.
    let source_id = "index:https://plugins.example.com";
    seed_plugin_in_state(
        &mut state,
        "ext",
        Some("2.0.0"),
        "ext-digest",
        Some(source_id),
        Vec::new(),
        Vec::new(),
    );
    let same_ext = make_prepared("ext", Some("2.0.0"), source_id, &[], &[]);
    assert_eq!(
        plan_install(&state, &same_ext, Some("ext-digest"))
            .err()
            .unwrap()
            .code(),
        ErrorCode::InvalidArgument
    );
    let wrong_digest = make_prepared("ext", Some("3.0.0"), source_id, &[], &[]);
    assert_eq!(
        plan_install(&state, &wrong_digest, Some("stale-digest"))
            .err()
            .unwrap()
            .code(),
        ErrorCode::InvalidArgument
    );
    let newer_ext = make_prepared("ext", Some("3.0.0"), source_id, &[], &[]);
    let ext_plan = plan_install(&state, &newer_ext, Some("ext-digest")).unwrap();
    assert!(ext_plan.align_components);
}

#[test]
fn plan_install_preserves_retained_components_and_cleans_up_removed_ones() {
    let mut state = State::default();
    let bot = Id::new();
    let user = Id::new();
    let source = "index:https://plugins.example.com";

    let kept_server = mcp_view("suite-kept", Some("https://api.example.com/mcp"), None);
    let moved_server = mcp_view("suite-moved", Some("https://old.example.com/mcp"), None);
    let dropped_server = mcp_view("suite-dropped", Some("https://drop.example.com/mcp"), None);
    let kept_skill = skill_view("kept-skill");
    let dropped_skill = skill_view("dropped-skill");

    let kept_server_id = kept_server.server;
    let moved_server_id = moved_server.server;
    let dropped_server_id = dropped_server.server;
    let kept_skill_id = kept_skill.id;
    let dropped_skill_id = dropped_skill.id;

    seed_plugin_in_state(
        &mut state,
        "suite",
        Some("1.0.0"),
        "v1-digest",
        Some(source),
        vec![kept_server, moved_server, dropped_server],
        vec![kept_skill, dropped_skill],
    );

    let rule_kept_server = rule_view(bot, user, Some(kept_server_id), None);
    let rule_moved_server = rule_view(bot, user, Some(moved_server_id), None);
    let rule_dropped_server = rule_view(bot, user, Some(dropped_server_id), None);
    let rule_kept_skill = rule_view(bot, user, None, Some(kept_skill_id));
    let rule_dropped_skill = rule_view(bot, user, None, Some(dropped_skill_id));
    state.rules.extend([
        rule_kept_server.clone(),
        rule_moved_server.clone(),
        rule_dropped_server.clone(),
        rule_kept_skill.clone(),
        rule_dropped_skill.clone(),
    ]);

    // Upgrade keeps `kept` (same canonical URL with uppercase host + :443 + trailing slash),
    // moves `moved` to a new destination, drops `dropped`, keeps `kept-skill`, drops `dropped-skill`,
    // and adds `added-skill`.
    let prepared = make_prepared(
        "suite",
        Some("2.0.0"),
        source,
        &[
            ("kept", "https://API.EXAMPLE.COM:443/mcp/"),
            ("moved", "https://new.example.com/mcp"),
        ],
        &["kept-skill", "added-skill"],
    );
    let plan = plan_install(&state, &prepared, Some("v1-digest")).unwrap();
    assert!(plan.align_components);

    let published = PublishedPackage {
        stored: plan
            .skills
            .iter()
            .map(|_| StoredSkillFiles {
                scripts: Vec::new(),
                references: Vec::new(),
                assets: Vec::new(),
            })
            .collect(),
    };
    let components = component_events(&plan, &published, user, false).unwrap();

    // Retained server keeps its exact Id (preserving Vault credentials and Bot bindings).
    assert!(components.server_ids.contains(&kept_server_id));
    assert!(!components.server_ids.contains(&moved_server_id));
    assert!(!components.server_ids.contains(&dropped_server_id));
    // Removed and URL-moved servers are both scheduled for credential and rule cleanup.
    let removed_servers: HashSet<Id> = components.removed_server_ids.iter().copied().collect();
    assert_eq!(
        removed_servers,
        HashSet::from([moved_server_id, dropped_server_id])
    );

    // Retained skill keeps its Id; dropped skill is removed.
    assert!(components.skill_ids.contains(&kept_skill_id));
    assert!(!components.skill_ids.contains(&dropped_skill_id));
    assert_eq!(components.removed_skill_rule_ids, vec![dropped_skill_id]);

    // Rules for removed/moved components are removed; rules for retained components stay untouched.
    let removed_rules: HashSet<Id> = rule_removals(&state, &components, user)
        .into_iter()
        .map(|draft| {
            assert_eq!(draft.kind, EventKind::RuleRemoved);
            serde_json::from_value::<Id>(draft.data["rule"].clone()).unwrap()
        })
        .collect();
    assert_eq!(
        removed_rules,
        HashSet::from([
            rule_moved_server.rule,
            rule_dropped_server.rule,
            rule_dropped_skill.rule,
        ])
    );
    assert!(!removed_rules.contains(&rule_kept_server.rule));
    assert!(!removed_rules.contains(&rule_kept_skill.rule));
}

#[test]
fn is_non_destructive_builtin_sync_guards_credentials_and_bindings() {
    let make_plan = |align_components: bool,
                     old_servers: Vec<McpServerView>,
                     servers: Vec<PackageServer>,
                     old_skills: Vec<SkillView>,
                     skills: Vec<PackageSkill>| InstallPlan {
        plugin: Id::new(),
        align_components,
        replaced: None,
        servers,
        skills,
        skipped: Vec::new(),
        old_servers,
        old_skills,
    };
    let pkg_server = |name: &str, url: &str| PackageServer {
        key: name.to_owned(),
        name: name.to_owned(),
        transport: PackageTransport::Http {
            url: url.to_owned(),
            headers: BTreeMap::new(),
        },
        auth_required: false,
    };
    let pkg_skill = |name: &str| PackageSkill {
        directory: name.to_owned(),
        name: name.to_owned(),
        description: "desc".to_owned(),
        body: "body".to_owned(),
        scripts: Vec::new(),
        references: Vec::new(),
        assets: Vec::new(),
    };

    // Matching server (canonical URL equivalence) + matching skill + extra added skill is safe.
    let safe = make_plan(
        true,
        vec![mcp_view("s1", Some("https://api.example.com/mcp"), None)],
        vec![pkg_server("s1", "HTTPS://API.EXAMPLE.COM:443/mcp/")],
        vec![skill_view("sk1")],
        vec![pkg_skill("sk1"), pkg_skill("sk2")],
    );
    assert!(is_non_destructive_builtin_sync(&safe));

    // Unaligned source is destructive.
    let unaligned = make_plan(
        false,
        vec![mcp_view("s1", Some("https://api.example.com/mcp"), None)],
        vec![pkg_server("s1", "https://api.example.com/mcp")],
        Vec::new(),
        Vec::new(),
    );
    assert!(!is_non_destructive_builtin_sync(&unaligned));

    // Moved server URL is destructive.
    let moved_url = make_plan(
        true,
        vec![mcp_view("s1", Some("https://old.example.com/mcp"), None)],
        vec![pkg_server("s1", "https://new.example.com/mcp")],
        Vec::new(),
        Vec::new(),
    );
    assert!(!is_non_destructive_builtin_sync(&moved_url));

    // Historical stdio server replaced by HTTP is destructive.
    let stdio_old = make_plan(
        true,
        vec![mcp_view("s1", None, Some("/usr/bin/mcp"))],
        vec![pkg_server("s1", "https://api.example.com/mcp")],
        Vec::new(),
        Vec::new(),
    );
    assert!(!is_non_destructive_builtin_sync(&stdio_old));

    // Dropped skill is destructive.
    let dropped_skill = make_plan(
        true,
        Vec::new(),
        Vec::new(),
        vec![skill_view("sk1")],
        Vec::new(),
    );
    assert!(!is_non_destructive_builtin_sync(&dropped_skill));
}

#[test]
fn stale_builtin_packages_selects_only_outdated_official_builtins() {
    let entries = crate::builtin_plugins::entries();
    assert!(!entries.is_empty(), "workspace ships built-in plugins");
    let builtin = &entries[0];
    let current_digest = crate::plugins::builtin_digest(builtin.name).unwrap();

    // 1. Up-to-date official built-in -> not stale.
    let mut state = State::default();
    seed_plugin_in_state(
        &mut state,
        builtin.name,
        Some(crate::builtin_plugins::VERSION),
        current_digest,
        Some(crate::builtin_plugins::OFFICIAL),
        Vec::new(),
        Vec::new(),
    );
    assert!(stale_builtin_packages(&state).is_empty());

    // 2. Newer version installed -> never downgraded (not stale).
    state.plugins[0].digest = "different-digest".to_owned();
    state.plugins[0].version = Some("9999.12.1".to_owned());
    assert!(stale_builtin_packages(&state).is_empty());

    // 3. Same/older version with different digest -> stale.
    state.plugins[0].version = Some("2020.1.0".to_owned());
    assert_eq!(stale_builtin_packages(&state), vec![builtin.name]);

    // 4. Non-official package sharing a built-in name -> ignored.
    state.plugins[0].source_identity = Some("index:https://third-party.example".to_owned());
    assert!(stale_builtin_packages(&state).is_empty());
}

proptest! {
    #[test]
    fn canonical_mcp_url_is_idempotent(raw in "\\PC{0,120}") {
        let once = canonical_mcp_url(&raw);
        let twice = canonical_mcp_url(&once);
        prop_assert_eq!(once, twice);
    }

    #[test]
    fn canonical_mcp_url_ignores_host_case_default_port_and_trailing_slash(
        host in "[a-z]{1,10}\\.[a-z]{2,5}",
        path in "/[a-z0-9/_-]{0,20}",
        https in any::<bool>(),
    ) {
        let scheme = if https { "https" } else { "http" };
        let default_port = if https { 443 } else { 80 };
        let plain = format!("{scheme}://{host}{path}");
        let variant = format!(
            "{}://{}:{default_port}{path}/",
            scheme.to_ascii_uppercase(),
            host.to_ascii_uppercase()
        );
        let a = canonical_mcp_url(&plain);
        let b = canonical_mcp_url(&variant);
        prop_assert_eq!(&a, &b);
        prop_assert_eq!(canonical_mcp_url(&a), a);
    }

    #[test]
    fn bound_skipped_is_bounded_printable_non_empty_and_idempotent(
        lines in proptest::collection::vec("\\PC{0,500}", 0..80),
    ) {
        let bounded = bound_skipped(lines.clone());
        prop_assert!(bounded.len() <= MAX_REPORT_SKIPPED_LINES);
        for line in &bounded {
            prop_assert!(!line.is_empty());
            prop_assert!(!line.chars().any(char::is_control));
            prop_assert!(line.len() <= MAX_REPORT_SKIPPED_LINE_BYTES + '…'.len_utf8());
        }
        if lines.len() > MAX_REPORT_SKIPPED_LINES {
            let expected_left = lines.len() - (MAX_REPORT_SKIPPED_LINES - 1);
            let expected_tail = format!("and {expected_left} more skipped parts");
            prop_assert_eq!(
                bounded.last().map(String::as_str),
                Some(expected_tail.as_str())
            );
        }
        // Idempotency: re-bounding an already bounded report never changes it.
        prop_assert_eq!(bound_skipped(bounded.clone()), bounded);
    }

    #[test]
    fn plan_install_never_downgrades_official_builtins_across_versions(
        installed_year in 2027u32..2050,
        prepared_year in 2020u32..2027,
        with_pin in any::<bool>(),
    ) {
        let mut state = State::default();
        let installed_ver = format!("{installed_year}.1.0");
        let prepared_ver = format!("{prepared_year}.1.0");
        seed_plugin_in_state(
            &mut state,
            "builtin-prop",
            Some(&installed_ver),
            "installed-digest",
            Some(crate::builtin_plugins::OFFICIAL),
            Vec::new(),
            Vec::new(),
        );
        let prepared = make_prepared(
            "builtin-prop",
            Some(&prepared_ver),
            crate::builtin_plugins::OFFICIAL,
            &[],
            &[],
        );
        let pin = with_pin.then_some("installed-digest");
        let err = plan_install(&state, &prepared, pin)
            .err()
            .expect("older built-in version must never downgrade newer installed copy");
        prop_assert_eq!(err.code(), ErrorCode::InvalidArgument);
    }

    #[test]
    fn plan_install_upgrade_preserves_retained_server_ids_and_cleans_removed_exactly(
        // Each slot: (present_in_old, present_in_new, change_url_in_new)
        slots in proptest::collection::vec((any::<bool>(), any::<bool>(), any::<bool>()), 1..=6),
        same_source in any::<bool>(),
    ) {
        let mut state = State::default();
        let bot = Id::new();
        let user = Id::new();
        let old_source = "index:https://plugins.example.com";
        let new_source = if same_source {
            old_source
        } else {
            "index:https://other.example.com"
        };

        let mut old_servers = Vec::new();
        let mut retained_ids = HashSet::new();
        let mut expected_removed_ids = HashSet::new();
        let mut expected_removed_rules = HashSet::new();
        let mut expected_kept_rules = HashSet::new();
        let mut new_server_specs: Vec<(String, String)> = Vec::new();

        for (idx, &(in_old, in_new, change_url)) in slots.iter().enumerate() {
            let key = format!("srv-{idx}");
            let registered_name = format!("prop-pkg-{key}");
            let old_url = format!("https://s{idx}.example.com/mcp");
            let new_url = if change_url {
                format!("https://s{idx}-moved.example.com/mcp")
            } else {
                format!("https://S{idx}.EXAMPLE.COM:443/mcp/")
            };
            if in_old {
                let view = mcp_view(&registered_name, Some(&old_url), None);
                let sid = view.server;
                let rule = rule_view(bot, user, Some(sid), None);
                let retained = same_source && in_new && !change_url;
                if retained {
                    retained_ids.insert(sid);
                    expected_kept_rules.insert(rule.rule);
                } else {
                    expected_removed_ids.insert(sid);
                    expected_removed_rules.insert(rule.rule);
                }
                state.rules.push(rule);
                old_servers.push(view);
            }
            if in_new {
                new_server_specs.push((key, new_url));
            }
        }

        seed_plugin_in_state(
            &mut state,
            "prop-pkg",
            Some("1.0.0"),
            "v1-digest",
            Some(old_source),
            old_servers,
            Vec::new(),
        );
        let server_refs: Vec<(&str, &str)> = new_server_specs
            .iter()
            .map(|(n, u)| (n.as_str(), u.as_str()))
            .collect();
        let prepared = make_prepared("prop-pkg", Some("2.0.0"), new_source, &server_refs, &[]);
        let plan = plan_install(&state, &prepared, None).unwrap();
        prop_assert_eq!(plan.align_components, same_source);

        let published = PublishedPackage { stored: Vec::new() };
        let components = component_events(&plan, &published, user, false).unwrap();

        let resulting_ids: HashSet<Id> = components.server_ids.iter().copied().collect();
        for id in &retained_ids {
            prop_assert!(resulting_ids.contains(id), "retained server id must survive");
        }
        let actual_removed: HashSet<Id> = components.removed_server_ids.iter().copied().collect();
        prop_assert_eq!(actual_removed, expected_removed_ids);

        let actual_removed_rules: HashSet<Id> = rule_removals(&state, &components, user)
            .into_iter()
            .map(|draft| serde_json::from_value::<Id>(draft.data["rule"].clone()).unwrap())
            .collect();
        prop_assert_eq!(&actual_removed_rules, &expected_removed_rules);
        for kept_rule in &expected_kept_rules {
            prop_assert!(!actual_removed_rules.contains(kept_rule));
        }
    }
}

#[test]
fn check_package_allowed_mcp_domains_exempts_only_aligned_unchanged_servers() {
    let allowed = vec!["allowed.example.com".to_owned()];
    let old = vec![mcp_view(
        "legacy",
        Some("https://blocked.example.com/mcp"),
        None,
    )];
    let unchanged = PackageServer {
        key: "legacy".to_owned(),
        name: "legacy".to_owned(),
        transport: PackageTransport::Http {
            url: "https://blocked.example.com:443/mcp".to_owned(),
            headers: BTreeMap::new(),
        },
        auth_required: false,
    };
    let changed_url = PackageServer {
        key: "legacy".to_owned(),
        name: "legacy".to_owned(),
        transport: PackageTransport::Http {
            url: "https://other-blocked.example.com/mcp".to_owned(),
            headers: BTreeMap::new(),
        },
        auth_required: false,
    };
    let newly_added = PackageServer {
        key: "extra".to_owned(),
        name: "extra".to_owned(),
        transport: PackageTransport::Http {
            url: "https://blocked.example.com/extra".to_owned(),
            headers: BTreeMap::new(),
        },
        auth_required: false,
    };

    // Same-source in-place update with unchanged canonical URL stays exempt.
    assert!(
        check_package_allowed_mcp_domains(&allowed, std::slice::from_ref(&unchanged), &old, true)
            .is_ok()
    );

    // Cross-source replacement (align_components = false) creates a new server and is refused.
    let cross_source =
        check_package_allowed_mcp_domains(&allowed, std::slice::from_ref(&unchanged), &old, false)
            .expect_err("cross-source replacement must be checked against allowed_mcp_domains");
    assert_eq!(cross_source.code(), ErrorCode::McpDomainNotAllowed);

    // URL change on an existing server is refused.
    let changed = check_package_allowed_mcp_domains(&allowed, &[changed_url], &old, true)
        .expect_err("URL change to disallowed domain must be refused");
    assert_eq!(changed.code(), ErrorCode::McpDomainNotAllowed);

    // Adding a second disallowed server alongside an existing unchanged one is refused.
    let added = check_package_allowed_mcp_domains(&allowed, &[unchanged, newly_added], &old, true)
        .expect_err("newly added disallowed server must be refused");
    assert_eq!(added.code(), ErrorCode::McpDomainNotAllowed);
}
