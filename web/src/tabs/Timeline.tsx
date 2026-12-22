import type { TimelineResponse, Turn } from "../api/types";
import { Empty, InlineBar, Tag } from "../components/ui";
import { useApi } from "../hooks/useApi";
import { groupConsecutive, totalTokens } from "../lib/chart";
import { dateTime, duration, num, pct, usd } from "../lib/format";

/** Turn-by-turn view of one run (or one session of it): where errors chained and where the human stepped in. */
export function Timeline({ runId, sessionKey }: { runId: string; sessionKey: string | null }) {
  const { data, error, loading } = useApi<TimelineResponse>(`/api/runs/${encodeURIComponent(runId)}/timeline`);
  if (error) return <Empty>読み込めませんでした: {error}</Empty>;
  if (!data) return <Empty>読み込み中…</Empty>;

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
      {sessions.length === 0 && <Empty>この Run には記録されたイベントがありません</Empty>}
      {sessions.map(({ session: s, turns }) => (
        <div key={s.key}>
          <h3>
            セッション {s.session_id?.slice(0, 8) ?? "-"} · {s.kpi.turns} ターン ·{" "}
            {s.kpi.cost_reported ? usd(s.kpi.cost_usd) : "コスト不明"} · キャッシュ {pct(s.kpi.cache_hit_rate)}
            {s.kpi.from_metrics && <span className="muted">（metrics で補完）</span>}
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
                  <th>開始</th>
                  <th className="num">待ち</th>
                  <th className="num">所要</th>
                  <th className="bar-cell">トークン</th>
                  <th className="num">コスト</th>
                  <th>ツール</th>
                  <th>人間</th>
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
  const tokens = totalTokens(t.tokens);
  const approvals = t.interventions - t.rejects - t.aborts;
  return (
    <tr>
      <td className="num">{t.index}</td>
      <td className="muted">{dateTime(t.started_at)}</td>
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
            {g.errors > 0 && ` (失敗 ${g.errors})`}
          </Tag>
        ))}
        {t.api_errors > 0 && <Tag tone="error">API エラー {t.api_errors}</Tag>}
      </td>
      <td>
        {t.rejects > 0 && <Tag tone="error">拒否 {t.rejects}</Tag>}
        {t.aborts > 0 && <Tag tone="error">中断 {t.aborts}</Tag>}
        {approvals > 0 && <Tag>承認 {approvals}</Tag>}
      </td>
    </tr>
  );
}
