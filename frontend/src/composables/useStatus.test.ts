/**
 * 状态快照映射与新鲜度防护的单元测试。
 * fetchStatus 是唯一诚实路径：mock monitorApi 返回后端原始快照，
 * 断言累计字段映射、过期轮询丢弃（B6/P14）与首败通知（F3）。
 *
 * useStatus 是模块级单例：用例共享 appliedVersion/appliedUptime，
 * 按声明顺序执行（先新鲜快照，再过期丢弃，最后失败通知）。
 */
import { describe, it, expect, vi } from "vitest";
import type { StatusSnapshot } from "../api/types";
import { ApiError } from "../api/client";

const fetchStatusMock = vi.fn();
const fetchAutostartMock = vi.fn(async () => ({
  platform: "windows",
  enabled: true,
  method: "计划任务",
  location: "",
  runtime_mode: "full",
}));

vi.mock("../api", () => ({
  // 桩不转发实参：裸 vi.fn() 的重载签名无法摊开 unknown[]，而 fetchStatus 本就无参调用
  monitorApi: { fetchStatus: () => fetchStatusMock() },
  autostartApi: { fetchStatus: () => fetchAutostartMock() },
}));

const { useStatus } = await import("./useStatus");
const { useNotifications } = await import("./useNotifications");

const { status, autostart, networkStatus, networkStatusText, networkAllGood, updateStatus, fetchStatus, fetchAutostart } =
  useStatus();
const { notifications } = useNotifications();

/** 后端原始快照形态（fetchStatus 入参，未经映射） */
function backendRaw(overrides: Record<string, unknown> = {}): Record<string, unknown> {
  return {
    engine_state: "running",
    network_status: "online",
    probe_total: 7,
    login_total: 3,
    consecutive_failures: 1,
    retry_count: 2,
    monitoring_seconds: 10,
    uptime_seconds: 100,
    last_check_time: "2026-09-07 12:00:00",
    snapshot_version: 5,
    ...overrides,
  };
}

describe("fetchStatus 映射", () => {
  it("应用新鲜快照并映射累计字段", async () => {
    fetchStatusMock.mockResolvedValue(backendRaw());
    await fetchStatus();

    expect(status.monitoring).toBe(true);
    expect(status.network_connected).toBe(true);
    expect(status.network_check_count).toBe(7);
    expect(status.login_attempt_count).toBe(3);
    expect(status.runtime_seconds).toBe(100);
    expect(networkStatus.value).toBe("connected");
    expect(networkStatusText.value).toBe("公网连接正常");
    expect(networkAllGood.value).toBe(true);
  });

  it("门户劫持/离线/暂停时非全好态，说明行应直显", async () => {
    fetchStatusMock.mockResolvedValue(backendRaw({ network_status: "captive_portal" }));
    await fetchStatus();
    expect(networkStatusText.value).toBe("需要校园网认证");
    expect(networkAllGood.value).toBe(false);

    fetchStatusMock.mockResolvedValue(backendRaw({ network_status: "offline" }));
    await fetchStatus();
    expect(networkAllGood.value).toBe(false);

    // 恢复 online 基线：后续“旧响应被丢弃”用例依赖前面用例留下的 online 状态
    fetchStatusMock.mockResolvedValue(backendRaw());
    await fetchStatus();
  });

  it("旧版本轮询响应被丢弃，不回退状态", async () => {
    fetchStatusMock.mockResolvedValue(
      backendRaw({ snapshot_version: 4, network_status: "offline", probe_total: 99 }),
    );
    await fetchStatus();

    expect(status.network_state).toBe("online");
    expect(status.network_check_count).toBe(7);
  });

  it("无版本号旧后端按 uptime 比较：更早丢弃更新应用", async () => {
    fetchStatusMock.mockResolvedValue(
      backendRaw({ snapshot_version: undefined, uptime_seconds: 50, network_status: "offline" }),
    );
    await fetchStatus();
    expect(status.network_state).toBe("online");

    fetchStatusMock.mockResolvedValue(
      backendRaw({
        snapshot_version: undefined,
        uptime_seconds: 200,
        network_status: "offline",
        probe_total: 8,
      }),
    );
    await fetchStatus();
    expect(status.network_state).toBe("offline");
    expect(status.network_check_count).toBe(8);
    expect(networkStatusText.value).toBe("网络暂不可达");
  });
});

describe("updateStatus 权威推送", () => {
  it("版本号更旧也照单应用", () => {
    updateStatus(
      backendRaw({ snapshot_version: 1, network_status: "captive_portal", probe_total: 9 }) as unknown as Partial<StatusSnapshot>,
    );
    expect(status.network_state).toBe("captive_portal");
    expect(status.network_check_count).toBe(9);
    expect(networkStatusText.value).toBe("需要校园网认证");
  });

  it("暂停仅改变引擎行为，不覆盖最近一次网络事实", () => {
    updateStatus(
      backendRaw({
        snapshot_version: 2,
        network_status: "online",
        pause_active: true,
      }) as unknown as Partial<StatusSnapshot>,
    );
    expect(status.network_state).toBe("online");
    expect(networkStatus.value).toBe("checking");
    expect(networkStatusText.value).toBe("自动监测已暂停");
  });

  it("冷却剩余时间会本地递减，重复快照不重置倒计时", () => {
    vi.useFakeTimers();
    updateStatus(
      backendRaw({
        snapshot_version: 3,
        network_status: "captive_portal",
        cooling_down: true,
        cooling_down_remaining: 5,
      }) as unknown as Partial<StatusSnapshot>,
    );
    vi.advanceTimersByTime(2100);
    expect(status.cooling_down_remaining).toBe(3);

    updateStatus(
      backendRaw({
        snapshot_version: 4,
        network_status: "captive_portal",
        cooling_down: true,
        cooling_down_remaining: 5,
      }) as unknown as Partial<StatusSnapshot>,
    );
    vi.advanceTimersByTime(1000);
    expect(status.cooling_down_remaining).toBe(2);

    updateStatus(
      backendRaw({
        snapshot_version: 5,
        cooling_down: false,
        cooling_down_remaining: null,
      }) as unknown as Partial<StatusSnapshot>,
    );
    vi.useRealTimers();
  });
});

describe("fetchAutostart 与失败通知", () => {
  it("合并自启动状态", async () => {
    await fetchAutostart();
    expect(autostart.enabled).toBe(true);
    expect(autostart.platform).toBe("windows");
  });

  it("系统状态读取失败不能保留绿色开关，恢复后清除错误", async () => {
    fetchAutostartMock.mockRejectedValueOnce(new Error("注册表读取失败"));
    await fetchAutostart();
    expect(autostart.enabled).toBe(false);
    expect(autostart.state).toBe("unknown");
    expect(autostart.error).toContain("无法读取");
    await fetchAutostart();
    expect(autostart.enabled).toBe(true);
    expect(autostart.error).toBeUndefined();
    expect(autostart.state).toBeUndefined();
  });

  it("首次失败通知一次，后续失败静默且状态不变", async () => {
    const before = notifications.length;
    fetchStatusMock.mockRejectedValueOnce(new Error("down"));
    await fetchStatus();
    expect(notifications.length).toBe(before + 1);
    expect(status.network_state).toBe("online");

    fetchStatusMock.mockRejectedValueOnce(new Error("down"));
    await fetchStatus();
    expect(notifications.length).toBe(before + 1);
  });

  it("401 失败静默（P2-7）：不发「无法连接到服务器」误导通知，鉴权恢复后也不报失联", async () => {
    // 先回一次成功：把上一用例遗留的连败状态清账（这一次「已重新连接」是合法通知）
    fetchStatusMock.mockResolvedValue(backendRaw({ snapshot_version: 6 }));
    await fetchStatus();
    const before = notifications.length;

    // 401 = 凭据未就绪/失效（request() 内部已重取重试过一次），不是后端没起
    fetchStatusMock.mockRejectedValueOnce(new ApiError("未授权", 401));
    await fetchStatus();
    expect(notifications.length).toBe(before);

    // 恢复成功：401 从未向用户报过失联，也不该弹「已重新连接」
    fetchStatusMock.mockResolvedValue(backendRaw({ snapshot_version: 7 }));
    await fetchStatus();
    expect(notifications.length).toBe(before);
    expect(status.network_state).toBe("online");
  });
});

describe("后端重启前后的快照", () => {
  it("实时连接不可用时，轮询仍能切换到新实例并清除上一轮检测", async () => {
    fetchStatusMock.mockResolvedValueOnce(backendRaw({ runtime_id: "run-a", snapshot_version: 900 }));
    await fetchStatus();
    fetchStatusMock.mockResolvedValueOnce(backendRaw({
      runtime_id: "run-b", snapshot_version: 1, uptime_seconds: 0, engine_state: "stopped",
      network_status: "unknown", probe_total: 0, last_check_time: null, last_probe_evidence: null,
    }));
    await fetchStatus();
    expect(status.monitoring).toBe(false);
    expect(status.network_check_count).toBe(0);
    expect(status.last_check_time).toBeNull();
  });

  it("新实例推送接管后丢弃迟到的旧请求和同实例旧推送", async () => {
    let respond!: (value: Record<string, unknown>) => void;
    fetchStatusMock.mockImplementationOnce(() => new Promise((resolve) => { respond = resolve; }));
    const beforeRestart = fetchStatus();

    updateStatus(backendRaw({ runtime_id: "run-c", snapshot_version: 2, probe_total: 2 }));
    respond(backendRaw({ runtime_id: "run-b", snapshot_version: 1000, probe_total: 900 }));
    await beforeRestart;
    expect(status.network_check_count).toBe(2);
    updateStatus(backendRaw({ runtime_id: "run-b", snapshot_version: 1001, probe_total: 901 }));
    expect(status.network_check_count).toBe(2);
    updateStatus(backendRaw({ runtime_id: "run-c", snapshot_version: 1, probe_total: 1 }));
    expect(status.network_check_count).toBe(2);
  });
});
