use super::*;
use std::collections::BTreeMap;

pub(super) fn validate_options(node: &Node) -> Result<()> {
    node.validate_private_options()?;
    if node.uses_local_identity() {
        ensure!(
            node.server
                .parse()
                .is_ok_and(crate::private_udp::gateway_ip),
            "invalid Fastway mTLS endpoint or identity"
        );
    }
    let kind = node.kind.as_str();
    // Keep unmodeled TCP routing, authentication and transport settings out of
    // the fast path. Only metadata and optional performance/UDP hints may be ignored.
    for option in node.extra.keys() {
        match option.as_str() {
            "udp-over-tcp-version"
            | "tfo"
            | "tcp-fast-open"
            | "fast-open"
            | "mptcp"
            | "icon"
            | "test-url"
            | "server-check-url" => {}
            "reduce-rtt" | "max-open-streams" | "heartbeat-interval" | "request-timeout"
                if kind == "tuic" => {}
            "idle-session-check-interval" | "idle-session-timeout" | "min-idle-session"
                if kind == "anytls" => {}
            "disable-mtu-discovery" | "recv-window-conn" | "recv-window" | "bbr-profile"
                if matches!(kind, "hysteria" | "hysteria2" | "tuic") => {}
            _ => bail!("unsupported node option"),
        }
    }
    if matches!(kind, "vless" | "vmess" | "ss" | "ssr" | "http" | "socks5")
        && !node.tls
        && node.reality_opts.is_none()
        && !node.plugin_opts.as_ref().is_some_and(|p| p.tls)
    {
        ensure!(
            node.servername.as_deref().is_none_or(str::is_empty)
                && node.client_fingerprint.as_deref().is_none_or(str::is_empty)
                && node.alpn.as_ref().is_none_or(Vec::is_empty),
            "TLS parameters without TLS"
        );
    }
    ensure!(node.reuse != Some(true), "connection reuse is unsupported");
    if let Some(version) = node.version {
        ensure!(
            matches!(
                (kind, version),
                ("tuic", 4 | 5) | ("snell", 1..=5) | ("mieru", 3) | ("anytls", 2)
            ),
            "unsupported node version"
        );
    }
    ensure!(
        !node.skip_cert_verify,
        "certificate verification is required"
    );
    ensure!(
        !node.tls13
            || matches!(
                kind,
                "mieru" | "anytls" | "hysteria" | "hysteria2" | "tuic" | "masque"
            )
            || node.h3,
        "cannot enforce TLS 1.3 on this transport"
    );
    ensure!(
        kind == "mieru" || node.multiplexing.is_none(),
        "unsupported multiplexing"
    );
    ensure!(
        kind == "snell" || node.obfs_opts.is_none(),
        "unexpected obfuscation options"
    );
    if node.username.is_some() {
        ensure!(
            matches!(
                kind,
                "http"
                    | "https"
                    | "h2-connect"
                    | "socks4"
                    | "socks4a"
                    | "socks5"
                    | "masque"
                    | "trust-tunnel"
                    | "naive"
                    | "mieru"
                    | "ssh"
            ),
            "unexpected upstream username"
        );
    }
    if node.token.is_some()
        || node.congestion_controller.is_some()
        || node.disable_sni
        || node.udp_relay_mode.is_some()
        || node.max_udp_relay_packet_size.is_some()
    {
        ensure!(kind == "tuic", "unexpected TUIC options");
    }
    if node.auth.is_some() || node.auth_str.is_some() {
        ensure!(kind == "hysteria", "unexpected Hysteria authentication");
    }
    if node.up.is_some() || node.down.is_some() {
        ensure!(
            matches!(kind, "hysteria" | "hysteria2"),
            "unexpected bandwidth settings"
        );
    }
    if node.ports.is_some() || node.obfs_password.is_some() || node.hop_interval.is_some() {
        ensure!(kind == "hysteria2", "unexpected Hysteria 2 options");
    }
    if node.protocol.is_some() {
        ensure!(
            matches!(kind, "ssr" | "hysteria"),
            "unexpected protocol option"
        );
    }
    if node.obfs.is_some() {
        ensure!(
            matches!(kind, "ssr" | "hysteria" | "hysteria2"),
            "unexpected protocol or obfuscation settings"
        );
    }
    if node.obfs_param.is_some() || node.protocol_param.is_some() {
        ensure!(kind == "ssr", "unexpected SSR options");
    }
    if node.encryption.is_some() || node.flow.as_deref().is_some_and(|s| !s.is_empty()) {
        ensure!(kind == "vless", "unexpected VLESS settings");
    }
    if node.server_fingerprint.is_some() || node.host_key.is_some() {
        ensure!(kind == "ssh", "unexpected SSH host key");
    }
    ensure!(
        !node.h3 || matches!(kind, "trust-tunnel" | "naive"),
        "unexpected H3 flag"
    );
    ensure!(
        node.psk.is_none() || kind == "snell",
        "unexpected pre-shared key"
    );
    Ok(())
}

pub(super) fn node_definition(node: &Node) -> Result<Value> {
    let address = &node.server;
    let port = node.port;
    let (protocol, settings) = match node.kind.as_str() {
        "vless" => {
            let id = node.uuid.as_deref().context("VLESS UUID is missing")?;
            (
                "vless",
                json!({"vnext": [{"address": address, "port": port, "users": [{
                    "id": id, "encryption": node.encryption.as_deref().unwrap_or("none"),
                    "flow": node.flow.as_deref().unwrap_or_default()
                }]}]}),
            )
        }
        "vmess" => {
            ensure!(node.alter_id == 0, "legacy VMess is unsupported");
            let id = node.uuid.as_deref().context("VMess UUID is missing")?;
            (
                "vmess",
                json!({"vnext": [{"address": address, "port": port, "users": [{
                    "id": id, "alterId": 0, "security": node.cipher.as_deref().unwrap_or("auto")
                }]}]}),
            )
        }
        "ss" => {
            let password = node
                .password
                .as_deref()
                .context("Shadowsocks password is missing")?;
            let cipher = node
                .cipher
                .as_deref()
                .context("Shadowsocks cipher is missing")?;
            (
                "shadowsocks",
                json!({"servers": [{"address": address, "port": port, "password": password, "method": cipher}]}),
            )
        }
        "trojan" => {
            let password = node
                .password
                .as_deref()
                .context("Trojan password is missing")?;
            (
                "trojan",
                json!({"servers": [{"address": address, "port": port, "password": password}]}),
            )
        }
        "http" | "https" | "socks5" => {
            ensure!(
                raw_tcp(node) && node.reality_opts.is_none(),
                "unsupported upstream transport"
            );
            let protocol = if node.kind == "socks5" {
                "socks"
            } else {
                "http"
            };
            let mut server = json!({"address": address, "port": port});
            match (&node.username, &node.password) {
                (Some(user), Some(pass)) => server["users"] = json!([{"user": user, "pass": pass}]),
                (None, None) => {}
                _ => bail!("upstream authentication requires both username and password"),
            }
            (protocol, json!({"servers": [server]}))
        }
        _ => bail!("unsupported node protocol"),
    };
    let stream = stream_definition(node)?;
    Ok(json!({"tag": "node", "protocol": protocol, "settings": settings, "streamSettings": stream}))
}

pub(super) fn no_transport_options(node: &Node) -> bool {
    node.http_opts.is_none()
        && node.ws_opts.is_none()
        && node.grpc_opts.is_none()
        && node.httpupgrade_opts.is_none()
        && node.xhttp_opts.is_none()
        && node.plugin.is_none()
        && node.plugin_opts.is_none()
}

pub(super) fn raw_tcp(node: &Node) -> bool {
    matches!(node.network.as_deref(), None | Some("tcp" | "raw")) && no_transport_options(node)
}

fn stream_definition(node: &Node) -> Result<Value> {
    let network = match node.network.as_deref() {
        None | Some("tcp" | "raw" | "http") => "raw",
        Some("ws" | "websocket") => "ws",
        Some("grpc") => "grpc",
        Some("httpupgrade" | "http-upgrade") => "httpupgrade",
        Some("xhttp" | "splithttp") => "xhttp",
        _ => bail!("unsupported node transport"),
    };
    let http = node.network.as_deref() == Some("http");
    ensure!(
        node.http_opts
            .as_ref()
            .is_none_or(|opts| http && opts.unsupported.is_empty())
            && node
                .ws_opts
                .as_ref()
                .is_none_or(|opts| network == "ws" && opts.unsupported.is_empty())
            && node
                .grpc_opts
                .as_ref()
                .is_none_or(|opts| network == "grpc" && opts.unsupported.is_empty())
            && node
                .httpupgrade_opts
                .as_ref()
                .is_none_or(|opts| network == "httpupgrade" && opts.unsupported.is_empty())
            && node
                .xhttp_opts
                .as_ref()
                .is_none_or(|opts| network == "xhttp" && opts.unsupported.is_empty()),
        "unsupported or mismatched transport options"
    );
    ensure!(
        node.flow.as_deref().is_none_or(str::is_empty)
            || node.kind == "vless"
                && network == "raw"
                && !http
                && (node.tls || node.reality_opts.is_some()),
        "Vision requires raw TLS or Reality"
    );

    let mut stream = json!({"network": network, "security": "none"});
    let mut tls = node.tls || matches!(node.kind.as_str(), "trojan" | "https");
    let mut server_name = node.servername.as_deref();
    if node.plugin.is_some() || node.plugin_opts.is_some() {
        let opts = node
            .plugin_opts
            .as_ref()
            .context("missing plugin options")?;
        ensure!(
            node.kind == "ss"
                && network == "raw"
                && !http
                && node.plugin.as_deref() == Some("v2ray-plugin")
                && opts.mode.as_deref().is_none_or(|mode| mode == "websocket")
                && opts.uri.is_none()
                && !opts.mux
                && !opts.skip_cert_verify
                && opts.unsupported.is_empty(),
            "unsupported Shadowsocks plugin or options"
        );
        stream["network"] = json!("ws");
        stream["wsSettings"] = http_settings(&opts.path, &opts.host, &opts.headers)?;
        tls |= opts.tls;
        server_name = server_name.or(opts.host.as_deref());
    } else if http {
        stream["rawSettings"] = raw_http_settings(node)?;
    } else if let Some(opts) = &node.ws_opts {
        ensure!(
            !opts.v2ray_http_upgrade_fast_open,
            "HTTPUpgrade fast-open is unsupported"
        );
        let mut settings = http_settings(&opts.path, &opts.host, &opts.headers)?;
        if let Some(limit) = opts.max_early_data.filter(|n| *n > 0) {
            ensure!(
                !opts.v2ray_http_upgrade
                    && opts
                        .early_data_header_name
                        .as_deref()
                        .is_none_or(|name| name.eq_ignore_ascii_case("Sec-WebSocket-Protocol")),
                "unsupported early data transport"
            );
            let path = opts.path.as_deref().unwrap_or("/");
            let sep = if path.contains('?') { '&' } else { '?' };
            settings["path"] = json!(format!("{path}{sep}ed={limit}"));
        }
        if opts.v2ray_http_upgrade {
            stream["network"] = json!("httpupgrade");
            stream["httpupgradeSettings"] = settings;
        } else {
            stream["wsSettings"] = settings;
        }
    } else if let Some(opts) = &node.httpupgrade_opts {
        stream["httpupgradeSettings"] = http_settings(&opts.path, &opts.host, &opts.headers)?;
    } else if let Some(opts) = &node.grpc_opts {
        stream["grpcSettings"] = json!({
            "serviceName": opts.grpc_service_name.as_deref().unwrap_or_default(),
            "authority": opts.authority.as_deref().unwrap_or_default(),
            "multiMode": opts.multi_mode
        });
    } else if let Some(opts) = &node.xhttp_opts {
        let mut settings = http_settings(&opts.path, &opts.host, &opts.headers)?;
        settings["mode"] = json!(opts.mode.as_deref().unwrap_or("auto"));
        stream["xhttpSettings"] = settings;
    }

    if stream["network"] == "httpupgrade" {
        // Sing-box distinguishes HTTPUpgrade from WebSocket by the absence of a
        // nonempty key. Xray generates one unless we supply the header.
        stream["httpupgradeSettings"]["headers"]["Sec-Websocket-Key"] = json!("");
    }
    let server_name = server_name.unwrap_or(&node.server);
    if let Some(reality) = &node.reality_opts {
        ensure!(
            node.alpn.as_ref().is_none_or(Vec::is_empty),
            "custom ALPN is unsupported with Reality"
        );
        stream["security"] = json!("reality");
        stream["realitySettings"] = json!({
            "serverName": server_name, "publicKey": reality.public_key, "shortId": reality.short_id,
            "fingerprint": node.client_fingerprint.as_deref().unwrap_or("chrome")
        });
    } else if tls {
        stream["security"] = json!("tls");
        let mut settings = json!({"serverName": server_name});
        if let Some(fingerprint) = &node.client_fingerprint {
            settings["fingerprint"] = json!(fingerprint);
        }
        let alpn = node.alpn.as_deref().unwrap_or_default();
        if network == "grpc" {
            ensure!(
                alpn.is_empty() || alpn.iter().any(|name| name == "h2"),
                "gRPC requires HTTP/2"
            );
            settings["alpn"] = json!(["h2"]);
        } else if !alpn.is_empty() {
            settings["alpn"] = json!(alpn);
        }
        stream["tlsSettings"] = settings;
    } else {
        ensure!(
            node.alpn.as_ref().is_none_or(Vec::is_empty),
            "ALPN requires TLS"
        );
    }
    Ok(stream)
}

fn raw_http_settings(node: &Node) -> Result<Value> {
    let defaults = crate::config::RawHttpOptions::default();
    let opts = node.http_opts.as_deref().unwrap_or(&defaults);
    let method = opts.method.as_deref().unwrap_or("GET");
    ensure!(
        matches!(method, "GET" | "POST"),
        "invalid HTTP transport method"
    );
    let mut request = json!({"method": method});
    if let Some(paths) = &opts.path {
        for path in paths {
            ensure!(
                path.starts_with('/') && !path.contains('#'),
                "invalid HTTP transport path"
            );
            path.parse::<http::uri::PathAndQuery>()?;
        }
        request["path"] = json!(paths);
    }
    let mut headers = std::collections::HashSet::new();
    for (name, values) in &opts.headers {
        let key = http::HeaderName::from_bytes(name.as_bytes())?;
        ensure!(
            !values.is_empty()
                && !matches!(
                    key.as_str(),
                    "transfer-encoding" | "content-length" | "upgrade" | "proxy-authorization"
                ),
            "unsupported HTTP transport header"
        );
        for value in values {
            http::HeaderValue::from_str(value)?;
            if key == http::header::HOST {
                value.parse::<http::uri::Authority>()?;
                ensure!(!value.contains('@'), "invalid transport host");
            }
        }
        ensure!(headers.insert(key), "duplicate HTTP transport header");
    }
    request["headers"] = json!(opts.headers);
    if !headers.contains(&http::header::HOST) {
        request["headers"]["Host"] = json!([node.server]);
    }
    Ok(json!({"header": {"type": "http", "request": request}}))
}

fn http_settings(
    path: &Option<String>,
    host: &Option<String>,
    headers: &BTreeMap<String, String>,
) -> Result<Value> {
    let path = path.as_deref().unwrap_or("/");
    ensure!(
        !path.contains(['#', '\r', '\n', '\0']),
        "invalid transport path"
    );
    let mut host = host.as_deref();
    let mut extra = serde_json::Map::new();
    for (name, value) in headers {
        let key = http::HeaderName::from_bytes(name.as_bytes())?;
        http::HeaderValue::from_str(value)?;
        if key == http::header::HOST {
            ensure!(host.replace(value).is_none(), "duplicate transport host");
        } else {
            ensure!(
                !matches!(
                    key.as_str(),
                    "content-length"
                        | "transfer-encoding"
                        | "connection"
                        | "upgrade"
                        | "sec-websocket-key"
                ),
                "unsupported transport header"
            );
            extra.insert(name.clone(), json!(value));
        }
    }
    if let Some(host) = host {
        host.parse::<http::uri::Authority>()?;
        ensure!(!host.contains('@'), "invalid transport host");
    }
    Ok(json!({"path": path, "host":host.unwrap_or_default(), "headers":extra}))
}
