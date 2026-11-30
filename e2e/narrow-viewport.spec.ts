import type { Page } from "@playwright/test";
import { expect, test } from "@playwright/test";

// PRD-FR-058：核心管理动作在 390px 宽度下仍可完成。
//
// 这里断言的是真实布局：jsdom 没有排版，所以"不横向滚动"与"按钮可达"必须在
// 浏览器里量。IPC 由页面内的桩替代，数据是固定夹具，不依赖后端与内核。

const VIEWPORT = { width: 390, height: 844 };

const CAPABILITIES = {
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

function profile(overrides: Record<string, unknown> = {}) {
  return {
    id: "01JPROFILE0000000000000001",
    name: "Growth",
    group_id: null,
    tags: ["growth"],
    notes: null,
    fingerprint: {
      schema_version: 1,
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
async function stubIpc(page: Page) {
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

async function horizontalOverflow(page: Page) {
  return page.evaluate(() => ({
    scrollWidth: document.documentElement.scrollWidth,
    clientWidth: document.documentElement.clientWidth,
  }));
}

test.use({ viewport: VIEWPORT });

test("核心管理动作在 390px 下可完成且不横向滚动", async ({ page }) => {
  await stubIpc(page);
  await page.goto("/profiles");
  await expect(page.locator(".profile-card").first()).toBeVisible();

  const list = await horizontalOverflow(page);
  expect(list.scrollWidth).toBeLessThanOrEqual(list.clientWidth);

  // 筛选控件在窄屏上单列铺满，仍然可操作。
  const filterBar = page.locator(".filter-bar");
  await filterBar.getByLabel("名称").fill("Growth");
  await expect(filterBar.getByLabel("名称")).toHaveValue("Growth");

  // 删除是危险动作：确认对话框必须可读、可取消、可确认。
  await page.getByRole("button", { name: "删除" }).first().click();
  const dialog = page.getByRole("alertdialog");
  await expect(dialog).toBeVisible();
  await expect(dialog).toContainText("数据目录会移入回收站");
  const box = await dialog.boundingBox();
  expect(box).not.toBeNull();
  expect(box?.x).toBeGreaterThanOrEqual(0);
  expect((box?.x ?? 0) + (box?.width ?? 0)).toBeLessThanOrEqual(VIEWPORT.width);
  const dialogOverflow = await horizontalOverflow(page);
  expect(dialogOverflow.scrollWidth).toBeLessThanOrEqual(dialogOverflow.clientWidth);

  await page.getByRole("button", { name: "删除到回收站" }).click();
  await expect(page.getByRole("status").filter({ hasText: "已删除" }).first()).toBeVisible();

  // 创建表单同样要收敛到单列，且清单驱动的选择器可用。
  await page.goto("/profiles/new");
  await expect(page.getByLabel("名称")).toBeVisible();
  const form = await horizontalOverflow(page);
  expect(form.scrollWidth).toBeLessThanOrEqual(form.clientWidth);
  await expect(page.getByLabel(/窗口尺寸/)).toBeVisible();
});
