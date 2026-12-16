//! Folder paths.
//!
//! A granted folder and the directory a run names are both write roots the
//! Space hands to a Computer, so the Space and the CLI must read them the same
//! way. One rule lives here: the lexical form folds repeated separators and
//! `.` components but keeps `..` for a caller to refuse, and a folder the
//! Space names is absolute and contains no `..` or NUL.
//!
//! A raw path is trimmed once at the edge where a User typed it
//! ([`normalize_folder`]). A path a client already normalized keeps every
//! component exactly ([`normalize_recorded`]): trimming a normalized name
//! whose last component ends in a space would name another folder, and the
//! Computer is promised the folder the record shows.
//!
//! The target Computer chooses the path style. Windows folder paths are
//! drive-letter absolute paths; their comparison is case-insensitive and uses
//! backslash component boundaries. POSIX keeps the rules above unchanged.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// The path language a Computer speaks.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export_to = "folder.ts")]
pub enum PathStyle {
    /// Absolute paths begin with `/`; comparison is case-sensitive.
    #[default]
    Posix,
    /// Absolute paths begin with a drive letter; comparison ignores ASCII case.
    Windows,
}

/// Infers a path style from an unambiguous drive-letter prefix.
///
/// Clients use this only for local syntax checks before they load the target
/// Computer's declaration; the Space remains the authority.
#[must_use]
pub fn path_style_for_input(path: &str) -> PathStyle {
    let bytes = path.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        PathStyle::Windows
    } else {
        PathStyle::Posix
    }
}

/// Returns the path language a recorded workspace or directory spelling names.
///
/// A drive-letter prefix (`C:...`) or any backslash (`\`, including UNC paths)
/// is Windows; empty or POSIX paths return [`PathStyle::Posix`].
#[must_use]
pub fn workspace_path_style(path: &str) -> PathStyle {
    if path_style_for_input(path) == PathStyle::Windows || path.contains('\\') {
        PathStyle::Windows
    } else {
        PathStyle::Posix
    }
}

impl PathStyle {
    /// The separator between components in this style.
    #[must_use]
    pub const fn separator(self) -> char {
        match self {
            Self::Posix => '/',
            Self::Windows => '\\',
        }
    }

    /// Whether a path is absolute in this style.
    #[must_use]
    pub fn is_absolute(self, path: &str) -> bool {
        match self {
            Self::Posix => path.starts_with('/'),
            Self::Windows => {
                let bytes = path.as_bytes();
                bytes.len() >= 3
                    && bytes[0].is_ascii_alphabetic()
                    && bytes[1] == b':'
                    && matches!(bytes[2], b'\\' | b'/')
            }
        }
    }

    /// Whether a path is a Windows drive root.
    #[must_use]
    pub fn is_drive_root(self, path: &str) -> bool {
        self == Self::Windows
            && path.len() == 3
            && path.as_bytes()[0].is_ascii_alphabetic()
            && path.as_bytes()[1] == b':'
            && matches!(path.as_bytes()[2], b'\\' | b'/')
    }
}

/// Why a path is not a folder the Space can name.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum FolderError {
    /// The path is empty or only whitespace.
    #[error("a folder path cannot be empty")]
    Empty,
    /// The path is not absolute.
    #[error("a folder path must be absolute")]
    Relative,
    /// The path contains a `..` component.
    #[error("a folder path cannot contain `..`")]
    ParentDir,
    /// The path contains a NUL byte.
    #[error("a folder path cannot contain NUL")]
    Nul,
    /// The path uses a form this path style cannot name safely.
    #[error("a folder path uses an unsupported path form")]
    Unsupported,
    /// A component ends in a space or dot.
    #[error("a folder path component cannot end in a space or dot")]
    InvalidComponent,
    /// The path is a whole drive instead of a folder below it.
    #[error("a grant cannot be a drive root")]
    DriveRoot,
}

impl FolderError {
    /// The refusal this error states, without the subject a caller names.
    ///
    /// The Space and the CLI name the same rule with different subjects ("a
    /// grant", "a working directory"); the reason itself lives here so the
    /// two surfaces cannot drift.
    #[must_use]
    pub const fn reason(self) -> &'static str {
        match self {
            Self::Empty => "cannot be empty",
            Self::Relative => "must be an absolute path",
            Self::ParentDir => "cannot contain `..`",
            Self::Nul => "cannot contain NUL",
            Self::Unsupported => "must use a drive-letter absolute path, not a UNC or device path",
            Self::InvalidComponent => "must not have a component ending in a space or dot",
            Self::DriveRoot => "cannot be a drive root",
        }
    }
}

/// Returns whether components avoid climbs, NUL, and Windows trailing dots
/// or spaces.
///
/// POSIX permits component names ending in spaces or dots. Windows does not:
/// its filesystem would silently name another folder. A caller may also refuse
/// all-space components when it derives a lasting scope.
#[must_use]
pub fn has_safe_components(path: &str, style: PathStyle) -> bool {
    let separated;
    let path = if style == PathStyle::Windows {
        separated = path.replace('/', "\\");
        separated.as_str()
    } else {
        path
    };
    !path.contains('\0')
        && path.split(style.separator()).all(|component| {
            if component.is_empty() || component == "." {
                return true;
            }
            component != ".."
                && (style == PathStyle::Posix
                    || (!component.ends_with(' ') && !component.ends_with('.')))
        })
}

/// Returns whether a path lies at or below a root in one path style.
///
/// The comparison is lexical, not a filesystem lookup. Windows ignores ASCII
/// case; both styles require a component boundary, so `C:\work` does not cover
/// `C:\workshop`, and a drive root covers only its own drive.
#[must_use]
pub fn path_is_within(path: &str, root: &str, style: PathStyle) -> bool {
    let path = lexical_for(path, style);
    let root = lexical_for(root, style);
    if root == "." {
        return match style {
            PathStyle::Posix => !path.starts_with('/'),
            PathStyle::Windows => {
                !path.starts_with('\\') && !(path.as_bytes().get(1) == Some(&b':'))
            }
        };
    }
    let equal = if style == PathStyle::Windows {
        path.eq_ignore_ascii_case(&root)
    } else {
        path == root
    };
    if equal {
        return true;
    }
    let root = root.trim_end_matches(style.separator());
    let Some(candidate) = path.get(..root.len()) else {
        return false;
    };
    let matches_root = match style {
        PathStyle::Posix => candidate == root,
        PathStyle::Windows => candidate.eq_ignore_ascii_case(root),
    };
    matches_root && path[root.len()..].starts_with(style.separator())
}

/// Returns whether two lexical paths name the same folder in one style.
#[must_use]
pub fn paths_equal(path: &str, other: &str, style: PathStyle) -> bool {
    let path = lexical_for(path, style);
    let other = lexical_for(other, style);
    if style == PathStyle::Windows {
        path.eq_ignore_ascii_case(&other)
    } else {
        path == other
    }
}

/// Returns the parent directory of an already-lexical path.
#[must_use]
pub fn parent_for(path: &str, style: PathStyle) -> String {
    match path.rsplit_once(style.separator()) {
        None => ".".to_owned(),
        Some((parent, _)) => {
            if style == PathStyle::Windows && parent.len() == 2 && parent.ends_with(':') {
                format!("{parent}\\")
            } else if parent.is_empty() {
                style.separator().to_string()
            } else {
                parent.to_owned()
            }
        }
    }
}

/// Returns the one lexical spelling of a POSIX path.
///
/// Repeated separators are folded, `.` components dropped, and a trailing
/// separator dropped. `..` is kept so callers can refuse it, and an absolute
/// path stays absolute. Component names are otherwise preserved exactly:
/// `logs ` and `logs` are different directories.
#[must_use]
pub fn lexical(path: &str) -> String {
    let absolute = path.starts_with('/');
    let components: Vec<&str> = path
        .split('/')
        .filter(|component| !component.is_empty() && *component != ".")
        .collect();
    let joined = components.join("/");
    if absolute {
        if joined.is_empty() {
            "/".to_owned()
        } else {
            format!("/{joined}")
        }
    } else if joined.is_empty() {
        // The relative root: `.` names the Workspace root.
        ".".to_owned()
    } else {
        joined
    }
}

/// Returns the one lexical spelling of a path in the target Computer's style.
///
/// Repeated separators are folded, `.` components dropped, and a trailing
/// separator dropped except at a root. `..` is kept so callers can refuse it.
/// Windows drive letters are uppercased. A leading UNC or device prefix is
/// preserved here so an invalid path cannot turn into a different absolute
/// path; folder normalization refuses it.
#[must_use]
pub fn lexical_for(path: &str, style: PathStyle) -> String {
    if style == PathStyle::Posix {
        return lexical(path);
    }
    let path = path.replace('/', "\\");
    let (prefix, body) = if let Some(body) = path.strip_prefix("\\\\.\\") {
        ("\\\\.\\", body)
    } else if let Some(body) = path.strip_prefix("\\\\?\\") {
        ("\\\\?\\", body)
    } else if let Some(body) = path.strip_prefix("\\\\") {
        ("\\\\", body)
    } else if let Some(body) = path.strip_prefix('\\') {
        ("\\", body)
    } else {
        ("", path.as_str())
    };
    let components: Vec<&str> = body
        .split('\\')
        .filter(|component| !component.is_empty() && *component != ".")
        .collect();
    let mut joined = components.join("\\");
    if joined.as_bytes().get(1) == Some(&b':') && joined.as_bytes()[0].is_ascii_alphabetic() {
        joined[..1].make_ascii_uppercase();
    }
    if joined.is_empty() {
        return if prefix.is_empty() {
            ".".to_owned()
        } else {
            prefix.to_owned()
        };
    }
    let root = joined.len() == 2 && joined.ends_with(':') && style.is_absolute(&path);
    format!("{prefix}{joined}{}", if root { "\\" } else { "" })
}

/// Returns the lexical form of a raw action path in one path style.
///
/// POSIX trims the raw argument once. Windows keeps it exact and refuses
/// rooted, UNC, device, and drive-relative forms; only a drive-letter absolute
/// path or a workspace-relative path can name an action target. Component
/// safety remains a separate check so an approval can explain an ambiguous
/// path without turning it into a lasting scope.
#[must_use]
pub fn action_path_for(path: &str, style: PathStyle) -> Option<String> {
    if path.is_empty() {
        return Some(".".to_owned());
    }
    let path = if style == PathStyle::Posix {
        path.trim()
    } else {
        path
    };
    if path.is_empty() {
        return None;
    }
    if path.contains('\0') {
        return None;
    }
    if style == PathStyle::Windows {
        let bytes = path.as_bytes();
        if path.starts_with('\\')
            || path.starts_with('/')
            || (bytes.get(1) == Some(&b':') && !style.is_absolute(path))
            || (path != path.trim_start() && path.trim_start().as_bytes().get(1) == Some(&b':'))
        {
            return None;
        }
    }

    Some(lexical_for(path, style))
}

/// Normalizes one absolute POSIX folder path the Space or CLI names.
///
/// Kept as the POSIX thin wrapper around [`normalize_folder_for`].
pub fn normalize_folder(path: &str) -> Result<String, FolderError> {
    normalize_folder_for(path, PathStyle::Posix)
}

/// Normalizes one raw absolute folder path for a target Computer.
///
/// POSIX trims surrounding whitespace as before. Windows does not trim a path:
/// trailing whitespace is an invalid component, not formatting around a path.
pub fn normalize_folder_for(path: &str, style: PathStyle) -> Result<String, FolderError> {
    normalize(path, style, style == PathStyle::Posix)
}

/// Normalizes one folder path a client already normalized.
///
/// Kept as the POSIX thin wrapper around [`normalize_recorded_for`].
pub fn normalize_recorded(path: &str) -> Result<String, FolderError> {
    normalize_recorded_for(path, PathStyle::Posix)
}

/// Normalizes one already-normalized folder path for a target Computer.
///
/// Component names are preserved exactly. Windows separators and drive case
/// fold to their canonical spelling; invalid Windows components are refused.
pub fn normalize_recorded_for(path: &str, style: PathStyle) -> Result<String, FolderError> {
    normalize(path, style, false)
}

fn normalize(path: &str, style: PathStyle, trim: bool) -> Result<String, FolderError> {
    let path = if trim { path.trim() } else { path };
    if path.trim().is_empty() {
        return Err(FolderError::Empty);
    }
    if path.contains('\0') {
        return Err(FolderError::Nul);
    }
    if !style.is_absolute(path) {
        if style == PathStyle::Windows
            && (path.starts_with("\\\\") || path.starts_with("//") || path.starts_with('\\'))
        {
            return Err(FolderError::Unsupported);
        }
        return Err(FolderError::Relative);
    }
    if lexical_for(path, style)
        .split(style.separator())
        .any(|part| part == "..")
    {
        return Err(FolderError::ParentDir);
    }
    if !has_safe_components(path, style) {
        return Err(FolderError::InvalidComponent);
    }
    let normalized = lexical_for(path, style);
    if style.is_drive_root(&normalized) {
        return Err(FolderError::DriveRoot);
    }

    Ok(normalized)
}

#[cfg(test)]
mod tests {
    use super::{
        FolderError, PathStyle, has_safe_components, lexical, lexical_for, normalize_folder,
        normalize_folder_for, normalize_recorded, normalize_recorded_for, parent_for,
        path_is_within,
    };

    #[test]
    fn a_posix_path_folds_to_one_lexical_spelling() {
        assert_eq!(lexical("/data//shared/./notes/"), "/data/shared/notes");
        assert_eq!(lexical("/"), "/");
        assert_eq!(lexical("//"), "/");
        assert_eq!(lexical("."), ".");
        assert_eq!(lexical("./logs//x"), "logs/x");
        assert_eq!(lexical("logs "), "logs ");
        assert_eq!(
            lexical("/data/../etc"),
            "/data/../etc",
            "`..` is kept for a caller to refuse"
        );
    }

    #[test]
    fn a_posix_recorded_folder_keeps_its_component_names() {
        assert_eq!(
            normalize_recorded("/var/tmp/logs "),
            Ok("/var/tmp/logs ".to_owned()),
            "a last component that ends in a space names its own folder"
        );
        assert_eq!(
            normalize_recorded("/var//tmp/./logs /x"),
            Ok("/var/tmp/logs /x".to_owned())
        );
        assert_eq!(
            normalize_recorded("/var/tmp/ /x"),
            Ok("/var/tmp/ /x".to_owned()),
            "POSIX keeps an all-space component name"
        );
        assert_eq!(
            normalize_recorded("  /var/tmp/logs  "),
            Err(FolderError::Relative),
            "a client path is normalized before it crosses the wire"
        );
    }

    #[test]
    fn a_posix_recorded_folder_is_still_absolute_and_free_of_dot_dot() {
        for (path, error) in [
            ("", FolderError::Empty),
            ("relative/path", FolderError::Relative),
            ("/var/tmp/../etc", FolderError::ParentDir),
            ("/var/tmp\u{0}notes", FolderError::Nul),
        ] {
            assert_eq!(normalize_recorded(path), Err(error), "{path:?}");
        }
    }

    #[test]
    fn a_posix_folder_is_trimmed_absolute_and_free_of_dot_dot() {
        assert_eq!(
            normalize_folder("  /data//shared/./notes  "),
            Ok("/data/shared/notes".to_owned())
        );
        assert_eq!(normalize_folder("/"), Ok("/".to_owned()));
        for (path, error) in [
            ("", FolderError::Empty),
            ("   ", FolderError::Empty),
            ("relative/path", FolderError::Relative),
            ("./relative", FolderError::Relative),
            ("/data/../etc", FolderError::ParentDir),
            ("/data\u{0}notes", FolderError::Nul),
        ] {
            assert_eq!(normalize_folder(path), Err(error), "{path:?}");
        }
    }

    #[test]
    fn windows_folders_are_drive_absolute_and_canonical() {
        for (path, expected) in [
            (r"C:\", Err(FolderError::DriveRoot)),
            (r"c:\foo\bar", Ok(r"C:\foo\bar".to_owned())),
            ("c:/foo//bar/./", Ok(r"C:\foo\bar".to_owned())),
            (r"C:\foo\.\bar", Ok(r"C:\foo\bar".to_owned())),
            ("C:/foo/../bar", Err(FolderError::ParentDir)),
            ("C:/foo /bar", Err(FolderError::InvalidComponent)),
            ("C:/", Err(FolderError::DriveRoot)),
            (r"C:\\", Err(FolderError::DriveRoot)),
            (r"C:\foo\logs.", Err(FolderError::InvalidComponent)),
            (r"C:\foo ", Err(FolderError::InvalidComponent)),
            (r"C:\foo\..\bar", Err(FolderError::ParentDir)),
            (r"C:\foo\..", Err(FolderError::ParentDir)),
            (r"C:foo", Err(FolderError::Relative)),
            (r"C:", Err(FolderError::Relative)),
            (r"\\server\share", Err(FolderError::Unsupported)),
            (r"\\.\C:\foo", Err(FolderError::Unsupported)),
            (r"\\?\C:\foo", Err(FolderError::Unsupported)),
            (r"\foo", Err(FolderError::Unsupported)),
            ("C:\\foo\\\0bar", Err(FolderError::Nul)),
        ] {
            assert_eq!(
                normalize_recorded_for(path, PathStyle::Windows),
                expected,
                "{path:?}"
            );
        }
        assert_eq!(
            normalize_folder_for("  C:\\foo  ", PathStyle::Windows),
            Err(FolderError::Relative)
        );
        assert_eq!(
            normalize_folder_for(r" C:\ ", PathStyle::Windows),
            Err(FolderError::Relative),
            "a Windows path is never trimmed into a different folder"
        );
        assert_eq!(
            lexical_for(r"c:/foo/../bar", PathStyle::Windows),
            r"C:\foo\..\bar"
        );
    }

    #[test]
    fn windows_matching_ignores_case_and_requires_a_component_boundary() {
        let windows = PathStyle::Windows;
        assert!(path_is_within(r"c:\WORK\notes", r"C:\work", windows));
        assert!(path_is_within(r"C:\work", r"c:\WORK", windows));
        assert!(!path_is_within(r"C:\workshop\notes", r"C:\work", windows));
        assert!(!path_is_within(r"D:\work\notes", r"C:\work", windows));
        assert!(path_is_within(r"C:\anything", r"C:\", windows));
        assert!(!path_is_within(r"D:\anything", r"C:\", windows));
        assert!(!path_is_within(r"\\server\share", ".", windows));
        assert!(!path_is_within(r"\rooted", ".", windows));
        assert!(!path_is_within(r"C:relative", ".", windows));
        assert_eq!(parent_for(r"C:\foo\bar", windows), r"C:\foo");
        assert_eq!(parent_for(r"C:\foo", windows), r"C:\");
        assert_eq!(parent_for(r"C:\", windows), r"C:\");
        assert_eq!(parent_for("/a.txt", PathStyle::Posix), "/");
        assert_eq!(parent_for("/", PathStyle::Posix), "/");
        assert!(!path_is_within(
            "/data/worx/file",
            "/data/work",
            PathStyle::Posix
        ));
        assert!(!path_is_within(r"C:\Worx\file", r"C:\Work", windows));
        assert!(has_safe_components(r"C:\foo\bar", windows));
        assert!(!has_safe_components(r"C:\foo.\bar", windows));
    }
}

#[cfg(test)]
mod proptests {
    use proptest::prelude::*;
    use proptest::test_runner::RngSeed;

    use super::{
        FolderError, PathStyle, has_safe_components, normalize_folder_for, normalize_recorded_for,
        path_is_within, paths_equal,
    };

    fn config() -> ProptestConfig {
        ProptestConfig {
            cases: 128,
            failure_persistence: None,
            rng_seed: RngSeed::Fixed(0x4e65_6861_0004),
            ..ProptestConfig::default()
        }
    }

    fn safe_segment() -> impl Strategy<Value = String> {
        "[a-zA-Z0-9_-]{1,12}"
    }

    fn drive_letter() -> impl Strategy<Value = char> {
        prop::sample::select(vec!['a', 'c', 'd', 'z', 'A', 'C', 'D', 'Z'])
    }

    /// Combines arbitrary fuzz noise with structured valid/near-valid paths
    /// (extra slashes, `.`, mixed separators/case, padding) so both acceptance
    /// invariants and rejection boundaries receive dense coverage.
    fn mixed_path() -> impl Strategy<Value = (PathStyle, String)> {
        prop_oneof![
            (
                prop_oneof![Just(PathStyle::Posix), Just(PathStyle::Windows)],
                "[a-zA-Z0-9_./\\\\: \t\0-]{0,40}",
            ),
            (
                "[ \t]{0,2}",
                prop::collection::vec(prop_oneof![safe_segment(), Just(".".to_owned())], 1..=5),
                prop::collection::vec(prop_oneof![Just("/"), Just("//"), Just("/./")], 1..=5),
                "[ \t]{0,2}",
            )
                .prop_map(|(lead, segs, seps, trail)| {
                    let mut out = format!("{lead}/");
                    for (i, seg) in segs.iter().enumerate() {
                        out.push_str(seg);
                        out.push_str(seps[i % seps.len()]);
                    }
                    out.push_str(&trail);
                    (PathStyle::Posix, out)
                }),
            (
                drive_letter(),
                prop::collection::vec(prop_oneof![safe_segment(), Just(".".to_owned())], 1..=5),
                prop::collection::vec(
                    prop_oneof![Just("\\"), Just("/"), Just("\\\\"), Just("/./")],
                    1..=5,
                ),
            )
                .prop_map(|(drive, segs, seps)| {
                    let mut out = format!("{drive}:{}", seps[0]);
                    for (i, seg) in segs.iter().enumerate() {
                        if i > 0 {
                            out.push_str(seps[i % seps.len()]);
                        }
                        out.push_str(seg);
                    }
                    (PathStyle::Windows, out)
                }),
        ]
    }

    proptest! {
        #![proptest_config(config())]

        #[test]
        fn normalize_folder_and_recorded_are_idempotent_and_safe(
            (style, raw) in mixed_path(),
        ) {
            for norm in [
                normalize_folder_for(&raw, style),
                normalize_recorded_for(&raw, style),
            ]
            .into_iter()
            .flatten()
            {
                prop_assert!(!norm.is_empty());
                prop_assert!(!norm.contains('\0'));
                prop_assert!(style.is_absolute(&norm));
                prop_assert!(!style.is_drive_root(&norm));
                prop_assert!(has_safe_components(&norm, style));
                prop_assert!(
                    !norm.split(style.separator()).any(|part| part == ".."),
                    "normalized path kept `..`: {:?}",
                    norm
                );
                if style == PathStyle::Windows {
                    prop_assert!(!norm.contains('/'));
                    prop_assert!(norm.as_bytes()[0].is_ascii_uppercase());
                }
                // Normalized output is a fixed point under both entry points.
                prop_assert_eq!(normalize_recorded_for(&norm, style), Ok(norm.clone()));
                if style == PathStyle::Windows || norm.trim() == norm {
                    prop_assert_eq!(normalize_folder_for(&norm, style), Ok(norm));
                }
            }
        }

        #[test]
        fn path_is_within_enforces_component_boundaries(
            root_segs in prop::collection::vec(safe_segment(), 1..=4),
            child_segs in prop::collection::vec(safe_segment(), 1..=3),
            sibling_tail in "[a-zA-Z0-9_-]{1,6}",
            drive in drive_letter(),
            style in prop_oneof![Just(PathStyle::Posix), Just(PathStyle::Windows)],
        ) {
            let sep = style.separator().to_string();
            let root = match style {
                PathStyle::Posix => format!("/{}", root_segs.join("/")),
                PathStyle::Windows => format!("{drive}:\\{}", root_segs.join("\\")),
            };
            let child = format!("{root}{sep}{}", child_segs.join(&sep));
            let sibling = format!("{root}{sibling_tail}");
            let sibling_child = format!("{sibling}{sep}{}", child_segs.join(&sep));

            prop_assert!(path_is_within(&root, &root, style));
            prop_assert!(path_is_within(&child, &root, style));
            prop_assert!(
                !path_is_within(&sibling, &root, style),
                "prefix-adjacent sibling {:?} leaked into {:?}",
                sibling,
                root
            );
            prop_assert!(
                !path_is_within(&sibling_child, &root, style),
                "sibling descendant {:?} leaked into {:?}",
                sibling_child,
                root
            );
        }

        #[test]
        fn windows_always_rejects_unsafe_forms(
            drive in drive_letter(),
            seg in safe_segment(),
            tail in safe_segment(),
            bad_suffix in prop_oneof![Just(" "), Just(".")],
        ) {
            let cases = [
                (format!("\\\\{seg}\\{tail}"), FolderError::Unsupported),
                (format!("\\\\.\\{drive}:\\{seg}"), FolderError::Unsupported),
                (format!("\\\\?\\{drive}:\\{seg}"), FolderError::Unsupported),
                (format!("\\{seg}"), FolderError::Unsupported),
                (format!("{drive}:\\"), FolderError::DriveRoot),
                (format!("{drive}:/"), FolderError::DriveRoot),
                (format!("{drive}:{seg}"), FolderError::Relative),
                (format!("{drive}:\\{seg}\\..\\{tail}"), FolderError::ParentDir),
                (format!("{drive}:\\{seg}\0{tail}"), FolderError::Nul),
                (format!("{drive}:\\{seg}{bad_suffix}\\{tail}"), FolderError::InvalidComponent),
                (format!("{drive}:\\{seg}\\{tail}{bad_suffix}"), FolderError::InvalidComponent),
            ];
            for (path, expected) in cases {
                prop_assert_eq!(
                    normalize_folder_for(&path, PathStyle::Windows),
                    Err(expected),
                    "normalize_folder_for failed on {:?}",
                    path
                );
                prop_assert_eq!(
                    normalize_recorded_for(&path, PathStyle::Windows),
                    Err(expected),
                    "normalize_recorded_for failed on {:?}",
                    path
                );
            }
        }

        #[test]
        fn case_rules_differ_between_posix_and_windows(
            drive in drive_letter(),
            seg in "[a-z]{1,8}",
            child in "[a-z]{1,8}",
        ) {
            let upper_seg = seg.to_ascii_uppercase();
            let win_lower = format!("{drive}:\\{seg}");
            let win_upper = format!("{}:\\{upper_seg}", drive.to_ascii_uppercase());
            let win_child = format!("{drive}:\\{upper_seg}\\{child}");
            prop_assert!(paths_equal(&win_lower, &win_upper, PathStyle::Windows));
            prop_assert!(path_is_within(&win_child, &win_lower, PathStyle::Windows));

            let posix_lower = format!("/{seg}");
            let posix_upper = format!("/{upper_seg}");
            let posix_child = format!("/{upper_seg}/{child}");
            prop_assert!(!paths_equal(&posix_lower, &posix_upper, PathStyle::Posix));
            prop_assert!(!path_is_within(&posix_child, &posix_lower, PathStyle::Posix));
        }
    }
}
