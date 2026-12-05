/** 任务排序载荷与共享排序行为。 */
import { describe, expect, it, vi } from "vitest";
import { computed, ref } from "vue";
import { orderPayload, useDragSort } from "./drag";

vi.mock("../composables/useToast", () => ({ useToast: () => ({ toastOnly: vi.fn() }) }));

const t = (id: string) => ({ id });

function setup(ids: string[]) {
  const list = ref(ids.map(t));
  const saveOrder = vi.fn((_ids: string[]) => Promise.resolve());
  const drag = useDragSort(list, saveOrder);
  return { list, drag, saveOrder };
}

describe("orderPayload", () => {
  it("三组全量带上，组内顺序原样", () => {
    expect(
      orderPayload([t("default"), t("dorm")], [t("checkin")], [t("dorm_http"), t("lib_http")]),
    ).toEqual({
      all: ["default", "dorm"],
      scripts: ["checkin"],
      http: ["dorm_http", "lib_http"],
    });
  });

  it("空组也以空数组出现（缺字段走 serde 默认值，语义上是「这类任务不存在」，不是「这类任务没顺序」）", () => {
    const payload = orderPayload([], [], []);
    expect(payload).toEqual({ all: [], scripts: [], http: [] });
    expect(Object.keys(payload).sort()).toEqual(["all", "http", "scripts"]);
  });

  it("只取 id，不把整条任务对象发出去（载荷要能被后端 OrderBody 反序列化）", () => {
    const payload = orderPayload([{ id: "a", name: "任务 A", url: "http://x" } as { id: string }], [], []);
    expect(payload.all).toEqual(["a"]);
  });
});

describe("moveBy（F11 行内上移/下移）", () => {
  it("只交换筛选结果中的相邻任务，未匹配项保留原有位置", async () => {
    const list = ref(["a", "hidden", "b", "c"].map(t));
    const visible = computed(() => list.value.filter((task) => task.id !== "hidden"));
    const saveOrder = vi.fn((_ids: string[]) => Promise.resolve());
    const drag = useDragSort(list, saveOrder, visible);
    await drag.moveBy("a", 1);
    expect(visible.value.map((task) => task.id)).toEqual(["b", "a", "c"]);
    expect(saveOrder).toHaveBeenCalledWith(["b", "hidden", "a", "c"]);
    await drag.moveBy("hidden", 1);
    expect(saveOrder).toHaveBeenCalledTimes(1);
  });

  it("下移一格后保存全量 ID 顺序", async () => {
    const { list, drag, saveOrder } = setup(["a", "b", "c"]);
    await drag.moveBy("a", 1);
    expect(list.value.map((t) => t.id)).toEqual(["b", "a", "c"]);
    expect(saveOrder).toHaveBeenCalledWith(["b", "a", "c"]);
  });

  it("保存失败时保留原序，并允许再次操作", async () => {
    const { list, drag, saveOrder } = setup(["a", "b", "c"]);
    saveOrder.mockRejectedValueOnce(new Error("写入失败"));
    await drag.moveBy("a", 1);
    expect(list.value.map((item) => item.id)).toEqual(["a", "b", "c"]);
    expect(drag.saving.value).toBe(false);
    await drag.moveBy("a", 1);
    expect(list.value.map((item) => item.id)).toEqual(["b", "a", "c"]);
  });

  it("首行上移 / 末行下移 / 未知 id 均为空操作（按钮 disabled 之外的第二道边界）", async () => {
    const { list, drag } = setup(["a", "b"]);
    await drag.moveBy("a", -1);
    await drag.moveBy("b", 1);
    await drag.moveBy("不存在", 1);
    expect(list.value.map((t) => t.id)).toEqual(["a", "b"]);
  });
});

describe("indexOf（行 id → 可见下标）", () => {
  it("未筛选时按 id 返回列表下标", () => {
    const { drag } = setup(["a", "b", "c"]);
    expect(drag.indexOf("a")).toBe(0);
    expect(drag.indexOf("c")).toBe(2);
  });

  it("未知 id 返回 -1（findIndex 口径，模板 disabled 判断之外的第二道边界）", () => {
    const { drag } = setup(["a"]);
    expect(drag.indexOf("不存在")).toBe(-1);
  });
});
