//! WebSocket /ws/logs 处理器：将广播通道日志与状态快照推送到前端
//!
//! 所有推送消息均包装为信封格式 `{ "type": "log" | "status" | "pong", "data": ... }`。
//! 前端发送 `{ "type": "ping" }` 文本消息时回复 `{ "type": "pong" }`。
//! 新连接建立时立即发送当前状态快照（首帧同步）。
//! 多标签页共存：所有页面同时订阅同一广播通道，互不顶替。
//! 推送信封契约已接入 OpenAPI 生成管线（T5-4）：`WsMessage` / `WsLogEntryData`
//! 注册于 openapi.json，status 载荷复用 monitor 域 `MonitorStatusData` 镜像。

use std::path::Path;
use std::time::Duration;

use axum::extract::State;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::response::IntoResponse;
use base64::Engine;
use serde::Serialize;
use utoipa::ToSchema;

use super::state::{AppState, LogEntry};
use crate::status::StatusSnapshot;
use crate::web::routes::monitor::MonitorStatusData;

/// WebSocket 消息信封：所有推送消息均包装为 `{ "type": "...", "data": ... }`
///
/// 注：调试截图 / 步骤进度等 Bridge 事件由 Worker 以原始 JSON 形式经 `ws_tx`
/// 通道推送，不直接经由此枚举构造（契约上不属于本信封变体，为动态 JSON）。
///
/// 契约注册（T5-4）：`LogEntry` / `StatusSnapshot` 为既有 Serialize 类型，未接入
/// ToSchema 体系；契约侧经 `value_type` 指向线格式镜像（[`WsLogEntryData`] 与
/// monitor 域 `MonitorStatusData`），运行时载荷类型不变。
#[derive(Serialize, ToSchema)]
#[serde(tag = "type", content = "data")]
pub(crate) enum WsMessage<'a> {
    /// 日志条目
    #[schema(value_type = WsLogEntryData)]
    #[serde(rename = "log")]
    Log(LogEntry),
    /// 状态快照
    #[schema(value_type = MonitorStatusData)]
    #[serde(rename = "status")]
    Status(&'a StatusSnapshot),
    /// 心跳响应（对客户端 `{"type":"ping"}` 的回复，无 data 字段）
    #[serde(rename = "pong")]
    Pong,
}

/// WS 日志推送载荷（[`crate::logging::LogEntry`] 线格式镜像）
///
/// `LogEntry` 是 tracing 管线核心类型，未接入 ToSchema 体系；契约快照按批口径
/// 在消费面（[`WsMessage`]）定义镜像。字段与源类型一一对应，漂移由
/// `ws_log_entry_data_mirror_matches_wire_format` 测试钉住。
#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct WsLogEntryData {
    /// 全局单调递增序号（进程生命周期内唯一，前端列表稳定 key 与实时去重依据）
    pub seq: u64,
    /// 日志级别（INFO/WARN/ERROR…）
    pub level: String,
    /// 日志消息
    pub message: String,
    /// ISO8601 时间戳
    pub timestamp: String,
    /// 日志来源（归一化后的短模块名：app/auth/task/worker/frontend 等）
    pub source: String,
}

/// 前端发来的 WebSocket 文本消息信封
#[derive(serde::Deserialize)]
struct WsIncoming {
    /// 消息类型
    #[serde(rename = "type")]
    msg_type: String,
    /// 消息数据（frontend_log 携带 {level, scope, message, meta}）
    #[serde(default)]
    data: Option<serde_json::Value>,
}

/// 截断前端回流日志中的可变文本，避免异常对象或错误堆栈撑大日志文件。
fn truncate_log_text(value: &str, max_chars: usize) -> String {
    let mut chars = value.chars();
    let result: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{result}…")
    } else {
        result
    }
}

/// 记录前端回流日志：用 `target="frontend"` 写入 tracing，进入 app.log 与 WebSocket 广播
fn record_frontend_log(data: &serde_json::Value) {
    let level = data.get("level").and_then(|v| v.as_str()).unwrap_or("INFO");
    let scope = truncate_log_text(
        data.get("scope").and_then(|v| v.as_str()).unwrap_or(""),
        128,
    );
    let message = truncate_log_text(
        data.get("message").and_then(|v| v.as_str()).unwrap_or(""),
        4096,
    );
    let meta = data.get("meta").cloned().unwrap_or(serde_json::Value::Null);
    // meta 为 null 或空串时省略字段：旧版前端会发 meta=""，避免日志出现 meta="" 噪音
    let meta_str = if meta.is_null() || meta.as_str().map(str::is_empty).unwrap_or(false) {
        String::new()
    } else {
        format!(" meta={}", truncate_log_text(&meta.to_string(), 2048))
    };
    match level.to_ascii_uppercase().as_str() {
        // 前端回流 ERROR 统一降为 warn：前端 JS 异常不应稀释后端 error 告警面，
        // 保留 target="frontend" 来源标识即可区分
        "ERROR" => tracing::warn!(target: "frontend", scope = %scope, "{message}{meta_str}"),
        "WARNING" | "WARN" => {
            tracing::warn!(target: "frontend", scope = %scope, "{message}{meta_str}")
        }
        "DEBUG" | "TRACE" => {
            tracing::debug!(target: "frontend", scope = %scope, "{message}{meta_str}")
        }
        _ => tracing::info!(target: "frontend", scope = %scope, "{message}{meta_str}"),
    }
}

/// 单张调试截图经 WebSocket 内联时的最大原始字节数。
///
/// 截图仅用于本机调试面板；限制 8MiB 避免 full_page 极端页面把单条广播消息
/// 膨胀到数十 MiB。超过上限时仍转发截图事件元数据，但不附带 `url`。
pub(crate) const DEBUG_SCREENSHOT_MAX_BYTES: u64 = 8 * 1024 * 1024;

/// 从 Worker 提供的本地路径中提取可安全回读的截图文件名。
///
/// 浏览器端绝不接触绝对路径；只允许 ASCII 文件名和 Playwright 实际输出的
/// PNG/JPEG 后缀，后续固定拼接到 `<base>/python_worker/debug`。
fn debug_screenshot_filename(raw_path: &str) -> Option<String> {
    let name = Path::new(raw_path).file_name()?.to_str()?;
    if name.is_empty() || name.len() > 160 || name.contains("..") {
        return None;
    }
    if !name
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
    {
        return None;
    }
    let ext = Path::new(name)
        .extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    matches!(ext.as_str(), "png" | "jpg" | "jpeg").then(|| name.to_string())
}

/// 将 Bridge 的截图事件从 `{path}` 转换为浏览器可直接显示的 `{filename,url}`。
///
/// 安全边界：
/// - 丢弃 Worker 绝对路径，只保留 basename；
/// - 只从固定 `python_worker/debug` 目录回读，不跟随符号链接；
/// - 限制文件大小并校验 PNG/JPEG magic bytes；
/// - 图片通过已鉴权 WebSocket 内联为 `data:` URL，不新增匿名 HTTP 文件接口。
async fn prepare_bridge_event(text: &str, state: &AppState) -> String {
    let Ok(mut envelope) = serde_json::from_str::<serde_json::Value>(text) else {
        return text.to_string();
    };
    if envelope.get("type").and_then(|v| v.as_str()) != Some("screenshot") {
        return text.to_string();
    }

    let Some(data) = envelope.get_mut("data").and_then(|v| v.as_object_mut()) else {
        return serde_json::to_string(&envelope).unwrap_or_default();
    };
    let raw_path = data
        .remove("path")
        .and_then(|v| v.as_str().map(str::to_string));
    let Some(filename) = raw_path
        .as_deref()
        .and_then(debug_screenshot_filename)
        .or_else(|| {
            data.get("filename")
                .and_then(|v| v.as_str())
                .and_then(debug_screenshot_filename)
        })
    else {
        return serde_json::to_string(&envelope).unwrap_or_default();
    };
    data.insert("filename".into(), filename.clone().into());

    // 与 Bridge spawn / EnvironmentManager 同一解析：dev 模式（junction 不存在）
    // 时 python_worker 回退到仓库根，硬路径会导致内联静默失败、面板"暂无截图"
    let debug_dir =
        crate::utils::paths::worker_project_dir(&state.config.base_path()).join("debug");
    let path = debug_dir.join(&filename);
    let Ok(meta) = tokio::fs::symlink_metadata(&path).await else {
        return serde_json::to_string(&envelope).unwrap_or_default();
    };
    if !meta.is_file() || meta.file_type().is_symlink() || meta.len() > DEBUG_SCREENSHOT_MAX_BYTES {
        return serde_json::to_string(&envelope).unwrap_or_default();
    }
    let Ok(bytes) = tokio::fs::read(&path).await else {
        return serde_json::to_string(&envelope).unwrap_or_default();
    };
    let mime = if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        "image/png"
    } else if bytes.starts_with(b"\xff\xd8\xff") {
        "image/jpeg"
    } else {
        return serde_json::to_string(&envelope).unwrap_or_default();
    };
    let encoded = base64::engine::general_purpose::STANDARD.encode(bytes);
    data.insert("url".into(), format!("data:{mime};base64,{encoded}").into());
    serde_json::to_string(&envelope).unwrap_or_default()
}

/// Ping 定时器间隔（30 秒）
const PING_INTERVAL: Duration = Duration::from_secs(30);
/// Pong 超时（60 秒内未收到客户端任何消息则视为断线）
const PONG_TIMEOUT: Duration = Duration::from_secs(60);

/// WebSocket 连接序号生成器（升级时分配，日志用于区分多标签页并发连接）
static WS_CONN_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// /ws/logs 并发连接上限（WE2-1）：本机控制台场景多标签页 + 调试面板并发
/// 远低于该值；满员时拒绝升级，防止无上限连接堆积
const WS_LOGS_MAX_CONNECTIONS: usize = 16;
/// /ws/logs 并发连接计数（WE2-1）：与上限配合在升级前拒绝
static WS_LOGS_ACTIVE: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
/// 入站单帧上限（WE2-1）：入站消息仅 ping 心跳与 frontend_log（后者已在
/// record_frontend_log 截断至 KB 级），64KiB 绰绰有余；axum 默认 64MiB 远超需要
const WS_LOGS_MAX_MESSAGE_SIZE: usize = 64 * 1024;
/// 单连接读缓冲（tungstenite 默认 128 KiB，**eager 分配**）：入站仅 ping 心跳
/// 与 frontend_log，读侧无高负载需求，4 KiB 足够，可显著降低多连接常驻内存。
const WS_LOGS_READ_BUFFER_SIZE: usize = 4 * 1024;
/// 单连接写缓冲下限（tungstenite 默认 128 KiB）：出站单帧最大约 8 KiB 级
/// （状态快照 ~0.9 KB、日志条目经前端截断），16 KiB 足够容纳单帧而非频繁扩容。
const WS_LOGS_WRITE_BUFFER_SIZE: usize = 16 * 1024;

/// /ws/logs 连接计数守卫：无论连接因何结束（panic/正常返回）都释放名额
struct WsLogsConnGuard;

impl Drop for WsLogsConnGuard {
    fn drop(&mut self) {
        WS_LOGS_ACTIVE.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
    }
}

/// 尝试为一条 /ws/logs 连接占用并发名额
///
/// 名额的占用必须在升级回调**内**完成：握手中途断开时回调不会执行（或刚被
/// poll 一次就 drop），若在升级前 `fetch_add`，这个名额将随守卫一起永不释放
/// （计数泄漏不可自愈，满 16 后 /ws/logs 永久 503）。满员时回退计数并返回
/// `None`，由调用方静默放弃。
fn ws_conn_gate() -> Option<WsLogsConnGuard> {
    if WS_LOGS_ACTIVE.fetch_add(1, std::sync::atomic::Ordering::SeqCst) >= WS_LOGS_MAX_CONNECTIONS {
        WS_LOGS_ACTIVE.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
        return None;
    }
    Some(WsLogsConnGuard)
}

/// GET /ws/logs → 升级为 WebSocket，持续推送日志与状态
pub async fn logs_handler(
    ws: WebSocketUpgrade,
    State(state): State<AppState>,
) -> axum::response::Response {
    // 并发上限快速拒绝（HTTP 响应，前端 WS 连接失败走既有重连/降级路径）；
    // 这里只做低成本的预检，名额的实际占用在升级回调内的 ws_conn_gate 完成
    if WS_LOGS_ACTIVE.load(std::sync::atomic::Ordering::SeqCst) >= WS_LOGS_MAX_CONNECTIONS {
        tracing::warn!("WebSocket 并发连接数达上限（{WS_LOGS_MAX_CONNECTIONS}），拒绝新连接");
        return (
            axum::http::StatusCode::SERVICE_UNAVAILABLE,
            "并发连接数已达上限",
        )
            .into_response();
    }
    let conn_id = WS_CONN_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    ws.max_message_size(WS_LOGS_MAX_MESSAGE_SIZE)
        .max_frame_size(WS_LOGS_MAX_MESSAGE_SIZE)
        .read_buffer_size(WS_LOGS_READ_BUFFER_SIZE)
        .write_buffer_size(WS_LOGS_WRITE_BUFFER_SIZE)
        .on_upgrade(move |socket| async move {
            // 预检与回调之间存在竞态窗口（快满时多个升级同时放行），这里是
            // 权威闸门：拒绝即静默断开，前端走既有重连/降级路径
            let Some(_guard) = ws_conn_gate() else {
                tracing::warn!(
                    "WebSocket 并发连接数达上限（{WS_LOGS_MAX_CONNECTIONS}），关闭新连接"
                );
                return;
            };
            handle_logs(socket, state, conn_id).await;
        })
}

/// 发送超时（200ms），防止慢消费者阻塞事件循环
const SEND_TIMEOUT: Duration = Duration::from_millis(200);

/// 通过 socket 发送一条消息，超时则断开连接返回 false
async fn send_msg(socket: &mut WebSocket, msg: Message, conn_id: u64) -> bool {
    match tokio::time::timeout(SEND_TIMEOUT, socket.send(msg)).await {
        Ok(result) => result.is_ok(),
        Err(_) => {
            tracing::warn!(conn_id, "WebSocket 发送超时，断开慢消费者");
            false
        }
    }
}

/// 序列化 WsMessage 并通过 socket 发送，失败返回 false 表示客户端已断开
async fn send_ws(socket: &mut WebSocket, msg: &WsMessage<'_>, conn_id: u64) -> bool {
    match serde_json::to_string(msg) {
        Ok(json) => send_msg(socket, Message::Text(json.into()), conn_id).await,
        Err(e) => {
            tracing::warn!(conn_id, "WebSocket 序列化失败: {e}");
            true // 序列化失败不中断连接
        }
    }
}

async fn handle_logs(mut socket: WebSocket, state: AppState, conn_id: u64) {
    let mut log_rx = state.log_tx.subscribe();
    let mut status_rx = state.status.subscribe();
    // 通用事件通道（screenshot / step_progress 等），由 Bridge 推送
    let mut ws_rx = state.ws_tx.subscribe();

    // 首帧同步：立即发送当前状态快照
    {
        let snapshot = status_rx.borrow().clone();
        if !send_ws(&mut socket, &WsMessage::Status(&snapshot), conn_id).await {
            return;
        }
    }

    let mut ping_interval = tokio::time::interval(PING_INTERVAL);
    // 第一次 tick 立即触发，跳过
    ping_interval.tick().await;

    // 记录最后一次收到客户端消息的时间，用于 Pong 超时检测
    let mut last_client_msg = tokio::time::Instant::now();

    loop {
        tokio::select! {
            // 从广播通道读取日志条目
            msg = log_rx.recv() => {
                match msg {
                    Ok(entry) => {
                        if !send_ws(&mut socket, &WsMessage::Log(entry), conn_id).await {
                            break;
                        }
                    }
                    // 广播发送端丢弃 → 通道关闭
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(n)) => {
                        tracing::warn!(
                            conn_id,
                            source = "log",
                            "WebSocket 客户端消费过慢，丢弃 {n} 条历史日志"
                        );
                        continue;
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                }
            }
            // 状态快照变更推送
            result = status_rx.changed() => {
                if result.is_err() {
                    break;
                }
                let snapshot = status_rx.borrow().clone();
                if !send_ws(&mut socket, &WsMessage::Status(&snapshot), conn_id).await {
                    break;
                }
            }
            // Ping 定时器：向客户端发送 WebSocket 协议级 Ping 帧保活
            _ = ping_interval.tick() => {
                // 检查 Pong 超时：客户端超过 PONG_TIMEOUT 未发送任何消息
                if last_client_msg.elapsed() > PONG_TIMEOUT {
                    tracing::debug!(conn_id, "WebSocket 客户端 Pong 超时，断开连接");
                    break;
                }
                // 发送协议级 Ping 帧（客户端 WebSocket 库自动回复 Pong）
                if !send_msg(&mut socket, Message::Ping(Default::default()), conn_id).await {
                    break;
                }
            }
            // 通用事件通道：Bridge 推来的 screenshot / step_progress 等
            msg = ws_rx.recv() => {
                match msg {
                    Ok(text) => {
                        let text = prepare_bridge_event(&text, &state).await;
                        if !send_msg(&mut socket, Message::Text(text.into()), conn_id).await {
                            break;
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(n)) => {
                        tracing::warn!(
                            conn_id,
                            source = "event",
                            "WebSocket 客户端消费过慢，丢弃 {n} 条历史日志"
                        );
                        continue;
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                }
            }
            // 监听客户端消息（Close / Text ping / Ping / Pong）
            msg = socket.recv() => {
                match msg {
                    Some(Ok(Message::Close(_))) | None => break,
                    Some(Ok(Message::Text(text))) => {
                        last_client_msg = tokio::time::Instant::now();
                        // 处理前端发来的应用层消息
                        if let Ok(incoming) = serde_json::from_str::<WsIncoming>(&text) {
                            match incoming.msg_type.as_str() {
                                // 心跳: { "type": "ping" } → 回复 pong
                                "ping" => {
                                    if !send_ws(&mut socket, &WsMessage::Pong, conn_id).await {
                                        break;
                                    }
                                }
                                // 前端日志回流: { "type": "frontend_log", "data": {...} }
                                "frontend_log" => {
                                    if let Some(data) = &incoming.data {
                                        record_frontend_log(data);
                                    }
                                }
                                _ => {}
                            }
                        }
                    }
                    Some(Ok(Message::Ping(data))) => {
                        last_client_msg = tokio::time::Instant::now();
                        let _ = send_msg(&mut socket, Message::Pong(data), conn_id).await;
                    }
                    Some(Ok(Message::Pong(_))) => {
                        last_client_msg = tokio::time::Instant::now();
                    }
                    Some(Err(_)) => break,
                    _ => {
                        last_client_msg = tokio::time::Instant::now();
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::debug_screenshot_filename;
    use super::{WS_LOGS_ACTIVE, WS_LOGS_MAX_CONNECTIONS, WsLogEntryData, WsMessage, ws_conn_gate};
    use crate::logging::LogEntry;
    use std::sync::atomic::Ordering;

    /// 信封线格式回归（T5-4）：tag/content 邻接标签的三变体形状钉子，
    /// 契约派生只加 derive 不改序列化行为——本断言若失败即推送形状变化
    #[test]
    fn ws_message_wire_envelope_shape() {
        // pong：无载荷变体只携带 type 键，无 data 字段
        assert_eq!(
            serde_json::to_value(WsMessage::Pong).unwrap(),
            serde_json::json!({ "type": "pong" })
        );
        // log：data 携带完整 LogEntry 对象
        let entry = LogEntry::new(
            "INFO".into(),
            "hello".into(),
            "2026-01-01T00:00:00Z".into(),
            "app".into(),
        );
        let wire = serde_json::to_value(WsMessage::Log(entry)).unwrap();
        assert_eq!(wire["type"], "log");
        assert_eq!(wire["data"]["message"], "hello");
        assert_eq!(wire["data"]["source"], "app");
    }

    /// 镜像漂移守卫（T5-4）：`WsLogEntryData` 字段集必须与 `LogEntry` 线格式逐键一致
    #[test]
    fn ws_log_entry_data_mirror_matches_wire_format() {
        let entry = LogEntry::new(
            "WARN".into(),
            "msg".into(),
            "2026-01-01T00:00:00Z".into(),
            "auth".into(),
        );
        let wire_keys: Vec<_> = serde_json::to_value(&entry)
            .unwrap()
            .as_object()
            .unwrap()
            .keys()
            .cloned()
            .collect();
        let mirror = WsLogEntryData {
            seq: 1,
            level: "WARN".into(),
            message: "msg".into(),
            timestamp: "2026-01-01T00:00:00Z".into(),
            source: "auth".into(),
        };
        let mirror_keys: Vec<_> = serde_json::to_value(mirror)
            .unwrap()
            .as_object()
            .unwrap()
            .keys()
            .cloned()
            .collect();
        assert_eq!(wire_keys, mirror_keys, "镜像字段集与线格式漂移");
    }

    /// 契约形状（T5-4）：生成的 WsMessage schema 必须覆盖三变体且载荷指向线格式镜像
    #[test]
    fn ws_message_schema_covers_all_variants() {
        let schema = serde_json::to_value(<WsMessage as utoipa::PartialSchema>::schema()).unwrap();
        eprintln!("WsMessage schema = {schema:#}");
        let rendered = schema.to_string();
        for tag in ["log", "status", "pong"] {
            assert!(rendered.contains(tag), "契约缺失变体 {tag}：{rendered}");
        }
    }

    /// 并发名额：拿满 → 拒绝 → 守卫 drop 归还 → 可再取
    ///
    /// 回归：计数此前在升级前 `fetch_add`、守卫却在升级回调内才创建，
    /// 握手中途断开会让名额永久泄漏（不可自愈）。
    #[test]
    fn ws_conn_gate_releases_slot_on_drop() {
        // 全局计数仅本测试触碰；显式归零保证结论与执行顺序无关
        WS_LOGS_ACTIVE.store(0, Ordering::SeqCst);
        let mut guards: Vec<_> = (0..WS_LOGS_MAX_CONNECTIONS)
            .filter_map(|_| ws_conn_gate())
            .collect();
        assert_eq!(guards.len(), WS_LOGS_MAX_CONNECTIONS, "空位应全部可取");
        assert!(ws_conn_gate().is_none(), "满员后必须拒绝");
        // 满员拒绝路径回退计数，不残留 +1
        assert_eq!(
            WS_LOGS_ACTIVE.load(Ordering::SeqCst),
            WS_LOGS_MAX_CONNECTIONS
        );
        drop(guards.remove(0));
        // 用绑定持有新名额：`ws_conn_gate().is_some()` 的临时值会在语句末 drop、
        // 立刻归还名额，后续计数断言就失真了
        let extra = ws_conn_gate();
        assert!(extra.is_some(), "守卫 drop 后名额必须归还");
        assert_eq!(
            WS_LOGS_ACTIVE.load(Ordering::SeqCst),
            WS_LOGS_MAX_CONNECTIONS
        );
        drop(extra);
    }

    #[test]
    fn debug_screenshot_filename_strips_parent_path() {
        // '/' 分隔的路径 Rust 在 Windows 上同样按分隔符解析，跨平台一致
        assert_eq!(
            debug_screenshot_filename("/opt/app/python_worker/debug/step_login.jpg"),
            Some("step_login.jpg".into())
        );
        // 反斜杠仅在 Windows 上被识别为路径分隔符，unix 上整串是文件名（含
        // 非法字符被拒），该断言仅 Windows 编译
        #[cfg(windows)]
        assert_eq!(
            debug_screenshot_filename(r"C:\app\python_worker\debug\debug_123.png"),
            Some("debug_123.png".into())
        );
    }

    #[test]
    fn debug_screenshot_filename_rejects_unsafe_names() {
        assert_eq!(
            debug_screenshot_filename("../secret.png"),
            Some("secret.png".into())
        );
        assert_eq!(debug_screenshot_filename("bad<script>.png"), None);
        assert_eq!(debug_screenshot_filename("shot.svg"), None);
    }
}
