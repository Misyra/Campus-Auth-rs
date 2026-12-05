/** 任务列表的拖拽和键盘排序。 */
import { computed, ref, type Ref } from "vue";
import { useToast } from "../composables/useToast";
import { extractApiError } from "../api/client";

interface TaskRow {
  id: string;
}

/** 普通任务接口会整体替换排序表，因此每次带齐三类任务。 */
export function orderPayload(
  tasks: readonly TaskRow[],
  scripts: readonly TaskRow[],
  http: readonly TaskRow[],
): { all: string[]; scripts: string[]; http: string[] } {
  return {
    all: tasks.map((t) => t.id),
    scripts: scripts.map((s) => s.id),
    http: http.map((h) => h.id),
  };
}

/** 在可见任务之间移动，按原来的可见位置写回全量顺序。 */
export function useDragSort<T extends TaskRow>(
  list: Ref<T[]>,
  saveOrder: (ids: string[]) => Promise<unknown>,
  visible: Readonly<Ref<readonly TaskRow[]>> = list,
) {
  const { toastOnly } = useToast();
  const saving = ref(false);
  const draggedId = ref<string | null>(null);
  const destination = ref<{ id: string; after: boolean } | null>(null);
  const visibleIds = computed(() => {
    const matches = new Set(visible.value.map((item) => item.id));
    return list.value.map((item) => item.id).filter((id) => matches.has(id));
  });

  function indexOf(id: string): number {
    return visibleIds.value.indexOf(id);
  }

  function clearDrag(): void {
    draggedId.value = null;
    destination.value = null;
  }

  async function move(id: string, to: number): Promise<void> {
    const ordered = [...visibleIds.value];
    const from = ordered.indexOf(id);
    if (saving.value || from < 0 || to < 0 || to >= ordered.length || from === to) return;
    const [removed] = ordered.splice(from, 1);
    ordered.splice(to, 0, removed);
    const matches = new Set(ordered);
    let index = 0;
    const ids = list.value.map((item) => matches.has(item.id) ? ordered[index++] : item.id);
    saving.value = true;
    try {
      await saveOrder(ids);
      // 保存途中列表可能已刷新，按新顺序排列当前数据，保留在途新增项。
      const positions = new Map(ids.map((entry, index) => [entry, index]));
      list.value.sort((first, second) =>
        (positions.get(first.id) ?? ids.length) - (positions.get(second.id) ?? ids.length),
      );
    } catch (error) {
      toastOnly(false, extractApiError(error, "保存排序失败"));
    } finally {
      saving.value = false;
    }
  }

  function moveBy(id: string, delta: -1 | 1): Promise<void> {
    return move(id, indexOf(id) + delta);
  }

  function handleDragStart(event: DragEvent, id: string): void {
    const handle = event.target instanceof Element && event.target.closest("[data-task-drag-handle]");
    if (!handle || saving.value || visibleIds.value.length < 2 || indexOf(id) < 0) {
      event.preventDefault();
      return;
    }
    draggedId.value = id;
    if (event.dataTransfer && event.currentTarget instanceof HTMLElement) {
      const row = event.currentTarget;
      const rect = row.getBoundingClientRect();
      event.dataTransfer.effectAllowed = "move";
      event.dataTransfer.setData("text/plain", "");
      event.dataTransfer.setDragImage(row, event.clientX - rect.left, event.clientY - rect.top);
    }
  }

  function handleDragOver(event: DragEvent, id: string): void {
    const from = draggedId.value;
    if (from === null) return;
    event.preventDefault();
    if (event.dataTransfer) event.dataTransfer.dropEffect = "move";
    if (from === id || !(event.currentTarget instanceof HTMLElement)) {
      destination.value = null;
      return;
    }
    const rect = event.currentTarget.getBoundingClientRect();
    destination.value = { id, after: event.clientY >= rect.top + rect.height / 2 };
  }

  function handleDrop(event: DragEvent, id: string): void {
    const from = draggedId.value;
    if (from === null) return;
    handleDragOver(event, id);
    const target = destination.value;
    clearDrag();
    if (!target) return;
    const sourceIndex = indexOf(from);
    const targetIndex = indexOf(target.id);
    if (sourceIndex < 0 || targetIndex < 0) return;
    void move(from, targetIndex + Number(target.after) - Number(sourceIndex < targetIndex));
  }

  function rowBindings(id: string) {
    const target = destination.value;
    return {
      class: {
        dragging: draggedId.value === id,
        "tsk-drop-before": target?.id === id && !target.after,
        "tsk-drop-after": target?.id === id && target.after,
      },
      onDragstart: (event: DragEvent) => handleDragStart(event, id),
      onDragover: (event: DragEvent) => handleDragOver(event, id),
      onDragleave: (event: DragEvent) => {
        const row = event.currentTarget;
        if (destination.value?.id === id && row instanceof HTMLElement &&
          (!(event.relatedTarget instanceof Node) || !row.contains(event.relatedTarget))) {
          destination.value = null;
        }
      },
      onDrop: (event: DragEvent) => handleDrop(event, id),
      onDragend: clearDrag,
    };
  }

  return { saving, moveBy, indexOf, rowBindings };
}
