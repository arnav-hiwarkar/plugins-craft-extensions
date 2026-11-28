#![allow(unsafe_code)]

use std::io::{self, Read};
use std::os::fd::FromRawFd;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::Duration;

use craft_plugin::{ABI, Pixel};
use libloading::Library;

use crate::abi::{self, Alloc, Free};
use crate::shared::{self, Shared};
use crate::wire::{self, Kind};

type Host = unsafe extern "C" fn(usize, *const u8, usize, *const u8, usize, *mut [usize; 4]);
type Call = unsafe extern "C" fn(usize, *const u8, usize, *mut u8, usize, *mut [usize; 2]);

struct Guest {
    call: Call,
    concurrent: bool,
    alloc: Alloc,
    free: Free,
    _library: Library,
}

impl Guest {
    fn load(path: &Path) -> Result<Self, String> {
        let failed = |e: libloading::Error| format!("{}: {e}", path.display());
        // SAFETY: the OS sandbox is in place before loading the library, and the ABI exports use the SDK signatures.
        unsafe {
            let library = Library::new(path).map_err(failed)?;
            let abi = *library.get::<unsafe extern "C" fn() -> u32>(b"craft_plugin_abi\0").map_err(failed)?;
            let found = abi();
            if found != ABI {
                return Err(format!("plugin speaks ABI {found}, this app speaks ABI {ABI}"));
            }
            let init = *library.get::<unsafe extern "C" fn(Host)>(b"craft_plugin_init\0").map_err(failed)?;
            let call = *library.get::<Call>(b"craft_plugin_call\0").map_err(failed)?;
            let alloc = *library.get::<Alloc>(b"craft_plugin_alloc\0").map_err(failed)?;
            let free = *library.get::<Free>(b"craft_plugin_free\0").map_err(failed)?;
            let concurrent = library.get::<unsafe extern "C" fn() -> u32>(b"craft_plugin_concurrent\0").is_ok_and(|declared| declared() == 1);
            init(abi::host_call);
            Ok(Self { call, concurrent, alloc, free, _library: library })
        }
    }

    fn serve(&self, socket: &mut UnixStream) -> io::Result<()> {
        const PIXEL: usize = size_of::<Pixel>();
        let mut shared: Option<Shared> = None;
        loop {
            let mut head = [0; wire::HEADER];
            if let Some(fd) = shared::read_with_fd(socket, &mut head)? {
                drop(shared.take());
                shared = Some(Shared::map(fd)?);
            }
            let header = wire::parse_header(head)?;
            match header.kind {
                Kind::Release if header.json == 0 && header.bulk == 0 => {
                    shared = None;
                    continue;
                }
                Kind::Call => {}
                _ => return Err(wire::invalid("expected a call")),
            }
            let staging = wire::read_staging(&mut *socket, header.bulk)?;
            if ![staging.sent, staging.blank, staging.returned.start, staging.returned.end].iter().all(|bytes| bytes.is_multiple_of(PIXEL)) {
                return Err(wire::invalid("expected a call with whole pixels"));
            }
            let request = wire::read_bytes(&mut *socket, header.json)?;
            let mut owned = Vec::new();
            let pixels: &mut [Pixel] = if staging.shared {
                let region = shared.as_mut().filter(|region| staging.total() <= region.len());
                let region = region.ok_or_else(|| wire::invalid("the call does not fit the lane's shared memory"))?;
                let pixels: &mut [Pixel] = bytemuck::cast_slice_mut(&mut region.bytes()[..staging.total()]);
                pixels[staging.sent / PIXEL..].fill([0.0; 4]);
                pixels
            } else {
                owned.try_reserve_exact(staging.total() / PIXEL).map_err(io::Error::other)?;
                owned.resize(staging.total() / PIXEL, [0.0; 4]);
                socket.read_exact(bytemuck::cast_slice_mut(&mut owned[..staging.sent / PIXEL]))?;
                &mut owned
            };
            let mut failure = None;
            let mut respond = |request: &[u8], bulk: &[u8]| match host_call(socket, request, bulk) {
                Ok(reply) => reply,
                Err(error) => {
                    failure = Some(error);
                    (Vec::new(), Vec::new())
                }
            };
            let reply = abi::invoke(&request, pixels, &mut respond, (self.alloc, self.free), |ctx, req, json, pixels, len, out| {
                // SAFETY: invoke keeps the context, slices and out pointer valid and aligned until the call returns.
                unsafe { (self.call)(ctx, req, json, pixels, len, out) }
            });
            if let Some(error) = failure {
                return Err(error);
            }
            let returned: &[u8] =
                if staging.shared { &[] } else { bytemuck::cast_slice(&pixels[staging.returned.start / PIXEL..staging.returned.end / PIXEL]) };
            wire::write_message(&mut *socket, Kind::Reply, &reply, &[returned])?;
        }
    }

    /// Serves every lane at once for a library that declares it may be entered concurrently, and only the first
    /// lane otherwise, so a library built without the declaration is called one call at a time.
    fn serve_lanes(&self, mut lanes: Vec<UnixStream>) -> io::Result<()> {
        if !self.concurrent {
            lanes.truncate(1);
        }
        std::thread::scope(|scope| {
            let mut lanes = lanes.into_iter();
            let mut first = lanes.next().ok_or_else(|| wire::invalid("the helper has no lanes"))?;
            for mut lane in lanes {
                scope.spawn(move || self.serve(&mut lane));
            }
            self.serve(&mut first)
        })
    }
}

fn host_call(socket: &mut UnixStream, request: &[u8], bulk: &[u8]) -> io::Result<(Vec<u8>, Vec<u8>)> {
    wire::write_message(&mut *socket, Kind::HostCall, request, &[bulk])?;
    let header = wire::read_header(&mut *socket)?;
    if header.kind != Kind::HostReply {
        return Err(wire::invalid("expected a host reply"));
    }
    Ok((wire::read_bytes(&mut *socket, header.json)?, wire::read_bytes(socket, header.bulk)?))
}

/// The most call lanes one helper serves at once.
const MAX_LANES: i32 = 64;

const PARENT_POLL: Duration = Duration::from_millis(250);

fn parent_alive(parent: i32) -> bool {
    // SAFETY: getppid takes no arguments and cannot fail.
    unsafe { libc::getppid() == parent }
}

/// Has the kernel kill the helper when the thread that started it ends. The host starts every helper from one
/// spawner thread that lives as long as the app, so this is the app's death, enforced by the OS.
#[cfg(target_os = "linux")]
fn die_with_parent() -> Result<(), String> {
    // SAFETY: PR_SET_PDEATHSIG takes a signal number by value and no pointers.
    match unsafe { libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) } {
        0 => Ok(()),
        _ => Err(format!("asking to die with the app: {}", io::Error::last_os_error())),
    }
}

#[cfg(not(target_os = "linux"))]
fn die_with_parent() -> Result<(), String> {
    Ok(())
}

/// Exits the helper as soon as the app process that launched it is gone, even while plugin code is running.
/// It watches the parent process, not the launching thread, so a helper outlives the task thread that started it.
/// The watcher starts after the sandbox, so it runs under the same restrictions.
fn exit_with_parent(parent: i32) -> Result<(), String> {
    if !parent_alive(parent) {
        return Err("the helper's parent has exited".into());
    }
    std::thread::Builder::new()
        .name("craft-plugin-parent".into())
        .spawn(move || {
            while parent_alive(parent) {
                std::thread::sleep(PARENT_POLL);
            }
            // SAFETY: _exit ends the process at once without running the plugin's exit handlers.
            unsafe { libc::_exit(1) }
        })
        .map(drop)
        .map_err(|error| format!("watching the helper's parent: {error}"))
}

pub(crate) fn run() -> io::Result<()> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let [launch, entry, bundle, data, parent, lanes] = args.as_slice() else {
        return Err(wire::invalid("expected helper launch arguments"));
    };
    if launch != "--craft-plugin-helper" {
        return Err(wire::invalid("expected a helper launch"));
    }
    let parent = parent.to_str().and_then(|value| value.parse().ok()).ok_or_else(|| wire::invalid("invalid parent pid"))?;
    let lanes: i32 = lanes
        .to_str()
        .and_then(|value| value.parse().ok())
        .filter(|lanes| (1..=MAX_LANES).contains(lanes))
        .ok_or_else(|| wire::invalid("invalid lane count"))?;
    // SAFETY: the launcher passed its exclusive end of the first lane's Unix socket as descriptor zero.
    let mut socket = unsafe { UnixStream::from_raw_fd(0) };
    // SAFETY: the launcher passed its exclusive ends of the other lanes' Unix sockets as descriptors 3, 4, ...
    let more: Vec<UnixStream> = (3..lanes + 2).map(|fd| unsafe { UnixStream::from_raw_fd(fd) }).collect();
    let bundle = PathBuf::from(bundle);
    let data = PathBuf::from(data);
    let loaded = die_with_parent()
        .and_then(|()| crate::sandbox::apply(&bundle, &data, lanes + 2))
        .and_then(|warning| exit_with_parent(parent).map(|()| warning))
        .and_then(|warning| Guest::load(Path::new(entry)).map(|guest| (guest, warning)));
    match loaded {
        Ok((guest, warning)) => {
            wire::write_message(&mut socket, Kind::Ready, &serde_json::to_vec(&(warning, guest.concurrent))?, &[])?;
            guest.serve_lanes(std::iter::once(socket).chain(more).collect())
        }
        Err(message) => {
            let reply = serde_json::to_vec(&message)?;
            wire::write_message(&mut socket, Kind::LoadError, &reply, &[])
        }
    }
}
