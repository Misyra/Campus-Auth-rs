/**
 * 日志流（单例）。
 * 替代原 dashboardData.logs + app-options.filteredLogs + uiMethods._appendLogs。
 * 日志通过 WebSocket 由 useWebSocket 推入（追加 + 去重）；
 * HTTP 历史补齐断开期间的记录，已显示的实时日志留在列表中。
 */

import { reactive, ref, computed, watch } from "vue";
import type { LogEntry } from "../api/types";
import { systemApi } from "../api";
import { LEVEL_VALUES, LIMITS } from "../utils/constants";
import { frontendLogger } from "../utils/logger";
import { debounce } from "../utils/debounce";
import { createFetchGuard } from "../utils/guards";

const logs = reactive<LogEntry[]>([]);
// 默认展示全部已接收日志；日志级别由用户筛选，避免历史接口与实时流出现“刷新后少日志”。
const logFilter = reactive({ level: "", source: "", search: "" });
const autoScroll = ref(true);
/** 手动关闭跟随时，筛选或内容变化引起的滚动不应开启跟随。 */
const followPaused = ref(false);
const unreadLogs = reactive(new Set<LogEntry>());
// 日志是否已加载（控制首次 HTTP 拉取后再启用 WS 实时追加，避免历史与实时乱序）
const initialized = ref(false);
const loading = ref(false);
const loadFailed = ref(false);

// P16 混合去重策略：
// - WS 实时路径：仅按全局单调 seq 去重（seq 重复才是真重复，
//   同毫秒同文案的两条真实日志不再被内容键误丢），见 seenSeqs；
// - 历史合并/无 seq 回退路径：按时间、级别、来源和消息去重，
//   防止 WS 已收到的与 /api/logs 文件读取的重复（历史 seq 每次请求重分配，不可用 seq 比较），见 seenKeys。
const seenSeqs = new Set<number>();
const seenKeys = new Set<string>();

// F7：高频日志微任务批量合并。同一事件循环 tick 内到达的多条 WS 日志先进入
// 待刷新缓冲，在下一个微任务统一写入 `logs`（一次 reactive 更新），
// 避免每消息一次 push 造成渲染压力。去重在入队时完成，顺序语义不变。
const pendingLogs: LogEntry[] = [];
// 首次历史请求完成前暂存实时日志，初始化时参与合并。
const pendingBeforeInit: LogEntry[] = [];
const pendingUnreadLogs: LogEntry[] = [];
let flushScheduled = false;

function logKey(e: LogEntry): string {
  return JSON.stringify([e.timestamp, e.level, e.source, e.message]);
}

// P11：搜索词 300ms 防抖。logFilter.search 保持"当前输入"语义（输入框即时回显），
// filteredLogs 改用防抖后的搜索词，避免高频按键每字符触发一次全量过滤。
const debouncedSearch = ref(logFilter.search);
const applySearchDebounced = debounce((v: string) => {
  debouncedSearch.value = v;
}, 300);
watch(
  () => logFilter.search,
  (value) => {
    if (value) {
      applySearchDebounced(value);
    } else {
      applySearchDebounced.cancel();
      debouncedSearch.value = "";
    }
  },
  { flush: "sync" },
);

const filteredLogs = computed(() => {
  const { level, source } = logFilter;
  const q = debouncedSearch.value ? debouncedSearch.value.toLowerCase() : "";
  const minLevel = LEVEL_VALUES[level] ?? 0;
  return logs.filter(
    (l) =>
      (!level || (LEVEL_VALUES[l.level] ?? 0) >= minLevel) &&
      (!source || l.source === source) &&
      (!q || l.message.toLowerCase().includes(q)),
  );
});

const newLogCount = computed(() => filteredLogs.value.filter((entry) => unreadLogs.has(entry)).length);

/** 从后端拉取历史日志，与已收到的记录合并。
 *
 *  F9：带 5s 守卫——init 与 Dashboard mount 双触发不再重复请求；
 *  force: true 供手动刷新按钮 / 重连回调等显式刷新场景绕过守卫。 */
const fetchGuard = createFetchGuard(5000);
// 防止较旧的响应覆盖更新的刷新结果，或在清空视图后把旧日志重新填回。
let fetchEpoch = 0;
async function fetchLogs(force = false, limit = LIMITS.LOG_MAX_ENTRIES): Promise<void> {
  if ((!force && loading.value) || !fetchGuard.shouldFetch(force)) return;
  const mine = ++fetchEpoch;
  loading.value = true;
  try {
    const entries = await systemApi.fetchLogs(limit);
    if (mine !== fetchEpoch) return;
    if (!Array.isArray(entries)) throw new Error("日志列表响应格式错误");
    mergeHistory(entries);
    loadFailed.value = false;
    // 失败不 markSuccess，便于下次自动重试
    fetchGuard.markSuccess();
  } catch (error) {
    if (mine !== fetchEpoch) return;
    loadFailed.value = true;
    frontendLogger.error("logs", "获取日志失败", error);
    // 历史文件暂时不可读时仍开启实时流，避免整个日志面板一直停在空白状态。
    initializeLogStream();
  } finally {
    if (mine === fetchEpoch) loading.value = false;
  }
}

/** 启用实时追加并回放初始化时暂存的日志。 */
function initializeLogStream(): void {
  initialized.value = true;
  appendLogs(pendingBeforeInit.splice(0, pendingBeforeInit.length));
}

/** 文件历史可能为空、落后或缺行。只插入尚未显示的历史记录。 */
function mergeHistory(entries: LogEntry[]): void {
  initializeLogStream();
  flushPendingLogs();

  // 实时流与文件历史的序号不能互比。按内容逐条配对，保留同一秒内真正重复发生的事件。
  const shownCounts = new Map<string, number>();
  for (const entry of logs) {
    const key = logKey(entry);
    shownCounts.set(key, (shownCounts.get(key) ?? 0) + 1);
  }
  const missing = entries.filter((entry) => {
    const key = logKey(entry);
    const count = shownCounts.get(key) ?? 0;
    if (count === 0) return true;
    shownCounts.set(key, count - 1);
    return false;
  });
  if (!missing.length) return;

  const merged: LogEntry[] = [];
  let index = 0;
  for (const entry of missing) {
    while (index < logs.length && logs[index].timestamp <= entry.timestamp) {
      merged.push(logs[index++]);
    }
    merged.push(entry);
  }
  merged.push(...logs.slice(index));
  const overflow = Math.max(merged.length - LIMITS.LOG_MAX_ENTRIES, 0);
  for (const entry of merged.slice(0, overflow)) unreadLogs.delete(entry);
  logs.splice(0, logs.length, ...merged.slice(overflow));
  seenKeys.clear();
  for (const entry of logs) seenKeys.add(logKey(entry));
}

/** 刷新待写入缓冲：统一 push、裁剪上限、累加“新消息”计数 */
function flushPendingLogs(): void {
  flushScheduled = false;
  if (!pendingLogs.length) return;
  logs.push(...pendingLogs);
  pendingLogs.length = 0;
  for (const entry of pendingUnreadLogs) unreadLogs.add(entry);
  pendingUnreadLogs.length = 0;
  if (logs.length > LIMITS.LOG_MAX_ENTRIES) {
    const overflow = logs.length - LIMITS.LOG_MAX_ENTRIES;
    for (const entry of logs.splice(0, overflow)) unreadLogs.delete(entry);
    // 裁剪后若 seen 集合过大则重建，防止内存无限增长
    if (seenKeys.size > LIMITS.LOG_MAX_ENTRIES * 2) {
      const keep = logs.map((l) => logKey(l));
      seenKeys.clear();
      keep.forEach((k) => seenKeys.add(k));
    }
    if (seenSeqs.size > LIMITS.LOG_MAX_ENTRIES * 2) {
      seenSeqs.clear();
      for (const l of logs) {
        if (typeof l.seq === "number") seenSeqs.add(l.seq);
      }
    }
  }
}

/** 追加日志（WebSocket 实时推入）。atBottom 表示当前是否已滚动到底部。 */
function appendLogs(entries: LogEntry[], atBottom = true): void {
  // HTTP 历史未就绪前先缓存，和首次历史读取一起显示。
  if (!initialized.value) {
    pendingBeforeInit.push(...entries);
    if (pendingBeforeInit.length > LIMITS.WS_LOG_BUFFER_MAX) {
      pendingBeforeInit.splice(0, pendingBeforeInit.length - LIMITS.WS_LOG_BUFFER_MAX);
    }
    return;
  }
  // P16 混合去重：有 seq 仅按 seq（真重复）；缺 seq（旧后端/本地构造条目）回退内容键
  for (const e of entries) {
    if (typeof e.seq === "number") {
      if (seenSeqs.has(e.seq)) continue;
      seenSeqs.add(e.seq);
    } else if (seenKeys.has(logKey(e))) {
      continue;
    }
    seenKeys.add(logKey(e));
    pendingLogs.push(e);
    if (!atBottom) pendingUnreadLogs.push(e);
  }
  // 微任务批量合并：同一 tick 内多条日志只触发一次写入
  if (!flushScheduled && pendingLogs.length > 0) {
    flushScheduled = true;
    queueMicrotask(flushPendingLogs);
  }
}

/** 视图滚动回日志底部时调用：清零"新消息"计数（回到底部即视为已读最新日志） */
function markAtBottom(): void {
  pendingUnreadLogs.length = 0;
  unreadLogs.clear();
}

/** 新连接只推送新事件，序号可能随服务重启重新计数。 */
function resetRealtimeLogDedup(): void {
  seenSeqs.clear();
}

function clearLogs(): void {
  if (loading.value) {
    fetchEpoch++;
    loading.value = false;
    initialized.value = true;
  }
  logs.splice(0, logs.length);
  pendingLogs.length = 0;
  pendingBeforeInit.length = 0;
  seenKeys.clear();
  seenSeqs.clear();
  markAtBottom();
}

export function useLogs() {
  return { logs, logFilter, autoScroll, followPaused, newLogCount, initialized, loading, loadFailed, filteredLogs, fetchLogs, appendLogs, markAtBottom, clearLogs, resetRealtimeLogDedup };
}
