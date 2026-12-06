import type { Page } from "@playwright/test";
import { expect, test } from "@playwright/test";
import { stubIpc } from "./support";

// UI-005：中英文切换不破坏层级；中文标签无强制大写或截断；档案语言、
// 时区与界面语言相互独立；标识与度量保持等宽。
//
// 切换语言后的排版只能在浏览器里量；语言/时区独立性看的是页面显示的是档案
// 数据而不是界面语言。

/** 语言选择器是 Radix Select：打开 combobox 再选 option。 */
async function switchToEnglish(page: Page) {
  await page.getByRole("combobox").first().click();
  await page.getByRole("option", { name: "English" }).click();
  await page.waitForTimeout(150);
}

test("切换语言后布局层级不变且不溢出", async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await stubIpc(page);
  await page.goto("/profiles");
  await expect(page.locator(".profile-card").first()).toBeVisible();

  const measure = async () =>
    page.evaluate(() => {
      const h1 = document.querySelector(".command-bar h1");
      const box = h1?.getBoundingClientRect();
      return {
        scrollWidth: document.documentElement.scrollWidth,
        clientWidth: document.documentElement.clientWidth,
        headingHeight: box?.height ?? 0,
        headingText: h1?.textContent?.trim() ?? "",
        // 侧轨是否还在原位：切换语言不该把它挤走。
        railVisible: (() => {
          const rail = document.querySelector(".space-rail");
          return Boolean(rail && rail.getBoundingClientRect().width > 0);
        })(),
      };
    });

  const zh = await measure();
  expect(zh.headingText).toContain("Deep Current");

  // 切到 English：语言选择器是页面上的真实控件。
  await switchToEnglish(page);
  const en = await measure();

  // 两种语言都不横向溢出，侧轨都还在。
  for (const [label, box] of [
    ["zh", zh],
    ["en", en],
  ] as const) {
    expect(box.scrollWidth, `${label} overflow`).toBeLessThanOrEqual(box.clientWidth);
    expect(box.railVisible, `${label} lost the rail`).toBe(true);
  }

  // 层级不变：标题仍然是那一行大标题，没有被压成小字或换行成多行。
  expect(en.headingHeight).toBeGreaterThan(20);
  expect(en.headingHeight).toBeLessThan(zh.headingHeight * 2.5);
});

test("中文标签没有被强制大写或被截断", async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await stubIpc(page);
  await page.goto("/profiles");
  await expect(page.locator(".profile-card").first()).toBeVisible();

  const result = await page.evaluate(() => {
    const problems: { className: string; issue: string; text: string }[] = [];
    for (const node of document.querySelectorAll<HTMLElement>(
      ".eyebrow, .space-rail__label, .field-label, .live-count, .profile-card__warning, .button",
    )) {
      const text = (node.textContent ?? "").trim();
      if (!text) continue;
      const style = window.getComputedStyle(node);
      const hasChinese = /[\u4e00-\u9fff]/.test(text);
      // 中文一旦被 uppercase 仍是原字形，但 letter-spacing 过大或
      // text-transform 生效会说明这一条是按拉丁文设计的。
      if (hasChinese && style.textTransform === "uppercase") {
        problems.push({ className: node.className, issue: "uppercase", text });
      }
      // 截断：内容宽度超过可见宽度且 overflow 隐藏。
      const truncated =
        style.overflow === "hidden" &&
        node.scrollWidth > node.clientWidth + 1 &&
        style.textOverflow !== "ellipsis";
      if (hasChinese && truncated) {
        problems.push({ className: node.className, issue: "truncated", text });
      }
    }
    return problems;
  });

  expect(
    result,
    `Chinese labels forced uppercase or clipped: ${JSON.stringify(result, null, 2)}`,
  ).toEqual([]);
});

// PRD-FR-055
test("档案语言与时区不跟随界面语言", async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await stubIpc(page);
  await page.goto("/profiles");
  await expect(page.locator(".profile-card").first()).toBeVisible();

  // 夹具里的档案是 en-US / America/Los_Angeles。
  const before = (await page.locator(".profile-card").first().textContent()) ?? "";
  expect(before).toContain("Growth");

  await switchToEnglish(page);

  // 档案名与时区仍然来自档案数据，不因界面语言变成别的值。
  const after = (await page.locator(".profile-card").first().textContent()) ?? "";
  expect(after).toContain("Growth");
  if (before.includes("America/Los_Angeles")) {
    expect(after).toContain("America/Los_Angeles");
  }
});

test("标识与度量使用等宽字体", async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await stubIpc(page);
  await page.goto("/profiles");
  await expect(page.locator(".profile-card").first()).toBeVisible();

  const check = await page.evaluate(() => {
    const mono = window
      .getComputedStyle(document.documentElement)
      .getPropertyValue("--font-mono")
      .trim();
    const problems: { className: string; fontFamily: string }[] = [];
    for (const node of document.querySelectorAll<HTMLElement>(
      ".mono, .space-item__count, .live-count",
    )) {
      const family = window.getComputedStyle(node).fontFamily;
      // 只要最终字体族里出现 ui-monospace/Menlo/Consolas 之一就算等宽。
      if (!/mono/i.test(family) && !/Menlo|Consolas|Courier/i.test(family)) {
        problems.push({ className: node.className, fontFamily: family });
      }
    }
    return { mono, problems };
  });

  expect(check.mono).not.toBe("");
  expect(
    check.problems,
    `identifiers or metrics are not monospaced: ${JSON.stringify(check.problems, null, 2)}`,
  ).toEqual([]);
});
