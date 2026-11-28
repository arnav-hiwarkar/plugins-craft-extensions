#![allow(unsafe_code)]

use std::io::{self, Read};
use std::os::fd::{AsRawFd, BorrowedFd, FromRawFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicUsize, Ordering};

static LIVE: AtomicUsize = AtomicUsize::new(0);

/// Memory mapped by the app and by one helper lane, holding one call's pixels. Its size is fixed when it is made
/// and the kernel refuses any later change (Linux seals, macOS sizes a shared memory object only once), so neither
/// process can shrink the memory under the other's mapping. The two sides take turns: the app before sending a
/// call and after its reply, the helper in between.
pub struct Shared {
    at: NonNull<u8>,
    len: usize,
    fd: OwnedFd,
}

// SAFETY: the mapping is owned by this value and every access goes through it.
unsafe impl Send for Shared {}

impl Shared {
    /// New zeroed memory of `len` bytes whose size can never change. Pages are reserved lazily.
    pub fn create(len: usize) -> io::Result<Self> {
        if len == 0 {
            return Err(io::Error::other("empty shared memory"));
        }
        let size = libc::off_t::try_from(len).map_err(io::Error::other)?;
        let fd = anonymous()?;
        // SAFETY: the descriptor is a fresh shared memory object owned by `fd`.
        if unsafe { libc::ftruncate(fd.as_raw_fd(), size) } != 0 {
            return Err(io::Error::last_os_error());
        }
        fix_size(&fd)?;
        Self::map(fd)
    }

    /// Maps the whole of the shared memory object `fd`, made by [`Shared::create`] in the other process. On Linux
    /// memory without the size seals is refused; a macOS shared memory object is sized once by construction.
    pub fn map(fd: OwnedFd) -> io::Result<Self> {
        check_fixed(&fd)?;
        // SAFETY: fstat writes one stat structure for an open descriptor.
        let len = unsafe {
            let mut stat = std::mem::zeroed::<libc::stat>();
            if libc::fstat(fd.as_raw_fd(), &mut stat) != 0 {
                return Err(io::Error::last_os_error());
            }
            usize::try_from(stat.st_size).map_err(io::Error::other)?
        };
        if len == 0 {
            return Err(io::Error::other("empty shared memory"));
        }
        // SAFETY: a new read-write shared mapping of an open descriptor; the kernel picks the address.
        let at = unsafe { libc::mmap(std::ptr::null_mut(), len, libc::PROT_READ | libc::PROT_WRITE, libc::MAP_SHARED, fd.as_raw_fd(), 0) };
        if at == libc::MAP_FAILED {
            return Err(io::Error::last_os_error());
        }
        let at = NonNull::new(at.cast()).ok_or_else(|| io::Error::other("shared memory mapped at null"))?;
        LIVE.fetch_add(1, Ordering::Relaxed);
        Ok(Self { at, len, fd })
    }

    /// Shared memory mappings this process holds now.
    pub fn live() -> usize {
        LIVE.load(Ordering::Relaxed)
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// The descriptor to hand to the other process.
    pub fn fd(&self) -> BorrowedFd<'_> {
        use std::os::fd::AsFd;
        self.fd.as_fd()
    }

    /// Copies `bytes` in at byte `at`.
    pub fn write(&mut self, at: usize, bytes: &[u8]) -> io::Result<()> {
        self.span(at, bytes.len())?;
        // SAFETY: the span lies inside the mapping, which lives as long as `self`; the other process does not touch
        // the memory while the app stages a call, and a misbehaving one can only change bytes, never the extent.
        unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), self.at.as_ptr().add(at), bytes.len()) };
        Ok(())
    }

    /// Copies the bytes at byte `at` out into `into`.
    pub fn read(&self, at: usize, into: &mut [u8]) -> io::Result<()> {
        self.span(at, into.len())?;
        // SAFETY: as in `write`; the copy goes to app-owned memory, so later changes by the other process cannot
        // reach it.
        unsafe { std::ptr::copy_nonoverlapping(self.at.as_ptr().add(at), into.as_mut_ptr(), into.len()) };
        Ok(())
    }

    /// The whole memory, for the helper to hand to the plugin while the app waits for the reply.
    pub fn bytes(&mut self) -> &mut [u8] {
        // SAFETY: the mapping is `len` bytes, page aligned, and lives as long as `self`; the app does not touch it
        // between sending a call and reading its reply.
        unsafe { std::slice::from_raw_parts_mut(self.at.as_ptr(), self.len) }
    }

    fn span(&self, at: usize, len: usize) -> io::Result<()> {
        match at.checked_add(len) {
            Some(end) if end <= self.len => Ok(()),
            _ => Err(io::Error::other("outside the shared memory")),
        }
    }
}

impl Drop for Shared {
    fn drop(&mut self) {
        // SAFETY: this unmaps exactly the mapping made in `map`, which no slice outlives.
        unsafe { libc::munmap(self.at.as_ptr().cast(), self.len) };
        LIVE.fetch_sub(1, Ordering::Relaxed);
    }
}

/// Sends `bytes` with `fd` attached to the first of them.
pub fn send_with_fd(socket: &UnixStream, bytes: &[u8], fd: BorrowedFd<'_>) -> io::Result<usize> {
    let mut control = [0u8; 64];
    let mut part = libc::iovec { iov_base: bytes.as_ptr().cast_mut().cast(), iov_len: bytes.len() };
    // SAFETY: the header points at one iovec over `bytes` and at a control buffer larger than one descriptor's
    // CMSG_SPACE, both of which outlive the call; the macros only compute offsets inside that buffer.
    let sent = unsafe {
        let space = libc::CMSG_SPACE(size_of::<libc::c_int>() as u32) as usize;
        let mut message = std::mem::zeroed::<libc::msghdr>();
        message.msg_iov = &mut part;
        message.msg_iovlen = 1;
        message.msg_control = control.as_mut_ptr().cast();
        message.msg_controllen = space as _;
        let header = libc::CMSG_FIRSTHDR(&message);
        (*header).cmsg_level = libc::SOL_SOCKET;
        (*header).cmsg_type = libc::SCM_RIGHTS;
        (*header).cmsg_len = libc::CMSG_LEN(size_of::<libc::c_int>() as u32) as _;
        libc::CMSG_DATA(header).cast::<libc::c_int>().write_unaligned(fd.as_raw_fd());
        libc::sendmsg(socket.as_raw_fd(), &message, 0)
    };
    usize::try_from(sent).map_err(|_| io::Error::last_os_error())
}

/// Fills `bytes` from `socket` and returns the descriptor attached to them, if any. A message carrying more than
/// one descriptor, or one whose descriptors were cut off, is refused.
pub fn read_with_fd(socket: &mut UnixStream, bytes: &mut [u8]) -> io::Result<Option<OwnedFd>> {
    let mut control = [0u8; 64];
    let mut part = libc::iovec { iov_base: bytes.as_mut_ptr().cast(), iov_len: bytes.len() };
    let mut fds = Vec::new();
    // SAFETY: the header points at one iovec over `bytes` and at `control`, both of which outlive the call; the
    // macros walk only the control messages the kernel wrote, and each SCM_RIGHTS descriptor is new to this process.
    let (got, truncated) = unsafe {
        let mut message = std::mem::zeroed::<libc::msghdr>();
        message.msg_iov = &mut part;
        message.msg_iovlen = 1;
        message.msg_control = control.as_mut_ptr().cast();
        message.msg_controllen = control.len() as _;
        let got = libc::recvmsg(socket.as_raw_fd(), &mut message, CLOEXEC);
        let got = usize::try_from(got).map_err(|_| io::Error::last_os_error())?;
        let mut header = libc::CMSG_FIRSTHDR(&message);
        while !header.is_null() {
            if (*header).cmsg_level == libc::SOL_SOCKET && (*header).cmsg_type == libc::SCM_RIGHTS {
                let data = libc::CMSG_DATA(header);
                let count = ((*header).cmsg_len as usize - (data as usize - header as usize)) / size_of::<libc::c_int>();
                for at in 0..count {
                    fds.push(OwnedFd::from_raw_fd(data.cast::<libc::c_int>().add(at).read_unaligned()));
                }
            }
            header = libc::CMSG_NXTHDR(&message, header);
        }
        (got, message.msg_flags & libc::MSG_CTRUNC != 0)
    };
    if got == 0 {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    if truncated || fds.len() > 1 {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "unexpected descriptors on a helper socket"));
    }
    let fd = fds.pop();
    if let Some(fd) = &fd {
        close_on_exec(fd)?;
    }
    socket.read_exact(&mut bytes[got..])?;
    Ok(fd)
}

/// Waits up to `timeout` for `socket` to have something to read (or to be closed). False when the time ran out.
pub fn readable(socket: &UnixStream, timeout: std::time::Duration) -> io::Result<bool> {
    let mut wanted = libc::pollfd { fd: socket.as_raw_fd(), events: libc::POLLIN, revents: 0 };
    let millis = libc::c_int::try_from(timeout.as_millis()).unwrap_or(libc::c_int::MAX);
    // SAFETY: poll reads and writes the one pollfd passed, which outlives the call.
    match unsafe { libc::poll(&mut wanted, 1, millis) } {
        ready if ready < 0 => match io::Error::last_os_error() {
            error if error.kind() == io::ErrorKind::Interrupted => Ok(false),
            error => Err(error),
        },
        ready => Ok(ready > 0),
    }
}

#[cfg(target_os = "linux")]
const CLOEXEC: libc::c_int = libc::MSG_CMSG_CLOEXEC;
#[cfg(not(target_os = "linux"))]
const CLOEXEC: libc::c_int = 0;

fn close_on_exec(fd: &OwnedFd) -> io::Result<()> {
    // SAFETY: fcntl on an owned descriptor with a flag argument.
    if unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(target_os = "linux")]
const SEALS: libc::c_int = libc::F_SEAL_SHRINK | libc::F_SEAL_GROW | libc::F_SEAL_SEAL;

#[cfg(target_os = "linux")]
fn anonymous() -> io::Result<OwnedFd> {
    // SAFETY: the name is a valid C string and the flags ask for a sealable close-on-exec descriptor.
    let fd = unsafe { libc::memfd_create(c"craft-plugin-pixels".as_ptr(), libc::MFD_CLOEXEC | libc::MFD_ALLOW_SEALING) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: memfd_create returned a new descriptor that nothing else owns.
    Ok(unsafe { OwnedFd::from_raw_fd(fd) })
}

#[cfg(target_os = "linux")]
fn fix_size(fd: &OwnedFd) -> io::Result<()> {
    // SAFETY: fcntl on an owned memfd with a seal mask argument.
    if unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_ADD_SEALS, SEALS) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn check_fixed(fd: &OwnedFd) -> io::Result<()> {
    // SAFETY: fcntl on an owned descriptor with no argument.
    let seals = unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_GET_SEALS) };
    if seals < 0 || seals & SEALS != SEALS {
        return Err(io::Error::other("shared memory whose size can change"));
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn anonymous() -> io::Result<OwnedFd> {
    use std::sync::atomic::AtomicU64;
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let name = format!("/craft-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed));
    let name = std::ffi::CString::new(name).map_err(io::Error::other)?;
    // SAFETY: the name is a valid C string; O_EXCL makes this a new object only this process can name.
    let fd = unsafe { libc::shm_open(name.as_ptr(), libc::O_RDWR | libc::O_CREAT | libc::O_EXCL, 0o600 as libc::c_uint) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: shm_open returned a new descriptor that nothing else owns.
    let fd = unsafe { OwnedFd::from_raw_fd(fd) };
    // SAFETY: the name is a valid C string; unlinking leaves the object alive while descriptors and mappings exist.
    unsafe { libc::shm_unlink(name.as_ptr()) };
    close_on_exec(&fd)?;
    Ok(fd)
}

#[cfg(target_os = "macos")]
fn fix_size(_: &OwnedFd) -> io::Result<()> {
    Ok(())
}

#[cfg(target_os = "macos")]
fn check_fixed(_: &OwnedFd) -> io::Result<()> {
    Ok(())
}
