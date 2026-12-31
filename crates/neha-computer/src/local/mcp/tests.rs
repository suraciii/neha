use super::config::*;
use super::process::{
    AUGMENTED_PATH_CALLS, SAFE_ENV_KEYS, default_server_cwd, is_cmd_script, quote_cmd_arg,
    quote_cmd_command, resolve_windows_command_in, windows_search_environment,
};
use super::redact::{
    INHERITED_PROXY_READS, MCP_OMITTED_TEXT, redact_text, redact_text_against, url_credentials,
};
use super::rpc::{
    MAX_IMAGE_DATA_BYTES, image_bytes_too_large, image_data_too_large, parse_call_result,
    parse_tool, write_message,
};
use super::*;
use crate::channel::McpContentBlock;
use base64::Engine as _;
use tokio::process::Command;

fn config_with(command: &str, args: &[&str]) -> ServerConfig {
    ServerConfig {
        command: command.to_owned(),
        args: args.iter().map(|arg| (*arg).to_owned()).collect(),
        env: BTreeMap::new(),
        cwd: None,
        idle_timeout_secs: None,
        startup_timeout_secs: None,
        call_timeout_secs: None,
    }
}

#[test]
fn inherited_proxy_credentials_and_configured_urls_are_redacted() {
    let mut config = config_with("python3", &["server.py"]);
    config
        .env
        .insert("DSH_CUA_CONSENT".to_owned(), "allow".to_owned());
    config.env.insert(
        "PROXY_URL".to_owned(),
        "http://alice:s3cret@proxy.example:8080".to_owned(),
    );
    let inherited = vec![
        (
            "HTTP_PROXY".to_owned(),
            "http://proxyuser:proxypass@proxy.internal:3128".to_owned(),
        ),
        (
            "HTTPS_PROXY".to_owned(),
            "https://u:p%40ss@secure-proxy:8443".to_owned(),
        ),
        (
            "ALL_PROXY".to_owned(),
            "http://shorty:abc@short-proxy:8080".to_owned(),
        ),
        ("PATH".to_owned(), "/usr/bin".to_owned()),
    ];
    let text = "DSH_CUA_CONSENT=allow PROXY_URL=http://alice:s3cret@proxy.example:8080 HTTP_PROXY=http://proxyuser:proxypass@proxy.internal:3128 HTTPS_PROXY=https://u:p%40ss@secure-proxy:8443 echo proxypass s3cret p%40ss u:p@ss p@ss http://shorty:abc@short-proxy:8080";
    let clean = redact_text_against(&config, text, &inherited);
    assert!(clean.contains("DSH_CUA_CONSENT=allow"), "{clean}");
    for secret in [
        "alice:s3cret",
        "s3cret",
        "proxyuser:proxypass",
        "proxypass",
        "p%40ss",
        "u:p@ss",
        "p@ss",
        "shorty:abc",
    ] {
        assert!(!clean.contains(secret), "{secret} leaked in {clean}");
    }
    assert!(clean.contains("proxy.example:8080"), "{clean}");
    assert!(clean.contains("proxy.internal:3128"), "{clean}");
    assert!(
        clean.contains("http://[redacted]@short-proxy:8080"),
        "the whole short-password userinfo is redacted: {clean}"
    );
    let direct = redact_text(
        &config,
        "PROXY_URL=http://alice:s3cret@proxy.example:8080 DSH_CUA_CONSENT=allow",
    );
    assert!(!direct.contains("alice:s3cret") && !direct.contains("s3cret"));
    assert!(direct.contains("DSH_CUA_CONSENT=allow"));
}

#[test]
fn url_credentials_redacts_the_decoded_userinfo_before_its_password() {
    let pieces = url_credentials("https://u:p%40ssword@proxy.example", false);
    let decoded = pieces
        .iter()
        .position(|piece| piece == "u:p@ssword")
        .expect("the decoded userinfo is present");
    let password = pieces
        .iter()
        .position(|piece| piece == "p@ssword")
        .expect("the decoded password is present");
    assert!(
        decoded < password,
        "the full decoded userinfo clears before its password: {pieces:?}"
    );
    let mut config = config_with("python3", &[]);
    config.env.insert(
        "HTTPS_PROXY".to_owned(),
        "https://u:p%40ssword@proxy.example".to_owned(),
    );
    let text = "HTTPS_PROXY=https://u:p%40ssword@proxy.example echo u:p@ssword p@ssword";
    let clean = redact_text_against(&config, text, &[]);
    assert!(!clean.contains("u:p@ssword"), "{clean}");
    assert!(!clean.contains("p@ssword"), "{clean}");
    assert!(
        !clean.contains("u:[redacted]"),
        "the decoded username is redacted with the whole userinfo: {clean}"
    );
}

#[tokio::test]
async fn redaction_reads_proxy_environment_once_per_result_without_an_augmented_path() {
    let mut config = config_with("python3", &["server.py"]);
    config
        .env
        .insert("API_TOKEN".to_owned(), "secret_xyz_12345".to_owned());
    let blocks: Vec<Value> = (0..128)
        .map(|_| json!({"type": "text", "text": "API_TOKEN=secret_xyz_12345"}))
        .collect();
    let result = json!({"content": blocks, "isError": false});
    let path_before = AUGMENTED_PATH_CALLS.with(std::cell::Cell::get);
    let proxy_before = INHERITED_PROXY_READS.with(std::cell::Cell::get);
    let parsed = parse_call_result(&config, &result).await.unwrap();
    let path_after = AUGMENTED_PATH_CALLS.with(std::cell::Cell::get);
    let proxy_after = INHERITED_PROXY_READS.with(std::cell::Cell::get);
    assert_eq!(
        path_after, path_before,
        "redaction must never build the augmented PATH for text blocks"
    );
    assert_eq!(
        proxy_after - proxy_before,
        1,
        "all 128 text blocks share one inherited-proxy read"
    );
    assert_eq!(parsed.content.len(), 128);
    for block in &parsed.content {
        let McpContentBlock::Text { text } = block else {
            panic!("expected a text block");
        };
        assert_eq!(text, "API_TOKEN=[redacted]");
    }
    let path_before = AUGMENTED_PATH_CALLS.with(std::cell::Cell::get);
    let clean = redact_text(&config, "API_TOKEN=secret_xyz_12345");
    assert_eq!(
        AUGMENTED_PATH_CALLS.with(std::cell::Cell::get),
        path_before,
        "direct redaction also reads proxy variables without the augmented PATH"
    );
    assert_eq!(clean, "API_TOKEN=[redacted]");
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
#[allow(dead_code)]
struct OlderMcpServer {
    command: String,
    #[serde(default)]
    args: Vec<String>,
    #[serde(default)]
    env: BTreeMap<String, String>,
    #[serde(default)]
    cwd: Option<String>,
    #[serde(default)]
    idle_timeout_secs: Option<u64>,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct OlderMcpConfig {
    #[serde(default)]
    servers: BTreeMap<String, OlderMcpServer>,
}

#[test]
fn timeout_overrides_use_a_sidecar_that_the_older_mcp_schema_accepts() {
    let directory = tempfile::tempdir().unwrap();
    let mut config = McpConfig::default();
    let mut server = config_with("npx", &["-y", "dsh-cua"]);
    server.startup_timeout_secs = Some(90);
    server.call_timeout_secs = Some(300);
    config.servers.insert("dsh".to_owned(), server);
    save_config(directory.path(), &config).unwrap();
    let raw = std::fs::read_to_string(config_path(directory.path())).unwrap();
    assert!(!raw.contains("startup_timeout_secs"), "{raw}");
    assert!(!raw.contains("call_timeout_secs"), "{raw}");
    let old: OlderMcpConfig = serde_json::from_str(&raw).unwrap();
    assert!(
        old.servers.contains_key("dsh"),
        "old daemon accepts mcp.json"
    );
    let loaded = load_config(directory.path()).unwrap();
    assert_eq!(loaded.servers["dsh"].startup_timeout_secs, Some(90));
    assert_eq!(loaded.servers["dsh"].call_timeout_secs, Some(300));
    let sidecar = timeouts_path(directory.path());
    assert!(sidecar.exists());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(&sidecar).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    remove_server(directory.path(), "dsh").unwrap();
    assert!(!sidecar.exists());
}

#[test]
fn a_failed_timeout_sidecar_save_restores_the_previous_server_table() {
    let directory = tempfile::tempdir().unwrap();
    let mut old = McpConfig::default();
    old.servers
        .insert("old".to_owned(), config_with("node", &["old.js"]));
    save_config(directory.path(), &old).unwrap();
    let path = config_path(directory.path());
    let before = std::fs::read(&path).unwrap();
    let sidecar = timeouts_path(directory.path());
    std::fs::create_dir(&sidecar).unwrap();

    let mut next = old.clone();
    next.servers
        .insert("new".to_owned(), config_with("node", &["new.js"]));
    let error = save_config(directory.path(), &next)
        .expect_err("a directory cannot stand in for the timeout sidecar");
    assert!(error.contains("mcp-timeouts.json"), "{error}");
    assert_eq!(
        std::fs::read(&path).unwrap(),
        before,
        "the previous server table survives a failed two-file save"
    );
    let rollbacks = std::fs::read_dir(directory.path())
        .unwrap()
        .filter_map(Result::ok)
        .filter(|entry| entry.file_name().to_string_lossy().ends_with(".rollback"))
        .count();
    assert_eq!(rollbacks, 0, "no staged copy is left behind");
    std::fs::remove_dir(&sidecar).unwrap();
}

#[test]
fn a_failed_sidecar_save_leaves_no_new_server_table_when_none_existed() {
    let directory = tempfile::tempdir().unwrap();
    let sidecar = timeouts_path(directory.path());
    std::fs::create_dir(&sidecar).unwrap();
    let mut config = McpConfig::default();
    config
        .servers
        .insert("new".to_owned(), config_with("node", &["new.js"]));
    let error = save_config(directory.path(), &config)
        .expect_err("a directory cannot stand in for the timeout sidecar");
    assert!(error.contains("mcp-timeouts.json"), "{error}");
    assert!(
        !config_path(directory.path()).exists(),
        "a first save that cannot finish leaves no server table"
    );
    std::fs::remove_dir(&sidecar).unwrap();
}

#[test]
fn legacy_inline_timeouts_are_read_and_migrated_to_the_sidecar() {
    let directory = tempfile::tempdir().unwrap();
    let path = config_path(directory.path());
    std::fs::write(
            &path,
            r#"{"servers":{"dsh":{"command":"npx","args":["-y","dsh-cua"],"startup_timeout_secs":90,"call_timeout_secs":300}}}"#,
        )
        .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    let loaded = load_config(directory.path()).unwrap();
    assert_eq!(loaded.servers["dsh"].startup_timeout_secs, Some(90));
    assert_eq!(loaded.servers["dsh"].call_timeout_secs, Some(300));
    save_config(directory.path(), &loaded).unwrap();
    let raw = std::fs::read_to_string(&path).unwrap();
    assert!(!raw.contains("startup_timeout_secs"), "{raw}");
    assert!(!raw.contains("call_timeout_secs"), "{raw}");
    let reloaded = load_config(directory.path()).unwrap();
    assert_eq!(reloaded.servers["dsh"].startup_timeout_secs, Some(90));
    assert_eq!(reloaded.servers["dsh"].call_timeout_secs, Some(300));
    assert!(timeouts_path(directory.path()).exists());
}

#[test]
fn old_mcp_json_without_timeout_fields_still_deserializes() {
    let raw = r#"{"servers":{"dsh":{"command":"npx","args":["-y","dsh-cua"],"env":{"DSH_CUA_CONSENT":"allow"}}}}"#;
    let config: McpConfig = serde_json::from_str(raw).unwrap();
    assert_eq!(
        config.servers["dsh"].env["DSH_CUA_CONSENT"],
        "allow".to_owned()
    );
    assert_eq!(config.servers["dsh"].startup_timeout_secs, None);
    let _: OlderMcpConfig = serde_json::from_str(raw).unwrap();
    let old: OlderMcpConfig =
        serde_json::from_str(r#"{"servers":{"dsh":{"command":"npx","args":["-y","dsh-cua"]}}}"#)
            .unwrap();
    assert!(old.servers.contains_key("dsh"));
}

#[test]
fn server_names_stay_readable_and_safe_in_a_tool_name() {
    assert!(validate_server_name("chrome-devtools").is_ok());
    assert!(validate_server_name("obsidian_vault.1").is_ok());
    assert!(validate_server_name("").is_err());
    assert!(validate_server_name("-bad").is_err());
    assert!(validate_server_name("has space").is_err());
    assert!(validate_server_name("has/slash").is_err());
    assert!(validate_server_name("has:colon").is_err());
    assert!(validate_server_name(&"a".repeat(MAX_NAME_CHARS + 1)).is_err());
}

#[test]
fn configuration_rejects_unknown_fields_and_dangerous_values() {
    let directory = tempfile::tempdir().unwrap();
    let path = config_path(directory.path());
    std::fs::write(
        &path,
        r#"{"servers":{"x":{"command":"node","url":"https://example.com","env":{"A":"1"}}}}"#,
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    let error = load_config(directory.path()).unwrap_err();
    assert!(error.contains("url"), "{error}");

    let mut config: McpConfig =
        serde_json::from_str(r#"{"servers":{"x":{"command":""}}}"#).unwrap();
    let error = validate_config(&config).unwrap_err();
    assert!(error.contains("needs a command"), "{error}");

    config.servers.get_mut("x").unwrap().command = "node".to_owned();
    config
        .servers
        .get_mut("x")
        .unwrap()
        .env
        .insert("1BAD".to_owned(), "secret".to_owned());
    let error = validate_config(&config).unwrap_err();
    assert!(error.contains("1BAD"), "{error}");
    assert!(
        !error.contains("secret"),
        "an env value never appears in an error: {error}"
    );

    config.servers.get_mut("x").unwrap().env.clear();
    config.servers.get_mut("x").unwrap().idle_timeout_secs = Some(0);
    assert!(validate_config(&config).is_err());
}

#[test]
fn a_loose_or_symlinked_config_is_refused() {
    let directory = tempfile::tempdir().unwrap();
    let path = config_path(directory.path());
    std::fs::write(&path, r#"{"servers":{}}"#).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        let error = load_config(directory.path()).unwrap_err();
        assert!(error.contains("private to its owner"), "{error}");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert!(load_config(directory.path()).is_ok());
        let link = directory.path().join("link.json");
        std::os::unix::fs::symlink(&path, &link).unwrap();
        let linked_dir = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(&path, config_path(linked_dir.path())).unwrap();
        let error = load_config(linked_dir.path()).unwrap_err();
        assert!(error.contains("symbolic link"), "{error}");
        let _ = link;
    }
    let missing = load_config(tempfile::tempdir().unwrap().path()).unwrap();
    assert!(missing.servers.is_empty());
}

#[cfg(unix)]
#[test]
fn a_config_file_owned_by_another_user_is_refused() {
    use std::os::unix::fs::MetadataExt as _;

    let directory = tempfile::tempdir().unwrap();
    let path = config_path(directory.path());
    std::fs::write(&path, r#"{"servers":{}}"#).unwrap();
    let metadata = std::fs::metadata(&path).unwrap();
    let other = metadata.uid().wrapping_add(1);
    let error = check_config_owner(&path, &metadata, other).unwrap_err();
    assert!(error.contains("owned by the user running Neha"), "{error}");
    check_config_owner(&path, &metadata, metadata.uid()).unwrap();
}

#[test]
fn a_configuration_that_would_not_load_is_not_written() {
    let directory = tempfile::tempdir().unwrap();
    let mut servers = BTreeMap::new();
    for index in 0..5 {
        servers.insert(
            format!("big{index}"),
            ServerConfig {
                command: "true".to_owned(),
                args: vec!["a".repeat(1000); 60],
                env: BTreeMap::new(),
                cwd: None,
                idle_timeout_secs: None,
                startup_timeout_secs: None,
                call_timeout_secs: None,
            },
        );
    }
    let config = McpConfig { servers };
    assert!(serde_json::to_vec_pretty(&config).unwrap().len() > MAX_CONFIG_BYTES);
    assert!(validate_config(&config).is_ok());
    let error = save_config(directory.path(), &config).unwrap_err();
    assert!(error.contains("larger than"), "{error}");
    assert!(!config_path(directory.path()).exists());
}

#[test]
fn saving_and_adding_servers_keeps_the_configuration_private() {
    let directory = tempfile::tempdir().unwrap();
    add_server(directory.path(), "echo", config_with("true", &[])).unwrap();
    let loaded = load_config(directory.path()).unwrap();
    assert_eq!(loaded.servers.len(), 1);
    assert!(loaded.servers.contains_key("echo"));
    assert!(add_server(directory.path(), "echo", config_with("true", &[])).is_err());
    remove_server(directory.path(), "echo").unwrap();
    assert!(load_config(directory.path()).unwrap().servers.is_empty());
    assert!(remove_server(directory.path(), "echo").is_err());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(config_path(directory.path()))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }
}

#[test]
fn the_synthetic_server_identifier_is_stable_and_distinct_from_real_ids() {
    let computer = neha::id::Id::new();
    let first = neha::computer::computer_mcp_server_id(computer, "chrome");
    let second = neha::computer::computer_mcp_server_id(computer, "chrome");
    let other = neha::computer::computer_mcp_server_id(computer, "playwright");
    assert_eq!(first, second);
    assert_ne!(first, other);
    assert!(neha::computer::is_computer_mcp_server(first));
    assert!(!neha::computer::is_computer_mcp_server(neha::id::Id::new()));
    let text = first.to_string();
    assert_eq!(text.parse::<neha::id::Id>().unwrap(), first);
}

#[test]
fn redaction_preserves_ordinary_configuration_values_and_redacts_credentials() {
    let mut config = config_with("true", &[]);
    for (key, value) in [
        ("DSH_CUA_CONSENT", "allow"),
        ("HEADLESS", "true"),
        ("NODE_ENV", "production"),
        ("ENABLED", "false"),
    ] {
        config.env.insert(key.to_owned(), value.to_owned());
    }
    let text =
        "DSH_CUA_CONSENT=allow allowed Allow HEADLESS=true NODE_ENV=production ENABLED=false";
    assert_eq!(
        redact_text(&config, text),
        text,
        "ordinary configuration values stay intact"
    );

    config
        .env
        .insert("API_TOKEN".to_owned(), "secret_xyz_12345".to_owned());
    let redacted = redact_text(&config, "env API_TOKEN=secret_xyz_12345 here");
    assert_eq!(redacted, "env API_TOKEN=[redacted] here");

    // A non-sensitive key still redacts a long high-entropy credential.
    config.env.clear();
    config
        .env
        .insert("BUILD_ID".to_owned(), "aB3dE5fG7hI9jK1lM2nO4pQ6".to_owned());
    let redacted = redact_text(&config, "build aB3dE5fG7hI9jK1lM2nO4pQ6 done");
    assert!(redacted.contains("[redacted]"), "{redacted}");
    assert!(!redacted.contains("aB3dE5fG7hI9jK1lM2nO4pQ6"));
}

#[test]
fn timeout_configuration_bounds_are_validated() {
    let mut config = config_with("true", &[]);
    config.startup_timeout_secs = Some(300);
    config.call_timeout_secs = Some(600);
    assert!(
        validate_config(&McpConfig {
            servers: BTreeMap::from([("ok".to_owned(), config.clone())]),
        })
        .is_ok()
    );
    config.startup_timeout_secs = Some(301);
    assert!(validate_server("ok", &config).is_err());
    config.startup_timeout_secs = Some(0);
    assert!(validate_server("ok", &config).is_err());
    config.startup_timeout_secs = None;
    config.call_timeout_secs = Some(601);
    assert!(validate_server("ok", &config).is_err());
    config.call_timeout_secs = None;
    assert_eq!(config.startup_timeout(), HANDSHAKE_TIMEOUT);
    assert_eq!(config.call_timeout(), MCP_CALL_TIMEOUT);
}

#[test]
fn tool_schemas_must_be_object_shaped_and_bounded() {
    let tool = json!({
        "name": "ok",
        "description": "fine",
        "inputSchema": {"type": "object", "properties": {"text": {"type": "string"}}},
    });
    assert!(parse_tool(&tool).is_some());
    let bad_type = json!({
        "name": "bad",
        "inputSchema": {"type": "string"},
    });
    assert!(parse_tool(&bad_type).is_none());
    let missing_type = json!({
        "name": "bad",
        "inputSchema": {"properties": {}},
    });
    assert!(parse_tool(&missing_type).is_none());
    let oversized = json!({
        "name": "big",
        "inputSchema": {
            "type": "object",
            "description": "x".repeat(MAX_INPUT_SCHEMA_BYTES + 1),
        },
    });
    assert!(parse_tool(&oversized).is_none());
    assert!(parse_tool(&json!({"name": "plain"})).is_some());
}

#[test]
fn windows_commands_resolve_pathext_and_quote_cmd_scripts() {
    let directory = tempfile::tempdir().unwrap();
    std::fs::write(directory.path().join("npx"), "#!/bin/sh\n").unwrap();
    let resolved = resolve_windows_command_in(
        "npx",
        directory.path(),
        &[directory.path().to_path_buf()],
        Some(std::ffi::OsStr::new(".cmd;.exe")),
    );
    assert!(
        resolved.is_none(),
        "without a .cmd/.exe sibling the shim is not preferred"
    );
    std::fs::write(directory.path().join("npx.cmd"), "@echo off\n").unwrap();
    let resolved = resolve_windows_command_in(
        "npx",
        directory.path(),
        &[directory.path().to_path_buf()],
        Some(std::ffi::OsStr::new(".cmd;.exe")),
    )
    .unwrap();
    assert_eq!(resolved.file_name().unwrap(), "npx.cmd");
    assert!(is_cmd_script(&resolved));
    // An explicit npm POSIX shim path also resolves to the .cmd sibling.
    let shim = directory.path().join("npx");
    let resolved = resolve_windows_command_in(
        shim.to_str().unwrap(),
        directory.path(),
        &[],
        Some(std::ffi::OsStr::new(".cmd;.exe")),
    )
    .unwrap();
    assert_eq!(resolved.file_name().unwrap(), "npx.cmd");
    assert_eq!(quote_cmd_arg("plain"), "\"plain\"");
    assert_eq!(quote_cmd_arg("with space"), "\"with space\"");
    assert_eq!(quote_cmd_arg("a&b"), "\"a&b\"");
    assert_eq!(
        quote_cmd_command("C:\\Tools\\npx.cmd"),
        "\"C:\\Tools\\npx.cmd\""
    );
}

#[test]
fn cmd_batch_arguments_guard_quotes_metacharacters_backslashes_and_percent() {
    // Embedded quotes are doubled so cmd.exe's quoting stays balanced.
    assert_eq!(quote_cmd_arg(r#"{"a":"b c"}"#), r#""{""a"":""b c""}""#);
    // A percent sign would expand even inside quotes; the guard expands
    // to nothing, leaving the literal text.
    assert_eq!(quote_cmd_arg("%PATH%"), r#""%%cd:~,%PATH%%cd:~,%""#);
    // Metacharacters stay literal inside the quotes instead of being
    // caret-escaped (a batch file parses %* a second time).
    assert_eq!(quote_cmd_arg("a&b|c"), r#""a&b|c""#);
    assert_eq!(quote_cmd_arg("echo <x> ^ (y)"), r#""echo <x> ^ (y)""#);
    // Backslashes before a quote or the closing quote are doubled.
    assert_eq!(quote_cmd_arg("dir\\"), "\"dir\\\\\"");
    assert_eq!(
        quote_cmd_arg("C:\\Program Files\\x\\"),
        "\"C:\\Program Files\\x\\\\\""
    );
    assert_eq!(quote_cmd_arg("a\\\"b"), "\"a\\\\\"\"b\"");
    // A line break cannot be quoted; validate_server refuses it first.
    let mut bad = config_with("echo", &["ok\n"]);
    assert!(validate_server("bad", &bad).is_err());
    bad.args = vec!["ok".into()];
    bad.command = "echo\r".into();
    assert!(validate_server("bad", &bad).is_err());
    bad.command = "echo\0".into();
    assert!(validate_server("bad", &bad).is_err());
    bad.command = "echo \"quoted\"".into();
    assert!(
        validate_server("bad", &bad).is_err(),
        "a command with an embedded quote cannot be quoted safely"
    );
    let bad_arg = config_with("echo", &["a\0b"]);
    assert!(validate_server("bad", &bad_arg).is_err());
    let ok = config_with("echo", &["a+b", "%PATH%"]);
    assert!(validate_server("ok", &ok).is_ok());
}

#[test]
fn windows_search_environment_prefers_config_env_case_insensitively() {
    let mut config = config_with("npx", &[]);
    config
        .env
        .insert("Path".to_owned(), "C:\\Custom\\bin".to_owned());
    config
        .env
        .insert("pathext".to_owned(), ".CMD;.EXE".to_owned());
    let (path, pathext) = windows_search_environment(&config);
    assert_eq!(path.as_deref(), Some("C:\\Custom\\bin"));
    assert_eq!(pathext.as_deref(), Some(std::ffi::OsStr::new(".CMD;.EXE")));
    // Without a configured override the daemon's own environment is used.
    let plain = config_with("npx", &[]);
    let (path, _) = windows_search_environment(&plain);
    assert_eq!(
        path,
        std::env::var_os("PATH").map(|p| p.to_string_lossy().into_owned())
    );
}

#[test]
fn image_limit_allows_decoded_images_up_to_sixteen_mib() {
    for decoded in [13_usize, 14, 15, 16].map(|mib| mib * 1024 * 1024) {
        let encoded = decoded.div_ceil(3) * 4;
        assert!(
            !image_data_too_large(encoded),
            "{decoded} decoded bytes must fit the expanded limit"
        );
    }
    assert!(image_data_too_large(
        MAX_IMAGE_DATA_BYTES.div_ceil(3) * 4 + 1
    ));
    // Base64 rounds up to a 4-byte group, so the next decoded byte shares
    // the encoded bound; the decoded size check rejects it afterwards.
    assert!(image_data_too_large(
        MAX_IMAGE_DATA_BYTES.div_ceil(3) * 4 + 4
    ));
    assert!(!image_bytes_too_large(16 * 1024 * 1024));
    assert!(image_bytes_too_large(16 * 1024 * 1024 + 1));
}

#[test]
fn the_default_server_working_directory_is_not_the_credential_home() {
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    std::fs::create_dir_all(&home).unwrap();
    let cwd = default_server_cwd(directory.path(), Some(home.clone()));
    assert_eq!(cwd, home);
    let cwd = default_server_cwd(directory.path(), Some(directory.path().to_path_buf()));
    assert_ne!(cwd, directory.path());
    assert!(!cwd.starts_with(directory.path()));
}

struct PendingWrite {
    started: Option<tokio::sync::oneshot::Sender<()>>,
}

impl tokio::io::AsyncWrite for PendingWrite {
    fn poll_write(
        mut self: std::pin::Pin<&mut Self>,
        _cx: &mut std::task::Context<'_>,
        _buf: &[u8],
    ) -> std::task::Poll<std::io::Result<usize>> {
        if let Some(started) = self.started.take() {
            let _ = started.send(());
        }
        std::task::Poll::Pending
    }

    fn poll_flush(
        self: std::pin::Pin<&mut Self>,
        _cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::task::Poll::Pending
    }

    fn poll_shutdown(
        self: std::pin::Pin<&mut Self>,
        _cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::task::Poll::Ready(Ok(()))
    }
}

#[tokio::test]
async fn a_blocked_write_is_aborted_by_cancel() {
    let (sender, started) = tokio::sync::oneshot::channel();
    let mut writer = PendingWrite {
        started: Some(sender),
    };
    let cancel = CancelToken::new();
    let shutdown = CancelToken::new();
    let message = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call"});
    let write = write_message(&mut writer, &message, Some(&cancel), &shutdown, None);
    tokio::pin!(write);
    tokio::select! {
        _ = &mut write => panic!("a pending write cannot complete"),
        started = started => {
            started.unwrap();
            cancel.cancel();
        }
    }
    assert!(matches!(write.await, Err(RpcFailure::Cancelled { .. })));
}

#[cfg(unix)]
mod unix {
    use super::*;
    use std::io::Write as _;

    const BEGIN_HOOK_ID: u64 = 0x5eed_0050;
    const WRITE_HOOK_ID: u64 = 0x5eed_0051;

    const FAKE_SERVER: &str = r#"
import base64, json, os, select, struct, sys, time, zlib

def png(w, h):
    raw = b"".join(b"\x00" + b"\xff\x00\x00" * w for _ in range(h))
    def chunk(kind, data):
        body = kind + data
        return struct.pack(">I", len(data)) + body + struct.pack(">I", zlib.crc32(body) & 0xffffffff)
    return (b"\x89PNG\r\n\x1a\n"
            + chunk(b"IHDR", struct.pack(">IIBBBBB", w, h, 8, 2, 0, 0, 0))
            + chunk(b"IDAT", zlib.compress(raw))
            + chunk(b"IEND", b""))

pid_file = os.environ.get("FAKE_PID_FILE")
def write_atomic(path, text):
    tmp = f"{path}.tmp.{os.getpid()}"
    with open(tmp, "w") as handle:
        handle.write(text)
    os.replace(tmp, path)
if pid_file:
    write_atomic(pid_file, str(os.getpid()))
marker = os.environ.get("FAKE_MARKER_FILE")
call_log = os.environ.get("FAKE_CALL_LOG")
pending_list = None

def send(message):
    sys.stdout.write(json.dumps(message) + "\n")
    sys.stdout.flush()

for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    message = json.loads(line)
    method = message.get("method")
    mid = message.get("id")
    if method is None and mid == 9001 and pending_list is not None:
        listed = pending_list
        pending_list = None
        send({"jsonrpc": "2.0", "id": listed, "result": {"tools": [
            {"name": "echo", "description": "Echo text.", "inputSchema": {"type": "object"}, "annotations": {"readOnlyHint": True}},
            {"name": "shot", "description": "Return an image.", "inputSchema": {"type": "object"}},
            {"name": "bad_schema", "description": "Malformed schema.", "inputSchema": {"type": "string"}},
        ], "nextCursor": "next"}})
        continue
    if method == "initialize":
        send({"jsonrpc": "2.0", "id": mid, "result": {
            "protocolVersion": os.environ.get("FAKE_PROTOCOL_VERSION", "2025-06-18"),
            "capabilities": {"tools": {}},
            "serverInfo": {"name": "fake", "version": "0.1"},
        }})
    elif method == "notifications/initialized":
        pass
    elif method == "ping":
        send({"jsonrpc": "2.0", "id": mid, "result": {}})
    elif method == "tools/list":
        delay_ms = float(os.environ.get("FAKE_LIST_DELAY_MS", "0"))
        if delay_ms > 0:
            time.sleep(delay_ms / 1000.0)
        if os.environ.get("FAKE_REPEAT_CURSOR"):
            send({"jsonrpc": "2.0", "id": mid, "result": {
                "tools": [{"name": "echo", "description": "Echo text.", "inputSchema": {"type": "object"}}],
                "nextCursor": "same-page",
            }})
            continue
        params = message.get("params") or {}
        if params.get("cursor") == "next":
            send({"jsonrpc": "2.0", "id": mid, "result": {"tools": [
                {"name": "env", "description": "Echo the environment.", "inputSchema": {"type": "object"}},
                {"name": "slow", "description": "Wait forever.", "inputSchema": {"type": "object"}},
                {"name": "cancellable", "description": "Settle when cancelled.", "inputSchema": {"type": "object"}},
                {"name": "bigshot", "description": "Big text and an image.", "inputSchema": {"type": "object"}},
                {"name": "stderr_fail", "description": "Fail after writing stderr.", "inputSchema": {"type": "object"}},
                {"name": "cwd", "description": "Show the working directory.", "inputSchema": {"type": "object"}},
            ]}})
        else:
            pending_list = mid
            send({"jsonrpc": "2.0", "id": 9001, "method": "ping"})
    elif method == "tools/call":
        params = message.get("params") or {}
        name = params.get("name")
        arguments = params.get("arguments") or {}
        if mid is None:
            continue
        if call_log:
            with open(call_log, "a") as handle:
                handle.write(str(name) + "\n")
        if name == "echo":
            send({"jsonrpc": "2.0", "id": mid, "result": {
                "content": [{"type": "text", "text": "echo:" + str(arguments.get("text", ""))}],
                "isError": False,
            }})
        elif name == "shot":
            data = base64.b64encode(png(4, 4)).decode()
            send({"jsonrpc": "2.0", "id": mid, "result": {
                "content": [
                    {"type": "text", "text": "captured"},
                    {"type": "image", "data": data, "mimeType": "image/png"},
                ],
                "isError": False,
            }})
        elif name == "env":
            send({"jsonrpc": "2.0", "id": mid, "result": {
                "content": [{"type": "text", "text": "env=" + json.dumps(dict(os.environ), sort_keys=True)}],
                "isError": False,
            }})
        elif name == "bigerr":
            send({"jsonrpc": "2.0", "id": mid, "error": {
                "code": -32000,
                "message": "e" * (300 * 1024),
            }})
        elif name == "boundary":
            text = "a" * (256 * 1024 - 8) + "vault-secret-456" + "z" * 100
            send({"jsonrpc": "2.0", "id": mid, "result": {
                "content": [{"type": "text", "text": text}],
                "isError": False,
            }})
        elif name == "huge":
            text = "x" * (1024 * 1024)
            send({"jsonrpc": "2.0", "id": mid, "result": {
                "content": [{"type": "text", "text": text}],
                "isError": False,
            }})
        elif name == "slow":
            if marker:
                write_atomic(marker, str(os.getpid()))
            time.sleep(30)
            send({"jsonrpc": "2.0", "id": mid, "result": {"content": [{"type": "text", "text": "late"}], "isError": False}})
        elif name == "cancellable":
            if marker:
                write_atomic(marker, str(os.getpid()))
            deadline = time.time() + 20
            settled = False
            while time.time() < deadline:
                ready, _, _ = select.select([sys.stdin], [], [], 0.1)
                if not ready:
                    continue
                raw = sys.stdin.readline()
                if not raw:
                    break
                message = json.loads(raw)
                if message.get("method") == "notifications/cancelled" and (message.get("params") or {}).get("requestId") == mid:
                    settled = True
                    break
            if not settled:
                send({"jsonrpc": "2.0", "id": mid, "result": {"content": [{"type": "text", "text": "late"}], "isError": False}})
        elif name == "late_cancellable":
            if marker:
                write_atomic(marker, str(os.getpid()))
            deadline = time.time() + 20
            while time.time() < deadline:
                ready, _, _ = select.select([sys.stdin], [], [], 0.1)
                if not ready:
                    continue
                raw = sys.stdin.readline()
                if not raw:
                    break
                message = json.loads(raw)
                if message.get("method") == "notifications/cancelled" and (message.get("params") or {}).get("requestId") == mid:
                    send({"jsonrpc": "2.0", "id": mid, "result": {"content": [{"type": "text", "text": "late-cancel"}], "isError": False}})
                    break
        elif name == "bigshot":
            data = base64.b64encode(png(4, 4)).decode()
            send({"jsonrpc": "2.0", "id": mid, "result": {
                "content": [
                    {"type": "text", "text": "y" * (300 * 1024)},
                    {"type": "image", "data": data, "mimeType": "image/png"},
                ],
                "isError": False,
            }})
        elif name == "stderr_fail":
            secret = os.environ.get("API_TOKEN", "")
            sys.stderr.write("noise line\n" * 2000)
            sys.stderr.write("TAILMARKER " + secret + "\n")
            sys.stderr.flush()
            send({"jsonrpc": "2.0", "id": mid, "error": {"code": -32000, "message": "failed on purpose"}})
        elif name == "cwd":
            send({"jsonrpc": "2.0", "id": mid, "result": {
                "content": [{"type": "text", "text": os.getcwd()}],
                "isError": False,
            }})
        else:
            send({"jsonrpc": "2.0", "id": mid, "result": {"content": [{"type": "text", "text": "unknown tool"}], "isError": True}})
"#;

    fn fake_config(directory: &Path, script: &Path) -> McpConfig {
        let mut env = BTreeMap::new();
        env.insert(
            "FAKE_PID_FILE".to_owned(),
            directory.join("pid").to_string_lossy().into_owned(),
        );
        env.insert(
            "FAKE_MARKER_FILE".to_owned(),
            directory.join("marker").to_string_lossy().into_owned(),
        );
        env.insert(
            "FAKE_CALL_LOG".to_owned(),
            directory.join("calls").to_string_lossy().into_owned(),
        );
        env.insert("API_TOKEN".to_owned(), "owner-local-secret-123".to_owned());
        let mut servers = BTreeMap::new();
        servers.insert(
            "fake".to_owned(),
            ServerConfig {
                command: "python3".to_owned(),
                args: vec![script.to_string_lossy().into_owned()],
                env,
                cwd: None,
                idle_timeout_secs: Some(60),
                startup_timeout_secs: None,
                call_timeout_secs: None,
            },
        );
        McpConfig { servers }
    }

    fn write_script(directory: &Path) -> PathBuf {
        let script = directory.join("fake_mcp.py");
        let mut file = std::fs::File::create(&script).unwrap();
        file.write_all(FAKE_SERVER.as_bytes()).unwrap();
        script
    }

    fn load_host(directory: &Path) -> McpHost {
        let script = write_script(directory);
        let host = McpHost::from_config(directory, fake_config(directory, &script));
        assert_eq!(host.cancel_grace(), Duration::from_secs(3));
        host.with_cancel_grace(Duration::from_millis(250))
    }

    #[allow(unsafe_code)]
    fn process_dead(pid: i32) -> bool {
        // SAFETY: signal 0 checks whether the pid exists without sending
        // a signal; a negative answer is the expected ESRCH after kill.
        unsafe { libc::kill(pid, 0) != 0 }
    }

    #[tokio::test]
    async fn a_server_starts_lazily_lists_tools_and_calls_text_and_images() {
        let directory = tempfile::tempdir().unwrap();
        let host = load_host(directory.path());
        let servers = host.servers();
        assert_eq!(servers.len(), 1);
        assert_eq!(servers[0].name, "fake");
        assert_eq!(servers[0].state, McpServerState::Idle);
        let rendered = format!("{servers:?}");
        assert!(!rendered.contains("python3"), "{rendered}");
        assert!(!rendered.contains("owner-local-secret"), "{rendered}");
        assert!(
            !directory.path().join("pid").exists(),
            "opening the host starts no server"
        );

        let tools = host.list_tools("fake").await.unwrap();
        assert_eq!(
            tools
                .iter()
                .map(|tool| tool.name.as_str())
                .collect::<Vec<_>>(),
            vec![
                "echo",
                "shot",
                "env",
                "slow",
                "cancellable",
                "bigshot",
                "stderr_fail",
                "cwd"
            ]
        );
        assert_eq!(tools[0].read_only_hint, Some(true));
        assert!(
            directory.path().join("pid").exists(),
            "listing stars the server"
        );
        let servers = host.servers();
        assert_eq!(servers[0].state, McpServerState::Running);
        assert_eq!(servers[0].tool_count, Some(8));

        let echo = host
            .call(1, "fake", "echo", json!({"text": "hello"}))
            .await
            .unwrap();
        assert!(!echo.is_error);
        assert_eq!(
            echo.content,
            vec![McpContentBlock::Text {
                text: "echo:hello".to_owned()
            }]
        );
        let shot = host.call(2, "fake", "shot", json!({})).await.unwrap();
        assert_eq!(shot.content.len(), 2);
        let McpContentBlock::Image { picture } = &shot.content[1] else {
            panic!("the second block is an image: {shot:?}");
        };
        assert_eq!(picture.media_type, "image/jpeg");
        let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .decode(&picture.bytes)
            .unwrap();
        assert!(
            crate::picture::from_encoded(
                &picture.media_type,
                bytes,
                picture.width,
                picture.height,
                picture.display_width,
                picture.display_height,
            )
            .is_some(),
            "the image decodes within the shared picture bounds"
        );
        host.shutdown().await;
        assert_eq!(host.servers()[0].state, McpServerState::Idle);
    }

    #[tokio::test]
    async fn the_handshake_accepts_the_supported_version_window() {
        assert!(SUPPORTED_PROTOCOL_VERSIONS.contains(&MCP_PROTOCOL_VERSION));
        for version in SUPPORTED_PROTOCOL_VERSIONS {
            let directory = tempfile::tempdir().unwrap();
            let script = write_script(directory.path());
            let mut config = fake_config(directory.path(), &script);
            config
                .servers
                .get_mut("fake")
                .unwrap()
                .env
                .insert("FAKE_PROTOCOL_VERSION".to_owned(), version.to_owned());
            let host = McpHost::from_config(directory.path(), config);
            let tools = host
                .list_tools("fake")
                .await
                .unwrap_or_else(|error| panic!("{version}: {error}"));
            assert_eq!(tools.len(), 8, "{version}");
            host.shutdown().await;
        }

        let directory = tempfile::tempdir().unwrap();
        let script = write_script(directory.path());
        let mut config = fake_config(directory.path(), &script);
        config
            .servers
            .get_mut("fake")
            .unwrap()
            .env
            .insert("FAKE_PROTOCOL_VERSION".to_owned(), "1999-01-01".to_owned());
        let host = McpHost::from_config(directory.path(), config);
        let error = host.list_tools("fake").await.unwrap_err();
        assert!(error.contains("MCP protocol"), "{error}");
        assert!(error.contains("which this Computer does not"), "{error}");
        host.shutdown().await;
    }

    #[tokio::test]
    async fn the_server_environment_is_only_the_safe_allowlist_and_its_config() {
        let directory = tempfile::tempdir().unwrap();
        let host = load_host(directory.path());
        let result = host.call(3, "fake", "env", json!({})).await.unwrap();
        let McpContentBlock::Text { text } = &result.content[0] else {
            panic!("expected text");
        };
        let encoded = text.strip_prefix("env=").unwrap();
        let env: BTreeMap<String, String> = serde_json::from_str(encoded).unwrap();
        for key in env.keys() {
            // macOS CoreFoundation adds `__CF_USER_TEXT_ENCODING` to
            // child processes after launch; it is a system encoding hint,
            // not a secret and not inherited from the daemon's env.
            let macos_system_injected =
                cfg!(target_os = "macos") && key == "__CF_USER_TEXT_ENCODING";
            assert!(
                macos_system_injected
                    || matches!(
                        key.as_str(),
                        "API_TOKEN" | "FAKE_PID_FILE" | "FAKE_MARKER_FILE" | "FAKE_CALL_LOG"
                    )
                    || SAFE_ENV_KEYS.contains(&key.as_str()),
                "unexpected inherited env key {key}"
            );
        }
        assert!(
            !text.contains("owner-local-secret-123"),
            "a configured env value is redacted from the answer: {text}"
        );
        assert!(env.contains_key("API_TOKEN"));
        host.shutdown().await;
    }

    #[tokio::test]
    async fn an_exited_server_never_signals_a_reused_process_group() {
        use std::os::unix::process::CommandExt as _;
        let directory = tempfile::tempdir().unwrap();
        let host = load_host(directory.path());
        // A live process group standing in for a reused process-group id.
        let mut sentinel = std::process::Command::new("sleep")
            .arg("30")
            .process_group(0)
            .spawn()
            .unwrap();
        let sentinel_pid = sentinel.id();
        let slot = Arc::clone(host.inner.config.lock().unwrap().slots.get("fake").unwrap());
        let control = Arc::new(ProcessControl::new(sentinel_pid));
        host.inner
            .controls
            .lock()
            .unwrap()
            .insert(slot.id, Arc::clone(&control));
        *slot.control.lock().unwrap() = Some(Arc::clone(&control));
        // An already-reaped child fills the Running slot, as after try_wait.
        let mut exited = Command::new("true")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let stdin = exited.stdin.take().unwrap();
        let stdout = exited.stdout.take().unwrap();
        assert!(exited.wait().await.unwrap().success());
        let running = RunningServer {
            child: exited,
            stdin,
            stdout: BufReader::new(stdout),
            line_buffer: neha::mcp::LineFrameBuffer::new(MAX_RPC_LINE_BYTES),
            next_id: 1,
            last_used: Instant::now(),
            idle_timeout: Duration::from_secs(60),
            startup_timeout: Duration::from_secs(60),
            startup_deadline: Instant::now() + Duration::from_secs(60),
            call_timeout: Duration::from_secs(180),
            stderr: Arc::new(Mutex::new(String::new())),
            cancelled: VecDeque::new(),
        };
        let mut state = slot.runtime.lock().await;
        *state = RuntimeState::Running(Box::new(running));
        host.ensure_running("fake", &slot, &mut state, None)
            .await
            .unwrap();
        drop(state);
        assert!(
            sentinel.try_wait().unwrap().is_none(),
            "the old process group must not be signalled after its leader was reaped"
        );
        host.shutdown().await;
        let _ = sentinel.kill();
        let _ = sentinel.wait();
    }

    #[tokio::test]
    async fn the_startup_budget_is_shared_by_initialize_and_every_tools_list_page() {
        let directory = tempfile::tempdir().unwrap();
        let script = write_script(directory.path());
        let mut config = fake_config(directory.path(), &script);
        {
            let server = config.servers.get_mut("fake").unwrap();
            server.startup_timeout_secs = Some(1);
            server
                .env
                .insert("FAKE_LIST_DELAY_MS".to_owned(), "600".to_owned());
        }
        let host = McpHost::from_config(directory.path(), config);
        let error = host.list_tools("fake").await.unwrap_err();
        assert!(error.contains("did not answer in time"), "{error}");
        host.shutdown().await;
    }

    #[tokio::test]
    async fn an_idle_server_is_reaped_as_a_group_and_restarts_on_demand() {
        let directory = tempfile::tempdir().unwrap();
        let host = load_host(directory.path());
        host.call(4, "fake", "echo", json!({"text": "hi"}))
            .await
            .unwrap();
        let pid: i32 = std::fs::read_to_string(directory.path().join("pid"))
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        assert!(!process_dead(pid));
        host.reap_idle(Instant::now() + Duration::from_secs(3_600))
            .await;
        assert_eq!(host.servers()[0].state, McpServerState::Idle);
        let deadline = Instant::now() + Duration::from_secs(3);
        while !process_dead(pid) && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(
            process_dead(pid),
            "the idle server's whole process group stopped"
        );
        // A later call starts a fresh server.
        let echo = host
            .call(5, "fake", "echo", json!({"text": "again"}))
            .await
            .unwrap();
        assert_eq!(
            echo.content,
            vec![McpContentBlock::Text {
                text: "echo:again".to_owned()
            }]
        );
        host.shutdown().await;
    }

    async fn wait_for_pid_file(path: &std::path::Path, message: &str) -> i32 {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Ok(raw) = std::fs::read_to_string(path)
                && let Ok(pid) = raw.trim().parse::<i32>()
            {
                return pid;
            }
            assert!(Instant::now() < deadline, "{message}");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    #[tokio::test]
    async fn cancelling_an_in_flight_call_stops_its_server() {
        let directory = tempfile::tempdir().unwrap();
        let host = load_host(directory.path());
        let worker = {
            let host = host.clone();
            tokio::spawn(async move { host.call(7, "fake", "slow", json!({})).await })
        };
        let marker = directory.path().join("marker");
        let pid = wait_for_pid_file(&marker, "the slow call reached the server").await;
        host.cancel(7);
        let result = tokio::time::timeout(Duration::from_secs(5), worker)
            .await
            .expect("the cancelled call returns")
            .unwrap();
        let error = result.unwrap_err();
        assert!(error.contains("cancelled"), "{error}");
        let deadline = Instant::now() + Duration::from_secs(3);
        while !process_dead(pid) && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(process_dead(pid), "a cancelled server is killed as a group");
        let echo = host
            .call(8, "fake", "echo", json!({"text": "fresh"}))
            .await
            .unwrap();
        assert_eq!(
            echo.content,
            vec![McpContentBlock::Text {
                text: "echo:fresh".to_owned()
            }]
        );
        host.shutdown().await;
    }

    #[tokio::test]
    async fn a_cancelled_request_never_starts_or_writes_to_a_server() {
        let directory = tempfile::tempdir().unwrap();
        let host = load_host(directory.path());
        host.cancel(41);
        let error = host
            .call(41, "fake", "echo", json!({"text": "never"}))
            .await
            .unwrap_err();
        assert!(error.contains("cancelled"), "{error}");
        assert!(
            !directory.path().join("pid").exists(),
            "a cancelled queued call starts no process"
        );
        assert!(
            !directory.path().join("calls").exists(),
            "a cancelled queued call writes no tools/call"
        );
        host.cancel(42);
        let error = host.list_tools_request(42, "fake").await.unwrap_err();
        assert!(error.contains("cancelled"), "{error}");
        assert!(!directory.path().join("pid").exists());
        assert_eq!(host.servers()[0].state, McpServerState::Idle);
        host.shutdown().await;
    }

    #[tokio::test]
    async fn a_call_queued_behind_a_slow_call_is_cancelled_without_dispatch() {
        let directory = tempfile::tempdir().unwrap();
        let host = load_host(directory.path());
        let first = {
            let host = host.clone();
            tokio::spawn(async move { host.call(43, "fake", "slow", json!({})).await })
        };
        let marker = directory.path().join("marker");
        let pid = wait_for_pid_file(&marker, "the slow call reached the server").await;
        let queued = host.notify_call_wait_for_test(44);
        let second = {
            let host = host.clone();
            tokio::spawn(async move {
                host.call(44, "fake", "echo", json!({"text": "queued"}))
                    .await
            })
        };
        tokio::time::timeout(Duration::from_secs(5), queued)
            .await
            .expect("the second call reaches the runtime lock")
            .unwrap();
        host.cancel(44);
        host.cancel(43);
        let first = tokio::time::timeout(Duration::from_secs(5), first)
            .await
            .expect("the first call returns")
            .unwrap();
        assert!(first.unwrap_err().contains("cancelled"));
        let second = tokio::time::timeout(Duration::from_secs(5), second)
            .await
            .expect("the queued call returns")
            .unwrap();
        let error = second.unwrap_err();
        assert!(error.contains("cancelled"), "{error}");
        let deadline = Instant::now() + Duration::from_secs(3);
        while !process_dead(pid) && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(process_dead(pid), "the cancelled slow server is killed");
        let calls = std::fs::read_to_string(directory.path().join("calls")).unwrap();
        let calls: Vec<&str> = calls.lines().collect();
        assert_eq!(
            calls,
            vec!["slow"],
            "the cancelled queued call wrote no tools/call: {calls:?}"
        );
        host.shutdown().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_cancel_arriving_during_request_registration_is_not_lost() {
        let directory = tempfile::tempdir().unwrap();
        let host = load_host(directory.path());
        let (begin_entered, begin_release) = host.pause_begin_request_for_test(BEGIN_HOOK_ID);
        let (after_entered, after_release) = host.pause_call_after_begin_for_test(BEGIN_HOOK_ID);
        let call = {
            let host = host.clone();
            tokio::spawn(async move {
                host.call(BEGIN_HOOK_ID, "fake", "echo", json!({"text": "never"}))
                    .await
            })
        };
        begin_entered.wait();
        // Registration holds the one request lock while paused, so this
        // cancel must wait for it instead of slipping an early mark in.
        let cancel = {
            let host = host.clone();
            tokio::spawn(async move { host.cancel(BEGIN_HOOK_ID) })
        };
        begin_release.wait();
        after_entered.wait().await;
        tokio::time::timeout(Duration::from_secs(5), cancel)
            .await
            .expect("cancel completes")
            .unwrap();
        after_release.wait().await;
        let result = tokio::time::timeout(Duration::from_secs(5), call)
            .await
            .expect("the call returns")
            .unwrap();
        let error = result.unwrap_err();
        assert!(error.contains("cancelled"), "{error}");
        assert!(
            !directory.path().join("pid").exists(),
            "a cancelled registering call starts no process"
        );
        assert!(!directory.path().join("calls").exists());
        host.shutdown().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_cancel_between_the_check_and_the_write_prevents_dispatch() {
        let directory = tempfile::tempdir().unwrap();
        let host = load_host(directory.path());
        // Warm the server so the next write is the `tools/call` frame
        // rather than the handshake.
        host.list_tools("fake").await.unwrap();
        let (write_entered, write_release) = host.pause_write_for_test(WRITE_HOOK_ID);
        let call = {
            let host = host.clone();
            tokio::spawn(async move {
                host.call(WRITE_HOOK_ID, "fake", "echo", json!({"text": "never"}))
                    .await
            })
        };
        write_entered.wait().await;
        host.cancel(WRITE_HOOK_ID);
        write_release.wait().await;
        let result = tokio::time::timeout(Duration::from_secs(5), call)
            .await
            .expect("the call returns")
            .unwrap();
        let error = result.unwrap_err();
        assert!(error.contains("cancelled"), "{error}");
        assert!(
            !directory.path().join("calls").exists(),
            "a cancel after the check still writes no tools/call"
        );
        let pid: i32 = std::fs::read_to_string(directory.path().join("pid"))
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(3);
        while !process_dead(pid) && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(process_dead(pid), "the cancelled server is killed");
        host.shutdown().await;
    }

    #[tokio::test]
    async fn shutdown_stops_an_in_flight_call_and_refuses_new_work() {
        let directory = tempfile::tempdir().unwrap();
        let host = load_host(directory.path());
        let worker = {
            let host = host.clone();
            tokio::spawn(async move { host.call(45, "fake", "slow", json!({})).await })
        };
        let marker = directory.path().join("marker");
        let pid = wait_for_pid_file(&marker, "the slow call reached the server").await;
        host.shutdown().await;
        let result = tokio::time::timeout(Duration::from_secs(5), worker)
            .await
            .expect("the in-flight call returns")
            .unwrap();
        assert!(
            result.is_err(),
            "shutdown cancels the in-flight call: {result:?}"
        );
        let deadline = Instant::now() + Duration::from_secs(3);
        while !process_dead(pid) && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(process_dead(pid), "shutdown kills the server process group");
        let error = host
            .call(46, "fake", "echo", json!({"text": "after"}))
            .await
            .unwrap_err();
        assert!(error.contains("shutting down"), "{error}");
        let error = host.list_tools_request(47, "fake").await.unwrap_err();
        assert!(error.contains("shutting down"), "{error}");
        assert!(
            !directory.path().join("pid").exists()
                || process_dead(
                    std::fs::read_to_string(directory.path().join("pid"))
                        .unwrap()
                        .trim()
                        .parse()
                        .unwrap()
                ),
            "no new server starts after shutdown"
        );
    }

    #[tokio::test]
    async fn unknown_servers_and_unusable_configurations_fail_readably() {
        let directory = tempfile::tempdir().unwrap();
        let host = load_host(directory.path());
        let error = host.list_tools("missing").await.unwrap_err();
        assert!(error.contains("no MCP server named"), "{error}");
        host.shutdown().await;

        let broken = tempfile::tempdir().unwrap();
        let path = config_path(broken.path());
        std::fs::write(&path, "{not json").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        }
        let host = McpHost::open(broken.path());
        assert!(host.config_error().is_some());
        let error = host.list_tools("any").await.unwrap_err();
        assert!(error.contains("mcp.json is not usable"), "{error}");
        assert!(host.servers().is_empty());
    }

    #[tokio::test]
    async fn a_server_error_message_is_bounded_like_result_text() {
        let directory = tempfile::tempdir().unwrap();
        let host = load_host(directory.path());
        let error = host
            .call(53, "fake", "bigerr", json!({}))
            .await
            .unwrap_err();
        assert!(
            error.len() <= MAX_RESULT_TEXT_BYTES,
            "the server error is capped: {} bytes",
            error.len()
        );
        assert_eq!(
            error, MCP_OMITTED_TEXT,
            "an oversized error is omitted whole"
        );
        assert!(
            !error.starts_with("the MCP server reported an error:"),
            "no server prefix survives"
        );
        host.shutdown().await;
    }

    #[tokio::test]
    async fn text_crossing_the_result_limit_is_omitted_without_a_prefix() {
        let directory = tempfile::tempdir().unwrap();
        let host = load_host(directory.path());
        let boundary = host.call(54, "fake", "boundary", json!({})).await.unwrap();
        let McpContentBlock::Text { text } = &boundary.content[0] else {
            panic!("expected text");
        };
        assert!(
            text.contains("[server text truncated:"),
            "oversized text is truncated with an omitted-byte note"
        );
        assert!(
            text.starts_with(&"a".repeat(100)),
            "the text prefix is kept"
        );
        assert!(
            text.len() <= MAX_RESULT_TEXT_BYTES,
            "the truncated text stays within the result limit"
        );
        let rendered = format!("{boundary:?}");
        assert!(
            !rendered.contains("vault-secret-456") && !rendered.contains("vault-"),
            "a secret beyond the limit leaves no prefix in the answer"
        );
        let huge = host.call(55, "fake", "huge", json!({})).await.unwrap();
        let McpContentBlock::Text { text } = &huge.content[0] else {
            panic!("expected text");
        };
        assert!(text.len() <= MAX_RESULT_TEXT_BYTES);
        assert!(text.contains("[server text truncated:"));
        assert!(
            format!("{huge:?}").len() < 300 * 1024,
            "a 1 MiB server answer is bounded before it reaches the channel"
        );
        host.shutdown().await;
    }
    #[tokio::test]
    async fn a_cancelled_call_keeps_a_stateful_server_that_settles() {
        let directory = tempfile::tempdir().unwrap();
        let host = load_host(directory.path());
        host.list_tools("fake").await.unwrap();
        let worker = {
            let host = host.clone();
            tokio::spawn(async move { host.call(60, "fake", "cancellable", json!({})).await })
        };
        let marker = directory.path().join("marker");
        let pid = wait_for_pid_file(&marker, "the cancellable call reached the server").await;
        host.cancel(60);
        let result = tokio::time::timeout(Duration::from_secs(5), worker)
            .await
            .expect("the cancelled call returns")
            .unwrap();
        assert!(result.unwrap_err().contains("cancelled"));
        assert!(
            !process_dead(pid),
            "a server that settles the cancelled request stays alive"
        );
        let echo = host
            .call(61, "fake", "echo", json!({"text": "kept"}))
            .await
            .unwrap();
        assert_eq!(
            echo.content,
            vec![McpContentBlock::Text {
                text: "echo:kept".to_owned()
            }]
        );
        assert!(!process_dead(pid), "the next call reused the same process");
        host.shutdown().await;
    }

    #[tokio::test]
    async fn a_late_answer_for_a_cancelled_id_does_not_kill_the_server() {
        let directory = tempfile::tempdir().unwrap();
        let host = load_host(directory.path());
        host.list_tools("fake").await.unwrap();
        let worker = {
            let host = host.clone();
            tokio::spawn(async move { host.call(64, "fake", "late_cancellable", json!({})).await })
        };
        let marker = directory.path().join("marker");
        let pid = wait_for_pid_file(&marker, "the late-cancelling call reached the server").await;
        host.cancel(64);
        let result = tokio::time::timeout(Duration::from_secs(5), worker)
            .await
            .expect("the cancelled call returns")
            .unwrap();
        assert!(result.unwrap_err().contains("cancelled"));
        assert!(
            !process_dead(pid),
            "a late answer to the cancelled id is dropped instead of killing the server"
        );
        let echo = host
            .call(65, "fake", "echo", json!({"text": "after-late"}))
            .await
            .unwrap();
        assert_eq!(
            echo.content,
            vec![McpContentBlock::Text {
                text: "echo:after-late".to_owned()
            }]
        );
        assert!(!process_dead(pid), "the next call reused the same process");
        host.shutdown().await;
    }

    #[tokio::test]
    async fn a_call_timeout_settles_with_notifications_cancelled_and_keeps_the_server() {
        let directory = tempfile::tempdir().unwrap();
        let script = write_script(directory.path());
        let mut config = fake_config(directory.path(), &script);
        config.servers.get_mut("fake").unwrap().call_timeout_secs = Some(1);
        let host = McpHost::from_config(directory.path(), config);
        let result = host.call(62, "fake", "cancellable", json!({})).await;
        let error = result.unwrap_err();
        assert!(
            error.contains("did not answer in time"),
            "the configured call timeout fires: {error}"
        );
        let marker = directory.path().join("marker");
        let pid = wait_for_pid_file(&marker, "the timed-out call reached the server").await;
        assert!(
            !process_dead(pid),
            "the server settled the timed-out call and stayed alive"
        );
        let slot = Arc::clone(
            host.inner
                .config
                .lock()
                .unwrap()
                .slots
                .get("fake")
                .expect("the configured slot"),
        );
        assert!(
            slot.failed.load(Ordering::SeqCst),
            "a kept timeout marks the server failed until a call succeeds"
        );
        let echo = host
            .call(63, "fake", "echo", json!({"text": "after-timeout"}))
            .await
            .unwrap();
        assert_eq!(
            echo.content,
            vec![McpContentBlock::Text {
                text: "echo:after-timeout".to_owned()
            }]
        );
        assert!(
            !slot.failed.load(Ordering::SeqCst),
            "a successful call clears the failed flag"
        );
        host.shutdown().await;
    }

    #[tokio::test]
    async fn server_stderr_tail_is_bounded_redacted_and_reported_on_failure() {
        let directory = tempfile::tempdir().unwrap();
        let host = load_host(directory.path());
        let error = host
            .call(64, "fake", "stderr_fail", json!({}))
            .await
            .unwrap_err();
        assert!(
            error.contains("MCP server stderr"),
            "the failure names the server stderr: {error}"
        );
        assert!(error.contains("TAILMARKER"), "the tail is kept: {error}");
        assert!(
            !error.contains("owner-local-secret-123"),
            "the stderr tail is redacted: {error}"
        );
        assert!(
            error.len() <= MAX_RESULT_TEXT_BYTES,
            "the stderr tail is bounded: {} bytes",
            error.len()
        );
        host.shutdown().await;
    }

    #[tokio::test]
    async fn oversized_text_is_truncated_while_images_in_the_same_result_survive() {
        let directory = tempfile::tempdir().unwrap();
        let host = load_host(directory.path());
        let result = host.call(65, "fake", "bigshot", json!({})).await.unwrap();
        let mut text_ok = false;
        let mut image_ok = false;
        for block in &result.content {
            match block {
                McpContentBlock::Text { text } => {
                    assert!(text.len() <= MAX_RESULT_TEXT_BYTES);
                    text_ok = text.contains("[server text truncated:");
                }
                McpContentBlock::Image { .. } => image_ok = true,
            }
        }
        assert!(text_ok, "the oversized text is truncated with a note");
        assert!(image_ok, "the image in the same result is kept");
        host.shutdown().await;
    }

    #[tokio::test]
    async fn cached_tools_avoid_starting_an_idle_stopped_server_again() {
        let directory = tempfile::tempdir().unwrap();
        let host = load_host(directory.path());
        let listed = host.list_tools("fake").await.unwrap();
        assert_eq!(
            listed
                .iter()
                .map(|tool| tool.name.as_str())
                .collect::<Vec<_>>(),
            vec![
                "echo",
                "shot",
                "env",
                "slow",
                "cancellable",
                "bigshot",
                "stderr_fail",
                "cwd"
            ],
            "a non-object schema is omitted and valid tools remain"
        );
        host.reap_idle(Instant::now() + Duration::from_secs(3_600))
            .await;
        assert_eq!(host.servers()[0].state, McpServerState::Idle);
        let pid_file = directory.path().join("pid");
        let _ = std::fs::remove_file(&pid_file);
        let cached = host.list_tools("fake").await.unwrap();
        assert_eq!(cached.len(), listed.len());
        assert!(
            !pid_file.exists(),
            "reusing the cached list starts no new server process"
        );
        assert_eq!(host.servers()[0].tool_count, Some(listed.len() as u32));
        host.shutdown().await;
    }

    fn read_pid(path: &Path) -> i32 {
        std::fs::read_to_string(path)
            .expect("the fake server wrote its pid")
            .trim()
            .parse()
            .expect("the fake server wrote a numeric pid")
    }

    #[tokio::test]
    async fn hot_reload_keeps_unchanged_servers_and_stops_changed_or_removed_ones() {
        let directory = tempfile::tempdir().unwrap();
        let script = write_script(directory.path());
        let initial = fake_config(directory.path(), &script);
        let host = McpHost::from_config(directory.path(), initial.clone());
        let listed = host.list_tools("fake").await.unwrap();
        let pid_file = directory.path().join("pid");
        let pid = wait_for_pid_file(&pid_file, "the fake server started").await;

        let mut servers = config_entries(&initial);
        let mut second = servers[0].clone();
        second.name = "second".to_owned();
        servers.push(second);
        let saved = host.replace_config(&servers).await.unwrap();
        assert_eq!(saved, servers, "the answer names the effective table");
        let states = host.servers();
        assert_eq!(states.len(), 2);
        let fake = states
            .iter()
            .find(|entry| entry.name == "fake")
            .expect("the unchanged server stays configured");
        assert_eq!(fake.state, McpServerState::Running);
        assert_eq!(fake.tool_count, Some(listed.len() as u32));
        assert_eq!(
            read_pid(&pid_file),
            pid,
            "an unchanged server keeps its live process"
        );
        let loaded = load_config(directory.path()).unwrap();
        assert_eq!(loaded.servers.len(), 2, "the replacement is saved");
        assert_eq!(loaded.servers["fake"], initial.servers["fake"]);

        // Changing one field retires that server's old process and clears
        // its cache, while the untouched server keeps its live process.
        let changed: Vec<_> = servers
            .iter()
            .map(|entry| {
                let mut entry = entry.clone();
                if entry.name == "fake" {
                    entry
                        .env
                        .insert("API_TOKEN".to_owned(), "changed".to_owned());
                }
                entry
            })
            .collect();
        host.replace_config(&changed).await.unwrap();
        let deadline = Instant::now() + Duration::from_secs(3);
        while !process_dead(pid) && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(process_dead(pid), "the changed server's process stops");
        let states = host.servers();
        let fake = states
            .iter()
            .find(|entry| entry.name == "fake")
            .expect("the changed server stays configured");
        assert_eq!(fake.state, McpServerState::Idle);
        assert_eq!(
            fake.tool_count, None,
            "the changed server's cached tools are cleared"
        );

        // Removing a server leaves only the untouched one.
        let trimmed: Vec<_> = changed
            .iter()
            .filter(|entry| entry.name != "fake")
            .cloned()
            .collect();
        let saved = host.replace_config(&trimmed).await.unwrap();
        assert_eq!(
            saved
                .iter()
                .map(|entry| entry.name.as_str())
                .collect::<Vec<_>>(),
            vec!["second"]
        );
        assert_eq!(host.servers().len(), 1);
        host.shutdown().await;
    }

    #[tokio::test]
    async fn an_invalid_replacement_leaves_the_running_configuration_alone() {
        let directory = tempfile::tempdir().unwrap();
        let host = load_host(directory.path());
        let listed = host.list_tools("fake").await.unwrap();
        let pid_file = directory.path().join("pid");
        let pid = wait_for_pid_file(&pid_file, "the fake server started").await;
        let before = host.config_entries().unwrap();

        let mut broken = before.clone();
        broken[0].command = "   ".to_owned();
        let error = host.replace_config(&broken).await.unwrap_err();
        assert!(error.contains("needs a command"), "{error}");
        assert_eq!(host.config_entries().unwrap(), before);
        let fake = host
            .servers()
            .into_iter()
            .find(|entry| entry.name == "fake")
            .expect("the running server stays configured");
        assert_eq!(fake.state, McpServerState::Running);
        assert_eq!(fake.tool_count, Some(listed.len() as u32));
        assert!(
            !process_dead(pid),
            "a refused replacement keeps the running server"
        );
        assert!(
            !config_path(directory.path()).exists(),
            "a refused replacement writes nothing"
        );
        host.shutdown().await;
    }

    #[tokio::test]
    async fn an_owner_save_recovers_an_unusable_configuration_file() {
        let directory = tempfile::tempdir().unwrap();
        let path = config_path(directory.path());
        std::fs::write(&path, r#"{"servers":{"bad":{}}}"#).unwrap();
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        }
        let host = McpHost::open(directory.path());
        let error = host.config_error().expect("an invalid file is refused");
        assert!(
            error.contains("is not valid Computer MCP configuration"),
            "{error}"
        );
        assert!(host.config_entries().is_err());
        let script = write_script(directory.path());
        let servers = config_entries(&fake_config(directory.path(), &script));
        let saved = host.replace_config(&servers).await.unwrap();
        assert_eq!(saved, servers);
        assert_eq!(host.config_error(), None);
        assert_eq!(host.servers()[0].name, "fake");
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        host.shutdown().await;
    }

    #[tokio::test]
    async fn a_complete_table_round_trips_cwd_and_timeout_overrides() {
        let directory = tempfile::tempdir().unwrap();
        let server = ServerConfig {
            command: "true".to_owned(),
            args: vec!["--flag".to_owned()],
            env: BTreeMap::from([("API_TOKEN".to_owned(), "local".to_owned())]),
            cwd: Some("/home/ada/work".to_owned()),
            idle_timeout_secs: Some(600),
            startup_timeout_secs: Some(30),
            call_timeout_secs: Some(120),
        };
        let config = McpConfig {
            servers: BTreeMap::from([("s".to_owned(), server)]),
        };
        let servers = config_entries(&config);
        let host = McpHost::from_config(directory.path(), config.clone());
        let saved = host.replace_config(&servers).await.unwrap();
        assert_eq!(saved, servers);
        assert_eq!(
            load_config(directory.path()).unwrap(),
            config,
            "cwd and all three timeout overrides survive the save and load"
        );
        assert_eq!(
            host.config_entries().unwrap(),
            servers,
            "the live host reports the complete table"
        );
        host.shutdown().await;
    }

    #[tokio::test]
    async fn the_default_working_directory_is_not_the_credential_home() {
        let directory = tempfile::tempdir().unwrap();
        let host = load_host(directory.path());
        let result = host.call(66, "fake", "cwd", json!({})).await.unwrap();
        let McpContentBlock::Text { text } = &result.content[0] else {
            panic!("expected text");
        };
        assert_ne!(
            text.as_str(),
            directory.path().to_string_lossy(),
            "a server without cwd must not start in the computer home"
        );
        assert!(
            !Path::new(text).starts_with(directory.path()),
            "a server without cwd must not start below the computer home: {text}"
        );
        host.shutdown().await;
    }

    #[tokio::test]
    async fn repeated_next_cursor_is_rejected_without_looping() {
        let directory = tempfile::tempdir().unwrap();
        let script = write_script(directory.path());
        let mut config = fake_config(directory.path(), &script);
        config
            .servers
            .get_mut("fake")
            .unwrap()
            .env
            .insert("FAKE_REPEAT_CURSOR".to_owned(), "1".to_owned());
        let host = McpHost::from_config(directory.path(), config);
        let error = host
            .list_tools("fake")
            .await
            .expect_err("a server repeating nextCursor must fail fast");
        assert!(
            error.contains("repeated a page cursor"),
            "unexpected error: {error}"
        );
        host.shutdown().await;
    }

    #[tokio::test]
    async fn refresh_bypasses_cached_tools_and_detects_a_broken_server() {
        let directory = tempfile::tempdir().unwrap();
        let script = directory.path().join("flaky.py");
        let marker = directory.path().join("break.flag");
        std::fs::write(
            &script,
            format!(
                r#"import json, os, sys
if os.path.exists({marker:?}):
    sys.stderr.write("server broken on refresh\n")
    sys.exit(1)
for line in sys.stdin:
    line = line.strip()
    if not line: continue
    msg = json.loads(line)
    mid = msg.get("id")
    if msg.get("method") == "initialize":
        print(json.dumps({{"jsonrpc":"2.0","id":mid,"result":{{"protocolVersion":"2025-06-18","capabilities":{{"tools":{{}}}},"serverInfo":{{"name":"flaky","version":"1"}}}}}}), flush=True)
    elif msg.get("method") == "tools/list":
        print(json.dumps({{"jsonrpc":"2.0","id":mid,"result":{{"tools":[{{"name":"ping","description":"Ping","inputSchema":{{"type":"object"}}}}]}}}}), flush=True)
"#,
                marker = marker.to_string_lossy(),
            ),
        )
        .unwrap();
        let mut config = fake_config(directory.path(), &script);
        config.servers.get_mut("fake").unwrap().idle_timeout_secs = Some(1);
        let host = McpHost::from_config(directory.path(), config);

        // First discovery populates slot.tools.
        let initial = host.list_tools_request(1, "fake").await.unwrap();
        assert_eq!(initial.len(), 1);

        // Idle-reap stops the child while slot.tools remains cached.
        host.reap_idle(Instant::now() + Duration::from_secs(5))
            .await;
        std::fs::write(&marker, "broken").unwrap();

        // Cached discovery (refresh = false) still returns cached tools without restarting.
        let cached = host
            .list_tools_request_with_refresh(2, "fake", false)
            .await
            .unwrap();
        assert_eq!(cached.len(), 1);

        // Live refresh (refresh = true) bypasses slot.tools, tries to start the
        // broken server, and reports the failure instead of stale cached tools.
        let err = host
            .list_tools_request_with_refresh(3, "fake", true)
            .await
            .expect_err("refresh=true must probe live and surface server failure");
        assert!(
            err.contains("server broken on refresh"),
            "unexpected live refresh error: {err}"
        );
        // The failed restart must also clear cached tools and tool_count so a
        // subsequent non-refresh discovery does not serve stale tools.
        let servers = host.servers();
        assert_eq!(servers[0].state, McpServerState::Failed);
        assert_eq!(servers[0].tool_count, None);
        let follow_up = host
            .list_tools_request_with_refresh(4, "fake", false)
            .await
            .expect_err("after a live refresh failure, cached discovery must also fail");
        assert!(
            follow_up.contains("server broken on refresh"),
            "unexpected follow-up error: {follow_up}"
        );
        host.shutdown().await;
    }

    #[tokio::test]
    async fn cancel_token_persists_cancellation_without_active_subscribers() {
        let token = CancelToken::new();
        // Cancel while zero watch receivers exist: `send_replace` must persist
        // `true` so any subscriber racing `is_cancelled()` never blocks forever.
        token.cancel();
        let rx = token.sender.subscribe();
        assert!(
            *rx.borrow(),
            "CancelToken::cancel must store `true` even when receiver_count() == 0"
        );
        tokio::time::timeout(Duration::from_secs(1), token.cancelled())
            .await
            .expect("cancelled() resolves immediately after cancel()");
    }
}
