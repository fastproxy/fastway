use super::{Engine, command};
use crate::config::{Input, Network};
use axum::{Router, routing::get};
use serde_json::{Value, json};
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, UdpSocket, UnixStream},
    time::{Duration, timeout},
};

const LOCAL: &str = r#"
proxies:
  - { name: first, type: http, server: 127.0.0.1, port: 1, username: private-user, password: private-key }
  - { name: second, type: http, server: 127.0.0.1, port: 2 }
proxy-groups:
  - { name: route, type: select, proxies: [first, second, REJECT] }
rules: ['DOMAIN,blocked.test,REJECT', 'MATCH,route']
"#;
const FIRST: &str = "proxies: [{name: shared, type: http, server: 127.0.0.1, port: 1}]";
const SECOND: &str = "proxies: [{name: shared, type: http, server: 127.0.0.1, port: 2}]";

struct App {
    root: PathBuf,
    engine: Option<Engine>,
}

impl App {
    fn new() -> Self {
        Self {
            root: std::env::temp_dir().join(format!("fastway-test-{}", uuid::Uuid::new_v4())),
            engine: None,
        }
    }

    async fn run(&self, op: Value, data: &str) -> Value {
        let output = command(
            &self.root,
            self.engine.as_ref(),
            &op.to_string(),
            data.as_bytes(),
        )
        .await;
        for secret in [
            "private-user",
            "private-key",
            "private-url",
            "private-query",
        ] {
            assert!(!output.contains(secret));
        }
        serde_json::from_str(&output).unwrap()
    }

    async fn ok(&self, op: Value) -> Value {
        let output = self.run(op, "").await;
        assert!(output.get("error").is_none(), "{output}");
        output
    }

    async fn status(&self) -> Value {
        self.ok(json!({"op":"status"})).await
    }

    async fn start(&mut self) {
        self.engine = Some(Engine::start(&self.root).await.unwrap());
    }

    fn with_geoip() -> Self {
        let app = Self::new();
        app.install_geoip();
        app
    }

    fn install_geoip(&self) {
        let assets = self.root.join("assets");
        fs::create_dir_all(&assets).unwrap();
        fs::write(
            assets.join("geoip.yaml"),
            "CN: [127.0.0.1/32, '2001:db8::/64']",
        )
        .unwrap();
    }
}

impl Drop for App {
    fn drop(&mut self) {
        self.engine.take();
        let _ = fs::remove_dir_all(&self.root);
    }
}

async fn subscription(bodies: &'static [&'static str]) -> (String, Arc<AtomicUsize>) {
    let calls = Arc::new(AtomicUsize::new(0));
    let requests = calls.clone();
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let url = format!(
        "http://{}/private-url?private-query",
        listener.local_addr().unwrap()
    );
    let router = Router::new().route(
        "/private-url",
        get(move || async move {
            let n = requests.fetch_add(1, Ordering::SeqCst);
            bodies[n.min(bodies.len() - 1)]
        }),
    );
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    (url, calls)
}

async fn domestic_subscription() -> App {
    let mut app = App::with_geoip();
    let (address, _) = subscription(&[FIRST]).await;
    app.ok(json!({"op":"add","address":address,"minutes":30}))
        .await;
    app.start().await;
    app
}

#[tokio::test]
async fn domestic_direct_matches_only_china_ips_and_wechat_suffixes_without_dns() {
    let app = domestic_subscription().await;
    let profile = app.engine.as_ref().unwrap().state.profile();
    for network in [Network::Tcp, Network::Udp] {
        for (host, expected) in [
            ("127.0.0.1", "DIRECT"),
            ("2001:db8::1", "DIRECT"),
            ("img.wechat.com", "DIRECT"),
            ("servicewechat.com", "DIRECT"),
            ("a.weixinbridge.com", "DIRECT"),
            ("weixinsxy.com", "DIRECT"),
            ("mmbiz.qpic.cn", "DIRECT"),
            ("szfile.weixin.qq.com", "DIRECT"),
            ("notwechat.com", "AUTO"),
            ("wechat.com.example", "AUTO"),
            ("unrelated.example", "AUTO"),
            ("192.0.2.1", "AUTO"),
            ("10.0.2.2", "AUTO"),
        ] {
            let input = Input {
                host,
                port: 443,
                ip: host.parse().ok(),
                network,
                resolved: None,
                executable: None,
            };
            let index = profile
                .rules
                .scan(host)
                .evaluate(&input, &profile.sets)
                .unwrap()
                .unwrap();
            assert_eq!(profile.rules.target(index), expected, "{host}");
        }
    }
}

#[tokio::test]
async fn domestic_direct_delivers_tcp_and_udp_to_the_literal_ip() {
    let app = domestic_subscription().await;
    let engine = app.engine.as_ref().unwrap();
    let local = "127.0.0.1:5000".parse().unwrap();
    let tcp = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let udp = UdpSocket::bind(("127.0.0.1", 0)).await.unwrap();
    let (mut client, stream) = UnixStream::pair().unwrap();
    let (mut sender, datagrams) = UnixStream::pair().unwrap();
    client.write_all(b"image").await.unwrap();
    sender.write_all(b"\0\x05image").await.unwrap();
    timeout(Duration::from_secs(3), async {
        tokio::select! {
            result = engine.tcp(local, tcp.local_addr().unwrap(), None, stream) => panic!("TCP stopped: {result:?}"),
            result = engine.udp(local, udp.local_addr().unwrap(), None, datagrams) => panic!("UDP stopped: {result:?}"),
            () = async {
                let mut bytes = [0; 5];
                tcp.accept().await.unwrap().0.read_exact(&mut bytes).await.unwrap();
                assert_eq!(&bytes, b"image");
                let mut packet = [0; 16];
                let n = udp.recv(&mut packet).await.unwrap();
                assert_eq!(&packet[..n], b"image");
            } => {}
        }
    }).await.unwrap();
}

#[tokio::test]
async fn unrelated_names_and_global_mode_still_reach_the_subscription_proxy() {
    let mut app = App::with_geoip();
    let proxy = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let port = proxy.local_addr().unwrap().port();
    let source = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let address = format!("http://{}/nodes", source.local_addr().unwrap());
    let router = Router::new().route(
        "/nodes",
        get(move || async move {
            format!("proxies: [{{name: shared, type: http, server: 127.0.0.1, port: {port}}}]")
        }),
    );
    tokio::spawn(async move { axum::serve(source, router).await.unwrap() });
    app.ok(json!({"op":"add","address":address,"minutes":30}))
        .await;
    app.start().await;
    let engine = app.engine.as_ref().unwrap();
    let local = "127.0.0.1:5000".parse().unwrap();
    let direct = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let remote = direct.local_addr().unwrap();
    for (mode, domain) in [("rule", Some("unrelated.example")), ("global", None)] {
        app.ok(json!({"op":"mode","mode":mode})).await;
        let (_client, stream) = UnixStream::pair().unwrap();
        let host = domain.unwrap_or("127.0.0.1");
        let prefix = format!("CONNECT {host}:{} ", remote.port());
        timeout(Duration::from_secs(3), async {
            tokio::select! {
                result = engine.tcp(local, remote, domain.map(str::to_owned), stream) => panic!("TCP stopped: {result:?}"),
                _ = direct.accept() => panic!("unexpected direct connection"),
                () = async {
                    let mut request = vec![0; prefix.len()];
                    proxy.accept().await.unwrap().0.read_exact(&mut request).await.unwrap();
                    assert_eq!(request, prefix.as_bytes());
                } => {}
            }
        }).await.unwrap();
    }
}

#[test]
fn saved_profile_does_not_wait_for_a_pipe_writer() {
    let app = App::new();
    fs::create_dir_all(app.root.join("state")).unwrap();
    let path = app.root.join("state/profile.json");
    assert!(
        std::process::Command::new("mkfifo")
            .arg(path)
            .status()
            .unwrap()
            .success()
    );
    let root = app.root.clone();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(super::profile::Document::load(&root).is_err());
    });
    assert!(
        rx.recv_timeout(Duration::from_secs(3))
            .expect("saved profile read blocked")
    );
}

#[test]
fn saved_profile_limits_the_decoded_yaml_even_when_streaming() {
    use crate::config::MAX_PROFILE;
    use std::io::Write;
    let app = App::new();
    fs::create_dir_all(app.root.join("state")).unwrap();
    let path = app.root.join("state/profile.json");
    for size in [MAX_PROFILE, MAX_PROFILE + 1] {
        let mut file = fs::File::create(&path).unwrap();
        file.write_all(br#"{"yaml":""#).unwrap();
        file.write_all(&vec![b'a'; size]).unwrap();
        file.write_all(br#"","pins":{}}"#).unwrap();
        drop(file);
        let saved = super::profile::Document::load(&app.root);
        if size == MAX_PROFILE {
            assert!(saved.unwrap().is_some());
        } else {
            assert!(saved.is_err());
        }
    }
}

#[tokio::test]
async fn domestic_direct_upgrade_preserves_pins_yaml_and_cached_subscriptions() {
    let mut app = App::with_geoip();
    let (address, calls) = subscription(&[FIRST]).await;
    app.ok(json!({"op":"add","address":address,"minutes":30}))
        .await;
    assert_eq!(
        app.status().await["subscriptions"][0]["domesticDirect"],
        true
    );
    app.start().await;
    app.ok(json!({"op":"select","group":"AUTO","name":"shared","remember":true}))
        .await;
    app.engine = None;
    let path = app.root.join("state/profile.json");
    let original: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert!(original.get("domesticDirect").is_none());
    let pinned = app.status().await;
    let identity = &pinned["groups"][0]["fixedIdentity"];
    assert!(identity.is_string());
    assert_eq!(pinned["groups"][1]["name"], "域名策略 · OpenAI / Codex");
    let rules = pinned["rules"].as_array().unwrap();
    assert_eq!(rules[rules.len() - 2], "GEOIP,CN,DIRECT,no-resolve");
    assert_eq!(rules.last().unwrap(), "MATCH,AUTO");
    for flag in [None, Some(false), Some(true)] {
        let mut legacy = original.clone();
        if let Some(value) = flag {
            legacy["domesticDirect"] = value.into();
        }
        let previous = legacy.to_string();
        fs::write(&path, &previous).unwrap();
        let offline = app.status().await;
        assert_eq!(offline["subscriptions"][0]["domesticDirect"], true);
        assert_eq!(offline["rules"], pinned["rules"]);
        assert_eq!(offline["groups"][0]["fixedIdentity"], *identity);
        app.start().await;
        let live = app.status().await;
        assert_eq!(live["subscriptions"], offline["subscriptions"]);
        assert_eq!(live["rules"], pinned["rules"]);
        assert_eq!(live["remembered"], json!(["AUTO"]));
        assert_eq!(live["groups"][0]["fixedIdentity"], *identity);
        app.engine = None;
        assert_eq!(fs::read_to_string(&path).unwrap(), previous);
    }
    assert!(
        app.run(json!({"op":"domesticDirect","enabled":false}), "")
            .await["error"]
            .is_string()
    );
    app.ok(json!({"op":"clearPins"})).await;
    let saved: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert!(saved.get("domesticDirect").is_none());
    assert_eq!(saved["yaml"], original["yaml"]);
    app.ok(json!({"op":"policy","policy":"adaptive"})).await;
    let (other, others) = subscription(&[SECOND]).await;
    app.ok(json!({"op":"add","address":other,"minutes":15}))
        .await;
    let updated = app.status().await;
    assert_eq!(updated["subscriptions"][0]["domesticDirect"], true);
    assert_eq!(updated["subscriptions"][1]["domesticDirect"], true);
    assert_eq!(updated["groups"][0]["kind"], "adaptive");
    assert_eq!(updated["rules"], pinned["rules"]);
    app.ok(json!({"op":"remove","provider":updated["subscriptions"][1]["name"]}))
        .await;
    assert_eq!(
        app.status().await["subscriptions"][0]["domesticDirect"],
        true
    );
    let report = app
        .run(json!({"op":"import"}), original["yaml"].as_str().unwrap())
        .await;
    assert_eq!(report["providers"], 1);
    let imported = app.status().await;
    assert_eq!(imported["subscriptions"][0]["domesticDirect"], true);
    assert_eq!(imported["rules"], pinned["rules"]);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(others.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn missing_or_invalid_geoip_rejects_subscription_edits_before_fetch_or_save() {
    let app = App::with_geoip();
    let (address, calls) = subscription(&[FIRST]).await;
    app.ok(json!({"op":"add","address":address,"minutes":30}))
        .await;
    let (other, others) = subscription(&[SECOND]).await;
    let path = app.root.join("state/profile.json");
    let previous = fs::read(&path).unwrap();
    let geoip = app.root.join("assets/geoip.yaml");
    fs::remove_file(&geoip).unwrap();
    for data in [None, Some("CN: [invalid]")] {
        if let Some(data) = data {
            fs::write(&geoip, data).unwrap();
        }
        let reply = app
            .run(json!({"op":"add","address":other,"minutes":15}), "")
            .await;
        assert!(reply["error"].is_string());
        assert_eq!(fs::read(&path).unwrap(), previous);
    }
    app.install_geoip();
    assert_eq!(app.status().await["providers"][0]["nodes"], 1);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(others.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn domestic_direct_cannot_override_explicit_rules_manual_groups_or_custom_data() {
    let app = App::with_geoip();
    let (address, calls) = subscription(&[FIRST]).await;
    for custom in [
        json!({"rules":["MATCH,AUTO"]}),
        json!({"rules":["DOMAIN-SUFFIX,wechat.com,REJECT","MATCH,AUTO"]}),
        json!({"proxy-groups":[{"name":"AUTO","type":"select","use":["p"]}]}),
        json!({"proxy-groups":[{"name":"AUTO","type":"adaptive","use":["p"],"disable-udp":true}]}),
        json!({"x-fastway-geoip":"custom.dat"}),
        json!({"x-fastway-optimized":false}),
    ] {
        let mut profile = json!({
            "x-fastway-optimized":true,
            "proxy-providers":{"p":{"type":"http","url":address}}
        });
        profile
            .as_object_mut()
            .unwrap()
            .extend(custom.as_object().unwrap().clone());
        let report = app.run(json!({"op":"import"}), &profile.to_string()).await;
        assert_eq!(report["providers"], 1, "{report}");
        let before = app.status().await;
        assert!(before["subscriptions"][0]["domesticDirect"].is_null());
        let rules = before["rules"].as_array().unwrap();
        assert!(!rules.contains(&json!("GEOIP,CN,DIRECT,no-resolve")));
        assert!(!rules.contains(&json!("DOMAIN-SUFFIX,wechat.com,DIRECT")));
        if let Some(explicit) = custom["rules"][0].as_str() {
            assert!(rules.contains(&json!(explicit)));
        }
    }
    assert_eq!(calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn preview_and_import_never_fetch_and_only_requested_subscription_refreshes() {
    let app = App::new();
    let (url, calls) = subscription(&[FIRST]).await;
    let (other, others) = subscription(&[SECOND]).await;
    let profile = json!({
        "proxy-providers": {
            "first": {"type":"http", "url":url},
            "second": {"type":"http", "url":other}
        },
        "rule-providers": {
            "blocked": {"type":"http", "behavior":"domain", "url":url}
        },
        "rules": ["RULE-SET,blocked,REJECT", "MATCH,AUTO"]
    })
    .to_string();
    assert_eq!(app.status().await["configured"], false);
    let preview = app.run(json!({"op":"preview"}), &profile).await;
    assert_eq!(preview["providers"], 2, "{preview}");
    assert_eq!(preview["rules"], 2);
    assert!(!preview["warnings"].as_array().unwrap().is_empty());
    assert!(!app.root.exists());
    assert_eq!(app.run(json!({"op":"import"}), &profile).await, preview);
    let status = app.status().await;
    assert_eq!(status["ruleProviders"], json!(["blocked"]));
    assert_eq!(status["groups"][0]["name"], "AUTO");
    assert_eq!(status["groups"][0]["nodes"], json!([]));
    assert!(status["warning"].as_str().unwrap().contains("尚未载入"));
    assert_eq!(status["subscriptions"][0]["canRemove"], false);
    assert!(super::subscription_address(&app.root, "missing").is_err());
    assert_eq!(
        super::subscription_address(&app.root, "second").unwrap(),
        other
    );
    assert!(
        app.run(json!({"op":"address", "provider":"first"}), "")
            .await["error"]
            .is_string()
    );
    assert!(app.run(json!({"op":"remove","provider":"first"}), "").await["error"].is_string());
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    app.ok(json!({"op":"refresh","provider":"first"})).await;
    let status = app.status().await;
    assert_eq!(status["providers"][0]["nodes"], 1);
    assert_eq!(status["providers"][1]["nodes"], 0);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(others.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn json_import_retains_source_order_and_rejects_duplicate_fields_before_save() {
    let mut app = App::new();
    let mut profile: Value = serde_yaml::from_str(LOCAL).unwrap();
    let mut rules = (0..256)
        .map(|i| format!("DOMAIN-SUFFIX,site-{i}.example,DIRECT"))
        .collect::<Vec<_>>();
    rules.extend(["DOMAIN,site-1.example,REJECT".into(), "MATCH,route".into()]);
    profile["rules"] = json!(rules);
    let data = profile.to_string();
    let preview = app.run(json!({"op":"preview"}), &data).await;
    assert_eq!(preview["rules"], rules.len());
    assert_eq!(app.run(json!({"op":"import"}), &data).await, preview);
    let duplicate = data.replacen('{', r#"{"rules":[],"#, 1);
    assert!(app.run(json!({"op":"import"}), &duplicate).await["error"].is_string());
    let offline = app.status().await;
    assert_eq!(offline["rules"], profile["rules"]);
    assert_eq!(offline["subscriptions"], json!([]));
    app.start().await;
    let live = app.status().await;
    assert_eq!(live["rules"], offline["rules"]);
    assert_eq!(live["subscriptions"], offline["subscriptions"]);
}

#[tokio::test]
async fn invalid_import_leaves_previous_profile_and_route_usable() {
    let mut app = App::new();
    let report = app.run(json!({"op":"import"}), LOCAL).await;
    assert_eq!(report["proxies"], 2);
    for invalid in [
        "proxies: [",
        "proxies: [{name: bad, type: fastway-mtls, server: 127.0.0.1, port: 1}]",
        "proxy-providers: {unsafe: {type: file, path: ../state/profile.json}}",
        "proxy-providers: {unsafe: {type: http, url: 'http://example.invalid/private-url'}}",
        "proxy-providers: {unsafe: {type: http, url: 'http://localhost/private-url'}}",
        "proxy-providers: {unsafe: {type: http, url: 'https://private-user:private-key@example.invalid'}}",
        "proxies: [{name: bad, type: http, server: 127.0.0.1, port: 1}]\nproxy-groups: [{name: main, type: url-test, proxies: [bad], url: 'http://example.invalid/private-url'}]",
    ] {
        assert!(app.run(json!({"op":"import"}), invalid).await["error"].is_string());
    }
    app.start().await;
    let status = app.status().await;
    assert_eq!(status["groups"][0]["current"], "first");
    assert_eq!(status["rules"][0], "DOMAIN,blocked.test,REJECT");
    assert_eq!(status["mode"], "rule");
    for op in ["import", "delete", "add"] {
        let request = if op == "add" {
            json!({"op":op,"minutes":30,"address":"https://example.invalid"})
        } else {
            json!({"op":op})
        };
        assert!(app.run(request, LOCAL).await["error"].is_string());
    }
    app.engine = None;
    app.start().await;
    assert_eq!(app.status().await["groups"][0]["current"], "first");
}

#[tokio::test]
async fn fresh_add_edit_policy_and_remove_use_the_shared_subscription_model() {
    let app = App::with_geoip();
    let (bad, _) = subscription(&["invalid"]).await;
    let (address, calls) = subscription(&[FIRST]).await;
    for rejected in [bad.as_str(), "http://example.invalid/private-url"] {
        assert!(
            app.run(json!({"op":"add","address":rejected,"minutes":20}), "")
                .await["error"]
                .is_string()
        );
        assert_eq!(app.status().await["configured"], false);
    }
    app.ok(json!({"op":"add","address":address,"minutes":20}))
        .await;
    let status = app.status().await;
    let source = &status["subscriptions"][0];
    assert_eq!(source["host"], "127.0.0.1");
    assert_eq!(source["refreshMinutes"], 20);
    assert_eq!(source["canRemove"], true);
    assert_eq!(source["autoPolicy"], "url-test");
    assert_eq!(status["groups"][0]["nodes"][0]["name"], "shared");
    assert_eq!(status["providers"][0]["nodes"], 1);
    let provider = &source["name"];
    app.ok(json!({"op":"edit","provider":provider,"minutes":15}))
        .await;
    app.ok(json!({"op":"policy","policy":"adaptive"})).await;
    assert!(
        app.run(
            json!({"op":"edit","provider":provider,"address":bad,"minutes":120}),
            ""
        )
        .await["error"]
            .is_string()
    );
    let updated = app.status().await;
    assert_eq!(updated["subscriptions"][0]["refreshMinutes"], 15);
    assert_eq!(updated["subscriptions"][0]["autoPolicy"], "adaptive");
    assert_eq!(updated["groups"][0]["kind"], "adaptive");
    assert_eq!(updated["providers"][0]["nodes"], 1);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    for directory in ["state", "state/cache"] {
        for entry in fs::read_dir(app.root.join(directory)).unwrap() {
            let meta = entry.unwrap().metadata().unwrap();
            if meta.is_file() {
                assert_eq!(meta.permissions().mode() & 0o777, 0o600);
            }
        }
    }
    app.ok(json!({"op":"remove","provider":provider})).await;
    assert_eq!(app.status().await["configured"], false);
    assert!(!app.root.join("state").exists());
}

#[tokio::test]
async fn remembered_endpoint_survives_collision_and_rejects_changed_refresh_live_or_offline() {
    let mut app = App::with_geoip();
    let (address, calls) = subscription(&[FIRST, SECOND]).await;
    let (other, others) = subscription(&[SECOND]).await;
    app.ok(json!({"op":"add","address":address,"minutes":60}))
        .await;
    app.start().await;
    app.ok(json!({"op":"select","group":"AUTO","name":"shared","remember":true}))
        .await;
    let pinned = app.status().await;
    let identity = &pinned["groups"][0]["fixedIdentity"];
    assert!(identity.is_string());
    let provider = &pinned["subscriptions"][0]["name"];
    let refresh = json!({"op":"refresh","provider":provider});
    assert!(app.run(refresh.clone(), "").await["error"].is_string());
    assert_eq!(app.status().await["groups"][0]["fixedIdentity"], *identity);
    app.engine = None;
    app.ok(json!({"op":"add","address":other,"minutes":60}))
        .await;
    assert!(app.run(refresh.clone(), "").await["error"].is_string());
    assert_eq!(app.status().await["groups"][0]["fixedIdentity"], *identity);
    app.start().await;
    let restored = app.status().await;
    assert_eq!(restored["remembered"], json!(["AUTO"]));
    assert_eq!(restored["groups"][0]["fixedIdentity"], *identity);
    assert_eq!(
        restored["groups"][0]["fixed"],
        format!("shared [{}]", provider.as_str().unwrap())
    );
    app.engine = None;
    app.ok(json!({"op":"clearPins"})).await;
    app.ok(refresh).await;
    assert_eq!(calls.load(Ordering::SeqCst), 4);
    assert_eq!(others.load(Ordering::SeqCst), 1);
    let status = app.status().await;
    assert_eq!(status["remembered"], json!([]));
    assert!(status["groups"][0]["fixed"].is_null());
}

#[tokio::test]
async fn live_controls_use_revisioned_snapshots_and_typed_actions() {
    let mut app = App::new();
    app.run(json!({"op":"import"}), LOCAL).await;
    app.start().await;
    let initial = app.status().await;
    let delta = app.ok(json!({"op":"status","catalog":initial["catalogRevision"],"rules":initial["rulesRevision"]})).await;
    for key in ["rules", "groups", "providers"] {
        assert!(delta.get(key).is_none());
    }
    app.ok(json!({"op":"mode","mode":"global"})).await;
    let node_id = &initial["groups"][0]["nodes"][1]["nodeId"];
    app.ok(json!({"op":"select","group":"route","name":"second","nodeId":node_id,"remember":true}))
        .await;
    let current = app.status().await;
    assert_eq!(current["mode"], "global");
    assert_eq!(current["groups"][0]["fixed"], "second");
    assert_eq!(current["remembered"], json!(["route"]));
    for op in [
        json!({"op":"mode","mode":"other"}),
        json!({"op":"select","group":"route","name":"REJECT","remember":true}),
        json!({"op":"select","group":"route","name":"unknown"}),
        json!({"op":"download","group":"route","name":"second","nodeId":0}),
        json!({"op":"select","group":"route","name":"first","nodeId":node_id}),
        json!({"op":"probe","group":"route","name":"first","nodeId":node_id}),
        json!({"op":"close","id":123}),
        json!({"op":"refreshRules","provider":"missing"}),
    ] {
        assert!(app.run(op, "").await["error"].is_string());
    }
    assert_eq!(app.status().await["groups"][0]["fixed"], "second");
    app.ok(json!({"op":"select","group":"route","name":"first"}))
        .await;
    assert_eq!(app.status().await["remembered"], json!([]));
    app.ok(json!({"op":"select","group":"route"})).await;
    assert!(app.status().await["groups"][0]["fixed"].is_null());
    assert_eq!(
        app.ok(json!({"op":"connections"})).await,
        json!({"uploadTotal":0,"downloadTotal":0,"connections":[]})
    );
    let probe = app
        .ok(json!({"op":"probe","group":"route","name":"second","nodeId":node_id}))
        .await;
    assert!(probe.get("delay").is_some());
    let progress = app.ok(json!({"op":"startProbe","group":"route"})).await;
    assert_eq!(progress["total"], 2);
    let cancelled = app
        .ok(json!({"op":"probeStatus","id":progress["id"],"cancel":true}))
        .await;
    assert_eq!(cancelled["cancelled"], true);
    app.engine = None;
    assert_eq!(app.status().await["remembered"], json!([]));
}

#[tokio::test]
async fn remote_rule_updates_are_explicit_and_preserve_the_last_valid_revision() {
    let mut app = App::new();
    let (url, calls) =
        subscription(&["payload: [one.test]", "payload: [two.test]", "payload: []"]).await;
    let yaml = format!(
        "proxies: [{{name: first, type: http, server: 127.0.0.1, port: 1}}]\nrule-providers: {{blocked: {{type: http, behavior: domain, url: '{url}'}}}}\nrules: ['RULE-SET,blocked,REJECT','MATCH,AUTO']"
    );
    let preview = app.run(json!({"op":"import"}), &yaml).await;
    assert_eq!(preview["rules"], 2, "{preview}");
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    app.start().await;
    let initial = app.status().await;
    assert_eq!(initial["ruleProviders"], json!(["blocked"]));
    let update = json!({"op":"refreshRules","provider":"blocked"});
    app.ok(update.clone()).await;
    let refreshed = app.status().await;
    assert_ne!(initial["rulesRevision"], refreshed["rulesRevision"]);
    assert!(app.run(update, "").await["error"].is_string());
    let retained = app.status().await;
    assert_eq!(retained["rulesRevision"], refreshed["rulesRevision"]);
    assert!(retained["warning"].is_string());
    assert_eq!(calls.load(Ordering::SeqCst), 3);
}

#[tokio::test]
async fn redirects_reject_cleartext_hostnames_and_do_not_forward_the_subscription_secret() {
    use axum::{http::HeaderMap, response::Redirect};
    let app = App::with_geoip();
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let address = listener.local_addr().unwrap();
    let target = format!("http://localhost:{}/nodes", address.port());
    let router = Router::new()
        .route(
            "/blocked",
            get(move || async move { Redirect::temporary(&target) }),
        )
        .route(
            "/private-url",
            get(|| async { Redirect::temporary("/nodes") }),
        )
        .route(
            "/nodes",
            get(|headers: HeaderMap| async move {
                if headers.contains_key("referer") {
                    "invalid"
                } else {
                    FIRST
                }
            }),
        );
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let add = |path| json!({"op":"add","address":format!("http://{address}/{path}?private-query"),"minutes":1});
    assert!(app.run(add("blocked"), "").await["error"].is_string());
    assert_eq!(app.status().await["configured"], false);
    app.ok(add("private-url")).await;
    assert_eq!(app.status().await["providers"][0]["nodes"], 1);
}

#[tokio::test]
async fn preview_describes_android_vpn_without_offering_desktop_listeners() {
    let app = App::new();
    let input = format!(
        "{LOCAL}\ntun: {{enable: false}}\nallow-lan: true\nexternal-controller: 127.0.0.1:9200\nmixed-port: 9000\nmode: direct"
    );
    let reply = app.run(json!({"op":"preview"}), &input).await;
    let warnings = reply["warnings"].to_string();
    assert!(warnings.contains("Android 系统 VPN"), "{reply}");
    assert!(warnings.contains("绕过代理"), "{reply}");
    assert!(warnings.contains("不会开启"), "{reply}");
    assert!(!warnings.contains("选择 TUN") && !warnings.contains("监听回环"));
    assert!(!app.root.exists());
}

fn pairing() -> super::Pairing {
    let gateway = rcgen::generate_simple_self_signed(vec!["127.0.0.1".into()]).unwrap();
    let device = rcgen::generate_simple_self_signed(vec!["device.test".into()]).unwrap();
    super::Pairing {
        address: "127.0.0.1:443".parse().unwrap(),
        alternate_ip: None,
        multi: Some(8443),
        quic: Some(4443),
        hy2: Some(5443),
        ca: gateway.cert.der().to_vec(),
        client: device.cert.der().to_vec(),
        key: device.signing_key.serialize_der(),
        peer_checked: Arc::new(|_| panic!("unexpected private handshake")),
    }
}

#[tokio::test]
async fn paired_session_never_loads_or_edits_subscription_routes() {
    let mut app = App::new();
    app.run(json!({"op":"import"}), LOCAL).await;
    let path = app.root.join("state/profile.json");
    let previous = fs::read(&path).unwrap();
    let select = json!({"op":"privateSelect", "mode":"manual", "protocol":"http1"});
    assert!(app.run(select.clone(), "").await["error"].is_string());
    app.engine = Some(Engine::start_private(&app.root, pairing()).await.unwrap());
    let status = app.status().await;
    assert_eq!(status["configured"], false);
    assert_eq!(status["groups"], json!([]));
    assert_eq!(status["rules"], json!([]));
    assert_eq!(status["private"]["mode"], "default");
    assert_eq!(status["private"]["selected"], "h2");
    assert_eq!(status["activeCount"], 0);
    assert!(status.get("standby").is_none());
    assert!(status.get("subscriptions").is_none());
    assert!(!status.to_string().contains("127.0.0.1"));
    let rows = status["private"]["rows"].as_array().unwrap();
    assert!(!rows.iter().any(|r| r["id"] == "wireguard"));
    for (id, port) in [("h3", 4443), ("hysteria2", 5443)] {
        assert_eq!(
            rows.iter().find(|r| r["id"] == id).unwrap()["udpPort"],
            port
        );
    }
    for op in [
        json!({"op":"mode", "mode":"direct"}),
        json!({"op":"select", "group":"GLOBAL", "name":"DIRECT"}),
        json!({"op":"preview"}),
        json!({"op":"import"}),
        json!({"op":"clearPins"}),
        json!({"op":"delete"}),
        json!({"op":"probe","group":"Private","name":"Gateway"}),
    ] {
        assert!(app.run(op, LOCAL).await["error"].is_string());
    }
    app.ok(select.clone()).await;
    app.ok(json!({"op":"networkChanged"})).await;
    assert_eq!(app.status().await["private"]["selected"], "http1");
    assert_eq!(
        app.ok(json!({"op":"connections"})).await["connections"],
        json!([])
    );
    let (udp, _) = tokio::net::UnixStream::pair().unwrap();
    assert!(
        app.engine
            .as_ref()
            .unwrap()
            .udp(
                "127.0.0.1:5000".parse().unwrap(),
                "192.0.2.1:443".parse().unwrap(),
                None,
                udp
            )
            .await
            .is_err()
    );
    assert_eq!(fs::read(path).unwrap(), previous);
    app.engine = None;
    app.start().await;
    for op in [
        select,
        json!({"op":"privateCompare"}),
        json!({"op":"privateCancel"}),
        json!({"op":"privateReset"}),
    ] {
        assert!(app.run(op, "").await["error"].is_string());
    }
    app.ok(json!({"op":"networkChanged"})).await;
    let status = app.status().await;
    assert!(status.get("private").is_none());
    assert_eq!(status["groups"][0]["current"], "first");
}

#[tokio::test]
async fn paired_controls_validate_protocols_and_cancel_comparisons() {
    let mut app = App::new();
    app.engine = Some(Engine::start_private(&app.root, pairing()).await.unwrap());
    for op in [
        json!({"op":"privateSelect", "mode":"manual"}),
        json!({"op":"privateSelect", "mode":"manual", "protocol":"wireguard"}),
        json!({"op":"privateSelect", "mode":"traffic"}),
        json!({"op":"privateSelect", "mode":"smart", "protocol":null}),
        json!({"op":"privateSelect", "mode":"smart", "protocol":"h2"}),
        json!({"op":"privateCompare", "protocols":[]}),
        json!({"op":"privateCompare", "protocols":null}),
        json!({"op":"privateCompare", "protocols":["http1","http1"]}),
        json!({"op":"privateCompare", "protocols":["wireguard"]}),
        json!({"op":"privateCompare", "protocols":["bogus"]}),
        json!({"op":"privateCompare", "extra":true}),
    ] {
        assert!(app.run(op, "").await["error"].is_string());
    }
    app.ok(json!({"op":"privateSelect","mode":"smart"})).await;
    assert_eq!(app.status().await["private"]["mode"], "smart");
    let compare = json!({"op":"privateCompare","protocols":["h2","http1"]});
    app.ok(compare.clone()).await;
    let status = app.status().await;
    assert_eq!(status["private"]["running"], true);
    assert_eq!(status["private"]["total"], 2);
    assert!(app.run(compare, "").await["error"].is_string());
    app.ok(json!({"op":"privateCancel"})).await;
    assert_eq!(app.status().await["private"]["running"], false);
    app.ok(json!({"op":"privateCompare"})).await;
    app.ok(json!({"op":"networkChanged"})).await;
    assert_eq!(app.status().await["private"]["running"], false);
    app.ok(json!({"op":"privateReset"})).await;
    assert_eq!(app.status().await["private"]["total"], 0);
    assert!(!app.root.exists());
}

#[tokio::test]
async fn paired_engine_rejects_mismatched_identity_and_invalid_ports() {
    let app = App::new();
    let mut wrong = pairing();
    wrong.key = pairing().key;
    assert!(Engine::start_private(&app.root, wrong).await.is_err());
    let mut conflict = pairing();
    conflict.hy2 = conflict.quic;
    assert!(Engine::start_private(&app.root, conflict).await.is_err());
    let mut invalid = pairing();
    invalid.address.set_port(0);
    assert!(Engine::start_private(&app.root, invalid).await.is_err());
    assert!(!app.root.exists());
}

#[tokio::test]
async fn replacement_commits_new_provider_and_releases_pins_together() {
    let mut app = App::with_geoip();
    let (original, _) = subscription(&[FIRST]).await;
    let (replacement, _) = subscription(&[SECOND]).await;
    let (bad, _) = subscription(&["invalid"]).await;
    app.ok(json!({"op":"add","address":original,"minutes":60}))
        .await;
    app.start().await;
    app.ok(json!({"op":"select","group":"AUTO","name":"shared","remember":true}))
        .await;
    let pinned = app.status().await;
    let provider = &pinned["subscriptions"][0]["name"];
    app.engine = None;
    app.ok(json!({"op":"edit","provider":provider,"minutes":30}))
        .await;
    for rejected in [
        json!({"op":"remove","provider":provider}),
        json!({"op":"edit","provider":provider,"address":bad,"minutes":60}),
    ] {
        assert!(app.run(rejected, "").await["error"].is_string());
        let kept = app.status().await;
        assert_eq!(
            kept["groups"][0]["fixedIdentity"],
            pinned["groups"][0]["fixedIdentity"]
        );
        assert_eq!(kept["remembered"], json!(["AUTO"]));
        assert_eq!(kept["subscriptions"][0]["refreshMinutes"], 30);
    }
    app.ok(json!({"op":"edit","provider":provider,"address":replacement,"minutes":60}))
        .await;
    app.start().await;
    let current = app.status().await;
    assert_eq!(current["remembered"], json!([]));
    assert!(current["groups"][0]["fixed"].is_null());
    assert_eq!(current["subscriptions"][0]["refreshMinutes"], 60);
}
