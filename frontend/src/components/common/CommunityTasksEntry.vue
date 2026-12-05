<script setup lang="ts">
// 社区任务库入口，可用于任务工具栏和空状态的操作区。
import IconApp from "./IconApp.vue";
import { useRepoImport } from "@/composables/useRepoImport";

const repo = useRepoImport();
</script>

<template>
  <button type="button" class="btn btn-sm" title="浏览社区任务库，导入现成的登录流程" @click="repo.showRepoImport()">
    <IconApp name="globe-grid" class="icon-sm" />
    <slot>社区任务</slot>
  </button>
</template>
