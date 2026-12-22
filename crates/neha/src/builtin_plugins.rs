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

static PACKAGES: LazyLock<[BuiltinPackage; 12]> = LazyLock::new(|| {
    [
        package(
            "linear",
            "1.0.1",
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
            "1.0.1",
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
            "1.0.1",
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
            "drawio",
            "1.0.0",
            "Create and edit diagrams and whiteboards from Neha.",
            "design",
            &["drawio", "diagrams", "flowchart", "whiteboard"],
            include_bytes!("../data/plugins/drawio/assets/icon.svg"),
            &[
                (
                    "plugin.json",
                    include_bytes!("../data/plugins/drawio/plugin.json"),
                ),
                (
                    "mcp.json",
                    include_bytes!("../data/plugins/drawio/mcp.json"),
                ),
                (
                    "assets/icon.svg",
                    include_bytes!("../data/plugins/drawio/assets/icon.svg"),
                ),
            ],
        ),
        package(
            "fastmail",
            "1.0.2",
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
        package(
            "coding",
            "1.3.2",
            "Drive coding agents (dsh, pi, Claude Code, Codex, Antigravity, OpenCode) to read, change, and verify software, and install or configure them on your Computer.",
            "development",
            &[
                "coding",
                "dsh",
                "pi",
                "claude",
                "codex",
                "agy",
                "antigravity",
                "opencode",
                "development",
                "programming",
            ],
            include_bytes!("../data/plugins/coding/assets/icon.svg"),
            &[
                (
                    "plugin.json",
                    include_bytes!("../data/plugins/coding/plugin.json"),
                ),
                (
                    "assets/icon.svg",
                    include_bytes!("../data/plugins/coding/assets/icon.svg"),
                ),
                (
                    "skills/coding/SKILL.md",
                    include_bytes!("../data/plugins/coding/skills/coding/SKILL.md"),
                ),
                (
                    "skills/coding/references/dsh.md",
                    include_bytes!("../data/plugins/coding/skills/coding/references/dsh.md"),
                ),
                (
                    "skills/coding/references/pi.md",
                    include_bytes!("../data/plugins/coding/skills/coding/references/pi.md"),
                ),
                (
                    "skills/coding/references/claude.md",
                    include_bytes!("../data/plugins/coding/skills/coding/references/claude.md"),
                ),
                (
                    "skills/coding/references/codex.md",
                    include_bytes!("../data/plugins/coding/skills/coding/references/codex.md"),
                ),
                (
                    "skills/coding/references/agy.md",
                    include_bytes!("../data/plugins/coding/skills/coding/references/agy.md"),
                ),
                (
                    "skills/coding/references/opencode.md",
                    include_bytes!("../data/plugins/coding/skills/coding/references/opencode.md"),
                ),
            ],
        ),
        package(
            "github",
            "1.0.1",
            "Inspect GitHub issues, pull requests, code reviews, and repositories from Neha.",
            "development",
            &[
                "github",
                "git",
                "issues",
                "pull-requests",
                "code-review",
                "repositories",
            ],
            include_bytes!("../data/plugins/github/assets/icon.svg"),
            &[
                (
                    "plugin.json",
                    include_bytes!("../data/plugins/github/plugin.json"),
                ),
                (
                    "mcp.json",
                    include_bytes!("../data/plugins/github/mcp.json"),
                ),
                (
                    "assets/icon.svg",
                    include_bytes!("../data/plugins/github/assets/icon.svg"),
                ),
                (
                    "skills/github/SKILL.md",
                    include_bytes!("../data/plugins/github/skills/github/SKILL.md"),
                ),
            ],
        ),
        package(
            "email",
            "1.1.0",
            "Read, search, and draft mail in any IMAP/SMTP mailbox, and send only after you approve the draft.",
            "communication",
            &["email", "mail", "inbox", "imap", "smtp"],
            include_bytes!("../data/plugins/email/assets/icon.svg"),
            &[
                (
                    "plugin.json",
                    include_bytes!("../data/plugins/email/plugin.json"),
                ),
                (
                    "assets/icon.svg",
                    include_bytes!("../data/plugins/email/assets/icon.svg"),
                ),
                (
                    "skills/email/SKILL.md",
                    include_bytes!("../data/plugins/email/skills/email/SKILL.md"),
                ),
                (
                    "skills/email/scripts/mail-read.sh",
                    include_bytes!("../data/plugins/email/skills/email/scripts/mail-read.sh"),
                ),
                (
                    "skills/email/scripts/mail-read.ps1",
                    include_bytes!("../data/plugins/email/skills/email/scripts/mail-read.ps1"),
                ),
                (
                    "skills/email/scripts/mail-send.sh",
                    include_bytes!("../data/plugins/email/skills/email/scripts/mail-send.sh"),
                ),
                (
                    "skills/email/scripts/mail-send.ps1",
                    include_bytes!("../data/plugins/email/skills/email/scripts/mail-send.ps1"),
                ),
            ],
        ),
        package(
            "office",
            "1.0.1",
            "Use whenever a task needs a Word, PowerPoint, Excel, or PDF file created, read, edited, converted, or validated, then deliver the finished file in chat.",
            "productivity",
            &[
                "office",
                "word",
                "docx",
                "excel",
                "xlsx",
                "powerpoint",
                "pptx",
                "pdf",
                "document",
                "documents",
                "presentation",
                "spreadsheet",
                "lesson-plan",
            ],
            include_bytes!("../data/plugins/office/assets/icon.svg"),
            &[
                (
                    "plugin.json",
                    include_bytes!("../data/plugins/office/plugin.json"),
                ),
                (
                    "assets/icon.svg",
                    include_bytes!("../data/plugins/office/assets/icon.svg"),
                ),
                (
                    "skills/office/SKILL.md",
                    include_bytes!("../data/plugins/office/skills/office/SKILL.md"),
                ),
                (
                    "skills/office/references/pptx.md",
                    include_bytes!("../data/plugins/office/skills/office/references/pptx.md"),
                ),
                (
                    "skills/office/references/docx.md",
                    include_bytes!("../data/plugins/office/skills/office/references/docx.md"),
                ),
                (
                    "skills/office/references/xlsx.md",
                    include_bytes!("../data/plugins/office/skills/office/references/xlsx.md"),
                ),
                (
                    "skills/office/references/pdf.md",
                    include_bytes!("../data/plugins/office/skills/office/references/pdf.md"),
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
