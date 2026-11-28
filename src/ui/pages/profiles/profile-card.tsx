import { useCallback, useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { Link } from "react-router";
import { useTransport } from "../../transport/context";
import type { ControlTransport } from "../../transport/types";
import type { Capabilities, PlatformCapabilities } from "./capabilities";
import { platformCapabilities } from "./capabilities";
import type { Profile, RuntimeStart, RuntimeStatus } from "./profile-model";
import {
  isolationKeys,
  modeKeys,
  profileState,
  proofTone,
  runtimeStateClasses,
  runtimeStateKeys,
} from "./profile-model";

export function ProfileStatus({ state }: { state: keyof typeof runtimeStateKeys }) {
  const { t } = useTranslation("profiles");
  return (
    <span className={runtimeStateClasses[state]}>
      <span className="sr-only">{t("runtime.label")}</span>
      <span className="profile-status__dot" aria-hidden="true" />
      {t(runtimeStateKeys[state])}
    </span>
  );
}
export function IsolationProof({ isolation }: { isolation: Profile["isolation"] }) {
  const { t } = useTranslation("profiles");
  const tone =
    isolation === "enforced" ? "verified" : isolation === "unsandboxed" ? "warning" : "unknown";
  return (
    <span className={proofTone(tone)} title={t(isolationKeys[isolation])}>
      <span className="proof-segment__mark" aria-hidden="true">
        {isolation === "unknown" ? "?" : ""}
      </span>
      <span>IS · {t(isolationKeys[isolation])}</span>
    </span>
  );
}
export function ProofStrip({
  profile,
  state,
  isolation,
}: {
  profile: Profile;
  state: keyof typeof runtimeStateKeys;
  isolation: Profile["isolation"];
}) {
  const { t } = useTranslation("profiles");
  const runtimeTone =
    state === "running"
      ? "verified"
      : state === "crashed" || state === "failed"
        ? "failed"
        : "neutral";
  const proxyTone = profile.direct ? "warning" : "verified";
  return (
    <div className="proof-strip">
      <span className={proofTone("verified")}>
        <span className="proof-segment__mark" aria-hidden="true" />
        FP · 指纹
      </span>
      <span className={proofTone(proxyTone)}>
        <span className="proof-segment__mark" aria-hidden="true" />
        PX · {profile.direct ? t("runtime.direct") : t("runtime.proxied")}
      </span>
      <span className={proofTone(runtimeTone)}>
        <span className="proof-segment__mark" aria-hidden="true" />
        RT · {t(runtimeStateKeys[state])}
      </span>
      <IsolationProof isolation={isolation} />
    </div>
  );
}

/** 命令失败是 `{ code, message }`；其他形状回退到通用文案。 */
export function commandErrorText(error: unknown, fallback: string): string {
  if (error && typeof error === "object") {
    const payload = error as { code?: unknown; message?: unknown };
    if (typeof payload.code === "string") {
      return typeof payload.message === "string" && payload.message
        ? `${payload.code}：${payload.message}`
        : payload.code;
    }
  }
  return fallback;
}

export function ProfileCard({
  profile,
  capabilities = null,
  onChanged,
  onNotice,
  showDelete = true,
}: {
  profile: Profile;
  capabilities?: Capabilities | null;
  onChanged?: () => void | Promise<void>;
  onNotice?: (message: string | null) => void;
  showDelete?: boolean;
}) {
  const { t } = useTranslation("profiles");
  const transport = useTransport();
  const [status, setStatus] = useState<RuntimeStatus | null>(null);
  const [disclosures, setDisclosures] = useState<string[]>([]);
  const [pending, setPending] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [confirming, setConfirming] = useState(false);
  const [deleting, setDeleting] = useState(false);
  const [deleted, setDeleted] = useState(false);
  const [deleteError, setDeleteError] = useState<string | null>(null);

  const refresh = useCallback(
    async (active: () => boolean = () => true) => {
      if (!transport) return;
      try {
        const result = await transport.command<RuntimeStatus>("runtime_status", {
          profileId: profile.id,
        });
        if (active()) setStatus(result);
      } catch {
        // 状态读取失败不阻断卡片；保留已知状态并让启动/停止按钮继续可用。
      }
    },
    [transport, profile.id],
  );

  useEffect(() => {
    let active = true;
    void refresh(() => active);
    return () => {
      active = false;
    };
  }, [refresh]);

  const state = status?.state ?? profileState(profile);
  const isolation = status?.isolation ?? profile.isolation;
  const running = state === "running";
  const busy = pending || state === "starting" || state === "stopping";
  const archived = profile.status === "archived";
  const deletedRow = profile.status === "deleted";
  const canStart = !archived && !deletedRow;
  const capability = platformCapabilities(capabilities, profile.fingerprint.platform);

  const start = async () => {
    if (!transport || pending) return;
    setPending(true);
    setError(null);
    try {
      const result = await transport.command<RuntimeStart>("runtime_start", {
        profileId: profile.id,
      });
      setStatus({
        state: result.state,
        isolation: result.isolation,
        proxyPort: result.proxyPort,
        cdpPort: result.cdpPort,
      } as RuntimeStatus);
      setDisclosures(result.disclosures ?? []);
    } catch (failure) {
      setError(commandErrorText(failure, t("runtime.startFailed")));
      await refresh();
    } finally {
      setPending(false);
    }
  };
  const stop = async () => {
    if (!transport || pending) return;
    setPending(true);
    setError(null);
    try {
      const result = await transport.command<RuntimeStatus>("runtime_stop", {
        profileId: profile.id,
      });
      setStatus(result);
      setDisclosures([]);
    } catch (failure) {
      setError(commandErrorText(failure, t("runtime.stopFailed")));
      await refresh();
    } finally {
      setPending(false);
    }
  };
  const restore = async () => {
    if (!transport || pending) return;
    setPending(true);
    setDeleteError(null);
    try {
      await transport.command<Profile>("profiles_restore", { id: profile.id });
      onNotice?.(t("delete.restored", { name: profile.name }));
      await onChanged?.();
    } catch (failure) {
      setDeleteError(commandErrorText(failure, t("error.loadFailed")));
    } finally {
      setPending(false);
    }
  };
  const confirmDelete = async () => {
    if (!transport || deleting) return;
    setDeleting(true);
    setDeleteError(null);
    try {
      await transport.command<Profile>("profiles_delete", { id: profile.id });
      setConfirming(false);
      setDeleted(true);
      onNotice?.(t("delete.succeeded", { name: profile.name }));
      await onChanged?.();
    } catch (failure) {
      setDeleteError(commandErrorText(failure, t("error.loadFailed")));
    } finally {
      setDeleting(false);
    }
  };

  return (
    <article className="profile-card" data-state={state} data-profile-status={profile.status}>
      <div className="identity-orb" aria-hidden="true" />
      <div className="profile-card__header">
        <div>
          <p className="eyebrow">{profile.group_id ?? "ALL PROFILES"}</p>
          <h3>{profile.name}</h3>
        </div>
        <ProfileStatus state={deletedRow ? "stopped" : state} />
      </div>
      <dl className="profile-meta">
        <div>
          <dt>MODE</dt>
          <dd>{t(modeKeys[profile.mode])}</dd>
        </div>
        <div>
          <dt>KERNEL</dt>
          <dd>{profile.kernel_version}</dd>
        </div>
        <div>
          <dt>PROXY</dt>
          <dd>{profile.proxy_id ? t("runtime.configured") : t("runtime.direct")}</dd>
        </div>
      </dl>
      <ProofStrip profile={profile} state={state} isolation={isolation} />
      {profile.tags && profile.tags.length > 0 && (
        <p className="profile-card__tags">
          {profile.tags.map((tag) => (
            <span className="tag-chip" key={tag}>
              {tag}
            </span>
          ))}
        </p>
      )}
      {profile.limitations.length > 0 && (
        <p className="profile-card__warning">{profile.limitations[0]}</p>
      )}
      {capability && <SpoofSummary capability={capability} />}
      {disclosures.length > 0 && (
        <ul className="profile-card__disclosures" aria-label={t("runtime.isolationDeclared")}>
          {disclosures.map((disclosure) => (
            <li key={disclosure}>{disclosure}</li>
          ))}
        </ul>
      )}
      {error && (
        <p className="profile-card__warning" role="alert">
          {error}
        </p>
      )}
      {deletedRow && !deleted && <p className="profile-card__warning">{t("status.deleted")}</p>}
      {deleted && (
        <p className="card-success" role="status">
          {t("delete.succeeded", { name: profile.name })}
        </p>
      )}
      <div className="profile-card__actions">
        <Link className="button button--quiet" to={`/profiles/${profile.id}`}>
          {t("action.open")}
        </Link>
        {deletedRow ? (
          <button
            className="button button--ghost"
            type="button"
            disabled={pending || !transport}
            onClick={restore}
          >
            {t("delete.restore")}
          </button>
        ) : (
          <RuntimeButton
            running={running}
            busy={busy}
            disabled={!canStart}
            onStart={start}
            onStop={stop}
            transport={transport}
          />
        )}
        {showDelete && !deletedRow && (
          <button
            className="button button--danger"
            type="button"
            disabled={!transport}
            onClick={() => {
              setDeleteError(null);
              setConfirming(true);
            }}
            aria-haspopup="dialog"
          >
            {t("delete.action")}
          </button>
        )}
      </div>
      {confirming && (
        <DeleteDialog
          name={profile.name}
          running={running || busy}
          deleting={deleting}
          error={deleteError}
          onCancel={() => setConfirming(false)}
          onConfirm={confirmDelete}
        />
      )}
    </article>
  );
}

/** 历史归档/删除行的恢复入口；删除按钮不对已删除行出现。 */
export function SpoofSummary({ capability }: { capability: PlatformCapabilities }) {
  const { t } = useTranslation("profiles");
  if (capability.spoofCategories.length === 0) return null;
  return (
    <p className="profile-card__tags">
      {capability.spoofCategories.map((category) => (
        <span className="tag-chip tag-chip--spoof" key={category}>
          {category}
        </span>
      ))}
      <span className="sr-only">{t("limitNote.spoofCategories")}</span>
    </p>
  );
}

/**
 * 删除确认对话框（PRD-FR-004 / 057）：先说明后果与可恢复性，再允许确认。
 * 焦点的初始位置放在取消上，避免回车误删。
 */
export function DeleteDialog({
  name,
  running,
  deleting,
  error,
  onCancel,
  onConfirm,
}: {
  name: string;
  running: boolean;
  deleting: boolean;
  error: string | null;
  onCancel: () => void;
  onConfirm: () => void | Promise<void>;
}) {
  const { t } = useTranslation("profiles");
  const cancelRef = useRef<HTMLButtonElement>(null);
  useEffect(() => {
    cancelRef.current?.focus();
    const handleKey = (event: KeyboardEvent) => {
      if (event.key === "Escape") onCancel();
    };
    window.addEventListener("keydown", handleKey);
    return () => window.removeEventListener("keydown", handleKey);
  }, [onCancel]);
  return (
    <div className="dialog-backdrop" role="presentation">
      <div
        className="dialog"
        role="alertdialog"
        aria-modal="true"
        aria-labelledby="delete-dialog-title"
        aria-describedby="delete-dialog-footprint"
      >
        <h3 id="delete-dialog-title">{t("delete.title", { name })}</h3>
        <ul id="delete-dialog-footprint" className="dialog__consequences">
          <li>{t("delete.consequence")}</li>
          <li>{t("delete.surviving")}</li>
          <li>{t("delete.recoverable")}</li>
          {running && <li className="dialog__blocker">{t("delete.irreversibleHint")}</li>}
        </ul>
        {error && (
          <p className="form-error" role="alert">
            {t("delete.failed", { error })}
          </p>
        )}
        <div className="dialog__actions">
          <button
            ref={cancelRef}
            className="button button--quiet"
            type="button"
            onClick={onCancel}
            disabled={deleting}
          >
            {t("delete.cancel")}
          </button>
          <button
            className="button button--danger"
            type="button"
            onClick={() => void onConfirm()}
            disabled={deleting}
          >
            {deleting ? t("delete.working") : t("delete.confirm")}
          </button>
        </div>
      </div>
    </div>
  );
}

function RuntimeButton({
  running,
  busy,
  disabled,
  onStart,
  onStop,
  transport,
}: {
  running: boolean;
  busy: boolean;
  disabled: boolean;
  onStart: () => Promise<void>;
  onStop: () => Promise<void>;
  transport: ControlTransport | null;
}) {
  const { t } = useTranslation("profiles");
  return (
    <button
      className="button button--ghost"
      type="button"
      disabled={busy || disabled || !transport}
      title={disabled ? t("status.archived") : undefined}
      onClick={running ? onStop : onStart}
    >
      {busy ? t("list.action.busy") : running ? t("list.action.stop") : t("list.action.start")}
    </button>
  );
}
