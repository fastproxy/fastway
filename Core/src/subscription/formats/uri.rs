use super::*;
use crate::config::PluginOptions;
use serde::Deserialize;

pub(super) fn parse(line: &str) -> Option<Node> {
    let (scheme, body) = line.split_once("://")?;
    let (body, name) = body.split_once('#').unwrap_or((body, ""));
    let name = unescape(name)?;
    let kind = scheme.to_ascii_lowercase();
    let kind = match kind.as_str() {
        "ssr" => return ssr(&decode64(body)?, &name),
        "hy2" => "hysteria2",
        "trojan-go" => "trojan",
        "tt" => "trust-tunnel",
        "mieru" | "mierus" => "mieru",
        "naive" | "naive+https" | "naive+quic" => "naive",
        "tuic-v5" | "tuic-v4" => "tuic",
        "socks4" | "socks4a" => &kind,
        "socks" | "socks5h" | "socks5-tls" | "socks5+tls" => "socks5",
        "ss" | "vless" | "trojan" | "vmess" | "hysteria2" | "tuic" | "anytls" | "http"
        | "https" | "h2-connect" | "socks5" | "hysteria" | "ssh" | "snell" | "masque"
        | "trust-tunnel" => &kind,
        _ => return None,
    };
    let (body, query) = body.split_once('?').unwrap_or((body, ""));
    let mut opts = options(query.split('&'), true)?;
    let remarks = if kind == "mieru" {
        take(&mut opts, &["profile", "remarks"])
    } else {
        opts.remove("remarks")
    }
    .unwrap_or_default();
    let name = if name.is_empty() { remarks } else { name };
    opts.remove("group");
    let decoded;
    let wrapped =
        matches!(kind, "ss" | "vmess" | "socks5") && !body.contains('@') && !body.contains(':');
    let authority = if wrapped {
        decoded = decode64(&unescape(body)?)?;
        if kind == "vmess" && decoded.trim_start().starts_with('{') {
            if !opts.is_empty() {
                return None;
            }
            return vmess(&decoded, &name);
        }
        decoded.as_str()
    } else {
        body.strip_suffix('/').unwrap_or(body)
    };
    let (auth, addr) = authority.rsplit_once('@').unwrap_or(("", authority));
    let port_param = if kind == "mieru" {
        opts.remove("port")
    } else {
        None
    };
    let (host, port) = match addr.rsplit_once(':') {
        _ if let Some(port) = &port_param => (addr, port.as_str()),
        _ if matches!(kind, "hysteria2" | "naive") && addr.ends_with(']') => (addr, "443"),
        Some(addr) => addr,
        None if matches!(kind, "hysteria2" | "naive") => (addr, "443"),
        None if kind == "ssh" => (addr, "22"),
        _ => return None,
    };
    let mut node = endpoint(kind, host, port, &name)?;
    node.tls =
        scheme.eq_ignore_ascii_case("socks5-tls") || scheme.eq_ignore_ascii_case("socks5+tls");
    if kind == "naive"
        && !scheme.eq_ignore_ascii_case("naive")
        && opts
            .insert(
                "h3".into(),
                scheme.eq_ignore_ascii_case("naive+quic").to_string(),
            )
            .is_some()
    {
        return None;
    }
    if kind == "ss" {
        let (method, password) = credentials(auth, wrapped)?;
        if method.is_empty() || password.is_empty() {
            return None;
        }
        node.cipher = Some(method);
        node.password = Some(password);
        if let Some(spec) = opts.remove("plugin") {
            let (name, settings) = plugin(&spec)?;
            node.plugin_opts = Some(Box::new(settings));
            node.plugin = Some(name.into());
        }
        return configure(node, opts);
    }

    match kind {
        "socks4" | "socks4a" => {
            if !auth.is_empty() {
                let user = unescape(auth)?;
                if user.contains(':') {
                    return None;
                }
                node.username = Some(user);
            }
        }
        "snell" => {
            if auth.is_empty() {
                return None;
            }
            node.psk = Some(unescape(auth)?);
            node.version = Some(
                opts.remove("version")
                    .as_deref()
                    .unwrap_or("4")
                    .parse()
                    .ok()?,
            );
        }
        "hysteria" => {
            node.auth_str = if authority.contains('@') {
                Some(unescape(auth)?)
            } else {
                opts.remove("auth")
            };
        }
        "tuic" if !auth.contains(':') && !scheme.eq_ignore_ascii_case("tuic-v5") => {
            let token = if authority.contains('@') {
                unescape(auth)?
            } else {
                opts.remove("token")?
            };
            if token.is_empty() {
                return None;
            }
            node.token = Some(token);
        }
        "tuic" if scheme.eq_ignore_ascii_case("tuic-v4") => return None,
        "http" | "https" | "h2-connect" | "socks5" | "tuic" | "masque" | "trust-tunnel"
        | "naive" | "mieru" | "ssh" => {
            if authority.contains('@') {
                let (user, password) = credentials(auth, wrapped)?;
                if user.is_empty() {
                    return None;
                }
                if kind == "tuic" {
                    node.uuid = Some(user);
                } else {
                    node.username = Some(user);
                }
                node.password = Some(password);
            } else if kind == "tuic" {
                return None;
            }
        }
        _ if auth.is_empty() => return None,
        "vmess" if wrapped => {
            let (cipher, id) = auth.split_once(':')?;
            if id.is_empty() || cipher.is_empty() {
                return None;
            }
            node.uuid = Some(id.into());
            node.cipher = Some(cipher.into());
            if let Some(aid) = take(&mut opts, &["alterid", "alter-id", "aid"]) {
                node.alter_id = aid.parse().ok()?;
            }
            if let Some(value) = opts.remove("obfsparam").filter(|s| !s.is_empty()) {
                let host = if value.trim_start().starts_with('{') {
                    #[derive(Deserialize)]
                    #[serde(deny_unknown_fields)]
                    struct Headers {
                        #[serde(alias = "Host")]
                        host: String,
                    }
                    serde_json::from_str::<Headers>(&value).ok()?.host
                } else {
                    value
                };
                if opts.insert("obfs-host".into(), host).is_some() {
                    return None;
                }
            }
        }
        "vless" | "vmess" => {
            node.uuid = Some(unescape(auth)?);
            if kind == "vless" {
                node.encryption = opts.remove("encryption");
                node.flow = opts.remove("flow");
            } else {
                node.cipher = opts.remove("encryption");
            }
        }
        _ => node.password = Some(unescape(auth)?),
    }
    configure(node, opts)
}

fn credentials(auth: &str, wrapped: bool) -> Option<(String, String)> {
    let decoded;
    let plain = if wrapped {
        auth
    } else if let Some((user, password)) = auth.split_once(':') {
        return Some((unescape(user)?, unescape(password)?));
    } else {
        let value = unescape(auth)?;
        decoded = if value.contains(':') {
            value
        } else {
            decode64(&value)?
        };
        &decoded
    };
    let (user, password) = plain.split_once(':')?;
    Some((user.to_owned(), password.to_owned()))
}

fn plugin(spec: &str) -> Option<(&'static str, PluginOptions)> {
    let mut parts = spec.split(';');
    match parts.next()? {
        "simple-obfs" | "obfs-local" => {
            let mut opts = options(parts, false)?;
            let plugin = settings::simple_obfs(&mut opts)?;
            return opts.is_empty().then_some(("obfs", plugin));
        }
        "v2ray-plugin" => {}
        _ => return None,
    }
    let mut opts = options(
        parts.map(|s| if s == "tls" { "tls=true" } else { s }),
        false,
    )?;
    let result = PluginOptions {
        mode: opts.remove("mode"),
        host: opts.remove("host"),
        path: opts.remove("path"),
        tls: settings::flag(opts.remove("tls"))?,
        mux: settings::flag(opts.remove("mux"))?,
        ..Default::default()
    };
    (opts.is_empty() && !result.mux && result.mode.as_deref().is_none_or(|s| s == "websocket"))
        .then_some(("v2ray-plugin", result))
}

fn ssr(body: &str, name: &str) -> Option<Node> {
    let (base, query) = body
        .split_once("/?")
        .unwrap_or((body.trim_end_matches('/'), ""));
    let mut opts = options(query.split('&'), true)?;
    let mut parts = base.rsplitn(6, ':');
    let password = decode64(parts.next()?)?;
    let obfs = parts.next()?;
    let method = parts.next()?;
    let protocol = parts.next()?;
    let port = parts.next()?;
    let remarks = match opts.remove("remarks") {
        Some(s) => decode64(&s)?,
        None => name.to_owned(),
    };
    let mut node = endpoint("ssr", parts.next()?, port, &remarks)?;
    if password.is_empty() {
        return None;
    }
    node.password = Some(password);
    node.obfs = Some(obfs.to_owned());
    node.cipher = Some(method.to_owned());
    node.protocol = Some(protocol.to_owned());
    if let Some(value) = opts.remove("obfsparam") {
        node.obfs_param = Some(decode64(&value)?);
    }
    if let Some(value) = opts.remove("protoparam") {
        node.protocol_param = Some(decode64(&value)?);
    }
    opts.keys()
        .all(|k| matches!(k.as_str(), "group" | "uot" | "udpport"))
        .then_some(node)
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Vmess {
    #[serde(rename = "v")]
    _version: serde::de::IgnoredAny,
    ps: String,
    add: String,
    port: serde_json::Value,
    id: String,
    aid: serde_json::Value,
    scy: String,
    #[serde(alias = "udp-relay")]
    udp: Option<bool>,
    xudp: Option<bool>,
    #[serde(rename = "packetEncoding", alias = "packet-encoding")]
    packet_encoding: Option<String>,
    net: String,
    #[serde(rename = "type")]
    header: String,
    host: String,
    path: String,
    tls: String,
    sni: String,
    alpn: String,
    fp: String,
    #[serde(rename = "allowInsecure", alias = "insecure")]
    insecure: serde_json::Value,
}

fn vmess(json: &str, name: &str) -> Option<Node> {
    let v: Vmess = serde_json::from_str(json).ok()?;
    if v.id.is_empty()
        || !(v.insecure.is_null()
            || v.insecure == false
            || v.insecure == 0
            || v.insecure == "0"
            || v.insecure == "false"
            || v.insecure == "")
    {
        return None;
    }
    let port = v.port.to_string();
    let mut node = endpoint(
        "vmess",
        &v.add,
        v.port.as_str().unwrap_or(&port),
        if name.is_empty() { &v.ps } else { name },
    )?;
    node.uuid = Some(v.id);
    node.udp = v.udp;
    node.xudp = v.xudp;
    node.packet_encoding = v.packet_encoding;
    node.cipher = Some(v.scy).filter(|s| !s.is_empty());
    if !v.aid.is_null() && v.aid != "" {
        node.alter_id = v.aid.as_str().unwrap_or(&v.aid.to_string()).parse().ok()?;
    }
    let mut opts = Options::new();
    if v.net == "grpc" {
        if v.header != "none" && !v.header.is_empty() {
            opts.insert("mode".into(), v.header);
        }
        opts.insert("servicename".into(), v.path);
        if !v.host.is_empty() {
            opts.insert("authority".into(), v.host);
        }
    } else {
        if !v.header.is_empty() {
            opts.insert("headertype".into(), v.header);
        }
        if !v.host.is_empty() {
            opts.insert("host".into(), v.host);
        }
        if !v.path.is_empty() {
            opts.insert("path".into(), v.path);
        }
    }
    for (key, value) in [
        ("type", v.net),
        ("tls", v.tls),
        ("sni", v.sni),
        ("alpn", v.alpn),
        ("fp", v.fp),
    ] {
        if !value.is_empty() {
            opts.insert(key.into(), value);
        }
    }
    configure(node, opts)
}
