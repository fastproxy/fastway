use super::Source;
use std::{
    ffi::OsString,
    net::{IpAddr, SocketAddr},
    os::unix::ffi::OsStringExt,
    path::PathBuf,
    sync::atomic::{AtomicI32, Ordering},
    time::{Duration, Instant},
};

#[repr(C)]
#[derive(Default)]
struct Pair {
    generation: u64,
    local: [u8; 16],
    remote: [u8; 16],
    local_port: u16,
    remote_port: u16,
}

unsafe extern "C" {
    fn fastway_user_pids(pids: *mut i32, count: i32) -> i32;
    fn fastway_socket_fds(pid: i32, fds: *mut i32, count: i32) -> i32;
    fn fastway_endpoints(pid: i32, fd: i32, udp: bool, ipv4: bool, pair: *mut Pair) -> bool;
}

impl Source {
    fn generation(&self, pid: i32, fd: i32, udp: bool) -> Option<u64> {
        let v4 = self.local.ip().to_canonical().is_ipv4();
        let mut pair = Pair::default();
        if !unsafe { fastway_endpoints(pid, fd, udp, v4, &mut pair) } {
            return None;
        }
        let address = |ip: [u8; 16], port| {
            let addr = if v4 {
                IpAddr::from(<[u8; 4]>::try_from(&ip[12..]).unwrap())
            } else {
                IpAddr::from(ip)
            };
            SocketAddr::new(addr, port)
        };
        self.matches(
            address(pair.local, pair.local_port),
            address(pair.remote, pair.remote_port),
            udp,
        )
        .then_some(pair.generation)
    }
}

pub(super) fn resolve(source: Source, udp: bool) -> Option<PathBuf> {
    static RECENT: AtomicI32 = AtomicI32::new(0);
    let until = Instant::now() + Duration::from_millis(250);
    let mut pids = vec![0; 4096];
    let n = unsafe { fastway_user_pids(pids.as_mut_ptr(), pids.len() as i32) };
    if n <= 0 || n as usize >= pids.len() {
        return None;
    }
    pids.truncate(n as usize);
    let recent = RECENT.load(Ordering::Relaxed);
    if let Some(pos) = pids.iter().position(|p| *p == recent) {
        pids.swap(0, pos);
    }
    let mut fds = vec![0; 8192];
    let mut owner = None;
    'processes: for pid in pids.into_iter().filter(|&p| p > 1) {
        if Instant::now() >= until {
            return None;
        }
        let count = unsafe { fastway_socket_fds(pid, fds.as_mut_ptr(), fds.len() as i32) };
        for &fd in fds.get(..usize::try_from(count).ok()?)? {
            if let Some(generation) = source.generation(pid, fd, udp) {
                if owner.replace((pid, fd, generation)).is_some() {
                    return None;
                }
                // An established TCP tuple is unique. UDP wildcard and shared
                // bindings need the full scan before a match is unambiguous.
                if !udp {
                    break 'processes;
                }
            }
        }
    }
    let (pid, fd, generation) = owner?;
    let mut path = [0; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    let size = unsafe { libc::proc_pidpath(pid, path.as_mut_ptr().cast(), path.len() as u32) };
    if size <= 0 || source.generation(pid, fd, udp)? != generation {
        return None;
    }
    RECENT.store(pid, Ordering::Relaxed);
    Some(PathBuf::from(OsString::from_vec(
        path[..size as usize].to_vec(),
    )))
}
