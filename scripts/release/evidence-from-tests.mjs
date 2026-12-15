#!/usr/bin/env node
/**
 * 把「门禁 ID → 测试名」映射与一次真实测试运行的结果合并成 release-gate 条目。
 *
 * 只把测试运行里明确记录为 `ok` 的条目写成 `pass`；映射了但测试未运行或失败
 * 的，如实写成 `missing`/`fail`，不靠"有映射就算过"。
 *
 * 用法：
 *   bun scripts/release/gate.mjs --init --out skeleton.json --source-sha "$SHA"
 *   node scripts/release/evidence-from-tests.mjs \
 *     --map docs/release/id-map.json --skeleton skeleton.json \
 *     --results libtest.txt --node-results tap.txt \
 *     --ui-results vitest.json --playwright-results ui-e2e.json --shell-results shell.txt \
 *     --source-sha "$SHA" --out release-gate.json
 *
 * 可选的结果源（可叠加，来源会记进条目的 command）：
 *   --results             libtest 输出（`test name ... ok`）
 *   --node-results        `node --test --test-reporter=tap`
 *   --ui-results          vitest `--reporter=json`
 *   --playwright-results  Playwright `--reporter=json`
 *   --shell-results       容器验收脚本的 `PASS <name>` 行（见 `RT-005`）
 */
import { createHash } from "node:crypto";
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

// 证据不是测试名，而是产出这些 `ok` 行的文件本身：`release-gate.schema.json`
// 要求 `{path, sha256}`，sha256 必须对得上被审查的字节。因此每个源只读一次，
// 同一份字节既用来解析也用来算摘要。
const passed = new Set();
const sourceOf = new Map();

function readSource(file) {
  const bytes = readFileSync(file);
  return {
    text: bytes.toString("utf8"),
    evidence: { path: file, sha256: createHash("sha256").update(bytes).digest("hex") },
  };
}

function record(name, evidence) {
  passed.add(name);
  if (!sourceOf.has(name)) sourceOf.set(name, evidence);
  // libtest 打印的是限定名（`storage::sqlite::tests::the_test`），而映射写的是
  // 裸名。模块前缀不影响「这个测试跑过且通过」的事实，因此同时记最后一个段。
  const bare = name.split("::").pop();
  if (bare !== name) {
    passed.add(bare);
    if (!sourceOf.has(bare)) sourceOf.set(bare, evidence);
  }
}

/** `test name ... ok`（libtest）→ Set(name) */
if (args.results) {
  const { text, evidence } = readSource(args.results);
  // `--nocapture` 让测试自己的输出插进结果行，libtest 于是把它拆成两段：
  //   test the_name ... some printed text
  //   another printed line
  //   ok
  // 没有输出时仍是经典的一行 `test the_name ... ok`。两种都要认，否则一个真跑
  // 了 30 分钟的用例会因为「打印过东西」被当成没跑过——打印几行都要认，否则
  // 只是把失败门槛从「打印一行」挪到「打印两行」。
  let pending = null;
  for (const line of text.split("\n")) {
    const inline = line.match(/^test (\S+) \.\.\. ok\b/);
    if (inline) {
      record(inline[1], evidence);
      pending = null;
      continue;
    }
    const opened = line.match(/^test (\S+) \.\.\. /);
    if (opened) {
      pending = opened[1];
      continue;
    }
    const trimmed = line.trim();
    // 结构性行证明这段运行已经翻页，未决名等不到结论了：丢弃，不猜。
    if (
      trimmed.startsWith("test result:") ||
      trimmed === "failures:" ||
      /^running \d+ tests?$/.test(trimmed)
    ) {
      pending = null;
      continue;
    }
    if (pending === null) continue;
    if (trimmed === "ok") {
      record(pending, evidence);
      pending = null;
      continue;
    }
    // `FAILED` 与 `ignored` 都不是通过；其余行是测试自己的输出，结果未到，保留未决名。
    if (trimmed === "FAILED" || trimmed === "ignored" || trimmed.startsWith("bench:"))
      pending = null;
  }
  sources.push("cargo test (libtest) across workspace, real-kernel, proxy e2e and soak runs");
}

// `node --test --test-reporter=tap`: `ok 1 - test name`, suite names prefixed
// with the file. The mapping uses the bare test name.
if (args["node-results"]) {
  const { text, evidence } = readSource(args["node-results"]);
  for (const line of text.split("\n")) {
    const match = line.match(/^ok \d+ - (.+)$/);
    if (!match) continue;
    record(match[1].trim(), evidence);
    record(match[1].trim().split(" > ").pop(), evidence);
  }
  sources.push("node --test (TAP) across the scripts/release and scripts/contracts suites");
}

// Vitest reports `suite > test` as `fullName`; the mapping uses the test's own
// name, so index the last segment too.
if (args["ui-results"]) {
  const { text, evidence } = readSource(args["ui-results"]);
  const ui = JSON.parse(text);
  for (const file of ui.testResults ?? []) {
    for (const assertion of file.assertionResults ?? []) {
      if (assertion.status !== "passed") continue;
      const full = assertion.fullName ?? assertion.title ?? "";
      record(full, evidence);
      record(full.split(" > ").pop(), evidence);
      record(assertion.title, evidence);
    }
  }
  sources.push("vitest run src/ui");
}

function* playwrightSpecs(suites) {
  for (const suite of suites) {
    yield* suite.specs;
    if (suite.suites) yield* playwrightSpecs(suite.suites);
  }
}

if (args["playwright-results"]) {
  const { text, evidence } = readSource(args["playwright-results"]);
  const report = JSON.parse(text);
  for (const spec of playwrightSpecs(report.suites)) {
    // `spec.ok` also accepts expected failures and skips; require an actual
    // non-flaky pass in every reported project for this spec.
    if (
      spec.tests.length > 0 &&
      spec.tests.every(
        (run) =>
          run.status === "expected" &&
          run.expectedStatus === "passed" &&
          run.results.at(-1)?.status === "passed",
      )
    ) {
      record(spec.title, evidence);
    }
  }
  sources.push("bun run test:e2e --reporter=list,json");
}

// 容器验收脚本（`deploy/docker/verify-server.sh`）不是测试框架，但它的每条
// 断言都输出一行 `PASS <name>`；容器重启这类只在 real image 里成立的门禁
// （`RT-005`）靠这个源取证。只有 `PASS` 开头才算通过，`FAIL`/`BLOCKED` 不会
// 被算进去，所以它不会比脚本本身宽松。
if (args["shell-results"]) {
  const { text, evidence } = readSource(args["shell-results"]);
  for (const line of text.split("\n")) {
    const match = line.match(/^PASS (.+)$/);
    if (match) record(match[1].trim(), evidence);
  }
  sources.push("PASS lines from verify-server.sh, selftest.sh and verify-gatekeeper.sh");
}

const generatedAt = new Date().toISOString();
const command = sources.join(" + ");

const skeleton = JSON.parse(readFileSync(args.skeleton, "utf8"));
// GATE-001 要求报告绑定目标提交；没有 --source-sha 时沿用骨架里的值。
if (args["source-sha"]) skeleton.source_sha = args["source-sha"];

/** 一个条目通过时，列出真正产出这些 `ok` 行的源文件。 */
function evidenceFor(tests) {
  const used = new Map();
  for (const name of tests) {
    const evidence = sourceOf.get(name);
    if (evidence && !used.has(evidence.path)) used.set(evidence.path, evidence);
  }
  return [...used.values()];
}

const entries = skeleton.entries.map((entry) => {
  const tests = map[entry.id];
  if (!tests || tests.length === 0) {
    return { ...entry, status: "missing", evidence: [], ran_at: null, command: null };
  }
  const missing = tests.filter((name) => !passed.has(name));
  if (missing.length > 0) {
    // schema 不允许附加字段，失败原因只能进日志：报告本身保持契约形状。
    console.error(`evidence: ${entry.id} fail (not passing in this run: ${missing.join(", ")})`);
    return { ...entry, status: "fail", evidence: [], ran_at: generatedAt, command };
  }
  return {
    ...entry,
    status: "pass",
    evidence: evidenceFor(tests),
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
