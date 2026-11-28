import { useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { useNavigate } from "react-router";
import { useTransport } from "../../transport/context";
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

  useEffect(() => {
    if (!transport) return;
    let active = true;
    transport
      .command<Capabilities>("kernel_capabilities")
      .then((result) => {
        if (active) setCapabilities(result);
      })
      .catch(() => {
        if (active) setCapabilitiesError(true);
      });
    return () => {
      active = false;
    };
  }, [transport]);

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
    if (!values.name.trim()) {
      setErrors({ name: t("error.nameRequired") });
      nameRef.current?.focus();
      return;
    }
    setSubmitting(true);
    setSubmitError(null);
    try {
      const result = profileId
        ? await transport?.command<Profile>("profiles_update", {
            id: profileId,
            patch: toPatch(values),
          })
        : await transport?.command<Profile>("profiles_create", { input: toCreateArgs(values) });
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
          <label className="field">
            <span>{t("label.platform")}</span>
            <select
              value={platform}
              onChange={(event) =>
                updateFingerprint(
                  "platform",
                  event.target.value as ProfileInput["fingerprint"]["platform"],
                )
              }
            >
              {platforms.map((entry) => (
                <option key={entry} value={entry}>
                  {t(`platform.${entry}`)}
                </option>
              ))}
            </select>
            <small>{t("limitNote.crossSystem")}</small>
          </label>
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
            <label className="field">
              <span>{t("label.brand")}</span>
              <select
                value={values.fingerprint.brand}
                onChange={(event) =>
                  updateFingerprint(
                    "brand",
                    event.target.value as ProfileInput["fingerprint"]["brand"],
                  )
                }
              >
                {capability.brands.map((brand) => (
                  <option key={brand}>{brand}</option>
                ))}
              </select>
            </label>
          )}
          <label className="field">
            <span>{t("label.brandVersion")}</span>
            <input
              value={values.fingerprint.brand_version}
              onChange={(event) => updateFingerprint("brand_version", event.target.value)}
            />
          </label>
          {capability && capability.hardwareConcurrency.length > 0 && (
            <label className="field">
              <span>{t("label.cores")}</span>
              <select
                value={String(values.fingerprint.hardware_concurrency)}
                onChange={(event) =>
                  updateFingerprint("hardware_concurrency", Number(event.target.value))
                }
              >
                {capability.hardwareConcurrency.map((cores) => (
                  <option key={cores} value={cores}>
                    {cores}
                  </option>
                ))}
              </select>
              <small>{t("hint.capabilitySource")}</small>
            </label>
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
            <label className="field">
              <span>{t("label.window")}</span>
              <select
                value={
                  windowDeclared
                    ? `${values.fingerprint.window.width},${values.fingerprint.window.height}`
                    : ""
                }
                onChange={(event) => {
                  const [width, height] = event.target.value.split(",").map(Number);
                  updateWindow("width", width ?? 0);
                  updateWindow("height", height ?? 0);
                }}
              >
                {!windowDeclared && (
                  <option value="">
                    {values.fingerprint.window.width}×{values.fingerprint.window.height}
                  </option>
                )}
                {windowSizes.map((size) => (
                  <option
                    key={`${size.width}x${size.height}`}
                    value={`${size.width},${size.height}`}
                  >
                    {size.width}×{size.height}
                  </option>
                ))}
              </select>
              <small>{t("limitNote.screen")}</small>
            </label>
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
 * 命令参数按 ADR-0008 用 camelCase 顶层键；`fingerprint` 内部保持契约的
 * snake_case 字段。这里显式映射，避免把 OpenAPI 的 snake_case body 直接当 IPC 参数。
 */
function toCreateArgs(values: ProfileInput) {
  return {
    name: values.name,
    fingerprint: values.fingerprint,
    mode: values.mode,
    startUrl: values.start_url || undefined,
    notes: values.notes ?? undefined,
    groupId: values.group_id || undefined,
    tags: values.tags ?? [],
    proxyId: values.proxy_id || undefined,
    // 契约 `ProfileInput.automation_api` 默认 false；不传就永远拿不到 CDP 端口，
    // 自动化 API 开关在 UI 上等于无效。
    automationApi: values.automation_api ?? false,
  };
}
