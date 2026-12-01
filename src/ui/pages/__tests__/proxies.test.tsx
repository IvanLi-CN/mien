import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { TransportProvider } from "../../transport/context";
import type { ControlTransport } from "../../transport/types";
import { ProxiesPage } from "../proxies";

function createTransport(command: ControlTransport["command"]): ControlTransport {
  return { command, subscribe: async () => () => undefined };
}

/** 记录每次命令的入参，便于断言「导入不落库」。 */
function createCommandMock(implementation: (name: string, args?: unknown) => Promise<unknown>) {
  const mock = vi.fn(implementation);
  return { mock, command: mock as unknown as ControlTransport["command"] };
}

function renderPage(command: ControlTransport["command"]) {
  return render(
    <TransportProvider value={createTransport(command)}>
      <ProxiesPage />
    </TransportProvider>,
  );
}

const DRAFT = {
  name: "Tokyo Edge",
  kind: "vless",
  server: "edge.example.test",
  port: 443,
  options: { transport: "ws" },
  credential_fields: ["id"],
  warnings: [],
};

describe("ProxiesPage list states", () => {
  it("renders the empty state after an empty page loads", async () => {
    const { command } = createCommandMock(async (name) => {
      if (name === "proxies_list") return { items: [] };
      throw new Error(`unexpected command: ${name}`);
    });
    renderPage(command);
    await waitFor(() =>
      expect(
        screen.getByText("还没有代理。可以直接粘贴分享链接导入，或手动新增。"),
      ).toBeInTheDocument(),
    );
  });

  it("shows the stable error code when the list cannot be read", async () => {
    const { command } = createCommandMock(async (name) => {
      if (name === "proxies_list") {
        throw { code: "PROXY_ENGINE_NOT_READY", message: "engine is not ready" };
      }
      throw new Error(`unexpected command: ${name}`);
    });
    renderPage(command);
    await waitFor(() =>
      expect(screen.getByRole("alert")).toHaveTextContent("PROXY_ENGINE_NOT_READY"),
    );
  });
});

describe("ProxiesPage share-link import (UI-011)", () => {
  it("fills the form from the draft and never persists it", async () => {
    const { mock, command } = createCommandMock(async (name) => {
      if (name === "proxies_list") return { items: [] };
      if (name === "proxies_import_link") return DRAFT;
      throw new Error(`unexpected command: ${name}`);
    });
    renderPage(command);

    const input = screen.getByPlaceholderText("vless://… / vmess://… / trojan://…");
    fireEvent.change(input, {
      target: { value: "vless://id@edge.example.test:443#Tokyo%20Edge" },
    });
    fireEvent.click(screen.getByRole("button", { name: "导入" }));

    // 草稿字段进入表单。
    await waitFor(() => expect(screen.getByDisplayValue("Tokyo Edge")).toBeInTheDocument());
    expect(screen.getByDisplayValue("edge.example.test")).toBeInTheDocument();
    expect(screen.getByDisplayValue("443")).toBeInTheDocument();

    // 关键契约：导入本身不落库。
    const commands = mock.mock.calls.map(([name]) => name);
    expect(commands).toContain("proxies_import_link");
    expect(commands).not.toContain("proxies_create");
    expect(commands).not.toContain("proxies_update");

    // 只解析、不保存：列表没有被重新读取之外的写入。
    expect(screen.getByText("已解析为草稿「Tokyo Edge」，确认后保存。")).toBeInTheDocument();
  });

  it("never renders a credential value the backend withheld", async () => {
    const { command } = createCommandMock(async (name) => {
      if (name === "proxies_list") return { items: [] };
      if (name === "proxies_import_link") return DRAFT;
      throw new Error(`unexpected command: ${name}`);
    });
    const { container } = renderPage(command);

    fireEvent.change(screen.getByPlaceholderText("vless://… / vmess://… / trojan://…"), {
      target: { value: "vless://11111111-1111-4111-8111-111111111111@edge.example.test:443" },
    });
    fireEvent.click(screen.getByRole("button", { name: "导入" }));

    await waitFor(() => expect(screen.getByDisplayValue("edge.example.test")).toBeInTheDocument());
    // 凭据输入框存在但为空：字段名回来了，值没有。
    // 凭据字段按契约渲染成 password 输入，因此选择器必须跟着它走。
    const credentialInputs = container.querySelectorAll<HTMLInputElement>(
      ".field input[type='password']",
    );
    expect(credentialInputs.length).toBeGreaterThan(0);
    for (const input of credentialInputs) {
      expect(input.value).toBe("");
      expect(input.value).not.toContain("11111111");
    }
  });
});

describe("ProxiesPage port validation", () => {
  it("refuses to save a port outside 1-65535 without calling the backend", async () => {
    const { mock, command } = createCommandMock(async (name) => {
      if (name === "proxies_list") return { items: [] };
      throw new Error(`unexpected command: ${name}`);
    });
    renderPage(command);

    fireEvent.click(screen.getByRole("button", { name: "新增代理" }));
    fireEvent.change(screen.getByLabelText("名称"), { target: { value: "bad port" } });
    fireEvent.change(screen.getByLabelText("服务器"), {
      target: { value: "127.0.0.1" },
    });
    fireEvent.change(screen.getByLabelText("端口"), { target: { value: "70000" } });
    fireEvent.click(screen.getByRole("button", { name: "保存" }));

    await waitFor(() => expect(screen.getByRole("alert")).toBeInTheDocument());
    const commands = mock.mock.calls.map(([name]) => name);
    expect(commands).not.toContain("proxies_create");
  });
});
