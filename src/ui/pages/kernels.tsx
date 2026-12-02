import { useCallback, useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { useTransport } from "../transport/context";
import type { Capabilities } from "./profiles/capabilities";
import { commandErrorText } from "./profiles/profile-card";

/** 清单声明的内核期望值；UI 用它说明“该装什么”，不自行猜测版本。 */
type Expectation = {
  version: string;
  platform: string;
  assetSha256: string;
};

/** 已登记的安装记录；`binarySha256` 为空表示只登记了资产、还没解包。 */
type KernelInstall = {
  version: string;
  platform: string;
  path: string;
  assetSha256: string;
  binarySha256?: string | null;
  active: boolean;
  installedAt: string;
};

export function KernelsPage() {
  const { t } = useTranslation("kernels");
  const transport = useTransport();
  const [expectation, setExpectation] = useState<Expectation | null>(null);
  const [capabilities, setCapabilities] = useState<Capabilities | null>(null);
  const [installs, setInstalls] = useState<KernelInstall[]>([]);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [executable, setExecutable] = useState("");
  const [assetSha256, setAssetSha256] = useState("");
  /** 待确认切换的版本；非空时显示确认对话框。 */
  const [pendingVersion, setPendingVersion] = useState<string | null>(null);

  const reload = useCallback(async () => {
    if (!transport) return;
    setLoading(true);
    setError(null);
    try {
      const [expected, listed, caps] = await Promise.all([
        transport.command<Expectation>("kernels_expectation"),
        transport.command<KernelInstall[]>("kernels_list"),
        transport.command<Capabilities>("kernel_capabilities"),
      ]);
      setExpectation(expected);
      setInstalls(listed);
      setCapabilities(caps);
      setAssetSha256((current) => current || expected.assetSha256);
    } catch (failure) {
      setError(commandErrorText(failure, t("error.load")));
    } finally {
      setLoading(false);
    }
  }, [transport, t]);

  useEffect(() => {
    void reload();
  }, [reload]);

  /** 登记安装：写入资产摘要，解包后需要再记录可执行文件摘要才能启动。 */
  const install = async () => {
    if (!transport || !expectation || busy) return;
    setBusy(true);
    setError(null);
    setNotice(null);
    try {
      const installed = await transport.command<KernelInstall>("kernel_install", {
        version: expectation.version,
        executable,
        assetSha256,
      });
      setNotice(t("install.success", { version: installed.version }));
      await reload();
    } catch (failure) {
      setError(commandErrorText(failure, t("error.install")));
    } finally {
      setBusy(false);
    }
  };

  /** 记录解包后可执行文件的摘要；运行期校验只认这个值。 */
  const recordExecutable = async (version: string) => {
    if (!transport || busy) return;
    setBusy(true);
    setError(null);
    setNotice(null);
    try {
      await transport.command<KernelInstall>("kernel_record_executable", {
        version,
        executable,
      });
      setNotice(t("record.success", { version }));
      await reload();
    } catch (failure) {
      setError(commandErrorText(failure, t("error.record")));
    } finally {
      setBusy(false);
    }
  };

  /**
   * 切换新档案默认内核。
   *
   * 契约规定它只影响"新档案默认值"，所以确认文案必须说清两件事：已有档案
   * 仍绑定旧版本，需要逐个 `migrate-kernel`；运行中的共享引擎连接池会被重置。
   */
  const confirmActivate = async () => {
    if (!transport || !pendingVersion || busy) return;
    const version = pendingVersion;
    setBusy(true);
    setError(null);
    setNotice(null);
    try {
      await transport.command<KernelInstall>("kernel_activate", { version });
      setNotice(t("activate.success", { version }));
      setPendingVersion(null);
      await reload();
    } catch (failure) {
      setError(commandErrorText(failure, t("error.activate")));
    } finally {
      setBusy(false);
    }
  };

  return (
    <section className="flex flex-col gap-4">
      <header className="flex flex-col gap-1">
        <h1 className="font-medium text-lg">{t("title")}</h1>
        <p className="text-muted text-sm">{t("hint")}</p>
      </header>

      {expectation && (
        <div className="rounded border border-border p-4 text-sm">
          <div className="text-muted text-xs">{t("expected.label")}</div>
          <dl className="mt-2 grid grid-cols-[auto_1fr] gap-x-4 gap-y-1">
            <dt className="text-muted">{t("expected.version")}</dt>
            <dd className="font-mono">{expectation.version}</dd>
            <dt className="text-muted">{t("expected.platform")}</dt>
            <dd className="font-mono">{expectation.platform}</dd>
            <dt className="text-muted">{t("expected.asset")}</dt>
            <dd className="break-all font-mono text-xs">{expectation.assetSha256}</dd>
          </dl>
        </div>
      )}

      {capabilities && (
        <div className="flex flex-col gap-2 rounded border border-border p-4 text-sm">
          <div className="text-muted text-xs">{t("capabilities.label")}</div>
          <dl className="mt-1 grid grid-cols-[auto_1fr] gap-x-4 gap-y-1">
            <dt className="text-muted">{t("capabilities.uaPatch")}</dt>
            <dd className="font-mono">{capabilities.headlessChromeUaPatch ? t("yes") : t("no")}</dd>
            <dt className="text-muted">{t("capabilities.flags")}</dt>
            <dd className="font-mono">{capabilities.flags?.length ?? 0}</dd>
            <dt className="text-muted">{t("capabilities.issues")}</dt>
            <dd className="font-mono">
              {capabilities.knownIssues.length ? capabilities.knownIssues.join(" ") : t("none")}
            </dd>
            {capabilities.engine && (
              <>
                <dt className="text-muted">{t("capabilities.engine")}</dt>
                <dd className="font-mono">
                  {capabilities.engine.engine} {capabilities.engine.version}
                </dd>
                <dt className="text-muted">{t("capabilities.license")}</dt>
                <dd className="font-mono">{capabilities.engine.license}</dd>
                <dt className="text-muted">{t("capabilities.source")}</dt>
                <dd className="break-all font-mono text-xs">{capabilities.engine.sourceUrl}</dd>
              </>
            )}
          </dl>
          {capabilities.flags?.length > 0 && (
            <ul className="mt-1 flex flex-col gap-1 text-xs">
              {capabilities.flags.map((flag) => (
                <li className="break-all font-mono" key={flag.name}>
                  {flag.name}
                  {flag.valueType ? `: ${flag.valueType}` : ""}
                  {flag.description ? ` — ${flag.description}` : ""}
                </li>
              ))}
            </ul>
          )}
        </div>
      )}

      <div className="flex flex-col gap-2 rounded border border-border p-4">
        <label className="flex flex-col gap-1 text-sm">
          <span className="text-muted">{t("form.executable")}</span>
          <input
            className="rounded border border-border px-2 py-1 font-mono text-xs"
            onChange={(event) => setExecutable(event.target.value)}
            placeholder={t("form.executablePlaceholder")}
            value={executable}
          />
        </label>
        <label className="flex flex-col gap-1 text-sm">
          <span className="text-muted">{t("form.asset")}</span>
          <input
            className="rounded border border-border px-2 py-1 font-mono text-xs"
            onChange={(event) => setAssetSha256(event.target.value)}
            value={assetSha256}
          />
        </label>
        <div className="flex items-center gap-3">
          <button
            className="rounded bg-accent px-3 py-1 text-sm"
            disabled={busy || !expectation || executable.trim() === ""}
            onClick={() => void install()}
            type="button"
          >
            {busy ? t("form.working") : t("form.install")}
          </button>
          <span className="text-muted text-xs">{t("form.assetHint")}</span>
        </div>
      </div>

      {notice && <p className="text-sm text-success">{notice}</p>}
      {error && <p className="text-sm text-error">{error}</p>}

      <section className="flex flex-col gap-2">
        <h2 className="font-medium">{t("list.title")}</h2>
        {loading && <p className="text-muted text-sm">{t("list.loading")}</p>}
        {!loading && installs.length === 0 && (
          <p className="text-muted text-sm">{t("list.empty")}</p>
        )}
        <ul className="flex flex-col gap-2">
          {installs.map((install) => {
            const signed = Boolean(install.binarySha256);
            return (
              <li
                className="flex flex-col gap-1 rounded border border-border p-3 text-sm"
                key={`${install.version}-${install.platform}`}
              >
                <div className="flex items-center gap-2">
                  <span className="font-mono">{install.version}</span>
                  <span className="text-muted text-xs">{install.platform}</span>
                  {install.active && (
                    <span className="rounded bg-accent px-2 py-0.5 text-xs">
                      {t("list.active")}
                    </span>
                  )}
                  <span className="text-muted text-xs">
                    {signed ? t("list.ready") : t("list.unsigned")}
                  </span>
                </div>
                <div className="break-all font-mono text-muted text-xs">{install.path}</div>
                <div className="flex flex-wrap items-center gap-2">
                  {!signed && (
                    <button
                      className="self-start rounded border border-border px-2 py-1 text-xs"
                      disabled={busy}
                      onClick={() => void recordExecutable(install.version)}
                      type="button"
                    >
                      {t("list.recordDigest")}
                    </button>
                  )}
                  {!install.active && (
                    <button
                      className="self-start rounded border border-border px-2 py-1 text-xs"
                      disabled={busy}
                      onClick={() => setPendingVersion(install.version)}
                      type="button"
                    >
                      {t("list.makeDefault")}
                    </button>
                  )}
                </div>
              </li>
            );
          })}
        </ul>
      </section>

      {pendingVersion && (
        <div
          aria-labelledby="kernel-activate-title"
          aria-modal="true"
          className="flex flex-col gap-3 rounded border border-border bg-surface p-4"
          role="dialog"
        >
          <h2 className="font-medium" id="kernel-activate-title">
            {t("activate.title")}
          </h2>
          <p className="text-sm">{t("activate.body", { version: pendingVersion })}</p>
          {/* 两条边界必须同时可见：已有档案不动，连接池会被重置。 */}
          <p className="text-muted text-xs">{t("activate.bindings")}</p>
          <p className="text-muted text-xs">{t("activate.pool")}</p>
          <div className="flex items-center gap-2">
            <button
              className="rounded bg-accent px-3 py-1 text-sm"
              disabled={busy}
              onClick={() => void confirmActivate()}
              type="button"
            >
              {busy ? t("form.working") : t("activate.confirm")}
            </button>
            <button
              className="rounded border border-border px-3 py-1 text-sm"
              disabled={busy}
              onClick={() => setPendingVersion(null)}
              type="button"
            >
              {t("activate.cancel")}
            </button>
          </div>
        </div>
      )}
    </section>
  );
}
