use super::*;
use crate::config::{
    GrpcOptions, HttpOptions, PluginOptions, RawHttpOptions, WsOptions, XhttpOptions,
};

pub(super) fn take(opts: &mut Options, keys: &[&str]) -> Option<String> {
    keys.iter().find_map(|key| opts.remove(*key))
}

pub(super) fn flag(value: Option<String>) -> Option<bool> {
    match value.as_deref() {
        None => Some(false),
        Some("true" | "1") => Some(true),
        Some("false" | "0") => Some(false),
        _ => None,
    }
}

pub(super) fn configure(mut node: Node, mut opts: Options) -> Option<Node> {
    let kind = node.kind.as_str();
    if let Some(value) = take(&mut opts, &["udp", "udp-relay"]) {
        node.udp = Some(flag(Some(value))?);
    }
    if let Some(value) = take(&mut opts, &["udp-over-tcp", "uot"]) {
        node.udp_over_tcp = Some(flag(Some(value))?);
    }
    if let Some(value) = opts.remove("xudp") {
        node.xudp = Some(flag(Some(value))?);
    }
    if let Some(value) = opts.remove("packet-addr") {
        node.packet_addr = Some(flag(Some(value))?);
    }
    if let Some(value) = take(&mut opts, &["packet-encoding", "packetencoding"]) {
        node.packet_encoding = Some(value);
    }
    node.udp_relay_mode = take(&mut opts, &["udp-relay-mode", "udp_relay_mode"]);
    if let Some(value) = opts.remove("max-udp-relay-packet-size") {
        node.max_udp_relay_packet_size = Some(value.parse().ok()?);
    }
    let mandatory_tls = matches!(
        kind,
        "https"
            | "h2-connect"
            | "masque"
            | "trust-tunnel"
            | "naive"
            | "trojan"
            | "hysteria"
            | "hysteria2"
            | "tuic"
            | "anytls"
    ) || node.tls;
    let tls = take(&mut opts, &["tls", "over-tls", "security"]);
    node.tls = match tls.as_deref() {
        Some("tls" | "true" | "1") => true,
        Some("none" | "false" | "0") if !mandatory_tls => false,
        Some("reality") if kind == "vless" && opts.contains_key("pbk") => true,
        None if kind == "vless" && opts.contains_key("reality-public-key") => true,
        None => mandatory_tls,
        _ => return None,
    };

    if kind == "mieru" {
        node.network = take(&mut opts, &["transport", "protocol"]);
        node.multiplexing = opts.remove("multiplexing");
        if opts
            .remove("handshake-mode")
            .is_some_and(|v| v != "HANDSHAKE_STANDARD")
        {
            return None;
        }
    }
    if kind == "ssh" {
        node.server_fingerprint = take(&mut opts, &["server-fingerprint", "hk"]);
    }
    if matches!(kind, "trust-tunnel" | "naive") {
        node.h3 = flag(opts.remove("h3"))?;
    }
    if matches!(kind, "ssr" | "snell" | "ssh" | "socks4" | "socks4a") && node.tls {
        return None;
    }
    if kind == "snell" && matches!(opts.get("obfs").map(String::as_str), Some("tls" | "http")) {
        node.obfs_opts = Some(Box::new(simple_obfs(&mut opts)?));
    } else if kind == "ss" && matches!(opts.get("obfs").map(String::as_str), Some("tls" | "http")) {
        if node.plugin.is_some() || node.tls {
            return None;
        }
        node.plugin = Some("obfs".into());
        node.plugin_opts = Some(Box::new(simple_obfs(&mut opts)?));
    } else if matches!(kind, "vmess" | "vless" | "trojan" | "ss") {
        transport(&mut node, &mut opts)?;
    }
    if node.tls {
        node.tls13 = flag(opts.remove("tls13"))?;
        node.servername =
            take(&mut opts, &["sni", "peer", "tls-host", "obfs-host"]).or(node.servername);
        node.client_fingerprint = take(&mut opts, &["fp", "client-fingerprint"]);
        node.alpn = opts
            .remove("alpn")
            .map(|v| v.split([',', ';']).map(|p| p.trim().to_string()).collect());
        if let Some(encoded) = opts.remove("tls-alpn") {
            if node.alpn.is_some() {
                return None;
            }
            node.alpn = Some(quantumult_alpn(&encoded)?);
        }
        if node.kind == "vless"
            && let Some(public_key) = take(
                &mut opts,
                &["pbk", "reality-base64-pubkey", "reality-public-key"],
            )
        {
            if public_key.is_empty() || tls.as_deref() == Some("tls") {
                return None;
            }
            let short_id = take(
                &mut opts,
                &["sid", "reality-hex-shortid", "reality-short-id"],
            )
            .unwrap_or_default();
            node.reality_opts = Some(Reality {
                public_key,
                short_id,
            });
        }
    }
    if matches!(node.kind.as_str(), "hysteria" | "hysteria2") {
        node.down = take(&mut opts, &["download-bandwidth", "down", "downmbps"]);
        node.up = take(&mut opts, &["upload-bandwidth", "up", "upmbps"]);
        if node.kind == "hysteria" {
            node.protocol = opts.remove("protocol");
        }
    }
    if matches!(node.kind.as_str(), "tuic" | "hysteria2") {
        if let Some(ports) = take(&mut opts, &["mport", "ports", "port-hopping"]) {
            if node.ports.is_some() {
                return None;
            }
            node.ports = Some(ports.replace(';', ","));
        }
        if node.kind == "hysteria2" {
            node.hop_interval = take(
                &mut opts,
                &["port-hopping-interval", "hop-interval", "hopinterval"],
            );
            node.obfs = opts.remove("obfs");
            node.obfs_password = opts.remove("obfs-password");
            for mode in ["salamander", "gecko"] {
                if let Some(password) = opts.remove(&format!("{mode}-password")) {
                    if node.obfs.is_some() || node.obfs_password.is_some() {
                        return None;
                    }
                    node.obfs = Some(mode.into());
                    node.obfs_password = Some(password);
                }
            }
            if node.obfs.is_some() != node.obfs_password.is_some() {
                return None;
            }
        } else {
            node.disable_sni = flag(take(&mut opts, &["disable_sni", "disable-sni"]))?;
            node.congestion_controller = take(
                &mut opts,
                &[
                    "congestion_control",
                    "congestion-controller",
                    "congestion-control",
                ],
            );
        }
    }

    opts.iter()
        .all(|(k, v)| compatible_option(k, v))
        .then_some(node)
}

fn quantumult_alpn(hex: &str) -> Option<Vec<String>> {
    if hex.is_empty() || hex.len() > 8192 || !hex.len().is_multiple_of(2) || !hex.is_ascii() {
        return None;
    }
    let bytes = (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).ok())
        .collect::<Option<Vec<_>>>()?;
    let mut parts = bytes.as_slice();
    let mut protocols = Vec::new();
    while let Some((&len, rest)) = parts.split_first() {
        if len == 0 || protocols.len() == 16 {
            return None;
        }
        let (protocol, tail) = rest.split_at_checked(len.into())?;
        protocols.push(std::str::from_utf8(protocol).ok()?.to_owned());
        parts = tail;
    }
    Some(protocols)
}

fn compatible_option(key: &str, value: &str) -> bool {
    match key {
        "tfo" | "tcp-fast-open" | "fast-open" | "server_check_url" | "test-url" => true,
        "skip-cert-verify" | "insecure" | "allowinsecure" | "allow_insecure" | "tls13"
        | "reuse" => matches!(value, "false" | "0"),
        "tls-verification" | "vmess-aead" | "aead" => matches!(value, "true" | "1"),
        "spx" => matches!(value, "" | "/"),
        "headertype" | "obfs" => value == "none",
        _ => false,
    }
}

pub(super) fn simple_obfs(opts: &mut Options) -> Option<PluginOptions> {
    let mode = opts.remove("obfs")?;
    if !matches!(mode.as_str(), "http" | "tls") {
        return None;
    }
    Some(PluginOptions {
        mode: Some(mode),
        host: opts.remove("obfs-host"),
        uri: opts.remove("obfs-uri"),
        ..Default::default()
    })
}

fn transport(node: &mut Node, opts: &mut Options) -> Option<()> {
    let mut network = take(opts, &["network", "type"]);
    for kind in ["ws", "grpc", "xhttp"] {
        if flag(opts.remove(kind))? && network.replace(kind.to_owned()).is_some() {
            return None;
        }
    }
    if let Some(obfs) = opts.remove("obfs") {
        match obfs.as_str() {
            "none" => (),
            "over-tls" => node.tls = true,
            "http" if matches!(node.kind.as_str(), "vmess" | "vless") && network.is_none() => {
                network = Some("http".into());
            }
            "vmess-http" if node.kind == "ss" && network.is_none() => {
                network = Some("http".into());
            }
            "ws" | "websocket" | "wss" if network.is_none() => {
                if obfs == "wss" {
                    node.tls = true;
                }
                network = Some("ws".into());
            }
            _ => return None,
        }
    }
    if opts
        .get("headertype")
        .is_some_and(|header| header == "http")
    {
        if !matches!(network.as_deref(), None | Some("raw" | "tcp")) {
            return None;
        }
        opts.remove("headertype");
        network = Some("http".into());
    }
    if network.as_deref() == Some("ws") && flag(opts.remove("ws-http-upgrade"))? {
        network = Some("httpupgrade".into());
    }
    match network.as_deref() {
        None | Some("tcp" | "raw") => {
            if opts.get("path").is_some_and(|path| path == "/") {
                opts.remove("path");
            }
        }
        Some("http") => {
            let split = |value: String| value.split(',').map(|s| s.trim().to_owned()).collect();
            let mut http = RawHttpOptions {
                path: take(opts, &["path", "obfs-uri"]).map(split),
                ..Default::default()
            };
            if let Some(host) = take(opts, &["host", "obfs-host"]) {
                http.headers.insert("Host".into(), split(host));
            }
            node.http_opts = Some(Box::new(http));
        }
        Some("ws" | "httpupgrade" | "xhttp") => {
            let path = take(opts, &["path", "ws-path", "xhttp-path", "obfs-uri"]);
            let mut host = take(opts, &["host", "ws-host", "xhttp-host", "obfs-host"]);
            let mut headers = std::collections::BTreeMap::new();
            if let Some(raw) = take(opts, &["ws-headers", "xhttp-headers"]) {
                for field in raw.split('|') {
                    let (key, value) = field.split_once(':')?;
                    let value = value.trim().to_owned();
                    if key.trim().eq_ignore_ascii_case("host") {
                        host = Some(value);
                    } else {
                        headers.insert(key.trim().to_owned(), value);
                    }
                }
            }
            if node.tls {
                node.servername = host.clone();
            }
            match network.as_deref()? {
                "ws" => {
                    node.ws_opts = Some(Box::new(WsOptions {
                        path,
                        headers,
                        host,
                        ..Default::default()
                    }));
                }
                "httpupgrade" => {
                    node.httpupgrade_opts = Some(Box::new(HttpOptions {
                        path,
                        headers,
                        host,
                        ..Default::default()
                    }))
                }
                _ => {
                    node.xhttp_opts = Some(Box::new(XhttpOptions {
                        path,
                        headers,
                        host,
                        mode: take(opts, &["mode", "xhttp-mode"]),
                        ..Default::default()
                    }))
                }
            }
        }
        Some("grpc") => {
            node.grpc_opts = Some(Box::new(GrpcOptions {
                grpc_service_name: take(opts, &["servicename", "grpc-service-name"]),
                authority: take(opts, &["authority", "grpc-authority"]),
                multi_mode: match take(opts, &["mode", "grpc-mode"]).as_deref() {
                    Some("multi") => true,
                    None | Some("gun" | "") => false,
                    _ => return None,
                },
                ..Default::default()
            }));
        }
        _ => return None,
    }
    node.network = network;
    Some(())
}
