//! Verify Windows parent IDs against the creation time of each process instance.
use super::protected_name;

struct Process {
    parent: Option<u32>,
    name: String,
    born: u64,
}

fn verified_ancestry(
    mut pid: u32,
    desktop: Option<u32>,
    shell: Option<u32>,
    snapshot_start: u64,
    lookup: impl Fn(u32) -> Option<Process>,
) -> bool {
    // Each opened instance must predate the inventory supplying its name and
    // parent ID. Each parent must also strictly predate its child. Equality is
    // ambiguous even at native FILETIME precision. Strict descent rejects cycles.
    let mut before = snapshot_start;
    loop {
        if pid == 0 || pid == std::process::id() || Some(pid) == desktop {
            return false;
        }
        let Some(process) = lookup(pid) else {
            return false;
        };
        if process.born == 0 || process.born >= before || protected_name(&process.name) {
            return false;
        }
        if (pid == 4 && process.name == "system")
            || (Some(pid) == shell && process.name == "explorer.exe")
        {
            return true;
        }
        let Some(parent) = process.parent else {
            return false;
        };
        before = process.born;
        pid = parent;
    }
}

#[cfg(windows)]
pub(super) fn snapshot_start() -> u64 {
    // SystemTime on Windows uses FILETIME. Express the instant before the
    // Toolhelp snapshot on the same 100 ns scale as GetProcessTimes.
    use std::time::{SystemTime, UNIX_EPOCH};
    const UNIX_EPOCH_TICKS: u64 = 116_444_736_000_000_000;
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|d| u64::try_from(d.as_nanos() / 100).ok())
        .and_then(|ticks| UNIX_EPOCH_TICKS.checked_add(ticks))
        .unwrap_or(0)
}

#[cfg(windows)]
#[allow(unsafe_code)]
pub(super) fn targetable(pid: u32, desktop: Option<u32>, processes: &super::Processes) -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetShellWindow, GetWindowThreadProcessId};
    let mut shell = 0;
    unsafe {
        GetWindowThreadProcessId(GetShellWindow(), &mut shell);
    }
    verified_ancestry(
        pid,
        desktop,
        (shell != 0).then_some(shell),
        processes.snapshot_start,
        |pid| {
            let process = processes
                .system
                .as_ref()?
                .process(sysinfo::Pid::from_u32(pid))?;
            Some(Process {
                parent: process.parent().map(sysinfo::Pid::as_u32),
                name: process.name().to_str()?.to_ascii_lowercase(),
                born: creation_time(pid)?,
            })
        },
    )
}

#[cfg(windows)]
#[allow(unsafe_code)]
fn creation_time(pid: u32) -> Option<u64> {
    use windows_sys::Win32::{
        Foundation::{CloseHandle, FILETIME},
        System::Threading::{GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION},
    };
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            return None;
        }
        let handle = scopeguard::guard(handle, |h| {
            CloseHandle(h);
        });
        let [mut born, mut exit, mut kernel, mut user] = [FILETIME::default(); 4];
        if GetProcessTimes(*handle, &mut born, &mut exit, &mut kernel, &mut user) == 0 {
            return None;
        }
        Some(u64::from(born.dwHighDateTime) << 32 | u64::from(born.dwLowDateTime))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_verified_descendants_of_the_interactive_shell_are_accepted() {
        // Explorer's userinit parent has exited. The helper and viewer process
        // were born within the same second, as can a replacement for the helper.
        let shell = 0xf0000010;
        let helper = shell + 1;
        let leaf = shell + 2;
        let allowed = |shell_owner, helper_name: &str, helper_born, snapshot_start| {
            verified_ancestry(leaf, None, shell_owner, snapshot_start, |pid| {
                let (name, parent, born) = match pid {
                    p if p == leaf => ("editor.exe", Some(helper), 300),
                    p if p == helper => (helper_name, Some(shell), helper_born),
                    p if p == shell => ("explorer.exe", None, 100),
                    _ => return None,
                };
                Some(Process {
                    name: name.into(),
                    parent,
                    born,
                })
            })
        };
        assert!(allowed(Some(shell), "launcher.exe", 299, 1000));
        assert!(!allowed(None, "launcher.exe", 299, 1000));
        assert!(!allowed(Some(shell), "launcher.exe", 301, 1000));
        assert!(!allowed(Some(shell), "launcher.exe", 300, 1000));
        assert!(!allowed(Some(shell), "neha-helper.exe", 299, 1000));
        assert!(!allowed(Some(shell), "launcher.exe", 299, 299));
    }
}
