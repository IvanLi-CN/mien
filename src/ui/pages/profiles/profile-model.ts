import type { components } from "../../../../docs/contracts/generated/openapi";

export type Profile = components["schemas"]["Profile"];
export type ProfileInput = components["schemas"]["ProfileInput"];
export type ProfilePatch = components["schemas"]["ProfilePatch"];
export type RuntimeState = components["schemas"]["RuntimeState"];
export type RuntimeMode = components["schemas"]["RuntimeMode"];
export type Isolation = components["schemas"]["Isolation"];

/** `runtime_status` / `runtime_stop` 的返回载荷。 */
export type RuntimeStatus = {
  state: RuntimeState;
  isolation: Isolation;
  pid?: number;
  cdpPort?: number;
  proxyPort?: number;
  errorCode?: string;
};

/** `runtime_start` 的返回载荷；`disclosures` 是必须呈现的降低保证说明。 */
export type RuntimeStart = RuntimeStatus & {
  runtimeId: string;
  reducedAssurance: boolean;
  disclosures: string[];
};

/**
 * 运行时状态的文案键前缀；真实文案在 `i18n.ts` 的 `profiles.state` 下。
 * 数据层不携带文案，否则切换语言时要重新构造整张表。
 */
export const runtimeStateKeys: Record<RuntimeState, string> = {
  starting: "runtime.state.starting",
  running: "runtime.state.running",
  stopping: "runtime.state.stopping",
  stopped: "runtime.state.stopped",
  crashed: "runtime.state.crashed",
  failed: "runtime.state.failed",
};

export const runtimeStateClasses: Record<RuntimeState, string> = {
  starting: "profile-status profile-status--starting",
  running: "profile-status profile-status--running",
  stopping: "profile-status profile-status--stopping",
  stopped: "profile-status profile-status--stopped",
  crashed: "profile-status profile-status--crashed",
  failed: "profile-status profile-status--failed",
};

export const modeKeys: Record<RuntimeMode, string> = {
  headful: "mode.headful",
  headless: "mode.headless",
  pseudo_headful: "mode.pseudo_headful",
};

export const isolationKeys: Record<Isolation, string> = {
  enforced: "isolation.enforced",
  unsandboxed: "isolation.unsandboxed",
  unknown: "isolation.unknown",
};

export const defaultProfileInput: ProfileInput = {
  name: "",
  group_id: null,
  tags: [],
  notes: null,
  fingerprint: {
    schema_version: 1,
    platform: "macos",
    platform_version: "14.5",
    brand: "Edge",
    brand_version: "148.0.0.0",
    // Pinned manifest 只声明 12；其他取值会在准入阶段被拒绝。
    hardware_concurrency: 12,
    languages: ["en-US", "en"],
    timezone: "America/Los_Angeles",
    window: { width: 1440, height: 900 },
    webrtc: { disable_non_proxied_udp: true },
    network: { doh_mode: "disabled", ipv6_mode: "block" },
  },
  proxy_id: null,
  mode: "headful",
  automation_api: false,
  start_url: "",
};

export function profileState(profile: Profile): RuntimeState {
  return profile.runtime?.state ?? "stopped";
}

export function proofTone(value: "verified" | "warning" | "failed" | "neutral" | "unknown") {
  return `proof-segment proof-segment--${value}`;
}
