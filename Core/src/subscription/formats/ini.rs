use super::*;

#[derive(Clone, Copy)]
enum Section {
    Bare,
    Proxy,
    Server,
    Ignore,
}

pub(super) fn is_record(line: &str) -> bool {
    let Some((lhs, rhs)) = line.split_once('=') else {
        return false;
    };
    let identifier =
        |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-');
    match rhs.split_once(',') {
        Some((kind, _)) => {
            !lhs.contains('{') && (identifier(kind.trim()) || identifier(lhs.trim()))
        }
        None => identifier(lhs.trim()) && rhs.contains(':'),
    }
}

pub(super) fn records(body: &str) -> impl Iterator<Item = Option<Node>> {
    let mut section = Section::Bare;
    lines(body).filter_map(move |line| {
        if line.starts_with('[') && !line.contains('=') {
            section = match line.to_ascii_lowercase().as_str() {
                "[proxy]" => Section::Proxy,
                "[server_local]" => Section::Server,
                _ => Section::Ignore,
            };
            return None;
        }
        match section {
            Section::Ignore => None,
            Section::Bare if is_link(line) => Some(uri::parse(line)),
            _ => Some(parse(line, section)),
        }
    })
}

fn parse(line: &str, section: Section) -> Option<Node> {
    let (lhs, rhs) = line.split_once('=')?;
    let mut quoted = false;
    let mut fields = rhs
        .split(|c| {
            if c == '"' {
                quoted = !quoted;
            }
            !quoted && c == ','
        })
        .map(str::trim)
        .peekable();
    let first = fields.next()?;
    let qx = matches!(section, Section::Server)
        || matches!(section, Section::Bare) && first.contains(':');
    let (name, kind, host, port) = if qx {
        let (host, port) = first.rsplit_once(':')?;
        ("", lhs.trim(), host, port)
    } else {
        (lhs.trim(), first, fields.next()?, fields.next()?)
    };
    let raw = kind.to_ascii_lowercase();
    let positional = if !qx
        && matches!(
            raw.as_str(),
            "http"
                | "https"
                | "h2-connect"
                | "masque"
                | "trust-tunnel"
                | "naive"
                | "mieru"
                | "socks5"
                | "socks5-tls"
                | "ss"
                | "shadowsocks"
                | "custom"
        )
        && fields
            .peek()
            .is_some_and(|s| s.starts_with('"') || !s.contains('='))
    {
        Some((unquote(fields.next()?)?, unquote(fields.next()?)?))
    } else {
        None
    };
    let password = if !qx
        && matches!(
            raw.as_str(),
            "anytls" | "trojan" | "hysteria2" | "hy2" | "vmess" | "vless"
        )
        && fields
            .peek()
            .is_some_and(|s| s.starts_with('"') || !s.contains('='))
    {
        Some(unquote(fields.next()?)?)
    } else {
        None
    };
    let mut opts = options(fields, false)?;
    if let Some(password) = password
        && opts.insert("password".into(), password.into()).is_some()
    {
        return None;
    }
    if quoted {
        return None;
    }
    let kind = match raw.as_str() {
        "shadowsocks" | "ss" if opts.contains_key("ssr-protocol") => "ssr",
        "shadowsocks" | "custom" => "ss",
        "socks5-tls" => "socks5",
        "socks4" | "socks4a" => &raw,
        "tuic-v5" | "tuic-v4" => "tuic",
        "hy2" => "hysteria2",
        "ss" | "ssr" | "http" | "https" | "socks5" | "vmess" | "vless" | "trojan" | "hysteria2"
        | "tuic" | "anytls" | "snell" | "h2-connect" | "hysteria" | "ssh" | "masque"
        | "trust-tunnel" | "naive" | "mieru" => &raw,
        _ => return None,
    };
    let tag = if qx { opts.remove("tag") } else { None };
    let mut node = endpoint(kind, host, port, tag.as_deref().unwrap_or(name))?;
    node.tls = raw == "socks5-tls";
    if let Some((user, password)) = positional {
        let key = if kind == "ss" { "method" } else { "username" };
        if opts.insert(key.into(), user.into()).is_some()
            || opts.insert("password".into(), password.into()).is_some()
        {
            return None;
        }
    }
    match kind {
        "tuic" if raw == "tuic-v4" || (raw == "tuic" && opts.contains_key("token")) => {
            node.token = Some(opts.remove("token").filter(|s| !s.is_empty())?);
        }
        "hysteria" => {
            node.auth_str = take(&mut opts, &["auth-str", "auth", "password"]);
        }
        "socks4" | "socks4a" => node.username = opts.remove("username"),
        "snell" => {
            node.psk = Some(opts.remove("psk").filter(|s| !s.is_empty())?);
            node.version = Some(
                opts.remove("version")
                    .as_deref()
                    .unwrap_or("1")
                    .parse()
                    .ok()?,
            );
        }
        "http" | "https" | "h2-connect" | "socks5" | "ssh" | "masque" | "trust-tunnel"
        | "naive" | "mieru" => {
            node.username = opts.remove("username");
            node.password = opts.remove("password");
            if node.username.is_some() != node.password.is_some() {
                return None;
            }
        }
        "vless" | "vmess" => {
            node.uuid = Some(take(&mut opts, &["username", "password", "uuid"])?);
            if kind == "vmess" {
                node.cipher = take(&mut opts, &["method", "encrypt-method"]);
                if let Some(value) = take(&mut opts, &["alterid", "alter-id"]) {
                    node.alter_id = value.parse().ok()?;
                }
            } else {
                node.encryption = take(&mut opts, &["method", "encryption"]);
                node.flow = take(&mut opts, &["flow", "vless-flow"]);
            }
        }
        _ => {
            node.password = Some(opts.remove("password").filter(|s| !s.is_empty())?);
            if kind == "tuic" {
                node.uuid = Some(opts.remove("uuid")?);
            }
            if matches!(kind, "ss" | "ssr") {
                node.cipher = Some(take(&mut opts, &["encrypt-method", "method"])?);
            }
            if kind == "ssr" {
                node.protocol = take(&mut opts, &["ssr-protocol", "protocol"]);
                node.protocol_param = take(&mut opts, &["ssr-protocol-param", "protocol-param"]);
                node.obfs = opts.remove("obfs");
                node.obfs_param = take(&mut opts, &["obfs-host", "obfs-param"]);
            }
        }
    }
    let mut node = configure(node, opts)?;
    if qx {
        // Quantumult X deprecated tls13 in 1.0.26. It never selects a minimum version.
        node.tls13 = false;
    }
    Some(node)
}
