import { useCallback, useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { Select } from "../components/select";
import { useTransport } from "../transport/context";
import { commandErrorText } from "./profiles/profile-card";

/** 与 `ProxyKind::ALL` 同序；顺序即界面里的选项顺序。 */
const KINDS = [
  "http",
  "https",
  "socks5",
  "vless",
  "vmess",
  "shadowsocks",
  "trojan",
  "hysteria2",
  "wireguard",
] as const;
type ProxyKind = (typeof KINDS)[number];

/** 每种协议在 `build_outbound` 里必填的凭据键；为空表示无需凭据。 */
const CREDENTIAL_FIELDS: Record<ProxyKind, string[]> = {
  http: [],
  https: [],
  socks5: [],
  vless: ["id"],
  vmess: ["id"],
  shadowsocks: ["password"],
  trojan: ["password"],
  hysteria2: ["auth"],
  wireguard: [],
};

type ProxyView = {
  id: string;
  name: string;
  kind: ProxyKind;
  server: string;
  port: number;
  options: Record<string, unknown>;
  credentialSet: boolean;
  credentialFields: string[];
  lastCheck: { ok?: boolean; latencyMs?: number; message?: string } | null;
  createdAt: string;
  updatedAt: string;
};

type Draft = {
  id: string | null;
  name: string;
  kind: ProxyKind;
  server: string;
  port: string;
  credentials: Record<string, string>;
};

const emptyDraft = (): Draft => ({
  id: null,
  name: "",
  kind: "socks5",
  server: "",
  port: "",
  credentials: {},
});

/** 一行摘要：类型 + 地址；凭据从不回显，只说明是否存在。 */
function ProxyRow({
  proxy,
  onEdit,
  onDelete,
  onCheck,
  busy,
}: {
  proxy: ProxyView;
  onEdit: () => void;
  onDelete: () => void;
  onCheck: () => void;
  busy: boolean;
}) {
  const { t } = useTranslation("proxies");
  const check = proxy.lastCheck;
  return (
    <li className="proxy-row">
      <div className="proxy-row__main">
        <div className="proxy-row__title">
          <span className="proxy-row__kind">{proxy.kind}</span>
          <span className="proxy-row__name">{proxy.name}</span>
        </div>
        <div className="proxy-row__server mono">
          {proxy.server}:{proxy.port}
        </div>
        <div className="proxy-row__meta">
          <span>
            {proxy.credentialSet
              ? t("row.credentials", { fields: proxy.credentialFields.join(", ") })
              : t("row.noCredentials")}
          </span>
          {check?.ok === true && (
            <span className="proxy-row__ok">
              {t("row.reachable", { latency: check.latencyMs ?? 0 })}
            </span>
          )}
          {check?.ok === false && (
            <span className="proxy-row__fail">{check.message ?? t("row.unreachable")}</span>
          )}
        </div>
      </div>
      <div className="proxy-row__actions">
        <button className="button button--quiet" disabled={busy} onClick={onCheck} type="button">
          {t("row.test")}
        </button>
        <button className="button button--quiet" disabled={busy} onClick={onEdit} type="button">
          {t("row.edit")}
        </button>
        <button className="button button--danger" disabled={busy} onClick={onDelete} type="button">
          {t("row.delete")}
        </button>
      </div>
    </li>
  );
}

export function ProxiesPage() {
  const { t } = useTranslation("proxies");
  const transport = useTransport();
  const [proxies, setProxies] = useState<ProxyView[]>([]);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const [draft, setDraft] = useState<Draft | null>(null);
  const [saving, setSaving] = useState(false);
  const [busyId, setBusyId] = useState<string | null>(null);
  const [link, setLink] = useState("");

  const reload = useCallback(async () => {
    if (!transport) return;
    setLoading(true);
    try {
      const page = await transport.command<{ items: ProxyView[] }>("proxies_list", {});
      setProxies(page.items);
      setError(null);
    } catch (failure) {
      setError(commandErrorText(failure, t("error.load")));
    } finally {
      setLoading(false);
    }
  }, [transport, t]);

  useEffect(() => {
    void reload();
  }, [reload]);

  const save = async () => {
    if (!transport || !draft || saving) return;
    const port = Number(draft.port);
    if (!Number.isInteger(port) || port < 1 || port > 65535) {
      setError(t("error.port"));
      return;
    }
    setSaving(true);
    setError(null);
    setNotice(null);
    try {
      const credentials = Object.fromEntries(
        Object.entries(draft.credentials).filter(([, value]) => value !== ""),
      );
      if (draft.id === null) {
        await transport.command<ProxyView>("proxies_create", {
          input: {
            name: draft.name,
            kind: draft.kind,
            server: draft.server,
            port,
            options: {},
            credentials,
          },
        });
        setNotice(t("saved.created", { name: draft.name }));
      } else {
        await transport.command<ProxyView>("proxies_update", {
          id: draft.id,
          patch: {
            name: draft.name,
            kind: draft.kind,
            server: draft.server,
            port,
            ...(Object.keys(credentials).length > 0 ? { credentials } : {}),
          },
        });
        setNotice(t("saved.updated", { name: draft.name }));
      }
      setDraft(null);
      await reload();
    } catch (failure) {
      setError(commandErrorText(failure, t("error.save")));
    } finally {
      setSaving(false);
    }
  };

  /**
   * 分享链接导入：后端只解析出草稿（`UI-011`），这里把字段填进表单，
   * 用户确认后才走 `proxies_create`。凭据值不回传，因此留空让用户补。
   */
  const importLink = async () => {
    if (!transport || link.trim() === "") return;
    setError(null);
    setNotice(null);
    try {
      const draft = await transport.command<{
        name: string;
        kind: ProxyKind;
        server: string;
        port: number;
        credential_fields: string[];
      }>("proxies_import_link", { link: link.trim() });
      setDraft({
        id: null,
        name: draft.name,
        kind: draft.kind,
        server: draft.server,
        port: String(draft.port),
        credentials: Object.fromEntries(
          (draft.credential_fields ?? []).map((field) => [field, ""]),
        ),
      });
      setLink("");
      setNotice(t("saved.imported", { name: draft.name }));
    } catch (failure) {
      setError(commandErrorText(failure, t("error.import")));
    }
  };

  const remove = async (proxy: ProxyView) => {
    if (!transport) return;
    setBusyId(proxy.id);
    setError(null);
    try {
      await transport.command<null>("proxies_delete", { id: proxy.id });
      setNotice(t("saved.deleted", { name: proxy.name }));
      await reload();
    } catch (failure) {
      setError(commandErrorText(failure, t("error.delete")));
    } finally {
      setBusyId(null);
    }
  };

  const check = async (proxy: ProxyView) => {
    if (!transport) return;
    setBusyId(proxy.id);
    setError(null);
    try {
      await transport.command("proxies_check", { id: proxy.id });
      await reload();
    } catch (failure) {
      setError(commandErrorText(failure, t("error.check")));
    } finally {
      setBusyId(null);
    }
  };

  const fields = draft ? CREDENTIAL_FIELDS[draft.kind] : [];

  return (
    <section className="proxies-page">
      <header className="command-bar">
        <div>
          <p className="eyebrow">EGRESS / PROXY LIBRARY</p>
          <h1>{t("title")}</h1>
          <p className="profiles-subtitle">{t("lede")}</p>
        </div>
        <div className="command-actions">
          <button
            className="button button--primary"
            onClick={() => setDraft(emptyDraft())}
            type="button"
          >
            {t("action.create")}
          </button>
        </div>
      </header>

      <div className="proxy-import">
        <label className="field">
          <span>{t("import.label")}</span>
          <input
            onChange={(event) => setLink(event.target.value)}
            placeholder="vless://… / vmess://… / trojan://…"
            value={link}
          />
        </label>
        <button className="button" onClick={() => void importLink()} type="button">
          {t("import.action")}
        </button>
      </div>

      {notice && (
        <p className="list-notice" role="status">
          {notice}
        </p>
      )}
      {error && (
        <p className="list-error" role="alert">
          {error}
        </p>
      )}

      {draft && (
        <form
          className="proxy-form"
          onSubmit={(event) => {
            event.preventDefault();
            void save();
          }}
        >
          <h2>{draft.id === null ? t("form.create") : t("form.edit")}</h2>
          <div className="form-grid form-grid--three">
            <label className="field">
              <span>{t("form.name")}</span>
              <input
                onChange={(event) => setDraft({ ...draft, name: event.target.value })}
                required
                value={draft.name}
              />
            </label>
            <div className="field">
              <span>{t("form.kind")}</span>
              <Select
                ariaLabel={t("form.kind")}
                onChange={(value) =>
                  setDraft({ ...draft, kind: value as ProxyKind, credentials: {} })
                }
                options={KINDS.map((kind) => ({ value: kind, label: kind }))}
                value={draft.kind}
              />
            </div>
            <label className="field">
              <span>{t("form.server")}</span>
              <input
                onChange={(event) => setDraft({ ...draft, server: event.target.value })}
                placeholder="node.example"
                required
                value={draft.server}
              />
            </label>
            <label className="field">
              <span>{t("form.port")}</span>
              <input
                inputMode="numeric"
                onChange={(event) => setDraft({ ...draft, port: event.target.value })}
                placeholder="443"
                required
                value={draft.port}
              />
            </label>
            {fields.map((field) => (
              <label className="field" key={field}>
                <span>{t(`form.credential.${field}`)}</span>
                <input
                  onChange={(event) =>
                    setDraft({
                      ...draft,
                      credentials: { ...draft.credentials, [field]: event.target.value },
                    })
                  }
                  required
                  type="password"
                  value={draft.credentials[field] ?? ""}
                />
              </label>
            ))}
          </div>
          <div className="form-actions">
            <button className="button" onClick={() => setDraft(null)} type="button">
              {t("form.cancel")}
            </button>
            <button className="button button--primary" disabled={saving} type="submit">
              {saving ? t("form.saving") : t("form.save")}
            </button>
          </div>
        </form>
      )}

      <section className="section-heading">
        <h2>{t("list.title")}</h2>
        <span className="mono">{t("list.count", { count: proxies.length })}</span>
      </section>

      {loading && <p className="text-muted text-sm">{t("list.loading")}</p>}
      {!loading && proxies.length === 0 && <p className="empty-note">{t("list.empty")}</p>}
      <ul className="proxy-list">
        {proxies.map((proxy) => (
          <ProxyRow
            busy={busyId === proxy.id}
            key={proxy.id}
            onCheck={() => void check(proxy)}
            onDelete={() => void remove(proxy)}
            onEdit={() =>
              setDraft({
                id: proxy.id,
                name: proxy.name,
                kind: proxy.kind,
                server: proxy.server,
                port: String(proxy.port),
                credentials: {},
              })
            }
            proxy={proxy}
          />
        ))}
      </ul>
    </section>
  );
}
