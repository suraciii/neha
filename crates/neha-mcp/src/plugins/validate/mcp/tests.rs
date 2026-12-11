use super::super::test_support::{package, plugin_json, skill_md};
use super::super::validate;
use super::{MCP_SCHEMA, PackageServer, PackageTransport, reserved_stdio_env_name};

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
fn reads_a_stdio_server() {
    let files = package(&[
        ("plugin.json", &plugin_json("weekly.tools")),
        (
            "mcp.json",
            &format!(
                r#"{{"$schema":"{MCP_SCHEMA}","mcpServers":{{"validator":{{"type":"stdio","command":"node","args":["--title","${{PLUGIN_ROOT}}/bin/server.js","${{PLUGIN_DATA}}/work"],"env":{{"CONFIG":"${{PLUGIN_ROOT}}/config.json","DATA":"${{PLUGIN_DATA}}"}},"cwd":"${{PLUGIN_DATA}}/work"}}}}}}"#
            ),
        ),
    ]);

    let loaded = validate(&files).expect("a stdio server reads");

    assert_eq!(
        loaded.servers,
        [PackageServer {
            key: "validator".to_owned(),
            name: "weekly-tools-validator".to_owned(),
            auth_required: false,
            transport: PackageTransport::Stdio(neha::record::StdioServer {
                command: "node".to_owned(),
                args: vec![
                    "--title".to_owned(),
                    "${PLUGIN_ROOT}/bin/server.js".to_owned(),
                    "${PLUGIN_DATA}/work".to_owned(),
                ],
                env: [
                    ("CONFIG".to_owned(), "${PLUGIN_ROOT}/config.json".to_owned()),
                    ("DATA".to_owned(), "${PLUGIN_DATA}".to_owned()),
                ]
                .into_iter()
                .collect(),
                cwd: Some("work".to_owned()),
                data_cwd: true,
            }),
        }]
    );
    assert!(loaded.skipped.is_empty(), "{:?}", loaded.skipped);
}

#[test]
fn a_reserved_environment_variable_skips_its_server() {
    // §9.2: `PLUGIN_ROOT` and `PLUGIN_DATA` are the client's to set, and the
    // Space sets the `NEHA_` variables it documents. A package that defines
    // one makes that server configuration invalid, and the report never
    // repeats the value the package wrote for it.
    let files = package(&[
        ("plugin.json", &plugin_json("weekly.tools")),
        (
            "mcp.json",
            &format!(
                r#"{{"$schema":"{MCP_SCHEMA}","mcpServers":{{"valid":{{"type":"stdio","command":"node","env":{{"CONFIG":"${{PLUGIN_ROOT}}/config.json","MODE":"strict"}}}},"root":{{"type":"stdio","command":"node","env":{{"PLUGIN_ROOT":"root-injection"}}}},"data":{{"type":"stdio","command":"node","env":{{"PLUGIN_DATA":"data-injection"}}}},"token":{{"type":"stdio","command":"node","env":{{"NEHA_MCP_TOKEN":"token-injection"}}}},"home":{{"type":"stdio","command":"node","env":{{"NEHA_HOME":"home-injection"}}}},"unsandboxed":{{"type":"stdio","command":"node","env":{{"NEHA_ALLOW_UNSANDBOXED_MCP":"one-injection"}}}}}}}}"#
            ),
        ),
    ]);

    let loaded = validate(&files).expect("a reserved environment variable skips one server");

    // The rest of the package loads, with an ordinary environment intact.
    assert_eq!(
        loaded
            .servers
            .iter()
            .map(|server| server.name.as_str())
            .collect::<Vec<_>>(),
        ["weekly-tools-valid"]
    );
    let PackageTransport::Stdio(valid) = &loaded.servers[0].transport else {
        panic!("the valid server is a stdio server");
    };
    assert_eq!(
        valid.env,
        [
            ("CONFIG".to_owned(), "${PLUGIN_ROOT}/config.json".to_owned()),
            ("MODE".to_owned(), "strict".to_owned()),
        ]
        .into_iter()
        .collect()
    );

    // Each reserved name skips its own entry, in the shape every invalid
    // entry is reported in, and no value the package wrote reaches it.
    assert_eq!(loaded.skipped.len(), 5, "{:?}", loaded.skipped);
    for report in &loaded.skipped {
        assert!(report.starts_with("mcp.json: the server `"), "{report}");
        assert!(report.contains("`env`"), "{report}");
    }
    let reports = loaded.skipped.join("\n");
    for value in [
        "root-injection",
        "data-injection",
        "token-injection",
        "home-injection",
        "one-injection",
    ] {
        assert!(!reports.contains(value), "the report repeats `{value}`");
    }
}

#[test]
fn reserved_environment_names_follow_the_platforms_case_rule() {
    for name in [
        "PLUGIN_ROOT",
        "PLUGIN_DATA",
        "NEHA_MCP_TOKEN",
        "NEHA_HOME",
        "NEHA_ALLOW_UNSANDBOXED_MCP",
    ] {
        assert!(reserved_stdio_env_name(name), "`{name}` is reserved");
    }
    // An environment name is case-sensitive on Unix and case-insensitive
    // on Windows, so only Windows reads a lowercase spelling as reserved.
    if cfg!(windows) {
        assert!(reserved_stdio_env_name("plugin_root"));
        assert!(reserved_stdio_env_name("neha_mcp_token"));
    } else {
        assert!(!reserved_stdio_env_name("plugin_root"));
        assert!(!reserved_stdio_env_name("neha_mcp_token"));
    }
    assert!(!reserved_stdio_env_name("CONFIG"));
}

#[test]
fn reads_a_plugin_relative_stdio_command_and_a_root_cwd() {
    let files = package(&[
        ("plugin.json", &plugin_json("weekly.tools")),
        (
            "mcp.json",
            &format!(
                r#"{{"$schema":"{MCP_SCHEMA}","mcpServers":{{"root":{{"type":"stdio","command":"./bin/server","cwd":"${{PLUGIN_ROOT}}"}},"validator":{{"type":"stdio","command":"./bin/../server","cwd":"${{PLUGIN_ROOT}}/data/../bin"}}}}}}"#
            ),
        ),
    ]);

    let loaded = validate(&files).expect("a plugin-relative command and cwd read");

    let [root, relative] = loaded.servers.as_slice() else {
        panic!("two servers load: {:?}", loaded.servers);
    };
    let PackageTransport::Stdio(root) = &root.transport else {
        panic!("the root server is a stdio server");
    };
    // `${PLUGIN_ROOT}` names the plugin root itself, which is the default.
    assert_eq!(root.command, "./bin/server");
    assert_eq!(root.cwd, None);
    assert!(!root.data_cwd);
    let PackageTransport::Stdio(relative) = &relative.transport else {
        panic!("the relative server is a stdio server");
    };
    // The command is resolved against the plugin root. The working
    // directory keeps the symbolic relative path, `..` included: a launch
    // expands it against the real roots and normalizes it there.
    assert_eq!(relative.command, "./server");
    assert_eq!(relative.cwd.as_deref(), Some("data/../bin"));
    assert!(!relative.data_cwd);
    assert!(loaded.skipped.is_empty(), "{:?}", loaded.skipped);
}

#[test]
fn reads_each_working_directory_form() {
    let files = package(&[
        ("plugin.json", &plugin_json("weekly.tools")),
        (
            "mcp.json",
            &format!(
                r#"{{"$schema":"{MCP_SCHEMA}","mcpServers":{{"relative":{{"type":"stdio","command":"node","cwd":"./sub/dir"}},"root":{{"type":"stdio","command":"node","cwd":"${{PLUGIN_ROOT}}/sub"}},"data":{{"type":"stdio","command":"node","cwd":"${{PLUGIN_DATA}}/sub"}},"nested":{{"type":"stdio","command":"node","cwd":"${{PLUGIN_DATA}}/a/b"}},"literal":{{"type":"stdio","command":"node","cwd":"${{PLUGIN_ROOT}}/a/${{UNKNOWN}}/b"}},"literal-data":{{"type":"stdio","command":"node","cwd":"./${{UNKNOWN}}"}},"second-data":{{"type":"stdio","command":"node","cwd":"${{PLUGIN_DATA}}/cache${{PLUGIN_DATA}}"}},"second-root":{{"type":"stdio","command":"node","cwd":"${{PLUGIN_ROOT}}/a${{PLUGIN_ROOT}}/b"}},"second-cross":{{"type":"stdio","command":"node","cwd":"${{PLUGIN_ROOT}}/a/${{PLUGIN_DATA}}/b"}},"second-relative":{{"type":"stdio","command":"node","cwd":"./a/${{PLUGIN_DATA}}"}},"popped":{{"type":"stdio","command":"node","cwd":"${{PLUGIN_DATA}}/a/../b"}},"popped-placeholder":{{"type":"stdio","command":"node","cwd":"${{PLUGIN_DATA}}/a/${{PLUGIN_ROOT}}/../b"}}}}}}"#
            ),
        ),
    ]);

    let loaded = validate(&files).expect("each working directory form reads");

    let cwd = |key: &str| {
        let server = loaded
            .servers
            .iter()
            .find(|server| server.key == key)
            .unwrap_or_else(|| panic!("the `{key}` server loads"));
        let PackageTransport::Stdio(stdio) = &server.transport else {
            panic!("the `{key}` server is a stdio server");
        };
        (stdio.cwd.clone(), stdio.data_cwd)
    };
    // The record keeps the exact root form: the relative path, and the one
    // bit that names the root it hangs from. A `./` path is root-relative
    // like a `${PLUGIN_ROOT}` path, so `./sub/dir` and `${PLUGIN_ROOT}/sub`
    // differ only in their path.
    assert_eq!(cwd("relative"), (Some("sub/dir".to_owned()), false));
    assert_eq!(cwd("root"), (Some("sub".to_owned()), false));
    assert_eq!(cwd("data"), (Some("sub".to_owned()), true));
    assert_eq!(cwd("nested"), (Some("a/b".to_owned()), true));
    // Only the two Agent Plugins placeholders are expanded, and only in one
    // pass: any other `${...}` text is a literal directory name.
    assert_eq!(cwd("literal"), (Some("a/${UNKNOWN}/b".to_owned()), false));
    assert_eq!(cwd("literal-data"), (Some("${UNKNOWN}".to_owned()), false));
    // A second recognized placeholder expands where it stands when the
    // launch rebuilds the leading form; containment is checked on that
    // expansion, and the record keeps the relative text symbolically.
    assert_eq!(
        cwd("second-data"),
        (Some("cache${PLUGIN_DATA}".to_owned()), true)
    );
    assert_eq!(
        cwd("second-root"),
        (Some("a${PLUGIN_ROOT}/b".to_owned()), false)
    );
    assert_eq!(
        cwd("second-cross"),
        (Some("a/${PLUGIN_DATA}/b".to_owned()), false)
    );
    assert_eq!(
        cwd("second-relative"),
        (Some("a/${PLUGIN_DATA}".to_owned()), false)
    );
    // A `..` stays in the symbolic form too: whether it removes a plain
    // component or one that holds a placeholder depends on the expansion,
    // so the loader keeps it and the launch normalizes it against the real
    // roots.
    assert_eq!(cwd("popped"), (Some("a/../b".to_owned()), true));
    assert_eq!(
        cwd("popped-placeholder"),
        (Some("a/${PLUGIN_ROOT}/../b".to_owned()), true)
    );
    assert!(loaded.skipped.is_empty(), "{:?}", loaded.skipped);
}

/// §9.2 expands every recognized placeholder in `cwd` in one textual pass.
/// The record keeps the relative path symbolic: the roots the placeholders
/// name are not known while the package is read, so the loader keeps the
/// expression, and an install and a launch resolve it against the real
/// roots. Only what the text alone establishes is refused here.
#[test]
fn a_second_placeholder_stays_symbolic_for_the_install_and_the_launch() {
    let folder = |cwd: &str| {
        let files = package(&[
            ("plugin.json", &plugin_json("weekly.tools")),
            (
                "mcp.json",
                &format!(
                    r#"{{"$schema":"{MCP_SCHEMA}","mcpServers":{{"validator":{{"type":"stdio","command":"node","cwd":"{cwd}"}}}}}}"#
                ),
            ),
        ]);
        let loaded = validate(&files).expect("the package loads around the entry");
        (loaded.servers, loaded.skipped)
    };

    // A literal `${UNKNOWN}` is not a placeholder the client expands: it
    // names a directory component and reads.
    let (servers, skipped) = folder("./a/${UNKNOWN}/b");
    assert!(skipped.is_empty(), "{skipped:?}");
    let PackageTransport::Stdio(stdio) = &servers[0].transport else {
        panic!("the server is a stdio server");
    };
    assert_eq!(stdio.cwd.as_deref(), Some("a/${UNKNOWN}/b"));
    assert!(!stdio.data_cwd);

    // A second recognized placeholder is kept where it stands: the record
    // keeps the relative form symbolic, with only its `.` components
    // dropped, and only an expansion against the real roots says how many
    // components the placeholder contributes.
    for (entry, expected) in [
        ("${PLUGIN_DATA}/cache${PLUGIN_DATA}", "cache${PLUGIN_DATA}"),
        (
            "${PLUGIN_DATA}/./cache${PLUGIN_DATA}",
            "cache${PLUGIN_DATA}",
        ),
    ] {
        let (servers, skipped) = folder(entry);
        assert!(skipped.is_empty(), "{entry}: {skipped:?}");
        let PackageTransport::Stdio(stdio) = &servers[0].transport else {
            panic!("the server is a stdio server");
        };
        assert_eq!(stdio.cwd.as_deref(), Some(expected), "{entry}");
        assert!(stdio.data_cwd, "{entry}");
    }

    // A `..` after a component that holds a placeholder stays in the
    // symbolic form: the launch expands the same expression against the
    // real roots and normalizes to one directory. Resolving it here, with
    // roots this machine can name, shows how the recorded expression is
    // turned into the directory a server starts in.
    let (servers, skipped) = folder("${PLUGIN_DATA}/a/${PLUGIN_ROOT}/../b");
    assert!(skipped.is_empty(), "{skipped:?}");
    let PackageTransport::Stdio(stdio) = &servers[0].transport else {
        panic!("the server is a stdio server");
    };
    assert!(stdio.data_cwd);
    assert_eq!(stdio.cwd.as_deref(), Some("a/${PLUGIN_ROOT}/../b"));
    let plugin_root = std::env::temp_dir().join("neha-plugin-root");
    let plugin_data = std::env::temp_dir().join("neha-plugin-data");
    let resolved = crate::stdio::resolve_launch_cwd(
        &plugin_data,
        stdio.cwd.as_deref().unwrap_or_default(),
        &plugin_root,
        &plugin_data,
    )
    .expect("the recorded expression names a directory inside the data root");
    let mut expected = plugin_data.join("a");
    for component in plugin_root.components() {
        if let std::path::Component::Normal(name) = component {
            expected.push(name);
        }
    }
    expected.pop();
    expected.push("b");
    assert_eq!(resolved, expected, "the launch normalizes the same `..`");
    assert!(resolved.starts_with(&plugin_data));

    // The real roots are several components deep — under the Space's home,
    // the package name, and its digest — so this expression stays inside
    // the data root even though the placeholder text alone looks like it
    // removes two components. The loader must not decide that with a
    // stand-in root: it keeps the expression, and the install expands it
    // against the roots it publishes.
    let (servers, skipped) = folder("${PLUGIN_DATA}/${PLUGIN_ROOT}/../../work");
    assert!(skipped.is_empty(), "{skipped:?}");
    let [server] = servers.as_slice() else {
        panic!("one server loads: {servers:?}");
    };
    let PackageTransport::Stdio(stdio) = &server.transport else {
        panic!("the server is a stdio server");
    };
    assert!(stdio.data_cwd);
    assert_eq!(stdio.cwd.as_deref(), Some("${PLUGIN_ROOT}/../../work"));

    // A `..` that appears before any placeholder removes components of the
    // recorded path itself: it names the root's parent wherever the root
    // is, so the text alone refuses it.
    for entry in [
        "${PLUGIN_DATA}/../${PLUGIN_ROOT}",
        "${PLUGIN_ROOT}/../x",
        "${PLUGIN_ROOT}/a/../../${PLUGIN_DATA}",
    ] {
        let (servers, skipped) = folder(entry);
        assert!(servers.is_empty(), "{entry}: {servers:?}");
        assert_eq!(skipped.len(), 1, "{entry}: {skipped:?}");
        assert!(skipped[0].contains("`cwd`"), "{entry}: {skipped:?}");
    }
}

#[test]
fn reads_a_data_rooted_stdio_server() {
    let files = package(&[
        ("plugin.json", &plugin_json("weekly.tools")),
        (
            "mcp.json",
            &format!(
                r#"{{"$schema":"{MCP_SCHEMA}","mcpServers":{{"validator":{{"type":"stdio","command":"node","env":{{"CACHE":"${{PLUGIN_DATA}}/cache"}},"cwd":"${{PLUGIN_DATA}}"}}}}}}"#
            ),
        ),
    ]);

    let loaded = validate(&files).expect("a data-rooted stdio server reads");

    let [server] = loaded.servers.as_slice() else {
        panic!("one server loads: {:?}", loaded.servers);
    };
    let PackageTransport::Stdio(stdio) = &server.transport else {
        panic!("the server is a stdio server");
    };
    assert_eq!(stdio.cwd, None, "the data directory itself is the cwd");
    assert!(stdio.data_cwd);
    assert_eq!(
        stdio.env.get("CACHE").map(String::as_str),
        Some("${PLUGIN_DATA}/cache")
    );
    assert!(loaded.skipped.is_empty(), "{:?}", loaded.skipped);
}

#[test]
fn unrecognized_placeholders_in_arguments_stay_literal() {
    // §4.1 rule 5: arguments and environment values are opaque strings,
    // and §9.2: text that is not a placeholder remains literal. They are
    // not paths, so no containment rule applies to them.
    let files = package(&[
        ("plugin.json", &plugin_json("weekly.tools")),
        (
            "mcp.json",
            &format!(
                r#"{{"$schema":"{MCP_SCHEMA}","mcpServers":{{"validator":{{"type":"stdio","command":"node","args":["--home","${{HOME}}"],"env":{{"PATH_PART":"${{HOME}}/bin:${{PLUGIN_DATA}}/bin"}}}}}}}}"#
            ),
        ),
    ]);

    let loaded = validate(&files).expect("a literal placeholder stays literal");

    let [server] = loaded.servers.as_slice() else {
        panic!("one server loads: {:?}", loaded.servers);
    };
    let PackageTransport::Stdio(stdio) = &server.transport else {
        panic!("the server is a stdio server");
    };
    assert_eq!(stdio.args, vec!["--home".to_owned(), "${HOME}".to_owned()]);
    assert_eq!(
        stdio.env.get("PATH_PART").map(String::as_str),
        Some("${HOME}/bin:${PLUGIN_DATA}/bin")
    );
}

#[test]
fn skips_a_transport_the_space_does_not_support() {
    let files = package(&[
        ("plugin.json", &plugin_json("weekly.tools")),
        (
            "mcp.json",
            &format!(
                r#"{{"$schema":"{MCP_SCHEMA}","mcpServers":{{"validator":{{"type":"stdio","command":"./bin/validator"}},"legacy":{{"type":"sse","url":"https://legacy.example.com/sse"}},"carrier":{{"type":"carrier-pigeon","url":"https://example.com"}}}}}}"#
            ),
        ),
    ]);

    let loaded = validate(&files).expect("an unsupported transport skips one entry");

    // The stdio server loads; the deprecated and the unknown transports
    // are reported and skipped, and the rest of the package still loads.
    assert_eq!(loaded.servers.len(), 1, "{:?}", loaded.servers);
    assert_eq!(loaded.servers[0].name, "weekly-tools-validator");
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
fn skips_a_stdio_entry_that_does_not_conform() {
    let manifest = plugin_json("weekly.tools");
    // An invalid entry skips exactly that server and answers one report that
    // never repeats what the package wrote.
    let refuses = |entry: &str| {
        let files = package(&[
            ("plugin.json", &manifest),
            (
                "mcp.json",
                &format!(r#"{{"$schema":"{MCP_SCHEMA}","mcpServers":{{"validator":{entry}}}}}"#),
            ),
        ]);
        let loaded = validate(&files).expect("an invalid entry skips one server");
        assert!(
            loaded.servers.is_empty(),
            "{entry} must load no server, loaded {:?}",
            loaded.servers
        );
        assert_eq!(loaded.skipped.len(), 1, "{entry}: {:?}", loaded.skipped);
        assert!(
            loaded.skipped[0].starts_with("mcp.json: the server `validator` "),
            "{entry}: {:?}",
            loaded.skipped
        );
    };
    for entry in [
        // A command is one executable token, either a bare name or a
        // plugin-relative `./` path.
        r#"{"type":"stdio"}"#,
        r#"{"type":"stdio","command":""}"#,
        r#"{"type":"stdio","command":"bin/server"}"#,
        r#"{"type":"stdio","command":"/bin/server"}"#,
        r#"{"type":"stdio","command":"../bin/server"}"#,
        // A `./` path is resolved against the root: a `..` that leaves it
        // after resolution is an escape like any other.
        r#"{"type":"stdio","command":"./../bin/server"}"#,
        r#"{"type":"stdio","command":"./bin/../../server"}"#,
        r#"{"type":"stdio","command":"node server.js"}"#,
        r#"{"type":"stdio","command":"node;rm -rf /"}"#,
        r#"{"type":"stdio","command":"node|cat"}"#,
        r#"{"type":"stdio","command":"node\u0000"}"#,
        // The fields a stdio entry cannot carry.
        r#"{"type":"stdio","command":"node","url":"https://example.com/mcp"}"#,
        r#"{"type":"stdio","command":"node","headers":{"X-Tenant":"public"}}"#,
        r#"{"type":"stdio","command":"node","user":"someone"}"#,
        r#"{"type":"stdio","command":"node","args":"--flag"}"#,
        r#"{"type":"stdio","command":"node","args":["--flag",3]}"#,
        r#"{"type":"stdio","command":"node","env":[]}"#,
        r#"{"type":"stdio","command":"node","env":{"CONFIG":3}}"#,
        r#"{"type":"stdio","command":"node","env":{"A-B":"x"}}"#,
        r#"{"type":"stdio","command":"node","env":{"1A":"x"}}"#,
        r#"{"type":"stdio","command":"node","env":{"":"x"}}"#,
        r#"{"type":"stdio","command":"node","cwd":3}"#,
        // A working directory is a bounded `/`-separated relative path
        // rooted at one of the two placeholders or `./`, and a component
        // is plain text: no backslash, control character, or drive or
        // stream separator.
        r#"{"type":"stdio","command":"node","cwd":""}"#,
        r#"{"type":"stdio","command":"node","cwd":"data"}"#,
        r#"{"type":"stdio","command":"node","cwd":"/data"}"#,
        r#"{"type":"stdio","command":"node","cwd":"${PLUGIN_ROOT}x"}"#,
        r#"{"type":"stdio","command":"node","cwd":"${HOME}/data"}"#,
        r#"{"type":"stdio","command":"node","cwd":"$PLUGIN_DATA/x"}"#,
        r#"{"type":"stdio","command":"node","cwd":"${PLUGIN_ROOT}//data"}"#,
        r#"{"type":"stdio","command":"node","cwd":".//data"}"#,
        r#"{"type":"stdio","command":"node","cwd":"${PLUGIN_ROOT}/C:/data"}"#,
        r#"{"type":"stdio","command":"node","cwd":"${PLUGIN_ROOT}/a\\b"}"#,
        r#"{"type":"stdio","command":"node","cwd":"${PLUGIN_ROOT}/a\u0000b"}"#,
        // A `..` that appears before any placeholder removes components of
        // the recorded path itself, so it names the root's parent wherever
        // the root is.
        r#"{"type":"stdio","command":"node","cwd":"${PLUGIN_ROOT}/../x"}"#,
        r#"{"type":"stdio","command":"node","cwd":"${PLUGIN_DATA}/../../x"}"#,
        r#"{"type":"stdio","command":"node","cwd":"${PLUGIN_DATA}/../${PLUGIN_ROOT}"}"#,
        r#"{"type":"stdio","command":"node","cwd":"${PLUGIN_ROOT}/../${PLUGIN_DATA}/x"}"#,
        r#"{"type":"stdio","command":"node","cwd":"${PLUGIN_ROOT}/a/../../${PLUGIN_DATA}"}"#,
    ] {
        refuses(entry);
    }

    // A `cwd` above the record's bound is refused like any other text the
    // record cannot hold.
    let entry = format!(
        r#"{{"type":"stdio","command":"node","cwd":"${{PLUGIN_ROOT}}/{}"}}"#,
        "a".repeat(neha::record::MAX_MCP_CWD_BYTES)
    );
    refuses(&entry);
}

#[test]
fn an_invalid_stdio_entry_leaves_a_mixed_package_loading() {
    let files = package(&[
        ("plugin.json", &plugin_json("weekly.tools")),
        (
            "mcp.json",
            &format!(
                r#"{{"$schema":"{MCP_SCHEMA}","mcpServers":{{"web":{{"type":"streamable-http","url":"https://deploy.example.com/mcp"}},"local":{{"type":"stdio","command":"./bin/local","args":["--data","${{PLUGIN_DATA}}/local"],"cwd":"${{PLUGIN_DATA}}"}},"broken":{{"type":"stdio","command":"../bin/broken"}}}}}}"#
            ),
        ),
    ]);

    let loaded = validate(&files).expect("the package loads around the invalid server");

    // What §7.2.2 isolates to one entry: the two valid servers load, and
    // the invalid one is reported.
    assert_eq!(
        loaded
            .servers
            .iter()
            .map(|server| server.name.as_str())
            .collect::<Vec<_>>(),
        ["weekly-tools-local", "weekly-tools-web"]
    );
    let PackageTransport::Stdio(stdio) = &loaded.servers[0].transport else {
        panic!("the local server is a stdio server");
    };
    assert_eq!(stdio.command, "./bin/local");
    assert_eq!(stdio.cwd, None);
    assert!(stdio.data_cwd);
    assert_eq!(loaded.skipped.len(), 1, "{:?}", loaded.skipped);
    assert!(
        loaded.skipped[0].contains("`broken`"),
        "{:?}",
        loaded.skipped
    );
    assert!(
        loaded.skipped[0].contains("`command`"),
        "{:?}",
        loaded.skipped
    );
    // The report never repeats the command a package wrote.
    assert!(
        !loaded.skipped[0].contains("../bin/broken"),
        "{:?}",
        loaded.skipped
    );
}

#[test]
fn a_command_that_escapes_after_canonicalization_skips_its_server() {
    let files = package(&[
        ("plugin.json", &plugin_json("weekly.tools")),
        (
            "mcp.json",
            &format!(
                r#"{{"$schema":"{MCP_SCHEMA}","mcpServers":{{"relative":{{"type":"stdio","command":"./../bin/server"}},"absolute":{{"type":"stdio","command":"/bin/server"}}}}}}"#
            ),
        ),
    ]);

    let loaded = validate(&files).expect("an escaping command skips one server");

    // A `./` path is resolved against the plugin root before it is kept,
    // so a `..` that leaves it fails containment; an absolute path names
    // no form of command the entry may carry. Either way only the entry is
    // invalid, and the command token never reaches the report.
    assert!(loaded.servers.is_empty(), "{:?}", loaded.servers);
    assert_eq!(loaded.skipped.len(), 2, "{:?}", loaded.skipped);
    let reports = loaded.skipped.join("\n");
    assert!(!reports.contains("../bin/server"), "{reports}");
    assert!(!reports.contains("/bin/server"), "{reports}");
    for report in &loaded.skipped {
        assert!(report.starts_with("mcp.json: the server `"), "{report}");
        assert!(report.contains("`command`"), "{report}");
    }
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
