//! Kill-on-close containment for parent-owned process trees.
//!
//! Two callers use this module:
//!
//! - The Gateway puts every service/app it spawns in its lifetime job via
//!   [`contain_in_lifetime_job`]: when the Gateway dies — cleanly, by
//!   `taskkill`, or by a crash — the children must die with it. Without that
//!   a restart leaves a second copy of every app alive on its old port, and
//!   on Windows the orphan keeps a lock on `versions/<v>/bin/<app>.exe`,
//!   which blocks the next install of that version and the next build into
//!   the same directory.
//! - A Runtime puts *itself* in its own lifetime job via
//!   [`contain_self_in_lifetime_job`]: shell background jobs (ADR-126) run
//!   with the instance's `workspace/` as their current directory, and a
//!   reparented survivor keeps a handle on that directory, so a later
//!   upgrade's `rename(workspace → temp)` fails with a sharing violation.
//!   The job makes every descendant die with the Runtime, however it exits.
//!
//! - **Windows**: one unnamed Job Object per process, created with
//!   `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` and never closed, so the kernel
//!   terminates every member when the owner's handle table goes away. This
//!   needs no cooperation from the owner's own shutdown path, which is what
//!   makes it cover the force-kill and crash cases too. Descendants join the
//!   job automatically (job membership is inherited at creation).
//! - **Unix**: no-op. The Gateway's SIGINT handler kills its children before
//!   exiting, and a `SIGKILL`ed Gateway is reclaimed by
//!   [`crate::process::lifetime`]'s caller recording the child's PID: the next
//!   start reaps a live PID from the last run (`app::supervisor`). A
//!   `PR_SET_PDEATHSIG` would be the direct equivalent, but it fires when the
//!   *thread* that spawned dies, not the process, so it silently misses the
//!   common case; the PID record is the honest mechanism.
//!
//! Deliberately separate from [`super::tree`]: that job is per command and
//! must NOT kill detached grandchildren on drop, which is the opposite
//! lifetime rule.

/// Create (once) and return this process's kill-on-close lifetime job handle;
/// `0` when the job is unavailable.
#[cfg(windows)]
fn lifetime_job() -> usize {
    use windows_sys::Win32::Foundation::{CloseHandle, GetLastError};
    use windows_sys::Win32::System::JobObjects::{
        CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JobObjectExtendedLimitInformation, SetInformationJobObject,
    };

    // The handle is intentionally never closed: closing the last handle is
    // exactly what triggers the kill, and that must happen only when this
    // process ends.
    static JOB: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    *JOB.get_or_init(|| {
        // SAFETY: null attributes/name, all handles are checked below.
        unsafe {
            let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if job.is_null() {
                tracing::warn!(
                    error = GetLastError(),
                    "lifetime job unavailable (CreateJobObjectW failed)"
                );
                return 0;
            }
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            if SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                &info as *const _ as *const std::ffi::c_void,
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            ) == 0
            {
                tracing::warn!(
                    error = GetLastError(),
                    "lifetime job unavailable (SetInformationJobObject failed); \
                     descendants will not be killed on process exit"
                );
                CloseHandle(job);
                return 0;
            }
            job as usize
        }
    })
}

/// Put `pid` under the Gateway's lifetime: it is killed by the OS when the
/// Gateway process dies, however it dies. Best-effort — a failure is logged
/// and leaves the explicit shutdown paths as the only guarantee.
#[cfg(windows)]
pub fn contain_in_lifetime_job(pid: u32) {
    use windows_sys::Win32::Foundation::{CloseHandle, GetLastError};
    use windows_sys::Win32::System::JobObjects::AssignProcessToJobObject;
    use windows_sys::Win32::System::Threading::{
        OpenProcess, PROCESS_SET_QUOTA, PROCESS_TERMINATE,
    };

    if pid == 0 {
        return;
    }
    let job = lifetime_job();
    if job == 0 {
        return;
    }
    // SAFETY: `job` came from `CreateJobObjectW` and is alive for the process
    // lifetime; `OpenProcess`'s handle is closed on every path below.
    unsafe {
        let proc = OpenProcess(PROCESS_SET_QUOTA | PROCESS_TERMINATE, 0, pid);
        if proc.is_null() {
            // Already exited — nothing left to contain.
            return;
        }
        if AssignProcessToJobObject(job as _, proc) == 0 {
            // Typically ERROR_ACCESS_DENIED: this process is itself inside a
            // job that forbids nesting (some CI supervisors).
            tracing::warn!(
                pid,
                error = GetLastError(),
                "lifetime job assignment failed; this child can outlive its parent"
            );
        }
        CloseHandle(proc);
    }
}

/// Put the calling process itself under the lifetime job: descendants it
/// spawns afterwards inherit membership, so the kernel terminates them all
/// when this process dies — however it dies (stop, crash, idle exit).
///
/// Call once from process startup, before spawning children that must be
/// contained. Idempotent.
#[cfg(windows)]
pub fn contain_self_in_lifetime_job() {
    use std::sync::atomic::{AtomicBool, Ordering};
    use windows_sys::Win32::Foundation::GetLastError;
    use windows_sys::Win32::System::JobObjects::AssignProcessToJobObject;
    use windows_sys::Win32::System::Threading::GetCurrentProcess;

    static ASSIGNED: AtomicBool = AtomicBool::new(false);
    if ASSIGNED.swap(true, Ordering::SeqCst) {
        return;
    }
    let job = lifetime_job();
    if job == 0 {
        return;
    }
    // SAFETY: `job` came from `CreateJobObjectW` and is alive for the process
    // lifetime; `GetCurrentProcess` is a pseudo-handle that must not be closed.
    unsafe {
        if AssignProcessToJobObject(job as _, GetCurrentProcess()) == 0 {
            // Typically ERROR_ACCESS_DENIED: this process is itself inside a
            // job that forbids nesting (some CI supervisors).
            tracing::warn!(
                error = GetLastError(),
                "lifetime job assignment failed; descendants can outlive this process"
            );
        }
    }
}

/// Unix has no kill-on-parent-exit primitive that survives the common cases;
/// see the module docs. The Gateway's SIGINT handler and the next start's PID
/// reap are the guarantees there.
#[cfg(not(windows))]
pub fn contain_in_lifetime_job(_pid: u32) {}

/// Unix counterpart of [`contain_self_in_lifetime_job`]: no-op (see the module
/// docs for the Unix lifetime guarantees).
#[cfg(not(windows))]
pub fn contain_self_in_lifetime_job() {}
