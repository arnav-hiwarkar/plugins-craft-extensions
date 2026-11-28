use std::io;
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::process::{Child, Command};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::Instant;

type Request = (Command, Sender<io::Result<Child>>);

static SPAWNER: OnceLock<Option<Sender<Request>>> = OnceLock::new();
static CHILDREN: Mutex<Vec<(u64, Child)>> = Mutex::new(Vec::new());
static NEXT: AtomicU64 = AtomicU64::new(0);

/// A helper process started by [`spawn`]. Dropping it kills and reaps the process.
pub struct Launched(u64);

/// Starts `command` on one dedicated thread that lives as long as the app, so a child that asks to die
/// with the thread that started it (Linux `PR_SET_PDEATHSIG`) dies exactly when the app does. Every child
/// still running when the app exits normally is killed and reaped then. Gives up with `TimedOut` at `deadline`;
/// a child that starts later is killed at once.
pub fn spawn(command: Command, deadline: Instant) -> io::Result<Launched> {
    let stopped = || io::Error::other("the helper spawner thread stopped");
    let spawner = SPAWNER.get_or_init(start).as_ref().ok_or_else(|| io::Error::other("the helper spawner thread could not start"))?;
    let (reply, answer) = mpsc::channel();
    spawner.send((command, reply)).map_err(|_| stopped())?;
    let child = answer.recv_timeout(deadline.saturating_duration_since(Instant::now())).map_err(|error| match error {
        mpsc::RecvTimeoutError::Timeout => io::ErrorKind::TimedOut.into(),
        mpsc::RecvTimeoutError::Disconnected => stopped(),
    })??;
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    children().push((id, child));
    Ok(Launched(id))
}

impl Launched {
    /// Kills and reaps the process now.
    pub fn kill(&mut self) {
        let taken = {
            let mut children = children();
            children.iter().position(|(id, _)| *id == self.0).map(|at| children.swap_remove(at).1)
        };
        if let Some(mut child) = taken {
            stop(&mut child);
        }
    }
}

impl Drop for Launched {
    fn drop(&mut self) {
        self.kill();
    }
}

/// Gives the child of `command` the descriptors `fds` as 3, 4, ... in order. They stay open in this process until
/// `command` is dropped.
#[allow(unsafe_code)]
pub fn pass_fds(command: &mut Command, fds: Vec<OwnedFd>) {
    let mut moved = vec![-1; fds.len()];
    let first = 3 + fds.len() as i32;
    // SAFETY: the hook runs in the forked child before exec and calls only fcntl and dup2, which are async-signal-safe,
    // on descriptors `fds` keeps open. Each is first copied above every target, so no target overwrites a source.
    unsafe {
        command.pre_exec(move || {
            for (fd, copy) in fds.iter().zip(moved.iter_mut()) {
                *copy = libc::fcntl(fd.as_raw_fd(), libc::F_DUPFD_CLOEXEC, first);
                if *copy < 0 {
                    return Err(io::Error::last_os_error());
                }
            }
            for (target, copy) in (3..).zip(moved.iter()) {
                if libc::dup2(*copy, target) < 0 {
                    return Err(io::Error::last_os_error());
                }
            }
            Ok(())
        });
    }
}

/// Asks for socket buffers of `bytes` each way, so a frame crosses in a few large writes instead of thousands of
/// small ones (macOS starts Unix sockets at 8 KiB). The kernel may cap the size; a refusal keeps the default.
#[allow(unsafe_code)]
pub fn widen(socket: &UnixStream, bytes: usize) {
    let size = libc::c_int::try_from(bytes).unwrap_or(libc::c_int::MAX);
    for option in [libc::SO_SNDBUF, libc::SO_RCVBUF] {
        // SAFETY: the descriptor is an open socket, and the value points to a c_int of the length passed.
        unsafe {
            libc::setsockopt(
                socket.as_raw_fd(),
                libc::SOL_SOCKET,
                option,
                std::ptr::from_ref(&size).cast(),
                size_of::<libc::c_int>() as libc::socklen_t,
            );
        }
    }
}

fn start() -> Option<Sender<Request>> {
    let (requests, received) = mpsc::channel::<Request>();
    std::thread::Builder::new()
        .name("craft-plugin-spawner".into())
        .spawn(move || {
            for (mut command, reply) in received {
                let child = command.spawn();
                drop(command);
                if let Err(mpsc::SendError(Ok(mut late))) = reply.send(child) {
                    stop(&mut late);
                }
            }
        })
        .ok()?;
    reap_at_exit();
    Some(requests)
}

fn children() -> MutexGuard<'static, Vec<(u64, Child)>> {
    CHILDREN.lock().unwrap_or_else(PoisonError::into_inner)
}

fn stop(child: &mut Child) {
    let _ = child.kill();
    let _ = child.wait();
}

extern "C" fn reap() {
    let running = std::mem::take(&mut *children());
    for (_, mut child) in running {
        stop(&mut child);
    }
}

#[allow(unsafe_code)]
fn reap_at_exit() {
    // SAFETY: atexit only stores the pointer to `reap`, a function with the C signature it expects that takes no arguments.
    unsafe {
        libc::atexit(reap);
    }
}
