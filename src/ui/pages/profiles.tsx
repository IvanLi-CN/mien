import { useEffect, useMemo, useState } from "react";
import { useTranslation } from "react-i18next";
import { Link } from "react-router";
import { Select } from "../components/select";
import { useTransport } from "../transport/context";
import type { LifecycleFilter, ProfileFilters, RuntimeFilter } from "./profiles/capabilities";
import { emptyFilters, filterArgs, filtersActive } from "./profiles/capabilities";
import { commandErrorText, ProfileCard, ProfileStatus } from "./profiles/profile-card";
import type { Profile, RuntimeState } from "./profiles/profile-model";

const PAGE_LIMIT = 24;

/** 紧凑运行状态点；Live sessions 只是导航入口，完整管理动作留在档案区。 */
function StatusDot({ state }: { state: RuntimeState }) {
  return (
    <span className="live-item__status">
      <ProfileStatus state={state} />
    </span>
  );
}

const STATUS_OPTIONS: LifecycleFilter[] = ["active", "archived", "deleted"];
const RUNTIME_OPTIONS: Exclude<RuntimeFilter, null>[] = [
  "running",
  "starting",
  "stopping",
  "stopped",
  "crashed",
  "failed",
];

export function ProfilesPage() {
  const { t } = useTranslation("profiles");
  const transport = useTransport();
  const [filters, setFilters] = useState<ProfileFilters>(emptyFilters);
  const [profiles, setProfiles] = useState<Profile[]>([]);
  const [nextCursor, setNextCursor] = useState<string | null>(null);
  const [loading, setLoading] = useState(true);
  const [loadingMore, setLoadingMore] = useState(false);
  const [loadedAt, setLoadedAt] = useState(0);
  const [error, setError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);

  useEffect(() => {
    let active = true;
    if (!transport) {
      setLoading(false);
      return;
    }
    setLoading(true);
    setError(null);
    transport
      .command<{ items: Profile[]; nextCursor?: string | null }>(
        "profiles_list",
        filterArgs(filters, PAGE_LIMIT),
      )
      .then((result) => {
        if (!active) return;
        setProfiles(result.items);
        setNextCursor(result.nextCursor ?? null);
        setLoadedAt(Date.now());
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
  }, [transport, filters, t]);

  // 运行状态可能在 Mien 之外改变（用户 Cmd+Q 关掉浏览器、内核崩溃）。列表与
  // Live sessions 都读 `profiles_list` 的快照，所以有活动运行时就要重新拉取；
  // 全部落到终态后停止轮询。`loadedAt` 不变，避免重建卡片、丢掉局部状态。
  const anyActive = profiles.some(
    (profile) =>
      profile.runtime !== undefined &&
      profile.runtime !== null &&
      !["stopped", "crashed", "failed"].includes(profile.runtime.state),
  );
  useEffect(() => {
    if (!transport || !anyActive) return;
    const timer = window.setInterval(() => {
      transport
        .command<{ items: Profile[]; nextCursor?: string | null }>(
          "profiles_list",
          filterArgs(filters, PAGE_LIMIT),
        )
        .then((result) => {
          setProfiles(result.items);
          setNextCursor(result.nextCursor ?? null);
        })
        .catch(() => {
          // 轮询失败不覆盖已有列表；下一次 tick 继续尝试。
        });
    }, 1000);
    return () => window.clearInterval(timer);
  }, [transport, filters, anyActive]);

  const loadMore = async () => {
    if (!transport || !nextCursor || loadingMore) return;
    setLoadingMore(true);
    setError(null);
    try {
      const result = await transport.command<{ items: Profile[]; nextCursor?: string | null }>(
        "profiles_list",
        filterArgs(filters, PAGE_LIMIT, nextCursor),
      );
      // 分页保留已加载项，并按 id 去重，避免游标边界重复。
      setProfiles((current) => {
        const seen = new Set(current.map((profile) => profile.id));
        return [...current, ...result.items.filter((profile) => !seen.has(profile.id))];
      });
      setNextCursor(result.nextCursor ?? null);
    } catch (failure) {
      setError(commandErrorText(failure, t("error.loadFailed")));
    } finally {
      setLoadingMore(false);
    }
  };

  const patchFilters = <K extends keyof ProfileFilters>(key: K, value: ProfileFilters[K]) => {
    setFilters((current) => ({ ...current, [key]: value }));
    setNotice(null);
  };
  const clearFilters = () => {
    setFilters(emptyFilters);
    setNotice(t("list.filter.success"));
  };
  const active = filtersActive(filters);
  const running = useMemo(
    () => profiles.filter((profile) => profile.runtime?.state === "running"),
    [profiles],
  );

  /** 删除或恢复后重新拉取当前筛选，避免本地状态与服务端不一致。 */
  const reload = async () => {
    if (!transport) return;
    try {
      const result = await transport.command<{ items: Profile[]; nextCursor?: string | null }>(
        "profiles_list",
        filterArgs(filters, PAGE_LIMIT),
      );
      setProfiles(result.items);
      setNextCursor(result.nextCursor ?? null);
      setLoadedAt(Date.now());
    } catch (failure) {
      setError(commandErrorText(failure, t("error.loadFailed")));
    }
  };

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
          <span className="space-item__label">{t("list.filter.any")}</span>
          <span className="space-item__count">{profiles.length}</span>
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
            <Link className="button button--primary" to="/profiles/new">
              {t("list.create")}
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
              {running.length} {t("runtime.state.running")}
            </span>
          </div>
          {running.length > 0 ? (
            <ul className="live-list">
              {running.map((profile) => (
                <li className="live-item" key={`live-${profile.id}`}>
                  <StatusDot state={profile.runtime?.state ?? "stopped"} />
                  <Link className="live-item__name" to={`/profiles/${profile.id}`}>
                    {profile.name}
                  </Link>
                  <span className="live-item__meta mono">
                    {profile.runtime?.isolation === "enforced" ? "IS ENFORCED" : "IS UNKNOWN"}
                  </span>
                  <Link
                    className="button button--ghost live-item__open"
                    to={`/profiles/${profile.id}`}
                  >
                    {t("action.open")}
                  </Link>
                </li>
              ))}
            </ul>
          ) : (
            <div className="live-empty">
              <span className="live-empty__signal" aria-hidden="true" />
              <div>
                <strong>{t("list.emptyRunning")}</strong>
                <p>{t("list.emptyRunningHint")}</p>
              </div>
            </div>
          )}
        </section>
        <section className="profile-field" aria-labelledby="profiles-heading">
          <div className="section-heading">
            <div>
              <p className="eyebrow">PROFILE FIELD</p>
              <h2 id="profiles-heading">{t("list.title")}</h2>
            </div>
            <span className="live-count">
              {active
                ? t("list.filter.results", { count: profiles.length })
                : t("list.filter.total", { count: profiles.length })}
            </span>
          </div>

          <form
            className="filter-bar"
            aria-label={t("list.filter.legend")}
            onSubmit={(event) => event.preventDefault()}
          >
            <label className="field filter-bar__field">
              <span>{t("list.filter.search")}</span>
              <input
                type="search"
                value={filters.search}
                placeholder={t("list.filter.searchPlaceholder")}
                onChange={(event) => patchFilters("search", event.target.value)}
              />
            </label>
            <label className="field filter-bar__field">
              <span>{t("list.filter.group")}</span>
              <input
                value={filters.group}
                placeholder={t("list.filter.groupPlaceholder")}
                onChange={(event) => patchFilters("group", event.target.value)}
              />
            </label>
            <label className="field filter-bar__field">
              <span>{t("list.filter.tag")}</span>
              <input
                value={filters.tag}
                placeholder={t("list.filter.tagPlaceholder")}
                onChange={(event) => patchFilters("tag", event.target.value)}
              />
            </label>
            <div className="field filter-bar__field">
              <span>{t("list.filter.status")}</span>
              <Select
                ariaLabel={t("list.filter.status")}
                onChange={(value) => patchFilters("status", (value || null) as LifecycleFilter)}
                options={STATUS_OPTIONS.map((status) => ({
                  value: status ?? "",
                  label: t(`status.${status}`),
                }))}
                value={filters.status ?? ""}
              />
            </div>
            <div className="field filter-bar__field">
              <span>{t("list.filter.runtime")}</span>
              <Select
                ariaLabel={t("list.filter.runtime")}
                onChange={(value) => patchFilters("runtimeState", (value || null) as RuntimeFilter)}
                options={[
                  { value: "", label: t("list.filter.any") },
                  ...RUNTIME_OPTIONS.map((state) => ({
                    value: state,
                    label: t(`runtime.state.${state}`),
                  })),
                ]}
                value={filters.runtimeState ?? ""}
              />
            </div>
            <button
              className="button button--ghost filter-bar__clear"
              type="button"
              onClick={clearFilters}
              disabled={!active}
            >
              {t("list.filter.clear")}
            </button>
          </form>

          <p className="sr-only" role="status" aria-live="polite">
            {loading ? t("list.filter.loading") : (notice ?? t("list.filter.success"))}
          </p>
          {notice && (
            <p className="list-notice" role="status">
              {notice}
            </p>
          )}
          {error && (
            <div className="list-error" role="alert">
              <p>
                {t("error.loadFailed")}：{error}
              </p>
              <button className="button button--quiet" type="button" onClick={reload}>
                {t("error.retry")}
              </button>
            </div>
          )}

          {loading ? (
            <div
              className="profile-grid"
              role="status"
              aria-busy="true"
              aria-label={t("list.filter.loading")}
            >
              <span className="profile-skeleton" />
              <span className="profile-skeleton" />
              <span className="profile-skeleton" />
            </div>
          ) : profiles.length > 0 ? (
            <>
              <div className="profile-grid">
                {profiles.map((profile) => (
                  <ProfileCard
                    key={`${profile.id}-${loadedAt}`}
                    profile={profile}
                    onChanged={reload}
                    onNotice={(message) => {
                      if (message) setNotice(message);
                    }}
                  />
                ))}
              </div>
              {nextCursor && (
                <div className="list-footer">
                  <button
                    className="button button--quiet"
                    type="button"
                    onClick={loadMore}
                    disabled={loadingMore}
                  >
                    {loadingMore ? t("list.filter.loading") : t("list.filter.filtering")}
                  </button>
                </div>
              )}
            </>
          ) : error ? null : (
            <div className="profiles-empty" role="status">
              <span className="empty-orb" aria-hidden="true" />
              <div>
                <h3>{active ? t("list.filter.noMatchTitle") : t("list.emptyTitle")}</h3>
                <p>{active ? t("list.filter.noMatchHint") : t("list.emptyHint")}</p>
                {active ? (
                  <button className="button button--quiet" type="button" onClick={clearFilters}>
                    {t("list.filter.clear")}
                  </button>
                ) : (
                  <Link className="button button--primary" to="/profiles/new">
                    {t("list.create")}
                  </Link>
                )}
              </div>
            </div>
          )}
        </section>
      </section>
    </div>
  );
}
