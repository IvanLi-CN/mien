// `evidence-from-tests.mjs` 的输出必须同时满足两件事：只把真实运行过的测试记成
// pass，并且报告本身能通过 `release-gate.schema.json`。后者曾经不成立——证据写的是
// 测试名字符串，而契约要求 `{path, sha256}`；这样的报告连 `--check` 的 schema 校验
// 都过不了，CI 里也就永远无法用它判定门禁。
import assert from "node:assert/strict";
import { execFileSync, spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import { existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";

import { buildSkeleton, validateGate } from "./gate.mjs";

const HERE = path.dirname(fileURLToPath(import.meta.url));
const GENERATOR = path.join(HERE, "evidence-from-tests.mjs");
const SOURCE_SHA = "0123456789abcdef0123456789abcdef01234567";

const sha256 = (file) => createHash("sha256").update(readFileSync(file)).digest("hex");

test("a qualified libtest name satisfies a bare mapping", () => {
  const directory = mkdtempSync(path.join(tmpdir(), "mien-evidence-"));
  try {
    const libtest = path.join(directory, "libtest.txt");
    writeFileSync(
      libtest,
      "test storage::sqlite::tests::a_new_profile_downloads_directory_is_owner_only ... ok\n",
    );
    const map = path.join(directory, "map.json");
    writeFileSync(
      map,
      JSON.stringify({ "RT-018": ["a_new_profile_downloads_directory_is_owner_only"] }),
    );
    const skeleton = path.join(directory, "skeleton.json");
    writeFileSync(skeleton, JSON.stringify(buildSkeleton({ sourceSha: SOURCE_SHA })));
    const out = path.join(directory, "release-gate.json");

    execFileSync(
      process.execPath,
      [
        GENERATOR,
        "--map",
        map,
        "--skeleton",
        skeleton,
        "--results",
        libtest,
        "--source-sha",
        SOURCE_SHA,
        "--out",
        out,
      ],
      { stdio: ["ignore", "ignore", "ignore"] },
    );

    const document = JSON.parse(readFileSync(out, "utf8"));
    assert.equal(document.entries.find((entry) => entry.id === "RT-018").status, "pass");
  } finally {
    rmSync(directory, { recursive: true, force: true });
  }
});

test("a test that prints under --nocapture still counts as passing", () => {
  const directory = mkdtempSync(path.join(tmpdir(), "mien-evidence-"));
  try {
    // `--nocapture` 把测试自己的输出插进结果行，libtest 因此把 `ok` 挪到后面。
    // KERNEL-009 的浸泡用例正是这个形状——它打印两行（就绪耗时、心跳结论）才 `ok`；
    // 读成没跑过，会让一条真跑了 30 分钟的判据永远缺证据。只认「一行输出」的解析
    // 曾经在这个形状上静默失配：CI Main 报告写成 fail，而没人校验那份报告。
    const libtest = path.join(directory, "libtest.txt");
    writeFileSync(
      libtest,
      "running 2 tests\n" +
        "test continuous_browsing_for_thirty_minutes_does_not_crash ... soak: kernel ready in 25.145943319s\n" +
        "soak: 180 beats over 1800s, no crash\n" +
        "ok\n" +
        "\n" +
        "test a_failing_one ... FAILED\n" +
        "\n" +
        "test result: FAILED. 1 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out\n",
    );
    const map = path.join(directory, "map.json");
    writeFileSync(
      map,
      JSON.stringify({
        "KERNEL-009": ["continuous_browsing_for_thirty_minutes_does_not_crash"],
        "RT-003": ["a_failing_one"],
      }),
    );
    const skeleton = path.join(directory, "skeleton.json");
    writeFileSync(skeleton, JSON.stringify(buildSkeleton({ sourceSha: SOURCE_SHA })));
    const out = path.join(directory, "release-gate.json");

    execFileSync(
      process.execPath,
      [
        GENERATOR,
        "--map",
        map,
        "--skeleton",
        skeleton,
        "--results",
        libtest,
        "--source-sha",
        SOURCE_SHA,
        "--out",
        out,
      ],
      { stdio: ["ignore", "ignore", "ignore"] },
    );

    const document = JSON.parse(readFileSync(out, "utf8"));
    assert.equal(document.entries.find((entry) => entry.id === "KERNEL-009").status, "pass");
    assert.equal(document.entries.find((entry) => entry.id === "RT-003").status, "fail");
  } finally {
    rmSync(directory, { recursive: true, force: true });
  }
});

test("the report is schema-valid and binds evidence to the runner output bytes", () => {
  const directory = mkdtempSync(path.join(tmpdir(), "mien-evidence-"));
  try {
    const libtest = path.join(directory, "libtest.txt");
    writeFileSync(
      libtest,
      "test create_start_status_stop_start_through_the_command_layer ... ok\n" +
        "test fingerprint::spoofing::tests::closing_audio_moves_only_the_audio_probe ... ok\n",
    );
    const map = path.join(directory, "map.json");
    writeFileSync(
      map,
      JSON.stringify({
        "FP-006": ["fingerprint::spoofing::tests::closing_audio_moves_only_the_audio_probe"],
        "RT-001": ["create_start_status_stop_start_through_the_command_layer"],
        // 映射了但这次运行里没有的测试：必须 fail，且不能靠附加字段解释。
        "RT-003": ["bounded_restart_escalates_then_fails"],
        "PRD-ACC-001": ["desktop_acceptance_not_run"],
      }),
    );
    const skeleton = path.join(directory, "skeleton.json");
    writeFileSync(skeleton, JSON.stringify(buildSkeleton({ sourceSha: SOURCE_SHA })));
    const out = path.join(directory, "release-gate.json");

    execFileSync(
      process.execPath,
      [
        GENERATOR,
        "--map",
        map,
        "--skeleton",
        skeleton,
        "--results",
        libtest,
        "--source-sha",
        SOURCE_SHA,
        "--out",
        out,
      ],
      { stdio: ["ignore", "ignore", "ignore"] },
    );

    const document = JSON.parse(readFileSync(out, "utf8"));
    assert.equal(document.source_sha, SOURCE_SHA);

    const passed = document.entries.find((entry) => entry.id === "RT-001");
    assert.equal(passed.status, "pass");
    assert.deepEqual(passed.evidence, [{ path: libtest, sha256: sha256(libtest) }]);
    assert.equal(document.entries.find((entry) => entry.id === "FP-006").status, "pass");

    const failed = document.entries.find((entry) => entry.id === "RT-003");
    assert.equal(failed.status, "fail");
    assert.deepEqual(failed.evidence, []);
    assert.ok(!Object.hasOwn(failed, "note"), "the schema rejects fields outside the contract");

    // 缺失或失败的验收证据必须能如实写进报告，但不能通过发布门禁。
    const result = validateGate(document, { sourceSha: SOURCE_SHA });
    const shapeErrors = result.errors.filter((error) => error.startsWith("schema/"));
    assert.deepEqual(shapeErrors, [], "generated entries must satisfy the contract shape");
    assert.equal(result.ok, false);
    assert.ok(result.errors.includes("PRD-ACC-001: status=fail blocks release"));
    assert.ok(result.errors.includes("PRD-ACC-006: status=missing blocks release"));
  } finally {
    rmSync(directory, { recursive: true, force: true });
  }
});

function playwrightFixture(t, mapping, report) {
  const directory = mkdtempSync(path.join(tmpdir(), "mien-playwright-evidence-"));
  t.after(() => rmSync(directory, { recursive: true, force: true }));
  const map = path.join(directory, "map.json");
  const skeleton = path.join(directory, "skeleton.json");
  const results = path.join(directory, "ui-e2e.json");
  const out = path.join(directory, "release-gate.json");
  writeFileSync(map, JSON.stringify(mapping));
  writeFileSync(skeleton, JSON.stringify(buildSkeleton({ sourceSha: SOURCE_SHA })));
  if (report) writeFileSync(results, JSON.stringify(report));
  const processResult = spawnSync(
    process.execPath,
    [
      GENERATOR,
      "--map",
      map,
      "--skeleton",
      skeleton,
      "--playwright-results",
      results,
      "--out",
      out,
    ],
    { encoding: "utf8" },
  );
  return { processResult, results, out };
}

test("Playwright indexes passing spec titles inside nested suites", (t) => {
  const title = "1440×900 首屏结构完整且关键字段无需 hover";
  const pass = { expectedStatus: "passed", status: "expected", results: [{ status: "passed" }] };
  const badSpecs = [
    {
      title: "expected failure",
      ok: true,
      tests: [{ expectedStatus: "failed", status: "expected", results: [{ status: "failed" }] }],
    },
    {
      title: "skipped test",
      ok: true,
      tests: [{ expectedStatus: "skipped", status: "skipped", results: [] }],
    },
    {
      title: "failure in a second project",
      tests: [pass, { ...pass, status: "unexpected", results: [{ status: "failed" }] }],
    },
    {
      title: "retry-only pass",
      ok: true,
      tests: [{ ...pass, status: "flaky", results: [{ status: "failed" }, { status: "passed" }] }],
    },
    { title: "no project result", ok: true, tests: [] },
  ];
  const ids = ["UI-002", "UI-004", "UI-005", "UI-007", "UI-015"];
  const mapping = {
    "UI-001": [title],
    ...Object.fromEntries(badSpecs.map((spec, index) => [ids[index], [spec.title]])),
  };
  const { processResult, results, out } = playwrightFixture(t, mapping, {
    suites: [
      {
        title: "responsive.spec.ts",
        specs: badSpecs,
        suites: [{ title: "layout", specs: [{ title, ok: true, tests: [pass] }] }],
      },
    ],
  });
  assert.equal(processResult.status, 0, processResult.stderr);
  const { entries } = JSON.parse(readFileSync(out, "utf8"));
  const passed = entries.find((entry) => entry.id === "UI-001");
  assert.equal(passed.status, "pass");
  assert.deepEqual(passed.evidence, [{ path: results, sha256: sha256(results) }]);
  for (const id of ids) assert.equal(entries.find((entry) => entry.id === id).status, "fail", id);
});

test("an explicitly supplied missing Playwright file fails without emitting a report", (t) => {
  const { processResult, out } = playwrightFixture(t, {});
  assert.equal(processResult.status, 1);
  assert.match(processResult.stderr, /ENOENT:.*ui-e2e\.json/);
  assert.equal(existsSync(out), false);
});

test("an empty Playwright report provides no passing evidence", (t) => {
  const { processResult, out } = playwrightFixture(t, { "UI-001": ["layout"] }, { suites: [] });
  assert.equal(processResult.status, 0, processResult.stderr);
  const { entries } = JSON.parse(readFileSync(out, "utf8"));
  const entry = entries.find(({ id }) => id === "UI-001");
  assert.equal(entry.status, "fail");
  assert.deepEqual(entry.evidence, []);
});
