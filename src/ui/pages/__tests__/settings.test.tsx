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

const CAPS = {
  kernelVersion: "148.0.7778.215",
  platform: "macos-arm64",
  sandboxKind: "seatbelt",
  headlessChromeUaPatch: true,
  limitations: ["canvas 音频尚不可伪造"],
  knownIssues: ["font-list"],
  seedDerived: ["platform"],
  networkControls: { dohMode: "blocked", ipv6Mode: "block" },
};

describe("SettingsPage", () => {
  it("renders the app facts and the declared kernel capabilities", async () => {
    const { command } = createCommandMock(async (name) => {
      if (name === "app_info") return INFO;
      if (name === "kernel_capabilities") return CAPS;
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
      throw new Error(`unexpected command: ${name}`);
    });
    renderPage(command);

    expect(screen.getByText("读取中…")).toBeInTheDocument();
    release(INFO);
    await waitFor(() => expect(screen.queryByText("读取中…")).not.toBeInTheDocument());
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
      throw new Error(`unexpected command: ${name}`);
    });
    renderPage(command);

    await waitFor(() => expect(screen.getByRole("alert")).toHaveTextContent("STORAGE_UNAVAILABLE"));
    fireEvent.click(screen.getByRole("button", { name: "重试" }));
    await waitFor(() => expect(screen.getByText("0.1.0")).toBeInTheDocument());
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
  });
});
