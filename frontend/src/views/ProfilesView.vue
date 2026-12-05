<script setup lang="ts">
/** 认证方案页：方案列表与编辑器、重定向检测及活动方案切换 */
import IconApp from "@/components/common/IconApp.vue";
import EmptyState from "@/components/common/EmptyState.vue";
import ListLoadError from "@/components/common/ListLoadError.vue";
import FieldHelp from "@/components/common/FieldHelp.vue";
import LoginChannelField from "@/components/common/LoginChannelField.vue";
import ProxyBypassHelp from "@/components/common/ProxyBypassHelp.vue";
import NetworkEgressFields from "@/components/common/NetworkEgressFields.vue";
import { computed, onBeforeUnmount, onMounted, ref, watch } from "vue";
import { useRouter } from "vue-router";
import { useProfiles } from "@/composables/useProfiles";
import { useRedirectTest } from "@/composables/useRedirectTest";
import { useCarrierField } from "@/composables/useCarrierField";
import { useStatus } from "@/composables/useStatus";
import { CARRIER_OPTIONS, DEFAULT_TRIGGER_URL } from "@/utils/constants";
import {
  loginChannelHint,
  loginChannelIcon,
  loginChannelLabel,
  loginChannelShortLabel,
} from "@/utils/loginChannel";
import { downloadBlob, isProfileSharePayload, shareFileName, unwrapSharePayload } from "@/utils/file";
import Modal from "@/components/common/Modal.vue";
import CustomSelect from "@/components/common/CustomSelect.vue";
import type { SelectOption } from "@/components/common/CustomSelect.vue";
import type { NetworkDetectResult, ProfileSharePayload } from "@/api/types";
import { useToast } from "@/composables/useToast";
import { frontendLogger } from "@/utils/logger";

function wifiAccessHint(result: NetworkDetectResult): string {
  switch (result.wifi_location_access) {
    case "required":
      return result.can_request_wifi_access ? "读取 Wi‑Fi 名称需要 macOS 定位授权" : "请在 Mac 本机控制台授权读取 Wi‑Fi 名称";
    case "requested":
      return "请在 macOS 弹窗中授权，然后重新检测";
    case "denied":
      return "请在 macOS「隐私与安全性 → 定位服务」中允许认证喵，然后重新检测";
    default:
      return "未读取到 Wi‑Fi 名称";
  }
}

const p = useProfiles();
const { detectResult, editorDetectResult } = p;
const detectedProfileName = computed(() => {
  const result = detectResult.value;
  if (!result || result === "failed" || !result.matched_profile_id) return null;
  return result.matched_profile_name || result.matched_profile_id;
});
const { busy } = useStatus();
const redirectTest = useRedirectTest();
const { toastOnly } = useToast();
const editorRequests = new AbortController();
let explicitlyOpened = false;
onBeforeUnmount(() => editorRequests.abort());

/** 用草稿中的自定义触发地址（空值即内置默认）启动一次可见浏览器检测。 */
async function testRedirectForEditor(): Promise<void> {
  await redirectTest.testRedirect(p.editingProfile.value?.trigger_url ?? "", p.editingProfile.value?.network ?? undefined);
}

/**
 * 进入本页时自动展示**当前活跃方案**的编辑器。
 *
 * 「方案」是账号、认证地址与登录方式的唯一入口（原「设置 · 账号」已并入），
 * 因此进入这一页最高频的用途就是改当前方案的账号；若先落列表再找卡片点「编辑」，
 * 每个用户每次都要多两步。返回列表后不会再次自动打开（本函数只在挂载时跑一次），
 * 用户选择「返回方案列表」的意图会被尊重。
 *
 * 必须 `await fetchProfiles()` 之后再尝试：方案列表为空时活跃方案无从加载，
 * `openActiveProfileForEdit` 会（有意地）返回 false 并留在列表页——
 * 见该函数对「绝不退化成新建草稿」的说明。
 */
onMounted(async () => {
  await p.fetchProfiles();
  if (!explicitlyOpened && !editorRequests.signal.aborted && await p.openActiveProfileForEdit(editorRequests.signal)) {
    showEditor.value = true;
  }
});

// 编辑模式：true = 显示编辑器，false = 显示列表
const showEditor = ref(false);

const router = useRouter();

/**
 * 「配置HTTP 登录任务」入口：请求参数在任务页编辑（方案只引用一个任务 id），
 * 故此处只负责跳过去并把当前绑定的任务带上——任务页有该任务就直接打开它。
 */
function openHttpTaskConfig(): void {
  const taskId = p.editingProfile.value?.active_http_task?.trim();
  router.push({ name: "tasks-http", query: taskId ? { task: taskId } : {} });
}

/**
 * 「网络匹配」区折叠态：默认收起。
 *
 * 多数用户只有一个网络环境、用不到按网关/SSID 自动切换，展开会白占首屏。
 * 但**已配过匹配规则的方案必须默认展开**——收起会让人看不到自己设过的规则，
 * 以为丢了。故在打开编辑器时按草稿内容决定初值（见下 watch），而不是恒为 false。
 */
const matchExpanded = ref(false);

// 编辑器草稿出现/切换时重算折叠初值：有匹配规则就展开，否则收起。
// 只在"换了一份草稿"时重算——用户在同一次编辑里手动折叠后不受影响
// （否则任何字段改动都会把它弹回展开态，手动折叠形同虚设）。
watch(
  () => p.editingProfile.value,
  (profile) => {
    if (!profile) return;
    redirectTest.result.value = null;
    matchExpanded.value = Boolean(profile.gateway_ip?.trim() || profile.wifi_ssid?.trim());
  },
);

/** 折叠时的摘要：透出已配置的匹配规则，避免"看不见就以为没配" */
const matchSummary = computed(() => {
  const ep = p.editingProfile.value;
  if (!ep) return "";
  const parts: string[] = [];
  if (ep.gateway_ip?.trim()) parts.push(`网关 ${ep.gateway_ip.trim()}`);
  if (ep.wifi_ssid?.trim()) parts.push(`SSID ${ep.wifi_ssid.trim()}`);
  return parts.join(" · ");
});

const profileCarrier = computed<string>({
  get: () => p.editingProfile.value?.isp ?? "",
  set: (value) => {
    const profile = p.editingProfile.value;
    if (profile) profile.isp = value;
  },
});
const { showCustomCarrier, carrierSelection, customCarrierValue } = useCarrierField(profileCarrier);

async function openEditor(profileId: string | null) {
  explicitlyOpened = true;
  if (await p.showProfileEditor(profileId ?? undefined, editorRequests.signal)) showEditor.value = true;
}

async function closeEditor() {
  if (await p.closeProfileEditor()) showEditor.value = false;
}

async function saveAndClose() {
  // 保存成功才关闭编辑器；失败/校验拒绝时保持打开（数据仍在）
  const ok = await p.saveProfile();
  if (ok) showEditor.value = false;
}

/** 编辑器顶部的方案切换下拉：在编辑器内直接换方案，不必退回列表再进来 */
const editorProfileOptions = computed<SelectOption[]>(() =>
  Object.entries(p.profiles.value).map(([id, info]) => ({
    value: id,
    label: `${info.name || id}${id === p.activeProfileId.value ? "（当前使用）" : ""}`,
  })),
);

/**
 * 编辑器内切换方案。
 *
 * 复用 `openEditor` 的既有语义：`showProfileEditor` 内部先做 dirty 确认，
 * 用户取消时 `editingProfile` 保持原样（仍指向旧方案），下拉显示随之回退——
 * 这里不额外回写，避免出现「下拉已变、实际还在编旧方案」的不一致。
 */
async function switchEditingProfile(id: string): Promise<void> {
  await openEditor(id);
}

// carrierOptions → SelectOption[]
const carrierOptions: SelectOption[] = CARRIER_OPTIONS;
/**
 * 用户可见的唯一登录网址。
 *
 * 兼容旧配置：历史上 `trigger_url` 非空代表显式开启重定向，即使同时保存了
 * `auth_url` 也不会使用后者，因此这里显示为空。用户一旦填写固定网址，就清掉
 * 旧触发值，使“填写=直接使用、留空=浏览器跟随重定向”成为唯一可见规则。
 */
const loginUrl = computed<string>({
  get: () => {
    const ep = p.editingProfile.value;
    if (!ep) return "";
    if (ep.login_channel === "browser" && ep.trigger_url?.trim()) return "";
    return ep.auth_url ?? "";
  },
  set: (value) => {
    const ep = p.editingProfile.value;
    if (!ep) return;
    ep.auth_url = value;
    if (ep.login_channel === "browser" && value.trim()) ep.trigger_url = "";
  },
});

/** 浏览器渠道下登录网址留空即使用重定向，不再另设模式开关 */
const followsRedirect = computed(
  () => p.editingProfile.value?.login_channel === "browser" && !loginUrl.value.trim(),
);

// ---- 方案分享（导出 / 导入） ----

/** 导出：拉取分享载荷并触发浏览器下载（账号/密码已在后端剔除） */
async function exportProfile(id: string): Promise<void> {
  const payload = await p.exportProfile(id);
  if (!payload) return;
  const info = p.profiles.value[id];
  downloadBlob(
    JSON.stringify(payload, null, 2),
    shareFileName(info?.name ?? "", id),
    "application/json",
  );
  toastOnly(true, "方案已导出（未含账号与密码，导入后需重新填写）");
}

/** 导入确认弹窗：null = 未打开。导入前先展示内容，尤其是有凭据变换脚本时 */
const importPreview = ref<{
  payload: ProfileSharePayload;
  fileName: string;
} | null>(null);

/** 选择文件 → 解析 → 弹确认预览（不直接导入） */
async function pickImportFile(): Promise<void> {
  const picked = await p.readShareFile();
  if (!picked) return;
  if (!isProfileSharePayload(picked.payload)) {
    frontendLogger.warn("profiles", "导入文件缺少方案标记");
    toastOnly(false, "不是有效的方案分享文件（缺少 campus_auth_profile 标记）");
    return;
  }
  // 形状已由守卫确认（标记 + profile 对象）；细粒度字段校验交给后端，
  // 前端只按需读取，避免在此重复实现一套契约
  importPreview.value = {
    payload: picked.payload as unknown as ProfileSharePayload,
    fileName: picked.fileName,
  };
}

/** 导入预览里的方案体（兼容 data 信封包裹） */
const importProfileBody = computed(() => {
  const root = unwrapSharePayload(importPreview.value?.payload);
  return (root?.profile ?? null) as Record<string, unknown> | null;
});

/**
 * 预览里是否带**旧版**（v9 及以前）内联直连配置。
 *
 * v10 起HTTP 登录参数只存在于独立的HTTP 登录任务里，方案分享不再携带它们；旧文件里
 * 残留的这些字段会被后端忽略——包括会执行的凭据变换脚本，必须在预览里点名，
 * 否则用户会以为导入后直连可用（脚本也被静默丢弃）。
 */
const importLegacyHttpConfig = computed(() => {
  const body = importProfileBody.value;
  if (!body) return false;
  return [
    "http_url",
    "http_headers",
    "http_body",
    "http_success_pattern",
    "http_failure_pattern",
    "http_crypto_script",
  ].some((key) => typeof body[key] === "string" && String(body[key]).trim().length > 0);
});

/**
 * 导入预览：直连 / 脚本渠道的方案绑定的是**本机任务**，导出时按契约清空
 * （接收方多半没有同名任务），导入后必须自己去对应任务页重选一次。
 *
 * 不点名这一条，用户会导入完就直接点登录，拿到一句"未绑定…"的失败——而那次失败
 * 与"文件有问题"长得一样。返回的是要去的任务页名称（浏览器渠道为空串）。
 */
const importChannelTaskPage = computed(() => {
  const channel = String(importProfileBody.value?.login_channel ?? "");
  if (channel === "http") return "「任务 · HTTP 登录任务」";
  if (channel === "script") return "「任务 · 脚本」";
  return "";
});

const importing = ref(false);

/** 确认导入：交给后端分配 ID（冲突自动改名） */
async function confirmImport(): Promise<void> {
  if (!importPreview.value || importing.value) return;
  importing.value = true;
  try {
    const id = await p.importProfile(importPreview.value.payload);
    if (id) {
      toastOnly(true, `方案已导入：${id}（请补充账号与密码后再使用）`);
      importPreview.value = null;
    }
  } finally {
    importing.value = false;
  }
}
</script>

<template>
  <!-- profiles-page：页面差异类（gap:0，见 profiles.css 文件头）；page-in 为页面入场基元 -->
  <div class="page-content profiles-page page-in">
    <!-- ===== 编辑器模式 ===== -->
    <template v-if="showEditor && p.editingProfile.value">
      <div class="profiles-topbar profile-editor-topbar">
        <div class="profile-editor-topbar-left">
          <button class="btn btn-sm" type="button" @click="closeEditor" :disabled="p.profileSaving.value">
            <IconApp name="arrow-left" class="icon-sm" />
            返回方案列表
          </button>
          <h2>{{ p.editingProfile.value._isNew ? '新建方案' : '编辑方案' }}</h2>
        </div>
        <!-- 方案切换器：编辑中直接换方案，无需退回列表找卡片。新建草稿不显示 -->
        <CustomSelect
          v-if="!p.editingProfile.value._isNew"
          :model-value="p.editingProfile.value.id"
          :options="editorProfileOptions"
          :disabled="p.profileSaving.value"
          compact
          title="切换到其它方案"
          class="profile-editor-switch"
          @update:model-value="switchEditingProfile"
        />
        <span
          v-if="!p.editingProfile.value._isNew && p.editingProfile.value.id === p.activeProfileId.value"
          class="profile-badge active"
          title="自动登录使用这个方案的配置"
        >当前使用</span>
      </div>

      <div class="card profile-editor-card" :aria-busy="p.profileSaving.value || p.profileOpening.value">
        <div class="card-body profile-editor-body" :inert="p.profileSaving.value || p.profileOpening.value">
          <!-- 基本信息 -->
          <div class="editor-section">
            <div class="editor-section-label">基本信息</div>
            <div class="form-row">
              <div class="form-group">
                <label for="prof-id">方案 ID</label>
                <input id="prof-id" v-model="p.editingProfile.value.id" type="text" placeholder="dorm" :disabled="!p.editingProfile.value._isNew" />
                <span class="hint">字母、数字、下划线、连字符</span>
              </div>
              <div class="form-group">
                <label for="prof-name">方案名称</label>
                <input id="prof-name" v-model="p.editingProfile.value.name" type="text" placeholder="宿舍 WiFi" />
              </div>
            </div>
          </div>

          <!-- 网络匹配：默认折叠。多数用户只有一个网络环境、用不到按网关/SSID
               自动切换，展开会白占首屏；已填过匹配规则的方案默认展开，否则用户看不到
               自己配过什么。折叠状态放在本组件（不持久化）——它只是当次的查看偏好。 -->
          <div class="editor-section editor-collapse-section" :class="{ 'editor-collapsed': !matchExpanded }">
            <div
              class="editor-section-label editor-collapse-header"
              role="button"
              tabindex="0"
              :aria-expanded="matchExpanded"
              aria-controls="prof-network-match"
              @click="matchExpanded = !matchExpanded"
              @keydown.enter.self.prevent="matchExpanded = !matchExpanded"
              @keydown.space.self.prevent="matchExpanded = !matchExpanded"
            >
              网络匹配
              <!-- 这里曾是裸拷贝的 .field-help span（靠伪元素气泡）；收编进组件，
                   点击 ? 钉住说明不再误触发折叠头的展开/收起（组件内部 click.stop） -->
              <FieldHelp text="自动切换会核对已填写的规则。两项都填时网关 IP 和 Wi‑Fi 名称必须同时匹配，只填一项就只核对该项。" />
              <!-- 折叠时把已配置的值透出来，避免"看不见就以为没配" -->
              <span v-if="!matchExpanded && matchSummary" class="editor-collapse-summary">{{ matchSummary }}</span>
              <IconApp name="chevron-down" class="editor-collapse-chevron" />
            </div>
            <div v-show="matchExpanded" id="prof-network-match">
              <div class="editor-network-detect">
                <button type="button" class="btn btn-sm" @click="p.detectNetworkForEditor()" :disabled="busy.editorDetect">
                  <IconApp name="globe" class="icon-sm" />
                  {{ busy.editorDetect ? '检测中...' : '检测当前网络' }}
                </button>
                <span class="editor-detect-info" aria-live="polite">
                  <span v-if="editorDetectResult === 'failed'" class="editor-detect-tag muted">检测失败，请重试</span>
                  <template v-else-if="editorDetectResult">
                    <span v-if="editorDetectResult.gateway_ip" class="editor-detect-tag">
                      <span>网关 <code>{{ editorDetectResult.gateway_ip }}</code></span>
                      <span v-if="p.editingProfile.value.gateway_ip === editorDetectResult.gateway_ip">已填入</span>
                      <button v-else type="button" class="btn btn-link" @click="p.editingProfile.value.gateway_ip = editorDetectResult.gateway_ip">填入网关</button>
                    </span>
                    <span v-else class="editor-detect-tag muted">未读取到网关</span>
                    <span v-if="editorDetectResult.ssid" class="editor-detect-tag">
                      <span>Wi‑Fi <code>{{ editorDetectResult.ssid }}</code></span>
                      <span v-if="p.editingProfile.value.wifi_ssid === editorDetectResult.ssid">已填入</span>
                      <button v-else type="button" class="btn btn-link" @click="p.editingProfile.value.wifi_ssid = editorDetectResult.ssid">填入 Wi‑Fi 名称</button>
                    </span>
                    <span v-else class="editor-detect-tag muted">
                      <span>{{ wifiAccessHint(editorDetectResult) }}</span>
                      <button v-if="editorDetectResult.can_request_wifi_access"
                        type="button" class="btn btn-link" @click="p.detectNetworkForEditor(true)">授权读取 Wi‑Fi 名称</button>
                    </span>
                  </template>
                </span>
              </div>
              <div class="form-row">
                <div class="form-group">
                  <label for="prof-gateway">网关 IP</label>
                  <input id="prof-gateway" v-model.trim="p.editingProfile.value.gateway_ip" type="text" placeholder="选填，例如 192.168.1.1" />
                </div>
                <div class="form-group">
                  <label for="prof-ssid">Wi‑Fi 名称（SSID）</label>
                  <input id="prof-ssid" v-model.trim="p.editingProfile.value.wifi_ssid" type="text" placeholder="选填，可手动输入" />
                </div>
              </div>
            </div>
          </div>

          <!-- 账号凭证 -->
          <div class="editor-section">
            <div class="editor-section-label">账号凭证</div>
            <div class="profile-credentials-section">
              <div class="form-row">
                <div class="form-group">
                  <label for="prof-username">账号</label>
                  <input id="prof-username" v-model.trim="p.editingProfile.value.username" type="text" placeholder="学号 / 上网账号" />
                  <span v-if="p.editingProfile.value.login_channel === 'browser'" class="hint">启用持久会话时，账号密码可由浏览器保存。</span>
                  <span v-else class="hint">此登录方式需要填写账号。</span>
                </div>
                <div class="form-group">
                  <label for="prof-password">密码</label>
                  <!-- 后端不回传密码：占位与「清除」按钮都以编辑器持有的 has_password 为准。
                       清除不能靠清空输入框表达——PUT 的空串契约是「保留原密码」。 -->
                  <input id="prof-password" v-model="p.editingProfile.value.password" type="password"
                    :placeholder="p.editingProfile.value._clearPassword
                      ? '保存后将清除已保存密码'
                      : (p.editorHasPassword.value
                        ? '已保存，留空保留；输入新密码则更新'
                        : (p.editingProfile.value._isNew ? '可留空，稍后在方案里填写' : '未设置密码'))"
                    :disabled="p.editingProfile.value._clearPassword === true"
                    @focus="($event.target as HTMLInputElement).select()" />
                  <button v-if="p.editorHasPassword.value && !p.editingProfile.value._clearPassword"
                    type="button" class="btn btn-danger-ghost btn-sm" @click="p.requestClearPassword()">
                    清除已保存密码
                  </button>
                  <button v-else-if="p.editingProfile.value._clearPassword"
                    type="button" class="btn btn-secondary btn-sm" @click="p.cancelClearPassword()">
                    撤销清除
                  </button>
                  <span class="hint" v-if="p.editingProfile.value._clearPassword">保存后会清除本方案保存的密码。</span>
                  <span class="hint" v-else>密码加密保存于本机，不随方案导出。</span>
                </div>
              </div>
              <div class="form-row">
                <div class="form-group">
                  <label for="prof-carrier">运营商</label>
                  <CustomSelect v-model="carrierSelection" :options="carrierOptions" />
                </div>
                <div v-if="showCustomCarrier" class="form-group">
                  <label for="prof-carrier-custom">自定义运营商</label>
                  <input id="prof-carrier-custom" v-model.trim="customCarrierValue" type="text" placeholder="校园专网" />
                </div>
              </div>
            </div>
          </div>

          <!-- 认证设置 -->
          <div class="editor-section">
            <div class="editor-section-label">认证设置</div>
            <div v-if="p.editingProfile.value.login_channel === 'browser'" class="redirect-test-card">
              <div class="redirect-test-copy">
                <strong>先测试是否需要认证地址</strong>
                <span>请先退出校园网登录，再点击检测；检测使用下方“校园网出口”，与正式登录一致。TUN / DNS 排查说明也在下方。</span>
                <span
                  v-if="redirectTest.result.value"
                  class="redirect-test-result"
                  :class="redirectTest.result.value.status"
                >{{ redirectTest.result.value.message }}</span>
              </div>
              <button
                type="button"
                class="btn btn-secondary btn-sm"
                :disabled="redirectTest.testing.value"
                @click="testRedirectForEditor"
              >
                <IconApp name="globe" class="icon-sm" />
                {{ redirectTest.testing.value ? '检测中…' : '重定向检测' }}
              </button>
            </div>
            <div class="form-group">
              <label for="prof-auth-url">认证地址（可选）</label>
              <input id="prof-auth-url" v-model.trim="loginUrl" type="text" placeholder="重定向检测成功时无需填写；无法重定向时手动填写" />
              <span class="hint" v-if="p.editingProfile.value.login_channel === 'http'">HTTP 登录的请求地址在「HTTP 登录任务」里；这里是它的兜底来源——任务里留空认证地址时用这个，也用作抓取登录页的地址。</span>
              <span class="hint" v-else-if="p.editingProfile.value.login_channel === 'script'">脚本登录不看这个地址：它只作为环境变量 CAMPUS_AUTH_URL 传给登录脚本，脚本用不到就留空。</span>
              <span class="hint" v-else-if="followsRedirect">当前将打开默认触发地址并由浏览器跟随门户跳转；多数校园网无需填写。</span>
              <span class="hint" v-else>已填写时直接打开这个网址，不再经过重定向触发页。</span>
            </div>
            <NetworkEgressFields v-model="p.editingProfile.value.network" :script-channel="p.editingProfile.value.login_channel === 'script'" />
            <ProxyBypassHelp />
            <details v-if="followsRedirect" class="redirect-advanced">
              <summary>重定向高级设置</summary>
              <div class="form-group">
                <label for="prof-trigger-url">自定义触发地址（可选）</label>
                <input id="prof-trigger-url" v-model.trim="p.editingProfile.value.trigger_url" type="text" :placeholder="DEFAULT_TRIGGER_URL" />
                <span class="hint">留空默认使用 <code>{{ DEFAULT_TRIGGER_URL }}</code>。非特殊网络无需修改；必须使用明文 http 才能被未认证网关劫持。</span>
              </div>
            </details>
          </div>

          <!-- 登录方式：由 LoginChannelField 承载（渠道 + 该渠道用哪个任务 + 直连测试）；
               HTTP 登录的字段在「任务 · HTTP 登录任务」里编辑，此处只选择与验证 -->
          <div class="editor-section">
            <LoginChannelField
              v-if="p.editingProfile.value"
              v-model="p.editingProfile.value"
              :profile-id="p.editingProfile.value._isNew ? undefined : p.editingProfile.value.id"
              :username="p.editingProfile.value.username"
              :password="p.editingProfile.value.password"
              :auth-url="p.editingProfile.value.auth_url"
              show-guide
              @open-guide="openHttpTaskConfig"
            />
          </div>

        </div>
        <div class="card-footer">
          <button class="btn btn-secondary" type="button" @click="closeEditor" :disabled="p.profileSaving.value">取消</button>
          <button class="btn btn-primary" type="button" @click="saveAndClose" :disabled="p.profileSaving.value || p.profileOpening.value">
            {{ p.profileSaving.value ? '保存中…' : '保存方案' }}
          </button>
        </div>
      </div>
    </template>

    <!-- ===== 列表模式 ===== -->
    <template v-else>
      <div class="profiles-topbar card">
        <div class="profiles-topbar-left">
          <div class="profiles-status-icon" :class="p.autoSwitch.value ? 'on' : 'off'">
            <IconApp name="wifi" />
          </div>
          <div class="profiles-topbar-info">
            <h2>配置方案</h2>
            <p>{{ p.autoSwitch.value ? '自动切换已开启' : '自动切换已关闭' }} · {{ Object.keys(p.profiles.value).length }} 个方案</p>
          </div>
        </div>
        <div class="profiles-topbar-actions">
          <!-- 此处原写作 `toggle compact`：`.compact` 只在 custom-select.css 里定义，
               对 .toggle 完全无效（是"幽灵修饰类"），故去掉，避免让人以为存在紧凑变体。 -->
          <label class="toggle" title="开启后按方案设置的网关 IP 或 Wi‑Fi 名称自动切换">
            <input type="checkbox" :checked="p.autoSwitch.value" :disabled="!p.profilesLoaded.value" @change="p.toggleAutoSwitch()" />
            <span class="toggle-slider"></span>
            <span class="toggle-label">自动切换</span>
          </label>
          <button class="btn btn-sm" @click="p.detectNetwork()" :disabled="busy.detect" title="检测当前网络环境">
            <IconApp name="globe" class="icon-sm" />
            {{ busy.detect ? '检测中...' : '检测网络' }}
          </button>
          <button class="btn btn-sm" @click="pickImportFile" :disabled="!p.profilesLoaded.value || p.profileImporting.value" title="从分享文件导入方案（不含账号密码，需导入后自行填写）">
            <IconApp name="upload" class="icon-sm" />
            导入方案
          </button>
          <button class="btn btn-sm btn-primary" :disabled="!p.profilesLoaded.value" @click="openEditor(null)">
            <IconApp name="plus" class="icon-sm" />
            新建方案
          </button>
        </div>
      </div>

      <!-- 检测结果 -->
      <div v-if="detectResult" class="detect-banner card" :class="detectedProfileName ? 'matched' : 'unmatched'">
        <div class="detect-banner-icon">
          <IconApp :name="detectedProfileName ? 'check-circle' : 'info'" />
        </div>
        <div class="detect-banner-info" role="status">
          <template v-if="detectResult === 'failed'">
            <strong>网络检测失败</strong>
            <span class="detect-details">请重新检测当前网络。</span>
          </template>
          <template v-else>
            <strong v-if="detectedProfileName">匹配方案：{{ detectedProfileName }}</strong>
            <strong v-else-if="detectResult.gateway_ip || detectResult.ssid">未匹配到任何方案</strong>
            <strong v-else>未读取到网络信息</strong>
            <span class="detect-details">
              <span>{{ detectResult.gateway_ip ? `网关 ${detectResult.gateway_ip}` : '未读取到网关' }}</span>
              <span v-if="detectResult.ssid"> · Wi‑Fi {{ detectResult.ssid }}</span>
              <span v-else> · {{ wifiAccessHint(detectResult) }}</span>
              <button v-if="detectResult.can_request_wifi_access" type="button" class="btn btn-link"
                @click="p.detectNetwork(true)">授权读取 Wi‑Fi 名称</button>
            </span>
          </template>
        </div>
        <button class="btn btn-icon-only btn-sm" @click="detectResult = null" title="关闭" aria-label="关闭">
          <IconApp name="close" class="icon-sm" />
        </button>
      </div>

      <ListLoadError
        v-if="p.profilesLoadFailed.value"
        title="配置方案加载失败"
        :cached="p.profilesLoaded.value"
        :loading="p.profilesLoading.value"
        @retry="p.fetchProfiles(true)"
      />
      <div v-if="!p.profilesLoaded.value && !p.profilesLoadFailed.value" class="card">
        <div class="loading-state"><div class="spinner"></div><p>正在加载方案…</p></div>
      </div>

      <!-- 空状态：EmptyState base 组件（样式仍出自全局 .empty-state，misc.css） -->
      <div v-else-if="p.profilesLoaded.value && !Object.keys(p.profiles.value).length" class="card">
        <EmptyState
          icon="wifi"
          :stroke-width="1.5"
          title="暂无配置方案"
          description="为不同网络环境创建独立的认证配置"
        >
          <button class="btn btn-sm btn-primary" @click="openEditor(null)">创建第一个方案</button>
        </EmptyState>
      </div>

      <!-- 方案列表 -->
      <div v-else-if="p.profilesLoaded.value" class="profiles-list">
        <div v-for="(info, pid) in p.profiles.value" :key="pid" class="profile-card" :class="{ active: p.activeProfileId.value === pid }">
          <!-- role=button + 键盘激活：卡片主体内部只有展示性 span（操作按钮在
               卡片底部独立容器），可安全承载交互语义；autoSwitch 关闭时置
               aria-disabled 与既有视觉禁用态对齐 -->
          <div
            class="profile-card-main"
            role="button"
            tabindex="0"
            :aria-disabled="p.autoSwitch.value"
            @click="!p.autoSwitch.value && p.setActiveProfile(pid)"
            @keydown.enter.prevent="!p.autoSwitch.value && p.setActiveProfile(pid)"
            @keydown.space.prevent="!p.autoSwitch.value && p.setActiveProfile(pid)"
            :class="{ disabled: p.autoSwitch.value && p.activeProfileId.value !== pid }"
          >
            <div class="profile-card-header">
              <div class="profile-card-title">
                <span class="profile-card-name">{{ info.name || pid }}</span>
                <span v-if="p.activeProfileId.value === pid" class="profile-badge active">当前</span>
              </div>
              <span class="profile-card-id">{{ pid }}</span>
            </div>
            <div class="profile-card-meta">
              <span v-if="info.gateway_ip" class="profile-tag">
                <IconApp name="server" class="icon-sm" />
                {{ info.gateway_ip }}
              </span>
              <span v-if="info.wifi_ssid" class="profile-tag">
                <IconApp name="wifi" class="icon-sm" />
                {{ info.wifi_ssid }}
              </span>
              <span v-if="!info.gateway_ip && !info.wifi_ssid" class="profile-tag">
                <IconApp name="x-circle" class="icon-sm" />
                无匹配规则
              </span>
              <span class="profile-tag" :title="loginChannelHint(info.login_channel)">
                <IconApp :name="loginChannelIcon(info.login_channel)" class="icon-sm" />
                {{ loginChannelShortLabel(info.login_channel) }}
              </span>
            </div>
          </div>
          <div class="profile-card-actions" @click.stop>
            <button class="btn btn-xs" @click="p.setActiveProfile(pid)"
              :disabled="p.activeProfileId.value === pid || p.autoSwitch.value"
              :title="p.autoSwitch.value ? '自动切换已开启，无法手动切换' : ''">
              {{ p.activeProfileId.value === pid ? '使用中' : (p.autoSwitch.value ? '自动' : '切换') }}
            </button>
            <button class="btn btn-xs" @click="openEditor(pid)">编辑</button>
            <button class="btn btn-xs" @click="exportProfile(pid)" title="导出为分享文件（不含账号与密码）">导出</button>
            <button class="btn btn-xs btn-danger" @click="p.deleteProfile(pid)" :disabled="pid === 'default'">删除</button>
          </div>
        </div>
      </div>

      <details class="profiles-guide card">
        <summary>多网络自动切换</summary>
        <div class="profiles-guide-intro">
          <p>配置方案适用于<strong>在多个网络环境间切换</strong>的用户。每个方案可独立配置账号、认证地址和匹配规则。</p>
        </div>
        <div class="profiles-guide-steps">
          <div class="guide-step"><span class="guide-step-num">1</span><div class="guide-step-content"><strong>创建方案</strong><p>为不同网络分别创建配置方案</p></div></div>
          <div class="guide-step-divider"></div>
          <div class="guide-step"><span class="guide-step-num">2</span><div class="guide-step-content"><strong>设置匹配规则</strong><p>填写网关 IP 或 WiFi 名称，系统自动识别</p></div></div>
          <div class="guide-step-divider"></div>
          <div class="guide-step"><span class="guide-step-num">3</span><div class="guide-step-content"><strong>开启自动切换</strong><p>开启自动切换后，连接新网络时自动应用对应方案</p></div></div>
        </div>
      </details>
    </template>

    <!-- 导入确认：先展示将导入的内容（含脚本原文）再落盘 -->
    <Modal
      :open="!!importPreview"
      title="导入配置方案"
      @close="importPreview = null"
    >
      <div v-if="importPreview">
        <p class="import-subtitle">将从此文件导入方案</p>
        <div class="import-file-name">{{ importPreview.fileName }}</div>

        <div v-if="importProfileBody" class="import-summary">
          <span class="import-summary-name">{{ importProfileBody.name || '（未命名）' }}</span>
          <span class="import-summary-meta">
            {{ loginChannelLabel(String(importProfileBody.login_channel ?? "")) }}
            <template v-if="importProfileBody.login_channel !== 'browser'">（免 Python 与浏览器）</template>
            <template v-if="importProfileBody.wifi_ssid"> · WiFi {{ importProfileBody.wifi_ssid }}</template>
            <template v-if="importProfileBody.gateway_ip"> · 网关 {{ importProfileBody.gateway_ip }}</template>
          </span>
        </div>

        <div class="import-hint-box">
          导入后账号与密码为空，需要你填写自己的。方案名重复时会自动改名，不会覆盖已有方案。
        </div>

        <!-- 旧版分享文件里的直连配置不会被导入（含会被执行的脚本），必须点名 -->
        <div v-if="importLegacyHttpConfig" class="import-script-warn">
          <strong>该分享文件来自旧版本，其中的HTTP 登录配置不会被导入</strong>
          <span class="hint">
            直连参数（含凭据变换脚本）现在是独立的「HTTP 登录任务」，不再随方案分享。导入后请到「任务 · HTTP 登录任务」新建或从任务仓库导入，再在方案里选中它。
          </span>
        </div>

        <!-- 直连 / 脚本渠道绑定的任务不随方案分享，导入后得自己重选一次 -->
        <div v-else-if="importChannelTaskPage" class="import-script-warn">
          <strong>该方案用的是{{ loginChannelLabel(String(importProfileBody?.login_channel ?? "")) }}渠道，任务绑定不随方案分享</strong>
          <span class="hint">
            绑定的是本机任务（别人机器上多半没有同名任务），导出时已清空。导入后请到
            {{ importChannelTaskPage }} 新建或从任务仓库导入对应的任务，再在方案里选中它——未选中前这个方案的登录会直接失败。
          </span>
        </div>
      </div>

      <template #footer>
        <button class="btn btn-ghost btn-sm" @click="importPreview = null" :disabled="importing">取消</button>
        <button class="btn btn-primary btn-sm" @click="confirmImport" :disabled="importing">
          {{ importing ? '导入中...' : '确认导入' }}
        </button>
      </template>
    </Modal>
  </div>
</template>
