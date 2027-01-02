use std::{ffi::OsString, net::SocketAddr, path::PathBuf};

use anyhow::{Context, Result, bail, ensure};

use crate::tunnel;

pub(super) const USAGE: &str = "fastway-server [--check] [--unified [--workers N] [--multi-port PORT] | --hysteria2 | --multi | --quic-bbr | --hysteria2-bbr | --fwp-h3 | --fwp-wg BACKEND_PORT] [--quic-stats] [--udp-ports PORTS] --listen 0.0.0.0:443 --credentials-dir PATH";

pub(super) const HELP: &str = "
With no mode flag, serve HTTP/2 and HTTP/1.1 CONNECT over mutual TLS.

  --listen IP:PORT    Bind IPv4:PORT or [IPv6]:PORT. Use [::]:443 for dual stack
  --credentials-dir D Read server.crt, server.key and client-ca.crt from D
  --unified           Run HTTPS, Hysteria 2 and multi-protocol workers on Linux
  --workers N         Processes per group in unified mode (1 to 8, default 1)
  --multi-port PORT   Additional TCP and UDP port in unified mode (default 8443)
  --hysteria2         Serve only private Hysteria 2 over QUIC
  --multi             Serve the auxiliary TCP and QUIC protocols
  --quic-bbr          Serve auxiliary QUIC protocols with BBR
  --hysteria2-bbr     Serve private Hysteria 2 with BBR
  --quic-stats        Report statistics for a BBR listener
  --fwp-h3            Serve paired HTTP/3 MASQUE with a separate identity
  --fwp-wg PORT       Use a paired WireGuard backend on the given local port
  --udp-ports PORTS   Allow application UDP destinations, e.g. 443,3478-3481
                      Forwarding defaults to off and requires client opt-in
  --check             Check arguments and credentials without binding sockets
  --list-protocols    List the paired transports served by unified mode
  --version           Print the server crate version
  -h, --help          Print this help";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Mode {
    Primary,
    Hy2,
    Multi,
    QuicBbr,
    Hy2Bbr,
    PrivacyH3,
    PrivacyWg(u16),
    Unified { workers: usize, multi_port: u16 },
}

pub(super) struct Options {
    pub(super) address: SocketAddr,
    pub(super) dir: PathBuf,
    pub(super) mode: Mode,
    pub(super) check: bool,
    pub(super) stats: bool,
    pub(super) udp_ports: Option<tunnel::datagram::Ports>,
}

pub(super) fn listen_address(input: &str) -> Result<SocketAddr, String> {
    input
        .parse::<SocketAddr>()
        .ok()
        .filter(|address| {
            address.port() > 0
                && !input.contains('%')
                && address.ip().to_canonical() == address.ip()
                && !address.ip().is_multicast()
                && !input
                    .rsplit_once(':')
                    .is_some_and(|(_, port)| port.starts_with('0'))
        })
        .ok_or_else(|| "expected IPv4:PORT or [IPv6]:PORT with a port between 1 and 65535".into())
}

fn positive(arg: OsString) -> Result<u16> {
    let value = arg.to_str().context(USAGE)?;
    ensure!(
        !value.starts_with('0') && value.bytes().all(|b| b.is_ascii_digit()),
        USAGE
    );
    Ok(value.parse()?)
}

pub(super) fn options(mut args: impl Iterator<Item = OsString>) -> Result<Options> {
    let mut listen = None;
    let mut dir = None;
    let mut mode = Mode::Primary;
    let mut check = false;
    let mut stats = false;
    let mut udp_ports = None;
    let mut unified = false;
    let mut workers = None;
    let mut multi_port = None;
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--check") if !check => check = true,
            Some("--listen") if listen.is_none() => {
                listen = Some(args.next().context(USAGE)?);
            }
            Some("--udp-ports") if udp_ports.is_none() => {
                let value = args.next().context(USAGE)?;
                udp_ports = Some(
                    tunnel::datagram::Ports::parse(value.to_str().context(USAGE)?)
                        .context(USAGE)?,
                );
            }
            Some("--credentials-dir") if dir.is_none() => {
                let value = args.next().context(USAGE)?;
                ensure!(
                    !value.is_empty() && !value.as_encoded_bytes().starts_with(b"--"),
                    USAGE
                );
                dir = Some(PathBuf::from(value));
            }
            Some("--hysteria2") if mode == Mode::Primary => mode = Mode::Hy2,
            Some("--multi") if mode == Mode::Primary => mode = Mode::Multi,
            Some("--quic-bbr") if mode == Mode::Primary => mode = Mode::QuicBbr,
            Some("--hysteria2-bbr") if mode == Mode::Primary => mode = Mode::Hy2Bbr,
            Some("--fwp-h3" | "--privacy-h3") if mode == Mode::Primary => mode = Mode::PrivacyH3,
            Some("--fwp-wg" | "--privacy-wg") if mode == Mode::Primary => {
                mode = Mode::PrivacyWg(positive(args.next().context(USAGE)?)?);
            }
            Some("--unified") if !unified => unified = true,
            Some("--workers") if workers.is_none() => {
                workers = Some(usize::from(positive(args.next().context(USAGE)?)?));
            }
            Some("--multi-port") if multi_port.is_none() => {
                multi_port = Some(positive(args.next().context(USAGE)?)?);
            }
            Some("--quic-stats") if !stats => stats = true,
            _ => bail!(USAGE),
        }
    }
    ensure!(
        !stats || matches!(mode, Mode::QuicBbr | Mode::Hy2Bbr),
        USAGE
    );
    let listen = listen.context(USAGE)?;
    let listen = listen.to_str().context(USAGE)?;
    let address = listen_address(listen).map_err(anyhow::Error::msg)?;
    if unified {
        ensure!(mode == Mode::Primary, USAGE);
        let workers = workers.unwrap_or(1);
        let multi_port = multi_port.unwrap_or(8443);
        ensure!(workers <= 8 && multi_port != address.port(), USAGE);
        mode = Mode::Unified {
            workers,
            multi_port,
        };
    } else {
        ensure!(workers.is_none() && multi_port.is_none(), USAGE);
    }
    if let Mode::PrivacyWg(backend) = mode {
        ensure!(backend != address.port() && udp_ports.is_none(), USAGE);
    }
    Ok(Options {
        address,
        dir: dir.context(USAGE)?,
        check,
        stats,
        udp_ports,
        mode,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_native_ipv6_and_explicit_dual_stack_listeners() {
        let parse = |address| {
            options(
                format!("--listen {address} --unified --credentials-dir credentials")
                    .split_whitespace()
                    .map(OsString::from),
            )
        };
        assert_eq!(parse("[::]:443").unwrap().address.to_string(), "[::]:443");
        assert_eq!(
            parse("[2001:0DB8::1]:443").unwrap().address.to_string(),
            "[2001:db8::1]:443"
        );
        for address in [
            "::1:443",
            "[::1]:0",
            "[::1]:0443",
            "[::ffff:127.0.0.1]:443",
            "[fe80::1%1]:443",
        ] {
            assert!(parse(address).is_err(), "{address}");
        }
    }

    #[test]
    fn unified_listener_defaults_to_one_worker_per_group_and_no_udp_forwarding() {
        let parse = |flags: &str| {
            options(
                format!("--listen 127.0.0.1:443 --credentials-dir credentials {flags}")
                    .split_whitespace()
                    .map(OsString::from),
            )
        };
        let defaults = parse("--unified").unwrap();
        assert_eq!(
            defaults.mode,
            Mode::Unified {
                workers: 1,
                multi_port: 8443
            }
        );
        assert!(defaults.udp_ports.is_none());
        let custom = parse("--workers 8 --udp-ports 443 --unified --multi-port 65535").unwrap();
        assert_eq!(
            custom.mode,
            Mode::Unified {
                workers: 8,
                multi_port: 65535
            }
        );
        assert!(custom.udp_ports.is_some());
        for flags in [
            "--workers 1",
            "--multi-port 8443",
            "--unified --unified",
            "--workers 2 --unified --workers 2",
            "--unified --multi-port 90 --multi-port 91",
            "--unified --multi-port 443",
            "--unified --multi-port 65536",
            "--unified --workers 9",
            "--unified --workers",
            "--multi-port --unified",
            "--unified --udp-ports 0",
            "--multi --unified",
            "--unified --hysteria2",
            "--unified --fwp-h3",
            "--fwp-wg 51820 --unified",
            "--unified --quic-stats",
            "--unified --hysteria2-bbr",
            "--quic-bbr --unified",
        ] {
            assert!(parse(flags).is_err(), "{flags}");
        }
        for invalid in ["0", "01", "+1", "-1", "１", "1.0", "999999"] {
            for option in ["--workers", "--multi-port"] {
                assert!(parse(&format!("--unified {option} {invalid}")).is_err());
            }
        }
        for port in ["8443", "0443", "0"] {
            assert!(
                options(
                    format!("--listen 127.0.0.1:{port} --credentials-dir dir --unified")
                        .split_whitespace()
                        .map(OsString::from)
                )
                .is_err()
            );
        }
    }

    #[test]
    fn bbr_listeners_are_exclusive_and_statistics_require_opt_in() {
        let parse = |flags: &str| {
            options(
                format!("--listen 127.0.0.1:443 --credentials-dir credentials {flags}")
                    .split_whitespace()
                    .map(OsString::from),
            )
        };
        for (flag, mode) in [
            ("--hysteria2-bbr", Mode::Hy2Bbr),
            ("--quic-bbr", Mode::QuicBbr),
        ] {
            let options = parse(flag).unwrap();
            assert_eq!(options.mode, mode);
            assert!(!options.stats);
            let options = parse(&format!("--quic-stats {flag}")).unwrap();
            assert_eq!(options.mode, mode);
            assert!(options.stats);
            for bad in [
                "--multi",
                "--hysteria2",
                "--quic-bbr",
                "--hysteria2-bbr",
                "--quic-stats --quic-stats",
            ] {
                assert!(parse(&format!("{flag} {bad}")).is_err());
            }
        }
        for bad in ["", "--multi", "--hysteria2"] {
            assert!(parse(&format!("{bad} --quic-stats")).is_err());
        }
    }

    #[test]
    fn hysteria2_is_an_explicit_listener_choice() {
        let parse = |line: &str| options(line.split_whitespace().map(OsString::from));
        let required = "--listen 127.0.0.1:443 --credentials-dir credentials";
        assert_eq!(parse(required).unwrap().mode, Mode::Primary);
        assert_eq!(
            parse(&format!("--hysteria2 {required}")).unwrap().mode,
            Mode::Hy2
        );
        assert_eq!(
            parse(&format!("{required} --hysteria2")).unwrap().mode,
            Mode::Hy2
        );
        assert_eq!(
            parse(&format!("{required} --multi")).unwrap().mode,
            Mode::Multi
        );
        for bad in [
            "--multi --multi",
            "--multi --hysteria2",
            "--hysteria2 --multi",
        ] {
            assert!(parse(&format!("{required} {bad}")).is_err());
        }
        assert!(parse("--listen 127.0.0.1:8443 --credentials-dir --multi").is_err());
        assert!(parse(&format!("{required} --hysteria2 --hysteria2")).is_err());
        assert!(parse("--listen 127.0.0.1:443 --credentials-dir --hysteria2").is_err());
    }

    #[test]
    fn privacy_listeners_are_exclusive_and_cannot_use_the_public_port_for_local_wireguard() {
        let parse = |flags: &str| {
            options(
                format!("--listen 127.0.0.1:443 --credentials-dir credentials {flags}")
                    .split_whitespace()
                    .map(OsString::from),
            )
        };
        for flag in ["--fwp-wg", "--privacy-wg"] {
            assert_eq!(
                parse(&format!("{flag} 51821")).unwrap().mode,
                Mode::PrivacyWg(51821)
            );
        }
        for flag in ["--fwp-h3", "--privacy-h3"] {
            assert_eq!(
                parse(&format!("{flag} --udp-ports 443")).unwrap().mode,
                Mode::PrivacyH3
            );
        }
        for bad in [
            "--fwp-raw",
            "--privacy-unknown",
            "--fwp-wg 99 --privacy-h3",
            "--privacy-wg 99 --fwp-h3",
            "--privacy-h3 --fwp-h3",
            "--privacy-wg 99 --fwp-wg 99",
            "--fwp-wg",
            "--fwp-wg 0",
            "--fwp-wg 443",
            "--fwp-wg +10",
            "--fwp-wg 001",
            "--fwp-wg 65536",
            "--fwp-wg 99 --udp-ports 443",
            "--fwp-h3 --multi",
            "--multi --fwp-wg 99",
            "--fwp-h3 --fwp-wg 99",
            "--fwp-wg 99 --fwp-h3",
            "--fwp-h3 --quic-stats",
        ] {
            assert!(parse(bad).is_err(), "{bad}");
        }
    }
}
