import { readdirSync, readFileSync, statSync } from "node:fs";
import { dirname, join, relative } from "node:path";
import { fileURLToPath } from "node:url";
import { describe, expect, it } from "vitest";

// FP-013：`navigator.plugins`/`mimeTypes`、字体与 `screen.*` 是宿主绑定字段，
// 产品不能声称它们随种子或画像变化。跨种子差异率统计也不得把它们算进去。
//
// 这条守护存在的理由：一旦某处开始把插件面当成「画像的一部分」来宣传，用户会
// 以为换个种子就能改变它，而实际拿到的是宿主值——这是最容易被当成 bug 的误导。
// 源码扫描比运行时断言更早、更省，也和 UI-020 的写法保持一致。

const HERE = dirname(fileURLToPath(import.meta.url));
const ROOT = join(HERE, "..", "..", "..", "..");

/** 只扫产品代码；测试与文档可以讨论这些字段。 */
const SCAN_ROOTS = [join(ROOT, "src", "ui"), join(ROOT, "src-tauri", "src")];

/** 声称「插件/字体/屏幕随种子或画像变化」的措辞，中英文都算。 */
const CLAIMS = [
  /插件[^。\n]{0,12}随(种子|画像|指纹)/,
  /(字体|屏幕)[^。\n]{0,12}随(种子|画像|指纹)/,
  /plugins?[^.\n]{0,20}(vary|varies|change|changes)[^.\n]{0,20}(seed|persona)/i,
  /(fonts?|screen)[^.\n]{0,20}(vary|varies|change|changes)[^.\n]{0,20}(seed|persona)/i,
];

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

describe("host-bound fingerprint fields (FP-013)", () => {
  it("are never described as following the seed or persona", () => {
    const offenders: { file: string; claim: string }[] = [];
    for (const root of SCAN_ROOTS) {
      for (const file of files(root)) {
        const text = readFileSync(file, "utf8");
        for (const claim of CLAIMS) {
          const hit = text.match(claim);
          if (hit) offenders.push({ file: relative(ROOT, file), claim: hit[0] });
        }
      }
    }
    expect(
      offenders,
      `plugins, fonts and screen fields are host-bound and must not be sold as per-persona: ${JSON.stringify(offenders, null, 2)}`,
    ).toEqual([]);
  });

  // PRD-FR-015
  it("are still disclosed as host-bound in both locales", () => {
    // 反向守护：删除正确表述同样会让用户误判，所以正例必须存在。
    const i18n = readFileSync(join(ROOT, "src", "ui", "i18n.ts"), "utf8");
    expect(i18n).toMatch(/只读；字体、插件面和屏幕字段受宿主约束/);
    expect(i18n).toMatch(/Read only; fonts, plugins and screen fields follow the host/);
  });
});
