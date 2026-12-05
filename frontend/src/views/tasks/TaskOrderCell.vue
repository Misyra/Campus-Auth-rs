<script setup lang="ts">
/** 四类任务列表共享的排序单元格。 */
import IconApp from "@/components/common/IconApp.vue";
import { nextTick, ref } from "vue";

const props = defineProps<{
  name: string;
  position: number;
  count: number;
  saving: boolean;
  move: (delta: -1 | 1) => Promise<void>;
}>();

const upButton = ref<HTMLButtonElement | null>(null);
const downButton = ref<HTMLButtonElement | null>(null);

async function handleMove(event: MouseEvent, delta: -1 | 1): Promise<void> {
  const button = event.currentTarget as HTMLButtonElement;
  const owner = button.ownerDocument;
  if (owner.activeElement !== button) {
    await props.move(delta);
    return;
  }

  // 保存时按钮暂时禁用，移到首尾时原箭头会卸载。用户若主动离开，保留新的焦点。
  const listeners = new AbortController();
  const options = { capture: true, signal: listeners.signal };
  let movedFocus = false;
  owner.addEventListener("focusin", () => { movedFocus = true; }, options);
  owner.addEventListener("pointerdown", () => { movedFocus = true; }, options);
  try {
    await props.move(delta);
    await nextTick();
    if (movedFocus) return;
    const nextButton = delta < 0 ? upButton.value ?? downButton.value : downButton.value ?? upButton.value;
    nextButton?.focus();
  } finally {
    listeners.abort();
  }
}
</script>

<template>
  <td class="tsk-drag-cell" @click.stop>
    <div v-if="count > 1 && position >= 0" class="tsk-order-group">
      <span
        class="task-drag-handle"
        data-task-drag-handle
        :draggable="!saving"
        aria-hidden="true"
        title="拖拽排序"
      >
        <IconApp name="grip-vertical" class="icon-sm" />
      </span>
      <button
        v-if="position > 0"
        ref="upButton"
        type="button"
        class="tsk-order-btn tsk-order-up"
        :disabled="saving"
        :title="`上移：${name}`"
        :aria-label="`上移：${name}`"
        @click="handleMove($event, -1)"
      >
        <IconApp name="arrow-up" class="icon-sm" />
      </button>
      <button
        v-if="position < count - 1"
        ref="downButton"
        type="button"
        class="tsk-order-btn tsk-order-down"
        :disabled="saving"
        :title="`下移：${name}`"
        :aria-label="`下移：${name}`"
        @click="handleMove($event, 1)"
      >
        <IconApp name="arrow-down" class="icon-sm" />
      </button>
    </div>
  </td>
</template>
