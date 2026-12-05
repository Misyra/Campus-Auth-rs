// @vitest-environment happy-dom
/** 浏览器设置中的全局持久会话开关、录制和自由浏览。 */
import { describe, it, expect, vi, beforeEach, afterEach } from "vitest";
import { createApp, nextTick, type App } from "vue";
import PersistentSessionSection from "./PersistentSessionSection.vue";
import { useToast } from "@/composables/useToast";
import type { PersistentBrowserSessionStatus } from "@/api/types";

/** 构造 JSON 响应（与 client.test.ts 同款桩） */
function jsonResponse(body: unknown, init: { status?: number } = {}): Response {
  const status = init.status ?? 200;
  return {
    ok: status >= 200 && status < 300,
    status,
    headers: new Headers({ "content-type": "application/json" }),
    json: async () => structuredClone(body),
    text: async () => JSON.stringify(body),
  } as unknown as Response;
}

let app: App | null = null;
let initialStatus: PersistentBrowserSessionStatus;
let activeProfile: string;
let requestHandler: (url: string, init?: RequestInit) => Promise<Response>;

async function mountHost(status: Partial<PersistentBrowserSessionStatus> = {}): Promise<void> {
  initialStatus = { enabled: false, recorded_count: 0, active_session: null, ...status };
  const container = document.createElement("div");
  document.body.appendChild(container);
  app = createApp(PersistentSessionSection);
  app.mount(container);
  await settle();
}

function flush(): Promise<void> {
  return nextTick().then(() => nextTick());
}

/** 宏任务若干拍：start/stop 是异步 fetch + 组件状态刷新，单微任务等不到 */
async function settle(): Promise<void> {
  await new Promise((resolve) => setTimeout(resolve, 10));
  await flush();
}

/** 安装 fetch 桩，返回 mock 供断言调用次数 */
function stubFetch(handler: typeof requestHandler) {
  const mock = vi.fn(handler);
  requestHandler = mock;
  return mock;
}

function click(testId: string): HTMLButtonElement {
  const button = document.querySelector<HTMLButtonElement>(`[data-testid="${testId}"]`);
  expect(button, `找不到按钮 ${testId}`).not.toBeNull();
  button!.click();
  return button!;
}

function toggleChecked(): string | null {
  return document
    .querySelector('[data-testid="session-toggle"] [role="switch"]')
    ?.getAttribute("aria-checked") ?? null;
}

beforeEach(() => {
  activeProfile = "dorm";
  stubFetch((url) => Promise.reject(new Error(`未预期的请求 ${url}`)));
  vi.stubGlobal("fetch", vi.fn((input: string | URL, init?: RequestInit) => {
    const url = String(input);
    if (url.endsWith("/api/browser/persistent-session") && init?.method !== "PUT") {
      return Promise.resolve(jsonResponse({ data: initialStatus }));
    }
    if (url.endsWith("/api/profiles")) {
      return Promise.resolve(jsonResponse({ data: { active_profile: activeProfile, profiles: {} } }));
    }
    return requestHandler(url, init);
  }));
  document.body.innerHTML = "";
  sessionStorage.clear();
  // 预置 token：组件内 API 调用不再触发 ensureAuthToken 的回环 local-token 探测，
  // 避免多一次 fetch 干扰本文件的调用计数断言
  sessionStorage.setItem("campus_auth_token", "tok-test");
  // toast 是模块级单例（真计时器 3s 后才清空）：逐用例复位防跨用例串扰
  useToast().toast.message = "";
});

afterEach(() => {
  app?.unmount();
  app = null;
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

describe("PersistentSessionSection", () => {
  it("恢复原方案的录制并带会话标识结算", async () => {
    const fetchMock = stubFetch(async () => jsonResponse({
      data: { recorded_count: 1, truncated: false, persistent_session_enabled: true },
    }));
    activeProfile = "home";
    await mountHost({ enabled: true, active_session: { profile_id: "dorm", session_id: "click-1", mode: "click" } });
    click("session-finish");
    await settle();
    expect(fetchMock).toHaveBeenCalledExactlyOnceWith(
      "/api/profiles/dorm/config-session/stop?session_id=click-1",
      expect.objectContaining({ method: "POST" }),
    );
    expect(document.querySelector('[data-testid="session-count"]')).not.toBeNull();
    expect(document.querySelector('[data-testid="session-banner"]')).toBeNull();
  });

  it("会话已更换时恢复新会话，保留新的关闭入口", async () => {
    const fetchMock = stubFetch(async () => {
      initialStatus.active_session = { profile_id: "home", session_id: "browse-2", mode: "browse" };
      return jsonResponse({ error: { message: "配置会话已更换，请重新读取状态" } }, { status: 409 });
    });
    await mountHost({ active_session: { profile_id: "dorm", session_id: "click-1", mode: "click" } });
    click("session-finish");
    await settle();
    expect(fetchMock).toHaveBeenCalledTimes(1);
    expect(document.querySelector('[data-testid="session-close"]')).not.toBeNull();
    expect(document.querySelector('[data-testid="session-finish"]')).toBeNull();
  });

  it("关态渲染：开关未勾选、无录制数、按钮为「录制登录点击」", async () => {
    await mountHost();
    expect(toggleChecked()).toBe("false");
    expect(document.querySelector('[data-testid="session-count"]')).toBeNull();
    const start = document.querySelector<HTMLButtonElement>('[data-testid="session-start"]');
    expect(start?.textContent).toContain("录制登录点击");
    expect(document.querySelector('[data-testid="session-banner"]')).toBeNull();
  });

  it("开态渲染：开关勾选、录制数展示、按钮变为「录制登录点击」", async () => {
    await mountHost({ enabled: true, recorded_count: 3 });
    expect(toggleChecked()).toBe("true");
    const count = document.querySelector('[data-testid="session-count"]');
    expect(count?.textContent).toContain("已录制");
    const start = document.querySelector<HTMLButtonElement>('[data-testid="session-start"]');
    expect(start?.textContent).toContain("录制登录点击");
  });

  it("开关点击立即保存全局设置", async () => {
    const fetchMock = stubFetch(async () =>
      jsonResponse({ data: { enabled: true, recorded_count: 0 } }),
    );
    await mountHost();
    click("session-toggle");
    await settle();
    expect(fetchMock).toHaveBeenCalledExactlyOnceWith(
      "/api/browser/persistent-session",
      expect.objectContaining({ method: "PUT", body: JSON.stringify({ enabled: true }) }),
    );
    expect(toggleChecked()).toBe("true");
  });

  it("录制完成后保存全局设置，停止请求仍使用录制来源方案", async () => {
    const stopUrls: string[] = [];
    const fetchMock = stubFetch((url) => {
      if (url.includes("/api/profiles/dorm/config-session/start?click_only=true")) {
        return Promise.resolve(jsonResponse({ data: { started: true } }));
      }
      if (url.includes("/api/profiles/dorm/config-session/stop")) {
        stopUrls.push(url);
        return Promise.resolve(
          jsonResponse({ data: { recorded_count: 1, truncated: false, persistent_session_enabled: false } }),
        );
      }
      return Promise.reject(new Error(`unexpected url: ${url}`));
    });
    await mountHost();

    click("session-start");
    await settle();
    expect(fetchMock).toHaveBeenCalledTimes(1);
    // 横幅出现且带冻结指引文案；start 按钮进入禁用态
    const banner = document.querySelector('[data-testid="session-banner"]');
    expect(banner?.textContent).toContain("在浏览器里点一次登录，再回这里保存");
    expect(banner?.textContent).toContain("保存登录点击");
    expect(document.querySelector<HTMLButtonElement>('[data-testid="session-start"]')?.disabled).toBe(true);

    activeProfile = "home";
    click("session-finish");
    await settle();
    expect(fetchMock).toHaveBeenCalledTimes(2);
    // 保存登录点击 = 落盘采纳：stop 不带 discard 参数
    expect(stopUrls).toHaveLength(1);
    expect(stopUrls[0]).toContain("/api/profiles/dorm/config-session/stop");
    expect(stopUrls[0]).not.toContain("discard");
    // 横幅收场；开关随 stop 响应自动勾选；录制数来自响应计数
    expect(document.querySelector('[data-testid="session-banner"]')).toBeNull();
    expect(toggleChecked()).toBe("false");
    expect(document.querySelector('[data-testid="session-count"]')?.textContent).toContain("已录制");
  });

  it("start 409 显示固定文案，不透传后端 message", async () => {
    stubFetch(() =>
      Promise.resolve(
        jsonResponse({ error: { code: "CONFLICT", message: "已存在活跃配置会话" } }, { status: 409 }),
      ),
    );
    await mountHost();
    click("session-start");
    await settle();
    const alert = document.querySelector('[data-testid="session-error"]');
    expect(alert?.textContent).toContain("已有配置会话进行中");
    expect(alert?.textContent).not.toContain("已存在活跃配置会话");
    expect(alert?.getAttribute("role")).toBe("alert");
    // 失败后回到 idle：按钮恢复可用
    expect(document.querySelector<HTMLButtonElement>('[data-testid="session-start"]')?.disabled).toBe(false);
  });

  it("start 失败三分支：409 固定文案 / 后端 message 直显 / 网络异常兜底", async () => {
    // 分支一：409 占用 → 固定文案（前面用例已断言不透传，这里只验分支可达）
    stubFetch(() =>
      Promise.resolve(jsonResponse({ error: { code: "CONFLICT", message: "已存在活跃配置会话" } }, { status: 409 })),
    );
    await mountHost();
    click("session-start");
    await settle();
    expect(document.querySelector('[data-testid="session-error"]')?.textContent).toContain("已有配置会话进行中");

    // 分支二：其他后端错误 → 中文 message 原样直显
    stubFetch(async () =>
      jsonResponse({ error: { code: "INTERNAL_ERROR", message: "配置浏览器启动失败：未找到可用浏览器" } }, { status: 500 }),
    );
    click("session-start");
    await settle();
    expect(document.querySelector('[data-testid="session-error"]')?.textContent).toContain(
      "配置浏览器启动失败：未找到可用浏览器",
    );

    // 分支三：网络异常（后端不可达）→ 客户端兜底文案
    stubFetch(async () => {
      throw new TypeError("Failed to fetch");
    });
    click("session-start");
    await settle();
    expect(document.querySelector('[data-testid="session-error"]')?.textContent).toContain(
      "网络连接失败，请检查后端是否已启动",
    );
  });

  it("放弃：调 stop（?discard=true）关浏览器但不采纳返回（开关不动、录制数不更新）", async () => {
    const stopUrls: string[] = [];
    const fetchMock = stubFetch((url) => {
      if (url.includes("/config-session/start")) {
        return Promise.resolve(jsonResponse({ data: { started: true } }));
      }
      // discard=true 时后端不落盘，但响应仍回真实计数：放弃语义必须无视它
      if (url.includes("/config-session/stop")) {
        stopUrls.push(url);
        return Promise.resolve(
          jsonResponse({ data: { recorded_count: 5, truncated: false, persistent_session_enabled: true } }),
        );
      }
      return Promise.reject(new Error(`unexpected url: ${url}`));
    });
    await mountHost();

    click("session-start");
    await settle();
    click("session-abandon");
    await settle();
    // stop 已发出（浏览器确实被关掉），且带 discard=true（放弃 = 后端不落盘全局录制）……
    expect(fetchMock).toHaveBeenCalledTimes(2);
    expect(stopUrls).toHaveLength(1);
    expect(stopUrls[0]).toContain("discard=true");
    // ……但返回被丢弃：开关保持关态、无录制数、横幅收场
    expect(toggleChecked()).toBe("false");
    expect(document.querySelector('[data-testid="session-count"]')).toBeNull();
    expect(document.querySelector('[data-testid="session-banner"]')).toBeNull();
    // 放弃路径不产生错误提示
    expect(document.querySelector('[data-testid="session-error"]')).toBeNull();
  });

  it("放弃时 stop 409（会话已消失）静默收场", async () => {
    const stopUrls: string[] = [];
    stubFetch((url) => {
      if (url.includes("/config-session/start")) {
        return Promise.resolve(jsonResponse({ data: { started: true } }));
      }
      stopUrls.push(url);
      return Promise.resolve(
        jsonResponse({ error: { code: "NOT_FOUND", message: "无活跃配置会话" } }, { status: 409 }),
      );
    });
    await mountHost();
    click("session-start");
    await settle();
    click("session-abandon");
    await settle();
    // 放弃语义与结果无关：即使会话已消失，请求仍须带 discard=true
    expect(stopUrls).toHaveLength(1);
    expect(stopUrls[0]).toContain("discard=true");
    expect(document.querySelector('[data-testid="session-banner"]')).toBeNull();
    expect(document.querySelector('[data-testid="session-error"]')).toBeNull();
  });

  it("保存登录点击失败：横幅保留可重试，放弃可退出", async () => {
    let stopCalls = 0;
    stubFetch((url) => {
      if (url.includes("/config-session/start")) {
        return Promise.resolve(jsonResponse({ data: { started: true } }));
      }
      if (url.includes("/config-session/stop")) {
        stopCalls++;
        if (stopCalls === 1) {
          return Promise.resolve(jsonResponse({ error: { code: "INTERNAL_ERROR", message: "录制动作落盘失败" } }, { status: 500 }));
        }
        return Promise.resolve(
          jsonResponse({ error: { code: "CONFLICT", message: "无活跃配置会话" } }, { status: 409 }),
        );
      }
      return Promise.reject(new Error(`unexpected url: ${url}`));
    });
    await mountHost();

    click("session-start");
    await settle();
    click("session-finish");
    await settle();
    // 首次 stop 失败：错误直显，横幅保留（会话可能仍在，可重试完成）
    expect(toggleChecked()).toBe("false");
    expect(document.querySelector('[data-testid="session-error"]')?.textContent).toContain("录制动作落盘失败");
    expect(document.querySelector('[data-testid="session-banner"]')).not.toBeNull();

    // 二次 stop 409（会话已没了）：横幅退场并说明原因，开关未被误写
    click("session-finish");
    await settle();
    expect(document.querySelector('[data-testid="session-banner"]')).toBeNull();
    expect(document.querySelector('[data-testid="session-error"]')?.textContent).toContain("无活跃配置会话");
  });

  it("未录到点击时保留已有录制，并可重新开始", async () => {
    stubFetch(async (url) => url.includes("/config-session/start")
      ? jsonResponse({ data: { started: true } })
      : jsonResponse({ error: { code: "BAD_REQUEST", message: "没有录到登录点击，原录制已保留" } }, { status: 400 }));
    await mountHost({ recorded_count: 1 });
    click("session-start");
    await settle();
    click("session-finish");
    await settle();
    expect(document.querySelector('[data-testid="session-error"]')?.textContent).toContain("没有录到登录点击");
    expect(document.querySelector('[data-testid="session-count"]')?.textContent).toContain("已录制");
    expect(document.querySelector<HTMLButtonElement>('[data-testid="session-start"]')?.disabled).toBe(false);
  });

  it("start 进行中防连点：按钮禁用且重复点击只发一次请求", async () => {
    let release!: () => void;
    const fetchMock = stubFetch(
      () =>
        new Promise<Response>((resolve) => {
          release = () => resolve(jsonResponse({ data: { started: true } }));
        }),
    );
    await mountHost();
    const button = click("session-start");
    await settle();
    expect(fetchMock).toHaveBeenCalledTimes(1);
    expect(button.disabled).toBe(true);
    expect(button.textContent).toContain("正在打开浏览器");
    // 连点被双重拦下：disabled 元素不派发 click + starting 阶段守卫早退
    button.click();
    click("session-start");
    expect(fetchMock).toHaveBeenCalledTimes(1);

    release();
    await settle();
    expect(button.disabled).toBe(true); // 会话进行中仍禁用 start
    expect(document.querySelector('[data-testid="session-banner"]')).not.toBeNull();
  });

  // ============ 自由浏览（打开浏览器，record=false）============

  it("关闭自动登录时也可先打开浏览器，再切换到点击录制", async () => {
    const fetchMock = stubFetch(async (url) => url.includes("/config-session/stop")
      ? jsonResponse({ error: { code: "CONFLICT", message: "无活跃配置会话" } }, { status: 409 })
      : jsonResponse({ data: { started: true } }));
    await mountHost();
    click("session-open");
    await settle();
    expect(document.querySelector('[data-testid="session-banner"]')?.textContent).toContain("浏览器已打开");
    click("session-start");
    await settle();
    expect(fetchMock.mock.calls.map(([url]) => url.split("/config-session/")[1])).toEqual([
      "start?record=false",
      "stop?discard=true",
      "start?click_only=true",
    ]);
    expect(document.querySelector('[data-testid="session-banner"]')?.textContent).toContain("正在录制登录点击");
    expect(toggleChecked()).toBe("false");
  });

  it("自由浏览：start 带 ?record=false，横幅为自由浏览文案，关闭浏览器走 discard=true", async () => {
    const urls: string[] = [];
    stubFetch((url) => {
      urls.push(url);
      if (url.includes("/config-session/start")) {
        return Promise.resolve(jsonResponse({ data: { started: true } }));
      }
      // 自由浏览关闭的回包无录制可采纳：响应内容应被整路丢弃
      return Promise.resolve(
        jsonResponse({ data: { recorded_count: 0, truncated: false, persistent_session_enabled: true } }),
      );
    });
    await mountHost({ enabled: true, recorded_count: 2 });

    click("session-open");
    await settle();
    // start 契约：自由浏览必须带 record=false（后端不注入录制器）
    expect(urls.some((u) => u.includes("/config-session/start?record=false"))).toBe(true);
    // 横幅为自由浏览文案 + 只有「关闭浏览器」（无保存登录点击/放弃录制动作）
    const banner = document.querySelector('[data-testid="session-banner"]');
    expect(banner?.textContent).toContain("浏览器已打开");
    expect(banner?.textContent).toContain("用同一份数据重新打开浏览器");
    expect(document.querySelector('[data-testid="session-close"]')).not.toBeNull();
    expect(document.querySelector('[data-testid="session-finish"]')).toBeNull();
    expect(document.querySelector('[data-testid="session-abandon"]')).toBeNull();

    click("session-close");
    await settle();
    // 关闭走 discard=true；既有录制数展示不动
    expect(urls.some((u) => u.includes("/config-session/stop?discard=true"))).toBe(true);
    expect(document.querySelector('[data-testid="session-banner"]')).toBeNull();
    expect(document.querySelector('[data-testid="session-count"]')?.textContent).toContain("已录制");
    expect(document.querySelector('[data-testid="session-error"]')).toBeNull();
  });

  it("自由浏览 start 409：toast 固定文案「配置会话进行中，请先关闭」，不占用就地错误区", async () => {
    stubFetch(() =>
      Promise.resolve(
        jsonResponse({ error: { code: "CONFLICT", message: "已存在活跃配置会话" } }, { status: 409 }),
      ),
    );
    const { toast } = useToast();
    await mountHost({ enabled: true });
    click("session-open");
    await settle();
    expect(toast.message).toBe("配置会话进行中，请先关闭");
    expect(toast.success).toBe(false);
    expect(document.querySelector('[data-testid="session-error"]')).toBeNull();
    // 失败后回到 idle：按钮恢复可用
    expect(document.querySelector<HTMLButtonElement>('[data-testid="session-open"]')?.disabled).toBe(false);
  });

  it("自由浏览关闭时 stop 409（用户已直接关窗）静默收场", async () => {
    stubFetch((url) => {
      if (url.includes("/config-session/start")) {
        return Promise.resolve(jsonResponse({ data: { started: true } }));
      }
      return Promise.resolve(
        jsonResponse({ error: { code: "CONFLICT", message: "无活跃配置会话" } }, { status: 409 }),
      );
    });
    await mountHost({ enabled: true });
    click("session-open");
    await settle();
    click("session-close");
    await settle();
    expect(document.querySelector('[data-testid="session-banner"]')).toBeNull();
    expect(document.querySelector('[data-testid="session-error"]')).toBeNull();
  });
});
