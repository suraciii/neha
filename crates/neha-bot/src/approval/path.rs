//! Path resolution, ambiguity checks, rule path scopes, SSH target path
//! judgment, and folder write/read grant decisions.

use neha::folder::{
    PathStyle, action_path_for, has_safe_components, lexical_for, parent_for, path_is_within,
};
use neha::record::ApprovalScope;
#[cfg(any(test, feature = "test-support"))]
use neha::record::RuleEffect;
use neha_loop::RecordedCall as LoopCall;
use neha_record::approval_text::{recorded_cwd_for, resolve_action_path_for};
use neha_record::state::RuleView;
use serde_json::Value;

/// Returns whether a path is ambiguous for the rules that exist.
#[cfg(any(test, feature = "test-support"))]
pub fn ambiguous_path(path: &str, rules: &[RuleView]) -> bool {
    let asks: Vec<&RuleView> = rules
        .iter()
        .filter(|rule| rule.effect == RuleEffect::Ask)
        .collect();
    ambiguous_path_at_for(path, &asks, None, PathStyle::Posix)
}

pub fn ambiguous_path_at_for(
    path: &str,
    rules: &[&RuleView],
    cwd: Option<&str>,
    style: PathStyle,
) -> bool {
    let Some(path) = resolve_action_path_for(path, cwd, style) else {
        return true;
    };
    if has_ambiguous_component(&path, style) {
        return true;
    }
    if style == PathStyle::Windows
        && (!path.is_ascii()
            || rules.iter().any(|rule| {
                rule.path_prefix
                    .as_deref()
                    .is_some_and(|prefix| !prefix.is_ascii())
            }))
    {
        // NTFS compares more than ASCII case. This crate does not reproduce
        // Unicode filesystem folding, so a rule cannot safely decide it.
        return true;
    }
    let absolute = style.is_absolute(&path);

    rules.iter().any(|rule| {
        rule.path_prefix
            .as_deref()
            .is_some_and(|prefix| style.is_absolute(&lexical_for(prefix, style)) != absolute)
    })
}

fn has_ambiguous_component(path: &str, style: PathStyle) -> bool {
    !has_safe_components(path, style)
        || path
            .split(style.separator())
            .any(|component| !component.is_empty() && component.trim().is_empty())
}

#[cfg(any(test, feature = "test-support"))]
pub fn ambiguous_path_at(path: &str, rules: &[RuleView], cwd: Option<&str>) -> bool {
    let asks: Vec<&RuleView> = rules
        .iter()
        .filter(|rule| rule.effect == RuleEffect::Ask)
        .collect();
    ambiguous_path_at_for(path, &asks, cwd, PathStyle::Posix)
}

/// The one normalized form of a raw action path.
///
/// A POSIX raw path is trimmed once, as the daemon trims it, and then lexical:
/// the card, rule matching, rule derivation, ambiguity judgement, and lasting
/// validation all use this same value. Trimming the whole path keeps a
/// directory name that ends in a space (`"logs /x"` derives `logs `) while a
/// path that merely starts with blank space is the same as without it. A
/// Windows path is not trimmed, because trailing whitespace is an invalid
/// component. A path that is only whitespace has no comparable lexical form
/// (`None`).
#[cfg(any(test, feature = "test-support"))]
pub fn action_path(path: &str) -> Option<String> {
    action_path_for(path, PathStyle::Posix)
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
#[cfg(any(test, feature = "test-support"))]
pub fn resolve_action_path(path: &str, cwd: Option<&str>) -> Option<String> {
    resolve_action_path_for(path, cwd, PathStyle::Posix)
}

/// The directory a lasting path rule for this action would cover.
///
/// The approval card (`lasting_scope`) and the decision's rule (`derived_rule`)
/// both use this one function, so the scope a User reads and the scope the
/// Space writes cannot drift. `None` means the path cannot become a lasting
/// scope: it is missing or empty, it is all whitespace, or it is a path with
/// `..` or all-space components.
#[cfg(any(test, feature = "test-support"))]
pub fn lasting_rule_path(arguments: &serde_json::Value) -> Option<String> {
    lasting_rule_path_at_for(arguments, None, PathStyle::Posix)
}

#[cfg(any(test, feature = "test-support"))]
pub fn lasting_rule_path_at(arguments: &serde_json::Value, cwd: Option<&str>) -> Option<String> {
    lasting_rule_path_at_for(arguments, cwd, PathStyle::Posix)
}

pub fn lasting_rule_path_at_for(
    arguments: &serde_json::Value,
    cwd: Option<&str>,
    style: PathStyle,
) -> Option<String> {
    let path = arguments
        .get("path")
        .and_then(Value::as_str)
        .filter(|path| !path.is_empty())?;
    let derived = resolve_action_path_for(path, cwd, style)?;
    if has_ambiguous_component(&derived, style) {
        return None;
    }

    Some(parent_for(&derived, style))
}

/// Compares a raw action path to a stored rule prefix.
///
/// The action path is trimmed once as the daemon does; the prefix is already
/// normalized (RuleAdd normalizes it once, and a derived prefix is built from
/// normalized components) and is compared as-is. A prefix is never trimmed
/// again, so `logs ` cannot become `logs`.
#[cfg(any(test, feature = "test-support"))]
pub fn path_matches(path: &str, prefix: &str) -> bool {
    path_matches_at_for(path, prefix, None, PathStyle::Posix)
}

pub fn path_matches_at_for(path: &str, prefix: &str, cwd: Option<&str>, style: PathStyle) -> bool {
    let Some(path) = resolve_action_path_for(path, cwd, style) else {
        return false;
    };
    path_is_within(&path, prefix, style)
}

#[cfg(any(test, feature = "test-support"))]
pub fn path_matches_at(path: &str, prefix: &str, cwd: Option<&str>) -> bool {
    path_matches_at_for(path, prefix, cwd, PathStyle::Posix)
}

/// One call as an SSH Computer's own file system reads its path.
pub struct SshJudgedCall {
    /// The call the ordinary rule logic judges. Its path is the absolute target
    /// the host reaches, or absent when the path cannot be named at all.
    pub call: LoopCall,
    /// Whether the call's path cannot be named: it carries a `..` component, it
    /// is relative and the target recorded no base directory, or the Space
    /// cannot read it as a path. Such a call matches no Allow rule, because no
    /// prefix can say where the host would put it.
    pub path_unnamed: bool,
}

/// Returns one call as an SSH Computer's own file system reads its path.
///
/// The host resolves a relative path against the target's base directory, so
/// the Space judges that same absolute target: a rule's path prefix is compared
/// with it and a lasting scope names its parent. A path the Space cannot name is
/// removed from the judged call, so no path-prefix rule covers it and it offers
/// no lasting scope; [`SshJudgedCall::path_unnamed`] then lets the approval
/// filter refuse the Allow rules that name no prefix either. A call that names
/// no path keeps its ordinary meaning.
pub fn ssh_resolved_call(call: &LoopCall, cwd: Option<&str>, style: PathStyle) -> SshJudgedCall {
    let Some(path) = call.arguments.get("path").and_then(Value::as_str) else {
        return SshJudgedCall {
            call: call.clone(),
            path_unnamed: false,
        };
    };
    let named = ssh_named_path(path, cwd, style);
    let path_unnamed = named.is_none();
    let mut judged = call.clone();
    let Some(arguments) = judged.arguments.as_object_mut() else {
        return SshJudgedCall {
            call: judged,
            path_unnamed,
        };
    };
    match named {
        Some(path) => {
            arguments.insert("path".to_owned(), Value::String(path));
        }
        None => {
            arguments.remove("path");
        }
    }
    SshJudgedCall {
        call: judged,
        path_unnamed,
    }
}

/// The absolute target an SSH host reaches for one action path.
///
/// `None` means the path cannot be named, and that is the one determination the
/// judged call and the Allow-rule filter share. The host folds a parent
/// directory before it opens the file it writes, so a `..` component can leave
/// the directory it appears to sit under; a rule prefix cannot say where such an
/// action lands, whether the path is absolute or relative. A relative path with
/// no base directory names nothing absolute either.
fn ssh_named_path(path: &str, cwd: Option<&str>, style: PathStyle) -> Option<String> {
    let path = action_path_for(path, style)?;
    if path
        .split(style.separator())
        .any(|component| component == "..")
    {
        return None;
    }
    if style.is_absolute(&path) {
        return Some(path);
    }
    let cwd = cwd?;
    let resolved = resolve_action_path_for(&path, Some(cwd), style)?;
    style.is_absolute(&resolved).then_some(resolved)
}

/// Returns whether a path prefix covers another path prefix.
///
/// A prefix covers every path under it: `/a` covers `/a/b` and itself, while
/// `.` covers every relative prefix and no absolute one. A `.` ask is the
/// relative root itself and is covered only by `.`.
pub fn path_covers_for(derived: &str, ask: &str, style: PathStyle) -> bool {
    path_is_within(ask, derived, style)
}

#[cfg(any(test, feature = "test-support"))]
pub fn path_covers(derived: &str, ask: &str) -> bool {
    path_covers_for(derived, ask, PathStyle::Posix)
}

/// Returns the parent directory of a path, as a rule stores it.
#[cfg(any(test, feature = "test-support"))]
pub fn path_parent(path: &str) -> String {
    match action_path(path) {
        Some(path) => parent_for(&path, PathStyle::Posix),
        // A path that is only spaces has no parent in the Workspace root.
        None => neha::folder::lexical(path),
    }
}

/// Returns whether a card's folder can become a lasting grant.
///
/// The folder must be exactly a folder a grant stores: a `..` climb, a
/// relative form, or a NUL cannot be recorded. A card for such a folder allows
/// the one action and offers no Always allow, matching the fail-closed rule a
/// lasting rule derivation uses.
pub fn persistable_grant_for(folder: &str, style: PathStyle) -> bool {
    neha::folder::normalize_recorded_for(folder, style).is_ok_and(|normalized| normalized == folder)
}

#[cfg(any(test, feature = "test-support"))]
pub fn persistable_grant(folder: &str) -> bool {
    persistable_grant_for(folder, PathStyle::Posix)
}

/// Returns the folder a write action needs granted, when the owner has not
/// already granted it.
///
/// The Space knows the owner's grants and the run's working directory; it does
/// not know a Local Bot's absolute Workspace path, so a relative path is only
/// judged when the run named a working directory. The daemon still enforces
/// the fence; this check decides when to ask before the action runs.
///
/// The run's working directory is a write root for that run alone, so a write
/// that lands in it asks for nothing, and a full-access Bot asks for nothing
/// either. A shell names no folder the Space could ask for: its working
/// directory is already a write root when the run named one, and without one
/// it works in a Workspace whose absolute path the Space does not know, so the
/// daemon's fence decides what a shell may write.
pub fn grant_folder_for(
    access: &neha_record::state::AccessView,
    cwd: Option<&str>,
    call: &LoopCall,
    style: PathStyle,
) -> Option<(String, String)> {
    if access.full_access {
        return None;
    }
    // The run's working directory, normalized, is a write root only when the
    // record says the User named it for this run. A directory the Space cannot
    // name stays `None`, which leaves the write to the daemon's fence.
    let root = if access.cwd_writable {
        cwd.and_then(|cwd| recorded_cwd_for(cwd, style))
    } else {
        None
    };
    let (folder, scope) = match call.tool.as_str() {
        // Only `write_file` and `edit_file` write the machine and ask for a folder.
        neha_loop::tools::WRITE_FILE | neha_loop::tools::EDIT_FILE => {
            let path = call.arguments.get("path").and_then(Value::as_str)?;
            let target = if style.is_absolute(path) {
                action_path_for(path, style)?
            } else {
                let root = root.as_ref()?;
                action_path_for(
                    &format!(
                        "{}{}{path}",
                        root.trim_end_matches(style.separator()),
                        style.separator()
                    ),
                    style,
                )?
            };
            if under_grants(&target, &access.grants, style)
                || root
                    .as_ref()
                    .is_some_and(|root| under_root_for(&target, root, style))
            {
                return None;
            }
            let folder = parent_for(&target, style);
            if style.is_drive_root(&folder) {
                return None;
            }
            (folder, "writes")
        }
        _ => return None,
    };
    Some((folder, scope.to_owned()))
}

/// Whether a folder the card would grant holds a denied or protected store.
///
/// A lasting answer widens the folder. When the folder holds a store the
/// machine protects, a lasting grant cannot name it without reading it, and
/// the daemon refuses such a root; the card then offers one action only.
pub fn folder_holds_denied(
    folder: &str,
    isolation: Option<&neha::computer::ReadIsolationReport>,
    style: PathStyle,
) -> bool {
    isolation.is_some_and(|isolation| {
        isolation
            .denied
            .iter()
            .any(|denied| within_root(denied, folder, style, isolation.case_insensitive))
    })
}

/// What the Space should do about a file-tool read on a granted machine.
#[derive(Clone, Debug, PartialEq)]
pub enum ReadDecision {
    /// The machine already lets the Bot read that path.
    Allowed,
    /// The path is the Computer's own configuration or a user-sensitive
    /// store: it is refused here, with no card that could allow it.
    Refused(String),
    /// The User is asked. `folder` names the directory the card is about, and
    /// `lasting` is the read-only grant an "Always allow" would record.
    Ask {
        folder: String,
        lasting: Option<ApprovalScope>,
    },
}

/// The inputs one read decision reads.
pub struct ReadTarget<'a> {
    pub access: &'a neha_record::state::AccessView,
    pub cwd: Option<&'a str>,
    pub call: &'a LoopCall,
    pub style: PathStyle,
    /// The Computer Workspace root the Run pinned or the greeting reported.
    pub workspace: Option<&'a str>,
    /// The Bot's folder name under that root: its locked folder name on a
    /// daemon that manages workspaces, or its identifier on an older one.
    pub bot: &'a str,
    /// The read allowlist the Computer reported; `None` means it reads the
    /// whole machine and the Space asks nothing.
    pub isolation: Option<&'a neha::computer::ReadIsolationReport>,
}

/// Folds `..` in one normalized absolute path.
///
/// The daemon lets the operating system resolve a `..`, so the Space must do
/// the same before it judges whether a read stays inside a folder. `None`
/// means the path climbs above its root, which no allowlist can judge.
fn fold_parent(path: &str, style: PathStyle) -> Option<String> {
    let separator = style.separator();
    let rest = if style == PathStyle::Windows {
        let bytes = path.as_bytes();
        if bytes.len() >= 2 && bytes[1] == b':' {
            &path[2..]
        } else if path.starts_with('\\') {
            path
        } else {
            return None;
        }
    } else {
        path
    };
    let prefix = if style == PathStyle::Windows && path.as_bytes().get(1) == Some(&b':') {
        &path[..2]
    } else {
        ""
    };
    let mut components: Vec<&str> = Vec::new();
    for component in rest.split(separator) {
        match component {
            "" | "." => {}
            ".." => {
                components.pop()?;
            }
            other => components.push(other),
        }
    }
    Some(format!(
        "{prefix}{separator}{}",
        components.join(&separator.to_string())
    ))
}

/// Decides whether one file-tool read needs the owner's answer.
///
/// The Space judges the path the daemon will actually resolve: an absolute
/// path as written, a relative one against the run's directory or the Bot's
/// own folder. A path inside what the machine already allows asks nothing. A
/// protected path is refused here so no card can offer it. Everything else is
/// the owner's decision: a one-time read, or a lasting read-only grant of the
/// directory that holds the file.
pub fn read_grant_for(target: ReadTarget<'_>) -> ReadDecision {
    let ReadTarget {
        access,
        cwd,
        call,
        style,
        workspace,
        bot,
        isolation,
    } = target;
    // A full-access Bot reads as the machine user; the daemon asks nothing.
    if access.full_access {
        return ReadDecision::Allowed;
    }
    // An older daemon reads the whole machine: it asks nothing either.
    let Some(isolation) = isolation else {
        return ReadDecision::Allowed;
    };
    // A machine whose file system folds ASCII case names one directory under
    // either spelling. Every comparison below follows that rule, so a
    // protected store is refused, and an allowed root covers a read, whichever
    // spelling the Model used.
    let case_insensitive = isolation.case_insensitive;
    // Only the two file reads ask. A write has its own grant card, and a
    // shell names no path the Space could judge.
    if call.tool != neha_loop::tools::READ_FILE && call.tool != neha_loop::tools::LIST_FILES {
        return ReadDecision::Allowed;
    }
    let Some(requested) = call.arguments.get("path").and_then(Value::as_str) else {
        return ReadDecision::Allowed;
    };
    // A path this Computer cannot name is the daemon's refusal, not a card.
    let Some(path) = action_path_for(requested, style) else {
        return ReadDecision::Allowed;
    };
    let recorded_cwd = cwd.and_then(|cwd| recorded_cwd_for(cwd, style));
    let bot_folder = workspace.map(|workspace| {
        lexical_for(
            &format!(
                "{}{}{bot}",
                workspace.trim_end_matches(style.separator()),
                style.separator()
            ),
            style,
        )
    });
    let joined = if style.is_absolute(&path) {
        path.clone()
    } else {
        // The daemon resolves a relative path against the run's directory when
        // it named one, and against the Bot's own folder otherwise.
        let base = match (&recorded_cwd, &bot_folder) {
            (Some(cwd), _) => cwd.clone(),
            (None, Some(folder)) => folder.clone(),
            (None, None) => return ReadDecision::Allowed,
        };
        lexical_for(
            &format!(
                "{}{}{path}",
                base.trim_end_matches(style.separator()),
                style.separator()
            ),
            style,
        )
    };
    // A `..` that climbs above the path's root cannot be judged here; the
    // daemon's own fence decides it.
    let Some(resolved) = fold_parent(&joined, style) else {
        return ReadDecision::Allowed;
    };

    // Everything the machine already lets this Bot read asks nothing.
    if under_grants_matching(&resolved, &access.grants, style, case_insensitive)
        || under_grants_matching(&resolved, &access.read_grants, style, case_insensitive)
        || bot_folder
            .as_ref()
            .is_some_and(|folder| within_root(&resolved, folder, style, case_insensitive))
        || recorded_cwd
            .as_ref()
            .is_some_and(|cwd| within_root(&resolved, cwd, style, case_insensitive))
        || isolation
            .toolchain
            .iter()
            .any(|root| within_root(&resolved, root, style, case_insensitive))
        || isolation
            .system
            .iter()
            .any(|root| within_root(&resolved, root, style, case_insensitive))
    {
        return ReadDecision::Allowed;
    }
    // The Computer's own configuration and the user-sensitive stores are
    // refused outright. A card that could allow one would be a lie: the
    // daemon refuses the read whatever the answer.
    if isolation
        .denied
        .iter()
        .any(|root| within_root(&resolved, root, style, case_insensitive))
    {
        // The daemon's file tools answer a hidden, denied, or protected path
        // with this sentence. Keep it here too: the Space refuses the read
        // before writing a card, and the Run records the same refusal the
        // daemon would have given.
        return ReadDecision::Refused(format!(
            "the path is hidden from this Computer: {requested}"
        ));
    }

    // The card names the directory the Bot wants to read: the listed folder
    // itself, or the folder that holds the file it reads.
    let folder = if call.tool == neha_loop::tools::LIST_FILES {
        resolved
    } else {
        parent_for(&resolved, style)
    };
    let lasting = (persistable_grant_for(&folder, style)
        && !style.is_drive_root(&folder)
        && !folder_holds_denied(&folder, Some(isolation), style))
    .then_some(ApprovalScope::ReadGrant {
        folder: folder.clone(),
    });

    ReadDecision::Ask { folder, lasting }
}

#[cfg(any(test, feature = "test-support"))]
pub fn grant_folder(
    access: &neha_record::state::AccessView,
    cwd: Option<&str>,
    call: &LoopCall,
) -> Option<(String, String)> {
    grant_folder_for(access, cwd, call, PathStyle::Posix)
}

/// Returns whether a normalized path lies inside one root folder.
///
/// The root itself is a writable place, and a path under it is too. The root
/// of the filesystem covers every absolute path.
pub fn under_root_for(path: &str, root: &str, style: PathStyle) -> bool {
    path_is_within(path, root, style)
}

#[cfg(any(test, feature = "test-support"))]
pub fn under_root(path: &str, root: &str) -> bool {
    under_root_for(path, root, PathStyle::Posix)
}

/// Returns whether a normalized path lies in one of the granted folders.
fn under_grants(path: &str, grants: &[String], style: PathStyle) -> bool {
    grants
        .iter()
        .any(|grant| under_root_for(path, grant, style))
}

/// Returns whether a path lies in one root, folding ASCII case when the
/// machine's file system does.
fn within_root(path: &str, root: &str, style: PathStyle, case_insensitive: bool) -> bool {
    if case_insensitive && style == PathStyle::Posix {
        path_is_within(
            &path.to_ascii_lowercase(),
            &root.to_ascii_lowercase(),
            style,
        )
    } else {
        path_is_within(path, root, style)
    }
}

/// The [`within_root`] rule over a list of granted folders.
fn under_grants_matching(
    path: &str,
    grants: &[String],
    style: PathStyle,
    case_insensitive: bool,
) -> bool {
    grants
        .iter()
        .any(|grant| within_root(path, grant, style, case_insensitive))
}
