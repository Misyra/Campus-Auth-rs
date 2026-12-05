<script setup lang="ts">
/**
 * 设置 · 推送通道面板（chromeless 整面板槽位）：通道增删改与测试发送。
 *
 * 通道模型为可辨识联合（type 判别）：下拉切换 type 即地重建该通道为对应变体
 * （保留 id/名称/启用/超时，其余字段落新类型默认值），字段表单随类型切换。
 * 「测试发送」就地显示三分支结果（发送中 / 成功 / 失败摘要，错误已脱敏）。
 * 所有改动只写本地 config 草稿，经页面统一「保存」落盘（后端校验兜底）。
 * 卡头标题含动态计数（n/10），整面板自绘 chrome。
 */
import CustomSelect from "@/components/common/CustomSelect.vue";
import EmptyState from "@/components/common/EmptyState.vue";
import IconApp from "@/components/common/IconApp.vue";
import type {
  NotificationChannelConfig,
  NotificationChannelType,
  NotificationHeader,
  WebhookChannelConfig,
} from "@/api/types";
import { ref, computed, shallowReactive } from "vue";
import { useConfig } from "@/composables/useConfig";
import { useToast } from "@/composables/useToast";
import { notificationApi } from "@/api";
import { extractApiError } from "@/api/client";
import type { SelectOption } from "@/components/common/CustomSelect.vue";

const config = useConfig();
const { toastOnly } = useToast();

const notification = computed(() => config.config.notification);

// ===== 通道类型 =====

const CHANNEL_TYPE_OPTIONS: SelectOption[] = [
  { value: "webhook", label: "Webhook" },
  { value: "bark", label: "Bark" },
  { value: "serverchan", label: "Server酱" },
  { value: "telegram", label: "Telegram" },
  { value: "os", label: "系统通知" },
];

const TYPE_LABELS: Record<NotificationChannelType, string> = {
  webhook: "Webhook",
  bark: "Bark",
  serverchan: "Server酱",
  telegram: "Telegram",
  os: "系统通知",
};

function typeLabel(type: NotificationChannelType): string {
  return TYPE_LABELS[type] ?? type;
}

const MAX_CHANNELS = 10;

/** 通道 id 生成：时间戳 + 随机后缀，仅用于前端配对与结果回填（后端唯一性校验兜底） */
function nextChannelId(): string {
  return `ch-${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 6)}`;
}

/** 新通道默认值：按类型给出最小可用草稿（超时 10s 与后端默认一致） */
function makeChannel(type: NotificationChannelType): NotificationChannelConfig {
  const base = { id: nextChannelId(), name: "", enabled: true, timeout_seconds: 10 };
  switch (type) {
    case "webhook":
      return { type: "webhook", ...base, url: "", headers: [], body_template: "" };
    case "bark":
      return { type: "bark", ...base, server: "", device_key: "" };
    case "serverchan":
      return { type: "serverchan", ...base, send_key: "" };
    case "telegram":
      return { type: "telegram", ...base, bot_token: "", chat_id: "" };
    case "os":
      // 系统通知无凭据字段，公共字段即全部表单
      return { type: "os", ...base };
  }
}

const addType = ref<NotificationChannelType>("webhook");

/** 模板占位符由后端渲染，保留可直接复制的形式。 */
const TEMPLATE_VARIABLES = ["{{event_type}}", "{{summary}}", "{{profile}}", "{{time}}", "{{detail}}"];

function addChannel(): void {
  if (notification.value.channels.length >= MAX_CHANNELS) {
    toastOnly(false, `推送通道最多 ${MAX_CHANNELS} 个`);
    return;
  }
  notification.value.channels.push(makeChannel(addType.value));
}

/** 类型下拉切换：就地重建为对应变体（保留公共字段，其余落新类型默认值） */
function changeChannelType(channel: NotificationChannelConfig, type: string): void {
  if (type === channel.type) return;
  const rebuilt = makeChannel(type as NotificationChannelType);
  rebuilt.id = channel.id;
  rebuilt.name = channel.name;
  rebuilt.enabled = channel.enabled;
  // os 通道的 timeout_seconds 可选（后端 serde default 缺省 10），缺省落 10
  rebuilt.timeout_seconds = channel.timeout_seconds ?? 10;
  const index = notification.value.channels.indexOf(channel);
  if (index >= 0) notification.value.channels.splice(index, 1, rebuilt);
  if (!isTesting(rebuilt.id)) testRuns.delete(rebuilt.id);
}

function removeChannel(id: string): void {
  const index = notification.value.channels.findIndex((c) => c.id === id);
  if (index >= 0) notification.value.channels.splice(index, 1);
  testRuns.delete(id);
}

// ===== webhook 自定义请求头 =====

function addHeader(channel: WebhookChannelConfig): void {
  channel.headers.push({ name: "", value: "" } satisfies NotificationHeader);
}

function removeHeader(channel: WebhookChannelConfig, index: number): void {
  channel.headers.splice(index, 1);
}

// ===== 测试发送 =====

type TestState = { status: "testing" } | { status: "success" } | { status: "fail"; message: string };
const testRuns = shallowReactive(new Map<string, { snapshot: string; state: TestState }>());

// 只有和当前草稿一致的回执才可用于确认这份配置。
const currentTestStates = computed(() => {
  const states = new Map<string, TestState>();
  for (const channel of notification.value.channels) {
    const run = testRuns.get(channel.id);
    if (run && run.snapshot === JSON.stringify(channel)) states.set(channel.id, run.state);
  }
  return states;
});

function isTesting(id: string): boolean {
  return testRuns.get(id)?.state.status === "testing";
}

/** 失败分支的错误摘要（模板表达式不写复杂类型断言，收进函数） */
function failMessageOf(id: string): string {
  const state = currentTestStates.value.get(id);
  return state && state.status === "fail" ? state.message : "";
}

async function testChannel(channel: NotificationChannelConfig): Promise<void> {
  const id = channel.id;
  if (isTesting(id)) return;
  const snapshot = JSON.stringify(channel);
  const run = { snapshot, state: { status: "testing" } as const };
  testRuns.set(id, run);
  let state: TestState;
  try {
    const data = await notificationApi.test({ channels: [JSON.parse(snapshot) as NotificationChannelConfig] });
    const result = data.results[0];
    state = result?.success
      ? { status: "success" }
      : { status: "fail", message: result?.error || "发送失败，请检查通道配置" };
  } catch (error) {
    state = { status: "fail", message: extractApiError(error, "测试发送失败") };
  }
  if (testRuns.get(id) !== run) return;
  if (currentTestStates.value.has(id)) testRuns.set(id, { snapshot, state });
  else testRuns.delete(id);
}
</script>

<template>
  <section class="settings-panel">
    <div class="settings-card-header notif-panel-heading">
      <h2>推送通道 <span class="notif-channel-count">{{ notification.channels.length }}/{{ MAX_CHANNELS }}</span></h2>
      <div class="notif-add-row">
        <CustomSelect
          v-model="addType"
          :options="CHANNEL_TYPE_OPTIONS"
          aria-label="要添加的通道类型"
        />
        <button type="button" class="btn btn-sm btn-primary" @click="addChannel">
          <IconApp name="plus" class="icon-sm" />
          添加通道
        </button>
      </div>
    </div>
    <p class="hint notif-channel-lead">改动在右下角保存后生效。密钥以明文保存在本机配置中。</p>
    <div class="notif-channel-list">
      <EmptyState v-if="!notification.channels.length" class="card" icon="bell" title="暂无推送通道" small />
      <div
        v-for="(channel, index) in notification.channels"
        :key="channel.id"
        class="card notif-channel-card"
      >
        <div class="notif-channel-header">
          <div class="notif-channel-fields">
            <CustomSelect
              :model-value="channel.type"
              :options="CHANNEL_TYPE_OPTIONS"
              :aria-label="`通道 ${index + 1} 类型`"
              @update:model-value="(value: string) => changeChannelType(channel, value)"
            />
            <div class="form-group form-group--flush">
              <input
                v-model="channel.name"
                type="text"
                placeholder="通道名称（可选）"
                :aria-label="`通道 ${index + 1} 名称`"
              />
            </div>
          </div>
          <div class="notif-channel-actions">
            <label class="toggle notif-channel-switch">
              <span aria-hidden="true">启用</span>
              <input
                v-model="channel.enabled"
                type="checkbox"
                role="switch"
                :aria-checked="channel.enabled"
              />
              <span class="toggle-slider"></span>
              <span class="sr-only">启用通道 {{ channel.name || typeLabel(channel.type) }}</span>
            </label>
            <button
              type="button"
              class="btn btn-sm btn-secondary"
              :disabled="isTesting(channel.id)"
              @click="testChannel(channel)"
            >
              测试发送
            </button>
            <button
              type="button"
              class="btn btn-sm btn-danger btn-icon-only"
              :aria-label="`删除通道 ${channel.name || typeLabel(channel.type)}`"
              title="删除通道"
              @click="removeChannel(channel.id)"
            >
              <IconApp name="trash" />
              <span class="sr-only">删除</span>
            </button>
          </div>
        </div>

        <!-- 测试结果三分支：发送中 / 成功 / 失败摘要 -->
        <p
          v-if="isTesting(channel.id)"
          class="hint notif-test-result"
          role="status"
        >
          {{ !currentTestStates.has(channel.id) ? "上一份配置的测试仍在发送…" :
            channel.type === "os" ? "正在发送系统通知。如出现授权提示，请选择允许。" : "正在发送测试消息…" }}
        </p>
        <p
          v-else-if="currentTestStates.get(channel.id)?.status === 'success'"
          class="hint notif-test-result notif-test-result--ok"
          role="status"
        >
          {{ channel.type === "os" ? "系统已接收测试通知，请查看通知中心。" : "测试消息已发送，请到接收端确认。" }}
        </p>
        <p
          v-else-if="currentTestStates.get(channel.id)?.status === 'fail'"
          class="hint notif-test-result notif-test-result--fail"
          role="alert"
        >
          发送失败：{{ failMessageOf(channel.id) }}
        </p>

        <div class="notif-channel-body">
          <div class="notif-field-grid form-group form-group--flush">
            <template v-if="channel.type === 'webhook'">
              <label :for="`notif-url-${channel.id}`">目标地址</label>
              <input
                :id="`notif-url-${channel.id}`"
                v-model="channel.url"
                type="text"
                placeholder="https://example.com/hook"
                autocomplete="off"
              />
            </template>
            <template v-else-if="channel.type === 'bark'">
              <label :for="`notif-server-${channel.id}`">服务器</label>
              <input
                :id="`notif-server-${channel.id}`"
                v-model="channel.server"
                type="text"
                placeholder="https://api.day.app（官方，可留空）"
                autocomplete="off"
              />
              <label :for="`notif-key-${channel.id}`">Device Key</label>
              <input
                :id="`notif-key-${channel.id}`"
                v-model="channel.device_key"
                type="text"
                placeholder="Bark App 显示的设备 Key"
                autocomplete="off"
              />
            </template>
            <template v-else-if="channel.type === 'serverchan'">
              <label :for="`notif-sendkey-${channel.id}`">SendKey</label>
              <input
                :id="`notif-sendkey-${channel.id}`"
                v-model="channel.send_key"
                type="text"
                placeholder="sct 开头的 SendKey（sct.ftqq.com 获取）"
                autocomplete="off"
              />
            </template>
            <template v-else-if="channel.type === 'telegram'">
              <label :for="`notif-token-${channel.id}`">Bot Token</label>
              <input
                :id="`notif-token-${channel.id}`"
                v-model="channel.bot_token"
                type="text"
                placeholder="@BotFather 下发的 Token"
                autocomplete="off"
              />
              <label :for="`notif-chat-${channel.id}`">Chat ID</label>
              <input
                :id="`notif-chat-${channel.id}`"
                v-model="channel.chat_id"
                type="text"
                placeholder="数字 ID 或 @频道名"
                autocomplete="off"
              />
            </template>
            <label :for="`notif-timeout-${channel.id}`">超时（秒）</label>
            <input
              :id="`notif-timeout-${channel.id}`"
              v-model.number="channel.timeout_seconds"
              type="number"
              min="1"
              max="60"
            />
          </div>

          <template v-if="channel.type === 'webhook'">
            <div class="notif-headers">
              <div class="notif-headers-toolbar">
                <h3>请求头</h3>
                <button
                  type="button"
                  class="btn btn-sm btn-secondary"
                  :disabled="channel.headers.length >= 16"
                  @click="addHeader(channel)"
                >
                  <IconApp name="plus" class="icon-sm" />
                  添加请求头
                </button>
              </div>
              <div
                v-for="(header, headerIndex) in channel.headers"
                :key="headerIndex"
                class="notif-header-row form-group form-group--flush"
              >
                <input
                  v-model="header.name"
                  type="text"
                  placeholder="名称，如 Authorization"
                  :aria-label="`通道 ${index + 1} 请求头 ${headerIndex + 1} 名称`"
                  autocomplete="off"
                />
                <input
                  v-model="header.value"
                  type="text"
                  placeholder="值"
                  :aria-label="`通道 ${index + 1} 请求头 ${headerIndex + 1} 值`"
                  autocomplete="off"
                />
                <button
                  type="button"
                  class="btn btn-sm btn-danger btn-icon-only"
                  :aria-label="`删除请求头 ${headerIndex + 1}`"
                  title="删除请求头"
                  @click="removeHeader(channel, headerIndex)"
                >
                  <IconApp name="trash" />
                  <span class="sr-only">删除</span>
                </button>
              </div>
            </div>
            <div class="notif-template form-group form-group--flush">
              <label :for="`notif-template-${channel.id}`">JSON 模板</label>
              <textarea
                :id="`notif-template-${channel.id}`"
                v-model="channel.body_template"
                class="textarea--mono"
                rows="4"
                placeholder='{"title": "{{summary}}", "body": "{{detail}}"}'
                :aria-describedby="`notif-template-help-${channel.id}`"
              ></textarea>
              <div :id="`notif-template-help-${channel.id}`" class="hint notif-template-help">
                <p>留空使用默认模板。占位符填在字符串值内，保存时会校验 JSON。</p>
                <ul class="notif-template-variables" aria-label="可用占位符">
                  <li v-for="variable in TEMPLATE_VARIABLES" :key="variable"><code>{{ variable }}</code></li>
                </ul>
              </div>
            </div>
          </template>
        </div>
      </div>

    </div>
  </section>
</template>
