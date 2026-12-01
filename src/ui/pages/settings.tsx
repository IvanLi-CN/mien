import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { useTransport } from "../transport/context";
import { commandErrorText } from "./profiles/profile-card";

type AppInfo = { name: string; version: string; schemaVersion: number };

type NetworkControl = {
  dohMode: string;
  webRtcPolicy: string;
  ipv6Policy: string;
  [key: string]: string;
};

type Capabilities = {
  kernelVersion: string;
  platform: string;
  sandboxKind: string;
  headlessChromeUaPatch: boolean;
  limitations: string[];
  knownIssues: string[];
  seedDerived: string[];
  networkControls: NetworkControl;
};

/** 只读事实清单：这一页不提供编辑，只回答"当前运行时被保护到什么程度"。 */
function Fact({ label, value }: { label: string; value: string }) {
  return (
    <div className="fact">
      <dt>{label}</dt>
      <dd className="mono">{value}</dd>
    </div>
  );
}

export function SettingsPage() {
  const { t } = useTranslation("settings");
  const transport = useTransport();
  const [info, setInfo] = useState<AppInfo | null>(null);
  const [caps, setCaps] = useState<Capabilities | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [loading, setLoading] = useState(true);
  const [reloadKey, setReloadKey] = useState(0);

  useEffect(() => {
    void reloadKey;
    if (!transport) return;
    let active = true;
    setLoading(true);
    setError(null);
    Promise.all([
      transport.command<AppInfo>("app_info"),
      transport.command<Capabilities>("kernel_capabilities"),
    ])
      .then(([nextInfo, nextCaps]) => {
        if (!active) return;
        setInfo(nextInfo);
        setCaps(nextCaps);
      })
      .finally(() => {
        if (active) setLoading(false);
      })
      .catch((failure) => {
        if (active) setError(commandErrorText(failure, t("error.load")));
      });
    return () => {
      active = false;
    };
  }, [transport, t, reloadKey]);

  return (
    <section className="settings-page">
      <header className="command-bar">
        <div>
          <p className="eyebrow">RUNTIME / FACTS</p>
          <h1>{t("title")}</h1>
          <p className="profiles-subtitle">{t("lede")}</p>
        </div>
      </header>

      {loading && <p className="text-muted text-sm">{t("loading")}</p>}
      {error && (
        <div>
          <p className="list-error" role="alert">
            {error}
          </p>
          <button
            className="button button--quiet"
            type="button"
            onClick={() => setReloadKey((value) => value + 1)}
          >
            {t("retry")}
          </button>
        </div>
      )}

      {info && (
        <article className="settings-panel">
          <h2>{t("app.title")}</h2>
          <dl className="fact-list">
            <Fact label={t("app.name")} value={info.name} />
            <Fact label={t("app.version")} value={info.version} />
            <Fact label={t("app.schema")} value={String(info.schemaVersion)} />
          </dl>
        </article>
      )}

      {caps && (
        <>
          <article className="settings-panel">
            <h2>{t("kernel.title")}</h2>
            <dl className="fact-list">
              <Fact label={t("kernel.version")} value={caps.kernelVersion} />
              <Fact label={t("kernel.platform")} value={caps.platform} />
              <Fact label={t("kernel.sandbox")} value={caps.sandboxKind} />
              <Fact
                label={t("kernel.uaPatch")}
                value={caps.headlessChromeUaPatch ? t("yes") : t("no")}
              />
            </dl>
          </article>

          <article className="settings-panel">
            <h2>{t("network.title")}</h2>
            <p className="settings-note">{t("network.note")}</p>
            <dl className="fact-list">
              {Object.entries(caps.networkControls).map(([key, value]) => (
                <Fact
                  key={key}
                  label={t(`network.${key}`, { defaultValue: key })}
                  value={String(value)}
                />
              ))}
            </dl>
          </article>

          <article className="settings-panel">
            <h2>{t("limits.title")}</h2>
            <p className="settings-note">{t("limits.note")}</p>
            {caps.limitations.length > 0 ? (
              <ul className="settings-list">
                {caps.limitations.map((item) => (
                  <li key={item}>{item}</li>
                ))}
              </ul>
            ) : (
              <p className="empty-note">{t("limits.empty")}</p>
            )}
            {caps.knownIssues.length > 0 && (
              <p className="settings-meta mono">
                {t("limits.issues")}: {caps.knownIssues.join(" ")}
              </p>
            )}
          </article>
        </>
      )}
    </section>
  );
}
