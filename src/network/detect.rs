//! NetworkDetect trait 与跨平台实现

use std::net::Ipv4Addr;
use std::time::Duration;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// 网络检测相关错误
#[derive(Debug, Error)]
pub enum NetworkError {
    /// 子进程执行失败
    ///
    /// Display 内联原始错误（此前只挂在 `source` 链上，`{e}` 打日志时原因丢失）。
    #[error("网络探测命令 {command} 启动失败：{source}")]
    SubprocessFailed {
        /// 执行的系统命令。
        command: String,
        #[source]
        /// 底层错误原因。
        source: std::io::Error,
    },

    /// 子进程超时
    #[error("子进程超时: {command} ({timeout_secs}s)")]
    SubprocessTimeout {
        /// 执行的系统命令。
        command: String,
        /// 超时时间（秒）。
        timeout_secs: u64,
    },

    /// 解析系统命令输出失败
    ///
    /// Display 内联原始原因（非零退出码等），排障时不必再翻 `source` 链。
    #[error("解析网络探测命令 {command} 输出失败：{source}")]
    ParseFailed {
        /// 执行的系统命令。
        command: String,
        #[source]
        /// 底层错误原因。
        source: anyhow::Error,
    },

    /// 网络检测不支持当前平台
    #[error("网络检测不支持当前平台")]
    UnsupportedPlatform,

    /// 短 TTL 内缓存的近期失败（A21）：仅保留原始错误文案，避免瞬时故障期间
    /// 每个探测周期都重新 spawn 高开销子进程
    #[error("{0}")]
    CachedFailure(String),
}

/// 网络检测 trait：各平台提供具体实现
#[async_trait]
pub trait NetworkDetect: Send + Sync {
    /// 列出所有有效网络接口（已过滤 loopback / 无 IP / 虚拟接口）
    async fn list_interfaces(&self) -> Result<Vec<InterfaceInfo>, NetworkError>;

    /// 获取所有默认路由的网关 IP
    async fn default_gateways(&self) -> Result<Vec<Ipv4Addr>, NetworkError>;

    /// 获取当前连接的 WiFi SSID（无 WiFi 接口时返回 None）
    async fn current_ssid(&self) -> Result<Option<String>, NetworkError>;

    /// 读取 Wi-Fi 名称。由用户明确请求时，支持的系统可以发起授权。
    async fn probe_wifi(&self, _request_access: bool) -> Result<WifiProbe, NetworkError> {
        Ok(WifiProbe {
            ssid: self.current_ssid().await?,
            location_access: None,
        })
    }
}

/// 当前 Wi-Fi 名称及影响读取的定位授权状态。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WifiProbe {
    /// 当前连接的 Wi-Fi 名称。
    pub ssid: Option<String>,
    /// macOS 尚未获准读取 Wi-Fi 名称时的授权状态。
    pub location_access: Option<WifiLocationAccess>,
}

/// macOS Wi-Fi 名称读取所需的定位授权状态。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum WifiLocationAccess {
    /// 应用尚未获得授权，可以主动发起请求。
    Required,
    /// 已发起授权请求，等待用户处理系统弹窗。
    Requested,
    /// 系统未授权或禁用了定位服务。
    Denied,
}

/// 独立探测方案匹配所需的网关和 Wi-Fi 名称。一项失败时保留另一项结果。
pub async fn detect_profile_network(
    detector: &dyn NetworkDetect,
    request_wifi_access: bool,
) -> Result<(Vec<Ipv4Addr>, WifiProbe), NetworkError> {
    let (gateways, wifi) = tokio::join!(
        detector.default_gateways(),
        detector.probe_wifi(request_wifi_access)
    );
    match (gateways, wifi) {
        (Ok(gateways), Ok(wifi)) => Ok((gateways, wifi)),
        (Err(error), Ok(wifi)) => {
            tracing::debug!(%error, "方案匹配未能读取网关");
            Ok((Vec::new(), wifi))
        }
        (Ok(gateways), Err(error)) => {
            tracing::debug!(%error, "方案匹配未能读取 Wi-Fi 名称");
            Ok((gateways, WifiProbe::default()))
        }
        (Err(error), Err(ssid_error)) => {
            tracing::debug!(%ssid_error, "方案匹配未能读取 Wi-Fi 名称");
            Err(error)
        }
    }
}

/// 单个网络接口信息
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct InterfaceInfo {
    /// 接口名称，如 "以太网"、"WLAN"
    pub name: String,
    /// IPv4 地址
    pub ipv4: Ipv4Addr,
    /// 网关 IP（可能没有）
    pub gateway: Option<Ipv4Addr>,
    /// 是否为 WiFi 接口（尽力推断）
    pub is_wifi: bool,
    /// WiFi SSID（仅 WiFi 接口）
    pub ssid: Option<String>,
    /// MAC 地址（规范化为小写冒号分隔 `aa:bb:cc:dd:ee:ff`；解析不出时为 None）。
    ///
    /// 与 ipv4 不同，MAC 缺失不影响接口本身的可用性——部分虚拟/隧道适配器
    /// 无物理地址，因此这里是 Option 而非让整个接口被过滤掉。
    pub mac: Option<String>,
}

/// 把各平台输出的 MAC 原文规范化为小写冒号分隔形式。
///
/// 三平台格式各异（Windows `00-1A-2B-3C-4D-5E`、Linux/macOS `00:1a:2b:...`），
/// 统一在此收口，消费方（直连脚本 `ctx.local_mac`）无需再分辨平台。
/// 仅接受恰好 12 个十六进制字符（允许 `:`/`-`/`.`/空格分隔），其余一律拒绝——
/// 宽松匹配会把 `link/ether` 这类文本片段误当 MAC。
pub fn normalize_mac(raw: &str) -> Option<String> {
    let hex: String = raw
        .chars()
        .filter(|c| c.is_ascii_hexdigit())
        .collect::<String>()
        .to_ascii_lowercase();
    // 非分隔字符混入即拒绝，避免 "00-1A xyz" 之类被静默吞掉
    let only_separators = raw
        .chars()
        .all(|c| c.is_ascii_hexdigit() || matches!(c, ':' | '-' | '.' | ' ' | '\t'));
    if hex.len() != 12 || !only_separators {
        return None;
    }
    Some(
        (0..6)
            .map(|i| &hex[i * 2..i * 2 + 2])
            .collect::<Vec<_>>()
            .join(":"),
    )
}

/// 从一行中提取「关键字后的首个字段」作为 MAC 候选。
///
/// Linux `ip addr`（`link/ether 00:1a:2b:3c:4d:5e brd ...`）与 macOS `ifconfig`
/// （`ether 00:1a:2b:3c:4d:5e`）均为此形态。不能用「取最后一个冒号之后」的办法：
/// 这两个值本身就含冒号，会切到 `ff` 这类尾段。
fn extract_mac_after_keyword(line: &str, keyword: &str) -> Option<String> {
    let mut tokens = line.split_whitespace();
    while let Some(token) = tokens.next() {
        if token == keyword {
            return tokens.next().and_then(normalize_mac);
        }
    }
    None
}

/// 从一行「标签: 值」中提取 MAC（Windows `ipconfig` 的 `物理地址 . . . : 00-1A-...`）。
///
/// 取最后一个冒号之后：标签本身含冒号（中英文均如此），且 Windows 的 MAC 用
/// 连字符分隔，值内无冒号，故最后一个冒号即标签与值的分界。
fn extract_mac_after_colon(line: &str) -> Option<String> {
    let idx = line.rfind(':')?;
    let token = line[idx + 1..].split_whitespace().next()?;
    normalize_mac(token)
}

/// 执行系统命令并返回 stdout，带超时
async fn run_command(program: &str, args: &[&str]) -> Result<String, NetworkError> {
    let timeout = Duration::from_secs(SUBPROCESS_TIMEOUT_SECS);
    let start = std::time::Instant::now();
    let mut cmd = tokio::process::Command::new(program);
    cmd.args(args)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        // 超时丢弃 future 后显式杀子进程，防 ipconfig/route/netsh 残留堆积
        .kill_on_drop(true);
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let fut = cmd.output();
    let output = tokio::time::timeout(timeout, fut)
        .await
        .map_err(|_| {
            // 网络探测失败默认对上层表现为空结果，留 debug 便于区分「命令异常」与「真无网络」
            tracing::debug!(
                command = program,
                elapsed_ms = start.elapsed().as_millis() as u64,
                "网络探测命令执行超时"
            );
            NetworkError::SubprocessTimeout {
                command: program.to_string(),
                timeout_secs: SUBPROCESS_TIMEOUT_SECS,
            }
        })?
        .map_err(|source| {
            tracing::debug!(
                command = program,
                elapsed_ms = start.elapsed().as_millis() as u64,
                error = %source,
                "网络探测命令启动失败"
            );
            NetworkError::SubprocessFailed {
                command: program.to_string(),
                source,
            }
        })?;
    if !output.status.success() {
        tracing::debug!(
            command = program,
            elapsed_ms = start.elapsed().as_millis() as u64,
            exit_code = ?output.status.code(),
            "网络探测命令非零退出"
        );
        return Err(NetworkError::ParseFailed {
            command: program.to_string(),
            source: anyhow::anyhow!(
                "命令以非零退出码 {:?} 结束，无可用输出",
                output.status.code()
            ),
        });
    }
    Ok(decode_console_output(&output.stdout))
}

/// 解码控制台命令输出：优先 UTF-8，失败则按 GBK（中文 Windows 默认代码页 936）解码。
///
/// Windows 上 `ipconfig`、`route` 等命令的输出编码取决于控制台代码页：
/// - 代码页 65001 (UTF-8)：输出为 UTF-8，`from_utf8` 可直接解析
/// - 代码页 936 (GBK)：输出为 GBK，`from_utf8` 会将中文乱码化
///
/// 用 GBK 兜底解码保证中文标签（如"适配器"、"IPv4 地址"）能被正确解析。
fn decode_console_output(bytes: &[u8]) -> String {
    match std::str::from_utf8(bytes) {
        Ok(s) => s.to_string(),
        Err(_) => encoding_rs::GBK
            .decode_without_bom_handling(bytes)
            .0
            .into_owned(),
    }
}

/// 解析 `ipconfig /all` 输出，提取各网络接口信息（过滤 loopback / 无 IP / 虚拟接口）
fn parse_ipconfig(text: &str) -> Vec<InterfaceInfo> {
    let mut result = Vec::new();
    let mut current = String::new();
    // 块首标题行（块内重检会在多语言/异常格式下错覆盖接口名，故只在此处记录）
    let mut current_header = String::new();
    let mut in_block = false;
    for line in text.lines() {
        let trimmed = line.trim();
        // 适配器标题行：形如 “以太网适配器 以太网:” / “Wireless LAN adapter WLAN:”
        let is_header = (trimmed.contains("适配器")
            || trimmed.to_ascii_lowercase().contains("adapter"))
            && trimmed.ends_with(':');
        if is_header {
            if in_block
                && !current.is_empty()
                && let Some(info) = parse_adapter_block(&current_header, &current)
            {
                result.push(info);
            }
            current.clear();
            current_header = trimmed.to_string();
            in_block = true;
        }
        if in_block {
            current.push_str(line);
            current.push('\n');
        }
    }
    if in_block
        && !current.is_empty()
        && let Some(info) = parse_adapter_block(&current_header, &current)
    {
        result.push(info);
    }
    result
}

/// 从单个适配器块解析出 InterfaceInfo（无有效 IPv4 时返回 None）
///
/// `header` 为块首标题行（由 [`parse_ipconfig`] 识别后传入），块内不再重检——
/// 描述行等恰好以"adapter/适配器 …:"结尾的内容此前会错覆盖接口名。
fn parse_adapter_block(header: &str, block: &str) -> Option<InterfaceInfo> {
    let mut ipv4: Option<Ipv4Addr> = None;
    let mut gateway: Option<Ipv4Addr> = None;
    let mut mac: Option<String> = None;
    let mut media_disconnected = false;
    // 「网关续行窗口」：IPv6 与 IPv4 网关各占一行时，ipconfig 把 IPv4 网关放在
    // 标签行的**下一行续行**（行首无标签冒号，只有缩进 + 值）。DNS 服务器也有
    // 同款续行（如 223.5.5.5 独占一行），因此续行只认「紧跟网关标签行、
    // 无冒号、值恰好是 IPv4」的行——窗口在任意其它带标签的行处关闭。
    let mut gateway_continuation = false;
    for line in block.lines() {
        let trimmed = line.trim();
        // 已断开的适配器（"媒体状态: 已断开" / "Media State: Media disconnected"）
        if (trimmed.contains("媒体状态") || trimmed.to_ascii_lowercase().contains("media state"))
            && (trimmed.contains("已断开")
                || trimmed.to_ascii_lowercase().contains("media disconnected"))
        {
            media_disconnected = true;
        }
        // IPv4 地址（中英文标签兼容）
        if trimmed.contains("IPv4 地址") || trimmed.contains("IPv4 Address") {
            gateway_continuation = false;
            if let Some(ip) = extract_ipv4(trimmed) {
                ipv4 = Some(ip);
            }
            continue;
        }
        // 物理地址（中英文标签兼容）
        if trimmed.contains("物理地址") || trimmed.contains("Physical Address") {
            gateway_continuation = false;
            if let Some(parsed) = extract_mac_after_colon(trimmed) {
                mac = Some(parsed);
            }
            continue;
        }
        // 默认网关（中英文标签兼容）
        if trimmed.contains("默认网关") || trimmed.contains("Default Gateway") {
            gateway_continuation = true;
            // 标签行自身的值若已是 IPv4（无 IPv6 网关共存时）直接采用；存在
            // IPv6 网关时这里解析失败（值为 fe80::…%16），交给下面的续行
            if let Some(parsed) = extract_ipv4(trimmed) {
                gateway = Some(parsed);
                gateway_continuation = false;
            }
            continue;
        }
        // 网关续行：仅当窗口开启、行内无冒号（无标签）、值恰为 IPv4 时命中。
        // 已有 IPv4 网关（标签行直接给出）时不再覆盖。
        if gateway_continuation && !trimmed.contains(':') && !trimmed.is_empty() {
            if gateway.is_none()
                && let Ok(ip) = trimmed.parse::<Ipv4Addr>()
            {
                gateway = Some(ip);
            }
            gateway_continuation = false;
            continue;
        }
        // 其它带标签/空行关闭续行窗口
        gateway_continuation = false;
    }
    if media_disconnected {
        return None;
    }
    let name = adapter_name(header);
    // 虚拟网卡特征统一查 interfaces::is_excluded 的单一权威表（A3）：
    // 原 detect.rs 私有的 7 条 is_virtual_interface 已并入该表
    if name.is_empty() || crate::network::interfaces::is_excluded(&name) {
        return None;
    }
    let ipv4 = ipv4?;
    // 过滤回环地址
    if ipv4 == Ipv4Addr::LOCALHOST {
        return None;
    }
    let is_wifi = {
        let n = name.to_ascii_lowercase();
        n.contains("wlan") || n.contains("wi-fi") || block.contains("无线")
    };
    Some(InterfaceInfo {
        name,
        ipv4,
        gateway,
        is_wifi,
        ssid: None,
        mac,
    })
}

/// 从一行文本中提取冒号后的 IPv4 地址（忽略 (首选)/(Preferred) 后缀）
fn extract_ipv4(line: &str) -> Option<Ipv4Addr> {
    let value = line.rfind(':')?;
    let v = line[value + 1..].trim();
    if v.is_empty() {
        return None;
    }
    // 截去括号及之后的说明文字
    let ip_str = v.split(['(', '（']).next()?.trim();
    ip_str.parse::<Ipv4Addr>().ok()
}

/// 从适配器标题行提取接口名（去掉 “适配器 ” / “adapter ” 前缀与结尾冒号）
fn adapter_name(header: &str) -> String {
    let h = header.trim_end_matches(':').trim();
    if let Some(idx) = h.rfind("适配器 ") {
        h[idx + "适配器 ".len()..].trim().to_string()
    } else if let Some(idx) = h.to_ascii_lowercase().rfind("adapter ") {
        h[idx + "adapter ".len()..].trim().to_string()
    } else {
        h.to_string()
    }
}

/// 解析 `netsh wlan show interfaces` 输出，提取首个有效的 WiFi SSID（无则 None）
///
/// 健壮性要点：
/// - 仅匹配以 `SSID` 为字段键的行（其后必须紧跟空白/数字/冒号），避免误命中其它文本
/// - 以第一个冒号为键值分隔符，取其后的全部内容（SSID 本身可含冒号）
/// - 跳过空值（未连接或字段缺失）
fn parse_netsh_ssid(text: &str) -> Option<String> {
    for line in text.lines() {
        let line = line.trim();
        // 非 SSID 字段键的行直接跳过
        let rest = match line.strip_prefix("SSID") {
            Some(r) => r,
            None => continue,
        };
        // 字段键后必须是空白、数字或冒号（如 "SSID" / "SSID 5" / "SSID :"）
        if !rest.starts_with(|c: char| c.is_whitespace() || c.is_ascii_digit() || c == ':') {
            continue;
        }
        let idx = match rest.find(':') {
            Some(i) => i,
            None => continue,
        };
        let ssid = rest[idx + 1..].trim();
        if !ssid.is_empty() {
            return Some(decode_netsh_ssid_hex(ssid));
        }
    }
    None
}

/// 还原 netsh 对非 ASCII SSID 的 hex 转义输出
///
/// `netsh wlan show interfaces` 在 SSID 含非 ASCII 字符时会把整个 SSID 输出为
/// hex 字符串（UTF-8 字节序列，如 "4369616C6C6FEFBD9E..." → "Ciallo～..."），
/// 原样透传会导致 Profile 的 wifi_ssid 匹配永远失败。仅当字符串为偶数长度的
/// 合法 hex、可解码为 UTF-8、且解码结果含非 ASCII 可打印字符时才还原，避免把
/// 名字恰好是 hex 形态的普通 SSID（如 "12345678"、"41424344"）误转换。
fn decode_netsh_ssid_hex(ssid: &str) -> String {
    let looks_hex = ssid.len() >= 8
        && ssid.len().is_multiple_of(2)
        && ssid.bytes().all(|b| b.is_ascii_hexdigit());
    if !looks_hex {
        return ssid.to_string();
    }
    let bytes: Vec<u8> = match (0..ssid.len() / 2)
        .map(|i| u8::from_str_radix(&ssid[i * 2..i * 2 + 2], 16))
        .collect::<Result<Vec<u8>, _>>()
    {
        Ok(b) => b,
        Err(_) => return ssid.to_string(),
    };
    let decoded = match String::from_utf8(bytes) {
        Ok(d) => d,
        Err(_) => return ssid.to_string(),
    };
    let has_non_ascii = !decoded.is_ascii();
    let all_printable = decoded.chars().all(|c| !c.is_control());
    if has_non_ascii && all_printable {
        decoded
    } else {
        ssid.to_string()
    }
}

/// Windows 网络检测器
pub struct WindowsDetect;

#[async_trait]
impl NetworkDetect for WindowsDetect {
    async fn list_interfaces(&self) -> Result<Vec<InterfaceInfo>, NetworkError> {
        let out = run_command("ipconfig", &["/all"]).await?;
        // 解析后兜底过滤：排除虚拟/回环/链路本地/未指定地址
        Ok(crate::network::interfaces::filter_interfaces(
            parse_ipconfig(&out),
        ))
    }

    async fn default_gateways(&self) -> Result<Vec<Ipv4Addr>, NetworkError> {
        let out = run_command("route", &["print", "0.0.0.0"]).await?;
        let mut gateways = Vec::new();
        // route print 会同时输出「活动路由」与「持久路由」两段，同一网关可能
        // 重复出现；保序去重，避免消费方对列表语义产生歧义
        let mut seen = std::collections::HashSet::new();
        for line in out.lines() {
            let cols: Vec<&str> = line.split_whitespace().collect();
            // 0.0.0.0 行：第一列是目标网络，第二列是网关
            if cols.len() >= 3
                && cols[0] == "0.0.0.0"
                && let Ok(ip) = cols[2].parse::<Ipv4Addr>()
                && seen.insert(ip)
            {
                gateways.push(ip);
            }
        }
        Ok(gateways)
    }

    async fn current_ssid(&self) -> Result<Option<String>, NetworkError> {
        match run_command("netsh", &["wlan", "show", "interfaces"]).await {
            Ok(out) => Ok(parse_netsh_ssid(&out)),
            Err(e) => {
                // 命令失败（无无线网卡等）与「已连接但无 SSID」不同，留 debug 区分
                tracing::debug!(
                    command = "netsh wlan show interfaces",
                    error = %e,
                    "查询 WiFi SSID 的命令执行失败，视为无 WiFi"
                );
                Ok(None)
            }
        }
    }
}

/// Linux 虚拟接口前缀
const LINUX_VIRTUAL_PREFIXES: &[&str] = &[
    "docker", "veth", "br-", "virbr", "tun", "tap", "lo", "bond", "dummy",
];

/// Linux 网络检测器
pub struct LinuxDetect;

#[async_trait]
impl NetworkDetect for LinuxDetect {
    async fn list_interfaces(&self) -> Result<Vec<InterfaceInfo>, NetworkError> {
        let out = run_command("ip", &["addr", "show"]).await?;
        // 解析后兜底过滤：排除虚拟/回环/链路本地/未指定地址
        let mut interfaces = crate::network::interfaces::filter_interfaces(parse_ip_addr(&out));
        // 路由器常同时有 LAN 与 WAN，接口枚举顺序不能代表认证出口。
        match run_command("ip", &["route", "show", "default"]).await {
            Ok(routes) => prioritize_linux_default_route(&mut interfaces, &routes),
            Err(error) => tracing::debug!(%error, "无法关联默认路由，保留接口枚举顺序"),
        }
        Ok(interfaces)
    }

    async fn default_gateways(&self) -> Result<Vec<Ipv4Addr>, NetworkError> {
        let out = run_command("ip", &["route", "show", "default"]).await?;
        let mut gateways = Vec::new();
        for line in out.lines() {
            let mut parts = line.split_whitespace();
            if parts.next() == Some("default")
                && parts.next() == Some("via")
                && let Some(gw) = parts.next()
                && let Ok(ip) = gw.parse::<Ipv4Addr>()
            {
                gateways.push(ip);
            }
        }
        Ok(gateways)
    }

    async fn current_ssid(&self) -> Result<Option<String>, NetworkError> {
        match run_command("iwgetid", &["-r"]).await {
            Ok(out) => {
                let ssid = out.trim();
                if ssid.is_empty() {
                    Ok(None)
                } else {
                    Ok(Some(ssid.to_string()))
                }
            }
            Err(e) => {
                // iwgetid 缺失/无权限等命令级失败与「未连接」不同，留 debug 区分
                tracing::debug!(
                    command = "iwgetid -r",
                    error = %e,
                    "查询 WiFi SSID 的命令执行失败，视为无 WiFi"
                );
                Ok(None)
            }
        }
    }
}

/// macOS 网络检测器
pub struct MacosDetect;

#[async_trait]
impl NetworkDetect for MacosDetect {
    async fn list_interfaces(&self) -> Result<Vec<InterfaceInfo>, NetworkError> {
        let out = run_command("ifconfig", &[]).await?;
        // 解析后兜底过滤：排除虚拟/回环/链路本地/未指定地址
        Ok(crate::network::interfaces::filter_interfaces(
            parse_ifconfig(&out),
        ))
    }

    async fn default_gateways(&self) -> Result<Vec<Ipv4Addr>, NetworkError> {
        let out = run_command("route", &["-n", "get", "default"]).await?;
        for line in out.lines() {
            let line = line.trim();
            if let Some(rest) = line.strip_prefix("gateway:") {
                let gw = rest.trim();
                if let Ok(ip) = gw.parse::<Ipv4Addr>() {
                    return Ok(vec![ip]);
                }
            }
        }
        Ok(Vec::new())
    }

    async fn current_ssid(&self) -> Result<Option<String>, NetworkError> {
        Ok(self.probe_wifi(false).await?.ssid)
    }

    #[cfg(target_os = "macos")]
    async fn probe_wifi(&self, request_access: bool) -> Result<WifiProbe, NetworkError> {
        let result = super::macos_wifi::probe(request_access).await;
        if result.ssid.is_some() || result.location_access.is_some() {
            return Ok(result);
        }
        Ok(WifiProbe {
            ssid: legacy_macos_ssid().await?,
            location_access: None,
        })
    }

    #[cfg(not(target_os = "macos"))]
    async fn probe_wifi(&self, _request_access: bool) -> Result<WifiProbe, NetworkError> {
        Ok(WifiProbe::default())
    }
}

#[cfg(target_os = "macos")]
async fn legacy_macos_ssid() -> Result<Option<String>, NetworkError> {
    // 先获取 WiFi 设备名（通常为 en0 或 en1）
    let hw_out = match run_command("networksetup", &["-listallhardwareports"]).await {
        Ok(o) => o,
        Err(e) => {
            tracing::debug!(
                command = "networksetup -listallhardwareports",
                error = %e,
                "查询 WiFi 硬件端口的命令执行失败，视为无 WiFi"
            );
            return Ok(None);
        }
    };
    let mut wifi_device: Option<String> = None;
    let mut lines = hw_out.lines().peekable();
    while let Some(line) = lines.next() {
        if matches!(
            line.trim(),
            "Hardware Port: Wi-Fi" | "Hardware Port: AirPort"
        ) {
            // 下一行是 Device: enX
            if let Some(dev_line) = lines.next()
                && let Some(rest) = dev_line.trim().strip_prefix("Device:")
            {
                wifi_device = Some(rest.trim().to_string());
                break;
            }
        }
    }
    let device = match wifi_device {
        Some(d) => d,
        None => return Ok(None),
    };
    // 获取当前 WiFi 网络
    match run_command("networksetup", &["-getairportnetwork", &device]).await {
        Ok(out) => Ok(parse_macos_wifi_ssid(&out)),
        Err(e) => {
            tracing::debug!(
                command = "networksetup -getairportnetwork",
                device = %device,
                error = %e,
                "查询当前 WiFi 网络的命令执行失败，视为无 WiFi"
            );
            Ok(None)
        }
    }
}

/// 读取 macOS 系统命令返回的真实 Wi-Fi 名称，过滤权限遮盖值。
#[cfg(any(target_os = "macos", test))]
fn parse_macos_wifi_ssid(output: &str) -> Option<String> {
    let ssid = output.lines().find_map(|line| {
        line.trim()
            .strip_prefix("Current Wi-Fi Network:")
            .map(str::trim)
    })?;
    (!ssid.is_empty() && ssid != "<redacted>" && ssid != "<hidden>").then(|| ssid.to_owned())
}

/// 解析 `inet ` 行提取出的 IP 段为非环回 IPv4：解析失败或为 127.0.0.1 时返回 None，
/// 调用方据此保持 current_ipv4 不变（不覆盖同接口此前已解析出的有效地址）
fn parse_inet_ipv4(ip_part: &str) -> Option<Ipv4Addr> {
    let ip = ip_part.parse::<Ipv4Addr>().ok()?;
    (ip != Ipv4Addr::LOCALHOST).then_some(ip)
}

/// 将默认路由出口排在首位，并填充对应网关；兼容 PPP 无 via 的默认路由。
fn prioritize_linux_default_route(interfaces: &mut [InterfaceInfo], text: &str) {
    let mut routes = Vec::new();
    for line in text.lines() {
        let parts: Vec<_> = line.split_whitespace().collect();
        if parts.first() != Some(&"default") {
            continue;
        }
        let value = |key| {
            parts
                .windows(2)
                .find(|pair| pair[0] == key)
                .map(|pair| pair[1])
        };
        if let Some(device) = value("dev") {
            let gateway = value("via").and_then(|value| value.parse::<Ipv4Addr>().ok());
            let metric = value("metric")
                .and_then(|value| value.parse::<u32>().ok())
                .unwrap_or(0);
            routes.push((device, gateway, metric));
        }
    }
    routes.sort_by_key(|route| route.2);
    // 只标记最优默认出口；备选路由的 via 不能使选卡逻辑跳过无 via 的 PPP 出口。
    if let Some(primary) = routes
        .iter()
        .find(|route| interfaces.iter().any(|interface| route.0 == interface.name))
    {
        for interface in interfaces.iter_mut() {
            interface.gateway = if primary.0 == interface.name {
                primary.1
            } else {
                None
            };
        }
    }
    interfaces.sort_by_key(|interface| {
        routes
            .iter()
            .position(|route| route.0 == interface.name)
            .unwrap_or(usize::MAX)
    });
}

/// 解析 `ip addr show` 输出（Linux），提取各网络接口信息
fn parse_ip_addr(text: &str) -> Vec<InterfaceInfo> {
    let mut result = Vec::new();
    let mut current_name = String::new();
    let mut current_ipv4: Option<Ipv4Addr> = None;
    let mut current_mac: Option<String> = None;
    let mut current_is_up = false;
    let mut in_block = false;

    for line in text.lines() {
        // 接口标题行: "2: eth0: <BROADCAST,MULTICAST,UP,LOWER_UP> ..."。
        // 序号可为多位数字（接口数 ≥10 时出现 "10:"、"255:"），原先
        // strip_prefix(is_ascii_digit) 只剥一个数字，"10: eth0:" 无法识别且
        // 其 inet 行被并入上一个接口（G10）。改为按首个冒号切分，校验冒号
        // 前段非空且全为数字才认定是标题行。
        let header_rest = line
            .split_once(':')
            .filter(|(idx, _)| !idx.is_empty() && idx.bytes().all(|b| b.is_ascii_digit()));
        if let Some((_, rest)) = header_rest {
            // 提取接口名（去掉第二个冒号后的标志位与 @ifindex 后缀）
            let name = rest
                .split(':')
                .next()
                .unwrap_or("")
                .split('@')
                .next()
                .unwrap_or("")
                .trim();
            // 保存上一个接口
            if in_block
                && let Some(ipv4) = current_ipv4
                && !is_linux_virtual(&current_name)
                && current_is_up
            {
                let is_wifi = current_name.starts_with("wl");
                result.push(InterfaceInfo {
                    name: current_name.clone(),
                    ipv4,
                    gateway: None,
                    is_wifi,
                    ssid: None,
                    mac: current_mac.clone(),
                });
            }
            current_name = name.to_string();
            current_ipv4 = None;
            current_mac = None;
            current_is_up = line
                .split_once('<')
                .and_then(|(_, tail)| tail.split_once('>'))
                .map(|(flags, _)| flags.split(',').any(|flag| flag.trim() == "UP"))
                .unwrap_or(false);
            in_block = true;
        }
        if !in_block {
            continue;
        }
        // IPv4 行: "    inet 192.168.1.100/24 brd 192.168.1.255 scope global eth0"
        // Linux `ip` 输出为 CIDR 记法，取 '/' 前段
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("inet ")
            && let Some(ip_part) = rest.split('/').next()
            && let Some(ip) = parse_inet_ipv4(ip_part)
        {
            current_ipv4 = Some(ip);
        }
        // MAC 行: "    link/ether 00:1a:2b:3c:4d:5e brd ff:ff:ff:ff:ff:ff"
        if trimmed.starts_with("link/ether")
            && let Some(mac) = extract_mac_after_keyword(trimmed, "link/ether")
        {
            current_mac = Some(mac);
        }
    }
    // 最后一个接口
    if in_block
        && let Some(ipv4) = current_ipv4
        && !is_linux_virtual(&current_name)
        && current_is_up
    {
        let is_wifi = current_name.starts_with("wl");
        result.push(InterfaceInfo {
            name: current_name,
            ipv4,
            gateway: None,
            is_wifi,
            ssid: None,
            mac: current_mac,
        });
    }
    result
}

/// Linux 虚拟接口判断
fn is_linux_virtual(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    LINUX_VIRTUAL_PREFIXES.iter().any(|p| n.starts_with(p))
}

/// 解析 `ifconfig` 输出（macOS），提取各网络接口信息
fn parse_ifconfig(text: &str) -> Vec<InterfaceInfo> {
    let mut result = Vec::new();
    let mut current_name = String::new();
    let mut current_ipv4: Option<Ipv4Addr> = None;
    let mut current_mac: Option<String> = None;
    let mut current_is_up = false;
    let mut in_block = false;

    for line in text.lines() {
        // 接口标题行: "en0: flags=8863<UP,BROADCAST,SMART,RUNNING,SIMPLEX,MULTICAST> mtu 1500"
        if !line.starts_with(' ') && !line.is_empty() && line.contains("flags=") {
            // 保存上一个接口
            if in_block
                && let Some(ipv4) = current_ipv4
                && !is_macos_virtual(&current_name)
                && current_is_up
            {
                let is_wifi = current_name == "en0" || current_name == "en1";
                result.push(InterfaceInfo {
                    name: current_name.clone(),
                    ipv4,
                    gateway: None,
                    is_wifi,
                    ssid: None,
                    mac: current_mac.clone(),
                });
            }
            current_name = line.split(':').next().unwrap_or("").trim().to_string();
            current_ipv4 = None;
            current_mac = None;
            current_is_up = line.contains("UP");
            in_block = true;
            continue;
        }
        if !in_block {
            continue;
        }
        // IPv4 行: "	inet 192.168.1.100 netmask 0xffffff00 broadcast 192.168.1.255"
        // macOS `ifconfig` 输出以空白分隔，取首个字段
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("inet ")
            && let Some(ip_part) = rest.split_whitespace().next()
            && let Some(ip) = parse_inet_ipv4(ip_part)
        {
            current_ipv4 = Some(ip);
        }
        // MAC 行: "	ether 00:1a:2b:3c:4d:5e"
        if trimmed.starts_with("ether ")
            && let Some(mac) = extract_mac_after_keyword(trimmed, "ether")
        {
            current_mac = Some(mac);
        }
    }
    // 最后一个接口
    if in_block
        && let Some(ipv4) = current_ipv4
        && !is_macos_virtual(&current_name)
        && current_is_up
    {
        let is_wifi = current_name == "en0" || current_name == "en1";
        result.push(InterfaceInfo {
            name: current_name,
            ipv4,
            gateway: None,
            is_wifi,
            ssid: None,
            mac: current_mac,
        });
    }
    result
}

/// macOS 虚拟接口判断
fn is_macos_virtual(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    n.starts_with("bridge")
        || n.starts_with("vboxnet")
        || n.starts_with("vmnet")
        || n == "lo0"
        || n.starts_with("utun")
        || n.starts_with("awdl")
}

/// 根据编译目标创建对应平台的检测器（外层套 30s TTL 缓存）
pub fn create_detector() -> std::sync::Arc<dyn NetworkDetect> {
    #[cfg(target_os = "windows")]
    {
        std::sync::Arc::new(CachingDetector::new(std::sync::Arc::new(WindowsDetect)))
    }
    #[cfg(target_os = "linux")]
    {
        std::sync::Arc::new(CachingDetector::new(std::sync::Arc::new(LinuxDetect)))
    }
    #[cfg(target_os = "macos")]
    {
        std::sync::Arc::new(CachingDetector::new(std::sync::Arc::new(MacosDetect)))
    }
    #[cfg(not(any(target_os = "windows", target_os = "linux", target_os = "macos")))]
    {
        std::sync::Arc::new(UnsupportedDetect)
    }
}

/// 未支持平台的占位检测器
pub struct UnsupportedDetect;

#[async_trait]
impl NetworkDetect for UnsupportedDetect {
    async fn list_interfaces(&self) -> Result<Vec<InterfaceInfo>, NetworkError> {
        Err(NetworkError::UnsupportedPlatform)
    }

    async fn default_gateways(&self) -> Result<Vec<Ipv4Addr>, NetworkError> {
        Err(NetworkError::UnsupportedPlatform)
    }

    async fn current_ssid(&self) -> Result<Option<String>, NetworkError> {
        Err(NetworkError::UnsupportedPlatform)
    }
}

/// 系统命令超时（秒）
pub const SUBPROCESS_TIMEOUT_SECS: u64 = 10;

/// 网卡枚举缓存 TTL（秒）：避免每次探测周期 / Web 请求都新起 ipconfig/netsh/route 子进程
const DETECT_CACHE_TTL_SECS: u64 = 30;

/// 失败结果缓存 TTL（秒）：错误只缓存短时间，瞬时故障恢复后尽快允许重试（A21）
const DETECT_ERROR_CACHE_TTL_SECS: u64 = 5;

/// 单项缓存条目
struct Cached<V> {
    fetched_at: std::time::Instant,
    value: V,
}

/// 单项缓存槽：成功/失败结果均可缓存（A21），错误以文案暂存、命中时还原
type DetectCacheSlot<V> = std::sync::Mutex<Option<Cached<Result<V, String>>>>;

/// 带 30s TTL 的网络检测器包装（7.3）
///
/// `list_interfaces` / `default_gateways` / `current_ssid` 各自缓存，TTL 内直接返回缓存，
/// 避免 monitor 每探测周期 + 每个探测请求都重新 spawn
/// ipconfig、netsh、route 子进程（各 10s 超时，开销大）。
/// 失败结果也缓存（A21）：成功 30s、失败 5s 短 TTL，错误文案经
/// [`NetworkError::CachedFailure`] 还原。
pub(crate) struct CachingDetector {
    inner: std::sync::Arc<dyn NetworkDetect>,
    interfaces: DetectCacheSlot<Vec<InterfaceInfo>>,
    gateways: DetectCacheSlot<Vec<Ipv4Addr>>,
    wifi: DetectCacheSlot<WifiProbe>,
}

impl CachingDetector {
    fn new(inner: std::sync::Arc<dyn NetworkDetect>) -> Self {
        Self {
            inner,
            interfaces: std::sync::Mutex::new(None),
            gateways: std::sync::Mutex::new(None),
            wifi: std::sync::Mutex::new(None),
        }
    }

    /// 读缓存：未过期则返回 Some（克隆值），否则返回 None（触发重新探测）
    ///
    /// 成功结果走 [`DETECT_CACHE_TTL_SECS`]，失败结果走 [`DETECT_ERROR_CACHE_TTL_SECS`]
    /// 短 TTL（A21）：失败也缓存可挡住瞬时故障期的高频重试，短 TTL 保证故障恢复
    /// 后尽快自愈。
    fn fresh<T: Clone>(entry: &DetectCacheSlot<T>) -> Option<Result<T, String>> {
        let guard = entry.lock().unwrap_or_else(|e| e.into_inner());
        let cached = guard.as_ref()?;
        let ttl = if cached.value.is_ok() {
            DETECT_CACHE_TTL_SECS
        } else {
            DETECT_ERROR_CACHE_TTL_SECS
        };
        (cached.fetched_at.elapsed().as_secs() < ttl).then(|| cached.value.clone())
    }

    /// 写缓存
    fn store<T>(target: &std::sync::Mutex<Option<Cached<T>>>, value: T) {
        let mut guard = target.lock().unwrap_or_else(|e| e.into_inner());
        *guard = Some(Cached {
            fetched_at: std::time::Instant::now(),
            value,
        });
    }
}

#[async_trait]
impl NetworkDetect for CachingDetector {
    async fn list_interfaces(&self) -> Result<Vec<InterfaceInfo>, NetworkError> {
        if let Some(cached) = Self::fresh(&self.interfaces) {
            return cached.map_err(NetworkError::CachedFailure);
        }
        match self.inner.list_interfaces().await {
            Ok(value) => {
                Self::store(&self.interfaces, Ok(value.clone()));
                Ok(value)
            }
            Err(error) => {
                Self::store(&self.interfaces, Err(error.to_string()));
                Err(error)
            }
        }
    }

    async fn default_gateways(&self) -> Result<Vec<Ipv4Addr>, NetworkError> {
        if let Some(cached) = Self::fresh(&self.gateways) {
            return cached.map_err(NetworkError::CachedFailure);
        }
        match self.inner.default_gateways().await {
            Ok(value) => {
                Self::store(&self.gateways, Ok(value.clone()));
                Ok(value)
            }
            Err(error) => {
                Self::store(&self.gateways, Err(error.to_string()));
                Err(error)
            }
        }
    }

    async fn current_ssid(&self) -> Result<Option<String>, NetworkError> {
        Ok(self.probe_wifi(false).await?.ssid)
    }

    async fn probe_wifi(&self, request_access: bool) -> Result<WifiProbe, NetworkError> {
        if request_access {
            return self.inner.probe_wifi(true).await;
        }
        if let Some(cached) = Self::fresh(&self.wifi) {
            return cached.map_err(NetworkError::CachedFailure);
        }
        match self.inner.probe_wifi(false).await {
            Ok(value) => {
                Self::store(&self.wifi, Ok(value.clone()));
                Ok(value)
            }
            Err(error) => {
                Self::store(&self.wifi, Err(error.to_string()));
                Err(error)
            }
        }
    }
}

#[cfg(test)]
#[path = "detect_tests.rs"]
mod tests;
