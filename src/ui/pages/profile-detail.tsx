import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { Link, useNavigate, useParams } from "react-router";
import { useTransport } from "../transport/context";
import { ProfileForm } from "./profile-edit/profile-form";
import type { Capabilities } from "./profiles/capabilities";
import {
  commandErrorText,
  DeleteDialog,
  IsolationProof,
  ProfileStatus,
  ProofStrip,
} from "./profiles/profile-card";
import { modeKeys, type Profile, profileState } from "./profiles/profile-model";

export function ProfileNewPage() {
  return <ProfileForm />;
}
export function ProfileDetailPage({ edit = false }: { edit?: boolean }) {
  const { id } = useParams<{ id: string }>();
  if (edit) return <ProfileForm profileId={id} />;
  return <ProfileDetail key={id} id={id} />;
}

function ProfileDetail({ id }: { id?: string }) {
  const { t } = useTranslation("profiles");
  const navigate = useNavigate();
  const transport = useTransport();
  const [profile, setProfile] = useState<Profile | null>(null);
  const [capabilities, setCapabilities] = useState<Capabilities | null>(null);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);
  const [confirming, setConfirming] = useState(false);
  const [pending, setPending] = useState(false);
  const [deleting, setDeleting] = useState(false);
  const [actionError, setActionError] = useState<string | null>(null);

  const [reloadKey, setReloadKey] = useState(0);
  /** 重试入口：递增计数即重新触发下面的查询 effect。 */
  const load = () => setReloadKey((value) => value + 1);

  useEffect(() => {
    // `reloadKey` 只用来重放这次读取；把它写进 effect 体，避免被当成多余依赖。
    void reloadKey;
    if (!id || !transport) {
      setLoading(false);
      return;
    }
    setLoading(true);
    setError(null);
    let active = true;
    transport
      .command<Profile>("profiles_get", { id })
      .then((result) => {
        if (active) setProfile(result);
      })
      .catch((failure) => {
        if (active) setError(commandErrorText(failure, t("error.loadFailed")));
      })
      .finally(() => {
        if (active) setLoading(false);
      });
    return () => {
      active = false;
    };
  }, [id, transport, t, reloadKey]);

  useEffect(() => {
    if (!transport) return;
    let active = true;
    transport
      .command<Capabilities>("kernel_capabilities")
      .then((result) => {
        if (active) setCapabilities(result);
      })
      .catch(() => {
        // 限制说明来自清单；读不到时用档案自带 limitations，不阻断详情。
      });
    return () => {
      active = false;
    };
  }, [transport]);

  if (loading) {
    return (
      <section className="detail-page" aria-busy="true">
        <h1 className="sr-only">{t("detail.profile")}</h1>
        <span className="profile-skeleton" />
      </section>
    );
  }
  if (error || !profile) {
    return (
      <section className="detail-page">
        <p className="form-error" role="alert">
          {t("error.loadFailed")}
          {error ? `：${error}` : ""}
        </p>
        <div className="command-actions">
          <button className="button button--quiet" type="button" onClick={load}>
            {t("error.retry")}
          </button>
          <Link className="button button--quiet" to="/profiles">
            {t("action.back")}
          </Link>
        </div>
      </section>
    );
  }

  const state = profileState(profile);
  // 清单是限制说明的权威来源；档案自带 limitations 是启动时快照，两者都可展示。
  const limitations = capabilities?.limitations.length
    ? [...profile.limitations, ...capabilities.limitations]
    : profile.limitations;
  const uniqueLimitations = [...new Set(limitations)];

  const archive = async () => {
    if (!transport || pending) return;
    setPending(true);
    setActionError(null);
    try {
      const result = await transport.command<Profile>("profiles_archive", { id: profile.id });
      setProfile(result);
    } catch (failure) {
      setActionError(commandErrorText(failure, t("error.saveFailed")));
    } finally {
      setPending(false);
    }
  };
  const restore = async () => {
    if (!transport || pending) return;
    setPending(true);
    setActionError(null);
    try {
      const result = await transport.command<Profile>("profiles_restore", { id: profile.id });
      setProfile(result);
    } catch (failure) {
      setActionError(commandErrorText(failure, t("error.saveFailed")));
    } finally {
      setPending(false);
    }
  };
  const remove = async () => {
    // 删除不可回滚到"再点一次"：重复提交会拿到 PROFILE_NOT_FOUND，掩盖真正的失败原因。
    if (!transport || deleting) return;
    setDeleting(true);
    setActionError(null);
    try {
      await transport.command<Profile>("profiles_delete", { id: profile.id });
      setConfirming(false);
      navigate("/profiles");
    } catch (failure) {
      setActionError(commandErrorText(failure, t("error.saveFailed")));
    } finally {
      setDeleting(false);
    }
  };

  return (
    <section className="detail-page">
      <header className="detail-heading">
        <div>
          <p className="eyebrow">PROFILE / {profile.id}</p>
          <h1>{profile.name}</h1>
          <div className="detail-status">
            <ProfileStatus state={state} />
            <span>{t(modeKeys[profile.mode])}</span>
            <span>{t(`status.${profile.status}`)}</span>
            <IsolationProof isolation={profile.isolation} />
          </div>
        </div>
        <div className="command-actions">
          <Link className="button button--quiet" to={`/profiles/${profile.id}/edit`}>
            {t("action.edit")}
          </Link>
          <Link className="button button--ghost" to="/profiles">
            {t("action.back")}
          </Link>
        </div>
      </header>
      {actionError && (
        <p className="form-error form-error--top" role="alert">
          {actionError}
        </p>
      )}
      <div className="detail-grid">
        <article className="detail-panel">
          <p className="eyebrow">VERIFICATION</p>
          <h2>Proof</h2>
          <ProofStrip profile={profile} state={state} isolation={profile.isolation} />
          <dl className="detail-list">
            <div>
              <dt>{t("detail.proxy")}</dt>
              <dd>
                {profile.direct
                  ? t("runtime.directReduced")
                  : (profile.proxy_id ?? t("runtime.configured"))}
              </dd>
            </div>
            <div>
              <dt>{t("detail.kernel")}</dt>
              <dd>{profile.kernel_version}</dd>
            </div>
            <div>
              <dt>{t("detail.limits")}</dt>
              <dd>
                {uniqueLimitations.length ? uniqueLimitations.join(" · ") : t("detail.noLimits")}
              </dd>
            </div>
          </dl>
          <div className="limit-notes">
            <p>{t("limitNote.screen")}</p>
            <p>{t("limitNote.fonts")}</p>
            <p>{t("limitNote.crossSystem")}</p>
          </div>
        </article>
        <article className="detail-panel">
          <p className="eyebrow">RUNTIME</p>
          <h2>{t("detail.runtime")}</h2>
          <p className="detail-runtime-state">
            <ProfileStatus state={state} />
          </p>
          <p className="form-lede">{t("hint.fingerprintRo")}</p>
          <div className="detail-actions">
            {profile.status === "active" ? (
              <button
                className="button button--quiet"
                type="button"
                onClick={archive}
                disabled={pending}
              >
                {t("lifecycle.archive")}
              </button>
            ) : (
              <button
                className="button button--quiet"
                type="button"
                onClick={restore}
                disabled={pending}
              >
                {t("delete.restore")}
              </button>
            )}
            <button
              className="button button--danger"
              type="button"
              onClick={() => setConfirming(true)}
              aria-haspopup="dialog"
            >
              {t("delete.action")}
            </button>
          </div>
        </article>
      </div>
      {confirming && (
        <DeleteDialog
          name={profile.name}
          running={state === "running" || state === "starting" || state === "stopping"}
          deleting={deleting}
          error={actionError}
          onCancel={() => setConfirming(false)}
          onConfirm={remove}
        />
      )}
    </section>
  );
}
