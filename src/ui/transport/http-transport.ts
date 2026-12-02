/**
 * 服务端适配器：同源 `fetch` + CSRF（`REQ-API-006`）。
 *
 * 命令名由 `http-commands.ts` 翻译成契约端点；这里只负责三件事：
 * 1. 从 `GET /api/v1/auth/session` 取 CSRF Token 并缓存，
 * 2. 按契约方法/路径/query/body 发请求，
 * 3. 把错误统一成 `{code, message}`，让 `commandErrorText` 能显示稳定错误码。
 *
 * 响应形状在不同端点之间并不一致（档案是 snake_case，运行时是 camelCase），
 * 这是既有事实；本层不改写字段名，由调用方按各自类型解析。
 */

import { COMMANDS, resolvePath } from "./http-commands";
import { type ControlTransport, EVENT_CHANNEL } from "./types";

/** 契约 `Error`；`commandErrorText` 读 `code` 与 `message`。 */
export type HttpCommandError = { code: string; message: string };

let cachedCsrf: string | null = null;

async function csrfToken(baseUrl: string): Promise<string | null> {
  if (cachedCsrf) return cachedCsrf;
  const response = await fetch(`${baseUrl}/auth/session`, {
    credentials: "same-origin",
    headers: { accept: "application/json" },
  });
  // 未登录时没有 CSRF；让写请求自己去撞 401，比在这里猜更诚实。
  if (!response.ok) return null;
  const session = (await response.json()) as { csrf_token?: string };
  cachedCsrf = session.csrf_token ?? null;
  return cachedCsrf;
}

/** 会话变化后缓存必须失效，否则写请求会一直 403。 */
export function clearCsrfCache(): void {
  cachedCsrf = null;
}

async function failure(response: Response, name: string): Promise<HttpCommandError> {
  // 契约错误体是 `{code, message, request_id, retryable}`；非 JSON 时退回状态码。
  const text = await response.text();
  try {
    const parsed = JSON.parse(text) as { code?: string; message?: string };
    if (parsed.code) {
      return { code: parsed.code, message: parsed.message ?? parsed.code };
    }
  } catch {
    // 落到下面的状态码分支。
  }
  return { code: `HTTP_${response.status}`, message: `${name} failed: ${response.status}` };
}

export function createHttpTransport(baseUrl: string): ControlTransport {
  return {
    command: async <T>(name: string, args?: unknown) => {
      const route = COMMANDS[name];
      if (!route) {
        // 未登记的命令在服务端没有对应端点：立刻失败，而不是打到 404 再猜。
        throw {
          code: "COMMAND_UNSUPPORTED",
          message: `${name} has no HTTP endpoint; it is desktop-only`,
        } satisfies HttpCommandError;
      }
      const input = (args ?? {}) as Record<string, unknown>;
      const { path } = resolvePath(route.path, input);
      const url = new URL(`${baseUrl}${path}`, location.origin);
      for (const [key, value] of Object.entries(route.query?.(input) ?? {})) {
        if (value !== undefined && value !== null && value !== "") {
          url.searchParams.set(key, String(value));
        }
      }

      const headers: Record<string, string> = { accept: "application/json" };
      const body = route.body?.(input);
      if (body !== undefined) headers["content-type"] = "application/json";
      if (route.method !== "GET") {
        const token = await csrfToken(baseUrl);
        if (token) headers["x-csrf-token"] = token;
      }

      const response = await fetch(url, {
        method: route.method,
        credentials: "same-origin",
        headers,
        body: body === undefined ? undefined : JSON.stringify(body),
      });
      if (!response.ok) {
        const error = await failure(response, name);
        // 会话过期或被换掉时，缓存的 token 已无效；下次写请求重新取。
        if (response.status === 401 || error.code === "AUTH_CSRF_INVALID") {
          clearCsrfCache();
        }
        throw error;
      }
      // 204/空响应没有 JSON 体。
      if (response.status === 204) return undefined as T;
      const text = await response.text();
      return (text === "" ? undefined : JSON.parse(text)) as T;
    },
    subscribe: async (handler) => {
      const socket = new WebSocket(
        `${location.origin.replace(/^http/, "ws")}${EVENT_CHANNEL.slice(1)}`,
      );
      socket.addEventListener("message", (message) => handler(JSON.parse(message.data as string)));
      return () => socket.close();
    },
  };
}
