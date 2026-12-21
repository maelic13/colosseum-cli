//! Ends the engines when this process dies without doing so. macOS has no
//! parent-death signal, so a small process of our own holds the other end of a
//! pipe: when we die, for any reason, the system closes our end, and it kills
//! the engine groups that are still registered.

use std::io::Error;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};

/// Engine groups kept at once. More are not watched.
const GROUPS: usize = 4096;

pub(crate) struct EngineGuard {
    /// The only write end: engines do not inherit it.
    pipe: OwnedFd,
}

impl EngineGuard {
    /// Forks the guard. No engine may start before this returns, or it could
    /// inherit the pipe and keep it open.
    pub(crate) fn start() -> std::io::Result<Self> {
        let mut ends = [0; 2];
        // SAFETY: a live array for the two descriptors.
        if unsafe { libc::pipe(ends.as_mut_ptr()) } != 0 {
            return Err(Error::last_os_error());
        }
        // SAFETY: both descriptors were just opened and are owned here alone.
        let (read, pipe) =
            unsafe { (OwnedFd::from_raw_fd(ends[0]), OwnedFd::from_raw_fd(ends[1])) };
        for end in [&read, &pipe] {
            // SAFETY: an open descriptor.
            if unsafe { libc::fcntl(end.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) } != 0 {
                return Err(Error::last_os_error());
            }
        }
        // SAFETY: sysconf has no preconditions.
        let open_max = unsafe { libc::sysconf(libc::_SC_OPEN_MAX) };
        let descriptors = i32::try_from(open_max)
            .unwrap_or(i32::MAX)
            .clamp(256, 65_536);
        // SAFETY: the child runs `guard` alone, which only makes
        // async-signal-safe calls, as a fork of a threaded process requires.
        match unsafe { libc::fork() } {
            -1 => Err(Error::last_os_error()),
            0 => unsafe { guard(read.as_raw_fd(), descriptors) },
            _ => Ok(Self { pipe }),
        }
    }

    /// Ends this process group if we die before [`Self::release`].
    pub(crate) fn watch(&self, group: i32) -> std::io::Result<()> {
        self.send(group)
    }

    pub(crate) fn release(&self, group: i32) {
        // A guard that is gone watches nothing any more.
        let _ = self.send(-group);
    }

    /// One write of four bytes, which a pipe never splits or mixes with
    /// another.
    fn send(&self, message: i32) -> std::io::Result<()> {
        let bytes = message.to_ne_bytes();
        loop {
            // SAFETY: an open descriptor and a live buffer of that length.
            let written =
                unsafe { libc::write(self.pipe.as_raw_fd(), bytes.as_ptr().cast(), bytes.len()) };
            if written == bytes.len() as isize {
                return Ok(());
            }
            let error = Error::last_os_error();
            if error.kind() != std::io::ErrorKind::Interrupted {
                return Err(error);
            }
        }
    }
}

/// The guard's whole life. A positive number adds a group, a negative one
/// removes it, and the end of the input means that the owner is gone.
unsafe fn guard(input: i32, descriptors: i32) -> ! {
    // SAFETY: async-signal-safe calls on this process's own state.
    unsafe {
        // Out of the terminal's reach: Ctrl-C is for the owner to handle.
        libc::setsid();
        for signal in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP] {
            libc::signal(signal, libc::SIG_DFL);
        }
        // The owner's files, its output among them, must not stay open here.
        for descriptor in 0..descriptors {
            if descriptor != input {
                libc::close(descriptor);
            }
        }
        let mut groups = [0_i32; GROUPS];
        loop {
            let mut message = [0_u8; 4];
            let length = libc::read(input, message.as_mut_ptr().cast(), message.len());
            if length == 4 {
                let message = i32::from_ne_bytes(message);
                let (from, to) = if message > 0 {
                    (0, message)
                } else {
                    (message.wrapping_neg(), 0)
                };
                for slot in &mut groups {
                    if *slot == from {
                        *slot = to;
                        break;
                    }
                }
            } else if length >= 0 || Error::last_os_error().raw_os_error() != Some(libc::EINTR) {
                break;
            }
        }
        for group in groups {
            if group > 0 {
                libc::kill(-group, libc::SIGKILL);
            }
        }
        libc::_exit(0)
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::process::{CommandExt, ExitStatusExt};
    use std::process::{Child, Command, Stdio};
    use std::time::{Duration, Instant};

    use super::*;

    /// An engine that never looks at its input, with a child of its own.
    fn deaf_engine() -> Child {
        Command::new("/bin/sh")
            .args(["-c", "sleep 60; true"])
            .stdin(Stdio::null())
            .process_group(0)
            .spawn()
            .unwrap()
    }

    /// The end of the pipe is what the owner's death looks like to the guard.
    #[test]
    fn the_owners_end_kills_the_groups_still_watched_and_no_other() {
        let guard = EngineGuard::start().unwrap();
        let (mut watched, mut released) = (deaf_engine(), deaf_engine());
        guard.watch(released.id() as i32).unwrap();
        guard.watch(watched.id() as i32).unwrap();
        guard.release(released.id() as i32);
        std::thread::sleep(Duration::from_millis(20));
        assert!(watched.try_wait().unwrap().is_none(), "killed too early");

        drop(guard);
        let give_up = Instant::now() + Duration::from_secs(30);
        let status = loop {
            if let Some(status) = watched.try_wait().unwrap() {
                break status;
            }
            assert!(Instant::now() < give_up, "the engine outlived its owner");
            std::thread::sleep(Duration::from_millis(1));
        };
        assert_eq!(status.signal(), Some(libc::SIGKILL));
        let spared = released.try_wait().unwrap();
        // SAFETY: the test's own process group.
        unsafe { libc::kill(-(released.id() as i32), libc::SIGKILL) };
        released.wait().unwrap();
        assert_eq!(spared, None, "a released engine was killed");
    }
}
