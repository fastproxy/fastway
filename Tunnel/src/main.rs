//! Per-connection macOS utun host. Kernel routes are tied to the device and
//! supplemental DNS entries to the Dynamic Store session, including on SIGKILL.
mod routes;
mod service;
use std::{io, net::Ipv4Addr, num::NonZeroU16, process::Command, time::Duration};
use system_configuration::{
    core_foundation::{
        array::CFArray, base::TCFType, dictionary::CFDictionary, number::CFNumber, string::CFString,
    },
    dynamic_store::{SCDynamicStore, SCDynamicStoreBuilder},
};
use tun::AbstractDevice;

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

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    if args.as_slice() == ["--check-service"] {
        return Ok(service::check()?);
    }
    if let [mode, owner] = args.as_slice()
        && mode == "--service"
    {
        return Ok(service::serve(owner.parse()?)?);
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
    let device = tun::create_as_async(&config)?;
    let name = device.tun_name()?;
    command(
        "/sbin/ifconfig",
        &[&name, "inet6", "fd7a:fa57::1", "prefixlen", "128", "alias"],
    )?;
    routes::install(&name)?;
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
    let stop = fastway_tunnel::CancellationToken::new();
    tokio::spawn(routes::monitor(name, stop.clone()));
    let cancel = stop.clone();
    tokio::spawn(async move {
        while owner_alive(pid) && owner_alive(lease) {
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        cancel.cancel();
    });
    let outcome = fastway_tunnel::run_packets(device, port, stop).await;
    drop(store);
    outcome?;
    Ok(())
}
