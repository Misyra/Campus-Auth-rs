<script setup lang="ts">
/** 浏览器任务面板：**列表页 + 二级编辑页**（方案 G 终稿，自动保存模式）。
 *
 * 列表态：整页任务表格（拖拽柄 / 名称 / ID / 描述 / 绑定方案 / 最近修改 / 操作），
 * 无右列；点行或「新建任务」进入编辑态，列表整页切走，编辑器独占全宽、面包屑返回。
 * 两态由 `?task=<id>` 表达——刷新与深链均可直达编辑态，方案页等外部入口带
 * `?task=<id>` 跳进来即落编辑器。
 *
 * 自动保存：字段变更 debounce 静默 PUT（见 useTasks），无保存按钮、
 * 无「放弃未保存的修改」确认；JSON 语法非法时不落盘只标红（并在退出时明说一句）。
 *
 * 工具栏另有「录制新任务」入口（TaskRecordingDialog）：选方案 → 配置会话录制 →
 * 动作转步骤 → 保存为浏览器任务，编排见 useTaskRecording。
 *
 * 版式类名走 `styles/pages/tasks.css` 的 `tsk-*` 共享组（三个面板同一份）。
 */
import AppDropdownMenu from "@/components/common/AppDropdownMenu.vue";
import AppDropdownMenuItem from "@/components/common/AppDropdownMenuItem.vue";
import IconApp from "@/components/common/IconApp.vue";
import EmptyState from "@/components/common/EmptyState.vue";
import ListLoadError from "@/components/common/ListLoadError.vue";
import TaskOrderCell from "./TaskOrderCell.vue";
import TaskListSearch from "./TaskListSearch.vue";
import TaskLoginTools from "./TaskLoginTools.vue";
import FieldHelp from "@/components/common/FieldHelp.vue";
import CommunityTasksEntry from "@/components/common/CommunityTasksEntry.vue";
import TaskRecordingDialog from "./TaskRecordingDialog.vue";
import { useTaskRecording } from "./useTaskRecording";
import { computed, onMounted, ref, watch } from "vue";
import { useTasks } from "@/composables/useTasks";
import { useRepoImport } from "@/composables/useRepoImport";
import { useProfiles } from "@/composables/useProfiles";
import { useTaskEditorQuery } from "@/composables/useTaskEditorQuery";
import { useTaskDirectory } from "@/composables/useTaskDirectory";
import { useDragSort } from "@/utils/drag";
import { useDebug } from "@/composables/useDebug";
import TaskSaveStatus from "./TaskSaveStatus.vue";
import { formatMtime } from "@/utils/formatters";
import { TUTORIAL_VIDEO_RECORD_URL } from "@/utils/constants";
import type { ProfileSummary } from "@/api/types";

const t = useTasks();
const repo = useRepoImport();
const debug = useDebug();
const recording = useTaskRecording();
const { profiles } = useProfiles();

const directory = useTaskDirectory();
const browserTasks = t.tasks;

// ===== 二级编辑页路由语义：?task=<id> =====
/** 编辑态判据只有一个：草稿非空（query 只是"意图"，见 useTaskEditorQuery） */
const isEditing = computed(() => !!t.editingTask.value);
const currentId = computed(() => t.editingTask.value?.id ?? "");

const { resolve, syncQuery: openEditor, returnToList, startNew } = useTaskEditorQuery({
  exists: (id) => browserTasks.value.some((task) => task.id === id),
  open: t.showTaskEditor,
  close: t.closeTaskEditor,
  discard: t.clearTaskDraft,
  hasDraft: () => isEditing.value,
  currentId: () => currentId.value,
});

function onNewTask(): void {
  void startNew(t.createTask);
}

async function copyTask(id: string): Promise<void> {
  const copiedId = await t.duplicateTask(id);
  if (copiedId) openEditor(copiedId);
}

/**
 * 新建草稿第一次落盘后补上 `?task=<id>`。
 *
 * 落盘之前地址栏不能指向它（磁盘上没有这个任务，刷新会得到「找不到任务」，分享出去的
 * 链接也是死的）；落盘之后它就该和"点行进入"完全一样——可刷新、可后退、可分享。
 */
watch(
  () => t.isNewDraft.value,
  (isNew) => {
    const id = currentId.value;
    if (!isNew && id) openEditor(id);
  },
);

// ===== 搜索：纯前端过滤（名称 / 任务 ID / 描述） =====
const searchQuery = ref("");

/** 过滤后的列表（保持拖拽排序顺序） */
const visibleTasks = computed(() => {
  const q = searchQuery.value.trim().toLowerCase();
  if (!q) return browserTasks.value;
  return browserTasks.value.filter(
    (task) =>
      (task.name ?? "").toLowerCase().includes(q) ||
      task.id.toLowerCase().includes(q) ||
      (task.description ?? "").toLowerCase().includes(q),
  );
});
const drag = useDragSort(t.tasks, (ids) => directory.saveTaskOrder("all", ids), visibleTasks);

/**
 * 方案绑定索引：任务 id → 引用它的方案名（列表「绑定方案」列的数据源）。
 *
 * 浏览器任务的绑定关系存 `ProfileSummary.active_task`（HTTP 登录任务才走
 * `active_http_task`，见 utils/httpTaskList 的同构实现）。按方案名排序保证
 * pill 顺序稳定。profiles 未就绪（空表）时返回空 Map，列显示「—」而不是
 * 误导性的"未绑定"。
 */
const bindingIndex = computed(() => {
  const index = new Map<string, string[]>();
  for (const profile of Object.values(profiles.value) as ProfileSummary[]) {
    const taskId = String(profile?.active_task ?? "").trim();
    if (!taskId) continue;
    const displayName = String(profile?.name ?? "").trim() || String(profile?.id ?? "").trim();
    index.set(taskId, [...(index.get(taskId) ?? []), displayName]);
  }
  for (const names of index.values()) names.sort();
  return index;
});

/** 绑定索引是否可用（profiles 已拉取）：未就绪时绑定列显示「—」 */
const bindingsReady = computed(() => Object.keys(profiles.value).length > 0);

// 行尾 ⋯ 菜单的开合 / 外部点击 / Esc / 键盘导航已收口进 AppDropdownMenu（E6），
// 本组件不再持任何菜单状态。

// ===== 编辑态派生 =====
/**
 * 自动保存状态字。
 *
 * 落盘闸口有两条：JSON 为空与 JSON 语法非法——两者都会让 `persistDraft` 直接返回、
 * 一个字节都不写。缺口清单必须把这件事说出来，否则状态字依旧是「改动自动保存」，
 * 用户看到红字提示的视线不在编辑器上时会把没落盘的编辑当成已存（口径同直连 / 脚本
 * 面板的缺口优先，见 utils/autosave）。
 */
const jsonGate = computed<string[]>(() => {
  const json = t.editingTask.value?.json ?? "";
  if (!json.trim()) return ["JSON 配置"];
  return t.jsonError.value ? ["JSON 语法"] : [];
});


/** 调试动作的禁用条件：未落盘的新建草稿没有可调试的对象 */
const debugDisabled = computed(
  () => !currentId.value || t.isNewDraft.value || debug.loading.value,
);

/** JSON 合法且非空：只用于输入框描边 */
const jsonValid = computed(
  () => !!t.editingTask.value?.json.trim() && !t.jsonError.value,
);

/** 内置默认任务是浏览器渠道的兜底（未绑定方案时用它），不可删除 */
const isDefaultTask = computed(() => currentId.value === "default");

/**
 * 内置默认任务没被任何方案显式绑定时显示的状态徽章（列表「绑定方案」列与编辑态
 * 侧栏同一份文案）。
 *
 * default 即使零引用也**在用**——浏览器渠道未绑定任务时回退它。照普通任务渲染成
 * 「未绑定」会把"没有方案显式引用"读成"这条任务没人用"，与编辑页「内置默认任务」
 * 的说明直接矛盾；徽章代替绑定 pills 回答"它实际会不会被用到"。
 */
const DEFAULT_FALLBACK_BADGE_TEXT = "内置兜底";
const DEFAULT_FALLBACK_BADGE_TITLE = "方案未选中任何任务时，浏览器登录会回退使用这个内置默认任务";

onMounted(async () => {
  await t.fetchTasks();
  // 目录就绪后再消费 ?task=<id>：未就绪时不判定"任务不存在"（见 useTaskEditorQuery）
  resolve();
});
</script>

<template>
  <!-- ==================== 列表态 ==================== -->
  <div v-if="!isEditing" class="tsk-list-page">
    <div class="tsk-toolbar">
      <h2 class="tsk-title">
        浏览器任务
        <FieldHelp
          text="任务本身不会自动运行：要到「方案」页选中这个任务并保存，自动登录才会用到它。&#10;&#10;未绑定时浏览器渠道会回退用内置的 default 任务。"
          wide
        />
      </h2>
      <div v-if="directory.loaded.value" class="tsk-toolbar-actions">
        <TaskListSearch v-model="searchQuery" label="搜索浏览器任务" placeholder="搜索名称 / ID / 描述" />
        <CommunityTasksEntry v-if="browserTasks.length" />
        <TaskLoginTools recording @record="recording.openDialog()" @import="t.importTask()" />
        <button v-if="browserTasks.length" type="button" class="btn btn-sm btn-primary" @click="onNewTask">
          <IconApp name="plus" class="icon-sm" />
          新建任务
        </button>
      </div>
    </div>

    <ListLoadError
      v-if="directory.loadFailed.value"
      title="浏览器任务加载失败"
      :cached="directory.loaded.value"
      :loading="directory.loading.value"
      @retry="directory.fetchDirectory(true)"
    />
    <div v-if="directory.loaded.value || !directory.loadFailed.value" class="card tsk-table-card">
      <table class="tsk-table">
        <colgroup v-if="browserTasks.length">
          <col class="tsk-col-drag" />
          <col class="tsk-col-name" />
          <col class="tsk-col-id" />
          <col class="tsk-col-bind" />
          <col class="tsk-col-mtime" />
          <col class="tsk-col-actions" />
        </colgroup>
        <thead v-if="browserTasks.length">
          <tr>
            <th scope="col" class="tsk-drag-cell"><span class="sr-only">排序</span></th>
            <th scope="col">名称</th>
            <th scope="col" class="tsk-cell-id">任务 ID</th>
            <th scope="col" class="tsk-cell-bind">绑定方案</th>
            <th scope="col" class="tsk-cell-mtime">最近修改</th>
            <th scope="col" class="tsk-actions">操作</th>
          </tr>
        </thead>
        <tbody>
          <tr v-if="!directory.loaded.value">
            <td colspan="6">
              <div class="loading-state"><div class="spinner"></div><p>正在加载任务…</p></div>
            </td>
          </tr>
          <tr v-else-if="!browserTasks.length">
            <td colspan="6">
              <EmptyState icon="layout" :stroke-width="1.5" title="暂无任务配置" description="在社区任务库搜索学校，导入现成的登录流程">
                <template #actions>
                  <CommunityTasksEntry>从社区导入</CommunityTasksEntry>
                  <button type="button" class="btn btn-sm btn-primary" @click="onNewTask">
                    <IconApp name="plus" />新建任务
                  </button>
                </template>
              </EmptyState>
            </td>
          </tr>
          <tr v-else-if="!visibleTasks.length">
            <td colspan="6">
              <EmptyState icon="search" :stroke-width="1.5" :title="`没有匹配「${searchQuery}」的任务`" />
            </td>
          </tr>
          <tr
            v-for="task in visibleTasks"
            :key="task.id"
            v-bind="drag.rowBindings(task.id)"
            @click="openEditor(task.id)"
          >
            <TaskOrderCell
              :name="task.name || task.id"
              :position="drag.indexOf(task.id)"
              :count="visibleTasks.length"
              :saving="drag.saving.value"
              :move="(delta) => drag.moveBy(task.id, delta)"
            />
            <td>
              <span class="tsk-name" :title="task.name || task.id">{{ task.name || task.id }}</span>
              <span v-if="task.description" class="tsk-name-sub">{{ task.description }}</span>
            </td>
            <td class="tsk-cell-id tsk-cell-ellipsis"><span class="tsk-mono">{{ task.id }}</span></td>
            <td class="tsk-cell-bind tsk-cell-ellipsis">
              <span v-if="!bindingsReady" class="tsk-muted">—</span>
              <template v-else-if="bindingIndex.get(task.id)?.length">
                <span v-for="name in bindingIndex.get(task.id)" :key="name" class="badge badge--sm badge--success">{{ name }}</span>
              </template>
              <span
                v-else-if="task.id === 'default'"
                class="badge badge--sm badge--info"
                :title="DEFAULT_FALLBACK_BADGE_TITLE"
              >{{ DEFAULT_FALLBACK_BADGE_TEXT }}</span>
              <span v-else class="tsk-muted">未绑定</span>
            </td>
            <td class="tsk-cell-mtime"><span class="tsk-mtime">{{ formatMtime(task.modified_at) }}</span></td>
            <td class="tsk-actions" @click.stop>
              <button type="button" class="btn btn-sm btn-icon-only" :title="`编辑：${task.name || task.id}`" :aria-label="`编辑：${task.name || task.id}`" @click="openEditor(task.id)">
                <IconApp name="pencil" class="icon-sm" />
              </button>
              <button
                type="button"
                class="btn btn-sm btn-icon-only tsk-row-shortcut"
                :title="`调试运行：${task.name || task.id}`"
                :aria-label="`调试运行：${task.name || task.id}`"
                :disabled="debug.loading.value"
                @click="debug.startDebug(task.id)"
              >
                <IconApp :name="debug.loading.value ? 'refresh' : 'bug'" class="icon-sm" :class="{ spin: debug.loading.value }" />
              </button>
              <AppDropdownMenu>
                <template #trigger>
                  <button type="button" class="btn btn-sm btn-icon-only" :title="`更多操作：${task.name || task.id}`" :aria-label="`更多操作：${task.name || task.id}`" @pointerdown.stop @click.stop>
                    <IconApp name="more-vertical" class="icon-sm" />
                  </button>
                </template>
                <AppDropdownMenuItem :disabled="debug.loading.value" @select="debug.startDebug(task.id)">调试</AppDropdownMenuItem>
                <AppDropdownMenuItem :disabled="t.duplicatingIds.has(task.id)" @select="copyTask(task.id)">复制为新任务</AppDropdownMenuItem>
                <AppDropdownMenuItem :disabled="t.exportingIds.has(task.id)" @select="t.exportTask(task.id)">导出 JSON</AppDropdownMenuItem>
                <AppDropdownMenuItem
                  class="tsk-menu-danger"
                  :disabled="task.id === 'default'"
                  :title="task.id === 'default' ? '内置默认任务是浏览器渠道的兜底，不可删除' : ''"
                  @select="t.deleteTask(task.id)"
                >删除</AppDropdownMenuItem>
              </AppDropdownMenu>
            </td>
          </tr>
        </tbody>
      </table>
      <div v-if="browserTasks.length" class="tsk-foot">
        <span>共 {{ browserTasks.length }} 个任务</span>
        <span v-if="searchQuery.trim()">· {{ visibleTasks.length }} 个匹配</span>
        <span class="tsk-spacer"></span>
        <span class="tsk-foot-hint">点行进入编辑 · 改动自动保存</span>
      </div>
    </div>
  </div>

  <!-- ==================== 编辑态（二级页） ==================== -->
  <div v-else-if="t.editingTask.value" class="tsk-editor-page">
    <div class="tsk-crumb">
      <button type="button" class="tsk-crumb-back" @click="returnToList">
        <IconApp name="chevron-down" class="icon-sm tsk-crumb-icon" />
        返回任务
      </button>
      <span class="tsk-crumb-sep">/</span>
      <span class="tsk-crumb-here">{{ t.editingTask.value.name || t.editingTask.value.id }}</span>
    </div>

    <div class="tsk-editor-head">
      <h2 class="tsk-editor-title">{{ t.editingTask.value.name || '未命名任务' }}</h2>
      <TaskSaveStatus :state="t.autosaveDisplayState.value" :gaps="jsonGate" :is-new="t.isNewDraft.value" @retry="t.retrySave" />
      <span class="tsk-spacer"></span>
      <button type="button" class="btn btn-sm" title="导出任务 JSON" @click="t.exportTask(t.editingTask.value.id)">
        <IconApp name="download" class="icon-sm" />
        导出
      </button>
      <button
        v-if="!isDefaultTask"
        type="button"
        class="btn btn-sm btn-danger"
        :title="t.isNewDraft.value ? '放弃这个还没保存的新建任务' : '删除任务'"
        @click="t.deleteTask(t.editingTask.value.id)"
      >
        <IconApp name="trash" class="icon-sm" />
        {{ t.isNewDraft.value ? '放弃' : '删除' }}
      </button>
    </div>

    <div class="tsk-grid">
      <!-- 主列 -->
      <div class="tsk-main">
        <div class="card">
          <div class="card-header"><h3>基本信息</h3></div>
          <div class="card-body">
            <div class="form-row">
              <div class="form-group">
                <label for="task-id">任务 ID</label>
                <input id="task-id" :value="t.editingTask.value.id" type="text" disabled />
                <span class="hint">
                  <template v-if="isDefaultTask">内置默认任务：方案未选中任何任务时浏览器登录用它</template>
                  <template v-else-if="t.isNewDraft.value">改动后自动创建，ID 由创建时生成、之后不可修改</template>
                  <template v-else>创建时生成，不可修改；方案引用的就是它</template>
                </span>
              </div>
              <div class="form-group">
                <label for="task-name">任务名称</label>
                <input id="task-name" v-model="t.editingTask.value.name" type="text" placeholder="我的登录任务" @input="t.syncMetaToJson()" />
              </div>
            </div>
            <div class="form-group">
              <label for="task-desc">描述</label>
              <input id="task-desc" v-model="t.editingTask.value.description" type="text" placeholder="任务描述（可选）" @input="t.syncMetaToJson()" />
            </div>
            <div class="form-group">
              <label for="task-url">认证地址</label>
              <input id="task-url" v-model="t.editingTask.value.url" type="text" placeholder="不填则使用系统设置的认证地址" />
              <span class="hint">留空默认使用系统认证地址</span>
            </div>
          </div>
        </div>

        <div class="card">
          <div class="card-header">
            <h3>JSON 配置</h3>
            <div class="card-actions">
              <button type="button" class="btn btn-sm" title="用内置默认任务的配置覆盖当前内容" @click="t.loadTemplate('default')">加载默认模板</button>
              <button type="button" class="btn btn-sm" title="格式化 JSON（2 空格缩进）" @click="t.formatJson()">格式化</button>
              <button
                type="button"
                class="btn btn-sm"
                @click="debug.startDebug(t.editingTask.value.id)"
                :disabled="debugDisabled"
                :title="t.isNewDraft.value ? '新建任务还没有落盘，改动后才会创建它' : '单步调试当前任务'"
              >
                <IconApp :name="debug.loading.value ? 'refresh' : 'bug'" class="icon-sm" :class="{ spin: debug.loading.value }" />
                {{ debug.loading.value ? '启动中…' : '调试' }}
              </button>
            </div>
          </div>
          <div class="card-body">
            <div class="form-group">
              <!-- aria-invalid/aria-describedby 与下方三态说明联动：语法错误时屏读器
                   在控件上直接读到错误结论；合法但含危险步骤时读到危险提示 -->
              <textarea
                id="task-json"
                v-model="t.editingTask.value.json"
                class="task-json-editor"
                rows="18"
                placeholder="任务JSON配置"
                :class="{ 'json-invalid': t.jsonError.value, 'json-valid': jsonValid }"
                :aria-invalid="!!t.jsonError.value || undefined"
                :aria-describedby="t.jsonError.value ? 'task-json-note' : t.dangerousSteps.value.length ? 'task-json-note' : undefined"
                @input="t.validateJson(); t.syncJsonToMeta()"
              ></textarea>
              <div v-if="t.jsonError.value" id="task-json-note" class="json-error">JSON 语法错误，修正前不会保存：{{ t.jsonError.value }}</div>
              <!-- 危险步骤常驻提示：自动保存模式下没有"保存前"这个时机了（旧版在那里弹一次
                   确认，改一次字段就静默落盘），所以提示挪到字段旁边——用户得当场知道存的是什么 -->
              <div v-else-if="t.dangerousSteps.value.length" id="task-json-note" class="note note--warn">
                <IconApp name="alert-triangle" class="icon-sm" />
                <span>
                  这份配置含 {{ t.dangerousSteps.value.length }} 个会执行 JavaScript 的步骤（{{
                    t.dangerousSteps.value.map((d) => `第 ${d.stepIndex} 步 ${d.stepType}`).join("、")
                  }}）。它们能在页面上下文里执行任意 JS，改动停手半秒即自动保存——确认来源可信再继续。
                </span>
              </div>
              <span v-else class="hint">语法合法的改动会自动保存；语法错误时不落盘，修正后自动恢复</span>
            </div>
          </div>
        </div>
      </div>

      <!-- 侧栏 -->
      <div class="tsk-side">
        <div class="card">
          <div class="card-header"><h3>执行与调试</h3></div>
          <div class="card-body tsk-side-body">
            <button
              type="button"
              class="btn btn-primary tsk-side-btn"
              @click="debug.startDebug(t.editingTask.value.id)"
              :disabled="debugDisabled"
              :title="t.isNewDraft.value ? '新建任务还没有落盘，改动后才会创建它' : '单步调试当前任务'"
            >
              <IconApp :name="debug.loading.value ? 'refresh' : 'bug'" class="icon-sm" :class="{ spin: debug.loading.value }" />
              {{ debug.loading.value ? '启动中…' : '调试运行' }}
            </button>
            <dl class="tsk-kv">
              <dt>绑定方案</dt>
              <dd>
                <template v-if="bindingsReady && bindingIndex.get(currentId)?.length">
                  <span v-for="name in bindingIndex.get(currentId)" :key="name" class="badge badge--sm badge--success">{{ name }}</span>
                </template>
                <span v-else-if="!bindingsReady" class="tsk-muted">—</span>
                <span
                  v-else-if="isDefaultTask"
                  class="badge badge--sm badge--info"
                  :title="DEFAULT_FALLBACK_BADGE_TITLE"
                >{{ DEFAULT_FALLBACK_BADGE_TEXT }}</span>
                <span v-else class="tsk-muted">尚未被任何方案引用</span>
              </dd>
            </dl>
          </div>
        </div>

        <div class="card">
          <div class="card-header"><h3>快速上手</h3></div>
          <div class="card-body tsk-side-body">
            <p class="tsk-side-hint">
              任务不会自动运行：到「方案」页选中并保存后生效。可<button type="button" class="btn btn-link" @click="repo.showRepoImport()">选择现成任务</button>或用<a :href="TUTORIAL_VIDEO_RECORD_URL" target="_blank" rel="noopener noreferrer">任务录制器</a>生成，步骤字段说明见<a href="/api/docs/task-writing-guide" target="_blank" rel="noopener noreferrer">编写指南</a>。
            </p>
          </div>
        </div>
      </div>
    </div>
  </div>

  <!-- 录制新任务弹窗（Modal 经 portal 渲染，两态之外挂载） -->
  <TaskRecordingDialog />
</template>

<style scoped>
/* 面板专属样式：共享版式（列表页 / 表格 / 菜单 / 二级页 / 状态字 / 键值块）在
   styles/pages/tasks.css 的 `tsk-*` 组里，这里只留 JSON 编辑器 */



/* JSON 正文编辑器：等宽 + 可纵向拉伸（中文描述与长步骤数组都要能读） */
.task-json-editor {
  width: 100%;
  min-height: 380px;
  padding: 12px;
  background: var(--bg-glass);
  border: 1px solid var(--border);
  border-radius: var(--radius-lg);
  color: var(--text-primary);
  font-family: var(--font-mono);
  font-size: var(--text-md);
  line-height: 1.6;
  resize: vertical;
  transition: border-color var(--dur-base) var(--ease-out), box-shadow var(--dur-base) var(--ease-out);
}

.task-json-editor:focus-visible {
  outline: none;
  border-color: var(--accent);
}
</style>
