/**
 * 自动保存状态机、状态字与控制器（四个任务面板共用）。
 *
 * 抽出来的理由：状态字此前在浏览器任务 / HTTP 登录任务两个面板各写一份 `switch`，
 * 脚本面板迁移后又会有第三份；而"有缺口时不能显示『改动自动保存』"这条
 * 恰恰是最容易被漏掉的一处——状态字说谎比不显示状态字更坏。
 *
 * `createAutosaveController` 是 2026-09-24 补上的第二层：面板里那套
 * `autosaveTimer + autosaveSeq + pendingChanges + lastSavedFingerprint + flushPendingAutosave`
 * 原本四份**逐字重复**（连注释都一样），其中两条判据都在关键路径上——
 * "在途响应可能属于上一份草稿"（detached）与"改回原样不发请求"（载荷指纹）。
 * 四份各自演进迟早分叉，而这类分叉的表现是"静默丢改动"，最难在事后发现。
 * 先把四份单测补齐（useTasks / useScripts 的面板测试），再动这一步；替换是机械的：
 * 各面板只剩"注入口径"——什么算有改动、什么算发不出去、往哪儿落盘。
 *
 * 同一任务的写入逐笔等待确认。等待期间重新读取草稿，避免旧请求覆盖新内容，
 * 也让首次创建后的后续写入复用已保存状态。不同任务的写入仍可并行。
 */

import { computed, ref, watch, type ComputedRef, type Ref } from "vue";
import { extractApiError } from "../api/client";
import { frontendLogger } from "./logger";

/** 自动保存状态机：idle（无在途保存）→ saving（请求在途）→ saved（最近一次成功） */
export type AutosaveState = "idle" | "saving" | "saved" | "error";

/** 编辑器展示的状态，包含防抖期间尚未发送的改动。 */
export type AutosaveDisplayState = AutosaveState | "pending";

/** 自动保存 debounce（毫秒）：打字停顿半秒即落盘 */
export const AUTOSAVE_DEBOUNCE_MS = 500;

export interface AutosaveLabel {
  /** 状态字文案 */
  text: string;
  /** 状态类（tsk-autosave 的修饰类） */
  cls: string;
}

/**
 * 状态字：缺口优先于 idle/saved。
 *
 * `gaps` 非空表示"这次改动根本发不出去"（请求地址空着、前置请求填了一半…），
 * 此时说「改动自动保存」或「已保存」都是谎话——用户会把没落盘的编辑当成已存。
 * `saving` 例外：请求真的在途时先如实说保存中，落盘后再由缺口表达。
 *
 * `isNew` 是"新建但磁盘上还没有"：自动保存模式下新建不再先落一份种子文件，
 * 所以此时说「改动自动保存」同样容易读成"已经存过了"（用户以为列表里已经有它，
 * 返回列表却找不到）。只在空闲态区分——保存中 / 刚保存成功之后它已经存在了。
 */
export function autosaveLabel(
  state: AutosaveDisplayState,
  gaps: readonly string[] = [],
  isNew = false,
): AutosaveLabel {
  if (state === "saving") {
    return { text: "保存中…", cls: "tsk-autosave saving" };
  }
  if (gaps.length > 0) {
    return {
      text: `有 ${gaps.length} 处待补全，改动暂未保存`,
      cls: "tsk-autosave blocked",
    };
  }
  switch (state) {
    case "pending":
      return { text: "等待保存…", cls: "tsk-autosave pending" };
    case "saved":
      return { text: "已保存 · 刚刚", cls: "tsk-autosave saved" };
    case "error":
      return { text: "保存失败", cls: "tsk-autosave error" };
    default:
      return isNew
        ? { text: "尚未创建 · 改动后自动保存", cls: "tsk-autosave" }
        : { text: "改动自动保存", cls: "tsk-autosave" };
  }
}

/**
 * 一个面板的自动保存接线。
 *
 * 控制器只认三件事：**什么算"有改动"**（指纹）、**什么算"发不出去"**（闸口）、
 * **往哪儿发**（落盘动作）。草稿 ref 由调用方持有——四个面板的草稿类型与 ref 名都
 * 不同（`editingTask` / `httpTaskDraft` / `scheduledTaskDraft`），控制器不猜字段。
 */
export interface AutosaveSpec<TDraft> {
  /** 正在编辑的草稿（null = 列表态）；控制器据此挂深度 watcher */
  draft: Ref<TDraft | null>;
  /** 草稿 id：仅用于失败日志，多面板同时自动保存时能对上是谁 */
  idOf(draft: TDraft): string;
  /**
   * 落盘载荷指纹；`null` = 这份草稿根本构造不出载荷（浏览器任务的 JSON 语法非法）。
   * 与基线比对即可判断"有没有真改动"。
   */
  fingerprintOf(draft: TDraft): string | null;
  /** 闸口：发不出去时返回要说的话（缺口 / JSON 非法），`null` = 可以发 */
  blockReasonOf(draft: TDraft): string | null;
  /**
   * 真正落盘，**含落盘后的列表刷新**——列表里的调度摘要 / 下次执行时间由后端回填，
   * 不刷新就不准，它属于"这次落盘带来的可见后果"。抛错 = 失败。
   * 收到的是提交时的草稿快照，避免异步持久化读到后续编辑。
   */
  persist(draft: TDraft): Promise<void>;
  /** 落盘成功后的界面态修正（`_isNew` 翻转、清 JSON 错误提示等）；detached 时不调用 */
  onSaved?(draft: TDraft): void;
  /** toast 出口：由调用方注入，免得本模块反向依赖 composables 分层 */
  toast(success: boolean, message: string): void;
  /** 日志模块名（tasks / scripts / http-task / scheduler） */
  logScope: string;
  /** 换编辑对象时失败提示的主语，如「上一份脚本」 */
  detachedSubject: string;
}

export interface AutosaveController<TDraft> {
  autosaveState: Ref<AutosaveState>;
  /** 当前草稿的展示状态，不受后台保存的其他任务影响。 */
  displayState: ComputedRef<AutosaveDisplayState>;
  /** 当前草稿有未落盘内容，或仍在等待写入完成。 */
  hasUnsavedChanges: ComputedRef<boolean>;
  /** 登记基线：「当前草稿的内容 == 磁盘上的那份」（打开已存在对象 / 新建种子后调用） */
  markBaseline(draft: TDraft): void;
  /** 登记「磁盘上还没有它 / 已知与磁盘不同步」（导入覆盖的场景）：下一次变更必定落盘 */
  markUnsaved(): void;
  /** 立即落盘（模板替换这类程序化改动，不等 debounce） */
  saveNow(draft: TDraft): Promise<void>;
  /** 用当前草稿立即重试上一次失败的写入。 */
  retry(): Promise<void>;
  /**
   * 冲刷在途 debounce（换编辑对象 / 关闭编辑器前调用）。
   *
   * 返回值表示关闭时是否可以安全丢弃当前草稿。
   *
   * @param reason `close` = 关闭编辑器：被闸口拦下时出声，否则「退出即生效」在缺口态下
   *   变成静默丢弃；`switch` = 换编辑对象：不接管状态机也不提示（见 `run` 的 detached），
   *   用户只是在列表里点另一条，不该被弹一句。
   */
  flush(reason: "switch" | "close"): Promise<boolean>;
  /** 清空编辑器状态（删除 / 放弃新建等无需再保存的场景）；顺带关掉草稿，见 `clear` */
  clear(): void;
}

/**
 * 缺口制面板的闸口（脚本 / 直连 / 定时任务三个面板共用）。
 *
 * 浏览器任务面板不用它：那边的闸口是 JSON 语法，说法也不同（要带上解析器的原话）。
 */
export function gapBlocker<TDraft>(
  gapsOf: (draft: TDraft) => string[],
): (draft: TDraft) => string | null {
  return (draft) => {
    const gaps = gapsOf(draft);
    return gaps.length > 0 ? `改动未保存：还缺 ${gaps.join("、")}` : null;
  };
}

export function createAutosaveController<TDraft>(
  spec: AutosaveSpec<TDraft>,
): AutosaveController<TDraft> {
  const autosaveState = ref<AutosaveState>("idle");
  let timer: ReturnType<typeof setTimeout> | null = null;
  /** 编辑器切换草稿时，让旧写入退出界面状态更新。 */
  let editorGeneration = 0;
  /** 距上次成功落盘是否又有改动（决定要不要补一发保存） */
  let pendingChanges = false;
  /**
   * 基线：磁盘上那份内容的指纹（落盘载荷的 JSON 串）；`null` = 磁盘上还没有。
   *
   * 判据用"载荷指纹"而不是"草稿 id 变了"：新建草稿的 id 是本地生成的，与磁盘无关，
   * 按 id 判会把"新建"当成"换了个编辑对象"从而永不排期；而指纹比较顺带解决两件事——
   * **新建后什么都没改就不落盘**、以及"内容改回原样也不必再发一次请求"。
   */
  const lastSavedFingerprint = ref<string | null>(null);
  const writesInFlight = ref(0);
  const hasDraftChanges = computed(() => {
    const draft = spec.draft.value;
    if (!draft) return false;
    const mark = spec.fingerprintOf(draft);
    return mark === null || mark !== lastSavedFingerprint.value;
  });
  const hasUnsavedChanges = computed(() => writesInFlight.value > 0 || hasDraftChanges.value);
  const displayState = computed<AutosaveDisplayState>(() => {
    const state = autosaveState.value;
    if (state === "saving") return state;
    if (hasDraftChanges.value) return state === "error" ? state : "pending";
    return state === "error" ? "idle" : state;
  });
  type Write = { mark: string; draft: TDraft; done: Promise<boolean> };
  const writes = new Map<string, Write>();

  // 正在写入的内容可能与上次确认的基线不同，期间改回原值仍需补写。
  function expectedFingerprint(draft: TDraft): string | null {
    const writing = writes.get(spec.idOf(draft).trim());
    return writing?.draft === draft ? writing.mark : lastSavedFingerprint.value;
  }

  function stopTimer(): void {
    if (timer) {
      clearTimeout(timer);
      timer = null;
    }
  }

  function markBaseline(draft: TDraft): void {
    editorGeneration += 1;
    stopTimer();
    pendingChanges = false;
    lastSavedFingerprint.value = spec.fingerprintOf(draft);
    autosaveState.value = "idle";
  }

  /** 复位编辑器状态。已提交的写入仍在进行，但其回执不能更新新草稿。 */
  function resetMachine(): void {
    stopTimer();
    pendingChanges = false;
    lastSavedFingerprint.value = null;
    autosaveState.value = "idle";
    editorGeneration += 1;
  }

  function markUnsaved(): void {
    resetMachine();
  }

  /**
   * 结束编辑：复位状态机**并关掉草稿**。
   *
   * 关草稿这一步不能留给调用方"顺手"做：深度 watcher 是异步批处理的，只复位状态的话
   * 那一轮迟到的回调仍会读到残留的草稿（基线已空 → 判定有改动）再排一次落盘，
   * 于是"删除 / 放弃后又被写回一次"。watcher 回调读的是**运行当下**的 `draft.value`，
   * 所以置空本身就把那一轮堵死了。
   */
  function clear(): void {
    resetMachine();
    spec.draft.value = null;
  }

  /** 等待同一任务的旧写入完成，再读取最新草稿并提交。 */
  async function run(draft: TDraft, detached: boolean): Promise<void> {
    if (detached && spec.blockReasonOf(draft) !== null) return;
    const requestedDraft = detached ? JSON.parse(JSON.stringify(draft)) as TDraft : draft;
    const generation = editorGeneration;
    const startingBaseline = lastSavedFingerprint.value;
    const ownsDraft = () => generation === editorGeneration && spec.draft.value === draft;
    let id = spec.idOf(requestedDraft).trim();
    let savedMark: string | undefined;

    let writing = writes.get(id);
    while (writing) {
      if (detached && writing.draft === draft && writing.mark === spec.fingerprintOf(requestedDraft)) return;
      if (await writing.done) savedMark = writing.mark;
      if (!detached && !ownsDraft()) return;
      const currentId = spec.idOf(requestedDraft).trim();
      if (currentId !== id) {
        id = currentId;
        savedMark = undefined;
      }
      writing = writes.get(id);
    }

    const mark = spec.fingerprintOf(requestedDraft);
    const baseline = savedMark ?? (ownsDraft() ? lastSavedFingerprint.value : startingBaseline);
    if ((!detached && spec.blockReasonOf(draft) !== null) || mark === null || mark === baseline) {
      if (!detached && ownsDraft() && autosaveState.value === "saving") autosaveState.value = "idle";
      return;
    }

    const request: Write = { mark, draft, done: Promise.resolve(false) };
    writes.set(id, request);
    writesInFlight.value += 1;
    if (!detached) autosaveState.value = "saving";
    const ownsWrite = () => ownsDraft() && spec.idOf(draft).trim() === id;
    request.done = (async () => {
      try {
        const snapshot = detached ? requestedDraft : JSON.parse(JSON.stringify(draft)) as TDraft;
        await spec.persist(snapshot);
        if (!detached && ownsWrite()) {
          lastSavedFingerprint.value = mark;
          spec.onSaved?.(draft);
          autosaveState.value = spec.fingerprintOf(draft) === mark ? "saved" : "idle";
        }
        return true;
      } catch (error) {
        const message = extractApiError(error, "自动保存失败");
        frontendLogger.error(spec.logScope, `自动保存失败: ${id}`, error);
        if (detached || !ownsWrite()) {
          spec.toast(false, `${spec.detachedSubject}的改动未保存：${message}`);
        } else {
          autosaveState.value = "error";
          spec.toast(false, message);
        }
        return false;
      } finally {
        writes.delete(id);
        writesInFlight.value -= 1;
      }
    })();
    await request.done;
  }

  async function saveNow(draft: TDraft): Promise<void> {
    stopTimer();
    pendingChanges = false;
    await run(draft, false);
  }

  async function retry(): Promise<void> {
    const draft = spec.draft.value;
    if (draft && displayState.value === "error") await saveNow(draft);
  }

  async function flush(reason: "switch" | "close"): Promise<boolean> {
    stopTimer();
    const draft = spec.draft.value;
    if (!draft) return true;
    const generation = editorGeneration;
    if (reason === "close") {
      // 等过旧写入后，防抖回调可能已经接着写下一笔。全部确认后才允许离开。
      let saving = writes.get(spec.idOf(draft).trim());
      while (saving) {
        await saving.done;
        if (spec.draft.value !== draft || generation !== editorGeneration) return true;
        stopTimer();
        saving = writes.get(spec.idOf(draft).trim());
      }
    }
    // 判据不只看 `pendingChanges`：深度 watcher 是异步批处理的，"改字段"与"换对象"落在
    // 同一 tick 时它还来不及置位（程序化写入后立刻切走就会踩到）。载荷指纹与磁盘那份比对
    // 是**当下**的事实，不依赖 watcher 何时跑。
    const mark = spec.fingerprintOf(draft);
    if (!pendingChanges && mark !== null && mark === expectedFingerprint(draft)) return true;
    pendingChanges = false;
    const blocked = spec.blockReasonOf(draft);
    if (blocked !== null) {
      // 闸口拦住了自动保存：关掉编辑器前明说，否则"退出即生效"在缺口态下变成静默丢弃
      if (reason === "close") spec.toast(false, blocked);
      return false;
    }
    await run(draft, reason === "switch");
    const latestMark = spec.fingerprintOf(draft);
    return reason === "switch" || spec.draft.value !== draft
      || (latestMark !== null && latestMark === lastSavedFingerprint.value);
  }

  /**
   * 草稿深度监听：任何**真实**字段变更 → debounce 后静默落盘。
   *
   * 与基线一致的改动直接跳过——刚打开的草稿、新建后没动过的草稿、改了又改回原样的字段
   * 都不发请求（"点开又退出也在磁盘上留个文件"正是当初修掉的那类噪音）。闸口拦下的改动
   * 同样不发（语法非法 / 缺口未补齐），修正后由下一次变更自动补发。
   *
   * **换编辑对象不必在这里识别**：各入口（打开 / 新建 / 导入）都在赋值后立刻
   * `markBaseline` / `markUnsaved`，等这个 watcher 跑起来时基线已经对上了。
   */
  watch(
    spec.draft,
    () => {
      const draft = spec.draft.value;
      stopTimer();
      if (!draft) {
        pendingChanges = false;
        return;
      }
      if (spec.fingerprintOf(draft) === expectedFingerprint(draft)) {
        pendingChanges = false;
        return;
      }
      pendingChanges = true;
      timer = setTimeout(() => {
        timer = null;
        pendingChanges = false;
        const current = spec.draft.value;
        if (current) void run(current, false);
      }, AUTOSAVE_DEBOUNCE_MS);
    },
    { deep: true },
  );

  return {
    autosaveState,
    displayState,
    hasUnsavedChanges,
    markBaseline,
    markUnsaved,
    saveNow,
    retry,
    flush,
    clear,
  };
}
