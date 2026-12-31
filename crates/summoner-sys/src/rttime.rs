//! Linux: the CPU limit on this process's realtime threads (`RLIMIT_RTTIME`), which ends a host program whose plugin
//! never returns from a realtime block.
//!
//! A realtime thread that never blocks holds its core against everything of a lower priority. The kernel counts the CPU
//! time such a thread uses without blocking, and kills the process past the limit. The application's own wedge detector
//! takes seconds, and needs a core to run on.
//!
//! For the host program only: the limit is process-wide, permanent and inherited by child processes, so an
//! application's own process must not set it.

/// The CPU time a realtime thread may use without blocking, in microseconds, before the kernel kills the process.
pub const LIMIT_US: u64 = 500_000;

/// Sets the limit, never raising a lower one that is already there. The soft limit equals the hard one, so the death is
/// a `SIGKILL`: no handler of a plugin's delays it, and no core file is written.
pub fn limit_this_process() -> std::io::Result<()> {
    let mut now = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    // SAFETY: `now` is a live rlimit for the call to fill.
    if unsafe { libc::getrlimit(libc::RLIMIT_RTTIME, &mut now) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    let hard = now.rlim_max.min(LIMIT_US);
    let new = libc::rlimit {
        rlim_cur: now.rlim_cur.min(hard),
        rlim_max: hard,
    };
    // SAFETY: `new` is a live rlimit, only read; lowering a limit needs no privilege.
    if unsafe { libc::setrlimit(libc::RLIMIT_RTTIME, &new) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}
