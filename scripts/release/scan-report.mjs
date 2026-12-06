#!/usr/bin/env node
// 镜像 SBOM 结论：校验 SBOM 完整性并生成可供门禁引用的摘要。
//
// `deploy/docker/scan-image.sh` 只负责调用 syft；数据语义都在这里，因此 SBOM 包覆盖与
// 退出码都能用 `node --test` 在没有 Docker 的机器上覆盖。
//
// 不扫描基础镜像的漏洞：那是上游 Debian 的发布节奏，不是本项目的义务。
//
// 退出码：0 = SBOM 合规；1 = SBOM 不合规；2 = 用法错误。
import { createHash } from "node:crypto";
import { existsSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import path from "node:path";
import process from "node:process";
import { fileURLToPath } from "node:url";
import { aptPackages, parseDockerfile } from "./dockerfile.mjs";

const MODULE_DIR = path.dirname(fileURLToPath(import.meta.url));
const DEFAULT_ROOT = path.resolve(MODULE_DIR, "../..");
const DEFAULT_DOCKERFILE = "deploy/docker/Dockerfile.server";

const USAGE = `用法：
  scan-report.mjs --spdx <file> --cyclonedx <file>
                  [--summary <file>] [--root DIR] [--dockerfile PATH]
                  [--image REF] [--image-id ID] [--platform PLATFORM]
                  [--generated-at RFC3339]

--spdx/--cyclonedx 读取 SBOM；两份都必须非空、格式正确，且含基础镜像与 apt 安装的全部包。`;

function fail(message) {
  const error = new Error(message);
  error.usage = true;
  return error;
}

function sha256File(filename) {
  return createHash("sha256").update(readFileSync(filename)).digest("hex");
}

function readJson(filename, label) {
  if (!existsSync(filename)) throw new Error(`${label} missing: ${filename}`);
  const bytes = readFileSync(filename);
  if (bytes.length === 0) throw new Error(`${label} is empty: ${filename}`);
  try {
    return {
      document: JSON.parse(bytes.toString("utf8")),
      bytes: bytes.length,
      sha256: sha256File(filename),
    };
  } catch (error) {
    throw new Error(`${label} is not valid JSON (${filename}): ${error.message}`);
  }
}

/**
 * 校验一份 SBOM：非空、格式标识存在、包数量 > 0，且覆盖 dpkg（基础镜像的包数据库）
 * 与 Dockerfile 里 apt 安装的每个包。
 */
export function validateSbom(document, { format, filename, requiredPackages = [] }) {
  const errors = [];
  const names = new Set();
  let count = 0;
  if (format === "spdx-json") {
    if (typeof document.spdxVersion !== "string" || document.spdxVersion === "")
      errors.push(`${filename}: spdxVersion is missing`);
    const packages = Array.isArray(document.packages) ? document.packages : [];
    count = packages.length;
    for (const pkg of packages) if (typeof pkg?.name === "string") names.add(pkg.name);
  } else {
    if (document.bomFormat !== "CycloneDX") errors.push(`${filename}: bomFormat is not CycloneDX`);
    if (typeof document.specVersion !== "string" || document.specVersion === "")
      errors.push(`${filename}: specVersion is missing`);
    const components = Array.isArray(document.components) ? document.components : [];
    count = components.length;
    for (const component of components)
      if (typeof component?.name === "string") names.add(component.name);
  }
  if (count === 0) errors.push(`${filename}: contains no packages`);
  if (count > 0 && !names.has("dpkg"))
    errors.push(
      `${filename}: no dpkg package; the image OS layer (base image and apt packages) is missing`,
    );
  const missing = requiredPackages.filter((name) => !names.has(name));
  if (missing.length > 0)
    errors.push(
      `${filename}: ${missing.length} apt package(s) from ${DEFAULT_DOCKERFILE} are absent: ${missing.join(", ")}`,
    );
  return { errors, count, present: requiredPackages.length - missing.length, missing };
}

export function renderText(report) {
  const lines = [];
  lines.push(`image: ${report.image.ref}${report.image.id ? ` (id ${report.image.id})` : ""}`);
  lines.push(`tools: syft ${report.tools.syft ?? "unknown"}`);
  for (const sbom of report.sbom)
    lines.push(
      `sbom: ${sbom.path} format=${sbom.format} packages=${sbom.packages} apt_covered=${sbom.apt_packages_present}/${sbom.apt_packages_required} sha256=${sbom.sha256}`,
    );
  return `${lines.join("\n")}\n`;
}

/** 组装机器可读摘要；`release_gate_evidence` 的 path/sha256 形状与 GATE-001 证据一致。 */
export function buildSummary({
  image,
  platform,
  generatedAt,
  toolVersions,
  sbom,
  dockerfile = DEFAULT_DOCKERFILE,
  aptPackagesRequired = [],
}) {
  const report = {
    schema_version: 1,
    gate_ids: ["SEC-004", "PKG-006"],
    generated_at: generatedAt,
    dockerfile,
    image: { ref: image.ref, id: image.id ?? null, platform: platform ?? null },
    tools: toolVersions,
    sbom: sbom.map((entry) => ({
      format: entry.format,
      path: entry.path,
      sha256: entry.sha256,
      packages: entry.packages,
      apt_packages_required: aptPackagesRequired.length,
      apt_packages_present: entry.apt_packages_present,
    })),
    release_gate_evidence: sbom.map((entry) => ({ path: entry.path, sha256: entry.sha256 })),
    ok: true,
  };
  return report;
}

export function parseArgs(argv) {
  const options = {
    spdx: null,
    cyclonedx: null,
    summary: null,
    root: DEFAULT_ROOT,
    dockerfile: DEFAULT_DOCKERFILE,
    image: "unknown",
    imageId: null,
    platform: null,
    generatedAt: new Date().toISOString(),
    help: false,
  };
  for (let index = 0; index < argv.length; index += 1) {
    const arg = argv[index];
    const next = () => {
      const value = argv[index + 1];
      if (value === undefined) throw fail(`${arg} requires a value`);
      index += 1;
      return value;
    };
    if (arg === "--help" || arg === "-h") options.help = true;
    else if (arg === "--spdx") options.spdx = next();
    else if (arg === "--cyclonedx") options.cyclonedx = next();
    else if (arg === "--summary") options.summary = next();
    else if (arg === "--root") options.root = path.resolve(next());
    else if (arg === "--dockerfile") options.dockerfile = next();
    else if (arg === "--image") options.image = next();
    else if (arg === "--image-id") options.imageId = next();
    else if (arg === "--platform") options.platform = next();
    else if (arg === "--generated-at") options.generatedAt = next();
    else throw fail(`unknown argument ${arg}`);
  }
  if (options.help) return options;
  for (const field of ["spdx", "cyclonedx"])
    if (!options[field]) throw fail(`--${field} is required`);
  return options;
}

function aptCoverage(options) {
  const dockerfile = path.resolve(options.root, options.dockerfile);
  if (!existsSync(dockerfile)) throw new Error(`${options.dockerfile}: Dockerfile not found`);
  return aptPackages(parseDockerfile(readFileSync(dockerfile, "utf8")));
}

/** 证据路径相对仓库打印；仓库外的文件给出绝对路径，避免一串 `../`。 */
function displayPath(root, record) {
  const absolute = path.resolve(root, record);
  const relative = path.relative(root, absolute);
  return relative.startsWith("..") ? absolute : relative;
}

/** 供测试直接传入文档；`main` 负责读文件与计算摘要。 */
export function analyse({ spdx, cyclonedx, requiredPackages, root, filenames }) {
  const errors = [];
  const sbom = [];
  for (const [format, document, record] of [
    ["spdx-json", spdx, filenames.spdx],
    ["cyclonedx-json", cyclonedx, filenames.cyclonedx],
  ]) {
    const validation = validateSbom(document, {
      format,
      filename: displayPath(root, record),
      requiredPackages,
    });
    errors.push(...validation.errors);
    sbom.push({
      format,
      path: displayPath(root, record),
      sha256: null,
      packages: validation.count,
      apt_packages_present: validation.present,
    });
  }
  return { errors, sbom };
}

export function main(argv = process.argv.slice(2)) {
  let options;
  try {
    options = parseArgs(argv);
  } catch (error) {
    console.error(`scan-report: ${error.message}\n\n${USAGE}`);
    return 2;
  }
  if (options.help) {
    console.log(USAGE);
    return 0;
  }

  try {
    const requiredPackages = aptCoverage(options);
    const spdx = readJson(options.spdx, "SPDX SBOM");
    const cyclonedx = readJson(options.cyclonedx, "CycloneDX SBOM");

    const { errors, sbom } = analyse({
      spdx: spdx.document,
      cyclonedx: cyclonedx.document,
      requiredPackages,
      root: options.root,
      filenames: { spdx: options.spdx, cyclonedx: options.cyclonedx },
    });
    for (const entry of sbom) {
      const record = entry.format === "spdx-json" ? spdx : cyclonedx;
      entry.sha256 = record.sha256;
    }
    const report = buildSummary({
      image: { ref: options.image, id: options.imageId },
      platform: options.platform,
      generatedAt: options.generatedAt,
      toolVersions: {
        syft: process.env.MIEN_SYFT_VERSION ?? null,
      },
      sbom,
      dockerfile: options.dockerfile,
      aptPackagesRequired: requiredPackages,
    });
    if (options.summary) {
      mkdirSync(path.dirname(path.resolve(options.summary)), { recursive: true });
      writeFileSync(path.resolve(options.summary), `${JSON.stringify(report, null, 2)}\n`);
    }
    process.stdout.write(renderText(report));
    if (errors.length > 0) {
      console.error("scan-report: FAIL (evidence is not usable)");
      for (const error of errors) console.error(`  - ${error}`);
      return 1;
    }
    console.log("scan-report: PASS (SBOM covers the OS layer)");
    return 0;
  } catch (error) {
    console.error(`scan-report: ${error.message}`);
    return 1;
  }
}

if (
  process.argv[1] &&
  path.resolve(process.argv[1]) === path.resolve(fileURLToPath(import.meta.url))
)
  process.exitCode = main();
