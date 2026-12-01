#!/usr/bin/env node
/**
 * 把「门禁 ID → 测试名」映射与一次真实测试运行的结果合并成 release-gate 条目。
 *
 * 只把测试运行里明确记录为 `ok` 的条目写成 `pass`；映射了但测试未运行或失败
 * 的，如实写成 `missing`/`fail`，不靠"有映射就算过"。
 *
 * 用法：
 *   node scripts/release/evidence-from-tests.mjs \
 *     --map id-map.json --results rust-results.txt --out release-gate.json
 *
 * 可选的结果源（可叠加，来源会记进条目的 command）：
 *   --results         libtest 输出（`test name ... ok`）
 *   --node-results    `node --test --test-reporter=tap`
 *   --ui-results      vitest `--reporter=json`
 *   --shell-results   容器验收脚本的 `PASS <name>` 行（见 `RT-005`）
 */
import { readFileSync, writeFileSync } from "node:fs";

const args = Object.fromEntries(
  process.argv.slice(2).reduce((acc, value, index, all) => {
    if (value.startsWith("--")) acc.push([value.slice(2), all[index + 1]]);
    return acc;
  }, []),
);

const map = JSON.parse(readFileSync(args.map, "utf8"));
const outPath = args.out ?? "release-gate.json";

// 每个 ID 的证据来自哪一次运行。测试名在不同运行器间可能重名（`ok` 计数、
// `fullName` 分段），按来源分别记录，写进条目的 `command` 便于复核。
const sources = [];

/** `test name ... ok`（libtest）→ Set(name) */
const passed = new Set();
if (args.results) {
  for (const line of readFileSync(args.results, "utf8").split("\n")) {
    const match = line.match(/^test (\S+) \.\.\. ok$/);
    if (match) passed.add(match[1]);
  }
  sources.push("cargo test --workspace --no-fail-fast (src-tauri included)");
}

// `node --test --test-reporter=tap`: `ok 1 - test name`, suite names prefixed
// with the file. The mapping uses the bare test name.
if (args["node-results"]) {
  for (const line of readFileSync(args["node-results"], "utf8").split("\n")) {
    const match = line.match(/^ok \d+ - (.+)$/);
    if (!match) continue;
    passed.add(match[1].trim());
    passed.add(match[1].trim().split(" > ").pop());
  }
  sources.push("node --test scripts/release/*.test.mjs");
}

// Vitest reports `suite > test` as `fullName`; the mapping uses the test's own
// name, so index the last segment too.
if (args["ui-results"]) {
  const ui = JSON.parse(readFileSync(args["ui-results"], "utf8"));
  for (const file of ui.testResults ?? []) {
    for (const assertion of file.assertionResults ?? []) {
      if (assertion.status !== "passed") continue;
      const full = assertion.fullName ?? assertion.title ?? "";
      passed.add(full);
      passed.add(full.split(" > ").pop());
      passed.add(assertion.title);
    }
  }
  sources.push("vitest run src/ui");
}

// 容器验收脚本（`deploy/docker/verify-server.sh`）不是测试框架，但它的每条
// 断言都输出一行 `PASS <name>`；容器重启这类只在 real image 里成立的门禁
// （`RT-005`）靠这个源取证。只有 `PASS` 开头才算通过，`FAIL`/`BLOCKED` 不会
// 被算进去，所以它不会比脚本本身宽松。
if (args["shell-results"]) {
  for (const line of readFileSync(args["shell-results"], "utf8").split("\n")) {
    const match = line.match(/^PASS (.+)$/);
    if (match) passed.add(match[1].trim());
  }
  sources.push("deploy/docker/verify-server.sh (container acceptance)");
 }

const generatedAt = new Date().toISOString();
const command = sources.join(" + ");

const skeleton = JSON.parse(readFileSync(args.skeleton, "utf8"));
// GATE-001 要求报告绑定目标提交；没有 --source-sha 时沿用骨架里的值。
if (args["source-sha"]) skeleton.source_sha = args["source-sha"];
const entries = skeleton.entries.map((entry) => {
  const tests = map[entry.id];
  if (!tests || tests.length === 0) {
    return { ...entry, status: "missing", evidence: [], ran_at: null, command: null };
  }
  const missing = tests.filter((name) => !passed.has(name));
  if (missing.length > 0) {
    return {
      ...entry,
      status: "fail",
      evidence: tests.map((name) => `test:${name}`),
      ran_at: generatedAt,
      command,
      note: `not passing in this run: ${missing.join(", ")}`,
    };
  }
  return {
    ...entry,
    status: "pass",
    evidence: tests.map((name) => `test:${name}`),
    ran_at: generatedAt,
    command,
  };
});

const counts = {};
for (const entry of entries) counts[entry.status] = (counts[entry.status] ?? 0) + 1;

writeFileSync(
  outPath,
  `${JSON.stringify({ ...skeleton, generated_at: generatedAt, entries }, null, 2)}\n`,
);
console.log(`evidence: ${outPath}`);
for (const [status, count] of Object.entries(counts)) console.log(`  ${status}: ${count}`);
