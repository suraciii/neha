//! The official package directory compiled into the Space.
//!
//! These packages are data, not fetched indexes: the manifest, MCP endpoint,
//! and icon of every package are embedded in the binary. Installing one still
//! follows the ordinary package read, validation, pinning, and record path.

use std::collections::BTreeMap;
use std::sync::LazyLock;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;

/// The URL that names the built-in official directory.
pub const OFFICIAL: &str = "builtin://official";

/// One package in the built-in official directory.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BuiltinPackage {
    /// The directory and manifest name.
    pub name: &'static str,
    /// The package version.
    pub version: &'static str,
    /// One sentence shown in Browse.
    pub description: &'static str,
    /// The shelf Browse files it under.
    pub category: &'static str,
    /// The words Browse searches.
    pub keywords: &'static [&'static str],
    /// The icon as a data URL, or empty when the package carries none.
    pub icon: String,
    /// Every package file, by package-relative path.
    pub files: &'static [(&'static str, &'static [u8])],
}

fn package(
    name: &'static str,
    version: &'static str,
    description: &'static str,
    category: &'static str,
    keywords: &'static [&'static str],
    icon: &'static [u8],
    files: &'static [(&'static str, &'static [u8])],
) -> BuiltinPackage {
    BuiltinPackage {
        name,
        version,
        description,
        category,
        keywords,
        icon: icon_data_url(icon),
        files,
    }
}

/// Builds one package that carries Skills only.
///
/// A coding-agent partner needs no MCP server: it drives a CLI the Owner
/// installed on the Computer, and the Skill is the whole integration. The
/// package therefore ships no icon and no `mcp.json`.
fn skill_package(
    name: &'static str,
    version: &'static str,
    description: &'static str,
    category: &'static str,
    keywords: &'static [&'static str],
    files: &'static [(&'static str, &'static [u8])],
) -> BuiltinPackage {
    BuiltinPackage {
        name,
        version,
        description,
        category,
        keywords,
        icon: String::new(),
        files,
    }
}

static PACKAGES: LazyLock<[BuiltinPackage; 10]> = LazyLock::new(|| {
    [
        package(
            "linear",
            "1.0.0",
            "Plan and track Linear issues and projects from Neha.",
            "project-management",
            &["linear", "issues", "projects", "planning"],
            include_bytes!("../data/plugins/linear/assets/icon.svg"),
            &[
                (
                    "plugin.json",
                    include_bytes!("../data/plugins/linear/plugin.json"),
                ),
                (
                    "mcp.json",
                    include_bytes!("../data/plugins/linear/mcp.json"),
                ),
                (
                    "assets/icon.svg",
                    include_bytes!("../data/plugins/linear/assets/icon.svg"),
                ),
            ],
        ),
        package(
            "notion",
            "1.0.0",
            "Search and work with Notion pages and databases from Neha.",
            "knowledge",
            &["notion", "pages", "databases", "search"],
            include_bytes!("../data/plugins/notion/assets/icon.svg"),
            &[
                (
                    "plugin.json",
                    include_bytes!("../data/plugins/notion/plugin.json"),
                ),
                (
                    "mcp.json",
                    include_bytes!("../data/plugins/notion/mcp.json"),
                ),
                (
                    "assets/icon.svg",
                    include_bytes!("../data/plugins/notion/assets/icon.svg"),
                ),
            ],
        ),
        package(
            "sentry",
            "1.0.0",
            "Inspect Sentry issues and events from Neha.",
            "monitoring",
            &["sentry", "errors", "issues", "monitoring"],
            include_bytes!("../data/plugins/sentry/assets/icon.svg"),
            &[
                (
                    "plugin.json",
                    include_bytes!("../data/plugins/sentry/plugin.json"),
                ),
                (
                    "mcp.json",
                    include_bytes!("../data/plugins/sentry/mcp.json"),
                ),
                (
                    "assets/icon.svg",
                    include_bytes!("../data/plugins/sentry/assets/icon.svg"),
                ),
            ],
        ),
        package(
            "context7",
            "1.0.0",
            "Look up current library documentation and code examples.",
            "documentation",
            &["context7", "documentation", "libraries", "examples"],
            include_bytes!("../data/plugins/context7/assets/icon.svg"),
            &[
                (
                    "plugin.json",
                    include_bytes!("../data/plugins/context7/plugin.json"),
                ),
                (
                    "mcp.json",
                    include_bytes!("../data/plugins/context7/mcp.json"),
                ),
                (
                    "assets/icon.svg",
                    include_bytes!("../data/plugins/context7/assets/icon.svg"),
                ),
            ],
        ),
        package(
            "excalidraw",
            "1.0.0",
            "Draw diagrams and whiteboards from your conversations.",
            "design",
            &["excalidraw", "diagram", "whiteboard", "canvas"],
            include_bytes!("../data/plugins/excalidraw/assets/icon.svg"),
            &[
                (
                    "plugin.json",
                    include_bytes!("../data/plugins/excalidraw/plugin.json"),
                ),
                (
                    "mcp.json",
                    include_bytes!("../data/plugins/excalidraw/mcp.json"),
                ),
                (
                    "assets/icon.svg",
                    include_bytes!("../data/plugins/excalidraw/assets/icon.svg"),
                ),
            ],
        ),
        package(
            "fastmail",
            "1.0.0",
            "Triage your Fastmail inbox, draft replies, and review them before sending.",
            "communication",
            &["fastmail", "email", "inbox", "mail", "triage"],
            include_bytes!("../data/plugins/fastmail/assets/icon.svg"),
            &[
                (
                    "plugin.json",
                    include_bytes!("../data/plugins/fastmail/plugin.json"),
                ),
                (
                    "mcp.json",
                    include_bytes!("../data/plugins/fastmail/mcp.json"),
                ),
                (
                    "assets/icon.svg",
                    include_bytes!("../data/plugins/fastmail/assets/icon.svg"),
                ),
                (
                    "skills/fastmail-inbox-manager/SKILL.md",
                    include_bytes!(
                        "../data/plugins/fastmail/skills/fastmail-inbox-manager/SKILL.md"
                    ),
                ),
            ],
        ),
        package(
            "gmail",
            "1.0.1",
            "Triage your Gmail inbox, summarize, and draft replies for you to send in Gmail.",
            "communication",
            &["gmail", "google", "email", "inbox", "mail", "triage"],
            include_bytes!("../data/plugins/gmail/assets/icon.svg"),
            &[
                (
                    "plugin.json",
                    include_bytes!("../data/plugins/gmail/plugin.json"),
                ),
                ("mcp.json", include_bytes!("../data/plugins/gmail/mcp.json")),
                (
                    "assets/icon.svg",
                    include_bytes!("../data/plugins/gmail/assets/icon.svg"),
                ),
                (
                    "skills/gmail-inbox-manager/SKILL.md",
                    include_bytes!("../data/plugins/gmail/skills/gmail-inbox-manager/SKILL.md"),
                ),
            ],
        ),
        skill_package(
            "codex",
            "1.0.0",
            "Build and verify a small app end to end by driving the installed OpenAI Codex CLI in an isolated worktree.",
            "coding",
            &["codex", "coding-agent", "worktree", "build", "verify"],
            &[
                (
                    "plugin.json",
                    include_bytes!("../data/plugins/codex/plugin.json"),
                ),
                (
                    "skills/codex/SKILL.md",
                    include_bytes!("../data/plugins/codex/skills/codex/SKILL.md"),
                ),
            ],
        ),
        skill_package(
            "pi",
            "1.0.0",
            "Build and verify a small app end to end by driving the installed Pi coding agent in an isolated worktree.",
            "coding",
            &["pi", "coding-agent", "worktree", "build", "verify"],
            &[
                (
                    "plugin.json",
                    include_bytes!("../data/plugins/pi/plugin.json"),
                ),
                (
                    "skills/pi/SKILL.md",
                    include_bytes!("../data/plugins/pi/skills/pi/SKILL.md"),
                ),
            ],
        ),
        skill_package(
            "claude-code",
            "1.0.0",
            "Build and verify a small app end to end by driving the installed Claude Code CLI in an isolated worktree.",
            "coding",
            &["claude-code", "coding-agent", "worktree", "build", "verify"],
            &[
                (
                    "plugin.json",
                    include_bytes!("../data/plugins/claude-code/plugin.json"),
                ),
                (
                    "skills/claude-code/SKILL.md",
                    include_bytes!("../data/plugins/claude-code/skills/claude-code/SKILL.md"),
                ),
            ],
        ),
    ]
});

/// Returns every built-in package in display order.
#[must_use]
pub fn entries() -> &'static [BuiltinPackage] {
    &*PACKAGES
}

/// Finds one built-in package by its manifest name.
#[must_use]
pub fn find(name: &str) -> Option<&'static BuiltinPackage> {
    entries().iter().find(|package| package.name == name)
}

/// Returns one built-in package's files in the loader's normalized form.
#[must_use]
pub fn files(package: &BuiltinPackage) -> BTreeMap<String, Vec<u8>> {
    package
        .files
        .iter()
        .map(|(path, bytes)| ((*path).to_owned(), (*bytes).to_vec()))
        .collect()
}

/// Encodes an embedded icon with the same data URL form package pages use.
fn icon_data_url(bytes: &[u8]) -> String {
    format!("data:image/svg+xml;base64,{}", STANDARD.encode(bytes))
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use base64::Engine as _;
    use base64::engine::general_purpose::STANDARD;
    use serde_json::{Value, json};

    use super::{OFFICIAL, entries, files, find};
    use crate::plugins::{PackageTransport, digest, neha_version, validate};

    #[test]
    fn every_official_package_is_valid_embeddable_package_data() {
        let mut names = BTreeSet::new();
        let mut skill_bodies = BTreeSet::new();
        let mut skill_names = BTreeSet::new();
        assert_eq!(find("no-such-package"), None);
        for package in entries() {
            assert!(names.insert(package.name), "duplicate {}", package.name);
            assert_eq!(find(package.name), Some(package));
            let package_files = files(package);
            let mail = matches!(package.name, "fastmail" | "gmail");
            // A coding-agent partner is a Skill-only package: it drives a CLI
            // the Owner installed, so it carries no MCP server and no icon.
            let coding = matches!(package.name, "codex" | "pi" | "claude-code");
            let skill_name = match package.name {
                "fastmail" => Some("fastmail-inbox-manager"),
                "gmail" => Some("gmail-inbox-manager"),
                "codex" | "pi" | "claude-code" => Some(package.name),
                _ => None,
            };
            let mut expected_files = BTreeSet::from(["plugin.json".to_owned()]);
            if !coding {
                expected_files.insert("mcp.json".to_owned());
                expected_files.insert("assets/icon.svg".to_owned());
            }
            if let Some(skill_name) = skill_name {
                expected_files.insert(format!("skills/{skill_name}/SKILL.md"));
            }
            assert_eq!(
                package_files.keys().cloned().collect::<BTreeSet<_>>(),
                expected_files
            );

            let loaded = validate(&package_files).expect("an official package validates");
            assert!(
                loaded.skipped.is_empty(),
                "{}: {:?}",
                package.name,
                loaded.skipped
            );
            assert_eq!(loaded.manifest.name, package.name);
            assert_eq!(loaded.manifest.version.as_deref(), Some(package.version));
            assert_eq!(
                loaded.manifest.description.as_deref(),
                Some(package.description)
            );
            assert_eq!(loaded.manifest.author.as_deref(), Some("Neha"));
            assert!(
                loaded.engines.is_some(),
                "{} names its Neha range",
                package.name
            );
            assert!(
                loaded.supports(&neha_version()),
                "{} supports this Neha",
                package.name
            );
            assert!(
                !loaded.skills.is_empty() || !loaded.servers.is_empty(),
                "{} brings at least one Skill or MCP server",
                package.name
            );

            if coding {
                assert!(
                    loaded.servers.is_empty(),
                    "{} is a Skill-only package",
                    package.name
                );
                assert_eq!(loaded.skills.len(), 1, "{} carries one Skill", package.name);
                assert!(package.icon.is_empty(), "{} ships no icon", package.name);
                assert_eq!(loaded.icon, None);
            } else {
                assert_eq!(
                    loaded.icon.as_ref().map(|icon| icon.path.as_str()),
                    Some("assets/icon.svg")
                );

                let icon = package
                    .icon
                    .strip_prefix("data:image/svg+xml;base64,")
                    .unwrap();
                assert_eq!(
                    STANDARD.decode(icon).unwrap(),
                    package_files["assets/icon.svg"]
                );
                assert_eq!(
                    loaded.servers.len(),
                    1,
                    "{} brings one server",
                    package.name
                );
                let server = &loaded.servers[0];
                assert_eq!(server.key, "mcp");
                assert_eq!(server.name, format!("{}-mcp", package.name));
                let PackageTransport::Http { url, headers } = &server.transport else {
                    panic!("{} is not an HTTP MCP package", package.name);
                };
                assert!(headers.is_empty());
                let address = reqwest::Url::parse(url).unwrap();
                assert_eq!(address.scheme(), "https");
                assert!(address.has_host());
                assert!(address.query().is_none());
                assert!(address.fragment().is_none());
                assert_eq!(
                    server.auth_required,
                    package.name == "gmail",
                    "{} declares lazy auth exactly when its endpoint needs it",
                    package.name
                );
            }
            assert_eq!(
                digest(&package_files),
                digest(&files(package)),
                "the embedded files have one stable digest"
            );

            let manifest: Value = serde_json::from_slice(&package_files["plugin.json"]).unwrap();
            assert_eq!(manifest["keywords"], json!(package.keywords));
            assert_eq!(
                manifest["extensions"]["ai.neha"]["engines"]["neha"],
                json!(">=2026.12.0")
            );
            if let Some(skill_name) = skill_name {
                assert_eq!(loaded.skills.len(), 1, "{} carries one Skill", package.name);
                let skill = &loaded.skills[0];
                assert_eq!(skill.directory, skill_name);
                assert_eq!(skill.name, skill_name);
                assert!(skill.scripts.is_empty());
                if mail {
                    assert!(skill.body.contains("Draft replies first"));
                    assert!(skill.body.contains("Daily briefing Schedule"));
                } else {
                    // The coding-agent Skill fixes the four phases: alignment,
                    // worktree isolation, process driving, and verification.
                    for phrase in [
                        "Align before coding",
                        "git worktree",
                        "process_start",
                        "Verify, fix, deliver",
                    ] {
                        assert!(
                            skill.body.contains(phrase),
                            "{} Skill states {phrase}",
                            package.name
                        );
                    }
                }
                skill_bodies.insert(skill.body.clone());
                skill_names.insert(skill.name.clone());
            } else {
                assert!(loaded.skills.is_empty(), "{} brings no Skill", package.name);
            }
        }
        assert_eq!(
            names,
            BTreeSet::from([
                "claude-code",
                "codex",
                "context7",
                "excalidraw",
                "fastmail",
                "gmail",
                "linear",
                "notion",
                "pi",
                "sentry",
            ])
        );
        assert_eq!(
            skill_bodies.len(),
            5,
            "the mail packages and the coding-agent partners each carry their own Skill"
        );
        assert_eq!(
            skill_names,
            BTreeSet::from([
                "claude-code".to_owned(),
                "codex".to_owned(),
                "fastmail-inbox-manager".to_owned(),
                "gmail-inbox-manager".to_owned(),
                "pi".to_owned(),
            ])
        );
        assert_eq!(find("github"), None);
        assert_eq!(find("figma"), None);
        assert_eq!(OFFICIAL, "builtin://official");
    }

    /// A package is data handed to a Space-wide Skill list, so no file may
    /// carry a credential field or a URL with userinfo.
    #[test]
    fn no_official_package_carries_a_credential() {
        for package in entries() {
            for (path, bytes) in package.files {
                if !path.ends_with(".json") {
                    continue;
                }
                let value: Value =
                    serde_json::from_slice(bytes).expect("an official JSON file parses");
                assert_no_credential(&value, package.name, path);
            }
        }
    }

    fn assert_no_credential(value: &Value, package: &str, path: &str) {
        const SHAPES: [&str; 8] = [
            "token",
            "secret",
            "password",
            "credential",
            "authorization",
            "cookie",
            "api_key",
            "apikey",
        ];
        match value {
            Value::Object(fields) => {
                for (key, value) in fields {
                    let key = key.to_ascii_lowercase();
                    assert!(
                        !SHAPES.iter().any(|shape| key.contains(shape)),
                        "{package}/{path}: credential-shaped field `{key}`"
                    );
                    assert_no_credential(value, package, path);
                }
            }
            Value::Array(items) => {
                for item in items {
                    assert_no_credential(item, package, path);
                }
            }
            Value::String(text) => {
                if let Ok(url) = reqwest::Url::parse(text) {
                    assert!(
                        url.username().is_empty() && url.password().is_none(),
                        "{package}/{path}: a URL carries userinfo"
                    );
                }
            }
            _ => {}
        }
    }
}
