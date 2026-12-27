use std::collections::HashMap;

use anyhow::{Context, Result, ensure};
use base64::{
    Engine,
    engine::general_purpose::{STANDARD, STANDARD_NO_PAD, URL_SAFE, URL_SAFE_NO_PAD},
};
use percent_encoding::percent_decode_str;

use crate::config::{MAX_PROFILE, MAX_SUBSCRIPTION_NODES, Node, NodeList, Reality, parse_yaml};

mod ini;
mod settings;
mod uri;
use settings::{configure, take};

impl NodeList {
    pub fn parse(data: &[u8]) -> Result<Self> {
        Self::parse_body(data, false)
    }

    pub fn parse_standby(data: &[u8]) -> Result<Self> {
        Self::parse_body(data, true)
    }

    fn parse_body(data: &[u8], preserve_indices: bool) -> Result<Self> {
        ensure!(data.len() <= MAX_PROFILE, "subscription is too large");
        let body = std::str::from_utf8(data).context("invalid subscription encoding")?;
        let body = body.trim_start_matches('\u{feff}');
        let decoded;
        let body = if body
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"+/=-_ \r\t\n".contains(&b))
        {
            let compact: String = body.split_ascii_whitespace().collect();
            decoded = decode64(&compact).context("invalid subscription encoding")?;
            decoded.trim_start_matches('\u{feff}')
        } else {
            body
        };

        let first = lines(body).next().context("empty subscription")?;
        if !is_link(first) && !first.starts_with('[') && !ini::is_record(first) {
            let mut list: Self = parse_yaml(body.as_bytes())?;
            for node in &mut list.proxies {
                normalize_yaml(node);
            }
            return Ok(list);
        }
        ensure!(
            body.lines().all(|line| line.len() <= 64 * 1024),
            "subscription line too long"
        );
        let mut proxies = Vec::new();
        let mut skipped = 0;
        for (index, row) in ini::records(body).enumerate() {
            ensure!(
                index < MAX_SUBSCRIPTION_NODES,
                "too many subscription entries"
            );
            if let Some(node) = row {
                proxies.push(node);
            } else {
                ensure!(!preserve_indices, "unsupported standby entry");
                skipped += 1;
            }
        }
        ensure!(!proxies.is_empty(), "no supported subscription entries");
        Ok(Self { proxies, skipped })
    }
}

fn normalize_yaml(node: &mut Node) {
    node.kind.make_ascii_lowercase();
    let kind = match node.kind.as_str() {
        "hy2" => "hysteria2",
        "shadowsocks" => "ss",
        "shadowsocksr" => "ssr",
        "socks" => "socks5",
        "socks5-tls" | "socks5+tls" => {
            node.tls = true;
            "socks5"
        }
        "tuic-v4" | "tuic-v5" => {
            let version = if node.kind == "tuic-v4" { 4 } else { 5 };
            if node.version.is_some_and(|v| v != version) {
                return;
            }
            node.version = Some(version);
            "tuic"
        }
        "naiveproxy" => "naive",
        "trusttunnel" => "trust-tunnel",
        _ => return,
    };
    node.kind = kind.into();
}

fn lines(body: &str) -> impl Iterator<Item = &str> {
    body.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with(['#', ';']) && !line.starts_with("//"))
}

fn is_link(line: &str) -> bool {
    line.split_once("://").is_some_and(|(scheme, _)| {
        !scheme.is_empty()
            && scheme
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"+.-".contains(&c))
    })
}

fn decode64(s: &str) -> Option<String> {
    let engine = match (s.contains(['-', '_']), s.ends_with('=')) {
        (false, false) => STANDARD_NO_PAD,
        (false, true) => STANDARD,
        (true, false) => URL_SAFE_NO_PAD,
        (true, true) => URL_SAFE,
    };
    String::from_utf8(engine.decode(s).ok()?).ok()
}

fn unescape(s: &str) -> Option<String> {
    if s.split('%').skip(1).any(|part| {
        !part
            .as_bytes()
            .get(..2)
            .is_some_and(|hex| hex.iter().all(u8::is_ascii_hexdigit))
    }) {
        return None;
    }
    Some(percent_decode_str(s).decode_utf8().ok()?.into_owned())
}

fn endpoint(kind: &str, host: &str, port: &str, name: &str) -> Option<Node> {
    let server = host
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(host);
    let ports = (kind == "hysteria2" && port.contains([',', '-'])).then(|| port.to_owned());
    let port = if ports.is_some() {
        port.split([',', '-']).next()?
    } else {
        port
    };
    let port = port.parse::<u16>().ok()?;
    crate::outbound::Destination::new(server, port).ok()?;
    if name.contains(char::is_control) {
        return None;
    }
    let name = if name.trim().is_empty() {
        format!("{kind} {host}:{port}")
    } else {
        name.trim().to_owned()
    };
    Some(Node {
        name,
        kind: kind.to_owned(),
        server: server.to_owned(),
        port,
        ports,
        ..Default::default()
    })
}

type Options = HashMap<String, String>;

fn options<'a>(fields: impl Iterator<Item = &'a str>, uri: bool) -> Option<Options> {
    let mut opts = Options::new();
    let mut fields = fields.peekable();
    while let Some(field) = fields.next() {
        if field.is_empty() {
            continue;
        }
        let (key, value) = field.split_once('=')?;
        let (key, mut value) = if uri {
            (unescape(key)?, unescape(value)?)
        } else {
            (key.trim().to_owned(), unquote(value.trim())?.to_owned())
        };
        if !uri && key.eq_ignore_ascii_case("port-hopping") {
            while let Some(range) = fields
                .next_if(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit() || b == b'-'))
            {
                value.push(',');
                value.push_str(range);
            }
        }
        if opts.len() >= 128 || opts.insert(key.to_ascii_lowercase(), value).is_some() {
            return None;
        }
    }
    Some(opts)
}

fn unquote(value: &str) -> Option<&str> {
    if value.starts_with('"') {
        value.strip_prefix('"')?.strip_suffix('"')
    } else {
        Some(value)
    }
}

#[cfg(test)]
mod tests;
