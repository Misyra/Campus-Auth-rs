<script lang="ts">
// 选项类型必须在普通 script 块导出（script setup 不支持 export 语句），
// 供使用方 import type { SelectOption } 消费
export interface SelectOption {
  value: string;
  label: string;
  disabled?: boolean;
}
</script>

<script setup lang="ts">
import IconApp from "@/components/common/IconApp.vue";
// 自定义下拉选择组件（替代原 components.js 的 CustomSelect）。
// 支持键盘导航（↑↓ Enter Esc 空格）、点击外部关闭、无障碍属性。

import { ref, computed, nextTick, onBeforeUnmount, useId } from "vue";

// FE2-4：script setup 顶层的计数器在每次实例化时重置，所有实例 id 恒为 cs-1，
// 同页多实例 aria-activedescendant 不唯一；useId() 由框架保证全局唯一
const selectUid = useId();

const props = withDefaults(
  defineProps<{
    modelValue: string;
    options: SelectOption[];
    placeholder?: string;
    ariaLabel?: string;
    compact?: boolean;
    disabled?: boolean;
    /** 触发按钮 id：供外部 <label :for> 编程关联（label 包不住组件时用） */
    triggerId?: string;
  }>(),
  {
    placeholder: "请选择...",
    ariaLabel: "",
    compact: false,
    disabled: false,
    triggerId: undefined,
  },
);
const emit = defineEmits<{
  "update:modelValue": [value: string];
  change: [value: string];
}>();

const open = ref(false);
const activeIndex = ref(-1);
const triggerRef = ref<HTMLButtonElement | null>(null);
const rootRef = ref<HTMLElement | null>(null);

const selectedLabel = computed(() => {
  const opt = props.options.find((o) => o.value === props.modelValue);
  return opt ? opt.label : "";
});

function toggle(): void {
  if (props.disabled) return;
  open.value = !open.value;
  if (open.value) {
    activeIndex.value = props.options.findIndex((o) => o.value === props.modelValue);
    if (activeIndex.value < 0 || props.options[activeIndex.value]?.disabled) {
      activeIndex.value = props.options.findIndex((o) => !o.disabled);
    }
    nextTick(() => {
      scrollToActive();
      document.addEventListener("mousedown", onDocClick);
    });
  } else {
    document.removeEventListener("mousedown", onDocClick);
  }
}

function select(opt: SelectOption): void {
  if (props.disabled || opt.disabled) return;
  emit("update:modelValue", opt.value);
  emit("change", opt.value);
  open.value = false;
  document.removeEventListener("mousedown", onDocClick);
  triggerRef.value?.focus();
}

// 禁用项保留说明，但鼠标与键盘都不能将其选为有效配置。
function moveActive(step: number): void {
  for (let i = activeIndex.value + step; i >= 0 && i < props.options.length; i += step) {
    if (!props.options[i].disabled) {
      activeIndex.value = i;
      scrollToActive();
      return;
    }
  }
}

function onDocClick(e: MouseEvent): void {
  if (rootRef.value && !rootRef.value.contains(e.target as Node)) {
    open.value = false;
    document.removeEventListener("mousedown", onDocClick);
  }
}

function onKeydown(e: KeyboardEvent): void {
  if (!open.value) {
    if (["ArrowDown", "ArrowUp", "Enter", " "].includes(e.key)) {
      e.preventDefault();
      toggle();
    }
    return;
  }
  switch (e.key) {
    case "ArrowDown":
      e.preventDefault();
      moveActive(1);
      break;
    case "ArrowUp":
      e.preventDefault();
      moveActive(-1);
      break;
    case "Enter":
    case " ":
      e.preventDefault();
      if (activeIndex.value >= 0 && activeIndex.value < props.options.length) {
        select(props.options[activeIndex.value]);
      }
      break;
    case "Escape":
      e.preventDefault();
      // 只关下拉不关弹窗：keydown 会冒泡到 reka Dialog 的 window 级 Esc 监听，
      // stopPropagation 阻断冒泡后监听收不到，外层弹窗不跟随关闭（表单内嵌下拉场景）
      e.stopPropagation();
      open.value = false;
      document.removeEventListener("mousedown", onDocClick);
      triggerRef.value?.focus();
      break;
  }
}

function scrollToActive(): void {
  nextTick(() => {
    const el = rootRef.value?.querySelector(".custom-select-option.active");
    el?.scrollIntoView({ block: "nearest" });
  });
}

onBeforeUnmount(() => {
  document.removeEventListener("mousedown", onDocClick);
});
</script>

<template>
  <div ref="rootRef" class="custom-select" :class="{ open, compact, disabled }">
    <button
      ref="triggerRef"
      type="button"
      class="custom-select-trigger"
      role="combobox"
      :id="triggerId"
      :aria-label="ariaLabel || selectedLabel || placeholder"
      :aria-expanded="open"
      :aria-controls="selectUid + '-listbox'"
      :disabled="disabled"
      aria-haspopup="listbox"
      :aria-activedescendant="open && activeIndex >= 0 ? selectUid + '-opt-' + activeIndex : undefined"
      @click="toggle"
      @keydown="onKeydown"
    >
      <span v-if="!selectedLabel" class="custom-select-placeholder">{{ placeholder }}</span>
      <span v-else class="custom-select-value" :title="selectedLabel">{{ selectedLabel }}</span>
      <IconApp name="chevron-down" class="custom-select-arrow" stroke-linecap="round" stroke-linejoin="round" />
    </button>
    <!-- aria-controls 在收起态指向尚不渲染的 listbox：ARIA 1.2 允许引用不在
         DOM 的元素，组合框模式的标准做法（打开时 id 恰好对上） -->
    <div v-if="open" :id="selectUid + '-listbox'" class="custom-select-dropdown" role="listbox">
      <div
        v-for="(opt, i) in options"
        :id="selectUid + '-opt-' + i"
        :key="opt.value"
        class="custom-select-option"
        role="option"
        tabindex="-1"
        :aria-selected="opt.value === modelValue"
        :aria-disabled="opt.disabled || undefined"
        :class="{ selected: opt.value === modelValue, active: i === activeIndex && !opt.disabled, disabled: opt.disabled }"
        @mousedown.prevent="select(opt)"
        @mouseenter="!opt.disabled && (activeIndex = i)"
        @focusin="!opt.disabled && (activeIndex = i)"
      >
        <span class="custom-select-option-label">{{ opt.label }}</span>
        <IconApp v-if="opt.value === modelValue" name="check" class="custom-select-option-check icon-sm" />
      </div>
    </div>
  </div>
</template>
