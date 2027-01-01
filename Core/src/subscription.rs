use std::{
    io::{Read, Write},
    path::Path,
};

use anyhow::{Context, Result, ensure};
use serde_yaml::{Mapping, Value};
use url::Url;

use crate::config::{CompiledProfile, MAX_PROFILE, Profile, checked_url, parse_yaml};

mod formats;

pub(crate) const NEW_PROFILE: &str = "x-fastway-optimized: true";

pub enum Edit {
    Set(u64),
    Add(u64),
    Remove(String),
    AutoPolicy(String),
}

pub fn edit(path: &Path, edit: Edit, selected: Option<&str>) -> Result<()> {
    ensure!(
        selected.is_none() || matches!(edit, Edit::Set(_)),
        "--provider is only valid for editing one subscription"
    );
    let fresh = !path.try_exists()?;
    let data = if fresh {
        NEW_PROFILE.as_bytes().to_vec()
    } else {
        let metadata = std::fs::metadata(path)?;
        ensure!(metadata.is_file(), "expected a regular configuration file");
        ensure!(
            metadata.len() <= MAX_PROFILE as u64,
            "configuration is too large"
        );
        std::fs::read(path)?
    };
    let profile: Profile = parse_yaml(&data)?;
    let result = edited(
        &data,
        &profile,
        fresh,
        edit,
        selected,
        std::io::stdin().lock(),
    )?;
    CompiledProfile::parse(result.as_bytes())?;
    std::io::stdout().lock().write_all(result.as_bytes())?;
    Ok(())
}

pub(crate) fn edited(
    data: &[u8],
    profile: &Profile,
    fresh: bool,
    edit: Edit,
    selected: Option<&str>,
    input: impl Read,
) -> Result<String> {
    let mut document: Mapping = parse_yaml(data)?;
    match edit {
        Edit::AutoPolicy(policy) => {
            ensure!(
                matches!(policy.as_str(), "adaptive" | "url-test")
                    && auto_policy(profile).is_some(),
                "cannot switch this policy. Import a revised YAML profile"
            );
            ensure_auto_group(&mut document, profile);
            group_mapping(&mut document, "AUTO")?.insert("type".into(), policy.into());
        }
        Edit::Remove(name) => {
            ensure!(
                can_remove(profile) && profile.proxy_providers.contains_key(&name),
                "cannot remove this source safely. Import a revised YAML profile"
            );
            mapping_field(&mut document, "proxy-providers")?.remove(&name);
            if !profile.proxy_groups.is_empty() {
                group_members(&mut document, "AUTO")?
                    .retain(|member| member.as_str() != Some(&name));
            }
        }
        Edit::Set(minutes) | Edit::Add(minutes) => {
            ensure!(
                (1..=1440).contains(&minutes),
                "refresh interval must be 1–1440 minutes"
            );
            let mut address_text = String::new();
            input.take(8193).read_to_string(&mut address_text)?;
            ensure!(
                address_text.len() <= 8192,
                "subscription address is too long"
            );
            let input = address_text.trim();
            let address = (!input.is_empty())
                .then(|| checked_url(input))
                .transpose()?;
            let target = match edit {
                Edit::Add(_) => None,
                _ => edit_target(profile, selected, address.as_ref())?,
            };
            let name = if let Some(name) = target {
                name.to_owned()
            } else {
                ensure!(address.is_some(), "provide a subscription address");
                append_source(&mut document, profile, fresh)?
            };
            let providers = mapping_field(&mut document, "proxy-providers")?;
            let provider = mapping_field(providers, &name)?;
            provider.insert("type".into(), "http".into());
            provider.insert("interval".into(), (minutes * 60).into());
            if let Some(url) = address {
                ensure!(
                    !profile
                        .proxy_providers
                        .iter()
                        .any(|(other, source)| other != &name
                            && source.kind == "http"
                            && source.url.as_ref() == Some(&url)),
                    "subscription address already exists"
                );
                if provider.get("url").and_then(Value::as_str) != Some(url.as_str()) {
                    provider.remove("path");
                    provider.insert("url".into(), url.as_str().into());
                }
            }
        }
    }
    Ok(serde_yaml::to_string(&document)?)
}

fn edit_target<'a>(
    profile: &'a Profile,
    selected: Option<&'a str>,
    address: Option<&Url>,
) -> Result<Option<&'a str>> {
    let mut sources = profile
        .proxy_providers
        .iter()
        .filter(|(_, source)| source.kind == "http");
    if let Some(name) = selected {
        ensure!(
            sources.any(|(key, _)| key == name),
            "unknown HTTP subscription"
        );
        return Ok(Some(name));
    }
    if let Some(url) = address {
        let mut matching = sources.clone().filter(|(_, source)| {
            source
                .url
                .as_ref()
                .is_some_and(|previous| previous.origin() == url.origin())
        });
        if let Some((name, _)) = matching.next() {
            ensure!(
                matching.next().is_none(),
                "multiple subscriptions use this origin. Specify --provider"
            );
            return Ok(Some(name));
        }
    }
    let first = sources.next();
    Ok(first
        .filter(|_| sources.next().is_none())
        .map(|(name, _)| name.as_str()))
}

fn append_source(document: &mut Mapping, profile: &Profile, fresh: bool) -> Result<String> {
    let group = if fresh {
        "AUTO"
    } else {
        add_group(profile).context("no unique subscription group. Import a revised YAML profile")?
    };
    let name = next_name(profile);
    ensure_auto_group(document, profile);
    group_members(document, group)?.push(name.clone().into());
    Ok(name)
}

fn ensure_auto_group(document: &mut Mapping, profile: &Profile) {
    if profile.proxy_groups.is_empty() {
        let members = profile
            .proxy_providers
            .keys()
            .cloned()
            .map(Value::String)
            .collect();
        let auto = Mapping::from_iter([
            ("name".into(), "AUTO".into()),
            ("type".into(), "url-test".into()),
            ("use".into(), Value::Sequence(members)),
        ]);
        document.insert(
            "proxy-groups".into(),
            Value::Sequence(vec![Value::Mapping(auto)]),
        );
    }
}

fn next_name(profile: &Profile) -> String {
    let mut name = "网络订阅".to_owned();
    for index in 2.. {
        if !profile.proxy_providers.contains_key(&name) {
            return name;
        }
        name = format!("网络订阅 {index}");
    }
    unreachable!()
}

fn add_group(profile: &Profile) -> Option<&str> {
    let http = |name: &String| {
        profile
            .proxy_providers
            .get(name)
            .is_some_and(|source| source.kind == "http")
    };
    if profile.proxy_groups.is_empty() {
        return (profile.proxies.is_empty() && profile.proxy_providers.keys().any(http))
            .then_some("AUTO");
    }
    let mut candidates = profile.proxy_groups.iter().filter(|group| {
        (group.name == "AUTO" || group.kind == "adaptive")
            && group.proxies.is_empty()
            && group.providers.iter().any(http)
    });
    let first = candidates.next()?;
    candidates.next().is_none().then_some(&first.name)
}

fn can_remove(profile: &Profile) -> bool {
    profile.proxy_providers.len() > 1 && simple_auto(profile)
}

pub(crate) fn auto_policy(profile: &Profile) -> Option<&str> {
    if !simple_auto(profile) {
        return None;
    }
    let kind = profile
        .proxy_groups
        .first()
        .map_or("url-test", |g| g.kind.as_str());
    matches!(kind, "url-test" | "adaptive").then_some(kind)
}

pub(crate) fn simple_auto(profile: &Profile) -> bool {
    profile.proxies.is_empty()
        && !profile.proxy_providers.is_empty()
        && profile
            .proxy_providers
            .values()
            .all(|source| source.kind == "http")
        && (profile.rules.is_empty() || profile.rules == ["MATCH,AUTO"])
        && match profile.proxy_groups.as_slice() {
            [] => true,
            [auto] => {
                auto.name == "AUTO"
                    && auto.proxies.is_empty()
                    && auto
                        .providers
                        .iter()
                        .collect::<std::collections::BTreeSet<_>>()
                        .into_iter()
                        .eq(profile.proxy_providers.keys())
                    && auto.filter.is_none()
                    && auto.exclude_filter.is_none()
                    && matches!(auto.empty_fallback.as_deref(), None | Some("REJECT"))
            }
            _ => false,
        }
}

fn group_mapping<'a>(document: &'a mut Mapping, name: &str) -> Result<&'a mut Mapping> {
    document
        .get_mut("proxy-groups")
        .and_then(Value::as_sequence_mut)
        .and_then(|groups| {
            groups
                .iter_mut()
                .find(|group| group.get("name").and_then(Value::as_str) == Some(name))
        })
        .and_then(Value::as_mapping_mut)
        .context("invalid subscription group")
}

fn group_members<'a>(document: &'a mut Mapping, name: &str) -> Result<&'a mut Vec<Value>> {
    group_mapping(document, name)?
        .get_mut("use")
        .and_then(Value::as_sequence_mut)
        .context("invalid group providers")
}

fn mapping_field<'a>(source: &'a mut Mapping, name: &str) -> Result<&'a mut Mapping> {
    source
        .entry(name.into())
        .or_insert_with(|| Value::Mapping(Mapping::new()))
        .as_mapping_mut()
        .context("invalid provider settings")
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Settings<'a> {
    pub name: &'a str,
    pub address: &'a Url,
    pub refresh_minutes: u64,
    pub add_group: Option<&'a str>,
    pub can_remove: bool,
    pub auto_policy: Option<&'a str>,
}

pub(crate) fn subscriptions(profile: &Profile) -> Vec<Settings<'_>> {
    let add_group = add_group(profile);
    let can_remove = can_remove(profile);
    let auto_policy = auto_policy(profile);
    profile
        .proxy_providers
        .iter()
        .filter_map(|(name, provider)| {
            let address = provider.url.as_ref()?;
            (provider.kind == "http").then(|| Settings {
                name,
                address,
                refresh_minutes: provider.interval().as_secs() / 60,
                add_group,
                can_remove,
                auto_policy,
            })
        })
        .collect()
}

pub fn settings(path: &Path) -> Result<()> {
    let output = std::io::stdout().lock();
    if !path.is_file() {
        serde_json::to_writer(output, &[] as &[Settings<'_>])?;
        return Ok(());
    }
    ensure!(
        std::fs::metadata(path)?.len() <= MAX_PROFILE as u64,
        "configuration is too large"
    );
    let profile: Profile = parse_yaml(&std::fs::read(path)?)?;
    serde_json::to_writer(output, &subscriptions(&profile))?;
    Ok(())
}
