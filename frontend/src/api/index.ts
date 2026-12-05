/**
 * API 端点函数集合。
 * 所有调用统一走此处，禁止在业务代码中直接 fetch。
 * 每个端点返回 client.ts 解包 .data 后的纯业务负载（成功时）。
 * 路径与后端 openapi.json 保持一致。
 */

import { ensureAuthToken, http } from "./client";
import type { RequestOptions } from "./client";
import type {
  AiCaptureResult,
  AiLlmConfig,
  AiStreamEvent,
  AutostartStatus,
  AutostartToggleResult,
  BackgroundUploadResult,
  BinaryInfo,
  BrowserListResponse,
  ConfigResponse,
  ConfigSessionStartResult,
  ConfigSessionStopResult,
  DebugSession,
  DiagnosticReport,
  EnvironmentStatus,
  HealthInfo,
  HttpLoginTestResult,
  HttpTaskTestPayload,
  InitStatus,
  LoginChannel,
  LoginResultResponse,
  LoginHistoryItem,
  LogEntry,
  MirrorChoice,
  MirrorProbeResponse,
  MutationResult,
  NetworkDetectResult,
  NetworkTestResult,
  OcrStatus,
  RedirectTestResult,
  Profile,
  ProfileDetailResponse,
  PersistentBrowserSessionStatus,
  ProfileImportResult,
  ProfileListResponse,
  ProfileSharePayload,
  ProfileUpdatePayload,
  RepoTask,
  SaveConfigPayload,
  ScheduledTask,
  ScheduledTaskHistoryItem,
  ScheduledTaskPayload,
  Script,
  StatusSnapshot,
  SystemInfo,
  TaskDetail,
  TaskExecuteResult,
  TaskItem,
  UninstallDetectResult,
  UninstallPurgeResponse,
  UninstallResponse,
  UpdateInfo,
  UpdatePin,
  UpdateState,
} from "./types";

/** 路径段编码：所有 id/filename 插值前必经此函数 */
const pathSegment = (s: string) => encodeURIComponent(s);

/** 带 60s 超时的 bundle 下载：导出走裸 fetch（返回 Blob，不经 http 封装），
 *  后端打 zip 卡住时需超时兜底报错而非永久挂起（F8）。 */
async function fetchBundleWithTimeout(url: string, init: RequestInit): Promise<Blob> {
  const controller = new AbortController();
  const timer = setTimeout(() => controller.abort(), 60000);
  try {
    const res = await fetch(url, { ...init, signal: controller.signal });
    if (!res.ok) {
      const text = await res.text().catch(() => "");
      let msg = `导出失败 (${res.status})`;
      try {
        const j = JSON.parse(text) as { error?: { message?: string } };
        if (j?.error?.message) msg = j.error.message;
      } catch {
        if (text) msg = text.slice(0, 200);
      }
      throw new Error(msg);
    }
    return await res.blob();
  } catch (e) {
    if (e instanceof Error && e.name === "AbortError") {
      throw new Error("导出超时（60s），请稍后重试");
    }
    throw e;
  } finally {
    clearTimeout(timer);
  }
}

export { ApiError, extractApiError } from "./client";

/**
 * PATCH /api/config/{section} 的合法段名（T5-3）。
 *
 * 与后端 `CONFIG_PATCH_SECTIONS` 对齐的全局设置子集——前端保存载荷只含全局
 * 段（凭证域段归方案页 /api/profiles 编辑），故此处不导出后端也接受的其他段。
 * 类型暂放本文件：types.ts 强类型化批次收敛时随 SaveConfigPayload 一并迁入。
 */
export type ConfigSectionKey =
  | "browser"
  | "worker"
  | "monitor"
  | "pause"
  | "logging"
  | "retry"
  | "app_settings"
  | "updater"
  | "notification";

/** 配置相关 */
export const configApi = {
  fetch: () => http.get<ConfigResponse>("/api/config"),
  // B4：原 PUT /api/config 全量保存方法已删除（全库零调用，且扁平整体替换
  // 的载荷形状容易在后端演变为清空配置的地雷）；保存统一走 patch 增量语义
  patch: (payload: SaveConfigPayload, opts?: RequestOptions) => http.patch<MutationResult>("/api/config", payload, opts),
  /**
   * 单 section 局部更新（PATCH /api/config/{section}，T5-3）。
   *
   * 请求体即该段的局部对象，后端包装回单键全量 PATCH 走同一条合并链——
   * 原子性 / 校验语义与全量 PATCH 完全一致；响应为与 GET 同形的完整扁平
   * 快照。useConfig.saveConfig 按 dirty 所属段分组调用本方法，仅在后端
   * 未挂载（404）时防御性回退全量 patch。
   */
  patchSection: <S extends ConfigSectionKey>(
    section: S,
    body: SaveConfigPayload[S],
    opts?: RequestOptions,
  ) => http.patch<MutationResult>(`/api/config/${pathSegment(section)}`, body, opts),
  fetchLogLevels: () => http.get<{ level: string }>("/api/config/log-levels"),
  setLogLevel: (level: string) => http.put<MutationResult>("/api/config/log-level", { level }),
  fetchStealthScript: () => http.get<{ script: string }>("/api/config/default-stealth-script"),
  reload: () => http.post<MutationResult>("/api/config/reload"),
  /**
   * 直改活跃方案的「渠道 → 任务」绑定（PATCH /api/config 的方案域顶层字段）。
   *
   * 全局设置保存（saveConfig）刻意不含方案字段，登录渠道的即时切换只有这条路径。
   * 后端按**合并后**的状态校验 `validate_login_task_binding`：切到直连渠道必须与
   * 已存在的 `active_http_task` 在同一次提交里，否则 400（保存被拦）。
   */
  patchProfileBinding: (payload: {
    login_channel?: LoginChannel;
    active_task?: string;
    active_http_task?: string;
    active_script_task?: string;
  }) => http.patch<MutationResult>("/api/config", payload),
};

/** 监控与登录操作 */
export const monitorApi = {
  fetchStatus: () => http.get<StatusSnapshot>("/api/monitor/status"),
  start: () => http.post<MutationResult>("/api/monitor/start"),
  stop: () => http.post<MutationResult>("/api/monitor/stop"),
  /** 重定向检测：用可见浏览器验证能否进入校园网认证页，不回填最终地址。 */
  interfaces: () => http.get<import("./types").EgressAdapter[]>("/api/network/interfaces"),
  testRedirect: (triggerUrl: string, network?: import("./types").NetworkSettings) =>
    http.post<RedirectTestResult>(
      "/api/monitor/test-redirect",
      { trigger_url: triggerUrl, ...(network ? { network } : {}) },
      { timeout: 60000 },
    ),
};

/** 一次性操作 */
export const actionsApi = {
  login: (timeoutMs: number) =>
    http.post<LoginResultResponse>("/api/login", null, { timeout: timeoutMs }),
  cancelLogin: () => http.post<MutationResult>("/api/login/cancel"),
  testNetwork: () => http.post<NetworkTestResult>("/api/monitor/test", null, { timeout: 30000 }),
};

/**
 * 推送通知：测试发送（POST /api/notification/test）。
 *
 * body 传通道草稿配置（channels，优先）或已保存通道 id（channel_id）；
 * 后端用测试消息实际发送一次，逐通道返回回执。整体超时 60s：后端单通道
 * 测试超时截断到 15s 且最多 3 个通道（45s），留余量兜底。
 */
export const notificationApi = {
  test: (payload: { channels?: import("./types").NotificationChannelConfig[]; channel_id?: string }) =>
    http.post<import("./types").NotificationTestResult>("/api/notification/test", payload, { timeout: 60000 }),
};

/** 一键网络诊断：后端五项并发探测，整体受 15s 总限时约束，放宽到 30s 兜底 */
export const diagnosticsApi = {
  run: () =>
    http.post<DiagnosticReport>("/api/diagnostics/run", null, { timeout: 30000 }),
  /** 导出诊断包（zip 附件）：manifest + 脱敏配置快照 + 事件流 + 日志 + 环境观测 */
  async exportBundle(): Promise<Blob> {
    const token = await ensureAuthToken();
    return fetchBundleWithTimeout("/api/diagnostics/bundle", {
      headers: token ? { "X-Auth-Token": token } : undefined,
    });
  },
};

/** 系统 */
export const systemApi = {
  health: () => http.get<HealthInfo>("/api/health"),
  /** 系统信息：版本、数据目录（base_path）、端口等 */
  info: () => http.get<SystemInfo>("/api/system/info"),
  initStatus: () => http.get<InitStatus>("/api/init-status"),
  checkUpdate: () => http.get<UpdateInfo>("/api/check-update"),
  // 上次检查状态（设置页"上次检查时间"数据源，只读不触发网络检查）
  updateState: () => http.get<UpdateState>("/api/update-state"),
  agree: () => http.post<MutationResult>("/api/agree"),
  shutdown: () => http.post<MutationResult>("/api/system/shutdown"),
  restart: () => http.post<MutationResult>("/api/system/restart"),
  // 后端在该请求内同步完成整个更新包下载，可能远超默认 30s 超时，放宽到 10 分钟
  update: (pin?: UpdatePin) =>
    http.post<MutationResult & { message?: string; version?: string }>(
      "/api/system/update",
      pin ?? null,
      { timeout: 600000 },
    ),
  /**
   * 用手动选择的本地安装包更新（multipart 上传）。
   *
   * 上传几百 MB 的包可能远超默认 30s 超时，故放宽到 5 分钟（本地回环上传，
   * 慢的是读盘与解压，不是网络）。
   */
  updateWithPackage: (file: File) => {
    const form = new FormData();
    form.append("file", file);
    return http.post<MutationResult & { message?: string; version?: string }>(
      "/api/system/update-package",
      form,
      { timeout: 300000 },
    );
  },
  fetchLogs: (limit: number) => http.get<LogEntry[]>(`/api/logs?limit=${limit}`),
  /** 导出日志压缩包：后端打 zip（运行日志 + 登录历史 + 脱敏 meta），返回 Blob */
  async exportLogs(): Promise<Blob> {
    const token = await ensureAuthToken();
    return fetchBundleWithTimeout("/api/logs/export", {
      headers: token ? { "X-Auth-Token": token } : undefined,
    });
  },
};

/** 环境初始化（uv sync + Chromium，POST /api/environment/bootstrap） */
export const environmentApi = {
  // 响应即环境状态全量回包：与 types.ts 的 EnvironmentStatus 12 字段逐字段
  // 对质（后端无 message 附加字段），直接复用不再内联复刻
  bootstrap: (opts?: RequestOptions) =>
    http.post<EnvironmentStatus>(
      "/api/environment/bootstrap",
      null,
      { timeout: 650000, ...opts },
    ),
  fetchStatus: async (): Promise<EnvironmentStatus | null> => {
    // InitStatus 自带可选 environment 字段（types.ts），双重断言已失效
    const data = await http.get<InitStatus>("/api/init-status");
    return data.environment ?? null;
  },
  /** 并发测速 GitHub 直连与各镜像（初始化弹窗镜像选择行，≤5s 实测窗口） */
  probeMirrors: () =>
    http.post<MirrorProbeResponse>("/api/environment/mirror-probe", null, { timeout: 15000 }),
  /** 保存下载源选择偏好（auto/direct/mirror），后续 uv 与 Python 下载按此执行 */
  setMirrorPreference: (choice: MirrorChoice) =>
    http.put<{ selected: MirrorChoice }>("/api/environment/mirror-preference", choice),
};

/** 配置方案 */
export const profilesApi = {
  list: () => http.get<ProfileListResponse>("/api/profiles"),
  get: (id: string, signal?: AbortSignal) =>
    http.get<ProfileDetailResponse>(`/api/profiles/${pathSegment(id)}`, { signal }),
  // 新建方案：POST /api/profiles/{id}，body 必含 id/name/username/password；
  // 可选设置字段（auth_url/trigger_url/isp/gateway_ip/wifi_ssid/active_task/
  // active_http_task/login_channel）与 PUT 同语义
  create: (
    id: string,
    payload: {
      id: string;
      name: string;
      username: string;
      password: string;
      auth_url?: string;
      trigger_url?: string;
      isp?: string;
      gateway_ip?: string;
      wifi_ssid?: string;
      active_task?: string;
      login_channel?: Profile["login_channel"];
      /** 直连渠道绑定的HTTP 登录任务 ID（空 = 未绑定；直连没有内置兜底任务） */
      active_http_task?: string;
      /** 脚本渠道绑定的脚本任务 ID（空 = 未绑定；脚本渠道同样没有内置兜底任务） */
      active_script_task?: string;
    },
  ) => http.post<MutationResult>(`/api/profiles/${pathSegment(id)}`, payload),
  save: (id: string, payload: ProfileUpdatePayload) =>
    http.put<MutationResult>(`/api/profiles/${pathSegment(id)}`, payload),
  /** 导出方案为可分享 JSON（后端已剔除账号与密码） */
  export: (id: string) => http.get<ProfileSharePayload>(`/api/profiles/${pathSegment(id)}/export`),
  /** 导入分享的方案；ID 冲突时后端自动改名，返回值给出实际 ID */
  import: (payload: ProfileSharePayload) =>
    http.post<ProfileImportResult>("/api/profiles/import", payload),
  delete: (id: string) => http.delete<MutationResult>(`/api/profiles/${pathSegment(id)}`),
  setActive: (id: string) => http.post<MutationResult>("/api/profiles/switch", { profile_id: id }),
  detect: (requestWifiAccess = false, signal?: AbortSignal) => http.post<NetworkDetectResult>(
    requestWifiAccess ? "/api/profiles/detect?request_wifi_access=true" : "/api/profiles/detect",
    undefined, { signal },
  ),
  toggleAutoSwitch: (enabled: boolean) =>
    http.post<MutationResult & { active_profile?: string }>("/api/profiles/auto-switch", { enabled }),
};

/** 全局持久浏览器会话设置。 */
export const browserSessionApi = {
  get: () => http.get<PersistentBrowserSessionStatus>("/api/browser/persistent-session"),
  setEnabled: (enabled: boolean) =>
    http.put<PersistentBrowserSessionStatus>("/api/browser/persistent-session", { enabled }),
};

/**
 * 启动或结算全局共用的浏览器配置会话。
 * 方案 ID 用于选取认证门户，并在结算时校验会话归属和归一凭据。
 * `record=false` 为自由浏览，`apply=false` 只取回动作以生成任务。
 */
export const configSessionApi = {
  start: (profileId: string, options?: { record?: boolean; clickOnly?: boolean }) =>
    http.post<ConfigSessionStartResult>(
      `/api/profiles/${pathSegment(profileId)}/config-session/start${
        options?.record === false ? "?record=false" : options?.clickOnly ? "?click_only=true" : ""
      }`,
      null,
      { timeout: 60000 },
    ),
  /** query 组装：discard（放弃）与 apply=false（任务录制，仅取动作不写方案）可并存；
   *  两者缺省时保存一个全局登录点击 */
  stop: (profileId: string, options?: { discard?: boolean; apply?: boolean; sessionId?: string }) => {
    const qs = new URLSearchParams();
    if (options?.discard) qs.set("discard", "true");
    if (options?.apply === false) qs.set("apply", "false");
    if (options?.sessionId) qs.set("session_id", options.sessionId);
    const suffix = qs.size ? `?${qs.toString()}` : "";
    return http.post<ConfigSessionStopResult>(
      `/api/profiles/${pathSegment(profileId)}/config-session/stop${suffix}`,
    );
  },
};

/** 开机自启动 */
export const autostartApi = {
  fetchStatus: () => http.get<AutostartStatus>("/api/autostart/status"),
  // toggle 走具名 AutostartToggleResult 而非通用 MutationResult：后端 enable/disable
  // 的负载固定为 { message, warning? }（Windows 端缓存落盘失败时 warning 非 null），
  // 收紧类型后调用方可直接消费具名字段
  toggle: (enable: boolean) => http.post<AutostartToggleResult>(`/api/autostart/${enable ? "enable" : "disable"}`),
};

/** 卸载 */
export const uninstallApi = {
  detect: () => http.get<UninstallDetectResult>("/api/uninstall/detect"),
  // 第一步：清理 base_path 之外的系统残留（自启动 / 用户数据目录 / 浏览器缓存）。
  // 删除 ms-playwright 浏览器缓存可能耗时较长（数百 MB），放宽客户端超时。
  //
  // `keepUserData` 必须与 `purge` 同值：勾了「保留配置与任务」时这一步要**保留加密密钥
  // 目录**，否则被保留下来的 `config/` 里那些 `ENC:` 方案密码再也解不开（下次启动会用
  // 新密钥去解旧密文）。两处传同一个变量，不要各写各的默认值。
  uninstall: (keepUserData: boolean) =>
    http.post<UninstallResponse>(
      "/api/uninstall",
      { keep_user_data: keepUserData },
      { timeout: 300000 },
    ),
  // 第二步：删程序本身并退出——由更新助手在主进程退出后完成，故**不设长超时**：
  // 请求本身只是"校验 + spawn 助手 + 发关闭信号"，秒级返回
  purge: (keepUserData: boolean) =>
    http.post<UninstallPurgeResponse>("/api/uninstall/purge", {
      keep_user_data: keepUserData,
    }),
};

/** OCR */
export const ocrApi = {
  fetchStatus: () => http.get<OcrStatus>("/api/ocr/status"),
  install: () => http.post<MutationResult>("/api/ocr/install"),
  uninstall: () => http.post<MutationResult>("/api/ocr/uninstall"),
  // 识别 base64 图片中的文本，返回 { text }
  // 首次构造 ddddocr 需加载 onnx 模型（可达 OCR_TIMEOUT_SECS=90s），
  // 给客户端一个略大于后端的超时，确保等待过长时前端能报错而非无限转圈
  recognize: (payload: { image_base64: string; old?: boolean }) =>
    http.post<{ text: string }>("/api/ocr/recognize", payload, { timeout: 120000 }),
};

/** AI 任务生成（LLM 配置 + 登录页捕获 + 生成任务 JSON） */
export const aiApi = {
  fetchLlmConfig: () => http.get<AiLlmConfig>("/api/ai/llm-config"),
  // api_key 缺省=保持不变；空串=清除；非空=更新
  saveLlmConfig: (payload: {
    provider: string;
    base_url: string;
    model: string;
    api_key?: string;
    max_tokens?: number | null;
  }) =>
    http.put<AiLlmConfig>("/api/ai/llm-config", payload),
  testLlmConfig: () =>
    http.post<{ connected: boolean; latency_ms: number; request_url: string; note?: string }>(
      "/api/ai/llm-config/test",
    ),
  /**
   * 拉取服务商 `/models` 列表（模型下拉框用）。
   *
   * `api_key` 缺省时后端回退到该服务商已保存的 Key，因此可以「选服务商 → 拉列表 →
   * 选模型 → 保存」，不必先存一次配置。服务端 20s 超时，客户端放宽到 40s。
   */
  fetchModels: (payload: { provider: string; base_url: string; api_key?: string }) =>
    http.post<{ count: number; models: string[] }>("/api/ai/models", payload, { timeout: 40000 }),
  // 捕获含导航 + networkidle 等待 + CDP 资源快照，放宽客户端超时
  capture: (url: string) =>
    http.post<AiCaptureResult>("/api/ai/capture", { url }, { timeout: 90000 }),
  // 截图经 <img> 直接引用（GET 免鉴权），不走 http 封装
  captureScreenshotUrl: () => `/api/ai/capture/screenshot?t=${Date.now()}`,
  /** 查询最近一次捕获产物是否可用（页面刷新后恢复状态用） */
  captureStatus: () =>
    http.get<{
      available: boolean;
      request_url?: string;
      final_url?: string;
      title?: string;
      structure_summary?: import("./types").AiStructureSummary;
    }>("/api/ai/capture/status"),
  /**
   * 保存页面文件（后端打 zip，返回 Blob）：MHTML 完整布局（仅 Chromium 渠道）+
   * 原始 HTML + 离线副本 page.offline.html（资源引用已改到 resources/）+ CSS/JS
   * 资源 + 截图 + meta.json
   */
  async captureBundle(): Promise<Blob> {
    const token = await ensureAuthToken();
    return fetchBundleWithTimeout("/api/ai/capture/bundle", {
      method: "GET",
      headers: token ? { "X-Auth-Token": token } : undefined,
    });
  },
  /** 流式生成（SSE）：增量推送；前端空闲计时收到内容会重置，后端总时长硬上限 10 分钟。 */
  async generateStream(
    payload: { extra_prompt?: string },
    opts: {
      /** 每帧回调：帧形态由后端 `ai::generate::StreamEvent` 序列化钉死，见 AiStreamEvent */
      onEvent: (ev: AiStreamEvent) => void;
      signal?: AbortSignal;
      /** 空闲超时 ms，默认 600_000（10 分钟），有内容即重置，仅无内容连续达阈值才超时 */
      idleTimeoutMs?: number;
    },
  ): Promise<void> {
    const idleMs = opts.idleTimeoutMs ?? 600_000;
    const token = await ensureAuthToken();
    const controller = new AbortController();
    const onCallerAbort = () => controller.abort((opts.signal as unknown as { reason?: unknown })?.reason);
    if (opts.signal) {
      if (opts.signal.aborted) onCallerAbort();
      else opts.signal.addEventListener("abort", onCallerAbort, { once: true });
    }
    let idleTimer: ReturnType<typeof setTimeout> | null = null;
    const resetIdle = () => {
      if (idleTimer) clearTimeout(idleTimer);
      idleTimer = setTimeout(() => controller.abort(new DOMException("空闲超时（连续无内容达阈值）", "AbortError")), idleMs);
    };
    const clearIdle = () => { if (idleTimer) clearTimeout(idleTimer); idleTimer = null; };
    resetIdle();
    try {
      const res = await fetch("/api/ai/generate/stream", {
        method: "POST",
        headers: {
          "Content-Type": "application/json",
          ...(token ? { "X-Auth-Token": token } : {}),
        },
        body: JSON.stringify(payload ?? {}),
        signal: controller.signal,
      });
      if (!res.ok) {
        const text = await res.text().catch(() => "");
        let msg = `生成失败 (${res.status})`;
        try { const j = JSON.parse(text) as { error?: { message?: string } }; if (j?.error?.message) msg = j.error.message; } catch { if (text) msg = text.slice(0, 400); }
        throw new Error(msg);
      }
      if (!res.body) throw new Error("浏览器不支持流式响应（ReadableStream 缺失）");
      const reader = res.body.getReader();
      const decoder = new TextDecoder();
      let buf = "";
      let terminalReceived = false;
      const deliver = (ev: AiStreamEvent) => {
        if (ev.type === "done" || ev.type === "error") terminalReceived = true;
        opts.onEvent(ev);
      };
      while (true) {
        const { done, value } = await reader.read();
        if (done) break;
        buf += decoder.decode(value, { stream: true });
        // 按 SSE 帧分割（\n\n）
        let idx: number;
        while ((idx = buf.indexOf("\n\n")) !== -1) {
          const frame = buf.slice(0, idx);
          buf = buf.slice(idx + 2);
          const lines = frame.split("\n");
          for (const raw of lines) {
            const line = raw.trim();
            if (!line || line.startsWith(":")) continue;
            if (!line.startsWith("data:")) continue;
            const data = line.slice(5).trim();
            if (!data) continue;
            try {
              // wire 帧信任边界：帧形态由后端 `ai::generate::StreamEvent` 序列化钉死，
              // 解析处一次性收窄到 AiStreamEvent 判别联合，消费侧免逐字段断言
              const ev = JSON.parse(data) as AiStreamEvent;
              // 仅真实数据帧续命空闲计时：后端 ": keepalive" 注释帧只证明连接存活，
              // 不代表有内容——否则任何 ≥ keepalive 间隔的空闲阈值都永远打不到
              resetIdle();
              deliver(ev);
            } catch { /* ignore non-json keepalive */ }
          }
        }
      }
      // 处理尾部残留
      const tail = buf.trim();
      if (tail.startsWith("data:")) {
        try { deliver(JSON.parse(tail.slice(5).trim()) as AiStreamEvent); } catch { /* 尾部残包非完整 JSON，可忽略 */ }
      }
      if (!terminalReceived) throw new Error("生成连接意外结束，未收到完成状态，请重试");
    } catch (e) {
      if (e instanceof DOMException && e.name === "AbortError") {
        const reason = (e as DOMException).message || "";
        if (reason.includes("空闲超时")) throw new Error(`空闲超时（>${Math.round(idleMs/1000)}s 无输出），请检查网络或稍后重试`);
        // 调用方主动取消：静默向上抛 AbortError 语义
        throw e;
      }
      throw e;
    } finally {
      clearIdle();
      opts.signal?.removeEventListener("abort", onCallerAbort);
    }
  },
};

/** 登录历史 */
export const historyApi = {
  fetch: (limit: number) => http.get<LoginHistoryItem[]>(`/api/history?limit=${limit}`),
  clear: () => http.delete<MutationResult>("/api/history"),
};

/** 浏览器 */
export const browsersApi = {
  fetch: () => http.get<BrowserListResponse>("/api/browsers"),
  installPlaywright: (browser = "chromium", opts?: { signal?: AbortSignal; timeout?: number }) =>
    http.post<MutationResult & { browser?: string }>(
      `/api/install/playwright?browser=${encodeURIComponent(browser)}`,
      null,
      opts,
    ),
};

/** Worker（浏览器进程） */
export const workerApi = {
  stop: () => http.post<MutationResult>("/api/worker/stop"),
};

/** 调试 */
export const debugApi = {
  start: (taskId: string) => http.post<DebugSession>("/api/debug/start", { task_id: taskId }),
  next: () => http.post<DebugSession>("/api/debug/step"),
  runAll: () => http.post<DebugSession>("/api/debug/run-all"),
  stop: () => http.post<MutationResult>("/api/debug/stop"),
  status: () =>
    http.get<{ active: boolean; screenshot_url?: string; session?: DebugSession }>(
      "/api/debug/status",
    ),
  /** 导出问题报告：日志+活动任务+页面 MHTML/截图（后端打 zip，返回 Blob） */
  async feedbackBundle(): Promise<Blob> {
    const token = await ensureAuthToken();
    return fetchBundleWithTimeout("/api/debug/feedback-bundle", {
      method: "POST",
      headers: token ? { "X-Auth-Token": token } : undefined,
    });
  },
};

/** 远程仓库 */
export const repoApi = {
  fetchIndex: (url: string) => http.get<RepoTask[]>(`/api/repo/fetch?url=${encodeURIComponent(url)}`),
  fetchTask: (url: string) => http.get<Record<string, unknown>>(`/api/repo/task?url=${encodeURIComponent(url)}`),
  // 仓库任务截图经 <img> 直接引用（GET 免鉴权），不走 http 封装；
  // 后端代理复用更新器代理配置并限死任务站 raw 域（防开放 SSRF 出口）
  screenshotUrl: (rawUrl: string) => `/api/repo/image?url=${encodeURIComponent(rawUrl)}`,
};

/** 纯模式 */
export const pureModeApi = {
  fetch: () => http.get<{ enabled: boolean }>("/api/pure-mode"),
  toggle: () => http.post<{ enabled: boolean; message?: string }>("/api/pure-mode"),
};

/** 外观/背景 */
export const backgroundApi = {
  upload: (file: File) => {
    const form = new FormData();
    form.append("file", file);
    return http.post<BackgroundUploadResult>("/api/background/upload", form);
  },
  fetchUrl: (url: string) =>
    http.post<BackgroundUploadResult>("/api/background/fetch-url", { url }),
  remove: (filename: string) => http.delete<MutationResult>(`/api/background/${pathSegment(filename)}`),
};

/** 脚本 */
export const scriptsApi = {
  get: (id: string, signal?: AbortSignal) => http.get<Script>(`/api/scripts/${pathSegment(id)}`, { signal }),
  binaries: () => http.get<BinaryInfo[]>("/api/scripts/binaries"),
  save: (id: string, payload: { name: string; description: string; content: string; binary_path: string }) =>
    http.put<MutationResult>(`/api/scripts/${pathSegment(id)}`, payload),
  delete: (id: string) => http.delete<MutationResult>(`/api/scripts/${pathSegment(id)}`),
  // 与浏览器任务同构：成败在业务字段里（HTTP 200 也可能是失败），故不能用 MutationResult
  run: (id: string) => http.post<TaskExecuteResult>("/api/scripts/run", { task_id: id }),
};

/** 任务（浏览器任务 / 脚本） */
export const tasksApi = {
  list: () => http.get<TaskItem[]>("/api/tasks"),
  get: (id: string, signal?: AbortSignal) => http.get<TaskDetail>(`/api/tasks/${pathSegment(id)}`, { signal }),
  save: (id: string, payload: Record<string, unknown>) => http.put<MutationResult>(`/api/tasks/${pathSegment(id)}`, payload),
  delete: (id: string) => http.delete<MutationResult>(`/api/tasks/${pathSegment(id)}`),
  // 执行结果以业务字段 success 表达（失败同样是 HTTP 200），故不能只按 HTTP 成败判断
  execute: (id: string) => http.post<TaskExecuteResult>(`/api/tasks/${pathSegment(id)}/execute`),
  // 顺序载荷三组必须**全量**互传：后端整体替换 `.order.json`，漏传一组等于清空那组顺序
  // （`all` 是浏览器任务的历史字段名，后端保留同名以免"旧后端 + 新前端"时缺字段 400）
  order: (order: { all: string[]; scripts: string[]; http: string[] }) =>
    http.post<MutationResult>("/api/tasks/order", order),
  // 后端逐条导入互不中止：imported 计数 + failed 明细（{ id, reason }）一并回传
  import: (payload: unknown) =>
    http.post<MutationResult & { imported?: number; failed?: { id?: string; reason?: string }[] }>(
      "/api/tasks/import",
      payload,
    ),
  export: (id: string) => http.get<Record<string, unknown>>(`/api/tasks/export/${pathSegment(id)}`),
};

/**
 * HTTP 登录任务（`type: "http"`）。
 *
 * 列表 / 详情 / 保存 / 删除 / 排序 / 导入导出都复用 `tasksApi`（后端一套 CRUD 认
 * `type` 分派），只有测试请求走独立端点：它接受**未保存的草稿**或已保存任务 id，
 * 与方案无关（方案编辑器另传 profile_id 取得凭据回退）。
 */
export const httpTasksApi = {
  test: (payload: HttpTaskTestPayload) =>
    http.post<HttpLoginTestResult>("/api/http-tasks/test", payload, { timeout: 30000 }),
};

/** 定时任务 */
export const scheduledTasksApi = {
  list: () => http.get<ScheduledTask[]>("/api/scheduler/jobs"),
  order: (order: string[]) => http.put<string>("/api/scheduler/order", { order }),
  create: (payload: ScheduledTaskPayload) => http.post<MutationResult>("/api/scheduler/jobs", payload),
  update: (id: string, payload: ScheduledTaskPayload) =>
    http.put<MutationResult>(`/api/scheduler/jobs/${pathSegment(id)}`, payload),
  delete: (id: string) => http.delete<MutationResult>(`/api/scheduler/jobs/${pathSegment(id)}`),
  toggle: (id: string) =>
    http.post<MutationResult & { enabled: boolean }>(`/api/scheduler/jobs/${pathSegment(id)}/toggle`),
  // 手动触发只表示"已排入执行"：后端 spawn 后立刻回 200，成败要等执行历史，
  // 故没有 message / run_id（run_id 曾是死数据，后端已不再返回）
  run: (id: string) => http.post<MutationResult>(`/api/scheduler/jobs/${pathSegment(id)}/run`),
  history: (id: string) =>
    http.get<{ runs: ScheduledTaskHistoryItem[] } | ScheduledTaskHistoryItem[]>(
      `/api/scheduler/jobs/${pathSegment(id)}/history`,
    ),
};
