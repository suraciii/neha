use super::super::test_support::{package, plugin_json, skill_md};
use super::super::validate;
use super::{MCP_SCHEMA, PackageServer, PackageTransport};
use crate::mcp::STDIO_REFUSAL;

#[test]
fn a_package_without_mcp_json_has_no_servers() {
    let files = package(&[("plugin.json", &plugin_json("weekly.tools"))]);

    let loaded = validate(&files).unwrap();

    assert!(loaded.servers.is_empty());
    assert!(loaded.skipped.is_empty());
}

#[test]
fn a_bad_mcp_json_disables_only_mcp() {
    // §7.2.2: a `mcp.json` that breaks its top-level rules disables MCP
    // and leaves every other component type loading.
    let manifest = plugin_json("weekly.tools");
    for mcp in [
        "not json",
        "[]",
        r#"{"$schema":"https://agent-plugins.org/schemas/1.0.0/mcp.schema.json"}"#,
        r#"{"$schema":"https://agent-plugins.org/schemas/2.0.0/mcp.schema.json","mcpServers":{}}"#,
        r#"{"$schema":"https://agent-plugins.org/schemas/1.0.0/mcp.schema.json","mcpServers":{},"x":1}"#,
        r#"{"$schema":"https://agent-plugins.org/schemas/1.0.0/mcp.schema.json","mcpServers":[]}"#,
        // The MCP version must be the one `plugin.json` names.
        r#"{"$schema":"https://agent-plugins.org/schemas/1.0.0/plugin.schema.json","mcpServers":{}}"#,
    ] {
        let files = package(&[
            ("plugin.json", &manifest),
            ("mcp.json", mcp),
            (
                "skills/summarize/SKILL.md",
                &skill_md("summarize", "Report."),
            ),
        ]);
        let loaded = validate(&files).expect("a bad mcp.json disables only MCP");

        assert!(loaded.servers.is_empty(), "{mcp} must load no server");
        assert_eq!(loaded.skills.len(), 1, "{mcp} must not hide a skill");
        assert_eq!(loaded.skipped.len(), 1, "{mcp}: {:?}", loaded.skipped);
        assert!(
            loaded.skipped[0].starts_with("mcp.json: "),
            "{:?}",
            loaded.skipped
        );
    }
}

#[test]
fn a_rejected_server_url_never_repeats_its_user_information() {
    let secret = "s3cret-token";
    let files = package(&[
        ("plugin.json", &plugin_json("weekly.tools")),
        (
            "mcp.json",
            &format!(
                r#"{{"$schema":"{MCP_SCHEMA}","mcpServers":{{"reports":{{"type":"streamable-http","url":"https://someone:{secret}@deploy.example.com/mcp"}}}}}}"#
            ),
        ),
    ]);

    let loaded = validate(&files).expect("an invalid server entry is skipped");

    assert!(loaded.servers.is_empty());
    assert_eq!(loaded.skipped.len(), 1, "{:?}", loaded.skipped);
    let report = &loaded.skipped[0];
    assert!(report.contains("`reports`"), "{report}");
    assert!(report.contains("`url`"), "{report}");
    assert!(
        !report.contains(secret),
        "a secret is never echoed: {report}"
    );
}

#[test]
fn a_rejected_server_url_never_repeats_its_query() {
    // A query may carry a credential (`?access_token=…`), so it is refused
    // like user information, and the fixed report names the entry and the
    // field, never the URL or what its query holds.
    let secret = "supersecret";
    let url = format!("https://example.com/mcp?access_token={secret}");
    let files = package(&[
        ("plugin.json", &plugin_json("weekly.tools")),
        (
            "mcp.json",
            &format!(
                r#"{{"$schema":"{MCP_SCHEMA}","mcpServers":{{"reports":{{"type":"streamable-http","url":"{url}"}}}}}}"#
            ),
        ),
    ]);

    let loaded = validate(&files).expect("a server entry with a query is skipped");

    assert!(loaded.servers.is_empty(), "{:?}", loaded.servers);
    assert_eq!(loaded.skipped.len(), 1, "{:?}", loaded.skipped);
    let report = &loaded.skipped[0];
    assert!(report.contains("`reports`"), "{report}");
    assert!(report.contains("`url`"), "{report}");
    assert!(report.contains("query"), "{report}");
    // Nothing a package reports may carry the URL or its query.
    assert!(
        !report.contains(secret),
        "a query is never echoed: {report}"
    );
    assert!(
        !report.contains("access_token"),
        "a query is never echoed: {report}"
    );
    assert!(
        !report.contains("example.com/mcp?"),
        "the URL is never echoed: {report}"
    );
    // The shared address rule refuses the query before a server is built.
    assert!(!super::valid_server_url(&url));
}

#[test]
fn reads_an_empty_server_list() {
    let files = package(&[
        ("plugin.json", &plugin_json("weekly.tools")),
        (
            "mcp.json",
            &format!(r#"{{"$schema":"{MCP_SCHEMA}","mcpServers":{{}}}}"#),
        ),
    ]);

    let loaded = validate(&files).expect("an empty server list is valid");

    assert!(loaded.servers.is_empty());
    assert!(loaded.skipped.is_empty());
}

#[test]
fn reads_a_streamable_http_server() {
    let files = package(&[
        ("plugin.json", &plugin_json("weekly.tools")),
        (
            "mcp.json",
            &format!(
                r#"{{"$schema":"{MCP_SCHEMA}","mcpServers":{{"reports":{{"type":"streamable-http","url":"https://deploy.example.com/mcp","headers":{{"X-Tenant":"public-tenant","Accept":"application/json"}}}}}}}}"#
            ),
        ),
    ]);

    let loaded = validate(&files).expect("a streamable-http server reads");

    assert_eq!(
        loaded.servers,
        [PackageServer {
            key: "reports".to_owned(),
            name: "weekly-tools-reports".to_owned(),
            auth_required: false,
            transport: PackageTransport::Http {
                url: "https://deploy.example.com/mcp".to_owned(),
                headers: [
                    ("Accept".to_owned(), "application/json".to_owned()),
                    ("X-Tenant".to_owned(), "public-tenant".to_owned()),
                ]
                .into_iter()
                .collect(),
            },
        }]
    );
    assert!(loaded.skipped.is_empty(), "{:?}", loaded.skipped);
}

#[test]
fn reads_a_server_on_a_loopback_address() {
    let files = package(&[
        ("plugin.json", &plugin_json("weekly.tools")),
        (
            "mcp.json",
            &format!(
                r#"{{"$schema":"{MCP_SCHEMA}","mcpServers":{{"local":{{"type":"streamable-http","url":"http://127.0.0.1:9000/mcp"}},"v6":{{"type":"streamable-http","url":"http://[::1]:9000/mcp"}},"named":{{"type":"streamable-http","url":"http://localhost:9000/mcp"}}}}}}"#
            ),
        ),
    ]);

    let loaded = validate(&files).expect("loopback http needs no certificate");

    assert_eq!(
        loaded
            .servers
            .iter()
            .map(|server| server.name.as_str())
            .collect::<Vec<_>>(),
        [
            "weekly-tools-local",
            "weekly-tools-named",
            "weekly-tools-v6"
        ]
    );
}

#[test]
fn skips_stdio_servers_with_the_fixed_migration_guidance() {
    // Space no longer launches stdio servers. A standard entry declared by
    // `type`, and a host-shaped entry that only carries a command, are each
    // skipped as one server entry (§7.2.2) and reported with the fixed
    // guidance, without echoing a command, argument, environment value, key,
    // or the package's name.
    let files = package(&[
        ("plugin.json", &plugin_json("weekly.tools")),
        (
            "mcp.json",
            &format!(
                r#"{{"$schema":"{MCP_SCHEMA}","mcpServers":{{"plain":{{"type":"stdio","command":"./bin/server","args":["--token","s3cret-arg"],"env":{{"API_KEY":"sk-live-value"}},"cwd":"${{PLUGIN_DATA}}"}},"declared":{{"type":"stdio","command":"node"}},"shaped":{{"command":"npx","args":["-y","@example/server"]}},"remote":{{"type":"streamable-http","url":"https://deploy.example.com/mcp"}}}}}}"#
            ),
        ),
    ]);

    let loaded = validate(&files).expect("the package loads around its stdio entries");

    assert_eq!(
        loaded
            .servers
            .iter()
            .map(|server| server.name.as_str())
            .collect::<Vec<_>>(),
        ["weekly-tools-remote"],
        "only the Streamable HTTP server registers"
    );
    assert_eq!(
        loaded.skipped,
        [
            format!("mcp.json: {STDIO_REFUSAL}"),
            format!("mcp.json: {STDIO_REFUSAL}"),
            format!("mcp.json: {STDIO_REFUSAL}"),
        ]
    );
    let report = loaded.skipped.join("\n");
    for path in ["HTTP or OAuth MCP server", "Skill scripts", "Computer MCP"] {
        assert!(
            report.contains(path),
            "the guidance lacks {path:?}: {report}"
        );
    }
    for echoed in [
        "s3cret-arg",
        "sk-live-value",
        "./bin/server",
        "node",
        "npx",
        "@example/server",
        "plain",
        "declared",
        "shaped",
        "weekly.tools",
    ] {
        assert!(
            !report.contains(echoed),
            "the report repeats package data `{echoed}`: {report}"
        );
    }
}

#[test]
fn skips_a_transport_the_space_does_not_support() {
    let files = package(&[
        ("plugin.json", &plugin_json("weekly.tools")),
        (
            "mcp.json",
            &format!(
                r#"{{"$schema":"{MCP_SCHEMA}","mcpServers":{{"legacy":{{"type":"sse","url":"https://legacy.example.com/sse"}},"carrier":{{"type":"carrier-pigeon","url":"https://example.com"}}}}}}"#
            ),
        ),
    ]);

    let loaded = validate(&files).expect("an unsupported transport skips one entry");

    assert!(loaded.servers.is_empty(), "{:?}", loaded.servers);
    // Reports arrive in the order the entries are keyed, which is sorted.
    assert_eq!(
        loaded.skipped,
        [
            "mcp.json: the server `carrier` names the unknown transport `carrier-pigeon`",
            "mcp.json: the server `legacy` uses the sse transport, which this Space does not \
                 support",
        ]
    );
}

#[test]
fn skips_a_server_entry_that_does_not_conform() {
    let manifest = plugin_json("weekly.tools");
    for entry in [
        r#"{"type":"streamable-http","url":"https://deploy.example.com/mcp","args":[]}"#,
        r#"{"type":"streamable-http"}"#,
        r#"{"type":"streamable-http","url":"http://deploy.example.com/mcp"}"#,
        r#"{"type":"streamable-http","url":"ftp://deploy.example.com/mcp"}"#,
        r#"{"type":"streamable-http","url":"https://someone:secret@deploy.example.com/mcp"}"#,
        r#"{"type":"streamable-http","url":"https://deploy.example.com/mcp#fragment"}"#,
        r#"{"type":"streamable-http","url":"https://deploy.example.com/mcp?access_token=secret"}"#,
        r#"{"type":"streamable-http","url":"https://deploy.example.com/mcp","headers":[]}"#,
        r#"{"type":"streamable-http","url":"https://deploy.example.com/mcp","headers":{"X-Tenant":3}}"#,
        r#"{"type":"streamable-http","url":"https://deploy.example.com/mcp","headers":{"X Tenant":"ok"}}"#,
        r#"{"type":"streamable-http","url":"https://deploy.example.com/mcp","headers":{"X-Tenant":"one\nX-Evil: two"}}"#,
        r#"{"type":"streamable-http","url":"https://deploy.example.com/mcp","headers":{"X-Tenant":"a","x-tenant":"b"}}"#,
        r#"{"type":"streamable-http","url":"https://deploy.example.com/mcp","headers":{"":"b"}}"#,
        "42",
        "[]",
    ] {
        let files = package(&[
            ("plugin.json", &manifest),
            (
                "mcp.json",
                &format!(r#"{{"$schema":"{MCP_SCHEMA}","mcpServers":{{"reports":{entry}}}}}"#),
            ),
        ]);
        let loaded = validate(&files).expect("an invalid entry skips one server");
        assert!(
            loaded.servers.is_empty(),
            "{entry} must load no server, loaded {:?}",
            loaded.servers
        );
        assert!(!loaded.skipped.is_empty(), "{entry} must be reported");
    }
}

#[test]
fn skips_a_server_the_space_cannot_name() {
    let files = package(&[
        ("plugin.json", &plugin_json("weekly.tools")),
        (
            "mcp.json",
            &format!(
                r#"{{"$schema":"{MCP_SCHEMA}","mcpServers":{{"re ports":{{"type":"streamable-http","url":"https://deploy.example.com/mcp"}},"under_score":{{"type":"streamable-http","url":"https://deploy.example.com/mcp"}},"0123456789012345678901234567890123":{{"type":"streamable-http","url":"https://deploy.example.com/mcp"}}}}}}"#
            ),
        ),
    ]);

    let loaded = validate(&files).expect("an unnameable server is skipped");

    assert!(loaded.servers.is_empty());
    assert_eq!(loaded.skipped.len(), 3, "{:?}", loaded.skipped);
}

#[test]
fn two_keys_never_name_one_server() {
    // The name a key composes is injective, so the collision report is a
    // guard rather than a case a package can reach.
    let files = package(&[
        ("plugin.json", &plugin_json("weekly.tools")),
        (
            "mcp.json",
            &format!(
                r#"{{"$schema":"{MCP_SCHEMA}","mcpServers":{{"reports":{{"type":"streamable-http","url":"https://a.example.com/mcp"}},"Reports":{{"type":"streamable-http","url":"https://b.example.com/mcp"}}}}}}"#
            ),
        ),
    ]);

    let loaded = validate(&files).unwrap();

    assert_eq!(loaded.servers.len(), 2);
    assert!(loaded.skipped.is_empty(), "{:?}", loaded.skipped);
}
