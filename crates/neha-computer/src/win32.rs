//! Windows process-lifetime primitives shared by Neha's local runtimes.
//!
//! A Job Object is the only handle that reaches descendants after the process
//! that started them exits. Closing a job created with
//! `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` ends every process still in it.

use std::os::windows::io::RawHandle;
use std::sync::{Arc, Mutex};

use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next,
};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
    SetInformationJobObject, TerminateJobObject,
};
use windows_sys::Win32::System::Threading::{OpenThread, ResumeThread, THREAD_SUSPEND_RESUME};

/// One failed Win32 call, with the API name and operating-system error code.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Win32Error {
    api: &'static str,
    code: u32,
    context: String,
}

impl Win32Error {
    pub(crate) fn new(api: &'static str, code: u32, context: impl Into<String>) -> Self {
        Self {
            api,
            code,
            context: context.into(),
        }
    }

    pub(crate) fn last(api: &'static str, context: impl Into<String>) -> Self {
        Self::new(api, last_error_code(), context)
    }

    /// The numeric Win32 error code.
    pub fn code(&self) -> u32 {
        self.code
    }
}

impl std::fmt::Display for Win32Error {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "{} failed with Win32 error {}: {}",
            self.api, self.code, self.context
        )
    }
}

impl std::error::Error for Win32Error {}

/// Reads the calling thread's last Win32 error code.
pub(crate) fn last_error_code() -> u32 {
    use windows_sys::Win32::Foundation::GetLastError;

    // SAFETY: `GetLastError` only reads thread-local state and takes no pointers.
    unsafe { GetLastError() }
}

/// A job object whose processes die when its handle closes.
///
/// Clones share one owned handle. [`close`](Self::close) is idempotent, and only
/// the last clone's destructor closes it, so the running task and the runtime's
/// cancellation hook can own clones without either ending the other's job. The
/// handle is kept as an integer inside a mutex so the value stays `Send + Sync`;
/// a Windows kernel handle is usable from any thread.
#[derive(Clone)]
pub struct JobObject(Arc<JobInner>);

struct JobInner {
    handle: Mutex<usize>,
}

impl JobObject {
    /// Creates a job that kills every process in it when it closes.
    ///
    /// Answers `None` when Windows refuses. A launcher then starts nothing,
    /// rather than a process whose lifetime it cannot manage.
    pub fn create() -> Option<Self> {
        // SAFETY: `CreateJobObjectW` is called with no attributes and no name;
        // a non-null answer is an owned handle this value closes exactly once.
        let job = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
        if job.is_null() {
            return None;
        }
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        // SAFETY: `job` is the live handle just created, the information class
        // matches the struct, and the pointer is valid for the struct's size for
        // the duration of the call.
        let configured = unsafe {
            SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                std::ptr::from_ref(&limits).cast(),
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
        };
        if configured == 0 {
            // SAFETY: the handle is still owned here and is not used after.
            unsafe { CloseHandle(job) };
            return None;
        }
        Some(Self(Arc::new(JobInner {
            handle: Mutex::new(job as usize),
        })))
    }

    /// Puts one process in the job.
    ///
    /// A process assigned to a job joins every process it starts, so its
    /// descendants are in it too. Answers whether Windows accepted the process.
    /// A refusal is fatal to a suspended launch: the child is killed and reaped
    /// instead of running outside the job.
    ///
    /// # Safety
    ///
    /// `process` must be a live process handle with the access rights required
    /// by `AssignProcessToJobObject`, and it must remain valid for this call.
    pub unsafe fn assign(&self, process: RawHandle) -> bool {
        let handle = self
            .0
            .handle
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let job = *handle;
        if job == 0 {
            return false;
        }
        // SAFETY: the job handle is live until `close` takes it from the mutex,
        // and `process` is the child's live process handle while it is not
        // reaped. The lock keeps the job handle open for this call.
        unsafe { AssignProcessToJobObject(job as HANDLE, process) != 0 }
    }

    /// Terminates every process in the job without closing its handle.
    ///
    /// Cancellation uses this before closing the job so a process that exits
    /// zero while termination is racing cannot turn the cancellation into a
    /// successful action.
    pub fn terminate(&self) -> bool {
        let handle = self
            .0
            .handle
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let job = *handle;
        if job == 0 {
            return false;
        }
        // SAFETY: the lock keeps the owned job handle live for the call, and
        // the exit code is the fixed cancellation status.
        unsafe { TerminateJobObject(job as HANDLE, 1) != 0 }
    }

    /// Closes the shared handle and kills every process still in the job.
    ///
    /// Calling this more than once, or dropping any clone after it, is harmless.
    pub fn close(&self) {
        self.0.close();
    }

    /// Returns whether two values hold the same job handle.
    pub(crate) fn same(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    /// Starts the primary thread of a child created suspended.
    pub fn resume_suspended_child(pid: u32) -> bool {
        resume_suspended_child_impl(pid)
    }
}

impl JobInner {
    fn close(&self) {
        let job = {
            let mut handle = self
                .handle
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            if *handle == 0 {
                return;
            }
            std::mem::replace(&mut *handle, 0)
        };
        // SAFETY: this call took the owned handle out of the shared slot, so no
        // other clone can close or use it. Closing it kills every process still
        // in the job because of `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`.
        unsafe { CloseHandle(job as HANDLE) };
    }
}

impl Drop for JobInner {
    fn drop(&mut self) {
        self.close();
    }
}

/// Starts the primary thread of a child the launcher created suspended.
///
/// A child created with `CREATE_SUSPENDED` runs no instruction until its
/// primary thread is resumed, so a process started before the resume cannot
/// leave the job it was just assigned to. The process handle does not name
/// that thread, so it is found in a thread snapshot by the child's process id
/// and opened with `THREAD_SUSPEND_RESUME`; every handle opened here is closed
/// before the answer. Answers whether the thread was found and Windows resumed
/// it.
fn resume_suspended_child_impl(pid: u32) -> bool {
    // SAFETY: the snapshot call takes no pointers; a returned handle is either
    // `INVALID_HANDLE_VALUE` or a snapshot this function closes.
    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) };
    if snapshot == INVALID_HANDLE_VALUE {
        return false;
    }
    // SAFETY: `THREADENTRY32` is a C struct of plain integers, so the zeroed
    // value is a valid initial one; `dwSize` is set as the API requires and no
    // pointer field is carried.
    let mut entry: THREADENTRY32 = unsafe { std::mem::zeroed() };
    entry.dwSize = std::mem::size_of::<THREADENTRY32>() as u32;
    // SAFETY: `snapshot` is live and `entry` is a valid, sized struct for the
    // call; the API writes into it and reads nothing else.
    let mut next = unsafe { Thread32First(snapshot, &mut entry) } != 0;
    let mut resumed = false;
    while next {
        if entry.th32OwnerProcessID == pid {
            // SAFETY: `entry` was filled by the snapshot API; the thread id
            // belongs to a live thread of the child, and a non-null answer is
            // an owned thread handle this branch closes.
            let thread = unsafe { OpenThread(THREAD_SUSPEND_RESUME, 0, entry.th32ThreadID) };
            if !thread.is_null() {
                // SAFETY: `thread` is the live handle just opened and has the
                // suspend/resume access right `ResumeThread` needs.
                resumed = unsafe { ResumeThread(thread) } != u32::MAX;
                // SAFETY: `thread` is owned here and is not used after.
                unsafe { CloseHandle(thread) };
                break;
            }
        }
        // SAFETY: `snapshot` is live and `entry` is the sized struct the
        // previous call left valid; the API reads and writes only it.
        next = unsafe { Thread32Next(snapshot, &mut entry) } != 0;
    }
    // SAFETY: `snapshot` is an owned handle from the call above and is not used
    // after this point.
    unsafe { CloseHandle(snapshot) };
    resumed
}
