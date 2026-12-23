//! Resource limits shared by the Unix backends. They are set on the child
//! before `exec` and inherited by every process it starts.

use std::io;

use super::ResourceLimits;

// glibc takes an enum for the resource; musl and the BSDs take an int.
#[cfg(all(target_os = "linux", target_env = "gnu"))]
type RlimitResource = libc::__rlimit_resource_t;
#[cfg(not(all(target_os = "linux", target_env = "gnu")))]
type RlimitResource = libc::c_int;

/// `RLIMIT_NPROC` is not applied to root, so the process limit cannot be
/// enforced for that user.
#[cfg(target_os = "linux")]
pub const ROOT_EXEMPT_MESSAGE: &str = "Error: maxProcesses is set, but the kernel does not apply the process limit to root. Run AutoClaw as a regular user, or remove maxProcesses.";

/// The `RLIMIT_NPROC` value that lets a command keep at most `allowance`
/// processes of its own. The limit counts everything the user runs, so
/// what the user is already charged is added on top.
#[cfg(target_os = "linux")]
pub fn process_limit(allowance: u64) -> io::Result<u64> {
    if unsafe { libc::getuid() } == 0 {
        return Err(io::Error::other(ROOT_EXEMPT_MESSAGE));
    }
    // One more for the shell that runs the command.
    Ok(charged_processes()? + allowance + 1)
}

#[cfg(not(target_os = "linux"))]
pub fn process_limit(allowance: u64) -> io::Result<u64> {
    // The BSD kernel reports its live processes. Whether it charges
    // anything else against RLIMIT_NPROC has not been checked.
    Ok(process_count()? + allowance + 1)
}

/// What the kernel currently charges to this user against
/// `RLIMIT_NPROC`, threads included: the lowest limit that still lets a
/// process of this user fork once. The kernel is asked directly, because
/// what it charges is not the number of live threads visible in `/proc`:
/// measured on Linux 5.15, with 8 live threads the lowest limit that
/// allowed a fork was 16.
///
/// The probing runs in a throwaway child: lowering the limit is visible to
/// every thread of a process, and AutoClaw starts commands from several.
#[cfg(target_os = "linux")]
fn charged_processes() -> io::Result<u64> {
    // Nothing can be probed above the inherited soft limit.
    const CEILING: u64 = 1 << 22;
    unsafe {
        let mut fds: [libc::c_int; 2] = [0; 2];
        if libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) != 0 {
            return Err(io::Error::last_os_error());
        }
        let [read_fd, write_fd] = fds;
        match libc::fork() {
            -1 => {
                libc::close(read_fd);
                libc::close(write_fd);
                Err(io::Error::last_os_error())
            }
            // The probing child: system calls only.
            0 => {
                libc::close(read_fd);
                let answer = probe(CEILING);
                let _ = libc::write(
                    write_fd,
                    &answer as *const u64 as *const libc::c_void,
                    std::mem::size_of::<u64>(),
                );
                libc::_exit(0);
            }
            child => {
                libc::close(write_fd);
                let mut answer = 0u64;
                let mut seen = 0usize;
                while seen < std::mem::size_of::<u64>() {
                    let written = libc::read(
                        read_fd,
                        &mut answer as *mut u64 as *mut libc::c_void,
                        std::mem::size_of::<u64>() - seen,
                    );
                    if written <= 0 {
                        break;
                    }
                    seen += written as usize;
                }
                libc::close(read_fd);
                let _ = libc::waitpid(child, std::ptr::null_mut(), 0);
                if seen != std::mem::size_of::<u64>() || answer == u64::MAX {
                    return Err(io::Error::other(
                        "the kernel would not say what the user is charged",
                    ));
                }
                Ok(answer)
            }
        }
    }
}

/// The binary search, run by the probing child. Returns the lowest limit
/// that still allowed a fork, or `u64::MAX` when the limit could not be
/// lowered.
// `rlim_t` is narrower than `u64` on some targets, so the values are
// converted explicitly everywhere.
#[cfg(target_os = "linux")]
#[allow(clippy::unnecessary_cast)]
unsafe fn probe(ceiling: u64) -> u64 {
    let mut original: libc::rlimit = std::mem::zeroed();
    if libc::getrlimit(libc::RLIMIT_NPROC, &mut original) != 0 {
        return u64::MAX;
    }
    let mut low = 1u64;
    let mut high = clamp(ceiling, wide(original.rlim_cur)).max(1);
    while low < high {
        let mid = (low + high) / 2;
        let limit = libc::rlimit {
            rlim_cur: mid as libc::rlim_t,
            rlim_max: original.rlim_max,
        };
        if libc::setrlimit(libc::RLIMIT_NPROC, &limit) != 0 {
            return u64::MAX;
        }
        match libc::fork() {
            -1 => {
                if std::io::Error::last_os_error().raw_os_error() != Some(libc::EAGAIN) {
                    return u64::MAX;
                }
                // Charged above `mid`.
                low = mid + 1;
            }
            // The forked grandchild only leaves.
            0 => libc::_exit(0),
            grandchild => {
                let _ = libc::waitpid(grandchild, std::ptr::null_mut(), 0);
                high = mid;
            }
        }
    }
    low
}

/// The number of processes the user has, from the kernel's process list.
/// Threads are not counted; whether the kernel charges them against
/// `RLIMIT_NPROC` as well has not been checked.
#[cfg(not(target_os = "linux"))]
fn process_count() -> io::Result<u64> {
    // `proc_listpids` fills the buffer with `pid_t` values and returns the
    // number of bytes it wrote, or the number needed for an empty buffer.
    const PROC_UID_ONLY: u32 = 4;
    let uid = unsafe { libc::getuid() } as u32;
    unsafe {
        let needed = libc::proc_listpids(PROC_UID_ONLY, uid, std::ptr::null_mut(), 0);
        if needed <= 0 {
            return Err(io::Error::last_os_error());
        }
        // Room for processes started between the two calls.
        let capacity = needed as usize / std::mem::size_of::<libc::pid_t>() + 64;
        let mut pids: Vec<libc::pid_t> = vec![0; capacity];
        let filled = libc::proc_listpids(
            PROC_UID_ONLY,
            uid,
            pids.as_mut_ptr() as *mut libc::c_void,
            (capacity * std::mem::size_of::<libc::pid_t>()) as libc::c_int,
        );
        if filled <= 0 {
            return Err(io::Error::last_os_error());
        }
        Ok((filled as usize / std::mem::size_of::<libc::pid_t>()) as u64)
    }
}

/// `rlim_t` is 32 bits wide on some targets; limits are compared as `u64`.
#[allow(clippy::unnecessary_cast)]
fn wide(value: libc::rlim_t) -> u64 {
    value as u64
}

/// The limit to set given the configured one and the current hard limit: an
/// unprivileged process cannot raise a hard limit, so values above it are
/// clamped down. An unlimited hard limit keeps the configured value.
fn clamp(limit: u64, hard: u64) -> u64 {
    if hard == wide(libc::RLIM_INFINITY) {
        limit
    } else {
        limit.min(hard)
    }
}

/// Lowers the limits for the calling process.
pub fn apply(limits: ResourceLimits, processes: Option<u64>) -> io::Result<()> {
    set(
        libc::RLIMIT_DATA,
        limits.memory_mb.map(|mb| mb * 1024 * 1024),
    )?;
    set(libc::RLIMIT_CPU, limits.cpu_seconds)?;
    set(libc::RLIMIT_NPROC, processes)
}

#[allow(clippy::unnecessary_cast)]
fn set(resource: RlimitResource, limit: Option<u64>) -> io::Result<()> {
    let Some(limit) = limit else {
        return Ok(());
    };
    unsafe {
        let mut current: libc::rlimit = std::mem::zeroed();
        if libc::getrlimit(resource, &mut current) != 0 {
            return Err(io::Error::last_os_error());
        }
        let value = clamp(limit, wide(current.rlim_max));
        if value == 0 {
            return Ok(());
        }
        let new = libc::rlimit {
            rlim_cur: value as libc::rlim_t,
            rlim_max: value as libc::rlim_t,
        };
        if libc::setrlimit(resource, &new) != 0 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn limits_above_the_hard_limit_are_clamped_to_it() {
        let infinity = wide(libc::RLIM_INFINITY);
        assert_eq!(clamp(256, infinity), 256);
        assert_eq!(clamp(1 << 40, 1 << 20), 1 << 20);
        assert_eq!(clamp(512, 1 << 20), 512);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn the_process_limit_is_refused_for_root_only() {
        let result = process_limit(5);
        if unsafe { libc::getuid() } == 0 {
            assert!(result.unwrap_err().to_string().contains("root"));
        } else {
            assert!(result.unwrap() > 5);
        }
    }

    /// A child given the derived limit can still fork, which is the whole
    /// point of measuring instead of counting.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_child_under_the_process_limit_can_still_fork() {
        if unsafe { libc::getuid() } == 0 {
            return;
        }
        // The limit counts every process of the user, and the other tests
        // of this suite start processes of their own while this one runs.
        // The allowance leaves room for them; a fork that still fails is
        // retried once they have had time to finish.
        let mut status = 0;
        for _ in 0..20 {
            status = unsafe { fork_under(process_limit(64).unwrap()) };
            if status == 0 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(250));
        }
        assert_eq!(status, 0);
    }

    /// Starts a child with `limit` as its process limit and asks it to
    /// fork once. 0: the fork worked, 1: refused under the limit, 2: the
    /// limit could not be applied, 3: the child itself did not start.
    #[cfg(target_os = "linux")]
    unsafe fn fork_under(limit: u64) -> i32 {
        match libc::fork() {
            -1 => 3,
            0 => {
                let limit = libc::rlimit {
                    rlim_cur: limit as libc::rlim_t,
                    rlim_max: limit as libc::rlim_t,
                };
                let mut outcome = 2;
                if libc::setrlimit(libc::RLIMIT_NPROC, &limit) == 0 {
                    outcome = match libc::fork() {
                        0 => libc::_exit(0),
                        -1 => 1,
                        grandchild => {
                            let _ = libc::waitpid(grandchild, std::ptr::null_mut(), 0);
                            0
                        }
                    };
                }
                libc::_exit(outcome);
            }
            child => {
                let mut status = 0;
                let _ = libc::waitpid(child, &mut status, 0);
                libc::WEXITSTATUS(status)
            }
        }
    }
}
