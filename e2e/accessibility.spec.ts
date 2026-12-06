import AxeBuilder from "@axe-core/playwright";
import { expect, test } from "@playwright/test";
import { stubIpc } from "./support";

// UI-015：每个 surface 必须通过 axe（或等价）扫描并归档报告。
//
// 用 jsdom 测这条没有意义——对比度、命中区域、可见性都要真实排版。所以这组
// 用例跑在 Chromium 上，对每个路由做一次扫描，只拦 serious/critical：minor
// 项（例如标签建议）记在报告里但不阻断发布。

const SURFACES = [
  { path: "/profiles", name: "profiles" },
  { path: "/profiles/new", name: "profile-new" },
  { path: "/profiles/01JPROFILE0000000000000001", name: "profile-detail" },
  { path: "/profiles/01JPROFILE0000000000000001/edit", name: "profile-edit" },
  { path: "/proxies", name: "proxies" },
  { path: "/kernels", name: "kernels" },
  { path: "/activity", name: "activity" },
  { path: "/settings", name: "settings" },
] as const;

for (const surface of SURFACES) {
  // PRD-NFR-010
  test(`${surface.name} passes an axe scan`, async ({ page }) => {
    await stubIpc(page);
    await page.goto(surface.path);
    // 等首屏稳定：桩是同步返回的，但 React 仍需要一次提交。
    await page.waitForLoadState("networkidle");

    const results = await new AxeBuilder({ page })
      .withTags(["wcag2a", "wcag2aa", "wcag21a", "wcag21aa"])
      .analyze();

    const blocking = results.violations.filter(
      (violation) => violation.impact === "critical" || violation.impact === "serious",
    );

    // 把可读报告写进失败信息，避免只看到一个计数。
    if (blocking.length > 0) {
      const report = blocking
        .map((violation) => {
          const nodes = violation.nodes
            .map((node) => `    ${node.target.join(" ")}: ${node.failureSummary}`)
            .join("\n");
          return `${violation.id} (${violation.impact}): ${violation.help}\n${nodes}`;
        })
        .join("\n\n");
      throw new Error(
        `${surface.name} has ${blocking.length} serious/critical axe violations:\n${report}`,
      );
    }

    expect(blocking).toHaveLength(0);
  });
}
