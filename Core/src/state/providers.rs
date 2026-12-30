use super::{
    State,
    catalog::{Catalog, Entry, InvalidPin},
};
use crate::{
    config::{CompiledProfile, MAX_PROFILE, NodeList, Provider},
    egress::Egress,
};
use anyhow::{Context, Result, ensure};
use futures_util::{StreamExt, stream};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    io::Write,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, SystemTime},
};
use tokio::time::Instant as Deadline;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    sync::Mutex,
};

#[derive(Clone, Copy, Default, Deserialize, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct Usage {
    upload: u64,
    download: u64,
    total: u64,
    pub(super) expire: u64,
}

pub(super) struct ProviderData {
    pub skipped: usize,
    pub entries: Vec<Arc<Entry>>,
    pub updated_at: SystemTime,
    pub usage: Option<Usage>,
}

pub(super) struct Sources {
    pub(super) profile_dir: PathBuf,
    pub(super) state_dir: PathBuf,
    // Manual updates and timers serialize per provider. A slow subscription
    // cannot hold the catalog lock or delay refreshes from another source.
    refreshes: HashMap<String, Mutex<Deadline>>,
}

impl Sources {
    pub fn new(profile_dir: PathBuf, state_dir: PathBuf, profile: &CompiledProfile) -> Self {
        let refreshes = profile
            .profile
            .proxy_providers
            .keys()
            .map(|name| (name.clone(), Mutex::new(Deadline::now())))
            .collect();
        Self {
            profile_dir,
            state_dir,
            refreshes,
        }
    }

    pub async fn load(
        &self,
        profile: &CompiledProfile,
        egress: &Egress,
    ) -> (BTreeMap<String, Arc<ProviderData>>, Vec<StagedCache>) {
        let mut providers = BTreeMap::new();
        let mut pending = Vec::new();
        let mut loads = stream::iter(profile.profile.proxy_providers.iter())
            .map(|(name, source)| async move {
                let result = self.initial(name, source, egress).await;
                let remaining = match &result {
                    Ok((data, _)) if source.kind == "http" => source
                        .interval()
                        .saturating_sub(data.updated_at.elapsed().unwrap_or_default()),
                    Ok(_) => source.interval(),
                    Err(_) => Duration::from_secs(15).min(source.interval()),
                };
                *self.refreshes[name].lock().await = Deadline::now() + remaining;
                (name.clone(), result)
            })
            .buffer_unordered(4);
        while let Some((name, result)) = loads.next().await {
            match result {
                Ok((data, staged)) => {
                    providers.insert(name, Arc::new(data));
                    pending.extend(staged);
                }
                Err(_) => eprintln!(
                    "A subscription could not be loaded. Check its URL or cached configuration."
                ),
            }
        }
        (providers, pending)
    }

    async fn initial(
        &self,
        name: &str,
        source: &Provider,
        egress: &Egress,
    ) -> Result<(ProviderData, Option<StagedCache>)> {
        if source.kind == "http"
            && let Ok(data) = self.load_local(name, source).await
        {
            return Ok((data, None));
        }
        self.load_fresh(name, source, egress).await
    }

    async fn load_local(&self, name: &str, source: &Provider) -> Result<ProviderData> {
        if source.kind == "http"
            && let Ok(data) = read_nodes(name, source, &self.cache_path(source)?, true).await
        {
            return Ok(data);
        }
        let path = source
            .source_path(&self.profile_dir)
            .context("missing provider file")?;
        read_nodes(name, source, &path, false).await
    }

    fn cache_path(&self, provider: &Provider) -> Result<PathBuf> {
        let url = provider
            .url
            .as_ref()
            .context("provider URL is unavailable")?;
        Ok(self.state_dir.join(format!(
            "{:x}.yaml",
            Sha256::digest(url.as_str().as_bytes())
        )))
    }

    async fn load_fresh(
        &self,
        name: &str,
        provider: &Provider,
        egress: &Egress,
    ) -> Result<(ProviderData, Option<StagedCache>)> {
        if provider.kind == "file" {
            return Ok((self.load_local(name, provider).await?, None));
        }
        let url = provider
            .url
            .clone()
            .context("provider URL is unavailable")?;
        let mut response = egress
            .client
            .get(url)
            .send()
            .await
            .map_err(reqwest::Error::without_url)?;
        let status = response.status();
        ensure!(
            status.is_success() && status != reqwest::StatusCode::PARTIAL_CONTENT,
            "subscription returned HTTP {status}"
        );
        let usage = response
            .headers()
            .get("subscription-userinfo")
            .and_then(|value| value.to_str().ok())
            .map(parse_usage);
        let mut bytes = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(reqwest::Error::without_url)?
        {
            ensure!(
                bytes.len() + chunk.len() <= MAX_PROFILE,
                "subscription is too large"
            );
            bytes.extend_from_slice(&chunk);
        }

        let data = compile_nodes(
            name,
            &bytes,
            usage,
            SystemTime::now(),
            provider.allows_udp(),
        )?;
        let cache = StagedCache::write(self.cache_path(provider)?, &bytes, usage).await?;
        Ok((data, Some(cache)))
    }
}

pub async fn subscription_catalog(
    mut profile: CompiledProfile,
    profile_dir: PathBuf,
    state_dir: PathBuf,
    selected: Option<&str>,
) -> Result<()> {
    let sources = Sources::new(profile_dir, state_dir, &profile);
    let egress = Arc::new(crate::egress::configure(None)?);
    let mut providers = BTreeMap::new();
    let staged = if let Some(name) = selected {
        let source = profile
            .profile
            .proxy_providers
            .get(name)
            .context("unknown provider")?;
        let (data, staged) = sources.load_fresh(name, source, &egress).await?;
        providers.insert(name.to_owned(), Arc::new(data));
        staged
    } else {
        None
    };
    for (name, source) in &profile.profile.proxy_providers {
        if providers.contains_key(name) {
            continue;
        }
        let data = if let Some(cache) = &staged
            && source.kind == "http"
            && sources.cache_path(source)? == cache.path
        {
            read_nodes(name, source, &cache.temp, true).await?
        } else if let Ok(data) = sources.load_local(name, source).await {
            data
        } else {
            continue;
        };
        providers.insert(name.clone(), Arc::new(data));
    }
    let configured = &profile.profile.proxy_providers;
    if providers.len() < configured.len()
        && configured
            .iter()
            .all(|(name, source)| source.kind == "http" || providers.contains_key(name))
    {
        let previous = match selected {
            Some(name) if staged.is_some() => {
                sources.load_local(name, &configured[name]).await.ok()
            }
            _ => None,
        };
        defer_uncached_group_checks(&mut profile, &providers, previous.as_ref());
    }
    let catalog = Catalog::build(Arc::new(profile), providers, egress, None)?;
    let mut output = std::io::stdout().lock();
    serde_json::to_writer(&mut output, &catalog.subscription_catalog())?;
    output.flush()?;
    if let Some(cache) = staged {
        cache.publish()?;
    }
    Ok(())
}

fn defer_uncached_group_checks(
    profile: &mut CompiledProfile,
    providers: &BTreeMap<String, Arc<ProviderData>>,
    previous: Option<&ProviderData>,
) {
    let nodes: HashSet<&str> = providers
        .values()
        .map(Arc::as_ref)
        .chain(previous)
        .flat_map(|data| &data.entries)
        .map(|node| node.key.name.as_ref())
        .chain(
            profile
                .profile
                .proxies
                .iter()
                .map(|node| node.name.as_str()),
        )
        .collect();
    let groups: HashSet<_> = profile
        .groups
        .iter()
        .map(|g| g.config.name.clone())
        .collect();
    let resolved = |name: &String| {
        crate::config::builtin(name) || groups.contains(name) || nodes.contains(name.as_str())
    };
    profile.rule_targets.retain(resolved);
    let mut pending_groups = HashSet::new();
    for &idx in &profile.group_order {
        let group = &mut profile.groups[idx];
        let config = &mut group.config;
        let has_members = !config.providers.is_empty()
            || !config.proxies.is_empty()
            || config.empty_fallback.is_some();
        config.proxies.retain(resolved);
        config
            .empty_fallback
            .take_if(|name| !resolved(name) || pending_groups.contains(name));
        if config.empty_fallback.is_none()
            && has_members
            && config
                .providers
                .iter()
                .all(|name| !providers.contains_key(name))
            && group
                .config
                .proxies
                .iter()
                .all(|name| pending_groups.contains(name) && group.includes(name))
        {
            pending_groups.insert(group.config.name.clone());
            profile.rule_targets.remove(&group.config.name);
        }
    }
}

impl State {
    /// Import validation is offline. Resolve file-backed members relative to
    /// the original profile, leaving HTTP-only names for the first live load.
    pub async fn check(mut profile: CompiledProfile, directory: &Path) -> Result<()> {
        profile.bind_rules(directory, None)?;
        let mut providers = BTreeMap::new();
        let mut needs_http = false;
        for (name, source) in &profile.profile.proxy_providers {
            if source.kind == "http" {
                needs_http = true;
            } else {
                let path = source
                    .source_path(directory)
                    .context("missing provider path")?;
                providers.insert(
                    name.clone(),
                    Arc::new(read_nodes(name, source, &path, false).await?),
                );
            }
        }
        if needs_http {
            Catalog::inline_entries(&profile)?;
        } else {
            Catalog::build(
                Arc::new(profile),
                providers,
                Arc::new(crate::egress::configure(None)?),
                None,
            )?;
        }
        Ok(())
    }

    pub(super) fn schedule_refreshes(self: &Arc<Self>) {
        for name in self.sources.refreshes.keys() {
            let (state, name) = (Arc::downgrade(self), name.clone());
            tokio::spawn(async move {
                loop {
                    let Some(current) = state.upgrade() else {
                        break;
                    };
                    let deadline = *current.sources.refreshes[&name].lock().await;
                    drop(current);
                    tokio::time::sleep_until(deadline).await;
                    let Some(current) = state.upgrade() else {
                        break;
                    };
                    if current.refresh(&name, true).await.is_err() {
                        eprintln!("Subscription refresh failed. Keeping the previous routes.");
                    }
                }
            });
        }
    }

    pub async fn refresh_provider(&self, name: &str) -> Result<()> {
        self.refresh(name, false).await
    }

    async fn refresh(&self, name: &str, scheduled: bool) -> Result<()> {
        let mut next = self
            .sources
            .refreshes
            .get(name)
            .context("unknown provider")?
            .lock()
            .await;
        if scheduled && *next > Deadline::now() {
            return Ok(());
        }
        let (source, egress) = {
            let catalog = self.catalog.read().unwrap();
            (
                catalog.profile.profile.proxy_providers[name].clone(),
                catalog.egress.clone(),
            )
        };
        let result = self
            .sources
            .load_fresh(name, &source, &egress)
            .await
            .and_then(|(data, staged)| self.publish_provider(name, data, staged));
        *next = Deadline::now() + source.interval();
        if let Err(error) = &result {
            let mut catalog = self.catalog.write().unwrap();
            catalog.provider_errors.insert(
                name.to_owned(),
                if error.is::<InvalidPin>() {
                    "订阅更新会使固定线路失效，已保留原订阅。请重新选择节点或取消固定后刷新。"
                } else {
                    "订阅刷新失败，已保留原节点。请检查订阅和网络。"
                },
            );
        }
        result
    }

    fn publish_provider(
        &self,
        name: &str,
        data: ProviderData,
        staged: Option<StagedCache>,
    ) -> Result<()> {
        let mut catalog = self.catalog.write().unwrap();
        let mut providers = catalog.providers.clone();
        providers.insert(name.to_owned(), Arc::new(data));
        // Validate against the latest rules and pins after all network and
        // file I/O. An invalid refresh must not poison the next cold start.
        let mut next = Catalog::build(
            catalog.profile.clone(),
            providers,
            catalog.egress.clone(),
            Some(&catalog),
        )?;
        next.provider_errors.remove(name);
        if let Some(cache) = staged {
            cache.publish()?;
        }
        *catalog = next;
        self.probes.catalog_changed(&catalog);
        Ok(())
    }
}

async fn read_nodes(
    name: &str,
    source: &Provider,
    path: &Path,
    cached: bool,
) -> Result<ProviderData> {
    let file = tokio::fs::File::open(path).await?;
    let meta = file.metadata().await?;
    ensure!(
        meta.is_file() && meta.len() <= (MAX_PROFILE + 256) as u64,
        "invalid provider file"
    );
    let mut bytes = Vec::new();
    file.take((MAX_PROFILE + 257) as u64)
        .read_to_end(&mut bytes)
        .await?;
    let mut data = bytes.as_slice();
    let usage = if cached && let Some(prefix) = data.strip_prefix(USAGE_HEADER) {
        let end = prefix
            .iter()
            .position(|&v| v == b'\n')
            .context("incomplete cache")?;
        data = &prefix[end + 1..];
        serde_json::from_slice(&prefix[..end])?
    } else if cached {
        // Read the previous two-file cache format until the first refresh.
        tokio::fs::read(path.with_extension("usage"))
            .await
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
    } else {
        None
    };
    compile_nodes(name, data, usage, meta.modified()?, source.allows_udp())
}

fn compile_nodes(
    name: &str,
    data: &[u8],
    usage: Option<Usage>,
    updated_at: SystemTime,
    allow_udp: bool,
) -> Result<ProviderData> {
    let mut list = NodeList::parse(data)?;
    let provider: Arc<str> = name.into();
    let mut names = HashSet::new();
    let mut entries = Vec::with_capacity(list.proxies.len());
    for node in &mut list.proxies {
        crate::config::validate_name(&node.name)?;
        ensure!(names.insert(&node.name), "duplicate node in subscription");
        if !allow_udp {
            node.udp = Some(false);
        }
        entries.push(Entry::new(node, Some(provider.clone())));
    }
    ensure!(
        entries.iter().any(|node| node.connector.is_some()),
        "subscription contains no compatible nodes"
    );
    Ok(ProviderData {
        skipped: list.skipped,
        entries,
        usage,
        updated_at,
    })
}

pub(super) const USAGE_HEADER: &[u8] = b"# Fastway-Usage: ";

pub(super) struct StagedCache {
    path: PathBuf,
    temp: PathBuf,
}

impl StagedCache {
    async fn write(path: PathBuf, bytes: &[u8], usage: Option<Usage>) -> Result<Self> {
        let header = serde_json::to_vec(&usage)?;
        Self::stage(path, &[USAGE_HEADER, &header, b"\n", bytes]).await
    }

    pub(super) async fn stage(path: PathBuf, parts: &[&[u8]]) -> Result<Self> {
        let temp = path.with_extension(format!("{}.temp", uuid::Uuid::new_v4()));
        let mut file = tokio::fs::OpenOptions::new()
            .mode(0o600)
            .write(true)
            .create_new(true)
            .open(&temp)
            .await
            .context("could not create subscription cache")?;
        let staged = Self { path, temp };
        for part in parts {
            file.write_all(part).await?;
        }
        file.flush().await?;
        Ok(staged)
    }

    pub fn publish(self) -> Result<()> {
        std::fs::rename(&self.temp, &self.path).context("could not publish subscription cache")?;
        let _ = std::fs::remove_file(self.path.with_extension("usage"));
        Ok(())
    }
}

impl Drop for StagedCache {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.temp);
    }
}

fn parse_usage(text: &str) -> Usage {
    let mut usage = Usage::default();
    for (key, value) in text
        .split(';')
        .filter_map(|pair| pair.trim().split_once('='))
    {
        let Ok(value) = value.trim().parse() else {
            continue;
        };
        match key.trim() {
            "upload" => usage.upload = value,
            "download" => usage.download = value,
            "total" => usage.total = value,
            "expire" => usage.expire = value,
            _ => {}
        }
    }
    usage
}

#[cfg(test)]
mod mtls_tests {
    use super::*;

    #[tokio::test]
    async fn invalid_local_identity_fails_check_even_with_other_nodes_or_http_providers()
    -> Result<()> {
        for providers in [
            "",
            "proxy-providers: {remote: {type: http, url: 'https://example.com'}}",
        ] {
            let yaml = format!(
                "proxies:
  - {{name: Personal, type: fastway-mtls, server: invalid.example, port: 443}}
  - {{name: Other, type: http, server: 127.0.0.1, port: 1234}}
{providers}"
            );
            let profile = CompiledProfile::parse(yaml.as_bytes())?;
            let error = State::check(profile, Path::new(".")).await.unwrap_err();
            assert!(!format!("{error:#}").contains("invalid.example"));
        }
        Ok(())
    }

    #[test]
    fn provider_cannot_use_local_identity() -> Result<()> {
        let yaml = b"proxies:
  - {name: Personal, type: fastway-mtls, server: 127.0.0.1, port: 443}
  - {name: Private, type: fastway-mtls, network: hysteria2, server: 127.0.0.1, port: 443}
  - {name: Other, type: http, server: 127.0.0.1, port: 1234}";
        let provider = compile_nodes("remote", yaml, None, SystemTime::now(), true)?;
        assert!(provider.entries[0].connector.is_none());
        assert!(provider.entries[1].connector.is_none());
        assert!(provider.entries[2].connector.is_some());
        Ok(())
    }
}
