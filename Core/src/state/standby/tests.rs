use super::*;
use crate::config::CompiledProfile;
use std::{
    fs,
    os::unix::fs::{PermissionsExt, symlink},
};

#[test]
fn policy_is_pinned_to_one_inline_private_node_and_one_or_two_distinct_indices() {
    let key = "1a".repeat(32);
    let profile = format!(
        "proxies: [{{name: Private, type: fastway-mtls, server: 127.0.0.1, port: 443}}]
x-fastway-standby: {{cache: {key}, sha256: {key}, until: 123, indices: [4, 0]}}"
    );
    let valid = |yaml: &str| CompiledProfile::parse(yaml.as_bytes()).is_ok();
    assert!(valid(&profile));
    assert!(valid(&profile.replace("[4, 0]", "[4]")));
    for invalid in ["[]", "[0, 0]", "[1, 2, 3]", "[-1]"] {
        assert!(!valid(&profile.replace("[4, 0]", invalid)));
    }
    assert!(!valid(&profile.replace("fastway-mtls", "http")));
    assert!(!valid(&profile.replace("until: 123", "until: 0")));
    assert!(!valid(&format!(
        "{profile}\nproxy-providers: {{p: {{type: file, path: nodes.yml}}}}"
    )));
    assert!(!valid(&profile.replace(&key, &key.to_uppercase())));
    assert!(!valid(&profile.replacen(&key, "../nodes", 1)));
    assert!(!valid(&profile.replace("until:", "url: ignored, until:")));
}

#[test]
fn backup_destination_must_be_an_unambiguous_public_web_host() -> Result<()> {
    for host in ["1.1.1.1", "Example.COM.", "xn--bcher-kva.de"] {
        assert!(eligible(&Destination::new(host, 80)?));
        assert!(public_target(&Destination::new(host, 8080)?));
        assert!(!eligible(&Destination::new(host, 8080)?));
    }
    for host in [
        "0.1.2.3",
        "127.0.0.1",
        "100.64.0.1",
        "10.0.0.1",
        "172.16.0.1",
        "192.168.1.1",
        "192.0.2.1",
        "198.18.0.1",
        "224.0.0.1",
        "169.254.169.254",
        "::1",
        "::ffff:1.1.1.1",
        "127.1",
        "0177.00.00.01",
        "0x7f.0x01",
        "single",
        "bad..com",
        "under_score.com",
        "-bad.com",
        "bad-.com",
        "[host.com]",
        "host.com..",
        "x.localhost",
        "x.home.arpa",
        "x.INTERNAL.",
        "x.lan",
        "x.test",
        "x.example",
        "x.invalid",
        "x.onion",
        &format!("{}.com", "a".repeat(64)),
    ] {
        assert!(!public_target(&Destination::new(host, 8080)?), "{host}");
        assert!(!eligible(&Destination::new(host, 443)?), "{host}");
    }
    Ok(())
}

#[tokio::test]
async fn only_the_exact_private_cache_and_selected_nodes_can_be_used() -> Result<()> {
    let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
    fs::create_dir(&dir)?;
    let until = UNIX_EPOCH.elapsed()?.as_secs() + 60;
    let data = format!(
        "# Fastway-Usage: {{\"Upload\":0,\"Download\":0,\"Total\":0,\"Expire\":{until}}}
proxies:
  - {{name: first, type: http, server: 127.0.0.1, port: 1}}
  - {{name: secret, type: http, server: 127.0.0.1, port: 2}}
  - {{name: private, type: fastway-mtls, server: 127.0.0.1, port: 3}}
rules: ['MATCH,DIRECT']
proxy-providers: {{ignored: {{type: file, path: ignored}}}}
"
    );
    let mut policy = StandbyPolicy {
        cache: "ab".repeat(32),
        sha256: format!("{:x}", Sha256::digest(data.as_bytes())),
        until: until + 10,
        indices: vec![1, 0],
    };
    let path = dir.join(format!("{}.yaml", policy.cache));
    let load = |policy: &StandbyPolicy| Standby::load(policy, &dir);
    assert_eq!(load(&policy).status().state, "unavailable");
    fs::write(&path, &data)?;
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
    let ready = load(&policy);
    assert_eq!(ready.status().state, "ready");
    assert_eq!(ready.status().until, until);
    assert_eq!(ready.nodes[0].endpoint.1, 2);
    assert_eq!(ready.nodes[1].endpoint.1, 1);
    assert_eq!(&*ready.nodes[0].key.name, "Standby 1");
    for index in [2, 3] {
        policy.indices[1] = index;
        assert_eq!(load(&policy).status().state, "unavailable");
    }
    policy.indices.pop();
    policy.until = 1;
    assert_eq!(load(&policy).status().state, "expired");
    policy.until = until;
    fs::write(&path, data.replace("Upload\":0", "Upload\":1"))?;
    assert_eq!(load(&policy).status().state, "unavailable");
    fs::write(&path, &data)?;
    fs::set_permissions(&path, fs::Permissions::from_mode(0o640))?;
    assert_eq!(load(&policy).status().state, "unavailable");
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
    fs::rename(&path, dir.join("original"))?;
    symlink("original", &path)?;
    assert_eq!(load(&policy).status().state, "unavailable");
    fs::remove_dir_all(&dir)?;
    Ok(())
}

#[tokio::test]
async fn refused_primary_uses_ordered_backups_and_lease_tracks_live_streams() -> Result<()> {
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::{TcpListener, TcpSocket},
    };
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let closed = TcpSocket::new_v4()?;
    closed.bind("127.0.0.1:0".parse()?)?;
    let peer = |port: u16| {
        let node = serde_json::from_value(serde_json::json!({
            "name": "fixture", "type": "http", "server": "127.0.0.1", "port": port
        }))
        .unwrap();
        Entry::new(&node, None)
    };
    let port = closed.local_addr()?.port();
    drop(closed);
    let mut primary = peer(port);
    Arc::get_mut(&mut primary).unwrap().connector = Some(Connector::refused_primary(port)?);
    let standby = Arc::new(Standby {
        nodes: vec![peer(port), peer(listener.local_addr()?.port())],
        until: UNIX_EPOCH.elapsed()?.as_secs() + 2,
        active: AtomicUsize::new(0),
    });
    let egress = crate::egress::configure(None)?;
    for target in [
        Destination::new("example.com", 22)?,
        Destination::new("::1", 443)?,
    ] {
        let mut attempt = Attempt::default();
        let result = Standby::connect_for_user_request(
            Some(&standby),
            &primary,
            &target,
            &egress,
            &mut attempt,
        )
        .await;
        assert!(result.is_err());
        assert_eq!(
            attempt.failure,
            Some(crate::outbound::MtlsFailure::Unavailable)
        );
        assert!(!attempt.waited);
    }
    let destination = Destination::new("example.com", 443)?;
    let mut attempt = Attempt::default();
    let open = Standby::connect_for_user_request(
        Some(&standby),
        &primary,
        &destination,
        &egress,
        &mut attempt,
    );
    let accept = async {
        let (mut socket, _) = listener.accept().await?;
        let expected = b"CONNECT example.com:443 ";
        let mut request = [0; 24];
        socket.read_exact(&mut request).await?;
        assert_eq!(&request, expected);
        socket.write_all(b"HTTP/1.1 200 OK\r\n\r\n").await?;
        Ok::<_, io::Error>(socket)
    };
    let (opened, peer) =
        timeout(Duration::from_secs(1), async { tokio::join!(open, accept) }).await?;
    let _peer = peer?;
    let (picked, stream, lease) = opened?;
    let lease = lease.unwrap();
    assert!(matches!(
        attempt.failure,
        Some(crate::outbound::MtlsFailure::Tcp(_))
    ));
    assert!(!attempt.waited);
    assert_eq!(picked.id, standby.nodes[1].id);
    assert_eq!(standby.status().state, "active");
    assert_eq!(standby.status().active_count, 1);
    lease.check()?;
    timeout(Duration::from_secs(3), lease.expired()).await?;
    assert!(lease.check().is_err());
    drop((stream, lease));
    assert_eq!(standby.status().state, "expired");
    assert_eq!(standby.status().active_count, 0);
    assert!(
        Standby::connect_for_user_request(
            Some(&standby),
            &primary,
            &destination,
            &egress,
            &mut Attempt::default()
        )
        .await
        .is_err()
    );
    Ok(())
}
