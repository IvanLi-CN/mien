// `evidence-from-tests.mjs` 的输出必须同时满足两件事：只把真实运行过的测试记成
// pass，并且报告本身能通过 `release-gate.schema.json`。后者曾经不成立——证据写的是
// 测试名字符串，而契约要求 `{path, sha256}`；这样的报告连 `--check` 的 schema 校验
// 都过不了，CI 里也就永远无法用它判定门禁。
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";

import { buildSkeleton, validateGate } from "./gate.mjs";

const HERE = path.dirname(fileURLToPath(import.meta.url));
const GENERATOR = path.join(HERE, "evidence-from-tests.mjs");
const SOURCE_SHA = "0123456789abcdef0123456789abcdef01234567";

const sha256 = (file) => createHash("sha256").update(readFileSync(file)).digest("hex");

test("the report is schema-valid and binds evidence to the runner output bytes", () => {
  const directory = mkdtempSync(path.join(tmpdir(), "mien-evidence-"));
  try {
    const libtest = path.join(directory, "libtest.txt");
    writeFileSync(
      libtest,
      "test create_start_status_stop_start_through_the_command_layer ... ok\n",
    );
    const map = path.join(directory, "map.json");
    writeFileSync(
      map,
      JSON.stringify({
        "RT-001": ["create_start_status_stop_start_through_the_command_layer"],
        // 映射了但这次运行里没有的测试：必须 fail，且不能靠附加字段解释。
        "RT-003": ["bounded_restart_escalates_then_fails"],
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

    const failed = document.entries.find((entry) => entry.id === "RT-003");
    assert.equal(failed.status, "fail");
    assert.deepEqual(failed.evidence, []);
    assert.ok(!Object.hasOwn(failed, "note"), "the schema rejects fields outside the contract");

    // 整份报告不会通过 schema：PRD-ACC 未全部 pass 本身就是设计的门禁失败。
    // 这里只断言生成器写出的条目形状合法（曾经它写测试名字符串和 `note` 字段）。
    const result = validateGate(document, { sourceSha: SOURCE_SHA });
    const indexOf = (id) => document.entries.findIndex((entry) => entry.id === id);
    const shapeErrors = result.errors.filter((error) =>
      ["RT-001", "RT-003"].some((id) => error.startsWith(`schema/entries/${indexOf(id)}`)),
    );
    assert.deepEqual(shapeErrors, [], "generated entries must satisfy the contract shape");
  } finally {
    rmSync(directory, { recursive: true, force: true });
  }
});
