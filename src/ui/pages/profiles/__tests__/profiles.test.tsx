import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { MemoryRouter } from "react-router";
import { describe, expect, it, vi } from "vitest";
import { TransportProvider } from "../../../transport/context";
import type { CommandName, ControlTransport } from "../../../transport/types";
import { ProfileForm } from "../../profile-edit/profile-form";
import { IsolationProof, ProfileCard, ProfileStatus } from "../profile-card";
import type { Profile } from "../profile-model";

function createTransport(command: ControlTransport["command"]): ControlTransport {
  return { command, subscribe: async () => () => undefined };
}
function createCommandMock(implementation: () => Promise<unknown> = async () => undefined) {
  const mock = vi.fn(async (_name: string, _args?: unknown) => implementation());
  return { mock, command: mock as unknown as ControlTransport["command"] };
}

/** 表单挂载时会读能力清单；断言写命令次数时必须排除这类只读调用。 */
function callsTo(mock: ReturnType<typeof vi.fn>, name: string) {
  return mock.mock.calls.filter(([command]) => command === name).length;
}
function renderForm(command: ControlTransport["command"]) {
  return render(
    <MemoryRouter initialEntries={["/profiles/new"]}>
      <TransportProvider value={createTransport(command)}>
        <ProfileForm />
      </TransportProvider>
    </MemoryRouter>,
  );
}

function renderEditForm(command: ControlTransport["command"], profile: Profile) {
  return render(
    <MemoryRouter initialEntries={[`/profiles/${profile.id}`]}>
      <TransportProvider value={createTransport(command)}>
        <ProfileForm profile={profile} profileId={profile.id} />
      </TransportProvider>
    </MemoryRouter>,
  );
}

describe("ProfileStatus", () => {
  it.each([
    ["starting", "启动中"],
    ["running", "运行中"],
    ["stopping", "停止中"],
    ["stopped", "已停止"],
    ["crashed", "已崩溃"],
    ["failed", "启动失败"],
  ] as const)("renders %s with text and a status dot", (state, label) => {
    const { container } = render(<ProfileStatus state={state} />);
    expect(screen.getByText(label)).toBeInTheDocument();
    expect(container.querySelector(".profile-status__dot")).toBeInTheDocument();
    expect(container.querySelector(`.profile-status--${state}`)).toBeInTheDocument();
  });
});

describe("Profile proof semantics", () => {
  it("keeps unknown isolation visually distinct from stopped runtime", () => {
    const unknown = render(<IsolationProof isolation="unknown" />);
    const unknownProof = unknown.container.querySelector(".proof-segment");
    expect(unknownProof).toHaveClass("proof-segment--unknown");
    expect(unknownProof).toHaveTextContent("未确认");
    unknown.unmount();
    const stopped = render(<ProfileStatus state="stopped" />);
    const stoppedStatus = stopped.container.querySelector(".profile-status");
    expect(stoppedStatus).toHaveClass("profile-status--stopped");
    expect(stoppedStatus).toHaveTextContent("已停止");
    expect(stoppedStatus).not.toHaveClass("proof-segment--unknown");
  });
});

function profileFixture(overrides: Partial<Profile> = {}): Profile {
  return {
    id: "01JPROFILE0000000000000000",
    name: "Slice",
    group_id: null,
    tags: [],
    notes: null,
    fingerprint: {
      schema_version: 2,
      seed: 42,
      platform: "macos",
      platform_version: "14.5",
      brand: "Edge",
      brand_version: "148.0.0.0",
      hardware_concurrency: 12,
      languages: ["en-US", "en"],
      timezone: "America/Los_Angeles",
      window: { width: 1440, height: 900 },
      webrtc: { disable_non_proxied_udp: true },
      network: { doh_mode: "disabled", ipv6_mode: "block" },
    },
    kernel_version: "148.0.7778.215",
    proxy_id: null,
    mode: "headful",
    status: "active",
    isolation: "unknown",
    direct: true,
    reduced_assurance: true,
    limitations: ["Host-bound screen size remains observable."],
    created_at: "2026-01-01T00:00:00Z",
    updated_at: "2026-01-01T00:00:00Z",
    ...overrides,
  };
}

/// 只应答 `runtime_status`；其余命令返回 `null`，卡片不依赖它们。
function stubStatus(state: string, isolation: string): ControlTransport["command"] {
  return async <T,>(name: CommandName): Promise<T> => {
    if (name === "runtime_status") return { state, isolation } as T;
    return null as T;
  };
}

function renderCard(
  command: ControlTransport["command"],
  profile = profileFixture(),
  onNotice?: (message: string | null) => void,
) {
  return render(
    <MemoryRouter initialEntries={["/profiles"]}>
      <TransportProvider value={createTransport(command)}>
        <ProfileCard profile={profile} onNotice={onNotice} />
      </TransportProvider>
    </MemoryRouter>,
  );
}

describe("Profile assurance (FP-008)", () => {
  it("shows reduced assurance as a badge rather than leaving it API-only", () => {
    const reduced = renderCard(stubStatus("stopped", "unknown"));
    expect(reduced.getByText("降低保证")).toBeInTheDocument();
    expect(reduced.container.querySelector(".assurance-badge--reduced")).toBeInTheDocument();
    reduced.unmount();
  });

  it("shows full assurance when the profile keeps its guarantees", () => {
    const full = renderCard(
      stubStatus("stopped", "enforced"),
      profileFixture({ proxy_id: "proxy-1", direct: false, reduced_assurance: false }),
    );
    expect(full.getByText("完整保证")).toBeInTheDocument();
    expect(full.container.querySelector(".assurance-badge--full")).toBeInTheDocument();
    // 保真：这一份数据不允许同时出现降低保证的文案。
    expect(full.queryByText("降低保证")).not.toBeInTheDocument();
    full.unmount();
  });
});

describe("ProfileCard runtime controls", () => {
  it("calls runtime_start and shows running with the direct-mode disclosure", async () => {
    const calls: string[] = [];
    const command = vi.fn(async (name: string) => {
      calls.push(name);
      if (name === "runtime_status") return { state: "stopped", isolation: "unknown" };
      if (name === "runtime_start")
        return {
          runtimeId: "rt-01JPROFILE0000000000000000",
          state: "running",
          isolation: "enforced",
          reducedAssurance: true,
          disclosures: ["direct mode: no proxy-level DNS or fail-closed guarantee"],
        };
      throw new Error(`unexpected command ${name}`);
    }) as unknown as ControlTransport["command"];

    renderCard(command);
    fireEvent.click(await screen.findByRole("button", { name: "启动" }));

    await waitFor(() => expect(calls).toContain("runtime_start"));
    expect(await screen.findByText("运行中")).toBeInTheDocument();
    expect(
      await screen.findByText(/direct mode: no proxy-level DNS or fail-closed guarantee/),
    ).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "停止" })).toBeEnabled();
  });

  it("calls runtime_stop when the runtime is running", async () => {
    const calls: string[] = [];
    const command = vi.fn(async (name: string) => {
      calls.push(name);
      if (name === "runtime_status") return { state: "running", isolation: "enforced" };
      if (name === "runtime_stop") return { state: "stopped", isolation: "unknown" };
      throw new Error(`unexpected command ${name}`);
    }) as unknown as ControlTransport["command"];

    renderCard(command);
    fireEvent.click(await screen.findByRole("button", { name: "停止" }));

    await waitFor(() => expect(calls).toContain("runtime_stop"));
    expect(await screen.findByText("已停止")).toBeInTheDocument();
  });

  // PRD-FR-056
  it("surfaces a stable error code instead of pretending the runtime started", async () => {
    const command = vi.fn(async (name: string) => {
      if (name === "runtime_status") return { state: "stopped", isolation: "unknown" };
      if (name === "runtime_start")
        throw { code: "KERNEL_NOT_FOUND", message: "kernel executable is missing" };
      throw new Error(`unexpected command ${name}`);
    }) as unknown as ControlTransport["command"];

    renderCard(command);
    fireEvent.click(await screen.findByRole("button", { name: "启动" }));

    expect(await screen.findByRole("alert")).toHaveTextContent("KERNEL_NOT_FOUND");
    expect(screen.getByText("已停止")).toBeInTheDocument();
  });
});

describe("ProfileForm safeguards", () => {
  // 名称留空是「自动生成」，不是校验失败：创建时补一个未被占用的 `档案 N`。
  it("creates with a generated name when the name is left blank", async () => {
    const { command, mock } = createCommandMock();
    renderForm(command);
    fireEvent.submit(
      screen.getByRole("button", { name: "创建档案" }).closest("form") as HTMLFormElement,
    );
    await waitFor(() => expect(callsTo(mock, "profiles_create")).toBe(1));
    const [, args] = mock.mock.calls.find(([name]) => name === "profiles_create") ?? [];
    expect((args as { input: { name: string } }).input.name).toBe("档案 1");
    expect(screen.queryByText("请输入档案名称")).not.toBeInTheDocument();
  });

  it("picks the smallest unused number for the generated name", async () => {
    const { command, mock } = createCommandMock();
    mock.mockImplementation(async (name: string) => {
      if (name === "profiles_list") return { items: [{ name: "档案 1" }, { name: "档案 3" }] };
      return undefined;
    });
    renderForm(command);
    fireEvent.submit(
      screen.getByRole("button", { name: "创建档案" }).closest("form") as HTMLFormElement,
    );
    await waitFor(() => expect(callsTo(mock, "profiles_create")).toBe(1));
    const [, args] = mock.mock.calls.find(([name]) => name === "profiles_create") ?? [];
    expect((args as { input: { name: string } }).input.name).toBe("档案 2");
  });

  // PRD-FR-009：新建时默认宿主对齐画像。Linux 宿主上留成 macOS 会在启动时
  // 被 `FINGERPRINT_INVALID`（跨系统画像需显式确认）拒绝，而表单没有确认控件。
  it("defaults the persona to the host platform", async () => {
    const { command, mock } = createCommandMock();
    mock.mockImplementation(async (name: string) => {
      if (name === "kernel_capabilities")
        return {
          kernelVersion: "148.0.7778.215",
          platform: "linux-x86_64",
          sandboxKind: "namespace",
          headlessChromeUaPatch: true,
          limitations: [],
          knownIssues: [],
          seedDerived: [],
          traitClasses: {
            explicit: [],
            derived: [],
            hostBound: [],
            mustBeHostBound: [],
            seedDifferenceKeys: [],
          },
          networkControls: { dohMode: "disabled", ipv6Mode: "block" },
          platforms: [
            {
              platform: "linux",
              brands: ["Edge"],
              hardwareConcurrency: [12],
              windowSizes: [{ width: 1280, height: 720 }],
              spoofCategories: [],
            },
            {
              platform: "macos",
              brands: ["Edge"],
              hardwareConcurrency: [12],
              windowSizes: [{ width: 1280, height: 720 }],
              spoofCategories: [],
            },
          ],
          flags: [],
        };
      return undefined;
    });
    renderForm(command);
    // 选择器是 Radix，不是原生 select：断言展示值。
    const platform = await screen.findByRole("combobox", { name: "平台" });
    expect(platform).toHaveTextContent("Linux");
  });

  // Web 传输层没有 `kernel_capabilities` 端点。缺清单时仍要从
  // `kernels_expectation` 读到宿主平台，否则表单会退回一个启动必被拒的画像。
  it("falls back to the kernel expectation when the manifest is unavailable", async () => {
    const { command, mock } = createCommandMock();
    mock.mockImplementation(async (name: string) => {
      if (name === "kernel_capabilities") throw { code: "COMMAND_UNSUPPORTED" };
      if (name === "kernels_expectation") return { platform: "linux-x86_64" };
      return undefined;
    });
    renderForm(command);
    const platform = await screen.findByRole("combobox", { name: "平台" });
    await waitFor(() => expect(platform).toHaveTextContent("Linux"));
  });

  // UI-009 的「字段错误定位」。创建时留空已改为自动命名，所以这条路径落在
  // 编辑态：清空名称必须报错，并把焦点送回该字段。
  it("focuses the name field when an edit clears it", async () => {
    const { command } = createCommandMock();
    renderEditForm(command, profileFixture());
    const name = screen.getByRole("textbox", { name: "名称" });
    fireEvent.change(name, { target: { value: "" } });
    fireEvent.submit(
      screen.getByRole("button", { name: "保存档案" }).closest("form") as HTMLFormElement,
    );
    expect(await screen.findByText("请输入档案名称")).toBeInTheDocument();
    expect(document.activeElement).toBe(name);
  });

  it("does not render credential values", async () => {
    const { command } = createCommandMock();
    renderForm(command);
    expect(screen.queryByLabelText(/密码|password/i)).not.toBeInTheDocument();
    expect(screen.getByText(/凭据不会回显/)).toBeInTheDocument();
  });
  it("asks before leaving dirty form and stays when navigation is cancelled", () => {
    const { command } = createCommandMock();
    renderForm(command);
    fireEvent.change(screen.getByRole("textbox", { name: "名称" }), {
      target: { value: "Changed" },
    });
    const confirm = vi.spyOn(window, "confirm").mockReturnValue(false);
    fireEvent.click(screen.getByRole("button", { name: "取消" }));
    expect(confirm).toHaveBeenCalledWith("有未保存的更改，确定离开吗？");
    expect(screen.getByDisplayValue("Changed")).toBeInTheDocument();
    confirm.mockRestore();
  });
  it("disables submit and sends only one command while saving", async () => {
    const { command, mock } = createCommandMock(() => new Promise(() => undefined));
    renderForm(command);
    fireEvent.change(screen.getByRole("textbox", { name: "名称" }), {
      target: { value: "One submit" },
    });
    const form = screen
      .getByRole("button", { name: "创建档案" })
      .closest("form") as HTMLFormElement;
    fireEvent.submit(form);
    fireEvent.submit(form);
    await waitFor(() => expect(callsTo(mock, "profiles_create")).toBe(1));
    expect(screen.getByRole("button", { name: "保存中…" })).toBeDisabled();
  });
  it("sends the contract's snake_case ProfileInput body on create", async () => {
    const { command, mock } = createCommandMock();
    renderForm(command);
    fireEvent.change(screen.getByRole("textbox", { name: "名称" }), {
      target: { value: "Strict" },
    });
    fireEvent.submit(
      screen.getByRole("button", { name: "创建档案" }).closest("form") as HTMLFormElement,
    );
    await waitFor(() => expect(callsTo(mock, "profiles_create")).toBe(1));
    const call = mock.mock.calls.find(([name]) => name === "profiles_create");
    const args = call?.[1];
    if (typeof args !== "object" || args === null || !("input" in args)) {
      throw new Error("profiles_create must carry an input object");
    }
    const { input } = args;
    // 两个宿主都按契约的 snake_case `ProfileInput` 解析，驼峰键会被拒。
    expect(input).not.toHaveProperty("startUrl");
    expect(input).not.toHaveProperty("automationApi");
    expect(input).toHaveProperty("start_url", undefined);
    expect(input).toHaveProperty("automation_api", false);
    // 窗口只存在于指纹里，顶层没有 `window`。
    expect(input).not.toHaveProperty("window");
    expect(input).toMatchObject({ fingerprint: { window: { width: 1440, height: 900 } } });
  });
});

/** 桌面宿主内嵌的清单形状；断言只依赖字段名，不重复内核事实。 */
const capabilitiesFixture = {
  kernelVersion: "148.0.7778.215",
  platform: "macos-arm64",
  sandboxKind: "seatbelt",
  headlessChromeUaPatch: true,
  limitations: [
    "Host-bound screen size, devicePixelRatio, color depth and font enumeration remain observable.",
  ],
  knownIssues: ["#98"],
  seedDerived: ["canvas"],
  traitClasses: {
    explicit: [],
    derived: [],
    hostBound: ["screen", "devicePixelRatio", "fonts", "plugins"],
    mustBeHostBound: ["screen", "devicePixelRatio", "fonts", "plugins"],
    seedDifferenceKeys: [],
  },
  networkControls: { dohMode: "disabled", ipv6Mode: "block" },
  platforms: [
    {
      platform: "macos",
      brands: ["Edge", "Opera"],
      hardwareConcurrency: [12],
      windowSizes: [
        { width: 1280, height: 720 },
        { width: 1440, height: 900 },
      ],
      spoofCategories: ["audio", "canvas", "gpu"],
    },
    {
      platform: "windows",
      brands: ["Edge", "Opera"],
      hardwareConcurrency: [8, 12],
      windowSizes: [{ width: 1280, height: 720 }],
      spoofCategories: ["audio"],
    },
  ],
};

function renderProfileForm(command: ControlTransport["command"]) {
  return render(
    <MemoryRouter initialEntries={["/profiles/new"]}>
      <TransportProvider value={createTransport(command)}>
        <ProfileForm />
      </TransportProvider>
    </MemoryRouter>,
  );
}

describe("capability-driven form (PRD-FR-012 / 015)", () => {
  const command = (async (name: string) => {
    if (name === "kernel_capabilities") return capabilitiesFixture;
    throw new Error(`unexpected command ${name}`);
  }) as unknown as ControlTransport["command"];

  it("renders only manifest-declared spoof categories and window sizes", async () => {
    renderProfileForm(command);
    expect(await screen.findByRole("checkbox", { name: "音频" })).toBeInTheDocument();
    expect(screen.getByRole("checkbox", { name: "画布" })).toBeInTheDocument();
    // 清单没声明 font/clientrects；内核接受参数但没有目标效果，不得出现在表单里。
    expect(screen.queryByRole("checkbox", { name: "字体" })).not.toBeInTheDocument();
    expect(screen.queryByRole("checkbox", { name: "元素尺寸" })).not.toBeInTheDocument();
    // 选择器换成 Radix 后不再是原生 <select>：断言展示值，并展开确认候选
    // 只有清单声明的两项（当前值与另一尺寸）。
    const windowSelect = screen.getByLabelText(/窗口尺寸/);
    expect(windowSelect).toHaveTextContent("1440×900");
    fireEvent.pointerDown(windowSelect, { button: 0, ctrlKey: false });
    fireEvent.click(windowSelect);
    const options = await screen.findAllByRole("option");
    expect(options).toHaveLength(2);
  });

  it("explains host-bound screen, font and cross-system limits in place", async () => {
    renderProfileForm(command);
    // 先等清单落地，否则抓到的是加载态的同一个标签，随后被替换成游离节点。
    expect(await screen.findByRole("checkbox", { name: "音频" })).toBeInTheDocument();
    expect(screen.getByText(/屏幕尺寸、设备像素比与色深来自宿主/)).toBeInTheDocument();
    expect(screen.getByText(/字体枚举结果来自宿主字体集合/)).toBeInTheDocument();
    expect(screen.getByText(/跨系统画像不是 v1 能力/)).toBeInTheDocument();
    expect(screen.getByText(/时区与语言来自宿主/)).toBeInTheDocument();
  });

  it("falls back to free-form window fields when the manifest declares no sizes", async () => {
    const empty = {
      ...capabilitiesFixture,
      platforms: [
        {
          platform: "macos",
          brands: [],
          hardwareConcurrency: [],
          windowSizes: [],
          spoofCategories: [],
        },
      ],
    };
    renderProfileForm((async (name: string) => {
      if (name === "kernel_capabilities") return empty;
      throw new Error(`unexpected command ${name}`);
    }) as unknown as ControlTransport["command"]);
    expect(await screen.findByText(/字体枚举结果来自宿主字体集合/)).toBeInTheDocument();
    expect(screen.queryByLabelText(/窗口尺寸/)).not.toBeInTheDocument();
    expect(screen.queryByRole("checkbox", { name: "音频" })).not.toBeInTheDocument();
  });
});

describe("profile deletion confirmation (PRD-FR-004 / 057)", () => {
  it("states the data-directory consequence and refuses nothing until confirmed", async () => {
    const calls: string[] = [];
    const command = vi.fn(async (name: string) => {
      calls.push(name);
      if (name === "runtime_status") return { state: "stopped", isolation: "unknown" };
      if (name === "profiles_delete") return profileFixture({ status: "deleted" });
      throw new Error(`unexpected command ${name}`);
    }) as unknown as ControlTransport["command"];
    const onNotice = vi.fn();

    renderCard(command, profileFixture(), onNotice);
    fireEvent.click(await screen.findByRole("button", { name: "删除" }));

    const dialog = await screen.findByRole("alertdialog");
    expect(dialog).toHaveTextContent("数据目录会移入回收站");
    expect(dialog).toHaveTextContent("可以用「恢复」收回");
    expect(calls).not.toContain("profiles_delete");

    // 焦点落在取消上，避免回车误删。
    expect(screen.getByRole("button", { name: "取消" })).toHaveFocus();

    fireEvent.click(screen.getByRole("button", { name: "删除到回收站" }));
    await waitFor(() => expect(calls).toContain("profiles_delete"));
    expect(onNotice).toHaveBeenCalledWith("已删除「Slice」，数据目录在回收站。");
  });

  it("keeps the dialog open and shows the stable error when deletion fails", async () => {
    const command = vi.fn(async (name: string) => {
      if (name === "runtime_status") return { state: "running", isolation: "enforced" };
      if (name === "profiles_delete")
        throw { code: "RUNTIME_CONFLICT", message: "a running profile must be stopped" };
      throw new Error(`unexpected command ${name}`);
    }) as unknown as ControlTransport["command"];

    renderCard(command);
    fireEvent.click(await screen.findByRole("button", { name: "删除" }));
    expect(await screen.findByRole("alertdialog")).toHaveTextContent("运行中的档案不能被删除");
    fireEvent.click(screen.getByRole("button", { name: "删除到回收站" }));
    expect(await screen.findByText(/RUNTIME_CONFLICT/)).toBeInTheDocument();
    expect(screen.getByRole("alertdialog")).toBeInTheDocument();
  });

  it("offers restore instead of delete for a deleted row", async () => {
    const calls: string[] = [];
    const command = vi.fn(async (name: string) => {
      calls.push(name);
      if (name === "runtime_status") return { state: "stopped", isolation: "unknown" };
      if (name === "profiles_restore") return profileFixture({ status: "active" });
      throw new Error(`unexpected command ${name}`);
    }) as unknown as ControlTransport["command"];

    renderCard(command, profileFixture({ status: "deleted" }));
    expect(screen.queryByRole("button", { name: "删除" })).not.toBeInTheDocument();
    fireEvent.click(await screen.findByRole("button", { name: "恢复" }));
    await waitFor(() => expect(calls).toContain("profiles_restore"));
  });
});

describe("profile card follows state changes made outside the app", () => {
  // 用户可能在 Mien 之外关掉浏览器（红色按钮 / Cmd+Q），后端不推送事件。
  // 卡片必须自己再问一次，否则会一直停在「运行中」。
  it("re-reads runtime_status while running and stops once terminal", async () => {
    let state = "running";
    const command = vi.fn(async (name: string) => {
      if (name === "runtime_status") return { state, isolation: "enforced" };
      return undefined;
    });

    renderCard(command as unknown as ControlTransport["command"]);
    await waitFor(() => expect(callsTo(command, "runtime_status")).toBe(1));

    // 外部关掉浏览器；轮询应在下一个周期看到 stopped。
    state = "stopped";
    await waitFor(() => expect(callsTo(command, "runtime_status")).toBeGreaterThan(1), {
      timeout: 3000,
    });

    // 终态之后不再空转。
    const settled = callsTo(command, "runtime_status");
    await new Promise((resolve) => setTimeout(resolve, 1500));
    expect(callsTo(command, "runtime_status")).toBe(settled);
  }, 10_000);
});

describe("profile card delete re-entrancy", () => {
  it("blocks a second delete while the first is still in flight", async () => {
    let resolveDelete: (() => void) | undefined;
    const calls: string[] = [];
    const command = vi.fn(async (name: string) => {
      calls.push(name);
      if (name === "runtime_status") return { state: "stopped", isolation: "unknown" };
      if (name === "profiles_delete")
        return new Promise((resolve) => {
          resolveDelete = () => resolve(profileFixture({ status: "deleted" }));
        });
      throw new Error(`unexpected command ${name}`);
    }) as unknown as ControlTransport["command"];

    renderCard(command);
    fireEvent.click(await screen.findByRole("button", { name: "删除" }));
    fireEvent.click(await screen.findByRole("button", { name: "删除到回收站" }));

    const pendingButton = await screen.findByRole("button", { name: "正在删除…" });
    expect(pendingButton).toBeDisabled();
    fireEvent.click(pendingButton);
    expect(calls.filter((name) => name === "profiles_delete")).toHaveLength(1);

    resolveDelete?.();
    await waitFor(() => expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument());
  });
});

describe("删除档案（PRD-FR-004 / 057）", () => {
  const profile = (overrides: Partial<Profile> = {}): Profile =>
    ({
      id: "01M8JTESTPROFILE0000000000",
      name: "deletable",
      status: "active",
      mode: "headful",
      isolation: "unknown",
      direct: true,
      proxy_id: null,
      group_id: null,
      tags: [],
      automation_api: false,
      kernel_version: "148.0.7778.215",
      fingerprint: {
        schema_version: 2,
        seed: 42,
        platform: "macos",
        platform_version: "14.5",
        brand: "Edge",
        brand_version: "148.0.0.0",
        hardware_concurrency: 12,
        languages: ["en-US"],
        timezone: "America/Los_Angeles",
        window: { width: 1280, height: 720 },
        webrtc: { disable_non_proxied_udp: true },
        network: { doh_mode: "disabled", ipv6_mode: "block" },
      },
      limitations: [],
      runtime: null,
      ...overrides,
    }) as Profile;

  it("要求二次确认，并说明数据目录会进回收站", async () => {
    const { mock, command } = createCommandMock(async () => profile());
    render(
      <MemoryRouter>
        <TransportProvider value={createTransport(command)}>
          <ProfileCard profile={profile()} />
        </TransportProvider>
      </MemoryRouter>,
    );

    // 第一次点击只打开对话框，不调用命令。
    fireEvent.click(screen.getByRole("button", { name: /删除/ }));
    expect(callsTo(mock, "profiles_delete")).toBe(0);

    const dialog = screen.getByRole("alertdialog");
    expect(dialog).toBeInTheDocument();
    // 确认文案必须说清后果，而不只是"确定吗"。
    expect(dialog.textContent).toContain("回收站");
    expect(dialog.textContent).toMatch(/恢复/);
  });

  it("确认后才调用 profiles_delete", async () => {
    const { mock, command } = createCommandMock(async () => profile({ status: "deleted" }));
    render(
      <MemoryRouter>
        <TransportProvider value={createTransport(command)}>
          <ProfileCard profile={profile()} />
        </TransportProvider>
      </MemoryRouter>,
    );

    fireEvent.click(screen.getByRole("button", { name: /删除/ }));
    const dialog = screen.getByRole("alertdialog");
    const confirm = Array.from(dialog.querySelectorAll("button")).find((button) =>
      /删除/.test(button.textContent ?? ""),
    );
    if (!confirm) throw new Error("the confirm button is missing from the dialog");
    fireEvent.click(confirm);

    await waitFor(() => expect(callsTo(mock, "profiles_delete")).toBe(1));
  });
});
