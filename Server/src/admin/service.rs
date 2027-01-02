mod files;
mod journal;

use std::{
    collections::HashMap, fs, os::unix::fs::MetadataExt, path::Path, process::Stdio, time::Duration,
};

use anyhow::{Context, Result, anyhow, bail, ensure};
use nix::unistd::Uid;
use serde_json::json;
use tokio::{
    process::Command,
    time::{sleep, timeout},
};

use super::{
    Action, Config, PROGRAM, Plan, PlanArgs, Protocols, Report, Workers, build,
    probe::{self, Worker},
    protocols,
};

const SERVICE: &str = "fastway-server.service";
const UNIT: &str = "/etc/systemd/system/fastway-server.service";
const CREDENTIALS: &str = "/etc/fastway-server";
const SYSTEMCTL: &str = "/usr/bin/systemctl";
const PROPERTIES: &str = "--property=LoadState,ActiveState,SubState,UnitFileState,MainPID,NRestarts,FragmentPath,DropInPaths,NeedDaemonReload";

fn command(path: &str) -> Command {
    let mut cmd = Command::new(path);
    cmd.env_clear()
        .env("PATH", "/usr/sbin:/usr/bin:/sbin:/bin")
        .env("LC_ALL", "C")
        .env("SYSTEMD_COLORS", "0")
        .env("SYSTEMD_PAGER", "cat")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    cmd
}

async fn systemctl(action: &str) -> Result<String> {
    let mut cmd = command(SYSTEMCTL);
    cmd.args(["--system", "--no-ask-password", "--no-pager", action]);
    if action == "show" {
        cmd.args(["--all", PROPERTIES]);
    }
    if action != "daemon-reload" {
        cmd.arg(SERVICE);
    }
    let output = timeout(Duration::from_secs(120), cmd.output())
        .await
        .context("systemctl timed out. Inspect status before retrying.")?
        .context("Cannot run /usr/bin/systemctl. Use a Linux host with systemd.")?;
    ensure!(
        output.status.success(),
        "systemctl {action} failed. Check privileges and the service journal."
    );
    String::from_utf8(output.stdout).context("Unexpected response from systemd.")
}

struct State {
    load: String,
    active: String,
    sub: String,
    pid: u32,
    restarts: u64,
    enabled: bool,
    plan: Option<Plan>,
    reason: &'static str,
}

impl State {
    async fn read() -> Result<Self> {
        let output = systemctl("show").await?;
        let fields: HashMap<_, _> = output.lines().filter_map(|s| s.split_once('=')).collect();
        let get = |key| {
            fields
                .get(key)
                .copied()
                .context("Incomplete systemd service information.")
        };
        let load = get("LoadState")?;
        let mut plan = None;
        let reason = if load != "loaded" {
            "The service is not loaded."
        } else if get("FragmentPath")? != UNIT {
            "The unit is installed at a different path."
        } else if !get("DropInPaths")?.is_empty() {
            "The service has systemd drop-ins."
        } else if get("NeedDaemonReload")? != "no" {
            "Systemd has pending unit changes."
        } else {
            plan = files::read_plan();
            if plan.is_some() {
                ""
            } else {
                "The installed unit differs from the managed template or has unsafe permissions."
            }
        };
        Ok(Self {
            load: load.into(),
            active: get("ActiveState")?.into(),
            sub: get("SubState")?.into(),
            pid: fields.get("MainPID").unwrap_or(&"0").parse()?,
            restarts: fields.get("NRestarts").unwrap_or(&"0").parse()?,
            enabled: fields.get("UnitFileState") == Some(&"enabled"),
            plan,
            reason,
        })
    }

    fn managed(&self) -> Result<&Plan> {
        self.plan.as_ref().context(self.reason)
    }

    fn expect(&self, plan: &Plan) -> Result<()> {
        ensure!(
            self.managed()? == plan,
            "The installed configuration changed. Inspect status before retrying."
        );
        Ok(())
    }

    fn workers(&self) -> Result<Vec<Worker>> {
        if self.pid <= 1 || self.plan.as_ref().is_none_or(|p| p.multi_port.is_none()) {
            return Ok(Vec::new());
        }
        probe::workers(self.pid)
    }

    async fn verify(&self) -> Result<Vec<Worker>> {
        let plan = self.managed()?;
        ensure!(
            self.active == "active" && self.pid > 1,
            "The service is not active."
        );
        files::check_program()?;
        let workers = probe::verify(self.pid, plan)?;
        files::check_loaded_certificates()?;
        let after = Self::read().await?;
        after.expect(plan)?;
        ensure!(
            after.active == "active" && after.pid == self.pid,
            "The main process changed during verification."
        );
        Ok(workers)
    }

    fn report(&self, workers: &[Worker]) -> Report {
        let mut text = format!(
            "{SERVICE} {} ({})\nMain PID: {}  Restarts: {}  Enabled: {}",
            self.active, self.sub, self.pid, self.restarts, self.enabled
        );
        let mut data = self
            .plan
            .as_ref()
            .map(Plan::json)
            .unwrap_or_else(|| json!({}));
        if let Some(plan) = &self.plan {
            text.push_str(&format!("\n{}", plan.summary()));
            if plan.multi_port.is_some() {
                let mut live = json!({});
                text.push_str("\nRunning workers");
                for group in ["primary", "hysteria2", "multi"] {
                    let count = workers
                        .iter()
                        .filter(|w| w.group == group && w.state == "running")
                        .count();
                    live[group] = count.into();
                    text.push_str(&format!("  {group}={count}"));
                }
                data["running_workers"] = live;
            }
        } else {
            text.push_str(&format!("\nUnmanaged: {}", self.reason));
            data["reason"] = self.reason.into();
        }
        data["load_state"] = json!(self.load);
        data["state"] = json!(self.active);
        data["substate"] = json!(self.sub);
        data["main_pid"] = self.pid.into();
        data["restarts"] = self.restarts.into();
        data["enabled"] = self.enabled.into();
        data["managed"] = self.plan.is_some().into();
        data["workers"] = json!(workers);
        Report::new(text, data)
    }
}

fn credentials() -> Result<crate::CertificateLifetime> {
    ensure!(
        fs::symlink_metadata(CREDENTIALS)
            .is_ok_and(|m| m.is_dir() && m.uid() == 0 && m.mode() & 0o022 == 0),
        "The installed credentials directory is missing or unsafe."
    );
    crate::validate(Path::new(CREDENTIALS), crate::Mode::Primary)
}

async fn doctor(state: &State) -> Report {
    let mut report = state.report(&state.workers().unwrap_or_default());
    let validity = credentials();
    if let Ok(lifetime) = &validity {
        report.validity(lifetime);
    }
    let mut results = json!({});
    let mut ok = true;
    for (name, result) in [
        ("unit", state.managed().map(|_| ())),
        ("credentials", validity.map(|_| ())),
        ("runtime", state.verify().await.map(|_| ())),
    ] {
        let detail = match result {
            Ok(()) => "OK".into(),
            Err(error) => {
                ok = false;
                error.to_string()
            }
        };
        report.text.push_str(&format!("\n{name}: {detail}"));
        results[name] = detail.into();
    }
    report.data["checks"] = results;
    if !ok {
        report.data["error"] = "One or more gateway checks failed.".into();
    }
    report
}

async fn ready(plan: &Plan) -> Result<Report> {
    for attempt in 0..=20 {
        let state = State::read().await?;
        state.expect(plan)?;
        match state.verify().await {
            Ok(workers) => return Ok(state.report(&workers)),
            Err(_) if attempt < 20 && state.active != "failed" => {
                sleep(Duration::from_millis(100)).await
            }
            Err(e) => return Err(e),
        }
    }
    unreachable!()
}

async fn preflight(plan: &Plan) -> Result<()> {
    ensure!(
        Path::new("/run/systemd/system").is_dir() && Path::new("/usr/bin/install").is_file(),
        "Installation requires systemd and /usr/bin/install on the gateway."
    );
    files::check_paths()?;
    ensure!(
        State::read().await?.load == "not-found",
        "A gateway unit already exists. Inspect status first."
    );
    probe::preflight(plan, None)
}

async fn install(plan: &Plan, source: &Path) -> Result<Report> {
    preflight(plan).await?;
    let staged = files::Created::install(source, plan)?;
    let mut enabling = false;
    let result = async {
        systemctl("daemon-reload").await?;
        State::read().await?.expect(plan)?;
        enabling = true;
        systemctl("enable").await?;
        ensure!(
            State::read().await?.enabled,
            "The service was not enabled at boot."
        );
        systemctl("start").await?;
        ready(plan).await
    }
    .await;
    match result {
        Ok(report) => {
            staged.commit();
            Ok(report)
        }
        Err(e) => {
            if enabling
                && (State::read().await.and_then(|s| s.expect(plan)).is_err()
                    || systemctl("stop").await.is_err()
                    || systemctl("disable").await.is_err())
            {
                staged.commit();
                bail!(
                    "Installation failed and cleanup could not be verified. Inspect the service and credentials before retrying."
                )
            }
            drop(staged);
            systemctl("daemon-reload")
                .await
                .context("Installation failed. Check systemd state before retrying.")?;
            files::check_paths()
                .context("Installation failed. Inspect remaining files before retrying.")?;
            bail!("Installation failed: {e} The original credentials were preserved.")
        }
    }
}

async fn reload(plan: &Plan, running: bool) -> Result<Report> {
    systemctl("daemon-reload").await?;
    let state = State::read().await?;
    state.expect(plan)?;
    if running {
        systemctl("restart").await?;
        ready(plan).await
    } else {
        ensure!(
            state.active == "inactive",
            "The service state changed during the update."
        );
        Ok(state.report(&[]))
    }
}

async fn update(state: &State, next: Plan) -> Result<Report> {
    let old = state.managed()?;
    let running = state.active == "active";
    ensure!(
        running || state.active == "inactive",
        "Wait for a stable active or inactive service before changing settings."
    );
    let workers = if running {
        state.verify().await?
    } else {
        Vec::new()
    };
    if old == &next {
        let mut report = state.report(&workers);
        report.data["changed"] = false.into();
        report.text.push_str("\nSettings unchanged.");
        return Ok(report);
    }
    credentials()?;
    files::check_program()?;
    probe::preflight(&next, running.then_some(old))?;
    let current = State::read().await?;
    current.expect(old)?;
    ensure!(
        current.active == state.active && current.pid == state.pid,
        "The service state changed during the update."
    );
    files::replace(old, &next)?;
    match reload(&next, running).await {
        Ok(mut report) => {
            report.data["changed"] = true.into();
            Ok(report)
        }
        Err(error) => {
            if files::replace(&next, old).is_err() || reload(old, running).await.is_err() {
                bail!(
                    "Update failed and rollback was incomplete. Inspect the service and journal before retrying."
                );
            }
            bail!("Update failed: {error} Restored the previous unit and service state.")
        }
    }
}

async fn control(state: &State, action: &str) -> Result<Report> {
    let plan = state.managed()?;
    if matches!(action, "enable" | "start" | "restart") {
        files::check_program()?;
    }
    if matches!(action, "start" | "restart") {
        credentials()?;
    }
    systemctl(action).await?;
    if matches!(action, "start" | "restart") {
        return ready(plan).await;
    }
    let current = State::read().await?;
    current.expect(plan)?;
    let applied = match action {
        "enable" => current.enabled,
        "disable" => !current.enabled,
        "stop" => current.active == "inactive",
        _ => false,
    };
    ensure!(applied, "Unexpected service state after {action}.");
    Ok(current.report(&current.workers()?))
}

pub(super) async fn run(action: Action, json: bool, plan: Option<Plan>) -> Result<Option<Report>> {
    if let Action::Logs { lines, follow } = action {
        return journal::logs(lines, follow, json).await;
    }
    let changes = matches!(
        action,
        Action::Install { .. }
            | Action::Start
            | Action::Stop
            | Action::Restart
            | Action::Enable
            | Action::Disable
            | Action::Workers(Workers::Scale { .. })
            | Action::Scale { .. }
            | Action::Config(Config::Set(_))
    );
    if changes
        || matches!(
            action,
            Action::Verify
                | Action::Doctor
                | Action::Config(Config::Validate { .. })
                | Action::Preflight(_)
        )
    {
        ensure!(
            Uid::effective().is_root(),
            "Run this command with sudo on the Linux gateway."
        );
    }
    let _lock = changes.then(files::lock).transpose()?;
    if let Some(plan) = plan {
        if let Action::Install {
            credentials_dir, ..
        } = action
        {
            return install(&plan, &credentials_dir).await.map(Some);
        }
        preflight(&plan).await?;
        return Ok(Some(Report::new(
            format!("Preflight passed.\n{}", plan.summary()),
            plan.json(),
        )));
    }

    let state = State::read().await?;
    let report = match action {
        Action::Status => state.report(&state.workers()?),
        Action::Profile {
            ip, alternate_ip, ..
        } => Report::profile(state.managed()?, super::GatewayIps::new(ip, alternate_ip)?),
        Action::Doctor => doctor(&state).await,
        Action::Verify => {
            let mut report = state.report(&state.verify().await?);
            report.text.push_str("\nRuntime verified.");
            report
        }
        Action::Config(Config::Show) => {
            let plan = state.managed()?;
            Report::new(plan.summary(), plan.json())
        }
        Action::Config(Config::Validate { .. }) => {
            state.managed()?;
            Report::validated(credentials()?)
        }
        Action::Protocols(Protocols::List { .. }) => {
            protocols(state.managed()?.multi_port.is_some())
        }
        Action::Workers(Workers::List) => {
            state.managed()?;
            let workers = state.workers()?;
            let mut report = state.report(&workers);
            report.text = String::from("PID\tGROUP\tSTATE\n");
            for worker in workers {
                report.text.push_str(&format!(
                    "{}\t{}\t{}\n",
                    worker.pid, worker.group, worker.state
                ));
            }
            report
        }
        Action::Workers(Workers::Scale { count }) | Action::Scale { count } => {
            let current = state.managed()?;
            ensure!(
                current.multi_port.is_some() && state.active == "active",
                "Scaling requires an active unified service."
            );
            let args = PlanArgs {
                workers: Some(count),
                ..PlanArgs::default()
            };
            update(&state, build(&args, Some(current))?).await?
        }
        Action::Config(Config::Set(args)) => {
            update(&state, build(&args, Some(state.managed()?))?).await?
        }
        Action::Start => control(&state, "start").await?,
        Action::Stop => control(&state, "stop").await?,
        Action::Restart => control(&state, "restart").await?,
        Action::Enable => control(&state, "enable").await?,
        Action::Disable => control(&state, "disable").await?,
        _ => return Err(anyhow!("Unsupported service action.")),
    };
    Ok(Some(report))
}
