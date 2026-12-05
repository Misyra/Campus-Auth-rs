/**
 * 状态快照 + 自启动 + 全局 busy 锁（单例）。
 * 替代原 statusData / websocketData 中的状态字段 + lifecycleMethods.fetchStatus/fetchAutostart。
 */

import { reactive, computed } from "vue";
import type {
  AutostartStatus,
  ConnectivityAssessment,
  ProbeEvidence,
  NetworkState,
  StatusSnapshot,
} from "../api/types";
import { monitorApi, autostartApi } from "../api";
import { ApiError, extractApiError } from "../api/client";
import { frontendLogger } from "../utils/logger";
import { createFirstFailNotifier } from "../utils/guards";
import { useNotifications } from "./useNotifications";

const status = reactive<StatusSnapshot>({
  monitoring: false,
  network_check_count: 0,
  login_attempt_count: 0,
  consecutive_failures: 0,
  retry_count: 0,
  last_check_time: null,
  monitoring_seconds: 0,
  runtime_seconds: 0,
  network_connected: false,
  network_state: "unknown",
  pause_active: false,
  cooling_down: false,
  cooling_down_remaining: null,
  connectivity: {
    status: "unknown",
    confidence: "low",
    reason: "not_checked",
    auth_endpoint: "not_checked",
    recovery_advice: "not_evaluated",
  },
  last_probe_evidence: null,
  update_progress: null,
  update_available: false,
});

const autostart = reactive<AutostartStatus>({
  platform: "-",
  enabled: false,
  method: "-",
  location: "",
  runtime_mode: "full",
  state: "unknown",
});

/** 全局并发锁，跨多个 composable 共享 */
const busy = reactive({
  save: false,
  monitor: false,
  action: false,
  login: false,
  loginCooldown: false,
  autostart: false,
  detect: false,
  editorDetect: false,
  debug: false,
  uninstall: false,
  ocr: false,
  ocrRec: false,
  env: false,
});

const fetchStatusFail = createFirstFailNotifier();

/** WebSocket 与轮询都可能接入旧后端，未知状态统一收敛为 unknown。 */
function normalizeNetworkState(value: unknown): NetworkState {
  switch (value) {
    case "online":
    case "captive_portal":
    case "offline":
    case "unknown":
      return value;
    default:
      return "unknown";
  }
}

/**
 * 后端 StatusSnapshot 字段 → 前端字段映射。
 * 后端：monitor_enabled/network_status/consecutive_failures/retry_count/uptime_seconds/probe_total/login_total
 * 前端：monitoring/network_state+network_connected/network_check_count/login_attempt_count/runtime_seconds
 * P17：仅显式映射前端实际消费的字段，不再 Object.assign(out, raw) 混入后端
 * 原始字段——索引签名兜底会让拼写错误也能编译，新增字段消费需在此显式登记。
 */
function mapBackendStatus(raw: Record<string, unknown>): Partial<StatusSnapshot> {
  const out: Partial<StatusSnapshot> = {};
  // monitoring 映射到 engine_state==="running"（monitor_enabled 是配置层面，stop 后不更新）
  const engineState = String(raw.engine_state ?? "");
  out.monitoring = engineState === "running";
  out.engine_state = engineState || undefined;
  out.network_state = normalizeNetworkState(raw.network_status ?? status.network_state);
  out.network_connected = out.network_state === "online";
  out.pause_active = Boolean(raw.pause_active ?? status.pause_active);
  out.cooling_down = Boolean(raw.cooling_down ?? status.cooling_down);
  out.cooling_down_remaining = raw.cooling_down_remaining == null
    ? null
    : Number(raw.cooling_down_remaining);
  out.connectivity = (raw.connectivity as ConnectivityAssessment | undefined) ?? status.connectivity;
  out.last_probe_evidence = raw.last_probe_evidence === undefined
    ? status.last_probe_evidence
    : raw.last_probe_evidence as ProbeEvidence | null;
  // G23：检测/登录次数改用后端新增的累计字段 probe_total / login_total
  //（consecutive_failures / retry_count 是瞬时重试计数，此前被误当作次数展示）。
  // 后端字段缺失时沿用当前值兜底（旧版本后端不至于把计数清零）
  out.network_check_count = Number(raw.probe_total ?? status.network_check_count ?? 0);
  out.login_attempt_count = Number(raw.login_total ?? status.login_attempt_count ?? 0);
  out.consecutive_failures = Number(raw.consecutive_failures ?? status.consecutive_failures ?? 0);
  out.retry_count = Number(raw.retry_count ?? status.retry_count ?? 0);
  out.monitoring_seconds = Number(raw.monitoring_seconds ?? status.monitoring_seconds ?? 0);
  out.runtime_seconds = Number(raw.uptime_seconds ?? status.runtime_seconds ?? 0);
  out.last_check_time = raw.last_check_time === undefined
    ? status.last_check_time
    : raw.last_check_time as string | null;
  out.login_status = raw.login_status as string | undefined;
  out.snapshot_version = Number(raw.snapshot_version ?? 0);
  out.update_progress = (raw.update_progress as StatusSnapshot["update_progress"]) ?? null;
  // 后端周期检查命中会置真；更新弹窗据此自动弹出（启动检查走 useUi 那条路径）
  out.update_available = Boolean(raw.update_available ?? status.update_available);
  return out;
}

// 有运行标识的后端可在同一实例内直接比较版本。旧版响应继续使用推送代数与运行时长兜底。
let statusEpoch = 0;
let currentRuntime: string | null = null;
const retiredRuntimes = new Set<string>();
let appliedVersion = 0;
let appliedUptime = 0;
let cooldownDeadline = 0;
let lastServerCooldownRemaining: number | null = null;
let cooldownTimer: ReturnType<typeof setInterval> | null = null;

function resetCooldownClock(): void {
  cooldownDeadline = 0;
  lastServerCooldownRemaining = null;
  if (cooldownTimer !== null) {
    clearInterval(cooldownTimer);
    cooldownTimer = null;
  }
}

/** 按后端给出的冷却基线在本地逐秒递减；重复快照不会把截止时间向后推。 */
function syncCooldownClock(mapped: Partial<StatusSnapshot>): void {
  if (!mapped.cooling_down) {
    resetCooldownClock();
    return;
  }
  const incoming = mapped.cooling_down_remaining;
  if (incoming != null && Number.isFinite(incoming) && incoming !== lastServerCooldownRemaining) {
    lastServerCooldownRemaining = incoming;
    cooldownDeadline = Date.now() + Math.max(0, incoming) * 1000;
  }
  if (cooldownDeadline > 0) {
    mapped.cooling_down_remaining = Math.max(0, Math.ceil((cooldownDeadline - Date.now()) / 1000));
  }
  if (cooldownTimer === null) {
    cooldownTimer = setInterval(() => {
      if (!status.cooling_down || cooldownDeadline <= 0) return;
      status.cooling_down_remaining = Math.max(
        0,
        Math.ceil((cooldownDeadline - Date.now()) / 1000),
      );
    }, 1000);
  }
}

function runtimeId(raw: Record<string, unknown>): string | null {
  return typeof raw.runtime_id === "string" && raw.runtime_id ? raw.runtime_id : null;
}

/** 两个来源共享同实例的版本判断，首个新实例快照重新建立基准。 */
function applyStatus(raw: Record<string, unknown>, runtime: string | null, fromPush: boolean): boolean {
  const version = Number(raw.snapshot_version ?? 0);
  const uptime = Number(raw.uptime_seconds ?? 0);
  if (runtime && runtime !== currentRuntime) {
    if (retiredRuntimes.has(runtime)) return false;
    if (currentRuntime) retiredRuntimes.add(currentRuntime);
    currentRuntime = runtime;
    appliedVersion = 0;
    appliedUptime = 0;
    resetCooldownClock();
  } else if (runtime || !fromPush) {
    if (version > 0 || (runtime && raw.snapshot_version === 0)) {
      if (version < appliedVersion) return false;
    } else if (uptime > 0 && uptime < appliedUptime) {
      return false;
    }
  }

  const mapped = mapBackendStatus(raw);
  syncCooldownClock(mapped);
  Object.assign(status, mapped);
  if (Number.isFinite(version) && version > 0) appliedVersion = version;
  if (Number.isFinite(uptime) && uptime > 0) appliedUptime = uptime;
  return true;
}

/** 应用 WebSocket 推送的后端原始状态。 */
function updateStatus(data: Record<string, unknown>): void {
  if (data && typeof data === "object") {
    if (applyStatus(data, runtimeId(data), true)) statusEpoch += 1;
  }
}

const networkStatus = computed(() => {
  if (!status.monitoring) return "idle";
  if (status.pause_active) return "checking";
  if (status.network_state === "unknown") return "checking";
  if (status.network_connected === false) return "disconnected";
  return "connected";
});

const networkStatusText = computed(() => {
  if (!status.monitoring) return "已停止";
  if (status.pause_active) return "自动监测已暂停";
  // 网络事实与引擎运行态分离；暂停不会覆盖最近一次网络结论。
  switch (status.network_state) {
    case "online":
      return "公网连接正常";
    case "captive_portal":
      return status.cooling_down ? "需要认证 · 恢复冷却中" : "需要校园网认证";
    case "offline":
      return "网络暂不可达";
    default:
      return "等待有效检测结果";
  }
});

/** 横幅是否处于"一切正常"态：正常态说明依据收纳进悬浮提示，异常态（暂停/冷却/门户/离线）才直显 */
const networkAllGood = computed(
  () => status.network_state === "online" && !status.pause_active && !status.cooling_down,
);

const networkStatusDetail = computed(() => {
  if (!status.monitoring) return "自动监测停止后，手动网络测试仍可使用";
  if (status.pause_active) return "暂停期间不会自动检测或登录；上次网络结论已保留";
  if (status.cooling_down) {
    const seconds = status.cooling_down_remaining;
    return seconds == null ? "连续登录失败，稍后自动重试" : `连续登录失败，约 ${seconds} 秒后重试`;
  }
  switch (status.connectivity.reason) {
    case "not_checked":
      return "尚未完成第一轮检测";
    case "internet_verified":
      return "HTTP 204 或 URL 内容探测已确认可访问公网";
    case "captive_detected":
      return status.connectivity.recovery_advice === "attempt_login_once"
        ? "发现门户劫持；认证入口预检失败，本次门户事件仅谨慎尝试一次"
        : "发现门户劫持，自动登录会在运行态门控通过后启动";
    case "external_failed_auth_reachable":
      return "公网探测失败但校园网认证入口可达，按需要认证处理";
    case "link_up_login_assumed":
      return "已开启宽松触发：网卡已连接但未确认在线，将尝试登录";
    case "redirect_login_assumed":
      return "网卡已连接，但常规探测未收到门户响应；将谨慎启动一次浏览器触发重定向";
    case "all_probes_failed":
      return "所有已启用的公网探测均失败，等待链路恢复";
    case "weak_evidence_only":
      return "仅有 TCP 弱证据，暂不据此认定公网可用";
    case "inconclusive_evidence":
      return status.connectivity.recovery_advice === "attempt_login_once"
        ? "探测结果异常但无法确认是否需要认证，将谨慎尝试一次登录"
        : "探测结果异常且无法确认网络状态，将在下一轮重新确认";
    case "conflicting_evidence":
      return "探测证据相互冲突，将在下一轮重新确认";
    case "no_probes_enabled":
      return "没有启用有效公网探测，自动恢复不会启动";
    default:
      return "检测状态待确认";
  }
});

/// 拉取状态快照。
///
/// 返回**本次请求是否成功**（网络层），供调用方实现失败退避：本函数内部
/// 吞掉异常（只记日志 + 通知），因此 `await` 它永远正常返回，调用方无法用
/// `.catch` 感知失败——`useUi` 的断连退避此前正是挂在不存在的 reject 上，
/// 成为死代码（连续失败 3 次拉到 5min 从未生效）。
///
/// 注意区分「请求失败」与「响应被丢弃」：因过期/陈旧而丢弃的响应仍属
/// 成功（服务端可达），返回 `true`，否则会把正常的并发保护误判为断连。
async function fetchStatus(): Promise<boolean> {
  const { notify } = useNotifications();
  const startEpoch = statusEpoch;
  const requestRuntime = currentRuntime;
  try {
    const data = await monitorApi.fetchStatus();
    const raw = data as unknown as Record<string, unknown>;
    const runtime = runtimeId(raw);
    // 已切换到新实例时，无法归入当前实例的在途请求不能再切换基准。
    if (runtime !== currentRuntime && requestRuntime !== currentRuntime) return true;
    if (!runtime && statusEpoch - startEpoch > 1) return true;
    if (!applyStatus(raw, runtime, false)) return true;
    // F3：从失败恢复时提示已重连（trackRecovery 仅在之前处于失败状态时返回 true）
    if (fetchStatusFail.trackRecovery()) {
      notify(true, "已重新连接到服务器", "network");
    }
    return true;
  } catch (error) {
    frontendLogger.warn("status", "获取状态失败", error);
    // P2-7：401 是凭据未就绪/失效（request() 内部已自动重取 token 重试过一次），
    // 不是「后端没起」——静默等待鉴权恢复即可，「请检查后端是否已启动」的提示
    // 只用于真传输失败，避免引导窗口期弹误导性网络故障 toast
    if (error instanceof ApiError && error.status === 401) return false;
    if (fetchStatusFail.trackFailure()) {
      notify(false, "无法连接到服务器，请检查后端是否已启动", "network");
    }
    return false;
  }
}

let autostartInFlight = false;
async function fetchAutostart(): Promise<void> {
  if (autostartInFlight) return;
  autostartInFlight = true;
  try {
    const data = await autostartApi.fetchStatus();
    Object.assign(autostart, { error: undefined, state: undefined, registered: undefined }, data);
  } catch (error) {
    frontendLogger.warn("autostart", "获取自启动状态失败", error);
    // 读取失败后不能继续展示上一次的绿色开关，未知状态与关闭状态须明确区分。
    Object.assign(autostart, { enabled: false, state: "unknown", error: `无法读取系统自启动状态：${extractApiError(error)}` });
    if (error instanceof ApiError && error.status === 404) {
      Object.assign(autostart, {
        platform: "-",
        enabled: false,
        method: "当前后端不支持",
        location: "",
        runtime_mode: "full",
      });
    }
  } finally {
    autostartInFlight = false;
  }
}

export function useStatus() {
  return {
    status,
    autostart,
    busy,
    networkStatus,
    networkStatusText,
    networkStatusDetail,
    networkAllGood,
    updateStatus,
    fetchStatus,
    fetchAutostart,
  };
}
