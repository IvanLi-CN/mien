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

/** `test name ... ok` → Set(name) */
const passed = new Set();
for (const line of readFileSync(args.results, "utf8").split("\n")) {
  const match = line.match(/^test (\S+) \.\.\. ok$/);
  if (match) passed.add(match[1]);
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
      if (assertion.title) passed.add(assertion.title);
    }
  }
}

const generatedAt = new Date().toISOString();
const command = `cargo test --workspace --no-fail-fast  (MIEN_KERNEL_BIN/MIEN_XRAY_BIN set)`;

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
