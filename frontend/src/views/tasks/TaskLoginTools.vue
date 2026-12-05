<script setup lang="ts">
/** 登录任务工具栏的导入、录制和分享入口。 */
import AppDropdownMenu from "@/components/common/AppDropdownMenu.vue";
import AppDropdownMenuItem from "@/components/common/AppDropdownMenuItem.vue";
import IconApp from "@/components/common/IconApp.vue";
import { TASK_REPO_URL } from "@/utils/constants";

defineProps<{ recording?: boolean }>();
const emit = defineEmits<{ record: []; import: [] }>();
</script>

<template>
  <div class="tsk-login-tools">
    <button v-if="recording" type="button" class="btn btn-sm" @click="emit('record')">
      <IconApp name="target" class="icon-sm" />
      录制新任务
    </button>
    <button type="button" class="btn btn-sm" @click="emit('import')">
      <IconApp name="upload" class="icon-sm" />
      从文件导入
    </button>
    <a :href="TASK_REPO_URL" target="_blank" rel="noopener" class="btn btn-sm">
      <IconApp name="share-2" class="icon-sm" />
      分享适配
    </a>
  </div>
  <div class="tsk-login-tools-narrow">
    <AppDropdownMenu>
      <template #trigger>
        <button type="button" class="btn btn-sm" aria-label="更多任务操作">
          <IconApp name="more-vertical" class="icon-sm" />
          更多
        </button>
      </template>
      <AppDropdownMenuItem v-if="recording" @select="emit('record')">录制新任务</AppDropdownMenuItem>
      <AppDropdownMenuItem @select="emit('import')">从文件导入</AppDropdownMenuItem>
      <AppDropdownMenuItem :href="TASK_REPO_URL">分享适配</AppDropdownMenuItem>
    </AppDropdownMenu>
  </div>
</template>
