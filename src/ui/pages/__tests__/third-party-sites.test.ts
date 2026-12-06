import { readdirSync, readFileSync, statSync } from "node:fs";
import { dirname, join, relative } from "node:path";
import { fileURLToPath } from "node:url";
import { describe, expect, it } from "vitest";

// UI-020：CreepJS、BrowserLeaks 等第三方结果只出现在辅助说明或报告中，
// 不作为 UI 判定、proof 通过条件或门禁证据；界面不出现「已通过某第三方站点」。
//
// 这不是在测某个功能，而是在守住一条边界：一旦有代码开始读第三方站点的结论
// 来决定 proof 或放行启动，这条会红。源码扫描比运行时断言更早、更省。

const HERE = dirname(fileURLToPath(import.meta.url));
const ROOT = join(HERE, "..", "..", "..", "..");

/** 只看产品代码：UI 与桌面宿主。文档与测试本身可以提到这些站点。 */
const SCAN_ROOTS = [join(ROOT, "src", "ui"), join(ROOT, "src-tauri", "src")];

const MARKERS = [/creepjs/i, /browserleaks/i, /browserscan/i, /amiunique/i];

function files(dir: string, out: string[] = []): string[] {
  let entries: string[];
  try {
    entries = readdirSync(dir);
  } catch {
    return out;
  }
  for (const entry of entries) {
    const full = join(dir, entry);
    const stats = statSync(full);
    if (stats.isDirectory()) {
      if (entry === "node_modules" || entry === "__tests__") continue;
      files(full, out);
      continue;
    }
    if (/\.(ts|tsx|rs)$/.test(entry)) out.push(full);
  }
  return out;
}

describe("third-party fingerprint sites (UI-020)", () => {
  it("never appear in product code", () => {
    const offenders: { file: string; marker: string }[] = [];
    for (const root of SCAN_ROOTS) {
      for (const file of files(root)) {
        const text = readFileSync(file, "utf8");
        for (const marker of MARKERS) {
          if (marker.test(text)) {
            offenders.push({ file: relative(ROOT, file), marker: marker.source });
          }
        }
      }
    }
    expect(
      offenders,
      `third-party fingerprint sites must stay out of product code: ${JSON.stringify(offenders, null, 2)}`,
    ).toEqual([]);
  });

  // PRD-FR-059
  it("are never claimed as a pass in the UI", () => {
    const uiRoot = join(ROOT, "src", "ui");
    const claims = /已通过\s*(CreepJS|BrowserLeaks)|passed\s+(CreepJS|BrowserLeaks)/i;
    const offenders: string[] = [];
    for (const file of files(uiRoot)) {
      if (/\.test\./.test(file)) continue;
      if (claims.test(readFileSync(file, "utf8"))) {
        offenders.push(relative(ROOT, file));
      }
    }
    expect(offenders, `UI must not claim a third-party pass: ${offenders.join(", ")}`).toEqual([]);
  });
});
