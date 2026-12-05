# Campus-Auth（认证喵）校园网自动认证工具（Rust 重写版）

## 项目概述

Campus-Auth（中文名「认证喵」）是一个校园网自动认证工具。Rust 重写版为单 binary crate + Python 子进程（浏览器自动化），便携版解压即用。Rust 侧负责控制平面（网络监测、登录状态机、调度、配置、Web API、系统托盘），Python 侧作为按需执行插件负责浏览器自动化（Playwright）和 OCR（ddddocr）。

安卓端（`feat/android` 分支开发中）：复用同一 Rust 控制平面——`android` feature 经 cargo-ndk 编 cdylib（`src/ffi_android.rs` JNI 薄层）+ `android/` Kotlin 壳以系统 WebView 加载本机 axum 内嵌前端；P0 编译已打通，收敛清单与阶段计划见 `docs/plan-next.md`「安卓端开发」。

当前主程序版本：5.2.0-beta.2（用户可见更新见 `docs/updatelog.md`，逐项更改见 `docs/changelog.md`；`Cargo.toml` / `frontend/package.json` / `openapi.json` 三端同版）。Python Worker 版本独立固定为 1.0.0。

## 技术栈

| 领域 | 选型 |
|------|------|
| 语言 / Edition | Rust 2024, MSRV 1.91（构建工具链由 rust-toolchain.toml 固定 1.98） |
| 异步运行时 | tokio（按需裁剪，原 full：rt-multi-thread / macros / net / fs / process / signal / sync / time / io-util，见 Cargo.toml） |
| HTTP 框架 | axum 0.8 + tower-http |
| HTTP 客户端 | reqwest (rustls-tls) |
| 序列化 | serde + serde_json |
| 原子配置 | arc-swap |
| CLI | clap (derive) |
| 日志 | tracing + tracing-subscriber |
| 错误处理 | thiserror (库) + anyhow (应用层) |
| 加密 | aes-gcm (AES-256-GCM) |
| 清单签名 | ed25519-dalek 2（发布清单 ed25519 离线签名/校验，见 `src/updater/signature.rs`） |
| 敏感数据清零 | zeroize |
| 时间 / Cron | chrono + cron |
| 系统托盘 | tray-icon |
| 系统通知 | notify-rust（Windows toast / Linux DBus），原生通知助手（macOS UserNotifications） |
| API 契约 | utoipa（`#[utoipa::path]` 注解 → OpenAPI 3.1.0 文档生成，见 `src/web/openapi.rs`） |
| 属性测试 / Fuzz | proptest（512 cases 统一口径）/ cargo-fuzz（`fuzz/` 独立 crate） |
| 前端嵌入 | rust-embed |
| 进程管理 | tokio::process |
| 文件锁 | fs4 |
| 前端 | Vue 3 + TypeScript + Vite |

## 开发命令

```bash
# 编译
cargo build

# 运行
cargo run

# 运行测试
cargo test

# 运行指定测试
cargo test test_config_service

# 代码检查
cargo clippy -- -D warnings

# 格式化
cargo fmt

# 跳过前端嵌入的检查（开发时 frontend/dist 不存在）
cargo check --features no-embed

# 前端开发
cd frontend && npm run dev

# 前端构建
cd frontend && npm run build
```

## 代码规范

### 命名约定

| 类型 | 风格 | 示例 |
|------|------|------|
| 函数/变量 | `snake_case` | `get_profile`, `check_interval` |
| 类型/Trait | `PascalCase` | `RuntimeConfig`, `ScheduleEngine` |
| 常量 | `UPPER_SNAKE_CASE` | `DEFAULT_TIMEOUT`, `PROJECT_ROOT` |

### 注释与文档

- 所有注释、doc comment、文档均使用**中文**
- 每个模块必须有 `//!` 模块级 doc comment（一行摘要）
- 公共 API（struct、enum、fn、trait）必须有 `///` doc comment
- 行内注释解释"为什么"而非"是什么"，写在代码上方
- 标记约定：`TODO:`、`FIXME:`、`HACK:`（全大写 + 冒号）

### 错误处理

- 库/模块级错误用 `thiserror` 定义 `enum XxxError`
- 应用层（main、启动编排）用 `anyhow::Result`
- 错误传播优先用 `?`，避免 `.unwrap()`（测试除外）

### Lint

启用 `clippy` 全部默认规则，CI（`.github/workflows/ci.yml`）要求 `cargo clippy --all-targets -- -D warnings` 零警告（另含 `cargo fmt --check` / `cargo test`（双平台矩阵，含 `rust-tests-unix` 真机）/ frontend `typegen:check + typecheck + eslint + stylelint + build + vitest`（vitest 含覆盖率阈值）/ `compileall` / `uv run pytest` / `e2e-login-chain` mock→二进制→Worker 全链路（windows + macOS 双平台）/ 核心域覆盖率门禁，见 `.github/workflows/ci.yml`；另有 `audit.yml` 月度供应链审计与 `fuzz.yml` cargo-fuzz 每周冒烟）。

### 前端样式

- 新代码归属判据（详见 `frontend/src/styles/index.css` 文件头）：跨组件复用 / 含 `[data-theme]` 分支 / 涉及 `tsk-*` `settings-*` 等共享类 → `frontend/src/styles/` 分层文件；单组件私有、无主题分支 → `<style scoped>`（建议 ≤200 行，超出即考虑上提）。
- 禁止在 scoped 中改写共享类的声明值——需要分叉时给共享类加 `--xxx` 变量，scoped 只声明变量（参考 `tsk-table` 名称列的 `--tsk-col-name-w`）。

## 项目结构

```
campus-auth/
├── Cargo.toml
├── openapi.json              # Web API 契约（utoipa 生成 ⊕ 手写 baseline 按路径合并的产物，OpenAPI 3.1.0；重生成 UPDATE_OPENAPI=1，详见「Web API 契约」节）
├── Dockerfile / docker-compose.yml / docker-compose.build.yml / .dockerignore  # GHCR 部署 + 本地源码构建（entrypoint.sh root 启动修正卷属主后经 setpriv 降权 exec，主进程 / Worker / Chromium 实际以 uid 1000 campus 运行）
├── docker/                   # Docker 辅助（entrypoint.sh / README / override 示例）
├── build.ps1                 # 便携版打包脚本（pwsh 7+，产物含 Docker 文件与版本 marker）
├── src/
│   ├── lib.rs                # 库入口：聚合全部模块 + 统一 ServiceHandle
│   ├── main.rs               # CLI 解析 → 启动分发
│   ├── helper_main.rs        # 更新替换 + 卸载助手（独立 binary：campus-auth-helper）
│   │                         #   --apply-update 等主进程退出后换 exe；--uninstall 等主进程
│   │                         #   退出后删安装目录（Windows 需两段式：先复制到 %TEMP% 再删）
│   ├── browser.rs            # 浏览器二进制探测与启动（登录侧共用）
│   ├── ffi_android.rs        # Android JNI 薄层（仅 target_os = "android" 编译，feature android；P0 骨架，TODO(P1) 收敛清单见文件头）
│   ├── app.rs                # Axum 服务器构建 + 托盘初始化
│   ├── container.rs          # ServiceContainer: Arc 共享状态（13 服务 + EventBus/Metrics/uptime 3 横切，共 16 字段）
│   ├── launcher/             # 启动状态机（full / lightweight / login-once；cli/config/locks/modes/engine_watch/restart/shutdown 七子模块 + mod 共享状态）
│   ├── logging.rs            # 日志子系统（初始化 / 动态级别 / WS 广播 Layer）
│   ├── engine/               # 调度引擎（单 tokio task + select!，含 slot.rs 可替换句柄槽）
│   ├── monitor/              # 网络监测（probes 三类探测 / decision 证据判定纯函数 / portal 门户重定向 / diagnostics 一键诊断，Web 层按需构造不入容器）
│   ├── login/                # 登录编排（状态机、去重、抢占、重试；三种渠道：
│   │                         #   浏览器=Worker / http=进程内发请求 / script=进程内起子进程）
│   ├── config/               # 配置系统（ArcSwap + 加密 + 迁移）— 源码模块，对应运行时 /config（.gitignore / 锚定，勿混淆）
│   ├── uninstall/            # 卸载计划（删什么 / 拒什么 / 怎么删）——**单一事实源**：
│   │                         #   界面据此列清单、campus-auth-helper --uninstall 据此执行
│   ├── web/                  # Web API + WebSocket（host.rs 回环 Host 头校验防 DNS rebinding——axum 内层，auth 豁免路径亦被其包裹（请求先过 auth 再到 host，组合探针测试见 web/mod.rs tests）；auth.rs bootstrap 握手鉴权；openapi.rs utoipa 契约管线；ssrf 解析钉扎；routes/ 按域拆分 20 文件：config/profiles/login/http_tasks/monitor/scheduler/tasks/scripts/tools/system/autostart/debug/history/repo/background/uninstall/ocr/ai/notification/diagnostics 等，细粒度 state 注入）
│   ├── scheduler/            # 定时任务（独立 tokio task）
│   ├── tasks/                # 任务管理 — 源码模块，对应运行时 /tasks（.gitignore / 锚定）
│   ├── network/              # 网络接口
│   ├── bridge/               # Python Bridge（NDJSON IPC）— Rust 侧桥，对应 python_worker/ 执行侧；拆分为 mod（Supervisor select! 主循环）/ api / state / session（会话互斥矩阵）/ error / debug / lifecycle（懒加载 + 空闲回收）/ test_support + ipc（NDJSON 协议）/ job（Windows Job Object）/ orphan（孤儿 chromium 清理）/ process（子进程 + 行解析）/ worker（状态机）
│   ├── status/               # StatusManager: 状态快照 + watch 推送
│   ├── events/               # 事件总线（EventBus：typed AppEvent 9 变体 + broadcast 1024；sink JSONL 按日落盘 events/ 保留 30 天；载荷白名单式摘要、凭据在结构上无字段）
│   ├── notification/         # 推送通知（订阅 EventBus：类型集合过滤 + 免打扰时段 → template 脱敏摘要渲染 → sender 五类通道 Webhook/Bark/Server酱/Telegram/os）
│   ├── environment/          # 环境管理器（bootstrap 两阶段引导 / browser_registry 双端一致判定 / health 探测 / python venv；uv/ 子目录：download 镜像测速 / verify 实启校验 / sync / process）— 源码模块，对应运行时 /environment（.gitignore / 锚定，空目录按需生成）
│   ├── ai/                   # AI 任务生成（LLM 配置 + 提示词 + 生成编排）
│   ├── updater/              # 版本更新（检查 + 下载 + 应用，通道：Stable/Prerelease/All，状态落盘 update/last_check.json，见 GET /api/update-state）
│   ├── tray/                 # 系统托盘（tray-icon）
│   └── utils/                # 工具（paths 运行时目录布局单一事实源 / lock PID 文件锁 / metrics / io 原子写 / io_human 人话化 IO 错误文案 / archive_guard / 平台特定代码）
├── frontend/                 # Vue 3 + TypeScript + Vite — public/ 静态资源，dist/ 为 Vite 构建产物（rust-embed 嵌入，.gitignore 忽略）；src/api/generated/ 为 openapi-typescript 生成类型（npm run typegen 管线，切换完成前字段级契约以手写 src/api/types.ts 为准）；与 resources/ 职责分离
├── android/                 # 安卓端 Gradle 壳工程（AGP/Kotlin：MainActivity WebView + AuthForegroundService specialUse + BootReceiver；照 openwrt/ feature 先例，计划见 docs/plan-next.md「安卓端开发」）
├── python_worker/            # Python Worker 子进程（Playwright + OCR）— 执行侧，对应 Rust 侧 src/bridge/；worker_main.py IPC 入口 + playwright_worker.py 组装门面（COMMANDS 18 条注册表单一事实源），伴生模块 Mixin 拆分（browser_lifecycle / browser_launch / browser_detect / step_engine / step_handlers / task_runner / profile_commands / config_session / auto_login / capture_commands / capture_kit / debug_commands / debug_session / ocr_commands / ocr_runtime / cancel_registry / worker_paths / models / variable_resolver，纯逻辑层不依赖 Playwright 可直接单测），IPC 契约见 python_worker/README.md
├── tests/                    # 集成测试（common/ 共享辅助）+ fixtures/ 隔离基座模板 & mock-servers/ 轻量门户（统一测试入口，见 tests/README.md）；原 mock_portal/ 已整体搬迁至 tests/mock-servers/full-portal/
├── fuzz/                     # cargo-fuzz 独立 crate（自带 lockfile，不纳入主工程口径）：fuzz_config_json / fuzz_migrate / fuzz_parse_ipc 三 target，CI fuzz.yml 每周冒烟
├── docs/                     # 文档：updatelog（用户）/ changelog（开发）/ known-issues / plan-next / guides（含 architecture.md 架构图与模块地图——依赖关系与数据流权威参照）/ assets（README 引用的截图）/ promo（介绍演示页）；reports/ 与 compose/ 为过程产物（.gitignore 忽略）
├── resources/                # 随二进制分发的静态资源（icons/ 托盘与浏览器图标、tools/ 脚本，rust-embed 嵌入；manifest-pubkey 清单签名公钥——非 rust-embed，build.rs 构建期按 CAMPUS_MANIFEST_SIGNING=1 注入二进制），区别于 frontend/public 与 frontend/dist
└── .github/workflows/        # ci.yml（fmt + clippy + test 双平台（含 e2e-login-chain + rust-tests-unix）+ 前端构建 + vitest + 覆盖率门禁 + pytest）+ audit.yml（月度供应链审计）+ fuzz.yml（每周冒烟）+ release.yml + openwrt.yml
```

## 架构要点

### ServiceContainer（13 服务 + 3 横切，共 16 字段拓扑排序）

所有服务通过 `Arc` 构造注入，无延迟绑定、无全局变量。`EventBus` 最先构造（登录 / 监测 / 任务 / 更新 / 环境等所有潜在发布方都排在它之后，消费方与发布方互不感知），其后按依赖拓扑排序（见 `src/container.rs`，文件头与 `new()` 注释均为 16）：

ConfigService → ProfileService → LoginHistoryService → StatusManager → TaskManager → BridgeSupervisor → EnvironmentManager → TaskExecutor → MonitorService → LoginOrchestrator → SchedulerService → UpdaterService → Engine（EngineSlot）

横切组件 3 个：`EventBus`（类型化事件总线，`Arc<EventBus>`——typed `AppEvent` 9 变体：登录成败 / 网络翻转 / 任务成败 / UpdateAvailable / EnvironmentReady / ProfileSwitched；tokio broadcast 容量 1024、Lagged 仅 warn 后继续；载荷为白名单式摘要，凭据 / token / URL 查询串在结构上不存在对应字段；订阅方 = EventSink JSONL 落盘（`events/` 按日 30 天保留）+ 推送通知服务 + 诊断/Dashboard）、`Metrics`（运行指标，`Arc<Metrics>`）与 uptime 定时器（`CancellationToken` child）。三者与 13 服务合计 16 字段，即 `src/container.rs:1` 的“16 字段拓扑排序”口径。`startup()` 另行启动 4 个后台任务（EventSink 落盘 / 推送通知 / Scheduler 循环 / Bridge 主循环），句柄经 `StartupHandles` 交 Launcher 统一管理。AutoStartService / DebugSessionManager / TaskRegistry / TaskHistoryStore / WebSocketManager 未独立成服务，相关功能由 TrayManager / Scheduler / Bridge 内聚实现。

新增服务时在链中插入 `Arc::new(...)` 即可。

### ServiceHandle 统一模式

可启停的后台服务遵循统一句柄（见 `src/lib.rs`）：

```rust
struct ServiceHandle {
    stop_tx: watch::Sender<bool>,
    join_handle: JoinHandle<()>,
}
```

`BridgeSupervisor` / `SchedulerService` / `TrayManager` 使用 `ServiceHandle`（`stop_tx: watch` + `stop_with_timeout`）。`EventSink`（`events::spawn_event_sink`）与推送通知服务（`notification::spawn_notification_service`）同样返回 `ServiceHandle`，经 `container.startup()` 的 `StartupHandles`（scheduler / bridge / event_sink / notification 四字段）交 Launcher 统一 stop；EventSink 同时受应用关闭令牌驱动（令牌取消即排空退出，句柄保留供显式停用）。`Engine` 为可崩溃重启特例，使用 `EngineSlot(Arc<ArcSwapOption<EngineHandle>>)` + `EngineHandle { engine: Arc<Engine>, join_handle, completed: CancellationToken }`，命令经 `slot.dispatch/try_dispatch` 派发（见 `src/engine/slot.rs` 与 `src/engine/mod.rs`），`ServiceHandle` 的 `watch` 语义不适用于 Engine。

服务主循环用 `tokio::select!` 同时等待业务逻辑和停止信号。

### 模块间通信

| 方式 | 用途 |
|------|------|
| `Arc<T>` 构造注入 | 服务间长期依赖 |
| channel (mpsc/oneshot) | 一次性命令/结果 |
| `Arc<ArcSwap<T>>` | 高频读低频写的共享快照（仅 ConfigService 的 RuntimeConfig） |

禁止跨模块直接访问内部状态或共享 `Mutex`；服务内部可用 `tokio::sync::Mutex` / `std::sync::Mutex`（按需 `into_inner` 处理 poison），见 `bridge` / `scheduler` / `status` 现状。

### Engine

单 tokio task，`tokio::select!` 等待：命令 channel > 网络检查定时器 > Profile 切换检测。登录重试由 LoginOrchestrator 内部管理。定时任务由独立的 SchedulerService 负责。

### Python Bridge

NDJSON IPC 协议：Rust 通过 stdin 发命令，Worker 通过 stdout 返结果。Bridge Supervisor 懒加载 Worker，空闲超时后关闭释放内存。Worker 崩溃不影响 Rust 控制平面。

命令并发由 `check_session_compat` 互斥矩阵裁决（`bridge/session.rs`，统一执行入口内检查）：OCR 轻量请求与任意会话并发、不占单会话槽位；浏览器登录共享同一会话槽位且互不排斥（渠道内去重/抢占在登录编排层）。持久会话类命令（`profile_session_start/stop` / `profile_auto_login`）归会话通道，各带命令级超时预算（`CONFIG_SESSION_START_TIMEOUT` 90s / `CONFIG_SESSION_STOP_TIMEOUT` 30s / `PERSISTENT_AUTO_LOGIN_TIMEOUT` 300s，见 `bridge/mod.rs`；会话存续期不在预算内，`profile_auto_login` 实际由会话总超时 `login_timeout` 兜底）。

### Updater（更新器）

- 通道：`UpdateChannel::{Stable,Prerelease,All}`（`src/config/schema.rs`），`All` 下正式/预发布一起按 semver 取最高，列表为空即 `NoMatchingRelease`；`Prerelease` 枚举为空时回退正式版清单（单包口径）。枚举候选缺当前平台包或校验文件时只尝试同一通道内的更低版本。
- 发布清单：每个 GitHub Release 上传一份 `latest.json` 集中保存各桌面包的下载地址和 SHA-256。配置签名密钥时对整份清单签名，签名校验通过后再按本机平台选包。
- 状态落盘：`update/last_check.json`（UTC RFC3339，`GET /api/update-state` 回放，前端“上次检查”数据源）；每次检查无论成败均刷新
- 开关：全局 `auto_check_enabled` 为总开关（关后仅手动检查）；`check_interval_hours==0` 仅启动检查；有周期检查时 `check_on_startup` 与首轮 due_now 语义等价
- 代理收敛：`resolved_proxy_url()`（`proxy_url` 显式优先，回退旧 `proxy_port` 兼容）
- 手动更新：两条入口，信任口径**不同**——
  - **本地包复用**（`update/` 根目录扫描，`src/updater/local.rs`）：必须与远程清单声明的 SHA256 一致才复用；探测在 `check_update`（仅回报 `UpdateInfo.local_package` 供前端提示），暂存在 `download_stage_and_pending`（**重新扫描 + 边复制边哈希**，防 check→apply 之间文件被替换使信任锚断裂）；文件名取远程资产名而非本地名（决定解压分派）。不符即忽略并回退下载。
  - **手动选择安装包**（`POST /api/system/update-package`，上传 multipart）：**不比对远程摘要**——自编译包/镜像重打包必不匹配，用户显式选定即采纳，只需能从包里解出可执行文件。硬约束：target 恒取 `current_exe()`、Worker 目录须为内置 `<base>/python_worker`、版本须严格高于当前（同 helper `pending_version_allowed`，否则留下永远无法应用的 pending）、exe 摘要由本进程实算写入 pending。Web 层把 multipart **流式落临时文件**、更新器收路径再复制（不整包进内存）。
  - **固定版本快照**（`POST /api/system/update` 携带 version/url/sha256 三项，`ApplyUpdateBody::into_pinned`，见 `src/web/routes/system.rs`）：**不走清单**——不比对 ed25519 签名与远程摘要，仅校验 URL 白名单 / SHA256 格式 / semver 高于当前，信任口径与手动上传包同级（持有 token 的本地调用方显式选定即采纳——2026-11-19 成文取舍，与「Web 服务安全防线」的纯本地应用信任模型同源）；任一校验不过即回退服务端重查清单（body 省略即重查）。
  - 共同点：落盘均走 `finalize_staged_package`（解压产物 → exe 摘要 → `pending.json`），无旁路；`UpdaterError::PackageNotNewer` / `ExtractFailed` 映射 400（用户可纠正），`LoginInProgress` / `UpdateInProgress` / `Cancelled` 映射 409。
  - **取消语义**：`cancel_pending_update()`（卸载流程调用）先在状态临界区置 `update_cancelled` 标记，等待独立任务持有的操作互斥释放，再清 `pending.json` + staging；最终 pending 提交、助手唤醒与取消标记共用临界区，阻止在途操作于取消完成后重新提交。调用方中断不提前释放正在执行的阻塞 I/O 所有权；失败卸载的恢复只复位取消标记。返回值是"**确实**取消掉了"（存在 pending 且清理后复查 pending 与 staging 均消失），不是仅"此前有 pending"。
  - 清单声明的 `size` 为咨询性字段（同 UPD-7），不符仅告警、以摘要为准
- 版本探测（`src/updater/version_info.rs`）：Windows 读 PE VERSIONINFO 资源（手写最小解析器，零新依赖）；非 Windows（Mach-O / ELF 无等价机制）读发布包组装产物**版本 marker 文件 `campus-auth.version`**（与 exe 同目录，单行纯 semver，release.yml / build.ps1 组装时写入），缺失或损坏回退链与"无版本资源"一致——上传路径以 `VersionUnrecognized` 明确拒绝（fail-closed）
- **ed25519 清单签名 + 版本单调（T6-4 已落库，`src/updater/signature.rs` / `check.rs` / `mod.rs`）**：
  - **签名对象**：清单文档剥离 `signature` 字段后的确定性规范化 JSON（对象键递归按字典序、无空白、serde_json 标准转义），不是文件原文——镜像/代理重排键序或改空白后验证一致通过；规范化只钉死清单实际用到的 JSON 子集（无浮点数），规则一经发布不可变更
  - **验证策略按构建形态二选一**：release 流程在 Secret `MANIFEST_SIGNING_KEY` 存在时以 `CAMPUS_MANIFEST_SIGNING=1` 构建，`build.rs` 读仓内 `resources/manifest-pubkey` 经 `option_env!` 注入公钥（构建期校验 44 字符 base64 格式）——该类构建对清单**严格校验 fail-closed**：`signature` 缺失 / 畸形 / 校验失败一律 `ManifestSignatureInvalid` 拒绝，不降级；未嵌公钥构建（默认开发/CI）不校验，与历史未签名清单兼容。**同源同批**是安全语义核心：公钥嵌入与清单签名必须来自同一批发布（release.yml build / manifest 两 job 由同一 secret 判定）——嵌了公钥却发未签名清单，会让该版本之后所有客户端拒绝一切更新。签名/复核工具链为助手 `--gen-signing-key` / `--sign-manifest` / `--verify-manifest`（与客户端共用同一套规范化实现，无算法漂移）
  - **校验点只覆盖清单文件路径**：自定 `latest.json` 镜像（`check.rs` 格式 1 分支）与 GitHub Release 附带的已签名 `latest.json` 资产（优先于逐资产合成，对完整清单整体签名）两处。GitHub Release 路径的回退口径**按构建形态二分**（T6-4b）：嵌公钥构建下 latest.json 资产**缺失或不可用一律直接拒绝**——缺失报 `SignedManifestMissing`，下载/解析/签名校验失败原样上抛（签名失败是篡改信号），已签名清单缺当前平台包报 `PlatformNotAvailable` 交候选回退处理，**绝不回退逐资产合成清单**（合成清单无签名字段、纯 TLS 信任，与嵌钥构建的签名信任锚不可共存）；未嵌公钥构建不做签名校验，资产不可用时照旧回退合成清单（版本取 tag、摘要取 `.sha256` 伴随文件，与历史兼容语义一致）。升级窗口：签名启用（Secret 注入）后的首个发布起「公钥嵌入 + 已签名清单资产」恒同批产出；签名启用前的旧发布仅在通道枚举候选回退的异常窗口内可能被拒，下个正常发布即恢复
  - **版本单调（回滚保护）**：`update/last_check.json` 记录同通道已见最高版本（`highest_seen_version` / `highest_seen_channel`），手动与后台检查共用闸门 `ensure_manifest_not_rollback`：只拒「> 当前版本且 < 已见最高」的可能驱动降级安装的清单（≤当前的清单不拒——那是正常"已是最新"；记录缺失/损坏按无保护处理，状态文件不在清单攻击面内）；记录按通道隔离（切通道主动降级不受历史压制）；检查失败只刷新时间与错误原因、**保留**单调记忆（`failed_check_state`），防攻击者诱导一次检查失败清记忆后重放旧签名清单。已知取舍：同通道「< 已见最高但 > 当前」的窄窗口清单（如 All 通道候选回退）也会被拒，恢复依赖正常发布

### 前端嵌入

Vite 构建产物通过 `rust-embed` 编译进二进制。开发时可用 `--features no-embed` 跳过嵌入。

### Web API 契约（openapi.json）

根目录 `openapi.json` 是 **utoipa 生成 ⊕ 手写 baseline 按路径合并**的产物（`src/web/openapi.rs` 的 `merged_openapi_json`）：已注解域（`#[utoipa::path]`，routes/ 20 域已全部注解挂载——notification / diagnostics 已随 T5-1 收口，system 域零散 handler（update-state 与 mirror-probe / mirror-preference 三端点）已随 2026-11-19 契约批次接入，events / browsers 等非 route 文件域与 /ws 仍维持手写条目；注解须在 `src/web/openapi.rs` 的 `paths` 挂载后才进入生成管线）中已挂载域的路径条目以生成源为准（整体替换手写条目），未挂载与未注解条目维持手写；`components.schemas` 由生成管线产出（错误信封 `Error*` / 包装 `DataEnvelope<T>` 等跨域形状收口在 `web::openapi::schemas`，各 route 文件不得重复定义）。OpenAPI 版本 3.1.0，`info.version` 随 `CARGO_PKG_VERSION` 自动同步（三端同版少一处手工项）。重生成：`UPDATE_OPENAPI=1 cargo test`（生成测试重写文件；BTreeMap 键序 + 固定缩进保证重复生成零 diff）。前端经 `npm run typegen`（openapi-typescript）产出 `src/api/generated/api.d.ts`；切换到生成类型前，字段级契约的权威来源仍是手写 `frontend/src/api/types.ts`（边界见 `frontend/src/api/generated/README.md`）。

## 测试规范

- 验证强度按风险分级：对逻辑明确、影响面小且已有定向测试覆盖的修复，默认只运行相关单元测试与类型检查/构建，不额外执行细致的浏览器或全量 E2E；仅在并发、数据损坏、自更新、安全边界等高风险改动，或现有测试无法覆盖关键交互时升级验证范围。

```bash
# 全部测试
cargo test

# 指定模块
cargo test config::

# 带输出
cargo test -- --nocapture
```

- `tests/` 目录放集成测试（`assert_cmd` + `predicates`）
- `src/` 内 `#[cfg(test)] mod tests` 放单元测试
- 临时目录用 `tempfile`
- 异步测试用 `#[tokio::test]`，时间控制用 `tokio::time::pause()`
- **属性测试（proptest）**：统一 512 cases 口径（CI 亲和，随机失败必可 shrink 复现），六组——bridge IPC 行解析（`bridge/process.rs`）、去重/抢占决策矩阵组合空间（`login/preemption.rs`）、会话结果分类（`login/session.rs`、`login/mod.rs`）、迁移幂等（`config/migration.rs`）、`PATCH /api/config` 载荷归一（`web/routes/config.rs`）
- **Fuzz**：`fuzz/` 独立 crate 三 target——`fuzz_config_json`（SettingsData / ProfileData 任意 JSON 不 panic）、`fuzz_migrate`（迁移管线）、`fuzz_parse_ipc`（NDJSON 解析链全反序列化面）；CI `fuzz.yml` 每周冒烟
- **覆盖率门禁**：CI 按域断言 `src/{config,login,engine,updater}` 行覆盖率阈值（= 实测基线 - 4pp，调整流程见 ci.yml job 注释）；前端 vitest coverage thresholds（lines 38.7 / statements 36.5 / functions 29 / branches 28.6，基线 - 5pp，见 `frontend/vite.config.ts`）
- **E2E 双平台**：`e2e-login-chain`（mock 门户 → 真实二进制 → Worker Playwright + OCR → success_condition → 历史落盘）跑 windows + macOS；Rust 测试矩阵（`rust-tests-unix`）跑 ubuntu + macOS——两个 job 平台面不同，勿混写
- **真浏览器 pytest**：`python_worker/tests/test_auto_login_browser.py` 真 chromium 驱动持久上下文自动登录回放；chromium 可执行文件缺失时整文件 skip（环境守卫），本地全量跑前先 `uv run playwright install chromium`
- **供应链审计**：release 构建接 `cargo-auditable`；`audit.yml` 月度 `cargo audit`（失败即拦 + artifact）与 `npm audit`（runtime 严格 / dev 仅报告分级）

## Git 规范

### 日志与报告

- 每次代码、配置、接口或文档更改都必须在 `docs/changelog.md` 记录；该文件是面向开发和追溯的“更改日志”
- `docs/updatelog.md` 是面向用户的“更新日志”，只在形成可发布版本时从 changelog 汇总用户可感知的变化，不堆叠开发过程细节
- BugReporter、代码审计、缺陷复核、方案预览、Bug 扫描等过程报告仅在本地使用，不得提交
- 新报告优先写入已忽略的 `docs/reports/`；compose-next 会话产物写 `docs/compose/`（同样已忽略）
- `.gitignore` 已覆盖 `/docs/reports/`、`/docs/compose/`、`*-audit-*` / `*-review-*` / `*-recheck-*` / `*-report-*` / `*-bug-scan-*` / `*-coverage-*` / `*-proposal*` 等模式
- 历史过程报告（defect-recheck / updater-audit / updater-review / code-audit / monitor-flow-unify 等）已于 2026-09-12 删除；有效结论只保留在 `docs/known-issues.md` 与 `docs/plan-next.md`
- 若发现某报告仍被 `git ls-files` 命中：`git rm --cached <path>`，并确认对应 ignore 规则存在

### 文档分工

| 文档 | 职责 | 是否提交 |
|------|------|----------|
| `docs/changelog.md` | 开发/追溯用逐项更改日志 | 是 |
| `docs/updatelog.md` | 面向用户的版本摘要（发布时从 changelog 汇总） | 是 |
| `docs/known-issues.md` | 仍有效的未修复项 | 是 |
| `docs/plan-next.md` | 唯一活跃计划入口 | 是 |
| `docs/guides/` | 用户操作指南 | 是 |
| `docs/reports/` | Bug 扫描 / 审计等过程报告 | 否（ignore） |
| `docs/compose/` | compose-next 会话规格与交付记录 | 否（ignore） |

### 分支策略

| 分支 | 用途 |
|------|------|
| `master` | 主分支，稳定版本 |

功能分支：`git checkout -b feat/my-feature`（从 master 创建）

### Commit Message 格式

Conventional Commits，中文描述：

```
<type>: <中文描述>
```

| Type | 含义 |
|------|------|
| `feat` | 新功能 |
| `fix` | 缺陷修复 |
| `refactor` | 重构 |
| `docs` | 文档变更 |
| `style` | 代码格式调整 |
| `test` | 测试相关 |
| `chore` | 构建/工具链/依赖 |
| `perf` | 性能优化 |
| `ci` | CI 配置变更 |

规则：
- 一次 commit 只做一件事
- 句末不加句号
- BREAKING CHANGE 加 `!`：`feat!: 重构配置结构`
- 不得添加 Co-authored-by 或任何 AI 相关标记

## 常见陷阱

### 编译与嵌入

- `rust-embed` 需要 `frontend/dist/` 存在才能编译。开发时用 `cargo check --features no-embed` 跳过
- **`cargo test --features no-embed` 会把 `target/debug/campus-auth.exe` 覆盖成不内嵌前端的构建**（测试与开发二进制同一路径）。跑完测试再启动该路径，页面会变成「前端未嵌入」占位页——给用户看界面前先 `cargo build`（默认特性）重建
- debug 构建（未开 `debug-embed`）下 rust-embed **运行时读盘**：改前端只需 `npm run build`，不必重编 Rust。但二进制本身若被 no-embed 构建替换过，仍须 `cargo build` 重建；且实例在跑时 exe 被锁，跑测试/构建前先停实例
- Python Worker 的 **stdout 是 IPC 通道**，不能用于日志输出（用 stderr）

### 契约与生成物

- `openapi.json` 变更后必须 `cd frontend && npm run typegen` 重新生成并提交 `src/api/generated/api.d.ts`——`npm run typegen:check` 对生成物做逐字节比对，忘跑会让前端类型停留在旧契约上（生成是确定性的：同一输入恒产出同一文件）
- 改 `openapi.json` / 契约注解时先重跑 `UPDATE_OPENAPI=1 cargo test` 让生成与手写两源合并落盘，不要手编 openapi.json 中已注解域的条目（会被下次生成整体替换）

### Python Worker 依赖

- `ddddocr` 是按需能力，源码 `python_worker/pyproject.toml` 不得默认声明；用户安装/卸载时必须分别通过 `uv add "ddddocr>=1.6.1"` / `uv remove ddddocr` 改写部署副本的 `pyproject.toml` + `uv.lock`
- 禁止用 `uv pip install` / `pip install` 绕过项目声明与锁文件；基础环境用 `uv sync`，开发环境用 `uv sync --group dev`
- E2E 准备为 `uv sync --dev --frozen`、`uv add "ddddocr==1.6.1"`、`uv run playwright install chromium`，再预热 OCR 模型
- **模块化补丁纪律**：`playwright_worker.py` 是 Mixin 组装门面，测试 monkeypatch 一律打在**属主模块**上（如 `step_handlers.run_step_async`、`worker_paths._debug_screenshot_dir`、`browser_lifecycle._WORKER_KEEP_ALIVE`）——门面的再导出只保证导入面兼容，不保证可替换语义（`python_worker/README.md` 约定）

### 卸载与更新助手

- 卸载的删除清单与守卫**只在 `src/uninstall/`**（界面列清单、助手执行，同一份事实源）；新增/重命名用户数据目录时必须改 `utils::paths` 的常量（`DATA_DIR_NAMES` 由它拼出，`test_data_dir_names_match_paths` 钉住）
- **不要在 `target/` 下试卸载**：守卫会拦"源码仓库"（`.git` / `Cargo.toml`）与"cargo 构建输出"（路径含 `target` 且祖先有 `Cargo.toml`），但发布包解压到别处才代表真实场景；本地演练要单独 `--target-dir` 编一份 exe（`docs/reports/uninstall-e2e/rehearse.ps1`）
- `--uninstall` 是"等主进程退出后删安装目录"，Windows 上必须两段式（第一段把自己复制到 `%TEMP%` 再 spawn 第二段），且最后一份副本靠 `cmd` 兜底删除——那段引号规则不属于 `CommandLineToArgvW` 语义，改动它只能靠真起进程的测试（`test_spawn_delayed_delete_removes_file`）
- **「保留配置与任务」必须同时保留加密密钥目录**（`~/.campus_network_auth`）：保留的 `config/` 里方案密码是 `ENC:` 密文，密钥一删这些密码就再也解不开——`POST /api/uninstall` 的 `keep_user_data` 与 `purge` 必须传同一个值

### 登录渠道

判定「要不要 Python 环境 / 要不要占浏览器会话槽位 / 能不能取消 Bridge 任务」一律走 `LoginChannel::is_in_process()`，不要在别处重写 `== Http || == Script`；`login::session` 里对应的开关是 `uses_bridge`（三者只有浏览器渠道为真）。

- **脚本渠道复用 `TaskExecutor`，不要另写一套进程执行**：`login/script_login.rs` 经 `TaskExecutor::execute_script_with_env`（= 任务页「立即运行」那条路径 + 叠加 `CAMPUS_*` 环境变量）跑脚本。另起一套会让解释器回退、路径约束、按任务串行、超时与进程树回收在两处各自演化
- 脚本渠道的凭据只经环境变量下发（`CAMPUS_USERNAME` / `CAMPUS_PASSWORD` / `CAMPUS_ISP` / `CAMPUS_AUTH_URL`，见 `script_login::login_env`）：脚本任务**不做** `{{USERNAME}}` 模板替换（那是浏览器任务在 Worker 侧的变量解析）。四个名字改动必须同步 `docs/guides/custom-script-guide.md` 与前端 `loginChannel.ts` 的 `SCRIPT_LOGIN_ENV_VARS`（有测试钉住）
- **成败判定是退出码**：`0` 视为本次尝试成功，但 `worker_config` 必须是 `{}`——这样 `has_explicit_success_condition()` 恒为 false，登录后网络验证兜底才生效（"脚本说成功但没登上"不会被记成成功）。`2` 为 `ManualRequired`、`3` 为 `InvalidCredential`，两者终态停止；其他非 0 为 `AssertionFailed`（可重试、**不**回收 Worker）
- 脚本失败**不得**触发 Worker 回收：`should_force_recycle` 的判定点必须同时受 `uses_bridge` 保护，否则一次脚本失败会去杀另一条在跑的浏览器登录
- 三条保存路径（`POST` / `PUT /api/profiles/{id}`、`PATCH /api/config`）共用 `validate_login_task_binding`：直连与脚本渠道都**没有内置兜底任务**，未绑定或绑错类型必须在保存时拦下（放过去等于把配置错误伪装成运行错误）
- **持久会话语义**（全局 `global.persistent_browser_session`）：浏览器设置保存通用开关和录制，启用后所有浏览器登录方案使用同一个持久目录 `<base>/browser_profiles/.shared/`（门户「记住密码」等凭据跨进程留存），登录先走 `profile_auto_login` 回放（复用浏览器登录状态 + 可选的单击回放；命令级预算 300s）。**Worker 回放返回 `Success` ≠ 登录成功**：沉降窗口均为 best-effort，登录成败恒由 Rust 侧登录后网络验证兜底判定（`has_explicit_success_condition` 对持久模式恒 false）——排障以登录历史的网络验证结论为准，勿以 Worker 消息定性（known-issues #31）。删除方案后保留全局录制和共用目录。更新开关与保存单次登录点击分别走全局设置事务
- **直连渠道旧管线脱糖后的行为变化**（known-issues #30，成文取舍）：带 `steps` 流程任务的 logout 下线动作从「静默跳过」改为「第一步前执行」；旧任务形态（无 `steps` 的加密脚本 / 前置请求 / 单请求）并入流程口径——单步 `min(20s, 总预算剩余)` 超时、120s 总预算、变量预算（单变量 8KiB / 累计 128KiB）、判定文案统一为流程形态。老配置无需迁移、执行结果等价，但超时 / 文案 / 预算边界行为与旧版存在可感知差异，登录文案与排障按流程形态解读

### Web 服务安全防线

- 回环绑定时 `src/web/host.rs` 强制校验 Host 头是 CORS 之外的独立防线（防 DNS rebinding——恶意域名解析到 127.0.0.1 后与本地服务「同源」，CORS 与浏览器 PNA 均失效）：只接受 `127.0.0.1` / `localhost` / `[::1]`（精确等值、端口忽略），策略按 `PreparedAxumListener` 携带的实际绑定地址推导（绑定非回环 = Docker/LAN 显式暴露，跳过校验）。新增监听入口时必须沿用该推导，不要绕过校验层；Host 缺失放行（HTTP/1.0 与 oneshot 测试基建无 Host，rebinding 路径必然携带域名）
- **鉴权为回环本地信任 + bootstrap 握手**（`src/web/auth.rs`）：回环监听下 `GET /api/auth/local-token` 直接下发 token，前端在无 fragment/缓存时自动取用（打开即用）——**这是 2026-11-13 的明确取舍**：同机其他用户/进程可借此拿到 token 调 `/api/scripts/run`，单人机与单一共享账号场景下接受该风险；非回环绑定默认 404，但 `--allow-unauthenticated-bind` 显式豁免时同样开放（默认 Docker compose 即此形态：容器内绑 0.0.0.0、宿主只发布 127.0.0.1，服务端无法区分宿主与局域网流量，信任边界由部署方声明；发布到 LAN 必须去掉豁免并配管理密码）。托盘/launcher 打开界面仍带 `#auth=<bootstrap>` fragment（fragment 不发往服务器、不进服务器日志，换取成功即剥除）；bootstrap 秘钥落盘 `config/.auth_bootstrap`（创建即 0600），与 token 同代成对轮换。token 按访问来源分存：回环 localStorage（跨标签/重启复用）+ sessionStorage，远程仅 sessionStorage，读取顺序 localStorage → sessionStorage，401 两处全清；`--no-browser`（或打开浏览器失败）且无托盘的本地监听在启动时把带 fragment 的完整入口打到终端 stderr（不进日志文件/诊断包——后端日志按设计只记基础 URL）
- **非回环绑定 fail-closed 凭据门禁**（`src/app.rs` 的 `check_bind_credential_gate`，T0a-2）：远程用户拿不到 fragment，只能凭管理密码换取 token——绑定非回环 && 无生效管理密码 && 未显式豁免 → **拒绝启动**。管理密码生效优先级：CLI `--management-password` / 环境变量 `CAMPUS_AUTH_MANAGEMENT_PASSWORD` > 配置 `management_password`（exchange 每次实时读取，UI 改密码无需重启）；`--allow-unauthenticated-bind` 为显式豁免（强烈不推荐）
- 前端 Vite dev 代理（`vite.config.ts` 的 `/api`、`/ws`）必须保留 `changeOrigin: true`——代理默认透传原始 Host（localhost:5173）会被回环校验拒绝；改动前端代理时勿删

### 配置系统

- ConfigService 的 `ArcSwap<RuntimeConfig>` 是唯一的配置权威源，不要在其他服务缓存配置快照
- 读取配置：`config_service.runtime().load()`，不要自行持有 `Arc<RuntimeConfig>`
- 推送通知设置在 `global.notification`（`NotificationSettings`，serde default 免迁移、不 bump config_version）：五类通道 Webhook / Bark / Server酱 / Telegram / 系统通知 os，订阅 EventBus 后按事件类型集合与免打扰时段过滤投递
- `app.management_password` 为管理密码配置值（空串 = 未配置）：bootstrap/exchange 鉴权与非回环绑定门禁共同消费，生效优先级见「Web 服务安全防线」

### 系统托盘

- `tray-icon` 只接受 raw RGBA 像素，需要用 `image` crate 解码 PNG 后传入
- 托盘事件循环需在独立线程运行（tray-icon 要求）

### 版本号

主程序版本号在 `Cargo.toml` 的 `version` 字段。升级时同步修改（三端同版，见文件头）：
1. `Cargo.toml` — `version = "x.x.x"`
2. `frontend/package.json` — `version`
3. `openapi.json` — `info.version`
4. `docs/updatelog.md` — 新增或完成面向用户的版本条目
5. `docs/changelog.md` — 记录本次版本与文件同步变更

`python_worker/pyproject.toml` 与 Worker 健康回包的版本固定为 `1.0.0`，不跟随主程序版本变更。

### 更新通道

`config.global.updater.channel`（`UpdateChannel::Stable/Prerelease/All`）。`Stable` 仅正式版（等价 releases/latest 单包），`Prerelease` 仅预发布（枚举为空时回退正式版清单），`All` 取最高（枚举为空时报 `NoMatchingRelease`，**不**回退单包——默认 GitHub 源下 releases 列表为空即 releases/latest 同样不可用）。检查记录无论成败均落盘 `update/last_check.json`，前端经 `GET /api/update-state` 展示。
