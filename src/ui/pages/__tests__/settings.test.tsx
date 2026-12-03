import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { TransportProvider } from "../../transport/context";
import type { ControlTransport } from "../../transport/types";
import { SettingsPage } from "../settings";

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
      <SettingsPage />
    </TransportProvider>,
  );
}

const INFO = { name: "Mien", version: "0.1.0", schemaVersion: 3 };

/** 桌面宿主：没有 HTTP 面，服务端专属块整块隐藏。 */
const DESKTOP = { host_kind: "desktop" };

/** 服务端宿主：带端口、查看器开关与部署限制。 */
const SERVER = {
  host_kind: "server",
  viewer_enabled: false,
  local_http_port: 8787,
  limits: { max_concurrent_runs: 10, max_body_bytes: 262144, viewer_ttl_seconds: 60 },
};

const CAPS = {
  kernelVersion: "148.0.7778.215",
  platform: "macos-arm64",
  sandboxKind: "seatbelt",
  headlessChromeUaPatch: true,
  limitations: ["canvas 音频尚不可伪造"],
  knownIssues: ["font-list"],
  seedDerived: ["platform"],
  traitClasses: {
    explicit: [],
    derived: [],
    hostBound: ["screen", "devicePixelRatio", "fonts", "plugins"],
    mustBeHostBound: ["screen", "devicePixelRatio", "fonts", "plugins"],
    seedDifferenceKeys: [],
  },
  networkControls: { dohMode: "blocked", ipv6Mode: "block" },
};

describe("SettingsPage", () => {
  it("renders the app facts and the declared kernel capabilities", async () => {
    const { command } = createCommandMock(async (name) => {
      if (name === "app_info") return INFO;
      if (name === "kernel_capabilities") return CAPS;
      if (name === "deployment_settings") return DESKTOP;
      throw new Error(`unexpected command: ${name}`);
    });
    renderPage(command);

    await waitFor(() => expect(screen.getByText("0.1.0")).toBeInTheDocument());
    expect(screen.getByText("Mien")).toBeInTheDocument();
    expect(screen.getByText("3")).toBeInTheDocument();
    expect(screen.getByText("148.0.7778.215")).toBeInTheDocument();
    expect(screen.getByText("seatbelt")).toBeInTheDocument();
    // UA 补丁是布尔值，必须翻译成可读的是/否，而不是 true/false。
    expect(screen.queryByText("true")).not.toBeInTheDocument();
    expect(screen.getAllByText("是").length).toBeGreaterThan(0);
  });

  it("lists declared limitations instead of hiding them", async () => {
    const { command } = createCommandMock(async (name) => {
      if (name === "app_info") return INFO;
      if (name === "kernel_capabilities") return CAPS;
      if (name === "deployment_settings") return DESKTOP;
      throw new Error(`unexpected command: ${name}`);
    });
    renderPage(command);

    await waitFor(() => expect(screen.getByText("canvas 音频尚不可伪造")).toBeInTheDocument());
    expect(screen.getByText(/font-list/)).toBeInTheDocument();
  });

  it("says so when the manifest declares no limitations", async () => {
    const { command } = createCommandMock(async (name) => {
      if (name === "app_info") return INFO;
      if (name === "kernel_capabilities") return { ...CAPS, limitations: [], knownIssues: [] };
      if (name === "deployment_settings") return DESKTOP;
      throw new Error(`unexpected command: ${name}`);
    });
    renderPage(command);

    await waitFor(() => expect(screen.getByText("清单没有声明额外限制。")).toBeInTheDocument());
  });

  it("shows the stable error code when the facts cannot be read", async () => {
    const { command } = createCommandMock(async () => {
      throw { code: "STORAGE_UNAVAILABLE", message: "database closed" };
    });
    renderPage(command);

    await waitFor(() => expect(screen.getByRole("alert")).toHaveTextContent("STORAGE_UNAVAILABLE"));
  });
});

describe("SettingsPage states (UI-017)", () => {
  it("shows a loading line before the facts arrive", async () => {
    let release: (value: unknown) => void = () => undefined;
    const pending = new Promise((resolve) => {
      release = resolve;
    });
    const { command } = createCommandMock(async (name) => {
      if (name === "app_info") return pending;
      if (name === "kernel_capabilities") return CAPS;
      if (name === "deployment_settings") return DESKTOP;
      throw new Error(`unexpected command: ${name}`);
    });
    renderPage(command);

    expect(screen.getByText("读取中…")).toBeInTheDocument();
    release(INFO);
    await waitFor(() => expect(screen.queryByText("读取中…")).not.toBeInTheDocument());
  });

  it("hides every server-only block on a desktop host", async () => {
    const { command } = createCommandMock(async (name) => {
      if (name === "app_info") return INFO;
      if (name === "kernel_capabilities") return CAPS;
      if (name === "deployment_settings") return DESKTOP;
      // 桌面端不应请求 Token 列表；这里让任何额外命令直接失败。
      throw new Error(`unexpected command: ${name}`);
    });
    renderPage(command);

    await waitFor(() => expect(screen.getByText("0.1.0")).toBeInTheDocument());
    expect(screen.queryByText("部署")).not.toBeInTheDocument();
    expect(screen.queryByText("API Token")).not.toBeInTheDocument();
  });

  it("shows the deployment limits and the token panel on a server host", async () => {
    const { command } = createCommandMock(async (name) => {
      if (name === "app_info") return INFO;
      if (name === "kernel_capabilities") return CAPS;
      if (name === "deployment_settings") return SERVER;
      if (name === "tokens_list") return [];
      throw new Error(`unexpected command: ${name}`);
    });
    renderPage(command);

    await waitFor(() => expect(screen.getByText("部署")).toBeInTheDocument());
    expect(screen.getByText("8787")).toBeInTheDocument();
    expect(screen.getByText("10")).toBeInTheDocument();
    // 未配置查看器时必须给出解释，而不是只写一个"否"。
    expect(screen.getByText(/MIEN_VIEWER_BASE_URL/)).toBeInTheDocument();
    await waitFor(() => expect(screen.getByText("还没有创建任何 Token。")).toBeInTheDocument());
  });

  it("reveals the plaintext once and revokes a token afterwards", async () => {
    const calls: Array<{ name: string; args?: unknown }> = [];
    let listed = false;
    const { command } = createCommandMock(async (name, args) => {
      calls.push({ name, args });
      if (name === "app_info") return INFO;
      if (name === "kernel_capabilities") return CAPS;
      if (name === "deployment_settings") return SERVER;
      if (name === "tokens_list") {
        listed = true;
        return [];
      }
      if (name === "tokens_create") {
        return {
          id: "tok-1",
          name: "ci-pipeline",
          prefix: "mien_abc",
          scopes: ["profiles.read"],
          created_at: "2026-12-03T00:00:00Z",
          last_used_at: null,
          revoked_at: null,
          token: "mien_abc_secret_plaintext",
        };
      }
      if (name === "tokens_revoke") return null;
      throw new Error(`unexpected command: ${name}`);
    });
    renderPage(command);

    await waitFor(() => expect(listed).toBe(true));
    fireEvent.change(screen.getByPlaceholderText("例如 ci-pipeline"), {
      target: { value: "ci-pipeline" },
    });
    fireEvent.click(screen.getByRole("button", { name: "生成" }));

    // 明文只在创建响应出现，界面必须立刻展示并说明"只显示一次"。
    await waitFor(() => expect(screen.getByText("mien_abc_secret_plaintext")).toBeInTheDocument());
    expect(screen.getByText(/只显示一次/)).toBeInTheDocument();

    // 关掉一次性提示后，明文不再出现在列表里。
    fireEvent.click(screen.getByRole("button", { name: "取消" }));
    await waitFor(() =>
      expect(screen.queryByText("mien_abc_secret_plaintext")).not.toBeInTheDocument(),
    );
    expect(screen.getByText("mien_abc")).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "撤销" }));
    await waitFor(() => expect(screen.getByText("已撤销")).toBeInTheDocument());
    expect(calls.some((call) => call.name === "tokens_revoke")).toBe(true);
  });

  it("offers a retry that recovers from a failed read", async () => {
    let attempts = 0;
    const { command } = createCommandMock(async (name) => {
      if (name === "app_info") {
        attempts += 1;
        if (attempts === 1) throw { code: "STORAGE_UNAVAILABLE", message: "closed" };
        return INFO;
      }
      if (name === "kernel_capabilities") return CAPS;
      if (name === "deployment_settings") return DESKTOP;
      throw new Error(`unexpected command: ${name}`);
    });
    renderPage(command);

    await waitFor(() => expect(screen.getByRole("alert")).toHaveTextContent("STORAGE_UNAVAILABLE"));
    fireEvent.click(screen.getByRole("button", { name: "重试" }));
    await waitFor(() => expect(screen.getByText("0.1.0")).toBeInTheDocument());
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
  });
});
