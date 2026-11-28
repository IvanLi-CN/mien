// PRD-FR-055：界面必须支持简体中文与英文，且切换后立即生效。
//
// 这里检查的是"两种语言的键完全一致"——只写中文不写英文时，切换语言会看到
// 中文残留或键名原样显示，那正是这类 bug 最常见的形态。

import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";

process.env.TS_NODE_COMPAT = "1";

const HERE = dirname(fileURLToPath(import.meta.url));
const ROOT = join(HERE, "..", "..");

/** 从 i18n.ts 源码里取出资源对象；它是纯字面量，可以直接求值。 */
function loadResources() {
  const source = readFileSync(join(ROOT, "src", "ui", "i18n.ts"), "utf8");
  const start = source.indexOf("export const resources = {");
  assert.ok(start > 0, "resources literal not found");
  // 找到资源的结束括号：`};` 后跟空行与下一步调用。
  const end = source.indexOf("\n};", start);
  assert.ok(end > start, "resources literal is not closed");
  const literal = source.slice(source.indexOf("{", start), end + 2);
  // eslint-disable-next-line no-new-func
  return new Function(`return ${literal};`)();
}

/** 把一个嵌套对象压平成 `a.b.c` 形式的键集合。 */
function flatten(node, prefix = "", out = []) {
  for (const [key, value] of Object.entries(node)) {
    const next = prefix ? `${prefix}.${key}` : key;
    if (value && typeof value === "object") flatten(value, next, out);
    else out.push(next);
  }
  return out;
}

const resources = loadResources();

test("两种语言都在", () => {
  assert.deepEqual(Object.keys(resources).sort(), ["en", "zh-CN"]);
});

test("每个命名空间在两种语言里都存在", () => {
  const zh = Object.keys(resources["zh-CN"]).sort();
  const en = Object.keys(resources.en).sort();
  assert.deepEqual(en, zh);
});

test("两种语言的键集合完全一致", () => {
  for (const namespace of Object.keys(resources["zh-CN"])) {
    const zh = flatten(resources["zh-CN"][namespace]).sort();
    const en = flatten(resources.en[namespace]).sort();
    const missingInEn = zh.filter((key) => !en.includes(key));
    const missingInZh = en.filter((key) => !zh.includes(key));
    assert.deepEqual(missingInEn, [], `${namespace}: English is missing keys`);
    assert.deepEqual(missingInZh, [], `${namespace}: Chinese is missing keys`);
  }
});

test("没有空文案", () => {
  for (const [language, namespaces] of Object.entries(resources)) {
    for (const [namespace, node] of Object.entries(namespaces)) {
      for (const key of flatten(node)) {
        const value = key.split(".").reduce((current, part) => current?.[part], node);
        assert.equal(typeof value, "string", `${language}.${namespace}.${key} must be a string`);
        assert.notEqual(value.trim(), "", `${language}.${namespace}.${key} is empty`);
      }
    }
  }
});

test("英文资源里没有残留中文（语言名本身除外）", () => {
  // 语言选择器用母语显示语言名，所以 `en.language["zh-CN"]` 是「简体中文」。
  // 除此以外出现中文都说明写漏了翻译。
  const languageNames = resources.en.common.language;
  const english = JSON.stringify(
    Object.fromEntries(
      Object.entries(resources.en).map(([ns, node]) => [
        ns,
        ns === "common" ? { ...node, language: { ...languageNames, "zh-CN": "" } } : node,
      ]),
    ),
  );
  const leftover = english.match(/[\u4e00-\u9fa5]+/g) ?? [];
  assert.deepEqual(leftover, [], `English resources still contain Chinese: ${leftover.join(", ")}`);
});

test("运行模式的两种语言文案都在 profiles 命名空间下", () => {
  for (const language of ["zh-CN", "en"]) {
    const mode = resources[language].profiles.mode;
    for (const key of ["headful", "headless", "pseudo_headful"]) {
      assert.ok(mode[key], `${language}: missing mode.${key}`);
      assert.ok(mode[`${key}Hint`], `${language}: missing mode.${key}Hint`);
    }
  }
});

test("语言选择器只在布局里出现一次", () => {
  const layout = readFileSync(join(ROOT, "src", "ui", "layout", "app-layout.tsx"), "utf8");
  assert.equal(
    (layout.match(/<LanguagePicker \/>/g) ?? []).length,
    1,
    "the picker must be mounted exactly once",
  );
});
