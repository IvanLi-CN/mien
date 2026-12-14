// PRD 台账校验器本身的测试。
//
// 台账是"哪些功能真的做了"的唯一来源，校验器一旦失效，台账就会退化成声明。
// 这里固定五种必须被拒绝的形态。

import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";

import {
  audit,
  evidencePaths,
  isExecutableEvidence,
  isTestEvidence,
  ledgerRows,
  prdIds,
} from "./prd-coverage.mjs";

const HERE = dirname(fileURLToPath(import.meta.url));
const ROOT = join(HERE, "..", "..");
const prd = readFileSync(join(ROOT, "docs", "PRD.md"), "utf8");
const ledger = readFileSync(join(ROOT, "docs", "PRD-COVERAGE.md"), "utf8");

/** 认为所有路径都存在，只测表格本身。 */
const allExist = () => true;

test("仓库里的台账完整通过", () => {
  const { errors, total } = audit(prd, ledger);
  assert.deepEqual(errors, []);
  // 68 条功能需求 + 10 条非功能需求 + 10 条验收场景。
  assert.equal(total, 88);
});

test("PRD 的 ID 全部被提取到", () => {
  const ids = prdIds(prd);
  assert.equal(ids.length, 88);
  // 三类前缀都要抽到：只抓 PRD-FR-* 会让 NFR 与 ACC 静默漏检，
  // 这不是假想——台账最初就只覆盖了 68 条功能需求。
  assert.equal(ids[0], "PRD-ACC-001");
  assert.ok(ids.includes("PRD-FR-001"));
  assert.ok(ids.includes("PRD-FR-068"));
  assert.ok(ids.includes("PRD-NFR-001"));
  assert.ok(ids.includes("PRD-NFR-010"));
  assert.ok(ids.includes("PRD-ACC-010"));
});

test("漏掉一条会被指名", () => {
  const dropped = ledger.replace(/^\| PRD-FR-060 .*$/m, "");
  const { errors } = audit(prd, dropped, allExist);
  assert.ok(
    errors.some((error) => error.includes("PRD-FR-060: missing from the ledger")),
    errors.join("; "),
  );
});

test("重复一条会被发现", () => {
  const duplicated = `${ledger}\n| PRD-FR-050 | done | \`docs/RELEASE.md\` | — |\n`;
  const { errors } = audit(prd, duplicated, allExist);
  assert.ok(
    errors.some((error) => error.includes("appears 2 times")),
    errors.join("; "),
  );
});

test("不存在的证据路径会被拒绝", () => {
  const broken = ledger.replace(
    "`crates/mien-core/src/kernel/installs.rs::only_one_version_is_active_per_platform`",
    "`nope/none.rs::only_one_version_is_active_per_platform`",
  );
  const { errors } = audit(prd, broken, (relative) => relative !== "nope/none.rs");
  assert.ok(
    errors.some((error) => error.includes("does not exist: nope/none.rs")),
    errors.join("; "),
  );
});

test("partial 与 missing 必须写明缺口", () => {
  // 不依赖台账当前的状态：把某一行改成 partial 且缺口留空，无论仓库里还有什么
  // 状态，这条都必须被判为不合格。
  const blank = `${ledger}
| PRD-FR-001 | partial | \`docs/RELEASE.md\` | — |
`;
  const { errors } = audit(prd, blank, allExist);
  assert.ok(
    errors.some((error) => error.includes("PRD-FR-001: status partial must name the gap")),
    errors.join("; "),
  );
});

test("未知状态被拒绝", () => {
  const wrong = ledger.replace("| PRD-FR-050 | done |", "| PRD-FR-050 | probably |");
  const { errors } = audit(prd, wrong, allExist);
  assert.ok(
    errors.some((error) => error.includes('unknown status "probably"')),
    errors.join("; "),
  );
});

test("台账里出现 PRD 没有的 ID 也会失败", () => {
  const extra = `${ledger}\n| PRD-FR-999 | done | \`docs/RELEASE.md\` | — |\n`;
  const { errors } = audit(prd, extra, allExist);
  assert.ok(
    errors.some((error) => error.includes("PRD-FR-999: in the ledger but not in the PRD")),
    errors.join("; "),
  );
});

test("表格行解析只接受四列布局", () => {
  const rows = ledgerRows("| PRD-FR-001 | done | `a` | — |");
  assert.deepEqual(rows, [{ id: "PRD-FR-001", status: "done", evidence: "`a`", gap: "—" }]);
});

test("证据里的反引号路径被逐个抽出", () => {
  assert.deepEqual(evidencePaths("`a`, `b`, none"), ["a", "b"]);
});

test("只有文档的 done 被拒绝", () => {
  const docOnly = `${ledger}
| PRD-FR-002 | done | \`docs/RELEASE.md\` | — |
`;
  const { errors } = audit(prd, docOnly, allExist);
  assert.ok(
    errors.some((error) => error.includes("are all documentation")),
    errors.join("; "),
  );
});

test("只有源码、没有测试的 done 被拒绝", () => {
  const sourceOnly = `${ledger}
| PRD-FR-002 | done | \`crates/mien-core/src/fingerprint/spec.rs\` | — |
`;
  const { errors } = audit(prd, sourceOnly, allExist, () => "");
  assert.ok(
    errors.some((error) => error.includes("needs a test that runs it")),
    errors.join("; "),
  );
});

test("指向 tests/ 目录算测试证据", () => {
  assert.equal(isTestEvidence("crates/mien-core/tests/slice_e2e.rs"), true);
  assert.equal(isTestEvidence("src/ui/pages/x/__tests__/a.tsx"), true);
  assert.equal(isTestEvidence("src/ui/i18n.test.mjs"), true);
});

test("源文件只有在含内联测试时才算测试证据", () => {
  const withTests = "#[cfg(test)]\nmod tests {\n  #[test]\n  fn a() {}\n}";
  const without = "pub fn a() {}";
  assert.equal(
    isTestEvidence("crates/x/src/lib.rs", () => withTests),
    true,
  );
  assert.equal(
    isTestEvidence("crates/x/src/lib.rs", () => without),
    false,
  );
});

test("Markdown 永远不算可执行证据", () => {
  assert.equal(isExecutableEvidence("docs/BACKUP-RESTORE.md"), false);
  assert.equal(isExecutableEvidence("crates/x/tests/a.rs"), true);
});

test("被指名的测试不声明这条需求时被拒绝", () => {
  const row = `${ledger}\n| PRD-FR-002 | done | \`crates/x/tests/a.rs::guarded\` | — |\n`;
  const { errors } = audit(prd, row, allExist, () => "fn guarded() {}");
  assert.ok(
    errors.some((error) => error.includes("does not declare PRD-FR-002")),
    errors.join("; "),
  );
});

test("测试在紧邻注解里声明需求时通过", () => {
  const row = `${ledger}\n| PRD-FR-002 | done | \`crates/x/tests/a.rs::guarded\` | — |\n`;
  const source = "// PRD-FR-002：这条断言守的就是它。\n#[test]\nfn guarded() {}";
  const { errors } = audit(prd, row, allExist, () => source);
  assert.deepEqual(
    errors.filter((error) => error.includes("does not declare")),
    [],
    errors.join("; "),
  );
});

test("ID 只出现在文件别处不算声明", () => {
  // 这条是规则的要害：只要文件里出现过该 ID 就放行的话，指向任何同文件的测试
  // 都能通过——那正是第三层错配原来的样子。
  const row = `${ledger}\n| PRD-FR-002 | done | \`crates/x/tests/a.rs::guarded\` | — |\n`;
  const source = "// 见 PRD-FR-002 的说明。\n\nfn guarded() {}";
  const { errors } = audit(prd, row, allExist, () => source);
  assert.ok(
    errors.some((error) => error.includes("does not declare PRD-FR-002")),
    errors.join("; "),
  );
});

test("工作流里的 PASS 行能用 YAML 注解声明需求", () => {
  // workflow 是合法证据类型：`PRD-ACC-010` 的 Docker 一侧只能由两次干净构建的
  // 比对给出，那一步跑在 YAML 里。漏掉 YAML 的 `#` 会让这条证据永远无法声明，
  // 台账只能退回到只写 macOS 那一半。
  const row = `${ledger}\n| PRD-FR-002 | done | \`.github/workflows/x.yml::verdict\` | — |\n`;
  const source = [
    "        run: |",
    "          # PRD-FR-002",
    "          echo 'PASS verdict' > gate-evidence/shell-repro.txt",
  ].join("\n");
  const { errors } = audit(prd, row, allExist, () => source);
  assert.deepEqual(
    errors.filter((error) => error.includes("does not declare")),
    [],
    errors.join("; "),
  );
});

test("工作流里隔开一行的 ID 不算声明", () => {
  const row = `${ledger}\n| PRD-FR-002 | done | \`.github/workflows/x.yml::verdict\` | — |\n`;
  const source = [
    "        run: |",
    "          # PRD-FR-002",
    "          set -euo pipefail",
    "          echo 'PASS verdict' > gate-evidence/shell-repro.txt",
  ].join("\n");
  const { errors } = audit(prd, row, allExist, () => source);
  assert.ok(
    errors.some((error) => error.includes("does not declare PRD-FR-002")),
    errors.join("; "),
  );
});
