<script setup lang="ts">
/** 四类任务列表共用的搜索框，清空后可直接继续输入。 */
import { useTemplateRef } from "vue";
import IconApp from "@/components/common/IconApp.vue";

defineProps<{ label: string; placeholder: string }>();
const query = defineModel<string>({ required: true });
const input = useTemplateRef<HTMLInputElement>("input");

function clear() {
  query.value = "";
  input.value?.focus();
}

function onEscape(event: KeyboardEvent) {
  if (!query.value || event.isComposing) return;
  event.stopPropagation();
  clear();
}
</script>

<template>
  <div class="tsk-search">
    <IconApp name="search" class="icon-sm" />
    <input
      ref="input"
      v-model="query"
      type="text"
      inputmode="search"
      autocomplete="off"
      :placeholder="placeholder"
      :aria-label="label"
      @keydown.esc="onEscape"
    />
    <button
      v-if="query"
      type="button"
      aria-label="清空搜索"
      title="清空搜索"
      @click="clear"
    >
      <IconApp name="close" class="icon-sm" />
    </button>
  </div>
</template>
