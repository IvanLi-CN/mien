import type { Page } from "@playwright/test";

// 共享的页面夹具与 IPC 桩：e2e 用例不依赖后端与内核，结果完全确定。

export const CAPABILITIES = {
  kernelVersion: "148.0.7778.215",
  platform: "macos-arm64",
  sandboxKind: "seatbelt",
  headlessChromeUaPatch: true,
  limitations: [
    "Host-bound screen size, devicePixelRatio, color depth and font enumeration remain observable.",
  ],
  knownIssues: ["#98"],
  seedDerived: ["canvas"],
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
  ],
};

export function profile(overrides: Record<string, unknown> = {}) {
  return {
    id: "01JPROFILE0000000000000001",
    name: "Growth",
    group_id: null,
    tags: ["growth"],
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
    isolation: "enforced",
    direct: true,
    reduced_assurance: true,
    limitations: ["Host-bound screen size remains observable."],
    runtime: {
      id: "rt-1",
      state: "running",
      mode: "headful",
      direct: true,
      reduced_assurance: true,
      isolation: "enforced",
    },
    created_at: "2026-01-01T00:00:00Z",
    updated_at: "2026-01-01T00:00:00Z",
    ...overrides,
  };
}

/** 用页面内的桩替掉 Tauri IPC；不引入 HTTP 后端，结果完全确定。 */
export async function stubIpc(page: Page) {
  await page.exposeFunction("__mienCall", async (name: string) => {
    switch (name) {
      case "kernel_capabilities":
        return CAPABILITIES;
      case "profiles_list":
        return { items: [profile()], nextCursor: null };
      case "runtime_status":
        return { state: "running", isolation: "enforced" };
      case "profiles_delete":
        return profile({ status: "deleted" });
      // 其余 surface 的只读数据：可访问性扫描要扫"有内容的一屏"，
      // 空页扫不出对比度、标题层级与表格语义的问题。
      case "app_info":
        return { name: "Mien", version: "0.1.0", schemaVersion: 3 };
      case "kernels_expectation":
        return {
          version: "148.0.7778.215",
          platform: "macos-arm64",
          assetSha256: "aa".repeat(32),
        };
      case "kernels_list":
        return [
          {
            version: "148.0.7778.215",
            platform: "macos-arm64",
            path: "/data/kernels/148.0.7778.215/macos-arm64/Chromium",
            assetSha256: "aa".repeat(32),
            binarySha256: null,
            active: false,
            installedAt: "2026-11-30T00:00:00Z",
          },
        ];
      case "events_list":
        return [
          {
            id: "evt-2",
            sequence: 2,
            type: "runtime.crashed",
            ts: "2026-11-30T10:02:00Z",
            payload: {
              runtimeId: "rt-1",
              profileId: "01JPROFILE0000000000000001",
              state: "crashed",
              isolation: "enforced",
              errorCode: "KERNEL_NOT_FOUND",
            },
          },
        ];
      case "proxies_list":
        return {
          items: [
            {
              id: "01JPROXY00000000000000001",
              name: "Tokyo Edge",
              kind: "vless",
              server: "edge.example.test",
              port: 443,
              options: {},
              credential_set: true,
              credential_fields: ["id"],
              last_check: null,
              created_at: "2026-01-01T00:00:00Z",
              updated_at: "2026-01-01T00:00:00Z",
            },
          ],
          nextCursor: null,
        };
      default:
        return null;
    }
  });
  await page.addInitScript(() => {
    // 页面内的桩：`isTauri()` 只看 `__TAURI_INTERNALS__` 是否存在，注入时
    // 需要给 `window` 一个新全局属性，运行时形状由下面的运行时检查保证。
    const globals = window as Window & {
      __mienCall?: (name: string, args: unknown) => Promise<unknown>;
    };
    Object.defineProperty(globals, "__TAURI_INTERNALS__", {
      value: {
        transformCallback: (callback: unknown) => callback,
        invoke: async (name: string, args: unknown) => {
          if (typeof globals.__mienCall !== "function") {
            throw new Error("__mienCall is not installed");
          }
          return globals.__mienCall(name, args);
        },
      },
      configurable: true,
    });
  });
}
