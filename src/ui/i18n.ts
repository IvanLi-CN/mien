/**
 * i18next 单例：资源内联，因此同步初始化（`initImmediate: false`、不启用 Suspense），
 * 组件首帧即可取到文案。
 */
import i18n from "i18next";
import { initReactI18next } from "react-i18next";

/** 命名空间按域拆分；骨架只有 `common`，文案随后续 surface 迁入 `locales/`。 */
export const namespaces = ["common", "profiles"] as const;

/** 中英双语基准文案。 */
export const resources = {
  "zh-CN": {
    common: {
      appName: "Mien",
      nav: {
        profiles: "档案",
        proxies: "代理",
        kernels: "内核",
        activity: "活动",
        settings: "设置",
      },
      pages: {
        profiles: "档案",
        profile_new: "创建档案",
        profile_detail: "档案详情",
        profile_edit: "编辑档案",
        proxies: "代理库",
        kernels: "内核与引擎",
        activity: "活动与审计",
        settings: "设置",
        not_found: "页面不存在",
        back: "回到档案",
      },
      hints: {
        profiles: "列表、Space 工作区与运行控制后续接入。",
        profile_new: "预设、指纹、代理与运行模式表单在纵向切片中实现。",
        profile_detail: "详情、运行时、日志与限制提示后续接入。",
        profile_edit: "指纹、代理、启动地址与导出后续接入。",
        proxies: "代理创建、检查与分享链接导入在 T9-C 接入。",
        kernels: "能力清单与 active 切换依赖 T4 spike 结论。",
        activity: "事件流与审计查询在事件契约冻结后接入。",
        settings: "本地设置；服务端 Token 与查看器配置随控制面落地。",
        skeleton: "骨架占位",
      },
      language: { label: "语言", "zh-CN": "简体中文", en: "English" },
    },
    profiles: {
      section: {
        identity: "基本身份",
        fingerprint: "指纹与宿主限制",
        proxyRun: "代理与运行",
      },
      label: {
        platform: "平台",
        platformVersion: "平台版本",
        brand: "浏览器品牌",
        cores: "核心数",
        languages: "语言",
        timezone: "时区",
        windowWidth: "窗口宽度",
        windowHeight: "窗口高度",
        proxyId: "代理 ID",
        startUrl: "启动地址",
        automationApi: "CDP 自动化",
      },
      hint: {
        fingerprintRo: "只读；字体、插件面和屏幕字段受宿主约束。",
        proxySecret: "凭据不会回显；仅显示已设置状态。",
        automationPort: "启用后暴露自动化端口。",
      },
      list: {
        title: "档案",
        subtitle: "隔离浏览环境的可见状态与验证证据。",
        emptyRunning: "没有正在运行的会话",
        emptyRunningHint: "启动档案后，代理线路、延迟、runtime 与 isolation 会在这里持续可见。",
        emptyTitle: "还没有档案",
        emptyHint: "创建第一个隔离浏览档案，开始建立可验证的环境。",
        create: "创建档案",
        action: { start: "启动", stop: "停止", busy: "处理中…" },
      },
      runtime: {
        state: {
          starting: "启动中",
          running: "运行中",
          stopping: "停止中",
          stopped: "已停止",
          crashed: "已崩溃",
          failed: "启动失败",
        },
        label: "状态：",
        direct: "直连",
        proxied: "代理",
        configured: "已配置",
        startFailed: "启动失败",
        stopFailed: "停止失败",
        isolationDeclared: "启动声明",
        directReduced: "直连 / 降低保证",
      },
      detail: {
        profile: "档案",
        proxy: "代理",
        kernel: "内核",
        limits: "限制",
        runtime: "运行时",
        noLimits: "无额外限制",
      },
      heading: { edit: "编辑档案", create: "创建档案" },
      isolation: { enforced: "沙箱已生效", unsandboxed: "无沙箱", unknown: "未确认" },
      state: { dirty: "未保存", clean: "已保存", saving: "保存中…" },
      field: {
        name: "名称",
        namePlaceholder: "例如 Growth",
        group: "分组",
        groupPlaceholder: "创建后由服务端生成",
        tags: "标签",
        tagsPlaceholder: "用逗号分隔",
        proxy: "代理",
        proxyPlaceholder: "留空表示直连",
        notes: "备注",
        startUrl: "启动页",
        automationApi: "自动化 API",
        automationApiHint: "开启后运行中的内核暴露 CDP 调试端口。",
      },
      mode: {
        label: "运行模式",
        headful: "有头",
        headfulHint: "正常窗口；桌面使用宿主窗口，服务端使用 Xvfb。",
        headless: "无头",
        headlessHint: "Chromium headless；降低保证，不承诺 UA 结果。",
        pseudo_headful: "伪有头",
        pseudo_headfulHint: "仅 UA 伪装，不是有头等价；其他 Headless 特征保留。",
      },
      action: { save: "保存", cancel: "取消", saveProfile: "保存档案", createProfile: "创建档案" },
      error: {
        nameRequired: "请输入档案名称",
        transportMissing: "传输层未装配",
        saveFailed: "保存失败，请稍后重试",
        unsavedLeave: "有未保存的更改，确定离开吗？",
      },
    },
  },
  en: {
    common: {
      appName: "Mien",
      nav: {
        profiles: "Profiles",
        proxies: "Proxies",
        kernels: "Kernels",
        activity: "Activity",
        settings: "Settings",
      },
      pages: {
        profiles: "Profiles",
        profile_new: "New profile",
        profile_detail: "Profile",
        profile_edit: "Edit profile",
        proxies: "Proxies",
        kernels: "Kernels and engines",
        activity: "Activity and audit",
        settings: "Settings",
        not_found: "Page not found",
        back: "Back to profiles",
      },
      hints: {
        profiles: "List, Space workspace and runtime control land later.",
        profile_new: "Preset, fingerprint, proxy and run-mode forms land in the vertical slice.",
        profile_detail: "Details, runtime, logs and limit hints land later.",
        profile_edit: "Fingerprint, proxy, start URL and export land later.",
        proxies: "Proxy create, check and share-link import land with T9-C.",
        kernels: "Capability lists and activation wait on the T4 spike.",
        activity: "Event stream and audit queries wait on the event contract freeze.",
        settings: "Local settings; server tokens and viewer config follow the control plane.",
        skeleton: "Skeleton placeholder",
      },
      language: { label: "Language", "zh-CN": "简体中文", en: "English" },
    },
    profiles: {
      section: {
        identity: "Identity",
        fingerprint: "Fingerprint and host limits",
        proxyRun: "Proxy and runtime",
      },
      label: {
        platform: "Platform",
        platformVersion: "Platform version",
        brand: "Browser brand",
        cores: "Cores",
        languages: "Languages",
        timezone: "Timezone",
        windowWidth: "Window width",
        windowHeight: "Window height",
        proxyId: "Proxy ID",
        startUrl: "Start URL",
        automationApi: "CDP automation",
      },
      hint: {
        fingerprintRo: "Read only; fonts, plugins and screen fields follow the host.",
        proxySecret: "Credentials are never echoed; only whether they are set.",
        automationPort: "Exposes the automation port when enabled.",
      },
      list: {
        title: "Profiles",
        subtitle: "Visible state and verification evidence for isolated browsing environments.",
        emptyRunning: "No running session",
        emptyRunningHint:
          "Start a profile and its proxy route, latency, runtime and isolation appear here.",
        emptyTitle: "No profiles yet",
        emptyHint:
          "Create the first isolated browsing profile to start building verifiable environments.",
        create: "New profile",
        action: { start: "Start", stop: "Stop", busy: "Working…" },
      },
      runtime: {
        state: {
          starting: "Starting",
          running: "Running",
          stopping: "Stopping",
          stopped: "Stopped",
          crashed: "Crashed",
          failed: "Failed to start",
        },
        label: "State:",
        direct: "Direct",
        proxied: "Proxied",
        configured: "Configured",
        startFailed: "Start failed",
        stopFailed: "Stop failed",
        isolationDeclared: "Declared at launch",
        directReduced: "Direct / reduced assurance",
      },
      detail: {
        profile: "Profile",
        proxy: "Proxy",
        kernel: "Kernel",
        limits: "Limits",
        runtime: "Runtime",
        noLimits: "No extra limits",
      },
      heading: { edit: "Edit profile", create: "New profile" },
      isolation: {
        enforced: "Sandbox enforced",
        unsandboxed: "No sandbox",
        unknown: "Unconfirmed",
      },
      state: { dirty: "Unsaved", clean: "Saved", saving: "Saving…" },
      field: {
        name: "Name",
        namePlaceholder: "e.g. Growth",
        group: "Group",
        groupPlaceholder: "Created by the server after saving",
        tags: "Tags",
        tagsPlaceholder: "Comma separated",
        proxy: "Proxy",
        proxyPlaceholder: "Leave empty for direct mode",
        notes: "Notes",
        startUrl: "Start page",
        automationApi: "Automation API",
        automationApiHint: "Exposes the CDP debugging port while running.",
      },
      mode: {
        label: "Run mode",
        headful: "Headful",
        headfulHint: "A real window; the host window on desktop, Xvfb on the server.",
        headless: "Headless",
        headlessHint: "Chromium headless; reduced assurance, UA results are not promised.",
        pseudo_headful: "Pseudo-headful",
        pseudo_headfulHint:
          "UA spoofing only, not equivalent to headful; other headless traits remain.",
      },
      action: {
        save: "Save",
        cancel: "Cancel",
        saveProfile: "Save profile",
        createProfile: "Create profile",
      },
      error: {
        nameRequired: "Enter a profile name",
        transportMissing: "The transport layer is not wired",
        saveFailed: "Saving failed; try again shortly",
        unsavedLeave: "There are unsaved changes. Leave anyway?",
      },
    },
  },
};

/**
 * 首帧就使用上次选择的语言，避免先渲染中文再切英文的闪烁。存储不可用时
 * 回落到中文。
 */
function initialLanguage(): string {
  try {
    const stored = globalThis.localStorage?.getItem("mien.language");
    if (stored === "zh-CN" || stored === "en") return stored;
  } catch {
    // 隐私模式下读取会抛错，用默认值即可。
  }
  return "zh-CN";
}

void i18n.use(initReactI18next).init({
  lng: initialLanguage(),
  fallbackLng: "zh-CN",
  supportedLngs: ["zh-CN", "en"],
  ns: namespaces,
  defaultNS: "common",
  initImmediate: false,
  react: { useSuspense: false },
  interpolation: { escapeValue: false },
  resources,
});

export default i18n;
