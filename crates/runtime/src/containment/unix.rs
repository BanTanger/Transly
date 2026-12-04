#![allow(unsafe_code)]

//! Unix containment: every engine child is its own process group. The parent
//! keeps the `Child`, a verified identity, and the group id. SIGKILL is only
//! ever sent to that group, never to a name.

use super::{ContainmentError, ProcessIdentity};
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, Command};

pub struct PlatformGuard {
    group: libc::pid_t,
}

/// Containment prepared before the child is spawned. Unix needs no pre-spawn
/// kernel object; [`configure`] puts the child in its own process group.
pub struct Prepared;

pub fn prepare() -> Result<Prepared, ContainmentError> {
    Ok(Prepared)
}
pub fn configure(command: &mut Command) {
    command.process_group(0);
}

pub fn exited_unreaped(pid: u32) -> bool {
    let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
    let result = unsafe { libc::waitid(libc::P_PID, pid as libc::id_t, &mut info,
        libc::WEXITED | libc::WNOHANG | libc::WNOWAIT) };
    result == 0 && unsafe { info.si_pid() } == pid as libc::pid_t
}

pub fn adopt(
    child: &Child,
    session: &str,
) -> Result<(ProcessIdentity, PlatformGuard), ContainmentError> {
    let pid = child.id();
    let group = unsafe { libc::getpgid(pid as libc::pid_t) };
    if group < 0 {
        return Err(ContainmentError::Identity(std::io::Error::last_os_error()));
    }
    if group != pid as libc::pid_t {
        return Err(ContainmentError::NotADedicatedGroup);
    }
    let identity = ProcessIdentity {
        pid,
        start_time: start_time(pid).map_err(ContainmentError::Identity)?,
        executable: executable_path(pid).map_err(ContainmentError::Identity)?,
        session: session.to_owned(),
        containment: Some(format!("pgid:{group}")),
    };
    Ok((identity, PlatformGuard { group }))
}

impl Prepared {
    pub fn adopt(
        self,
        child: &Child,
        session: &str,
    ) -> Result<(ProcessIdentity, PlatformGuard), ContainmentError> {
        adopt(child, session)
    }
}

/// True only when the live process is still the child this record adopted.
///
/// An adopted child may `exec` after adoption: a launcher can be a wrapper, and
/// on macOS `/usr/bin/python3` is a shim that re-execs the framework
/// interpreter. `exec` keeps the PID, the creation time and the process group;
/// it only swaps the executable image. Comparing the image path would therefore
/// report a live, owned child as foreign and disarm cleanup, so the recorded
/// path stays in the identity as evidence while creation time is the anchor: a
/// recycled PID cannot share it, and this guard keeps the unreaped `Child`, so
/// the PID is either a live descendant or our own zombie.
pub fn is_alive_verified(identity: &ProcessIdentity) -> bool {
    if !process_exists(identity.pid) {
        return false;
    }
    match start_time(identity.pid) {
        Ok(start) => {
            start == identity.start_time
                && unsafe { libc::getpgid(identity.pid as libc::pid_t) }
                    == identity.pid as libc::pid_t
        }
        Err(_) => false,
    }
}

impl PlatformGuard {
    /// Signal this group only when ownership is provable: either the leader is
    /// still an unreaped child of this process, so its zombie pins the group ID,
    /// or the live leader still matches the recorded PID, creation time and
    /// group. A recycled PID or a failed identity lookup is never signalled, so
    /// cleanup can never kill an unrelated user process. A child that `exec`ed
    /// after adoption still matches, which is what lets a release confirm that
    /// the process is gone.
    pub fn release_group(&mut self, identity: &ProcessIdentity) {
        if self.group <= 0 {
            return;
        }
        if unsafe { libc::kill(-self.group, 0) } != 0 {
            return;
        }
        if !exited_unreaped(identity.pid) && !is_alive_verified(identity) {
            return;
        }
        unsafe {
            libc::killpg(self.group, libc::SIGKILL);
        }
    }
}

fn process_exists(pid: u32) -> bool {
    let result = unsafe { libc::kill(pid as libc::pid_t, 0) };
    result == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

#[cfg(target_os = "macos")]
fn start_time(pid: u32) -> std::io::Result<u64> {
    native::start_time(pid)
}

#[cfg(target_os = "macos")]
fn executable_path(pid: u32) -> std::io::Result<PathBuf> {
    native::executable_path(pid)
}

#[cfg(target_os = "linux")]
fn start_time(pid: u32) -> std::io::Result<u64> {
    native::start_time(pid)
}

#[cfg(target_os = "linux")]
fn executable_path(pid: u32) -> std::io::Result<PathBuf> {
    native::executable_path(pid)
}

#[cfg(all(unix, not(any(target_os = "macos", target_os = "linux"))))]
fn start_time(_pid: u32) -> std::io::Result<u64> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "process start time is not available on this platform",
    ))
}

#[cfg(all(unix, not(any(target_os = "macos", target_os = "linux"))))]
fn executable_path(_pid: u32) -> std::io::Result<PathBuf> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "process executable path is not available on this platform",
    ))
}

#[cfg(target_os = "macos")]
mod native {
    use std::ffi::CStr;
    use std::os::unix::ffi::OsStringExt;
    use std::path::PathBuf;

    const PROC_PIDTBSDINFO: libc::c_int = 3;
    const PATH_MAX: usize = 4096;

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct ProcBsdInfo {
        pbi_flags: u32,
        pbi_status: u32,
        pbi_xstatus: u32,
        pbi_pid: u32,
        pbi_ppid: u32,
        pbi_uid: u32,
        pbi_gid: u32,
        pbi_ruid: u32,
        pbi_rgid: u32,
        pbi_svuid: u32,
        pbi_svgid: u32,
        rfu_1: u32,
        pbi_comm: [u8; 16],
        pbi_name: [u8; 32],
        pbi_nfiles: u32,
        pbi_pgid: u32,
        pbi_pjobc: u32,
        e_tdev: u32,
        e_tpgid: u32,
        pbi_nice: i32,
        pbi_start_tvsec: u64,
        pbi_start_tvusec: u64,
    }

    extern "C" {
        fn proc_pidinfo(
            pid: libc::c_int,
            flavor: libc::c_int,
            argument: u64,
            buffer: *mut libc::c_void,
            buffer_size: libc::c_int,
        ) -> libc::c_int;
        fn proc_pidpath(
            pid: libc::c_int,
            buffer: *mut libc::c_void,
            buffer_size: u32,
        ) -> libc::c_int;
    }

    pub fn start_time(pid: u32) -> std::io::Result<u64> {
        let mut info = ProcBsdInfo {
            pbi_flags: 0,
            pbi_status: 0,
            pbi_xstatus: 0,
            pbi_pid: 0,
            pbi_ppid: 0,
            pbi_uid: 0,
            pbi_gid: 0,
            pbi_ruid: 0,
            pbi_rgid: 0,
            pbi_svuid: 0,
            pbi_svgid: 0,
            rfu_1: 0,
            pbi_comm: [0; 16],
            pbi_name: [0; 32],
            pbi_nfiles: 0,
            pbi_pgid: 0,
            pbi_pjobc: 0,
            e_tdev: 0,
            e_tpgid: 0,
            pbi_nice: 0,
            pbi_start_tvsec: 0,
            pbi_start_tvusec: 0,
        };
        let expected = std::mem::size_of::<ProcBsdInfo>() as libc::c_int;
        let read = unsafe {
            proc_pidinfo(
                pid as libc::c_int,
                PROC_PIDTBSDINFO,
                0,
                &mut info as *mut ProcBsdInfo as *mut libc::c_void,
                expected,
            )
        };
        if read != expected {
            return Err(std::io::Error::last_os_error());
        }
        Ok(info
            .pbi_start_tvsec
            .saturating_mul(1_000_000)
            .saturating_add(info.pbi_start_tvusec))
    }

    pub fn executable_path(pid: u32) -> std::io::Result<PathBuf> {
        let mut buffer = vec![0u8; PATH_MAX];
        let written = unsafe {
            proc_pidpath(
                pid as libc::c_int,
                buffer.as_mut_ptr() as *mut libc::c_void,
                buffer.len() as u32,
            )
        };
        if written <= 0 {
            return Err(std::io::Error::last_os_error());
        }
        let path = CStr::from_bytes_until_nul(&buffer)
            .map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidData, "process path"))?;
        Ok(PathBuf::from(std::ffi::OsString::from_vec(path.to_bytes().to_vec())))
    }
}

#[cfg(target_os = "linux")]
mod native {
    use std::path::PathBuf;

    pub fn start_time(pid: u32) -> std::io::Result<u64> {
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat"))?;
        // Field 22 (1-based) is starttime; fields after the parenthesised command
        // name restart numbering, and the command name never contains ')' at the
        // end of the stat line's second field.
        let tail = stat
            .rsplit_once(')')
            .map(|(_, tail)| tail)
            .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidData, "stat format"))?;
        tail.split_whitespace()
            .nth(19)
            .and_then(|value| value.parse::<u64>().ok())
            .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidData, "starttime"))
    }

    pub fn executable_path(pid: u32) -> std::io::Result<PathBuf> {
        std::fs::read_link(format!("/proc/{pid}/exe"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Read};
    use std::time::{Duration, Instant};

    fn alive(pid: i32) -> bool {
        (unsafe { libc::kill(pid, 0) }) == 0
    }

    fn wait_dead(pid: i32) -> bool {
        let deadline = Instant::now() + Duration::from_secs(3);
        while alive(pid) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        !alive(pid)
    }
    #[test]
    fn adopts_its_own_group_and_releases_only_that_group() {
        let mut command = Command::new("/bin/sh");
        command.args(["-c", "sleep 30 >/dev/null 2>&1 & echo $!; exit 0"]);
        command.stdout(std::process::Stdio::piped());
        configure(&mut command);
        let mut child = command.spawn().expect("spawn shell");
        let mut stdout = child.stdout.take().expect("stdout");
        let mut guard = super::super::prepare()
            .expect("prepare")
            .adopt(child, "containment-test")
            .expect("adopt");

        assert_eq!(guard.identity().session, "containment-test");
        assert!(guard.identity().start_time > 0);
        assert!(guard.identity().executable.is_absolute());
        assert!(guard.is_alive_verified());
        let leader = guard.identity().pid as i32;

        let mut output = String::new();
        stdout
            .read_to_string(&mut output)
            .expect("read leftover pid");
        let leftover: i32 = output
            .lines()
            .next()
            .expect("pid line")
            .trim()
            .parse()
            .expect("pid");
        let deadline = Instant::now() + Duration::from_secs(3);
        while !exited_unreaped(leader as u32) && Instant::now() < deadline {
            std::thread::yield_now();
        }
        assert!(exited_unreaped(leader as u32));
        assert!(alive(leftover), "the background member should outlive the shell");

        // The leader is an unreaped zombie, so the group is still provably ours:
        // clean the legitimate descendant, then reap the leader.
        guard.terminate(Duration::from_secs(3));
        assert!(wait_dead(leftover), "release must kill only this group's leftovers");
        assert!(!alive(leader), "the leader must be reaped");
    }

    #[test]
    fn mismatched_identity_never_signals_the_group() {
        let mut command = Command::new("/bin/sh");
        command.args(["-c", "sleep 30 >/dev/null 2>&1 & echo $!; wait"]);
        command.stdout(std::process::Stdio::piped());
        configure(&mut command);
        let mut child = command.spawn().expect("spawn shell");
        let mut stdout = child.stdout.take().expect("stdout");
        let mut guard = super::super::prepare()
            .expect("prepare")
            .adopt(child, "containment-test")
            .expect("adopt");
        let leader = guard.identity().pid as i32;

        let mut line = String::new();
        BufReader::new(&mut stdout)
            .read_line(&mut line)
            .expect("read leftover pid");
        let leftover: i32 = line.trim().parse().expect("pid");
        assert!(alive(leader));
        assert!(alive(leftover));

        // The recorded executable is evidence, not the anchor: a child that
        // execs keeps its PID, creation time and group, so ownership holds.
        guard.identity.executable = PathBuf::from("/definitely-not-the-spawned-executable");
        assert!(
            guard.is_alive_verified(),
            "an exec by an owned child must not break ownership"
        );

        // Simulate a recycled PID: the recorded creation time no longer
        // matches the live process, so ownership cannot be proven.
        guard.identity.start_time = guard.identity.start_time.wrapping_add(1);
        guard.terminate(Duration::from_millis(200));
        assert!(alive(leader), "an unverified leader must survive");
        assert!(alive(leftover), "unrelated group members must survive");

        // The guard deliberately no longer owns the group; clean up by hand.
        if let Some(child) = guard.child.as_mut() {
            let _ = child.kill();
            let _ = child.wait();
        }
        unsafe {
            libc::kill(leftover, libc::SIGKILL);
        }
        assert!(wait_dead(leftover), "cleanup must reap the background member");
    }
}
