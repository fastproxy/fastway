use std::{
    fs::File,
    io::Read,
    path::{Component, Path},
    sync::Arc,
    time::Duration,
};

use anyhow::{Context, Result, anyhow, ensure};
use nix::{
    fcntl::{OFlag, openat},
    sys::stat::Mode,
};
use serde::Deserialize;
use url::Url;

use crate::config::{MAX_PROFILE, checked_url, parse_yaml};

mod geo;
mod index;
mod mrs;
#[cfg(test)]
mod tests;

pub use geo::Geo;
pub(crate) use geo::LocalFiles;
pub use index::{Domains, Ips};

const MAX_ENTRIES: usize = 1_000_000;

#[derive(Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
enum Source {
    Inline,
    File,
    Http,
}

#[derive(Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
enum Behavior {
    Domain,
    Ipcidr,
    Classical,
}

#[derive(Clone, Copy, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
enum Format {
    #[default]
    Yaml,
    Text,
    Mrs,
}

#[derive(Clone, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub struct RuleProvider {
    #[serde(rename = "type")]
    kind: Source,
    behavior: Behavior,
    #[serde(default)]
    format: Format,
    path: Option<String>,
    pub url: Option<Url>,
    interval: Option<u64>,
    #[serde(default)]
    payload: Entries,
}

#[derive(Clone)]
pub enum RuleSet {
    Domains(Arc<Domains>),
    Ips(Arc<Ips>),
    Classical(Vec<String>),
}

impl RuleProvider {
    pub fn validate(&self) -> Result<()> {
        if let Some(path) = &self.path {
            validate_path(path)?;
        }
        if let Some(url) = &self.url {
            checked_url(url.as_str())?;
            let local = match url.host() {
                Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
                Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
                _ => false,
            };
            ensure!(
                local || url.scheme() == "https",
                "remote rules require HTTPS"
            );
        }
        ensure!(
            self.format != Format::Mrs || self.behavior != Behavior::Classical,
            "MRS supports domain and ipcidr providers only"
        );
        ensure!(
            match self.kind {
                Source::Inline =>
                    !self.payload.0.is_empty()
                        && self.path.is_none()
                        && self.url.is_none()
                        && self.format != Format::Mrs,
                Source::File =>
                    self.path.is_some() && self.url.is_none() && self.payload.0.is_empty(),
                Source::Http => self.url.is_some() && self.payload.0.is_empty(),
            },
            "rule provider requires inline payload, file path or HTTP(S) URL"
        );
        Ok(())
    }

    pub fn is_remote(&self) -> bool {
        self.kind == Source::Http
    }

    pub(crate) fn uses_geo_rules(&self) -> bool {
        self.behavior == Behavior::Classical
    }

    pub fn interval(&self) -> Duration {
        Duration::from_secs(self.interval.unwrap_or(86400).clamp(60, 604800))
    }

    pub fn load(&self, root: &Path, remote: Option<&[u8]>) -> Result<RuleSet> {
        self.validate()?;
        if self.kind == Source::Inline {
            return self.compile(self.payload.0.clone());
        }
        let local;
        let data = if let Some(bytes) = remote.filter(|_| self.is_remote()) {
            bytes
        } else {
            let path = self
                .path
                .as_deref()
                .context("rule provider has no local data")?;
            local = read_asset(root, path, MAX_PROFILE)?;
            &local
        };
        ensure!(data.len() <= MAX_PROFILE, "rule provider is too large");
        match self.format {
            Format::Mrs => mrs::parse(self.behavior, data),
            Format::Text => self.compile(
                text_lines(data)?
                    .map(str::to_owned)
                    .take(MAX_ENTRIES + 1)
                    .collect(),
            ),
            Format::Yaml => {
                #[derive(Deserialize)]
                struct Payload {
                    payload: Entries,
                }
                self.compile(parse_yaml::<Payload>(data)?.payload.0)
            }
        }
    }

    fn compile(&self, mut entries: Vec<String>) -> Result<RuleSet> {
        ensure!(
            (1..=MAX_ENTRIES).contains(&entries.len()),
            "empty or oversized rule set"
        );
        for entry in &mut entries {
            if entry.trim() != entry {
                *entry = entry.trim().to_owned();
            }
            ensure!(
                !entry.is_empty() && entry.len() <= 8192,
                "invalid rule provider entry"
            );
        }
        Ok(match self.behavior {
            Behavior::Classical => RuleSet::Classical(entries),
            Behavior::Domain => {
                let mut domains = index::DomainBuilder::default();
                for (i, entry) in entries.into_iter().enumerate() {
                    domains
                        .pattern(&entry)
                        .with_context(|| format!("invalid domain entry {}", i + 1))?;
                }
                RuleSet::Domains(Arc::new(domains.build()?))
            }
            Behavior::Ipcidr => {
                RuleSet::Ips(Arc::new(Ips::parse(entries.iter().map(String::as_str))?))
            }
        })
    }
}

// YAML aliases can amplify a small download. Charge bytes and entries as
// each value is materialized, before retaining an entire expanded document.
#[derive(Clone, Default, PartialEq, Eq)]
struct Entries(Vec<String>);

impl<'de> Deserialize<'de> for Entries {
    fn deserialize<D: serde::Deserializer<'de>>(de: D) -> std::result::Result<Self, D::Error> {
        struct List;
        impl<'de> serde::de::Visitor<'de> for List {
            type Value = Entries;

            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a rule list")
            }

            fn visit_seq<A: serde::de::SeqAccess<'de>>(
                self,
                mut seq: A,
            ) -> std::result::Result<Entries, A::Error> {
                let mut entries = Vec::new();
                let mut total = 0;
                while let Some(item) = seq.next_element::<String>()? {
                    total += item.len();
                    if entries.len() >= MAX_ENTRIES || item.len() > 8192 || total > MAX_PROFILE {
                        return Err(serde::de::Error::custom("rule list is too large"));
                    }
                    entries.push(item);
                }
                Ok(Entries(entries))
            }
        }
        de.deserialize_seq(List)
    }
}

fn text_lines(data: &[u8]) -> Result<impl Iterator<Item = &str>> {
    let text = std::str::from_utf8(data).context("rule list is not UTF-8")?;
    Ok(text
        .trim_start_matches('\u{feff}')
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#') && !line.starts_with("//")))
}

fn validate_path(path: &str) -> Result<()> {
    let path = Path::new(path);
    ensure!(
        path.file_name().is_some()
            && path
                .components()
                .all(|p| matches!(p, Component::Normal(_) | Component::CurDir)),
        "rule asset must be relative to the profile directory"
    );
    Ok(())
}

pub(crate) fn read_asset(root: &Path, path: &str, limit: usize) -> Result<memmap2::Mmap> {
    validate_path(path)?;
    let mut file =
        File::open(root).map_err(|e| anyhow!("cannot open profile directory: {}", e.kind()))?;
    let mut parts = Path::new(path).components().peekable();
    while let Some(part) = parts.next() {
        let mut flags = OFlag::O_RDONLY | OFlag::O_NOFOLLOW | OFlag::O_NONBLOCK | OFlag::O_CLOEXEC;
        if parts.peek().is_some() {
            flags |= OFlag::O_DIRECTORY;
        }
        file = File::from(
            openat(&file, part.as_os_str(), flags, Mode::empty())
                .context("cannot open rule asset")?,
        );
    }
    let metadata = file.metadata()?;
    ensure!(metadata.is_file(), "rule asset is not a regular file");
    ensure!(metadata.len() <= limit as u64, "rule asset is too large");
    // An anonymous copy releases large pages promptly after indexing. Mapping
    // the original file would let a later truncate invalidate live lookups.
    let mut data = memmap2::MmapMut::map_anon(metadata.len() as usize)?;
    file.read_exact(&mut data)?;
    ensure!(file.read(&mut [0])? == 0, "rule asset grew while reading");
    Ok(data.make_read_only()?)
}
