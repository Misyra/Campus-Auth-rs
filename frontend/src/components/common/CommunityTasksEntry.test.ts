// @vitest-environment happy-dom
import { describe, it, expect, vi } from "vitest";
import { createApp, h } from "vue";
import CommunityTasksEntry from "./CommunityTasksEntry.vue";

const showRepoImport = vi.fn();

vi.mock("../../composables/useRepoImport", () => ({
  useRepoImport: () => ({ showRepoImport }),
}));

describe("社区任务入口", () => {
  it.each([
    [undefined, "社区任务"],
    ["从社区导入", "从社区导入"],
  ])("工具栏和空状态共用任务库入口（%s）", (label, expectedLabel) => {
    const container = document.createElement("div");
    const app = createApp({
      render: () => h(CommunityTasksEntry, {}, label ? { default: () => label } : {}),
    });
    showRepoImport.mockClear();
    app.mount(container);
    try {
      const button = container.querySelector("button");
      expect(button?.textContent?.trim()).toBe(expectedLabel);
      button?.click();
      expect(showRepoImport).toHaveBeenCalledOnce();
    } finally {
      app.unmount();
    }
  });
});
