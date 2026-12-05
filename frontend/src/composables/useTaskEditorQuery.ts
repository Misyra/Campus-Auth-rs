/** 四类任务共用的编辑页导航，将任务深链、草稿和浏览器历史保持同步。 */

import { computed, onBeforeUnmount, watch } from "vue";
import { onBeforeRouteLeave, onBeforeRouteUpdate, useRoute, useRouter } from "vue-router";
import type { LocationQueryValue } from "vue-router";
import { useConfirm } from "./useConfirm";
import { useTaskDirectory } from "./useTaskDirectory";
import { useToast } from "./useToast";

export interface TaskEditorQueryOptions {
  exists: (id: string) => boolean;
  open: (id: string, signal: AbortSignal) => void | Promise<void>;
  currentId: () => string;
  hasDraft: () => boolean;
  close: () => Promise<boolean>;
  discard: () => void;
  /** 目录已就绪时才确认任务不存在。定时任务使用自己的列表状态。 */
  ready?: () => boolean;
}

function parseTaskId(value: LocationQueryValue | LocationQueryValue[] | undefined): string {
  return typeof value === "string" ? value.trim() : "";
}

export function useTaskEditorQuery(options: TaskEditorQueryOptions) {
  const route = useRoute();
  const router = useRouter();
  const panelName = route.name;
  const { loaded, loading, loadFailed } = useTaskDirectory();
  const { toastOnly } = useToast();
  const { confirm } = useConfirm();
  const ready = options.ready ?? (() => loaded.value && !loading.value && !loadFailed.value);
  const queryId = computed(() => route.name === panelName ? parseTaskId(route.query.task) : "");
  let opening: { id: string; controller: AbortController } | null = null;
  let closing: Promise<boolean> | null = null;

  function listLocation() {
    const query = { ...route.query };
    delete query.task;
    return { path: route.path, query, hash: route.hash };
  }

  function cancelOpen(): void {
    opening?.controller.abort();
    opening = null;
  }

  function resolve(): void {
    const id = queryId.value;
    if (!id || closing || options.currentId() === id || opening?.id === id) return;
    if (!options.exists(id)) {
      if (!ready()) return;
      toastOnly(false, `找不到任务「${id}」，它可能已被删除`);
      void router.replace(listLocation());
      return;
    }

    cancelOpen();
    const request = { id, controller: new AbortController() };
    opening = request;
    void Promise.resolve(options.open(id, request.controller.signal)).finally(() => {
      if (opening === request) opening = null;
    });
  }

  function syncQuery(id: string): void {
    if (closing || route.name !== panelName) return;
    if (queryId.value === id) resolve();
    else void router.push({ query: { ...route.query, task: id }, hash: route.hash });
  }

  async function finishClosing(): Promise<boolean> {
    if (await options.close()) return true;
    const ok = await confirm({
      title: "改动尚未保存",
      message: "可以留在编辑页修正内容或重试保存。",
      cancelText: "继续编辑",
      confirmText: "放弃改动",
      danger: true,
    });
    if (ok) options.discard();
    return ok === true;
  }

  function closeDraft(): boolean | Promise<boolean> {
    cancelOpen();
    if (closing) return closing;
    if (!options.hasDraft()) return true;
    closing = finishClosing().finally(() => { closing = null; });
    return closing;
  }

  function returnToList(): void {
    if (route.query.task === undefined) {
      void closeDraft();
      return;
    }
    const destination = listLocation();
    // 从列表打开时回到原历史项。直达深链时就地切换到列表。
    if (router.options.history.state.back === router.resolve(destination).fullPath) router.back();
    else void router.replace(destination);
  }

  async function startNew(create: () => void): Promise<void> {
    if (route.query.task !== undefined && await router.replace(listLocation())) return;
    if (route.name === panelName) create();
  }

  onBeforeRouteUpdate((to, from) => {
    const nextId = parseTaskId(to.query.task);
    if (nextId === parseTaskId(from.query.task) || (nextId && nextId === options.currentId())) return true;
    return closeDraft();
  });
  onBeforeRouteLeave(closeDraft);
  onBeforeUnmount(cancelOpen);

  // 首次加载失败后，目录重试成功也要恢复原来的深链。
  watch([queryId, ready], resolve);
  watch(options.hasDraft, (hasDraft) => {
    if (!hasDraft && !closing && queryId.value) void router.replace(listLocation());
  }, { flush: "sync" });

  return { resolve, syncQuery, returnToList, startNew };
}
