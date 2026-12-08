#!/usr/bin/env bun
import { spawnSync as nodeSpawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import { mkdtempSync, readdirSync, readFileSync, rmSync, statSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import process from "node:process";
import Ajv2020 from "ajv/dist/2020.js";
import addFormats from "ajv-formats";
import ts from "typescript";
import { parse } from "yaml";

// 默认运行器是 `bun`（`package.json#contracts:check`）。`node scripts/contracts/check.mjs`
// 也受支持：补上脚本实际用到的两处 Bun API，行为与 bun 下一致。
if (typeof globalThis.Bun === "undefined") {
  globalThis.Bun = {
    spawnSync: (command, options = {}) => {
      const { stdin, ...rest } = options;
      const result = nodeSpawnSync(command[0], command.slice(1), {
        ...rest,
        encoding: null,
        input: stdin,
      });
      return {
        exitCode: result.status ?? 1,
        stdout: result.stdout ?? Buffer.alloc(0),
        stderr: result.stderr ?? Buffer.alloc(0),
      };
    },
    file: (filename) => readFileSync(filename),
  };
}

const workspaceRoot = process.cwd();
const root = process.env.CONTRACTS_ROOT ?? process.cwd();
const rel = (...parts) => path.join(root, ...parts);
const read = (...parts) => readFileSync(rel(...parts), "utf8");
const json = (...parts) => JSON.parse(read(...parts));
const sha256 = (...parts) =>
  createHash("sha256")
    .update(readFileSync(rel(...parts)))
    .digest("hex");
const errors = [];
const pass = (name) => console.log(`PASS ${name}`);
const fail = (name, error) => {
  errors.push(name);
  console.error(`FAIL ${name}: ${error}`);
};
const compare = (name, expected, actual) => {
  const left = [...expected].sort();
  const right = [...actual].sort();
  if (JSON.stringify(left) !== JSON.stringify(right))
    throw new Error(
      `${name} differs; missing: ${left.filter((value) => !right.includes(value)).join(", ") || "none"}; unexpected: ${right.filter((value) => !left.includes(value)).join(", ") || "none"}`,
    );
};

function run(name, fn) {
  try {
    fn();
    pass(name);
  } catch (error) {
    fail(name, error.message);
  }
}

function walkFiles(directory) {
  return readdirSync(directory, { withFileTypes: true }).flatMap((entry) => {
    const absolute = path.join(directory, entry.name);
    return entry.isDirectory() ? walkFiles(absolute) : entry.isFile() ? [absolute] : [];
  });
}

function schemaCheck() {
  const contracts = rel("docs/contracts");
  const paths = walkFiles(contracts).filter((file) => file.endsWith(".schema.json"));
  if (paths.length === 0) throw new Error("no JSON Schema files found");
  const ajv = new Ajv2020({
    allErrors: true,
    strict: true,
    strictTypes: false,
    strictRequired: false,
    validateFormats: true,
  });
  addFormats(ajv);
  ajv.addKeyword({ keyword: "x-error-mappings", schemaType: "object", valid: true });
  const docs = new Map();
  for (const filename of paths) {
    const schema = JSON.parse(readFileSync(filename, "utf8"));
    docs.set(schema.$id, schema);
  }
  for (const schema of docs.values()) ajv.addSchema(schema);
  for (const schema of docs.values()) ajv.compile(schema);

  const manifestFiles = walkFiles(rel("docs/contracts/manifests")).filter((file) =>
    file.endsWith(".json"),
  );
  if (manifestFiles.length === 0)
    throw new Error("docs/contracts/manifests contains no JSON fixtures");
  let validated = 0;
  for (const filename of manifestFiles) {
    const instance = JSON.parse(readFileSync(filename, "utf8"));
    const schemaFile =
      instance.engine === "xray-core"
        ? "proxy-engine-manifest.schema.json"
        : "kernel-manifest.schema.json";
    const schema = JSON.parse(read("docs/contracts", schemaFile));
    const validate = ajv.getSchema(schema.$id);
    if (!validate(instance))
      throw new Error(`${path.relative(root, filename)}: ${ajv.errorsText(validate.errors)}`);
    validated += 1;
  }
  for (const [schemaFile, fixture] of [
    [
      "events.schema.json",
      {
        schema_version: "1",
        id: "fixture-event",
        sequence: 1,
        type: "profile.created",
        ts: "2026-01-01T00:00:00Z",
        payload: { profile_id: "fixture-profile", name: "fixture" },
      },
    ],
    [
      "fingerprint-spec.schema.json",
      {
        schema_version: 2,
        platform: "windows",
        platform_version: "10.0",
        brand: "Chrome",
        brand_version: "148.0.7778.215",
        seed: 1,
        hardware_concurrency: 4,
        languages: ["en-US"],
        timezone: "UTC",
        window: { width: 1280, height: 720 },
        webrtc: { disable_non_proxied_udp: true },
        network: { doh_mode: "disabled", ipv6_mode: "block" },
      },
    ],
  ]) {
    const schema = JSON.parse(read("docs/contracts", schemaFile));
    const validate = ajv.getSchema(schema.$id);
    if (!validate(fixture))
      throw new Error(`${schemaFile} fixture: ${ajv.errorsText(validate.errors)}`);
    validated += 1;
  }
  const fixtureRoot = rel("fixtures/contracts");
  if (statSync(fixtureRoot, { throwIfNoEntry: false })?.isDirectory()) {
    for (const filename of walkFiles(fixtureRoot).filter((file) => file.endsWith(".json"))) {
      const instance = JSON.parse(readFileSync(filename, "utf8"));
      const schemaPath = instance.$schemaFile;
      if (typeof schemaPath !== "string")
        throw new Error(`${path.relative(root, filename)}: fixture requires $schemaFile`);
      const schema = JSON.parse(read("docs/contracts", schemaPath));
      const candidate = { ...instance };
      delete candidate.$schemaFile;
      const validate = ajv.getSchema(schema.$id);
      if (!validate(candidate))
        throw new Error(`${path.relative(root, filename)}: ${ajv.errorsText(validate.errors)}`);
      validated += 1;
    }
  }
  if (validated === 0) throw new Error("no schema fixtures were validated");
}

function walkObjects(value, visitor, pointer = "#") {
  visitor(value, pointer);
  if (Array.isArray(value)) {
    for (const [index, child] of value.entries())
      walkObjects(child, visitor, `${pointer}/${index}`);
  } else if (value && typeof value === "object")
    for (const [key, child] of Object.entries(value))
      walkObjects(child, visitor, `${pointer}/${key}`);
}

function jsonPointer(document, fragment) {
  if (fragment === "" || fragment === "#") return document;
  if (!fragment.startsWith("#/")) throw new Error(`unsupported fragment ${fragment}`);
  return fragment
    .slice(2)
    .split("/")
    .reduce((value, raw) => {
      const token = decodeURIComponent(raw.replace(/~1/g, "/").replace(/~0/g, "~"));
      return value && typeof value === "object" ? value[token] : undefined;
    }, document);
}

function openapiCheck() {
  const source = read("docs/contracts/openapi.yaml");
  const document = parse(source, { uniqueKeys: true });
  if (document?.openapi !== "3.1.0") throw new Error("OpenAPI must parse as 3.1.0");
  walkObjects(document, (value, pointer) => {
    if (
      !value ||
      typeof value !== "object" ||
      Array.isArray(value) ||
      typeof value.$ref !== "string"
    )
      return;
    const [targetPath, fragment = ""] = value.$ref.split("#");
    if (targetPath !== "") {
      if (targetPath.startsWith("https://json-schema.org/")) return;
      const filename = path.resolve(rel("docs/contracts"), targetPath);
      if (
        !filename.startsWith(`${path.resolve(rel("docs/contracts"))}${path.sep}`) ||
        !statSync(filename, { throwIfNoEntry: false })?.isFile()
      )
        throw new Error(`${pointer}: unresolved external $ref ${value.$ref}`);
      const external = JSON.parse(readFileSync(filename, "utf8"));
      if (jsonPointer(external, fragment ? `#${fragment}` : "#") === undefined)
        throw new Error(`${pointer}: unresolved external $ref ${value.$ref}`);
      return;
    }
    if (jsonPointer(document, fragment ? `#${fragment}` : "#") === undefined)
      throw new Error(`${pointer}: unresolved $ref ${value.$ref}`);
  });
  const result = Bun.spawnSync(
    [
      path.join(workspaceRoot, "node_modules/.bin/redocly"),
      "lint",
      "--extends",
      "minimal",
      "--skip-rule",
      "tag-description",
      "--skip-rule",
      "operation-summary",
      "--skip-rule",
      "operation-2xx-response",
      rel("docs/contracts/openapi.yaml"),
    ],
    { cwd: workspaceRoot, stdout: "pipe", stderr: "pipe" },
  );
  if (result.exitCode !== 0)
    throw new Error(
      `Redocly lint failed (${result.exitCode}): ${result.stdout.toString()} ${result.stderr.toString()}`,
    );
}

const markdownFiles = () => [
  ...readdirSync(root, { withFileTypes: true })
    .filter((entry) => entry.isFile() && entry.name.endsWith(".md"))
    .map((entry) => path.join(root, entry.name)),
  ...walkFiles(rel("docs")).filter((file) => file.endsWith(".md")),
];
function markdownFilesUnder(relative) {
  const directory = rel(relative);
  if (!statSync(directory, { throwIfNoEntry: false })?.isDirectory()) return [];
  return walkFiles(directory).filter((file) => file.endsWith(".md"));
}
const slug = (value) =>
  value
    .toLowerCase()
    .replace(/[^\p{L}\p{N} _-]/gu, "")
    .trim()
    .replace(/ /g, "-");

function markdownCheck() {
  const files = process.env.CONTRACTS_ROOT ? markdownFilesUnder("docs") : markdownFiles();
  const contents = new Map(files.map((file) => [file, readFileSync(file, "utf8")]));
  const headings = new Map();
  for (const [filename, text] of contents) {
    const masked = text.replace(/^ {0,3}(`{3,}|~{3,})[^\n]*\n[\s\S]*?^ {0,3}\1[^\n]*$/gm, (block) =>
      block.replace(/[^\n]/g, " "),
    );
    const entries = [];
    for (const match of masked.matchAll(/^#{1,6}[ \t]+(.+?)[ \t]*#*[ \t]*$/gm))
      entries.push(slug(match[1]));
    headings.set(filename, new Set(entries));
  }
  const linkPattern =
    /!?\[[^\]]*\]\(\s*(<[^>]*>|[^\s)]*)(?:\s+(?:"[^"]*"|'[^']*'|\([^)]*\)))?\s*\)/g;
  const referencePattern = /^ {0,3}\[[^\]]+\]:[ \t]*(<[^>]*>|\S+)/gm;
  for (const [filename, source] of contents) {
    const codeMasked = source.replace(
      /^ {0,3}(`{3,}|~{3,})[^\n]*\n[\s\S]*?^ {0,3}\1[^\n]*$/gm,
      (block) => block.replace(/[^\n]/g, " "),
    );
    const targets = [...codeMasked.matchAll(linkPattern), ...codeMasked.matchAll(referencePattern)];
    for (const match of targets) {
      const target = match[1].replace(/^<|>$/g, "");
      if (!target || /^[a-z][a-z0-9+.-]*:/i.test(target) || target.startsWith("//")) continue;
      const [pathname, ...fragmentParts] = target.split("#");
      const fragment = fragmentParts.join("#");
      const targetFile = path.resolve(
        path.dirname(filename),
        decodeURIComponent(pathname || path.basename(filename)),
      );
      const targetStat = statSync(targetFile, { throwIfNoEntry: false });
      if (!targetStat || (!targetStat.isFile() && !targetStat.isDirectory()))
        throw new Error(`${path.relative(root, filename)}: broken link ${target}`);
      if (
        fragment &&
        headings.get(targetFile) &&
        !headings.get(targetFile).has(decodeURIComponent(fragment))
      )
        throw new Error(`${path.relative(root, filename)}: missing anchor ${target}`);
    }
  }
}

function errorCatalogCheck() {
  const text = read("docs/ERROR-CODES.md");
  const catalog = new Map();
  for (const line of text.split(/\r?\n/)) {
    const columns = line.split("|").map((column) => column.trim());
    const code = columns[1]?.match(/^`([A-Z][A-Z0-9_]+)`$/)?.[1];
    if (!code) continue;
    const httpIndex = columns.findIndex((column) => /^\d{3}$/.test(column));
    const http = httpIndex >= 0 ? Number(columns[httpIndex]) : NaN;
    const retryIndex = columns.findIndex(
      (column, index) => index > httpIndex && ["是", "否"].includes(column),
    );
    const retryable = retryIndex >= 0 && columns[retryIndex] === "是";
    if (catalog.has(code)) throw new Error(`${code}: duplicate catalog row`);
    catalog.set(code, { http, retryable });
    if (httpIndex < 0 || retryIndex < 0)
      throw new Error(`${code}: incomplete HTTP/retryable mapping`);
  }
  if (catalog.size === 0) throw new Error("no error code rows found");
  const openapi = parse(read("docs/contracts/openapi.yaml"));
  const events = json("docs/contracts/events.schema.json");
  const codeList = openapi.components.schemas.ErrorCode.enum;
  compare("OpenAPI ErrorCode", catalog.keys(), codeList);
  compare("events ErrorCode", catalog.keys(), events.$defs.errorCode.enum);

  const codesInDocument = new Set(
    [...text.matchAll(/`([A-Z][A-Z0-9_]+)`/g)].map((match) => match[1]),
  );
  for (const code of catalog.keys())
    if (!codesInDocument.has(code)) throw new Error(`${code} has no error-code catalog mention`);
  for (const code of codesInDocument)
    if (!catalog.has(code))
      throw new Error(`${code} is mentioned in the error-code directory but has no table row`);
  const rowlessCodes = new Set(
    [
      ...text.matchAll(
        /^[^|\n]*\b((?:AUTH|EVENT|PROFILE|PROXY|RUNTIME|TOKEN|GROUP|TAG|VALIDATION|FINGERPRINT|SHARE_LINK|KERNEL|UNSUPPORTED|QUOTA|INSUFFICIENT|SANDBOX|DIRECT|DISPLAY|STORAGE|INTERNAL|FORBIDDEN|RESOURCE|IDEMPOTENCY|VIEWER)_[A-Z0-9_]+)\b[^|\n]*$/gm,
      ),
    ].map((match) => match[1]),
  );
  for (const code of rowlessCodes)
    if (!catalog.has(code))
      throw new Error(`${code} appears in the error-code directory but has no table row`);
  const eventCodes = new Set(events.$defs.proxyCheckErrorCode.enum);
  const proxyCatalog = new Set(
    [...catalog].filter(([, mapping]) => mapping.http === 200).map(([code]) => code),
  );
  compare("ProxyCheckErrorCode catalog and events", proxyCatalog, eventCodes);
  const validateEvent = new Ajv2020({ allErrors: true, strict: false });
  addFormats(validateEvent);
  validateEvent.addSchema(events);
  const validateEnvelope = validateEvent.getSchema(events.$id);
  const eventFixtureRoot = rel("fixtures/events");
  if (statSync(eventFixtureRoot, { throwIfNoEntry: false })?.isDirectory()) {
    const fixtures = walkFiles(eventFixtureRoot).filter((file) => file.endsWith(".json"));
    if (fixtures.length === 0) throw new Error("fixtures/events contains no event fixtures");
    for (const filename of fixtures) {
      const instance = JSON.parse(readFileSync(filename, "utf8"));
      if (!validateEnvelope(instance))
        throw new Error(
          `${path.relative(root, filename)}: ${validateEvent.errorsText(validateEnvelope.errors)}`,
        );
      const errorCode = instance.payload?.error_code;
      if (errorCode !== undefined && errorCode !== null && !catalog.has(errorCode))
        throw new Error(`${path.relative(root, filename)}: unknown ErrorCode ${errorCode}`);
    }
  }
  const errorFixtures = rel("fixtures/api/errors");
  if (statSync(errorFixtures, { throwIfNoEntry: false })?.isDirectory()) {
    for (const filename of walkFiles(errorFixtures).filter((file) => file.endsWith(".json"))) {
      const instance = JSON.parse(readFileSync(filename, "utf8"));
      const code = instance.code ?? instance.error?.code;
      if (typeof code === "string" && !catalog.has(code))
        throw new Error(`${path.relative(root, filename)}: unknown ErrorCode ${code}`);
    }
  }
  for (const [code, mapping] of catalog) {
    if (
      !Number.isInteger(mapping.http) ||
      ![200, 401, 403, 404, 409, 422, 429, 500, 503].includes(mapping.http)
    )
      throw new Error(`${code}: invalid HTTP status`);
    if (mapping.http === 200 && !eventCodes.has(code))
      throw new Error(`${code}: unknown HTTP 200 ProxyCheckError`);
  }

  const responseSchema = openapi.components.schemas.Error;
  if (
    !responseSchema.required?.includes("retryable") ||
    responseSchema.properties?.retryable?.type !== "boolean"
  )
    throw new Error("OpenAPI Error.retryable must be a required boolean");
  const mappings = responseSchema["x-error-mappings"];
  if (!mappings || typeof mappings !== "object")
    throw new Error("OpenAPI Error.x-error-mappings is missing");
  for (const [code, mapping] of catalog) {
    if (
      JSON.stringify(mappings[code]) !==
      JSON.stringify({ http: mapping.http, retryable: mapping.retryable })
    )
      throw new Error(`${code}: OpenAPI HTTP/retryable mapping differs from catalog`);
  }
  compare("OpenAPI error mapping keys", catalog.keys(), Object.keys(mappings));
  const eventMappings = events.$defs.errorCode["x-error-mappings"];
  if (!eventMappings || typeof eventMappings !== "object")
    throw new Error("events.schema.json $defs.errorCode x-error-mappings is missing");
  for (const [code, mapping] of catalog)
    if (
      JSON.stringify(eventMappings[code]) !==
      JSON.stringify({ http: mapping.http, retryable: mapping.retryable })
    )
      throw new Error(`${code}: events HTTP/retryable mapping differs from catalog`);
  compare("events error mapping keys", catalog.keys(), Object.keys(eventMappings));
  const proxyErrors = new Set(events.$defs.proxyCheckErrorCode.enum);
  for (const code of proxyErrors)
    if (catalog.get(code)?.http !== 200)
      throw new Error(`${code}: ProxyCheckErrorCode must map to HTTP 200`);
  const operations = Object.entries(openapi.paths).flatMap(([route, methods]) =>
    Object.entries(methods)
      .filter(([method]) => ["get", "post", "put", "patch", "delete"].includes(method))
      .map(([method, operation]) => ({ route, method, operation })),
  );
  const responseCodes = new Map();
  for (const [status, response] of Object.entries(openapi.components.responses ?? {})) {
    const summary = `${response.description ?? ""} ${JSON.stringify(response)}`;
    const schemaRef = response.content?.["application/json"]?.schema?.$ref;
    if (schemaRef !== "#/components/schemas/Error" && !summary.includes("ErrorCode")) continue;
    const statusCode = Number(status);
    for (const [code, mapping] of catalog)
      if (
        statusCode === mapping.http ||
        (status === "Unauthorized" && mapping.http === 401) ||
        (status === "Forbidden" && mapping.http === 403) ||
        (status === "NotFound" && mapping.http === 404) ||
        (status === "Conflict" && mapping.http === 409) ||
        (status === "ValidationError" && mapping.http === 422) ||
        (status === "TooManyRequests" && mapping.http === 429) ||
        (status === "InternalError" && mapping.http === 500) ||
        (status === "Unavailable" && mapping.http === 503)
      )
        responseCodes.set(code, mapping.http);
  }
  for (const { route, method, operation } of operations) {
    const operationText = JSON.stringify(operation);
    for (const [code, mapping] of catalog) {
      if (!operationText.includes(code)) continue;
      responseCodes.set(code, mapping.http);
      if (!Object.hasOwn(operation.responses ?? {}, String(mapping.http)))
        throw new Error(
          `${method.toUpperCase()} ${route}: ${code} maps to HTTP ${mapping.http} but that response is undeclared`,
        );
    }
  }
  for (const [code, mapping] of catalog)
    if (mapping.http !== 200 && !responseCodes.has(code))
      throw new Error(`${code}: HTTP ${mapping.http} mapping missing from OpenAPI`);
  const allOpenapi = JSON.stringify(openapi);
  for (const code of allOpenapi.matchAll(/\b[A-Z][A-Z0-9_]{3,}\b/g)) {
    const value = code[0];
    if (
      /^(AUTH|EVENT|PROFILE|PROXY|RUNTIME|TOKEN|GROUP|TAG|VALIDATION|FINGERPRINT|SHARE_LINK|KERNEL|UNSUPPORTED|QUOTA|INSUFFICIENT|SANDBOX|DIRECT|DISPLAY|STORAGE|INTERNAL|FORBIDDEN|RESOURCE|IDEMPOTENCY|VIEWER)_/.test(
        value,
      ) &&
      !catalog.has(value)
    )
      throw new Error(`${value} appears in OpenAPI but not the ErrorCode catalog`);
  }
}

function scopeCheck() {
  const openapi = parse(read("docs/contracts/openapi.yaml"));
  const expectedScopes = new Set([
    "profiles.read",
    "profiles.write",
    "runtime.control",
    "proxies.read",
    "proxies.write",
    "audit.read",
    "events.read",
    "tokens.manage",
    "kernels.manage",
    "engines.manage",
    "viewer.access",
  ]);
  const declared = new Set(openapi.components.schemas.TokenScope.enum ?? []);
  compare("TokenScope enum", expectedScopes, declared);
  const operations = Object.entries(openapi.paths).flatMap(([route, methods]) =>
    Object.entries(methods)
      .filter(([method]) => ["get", "post", "put", "patch", "delete"].includes(method))
      .map(([method, operation]) => ({ route, method, operation })),
  );
  for (const { route, method, operation } of operations) {
    const security = operation.security ?? openapi.security ?? [];
    const acceptsBearer = security.some((requirement) => Object.hasOwn(requirement, "bearerAuth"));
    if (!acceptsBearer) continue;
    const scope = operation["x-required-scope"];
    if (typeof scope !== "string" || !declared.has(scope))
      throw new Error(`${method.toUpperCase()} ${route}: x-required-scope is not a TokenScope`);
  }
}

function uiRouteCheck() {
  const surfaceText = read("docs/UI-SURFACES.md");
  const routeText = read("src/ui/routes.tsx");
  const sectionStart = surfaceText.indexOf("## 1. 路由与信息架构");
  const sectionEnd = surfaceText.indexOf("\n## 2.", sectionStart);
  const routeSection = surfaceText.slice(sectionStart, sectionEnd < 0 ? undefined : sectionEnd);
  if (sectionStart < 0) throw new Error("docs/UI-SURFACES.md: route section is missing");
  const documented = [...routeSection.matchAll(/^\| `([^`]+)` \|/gm)].map((match) => match[1]);
  const enumBlock = routeText.match(/export const UI_SURFACE_ROUTES = \[((?:.|\n)*?)\] as const;/);
  if (!enumBlock) throw new Error("src/ui/routes.tsx: UI_SURFACE_ROUTES static enum is missing");
  const frontend = [...enumBlock[1].matchAll(/"(\/[^"]+)"/g)].map((match) => match[1]);
  compare("UI documented routes and frontend enum", documented, frontend);
  const sourceFile = ts.createSourceFile(
    rel("src/ui/routes.tsx"),
    routeText,
    ts.ScriptTarget.Latest,
    true,
    ts.ScriptKind.TSX,
  );
  const routeDeclaration = sourceFile.statements
    .filter(ts.isVariableStatement)
    .flatMap((statement) => statement.declarationList.declarations)
    .find((declaration) => ts.isIdentifier(declaration.name) && declaration.name.text === "routes");
  const routeCall = routeDeclaration?.initializer;
  if (
    !routeCall ||
    !ts.isCallExpression(routeCall) ||
    !ts.isIdentifier(routeCall.expression) ||
    routeCall.expression.text !== "createBrowserRouter" ||
    !routeCall.arguments[0] ||
    !ts.isArrayLiteralExpression(routeCall.arguments[0])
  )
    throw new Error("src/ui/routes.tsx: routes must be a static createBrowserRouter array");

  const actualRoutes = [];
  const collectRoutes = (node, parentPath = "") => {
    if (!ts.isObjectLiteralExpression(node)) return;
    const pathProperty = node.properties.find(
      (property) =>
        ts.isPropertyAssignment(property) &&
        ts.isIdentifier(property.name) &&
        property.name.text === "path",
    );
    let currentPath = parentPath;
    if (pathProperty) {
      if (!ts.isPropertyAssignment(pathProperty) || !ts.isStringLiteral(pathProperty.initializer))
        throw new Error("src/ui/routes.tsx: route paths must be static string literals");
      const segment = pathProperty.initializer.text;
      currentPath = segment.startsWith("/")
        ? segment
        : `${parentPath.replace(/\/$/, "")}/${segment}`;
      if (segment !== "/" && segment !== "*") actualRoutes.push(currentPath);
    }
    const children = node.properties.find(
      (property) =>
        ts.isPropertyAssignment(property) &&
        ts.isIdentifier(property.name) &&
        property.name.text === "children",
    );
    if (
      children &&
      ts.isPropertyAssignment(children) &&
      ts.isArrayLiteralExpression(children.initializer)
    )
      for (const child of children.initializer.elements) collectRoutes(child, currentPath);
  };
  for (const route of routeCall.arguments[0].elements) collectRoutes(route);
  compare("React Router tree and UI_SURFACE_ROUTES", frontend, actualRoutes);

  const pageExtensions = [".tsx", ".ts", ".jsx", ".js"];
  for (const statement of sourceFile.statements.filter(ts.isImportDeclaration)) {
    const moduleName = statement.moduleSpecifier;
    if (!ts.isStringLiteral(moduleName) || !moduleName.text.startsWith("./pages/")) continue;
    const base = path.resolve(path.dirname(rel("src/ui/routes.tsx")), moduleName.text);
    const candidates = [
      base,
      ...pageExtensions.map((extension) => `${base}${extension}`),
      ...pageExtensions.map((extension) => path.join(base, `index${extension}`)),
    ];
    if (!candidates.some((candidate) => statSync(candidate, { throwIfNoEntry: false })?.isFile()))
      throw new Error(`src/ui/routes.tsx: missing page module ${moduleName.text}`);
  }
  const apiBlock = routeText.match(
    /export const UI_SURFACE_API_PREFIXES = \{((?:.|\n)*?)\} as const;/,
  );
  if (!apiBlock) throw new Error("src/ui/routes.tsx: UI_SURFACE_API_PREFIXES map is missing");
  const mapping = new Map(
    [...apiBlock[1].matchAll(/"(\/[^"]+)":\s*"(\/[^"]+)"/g)].map((match) => [match[1], match[2]]),
  );
  const openapi = parse(read("docs/contracts/openapi.yaml"));
  for (const route of documented) {
    const prefix = mapping.get(route);
    if (!prefix) throw new Error(`${route}: missing OpenAPI prefix mapping`);
    if (!Object.keys(openapi.paths).some((pathName) => pathName.startsWith(prefix)))
      throw new Error(`${route}: mapped OpenAPI prefix ${prefix} has no endpoint`);
  }
  compare("UI route map and frontend enum", documented, mapping.keys());
}

function generatedClientCheck() {
  const temporary = mkdtempSync(path.join(tmpdir(), "mien-openapi-typescript-"));
  try {
    const generated = path.join(temporary, "openapi.d.ts");
    const result = Bun.spawnSync(
      [
        path.join(workspaceRoot, "node_modules/.bin/openapi-typescript"),
        rel("docs/contracts/openapi.yaml"),
        "-o",
        generated,
      ],
      { cwd: workspaceRoot, stdout: "pipe", stderr: "pipe" },
    );
    if (result.exitCode !== 0)
      throw new Error(
        `openapi-typescript failed (${result.exitCode}): ${result.stderr.toString()}`,
      );
    const snapshotPath = rel("docs/contracts/generated/openapi.d.ts");
    if (!statSync(snapshotPath, { throwIfNoEntry: false })?.isFile())
      throw new Error("generated OpenAPI client snapshot is missing");
    const snapshot = read("docs/contracts/generated/openapi.d.ts");
    const actual = readFileSync(generated, "utf8");
    if (snapshot !== actual)
      throw new Error("generated OpenAPI client snapshot differs; run bun run contracts:generate");

    // 运行时端点的 JSON 快照：同一份文档的另一种序列化，也拒绝漂移。
    const jsonSnapshotPath = rel("docs/contracts/generated/openapi.json");
    if (!statSync(jsonSnapshotPath, { throwIfNoEntry: false })?.isFile())
      throw new Error("generated OpenAPI JSON snapshot is missing");
    const expectedJson = `${JSON.stringify(parse(read("docs/contracts/openapi.yaml"), { uniqueKeys: true }), null, 2)}\n`;
    if (read("docs/contracts/generated/openapi.json") !== expectedJson)
      throw new Error("generated OpenAPI JSON snapshot differs; run bun run contracts:generate");
  } finally {
    rmSync(temporary, { recursive: true, force: true });
  }
}

function databaseCheck() {
  // DDL 的唯一来源是 `migrations/*.sql`。文档曾把同一份 DDL 抄了第二遍，
  // 结果三张表悄悄漂移（`proxy_engine_state` / `settings` 文档有表无，
  // `viewer_tickets` 有表文档无）。现在改为：文档只列表名与用途，
  // 由本检查比对两份清单，DDL 本体直接在迁移上执行。
  const migrationFiles = readdirSync(rel("migrations"))
    .filter((name) => name.endsWith(".sql"))
    .sort();
  if (migrationFiles.length === 0) throw new Error("migrations/ has no .sql files");

  const ledger = read("migrations", "0001_init.sql");
  if (!ledger.includes("CREATE TABLE schema_migrations"))
    throw new Error("0001_init.sql must create schema_migrations");
  if (ledger.includes("CREATE TABLE profiles") || ledger.includes("CREATE TABLE proxies"))
    throw new Error("0001_init.sql must remain ledger-only until the business migration task");

  const migrationSql = migrationFiles
    .map((name) => readFileSync(rel("migrations", name), "utf8"))
    .join("\n");
  const migrationTables = new Set(
    [...migrationSql.matchAll(/CREATE TABLE (?:IF NOT EXISTS )?(\w+)/gi)].map((m) => m[1]),
  );
  if (migrationTables.size === 0) throw new Error("migrations define no tables");

  // 文档第 2 节只允许出现表格化的表清单；任何 `CREATE TABLE` 都是被抄回来的
  // 第二份 DDL，必须立刻失败，避免再次漂移。
  const text = read("docs/DATABASE-SCHEMA.md");
  const fencedSql = [...text.matchAll(/```sql\r?\n([\s\S]*?)```/g)].map((m) => m[1]);
  if (fencedSql.some((block) => /CREATE TABLE/i.test(block)))
    throw new Error(
      "docs/DATABASE-SCHEMA.md must not embed DDL; migrations/*.sql is the single source",
    );

  const documented = new Set([...text.matchAll(/^\|\s*`(\w+)`\s*\|/gm)].map((m) => m[1]));
  const missingFromDoc = [...migrationTables].filter((name) => !documented.has(name)).sort();
  const extraInDoc = [...documented].filter((name) => !migrationTables.has(name)).sort();
  if (missingFromDoc.length || extraInDoc.length)
    throw new Error(
      `docs/DATABASE-SCHEMA.md table list is out of date (undocumented: ${missingFromDoc.join(", ") || "-"}; documented but absent: ${extraInDoc.join(", ") || "-"})`,
    );

  // 迁移串起来必须能在空库建完并通过完整性检查。
  const temporary = mkdtempSync(path.join(tmpdir(), "mien-contracts-sqlite-"));
  try {
    const ddlPath = path.join(temporary, "schema.sql");
    writeFileSync(ddlPath, `${migrationSql}\nPRAGMA foreign_key_check;\nPRAGMA integrity_check;\n`);
    const db = Bun.spawnSync(["sqlite3", "-batch", "-noheader", ":memory:"], {
      stdin: Bun.file(ddlPath),
      stdout: "pipe",
      stderr: "pipe",
    });
    const output = db.stdout.toString().trim().split(/\r?\n/).filter(Boolean);
    if (
      db.exitCode !== 0 ||
      output.at(-1) !== "ok" ||
      output.some((line) => line !== "memory" && line !== "ok")
    )
      throw new Error(
        `SQLite DDL check failed (${db.exitCode}): ${db.stderr.toString()} ${output.join("; ")}`,
      );
  } finally {
    rmSync(temporary, { recursive: true, force: true });
  }
}

function specCheck() {
  const specs = walkFiles(rel("docs/specs")).filter((file) => file.endsWith("SPEC.md"));
  if (specs.length === 0) throw new Error("docs/specs has no SPEC.md");
  const requirementOwners = new Map();
  for (const filename of specs) {
    const text = readFileSync(filename, "utf8");
    for (const match of text.matchAll(/^### (REQ-[A-Z]+-\d+)$/gm))
      requirementOwners.set(match[1], filename);
  }
  for (const filename of specs) {
    const text = readFileSync(filename, "utf8");
    if (
      !/^# .+/m.test(text) ||
      !/^## Requirements$/m.test(text) ||
      !/^## Verification$/m.test(text)
    )
      throw new Error(`${path.relative(root, filename)}: required spec sections missing`);
    const requirements = new Set(
      [...text.matchAll(/^### (REQ-[A-Z]+-\d+)$/gm)].map((match) => match[1]),
    );
    const verifications = [...text.matchAll(/^### (VER-[A-Z]+-\d+)$/gm)];
    if (requirements.size === 0 || verifications.length === 0)
      throw new Error(
        `${path.relative(root, filename)}: requirements or verifications are missing`,
      );
    const covered = new Set(
      [...text.matchAll(/^- covers: ([^\n]+)$/gm)].flatMap(
        (match) => match[1].match(/REQ-[A-Z]+-\d+/g) ?? [],
      ),
    );
    const uncovered = [...requirements].filter((requirement) => !covered.has(requirement));
    const unknown = [...covered].filter((requirement) => !requirementOwners.has(requirement));
    if (uncovered.length > 0 || unknown.length > 0)
      throw new Error(
        `${path.relative(root, filename)}: requirement coverage mismatch; uncovered=${uncovered.join(",") || "none"}; unknown=${unknown.join(",") || "none"}`,
      );
  }
  const implementations = markdownFilesUnder("docs/specs").filter((file) =>
    file.endsWith("IMPLEMENTATION.md"),
  );
  const implementationRecords = new Map();
  for (const filename of implementations) {
    const text = readFileSync(filename, "utf8");
    for (const match of text.matchAll(
      /^\| `(VER-[A-Z]+-\d+)` \| `(pending|pass|fail|blocked)` \|/gm,
    )) {
      const [, ver, status] = match;
      if (implementationRecords.has(ver))
        throw new Error(`${ver}: duplicate implementation record`);
      implementationRecords.set(ver, status);
    }
  }
  const verificationOwners = new Map();
  for (const filename of specs) {
    const text = readFileSync(filename, "utf8");
    for (const match of text.matchAll(/^### (VER-[A-Z]+-\d+)$/gm))
      verificationOwners.set(match[1], filename);
  }
  compare(
    "SPEC VER and IMPLEMENTATION VER records",
    verificationOwners.keys(),
    implementationRecords.keys(),
  );
}

function seccompCheck() {
  const provenance = json("deploy/docker/seccomp/PROVENANCE.json");
  const profile = json("deploy/docker/seccomp/chromium.json");
  const original = json("deploy/docker/seccomp/artifacts/moby-profiles-a0fa7080-default.json");
  if (
    !Array.isArray(profile.archMap) ||
    !Array.isArray(profile.syscalls) ||
    typeof profile.defaultAction !== "string"
  )
    throw new Error("chromium.json has invalid seccomp profile structure");
  if (provenance.commit !== "a0fa70805f742f7da15b367770d802ea2a86c68b")
    throw new Error("PROVENANCE.json commit is unexpected");
  if (sha256("deploy/docker/seccomp/chromium.json") !== provenance.modifiedSha256)
    throw new Error("chromium.json SHA-256 does not match PROVENANCE.json modifiedSha256");
  if (
    sha256("deploy/docker/seccomp/artifacts/moby-profiles-a0fa7080-default.json") !==
    provenance.upstreamSha256
  )
    throw new Error(
      "upstream seccomp artifact SHA-256 does not match PROVENANCE.json upstreamSha256",
    );
  if (!Array.isArray(original.syscalls) || original.defaultAction !== profile.defaultAction)
    throw new Error("seccomp baseline structure mismatch");
  const directory = rel("deploy/docker/seccomp");
  const files = walkFiles(directory)
    .map((filename) => path.relative(directory, filename).split(path.sep).join("/"))
    .sort();
  compare(
    "seccomp tracked structure",
    [
      "PROVENANCE.json",
      "artifacts/moby-profiles-a0fa7080-LICENSE.txt",
      "artifacts/moby-profiles-a0fa7080-default.json",
      "chromium.json",
    ],
    files,
  );
}

function apparmorCheck() {
  const profilePath = "deploy/docker/apparmor/mien-chromium";
  const readmePath = "deploy/docker/apparmor/README.md";
  const profile = read(profilePath);
  if (!/^profile\s+mien-chromium\b/m.test(profile))
    throw new Error("apparmor profile does not declare `profile mien-chromium`");
  for (const rule of ["mount,", "umount,", "pivot_root,", "chroot,"])
    if (!profile.includes(rule))
      throw new Error(`apparmor profile is missing the ${rule.trim()} rule`);
  const digest = sha256(profilePath);
  const readme = read(readmePath);
  if (!readme.includes(digest))
    throw new Error("apparmor README does not record the profile SHA-256");
  const directory = rel("deploy/docker/apparmor");
  const files = walkFiles(directory)
    .map((filename) => path.relative(directory, filename).split(path.sep).join("/"))
    .sort();
  compare("apparmor tracked structure", ["README.md", "mien-chromium"], files);
}

function runCheck(name, fn) {
  run(name, fn);
}
runCheck("JSON Schema compilation and fixtures", schemaCheck);
runCheck("OpenAPI parse, local refs, and lint", openapiCheck);
runCheck("Markdown relative links and anchors", markdownCheck);
runCheck("ErrorCode catalog ↔ OpenAPI ↔ events", errorCatalogCheck);
runCheck("OpenAPI x-required-scope ↔ TokenScope", scopeCheck);
runCheck("UI surfaces ↔ frontend routes ↔ OpenAPI", uiRouteCheck);
runCheck("OpenAPI generated client snapshot", generatedClientCheck);
runCheck("SQLite DDL / foreign_key_check / integrity_check", databaseCheck);
runCheck("spec_contract_check", specCheck);
runCheck("seccomp structure and provenance SHA-256", seccompCheck);
runCheck("apparmor profile structure and SHA-256", apparmorCheck);
console.log(
  `contracts: ${errors.length === 0 ? "all checks passed" : `${errors.length} check(s) failed`}`,
);
process.exitCode = errors.length === 0 ? 0 : 1;
