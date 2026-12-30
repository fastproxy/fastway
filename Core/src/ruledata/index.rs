use std::{collections::HashSet, net::IpAddr, sync::Arc};

use aho_corasick::AhoCorasick;
use anyhow::{Result, anyhow, ensure};
use ipnet::IpNet;
use maxminddb::{Reader, path};
use regex::{RegexSet, RegexSetBuilder};

pub enum Ips {
    Ranges(Vec<(IpAddr, IpAddr)>, bool),
    Country(Arc<Reader<memmap2::Mmap>>, String),
}

impl Ips {
    pub(crate) fn index_bytes(&self) -> usize {
        match self {
            Self::Ranges(ranges, _) => ranges.capacity() * size_of::<(IpAddr, IpAddr)>(),
            Self::Country(_, code) => code.len(),
        }
    }
    pub(super) fn parse<'a>(entries: impl Iterator<Item = &'a str>) -> Result<Self> {
        let ranges = entries
            .enumerate()
            .map(|(i, entry)| {
                let net = entry
                    .parse::<IpNet>()
                    .map_err(|_| anyhow!("invalid CIDR entry {}", i + 1))?;
                Ok((net.network(), net.broadcast()))
            })
            .collect::<Result<Vec<_>>>()?;
        Self::ranges(ranges, false)
    }

    pub(super) fn ranges(mut ranges: Vec<(IpAddr, IpAddr)>, reverse: bool) -> Result<Self> {
        ensure!(!ranges.is_empty(), "empty network list");
        ranges.sort_unstable();
        ranges.dedup_by(|current, previous| {
            if current.0 <= previous.1 {
                previous.1 = previous.1.max(current.1);
                true
            } else {
                false
            }
        });
        Ok(Self::Ranges(ranges, reverse))
    }

    pub fn matches(&self, ip: IpAddr) -> bool {
        match self {
            Self::Ranges(ranges, reverse) => {
                let end = ranges.partition_point(|(start, _)| *start <= ip);
                (end != 0 && ip <= ranges[end - 1].1) != *reverse
            }
            Self::Country(db, code) => db
                .lookup(ip)
                .and_then(|result| result.decode_path::<&str>(&path!["country", "iso_code"]))
                .ok()
                .flatten()
                .is_some_and(|country| country.eq_ignore_ascii_case(code)),
        }
    }
}

#[derive(Default)]
pub(super) struct DomainBuilder {
    full: HashSet<String>,
    suffix: HashSet<String>,
    subdomain: HashSet<String>,
    keywords: Vec<String>,
    regex: Vec<String>,
}

pub struct Domains {
    full: HashSet<String>,
    suffix: HashSet<String>,
    subdomain: HashSet<String>,
    keywords: Option<AhoCorasick>,
    regex: Option<RegexSet>,
    index_bytes: usize,
}

impl DomainBuilder {
    pub(super) fn pattern(&mut self, value: &str) -> Result<()> {
        if let Some(value) = value.strip_prefix("+.") {
            self.suffix.insert(name(value)?);
        } else if let Some(value) = value.strip_prefix('.') {
            self.subdomain.insert(name(value)?);
        } else if value.contains('*') {
            let parts = value
                .trim_end_matches('.')
                .split('.')
                .map(|label| {
                    if label == "*" {
                        Ok("[^.]+".to_owned())
                    } else {
                        Ok(regex::escape(&name(label)?))
                    }
                })
                .collect::<Result<Vec<_>>>()?;
            self.regex.push(format!(r"^{}$", parts.join(r"\.")));
        } else {
            self.full.insert(name(value)?);
        }
        Ok(())
    }

    pub(super) fn geosite(&mut self, kind: i32, value: &str) -> Result<()> {
        ensure!(
            !value.is_empty() && value.len() <= 8192,
            "invalid GEOSITE domain"
        );
        match kind {
            0 => self.keywords.push(value.to_ascii_lowercase()),
            1 => self.regex.push(value.to_owned()),
            2 => {
                self.suffix.insert(name(value)?);
            }
            3 => {
                self.full.insert(name(value)?);
            }
            _ => anyhow::bail!("unknown GEOSITE domain type"),
        }
        Ok(())
    }

    pub(super) fn build(self) -> Result<Domains> {
        let index_bytes = [&self.full, &self.suffix, &self.subdomain]
            .iter()
            .map(|list| {
                list.capacity() * size_of::<String>() + list.iter().map(String::len).sum::<usize>()
            })
            .sum::<usize>()
            + self
                .regex
                .iter()
                .chain(&self.keywords)
                .map(|s| s.len() + size_of::<String>())
                .sum::<usize>();
        ensure!(
            self.keywords.iter().map(String::len).sum::<usize>() <= 2 * 1024 * 1024,
            "oversized keyword list"
        );
        let keywords = (!self.keywords.is_empty())
            .then(|| AhoCorasick::new(self.keywords))
            .transpose()
            .map_err(|_| anyhow!("too many domain keywords"))?;
        let regex = (!self.regex.is_empty())
            .then(|| {
                RegexSetBuilder::new(self.regex)
                    .size_limit(16 * 1024 * 1024)
                    .build()
            })
            .transpose()
            .map_err(|_| anyhow!("invalid or oversized domain expression"))?;
        ensure!(
            keywords.is_some()
                || regex.is_some()
                || !self.full.is_empty()
                || !self.suffix.is_empty()
                || !self.subdomain.is_empty(),
            "empty domain list"
        );
        Ok(Domains {
            index_bytes,
            full: self.full,
            suffix: self.suffix,
            subdomain: self.subdomain,
            keywords,
            regex,
        })
    }
}

fn name(value: &str) -> Result<String> {
    let value = value.trim_end_matches('.');
    ensure!(
        !value.is_empty()
            && !value.contains(['*', '+', ',', ':', '/', '#'])
            && !value.contains(char::is_whitespace)
            && !value.contains(char::is_control)
            && !value.split('.').any(str::is_empty),
        "invalid domain name"
    );
    Ok(value.to_ascii_lowercase())
}

impl Domains {
    pub(crate) fn index_bytes(&self) -> usize {
        self.index_bytes
    }

    pub fn matches(&self, host: &str) -> bool {
        let lower;
        let host = host.trim_end_matches('.');
        let host = if host.bytes().any(|b| b.is_ascii_uppercase()) {
            lower = host.to_ascii_lowercase();
            &lower
        } else {
            host
        };
        if self.full.contains(host) || self.suffix.contains(host) {
            return true;
        }
        if !self.suffix.is_empty() || !self.subdomain.is_empty() {
            let mut rest = host;
            while let Some((_, parent)) = rest.split_once('.') {
                if self.suffix.contains(parent) || self.subdomain.contains(parent) {
                    return true;
                }
                rest = parent;
            }
        }
        self.keywords.as_ref().is_some_and(|k| k.is_match(host))
            || self.regex.as_ref().is_some_and(|r| r.is_match(host))
    }
}
