use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

use anyhow::{Context, Result, ensure};

use super::{Input, Need, Parser, Predicate, Rule, RuleSets};

#[derive(Clone, Default)]
pub(crate) struct Rules {
    targets: Vec<Arc<str>>,
    pub(super) ordered: Vec<(usize, Predicate)>,
    exact: HashMap<Box<str>, usize>,
    suffix: HashMap<Box<str>, usize>,
}

impl Rules {
    pub(in crate::config) fn compile(
        sources: &[String],
        privacy: bool,
        valid: impl Fn(&str) -> bool,
    ) -> Result<(Self, HashSet<Arc<str>>)> {
        let mut parser = Parser::default();
        let mut names = HashSet::<Arc<str>>::new();
        let mut rules = Self {
            targets: Vec::with_capacity(sources.len()),
            ..Self::default()
        };
        let index_domains = sources.len() >= 64;
        if index_domains {
            let mut exact = 0;
            let mut suffix = 0;
            for source in sources {
                if source.starts_with("DOMAIN,") {
                    exact += 1;
                } else if source.starts_with("DOMAIN-SUFFIX,") {
                    suffix += 1;
                }
            }
            rules.exact.reserve(exact);
            rules.suffix.reserve(suffix);
        }
        for (index, source) in sources.iter().enumerate() {
            let Rule { predicate, target } = parser
                .rule(source)
                .with_context(|| format!("rule {} is invalid", index + 1))?;
            ensure!(
                !privacy || !predicate.needs_resolution(),
                "privacy mode requires no-resolve for IP rule {}",
                index + 1
            );
            let target = match names.get(target) {
                Some(name) => name.clone(),
                None => {
                    ensure!(valid(target), "rule {} is invalid", index + 1);
                    let name = Arc::<str>::from(target);
                    names.insert(name.clone());
                    name
                }
            };
            rules.targets.push(target);
            match predicate {
                Predicate::Domain(key) if index_domains => {
                    rules.exact.entry(key.into_boxed_str()).or_insert(index);
                }
                Predicate::Suffix(key) if index_domains => {
                    rules.suffix.entry(key.into_boxed_str()).or_insert(index);
                }
                other => rules.ordered.push((index, other)),
            }
        }
        Ok((rules, names))
    }

    pub fn len(&self) -> usize {
        self.targets.len()
    }

    pub fn target(&self, index: usize) -> &str {
        &self.targets[index]
    }

    pub fn targets(&self) -> impl Iterator<Item = &str> {
        self.targets.iter().map(AsRef::as_ref)
    }

    pub fn scan(&self, host: &str) -> RuleScan<'_> {
        let mut first_domain_index = self.exact.get(host).copied();
        if !self.suffix.is_empty() {
            let mut label = host;
            loop {
                if let Some(&index) = self.suffix.get(label) {
                    first_domain_index =
                        Some(first_domain_index.map_or(index, |earlier| earlier.min(index)));
                }
                let Some((_, rest)) = label.split_once('.') else {
                    break;
                };
                label = rest;
            }
        }
        RuleScan {
            remaining: &self.ordered,
            first_domain_index,
        }
    }

    #[cfg(test)]
    pub(in crate::config) fn needs_resolution(&self) -> bool {
        self.ordered.iter().any(|(_, p)| p.needs_resolution())
    }
}

pub(crate) struct RuleScan<'a> {
    remaining: &'a [(usize, Predicate)],
    first_domain_index: Option<usize>,
}

impl RuleScan<'_> {
    pub fn evaluate(&mut self, input: &Input<'_>, sets: &RuleSets) -> Result<Option<usize>, Need> {
        while let Some(((index, predicate), rest)) = self.remaining.split_first() {
            if self.first_domain_index.is_some_and(|hit| hit < *index) {
                break;
            }
            if predicate.evaluate(input, sets, false)? {
                return Ok(Some(*index));
            }
            self.remaining = rest;
        }
        Ok(self.first_domain_index)
    }
}

#[cfg(test)]
mod tests {
    use super::super::Network;
    use super::*;
    use std::path::Path;

    #[test]
    fn domain_candidates_agree_with_sequential_evaluation() -> Result<()> {
        let mut sources: Vec<_> = (0..300)
            .map(|i| match i % 5 {
                0 => format!("DOMAIN-SUFFIX,site{}.test.,A", i % 43),
                1 => format!("DOMAIN,www.SITE{}.test,B", i % 43),
                2 => format!("DOMAIN-KEYWORD,site{}.t,C", i % 43),
                3 => format!("DOMAIN-SUFFIX,WWW.site{}.test,D", i % 43),
                _ => format!("AND,((DOMAIN,site{}.test),(NETWORK,udp)),E", i % 43),
            })
            .collect();
        for offset in [0, 1, 19, 52] {
            sources.rotate_left(offset);
            let (rules, _) = Rules::compile(&sources, false, |_| true)?;
            let sequential = sources
                .iter()
                .map(|s| Rule::parse(s))
                .collect::<Result<Vec<_>>>()?;
            let sets = RuleSets::default();
            for i in 0..50 {
                for prefix in ["", "www.", "sub.www.", "a.", "lookalike"] {
                    let host = format!("{prefix}site{i}.test");
                    for network in [Network::Tcp, Network::Udp] {
                        let input = Input {
                            host: &host,
                            network,
                            port: 443,
                            ip: None,
                            resolved: None,
                            executable: None,
                        };
                        let expected = sequential
                            .iter()
                            .position(|r| r.evaluate(&input, &sets) == Ok(true));
                        assert_eq!(
                            rules.scan(&host).evaluate(&input, &sets),
                            Ok(expected),
                            "{host}"
                        );
                    }
                }
            }
        }
        Ok(())
    }

    #[test]
    fn domain_candidates_do_not_skip_earlier_prerequisites() -> Result<()> {
        let mut sources = vec!["DOMAIN,other.test,A".to_owned(); 128];
        sources.extend(
            [
                "IP-CIDR,192.0.2.0/24,A",
                "PROCESS-NAME,Browser,B",
                "DOMAIN-SUFFIX,site.test,C",
                "RULE-SET,missing,REJECT",
            ]
            .map(String::from),
        );
        let (rules, _) = Rules::compile(&sources, false, |_| true)?;
        let sets = RuleSets::default();
        let mut input = Input {
            host: "www.site.test",
            network: Network::Tcp,
            port: 443,
            ip: None,
            resolved: None,
            executable: None,
        };
        let mut scan = rules.scan(input.host);
        assert_eq!(scan.evaluate(&input, &sets), Err(Need::Dns));
        let miss = ["198.51.100.1".parse()?];
        input.resolved = Some(&miss);
        assert_eq!(scan.evaluate(&input, &sets), Err(Need::Process));
        input.executable = Some(Path::new("Another"));
        assert_eq!(scan.evaluate(&input, &sets), Ok(Some(130)));
        input.executable = Some(Path::new("Browser"));
        assert_eq!(
            rules.scan(input.host).evaluate(&input, &sets),
            Ok(Some(129))
        );
        let hit = ["192.0.2.1".parse()?];
        input.resolved = Some(&hit);
        assert_eq!(
            rules.scan(input.host).evaluate(&input, &sets),
            Ok(Some(128))
        );
        Ok(())
    }
}
