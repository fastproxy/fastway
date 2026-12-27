use std::{
    io::{Read, Write},
    path::Path,
};

use anyhow::{Context, Result, ensure};
use serde_yaml::{Mapping, Value};

use crate::config::{CompiledProfile, MAX_PROFILE, checked_url};

mod formats;

pub fn edit(path: &Path, interval_minutes: u64, selected: Option<&str>) -> Result<()> {
    ensure!(
        (1..=1440).contains(&interval_minutes),
        "refresh interval must be 1–1440 minutes"
    );
    let mut input = String::new();
    std::io::stdin()
        .lock()
        .take(8193)
        .read_to_string(&mut input)?;
    ensure!(input.len() <= 8192, "subscription address is too long");
    let new_url = (!input.trim().is_empty())
        .then(|| checked_url(input.trim()))
        .transpose()?;
    let mut profile = if path.is_file() {
        ensure!(
            std::fs::metadata(path)?.len() <= MAX_PROFILE as u64,
            "configuration is too large"
        );
        crate::config::parse_yaml::<Mapping>(&std::fs::read(path)?)?
    } else {
        Mapping::from_iter([("x-fastway-optimized".into(), true.into())])
    };

    let providers = mapping_field(&mut profile, "proxy-providers")?;
    let same_origin = new_url.as_ref().and_then(|new_url| {
        providers.iter().find_map(|(name, provider)| {
            let previous = checked_url(provider.get("url")?.as_str()?).ok()?;
            (previous.origin() == new_url.origin()).then(|| name.clone())
        })
    });
    let mut http_providers = providers
        .iter()
        .filter(|(_, provider)| provider.get("type").and_then(Value::as_str) == Some("http"))
        .map(|(name, _)| name.clone());
    let first = http_providers.next();
    let single = first.filter(|_| http_providers.next().is_none());
    let explicit = selected
        .map(|name| {
            let key = Value::String(name.to_owned());
            ensure!(
                providers
                    .get(&key)
                    .and_then(|entry| entry.get("type"))
                    .and_then(Value::as_str)
                    == Some("http"),
                "unknown HTTP subscription"
            );
            Ok::<_, anyhow::Error>(key)
        })
        .transpose()?;
    let target = explicit.or(same_origin).or(single);

    if new_url.is_none() {
        ensure!(target.is_some(), "provide a subscription address");
    }
    let is_new = target.is_none();
    let name = target.unwrap_or_else(|| {
        let mut name = Value::String("网络订阅".into());
        for index in 2.. {
            if !providers.contains_key(&name) {
                return name;
            }
            name = Value::String(format!("网络订阅 {index}"));
        }
        unreachable!()
    });
    let provider = providers
        .entry(name.clone())
        .or_insert_with(|| Value::Mapping(Mapping::new()));
    let provider = provider
        .as_mapping_mut()
        .context("invalid subscription settings")?;
    provider.insert("type".into(), "http".into());
    provider.insert("interval".into(), (interval_minutes * 60).into());
    if let Some(new_url) = new_url {
        let new_url = new_url.as_str();
        if provider.get("url").and_then(Value::as_str) != Some(new_url) {
            provider.remove("path");
            provider.insert("url".into(), new_url.into());
        }
    }

    if is_new {
        let overrides = profile
            .entry("proxy-groups".into())
            .or_insert_with(|| Value::Sequence(Vec::new()));
        let groups = overrides
            .as_sequence_mut()
            .context("invalid proxy groups")?;
        if let Some(auto) = groups
            .iter_mut()
            .find(|value| value.get("name").and_then(Value::as_str) == Some("AUTO"))
        {
            let auto = auto.as_mapping_mut().context("invalid AUTO group")?;
            let use_providers = auto
                .entry("use".into())
                .or_insert_with(|| Value::Sequence(Vec::new()));
            use_providers
                .as_sequence_mut()
                .context("invalid AUTO providers")?
                .push(name);
        } else {
            let auto = Mapping::from_iter([
                ("name".into(), "AUTO".into()),
                ("type".into(), "url-test".into()),
                ("use".into(), Value::Sequence(vec![name])),
            ]);
            groups.insert(0, Value::Mapping(auto));
        }
    }

    let result = serde_yaml::to_string(&profile)?;
    CompiledProfile::parse(result.as_bytes())?;
    std::io::stdout().lock().write_all(result.as_bytes())?;
    Ok(())
}

fn mapping_field<'a>(source: &'a mut Mapping, name: &str) -> Result<&'a mut Mapping> {
    source
        .entry(name.into())
        .or_insert_with(|| Value::Mapping(Mapping::new()))
        .as_mapping_mut()
        .context("invalid provider settings")
}

pub fn settings(path: &Path) -> Result<()> {
    use serde::Serialize;

    #[derive(Serialize)]
    #[serde(rename_all = "camelCase")]
    struct Settings<'a> {
        name: &'a str,
        address: &'a str,
        refresh_minutes: u64,
    }
    let output = std::io::stdout().lock();
    if !path.is_file() {
        serde_json::to_writer(output, &[] as &[Settings<'_>])?;
        return Ok(());
    }
    ensure!(
        std::fs::metadata(path)?.len() <= MAX_PROFILE as u64,
        "configuration is too large"
    );
    let profile: crate::config::Profile = crate::config::parse_yaml(&std::fs::read(path)?)?;
    let items: Vec<_> = profile
        .proxy_providers
        .iter()
        .filter_map(|(name, provider)| {
            let address = provider.url.as_ref()?;
            (provider.kind == "http").then(|| Settings {
                name,
                address: address.as_str(),
                refresh_minutes: provider.interval().as_secs() / 60,
            })
        })
        .collect();
    serde_json::to_writer(output, &items)?;
    Ok(())
}
