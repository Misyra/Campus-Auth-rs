<script setup lang="ts">
/**
 * 设置页由顶部导航切换分区。已访问的分区保留面板状态，当前分区参与页面布局。
 * 分区经 URL hash 深链直达，顶栏搜索仍按完整 schema 匹配。
 */
import IconApp from "@/components/common/IconApp.vue";
import SchemaRow from "@/views/settings/SchemaRow.vue";
import { computed, nextTick, onBeforeUnmount, onMounted, reactive, ref, watch } from "vue";
import { onBeforeRouteLeave, useRoute, useRouter } from "vue-router";
import { useConfig } from "@/composables/useConfig";
import { useStatus } from "@/composables/useStatus";
import { useSettingsNavigation } from "@/composables/useSettingsNavigation";
import { useSettingsSearch } from "@/composables/useSettingsSearch";
import { SETTINGS_SECTIONS } from "@/views/settings/schema";
import { SETTINGS_PANEL_SLOTS } from "@/views/settings/panels";
import {
  applySettingsSearch,
  normalizeSettingsQuery,
  searchSettings,
  SETTINGS_SEARCH_HIT_CLASS,
  SETTINGS_SEARCH_PANEL_HIT_CLASS,
} from "@/utils/settingsSearch";

const route = useRoute();
const router = useRouter();
const config = useConfig();
const { busy } = useStatus();

const tabsNav = ref<HTMLElement | null>(null);
const settingsForm = ref<HTMLElement | null>(null);
const sections = SETTINGS_SECTIONS;
const { query: searchQuery } = useSettingsSearch();
const { sectionRequest } = useSettingsNavigation();

const searching = computed(() => normalizeSettingsQuery(searchQuery.value) !== "");
const searchSection = ref<string | null>(null);
const searchResult = computed(() => searchSettings(sections, searchQuery.value));
const searchEmpty = computed(() => searchResult.value.matchedSections === 0);
const selectedSection = computed(() => {
  const id = route.hash.slice(1);
  return sections.find((section) => section.id === id)?.id ?? sections[0]?.id ?? "";
});

const activeSection = computed(() => {
  const hidden = searchResult.value.hiddenSectionIds;
  if (searching.value && searchSection.value && !hidden.has(searchSection.value)) return searchSection.value;
  if (!hidden.has(selectedSection.value)) return selectedSection.value;
  return sections.find((section) => !hidden.has(section.id))?.id ?? "";
});

const visitedSections = reactive(new Set<string>());
watch(activeSection, (id) => {
  if (id) visitedSections.add(id);
}, { immediate: true });

function syncSection(): void {
  const nav = tabsNav.value;
  const tab = nav?.querySelector<HTMLElement>(".settings-tab.active");
  // 横向滚动分区导航，避免影响正文位置。
  if (tab && nav && nav.scrollWidth > nav.clientWidth) {
    nav.scrollLeft = tab.offsetLeft + (tab.offsetWidth - nav.clientWidth) / 2;
  }

  const form = settingsForm.value;
  if (!form) return;
  applySettingsSearch(form, searchResult.value);
  const section = form.querySelector(`#settings-section-${activeSection.value}`);
  const hit = section?.querySelector<HTMLElement>(
    `.${SETTINGS_SEARCH_HIT_CLASS}, .${SETTINGS_SEARCH_PANEL_HIT_CLASS}`,
  );
  if (hit) {
    hit.scrollIntoView({ block: "start", behavior: "instant" });
  } else {
    form.closest<HTMLElement>(".content-wrapper")?.scrollTo({ top: 0, behavior: "instant" });
  }
}

function selectSection(id: string): void {
  if (activeSection.value === id) {
    syncSection();
  } else if (searching.value) {
    // 浏览匹配分区时保留打开搜索前的历史位置。
    searchSection.value = id;
  } else {
    void router.push({ hash: `#${id}` });
  }
}

function panelSlot(key: string | undefined) {
  return key ? SETTINGS_PANEL_SLOTS[key] : undefined;
}

watch([activeSection, searchResult], syncSection, { flush: "post" });
watch(searching, (active) => {
  if (!active) searchSection.value = null;
});
watch(() => route.hash, () => {
  // 从历史记录或深链进入时，让地址里的分区优先于临时搜索。
  searchQuery.value = "";
});
watch(sectionRequest, (request) => {
  if (!request) return;
  searchQuery.value = "";
  selectSection(request.id);
});
onMounted(syncSection);

onBeforeUnmount(() => {
  searchQuery.value = "";
});

const saveFailed = computed(() => config.saveFailed.value);
const configLoadFailed = computed(() => config.configLoadFailed.value);
/** 服务端配置有改动时，切换到即时生效的外观分区也保留保存入口。 */
const showSave = computed(() => !configLoadFailed.value && (config.dirty.value || busy.save));
let pendingSave: ReturnType<typeof config.saveConfig> | undefined;

// 先等保存更新已提交快照，再由全局路由守卫判断还有哪些改动需要确认。
onBeforeRouteLeave(async () => {
  await pendingSave;
});

function handleRetryLoad() {
  void config.fetchConfig();
}

function findNumberInput(binding: string) {
  for (const section of sections) {
    for (const panel of section.panels) {
      for (const entry of panel.entries ?? []) {
        if ("slot" in entry) {
          const inputId = entry.numberInputs?.[binding];
          if (inputId) return { sectionId: section.id, inputId, editingToggleId: entry.editingToggleId };
        } else if (entry.control.kind === "number" && entry.control.binding === binding) {
          return { sectionId: section.id, inputId: entry.control.inputId };
        }
      }
    }
  }
}

async function handleSave(): Promise<void> {
  const save = config.saveConfig();
  pendingSave = save;
  const error = await save.finally(() => {
    if (pendingSave === save) pendingSave = undefined;
  });
  if (!error) return;
  const target = findNumberInput(error.binding);
  if (!target) return;

  // 搜索可能隐藏出错分区。等待导航和渲染完成后再移动焦点。
  searchQuery.value = "";
  if (route.hash !== `#${target.sectionId}`) await router.replace({ hash: `#${target.sectionId}` });
  await nextTick();
  const form = settingsForm.value;
  if (!form) return;
  const input = form.querySelector<HTMLInputElement>(`#${target.inputId}`);
  const focusTarget = input && !input.disabled
    ? input
    : target.editingToggleId ? form.querySelector<HTMLInputElement>(`#${target.editingToggleId}`) : null;
  focusTarget?.focus({ preventScroll: true });
  const row = (input ?? focusTarget)?.closest(".setting-row");
  row?.scrollIntoView({ block: "center", behavior: "instant" });
}
</script>

<template>
  <div class="page-content settings-page page-in" :class="{ 'settings-page--save-pending': showSave }">
    <nav ref="tabsNav" class="settings-tabs" aria-label="设置分区导航">
      <button
        v-for="section in sections"
        :key="section.id"
        type="button"
        class="settings-tab"
        :class="{ active: activeSection === section.id }"
        :disabled="searchResult.hiddenSectionIds.has(section.id)"
        :aria-current="activeSection === section.id ? 'page' : undefined"
        :title="section.title"
        @click="selectSection(section.id)"
      >
        <IconApp :name="section.icon" class="settings-tab-icon" />
        <span>{{ section.label }}</span>
      </button>
    </nav>
    <!-- 搜索输入框已合并进顶栏（设置路由下顶栏搜索即本页过滤器，见
         useSettingsSearch）；本页只保留无命中的空态提示。 -->
    <p v-if="searchEmpty" class="settings-search-empty" role="status">无匹配的设置项</p>
    <div class="settings-scroll">
      <div v-if="configLoadFailed" class="settings-load-failed">
        <span>配置加载失败，当前显示的是默认值。为避免覆盖服务器配置，保存已禁用。</span>
        <button type="button" class="btn btn-sm" @click="handleRetryLoad">重试</button>
      </div>
      <!--
        `<form autocomplete="on">` 仅为拿到浏览器自动填充（账号/密码类字段），**没有**标签页
        提交语义。必须拦掉 submit：该 form 内任何缺 `type="button"` 的 `<button>` 按 HTML
        规范默认 `type="submit"`，点击即触发表单提交 → 导航到当前 URL → 整个 SPA 重载
        （实测：token 查询串被 GET 表单覆盖掉，随即丢失鉴权上下文）。

        子面板按钮仍应显式写 `type="button"`（本文件守卫只是纵深防御）；本处拦截保证
        即使漏写也只是不提交，而不会刷新页面。preventDefault 放在最前，避免任何
        子面板逻辑先跑再被导航打断。
      -->
      <form ref="settingsForm" autocomplete="on" class="settings-form" @submit.prevent>
        <template v-for="section in sections" :key="section.id">
          <section
            v-if="visitedSections.has(section.id)"
            v-show="activeSection === section.id"
            :id="`settings-section-${section.id}`"
            class="settings-category"
            :aria-labelledby="`settings-heading-${section.id}`"
          >
            <h2 :id="`settings-heading-${section.id}`" class="settings-category-heading">{{ section.label }}</h2>
            <div class="settings-list-page" :class="section.bodyClass">
              <template v-for="panel in section.panels" :key="panel.id">
                <!-- chromeless 面板：槽位组件自绘整面板（折叠卡 / 动态卡头） -->
                <component :is="panelSlot(panel.component)" v-if="panel.chromeless" :data-settings-panel-heading="panel.id" />
                <section v-else class="settings-panel">
                  <div class="settings-card-header" :data-settings-panel-heading="panel.id">
                    <h2>{{ panel.title }}</h2>
                  </div>
                  <div class="card-body">
                    <template v-for="entry in panel.entries" :key="entry.id">
                      <component
                        v-if="'slot' in entry"
                        :is="panelSlot(entry.slot)"
                        :data-settings-unit="entry.id"
                      />
                      <SchemaRow v-else :row="entry" :data-settings-row="entry.id" />
                    </template>
                  </div>
                </section>
              </template>
            </div>
          </section>
        </template>
      </form>
    </div>
    <span class="sr-only" role="status">{{ showSave ? (busy.save ? '正在保存' : '有未保存的修改') : '' }}</span>
  </div>
  <!-- 避开页面入场动画的 transform，固定到视口而非表单。 -->
  <Teleport to="body">
    <button
      v-if="showSave"
      type="button"
      class="btn btn-primary settings-save-button"
      :disabled="busy.save"
      @click="handleSave"
    >
      <IconApp :name="busy.save ? 'refresh' : 'save'" class="icon-sm" :class="{ spin: busy.save }" />
      <span>{{ busy.save ? '保存中…' : saveFailed ? '重试保存' : '保存' }}</span>
    </button>
  </Teleport>
</template>
