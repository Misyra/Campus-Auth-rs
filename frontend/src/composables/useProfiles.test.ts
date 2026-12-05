/**
 * `openActiveProfileForEdit` 的单元测试：进入「方案」页自动展示当前方案的护栏。
 *
 * 最关键的一条是「列表未就绪时不得打开」——`showProfileEditor` 对缺失 id 的既有
 * 语义是「打开空白新建表单」，若自动打开走进那条分支，用户会看到一个空表单
 * 并以为配置丢了。这里用桩把两条路径区分开。
 */
import { describe, it, expect, vi, beforeEach } from "vitest";

// `vi.mock` 工厂会被提升到 import 之前，故桩函数必须经 `vi.hoisted` 先建出来，
// 否则工厂里读到的还是未初始化的 `const`（TDZ 报错）
const { getMock, listMock, toastMock, saveMock, createMock, detectMock } = vi.hoisted(() => ({
  getMock: vi.fn(),
  listMock: vi.fn(),
  toastMock: vi.fn(),
  saveMock: vi.fn(),
  createMock: vi.fn(),
  detectMock: vi.fn(),
}));

vi.mock("../api", () => ({
  profilesApi: {
    list: () => listMock(),
    get: (id: string) => getMock(id),
    save: (id: string, payload: unknown) => saveMock(id, payload),
    create: (id: string, payload: unknown) => createMock(id, payload),
    delete: vi.fn(),
    setActive: vi.fn(),
    detect: (requestWifiAccess: boolean, signal?: AbortSignal) => detectMock(requestWifiAccess, signal),
    toggleAutoSwitch: vi.fn(),
    export: vi.fn(),
    import: vi.fn(),
  },
}));

vi.mock("../utils/file", () => ({
  pickFile: vi.fn(),
}));

// useConfirm：confirmDiscardIfDirty 走这里，桩成「确认放弃」以放行
vi.mock("./useConfirm", () => ({
  useConfirm: () => ({ confirm: vi.fn(async () => true) }),
}));
vi.mock("./useToast", () => ({
  useToast: () => ({ toastOnly: toastMock }),
}));

const { useProfiles } = await import("./useProfiles");

const p = useProfiles();

function summary(id: string, name: string) {
  return {
    id,
    name,
    username: "",
    isp: "",
    active_task: "",
    active_http_task: "",
    active_script_task: "",
    login_channel: "browser" as const,
    gateway_ip: "",
    wifi_ssid: "",
    auth_url: "",
    trigger_url: "",
  };
}

beforeEach(() => {
  getMock.mockReset();
  listMock.mockReset();
  detectMock.mockReset();
  p.editingProfile.value = null;
  p.profiles.value = {};
  p.activeProfileId.value = "default";
  p.profilesLoaded.value = false;
  p.profilesLoadFailed.value = false;
});

describe("编辑方案的请求归属", () => {
  it("快速切换时迟到的详情不会替换已打开的方案", async () => {
    const first = summary("first", "方案一");
    const second = summary("second", "方案二");
    p.profiles.value = { first, second };
    let resolveFirst!: () => void;
    let markRequested!: () => void;
    const started = new Promise<void>((resolve) => { markRequested = resolve; });
    getMock.mockImplementationOnce(() => new Promise((resolve) => {
      resolveFirst = () => resolve({ settings: first, has_password: true });
      markRequested();
    }));
    const older = p.showProfileEditor("first");
    await started;
    getMock.mockResolvedValueOnce({ settings: second, has_password: false });
    expect(await p.showProfileEditor("second")).toBe(true);
    resolveFirst();
    expect(await older).toBe(false);
    expect(p.editingProfile.value?.id).toBe("second");
    expect(p.editorHasPassword.value).toBe(false);
  });

  it("切换方案后忽略上一份草稿的检测，当前方案仍能检测", async () => {
    const first = summary("first", "方案一");
    const second = summary("second", "方案二");
    p.profiles.value = { first, second };
    getMock
      .mockResolvedValueOnce({ settings: first, has_password: false })
      .mockResolvedValueOnce({ settings: second, has_password: false });
    await p.showProfileEditor("first");

    let resolveOld!: () => void;
    detectMock.mockImplementationOnce(() => new Promise((resolve) => {
      resolveOld = () => resolve({ gateway_ip: "192.0.2.1", ssid: "Campus-A" });
    }));
    const older = p.detectNetworkForEditor();
    await p.showProfileEditor("second");
    expect((detectMock.mock.calls[0][1] as AbortSignal).aborted).toBe(true);

    const matching = { gateway_ip: "192.0.2.2", ssid: "Campus-B" };
    detectMock.mockResolvedValueOnce(matching);
    await p.detectNetworkForEditor();
    resolveOld();
    await older;
    expect(p.editorDetectResult.value).toEqual(matching);
    expect(p.editingProfile.value?.id).toBe("second");
  });

  it("检测失败和成功但无网络信息分别可判定，重试保留已有匹配条件", async () => {
    const profile = { ...summary("default", "默认网络"), gateway_ip: "192.0.2.1", wifi_ssid: "Campus-A" };
    p.profiles.value = { default: profile };
    getMock.mockResolvedValueOnce({ settings: profile, has_password: false });
    await p.showProfileEditor("default");

    detectMock.mockRejectedValueOnce(new Error("检测服务不可用"));
    await p.detectNetworkForEditor();
    expect(p.editorDetectResult.value).toBe("failed");

    const noNetwork = { gateway_ip: null, ssid: null };
    detectMock.mockResolvedValueOnce(noNetwork);
    await p.detectNetworkForEditor();
    expect(p.editorDetectResult.value).toEqual(noNetwork);
    expect(p.editingProfile.value).toMatchObject({ gateway_ip: "192.0.2.1", wifi_ssid: "Campus-A" });
  });
});

describe("方案列表加载", () => {
  it("首次失败与成功返回的空列表分别可判定", async () => {
    listMock.mockRejectedValueOnce(new Error("服务不可用"));
    await p.fetchProfiles(true);
    expect(p.profilesLoaded.value).toBe(false);
    expect(p.profilesLoadFailed.value).toBe(true);
    expect(p.profilesLoading.value).toBe(false);

    listMock.mockResolvedValueOnce({ profiles: {}, active_profile: "", auto_switch: false });
    await p.fetchProfiles(true);
    expect(p.profilesLoaded.value).toBe(true);
    expect(p.profilesLoadFailed.value).toBe(false);
    expect(p.profiles.value).toEqual({});
  });

  it("刷新失败保留已有方案，过期响应不能覆盖随后成功的重试", async () => {
    const original = { default: summary("default", "原方案") };
    const updated = { default: summary("default", "重试后的方案") };
    listMock.mockResolvedValueOnce({ profiles: original, active_profile: "default", auto_switch: false });
    await p.fetchProfiles(true);
    listMock.mockRejectedValueOnce(new Error("刷新失败"));
    await p.fetchProfiles(true);
    expect(p.profiles.value).toEqual(original);
    expect(p.profilesLoadFailed.value).toBe(true);

    let releaseOld!: () => void;
    listMock.mockImplementationOnce(() => new Promise((resolve) => {
      releaseOld = () => resolve({ profiles: original, active_profile: "default", auto_switch: false });
    }));
    const oldRequest = p.fetchProfiles(true);
    listMock.mockResolvedValueOnce({ profiles: updated, active_profile: "default", auto_switch: false });
    await p.fetchProfiles(true);
    releaseOld();
    await oldRequest;
    expect(p.profiles.value).toEqual(updated);
    expect(p.profilesLoadFailed.value).toBe(false);
  });
});

describe("openActiveProfileForEdit", () => {
  it("方案列表未加载（活跃方案不在列表里）时不打开，避免退化成空白新建表单", async () => {
    // activeProfileId 初始恒为 "default"，但 profiles 为空 = 尚未拉取成功
    p.activeProfileId.value = "default";
    p.profiles.value = {};

    const opened = await p.openActiveProfileForEdit();

    expect(opened).toBe(false);
    expect(p.editingProfile.value).toBeNull();
    // 关键：绝不能调 GET 去"加载方案"——那正是会静默变新建草稿的路径
    expect(getMock).not.toHaveBeenCalled();
  });

  it("列表已加载时打开活跃方案，且带 has_password 状态", async () => {
    p.profiles.value = { default: summary("default", "默认网络") };
    p.activeProfileId.value = "default";
    getMock.mockResolvedValue({
      settings: { id: "default", name: "默认网络", username: "20230001", password: "" },
      has_password: true,
    });

    const opened = await p.openActiveProfileForEdit();

    expect(opened).toBe(true);
    expect(getMock).toHaveBeenCalledWith("default");
    expect(p.editingProfile.value?.id).toBe("default");
    expect(p.editingProfile.value?._isNew).toBe(false);
    expect(p.editorHasPassword.value).toBe(true);
  });

  it("活跃方案是 A 时打开 A（而非列表首项）", async () => {
    p.profiles.value = {
      default: summary("default", "默认网络"),
      dorm: summary("dorm", "宿舍"),
    };
    p.activeProfileId.value = "dorm";
    getMock.mockResolvedValue({
      settings: { id: "dorm", name: "宿舍", username: "u", password: "" },
      has_password: false,
    });

    await p.openActiveProfileForEdit();

    expect(getMock).toHaveBeenCalledWith("dorm");
    expect(p.editingProfile.value?.id).toBe("dorm");
  });

  it("已有草稿时直接复用，不重载也不弹「放弃未保存」确认", async () => {
    p.profiles.value = { default: summary("default", "默认网络") };
    p.activeProfileId.value = "default";
    // 模拟用户上次在本页编到一半
    p.editingProfile.value = {
      ...summary("default", "默认网络"),
      username: "半成品",
      password: "",
      auth_url: "",
      trigger_url: "",
      login_channel: "http" as const,
      active_http_task: "dorm-portal",
      _isNew: false,
    };

    const opened = await p.openActiveProfileForEdit();

    expect(opened).toBe(true);
    // 复用而非重载：重载会走 confirmDiscardIfDirty，等于每次回页都问是否丢弃
    expect(getMock).not.toHaveBeenCalled();
    expect(p.editingProfile.value?.username).toBe("半成品");
  });

  it("活跃方案加载失败时返回 false 且不留草稿", async () => {
    p.profiles.value = { default: summary("default", "默认网络") };
    p.activeProfileId.value = "default";
    getMock.mockRejectedValue(new Error("network down"));

    const opened = await p.openActiveProfileForEdit();

    expect(opened).toBe(false);
    expect(p.editingProfile.value).toBeNull();
  });
});

describe("保存方案的「渠道 → 任务」闸口", () => {
  /** 一份可保存的草稿（账号密码齐、ID 合法），按需覆盖渠道与绑定 */
  function draft(overrides: Record<string, unknown> = {}) {
    return {
      ...summary("dorm", "宿舍"),
      username: "20230001",
      password: "pw",
      _isNew: true,
      ...overrides,
    };
  }

  /** 最后一条 toast 的文案（toastOnly(ok, msg) 的第二参） */
  function lastToast(): string {
    const call = toastMock.mock.calls.at(-1);
    return String(call?.[1] ?? "");
  }

  it("脚本渠道未绑定脚本任务时拒绝保存，且一个请求都不发", async () => {
    // 脚本渠道没有内置兜底任务：放过去只会在登录那一刻失败，失败点还离配置很远
    p.editingProfile.value = draft({ login_channel: "script" as const, active_script_task: "" });

    const ok = await p.saveProfile();

    expect(ok).toBe(false);
    expect(createMock).not.toHaveBeenCalled();
    expect(saveMock).not.toHaveBeenCalled();
    expect(lastToast()).toContain("脚本任务");
  });

  it("脚本渠道绑定后放行，并把绑定一起提交（新建走 create）", async () => {
    createMock.mockResolvedValue({ message: "ok" });
    listMock.mockResolvedValue({ profiles: {}, active_profile: "default", auto_switch: false });
    p.editingProfile.value = draft({
      login_channel: "script" as const,
      active_script_task: "portal-login",
    });

    const ok = await p.saveProfile();

    expect(ok).toBe(true);
    const payload = createMock.mock.calls[0]?.[1] as Record<string, unknown>;
    expect(payload.login_channel).toBe("script");
    expect(payload.active_script_task).toBe("portal-login");
  });

  it("新建和编辑都保存同一份出口、网卡和 DNS，重载后保留", async () => {
    const network = { mode: "interface" as const, interface_id: "adapter-guid", proxy_url: "", dns_servers: ["10.0.0.53"] };
    createMock.mockResolvedValue({ message: "ok" });
    saveMock.mockResolvedValue({ message: "ok" });
    listMock.mockResolvedValue({ profiles: {}, active_profile: "default", auto_switch: false });
    p.editingProfile.value = draft({ network });
    expect(await p.saveProfile()).toBe(true);
    expect(createMock.mock.calls.at(-1)?.[1].network).toEqual(network);
    p.editingProfile.value = draft({ network, _isNew: false });
    expect(await p.saveProfile()).toBe(true);
    expect(saveMock.mock.calls.at(-1)?.[1].network).toEqual(network);
    p.profiles.value = { dorm: summary("dorm", "宿舍") };
    getMock.mockResolvedValue({ settings: { ...draft(), network }, has_password: true });
    await p.showProfileEditor("dorm");
    expect(p.editingProfile.value?.network).toEqual(network);
  });

  it("直连渠道的既有闸口未被新分支放宽（回归）", async () => {
    p.editingProfile.value = draft({ login_channel: "http" as const, active_http_task: "" });

    expect(await p.saveProfile()).toBe(false);
    expect(lastToast()).toContain("HTTP 登录任务");
  });
});
