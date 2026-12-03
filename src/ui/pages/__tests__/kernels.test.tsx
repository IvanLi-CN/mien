import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { TransportProvider } from "../../transport/context";
import type { ControlTransport } from "../../transport/types";
import { KernelsPage } from "../kernels";

function createTransport(command: ControlTransport["command"]): ControlTransport {
  return { command, subscribe: async () => () => undefined };
}

function createCommandMock(implementation: (name: string, args?: unknown) => Promise<unknown>) {
  const mock = vi.fn(implementation);
  return { mock, command: mock as unknown as ControlTransport["command"] };
}

function renderPage(command: ControlTransport["command"]) {
  return render(
    <TransportProvider value={createTransport(command)}>
      <KernelsPage />
    </TransportProvider>,
  );
}

const EXPECTATION = {
  version: "148.0.7778.215",
  platform: "macos-arm64",
  assetSha256: "aa".repeat(32),
};

const UNSIGNED = {
  version: "148.0.7778.215",
  platform: "macos-arm64",
  path: "/data/kernels/148.0.7778.215/macos-arm64/Chromium",
  assetSha256: "aa".repeat(32),
  binarySha256: null,
  active: false,
  installedAt: "2026-11-30T00:00:00Z",
};

const SIGNED = {
  ...UNSIGNED,
  binarySha256: "bb".repeat(32),
  active: true,
};

describe("KernelsPage", () => {
  it("shows the manifest expectation and an empty install list", async () => {
    const { command } = createCommandMock(async (name) => {
      if (name === "kernels_expectation") return EXPECTATION;
      if (name === "kernels_list") return [];
      if (name === "kernel_capabilities") return CAPABILITIES;
      throw new Error(`unexpected command: ${name}`);
    });
    renderPage(command);

    await waitFor(() => expect(screen.getByText("148.0.7778.215")).toBeInTheDocument());
    expect(screen.getAllByText("macos-arm64").length).toBeGreaterThan(0);
    expect(screen.getByText("还没有登记任何内核。")).toBeInTheDocument();
  });

  it("distinguishes an unsigned install and offers the digest record action", async () => {
    const { command } = createCommandMock(async (name) => {
      if (name === "kernels_expectation") return EXPECTATION;
      if (name === "kernels_list") return [UNSIGNED];
      if (name === "kernel_capabilities") return CAPABILITIES;
      throw new Error(`unexpected command: ${name}`);
    });
    renderPage(command);

    await waitFor(() => expect(screen.getByText("未记录可执行文件摘要")).toBeInTheDocument());
    expect(screen.getByRole("button", { name: "记录可执行文件摘要" })).toBeInTheDocument();
  });

  it("marks a digest-recorded install as ready and hides the action", async () => {
    const { command } = createCommandMock(async (name) => {
      if (name === "kernels_expectation") return EXPECTATION;
      if (name === "kernels_list") return [SIGNED];
      if (name === "kernel_capabilities") return CAPABILITIES;
      throw new Error(`unexpected command: ${name}`);
    });
    renderPage(command);

    await waitFor(() => expect(screen.getByText("摘要已记录")).toBeInTheDocument());
    expect(screen.queryByRole("button", { name: "记录可执行文件摘要" })).not.toBeInTheDocument();
  });

  it("keeps install disabled until an executable path is typed", async () => {
    const { command } = createCommandMock(async (name) => {
      if (name === "kernels_expectation") return EXPECTATION;
      if (name === "kernels_list") return [];
      if (name === "kernel_capabilities") return CAPABILITIES;
      throw new Error(`unexpected command: ${name}`);
    });
    renderPage(command);

    const install = screen.getByRole("button", { name: "登记安装" });
    // 清单还没读完时按钮是禁用的；等它读完再断言「仍缺路径」。
    await waitFor(() => expect(install).toBeInTheDocument());
    expect(install).toBeDisabled();

    fireEvent.change(screen.getByPlaceholderText("/path/to/Chromium.app/Contents/MacOS/Chromium"), {
      target: { value: "/data/kernels/x/Chromium" },
    });
    expect(install).toBeEnabled();
  });

  it("asks for confirmation and spells out that bindings stay and the pool resets", async () => {
    const calls: Array<{ name: string; args?: unknown }> = [];
    let listCalls = 0;
    const { command } = createCommandMock(async (name, args) => {
      calls.push({ name, args });
      if (name === "kernels_expectation") return EXPECTATION;
      if (name === "kernels_list") {
        listCalls += 1;
        // 切换成功后列表重读一次，让「设为默认」按钮消失。
        return listCalls === 1 ? [UNSIGNED] : [{ ...UNSIGNED, active: true }];
      }
      if (name === "kernel_capabilities") return CAPABILITIES;
      if (name === "kernel_activate") return { ...UNSIGNED, active: true };
      throw new Error(`unexpected command: ${name}`);
    });
    renderPage(command);

    const button = await screen.findByRole("button", { name: "设为默认" });
    fireEvent.click(button);

    // 对话框必须同时说明"已有档案不动"与"连接池重置"，这是该行的核心要求。
    const dialog = await screen.findByRole("dialog");
    expect(dialog).toHaveTextContent("已有档案仍绑定原版本");
    expect(dialog).toHaveTextContent("重置共享的出站连接池");
    // 未确认前不得发生切换。
    expect(calls.some((call) => call.name === "kernel_activate")).toBe(false);

    fireEvent.click(screen.getByRole("button", { name: "确认切换" }));

    await waitFor(() => {
      const activate = calls.find((call) => call.name === "kernel_activate");
      expect(activate?.args).toEqual({ version: "148.0.7778.215" });
    });
    await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());
  });

  it("cancels the switch without calling activate", async () => {
    const calls: string[] = [];
    const { command } = createCommandMock(async (name) => {
      calls.push(name);
      if (name === "kernels_expectation") return EXPECTATION;
      if (name === "kernels_list") return [UNSIGNED];
      if (name === "kernel_capabilities") return CAPABILITIES;
      throw new Error(`unexpected command: ${name}`);
    });
    renderPage(command);

    fireEvent.click(await screen.findByRole("button", { name: "设为默认" }));
    fireEvent.click(await screen.findByRole("button", { name: "取消" }));

    await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());
    expect(calls).not.toContain("kernel_activate");
  });

  it("reports a stable error code when the manifest cannot be read", async () => {
    const { command } = createCommandMock(async () => {
      throw { code: "KERNEL_UNSUPPORTED", message: "manifest unavailable" };
    });
    renderPage(command);

    await waitFor(() => expect(screen.getByText(/KERNEL_UNSUPPORTED/)).toBeInTheDocument());
  });
});

const CAPS = {
  kernelVersion: "148.0.7778.215",
  platform: "macos-arm64",
  sandboxKind: "seatbelt",
  headlessChromeUaPatch: true,
  limitations: [],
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
  platforms: [],
  flags: [{ name: "--window-size", valueType: "string", description: "窗口尺寸" }],
  engine: {
    engine: "xray-core",
    version: "v26.11.9",
    license: "MPL-2.0",
    sourceUrl: "https://github.com/XTLS/Xray-core/releases/tag/v26.11.9",
  },
};

/** 旧用例只需要"清单可读"，不关心具体字段。 */
const CAPABILITIES = CAPS;

describe("KernelsPage capability manifest (UI-012)", () => {
  it("shows the UA patch, known issues, flags and engine provenance", async () => {
    const { command } = createCommandMock(async (name) => {
      if (name === "kernels_expectation") return EXPECTATION;
      if (name === "kernels_list") return [];
      if (name === "kernel_capabilities") return CAPABILITIES;
      if (name === "kernel_capabilities") return CAPS;
      throw new Error(`unexpected command: ${name}`);
    });
    renderPage(command);

    await waitFor(() => expect(screen.getByText("能力清单")).toBeInTheDocument());
    expect(screen.getByText("MPL-2.0")).toBeInTheDocument();
    expect(screen.getByText(/xray-core v26\.11\.9/)).toBeInTheDocument();
    expect(screen.getByText(/#98/)).toBeInTheDocument();
    expect(screen.getByText(/--window-size/)).toBeInTheDocument();
    // UA 补丁必须翻译成"是/否"，而不是 true/false。
    expect(screen.queryByText("true")).not.toBeInTheDocument();
  });

  it("hides the engine block when the manifest cannot be read", async () => {
    const { command } = createCommandMock(async (name) => {
      if (name === "kernels_expectation") return EXPECTATION;
      if (name === "kernels_list") return [];
      if (name === "kernel_capabilities") return { ...CAPS, engine: undefined };
      throw new Error(`unexpected command: ${name}`);
    });
    renderPage(command);

    await waitFor(() => expect(screen.getByText("能力清单")).toBeInTheDocument());
    expect(screen.queryByText("MPL-2.0")).not.toBeInTheDocument();
  });
});
