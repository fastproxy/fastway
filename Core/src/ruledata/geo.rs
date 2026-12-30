use std::{
    collections::HashMap,
    net::IpAddr,
    ops::Range,
    path::{Path, PathBuf},
    sync::Arc,
};

use anyhow::{Context, Result, anyhow, bail, ensure};
use ipnet::IpNet;
use maxminddb::Reader;
use prost::{
    Message,
    encoding::{WireType, decode_key, decode_length_delimiter, skip_field},
};

use super::{
    Domains, Ips, MAX_ENTRIES, MAX_PROFILE, index::DomainBuilder, parse_yaml, read_asset,
    text_lines,
};

const PRIVATE: &[&str] = &[
    "0.0.0.0/8",
    "10.0.0.0/8",
    "100.64.0.0/10",
    "127.0.0.0/8",
    "169.254.0.0/16",
    "172.16.0.0/12",
    "192.168.0.0/16",
    "198.18.0.0/15",
    "224.0.0.0/4",
    "240.0.0.0/4",
    "::/128",
    "::1/128",
    "fc00::/7",
    "fe80::/10",
    "ff00::/8",
];

#[derive(Default, Clone)]
pub(crate) struct LocalFiles {
    geoip: Option<String>,
    geosite: Option<String>,
}

#[derive(Clone)]
pub struct Geo {
    root: PathBuf,
    fallback: Option<PathBuf>,
    geoip: Asset,
    geosite: Asset,
    ips: HashMap<String, Arc<Ips>>,
    sites: HashMap<String, Arc<Domains>>,
    remaining: usize,
}

impl Geo {
    pub fn new(root: &Path, geoip: Option<&str>, geosite: Option<&str>) -> Self {
        Self {
            root: root.to_owned(),
            fallback: None,
            geoip: Asset::new(
                geoip,
                &[
                    "geoip.dat",
                    "GeoIP.dat",
                    "Country.mmdb",
                    "country.mmdb",
                    "geoip.yaml",
                    "geoip.yml",
                    "geoip.txt",
                ],
            ),
            geosite: Asset::new(
                geosite,
                &[
                    "geosite.dat",
                    "GeoSite.dat",
                    "geosite.yaml",
                    "geosite.yml",
                    "geosite.txt",
                ],
            ),
            ips: HashMap::new(),
            sites: HashMap::new(),
            remaining: 256 * 1024 * 1024,
        }
    }

    pub fn with_fallback(mut self, dir: Option<PathBuf>) -> Self {
        self.fallback = dir;
        self
    }

    pub(crate) fn local_files(&self) -> LocalFiles {
        LocalFiles {
            geoip: self.geoip.path.clone(),
            geosite: self.geosite.path.clone(),
        }
    }

    pub(crate) fn reuse_files(&mut self, files: &LocalFiles) {
        if self.geoip.path.is_none() {
            self.geoip.path.clone_from(&files.geoip);
        }
        if self.geosite.path.is_none() {
            self.geosite.path.clone_from(&files.geosite);
        }
    }

    pub(crate) fn in_use(&self) -> bool {
        !self.ips.is_empty() || !self.sites.is_empty()
    }

    pub fn ip(&mut self, key: &str) -> Result<Arc<Ips>> {
        let code = key.to_ascii_lowercase();
        ensure!(!code.is_empty(), "missing GEOIP code");
        if let Some(ips) = self.ips.get(&code) {
            return Ok(ips.clone());
        }
        let ips = if code == "private" {
            Ips::parse(PRIVATE.iter().copied())?
        } else {
            match self
                .geoip
                .load(&self.root, self.fallback.as_deref())
                .context("cannot load GEOIP database")?
            {
                Database::Mmdb(reader) => {
                    ensure!(
                        code.len() == 2 && code.bytes().all(|b| b.is_ascii_alphabetic()),
                        "MMDB requires a country code"
                    );
                    Ips::Country(reader.clone(), code.clone())
                }
                Database::Text(map) => {
                    let values = map.get(&code).context("unknown GEOIP code")?;
                    Ips::parse(values.iter().map(String::as_str))?
                }
                Database::Dat(dat) => {
                    let mut ranges = Vec::new();
                    let reverse = dat.records(&code, &mut self.remaining, |record| {
                        let cidr = Cidr::decode(record)?;
                        let ip = match cidr.ip.len() {
                            4 => IpAddr::from(<[u8; 4]>::try_from(cidr.ip.as_slice())?),
                            16 => IpAddr::from(<[u8; 16]>::try_from(cidr.ip.as_slice())?),
                            _ => bail!("invalid GEOIP address"),
                        };
                        let net = IpNet::new(ip, cidr.prefix.try_into()?)?;
                        ranges.push((net.network(), net.broadcast()));
                        Ok(())
                    })?;
                    Ips::ranges(ranges, reverse)?
                }
            }
        };
        let ips = Arc::new(ips);
        self.ips.insert(code, ips.clone());
        Ok(ips)
    }

    pub fn site(&mut self, key: &str) -> Result<Arc<Domains>> {
        let key = key.to_ascii_lowercase();
        if let Some(domains) = self.sites.get(&key) {
            return Ok(domains.clone());
        }
        let mut parts = key.split('@');
        let code = parts.next().context("missing GEOSITE category")?;
        let attrs = parts.collect::<Vec<_>>();
        ensure!(
            !code.is_empty()
                && attrs.len() <= 16
                && attrs.iter().all(|a| !a.trim_start_matches('!').is_empty()),
            "invalid GEOSITE selector"
        );
        let mut domains = DomainBuilder::default();
        match self
            .geosite
            .load(&self.root, self.fallback.as_deref())
            .context("cannot load GEOSITE database")?
        {
            Database::Mmdb(_) => bail!("GEOSITE requires a domain list"),
            Database::Text(map) => {
                let values = map.get(&key).context("unknown GEOSITE category")?;
                for value in values {
                    let (kind, word) = match value.split_once(':') {
                        Some(("keyword", word)) => (0, word),
                        Some(("regexp" | "regex", word)) => (1, word),
                        Some(("domain", word)) => (2, word),
                        Some(("full", word)) => (3, word),
                        _ => (2, value.as_str()),
                    };
                    domains.geosite(kind, word)?;
                }
            }
            Database::Dat(dat) => {
                dat.records(code, &mut self.remaining, |record| {
                    let domain = Domain::decode(record)?;
                    if attrs.iter().all(|attr| {
                        let wanted = attr.strip_prefix('!').unwrap_or(attr);
                        let present = domain
                            .attributes
                            .iter()
                            .any(|a| a.key.eq_ignore_ascii_case(wanted));
                        present != attr.starts_with('!')
                    }) {
                        domains.geosite(domain.kind, &domain.value)?;
                    }
                    Ok(())
                })?;
            }
        }
        let domains = Arc::new(domains.build()?);
        self.sites.insert(key, domains.clone());
        Ok(domains)
    }
}

#[derive(Clone)]
struct Asset {
    path: Option<String>,
    defaults: &'static [&'static str],
    database: Option<Arc<Database>>,
}

enum Database {
    Mmdb(Arc<Reader<memmap2::Mmap>>),
    Dat(Dat),
    Text(HashMap<String, Vec<String>>),
}

impl Asset {
    fn new(path: Option<&str>, defaults: &'static [&'static str]) -> Self {
        Self {
            path: path.map(str::to_owned),
            defaults,
            database: None,
        }
    }

    fn load(&mut self, root: &Path, fallback: Option<&Path>) -> Result<&Database> {
        if self.database.is_none() {
            if self.path.is_none() {
                self.path = self.defaults.iter().copied().find(|name| {
                    !matches!(root.join(name).symlink_metadata(), Err(e) if e.kind() == std::io::ErrorKind::NotFound)
                }).map(str::to_owned);
            }
            let (root, path) = match self.path.as_deref() {
                Some(path) => (root, path),
                None => (
                    fallback.context("no local database in profile directory")?,
                    self.defaults[0],
                ),
            };
            let extension = Path::new(path)
                .extension()
                .and_then(|s| s.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            let limit = if matches!(extension.as_str(), "dat" | "mmdb") {
                96 * 1024 * 1024
            } else {
                MAX_PROFILE
            };
            let data = read_asset(root, path, limit)?;
            self.database = Some(Arc::new(match extension.as_str() {
                "mmdb" => {
                    let reader = Reader::from_source(data).map_err(|_| anyhow!("invalid MMDB"))?;
                    reader.verify().map_err(|_| anyhow!("corrupt MMDB"))?;
                    Database::Mmdb(Arc::new(reader))
                }
                "dat" => Database::Dat(Dat::new(data)?),
                "yaml" | "yml" => Database::Text(parse_yaml::<Categories>(&data)?.0),
                "txt" => {
                    let mut map = HashMap::<String, Vec<String>>::new();
                    for (i, line) in text_lines(&data)?.enumerate() {
                        ensure!(i < MAX_ENTRIES, "oversized rule list");
                        let (code, value) =
                            line.split_once(',').context("expected category,value")?;
                        map.entry(code.trim().to_ascii_lowercase())
                            .or_default()
                            .push(value.trim().to_owned());
                    }
                    Database::Text(map)
                }
                _ => bail!("unknown geodata format"),
            }));
        }
        self.database.as_deref().context("missing geodata")
    }
}

struct Categories(HashMap<String, Vec<String>>);

impl<'de> serde::Deserialize<'de> for Categories {
    fn deserialize<D: serde::Deserializer<'de>>(de: D) -> std::result::Result<Self, D::Error> {
        struct Groups;
        impl<'de> serde::de::Visitor<'de> for Groups {
            type Value = Categories;

            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a map of categories to rule lists")
            }

            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                mut map: A,
            ) -> std::result::Result<Categories, A::Error> {
                let mut groups = HashMap::new();
                let mut total = 0;
                let mut count = 0;
                while let Some((code, entries)) = map.next_entry::<String, super::Entries>()? {
                    total += code.len() + entries.0.iter().map(String::len).sum::<usize>();
                    count += entries.0.len();
                    if total > MAX_PROFILE || count > MAX_ENTRIES || groups.len() >= 65536 {
                        return Err(serde::de::Error::custom("geodata is too large"));
                    }
                    if groups
                        .insert(code.to_ascii_lowercase(), entries.0)
                        .is_some()
                    {
                        return Err(serde::de::Error::custom("duplicate category"));
                    }
                }
                Ok(Categories(groups))
            }
        }
        de.deserialize_map(Groups)
    }
}

// Both V2Ray lists contain length-delimited groups. Index group byte ranges
// once, then decode only the individual records requested by the profile.
struct Dat {
    data: memmap2::Mmap,
    groups: HashMap<String, (Range<usize>, bool)>,
}

impl Dat {
    fn new(data: memmap2::Mmap) -> Result<Self> {
        let mut groups = HashMap::new();
        let mut input = data.as_ref();
        while let Some(body) = next(&mut input, 1)? {
            ensure!(groups.len() < 65536, "too many geodata categories");
            let header = Header::decode(body)?;
            let end = data.len() - input.len();
            let range = end - body.len()..end;
            ensure!(
                !header.code.is_empty()
                    && groups
                        .insert(header.code.to_ascii_lowercase(), (range, header.reverse))
                        .is_none(),
                "missing or duplicate geodata category"
            );
        }
        Ok(Self { data, groups })
    }

    fn records(
        &self,
        code: &str,
        remaining: &mut usize,
        mut add: impl FnMut(&[u8]) -> Result<()>,
    ) -> Result<bool> {
        let (range, reverse) = self.groups.get(code).context("unknown geodata category")?;
        let mut input = &self.data[range.clone()];
        while let Some(record) = next(&mut input, 2)? {
            ensure!(record.len() <= 65536, "oversized geodata record");
            *remaining = remaining
                .checked_sub(record.len() + 64)
                .context("oversized geodata selection")?;
            add(record)?;
        }
        Ok(*reverse)
    }
}

fn next<'a>(input: &mut &'a [u8], wanted: u32) -> Result<Option<&'a [u8]>> {
    while !input.is_empty() {
        let (tag, wire) = decode_key(input)?;
        if tag == wanted {
            ensure!(wire == WireType::LengthDelimited, "invalid geodata field");
            let len = decode_length_delimiter(&mut *input)?;
            return Ok(Some(input.split_off(..len).context("truncated geodata")?));
        }
        skip_field(wire, tag, input, Default::default())?;
    }
    Ok(None)
}

#[derive(Message)]
struct Header {
    #[prost(string, tag = "1")]
    code: String,
    #[prost(bool, tag = "3")]
    reverse: bool,
}

#[derive(Message)]
struct Cidr {
    #[prost(bytes, tag = "1")]
    ip: Vec<u8>,
    #[prost(uint32, tag = "2")]
    prefix: u32,
}

#[derive(Message)]
struct Domain {
    #[prost(int32, tag = "1")]
    kind: i32,
    #[prost(string, tag = "2")]
    value: String,
    #[prost(message, repeated, tag = "3")]
    attributes: Vec<Attribute>,
}

#[derive(Message)]
struct Attribute {
    #[prost(string, tag = "1")]
    key: String,
}
