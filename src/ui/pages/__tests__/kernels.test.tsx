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

  it("reports a stable error code when the manifest cannot be read", async () => {
    const { command } = createCommandMock(async () => {
      throw { code: "KERNEL_UNSUPPORTED", message: "manifest unavailable" };
    });
    renderPage(command);

    await waitFor(() => expect(screen.getByText(/KERNEL_UNSUPPORTED/)).toBeInTheDocument());
  });
});
