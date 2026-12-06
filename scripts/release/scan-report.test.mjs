// SBOM 结论测试：`node --test scripts/release/scan-report.test.mjs`。
//
// 只覆盖一条规则：SBOM 必须真的覆盖 OS 层 —— 非空、格式正确，且 `dpkg` 与
// `Dockerfile.server` 里每个 apt 包都在里面。基础镜像的 CVE 不在这里判断：
// 那是上游 Debian 的发布节奏，`PKG-007` 已从门禁集合移除。
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import { aptPackages, parseDockerfile } from "./dockerfile.mjs";
import { validateSbom } from "./scan-report.mjs";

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
