#!/usr/bin/env node
// PKG-008: 发布说明必须逐类列出已知限制。
//
// 这个检查器读取 `docs/KNOWN-LIMITATIONS.md`（唯一事实源）与发布说明，
// 要求发布说明覆盖全部六类，且每类至少有一条实质内容。它不检查措辞，
// 只检查"某一类是否被漏掉或写空"，因为漏项才是 PKG-008 要防的事故。
import { readFileSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

import {
  IDENTITY_BLOCK_END,
  IDENTITY_BLOCK_START,
  MANUAL_TEST_BLOCK_START,
} from "./release-policy.mjs";

const HERE = dirname(fileURLToPath(import.meta.url));
const ROOT = join(HERE, "..", "..");

/** TEST-PLAN.md:295 列出的六类；顺序固定，便于报告比对。 */
export const REQUIRED_CATEGORIES = [
  { key: "kernel-defects", title: "内核缺陷", heading: /内核缺陷/ },
  { key: "pseudo-headful", title: "伪有头", heading: /伪有头/ },
  { key: "tuic", title: "TUIC", heading: /TUIC/ },
  { key: "bootstrap-leak", title: "节点 bootstrap 泄漏", heading: /bootstrap/ },
  { key: "cross-system", title: "跨系统限制", heading: /跨系统/ },
  { key: "shared-engine", title: "共享引擎故障域", heading: /共享引擎/ },
];

/**
 * 至少要有这么多非空白字符，避免"占位一句话"通过门禁。20 个中文字符约
 * 等于一句完整陈述；真实条目的正文远超这个下限，它只拦空节与纯占位符。
 */
const MIN_BODY_CHARS = 20;

/**
 * 把 Markdown 切成 `##`/`###` 章节。发布说明把六类放在二级章节下的三级
 * 标题里，事实源则直接用二级标题，两种深度都要认。
 */
export function splitSections(markdown) {
  const sections = [];
  let current = null;
  for (const line of markdown.split("\n")) {
    const heading = /^(#{2,3})\s+(.*)$/.exec(line);
    if (heading) {
      // 三级标题只在它所属的二级章节内开新节；同级或更高级标题才关闭
      // 上一节。否则 `##` 正文里夹一个 `###` 会把双方都切空。
      const depth = heading[1].length;
      if (current && depth > current.depth) {
        current = { title: heading[2].trim(), depth, body: [], parent: current };
        sections.push(current);
        continue;
      }
      current = { title: heading[2].trim(), depth, body: [], parent: null };
      sections.push(current);
      continue;
    }
    if (current) current.body.push(line);
  }
  return sections.map((section) => ({
    title: section.title,
    depth: section.depth,
    body: section.body.join("\n").trim(),
  }));
}

/** 去掉标题里的编号前缀，得到可比较的类别名。 */
export function normalizeTitle(title) {
  return title.replace(/^\d+(\.\d+)*[.、)]?\s*/, "").trim();
}

/**
 * 检查一份文档是否覆盖全部六类。
 * 返回 `{ missing, empty, ok }`；`missing` 是整类缺失，`empty` 是写了标题但没有实质正文。
 */
export function auditCoverage(markdown) {
  const sections = splitSections(markdown);
  const missing = [];
  const empty = [];
  for (const category of REQUIRED_CATEGORIES) {
    const match = sections.find((section) => category.heading.test(normalizeTitle(section.title)));
    if (!match) {
      missing.push(category.key);
      continue;
    }
    // 统计时忽略纯标题行与表格分隔线，避免用空表格骗过检查。
    // 去掉表格分隔线与纯空白后按非空白字符计数，避免用空格或空表骗过检查。
    const substantive = match.body
      .split("\n")
      .map((line) => line.trim())
      .filter((line) => line !== "" && !/^\|?[\s|:-]+\|?$/.test(line))
      .join("")
      .replace(/\s+/g, "");
    if (substantive.length < MIN_BODY_CHARS) empty.push(category.key);
  }
  return { missing, empty, ok: missing.length === 0 && empty.length === 0 };
}

/**
 * 禁用表述（PRD-FR-037 / PRD-FR-059）：不得把产品宣传成不可检测或 100% 防关联。
 *
 * 内核有已知缺陷、伪有头不是有头等价、共享引擎是故障域——这些都已写在
 * `docs/KNOWN-LIMITATIONS.md` 里。对外文案出现下列词句时，说明它绕过了那些
 * 限制，读者会得到与实际能力不符的预期。
 */
const FORBIDDEN_CLAIMS = [
  /100\s*%\s*防关联/,
  /100\s*%\s*undetectable/i,
  /完全不可检测/,
  /彻底隐身/,
  /无法被检测/,
];

/** 返回命中禁用表述的行；空数组表示干净。 */
export function forbiddenClaims(markdown) {
  const hits = [];
  for (const line of markdown.split("\n")) {
    for (const pattern of FORBIDDEN_CLAIMS) {
      if (pattern.test(line)) hits.push(line.trim());
    }
  }
  return hits;
}

/** 发布说明是否真的引用了事实源；避免发布说明与本文各写一份互相漂移。 */
export function referencesSource(markdown) {
  return /KNOWN-LIMITATIONS\.md/.test(markdown);
}

/**
 * 事实源里对外可读的那部分：从第一个二级标题起，去掉维护说明。
 *
 * 文件开头的草稿性说明引用了内部编号（`TEST-PLAN.md:295`），维护要求
 * 一节写的是改这份文件的步骤；两者都不该出现在用户读到的发布说明里。
 */
export function limitationSections(markdown) {
  const kept = [];
  let keeping = false;
  for (const line of markdown.split("\n")) {
    const heading = /^##\s+(.*)$/.exec(line);
    if (heading) {
      keeping = !/维护/.test(normalizeTitle(heading[1]));
      if (!keeping) continue;
    }
    if (keeping) kept.push(line);
  }
  return kept.join("\n").trim();
}

/**
 * Only the machine-readable blocks reach the published body. The rest of the draft
 * is the maintainer's staging note ("Reservation for ...", "This draft holds ...");
 * a release page is not that note, and a reader would meet internal machinery where
 * the notes belong. The blocks stay verbatim: policy parses them back.
 */
function machineBlocks(draft) {
  const blocks = [];
  for (const marker of [IDENTITY_BLOCK_START, MANUAL_TEST_BLOCK_START]) {
    const start = draft.indexOf(marker);
    if (start === -1) continue;
    const end = draft.indexOf(IDENTITY_BLOCK_END, start + marker.length);
    if (end === -1) continue;
    blocks.push(draft.slice(start, end + IDENTITY_BLOCK_END.length));
  }
  return blocks.join("\n\n");
}

/**
 * 公开前把 draft 正文拼成真正的发布说明（RELEASE.md §3、§7）。
 *
 * 顺序固定：安装与校验 → 信任边界 → 已知限制 → 两个机器块。身份块是下一次
 * resolve 找回 reservation 的依据，手动测试记录是这次公开的证据，两者都原样
 * 保留；draft 里其余内容只是给维护者看的草稿说明，不进入公开正文。
 */
export function composeReleaseNotes({ version, repo, limitationsMarkdown, draftBody } = {}) {
  const errors = [];
  if (typeof version !== "string" || version.trim() === "") {
    errors.push("notes-version-missing: no canonical version was supplied");
  }
  if (typeof repo !== "string" || repo.trim() === "") {
    errors.push("notes-repo-missing: no owner/name was supplied for the attestation command");
  }
  const limitations = limitationSections(String(limitationsMarkdown ?? ""));
  if (limitations === "") {
    errors.push("notes-limitations-empty: docs/KNOWN-LIMITATIONS.md has no sections to publish");
  }
  const draft = String(draftBody ?? "");
  for (const [label, marker] of [
    ["identity", IDENTITY_BLOCK_START],
    ["manual-test", MANUAL_TEST_BLOCK_START],
  ]) {
    if (!draft.includes(marker)) {
      errors.push(
        `notes-body-block-missing: the draft body has no ${label} block; publishing this body would drop it`,
      );
    }
  }
  if (errors.length > 0) return { body: null, errors };

  const dmg = `Mien_${version}_aarch64.dmg`;
  const body = [
    `# Mien ${version}`,
    "",
    "## 安装与校验",
    "",
    `1. 下载 \`${dmg}\` 与 \`SHA256SUMS\`。`,
    `2. 校验字节：\`shasum -a 256 ${dmg}\` 必须与 \`SHA256SUMS\` 里该行一致；也可以核对 artifact attestation：\`gh attestation verify ${dmg} --repo ${repo}\`。`,
    "3. 首次启动会被 Gatekeeper 阻止。在“系统设置 → 隐私与安全性”里选择“仍要打开”，或执行 `xattr -dr com.apple.quarantine /Applications/Mien.app` 后重开。",
    "4. 不要关闭系统级 Gatekeeper，也不要在未校验资产的情况下放行。",
    "",
    "## 签名与信任边界",
    "",
    "- 应用没有 Apple Developer ID 签名，也没有公证；签名是 AdHoc（`Signature=adhoc`），`spctl` 会拒绝。",
    "- AdHoc 签名不能证明发布者身份。分发信任边界是这个 GitHub Release 账户与制品证明，不是签名本身。",
    "",
    "## 已知限制",
    "",
    "以下限制会影响实际可用性与兼容性；完整说明与事实源见 `docs/KNOWN-LIMITATIONS.md`。",
    "",
    limitations,
    "",
    "---",
    "",
    "<!-- 以下是这次发布的机器可读记录：身份块供后续 release 找回 reservation，手动测试记录绑定被公开的 DMG 摘要。 -->",
    "",
    machineBlocks(draft),
    "",
  ].join("\n");

  const coverage = auditCoverage(body);
  if (!coverage.ok) {
    errors.push(
      `notes-coverage: the composed body is missing ${coverage.missing.join(",") || "nothing"} and has empty ${coverage.empty.join(",") || "nothing"}`,
    );
  }
  const claims = forbiddenClaims(body);
  if (claims.length > 0) {
    errors.push(`notes-forbidden-claim: ${claims.join(" | ")}`);
  }
  if (!referencesSource(body)) {
    errors.push("notes-source-missing: the composed body does not name docs/KNOWN-LIMITATIONS.md");
  }
  if (errors.length > 0) return { body: null, errors };
  return { body, errors };
}

/** `compose` 的命令行入口；写出后立刻按同一套规则复核写出的文件。 */
function runCompose(argv) {
  const flag = (name, fallback) => {
    const index = argv.indexOf(name);
    return index >= 0 && argv[index + 1] ? argv[index + 1] : fallback;
  };
  const out = flag("--out", null);
  const draftPath = flag("--draft", null);
  if (!out || !draftPath) {
    console.error(
      "usage: release-notes.mjs compose --version V --repo OWNER/NAME --draft PATH --out PATH",
    );
    return 2;
  }
  const { body, errors } = composeReleaseNotes({
    version: flag("--version", null),
    repo: flag("--repo", null),
    limitationsMarkdown: readFileSync(
      flag("--limitations", join(ROOT, "docs", "KNOWN-LIMITATIONS.md")),
      "utf8",
    ),
    draftBody: readFileSync(draftPath, "utf8"),
  });
  if (errors.length > 0) {
    for (const error of errors) console.error(error);
    return 1;
  }
  writeFileSync(out, body);
  const written = readFileSync(out, "utf8");
  const coverage = auditCoverage(written);
  if (!coverage.ok) {
    console.error(
      `notes-write-mismatch: the written body lost ${coverage.missing.join(",") || "no category"} and left empty ${coverage.empty.join(",") || "none"}`,
    );
    return 1;
  }
  console.log(`release-notes: composed ${REQUIRED_CATEGORIES.length} categories into ${out}`);
  return 0;
}

function main(argv) {
  const mode = argv[0] ?? "check";
  if (mode === "--help" || mode === "-h") {
    console.log(
      "usage: release-notes.mjs [check|coverage|compose] [--notes PATH]\n" +
        "  check     verify the release notes cover all six PKG-008 categories\n" +
        "  coverage  audit docs/KNOWN-LIMITATIONS.md itself\n" +
        "  compose   build the published body from the limitations source\n" +
        "  --notes   release notes path (default docs/RELEASE.md)",
    );
    return 0;
  }
  if (mode === "compose") return runCompose(argv.slice(1));

  const notesIndex = argv.indexOf("--notes");
  const notesPath =
    notesIndex >= 0 && argv[notesIndex + 1]
      ? argv[notesIndex + 1]
      : join(ROOT, "docs", "RELEASE.md");

  const target = mode === "coverage" ? join(ROOT, "docs", "KNOWN-LIMITATIONS.md") : notesPath;
  const markdown = readFileSync(target, "utf8");
  const claims = forbiddenClaims(markdown);
  if (claims.length > 0) {
    for (const hit of claims) {
      console.error(`release-notes: forbidden claim: ${hit}`);
    }
    return 1;
  }

  const result = auditCoverage(markdown);

  if (result.ok) {
    console.log(`release-notes: PASS (${REQUIRED_CATEGORIES.length} categories) in ${target}`);
    return 0;
  }
  for (const key of result.missing) console.error(`release-notes: category missing: ${key}`);
  for (const key of result.empty) console.error(`release-notes: category has no substance: ${key}`);
  return 1;
}

if (process.argv[1] && fileURLToPath(import.meta.url) === process.argv[1]) {
  process.exit(main(process.argv.slice(2)));
}
