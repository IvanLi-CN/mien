#!/usr/bin/env bun
// PRD 功能需求台账的校验。
//
// `docs/PRD-COVERAGE.md` 声称每条 `PRD-FR-*` 都有对应实现。没有校验时它会腐烂：
// 代码删了、文件改名了，台账照旧写着 done。这里做三件事：
//
// 1. PRD 里的每个 ID 都在台账里出现，且只出现一次；
// 2. 台账里的 `evidence` 指向的文件真实存在；
// 3. `partial` 与 `missing` 必须写出 `gap`，不能空着混过去。
import { existsSync, readFileSync } from "node:fs";
import path from "node:path";
import process from "node:process";

const ROOT = process.env.CONTRACTS_ROOT ?? process.cwd();
const read = (...parts) => readFileSync(path.join(ROOT, ...parts), "utf8");

/** 台账覆盖的三类 ID：功能需求、非功能需求、验收场景。 */
const ID_PATTERN = "PRD-(?:FR|NFR|ACC)-\\d{3}";

/** PRD 中出现的全部需求 ID。 */
export function prdIds(prd) {
  return [...new Set(prd.match(new RegExp(ID_PATTERN, "g")) ?? [])].sort();
}

/**
 * 解析台账表格行：`| PRD-FR-001 | status | evidence | gap |`。
 * 返回按 ID 归并的记录；同一 ID 出现多次会保留，由调用方判定重复。
 */
export function ledgerRows(markdown) {
  const rows = [];
  for (const line of markdown.split("\n")) {
    const match = new RegExp(`^\\|\\s*(${ID_PATTERN})\\s*\\|([^|]*)\\|([^|]*)\\|([^|]*)\\|`).exec(
      line,
    );
    if (!match) continue;
    rows.push({
      id: match[1],
      status: match[2].trim(),
      evidence: match[3].trim(),
      gap: match[4].trim(),
    });
  }
  return rows;
}

const STATUSES = new Set(["done", "partial", "missing", "n/a"]);

/**
 * 从 evidence 单元格里抽出反引号包裹的条目。
 *
 * 条目可以是纯路径，也可以是 `路径::符号`。后者是更强的证据：它指名哪一个测试
 * 验证了这条需求，而不是"这个文件里恰巧有测试"。`null` 表示该符号不在文件里。
 */
export function evidenceEntries(cell) {
  return [...cell.matchAll(/`([^`]+)`/g)].map((match) => {
    const raw = match[1].trim();
    const split = raw.split("::");
    return split.length === 2 ? { path: split[0], symbol: split[1] } : { path: raw, symbol: null };
  });
}

/** 只要路径，保留旧调用方。 */
export function evidencePaths(cell) {
  return evidenceEntries(cell).map((entry) => entry.path);
}

/**
 * 符号是否真的出现在文件里。
 *
 * 按文件类型找各自的测试声明形态：Rust 的 `fn name(`、JS/TS 的 `test("name"`、
 * shell 的 `pass 'name'`。找不到就是台账写错了名字——那比没写名字更糟，因为它
 * 看起来精确。
 */
export function symbolExists(relative, symbol, readFile) {
  let text;
  try {
    text = readFile(relative);
  } catch {
    return false;
  }
  const escaped = symbol.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
  if (/\.rs$/.test(relative)) {
    return new RegExp(`fn\\s+${escaped}\\s*[(<]`).test(text);
  }
  if (/\.(mjs|cjs|js|ts|tsx)$/.test(relative)) {
    return new RegExp(`["'\`]${escaped}["'\`]`).test(text);
  }
  if (/\.sh$/.test(relative)) {
    // 两种写法都要认：`pass name`（verify-*.sh 的辅助函数）与
    // `echo 'PASS name'`（selftest.sh 直接打印）。
    return (
      new RegExp(`pass\\s+['"]?${escaped}['"]?\\s*$`, "m").test(text) ||
      new RegExp(`PASS\\s+${escaped}`).test(text)
    );
  }
  return text.includes(symbol);
}

/**
 * 可执行证据：测试、脚本、配置断言。
 *
 * 只有 Markdown 的证据不算——文档能描述"应该怎样"，不能证明"确实这样"。
 * 这条规则是对一次真实事故的回应：`PRD-FR-049` 曾以一份从没执行过的备份文档
 * 标成 done。
 */
export function isExecutableEvidence(relative) {
  return /\.(rs|mjs|cjs|js|ts|tsx|py|sh|json|ya?ml)$/.test(relative) && !relative.endsWith(".md");
}

/**
 * 测试证据：一个会被测试运行器执行的文件。
 *
 * 源码不算。`spec.rs` 里有一段逻辑，只说明代码存在，不说明它按预期工作。
 * 这条规则把"证据指向实现"和"证据指向验证"区分开——前者是最初的一批台账
 * 条目的写法，检查器全数放过了。
 */
export function isTestEvidence(relative, readFile = null) {
  if (
    /(^|\/)tests?\//.test(relative) ||
    /(^|\/)__tests__\//.test(relative) ||
    /\.(test|spec)\.(mjs|cjs|js|ts|tsx)$/.test(relative) ||
    /_test\.(rs|py)$/.test(relative) ||
    /(^|\/)test_[^/]+\.(rs|py)$/.test(relative)
  ) {
    return true;
  }
  // 容器验收脚本：`verify-server.sh` 之类不是测试框架，但它的每条断言都真的
  // 跑在容器里并打印 `PASS`/`FAIL`，退出码即结论。把它排除在外会让
  // `PRD-ACC-002`（Docker 首次部署）永远找不到合格证据。
  if (/(^|\/)verify[-_][^/]+\.sh$/.test(relative)) {
    return true;
  }
  // Rust 的单元测试常写在被测文件底部的 `mod tests` 里。只按路径判断会把
  // "有内联测试的实现文件"误报成"没有测试"。
  if (readFile && /\.rs$/.test(relative)) {
    try {
      return /#\[(test|tokio::test)\]/.test(readFile(relative));
    } catch {
      return false;
    }
  }
  return false;
}

/**
 * 被指名的测试是否声明了这条需求。
 *
 * 第三层错配（测试存在、名字对，但不守这条需求）无法靠读名字发现：`PRD-FR-021`
 * 指向的 `gateway.rs` 里全是回环 bootstrap 的测试，名字与文件都对。让测试自己
 * 在紧邻的注解里写明它服务哪条需求，映射就从"事后猜"变成"作者声明 + 机器核对"。
 *
 * 只认紧邻的定义注解块（Rust 的 `#[..]`/`///`/`//`、JS/TS 的 `//`、shell 与 YAML 的 `#`），
 * 不认文件里别处偶然出现的 ID——那会给出假通过。
 */
export function declaresRequirement(relative, symbol, id, readFile) {
  let text;
  try {
    text = readFile(relative);
  } catch {
    return false;
  }
  const lines = text.split("\n");
  const escaped = symbol.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
  // shell 与 YAML 的证据是一行 `PASS <name>`（workflow 的 `echo 'PASS ...'`）；
  // Rust 是函数定义；其余是字符串字面量。
  const script = /\.(sh|ya?ml)$/.test(relative);
  const pattern = /\.rs$/.test(relative)
    ? new RegExp(`fn\\s+${escaped}\\b`)
    : script
      ? new RegExp(`(?:pass\\s+['"]?${escaped}['"]?\\s*$|PASS\\s+${escaped})`)
      : new RegExp(`["'\`]${escaped}["'\`]`);
  // 注解块：shell 与 YAML 是 `#`，JS/TS 是行/块注释，其余是 Rust 属性与文档注释。
  const blocker = script
    ? /^\s*#/
    : /\.(mjs|cjs|js|ts|tsx)$/.test(relative)
      ? /^\s*(\/\/|\/\*|\*)/
      : /^\s*(#\[[^\]]*\]|\/\/\/?|#!)/;
  const index = lines.findIndex((line) => pattern.test(line));
  if (index < 0) return false;
  for (let cursor = index - 1; cursor >= 0; cursor -= 1) {
    const line = lines[cursor];
    if (!blocker.test(line)) break;
    if (line.includes(id)) return true;
  }
  return false;
}

/** 校验台账；返回 `{ errors, counts }`。 */
export function audit(
  prd,
  ledger,
  fileExists = (relative) => existsSync(path.join(ROOT, relative)),
  readEvidence = (relative) => readFileSync(path.join(ROOT, relative), "utf8"),
) {
  const errors = [];
  const expected = prdIds(prd);
  const rows = ledgerRows(ledger);
  const counts = { done: 0, partial: 0, missing: 0, "n/a": 0 };

  const seen = new Map();
  for (const row of rows) {
    if (!STATUSES.has(row.status)) {
      errors.push(`${row.id}: unknown status ${JSON.stringify(row.status)}`);
      continue;
    }
    counts[row.status] += 1;
    seen.set(row.id, (seen.get(row.id) ?? 0) + 1);

    // `done` 与 `partial` 必须指向真实文件；`missing` 不该有证据。
    if (row.status !== "missing" && row.status !== "n/a") {
      const entries = evidenceEntries(row.evidence);
      const paths = entries.map((entry) => entry.path);
      if (paths.length === 0) {
        errors.push(`${row.id}: status ${row.status} needs an evidence path in backticks`);
      }
      for (const entry of entries) {
        // 证据可以是文件或目录。
        if (!fileExists(entry.path)) {
          errors.push(`${row.id}: evidence path does not exist: ${entry.path}`);
        }
        if (entry.symbol && !symbolExists(entry.path, entry.symbol, readEvidence)) {
          errors.push(`${row.id}: ${entry.path} has no test named ${entry.symbol}`);
          continue;
        }
        // 被指名的测试必须自己在注解里声明这条需求；否则这条引用只是台账里的
        // 断言，没有第二个人能核。
        if (
          entry.symbol &&
          fileExists(entry.path) &&
          !declaresRequirement(entry.path, entry.symbol, row.id, readEvidence)
        ) {
          errors.push(
            `${row.id}: ${entry.path}::${entry.symbol} does not declare ${row.id} in its annotation block`,
          );
        }
      }
      // `done` 必须指名至少一个测试；只写文件路径无法证明是哪条断言在守这条需求。
      if (
        row.status === "done" &&
        paths.length > 0 &&
        !entries.some((entry) => entry.symbol !== null)
      ) {
        errors.push(
          `${row.id}: status done must name a test as path::test_name; a bare path does not say which assertion covers it`,
        );
      }
    }
    // `done` 必须至少有一处可执行证据；只有文档的 done 无法验证。
    if (row.status === "done") {
      const paths = evidencePaths(row.evidence);
      if (paths.length > 0 && !paths.some(isExecutableEvidence)) {
        errors.push(
          `${row.id}: status done needs at least one executable evidence (test or script); ${paths.join(", ")} are all documentation`,
        );
      }
      if (paths.length > 0 && !paths.some((p) => isTestEvidence(p, readEvidence))) {
        errors.push(
          `${row.id}: status done needs a test that runs it, not only ${paths.join(", ")}`,
        );
      }
    }
    if (
      (row.status === "partial" || row.status === "missing") &&
      row.gap.replace(/[—-]/g, "").trim() === ""
    ) {
      errors.push(`${row.id}: status ${row.status} must name the gap`);
    }
    if (row.status === "n/a" && row.gap.trim() === "") {
      errors.push(`${row.id}: n/a must cite the section that excludes it`);
    }
  }

  for (const id of expected) {
    const count = seen.get(id) ?? 0;
    if (count === 0) errors.push(`${id}: missing from the ledger`);
    else if (count > 1) errors.push(`${id}: appears ${count} times in the ledger`);
  }
  for (const id of seen.keys()) {
    if (!expected.includes(id)) errors.push(`${id}: in the ledger but not in the PRD`);
  }

  return { errors, counts, total: expected.length };
}

function main(argv) {
  if (argv.includes("--help") || argv.includes("-h")) {
    console.log("usage: prd-coverage.mjs [--json]");
    return 0;
  }
  const prd = read("docs", "PRD.md");
  const ledger = read("docs", "PRD-COVERAGE.md");
  const { errors, counts, total } = audit(prd, ledger);

  if (argv.includes("--json")) {
    console.log(JSON.stringify({ total, counts, errors }, null, 2));
  } else {
    for (const error of errors) console.error(`FAIL ${error}`);
    const done = counts.done;
    console.log(
      `prd-coverage: ${total} requirements; done ${done}, partial ${counts.partial}, missing ${counts.missing}, n/a ${counts["n/a"]}; ${errors.length} failure(s)`,
    );
  }
  return errors.length === 0 ? 0 : 1;
}

if (process.argv[1] && import.meta.url === `file://${process.argv[1]}`) {
  process.exit(main(process.argv.slice(2)));
}
