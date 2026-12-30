use super::TunnelExit;
use std::{process::Command, time::Duration};

const CAPTURE: [(&str, &str); 4] = [
    ("-inet", "0.0.0.0/1"),
    ("-inet", "128.0.0.0/1"),
    ("-inet6", "::/1"),
    ("-inet6", "8000::/1"),
];

pub fn install(interface: &str) -> Result<(), TunnelExit> {
    for (family, prefix) in CAPTURE {
        super::service::route(&["add", family, "-net", prefix, "-interface", interface])
            .map_err(|_| TunnelExit::RouteInstall)?;
    }
    verify(interface)
}

fn verify(interface: &str) -> Result<(), TunnelExit> {
    let output = Command::new("/usr/sbin/netstat")
        .env_clear()
        .arg("-rn")
        .output()
        .map_err(|_| TunnelExit::RouteRead)?;
    if !output.status.success() || !output.stderr.is_empty() {
        return Err(TunnelExit::RouteRead);
    }
    check_table(&String::from_utf8_lossy(&output.stdout), interface)
}

fn check_table(table: &str, interface: &str) -> Result<(), TunnelExit> {
    let mut found = [false; CAPTURE.len()];
    for line in table.lines() {
        let mut fields = line.split_whitespace();
        // Darwin abbreviates the zero octets of an IPv4 network.
        let index = match fields.next() {
            Some("0/1" | "0.0/1" | "0.0.0/1" | "0.0.0.0/1") => 0,
            Some("128/1" | "128.0/1" | "128.0.0/1" | "128.0.0.0/1") => 1,
            Some("::/1") => 2,
            Some("8000::/1") => 3,
            _ => continue,
        };
        let Some(flags) = fields.nth(1) else { continue };
        // Ignore interface-scoped and down routes. A competing unscoped
        // route, reject, or blackhole cannot satisfy the capture contract.
        if !flags.contains('U') || flags.contains('I') {
            continue;
        }
        if flags.contains(['R', 'B']) || fields.next() != Some(interface) {
            return Err(TunnelExit::RouteConflict);
        }
        found[index] = true;
    }
    if found.contains(&false) {
        return Err(TunnelExit::RouteMissing);
    }
    Ok(())
}

pub async fn monitor(interface: String) -> TunnelExit {
    loop {
        tokio::time::sleep(Duration::from_secs(10)).await;
        let name = interface.clone();
        match tokio::task::spawn_blocking(move || verify(&name)).await {
            Ok(Ok(())) => {}
            Ok(Err(cause)) => return cause,
            Err(_) => return TunnelExit::RouteRead,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TABLE: &str = "Destination Gateway Flags Netif Expire
default 192.0.2.1 UGScg en0
0/1 link#20 UScg utun7
128.0/1 link#20 USc utun7
::/1 link#20 UScg utun7
8000::/1 link#20 USc utun7";

    #[test]
    fn exact_dual_stack_routes_are_required() {
        check_table(TABLE, "utun7").unwrap();
        check_table(
            &TABLE
                .replace("\n0/1 ", "\n0.0.0.0/1 ")
                .replace("128.0/1", "128.0.0.0/1"),
            "utun7",
        )
        .unwrap();
        for line in TABLE.lines().skip(2) {
            assert_eq!(
                check_table(&TABLE.replace(line, ""), "utun7"),
                Err(TunnelExit::RouteMissing)
            );
            assert_eq!(
                check_table(
                    &TABLE.replace(line, &line.replace("utun7", "utun17")),
                    "utun7"
                ),
                Err(TunnelExit::RouteConflict)
            );
        }
    }

    #[test]
    fn scoped_or_unusable_routes_never_substitute_for_capture() {
        for flags in ["USIc", "Sc", "UR", "UB"] {
            assert!(check_table(&TABLE.replace("UScg", flags), "utun7").is_err());
        }
        assert!(check_table(&format!("{TABLE}\n0/1 link#2 USc utun1"), "utun7").is_err());
        assert!(check_table(&TABLE.replace("::/1 ", "::/12 "), "utun7").is_err());
    }
}
