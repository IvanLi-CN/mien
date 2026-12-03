#!/usr/bin/env bun
/**
 * 生成 `docs/GATE-COVERAGE.md`：门禁 ID 到测试映射的当前进度。
 *
 * 这份文档以前是手写的，很快就和事实脱节（写着「169 条全部 missing」时，
 * `id-map.json` 其实已经映射了一百多条）。现在它只由本脚本产出：
 * - ID 全集来自 `scripts/release/gate.mjs` 的 `REQUIRED_IDS`（唯一来源），
 * - 映射来自 `docs/release/id-map.json`，
 * - 不读测试运行结果，所以它描述「映射了什么」，不声称任何一条通过。
 *
 * 用法：`bun scripts/release/gate-coverage.mjs [--check]`
 * `--check` 只比对，不写文件；CI 用它防止文档再次漂移。
 */

import { readFileSync, writeFileSync } from "node:fs";
import path from "node:path";
import { NON_GATE_IDS, REQUIRED_IDS } from "./gate.mjs";

const root = process.env.CONTRACTS_ROOT ?? ".";
const docPath = path.join(root, "docs/GATE-COVERAGE.md");
const mapPath = path.join(root, "docs/release/id-map.json");
const checkOnly = process.argv.includes("--check");

const map = JSON.parse(readFileSync(mapPath, "utf8"));

/** 族名 = ID 去掉最后的 `-NNN` 段。 */
function familyOf(id) {
  return id.replace(/-[0-9]{3}$/, "");
}

const families = new Map();
for (const id of REQUIRED_IDS) {
  const family = familyOf(id);
  if (!families.has(family)) families.set(family, []);
  families.get(family).push(id);
}

const mapped = (id) => Array.isArray(map[id]) && map[id].length > 0;
const total = REQUIRED_IDS.length;
const mappedIds = REQUIRED_IDS.filter(mapped);
const emptyFamilies = [...families].filter(([, ids]) => ids.every((id) => !mapped(id)));

const rows = [...families]
  .map(([family, ids]) => {
    const done = ids.filter(mapped).length;
    return `| \`${family}-*\` | ${ids.length} | ${done} | ${ids.length - done} |`;
  })
  .join("\n");

const unimplemented = [...families]
  .filter(([, ids]) => ids.every((id) => !mapped(id)))
  .map(([family, ids]) => `- \`${family}-*\` (${ids.length} 条)`);

const doc = `# 门禁映射进度

> 本文件由 \`scripts/release/gate-coverage.mjs\` 生成，请勿手改。
> CI 用 \`bun scripts/release/gate-coverage.mjs --check\` 比对，文档与映射不一致即失败。

它只回答一件事：**每个门禁 ID 有没有指向测试**。它不声称任何一条通过 ——
通过与否取决于测试是否在这台机器上真跑过，由 \`scripts/release/evidence-from-tests.mjs\`
绑定 \`source_sha\` 后写入 \`release-gate.json\`。

## 总量

| 项 | 值 |
| --- | --- |
| 门禁 ID 总数 | ${total} |
| 已映射到测试 | ${mappedIds.length} |
| 尚未映射 | ${total - mappedIds.length} |

非门禁 ID（可记录但不参与门禁）：${NON_GATE_IDS.map((id) => `\`${id}\``).join("、")}。

## 按族

| 族 | ID 数 | 已映射 | 未映射 |
| --- | --- | --- | --- |
${rows}

## 尚无任何映射的族

${
  emptyFamilies.length === 0
    ? "无：每个族的至少一条已有测试指向。"
    : unimplemented.join("\n") +
      "\n\n这些族要么需要真实运行环境（真实内核、受控代理节点、签名产物、基准机），\n要么是人工验收项；没有测试源不是遗漏，而是证据类型不同。"
}

## 如何补一条

1. 在 \`docs/release/id-map.json\` 给该 ID 加上测试名（测试名要能被
   \`evidence-from-tests.mjs\` 从运行输出里认出来）。
2. 重跑 \`bun scripts/release/gate-coverage.mjs\` 更新本文件。
3. 不要为了让数字好看把 ID 指向只覆盖一行的部分行为的测试 —— 撤回映射比错误映射便宜。
`;

if (checkOnly) {
  const current = readFileSync(docPath, "utf8");
  if (current !== doc) {
    console.error(
      "docs/GATE-COVERAGE.md is out of date; run `bun scripts/release/gate-coverage.mjs`",
    );
    process.exit(1);
  }
  console.log("GATE-COVERAGE.md is current");
} else {
  writeFileSync(docPath, doc);
  console.log(
    `wrote ${docPath}: ${mappedIds.length}/${total} mapped, ${emptyFamilies.length} empty family(ies)`,
  );
}
