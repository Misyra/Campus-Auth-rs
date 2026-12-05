//! 系统路由：系统信息、关机、更新、浏览器、图标、背景图、文档
//!
//! M1 细粒度 state：environment/updater/bridge/metrics 经 AppState 直字段
//! 或 `State<Arc<dyn ...>>` 提取，不再触达 `state.container`。

use std::sync::Arc;
use std::sync::atomic::Ordering;

use axum::Json;
use axum::body::Body;
use axum::extract::{Query, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use utoipa::ToSchema;

use crate::bridge::BridgeApi;
use crate::browser::{is_chrome_installed, is_edge_installed};
use crate::updater::UpdaterApi;
use crate::web::error::{ApiError, data};
use crate::web::openapi::schemas::{DataEnvelope, ErrorResponse};
use crate::web::state::AppState;

// ---- 契约 DTO（T5-0 样板域）----
//
// 以下 `XxxData` 是 openapi 生成管线的 schema 载荷（信封与引用规范见
// `crate::web::openapi::schemas` 模块说明）。样板阶段以「注解 + DTO」声明
// 契约，handler 仍走 `data(json!({...}))` 组装；后续批次以 [`health_check`]
// 为模板逐步把 handler 换成强类型返回 `Json<DataEnvelope<XxxData>>`。

/// GET /api/health 响应载荷
#[derive(Debug, Serialize, ToSchema)]
pub struct HealthData {
    /// 固定为 "ok"
    pub status: String,
    /// 主程序版本
    pub version: String,
}

/// GET /api/init-status 响应载荷
#[derive(Debug, Serialize, ToSchema)]
pub struct InitStatusData {
    /// 用户是否已同意使用协议（`config/.agreed` 标记文件）
    pub agreed: bool,
    /// 环境能力是否整体就绪（等价 `environment.capability_ready`）
    pub ready: bool,
    /// 方案密码解密是否失败（true 时前端提示重新输入密码）
    pub password_decryption_failed: bool,
    /// 环境就绪明细
    pub environment: EnvReadiness,
}

/// 环境就绪明细（uv / Python / Worker / Playwright / OCR）
#[derive(Debug, Serialize, ToSchema)]
pub struct EnvReadiness {
    /// uv 是否已下载就绪
    pub uv_ready: bool,
    /// Python 虚拟环境是否就绪
    pub python_ready: bool,
    /// Playwright Python 包与 Worker 模块是否可导入且版本匹配
    pub worker_ready: bool,
    /// 当前依赖清单是否已有成功验证过的同指纹状态
    pub manifest_current: bool,
    /// Playwright 浏览器是否已安装
    pub playwright_ready: bool,
    /// 系统 Edge/Chrome 是否可作为无需下载的浏览器后端
    pub system_browser_ready: bool,
    /// 用户是否希望启用 OCR 可选能力
    pub ocr_enabled: bool,
    /// ddddocr 是否已存在于当前 venv
    pub ocr_ready: bool,
    /// 浏览器自动化能力是否完全就绪
    pub capability_ready: bool,
    /// 当前安装阶段名（`BootstrapStage` 的 Debug 字面量，如 "Idle"）
    pub stage: String,
    /// 安装进度（进行中才有）
    pub progress: Option<EnvProgress>,
    /// 最后的错误消息
    pub last_error: Option<String>,
}

/// 安装进度（对齐 `crate::status::snapshot::InstallProgress` 的线格式）
#[derive(Debug, Serialize, ToSchema)]
pub struct EnvProgress {
    /// 阶段标识
    pub phase: String,
    /// 百分比 0~100
    pub percent: u8,
    /// 人类可读消息
    pub message: String,
}

/// GET /api/system/info 响应载荷
#[derive(Debug, Serialize, ToSchema)]
pub struct SystemInfoData {
    /// 主程序版本
    pub version: String,
    /// 数据根目录（安装目录）
    pub base_path: String,
    /// 是否路由器版构建（openwrt feature）
    pub openwrt: bool,
    /// 实际监听端口（运行时端口文件优先，回退配置值）
    pub port: u16,
    /// 活跃方案 ID
    pub active_profile_id: String,
    /// 操作系统（`std::env::consts::OS`）
    pub platform: String,
    /// 运行指标快照
    pub metrics: MetricsSummary,
}

/// 运行指标快照（`crate::utils::metrics::Metrics` 的原子计数读数）
#[derive(Debug, Serialize, ToSchema)]
pub struct MetricsSummary {
    /// 累计登录次数
    pub login_total: u64,
    /// 累计登录成功次数
    pub login_success_total: u64,
    /// 累计登录失败次数
    pub login_failure_total: u64,
    /// 累计登录取消次数
    pub login_cancel_total: u64,
    /// 累计探测次数
    pub probe_total: u64,
    /// 探测平均耗时（毫秒）
    pub probe_duration_ms_avg: u64,
    /// Worker 启动次数
    pub worker_spawn_total: u64,
    /// Worker 崩溃次数
    pub worker_crash_total: u64,
    /// 文件日志丢弃行数（写入失败时的丢包计数）
    pub file_log_dropped_lines: u64,
    /// 运行时长（秒）
    pub uptime_seconds: u64,
}

/// POST /api/worker/stop 响应载荷
#[derive(Debug, Serialize, ToSchema)]
pub struct WorkerStopData {
    /// 是否已触发停止
    pub stopped: bool,
}

/// POST /api/install/playwright 响应载荷
#[derive(Debug, Serialize, ToSchema)]
pub struct InstallPlaywrightData {
    /// 实际安装的浏览器引擎名（归一化小写）
    pub browser: String,
    /// 恒为 true（失败直接走错误响应）
    pub installed: bool,
    /// 面向用户的提示消息
    pub message: String,
}

/// GET /api/system/info — 系统基本信息
#[utoipa::path(
    get,
    path = "/api/system/info",
    operation_id = "get_api_system_info",
    tag = "system",
    responses(
        (status = 200, description = "版本、数据目录、监听端口与运行指标", body = DataEnvelope<SystemInfoData>),
    )
)]
pub async fn system_info(State(state): State<AppState>) -> Result<Json<Value>, ApiError> {
    // 读无锁运行时快照，避免每次请求走磁盘 mtime 校验（A2）
    let rt = state.config.runtime_snapshot();
    let base_path = state.config.base_path();
    let m = &state.metrics;
    let info = serde_json::json!({
        "version": env!("CARGO_PKG_VERSION"),
        "base_path": base_path.to_string_lossy(),
        "openwrt": cfg!(feature = "openwrt"),
        "android": cfg!(feature = "android"),
        // 实际监听端口优先读运行时端口文件：`--port` CLI 覆盖与冲突重试
        // 只体现在该文件；无文件（如轻量模式未启动 Web）时回退配置值。
        "port": crate::utils::paths::read_runtime_port(&base_path).unwrap_or(rt.app.port),
        "active_profile_id": rt.profile.id,
        "platform": std::env::consts::OS,
        "metrics": {
            "login_total": m.login_total.load(Ordering::Relaxed),
            "login_success_total": m.login_success_total.load(Ordering::Relaxed),
            "login_failure_total": m.login_failure_total.load(Ordering::Relaxed),
            "login_cancel_total": m.login_cancel_total.load(Ordering::Relaxed),
            "probe_total": m.probe_total.load(Ordering::Relaxed),
            "probe_duration_ms_avg": m.probe_duration_ms_avg.load(Ordering::Relaxed),
            "worker_spawn_total": m.worker_spawn_total.load(Ordering::Relaxed),
            "worker_crash_total": m.worker_crash_total.load(Ordering::Relaxed),
            "file_log_dropped_lines": crate::logging::file_log_dropped_lines(),
            "uptime_seconds": m.uptime_seconds.load(Ordering::Relaxed),
        },
    });
    Ok(data(info))
}

/// 安卓构建的端内重启/关闭拒绝文案（P2-9）：`Some` = 拒绝并返回 400，`None` = 放行
///
/// 桌面退出链（spawn 后继进程 + 30s exit watchdog 硬杀全进程）放在安卓上会带走
/// 承载认证守护的前台服务、残留 `.runtime_port`，重启路径还会 spawn
/// `app_process64 --restarting` 垃圾进程；应用的停止/重启一律经系统方式
/// （最近任务划掉 / 系统设置强行停止），端内按钮必须拒绝。对照 uninstall /
/// autostart 的 android 门先例。
fn android_lifecycle_rejection() -> Option<String> {
    if !cfg!(feature = "android") {
        return None;
    }
    Some(String::from(
        "安卓端不支持端内重启或关闭：请通过系统方式（最近任务或系统设置）停止应用",
    ))
}

/// POST /api/system/restart — 重启应用（spawn 带 `--restarting` 的新进程后优雅退出）
///
/// 新进程带 `--restarting` 标记，launcher 会先等待旧进程释放实例锁再启动，
/// 避免双方争锁导致"重启变退出"（旧实现直接 spawn 原参数 + 200ms 后
/// `exit(0)` 硬退出，新进程抢锁失败即死，最终两个进程都消失）。
/// 旧进程通过 shutdown_tx 走完整优雅关闭流程（而非 exit(0) 跳过清理）。
/// 后继进程生成逻辑与定时自重启共用 [`crate::launcher::spawn_restart_successor`]。
///
/// 例外：存在待应用更新（`update/pending.json`）时**不得生成后继进程**——
/// 后继进程运行的是旧 exe，会锁住目标文件，更新助手替换必然失败
/// （os error 32，曾导致"下载完成却无法更新"）。此时走纯退出，由已等待的
/// 更新助手完成替换并用新 exe 重启（关机路径 `ensure_helper_for_shutdown`
/// 会兜底补唤醒助手）。
#[utoipa::path(
    post,
    path = "/api/system/restart",
    operation_id = "post_api_system_restart",
    tag = "system",
    responses(
        (status = 200, description = "已开始优雅关闭，后继进程正在生成", body = DataEnvelope<String>),
        (status = 500, description = "后继进程生成失败", body = ErrorResponse),
    )
)]
pub async fn restart_app(State(state): State<AppState>) -> Result<Json<Value>, ApiError> {
    // P2-9 安卓门：桌面重启链对安卓是进程级硬杀（前台服务连坐 + 端口文件残留）
    if let Some(message) = android_lifecycle_rejection() {
        tracing::info!("安卓构建：拒绝端内重启请求");
        return Err(ApiError::BadRequest(message));
    }
    if state.updater.has_pending_update() {
        // 生命周期事件：重启是关键用户操作，info 留痕（分支措辞与实际行为一致，
        // 便于从日志区分"生成后继"与"助手替换后重启"两种重启路径）
        tracing::info!("收到重启请求：存在待应用更新，退出后由更新助手替换并重启新版本");
    } else {
        tracing::info!("收到重启请求，生成后继进程并开始优雅关闭");
        crate::launcher::spawn_restart_successor().map_err(ApiError::Internal)?;
    }
    // 通知 launcher 优雅关闭当前进程（新进程会等待实例锁释放）
    let _ = state.shutdown_tx.send(());
    // watchdog：优雅关闭挂死时强制退出，释放实例锁供新进程启动（A4 统一）
    crate::launcher::spawn_exit_watchdog(30);
    Ok(data(Value::String("正在重启".into())))
}

/// POST /api/system/shutdown — 优雅关闭（通知 launcher 执行完整关闭流程）
///
/// 不再使用 exit(0)；launcher 收到 shutdown_tx 信号后依次停止 Engine/Scheduler/
/// Bridge/Tray/Axum，所有服务在各自 event loop 内清理资源后再退出进程。
/// 若 30s 后仍未退出（优雅关闭挂死），最后防线才是 exit(0)。
#[utoipa::path(
    post,
    path = "/api/system/shutdown",
    operation_id = "post_api_system_shutdown",
    tag = "system",
    responses(
        (status = 200, description = "已开始优雅关闭", body = DataEnvelope<String>),
    )
)]
pub async fn shutdown_app(State(state): State<AppState>) -> Result<Json<Value>, ApiError> {
    // P2-9 安卓门：exit watchdog 硬杀全进程会带走前台服务，停止应用交由系统方式
    if let Some(message) = android_lifecycle_rejection() {
        tracing::info!("安卓构建：拒绝端内关闭请求");
        return Err(ApiError::BadRequest(message));
    }
    // 生命周期事件：关闭是关键用户操作，info 留痕
    tracing::info!("收到关闭请求，开始优雅关闭");
    // 通知 launcher 开始优雅关闭
    let _ = state.shutdown_tx.send(());
    // watchdog：30s 后若仍存活则强制退出（所有服务本应在 30s 内完成清理）
    crate::launcher::spawn_exit_watchdog(30);
    Ok(data(Value::String("正在关闭".into())))
}

/// POST /api/agree — 用户同意协议（设置向导完成）
#[utoipa::path(
    post,
    path = "/api/agree",
    operation_id = "post_api_agree",
    tag = "system",
    responses(
        (status = 200, description = "同意时间已写入 config/.agreed", body = DataEnvelope<String>),
        (status = 500, description = "标记文件写入失败", body = ErrorResponse),
    )
)]
pub async fn agree_terms(State(state): State<AppState>) -> Result<Json<Value>, ApiError> {
    // 标记用户已同意协议（写入配置或标记文件）
    let config_dir = state.config.base_path().join("config");
    let agreed_file = config_dir.join(".agreed");
    tokio::fs::write(&agreed_file, chrono::Utc::now().to_rfc3339()).await?;
    Ok(data(Value::String("ok".into())))
}

/// GET /api/health — 健康检查
///
/// 样板域全链路参考实现：handler 直接返回强类型 `Json<DataEnvelope<HealthData>>`，
/// 线格式与旧 `data(json!({...}))` 完全一致（`{"data":{"status":"ok","version":…}}`），
/// 后续域批次可照此把注解 DTO 升级为真实返回类型。
#[utoipa::path(
    get,
    path = "/api/health",
    operation_id = "get_api_health",
    tag = "system",
    responses(
        (status = 200, description = "服务存活与版本信息", body = DataEnvelope<HealthData>),
    )
)]
pub async fn health_check() -> Json<DataEnvelope<HealthData>> {
    Json(DataEnvelope {
        data: HealthData {
            status: "ok".to_string(),
            version: env!("CARGO_PKG_VERSION").to_string(),
        },
    })
}

/// GET /api/init-status — 初始化状态
#[utoipa::path(
    get,
    path = "/api/init-status",
    operation_id = "get_api_init_status",
    tag = "system",
    responses(
        (status = 200, description = "协议同意状态与环境就绪明细", body = DataEnvelope<InitStatusData>),
    )
)]
pub async fn init_status(State(state): State<AppState>) -> Result<Json<Value>, ApiError> {
    let config_dir = state.config.base_path().join("config");
    let agreed = config_dir.join(".agreed").exists();
    let env_status = state.environment.status();
    let password_decryption_failed = state.config.has_decryption_error();
    Ok(data(serde_json::json!({
        "agreed": agreed,
        "ready": env_status.capability_ready,
        "password_decryption_failed": password_decryption_failed,
        "environment": {
            "uv_ready": env_status.uv_ready,
            "python_ready": env_status.python_ready,
            "worker_ready": env_status.worker_ready,
            "manifest_current": env_status.manifest_current,
            "playwright_ready": env_status.playwright_ready,
            "system_browser_ready": env_status.system_browser_ready,
            "ocr_enabled": env_status.ocr_enabled,
            "ocr_ready": env_status.ocr_ready,
            "capability_ready": env_status.capability_ready,
            "stage": format!("{:?}", env_status.stage),
            "progress": env_status.progress,
            "last_error": env_status.last_error,
        },
    })))
}

/// 日志尾部读取的最大字节数（512KB）
///
/// 日志文件可能达数百 MB，而 limit（≤2000 条）对应的最新日志绝大多数场景
/// 都在尾部 512KB 内，全量读入内存再解析纯属浪费。
const LOG_TAIL_BYTES: u64 = 512 * 1024;

/// 读取日志文件尾部（最多 [`LOG_TAIL_BYTES`] 字节），文件较小时全读
///
/// 从中间位置起读时，首行可能是不完整的行（且可能以残缺的多字节 UTF-8
/// 字符开头），统一丢弃第一行；其余行保证完整。
/// `pub(crate)` 供 `routes::debug::feedback_bundle` 复用（同文件内尾段语义）。
pub(crate) fn read_log_tail(path: &std::path::Path) -> Option<String> {
    read_log_range_tail(path, 0, None, LOG_TAIL_BYTES).map(|(content, _)| content)
}

/// 按文件内边界读取尾部。返回实际读入的字节数，供多个文件共用同一读取预算。
fn read_log_range_tail(
    path: &std::path::Path,
    start: u64,
    end: Option<u64>,
    budget: u64,
) -> Option<(String, u64)> {
    use std::io::{Read, Seek, SeekFrom};
    let mut file = std::fs::File::open(path).ok()?;
    let size = file.metadata().ok()?.len();
    let end = end.unwrap_or(size).min(size);
    let offset = start.max(end.saturating_sub(budget));
    let len = end.checked_sub(offset)?;
    file.seek(SeekFrom::Start(offset)).ok()?;
    let mut bytes = Vec::with_capacity(len as usize);
    file.take(len).read_to_end(&mut bytes).ok()?;
    let content = String::from_utf8_lossy(&bytes);
    let tail = if offset > start {
        content.split_once('\n').map_or("", |(_, tail)| tail)
    } else {
        &content
    };
    Some((tail.to_owned(), bytes.len() as u64))
}

/// 按实际轮转顺序读取本次运行的最新日志，覆盖午夜前后的文件。
fn read_session_logs(
    files: &[crate::logging::SessionLogFile],
    limit: usize,
) -> Vec<crate::web::state::LogEntry> {
    let mut entries = Vec::new();
    let mut budget = LOG_TAIL_BYTES;
    for file in files {
        if entries.len() >= limit || budget == 0 {
            break;
        }
        if let Some((content, bytes)) =
            read_log_range_tail(&file.path, file.start_offset, file.end_offset, budget)
        {
            entries.extend(
                content
                    .lines()
                    .rev()
                    .filter_map(parse_tracing_json_log)
                    .take(limit - entries.len()),
            );
            budget -= bytes;
        }
    }
    entries.reverse();
    entries
}

/// 解析 GET /api/logs 的 `limit` 查询参数
///
/// 缺省 / 非数字 / `0` 一律回退默认 200——`0` 会让 `take(0)` 得到空数组，等同
/// 坏参而非"真要 0 条"；超出上限时钳制到 2000，避免传 99999999 全量解析 MB 级日志。
fn parse_limit_param(raw: Option<&str>) -> usize {
    raw.and_then(|s| s.parse::<usize>().ok())
        .filter(|&n| n > 0)
        .unwrap_or(200)
        .min(2000)
}

/// GET /api/logs — 读取本次运行的最新日志（实时日志通过 WebSocket 推送）
///
/// 日志文件为 tracing JSON 格式（每行一个 JSON 对象），解析后返回前端期望的
/// `LogEntry[]`（`{timestamp, level, message, source}`）。
pub async fn fetch_logs(
    State(state): State<AppState>,
    Query(params): Query<std::collections::HashMap<String, String>>,
) -> Result<Json<Value>, ApiError> {
    let limit = parse_limit_param(params.get("limit").map(String::as_str));
    let logs_dir = crate::utils::paths::logs_dir(&state.config.base_path());
    // 日志文件尾部读取和 JSON 解析涉及阻塞 I/O 与 CPU 密集操作，
    // 整体放入 spawn_blocking 避免阻塞 tokio worker 线程
    let entries = tokio::task::spawn_blocking(move || {
        read_session_logs(&crate::logging::session_log_files(&logs_dir), limit)
    })
    .await
    .map_err(|e| ApiError::Internal(format!("日志读取任务失败: {e}")))?;
    Ok(data(serde_json::to_value(entries)?))
}

/// 解析 tracing JSON 日志行为 LogEntry
///
/// tracing json 格式：`{"timestamp":"...","level":"INFO","fields":{"message":"..."},"target":"..."}`
/// 保留所有级别；是否展示由前端筛选器决定，保证刷新历史与实时日志一致。
/// 结构化字段拼接到消息尾部（` key=value`），与 WS 实时条目（BroadcastLayer）信息量对齐。
fn parse_tracing_json_log(line: &str) -> Option<crate::web::state::LogEntry> {
    let v: serde_json::Value = serde_json::from_str(line.trim()).ok()?;
    let level = v
        .get("level")
        .and_then(|x| x.as_str())
        .unwrap_or("INFO")
        .to_string();
    let timestamp = v
        .get("timestamp")
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .to_string();
    let fields = v.get("fields").and_then(|f| f.as_object());
    let mut message = fields
        .and_then(|f| f.get("message"))
        .and_then(|m| m.as_str())
        .unwrap_or("")
        .to_string();
    if let Some(fields) = fields {
        for (key, value) in fields {
            if key == "message" {
                continue;
            }
            // 字符串值不带引号（对齐 tracing Debug 渲染的可读性），其余用紧凑 JSON
            let rendered = match value {
                serde_json::Value::String(s) => s.clone(),
                other => other.to_string(),
            };
            message.push_str(&format!(" {key}={rendered}"));
        }
    }
    let source =
        crate::web::state::normalize_source(v.get("target").and_then(|x| x.as_str()).unwrap_or(""));
    Some(crate::web::state::LogEntry::new(
        level, message, timestamp, source,
    ))
}

// ---- 日志导出 ----

/// 日志导出包总量上限（50MiB，对齐 feedback-bundle 资源上限，防内存 zip 失控）
const LOG_EXPORT_MAX_TOTAL_BYTES: usize = 50 * 1024 * 1024;

/// 导出包内的单个文件（包内相对路径 + 内容）
type CollectedFile = (String, Vec<u8>);

/// 列出目录下文件名满足谓词的普通文件（目录不存在返回空集）
fn list_files_where(dir: &std::path::Path, pred: impl Fn(&str) -> bool) -> Vec<std::path::PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter_map(|e| {
            let name = e.file_name();
            let name = name.to_str()?;
            (pred(name) && e.path().is_file()).then_some(e.path())
        })
        .collect()
}

/// 收集日志导出包的文件清单（纯同步，供 spawn_blocking 调用与单测直测）
///
/// 覆盖 `logs/app.log*`（按本地日期轮转）与
/// `logs/login_history/*.jsonl`。按文件名降序（新→旧）读取，总量超过
/// `max_total_bytes` 时跳过并记录说明（先读 metadata 防止把超限大文件整块
/// 读入内存），单文件读取失败也只记说明，绝不中断导出。
fn collect_log_export_files(
    base: &std::path::Path,
    max_total_bytes: usize,
) -> (Vec<CollectedFile>, Vec<String>) {
    let mut files: Vec<CollectedFile> = Vec::new();
    let mut notes: Vec<String> = Vec::new();
    let mut total = 0usize;

    let mut log_files = list_files_where(&base.join("logs"), |n| n.starts_with("app.log"));
    let mut history_files = list_files_where(&base.join("logs").join("login_history"), |n| {
        n.ends_with(".jsonl")
    });
    // 文件名降序 = 新→旧：超限时优先保留较新文件
    log_files.sort_by(|a, b| b.file_name().cmp(&a.file_name()));
    history_files.sort_by(|a, b| b.file_name().cmp(&a.file_name()));

    for (path, rel_prefix) in log_files
        .into_iter()
        .map(|p| (p, "logs"))
        .chain(history_files.into_iter().map(|p| (p, "login_history")))
    {
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let rel = format!("{rel_prefix}/{name}");
        let size = std::fs::metadata(&path)
            .map(|m| m.len() as usize)
            .unwrap_or(0);
        if total + size > max_total_bytes {
            notes.push(format!("文件 {rel} 会使总量超出 50MiB 上限，已跳过"));
            continue;
        }
        match std::fs::read(&path) {
            Ok(bytes) => {
                total += bytes.len();
                files.push((rel, bytes));
            }
            Err(e) => notes.push(format!("读取 {rel} 失败: {e}")),
        }
    }
    (files, notes)
}

/// GET /api/logs/export — 导出日志压缩包（zip，供随 bug 上传排查）
///
/// 包内内容：
/// - `logs/`：全部 app.log* 轮转文件（当前 + 历史）
/// - `login_history/`：登录历史 JSONL
/// - `meta.json`：版本/平台/生成时间 + 脱敏配置摘要（仅布尔位 `has_password`，
///   不含密码明文与加密配置原文）+ 环境就绪状态
/// - `README.txt`：内容与隐私口径说明；截断/读取失败逐条记录，不以 500 打断导出
pub async fn export_logs(
    State(config): State<Arc<dyn crate::config::ConfigApi>>,
    State(environment): State<Arc<dyn crate::environment::EnvironmentApi>>,
) -> Result<impl IntoResponse, ApiError> {
    use std::io::{Cursor, Write};
    use zip::write::SimpleFileOptions;

    let base = config.base_path();
    let rt = config.runtime_snapshot();
    let settings = config.load_settings_async().await;
    let env_status = environment.status();
    let now = chrono::Local::now();
    let stamp = now.format("%Y%m%d-%H%M%S").to_string();

    // meta 脱敏口径与 feedback-bundle 一致：凭据只给 has_password 布尔位
    let meta = serde_json::json!({
        "version": env!("CARGO_PKG_VERSION"),
        "platform": std::env::consts::OS,
        "arch": std::env::consts::ARCH,
        "generated_at": now.to_rfc3339(),
        "exe_path": std::env::current_exe().ok(),
        "base_path": base,
        "autostart": super::autostart::diagnostic_status(base.clone()).await,
        "autostart_cached_enabled": settings.global.app.autostart_enabled,
        "log_level": settings.global.logging.level,
        "log_file_enabled": settings.global.logging.file_enabled,
        "log_retention_days": settings.global.logging.retention_days,
        "browser_channel": rt.browser.browser_channel,
        "active_profile": rt.profile.id,
        "auth_url": rt.profile.auth_url,
        "isp": rt.profile.isp,
        "has_password": !rt.profile.password.as_str().is_empty(),
        "environment": {
            "uv_ready": env_status.uv_ready,
            "python_ready": env_status.python_ready,
            "worker_ready": env_status.worker_ready,
            "manifest_current": env_status.manifest_current,
            "playwright_ready": env_status.playwright_ready,
            "system_browser_ready": env_status.system_browser_ready,
            "ocr_enabled": env_status.ocr_enabled,
            "ocr_ready": env_status.ocr_ready,
        },
    });

    // 目录遍历 + 文件读取为阻塞 I/O，放入 spawn_blocking 避免阻塞 tokio worker
    let collect_base = base.clone();
    let (files, notes) = tokio::task::spawn_blocking(move || {
        collect_log_export_files(&collect_base, LOG_EXPORT_MAX_TOTAL_BYTES)
    })
    .await
    .map_err(|e| ApiError::Internal(format!("日志收集任务失败: {e}")))?;

    let mut readme = String::new();
    readme.push_str("Campus-Auth 日志导出包\n=======================\n\n");
    readme.push_str(&format!(
        "- 导出时间：{}\n",
        now.format("%Y-%m-%d %H:%M:%S")
    ));
    readme.push_str(&format!("- 版本：{}\n", env!("CARGO_PKG_VERSION")));
    readme.push_str("- logs/：运行日志（tracing JSON 格式，每行一个事件）\n");
    readme.push_str("- login_history/：登录历史（JSONL）\n");
    readme.push_str(
        "- meta.json：环境与配置脱敏摘要（不含密码明文与加密配置原文）\n\n请连同 bug 描述一并上传。\n",
    );
    if !notes.is_empty() {
        readme.push_str("\n注意：\n");
        for note in &notes {
            readme.push_str(&format!("- {note}\n"));
        }
    }

    // 内存打 zip（与 feedback-bundle 同款：Deflated + 0o644）
    let mut buf = Cursor::new(Vec::new());
    {
        let mut zw = zip::ZipWriter::new(&mut buf);
        let opts = SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated)
            .unix_permissions(0o644);
        let mut write_entry = |name: &str, bytes: &[u8]| -> Result<(), ApiError> {
            zw.start_file(name, opts)
                .map_err(|e| ApiError::Internal(format!("写入日志包失败: {e}")))?;
            zw.write_all(bytes)
                .map_err(|e| ApiError::Internal(format!("写入日志包失败: {e}")))?;
            Ok(())
        };
        write_entry("README.txt", readme.as_bytes())?;
        write_entry("meta.json", meta.to_string().as_bytes())?;
        for (rel, bytes) in &files {
            write_entry(rel, bytes)?;
        }
        zw.finish()
            .map_err(|e| ApiError::Internal(format!("写入日志包失败: {e}")))?;
    }
    let bytes = buf.into_inner();
    let filename = format!("campus-auth-logs-{stamp}.zip");
    Ok((
        [
            (header::CONTENT_TYPE, "application/zip".to_string()),
            (
                header::CONTENT_DISPOSITION,
                format!("attachment; filename=\"{filename}\""),
            ),
        ],
        bytes,
    ))
}

/// GET /api/check-update — 检查更新
///
/// 返回字段对齐前端契约：`has_update`(bool) / `latest`(string) / `current`(string) /
/// `error`(string,可选)。网络路径同下载：显式代理（设置 use_proxy）优先，
/// 未配置跟随系统代理。
pub async fn check_update(
    State(updater): State<Arc<dyn UpdaterApi>>,
) -> Result<Json<Value>, ApiError> {
    let current = env!("CARGO_PKG_VERSION").to_string();
    match updater.check_update().await {
        Ok(Some(info)) => Ok(data(info)),
        Ok(None) => Ok(data(serde_json::json!({
            "has_update": false,
            "current": current,
            "latest": current,
        }))),
        Err(e) => Ok(data(serde_json::json!({
            "has_update": false,
            "current": current,
            "latest": current,
            "error": e.to_string(),
        }))),
    }
}

/// 上次更新检查状态载荷（`updater::LastCheckState` 的线格式镜像，字段一一对应；
/// 漂移由 `update_state_data_matches_last_check_state_wire_shape` 守卫钉住）
#[derive(Debug, Default, Serialize, ToSchema)]
pub struct UpdateStateData {
    /// 上次检查时间（UTC RFC3339；从未检查过为空串）
    pub last_check_at: String,
    /// 是否发现更新（检查失败时为 false）
    pub has_update: bool,
    /// 远程最新版本号（检查失败或从未检查为空串）
    pub latest_version: String,
    /// 上次检查失败原因（成功时为空串）
    pub error: String,
    /// 远程发布是否缺少当前平台的安装包（区分"已是最新"与"无本平台包"）
    pub platform_unavailable: bool,
    /// 已见过的最高清单版本（版本回滚保护记忆；空串 = 尚无记录）
    pub highest_seen_version: String,
    /// `highest_seen_version` 对应的更新通道键（"stable"/"prerelease"/"all"）
    pub highest_seen_channel: String,
}

/// GET /api/update-state — 上次更新检查状态（设置页"上次检查时间"数据源）
///
/// 只读回放 `update/last_check.json`：手动"立即检查"与后台自动检查成功/失败
/// 都会刷新；文件缺失（从未检查过）时各字段为默认空值，由前端显示"从未检查"。
#[utoipa::path(
    get,
    path = "/api/update-state",
    operation_id = "get_api_update_state",
    tag = "system",
    responses(
        (status = 200, description = "上次更新检查状态（从未检查过时字段为默认空值）", body = DataEnvelope<UpdateStateData>),
        (status = 500, description = "状态序列化失败", body = ErrorResponse),
    )
)]
pub async fn update_state(
    State(updater): State<Arc<dyn UpdaterApi>>,
) -> Result<Json<Value>, ApiError> {
    let state = updater.last_check_state().unwrap_or_default();
    Ok(data(serde_json::to_value(state)?))
}

/// 前端"检查更新"已确认的版本快照（请求体，可省略）
///
/// 省略时服务端重新拉取清单（兼容旧调用方）；提供时必须三项齐备且通过
/// 安全校验（URL 白名单 / 摘要格式 / semver 比较），任一不通过即回退重查。
/// 目的：消除"检查更新展示 v5.0.1 → 点击更新时服务端重查已发布 v5.0.2"的
/// 版本漂移窗口，同时省一次全量清单 + sha 伴随文件拉取。
#[derive(Debug, Default, Deserialize)]
pub struct ApplyUpdateBody {
    /// 已确认的目标版本号
    version: Option<String>,
    /// 已确认的下载包 URL
    url: Option<String>,
    /// 已确认的下载包 SHA256（64 位 hex）
    sha256: Option<String>,
}

impl ApplyUpdateBody {
    /// 三项齐备且通过安全校验时，构造可直接下发的 [`UpdateInfo`]
    ///
    /// 任一校验不通过返回 `None`，调用方回退到服务端重新拉取清单。
    /// `updater` 用于查询版本单调闸门：pin 不走清单，但回滚保护记忆仍适用。
    fn into_pinned(self, updater: &dyn UpdaterApi) -> Option<crate::updater::UpdateInfo> {
        let (version, url, sha256) = (self.version?, self.url?, self.sha256?);
        // 与下载路径同一白名单：https 放行，http 仅精确回环。
        // pin 允许任意 https host 并未放宽信任面——release_source_url 本就
        // 可由 config API 修改且走同一白名单
        if !crate::updater::check::is_allowed_update_url(&url) {
            tracing::warn!(%url, "拒绝固定版本更新：URL 未通过白名单校验");
            return None;
        }
        // 摘要须为 64 位 hex（后续 download_and_verify 仍会复核一次内容）
        if sha256.len() != 64 || !sha256.bytes().all(|b| b.is_ascii_hexdigit()) {
            tracing::warn!("拒绝固定版本更新：SHA256 格式非法");
            return None;
        }
        // 版本闸门：与 helper 侧 pending_version_allowed、启动路径 U3 校验、上传包
        // 提取版本闸门同口径——不高于当前版本的请求在入口就拒绝，不让它走到
        // 下载与替换阶段才被拦下
        let current = semver::Version::parse(env!("CARGO_PKG_VERSION")).ok()?;
        let remote = semver::Version::parse(&version).ok()?;
        if !crate::updater::check::compare_versions(&current, &remote) {
            tracing::warn!(%version, "拒绝固定版本更新：不高于当前版本");
            return None;
        }
        // pin 不走清单（省一次全量清单 + sha 伴随文件拉取），因此天然绕过清单
        // 路径的版本单调闸门；此处补同一闸门：pinned version 落在
        // 「> 当前 && < 同通道已见最高」区间即疑似驱动降级安装（前端快照可能
        // 是重放的旧版本），warn 后回退 `None` 走服务端重查——重查路径自带
        // ensure_manifest_not_rollback 与签名校验
        if !updater.pinned_version_allowed(&version) {
            tracing::warn!(%version, "拒绝固定版本更新：低于同通道已见最高版本（疑似回滚），回退服务端重查");
            return None;
        }
        Some(crate::updater::UpdateInfo {
            current_version: env!("CARGO_PKG_VERSION").to_string(),
            latest_version: version,
            update_available: true,
            url,
            sha256,
            // size 不参与下载（进度取响应 Content-Length），pin 路径置空无副作用
            size: None,
            notes: None,
            release_date: None,
            platform_unavailable: false,
            // pin 路径不收前端提供的本地包信息：条目由服务端在应用阶段自行扫描，
            // 请求体里"用哪个本地文件"属可伪造输入，一律不采信（见
            // UpdaterService::download_stage_and_pending 的本地优先分支）
            local_package: None,
        })
    }
}

/// POST /api/system/update — 执行更新（下载 zip 到 staging 并触发助手替换）
///
/// 请求体可携带"检查更新"阶段已确认的版本快照（version/url/sha256）以固定版本；
/// 省略或校验不通过时服务端重新拉取清单（行为与旧版一致）。
/// 检查与下载使用同一网络路径（显式代理优先，未配置跟随系统代理）。
pub async fn apply_update(
    State(updater): State<Arc<dyn UpdaterApi>>,
    body: Option<Json<ApplyUpdateBody>>,
) -> Result<Json<Value>, ApiError> {
    let info = match body.and_then(|Json(b)| b.into_pinned(updater.as_ref())) {
        Some(pinned) => {
            tracing::info!(version = %pinned.latest_version, "使用前端确认的固定版本");
            pinned
        }
        None => updater
            .check_update()
            .await
            .map_err(|e| ApiError::Internal(format!("检查更新失败: {e}")))?
            .ok_or_else(|| ApiError::BadRequest("当前已是最新版本，无需更新".into()))?,
    };
    tracing::info!(version = %info.latest_version, "开始下载并暂存更新");
    updater.apply_update(&info).await.map_err(|e| {
        tracing::warn!(version = %info.latest_version, "应用更新失败: {e}");
        ApiError::from(e)
    })?;
    Ok(data(serde_json::json!({
        "message": "更新已暂存，重启后生效",
        "version": info.latest_version,
    })))
}

/// 手动选择安装包的请求体上限：与下载路径同口径（`MAX_UPDATE_ARCHIVE_BYTES`）
/// 再加 1 MiB 余量给 multipart 边界与字段头。
pub(crate) const UPDATE_PACKAGE_BODY_LIMIT: usize =
    crate::updater::download::MAX_UPDATE_ARCHIVE_BYTES as usize + 1024 * 1024;

/// POST /api/system/update-package — 用手动选择的本地安装包执行更新
///
/// body 为 `multipart/form-data`，字段名 `file`（浏览器 `<input type="file">` 提交的
/// 压缩包）。与本地包复用（扫描 `update/` 目录并比对远程清单摘要）不同，本端点接受
/// **任何**能解出可执行文件的包：用户显式指定"就装这个包"，自编译包/镜像重打包的包
/// 摘要必然不匹配远程清单，不能因此拒绝。信任级别的下降是用户显式选择的结果，
/// 具体约束见 [`crate::updater::UpdaterService::apply_uploaded_package`]。
///
/// **不把整包读进内存**：压缩包可达数百 MB，`field.bytes()` 会同时持有 axum 缓冲与
/// Vec 两份副本。改为把 multipart 分块流式写入系统临时文件，再把**路径**交给更新器
/// （更新器以流式复制写入 staging，并在复制中按上限拒绝超限内容）。
pub async fn apply_update_package(
    State(updater): State<Arc<dyn UpdaterApi>>,
    mut multipart: axum::extract::Multipart,
) -> Result<Json<Value>, ApiError> {
    while let Some(mut field) = multipart
        .next_field()
        .await
        .map_err(|e| ApiError::BadRequest(format!("multipart 解析失败: {e}")))?
    {
        if field.name() != Some("file") {
            continue;
        }
        let file_name = field.file_name().unwrap_or_default().to_string();
        // 流式落临时文件：分块写盘，内存占用与包大小无关
        let mut tmp = tempfile::Builder::new()
            .prefix("campus-auth-upload-")
            .tempfile()
            .map_err(|e| ApiError::Internal(format!("创建临时文件失败: {e}")))?;
        let mut written: u64 = 0;
        loop {
            let chunk = field
                .chunk()
                .await
                .map_err(|e| ApiError::BadRequest(format!("读取上传数据失败: {e}")))?;
            let Some(chunk) = chunk else { break };
            written += chunk.len() as u64;
            if written > crate::updater::download::MAX_UPDATE_ARCHIVE_BYTES {
                return Err(ApiError::BadRequest(format!(
                    "安装包超过大小上限（{} MB）",
                    crate::updater::download::MAX_UPDATE_ARCHIVE_BYTES / 1024 / 1024
                )));
            }
            std::io::Write::write_all(tmp.as_file_mut(), &chunk)
                .map_err(|e| ApiError::Internal(format!("写入临时文件失败: {e}")))?;
        }
        if written == 0 {
            return Err(ApiError::BadRequest("上传的安装包为空".into()));
        }
        tracing::info!(file = %file_name, size = written, "收到手动选择的安装包");
        let version = updater
            .apply_uploaded_package(&file_name, tmp.path())
            .await
            .map_err(|e| {
                tracing::warn!(file = %file_name, "使用上传的安装包失败: {e}");
                ApiError::from(e)
            })?;
        return Ok(data(serde_json::json!({
            "message": "更新已暂存，重启后生效",
            "version": version,
        })));
    }
    Err(ApiError::BadRequest("缺少 file 字段".into()))
}

/// 自定义通道是否可用：必须是已存在的文件
///
/// 与 [`crate::browser::is_channel_available`] 的 custom 分支同口径（那也是
/// `Path::is_file()`），确保 `/api/browsers` 的 `installed` 与真实可用性一致。
/// 抽为独立函数以便单测覆盖，无需构造完整 `AppState`。
fn custom_channel_installed(custom_path: &str) -> bool {
    std::path::Path::new(custom_path.trim()).is_file()
}

/// GET /api/browsers — 可用浏览器列表
///
/// Playwright 管理的浏览器按实际缓存分别探测；核心引导默认只安装 Chromium。
pub async fn list_browsers(State(state): State<AppState>) -> Result<Json<Value>, ApiError> {
    let settings = state.config.load_settings_async().await;
    // 判定基于 Playwright registry 与安装完成标记（见 environment::browser_registry），
    // 不再以「缓存目录非空」为准
    let chromium_installed = state.environment.browser_engine_ready("chromium");
    let firefox_installed = state.environment.browser_engine_ready("firefox");
    let webkit_installed = state.environment.browser_engine_ready("webkit");
    let custom_path = &settings.global.browser.browser_custom_path;
    let edge_installed = is_edge_installed();
    let chrome_installed = is_chrome_installed();
    let mut browsers = vec![
        serde_json::json!({ "name": "Chromium", "channel": "chromium", "engine": "chromium", "installed": chromium_installed }),
        serde_json::json!({ "name": "Edge", "channel": "msedge", "engine": "chromium", "installed": edge_installed }),
        serde_json::json!({ "name": "Chrome", "channel": "chrome", "engine": "chromium", "installed": chrome_installed }),
        serde_json::json!({ "name": "Firefox", "channel": "firefox", "engine": "firefox", "installed": firefox_installed }),
        serde_json::json!({ "name": "WebKit", "channel": "webkit", "engine": "webkit", "installed": webkit_installed }),
    ];
    if !custom_path.is_empty() {
        // 此前硬编码 installed=true，路径不存在时仍报已安装，与同响应中托管引擎的
        // 真实探测结果自相矛盾（前端据此渲染会误导用户）
        browsers.insert(
            0,
            serde_json::json!({
                "name": "自定义浏览器",
                "channel": "custom",
                "engine": settings.global.browser.custom_browser_engine,
                "path": custom_path,
                "installed": custom_channel_installed(custom_path),
                "custom": true,
            }),
        );
    }
    Ok(data(serde_json::json!({
        "browsers": browsers,
        "current": settings.global.browser.browser_channel,
    })))
}

#[derive(Debug, Default, Deserialize)]
pub struct InstallPlaywrightQuery {
    browser: Option<String>,
}

fn normalize_playwright_browser(browser: Option<&str>) -> Result<String, ApiError> {
    // 空串与省略语义等价（WEB-8）：?browser=（空值）此前被 trim 后仍非空校验
    // 拒绝 400，现统一回退 chromium
    let browser = browser
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("chromium")
        .to_ascii_lowercase();
    if matches!(browser.as_str(), "chromium" | "firefox" | "webkit") {
        Ok(browser)
    } else {
        Err(ApiError::BadRequest(format!(
            "不支持安装浏览器 {browser:?}，仅支持 chromium/firefox/webkit"
        )))
    }
}

fn should_explicitly_install_after_ensure(
    browser: &str,
    playwright_ready_before: bool,
    playwright_ready_after: bool,
) -> bool {
    // 引导刚装完 chromium（false→true）时跳过重复安装；引导因系统浏览器存在
    // 而跳过下载时（after 仍为 false）必须显式安装——此前以 capability_ready
    // 为判据，该场景下首次点击永远装不上却返回成功
    !(browser == "chromium" && !playwright_ready_before && playwright_ready_after)
}

async fn perform_playwright_install(
    environment: &dyn crate::environment::EnvironmentApi,
    browser: &str,
) -> Result<(), crate::environment::EnvironmentError> {
    let playwright_ready_before = environment.status().playwright_ready;
    environment.ensure_capability().await?;
    let playwright_ready_after = environment.status().playwright_ready;
    if should_explicitly_install_after_ensure(
        browser,
        playwright_ready_before,
        playwright_ready_after,
    ) {
        environment.install_playwright_browser(browser).await?;
    }
    Ok(())
}

/// POST /api/install/playwright — 安装 Playwright 管理浏览器
///
/// `?browser=chromium|firefox|webkit`；省略参数保持旧行为，默认 Chromium。
/// 请求会等待安装完成：后端失败直接返回错误，避免前端只能长时间轮询猜测结果。
#[utoipa::path(
    post,
    path = "/api/install/playwright",
    operation_id = "post_api_install_playwright",
    tag = "system",
    params(
        ("browser" = Option<String>, Query, description = "要安装的浏览器引擎：chromium/firefox/webkit；省略或空值回退 chromium"),
    ),
    responses(
        (status = 200, description = "安装完成", body = DataEnvelope<InstallPlaywrightData>),
        (status = 400, description = "不支持的浏览器名", body = ErrorResponse),
        (status = 500, description = "下载或安装失败", body = ErrorResponse),
    )
)]
pub async fn install_playwright(
    State(environment): State<Arc<dyn crate::environment::EnvironmentApi>>,
    Query(params): Query<InstallPlaywrightQuery>,
) -> Result<Json<Value>, ApiError> {
    let browser = normalize_playwright_browser(params.browser.as_deref())?;
    tracing::info!(browser = %browser, "开始安装 Playwright 浏览器");
    perform_playwright_install(environment.as_ref(), &browser)
        .await
        .map_err(|e| {
            tracing::warn!(browser = %browser, "Playwright {browser} 安装失败: {e}");
            ApiError::Internal(format!("Playwright {browser} 安装失败: {e}"))
        })?;
    Ok(data(serde_json::json!({
        "browser": browser,
        "installed": true,
        "message": "Playwright 浏览器安装完成",
    })))
}

/// POST /api/environment/bootstrap — 初始化 Python 环境（uv sync + Chromium）
///
/// 显式按钮语义为完整重同步：即使当前状态显示就绪，也强制 uv sync 并重新
/// 验证 Worker import、版本、依赖指纹与浏览器能力。与自动 ensure 共用门，
/// 不会和后台首次使用并发改写同一个 venv。
pub async fn bootstrap_environment(
    State(environment): State<Arc<dyn crate::environment::EnvironmentApi>>,
) -> Result<Json<Value>, ApiError> {
    environment
        .retry_install()
        .await
        .map_err(|e| ApiError::Internal(format!("环境初始化失败: {e}")))?;
    let st = environment.status();
    Ok(data(serde_json::json!({
        "capability_ready": st.capability_ready,
        "uv_ready": st.uv_ready,
        "python_ready": st.python_ready,
        "worker_ready": st.worker_ready,
        "manifest_current": st.manifest_current,
        "playwright_ready": st.playwright_ready,
        "system_browser_ready": st.system_browser_ready,
        "ocr_enabled": st.ocr_enabled,
        "ocr_ready": st.ocr_ready,
        "stage": format!("{:?}", st.stage),
        "progress": st.progress,
        "last_error": st.last_error,
    })))
}

/// 下载源选择偏好线格式（`environment::MirrorChoice` 的镜像：`{"choice":"auto"}` /
/// `{"choice":"direct"}` / `{"choice":"mirror","mirror":"<前缀>"}`）
#[derive(Debug, Serialize, ToSchema)]
pub struct MirrorSelectionData {
    /// 选择：auto（自动测速）/ direct（直连优先）/ mirror（固定镜像）
    pub choice: String,
    /// 镜像前缀（choice=mirror 时必在镜像名单内；其余选择无该字段）
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mirror: Option<String>,
}

/// 单个下载源的测速结果（`environment::MirrorProbeEntry` 线格式镜像）
#[derive(Debug, Serialize, ToSchema)]
pub struct MirrorProbeEntryData {
    /// 源类型：direct（GitHub 直连）/ mirror（代理镜像）
    pub kind: String,
    /// 镜像前缀（直连为空串；选中偏好即存该值）
    pub prefix: String,
    /// 展示名（host，如 github.com / gh-proxy.com）
    pub label: String,
    /// 是否测得数据（false = 超时/失败/零字节，UI 显示「不可用」）
    pub ok: bool,
    /// 已测字节数
    pub bytes: u64,
    /// 总耗时（毫秒）
    pub elapsed_ms: u64,
    /// 实测吞吐（字节/秒，失败为 0）
    pub throughput: u64,
}

/// POST /api/environment/mirror-probe 响应载荷
#[derive(Debug, Serialize, ToSchema)]
pub struct MirrorProbeData {
    /// 当前选源偏好（与测速结果一并返回，弹窗打开即选中对应行）
    pub selected: MirrorSelectionData,
    /// 逐源实测吞吐结果
    pub results: Vec<MirrorProbeEntryData>,
}

/// PUT /api/environment/mirror-preference 响应载荷
#[derive(Debug, Serialize, ToSchema)]
pub struct MirrorPreferenceData {
    /// 保存后的选源偏好（回显）
    pub selected: MirrorSelectionData,
}

/// POST /api/environment/mirror-probe — 并发测速 GitHub 直连与各镜像源
///
/// 初始化弹窗镜像选择行的数据源：每次调用都实测（对 uv 发布资产 Range 拉取
/// 256KiB），返回逐源吞吐结果与当前选源偏好（auto/direct/mirror）。
#[utoipa::path(
    post,
    path = "/api/environment/mirror-probe",
    operation_id = "post_api_environment_mirror_probe",
    tag = "system",
    responses(
        (status = 200, description = "逐源实测吞吐结果与当前选源偏好", body = DataEnvelope<MirrorProbeData>),
        (status = 500, description = "偏好序列化失败", body = ErrorResponse),
    )
)]
pub async fn probe_environment_mirrors(
    State(environment): State<Arc<dyn crate::environment::EnvironmentApi>>,
) -> Result<Json<Value>, ApiError> {
    let results = environment.probe_mirrors().await;
    let selected = environment.mirror_choice();
    let selected = serde_json::to_value(&selected)
        .map_err(|e| ApiError::Internal(format!("选源偏好序列化失败: {e}")))?;
    Ok(data(serde_json::json!({
        "selected": selected,
        "results": results,
    })))
}

/// PUT /api/environment/mirror-preference 载荷：下载源选择偏好
#[derive(Debug, serde::Deserialize, ToSchema)]
pub struct MirrorPreferencePayload {
    /// 选择：auto（自动测速）/ direct（直连优先）/ mirror（固定镜像）
    pub choice: String,
    /// mirror 前缀（choice=mirror 时必填，须在镜像名单内）
    pub mirror: Option<String>,
}

/// PUT /api/environment/mirror-preference — 保存下载源选择偏好
///
/// 偏好落盘 `environment/mirror.json`，随后的 uv 下载 / Python 解释器下载 /
/// 镜像测速排序均按该偏好执行（显式选源跳过测速）。
#[utoipa::path(
    put,
    path = "/api/environment/mirror-preference",
    operation_id = "put_api_environment_mirror_preference",
    tag = "system",
    request_body(
        content = MirrorPreferencePayload,
        description = "下载源选择偏好（choice=mirror 时 mirror 必填且须在镜像名单内）",
    ),
    responses(
        (status = 200, description = "保存后的选源偏好（回显）", body = DataEnvelope<MirrorPreferenceData>),
        (status = 400, description = "choice 未知或 mirror 前缀不在名单内", body = ErrorResponse),
        (status = 500, description = "偏好落盘或序列化失败", body = ErrorResponse),
    )
)]
pub async fn set_mirror_preference(
    State(environment): State<Arc<dyn crate::environment::EnvironmentApi>>,
    Json(payload): Json<MirrorPreferencePayload>,
) -> Result<Json<Value>, ApiError> {
    let choice =
        crate::environment::MirrorChoice::from_api(&payload.choice, payload.mirror.as_deref())
            .map_err(ApiError::BadRequest)?;
    environment
        .set_mirror_choice(choice)
        .await
        .map_err(|e| ApiError::Internal(format!("保存镜像偏好失败: {e}")))?;
    let selected = environment.mirror_choice();
    let selected = serde_json::to_value(&selected)
        .map_err(|e| ApiError::Internal(format!("选源偏好序列化失败: {e}")))?;
    Ok(data(serde_json::json!({ "selected": selected })))
}

// ---- 文档 ----
//
// 三份指南曾各自抄一遍「嵌入兜底 → 磁盘查找 → 读文件 → 组响应」四段样板
// （编写指南 / 任务手册 / 直连指南），新增一份就要再抄一遍。现收敛为
// `GuideFile` 描述表驱动：新增指南只需在 `GUIDES` 加一行 + 在
// `static_files::GuideAsset` 补一个 `#[include]` + 注册路由 + 补 openapi。

/// 一份可经 `/api/docs/*` 提供的指南文件
struct GuideFile {
    /// 磁盘相对路径（相对运行目录或仓库根），如 `docs/guides/task-writing-guide.md`
    rel_path: &'static str,
    /// 文件名，同时作为响应体 `Content-Disposition` 里的文件名
    filename: &'static str,
}

/// 全部指南文件的描述表（路由处理函数按 `rel_path` 取用）
const TASK_WRITING_GUIDE: GuideFile = GuideFile {
    rel_path: "docs/guides/task-writing-guide.md",
    filename: "task-writing-guide.md",
};
const TASK_MANUAL: GuideFile = GuideFile {
    rel_path: "docs/guides/task-manual.md",
    filename: "task-manual.md",
};
const HTTP_LOGIN_GUIDE: GuideFile = GuideFile {
    rel_path: "docs/guides/http-login-guide.md",
    filename: "http-login-guide.md",
};

/// 便携包/开发期均可用：优先读磁盘（便于热更），缺失时回退到编译期嵌入的
/// `GuideAsset`（release 包不含 `docs/` 目录时不 404）。
#[cfg(not(feature = "no-embed"))]
fn embedded_guide(filename: &str) -> Option<String> {
    crate::web::static_files::GuideAsset::get(filename)
        .and_then(|a| String::from_utf8(a.data.into_owned()).ok())
}

#[cfg(feature = "no-embed")]
fn embedded_guide(_filename: &str) -> Option<String> {
    None
}

/// 在候选目录中查找首个存在的指南文件：运行目录 → 仓库根 → 编译期 manifest 目录。
///
/// 后两者覆盖开发期与便携包的目录深度差异（`base_path` 可能是仓库根、也可能是
/// `target/debug` 之类的子目录），保证开发时改完文档刷新即可见。
fn resolve_guide_path(base_path: &std::path::Path, rel_path: &str) -> std::path::PathBuf {
    let rel = std::path::Path::new(rel_path);
    let primary = base_path.join(rel);
    if primary.exists() {
        return primary;
    }
    if let Some(repo) = base_path.parent().and_then(|p| p.parent()) {
        let fallback = repo.join(rel);
        if fallback.exists() {
            return fallback;
        }
    }
    let manifest_fallback = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(rel);
    if manifest_fallback.exists() {
        return manifest_fallback;
    }
    primary
}

/// 读取一份指南并组响应（磁盘优先、嵌入兜底），失败时给出面向用户的 404 文案。
async fn serve_guide(
    config: &Arc<dyn crate::config::ConfigApi>,
    guide: &GuideFile,
) -> Result<Response, ApiError> {
    let path = resolve_guide_path(&config.base_path(), guide.rel_path);
    // tokio::fs 异步读取，避免同步 std::fs 阻塞 tokio worker 线程
    match tokio::fs::read_to_string(&path).await {
        Ok(content) => Ok(markdown_response(guide.filename, content)),
        Err(e) => {
            if let Some(content) = embedded_guide(guide.filename) {
                tracing::debug!("指南 {} 回退到嵌入副本: {e}", guide.filename);
                return Ok(markdown_response(guide.filename, content));
            }
            tracing::warn!("指南加载失败 ({path:?}): {e}");
            Err(ApiError::NotFound(
                "指南文件缺失，可能需要重新安装或更新软件".to_string(),
            ))
        }
    }
}

/// GET /api/docs/task-writing-guide — 任务编写指南
///
/// 优先从 `docs/guides/task-writing-guide.md` 读取并以 Markdown 文件形式返回；
/// 便携包缺 `docs/` 时回退到编译期嵌入的副本，避免 404。
/// `Content-Disposition: attachment` 使浏览器访问 URL 即弹出保存对话框。
pub async fn task_writing_guide(
    State(config): State<Arc<dyn crate::config::ConfigApi>>,
) -> Result<Response, ApiError> {
    serve_guide(&config, &TASK_WRITING_GUIDE).await
}

/// Markdown 文本以文件形式返回（与 tools.rs 的脚本直返保持一致）：
/// `attachment` 让浏览器访问 URL 即触发保存对话框；页面内「在线阅读」入口
/// （`target="_blank"` 直开）与显式 `download` 属性的链接同样落到本响应。
fn markdown_response(filename: &str, content: String) -> Response {
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "text/markdown; charset=utf-8")
        .header(
            header::CONTENT_DISPOSITION,
            format!("attachment; filename=\"{filename}\""),
        )
        .header(header::CACHE_CONTROL, "no-cache")
        .body(Body::from(content))
        .unwrap_or_else(|_| (StatusCode::INTERNAL_SERVER_ERROR, "响应构造失败").into_response())
}

/// GET /api/docs/task-manual — 任务使用手册
///
/// 与编写指南同策略：优先读磁盘 `docs/guides/task-manual.md`（便于热更），
/// 缺失时回退到编译期嵌入的副本，避免 404。`attachment` 触发保存对话框。
pub async fn task_manual(
    State(config): State<Arc<dyn crate::config::ConfigApi>>,
) -> Result<Response, ApiError> {
    serve_guide(&config, &TASK_MANUAL).await
}

/// GET /api/docs/http-login-guide — 直连请求登录使用指南
///
/// 与其余指南同策略（磁盘优先、嵌入兜底）。前端直连面板与配置向导的
/// 「打开完整使用文档」入口指向本端点，访问 URL 即弹出保存对话框。
pub async fn http_login_guide(
    State(config): State<Arc<dyn crate::config::ConfigApi>>,
) -> Result<Response, ApiError> {
    serve_guide(&config, &HTTP_LOGIN_GUIDE).await
}

// ---- 工具函数 ----
// SSRF 私网判定与安全 GET（DNS 钉扎 + 逐跳重定向校验）已统一收敛至 crate::web::ssrf

/// POST /api/worker/stop — 手动关闭浏览器（优雅停止 Python Worker）
///
/// 停止当前运行的 Worker 进程及其浏览器实例。Supervisor 保持运行，
/// 下次任务到来时会自动重新启动 Worker。
#[utoipa::path(
    post,
    path = "/api/worker/stop",
    operation_id = "post_api_worker_stop",
    tag = "system",
    responses(
        (status = 200, description = "已通知关闭 Worker", body = DataEnvelope<WorkerStopData>),
    )
)]
pub async fn stop_worker(
    State(bridge): State<Arc<dyn BridgeApi>>,
) -> Result<Json<Value>, ApiError> {
    bridge.shutdown().await;
    Ok(data(serde_json::json!({ "stopped": true })))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// P2-9 门钉住：端内重启/关闭必须且仅在 android 构建被拒
    ///
    /// 桌面退出链（spawn 后继 + exit watchdog）在安卓会硬杀承载前台服务的整个
    /// 进程并残留 `.runtime_port`；移除该门会让 android 构建静默走桌面退出路径，
    /// 此处以纯函数断言把「feature → 门」的映射锁定，供 `--features android`
    /// 构建复核（桌面测试恒验证放行分支）
    #[test]
    fn android_gate_rejects_in_app_restart_shutdown() {
        let rejection = android_lifecycle_rejection();
        assert_eq!(
            rejection.is_some(),
            cfg!(feature = "android"),
            "端内重启/关闭门必须且仅在 android 构建生效"
        );
        if let Some(message) = rejection {
            assert!(
                message.contains("系统方式"),
                "拒绝文案须指明经系统方式停止应用: {message}"
            );
        }
    }

    /// `/api/browsers` 的 custom 条目必须反映真实可用性
    ///
    /// 回归：此前硬编码 `installed: true`，`browser_custom_path` 指向不存在的文件时
    /// 仍报「已安装」，与同响应中托管引擎的真实探测自相矛盾。
    #[test]
    fn custom_browser_installed_reflects_real_path() {
        assert!(
            !custom_channel_installed(""),
            "空路径不得算已安装（该分支不会进入，但判定语义须自洽）"
        );
        assert!(!custom_channel_installed("   "), "纯空白等价于空");
        assert!(
            !custom_channel_installed(r"C:\definitely\not\here\browser.exe"),
            "不存在的路径必须报未安装"
        );

        // 目录存在但指向目录（而非可执行文件）同样不算可用
        let dir = tempfile::tempdir().unwrap();
        assert!(
            !custom_channel_installed(&dir.path().to_string_lossy()),
            "路径指向目录不算已安装"
        );

        let exe = dir.path().join("browser.exe");
        std::fs::write(&exe, b"x").unwrap();
        assert!(
            custom_channel_installed(&exe.to_string_lossy()),
            "真实存在的文件应报已安装"
        );
        // 前后空白应被容忍（与 browser::is_channel_available 的 trim 一致）
        assert!(custom_channel_installed(&format!(
            "  {}  ",
            exe.to_string_lossy()
        )));
    }

    /// 每份指南都必须同时存在于「磁盘查找表」与「rust-embed 嵌入清单」。
    ///
    /// 两处是同一份文件的两个引用点，新增指南时最容易只改一处：漏改 `#[include]`
    /// 时开发机（磁盘有文件）一切正常，只有便携包在缺 `docs/` 目录的真实用户那里
    /// 才会 404 —— 属于本地测不出来的漂移，故在此锁定。
    #[cfg(not(feature = "no-embed"))]
    #[test]
    fn every_guide_is_embedded() {
        for guide in [TASK_WRITING_GUIDE, TASK_MANUAL, HTTP_LOGIN_GUIDE] {
            let content = embedded_guide(guide.filename).unwrap_or_else(|| {
                panic!("{} 未嵌入（检查 GuideAsset 的 #[include]）", guide.filename)
            });
            assert!(
                content.starts_with('#'),
                "{} 的嵌入副本不是 Markdown 正文",
                guide.filename
            );
        }
    }

    /// 磁盘查找必须能沿「运行目录 → 仓库根 → CARGO_MANIFEST_DIR」找到仓库内的指南。
    ///
    /// 测试进程的当前目录是 crate 根（`CARGO_MANIFEST_DIR`），前两个候选按构造都不
    /// 命中，落到第三个，正好覆盖开发期这条最常走的路径。
    #[test]
    fn guide_path_falls_back_to_manifest_dir() {
        let path = resolve_guide_path(
            std::path::Path::new("target/debug"),
            HTTP_LOGIN_GUIDE.rel_path,
        );
        assert!(
            path.ends_with(
                std::path::Path::new("docs")
                    .join("guides")
                    .join("http-login-guide.md")
            ),
            "解析出的路径不正确: {path:?}"
        );
        assert!(path.exists(), "仓库内应存在直连登录指南: {path:?}");
    }

    /// 路径解析与读取共用同一份描述表：`rel_path` 写错只会得到 404，
    /// 故直接断言三份指南都能在仓库里定位到。
    #[test]
    fn all_guides_resolve_to_existing_files() {
        for guide in [TASK_WRITING_GUIDE, TASK_MANUAL, HTTP_LOGIN_GUIDE] {
            let path = resolve_guide_path(std::path::Path::new("."), guide.rel_path);
            assert!(path.exists(), "{} 无法定位: {path:?}", guide.rel_path);
        }
    }

    #[test]
    fn normalize_playwright_browser_defaults_and_validates() {
        assert_eq!(normalize_playwright_browser(None).unwrap(), "chromium");
        // WEB-8：空串与省略语义等价，回退 chromium（此前 ?browser= 直接 400）
        assert_eq!(normalize_playwright_browser(Some("")).unwrap(), "chromium");
        assert_eq!(
            normalize_playwright_browser(Some("  ")).unwrap(),
            "chromium"
        );
        assert_eq!(
            normalize_playwright_browser(Some(" Firefox ")).unwrap(),
            "firefox"
        );
        assert_eq!(
            normalize_playwright_browser(Some("WEBKIT")).unwrap(),
            "webkit"
        );
        assert!(matches!(
            normalize_playwright_browser(Some("chrome")),
            Err(ApiError::BadRequest(_))
        ));
    }

    #[test]
    fn playwright_browser_install_decision_avoids_first_chromium_duplicate() {
        // 引导刚装完 chromium（false→true）：跳过重复安装
        assert!(!should_explicitly_install_after_ensure(
            "chromium", false, true
        ));
        // 引导因系统浏览器跳过下载（false→false）：必须显式安装（此前此场景谎报成功）
        assert!(should_explicitly_install_after_ensure(
            "chromium", false, false
        ));
        // 引导前 chromium 已就绪（true→true）：显式安装保持幂等
        assert!(should_explicitly_install_after_ensure(
            "chromium", true, true
        ));
        // 非 chromium 引擎始终显式安装
        assert!(should_explicitly_install_after_ensure(
            "firefox", false, false
        ));
        assert!(should_explicitly_install_after_ensure(
            "firefox", false, true
        ));
        assert!(should_explicitly_install_after_ensure(
            "webkit", false, false
        ));
    }

    struct MockInstallEnvironment {
        ensure_fails: bool,
        install_fails: bool,
        /// ensure 前的 playwright_ready（引导前状态）
        playwright_ready_before: bool,
        /// ensure 后的 playwright_ready（模拟引导是否真的装了 chromium）
        playwright_ready_after: bool,
        ensured: std::sync::atomic::AtomicBool,
        ensure_calls: std::sync::atomic::AtomicUsize,
        install_calls: std::sync::atomic::AtomicUsize,
    }

    impl MockInstallEnvironment {
        fn new(ensure_fails: bool, install_fails: bool) -> Self {
            Self {
                ensure_fails,
                install_fails,
                playwright_ready_before: false,
                playwright_ready_after: true,
                ensured: std::sync::atomic::AtomicBool::new(false),
                ensure_calls: std::sync::atomic::AtomicUsize::new(0),
                install_calls: std::sync::atomic::AtomicUsize::new(0),
            }
        }

        fn with_playwright_ready(mut self, before: bool, after: bool) -> Self {
            self.playwright_ready_before = before;
            self.playwright_ready_after = after;
            self
        }
    }

    #[async_trait::async_trait]
    impl crate::environment::EnvironmentApi for MockInstallEnvironment {
        fn status(&self) -> crate::environment::EnvironmentStatus {
            let ready = if self.ensured.load(Ordering::SeqCst) {
                self.playwright_ready_after
            } else {
                self.playwright_ready_before
            };
            crate::environment::EnvironmentStatus {
                uv_ready: ready,
                python_ready: ready,
                worker_ready: ready,
                manifest_current: ready,
                playwright_ready: ready,
                system_browser_ready: false,
                ocr_enabled: false,
                ocr_ready: false,
                capability_ready: ready,
                stage: crate::environment::BootstrapStage::Idle,
                progress: None,
                last_error: None,
            }
        }

        fn python_path(&self) -> std::path::PathBuf {
            std::path::PathBuf::new()
        }

        async fn ensure_capability(&self) -> Result<(), crate::environment::EnvironmentError> {
            self.ensure_calls.fetch_add(1, Ordering::SeqCst);
            if self.ensure_fails {
                Err(crate::environment::EnvironmentError::Cancelled)
            } else {
                self.ensured.store(true, Ordering::SeqCst);
                Ok(())
            }
        }

        async fn install_playwright_browser(
            &self,
            _browser: &str,
        ) -> Result<(), crate::environment::EnvironmentError> {
            self.install_calls.fetch_add(1, Ordering::SeqCst);
            if self.install_fails {
                Err(crate::environment::EnvironmentError::Cancelled)
            } else {
                Ok(())
            }
        }

        async fn install_ocr_dep(&self) -> Result<(), crate::environment::EnvironmentError> {
            Ok(())
        }

        async fn remove_ocr_dep(&self) -> Result<(), crate::environment::EnvironmentError> {
            Ok(())
        }

        fn ocr_ready(&self) -> bool {
            false
        }

        fn ocr_declared(&self) -> bool {
            false
        }
        fn browser_engine_ready(&self, _engine: &str) -> bool {
            // 测试替身：不接管真实浏览器缓存探测
            false
        }
    }

    #[tokio::test]
    async fn playwright_install_propagates_core_failure_without_explicit_install() {
        let env = MockInstallEnvironment::new(true, false);
        let result = perform_playwright_install(&env, "firefox").await;
        assert!(matches!(
            result,
            Err(crate::environment::EnvironmentError::Cancelled)
        ));
        assert_eq!(env.ensure_calls.load(Ordering::SeqCst), 1);
        assert_eq!(env.install_calls.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn playwright_install_waits_for_requested_browser_and_propagates_failure() {
        let env = MockInstallEnvironment::new(false, true);
        let result = perform_playwright_install(&env, "firefox").await;
        assert!(matches!(
            result,
            Err(crate::environment::EnvironmentError::Cancelled)
        ));
        assert_eq!(env.ensure_calls.load(Ordering::SeqCst), 1);
        assert_eq!(env.install_calls.load(Ordering::SeqCst), 1);
    }

    /// 引导因系统浏览器存在而跳过 chromium 下载（false→false）时，
    /// 显式安装必须执行：此前该场景静默 no-op 却返回安装成功
    #[tokio::test]
    async fn playwright_install_installs_chromium_when_bootstrap_skipped_download() {
        let env = MockInstallEnvironment::new(false, false).with_playwright_ready(false, false);
        let result = perform_playwright_install(&env, "chromium").await;
        assert!(result.is_ok());
        assert_eq!(env.install_calls.load(Ordering::SeqCst), 1);
    }

    /// 引导刚装完 chromium（false→true）时跳过重复安装（防首次点击双下载）
    #[tokio::test]
    async fn playwright_install_skips_chromium_just_installed_by_bootstrap() {
        let env = MockInstallEnvironment::new(false, false).with_playwright_ready(false, true);
        let result = perform_playwright_install(&env, "chromium").await;
        assert!(result.is_ok());
        assert_eq!(env.install_calls.load(Ordering::SeqCst), 0);
    }

    // ============ tracing JSON 日志解析 ============

    #[test]
    fn parse_tracing_json_log_extracts_fields() {
        let line = r#"{"timestamp":"2026-08-14T01:02:03Z","level":"INFO","fields":{"message":"登录成功","task_id":"t1","attempt":2},"target":"campus_auth::login"}"#;
        let entry = parse_tracing_json_log(line).expect("应解析成功");
        assert_eq!(entry.level, "INFO");
        // 结构化字段拼接到消息尾部，与 WS 实时条目（BroadcastLayer）信息量对齐；
        // 经 JSON 往返后字段按字母序排列（serde_json 默认 BTreeMap），顺序不保证与发射一致
        assert_eq!(entry.message, "登录成功 attempt=2 task_id=t1");
        // source 经 normalize_source 归一化为五大域（login → auth）
        assert_eq!(entry.source, "auth");
        assert!(!entry.timestamp.is_empty());
    }

    #[test]
    fn parse_tracing_json_log_preserves_all_levels() {
        for level in ["TRACE", "DEBUG", "INFO", "WARN", "ERROR"] {
            let line = format!(r#"{{"level":"{level}","fields":{{"message":"x"}}}}"#);
            let entry = parse_tracing_json_log(&line).expect("级别应保留");
            assert_eq!(entry.level, level);
        }
    }

    #[test]
    fn parse_tracing_json_log_handles_invalid_and_missing_fields() {
        assert!(parse_tracing_json_log("not json").is_none());
        // 缺少 fields.message 时回退为空字符串而非报错
        let entry = parse_tracing_json_log(r#"{"level":"WARN"}"#).expect("结构不完整也应解析");
        assert_eq!(entry.message, "");
    }

    #[test]
    fn session_logs_keep_latest_entries_across_rotation() {
        use crate::logging::SessionLogFile;

        let dir = tempfile::tempdir().unwrap();
        let previous = dir.path().join("app.log.2026-12-03");
        let current = dir.path().join("app.log.2026-12-04");
        // 模拟重启前的最后一行与本次进程的第一行时间戳相同。
        let stale =
            "{\"timestamp\":\"2026-12-03 23:59:59\",\"fields\":{\"message\":\"上次运行\"}}\n";
        let first = "{\"timestamp\":\"2026-12-03 23:59:59\",\"fields\":{\"message\":\"午夜前\"}}\n";
        let second =
            "{\"timestamp\":\"2026-12-04 00:00:01\",\"fields\":{\"message\":\"午夜后\"}}\n";
        std::fs::write(&previous, format!("{stale}{first}")).unwrap();
        std::fs::write(&current, second).unwrap();
        let files = [
            SessionLogFile {
                path: current,
                start_offset: 0,
                end_offset: None,
            },
            SessionLogFile {
                path: previous,
                start_offset: stale.len() as u64,
                end_offset: Some((stale.len() + first.len()) as u64),
            },
        ];

        let entries = read_session_logs(&files, 10);
        let messages: Vec<_> = entries.iter().map(|entry| entry.message.as_str()).collect();
        assert_eq!(messages, ["午夜前", "午夜后"]);
        let newest = read_session_logs(&files, 1);
        assert_eq!(newest.len(), 1);
        assert_eq!(newest[0].message, "午夜后");
    }

    #[test]
    fn session_logs_share_one_byte_limit() {
        use crate::logging::SessionLogFile;

        let dir = tempfile::tempdir().unwrap();
        let previous = dir.path().join("app.log.2026-12-03");
        let current = dir.path().join("app.log.2026-12-04");
        std::fs::write(&previous, "{\"fields\":{\"message\":\"旧行\"}}\n").unwrap();
        let content = format!(
            "{}\n{{\"fields\":{{\"message\":\"最新行\"}}}}\n",
            "x".repeat(LOG_TAIL_BYTES as usize)
        );
        std::fs::write(&current, content).unwrap();
        let files = [
            SessionLogFile {
                path: current,
                start_offset: 0,
                end_offset: None,
            },
            SessionLogFile {
                path: previous,
                start_offset: 0,
                end_offset: None,
            },
        ];

        let entries = read_session_logs(&files, 2);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].message, "最新行");
    }

    /// limit 参数：缺省 / 非数字 / `0` / 超上限的回退与钳制
    ///
    /// 回归：`limit=0` 此前会 `take(0)` 返回空数组，等同坏参而非"要 0 条"。
    #[test]
    fn parse_limit_param_falls_back_on_zero_and_garbage() {
        assert_eq!(parse_limit_param(None), 200, "缺省回退 200");
        assert_eq!(parse_limit_param(Some("0")), 200, "0 视为坏参回退 200");
        assert_eq!(parse_limit_param(Some("abc")), 200, "非数字回退 200");
        assert_eq!(parse_limit_param(Some("")), 200, "空串回退 200");
        assert_eq!(parse_limit_param(Some("5")), 5, "合法值原样保留");
        assert_eq!(
            parse_limit_param(Some("99999999")),
            2000,
            "超上限钳制到 2000"
        );
    }

    // ============ check_update handler 级单测（内存 MockUpdaterApi，M1） ============

    use axum::body::Body;
    use axum::http::Request;
    use axum::routing::get as route_get;
    use tower::ServiceExt; // oneshot

    use crate::updater::{UpdateInfo, UpdaterError};

    enum MockOutcome {
        None,
        Info(UpdateInfo),
        Err(String),
    }

    /// (check_update 结果, pin 闸门是否放行)
    struct MockUpdaterApi(MockOutcome, bool);

    #[async_trait::async_trait]
    impl UpdaterApi for MockUpdaterApi {
        async fn check_update(&self) -> Result<Option<UpdateInfo>, UpdaterError> {
            match &self.0 {
                MockOutcome::None => Ok(None),
                MockOutcome::Info(i) => Ok(Some(i.clone())),
                MockOutcome::Err(msg) => Err(UpdaterError::HttpsRequired(msg.clone())),
            }
        }

        async fn apply_update(&self, _info: &UpdateInfo) -> Result<(), UpdaterError> {
            Ok(())
        }

        async fn apply_uploaded_package(
            &self,
            _archive_name: &str,
            _archive_path: &std::path::Path,
        ) -> Result<String, UpdaterError> {
            match &self.0 {
                MockOutcome::Info(i) => Ok(i.latest_version.clone()),
                MockOutcome::None => Err(UpdaterError::PackageNotNewer {
                    version: "1.0.0".into(),
                }),
                MockOutcome::Err(msg) => Err(UpdaterError::ExtractFailed(msg.clone())),
            }
        }

        fn last_check_state(&self) -> Option<crate::updater::LastCheckState> {
            None
        }

        fn pinned_version_allowed(&self, _version: &str) -> bool {
            self.1
        }

        fn has_pending_update(&self) -> bool {
            false
        }

        async fn cancel_pending_update(&self) -> bool {
            false
        }

        fn restore_after_failed_uninstall(&self) {}
    }

    fn sample_info() -> UpdateInfo {
        UpdateInfo {
            current_version: "1.0.0".into(),
            latest_version: "1.1.0".into(),
            update_available: true,
            url: "https://example.com/app.zip".into(),
            sha256: "deadbeef".into(),
            size: Some(1024),
            notes: Some("修复若干问题".into()),
            release_date: None,
            platform_unavailable: false,
            local_package: None,
        }
    }

    async fn run_check(outcome: MockOutcome) -> Value {
        let api: Arc<dyn UpdaterApi> = Arc::new(MockUpdaterApi(outcome, true));
        let app = axum::Router::new()
            .route("/api/check-update", route_get(check_update))
            .with_state(api);
        let resp = app
            .oneshot(
                Request::builder()
                    .uri("/api/check-update")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), axum::http::StatusCode::OK);
        let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .unwrap();
        serde_json::from_slice(&bytes).unwrap()
    }

    /// 有新版本：UpdateInfo 原样透传
    #[tokio::test]
    async fn test_check_update_with_info() {
        let v = run_check(MockOutcome::Info(sample_info())).await;
        let d = &v["data"];
        assert_eq!(d["has_update"], true);
        assert_eq!(d["latest"], "1.1.0");
        assert_eq!(d["current"], "1.0.0");
    }

    /// 无更新：返回 has_update=false 与当前版本
    #[tokio::test]
    async fn test_check_update_no_update() {
        let v = run_check(MockOutcome::None).await;
        let d = &v["data"];
        assert_eq!(d["has_update"], false);
        assert_eq!(d["latest"], env!("CARGO_PKG_VERSION"));
        assert!(d.get("error").is_none());
    }

    /// 检查失败：200 + error 字段（前端提示，非 5xx）
    #[tokio::test]
    async fn test_check_update_error_field() {
        let v = run_check(MockOutcome::Err("网络超时".into()));
        let v = v.await;
        let d = &v["data"];
        assert_eq!(d["has_update"], false);
        assert!(d["error"].as_str().unwrap().contains("网络超时"));
    }

    // ============ POST /api/system/update pin 闸门（版本单调，T6-4 补口） ============

    /// 三项齐备且各项校验通过的 pin 请求体（版本须高于当前 CARGO_PKG_VERSION）
    fn pinned_body() -> ApplyUpdateBody {
        ApplyUpdateBody {
            version: Some("5.3.0".into()),
            url: Some("https://example.com/app.zip".into()),
            sha256: Some("a".repeat(64)),
        }
    }

    /// into_pinned 单测：闸门放行 → 构造 pin 的 UpdateInfo；闸门拒绝 → None
    #[test]
    fn test_into_pinned_rollback_gate() {
        let allowed = MockUpdaterApi(MockOutcome::None, true);
        let info = pinned_body()
            .into_pinned(&allowed)
            .expect("闸门放行应构造 pin");
        assert_eq!(info.latest_version, "5.3.0");
        // 闸门拒绝（pinned 落在「> 当前 && < 同通道已见最高」区间）
        let denied = MockUpdaterApi(MockOutcome::None, false);
        assert!(pinned_body().into_pinned(&denied).is_none());
    }

    async fn run_apply(mock: Arc<dyn UpdaterApi>) -> axum::http::StatusCode {
        let app = axum::Router::new()
            .route("/api/system/update", axum::routing::post(apply_update))
            .with_state(mock);
        let sha = "a".repeat(64);
        let body = format!(
            r#"{{"version":"5.3.0","url":"https://example.com/app.zip","sha256":"{sha}"}}"#
        );
        let resp = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/system/update")
                    .header("content-type", "application/json")
                    .body(Body::from(body))
                    .unwrap(),
            )
            .await
            .unwrap();
        resp.status()
    }

    /// pin 三项齐备且单调闸门放行 → 直接使用前端固定版本
    #[tokio::test]
    async fn test_apply_update_pin_accepted_uses_pinned_version() {
        let api: Arc<dyn UpdaterApi> = Arc::new(MockUpdaterApi(MockOutcome::None, true));
        assert_eq!(
            run_apply(api).await,
            axum::http::StatusCode::OK,
            "pin 放行时无需服务端重查（mock 的 check_update 返回 None 会在重查路径上报 400）"
        );
    }

    /// pin 被单调闸门拒绝（低于同通道已见最高版本）→ 回退服务端重查
    #[tokio::test]
    async fn test_apply_update_pin_rejected_falls_back_to_recheck() {
        // 重查命中更高版本：证明确实走了重查而非沿用被拒的 pin
        let mut rechecked = sample_info();
        rechecked.latest_version = "9.9.9".into();
        let api: Arc<dyn UpdaterApi> =
            Arc::new(MockUpdaterApi(MockOutcome::Info(rechecked), false));
        let app = axum::Router::new()
            .route("/api/system/update", axum::routing::post(apply_update))
            .with_state(api);
        let sha = "a".repeat(64);
        let body = format!(
            r#"{{"version":"5.3.0","url":"https://example.com/app.zip","sha256":"{sha}"}}"#
        );
        let resp = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/system/update")
                    .header("content-type", "application/json")
                    .body(Body::from(body))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), axum::http::StatusCode::OK);
        let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .unwrap();
        let v: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(v["data"]["version"], "9.9.9", "应使用重查结果而非被拒 pin");
    }

    // ============ GET /api/logs/export 日志导出包 ============

    use super::super::test_support::{MockConfigApi, body_json};

    /// 双域 state：ConfigApi + EnvironmentApi 各自经 FromRef 委派提取
    #[derive(Clone)]
    struct ExportTestState {
        config: Arc<dyn crate::config::ConfigApi>,
        environment: Arc<dyn crate::environment::EnvironmentApi>,
    }

    impl axum::extract::FromRef<ExportTestState> for Arc<dyn crate::config::ConfigApi> {
        fn from_ref(state: &ExportTestState) -> Self {
            state.config.clone()
        }
    }

    impl axum::extract::FromRef<ExportTestState> for Arc<dyn crate::environment::EnvironmentApi> {
        fn from_ref(state: &ExportTestState) -> Self {
            state.environment.clone()
        }
    }

    fn export_app(base: std::path::PathBuf) -> axum::Router {
        let (config, cfg) = MockConfigApi::mocked();
        cfg.lock().unwrap().base_path = base;
        let environment: Arc<dyn crate::environment::EnvironmentApi> =
            Arc::new(MockInstallEnvironment::new(false, false));
        axum::Router::new()
            .route("/api/logs/export", route_get(export_logs))
            .with_state(ExportTestState {
                config,
                environment,
            })
    }

    async fn run_export(base: std::path::PathBuf) -> axum::http::Response<Body> {
        export_app(base)
            .oneshot(
                Request::builder()
                    .uri("/api/logs/export")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap()
    }

    fn zip_names(bytes: &[u8]) -> Vec<String> {
        let mut zip = zip::ZipArchive::new(std::io::Cursor::new(bytes.to_vec())).unwrap();
        (0..zip.len())
            .map(|i| zip.by_index(i).unwrap().name().to_string())
            .collect()
    }

    /// 导出包含 README/meta/全部日志轮转文件与登录历史，无关文件不进包
    #[tokio::test]
    async fn logs_export_contains_logs_history_meta_and_readme() {
        let tmp = tempfile::tempdir().unwrap();
        let logs = tmp.path().join("logs");
        let hist = logs.join("login_history");
        std::fs::create_dir_all(&hist).unwrap();
        std::fs::write(logs.join("app.log.2026-09-05"), "{\"level\":\"INFO\"}\n").unwrap();
        std::fs::write(logs.join("app.log.2026-09-06"), "{\"level\":\"WARN\"}\n").unwrap();
        // 无关文件不应进包
        std::fs::write(logs.join("not-a-log.txt"), "x").unwrap();
        std::fs::write(hist.join("2026-09-06.jsonl"), "{\"result\":\"success\"}\n").unwrap();

        let resp = run_export(tmp.path().to_path_buf()).await;
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(resp.headers()["content-type"], "application/zip");
        assert!(
            resp.headers()["content-disposition"]
                .to_str()
                .unwrap()
                .starts_with("attachment; filename=\"campus-auth-logs-")
        );

        let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .unwrap();
        let mut names = zip_names(&bytes);
        names.sort();
        assert_eq!(
            names,
            vec![
                "README.txt",
                "login_history/2026-09-06.jsonl",
                "logs/app.log.2026-09-05",
                "logs/app.log.2026-09-06",
                "meta.json",
            ]
        );

        let mut zip = zip::ZipArchive::new(std::io::Cursor::new(bytes.to_vec())).unwrap();
        let mut meta = String::new();
        use std::io::Read;
        zip.by_name("meta.json")
            .unwrap()
            .read_to_string(&mut meta)
            .unwrap();
        assert!(meta.contains("\"has_password\":false"), "{meta}");
        let meta: serde_json::Value = serde_json::from_str(&meta).unwrap();
        assert_eq!(meta["base_path"], tmp.path().to_string_lossy().as_ref());
        assert!(meta["exe_path"].is_string());
        assert!(meta["autostart"].is_object());
    }

    /// logs 目录缺失：仍返回有效包（README + meta），不 500
    #[tokio::test]
    async fn logs_export_without_logs_dir_still_returns_zip() {
        let tmp = tempfile::tempdir().unwrap();
        let resp = run_export(tmp.path().to_path_buf()).await;
        assert_eq!(resp.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .unwrap();
        let names = zip_names(&bytes);
        assert!(names.contains(&"README.txt".to_string()), "{names:?}");
        assert!(names.contains(&"meta.json".to_string()), "{names:?}");
        assert_eq!(names.len(), 2);
    }

    /// 总量超上限：旧文件被跳过且记录说明，新文件保留（降序 = 新→旧优先）
    #[test]
    fn collect_log_export_files_respects_total_cap() {
        let tmp = tempfile::tempdir().unwrap();
        let logs = tmp.path().join("logs");
        std::fs::create_dir_all(&logs).unwrap();
        std::fs::write(logs.join("app.log.2026-09-05"), "0123456789".repeat(10)).unwrap();
        std::fs::write(logs.join("app.log.2026-09-06"), "new").unwrap();
        let (files, notes) = collect_log_export_files(tmp.path(), 50);
        let names: Vec<&str> = files.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(names, vec!["logs/app.log.2026-09-06"]);
        assert!(
            notes.iter().any(|n| n.contains("app.log.2026-09-05")),
            "{notes:?}"
        );
    }

    // ============ POST /api/system/update-package（手动选择安装包） ============

    /// 上传端点专用 mock：记录收到的归档名与**文件实际内容**
    ///
    /// 记录内容而非路径：Web 层用临时文件承载上传，句柄随请求销毁，若只记路径则
    /// 断言阶段文件已被删除。内容比对能同时锁定"字节确实完整传到更新器"。
    ///
    /// 注意：文件名净化在更新器内部（写入落盘名的位置）完成，本 mock 只做转发记录，
    /// 故 `sanitize_upload_name` 的行为由 `updater::local` 的单测覆盖，不在此断言。
    /// 更新器实际收到的（归档名, 文件内容）
    type SeenUpload = Option<(String, Vec<u8>)>;

    #[derive(Clone, Default)]
    struct UploadRecorder {
        seen: Arc<std::sync::Mutex<SeenUpload>>,
    }

    /// mock 的返回结果（只覆盖本层关心的错误映射分支）
    #[derive(Clone)]
    enum UploadOutcome {
        Ok(String),
        NotNewer,
        ExtractFailed,
        LoginInProgress,
    }

    struct UploadMockUpdaterApi {
        recorder: UploadRecorder,
        outcome: UploadOutcome,
    }

    #[async_trait::async_trait]
    impl UpdaterApi for UploadMockUpdaterApi {
        async fn check_update(&self) -> Result<Option<UpdateInfo>, UpdaterError> {
            Ok(None)
        }

        async fn apply_update(&self, _info: &UpdateInfo) -> Result<(), UpdaterError> {
            Ok(())
        }

        async fn apply_uploaded_package(
            &self,
            archive_name: &str,
            archive_path: &std::path::Path,
        ) -> Result<String, UpdaterError> {
            // 更新器签名收的是路径（大包不进内存），此处读回内容供断言
            let bytes = std::fs::read(archive_path).unwrap_or_default();
            if let Ok(mut slot) = self.recorder.seen.lock() {
                *slot = Some((archive_name.to_string(), bytes));
            }
            match &self.outcome {
                UploadOutcome::Ok(v) => Ok(v.clone()),
                UploadOutcome::NotNewer => Err(UpdaterError::PackageNotNewer {
                    version: "1.0.0".into(),
                }),
                UploadOutcome::ExtractFailed => {
                    Err(UpdaterError::ExtractFailed("不是有效的压缩包".into()))
                }
                UploadOutcome::LoginInProgress => Err(UpdaterError::LoginInProgress),
            }
        }

        fn last_check_state(&self) -> Option<crate::updater::LastCheckState> {
            None
        }

        // 上传包路径不走 pin 闸门，mock 恒放行
        fn pinned_version_allowed(&self, _version: &str) -> bool {
            true
        }

        fn has_pending_update(&self) -> bool {
            false
        }

        async fn cancel_pending_update(&self) -> bool {
            false
        }

        fn restore_after_failed_uninstall(&self) {}
    }

    fn upload_app(recorder: UploadRecorder, outcome: UploadOutcome) -> axum::Router {
        let api: Arc<dyn UpdaterApi> = Arc::new(UploadMockUpdaterApi { recorder, outcome });
        axum::Router::new()
            .route(
                "/api/system/update-package",
                axum::routing::post(apply_update_package).layer(
                    axum::extract::DefaultBodyLimit::max(UPDATE_PACKAGE_BODY_LIMIT),
                ),
            )
            .with_state(api)
    }

    /// 构造 multipart 请求体（单文件字段）
    fn multipart_body(boundary: &str, filename: &str, bytes: &[u8]) -> Vec<u8> {
        let mut body = Vec::new();
        body.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
        body.extend_from_slice(
            format!(
                "Content-Disposition: form-data; name=\"file\"; filename=\"{filename}\"\r\n\
                 Content-Type: application/octet-stream\r\n\r\n"
            )
            .as_bytes(),
        );
        body.extend_from_slice(bytes);
        body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
        body
    }

    async fn post_package(
        app: axum::Router,
        filename: &str,
        bytes: &[u8],
    ) -> axum::http::Response<Body> {
        let boundary = "----campusAuthTestBoundary";
        app.oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/system/update-package")
                .header(
                    "content-type",
                    format!("multipart/form-data; boundary={boundary}"),
                )
                .body(Body::from(multipart_body(boundary, filename, bytes)))
                .unwrap(),
        )
        .await
        .unwrap()
    }

    /// 正常路径：上传字节完整送达更新器，响应回带版本号
    #[tokio::test]
    async fn update_package_forwards_file_to_updater() {
        let recorder = UploadRecorder::default();
        let payload = b"PK\x03\x04fake-archive-bytes";
        let resp = post_package(
            upload_app(recorder.clone(), UploadOutcome::Ok("9.9.9".into())),
            "campus-auth-9.9.9-windows-x64.zip",
            payload,
        )
        .await;
        assert_eq!(resp.status(), StatusCode::OK);
        let v = body_json(resp).await;
        assert_eq!(v["data"]["version"], "9.9.9");

        let (name, bytes) = recorder
            .seen
            .lock()
            .unwrap()
            .clone()
            .expect("更新器应收到上传的包");
        assert_eq!(name, "campus-auth-9.9.9-windows-x64.zip");
        assert_eq!(bytes, payload, "上传字节必须完整无损地送达");
    }

    /// 空文件：400（不把空包交给更新器）
    #[tokio::test]
    async fn update_package_rejects_empty_file() {
        let recorder = UploadRecorder::default();
        let resp = post_package(
            upload_app(recorder.clone(), UploadOutcome::Ok("9.9.9".into())),
            "p.zip",
            b"",
        )
        .await;
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
        assert!(
            recorder.seen.lock().unwrap().is_none(),
            "空包不应送达更新器"
        );
    }

    /// 缺 file 字段：400
    #[tokio::test]
    async fn update_package_requires_file_field() {
        let recorder = UploadRecorder::default();
        let boundary = "----b";
        let app = upload_app(recorder, UploadOutcome::Ok("9.9.9".into()));
        let resp = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/system/update-package")
                    .header(
                        "content-type",
                        format!("multipart/form-data; boundary={boundary}"),
                    )
                    .body(Body::from(format!(
                        "--{boundary}\r\nContent-Disposition: form-data; name=\"other\"\r\n\r\nx\r\n--{boundary}--\r\n"
                    )))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    }

    /// 错误映射：包本身的问题（版本不够新 / 解压失败）→ 400，而非 500
    ///
    /// 这两类是用户可纠正的输入错误，映射成 500 会让前端走"服务端故障"分支、
    /// 用户看不到"这个包用不上"的原因。
    #[tokio::test]
    async fn update_package_maps_package_errors_to_400() {
        for outcome in [UploadOutcome::NotNewer, UploadOutcome::ExtractFailed] {
            let recorder = UploadRecorder::default();
            let resp = post_package(upload_app(recorder, outcome), "p.zip", b"not-a-zip").await;
            assert_eq!(
                resp.status(),
                StatusCode::BAD_REQUEST,
                "包本身的问题应回 400"
            );
        }
    }

    /// 时序冲突（登录中）→ 409，与「立即更新」路径同一口径
    #[tokio::test]
    async fn update_package_maps_login_in_progress_to_409() {
        let recorder = UploadRecorder::default();
        let resp = post_package(
            upload_app(recorder, UploadOutcome::LoginInProgress),
            "p.zip",
            b"x",
        )
        .await;
        assert_eq!(resp.status(), StatusCode::CONFLICT);
    }

    /// 契约镜像漂移守卫（2026-11-19 契约批次）：新注解三端点的 DTO 字段集
    /// 必须与各自源类型的线格式逐键一致——源类型演化而镜像未跟随时本测试失败
    ///（口径与 ws.rs 的 WsLogEntryData 守卫一致）
    #[test]
    fn contract_mirror_dtos_match_source_wire_shapes() {
        use std::collections::BTreeSet;

        fn keys(value: serde_json::Value) -> BTreeSet<String> {
            value
                .as_object()
                .expect("载荷应序列化为对象")
                .keys()
                .cloned()
                .collect()
        }

        // update-state：LastCheckState ↔ UpdateStateData
        let wire =
            serde_json::to_value(crate::updater::LastCheckState::default()).expect("线格式序列化");
        let mirror = serde_json::to_value(UpdateStateData::default()).expect("镜像序列化");
        assert_eq!(
            keys(wire),
            keys(mirror),
            "UpdateStateData 与 LastCheckState 线格式漂移"
        );

        // mirror-probe 逐源结果：MirrorProbeEntry ↔ MirrorProbeEntryData
        let entry = crate::environment::MirrorProbeEntry {
            kind: "direct",
            prefix: String::new(),
            label: String::new(),
            ok: false,
            bytes: 0,
            elapsed_ms: 0,
            throughput: 0,
        };
        let wire = serde_json::to_value(&entry).expect("线格式序列化");
        let mirror = serde_json::to_value(MirrorProbeEntryData {
            kind: "direct".to_string(),
            prefix: String::new(),
            label: String::new(),
            ok: false,
            bytes: 0,
            elapsed_ms: 0,
            throughput: 0,
        })
        .expect("镜像序列化");
        assert_eq!(
            keys(wire),
            keys(mirror),
            "MirrorProbeEntryData 与 MirrorProbeEntry 线格式漂移"
        );

        // 选源偏好：MirrorChoice 三变体 ↔ MirrorSelectionData（Auto/Direct 无
        // mirror 字段，Mirror 携带前缀——skip_serializing_if 与 tag+content 对齐）
        let variants = [
            (crate::environment::MirrorChoice::Auto, "auto", None),
            (crate::environment::MirrorChoice::Direct, "direct", None),
            (
                crate::environment::MirrorChoice::Mirror("https://m.example/".to_string()),
                "mirror",
                Some("https://m.example/".to_string()),
            ),
        ];
        for (choice, choice_str, mirror_field) in variants {
            let wire = serde_json::to_value(&choice).expect("线格式序列化");
            let mirror = serde_json::to_value(MirrorSelectionData {
                choice: choice_str.to_string(),
                mirror: mirror_field,
            })
            .expect("镜像序列化");
            assert_eq!(
                keys(wire),
                keys(mirror),
                "MirrorSelectionData 与 MirrorChoice 线格式漂移（{choice_str}）"
            );
        }
    }
}
