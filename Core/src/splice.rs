//! Linux SOCKS direct-TCP relay. Encrypted outbounds keep their userspace codecs.
use crate::state::FlowStats;
use std::{
    io,
    os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd},
};
use tokio::{io::Interest, net::TcpStream};

struct Pipe {
    read: OwnedFd,
    write: OwnedFd,
}

impl Pipe {
    fn new() -> io::Result<Self> {
        let mut descriptors = [-1; 2];
        // SAFETY: pipe2 initializes both descriptors on success; each is owned once below.
        if unsafe { libc::pipe2(descriptors.as_mut_ptr(), libc::O_CLOEXEC | libc::O_NONBLOCK) } != 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(Self {
            read: unsafe { OwnedFd::from_raw_fd(descriptors[0]) },
            write: unsafe { OwnedFd::from_raw_fd(descriptors[1]) },
        })
    }
}

pub struct Relay {
    up: Pipe,
    down: Pipe,
}

impl Relay {
    pub fn new() -> io::Result<Self> {
        Ok(Self {
            up: Pipe::new()?,
            down: Pipe::new()?,
        })
    }

    pub async fn run(
        &self,
        client: &TcpStream,
        remote: &TcpStream,
        stats: &FlowStats,
    ) -> io::Result<()> {
        tokio::try_join!(
            pump(client, remote, &self.up, |bytes| stats.upload(bytes)),
            pump(remote, client, &self.down, |bytes| stats.download(bytes)),
        )?;
        Ok(())
    }
}

async fn pump(
    source: &TcpStream,
    destination: &TcpStream,
    pipe: &Pipe,
    record: impl Fn(usize),
) -> io::Result<()> {
    loop {
        // Drain the pipe completely before polling the source again, so EAGAIN
        // can only mean that the relevant socket readiness needs to be cleared.
        let mut buffered = loop {
            source.readable().await?;
            match source.try_io(Interest::READABLE, || {
                splice(source.as_raw_fd(), pipe.write.as_raw_fd(), 64 * 1024)
            }) {
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => continue,
                result => break result?,
            }
        };
        if buffered == 0 {
            // SAFETY: the borrowed TcpStream keeps the fd alive. SHUT_WR preserves
            // the other direction until its independent pump also reaches EOF.
            if unsafe { libc::shutdown(destination.as_raw_fd(), libc::SHUT_WR) } != 0 {
                return Err(io::Error::last_os_error());
            }
            return Ok(());
        }
        while buffered != 0 {
            destination.writable().await?;
            match destination.try_io(Interest::WRITABLE, || {
                splice(pipe.read.as_raw_fd(), destination.as_raw_fd(), buffered)
            }) {
                Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
                Ok(count) => {
                    buffered -= count;
                    record(count);
                }
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => continue,
                Err(error) => return Err(error),
            }
        }
        // Splice can remain ready throughout a loopback transfer. Cooperate with
        // the executor so bulk transfers cannot starve control and other streams.
        tokio::task::consume_budget().await;
    }
}

fn splice(source: RawFd, destination: RawFd, count: usize) -> io::Result<usize> {
    loop {
        // SAFETY: both fds remain owned by this relay's callers; one end is always
        // a pipe. Null offsets are required for sockets and pipes.
        let result = unsafe {
            libc::splice(
                source,
                std::ptr::null_mut(),
                destination,
                std::ptr::null_mut(),
                count,
                libc::SPLICE_F_MOVE | libc::SPLICE_F_NONBLOCK,
            )
        };
        if result >= 0 {
            return Ok(result as usize);
        }
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::Interrupted {
            return Err(error);
        }
    }
}
