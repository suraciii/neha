//! Shell command classification, fail-closed parsing, caution badges, and
//! lasting shell-prefix derivation/matching.

use neha::folder::PathStyle;
use neha::record::Caution;
use neha_loop::RecordedCall as LoopCall;
use serde_json::Value;

/// Returns whether a shell command uses a form a prefix cannot judge.
pub(super) fn ambiguous_shell(command: &str) -> bool {
    command.chars().any(|ch| {
        matches!(
            ch,
            ';' | '|' | '&' | '\n' | '\r' | '`' | '$' | '>' | '<' | '(' | ')'
        )
    })
}

/// Returns whether an SSH-guarded shell call uses a form no prefix can judge.
///
/// The SSH guard makes every execution and write ask by itself, so no Ask rule
/// is needed for the form to matter: a lasting Allow rule for one command
/// (`ls`) must never cover a compound command (`ls; rm -rf /`) on a host with
/// no sandbox. Matching still reads the command's first word; this answer is
/// the guard authority that decides whether the form itself is judgeable.
#[must_use]
pub fn ambiguous_ssh_shell(call: &LoopCall) -> bool {
    call.tool == neha_loop::tools::SHELL
        && call
            .arguments
            .get("command")
            .and_then(Value::as_str)
            .is_some_and(|command| {
                // POSIX separates command words with space and tab only. A
                // non-ASCII whitespace (including leading NBSP) is part of the
                // command word to the shell, so a prefix cannot judge it.
                let unusual_whitespace = command
                    .chars()
                    .any(|ch| ch.is_whitespace() && ch != ' ' && ch != '\t');
                unusual_whitespace || ambiguous_shell(command)
            })
}

/// The commands one read-only shell segment may start with.
///
/// The list is deliberately small: a command that can change the machine, run
/// another program, or write a file never appears here. `find`, `fd`, `rg`,
/// `git`, `env`, `date`, `hostname`, `tree`, `df`, `free`, and `command`
/// carry extra argument checks below because some of their flags execute a
/// command, write a file, or do more than observe. The `neha` CLI is handled
/// apart because only named read-only subcommands are allowed, never the
/// program itself.
const READ_ONLY_COMMANDS: [&str; 37] = [
    "pwd", "ls", "dir", "cat", "head", "tail", "wc", "sort", "stat", "file", "which", "where",
    "type", "uname", "whoami", "hostname", "date", "env", "printenv", "echo", "printf", "rg",
    "grep", "fd", "tree", "find", "git", "uptime", "nproc", "free", "df", "du", "id", "lscpu",
    "lsblk", "command", "true",
];

/// The long options a read-only segment may carry.
///
/// Long options are matched by their exact name (before any `=value`): a
/// denylist cannot cover every attached or abbreviated spelling, so an option
/// this list does not name makes the segment a mutation. A spelled-out safe
/// abbreviation is rejected too; the classifier fails closed.
const READ_ONLY_LONG_OPTIONS: &[&str] = &[
    "all",
    "after-context",
    "apparent-size",
    "before-context",
    "binary",
    "bytes",
    "cached",
    "chars",
    "charset",
    "classify",
    "color",
    "colour",
    "column",
    "context",
    "count",
    "count-matches",
    "decorate",
    "dereference",
    "diff-filter",
    "directory",
    "extended-regexp",
    "files",
    "files-with-matches",
    "files-without-match",
    "filelimit",
    "find-renames",
    "first-parent",
    "fixed-strings",
    "follow",
    "format",
    "glob",
    "graph",
    "grep",
    "head",
    "heading",
    "hidden",
    "human-readable",
    "iglob",
    "ignore-case",
    "ignore-matching-lines",
    "invert-match",
    "json",
    "line-number",
    "lines",
    "list",
    "literal",
    "long",
    "max-count",
    "max-depth",
    "max-filesize",
    "max-line-length",
    "merge-base",
    "merges",
    "name-only",
    "name-status",
    "no-colour",
    "no-color",
    "no-heading",
    "no-ignore",
    "no-index",
    "no-merges",
    "no-pager",
    "no-patch",
    "noreport",
    "number",
    "number-nonblank",
    "numstat",
    "numeric-uid-gid",
    "one-file-system",
    "only-matching",
    "oneline",
    "patch",
    "perl-regexp",
    "pretty",
    "prune",
    "quiet",
    "recursive",
    "relative",
    "reverse",
    "show-all",
    "show-ends",
    "show-nonprinting",
    "show-tabs",
    "silent",
    "since",
    "sort",
    "squeeze-blank",
    "staged",
    "stat",
    "stats",
    "summarize",
    "text",
    "time-style",
    "total",
    "type",
    "type-not",
    "unified",
    "until",
    "verbose",
    "version",
    "word-regexp",
    "words",
];

/// Returns whether one long option names an option this classifier trusts.
///
/// `--color=always` names `color`; `--out=f` names `out` and is refused.
fn long_option_is_read_only(argument: &str) -> bool {
    let Some(name) = argument.strip_prefix("--") else {
        return true;
    };
    let name = name.split('=').next().unwrap_or(name);
    READ_ONLY_LONG_OPTIONS.contains(&name)
}

/// Returns whether one shell command is a conservative read-only pipeline.
///
/// This is the single authority the approval planner and the Caution badge
/// share. It fails closed: a form it cannot prove read-only counts as a
/// mutation. A command must be one or more segments separated by `;`, `&&`,
/// `||`, or `|`, with no redirection beyond POSIX-safe `2>/dev/null` and
/// `2>&1`, no command substitution or subshell beyond `find`'s escaped
/// grouping, no backgrounding or unbalanced quote, and every segment's first
/// word must be an allowlisted read-only command. Every line of a multi-line
/// command must pass on its own, a leading `cd <dir> &&` may set the directory
/// for a read-only remainder, a quoted literal may carry parentheses, and only
/// the named read-only `neha` subcommands are allowed.
#[must_use]
pub fn is_read_only_shell_command(command: &str) -> bool {
    is_read_only_shell_command_for(command, PathStyle::Posix)
}

/// Returns whether one shell command is a conservative read-only pipeline for
/// a target with the given path style.
///
/// Windows shells differ from POSIX shells in ways an ASCII reader cannot see:
/// PowerShell treats an unquoted comma as an array separator and an unquoted
/// `@` as splatting, while `cmd.exe` does not treat an ASCII single quote as
/// quoting at all. The classifier fails closed on those forms: unquoted `@`
/// and script blocks are refused everywhere, native binaries and `cmd.exe`-shared
/// names (`dir`, `ls`) still refuse single quotes, wildcards, and commas, while
/// PowerShell-only read-only cmdlets (`Get-ChildItem`/`gci`, `Get-Content`/`gc`,
/// `Select-Object`/`select`, `Sort-Object`, `Format-Table`/`ft`,
/// `Format-List`/`fl`, `Out-String`, etc.) allow single-quoted literals, safe
/// path wildcards, and plain property lists.
#[must_use]
pub fn is_read_only_shell_command_for(command: &str, style: PathStyle) -> bool {
    // These characters change how a shell reads the same text, or escape out
    // of the whitelist's view of it. Check the untrimmed text so a non-ASCII
    // space at an edge is refused rather than trimmed away.
    if has_ambiguous_shell_character(command) {
        return false;
    }
    let command = command.trim();
    if command.is_empty() {
        return false;
    }
    // A multi-line script is read-only only when every non-empty line is; each
    // line keeps its own quoting, redirection, and segment checks.
    if command.contains(['\n', '\r']) {
        return command
            .split(['\n', '\r'])
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .all(|line| is_read_only_shell_command_for(line, style));
    }
    // POSIX shells can discard stderr (`2>/dev/null`) or merge it into stdout
    // (`2>&1`); on Windows only `2>&1` is stripped because `cmd.exe` fallback
    // would open `2>/dev/null` or `2>$null` as a file on disk. `find` grouping
    // stays limited to POSIX `find` segments.
    let redirection_stripped = strip_safe_redirections(command, style);
    let command = if style == PathStyle::Posix {
        strip_find_group_tokens(&redirection_stripped)
    } else {
        redirection_stripped
    };
    let command = command.trim();
    if command.is_empty()
        || command.contains(['`', '>', '<'])
        || has_unquoted_parentheses(command)
        || odd_quotes(command)
        || (style == PathStyle::Windows && has_windows_mid_token_quote(command))
        || unquoted_expansion(command, style)
    {
        return false;
    }
    // Every `&` must be half of an `&&` separator: a lone `&` backgrounds a
    // command, and `a & b` runs two commands.
    if command.replace("&&", "").contains('&') {
        return false;
    }
    // A leading `cd <dir> &&` (or on Windows, `cd <dir>;` / `Set-Location
    // [-Path|-LiteralPath] <dir>;`) sets the directory for the read-only
    // remainder. The remainder still passes every segment rule below.
    let command = strip_leading_cd_prefix(command, style).unwrap_or(command);
    let mut saw_segment = false;
    for segment in command.split([';', '|', '&']) {
        let segment = segment.trim();
        if segment.is_empty() {
            continue;
        }
        saw_segment = true;
        if !read_only_shell_segment(segment, style) {
            return false;
        }
    }
    saw_segment
}

/// Returns whether one command carries an unquoted parenthesis.
///
/// A quoted name such as `"作文 (1).jpg"` is one literal word and stays
/// allowed; an unquoted parenthesis groups or substitutes in POSIX shells and
/// PowerShell alike and fails closed.
fn has_unquoted_parentheses(command: &str) -> bool {
    let mut single = false;
    let mut double = false;
    for character in command.chars() {
        if single {
            single = character != '\'';
            continue;
        }
        if double {
            double = character != '"';
            continue;
        }
        match character {
            '\'' => single = true,
            '"' => double = true,
            '(' | ')' => return true,
            _ => {}
        }
    }
    false
}

/// Returns the command after a safe leading directory change, when present.
///
/// On POSIX, only `cd <dir> && <rest>` is recognized. On Windows, PowerShell
/// `Set-Location [-Path|-LiteralPath] <dir>` and `cd <dir>` may join the
/// read-only remainder with `;` or `&&`, refusing separators (`;`, `|`, `&`)
/// anywhere inside `prefix` (even inside quotes) and refusing single quotes
/// with `&&` so `cmd.exe` fallback can never split on an unquoted operator
/// inside a single-quoted path.
fn strip_leading_cd_prefix(command: &str, style: PathStyle) -> Option<&str> {
    let (index, sep_len, is_semicolon) = match style {
        PathStyle::Posix => (find_unquoted_double_amp(command, style)?, 2, false),
        PathStyle::Windows => find_unquoted_windows_cd_separator(command)?,
    };
    let prefix = command[..index].trim();
    let rest = command[index + sep_len..].trim();
    if rest.is_empty()
        || prefix.is_empty()
        || prefix.starts_with(['\'', '"'])
        || prefix.contains([';', '|', '&'])
        || (style == PathStyle::Windows && prefix.contains(['(', ')']))
        || has_unquoted_chars(prefix, style, &['*', '?', ','])
    {
        return None;
    }
    let words = shell_words(prefix, style)?;
    match style {
        PathStyle::Posix => {
            let [cd, directory] = words.as_slice() else {
                return None;
            };
            if cd != "cd" || directory.is_empty() || directory.starts_with('-') {
                return None;
            }
            Some(rest)
        }
        PathStyle::Windows => {
            if !is_semicolon && prefix.contains('\'') {
                return None;
            }
            match words.as_slice() {
                [cmd, directory]
                    if (cmd.eq_ignore_ascii_case("set-location")
                        || cmd.eq_ignore_ascii_case("cd"))
                        && !directory.is_empty()
                        && !directory.starts_with('-')
                        && !directory.starts_with('/') =>
                {
                    Some(rest)
                }
                [cmd, flag, directory]
                    if cmd.eq_ignore_ascii_case("set-location")
                        && (flag.eq_ignore_ascii_case("-path")
                            || flag.eq_ignore_ascii_case("-literalpath"))
                        && !directory.is_empty()
                        && !directory.starts_with('-')
                        && !directory.starts_with('/') =>
                {
                    Some(rest)
                }
                _ => None,
            }
        }
    }
}

/// Returns whether a Windows command places an ASCII quote mid-token rather
/// than opening and closing cleanly at token boundaries.
///
/// In PowerShell argument mode, a quote after a bareword character (`a' ...'`)
/// does not begin a quoted string, and an unquoted suffix immediately after a
/// closing quote (`'a'-Wait`) splits into a second argument. Requiring every
/// quote pair on Windows to start and end at whitespace or a command separator
/// closes both parser desyncs.
fn has_windows_mid_token_quote(command: &str) -> bool {
    let chars: Vec<char> = command.chars().collect();
    let is_boundary = |character: Option<char>| match character {
        None => true,
        Some(ch) => matches!(ch, ' ' | '\t' | ';' | '|' | '&'),
    };
    let mut single = false;
    let mut double = false;
    for (index, &character) in chars.iter().enumerate() {
        let previous = index.checked_sub(1).map(|i| chars[i]);
        let next = chars.get(index + 1).copied();
        if single {
            if character == '\'' {
                if !is_boundary(next) {
                    return true;
                }
                single = false;
            }
            continue;
        }
        if double {
            if character == '"' {
                if !is_boundary(next) {
                    return true;
                }
                double = false;
            }
            continue;
        }
        match character {
            '\'' => {
                if !is_boundary(previous) {
                    return true;
                }
                single = true;
            }
            '"' => {
                if !is_boundary(previous) {
                    return true;
                }
                double = true;
            }
            _ => {}
        }
    }
    single || double
}

/// Finds the first unquoted `&&` or `;` in a Windows command.
fn find_unquoted_windows_cd_separator(command: &str) -> Option<(usize, usize, bool)> {
    let bytes = command.as_bytes();
    let mut single = false;
    let mut double = false;
    let mut index = 0;
    while index < bytes.len() {
        let byte = bytes[index];
        if single {
            if byte == b'\'' {
                single = false;
            }
            index += 1;
            continue;
        }
        if double {
            if byte == b'"' {
                double = false;
            }
            index += 1;
            continue;
        }
        match byte {
            b'\'' => {
                single = true;
                index += 1;
            }
            b'"' => {
                double = true;
                index += 1;
            }
            b';' => return Some((index, 1, true)),
            b'&' if bytes.get(index + 1) == Some(&b'&') => return Some((index, 2, false)),
            _ => index += 1,
        }
    }
    None
}

/// Finds the first `&&` outside quotes.
///
/// POSIX shells let a backslash escape the next character outside single
/// quotes; Windows PowerShell and `cmd.exe` treat it as a literal path
/// separator, so it never hides a quote or separator there.
fn find_unquoted_double_amp(command: &str, style: PathStyle) -> Option<usize> {
    let bytes = command.as_bytes();
    let mut single = false;
    let mut double = false;
    let mut index = 0;
    while index < bytes.len() {
        let byte = bytes[index];
        if single {
            if byte == b'\'' {
                single = false;
            }
            index += 1;
            continue;
        }
        if double {
            if byte == b'\\' && style == PathStyle::Posix {
                index += 2;
                continue;
            }
            if byte == b'"' {
                double = false;
            }
            index += 1;
            continue;
        }
        match byte {
            b'\'' => {
                single = true;
                index += 1;
            }
            b'"' => {
                double = true;
                index += 1;
            }
            b'\\' if style == PathStyle::Posix => index += 2,
            b'&' if bytes.get(index + 1) == Some(&b'&') => return Some(index),
            _ => index += 1,
        }
    }
    None
}

/// Removes safe stderr redirect tokens from one command for `style`.
///
/// On POSIX, standalone `2>/dev/null` and `2>&1` at a word boundary outside
/// quotes disappear. On Windows, only standalone `2>&1` disappears (merging
/// stderr into stdout never opens a file in either PowerShell or `cmd.exe`,
/// while `2>/dev/null` and `2>$null` stay refused because `cmd.exe` would open
/// a file on disk). Every other `>` or `<` stays for the caller to refuse.
fn strip_safe_redirections(command: &str, style: PathStyle) -> String {
    let safe: &[&str] = match style {
        PathStyle::Posix => &["2>/dev/null", "2>&1"],
        PathStyle::Windows => &["2>&1"],
    };
    let chars: Vec<char> = command.chars().collect();
    let mut out = String::with_capacity(command.len());
    let mut single = false;
    let mut double = false;
    let mut i = 0;
    while i < chars.len() {
        let character = chars[i];
        if single {
            out.push(character);
            single = character != '\'';
            i += 1;
            continue;
        }
        if double {
            out.push(character);
            if character == '\\' && style == PathStyle::Posix {
                if let Some(&next) = chars.get(i + 1) {
                    out.push(next);
                    i += 2;
                    continue;
                }
            } else if character == '"' {
                double = false;
            }
            i += 1;
            continue;
        }
        match character {
            '\'' => {
                single = true;
                out.push(character);
                i += 1;
            }
            '"' => {
                double = true;
                out.push(character);
                i += 1;
            }
            '\\' if style == PathStyle::Posix => {
                out.push(character);
                if let Some(&next) = chars.get(i + 1) {
                    out.push(next);
                    i += 2;
                } else {
                    i += 1;
                }
            }
            _ => {
                let previous = i.checked_sub(1).map(|index| chars[index]);
                let stripped = safe.iter().find_map(|token| {
                    let token: Vec<char> = token.chars().collect();
                    (chars.get(i..i + token.len()) == Some(token.as_slice())
                        && is_redirection_boundary(previous)
                        && is_redirection_boundary(chars.get(i + token.len()).copied()))
                    .then_some(token.len())
                });
                if let Some(length) = stripped {
                    i += length;
                } else {
                    out.push(character);
                    i += 1;
                }
            }
        }
    }
    out
}

/// Removes POSIX-safe stderr redirect tokens from one command.
fn strip_posix_safe_redirections(command: &str) -> String {
    strip_safe_redirections(command, PathStyle::Posix)
}

/// Returns whether one character separates a bare shell token that a
/// redirection or grouping allowance recognizes.
fn is_word_separator(character: char) -> bool {
    character.is_whitespace() || matches!(character, '|' | ';' | '&')
}

/// Returns whether a boundary beside a bare token is a word boundary.
fn is_bare_token_boundary(character: Option<char>) -> bool {
    match character {
        None => true,
        Some(character) => is_word_separator(character),
    }
}

/// Returns whether a boundary beside `2>/dev/null` or `2>&1` is allowed.
///
/// A trailing `&` is refused so `2>/dev/null&` cannot hide backgrounding.
fn is_redirection_boundary(character: Option<char>) -> bool {
    match character {
        None => true,
        Some(character) => is_word_separator(character) && character != '&',
    }
}

/// Removes standalone `\(` and `\)` group tokens from `find` segments.
///
/// A token is recognized only outside quotes, only when it stands alone as a
/// word, and only after a segment whose first word is a literal `find`. Every
/// other parenthesis or backslash stays in the text for the caller to refuse,
/// and stripping stops at `;`, `|`, and `&` so another command's segment
/// cannot borrow the allowance.
fn strip_find_group_tokens(command: &str) -> String {
    let chars: Vec<char> = command.chars().collect();
    let mut out = String::with_capacity(command.len());
    let mut single = false;
    let mut double = false;
    let mut i = 0;
    let mut in_word = false;
    let mut first_word = String::new();
    let mut first_word_quoted = false;
    let mut words_in_segment = 0;
    let mut first_word_is_find = false;
    while i < chars.len() {
        let character = chars[i];
        if single {
            out.push(character);
            single = character != '\'';
            i += 1;
            continue;
        }
        if double {
            out.push(character);
            if character == '\\' {
                if let Some(&next) = chars.get(i + 1) {
                    out.push(next);
                    i += 2;
                    continue;
                }
            } else if character == '"' {
                double = false;
            }
            i += 1;
            continue;
        }
        let standalone_group = character == '\\'
            && matches!(chars.get(i + 1), Some('(' | ')'))
            && first_word_is_find
            && !in_word
            && is_bare_token_boundary(i.checked_sub(1).and_then(|index| chars.get(index)).copied())
            && is_bare_token_boundary(chars.get(i + 2).copied());
        if standalone_group {
            i += 2;
            continue;
        }
        match character {
            '\'' => {
                single = true;
                in_word = true;
                if words_in_segment == 0 {
                    first_word_quoted = true;
                }
                out.push(character);
                i += 1;
            }
            '"' => {
                double = true;
                in_word = true;
                if words_in_segment == 0 {
                    first_word_quoted = true;
                }
                out.push(character);
                i += 1;
            }
            character if is_word_separator(character) => {
                if in_word {
                    if words_in_segment == 0 {
                        first_word_is_find = !first_word_quoted && first_word == "find";
                    }
                    words_in_segment += 1;
                    in_word = false;
                }
                if matches!(character, '|' | ';' | '&') {
                    words_in_segment = 0;
                    first_word_is_find = false;
                    first_word.clear();
                    first_word_quoted = false;
                }
                out.push(character);
                i += 1;
            }
            '\\' => {
                out.push(character);
                in_word = true;
                if words_in_segment == 0 {
                    first_word_quoted = true;
                }
                if let Some(&next) = chars.get(i + 1) {
                    out.push(next);
                    i += 2;
                } else {
                    i += 1;
                }
            }
            character => {
                in_word = true;
                if words_in_segment == 0 {
                    first_word.push(character);
                }
                out.push(character);
                i += 1;
            }
        }
    }
    out
}

/// Returns whether a character lets a shell read words the classifier cannot.
///
/// PowerShell treats the Unicode quotation marks as quotes, and POSIX shells
/// treat the Unicode dashes as option prefixes, so `rg “--pre=x” y` would
/// look like one literal word to an ASCII-only splitter. Non-ASCII whitespace
/// and control characters split or hide words the same way. `cmd.exe` also
/// expands `%VAR%` and strips `^` as an escape, so the whitelist refuses both
/// on every platform; a read-only command rarely needs them.
fn has_ambiguous_shell_character(command: &str) -> bool {
    command.chars().any(|character| {
        matches!(
            character,
            '^' | '%'
                | '\u{00AB}'
                | '\u{00BB}'
                | '\u{2010}'..='\u{2015}'
                | '\u{2018}'..='\u{201F}'
                | '\u{2032}'..='\u{2037}'
                | '\u{2039}'..='\u{203A}'
                | '\u{2212}'
                | '\u{300C}'..='\u{300F}'
                | '\u{FE58}'
                | '\u{FE63}'
                | '\u{FF02}'
                | '\u{FF07}'
                | '\u{FF0D}'
        ) || (!character.is_ascii() && (character.is_control() || character.is_whitespace()))
    })
}

/// Returns whether one command segment starts with a read-only command and
/// carries no flag that can write or execute.
///
/// A flag can be attached to its option (`-oFILE`, `-s2020`, `--exec=rm`), so
/// a short-option cluster is inspected letter by letter rather than compared
/// whole: `fd -xrm` runs a command exactly as `fd -x rm` does. The words are
/// split with shell quoting removed, so `find '-delete'` is the same command.
fn read_only_shell_segment(segment: &str, style: PathStyle) -> bool {
    let Some(words) = shell_words(segment, style) else {
        return false;
    };
    let Some((command, args)) = words.split_first() else {
        return false;
    };
    let command = command.as_str();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    // PowerShell-only directory listing (`Get-ChildItem`, `gci`) accepts
    // single-quoted literals and safe path wildcards (`*`, `?`), while
    // `cmd.exe`-shared / native names (`dir`, `ls`) stay stricter and refuse
    // single quotes, wildcards, and commas.
    let raw_head_plain = segment
        .split_whitespace()
        .next()
        .is_some_and(|head| !head.contains(['\'', '"', '*', '?', ',']));
    if style == PathStyle::Windows
        && raw_head_plain
        && (command.eq_ignore_ascii_case("get-childitem") || command.eq_ignore_ascii_case("gci"))
    {
        if has_unquoted_chars(segment, PathStyle::Windows, &[',']) {
            return false;
        }
        return powershell_directory_list_is_read_only(&args);
    }
    if style == PathStyle::Windows
        && raw_head_plain
        && (command.eq_ignore_ascii_case("dir") || command.eq_ignore_ascii_case("ls"))
    {
        if segment.contains('\'')
            || has_unquoted_chars(segment, PathStyle::Windows, &['*', '?', ','])
        {
            return false;
        }
        return powershell_directory_list_is_read_only(&args);
    }
    if style == PathStyle::Windows
        && raw_head_plain
        && let Some(cmdlet) = PowerShellReadOnlyCmdlet::parse(command)
    {
        if !cmdlet.allows_wildcards()
            && has_unquoted_chars(segment, PathStyle::Windows, &['*', '?'])
        {
            return false;
        }
        if has_unquoted_chars(segment, PathStyle::Windows, &[','])
            && !(cmdlet.allows_property_commas()
                && powershell_commas_are_safe_property_lists(segment))
        {
            return false;
        }
        return cmdlet.arguments_are_read_only(&args);
    }
    if style == PathStyle::Windows {
        // Native Windows executables parse `\"` through CRT
        // `CommandLineToArgvW` as an escaped literal quote, whereas
        // PowerShell and `cmd.exe` treat `\` as a path separator. Windows
        // PowerShell 5.1 also collapses `""` inside a double-quoted argument
        // into an unescaped literal `"` when forwarding to native binaries
        // (turning `fd "a"" -x calc.exe ""b"` into `fd.exe "a" -x calc.exe "b"`),
        // and `cmd.exe` does not treat `'` as quoting. Native binaries also
        // stay closed to unquoted `*`, `?`, and `,`.
        if segment.contains('\'')
            || segment.contains("\\\"")
            || segment.contains("\"\"")
            || has_unquoted_chars(segment, PathStyle::Windows, &['*', '?', ','])
        {
            return false;
        }
        // PowerShell parses single-dash words as parameter names on its
        // cmdlets and aliases, `cmd.exe` utilities parse `/`-prefixed words as
        // switches (for example `sort /o out.txt`), and PowerShell resolves
        // `where` to `Where-Object`. Only the explicit PowerShell cmdlet
        // allowlists above accept Windows switches, so every other single-dash
        // switch, slash switch, and `where` fail closed.
        if command.eq_ignore_ascii_case("where")
            || args
                .iter()
                .any(|arg| (arg.starts_with('-') && !arg.starts_with("--")) || arg.starts_with('/'))
        {
            return false;
        }
    }
    // The `neha` CLI is never trusted as a whole: only its named read-only
    // subcommands, with their exact arguments, classify as read-only.
    if command == "neha" {
        return read_only_neha_cli(&args);
    }
    if !READ_ONLY_COMMANDS.contains(&command) {
        return false;
    }
    // An option this list does not name may write a file, run a program, or
    // change the machine; a bare `--` is refused too, so no value is ever
    // mistaken for a command's own argument in the checks below. `echo` is
    // the one command exempt: no option it parses does any of these, so a
    // dash word is text to print.
    if command != "echo"
        && args
            .iter()
            .any(|arg| arg.starts_with("--") && !long_option_is_read_only(arg))
    {
        return false;
    }
    match command {
        // `find` can run a command or delete through a predicate flag.
        "find" => !args.iter().any(|arg| {
            [
                "-exec", "-execdir", "-ok", "-okdir", "-delete", "-fprint", "-fprintf", "-fls",
            ]
            .iter()
            .any(|flag| arg.starts_with(flag))
        }),
        // `fd` runs a command with `-x`, `-X`, `--exec`, or `--exec-batch`;
        // the option may carry its value attached.
        "fd" => !args.iter().any(|arg| {
            arg.starts_with("--exec") || short_cluster_has(arg, 'x') || short_cluster_has(arg, 'X')
        }),
        // `rg --pre` (and `--pre=COMMAND`) runs a command to produce input.
        "rg" => !args
            .iter()
            .any(|arg| *arg == "--pre" || arg.starts_with("--pre=")),
        "git" => read_only_git(&args),
        // `env` with a flag can run a program: `env -S '<command>'` splits and
        // executes its text, and every other flag changes the run. Only bare
        // assignments are inert.
        "env" => {
            !args.iter().any(|arg| arg.starts_with('-')) && args.iter().all(|arg| arg.contains('='))
        }
        // `file -C` compiles the magic database, which writes a cache file.
        "file" => !args.iter().any(|arg| short_cluster_has(arg, 'C')),
        // `date -s` (and its attached form) and `date --set` set the clock;
        // macOS and BSD `date` take the new time as a positional argument
        // (`date 010100002026`), so any non-option word is refused.
        "date" => {
            !args
                .iter()
                .any(|arg| arg.starts_with("--set") || short_cluster_has(arg, 's'))
                && !args.iter().any(|arg| !arg.starts_with('-'))
        }
        // `printf -v VAR ...` (bash and other POSIX shells) assigns a shell
        // variable and can rewrite `PATH` or `HOME` for the rest of the
        // command. Printing a format string needs no option, so any
        // dash-prefixed argument is refused.
        "printf" => !args.iter().any(|arg| arg.starts_with('-')),
        // `echo` prints its words: `-n`, `-e`, and `-E` only change the
        // output, so a dash word such as the `---` separator is text, not an
        // option. A bare `--` is refused as for every command.
        "echo" => !args.contains(&"--"),
        // `hostname NAME` renames the machine.
        "hostname" => args.is_empty(),
        // `tree -o FILE` writes a report; a cluster may carry the value.
        "tree" => !args
            .iter()
            .any(|arg| arg.starts_with("--output") || short_cluster_has(arg, 'o')),
        // `sort -o FILE` (and its attached or long forms) writes its output to
        // a file instead of stdout.
        "sort" => !args
            .iter()
            .any(|arg| arg.starts_with("--output") || short_cluster_has(arg, 'o')),
        // `df --sync` flushes every filesystem to disk before reporting.
        "df" => !args.iter().any(|arg| arg.starts_with("--sync")),
        // `free -s` never returns, and `-c` repeats with a pause between
        // prints (`--count` passes the shared long-option list on its own).
        // An inspection takes one snapshot.
        "free" => !args.iter().any(|arg| {
            short_cluster_has(arg, 's')
                || short_cluster_has(arg, 'c')
                || arg.starts_with("--seconds")
                || arg.starts_with("--count")
        }),
        // `command` normally runs its arguments as a program; only the `-v`
        // lookup form reports a name's resolution and runs nothing. At least
        // one target is required and no later argument may look like an
        // option, so `command rm -rf /` and `command -v -p x` stay refused.
        "command" => {
            args.len() >= 2 && args[0] == "-v" && !args[1..].iter().any(|arg| arg.starts_with('-'))
        }
        _ => true,
    }
}

/// Returns whether the `neha` CLI subcommand and its arguments are read-only.
///
/// Only the named listing and Page-show forms pass, and each takes its exact
/// arguments. `/json`-style flags, write commands, and the bare program stay
/// refused. `page get` writes a file and `file list` does not exist, so both
/// stay refused.
fn read_only_neha_cli(args: &[&str]) -> bool {
    let Some((family, rest)) = args.split_first() else {
        return false;
    };
    let Some((subcommand, rest)) = rest.split_first() else {
        return false;
    };
    let list_flags = rest.is_empty() || rest == ["--json"];
    match (*family, *subcommand) {
        ("library", "list")
        | ("task", "list")
        | ("board", "list")
        | ("bot", "list")
        | ("computer", "list")
        | ("automation", "list")
        | ("group", "list")
        | ("skill", "list") => list_flags,
        ("page", "list") => list_flags || matches!(rest, ["--bot", id] if safe_cli_value(id)),
        ("page", "show") => matches!(rest, [id] if safe_cli_value(id)),
        _ => false,
    }
}

/// Returns whether a PowerShell directory listing carries only read-only
/// parameters.
///
/// Paths and quoted literals stand on their own; every parameter name is
/// checked against the small read-only set, so `-OutFile`, `/s`, and any
/// unknown switch fail closed.
fn powershell_directory_list_is_read_only(args: &[&str]) -> bool {
    let mut index = 0;
    while let Some(arg) = args.get(index).copied() {
        if arg.is_empty() || arg.starts_with('/') || arg.starts_with("--") {
            return false;
        }
        if let Some(name) = arg.strip_prefix('-') {
            let name = name.to_ascii_lowercase();
            match name.as_str() {
                "recurse" | "force" | "name" | "file" | "directory" | "hidden" | "readonly"
                | "system" => index += 1,
                "path" | "literalpath" | "filter" | "include" | "exclude" | "depth"
                | "attributes" | "erroraction" | "errorvariable" => {
                    let Some(value) = args.get(index + 1).copied() else {
                        return false;
                    };
                    if !safe_cli_value(value) {
                        return false;
                    }
                    index += 2;
                }
                _ => return false,
            }
        } else {
            index += 1;
        }
    }
    true
}

/// The Windows PowerShell cmdlets whose whole output is a read of the machine.
///
/// Each cmdlet carries its own small parameter whitelist below: a switch that
/// can write (`-OutFile`), capture output into a variable (`-OutVariable`), or
/// is unknown fails closed. None of these names exist as built-ins in `cmd.exe`.
#[derive(Clone, Copy)]
enum PowerShellReadOnlyCmdlet {
    GetContent,
    SelectString,
    GetLocation,
    TestPath,
    GetItem,
    MeasureObject,
    SelectObject,
    SortObject,
    FormatTable,
    FormatList,
    OutString,
}

/// The parameters one read-only PowerShell cmdlet accepts.
struct PowerShellParameters {
    switches: &'static [&'static str],
    values: &'static [&'static str],
    positional: bool,
}

impl PowerShellReadOnlyCmdlet {
    /// Reads one PowerShell-only cmdlet name or alias, ignoring ASCII case.
    fn parse(command: &str) -> Option<Self> {
        [
            ("get-content", Self::GetContent),
            ("gc", Self::GetContent),
            ("select-string", Self::SelectString),
            ("sls", Self::SelectString),
            ("get-location", Self::GetLocation),
            ("gl", Self::GetLocation),
            ("test-path", Self::TestPath),
            ("get-item", Self::GetItem),
            ("gi", Self::GetItem),
            ("measure-object", Self::MeasureObject),
            ("measure", Self::MeasureObject),
            ("select-object", Self::SelectObject),
            ("select", Self::SelectObject),
            ("sort-object", Self::SortObject),
            ("format-table", Self::FormatTable),
            ("ft", Self::FormatTable),
            ("format-list", Self::FormatList),
            ("fl", Self::FormatList),
            ("out-string", Self::OutString),
        ]
        .into_iter()
        .find_map(|(name, cmdlet)| command.eq_ignore_ascii_case(name).then_some(cmdlet))
    }

    /// Whether this cmdlet accepts path/filter/property wildcards (`*`, `?`).
    const fn allows_wildcards(self) -> bool {
        !matches!(self, Self::GetLocation | Self::OutString)
    }

    /// Whether this cmdlet accepts bare comma-separated property lists
    /// (`Name, Length, LastWriteTime`).
    const fn allows_property_commas(self) -> bool {
        matches!(
            self,
            Self::SelectObject | Self::SortObject | Self::FormatTable | Self::FormatList
        )
    }

    /// Returns whether the arguments stay inside this cmdlet's read-only
    /// whitelist.
    fn parameters(self) -> PowerShellParameters {
        match self {
            Self::GetContent => PowerShellParameters {
                switches: &["raw", "asbytestream"],
                values: &[
                    "path",
                    "literalpath",
                    "totalcount",
                    "head",
                    "tail",
                    "first",
                    "last",
                    "readcount",
                    "encoding",
                    "delimiter",
                    "filter",
                    "include",
                    "exclude",
                    "erroraction",
                ],
                positional: true,
            },
            Self::SelectString => PowerShellParameters {
                switches: &[
                    "simplematch",
                    "casesensitive",
                    "notmatch",
                    "allmatches",
                    "quiet",
                    "list",
                    "raw",
                    "noemphasis",
                ],
                values: &[
                    "pattern",
                    "path",
                    "literalpath",
                    "include",
                    "exclude",
                    "encoding",
                    "context",
                    "culture",
                    "erroraction",
                ],
                positional: true,
            },
            Self::GetLocation => PowerShellParameters {
                switches: &["stack"],
                values: &["psprovider", "psdrive", "erroraction"],
                positional: false,
            },
            Self::TestPath => PowerShellParameters {
                switches: &["isvalid"],
                values: &[
                    "path",
                    "literalpath",
                    "pathtype",
                    "filter",
                    "include",
                    "exclude",
                    "newerthan",
                    "olderthan",
                    "erroraction",
                ],
                positional: true,
            },
            Self::GetItem => PowerShellParameters {
                switches: &["force"],
                values: &[
                    "path",
                    "literalpath",
                    "filter",
                    "include",
                    "exclude",
                    "stream",
                    "erroraction",
                ],
                positional: true,
            },
            Self::MeasureObject => PowerShellParameters {
                switches: &[
                    "line",
                    "word",
                    "character",
                    "ignorewhitespace",
                    "ignorecase",
                    "allstats",
                    "sum",
                    "average",
                    "maximum",
                    "minimum",
                    "standarddeviation",
                ],
                values: &["property", "erroraction"],
                positional: true,
            },
            Self::SelectObject => PowerShellParameters {
                switches: &["unique"],
                values: &[
                    "property",
                    "first",
                    "last",
                    "skip",
                    "skiplast",
                    "index",
                    "excludeproperty",
                    "expandproperty",
                    "erroraction",
                ],
                positional: true,
            },
            Self::SortObject => PowerShellParameters {
                switches: &["descending", "unique", "casesensitive", "stable"],
                values: &["property", "top", "bottom", "culture", "erroraction"],
                positional: true,
            },
            Self::FormatTable => PowerShellParameters {
                switches: &["autosize", "wrap", "hidetableheaders"],
                values: &["property", "groupby", "view", "erroraction"],
                positional: true,
            },
            Self::FormatList => PowerShellParameters {
                switches: &["force"],
                values: &["property", "groupby", "view", "erroraction"],
                positional: true,
            },
            Self::OutString => PowerShellParameters {
                switches: &["stream"],
                values: &["width", "erroraction"],
                positional: false,
            },
        }
    }

    /// Returns whether one cmdlet call names only read-only parameters.
    fn arguments_are_read_only(self, args: &[&str]) -> bool {
        let spec = self.parameters();
        let forbid_braces = self.allows_property_commas();
        let mut index = 0;
        while let Some(arg) = args.get(index).copied() {
            if arg.is_empty()
                || arg.starts_with('/')
                || arg.starts_with("--")
                || (forbid_braces && arg.contains(['{', '}']))
            {
                return false;
            }
            if let Some(name) = arg.strip_prefix('-') {
                let name = name.to_ascii_lowercase();
                if spec.switches.contains(&name.as_str()) {
                    index += 1;
                } else if spec.values.contains(&name.as_str()) {
                    let Some(value) = args.get(index + 1).copied() else {
                        return false;
                    };
                    if !safe_cli_value(value) || (forbid_braces && value.contains(['{', '}'])) {
                        return false;
                    }
                    index += 2;
                } else {
                    return false;
                }
            } else if spec.positional {
                index += 1;
            } else {
                return false;
            }
        }
        true
    }
}

/// Returns whether `text` carries any character in `targets` outside quotes.
fn has_unquoted_chars(text: &str, style: PathStyle, targets: &[char]) -> bool {
    let mut single = false;
    let mut double = false;
    let mut characters = text.chars();
    while let Some(character) = characters.next() {
        if single {
            if character == '\'' {
                single = false;
            }
            continue;
        }
        if double {
            if character == '\\' && style == PathStyle::Posix {
                let _ = characters.next();
            } else if character == '"' {
                double = false;
            }
            continue;
        }
        match character {
            '\'' => single = true,
            '"' => double = true,
            '\\' if style == PathStyle::Posix => {
                let _ = characters.next();
            }
            ch if targets.contains(&ch) => return true,
            _ => {}
        }
    }
    false
}

/// Returns whether every unquoted comma in a PowerShell formatting/selection
/// segment joins plain ASCII property names (`Name, Length, LastWriteTime` or
/// `Name,Length`), never quoted tokens, flags, or expressions.
fn powershell_commas_are_safe_property_lists(segment: &str) -> bool {
    let chars: Vec<char> = segment.chars().collect();
    let mut single = false;
    let mut double = false;
    let is_prop_char = |ch: char| ch.is_ascii_alphanumeric() || ch == '_' || ch == '*';
    for (index, &character) in chars.iter().enumerate() {
        if single {
            if character == '\'' {
                single = false;
            }
            continue;
        }
        if double {
            if character == '"' {
                double = false;
            }
            continue;
        }
        match character {
            '\'' => single = true,
            '"' => double = true,
            ',' => {
                // Both sides of an unquoted comma (skipping spaces/tabs) must
                // belong to a bare ASCII property token: never quotes, flags,
                // slashes, script blocks, or segment boundaries.
                let left = chars[..index]
                    .iter()
                    .rev()
                    .find(|&&ch| ch != ' ' && ch != '\t')
                    .copied();
                let right = chars[index + 1..]
                    .iter()
                    .find(|&&ch| ch != ' ' && ch != '\t')
                    .copied();
                if !left.is_some_and(is_prop_char) || !right.is_some_and(is_prop_char) {
                    return false;
                }
                // Walk the full token on each side of the comma so a flag like
                // `-Property,Name` or quoted `"a",Name` fails closed.
                let left_end = chars[..index]
                    .iter()
                    .rposition(|&ch| ch != ' ' && ch != '\t')
                    .unwrap_or(0);
                let left_start = chars[..=left_end]
                    .iter()
                    .rposition(|&ch| ch.is_whitespace() || ch == ',')
                    .map_or(0, |pos| pos + 1);
                if left_start == 0
                    || left_start > left_end
                    || !chars[left_start..=left_end]
                        .iter()
                        .all(|&ch| is_prop_char(ch))
                {
                    return false;
                }
                let right_start = index
                    + 1
                    + chars[index + 1..]
                        .iter()
                        .position(|&ch| ch != ' ' && ch != '\t')
                        .unwrap_or(0);
                let right_end = chars[right_start..]
                    .iter()
                    .position(|&ch| ch.is_whitespace() || ch == ',')
                    .map_or(chars.len(), |offset| right_start + offset);
                if right_start >= right_end
                    || !chars[right_start..right_end]
                        .iter()
                        .all(|&ch| is_prop_char(ch))
                {
                    return false;
                }
            }
            _ => {}
        }
    }
    true
}

/// Returns whether a CLI argument is a plain value rather than an option.
fn safe_cli_value(value: &str) -> bool {
    !value.is_empty() && !value.starts_with('-')
}

/// Splits one command segment into the words the shell would pass.
///
/// Quotes are removed and a quoted word stays one word, so a flag hidden in
/// quotes (`find '-delete'`) is checked as the flag it becomes. On POSIX a
/// backslash escapes the next character outside single quotes; on Windows it
/// is always a literal path separator. `None` means the text cannot be split
/// with certainty, which fails closed.
pub(super) fn shell_words(segment: &str, style: PathStyle) -> Option<Vec<String>> {
    let mut words = Vec::new();
    let mut current = String::new();
    let mut in_word = false;
    let mut single = false;
    let mut double = false;
    let mut characters = segment.chars();
    while let Some(character) = characters.next() {
        if single {
            if character == '\'' {
                single = false;
            } else {
                current.push(character);
            }
            continue;
        }
        if double {
            match character {
                '"' => double = false,
                '\\' if style == PathStyle::Posix => current.push(characters.next()?),
                _ => current.push(character),
            }
            continue;
        }
        match character {
            '\'' => {
                single = true;
                in_word = true;
            }
            '"' => {
                double = true;
                in_word = true;
            }
            '\\' if style == PathStyle::Posix => {
                current.push(characters.next()?);
                in_word = true;
            }
            c if c.is_whitespace() => {
                if in_word {
                    words.push(std::mem::take(&mut current));
                    in_word = false;
                }
            }
            c => {
                current.push(c);
                in_word = true;
            }
        }
    }
    if single || double {
        return None;
    }
    if in_word {
        words.push(current);
    }
    Some(words)
}

/// Returns whether one short-option argument names `flag`.
///
/// A cluster carries one flag letter per character, and an option that takes
/// a value may attach it, so both `-x` and `-xrm` name `x`. A long option
/// starts with two dashes and never matches a short flag.
fn short_cluster_has(argument: &str, flag: char) -> bool {
    argument
        .strip_prefix('-')
        .filter(|cluster| !cluster.starts_with('-'))
        .is_some_and(|cluster| cluster.chars().any(|candidate| candidate == flag))
}

/// Returns whether the arguments of a `git` segment are read-only.
///
/// Only the listed subcommands are allowed, and every one of them refuses
/// `--output`, which would write a file.
fn read_only_git(args: &[&str]) -> bool {
    let Some((subcommand, rest)) = args.split_first() else {
        return false;
    };
    let read_only = match *subcommand {
        "status" | "log" | "diff" | "show" | "rev-parse" | "ls-files" => true,
        // `git branch --list` only lists branches, but a later short option
        // (`-d`, `-D`, `-m`, `-M`, `-c`, `-C`, `-f`, `-u`) still deletes,
        // renames, copies, forces, or sets the upstream of a branch. A cluster
        // carries the same letters and is refused the same way.
        "branch" => {
            rest.first() == Some(&"--list")
                && !rest.iter().any(|arg| {
                    ['d', 'D', 'm', 'M', 'c', 'C', 'f', 'u']
                        .iter()
                        .any(|flag| short_cluster_has(arg, *flag))
                })
        }
        _ => false,
    };
    read_only
        && !rest.iter().any(|arg| {
            arg.starts_with("--output")
                || arg.starts_with("-O")
                // `--ext-diff` runs the configured external diff driver, and
                // `--textconv` runs a configured text converter.
                || arg.starts_with("--ext-diff")
                || arg.starts_with("--textconv")
        })
}

/// Returns whether one command line expands a glob or a variable.
///
/// The classifier sees the text before the shell expands it, and an unquoted
/// `*` can turn into an option (`date *` with a file named `-s2020`), so any
/// unquoted expansion counts as a mutation. PowerShell also splits an unquoted
/// comma into array elements (`rg "a","--pre=evil" x`) and expands an unquoted
/// `@` as splatting (`rg @args x`), so both count as expansions too. A
/// single-quoted form is literal text and stays allowed; inside double quotes
/// a `$` still expands. On POSIX, a leading `~` or `~/...` word is an allowed
/// home path while `~user` and a mid-word `~` stay refused; Windows keeps
/// refusing unquoted `~`.
fn unquoted_expansion(command: &str, style: PathStyle) -> bool {
    let mut single = false;
    let mut double = false;
    let mut word_start = true;
    let mut characters = command.chars().peekable();
    while let Some(character) = characters.next() {
        if single {
            if character == '\'' {
                single = false;
            }
            continue;
        }
        if double {
            match character {
                '"' => double = false,
                '$' => return true,
                // PowerShell and cmd.exe treat a backslash as a path
                // separator, not an escape, so a quoted Windows path stays
                // one literal word.
                '\\' if style == PathStyle::Windows => {}
                '\\' => return true,
                _ => {}
            }
            continue;
        }
        match character {
            '\'' => {
                single = true;
                word_start = false;
            }
            '"' => {
                double = true;
                word_start = false;
            }
            character if is_word_separator(character) => word_start = true,
            '~' if style == PathStyle::Posix
                && word_start
                && tilde_is_home_prefix(characters.peek().copied()) =>
            {
                word_start = false;
            }
            // A Windows shell uses backslash as a path separator rather than
            // an escape, so a Windows path stays allowed; POSIX keeps refusing
            // a backslash outside quotes. On Windows, `*`, `?`, and `,` are
            // checked per segment so PowerShell-only read-only cmdlets may use
            // safe wildcards and plain property lists while native binaries
            // keep refusing all three.
            '\\' if style == PathStyle::Windows => word_start = false,
            '*' | '?' | ',' if style == PathStyle::Windows => word_start = false,
            '$' | '*' | '?' | '[' | ']' | '{' | '}' | '~' | '\\' | ',' | '@' => return true,
            _ => word_start = false,
        }
    }
    false
}

/// Returns whether the character after a `~` keeps it a home path prefix.
///
/// `~` alone and `~/...` name the home directory; a separator ends the word.
/// Anything else (`~user`, `~foo`, `~]`) makes the `~` an expansion to refuse.
fn tilde_is_home_prefix(next: Option<char>) -> bool {
    match next {
        None => true,
        Some('/') => true,
        Some(character) => is_word_separator(character),
    }
}

/// Returns whether a command carries an odd number of one quote character.
///
/// An unclosed quote means the shell folds the rest of the text into one
/// argument, so the segment split above cannot be trusted.
fn odd_quotes(command: &str) -> bool {
    ['\'', '"'].into_iter().any(|quote| {
        command
            .chars()
            .filter(|candidate| *candidate == quote)
            .count()
            % 2
            == 1
    })
}

/// The cautions one call's Approval Card carries.
///
/// A shell command the classifier proves read-only changes nothing, so it
/// carries no "cannot be undone" badge; every other shell command and every
/// other execution or write tool keeps the caution.
#[must_use]
pub fn cautions_for_call(tool: &str, arguments: &Value) -> Vec<Caution> {
    cautions_for_call_for(tool, arguments, PathStyle::Posix)
}

/// Returns the cautions for one call under the target's path style.
///
/// The recorder passes the card's actual path style so a Windows read-only
/// PowerShell listing drops its caution just as a POSIX listing does.
#[must_use]
pub fn cautions_for_call_for(tool: &str, arguments: &Value, style: PathStyle) -> Vec<Caution> {
    if tool == neha_loop::tools::SHELL
        && arguments
            .get("command")
            .and_then(Value::as_str)
            .is_some_and(|command| is_read_only_shell_command_for(command, style))
    {
        return Vec::new();
    }
    cautions(tool)
}

/// The cautions the User reads before allowing the action.
///
/// The tools that change the machine carry the caution that the action cannot
/// be undone. Every other tool carries no caution: whether an action changes
/// sign-in or security settings, or shares data outside the Chat, is not
/// derivable from the tool alone.
pub fn cautions(tool: &str) -> Vec<Caution> {
    match tool {
        neha_loop::tools::SHELL
        | neha_loop::tools::PROCESS_START
        | neha_loop::tools::WRITE_FILE
        | neha_loop::tools::EDIT_FILE
        | neha_loop::tools::RUN_SKILL_SCRIPT => vec![Caution::NotUndoable],
        _ => Vec::new(),
    }
}

/// Returns whether a shell command starts with a rule's prefix at a word
/// boundary.
///
/// A lasting prefix names a command word (`ls`, `git status`), not a string
/// fragment: `ls` must not cover `lsof` or `lsblk`. A half-typed command line
/// often starts with whitespace, so leading whitespace is ignored. A prefix
/// that itself contains whitespace keeps its meaning, and one that ends in
/// whitespace already carries the boundary. A record written before rule
/// validation could name an empty shell prefix, which always meant every
/// command on its Computer; it keeps that meaning, and no current command can
/// write one. This is the one command-prefix rule both matching and ask-rule
/// coverage read.
pub(super) fn command_prefix_matches(command: &str, prefix: &str) -> bool {
    if prefix.is_empty() {
        return true;
    }
    let command = command.trim_start_matches([' ', '\t']);
    let Some(rest) = command.strip_prefix(prefix) else {
        return false;
    };
    rest.is_empty()
        || rest.starts_with([' ', '\t'])
        || prefix.ends_with(' ')
        || prefix.ends_with('\t')
}

/// Returns whether an Allow shell prefix covers one command.
///
/// The command must be a single safe statement, a safe POSIX stderr redirect,
/// or a pipeline whose right-hand stages are proven read-only. The prefix then
/// has to match at a command-word boundary against the command as written. On
/// Windows, where command names ignore ASCII case, the comparison folds case so
/// a lowercase derived prefix still covers `Get-ChildItem`; the command's path
/// is never folded, so `./git` or `C:\tmp\git.exe` stays a different command.
pub(super) fn allow_command_matches(command: &str, prefix: &str, style: PathStyle) -> bool {
    let Some(first_stage) = allow_shell_first_stage(command, style) else {
        return false;
    };
    if command_prefix_matches(&first_stage, prefix) {
        return true;
    }
    style == PathStyle::Windows
        && command_prefix_matches(&fold_first_word(&first_stage), &fold_first_word(prefix))
}

/// Lowercases ASCII letters in the leading shell word only.
///
/// Windows resolves command names case-insensitively, while a subcommand or
/// argument after the first space keeps its exact spelling.
fn fold_first_word(text: &str) -> String {
    let text = text.trim_start_matches([' ', '\t']);
    match text.find([' ', '\t']) {
        Some(index) => format!("{}{}", text[..index].to_ascii_lowercase(), &text[index..]),
        None => text.to_ascii_lowercase(),
    }
}

/// Returns the first stage of a shell command whose whole form an Allow prefix
/// may cover, or `None` when the form needs a one-time User answer.
///
/// A safe form is one statement (with POSIX `2>&1` or `2>/dev/null` redirected
/// away) or a pipeline whose stages after the first are each proven read-only.
/// Any other statement separator, backgrounding, substitution, redirection,
/// parenthesis, or unbalanced quote is refused rather than judged by a prefix.
pub(super) fn allow_shell_first_stage(command: &str, style: PathStyle) -> Option<String> {
    if style == PathStyle::Windows
        && (command.contains('\'') || has_windows_mid_token_quote(command))
    {
        return None;
    }
    if has_ambiguous_shell_character(command) {
        return None;
    }
    let stripped = if style == PathStyle::Posix {
        strip_posix_safe_redirections(command)
    } else {
        command.to_owned()
    };
    if stripped.trim().is_empty() {
        return None;
    }
    let mut single = false;
    let mut double = false;
    let mut pipes = Vec::new();
    let mut characters = stripped.char_indices().peekable();
    while let Some((index, character)) = characters.next() {
        if single {
            if character == '\'' {
                single = false;
            }
            continue;
        }
        if double {
            match character {
                '"' => double = false,
                '`' => return None,
                '$' if characters.peek().is_some_and(|&(_, next)| next == '(') => {
                    return None;
                }
                '\\' if style == PathStyle::Posix => {
                    characters.next()?;
                }
                _ => {}
            }
            continue;
        }
        match character {
            '\'' => single = true,
            '"' => double = true,
            '`' | ';' | '&' | '>' | '<' | '(' | ')' | '\n' | '\r' => return None,
            '$' if characters.peek().is_some_and(|&(_, next)| next == '(') => {
                return None;
            }
            '\\' if style == PathStyle::Posix => {
                characters.next()?;
            }
            '|' => {
                if characters.peek().is_some_and(|&(_, next)| next == '|') {
                    return None;
                }
                pipes.push(index);
            }
            other
                if other != ' '
                    && other != '\t'
                    && (other.is_whitespace() || other.is_control()) =>
            {
                return None;
            }
            _ => {}
        }
    }
    if single || double {
        return None;
    }
    let mut stage_start = 0;
    let mut first = None;
    for pipe in pipes {
        let stage = stripped[stage_start..pipe].trim();
        if stage.is_empty() {
            return None;
        }
        if first.is_none() {
            first = Some(stage.to_owned());
        } else if !is_read_only_shell_command_for(stage, style) {
            return None;
        }
        stage_start = pipe + 1;
    }
    let stage = stripped[stage_start..].trim();
    if stage.is_empty() {
        return None;
    }
    match first {
        Some(first) => {
            if !is_read_only_shell_command_for(stage, style) {
                return None;
            }
            Some(first)
        }
        None => Some(stage.to_owned()),
    }
}

/// The canonical first word of one command path.
///
/// The basename follows the target's path style, then folds ASCII case (a
/// Windows command name is case-insensitive, and a POSIX prefix records the
/// same name for `/usr/bin/git` and `git`), drops a trailing `.exe`, and drops
/// a trailing version suffix such as `python3.12` or `node20`. An empty result
/// names nothing.
fn normalize_shell_word(word: &str, style: PathStyle) -> Option<String> {
    let base = match style {
        PathStyle::Posix => word.rsplit('/').next()?,
        PathStyle::Windows => word.rsplit(['/', '\\']).next()?,
    };
    let mut name = base.to_ascii_lowercase();
    if let Some(stripped) = name.strip_suffix(".exe") {
        name = stripped.to_owned();
    }
    let version_start = name
        .char_indices()
        .rev()
        .take_while(|&(_, character)| character.is_ascii_digit() || character == '.')
        .last()
        .map(|(index, _)| index)
        .unwrap_or(name.len());
    let suffix = &name[version_start..];
    if !suffix.is_empty() && suffix.chars().any(|character| character.is_ascii_digit()) {
        name.truncate(version_start);
    }
    if name.is_empty()
        || !name.chars().all(|character| {
            character.is_ascii_alphanumeric() || matches!(character, '.' | '_' | '-' | '+')
        })
    {
        return None;
    }
    Some(name)
}

/// Returns whether a normalized first word must never become a lasting rule.
///
/// Interpreters, wrappers, and destructive programs can run or destroy whatever
/// a later word names, so consenting to the program once authorizes far more
/// than the action the User saw. Shell builtins that change the shell's own
/// state are refused for the same reason.
fn unsafe_shell_word(word: &str) -> bool {
    matches!(
        word,
        "sh" | "bash"
            | "zsh"
            | "fish"
            | "cmd"
            | "powershell"
            | "pwsh"
            | "node"
            | "ruby"
            | "perl"
            | "rm"
            | "mv"
            | "dd"
            | "curl"
            | "wget"
            | "sudo"
            | "env"
            | "xargs"
            | "nohup"
            | "timeout"
            | "exec"
            | "eval"
            | "open"
            | "start"
            | "command"
            | "cd"
            | "export"
            | "unset"
            | "set"
            | "source"
            | "alias"
            | "unalias"
            | "trap"
            | "builtin"
            | "kill"
            | "time"
            | "watch"
            | "nice"
            | "stdbuf"
            | "setsid"
            | "npx"
            | "pnpx"
            | "parallel"
            | "ssh"
    ) || word.starts_with("python")
        || word.starts_with("powershell")
        || word.starts_with("start-")
}

/// Returns whether a leading shell word is an environment assignment.
fn looks_like_env_assignment(word: &str) -> bool {
    let Some((name, _)) = word.split_once('=') else {
        return false;
    };
    !name.is_empty()
        && name
            .chars()
            .next()
            .is_some_and(|character| character.is_ascii_alphabetic() || character == '_')
        && name
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || character == '_')
}

/// Returns whether a later word names a plain subcommand a lasting prefix can
/// carry.
fn safe_prefix_word(word: &str) -> bool {
    !word.is_empty()
        && !word.starts_with('-')
        && word
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || matches!(character, '_' | '-'))
}

/// The flat subcommand-style CLIs whose lasting prefix carries one subcommand.
///
/// `docker` (with its `compose` family) and `neha` (with its family and
/// subcommand) are handled separately because their prefixes carry three words.
const SUBCOMMAND_CLIS: [&str; 7] = ["git", "cargo", "npm", "pnpm", "yarn", "kubectl", "gh"];

/// Returns the shell prefix an "Always allow" records for one command.
///
/// This is the one authority for both the Approval card's lasting scope and the
/// Rule it writes. A command that is compound, prefixed by an environment
/// assignment, starts with an interpreter/wrapper/destructive program, or names
/// a subcommand CLI without its subcommand (or with a global option before it)
/// makes no lasting rule at all.
pub(super) fn lasting_shell_prefix(command: &str, style: PathStyle) -> Option<String> {
    let first_stage = allow_shell_first_stage(command, style)?;
    let words = shell_words(first_stage.trim(), style)?;
    let first = words.first()?;
    if looks_like_env_assignment(first) {
        return None;
    }
    let word = normalize_shell_word(first, style)?;
    if unsafe_shell_word(&word) {
        return None;
    }
    if word == "neha" {
        let family = words.get(1)?;
        let subcommand = words.get(2)?;
        if !safe_prefix_word(family) || !safe_prefix_word(subcommand) {
            return None;
        }
        return Some(format!("{word} {family} {subcommand}"));
    }
    if word == "docker" {
        let subcommand = words.get(1)?;
        if !safe_prefix_word(subcommand) {
            return None;
        }
        if subcommand.eq_ignore_ascii_case("compose") {
            let nested = words.get(2)?;
            if !safe_prefix_word(nested) {
                return None;
            }
            return Some(format!("{word} {subcommand} {nested}"));
        }
        return Some(format!("{word} {subcommand}"));
    }
    if SUBCOMMAND_CLIS.contains(&word.as_str()) {
        let subcommand = words.get(1)?;
        if !safe_prefix_word(subcommand) {
            return None;
        }
        return Some(format!("{word} {subcommand}"));
    }
    Some(word)
}

#[cfg(test)]
mod long_option_tests {
    #[test]
    fn safe_high_frequency_long_options_are_trusted_and_write_or_exec_options_fail_closed() {
        for option in [
            "--files-with-matches",
            "--files-without-match",
            "--count-matches",
            "--iglob",
            "--type-not",
            "--stats",
            "--column",
            "--max-filesize",
            "--max-line-length",
            "--summarize",
            "--total",
            "--apparent-size",
            "--one-file-system",
            "--lines",
            "--bytes",
            "--words",
            "--chars",
            "--number",
            "--number-nonblank",
            "--show-ends",
            "--show-all",
            "--show-tabs",
            "--show-nonprinting",
            "--squeeze-blank",
        ] {
            assert!(
                super::long_option_is_read_only(option),
                "{option} names a safe long option"
            );
        }
        for option in [
            "--files0-from",
            "--files0-from=-",
            "--pre",
            "--pre=cat",
            "--out",
            "--out=report.txt",
            "--output",
            "--output=out.txt",
            "--exec=rm",
            "--bogus",
        ] {
            assert!(
                !super::long_option_is_read_only(option),
                "{option} must fail closed"
            );
        }
    }
}
