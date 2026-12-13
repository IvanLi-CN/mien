import { useCallback, useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { useNavigate } from "react-router";
import { Select } from "../../components/select";
import { useTransport } from "../../transport/context";
import type { ControlTransport } from "../../transport/types";
import type { Capabilities } from "../profiles/capabilities";
import { platformCapabilities, platformsFor, windowSizesFor } from "../profiles/capabilities";
import {
  defaultProfileInput,
  type Profile,
  type ProfileInput,
  type ProfilePatch,
  type RuntimeMode,
} from "../profiles/profile-model";

/** 运行模式的文案键；文案本身在 `i18n.ts` 的 `profiles.mode` 下。 */
const MODE_KEYS: RuntimeMode[] = ["headful", "headless", "pseudo_headful"];

/** 伪装类别 → 表单字段；只包含清单可能声明的类别。 */
const SPOOF_LABELS = ["audio", "canvas", "gpu", "font", "clientrects"] as const;
type SpoofCategory = (typeof SPOOF_LABELS)[number];

/** 契约把五个类别都声明为必填布尔，缺省即开启。 */
const SPOOF_DEFAULTS: NonNullable<ProfileInput["fingerprint"]["spoof"]> = {
  font: true,
  audio: true,
  canvas: true,
  clientrects: true,
  gpu: true,
};

/// 宿主内核平台 → 画像平台与版本。版本取自 `FingerprintSpec::fresh`
/// （`crates/mien-core/src/fingerprint/spec.rs`），两处必须一致。
type PersonaPlatform = ProfileInput["fingerprint"]["platform"];
const HOST_PERSONAS: Record<string, { platform: PersonaPlatform; version: string }> = {
  linux: { platform: "linux", version: "6.8.0" },
  macos: { platform: "macos", version: "14.5" },
  windows: { platform: "windows", version: "10.0.0" },
};

/// `linux-x86_64` / `macos-arm64` / `windows-x64` 都取第一段。
function hostPersona(hostPlatform: string): { platform: PersonaPlatform; version: string } | null {
  const key = hostPlatform.split("-")[0] ?? "";
  return HOST_PERSONAS[key] ?? null;
}

export function ProfileForm({ profile, profileId }: { profile?: Profile; profileId?: string }) {
  const { t } = useTranslation("profiles");
  const navigate = useNavigate();
  const transport = useTransport();
  const [capabilities, setCapabilities] = useState<Capabilities | null>(null);
  const [capabilitiesError, setCapabilitiesError] = useState(false);
  const [values, setValues] = useState<ProfileInput>(() => profileToInput(profile));
  const [savedValues, setSavedValues] = useState(() => JSON.stringify(values));
  const [errors, setErrors] = useState<Record<string, string>>({});
  const [submitError, setSubmitError] = useState<string | null>(null);
  const [saved, setSaved] = useState(false);
  const [submitting, setSubmitting] = useState(false);
  const nameRef = useRef<HTMLInputElement>(null);
  const dirty = JSON.stringify(values) !== savedValues;

  // PRD-FR-009：新建时默认宿主对齐画像。`defaultProfileInput` 里的 `macos` 只是
  // 占位——在 Linux 容器里直接用它启动会被 `FINGERPRINT_INVALID`（跨系统画像需
  // 显式确认）拒绝，而表单没有那个确认控件。只在用户没动过平台时覆盖。
  const applyHostPersona = useCallback(
    (hostPlatform: string | null | undefined) => {
      if (profile || !hostPlatform) return;
      const persona = hostPersona(hostPlatform);
      if (!persona) return;
      setValues((current) => {
        if (current.fingerprint.platform !== defaultProfileInput.fingerprint.platform) {
          return current;
        }
        const next: ProfileInput = {
          ...current,
          fingerprint: {
            ...current.fingerprint,
            platform: persona.platform,
            platform_version: persona.version,
          },
        };
        // 默认值不该让表单一打开就是「未保存」。
        setSavedValues(JSON.stringify(next));
        return next;
      });
    },
    [profile],
  );

  useEffect(() => {
    if (!transport) return;
    let active = true;
    transport
      .command<Capabilities>("kernel_capabilities")
      .then((result) => {
        if (!active || !result) return;
        setCapabilities(result);
        applyHostPersona(result.platform);
      })
      .catch(async () => {
        if (!active) return;
        // Web 传输层没有 `kernel_capabilities` 端点。能力清单因此不可用，
        // 但宿主平台还能从内核列表读到——画像默认值不该因为缺少清单就退回
        // 一个会在启动时被拒的跨系统占位。
        setCapabilitiesError(true);
        // 清单要的宿主平台在 `kernels_expectation` 里；`kernels_list` 只列通过
        // API 登记过的安装，容器里由 `MIEN_KERNEL_BIN` 直接挂载的内核不会出现
        // 在那里，所以先问期望值再退回安装记录。
        try {
          const expected = await transport.command<{ platform: string }>("kernels_expectation");
          if (active && expected?.platform) {
            applyHostPersona(expected.platform);
            return;
          }
        } catch {
          // 继续试安装记录。
        }
        try {
          const installs =
            await transport.command<{ platform: string; active: boolean }[]>("kernels_list");
          if (!active || !installs) return;
          const host = (installs.find((entry) => entry.active) ?? installs[0])?.platform;
          applyHostPersona(host);
        } catch {
          // 读不到就保持占位；启动时会被明确拒绝，不会静默成功。
        }
      });
    return () => {
      active = false;
    };
  }, [applyHostPersona, transport]);

  useEffect(() => {
    const handleBeforeUnload = (event: BeforeUnloadEvent) => {
      if (!dirty) return;
      event.preventDefault();
      event.returnValue = "";
    };
    window.addEventListener("beforeunload", handleBeforeUnload);
    return () => window.removeEventListener("beforeunload", handleBeforeUnload);
  }, [dirty]);

  const update = <K extends keyof ProfileInput>(key: K, value: ProfileInput[K]) => {
    setValues((current) => ({ ...current, [key]: value }));
    setErrors((current) => {
      const next = { ...current };
      delete next[key];
      return next;
    });
  };
  const updateFingerprint = <K extends keyof ProfileInput["fingerprint"]>(
    key: K,
    value: ProfileInput["fingerprint"][K],
  ) =>
    setValues((current) => ({ ...current, fingerprint: { ...current.fingerprint, [key]: value } }));
  const updateWebrtc = (disable: boolean) =>
    setValues((current) => ({
      ...current,
      fingerprint: {
        ...current.fingerprint,
        webrtc: { ...current.fingerprint.webrtc, disable_non_proxied_udp: disable },
      },
    }));
  const updateWindow = (key: "width" | "height", value: number) =>
    setValues((current) => ({
      ...current,
      fingerprint: {
        ...current.fingerprint,
        window: { ...current.fingerprint.window, [key]: value },
      },
    }));
  const updateSpoof = (category: SpoofCategory, spoofed: boolean) =>
    setValues((current) => ({
      ...current,
      fingerprint: {
        ...current.fingerprint,
        // 契约里五个开关都是必填布尔；未设置过的类别默认开启。
        spoof: { ...SPOOF_DEFAULTS, ...current.fingerprint.spoof, [category]: spoofed },
      },
    }));

  const platform = values.fingerprint.platform;
  const capability = platformCapabilities(capabilities, platform);
  const platforms = platformsFor(capabilities);
  const windowSizes = windowSizesFor(capabilities, platform);
  const manifestLoaded = capabilities !== null || capabilitiesError;
  const windowDeclared = windowSizes.some(
    (size) =>
      size.width === values.fingerprint.window.width &&
      size.height === values.fingerprint.window.height,
  );

  const submit = async (event: React.FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    if (submitting) return;
    // 创建时名称可以留空：用「档案 N」补一个，N 取当前未被占用的最小值。
    // 编辑必须保持非空——改名的档案不该因为清空而变回自动名。
    const trimmed = values.name.trim();
    if (!trimmed && profileId) {
      setErrors({ name: t("error.nameRequired") });
      nameRef.current?.focus();
      return;
    }
    setSubmitting(true);
    setSubmitError(null);
    try {
      const name = trimmed || (await nextProfileName(transport, t));
      if (!trimmed) setValues((current) => ({ ...current, name }));
      const result = profileId
        ? await transport?.command<Profile>("profiles_update", {
            id: profileId,
            patch: toPatch(values),
          })
        : await transport?.command<Profile>("profiles_create", {
            input: toCreateArgs({ ...values, name }),
          });
      if (!result) throw new Error(t("error.transportMissing"));
      setSavedValues(JSON.stringify(values));
      setSaved(true);
      // 创建后回到列表，让新档案在真实查询里出现。
      navigate(profileId ? `/profiles/${result.id}` : "/profiles");
    } catch (error) {
      setSubmitError(error instanceof Error ? error.message : t("error.saveFailed"));
    } finally {
      setSubmitting(false);
    }
  };
  const leave = () => {
    if (!dirty || window.confirm(t("error.unsavedLeave")))
      navigate(profileId ? `/profiles/${profileId}` : "/profiles");
  };

  return (
    <form className="profile-form" onSubmit={submit} noValidate>
      <div className="form-heading">
        <div>
          <p className="eyebrow">PROFILE CONFIGURATION</p>
          <h1>{profileId ? t("heading.edit") : t("heading.create")}</h1>
          <p className="form-lede">{t("hint.capabilitySource")}</p>
        </div>
        <span className={dirty ? "save-state save-state--dirty" : "save-state"}>
          {dirty ? t("state.dirty") : saved ? t("state.saved") : t("state.clean")}
        </span>
      </div>
      {submitError && (
        <p className="form-error form-error--top" role="alert">
          {submitError}
        </p>
      )}
      {saved && !dirty && (
        <p className="form-success" role="status">
          {t("state.saved")}
        </p>
      )}
      <fieldset className="form-section">
        <legend>{t("section.identity")}</legend>
        <div className="form-grid form-grid--two">
          <label className="field field--wide">
            <span>{t("field.name")}</span>
            <input
              ref={nameRef}
              aria-label={t("field.name")}
              value={values.name}
              onChange={(event) => update("name", event.target.value)}
              placeholder={t("field.namePlaceholder")}
              aria-invalid={Boolean(errors.name)}
              aria-describedby={errors.name ? "name-error" : undefined}
            />
            {errors.name && (
              <small id="name-error" className="field-error">
                {errors.name}
              </small>
            )}
          </label>
          <label className="field">
            <span>{t("field.group")}</span>
            <input
              value={values.group_id ?? ""}
              onChange={(event) => update("group_id", event.target.value || null)}
              placeholder={t("field.groupPlaceholder")}
            />
          </label>
          <label className="field field--wide">
            <span>{t("field.tags")}</span>
            <input
              value={values.tags?.join(", ") ?? ""}
              onChange={(event) =>
                update(
                  "tags",
                  event.target.value
                    .split(",")
                    .map((tag) => tag.trim())
                    .filter(Boolean),
                )
              }
              placeholder={t("field.tagsPlaceholder")}
            />
          </label>
          <label className="field field--wide">
            <span>{t("field.notes")}</span>
            <textarea
              value={values.notes ?? ""}
              onChange={(event) => update("notes", event.target.value || null)}
              rows={3}
            />
          </label>
        </div>
      </fieldset>

      <fieldset className="form-section">
        <legend>{t("section.fingerprint")}</legend>
        {!manifestLoaded && (
          <p className="form-lede" role="status">
            {t("hint.capabilityMissing")}
          </p>
        )}
        <div className="form-grid form-grid--three">
          <div className="field">
            <span>{t("label.platform")}</span>
            <Select
              ariaLabel={t("label.platform")}
              onChange={(value) =>
                updateFingerprint("platform", value as ProfileInput["fingerprint"]["platform"])
              }
              options={platforms.map((entry) => ({
                value: entry,
                label: t(`platform.${entry}`),
              }))}
              value={platform}
            />
            <small>{t("limitNote.crossSystem")}</small>
          </div>
          <label className="field">
            <span>{t("label.platformVersion")}</span>
            <input
              value={values.fingerprint.platform_version}
              onChange={(event) => updateFingerprint("platform_version", event.target.value)}
            />
          </label>
          {/* 品牌只在清单声明了候选值时才是选择器；否则内核接受参数但没有
              验证过的取值，展示成下拉框等于暗示支持。 */}
          {capability && capability.brands.length > 0 && (
            <div className="field">
              <span>{t("label.brand")}</span>
              <Select
                ariaLabel={t("label.brand")}
                onChange={(value) =>
                  updateFingerprint("brand", value as ProfileInput["fingerprint"]["brand"])
                }
                options={capability.brands.map((brand) => ({ value: brand, label: brand }))}
                value={values.fingerprint.brand}
              />
            </div>
          )}
          <label className="field">
            <span>{t("label.brandVersion")}</span>
            <input
              value={values.fingerprint.brand_version}
              onChange={(event) => updateFingerprint("brand_version", event.target.value)}
            />
          </label>
          {capability && capability.hardwareConcurrency.length > 0 && (
            <div className="field">
              <span>{t("label.cores")}</span>
              <Select
                ariaLabel={t("label.cores")}
                onChange={(value) => updateFingerprint("hardware_concurrency", Number(value))}
                options={capability.hardwareConcurrency.map((cores) => ({
                  value: String(cores),
                  label: String(cores),
                }))}
                value={String(values.fingerprint.hardware_concurrency)}
              />
              <small>{t("hint.capabilitySource")}</small>
            </div>
          )}
          <label className="field">
            <span>{t("label.languages")}</span>
            <input
              value={values.fingerprint.languages.join(", ")}
              onChange={(event) =>
                updateFingerprint(
                  "languages",
                  event.target.value
                    .split(",")
                    .map((item) => item.trim())
                    .filter(Boolean),
                )
              }
            />
          </label>
          <label className="field">
            <span>{t("label.timezone")}</span>
            <input
              value={values.fingerprint.timezone}
              onChange={(event) => updateFingerprint("timezone", event.target.value)}
            />
            <small>{t("limitNote.timezone")}</small>
          </label>
          {windowSizes.length > 0 ? (
            <div className="field">
              <span>{t("label.window")}</span>
              <Select
                ariaLabel={t("label.window")}
                onChange={(value) => {
                  const [width, height] = value.split(",").map(Number);
                  updateWindow("width", width ?? 0);
                  updateWindow("height", height ?? 0);
                }}
                options={[
                  ...(windowDeclared
                    ? []
                    : [
                        {
                          value: "",
                          label: `${values.fingerprint.window.width}×${values.fingerprint.window.height}`,
                        },
                      ]),
                  ...windowSizes.map((size) => ({
                    value: `${size.width},${size.height}`,
                    label: `${size.width}×${size.height}`,
                  })),
                ]}
                value={
                  windowDeclared
                    ? `${values.fingerprint.window.width},${values.fingerprint.window.height}`
                    : ""
                }
              />
              <small>{t("limitNote.screen")}</small>
            </div>
          ) : (
            <div className="field-note">
              <strong>{t("label.window")}</strong>
              <span className="mono">
                {values.fingerprint.window.width}×{values.fingerprint.window.height}
              </span>
              <small>{t("limitNote.screen")}</small>
            </div>
          )}
          <div className="field-note">
            <strong>Seed</strong>
            <span className="mono">{profile?.fingerprint.seed ?? "—"}</span>
            <small>{t("hint.fingerprintRo")}</small>
          </div>
        </div>
        <p className="limit-note">{t("limitNote.fonts")}</p>
        {capability && capability.spoofCategories.length > 0 && (
          <div className="spoof-picker">
            <span className="field-label">{t("label.spoof")}</span>
            {capability.spoofCategories.map((category) => {
              const known = SPOOF_LABELS.find((label) => label === category);
              if (!known) return null;
              const spoofed = values.fingerprint.spoof?.[known] ?? true;
              return (
                <label className="spoof-option" key={category}>
                  <input
                    type="checkbox"
                    checked={spoofed}
                    onChange={(event) => updateSpoof(known, event.target.checked)}
                  />
                  <span>{t(`spoof.${category}`)}</span>
                </label>
              );
            })}
            <small>{t("limitNote.spoofCategories")}</small>
            {spoofAllDisabled(values) && (
              <small className="field-error">{t("limitNote.allSpoofDisabled")}</small>
            )}
          </div>
        )}
      </fieldset>

      <fieldset className="form-section">
        <legend>{t("section.proxyRun")}</legend>
        <div className="form-grid form-grid--two">
          <label className="field">
            <span>{t("label.proxyId")}</span>
            <input
              value={values.proxy_id ?? ""}
              onChange={(event) => update("proxy_id", event.target.value || null)}
              placeholder={t("field.proxyPlaceholder")}
            />
            <small>{t("hint.proxySecret")}</small>
          </label>
          <label className="field">
            <span>{t("label.startUrl")}</span>
            <input
              type="url"
              value={values.start_url ?? ""}
              onChange={(event) => update("start_url", event.target.value)}
              placeholder="https://example.com"
            />
          </label>
          <label className="field">
            <span>{t("label.webrtc")}</span>
            <input
              type="checkbox"
              checked={values.fingerprint.webrtc.disable_non_proxied_udp}
              onChange={(event) => updateWebrtc(event.target.checked)}
            />{" "}
            <small>{t("hint.webrtc")}</small>
          </label>
          <label className="field">
            <span>{t("label.automationApi")}</span>
            <input
              type="checkbox"
              checked={values.automation_api}
              onChange={(event) => update("automation_api", event.target.checked)}
            />{" "}
            <small>{t("hint.automationPort")}</small>
          </label>
        </div>
        <div className="mode-picker">
          <span className="field-label">{t("mode.label")}</span>
          {MODE_KEYS.map((mode) => {
            const disabled =
              mode === "pseudo_headful" && capabilities?.headlessChromeUaPatch === false;
            return (
              <label
                key={mode}
                className={`mode-option${values.mode === mode ? " mode-option--selected" : ""}${
                  disabled ? " mode-option--disabled" : ""
                }`}
              >
                <input
                  type="radio"
                  name="mode"
                  value={mode}
                  checked={values.mode === mode}
                  disabled={disabled}
                  onChange={() => update("mode", mode)}
                />
                <span>
                  <strong>{t(`mode.${mode}`)}</strong>
                  <small>
                    {disabled ? t("limitNote.headlessUnsupported") : t(`mode.${mode}Hint`)}
                  </small>
                </span>
              </label>
            );
          })}
        </div>
        {values.mode === "headless" && <p className="limit-note">{t("limitNote.headless")}</p>}
        {values.mode === "pseudo_headful" && (
          <p className="limit-note">{t("limitNote.pseudoHeadful")}</p>
        )}
        <p className="limit-note">{t("limitNote.kernelDefects")}</p>
      </fieldset>
      <div className="form-actions">
        <button className="button button--quiet" type="button" onClick={leave}>
          {t("action.cancel")}
        </button>
        <button className="button button--primary" type="submit" disabled={submitting}>
          {submitting
            ? t("state.saving")
            : profileId
              ? t("action.saveProfile")
              : t("action.createProfile")}
        </button>
      </div>
      <span className="sr-only" role="status" aria-live="polite">
        {submitting ? t("state.saving") : ""}
      </span>
    </form>
  );
}

/** 清单声明的类别全部被关闭时给出降低保证前提。 */
function spoofAllDisabled(values: ProfileInput): boolean {
  const spoof = values.fingerprint.spoof;
  if (!spoof) return false;
  const declared = Object.entries(spoof).filter(([, value]) => value !== undefined);
  return declared.length > 0 && declared.every(([, value]) => value === false);
}

function profileToInput(profile?: Profile): ProfileInput {
  if (!profile) return structuredClone(defaultProfileInput);
  return {
    name: profile.name,
    group_id: profile.group_id,
    tags: profile.tags,
    notes: profile.notes,
    fingerprint: {
      ...profile.fingerprint,
      window: { ...profile.fingerprint.window },
      languages: [...profile.fingerprint.languages],
      spoof: profile.fingerprint.spoof ? { ...profile.fingerprint.spoof } : undefined,
    },
    proxy_id: profile.proxy_id,
    mode: profile.mode,
    automation_api: profile.automation_api ?? false,
    start_url: profile.start_url ?? "",
  };
}
function toPatch(values: ProfileInput): ProfilePatch {
  const { name, group_id, tags, notes, fingerprint, proxy_id, mode, automation_api, start_url } =
    values;
  return { name, group_id, tags, notes, fingerprint, proxy_id, mode, automation_api, start_url };
}

/**
 * 创建与更新都直接发送契约 `ProfileInput` 的 snake_case 请求体：桌面 IPC 与 HTTP
 * 用同一份形状，两个宿主都会拒绝未声明字段，顶层 `window` 因此不会被静默忽略
 * （`VER-PROFILE-014`）；窗口只在 `fingerprint.window` 里。
 */
/// 创建时留空名称的补位：取列表里没被占用的最小 `N`。
///
/// 名称在契约里可重复（唯一的是 `id`），所以这里只避开完全相同的文本，不做更严格
/// 的去重。列表按页返回，继续翻到没有下一页为止，否则第 25 个档案之后会反复生成
/// 同一个名字。查询失败时退回 `1`：自动名撞名比创建失败更容易收拾。
async function nextProfileName(
  transport: ControlTransport | null,
  t: (key: string, options?: Record<string, unknown>) => string,
): Promise<string> {
  const taken = new Set<string>();
  let cursor: string | null = null;
  try {
    for (let page = 0; page < 50; page += 1) {
      const result: { items: Profile[]; nextCursor?: string | null } | null | undefined =
        await transport?.command<{ items: Profile[]; nextCursor?: string | null }>(
          "profiles_list",
          { limit: 200, cursor: cursor ?? undefined },
        );
      if (!result) break;
      for (const item of result.items) taken.add(item.name);
      cursor = result.nextCursor ?? null;
      if (!cursor) break;
    }
  } catch {
    return t("error.autoName", { n: 1 });
  }
  for (let n = 1; n <= taken.size + 1; n += 1) {
    const candidate = t("error.autoName", { n });
    if (!taken.has(candidate)) return candidate;
  }
  return t("error.autoName", { n: taken.size + 1 });
}

function toCreateArgs(values: ProfileInput) {
  return {
    name: values.name,
    fingerprint: values.fingerprint,
    mode: values.mode,
    start_url: values.start_url || undefined,
    notes: values.notes ?? undefined,
    group_id: values.group_id || undefined,
    tags: values.tags ?? [],
    proxy_id: values.proxy_id || undefined,
    // 契约 `ProfileInput.automation_api` 默认 false；不传就永远拿不到 CDP 端口，
    // 自动化 API 开关在 UI 上等于无效。
    automation_api: values.automation_api ?? false,
  };
}
