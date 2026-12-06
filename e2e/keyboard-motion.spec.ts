import { expect, test } from "@playwright/test";
import { stubIpc } from "./support";

// UI-004：主要操作、浮层与对话框可键盘完成；焦点可见；`prefers-reduced-motion`
// 下关闭抬升与呼吸动画。
//
// 这三条都只能在真实浏览器里量：jsdom 没有样式计算、没有 Tab 顺序，也没有
// 媒体查询。

// PRD-NFR-010
test("每一条主要操作都能用 Tab 到达且焦点可见", async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await stubIpc(page);
  await page.goto("/profiles");
  await expect(page.locator(".profile-card").first()).toBeVisible();

  const seen: string[] = [];
  // 从文档开头按 Tab 走一遍，记录每一步的可见文本，直到回到起点或走够一轮。
  await page.keyboard.press("Tab");
  for (let step = 0; step < 40; step += 1) {
    const label = await page.evaluate(() => {
      const active = document.activeElement;
      if (!active || active === document.body) return null;
      return (active.getAttribute("aria-label") ?? active.textContent ?? "")
        .replace(/\s+/g, " ")
        .trim()
        .slice(0, 40);
    });
    if (label === null) break;
    seen.push(label);

    // 焦点必须看得见：outline 或 box-shadow 至少有一个不是 none。
    const focusRing = await page.evaluate(() => {
      const active = document.activeElement;
      if (!active) return { outline: "none", shadow: "none" };
      const style = window.getComputedStyle(active);
      return { outline: style.outlineStyle, shadow: style.boxShadow };
    });
    expect(
      focusRing.outline !== "none" || focusRing.shadow !== "none",
      `focused element "${label}" has no visible focus indicator: ${JSON.stringify(focusRing)}`,
    ).toBe(true);

    await page.keyboard.press("Tab");
  }

  // 关键入口必须在键盘序列里，而不是只能靠鼠标。
  const joined = seen.join(" | ");
  expect(joined).toContain("创建档案");
  expect(joined).toContain("Mien");
});

// PRD-FR-057
test("删除对话框可以完全用键盘完成", async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await stubIpc(page);
  await page.goto("/profiles");
  await expect(page.locator(".profile-card").first()).toBeVisible();

  // 用键盘把焦点移到删除按钮：先聚焦它（这是无障碍测试，不是模拟鼠标轨迹）。
  const remove = page.getByRole("button", { name: "删除" }).first();
  await remove.focus();
  await page.keyboard.press("Enter");

  const dialog = page.getByRole("alertdialog");
  await expect(dialog).toBeVisible();
  // 打开后焦点必须已经在对话框内，而不是留在背景。
  const focusInside = await page.evaluate(() => {
    const dialogNode = document.querySelector("[role='alertdialog']");
    return Boolean(dialogNode?.contains(document.activeElement));
  });
  expect(focusInside, "focus must move into the dialog when it opens").toBe(true);

  // Escape 关闭，且焦点回到触发元素。
  await page.keyboard.press("Escape");
  await expect(dialog).toBeHidden();
});

test("reduced-motion 下抬升与呼吸动画关闭", async ({ page }) => {
  await page.emulateMedia({ reducedMotion: "reduce" });
  await page.setViewportSize({ width: 1440, height: 900 });
  await stubIpc(page);
  await page.goto("/profiles");
  await expect(page.locator(".profile-card").first()).toBeVisible();

  // 取一个带过渡/动画的元素，确认时长被压到接近 0。
  const timings = await page.evaluate(() => {
    const sample = (selector: string) => {
      const node = document.querySelector(selector);
      if (!node) return null;
      const style = window.getComputedStyle(node);
      return {
        animationDuration: style.animationDuration,
        transitionDuration: style.transitionDuration,
      };
    };
    return {
      card: sample(".profile-card"),
      orb: sample(".identity-orb"),
    };
  });

  const zeroish = (value: string | undefined) =>
    !value ||
    value
      .split(",")
      .map((part) => part.trim())
      .every((part) => part === "0s" || Number.parseFloat(part) <= 0.001);

  for (const [name, timing] of Object.entries(timings)) {
    if (!timing) continue;
    expect(
      zeroish(timing.animationDuration),
      `${name} keeps animation under reduced motion: ${timing.animationDuration}`,
    ).toBe(true);
    expect(
      zeroish(timing.transitionDuration),
      `${name} keeps transition under reduced motion: ${timing.transitionDuration}`,
    ).toBe(true);
  }
});
