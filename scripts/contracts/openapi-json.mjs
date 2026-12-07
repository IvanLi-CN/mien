#!/usr/bin/env bun
// 把 `docs/contracts/openapi.yaml` 转成等价的 JSON 快照。
//
// 运行时的 `GET /api/v1/openapi.json` 直接内嵌这份文件：服务端不引入 YAML
// 依赖，而 SPEC 要求「重新生成产生非空 diff 时契约作业失败」——那需要一个
// 落盘的快照来比对，而不是每次启动时现解析。
import { mkdirSync, readFileSync, writeFileSync } from "node:fs";
import path from "node:path";
import process from "node:process";
import { parse } from "yaml";

const root = path.resolve(process.env.MIEN_REPO_ROOT ?? process.cwd());
const source = path.join(root, "docs/contracts/openapi.yaml");
const target = path.join(root, "docs/contracts/generated/openapi.json");

const document = parse(readFileSync(source, "utf8"), { uniqueKeys: true });
mkdirSync(path.dirname(target), { recursive: true });
writeFileSync(target, `${JSON.stringify(document, null, 2)}\n`);
