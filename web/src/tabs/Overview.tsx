import { useState, type FormEvent } from "react";
import { api } from "../api/client";
import type {
  Annotation,
  BeforeAfter,
  Category,
  GroupBy,
  Kpis,
  SummaryResponse,
  TimeseriesResponse,
} from "../api/types";
import { LineChart, type LineSeries, type Marker } from "../components/charts/LineChart";
import { KPI_HEAD, KpiTable, kpiCells } from "../components/KpiTable";
import { Card, Empty, Select, StatTile, Tag } from "../components/ui";
import { useApi } from "../hooks/useApi";
import { useStoredState } from "../hooks/useStoredState";
import { buildQuery, type Filters } from "../lib/filters";
import { bucketOf, dateTime, duration, int, num, pct, usd } from "../lib/format";

type MetricKey = "avg_cost_per_session" | "cost_usd" | "avg_turns" | "cache_hit_rate" | "struggle_rate" | "tool_error_rate" | "interventions" | "sessions";

const METRICS: Record<MetricKey, { label: string; format: (v: number) => string; unit?: "ratio" }> = {
  avg_cost_per_session: { label: "セッションあたりコスト", format: usd },
  cost_usd: { label: "コスト合計", format: usd },
  avg_turns: { label: "セッションあたりターン数", format: num },
  cache_hit_rate: { label: "キャッシュヒット率", format: pct, unit: "ratio" },
  struggle_rate: { label: "沼り率", format: pct, unit: "ratio" },
  tool_error_rate: { label: "ツールエラー率", format: pct, unit: "ratio" },
  interventions: { label: "人間の介入回数", format: int },
  sessions: { label: "セッション数", format: int },
};

const metricValue = (k: Kpis, m: MetricKey): number | null =>
  m === "cost_usd" && k.cost_sessions === 0 ? null : k[m];

const CATEGORIES: Category[] = ["workflow", "rules", "tool", "model", "other"];

interface OverviewPrefs {
  metric: MetricKey;
  seriesBy: "none" | "agent" | "mode";
  groupBy: Exclude<GroupBy, "none">;
  window: string;
}

export function Overview({ filters }: { filters: Filters }) {
  const [prefs, setPrefs] = useStoredState<OverviewPrefs>("devmem.overview", {
    metric: "avg_cost_per_session",
    seriesBy: "agent",
    groupBy: "agent",
    window: "days:7",
  });
  const set = (p: Partial<OverviewPrefs>) => setPrefs((prev) => ({ ...prev, ...p }));

  const summary = useApi<SummaryResponse>("/api/summary?" + buildQuery(filters, { group_by: prefs.groupBy }));
  const series = useApi<TimeseriesResponse>("/api/timeseries?" + buildQuery(filters, { group_by: prefs.seriesBy }));
  const beforeAfter = useApi<BeforeAfter[]>("/api/before-after?" + buildQuery(filters, { window: prefs.window }));
  const annotations = useApi<Annotation[]>("/api/annotations?" + buildQuery(filters));
  const reloadMarks = () => {
    annotations.reload();
    series.reload();
    beforeAfter.reload();
  };

  const k = summary.data?.totals;
  const metric = METRICS[prefs.metric];

  return (
    <>
      {k && (
        <div className={`tiles${summary.loading ? " loading" : ""}`}>
          <StatTile
            label="Run / セッション"
            value={`${k.runs} / ${k.sessions}`}
            note={Object.entries(k.runs_by_agent).map(([a, n]) => `${a} ${n}`).join(" · ")}
          />
          <StatTile
            label="コスト合計"
            value={k.cost_sessions ? usd(k.cost_usd) : "—"}
            note={`セッションあたり ${usd(k.avg_cost_per_session)}`}
          />
          <StatTile label="キャッシュヒット率" value={pct(k.cache_hit_rate)} />
          <StatTile label="沼り率" value={pct(k.struggle_rate)} note={`${k.struggles} / ${k.sessions} セッション`} />
          <StatTile label="人間の介入" value={int(k.interventions)} note={`拒否 ${k.rejects} · 中断 ${k.aborts}`} />
          <StatTile label="AI 実稼働" value={duration(k.ai_time_ms)} note={`待ち・離席 ${duration(k.wait_time_ms)}`} />
        </div>
      )}

      <Card
        title="推移"
        sub="縦線は変更の記録（devmem note）とルールファイルの変更。コストを報告しないエージェント（Codex）は空白になります。"
        actions={
          <>
            <Select
              label="指標"
              value={prefs.metric}
              options={Object.entries(METRICS).map(([v, m]) => [v as MetricKey, m.label] as const)}
              onChange={(metric) => set({ metric })}
            />
            <Select
              label="分け方"
              value={prefs.seriesBy}
              options={[["none", "まとめる"], ["agent", "エージェント別"], ["mode", "モード別"]] as const}
              onChange={(seriesBy) => set({ seriesBy })}
            />
          </>
        }
      >
        <div className={series.loading ? "loading" : undefined}>
          {series.data && (
            <LineChart
              series={toSeries(series.data, prefs.metric, metric.label)}
              markers={toMarkers(series.data, filters.granularity)}
              format={metric.format}
              yMax={metric.unit === "ratio" ? 1 : undefined}
            />
          )}
        </div>
      </Card>

      <Card
        title="変更の前後比較"
        sub="変更の記録とルールファイルの変更を境に、前後のセッションを比べます"
        actions={
          <Select
            label="比べる幅"
            value={prefs.window}
            options={[["days:7", "前後 7 日"], ["days:14", "前後 14 日"], ["sessions:10", "前後 10 セッション"]] as const}
            onChange={(window) => set({ window })}
          />
        }
      >
        {beforeAfter.data?.length ? <BeforeAfterTable rows={beforeAfter.data} /> : <Empty>この期間に変更の記録はありません</Empty>}
      </Card>

      <Card title="変更の記録">
        {annotations.data?.length ? (
          <table>
            <tbody>
              {[...annotations.data].reverse().map((a) => (
                <tr key={a.id}>
                  <td className="muted">{dateTime(a.created_at)}</td>
                  <td>
                    <Tag>{a.category}</Tag>
                  </td>
                  <td>{a.note}</td>
                  <td className="muted">{a.project ?? "全体"}</td>
                  <td className="num">
                    <button onClick={() => api.deleteAnnotation(a.id).then(reloadMarks)}>削除</button>
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        ) : (
          <Empty>記録はまだありません</Empty>
        )}
        <AnnotationForm projects={summary.data?.projects ?? []} defaultProject={filters.project} onSaved={reloadMarks} />
      </Card>

      <Card
        title="グループ比較"
        actions={
          <Select
            label="グループ"
            value={prefs.groupBy}
            options={[["agent", "エージェント"], ["mode", "モード"], ["project", "プロジェクト"], ["rules_hash", "ルール (rules_hash)"]] as const}
            onChange={(groupBy) => set({ groupBy })}
          />
        }
      >
        {summary.data?.groups.length ? (
          <KpiTable first={prefs.groupBy} rows={summary.data.groups.map((g) => ({ key: g.key, label: g.key, kpis: g.kpis }))} />
        ) : (
          <Empty>データなし</Empty>
        )}
      </Card>
    </>
  );
}

function toSeries(ts: TimeseriesResponse, metric: MetricKey, label: string): LineSeries[] {
  const groups = [...new Set(ts.points.map((p) => p.group))];
  return groups.map((g) => ({
    key: g,
    name: g === "all" ? label : g,
    points: ts.points.filter((p) => p.group === g).map((p) => ({ x: p.bucket, y: metricValue(p.kpis, metric) })),
  }));
}

function toMarkers(ts: TimeseriesResponse, granularity: Filters["granularity"]): Marker[] {
  return [
    ...ts.annotations.map((a) => ({ x: bucketOf(a.created_at, granularity), label: `(${a.category}) ${a.note}` })),
    ...ts.boundaries.filter((b) => b.kind === "rules_change").map((b) => ({ x: bucketOf(b.at, granularity), label: b.label })),
  ];
}

function BeforeAfterTable({ rows }: { rows: BeforeAfter[] }) {
  return (
    <div className="scroll">
      <table>
        <thead>
          <tr>
            <th>日時</th>
            <th>変更</th>
            <th />
            {KPI_HEAD.slice(1).map((h) => (
              <th key={h} className="num">
                {h}
              </th>
            ))}
          </tr>
        </thead>
        <tbody>
          {rows.flatMap((b, i) =>
            (["前", "後"] as const).map((side) => {
              const k = side === "前" ? b.before : b.after;
              return (
                <tr key={`${i}-${side}`} className={side === "後" ? "pair-end" : undefined}>
                  {side === "前" ? (
                    <>
                      <td rowSpan={2}>{dateTime(b.at)}</td>
                      <td rowSpan={2}>
                        <Tag>{b.kind === "annotation" ? b.category : "rules_hash"}</Tag> {b.label}
                      </td>
                    </>
                  ) : null}
                  <td className="muted">
                    {side} ({k.sessions})
                  </td>
                  {kpiCells(k)
                    .slice(1)
                    .map((c, j) => (
                      <td key={j} className="num">
                        {c}
                      </td>
                    ))}
                </tr>
              );
            }),
          )}
        </tbody>
      </table>
    </div>
  );
}

function AnnotationForm({ projects, defaultProject, onSaved }: {
  projects: string[];
  defaultProject: string;
  onSaved: () => void;
}) {
  const [note, setNote] = useState("");
  const [category, setCategory] = useState<Category>("workflow");
  const [project, setProject] = useState(defaultProject);
  const [error, setError] = useState<string | null>(null);

  const submit = async (e: FormEvent) => {
    e.preventDefault();
    try {
      await api.createAnnotation(note, category, project || null);
      setNote("");
      setError(null);
      onSaved();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    }
  };

  return (
    <form className="inline-form" onSubmit={submit}>
      <input
        value={note}
        onChange={(e) => setNote(e.target.value)}
        required
        placeholder="例: CLAUDE.md にテスト先行ルールを追加"
        aria-label="変更の内容"
      />
      <select value={category} onChange={(e) => setCategory(e.target.value as Category)} aria-label="種類">
        {CATEGORIES.map((c) => (
          <option key={c}>{c}</option>
        ))}
      </select>
      <select value={project} onChange={(e) => setProject(e.target.value)} aria-label="対象">
        <option value="">全プロジェクト</option>
        {projects.map((p) => (
          <option key={p}>{p}</option>
        ))}
      </select>
      <button className="primary" type="submit">
        記録する
      </button>
      {error && <span className="error-text">{error}</span>}
    </form>
  );
}
