//! Web 模块：Axum Router 构建
//!
//! 负责组装所有 HTTP 路由、WebSocket 端点与静态文件服务。
//! `/api/*` 路由以 `route_table` 为单一来源声明式注册，
//! 契约测试据此与根目录 `openapi.json` 做双向一致性校验。

pub mod auth;
pub mod error;
pub mod host;
pub mod openapi;
mod operations;
mod routes;
mod ssrf;
pub mod state;
mod static_files;
mod validate;
mod ws;

use axum::Router;
use axum::body::Body;
use axum::extract::DefaultBodyLimit;
use axum::http::{HeaderName, HeaderValue, Request, header};
use axum::middleware;
use axum::middleware::Next;
use axum::response::Response;
use axum::routing::MethodRouter;
use axum::routing::{delete, get, patch, post, put};
use tower_http::compression::CompressionLayer;
use tower_http::cors::{AllowHeaders, AllowMethods, AllowOrigin, CorsLayer};

use self::state::AppState;

/// 路由处理器构造器（非捕获闭包，可强转为 fn pointer）
type RouteBuilder = fn() -> MethodRouter<AppState>;

/// `/api/*` 路由表：method + path + handler 构造器
///
/// 单一来源，两处消费：
/// - [`build_router`] 遍历注册到 Router；
/// - 契约测试（本模块 tests）遍历与 `openapi.json` 双向比对，
///   新增/改名路由而漏改 openapi.json 时测试即失败。
///
/// 注意：同一路径多 method 拆为多行（axum 对同 path 不同 method 的
/// 重复 `route()` 调用自动合并）。
fn route_table() -> Vec<(&'static str, &'static str, RouteBuilder)> {
    vec![
        ("GET", "/api/network/interfaces", || {
            get(routes::monitor::get_network_interfaces)
        }),
        // ---- 监控（monitor）----
        ("GET", "/api/monitor/status", || {
            get(routes::monitor::get_status)
        }),
        ("POST", "/api/monitor/test", || {
            post(routes::monitor::test_network)
        }),
        ("POST", "/api/monitor/start", || {
            post(routes::monitor::start_monitor)
        }),
        ("POST", "/api/monitor/stop", || {
            post(routes::monitor::stop_monitor)
        }),
        ("POST", "/api/monitor/test-redirect", || {
            post(routes::monitor::test_redirect)
        }),
        // ---- 推送通知（notification）----
        // 测试发送：用请求体里的通道配置（草稿）或已保存通道 id 真发一条测试消息；
        // 不受推送总开关限制，响应逐通道回执且不回显凭据
        ("POST", "/api/notification/test", || {
            post(routes::notification::test_notification)
        }),
        // ---- 一键网络诊断（diagnostics）----
        // 诊断失败是数据不是请求错误：端点恒 200 + 结构化逐项结果（见
        // monitor::diagnostics 模块说明），结果已脱敏
        ("POST", "/api/diagnostics/run", || {
            post(routes::diagnostics::run_diagnostics)
        }),
        // ---- 事件流（events）----
        // Dashboard 活动概览数据源：读 `<base>/events` 近 N 天 JSONL。
        // 事件载荷在事件类型层已白名单式脱敏（crate::events 设计红线），
        // 端点不做二次过滤；days 钳制 1..=30、单文件行数上限兜底响应体积
        ("GET", "/api/events", || get(routes::events::get_events)),
        // 诊断包导出：zip 附件下载（manifest + 脱敏配置快照 + 事件流 + 日志 +
        // 环境观测），白名单式收集且深度脱敏，走标准鉴权
        ("GET", "/api/diagnostics/bundle", || {
            get(routes::diagnostics::export_bundle)
        }),
        // ---- 配置（config）----
        ("GET", "/api/config", || get(routes::config::get_settings)),
        ("PATCH", "/api/config", || {
            patch(routes::config::patch_settings)
        }),
        // 单设置段局部更新（前端自动保存按 dirty 段增量提交）：请求体即该段
        // 自身对象，后端包一层复用全量 PATCH 的原子链；未知段 404
        ("PATCH", "/api/config/{section}", || {
            patch(routes::config::patch_settings_section)
        }),
        ("POST", "/api/config/reload", || {
            post(routes::config::reload_settings)
        }),
        ("GET", "/api/config/log-levels", || {
            get(routes::config::get_log_levels)
        }),
        ("PUT", "/api/config/log-level", || {
            put(routes::config::set_log_level)
        }),
        ("GET", "/api/config/default-stealth-script", || {
            get(routes::config::get_default_stealth_script)
        }),
        // ---- 纯净模式（pure-mode，读写 config.browser.pure_mode）----
        ("GET", "/api/pure-mode", || {
            get(routes::config::get_pure_mode)
        }),
        ("POST", "/api/pure-mode", || {
            post(routes::config::set_pure_mode)
        }),
        // ---- Profile ----
        ("GET", "/api/profiles", || {
            get(routes::profiles::list_profiles)
        }),
        ("GET", "/api/profiles/{id}", || {
            get(routes::profiles::get_profile)
        }),
        ("GET", "/api/profiles/{id}/export", || {
            get(routes::profiles::export_profile)
        }),
        ("POST", "/api/profiles/import", || {
            post(routes::profiles::import_profile)
        }),
        ("POST", "/api/profiles/{id}", || {
            post(routes::profiles::create_profile)
        }),
        ("PUT", "/api/profiles/{id}", || {
            put(routes::profiles::update_profile)
        }),
        ("DELETE", "/api/profiles/{id}", || {
            delete(routes::profiles::delete_profile)
        }),
        ("POST", "/api/profiles/switch", || {
            post(routes::profiles::switch_profile)
        }),
        ("POST", "/api/profiles/detect", || {
            post(routes::profiles::detect_profile)
        }),
        ("POST", "/api/profiles/auto-switch", || {
            post(routes::profiles::auto_switch)
        }),
        ("GET", "/api/browser/persistent-session", || {
            get(routes::profiles::get_persistent_browser_session)
        }),
        ("PUT", "/api/browser/persistent-session", || {
            put(routes::profiles::set_persistent_browser_session)
        }),
        // 配置会话按方案选择门户，开关和录制写入全局设置。
        ("POST", "/api/profiles/{id}/config-session/start", || {
            post(routes::profiles::start_config_session)
        }),
        ("POST", "/api/profiles/{id}/config-session/stop", || {
            post(routes::profiles::stop_config_session)
        }),
        // ---- 任务（tasks）----
        ("GET", "/api/tasks", || get(routes::tasks::list_tasks)),
        ("POST", "/api/tasks", || post(routes::tasks::create_task)),
        // 直连测试：参数从任务取（草稿或已保存），凭据与认证地址可来自来源方案。
        // 旧端点 POST /api/profiles/http-login-test 已删除——直连配置不再属于方案。
        ("POST", "/api/http-tasks/test", || {
            post(routes::http_tasks::test_http_task)
        }),
        ("POST", "/api/tasks/import", || {
            post(routes::tasks::import_tasks)
        }),
        ("POST", "/api/tasks/order", || {
            post(routes::tasks::order_tasks)
        }),
        ("GET", "/api/tasks/export/{id}", || {
            get(routes::tasks::export_task)
        }),
        ("GET", "/api/tasks/{id}", || get(routes::tasks::get_task)),
        ("PUT", "/api/tasks/{id}", || put(routes::tasks::update_task)),
        ("DELETE", "/api/tasks/{id}", || {
            delete(routes::tasks::delete_task)
        }),
        ("POST", "/api/tasks/{id}/execute", || {
            post(routes::tasks::execute_task)
        }),
        // ---- 仓库（repo）----
        ("GET", "/api/repo/fetch", || {
            get(routes::repo::repo_fetch_index)
        }),
        ("GET", "/api/repo/task", || {
            get(routes::repo::repo_fetch_task)
        }),
        ("GET", "/api/repo/image", || get(routes::repo::repo_image)),
        // ---- 登录（login）----
        ("POST", "/api/login", || post(routes::login::trigger_login)),
        ("POST", "/api/login/cancel", || {
            post(routes::login::cancel_login)
        }),
        ("GET", "/api/login/status", || {
            get(routes::login::get_login_status)
        }),
        ("POST", "/api/login/once", || {
            post(routes::login::login_once)
        }),
        // ---- 调试（debug）----
        ("POST", "/api/debug/start", || {
            post(routes::debug::start_debug)
        }),
        ("POST", "/api/debug/step", || {
            post(routes::debug::step_debug)
        }),
        ("POST", "/api/debug/stop", || {
            post(routes::debug::stop_debug)
        }),
        ("POST", "/api/debug/run-all", || {
            post(routes::debug::run_all)
        }),
        ("GET", "/api/debug/status", || {
            get(routes::debug::debug_status)
        }),
        ("POST", "/api/debug/feedback-bundle", || {
            post(routes::debug::feedback_bundle)
        }),
        ("GET", "/api/debug/screenshot/{filename}", || {
            get(routes::debug::debug_screenshot)
        }),
        // ---- 调度（scheduler）----
        ("GET", "/api/scheduler/jobs", || {
            get(routes::scheduler::list_jobs)
        }),
        ("POST", "/api/scheduler/jobs", || {
            post(routes::scheduler::create_job)
        }),
        ("PUT", "/api/scheduler/order", || {
            put(routes::scheduler::save_display_order)
        }),
        ("PUT", "/api/scheduler/jobs/{id}", || {
            put(routes::scheduler::update_job)
        }),
        ("DELETE", "/api/scheduler/jobs/{id}", || {
            delete(routes::scheduler::delete_job)
        }),
        ("POST", "/api/scheduler/jobs/{id}/toggle", || {
            post(routes::scheduler::toggle_job)
        }),
        ("POST", "/api/scheduler/jobs/{id}/run", || {
            post(routes::scheduler::run_job)
        }),
        ("GET", "/api/scheduler/jobs/{id}/history", || {
            get(routes::scheduler::job_history)
        }),
        // ---- 历史（history）----
        ("GET", "/api/history", || get(routes::history::get_history)),
        ("DELETE", "/api/history", || {
            delete(routes::history::clear_history)
        }),
        // ---- 系统（system）----
        ("GET", "/api/system/info", || {
            get(routes::system::system_info)
        }),
        ("POST", "/api/system/shutdown", || {
            post(routes::system::shutdown_app)
        }),
        ("POST", "/api/system/restart", || {
            post(routes::system::restart_app)
        }),
        ("POST", "/api/system/update", || {
            post(routes::system::apply_update)
        }),
        ("POST", "/api/system/update-package", || {
            post(routes::system::apply_update_package).layer(DefaultBodyLimit::max(
                routes::system::UPDATE_PACKAGE_BODY_LIMIT,
            ))
        }),
        ("GET", "/api/check-update", || {
            get(routes::system::check_update)
        }),
        ("GET", "/api/update-state", || {
            get(routes::system::update_state)
        }),
        ("GET", "/api/health", || get(routes::system::health_check)),
        ("GET", "/api/init-status", || {
            get(routes::system::init_status)
        }),
        ("POST", "/api/agree", || post(routes::system::agree_terms)),
        ("GET", "/api/logs", || get(routes::system::fetch_logs)),
        ("GET", "/api/logs/export", || {
            get(routes::system::export_logs)
        }),
        // ---- 浏览器与安装（browsers / install / worker）----
        ("GET", "/api/browsers", || {
            get(routes::system::list_browsers)
        }),
        ("POST", "/api/worker/stop", || {
            post(routes::system::stop_worker)
        }),
        ("POST", "/api/install/playwright", || {
            post(routes::system::install_playwright)
        }),
        ("POST", "/api/environment/bootstrap", || {
            post(routes::system::bootstrap_environment)
        }),
        ("POST", "/api/environment/mirror-probe", || {
            post(routes::system::probe_environment_mirrors)
        }),
        ("PUT", "/api/environment/mirror-preference", || {
            put(routes::system::set_mirror_preference)
        }),
        // ---- 卸载（uninstall）----
        ("GET", "/api/uninstall/detect", || {
            get(routes::uninstall::detect_uninstall)
        }),
        ("POST", "/api/uninstall", || {
            post(routes::uninstall::uninstall)
        }),
        ("POST", "/api/uninstall/purge", || {
            post(routes::uninstall::purge_uninstall)
        }),
        // ---- 背景图（background）----
        ("GET", "/api/background/{filename}", || {
            get(routes::background::get_background)
        }),
        ("POST", "/api/background/upload", || {
            post(routes::background::upload_background).layer(DefaultBodyLimit::max(
                routes::background::BACKGROUND_UPLOAD_BODY_LIMIT,
            ))
        }),
        ("POST", "/api/background/fetch-url", || {
            post(routes::background::fetch_url_background)
        }),
        ("DELETE", "/api/background/{filename}", || {
            delete(routes::background::delete_background)
        }),
        // ---- 文档（docs）----
        ("GET", "/api/docs/task-writing-guide", || {
            get(routes::system::task_writing_guide)
        }),
        ("GET", "/api/docs/task-manual", || {
            get(routes::system::task_manual)
        }),
        ("GET", "/api/docs/http-login-guide", || {
            get(routes::system::http_login_guide)
        }),
        // ---- 自启动（autostart）----
        ("GET", "/api/autostart/status", || {
            get(routes::autostart::get_autostart)
        }),
        ("POST", "/api/autostart/enable", || {
            post(routes::autostart::enable_autostart)
        }),
        ("POST", "/api/autostart/disable", || {
            post(routes::autostart::disable_autostart)
        }),
        // ---- AI 任务生成（ai）----
        ("GET", "/api/ai/llm-config", || {
            get(routes::ai::get_llm_config)
        }),
        ("PUT", "/api/ai/llm-config", || {
            put(routes::ai::put_llm_config)
        }),
        ("POST", "/api/ai/llm-config/test", || {
            post(routes::ai::test_llm_connection)
        }),
        ("POST", "/api/ai/models", || post(routes::ai::list_models)),
        ("POST", "/api/ai/capture", || post(routes::ai::capture)),
        ("GET", "/api/ai/capture/status", || {
            get(routes::ai::capture_status)
        }),
        ("GET", "/api/ai/capture/screenshot", || {
            get(routes::ai::capture_screenshot)
        }),
        ("GET", "/api/ai/capture/bundle", || {
            get(routes::ai::capture_bundle)
        }),
        ("POST", "/api/ai/generate/stream", || {
            post(routes::ai::generate_stream)
        }),
        // ---- OCR ----
        // recognize 单独放宽请求体限制（见 routes::ocr::RECOGNIZE_BODY_LIMIT），
        // 避免 >1.5MB 原图 base64 后触发 axum 默认 2MB 上限的 413
        ("POST", "/api/ocr/recognize", || {
            post(routes::ocr::ocr_recognize)
                .layer(DefaultBodyLimit::max(routes::ocr::RECOGNIZE_BODY_LIMIT))
        }),
        ("GET", "/api/ocr/status", || get(routes::ocr::ocr_status)),
        ("POST", "/api/ocr/install", || {
            post(routes::ocr::ocr_install)
        }),
        ("POST", "/api/ocr/uninstall", || {
            post(routes::ocr::ocr_uninstall)
        }),
        // ---- 脚本（scripts）----
        ("POST", "/api/scripts/run", || {
            post(routes::scripts::run_script)
        }),
        ("GET", "/api/scripts/binaries", || {
            get(routes::scripts::list_binaries)
        }),
        ("GET", "/api/scripts/{task_id}", || {
            get(routes::scripts::get_script)
        }),
        ("PUT", "/api/scripts/{task_id}", || {
            put(routes::scripts::update_script)
        }),
        ("DELETE", "/api/scripts/{task_id}", || {
            delete(routes::scripts::delete_script)
        }),
        // ---- 工具（tools）----
        ("GET", "/api/tools/task-recorder.user.js", || {
            get(routes::tools::task_recorder)
        }),
        // ---- 鉴权（auth）----
        // bootstrap/管理密码换取端点：请求方必须已持有不经网络发放的凭据
        // （界面 fragment 携带的 bootstrap，或非回环绑定下的管理密码），
        // 不构成免鉴权绕过，中间件对此路径豁免（见 web::auth 模块说明）
        ("POST", "/api/auth/exchange", || {
            post(auth::exchange_handler)
        }),
        // 回环监听下的本地免引导入口：直接下发 token（2026-11-13 本地信任模型，
        // 非回环绑定 404；取舍与残留风险见 web::auth 模块文档）
        ("GET", "/api/auth/local-token", || {
            get(auth::local_token_handler)
        }),
    ]
}

/// 本地管理界面的 CSP 策略串
///
/// 样式表与字体均放行 jsDelivr：正文字体 Noto Sans SC 以 `<link rel=stylesheet>`
/// 外链 @fontsource 分片（见 frontend/index.html），该请求属 `style-src` 管辖，
/// 其内部 `@font-face` 指向的字体文件才走 `font-src`——两处缺一都会失败
/// （曾只放行 `font-src`，样式表被 `style-src` 拦掉，远端字体实际从未生效）。
/// scripts 仍限 `'self'`。抽为常量以便回归测试锁定这两个来源。
const CONTENT_SECURITY_POLICY: &str = "default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline' https://cdn.jsdelivr.net; img-src 'self' data: blob:; font-src 'self' data: https://cdn.jsdelivr.net; connect-src 'self' ws://127.0.0.1:* ws://localhost:*; object-src 'none'; base-uri 'none'; frame-ancestors 'none'";

/// 为本地管理界面统一附加浏览器安全响应头。
async fn security_headers(req: Request<Body>, next: Next) -> Response {
    let mut response = next.run(req).await;
    let headers = response.headers_mut();
    headers.insert(
        HeaderName::from_static("content-security-policy"),
        HeaderValue::from_static(CONTENT_SECURITY_POLICY),
    );
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        HeaderName::from_static("x-frame-options"),
        HeaderValue::from_static("DENY"),
    );
    headers.insert(
        HeaderName::from_static("referrer-policy"),
        HeaderValue::from_static("no-referrer"),
    );
    response
}

/// 构建完整的 Axum Router（含嵌入前端回退）
pub fn build_router(state: AppState) -> Router {
    let mut api = Router::new();
    for (_method, path, build) in route_table() {
        api = api.route(path, build());
    }

    // CORS：仅放行本机 Origin（开发期 Vite dev server 与生产同源均覆盖）。
    // 此前使用 mirror_request 镜像任意 Origin，等于允许任意网站跨域读写
    // 本地 API（配合无鉴权可触发删除任务、关闭应用等危险操作）。
    // 注意 CORS 只防「跨源读」：DNS rebinding 把攻击者域名解析到 127.0.0.1
    // 后请求同源化，CORS 失效——回环绑定下的 Host 头校验（host 模块）补足
    // 这条路径。
    let cors = CorsLayer::new()
        .allow_origin(AllowOrigin::predicate(|origin, _| {
            let s = origin.to_str().unwrap_or("");
            s.starts_with("http://127.0.0.1:")
                || s.starts_with("http://localhost:")
                || s.starts_with("http://[::1]:")
        }))
        .allow_methods(AllowMethods::any())
        .allow_headers(AllowHeaders::any());

    // Gzip 压缩
    let compression = CompressionLayer::new();

    // Host 校验策略随 AppState 注入（监听绑定回环时强制校验，Docker/LAN 跳过）
    let host_policy = state.host_policy;

    Router::new()
        .merge(api)
        // WebSocket
        .route("/ws/logs", get(ws::logs_handler))
        // openapi.json（嵌入，生产可用）
        .route("/openapi.json", get(static_files::openapi_handler))
        // 静态文件（所有未匹配路由 → SPA 回退）
        .fallback(static_files::handler)
        // Host 头校验：阻断 DNS rebinding（绑定回环时生效，详见 web::host）
        .layer(middleware::from_fn(move |req, next| {
            host::validate_host(host_policy, req, next)
        }))
        // 本地 API 鉴权：所有 /api/* 与 /ws/* 请求必须携带有效 token，
        // 防止本地恶意网页（CSRF）与其他进程调用危险接口
        .layer(middleware::from_fn_with_state(
            state.auth_token.clone(),
            auth::auth_middleware,
        ))
        .layer(middleware::from_fn(security_headers))
        .layer(compression)
        .layer(cors)
        .with_state(state)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 路径参数名归一化：`/api/tasks/{id}` 与 `/api/tasks/{task_id}` 等价
    ///（openapi.json 沿用历史参数名，路由侧参数名可独立演化）
    fn normalize_path(path: &str) -> String {
        let mut out = String::with_capacity(path.len());
        let mut in_brace = false;
        for c in path.chars() {
            match c {
                '{' => {
                    out.push('{');
                    in_brace = true;
                }
                '}' => {
                    out.push('}');
                    in_brace = false;
                }
                _ if !in_brace => out.push(c),
                _ => {}
            }
        }
        out
    }

    /// 契约校验：route_table 与根目录 openapi.json 的 /api/* 路径双向一致
    ///
    /// 任一侧新增/改名/遗漏路由时此测试失败，消除"改代码漏改文档"的
    /// 三处手工同步问题（路由 ↔ openapi.json ↔ 前端 types）
    #[test]
    fn openapi_json_matches_route_table() {
        let spec: serde_json::Value = serde_json::from_str(include_str!("../../openapi.json"))
            .expect("openapi.json 应为合法 JSON");
        const METHODS: [&str; 5] = ["get", "post", "put", "patch", "delete"];

        let mut spec_set = std::collections::BTreeSet::new();
        let paths = spec
            .get("paths")
            .and_then(|p| p.as_object())
            .expect("openapi.json 应含 paths 对象");
        for (path, ops) in paths {
            // 只校验 /api/*（/ws、/openapi.json 等非本表管辖）
            if !path.starts_with("/api/") && path != "/api" {
                continue;
            }
            for method in ops
                .as_object()
                .into_iter()
                .flat_map(|m| m.keys())
                .filter(|k| METHODS.contains(&k.as_str()))
            {
                spec_set.insert(format!(
                    "{} {}",
                    method.to_uppercase(),
                    normalize_path(path)
                ));
            }
        }

        let mut table_set = std::collections::BTreeSet::new();
        for (method, path, _) in route_table() {
            table_set.insert(format!("{} {}", method, normalize_path(path)));
        }

        let spec_only: Vec<_> = spec_set.difference(&table_set).collect();
        let table_only: Vec<_> = table_set.difference(&spec_set).collect();
        assert!(
            spec_only.is_empty(),
            "openapi.json 声明但路由表缺失（文档过期或路由遗漏）: {spec_only:?}"
        );
        assert!(
            table_only.is_empty(),
            "路由表存在但 openapi.json 未声明（需同步 openapi.json）: {table_only:?}"
        );
    }

    /// 生成 spec ⊇ 路由表（T5-0 契约管线）
    ///
    /// [`openapi::merged_openapi_json`] 是生成侧权威文档（utoipa 注解域 ⊕ 手写
    /// baseline），合并结果必须完整覆盖路由表——后续批次把更多域改为生成源时，
    /// 本测试保证"注解 → 生成 spec"链路不丢路由；committed 文件的方法+路径
    /// 一致性仍由上方 `openapi_json_matches_route_table` 兜底。
    #[test]
    fn generated_openapi_covers_route_table() {
        let spec = crate::web::openapi::merged_openapi_json();
        const METHODS: [&str; 5] = ["get", "post", "put", "patch", "delete"];

        let mut spec_set = std::collections::BTreeSet::new();
        for (path, ops) in spec
            .get("paths")
            .and_then(|p| p.as_object())
            .expect("合并 spec 应含 paths 对象")
        {
            if !path.starts_with("/api/") && path != "/api" {
                continue;
            }
            for method in ops
                .as_object()
                .into_iter()
                .flat_map(|m| m.keys())
                .filter(|k| METHODS.contains(&k.as_str()))
            {
                spec_set.insert(format!(
                    "{} {}",
                    method.to_uppercase(),
                    normalize_path(path)
                ));
            }
        }

        for (method, path, _) in route_table() {
            assert!(
                spec_set.contains(&format!("{method} {}", normalize_path(path))),
                "路由表条目 {method} {path} 未被生成 spec 覆盖"
            );
        }
    }

    /// CSP 必须同时放行远端字体所需的两个来源
    ///
    /// 远端 CSS 以外链样式表加载走 `style-src`，其内部 `@font-face` 的字体文件走
    /// `font-src`；只放行其一都会让字体静默失效（浏览器仅报 CSP 违规、不报错中断），
    /// 故用本测试锁定，避免将来清理 CSP 时误删。
    #[test]
    fn csp_allows_remote_font_stylesheet_and_files() {
        for directive in ["style-src", "font-src"] {
            let value = CONTENT_SECURITY_POLICY
                .split(';')
                .map(str::trim)
                .find(|d| d.starts_with(directive))
                .unwrap_or_else(|| panic!("CSP 缺少 {directive} 指令"));
            assert!(
                value.contains("https://cdn.jsdelivr.net"),
                "{directive} 未放行 jsDelivr（{value}），远端字体将失效"
            );
        }
        // script-src 不得因字体需求而放宽
        let script = CONTENT_SECURITY_POLICY
            .split(';')
            .map(str::trim)
            .find(|d| d.starts_with("script-src"))
            .expect("CSP 应含 script-src");
        assert_eq!(
            script, "script-src 'self'",
            "script-src 只应限 'self'，不得引入外部脚本源"
        );
    }

    /// 组合级 rebinding 探针：鉴权豁免端点仍被 Host 校验包裹
    ///
    /// 钉住 `web::host` 模块声明的主要防护对象——rebinding 请求打到
    /// `GET /api/auth/local-token`（auth 层豁免）必须被 host 层拦成 403，
    /// 而非 401 / 200。auth / host 各自的单测互不感知挂载顺序，本测试把
    /// 「auth 外层 → host 内层」的组合行为整体锁定：调换挂载顺序、把
    /// local-token 移出豁免表或 host 层被绕过时直接失败。
    #[tokio::test]
    async fn rebinding_request_to_local_token_is_rejected_by_host_layer() {
        use axum::body::Body;
        use axum::http::{Request, StatusCode, header};
        use axum::routing::get;
        use tower::ServiceExt;

        // 与 build_router 同序：host 先挂（内层）、auth 后挂（外层）
        let app = Router::new()
            .route("/api/auth/local-token", get(|| async { "token" }))
            .layer(middleware::from_fn(move |req, next| {
                super::host::validate_host(super::host::HostPolicy::LoopbackOnly, req, next)
            }))
            .layer(middleware::from_fn_with_state(
                std::sync::Arc::from("test-token"),
                super::auth::auth_middleware,
            ));

        // rebinding 形态：Host 为攻击者域名 → host 层 403（非 401，更非 200）
        let rebinding = Request::builder()
            .uri("/api/auth/local-token")
            .header(header::HOST, "attacker.example.com:50721")
            .body(Body::empty())
            .expect("构造请求");
        let resp = app.clone().oneshot(rebinding).await.expect("oneshot");
        assert_eq!(resp.status(), StatusCode::FORBIDDEN);

        // 对照组：回环 Host 正常穿过豁免路径拿到 token
        let legit = Request::builder()
            .uri("/api/auth/local-token")
            .header(header::HOST, "127.0.0.1:50721")
            .body(Body::empty())
            .expect("构造请求");
        let resp = app.oneshot(legit).await.expect("oneshot");
        assert_eq!(resp.status(), StatusCode::OK);
    }
}
