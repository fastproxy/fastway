use super::*;

const ID: &str = "00aabbcc-ddee-4477-8800-112233445566";

fn one(input: &str) -> Node {
    let mut nodes = NodeList::parse(input.as_bytes()).unwrap().proxies;
    assert_eq!(nodes.len(), 1);
    nodes.remove(0)
}

#[test]
fn clash_and_stash_import_nodes_only() {
    let node = one(
        "---\nproxies: [{name: West, type: trojan, server: west.test, port: 443, password: p, sni: tls.test}]\nrules: [MATCH,DIRECT]",
    );
    assert_eq!(node.name, "West");
    assert_eq!(node.servername.as_deref(), Some("tls.test"));
    assert!(NodeList::parse(b"proxy-providers: {remote: {type: http}}").is_err());
}

#[test]
fn sharing_links_support_whole_feed_and_per_entry_encodings() {
    let sip = STANDARD.encode("aes-256-gcm:p:a");
    let old = URL_SAFE_NO_PAD.encode("aes-128-gcm:pass@[::1]:1234");
    let ssr = URL_SAFE_NO_PAD
        .encode("sr.test:443:origin:none:plain:cGFzcw/?remarks=U1NS&protoparam=YQ&obfsparam=Yg");
    let vmess = STANDARD_NO_PAD.encode(format!(r#"{{"v":"2","ps":"VM","add":"vm.test","port":443,"id":"{ID}","aid":"0","scy":"auto","net":"ws","tls":"tls","sni":"tls.test","path":"/app","host":"cdn.test"}}"#));
    let body = format!(
        "\u{feff}# local examples\r\nss://{sip}@s.test:443#A%20B\nss://{old}\nssr://{ssr}\nvmess://{vmess}\nvless://{ID}@v.test:80#V\ntrojan://p%40%2B%3A@t.test:443?sni=tls.test#T"
    );
    let mut wrapped = URL_SAFE_NO_PAD.encode(&body);
    wrapped.insert_str(59, "\r\n");
    for source in [body.clone(), STANDARD.encode(&body), wrapped] {
        let nodes = NodeList::parse(source.as_bytes()).unwrap().proxies;
        assert_eq!(
            nodes.iter().map(|n| n.name.as_str()).collect::<Vec<_>>(),
            ["A B", "ss [::1]:1234", "SSR", "VM", "V", "T"]
        );
        assert_eq!(nodes[0].password.as_deref(), Some("p:a"));
        assert_eq!(nodes[1].server, "::1");
        assert_eq!(nodes[2].protocol_param.as_deref(), Some("a"));
        assert_eq!(nodes[2].obfs_param.as_deref(), Some("b"));
        let ws = nodes[3].ws_opts.as_ref().unwrap();
        assert_eq!(ws.host.as_deref(), Some("cdn.test"));
        assert_eq!(ws.path.as_deref(), Some("/app"));
        assert_eq!(nodes[3].servername.as_deref(), Some("tls.test"));
        assert_eq!(nodes[4].uuid.as_deref(), Some(ID));
        assert!(nodes[5].tls);
        assert_eq!(nodes[5].password.as_deref(), Some("p@+:"));
    }
}

#[test]
fn ini_reads_only_local_proxy_sections_and_bare_lists() {
    let body = format!(
        r#"[General]
ignore = http, bad.test, 80
[Proxy]
West = https, web.test, 443, user, pass, sni=tls.test
East = ss, ss.test, 42, encrypt-method=aes-128-gcm, password="a,b=c", udp-relay=true
[Rule]
ignore = socks5, bad.test, 81
[server_local]
vmess=vm.test:443,method=auto,password={ID},obfs=wss,obfs-host=ws.test,obfs-uri=/v,tag=VM
[server_remote]
http=bad.test:100,tag=bad"#
    );
    let nodes = NodeList::parse(body.as_bytes()).unwrap().proxies;
    assert_eq!(nodes.len(), 3);
    assert!(nodes[0].tls);
    assert_eq!(nodes[0].username.as_deref(), Some("user"));
    assert_eq!(nodes[1].password.as_deref(), Some("a,b=c"));
    assert_eq!(nodes[2].uuid.as_deref(), Some(ID));
    assert!(nodes[2].tls);
    assert_eq!(
        nodes[2].ws_opts.as_ref().unwrap().path.as_deref(),
        Some("/v")
    );
    assert_eq!(one("shadowsocks=a.test:99, method=none, password=p, ssr-protocol=origin, obfs=plain, tag=SSR").kind, "ssr");
    let socks = one("Local = socks5, 127.0.0.1, 8080, username=user, password=pass");
    assert_eq!(socks.password.as_deref(), Some("pass"));
}

#[test]
fn preserves_transports_and_reality_settings() {
    let grpc = one(&format!(
        "vless://{ID}@a.test:443?type=grpc&security=reality&sni=tls.test&pbk=example&sid=0102&fp=chrome&serviceName=echo&mode=multi"
    ));
    assert_eq!(grpc.reality_opts.unwrap().short_id, "0102");
    let opts = grpc.grpc_opts.unwrap();
    assert!(opts.multi_mode);
    assert_eq!(opts.grpc_service_name.as_deref(), Some("echo"));
    let ws = one(
        "W = trojan, t.test, 443, password=p, ws=true, ws-path=/app, ws-headers=Host:cdn.test|X-Test:one",
    );
    assert_eq!(ws.ws_opts.unwrap().headers["X-Test"], "one");
    let upgrade = one("trojan://p@a.test:443?type=httpupgrade&path=%2Fapp&host=cdn.test");
    assert_eq!(
        upgrade.httpupgrade_opts.unwrap().path.as_deref(),
        Some("/app")
    );
    let xhttp = one(&format!(
        "vless://{ID}@x.test:443?security=tls&type=xhttp&mode=stream-up&path=%2F"
    ));
    assert_eq!(xhttp.xhttp_opts.unwrap().mode.as_deref(), Some("stream-up"));
}

#[test]
fn preserves_credentials_quic_and_anytls_settings() {
    let https = one("https://user:p%40ss@a.test:443#HTTP");
    assert_eq!(https.password.as_deref(), Some("p@ss"));
    let hy =
        one("hy2://p@h.test:443,1000-1009?obfs=salamander&obfs-password=key&alpn=h3&sni=tls.test");
    assert_eq!(hy.ports.as_deref(), Some("443,1000-1009"));
    assert_eq!(hy.obfs_password.as_deref(), Some("key"));
    let tuic = one(&format!(
        "tuic://{ID}:p@t.test:443?congestion_control=bbr&alpn=h3"
    ));
    assert_eq!(tuic.uuid.as_deref(), Some(ID));
    assert_eq!(tuic.congestion_controller.as_deref(), Some("bbr"));
    let any = one("anytls=a.test:443, password=p, tls-host=tls.test, tag=any");
    assert!(any.tls);
    assert_eq!(any.servername.as_deref(), Some("tls.test"));
    let hy = one(
        "H = hysteria2, h.test, 443, password=p, salamander-password=k, port-hopping=1000;1002-1003",
    );
    assert_eq!(hy.obfs.as_deref(), Some("salamander"));
    assert_eq!(hy.ports.as_deref(), Some("1000,1002-1003"));
}

#[test]
fn invalid_or_unsupported_options_never_become_plain_connections() {
    for body in [
        "ss://aes-128-gcm:secret@s.test:99/?plugin=unknown",
        "trojan://secret@t.test:443?security=none",
        "trojan://secret@t.test:443?security=tls&security=none",
        "anytls://secret@t.test:443?insecure=1",
        "vmess://secret",
        "server = http, h.test, 80, username=secret",
        "proxy = ss, h.test, 90, method=aes-256-gcm, password=secret, obfs=unknown",
        "vless=v.test:80,password=secret,method=none,obfs=unknown,tag=test",
        "[Rule]\nsecret = http, a.test, 80",
        "proxies: [{password: secret}]",
        "<html>secret</html>",
    ] {
        let err = NodeList::parse(body.as_bytes()).err().expect("must reject");
        assert!(!format!("{err:#}").contains("secret"));
    }
}

#[test]
fn skipped_entries_cannot_change_standby_indices() {
    for text in [
        "unknown://a.test:80\nhttp://b.test:80",
        "[Proxy]\nA = unknown, a.test, 80\nB = http, b.test, 80",
    ] {
        assert_eq!(one(text).server, "b.test");
        assert!(NodeList::parse_standby(text.as_bytes()).is_err());
    }
    let nodes = NodeList::parse_standby(b"http://a.test:80\nhttp://b.test:80")
        .unwrap()
        .proxies;
    assert_eq!(nodes[1].server, "b.test");
}

#[test]
fn surfboard_and_quantumult_entries_build_tcp_connectors() {
    let config = format!(
        r#"[Proxy]
[JP] Snell = snell, a.test, 443, psk="p,=", version=5, reuse=false
Any = anytls, a.test, 443, "p,a=", sni=tls.test
TU = tuic-v5, t.test, 443, uuid={ID}, password=p, alpn=h3
HY = hysteria2, h.test, 443, password=p, download-bandwidth=100, port-hopping="1234;5000-6000", port-hopping-interval=30, gecko-password=example
[server_local]
shadowsocks=s.test:443, method=aes-128-gcm, password=p, obfs=over-tls, obfs-host=tls.test, tls-verification=true, tag=SS
vless=v.test:443, password={ID}, method=none, obfs=wss, obfs-host=tls.test, obfs-uri=/path, tag=VL"#
    );
    let nodes = NodeList::parse(config.as_bytes()).unwrap().proxies;
    assert_eq!(
        nodes.iter().map(|n| &*n.kind).collect::<Vec<_>>(),
        ["snell", "anytls", "tuic", "hysteria2", "ss", "vless"]
    );
    assert_eq!(nodes[0].psk.as_deref(), Some("p,="));
    assert_eq!(nodes[1].password.as_deref(), Some("p,a="));
    assert!(nodes[4].tls);
    for node in nodes {
        crate::outbound::Connector::from_node(&node).unwrap();
    }
}

#[test]
fn shadowrocket_and_sip002_keep_labels_passwords_and_transport() {
    let user = URL_SAFE_NO_PAD.encode(format!("auto:{ID}@vm.test:443"));
    let vm = one(&format!(
        "vmess://{user}?remarks=West%20Coast&obfs=websocket&obfsParam=%7B%22Host%22%3A%22cdn.test%22%7D&path=%2Fapp&tls=1&alterId=0"
    ));
    assert_eq!(vm.name, "West Coast");
    assert_eq!(vm.uuid.as_deref(), Some(ID));
    assert_eq!(
        vm.ws_opts.as_ref().unwrap().host.as_deref(),
        Some("cdn.test")
    );
    assert!(vm.tls);
    crate::outbound::Connector::from_node(&vm).unwrap();
    let user = STANDARD_NO_PAD.encode("aes-128-gcm:a+b:pass");
    let ss = one(&format!(
        "ss://{user}@ss.test:443/?plugin=v2ray-plugin%3Bmode%3Dwebsocket%3Btls%3Bhost%3Dcdn.test%3Bpath%3D%2Fapp%3Bmux%3D0#Proxy"
    ));
    assert_eq!(ss.password.as_deref(), Some("a+b:pass"));
    let opts = ss.plugin_opts.as_ref().unwrap();
    assert!(opts.tls);
    assert_eq!(opts.path.as_deref(), Some("/app"));
    crate::outbound::Connector::from_node(&ss).unwrap();
    let socks = STANDARD_NO_PAD.encode("user:p@ss");
    let node = one(&format!("socks://{socks}@s.test:1080?remarks=Relay"));
    assert_eq!(node.username.as_deref(), Some("user"));
    assert_eq!(node.password.as_deref(), Some("p@ss"));
    assert_eq!(node.name, "Relay");
}

#[test]
fn keeps_yaml_indentation_and_handles_short_bare_entries() {
    let node = one(
        "\n  port: 7890\n  proxies: [{name: a, type: ss, server: s.test, port: 443, password: 123, cipher: aes-128-gcm}]",
    );
    assert_eq!(node.password.as_deref(), Some("123"));
    assert_eq!(one("http=127.0.0.1:8888").kind, "http");
    assert_eq!(one("London: A = https, a.test, 443").name, "London: A");
}

#[test]
fn each_tuic_version_preserves_its_credentials() {
    let config = format!(
        "tuic://local%3Avalue@udp.test:443?alpn=h3#v4\ntuic://{ID}:p%40ss@udp.test:443#v5\n\
         [Proxy]\nA = tuic, udp.test, 443, token=local:value\nB = tuic-v5, udp.test, 443, uuid={ID}, password=p@ss"
    );
    let nodes = NodeList::parse(config.as_bytes()).unwrap().proxies;
    assert_eq!(nodes.len(), 4);
    for [v4, v5] in nodes.as_chunks::<2>().0 {
        assert_eq!(v4.token.as_deref(), Some("local:value"));
        assert!(v4.uuid.is_none() && v4.password.is_none());
        assert_eq!(v5.uuid.as_deref(), Some(ID));
        assert_eq!(v5.password.as_deref(), Some("p@ss"));
        assert!(v5.token.is_none());
        for node in [v4, v5] {
            crate::outbound::Connector::from_node(node).unwrap();
        }
    }
}

#[test]
fn aliases_and_plugins_are_usable_and_remain_distinct() {
    for (input, kind) in [
        ("snell://key@s.test:123", "snell"),
        (
            "hysteria://a.test:123?auth=p&upmbps=100&downmbps=100&peer=tls.test&protocol=udp",
            "hysteria",
        ),
        ("trojan-go://p@t.test:443?type=ws&path=%2Fproxy", "trojan"),
        ("socks5+tls://user:pw@edge.test:443", "socks5"),
        (
            "C = h2-connect, h.test, 443, username=user, password=p",
            "h2-connect",
        ),
        (
            "ss://aes-128-gcm:pw@s.test:443/?plugin=obfs-local%3Bobfs%3Dtls%3Bobfs-host%3Dcdn.test",
            "ss",
        ),
        (
            "shadowsocks=s.test:443, method=aes-128-gcm, password=p, obfs=http, obfs-host=www.test, obfs-uri=/path",
            "ss",
        ),
        ("ss://aes-256-cfb:p@s.test:443", "ss"),
        (
            "ssh://user:pw@ssh.test:22?hk=SHA256%3AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
            "ssh",
        ),
    ] {
        let node = one(input);
        assert_eq!(node.kind, kind);
        if kind == "socks5" {
            assert!(node.tls);
        }
        if input.contains("obfs") {
            assert!(!node.tls);
            assert_eq!(node.plugin.as_deref(), Some("obfs"));
        }
        crate::outbound::Connector::from_node(&node).unwrap();
    }
}

#[test]
fn quoted_ports_and_alpn_work_in_yaml_and_json() {
    for body in [
        r#"{"proxies":[{"name":"A","type":"anytls","server":"a.test","port":"443","password":"p","alpn":"h2,http/1.1"}]}"#,
        "proxies: [{name: A, type: anytls, server: a.test, port: '443', password: p, alpn: [h2, http/1.1]}]",
    ] {
        let node = one(body);
        assert_eq!(node.port, 443);
        assert_eq!(node.alpn.as_ref().unwrap(), &["h2", "http/1.1"]);
        crate::outbound::Connector::from_node(&node).unwrap();
    }
}

#[test]
fn limits_apply_before_skipping_invalid_records() {
    let partial = "unknown://bad\n".repeat(MAX_SUBSCRIPTION_NODES);
    assert!(NodeList::parse(format!("{partial}http://valid.test:80").as_bytes()).is_err());
    let line = format!("http://valid.test:80#{}", "A".repeat(65536));
    assert!(NodeList::parse(STANDARD.encode(line).as_bytes()).is_err());
    let data = STANDARD_NO_PAD.encode(STANDARD.encode("http://s.test:80"));
    assert!(NodeList::parse(data.as_bytes()).is_err());
}

#[test]
fn raw_http_settings_are_preserved_across_formats() {
    for input in [
        format!("vless=v.test:443,method=none,password={ID},obfs=http,obfs-host=cdn.test,obfs-uri=/path,tag=V"),
        format!("vless://{ID}@v.test:443?type=tcp&headerType=http&host=cdn.test&path=%2Fpath#V"),
        format!("vmess://{}", STANDARD.encode(format!(r#"{{"add":"v.test","port":443,"id":"{ID}","net":"tcp","type":"http","host":"cdn.test","path":"/path"}}"#))),
        format!("proxies: [{{name: V, type: vless, server: v.test, port: 443, uuid: {ID}, network: http, http-opts: {{headers: {{Host: [cdn.test]}}, path: [/path]}}}}]"),
    ] {
        let node = one(&input);
        let http = node.http_opts.as_ref().unwrap();
        assert_eq!(http.path.as_ref().unwrap(), &["/path"]);
        assert_eq!(http.headers["Host"], &["cdn.test"]);
        crate::outbound::Connector::from_node(&node).unwrap();
    }
}

#[test]
fn naive_links_preserve_negotiated_transport() {
    for (scheme, h3) in [("naive+https", false), ("naive+quic", true)] {
        let node = one(&format!("{scheme}://user:p@proxy.test"));
        assert_eq!(node.kind, "naive");
        assert_eq!(node.port, 443);
        assert_eq!(node.h3, h3);
        crate::outbound::Connector::from_node(&node).unwrap();
    }
    assert!(NodeList::parse(b"naive+https://user:p@proxy.test?h3=true").is_err());
}

#[test]
fn mieru_normalizes_tcp_and_retains_requested_tls() {
    for body in [
        "mierus://alice:p@a.test?profile=West&port=443&protocol=TCP&multiplexing=MULTIPLEXING_LOW",
        "mieru=a.test:443, username=alice, password=p, over-tls=true, tls13=true, tls-host=a.test, tag=West",
        "West = mieru, a.test, 443, alice, p, over-tls=true, tls13=true, sni=a.test",
        "proxies: [{name: West, type: mieru, server: a.test, port: 443, transport: TCP, username: alice, password: p}]",
    ] {
        let node = one(body);
        assert_eq!(node.kind, "mieru");
        assert_eq!(node.port, 443);
        assert_eq!(node.name, "West");
        assert_eq!(node.username.as_deref(), Some("alice"));
        assert_eq!(node.tls, body.contains("over-tls"));
        assert_eq!(node.tls13, body.starts_with("West ="));
        crate::outbound::Connector::from_node(&node).unwrap();
    }
}

#[test]
fn quantumult_legacy_tls_hint_keeps_tls_and_verification() {
    for line in [
        "trojan=a.test:443, password=p, over-tls=true, tls-verification=true, tls13=true"
            .to_owned(),
        format!(
            "vmess=a.test:443, method=chacha20-poly1305, password={ID}, obfs=over-tls, tls13=true"
        ),
        format!("vless=a.test:443, method=none, password={ID}, obfs=wss, tls13=false"),
        "shadowsocks=a.test:443, method=aes-128-gcm, password=p, obfs=wss, tls13=true".to_owned(),
    ] {
        let node = one(&line);
        assert!(node.tls && !node.tls13 && !node.skip_cert_verify);
        crate::outbound::Connector::from_node(&node).unwrap();
    }
    for invalid in [
        "trojan=a.test:443, password=p, tls-verification=false, tls13=true",
        "trojan=a.test:443, password=p, tls13=unknown",
        "http=a.test:80, tls13=true",
    ] {
        assert!(NodeList::parse(invalid.as_bytes()).is_err());
    }
    let node = one(&format!(
        "vmess=a.test:443, method=none, password={ID}, obfs=over-tls, tls13=true"
    ));
    assert_eq!(node.cipher.as_deref(), Some("none"));
    assert!(crate::outbound::Connector::from_node(&node).is_err());
}

#[test]
fn quantumult_hopping_ports_accept_unquoted_ranges_only() {
    let base = "hysteria2=h.test:443, password=p, port-hopping=443,";
    let node = one(&format!(
        "{base}2000-2010, 8443, port-hopping-interval=20, tag=HY"
    ));
    assert_eq!(node.ports.as_deref(), Some("443,2000-2010,8443"));
    assert_eq!(node.name, "HY");
    crate::outbound::Connector::from_node(&node).unwrap();
    assert!(NodeList::parse(format!("{base}invalid, tag=HY").as_bytes()).is_err());
    assert!(NodeList::parse(b"trojan=h.test:443, password=p, 1234, tag=T").is_err());
}

#[test]
fn normalizes_yaml_protocol_aliases_without_weakening_version_checks() {
    for (kind, options, expected) in [
        ("hy2", "password: p", "hysteria2"),
        ("TUIC-v4", "token: p", "tuic"),
        ("socks5-tls", "user: alice, pass: p", "socks5"),
        ("shadowsocks", "method: aes-128-gcm, password: p", "ss"),
        (
            "Snell",
            "version: 1, psk: p, obfs-opts: {mode: tls, host: local.test}",
            "snell",
        ),
    ] {
        let node = one(&format!(
            "proxies: [{{type: {kind}, server: a.test, port: 443, name: A, {options}}}]"
        ));
        assert_eq!(node.kind, expected);
        if kind == "socks5-tls" {
            assert!(node.tls);
        }
        crate::outbound::Connector::from_node(&node).unwrap();
    }
    let node = one("proxies: [{type: tuic-v5, name: A, server: a.test, port: 443, token: v4}]");
    assert!(crate::outbound::Connector::from_node(&node).is_err());
}

#[test]
fn quantumult_alpn_and_snell_variants() {
    let node = one(
        "anytls=a.test:443, password=p, over-tls=true, tls-alpn=02683208687474702f312e31, tag=A",
    );
    assert_eq!(node.alpn.unwrap(), ["h2", "http/1.1"]);
    assert!(NodeList::parse(b"anytls=a.test:443, password=p, tls-alpn=056832, tag=A").is_err());
    let snell = one("S = snell, s.test, 443, psk=p, obfs=tls, obfs-host=a.test");
    assert_eq!(snell.version, Some(1));
    crate::outbound::Connector::from_node(&snell).unwrap();
    for version in 1..=5 {
        let node = one(&format!(
            "snell://p@s.test:443?version={version}&obfs=http&obfs-host=a.test&obfs-uri=%2Ftest"
        ));
        assert_eq!(node.version, Some(version));
        crate::outbound::Connector::from_node(&node).unwrap();
    }
}

#[test]
fn preserves_udp_opt_out_and_explicit_encapsulation_for_each_format() {
    use crate::outbound::datagram::supported;

    for node in [
        one("proxies: [{name: local, type: socks5, server: node.test, port: 1080, udp: false}]"),
        one("socks5://node.test:1080?udp=0"),
        one("[Proxy]\nlocal = socks5, node.test, 1080, udp-relay=false"),
    ] {
        assert_eq!(node.udp, Some(false));
        assert!(!supported(&node));
    }
    let vmess = STANDARD.encode(format!(
        r#"{{"add":"node.test","id":"{ID}","port":443,"udp":false,"packetEncoding":"xudp"}}"#
    ));
    let node = one(&format!("vmess://{vmess}"));
    assert_eq!(node.packet_encoding.as_deref(), Some("xudp"));
    assert!(!supported(&node));
    let node = one(&format!("tuic://{ID}:p@node.test:443?udp_relay_mode=quic"));
    assert_eq!(node.udp_relay_mode.as_deref(), Some("quic"));
    assert!(supported(&node));
    let node = one(&format!("vless://{ID}@node.test:443?packetEncoding=xudp"));
    assert_eq!(node.packet_encoding.as_deref(), Some("xudp"));
    assert!(supported(&node));
    let node = one(
        "proxies: [{name: test, type: socks5, server: node.test, port: 1080, udp-over-tcp: {enabled: true, version: 2}}]",
    );
    assert!(!supported(&node));
    let node = one("socks5://node.test:1080?udp=true&uot=1");
    assert!(!supported(&node));
    assert!(NodeList::parse(b"socks5://node.test:1080?udp=1&udp-relay=0").is_err());
}
