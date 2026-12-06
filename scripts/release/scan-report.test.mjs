// SBOM 结论测试：`node --test scripts/release/scan-report.test.mjs`。
//
// 只覆盖一条规则：SBOM 必须真的覆盖 OS 层 —— 非空、格式正确，且 `dpkg` 与
// `Dockerfile.server` 里每个 apt 包都在里面。基础镜像的 CVE 不在这里判断：
// 那是上游 Debian 的发布节奏，`PKG-007` 已从门禁集合移除。
import assert from "node:assert/strict";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import { aptPackages, parseDockerfile } from "./dockerfile.mjs";
import { main, validateSbom } from "./scan-report.mjs";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../..");

const spdx = (names) => ({
  spdxVersion: "SPDX-2.3",
  packages: names.map((name) => ({ name, SPDXID: `SPDXRef-${name}` })),
});
const cyclonedx = (names) => ({
  bomFormat: "CycloneDX",
  specVersion: "1.7",
  components: names.map((name) => ({ name, type: "library" })),
});

/** `Dockerfile.server` 的 apt 清单；被测的「必须覆盖」集合就是它。 */
function shippedPackages() {
  const text = readFileSync(`${root}/deploy/docker/Dockerfile.server`, "utf8");
  return aptPackages(parseDockerfile(text));
}

test("a complete SBOM passes and reports its package count", () => {
  const names = ["dpkg", ...shippedPackages()];
  const result = validateSbom(spdx(names), {
    format: "spdx-json",
    filename: "sbom.spdx.json",
    requiredPackages: shippedPackages(),
  });
  assert.deepEqual(result.errors, []);
  assert.equal(result.count, names.length);
  assert.equal(result.present, shippedPackages().length);
});

test("an SBOM without dpkg cannot prove the OS layer was scanned", () => {
  const result = validateSbom(spdx(shippedPackages()), {
    format: "spdx-json",
    filename: "sbom.spdx.json",
    requiredPackages: shippedPackages(),
  });
  assert.ok(
    result.errors.some((error) => error.includes("dpkg")),
    `dpkg absence must be reported, got ${JSON.stringify(result.errors)}`,
  );
});

test("an SBOM missing an apt package fails with the package name", () => {
  const required = shippedPackages();
  const missing = required[0];
  const present = ["dpkg", ...required.filter((name) => name !== missing)];
  const result = validateSbom(cyclonedx(present), {
    format: "cyclonedx-json",
    filename: "sbom.cdx.json",
    requiredPackages: required,
  });
  assert.ok(
    result.errors.some((error) => error.includes(missing)),
    `the missing package must be named, got ${JSON.stringify(result.errors)}`,
  );
});

test("an empty SBOM is rejected", () => {
  const result = validateSbom(spdx([]), {
    format: "spdx-json",
    filename: "sbom.spdx.json",
    requiredPackages: [],
  });
  assert.ok(result.errors.length > 0);
});

test("a CycloneDX document without bomFormat is rejected", () => {
  const result = validateSbom(
    { components: [] },
    {
      format: "cyclonedx-json",
      filename: "sbom.cdx.json",
      requiredPackages: [],
    },
  );
  assert.ok(
    result.errors.some((error) => error.includes("bomFormat")),
    `bomFormat must be required, got ${JSON.stringify(result.errors)}`,
  );
});

test("the CLI end to end: real Dockerfile, real SBOM, exit 0", () => {
  // 这条走 `main()`，不是 `validateSbom()`：`main` 里的导入缺失、路径错误、
  // 参数解析回归，只有跑一遍 CLI 才看得见。上一版就是因为只测了纯函数，
  // 删 `yaml` 时带走了 `existsSync`，本地全绿、CI 才炸。
  const dir = mkdtempSync(path.join(tmpdir(), "mien-scan-"));
  try {
    const required = shippedPackages();
    const names = ["dpkg", ...required];
    const spdxPath = path.join(dir, "image.spdx.json");
    const cdxPath = path.join(dir, "image.cdx.json");
    const summaryPath = path.join(dir, "image.summary.json");
    writeFileSync(spdxPath, JSON.stringify(spdx(names)));
    writeFileSync(cdxPath, JSON.stringify(cyclonedx(names)));

    const status = main([
      "--spdx",
      spdxPath,
      "--cyclonedx",
      cdxPath,
      "--summary",
      summaryPath,
      "--root",
      root,
      "--image",
      "mien-server:test",
    ]);
    assert.equal(status, 0, "a complete SBOM must exit 0");

    const summary = JSON.parse(readFileSync(summaryPath, "utf8"));
    assert.deepEqual(summary.gate_ids, ["SEC-004", "PKG-006"]);
    assert.equal(summary.sbom.length, 2);
    assert.equal(summary.release_gate_evidence.length, 2);
    assert.ok(summary.ok);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

test("the CLI end to end: a missing SBOM file exits 1 instead of throwing", () => {
  const dir = mkdtempSync(path.join(tmpdir(), "mien-scan-"));
  try {
    const status = main([
      "--spdx",
      path.join(dir, "absent.spdx.json"),
      "--cyclonedx",
      path.join(dir, "absent.cdx.json"),
      "--root",
      root,
    ]);
    assert.equal(status, 1, "a missing input is a reported failure, not a crash");
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});
