/**
 * 命令名 → 契约端点的映射表（`docs/contracts/openapi.yaml`）。
 *
 * 桌面端由 Tauri IPC 直接调用同名命令；服务端只有 HTTP，因此必须有人把 UI 用的
 * `<domain>_<action>` 翻译成「方法 + 路径 + query + body」。这张表是唯一的事实源：
 * 新增命令时若忘了登记，`command()` 会立刻抛错，而不是静默打到 404。
 *
 * 路径模板用 `{name}` 占位，取值来自 args 的同名字段；解析后该字段不再进入
 * query 或 body，避免重复。
 */

export type CommandRoute = {
  method: "GET" | "POST" | "PATCH" | "DELETE";
  /** 契约路径，含可选的 `{param}` 占位。 */
  path: string;
  /** 从 args 里取 query 参数；返回 `undefined` 的值被丢弃。 */
  query?: (args: Record<string, unknown>) => Record<string, unknown>;
  /** 从 args 里取请求体；返回 `undefined` 表示无 body。 */
  body?: (args: Record<string, unknown>) => unknown;
};

const id = (args: Record<string, unknown>, key: string): string => {
  const value = args[key];
  if (typeof value !== "string" || value === "") {
    throw new Error(`missing required path parameter: ${key}`);
  }
  return value;
};

/** `filter` 是 UI 侧的驼峰对象，契约 query 用同名驼峰键。 */
function profileQuery(args: Record<string, unknown>) {
  const filter = (args.filter ?? {}) as Record<string, unknown>;
  return {
    limit: filter.limit,
    cursor: filter.cursor,
    q: filter.search,
    group_id: filter.group,
    tag: filter.tag,
    status: filter.status,
    state: filter.runtimeState,
  };
}

function auditQuery(args: Record<string, unknown>) {
  const filter = (args.filter ?? {}) as Record<string, unknown>;
  return {
    event_type: filter.event_type,
    profile_id: filter.profile_id,
    action: filter.action,
    from: filter.from,
    to: filter.to,
    cursor: args.cursor,
    limit: args.limit,
  };
}

export const COMMANDS: Record<string, CommandRoute> = {
  deployment_settings: { method: "GET", path: "/settings" },

  // 内核目录（UI-012）
  kernels_list: { method: "GET", path: "/kernels" },
  kernels_expectation: { method: "GET", path: "/kernels/expectation" },
  kernel_activate: {
    method: "POST",
    path: "/kernels/{version}/activate",
    body: (args) => {
      id(args, "version");
      return undefined;
    },
  },

  // 审计与事件
  audit_events: { method: "GET", path: "/audit/events", query: auditQuery },

  // Token（UI-017）
  tokens_list: { method: "GET", path: "/tokens" },
  tokens_create: {
    method: "POST",
    path: "/tokens",
    body: (args) => ({ name: args.name, scopes: args.scopes }),
  },
  tokens_revoke: { method: "DELETE", path: "/tokens/{tokenId}" },

  // 档案
  profiles_list: { method: "GET", path: "/profiles", query: profileQuery },
  profiles_get: { method: "GET", path: "/profiles/{id}" },
  profiles_create: { method: "POST", path: "/profiles", body: (args) => args.input },
  profiles_update: {
    method: "PATCH",
    path: "/profiles/{id}",
    body: (args) => args.patch,
  },
  profiles_delete: { method: "DELETE", path: "/profiles/{id}" },
  profiles_archive: { method: "POST", path: "/profiles/{id}/archive" },
  profiles_restore: { method: "POST", path: "/profiles/{id}/restore" },
  profiles_duplicate: {
    method: "POST",
    path: "/profiles/{id}/duplicate",
    body: (args) => ({ copy_fingerprint: args.copyFingerprint }),
  },
  profile_logs: {
    method: "GET",
    path: "/profiles/{profileId}/logs",
    query: (args) => ({ limit: args.limit }),
  },

  // 运行时
  runtime_status: { method: "GET", path: "/profiles/{profileId}/runtime" },
  runtime_start: { method: "POST", path: "/profiles/{profileId}/start" },
  runtime_stop: { method: "POST", path: "/profiles/{profileId}/stop" },

  // 代理
  proxies_list: { method: "GET", path: "/proxies" },
  proxies_create: { method: "POST", path: "/proxies", body: (args) => args.input },
  proxies_update: {
    method: "PATCH",
    path: "/proxies/{id}",
    body: (args) => args.patch,
  },
  proxies_delete: { method: "DELETE", path: "/proxies/{id}" },
  proxies_check: { method: "POST", path: "/proxies/{id}/check" },
};

/**
 * 把 `{param}` 占位替换成 args 里的值，并返回剩余 args。
 *
 * 不复制没有用到的键到 body：契约 DTO 普遍 `additionalProperties: false`，
 * 多余字段会被 422 拒绝。
 */
export function resolvePath(
  template: string,
  args: Record<string, unknown>,
): { path: string; used: Set<string> } {
  const used = new Set<string>();
  const path = template.replace(/\{([^}]+)\}/g, (_, key: string) => {
    used.add(key);
    return encodeURIComponent(id(args, key));
  });
  return { path, used };
}
