use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fs::File,
    io::Read,
    net::IpAddr,
    os::unix::fs::OpenOptionsExt,
    path::{Component, Path},
    sync::Arc,
    time::Duration,
};

use anyhow::{Context, Result, anyhow, bail, ensure};
use fancy_regex::Regex;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use url::Url;

use crate::private_transport::{Listener, Transport};
use crate::private_udp::gateway_ip;

mod rules;
#[cfg(test)]
use rules::Rule;
pub(crate) use rules::{Input, Need, Network, RuleSets, rule_parts};

pub const MAX_PROFILE: usize = 20 * 1024 * 1024;
pub const MAX_SUBSCRIPTION_NODES: usize = 16_384;

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    #[default]
    Rule,
    Global,
    Direct,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct Profile {
    #[serde(default)]
    pub mode: Mode,
    #[serde(default)]
    pub(crate) x_fastway_optimized: bool,
    #[serde(default)]
    x_fastway_domestic_direct: bool,
    pub x_fastway_mux: Option<bool>,
    pub x_fastway_preconnect: Option<bool>,
    pub x_fastway_standby: Option<StandbyPolicy>,
    pub x_fastway_multi_port: Option<u16>,
    pub x_fastway_quic_port: Option<u16>,
    pub x_fastway_hy2_port: Option<u16>,
    pub x_fastway_wireguard_port: Option<u16>,
    #[serde(default = "default_port")]
    pub mixed_port: u16,
    #[serde(default)]
    pub proxies: Vec<Node>,
    #[serde(default)]
    pub proxy_providers: BTreeMap<String, Provider>,
    #[serde(default)]
    pub proxy_groups: Vec<GroupConfig>,
    #[serde(default)]
    pub rules: Vec<String>,
    #[serde(default)]
    pub rule_providers: BTreeMap<String, crate::ruledata::RuleProvider>,
    pub x_fastway_geoip: Option<String>,
    pub x_fastway_geosite: Option<String>,
}

#[derive(Clone, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct StandbyPolicy {
    pub cache: String,
    pub sha256: String,
    pub until: u64,
    pub indices: Vec<usize>,
}

fn default_port() -> u16 {
    7890
}

#[derive(Deserialize)]
pub struct NodeList {
    #[serde(skip)]
    pub skipped: usize,
    #[serde(deserialize_with = "subscription_nodes")]
    pub proxies: Vec<Node>,
}

fn subscription_nodes<'de, D: serde::Deserializer<'de>>(de: D) -> Result<Vec<Node>, D::Error> {
    struct Nodes;
    impl<'de> serde::de::Visitor<'de> for Nodes {
        type Value = Vec<Node>;

        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            f.write_str("a subscription node list")
        }

        fn visit_seq<A: serde::de::SeqAccess<'de>>(
            self,
            mut seq: A,
        ) -> Result<Vec<Node>, A::Error> {
            let mut nodes = Vec::new();
            while let Some(node) = seq.next_element()? {
                if nodes.len() == MAX_SUBSCRIPTION_NODES {
                    return Err(serde::de::Error::custom("too many subscription entries"));
                }
                nodes.push(node);
            }
            Ok(nodes)
        }
    }
    de.deserialize_seq(Nodes)
}

fn node_number<'de, D: serde::Deserializer<'de>>(de: D) -> Result<u16, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Number {
        Numeric(u16),
        Text(String),
    }
    match Number::deserialize(de)? {
        Number::Numeric(n) => Ok(n),
        Number::Text(s) => s.parse().map_err(serde::de::Error::custom),
    }
}

fn transport_port<'de, D: serde::Deserializer<'de>>(de: D) -> Result<Option<u16>, D::Error> {
    node_number(de).map(Some)
}

fn string_list<'de, D: serde::Deserializer<'de>>(de: D) -> Result<Option<Vec<String>>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum List {
        Items(Vec<String>),
        Text(String),
    }
    Ok(Option::<List>::deserialize(de)?.map(|list| match list {
        List::Items(items) => items,
        List::Text(text) => text.split(',').map(|s| s.trim().to_owned()).collect(),
    }))
}

fn udp_over_tcp<'de, D: serde::Deserializer<'de>>(de: D) -> Result<Option<bool>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Setting {
        Flag(bool),
        Options { enabled: bool },
    }
    Ok(
        Option::<Setting>::deserialize(de)?.map(|setting| match setting {
            Setting::Flag(enabled) | Setting::Options { enabled } => enabled,
        }),
    )
}

#[derive(Clone, Default, Deserialize, PartialEq)]
#[serde(rename_all = "kebab-case")]
pub struct Node {
    #[cfg(feature = "mobile")]
    #[serde(skip)]
    pub(crate) paired_tls: Option<crate::outbound::PairedTls>,
    pub name: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub server: String,
    #[serde(deserialize_with = "node_number")]
    pub port: u16,
    #[serde(default, deserialize_with = "transport_port")]
    pub x_fastway_transport_port: Option<u16>,
    pub x_fastway_alternate_ip: Option<IpAddr>,
    pub uuid: Option<String>,
    #[serde(alias = "user")]
    pub username: Option<String>,
    pub server_fingerprint: Option<String>,
    #[serde(default, deserialize_with = "string_list")]
    pub host_key: Option<Vec<String>>,
    #[serde(default)]
    pub h3: bool,
    pub psk: Option<String>,
    pub token: Option<String>,
    pub auth: Option<String>,
    #[serde(alias = "auth_str")]
    pub auth_str: Option<String>,
    pub version: Option<u8>,
    pub reuse: Option<bool>,
    pub ports: Option<String>,
    pub hop_interval: Option<String>,
    pub up: Option<String>,
    pub down: Option<String>,
    pub congestion_controller: Option<String>,
    pub obfs_password: Option<String>,
    #[serde(default)]
    pub disable_sni: bool,
    pub encryption: Option<String>,
    #[serde(alias = "pass")]
    pub password: Option<String>,
    #[serde(alias = "method")]
    pub cipher: Option<String>,
    pub protocol: Option<String>,
    pub protocol_param: Option<String>,
    pub obfs: Option<String>,
    pub obfs_param: Option<String>,
    #[serde(alias = "transport")]
    pub network: Option<String>,
    #[serde(alias = "udp-relay")]
    pub udp: Option<bool>,
    #[serde(alias = "udp_relay_mode")]
    pub udp_relay_mode: Option<String>,
    pub max_udp_relay_packet_size: Option<u16>,
    #[serde(alias = "packetEncoding")]
    pub packet_encoding: Option<String>,
    pub xudp: Option<bool>,
    pub packet_addr: Option<bool>,
    #[serde(alias = "uot", default, deserialize_with = "udp_over_tcp")]
    pub udp_over_tcp: Option<bool>,
    pub multiplexing: Option<String>,
    pub http_opts: Option<Box<RawHttpOptions>>,
    pub ws_opts: Option<Box<WsOptions>>,
    pub grpc_opts: Option<Box<GrpcOptions>>,
    #[serde(alias = "http-upgrade-opts")]
    pub httpupgrade_opts: Option<Box<HttpOptions>>,
    pub xhttp_opts: Option<Box<XhttpOptions>>,
    pub plugin: Option<String>,
    pub plugin_opts: Option<Box<PluginOptions>>,
    pub obfs_opts: Option<Box<PluginOptions>>,
    #[serde(alias = "sni", alias = "tls-host")]
    pub servername: Option<String>,
    #[serde(default, deserialize_with = "string_list")]
    pub alpn: Option<Vec<String>>,
    #[serde(default)]
    pub skip_cert_verify: bool,
    pub client_fingerprint: Option<String>,
    pub flow: Option<String>,
    pub reality_opts: Option<Reality>,
    #[serde(
        default,
        rename = "alterId",
        alias = "alter-id",
        alias = "alterid",
        deserialize_with = "node_number"
    )]
    pub alter_id: u16,
    #[serde(default, alias = "over-tls")]
    pub tls: bool,
    #[serde(default)]
    pub tls13: bool,
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde::de::IgnoredAny>,
}

#[derive(Clone, Default, Deserialize, PartialEq)]
#[serde(rename_all = "kebab-case", default)]
pub struct RawHttpOptions {
    pub method: Option<String>,
    #[serde(default, deserialize_with = "string_list")]
    pub path: Option<Vec<String>>,
    pub headers: BTreeMap<String, Vec<String>>,
    #[serde(flatten)]
    pub unsupported: BTreeMap<String, serde::de::IgnoredAny>,
}

#[derive(Clone, Default, Deserialize, PartialEq)]
#[serde(rename_all = "kebab-case", default)]
pub struct HttpOptions {
    pub path: Option<String>,
    pub host: Option<String>,
    pub headers: BTreeMap<String, String>,
    #[serde(flatten)]
    pub unsupported: BTreeMap<String, serde::de::IgnoredAny>,
}

#[derive(Clone, Default, Deserialize, PartialEq)]
#[serde(rename_all = "kebab-case", default)]
pub struct WsOptions {
    pub path: Option<String>,
    pub host: Option<String>,
    pub headers: BTreeMap<String, String>,
    pub max_early_data: Option<u32>,
    pub early_data_header_name: Option<String>,
    pub v2ray_http_upgrade: bool,
    pub v2ray_http_upgrade_fast_open: bool,
    #[serde(flatten)]
    pub unsupported: BTreeMap<String, serde::de::IgnoredAny>,
}

#[derive(Clone, Default, Deserialize, PartialEq)]
#[serde(rename_all = "kebab-case", default)]
pub struct GrpcOptions {
    #[serde(alias = "service-name", alias = "serviceName")]
    pub grpc_service_name: Option<String>,
    #[serde(alias = "grpc-authority")]
    pub authority: Option<String>,
    #[serde(alias = "multiMode", alias = "grpc-multi-mode")]
    pub multi_mode: bool,
    #[serde(flatten)]
    pub unsupported: BTreeMap<String, serde::de::IgnoredAny>,
}

#[derive(Clone, Default, Deserialize, PartialEq)]
#[serde(rename_all = "kebab-case", default)]
pub struct XhttpOptions {
    pub path: Option<String>,
    pub host: Option<String>,
    pub headers: BTreeMap<String, String>,
    pub mode: Option<String>,
    #[serde(flatten)]
    pub unsupported: BTreeMap<String, serde::de::IgnoredAny>,
}

#[derive(Clone, Default, Deserialize, PartialEq)]
#[serde(rename_all = "kebab-case", default)]
pub struct PluginOptions {
    pub mode: Option<String>,
    pub uri: Option<String>,
    pub path: Option<String>,
    pub host: Option<String>,
    pub headers: BTreeMap<String, String>,
    pub tls: bool,
    pub mux: bool,
    pub skip_cert_verify: bool,
    #[serde(flatten)]
    pub unsupported: BTreeMap<String, serde::de::IgnoredAny>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PrivacyMode {
    WireGuard,
    Http3,
}

impl PrivacyMode {
    pub(crate) const WG_NETWORK: &str = "fwp-wg";
    pub(crate) const H3_NETWORK: &str = "fwp-h3";
}

impl Node {
    pub fn uses_local_identity(&self) -> bool {
        self.kind == "fastway-mtls"
    }

    pub(crate) fn auxiliary_transport(&self) -> Option<Transport> {
        if !self.uses_local_identity() {
            return None;
        }
        Transport::parse(self.network.as_deref()?)
            .filter(|kind| matches!(kind.listener(), Listener::Tcp | Listener::Quic))
    }

    pub(crate) fn validate_private_options(&self) -> Result<()> {
        if let Some(alternate) = self.x_fastway_alternate_ip {
            ensure!(
                self.uses_local_identity()
                    && !matches!(
                        self.network.as_deref(),
                        Some(PrivacyMode::WG_NETWORK | "privacy-wg")
                    )
                    && self
                        .server
                        .parse::<IpAddr>()
                        .is_ok_and(|ip| { ip.is_ipv4() != alternate.is_ipv4() && gateway_ip(ip) })
                    && gateway_ip(alternate),
                "x-fastway-alternate-ip requires two different address families on a paired TLS gateway"
            );
        }
        match (self.auxiliary_transport(), self.x_fastway_transport_port) {
            (None, None) => Ok(()),
            (Some(_), Some(port)) if self.port != 0 && port != 0 && port != self.port => Ok(()),
            _ => bail!(
                "x-fastway-transport-port requires a distinct auxiliary listener on a paired gateway"
            ),
        }
    }

    pub fn private_hysteria2(&self) -> bool {
        self.uses_local_identity() && self.network.as_deref() == Some("hysteria2")
    }

    pub(crate) fn privacy(&self) -> Option<PrivacyMode> {
        if !self.uses_local_identity() {
            return None;
        }
        match self.network.as_deref()? {
            PrivacyMode::WG_NETWORK => Some(PrivacyMode::WireGuard),
            PrivacyMode::H3_NETWORK => Some(PrivacyMode::Http3),
            _ => None,
        }
    }
}

#[derive(Clone, Deserialize, PartialEq)]
#[serde(rename_all = "kebab-case")]
pub struct Reality {
    pub public_key: String,
    #[serde(default)]
    pub short_id: String,
}

#[derive(Clone, Deserialize, PartialEq)]
#[serde(rename_all = "kebab-case")]
pub struct Provider {
    #[serde(rename = "type")]
    pub kind: String,
    pub url: Option<Url>,
    pub path: Option<String>,
    pub interval: Option<u64>,
    #[serde(rename = "override")]
    overrides: Option<ProviderOverrides>,
}

#[derive(Clone, Deserialize, PartialEq)]
#[serde(rename_all = "kebab-case")]
struct ProviderOverrides {
    udp: Option<bool>,
    #[serde(alias = "uot", default, deserialize_with = "udp_over_tcp")]
    udp_over_tcp: Option<bool>,
}

impl Provider {
    pub fn allows_udp(&self) -> bool {
        self.overrides.as_ref().is_none_or(|settings| {
            settings.udp != Some(false) && settings.udp_over_tcp != Some(true)
        })
    }

    pub fn source_path(&self, root: &Path) -> Option<std::path::PathBuf> {
        let path = Path::new(self.path.as_deref()?);
        if path
            .components()
            .any(|p| !matches!(p, Component::Normal(_) | Component::CurDir))
        {
            return None;
        }
        Some(root.join(path))
    }

    pub fn interval(&self) -> Duration {
        Duration::from_secs(self.interval.unwrap_or(3600).clamp(60, 86_400))
    }
}

#[derive(Clone, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub struct GroupConfig {
    pub name: String,
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default)]
    pub proxies: Vec<String>,
    #[serde(default, rename = "use")]
    pub providers: Vec<String>,
    pub filter: Option<String>,
    pub exclude_filter: Option<String>,
    pub empty_fallback: Option<String>,
    pub url: Option<String>,
    pub interval: Option<u64>,
    pub expected_status: Option<u16>,
    #[serde(default)]
    pub disable_udp: bool,
    pub tolerance: Option<u64>,
    #[serde(skip)]
    pub service_checks: bool,
}

const OPENAI_GROUP: &str = "域名策略 · OpenAI / Codex";
pub(crate) const OPENAI_DOMAINS: &[&str] = &[
    "chatgpt.com",
    "openai.com",
    "oaistatic.com",
    "oaiusercontent.com",
    "oaistatsig.com",
    "cdn.openaimerge.com",
];
const DIRECT_DOMAINS: &[&str] = &[
    "cn",
    "126.com",
    "163.com",
    "360buyimg.com",
    "alicdn.com",
    "alipay.com",
    "baidu.com",
    "bdimg.com",
    "bdstatic.com",
    "bilibili.com",
    "biliimg.com",
    "bilivideo.com",
    "csdn.net",
    "douban.com",
    "douyin.com",
    "douyincdn.com",
    "gitee.com",
    "gtimg.com",
    "hdslb.com",
    "iqiyi.com",
    "jd.com",
    "meituan.com",
    "netease.com",
    "qq.com",
    "sina.com",
    "sohu.com",
    "taobao.com",
    "tencent.com",
    "tmall.com",
    "toutiao.com",
    "weibo.com",
    "weixin.com",
    "xhscdn.com",
    "xiaohongshu.com",
    "xiaomi.com",
    "youku.com",
    "zhihu.com",
    "zhimg.com",
];

const PRIVATE_DIRECT_DOMAINS: &[&str] = &[
    "中国",
    "xn--fiqs8s",
    "1688.com",
    "36kr.com",
    "amap.com",
    "b23.tv",
    "c-ctrip.com",
    "cctv.com",
    "chat.deepseek.com",
    "ctrip.com",
    "dianping.com",
    "dingtalk.com",
    "doubanio.com",
    "doubao.com",
    "douyu.com",
    "dpfile.com",
    "eastmoney.com",
    "ele.me",
    "fliggy.com",
    "goofish.com",
    "hupu.com",
    "huya.com",
    "iqiyipic.com",
    "jianshu.com",
    "kuaishou.com",
    "kugou.com",
    "maoyan.com",
    "meituan.net",
    "mgtv.com",
    "pddpic.com",
    "pinduoduo.com",
    "qunar.com",
    "qunarzz.com",
    "smzdm.com",
    "so.com",
    "sogou.com",
    "sspai.com",
    "suning.com",
    "tongyi.aliyun.com",
    "vip.com",
    "xiachufang.com",
    "ximalaya.com",
    "xinhuanet.com",
    "ykimg.com",
    "youdao.com",
    "yuque.com",
    "zhipin.com",
];

impl Profile {
    fn add_domestic_routes(&mut self) -> Result<()> {
        let primary = match self.proxies.as_slice() {
            [node] if node.uses_local_identity() && self.proxy_providers.is_empty() => &node.name,
            _ => bail!("domestic direct requires one private proxy"),
        };
        let index = self.rules.len() - 1;
        let fields = split_fields(&self.rules[index])?;
        let ["MATCH", target] = fields.as_slice() else {
            bail!("domestic direct requires a final MATCH");
        };
        ensure!(
            *target == primary
                || self.proxy_groups.iter().any(|group| {
                    group.name == *target
                        && group.proxies == [primary.as_str()]
                        && group.empty_fallback.is_none()
                }),
            "domestic direct requires a final MATCH to the private proxy"
        );
        let mut suffixes = HashSet::new();
        for source in &self.rules[..index] {
            if let ["DOMAIN-SUFFIX", domain, ..] = split_fields(source)?.as_slice() {
                suffixes.insert(domain.trim_end_matches('.').to_ascii_lowercase());
            }
        }
        self.rules.splice(
            index..index,
            DIRECT_DOMAINS
                .iter()
                .chain(PRIVATE_DIRECT_DOMAINS)
                .filter(|&&domain| suffixes.insert(domain.to_owned()))
                .map(|domain| format!("DOMAIN-SUFFIX,{domain},DIRECT")),
        );
        Ok(())
    }

    fn optimize_routes(&mut self, implicit_rules: bool, extra_auto_rules: &[&str]) {
        let index = self.rules.len() - 1;
        if implicit_rules
            && let [auto] = self.proxy_groups.as_slice()
            && auto.name == "AUTO"
            && matches!(auto.kind.as_str(), "url-test" | "adaptive")
            && auto.proxies.is_empty()
            && !auto.providers.is_empty()
            && auto.empty_fallback.is_none()
            && auto.url.is_none()
            && auto.expected_status.is_none()
            && !self.proxies.iter().any(|node| node.name == OPENAI_GROUP)
        {
            self.proxy_groups.push(GroupConfig {
                name: OPENAI_GROUP.into(),
                ..auto.clone()
            });
            self.rules.splice(
                index..index,
                OPENAI_DOMAINS
                    .iter()
                    .map(|domain| format!("DOMAIN-SUFFIX,{domain},{OPENAI_GROUP}")),
            );
        }
        if let Some(group) = self.proxy_groups.iter_mut().find(|group| {
            group.name == OPENAI_GROUP && matches!(group.kind.as_str(), "url-test" | "adaptive")
        }) && matches!(group.expected_status, None | Some(204))
            && matches!(
                group.url.as_deref(),
                None | Some(
                    "https://www.gstatic.com/generate_204" | "http://www.gstatic.com/generate_204"
                )
            )
        {
            group.url = Some("https://chatgpt.com/robots.txt".into());
            group.expected_status = Some(200);
            group.service_checks = group.kind == "url-test";
        }
        let index = self.rules.len() - 1;
        if !self.x_fastway_domestic_direct
            && matches!(
                split_fields(&self.rules[index]).as_deref(),
                Ok(["MATCH", "AUTO"])
            )
            && self.proxy_groups.iter().any(|g| g.name == "AUTO")
        {
            self.rules.splice(
                index..index,
                DIRECT_DOMAINS
                    .iter()
                    .map(|domain| format!("DOMAIN-SUFFIX,{domain},DIRECT"))
                    .chain(extra_auto_rules.iter().map(|&rule| rule.to_owned())),
            );
        }
    }
}

#[derive(Clone)]
pub struct Group {
    pub config: GroupConfig,
    include: Option<Regex>,
    exclude: Option<Regex>,
}

impl Group {
    fn compile(config: GroupConfig) -> Result<Self> {
        ensure!(
            matches!(
                config.kind.as_str(),
                "select" | "url-test" | "fallback" | "adaptive"
            ),
            "unsupported group type"
        );
        let include = config
            .filter
            .as_deref()
            .map(Regex::new)
            .transpose()
            .context("invalid group filter")?;
        let exclude = config
            .exclude_filter
            .as_deref()
            .map(Regex::new)
            .transpose()
            .context("invalid group exclusion")?;
        if let Some(url) = &config.url {
            checked_url(url)?;
        }
        Ok(Self {
            config,
            include,
            exclude,
        })
    }

    pub fn includes(&self, name: &str) -> bool {
        self.include
            .as_ref()
            .is_none_or(|r| r.is_match(name).unwrap_or(false))
            && self
                .exclude
                .as_ref()
                .is_none_or(|r| !r.is_match(name).unwrap_or(true))
    }
}

#[derive(Clone)]
pub struct CompiledProfile {
    pub profile: Profile,
    pub groups: Vec<Group>,
    pub rules: Arc<rules::Rules>,
    pub sets: RuleSets,
    pub rule_targets: HashSet<Arc<str>>,
    /// Children before parents, so every subgroup is resolved when used.
    pub group_order: Vec<usize>,
}

impl Profile {
    pub(crate) fn parse(data: &[u8]) -> Result<Self> {
        // A flow-style YAML mapping can also start with a brace.
        if data.len() <= MAX_PROFILE
            && data.trim_ascii_start().first() == Some(&b'{')
            && let Ok(profile) = serde_json::from_slice(data)
        {
            return Ok(profile);
        }
        parse_yaml(data)
    }

    pub(crate) fn privacy(&self) -> Option<PrivacyMode> {
        match self.proxies.as_slice() {
            [node] => node.privacy(),
            _ => None,
        }
    }

    pub fn multi_port(&self) -> u16 {
        self.x_fastway_multi_port.unwrap_or(8443)
    }

    pub fn quic_port(&self) -> u16 {
        self.x_fastway_quic_port
            .unwrap_or_else(|| self.multi_port())
    }

    pub fn paired_h2(&self) -> Option<&Node> {
        match self.proxies.as_slice() {
            [node]
                if self.proxy_providers.is_empty()
                    && node.uses_local_identity()
                    && node.network.as_deref() == Some("h2") =>
            {
                Some(node)
            }
            _ => None,
        }
    }
}

pub(crate) fn open_regular_profile(path: &Path) -> Result<(File, u64)> {
    let file = File::options()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)?;
    let metadata = file.metadata()?;
    ensure!(metadata.is_file(), "expected a regular configuration file");
    Ok((file, metadata.len()))
}

pub(crate) fn read_regular_profile(path: &Path) -> Result<Vec<u8>> {
    let (file, len) = open_regular_profile(path)?;
    read_bounded(file, len)
}

pub(crate) fn read_bounded(file: File, len: u64) -> Result<Vec<u8>> {
    ensure!(len <= MAX_PROFILE as u64, "configuration is too large");
    let mut data = Vec::with_capacity(len as usize + 1);
    file.take((MAX_PROFILE + 1) as u64).read_to_end(&mut data)?;
    ensure!(data.len() <= MAX_PROFILE, "configuration is too large");
    Ok(data)
}

impl CompiledProfile {
    pub fn load(path: &Path) -> Result<Self> {
        let file = File::open(path)?;
        let len = file.metadata()?.len();
        Self::parse(&read_bounded(file, len)?)
    }

    pub fn uses_adaptive(&self) -> bool {
        self.groups.iter().any(|g| g.config.kind == "adaptive")
    }

    pub fn parse(data: &[u8]) -> Result<Self> {
        Self::compile(Profile::parse(data)?, &[])
    }

    pub(crate) fn compile(mut profile: Profile, extra_auto_rules: &[&str]) -> Result<Self> {
        ensure!(
            !profile.proxies.is_empty() || !profile.proxy_providers.is_empty(),
            "profile has no nodes or providers"
        );
        if let Some(port) = profile.x_fastway_multi_port {
            ensure!(
                port != 0 && profile.paired_h2().is_some_and(|node| port != node.port),
                "auxiliary listener requires a distinct port and a single local H2 gateway"
            );
        }
        if profile.x_fastway_quic_port.is_some()
            || profile.x_fastway_hy2_port.is_some()
            || profile.x_fastway_wireguard_port.is_some()
        {
            let gateway = profile
                .paired_h2()
                .context("UDP listener overrides require a single local H2 gateway")?;
            let quic = profile.quic_port();
            let hy2 = profile.x_fastway_hy2_port.unwrap_or(gateway.port);
            ensure!(
                quic != 0
                    && hy2 != 0
                    && quic != hy2
                    && profile
                        .x_fastway_wireguard_port
                        .is_none_or(|port| port != 0 && port != quic && port != hy2),
                "private UDP listeners require distinct nonzero ports"
            );
        }
        for node in &mut profile.proxies {
            node.validate_private_options()?;
            ensure!(
                node.x_fastway_transport_port.is_none() || profile.x_fastway_standby.is_none(),
                "auxiliary paths cannot use standby"
            );
            if node.uses_local_identity() {
                match node.network.as_deref() {
                    Some("privacy-wg") => node.network = Some(PrivacyMode::WG_NETWORK.into()),
                    Some("privacy-h3") => node.network = Some(PrivacyMode::H3_NETWORK.into()),
                    _ => {}
                }
            }
        }
        let privacy = profile.proxies.iter().any(|n| n.privacy().is_some());
        let single_path = privacy || profile.proxies.iter().any(Node::private_hysteria2);
        if single_path {
            ensure!(
                profile.proxies.len() == 1
                    && profile.proxy_providers.is_empty()
                    && profile.x_fastway_standby.is_none()
                    && profile.proxy_groups.iter().all(|group| {
                        matches!(group.proxies.as_slice(), [target] if !builtin(target))
                            && group.empty_fallback.is_none()
                    }),
                "this private transport requires one endpoint without fallback"
            );
        }
        if privacy {
            ensure!(
                profile.proxy_groups.iter().all(|group| {
                    group.kind == "select"
                        && group.providers.is_empty()
                        && group.filter.is_none()
                        && group.exclude_filter.is_none()
                }) && profile.x_fastway_preconnect != Some(true)
                    && profile.x_fastway_mux != Some(true),
                "privacy modes require a fixed manual route without probes or preconnection"
            );
        }
        if let Some(policy) = &profile.x_fastway_standby {
            let digest = |s: &str| {
                s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
            };
            ensure!(
                matches!(profile.proxies.as_slice(), [primary] if primary.uses_local_identity())
                    && profile.proxy_providers.is_empty()
                    && digest(&policy.cache)
                    && digest(&policy.sha256)
                    && policy.until > 0
                    && (1..=2).contains(&policy.indices.len())
                    && policy.indices.windows(2).all(|pair| pair[0] != pair[1]),
                "invalid private standby policy"
            );
        }
        let mut seen = HashSet::new();
        for node in &profile.proxies {
            validate_name(&node.name)?;
            ensure!(seen.insert(node.name.clone()), "duplicate node name");
        }
        for (name, provider) in &profile.proxy_providers {
            ensure!(!name.trim().is_empty(), "empty provider name");
            match provider.kind.as_str() {
                "http" => {
                    validate_url(provider.url.as_ref().context("provider URL is missing")?)?;
                }
                "file" => ensure!(
                    provider.source_path(Path::new(".")).is_some(),
                    "provider path must be relative"
                ),
                _ => bail!("unsupported provider type"),
            }
        }
        ensure!(
            profile.rule_providers.len() <= 64,
            "too many rule providers"
        );
        for (name, provider) in &profile.rule_providers {
            ensure!(
                !name.trim().is_empty() && name.len() <= 256,
                "invalid rule provider"
            );
            provider.validate().context("invalid rule provider")?;
        }
        if profile.proxy_groups.is_empty() {
            profile.proxy_groups.push(GroupConfig {
                name: "AUTO".into(),
                kind: if single_path { "select" } else { "url-test" }.into(),
                proxies: profile.proxies.iter().map(|n| n.name.clone()).collect(),
                providers: profile.proxy_providers.keys().cloned().collect(),
                filter: None,
                exclude_filter: None,
                empty_fallback: None,
                url: None,
                interval: None,
                expected_status: None,
                disable_udp: false,
                tolerance: None,
                service_checks: false,
            });
        }
        let implicit_rules = profile.rules.is_empty();
        if implicit_rules {
            profile
                .rules
                .push(format!("MATCH,{}", profile.proxy_groups[0].name));
        }
        if profile.x_fastway_optimized && profile.x_fastway_standby.is_none() {
            profile.optimize_routes(implicit_rules, extra_auto_rules);
        }
        if profile.x_fastway_domestic_direct {
            profile.add_domestic_routes()?;
        }
        let mut groups = Vec::new();
        for group in std::mem::take(&mut profile.proxy_groups) {
            validate_name(&group.name)?;
            ensure!(seen.insert(group.name.clone()), "duplicate group name");
            ensure!(
                group
                    .providers
                    .iter()
                    .all(|name| profile.proxy_providers.contains_key(name)),
                "group refers to an unknown provider"
            );
            groups.push(Group::compile(group)?);
        }
        if profile.x_fastway_standby.is_some() {
            ensure!(
                !groups
                    .iter()
                    .flat_map(group_targets)
                    .any(|target| target == "DIRECT"),
                "standby groups cannot use a direct route"
            );
        }
        let (rules, rule_targets) = rules::Rules::compile(&profile.rules, privacy, |target| {
            !target.is_empty()
                && target != "GLOBAL"
                && (builtin(target) || seen.contains(target) || !profile.proxy_providers.is_empty())
        })?;
        // With providers, bare node names can only be resolved after loading
        // their contents. Catalog::build validates those references again.
        for target in groups.iter().flat_map(group_targets) {
            ensure!(
                !target.trim().is_empty() && target != "GLOBAL",
                "invalid route target"
            );
            ensure!(
                builtin(target) || seen.contains(target) || !profile.proxy_providers.is_empty(),
                "unknown route target"
            );
        }
        validate_adaptive(&profile, &groups, single_path)?;
        let group_order = group_order(&groups)?;
        Ok(Self {
            profile,
            groups,
            rules: Arc::new(rules),
            group_order,
            rule_targets,
            sets: RuleSets::default(),
        })
    }
}

pub fn builtin(name: &str) -> bool {
    matches!(name, "DIRECT" | "REJECT" | "REJECT-DROP")
}

pub fn validate_name(name: &str) -> Result<()> {
    ensure!(
        !name.trim().is_empty() && name != "GLOBAL" && !builtin(name),
        "reserved or empty route name"
    );
    Ok(())
}

fn validate_adaptive(profile: &Profile, groups: &[Group], single_path: bool) -> Result<()> {
    let adaptive: HashSet<_> = groups
        .iter()
        .filter(|g| g.config.kind == "adaptive")
        .map(|g| g.config.name.as_str())
        .collect();
    if adaptive.is_empty() {
        return Ok(());
    }
    ensure!(
        !single_path
            && profile.x_fastway_standby.is_none()
            && profile.x_fastway_multi_port.is_none()
            && profile.x_fastway_quic_port.is_none()
            && profile.x_fastway_hy2_port.is_none()
            && profile.x_fastway_wireguard_port.is_none(),
        "adaptive groups cannot use private single-gateway policies"
    );
    let names: HashSet<_> = groups.iter().map(|g| g.config.name.as_str()).collect();
    let private: HashSet<_> = profile
        .proxies
        .iter()
        .filter(|node| node.uses_local_identity())
        .map(|node| node.name.as_str())
        .collect();
    for group in groups {
        let config = &group.config;
        ensure!(
            !group_targets(group).any(|target| adaptive.contains(target.as_str())),
            "adaptive groups cannot be nested"
        );
        if config.kind != "adaptive" {
            continue;
        }
        ensure!(
            matches!(config.empty_fallback.as_deref(), None | Some("REJECT"))
                && config
                    .proxies
                    .iter()
                    .all(|target| !builtin(target) && !names.contains(target.as_str())),
            "adaptive groups require leaf nodes and only allow REJECT as an empty fallback"
        );
        if config
            .proxies
            .iter()
            .any(|target| private.contains(target.as_str()))
        {
            ensure!(
                config.providers.is_empty()
                    && config
                        .proxies
                        .iter()
                        .all(|target| private.contains(target.as_str())),
                "adaptive groups cannot mix private and public nodes"
            );
        }
    }
    Ok(())
}

fn group_targets(group: &Group) -> impl Iterator<Item = &String> {
    group
        .config
        .proxies
        .iter()
        .chain(group.config.empty_fallback.iter())
}

fn group_order(groups: &[Group]) -> Result<Vec<usize>> {
    const MAX_DEPTH: usize = 12;
    let indices: HashMap<_, _> = groups
        .iter()
        .enumerate()
        .map(|(i, group)| (group.config.name.as_str(), i))
        .collect();
    let edges: Vec<Vec<usize>> = groups
        .iter()
        .map(|group| {
            group_targets(group)
                .filter_map(|name| indices.get(name.as_str()).copied())
                .collect()
        })
        .collect();
    // None = unseen, Some(0) = on the current path, otherwise subtree height.
    fn visit(
        i: usize,
        depth: usize,
        edges: &[Vec<usize>],
        heights: &mut [Option<usize>],
        order: &mut Vec<usize>,
    ) -> Result<usize> {
        ensure!(depth < MAX_DEPTH, "route chain too deep");
        if let Some(height) = heights[i] {
            ensure!(height != 0, "cyclic group reference");
            ensure!(depth + height <= MAX_DEPTH, "route chain too deep");
            return Ok(height);
        }
        heights[i] = Some(0);
        let mut height = 1;
        for &child in &edges[i] {
            height = height.max(1 + visit(child, depth + 1, edges, heights, order)?);
        }
        heights[i] = Some(height);
        order.push(i);
        Ok(height)
    }
    let mut heights = vec![None; groups.len()];
    let mut order = Vec::with_capacity(groups.len());
    for i in 0..groups.len() {
        visit(i, 0, &edges, &mut heights, &mut order)?;
    }
    Ok(order)
}

pub fn parse_yaml<T: DeserializeOwned>(data: &[u8]) -> Result<T> {
    ensure!(data.len() <= MAX_PROFILE, "configuration is too large");
    serde_yaml::from_slice(data).map_err(|error| {
        if let Some(mark) = error.location() {
            anyhow!(
                "invalid YAML or configuration field at line {}",
                mark.line()
            )
        } else {
            anyhow!("invalid YAML or configuration field")
        }
    })
}

pub fn checked_url(raw: &str) -> Result<Url> {
    let url = Url::parse(raw).map_err(|_| anyhow!("invalid URL"))?;
    validate_url(&url)?;
    Ok(url)
}

fn validate_url(url: &Url) -> Result<()> {
    ensure!(
        matches!(url.scheme(), "https" | "http")
            && url.host().is_some()
            && url.username().is_empty()
            && url.password().is_none(),
        "invalid HTTP(S) URL"
    );
    Ok(())
}

fn unparenthesize(value: &str) -> Result<&str> {
    value
        .strip_prefix('(')
        .and_then(|v| v.strip_suffix(')'))
        .context("unbalanced rule")
}

fn split_fields(value: &str) -> Result<Vec<&str>> {
    let mut depth = 0usize;
    let mut character_class = 0usize;
    let mut escaped = false;
    let pattern = value.contains("-REGEX");
    let mut start = 0;
    let mut fields = Vec::new();
    for (index, byte) in value.bytes().enumerate() {
        if escaped {
            escaped = false;
            continue;
        }
        match byte {
            b'\\' if pattern => escaped = true,
            b'[' if pattern => character_class += 1,
            b']' if character_class != 0 => character_class -= 1,
            _ if character_class != 0 => {}
            b'(' => depth += 1,
            b')' => depth = depth.checked_sub(1).context("unbalanced rule")?,
            b',' if depth == 0 => {
                fields.push(value[start..index].trim());
                start = index + 1;
            }
            _ => {}
        }
    }
    ensure!(depth == 0, "unbalanced rule");
    fields.push(value[start..].trim());
    Ok(fields)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn profile(options: &str) -> CompiledProfile {
        let source = format!("proxy-providers: {{p: {{type: file, path: nodes.yml}}}}\n{options}");
        CompiledProfile::parse(source.as_bytes()).unwrap()
    }

    fn target<'a>(config: &'a CompiledProfile, host: &str) -> &'a str {
        let input = Input {
            host,
            port: 443,
            ip: None,
            network: Network::Tcp,
            resolved: Some(&[]),
            executable: None,
        };
        let index = config
            .rules
            .scan(host)
            .evaluate(&input, &config.sets)
            .unwrap()
            .unwrap();
        config.rules.target(index)
    }

    const PRIVATE: &str =
        "proxies: [{name: Private, type: fastway-mtls, server: 127.0.0.1, port: 443}]";

    #[test]
    fn alternate_is_one_explicit_other_family_on_a_tls_gateway() -> Result<()> {
        let dual = PRIVATE.replace("port: 443", "port: 443, x-fastway-alternate-ip: '::1'");
        for valid in [
            &dual,
            &dual
                .replace("127.0.0.1", "'::1'")
                .replace("ip: '::1'", "ip: 127.0.0.1"),
        ] {
            let profile = CompiledProfile::parse(valid.as_bytes())?;
            let node = &profile.profile.proxies[0];
            assert_ne!(
                node.server.parse::<IpAddr>()?.is_ipv4(),
                node.x_fastway_alternate_ip.unwrap().is_ipv4()
            );
        }
        for invalid in [
            "::",
            "::ffff:127.0.0.1",
            "ff02::1",
            "fe80::1",
            "::1%en0",
            "127.0.0.2",
            "host.test",
        ] {
            assert!(CompiledProfile::parse(dual.replace("::1", invalid).as_bytes()).is_err());
        }
        for invalid in [
            dual.replace("fastway-mtls", "http"),
            dual.replace("port: 443", "port: 443, network: fwp-wg"),
        ] {
            assert!(CompiledProfile::parse(invalid.as_bytes()).is_err());
        }
        Ok(())
    }

    #[test]
    fn json_and_flow_yaml_follow_the_same_profile_checks() -> Result<()> {
        let json = r#" {"proxies":[{"name":"Local","type":"http","server":"127.0.0.1","port":"1080"}],
            "rules":["DOMAIN,example.test,REJECT","MATCH,Local"]}"#;
        let yaml = r#"{proxies: [{name: Local, type: http, server: 127.0.0.1, port: '1080'}],
            rules: ['DOMAIN,example.test,REJECT', 'MATCH,Local']}"#;
        for data in [json, yaml] {
            let runtime = CompiledProfile::parse(data.as_bytes())?;
            assert_eq!(target(&runtime, "example.test"), "REJECT");
            assert_eq!(target(&runtime, "other.test"), "Local");
            assert_eq!(runtime.profile.proxies[0].port, 1080);
            assert!(
                CompiledProfile::parse(data.replace("MATCH,Local", "MATCH,missing").as_bytes())
                    .is_err()
            );
        }
        let duplicate = json.replacen('{', r#"{"rules":[],"#, 1);
        assert!(CompiledProfile::parse(duplicate.as_bytes()).is_err());
        let mut oversized = json.as_bytes().to_vec();
        oversized.resize(MAX_PROFILE + 1, b' ');
        assert!(CompiledProfile::parse(&oversized).is_err());
        Ok(())
    }

    #[test]
    fn auxiliary_ports_only_apply_to_local_tcp_and_quic_listener_paths() {
        let parse = |network: &str, port: &str| {
            let node =
                PRIVATE.replace("port: 443", &format!("port: 443, network: {network}{port}"));
            CompiledProfile::parse(node.as_bytes())
        };
        let valid = ", x-fastway-transport-port: 9443";
        for &kind in Transport::ALL {
            let allowed = matches!(kind.listener(), Listener::Tcp | Listener::Quic);
            assert_eq!(parse(kind.id(), valid).is_ok(), allowed, "{kind:?}");
            if allowed {
                for port in [
                    "",
                    ", x-fastway-transport-port: 0",
                    ", x-fastway-transport-port: 443",
                ] {
                    assert!(parse(kind.id(), port).is_err());
                }
            }
        }
        for reserved in [
            "tcp",
            "raw",
            "privacy-h3",
            "privacy-wg",
            "fwp-h3",
            "fwp-wg",
            "unknown",
        ] {
            assert!(parse(reserved, valid).is_err());
        }
        let path = PRIVATE.replace("port: 443", &format!("port: 443, network: h3{valid}"));
        let digest = "b".repeat(64);
        let standby = format!(
            "x-fastway-standby: {{cache: {digest}, sha256: {digest}, until: 123, indices: [0]}}"
        );
        for invalid in [
            path.replace("fastway-mtls", "http"),
            path.replace("9443", "65536"),
            path.replace("9443", "null"),
            format!("{path}\n{standby}"),
            format!("{path}\nx-fastway-multi-port: 8443"),
        ] {
            assert!(
                CompiledProfile::parse(invalid.as_bytes()).is_err(),
                "{invalid}"
            );
        }
    }

    #[test]
    fn adaptive_groups_require_leaf_nodes_of_one_trust_class() {
        let source = r#"
proxies:
  - {name: Private, type: fastway-mtls, server: 127.0.0.1, port: 443, network: h2}
  - {name: A, type: http, server: 127.0.0.1, port: 1}
proxy-providers: {p: {type: file, path: nodes.yml}}
proxy-groups:
  - {name: Manual, type: select, proxies: [A]}
  - {name: Smart, type: adaptive, "#;
        let parse = |tail: &str| CompiledProfile::parse(format!("{source}{tail}").as_bytes());
        for valid in [
            "proxies: [Private]}",
            "proxies: [A], use: [p], empty-fallback: REJECT}",
        ] {
            assert!(parse(valid).is_ok());
        }
        for invalid in [
            "proxies: [A, Private]}",
            "proxies: [Private], use: [p]}",
            "proxies: [Private, Dynamic]}",
            "proxies: [A, DIRECT]}",
            "proxies: [A, REJECT]}",
            "proxies: [Manual]}",
            "proxies: [A], empty-fallback: DIRECT}",
            "proxies: [A], empty-fallback: Manual}",
            "proxies: [A]}\n  - {name: Parent, type: select, proxies: [Smart]}",
            "proxies: [A]}\n  - {name: Parent, type: url-test, proxies: [A], empty-fallback: Smart}",
        ] {
            assert!(parse(invalid).is_err(), "{invalid}");
        }
    }

    #[test]
    fn adaptive_groups_keep_single_gateway_policies_separate() {
        let profile =
            format!("{PRIVATE}\nproxy-groups: [{{name: G, type: adaptive, proxies: [Private]}}]");
        let h2 = profile.replace("port: 443", "port: 443, network: h2");
        assert!(CompiledProfile::parse(h2.as_bytes()).is_ok());
        for invalid in [
            h2.replace("network: h2", "network: hysteria2"),
            h2.replace("network: h2", "network: privacy-wg"),
            h2.replace("network: h2", "network: privacy-h3"),
            format!("{h2}\nx-fastway-quic-port: 9443"),
        ] {
            assert!(CompiledProfile::parse(invalid.as_bytes()).is_err());
        }
    }

    #[test]
    fn udp_listener_overrides_require_a_paired_gateway_and_distinct_ports() -> Result<()> {
        let h2 = PRIVATE.replace("port: 443", "port: 443, network: h2");
        let hy2 = h2.replace("network: h2", "network: hysteria2");
        let second = h2.replace(
            "}]",
            "}, {name: Other, type: http, server: localhost, port: 80}]",
        );
        let provider = format!("{h2}\nproxy-providers: {{p: {{type: file, path: nodes.yml}}}}");
        for key in [
            "x-fastway-quic-port",
            "x-fastway-hy2-port",
            "x-fastway-wireguard-port",
        ] {
            for invalid in [PRIVATE, &hy2, &second, &provider] {
                assert!(
                    CompiledProfile::parse(format!("{invalid}\n{key}: 9443").as_bytes()).is_err()
                );
            }
            for port in [0, 65536] {
                assert!(CompiledProfile::parse(format!("{h2}\n{key}: {port}").as_bytes()).is_err());
            }
        }
        for collision in [
            "x-fastway-hy2-port: 8443",
            "x-fastway-wireguard-port: 8443",
            "x-fastway-wireguard-port: 443",
            "x-fastway-quic-port: 9450\nx-fastway-wireguard-port: 9450",
            "x-fastway-hy2-port: 9450\nx-fastway-wireguard-port: 9450",
            "x-fastway-quic-port: 443",
            "x-fastway-multi-port: 9443\nx-fastway-hy2-port: 9443",
            "x-fastway-quic-port: 9443\nx-fastway-hy2-port: 9443",
        ] {
            assert!(CompiledProfile::parse(format!("{h2}\n{collision}").as_bytes()).is_err());
        }
        CompiledProfile::parse(
            format!("{h2}\nx-fastway-quic-port: 9443\nx-fastway-hy2-port: 9444\nx-fastway-wireguard-port: 51821").as_bytes(),
        )?;
        Ok(())
    }

    #[test]
    fn private_hysteria2_preserves_rules_but_rejects_alternate_dials() -> Result<()> {
        let private = PRIVATE.replace("port: 443", "port: 443, network: hysteria2");
        let implicit = CompiledProfile::parse(private.as_bytes())?;
        assert_eq!(implicit.groups[0].config.kind, "select");
        let digest = "1a".repeat(32);
        for source in [
            private.replace(
                "}]",
                "}, {name: Other, type: http, server: localhost, port: 80}]",
            ),
            format!("{private}\nproxy-providers: {{p: {{type: file, path: nodes.yml}}}}"),
            format!(
                "{private}\nx-fastway-standby: {{cache: {digest}, sha256: {digest}, until: 123, indices: [0]}}"
            ),
            format!(
                "{private}\nproxy-groups: [{{name: AUTO, type: fallback, proxies: [Private, DIRECT]}}]"
            ),
            format!(
                "{private}\nproxy-groups: [{{name: AUTO, type: select, proxies: [Private], empty-fallback: DIRECT}}]"
            ),
            format!(
                "{private}\nproxy-groups: [{{name: AUTO, type: url-test, proxies: [Private, Nested]}}, {{name: Nested, type: select, proxies: [Private]}}]"
            ),
        ] {
            assert!(
                CompiledProfile::parse(source.as_bytes()).is_err(),
                "{source}"
            );
        }
        let source = format!(
            "{private}
x-fastway-preconnect: true
x-fastway-domestic-direct: true
rules: ['DOMAIN,blocked.cn,REJECT', 'DOMAIN,direct.test,DIRECT', 'MATCH,AUTO']"
        );
        let config = CompiledProfile::parse(source.as_bytes())?;
        assert_eq!(target(&config, "blocked.cn"), "REJECT");
        assert_eq!(target(&config, "direct.test"), "DIRECT");
        assert_eq!(target(&config, "www.hupu.com"), "DIRECT");
        assert_eq!(target(&config, "example.org"), "AUTO");
        Ok(())
    }

    #[test]
    fn domestic_direct_is_opt_in_with_or_without_standby() {
        let key = "1a".repeat(32);
        let standby =
            format!("x-fastway-standby: {{cache: {key}, sha256: {key}, until: 123, indices: [0]}}");
        for policy in ["", standby.as_str()] {
            let parse = |options: &str| {
                CompiledProfile::parse(format!("{PRIVATE}\n{policy}\n{options}").as_bytes())
                    .unwrap()
            };
            for options in ["", "x-fastway-domestic-direct: false"] {
                let config = parse(options);
                for host in ["www.baidu.com", "www.hupu.com", "img.pddpic.com"] {
                    assert_eq!(target(&config, host), "AUTO", "{host}");
                }
            }
            let config = parse("x-fastway-domestic-direct: true");
            assert_eq!(
                config.profile.x_fastway_standby.is_some(),
                !policy.is_empty()
            );
            assert!(!config.rules.needs_resolution());
            for host in [
                "example.cn",
                "example.中国",
                "example.xn--fiqs8s",
                "baidu.com",
                "www.sogou.com",
                "bilibili.com",
                "pinduoduo.com",
                "dingtalk.com",
                "doubao.com",
                "images.c-ctrip.com",
                "tv.cctv.com",
                "img.doubanio.com",
                "img.dpfile.com",
                "fliggy.com",
                "www.goofish.com",
                "bbs.hupu.com",
                "img.iqiyipic.com",
                "p0.meituan.net",
                "img.pddpic.com",
                "img.qunarzz.com",
                "www.suning.com",
                "www.xiachufang.com",
                "www.xinhuanet.com",
                "img.ykimg.com",
            ] {
                assert_eq!(target(&config, host), "DIRECT", "{host}");
            }
            for host in [
                "nothupu.com",
                "img.pddpic.com.example",
                "tenant.aliyuncs.com",
                "tenant.myqcloud.com",
                "api.anthropic.com",
                "notdoubao.com",
                "doubao.com.example",
                "mycn",
                "example.cn.net",
                "example.hk",
                "example.tw",
                "chatgpt.com",
                "api.openai.com",
                "other.aliyun.com",
                "192.0.2.1",
            ] {
                assert_eq!(target(&config, host), "AUTO", "{host}");
            }
        }
    }

    #[test]
    fn domestic_direct_preserves_earlier_rules_and_deduplicates_suffixes() {
        for fallback in ["AUTO", "Private", "Custom"] {
            let source = format!(
                "{PRIVATE}
x-fastway-optimized: true
x-fastway-domestic-direct: true
proxy-groups:
  - {{name: AUTO, type: select, proxies: [Private]}}
  - {{name: Custom, type: select, proxies: [Private]}}
rules:
  - DOMAIN,blocked.cn,REJECT
  - DOMAIN-SUFFIX, BAIDU.COM.,Private
  - DOMAIN,bbs.hupu.com,Private
  - MATCH, {fallback}"
            );
            let config = CompiledProfile::parse(source.as_bytes()).unwrap();
            assert_eq!(target(&config, "blocked.cn"), "REJECT");
            assert_eq!(target(&config, "www.baidu.com"), "Private");
            assert_eq!(target(&config, "bbs.hupu.com"), "Private");
            assert_eq!(target(&config, "www.hupu.com"), "DIRECT");
            assert_eq!(target(&config, "jd.com"), "DIRECT");
            assert_eq!(target(&config, "example.org"), fallback);
            assert_eq!(config.profile.rules.len(), config.rules.len());
            assert_eq!(
                config.rules.len(),
                DIRECT_DOMAINS.len() + PRIVATE_DIRECT_DOMAINS.len() + 3
            );
        }
    }

    #[test]
    fn domestic_direct_rejects_invalid_options_and_nonprivate_fallbacks() {
        let enabled = format!("{PRIVATE}\nx-fastway-domestic-direct: true");
        for source in [
            enabled.replace("true", "'true'"),
            enabled.replace("fastway-mtls", "http"),
            enabled.replace(
                "}]",
                "}, {name: Other, type: http, server: localhost, port: 80}]",
            ),
            format!("{enabled}\nproxy-providers: {{p: {{type: file, path: nodes.yml}}}}"),
            format!("{enabled}\nrules: ['MATCH,REJECT']"),
            format!("{enabled}\nrules: ['MATCH,DIRECT']"),
            format!("{enabled}\nrules: ['DOMAIN,example.org,Private']"),
            format!(
                "{enabled}\nproxy-groups: [{{name: AUTO, type: select, proxies: [Private, DIRECT]}}]"
            ),
            format!(
                "{enabled}\nproxy-groups: [{{name: AUTO, type: select, proxies: [Private], empty-fallback: DIRECT}}]"
            ),
        ] {
            assert!(
                CompiledProfile::parse(source.as_bytes()).is_err(),
                "{source}"
            );
        }
    }

    #[test]
    fn optimized_rules_respect_explicit_routes_and_domain_boundaries() {
        let config = profile(
            "x-fastway-optimized: true\nrules: ['DOMAIN,blocked.cn,REJECT', 'DOMAIN,proxy.baidu.com,AUTO', 'MATCH, AUTO']",
        );
        assert_eq!(target(&config, "blocked.cn"), "REJECT");
        assert_eq!(target(&config, "proxy.baidu.com"), "AUTO");
        for host in [
            "apple.com.cn",
            "baidu.com",
            "www.baidu.com",
            "cdn.alicdn.com",
        ] {
            assert_eq!(target(&config, host), "DIRECT");
        }
        for host in [
            "www.hupu.com",
            "img.pddpic.com",
            "notbaidu.com",
            "mycn",
            "baidu.com.example",
            "example.cn.net",
        ] {
            assert_eq!(target(&config, host), "AUTO");
        }
        assert_eq!(config.profile.rules.last().unwrap(), "MATCH, AUTO");
        assert_eq!(config.profile.rules.len(), config.rules.len());
    }

    #[test]
    fn only_optimized_profiles_with_auto_fallback_expand_direct_rules() {
        for options in [
            "",
            "x-fastway-optimized: false",
            "x-fastway-optimized: true\nrules: ['MATCH,REJECT']",
            "x-fastway-optimized: true\nrules: ['MATCH,DIRECT']",
            "x-fastway-optimized: true\nproxy-groups: [{name: custom, type: select, use: [p]}]",
        ] {
            let config = profile(options);
            assert_eq!(config.groups.len(), 1);
            assert_eq!(config.rules.len(), 1);
        }
    }

    #[test]
    fn service_probe_and_direct_rules_are_independent() {
        let config = profile(
            "x-fastway-optimized: true\nproxy-groups: [{name: 域名策略 · OpenAI / Codex, type: url-test, use: [p]}]\nrules: ['DOMAIN-SUFFIX,chatgpt.com,域名策略 · OpenAI / Codex', 'MATCH,REJECT']",
        );
        assert_eq!(
            config.groups[0].config.url.as_deref(),
            Some("https://chatgpt.com/robots.txt")
        );
        assert_eq!(target(&config, "www.baidu.com"), "REJECT");
    }

    #[test]
    fn adaptive_subscriptions_keep_optimized_rules_without_service_racing() {
        let config = profile(
            "x-fastway-optimized: true\nproxy-groups: [{name: AUTO, type: adaptive, use: [p]}]",
        );
        assert_eq!(config.groups.len(), 2);
        let group = &config.groups[1].config;
        assert_eq!(group.kind, "adaptive");
        assert_eq!(group.url.as_deref(), Some("https://chatgpt.com/robots.txt"));
        assert_eq!(group.expected_status, Some(200));
        assert!(!group.service_checks);
        assert_eq!(target(&config, "api.openai.com"), OPENAI_GROUP);
        assert_eq!(target(&config, "www.baidu.com"), "DIRECT");
        assert_eq!(target(&config, "sample.org"), "AUTO");
    }

    #[test]
    fn optimized_subscription_routes_openai_through_its_own_provider_probe() {
        let config = profile(
            "x-fastway-optimized: true\nproxy-groups: [{name: AUTO, type: url-test, use: [p]}]",
        );
        let group = &config.groups[1].config;
        assert_eq!(group.providers, ["p"]);
        assert_eq!(group.url.as_deref(), Some("https://chatgpt.com/robots.txt"));
        assert_eq!(group.expected_status, Some(200));
        assert!(group.service_checks);
        assert!(!config.groups[0].config.service_checks);
        for host in [
            "chatgpt.com",
            "api.openai.com",
            "cdn.oaistatic.com",
            "oaiusercontent.com",
            "oaistatsig.com",
            "cdn.openaimerge.com",
        ] {
            assert_eq!(target(&config, host), "域名策略 · OpenAI / Codex");
        }
        for host in ["notopenai.com", "openaimerge.com", "example.org"] {
            assert_eq!(target(&config, host), "AUTO");
        }
    }

    #[test]
    fn optimized_existing_group_keeps_filters_order_and_custom_probe() {
        for (url, original, expected, status) in [
            (
                "https://www.gstatic.com/generate_204",
                204,
                "https://chatgpt.com/robots.txt",
                200,
            ),
            (
                "https://www.gstatic.com/generate_204",
                302,
                "https://www.gstatic.com/generate_204",
                302,
            ),
            (
                "https://custom.invalid/generate_204",
                204,
                "https://custom.invalid/generate_204",
                204,
            ),
        ] {
            let config = profile(&format!(
                r#"x-fastway-optimized: true
proxy-groups:
  - {{name: 域名策略 · OpenAI / Codex, type: url-test, use: [p], exclude-filter: blocked, url: '{url}', expected-status: {original}}}
  - {{name: AUTO, type: select, use: [p]}}
rules: ['DOMAIN,chatgpt.com,REJECT', 'MATCH,AUTO']"#
            ));
            assert_eq!(config.groups.len(), 2);
            let group = &config.groups[0];
            assert_eq!(group.config.name, OPENAI_GROUP);
            assert!(!group.includes("blocked"));
            assert_eq!(group.config.url.as_deref(), Some(expected));
            assert_eq!(group.config.expected_status, Some(status));
            assert_eq!(group.config.service_checks, status == 200);
            assert_eq!(target(&config, "chatgpt.com"), "REJECT");
        }
    }

    #[test]
    fn composite_rule_preserves_domain_boundary_and_tcp() {
        let rule = Rule::parse("AND,((DOMAIN-SUFFIX,example.com),(NETWORK,tcp)),AUTO").unwrap();
        assert!(rule.matches("sub.example.com", 443, None, &[]));
        assert!(!rule.matches("notexample.com", 443, None, &[]));
        assert_eq!(rule.target, "AUTO");
        let reject = Rule::parse("AND,((DOMAIN-SUFFIX,example.com),(NETWORK,udp)),REJECT").unwrap();
        assert!(!reject.matches("sub.example.com", 443, None, &[]));
    }

    #[test]
    fn ip_rules_honor_no_resolve() {
        let ip = "10.1.2.3".parse().unwrap();
        let rule = Rule::parse("IP-CIDR,10.0.0.0/8,DIRECT,no-resolve").unwrap();
        assert!(!rule.needs_resolution());
        assert!(rule.matches("10.1.2.3", 80, Some(ip), &[]));
        assert!(!rule.matches("host", 80, None, &[ip]));
    }

    #[test]
    fn reject_invalid_route_names_and_cycles_before_loading_providers() {
        let source = "proxy-providers:\n  p: {type: http, url: 'https://example.invalid/sub'}\nproxy-groups:\n";
        for groups in [
            "  - {name: GLOBAL, type: select, use: [p]}",
            "  - {name: DIRECT, type: select, use: [p]}",
            "  - {name: ' ', type: select, use: [p]}",
            "  - {name: a, type: select, proxies: [b]}\n  - {name: b, type: select, empty-fallback: a}",
            "  - {name: a, type: select, use: [missing]}",
        ] {
            assert!(CompiledProfile::parse(format!("{source}{groups}").as_bytes()).is_err());
        }
    }

    #[test]
    fn group_depth_is_bounded_even_for_previously_visited_children() {
        let mut source = String::from(
            "proxies: [{name: n, type: http, server: localhost, port: 1}]\nproxy-groups:\n",
        );
        let mut child = "n".to_owned();
        for i in 0..13 {
            source.push_str(&format!(
                "  - {{name: g{i}, type: select, proxies: [{child}]}}\n"
            ));
            child = format!("g{i}");
            assert_eq!(CompiledProfile::parse(source.as_bytes()).is_ok(), i < 12);
        }
    }
}
