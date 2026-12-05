<script lang="ts">
// 设置页切换路由会卸载面板，重新进入时等同一控制台发出的会话操作结束再读取。
let pendingSessionOperation: Promise<void> | null = null;
</script>

<script setup lang="ts">
// 全局持久会话。打开浏览器时使用当前方案的门户，停止时沿用启动时的方案。
import IconApp from "@/components/common/IconApp.vue";
import FieldHelp from "@/components/common/FieldHelp.vue";
import ToggleSwitch from "@/components/common/ToggleSwitch.vue";
import { computed, onMounted, ref } from "vue";
import { browserSessionApi, configSessionApi, profilesApi } from "@/api";
import { ApiError, extractApiError } from "@/api/client";
import { useToast } from "@/composables/useToast";
import type { PersistentBrowserSessionStatus } from "@/api/types";

defineOptions({ inheritAttrs: false });

const { toastOnly } = useToast();
const session = ref<PersistentBrowserSessionStatus | null>(null);
const loading = ref(true);
const saving = ref(false);

const ENABLE_HINT = "自动登录会复用浏览器保存的登录状态。门户仍需点击时，会回放已录制的点击。";
const HELP = "先打开浏览器，手动登录门户。若门户有「记住密码」，可以勾选。若回填后仍需点击登录，再用「录制登录点击」录一次。所有浏览器登录方案共用这份浏览器数据和录制。";

const phase = ref<"idle" | "starting" | "stopping">("idle");
const startingMode = ref<"click" | "browse">("browse");
const errorMsg = ref("");

const enabled = computed(() => session.value?.enabled ?? false);
const hasRecording = computed(() => (session.value?.recorded_count ?? 0) > 0);
const active = computed(() => session.value?.active_session ?? null);
const busy = computed(() => saving.value || loading.value || phase.value !== "idle" || active.value !== null);
const browsing = computed(() => phase.value === "idle" && active.value?.mode === "browse");

function trackOperation(operation: Promise<void>): void {
  const pending = operation.catch(() => {});
  pendingSessionOperation = pending;
  void pending.then(() => {
    if (pendingSessionOperation === pending) pendingSessionOperation = null;
  });
}

async function loadSession(): Promise<void> {
  loading.value = true;
  errorMsg.value = "";
  try {
    if (pendingSessionOperation) await pendingSessionOperation;
    session.value = await browserSessionApi.get();
  } catch (error) {
    errorMsg.value = extractApiError(error, "读取持久会话设置失败");
  } finally {
    loading.value = false;
  }
}

async function refreshAfterConflict(): Promise<void> {
  try {
    session.value = await browserSessionApi.get();
  } catch (error) {
    errorMsg.value = extractApiError(error, "读取当前会话状态失败");
  }
}

async function setEnabled(value: boolean): Promise<void> {
  if (busy.value || !session.value) return;
  saving.value = true;
  errorMsg.value = "";
  try {
    session.value = await browserSessionApi.setEnabled(value);
  } catch (error) {
    errorMsg.value = extractApiError(error, "保存持久会话开关失败");
  } finally {
    saving.value = false;
  }
}

onMounted(loadSession);

async function startSession(sessionMode: "click" | "browse"): Promise<void> {
  if (!session.value || busy.value) return;
  phase.value = "starting";
  startingMode.value = sessionMode;
  errorMsg.value = "";
  try {
    const { active_profile } = await profilesApi.list();
    const { session_id } = await configSessionApi.start(active_profile, sessionMode === "browse" ? { record: false } : { clickOnly: true });
    session.value.active_session = { profile_id: active_profile, session_id, mode: sessionMode };
  } catch (error) {
    if (error instanceof ApiError && error.status === 409) {
      if (sessionMode === "browse") {
        toastOnly(false, "配置会话进行中，请先关闭");
      } else {
        errorMsg.value = "已有配置会话进行中";
      }
      await refreshAfterConflict();
    } else {
      errorMsg.value = extractApiError(
        error,
        sessionMode === "browse" ? "打开浏览器失败" : "启动登录点击录制失败",
      );
    }
  } finally {
    phase.value = "idle";
  }
}

async function finishSession(): Promise<void> {
  const current = active.value;
  if (phase.value !== "idle" || current?.mode !== "click") return;
  phase.value = "stopping";
  errorMsg.value = "";
  try {
    const result = await configSessionApi.stop(current.profile_id, { sessionId: current.session_id });
    session.value = {
      enabled: result.persistent_session_enabled,
      recorded_count: result.recorded_count,
      active_session: null,
    };
  } catch (error) {
    errorMsg.value = extractApiError(error, "保存登录点击失败");
    if (error instanceof ApiError && error.status === 409) {
      await refreshAfterConflict();
    } else if (error instanceof ApiError && error.status === 400 && session.value) {
      // 浏览器已正常关闭，但没有登录点击可保存。
      session.value.active_session = null;
    }
  } finally {
    phase.value = "idle";
  }
}

async function abandonSession(errorFallback = "放弃录制失败"): Promise<void> {
  const current = active.value;
  if (!current || phase.value !== "idle") return;
  phase.value = "stopping";
  errorMsg.value = "";
  try {
    await configSessionApi.stop(current.profile_id, { discard: true, sessionId: current.session_id });
    if (session.value) session.value.active_session = null;
  } catch (error) {
    if (error instanceof ApiError && error.status === 409) {
      await refreshAfterConflict();
    } else {
      errorMsg.value = extractApiError(error, errorFallback);
    }
  } finally {
    phase.value = "idle";
  }
}

async function startClickRecording(): Promise<void> {
  if (browsing.value) await abandonSession("关闭浏览器失败");
  await startSession("click");
}
</script>

<template>
  <section class="settings-panel" data-testid="persistent-session">
    <div class="settings-card-header" v-bind="$attrs">
      <div class="session-title">
        <h2>持久会话（浏览器记住密码）</h2>
        <FieldHelp :text="HELP" />
      </div>
    </div>
    <div class="card-body">
      <div class="session-settings">
        <p v-if="loading" role="status">正在读取持久会话设置…</p>
        <button v-else-if="!session" type="button" class="btn btn-sm" @click="loadSession">重新加载</button>
        <template v-else>
          <ToggleSwitch
            :model-value="enabled"
            label="启用持久会话"
            :description="ENABLE_HINT"
            :disabled="busy"
            data-testid="session-toggle"
            @update:model-value="trackOperation(setEnabled($event))"
          />

          <div class="session-actions">
            <button
              type="button"
              class="btn btn-sm"
              data-testid="session-open"
              :disabled="busy"
              @click="trackOperation(startSession('browse'))"
            >
              <IconApp name="globe" class="icon-sm" />
              {{ phase === "starting" && startingMode === "browse" ? "正在打开浏览器…" : "打开浏览器" }}
            </button>
            <button
              type="button"
              class="btn btn-sm"
              data-testid="session-start"
              :disabled="busy && !browsing"
              @click="trackOperation(startClickRecording())"
            >
              <IconApp name="target" class="icon-sm" />
              {{ phase === "starting" && startingMode === "click" ? "正在打开浏览器…" : "录制登录点击" }}
            </button>
            <span v-if="hasRecording" class="session-count" data-testid="session-count">
              <IconApp name="check-circle" class="icon-sm" />
              已录制
            </span>
          </div>
          <p class="hint session-hint">先打开浏览器登录一次。若门户仍需手动点击登录，再单独录制一次点击。</p>

          <div
            v-if="active"
            class="session-banner"
            data-testid="session-banner"
            role="status"
          >
            <div class="session-banner-copy">
              <template v-if="active.mode === 'browse'">
                <strong>浏览器已打开</strong>
                <span>在浏览器中手动登录门户（勾选门户的记住密码），浏览器会保留登录状态。需要录制时，点「录制登录点击」会用同一份数据重新打开浏览器。</span>
              </template>
              <template v-else>
                <strong>正在录制登录点击</strong>
                <span>在浏览器里点一次登录，再回这里保存。录制只记录点击目标。</span>
              </template>
            </div>
            <div class="session-banner-actions">
              <button
                v-if="active.mode === 'browse'"
                type="button"
                class="btn btn-sm"
                data-testid="session-close"
                :disabled="phase === 'stopping'"
                @click="trackOperation(abandonSession('关闭浏览器失败'))"
              >
                {{ phase === "stopping" ? "正在关闭…" : "关闭浏览器" }}
              </button>
              <template v-else>
                <button
                  type="button"
                  class="btn btn-sm"
                  data-testid="session-abandon"
                  :disabled="phase === 'stopping'"
                  @click="trackOperation(abandonSession())"
                >
                  放弃
                </button>
                <button
                  type="button"
                  class="btn btn-sm btn-primary"
                  data-testid="session-finish"
                  :disabled="phase === 'stopping'"
                  @click="trackOperation(finishSession())"
                >
                  {{ phase === "stopping" ? "正在保存…" : "保存登录点击" }}
                </button>
              </template>
            </div>
          </div>
        </template>

        <p v-if="errorMsg" class="session-error" role="alert" data-testid="session-error">{{ errorMsg }}</p>
      </div>
    </div>
  </section>
</template>

<style scoped>
/* 分区私有布局（颜色/圆角等走全局 token，不在此复写共享类声明值） */

.session-title {
  display: flex;
  align-items: center;
  gap: var(--space-sm);
}

.session-settings {
  padding-block: var(--space-md);
}

/* 显示登录点击的保存状态。 */
.session-count {
  display: flex;
  align-items: center;
  gap: 6px;
  color: var(--success);
  font-size: var(--text-sm);
}

/* 动作行：与开关的间距对齐 */
.session-actions {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: var(--space-md);
  margin-top: var(--space-md);
}

.session-hint {
  margin-top: var(--space-sm);
}

/* 进行中横幅：指引文案与完成/放弃动作同行，窄屏折行 */
.session-banner {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: var(--space-md);
  margin-top: var(--space-md);
  padding: 12px 14px;
  border: 1px solid rgba(var(--accent-rgb), 0.22);
  border-radius: var(--radius-md);
  background: rgba(var(--accent-rgb), 0.06);
}

.session-banner-copy {
  display: flex;
  flex-direction: column;
  gap: 3px;
  min-width: 0;
  color: var(--text-secondary);
  font-size: var(--text-sm);
  line-height: 1.5;
}

.session-banner-copy strong {
  color: var(--text-primary);
  font-size: var(--text-md);
}

.session-banner-actions {
  display: flex;
  align-items: center;
  gap: var(--space-sm);
  flex-shrink: 0;
}

@media (max-width: 640px) {
  .session-banner {
    align-items: stretch;
    flex-direction: column;
  }
}

/* 就地错误：与全局 danger 语义同源，仅作排版 */
.session-error {
  margin: var(--space-sm) 0 0;
  color: var(--danger);
  font-size: var(--text-sm);
}
</style>
