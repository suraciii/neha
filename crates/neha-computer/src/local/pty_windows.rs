//! The Windows ConPTY pseudo-console one managed terminal session runs on.
//!
//! A managed terminal session needs a real console so interactive CLIs (such as
//! PowerShell, Python REPLs, and coding agents) see a terminal, emit VT
//! sequences, and receive `CTRL_C_EVENT` when `\u{3}` is written to the input
//! pipe. ConPTY is built into Windows 10 1809+ (`kernel32.dll`), so this module
//! calls `CreatePseudoConsole` / `ClosePseudoConsole` directly through
//! `windows-sys` with zero extra crate dependencies.
//!
//! Handle and shutdown discipline:
//! - Both pipes are created non-inheritable (`lpPipeAttributes = null`) and
//!   `CreateProcessW` runs with `bInheritHandles = 0`, so unrelated daemon
//!   handles never leak into the child.
//! - The child-side pipe ends (`pty_in_read` and `pty_out_write`) are closed
//!   immediately after `CreatePseudoConsole` succeeds so EOF propagates cleanly
//!   when the pseudo-console closes.
//! - The child is created with `EXTENDED_STARTUPINFO_PRESENT | CREATE_SUSPENDED
//!   | CREATE_UNICODE_ENVIRONMENT` and deliberately WITHOUT
//!   `CREATE_NEW_PROCESS_GROUP` (which would disable `CTRL_C_EVENT` delivery
//!   from `\u{3}`). It is assigned to the session's Job Object before
//!   `ResumeThread`.
//! - `ClosePseudoConsole` flushes buffered output to `pty_out_write` and can
//!   block if `pty_out_read` is not being drained. Normal teardown therefore
//!   calls `WindowsPseudoConsole::close` inside `spawn_blocking` while the
//!   terminal pump is still draining `pty_out_read` to EOF / `ERROR_BROKEN_PIPE`.
//!   On any early error before the pump starts, `pty_out_read` is dropped
//!   before `ClosePseudoConsole` runs so teardown never deadlocks.

// FFI: Win32 ConPTY, anonymous pipes, process creation, and wait calls require
// `windows-sys`.
#![allow(unsafe_code)]

use std::ffi::OsStr;
use std::io;
use std::os::windows::ffi::OsStrExt as _;
use std::os::windows::io::{AsRawHandle as _, FromRawHandle as _, OwnedHandle};
use std::os::windows::process::ExitStatusExt as _;
use std::process::ExitStatus;
use std::sync::Mutex;

use neha_sandbox::win32::JobObject;
use windows_sys::Win32::Foundation::{
    E_NOTIMPL, ERROR_INSUFFICIENT_BUFFER, ERROR_NOT_SUPPORTED, GetLastError, HANDLE, S_OK,
    WAIT_OBJECT_0,
};
use windows_sys::Win32::System::Console::{COORD, ClosePseudoConsole, CreatePseudoConsole, HPCON};
use windows_sys::Win32::System::Pipes::CreatePipe;
use windows_sys::Win32::System::Threading::{
    CREATE_SUSPENDED, CREATE_UNICODE_ENVIRONMENT, CreateProcessW, DeleteProcThreadAttributeList,
    EXTENDED_STARTUPINFO_PRESENT, GetExitCodeProcess, INFINITE, InitializeProcThreadAttributeList,
    LPPROC_THREAD_ATTRIBUTE_LIST, PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE, PROCESS_INFORMATION,
    ResumeThread, STARTF_USESTDHANDLES, STARTUPINFOEXW, STARTUPINFOW, TerminateProcess,
    UpdateProcThreadAttribute, WaitForSingleObject,
};

use super::shell::{WindowsSpawnSpec, build_windows_command_line, build_windows_environment_block};

/// The terminal dimensions shared with the VT100 parser in `process_sessions`.
const COLUMNS: i16 = super::process_sessions::TERMINAL_COLUMNS as i16;
const ROWS: i16 = super::process_sessions::TERMINAL_ROWS as i16;

/// Win32 `ERROR_CALL_NOT_IMPLEMENTED` (120), returned on legacy Windows builds
/// that lack ConPTY support.
const ERROR_CALL_NOT_IMPLEMENTED: u32 = 120;

/// Converts a Win32 error code into its `HRESULT` representation.
const fn hresult_from_win32(error: u32) -> i32 {
    if error == 0 {
        0
    } else {
        (((error & 0x0000_FFFF) | (7 << 16)) | 0x8000_0000) as i32
    }
}

/// Whether a `CreatePseudoConsole` `HRESULT` indicates an unsupported or legacy
/// Windows environment where falling back to pipes is appropriate.
fn is_unsupported_hresult(hr: i32) -> bool {
    hr == E_NOTIMPL
        || hr == hresult_from_win32(ERROR_NOT_SUPPORTED)
        || hr == hresult_from_win32(ERROR_CALL_NOT_IMPLEMENTED)
}

/// Why opening or spawning a Windows ConPTY session failed.
pub(super) enum WindowsPtyOpenError {
    /// ConPTY is unavailable on this Windows build; the caller may fall back to
    /// pipe mode with a note.
    Unsupported,
    /// A real setup or spawn failure that should be reported directly.
    Failed(String),
}

/// An owned Windows ConPTY handle (`HPCON`).
///
/// Stored as an integer behind a mutex so the handle is `Send + Sync` and
/// [`close`](Self::close) is idempotent. Normal shutdown calls `close` on a
/// blocking thread while the terminal reader is still draining `pty_out_read`;
/// [`Drop`] is a safe fallback for early-exit paths.
pub(super) struct WindowsPseudoConsole {
    handle: Mutex<HPCON>,
}

impl WindowsPseudoConsole {
    fn new(handle: HPCON) -> Self {
        Self {
            handle: Mutex::new(handle),
        }
    }

    /// Closes the pseudo-console handle once.
    ///
    /// Call this inside `tokio::task::spawn_blocking` while the output pipe is
    /// being drained (or after the output read handle has been closed) so
    /// ConPTY never blocks flushing its final output buffer.
    pub(super) fn close(&self) {
        let hpc = {
            let mut slot = self.handle.lock().unwrap_or_else(|e| e.into_inner());
            if *slot == 0 {
                return;
            }
            std::mem::replace(&mut *slot, 0)
        };
        // SAFETY: `hpc` is a live pseudo-console handle taken exclusively from
        // the mutex slot, so it is closed at most once.
        unsafe { ClosePseudoConsole(hpc) };
    }
}

impl Drop for WindowsPseudoConsole {
    fn drop(&mut self) {
        self.close();
    }
}

/// The live handles returned by spawning one command attached to a ConPTY.
pub(super) struct WindowsPtySpawned {
    pub(super) process: OwnedHandle,
    pub(super) pseudo_console: WindowsPseudoConsole,
    pub(super) input: std::fs::File,
    pub(super) output: std::fs::File,
}

/// RAII guard for an initialized Win32 `PROC_THREAD_ATTRIBUTE_LIST`.
struct ProcThreadAttributeList {
    _storage: Vec<usize>,
    ptr: LPPROC_THREAD_ATTRIBUTE_LIST,
}

impl ProcThreadAttributeList {
    fn for_pseudo_console(hpc: HPCON) -> Result<Self, String> {
        let mut size: usize = 0;
        // SAFETY: first call queries the required byte size for one attribute.
        let initial =
            unsafe { InitializeProcThreadAttributeList(std::ptr::null_mut(), 1, 0, &mut size) };
        if initial == 0 {
            // SAFETY: reads this thread's last Win32 error code.
            let err = unsafe { GetLastError() };
            if err != ERROR_INSUFFICIENT_BUFFER || size == 0 {
                return Err(format!(
                    "cannot size process attribute list for ConPTY: {}",
                    io::Error::from_raw_os_error(err as i32)
                ));
            }
        }
        let words = size.div_ceil(std::mem::size_of::<usize>()).max(1);
        let mut storage = vec![0usize; words];
        let ptr: LPPROC_THREAD_ATTRIBUTE_LIST = storage.as_mut_ptr().cast();
        // SAFETY: `storage` is pointer-aligned and at least `size` bytes long;
        // `ptr` stays valid until `Drop` deletes the attribute list before
        // `storage` is freed.
        if unsafe { InitializeProcThreadAttributeList(ptr, 1, 0, &mut size) } == 0 {
            return Err(format!(
                "cannot initialize process attribute list for ConPTY: {}",
                io::Error::last_os_error()
            ));
        }
        let guard = Self {
            _storage: storage,
            ptr,
        };
        // SAFETY: For `PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE`, Win32 specifies
        // that `lpValue` is the `HPCON` handle value itself (not a pointer to
        // it) and `cbSize` is `size_of::<HPCON>()`.
        let updated = unsafe {
            UpdateProcThreadAttribute(
                guard.ptr,
                0,
                PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE as usize,
                hpc as *const std::ffi::c_void,
                std::mem::size_of::<HPCON>(),
                std::ptr::null_mut(),
                std::ptr::null(),
            )
        };
        if updated == 0 {
            return Err(format!(
                "cannot attach ConPTY to process attribute list: {}",
                io::Error::last_os_error()
            ));
        }
        Ok(guard)
    }

    fn as_ptr(&self) -> LPPROC_THREAD_ATTRIBUTE_LIST {
        self.ptr
    }
}

impl Drop for ProcThreadAttributeList {
    fn drop(&mut self) {
        // SAFETY: `ptr` was initialized by `InitializeProcThreadAttributeList`
        // and its backing `_storage` is still alive during `drop`.
        unsafe { DeleteProcThreadAttributeList(self.ptr) };
    }
}

/// Creates one non-inheritable anonymous pipe pair.
fn create_pipe() -> io::Result<(OwnedHandle, OwnedHandle)> {
    let mut read: HANDLE = std::ptr::null_mut();
    let mut write: HANDLE = std::ptr::null_mut();
    // SAFETY: `read` and `write` are valid out-pointers; passing null
    // `SECURITY_ATTRIBUTES` yields non-inheritable handles.
    if unsafe { CreatePipe(&mut read, &mut write, std::ptr::null(), 0) } == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `CreatePipe` succeeded and returned two freshly owned handles.
    let read = unsafe { OwnedHandle::from_raw_handle(read) };
    let write = unsafe { OwnedHandle::from_raw_handle(write) };
    Ok((read, write))
}

fn to_wide_nul(text: &OsStr) -> Vec<u16> {
    let mut wide: Vec<u16> = text.encode_wide().collect();
    wide.push(0);
    wide
}

/// Spawns `spec` attached to a fresh ConPTY and assigns it to `job`.
pub(super) fn spawn(
    spec: &WindowsSpawnSpec,
    job: &JobObject,
) -> Result<WindowsPtySpawned, WindowsPtyOpenError> {
    let (pty_in_read, pty_in_write) = create_pipe().map_err(|error| {
        WindowsPtyOpenError::Failed(format!("cannot create ConPTY input pipe: {error}"))
    })?;
    let (pty_out_read, pty_out_write) = create_pipe().map_err(|error| {
        WindowsPtyOpenError::Failed(format!("cannot create ConPTY output pipe: {error}"))
    })?;

    let mut hpc: HPCON = 0;
    let size = COORD {
        X: COLUMNS,
        Y: ROWS,
    };
    // SAFETY: both pipe handles are live owned handles and `hpc` is a valid
    // out-pointer.
    let hr = unsafe {
        CreatePseudoConsole(
            size,
            pty_in_read.as_raw_handle(),
            pty_out_write.as_raw_handle(),
            0,
            &mut hpc,
        )
    };
    // Close the child-side pipe ends in the parent immediately: ConPTY holds
    // its own references, and keeping parent copies open would block EOF.
    drop(pty_in_read);
    drop(pty_out_write);

    if hr != S_OK || hpc == 0 {
        return if is_unsupported_hresult(hr) {
            Err(WindowsPtyOpenError::Unsupported)
        } else {
            Err(WindowsPtyOpenError::Failed(format!(
                "cannot create Windows ConPTY (HRESULT 0x{:08X})",
                hr as u32
            )))
        };
    }

    // Declare `pseudo_console` BEFORE `pty_out_read_guard` so if any step below
    // returns early, Rust drops `pty_out_read_guard` FIRST (closing the read
    // end of the output pipe) and only then drops `pseudo_console`
    // (`ClosePseudoConsole`), preventing a flush deadlock.
    let pseudo_console = WindowsPseudoConsole::new(hpc);
    let pty_out_read_guard = pty_out_read;

    let attr_list =
        ProcThreadAttributeList::for_pseudo_console(hpc).map_err(WindowsPtyOpenError::Failed)?;

    let mut startup = STARTUPINFOEXW::default();
    startup.StartupInfo.cb = std::mem::size_of::<STARTUPINFOEXW>() as u32;
    // Set `STARTF_USESTDHANDLES` with null standard handles so Windows does not
    // copy the parent's redirected stdout/stderr/stdin pipes (e.g. under
    // Electron or `cargo nextest`) into the child PEB, which would bypass the
    // attached ConPTY.
    startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
    startup.lpAttributeList = attr_list.as_ptr();

    let app_wide = to_wide_nul(OsStr::new(&spec.program));
    let cmd_string = build_windows_command_line(&spec.program, &spec.args);
    let mut cmd_wide = to_wide_nul(OsStr::new(&cmd_string));
    let cwd_wide = to_wide_nul(spec.cwd.as_os_str());
    let host_vars: Vec<(std::ffi::OsString, std::ffi::OsString)> = std::env::vars_os().collect();
    let env_wide =
        build_windows_environment_block(&host_vars, spec.env_clear, &spec.env_remove, &spec.env);

    let mut pi = PROCESS_INFORMATION::default();
    // Deliberately omit `CREATE_NEW_PROCESS_GROUP`: setting it masks
    // `CTRL_C_EVENT` in the child and breaks `\u{3}` interrupts over ConPTY.
    let flags = EXTENDED_STARTUPINFO_PRESENT | CREATE_SUSPENDED | CREATE_UNICODE_ENVIRONMENT;

    // SAFETY: all wide buffers are NUL-terminated and live across the call,
    // `startup` is properly sized with `STARTUPINFOEXW` and backed by
    // `attr_list`, `bInheritHandles` is 0, and `pi` is a valid out-struct.
    let created = unsafe {
        CreateProcessW(
            app_wide.as_ptr(),
            cmd_wide.as_mut_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            0,
            flags,
            env_wide.as_ptr().cast(),
            cwd_wide.as_ptr(),
            std::ptr::from_ref(&startup).cast::<STARTUPINFOW>(),
            &mut pi,
        )
    };
    drop(attr_list);
    if created == 0 {
        return Err(WindowsPtyOpenError::Failed(format!(
            "cannot start ConPTY process: {}",
            io::Error::last_os_error()
        )));
    }

    // SAFETY: `CreateProcessW` succeeded and returned owned process and thread
    // handles.
    let process = unsafe { OwnedHandle::from_raw_handle(pi.hProcess) };
    let thread = unsafe { OwnedHandle::from_raw_handle(pi.hThread) };

    // SAFETY: `process` is a live process handle owned by this function.
    let assigned = unsafe { job.assign(process.as_raw_handle()) };
    if !assigned {
        // SAFETY: `process` is owned here and suspended; terminate it before
        // closing the handle so it cannot leak.
        unsafe { TerminateProcess(process.as_raw_handle(), 1) };
        return Err(WindowsPtyOpenError::Failed(
            "cannot start a session: Windows could not put it under its process job".to_owned(),
        ));
    }

    // SAFETY: `thread` is the suspended primary thread of the process just
    // assigned to the Job Object.
    if unsafe { ResumeThread(thread.as_raw_handle()) } == u32::MAX {
        let error = io::Error::last_os_error();
        // SAFETY: `process` is owned here and could not resume; terminate it.
        unsafe { TerminateProcess(process.as_raw_handle(), 1) };
        return Err(WindowsPtyOpenError::Failed(format!(
            "cannot start a session: Windows could not resume its ConPTY process: {error}"
        )));
    }
    drop(thread);

    Ok(WindowsPtySpawned {
        process,
        pseudo_console,
        input: std::fs::File::from(pty_in_write),
        output: std::fs::File::from(pty_out_read_guard),
    })
}

/// Blocks until a Win32 process handle exits and returns its `ExitStatus`.
pub(super) fn wait_process_handle(handle: OwnedHandle) -> io::Result<ExitStatus> {
    // SAFETY: `handle` is an owned process handle with wait/query rights from
    // `CreateProcessW`.
    let wait = unsafe { WaitForSingleObject(handle.as_raw_handle(), INFINITE) };
    if wait != WAIT_OBJECT_0 {
        return Err(io::Error::last_os_error());
    }
    let mut exit_code: u32 = 1;
    // SAFETY: `handle` is live and `exit_code` is a valid out-pointer.
    if unsafe { GetExitCodeProcess(handle.as_raw_handle(), &mut exit_code) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(ExitStatus::from_raw(exit_code))
}
