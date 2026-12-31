use std::{fs::File, io::Read, path::Path};

use anyhow::{Result, bail, ensure};
use serde::Serialize;
use serde_json::Value;

use crate::{
    config::{CompiledProfile, MAX_PROFILE, parse_yaml},
    outbound::Connector,
    state::State,
};

fn read(path: &Path) -> Result<Vec<u8>> {
    let file = File::open(path)?;
    ensure!(file.metadata()?.is_file(), "expected a regular file");
    let mut bytes = Vec::new();
    file.take((MAX_PROFILE + 1) as u64)
        .read_to_end(&mut bytes)?;
    ensure!(bytes.len() <= MAX_PROFILE, "profile too large");
    Ok(bytes)
}

pub(crate) fn document(data: &[u8]) -> Result<Value> {
    let mapping = parse_yaml::<serde_yaml::Mapping>(data)?;
    let value = serde_json::to_value(mapping)?;
    ensure!(value.is_object(), "expected a configuration object");
    Ok(value)
}

fn allows_script(profile: &Value) -> bool {
    profile.get("x-fastway-standby").is_none()
        && !profile["proxies"]
            .as_array()
            .is_some_and(|nodes| nodes.iter().any(|node| node["type"] == "fastway-mtls"))
}

pub fn export(path: &Path) -> Result<()> {
    let profile = read(path)
        .and_then(|data| document(&data))
        .map_err(|_| anyhow::anyhow!("invalid YAML or JSON profile"))?;
    ensure!(
        allows_script(&profile),
        "private profiles cannot run scripts"
    );
    let bytes = serde_json::to_vec(&profile)?;
    ensure!(bytes.len() <= MAX_PROFILE, "profile too large");
    use std::io::Write;
    std::io::stdout().lock().write_all(&bytes)?;
    Ok(())
}

fn check_script(original: &Value, proposed: &Value) -> bool {
    if !allows_script(original) || !allows_script(proposed) {
        return false;
    }
    let (Some(before), Some(after)) = (original.as_object(), proposed.as_object()) else {
        return false;
    };
    if before.keys().chain(after.keys()).any(|key| {
        !matches!(key.as_str(), "rules" | "proxy-groups") && before.get(key) != after.get(key)
    }) {
        return false;
    }
    let old_groups = original["proxy-groups"]
        .as_array()
        .map_or(&[][..], Vec::as_slice);
    proposed["proxy-groups"].as_array().is_none_or(|groups| {
        groups.iter().all(|group| {
            group.get("url").is_none() || old_groups.iter().any(|old| old["url"] == group["url"])
        })
    })
}

#[derive(Default, Serialize)]
pub(crate) struct Report {
    warnings: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
    proxies: usize,
    groups: usize,
    rules: usize,
}

pub(crate) fn explain(error: &anyhow::Error) -> String {
    #[cfg(target_os = "android")]
    if error
        .chain()
        .any(|e| e.to_string() == "process rules are unavailable on Android")
    {
        return "此配置包含桌面进程规则。Android 无法匹配进程名称或路径，请调整规则后再导入，或通过设置选择 VPN 应用。".into();
    }
    for cause in error.chain() {
        let message = cause.to_string();
        if let Some(number) = message
            .strip_prefix("rule ")
            .and_then(|s| s.strip_suffix(" is invalid"))
            .and_then(|s| s.parse::<usize>().ok())
        {
            return format!("第 {number} 条规则无效。请检查规则类型、参数和目标策略。");
        }
        if let Some(number) = message
            .strip_prefix("rule ")
            .and_then(|s| s.strip_suffix(" data is invalid"))
            .and_then(|s| s.parse::<usize>().ok())
        {
            let has = |message: &str| error.chain().any(|cause| cause.to_string() == message);
            let hint = if has("missing rule provider") {
                "找不到 RULE-SET 对应的 rule-providers 名称"
            } else if has("rule index limit exceeded") {
                "使规则集索引超过 128 MiB 限额，请拆分或精简规则集"
            } else {
                "无法加载规则数据，请核对 GEOIP、GEOSITE 或规则集的名称、相对路径和格式"
            };
            return format!("第 {number} 条规则{hint}。");
        }
        if let Some(line) = message
            .strip_prefix("invalid YAML or configuration field at line ")
            .and_then(|s| s.parse::<usize>().ok())
        {
            return format!("第 {line} 行格式或字段值无效。请检查缩进、引号和字段类型。");
        }
        if let Some(number) = message
            .strip_prefix("privacy mode requires no-resolve for IP rule ")
            .and_then(|n| n.parse::<usize>().ok())
        {
            return format!(
                "请在第 {number} 条 IP 规则末尾添加 no-resolve，避免隐私模式在选路前查询本机 DNS。"
            );
        }
        let hint = match message.as_str() {
            "privacy modes require a fixed manual route without probes or preconnection" => {
                "隐私模式只支持手动 select 组，请关闭预连接和自动复用设置。"
            }
            "this private transport requires one endpoint without fallback" => {
                "该私人传输方式只支持单个本地节点，请移除订阅和备用线路。"
            }
            "unavailable members would select DIRECT" => {
                "跳过不可用的首选节点会改为 DIRECT 直连。请修正节点，或把要使用的策略明确放在首位。"
            }
            "unknown route target" | "invalid route target" => {
                "规则或策略组引用了未知目标，请核对节点和组名。"
            }
            "unsupported group type" => "策略组仅支持 select、url-test、fallback 和 adaptive。",
            "adaptive groups cannot be nested" => {
                "自适应策略组不能嵌套，也不能用作其他组的备用策略。"
            }
            "adaptive groups require leaf nodes and only allow REJECT as an empty fallback" => {
                "自适应组只能包含节点和订阅源。空组回退仅支持 REJECT。"
            }
            "adaptive groups cannot mix private and public nodes" => {
                "请把私人网关与普通节点或订阅分到不同的自适应组，再用规则分流。"
            }
            "adaptive groups cannot use private single-gateway policies" => {
                "自适应组与单网关专用策略不兼容。请检查隐私模式、私人 Hysteria 2、备用线路和监听端口。"
            }
            "x-fastway-transport-port requires a distinct auxiliary listener on a paired gateway" => {
                "辅助传输需要已配对的私人网关。请将 x-fastway-transport-port 设为与主端口不同的监听端口。"
            }
            "duplicate node name" | "duplicate group name" => {
                "节点或策略组重名，请先改成不同的名称。"
            }
            "cyclic group reference" | "route chain too deep" => "策略组循环引用或嵌套过深。",
            "profile has no nodes or providers" | "no compatible nodes could be loaded" => {
                "缺少可用节点。请检查 proxies、proxy-providers 以及节点协议和参数。"
            }
            "invalid Fastway mTLS endpoint or identity" => "私人节点地址或本机设备身份无效。",
            "too many rule providers" => "规则集来源超过 64 个，请合并列表。",
            "invalid rule provider"
                if error
                    .chain()
                    .any(|cause| cause.to_string() == "remote rules require HTTPS") =>
            {
                "远程规则集需要 HTTPS 地址，仅本机回环地址允许 HTTP。"
            }
            "invalid rule provider" => "规则集合无效。请检查类型、格式和相对路径。",
            "missing rule provider" => "规则引用了不存在的 rule-providers 名称。",
            "invalid rule data" => {
                "无法读取规则数据。请检查配置目录中的 GEOIP、GEOSITE 和规则集合文件。"
            }
            _ => continue,
        };
        return hint.to_owned();
    }
    "配置无法加载。请检查本地文件、规则、策略组和节点参数。".to_owned()
}

async fn inspect(
    report: &mut Report,
    file: &Path,
    assets: &Path,
    original: Option<&Path>,
) -> Result<()> {
    let bytes = read(file)?;
    let raw = document(&bytes)?;
    if let Some(path) = original {
        let old = read(path).and_then(|data| document(&data))?;
        if !check_script(&old, &raw) {
            report.error = Some("脚本仅可调整分流规则和策略组。请保留节点、数据源、探测地址、运行模式和私人身份设置。".into());
            bail!("disallowed script changes");
        }
        let effect = match (
            old["rules"] != raw["rules"],
            old["proxy-groups"] != raw["proxy-groups"],
        ) {
            (true, true) => "脚本修改了规则和策略组。",
            (true, false) => "脚本修改了规则。",
            (false, true) => "脚本修改了策略组。",
            (false, false) => "脚本未修改配置。",
        };
        report.warnings.push(effect.into());
    }
    let profile = CompiledProfile::parse(&bytes)?;
    describe(
        report,
        &profile,
        &raw,
        Source::Desktop {
            scripted: original.is_some(),
        },
    );
    State::check(profile, assets).await
}

pub(crate) enum Source {
    Desktop {
        scripted: bool,
    },
    #[cfg(feature = "mobile")]
    Android,
}

pub(crate) fn describe(
    report: &mut Report,
    profile: &CompiledProfile,
    raw: &Value,
    source: Source,
) {
    let detailed = !matches!(source, Source::Desktop { scripted: false });
    let local = &profile.profile;
    report.proxies = local.proxies.len();
    report.groups = profile.groups.len();
    report.rules = profile.rules.len();
    let privacy = local.privacy().is_some();
    if privacy && local.mode == crate::config::Mode::Direct {
        report
            .warnings
            .push("当前为全局直连模式，流量不会经过隐私网关。".into());
    }
    if profile.uses_adaptive() {
        report.warnings.push(
            "自适应组会根据探测、建连耗时和下载速度为新连接选路。同组节点可能收到目标地址。自动选路时全部失效将停止转发，直到探测恢复。".into(),
        );
    }
    if detailed || privacy || profile.uses_adaptive() {
        let direct = profile
            .rules
            .iter()
            .filter(|rule| rule.target == "DIRECT")
            .count();
        let groups = profile
            .groups
            .iter()
            .filter(|group| {
                group.config.proxies.iter().any(|name| name == "DIRECT")
                    || group.config.empty_fallback.as_deref() == Some("DIRECT")
            })
            .count();
        if direct + groups != 0 {
            report.warnings.push(format!(
                "导入后有 {direct} 条规则指向 DIRECT，{groups} 个策略组包含直连选项。请确认符合预期。"
            ));
        }
        if profile
            .groups
            .iter()
            .any(|group| group.config.kind != "select")
        {
            report.warnings.push(
                "自动策略组会定时向测速地址发出请求。未指定地址时使用 cp.cloudflare.com。".into(),
            );
        }
    }
    let (tun, proxy, control) = match source {
        Source::Desktop { .. } => (
            "请在应用中选择 TUN，配置里的路由选项不生效。",
            "本地混合代理始终只监听回环地址。",
            "应用单独管理本机控制接口。",
        ),
        #[cfg(feature = "mobile")]
        Source::Android => {
            if profile.groups.iter().any(|g| g.config.service_checks) {
                report.warnings.push("优化选路会通过节点检测 chatgpt.com 和 openai.com。使用手动 select 策略组可关闭定时测速。".into());
            } else if profile.groups.iter().any(|g| {
                g.config.url.as_deref() == Some("https://chatgpt.com/robots.txt")
                    && g.config.kind != "select"
            }) {
                report.warnings.push(
                    "此配置会通过节点检测 chatgpt.com。使用手动 select 策略组可关闭定时测速。"
                        .into(),
                );
            }
            if local.mode == crate::config::Mode::Direct {
                report
                    .warnings
                    .push("当前为全局直连模式，应用流量将绕过代理。".into());
            }
            if [
                "mixed-port",
                "port",
                "socks-port",
                "redir-port",
                "tproxy-port",
            ]
            .iter()
            .any(|field| raw.get(field).is_some())
            {
                report
                    .warnings
                    .push("Android 使用系统 VPN，不会开启配置中的本地代理端口。".into());
            }
            (
                "连接后由 Android 系统 VPN 接管所选应用。",
                "Android 不向局域网提供代理服务。",
                "Android 不启动外部控制接口。",
            )
        }
    };
    for (field, impact) in [
        ("script", "不会执行配置内的脚本。扩展规则不会自动生效。"),
        ("dns", "Fastway 使用自身的解析与 TUN 虚拟 DNS 设置。"),
        ("tun", tun),
        ("allow-lan", proxy),
        ("external-controller", control),
        ("geox-url", "不自动下载地理数据库，请核对本地数据。"),
        ("sniffer", "不会根据嗅探到的流量内容重写域名。"),
    ] {
        if raw.get(field).is_some() {
            report.warnings.push(format!("忽略 {field}。{impact}"));
        }
    }
    if !local.proxy_providers.is_empty() {
        report
            .warnings
            .push("订阅只提供节点，保留本地规则和策略组。离线检查不会下载订阅。".into());
    }
    let remote_rules = local
        .rule_providers
        .values()
        .filter(|p| p.is_remote())
        .count();
    if remote_rules > 0 {
        report.warnings.push(format!(
            "含 {remote_rules} 个远程规则集来源。连接后，内核将通过物理网络获取并定时更新被引用的列表。请确认来源可信。"
        ));
    }
    let unsupported: Vec<_> = local
        .proxies
        .iter()
        .enumerate()
        .filter(|(_, node)| !node.uses_local_identity() && Connector::from_node(node).is_err())
        .map(|(index, _)| index + 1)
        .collect();
    if !unsupported.is_empty() {
        let indices = unsupported
            .iter()
            .take(8)
            .map(usize::to_string)
            .collect::<Vec<_>>()
            .join("、");
        report.warnings.push(format!(
            "有 {} 个本地节点不可用。请检查第 {indices} 项的协议、传输和证书参数。",
            unsupported.len()
        ));
        if unsupported
            .iter()
            .any(|index| local.proxies[index - 1].kind == "ssr")
        {
            report.warnings.push(
                "请核对不可用 SSR 节点的加密方式、协议、混淆和对应参数。Fastway 不会自动更换认证或混淆方式。".into(),
            );
        }
    }
}

pub async fn check(path: &Path, assets: Option<&Path>, original: Option<&Path>) -> Result<()> {
    let directory = assets
        .or_else(|| path.parent())
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let mut report = Report::default();
    let result = inspect(&mut report, path, directory, original).await;
    if let Err(error) = &result {
        report.error.get_or_insert_with(|| explain(error));
    }
    println!("{}", serde_json::to_string(&report)?);
    result.map_err(|_| anyhow::anyhow!("configuration rejected"))
}
