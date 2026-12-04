import { expect, test } from "@playwright/test";
import { stubIpc } from "./support";

// UI-007：身份渐变只用于 Space、orb 与 aura；状态色只用于状态；
// 无玻璃、霓虹、纯黑纯白大面积底色或等宽四列卡片墙。
//
// 全部通过计算样式判断：这些是渲染后的取值，不是源码里的字面量。

test("身份渐变只出现在 Space、orb 与 aura 上", async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await stubIpc(page);
  await page.goto("/profiles");
  await expect(page.locator(".profile-card").first()).toBeVisible();

  const offenders = await page.evaluate(() => {
    // 允许渐变的选择器前缀：身份区域本身，以及 aura（live-empty / 空状态 orb）。
    const allowed = [
      ".brand-mark",
      ".space-item--selected",
      ".identity-orb",
      ".live-empty",
      ".live-empty__signal",
      ".empty-orb",
      ".profile-card",
      ".profiles-shell",
    ];
    const results: { selector: string; background: string }[] = [];
    for (const node of document.querySelectorAll<HTMLElement>("body *")) {
      const background = window.getComputedStyle(node).backgroundImage;
      if (!background.includes("gradient")) continue;
      const selector = `.${[...node.classList].join(".")}`;
      const permitted = allowed.some((prefix) =>
        [...node.classList].some((name) => `.${name}`.startsWith(prefix)),
      );
      if (!permitted) results.push({ selector, background });
    }
    return results;
  });

  expect(
    offenders,
    `gradients outside the identity surfaces: ${JSON.stringify(offenders, null, 2)}`,
  ).toEqual([]);
});

test("状态色只用于状态，不用于装饰", async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await stubIpc(page);
  await page.goto("/profiles");
  await expect(page.locator(".profile-card").first()).toBeVisible();

  // 状态色：绿 / 琥珀 / 红。除 `.profile-status--*` 与 `.proof-segment--*` 外，
  // 任何元素的 color 都不应是这三个值。
  const statusHex = ["rgb(69, 212, 131)", "rgb(255, 180, 84)", "rgb(255, 107, 107)"];
  const offenders = await page.evaluate((colors) => {
    const results: { className: string; color: string }[] = [];
    for (const node of document.querySelectorAll<HTMLElement>("body *")) {
      // 允许的语义：状态、proof、事件语气、降低保证警告、危险动作、
      // Live session 里的可达性。它们都是"说状态"，不是装饰。降低保证徽标
      // （`FP-008`）与 proof 同性质：它报告结论，不是配色。
      const statusContext = [
        ".profile-status",
        ".proof-segment",
        ".event-row--warn",
        ".event-row--bad",
        ".profile-card__warning",
        ".assurance-badge",
        ".button--danger",
        ".live-item",
        ".space-rail__footer",
        ".list-notice",
        ".card-success",
        ".form-success",
      ].join(", ");
      if (node.closest(statusContext)) continue;
      const color = window.getComputedStyle(node).color;
      if (colors.includes(color)) {
        results.push({ className: node.className, color });
      }
    }
    return results;
  }, statusHex);

  expect(
    offenders,
    `status colours used as decoration: ${JSON.stringify(offenders, null, 2)}`,
  ).toEqual([]);
});

test("没有大面积纯黑或纯白底色", async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await stubIpc(page);
  await page.goto("/profiles");
  await expect(page.locator(".profile-card").first()).toBeVisible();

  const offenders = await page.evaluate(() => {
    const results: { className: string; area: number; color: string }[] = [];
    const viewport = window.innerWidth * window.innerHeight;
    for (const node of document.querySelectorAll<HTMLElement>("body *")) {
      const style = window.getComputedStyle(node);
      const match = style.backgroundColor.match(/rgba?\(([^)]+)\)/);
      if (!match) continue;
      const parts = (match[1] ?? "")
        .split(/[,\s/]+/)
        .filter(Boolean)
        .map(Number);
      if (parts.length < 3) continue;
      const [r, g, b, a = 1] = parts;
      if (a < 0.9) continue;
      const pureBlack = r === 0 && g === 0 && b === 0;
      const pureWhite = r === 255 && g === 255 && b === 255;
      if (!pureBlack && !pureWhite) continue;
      const box = node.getBoundingClientRect();
      const area = box.width * box.height;
      // 超过视口 12% 视为"大面积"。
      if (area > viewport * 0.12) {
        results.push({
          className: node.className,
          area: Math.round(area),
          color: style.backgroundColor,
        });
      }
    }
    return results;
  });

  expect(
    offenders,
    `large pure black/white backgrounds: ${JSON.stringify(offenders, null, 2)}`,
  ).toEqual([]);
});

test("卡片不是等宽四列墙", async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await stubIpc(page);
  await page.goto("/profiles");
  await expect(page.locator(".profile-card").first()).toBeVisible();

  // 每张卡都量一次宽度：如果四张以上宽度完全相同，就是等宽卡片墙。
  const widths = await page.evaluate(() =>
    [...document.querySelectorAll<HTMLElement>(".profile-card")].map((node) =>
      Math.round(node.getBoundingClientRect().width),
    ),
  );
  expect(widths.length).toBeGreaterThan(0);
  const unique = new Set(widths);
  if (widths.length >= 4) {
    expect(
      unique.size,
      `four or more cards share one width — that is the uniform wall: ${widths.join(", ")}`,
    ).toBeGreaterThan(1);
  }
});

test("没有玻璃拟态或霓虹阴影", async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await stubIpc(page);
  await page.goto("/profiles");
  await expect(page.locator(".profile-card").first()).toBeVisible();

  const offenders = await page.evaluate(() => {
    const results: { className: string; reason: string; value: string }[] = [];
    for (const node of document.querySelectorAll<HTMLElement>(
      ".profile-card, .space-rail, .command-bar, .filter-bar, .settings-panel, .proxy-import",
    )) {
      const style = window.getComputedStyle(node);
      if (style.backdropFilter && style.backdropFilter !== "none") {
        results.push({
          className: node.className,
          reason: "backdrop-filter",
          value: style.backdropFilter,
        });
      }
      // 霓虹阴影：彩色且模糊半径很大。
      for (const shadow of style.boxShadow.split(/,(?![^(]*\))/)) {
        const match = shadow.match(/rgba?\(([^)]+)\)\s+(-?\d+)px\s+(-?\d+)px\s+(\d+)px/);
        if (!match) continue;
        const [, raw, , , blurRaw] = match;
        const parts = (raw ?? "")
          .split(/[,\s/]+/)
          .filter(Boolean)
          .map(Number);
        const blur = Number(blurRaw ?? 0);
        const colorful = !(parts[0] === parts[1] && parts[1] === parts[2]);
        if (colorful && blur >= 24) {
          results.push({ className: node.className, reason: "neon-shadow", value: shadow.trim() });
        }
      }
    }
    return results;
  });

  expect(offenders, `glass or neon styling: ${JSON.stringify(offenders, null, 2)}`).toEqual([]);
});
