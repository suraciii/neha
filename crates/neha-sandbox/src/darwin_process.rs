//! Track children that move out of the shell's process group. Darwin can
//! reparent an unobserved child to launchd between samples.

// FFI: the `libproc` and `kill` calls below are Darwin process APIs.
#![allow(unsafe_code)]

use crate::Identity;
use std::collections::{HashMap, HashSet};
use std::mem::{MaybeUninit, size_of_val};
use std::time::Duration;

pub type Birth = (u64, u64);

/// What one Darwin process is: its parent, its birth identity, and whether it
/// has ended without being waited for.
#[derive(Clone, Copy)]
struct Facts {
    parent: i32,
    birth: Birth,
    ended: bool,
}

/// Reads one process's facts, or says why the platform could not give them.
///
/// libproc answers zero bytes both for a process that is gone and for a query
/// it could not complete; `errno` separates the two. Only `ESRCH` means the
/// process is gone, and nothing else is read as that.
///
/// XNU skips an unreaped zombie with `arg = 0` and answers `ESRCH`, hiding a
/// child that has exited but is still reserved by the kernel. `include_zombie`
/// passes `arg = 1` so the zombie lookup returns the real birth time and state;
/// only [`birth`] needs that. Live-process callers keep `include_zombie = false`
/// and treat an ended process as gone.
fn facts(pid: i32, include_zombie: bool) -> Identity<Facts> {
    let mut info = MaybeUninit::<libc::proc_bsdinfo>::uninit();
    let len = size_of_val(&info) as i32;
    let arg = if include_zombie { 1 } else { 0 };
    // SAFETY: the buffer is exactly the structure requested by PROC_PIDTBSDINFO.
    let read = unsafe {
        libc::proc_pidinfo(
            pid,
            libc::PROC_PIDTBSDINFO,
            arg,
            info.as_mut_ptr().cast(),
            len,
        )
    };
    if read != len {
        return match std::io::Error::last_os_error().raw_os_error() {
            Some(libc::ESRCH) => Identity::Gone,
            _ => Identity::Unknown,
        };
    }
    // SAFETY: proc_pidinfo filled the complete structure.
    let info = unsafe { info.assume_init() };
    let ended = info.pbi_status == libc::SZOMB;
    if ended && !include_zombie {
        return Identity::Gone;
    }
    Identity::Live(Facts {
        parent: info.pbi_ppid as i32,
        birth: (info.pbi_start_tvsec, info.pbi_start_tvusec),
        ended,
    })
}

/// Returns one process's parent and birth identity, or why the platform
/// could not.
fn identity(pid: i32) -> Identity<(i32, Birth)> {
    facts(pid, false).map(|facts| (facts.parent, facts.birth))
}

fn children(parent: i32) -> Vec<i32> {
    let mut pids = vec![0; 16];
    loop {
        // SAFETY: the buffer holds the supplied byte count. libproc returns
        // the number of PIDs (not bytes) for proc_listchildpids.
        let count = unsafe {
            libc::proc_listchildpids(
                parent,
                pids.as_mut_ptr().cast(),
                size_of_val(pids.as_slice()) as i32,
            )
        };
        let count = count.max(0) as usize;
        if count < pids.len() {
            pids.truncate(count);
            return pids;
        }
        pids.resize(pids.len() * 2, 0);
    }
}

/// Returns one process's birth identity while its PID is still reserved.
///
/// The birth time is what makes a recorded process id trustworthy after the
/// kernel reuses it; a signal path compares the identity it captured at spawn
/// with this answer before it signals. A start refuses on `None`: the just
/// spawned child is unreaped at that point, and an unreaped zombie still holds
/// its PID, so reading the zombie's birth time lets a session whose leader
/// exited immediately begin instead of refusing it.
pub fn birth(pid: u32) -> Option<Birth> {
    match facts(pid as i32, true) {
        Identity::Live(facts) => Some(facts.birth),
        Identity::Gone | Identity::Unknown => None,
    }
}

/// Whether `pid` is still the process whose birth identity was captured.
///
/// `Gone` covers a process id the kernel already handed to another process;
/// `Unknown` says the platform could not read it, and the caller neither
/// signals the process nor forgets it.
pub fn presence(pid: u32, birth: Birth) -> Identity<()> {
    match identity(pid as i32) {
        Identity::Live((_, now)) if now == birth => Identity::Live(()),
        Identity::Live(_) => Identity::Gone,
        Identity::Gone => Identity::Gone,
        Identity::Unknown => Identity::Unknown,
    }
}

/// Whether this process's own child has ended without being waited for.
///
/// A child that has exited stays in the process table until it is reaped, and
/// libproc reports it either as no process at all or with its state set to
/// `SZOMB`. Either answer means it ended, and its process id is still
/// reserved: nothing the kernel starts in the meantime can have that id or
/// start a process group named after it.
pub fn exited_unreaped(pid: u32) -> bool {
    match facts(pid as i32, false) {
        Identity::Gone => true,
        Identity::Live(facts) => facts.ended,
        // A query that failed says nothing: the caller keeps waiting.
        Identity::Unknown => false,
    }
}

/// The processes observed below one root, with the birth time that makes a
/// recorded process id trustworthy after the kernel reuses it.
pub struct Tree {
    root: i32,
    known: HashMap<i32, Birth>,
}

impl Tree {
    /// Observes the tree below `pid`, including the root when it is alive.
    #[must_use]
    pub fn new(pid: u32) -> Self {
        let root = pid as i32;
        let mut tree = Self {
            root,
            known: HashMap::new(),
        };
        if root > 0
            && let Identity::Live((_, birth)) = identity(root)
        {
            tree.known.insert(root, birth);
        }
        tree.sample();
        tree
    }

    /// Records the descendants that are alive now and keeps the known ones.
    ///
    /// A caller with its own cadence (a sandbox sampler, a shell driver) calls
    /// this instead of [`Tree::observe`], which samples only while it waits.
    pub fn sample(&mut self) {
        self.known.retain(
            |pid, birth| matches!(identity(*pid), Identity::Live((_, now)) if now == *birth),
        );
        let mut pending: Vec<_> = self.known.keys().copied().collect();
        let mut seen = HashSet::new();
        while let Some(pid) = pending.pop() {
            if !seen.insert(pid) {
                continue;
            }
            let pids = children(pid);
            if !matches!(identity(pid), Identity::Live((_, birth)) if Some(birth) == self.known.get(&pid).copied())
            {
                continue;
            }
            for child in pids {
                if let Identity::Live((parent, birth)) = identity(child)
                    && parent == pid
                {
                    self.known.insert(child, birth);
                    pending.push(child);
                }
            }
        }
    }

    pub async fn observe<T>(&mut self, wait: impl Future<Output = T>) -> T {
        let mut wait = std::pin::pin!(wait);
        loop {
            match tokio::time::timeout(Duration::from_millis(200), &mut wait).await {
                Ok(result) => return result,
                Err(_) => self.sample(),
            }
        }
    }

    /// Signal observed descendants individually, including children of a
    /// reparented process. Never signal another job's process group.
    /// Kills every observed descendant except the root, then forgets them.
    pub fn finish(&mut self) {
        for _ in 0..2 {
            self.sample();
            for (&pid, &birth) in &self.known {
                if pid != self.root
                    && matches!(identity(pid), Identity::Live((_, now)) if now == birth)
                {
                    // SAFETY: this positive PID still has the recorded birth time.
                    unsafe { libc::kill(pid, libc::SIGKILL) };
                }
            }
        }
        self.known.clear();
    }
}

/// Kills the process group whose leader is `pid`.
///
/// A caller that spawns its child with `process_group(0)` makes the child its
/// group's leader, so the negative process id signals the child and every
/// descendant that stayed in its group. A descendant that moved to its own
/// group is reached by [`Tree::finish`] instead.
pub fn kill_group(pid: u32) {
    // SAFETY: a negative pid names the process group of a live child this
    // process started with `process_group(0)`; SIGKILL needs no handler.
    unsafe {
        libc::kill(-(pid as i32), libc::SIGKILL);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead as _, BufReader, Read as _};
    use std::process::{Command, Stdio};

    #[test]
    fn cleanup_reaches_an_observed_child_after_its_parent_exits() {
        // The shell holds until we have observed its child in a distinct
        // process group. The child's pipe reports its death without PID polling.
        let mut parent = Command::new("/bin/sh")
            .args([
                "-c",
                r#"
            /usr/bin/perl -e 'setpgrp(0,0) or die; $|=1; print "ready\n"; sleep 10; print "survived\n"' &
            read barrier
        "#,
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut output = BufReader::new(parent.stdout.take().unwrap());
        let mut ready = String::new();
        output.read_line(&mut ready).unwrap();
        assert_eq!(ready, "ready\n");
        let mut tree = Tree::new(parent.id());
        drop(parent.stdin.take());
        parent.wait().unwrap();
        tree.finish();
        assert_eq!(output.read(&mut [0]).unwrap(), 0);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn an_unreaped_zombie_reports_its_birth_but_is_not_present() {
        let mut child = Command::new("/usr/bin/true").spawn().unwrap();
        let pid = child.id();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !exited_unreaped(pid) {
            assert!(
                std::time::Instant::now() < deadline,
                "the child did not become an unreaped zombie"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        let birth = birth(pid).expect("an unreaped zombie still reports its birth time");
        assert!(
            matches!(presence(pid, birth), Identity::Gone),
            "a zombie must never look live to presence()"
        );
        child.wait().unwrap();
    }
}
