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
  const [error, setError] = useState<string | null>(null);
  const [loading, setLoading] = useState(true);

  const reload = useCallback(async () => {
    if (!transport) return;
    try {
      const listed = await transport.command<RuntimeEvent[]>("events_list");
      // 新事件在前：最新的动作是用户最想确认的那条。
      setEvents([...listed].sort((a, b) => b.sequence - a.sequence));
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
