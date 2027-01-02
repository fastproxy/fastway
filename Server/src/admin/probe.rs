use std::{
    collections::HashSet,
    fs::{self, File, Metadata},
    io::{BufRead, BufReader, ErrorKind, Read},
    net::{IpAddr, SocketAddr},
    os::unix::fs::MetadataExt,
    path::Path,
};

use anyhow::{Context, Result, bail, ensure};

use socket2::Type;

use super::{PROGRAM, Plan};

#[derive(Debug, Eq, PartialEq, serde::Serialize)]
pub(super) struct Worker {
    pub(super) pid: u32,
    pub(super) group: String,
    pub(super) state: String,
}

const PROC: &str = "/proc";
const PROCESS: &str = "Cannot inspect the service process.";
const SOCKETS: &str = "Cannot inspect the kernel socket tables.";
const MISMATCH: &str = "Listener addresses, counts or ownership differ from the unit.";

fn read(path: &Path) -> Result<String> {
    const MAX: usize = 64 * 1024;
    let mut value = String::new();
    File::open(path)?
        .take(MAX as u64 + 1)
        .read_to_string(&mut value)?;
    ensure!(value.len() <= MAX, PROCESS);
    Ok(value)
}

fn children(root: &Path, pid: u32) -> Result<Vec<u32>> {
    ensure!(pid > 1, PROCESS);
    let raw = read(&root.join(format!("{pid}/task/{pid}/children"))).context(PROCESS)?;
    let mut ids = Vec::new();
    for value in raw.split_ascii_whitespace() {
        let id = value.parse().context(PROCESS)?;
        ensure!(
            id > 1 && id != pid && ids.len() < 64 && !ids.contains(&id),
            PROCESS
        );
        ids.push(id);
    }
    Ok(ids)
}

fn status(dir: &Path, pid: u32, parent: Option<u32>) -> Result<Worker> {
    let raw = read(&dir.join("status")).context(PROCESS)?;
    let field = |name| {
        raw.lines()
            .find_map(|line| line.strip_prefix(name))
            .map(str::trim)
            .context(PROCESS)
    };
    if let Some(parent) = parent {
        ensure!(
            field("PPid:")?.parse::<u32>().context(PROCESS)? == parent,
            PROCESS
        );
    }
    let group = match field("Name:")? {
        "fastway-https" => "primary",
        "fastway-hy2" => "hysteria2",
        "fastway-multi" => "multi",
        _ => "unknown",
    };
    let state = match field("State:")?.split_ascii_whitespace().next() {
        Some("R" | "S" | "D" | "I") => "running",
        Some("T" | "t") => "stopped",
        Some("Z") => "zombie",
        Some("X" | "x") => "dead",
        _ => "unknown",
    };
    Ok(Worker {
        pid,
        group: group.into(),
        state: state.into(),
    })
}

pub(super) fn workers(pid: u32) -> Result<Vec<Worker>> {
    worker_list(Path::new(PROC), pid)
}

fn worker_list(root: &Path, pid: u32) -> Result<Vec<Worker>> {
    let mut result = Vec::new();
    for child in children(root, pid)? {
        let dir = root.join(child.to_string());
        match status(&dir, child, Some(pid)) {
            Ok(worker) => result.push(worker),
            Err(_) if !dir.try_exists().context(PROCESS)? => continue,
            Err(error) => return Err(error),
        }
    }
    Ok(result)
}

fn descriptors(dir: &Path, program: &Metadata, command: &str) -> Result<HashSet<u64>> {
    let exe = fs::metadata(dir.join("exe")).context(PROCESS)?;
    ensure!(
        (exe.dev(), exe.ino()) == (program.dev(), program.ino()),
        "A service process uses a different executable."
    );
    ensure!(
        read(&dir.join("cmdline")).context(PROCESS)? == command,
        "The running arguments differ from the installed unit."
    );
    let mut sockets = HashSet::new();
    for (index, entry) in fs::read_dir(dir.join("fd")).context(PROCESS)?.enumerate() {
        ensure!(index < 4096, PROCESS);
        let link = match fs::read_link(entry.context(PROCESS)?.path()) {
            Ok(link) => link,
            Err(e) if e.kind() == ErrorKind::NotFound => continue,
            Err(e) => return Err(e).context(PROCESS),
        };
        if let Some(value) = link
            .to_str()
            .and_then(|s| s.strip_prefix("socket:["))
            .and_then(|s| s.strip_suffix(']'))
        {
            sockets.insert(value.parse().context(PROCESS)?);
        }
    }
    Ok(sockets)
}

#[derive(Copy, Clone, Eq, Hash, PartialEq)]
enum Endpoint {
    Tcp(u16),
    Udp(u16),
}

fn endpoints(plan: &Plan) -> Vec<(Endpoint, &'static str)> {
    let port = plan.listen.port();
    let mut entries = vec![(Endpoint::Tcp(port), "primary")];
    if let Some(multi) = plan.multi_port {
        entries.extend([
            (Endpoint::Udp(port), "hysteria2"),
            (Endpoint::Tcp(multi), "multi"),
            (Endpoint::Udp(multi), "multi"),
        ]);
    }
    entries
}

fn proc_address(raw: &str, ipv6: bool) -> Result<IpAddr> {
    // /proc/net/tcp6 and udp6 print four native-endian 32-bit words.
    ensure!(
        raw.len() == if ipv6 { 32 } else { 8 } && raw.is_ascii(),
        SOCKETS
    );
    let word = |s| {
        u32::from_str_radix(s, 16)
            .map(u32::to_ne_bytes)
            .context(SOCKETS)
    };
    if !ipv6 {
        return Ok(word(raw)?.into());
    }
    let mut address = [0; 16];
    for (i, dest) in address.chunks_exact_mut(4).enumerate() {
        dest.copy_from_slice(&word(&raw[8 * i..8 * i + 8])?);
    }
    Ok(address.into())
}

fn listeners(
    root: &Path,
    mut visit: impl FnMut(Endpoint, IpAddr, u64) -> Result<()>,
) -> Result<()> {
    for name in ["tcp", "udp", "tcp6", "udp6"] {
        let ipv6 = name.ends_with('6');
        let tcp = name.starts_with("tcp");
        let listening = if tcp { "0A" } else { "07" };
        let file = match File::open(root.join("net").join(name)) {
            Ok(file) => file,
            Err(e)
                if ipv6
                    && e.kind() == ErrorKind::NotFound
                    && !root.join("sys/net/ipv6").try_exists()? =>
            {
                continue;
            }
            Err(e) => return Err(e).context(SOCKETS),
        };
        let mut reader = BufReader::new(file.take(64 * 1024 * 1024));
        let mut line = String::new();
        reader.read_line(&mut line).context(SOCKETS)?;
        ensure!(
            line.contains("local_address") && line.contains("inode"),
            SOCKETS
        );
        loop {
            line.clear();
            if reader.read_line(&mut line).context(SOCKETS)? == 0 {
                break;
            }
            let mut fields = line.split_ascii_whitespace();
            let local = fields.nth(1).context(SOCKETS)?;
            let state = fields.nth(1).context(SOCKETS)?;
            // Connected application flows have a different state than UDP listeners.
            if state != listening {
                continue;
            }
            let inode = fields.nth(5).context(SOCKETS)?.parse().context(SOCKETS)?;
            let (addr, port) = local.split_once(':').context(SOCKETS)?;
            let port = u16::from_str_radix(port, 16).context(SOCKETS)?;
            let ip = proc_address(addr, ipv6)?;
            let endpoint = if tcp {
                Endpoint::Tcp(port)
            } else {
                Endpoint::Udp(port)
            };
            visit(endpoint, ip, inode)?;
        }
        ensure!(reader.get_ref().limit() > 0, SOCKETS);
    }
    Ok(())
}

pub(super) fn preflight(plan: &Plan, running: Option<&Plan>) -> Result<()> {
    if let Some(old) = running
        && old.listen.ip() != plan.listen.ip()
    {
        let addr = SocketAddr::new(plan.listen.ip(), 0);
        crate::listener_socket(addr, Type::STREAM)?
            .bind(&addr.into())
            .with_context(|| format!("Cannot bind the requested address {}.", addr.ip()))?;
    }
    let previous = running.map(endpoints).unwrap_or_default();
    let mut added = endpoints(plan);
    added.retain(|(endpoint, _)| !previous.iter().any(|(old, _)| old == endpoint));
    check_available(Path::new(PROC), &added)?;
    for (endpoint, _) in added {
        let (kind, port) = match endpoint {
            Endpoint::Tcp(port) => (Type::STREAM, port),
            Endpoint::Udp(port) => (Type::DGRAM, port),
        };
        let addr = SocketAddr::new(plan.listen.ip(), port);
        crate::listener_socket(addr, kind)?
            .bind(&addr.into())
            .with_context(|| format!("Cannot bind {addr}."))?;
    }
    Ok(())
}

fn check_available(root: &Path, expected: &[(Endpoint, &str)]) -> Result<()> {
    listeners(root, |endpoint, _, _| {
        if expected.iter().any(|(e, _)| *e == endpoint) {
            let (kind, port) = match endpoint {
                Endpoint::Tcp(port) => ("tcp", port),
                Endpoint::Udp(port) => ("udp", port),
            };
            bail!("Listener {kind}:{port} is in use.");
        }
        Ok(())
    })
}

pub(super) fn verify(pid: u32, plan: &Plan) -> Result<Vec<Worker>> {
    inspect(Path::new(PROC), Path::new(PROGRAM), pid, plan)
}

fn inspect(root: &Path, program: &Path, pid: u32, plan: &Plan) -> Result<Vec<Worker>> {
    let ids = children(root, pid)?;
    ensure!(
        ids.len() == plan.children(),
        "The worker count differs from the installed unit."
    );
    let program = fs::metadata(program).context(PROCESS)?;
    let command = plan.argv().join("\0") + "\0";
    let dir = root.join(pid.to_string());
    let guarded = descriptors(&dir, &program, &command)?;
    let mut workers = Vec::new();
    let mut sockets = Vec::new();
    for &child in &ids {
        let path = root.join(child.to_string());
        let worker = status(&path, child, Some(pid))?;
        ensure!(worker.state == "running", "A worker is not running.");
        sockets.push((child, descriptors(&path, &program, &command)?));
        workers.push(worker);
    }

    let expected = endpoints(plan);
    let mut required = HashSet::new();
    for &(endpoint, group) in &expected {
        if plan.multi_port.is_some() {
            let before = required.len();
            required.extend(
                workers
                    .iter()
                    .filter(|w| w.group == group)
                    .map(|w| (w.pid, endpoint)),
            );
            ensure!(
                required.len() - before == plan.workers,
                "Worker groups differ from the unit."
            );
        } else {
            required.insert((pid, endpoint));
        }
    }
    let mut seen = HashSet::new();
    listeners(root, |endpoint, ip, inode| {
        let mut owners = sockets.iter().filter(|(_, fds)| fds.contains(&inode));
        let owner = owners.next().map(|(pid, _)| *pid);
        if !guarded.contains(&inode)
            && owner.is_none()
            && !expected.iter().any(|(e, _)| *e == endpoint)
        {
            return Ok(());
        }
        ensure!(
            ip == plan.listen.ip()
                && guarded.contains(&inode)
                && seen.insert(inode)
                && owners.next().is_none(),
            MISMATCH
        );
        ensure!(required.remove(&(owner.unwrap_or(pid), endpoint)), MISMATCH);
        Ok(())
    })?;
    ensure!(required.is_empty(), MISMATCH);
    ensure!(
        status(&dir, pid, None)?.state == "running" && worker_list(root, pid)? == workers,
        "The service process stopped or changed during verification."
    );
    Ok(workers)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{env, os::unix::fs::symlink, path::PathBuf};

    struct Fixture(PathBuf);

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    const HEADER: &str = "sl local_address rem_address st tx_queue rx_queue tr tm->when retrnsmt uid timeout inode\n";
    const TCP: &str = "0: 0100007F:01BB 00000000:0000 0A 0:0 0:0 0 0 0 101\n";
    const MULTI: &str = "1: 0100007F:20FB 00000000:0000 0A 0:0 0:0 0 0 0 103\n";
    const UDP: &str = "0: 0100007F:01BB 00000000:0000 07 0:0 0:0 0 0 0 102\n1: 0100007F:20FB 00000000:0000 07 0:0 0:0 0 0 0 104\n";
    const RELAY: &str = "2: 0100007F:C001 0100007F:C002 01 0:0 0:0 0 0 0 105\n";

    fn fixture(unified: bool) -> Result<(Fixture, Plan)> {
        let root = env::temp_dir().join(format!("fastway-proc-{}-{unified}", std::process::id()));
        fs::create_dir(&root)?;
        let fixture = Fixture(root);
        let root = &fixture.0;
        let plan = Plan {
            listen: "127.0.0.1:443".parse()?,
            multi_port: unified.then_some(8443),
            workers: 1,
            udp_ports: Some("443".into()),
        };
        fs::create_dir(root.join("net"))?;
        for table in ["tcp6", "udp6"] {
            fs::write(root.join("net").join(table), HEADER)?;
        }
        fs::write(
            root.join("net/tcp"),
            format!("{HEADER}{TCP}{}", if unified { MULTI } else { "" }),
        )?;
        fs::write(
            root.join("net/udp"),
            format!("{HEADER}{RELAY}{}", if unified { UDP } else { "" }),
        )?;
        fs::write(root.join("program"), "")?;
        fs::create_dir_all(root.join("10/task/10"))?;
        fs::write(
            root.join("10/task/10/children"),
            if unified { "11 12 13 " } else { "" },
        )?;
        let main: &[u32] = if unified {
            &[101, 102, 103, 104]
        } else {
            &[101, 105]
        };
        for (pid, name, fds) in [
            (10, "server", main),
            (11, "fastway-https", &[101, 105]),
            (12, "fastway-hy2", &[102]),
            (13, "fastway-multi", &[103, 104]),
        ] {
            let dir = root.join(pid.to_string());
            fs::create_dir_all(dir.join("fd"))?;
            fs::hard_link(root.join("program"), dir.join("exe"))?;
            fs::write(dir.join("cmdline"), plan.argv().join("\0") + "\0")?;
            fs::write(
                dir.join("status"),
                format!("Name:\t{name}\nState:\tS (sleeping)\nPPid:\t10\n"),
            )?;
            for fd in fds {
                symlink(format!("socket:[{fd}]"), dir.join(format!("fd/{fd}")))?;
            }
        }
        Ok((fixture, plan))
    }

    #[test]
    fn checks_every_worker_and_its_guarded_listener() -> Result<()> {
        let (fixture, plan) = fixture(true)?;
        let root = &fixture.0;
        let verify = || inspect(root, &root.join("program"), 10, &plan);
        let workers = verify()?;
        assert_eq!(
            workers.iter().map(|w| w.group.as_str()).collect::<Vec<_>>(),
            ["primary", "hysteria2", "multi"]
        );
        assert!(check_available(root, &endpoints(&plan)).is_err());
        symlink("socket:[101]", root.join("12/fd/101"))?;
        assert!(verify().is_err());
        fs::remove_file(root.join("12/fd/101"))?;
        fs::remove_file(root.join("12/exe"))?;
        fs::write(root.join("12/exe"), "")?;
        assert!(verify().is_err());
        fs::remove_file(root.join("12/exe"))?;
        fs::hard_link(root.join("program"), root.join("12/exe"))?;
        verify()?;
        fs::write(
            root.join("12/status"),
            "Name:\tfastway-hy2\nState:\tT (stopped)\nPPid:\t10\n",
        )?;
        assert_eq!(worker_list(root, 10)?[1].state, "stopped");
        assert!(verify().is_err());
        fs::remove_dir_all(root.join("12"))?;
        assert_eq!(worker_list(root, 10)?.len(), 2);
        assert!(verify().is_err());
        Ok(())
    }

    #[test]
    fn distinguishes_connected_flows_from_extra_or_misbound_listeners() -> Result<()> {
        let (fixture, mut plan) = fixture(false)?;
        let root = &fixture.0;
        let verify = |plan: &Plan| inspect(root, &root.join("program"), 10, plan);
        assert!(verify(&plan)?.is_empty());
        fs::write(
            root.join("net/tcp"),
            format!("{HEADER}{}", TCP.replace("0100007F", "00000000")),
        )?;
        assert!(verify(&plan).is_err());
        fs::write(root.join("net/tcp"), HEADER)?;
        check_available(root, &endpoints(&plan))?;
        fs::write(
            root.join("net/tcp6"),
            format!(
                "{HEADER}{}",
                TCP.replace("0100007F", "00000000000000000000000001000000")
            ),
        )?;
        assert!(check_available(root, &endpoints(&plan)).is_err());
        let ipv6 = Plan {
            listen: "[::1]:443".parse()?,
            ..plan.clone()
        };
        fs::write(root.join("10/cmdline"), ipv6.argv().join("\0") + "\0")?;
        verify(&ipv6)?;
        let wrong = Plan {
            listen: "[::]:443".parse()?,
            ..plan.clone()
        };
        fs::write(root.join("10/cmdline"), wrong.argv().join("\0") + "\0")?;
        assert!(verify(&wrong).is_err());
        fs::write(root.join("10/cmdline"), plan.argv().join("\0") + "\0")?;
        fs::write(root.join("net/tcp"), format!("{HEADER}{TCP}"))?;
        assert!(verify(&plan).is_err());
        fs::write(root.join("net/tcp6"), HEADER)?;
        fs::write(
            root.join("net/udp"),
            format!("{HEADER}{}", RELAY.replace(" 01 ", " 07 ")),
        )?;
        assert!(verify(&plan).is_err());
        fs::write(root.join("net/udp"), HEADER)?;
        verify(&plan)?;
        plan.udp_ports = None;
        assert!(verify(&plan).is_err());
        Ok(())
    }
}
