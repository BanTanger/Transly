#![allow(unsafe_code)]

//! The only unsafe call in the LLM runtime: turning the guard's request to stop
//! its direct child into SIGTERM, so llama-server can exit before the 2 s
//! SIGKILL fallback. `libc::kill` has no memory-safety effect and receives a
//! plain PID of a child this process just spawned.

#[cfg(unix)]
pub(crate) fn terminate(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    // SAFETY: a signal number and a PID are plain integers. The PID belongs to
    // the guard's direct child; a recycled PID can at worst receive SIGTERM.
    unsafe { libc::kill(pid as libc::pid_t, libc::SIGTERM) == 0 }
}

#[cfg(not(unix))]
pub(crate) fn terminate(_pid: u32) -> bool {
    false
}
