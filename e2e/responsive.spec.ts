import type { Page } from "@playwright/test";
import { expect, test } from "@playwright/test";
import { stubIpc } from "./support";

// UI-001 / UI-002：首屏结构在 1440×900 完整，四个宽度都不横向溢出，
// 侧轨按契约折叠（1279 收窄、767 隐藏），主操作始终可达。
//
// jsdom 没有排版，这些只能在真实浏览器里量；数据由固定夹具提供。

const WIDTHS = [
  { width: 1440, height: 900, rail: "expanded" },
  { width: 1024, height: 768, rail: "collapsed" },
  { width: 768, height: 1024, rail: "collapsed" },
  { width: 390, height: 844, rail: "hidden" },
] as const;

async function overflow(page: Page) {
  return page.evaluate(() => ({
    scrollWidth: document.documentElement.scrollWidth,
    clientWidth: document.documentElement.clientWidth,
  }));
}

/**
 * 页面本身不能滚动：滚动只能发生在内容区（`main`）。
 *
 * 内容里绝对定位的节点若逃出滚动容器（`main` 不是定位祖先时，它们的包含块
 * 落到初始包含块），会以文档坐标定位在内容底部，把视口右侧撑出第二个滚动条。
 * 之前的 live region 就是这样。
 */
async function pageScroll(page: Page) {
  return page.evaluate(() => ({
    scrollHeight: document.documentElement.scrollHeight,
    clientHeight: document.documentElement.clientHeight,
    innerWidth: window.innerWidth,
    clientWidth: document.documentElement.clientWidth,
  }));
}

const SURFACES = ["/profiles", "/profiles/new", "/proxies", "/kernels", "/activity", "/settings"];

for (const path of SURFACES) {
  test(`${path} 只有内容区滚动`, async ({ page }) => {
    await page.setViewportSize({ width: 1440, height: 900 });
    await stubIpc(page);
    await page.goto(path);
    const box = await pageScroll(page);
    expect(box.scrollHeight, `${path} 撑出了页面级滚动`).toBeLessThanOrEqual(box.clientHeight + 1);
    // 文档不滚动就不能有滚动条槽位：`scrollbar-gutter: stable` 会在内容区滚动条
    // 外侧再画一条空槽，看起来就是第二个滚动条。上面已经要求文档不溢出，所以这里
    // 要求文档视口宽度不被任何槽位占用。
    expect(box.clientWidth, `${path} 预留了文档级滚动条槽位`).toBe(box.innerWidth);
  });
}

for (const size of WIDTHS) {
  test(`${size.width}px 首屏不横向溢出且侧轨为 ${size.rail}`, async ({ page }) => {
    await page.setViewportSize({ width: size.width, height: size.height });
    await stubIpc(page);
    await page.goto("/profiles");
    await expect(page.locator(".profile-card").first()).toBeVisible();

    const box = await overflow(page);
    expect(box.scrollWidth, `${size.width}px overflow`).toBeLessThanOrEqual(box.clientWidth);

    const rail = page.locator(".space-rail");
    if (size.rail === "hidden") {
      await expect(rail).toBeHidden();
    } else {
      await expect(rail).toBeVisible();
    }

    // 主操作永远可达：新增按钮是首屏唯一的创建入口。
    const create = page.getByRole("link", { name: "创建档案" });
    await expect(create).toBeVisible();
    const createBox = await create.boundingBox();
    expect(createBox).not.toBeNull();
    expect(createBox?.x).toBeGreaterThanOrEqual(0);
    expect((createBox?.x ?? 0) + (createBox?.width ?? 0)).toBeLessThanOrEqual(size.width);
  });
}

test("1440×900 首屏结构完整且关键字段无需 hover", async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await stubIpc(page);
  await page.goto("/profiles");

  // Space 侧轨与命令栏都在。
  await expect(page.locator(".space-rail")).toBeVisible();
  await expect(page.locator(".command-bar")).toBeVisible();
  await expect(
    page.getByRole("heading", { level: 1 }).filter({ hasText: "Deep Current" }),
  ).toBeVisible();

  // Live session 面板。
  await expect(page.getByRole("region", { name: "Live sessions" })).toBeVisible();

  // 名称、状态、代理与 proof 都在首屏可见，不需要悬停展开。
  const card = page.locator(".profile-card").first();
  await expect(card).toBeVisible();
  await expect(card).toContainText("Growth");
  await expect(card.locator(".profile-status")).toBeVisible();
  await expect(card.locator(".proof-segment").first()).toBeVisible();

  // 契约禁止常驻右侧检查器与表格布局。
  await expect(page.locator("table")).toHaveCount(0);
  await expect(page.locator("aside[aria-label='Inspector']")).toHaveCount(0);

  const box = await overflow(page);
  expect(box.scrollWidth).toBeLessThanOrEqual(box.clientWidth);
});

test("卡片不会缩成不可读的多列网格", async ({ page }) => {
  await page.setViewportSize({ width: 1024, height: 768 });
  await stubIpc(page);
  await page.goto("/profiles");

  const cards = page.locator(".profile-card");
  await expect(cards.first()).toBeVisible();
  const count = await cards.count();
  for (let index = 0; index < count; index += 1) {
    const box = await cards.nth(index).boundingBox();
    expect(box).not.toBeNull();
    // 卡片宽度低于约 240px 时正文与按钮会挤成一列不可读；用这个下限拦住
    // "四列卡片墙" 与窄屏残留网格。
    expect(box?.width ?? 0).toBeGreaterThan(240);
  }
});
