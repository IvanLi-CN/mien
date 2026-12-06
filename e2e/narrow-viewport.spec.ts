import type { Page } from "@playwright/test";
import { expect, test } from "@playwright/test";
import { stubIpc } from "./support";

// PRD-FR-058：核心管理动作在 390px 宽度下仍可完成。
//
// 这里断言的是真实布局：jsdom 没有排版，所以"不横向滚动"与"按钮可达"必须在
// 浏览器里量。IPC 由页面内的桩替代，数据是固定夹具，不依赖后端与内核。

const VIEWPORT = { width: 390, height: 844 };

async function horizontalOverflow(page: Page) {
  return page.evaluate(() => ({
    scrollWidth: document.documentElement.scrollWidth,
    clientWidth: document.documentElement.clientWidth,
  }));
}

test.use({ viewport: VIEWPORT });

// PRD-FR-058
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
