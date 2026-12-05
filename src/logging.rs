//! 日志子系统：初始化、动态级别热更新、WebSocket 广播层与日志条目类型
//!
//! 从 launcher.rs 迁出（A-1）。核心改进：广播层由「fmt 层格式化文本 →
//! 正则反解析」改为真正的 `Layer` 实现——`on_event` 直接从 metadata 与
//! 字段 visitor 构造 [`LogEntry`]，消除时间戳伪造（原实现取 chrono::now
//! 而非事件时间）、非标准行静默降级 INFO 这一类正确性缺陷，且每条日志
//! 省一次序列化 + 解析。

use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, SystemTime};

use arc_swap::ArcSwap;

use serde::Serialize;
use tracing::Subscriber;
use tracing_subscriber::Layer;
use tracing_subscriber::fmt::time::FormatTime;
use tracing_subscriber::layer::Context;
use tracing_subscriber::prelude::*;

pub use tracing_appender::non_blocking::WorkerGuard;

/// 文件日志队列容量：槽位会预分配，4096 条兼顾常驻内存与短时日志突发。
const FILE_LOG_BUFFERED_LINES_LIMIT: usize = 4096;

/// 保留异步写入器的丢弃计数，避免队列满时丢日志却无法排查。
static FILE_LOG_ERROR_COUNTER: OnceLock<tracing_appender::non_blocking::ErrorCounter> =
    OnceLock::new();

/// 文件日志队列累计丢弃条数；文件日志关闭或尚未初始化时返回 0。
pub fn file_log_dropped_lines() -> usize {
    FILE_LOG_ERROR_COUNTER.get().map_or(
        0,
        tracing_appender::non_blocking::ErrorCounter::dropped_lines,
    )
}

/// 保持队列满时丢弃的既有语义，避免慢磁盘反向阻塞认证与调度线程。
fn build_file_log_writer<W: std::io::Write + Send + 'static>(
    writer: W,
) -> (tracing_appender::non_blocking::NonBlocking, WorkerGuard) {
    tracing_appender::non_blocking::NonBlockingBuilder::default()
        .buffered_lines_limit(FILE_LOG_BUFFERED_LINES_LIMIT)
        .lossy(true)
        .finish(writer)
}

/// WebSocket 日志条目（由内部事件推入广播通道，供 /ws/logs 订阅）
#[derive(Clone, Debug, Serialize)]
pub struct LogEntry {
    /// 全局单调递增序号（进程生命周期内唯一）
    ///
    /// 用途：前端 v-for 稳定 key（index key 在缓冲裁剪后导致整列表重建）、
    /// 实时日志去重（同毫秒同文案的两条日志不再被误判为重复）、
    /// 自动滚动触发依据（watch 长度在缓冲满员后不再变化）
    pub seq: u64,
    /// 日志级别（INFO/WARN/ERROR…）
    pub level: String,
    /// 日志消息
    pub message: String,
    /// ISO8601 时间戳
    pub timestamp: String,
    /// 日志来源（归一化后的短模块名，如 `launcher`/`scheduler`，由 tracing target 派生）
    #[serde(default)]
    pub source: String,
}

/// 日志序号发生器（全局单调递增）
static NEXT_LOG_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

impl LogEntry {
    /// 构造日志条目并分配单调序号（所有构造路径统一走此入口）
    pub fn new(level: String, message: String, timestamp: String, source: String) -> Self {
        Self {
            seq: NEXT_LOG_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            level,
            message,
            timestamp,
            source,
        }
    }
}

/// 将 tracing target 归一化为面向用户的粗粒度来源，供前端来源过滤与展示
///
/// 五大域映射（与前端 `LOG_SOURCE_LABELS` 一一对应，新增模块时两处同步维护）：
/// - 系统 `app`：应用骨架（launcher/container/tray/config/updater/web 及 crate 根）
/// - 认证 `auth`：网络与认证链路（engine/login/monitor/network）
/// - 任务 `task`：定时任务与通知（scheduler/tasks/notification/ai）
/// - 执行器 `worker`：Python 执行侧（bridge/environment/python_worker）
/// - 界面 `frontend`：前端日志回流（target 即 `frontend`）
///
/// 未识别的首段（第三方 crate，如 `hyper_util::client`）保留原样展示。
/// 文件日志 JSON 始终保留完整 target，本映射仅影响 WS 面板与历史接口的 source 字段。
pub fn normalize_source(target: &str) -> String {
    let t = target.trim();
    if t.is_empty() {
        return String::new();
    }
    // 去掉 crate 前缀 `campus_auth::`
    let rest = t.strip_prefix("campus_auth::").unwrap_or(t);
    let first = rest
        .split("::")
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    if first.is_empty() || first == "campus_auth" {
        // crate 根模块（target 恰好为 `campus_auth`）
        return "app".to_string();
    }
    match first.as_str() {
        "app" | "launcher" | "container" | "tray" | "config" | "updater" | "web" => "app",
        "engine" | "login" | "monitor" | "network" => "auth",
        "scheduler" | "tasks" | "notification" | "ai" => "task",
        "bridge" | "environment" | "python_worker" => "worker",
        "frontend" => "frontend",
        _ => first.as_str(),
    }
    .to_string()
}

// ============================================================
// 动态 filter（多 layer 共享，热更新）
// ============================================================

/// 自定义日志计时器：YYYY-MM-DD HH:MM:SS 本地时间
#[derive(Clone)]
struct LocalTimer;

impl FormatTime for LocalTimer {
    fn format_time(&self, w: &mut tracing_subscriber::fmt::format::Writer<'_>) -> std::fmt::Result {
        write!(w, "{}", chrono::Local::now().format("%Y-%m-%d %H:%M:%S"))
    }
}

/// 全局日志 filter（`SharedTargets` 让多个 layer 共享同一份可变配置，支持热更新）
static LOG_TARGETS: OnceLock<SharedTargets> = OnceLock::new();

/// 共享动态日志 filter：多 layer 共享同一份可变 `Targets`
///
/// `Targets` 是纯值类型：旧实现 `targets.clone().with_target(...)` 只修改被
/// 丢弃的副本（且各 layer 持有独立 filter 副本），热更新从不生效。
/// 此包装让三个 fmt layer 持有同一 `Arc<ArcSwap<Targets>>`，
/// `reload_log_level` 整体替换内部值即可对所有层即时生效。
/// 用 `ArcSwap` 而非 `Mutex`（A22）：`enabled`/`max_level_hint` 在每条日志
/// 事件上都会执行，`load()` 是无锁读，避免热路径上全局锁串行所有线程。
#[derive(Clone)]
struct SharedTargets(Arc<ArcSwap<tracing_subscriber::filter::Targets>>);

/// 构建动态 filter 规则：第三方库保持 WARN，本项目 target 指定级别
///
/// `python_worker` 是 Worker stderr 转发使用的 target（bridge/process.rs），与
/// `campus_auth`/`frontend` 同级对待——漏配会落到默认 WARN，Worker 的 INFO 及
/// 以下日志在控制台/文件/WS 三路同时丢失。`build` 与 `reload_log_level` 共用
/// 本函数，保证启动与热更新的规则永远一致。
fn build_targets(
    lf: tracing_subscriber::filter::LevelFilter,
) -> tracing_subscriber::filter::Targets {
    tracing_subscriber::filter::Targets::new()
        .with_default(tracing_subscriber::filter::LevelFilter::WARN)
        .with_target("campus_auth", lf)
        .with_target("frontend", lf)
        .with_target("python_worker", lf)
}

impl SharedTargets {
    /// 构造默认规则（见 `build_targets`）
    fn build(lf: tracing_subscriber::filter::LevelFilter) -> Self {
        Self::new(build_targets(lf))
    }

    fn new(targets: tracing_subscriber::filter::Targets) -> Self {
        Self(Arc::new(ArcSwap::from_pointee(targets)))
    }

    /// 热更新：整体替换内部 Targets（各层下次判定即读到新值）
    fn replace(&self, targets: tracing_subscriber::filter::Targets) {
        self.0.store(Arc::new(targets));
    }
}

impl<S> tracing_subscriber::layer::Filter<S> for SharedTargets {
    fn enabled(
        &self,
        metadata: &tracing::Metadata<'_>,
        cx: &tracing_subscriber::layer::Context<'_, S>,
    ) -> bool {
        // load() 返回的 Guard 在语句内存活，无锁读；UFCS 消歧：
        // Targets 同时实现了 Layer 与 Filter 两个 trait
        tracing_subscriber::layer::Filter::enabled(&**self.0.load(), metadata, cx)
    }

    fn callsite_enabled(
        &self,
        _metadata: &'static tracing::Metadata<'static>,
    ) -> tracing::subscriber::Interest {
        // filter 会动态变化，必须禁用 Interest 缓存：
        // 否则级别调整前判为 never 的 callsite 会被缓存结果永久拦截
        tracing::subscriber::Interest::sometimes()
    }

    fn max_level_hint(&self) -> Option<tracing::metadata::LevelFilter> {
        tracing_subscriber::layer::Filter::<()>::max_level_hint(&**self.0.load())
    }
}

/// 解析日志级别字符串（无效值回退 INFO 并告警）
pub(crate) fn parse_level(level: &str) -> tracing_subscriber::filter::LevelFilter {
    use tracing_subscriber::filter::LevelFilter;
    match level.to_ascii_uppercase().as_str() {
        "TRACE" => LevelFilter::TRACE,
        "DEBUG" => LevelFilter::DEBUG,
        "WARN" | "WARNING" => LevelFilter::WARN,
        "ERROR" => LevelFilter::ERROR,
        // 无效级别静默回退会让"配置了却不生效"无从排查，至少 warn 一次
        _ => {
            tracing::warn!(raw = %level, "无效的日志级别配置，回退 INFO");
            LevelFilter::INFO
        }
    }
}

/// 从已解析的 settings.json `Value` 一次性提取日志配置（级别 + 保留天数 + 文件开关）
///
/// 由 `launcher` 在单次文件读取后调用，避免启动期对同一文件三次读解析
///（启动字段 / 日志级别 / 保留天数各读一次的历史包袱）。缺失/非法时回退 INFO / 7 天 / 写文件。
pub(crate) fn logging_config_from_value(
    value: &serde_json::Value,
) -> (tracing_subscriber::filter::LevelFilter, u32, bool) {
    let level = value
        .get("global")
        .and_then(|g| g.get("logging"))
        .and_then(|l| l.get("level"))
        .and_then(|v| v.as_str())
        .map(parse_level)
        .unwrap_or(tracing_subscriber::filter::LevelFilter::INFO);
    let retention = value
        .get("global")
        .and_then(|g| g.get("logging"))
        .and_then(|l| l.get("retention_days"))
        .and_then(|v| v.as_u64())
        // u64 → u32 防回绕：直接 `as u32` 会把 2^32+n 截断成 n（如 4294967297 → 1），
        // 语义完全反转；超界值按"尽量长保留"饱和到 u32::MAX
        .map(|d| u32::try_from(d).unwrap_or(u32::MAX))
        .unwrap_or(7);
    let file_enabled = value
        .get("global")
        .and_then(|g| g.get("logging"))
        .and_then(|l| l.get("file_enabled"))
        .and_then(|v| v.as_bool())
        .unwrap_or(true);
    (level, retention, file_enabled)
}

/// 热更新全局日志级别（由 `set_log_level` 调用）
///
/// 项目 target 白名单与启动时保持一致（见 `build_targets`）。无效级别回退 INFO。
pub fn reload_log_level(level: &str) {
    let lf = parse_level(level);
    let Some(shared) = LOG_TARGETS.get() else {
        tracing::warn!(level = %level, "日志 filter 未初始化，忽略级别切换");
        return;
    };
    shared.replace(build_targets(lf));
    tracing::info!(level = %lf, "日志级别已热更新");
}

// ============================================================
// 文件保留清理
// ============================================================

/// 本次进程在一个日志文件内追加的范围。
#[derive(Clone)]
pub(crate) struct SessionLogFile {
    /// 写入目标路径。
    pub path: PathBuf,
    /// 本次进程开始写入的位置。
    pub start_offset: u64,
    /// 轮转前的文件长度，当前文件读到请求时的结尾。
    pub end_offset: Option<u64>,
}

// 按打开顺序记录仍存在的写入目标。末尾是当前文件，清理与轮转共享这把锁。
static SESSION_LOG_FILES: Mutex<Vec<SessionLogFile>> = Mutex::new(Vec::new());

/// 按日志正文使用的本地日期命名。写入交给现有的后台队列。
struct DailyLogWriter {
    dir: PathBuf,
    last_rotation_attempt: chrono::NaiveDate,
    file: File,
}

impl DailyLogWriter {
    fn open(dir: &Path, date: chrono::NaiveDate) -> io::Result<Self> {
        let mut files = SESSION_LOG_FILES.lock().unwrap_or_else(|e| e.into_inner());
        let path = dir.join(format!("app.log.{date}"));
        // 先排除已被清理的文件，避免同名文件重新创建后复用已失效的范围。
        files.retain(|entry| entry.path.is_file());
        let file = OpenOptions::new().create(true).append(true).open(&path)?;
        let start_offset = file.metadata()?.len();
        // 时间被调回时同一文件可能再次打开。记住每段的边界，以实际写入顺序读取。
        if let Some(entry) = files.last_mut().filter(|entry| entry.end_offset.is_none()) {
            let length =
                std::fs::metadata(&entry.path).map_or(entry.start_offset, |meta| meta.len());
            entry.end_offset = Some(length);
        }
        files.push(SessionLogFile {
            path,
            start_offset,
            end_offset: None,
        });
        Ok(Self {
            dir: dir.to_path_buf(),
            last_rotation_attempt: date,
            file,
        })
    }

    fn rotate(&mut self, date: chrono::NaiveDate) {
        if self.last_rotation_attempt == date {
            return;
        }
        // 新文件打不开时，继续写当前文件。次日再尝试，避免每条日志都触发相同的错误。
        self.last_rotation_attempt = date;
        match Self::open(&self.dir, date) {
            Ok(writer) => *self = writer,
            Err(error) => eprintln!("无法轮转日志文件: {error}"),
        }
    }
}

impl Write for DailyLogWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.rotate(chrono::Local::now().date_naive());
        self.file.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

/// 返回当前写入文件。文件日志未启用时，读取最近一次保留的日志文件。
pub(crate) fn latest_log_file(logs_dir: &Path) -> Option<PathBuf> {
    let files = SESSION_LOG_FILES.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(entry) = files
        .last()
        .filter(|entry| entry.path.parent() == Some(logs_dir))
    {
        return Some(entry.path.clone());
    }
    drop(files);
    std::fs::read_dir(logs_dir)
        .ok()?
        .flatten()
        .filter(|entry| {
            entry
                .file_name()
                .to_str()
                .is_some_and(|name| name.starts_with("app.log"))
        })
        .max_by_key(|entry| entry.file_name())
        .map(|entry| entry.path())
}

/// 返回当前运行写过的日志文件，从当前目标到最早写入的文件排列。
pub(crate) fn session_log_files(logs_dir: &Path) -> Vec<SessionLogFile> {
    SESSION_LOG_FILES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .rev()
        .filter(|entry| entry.path.parent() == Some(logs_dir))
        .cloned()
        .collect()
}

/// 启动时保留本地当天文件以供追加，历史裸文件与近期异常后缀文件继续保守处理。
fn should_keep_log_file(
    name: &str,
    modified: SystemTime,
    now: SystemTime,
    today: chrono::NaiveDate,
) -> bool {
    if name == "app.log" {
        return true;
    }
    let Some(date_part) = name.strip_prefix("app.log.") else {
        return false;
    };
    if let Ok(date) = chrono::NaiveDate::parse_from_str(date_part, "%Y-%m-%d") {
        return date == today;
    }
    // 解析失败回退：mtime 距今不足 24h 视为仍可能活跃
    now.duration_since(modified)
        .is_ok_and(|age| age < Duration::from_secs(86_400))
}

/// 清理过期日志文件（每日兜底任务的入口；启动时的首次清理在 `init_logging` 内）
pub fn cleanup_expired_logs(base_path: &Path, retention_days: u32) {
    let logs_dir = crate::utils::paths::logs_dir(base_path);
    cleanup_old_logs(
        &logs_dir,
        retention_days,
        LOG_TOTAL_QUOTA_BYTES,
        SystemTime::now(),
    );
}

/// 日志总配额兜底（COR-9，软上限）：`app.log*` 文件总字节数超过该值时
/// 从最旧的轮转文件删起，尽量压回预算。
///
/// 软配额优先保留正在写入的日志，极端日志量单日可突破预算，轮转后由本配额回收。
const LOG_TOTAL_QUOTA_BYTES: u64 = 200 * 1024 * 1024;

/// 删除 logs/ 目录下超过保留天数或超出总配额的旧日志文件
///
/// 保留天数优先：仅删除修改时间早于 cutoff 的 `app.log*` 轮转文件，跳过当前
/// 正在写入的活跃文件与本地当天文件；
/// 随后执行总配额兜底，从最旧文件删起，删除失败（Windows 句柄锁等）跳过继续。
/// `quota_bytes` 参数化以便测试注入小配额。
///
/// `retention_days == 0` 时清理未受保护且早于当前时刻的文件。
/// 前端设置项限定了 min 1（`configRanges.ts`），该值仅可能来自手工编辑配置，
/// 后端按上述口径兜底而非报错。
fn cleanup_old_logs(logs_dir: &Path, retention_days: u32, quota_bytes: u64, now: SystemTime) {
    let Ok(entries) = std::fs::read_dir(logs_dir) else {
        tracing::warn!("读取日志目录失败，跳过过期日志清理");
        return;
    };
    let cutoff = now.checked_sub(Duration::from_secs(u64::from(retention_days) * 86_400));
    let today = chrono::DateTime::<chrono::Local>::from(now).date_naive();
    // 扫描与删除期间暂停轮转，避免扫描后进程将待删除文件选作写入目标。
    let files = SESSION_LOG_FILES.lock().unwrap_or_else(|e| e.into_inner());
    let active = files.last().map(|entry| &entry.path);
    // 一次目录扫描同时服务保留天数与总配额两条清理路径
    let mut rotated: Vec<(std::path::PathBuf, u64, std::time::SystemTime)> = Vec::new();
    let mut active_size = 0u64;
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if !name.starts_with("app.log") {
            continue;
        }
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        let modified = meta.modified().unwrap_or(std::time::SystemTime::UNIX_EPOCH);
        if active == Some(&path) || should_keep_log_file(name, modified, now, today) {
            // 活跃文件被 writer 持有，只参与配额计算，不参与删除
            active_size = active_size.saturating_add(meta.len());
        } else {
            rotated.push((path, meta.len(), modified));
        }
    }

    // 第一步：保留天数清理
    let mut removed = 0usize;
    rotated.retain(|(path, _, modified)| {
        if cutoff.is_some_and(|cutoff| *modified < cutoff) {
            match std::fs::remove_file(path) {
                Ok(()) => {
                    removed += 1;
                    false
                }
                Err(e) => {
                    tracing::debug!("删除过期日志文件失败 {}: {e}", path.display());
                    true
                }
            }
        } else {
            true
        }
    });
    if removed > 0 {
        tracing::info!(
            "清理过期日志文件 {} 个（保留 {} 天）",
            removed,
            retention_days
        );
    }

    // 第二步：总配额兜底（COR-9）。从最旧（mtime 最小）的轮转文件删起，
    // 单个删除失败跳过继续，尽力压回预算
    let total: u64 = active_size + rotated.iter().map(|(_, size, _)| size).sum::<u64>();
    if total <= quota_bytes {
        return;
    }
    let mut total = total;
    let mut quota_removed = 0usize;
    rotated.sort_by_key(|(_, _, modified)| *modified);
    for (path, size, _) in &rotated {
        if total <= quota_bytes {
            break;
        }
        match std::fs::remove_file(path) {
            Ok(()) => {
                total = total.saturating_sub(*size);
                quota_removed += 1;
            }
            Err(e) => tracing::debug!("配额清理删除日志文件失败 {}: {e}", path.display()),
        }
    }
    if quota_removed > 0 {
        tracing::info!(
            "日志总配额超限，已清理最旧轮转文件 {} 个（软上限 {} MiB，当日活跃文件不受影响）",
            quota_removed,
            LOG_TOTAL_QUOTA_BYTES / (1024 * 1024)
        );
    }
}

// ============================================================
// WebSocket 广播层
// ============================================================

/// 字段 visitor：提取 `message` 字段并收集其余结构化字段
#[derive(Default)]
struct EventFields {
    message: Option<String>,
    /// 其余字段按出现顺序拼接为 ` key=value` 后缀（对齐旧 fmt 层渲染语义）
    extras: Vec<(String, String)>,
}

impl tracing::field::Visit for EventFields {
    fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
        let rendered = format!("{value:?}");
        if field.name() == "message" {
            // message 字段是 tracing 宏的格式化主体；重复出现时追加而非覆盖
            match &mut self.message {
                Some(existing) => existing.push_str(&rendered),
                None => self.message = Some(rendered),
            }
        } else {
            self.extras.push((field.name().to_string(), rendered));
        }
    }

    fn record_str(&mut self, field: &tracing::field::Field, value: &str) {
        if field.name() == "message" {
            match &mut self.message {
                Some(existing) => existing.push_str(value),
                None => self.message = Some(value.to_string()),
            }
        } else {
            self.extras
                .push((field.name().to_string(), value.to_string()));
        }
    }
}

/// WebSocket 广播层：直接从 tracing 事件构造 [`LogEntry`] 推入 broadcast channel
///
/// 取代旧的「fmt 层写文本 → parse_log_line 反解析」路径。级别与 target 来自
/// metadata（权威来源），消息来自字段 visitor，无任何文本解析。
struct BroadcastLayer {
    tx: tokio::sync::broadcast::Sender<LogEntry>,
}

impl<S: Subscriber> Layer<S> for BroadcastLayer {
    fn on_event(&self, event: &tracing::Event<'_>, _ctx: Context<'_, S>) {
        let mut fields = EventFields::default();
        event.record(&mut fields);
        let level = event.metadata().level().to_string();
        let source = normalize_source(event.metadata().target());
        // 结构化字段拼接到消息尾部（key=value），保持旧输出的信息量
        let mut message = fields.message.unwrap_or_default();
        for (key, value) in &fields.extras {
            message.push_str(&format!(" {key}={value}"));
        }
        // 与文件层（%Y-%m-%d %H:%M:%S）统一格式：RFC3339 会让 WS 实时日志与
        // 历史日志/文件日志呈现两套时间样式；前端 formatTimestamp 对两种格式
        // 截断结果一致，此变更对展示无回归风险
        let timestamp = chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string();
        let _ = self
            .tx
            .send(LogEntry::new(level, message, timestamp, source));
    }
}

/// 创建日志广播通道的发送端
pub fn log_broadcast_tx() -> tokio::sync::broadcast::Sender<LogEntry> {
    let (tx, _) = tokio::sync::broadcast::channel(1024);
    tx
}

// ============================================================
// 初始化
// ============================================================

/// 本次会话的起始时间（日志子系统初始化时刻，格式与文件日志行一致）。
/// `/api/logs` 据此只返回本次启动后的日志，面板不回显历史运行的旧内容。
static SESSION_STARTED_AT: OnceLock<String> = OnceLock::new();

/// 会话起始时间戳（`%Y-%m-%d %H:%M:%S`）；日志系统未初始化时返回 None
pub fn session_started_at() -> Option<&'static str> {
    SESSION_STARTED_AT.get().map(String::as_str)
}

/// 日志系统未初始化时返回 true 判定辅助（panic hook 据此选择输出通道：
/// subscriber 就绪前 tracing 宏是 no-op，panic 不能无声丢失）
pub fn logging_initialized() -> bool {
    LOG_TARGETS.get().is_some()
}

/// 初始化日志系统：控制台层 + 文件层（按日期轮转）+ 广播层（WebSocket 推送）
///
/// 全局 subscriber 只能 init 一次，所有层在此统一注册。
/// 日志级别、保留天数与文件开关由 `launcher` 单次解析 settings.json 后传入，
/// 本函数不再重复读文件（历史三读：启动字段 / 级别 / 保留天数各一次）。
/// `file_enabled = false` 时跳过文件层，不创建 appender 也不落盘，
/// 返回 `None`（历史接口 /api/logs 在无日志文件时返回空列表）。
pub fn init_logging(
    base_path: &Path,
    log_tx: tokio::sync::broadcast::Sender<LogEntry>,
    log_level: tracing_subscriber::filter::LevelFilter,
    retention_days: u32,
    file_enabled: bool,
) -> Option<WorkerGuard> {
    let logs_dir = crate::utils::paths::logs_dir(base_path);
    if let Err(e) = std::fs::create_dir_all(&logs_dir) {
        tracing::warn!("创建日志目录失败: {e}");
    }

    // 会话起始时间与控制台时间戳使用相同格式。
    let _ = SESSION_STARTED_AT.set(chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string());

    // 启动时清理过期日志：按传入的 logging.retention_days 保留，
    // 删除超过保留天数的旧轮转文件，避免日志无限累积（对齐原项目 loguru retention）。
    cleanup_old_logs(
        &logs_dir,
        retention_days,
        LOG_TOTAL_QUOTA_BYTES,
        SystemTime::now(),
    );

    // 动态 filter：三个 layer 共享同一 SharedTargets（热更新入口见 reload_log_level）。
    let shared = SharedTargets::build(log_level);
    let _ = LOG_TARGETS.set(shared.clone());

    // 本地时区计时器：YYYY-MM-DD HH:MM:SS 格式
    let local_timer = LocalTimer;

    // 控制台层：人类可读格式输出到 stderr
    let console_layer = tracing_subscriber::fmt::layer()
        .with_target(true)
        .with_writer(std::io::stderr)
        .with_timer(local_timer.clone())
        .with_filter(shared.clone());

    // 文件层：JSON 格式按日轮转；关闭时整体跳过（`registry().with(Option<Layer>)` 合法）
    let file_appender = if file_enabled {
        DailyLogWriter::open(&logs_dir, chrono::Local::now().date_naive())
            .map(build_file_log_writer)
            .inspect_err(|error| eprintln!("无法打开日志文件: {error}"))
            .ok()
    } else {
        None
    };
    if let Some((writer, _)) = &file_appender {
        let _ = FILE_LOG_ERROR_COUNTER.set(writer.error_counter());
    }
    let file_layer = file_appender.as_ref().map(|(writer, _)| {
        tracing_subscriber::fmt::layer()
            .with_writer(writer.clone())
            .with_ansi(false)
            .with_target(true)
            .with_timer(local_timer)
            .json()
            .with_filter(shared.clone())
    });

    // 广播层：真实 Layer，on_event 直接构造 LogEntry（无文本中转）
    let broadcast_layer = BroadcastLayer { tx: log_tx }.with_filter(shared);

    if let Err(e) = tracing_subscriber::registry()
        .with(console_layer)
        .with(file_layer)
        .with(broadcast_layer)
        .try_init()
    {
        eprintln!("日志层注册失败（可能已初始化）: {e}");
    }

    file_appender.map(|(_, guard)| guard)
}

// ============================================================
// WorkerGuard 全局托管
// ============================================================

/// WorkerGuard 唯一托管点：launcher 存入，正常退出路径与 exit watchdog 共用 flush。
/// 用 `Mutex<Option<_>>` 而非 OnceLock——正常退出需要 take 出来 drop（flush），
/// watchdog 在优雅关闭卡死时同样要 flush 后再 exit。
static LOG_GUARD: Mutex<Option<WorkerGuard>> = Mutex::new(None);

/// 存入全局日志 guard（覆盖式；重复调用以前一次为准，仅供 launcher::run 使用）
pub fn stash_log_guard(guard: Option<WorkerGuard>) {
    *LOG_GUARD.lock().unwrap_or_else(|e| e.into_inner()) = guard;
}

/// 取出并 drop 全局日志 guard（触发 non-blocking writer flush 后关闭后台线程）
pub fn flush_stashed_log_guard() {
    if let Some(guard) = LOG_GUARD.lock().unwrap_or_else(|e| e.into_inner()).take() {
        drop(guard);
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    /// guard 全局托管点 roundtrip：stash 后 flush 安全取出，空槽二次 flush 为
    /// no-op 不 panic，None 覆盖式 stash 后 flush 依旧安全（exit watchdog 幂等）
    #[test]
    fn test_stash_and_flush_log_guard_roundtrip() {
        let (_, guard) = build_file_log_writer(Vec::new());
        stash_log_guard(Some(guard));
        // 取出即 flush（触发 non-blocking writer 关闭），不得 panic
        flush_stashed_log_guard();
        // 空槽 flush 为 no-op（幂等），不得 panic
        flush_stashed_log_guard();
        // 覆盖式 stash：None 同样可存入，flush 依旧安全
        stash_log_guard(None);
        flush_stashed_log_guard();
    }

    /// 慢写入时队列满不会阻塞业务，丢弃可计数，关闭仍刷新已接纳的日志。
    #[test]
    fn test_file_log_queue_overflow_and_shutdown_flush() {
        use std::io::Write;
        use std::sync::mpsc;
        use std::time::Duration;

        struct SlowWriter {
            bytes: Arc<Mutex<Vec<u8>>>,
            started: Option<mpsc::Sender<()>>,
            release: mpsc::Receiver<()>,
        }

        impl Write for SlowWriter {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                if let Some(started) = self.started.take() {
                    let _ = started.send(());
                    self.release
                        .recv_timeout(Duration::from_secs(5))
                        .map_err(std::io::Error::other)?;
                }
                self.bytes.lock().unwrap().extend_from_slice(bytes);
                Ok(bytes.len())
            }

            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }

        let bytes = Arc::new(Mutex::new(Vec::new()));
        let (started_tx, started_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let (mut writer, guard) = build_file_log_writer(SlowWriter {
            bytes: bytes.clone(),
            started: Some(started_tx),
            release: release_rx,
        });
        let errors = writer.error_counter();
        writer.write_all(b"first\n").unwrap();
        started_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        for _ in 0..FILE_LOG_BUFFERED_LINES_LIMIT + 16 {
            writer.write_all(b"queued\n").unwrap();
        }
        let dropped = errors.dropped_lines();
        release_tx.send(()).unwrap();
        drop(writer);
        drop(guard);

        assert_eq!(dropped, 16);
        let output = bytes.lock().unwrap();
        assert_eq!(
            output.len(),
            b"first\n".len() + FILE_LOG_BUFFERED_LINES_LIMIT * b"queued\n".len()
        );
        assert!(output.starts_with(b"first\n"));
        assert!(output.ends_with(b"queued\n"));
    }

    /// 来源归一化：前后端来源过滤与徽章展示依赖五大域映射一致
    #[test]
    fn test_normalize_source_mapping() {
        // 任务域
        assert_eq!(
            normalize_source("campus_auth::scheduler::cron_loop"),
            "task"
        );
        assert_eq!(normalize_source("notification"), "task");
        assert_eq!(normalize_source("campus_auth::tasks::loader"), "task");
        assert_eq!(normalize_source("campus_auth::ai::llm"), "task");
        // 系统域
        assert_eq!(normalize_source("campus_auth"), "app");
        assert_eq!(normalize_source("campus_auth::launcher"), "app");
        assert_eq!(normalize_source("campus_auth::web::routes::config"), "app");
        assert_eq!(normalize_source("campus_auth::updater"), "app");
        // 认证域
        assert_eq!(normalize_source("campus_auth::login"), "auth");
        assert_eq!(normalize_source("campus_auth::monitor::probe"), "auth");
        // 执行器域
        assert_eq!(normalize_source("python_worker"), "worker");
        assert_eq!(normalize_source("campus_auth::bridge"), "worker");
        assert_eq!(normalize_source("campus_auth::environment::uv"), "worker");
        // 界面域
        assert_eq!(normalize_source("frontend"), "frontend");
        // 大小写归一后再映射
        assert_eq!(normalize_source("campus_auth::Scheduler"), "task");
        // 未识别首段（第三方 crate）保留原样
        assert_eq!(normalize_source("hyper_util::client"), "hyper_util");
        assert_eq!(normalize_source(""), "");
    }

    /// 动态 filter 白名单：python_worker 必须与项目 target 同级，否则其 INFO
    /// 及以下落到默认 WARN，三路（控制台/文件/WS）同时丢失。
    /// 以真实事件发射验证 enabled 判定（Targets 无静态查询接口）。
    #[test]
    fn test_build_targets_whitelist() {
        use std::sync::{Arc, Mutex};
        use tracing_subscriber::filter::LevelFilter;
        use tracing_subscriber::layer::Layer as _;

        // 记录穿透 filter 的事件 target:level
        let seen: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        struct Collect(Arc<Mutex<Vec<String>>>);
        impl<S: tracing::Subscriber> tracing_subscriber::Layer<S> for Collect {
            fn on_event(
                &self,
                event: &tracing::Event<'_>,
                _ctx: tracing_subscriber::layer::Context<'_, S>,
            ) {
                self.0.lock().unwrap().push(format!(
                    "{}:{}",
                    event.metadata().target(),
                    event.metadata().level()
                ));
            }
        }

        let layer = Collect(seen.clone()).with_filter(build_targets(LevelFilter::INFO));
        tracing::subscriber::with_default(tracing_subscriber::registry().with(layer), || {
            tracing::info!(target: "campus_auth::engine", "a");
            tracing::info!(target: "frontend", "b");
            tracing::info!(target: "python_worker", "c");
            // 第三方库默认 WARN：INFO 被丢弃，WARN 放行
            tracing::info!(target: "hyper", "d");
            tracing::warn!(target: "hyper", "e");
        });

        let seen = seen.lock().unwrap();
        assert!(seen.contains(&"campus_auth::engine:INFO".to_string()));
        assert!(seen.contains(&"frontend:INFO".to_string()));
        assert!(seen.contains(&"python_worker:INFO".to_string()));
        assert!(!seen.contains(&"hyper:INFO".to_string()));
        assert!(seen.contains(&"hyper:WARN".to_string()));
    }

    /// A22：SharedTargets 克隆共享同一 filter 状态，replace 热更新对所有克隆
    /// 即时生效（若 ArcSwap 包装退化为快照克隆，热更新将只改副本、此处即失败）。
    ///
    /// 有意不派发真实事件断言 enabled：事件是否放行还受 tracing 进程级全局
    /// max level 缓存影响，与并行测试互相踩踏会引入偶发失败；`max_level_hint`
    /// 与 `enabled` 走同一 `load()` 路径，且可脱离 subscriber 上下文直接断言。
    #[test]
    fn test_shared_targets_clone_shares_and_hot_reloads() {
        use tracing_subscriber::filter::LevelFilter;

        // Filter 对任意 S 实现，直接方法调用无法推断 S，经 () 显式消歧
        fn hint(targets: &SharedTargets) -> Option<tracing::metadata::LevelFilter> {
            tracing_subscriber::layer::Filter::<()>::max_level_hint(targets)
        }

        let shared = SharedTargets::build(LevelFilter::ERROR);
        // layer 等消费方持有的是克隆句柄——必须与原句柄指向同一份 filter
        let clone = shared.clone();
        let before = hint(&shared);
        assert_eq!(hint(&clone), before);

        // 经原句柄 replace：规则变化必须对克隆句柄即时可见
        shared.replace(build_targets(LevelFilter::INFO));
        let after = hint(&shared);
        assert_ne!(after, before, "热更新应改变 max_level_hint");
        assert_eq!(hint(&clone), after, "克隆出的 filter 必须共享同一份状态");

        // 反向：经克隆句柄 replace，原句柄同样读到
        clone.replace(build_targets(LevelFilter::WARN));
        assert_eq!(hint(&shared), hint(&clone));
    }

    /// 级别解析：大小写不敏感，无效回退 INFO（配置笔误不静默关闭日志）
    #[test]
    fn test_parse_level_branches() {
        use tracing_subscriber::filter::LevelFilter;
        assert_eq!(parse_level("TRACE"), LevelFilter::TRACE);
        assert_eq!(parse_level("debug"), LevelFilter::DEBUG);
        assert_eq!(parse_level("WARNING"), LevelFilter::WARN);
        assert_eq!(parse_level("ERROR"), LevelFilter::ERROR);
        assert_eq!(parse_level("INFO"), LevelFilter::INFO);
        assert_eq!(parse_level("verbose"), LevelFilter::INFO);
        assert_eq!(parse_level(""), LevelFilter::INFO);
    }

    /// 日志配置提取：缺失/非法回退 INFO + 7 天 + 写文件（启动期单次解析语义）
    #[test]
    fn test_logging_config_from_value_fallbacks() {
        use serde_json::json;
        use tracing_subscriber::filter::LevelFilter;
        let (level, retention, file_enabled) = logging_config_from_value(&json!({}));
        assert_eq!(level, LevelFilter::INFO);
        assert_eq!(retention, 7);
        assert!(file_enabled);

        let (level, retention, file_enabled) = logging_config_from_value(&json!({
            "global": {"logging": {"level": "DEBUG", "retention_days": 30, "file_enabled": false}}
        }));
        assert_eq!(level, LevelFilter::DEBUG);
        assert_eq!(retention, 30);
        assert!(!file_enabled);

        let (level, _, _) = logging_config_from_value(&json!({
            "global": {"logging": {"level": "nope"}}
        }));
        assert_eq!(level, LevelFilter::INFO);
    }

    /// COR-9：总配额兜底从最旧的轮转文件删起，活跃 app.log 不动
    #[test]
    fn test_log_quota_reclaims_oldest_rotated_files() {
        use std::time::{Duration, SystemTime};

        let tmp = tempfile::TempDir::new().unwrap();
        let dir = tmp.path();
        std::fs::write(dir.join("app.log"), vec![b'x'; 100]).unwrap();
        // 三个轮转文件，mtime 从旧到新
        let rotated = [
            ("app.log.2026-01-01", 30_000u64),
            ("app.log.2026-01-02", 20_000),
            ("app.log.2026-01-03", 10_000),
        ];
        for (name, age_secs) in rotated {
            let p = dir.join(name);
            std::fs::write(&p, vec![b'a'; 100]).unwrap();
            // std File::set_modified 设置 mtime，供「最旧优先」排序判定
            let f = std::fs::OpenOptions::new().write(true).open(&p).unwrap();
            f.set_modified(SystemTime::now() - Duration::from_secs(age_secs))
                .unwrap();
        }

        // 配额 250B：总量 400B → 删最旧两个（200B）→ 剩 200B ≤ 250B 停止
        cleanup_old_logs(dir, 365, 250, SystemTime::now());

        assert!(!dir.join("app.log.2026-01-01").exists(), "最旧的应先删");
        assert!(!dir.join("app.log.2026-01-02").exists(), "次旧的应删除");
        assert!(dir.join("app.log.2026-01-03").exists(), "最新的应保留");
        assert!(dir.join("app.log").exists(), "活跃文件不应被删除");

        // 保留天数优先路径不受影响：retention=1 + 巨大配额 → 只按 mtime 删
        let p = dir.join("app.log.2026-02-01");
        std::fs::write(&p, b"y").unwrap();
        let f = std::fs::OpenOptions::new().write(true).open(&p).unwrap();
        f.set_modified(SystemTime::now() - Duration::from_secs(2 * 86_400))
            .unwrap();
        cleanup_old_logs(dir, 1, u64::MAX, SystemTime::now());
        assert!(!p.exists(), "超期文件按天数删除");
        assert!(dir.join("app.log.2026-01-03").exists(), "未过期文件不动");
    }

    /// 启动清理保留当天文件，供同一天再次启动时追加。
    #[test]
    fn test_cleanup_keeps_today_active_file() {
        use std::time::{Duration, SystemTime};

        let tmp = tempfile::TempDir::new().unwrap();
        let dir = tmp.path();
        // 当天活跃文件：mtime 设为 23 小时前（当天凌晨写入的场景），retention=0
        // 的 cutoff = now 也会命中它，必须靠活跃判定保护
        let now = SystemTime::now();
        let today = chrono::DateTime::<chrono::Local>::from(now).date_naive();
        let p = dir.join(format!("app.log.{today}"));
        std::fs::write(&p, b"active").unwrap();
        let f = std::fs::OpenOptions::new().write(true).open(&p).unwrap();
        f.set_modified(now - Duration::from_secs(23 * 3600))
            .unwrap();
        // 昨天的文件：retention=0 下应删除
        let yesterday = today.pred_opt().unwrap();
        let py = dir.join(format!("app.log.{yesterday}"));
        File::create(&py)
            .unwrap()
            .set_modified(now - Duration::from_secs(1))
            .unwrap();

        // retention = 0：仅保留当天活跃文件
        cleanup_old_logs(dir, 0, u64::MAX, now);
        assert!(p.exists(), "当天活跃文件不应被删除");
        assert!(!py.exists(), "昨天文件应被删除");

        // 裸 app.log（历史遗留）同样视为活跃不删
        let bare = dir.join("app.log");
        std::fs::write(&bare, b"bare").unwrap();
        cleanup_old_logs(dir, 0, u64::MAX, now);
        assert!(bare.exists(), "裸 app.log 应视为活跃不删");
    }

    /// 日期后缀解析失败时回退 mtime 判活跃：近期文件保守保留，陈旧文件正常清理。
    /// 用小配额触发删除路径（按天保留下近期文件本就不会过期，须靠配额路径
    /// 验证「近期非法后缀文件被活跃判定保护」确实生效）
    #[test]
    fn test_cleanup_fallback_for_unparseable_suffix() {
        use std::time::{Duration, SystemTime};

        let tmp = tempfile::TempDir::new().unwrap();
        let dir = tmp.path();
        // 非法日期后缀 + 近期 mtime → 回退判活跃，配额清理也不删
        let recent = dir.join("app.log.not-a-date");
        std::fs::write(&recent, b"r").unwrap();
        // 非法日期后缀 + 陈旧 mtime（2 天前）→ 回退判不活跃，配额超限时被删
        let stale = dir.join("app.log.20260101");
        std::fs::write(&stale, vec![b's'; 512]).unwrap();
        let f = std::fs::OpenOptions::new()
            .write(true)
            .open(&stale)
            .unwrap();
        f.set_modified(SystemTime::now() - Duration::from_secs(2 * 86_400))
            .unwrap();

        // retention=365（按天不过期）+ 100B 配额：总量远超配额，从最旧轮转文件删起
        cleanup_old_logs(dir, 365, 100, SystemTime::now());
        assert!(recent.exists(), "非法后缀 + 近期 mtime 应保守判活跃");
        assert!(!stale.exists(), "非法后缀 + 陈旧 mtime 应被配额清理删除");
    }

    /// 清理跨日时仍保护原写入目标，仪表盘也优先读取实际写入的文件。
    #[test]
    fn test_midnight_cleanup_follows_writer() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let now = SystemTime::now();
        let today = chrono::DateTime::<chrono::Local>::from(now).date_naive();
        let yesterday = today.pred_opt().unwrap();
        let previous = dir.join(format!("app.log.{yesterday}"));
        let current = dir.join(format!("app.log.{today}"));
        let mut writer = DailyLogWriter::open(dir, yesterday).unwrap();
        writer.file.write_all(b"midnight").unwrap();
        writer
            .file
            .set_modified(now - Duration::from_secs(2 * 86_400))
            .unwrap();
        std::fs::write(&current, b"earlier run\n").unwrap();

        cleanup_old_logs(dir, 1, u64::MAX, now);
        cleanup_old_logs(dir, 365, 0, now);
        assert_eq!(std::fs::read(&previous).unwrap(), b"midnight");
        assert_eq!(latest_log_file(dir).as_deref(), Some(previous.as_path()));

        writer.rotate(today);
        writer.file.write_all(b"resumed\n").unwrap();
        let retained = session_log_files(dir);
        assert_eq!(retained.len(), 2);
        assert_eq!(retained[0].path, current);
        assert_eq!(retained[0].start_offset, b"earlier run\n".len() as u64);
        assert_eq!(retained[0].end_offset, None);
        assert_eq!(retained[1].path, previous);
        assert_eq!(retained[1].start_offset, 0);
        assert_eq!(retained[1].end_offset, Some(b"midnight".len() as u64));
        cleanup_old_logs(dir, 1, 0, now);
        assert!(!previous.exists());
        assert_eq!(latest_log_file(dir).as_deref(), Some(current.as_path()));
        assert_eq!(std::fs::read(current).unwrap(), b"earlier run\nresumed\n");
    }

    /// retention 配置防回绕：u64 → u32 直接 `as` 截断会把 2^32+n 变成 n，
    /// 必须饱和而不是回绕（2^32+1 曾被截成 1 天）
    #[test]
    fn test_retention_u64_to_u32_no_wraparound() {
        use serde_json::json;
        let (_, retention, _) = logging_config_from_value(&json!({
            "global": {"logging": {"retention_days": 4_294_967_297u64}}
        }));
        assert_eq!(retention, u32::MAX);
    }
}
