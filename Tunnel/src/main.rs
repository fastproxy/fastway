//! Per-connection macOS utun host. Kernel routes are tied to the device and
//! supplemental DNS entries to the Dynamic Store session, including on SIGKILL.
mod routes;
mod service;
use std::{
    io,
    net::Ipv4Addr,
    num::NonZeroU16,
    process::{Command, ExitCode},
    time::Duration,
};
use system_configuration::{
    core_foundation::{
        array::CFArray, base::TCFType, dictionary::CFDictionary, number::CFNumber, string::CFString,
    },
    dynamic_store::{SCDynamicStore, SCDynamicStoreBuilder},
};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite};
use tun::AbstractDevice;

#[derive(Debug, PartialEq, Eq)]
#[repr(u8)]
enum TunnelExit {
    GatewayUnavailable = 18,
    RouteInstall = 19,
    RouteRead = 20,
    RouteMissing = 21,
    RouteConflict = 22,
    RegistrationClosed = 23,
    DeviceRead = 24,
    DeviceWrite = 25,
    PacketLoop = 26,
    CoreExited = 27,
    LeaseEnded = 28,
    WorkerSignalled = 29,
    WorkerExited = 30,
}

impl TunnelExit {
    fn packets(result: io::Result<()>) -> Self {
        match result.err().map(|error| error.kind()) {
            Some(io::ErrorKind::UnexpectedEof) => Self::DeviceRead,
            Some(io::ErrorKind::WriteZero) => Self::DeviceWrite,
            _ => Self::PacketLoop,
        }
    }
}

fn command(program: &str, args: &[&str]) -> io::Result<()> {
    let output = Command::new(program).args(args).env_clear().output()?;
    if !output.status.success() || !output.stderr.is_empty() {
        return Err(io::Error::other(format!(
            "{program}: {}",
            String::from_utf8_lossy(&output.stderr)
        )));
    }
    Ok(())
}

fn install_dns(store: &SCDynamicStore, key: &str) -> io::Result<()> {
    let servers =
        CFArray::from_CFTypes(&[CFString::from_static_string(fastway_tunnel::DNS_ADDRESS)]);
    let domains =
        CFArray::from_CFTypes(&["", "chatgpt.com", "openai.com"].map(CFString::from_static_string));
    let orders = CFArray::from_CFTypes(&[CFNumber::from(1), CFNumber::from(1), CFNumber::from(1)]);
    let dns = CFDictionary::from_CFType_pairs(&[
        (
            CFString::from_static_string("ServerAddresses"),
            servers.as_CFType(),
        ),
        (
            CFString::from_static_string("SupplementalMatchDomains"),
            domains.as_CFType(),
        ),
        (
            CFString::from_static_string("SupplementalMatchOrders"),
            orders.as_CFType(),
        ),
    ]);
    if !store.set(key, dns.into_untyped()) {
        return Err(io::Error::other("could not register tunnel DNS"));
    }
    Ok(())
}

fn owner_alive(pid: i32) -> bool {
    unsafe {
        libc::kill(pid, 0) == 0 || io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
    }
}

async fn session_ended(
    pid: i32,
    lease: i32,
    mut registration: tokio::net::UnixStream,
) -> TunnelExit {
    loop {
        if !owner_alive(pid) {
            return TunnelExit::CoreExited;
        }
        if !owner_alive(lease) {
            return TunnelExit::LeaseEnded;
        }
        tokio::select! {
            _ = tokio::time::sleep(Duration::from_millis(200)) => {}
            _ = registration.read_u8() => return if owner_alive(pid) {
                TunnelExit::RegistrationClosed
            } else {
                TunnelExit::CoreExited
            },
        }
    }
}

async fn run_session(
    device: impl AsyncRead + AsyncWrite + Unpin + Send + 'static,
    engine: fastway_tunnel::Engine,
    lease: i32,
    registration: tokio::net::UnixStream,
    route_failure: impl Future<Output = TunnelExit>,
) -> TunnelExit {
    let stop = fastway_tunnel::CancellationToken::new();
    let packets = fastway_tunnel::run_packets(device, engine, stop.clone());
    tokio::pin!(packets);
    let cause = tokio::select! {
        cause = session_ended(engine.pid, lease, registration) => cause,
        cause = route_failure => cause,
        result = &mut packets => return TunnelExit::packets(result),
    };
    stop.cancel();
    let _ = packets.await;
    cause
}

fn main() -> Result<ExitCode, Box<dyn std::error::Error>> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    if args.as_slice() == ["--check-service"] {
        service::check()?;
        return Ok(ExitCode::SUCCESS);
    }
    if let [mode, owner] = args.as_slice()
        && mode == "--service"
    {
        service::serve(owner.parse()?)?;
        return Ok(ExitCode::SUCCESS);
    }
    if let [mode, pid, port, lease] = args.as_slice()
        && mode == "--connect"
    {
        return Ok(service::connect(
            pid.parse()?,
            port.parse()?,
            lease.parse()?,
        )?);
    }
    if !(4..=5).contains(&args.len()) {
        return Err("Usage: fastway-tunnel CORE_PID LOOPBACK_PORT UID GID [LEASE_PID]".into());
    }
    let pid: i32 = args[0].parse()?;
    let port: NonZeroU16 = args[1].parse()?;
    let uid: u32 = args[2].parse()?;
    let gid: u32 = args[3].parse()?;
    let lease: i32 = args
        .get(4)
        .map(|value| value.parse())
        .transpose()?
        .unwrap_or(pid);
    if pid <= 1 || lease <= 1 || uid == 0 || gid == 0 || !owner_alive(pid) || !owner_alive(lease) {
        return Err("invalid session owner".into());
    }
    if unsafe { libc::geteuid() } != 0 {
        return Err("TUN requires macOS administrator authorization".into());
    }
    let engine = fastway_tunnel::Engine { pid, uid, port };
    let registration = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(async { engine.register().await?.into_std() })?;
    let mut config = tun::Configuration::default();
    config
        .address(Ipv4Addr::new(198, 19, 255, 254))
        .destination(Ipv4Addr::new(198, 19, 255, 253))
        .netmask(Ipv4Addr::new(255, 255, 255, 252))
        .mtu(fastway_tunnel::MTU)
        .up()
        .platform_config(|cfg| {
            cfg.enable_routing(false).packet_information(true);
        });
    let device = tun::create(&config)?;
    let name = device.tun_name()?;
    command(
        "/sbin/ifconfig",
        &[&name, "inet6", "fd7a:fa57::1", "prefixlen", "128", "alias"],
    )?;
    if let Err(cause) = routes::install(&name) {
        return Ok(ExitCode::from(cause as u8));
    }
    let store = SCDynamicStoreBuilder::new("Fastway TUN")
        .session_keys(true)
        .build()
        .ok_or("dynamic store unavailable")?;
    let key = format!("State:/Network/Service/Fastway-{pid}/DNS");
    install_dns(&store, &key)?;
    // Only network setup needs root. Packet forwarding runs as the session owner.
    if unsafe {
        libc::setgroups(0, std::ptr::null()) != 0
            || libc::setgid(gid) != 0
            || libc::setuid(uid) != 0
    } {
        return Err(io::Error::last_os_error().into());
    }
    let outcome = fastway_tunnel::packet_runtime()?.block_on(async {
        let device = tun::AsyncDevice::new(device)?;
        let registration = tokio::net::UnixStream::from_std(registration)?;
        Ok::<_, io::Error>(
            run_session(device, engine, lease, registration, routes::monitor(name)).await,
        )
    });
    drop(store);
    Ok(ExitCode::from(outcome? as u8))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::UnixStream;

    #[tokio::test]
    async fn registration_loss_is_distinct_from_owner_exit() {
        let pid = std::process::id() as i32;
        for (core, lease, code) in [(pid, pid, 23), (i32::MAX, pid, 27), (pid, i32::MAX, 28)] {
            let (registration, peer) = UnixStream::pair().unwrap();
            drop(peer);
            assert_eq!(session_ended(core, lease, registration).await as u8, code);
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 1)]
    async fn route_failure_survives_packet_shutdown() {
        let pid = std::process::id() as i32;
        let engine = fastway_tunnel::Engine {
            pid,
            uid: 501,
            port: NonZeroU16::new(12345).unwrap(),
        };
        let (registration, _core) = UnixStream::pair().unwrap();
        let (device, mut peer) = tokio::io::duplex(4096);
        let failure = async {
            tokio::task::yield_now().await;
            TunnelExit::RouteMissing
        };
        tokio::time::timeout(Duration::from_secs(1), async {
            assert_eq!(
                run_session(device, engine, pid, registration, failure).await as u8,
                21
            );
            assert_eq!(peer.read(&mut [0]).await.unwrap(), 0);
        })
        .await
        .unwrap();
    }
}
