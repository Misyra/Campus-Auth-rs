<script setup lang="ts">
/** 列表错误的重试入口，有缓存时以紧凑提示保留列表。 */
import EmptyState from "./EmptyState.vue";
import IconApp from "./IconApp.vue";

defineProps<{ title: string; loading: boolean; cached?: boolean; detail?: string }>();
const emit = defineEmits<{ retry: [] }>();
</script>

<template>
  <div v-if="cached || detail" class="list-load-error">
    <div role="status">
      <strong>{{ title }}</strong>
      <span>{{ detail ?? '当前显示上次加载的结果' }}</span>
    </div>
    <button type="button" class="btn btn-sm" :disabled="loading" @click="emit('retry')">
      <IconApp name="refresh" class="icon-sm" :class="{ spin: loading }" />
      {{ loading ? '重试中…' : '重试' }}
    </button>
  </div>
  <EmptyState v-else class="card" icon="alert-triangle" role="status" :title="title">
    <template #actions>
      <button type="button" class="btn btn-sm" :disabled="loading" @click="emit('retry')">
        <IconApp name="refresh" class="icon-sm" :class="{ spin: loading }" />
        {{ loading ? '重试中…' : '重试' }}
      </button>
    </template>
  </EmptyState>
</template>

<style scoped>
.list-load-error {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  justify-content: space-between;
  gap: var(--space-sm);
  padding: var(--space-sm) var(--space-md);
  border: 1px solid var(--border);
  border-radius: var(--radius-md);
  color: var(--text-primary);
}

.list-load-error span {
  display: block;
  color: var(--text-secondary);
  font-size: var(--text-sm);
}
</style>
