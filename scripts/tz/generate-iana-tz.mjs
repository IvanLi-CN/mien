#!/usr/bin/env bun
// 从本机 IANA tzdata 生成 `crates/mien-core/src/fingerprint/iana_tz.rs`。
//
// 规格 REQ-FP-006 要求把 `timezone` 规范化成 IANA 规范拼写，并识别未知时区；
// 代理地区一致性还要求知道每个时区的主国家。两件事都来自 tzdata 本身：
//
//   * `tzdata.zi` 的 `Z` 行是规范时区，`L` 行是旧名到规范名的链接；
//   * `zone.tab` 给出规范时区的主 ISO 3166-1 alpha-2 国家码。
//
// 生成物是静态表，运行时不读文件、不联网。tzdata 升级后重新运行本脚本即可。
import { readFileSync, writeFileSync } from "node:fs";
import path from "node:path";
import process from "node:process";

const zoneinfo = process.env.TZDIR ?? "/usr/share/zoneinfo";
const target = path.resolve(
  process.env.MIEN_REPO_ROOT ?? process.cwd(),
  "crates/mien-core/src/fingerprint/iana_tz.rs",
);

const version = readFileSync(path.join(zoneinfo, "+VERSION"), "utf8").trim();
const database = readFileSync(path.join(zoneinfo, "tzdata.zi"), "utf8");

const zones = new Map();
const links = new Map();
for (const line of database.split("\n")) {
  if (line.startsWith("Z ")) {
    const name = line.split(" ")[1];
    if (name) zones.set(name, "");
  } else if (line.startsWith("L ")) {
    const [, targetZone, alias] = line.split(" ");
    if (targetZone && alias) links.set(alias, targetZone);
  }
}

// tzdata 把 `UTC` 记成 `Etc/UTC` 的链接，但 `UTC` 才是各平台与用户实际写的
// 名字；把它提升为规范名，避免把最常见的合法值改写成别的拼写。
for (const [from, to] of [["Etc/UTC", "UTC"]]) {
  if (!zones.has(from)) continue;
  const country = zones.get(from);
  zones.delete(from);
  links.delete(to);
  zones.set(to, country);
  links.set(from, to);
}

for (const line of readFileSync(path.join(zoneinfo, "zone.tab"), "utf8").split("\n")) {
  if (line.startsWith("#") || line.trim() === "") continue;
  const [country, , name] = line.split("\t");
  if (country && name && zones.has(name)) zones.set(name, country);
}

// 链接可能指向另一个链接；解析到最终规范时区，并丢弃指向未知时区的行。
const canonical = (alias) => {
  let name = alias;
  const seen = new Set();
  while (links.has(name)) {
    if (seen.has(name)) throw new Error(`cyclic link at ${alias}`);
    seen.add(name);
    name = links.get(name);
  }
  if (!zones.has(name)) throw new Error(`link ${alias} points outside tzdata.zi`);
  return name;
};

const resolvedLinks = [...links.keys()]
  .filter((alias) => !zones.has(alias))
  .map((alias) => [alias, canonical(alias)])
  .sort(([left], [right]) => (left < right ? -1 : left > right ? 1 : 0));
const canonicalZones = [...zones.entries()].sort(([left], [right]) =>
  left < right ? -1 : left > right ? 1 : 0,
);

const table = (name, entries, comment) => {
  const rows = entries.map(
    ([key, value]) => `    (${JSON.stringify(key)}, ${JSON.stringify(value)}),`,
  );
  return `/// ${comment}\n///\n/// 按名称升序排列；查找用二分。\npub(crate) const ${name}: &[(&str, &str)] = &[\n${rows.join("\n")}\n];\n`;
};

const source = `//! IANA 时区名称表（REQ-FP-006）。
//!
//! 由 IANA tzdata ${version} 的 \`tzdata.zi\` 与 \`zone.tab\` 生成：\`Z\` 行是规范时区，
//! \`L\` 行是旧名链接，\`zone.tab\` 给出规范时区的主国家。生成器：
//! \`bun scripts/tz/generate-iana-tz.mjs\`。不要手工编辑。
//!
//! 表里只放名字与国家，不放偏移量：规格校验只关心规范拼写与地区一致性。

${table("ZONES", canonicalZones, "规范时区及其主 ISO 3166-1 alpha-2 国家码；无国家归属的时区（如 `Etc/UTC`）为空串。")}
${table("LINKS", resolvedLinks, "已废弃但仍被 IANA 接受的旧名到规范时区的映射。")}`;

writeFileSync(target, source);
// 生成物必须与 `cargo fmt --check` 一致；交给 rustfmt 处理换行阈值。
const formatted = Bun.spawnSync(["rustfmt", "--edition", "2024", target], {
  stdout: "inherit",
  stderr: "inherit",
});
if (formatted.exitCode !== 0) throw new Error("rustfmt failed");
console.log(
  `wrote ${target} (tzdata ${version}, ${canonicalZones.length} zones, ${resolvedLinks.length} links)`,
);
