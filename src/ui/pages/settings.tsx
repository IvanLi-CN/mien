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

/** 部署形状；只有服务端会带 `limits` 与端口。 */
type Deployment = {
  /** 契约 `DeploymentSettings` 用 snake_case（HTTP JSON 形状）。 */
  host_kind: "server" | "desktop";
  viewer_enabled?: boolean;
  local_http_port?: number | null;
  limits?: { max_concurrent_runs: number; max_body_bytes: number; viewer_ttl_seconds: number };
};

/** 契约 `Token`：明文只在创建响应出现，列表只有前缀。 */
type Token = {
  id: string;
  name: string;
  prefix: string | null;
  scopes: string[];
  created_at: string;
  last_used_at: string | null;
  revoked_at: string | null;
};

/** 创建响应：`token` 是唯一一次明文。 */
type IssuedToken = Token & { token: string };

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

/**
 * 服务端 Token 管理（`UI-017`）。
 *
 * 明文只在创建后显示一次，所以创建成功后立刻放在面板顶部，并明确告知「只显示
 * 一次」；撤销后把 `revoked_at` 落到本地行，避免再拉一次列表。
 */
function TokenPanel({
  tokens,
  issued,
  name,
  onName,
  onCreated,
  onCancel,
  onRevoked,
  onError,
}: {
  tokens: Token[];
  issued: IssuedToken | null;
  name: string;
  onName: (value: string) => void;
  onCreated: (token: IssuedToken) => void;
  onCancel: () => void;
  onRevoked: (id: string) => void;
  onError: (message: string) => void;
}) {
  const { t } = useTranslation("settings");
  const transport = useTransport();
  const [busy, setBusy] = useState(false);

  const create = async () => {
    if (!transport || busy || name.trim() === "") return;
    setBusy(true);
    onError("");
    try {
      // 最小权限：Token 只应拿到读取所需 scope，不在这里给全量。
      const created = await transport.command<IssuedToken>("tokens_create", {
        name: name.trim(),
        scopes: ["profiles.read"],
      });
      onCreated(created);
    } catch (failure) {
      onError(commandErrorText(failure, t("error.tokens")));
    } finally {
      setBusy(false);
    }
  };

  const revoke = async (id: string) => {
    if (!transport || busy) return;
    setBusy(true);
    onError("");
    try {
      await transport.command<void>("tokens_revoke", { tokenId: id });
      onRevoked(id);
    } catch (failure) {
      onError(commandErrorText(failure, t("error.tokens")));
    } finally {
      setBusy(false);
    }
  };

  return (
    <article className="settings-panel">
      <h2>{t("tokens.title")}</h2>
      <p className="settings-note">{t("tokens.note")}</p>

      {issued && (
        <div className="settings-once">
          <p>{t("tokens.once")}</p>
          <code className="mono">{issued.token}</code>
          <button className="button button--quiet" onClick={onCancel} type="button">
            {t("tokens.cancel")}
          </button>
        </div>
      )}

      <div className="settings-token-form">
        <label>
          <span className="text-muted text-xs">{t("tokens.name")}</span>
          <input
            onChange={(event) => onName(event.target.value)}
            placeholder={t("tokens.namePlaceholder")}
            type="text"
            value={name}
          />
        </label>
        <button
          className="button"
          disabled={busy || name.trim() === ""}
          onClick={() => void create()}
          type="button"
        >
          {t("tokens.submit")}
        </button>
      </div>

      {tokens.length === 0 ? (
        <p className="empty-note">{t("tokens.empty")}</p>
      ) : (
        <ul className="settings-list">
          {tokens.map((token) => (
            <li className="settings-token" key={token.id}>
              <span className="mono">{token.name}</span>
              <span className="text-muted mono text-xs">{token.prefix ?? "—"}</span>
              {token.revoked_at ? (
                <span className="text-muted text-xs">{t("tokens.revoked")}</span>
              ) : (
                <button
                  className="button button--quiet text-xs"
                  disabled={busy}
                  onClick={() => void revoke(token.id)}
                  type="button"
                >
                  {t("tokens.revoke")}
                </button>
              )}
            </li>
          ))}
        </ul>
      )}
    </article>
  );
}

export function SettingsPage() {
  const { t } = useTranslation("settings");
  const transport = useTransport();
  const [info, setInfo] = useState<AppInfo | null>(null);
  const [caps, setCaps] = useState<Capabilities | null>(null);
  const [deployment, setDeployment] = useState<Deployment | null>(null);
  const [tokens, setTokens] = useState<Token[]>([]);
  const [issued, setIssued] = useState<IssuedToken | null>(null);
  const [tokenName, setTokenName] = useState("");
  const [tokenError, setTokenError] = useState<string | null>(null);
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
      transport.command<Deployment>("deployment_settings"),
    ])
      .then(([nextInfo, nextCaps, nextDeployment]) => {
        if (!active) return;
        setInfo(nextInfo);
        setCaps(nextCaps);
        setDeployment(nextDeployment);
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

  // Token 列表只在服务端存在；桌面端没有 token store，也没有 HTTP 面。
  useEffect(() => {
    if (!transport || deployment?.host_kind !== "server") return;
    let active = true;
    transport
      .command<Token[]>("tokens_list")
      .then((listed) => {
        if (active) setTokens(listed);
      })
      .catch((failure) => {
        if (active) setTokenError(commandErrorText(failure, t("error.tokens")));
      });
    return () => {
      active = false;
    };
  }, [transport, t, deployment?.host_kind]);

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
      {tokenError && (
        <p className="list-error" role="alert">
          {tokenError}
        </p>
      )}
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

          {deployment?.host_kind === "server" && (
            <TokenPanel
              issued={issued}
              name={tokenName}
              onCancel={() => setIssued(null)}
              onCreated={(created) => {
                setIssued(created);
                setTokenName("");
                setTokens((current) => [created, ...current]);
              }}
              onName={setTokenName}
              onRevoked={(id) =>
                setTokens((current) =>
                  current.map((entry) =>
                    entry.id === id ? { ...entry, revoked_at: new Date().toISOString() } : entry,
                  ),
                )
              }
              onError={setTokenError}
              tokens={tokens}
            />
          )}

          {/* 服务端专属：桌面端没有 HTTP 面，也就没有这些限制可谈。 */}
          {deployment?.host_kind === "server" && deployment.limits && (
            <article className="settings-panel">
              <h2>{t("deployment.title")}</h2>
              <p className="settings-note">{t("deployment.note")}</p>
              {!deployment.viewer_enabled && (
                <p className="settings-meta">{t("deployment.viewerOff")}</p>
              )}
              <dl className="fact-list">
                <Fact
                  label={t("deployment.viewer")}
                  value={deployment.viewer_enabled ? t("yes") : t("no")}
                />
                <Fact
                  label={t("deployment.port")}
                  value={String(deployment.local_http_port ?? "—")}
                />
                <Fact
                  label={t("deployment.concurrent")}
                  value={String(deployment.limits.max_concurrent_runs)}
                />
                <Fact
                  label={t("deployment.body")}
                  value={String(deployment.limits.max_body_bytes)}
                />
                <Fact
                  label={t("deployment.viewerTtl")}
                  value={String(deployment.limits.viewer_ttl_seconds)}
                />
              </dl>
            </article>
          )}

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
