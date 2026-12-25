//! Pure approval-card text, path, and visibility helpers shared by Tier 1
//! projections and the Bot journal.
//!
//! These functions take recorded arguments, a working directory, and a path
//! style and never lock, admit, append, or touch the command plane. The
//! audience projections and the full-card commands read the same helpers, so
//! a directory hidden from one reader is hidden from every reader shape.

use neha::folder::{PathStyle, action_path_for, lexical_for, normalize_recorded_for};
use neha::id::Id;
use serde_json::Value;

/// The largest summary the record keeps whole.
pub const MAX_SUMMARY_BYTES: usize = 4096;

/// Byte budgets for one `browser_act` action on an approval card.
///
/// Every step stays listed, so each field is budgeted in UTF-8 bytes rather
/// than characters. A 96-character CJK path is 288 bytes; character clipping
/// would let a 24-step batch grow past `MAX_SUMMARY_BYTES`, where the global
/// head/tail clip would hide middle steps. With these budgets the longest
/// rendered step is 149 bytes, which keeps 24 steps, their separators, the
/// tool prefix, and the bounded working-directory suffix inside the card.
const BROWSER_TARGET_BYTES: usize = 32;
const BROWSER_ENTRY_BYTES: usize = 64;
const BROWSER_FIELD_BYTES: usize = 32;
const BROWSER_PATH_BYTES: usize = 96;
const BROWSER_KEY_BYTES: usize = 64;
const BROWSER_DIRECTION_BYTES: usize = 8;
const BROWSER_OTHER_BYTES: usize = 32;
const BROWSER_CWD_BYTES: usize = 128;

/// Escapes control characters so a card cannot hide or rewrite itself.
pub fn sanitize_text(text: &str) -> String {
    let mut clean = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '\n' => clean.push_str("\\n"),
            '\r' => clean.push_str("\\r"),
            '\t' => clean.push_str("\\t"),
            ch if ch.is_control() => clean.push_str(&format!("\\u{{{:04x}}}", ch as u32)),
            ch => clean.push(ch),
        }
    }

    clean
}

/// Keeps the head and tail of a very long summary and says what it left out.
pub fn clip_summary(text: &str) -> String {
    if text.len() <= MAX_SUMMARY_BYTES {
        return text.to_owned();
    }
    let mut head_end = 0;
    for (index, ch) in text.char_indices() {
        if index >= 3072 {
            break;
        }
        head_end = index + ch.len_utf8();
    }
    let mut tail_start = text.len();
    for (index, _) in text.char_indices().rev() {
        if text.len() - index > 768 {
            break;
        }
        tail_start = index;
    }
    if tail_start <= head_end {
        return text.to_owned();
    }
    let omitted = tail_start - head_end;

    format!(
        "{}… ({omitted} bytes omitted) …{}",
        &text[..head_end],
        &text[tail_start..]
    )
}

/// Returns a recorded working directory in the form rules and cards read it.
///
/// The Space recorded the directory already normalized at the edge where the
/// User typed it, so it keeps every component, including a last component
/// that ends in a space. That raw-path normalization must not run again here:
/// trimming would resolve relative paths — and name the folder on a card —
/// against another directory than the run works in. A record this version
/// cannot read as a folder has no comparable form (`None`).
pub fn recorded_cwd_for(cwd: &str, style: PathStyle) -> Option<String> {
    normalize_recorded_for(cwd, style).ok()
}

/// The target a raw action path names for this run.
///
/// With no named working directory a relative path is still relative to the
/// Bot's Workspace, as it always was. When the run named one, a relative path
/// is resolved against that recorded directory before rules, the card, or a
/// lasting scope look at it; the Space then judges the same target the daemon
/// uses. Only the action argument is a raw path; the recorded directory is read
/// as it was recorded. POSIX trims the action argument once, while Windows
/// keeps it exact.
pub fn resolve_action_path_for(path: &str, cwd: Option<&str>, style: PathStyle) -> Option<String> {
    let path = action_path_for(path, style)?;
    if style.is_absolute(&path) {
        return Some(path);
    }
    let Some(cwd) = cwd else {
        return Some(path);
    };
    let base = recorded_cwd_for(cwd, style)?;
    Some(lexical_for(
        &format!(
            "{}{}{path}",
            base.trim_end_matches(style.separator()),
            style.separator()
        ),
        style,
    ))
}

/// The skill and script a `run_skill_script` action's arguments name.
pub fn script_fields(arguments: &Value) -> (Option<&str>, Option<&str>) {
    (
        arguments.get("skill").and_then(Value::as_str),
        arguments.get("script").and_then(Value::as_str),
    )
}

/// Returns whether an Approval card's owner-local fields must be hidden from
/// `account`.
///
/// `computer` is `Some(Some(owner))` for a known Local Computer,
/// `Some(None)` for a known non-Local Computer, and `None` for an unknown or
/// deleted one. A hidden card's directory and the summary derived from it
/// belong to the machine's owner; an unknown Computer fails closed for
/// everyone but the Bot's owner, like RunContext.
pub fn hides_card_path(computer: Option<Option<Id>>, viewer_owns_bot: bool, account: Id) -> bool {
    match computer {
        Some(Some(owner)) => owner != account,
        Some(None) => false,
        None => !viewer_owns_bot,
    }
}

/// A text a User reads on the approval card.
///
/// Control characters are escaped and the full command is never silently cut:
/// a very long summary says how many bytes it left out. The complete
/// arguments are in the event and in `RunShow`.
pub fn approval_summary(
    tool: &str,
    arguments: &Value,
    cwd: Option<&str>,
    style: PathStyle,
) -> String {
    let detail = match tool {
        neha::tool::RUN_SKILL_SCRIPT => {
            let (skill, script) = script_fields(arguments);
            match (skill, script) {
                (Some(skill), Some(script)) => Some(format!("{skill} {script}")),
                _ => None,
            }
        }
        neha::tool::SHELL | neha::tool::PROCESS_START => arguments
            .get("command")
            .and_then(Value::as_str)
            .map(|command| command.trim().to_owned()),
        neha::tool::READ_FILE
        | neha::tool::WRITE_FILE
        | neha::tool::EDIT_FILE
        | neha::tool::LIST_FILES => {
            arguments.get("path").and_then(Value::as_str).map(|path| {
                // Show the path the daemon will actually read or write.
                resolve_action_path_for(path, cwd, style)
                    .or_else(|| action_path_for(path, style))
                    .unwrap_or_else(|| path.trim().to_owned())
            })
        }
        neha::tool::SCREEN_ACT => {
            arguments
                .get("actions")
                .and_then(Value::as_array)
                .and_then(|actions| {
                    let secrets: Vec<String> = actions
                        .iter()
                        .filter(|action| {
                            action.get("kind").and_then(Value::as_str) == Some("type_secret")
                        })
                        .filter_map(|action| {
                            let entry = action.get("entry").and_then(Value::as_str)?;
                            let field = action.get("field").and_then(Value::as_str);
                            Some(match field {
                                Some(field) => format!("type secret \"{entry}\" ({field})"),
                                None => format!("type secret \"{entry}\""),
                            })
                        })
                        .collect();
                    (!secrets.is_empty()).then(|| secrets.join(", "))
                })
        }
        neha::tool::APP_ACT => {
            let secrets: Vec<String> = arguments
                .get("actions")
                .and_then(Value::as_array)
                .map(|actions| {
                    actions
                        .iter()
                        .filter(|action| {
                            action.get("kind").and_then(Value::as_str) == Some("type_secret")
                        })
                        .filter_map(|action| {
                            let entry = action.get("entry").and_then(Value::as_str)?;
                            let field = action.get("field").and_then(Value::as_str);
                            Some(match field {
                                Some(field) => format!("type secret \"{entry}\" ({field})"),
                                None => format!("type secret \"{entry}\""),
                            })
                        })
                        .collect()
                })
                .unwrap_or_default();
            (!secrets.is_empty()).then(|| secrets.join(", "))
        }
        neha::tool::BROWSER_NAVIGATE => arguments
            .get("url")
            .and_then(Value::as_str)
            .map(|url| url.trim().to_owned()),
        neha::tool::DOCUMENT_RENDER => document_render_detail(arguments, cwd, style),
        neha::tool::DOCUMENT_CONVERT | neha::tool::DOCUMENT_RECALCULATE => {
            document_conversion_detail(arguments, cwd, style)
        }
        neha::tool::BROWSER_ACT => {
            arguments
                .get("actions")
                .and_then(Value::as_array)
                .and_then(|actions| {
                    if actions.is_empty() {
                        return None;
                    }
                    // Every step is shown: a `fill_secret` or `upload` after
                    // the third step is a blind fill or a file read the User
                    // approves, so no step may be hidden behind an ellipsis.
                    // Each step's fields are bounded so all 24 steps fit in
                    // one unclipped summary.
                    let parts: Vec<String> = actions.iter().map(browser_action_summary).collect();
                    Some(parts.join(" → "))
                })
        }
        neha::tool::APP_TYPE_SECRET => {
            let entry = arguments
                .get("entry")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let field = arguments.get("field").and_then(Value::as_str);
            let target = arguments
                .get("target")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let secret = match field {
                Some(field) => format!("type secret \"{entry}\" ({field})"),
                None => format!("type secret \"{entry}\""),
            };
            Some(if target.is_empty() {
                secret
            } else {
                format!("{secret} into {target}")
            })
        }
        _ => None,
    };
    let detail = sanitize_text(detail.as_deref().unwrap_or(""));
    let mut text = if detail.is_empty() {
        format!("{tool} on this Computer")
    } else {
        format!("{tool}: {detail}")
    };
    if let Some(cwd) = cwd {
        let clean = sanitize_text(cwd);
        let shown = if tool == neha::tool::BROWSER_ACT {
            // Keep the complete browser step list even when the recorded
            // directory is very long: only this suffix yields to the limit.
            clip_bytes(&clean, BROWSER_CWD_BYTES)
        } else {
            clean
        };
        text.push_str(&format!(" (in {shown})"));
    }

    clip_summary(&text)
}

/// The input path a document call names, as the Computer will resolve it.
///
/// Like a file tool's path, a relative input or output resolves against the
/// recorded working directory, so the card names the same target the daemon
/// reads or writes.
fn document_path(path: &str, cwd: Option<&str>, style: PathStyle) -> String {
    resolve_action_path_for(path, cwd, style)
        .or_else(|| action_path_for(path, style))
        .unwrap_or_else(|| path.trim().to_owned())
}

/// The string one document argument names, when it is a non-blank string.
fn document_field<'a>(arguments: &'a Value, name: &str) -> Option<&'a str> {
    arguments
        .get(name)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
}

/// What a `document_render` call shows: the input and the selection it
/// renders, so a User approves exactly which pages of which file become
/// pictures.
fn document_render_detail(
    arguments: &Value,
    cwd: Option<&str>,
    style: PathStyle,
) -> Option<String> {
    let input = document_path(document_field(arguments, "input")?, cwd, style);
    let mut selection: Vec<String> = Vec::new();
    if let Some(pages) = arguments.get("pages").and_then(Value::as_array) {
        let pages: Vec<String> = pages
            .iter()
            .filter_map(|page| page.as_u64().map(|page| page.to_string()))
            .collect();
        if !pages.is_empty() {
            selection.push(format!("pages {}", pages.join(", ")));
        }
    }
    if let Some(sheet) = document_field(arguments, "sheet") {
        match document_field(arguments, "range") {
            Some(range) => selection.push(format!("sheet {sheet}, {range}")),
            None => selection.push(format!("sheet {sheet}")),
        }
    }
    if let Some(dpi) = arguments.get("dpi").and_then(Value::as_u64) {
        selection.push(format!("{dpi} dpi"));
    }
    Some(if selection.is_empty() {
        input
    } else {
        format!("{input} ({})", selection.join("; "))
    })
}

/// What a `document_convert` or `document_recalculate` call shows: the input,
/// the format it becomes, and the output it is written to when it names one.
fn document_conversion_detail(
    arguments: &Value,
    cwd: Option<&str>,
    style: PathStyle,
) -> Option<String> {
    let input = document_path(document_field(arguments, "input")?, cwd, style);
    let format = document_field(arguments, "format")?;
    let mut parts: Vec<String> = Vec::new();
    if let Some(sheet) = document_field(arguments, "sheet") {
        parts.push(format!("sheet {sheet}"));
    }
    if let Some(output) = document_field(arguments, "output") {
        parts.push(format!("output {}", document_path(output, cwd, style)));
    }
    Some(if parts.is_empty() {
        format!("{input} to {format}")
    } else {
        format!("{input} to {format} ({})", parts.join("; "))
    })
}

/// Summarizes one browser action for an approval card without any typed text.
fn browser_action_summary(action: &Value) -> String {
    let kind = action
        .get("kind")
        .and_then(Value::as_str)
        .unwrap_or("action");
    let field = |name: &str, max_bytes: usize| {
        action
            .get(name)
            .and_then(Value::as_str)
            .map(|value| clip_bytes(&sanitize_text(value), max_bytes))
    };
    let target = field("target", BROWSER_TARGET_BYTES);
    let target = target.as_deref();
    match kind {
        "click" | "fill" | "type" | "select" => {
            format!("{kind} {}", target.unwrap_or("control"))
        }
        "fill_secret" => {
            let entry = action
                .get("entry")
                .and_then(Value::as_str)
                .map(|entry| quoted_field(entry, BROWSER_ENTRY_BYTES))
                .unwrap_or_else(|| "\"\"".to_owned());
            let secret = match field("field", BROWSER_FIELD_BYTES) {
                Some(field) => format!("fill secret {entry} ({field})"),
                None => format!("fill secret {entry}"),
            };
            match target {
                Some(target) => format!("{secret} into {target}"),
                None => secret,
            }
        }
        "press" => format!(
            "press {}",
            field("key", BROWSER_KEY_BYTES).unwrap_or_else(|| "a key".to_owned())
        ),
        "scroll" => {
            let direction = field("direction", BROWSER_DIRECTION_BYTES)
                .unwrap_or_else(|| "the page".to_owned());
            match target {
                Some(target) => format!("scroll {direction} in {target}"),
                None => format!("scroll {direction}"),
            }
        }
        "upload" => {
            let path = action
                .get("path")
                .and_then(Value::as_str)
                .map(|path| quoted_field(path, BROWSER_PATH_BYTES));
            match (path, target) {
                (Some(path), Some(target)) => format!("upload {path} into {target}"),
                (Some(path), None) => format!("upload {path}"),
                (None, Some(target)) => format!("upload into {target}"),
                (None, None) => "upload".to_owned(),
            }
        }
        "switch_tab" => format!(
            "switch tab {}",
            action
                .get("index")
                .and_then(Value::as_u64)
                .unwrap_or_default()
        ),
        "back" => "back".to_owned(),
        other => clip_bytes(&sanitize_text(other), BROWSER_OTHER_BYTES),
    }
}

/// Quotes one browser field for display, escaping quotes and backslashes
/// before clipping in UTF-8 bytes.
///
/// Clipping after escaping means the rendered field (quotes included) never
/// exceeds `max_bytes`, even for a value made only of escaped characters.
fn quoted_field(value: &str, max_bytes: usize) -> String {
    let clean = sanitize_text(value);
    let mut escaped = String::with_capacity(clean.len());
    for ch in clean.chars() {
        match ch {
            '"' => escaped.push_str("\\\""),
            '\\' => escaped.push_str("\\\\"),
            _ => escaped.push(ch),
        }
    }
    let inner = clip_bytes(&escaped, max_bytes.saturating_sub(2));
    format!("\"{inner}\"")
}

/// Bounds one browser field in UTF-8 bytes, keeping the beginning and marking
/// the cut with an ellipsis that itself fits inside the budget.
fn clip_bytes(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_owned();
    }
    const MARKER: &str = "…";
    if max_bytes <= MARKER.len() {
        return if max_bytes == MARKER.len() {
            MARKER.to_owned()
        } else {
            String::new()
        };
    }
    let limit = max_bytes - MARKER.len();
    let mut end = 0;
    for (index, ch) in text.char_indices() {
        let next = index + ch.len_utf8();
        if next > limit {
            break;
        }
        end = next;
    }
    let mut output = String::with_capacity(end + MARKER.len());
    output.push_str(&text[..end]);
    output.push('…');
    output
}

/// Returns a summary computed without the card's working directory.
///
/// Used for a reader who may not see an owner's Local directory: a relative
/// path is shown untouched and the `(in <cwd>)` suffix is absent. A legacy or
/// tool-less record falls back to a generic sentence instead of copying its
/// stored summary, which may embed the directory.
pub fn hidden_approval_summary(tool: &str, arguments: &Value, style: PathStyle) -> String {
    if tool.trim().is_empty() {
        return "an action on this Computer".to_owned();
    }
    approval_summary(tool, arguments, None, style)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_hidden_summary_never_names_the_working_directory() {
        let arguments = json!({"path": "notes.txt", "content": "x"});
        assert_eq!(
            hidden_approval_summary("write_file", &arguments, PathStyle::Posix),
            "write_file: notes.txt"
        );
        assert_eq!(
            approval_summary(
                "write_file",
                &arguments,
                Some("/home/ada/private"),
                PathStyle::Posix
            ),
            "write_file: /home/ada/private/notes.txt (in /home/ada/private)"
        );
        // A legacy or tool-less record gets a generic sentence rather than
        // copying a stored summary that might embed a directory.
        assert_eq!(
            hidden_approval_summary("", &Value::Null, PathStyle::Posix),
            "an action on this Computer"
        );
        assert!(
            !hidden_approval_summary("shell", &Value::Null, PathStyle::Posix)
                .contains("/home/ada/private")
        );
    }

    #[test]
    fn a_document_approval_summary_names_the_input_format_and_output() {
        // A render shows which file becomes pictures and which pages of it.
        assert_eq!(
            approval_summary(
                "document_render",
                &json!({"input": "report.docx", "pages": [1, 3], "dpi": 200}),
                Some("/home/ada/work"),
                PathStyle::Posix
            ),
            "document_render: /home/ada/work/report.docx (pages 1, 3; 200 dpi) (in /home/ada/work)"
        );
        // A spreadsheet area names its sheet and range.
        assert_eq!(
            approval_summary(
                "document_render",
                &json!({"input": "book.xlsx", "sheet": "Summary", "range": "A1:H40"}),
                Some("/home/ada/work"),
                PathStyle::Posix
            ),
            "document_render: /home/ada/work/book.xlsx (sheet Summary, A1:H40) (in /home/ada/work)"
        );
        // A conversion shows the input, the format, and the destination it
        // names; without one the file lands beside the input.
        assert_eq!(
            approval_summary(
                "document_convert",
                &json!({"input": "report.docx", "format": "pdf", "output": "out/report.pdf"}),
                Some("/home/ada/work"),
                PathStyle::Posix
            ),
            "document_convert: /home/ada/work/report.docx to pdf (output /home/ada/work/out/report.pdf) (in /home/ada/work)"
        );
        assert_eq!(
            approval_summary(
                "document_convert",
                &json!({"input": "report.docx", "format": "pdf"}),
                Some("/home/ada/work"),
                PathStyle::Posix
            ),
            "document_convert: /home/ada/work/report.docx to pdf (in /home/ada/work)"
        );
        assert_eq!(
            approval_summary(
                "document_convert",
                &json!({"input": "book.xlsx", "format": "csv", "sheet": "Summary"}),
                None,
                PathStyle::Posix
            ),
            "document_convert: book.xlsx to csv (sheet Summary)"
        );
        assert_eq!(
            approval_summary(
                "document_recalculate",
                &json!({"input": "book.xlsx", "format": "xlsx", "output": "book-fixed.xlsx"}),
                Some("/home/ada/work"),
                PathStyle::Posix
            ),
            "document_recalculate: /home/ada/work/book.xlsx to xlsx (output /home/ada/work/book-fixed.xlsx) (in /home/ada/work)"
        );
        // A hidden card keeps a relative path untouched and names no directory.
        assert_eq!(
            hidden_approval_summary(
                "document_recalculate",
                &json!({"input": "book.xlsx", "format": "ods"}),
                PathStyle::Posix
            ),
            "document_recalculate: book.xlsx to ods"
        );
        // A malformed or blank call approves a generic sentence, never a
        // path the daemon would not resolve.
        assert_eq!(
            approval_summary(
                "document_render",
                &json!({"input": "  "}),
                None,
                PathStyle::Posix
            ),
            "document_render on this Computer"
        );
        assert_eq!(
            approval_summary(
                "document_convert",
                &json!({"input": "report.docx", "format": 7}),
                None,
                PathStyle::Posix
            ),
            "document_convert on this Computer"
        );
    }
    #[test]
    fn an_app_act_batch_summary_names_its_blind_fills_and_nothing_else() {
        let arguments = json!({
            "app": "app-1",
            "actions": [
                {"kind": "click", "target": "@obs-1:e4"},
                {"kind": "type_secret", "target": "@obs-1:e5", "entry": "bank", "field": "password"}
            ]
        });
        assert_eq!(
            approval_summary("app_act", &arguments, None, PathStyle::Posix),
            r#"app_act: type secret "bank" (password)"#
        );
        assert_eq!(
            hidden_approval_summary(
                "app_act",
                &json!({"actions": [{"kind": "click", "target": "@obs-1:e4"}]}),
                PathStyle::Posix
            ),
            "app_act on this Computer"
        );
    }

    #[test]
    fn a_browser_approval_summary_names_actions_without_typed_text() {
        let arguments = json!({
            "actions": [
                {"kind": "click", "target": "@e1"},
                {"kind": "fill", "target": "@e2", "text": "typed-secret"},
                {"kind": "fill_secret", "target": "@e3", "entry": "bank", "field": "password"},
                {"kind": "back"}
            ]
        });
        let summary = approval_summary("browser_act", &arguments, None, PathStyle::Posix);
        assert_eq!(
            summary,
            "browser_act: click @e1 → fill @e2 → fill secret \"bank\" (password) into @e3 → back"
        );
        assert!(!summary.contains("typed-secret"), "{summary}");
        let upload = approval_summary(
            "browser_act",
            &json!({"actions": [{"kind": "upload", "target": "@e4", "path": "report.pdf"}]}),
            None,
            PathStyle::Posix,
        );
        assert_eq!(upload, "browser_act: upload \"report.pdf\" into @e4");
    }

    #[test]
    fn a_browser_approval_summary_shows_every_secret_fill_and_upload_step() {
        let arguments = json!({
            "actions": [
                {"kind": "click", "target": "@e1"},
                {"kind": "fill", "target": "@e2", "text": "typed-secret"},
                {"kind": "press", "key": "Tab"},
                {"kind": "fill_secret", "target": "@e4", "entry": "bank", "field": "password"},
                {"kind": "upload", "target": "@e5", "path": "report.pdf"},
                {"kind": "scroll", "direction": "down"},
                {"kind": "back"},
            ]
        });
        let summary = approval_summary("browser_act", &arguments, None, PathStyle::Posix);
        assert!(
            summary.contains("fill secret \"bank\" (password) into @e4"),
            "a fill_secret after step 3 must be named: {summary}"
        );
        assert!(
            summary.contains("upload \"report.pdf\" into @e5"),
            "an upload after step 3 must be named: {summary}"
        );
        assert!(summary.contains("click @e1"), "{summary}");
        assert!(summary.contains("back"), "{summary}");
        assert!(!summary.contains("typed-secret"), "{summary}");
        assert!(!summary.contains("→ …"), "{summary}");
        assert!(summary.len() < MAX_SUMMARY_BYTES, "{}", summary.len());
    }

    #[test]
    fn a_full_browser_batch_of_24_steps_stays_unclipped() {
        let mut actions = Vec::new();
        for index in 0..24 {
            if index == 23 {
                actions.push(json!({
                    "kind": "fill_secret",
                    "target": format!("@e{}", index + 1),
                    "entry": "e".repeat(80),
                    "field": "f".repeat(40),
                }));
            } else if index == 22 {
                actions.push(json!({
                    "kind": "upload",
                    "target": format!("@e{}", index + 1),
                    "path": "p".repeat(200),
                }));
            } else {
                actions.push(json!({"kind": "click", "target": format!("@e{}", index + 1)}));
            }
        }
        let summary = approval_summary(
            "browser_act",
            &json!({"actions": actions}),
            None,
            PathStyle::Posix,
        );
        assert!(summary.contains("fill secret \"eeee"), "{summary}");
        assert!(summary.contains("upload \"pppp"), "{summary}");
        assert!(!summary.contains("bytes omitted"), "{summary}");
        assert!(summary.len() < MAX_SUMMARY_BYTES, "{}", summary.len());
    }

    #[test]
    fn a_full_browser_batch_of_multibyte_paths_keeps_every_upload_step_visible() {
        let path = "中".repeat(96);
        assert_eq!(path.len(), 288, "the fixture path is 96 CJK characters");
        let actions: Vec<Value> = (0..24)
            .map(|index| {
                json!({
                    "kind": "upload",
                    "target": format!("@e{:02}", index + 1),
                    "path": path,
                    "text": "typed-secret-do-not-show",
                })
            })
            .collect();
        let summary = approval_summary(
            "browser_act",
            &json!({"actions": actions}),
            None,
            PathStyle::Posix,
        );
        assert!(
            summary.len() <= MAX_SUMMARY_BYTES,
            "{} bytes: {summary}",
            summary.len()
        );
        assert!(!summary.contains("bytes omitted"), "{summary}");
        assert!(
            !summary.contains("typed-secret-do-not-show"),
            "typed text is never shown on the approval card: {summary}"
        );
        assert_eq!(summary.matches("upload \"").count(), 24, "{summary}");
        for index in 0..24 {
            assert!(
                summary.contains(&format!("@e{:02}", index + 1)),
                "step {} is hidden: {summary}",
                index + 1
            );
        }
        assert!(
            summary.contains('…'),
            "a long path marks its cut: {summary}"
        );
        assert!(
            summary.contains('中'),
            "the clipped path keeps a prefix: {summary}"
        );
    }

    #[test]
    fn a_full_browser_batch_of_long_fields_and_cwd_stays_below_the_card_limit() {
        let mut actions = Vec::new();
        for index in 0..24 {
            let target = format!("@e{:02}", index + 1);
            if index % 2 == 0 {
                actions.push(json!({
                    "kind": "fill_secret",
                    "target": target,
                    "entry": "密".repeat(100),
                    "field": "码".repeat(100),
                }));
            } else {
                actions.push(json!({
                    "kind": "upload",
                    "target": target,
                    "path": "文".repeat(100),
                }));
            }
        }
        let cwd = format!("/{}", "d".repeat(3000));
        let summary = approval_summary(
            "browser_act",
            &json!({"actions": actions}),
            Some(&cwd),
            PathStyle::Posix,
        );
        assert!(
            summary.len() <= MAX_SUMMARY_BYTES,
            "{} bytes: {summary}",
            summary.len()
        );
        assert!(!summary.contains("bytes omitted"), "{summary}");
        assert_eq!(summary.matches("fill secret \"").count(), 12, "{summary}");
        assert_eq!(summary.matches("upload \"").count(), 12, "{summary}");
        for index in 0..24 {
            assert!(
                summary.contains(&format!("@e{:02}", index + 1)),
                "step {} is hidden: {summary}",
                index + 1
            );
        }
        assert!(summary.contains('…'), "{summary}");
        assert!(
            !summary.contains(&"d".repeat(300)),
            "a very long working directory is clipped too: {summary}"
        );
    }

    #[test]
    fn escaped_browser_fields_stay_bounded_for_a_full_batch() {
        // Quotes and backslashes expand when quoted; clipping happens after
        // escaping so 24 worst-case steps stay inside the byte budget.
        let mut actions = Vec::new();
        for index in 0..24 {
            let target = format!("@e{:02}", index + 1);
            if index % 2 == 0 {
                actions.push(json!({
                    "kind": "fill_secret",
                    "target": target,
                    "entry": "\"".repeat(200),
                    "field": "\\".repeat(200),
                }));
            } else {
                actions.push(json!({
                    "kind": "upload",
                    "target": target,
                    "path": "\"".repeat(200),
                }));
            }
        }
        let summary = approval_summary(
            "browser_act",
            &json!({"actions": actions}),
            None,
            PathStyle::Posix,
        );
        assert!(
            summary.len() <= MAX_SUMMARY_BYTES,
            "{} bytes: {summary}",
            summary.len()
        );
        assert!(!summary.contains("bytes omitted"), "{summary}");
        assert_eq!(summary.matches("fill secret \"").count(), 12, "{summary}");
        assert_eq!(summary.matches("upload \"").count(), 12, "{summary}");
        for index in 0..24 {
            assert!(
                summary.contains(&format!("@e{:02}", index + 1)),
                "step {} is hidden: {summary}",
                index + 1
            );
        }
    }
}
