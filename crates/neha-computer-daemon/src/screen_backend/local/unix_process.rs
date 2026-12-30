//! Direct parent-chain verification for a Unix input target.
//!
//! A Local input target must leave Neha's own process tree on its way to PID 1.
//! Reading one ancestor at a time (`/proc/<pid>/stat` on Linux,
//! `proc_pidinfo(PROC_PIDTBSDINFO)` on macOS) costs a handful of small reads
//! per event instead of taking a snapshot of every process on the machine.
//! Every fail-closed condition of the snapshot check is kept here.

use std::collections::HashSet;

use super::protected_name;

/// One process as the parent-chain walk needs it.
pub(super) struct Ancestor {
    /// The process name, lowercased for [`protected_name`].
    name: String,
    /// The parent process ID, or `None` when the parent is zero or unknown.
    parent: Option<u32>,
}

impl Ancestor {
    fn new(name: String, parent: u32) -> Self {
        Self {
            name: name.to_ascii_lowercase(),
            parent: (parent != 0).then_some(parent),
        }
    }
}

/// Whether `pid` is outside Neha's process tree, verified one ancestor at a time.
///
/// A missing process, a missing or zero parent, a cycle, this process, the
/// desktop helper, a protected name, or PID 0 at any level refuses the target.
/// Reaching PID 1 accepts it after its own name has been checked.
pub(super) fn targetable(
    mut pid: u32,
    desktop: Option<u32>,
    lookup: impl Fn(u32) -> Option<Ancestor>,
) -> bool {
    let mut seen = HashSet::new();
    while seen.insert(pid) {
        if pid == 0 || pid == std::process::id() || Some(pid) == desktop {
            return false;
        }
        let Some(process) = lookup(pid) else {
            return false;
        };
        if protected_name(&process.name) {
            return false;
        }
        if pid == 1 {
            return true;
        }
        match process.parent {
            Some(parent) if parent != 0 => pid = parent,
            _ => return false,
        }
    }
    false
}

/// Reads one process from the platform's per-process interface.
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(super) fn lookup(pid: u32) -> Option<Ancestor> {
    platform_lookup(pid)
}

/// Reads one process from `/proc/<pid>/stat`.
#[cfg(target_os = "linux")]
fn platform_lookup(pid: u32) -> Option<Ancestor> {
    if pid == 0 {
        return None;
    }
    let bytes = std::fs::read(format!("/proc/{pid}/stat")).ok()?;
    let stat = String::from_utf8_lossy(&bytes);
    parse_proc_stat(&stat)
}

/// Parses the `comm` and `ppid` fields of one `/proc/<pid>/stat` line.
///
/// A process name may contain spaces and parentheses; the last `)` in the
/// line closes the name because every field after it is numeric or a simple
/// token. A malformed line yields `None`, which fails closed.
#[cfg(target_os = "linux")]
fn parse_proc_stat(stat: &str) -> Option<Ancestor> {
    let open = stat.find('(')?;
    let close = stat.rfind(')')?;
    if close <= open {
        return None;
    }
    let name = stat[open + 1..close].to_owned();
    let mut fields = stat[close + 1..].split_ascii_whitespace();
    let _state = fields.next()?;
    let ppid = fields.next()?.parse::<u32>().ok()?;
    Some(Ancestor::new(name, ppid))
}

/// Reads one process through `libproc`'s BSD info flavor.
#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
fn platform_lookup(pid: u32) -> Option<Ancestor> {
    let pid = libc::pid_t::try_from(pid).ok().filter(|pid| *pid > 0)?;
    let size = libc::c_int::try_from(std::mem::size_of::<libc::proc_bsdinfo>()).ok()?;
    let mut info = std::mem::MaybeUninit::<libc::proc_bsdinfo>::zeroed();
    // SAFETY: `info` is a valid, aligned, writable buffer of `size` bytes; the
    // kernel fills the whole structure when it returns `size`.
    let read = unsafe {
        libc::proc_pidinfo(
            pid,
            libc::PROC_PIDTBSDINFO,
            0,
            info.as_mut_ptr().cast(),
            size,
        )
    };
    if read != size {
        return None;
    }
    // SAFETY: the kernel reported writing the whole structure.
    let info = unsafe { info.assume_init() };
    let name = c_name(&info.pbi_name)
        .or_else(|| c_name(&info.pbi_comm))
        .filter(|name| !name.is_empty())?;
    Some(Ancestor::new(name, info.pbi_ppid))
}

/// Turns a fixed-size C process name into a string up to its first NUL.
#[cfg(target_os = "macos")]
fn c_name(raw: &[libc::c_char]) -> Option<String> {
    let bytes: Vec<u8> = raw
        .iter()
        .take_while(|byte| **byte != 0)
        .map(|byte| *byte as u8)
        .collect();
    if bytes.is_empty() {
        None
    } else {
        Some(String::from_utf8_lossy(&bytes).into_owned())
    }
}

#[cfg(test)]
mod tests {
    #[cfg(target_os = "linux")]
    use super::super::protected_name;
    #[cfg(target_os = "linux")]
    use super::parse_proc_stat;
    use super::{Ancestor, targetable};

    fn chain(entries: &[(u32, &str, u32)]) -> impl Fn(u32) -> Option<Ancestor> + use<> {
        let entries: Vec<(u32, String, Option<u32>)> = entries
            .iter()
            .map(|(pid, name, parent)| {
                (*pid, (*name).to_owned(), (*parent != 0).then_some(*parent))
            })
            .collect();
        move |pid| {
            entries
                .iter()
                .find(|(candidate, _, _)| *candidate == pid)
                .map(|(_, name, parent)| Ancestor {
                    name: name.to_ascii_lowercase(),
                    parent: *parent,
                })
        }
    }

    /// A synthetic leaf, its parent, and the desktop helper, all distinct from
    /// this test process's own PID.
    fn ids() -> (u32, u32, u32) {
        let me = std::process::id();
        (
            me.saturating_add(1000),
            me.saturating_add(1001),
            me.saturating_add(2000),
        )
    }

    #[test]
    fn a_chain_to_init_is_targetable_and_every_link_is_checked() {
        let (leaf, mid, _) = ids();
        let tree = chain(&[
            (leaf, "firefox", mid),
            (mid, "gnome-shell", 1),
            (1, "systemd", 0),
        ]);
        assert!(targetable(leaf, None, &tree));

        // A protected name anywhere in the chain refuses the target.
        for (link, name) in [(leaf, "neha-worker"), (mid, "neha"), (1, "dsh-cua-helper")] {
            let tree = chain(&[
                (leaf, if link == leaf { name } else { "firefox" }, mid),
                (mid, if link == mid { name } else { "gnome-shell" }, 1),
                (1, if link == 1 { name } else { "systemd" }, 0),
            ]);
            assert!(
                !targetable(leaf, None, &tree),
                "a protected name at pid {link} refuses the target"
            );
        }
    }

    #[test]
    fn missing_parents_zero_parents_and_cycles_fail_closed() {
        let (leaf, mid, _) = ids();
        let missing = chain(&[(leaf, "firefox", mid), (1, "systemd", 0)]);
        assert!(!targetable(leaf, None, &missing), "a missing parent fails");
        assert!(!targetable(999, None, &missing), "a missing target fails");

        let orphan = chain(&[(leaf, "firefox", 0), (1, "systemd", 0)]);
        assert!(
            !targetable(leaf, None, &orphan),
            "a zero parent before init fails"
        );

        let cycle = chain(&[(leaf, "firefox", mid), (mid, "helper", leaf)]);
        assert!(!targetable(leaf, None, &cycle), "a parent cycle fails");

        let self_parent = chain(&[(leaf, "firefox", leaf)]);
        assert!(!targetable(leaf, None, &self_parent), "a self parent fails");

        assert!(!targetable(0, None, &missing), "pid 0 is never a target");
    }

    #[test]
    fn this_process_the_desktop_helper_and_empty_names_fail_closed() {
        let (leaf, mid, desktop) = ids();
        let tree = chain(&[(std::process::id(), "firefox", 1), (1, "systemd", 0)]);
        assert!(
            !targetable(std::process::id(), None, &tree),
            "the daemon itself is never a target"
        );

        let tree = chain(&[
            (leaf, "firefox", mid),
            (mid, "gnome-shell", 1),
            (1, "systemd", 0),
            (desktop, "helper", 1),
        ]);
        assert!(
            !targetable(leaf, Some(mid), &tree),
            "the desktop helper anywhere in the chain refuses the target"
        );
        assert!(
            !targetable(desktop, Some(desktop), &tree),
            "the desktop helper itself is refused"
        );

        let empty = chain(&[(leaf, "", 1), (1, "systemd", 0)]);
        assert!(!targetable(leaf, None, &empty), "an empty name fails");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn proc_stat_parses_names_with_spaces_and_parentheses() {
        let parsed = parse_proc_stat("42 (my (weird) app) S 17 42 42 0 -1 4194304 0 0 0 0 0 0 0")
            .expect("a well-formed stat line");
        assert_eq!(parsed.name, "my (weird) app");
        assert_eq!(parsed.parent, Some(17));

        let init = parse_proc_stat("1 (systemd) S 0 1 1 0 -1 4194560 0 0 0 0 0 0 0")
            .expect("init's stat line");
        assert_eq!(init.name, "systemd");
        assert_eq!(init.parent, None);

        let mixed_case = parse_proc_stat("7 (Neha-Helper) S 1 7 7 0 -1 0 0 0 0 0 0 0 0")
            .expect("a mixed-case stat line");
        assert_eq!(mixed_case.name, "neha-helper");
        assert!(protected_name(&mixed_case.name));

        // Anything malformed fails closed.
        assert!(parse_proc_stat("").is_none());
        assert!(parse_proc_stat("42 no-name S 17").is_none());
        assert!(parse_proc_stat("42 () S 17").is_some());
        assert!(parse_proc_stat("42 (name) S").is_none());
        assert!(parse_proc_stat("42 (name) S not-a-pid").is_none());
        assert!(parse_proc_stat("42 (name) S -1").is_none());
    }
}
