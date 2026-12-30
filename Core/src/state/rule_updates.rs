use std::{collections::BTreeMap, sync::Arc, time::Duration};

use anyhow::{Context, Result, ensure};
use futures_util::{StreamExt, stream};
use sha2::{Digest, Sha256};
use tokio::{sync::Mutex, time::Instant};
use url::Url;

use super::{
    State,
    providers::{Sources, StagedCache},
};
use crate::{
    config::{CompiledProfile, MAX_PROFILE},
    egress::Egress,
    ruledata::read_asset,
};

struct Version {
    next: Instant,
    digest: [u8; 32],
}

#[derive(Default)]
pub(super) struct Updates {
    versions: BTreeMap<String, Mutex<Version>>,
    publish: Mutex<()>,
}

fn cache_name(url: &Url) -> String {
    format!("rules-{:x}.bin", Sha256::digest(url.as_str().as_bytes()))
}

async fn fetch(egress: &Egress, url: &Url) -> Result<Vec<u8>> {
    let mut response = egress
        .rules_client()?
        .get(url.clone())
        .send()
        .await
        .map_err(reqwest::Error::without_url)?;
    ensure!(
        response.status() == reqwest::StatusCode::OK,
        "rule download failed"
    );
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(reqwest::Error::without_url)?
    {
        ensure!(
            bytes.len() + chunk.len() <= MAX_PROFILE,
            "rule download is too large"
        );
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

impl Updates {
    pub(super) async fn load(
        profile: &mut CompiledProfile,
        sources: &Sources,
        egress: &Egress,
    ) -> Result<Self> {
        let mut updates = Self::default();
        let mut pending = Vec::new();
        for name in profile.remote_rules().cloned().collect::<Vec<_>>() {
            let source = &profile.profile.rule_providers[&name];
            let url = source.url.as_ref().context("missing rule URL")?;
            let file = cache_name(url);
            let cache = sources.state_dir.join(&file);
            let ready = read_asset(&sources.state_dir, &file, MAX_PROFILE).and_then(|bytes| {
                let set = profile.prepare_download(&sources.profile_dir, &name, &bytes)?;
                let age = cache
                    .metadata()?
                    .modified()?
                    .elapsed()
                    .unwrap_or(Duration::MAX);
                let next = Instant::now() + source.interval().saturating_sub(age);
                Ok((
                    set,
                    Version {
                        next,
                        digest: Sha256::digest(&bytes).into(),
                    },
                ))
            });
            if let Ok((set, version)) = ready {
                profile.install_download(&name, set);
                updates.versions.insert(name, Mutex::new(version));
            } else {
                pending.push((name, url.clone(), cache, source.interval()));
            }
        }
        let mut loads = stream::iter(pending)
            .map(|(name, url, cache, interval)| async move {
                (name, fetch(egress, &url).await, cache, interval)
            })
            .buffer_unordered(4);
        while let Some((name, data, cache, interval)) = loads.next().await {
            let bytes = data.context("cannot load a required rule provider")?;
            let set = profile.prepare_download(&sources.profile_dir, &name, &bytes)?;
            StagedCache::stage(cache, &[&bytes]).await?.publish()?;
            profile.install_download(&name, set);
            updates.versions.insert(
                name,
                Mutex::new(Version {
                    next: Instant::now() + interval,
                    digest: Sha256::digest(bytes).into(),
                }),
            );
        }
        ensure!(profile.loaded(), "required rule source is unavailable");
        Ok(updates)
    }
}

impl State {
    pub(super) fn schedule_rule_updates(self: &Arc<Self>) {
        for name in self.rule_updates.versions.keys() {
            let (state, name) = (Arc::downgrade(self), name.clone());
            tokio::spawn(async move {
                loop {
                    let Some(owner) = state.upgrade() else { break };
                    let deadline = owner.rule_updates.versions[&name].lock().await.next;
                    drop(owner);
                    tokio::time::sleep_until(deadline).await;
                    let Some(owner) = state.upgrade() else { break };
                    if !owner.profile().remote_rules().any(|n| n == &name) {
                        break;
                    }
                    let _ = owner.refresh_rules(&name, true).await;
                }
            });
        }
    }

    pub(crate) async fn refresh_rules(&self, name: &str, scheduled: bool) -> Result<()> {
        let mut version = self
            .rule_updates
            .versions
            .get(name)
            .context("unknown rule source")?
            .lock()
            .await;
        if scheduled && version.next > Instant::now() {
            return Ok(());
        }
        let profile = self.profile();
        ensure!(
            profile.remote_rules().any(|key| key == name),
            "inactive rule source"
        );
        let interval = profile.profile.rule_providers[name].interval();
        drop(profile);
        let result = self.refresh_rule_data(name, &mut version).await;
        version.next = Instant::now() + interval;
        let mut catalog = self.catalog.write().unwrap();
        if result.is_err() {
            catalog.rule_errors.insert(name.to_owned());
        } else {
            catalog.rule_errors.remove(name);
        }
        result
    }

    async fn refresh_rule_data(&self, name: &str, version: &mut Version) -> Result<()> {
        let _guard = self.rule_updates.publish.lock().await;
        let (profile, egress) = {
            let catalog = self.catalog.read().unwrap();
            (catalog.profile.clone(), catalog.egress.clone())
        };
        ensure!(
            profile.remote_rules().any(|n| n == name),
            "inactive rule source"
        );
        let url = profile.profile.rule_providers[name]
            .url
            .as_ref()
            .context("missing rule URL")?;
        let data = fetch(&egress, url).await?;
        let digest: [u8; 32] = Sha256::digest(&data).into();
        let cache =
            StagedCache::stage(self.sources.state_dir.join(cache_name(url)), &[&data]).await?;
        let next = if digest == version.digest {
            None
        } else {
            let (current, root, name) = (
                profile.clone(),
                self.sources.profile_dir.clone(),
                name.to_owned(),
            );
            Some(
                tokio::task::spawn_blocking(move || -> Result<_> {
                    let set = current.prepare_download(&root, &name, &data)?;
                    let mut next = (*current).clone();
                    next.install_download(&name, set);
                    Ok(Arc::new(next))
                })
                .await??,
            )
        };
        let mut catalog = self.catalog.write().unwrap();
        ensure!(
            Arc::ptr_eq(&profile, &catalog.profile) && Arc::ptr_eq(&egress, &catalog.egress),
            "network or configuration changed during rule refresh"
        );
        cache.publish()?;
        if let Some(next) = next {
            catalog.profile = next;
            catalog.rules_revision += 1;
            catalog.clear_service();
            catalog.private_spares = Default::default();
            catalog.invalidate_routes();
        }
        version.digest = digest;
        Ok(())
    }
}
