//! Socket-activated macOS service. The privileged supervisor owns the scoped
//! routes; the packet worker drops to the authenticated user's uid and gid.
use std::{
    ffi::CString,
    io::{self, Read, Write},
    mem::{MaybeUninit, size_of},
    net::{IpAddr, Shutdown},
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::{
            fs::MetadataExt,
            net::{UnixListener, UnixStream},
        },
    },
    process::{Command, Stdio},
    time::Duration,
};

pub const SOCKET: &str = "/var/run/com.aiomni.fastway.tun.sock";
const HELPER: &str = "/Library/PrivilegedHelperTools/com.aiomni.fastway.tun";

unsafe extern "C" {
    fn launch_activate_socket(
        name: *const libc::c_char,
        fds: *mut *mut libc::c_int,
        count: *mut usize,
    ) -> libc::c_int;
}

fn listener() -> io::Result<UnixListener> {
    let mut fds = std::ptr::null_mut();
    let mut count = 0;
    let code = unsafe { launch_activate_socket(c"Listener".as_ptr(), &mut fds, &mut count) };
    if code != 0 {
        return Err(io::Error::from_raw_os_error(code));
    }
    if count != 1 {
        return Err(io::Error::other("expected one launchd socket"));
    }
    let socket = unsafe { UnixListener::from_raw_fd(*fds) };
    unsafe { libc::free(fds.cast()) };
    socket.set_nonblocking(false)?;
    Ok(socket)
}

fn credentials(stream: &UnixStream) -> io::Result<(u32, u32)> {
    let (mut uid, mut gid) = (0, 0);
    if unsafe { libc::getpeereid(stream.as_raw_fd(), &mut uid, &mut gid) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok((uid, gid))
}

fn process_info(pid: i32) -> io::Result<libc::proc_bsdinfo> {
    let mut info = MaybeUninit::<libc::proc_bsdinfo>::uninit();
    let size = size_of::<libc::proc_bsdinfo>() as i32;
    let n = unsafe {
        libc::proc_pidinfo(
            pid,
            libc::PROC_PIDTBSDINFO,
            0,
            info.as_mut_ptr().cast(),
            size,
        )
    };
    if pid <= 1 || n != size {
        return Err(io::Error::other("invalid session process"));
    }
    Ok(unsafe { info.assume_init() })
}

fn peer_pid(socket: &UnixStream) -> io::Result<i32> {
    let mut pid: i32 = 0;
    let mut len = size_of::<i32>() as libc::socklen_t;
    if unsafe {
        libc::getsockopt(
            socket.as_raw_fd(),
            libc::SOL_LOCAL,
            libc::LOCAL_PEERPID,
            (&mut pid as *mut i32).cast(),
            &mut len,
        )
    } != 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(pid)
}

pub(super) fn route(args: &[&str]) -> io::Result<String> {
    let out = Command::new("/sbin/route")
        .env_clear()
        .arg("-n")
        .args(args)
        .output()?;
    // BSD route sometimes reports routing-socket errors with exit status 0.
    if !out.status.success() || !out.stderr.is_empty() {
        return Err(io::Error::other(
            String::from_utf8_lossy(&out.stderr).trim().to_owned(),
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

fn field<'a>(output: &'a str, name: &str) -> Option<&'a str> {
    output
        .lines()
        .find_map(|line| line.trim().strip_prefix(name).map(str::trim))
}

struct Gateway {
    family: &'static str,
    net: &'static str,
    iface: String,
    addr: String,
    owned: bool,
}

impl Gateway {
    fn discover(family: &'static str, net: &'static str) -> io::Result<Self> {
        let output = route(&["get", family, "default"])?;
        let iface = field(&output, "interface:").unwrap_or("");
        let addr = field(&output, "gateway:").unwrap_or("");
        let address = addr.split('%').next().unwrap_or("").parse::<IpAddr>();
        let valid_device =
            CString::new(iface).is_ok_and(|s| unsafe { libc::if_nametoindex(s.as_ptr()) != 0 });
        if !valid_device
            || iface.starts_with("utun")
            || !address.is_ok_and(|a| a.is_ipv4() == (family == "-inet"))
        {
            return Err(io::Error::other("no physical default gateway"));
        }
        Ok(Self {
            family,
            net,
            iface: iface.into(),
            addr: addr.into(),
            owned: false,
        })
    }

    fn installed(&self) -> bool {
        route(&[
            "get",
            self.family,
            "-net",
            self.net,
            "-ifscope",
            &self.iface,
        ])
        .is_ok_and(|out| {
            field(&out, "interface:") == Some(self.iface.as_str())
                && field(&out, "gateway:") == Some(self.addr.as_str())
                && field(&out, "flags:").is_some_and(|flags| flags.contains("IFSCOPE"))
        })
    }

    fn install(&mut self) -> io::Result<()> {
        if self.installed() {
            return Ok(());
        }
        route(&[
            "add",
            self.family,
            "-net",
            self.net,
            "-ifscope",
            &self.iface,
            &self.addr,
        ])?;
        self.owned = true;
        if !self.installed() {
            return Err(io::Error::other("physical egress route was not applied"));
        }
        Ok(())
    }
}

impl Drop for Gateway {
    fn drop(&mut self) {
        if self.owned && self.installed() {
            let _ = route(&[
                "delete",
                self.family,
                "-net",
                self.net,
                "-ifscope",
                &self.iface,
                &self.addr,
            ]);
        }
    }
}

fn handle(stream: &mut UnixStream, owner: u32) -> io::Result<()> {
    let (uid, gid) = credentials(stream)?;
    if uid != owner || uid == 0 || gid == 0 || std::fs::metadata("/dev/console")?.uid() != uid {
        return Err(io::Error::other("not the authorized console user"));
    }
    stream.set_read_timeout(Some(Duration::from_secs(2)))?;
    let mut request = [0; 10];
    stream.read_exact(&mut request)?;
    if request == [0; 10] {
        return stream.write_all(b"fastway-tun/1");
    }
    let pid = i32::from_be_bytes(request[..4].try_into().unwrap());
    let port = u16::from_be_bytes(request[4..6].try_into().unwrap());
    let lease = i32::from_be_bytes(request[6..].try_into().unwrap());
    let parent = process_info(peer_pid(stream)?)?.pbi_ppid;
    for child in [pid, lease] {
        let info = process_info(child)?;
        if info.pbi_uid != uid || info.pbi_ppid != parent || port == 0 {
            return Err(io::Error::other("invalid Fastway session"));
        }
    }
    // Verify the destination is a listener owned by the session's engine.
    let endpoint = format!("127.0.0.1:{port}");
    let listen = Command::new("/usr/sbin/lsof")
        .env_clear()
        .args([
            "-nP",
            "-a",
            "-p",
            &pid.to_string(),
            &format!("-iTCP@{endpoint}"),
            "-sTCP:LISTEN",
            "-Fn",
        ])
        .output()?;
    if !listen.status.success()
        || !String::from_utf8_lossy(&listen.stdout)
            .lines()
            .any(|name| name.strip_prefix('n') == Some(&endpoint))
    {
        return Err(io::Error::other(
            "proxy port does not belong to the session engine",
        ));
    }
    let mut v4 = Gateway::discover("-inet", "0.0.0.0/0")?;
    let mut v6 = Gateway::discover("-inet6", "::/0")
        .ok()
        .filter(|gw| gw.iface == v4.iface);
    v4.install()?;
    if let Some(gw) = &mut v6 {
        gw.install()?;
    }
    let out = Command::new(HELPER)
        .env_clear()
        .current_dir("/")
        .args([
            pid.to_string(),
            port.to_string(),
            uid.to_string(),
            gid.to_string(),
            lease.to_string(),
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .output()?;
    if !out.status.success() {
        return Err(io::Error::other(
            String::from_utf8_lossy(&out.stderr).trim().to_string(),
        ));
    }
    Ok(())
}

pub fn serve(owner: u32) -> io::Result<()> {
    if unsafe { libc::geteuid() } != 0 || owner == 0 {
        return Err(io::Error::other("invalid service owner"));
    }
    let socket = listener()?;
    for client in socket.incoming() {
        let mut client = client?;
        if let Err(err) = handle(&mut client, owner) {
            let _ = writeln!(client, "{err}");
        }
    }
    Ok(())
}

fn trusted_socket() -> io::Result<UnixStream> {
    let stream = UnixStream::connect(SOCKET)?;
    if credentials(&stream)?.0 != 0 {
        return Err(io::Error::other("untrusted TUN service"));
    }
    Ok(stream)
}

pub fn check() -> io::Result<()> {
    let mut stream = trusted_socket()?;
    stream.set_read_timeout(Some(Duration::from_secs(3)))?;
    stream.write_all(&[0; 10])?;
    let mut reply = [0; 13];
    stream.read_exact(&mut reply)?;
    if &reply != b"fastway-tun/1" {
        return Err(io::Error::other("unexpected TUN service version"));
    }
    Ok(())
}

pub fn connect(pid: i32, port: u16, lease: i32) -> io::Result<()> {
    let mut stream = trusted_socket()?;
    stream.write_all(&pid.to_be_bytes())?;
    stream.write_all(&port.to_be_bytes())?;
    stream.write_all(&lease.to_be_bytes())?;
    stream.shutdown(Shutdown::Write)?;
    let mut reason = String::new();
    stream.take(1024).read_to_string(&mut reason)?;
    if !reason.is_empty() {
        return Err(io::Error::other(reason.trim().to_owned()));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mismatched_account_cannot_start_session() {
        let (_client, mut server) = UnixStream::pair().unwrap();
        let other = unsafe { libc::getuid() }.wrapping_add(1);
        assert!(handle(&mut server, other).is_err());
    }
}
