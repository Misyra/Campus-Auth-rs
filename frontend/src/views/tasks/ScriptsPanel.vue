<script setup lang="ts">
/** 脚本面板：**列表页 + 二级编辑页**（方案 G 终稿，自动保存模式）。
 *
 * 与浏览器任务 / HTTP 登录任务面板同构：列表态整页脚本表格（拖拽柄 / 名称 / ID /
 * 描述 / 执行程序 / 最近修改 / 操作），点行或「新建脚本」进入编辑态，编辑器独占
 * 全宽、面包屑返回，两态由 `?task=<id>` 表达（刷新与深链直达编辑态）。
 *
 * 编辑模型与另两个面板一致：字段变更 debounce 静默 PUT，没有保存按钮、没有
 * 「放弃未保存的修改？」确认。差异只在新建——脚本 ID 是文件名，得由用户命名，
 * 故新建先给一份空 ID 草稿，ID 合法后第一次自动保存才创建文件（见 useScripts）。
 *
 * 版式类名走 `styles/pages/tasks.css` 的 `tsk-*` 共享组：三个面板此前各复制一份
 * 约 350 行的 scoped 样式，改一处漏一处就漂移。
 */
import AppDropdownMenu from "@/components/common/AppDropdownMenu.vue";
import AppDropdownMenuItem from "@/components/common/AppDropdownMenuItem.vue";
import IconApp from "@/components/common/IconApp.vue";
import EmptyState from "@/components/common/EmptyState.vue";
import ListLoadError from "@/components/common/ListLoadError.vue";
import TaskOrderCell from "./TaskOrderCell.vue";
import TaskListSearch from "./TaskListSearch.vue";
import CommunityTasksEntry from "@/components/common/CommunityTasksEntry.vue";
import CustomSelect from "@/components/common/CustomSelect.vue";
import type { SelectOption } from "@/components/common/CustomSelect.vue";
import { computed, onMounted, ref, watch } from "vue";
import { useScripts } from "@/composables/useScripts";
import { useTaskEditorQuery } from "@/composables/useTaskEditorQuery";
import { useTaskDirectory } from "@/composables/useTaskDirectory";
import { useDragSort } from "@/utils/drag";
import TaskSaveStatus from "./TaskSaveStatus.vue";
import { formatMtime } from "@/utils/formatters";

const {
  scripts,
  availableBinaries,
  editingTask,
  legacyMigrationId,
  isNewDraft,
  runningIds,
  exportingIds,
  lastRunResult,
  autosaveDisplayState,
  retrySave,
  draftGapsNow,
  commitScriptId,
  getBinaryName,
  fetchScripts,
  fetchAvailableBinaries,
  showScriptEditor,
  createScriptDraft,
  closeScriptEditor,
  clearScriptDraft,
  deleteScript,
  runScript,
  exportScript,
  importScript,
  loadScriptTemplate,
  onBinarySelectChange,
} = useScripts();

const directory = useTaskDirectory();

// ===== 列表态 / 编辑态：两态由「草稿是否为空」表达，`?task=<id>` 只是意图 =====
const currentId = computed(() => editingTask.value?.id ?? "");

const isEditing = computed(() => !!editingTask.value);

const { resolve, syncQuery: openEditor, returnToList, startNew } = useTaskEditorQuery({
  exists: (id) => scripts.value.some((s) => s.id === id),
  open: showScriptEditor,
  close: closeScriptEditor,
  discard: clearScriptDraft,
  hasDraft: () => isEditing.value,
  currentId: () => currentId.value,
});

function onNewScript(): void {
  void startNew(createScriptDraft);
}

/**
 * 新建草稿第一次落盘后补上 `?task=<id>`：落盘前地址栏不能指向它（磁盘上没有，
 * 刷新会得到「找不到任务」），落盘后它就该和"点行进入"一样可刷新可分享。
 */
watch(isNewDraft, (isNew) => {
  const id = currentId.value;
  if (!isNew && id) openEditor(id);
});

// ===== 搜索：纯前端过滤（名称 / 脚本 ID / 描述） =====
const searchQuery = ref("");

const visibleScripts = computed(() => {
  const q = searchQuery.value.trim().toLowerCase();
  if (!q) return scripts.value;
  return scripts.value.filter(
    (script) =>
      (script.name ?? "").toLowerCase().includes(q) ||
      script.id.toLowerCase().includes(q) ||
      (script.description ?? "").toLowerCase().includes(q),
  );
});
const drag = useDragSort(scripts, (ids) => directory.saveTaskOrder("scripts", ids), visibleScripts);

// 行尾 ⋯ 菜单的开合 / 外部点击 / Esc / 键盘导航已收口进 AppDropdownMenu（E6），
// 本组件不再持任何菜单状态。

/**
 * 导入脚本文件：内容进编辑器交给自动保存落盘，并把 `?task=` 写上。
 *
 * 覆盖既有脚本时 `_isNew` 为 false，面板那个"落盘后补 query"的 watcher 不会触发
 * ——不在这里补一次，编辑器里改到一半刷新就会掉回列表态。
 */
async function onImportScript(): Promise<void> {
  const id = await importScript();
  if (id) openEditor(id);
}

// ===== 编辑态派生 =====

/** 未落盘的草稿不可运行（磁盘上还没有这个脚本） */
const canRun = computed(() => !editingTask.value?._isNew && !!currentId.value);

// ===== 二进制选项 =====
const binaryOptions = computed<SelectOption[]>(() => {
  const opts: SelectOption[] = [{ value: "", label: "Python (项目内解释器)" }];
  for (const b of availableBinaries.value) {
    opts.push({ value: b.path, label: `${b.name} (${b.path})` });
  }
  opts.push({ value: "__custom__", label: "自定义可执行文件 (.exe)" });
  return opts;
});

/** 列表「执行程序」列：空 = 项目内 Python，其余取文件名 */
function binaryLabel(path: string | undefined): { text: string; isPython: boolean } {
  const trimmed = (path ?? "").trim();
  return trimmed ? { text: getBinaryName(trimmed), isPython: false } : { text: "Python", isPython: true };
}

onMounted(async () => {
  await fetchScripts();
  void fetchAvailableBinaries();
  // 目录就绪后再消费 ?task=<id>：未就绪时不判定"任务不存在"（见 useTaskEditorQuery）
  resolve();
});
</script>

<template>
  <!-- ==================== 列表态 ==================== -->
  <div v-if="!isEditing" class="tsk-list-page">
    <div class="tsk-toolbar">
      <h2 class="tsk-title">自定义脚本</h2>
      <div v-if="directory.loaded.value" class="tsk-toolbar-actions">
        <TaskListSearch v-model="searchQuery" label="搜索脚本" placeholder="搜索名称 / ID / 描述" />
        <CommunityTasksEntry v-if="scripts.length" />
        <button type="button" class="btn btn-sm" title="从文件导入脚本（.py / .sh / .bat / .cmd / .txt）" @click="onImportScript">
          <IconApp name="upload" class="icon-sm" />
          导入文件
        </button>
        <button v-if="scripts.length" type="button" class="btn btn-sm btn-primary" @click="onNewScript">
          <IconApp name="plus" class="icon-sm" />
          新建脚本
        </button>
      </div>
    </div>

    <ListLoadError
      v-if="directory.loadFailed.value"
      title="脚本加载失败"
      :cached="directory.loaded.value"
      :loading="directory.loading.value"
      @retry="directory.fetchDirectory(true)"
    />
    <div v-if="directory.loaded.value || !directory.loadFailed.value" class="card tsk-table-card">
      <table class="tsk-table">
        <colgroup v-if="scripts.length">
          <col class="tsk-col-drag" />
          <col class="tsk-col-name" />
          <col class="tsk-col-id" />
          <col class="tsk-col-binary" />
          <col class="tsk-col-mtime" />
          <col class="tsk-col-actions" />
        </colgroup>
        <thead v-if="scripts.length">
          <tr>
            <th scope="col" class="tsk-drag-cell"><span class="sr-only">排序</span></th>
            <th scope="col">名称</th>
            <th scope="col" class="tsk-cell-id">脚本 ID</th>
            <th scope="col" class="tsk-cell-binary">执行程序</th>
            <th scope="col" class="tsk-cell-mtime">最近修改</th>
            <th scope="col" class="tsk-actions">操作</th>
          </tr>
        </thead>
        <tbody>
          <tr v-if="!directory.loaded.value">
            <td colspan="6">
              <div class="loading-state"><div class="spinner"></div><p>正在加载脚本…</p></div>
            </td>
          </tr>
          <tr v-else-if="!scripts.length">
            <td colspan="6">
              <EmptyState icon="code" :stroke-width="1.5" title="暂无自定义脚本" description="脚本用于定时执行的辅助动作（打卡、签到等），也可以作为方案「登录方式 · 自定义脚本」的登录逻辑；支持 Python、Shell 或任意可执行程序">
                <template #actions>
                  <CommunityTasksEntry>从社区导入</CommunityTasksEntry>
                  <button type="button" class="btn btn-sm btn-primary" @click="onNewScript">
                    <IconApp name="plus" />新建脚本
                  </button>
                </template>
              </EmptyState>
            </td>
          </tr>
          <tr v-else-if="!visibleScripts.length">
            <td colspan="6">
              <EmptyState icon="search" :stroke-width="1.5" :title="`没有匹配「${searchQuery}」的脚本`" />
            </td>
          </tr>
          <tr
            v-for="script in visibleScripts"
            :key="script.id"
            v-bind="drag.rowBindings(script.id)"
            @click="openEditor(script.id)"
          >
            <TaskOrderCell
              :name="script.name || script.id"
              :position="drag.indexOf(script.id)"
              :count="visibleScripts.length"
              :saving="drag.saving.value"
              :move="(delta) => drag.moveBy(script.id, delta)"
            />
            <td>
              <span class="tsk-name" :title="script.name || script.id">{{ script.name || script.id }}</span>
              <span v-if="script.id.includes('.')" class="tsk-name-sub">旧版脚本，打开后另存为新 ID</span>
              <span v-if="script.description" class="tsk-name-sub">{{ script.description }}</span>
            </td>
            <td class="tsk-cell-id tsk-cell-ellipsis"><span class="tsk-mono">{{ script.id }}</span></td>
            <td class="tsk-cell-binary">
              <span class="chip chip--dense" :class="{ 'chip--muted': binaryLabel(script.binary_path).isPython }">
                {{ binaryLabel(script.binary_path).text }}
              </span>
            </td>
            <td class="tsk-cell-mtime"><span class="tsk-mtime">{{ formatMtime(script.modified_at) }}</span></td>
            <td class="tsk-actions" @click.stop>
              <button type="button" class="btn btn-sm btn-icon-only" :title="script.id.includes('.') ? '迁移为新 ID' : `编辑：${script.name || script.id}`" :aria-label="script.id.includes('.') ? '迁移为新 ID' : `编辑：${script.name || script.id}`" @click="openEditor(script.id)">
                <IconApp name="pencil" class="icon-sm" />
              </button>
              <AppDropdownMenu>
                <template #trigger>
                  <button type="button" class="btn btn-sm btn-icon-only" :title="`更多操作：${script.name || script.id}`" :aria-label="`更多操作：${script.name || script.id}`" @pointerdown.stop @click.stop>
                    <IconApp name="more-vertical" class="icon-sm" />
                  </button>
                </template>
                <AppDropdownMenuItem :disabled="runningIds.has(script.id)" @select="runScript(script.id)">
                  {{ runningIds.has(script.id) ? '运行中…' : '立即运行' }}
                </AppDropdownMenuItem>
                <AppDropdownMenuItem :disabled="exportingIds.has(script.id)" @select="exportScript(script.id)">导出脚本文件</AppDropdownMenuItem>
                <AppDropdownMenuItem class="tsk-menu-danger" @select="deleteScript(script.id)">删除</AppDropdownMenuItem>
              </AppDropdownMenu>
            </td>
          </tr>
        </tbody>
      </table>
      <div v-if="scripts.length" class="tsk-foot">
        <span>共 {{ scripts.length }} 个脚本</span>
        <span v-if="searchQuery.trim()">· {{ visibleScripts.length }} 个匹配</span>
        <span class="tsk-spacer"></span>
        <span class="tsk-foot-hint">点行进入编辑 · 改动自动保存</span>
      </div>
    </div>
  </div>

  <!-- ==================== 编辑态（二级页） ==================== -->
  <div v-else-if="editingTask" class="tsk-editor-page">
    <div class="tsk-crumb">
      <button type="button" class="tsk-crumb-back" @click="returnToList">
        <IconApp name="chevron-down" class="icon-sm tsk-crumb-icon" />
        返回脚本
      </button>
      <span class="tsk-crumb-sep">/</span>
      <span class="tsk-crumb-here">{{ editingTask.name || editingTask.id || '新建脚本' }}</span>
    </div>

    <div class="tsk-editor-head">
      <h2 class="tsk-editor-title">{{ editingTask.name || editingTask.id || '新建脚本' }}</h2>
      <TaskSaveStatus :state="autosaveDisplayState" :gaps="draftGapsNow" :is-new="isNewDraft" @retry="retrySave" />
      <span class="tsk-spacer"></span>
      <button
        v-if="canRun"
        type="button"
        class="btn btn-sm"
        :disabled="runningIds.has(currentId)"
        title="立即运行一次这个脚本"
        @click="runScript(currentId)"
      >
        <IconApp :name="runningIds.has(currentId) ? 'refresh' : 'play'" class="icon-sm" :class="{ spin: runningIds.has(currentId) }" />
        {{ runningIds.has(currentId) ? '运行中…' : '运行' }}
      </button>
      <button v-if="canRun" type="button" class="btn btn-sm" :disabled="exportingIds.has(currentId)" title="导出脚本文件" @click="exportScript(currentId)">
        <IconApp name="download" class="icon-sm" />
        导出
      </button>
      <button v-if="canRun" type="button" class="btn btn-sm btn-danger" title="删除脚本" @click="deleteScript(currentId)">
        <IconApp name="trash" class="icon-sm" />
        删除
      </button>
      <!-- 新建草稿还没落盘：此时没有"运行/删除"可言，只能先导出草稿或直接放弃它 -->
      <button v-if="!canRun" type="button" class="btn btn-sm" :disabled="exportingIds.has(currentId)" title="导出当前草稿（磁盘上还没有这个脚本）" @click="exportScript(currentId)">
        <IconApp name="download" class="icon-sm" />
        导出
      </button>
      <button v-if="!canRun" type="button" class="btn btn-sm btn-danger" title="放弃这个还没保存的新建脚本" @click="deleteScript(currentId)">
        <IconApp name="trash" class="icon-sm" />
        放弃
      </button>
    </div>

    <div v-if="legacyMigrationId" class="tsk-gaps">
      <IconApp name="info" class="icon-sm" />
      <span>旧脚本「{{ legacyMigrationId }}.py」需要新 ID。填写合法 ID 并按回车保存后，原文件才会移除；新 ID 已存在时请换一个。</span>
    </div>

    <!-- 缺口提示：自动保存被缺口拦住时状态字已经改口，这里把"缺什么"说全 -->
    <div v-if="draftGapsNow.length" class="tsk-gaps">
      <IconApp name="alert-triangle" class="icon-sm" />
      <span>
        还缺 {{ draftGapsNow.join('、') }}，补齐前改动不会保存
        <template v-if="editingTask._isNew">（脚本 ID 就是文件名，也是「定时任务」引用它的值）</template>
      </span>
    </div>

    <div class="tsk-grid">
      <!-- 主列 -->
      <div class="tsk-main">
        <div class="card">
          <div class="card-header"><h3>基本信息</h3></div>
          <div class="card-body">
            <div class="form-row">
              <div class="form-group">
                <label for="script-id">脚本 ID</label>
                <input
                  id="script-id"
                  v-model.trim="editingTask.id"
                  type="text"
                  placeholder="my_script"
                  :disabled="!editingTask._isNew"
                  @blur="commitScriptId()"
                  @keyup.enter="commitScriptId()"
                />
                <span class="hint">
                  <!-- 允许字符写全：与 SCRIPT_ID_PATTERN / 后端 is_valid_task_id 同口径
                       （历史上这里写着"字母开头、只能用下划线"，比后端严，导致一类 ID 存不上） -->
                  <template v-if="editingTask._isNew">
                    1~64 位字母、数字、下划线或连字符；即文件名，回车或失焦后创建（输入途中不落盘），创建后不可修改
                  </template>
                  <template v-else>脚本文件名，创建后不可修改</template>
                </span>
              </div>
              <div class="form-group">
                <label for="script-name">名称</label>
                <input id="script-name" v-model="editingTask.name" type="text" placeholder="我的打卡脚本" />
              </div>
            </div>
            <div class="form-group">
              <label for="script-desc">描述</label>
              <input id="script-desc" v-model="editingTask.description" type="text" placeholder="脚本描述（可选）" />
              <span class="hint">名称与描述留空时按脚本 ID 显示</span>
            </div>
            <div class="form-group">
              <label for="script-binary">执行程序</label>
              <div class="binary-input-group">
                <CustomSelect v-model="editingTask.binary_path" :options="binaryOptions" trigger-id="script-binary" @change="onBinarySelectChange" />
                <input
                  v-if="editingTask.binary_path === '__custom__'"
                  v-model="editingTask._customBinary"
                  type="text"
                  aria-label="自定义执行程序路径"
                  placeholder="输入可执行文件的完整路径（.exe）"
                  class="mt-2"
                />
              </div>
              <span class="hint" v-if="editingTask.binary_path && editingTask.binary_path !== '__custom__'">
                当前: {{ editingTask.binary_path }}
              </span>
              <span class="hint" v-else>
                仅支持 shell / bat / python / exe 四类；Python 使用项目内解释器，需要其他解释器请包一层 bat / shell
              </span>
            </div>
          </div>
        </div>

        <div class="card">
          <div class="card-header">
            <h3>脚本内容</h3>
            <div class="card-actions">
              <button type="button" class="btn btn-sm" title="用示例脚本覆盖当前内容" @click="loadScriptTemplate">
                加载示例模板
              </button>
            </div>
          </div>
          <div class="card-body">
            <div class="form-group">
              <textarea
                id="script-content"
                v-model="editingTask.content"
                rows="18"
                class="script-editor"
                placeholder="#!/usr/bin/env python3&#10;from urllib.request import urlopen&#10;&#10;..."
              ></textarea>
              <span class="hint">
                stdout/stderr 在「立即运行」结果里就地显示（不进日志页），按退出码判定成败（0 = 成功）
              </span>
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
              :disabled="!canRun || runningIds.has(currentId)"
              :title="canRun ? '立即运行一次' : '先补上脚本 ID，脚本落盘后才能运行'"
              @click="runScript(currentId)"
            >
              <IconApp :name="runningIds.has(currentId) ? 'refresh' : 'play'" class="icon-sm" :class="{ spin: runningIds.has(currentId) }" />
              {{ runningIds.has(currentId) ? '运行中…' : '立即运行' }}
            </button>
            <p class="tsk-side-hint">「立即运行」不注入登录方案的 CAMPUS_* 凭据，也不做登录后网络验证；登录效果请在「方案」页测试。</p>
            <dl class="tsk-kv">
              <dt>调度</dt>
              <dd><span class="tsk-side-hint">在「定时任务」里引用本脚本才会自动执行</span></dd>
            </dl>
            <!-- 最近一次「立即运行」的结果：脚本输出不进日志页，不留下来就无处可查 -->
            <div
              v-if="lastRunResult && lastRunResult.id === currentId"
              class="history-item"
              :class="lastRunResult.result.success ? 'success' : 'failed'"
            >
              <div class="history-status">
                <IconApp :name="lastRunResult.result.success ? 'check-circle' : 'x-circle'" />
              </div>
              <div class="history-info">
                <div class="history-row">
                  <span class="history-time">退出码 {{ lastRunResult.result.exit_code }}</span>
                  <span class="history-duration">{{ lastRunResult.result.duration_ms }}ms</span>
                </div>
                <pre class="history-output">{{ lastRunResult.result.output || '（无输出）' }}</pre>
              </div>
            </div>
          </div>
        </div>

        <div class="card">
          <div class="card-header"><h3>快速上手</h3></div>
          <div class="card-body tsk-side-body">
            <p class="tsk-side-hint">
              脚本可作打卡、签到等辅助动作，也可作登录脚本：到「方案」把登录方式设为
              <strong>自定义脚本</strong>并选中本脚本，凭据以 <code>CAMPUS_*</code> 环境变量传入。
            </p>
            <p class="tsk-side-hint">
              登录成败按<strong>退出码</strong>判定：0 = 成功（程序仍会做网络验证），非 0 按方案重试。
            </p>
          </div>
        </div>
      </div>
    </div>
  </div>
</template>

<style scoped>
/* 面板专属样式：共享版式（列表页 / 表格 / 菜单 / 二级页 / 状态字 / 缺口条）在
   styles/pages/tasks.css 的 `tsk-*` 组里。
   脚本正文编辑器（`.script-editor`）、执行程序分组（`.binary-input-group`）与
   `.mt-2` 由 styles/pages/scripts.css 全局提供——曾在本组件 scoped 里再抄一份，
   两份 min-height / 焦点色取值不同（380 vs 400、accent vs purple），实际以加载顺序
   决定谁生效，属"改一处不生效"的典型，故删掉这里的副本。 */

/* 解释器徽标的视觉已收敛到全局 `.chip--dense` / `.chip--muted`（components/chip.css）：
   Python 是默认项故弱化显示，其余（自定义程序）按默认主色提示。 */


</style>
