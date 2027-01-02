#![cfg(target_os = "linux")]

use std::{
    env, fs,
    io::{BufRead, BufReader},
    net::TcpListener,
    os::unix::fs::{DirBuilderExt, PermissionsExt, symlink},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

use nix::{
    sys::signal::{Signal, kill},
    unistd::{Pid, Uid},
};
use serde_json::{Value, json};

const UNIT: &str = "/etc/systemd/system/fastway-server.service";
const PROGRAM: &str = "/usr/local/bin/fastway-server";
const CONFIG: &str = "/etc/fastway-server";
const INSTALL: &str = "install --credentials-dir pair/server --listen 127.0.0.1:1443 --unified --workers 2 --multi-port 18443";

struct Gateway {
    binary: PathBuf,
    dir: PathBuf,
}

impl Gateway {
    fn command(&self, args: &str) -> Command {
        let mut command = Command::new(&self.binary);
        command
            .env_clear()
            .env("PATH", "/nonexistent")
            .current_dir(&self.dir)
            .args(args.split_ascii_whitespace())
            .arg("--json");
        command
    }

    fn run(&self, args: &str, code: i32) -> Value {
        let output = self.command(args).output().unwrap();
        assert!(output.stderr.is_empty(), "{args}");
        let stdout = String::from_utf8(output.stdout).unwrap();
        assert!(!stdout.contains("-----BEGIN"), "{args} exposed PEM data");
        let report: Value = serde_json::from_str(&stdout).unwrap();
        assert_eq!(output.status.code(), Some(code), "{args} {report}");
        assert_eq!(report["ok"], code == 0, "{args} {report}");
        if code != 0 {
            assert!(report["error"].is_string());
        }
        report
    }

    fn ok(&self, args: &str) -> Value {
        self.run(args, 0)
    }
}

fn systemctl(action: &str) {
    let mut cmd = Command::new("/usr/bin/systemctl");
    cmd.arg(action);
    if action != "daemon-reload" {
        cmd.arg("fastway-server.service");
    }
    assert!(cmd.status().unwrap().success());
}

fn seize_new_port(port: u16) -> TcpListener {
    let deadline = Instant::now() + Duration::from_secs(5);
    let option = format!("--multi-port {port} ");
    while Instant::now() < deadline {
        if fs::read_to_string(UNIT).is_ok_and(|s| s.contains(&option)) {
            return TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, port)).unwrap();
        }
        thread::sleep(Duration::from_millis(1));
    }
    panic!("new unit never appeared");
}

#[test]
#[ignore = "installs a service, only run inside a fresh disposable Linux VM with systemd and no NIC"]
fn managed_gateway() {
    assert_eq!(env::var("FASTWAY_DISPOSABLE_VM").as_deref(), Ok("1"));
    assert!(Uid::effective().is_root());
    assert!(Path::new("/run/systemd/system").is_dir());
    let links: Vec<_> = fs::read_dir("/sys/class/net")
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(links, ["lo"]);
    for path in [PROGRAM, CONFIG, UNIT, &format!("{UNIT}.d")] {
        assert!(
            fs::symlink_metadata(path).is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
        );
    }
    let binary = env::var_os("FASTWAY_SERVER_EXECUTABLE")
        .unwrap_or_else(|| env!("CARGO_BIN_EXE_fastway-server").into());
    let dir = env::temp_dir().join(format!("gateway-test-{:016x}", rand::random::<u64>()));
    fs::DirBuilder::new().mode(0o700).create(&dir).unwrap();
    let gateway = Gateway {
        binary: fs::canonicalize(binary).unwrap(),
        dir,
    };
    assert_eq!(gateway.ok("status")["load_state"], "not-found");
    gateway.run("doctor", 1);
    gateway.ok("preflight --unified --listen 127.0.0.1:1443 --multi-port 18443");
    gateway.ok("identity request --out device");
    gateway.ok("identity issue --ip 127.0.0.1 --alternate-ip ::1 --client-csr device/client.csr --out pair");
    let key = gateway.dir.join("pair/server/server.key");
    let saved = key.with_extension("saved");
    fs::rename(&key, &saved).unwrap();
    symlink(&saved, &key).unwrap();
    gateway.run(INSTALL, 1);
    assert!(
        !Path::new(CONFIG).exists() && !Path::new(PROGRAM).exists() && !Path::new(UNIT).exists()
    );
    fs::rename(saved, &key).unwrap();

    let blocker = thread::spawn(|| seize_new_port(18443));
    gateway.run(INSTALL, 1);
    drop(blocker.join().unwrap());
    assert!(key.is_file());
    assert!(
        !Path::new(CONFIG).exists() && !Path::new(PROGRAM).exists() && !Path::new(UNIT).exists()
    );
    assert_eq!(gateway.ok("status")["load_state"], "not-found");

    let initial = gateway.ok(INSTALL);
    assert_eq!(initial["enabled"], true);
    assert_eq!(initial["state"], "active");
    assert_eq!(initial["workers"].as_array().unwrap().len(), 6);
    assert_eq!(
        fs::metadata(format!("{CONFIG}/server.key"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o400
    );
    gateway.run(INSTALL, 1);
    let installed = Gateway {
        binary: PROGRAM.into(),
        dir: gateway.dir,
    };
    let pid = initial["main_pid"].clone();
    installed.ok("config validate");
    let doctor = installed.ok("doctor");
    assert_eq!(doctor["checks"]["runtime"], "OK");
    assert!(doctor["valid_for"]["server_seconds"].as_u64().unwrap() > 0);
    let lock = fs::File::open("/run/fastway-server-admin.lock").unwrap();
    lock.try_lock().unwrap();
    installed.run("workers scale 3", 1);
    drop(lock);
    let ca = Path::new(CONFIG).join("client-ca.crt");
    let saved = fs::read(&ca).unwrap();
    fs::write(
        &ca,
        fs::read(installed.dir.join("pair/client/server-ca.crt")).unwrap(),
    )
    .unwrap();
    let stale = installed.run("doctor", 1);
    assert_eq!(stale["checks"]["credentials"], "OK");
    assert_ne!(stale["checks"]["runtime"], "OK");
    fs::write(&ca, saved).unwrap();
    assert_eq!(
        installed.ok("protocols list --installed")["protocols"]
            .as_array()
            .unwrap()
            .len(),
        21
    );
    assert_eq!(installed.ok("workers list")["workers"], initial["workers"]);
    assert_eq!(installed.ok("workers scale 2")["changed"], false);
    installed.run("config set --multi-port 1443", 2);
    let busy = TcpListener::bind("127.0.0.1:18444").unwrap();
    installed.run("config set --multi-port 18444", 1);
    drop(busy);
    assert_eq!(installed.ok("verify")["main_pid"], pid);

    let old = fs::read(UNIT).unwrap();
    let blocker = thread::spawn(|| seize_new_port(18444));
    let failure = installed.run("config set --multi-port 18444", 1);
    drop(blocker.join().unwrap());
    assert!(
        failure["error"].as_str().unwrap().contains("Restored"),
        "{failure}"
    );
    assert_eq!(fs::read(UNIT).unwrap(), old);
    assert_eq!(installed.ok("verify")["multi_port"], 18443);
    systemctl("reset-failed");

    let scaled = installed.ok("workers scale 3");
    assert_eq!(
        scaled["running_workers"],
        json!({"primary":3,"hysteria2":3,"multi":3})
    );
    assert_eq!(installed.ok("disable")["state"], "active");
    assert_eq!(installed.ok("enable")["enabled"], true);
    assert_eq!(installed.ok("stop")["state"], "inactive");
    installed.run("doctor", 1);
    installed.run("verify", 1);
    let stopped = installed.ok("config set --https-only --udp-ports 443");
    assert_eq!(stopped["state"], "inactive");
    assert_eq!(stopped["mode"], "legacy");
    assert_eq!(
        installed.ok("protocols list --installed")["protocols"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    let profile = installed.ok("profile 127.0.0.1 --installed");
    assert!(
        profile["profile"]
            .as_str()
            .unwrap()
            .contains("port: 1443, network: h2, udp: true")
    );
    installed.ok("start");
    installed.ok("restart");
    installed.ok("config set --unified --workers 2 --no-udp");
    assert_eq!(installed.ok("config show")["udp_ports"], Value::Null);
    installed.ok("config set --listen [::]:1443");
    assert_eq!(installed.ok("verify")["listen"], "[::]:1443");
    for listener in [
        "127.0.0.1:1443",
        "[::1]:1443",
        "127.0.0.1:18443",
        "[::1]:18443",
    ] {
        std::net::TcpStream::connect(listener).unwrap();
    }
    installed.ok("config set --listen 127.0.0.1:1443");
    installed.ok("verify");

    assert_eq!(
        installed.ok("logs --lines 2")["logs"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    let mut follow = installed
        .command("logs --follow -n 1")
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut line = String::new();
    BufReader::new(follow.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    let event: Value = serde_json::from_str(&line).unwrap();
    assert!(event["entry"]["message"].is_string());
    kill(Pid::from_raw(follow.id() as i32), Signal::SIGTERM).unwrap();
    assert!(follow.wait().unwrap().success());

    let dropins = PathBuf::from(format!("{UNIT}.d"));
    fs::create_dir(&dropins).unwrap();
    fs::write(dropins.join("user.conf"), "[Service]\nRestartSec=7\n").unwrap();
    systemctl("daemon-reload");
    assert_eq!(installed.ok("status")["managed"], false);
    let before = fs::read(UNIT).unwrap();
    installed.run("workers scale 4", 1);
    installed.run("config set --https-only", 1);
    assert_eq!(fs::read(UNIT).unwrap(), before);
}
