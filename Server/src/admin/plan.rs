use std::net::{Ipv4Addr, SocketAddr};

use anyhow::{Result, ensure};
use clap::Args;
#[cfg(any(target_os = "linux", test))]
use clap::FromArgMatches;
use serde_json::{Value, json};

use super::{GatewayIps, PROGRAM};
use crate::cli::listen_address;
use crate::tunnel::datagram::Ports;

const UNIT: &str = include_str!("../../../deploy/fastway-server.service");

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Plan {
    pub(super) listen: SocketAddr,
    pub(super) workers: usize,
    pub(super) multi_port: Option<u16>,
    pub(super) udp_ports: Option<String>,
}

#[derive(Args, Debug, Default, PartialEq, Eq)]
pub(super) struct PlanArgs {
    /// Bind IPv4:PORT or [IPv6]:PORT (default 0.0.0.0:443, dual stack [::]:443)
    #[arg(long, value_name = "IP:PORT", value_parser = listen_address)]
    pub(super) listen: Option<SocketAddr>,
    /// Run primary, Hysteria 2 and multi-protocol groups in one service
    #[arg(long, conflicts_with = "https_only")]
    pub(super) unified: bool,
    /// Switch to the single HTTPS listener
    #[arg(long, conflicts_with_all = ["workers", "multi_port"])]
    pub(super) https_only: bool,
    /// Workers per unified group (1 to 8, default 1)
    #[arg(long, value_name = "N", value_parser = worker_count)]
    pub(super) workers: Option<usize>,
    /// Additional TCP and UDP port in unified mode (default 8443)
    #[arg(long, value_name = "PORT", value_parser = port)]
    pub(super) multi_port: Option<u16>,
    /// Allow UDP destinations, e.g. 443,3478-3481 (default disabled)
    #[arg(long, value_name = "LIST", value_parser = destinations)]
    pub(super) udp_ports: Option<String>,
    /// Disable UDP destination forwarding
    #[arg(long, conflicts_with = "udp_ports")]
    pub(super) no_udp: bool,
}

pub(super) fn worker_count(input: &str) -> Result<usize, String> {
    match input.as_bytes() {
        [n @ b'1'..=b'8'] => Ok(usize::from(n - b'0')),
        _ => Err("workers must be between 1 and 8".into()),
    }
}

fn port(input: &str) -> Result<u16, String> {
    input
        .parse::<u16>()
        .ok()
        .filter(|n| *n > 0 && n.to_string() == input)
        .ok_or_else(|| "port must be a decimal number between 1 and 65535".into())
}

fn destinations(input: &str) -> Result<String, String> {
    Ports::parse(input)
        .map(|_| input.to_owned())
        .ok_or_else(|| "invalid UDP destination ports".into())
}

impl PlanArgs {
    pub(super) fn is_empty(&self) -> bool {
        self == &Self::default()
    }

    pub(super) fn build(&self, current: Option<&Plan>) -> Result<Plan> {
        let listen = self
            .listen
            .or(current.map(|p| p.listen))
            .unwrap_or(SocketAddr::new(Ipv4Addr::UNSPECIFIED.into(), 443));
        let previous_port = current.and_then(|p| p.multi_port);
        let unified = !self.https_only && (self.unified || previous_port.is_some());
        let (workers, multi_port) = if unified {
            let port = self.multi_port.or(previous_port).unwrap_or(8443);
            ensure!(
                port != listen.port(),
                "--multi-port must differ from the listen port"
            );
            (
                self.workers.or(current.map(|p| p.workers)).unwrap_or(1),
                Some(port),
            )
        } else {
            ensure!(
                self.workers.is_none() && self.multi_port.is_none(),
                "--workers and --multi-port require unified mode"
            );
            (1, None)
        };
        let udp_ports = if self.no_udp {
            None
        } else {
            self.udp_ports
                .clone()
                .or_else(|| current.and_then(|p| p.udp_ports.clone()))
        };
        Ok(Plan {
            listen,
            workers,
            multi_port,
            udp_ports,
        })
    }
}

impl Plan {
    pub(super) fn children(&self) -> usize {
        if self.multi_port.is_some() {
            self.workers * 3
        } else {
            0
        }
    }

    #[cfg(any(target_os = "linux", test))]
    pub(super) fn argv(&self) -> Vec<String> {
        self.command("/run/fastway-server")
    }

    fn command(&self, credentials: &str) -> Vec<String> {
        let mut args = vec![PROGRAM.to_owned()];
        if let Some(port) = self.multi_port {
            args.extend([
                "--unified".into(),
                "--workers".into(),
                self.workers.to_string(),
                "--multi-port".into(),
                port.to_string(),
            ]);
        }
        if let Some(ports) = &self.udp_ports {
            args.extend(["--udp-ports".into(), ports.clone()]);
        }
        args.extend([
            "--listen".into(),
            self.listen.to_string(),
            "--credentials-dir".into(),
            credentials.into(),
        ]);
        args
    }

    pub(super) fn unit(&self) -> String {
        let original = UNIT
            .lines()
            .find(|line| line.starts_with("ExecStart="))
            .expect("Fastway service template must contain ExecStart");
        let command = self.command("%t/fastway-server").join(" ");
        let unit = UNIT.replacen(original, &format!("ExecStart={command}"), 1);
        if self.multi_port.is_some() {
            unit.replace(
                "Description=Fastway private HTTPS CONNECT proxy",
                "Description=Fastway private multi-protocol gateway",
            )
            .replace("Type=exec", "Type=notify\nNotifyAccess=main")
            .replace("TasksMax=96", "TasksMax=192")
            .replace("MemoryMax=192M", "MemoryMax=576M")
        } else {
            unit
        }
    }

    #[cfg(any(target_os = "linux", test))]
    pub(super) fn from_unit(input: &str) -> Option<Self> {
        let command = input
            .lines()
            .find_map(|line| line.strip_prefix("ExecStart="))?
            .strip_suffix(" --credentials-dir %t/fastway-server")?;
        let matches = PlanArgs::augment_args(clap::Command::new(PROGRAM))
            .try_get_matches_from(command.split_ascii_whitespace())
            .ok()?;
        let plan = PlanArgs::from_arg_matches(&matches)
            .ok()?
            .build(None)
            .ok()?;
        (plan.unit() == input).then_some(plan)
    }

    pub(super) fn profile(&self, ips: GatewayIps) -> String {
        let yaml_ip = |ip: std::net::IpAddr| match ip {
            std::net::IpAddr::V4(v4) => v4.to_string(),
            std::net::IpAddr::V6(v6) => format!("\"{v6}\""),
        };
        let ip = yaml_ip(ips.primary);
        let alternate = ips
            .alternate
            .map(|address| format!(", x-fastway-alternate-ip: {}", yaml_ip(address)))
            .unwrap_or_default();
        let auxiliary = self
            .multi_port
            .map(|p| format!("x-fastway-multi-port: {p}\n"))
            .unwrap_or_default();
        let forwarding = if self.udp_ports.is_some() {
            ", udp: true"
        } else {
            ""
        };
        let port = self.listen.port();
        format!(
            "mode: rule
x-fastway-preconnect: true
{auxiliary}proxies:
  - {{name: Private, type: fastway-mtls, server: {ip}, port: {port}, network: h2{forwarding}{alternate}}}
proxy-groups:
  - {{name: AUTO, type: select, proxies: [Private]}}
rules:
  - MATCH,AUTO
"
        )
    }

    fn groups(&self) -> Vec<(&'static str, Vec<String>)> {
        let port = self.listen.port();
        let tcp = vec![format!("tcp:{port}")];
        match self.multi_port {
            Some(multi) => vec![
                ("primary", tcp),
                ("hysteria2", vec![format!("udp:{port}")]),
                (
                    "multi",
                    vec![format!("tcp:{multi}"), format!("udp:{multi}")],
                ),
            ],
            None => vec![("legacy", tcp)],
        }
    }

    fn mode(&self) -> &'static str {
        if self.multi_port.is_some() {
            "unified"
        } else {
            "legacy"
        }
    }

    pub(super) fn json(&self) -> Value {
        let groups = self.groups();
        let listeners: Vec<_> = groups.iter().flat_map(|(_, ports)| ports).collect();
        let groups: Value = groups
            .iter()
            .map(|(name, ports)| (*name, json!(ports)))
            .collect();
        json!({
            "mode": self.mode(), "listen": self.listen.to_string(),
            "listeners": listeners, "groups": groups, "workers_per_group": self.workers,
            "worker_children": self.children(), "supervisors": usize::from(self.multi_port.is_some()),
            "processes": self.children() + 1, "multi_port": self.multi_port, "udp_ports": self.udp_ports
        })
    }

    pub(super) fn summary(&self) -> String {
        let mut summary = format!(
            "fastway-server.service ({})\nListen: {}\n",
            self.mode(),
            self.listen
        );
        for (name, listeners) in self.groups() {
            summary.push_str(&format!("  {name}: {}\n", listeners.join(", ")));
        }
        summary.push_str(&format!(
            "Workers per group: {}\nWorker children: {}\nSupervisors: {}\nTotal processes: {}\nUDP destination ports: {}",
            self.workers, self.children(), usize::from(self.multi_port.is_some()),
            self.children() + 1, self.udp_ports.as_deref().unwrap_or("disabled")
        ));
        summary
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build(flags: &str, current: Option<&Plan>) -> Result<Plan> {
        let matches = PlanArgs::augment_args(clap::Command::new(PROGRAM))
            .try_get_matches_from(std::iter::once(PROGRAM).chain(flags.split_ascii_whitespace()))?;
        PlanArgs::from_arg_matches(&matches)?.build(current)
    }

    #[test]
    fn default_is_the_checked_in_service() {
        assert!(PlanArgs::default().is_empty());
        let plan = build("", None).unwrap();
        assert_eq!(plan.unit(), UNIT);
        assert_eq!(Plan::from_unit(UNIT), Some(plan.clone()));
        assert_eq!(plan.json()["groups"], json!({"legacy": ["tcp:443"]}));
        assert_eq!(plan.json()["processes"], 1);
        assert!(plan.summary().contains("UDP destination ports: disabled"));
    }

    #[test]
    fn unified_settings_survive_edits_and_reach_client_profile() {
        let plan = build("--listen 127.0.0.1:444 --unified --workers 8 --multi-port 65535 --udp-ports 443,3478-3481", None).unwrap();
        assert_eq!(Plan::from_unit(&plan.unit()), Some(plan.clone()));
        assert_eq!(
            plan.json()["listeners"],
            json!(["tcp:444", "udp:444", "tcp:65535", "udp:65535"])
        );
        assert_eq!(plan.json()["processes"], 25);
        assert!(plan.unit().contains("Type=notify\nNotifyAccess=main\n"));
        assert_eq!(
            plan.argv().join(" "),
            format!(
                "{PROGRAM} --unified --workers 8 --multi-port 65535 --udp-ports 443,3478-3481 --listen 127.0.0.1:444 --credentials-dir /run/fastway-server"
            )
        );
        let profile =
            plan.profile(GatewayIps::new(Ipv4Addr::new(192, 0, 2, 1).into(), None).unwrap());
        assert!(profile.contains("x-fastway-multi-port: 65535\n"));
        assert!(profile.contains("server: 192.0.2.1, port: 444, network: h2, udp: true"));
        let scaled = build("--workers 2", Some(&plan)).unwrap();
        assert_eq!(
            scaled,
            Plan {
                workers: 2,
                ..plan.clone()
            }
        );
        let legacy = build("--https-only", Some(&scaled)).unwrap();
        assert_eq!(
            legacy,
            build("--listen 127.0.0.1:444 --udp-ports 443,3478-3481", None).unwrap()
        );
        let disabled = build("--no-udp", Some(&plan)).unwrap();
        assert_eq!(
            disabled,
            Plan {
                udp_ports: None,
                ..plan
            }
        );
        assert!(
            !disabled
                .profile(GatewayIps::new(Ipv4Addr::LOCALHOST.into(), None).unwrap())
                .contains("udp: true")
        );
    }

    #[test]
    fn dual_stack_unit_and_profile_preserve_both_ips() -> Result<()> {
        let plan = build("--unified --listen [::]:1443", None)?;
        assert_eq!(Plan::from_unit(&plan.unit()), Some(plan.clone()));
        assert!(plan.unit().contains("--listen [::]:1443 "));
        let v4 = "192.0.2.1".parse()?;
        let v6 = "2001:db8::1".parse()?;
        let profile = plan.profile(GatewayIps::new(v6, Some(v4))?);
        assert!(profile.contains("server: \"2001:db8::1\", port: 1443"));
        assert!(profile.contains("x-fastway-alternate-ip: 192.0.2.1"));
        let profile = plan.profile(GatewayIps::new(v4, Some(v6))?);
        assert!(profile.contains("x-fastway-alternate-ip: \"2001:db8::1\""));
        assert!(GatewayIps::new(v6, Some(v6)).is_err());
        assert!(GatewayIps::new(v4, Some("192.0.2.2".parse()?)).is_err());
        assert!(GatewayIps::new(v4, Some("::ffff:192.0.2.2".parse()?)).is_err());
        Ok(())
    }

    #[test]
    fn refuse_modified_units_even_with_valid_options() {
        let unit = build("--unified", None).unwrap().unit();
        for changed in [
            unit.replace(PROGRAM, "/tmp/other"),
            unit.replace("ProtectHome=yes", "ProtectHome=no"),
            unit.replace("--workers 1", "--workers 01"),
            unit.replace("--listen", "--listen 127.0.0.1:444 --listen"),
            unit.replace("Type=notify", "Type=exec"),
            unit.trim_end().to_owned(),
            format!("{unit}# local change\n"),
        ] {
            assert_eq!(Plan::from_unit(&changed), None);
        }
    }

    #[test]
    fn reject_invalid_and_ambiguous_options() {
        for flags in [
            "--workers 1",
            "--multi-port 444",
            "--unified --https-only",
            "--unified --workers 9",
            "--unified --workers +1",
            "--unified --workers 01",
            "--unified --multi-port 0",
            "--unified --multi-port 0444",
            "--unified --multi-port 65536",
            "--unified --listen 127.0.0.1:8443",
            "--listen 127.0.0.1:0443",
            "--listen 127.0.0.1:0",
            "--udp-ports 53",
            "--udp-ports 1024-5120",
            "--udp-ports 443 --no-udp",
            "--udp-ports 443%t",
            "--listen [::1%2]:443",
        ] {
            assert!(build(flags, None).is_err(), "{flags}");
        }
    }
}
