import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { Link } from "react-router";
import { useTransport } from "../transport/context";
import { commandErrorText, ProfileCard } from "./profiles/profile-card";
import type { Profile } from "./profiles/profile-model";

export function ProfilesPage() {
  const { t } = useTranslation("profiles");
  const transport = useTransport();
  const [profiles, setProfiles] = useState<Profile[]>([]);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);
  useEffect(() => {
    let active = true;
    if (!transport) {
      setLoading(false);
      return;
    }
    transport
      .command<{ items: Profile[]; nextCursor?: string | null }>("profiles_list", {
        limit: 24,
        status: "active",
      })
      .then((result) => {
        if (active) setProfiles(result.items);
      })
      .catch((failure) => {
        if (active) setError(commandErrorText(failure, "PROFILES_UNAVAILABLE"));
      })
      .finally(() => {
        if (active) setLoading(false);
      });
    return () => {
      active = false;
    };
  }, [transport]);
  return (
    <div className="profiles-shell">
      <aside className="space-rail" aria-label="Spaces">
        <div className="brand-lockup">
          <span className="brand-mark">M</span>
          <span>Mien</span>
        </div>
        <div className="space-rail__label">SPACES</div>
        <button className="space-item space-item--selected" type="button">
          <span className="identity-orb identity-orb--small" />
          All profiles <span>0</span>
        </button>
        <button className="space-item" type="button">
          <span className="identity-orb identity-orb--small identity-orb--growth" />
          Growth <span>0</span>
        </button>
        <button className="space-item" type="button">
          <span className="identity-orb identity-orb--small identity-orb--qa" />
          QA <span>0</span>
        </button>
        <div className="space-rail__footer">
          <span className="space-rail__label">CONTROL PLANE</span>
          <span className="mono">FAIL-CLOSED</span>
        </div>
      </aside>
      <section className="profiles-main">
        <header className="command-bar">
          <div>
            <p className="eyebrow">SPACE / ALL PROFILES</p>
            <h1>
              <span className="sr-only">{t("list.title")} </span>Deep Current
            </h1>
            <p className="profiles-subtitle">{t("list.subtitle")}</p>
          </div>
          <div className="command-actions">
            <button className="button button--ghost" type="button">
              导入档案
            </button>
            <Link className="button button--primary" to="/profiles/new">
              创建档案
            </Link>
          </div>
        </header>
        <section className="live-sessions" aria-labelledby="live-heading">
          <div className="section-heading">
            <div>
              <p className="eyebrow">RUNTIME SIGNAL</p>
              <h2 id="live-heading">Live sessions</h2>
            </div>
            <span className="live-count">
              {profiles.filter((profile) => profile.runtime?.state === "running").length} RUNNING
            </span>
          </div>
          <div className="live-empty">
            <span className="live-empty__signal" aria-hidden="true" />
            <div>
              <strong>{t("list.emptyRunning")}</strong>
              <p>{t("list.emptyRunningHint")}</p>
            </div>
          </div>
        </section>
        <section className="profile-field" aria-labelledby="profiles-heading">
          <div className="section-heading">
            <div>
              <p className="eyebrow">PROFILE FIELD</p>
              <h2 id="profiles-heading">{t("list.title")}</h2>
            </div>
            <span className="live-count">{profiles.length} TOTAL</span>
          </div>
          {loading ? (
            <div className="profile-grid">
              <span className="profile-skeleton" />
              <span className="profile-skeleton" />
              <span className="profile-skeleton" />
            </div>
          ) : profiles.length > 0 ? (
            <div className="profile-grid">
              {profiles.map((profile) => (
                <ProfileCard key={profile.id} profile={profile} />
              ))}
            </div>
          ) : (
            <div className="profiles-empty">
              <span className="empty-orb" aria-hidden="true" />
              <div>
                <h3>{t("list.emptyTitle")}</h3>
                <p>
                  {error
                    ? `暂时无法读取服务端（${error}）。你仍可以先创建一个档案。`
                    : t("list.emptyHint")}
                </p>
                <Link className="button button--primary" to="/profiles/new">
                  创建第一个档案
                </Link>
              </div>
            </div>
          )}
        </section>
      </section>
    </div>
  );
}
