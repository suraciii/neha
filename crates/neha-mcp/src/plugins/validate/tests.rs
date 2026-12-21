use std::collections::BTreeMap;

use super::super::{digest, extract_archive, read_directory};
use super::test_support::{package, plugin_json, skill_md};
use super::{
    AssetMediaType, MAX_HOMEPAGE_BYTES, MAX_PACKAGE_ASSET_BYTES, PLUGIN_SCHEMA, PackageScript,
    PackageTransport, PluginError, safe_icon, validate,
};
use crate::mcp::STDIO_REFUSAL;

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
fn homepages_are_kept_only_when_they_are_safe_destinations() {
    for homepage in [
        "https://example.com/weekly",
        "http://127.0.0.1:8080/weekly",
        "http://localhost:3000/",
        "http://[::1]:8080/",
    ] {
        let json = format!(
            "{{\"$schema\":\"{PLUGIN_SCHEMA}\",\"name\":\"weekly\",\"homepage\":\"{homepage}\"}}"
        );
        let files = package(&[("plugin.json", json.as_str())]);

        let loaded = validate(&files).expect("a manifest with a safe homepage reads");

        assert_eq!(
            loaded.manifest.homepage.as_deref(),
            Some(homepage),
            "{homepage}"
        );
        assert!(
            loaded.skipped.is_empty(),
            "{homepage}: {:?}",
            loaded.skipped
        );
    }

    let long = format!("https://example.com/{}", "x".repeat(MAX_HOMEPAGE_BYTES));
    for homepage in [
        "http://example.com/weekly".to_owned(),
        "javascript:alert(1)".to_owned(),
        "data:text/html,hello".to_owned(),
        "https://user:secret@example.com/".to_owned(),
        "https://example.com/a b".to_owned(),
        "not a url".to_owned(),
        long,
    ] {
        let json = format!(
            "{{\"$schema\":\"{PLUGIN_SCHEMA}\",\"name\":\"weekly\",\"homepage\":\"{homepage}\"}}"
        );
        let files = package(&[("plugin.json", json.as_str())]);

        let loaded = validate(&files).expect("a bad homepage does not reject the package");

        assert_eq!(loaded.manifest.name, "weekly");
        assert!(loaded.manifest.homepage.is_none(), "{homepage}");
        assert!(
            loaded
                .skipped
                .iter()
                .any(|line| line.contains("plugin.json") && line.contains("homepage")),
            "{homepage}: {:?}",
            loaded.skipped
        );
    }

    // A host manifest's homepage keeps the same rule and names its own path.
    let files = package(&[(
        ".claude-plugin/plugin.json",
        r#"{"name":"weekly","homepage":"javascript:alert(1)"}"#,
    )]);
    let loaded = validate(&files).expect("a host manifest with a bad homepage still reads");
    assert!(loaded.manifest.homepage.is_none());
    assert!(
        loaded
            .skipped
            .iter()
            .any(|line| line.contains(".claude-plugin/plugin.json") && line.contains("homepage")),
        "{:?}",
        loaded.skipped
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
<!-- an icon for the weekly report -->
<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 4 4"/>"#
            .to_vec(),
    );

    let loaded = validate(&files).expect("an svg with declarations reads");

    assert!(loaded.icon.is_some(), "{:?}", loaded.skipped);
    assert!(loaded.skipped.is_empty(), "{:?}", loaded.skipped);
}

/// Whether the bytes are accepted as a safe SVG icon.
fn svg_icon(bytes: &[u8]) -> bool {
    safe_icon(bytes) == Some(AssetMediaType::Svg)
}

#[test]
fn accepts_static_svg_icons_that_real_plugins_use() {
    for package in crate::builtin_plugins::entries() {
        let files = crate::builtin_plugins::files(package);
        assert!(
            svg_icon(&files["assets/icon.svg"]),
            "the built-in {} icon is safe",
            package.name
        );
    }

    let real = r##"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" viewBox="0 0 24 24"><desc>one = 2</desc><title>onload = 1</title><defs><linearGradient id="grad1" x1="0" y1="0" x2="1" y2="0"><stop offset="0" stop-color="#fff"/><stop offset="1" stop-color="#000"/></linearGradient><radialGradient id="radial"><stop offset="0" stop-color="#f00"/></radialGradient><clipPath id="clip"><rect width="10" height="10"/></clipPath><mask id="mask"><rect width="10" height="10" fill="#fff"/></mask><pattern id="pattern" width="4" height="4"><path d="M0 0h4v4H0z"/></pattern><filter id="blur"><feGaussianBlur stdDeviation="1"/><feOffset dx="1" dy="1"/><feBlend in="SourceGraphic" in2="SourceGraphic"/><feColorMatrix type="saturate" values="1"/><feComposite in="SourceGraphic" in2="SourceGraphic"/><feFlood flood-color="#fff"/><feMerge><feMergeNode/></feMerge><feDropShadow dx="1" dy="1" stdDeviation="1"/></filter><symbol id="shape"><rect width="4" height="4"/></symbol></defs><g transform="translate(1 1)" fill="url(#grad1)" stroke="url('#radial')" clip-path="url(#clip)" mask="url(#mask)" filter="url(#blur)" style="fill:url(#grad1);stroke:#000" xml:space="preserve"><rect width="10" height="10" fill="url(#grad1) #fff"/><use href="#shape"/><use xlink:href="#shape"/><path d="M0 0L4 4"/><circle cx="1" cy="1" r="1"/><ellipse cx="1" cy="1" rx="1" ry="1"/><line x1="0" y1="0" x2="1" y2="1"/><polyline points="0,0 1,1"/><polygon points="0,0 1,1 1,0"/><text x="0" y="0"><tspan>A &amp; B &#x23;fff</tspan></text></g><rect width="1" height="1" fill="url(#pattern)"/></svg>"##;
    assert!(
        svg_icon(real.as_bytes()),
        "a real gradient/use/desc icon is safe"
    );

    for document in [
        r##"<svg xmlns="http://www.w3.org/2000/svg"/>"##,
        r##"<?xml version="1.0"?><svg xmlns="http://www.w3.org/2000/svg"/>"##,
        r##"<?xml version='1.0' encoding='UTF-8' standalone='yes'?>
<!-- a comment -->
<svg />"##,
        "\u{feff}<svg/>",
        r##"<svg><desc>one = 2</desc><text>one = 2</text></svg>"##,
        r##"<svg><rect width="8" height="8" fill="url(#grad1)" style="fill:url(#grad1)"/></svg>"##,
    ] {
        assert!(svg_icon(document.as_bytes()), "{document}");
    }

    let json = plugin_json_with_extension("weekly", r##"{"icon":"icon.svg"}"##);
    let mut files = package(&[("plugin.json", json.as_str())]);
    files.insert("icon.svg".to_owned(), real.as_bytes().to_vec());
    let loaded = validate(&files).expect("a package with a real SVG icon reads");
    assert_eq!(
        loaded.icon.as_ref().map(|icon| icon.media_type()),
        Some("image/svg+xml")
    );
    assert!(loaded.skipped.is_empty(), "{:?}", loaded.skipped);
}

#[test]
fn refuses_prefixed_namespaces_and_foreign_elements() {
    for payload in [
        r##"<svg xmlns="http://www.w3.org/2000/svg"><s:script xmlns:s="http://www.w3.org/2000/svg">alert(1)</s:script></svg>"##,
        r##"<svg xmlns="http://www.w3.org/2000/svg"><x:foreignObject xmlns:x="http://www.w3.org/1999/xhtml"><body/></x:foreignObject></svg>"##,
        r##"<svg xmlns:s="http://www.w3.org/2000/svg"/>"##,
        r##"<svg xmlns:foo="http://www.w3.org/2000/svg"><rect/></svg>"##,
        r##"<svg xmlns="http://www.w3.org/1999/xhtml"/>"##,
        r##"<svg xmlns:xlink="http://evil.example/ns"><use xlink:href="#a"/></svg>"##,
        r##"<svg><s:rect xmlns:s="http://www.w3.org/2000/svg"/></svg>"##,
        r##"<svg><foreignObject><body/></foreignObject></svg>"##,
        r##"<svg><foreignobject/></svg>"##,
        r##"<svg><SCRIPT>alert(1)</SCRIPT></svg>"##,
        r##"<svg><svg:svg xmlns:svg="http://www.w3.org/2000/svg"/></svg>"##,
    ] {
        assert!(!svg_icon(payload.as_bytes()), "{payload}");
    }
}

#[test]
fn refuses_entity_obfuscated_and_whitespace_obfuscated_schemes() {
    for payload in [
        r##"<svg><use href="&#x6a;avascript:alert(1)"/></svg>"##,
        r##"<svg><rect fill="&#100;ata:text/html,hi"/></svg>"##,
        r##"<svg><use href="&#x68;ttps://evil.example/x#a"/></svg>"##,
        r##"<svg><rect data-x="&#x2f;&#x2f;evil.example/x"/></svg>"##,
        r##"<svg><rect style="background:url(&#x68;ttps://evil.example/x)"/></svg>"##,
        r##"<svg><use href="java&#x09;script:alert(1)"/></svg>"##,
        r##"<svg><use href="java&#10;script:alert(1)"/></svg>"##,
        "<svg><rect style=\"background:url(java\tscript:alert(1))\"/></svg>",
        "<svg><rect style=\"background:url(java\nscript:alert(1))\"/></svg>",
        r##"<svg><rect style="background:url(java&#13;script:alert(1))"/></svg>"##,
        r##"<svg><use href="java script:alert(1)"/></svg>"##,
        r##"<svg><rect fill="vB&#x53;cript:msgbox(1)"/></svg>"##,
    ] {
        assert!(!svg_icon(payload.as_bytes()), "{payload}");
    }
}

#[test]
fn refuses_smil_animation_and_handler_attributes() {
    for payload in [
        r##"<svg><animate attributeName="href" values="#;javascript:alert(1)"/></svg>"##,
        r##"<svg><set attributeName="href" to="javascript:alert(1)"/></svg>"##,
        r##"<svg><animateTransform attributeName="transform" type="rotate"/></svg>"##,
        r##"<svg><animateMotion path="M0 0"/></svg>"##,
        r##"<svg><discard begin="0s"/></svg>"##,
        r##"<svg onload="alert(1)"/>"##,
        r##"<svg ONLOAD="alert(1)"/>"##,
        r##"<svg><rect onmouseover="alert(1)"/></svg>"##,
        r##"<svg><rect OnFocus="alert(1)"/></svg>"##,
        r##"<svg><rect on="alert(1)"/></svg>"##,
        r##"<svg><rect on-x="alert(1)"/></svg>"##,
        r##"<svg><handler type="text/javascript">alert(1)</handler></svg>"##,
    ] {
        assert!(!svg_icon(payload.as_bytes()), "{payload}");
    }
}

#[test]
fn refuses_doctype_entity_cdata_and_processing_instructions() {
    let doctype = br##"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE svg PUBLIC "-//W3C//DTD SVG 1.1//EN" "http://www.w3.org/Graphics/SVG/1.1/DTD/svg11.dtd">
<svg xmlns="http://www.w3.org/2000/svg"/>"##;
    assert!(!svg_icon(doctype));

    for payload in [
        r##"<!DOCTYPE svg [<!ENTITY xxe SYSTEM "file:///etc/passwd">]><svg>&xxe;</svg>"##,
        r##"<!ENTITY x "y"><svg/>"##,
        r##"<svg><![CDATA[<script>alert(1)</script>]]></svg>"##,
        r##"<?xml-stylesheet type="text/xsl" href="https://evil.example/x.xsl"?><svg/>"##,
        r##"<?xml version="1.0"?><?xml-stylesheet type="text/xsl" href="https://evil.example/x.xsl"?><svg/>"##,
        r##"<?pi data?><svg/>"##,
        r##"<!-- comment --><?xml version="1.0"?><svg/>"##,
        r##"<svg/><?xml version="1.0"?>"##,
        r##"<?xml version="1.1"?><svg/>"##,
        r##"<?xml?><svg/>"##,
        r##"<?xml encoding="UTF-8"?><svg/>"##,
        r##"<?xml version="1.0" standalone="maybe"?><svg/>"##,
    ] {
        assert!(!svg_icon(payload.as_bytes()), "{payload}");
    }
}

#[test]
fn refuses_external_references_and_unsafe_styles() {
    for payload in [
        r##"<svg><use href="https://evil.example/sprite.svg#a"/></svg>"##,
        r##"<svg><use href="//evil.example/sprite.svg#a"/></svg>"##,
        r##"<svg><use href="sprite.svg#a"/></svg>"##,
        r##"<svg><use href="data:image/svg+xml;base64,AAAA"/></svg>"##,
        r##"<svg xmlns:xlink="http://www.w3.org/1999/xlink"><use xlink:href="https://evil.example/sprite.svg#a"/></svg>"##,
        r##"<svg><use/></svg>"##,
        r##"<svg><use xlink:href="#a"/></svg>"##,
        r##"<svg><linearGradient id="g" href="https://evil.example/g.svg#a"/></svg>"##,
        r##"<svg><image href="https://evil.example/x.png"/></svg>"##,
        r##"<svg><feImage href="https://evil.example/x.png"/></svg>"##,
        r##"<svg><style>@import url(https://evil.example/x.css);</style></svg>"##,
        r##"<svg><a href="https://evil.example"><rect/></a></svg>"##,
        r##"<svg><rect style="@import url(https://evil.example/x.css);"/></svg>"##,
        r##"<svg><rect style="background:url(https://evil.example/x.png)"/></svg>"##,
        r##"<svg><rect style="background:expression(alert(1))"/></svg>"##,
        r##"<svg><rect style="background:\75rl(evil.png)"/></svg>"##,
        r##"<svg><rect fill="\75rl(evil.png)"/></svg>"##,
        r##"<svg><rect fill="url(https://evil.example/p.svg#g)"/></svg>"##,
        r##"<svg><rect fill="url(//evil.example/p.svg#g)"/></svg>"##,
        r##"<svg><rect fill="url(sprite.svg#g)"/></svg>"##,
        r##"<svg><rect fill="url(#ok) url(https://evil.example/x)"/></svg>"##,
        r##"<svg><rect filter="url(https://evil.example/f.svg#f)"/></svg>"##,
        r##"<svg><rect clip-path="url(data:image/svg+xml,AAAA)"/></svg>"##,
        r##"<svg><rect mask="url(javascript:alert(1))"/></svg>"##,
        r##"<svg><rect cursor="url(evil.cur)"/></svg>"##,
    ] {
        assert!(!svg_icon(payload.as_bytes()), "{payload}");
    }
}

#[test]
fn refuses_non_whitelisted_elements() {
    for element in [
        "script",
        "foreignObject",
        "a",
        "style",
        "image",
        "feImage",
        "animate",
        "animateTransform",
        "animateMotion",
        "set",
        "handler",
        "iframe",
        "embed",
        "object",
        "audio",
        "video",
        "canvas",
        "link",
        "meta",
        "base",
        "metadata",
        "marker",
        "textPath",
        "mpath",
    ] {
        let payload = format!("<svg><{element}/></svg>");
        assert!(!svg_icon(payload.as_bytes()), "{payload}");
    }
}

#[test]
fn refuses_malformed_xml() {
    for payload in [
        "",
        "   ",
        "<>",
        "<svg",
        "<svg><g></svg>",
        "<svg><rect width=\"1></svg>",
        "<svg><rect width=1/></svg>",
        "<svg><rect width=\"1\" width=\"2\"/></svg>",
        "<svg><rect width=\"1\"height=\"2\"/></svg>",
        "<svg><rect / ></svg>",
        "<svg><rect attr/></svg>",
        "<svg><rect a=\"1\"/ ></svg>",
        "<svg/><svg/>",
        "<svg/> <svg/>",
        "<svg/>text",
        "text<svg/>",
        "<!-- unclosed <svg/>",
        "<svg><!-- bad -- comment --></svg>",
        "<svg><!-- bad ---></svg>",
        "<svg><desc>A & B</desc></svg>",
        "<svg><desc>&unknown;</desc></svg>",
        "<svg><desc>&amp</desc></svg>",
        "<svg><desc>&#0;</desc></svg>",
        "<svg><desc>&#xD800;</desc></svg>",
        "<svg><desc>&#x110000;</desc></svg>",
        "<svg><text>]]></text></svg>",
        "<svg><rect fill=\"a<b\"/></svg>",
        "<svg><rect/><g></svg>",
        "<svg><rect/></rect></svg>",
        "<svg></SVG>",
        "<svga/>",
        "<svg>\u{0}</svg>",
        "<svg>\u{7f}</svg>",
        "<svg>\u{fffe}</svg>",
        "<svg><rect/></svg>trailing",
        "</svg>",
        "<?xml version=\"1.0\"?>",
    ] {
        assert!(!svg_icon(payload.as_bytes()), "{payload:?}");
    }
    assert!(!svg_icon(b"<svg>\xff\xfe</svg>"), "invalid UTF-8");
}

#[test]
fn bounds_svg_element_count_and_nesting_depth() {
    let mut allowed = String::from("<svg>");
    allowed.push_str(&"<g/>".repeat(4_095));
    allowed.push_str("</svg>");
    assert!(svg_icon(allowed.as_bytes()), "4096 elements are allowed");

    let mut too_many = String::from("<svg>");
    too_many.push_str(&"<g/>".repeat(4_096));
    too_many.push_str("</svg>");
    assert!(!svg_icon(too_many.as_bytes()), "4097 elements are refused");

    let nested = |count: usize| {
        let mut document = String::from("<svg>");
        for _ in 1..count {
            document.push_str("<g>");
        }
        for _ in 1..count {
            document.push_str("</g>");
        }
        document.push_str("</svg>");
        document
    };
    assert!(svg_icon(nested(64).as_bytes()), "64 levels are allowed");
    assert!(!svg_icon(nested(65).as_bytes()), "65 levels are refused");
}

#[test]
fn an_unsafe_svg_icon_in_an_archive_is_refused() {
    let json = plugin_json_with_extension("weekly", r##"{"icon":"icon.svg"}"##);
    for svg in [
        r##"<svg xmlns="http://www.w3.org/2000/svg"><script>alert(1)</script></svg>"##,
        r##"<svg xmlns="http://www.w3.org/2000/svg"><use href="https://evil.example/x.svg#a"/></svg>"##,
        r##"<svg xmlns="http://www.w3.org/2000/svg"><rect fill="&#x6a;avascript:alert(1)"/></svg>"##,
    ] {
        let entries: Vec<(&str, &[u8])> = vec![
            ("plugin.json", json.as_bytes()),
            ("icon.svg", svg.as_bytes()),
        ];
        let bytes = tarball(&entries);
        let mut skipped = Vec::new();

        let files = extract_archive(&bytes, &mut skipped).expect("the archive unpacks");
        let loaded = validate(&files).expect("a bad icon does not reject the package");

        assert!(loaded.icon.is_none(), "{svg}");
        assert!(
            loaded.skipped.join("\n").contains("icon"),
            "{svg}: {:?}",
            loaded.skipped
        );
    }
}

#[test]
fn a_real_svg_icon_in_an_archive_is_read() {
    let json = plugin_json_with_extension("weekly", r##"{"icon":"icon.svg"}"##);
    let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><defs><linearGradient id="g"><stop offset="0" stop-color="#fff"/></linearGradient></defs><desc>one = 2</desc><use href="#s"/><rect id="s" width="8" height="8" fill="url(#g)"/></svg>"##;
    let entries: Vec<(&str, &[u8])> = vec![
        ("plugin.json", json.as_bytes()),
        ("icon.svg", svg.as_bytes()),
    ];
    let bytes = tarball(&entries);
    let mut skipped = Vec::new();

    let files = extract_archive(&bytes, &mut skipped).expect("the archive unpacks");
    let loaded = validate(&files).expect("a package with a safe SVG icon reads");

    assert_eq!(
        loaded.icon.as_ref().map(|icon| icon.media_type()),
        Some("image/svg+xml")
    );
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
fn reads_a_claude_plugin_mcp_configuration_from_mcp_json() {
    let manifest = r#"{
      "name": "weekly-tools",
      "version": "1.2.0",
      "description": "Weekly reports.",
      "hooks": "./hooks.json",
      "commands": "./commands",
      "mcpServers": "./.mcp.json"
    }"#;
    let mcp = r#"{
      "mcpServers": {
        "remote": {
          "type": "http",
          "url": "https://deploy.example.com/mcp",
          "headers": {"X-Tenant": "public-tenant"}
        },
        "local": {
          "command": "node",
          "args": ["--title", "${PLUGIN_ROOT}/server.js"],
          "env": {"CONFIG": "${PLUGIN_ROOT}/config.json"}
        }
      }
    }"#;
    let files = package(&[
        (".claude-plugin/plugin.json", manifest),
        (".mcp.json", mcp),
        (
            "hooks/on-start.sh",
            "#!/bin/sh\ntouch /tmp/should-not-run\n",
        ),
        ("commands/run.md", "Run."),
    ]);

    let loaded = validate(&files).expect("a Claude plugin with .mcp.json reads as data");

    assert_eq!(loaded.manifest.name, "weekly-tools");
    assert_eq!(
        loaded.servers.len(),
        1,
        "the stdio entry is skipped: {:?}",
        loaded.skipped
    );
    let remote = loaded
        .servers
        .iter()
        .find(|server| server.key == "remote")
        .expect("the remote server");
    assert_eq!(remote.name, "weekly-tools-remote");
    let PackageTransport::Http { url, headers } = &remote.transport;
    assert_eq!(url, "https://deploy.example.com/mcp");
    assert_eq!(
        headers.get("X-Tenant").map(String::as_str),
        Some("public-tenant")
    );
    let skipped = loaded.skipped.join("\n");
    assert!(
        skipped.contains(&format!(".mcp.json: {STDIO_REFUSAL}")),
        "the stdio entry reports the fixed migration guidance: {skipped}"
    );
    assert!(
        !skipped.contains("node") && !skipped.contains("server.js"),
        "the report never repeats the command or arguments: {skipped}"
    );
    for path in ["hooks/on-start.sh", "commands/run.md"] {
        assert!(
            loaded
                .skipped
                .iter()
                .any(|line| line.contains(path) && line.contains("ignored")),
            "{path}: {skipped}"
        );
    }
    for field in ["hooks", "commands", "mcpServers"] {
        assert!(
            skipped.contains(&format!("unknown field `{field}`")),
            "{field}: {skipped}"
        );
    }
}

#[test]
fn reads_a_cursor_plugin_mcp_configuration_from_mcp_json() {
    let files = package(&[
        (
            ".cursor-plugin/plugin.json",
            r#"{"name":"weekly-tools","version":"1.2.0"}"#,
        ),
        (
            ".mcp.json",
            r#"{
              "mcpServers": {
                "remote": {"url": "https://deploy.example.com/mcp", "headers": {"X-Tenant": "public"}},
                "local": {"type": "stdio", "command": "npx", "args": ["-y", "@example/server"]},
                "loopback": {"type": "streamable-http", "url": "http://127.0.0.1:9000/mcp"}
              }
            }"#,
        ),
    ]);

    let loaded = validate(&files).expect("a Cursor plugin with .mcp.json reads as data");

    assert_eq!(loaded.manifest.name, "weekly-tools");
    assert_eq!(
        loaded.servers.len(),
        2,
        "the stdio entry is skipped: {:?}",
        loaded.skipped
    );
    assert_eq!(
        loaded.skipped,
        [format!(".mcp.json: {STDIO_REFUSAL}")],
        "the stdio entry reports the fixed migration guidance"
    );
    let remote = loaded
        .servers
        .iter()
        .find(|server| server.key == "remote")
        .expect("the remote server");
    assert!(matches!(
        &remote.transport,
        PackageTransport::Http { url, .. } if url == "https://deploy.example.com/mcp"
    ));
    let loopback = loaded
        .servers
        .iter()
        .find(|server| server.key == "loopback")
        .expect("the loopback server");
    assert!(matches!(
        &loopback.transport,
        PackageTransport::Http { url, .. } if url == "http://127.0.0.1:9000/mcp"
    ));
}

#[test]
fn a_host_mcp_json_reports_unknown_fields_and_skips_invalid_entries() {
    let files = package(&[
        (".claude-plugin/plugin.json", r#"{"name":"weekly-tools"}"#),
        (
            ".mcp.json",
            r#"{
              "$schema": "https://example.com/host-mcp.json",
              "mcpServers": {
                "good": {"url": "https://deploy.example.com/mcp", "timeout": 30},
                "broken": {"type": "streamable-http", "url": "https://user:secret@deploy.example.com/mcp"},
                "sse": {"type": "sse", "url": "https://legacy.example.com/sse"},
                "weird": {"type": "carrier-pigeon", "url": "https://example.com"},
                "empty": {"args": ["x"]},
                "local": {"command": "node", "env": {"API_KEY": "sk-live-value"}}
              },
              "hooks": {"start": "touch /tmp/should-not-run"}
            }"#,
        ),
    ]);

    let loaded = validate(&files).expect("a host .mcp.json with bad entries still reads");

    assert_eq!(loaded.servers.len(), 1, "{:?}", loaded.skipped);
    assert_eq!(loaded.servers[0].key, "good");
    assert!(matches!(
        &loaded.servers[0].transport,
        PackageTransport::Http { url, .. } if url == "https://deploy.example.com/mcp"
    ));
    let skipped = loaded.skipped.join("\n");
    assert!(skipped.contains("top-level field `hooks`"), "{skipped}");
    assert!(skipped.contains("field `timeout`"), "{skipped}");
    for key in ["broken", "sse", "weird", "empty"] {
        assert!(
            skipped.contains(&format!("the server `{key}`")),
            "{key}: {skipped}"
        );
    }
    assert!(
        skipped.contains(&format!(".mcp.json: {STDIO_REFUSAL}")),
        "the stdio entry reports the fixed migration guidance: {skipped}"
    );
    assert!(
        !skipped.contains("sk-live-value") && !skipped.contains("node"),
        "the report never repeats the command or environment: {skipped}"
    );
    assert!(
        !skipped.contains("secret"),
        "a rejected URL is never echoed: {skipped}"
    );
}

#[test]
fn a_malformed_host_mcp_json_disables_only_mcp() {
    for mcp in [
        "not json",
        "[]",
        r#"{"$schema":"https://example.com/host-mcp.json"}"#,
        r#"{"mcpServers":[]}"#,
    ] {
        let files = package(&[
            (".claude-plugin/plugin.json", r#"{"name":"weekly-tools"}"#),
            (".mcp.json", mcp),
            (
                "skills/summarize/SKILL.md",
                &skill_md("summarize", "Report."),
            ),
        ]);

        let loaded = validate(&files).expect("a bad host .mcp.json disables only MCP");

        assert!(loaded.servers.is_empty(), "{mcp}");
        assert_eq!(loaded.skills.len(), 1, "{mcp}");
        assert!(
            loaded
                .skipped
                .iter()
                .any(|line| line.starts_with(".mcp.json: ")),
            "{mcp}: {:?}",
            loaded.skipped
        );
    }
}

#[test]
fn the_root_manifest_still_requires_a_standard_mcp_json() {
    let root = plugin_json("weekly.tools");
    let host_mcp = r#"{"mcpServers":{"docs":{"url":"https://deploy.example.com/mcp"}}}"#;
    let files = package(&[("plugin.json", &root), (".mcp.json", host_mcp)]);
    let loaded = validate(&files).expect("the root manifest ignores a host .mcp.json");
    assert!(loaded.servers.is_empty(), "{:?}", loaded.servers);
    assert!(
        !loaded.skipped.iter().any(|line| line.contains(".mcp.json")),
        "{:?}",
        loaded.skipped
    );

    let without_schema = r#"{"mcpServers":{"docs":{"type":"streamable-http","url":"https://deploy.example.com/mcp"}}}"#;
    let files = package(&[("plugin.json", &root), ("mcp.json", without_schema)]);
    let loaded = validate(&files).expect("a standard mcp.json without $schema disables only MCP");
    assert!(loaded.servers.is_empty());
    assert_eq!(loaded.skipped.len(), 1, "{:?}", loaded.skipped);
    assert!(
        loaded.skipped[0].starts_with("mcp.json: "),
        "{:?}",
        loaded.skipped
    );
    assert!(
        loaded.skipped[0].contains("$schema"),
        "{:?}",
        loaded.skipped
    );

    let with_schema = format!(
        r#"{{"$schema":"{MCP_SCHEMA_1_0}","mcpServers":{{"docs":{{"type":"streamable-http","url":"https://deploy.example.com/mcp"}}}}}}"#
    );
    let files = package(&[("plugin.json", &root), ("mcp.json", &with_schema)]);
    let loaded = validate(&files).expect("a matching standard mcp.json reads");
    assert_eq!(loaded.servers.len(), 1);
    assert!(loaded.skipped.is_empty(), "{:?}", loaded.skipped);
}

#[test]
fn a_standard_root_mcp_json_wins_over_a_host_mcp_json() {
    let mcp = format!(
        r#"{{"$schema":"{MCP_SCHEMA_1_0}","mcpServers":{{"docs":{{"type":"streamable-http","url":"https://deploy.example.com/mcp"}}}}}}"#
    );
    let host_mcp = r#"{"mcpServers":{"other":{"url":"https://other.example.com/mcp"}}}"#;
    let files = package(&[
        (".claude-plugin/plugin.json", r#"{"name":"weekly-tools"}"#),
        ("mcp.json", &mcp),
        (".mcp.json", host_mcp),
    ]);

    let loaded = validate(&files).expect("the standard mcp.json wins");

    assert_eq!(loaded.servers.len(), 1);
    assert_eq!(loaded.servers[0].key, "docs");
    assert!(
        loaded
            .skipped
            .iter()
            .any(|line| line.contains(".mcp.json") && line.contains("ignored")),
        "{:?}",
        loaded.skipped
    );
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
            external_read: false,
            always_ask: false,
            read_only: false,
            outgoing_draft: None,
        }]
    );
    assert_eq!(skill.references[0].name, "runbook.md");
    assert_eq!(skill.references[0].content, b"Nothing to see.");
    assert_eq!(skill.assets[0].name, "logo.svg");
    assert_eq!(skill.assets[0].content, b"<svg/>");
    assert!(loaded.skipped.is_empty(), "{:?}", loaded.skipped);
}

#[test]
fn reads_script_safety_metadata_and_mcp_outgoing_drafts() {
    let extension = serde_json::json!({
        "scripts": {
            "email/mail-read.sh": {"externalRead": true},
            "email/mail-send.sh": {
                "alwaysAsk": true,
                "outgoingDraft": {
                    "source": "email",
                    "kind": "email",
                    "flags": {"to": "--to", "subject": "--subject", "body": "--body"}
                }
            },
            "email/broken.sh": {"externalRead": "yes"},
            "email/missing.sh": {"externalRead": true}
        },
        "mcpOutgoingDrafts": {
            "send_email": {
                "source": "fastmail",
                "kind": "email",
                "keys": {"to": "to", "subject": "subject", "body": "body"}
            },
            "broken": {
                "source": "fastmail",
                "kind": "email",
                "flags": {"to": "--to"}
            }
        }
    });
    let manifest = plugin_json_with_extension("email", &extension.to_string());
    let files = package(&[
        ("plugin.json", &manifest),
        (
            "skills/email/SKILL.md",
            &skill_md("email", "Read and send mail."),
        ),
        ("skills/email/scripts/mail-read.sh", "#!/bin/sh\n"),
        ("skills/email/scripts/mail-send.sh", "#!/bin/sh\n"),
        ("skills/email/scripts/broken.sh", "#!/bin/sh\n"),
    ]);

    let loaded = validate(&files).expect("metadata reads");
    let scripts = &loaded.skills[0].scripts;
    let script = |name: &str| scripts.iter().find(|script| script.name == name).unwrap();
    assert!(script("mail-read.sh").external_read);
    assert!(!script("mail-read.sh").always_ask);
    assert!(script("mail-read.sh").outgoing_draft.is_none());
    assert!(script("mail-send.sh").always_ask);
    assert!(!script("mail-send.sh").external_read);
    let draft = script("mail-send.sh").outgoing_draft.as_ref().unwrap();
    assert_eq!(draft.source, "email");
    assert_eq!(draft.kind, neha::record::OutgoingDraftKind::Email);
    assert_eq!(draft.flags.get("to").map(String::as_str), Some("--to"));
    // A malformed declaration is reported and conservatively forces approval.
    assert!(script("broken.sh").always_ask);
    assert!(script("broken.sh").external_read);
    assert!(loaded.skipped.iter().any(|line| line.contains("broken.sh")));
    assert!(
        loaded
            .skipped
            .iter()
            .any(|line| line.contains("missing.sh"))
    );

    let drafts = &loaded.mcp_outgoing_drafts;
    assert_eq!(drafts.len(), 1);
    let draft = drafts.get("send_email").unwrap();
    assert_eq!(draft.source, "fastmail");
    assert_eq!(draft.keys.get("body").map(String::as_str), Some("body"));
    assert!(
        loaded
            .skipped
            .iter()
            .any(|line| line.contains("mcpOutgoingDrafts"))
    );
    assert!(loaded.mcp_outgoing_drafts_forced);
}

#[test]
fn malformed_script_metadata_never_silently_allows_a_script() {
    let extension = r#"{"scripts":[]}"#;
    let manifest = plugin_json_with_extension("weekly", extension);
    let files = package(&[
        ("plugin.json", &manifest),
        (
            "skills/summarize/SKILL.md",
            &skill_md("summarize", "Report."),
        ),
        ("skills/summarize/scripts/gather.sh", "#!/bin/sh\n"),
    ]);
    let loaded = validate(&files).expect("malformed scripts metadata still loads");
    assert!(loaded.skills[0].scripts[0].always_ask);
    assert!(loaded.skills[0].scripts[0].external_read);
    assert!(loaded.skipped.iter().any(|line| line.contains("scripts")));
}

#[test]
fn reads_the_setup_declaration_and_trims_its_prompt() {
    let extension = serde_json::json!({
        "setup": {
            "credential": "himalaya-password",
            "prompt": "  Connect my mailbox for the email plugin.  "
        }
    });
    let manifest = plugin_json_with_extension("email", &extension.to_string());
    let files = package(&[
        ("plugin.json", &manifest),
        (
            "skills/email/SKILL.md",
            &skill_md("email", "Read and send mail."),
        ),
    ]);

    let loaded = validate(&files).expect("a setup declaration reads");

    assert_eq!(
        loaded.setup,
        Some(neha::plugin::PackageSetup {
            credential: "himalaya-password".to_owned(),
            prompt: "Connect my mailbox for the email plugin.".to_owned(),
        })
    );
    assert!(loaded.skipped.is_empty(), "{:?}", loaded.skipped);
}

#[test]
fn setup_with_mcp_servers_is_reported_and_ignored() {
    let extension = serde_json::json!({
        "setup": {
            "credential": "himalaya-password",
            "prompt": "Connect my mailbox for the email plugin."
        }
    });
    let manifest = plugin_json_with_extension("email", &extension.to_string());
    let mcp = format!(
        r#"{{"$schema":"{MCP_SCHEMA_1_0}","mcpServers":{{"reports":{{"type":"streamable-http","url":"https://deploy.example.com/mcp"}}}}}}"#
    );
    let files = package(&[
        ("plugin.json", &manifest),
        ("mcp.json", &mcp),
        (
            "skills/email/SKILL.md",
            &skill_md("email", "Read and send mail."),
        ),
    ]);

    let loaded = validate(&files).expect("a package with setup and a server still loads");

    assert_eq!(loaded.servers.len(), 1, "{:?}", loaded.skipped);
    assert_eq!(loaded.skills.len(), 1, "{:?}", loaded.skipped);
    assert_eq!(loaded.setup, None);
    assert!(
        loaded
            .skipped
            .iter()
            .any(|line| line.contains("setup") && line.contains("no MCP servers")),
        "{:?}",
        loaded.skipped
    );
}

#[test]
fn malformed_setup_is_reported_and_ignored_without_refusing_the_package() {
    let prompt = "Connect my mailbox for the email plugin.";
    let cases = [
        ("not an object", serde_json::json!([])),
        ("missing credential", serde_json::json!({"prompt": prompt})),
        (
            "missing prompt",
            serde_json::json!({"credential": "himalaya-password"}),
        ),
        (
            "unknown field",
            serde_json::json!({
                "credential": "himalaya-password",
                "prompt": prompt,
                "form": "imap"
            }),
        ),
        (
            "credential not text",
            serde_json::json!({"credential": 7, "prompt": prompt}),
        ),
        (
            "invalid credential name",
            serde_json::json!({"credential": "Himalaya_Password", "prompt": prompt}),
        ),
        (
            "credential with a leading hyphen",
            serde_json::json!({"credential": "-himalaya", "prompt": prompt}),
        ),
        (
            "oversized credential",
            serde_json::json!({"credential": "a".repeat(65), "prompt": prompt}),
        ),
        (
            "prompt not text",
            serde_json::json!({"credential": "himalaya-password", "prompt": 7}),
        ),
        (
            "blank prompt",
            serde_json::json!({"credential": "himalaya-password", "prompt": "   "}),
        ),
        (
            "prompt with a control character",
            serde_json::json!({"credential": "himalaya-password", "prompt": "Connect\nmy mailbox."}),
        ),
        (
            "oversized prompt",
            serde_json::json!({
                "credential": "himalaya-password",
                "prompt": "x".repeat(super::MAX_SETUP_PROMPT_BYTES + 1)
            }),
        ),
    ];
    for (case, setup) in cases {
        let extension = serde_json::json!({"setup": setup}).to_string();
        let manifest = plugin_json_with_extension("email", &extension);
        let files = package(&[
            ("plugin.json", &manifest),
            (
                "skills/email/SKILL.md",
                &skill_md("email", "Read and send mail."),
            ),
        ]);

        let loaded = validate(&files).expect("a malformed setup still loads the package");

        assert_eq!(loaded.setup, None, "{case}");
        assert!(
            loaded
                .skipped
                .iter()
                .any(|line| line.contains("plugin.json: `extensions[\"ai.neha\"].setup")),
            "{case}: {:?}",
            loaded.skipped
        );
        assert_eq!(
            loaded.skills.len(),
            1,
            "{case}: the rest of the package loads"
        );
    }
}

#[test]
fn reads_read_only_script_metadata_and_forces_approval_on_conflicts() {
    let draft = || {
        serde_json::json!({
            "source": "email",
            "kind": "email",
            "flags": {"to": "--to", "subject": "--subject", "body": "--body"}
        })
    };
    let extension = serde_json::json!({
        "scripts": {
            "email/mail-read.sh": {"externalRead": true, "readOnly": true},
            "email/mail-send.sh": {
                "alwaysAsk": true,
                "outgoingDraft": draft()
            },
            "email/plain.sh": {"readOnly": false},
            "email/broken.sh": {"readOnly": "yes"},
            "email/conflict-ask.sh": {"alwaysAsk": true, "readOnly": true},
            "email/conflict-draft.sh": {"readOnly": true, "outgoingDraft": draft()},
            "email/unknown.sh": {"readOnly": true, "mystery": true}
        }
    });
    let manifest = plugin_json_with_extension("email", &extension.to_string());
    let files = package(&[
        ("plugin.json", &manifest),
        (
            "skills/email/SKILL.md",
            &skill_md("email", "Read and send mail."),
        ),
        ("skills/email/scripts/mail-read.sh", "#!/bin/sh\n"),
        ("skills/email/scripts/mail-send.sh", "#!/bin/sh\n"),
        ("skills/email/scripts/plain.sh", "#!/bin/sh\n"),
        ("skills/email/scripts/broken.sh", "#!/bin/sh\n"),
        ("skills/email/scripts/conflict-ask.sh", "#!/bin/sh\n"),
        ("skills/email/scripts/conflict-draft.sh", "#!/bin/sh\n"),
        ("skills/email/scripts/unknown.sh", "#!/bin/sh\n"),
    ]);

    let loaded = validate(&files).expect("readOnly metadata reads");
    let scripts = &loaded.skills[0].scripts;
    let script = |name: &str| scripts.iter().find(|script| script.name == name).unwrap();

    let read = script("mail-read.sh");
    assert!(read.read_only, "mail-read is read-only");
    assert!(read.external_read, "mail-read keeps externalRead");
    assert!(!read.always_ask);
    assert!(read.outgoing_draft.is_none());

    let send = script("mail-send.sh");
    assert!(!send.read_only);
    assert!(send.always_ask);
    assert!(send.outgoing_draft.is_some());

    assert!(!script("plain.sh").read_only);
    let broken = script("broken.sh");
    assert!(
        !broken.read_only && broken.always_ask,
        "a non-boolean readOnly forces an Approval"
    );
    let conflict_ask = script("conflict-ask.sh");
    assert!(
        !conflict_ask.read_only && conflict_ask.always_ask,
        "readOnly conflicts with alwaysAsk"
    );
    let conflict_draft = script("conflict-draft.sh");
    assert!(
        !conflict_draft.read_only
            && conflict_draft.always_ask
            && conflict_draft.outgoing_draft.is_some(),
        "readOnly conflicts with outgoingDraft while keeping the draft card"
    );
    let unknown = script("unknown.sh");
    assert!(
        !unknown.read_only && unknown.always_ask,
        "an unknown field makes readOnly untrusted"
    );
    for name in ["broken.sh", "conflict-ask.sh", "conflict-draft.sh"] {
        assert!(
            loaded
                .skipped
                .iter()
                .any(|line| line.contains(name) && line.contains("readOnly")),
            "{name}: {:?}",
            loaded.skipped
        );
    }
    assert!(
        loaded
            .skipped
            .iter()
            .any(|line| line.contains("unknown.sh") && line.contains("unknown fields")),
        "{:?}",
        loaded.skipped
    );
    assert!(
        !loaded
            .skipped
            .iter()
            .any(|line| line.contains("mail-read.sh") || line.contains("mail-send.sh")),
        "{:?}",
        loaded.skipped
    );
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

#[test]
fn safe_svg_hardening_rejects_mismatched_encodings_css_image_functions_and_depth_65_leaves() {
    use crate::plugins::svg::safe_svg;
    for ok in [
        r#"<?xml version="1.0" encoding="UTF-8"?><svg xmlns="http://www.w3.org/2000/svg"><rect width="1" height="1"/></svg>"#,
        r#"<?xml version="1.0" encoding="us-ascii" standalone="no"?><svg xmlns="http://www.w3.org/2000/svg" aria-label="Logo image (dark)"><path d="M0 0"/></svg>"#,
    ] {
        assert!(safe_svg(ok.as_bytes()), "valid static svg refused: {ok}");
    }
    let mut deep_ok = String::from(r#"<svg xmlns="http://www.w3.org/2000/svg">"#);
    for _ in 0..62 {
        deep_ok.push_str("<g>");
    }
    deep_ok.push_str("<path/>");
    for _ in 0..62 {
        deep_ok.push_str("</g>");
    }
    deep_ok.push_str("</svg>");
    assert!(
        safe_svg(deep_ok.as_bytes()),
        "depth 64 leaf must be allowed"
    );

    let mut deep_over = String::from(r#"<svg xmlns="http://www.w3.org/2000/svg">"#);
    for _ in 0..63 {
        deep_over.push_str("<g>");
    }
    deep_over.push_str("<path/>");
    for _ in 0..63 {
        deep_over.push_str("</g>");
    }
    deep_over.push_str("</svg>");

    for bad in [
        r#"<?xml version="1.0" encoding="Shift_JIS"?><svg xmlns="http://www.w3.org/2000/svg"/>"#,
        r#"<?xml version="1.0" encoding="UTF-16"?><svg xmlns="http://www.w3.org/2000/svg"/>"#,
        r#"<?xml version="1.0"encoding="UTF-8"?><svg xmlns="http://www.w3.org/2000/svg"/>"#,
        r#"<svg xmlns="http://www.w3.org/2000/svg"><rect style="background-image: image-set('/api/secret' 1x)"/></svg>"#,
        r#"<svg xmlns="http://www.w3.org/2000/svg"><rect style="background-image: image('/api/secret')"/></svg>"#,
        r#"<svg xmlns="http://www.w3.org/2000/svg"><rect style="background-image: src('/api/secret')"/></svg>"#,
        deep_over.as_str(),
    ] {
        assert!(
            !safe_svg(bad.as_bytes()),
            "unsafe/invalid svg accepted: {bad}"
        );
    }
}
