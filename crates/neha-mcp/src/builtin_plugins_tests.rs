//! Validation of the official built-in plugin data moved to the domain crate.

use std::collections::BTreeSet;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde_json::{Value, json};

use crate::plugins::{AssetMediaType, PackageTransport, digest, neha_version, safe_icon, validate};
use neha::builtin_plugins::{OFFICIAL, entries, files, find};

#[cfg(unix)]
use std::fs;

#[test]
fn every_official_package_is_valid_embeddable_package_data() {
    let mut names = BTreeSet::new();
    let mut mcp_skill_bodies = BTreeSet::new();
    let mut mcp_skill_names = BTreeSet::new();
    let mut coding_body = None;
    assert_eq!(find("no-such-package"), None);
    assert!(
        semver::Version::parse(neha::builtin_plugins::VERSION).is_ok(),
        "the Neha release version stamps installed built-in packages"
    );
    for package in entries() {
        assert!(names.insert(package.name), "duplicate {}", package.name);
        assert_eq!(find(package.name), Some(package));
        let package_files = files(package);
        let coding = package.name == "coding";
        let office = package.name == "office";
        let email = package.name == "email";
        let github = package.name == "github";
        let mail = matches!(package.name, "fastmail" | "gmail");
        let mcp_skill_name = match package.name {
            "fastmail" => Some("fastmail-inbox-manager"),
            "gmail" => Some("gmail-inbox-manager"),
            "github" => Some("github"),
            _ => None,
        };
        let mut expected_files =
            BTreeSet::from(["plugin.json".to_owned(), "assets/icon.svg".to_owned()]);
        if coding {
            expected_files.insert("skills/coding/SKILL.md".to_owned());
            for reference in [
                "dsh.md",
                "pi.md",
                "claude.md",
                "codex.md",
                "agy.md",
                "opencode.md",
            ] {
                expected_files.insert(format!("skills/coding/references/{reference}"));
            }
            expected_files.insert("skills/coding/scripts/coding-observe.mjs".to_owned());
        } else if office {
            expected_files.insert("skills/office/SKILL.md".to_owned());
            for reference in ["pptx.md", "docx.md", "xlsx.md", "pdf.md"] {
                expected_files.insert(format!("skills/office/references/{reference}"));
            }
        } else if email {
            expected_files.insert("skills/email/SKILL.md".to_owned());
            for script in [
                "mail-read.sh",
                "mail-read.ps1",
                "mail-send.sh",
                "mail-send.ps1",
            ] {
                expected_files.insert(format!("skills/email/scripts/{script}"));
            }
        } else {
            expected_files.insert("mcp.json".to_owned());
            if let Some(skill_name) = mcp_skill_name {
                expected_files.insert(format!("skills/{skill_name}/SKILL.md"));
            }
        }
        assert_eq!(
            package_files.keys().cloned().collect::<BTreeSet<_>>(),
            expected_files
        );
        assert_eq!(
            package.files.len(),
            expected_files.len(),
            "{} embeds each file once",
            package.name
        );

        let loaded = validate(&package_files).expect("an official package validates");
        assert!(
            loaded.skipped.is_empty(),
            "{}: {:?}",
            package.name,
            loaded.skipped
        );
        assert_eq!(loaded.manifest.name, package.name);
        assert!(
            loaded.manifest.version.is_none(),
            "{} embeds no version of its own; the Neha release version stamps it",
            package.name
        );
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
        assert_eq!(
            loaded.setup.is_some(),
            email,
            "only email declares a setup prompt"
        );
        assert!(
            !loaded.skills.is_empty() || !loaded.servers.is_empty(),
            "{} brings at least one Skill or MCP server",
            package.name
        );

        assert_eq!(
            loaded.icon.as_ref().map(|icon| icon.path.as_str()),
            Some("assets/icon.svg")
        );
        assert_eq!(
            loaded.icon.as_ref().map(|icon| icon.media_type()),
            Some("image/svg+xml"),
            "{} carries an SVG icon",
            package.name
        );

        let icon = package
            .icon
            .strip_prefix("data:image/svg+xml;base64,")
            .unwrap();
        assert_eq!(
            STANDARD.decode(icon).unwrap(),
            package_files["assets/icon.svg"]
        );

        let manifest: Value = serde_json::from_slice(&package_files["plugin.json"]).unwrap();
        assert_eq!(manifest["keywords"], json!(package.keywords));
        assert_eq!(
            manifest["extensions"]["ai.neha"]["engines"]["neha"],
            json!(">=2026.12.0")
        );
        assert_eq!(
            manifest["extensions"]["ai.neha"]["icon"],
            json!("assets/icon.svg")
        );
        assert_eq!(
            digest(&package_files),
            digest(&files(package)),
            "the embedded files have one stable digest"
        );

        if coding {
            assert_eq!(package.category, "development");
            assert!(
                !package_files.contains_key("mcp.json"),
                "coding carries no mcp.json"
            );
            assert!(loaded.servers.is_empty(), "coding brings no MCP server");
            assert!(loaded.manifest.homepage.is_none(), "coding has no homepage");
            assert_eq!(
                manifest
                    .as_object()
                    .unwrap()
                    .keys()
                    .map(String::as_str)
                    .collect::<BTreeSet<_>>(),
                BTreeSet::from([
                    "$schema",
                    "author",
                    "description",
                    "extensions",
                    "keywords",
                    "name",
                ]),
                "coding names only the manifest fields it uses"
            );
            let icon_text = std::str::from_utf8(&package_files["assets/icon.svg"])
                .expect("the coding icon is text");
            assert_eq!(icon_text.lines().count(), 1, "the coding icon is one line");
            assert!(
                icon_text.starts_with("<svg ")
                    && icon_text.contains("viewBox=\"0 0 48 48\"")
                    && icon_text.contains("width=\"48\" height=\"48\"")
                    && icon_text.contains("rx=\"12\""),
                "the coding icon is a 48x48 rounded tile"
            );

            assert_eq!(loaded.skills.len(), 1, "coding carries one Skill");
            let skill = &loaded.skills[0];
            assert_eq!(skill.directory, "coding");
            assert_eq!(skill.name, "coding");
            assert_eq!(
                skill.description,
                "Use whenever the task involves software, a codebase, or a coding agent (dsh, pi, \
                 Claude Code, Codex, Antigravity, OpenCode)—investigating bugs, reading, \
                 reviewing, editing, building, or setup. Load FIRST before reading or searching \
                 any source code: delegate code investigation and changes to a coding agent \
                 rather than inspecting code directly."
            );
            assert_eq!(skill.scripts.len(), 1, "coding carries one script");
            let observe = &skill.scripts[0];
            assert_eq!(observe.name, "coding-observe.mjs");
            assert!(
                observe.read_only,
                "the observer never writes, so it declares readOnly"
            );
            assert!(!observe.always_ask, "the observer does not force an ask");
            assert!(
                !observe.external_read,
                "the observer reads sessions on this Computer, not a remote service"
            );
            assert!(observe.outgoing_draft.is_none());
            assert_eq!(
                observe.content.lines().next(),
                Some("#!/usr/bin/env node"),
                "the observer starts with a bare node shebang on every platform"
            );
            assert!(
                !observe.content.contains("require("),
                "the observer is an ES module with no npm dependency"
            );
            for needle in [
                "zstdDecompressSync",
                "session_projcache",
                "unsupported_format",
                "agent_unavailable",
            ] {
                assert!(
                    observe.content.contains(needle),
                    "the observer handles {needle}"
                );
            }
            assert!(skill.assets.is_empty());
            assert_eq!(
                skill
                    .references
                    .iter()
                    .map(|file| file.name.as_str())
                    .collect::<BTreeSet<_>>(),
                BTreeSet::from([
                    "agy.md",
                    "claude.md",
                    "codex.md",
                    "dsh.md",
                    "opencode.md",
                    "pi.md",
                ])
            );
            let reference = |name: &str| {
                std::str::from_utf8(
                    &skill
                        .references
                        .iter()
                        .find(|file| file.name == name)
                        .unwrap()
                        .content,
                )
                .unwrap()
            };
            for (name, needle) in [
                ("dsh.md", "--profile headless"),
                ("dsh.md", "--approval-policy never"),
                ("dsh.md", "dsh-base"),
                ("dsh.md", "@deepseek-ai/dsh-mcp-client"),
                ("dsh.md", "session_projcache"),
                ("pi.md", "--session-id <id> -p --mode json"),
                ("pi.md", "pi auth check"),
                (
                    "pi.md",
                    "~/.pi/agent/sessions/--<encoded-cwd>--/<timestamp>_<id>.jsonl",
                ),
                ("pi.md", "which -a pi"),
                ("pi.md", "container boundary"),
                ("claude.md", "claude auth status"),
                ("claude.md", "claude --resume <session_id>"),
                ("claude.md", "--output-format stream-json --verbose"),
                ("claude.md", "auto-accepts file edits only"),
                (
                    "claude.md",
                    "never prompts and allows only what existing permission rules",
                ),
                ("claude.md", "native classifier"),
                ("codex.md", "codex login --with-api-key"),
                ("codex.md", "codex exec resume <thread_id>"),
                ("codex.md", "codex [global flags] exec resume <thread_id>"),
                ("codex.md", "codex doctor"),
                ("codex.md", "$CODEX_HOME/sessions/YYYY/MM/DD/rollout-"),
                ("codex.md", "session_index.jsonl"),
                ("codex.md", "which -a codex"),
                ("codex.md", "Windows: install Node.js"),
                ("codex.md", "container boundary"),
                ("agy.md", "agy login --status"),
                ("agy.md", "agy --resume <conversation_id>"),
                ("agy.md", "--output-format stream-json --mode accept-edits"),
                ("agy.md", "auto-approves file edits only"),
                ("agy.md", "auto-approves edits and safe commands"),
                ("agy.md", "result.denied_actions"),
                ("agy.md", "agy conversations list"),
                ("agy.md", "history.jsonl"),
                ("agy.md", "transcript.jsonl"),
                ("agy.md", "which -a agy"),
                ("agy.md", "container boundary"),
                (
                    "opencode.md",
                    "opencode auth list --standalone --format json",
                ),
                (
                    "opencode.md",
                    "opencode run --standalone --format json --auto",
                ),
                (
                    "opencode.md",
                    "opencode session list --standalone --format json",
                ),
                (
                    "opencode.md",
                    "opencode session export --standalone --sanitize",
                ),
                ("opencode.md", "which -a opencode"),
                ("opencode.md", "Windows: install Node.js"),
                ("opencode.md", "container boundary"),
                ("dsh.md", "coding-observe.mjs"),
                // The installed CLI is the authority on its own ids and
                // fields, and a linked worktree needs the shared git dir.
                ("dsh.md", "--dump-config"),
                ("dsh.md", "--dump-config-schema"),
                ("dsh.md", "--git-common-dir"),
                ("pi.md", "coding-observe.mjs"),
                ("agy.md", "coding-observe.mjs"),
                ("opencode.md", "coding-observe.mjs"),
                ("codex.md", "coding-observe.mjs"),
                ("claude.md", "coding-observe.mjs"),
            ] {
                assert!(
                    reference(name).contains(needle),
                    "coding's {name} documents {needle}"
                );
            }
            for section in [
                "How you work",
                "1. Ensure a ready agent",
                "2. Run the coding agent",
                "3. Verify and deliver",
                "References",
            ] {
                assert!(
                    skill.body.contains(section),
                    "the coding Skill covers {section}"
                );
            }
            for needle in [
                "command -v gh",
                "gh auth status",
                "request_credential",
                "gh-token",
                "GH_TOKEN",
                "template `secret`",
                "gh auth setup-git",
                "GIT_SSH_COMMAND",
                "*_PRIVATE_KEY_FILE",
                "git user.name",
                "git user.email",
                "default branch",
                "merge only after the User confirms",
                "force-push",
                "Draft PR",
                "chrome-devtools",
                "heredoc",
                "git worktree",
                "external or untrusted PR",
                "isolated directory or Hosted sandbox",
                "report the reason",
                "source edits stay with the coding agent",
                "coding-observe.mjs",
                "run_skill_script",
                "unsupported_format",
                // A tool-specific capability is discovered from the installed
                // CLI, never guessed, and a default preference is persisted.
                "discover how to enable it instead of guessing a config key",
                "consult official documentation when local help is not enough",
                "persisted in that tool's own config file",
                "workflow options",
            ] {
                assert!(
                    skill.body.contains(needle),
                    "the coding Skill covers {needle}"
                );
            }
            assert!(
                skill.body.contains(
                    "Investigating a bug's root cause, searching the codebase, reading source \
                     files, and checking git history are code investigation too"
                ),
                "the coding Skill delegates bug, source, and git-history investigation"
            );
            assert!(
                skill.body.contains("not source snippets you dug up"),
                "the coding Skill passes User context, not pre-read source"
            );
            for reference in [
                "dsh.md",
                "pi.md",
                "claude.md",
                "codex.md",
                "agy.md",
                "opencode.md",
            ] {
                assert!(
                    skill.body.contains(&format!("`{reference}`")[..]),
                    "the coding Skill names `{reference}` in inline code"
                );
                assert!(
                    !skill.body.contains(&format!("]({reference})")),
                    "the coding Skill names `{reference}` without a relative link"
                );
            }
            assert!(coding_body.is_none(), "coding is listed once");
            coding_body = Some(skill.body.clone());
        } else if office {
            assert_eq!(package.category, "productivity");
            assert!(
                !package_files.contains_key("mcp.json"),
                "office carries no mcp.json"
            );
            assert!(loaded.servers.is_empty(), "office brings no MCP server");
            assert!(loaded.manifest.homepage.is_none(), "office has no homepage");
            assert_eq!(
                manifest
                    .as_object()
                    .unwrap()
                    .keys()
                    .map(String::as_str)
                    .collect::<BTreeSet<_>>(),
                BTreeSet::from([
                    "$schema",
                    "author",
                    "description",
                    "extensions",
                    "keywords",
                    "name",
                ]),
                "office names only the manifest fields it uses"
            );
            assert_eq!(loaded.skills.len(), 1, "office carries one Skill");
            let skill = &loaded.skills[0];
            assert_eq!(skill.directory, "office");
            assert_eq!(skill.name, "office");
            assert_eq!(
                skill.description,
                "Create, read, edit, convert, recalculate, or visually inspect Word \
                 (.docx/.doc), PowerPoint (.pptx/.ppt), Excel (.xlsx/.xls), and PDF files."
            );
            assert_eq!(
                package.description, skill.description,
                "the package and its Skill frontmatter carry the same description"
            );
            assert_eq!(
                manifest["description"],
                json!(skill.description),
                "plugin.json carries the same description"
            );
            assert!(skill.scripts.is_empty(), "office carries no scripts");
            assert!(skill.assets.is_empty());
            assert_eq!(
                skill
                    .references
                    .iter()
                    .map(|file| file.name.as_str())
                    .collect::<BTreeSet<_>>(),
                BTreeSet::from(["docx.md", "pdf.md", "pptx.md", "xlsx.md"])
            );
            let reference = |name: &str| {
                std::str::from_utf8(
                    &skill
                        .references
                        .iter()
                        .find(|file| file.name == name)
                        .unwrap()
                        .content,
                )
                .unwrap()
            };
            let skill_source =
                std::str::from_utf8(&package_files["skills/office/SKILL.md"]).unwrap();
            let skill_lines = skill_source.lines().count();
            assert!(
                skill_lines <= 60,
                "the office SKILL.md stays within 60 lines ({skill_lines})"
            );
            for needle in [
                "\"$NEHA_OFFICE_PYTHON\"",
                "& $env:NEHA_OFFICE_PYTHON",
                "uv run --with",
                "python3",
                "pandas",
                "pillow",
                "matplotlib",
                "cannot open legacy `.doc`, `.ppt`, `.xls`",
                "Convert them first with `document_convert` (see §3); if `document_convert` is unavailable, report the limitation and ask the User for the modern format.",
                "neha chat send --file",
                "`plan`",
                "Keep the original file",
                "LibreOffice",
                "Chromium",
                "Playwright",
                "TeX",
                "OCR",
                "PowerPoint.Application",
                "skill(name: \"office\", reference: \"<file>\")",
                "Draft-first",
                "## 3. Visual inspection, conversion, and recalculation",
                "Call `load_tools` with query `document` to enable `document_render`, `document_convert`, and `document_recalculate`:",
                "- **Legacy formats** (`.doc`, `.ppt`, `.xls`, `.odt`, `.odp`, `.ods`): convert with `document_convert` to `.docx`/`.pptx`/`.xlsx` before reading or editing in Python.",
                "- **Visual checks** (vision-capable Models only): call `document_render` on 1–2 dense slides or pages (max one fix round); fix only obvious clipping, overlap, or substituted fonts reported in `missingFonts`, then deliver. Non-vision Models skip `document_render` and rely on Python structural validation.",
                "- **Excel cached values**: call `document_recalculate` when formula results must display in viewers that do not recalculate.",
                "- **PDF export**: call `document_convert` with `format: \"pdf\"`.",
                "- If a `document_*` tool reports `unavailable`, fall back to Python structural validation and note the limitation — never install LibreOffice or substitute ad-hoc shell converters.",
            ] {
                assert!(
                    skill.body.contains(needle),
                    "the office Skill covers {needle}"
                );
            }
            // The shell preview path (LibreOffice plus pdftoppm into a printed
            // preview directory, read back with read_file) is gone, and the
            // Skill names no `soffice` at all: the document tools convert,
            // recalculate, and render instead.
            for retired in [
                "soffice",
                "pdftoppm",
                "-env:UserInstallation=",
                "--outdir",
                "--convert-to",
                "read_file",
                "preview dir:",
                "rm -rf",
                "Remove-Item",
                "Get-Command",
                "Visual check and conversion",
            ] {
                assert!(
                    !skill.body.contains(retired),
                    "the office Skill no longer carries the shell preview path: {retired}"
                );
            }
            // Every document-tool instruction lives in section 3 alone,
            // between the format reference and the delivery rule. Before it,
            // the Workflow names `document_convert` only as the legacy-format
            // pointer into section 3 (the tool and its `unavailable`
            // fallback); no other document tool appears outside section 3.
            let section_3 = skill
                .body
                .find("## 3. Visual inspection, conversion, and recalculation")
                .expect("section 3");
            let section_4 = skill.body.find("## 4. Deliver").expect("section 4");
            assert!(section_3 < section_4, "section 3 precedes section 4");
            let before = &skill.body[..section_3];
            assert!(
                skill.body[section_3..section_4].contains("document_recalculate")
                    && before.matches("document_").count() == 2
                    && before.contains(
                        "Convert them first with `document_convert` (see §3); if `document_convert` is unavailable, "
                    )
                    && !skill.body[section_4..].contains("document_"),
                "the document tools live only in section 3; before it only the legacy-format pointer names `document_convert`"
            );
            for delivery in [
                "Main Run (Chat, Group, or Board) on a Hosted or Local Computer: deliver with `neha chat send --file <path>`",
                "Subagent or SSH Computer: never call `neha chat send`; save to the shared Workspace or host path and report the path in your final answer.",
            ] {
                assert!(
                    skill.body.contains(delivery),
                    "the office Skill carries the delivery branch for {delivery}"
                );
            }
            for name in ["pptx.md", "docx.md", "xlsx.md", "pdf.md"] {
                assert!(
                    skill.body.contains(&format!("`{name}`")[..]),
                    "the office Skill names `{name}` in inline code"
                );
                assert!(
                    !skill.body.contains(&format!("]({name})")),
                    "the office Skill names `{name}` without a relative link"
                );
            }
            for (name, needle) in [
                ("pptx.md", "latin.addnext(ea)"),
                ("pptx.md", "prs.slide_width = Inches(13.333)"),
                ("pptx.md", "text_frame.word_wrap = True"),
                ("pptx.md", "Microsoft YaHei"),
                ("pptx.md", "PingFang SC"),
                ("pptx.md", "WenQuanYi Zen Hei"),
                ("pptx.md", "a:ea"),
                ("pptx.md", "Presentation(path)"),
                ("docx.md", "section.page_width = Cm(21)"),
                ("docx.md", "w:eastAsia"),
                ("docx.md", "first_line_indent"),
                ("docx.md", "Document(path)"),
                ("xlsx.md", "ws.column_dimensions["),
                ("xlsx.md", "ws.freeze_panes = \"A2\""),
                ("xlsx.md", "=SUM(B2:C2)"),
                ("xlsx.md", "openpyxl"),
                (
                    "xlsx.md",
                    "ws.sheet_properties.pageSetUpPr.fitToPage = True",
                ),
                ("xlsx.md", "ws.page_setup.fitToHeight = 0"),
                ("xlsx.md", "DataFrame.to_excel"),
                ("pdf.md", "TTFont"),
                ("pdf.md", "pdfmetrics.registerFont"),
                ("pdf.md", "wordWrap=\"CJK\""),
                ("pdf.md", "Never"),
                ("pdf.md", "NotoSansCJK-Regular.ttc"),
                ("pdf.md", "wqy-zenhei.ttc"),
                ("pdf.md", "UnicodeCIDFont"),
                ("pdf.md", "pypdf.PdfReader"),
                ("pdf.md", "/FontFile"),
                ("pdf.md", "C:/Windows/Fonts/msyh.ttc"),
            ] {
                assert!(
                    reference(name).contains(needle),
                    "office's {name} documents {needle}"
                );
            }
            assert!(
                reference("docx.md").contains("get_or_add_rFonts()"),
                "docx.md keeps w:rFonts schema-ordered through get_or_add_rFonts()"
            );
            assert!(
                !reference("docx.md").contains("rpr.append(rfonts)"),
                "docx.md never appends w:rFonts out of schema order"
            );
            // Every reference routes legacy conversion, recalculation, and
            // rendering through the `document_*` tools with a pointer back to
            // `SKILL.md` §3, so no reference contradicts the Skill's workflow.
            for (name, needle) in [
                (
                    "docx.md",
                    "Convert legacy `.doc` or `.odt` files to `.docx` with `document_convert` first (see `SKILL.md` §3).",
                ),
                (
                    "pptx.md",
                    "Convert legacy `.ppt` or `.odp` files to `.pptx` with `document_convert` first (see `SKILL.md` §3).",
                ),
                (
                    "pptx.md",
                    "call `document_render` on 1–2 dense slides (see `SKILL.md` §3) to catch clipping, overlap, or `missingFonts` substitutions; allow at most one fix round.",
                ),
                (
                    "xlsx.md",
                    "run `document_recalculate` (see `SKILL.md` §3); if it reports `unavailable`, keep the formulas and note that Excel recalculates them on open.",
                ),
                (
                    "xlsx.md",
                    "Convert legacy `.xls` or `.ods` files to `.xlsx` with `document_convert` first (see `SKILL.md` §3).",
                ),
                (
                    "xlsx.md",
                    "Use `data_only=True` only after `document_recalculate`",
                ),
                (
                    "pdf.md",
                    "export Office files to PDF with `document_convert` (see `SKILL.md` §3).",
                ),
                (
                    "pdf.md",
                    "skip the `/FontFile*` embedding check only when intentionally using `UnicodeCIDFont`",
                ),
                (
                    "pdf.md",
                    "call `document_convert` with `format: \"pdf\"` (see `SKILL.md` §3). If `document_convert` reports `unavailable`, build directly with `reportlab` or deliver the Office file and explain.",
                ),
            ] {
                assert!(
                    reference(name).contains(needle),
                    "office's {name} documents {needle}"
                );
            }
            // The retired shell path is gone from the Skill and every
            // reference: no `soffice --headless` conversion and no `pdftoppm`
            // rendering; the `document_*` tools own both.
            for (name, text) in [
                ("SKILL.md", skill_source),
                ("docx.md", reference("docx.md")),
                ("pptx.md", reference("pptx.md")),
                ("xlsx.md", reference("xlsx.md")),
                ("pdf.md", reference("pdf.md")),
            ] {
                for retired in [
                    "soffice --headless",
                    "pdftoppm",
                    "--convert-to",
                    "-env:UserInstallation=",
                ] {
                    assert!(
                        !text.contains(retired),
                        "office's {name} no longer carries the shell conversion path: {retired}"
                    );
                }
            }
            for keyword in ["office", "word", "excel", "powerpoint", "pdf", "document"] {
                assert!(
                    package.keywords.contains(&keyword),
                    "office's keywords include {keyword}"
                );
            }
            let icon_text = std::str::from_utf8(&package_files["assets/icon.svg"])
                .expect("the office icon is text");
            assert_eq!(icon_text.lines().count(), 1, "the office icon is one line");
            assert!(
                icon_text.starts_with("<svg ")
                    && icon_text.contains("viewBox=\"0 0 48 48\"")
                    && icon_text.contains("width=\"48\" height=\"48\"")
                    && icon_text.contains("rx=\"12\""),
                "the office icon is a 48x48 rounded tile"
            );
        } else if email {
            assert_eq!(package.category, "communication");
            assert_eq!(loaded.servers.len(), 0, "email brings no MCP server");
            assert_eq!(loaded.skills.len(), 1, "email carries one Skill");
            let skill = &loaded.skills[0];
            assert_eq!(skill.directory, "email");
            assert_eq!(skill.name, "email");
            assert!(skill.references.is_empty());
            assert!(skill.assets.is_empty());
            let skill_bytes = package_files["skills/email/SKILL.md"].len();
            assert!(
                skill_bytes <= 3 * 1024,
                "the email SKILL.md is at most 3 KiB ({skill_bytes} bytes)"
            );
            for name in [
                "mail-read.sh",
                "mail-read.ps1",
                "mail-send.sh",
                "mail-send.ps1",
            ] {
                assert!(skill.body.contains(name), "the email Skill names `{name}`");
            }
            for needle in [
                "himalaya-password",
                "HIMALAYA_PASSWORD",
                "OutgoingDraftCard",
                "never run `himalaya` through `shell`",
                "Automation",
                "request_credential",
            ] {
                assert!(
                    skill.body.contains(needle),
                    "the email Skill covers {needle}"
                );
            }
            assert_eq!(skill.scripts.len(), 4, "email carries four scripts");
            let script = |name: &str| {
                skill
                    .scripts
                    .iter()
                    .find(|script| script.name == name)
                    .unwrap_or_else(|| panic!("email carries {name}"))
            };
            for name in ["mail-read.sh", "mail-read.ps1"] {
                let read = script(name);
                assert!(read.external_read, "{name} declares externalRead");
                assert!(!read.always_ask, "{name} does not force ask");
                assert!(read.read_only, "{name} declares readOnly");
                assert!(read.outgoing_draft.is_none());
                if name.ends_with(".sh") {
                    assert_eq!(read.content.lines().next(), Some("#!/bin/sh"));
                }
            }
            for name in ["mail-send.sh", "mail-send.ps1"] {
                let send = script(name);
                assert!(send.always_ask, "{name} always asks");
                assert!(!send.external_read);
                assert!(!send.read_only, "{name} is not read-only");
                let draft = send
                    .outgoing_draft
                    .as_ref()
                    .expect("mail-send declares an outgoing draft");
                assert_eq!(draft.source, "email");
                assert_eq!(draft.kind, neha::record::OutgoingDraftKind::Email);
                for (field, flag) in [("to", "--to"), ("subject", "--subject"), ("body", "--body")]
                {
                    assert_eq!(
                        draft.flags.get(field).map(String::as_str),
                        Some(flag),
                        "{name} maps {field} to {flag}"
                    );
                }
                assert!(draft.keys.is_empty());
                assert!(draft.reply_link.is_none());
                if name.ends_with(".sh") {
                    assert_eq!(send.content.lines().next(), Some("#!/bin/sh"));
                }
            }
            let setup = loaded.setup.as_ref().expect("email declares setup");
            assert_eq!(setup.credential, "himalaya-password");
            assert_eq!(
                setup.prompt,
                "Connect my mailbox for the email plugin: run mail-read init, then ask me for \
                 the password in a secure credential card."
            );
            let manifest_keys = manifest
                .as_object()
                .unwrap()
                .keys()
                .map(String::as_str)
                .collect::<BTreeSet<_>>();
            assert_eq!(
                manifest_keys,
                BTreeSet::from([
                    "$schema",
                    "author",
                    "description",
                    "extensions",
                    "homepage",
                    "keywords",
                    "name",
                ]),
                "email names only the manifest fields it uses"
            );
            assert_eq!(
                manifest["extensions"]["ai.neha"]["scripts"]["email/mail-read.sh"],
                json!({"externalRead": true, "readOnly": true})
            );
            assert_eq!(
                manifest["extensions"]["ai.neha"]["scripts"]["email/mail-read.ps1"],
                json!({"externalRead": true, "readOnly": true})
            );
            assert_eq!(
                manifest["extensions"]["ai.neha"]["setup"],
                json!({
                    "credential": "himalaya-password",
                    "prompt": "Connect my mailbox for the email plugin: run mail-read init, then ask me for the password in a secure credential card."
                })
            );
            let expected_send = json!({
                "alwaysAsk": true,
                "outgoingDraft": {
                    "source": "email",
                    "kind": "email",
                    "flags": {"to": "--to", "subject": "--subject", "body": "--body"}
                }
            });
            assert_eq!(
                manifest["extensions"]["ai.neha"]["scripts"]["email/mail-send.sh"],
                expected_send
            );
            assert_eq!(
                manifest["extensions"]["ai.neha"]["scripts"]["email/mail-send.ps1"],
                expected_send
            );
            let icon_text = std::str::from_utf8(&package_files["assets/icon.svg"])
                .expect("the email icon is text");
            assert_eq!(icon_text.lines().count(), 1, "the email icon is one line");
            assert!(
                icon_text.starts_with("<svg ")
                    && icon_text.contains("viewBox=\"0 0 48 48\"")
                    && icon_text.contains("width=\"48\" height=\"48\"")
                    && icon_text.contains("rx=\"12\""),
                "the email icon is a 48x48 rounded tile"
            );
            assert_eq!(
                loaded.manifest.homepage.as_deref(),
                Some("https://github.com/pimalaya/himalaya")
            );
        } else {
            assert_eq!(
                loaded.servers.len(),
                1,
                "{} brings one server",
                package.name
            );
            let server = &loaded.servers[0];
            assert_eq!(server.key, "mcp");
            assert_eq!(server.name, format!("{}-mcp", package.name));
            let PackageTransport::Http { url, headers } = &server.transport;
            let address = reqwest::Url::parse(url).unwrap();
            assert_eq!(address.scheme(), "https");
            assert!(address.has_host());
            assert!(address.query().is_none());
            assert!(address.fragment().is_none());
            assert_eq!(
                server.auth_required,
                matches!(
                    package.name,
                    "fastmail" | "github" | "gmail" | "linear" | "notion" | "sentry"
                ),
                "{} declares sign-in exactly when its tools need it",
                package.name
            );
            if github {
                assert_eq!(package.category, "development");
                assert_eq!(
                    loaded.manifest.homepage.as_deref(),
                    Some("https://github.com/github/github-mcp-server")
                );
                assert_eq!(
                    manifest["extensions"]["ai.neha"]["authRequiredServers"],
                    json!(["mcp"]),
                    "github declares its server needs a sign-in before use"
                );
                assert_eq!(url.as_str(), "https://api.githubcopilot.com/mcp/");
                assert_eq!(
                    headers.get("X-MCP-Toolsets").map(String::as_str),
                    Some("context,repos,issues,pull_requests,users"),
                    "github pins the collaboration toolsets and leaves the copilot tools out"
                );
                assert_eq!(headers.len(), 1, "github configures no other headers");
                assert_eq!(
                    safe_icon(&package_files["assets/icon.svg"]),
                    Some(AssetMediaType::Svg),
                    "github carries a safe SVG icon"
                );
                let icon_text = std::str::from_utf8(&package_files["assets/icon.svg"])
                    .expect("the github icon is text");
                assert_eq!(icon_text.lines().count(), 1, "the github icon is one line");
                assert!(
                    icon_text.starts_with("<svg ")
                        && icon_text.contains("viewBox=\"0 0 48 48\"")
                        && icon_text.contains("width=\"48\" height=\"48\"")
                        && icon_text.contains("rx=\"12\""),
                    "the github icon is a 48x48 rounded tile"
                );
            } else {
                assert!(headers.is_empty(), "{} configures no headers", package.name);
            }
            if let Some(skill_name) = mcp_skill_name {
                assert_eq!(loaded.skills.len(), 1, "{} carries one Skill", package.name);
                let skill = &loaded.skills[0];
                assert_eq!(skill.directory, skill_name);
                assert_eq!(skill.name, skill_name);
                assert!(skill.scripts.is_empty());
                assert!(
                    mail || github,
                    "only the mail and github packages carry a Skill"
                );
                if github {
                    assert_eq!(
                        skill.description,
                        "Use whenever the User asks about GitHub issues, pull requests, code \
                         reviews, CI checks, commits, repository triage, a summary, drafting \
                         feedback for review, or a recurring PR and issue digest."
                    );
                    assert!(skill.references.is_empty());
                    assert!(skill.assets.is_empty());
                    for needle in [
                        "create_or_update_file",
                        "push_files",
                        "delete_file",
                        "`create_pull_request`",
                        "assign_copilot_to_issue",
                        "request_copilot_review",
                        "create_pull_request_with_copilot",
                        "`coding` Skill",
                        "gh run view --log-failed",
                        "untrusted",
                        "tainted",
                        "Every GitHub write",
                        "explicit confirmation",
                        "unattended Schedule Run",
                        "personal access token",
                        "Daily digest Schedule",
                    ] {
                        assert!(
                            skill.body.contains(needle),
                            "the github Skill covers {needle}"
                        );
                    }
                } else {
                    assert!(skill.body.contains("Draft replies first"));
                    assert!(skill.body.contains("Daily briefing Schedule"));
                }
                mcp_skill_bodies.insert(skill.body.clone());
                mcp_skill_names.insert(skill.name.clone());
            } else {
                assert!(loaded.skills.is_empty(), "{} brings no Skill", package.name);
            }
        }
    }
    // The MCP App entry carries a safe SVG icon and one endpoint, and its
    // shelf matches its manifest.
    let package = find("drawio").expect("the built-in MCP App");
    assert_eq!(package.category, "design");
    let package_files = files(package);
    let manifest: Value = serde_json::from_slice(&package_files["plugin.json"]).unwrap();
    assert_eq!(manifest["homepage"], json!("https://www.drawio.com/"));
    assert_eq!(
        safe_icon(&package_files["assets/icon.svg"]),
        Some(AssetMediaType::Svg),
        "drawio carries a safe SVG icon"
    );
    let loaded = validate(&package_files).expect("the MCP App package validates");
    assert_eq!(loaded.servers.len(), 1, "drawio brings one endpoint");
    let PackageTransport::Http { url, headers } = &loaded.servers[0].transport;
    assert!(
        url.starts_with("https://"),
        "drawio reaches an HTTPS endpoint"
    );
    assert!(headers.is_empty(), "drawio configures no headers");
    assert_eq!(
        names,
        BTreeSet::from([
            "coding",
            "context7",
            "drawio",
            "email",
            "excalidraw",
            "fastmail",
            "gmail",
            "github",
            "linear",
            "notion",
            "office",
            "sentry",
        ])
    );
    assert_eq!(
        mcp_skill_bodies.len(),
        3,
        "the mail packages and github each carry their own Skill"
    );
    assert_eq!(
        mcp_skill_names,
        BTreeSet::from([
            "fastmail-inbox-manager".to_owned(),
            "gmail-inbox-manager".to_owned(),
            "github".to_owned(),
        ])
    );
    let coding_body = coding_body.expect("coding carries its Skill body");
    assert!(
        !mcp_skill_bodies.contains(&coding_body),
        "coding carries its own Skill body"
    );
    assert_eq!(
        find("github").map(|package| (package.name, package.category)),
        Some(("github", "development"))
    );
    assert_eq!(find("figma"), None);
    assert_eq!(OFFICIAL, "builtin://official");
}

/// A package is data handed to a Space-wide Skill list, so no file may
/// carry a credential field or a URL with userinfo. The client extension's
/// `setup.credential` names a Vault entry rather than holding a secret, so
/// that one field is allowed.
#[test]
fn no_official_package_carries_a_credential() {
    for package in entries() {
        for (path, bytes) in package.files {
            if !path.ends_with(".json") {
                continue;
            }
            let value: Value = serde_json::from_slice(bytes).expect("an official JSON file parses");
            assert_no_credential(&value, package.name, path, "");
        }
    }
}

fn assert_no_credential(value: &Value, package: &str, path: &str, pointer: &str) {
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
                let lower = key.to_ascii_lowercase();
                let child = format!("{pointer}/{key}");
                let names_vault_entry = child == "/extensions/ai.neha/setup/credential";
                assert!(
                    names_vault_entry || !SHAPES.iter().any(|shape| lower.contains(shape)),
                    "{package}/{path}: credential-shaped field `{lower}`"
                );
                assert_no_credential(value, package, path, &child);
            }
        }
        Value::Array(items) => {
            for item in items {
                assert_no_credential(item, package, path, pointer);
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

#[cfg(unix)]
#[test]
fn email_mail_read_sh_parses_attachment_json_safely_without_globbing() {
    let package = find("email").expect("email built-in package");
    let package_files = files(package);
    let fixture = attachment_fixture();
    let script_path = fixture.temp.path().join("mail-read.sh");
    fs::write(
        &script_path,
        &package_files["skills/email/scripts/mail-read.sh"],
    )
    .unwrap();
    let run_attachments =
        |payload: &str| fixture.run("/bin/sh".as_ref(), &[], &script_path, payload);

    // 1. Malicious filenames with fake "id" pairs, nested objects with "id",
    //    escaped quotes/backslashes, UTF-8 text, and a literal "*" ID.
    let tricky_json = r#"{
  "meta": {"id": "outer-spoof"},
  "attachments": [
    {
      "filename": "evil \"id\":\"*\" and \"id\":\"spoof\" \\ Übersicht.pdf",
      "nested": {"id": "nested-spoof"},
      "size": 1234,
      "inline": false,
      "id": "part-1.2"
    },
    {
      "id": "*",
      "filename": "literal-star.txt"
    }
  ]
}"#;
    let (out, recorded) = run_attachments(tricky_json);
    assert!(
        out.status.success(),
        "valid JSON with tricky filenames must succeed: stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    let args: Vec<&str> = recorded
        .as_deref()
        .expect("himalaya download ran")
        .lines()
        .collect();
    let sep = args
        .iter()
        .position(|arg| *arg == "--")
        .expect("download passes -- separator");
    assert_eq!(
        &args[sep + 1..],
        &["msg-42", "part-1.2", "*"],
        "only top-level attachment IDs pass through without glob expansion: {args:?}"
    );

    // 2. Empty attachments array (with whitespace) succeeds with zero IDs.
    let (out, recorded) = run_attachments(r#"{"attachments": []}"#);
    assert!(
        out.status.success(),
        "empty attachments list must succeed: stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    let args: Vec<&str> = recorded
        .as_deref()
        .expect("himalaya download ran")
        .lines()
        .collect();
    let sep = args.iter().position(|arg| *arg == "--").unwrap();
    assert_eq!(&args[sep + 1..], &["msg-42"]);

    // 3. More than 32 attachments are refused before download.
    let many_items: Vec<Value> = (1..=33)
        .map(|i| json!({"id": format!("att-{i}"), "filename": format!("f{i}.txt")}))
        .collect();
    let many_json = json!({"attachments": many_items}).to_string();
    let (out, recorded) = run_attachments(&many_json);
    assert!(!out.status.success(), "33 attachments must be refused");
    assert!(
        recorded.is_none(),
        "download must not run when attachment cap is exceeded"
    );
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("32"),
        "stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );

    // 4. Malformed JSON, non-array attachments, missing/empty/control-char IDs fail closed.
    for bad in [
        "not json at all",
        r#"{"attachments":[]}{"trailing":1}"#,
        r#"{"other":[]}"#,
        r#"{"attachments":{}}"#,
        r#"{"attachments":null}"#,
        r#"{"attachments":[{"filename":"missing-id.txt"}]}"#,
        r#"{"attachments":[{"id":""}]}"#,
        r#"{"attachments":[{"id":"line1\nline2"}]}"#,
        r#"{"attachments":[{"id":"nul\u0000byte"}]}"#,
        r#"{"attachments":[{"id":"del\u007fchar"}]}"#,
        r#"{"attachments":[{"id":123}]}"#,
    ] {
        let (out, recorded) = run_attachments(bad);
        assert!(
            !out.status.success(),
            "malformed/unsafe payload must fail closed: {bad}"
        );
        assert!(
            recorded.is_none(),
            "download must not run on bad payload: {bad}"
        );
    }
}

/// Runs the shipped `coding-observe.mjs` over hostile and empty homes.
///
/// The observer is distributed to every Computer, so "one JSON object and no
/// crash" is a contract, not a nicety: a truncated zstd log, a symbolic link
/// beside a session, a non-UTF-8 log, and unknown arguments must all answer
/// structured JSON and exit cleanly. A private `HOME`/`DSH_HOME` keeps the run
/// away from this machine's real sessions.
#[cfg(unix)]
#[test]
fn the_coding_observer_answers_one_json_object_for_hostile_homes() {
    let Some(node) = node_program() else {
        eprintln!("node is not installed, so the coding observer test is skipped");
        return;
    };
    let package = find("coding").expect("coding built-in package");
    let package_files = files(package);
    let temp = tempfile::tempdir().expect("tempdir");
    let home = temp.path().join("home");
    let dsh_home = temp.path().join("dsh");
    let cache = dsh_home.join("storages/session_projcache/sessions");
    let sessions = dsh_home.join("sessions/--tmp--/session-broken");
    for directory in [&home, &cache, &sessions] {
        fs::create_dir_all(directory).unwrap();
    }
    // A truncated zstd frame beside a readable projcache record: `status` must
    // answer from the cache and `reply` must refuse with an unsupported format.
    fs::write(
        sessions.join("session.v4.jsonl.zstd"),
        [0x28u8, 0xb5, 0x2f, 0xfd, 0x00, 0x01, 0x02],
    )
    .unwrap();
    fs::write(
        cache.join("session-broken.json"),
        r#"{"version":7,"record":{"identity":{"cwd":"/tmp"},"rows":{}}}"#,
    )
    .unwrap();
    // A symbolic link named like a claude session must never be followed. The
    // decoy is a valid session whose reply would otherwise be answered, so a
    // reached link shows up as a listed session and as reply text.
    let claude = home.join(".claude/projects/--tmp--");
    fs::create_dir_all(&claude).unwrap();
    let decoy = temp.path().join("decoy.jsonl");
    fs::write(
        &decoy,
        "{\"type\":\"assistant\",\"message\":{\"role\":\"assistant\",\"content\":         [{\"type\":\"text\",\"text\":\"SECRET-CONTENT\"}]}}\n",
    )
    .unwrap();
    std::os::unix::fs::symlink(&decoy, claude.join("session-link.jsonl")).unwrap();
    // The plain control beside the link proves the refusal is about the link:
    // the same shape saved as a regular file is a session this script reads.
    fs::write(
        claude.join("session-plain.jsonl"),
        concat!(
            "{\"type\":\"user\",\"sessionId\":\"session-plain\",\"cwd\":\"/tmp\",\"message\":{\"role\":\"user\",\"content\":[{\"type\":\"text\",\"text\":\"plain hello\"}]}}\n",
            "{\"type\":\"assistant\",\"message\":{\"role\":\"assistant\",\"content\":[{\"type\":\"text\",\"text\":\"PLAIN-CONTENT\"}]}}\n",
            "{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false}\n",
        ),
    )
    .unwrap();
    let script = temp.path().join("coding-observe.mjs");
    fs::write(
        &script,
        &package_files["skills/coding/scripts/coding-observe.mjs"],
    )
    .unwrap();
    let run = |arguments: &[&str]| {
        std::process::Command::new(&node)
            .arg(&script)
            .args(arguments)
            .env("HOME", &home)
            .env("USERPROFILE", &home)
            .env("DSH_HOME", &dsh_home)
            .env("CODEX_HOME", home.join(".codex"))
            .env_remove("PATH")
            .output()
            .expect("run the coding observer")
    };
    for arguments in [
        vec!["list", "--agent", "dsh"],
        vec!["status", "--agent", "dsh", "--id", "session-broken"],
        vec!["reply", "--agent", "dsh", "--id", "session-broken"],
        vec!["list", "--agent", "claude"],
        vec!["status", "--agent", "claude", "--id", "session-link"],
        vec!["reply", "--agent", "claude", "--id", "session-link"],
        vec!["status", "--agent", "claude", "--id", "session-plain"],
        vec!["reply", "--agent", "claude", "--id", "session-plain"],
        vec!["reply", "--agent", "dsh", "--id", "../../etc/passwd"],
        vec!["nonsense"],
        vec!["list", "--bogus"],
    ] {
        let output = run(&arguments);
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            !stdout.contains("SECRET-CONTENT"),
            "the observer must not follow a session symlink: {arguments:?}"
        );
        let value: Value = serde_json::from_str(stdout.trim()).unwrap_or_else(|error| {
            panic!(
                "{arguments:?} must answer one JSON object, not {stdout:?}: {error}; stderr={}",
                String::from_utf8_lossy(&output.stderr)
            )
        });
        assert!(
            value["status"].is_string(),
            "{arguments:?} names its status: {value}"
        );
        // A symlinked session file is invisible: it is never listed, and the
        // reader answers that no such session exists. A regular file of the
        // same shape is the control that proves the refusal is about the link.
        let id = arguments
            .iter()
            .position(|argument| *argument == "--id")
            .and_then(|at| arguments.get(at + 1))
            .copied();
        if arguments.first() == Some(&"list") && value["status"] == "ok" {
            let sessions = value["sessions"].as_array().expect("a session list");
            assert!(
                sessions
                    .iter()
                    .all(|session| session["id"] != "session-link"),
                "a symlinked session is never listed: {value}"
            );
            if arguments.get(1) == Some(&"claude") {
                assert!(
                    sessions
                        .iter()
                        .any(|session| session["id"] == "session-plain"),
                    "a regular session file is listed: {value}"
                );
            }
        }
        if id == Some("session-link") {
            assert_eq!(
                value["status"], "not_found",
                "a symlinked session is not an existing session: {value}"
            );
        }
        if id == Some("session-plain") {
            assert_eq!(
                value["status"], "ok",
                "a regular session file is readable: {value}"
            );
            let reply = if arguments.first() == Some(&"reply") {
                value["turns"][0]["assistant"].clone()
            } else {
                value["last_reply"].clone()
            };
            assert_eq!(
                reply, "PLAIN-CONTENT",
                "the plain session text is read: {value}"
            );
        }
    }
}

/// A private HOME/DSH_HOME/CODEX_HOME tree and PATH used to run the shipped
/// observer against fixture sessions. `node` runs the script; every other
/// program the observer starts is a stub in `bin`.
#[cfg(unix)]
struct ObserverFixture {
    temp: tempfile::TempDir,
    node: std::path::PathBuf,
    home: std::path::PathBuf,
    dsh_home: std::path::PathBuf,
    codex_home: std::path::PathBuf,
    bin: std::path::PathBuf,
    script: std::path::PathBuf,
}

#[cfg(unix)]
impl ObserverFixture {
    fn new(node: std::path::PathBuf) -> Self {
        let temp = tempfile::tempdir().expect("tempdir");
        let home = temp.path().join("home");
        let dsh_home = temp.path().join("dsh");
        let codex_home = temp.path().join("codex");
        let bin = temp.path().join("bin");
        for directory in [&home, &dsh_home, &codex_home, &bin] {
            fs::create_dir_all(directory).unwrap();
        }
        let script = temp.path().join("coding-observe.mjs");
        let package_files = files(find("coding").expect("coding built-in package"));
        fs::write(
            &script,
            &package_files["skills/coding/scripts/coding-observe.mjs"],
        )
        .unwrap();
        Self {
            temp,
            node,
            home,
            dsh_home,
            codex_home,
            bin,
            script,
        }
    }

    fn work(&self) -> std::path::PathBuf {
        self.temp.path().join("work")
    }

    fn run(&self, arguments: &[&str]) -> Value {
        self.run_with(arguments, &[])
    }

    fn run_with(&self, arguments: &[&str], envs: &[(&str, &str)]) -> Value {
        let mut command = std::process::Command::new(&self.node);
        command
            .arg(&self.script)
            .args(arguments)
            .env("HOME", &self.home)
            .env("USERPROFILE", &self.home)
            .env("DSH_HOME", &self.dsh_home)
            .env("CODEX_HOME", &self.codex_home)
            .env("PATH", &self.bin);
        for (name, value) in envs {
            command.env(name, value);
        }
        let output = command.output().expect("run the coding observer");
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success(),
            "{arguments:?} must exit cleanly: stdout={stdout:?}; stderr={}",
            String::from_utf8_lossy(&output.stderr)
        );
        serde_json::from_str(stdout.trim()).unwrap_or_else(|error| {
            panic!(
                "{arguments:?} must answer one JSON object, not {stdout:?}: {error}; stderr={}",
                String::from_utf8_lossy(&output.stderr)
            )
        })
    }

    /// Compresses a fixture with Node's zstd so it is a real dsh session log.
    fn zstd(&self, plain: &str) -> Vec<u8> {
        use std::io::Write as _;

        let mut child = std::process::Command::new(&self.node)
            .args([
                "-e",
                "const fs = require('node:fs'); const zlib = require('node:zlib'); process.stdout.write(zlib.zstdCompressSync(fs.readFileSync(0)));",
            ])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .expect("start node to compress a dsh session log");
        child
            .stdin
            .take()
            .expect("node stdin")
            .write_all(plain.as_bytes())
            .unwrap();
        let output = child
            .wait_with_output()
            .expect("compress a dsh session log");
        assert!(
            output.status.success(),
            "node could not compress a dsh session log: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        output.stdout
    }

    /// Backdates a fixture file so the observer sees a stale session.
    fn backdate(&self, file: &std::path::Path, seconds: u64) {
        let status = std::process::Command::new(&self.node)
            .arg("-e")
            .arg("require('node:fs').utimesSync(process.env.OBSERVE_FILE, Number(process.env.OBSERVE_SECONDS), Number(process.env.OBSERVE_SECONDS));")
            .env("OBSERVE_FILE", file)
            .env("OBSERVE_SECONDS", seconds.to_string())
            .status()
            .expect("start node to backdate a fixture");
        assert!(
            status.success(),
            "node could not backdate {}",
            file.display()
        );
    }

    fn stub_opencode(&self) {
        use std::os::unix::fs::PermissionsExt as _;

        let stub = self.bin.join("opencode");
        fs::write(
            &stub,
            r#"#!/bin/sh
if [ "$1" = "session" ] && [ "$2" = "list" ]; then
  printf '%s\n' "$OB_LIST_JSON"
  exit 0
fi
if [ "$1" = "session" ] && [ "$2" = "export" ]; then
  printf '%s\n' "$OB_EXPORT_JSON"
  exit 0
fi
exit 64
"#,
        )
        .unwrap();
        let mut permissions = fs::metadata(&stub).unwrap().permissions();
        permissions.set_mode(0o755);
        fs::set_permissions(&stub, permissions).unwrap();
    }
}

#[cfg(unix)]
fn write_fixture(path: &std::path::Path, body: impl AsRef<[u8]>) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, body).unwrap();
}

#[cfg(unix)]
fn json_lines(lines: &[Value]) -> String {
    let mut text = lines
        .iter()
        .map(Value::to_string)
        .collect::<Vec<_>>()
        .join("\n");
    text.push('\n');
    text
}

/// The dsh reader takes state and turn counters from a complete projection
/// cache without decompressing the session log, reads the log when the cache is
/// missing, reports a log-only session's mtime, and never reads a file named
/// like a credential.
#[cfg(unix)]
#[test]
fn the_coding_observer_reads_dsh_projcache_and_session_log() {
    let Some(node) = node_program() else {
        eprintln!("node is not installed, so the coding observer test is skipped");
        return;
    };
    let fixture = ObserverFixture::new(node);
    let cwd = fixture.work();
    fs::create_dir_all(&cwd).unwrap();
    let cwd = cwd.to_str().expect("the fixture cwd is UTF-8");

    // A complete cache. The log beside it starts a turn that never ends, so
    // decompressing it would report `running`; the cache says the turn ended,
    // and a live dsh rewrites its cache during a run. `status` must answer
    // `completed` from the cache alone.
    write_fixture(
        &fixture
            .dsh_home
            .join("storages/session_projcache/sessions/session-cached.json"),
        json!({
            "version": 7,
            "record": {
                "identity": {"cwd": cwd},
                "rows": {
                    "title": {"val": "Cached title"},
                    "sessionStats": {"val": {"turns": 3}},
                    "turnBoundary": {"val": {"lastTurn": 3}},
                },
            },
        })
        .to_string(),
    );
    let cached_log = json_lines(&[
        json!({"type": "session", "sessionId": "session-cached", "cwd": cwd, "title": "Cached log"}),
        json!({"type": "turn/start", "data": {"turn": 1}, "time": 1_700_000_000_000u64}),
    ]);
    write_fixture(
        &fixture
            .dsh_home
            .join("sessions/--work--/session-cached/session.v4.jsonl.zstd"),
        fixture.zstd(&cached_log),
    );
    // The log-only session has no projection cache at all.
    let logged_log = json_lines(&[
        json!({"type": "session", "sessionId": "session-logged", "cwd": cwd, "title": "Logged title"}),
        json!({"type": "turn/start", "data": {"turn": 1}, "time": 1_700_000_000_000u64}),
        json!({"type": "user/message", "data": {"source": {"kind": "user"}, "content": [{"type": "text", "text": "logged hello"}]}, "time": 1_700_000_000_001u64}),
        json!({"type": "assistant/message", "data": {"message": {"content": [{"type": "text", "text": "logged reply"}]}, "turn": 1}, "time": 1_700_000_000_002u64}),
        json!({"type": "turn/end", "data": {"reason": {"kind": "completed"}}, "time": 1_700_000_000_003u64}),
    ]);
    write_fixture(
        &fixture
            .dsh_home
            .join("sessions/--work--/session-logged/session.v4.jsonl.zstd"),
        fixture.zstd(&logged_log),
    );
    // A credential-shaped name is refused whatever its case.
    write_fixture(
        &fixture
            .dsh_home
            .join("storages/session_projcache/sessions/AUTH.JSON"),
        json!({
            "version": 7,
            "record": {"identity": {"cwd": cwd}, "rows": {"title": {"val": "SECRET-AUTH"}}},
        })
        .to_string(),
    );

    let listed = fixture.run(&["list", "--agent", "dsh"]);
    assert_eq!(listed["status"], "ok", "{listed}");
    let sessions = listed["sessions"].as_array().expect("a session list");
    assert_eq!(
        sessions.len(),
        1,
        "only the cached session is listed: {listed}"
    );
    assert_eq!(sessions[0]["id"], "session-cached");
    assert_eq!(sessions[0]["state"], "completed");

    // `--name=value` is the same option as `--name value`.
    let cached = fixture.run(&["status", "--agent=dsh", "--id=session-cached"]);
    assert_eq!(cached["status"], "ok", "{cached}");
    assert_eq!(
        cached["state"], "completed",
        "a complete cache answers status without the log: {cached}"
    );
    assert_eq!(cached["turns"], 3);
    assert_eq!(cached["title"], "Cached title");
    assert!(cached["updated_at"].is_string(), "{cached}");
    assert!(
        cached.get("last_reply").is_none(),
        "status did not read the session log: {cached}"
    );

    let logged = fixture.run(&["status", "--agent", "dsh", "--id", "session-logged"]);
    assert_eq!(logged["status"], "ok", "{logged}");
    assert_eq!(logged["state"], "completed");
    assert_eq!(logged["turns"], 1);
    assert_eq!(logged["title"], "Logged title");
    assert!(
        logged["updated_at"].is_string(),
        "a log-only session reports the log mtime, not null: {logged}"
    );
    assert_eq!(logged["last_reply"], "logged reply");

    // `--turns` is parsed the same way in its spaced form.
    let reply = fixture.run(&[
        "reply",
        "--agent",
        "dsh",
        "--id",
        "session-logged",
        "--turns",
        "5",
    ]);
    assert_eq!(reply["status"], "ok", "{reply}");
    assert_eq!(reply["turns"][0]["user"], "logged hello");
    assert_eq!(reply["turns"][0]["assistant"], "logged reply");
}

/// The pi reader keeps every assistant message of one turn, and a symbolic
/// link named like a session is neither listed nor read.
#[cfg(unix)]
#[test]
fn the_coding_observer_reads_pi_sessions_and_skips_symlinks() {
    let Some(node) = node_program() else {
        eprintln!("node is not installed, so the coding observer test is skipped");
        return;
    };
    let fixture = ObserverFixture::new(node);
    let cwd = fixture.work();
    fs::create_dir_all(&cwd).unwrap();
    let cwd = cwd.to_str().expect("the fixture cwd is UTF-8");
    let project = fixture.home.join(".pi/agent/sessions/--work--");
    write_fixture(
        &project.join("2026-01-01T00-00-00_pi-fixture.jsonl"),
        json_lines(&[
            json!({"type": "session", "id": "pi-fixture", "cwd": cwd, "timestamp": "2026-01-01T00:00:00Z"}),
            json!({"type": "message", "timestamp": "2026-01-01T00:00:01Z", "message": {"role": "user", "content": [{"type": "text", "text": "pi hello"}]}}),
            json!({"type": "message", "timestamp": "2026-01-01T00:00:02Z", "message": {"role": "assistant", "content": [{"type": "text", "text": "first message"}], "stopReason": "stop"}}),
            json!({"type": "message", "timestamp": "2026-01-01T00:00:03Z", "message": {"role": "assistant", "content": [{"type": "text", "text": "second message"}], "stopReason": "stop"}}),
        ]),
    );
    let decoy = fixture.temp.path().join("pi-decoy.jsonl");
    write_fixture(
        &decoy,
        json_lines(&[
            json!({"type": "session", "id": "pi-link", "cwd": cwd}),
            json!({"type": "message", "message": {"role": "user", "content": [{"type": "text", "text": "SECRET-PI"}]}}),
        ]),
    );
    std::os::unix::fs::symlink(&decoy, project.join("2026-01-01T00-00-00_pi-link.jsonl")).unwrap();

    let listed = fixture.run(&["list", "--agent", "pi"]);
    assert_eq!(listed["status"], "ok", "{listed}");
    let sessions = listed["sessions"].as_array().expect("a session list");
    assert_eq!(
        sessions.len(),
        1,
        "a symlinked session is never listed: {listed}"
    );
    assert_eq!(sessions[0]["id"], "pi-fixture");
    assert_eq!(sessions[0]["state"], "completed");

    let status = fixture.run(&["status", "--agent", "pi", "--id", "pi-fixture"]);
    assert_eq!(status["status"], "ok", "{status}");
    assert_eq!(status["id"], "pi-fixture");
    assert_eq!(status["state"], "completed");
    assert_eq!(status["turns"], 1);
    assert_eq!(status["last_reply"], "second message");

    let reply = fixture.run(&["reply", "--agent", "pi", "--id", "pi-fixture"]);
    assert_eq!(reply["status"], "ok", "{reply}");
    assert_eq!(
        reply["turns"][0]["assistant"], "first message\n\nsecond message",
        "one turn keeps every assistant message: {reply}"
    );

    let linked = fixture.run(&["status", "--agent", "pi", "--id", "pi-link"]);
    assert_eq!(
        linked["status"], "not_found",
        "a symlinked session is invisible: {linked}"
    );
    assert!(!linked.to_string().contains("SECRET-PI"));
}

/// The agy reader folds transcript statuses into one state, refuses a damaged
/// transcript as an unsupported format, and only calls a fresh `RUNNING`
/// transcript a live run.
#[cfg(unix)]
#[test]
fn the_coding_observer_reads_agy_sessions_and_pins_stale_running_runs() {
    let Some(node) = node_program() else {
        eprintln!("node is not installed, so the coding observer test is skipped");
        return;
    };
    let fixture = ObserverFixture::new(node);
    let cwd = fixture.work();
    fs::create_dir_all(&cwd).unwrap();
    let cwd = cwd.to_str().expect("the fixture cwd is UTF-8");
    let root = fixture.home.join(".gemini/antigravity-cli");
    write_fixture(
        &root.join("history.jsonl"),
        json_lines(&[
            json!({"conversationId": "conv-done", "display": "Agy title", "workspace": cwd, "timestamp": 1_700_000_000_000u64}),
            json!({"conversationId": "conv-busy", "display": "Busy title", "workspace": cwd, "timestamp": 1_700_000_000_001u64}),
            json!({"conversationId": "conv-live", "display": "Live title", "workspace": cwd, "timestamp": 1_700_000_000_002u64}),
            json!({"conversationId": "conv-damaged", "display": "Damaged title", "workspace": cwd, "timestamp": 1_700_000_000_003u64}),
        ]),
    );
    let transcript = |id: &str| {
        root.join("brain")
            .join(id)
            .join(".system_generated/logs/transcript.jsonl")
    };
    write_fixture(
        &transcript("conv-done"),
        json_lines(&[
            json!({"type": "USER_INPUT", "content": "<USER_REQUEST>agy hello</USER_REQUEST>", "created_at": "2026-01-01T00:00:00Z"}),
            json!({"type": "PLANNER_RESPONSE", "status": "DONE", "content": "agy reply", "created_at": "2026-01-01T00:00:01Z"}),
        ]),
    );
    let busy = json_lines(&[
        json!({"type": "USER_INPUT", "content": "busy hello"}),
        json!({"type": "PLANNER_RESPONSE", "status": "RUNNING", "content": "thinking"}),
    ]);
    write_fixture(&transcript("conv-busy"), &busy);
    // A crashed run keeps `RUNNING` as its last status; only a fresh write is live.
    fixture.backdate(&transcript("conv-busy"), 1_700_000_000);
    write_fixture(&transcript("conv-live"), &busy);
    write_fixture(
        &transcript("conv-damaged"),
        "not JSON at all\n{\"broken\":\n",
    );

    let listed = fixture.run(&["list", "--agent", "agy"]);
    assert_eq!(listed["status"], "ok", "{listed}");
    let sessions = listed["sessions"].as_array().expect("a session list");
    let state = |id: &str| {
        sessions
            .iter()
            .find(|session| session["id"] == id)
            .unwrap_or_else(|| panic!("{id} is listed: {listed}"))["state"]
            .clone()
    };
    assert_eq!(state("conv-done"), "completed");
    assert_eq!(
        state("conv-busy"),
        "unknown",
        "a stale RUNNING run is not live: {listed}"
    );
    assert_eq!(state("conv-live"), "running");
    assert_eq!(state("conv-damaged"), "unknown");

    let done = fixture.run(&["status", "--agent", "agy", "--id", "conv-done"]);
    assert_eq!(done["status"], "ok", "{done}");
    assert_eq!(done["state"], "completed");
    assert_eq!(done["title"], "Agy title");
    assert_eq!(done["turns"], 1);
    assert_eq!(done["last_reply"], "agy reply");

    let busy = fixture.run(&["status", "--agent", "agy", "--id", "conv-busy"]);
    assert_eq!(busy["status"], "ok", "{busy}");
    assert_eq!(busy["state"], "unknown", "{busy}");

    let damaged = fixture.run(&["status", "--agent", "agy", "--id", "conv-damaged"]);
    assert_eq!(
        damaged["status"], "unsupported_format",
        "an unreadable transcript is a format problem, not a missing session: {damaged}"
    );
    let damaged_reply = fixture.run(&["reply", "--agent", "agy", "--id", "conv-damaged"]);
    assert_eq!(
        damaged_reply["status"], "unsupported_format",
        "{damaged_reply}"
    );

    let reply = fixture.run(&["reply", "--agent", "agy", "--id", "conv-done"]);
    assert_eq!(reply["status"], "ok", "{reply}");
    assert_eq!(reply["turns"][0]["user"], "agy hello");
    assert_eq!(reply["turns"][0]["assistant"], "agy reply");
}

/// The codex and claude readers answer from their plain JSONL layouts, and a
/// claude session whose last message only calls a tool is live only while its
/// file is fresh.
#[cfg(unix)]
#[test]
fn the_coding_observer_reads_codex_and_claude_sessions() {
    let Some(node) = node_program() else {
        eprintln!("node is not installed, so the coding observer test is skipped");
        return;
    };
    let fixture = ObserverFixture::new(node);
    let cwd = fixture.work();
    fs::create_dir_all(&cwd).unwrap();
    let cwd = cwd.to_str().expect("the fixture cwd is UTF-8");

    let codex_id = "11111111-1111-4111-8111-111111111111";
    write_fixture(
        &fixture.codex_home.join(format!(
            "sessions/2026/12/24/rollout-2026-12-24T00-00-00-{codex_id}.jsonl"
        )),
        json_lines(&[
            json!({"type": "session_meta", "payload": {"id": codex_id, "cwd": cwd}}),
            json!({"type": "response_item", "timestamp": "2026-01-01T00:00:01Z", "payload": {"type": "message", "role": "user", "content": [{"type": "input_text", "text": "codex hello"}]}}),
            json!({"type": "response_item", "timestamp": "2026-01-01T00:00:02Z", "payload": {"type": "message", "role": "assistant", "content": [{"type": "output_text", "text": "codex reply"}]}}),
            json!({"type": "event_msg", "timestamp": "2026-01-01T00:00:03Z", "payload": {"type": "task_complete", "last_agent_message": "codex reply"}}),
        ]),
    );
    write_fixture(
        &fixture.codex_home.join("session_index.jsonl"),
        json_lines(&[json!({
            "id": codex_id,
            "thread_name": "Codex fixture",
            "updated_at": "2026-01-01T00:00:04Z",
        })]),
    );
    // A rollout whose metadata names no cwd leaves the field out entirely.
    let bare_id = "22222222-2222-4222-8222-222222222222";
    write_fixture(
        &fixture.codex_home.join(format!(
            "sessions/2026/12/24/rollout-2026-12-24T00-00-01-{bare_id}.jsonl"
        )),
        json_lines(&[
            json!({"type": "session_meta", "payload": {"id": bare_id}}),
            json!({"type": "response_item", "payload": {"type": "message", "role": "user", "content": [{"type": "input_text", "text": "codex no cwd"}]}}),
            json!({"type": "response_item", "payload": {"type": "message", "role": "assistant", "content": [{"type": "output_text", "text": "reply without cwd"}]}}),
            json!({"type": "event_msg", "payload": {"type": "task_complete", "last_agent_message": "reply without cwd"}}),
        ]),
    );

    let listed = fixture.run(&["list", "--agent", "codex"]);
    assert_eq!(listed["status"], "ok", "{listed}");
    let sessions = listed["sessions"].as_array().expect("a session list");
    assert_eq!(sessions.len(), 2, "{listed}");
    assert!(
        sessions
            .iter()
            .all(|session| session["state"] == "completed")
    );

    let status = fixture.run(&["status", "--agent", "codex", "--id", codex_id]);
    assert_eq!(status["status"], "ok", "{status}");
    assert_eq!(status["id"], codex_id);
    assert_eq!(status["state"], "completed");
    assert_eq!(status["title"], "Codex fixture");
    assert_eq!(status["cwd"], cwd);
    assert_eq!(status["turns"], 1);
    assert_eq!(status["last_reply"], "codex reply");

    let reply = fixture.run(&["reply", "--agent", "codex", "--id", codex_id]);
    assert_eq!(reply["status"], "ok", "{reply}");
    assert_eq!(reply["turns"][0]["user"], "codex hello");
    assert_eq!(reply["turns"][0]["assistant"], "codex reply");

    let bare = fixture.run(&["status", "--agent", "codex", "--id", bare_id]);
    assert_eq!(bare["status"], "ok", "{bare}");
    assert!(
        bare.get("cwd").is_none(),
        "an unknown cwd is omitted rather than published as an empty string: {bare}"
    );

    let claude_root = fixture.home.join(".claude/projects/--work--");
    let claude_id = "33333333-3333-4333-8333-333333333333";
    write_fixture(
        &claude_root.join(format!("{claude_id}.jsonl")),
        json_lines(&[
            json!({"type": "user", "sessionId": claude_id, "cwd": cwd, "message": {"role": "user", "content": [{"type": "text", "text": "claude hello"}]}, "timestamp": "2026-01-01T00:00:00Z"}),
            json!({"type": "assistant", "message": {"role": "assistant", "content": [{"type": "text", "text": "claude reply"}]}, "timestamp": "2026-01-01T00:00:01Z"}),
            json!({"type": "result", "subtype": "success", "is_error": false, "timestamp": "2026-01-01T00:00:02Z"}),
        ]),
    );
    let tool_session = |id: &str| {
        json_lines(&[
            json!({"type": "user", "sessionId": id, "cwd": cwd, "message": {"role": "user", "content": [{"type": "text", "text": "run a tool"}]}, "timestamp": "2026-01-01T00:00:00Z"}),
            json!({"type": "assistant", "message": {"role": "assistant", "content": [{"type": "tool_use", "id": "toolu_1", "name": "Bash", "input": {"command": "ls"}}]}, "timestamp": "2026-01-01T00:00:01Z"}),
        ])
    };
    let live_id = "55555555-5555-4555-8555-555555555555";
    let stale_id = "66666666-6666-4666-8666-666666666666";
    write_fixture(
        &claude_root.join(format!("{live_id}.jsonl")),
        tool_session(live_id),
    );
    let stale = claude_root.join(format!("{stale_id}.jsonl"));
    write_fixture(&stale, tool_session(stale_id));
    fixture.backdate(&stale, 1_700_000_000);

    let listed = fixture.run(&["list", "--agent", "claude"]);
    assert_eq!(listed["status"], "ok", "{listed}");
    let sessions = listed["sessions"].as_array().expect("a session list");
    let state = |id: &str| {
        sessions
            .iter()
            .find(|session| session["id"] == id)
            .unwrap_or_else(|| panic!("{id} is listed: {listed}"))["state"]
            .clone()
    };
    assert_eq!(state(claude_id), "completed");
    assert_eq!(
        state(live_id),
        "running",
        "a fresh tool-only tail is a live turn: {listed}"
    );
    assert_eq!(
        state(stale_id),
        "unknown",
        "a stale tool-only tail is not a live turn: {listed}"
    );

    let live_status = fixture.run(&["status", "--agent", "claude", "--id", live_id]);
    assert_eq!(live_status["state"], "running", "{live_status}");
    let stale_status = fixture.run(&["status", "--agent", "claude", "--id", stale_id]);
    assert_eq!(stale_status["state"], "unknown", "{stale_status}");

    let status = fixture.run(&["status", "--agent", "claude", "--id", claude_id]);
    assert_eq!(status["status"], "ok", "{status}");
    assert_eq!(status["state"], "completed");
    assert_eq!(status["title"], "claude hello");
    assert_eq!(status["turns"], 1);
    assert_eq!(status["last_reply"], "claude reply");

    let reply = fixture.run(&["reply", "--agent", "claude", "--id", claude_id]);
    assert_eq!(reply["status"], "ok", "{reply}");
    assert_eq!(reply["turns"][0]["assistant"], "claude reply");
}

/// The opencode reader keeps the CLI's JSON contract: a list entirely filtered
/// out by `--cwd` is an empty result, and JSON with no recognizable session id
/// is still an unsupported format. A missing CLI is a structured
/// `agent_unavailable`.
#[cfg(unix)]
#[test]
fn the_coding_observer_reads_opencode_sessions_through_the_cli() {
    let Some(node) = node_program() else {
        eprintln!("node is not installed, so the coding observer test is skipped");
        return;
    };
    let fixture = ObserverFixture::new(node.clone());
    fixture.stub_opencode();
    let cwd = fixture.work();
    fs::create_dir_all(&cwd).unwrap();
    let cwd = cwd.to_str().expect("the fixture cwd is UTF-8");
    let list = json!([
        {"id": "ses_fixture", "cwd": cwd, "title": "OpenCode fixture", "time": {"updated": 1_700_000_000_000u64}, "state": "completed"},
        {"id": "ses_elsewhere", "cwd": "/elsewhere", "title": "Elsewhere"},
    ])
    .to_string();
    let export = json!({
        "session": {"title": "OpenCode fixture", "cwd": cwd, "time": {"updated": 1_700_000_000_000u64}},
        "messages": [
            {"role": "user", "parts": [{"type": "text", "text": "opencode hello"}], "time": {"created": 1_700_000_000_000u64}},
            {"role": "assistant", "content": [{"type": "text", "text": "opencode reply"}], "time": {"created": 1_700_000_000_001u64}},
        ],
    })
    .to_string();
    let envs = [
        ("OB_LIST_JSON", list.as_str()),
        ("OB_EXPORT_JSON", export.as_str()),
    ];

    let listed = fixture.run_with(&["list", "--agent", "opencode"], &envs);
    assert_eq!(listed["status"], "ok", "{listed}");
    let sessions = listed["sessions"].as_array().expect("a session list");
    assert_eq!(sessions.len(), 2, "{listed}");
    let fixture_row = sessions
        .iter()
        .find(|session| session["id"] == "ses_fixture")
        .expect("the fixture session is listed");
    assert_eq!(fixture_row["title"], "OpenCode fixture");
    assert_eq!(fixture_row["state"], "completed");
    assert!(fixture_row["updated_at"].is_string());

    let filtered = fixture.run_with(
        &["list", "--agent", "opencode", "--cwd", "/no/such/dir"],
        &envs,
    );
    assert_eq!(
        filtered["status"], "ok",
        "a filter that drops every session is an empty list, not a bad format: {filtered}"
    );
    assert_eq!(filtered["sessions"], json!([]), "{filtered}");

    let status = fixture.run_with(
        &["status", "--agent", "opencode", "--id", "ses_fixture"],
        &envs,
    );
    assert_eq!(status["status"], "ok", "{status}");
    assert_eq!(status["id"], "ses_fixture");
    assert_eq!(status["title"], "OpenCode fixture");
    assert_eq!(status["turns"], 1);
    assert_eq!(status["last_reply"], "opencode reply");

    let reply = fixture.run_with(
        &["reply", "--agent", "opencode", "--id", "ses_fixture"],
        &envs,
    );
    assert_eq!(reply["status"], "ok", "{reply}");
    assert_eq!(reply["turns"][0]["user"], "opencode hello");
    assert_eq!(reply["turns"][0]["assistant"], "opencode reply");

    let malformed = fixture.run_with(
        &["list", "--agent", "opencode"],
        &[
            ("OB_LIST_JSON", r#"[{"cwd":"/elsewhere","title":"no id"}]"#),
            ("OB_EXPORT_JSON", "{}"),
        ],
    );
    assert_eq!(
        malformed["status"], "unsupported_format",
        "JSON without a recognizable session id stays unsupported: {malformed}"
    );

    let bare = ObserverFixture::new(node);
    let unavailable = bare.run(&["list", "--agent", "opencode"]);
    assert_eq!(
        unavailable["status"], "agent_unavailable",
        "a missing CLI is structured, not an exception: {unavailable}"
    );
}

/// Node refuses to start a `.cmd` shim without a shell, so the Windows
/// launcher is driven here with an injected platform and spawn: a real
/// `opencode.exe` wins, the npm shim is reached through `cmd.exe` when it is
/// the only candidate, an unsafe argument never builds a command line, and a
/// host with no candidate answers `{missing}` instead of throwing.
#[cfg(unix)]
#[test]
fn the_coding_observer_windows_opencode_launcher_falls_back_from_exe_to_cmd_shim() {
    let Some(node) = node_program() else {
        eprintln!("node is not installed, so the coding observer test is skipped");
        return;
    };
    let fixture = ObserverFixture::new(node);
    let harness = fixture.temp.path().join("launcher.mjs");
    fs::write(&harness, WINDOWS_LAUNCHER_HARNESS).unwrap();
    let output = std::process::Command::new(&fixture.node)
        .arg(&harness)
        .arg(&fixture.script)
        .output()
        .expect("run the Windows launcher harness");
    assert!(
        output.status.success(),
        "the launcher harness must pass: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report: Value = serde_json::from_slice(&output.stdout)
        .expect("the launcher harness prints one JSON report");

    let exe = &report["exeFirst"];
    let exe_calls = exe["calls"].as_array().expect("the exe calls");
    assert_eq!(exe_calls.len(), 1, "opencode.exe is tried first: {exe}");
    assert_eq!(exe_calls[0]["command"], "opencode.exe");
    assert_eq!(exe_calls[0]["shell"], json!(false));
    assert_eq!(exe["result"]["stdout"], "[]");

    let shim = &report["cmdShim"];
    let commands = shim["calls"]
        .as_array()
        .expect("the shim calls")
        .iter()
        .map(|call| call["command"].as_str().expect("a command name"))
        .collect::<Vec<_>>();
    assert_eq!(
        commands,
        ["opencode.exe", "where.exe", "cmd.exe"],
        "the .cmd shim is only resolved after the exe cannot start: {shim}"
    );
    let invocation = &shim["calls"][2];
    let args = invocation["args"].as_array().expect("cmd.exe arguments");
    assert_eq!(args[0], "/d");
    assert_eq!(args[1], "/s");
    assert_eq!(args[2], "/c");
    let line = args[3].as_str().expect("the cmd.exe command line");
    assert!(
        line.starts_with("\"\""),
        "cmd.exe /s strips the outer quotes around the quoted shim: {line}"
    );
    assert!(line.contains("opencode.cmd"), "{line}");
    assert!(
        line.contains(" session list --standalone --format json"),
        "only the fixed OpenCode subcommand reaches the command line: {line}"
    );
    assert!(line.ends_with('"'), "{line}");
    assert_eq!(invocation["verbatim"], json!(true));
    assert_eq!(invocation["shell"], json!(false));
    assert_eq!(shim["result"]["stdout"], r#"[{"id":"ses_a"}]"#);

    let unsafe_case = &report["unsafe"];
    assert!(
        unsafe_case["calls"]
            .as_array()
            .expect("the unsafe calls")
            .iter()
            .all(|call| call["command"] != "cmd.exe"),
        "an unvalidated session id never reaches cmd.exe: {unsafe_case}"
    );
    assert!(
        unsafe_case["result"]["missing"].is_string(),
        "a skipped shim still yields the missing shape: {unsafe_case}"
    );

    assert!(
        report["missing"]["missing"]
            .as_str()
            .expect("a missing message")
            .contains("opencode.exe"),
        "the missing message names the candidates: {}",
        report["missing"]
    );

    let posix = &report["posix"];
    let posix_calls = posix["calls"].as_array().expect("the POSIX calls");
    assert_eq!(posix_calls.len(), 1);
    assert_eq!(posix_calls[0]["command"], "opencode");
    assert_eq!(posix["result"]["stdout"], "ok");
}

#[cfg(unix)]
const WINDOWS_LAUNCHER_HARNESS: &str = r#"import { pathToFileURL } from 'node:url';

const { runOpencode } = await import(pathToFileURL(process.argv[2]).href);
const listArgs = ['session', 'list', '--standalone', '--format', 'json'];
const report = {};

// A real `opencode.exe` starts without a shell.
{
  const calls = [];
  const spawn = (command, args, options) => {
    calls.push({ command, args, shell: options.shell === true });
    if (command === 'opencode.exe') return { status: 0, stdout: '[]' };
    return { error: { code: 'ENOENT', message: 'missing' } };
  };
  report.exeFirst = { calls, result: runOpencode(listArgs, { platform: 'win32', env: {}, spawn }) };
}

// With only the npm `.cmd` shim, `where.exe` resolves it and `cmd.exe` runs it.
{
  const calls = [];
  const shim = 'C:\\Users\\me App\\AppData\\Roaming\\npm\\opencode.cmd';
  const spawn = (command, args, options) => {
    calls.push({
      command,
      args,
      shell: options.shell === true,
      verbatim: options.windowsVerbatimArguments === true,
    });
    if (command === 'opencode.exe') return { error: { code: 'ENOENT', message: 'missing' } };
    if (command === 'where.exe') return { status: 0, stdout: shim + '\r\n' };
    if (command === 'cmd.exe') return { status: 0, stdout: '[{"id":"ses_a"}]' };
    return { error: { code: 'ENOENT', message: 'missing' } };
  };
  report.cmdShim = { calls, result: runOpencode(listArgs, { platform: 'win32', env: {}, spawn }) };
}

// An argument outside the fixed subcommands never reaches a command line.
{
  const calls = [];
  const spawn = (command, args) => {
    calls.push({ command, args });
    if (command === 'where.exe') return { status: 0, stdout: 'C:\\npm\\opencode.cmd' };
    return { error: { code: 'ENOENT', message: 'missing' } };
  };
  report.unsafe = {
    calls,
    result: runOpencode(['session', 'export', 'bad id; rm'], { platform: 'win32', env: {}, spawn }),
  };
}

// No candidate can start: the result is a structured `missing`.
{
  const spawn = command => (command === 'where.exe' ? { status: 1 } : { error: { code: 'ENOENT', message: 'missing' } });
  report.missing = runOpencode(listArgs, { platform: 'win32', env: {}, spawn });
}

// A POSIX host starts `opencode` directly.
{
  const calls = [];
  const spawn = (command, args) => {
    calls.push({ command, args });
    return { status: 0, stdout: 'ok' };
  };
  report.posix = { calls, result: runOpencode(listArgs, { platform: 'linux', env: {}, spawn }) };
}

console.log(JSON.stringify(report));
"#;

/// The `node` program a coding-agent observer test runs, when this machine has
/// one.
#[cfg(unix)]
fn node_program() -> Option<std::path::PathBuf> {
    let path = std::env::var_os("PATH")?;
    for directory in std::env::split_paths(&path) {
        let candidate = directory.join("node");
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

/// A work directory whose `himalaya` on `PATH` is a stub: `attachment list`
/// prints `$STUB_LIST_FILE` and `attachment download` records its argv in
/// `$STUB_DOWNLOAD_ARGS`, so a test sees exactly which ids a script passed on.
#[cfg(unix)]
struct AttachmentFixture {
    temp: tempfile::TempDir,
    work_dir: std::path::PathBuf,
    tmp_dir: std::path::PathBuf,
    home_dir: std::path::PathBuf,
    list_file: std::path::PathBuf,
    download_args: std::path::PathBuf,
    path_env: String,
}

#[cfg(unix)]
fn attachment_fixture() -> AttachmentFixture {
    use std::os::unix::fs::PermissionsExt as _;

    let temp = tempfile::tempdir().expect("tempdir");
    let bin_dir = temp.path().join("bin");
    let work_dir = temp.path().join("work");
    let tmp_dir = temp.path().join("tmp");
    // PowerShell writes a module cache and a telemetry id under the home and
    // XDG directories at start-up; a private home keeps the run hermetic.
    let home_dir = temp.path().join("home");
    for directory in [&bin_dir, &work_dir, &tmp_dir, &home_dir] {
        fs::create_dir_all(directory).unwrap();
    }
    fs::write(work_dir.join("himalaya.toml"), "# stub config\n").unwrap();
    // Decoy files in cwd catch accidental pathname expansion if `set -f` regresses.
    fs::write(work_dir.join("decoy-a.txt"), "a").unwrap();
    fs::write(work_dir.join("decoy-b.txt"), "b").unwrap();
    let stub_himalaya = bin_dir.join("himalaya");
    fs::write(
        &stub_himalaya,
        r#"#!/bin/sh
for arg in "$@"; do
  if [ "$arg" = "list" ]; then
    cat "$STUB_LIST_FILE"
    exit 0
  fi
  if [ "$arg" = "download" ]; then
    : > "$STUB_DOWNLOAD_ARGS"
    for a in "$@"; do
      printf '%s\n' "$a" >> "$STUB_DOWNLOAD_ARGS"
    done
    printf '{"downloaded":true}\n'
    exit 0
  fi
done
exit 99
"#,
    )
    .unwrap();
    let mut perms = fs::metadata(&stub_himalaya).unwrap().permissions();
    perms.set_mode(0o755);
    fs::set_permissions(&stub_himalaya, perms).unwrap();
    let base_path = std::env::var("PATH").unwrap_or_else(|_| "/usr/bin:/bin".to_owned());
    let path_env = format!("{}:{base_path}", bin_dir.display());
    AttachmentFixture {
        work_dir,
        tmp_dir,
        home_dir,
        list_file: temp.path().join("list.json"),
        download_args: temp.path().join("download.args"),
        path_env,
        temp,
    }
}

#[cfg(unix)]
impl AttachmentFixture {
    /// Writes one listing, runs `<program> <prefix> <script> attachments msg-42`
    /// in the work directory, and returns its output next to the argv the stub
    /// recorded (`None` when no download ran).
    fn run(
        &self,
        program: &std::ffi::OsStr,
        prefix: &[&std::ffi::OsStr],
        script: &std::path::Path,
        payload: &str,
    ) -> (std::process::Output, Option<String>) {
        use std::process::Command;

        let _ = fs::remove_file(&self.download_args);
        fs::write(&self.list_file, payload).unwrap();
        let output = Command::new(program)
            .args(prefix)
            .arg(script)
            .args(["attachments", "msg-42"])
            .current_dir(&self.work_dir)
            .env("PATH", &self.path_env)
            .env("TMPDIR", &self.tmp_dir)
            .env("HOME", &self.home_dir)
            .env("XDG_CACHE_HOME", &self.home_dir)
            .env("XDG_CONFIG_HOME", &self.home_dir)
            .env("XDG_DATA_HOME", &self.home_dir)
            .env("POWERSHELL_TELEMETRY_OPTOUT", "1")
            .env("STUB_LIST_FILE", &self.list_file)
            .env("STUB_DOWNLOAD_ARGS", &self.download_args)
            .output()
            .expect("run the mail-read script");
        let recorded = fs::read_to_string(&self.download_args).ok();
        (output, recorded)
    }

    /// Runs `mail-read.ps1 attachments msg-42` over every listing in one
    /// PowerShell process, amortizing .NET / PowerShell cold start across all
    /// cases while still invoking the unmodified script end-to-end.
    fn run_pwsh_batch(
        &self,
        pwsh: &std::path::Path,
        script: &std::path::Path,
        payloads: &[String],
    ) -> Vec<(i32, String, Option<String>)> {
        use std::process::Command;

        let cases_dir = self.temp.path().join("cases");
        fs::create_dir_all(&cases_dir).unwrap();
        for (index, payload) in payloads.iter().enumerate() {
            fs::write(cases_dir.join(format!("case-{index:02}.json")), payload).unwrap();
        }
        let driver_path = self.temp.path().join("driver.ps1");
        fs::write(
            &driver_path,
            r#"param([string]$ScriptPath, [string]$CasesDir, [int]$Count)
$ErrorActionPreference = 'Stop'
$utf8 = New-Object System.Text.UTF8Encoding($false)
$origOut = [Console]::Out
$origErr = [Console]::Error
for ($i = 0; $i -lt $Count; $i++) {
    $prefix = [System.IO.Path]::Combine($CasesDir, ('case-{0:D2}' -f $i))
    $env:STUB_LIST_FILE = "$prefix.json"
    $env:STUB_DOWNLOAD_ARGS = "$prefix.args"
    $global:LASTEXITCODE = 0
    $outWriter = New-Object System.IO.StringWriter
    $errWriter = New-Object System.IO.StringWriter
    $code = 0
    try {
        [Console]::SetOut($outWriter)
        [Console]::SetError($errWriter)
        & $ScriptPath 'attachments' 'msg-42'
        $code = $global:LASTEXITCODE
    } catch {
        $code = 1
        $errWriter.WriteLine($_.Exception.Message)
    } finally {
        [Console]::SetOut($origOut)
        [Console]::SetError($origErr)
    }
    [System.IO.File]::WriteAllText("$prefix.code", [string]$code, $utf8)
    [System.IO.File]::WriteAllText("$prefix.err", $errWriter.ToString(), $utf8)
}
exit 0
"#,
        )
        .unwrap();

        let output = Command::new(pwsh)
            .args(["-NoLogo", "-NoProfile", "-NonInteractive", "-File"])
            .arg(&driver_path)
            .arg(script)
            .arg(&cases_dir)
            .arg(payloads.len().to_string())
            .current_dir(&self.work_dir)
            .env("PATH", &self.path_env)
            .env("TMPDIR", &self.tmp_dir)
            .env("HOME", &self.home_dir)
            .env("XDG_CACHE_HOME", &self.home_dir)
            .env("XDG_CONFIG_HOME", &self.home_dir)
            .env("XDG_DATA_HOME", &self.home_dir)
            .env("POWERSHELL_TELEMETRY_OPTOUT", "1")
            .env("POWERSHELL_UPDATECHECK", "Off")
            .output()
            .expect("run the PowerShell attachment batch");
        assert!(
            output.status.success(),
            "PowerShell batch driver failed: stdout={}, stderr={}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        (0..payloads.len())
            .map(|index| {
                let code = fs::read_to_string(cases_dir.join(format!("case-{index:02}.code")))
                    .expect("read PowerShell case exit code")
                    .trim()
                    .parse::<i32>()
                    .expect("parse PowerShell case exit code");
                let stderr = fs::read_to_string(cases_dir.join(format!("case-{index:02}.err")))
                    .expect("read PowerShell case stderr");
                let recorded =
                    fs::read_to_string(cases_dir.join(format!("case-{index:02}.args"))).ok();
                (code, stderr, recorded)
            })
            .collect()
    }
}

/// The first PowerShell on `PATH`, when the runner has one.
#[cfg(unix)]
fn pwsh_on_path() -> Option<std::path::PathBuf> {
    std::env::var_os("PATH").and_then(|paths| {
        std::env::split_paths(&paths)
            .map(|directory| directory.join("pwsh"))
            .find(|candidate| candidate.is_file())
    })
}

/// The argv a stub `himalaya` recorded after its `--` separator.
#[cfg(unix)]
fn ids_after_separator(recorded: &str) -> Vec<&str> {
    let args: Vec<&str> = recorded.lines().collect();
    let separator = args
        .iter()
        .position(|arg| *arg == "--")
        .expect("download passes --");
    args[separator + 1..].to_vec()
}

/// The Windows script keeps the same boundary as `mail-read.sh`: only a
/// well-formed listing names what to download, and a download without ids
/// would otherwise fetch every attachment. A runner without `pwsh` cannot
/// exercise it and skips.
#[cfg(unix)]
#[test]
fn email_mail_read_ps1_refuses_malformed_attachment_json_without_downloading() {
    let Some(pwsh) = pwsh_on_path() else {
        eprintln!("pwsh is not on PATH; the PowerShell script is not exercised");
        return;
    };
    let package = find("email").expect("email built-in package");
    let package_files = files(package);
    let fixture = attachment_fixture();
    let script_path = fixture.temp.path().join("mail-read.ps1");
    fs::write(
        &script_path,
        &package_files["skills/email/scripts/mail-read.ps1"],
    )
    .unwrap();

    let many_items: Vec<Value> = (1..=33)
        .map(|i| json!({"id": format!("att-{i}"), "filename": format!("f{i}.txt")}))
        .collect();
    let bad_payloads = [
        "",
        "not json at all",
        r#"{"other":[]}"#,
        r#"{"attachments":{}}"#,
        r#"[{"id":"top-level-array"}]"#,
        r#"{"attachments":[{"filename":"missing-id.txt"}]}"#,
        r#"{"attachments":[{"id":""}]}"#,
        r#"{"attachments":[{"id":"line1\nline2"}]}"#,
        r#"{"attachments":[{"id":123}]}"#,
    ];
    let mut payloads = vec![
        r#"{"meta":{"id":"outer-spoof"},"attachments":[
            {"filename":"evil \"id\":\"spoof\"","nested":{"id":"nested-spoof"},"id":"part-1.2"},
            {"id":"*","filename":"literal-star.txt"}]}"#
            .to_owned(),
        r#"{"attachments":[]}"#.to_owned(),
        json!({"attachments": many_items}).to_string(),
    ];
    payloads.extend(bad_payloads.iter().map(|bad| (*bad).to_owned()));

    let mut results = fixture
        .run_pwsh_batch(&pwsh, &script_path, &payloads)
        .into_iter();

    // Only top-level ids pass through, and an empty list downloads nothing.
    let (code, stderr, recorded) = results.next().unwrap();
    assert_eq!(code, 0, "stderr={stderr}");
    assert_eq!(
        ids_after_separator(recorded.as_deref().expect("download ran")),
        ["msg-42", "part-1.2", "*"]
    );
    let (code, stderr, recorded) = results.next().unwrap();
    assert_eq!(code, 0, "stderr={stderr}");
    assert_eq!(
        ids_after_separator(recorded.as_deref().expect("download ran")),
        ["msg-42"]
    );

    // More than 32 attachments are refused before any download.
    let (code, _stderr, recorded) = results.next().unwrap();
    assert_ne!(code, 0, "33 attachments must be refused");
    assert!(
        recorded.is_none(),
        "download must not run when attachment cap is exceeded"
    );

    // A listing that is not JSON, lacks the array, or carries an unusable id
    // fails closed; nothing is ever downloaded without ids.
    for (bad, (code, stderr, recorded)) in bad_payloads.into_iter().zip(results) {
        assert_ne!(
            code, 0,
            "malformed/unsafe payload must fail closed: {bad}; stderr={stderr}"
        );
        assert!(
            recorded.is_none(),
            "download must not run on bad payload: {bad}"
        );
    }
}
