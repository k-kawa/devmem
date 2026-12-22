import type { TimelineResponse, Turn } from "../api/types";
import { Empty, InlineBar, Tag } from "../components/ui";
import { useApi } from "../hooks/useApi";
import { useI18n } from "../i18n";
import { groupConsecutive, totalTokens } from "../lib/chart";
import { dateTime, duration, num, pct, timeOfDay, usd } from "../lib/format";

/** Turn-by-turn view of one run (or one session of it): where errors chained and where the human stepped in. */
export function Timeline({ runId, sessionKey }: { runId: string; sessionKey: string | null }) {
  const { t } = useI18n();
  const { data, error, loading } = useApi<TimelineResponse>(`/api/runs/${encodeURIComponent(runId)}/timeline`);
  if (error) return <Empty>{t.loadFailed(error)}</Empty>;
  if (!data) return <Empty>{t.loading}</Empty>;

  const sessions = data.sessions.filter((s) => !sessionKey || s.session.key === sessionKey);
  const maxTokens = Math.max(1, ...sessions.flatMap((s) => s.turns.map((t) => totalTokens(t.tokens))));
  const { run } = data;

  return (
    <div className={loading ? "loading" : undefined}>
      <p className="sub">
        {run.agent} · {run.project}
        {run.branch && ` (${run.branch})`} · {dateTime(run.started_at)} · run {run.id.slice(0, 8)}
        {run.title && ` · ${run.title}`}
      </p>
      {sessions.length === 0 && <Empty>{t.noEvents}</Empty>}
      {sessions.map(({ session: s, turns }) => (
        <div key={s.key}>
          <h3>
            {t.sessionHeading(
              s.session_id?.slice(0, 8) ?? "-",
              s.kpi.turns,
              s.kpi.cost_reported ? usd(s.kpi.cost_usd) : t.costUnknown,
              pct(s.kpi.cache_hit_rate),
            )}
            {s.kpi.from_metrics && <span className="muted">{t.fromMetrics}</span>}
          </h3>
          {s.reasons.length > 0 && (
            <div>
              {s.reasons.map((r) => (
                <Tag key={r.kind} tone="warning">
                  {r.label}
                </Tag>
              ))}
            </div>
          )}
          <div className="scroll">
            <table>
              <thead>
                <tr>
                  <th className="num">#</th>
                  <th>{t.started}</th>
                  <th className="num">{t.wait}</th>
                  <th className="num">{t.duration}</th>
                  <th className="bar-cell">{t.tokens}</th>
                  <th className="num">{t.cost}</th>
                  <th>{t.tools}</th>
                  <th>{t.human}</th>
                </tr>
              </thead>
              <tbody>
                {turns.map((t) => (
                  <TurnRow key={t.index} turn={t} maxTokens={maxTokens} costKnown={s.kpi.cost_reported} />
                ))}
              </tbody>
            </table>
          </div>
        </div>
      ))}
    </div>
  );
}

function TurnRow({ turn: t, maxTokens, costKnown }: { turn: Turn; maxTokens: number; costKnown: boolean }) {
  const { t: m } = useI18n();
  const tokens = totalTokens(t.tokens);
  const approvals = t.interventions - t.rejects - t.aborts;
  return (
    <tr>
      <td className="num">{t.index}</td>
      <td className="muted nowrap">{timeOfDay(t.started_at)}</td>
      <td className="num muted">{t.index > 1 ? duration(t.wait_ms) : ""}</td>
      <td className="num">{duration(t.duration_ms)}</td>
      <td className="bar-cell" title={`${tokens.toLocaleString()} tokens`}>
        <InlineBar value={tokens} max={maxTokens} />
        <span className="bar-label">{num(tokens)}</span>
      </td>
      <td className="num">{costKnown ? usd(t.cost_usd) : "—"}</td>
      <td>
        {groupConsecutive(t.tools).map((g, i) => (
          <Tag key={i} tone={g.errors ? "error" : undefined}>
            {g.name}
            {g.count > 1 && ` ×${g.count}`}
            {g.errors > 0 && m.failed(g.errors)}
          </Tag>
        ))}
        {t.api_errors > 0 && <Tag tone="error">{m.apiErrors(t.api_errors)}</Tag>}
      </td>
      <td>
        {t.rejects > 0 && <Tag tone="error">{m.rejected(t.rejects)}</Tag>}
        {t.aborts > 0 && <Tag tone="error">{m.aborted(t.aborts)}</Tag>}
        {approvals > 0 && <Tag>{m.approved(approvals)}</Tag>}
      </td>
    </tr>
  );
}
