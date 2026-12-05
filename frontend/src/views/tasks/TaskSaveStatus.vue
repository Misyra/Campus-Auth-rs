<script setup lang="ts">
/** 四类任务编辑器共用的保存提示和失败重试入口。 */
import { computed, ref } from "vue";
import { autosaveLabel, type AutosaveDisplayState } from "@/utils/autosave";

const props = defineProps<{
  state: AutosaveDisplayState;
  gaps: readonly string[];
  isNew: boolean;
}>();
const emit = defineEmits<{ retry: [] }>();
const status = ref<HTMLElement | null>(null);
const label = computed(() => autosaveLabel(props.state, props.gaps, props.isNew));

function retry(): void {
  // 开始保存后重试按钮会消失，保留键盘焦点在同一处提示上。
  status.value?.focus({ preventScroll: true });
  emit("retry");
}
</script>

<template>
  <div class="tsk-save-feedback">
    <span ref="status" :class="label.cls" role="status" tabindex="-1">{{ label.text }}</span>
    <button v-if="state === 'error' && !gaps.length" type="button" class="btn btn-sm" @click="retry">
      重试保存
    </button>
  </div>
</template>
