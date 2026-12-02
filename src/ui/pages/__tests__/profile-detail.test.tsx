import { render, screen } from "@testing-library/react";
import { MemoryRouter, Route, Routes } from "react-router";
import { describe, expect, it, vi } from "vitest";
import { TransportProvider } from "../../transport/context";
import type { ControlTransport } from "../../transport/types";
import { ProfileDetailPage } from "../profile-detail";

// UI-010：详情页必须让人不打开别的页面就能判断状态。
// 这里覆盖页面上可直接断言的几项：四段 proof 的可见性、`isolation` 三值、
// 生命周期按钮随 `status` 切换。日志尾部归 UI-021，六态点归 UI-010 的
// `renders ... with a status dot` 那一组。

const BASE = {
  id: "01JPROFILE0000000000000001",
  name: "Growth",
  fingerprint: {
    schema_version: 1,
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
} as const;

function renderDetail(profile: Record<string, unknown>) {
  const command = vi.fn(async (name: string) => {
    if (name === "profiles_get") return profile;
    if (name === "profile_logs") return { lines: [], truncated: false, limit: 200 };
    throw new Error(`unexpected command: ${name}`);
  });
  render(
    <MemoryRouter initialEntries={[`/profiles/${BASE.id}`]}>
      <TransportProvider
        value={{
          command: command as unknown as ControlTransport["command"],
          subscribe: async () => () => undefined,
        }}
      >
        <Routes>
          <Route path="/profiles/:id" element={<ProfileDetailPage />} />
        </Routes>
      </TransportProvider>
    </MemoryRouter>,
  );
  return command;
}

describe("ProfileDetail proof and lifecycle (UI-010)", () => {
  it("shows all four proof segments without leaving the page", async () => {
    renderDetail({ ...BASE, status: "active" });
    // 四段：FP / PX / RT / IS。缺任何一段，读者就得去别处判断。
    // `IS ·` 在页头和 `ProofStrip` 各出现一次，其余三段各一次。
    expect(await screen.findAllByText(/^FP · /)).toHaveLength(1);
    expect(await screen.findAllByText(/^PX · /)).toHaveLength(1);
    expect(await screen.findAllByText(/^RT · /)).toHaveLength(1);
    expect((await screen.findAllByText(/^IS · /)).length).toBeGreaterThanOrEqual(1);
  });

  it.each([
    ["enforced", "沙箱已生效"],
    ["unsandboxed", "无沙箱"],
    ["unknown", "未确认"],
  ])("renders the %s isolation verdict with its own label", async (isolation, label) => {
    renderDetail({ ...BASE, status: "active", isolation });
    // 三值不能被折叠成两态。`IsolationProof` 把文案放在 `title` 上，用属性断言
    // 不必依赖文本节点在哪个 tick 完成翻译。
    const proofs = await screen.findAllByTitle(label);
    expect(proofs.length).toBeGreaterThan(0);
  });

  it("offers archive for an active profile and restore for an archived one", async () => {
    renderDetail({ ...BASE, status: "active" });
    expect(await screen.findByRole("button", { name: /归档|archive/i })).toBeTruthy();
    expect(screen.queryByRole("button", { name: /恢复|restore/i })).toBeNull();
  });

  it("swaps archive for restore once the profile is archived", async () => {
    renderDetail({ ...BASE, status: "archived" });
    expect(await screen.findByRole("button", { name: /恢复|restore/i })).toBeTruthy();
    expect(screen.queryByRole("button", { name: /归档|archive/i })).toBeNull();
  });
});
