// PKG-008: 发布说明必须逐类列出已知限制。
//
// 这些用例锁定两件事：六类齐全才算通过，以及漏项/空节必须被拒绝。第三条
// 用来防止检查器退化成"总是通过"。

import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";

import {
  auditCoverage,
  composeReleaseNotes,
  forbiddenClaims,
  normalizeTitle,
  REQUIRED_CATEGORIES,
  referencesSource,
  splitSections,
} from "./release-notes.mjs";

const HERE = dirname(fileURLToPath(import.meta.url));
const ROOT = join(HERE, "..", "..");

/** 构造一份覆盖全部六类的文档，每类正文超过下限。 */
function completeDoc() {
  return REQUIRED_CATEGORIES.map(
    (category, index) =>
      `## ${index + 1}. ${category.title}\n\n这一类的说明文字足够长，不会被当成空节忽略掉。\n`,
  ).join("\n");
}

test("所需类别与 TEST-PLAN.md:295 的六类一致", () => {
  assert.deepEqual(
    REQUIRED_CATEGORIES.map((category) => category.title),
    ["内核缺陷", "伪有头", "TUIC", "节点 bootstrap 泄漏", "跨系统限制", "共享引擎故障域"],
  );
});

test("六类齐全的文档通过", () => {
  const result = auditCoverage(completeDoc());
  assert.equal(result.ok, true);
  assert.deepEqual(result.missing, []);
  assert.deepEqual(result.empty, []);
});

test("漏掉一类会被指名", () => {
  const markdown = completeDoc()
    .split("\n## ")
    .filter((section) => !section.includes("TUIC"))
    .join("\n## ");
  const result = auditCoverage(markdown);
  assert.equal(result.ok, false);
  assert.deepEqual(result.missing, ["tuic"]);
});

test("只有标题的空节不算覆盖", () => {
  const markdown = completeDoc().replace(
    /## 3\. TUIC\n\n这一类的说明文字足够长，不会被当成空节忽略掉。\n/,
    "## 3. TUIC\n\n",
  );
  const result = auditCoverage(markdown);
  assert.equal(result.ok, false);
  assert.deepEqual(result.empty, ["tuic"]);
});

test("表格分隔线与空白不能充数", () => {
  const markdown = completeDoc().replace(
    /## 3\. TUIC\n\n这一类的说明文字足够长，不会被当成空节忽略掉。\n/,
    "## 3. TUIC\n\n| --- | :---: |\n|  |   |\n",
  );
  assert.deepEqual(auditCoverage(markdown).empty, ["tuic"]);
});

test("三级标题在二级章节内单独成立", () => {
  const markdown = REQUIRED_CATEGORIES.map((category, index) =>
    index === 0
      ? `## 容器\n\n### ${category.title}\n\n这一类的说明文字足够长，不会被当成空节忽略掉。\n`
      : `### ${category.title}\n\n这一类的说明文字足够长，不会被当成空节忽略掉。\n`,
  ).join("\n");
  const result = auditCoverage(markdown);
  assert.equal(result.ok, true);
});

test("标题编号前缀不影响匹配", () => {
  assert.equal(normalizeTitle("4. 节点 bootstrap 泄漏"), "节点 bootstrap 泄漏");
  assert.equal(normalizeTitle("bootstrap 泄漏"), "bootstrap 泄漏");
  assert.equal(normalizeTitle("7) 跨系统限制"), "跨系统限制");
});

// PRD-FR-059
test("发布说明必须引用事实源以避免两处漂移", () => {
  const notes = readFileSync(join(ROOT, "docs", "RELEASE.md"), "utf8");
  assert.equal(referencesSource(notes), true);
});

test("仓库里的两份文档都真的通过检查", () => {
  for (const relative of ["docs/KNOWN-LIMITATIONS.md", "docs/RELEASE.md"]) {
    const markdown = readFileSync(join(ROOT, relative), "utf8");
    const result = auditCoverage(markdown);
    assert.equal(
      result.ok,
      true,
      `${relative} 缺少 ${result.missing.join(",")} 或写空 ${result.empty.join(",")}`,
    );
  }
});

test("切分保留章节顺序与标题深度", () => {
  const sections = splitSections("## 7. 限制\n\n### 内核缺陷\n正文\n\n## 8. 缺口\n");
  assert.deepEqual(
    sections.map((section) => [section.title, section.depth]),
    [
      ["7. 限制", 2],
      ["内核缺陷", 3],
      ["8. 缺口", 2],
    ],
  );
});

test("禁用表述被识别（PRD-FR-037 / 059）", () => {
  for (const claim of [
    "本产品 100% 防关联",
    "100% undetectable",
    "完全不可检测",
    "彻底隐身",
    "无法被检测",
  ]) {
    assert.ok(forbiddenClaims(claim).length > 0, `should reject: ${claim}`);
  }
  assert.deepEqual(forbiddenClaims("有已知内核缺陷，伪有头不是有头等价"), []);
});

test("仓库里的发布文档不含禁用表述", () => {
  for (const relative of ["docs/KNOWN-LIMITATIONS.md", "docs/RELEASE.md"]) {
    const markdown = readFileSync(join(ROOT, relative), "utf8");
    assert.deepEqual(forbiddenClaims(markdown), [], `${relative} contains a forbidden claim`);
  }
});

// PKG-008 / PKG-002: 公开的正文必须是真正的发布说明，而不只是内部 reservation 备注。
// 这些用例锁定合成的边界：六类限制必须真的进入正文，两个机器块必须原样保留，
// 内部草稿性说明不得漏到用户面前。
const DRAFT_BODY = [
  "Reservation for Mien 0.1.0 (patch) from deadbeef.",
  "",
  "<!-- mien-release-identity",
  '{"policy_id":"mien-semver-v1","canonical_version":"0.1.0"}',
  "-->",
  "",
  "<!-- mien-manual-dmg-test",
  '{"dmg_sha256":"e05e76620bb7d1978579777b71eaa7cbe7beb14bf529aa2a6c505e0da1fa03e0","tester":"maintainer","tested_at":"2026-12-16","first_launch":"pass","upgrade":"not_applicable"}',
  "-->",
  "",
].join("\n");

function composed() {
  return composeReleaseNotes({
    version: "0.1.0",
    repo: "IvanLi-CN/mien",
    limitationsMarkdown: readFileSync(join(ROOT, "docs", "KNOWN-LIMITATIONS.md"), "utf8"),
    draftBody: DRAFT_BODY,
  });
}

test("合成的发布说明覆盖六类并保留两个机器块", () => {
  const { body, errors } = composed();
  assert.deepEqual(errors, []);
  assert.equal(auditCoverage(body).ok, true);
  assert.ok(body.includes("mien-release-identity"), "identity 块必须留在正文里");
  assert.ok(body.includes("mien-manual-dmg-test"), "手动测试记录必须留在正文里");
  assert.equal(referencesSource(body), true);
  assert.deepEqual(forbiddenClaims(body), []);
});

test("安装说明写明校验与 Gatekeeper 手动放行（PKG-002）", () => {
  const { body } = composed();
  assert.match(body, /SHA256SUMS/);
  assert.match(body, /shasum -a 256/);
  assert.match(body, /xattr -dr com\.apple\.quarantine/);
  assert.match(body, /不要关闭系统级 Gatekeeper/);
  assert.match(body, /签名是 AdHoc/);
});

test("内部草稿性说明与维护要求不外泄", () => {
  const { body } = composed();
  assert.ok(!body.includes("TEST-PLAN.md"), "发布说明不该引用内部测试计划编号");
  assert.ok(!body.includes("维护要求"), "维护说明不是给用户看的");
  // The draft's own prose is staging text: a reader who opens the release page
  // should not meet "Reservation for Mien ..." where the notes belong.
  assert.ok(!body.includes("Reservation for"), "reservation 备注不是发布说明");
  assert.ok(!body.includes("This draft holds"), "草稿说明不是发布说明");
  assert.ok(body.includes('"policy_id":"mien-semver-v1"'), "identity 块必须逐字保留");
  assert.match(body, /KNOWN-LIMITATIONS\.md/);
});

test("限制源被删掉一类时合成失败", () => {
  const source = readFileSync(join(ROOT, "docs", "KNOWN-LIMITATIONS.md"), "utf8").replace(
    /## 3\. TUIC[\s\S]*?(?=## 4\.)/,
    "",
  );
  const { body, errors } = composeReleaseNotes({
    version: "0.1.0",
    repo: "IvanLi-CN/mien",
    limitationsMarkdown: source,
    draftBody: DRAFT_BODY,
  });
  assert.equal(body, null);
  assert.ok(
    errors.some((error) => error.startsWith("notes-coverage:") && error.includes("tuic")),
    errors.join("; "),
  );
});

test("draft 正文缺机器块时拒绝合成", () => {
  const { body, errors } = composeReleaseNotes({
    version: "0.1.0",
    repo: "IvanLi-CN/mien",
    limitationsMarkdown: readFileSync(join(ROOT, "docs", "KNOWN-LIMITATIONS.md"), "utf8"),
    draftBody: "Reservation for Mien 0.1.0.",
  });
  assert.equal(body, null);
  assert.ok(errors.some((error) => error.includes("identity")));
  assert.ok(errors.some((error) => error.includes("manual-test")));
});
