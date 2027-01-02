use std::{
    collections::BTreeMap,
    net::IpAddr,
    path::{Path, PathBuf},
    sync::Arc,
};

use anyhow::{Context, Result, bail, ensure};
use ipnet::IpNet;

use super::{CompiledProfile, Profile, split_fields, unparenthesize};
use crate::ruledata::{Domains, Geo, Ips, LocalFiles, RuleSet};

mod ordered;
pub(crate) use ordered::Rules;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Network {
    Tcp,
    Udp,
}

pub(crate) struct Input<'a> {
    pub host: &'a str,
    pub port: u16,
    pub ip: Option<IpAddr>,
    pub network: Network,
    pub resolved: Option<&'a [IpAddr]>,
    pub executable: Option<&'a Path>,
}

impl Input<'_> {
    fn any_ip(&self, no_resolve: bool, test: impl Fn(IpAddr) -> bool) -> Decision {
        if let Some(ip) = self.ip {
            return Ok(test(ip));
        }
        if no_resolve {
            return Ok(false);
        }
        Ok(self.resolved.ok_or(Need::Dns)?.iter().copied().any(test))
    }
}

#[derive(Debug, Eq, PartialEq)]
pub(crate) enum Need {
    Dns,
    Process,
    Unavailable,
}

type Decision = Result<bool, Need>;

pub(super) struct Rule<'a> {
    predicate: Predicate,
    pub(super) target: &'a str,
}

#[derive(Clone)]
enum Predicate {
    All,
    Domain(String),
    Suffix(String),
    Keyword(String),
    Ip(IpNet, bool),
    Network(Network),
    Port(u16),
    Process {
        path: bool,
        matcher: ProcessMatch,
    },
    GeoIp {
        code: String,
        ips: Option<Arc<Ips>>,
        no_resolve: bool,
    },
    GeoSite {
        key: String,
        domains: Option<Arc<Domains>>,
    },
    Provider(String, bool),
    And(Vec<Self>),
    Or(Vec<Self>),
    Not(Box<Self>),
}

#[derive(Clone)]
enum ProcessMatch {
    Exact(String),
    Pattern(regex::Regex),
}

const PATTERN_BYTES: usize = 512 * 1024;
const CACHE_BYTES: usize = 128 * 1024;

#[derive(Default)]
struct Parser {
    patterns: usize,
}

impl Parser {
    fn rule<'a>(&mut self, input: &'a str) -> Result<Rule<'a>> {
        if !input.contains(['(', ')', '[', '\\']) {
            let mut parts = input.split(',').map(str::trim);
            if let (Some(kind), Some(value), Some(target), None) =
                (parts.next(), parts.next(), parts.next(), parts.next())
                && !matches!(target, "" | "no-resolve")
            {
                let predicate = Predicate::parse(&[kind, value], false, 0, self)?;
                return Ok(Rule { predicate, target });
            }
        }
        let mut fields = split_fields(input)?;
        let no_resolve = take_no_resolve(&mut fields);
        let target = fields
            .pop()
            .filter(|value| !value.is_empty())
            .context("route target is missing")?;
        let predicate = Predicate::parse(&fields, no_resolve, 0, self)?;
        Ok(Rule { predicate, target })
    }

    fn process_pattern(&mut self, kind: &str, values: &[&str]) -> Result<ProcessMatch> {
        ensure!(self.patterns < 128, "too many process patterns");
        self.patterns += 1;
        let wildcard = kind.ends_with("-WILDCARD");
        let value = values.join(",");
        ensure!(value.len() <= 4096, "process pattern is too long");
        let expression = if wildcard {
            let escaped = regex::escape(&value)
                .replace(r"\*", ".*")
                .replace(r"\?", ".");
            format!(r"\A{escaped}\z")
        } else {
            value
        };
        let regex = regex::RegexBuilder::new(&expression)
            .size_limit(PATTERN_BYTES)
            .dfa_size_limit(CACHE_BYTES)
            .case_insensitive(wildcard)
            .build()
            .map_err(|_| anyhow::anyhow!("invalid or oversized process pattern"))?;
        Ok(ProcessMatch::Pattern(regex))
    }
}

#[cfg(test)]
impl<'a> Rule<'a> {
    pub(super) fn parse(input: &'a str) -> Result<Self> {
        Parser::default().rule(input)
    }

    pub fn evaluate(&self, input: &Input<'_>, sets: &RuleSets) -> Decision {
        self.predicate.evaluate(input, sets, false)
    }

    pub fn needs_resolution(&self) -> bool {
        self.predicate.needs_resolution()
    }

    pub fn matches(&self, host: &str, port: u16, ip: Option<IpAddr>, resolved: &[IpAddr]) -> bool {
        self.evaluate(
            &Input {
                host,
                port,
                ip,
                network: Network::Tcp,
                resolved: Some(resolved),
                executable: None,
            },
            &RuleSets::default(),
        ) == Ok(true)
    }
}

fn take_no_resolve(fields: &mut Vec<&str>) -> bool {
    if fields.last() == Some(&"no-resolve") {
        fields.pop();
        return true;
    }
    false
}

pub(crate) fn rule_parts<'a>(source: &'a str, target: &str) -> (&'a str, &'a str) {
    let (kind, tail) = source.split_once(',').unwrap_or((source, ""));
    let tail = match tail.rsplit_once(',') {
        Some((rest, flag)) if flag.trim() == "no-resolve" => rest,
        _ => tail,
    };
    let payload = tail
        .trim_end()
        .strip_suffix(target)
        .and_then(|rest| rest.trim_end().strip_suffix(','))
        .map_or("", str::trim);
    (kind.trim(), payload)
}

impl Predicate {
    fn parse(fields: &[&str], no_resolve: bool, depth: usize, parser: &mut Parser) -> Result<Self> {
        ensure!(depth < 12, "rule nesting is too deep");
        #[cfg(target_os = "android")]
        ensure!(
            !fields
                .first()
                .is_some_and(|kind| kind.starts_with("PROCESS-")),
            "process rules are unavailable on Android"
        );
        let word = |value: &str| value.trim_end_matches('.').to_ascii_lowercase();
        ensure!(!fields.contains(&""), "empty rule parameter");
        Ok(match fields {
            ["MATCH"] => Self::All,
            ["DOMAIN", value] => Self::Domain(word(value)),
            ["DOMAIN-SUFFIX", value] => Self::Suffix(word(value)),
            ["DOMAIN-KEYWORD", value] => Self::Keyword(word(value)),
            ["IP-CIDR" | "IP-CIDR6", value] => Self::Ip(value.parse()?, no_resolve),
            ["NETWORK", value] if value.eq_ignore_ascii_case("tcp") => Self::Network(Network::Tcp),
            ["NETWORK", value] if value.eq_ignore_ascii_case("udp") => Self::Network(Network::Udp),
            ["DST-PORT", value] => Self::Port(value.parse()?),
            [kind @ ("PROCESS-NAME" | "PROCESS-PATH"), value] => Self::Process {
                path: *kind == "PROCESS-PATH",
                matcher: ProcessMatch::Exact((*value).to_owned()),
            },
            [
                kind @ ("PROCESS-NAME-REGEX"
                | "PROCESS-PATH-REGEX"
                | "PROCESS-NAME-WILDCARD"
                | "PROCESS-PATH-WILDCARD"),
                values @ ..,
            ] if !values.is_empty() => Self::Process {
                path: kind.starts_with("PROCESS-PATH-"),
                matcher: parser.process_pattern(kind, values)?,
            },
            ["GEOIP", code] => Self::GeoIp {
                code: (*code).to_owned(),
                ips: None,
                no_resolve,
            },
            ["GEOSITE", key] => Self::GeoSite {
                key: (*key).to_owned(),
                domains: None,
            },
            ["RULE-SET", name] => Self::Provider((*name).to_owned(), no_resolve),
            [kind @ ("AND" | "OR" | "NOT"), value] => {
                let terms = split_fields(unparenthesize(value)?)?;
                let mut parsed = Vec::new();
                for term in terms {
                    let mut fields = split_fields(unparenthesize(term)?)?;
                    let nested = take_no_resolve(&mut fields);
                    parsed.push(Self::parse(
                        &fields,
                        no_resolve || nested,
                        depth + 1,
                        parser,
                    )?);
                }
                match *kind {
                    "AND" => Self::And(parsed),
                    "OR" => Self::Or(parsed),
                    _ if parsed.len() == 1 => Self::Not(Box::new(parsed.remove(0))),
                    _ => bail!("NOT requires one predicate"),
                }
            }
            _ => bail!("unsupported routing predicate"),
        })
    }

    fn evaluate(&self, input: &Input<'_>, sets: &RuleSets, suppress_dns: bool) -> Decision {
        let host = input.host;
        Ok(match self {
            Self::All => true,
            Self::Domain(value) => host == value,
            Self::Suffix(value) => {
                host == value
                    || host
                        .strip_suffix(value)
                        .is_some_and(|prefix| prefix.ends_with('.'))
            }
            Self::Keyword(value) => host.contains(value),
            Self::Ip(cidr, no) => input.any_ip(suppress_dns || *no, |ip| cidr.contains(&ip))?,
            Self::Network(kind) => input.network == *kind,
            Self::Port(value) => input.port == *value,
            Self::Process { path, matcher } => {
                let executable = input.executable.ok_or(Need::Process)?;
                let actual = if *path {
                    Some(executable.as_os_str())
                } else {
                    executable.file_name()
                };
                let actual = actual.and_then(|s| s.to_str()).ok_or(Need::Unavailable)?;
                match matcher {
                    ProcessMatch::Exact(value) => actual.eq_ignore_ascii_case(value),
                    ProcessMatch::Pattern(pattern) => pattern.is_match(actual),
                }
            }
            Self::GeoIp {
                code,
                ips,
                no_resolve,
            } => {
                let ips = ips.as_ref().ok_or(Need::Unavailable)?;
                input.any_ip(suppress_dns || *no_resolve, |ip| {
                    ips.matches(ip) != code.starts_with('!')
                })?
            }
            Self::GeoSite { key, domains } => {
                input.ip.is_none()
                    && (domains.as_ref().ok_or(Need::Unavailable)?.matches(host)
                        != key.starts_with('!'))
            }
            Self::Provider(name, no) => {
                let loaded = sets
                    .providers
                    .get(name)
                    .and_then(Option::as_ref)
                    .ok_or(Need::Unavailable)?;
                match loaded.matcher.as_ref() {
                    Loaded::Domains(domains) => input.ip.is_none() && domains.matches(host),
                    Loaded::Ips(ips) => input.any_ip(suppress_dns || *no, |ip| ips.matches(ip))?,
                    Loaded::Classical(rules) => Self::any(rules, input, sets, suppress_dns || *no)?,
                }
            }
            Self::And(values) => {
                for term in values {
                    if !term.evaluate(input, sets, suppress_dns)? {
                        return Ok(false);
                    }
                }
                true
            }
            Self::Or(values) => Self::any(values, input, sets, suppress_dns)?,
            Self::Not(value) => !value.evaluate(input, sets, suppress_dns)?,
        })
    }

    fn any(terms: &[Self], input: &Input<'_>, sets: &RuleSets, suppress_dns: bool) -> Decision {
        for term in terms {
            if term.evaluate(input, sets, suppress_dns)? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn bind(
        &mut self,
        geo: &mut Geo,
        provider: &mut impl FnMut(&str, &mut Geo) -> Result<()>,
    ) -> Result<()> {
        match self {
            Self::GeoIp { code, ips, .. } => {
                *ips = Some(geo.ip(code.strip_prefix('!').unwrap_or(code))?)
            }
            Self::GeoSite { key, domains } => {
                *domains = Some(geo.site(key.strip_prefix('!').unwrap_or(key))?)
            }
            Self::Provider(name, _) => provider(name, geo)?,
            Self::And(terms) | Self::Or(terms) => {
                for term in terms {
                    term.bind(geo, provider)?;
                }
            }
            Self::Not(term) => term.bind(geo, provider)?,
            _ => {}
        }
        Ok(())
    }

    fn needs_resolution(&self) -> bool {
        match self {
            Self::Ip(_, no) | Self::GeoIp { no_resolve: no, .. } => !no,
            Self::And(values) | Self::Or(values) => values.iter().any(Self::needs_resolution),
            Self::Not(value) => value.needs_resolution(),
            _ => false,
        }
    }
}

#[derive(Default, Clone)]
pub(crate) struct RuleSets {
    providers: BTreeMap<String, Option<Prepared>>,
    uses_geo: bool,
    local_files: LocalFiles,
    remote_geo: Option<Arc<Geo>>,
}

#[derive(Clone)]
struct Prepared {
    matcher: Arc<Loaded>,
    index_bytes: usize,
}

pub(crate) struct Download {
    index: Prepared,
    geo: Option<Arc<Geo>>,
}

enum Loaded {
    Domains(Arc<Domains>),
    Ips(Arc<Ips>),
    Classical(Vec<Predicate>),
}

impl RuleSets {
    pub(crate) fn uses_data(&self) -> bool {
        self.uses_geo || !self.providers.is_empty()
    }

    fn check_size(&self, name: &str, next: &Prepared) -> Result<()> {
        const MAX_INDEX_BYTES: usize = 128 * 1024 * 1024;
        let other = self
            .providers
            .iter()
            .filter(|(key, _)| *key != name)
            .filter_map(|(_, value)| value.as_ref())
            .map(|value| value.index_bytes)
            .sum::<usize>();
        ensure!(
            next.index_bytes <= MAX_INDEX_BYTES.saturating_sub(other),
            "rule index limit exceeded"
        );
        Ok(())
    }
}

impl Prepared {
    fn rebind(&self, geo: &mut Geo) -> Result<Self> {
        let Loaded::Classical(terms) = self.matcher.as_ref() else {
            return Ok(self.clone());
        };
        let mut terms = terms.clone();
        for term in &mut terms {
            term.bind(geo, &mut |_, _| bail!("nested RULE-SET is not allowed"))?;
        }
        Ok(Self {
            matcher: Arc::new(Loaded::Classical(terms)),
            index_bytes: self.index_bytes,
        })
    }

    fn compile(set: RuleSet, geo: &mut Geo) -> Result<Self> {
        let mut index_bytes = match &set {
            RuleSet::Domains(domains) => domains.index_bytes(),
            RuleSet::Ips(ips) => ips.index_bytes(),
            RuleSet::Classical(lines) => {
                lines.len() * size_of::<Predicate>() + lines.iter().map(String::len).sum::<usize>()
            }
        };
        let matcher = Arc::new(match set {
            RuleSet::Domains(domains) => Loaded::Domains(domains),
            RuleSet::Ips(ips) => Loaded::Ips(ips),
            RuleSet::Classical(lines) => {
                ensure!(lines.len() <= 100_000, "too many classical rules");
                let mut terms = Vec::with_capacity(lines.len());
                let mut parser = Parser::default();
                for line in lines {
                    let mut fields = split_fields(&line)?;
                    let no = take_no_resolve(&mut fields);
                    let mut term = Predicate::parse(&fields, no, 0, &mut parser)?;
                    term.bind(geo, &mut |_, _| bail!("nested RULE-SET is not allowed"))?;
                    terms.push(term);
                }
                index_bytes += (PATTERN_BYTES + CACHE_BYTES) * parser.patterns;
                Loaded::Classical(terms)
            }
        });
        Ok(Self {
            matcher,
            index_bytes,
        })
    }
}

fn bundled_rules() -> Option<PathBuf> {
    let path = std::env::current_exe().ok()?;
    let macos = path.parent()?;
    if macos.file_name()? != "MacOS" || macos.parent()?.file_name()? != "Contents" {
        return None;
    }
    Some(macos.parent()?.join("Resources/Rules"))
}

impl Profile {
    fn geo(&self, root: &Path) -> Geo {
        Geo::new(
            root,
            self.x_fastway_geoip.as_deref(),
            self.x_fastway_geosite.as_deref(),
        )
        .with_fallback(bundled_rules())
    }
}

impl CompiledProfile {
    pub(crate) fn bind_rules(&mut self, root: &Path, previous: Option<&Self>) -> Result<()> {
        let mut geo = self.profile.geo(root);
        if let Some(previous) = previous {
            // A local database may be absent briefly during an update. Changing
            // to a different default or the app bundle could reroute traffic.
            geo.reuse_files(&previous.sets.local_files);
        }
        let mut sets = RuleSets::default();
        for (i, predicate) in &mut Arc::make_mut(&mut self.rules).ordered {
            predicate
                .bind(&mut geo, &mut |name, geo| {
                    if sets.providers.contains_key(name) {
                        return Ok(());
                    }
                    let source = self
                        .profile
                        .rule_providers
                        .get(name)
                        .context("missing rule provider")?;
                    let data = if source.is_remote() {
                        previous
                            .and_then(|p| p.sets.providers.get(name)?.as_ref())
                            .map(|index| index.rebind(geo))
                            .transpose()?
                    } else {
                        Some(Prepared::compile(source.load(root, None)?, geo)?)
                    };
                    if let Some(index) = &data {
                        sets.check_size(name, index)?;
                    }
                    sets.providers.insert(name.to_owned(), data);
                    Ok(())
                })
                .with_context(|| format!("rule {} data is invalid", *i + 1))?;
        }
        sets.uses_geo = geo.in_use();
        sets.local_files = geo.local_files();
        if sets.providers.keys().any(|name| {
            let source = &self.profile.rule_providers[name];
            source.is_remote() && source.uses_geo_rules()
        }) {
            sets.remote_geo = Some(Arc::new(geo));
        }
        self.sets = sets;
        Ok(())
    }

    pub(crate) fn remote_rules(&self) -> impl Iterator<Item = &String> {
        self.sets
            .providers
            .keys()
            .filter(|name| self.profile.rule_providers[*name].is_remote())
    }

    pub(crate) fn loaded(&self) -> bool {
        self.sets.providers.values().all(Option::is_some)
    }

    pub(crate) fn prepare_download(
        &self,
        root: &Path,
        name: &str,
        bytes: &[u8],
    ) -> Result<Download> {
        let source = self
            .profile
            .rule_providers
            .get(name)
            .context("missing rule provider")?;
        ensure!(
            source.is_remote() && self.sets.providers.contains_key(name),
            "inactive rule source"
        );
        let data = source.load(root, Some(bytes))?;
        let mut geo = self.sets.remote_geo.clone();
        let index = match (&data, geo.as_mut()) {
            (RuleSet::Classical(_), Some(shared)) => {
                Prepared::compile(data, Arc::make_mut(shared))?
            }
            _ => Prepared::compile(data, &mut self.profile.geo(root))?,
        };
        self.sets.check_size(name, &index)?;
        Ok(Download { index, geo })
    }

    pub(crate) fn install_download(&mut self, name: &str, download: Download) {
        if let Some(geo) = &download.geo {
            self.sets.local_files = geo.local_files();
        }
        self.sets.remote_geo = download.geo;
        self.sets
            .providers
            .insert(name.to_owned(), Some(download.index));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn index_budget_charges_the_replacement_only_once() -> Result<()> {
        let index = Prepared {
            matcher: Arc::new(Loaded::Classical(vec![])),
            index_bytes: 80 * 1024 * 1024,
        };
        let mut sets = RuleSets::default();
        sets.providers.insert("a".into(), Some(index.clone()));
        sets.check_size("a", &index)?;
        assert!(sets.check_size("b", &index).is_err());
        Ok(())
    }

    #[test]
    fn process_patterns_are_bounded_across_nested_terms() -> Result<()> {
        let mut parser = Parser::default();
        let rule = "AND,((PROCESS-NAME-REGEX,^A$),(PROCESS-PATH-WILDCARD,*/A)),DIRECT";
        for _ in 0..64 {
            parser.rule(rule)?;
        }
        assert!(parser.rule(rule).is_err());
        assert!(Rule::parse("PROCESS-NAME-REGEX,(abc){1000000},DIRECT").is_err());
        assert!(
            Rule::parse(&format!(
                "PROCESS-PATH-WILDCARD,{},DIRECT",
                "x".repeat(4097)
            ))
            .is_err()
        );
        Ok(())
    }
}
