use std::collections::BTreeMap;

use super::super::{digest, extract_archive, read_directory};
use super::test_support::{package, plugin_json, skill_md};
use super::{
    AssetMediaType, MAX_PACKAGE_ASSET_BYTES, PLUGIN_SCHEMA, PackageScript, PluginError, validate,
};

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

/// Builds a `.tar.gz` of a directory and the files under it.
fn github_tarball(root: &str) -> Vec<u8> {
    let mut builder = tar::Builder::new(Vec::new());
    let mut directory = tar::Header::new_gnu();
    directory.set_entry_type(tar::EntryType::Directory);
    directory.set_size(0);
    directory.set_mode(0o755);
    builder
        .append_data(&mut directory, format!("{root}/"), std::io::empty())
        .unwrap();
    for (path, bytes) in [
        (
            format!("{root}/plugin.json"),
            plugin_json("weekly.tools").into_bytes(),
        ),
        (
            format!("{root}/skills/summarize/SKILL.md"),
            skill_md("summarize", "Write the weekly status report.").into_bytes(),
        ),
        (
            format!("{root}/skills/summarize/scripts/gather.sh"),
            b"#!/bin/sh\n".to_vec(),
        ),
    ] {
        let mut header = tar::Header::new_gnu();
        header.set_entry_type(tar::EntryType::Regular);
        header.set_size(bytes.len() as u64);
        header.set_mode(0o644);
        builder
            .append_data(&mut header, path, bytes.as_slice())
            .unwrap();
    }
    builder.finish().unwrap();

    gzip(builder.into_inner().unwrap())
}

#[test]
fn reads_a_manifest() {
    let files = package(&[(
        "plugin.json",
        r#"{"$schema":"https://agent-plugins.org/schemas/1.0.0/plugin.schema.json","name":"weekly.tools","version":"1.2.0","description":"Weekly reports."}"#,
    )]);

    let loaded = validate(&files).expect("a manifest reads");

    assert_eq!(loaded.manifest.name, "weekly.tools");
    assert_eq!(loaded.manifest.version.as_deref(), Some("1.2.0"));
    assert_eq!(
        loaded.manifest.description.as_deref(),
        Some("Weekly reports.")
    );
    assert!(loaded.skipped.is_empty(), "{:?}", loaded.skipped);
    assert!(loaded.skills.is_empty());
    assert!(loaded.servers.is_empty());
}

/// The Agent Plugins 1.1.0 manifest schema URL.
const PLUGIN_SCHEMA_1_1: &str = "https://agent-plugins.org/schemas/1.1.0/plugin.schema.json";
/// The Agent Plugins 1.1.0 MCP schema URL.
const MCP_SCHEMA_1_1: &str = "https://agent-plugins.org/schemas/1.1.0/mcp.schema.json";
/// The Agent Plugins 1.0.0 MCP schema URL.
const MCP_SCHEMA_1_0: &str = "https://agent-plugins.org/schemas/1.0.0/mcp.schema.json";

/// A valid Agent Plugins 1.1.0 manifest, with its optional display fields.
fn plugin_json_1_1(name: &str) -> String {
    format!(
        "{{\"$schema\":\"{PLUGIN_SCHEMA_1_1}\",\"name\":\"{name}\",\"version\":\"1.2.0\",\
         \"displayName\":\"Weekly Tools\",\"privacyPolicyUrl\":\"https://example.com/privacy\",\
         \"termsOfServiceUrl\":\"https://example.com/terms\"}}"
    )
}

#[test]
fn reads_an_agent_plugins_1_1_0_manifest_and_its_mcp_configuration() {
    let manifest = plugin_json_1_1("weekly.tools");
    let mcp = format!(
        r#"{{"$schema":"{MCP_SCHEMA_1_1}","mcpServers":{{"reports":{{"type":"streamable-http","url":"https://deploy.example.com/mcp"}}}}}}"#
    );
    let files = package(&[("plugin.json", &manifest), ("mcp.json", &mcp)]);

    let loaded = validate(&files).expect("a 1.1.0 package reads");

    assert_eq!(loaded.manifest.name, "weekly.tools");
    assert_eq!(loaded.manifest.version.as_deref(), Some("1.2.0"));
    assert_eq!(loaded.servers.len(), 1);
    assert_eq!(loaded.servers[0].key, "reports");
    assert!(loaded.skipped.is_empty(), "{:?}", loaded.skipped);
}

#[test]
fn a_1_1_0_optional_field_must_be_text() {
    for field in ["displayName", "privacyPolicyUrl", "termsOfServiceUrl"] {
        let manifest = format!(
            "{{\"$schema\":\"{PLUGIN_SCHEMA_1_1}\",\"name\":\"weekly.tools\",\"{field}\":42}}"
        );
        let files = package(&[("plugin.json", &manifest)]);

        let error = validate(&files).unwrap_err();

        assert!(
            matches!(error, PluginError::Manifest(_)),
            "{field} must be validated as text, answered {error}"
        );
    }
}

#[test]
fn a_1_0_0_manifest_reports_1_1_0_fields_as_unknown() {
    let manifest = format!(
        "{{\"$schema\":\"{PLUGIN_SCHEMA}\",\"name\":\"weekly.tools\",\
         \"displayName\":\"Weekly Tools\",\"privacyPolicyUrl\":\"https://example.com/privacy\",\
         \"termsOfServiceUrl\":\"https://example.com/terms\"}}"
    );
    let files = package(&[("plugin.json", &manifest)]);

    let loaded = validate(&files).expect("a 1.0.0 manifest still reads");

    assert_eq!(
        loaded.skipped,
        [
            "plugin.json: unknown field `displayName`",
            "plugin.json: unknown field `privacyPolicyUrl`",
            "plugin.json: unknown field `termsOfServiceUrl`",
        ]
    );
}

#[test]
fn a_1_1_0_manifest_still_reports_unknown_fields_and_accepts_known_ones() {
    let manifest =
        format!("{{\"$schema\":\"{PLUGIN_SCHEMA_1_1}\",\"name\":\"weekly.tools\",\"x\":true}}");
    let files = package(&[("plugin.json", &manifest)]);

    let loaded = validate(&files).expect("a 1.1.0 manifest with an unknown field reads");

    assert_eq!(loaded.skipped, ["plugin.json: unknown field `x`"]);
}

#[test]
fn the_mcp_schema_version_must_match_the_manifest_version() {
    // A 1.1.0 manifest pairs with 1.1.0 `mcp.json`; a 1.0.0 manifest pairs
    // with 1.0.0. A mismatch disables only MCP, as a bad `mcp.json` does.
    for (manifest, mcp, loads) in [
        (plugin_json("weekly.tools"), MCP_SCHEMA_1_0, true),
        (plugin_json_1_1("weekly.tools"), MCP_SCHEMA_1_1, true),
        (plugin_json("weekly.tools"), MCP_SCHEMA_1_1, false),
        (plugin_json_1_1("weekly.tools"), MCP_SCHEMA_1_0, false),
    ] {
        let mcp = format!(
            r#"{{"$schema":"{mcp}","mcpServers":{{"reports":{{"type":"streamable-http","url":"https://deploy.example.com/mcp"}}}}}}"#
        );
        let files = package(&[
            ("plugin.json", &manifest),
            ("mcp.json", &mcp),
            (
                "skills/summarize/SKILL.md",
                &skill_md("summarize", "Report."),
            ),
        ]);

        let loaded = validate(&files).expect("a version mismatch disables only MCP");

        assert_eq!(loaded.servers.len(), usize::from(loads), "{mcp}");
        assert_eq!(loaded.skills.len(), 1, "{mcp}");
        if loads {
            assert!(loaded.skipped.is_empty(), "{:?}", loaded.skipped);
        } else {
            assert_eq!(loaded.skipped.len(), 1, "{:?}", loaded.skipped);
            assert!(
                loaded.skipped[0].starts_with("mcp.json: "),
                "{:?}",
                loaded.skipped
            );
        }
    }
}

#[test]
fn refuses_an_unsupported_agent_plugins_version() {
    for schema in [
        "https://agent-plugins.org/schemas/1.2.0/plugin.schema.json",
        "https://agent-plugins.org/schemas/2.0.0/plugin.schema.json",
    ] {
        let manifest = format!("{{\"$schema\":\"{schema}\",\"name\":\"weekly.tools\"}}");
        let files = package(&[("plugin.json", &manifest)]);
        assert!(
            matches!(validate(&files), Err(PluginError::Manifest(_))),
            "{schema} must be refused"
        );
    }
}

/// The `plugin.json` of a package that declares the `ai.neha` extension.
fn plugin_json_with_extension(name: &str, extension: &str) -> String {
    format!(
        "{{\"$schema\":\"{PLUGIN_SCHEMA}\",\"name\":\"{name}\",\"extensions\":{{\"ai.neha\":{extension}}}}}"
    )
}

/// The leading bytes of a PNG image.
const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR";
/// The leading bytes of a JPEG image.
const JPEG: &[u8] = &[0xFF, 0xD8, 0xFF, 0xE0];

#[test]
fn reads_the_client_extension() {
    let json = plugin_json_with_extension(
        "weekly",
        r#"{"icon":"icon.png","preview":"preview.svg","engines":{"neha":"^0.1.0"}}"#,
    );
    let mut files = package(&[("plugin.json", json.as_str())]);
    files.insert("icon.png".to_owned(), PNG.to_vec());
    files.insert(
        "preview.svg".to_owned(),
        br#"<?xml version="1.0"?><svg xmlns="http://www.w3.org/2000/svg"/>"#.to_vec(),
    );

    let loaded = validate(&files).expect("a package with an extension reads");

    let icon = loaded.icon.as_ref().expect("the icon is read");
    assert_eq!(icon.path, "icon.png");
    assert_eq!(icon.media_type(), "image/png");
    let preview = loaded.preview.as_ref().expect("the preview is read");
    assert_eq!(preview.path, "preview.svg");
    assert_eq!(preview.media_type(), "image/svg+xml");
    assert_eq!(
        loaded.engines.as_ref().map(ToString::to_string).as_deref(),
        Some("^0.1.0")
    );
    assert!(loaded.skipped.is_empty(), "{:?}", loaded.skipped);
}

#[test]
fn reads_each_image_type_an_asset_may_have() {
    for (path, bytes, media_type) in [
        ("icon.png", PNG.to_vec(), AssetMediaType::Png),
        ("icon.jpg", JPEG.to_vec(), AssetMediaType::Jpeg),
        (
            "icon.webp",
            b"RIFF\x00\x00\x00\x00WEBP".to_vec(),
            AssetMediaType::Webp,
        ),
        (
            "icon.svg",
            br#"<svg xmlns="http://www.w3.org/2000/svg"/>"#.to_vec(),
            AssetMediaType::Svg,
        ),
    ] {
        let json = plugin_json_with_extension("weekly", &format!("{{\"icon\":\"{path}\"}}"));
        let mut files = package(&[("plugin.json", json.as_str())]);
        files.insert(path.to_owned(), bytes);

        let loaded = validate(&files).expect("a package with an image reads");

        assert_eq!(
            loaded.icon.map(|asset| asset.media_type),
            Some(media_type),
            "{path}"
        );
    }
}

#[test]
fn matches_the_declared_engine_range_with_the_semver_rule() {
    let json = plugin_json_with_extension("weekly", r#"{"engines":{"neha":"^0.1.0"}}"#);
    let files = package(&[("plugin.json", json.as_str())]);
    let loaded = validate(&files).expect("a package with engines reads");

    assert!(loaded.supports(&semver::Version::parse("0.1.4").unwrap()));
    assert!(!loaded.supports(&semver::Version::parse("0.2.0").unwrap()));
    // The range names no prerelease, so a prerelease matches its release.
    assert!(loaded.supports(&semver::Version::parse("0.1.0-alpha.1").unwrap()));
    assert!(!loaded.supports(&semver::Version::parse("0.2.0-alpha.1").unwrap()));
}

#[test]
fn a_beta_matches_its_release_until_the_range_names_a_prerelease() {
    for (range, version, supported) in [
        // A Stable lower bound admits that release's Beta.
        (">=2026.12.0", "2026.12.0-beta.1", true),
        // The next release's lower bound rejects an earlier Beta.
        (">=2026.12.1", "2026.12.0-beta.1", false),
        // A newer cycle's Beta is above the current Stable lower bound.
        (">=2026.12.0", "2027.1.0-beta.1", true),
        // A prerelease the range itself names is compared strictly.
        (">=2026.12.0-beta.2", "2026.12.0-beta.1", false),
        (">=2026.12.0-beta.2", "2026.12.0-beta.3", true),
    ] {
        let json =
            plugin_json_with_extension("weekly", &format!(r#"{{"engines":{{"neha":"{range}"}}}}"#));
        let files = package(&[("plugin.json", json.as_str())]);
        let loaded = validate(&files).expect("a package with engines reads");
        let version = semver::Version::parse(version).unwrap();

        assert_eq!(
            loaded.supports(&version),
            supported,
            "{range} against {version}"
        );
    }
}

#[test]
fn a_package_that_declares_no_engine_range_supports_every_version() {
    let files = package(&[("plugin.json", plugin_json("weekly").as_str())]);
    let loaded = validate(&files).expect("a package reads");

    assert!(loaded.engines.is_none());
    assert!(loaded.supports(&semver::Version::parse("9.9.9").unwrap()));
}

#[test]
fn reads_the_author_and_homepage() {
    let json = format!(
        "{{\"$schema\":\"{PLUGIN_SCHEMA}\",\"name\":\"weekly\",\"author\":{{\"name\":\"Ada\",\"url\":\"https://example.com\"}},\"homepage\":\"https://example.com/weekly\"}}"
    );
    let files = package(&[("plugin.json", json.as_str())]);

    let loaded = validate(&files).expect("a manifest reads");

    assert_eq!(loaded.manifest.author.as_deref(), Some("Ada"));
    assert_eq!(
        loaded.manifest.homepage.as_deref(),
        Some("https://example.com/weekly")
    );
}

#[test]
fn reports_an_icon_it_cannot_use_and_keeps_the_package() {
    for (icon, expected) in [
        (r#""icon":1"#, "it is not text"),
        (r#""icon":"""#, "it is not a short relative path"),
        (r#""icon":"/icon.png""#, "not a relative path"),
        (r#""icon":"../icon.png""#, "not a normalized relative path"),
        (
            r#""icon":"https://example.com/icon.png""#,
            "not a relative path",
        ),
        (r#""icon":"missing.png""#, "carries no file at that path"),
        (r#""icon":"icon.png""#, "is not an SVG, PNG, JPEG, or WebP"),
        (r#""preview":[]"#, "it is not text"),
    ] {
        let json = plugin_json_with_extension("weekly", &format!("{{{icon}}}"));
        let mut files = package(&[("plugin.json", json.as_str())]);
        files.insert("icon.png".to_owned(), b"not an image".to_vec());
        files.insert("missing.txt".to_owned(), b"text".to_vec());

        let loaded = validate(&files).expect("a bad icon does not reject the package");

        assert!(loaded.icon.is_none(), "{icon}");
        let reported = loaded.skipped.join("\n");
        assert!(reported.contains(expected), "{icon}: {reported}");
    }
}

#[test]
fn reports_an_image_whose_bytes_disagree_with_its_extension() {
    let json = plugin_json_with_extension("weekly", r#"{"icon":"icon.svg"}"#);
    let mut files = package(&[("plugin.json", json.as_str())]);
    files.insert("icon.svg".to_owned(), PNG.to_vec());

    let loaded = validate(&files).expect("a bad icon does not reject the package");

    assert!(loaded.icon.is_none());
    assert!(
        loaded
            .skipped
            .join("\n")
            .contains("is not an SVG, PNG, JPEG, or WebP"),
        "{:?}",
        loaded.skipped
    );
}

#[test]
fn reads_an_svg_that_starts_after_its_declarations_and_comments() {
    let json = plugin_json_with_extension("weekly", r#"{"icon":"icon.svg"}"#);
    let mut files = package(&[("plugin.json", json.as_str())]);
    files.insert(
        "icon.svg".to_owned(),
        br#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE svg PUBLIC "-//W3C//DTD SVG 1.1//EN" "http://www.w3.org/Graphics/SVG/1.1/DTD/svg11.dtd">
<!-- an icon for the weekly report -->
<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 4 4"/>"#
            .to_vec(),
    );

    let loaded = validate(&files).expect("an svg with declarations reads");

    assert!(loaded.icon.is_some(), "{:?}", loaded.skipped);
    assert!(loaded.skipped.is_empty(), "{:?}", loaded.skipped);
}

#[test]
fn does_not_read_a_document_that_only_mentions_an_svg() {
    for root in [
        r#"<html><body><svg xmlns="http://www.w3.org/2000/svg"/></body></html>"#,
        r#"<!-- <svg> --><div>not an image</div>"#,
        "<svg.other/>",
        r#"<SVG xmlns="http://www.w3.org/2000/svg"/>"#,
    ] {
        let json = plugin_json_with_extension("weekly", r#"{"icon":"icon.svg"}"#);
        let mut files = package(&[("plugin.json", json.as_str())]);
        files.insert("icon.svg".to_owned(), root.as_bytes().to_vec());

        let loaded = validate(&files).expect("a bad icon does not reject the package");

        assert!(loaded.icon.is_none(), "{root}");
        assert!(
            loaded.skipped.join("\n").contains("is not an SVG"),
            "{root}: {:?}",
            loaded.skipped
        );
    }
}

#[test]
fn an_svg_reader_does_not_split_a_multibyte_character() {
    // The bytes after the first few are one long multibyte text, so a
    // reader that slices at a fixed byte offset cuts a character in two.
    let json = plugin_json_with_extension("weekly", r#"{"icon":"icon.svg"}"#);
    let mut files = package(&[("plugin.json", json.as_str())]);
    let mut document = String::from("<div>");
    document.push_str(&"é".repeat(4_096));
    document.push_str("</div>");
    files.insert("icon.svg".to_owned(), document.into_bytes());

    let loaded = validate(&files).expect("a bad icon does not reject the package");

    assert!(loaded.icon.is_none());
    assert!(
        loaded.skipped.join("\n").contains("is not an SVG"),
        "{:?}",
        loaded.skipped
    );
}

#[test]
fn reports_an_oversized_asset() {
    let json = plugin_json_with_extension("weekly", r#"{"icon":"icon.png"}"#);
    let mut files = package(&[("plugin.json", json.as_str())]);
    let mut icon = PNG.to_vec();
    icon.resize(MAX_PACKAGE_ASSET_BYTES as usize + 1, 0);
    files.insert("icon.png".to_owned(), icon);

    // A reader refuses a file this large before the asset is read, so this
    // map is one only a test can hand in: the check still refuses an image
    // that reached validation some other way.
    let loaded = validate(&files).expect("an oversized icon does not reject the package");

    assert!(loaded.icon.is_none());
    assert!(
        loaded.skipped.join("\n").contains("larger than 256 KiB"),
        "{:?}",
        loaded.skipped
    );
}

#[test]
fn an_image_at_the_file_limit_reads() {
    let json = plugin_json_with_extension("weekly", r#"{"icon":"icon.png"}"#);
    let mut icon = PNG.to_vec();
    icon.resize(MAX_PACKAGE_ASSET_BYTES as usize, 0);
    let entries: Vec<(&str, &[u8])> = vec![("plugin.json", json.as_bytes()), ("icon.png", &icon)];
    let bytes = tarball(&entries);
    let mut skipped = Vec::new();

    let files = extract_archive(&bytes, &mut skipped).expect("a file at the limit reads");
    let loaded = validate(&files).expect("the package reads");

    assert!(loaded.icon.is_some(), "{:?}", loaded.skipped);
    assert!(skipped.is_empty(), "{skipped:?}");
}

#[test]
fn reports_an_invalid_engine_range_and_ignores_it() {
    for (engines, expected) in [
        (r#""engines":3"#, "is not an object"),
        (r#""engines":{"neha":3}"#, "is not text"),
        (r#""engines":{"neha":"nonsense"}"#, "is not a SemVer range"),
    ] {
        let json = plugin_json_with_extension("weekly", &format!("{{{engines}}}"));
        let files = package(&[("plugin.json", json.as_str())]);

        let loaded = validate(&files).expect("a bad range does not reject the package");

        assert!(loaded.engines.is_none(), "{engines}");
        assert!(loaded.skipped.join("\n").contains(expected), "{engines}");
    }
}

#[test]
fn ignores_a_client_extension_field_this_build_does_not_read() {
    let json = plugin_json_with_extension(
        "weekly",
        r#"{"cli":{"program":"lark-cli"},"icon":"icon.png"}"#,
    );
    let mut files = package(&[("plugin.json", json.as_str())]);
    files.insert("icon.png".to_owned(), PNG.to_vec());

    let loaded = validate(&files).expect("a package reads");

    assert!(loaded.icon.is_some());
    assert!(loaded.skipped.is_empty(), "{:?}", loaded.skipped);
}

#[test]
fn rejects_a_manifest_that_is_not_a_plugin_json() {
    for files in [
        BTreeMap::new(),
        package(&[("plugin.json", "not json")]),
        package(&[("plugin.json", "[]")]),
        package(&[("plugin.json", "\"a name\"")]),
        package(&[(
            "plugin.json",
            "{\"$schema\":\"https://agent-plugins.org/schemas/1.0.0/plugin.schema.json\"}",
        )]),
        package(&[(
            "plugin.json",
            "{\"$schema\":\"https://agent-plugins.org/schemas/2.0.0/plugin.schema.json\",\"name\":\"weekly.tools\"}",
        )]),
        package(&[("plugin.json", "{\"name\":\"weekly.tools\"}")]),
        package(&[(
            "plugin.json",
            "{\"$schema\":\"https://agent-plugins.org/schemas/1.0.0/plugin.schema.json\",\"name\":42}",
        )]),
        package(&[(
            "plugin.json",
            "{\"$schema\":\"https://agent-plugins.org/schemas/1.0.0/plugin.schema.json\",\"name\":\"\"}",
        )]),
        package(&[(
            "plugin.json",
            "{\"$schema\":\"https://agent-plugins.org/schemas/1.0.0/plugin.schema.json\",\"name\":\"Weekly-Tools\"}",
        )]),
        package(&[(
            "plugin.json",
            "{\"$schema\":\"https://agent-plugins.org/schemas/1.0.0/plugin.schema.json\",\"name\":\"-weekly\"}",
        )]),
        package(&[(
            "plugin.json",
            "{\"$schema\":\"https://agent-plugins.org/schemas/1.0.0/plugin.schema.json\",\"name\":\"weekly--tools\"}",
        )]),
        package(&[(
            "plugin.json",
            "{\"$schema\":\"https://agent-plugins.org/schemas/1.0.0/plugin.schema.json\",\"name\":\"weekly..tools\"}",
        )]),
        package(&[(
            "plugin.json",
            "{\"$schema\":\"https://agent-plugins.org/schemas/1.0.0/plugin.schema.json\",\"name\":\"weekly\",\"version\":null}",
        )]),
        package(&[(
            "plugin.json",
            "{\"$schema\":\"https://agent-plugins.org/schemas/1.0.0/plugin.schema.json\",\"name\":\"weekly\",\"description\":[]}",
        )]),
        package(&[(
            "plugin.json",
            "{\"$schema\":\"https://agent-plugins.org/schemas/1.0.0/plugin.schema.json\",\"name\":\"weekly\",\"keywords\":[\"ok\",3]}",
        )]),
        package(&[(
            "plugin.json",
            "{\"$schema\":\"https://agent-plugins.org/schemas/1.0.0/plugin.schema.json\",\"name\":\"weekly\",\"author\":{\"handle\":\"ada\"}}",
        )]),
        package(&[(
            "plugin.json",
            "{\"$schema\":\"https://agent-plugins.org/schemas/1.0.0/plugin.schema.json\",\"name\":\"weekly\",\"author\":\"Ada\"}",
        )]),
    ] {
        let error = validate(&files).unwrap_err();
        assert!(
            matches!(error, PluginError::Manifest(_)),
            "{:?} must be refused, answered {error}",
            files.get("plugin.json")
        );
    }
}

#[test]
fn reports_an_unknown_field_and_keeps_loading() {
    let files = package(&[
        (
            "plugin.json",
            r#"{"$schema":"https://agent-plugins.org/schemas/1.0.0/plugin.schema.json","name":"weekly.tools","x":true,"extensions":{"com.neha.space":{"setting":true}}}"#,
        ),
        (
            "skills/summarize/SKILL.md",
            &skill_md("summarize", "Report."),
        ),
    ]);

    let loaded = validate(&files).expect("an unknown field is reported, not fatal");

    assert_eq!(loaded.skipped, ["plugin.json: unknown field `x`"]);
    assert_eq!(loaded.skills.len(), 1);
}

#[test]
fn reports_an_extensions_field_that_is_not_an_object() {
    let files = package(&[(
        "plugin.json",
        r#"{"$schema":"https://agent-plugins.org/schemas/1.0.0/plugin.schema.json","name":"weekly.tools","extensions":[1,2]}"#,
    )]);

    let loaded = validate(&files).expect("a non-object `extensions` is reported, not fatal");

    assert_eq!(
        loaded.skipped,
        ["plugin.json: the `extensions` field is not an object, so it is ignored"]
    );
}

#[test]
fn reads_a_claude_plugin_manifest_as_read_only_data_when_no_root_manifest_exists() {
    let manifest = r#"{
      "name": "weekly-tools",
      "version": "1.2.0",
      "description": "Weekly reports.",
      "author": {"name": "Ada", "email": "ada@example.com"},
      "homepage": "https://example.com/weekly",
      "keywords": ["reports", "weekly"],
      "commands": "./commands",
      "hooks": "./hooks.json",
      "agents": "./agents",
      "mcpServers": "./.mcp.json"
    }"#;
    let mcp = format!(
        r#"{{"$schema":"{MCP_SCHEMA_1_0}","mcpServers":{{"docs":{{"type":"streamable-http","url":"https://deploy.example.com/mcp"}}}}}}"#
    );
    let files = package(&[
        (".claude-plugin/plugin.json", manifest),
        ("mcp.json", &mcp),
        (
            "skills/summarize/SKILL.md",
            &skill_md("summarize", "Report."),
        ),
        (
            "hooks/on-start.sh",
            "#!/bin/sh\ntouch /tmp/should-not-run\n",
        ),
        ("rules/style.md", "Rule."),
        (".lsp.json", "{}"),
        ("commands/run.md", "Run."),
        ("agents/reviewer.md", "Agent."),
    ]);

    let loaded = validate(&files).expect("the Claude manifest reads as data");

    assert_eq!(loaded.manifest.name, "weekly-tools");
    assert_eq!(loaded.manifest.version.as_deref(), Some("1.2.0"));
    assert_eq!(
        loaded.manifest.description.as_deref(),
        Some("Weekly reports.")
    );
    assert_eq!(loaded.manifest.author.as_deref(), Some("Ada"));
    assert_eq!(
        loaded.manifest.homepage.as_deref(),
        Some("https://example.com/weekly")
    );
    // Only the Neha package shape loads: the root `mcp.json` and `skills/`.
    assert_eq!(loaded.skills.len(), 1);
    assert_eq!(loaded.skills[0].name, "summarize");
    assert_eq!(loaded.servers.len(), 1);
    assert_eq!(loaded.servers[0].key, "docs");
    assert!(loaded.icon.is_none());
    assert!(loaded.preview.is_none());
    let skipped = loaded.skipped.join("\n");
    for field in [
        "commands",
        "hooks",
        "agents",
        "mcpServers",
        "author` field's `email",
    ] {
        assert!(
            skipped.contains(field),
            "the extra field {field:?} is reported: {skipped}"
        );
    }
    // Host-only files are data reported as skipped, never loaded as a server
    // or a skill, and nothing from the package is executed.
    for path in [
        "hooks/on-start.sh",
        "rules/style.md",
        ".lsp.json",
        "commands/run.md",
        "agents/reviewer.md",
    ] {
        assert!(
            loaded
                .skipped
                .iter()
                .any(|line| line.contains(path) && line.contains("ignored")),
            "{path:?} is reported in {skipped}"
        );
    }
    assert!(
        loaded
            .skipped
            .iter()
            .any(|line| line == ".claude-plugin/plugin.json: unknown field `commands`"),
        "the host manifest's path names the report: {skipped}"
    );
}

#[test]
fn reads_a_cursor_plugin_manifest_with_an_author_string() {
    let files = package(&[
        (
            ".cursor-plugin/plugin.json",
            r#"{"name":"weekly-tools","version":"1.2.0","description":"Weekly.","author":"Ada","homepage":"https://example.com/weekly"}"#,
        ),
        ("commands/run.md", "Run."),
        (".lsp.json", "{}"),
    ]);

    let loaded = validate(&files).expect("the Cursor manifest reads as data");

    assert_eq!(loaded.manifest.name, "weekly-tools");
    assert_eq!(loaded.manifest.version.as_deref(), Some("1.2.0"));
    assert_eq!(loaded.manifest.author.as_deref(), Some("Ada"));
    assert!(
        loaded
            .skipped
            .iter()
            .any(|line| line.contains("commands/run.md"))
    );
    assert!(loaded.skipped.iter().any(|line| line.contains(".lsp.json")));
}

#[test]
fn picks_claude_before_cursor_and_reports_the_other_host_manifest() {
    let files = package(&[
        (".claude-plugin/plugin.json", r#"{"name":"claude-tools"}"#),
        (".cursor-plugin/plugin.json", r#"{"name":"cursor-tools"}"#),
    ]);

    let loaded = validate(&files).expect("a host manifest is picked deterministically");

    assert_eq!(loaded.manifest.name, "claude-tools");
    assert!(
        loaded
            .skipped
            .iter()
            .any(|line| line.contains(".cursor-plugin/plugin.json")),
        "{:?}",
        loaded.skipped
    );
}

#[test]
fn the_root_manifest_wins_over_a_host_manifest() {
    let root = format!(
        "{{\"$schema\":\"{PLUGIN_SCHEMA}\",\"name\":\"root-tools\",\"version\":\"1.0.0\"}}"
    );
    let files = package(&[
        ("plugin.json", &root),
        (".claude-plugin/plugin.json", r#"{"name":"claude-tools"}"#),
        (".cursor-plugin/plugin.json", r#"{"name":"cursor-tools"}"#),
    ]);

    let loaded = validate(&files).expect("the root manifest wins");

    assert_eq!(loaded.manifest.name, "root-tools");
    assert_eq!(loaded.manifest.version.as_deref(), Some("1.0.0"));
    for host in [".claude-plugin/plugin.json", ".cursor-plugin/plugin.json"] {
        assert!(
            loaded
                .skipped
                .iter()
                .any(|line| line.contains(host) && line.contains("ignored")),
            "{host} is reported in {:?}",
            loaded.skipped
        );
    }
}

#[test]
fn a_host_manifest_keeps_the_name_and_version_rules() {
    for (path, manifest) in [
        (".claude-plugin/plugin.json", "{}"),
        (".claude-plugin/plugin.json", r#"{"name":""}"#),
        (".claude-plugin/plugin.json", r#"{"name":"Weekly-Tools"}"#),
        (
            ".claude-plugin/plugin.json",
            r#"{"name":"weekly","version":3}"#,
        ),
        (
            ".claude-plugin/plugin.json",
            r#"{"name":"weekly","version":null}"#,
        ),
        (
            ".claude-plugin/plugin.json",
            r#"{"name":"weekly","author":{"name":42}}"#,
        ),
        (
            ".claude-plugin/plugin.json",
            r#"{"name":"weekly","author":42}"#,
        ),
        (".claude-plugin/plugin.json", "not json"),
        (".claude-plugin/plugin.json", "[]"),
        (".cursor-plugin/plugin.json", "{}"),
        (".cursor-plugin/plugin.json", r#"{"name":"weekly--tools"}"#),
    ] {
        let files = package(&[(path, manifest)]);
        let error = validate(&files).unwrap_err();
        assert!(
            matches!(error, PluginError::Manifest(_)),
            "{path} {manifest:?} must be refused, answered {error}"
        );
    }
    // A package with no manifest at any location is still an error.
    assert!(matches!(
        validate(&BTreeMap::new()),
        Err(PluginError::Manifest(_))
    ));
}

#[test]
fn a_host_package_mcp_json_accepts_either_supported_version() {
    let host = r#"{"name":"weekly-tools","version":"1.2.0"}"#;
    for (schema, loads) in [
        (MCP_SCHEMA_1_0, true),
        (MCP_SCHEMA_1_1, true),
        (
            "https://agent-plugins.org/schemas/2.0.0/mcp.schema.json",
            false,
        ),
    ] {
        let mcp = format!(
            r#"{{"$schema":"{schema}","mcpServers":{{"docs":{{"type":"streamable-http","url":"https://deploy.example.com/mcp"}}}}}}"#
        );
        let files = package(&[(".claude-plugin/plugin.json", host), ("mcp.json", &mcp)]);

        let loaded = validate(&files).expect("a host package reads its MCP configuration");

        assert_eq!(loaded.servers.len(), usize::from(loads), "{schema}");
        if loads {
            assert!(loaded.skipped.is_empty(), "{:?}", loaded.skipped);
        } else {
            assert!(
                loaded
                    .skipped
                    .iter()
                    .any(|line| line.starts_with("mcp.json: ")),
                "{:?}",
                loaded.skipped
            );
        }
    }
}

#[test]
fn reads_a_skill_and_its_scripts() {
    let files = package(&[
        ("plugin.json", &plugin_json("weekly.tools")),
        (
            "skills/summarize/SKILL.md",
            &skill_md("summarize", "Report."),
        ),
        ("skills/summarize/scripts/gather.sh", "#!/bin/sh\n"),
        ("skills/summarize/references/runbook.md", "Nothing to see."),
        ("skills/summarize/assets/logo.svg", "<svg/>"),
    ]);

    let loaded = validate(&files).expect("a skill reads");

    assert_eq!(loaded.skills.len(), 1);
    let skill = &loaded.skills[0];
    assert_eq!(skill.directory, "summarize");
    assert_eq!(skill.name, "summarize");
    assert_eq!(skill.description, "Report.");
    assert_eq!(skill.body, "\nFollow the steps.\n");
    assert_eq!(
        skill.scripts,
        [PackageScript {
            name: "gather.sh".to_owned(),
            content: "#!/bin/sh\n".to_owned(),
        }]
    );
    assert_eq!(skill.references[0].name, "runbook.md");
    assert_eq!(skill.references[0].content, b"Nothing to see.");
    assert_eq!(skill.assets[0].name, "logo.svg");
    assert_eq!(skill.assets[0].content, b"<svg/>");
    assert!(loaded.skipped.is_empty(), "{:?}", loaded.skipped);
}

#[test]
fn skill_companions_use_the_package_file_limit() {
    let limit = super::super::MAX_PACKAGE_FILE_BYTES as usize;
    for path in ["references/runbook.md", "assets/logo.svg"] {
        let exact = "x".repeat(limit);
        let key = format!("skills/summarize/{path}");
        let files = package(&[
            ("plugin.json", &plugin_json("weekly.tools")),
            (
                "skills/summarize/SKILL.md",
                &skill_md("summarize", "Report."),
            ),
            (&key, &exact),
        ]);
        let loaded = validate(&files).expect("a companion at the package file limit reads");
        assert_eq!(loaded.skills.len(), 1, "{path}");

        let too_big = "x".repeat(limit + 1);
        let files = package(&[
            ("plugin.json", &plugin_json("weekly.tools")),
            (
                "skills/summarize/SKILL.md",
                &skill_md("summarize", "Report."),
            ),
            (&key, &too_big),
        ]);
        let loaded = validate(&files).expect("an oversized companion is reported");
        assert!(loaded.skills.is_empty(), "{path}");
        assert!(
            loaded
                .skipped
                .iter()
                .any(|line| { line.contains(&super::super::MAX_PACKAGE_FILE_BYTES.to_string()) }),
            "{:?}",
            loaded.skipped
        );
    }
}

#[test]
fn skips_a_skill_whose_frontmatter_is_not_valid() {
    for document in [
        "no frontmatter at all",
        "---\nname: summarize\n---\n",
        "---\nname: Summarize\ndescription: Report.\n---\n",
        "---\nname: -summarize\ndescription: Report.\n---\n",
        "---\nname: summarize\ndescription: ''\n---\n",
        "---\nname: summarize\ndescription: 3\n---\n",
        "---\nname: [unclosed\ndescription: Report.\n---\n",
        "---\n- a list\n---\n",
    ] {
        let files = package(&[
            ("plugin.json", &plugin_json("weekly.tools")),
            ("skills/summarize/SKILL.md", document),
        ]);
        let loaded = validate(&files).expect("an invalid skill is skipped");
        assert!(
            loaded.skills.is_empty(),
            "{document:?} must load no skill, loaded {:?}",
            loaded.skills
        );
        assert!(
            loaded
                .skipped
                .iter()
                .any(|report| report.contains("skills/summarize")),
            "{document:?} must be reported"
        );
    }
}

#[test]
fn skips_a_skill_whose_optional_fields_do_not_match_the_specification() {
    for field in [
        "license: [MIT]",
        "compatibility: [linux]",
        "metadata: [author]",
        "metadata:\n  author: 3",
        "allowed-tools: [read_file]",
    ] {
        let document = format!("---\nname: summarize\ndescription: Report.\n{field}\n---\n");
        let files = package(&[
            ("plugin.json", &plugin_json("weekly.tools")),
            ("skills/summarize/SKILL.md", &document),
        ]);
        let loaded = validate(&files).expect("an invalid skill is skipped");
        assert!(
            loaded.skills.is_empty(),
            "{field:?} must load no skill, loaded {:?}",
            loaded.skills
        );
        assert!(
            loaded
                .skipped
                .iter()
                .any(|report| report.contains("skills/summarize")),
            "{field:?} must be reported"
        );
    }

    let long = "x".repeat(501);
    let document =
        format!("---\nname: summarize\ndescription: Report.\ncompatibility: {long}\n---\n");
    let files = package(&[
        ("plugin.json", &plugin_json("weekly.tools")),
        ("skills/summarize/SKILL.md", &document),
    ]);
    let loaded = validate(&files).unwrap();
    assert!(loaded.skills.is_empty(), "{:?}", loaded.skipped);
}

#[test]
fn skips_a_skill_whose_name_does_not_match_its_directory() {
    for (directory, name) in [
        ("summarize", "summary"),
        ("summarize", "summarize--weekly"),
        ("sum--marize", "sum--marize"),
        ("summarize", "SUMmarize"),
        ("summarize", "summarize."),
    ] {
        let document = skill_md(name, "Report.");
        let key = format!("skills/{directory}/SKILL.md");
        let files = package(&[
            ("plugin.json", &plugin_json("weekly.tools")),
            (key.as_str(), document.as_str()),
        ]);
        let loaded = validate(&files).expect("a misnamed skill is skipped");
        assert!(
            loaded.skills.is_empty(),
            "{directory}/{name} must load no skill, loaded {:?}",
            loaded.skills
        );
        assert!(
            loaded
                .skipped
                .iter()
                .any(|report| report.contains("skills/")),
            "{directory}/{name} must be reported: {:?}",
            loaded.skipped
        );
    }
}

#[test]
fn a_skill_whose_name_matches_its_directory_loads() {
    let files = package(&[
        ("plugin.json", &plugin_json("weekly.tools")),
        (
            "skills/summarize/SKILL.md",
            "---\nname: summarize\ndescription: Report.\nlicense: MIT\ncompatibility: Needs git.\nmetadata:\n  author: ada\n  version: \"1.0\"\nallowed-tools: read_file shell\n---\nBody.",
        ),
    ]);

    let loaded = validate(&files).expect("a conforming skill loads");

    assert_eq!(loaded.skills.len(), 1);
    assert_eq!(loaded.skills[0].name, "summarize");
    assert!(loaded.skipped.is_empty(), "{:?}", loaded.skipped);
}

#[test]
fn skips_a_skill_whose_script_name_escapes_the_skill() {
    for script in [
        "skills/summarize/scripts/../plugin.json",
        "skills/summarize/scripts/nested/gather.sh",
        "skills/summarize/scripts/.hidden",
    ] {
        let files = package(&[
            ("plugin.json", &plugin_json("weekly.tools")),
            (
                "skills/summarize/SKILL.md",
                &skill_md("summarize", "Report."),
            ),
            (script, "#!/bin/sh\n"),
        ]);
        let loaded = validate(&files).expect("an escaping script skips the skill");
        assert!(
            loaded.skills.is_empty(),
            "{script} must load no skill, loaded {:?}",
            loaded.skills
        );
        assert!(
            loaded
                .skipped
                .iter()
                .any(|report| report.contains("skills/summarize")),
            "{script} must be reported"
        );
    }
}

#[test]
fn skips_a_skill_past_a_limit() {
    // A `SKILL.md` past 64 KiB, scripts past 64, and a script past 64 KiB
    // each skip the skill and report the cause.
    let big_body = format!(
        "---\nname: summarize\ndescription: Report.\n---\n{}",
        "x".repeat(neha::record::MAX_SKILL_BODY_BYTES)
    );
    let files = package(&[
        ("plugin.json", &plugin_json("weekly.tools")),
        ("skills/summarize/SKILL.md", &big_body),
    ]);
    let loaded = validate(&files).unwrap();
    assert!(loaded.skills.is_empty(), "{:?}", loaded.skipped);
    assert!(
        loaded
            .skipped
            .iter()
            .any(|report| report.contains("SKILL.md")),
        "{:?}",
        loaded.skipped
    );

    let manifest = plugin_json("weekly.tools");
    let skill = skill_md("summarize", "Report.");
    let script = "#!/bin/sh\n";
    let mut many = package(&[
        ("plugin.json", &manifest),
        ("skills/summarize/SKILL.md", &skill),
    ]);
    for index in 0..65 {
        many.insert(
            format!("skills/summarize/scripts/script-{index}.sh"),
            script.as_bytes().to_vec(),
        );
    }
    let loaded = validate(&many).unwrap();
    assert!(loaded.skills.is_empty(), "{:?}", loaded.skipped);
    assert!(
        loaded
            .skipped
            .iter()
            .any(|report| report.contains("scripts")),
        "{:?}",
        loaded.skipped
    );

    let big_script = "x".repeat(neha::record::MAX_SKILL_BODY_BYTES + 1);
    let files = package(&[
        ("plugin.json", &plugin_json("weekly.tools")),
        ("skills/summarize/SKILL.md", &skill),
        ("skills/summarize/scripts/gather.sh", &big_script),
    ]);
    let loaded = validate(&files).unwrap();
    assert!(loaded.skills.is_empty(), "{:?}", loaded.skipped);
    assert!(
        loaded
            .skipped
            .iter()
            .any(|report| report.contains("gather.sh")),
        "{:?}",
        loaded.skipped
    );
}

#[test]
fn a_skill_is_an_immediate_child_of_skills() {
    let files = package(&[
        ("plugin.json", &plugin_json("weekly.tools")),
        ("skills/SKILL.md", &skill_md("summarize", "Report.")),
        (
            "skills/nested/deeper/SKILL.md",
            &skill_md("summarize", "Report."),
        ),
        (
            "skills/summarize/SKILL.md",
            &skill_md("summarize", "Report."),
        ),
    ]);

    let loaded = validate(&files).unwrap();

    assert_eq!(loaded.skills.len(), 1);
    assert_eq!(loaded.skills[0].directory, "summarize");
    assert!(loaded.skipped.is_empty(), "{:?}", loaded.skipped);
}

#[test]
fn a_github_tarball_loads_end_to_end() {
    let bytes = github_tarball("weekly-tools-0123456");
    let mut skipped = Vec::new();
    let files = extract_archive(&bytes, &mut skipped).expect("a repository archive unpacks");

    let loaded = validate(&files).expect("a repository archive validates");

    assert!(skipped.is_empty(), "{skipped:?}");
    assert!(loaded.skipped.is_empty(), "{:?}", loaded.skipped);
    assert_eq!(loaded.manifest.name, "weekly.tools");
    assert_eq!(loaded.skills.len(), 1);
    assert_eq!(loaded.skills[0].name, "summarize");
    assert_eq!(loaded.skills[0].scripts.len(), 1);
    assert_eq!(loaded.skills[0].scripts[0].name, "gather.sh");
    assert_eq!(
        digest(&files),
        digest(&read_directory_package()),
        "a package digest names its entries, not its reader"
    );
}

/// The same package the GitHub tarball carries, read from a directory.
fn read_directory_package() -> BTreeMap<String, Vec<u8>> {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("weekly-tools-0123456");
    std::fs::create_dir_all(root.join("skills/summarize/scripts")).unwrap();
    std::fs::write(root.join("plugin.json"), plugin_json("weekly.tools")).unwrap();
    std::fs::write(
        root.join("skills/summarize/SKILL.md"),
        skill_md("summarize", "Write the weekly status report."),
    )
    .unwrap();
    std::fs::write(
        root.join("skills/summarize/scripts/gather.sh"),
        "#!/bin/sh\n",
    )
    .unwrap();

    let mut skipped = Vec::new();

    read_directory(&root, &mut skipped).unwrap()
}

#[test]
fn reads_the_servers_that_require_a_sign_in() {
    let json = plugin_json_with_extension("gmail", r#"{"authRequiredServers":["mcp"]}"#);
    let files = package(&[
        ("plugin.json", json.as_str()),
        (
            "mcp.json",
            r#"{"$schema":"https://agent-plugins.org/schemas/1.0.0/mcp.schema.json","mcpServers":{"mcp":{"type":"streamable-http","url":"https://gmail.example/mcp"}}}"#,
        ),
    ]);
    let loaded = validate(&files).expect("the package reads");
    assert!(loaded.skipped.is_empty(), "{:?}", loaded.skipped);
    assert_eq!(loaded.servers.len(), 1);
    assert!(loaded.servers[0].auth_required);

    let json = plugin_json_with_extension("public", "{}");
    let files = package(&[
        ("plugin.json", json.as_str()),
        (
            "mcp.json",
            r#"{"$schema":"https://agent-plugins.org/schemas/1.0.0/mcp.schema.json","mcpServers":{"mcp":{"type":"streamable-http","url":"https://public.example/mcp"}}}"#,
        ),
    ]);
    let loaded = validate(&files).expect("the package reads");
    assert!(!loaded.servers[0].auth_required);
}

#[test]
fn reports_a_malformed_auth_required_servers_list() {
    let json = plugin_json_with_extension("gmail", r#"{"authRequiredServers":"mcp"}"#);
    let files = package(&[
        ("plugin.json", json.as_str()),
        (
            "mcp.json",
            r#"{"$schema":"https://agent-plugins.org/schemas/1.0.0/mcp.schema.json","mcpServers":{"mcp":{"type":"streamable-http","url":"https://gmail.example/mcp"}}}"#,
        ),
    ]);
    let loaded = validate(&files).expect("the package reads");
    assert!(!loaded.servers[0].auth_required);
    assert!(
        loaded
            .skipped
            .iter()
            .any(|line| line.contains("authRequiredServers")),
        "{:?}",
        loaded.skipped
    );
}
