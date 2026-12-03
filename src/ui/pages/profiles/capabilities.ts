/**
 * 内核能力清单（`kernel_capabilities` 命令）的 UI 侧形状。
 *
 * PRD-FR-012：表单只渲染这里声明的开关与取值。清单里没有的维度就是内核接受
 * 但无效果的维度，必须整块不显示，而不是显示一个禁用控件——禁用控件仍然在
 * 暗示"以后可以打开"。
 */

export type WindowSize = { width: number; height: number };

export type PlatformCapabilities = {
  platform: string;
  brands: string[];
  hardwareConcurrency: number[];
  windowSizes: WindowSize[];
  /** 清单确认有目标效果的 `disable-spoofing` 类别。 */
  spoofCategories: string[];
};

export type NetworkControls = {
  dohMode: string;
  ipv6Mode: string;
};

export type Capabilities = {
  kernelVersion: string;
  platform: string;
  sandboxKind: string;
  headlessChromeUaPatch: boolean;
  limitations: string[];
  knownIssues: string[];
  seedDerived: string[];
  /**
   * `REQ-FP-016` 的三类归因。UI 只能把这些当作事实来源，不能自己另判一遍：
   * 宿主绑定字段不得宣传成"随画像变化"，也不得计入跨种子差异率。
   */
  traitClasses: {
    explicit: string[];
    derived: string[];
    hostBound: string[];
    mustBeHostBound: string[];
    seedDifferenceKeys: string[];
  };
  networkControls: NetworkControls;
  platforms: PlatformCapabilities[];
  /** 清单声明的启动 flag；`UI-012` 要求原样展示。 */
  flags: { name: string; valueType: string; description: string }[];
  /** 钉住引擎的许可与来源；清单不可解析时缺省。 */
  engine?: { engine: string; version: string; license: string; sourceUrl: string };
};

/** 档案生命周期筛选；`null` 表示不限。 */
export type LifecycleFilter = "active" | "archived" | "deleted" | null;

/** 运行状态筛选；`null` 表示不限。 */
export type RuntimeFilter =
  | "starting"
  | "running"
  | "stopping"
  | "stopped"
  | "crashed"
  | "failed"
  | null;

/** 列表筛选状态；只包含用户显式选择的维度。 */
export type ProfileFilters = {
  search: string;
  group: string;
  tag: string;
  status: LifecycleFilter;
  runtimeState: RuntimeFilter;
};

export const emptyFilters: ProfileFilters = {
  search: "",
  group: "",
  tag: "",
  status: "active",
  runtimeState: null,
};

/** 是否至少设置了一个筛选维度；默认生命周期不算"筛选中"。 */
export function filtersActive(filters: ProfileFilters): boolean {
  return (
    filters.search.trim() !== "" ||
    filters.group.trim() !== "" ||
    filters.tag.trim() !== "" ||
    filters.runtimeState !== null ||
    filters.status !== "active"
  );
}

/** 命令参数：只发送非空维度，避免把空串当成筛选条件。 */
export function filterArgs(filters: ProfileFilters, limit: number, cursor?: string | null) {
  return {
    filter: {
      limit,
      cursor: cursor ?? undefined,
      search: filters.search.trim() || undefined,
      group: filters.group.trim() || undefined,
      tag: filters.tag.trim() || undefined,
      status: filters.status ?? undefined,
      runtimeState: filters.runtimeState ?? undefined,
    },
  };
}

/**
 * 当前平台目录里可用的窗口尺寸；清单缺失时返回空数组，调用方应当隐藏尺寸
 * 选择器而不是回落到硬编码列表。
 */
export function windowSizesFor(capabilities: Capabilities | null, platform: string): WindowSize[] {
  return capabilities?.platforms.find((entry) => entry.platform === platform)?.windowSizes ?? [];
}

export function platformCapabilities(
  capabilities: Capabilities | null,
  platform: string,
): PlatformCapabilities | null {
  if (!capabilities) return null;
  return capabilities.platforms.find((entry) => entry.platform === platform) ?? null;
}

/**
 * 内核声明的平台；清单只为宿主平台提供取值时表单必须收敛到这些平台。
 * 未加载到清单时返回全部三平台，避免表单在加载窗口内闪成空白。
 */
export const ALL_PLATFORMS = ["macos", "windows", "linux"] as const;

export function platformsFor(capabilities: Capabilities | null): string[] {
  if (!capabilities) return [...ALL_PLATFORMS];
  const declared = capabilities.platforms
    .filter((entry) => entry.brands.length > 0)
    .map((entry) => entry.platform);
  return declared.length > 0 ? declared : [...ALL_PLATFORMS];
}
