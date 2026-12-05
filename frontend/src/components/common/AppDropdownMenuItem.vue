<script setup lang="ts">
/**
 * 菜单项默认渲染为按钮，外部链接使用原生链接。Reka 负责
 * 标 role="menuitem" 并响应 Enter/Space 选中；
 * 选中后菜单自动关闭（透传给根的 update:open(false)），宿主只管业务动作。
 *
 * 危险项仍由宿主手动挂 `class="tsk-menu-danger"`（CSS 选择器
 * `.tsk-menu .tsk-menu-danger` 不需改）。
 */
import { DropdownMenuItem } from "reka-ui";

defineProps<{
  /** 禁用项（如进行中的复制/导出）：落到 button 的 disabled 属性上 */
  disabled?: boolean;
  /** 外部链接菜单项，保留原生链接行为 */
  href?: string;
}>();

const emit = defineEmits<{ select: [] }>();
</script>

<template>
  <DropdownMenuItem
    :as="href ? 'a' : 'button'"
    :type="href ? undefined : 'button'"
    :href="href"
    :target="href ? '_blank' : undefined"
    :rel="href ? 'noopener' : undefined"
    :disabled="disabled"
    @select="emit('select')"
  >
    <slot />
  </DropdownMenuItem>
</template>
