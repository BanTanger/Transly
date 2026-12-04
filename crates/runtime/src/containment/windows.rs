#![allow(unsafe_code)]

//! Windows containment: the child is created suspended and without a console,
//! assigned to a private Job object with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`
//! and no breakaway, then resumed.
//!
//! Everything here is `windows-sys`; the ToolHelp snapshot yields the suspended
//! child's initial thread so it can be resumed only after the Job owns it. The
//! `Win32_System_Diagnostics_ToolHelp` feature belongs to the T01 dependency
//! baseline.

use super::{ContainmentError, ProcessIdentity};
use std::os::windows::io::AsRawHandle;
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, Command};
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Thread32First, Thread32Next, TH32CS_SNAPTHREAD, THREADENTRY32,
};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
    SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
};
use windows_sys::Win32::System::Threading::{
    GetProcessTimes, OpenProcess, OpenThread, QueryFullProcessImageNameW, ResumeThread,
    TerminateProcess, CREATE_NO_WINDOW, CREATE_SUSPENDED, PROCESS_QUERY_LIMITED_INFORMATION,
    THREAD_SUSPEND_RESUME,
};

pub struct PlatformGuard {
    job: isize,
}

impl PlatformGuard {
    fn raw(&self) -> HANDLE {
        self.job as HANDLE
    }
}

/// The Job object that must exist before `CreateProcess` so the child is
/// assigned before it can run any code.
pub struct Prepared {
    job: isize,
}

impl Prepared {
    fn raw(&self) -> HANDLE {
        self.job as HANDLE
    }
}

pub fn prepare() -> Result<Prepared, ContainmentError> {
    let job = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
    if job.is_null() {
        return Err(ContainmentError::Job(win_error_text("CreateJobObjectW")));
    }
    let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
    limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    let configured = unsafe {
        SetInformationJobObject(
            job,
            JobObjectExtendedLimitInformation,
            &limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION as *const core::ffi::c_void,
            std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        )
    };
    if configured == 0 {
        unsafe { CloseHandle(job) };
        return Err(ContainmentError::Job(win_error_text(
            "SetInformationJobObject",
        )));
    }
    Ok(Prepared { job: job as isize })
}

impl Drop for Prepared {
    fn drop(&mut self) {
        if self.job != 0 {
            unsafe { CloseHandle(self.raw()) };
            self.job = 0;
        }
    }
}

pub fn configure(command: &mut Command) {
    command.creation_flags(CREATE_SUSPENDED | CREATE_NO_WINDOW);
}

impl Prepared {
    /// Assign the suspended child to the prepared Job, record its identity, then
    /// resume it. On failure the child is terminated; the Job handle is closed
    /// by `Drop`, which also kills anything already inside it.
    pub fn adopt(
        mut self,
        child: &Child,
        session: &str,
    ) -> Result<(ProcessIdentity, PlatformGuard), ContainmentError> {
        let process = child.as_raw_handle() as HANDLE;
        if unsafe { AssignProcessToJobObject(self.raw(), process) } == 0 {
            return Err(ContainmentError::Job(win_error_text(
                "AssignProcessToJobObject",
            )));
        }

        let identity = ProcessIdentity {
            pid: child.id(),
            start_time: creation_time(process)?,
            executable: executable_path(process)?,
            session: session.to_owned(),
            containment: Some(format!("job:{}", child.id())),
        };

        if let Err(error) = resume_initial_thread(child.id()) {
            unsafe {
                TerminateProcess(process, 1);
            }
            return Err(error);
        }

        let job = self.job;
        self.job = 0;
        Ok((identity, PlatformGuard { job }))
    }
}

pub fn is_alive_verified(identity: &ProcessIdentity) -> bool {
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, identity.pid) };
    if process.is_null() {
        return false;
    }
    let verified = creation_time(process)
        .map(|start| start == identity.start_time)
        .unwrap_or(false)
        && executable_path(process)
            .map(|executable| executable == identity.executable)
            .unwrap_or(false);
    unsafe { CloseHandle(process) };
    verified
}

impl PlatformGuard {

    pub fn release_group(&mut self, _identity: &ProcessIdentity) {
        // Closing the Job handle kills whatever is left in this Job only.
        if self.job != 0 {
            unsafe { CloseHandle(self.raw()) };
            self.job = 0;
        }
    }
}

impl Drop for PlatformGuard {
    fn drop(&mut self) {
        if self.job != 0 {
            unsafe { CloseHandle(self.raw()) };
            self.job = 0;
        }
    }
}

fn resume_initial_thread(pid: u32) -> Result<(), ContainmentError> {
    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) };
    if snapshot.is_null() || snapshot == INVALID_HANDLE_VALUE {
        return Err(ContainmentError::Resume);
    }
    let mut entry = THREADENTRY32 {
        dwSize: std::mem::size_of::<THREADENTRY32>() as u32,
        cntUsage: 0,
        th32ThreadID: 0,
        th32OwnerProcessID: 0,
        tpBasePri: 0,
        tpDeltaPri: 0,
        dwFlags: 0,
    };
    let mut resumed = false;
    let mut more = unsafe { Thread32First(snapshot, &mut entry) } != 0;
    while more {
        if entry.th32OwnerProcessID == pid {
            let thread = unsafe { OpenThread(THREAD_SUSPEND_RESUME, 0, entry.th32ThreadID) };
            if !thread.is_null() {
                let previous = unsafe { ResumeThread(thread) };
                unsafe { CloseHandle(thread) };
                if previous != u32::MAX {
                    resumed = true;
                }
            }
        }
        entry.dwSize = std::mem::size_of::<THREADENTRY32>() as u32;
        more = unsafe { Thread32Next(snapshot, &mut entry) } != 0;
    }
    unsafe { CloseHandle(snapshot) };
    if resumed {
        Ok(())
    } else {
        Err(ContainmentError::Resume)
    }
}

fn creation_time(process: HANDLE) -> Result<u64, ContainmentError> {
    let mut creation = windows_sys::Win32::Foundation::FILETIME {
        dwLowDateTime: 0,
        dwHighDateTime: 0,
    };
    let mut exit = creation;
    let mut kernel = creation;
    let mut user = creation;
    let ok = unsafe { GetProcessTimes(process, &mut creation, &mut exit, &mut kernel, &mut user) };
    if ok == 0 {
        return Err(ContainmentError::Identity(win_error("GetProcessTimes")));
    }
    Ok(((creation.dwHighDateTime as u64) << 32) | creation.dwLowDateTime as u64)
}

fn executable_path(process: HANDLE) -> Result<PathBuf, ContainmentError> {
    let mut buffer = vec![0u16; 32 * 1024];
    let mut size = buffer.len() as u32;
    let ok = unsafe { QueryFullProcessImageNameW(process, 0, buffer.as_mut_ptr(), &mut size) };
    if ok == 0 {
        return Err(ContainmentError::Identity(win_error("QueryFullProcessImageNameW")));
    }
    use std::os::windows::ffi::OsStringExt;
    Ok(PathBuf::from(std::ffi::OsString::from_wide(
        &buffer[..size as usize],
    )))
}

fn win_error(call: &str) -> std::io::Error {
    let error = std::io::Error::last_os_error();
    std::io::Error::new(error.kind(), format!("{call} failed: {error}"))
}

fn win_error_text(call: &str) -> String {
    win_error(call).to_string()
}
