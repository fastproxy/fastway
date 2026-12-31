use std::{
    env,
    io::{self, IoSlice, IoSliceMut},
    net::Ipv4Addr,
    os::{
        fd::{AsRawFd, FromRawFd, OwnedFd, RawFd},
        unix::net::UnixDatagram as StdDatagram,
    },
};

use anyhow::{Result, ensure};
use nix::{
    fcntl::{FcntlArg, FdFlag, fcntl},
    sys::socket::{
        ControlMessage, ControlMessageOwned, MsgFlags, SockType, getsockopt, recv, recvmsg,
        sendmsg, sockopt,
    },
};
use tokio::{
    io::Interest,
    net::{UnixDatagram, UnixStream},
};

use super::Link;

fn unicast(address: &Ipv4Addr) -> bool {
    !(address.is_unspecified()
        || address.is_multicast()
        || address.is_broadcast()
        || address.is_loopback())
}

pub(crate) fn bridge() -> Result<()> {
    let control: RawFd = env::var("FASTWAY_BRIDGE_FD")?.parse()?;
    let vpn: RawFd = env::var("VPNFD")?.parse()?;
    ensure!(control > 2 && vpn > 2 && vpn != control);
    let address = env::var("INTERNAL_IP4_ADDRESS")
        .unwrap_or_default()
        .parse()
        .unwrap_or(Ipv4Addr::UNSPECIFIED);
    let mtu = env::var("INTERNAL_IP4_MTU")
        .unwrap_or_default()
        .parse()
        .unwrap_or(0);
    let dns = env::var("INTERNAL_IP4_DNS")
        .unwrap_or_default()
        .split_ascii_whitespace()
        .filter_map(|s| s.parse().ok())
        .find(unicast)
        .unwrap_or(Ipv4Addr::UNSPECIFIED);

    send_link(control, vpn, address, mtu, dns)?;
    // OpenConnect sends SIGHUP to its script group at disconnect. EOF also
    // releases the script if the core or the VPN child exits unexpectedly.
    recv(control, &mut [0], MsgFlags::empty())?;
    Ok(())
}

fn send_link(control: RawFd, vpn: RawFd, address: Ipv4Addr, mtu: u16, dns: Ipv4Addr) -> Result<()> {
    let (address, mtu, dns) = (address.octets(), mtu.to_be_bytes(), dns.octets());
    let data = [
        IoSlice::new(&address),
        IoSlice::new(&mtu),
        IoSlice::new(&dns),
    ];
    ensure!(
        sendmsg::<()>(
            control,
            &data,
            &[ControlMessage::ScmRights(&[vpn])],
            MsgFlags::empty(),
            None,
        )? == 10
    );
    Ok(())
}

fn read_link(control: RawFd) -> io::Result<Link> {
    let mut data = [0; 10];
    let mut iov = [IoSliceMut::new(&mut data)];
    let mut space = nix::cmsg_space!([RawFd; 1]);
    let message = recvmsg::<()>(control, &mut iov, Some(&mut space), MsgFlags::empty())?;
    let mut socket = None;
    for cmsg in message.cmsgs()? {
        if let ControlMessageOwned::ScmRights(fds) = cmsg {
            for fd in fds {
                // The kernel allocated a fresh descriptor in this process.
                socket = Some(unsafe { OwnedFd::from_raw_fd(fd) });
            }
        }
    }
    let fd = socket.ok_or(io::ErrorKind::InvalidData)?;
    if message.bytes != 10 || getsockopt(&fd, sockopt::SockType)? != SockType::Datagram {
        return Err(io::ErrorKind::InvalidData.into());
    }
    fcntl(&fd, FcntlArg::F_SETFD(FdFlag::FD_CLOEXEC))?;
    let socket = StdDatagram::from(fd);
    socket.peer_addr()?;
    socket.set_nonblocking(true)?;
    let [a, b, c, d, hi, lo, e, f, g, h] = data;
    let address = Ipv4Addr::new(a, b, c, d);
    let mtu = u16::from_be_bytes([hi, lo]);
    let dns = Ipv4Addr::new(e, f, g, h);
    if !unicast(&address)
        || !(1280..=9000).contains(&mtu)
        || (!dns.is_unspecified() && !unicast(&dns))
    {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(Link {
        address,
        mtu,
        dns: (!dns.is_unspecified()).then_some(dns),
        socket: UnixDatagram::from_std(socket)?,
    })
}

pub(super) async fn receive(control: &UnixStream) -> io::Result<Link> {
    control
        .async_io(Interest::READABLE, || read_link(control.as_raw_fd()))
        .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn packet_socket_survives_descriptor_handoff() {
        let (core, helper) = UnixStream::pair().unwrap();
        let (gateway, vpn) = StdDatagram::pair().unwrap();
        let address = Ipv4Addr::new(10, 1, 2, 3);
        let dns = Ipv4Addr::new(10, 0, 0, 53);
        send_link(helper.as_raw_fd(), vpn.as_raw_fd(), address, 1370, dns).unwrap();
        let link = receive(&core).await.unwrap();
        drop(vpn);
        assert_eq!(
            (link.address, link.mtu, link.dns),
            (address, 1370, Some(dns))
        );
        let mut packet = [0; 8];
        gateway.set_nonblocking(true).unwrap();
        link.socket.send(b"out").await.unwrap();
        assert_eq!(gateway.recv(&mut packet).unwrap(), 3);
        assert_eq!(&packet[..3], b"out");
        gateway.send(b"in").unwrap();
        assert_eq!(link.socket.recv(&mut packet).await.unwrap(), 2);
        assert_eq!(&packet[..2], b"in");
    }

    #[tokio::test]
    async fn invalid_mtu_or_wrong_descriptor_fails_closed() {
        let (core, helper) = UnixStream::pair().unwrap();
        let (_gateway, vpn) = StdDatagram::pair().unwrap();
        for (fd, mtu) in [(vpn.as_raw_fd(), 1000), (helper.as_raw_fd(), 1400)] {
            send_link(
                helper.as_raw_fd(),
                fd,
                Ipv4Addr::new(10, 0, 0, 2),
                mtu,
                Ipv4Addr::UNSPECIFIED,
            )
            .unwrap();
            assert!(
                matches!(receive(&core).await, Err(e) if e.kind() == io::ErrorKind::InvalidData)
            );
        }
    }
}
