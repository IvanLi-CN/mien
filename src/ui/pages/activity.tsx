import { useCallback, useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { useTransport } from "../transport/context";
import { commandErrorText } from "./profiles/profile-card";

type EventPayload = {
  runtimeId: string;
  profileId: string;
  state: string;
  isolation: string;
  exitCode?: number | null;
  errorCode?: string | null;
  detail?: string | null;
};

type AuditEvent = {
  id: string;
  actor: string;
  event_type: string;
  profile_id: string | null;
  action: string;
  target: string;
  result: string;
  request_id: string;
  metadata?: unknown;
  created_at: string;
};

/**
 * 契约 `auditList` 的一页（`UI-013`）。
 *
 * `next_cursor` 是不透明字符串，由服务端与桌面端用同一份 codec 生成；
 * 界面不尝试解析它，只原样回传。
 */
type AuditPageView = {
  items: AuditEvent[];
  next_cursor: string | null;
};

type RuntimeEvent = {
  id: string;
  sequence: number;
  type: string;
  ts: string;
  payload: EventPayload;
};

/** 事件类型 → 语气；崩溃与失败要和正常停止区分开，不能只用同一种灰。 */
function tone(kind: string): "ok" | "warn" | "bad" | "neutral" {
  if (kind === "runtime.running" || kind === "runtime.started") return "ok";
  if (kind === "runtime.crashed") return "warn";
  if (kind === "runtime.failed") return "bad";
  return "neutral";
}

/** 时间只显示到秒；这一页关心顺序与间隔，不关心毫秒。 */
function clock(ts: string): string {
  const parsed = new Date(ts);
  return Number.isNaN(parsed.getTime()) ? ts : parsed.toISOString().slice(11, 19);
}

export function ActivityPage() {
  const { t } = useTranslation("activity");
  const transport = useTransport();
  const [events, setEvents] = useState<RuntimeEvent[]>([]);
  const [audit, setAudit] = useState<AuditEvent[]>([]);
  const [filters, setFilters] = useState({
    event_type: "",
    profile_id: "",
    action: "",
    from: "",
    to: "",
  });
  const [error, setError] = useState<string | null>(null);
  const [loading, setLoading] = useState(true);
  // 续页游标与「还有更多」：分页必须由服务端说，界面不去猜。
  const [auditCursor, setAuditCursor] = useState<string | null>(null);
  const [auditHasMore, setAuditHasMore] = useState(false);
  const [loadingMore, setLoadingMore] = useState(false);

  const reload = useCallback(async () => {
    if (!transport) return;
    try {
      // 运行时事件只存在于桌面宿主；服务端没有对等端点（契约里只有审计与
      // 事件频道）。降级成空列表，让审计部分照常显示，而不是整页报错。
      const listed = await transport
        .command<RuntimeEvent[]>("events_list")
        .catch(() => [] as RuntimeEvent[]);
      const auditFilter = Object.fromEntries(
        Object.entries(filters).filter(([, value]) => value !== ""),
      );
      const audited = await transport.command<AuditPageView>("audit_events", {
        filter: auditFilter,
        limit: 100,
      });
      setAudit(audited.items);
      setAuditCursor(audited.next_cursor);
      setAuditHasMore(audited.next_cursor !== null);
      // 新事件在前：最新的动作是用户最想确认的那条。
      setEvents([...listed].sort((a, b) => b.sequence - a.sequence));
      setError(null);
    } catch (failure) {
      setError(commandErrorText(failure, t("error.load")));
    } finally {
      setLoading(false);
    }
  }, [transport, t, filters]);

  // 续页只追加，不重排已有行：滚动位置与已读序号必须稳定。
  const loadMore = useCallback(async () => {
    if (!transport || !auditCursor || loadingMore) return;
    setLoadingMore(true);
    try {
      const auditFilter = Object.fromEntries(
        Object.entries(filters).filter(([, value]) => value !== ""),
      );
      const next = await transport.command<AuditPageView>("audit_events", {
        filter: auditFilter,
        cursor: auditCursor,
        limit: 100,
      });
      // 游标是 `(created_at, id)` 复合键；同一行重放时按 id 去重。
      setAudit((current) => {
        const seen = new Set(current.map((row) => row.id));
        return [...current, ...next.items.filter((row) => !seen.has(row.id))];
      });
      setAuditCursor(next.next_cursor);
      setAuditHasMore(next.next_cursor !== null);
    } catch (failure) {
      setError(commandErrorText(failure, t("error.load")));
    } finally {
      setLoadingMore(false);
    }
  }, [transport, auditCursor, loadingMore, filters, t]);

  useEffect(() => {
    void reload();
  }, [reload]);

  return (
    <section className="activity-page">
      <header className="command-bar">
        <div>
          <p className="eyebrow">EVENTS / RUNTIME</p>
          <h1>{t("title")}</h1>
          <p className="profiles-subtitle">{t("lede")}</p>
        </div>
        <div className="command-actions">
          <button className="button" onClick={() => void reload()} type="button">
            {t("refresh")}
          </button>
        </div>
      </header>

      {error && (
        <p className="list-error" role="alert">
          {error}
        </p>
      )}

      {loading && <p className="text-muted text-sm">{t("loading")}</p>}
      {!loading && events.length === 0 && <p className="empty-note">{t("empty")}</p>}

      <section className="filter-bar" aria-label={t("audit.filters")}>
        <label className="field">
          <span>{t("audit.eventType")}</span>
          <input
            onChange={(event) => setFilters({ ...filters, event_type: event.target.value })}
            placeholder="profile.kernel_migrated"
            value={filters.event_type}
          />
        </label>
        <label className="field">
          <span>{t("audit.profileId")}</span>
          <input
            onChange={(event) => setFilters({ ...filters, profile_id: event.target.value })}
            placeholder="01J…"
            value={filters.profile_id}
          />
        </label>
        <label className="field">
          <span>{t("audit.action")}</span>
          <input
            onChange={(event) => setFilters({ ...filters, action: event.target.value })}
            placeholder="profile.archived"
            value={filters.action}
          />
        </label>
        <label className="field">
          <span>{t("audit.from")}</span>
          <input
            onChange={(event) => setFilters({ ...filters, from: event.target.value })}
            placeholder="2026-01-01T00:00:00Z"
            value={filters.from}
          />
        </label>
        <label className="field">
          <span>{t("audit.to")}</span>
          <input
            onChange={(event) => setFilters({ ...filters, to: event.target.value })}
            placeholder="2026-12-31T23:59:59Z"
            value={filters.to}
          />
        </label>
      </section>

      <section aria-labelledby="audit-heading">
        <h2 id="audit-heading">{t("audit.title")}</h2>
        {audit.length === 0 ? (
          <p className="empty-note">{t("audit.empty")}</p>
        ) : (
          <ol className="event-list">
            {audit.map((entry) => (
              <li className="event-row event-row--neutral" key={entry.id}>
                <span className="event-row__time mono">{clock(entry.created_at)}</span>
                <span className="event-row__kind mono">{entry.event_type}</span>
                <span className="event-row__body">
                  <span className="event-row__profile mono">
                    {entry.profile_id ?? entry.target}
                  </span>
                  <span className="event-row__detail">{entry.action}</span>
                </span>
              </li>
            ))}
          </ol>
        )}
        {auditHasMore && (
          <button
            className="button button--quiet"
            disabled={loadingMore}
            onClick={() => void loadMore()}
            type="button"
          >
            {loadingMore ? t("loading") : t("audit.loadMore")}
          </button>
        )}
      </section>

      <ol className="event-list">
        {events.map((event) => (
          <li className={`event-row event-row--${tone(event.type)}`} key={event.id}>
            <span className="event-row__seq mono">{event.sequence}</span>
            <span className="event-row__time mono">{clock(event.ts)}</span>
            <span className="event-row__kind mono">{event.type}</span>
            <span className="event-row__body">
              <span className="event-row__profile mono">{event.payload.profileId}</span>
              {event.payload.errorCode && (
                <span className="event-row__code mono">{event.payload.errorCode}</span>
              )}
              {event.payload.detail && (
                <span className="event-row__detail">{event.payload.detail}</span>
              )}
            </span>
          </li>
        ))}
      </ol>
    </section>
  );
}
