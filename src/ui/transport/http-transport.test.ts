import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { COMMANDS, resolvePath } from "./http-commands";
import { clearCsrfCache, createHttpTransport } from "./http-transport";

/** 用可控的 fetch 记录请求并回放响应。 */
function fetchMock(responses: Array<{ status?: number; body?: unknown; text?: string }>) {
  const calls: Array<{ url: string; init: RequestInit }> = [];
  const mock = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
    calls.push({ url: String(input), init: init ?? {} });
    const next = responses.shift() ?? { status: 200, body: {} };
    const status = next.status ?? 200;
    const text = next.text ?? (next.body === undefined ? "" : JSON.stringify(next.body));
    // 204 不能带 body，构造器会直接抛错。
    return new Response(status === 204 ? null : text, {
      status,
      headers: { "content-type": "application/json" },
    });
  });
  vi.stubGlobal("fetch", mock);
  return calls;
}

describe("resolvePath", () => {
  it("substitutes placeholders and reports which keys were consumed", () => {
    const { path, used } = resolvePath("/profiles/{id}/logs", { id: "01ABC" });
    expect(path).toBe("/profiles/01ABC/logs");
    expect([...used]).toEqual(["id"]);
  });

  it("refuses to build a path without its parameter", () => {
    expect(() => resolvePath("/profiles/{id}", {})).toThrow(/missing required path parameter/);
  });
});

describe("command table", () => {
  it("maps every HTTP-capable command to an absolute contract path", () => {
    for (const [name, route] of Object.entries(COMMANDS)) {
      expect(route.path.startsWith("/"), `${name} path`).toBe(true);
      expect(["GET", "POST", "PATCH", "DELETE"]).toContain(route.method);
    }
  });

  it("keeps a single, explicit list of desktop-only commands", () => {
    // 这些命令依赖本机文件或进程，契约里没有对等端点。把它们列全，是为了让
    // 「新增命令忘了登记」变成测试失败，而不是运行时 404。
    // `kernels_expectation` 已从这份清单移出：服务端补了
    // `GET /api/v1/kernels/expectation`，web 端不再依赖桌面 IPC 才能知道
    // 清单要求的内核版本与宿主平台。
    const desktopOnly = [
      "app_info",
      "kernel_capabilities",
      "kernel_install",
      "kernel_record_executable",
      "events_list",
    ];
    for (const name of desktopOnly) {
      expect(COMMANDS[name], `${name} must stay unregistered`).toBeUndefined();
    }
  });

  it("no longer routes anything through the placeholder IPC prefix", () => {
    for (const route of Object.values(COMMANDS)) {
      expect(route.path).not.toContain("_ipc");
    }
  });
});

describe("createHttpTransport", () => {
  beforeEach(() => clearCsrfCache());
  afterEach(() => {
    vi.unstubAllGlobals();
    clearCsrfCache();
  });

  it("sends a read as GET with query parameters and no body", async () => {
    const calls = fetchMock([{ body: { items: [], next_cursor: null } }]);
    const transport = createHttpTransport("/api/v1");
    const page = await transport.command("profiles_list", {
      filter: { limit: 24, search: "work" },
    });

    expect(page).toEqual({ items: [], next_cursor: null });
    const [request] = calls;
    expect(request).toBeDefined();
    expect(request?.init.method).toBe("GET");
    expect(request?.url).toContain("/api/v1/profiles");
    expect(request?.url).toContain("limit=24");
    expect(request?.url).toContain("q=work");
    // 空值不进 query，避免服务端把空串当成过滤条件。
    expect(request?.url).not.toContain("cursor=");
    expect(request?.init.body).toBeUndefined();
  });

  it("fetches the CSRF token once and reuses it for writes", async () => {
    const calls = fetchMock([{ body: { csrf_token: "csrf-1" } }, { status: 204 }, { status: 204 }]);
    const transport = createHttpTransport("/api/v1");

    await transport.command("profiles_archive", { id: "01ABC" });
    await transport.command("profiles_restore", { id: "01ABC" });

    // 第一次是会话读取，之后两次写请求复用同一个 token。
    expect(calls[0]?.url).toContain("/api/v1/auth/session");
    expect(calls[1]?.init.headers).toMatchObject({ "x-csrf-token": "csrf-1" });
    expect(calls[2]?.init.headers).toMatchObject({ "x-csrf-token": "csrf-1" });
    expect(calls.filter((call) => call.url.includes("/auth/session"))).toHaveLength(1);
  });

  it("does not request a CSRF token for reads", async () => {
    const calls = fetchMock([{ body: [] }]);
    const transport = createHttpTransport("/api/v1");
    await transport.command("tokens_list");
    expect(calls).toHaveLength(1);
    expect(calls[0]?.url).toContain("/api/v1/tokens");
    expect(calls[0]?.init.headers).not.toHaveProperty("x-csrf-token");
  });

  it("sends the declared body for writes and keeps path keys out of it", async () => {
    const calls = fetchMock([{ body: { csrf_token: "csrf-2" } }, { body: { id: "01ABC" } }]);
    const transport = createHttpTransport("/api/v1");
    await transport.command("profiles_update", {
      id: "01ABC",
      patch: { name: "renamed" },
    });

    const write = calls[1];
    expect(write?.init.method).toBe("PATCH");
    expect(write?.url).toContain("/api/v1/profiles/01ABC");
    expect(JSON.parse(String(write?.init.body))).toEqual({ name: "renamed" });
  });

  it("surfaces the contract error code instead of a bare status", async () => {
    const calls = fetchMock([
      { body: { csrf_token: "csrf-3" } },
      { status: 409, body: { code: "RUNTIME_CONFLICT", message: "still running" } },
    ]);
    const transport = createHttpTransport("/api/v1");

    await expect(transport.command("runtime_start", { profileId: "01ABC" })).rejects.toEqual({
      code: "RUNTIME_CONFLICT",
      message: "still running",
    });
    expect(calls[1]?.url).toContain("/api/v1/profiles/01ABC/start");
  });

  it("drops the cached token when the session was rotated", async () => {
    const calls = fetchMock([
      { body: { csrf_token: "stale" } },
      { status: 403, body: { code: "AUTH_CSRF_INVALID", message: "bad token" } },
      // 下一次写请求应当重新读取会话，而不是复用旧值。
      { body: { csrf_token: "fresh" } },
      { status: 204 },
    ]);
    const transport = createHttpTransport("/api/v1");

    await expect(transport.command("profiles_archive", { id: "01ABC" })).rejects.toMatchObject({
      code: "AUTH_CSRF_INVALID",
    });
    await transport.command("profiles_restore", { id: "01ABC" });

    const sessions = calls.filter((call) => call.url.includes("/auth/session"));
    expect(sessions).toHaveLength(2);
    expect(calls[3]?.init.headers).toMatchObject({ "x-csrf-token": "fresh" });
  });

  it("reports desktop-only commands instead of firing a doomed request", async () => {
    const calls = fetchMock([]);
    const transport = createHttpTransport("/api/v1");
    await expect(transport.command("kernel_install", { version: "1" })).rejects.toMatchObject({
      code: "COMMAND_UNSUPPORTED",
    });
    expect(calls).toHaveLength(0);
  });
});
