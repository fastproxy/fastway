mod pairing;
mod plan;
#[cfg(target_os = "linux")]
mod probe;
#[cfg(target_os = "linux")]
mod service;

use std::{
    ffi::OsString,
    io::{self, Write},
    net::IpAddr,
    path::{Path, PathBuf},
    process::ExitCode,
};

use anyhow::{Result, anyhow};
use clap::{Parser, Subcommand, error::ErrorKind};
use serde::Serialize;
use serde_json::{Value, json};

use crate::{
    cli::{self, Mode},
    private_transport::{Listener, Transport},
};
use plan::{Plan, PlanArgs, worker_count};

const PROGRAM: &str = "/usr/local/bin/fastway-server";
const HOWTO: &str = "Examples
  fastway-server plan --unified --workers 2 --json
  fastway-server protocols list
  fastway-server workers list --json
  fastway-server workers scale 3
  fastway-server config validate
  fastway-server logs --lines 50 --follow

Run management commands on the Linux gateway. Use sudo for system changes.
Changing a running unit restarts all groups. The current settings are a no-op.
Exit codes are 0 for success, 1 for operation failure and 2 for invalid arguments.";

#[derive(Parser)]
#[command(
    name = "fastway-server",
    version,
    about = "Run and manage a Fastway private gateway"
)]
struct Admin {
    /// Print JSON. Following logs emits one JSON object per line.
    #[arg(long, global = true)]
    json: bool,
    #[command(subcommand)]
    action: Action,
}

#[derive(Subcommand)]
enum Action {
    /// Preview listeners, processes and application UDP forwarding.
    Plan(PlanArgs),
    /// Print the complete systemd unit without installing it.
    Unit(PlanArgs),
    /// Print key-free client YAML for the server's public IP address.
    Profile {
        ip: IpAddr,
        /// Optional second address of the same gateway, in the other address family.
        #[arg(long)]
        alternate_ip: Option<IpAddr>,
        /// Read the port and UDP settings from the managed unit.
        #[arg(long)]
        installed: bool,
        #[command(flatten)]
        plan: PlanArgs,
    },
    /// Prepare a client request or issue paired certificates.
    #[command(subcommand)]
    Identity(Pairing),
    /// Check dependencies, paths and ports for a fresh installation.
    Preflight(PlanArgs),
    /// Install this binary, server credentials and one systemd unit.
    Install {
        /// Directory with server.key, server.crt and client-ca.crt.
        #[arg(long, value_name = "DIR")]
        credentials_dir: PathBuf,
        #[command(flatten)]
        plan: PlanArgs,
    },
    /// Show systemd state, installed settings and observed workers.
    Status,
    /// Check the running executable, flags, workers and sockets.
    Verify,
    /// Diagnose the local service, credentials and listeners.
    Doctor,
    /// Start the managed unit without changing its boot setting.
    Start,
    /// Stop all groups and disconnect clients.
    Stop,
    /// Restart the unit and disconnect clients.
    Restart,
    /// Enable startup at boot without starting the service now.
    Enable,
    /// Disable startup at boot without stopping the service now.
    Disable,
    /// Show supported private transports and their listener groups.
    #[command(subcommand)]
    Protocols(Protocols),
    /// Inspect or scale the workers in a unified gateway.
    #[command(subcommand)]
    Workers(Workers),
    /// Show, validate or update the managed systemd configuration.
    #[command(subcommand)]
    Config(Config),
    /// Read the local service journal.
    Logs {
        /// Number of recent entries to return, from 0 to 1000.
        #[arg(short='n',long,default_value_t=50, value_parser=clap::value_parser!(u16).range(0..=1000))]
        lines: u16,
        /// Continue streaming new entries until interrupted.
        #[arg(short = 'f', long)]
        follow: bool,
    },
    /// Alias for workers scale.
    #[command(hide = true)]
    Scale {
        #[arg(value_parser=worker_count, value_name="N")]
        count: usize,
    },
}

#[derive(Subcommand)]
enum Protocols {
    /// List all 21 paired transports, or only those in the installed unit.
    List {
        #[arg(long)]
        installed: bool,
    },
}

#[derive(Subcommand)]
enum Pairing {
    /// On a client, generate an owner-only private key and a public signing request.
    Request {
        /// New directory for client.key and client.csr.
        #[arg(long, value_name = "DIR")]
        out: PathBuf,
    },
    /// On the gateway, issue a server identity and sign the client request.
    Issue {
        /// IP address the client verifies against the server certificate.
        #[arg(long)]
        ip: IpAddr,
        /// Optional second address of the same gateway, in the other address family.
        #[arg(long)]
        alternate_ip: Option<IpAddr>,
        /// PEM-encoded P-256 client signing request.
        #[arg(long, value_name = "FILE")]
        client_csr: PathBuf,
        /// New directory for the server credentials and public client certificates.
        #[arg(long, value_name = "DIR")]
        out: PathBuf,
    },
}

#[derive(Subcommand)]
enum Workers {
    /// Show worker PIDs, groups and states.
    List,
    /// Set 1 to 8 workers per group. A change restarts all groups.
    Scale {
        #[arg(value_parser=worker_count, value_name="N")]
        count: usize,
    },
}

#[derive(Subcommand)]
enum Config {
    /// Show the recognized installed configuration.
    Show,
    /// Validate the installed unit or check a proposed deployment offline.
    Validate {
        /// Validate this directory and the supplied plan without consulting systemd.
        #[arg(long, value_name = "DIR")]
        credentials_dir: Option<PathBuf>,
        #[command(flatten)]
        plan: PlanArgs,
    },
    /// Change only supplied settings. A change restarts an active unit.
    Set(PlanArgs),
}

pub(super) fn requested(args: &[OsString]) -> bool {
    let first = args.iter().find(|value| *value != "--json");
    match first.and_then(|value| value.to_str()) {
        None | Some("-h" | "--help" | "-V" | "--version" | "--list-protocols") => true,
        Some(name) => !name.starts_with('-'),
    }
}

pub(super) fn error(message: &str, json: bool, status: u8) -> ExitCode {
    if json {
        let _ = writeln!(
            io::stdout().lock(),
            "{}",
            json!({"ok":false,"error":message})
        );
    } else {
        eprintln!("{message}");
    }
    ExitCode::from(status)
}

#[derive(Clone, Copy)]
struct GatewayIps {
    primary: IpAddr,
    alternate: Option<IpAddr>,
}

impl GatewayIps {
    fn new(primary: IpAddr, alternate: Option<IpAddr>) -> Result<Self> {
        for ip in std::iter::once(primary).chain(alternate) {
            if !crate::private_udp::gateway_ip(ip) {
                return Err(InvalidArguments("Specify a native unicast address.".into()).into());
            }
        }
        if alternate.is_some_and(|ip| ip.is_ipv4() == primary.is_ipv4()) {
            return Err(InvalidArguments("Use one IPv4 and one IPv6 address.".into()).into());
        }
        Ok(Self { primary, alternate })
    }
}

struct Report {
    text: String,
    data: Value,
}

impl Report {
    fn new(text: impl Into<String>, data: Value) -> Self {
        Self {
            text: text.into(),
            data,
        }
    }

    fn validity(&mut self, lifetime: &crate::CertificateLifetime) {
        self.data["valid_for"] = json!(lifetime);
        self.text.push_str(&format!(
            "\nCertificate validity remaining: server {} days, client CA {} days",
            lifetime.server_seconds / 86400,
            lifetime.client_ca_seconds / 86400
        ));
    }

    fn validated(lifetime: crate::CertificateLifetime) -> Self {
        let mut report = Self::new(
            "Configuration and credentials OK. No sockets opened.",
            json!({"valid":true}),
        );
        report.validity(&lifetime);
        report
    }

    fn emit(mut self, json: bool) -> io::Result<()> {
        let mut out = io::stdout().lock();
        if json {
            self.data["ok"] = self.data.get("error").is_none().into();
            writeln!(out, "{}", self.data)?;
        } else {
            write!(out, "{}", self.text)?;
            if !self.text.ends_with('\n') {
                writeln!(out)?;
            }
        }
        Ok(())
    }

    fn profile(plan: &Plan, ips: GatewayIps) -> Self {
        let yaml = plan.profile(ips);
        Self::new(&yaml, json!({"profile":yaml}))
    }
}

pub(super) fn checked(dir: &Path, mode: Mode, json: bool) -> ExitCode {
    finish(
        crate::validate(dir, mode).map(|validity| Some(Report::validated(validity))),
        json,
    )
}

fn finish(result: Result<Option<Report>>, json: bool) -> ExitCode {
    match result {
        Ok(Some(report)) => {
            let success = report.data.get("error").is_none();
            if report.emit(json).is_ok() && success {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            }
        }
        Ok(None) => ExitCode::SUCCESS,
        Err(error) => {
            let code = if error.is::<InvalidArguments>() { 2 } else { 1 };
            self::error(&error.to_string(), json, code)
        }
    }
}

#[derive(Debug)]
struct InvalidArguments(String);

impl std::fmt::Display for InvalidArguments {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for InvalidArguments {}

fn build(args: &PlanArgs, current: Option<&Plan>) -> Result<Plan> {
    args.build(current)
        .map_err(|error| InvalidArguments(error.to_string()).into())
}

pub(super) fn run(mut args: Vec<OsString>) -> ExitCode {
    use clap::{CommandFactory, FromArgMatches};
    let json = args.iter().any(|a| a == "--json");
    if let Some(index) = args.iter().position(|arg| arg != "--json")
        && args[index] == "--list-protocols"
    {
        args.splice(
            index..=index,
            [OsString::from("protocols"), OsString::from("list")],
        );
    }
    if args.is_empty() {
        args.push("--help".into());
    }
    let command = Admin::command().after_help(format!(
        "{HOWTO}\n\nServe directly\n  {}\n{}",
        cli::USAGE,
        cli::HELP
    ));
    let parsed = command
        .try_get_matches_from(std::iter::once("fastway-server".into()).chain(args))
        .and_then(|mut matches| Admin::from_arg_matches_mut(&mut matches));
    let admin = match parsed {
        Ok(admin) => admin,
        Err(e) if e.kind() == ErrorKind::DisplayHelp => {
            return finish(
                Ok(Some(Report::new(
                    e.to_string(),
                    json!({"help":e.to_string()}),
                ))),
                json,
            );
        }
        Err(e) if e.kind() == ErrorKind::DisplayVersion => {
            return finish(
                Ok(Some(Report::new(
                    e.to_string(),
                    json!({"version":env!("CARGO_PKG_VERSION")}),
                ))),
                json,
            );
        }
        Err(e) => return error(e.to_string().trim(), json, 2),
    };
    finish(execute(admin.action, admin.json), admin.json)
}

fn execute(action: Action, json: bool) -> Result<Option<Report>> {
    let report = match action {
        Action::Plan(args) => {
            let plan = build(&args, None)?;
            Report::new(plan.summary(), plan.json())
        }
        Action::Unit(args) => {
            let unit = build(&args, None)?.unit();
            Report::new(&unit, json!({"unit":unit}))
        }
        Action::Profile {
            ip,
            alternate_ip,
            installed: false,
            plan,
        } => Report::profile(&build(&plan, None)?, GatewayIps::new(ip, alternate_ip)?),
        Action::Profile { ref plan, .. } if !plan.is_empty() => {
            return Err(
                InvalidArguments("Do not combine --installed with plan options.".into()).into(),
            );
        }
        Action::Config(Config::Set(ref args)) if args.is_empty() => {
            return Err(InvalidArguments("Specify a setting to change.".into()).into());
        }
        Action::Identity(Pairing::Request { out }) => {
            pairing::request(&out)?;
            Report::new(
                "Client request created. Keep client.key local and send only client.csr.",
                json!({"directory":out,"request":out.join("client.csr")}),
            )
        }
        Action::Identity(Pairing::Issue {
            ip,
            alternate_ip,
            client_csr,
            out,
        }) => {
            pairing::issue(GatewayIps::new(ip, alternate_ip)?, &client_csr, &out)?;
            let mut data = json!({"server":out.join("server"),"client":out.join("client"),"ip":ip});
            if let Some(alternate) = alternate_ip {
                data["alternate_ip"] = json!(alternate);
            }
            Report::new(
                "Paired certificates created. Keep server/ on the gateway and return client/ to the device.",
                data,
            )
        }
        Action::Config(Config::Validate {
            credentials_dir: Some(dir),
            plan,
        }) => {
            build(&plan, None)?;
            Report::validated(crate::validate(&dir, Mode::Primary)?)
        }
        Action::Config(Config::Validate {
            credentials_dir: None,
            ref plan,
        }) if !plan.is_empty() => {
            return Err(InvalidArguments(
                "Supply --credentials-dir to check a proposed deployment.".into(),
            )
            .into());
        }
        Action::Protocols(Protocols::List { installed: false }) => protocols(true),
        Action::Preflight(ref args) | Action::Install { plan: ref args, .. } => {
            let plan = build(args, None)?;
            return system(action, json, Some(plan));
        }
        action => return system(action, json, None),
    };
    Ok(Some(report))
}

#[cfg(target_os = "linux")]
fn system(action: Action, json: bool, plan: Option<Plan>) -> Result<Option<Report>> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|_| anyhow!("Cannot start management runtime."))?
        .block_on(service::run(action, json, plan))
}

#[cfg(not(target_os = "linux"))]
fn system(_: Action, _: bool, _: Option<Plan>) -> Result<Option<Report>> {
    Err(anyhow!(
        "Run this command on the Linux gateway with systemd."
    ))
}

fn protocols(unified: bool) -> Report {
    #[derive(Serialize)]
    struct Row {
        id: &'static str,
        group: &'static str,
        label: &'static str,
        network: &'static str,
        multiplexed: bool,
    }
    let mut rows = Vec::new();
    let mut text = String::from("ID\tGROUP\tTRANSPORT\n");
    for &kind in Transport::ALL {
        let (group, network) = match kind.listener() {
            Listener::Primary if kind == Transport::Hy2 => ("hysteria2", "udp"),
            Listener::Primary => ("primary", "tcp"),
            Listener::Tcp => ("multi", "tcp"),
            Listener::Quic => ("multi", "udp"),
            Listener::WireGuard => continue,
        };
        if unified || group == "primary" {
            text.push_str(&format!("{}\t{group}\t{}\n", kind.id(), kind.label()));
            rows.push(Row {
                id: kind.id(),
                group,
                label: kind.label(),
                network,
                multiplexed: kind.multiplexed(),
            });
        }
    }
    Report::new(text, json!({"protocols":rows}))
}
