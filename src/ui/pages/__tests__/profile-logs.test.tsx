import { render, screen, waitFor } from "@testing-library/react";
import { MemoryRouter, Route, Routes } from "react-router";
import { describe, expect, it, vi } from "vitest";
import { TransportProvider } from "../../transport/context";
import type { ControlTransport } from "../../transport/types";
import { ProfileDetailPage } from "../profile-detail";

// UI-021：日志来自有界端点；显示脱敏内容、limit 与截断标记；
// 端点不可用时显示稳定错误码与重试，不留空白。

const PROFILE = {
  id: "01JPROFILE0000000000000001",
  name: "Growth",
  status: "active",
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
  kernel_version: "148.0.7778.215",
  proxy_id: null,
  mode: "headful",
  isolation: "enforced",
  direct: true,
  reduced_assurance: false,
  limitations: [],
  runtime: null,
  created_at: "2026-01-01T00:00:00Z",
  updated_at: "2026-01-01T00:00:00Z",
};

function createTransport(command: ControlTransport["command"]): ControlTransport {
  return { command, subscribe: async () => () => undefined };
}

function renderDetail(implementation: (name: string) => Promise<unknown>) {
  const command = vi.fn(implementation);
  render(
    <MemoryRouter initialEntries={[`/profiles/${PROFILE.id}`]}>
      <TransportProvider value={createTransport(command as unknown as ControlTransport["command"])}>
        <Routes>
          <Route path="/profiles/:id" element={<ProfileDetailPage />} />
        </Routes>
      </TransportProvider>
    </MemoryRouter>,
  );
  return command;
}

describe("ProfileDetail logs (UI-021)", () => {
  it("shows the bounded tail with its limit", async () => {
    renderDetail(async (name) => {
      if (name === "profiles_get") return PROFILE;
      if (name === "kernel_capabilities") {
        return { limitations: [], knownIssues: [], platforms: [] };
      }
      if (name === "profile_logs") {
        return {
          lines: ['{"stream":"stderr","line":"***"}'],
          limit: 200,
          truncated: false,
        };
      }
      return null;
    });

    await waitFor(() => expect(screen.getByText("运行时日志")).toBeInTheDocument());
    expect(await screen.findByText(/上限 200 行/)).toBeInTheDocument();
    expect(screen.getByText(/"stream":"stderr"/)).toBeInTheDocument();
    // 没有截断时不显示"已截断"。
    expect(screen.queryByText(/已截断/)).not.toBeInTheDocument();
  });

  it("marks a truncated tail", async () => {
    renderDetail(async (name) => {
      if (name === "profiles_get") return PROFILE;
      if (name === "kernel_capabilities") {
        return { limitations: [], knownIssues: [], platforms: [] };
      }
      if (name === "profile_logs") {
        return { lines: ['{"line":"a"}'], limit: 1, truncated: true };
      }
      return null;
    });

    await waitFor(() => expect(screen.getByText(/已截断/)).toBeInTheDocument());
  });

  it("shows the stable error code and a retry when the endpoint fails", async () => {
    let attempts = 0;
    renderDetail(async (name) => {
      if (name === "profiles_get") return PROFILE;
      if (name === "kernel_capabilities") {
        return { limitations: [], knownIssues: [], platforms: [] };
      }
      if (name === "profile_logs") {
        attempts += 1;
        if (attempts === 1) throw { code: "RUNTIME_NOT_FOUND", message: "no logs" };
        return { lines: ['{"line":"later"}'], limit: 200, truncated: false };
      }
      return null;
    });

    await waitFor(() => expect(screen.getByRole("alert")).toHaveTextContent("RUNTIME_NOT_FOUND"));
    // 不留空白：失败时有重试按钮。
    const retry = screen.getByRole("button", { name: "重试" });
    expect(retry).toBeInTheDocument();
  });
});
