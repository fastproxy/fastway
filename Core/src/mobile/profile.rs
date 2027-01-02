use super::Reply;
use crate::{
    config::{
        CompiledProfile, MAX_PROFILE, Profile, checked_url, open_regular_profile, read_bounded,
    },
    egress::mobile_source,
    import,
    state::{SavedSelection, StagedCache, State, mobile_catalog},
    subscription::{self, Edit},
};
use anyhow::{Result, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
};

pub(super) const READ_FAILED: &str = "无法读取配置，请重新导入。";
pub(super) const REFRESH_FAILED: &str =
    "无法更新订阅。请检查网络和订阅地址，或取消已失效的固定线路后重试。";
const WRITE_FAILED: &str = "保存配置失败，请检查可用空间。";
const CHOICE_FAILED: &str = "无法选择或记住该节点，请检查线路是否可用。";
const EDIT_FAILED: &str = "无法修改此订阅，请核对地址、间隔和策略组。";
const HTTPS_REQUIRED: &str = "订阅和测速地址必须使用 HTTPS，仅本机回环地址允许 HTTP。";

type Pins = BTreeMap<String, SavedSelection>;
const MAX_PINS_BYTES: usize = 64 * 1024;
// A JSON escape can expand a single byte to six. Include the field names.
const MAX_DOCUMENT: usize = MAX_PROFILE * 6 + MAX_PINS_BYTES + 64;

const DOMESTIC_RULES: &[&str] = &[
    "DOMAIN-SUFFIX,wechat.com,DIRECT",
    "DOMAIN-SUFFIX,servicewechat.com,DIRECT",
    "DOMAIN-SUFFIX,weixinbridge.com,DIRECT",
    "DOMAIN-SUFFIX,weixinsxy.com,DIRECT",
    "GEOIP,CN,DIRECT,no-resolve",
];

#[derive(Deserialize)]
pub(super) struct Document {
    yaml: String,
    pub(super) pins: Pins,
}

fn path(root: &Path) -> PathBuf {
    root.join("state/profile.json")
}

pub(super) fn cache(root: &Path) -> Result<PathBuf> {
    let dir = root.join("state/cache");
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&dir)?;
    Ok(dir)
}

pub(super) fn delete(root: &Path) -> Result<(), String> {
    match fs::remove_dir_all(root.join("state")) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(_) => Err("无法清除配置和缓存。".into()),
    }
}

fn uses_domestic_direct(raw: &Profile) -> bool {
    raw.x_fastway_optimized
        && raw.rules.is_empty()
        && raw.rule_providers.is_empty()
        && raw.x_fastway_geoip.is_none()
        && raw.x_fastway_geosite.is_none()
        && subscription::auto_policy(raw).is_some()
        && raw.proxy_groups.first().is_none_or(|auto| {
            auto.empty_fallback.is_none()
                && auto.url.is_none()
                && auto.interval.is_none()
                && auto.expected_status.is_none()
                && auto.tolerance.is_none()
                && !auto.disable_udp
        })
}

fn parse(data: &[u8]) -> Result<Profile, String> {
    Profile::parse(data).map_err(|e| import::explain(&e))
}

fn compile(raw: Profile) -> Result<CompiledProfile, String> {
    let rules = if uses_domestic_direct(&raw) {
        DOMESTIC_RULES
    } else {
        &[]
    };
    let profile = CompiledProfile::compile(raw, rules).map_err(|e| import::explain(&e))?;
    let local = &profile.profile;
    if local.x_fastway_standby.is_some()
        || local.proxies.iter().any(|node| node.uses_local_identity())
    {
        return Err("请在私人网关中单独配对，导入配置不能使用本机身份。".into());
    }
    for source in local.proxy_providers.values() {
        if source.kind != "http" {
            return Err("Android 不支持引用外部节点文件，请将节点写入配置。".into());
        }
        if !source.url.as_ref().is_some_and(mobile_source) {
            return Err(HTTPS_REQUIRED.into());
        }
    }
    for group in &profile.groups {
        if let Some(url) = &group.config.url
            && !checked_url(url).is_ok_and(|u| mobile_source(&u))
        {
            return Err(HTTPS_REQUIRED.into());
        }
    }
    Ok(profile)
}

impl Document {
    pub(super) fn load(root: &Path) -> Result<Option<Self>> {
        let path = path(root);
        if !path.try_exists()? {
            return Ok(None);
        }
        let (file, len) = open_regular_profile(&path)?;
        ensure!(len <= MAX_DOCUMENT as u64, "invalid profile");
        let document: Self = if len <= MAX_PROFILE as u64 {
            serde_json::from_slice(&read_bounded(file, len)?)?
        } else {
            use std::io::{BufReader, Read};
            let mut reader = BufReader::new(file).take((MAX_DOCUMENT + 1) as u64);
            let document = serde_json::from_reader(&mut reader)?;
            ensure!(reader.limit() > 0, "invalid profile");
            document
        };
        ensure!(
            document.yaml.len() <= MAX_PROFILE && document.pins.len() <= 64,
            "invalid profile"
        );
        Ok(Some(document))
    }

    pub(super) fn prepare(&self) -> Result<(CompiledProfile, Value), String> {
        let raw = parse(self.yaml.as_bytes())?;
        let explicit_subscriptions = Self::subscriptions(&raw);
        Ok((compile(raw)?, explicit_subscriptions))
    }

    async fn stage(&self, root: &Path, pins: &Pins) -> Result<StagedCache> {
        cache(root)?;
        #[derive(serde::Serialize)]
        struct Stored<'a> {
            yaml: &'a str,
            pins: &'a Pins,
        }
        ensure!(
            serde_json::to_vec(pins)?.len() <= MAX_PINS_BYTES,
            "too many saved choices"
        );
        let bytes = serde_json::to_vec(&Stored {
            yaml: &self.yaml,
            pins,
        })?;
        StagedCache::stage(path(root), &[&bytes]).await
    }

    pub(super) fn remembered(&self) -> Value {
        json!(self.pins.keys().collect::<Vec<_>>())
    }

    fn subscriptions(raw: &Profile) -> Value {
        let last = raw.proxy_providers.len() == 1 && subscription::simple_auto(raw);
        let domestic_direct = uses_domestic_direct(raw).then_some(true);
        subscription::subscriptions(raw)
            .into_iter()
            .map(|s| {
                json!({
                    "name": s.name,
                    "host": s.address.host_str(),
                    "refreshMinutes": s.refresh_minutes,
                    "canRemove": last || s.can_remove,
                    "addGroup": s.add_group,
                    "autoPolicy": s.auto_policy,
                    "domesticDirect": domestic_direct,
                })
            })
            .collect()
    }

    pub(super) async fn select(
        &mut self,
        root: &Path,
        state: &State,
        group: String,
        name: Option<String>,
        node_id: Option<u64>,
        remember: bool,
    ) -> Result<(), String> {
        if !remember && !self.pins.contains_key(&group) {
            return state
                .publish_selection(&group, name.as_deref(), node_id, None, None)
                .map_err(|_| CHOICE_FAILED.into());
        }
        let mut next = self.pins.clone();
        if remember {
            let choice = state
                .saved_selection(&group, name.as_deref().ok_or(CHOICE_FAILED)?)
                .map_err(|_| CHOICE_FAILED)?;
            next.insert(group.clone(), choice);
            if next.len() > 64 {
                return Err("最多可记住 64 个策略组。".into());
            }
        } else {
            next.remove(&group);
        }
        let staged = self.stage(root, &next).await.map_err(|_| WRITE_FAILED)?;
        state
            .publish_selection(
                &group,
                name.as_deref(),
                node_id,
                next.get(&group),
                Some(staged),
            )
            .map_err(|_| CHOICE_FAILED)?;
        self.pins = next;
        Ok(())
    }

    pub(super) async fn clear_pins(&mut self, root: &Path) -> Result<(), String> {
        if !self.pins.is_empty() {
            self.stage(root, &Pins::new())
                .await
                .and_then(StagedCache::publish)
                .map_err(|_| WRITE_FAILED)?;
            self.pins.clear();
        }
        Ok(())
    }
}

/// For a one-time, locally authenticated display. Ordinary status and control
/// replies never carry the subscription path or query.
pub fn subscription_address(root: &Path, name: &str) -> Result<String> {
    let document = Document::load(root)?.ok_or_else(|| anyhow::anyhow!("missing configuration"))?;
    let raw = Profile::parse(document.yaml.as_bytes())?;
    subscription::subscriptions(&raw)
        .into_iter()
        .find(|source| source.name == name && mobile_source(source.address))
        .map(|source| source.address.as_str().to_owned())
        .ok_or_else(|| anyhow::anyhow!("unknown provider"))
}

pub(super) async fn inspect(root: &Path, data: &[u8], save: bool) -> Reply {
    let profile = parse(data).and_then(compile)?;
    let providers = profile.profile.proxy_providers.len();
    let raw = import::document(data).map_err(|e| import::explain(&e))?;
    let mut report = import::Report::default();
    import::describe(&mut report, &profile, &raw, import::Source::Android);
    State::check(profile, &root.join("assets"))
        .await
        .map_err(|e| import::explain(&e))?;
    if save {
        let document = Document {
            yaml: std::str::from_utf8(data)
                .map_err(|_| READ_FAILED)?
                .to_owned(),
            pins: Pins::new(),
        };
        document
            .stage(root, &document.pins)
            .await
            .and_then(StagedCache::publish)
            .map_err(|_| WRITE_FAILED)?;
    }
    let mut preview = json!(report);
    preview["providers"] = providers.into();
    Ok(preview)
}

pub(super) async fn status(root: &Path) -> Reply {
    let Some(document) = Document::load(root).map_err(|_| READ_FAILED)? else {
        return Ok(
            json!({"configured": false, "subscriptions": [], "remembered": [],
            "groups": [], "providers": [], "rules": [], "ruleProviders": []}),
        );
    };
    let (mut profile, subscriptions) = document.prepare()?;
    let assets = root.join("assets");
    profile
        .bind_rules(&assets, None)
        .map_err(|e| import::explain(&e))?;
    let mut status = json!({
        "configured": true,
        "subscriptions": subscriptions,
        "remembered": document.remembered(),
        "mode": profile.profile.mode,
        "rules": profile.profile.rules,
        "ruleProviders": profile.remote_rules().collect::<Vec<_>>(),
        "catalogRevision": 0,
        "rulesRevision": 0,
        "uploadTotal": 0,
        "downloadTotal": 0,
        "activeCount": 0,
        "proxyPort": 0,
    });
    let waiting = (document.pins.is_empty()
        && profile.profile.proxies.is_empty()
        && !profile.profile.proxy_providers.is_empty())
    .then(|| {
        profile
            .groups
            .iter()
            .map(|group| {
                json!({
                    "name": group.config.name, "kind": group.config.kind, "nodes": []
                })
            })
            .collect::<Vec<_>>()
    });
    let catalog = mobile_catalog(
        profile,
        assets,
        root.join("state/cache"),
        None,
        &document.pins,
    )
    .await;
    match catalog {
        Ok(catalog) => {
            let mut catalog = catalog.status();
            status["groups"] = catalog["groups"].take();
            status["providers"] = catalog["providers"].take();
        }
        Err(_) => {
            status["providers"] = json!([]);
            if let Some(groups) = waiting {
                status["groups"] = groups.into();
                status["warning"] = "尚未载入节点，请刷新订阅或连接 VPN。".into();
            } else {
                status["groups"] = json!([]);
                status["warning"] = "无法加载缓存，请刷新订阅或清除已失效的固定线路。".into();
            }
        }
    }
    Ok(status)
}

pub(super) async fn refresh(root: &Path, provider: &str) -> Result<(), String> {
    let document = Document::load(root)
        .map_err(|_| READ_FAILED)?
        .ok_or(READ_FAILED)?;
    mobile_catalog(
        parse(document.yaml.as_bytes()).and_then(compile)?,
        root.join("assets"),
        cache(root).map_err(|_| WRITE_FAILED)?,
        Some(provider),
        &document.pins,
    )
    .await
    .map_err(|_| REFRESH_FAILED)?;
    Ok(())
}

pub(super) async fn edit(
    root: &Path,
    edit: Edit,
    selected: Option<&str>,
    address: &str,
) -> Result<(), String> {
    let previous = Document::load(root).map_err(|_| READ_FAILED)?;
    let fresh = previous.is_none();
    if fresh && !matches!(edit, Edit::Add(_)) {
        return Err(EDIT_FAILED.into());
    }
    let mut document = previous.unwrap_or_else(|| Document {
        yaml: subscription::NEW_PROFILE.into(),
        pins: Pins::new(),
    });
    let raw = Profile::parse(document.yaml.as_bytes()).map_err(|_| READ_FAILED)?;
    if matches!(edit, Edit::Remove(_)) && !document.pins.is_empty() {
        return Err("请先在设置中清除固定记录，再移除订阅。".into());
    }
    if let Edit::Remove(name) = &edit
        && raw.proxy_providers.len() == 1
        && raw.proxy_providers.contains_key(name)
        && subscription::simple_auto(&raw)
    {
        return delete(root);
    }
    document.yaml = subscription::edited(
        document.yaml.as_bytes(),
        &raw,
        fresh,
        edit,
        selected,
        address.as_bytes(),
    )
    .map_err(|_| EDIT_FAILED)?;
    let profile = parse(document.yaml.as_bytes()).and_then(compile)?;
    let changed = profile
        .profile
        .proxy_providers
        .iter()
        .find(|(name, source)| {
            raw.proxy_providers
                .get(*name)
                .is_none_or(|old| old.url != source.url)
        })
        .map(|(name, _)| name.clone());
    if changed
        .as_ref()
        .is_some_and(|name| raw.proxy_providers.contains_key(name))
    {
        document.pins.clear();
    }
    let assets = root.join("assets");
    State::check(profile.clone(), &assets)
        .await
        .map_err(|e| import::explain(&e))?;
    let staged = document
        .stage(root, &document.pins)
        .await
        .map_err(|_| WRITE_FAILED)?;
    if changed.is_some() || !document.pins.is_empty() {
        mobile_catalog(
            profile,
            assets,
            root.join("state/cache"),
            changed.as_deref(),
            &document.pins,
        )
        .await
        .map_err(|_| REFRESH_FAILED)?;
    }
    staged.publish().map_err(|_| WRITE_FAILED.into())
}
