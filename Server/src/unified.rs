use std::{
    collections::VecDeque,
    env,
    ffi::OsStr,
    io::{self, Read},
    net::SocketAddrV4,
    os::{
        fd::AsFd,
        linux::net::SocketAddrExt,
        unix::{
            ffi::OsStrExt,
            net::{SocketAddr, UnixDatagram, UnixStream},
        },
    },
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail, ensure};
use nix::{
    errno::Errno,
    poll::{PollFd, PollFlags, poll},
    sys::{
        prctl,
        signal::{SigSet, Signal, kill},
        signalfd::{SfdFlags, SignalFd},
        wait::{WaitPidFlag, WaitStatus, waitpid},
    },
    unistd::{ForkResult, Pid, fork, getpid, getppid},
};
use socket2::{Domain, Socket, Type};

use crate::{Group, Identity};

const STARTUP: Duration = Duration::from_secs(10);

fn reserve(port: u16) -> io::Result<UnixDatagram> {
    let name = format!("fastway-server.port.{port}");
    UnixDatagram::bind_addr(&SocketAddr::from_abstract_name(name)?)
}

fn bind(address: SocketAddrV4, kind: Type, shared: bool) -> io::Result<Socket> {
    let socket = Socket::new(Domain::IPV4, kind, None)?;
    if shared {
        socket.set_reuse_port(true)?;
    }
    if kind == Type::STREAM {
        socket.set_reuse_address(true)?;
    }
    socket.bind(&address.into())?;
    Ok(socket)
}

fn listeners(
    primary: SocketAddrV4,
    multi: SocketAddrV4,
    workers: usize,
) -> io::Result<Vec<(usize, Group)>> {
    let shared = workers > 1;
    if shared {
        // Do not join an existing SO_REUSEPORT group owned by the same user.
        for address in [primary, multi] {
            for kind in [Type::STREAM, Type::DGRAM] {
                bind(address, kind, false)?;
            }
        }
    }
    let tcp = |address| -> io::Result<std::net::TcpListener> {
        let socket = bind(address, Type::STREAM, shared)?;
        socket.listen(1024)?;
        Ok(socket.into())
    };
    let udp = |address| bind(address, Type::DGRAM, shared).map(std::net::UdpSocket::from);
    let mut groups = Vec::with_capacity(3 * workers);
    for index in 0..workers {
        groups.push((index, Group::Primary(tcp(primary)?)));
        groups.push((index, Group::Hy2(udp(primary)?)));
        groups.push((index, Group::Multi(tcp(multi)?, udp(multi)?)));
    }
    Ok(groups)
}

fn notify(name: &OsStr) -> io::Result<()> {
    let address = if let Some(name) = name.as_bytes().strip_prefix(b"@") {
        SocketAddr::from_abstract_name(name)?
    } else {
        SocketAddr::from_pathname(name)?
    };
    let socket = UnixDatagram::unbound()?;
    socket.set_nonblocking(true)?;
    socket.send_to_addr(b"READY=1", &address)?;
    Ok(())
}

struct Child {
    pid: Pid,
    pending: Option<UnixStream>,
    started: Instant,
}

impl Child {
    fn initialized(&mut self) -> Result<()> {
        let Some(channel) = &mut self.pending else {
            return Ok(());
        };
        let mut byte = [0];
        match channel.read(&mut byte) {
            Ok(1) if byte == [1] => self.pending = None,
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                ensure!(self.started.elapsed() < STARTUP, "Worker startup timed out");
            }
            _ => bail!("Worker failed to initialize"),
        }
        Ok(())
    }
}

struct Worker {
    slot: usize,
    ready: UnixStream,
}

fn supervise(children: &mut [Option<Child>], mask: &SigSet) -> Result<Option<Worker>> {
    let signals = SignalFd::with_flags(mask, SfdFlags::SFD_NONBLOCK | SfdFlags::SFD_CLOEXEC)?;
    let mut startup = true;
    let mut restarts = VecDeque::<Instant>::new();
    loop {
        while let Some(event) = signals.read_signal()? {
            if event.ssi_signo != Signal::SIGCHLD as u32 {
                return Ok(None);
            }
        }
        for (slot, state) in children.iter_mut().enumerate() {
            if let Some(child) = state {
                let status = waitpid(child.pid, Some(WaitPidFlag::WNOHANG))?;
                if status == WaitStatus::StillAlive {
                    child.initialized()?;
                    continue;
                }
                let ready = child.pending.is_none();
                *state = None;
                ensure!(!startup && ready, "Worker exited during startup");
                restarts.retain(|time| time.elapsed() < Duration::from_secs(60));
                ensure!(restarts.len() < 8, "Worker restart limit reached");
                restarts.push_back(Instant::now());
                eprintln!("Replacing worker in slot {slot} after {status:?}");
            }
            let (channel, ready) = UnixStream::pair()?;
            channel.set_nonblocking(true)?;
            // SAFETY: only the single-threaded supervisor forks. Tokio and all worker
            // threads start in the child after it has left this loop permanently.
            match unsafe { fork() }? {
                ForkResult::Child => return Ok(Some(Worker { slot, ready })),
                ForkResult::Parent { child } => {
                    *state = Some(Child {
                        pid: child,
                        pending: Some(channel),
                        started: Instant::now(),
                    });
                }
            }
        }

        let mut fds = vec![PollFd::new(signals.as_fd(), PollFlags::POLLIN)];
        for channel in children
            .iter()
            .flatten()
            .filter_map(|child| child.pending.as_ref())
        {
            fds.push(PollFd::new(channel.as_fd(), PollFlags::POLLIN));
        }
        let pending = fds.len() > 1;
        if startup && !pending {
            if let Some(name) = env::var_os("NOTIFY_SOCKET") {
                notify(&name).context("Cannot notify systemd")?;
            }
            startup = false;
        }
        if let Err(error) = poll(&mut fds, pending.then_some(250u16))
            && error != Errno::EINTR
        {
            return Err(error.into());
        }
    }
}

fn stop(children: &[Option<Child>]) {
    for child in children.iter().flatten() {
        let _ = kill(child.pid, Signal::SIGTERM);
    }
    let deadline = Instant::now() + Duration::from_millis(500);
    for child in children.iter().flatten() {
        while let Ok(WaitStatus::StillAlive) = waitpid(child.pid, Some(WaitPidFlag::WNOHANG)) {
            if Instant::now() >= deadline {
                let _ = kill(child.pid, Signal::SIGKILL);
                let _ = waitpid(child.pid, None);
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

pub(super) fn run(
    primary: SocketAddrV4,
    multi_port: u16,
    workers: usize,
    identity: Identity,
) -> Result<()> {
    let parent = getpid();
    let mut mask = SigSet::empty();
    for signal in [Signal::SIGINT, Signal::SIGTERM, Signal::SIGCHLD] {
        mask.add(signal);
    }
    mask.thread_block()?;
    let guards = [
        reserve(primary.port()).context("Primary port already reserved")?,
        reserve(multi_port).context("Multi port already reserved")?,
    ];
    let multi = SocketAddrV4::new(*primary.ip(), multi_port);
    // Keep every slot bound across restarts. A changing SO_REUSEPORT group would
    // redirect established QUIC flows to workers with no state for them.
    let groups = listeners(primary, multi, workers).context("Cannot bind unified listeners")?;
    let mut children: Vec<_> = (0..groups.len()).map(|_| None).collect();
    let worker = match supervise(&mut children, &mask) {
        Ok(Some(worker)) => worker,
        result => {
            stop(&children);
            return result.map(|_| ());
        }
    };
    prctl::set_pdeathsig(Signal::SIGKILL)?;
    ensure!(getppid() == parent, "Supervisor exited");
    drop((guards, children));
    let (index, group) = groups.into_iter().nth(worker.slot).unwrap();
    prctl::set_name(match &group {
        Group::Primary(_) => c"fastway-https",
        Group::Hy2(_) => c"fastway-hy2",
        Group::Multi(..) => c"fastway-multi",
    })?;
    mask.thread_unblock()?;
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .max_blocking_threads(4)
        .build()?
        .block_on(group.serve(identity, Some(worker.ready), index, workers))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn readiness_reaches_abstract_and_filesystem_systemd_sockets() -> io::Result<()> {
        fn expect_ready(socket: UnixDatagram, name: &OsStr) -> io::Result<()> {
            socket.set_read_timeout(Some(Duration::from_secs(1)))?;
            notify(name)?;
            let mut buffer = [0; 64];
            let n = socket.recv(&mut buffer)?;
            assert_eq!(&buffer[..n], b"READY=1");
            Ok(())
        }
        let name = format!("fastway-notify-{}", getpid());
        let socket = UnixDatagram::bind_addr(&SocketAddr::from_abstract_name(&name)?)?;
        expect_ready(socket, OsStr::new(&format!("@{name}")))?;
        let path = env::temp_dir().join(name);
        let result = expect_ready(UnixDatagram::bind(&path)?, path.as_os_str());
        std::fs::remove_file(path)?;
        result
    }

    #[test]
    fn a_second_supervisor_cannot_claim_a_reserved_listener_port() -> io::Result<()> {
        let tcp = std::net::TcpListener::bind("127.0.0.1:0")?;
        let port = tcp.local_addr()?.port();
        let guard = reserve(port)?;
        assert_eq!(reserve(port).unwrap_err().kind(), io::ErrorKind::AddrInUse);
        drop(guard);
        reserve(port)?;
        Ok(())
    }
}
