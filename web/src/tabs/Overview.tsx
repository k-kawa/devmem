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
import { KpiTable, kpiCells } from "../components/KpiTable";
import { Card, Empty, Select, StatTile, Tag } from "../components/ui";
import { useApi } from "../hooks/useApi";
import { useStoredState } from "../hooks/useStoredState";
import { useI18n, type Messages } from "../i18n";
import { buildQuery, type Filters } from "../lib/filters";
import { bucketOf, dateTime, duration, int, num, pct, usd } from "../lib/format";

type MetricKey = keyof Messages["metrics"];

const METRICS: Record<MetricKey, { format: (v: number) => string; unit?: "ratio" }> = {
  avg_cost_per_session: { format: usd },
  cost_usd: { format: usd },
  avg_turns: { format: num },
  cache_hit_rate: { format: pct, unit: "ratio" },
  struggle_rate: { format: pct, unit: "ratio" },
  tool_error_rate: { format: pct, unit: "ratio" },
  interventions: { format: int },
  sessions: { format: int },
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
  const { t } = useI18n();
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
  const metric = METRICS[prefs.metric] ?? METRICS.avg_cost_per_session;
  const metricLabel = t.metrics[prefs.metric] ?? t.metrics.avg_cost_per_session;

  return (
    <>
      {k && (
        <div className={`tiles${summary.loading ? " loading" : ""}`}>
          <StatTile
            label={t.tileRuns}
            value={`${k.runs} / ${k.sessions}`}
            note={Object.entries(k.runs_by_agent).map(([a, n]) => `${a} ${n}`).join(" · ")}
          />
          <StatTile
            label={t.tileCost}
            value={k.cost_sessions ? usd(k.cost_usd) : "—"}
            note={t.tileCostNote(usd(k.avg_cost_per_session))}
          />
          <StatTile label={t.tileCache} value={pct(k.cache_hit_rate)} />
          <StatTile label={t.tileStruggle} value={pct(k.struggle_rate)} note={t.tileStruggleNote(k.struggles, k.sessions)} />
          <StatTile label={t.tileInterventions} value={int(k.interventions)} note={t.tileInterventionsNote(k.rejects, k.aborts)} />
          <StatTile label={t.tileAiTime} value={duration(k.ai_time_ms)} note={t.tileAiTimeNote(duration(k.wait_time_ms))} />
        </div>
      )}

      <Card
        title={t.trend}
        sub={t.trendSub}
        actions={
          <>
            <Select
              label={t.metric}
              value={prefs.metric}
              options={(Object.keys(METRICS) as MetricKey[]).map((v) => [v, t.metrics[v]] as const)}
              onChange={(metric) => set({ metric })}
            />
            <Select
              label={t.splitBy}
              value={prefs.seriesBy}
              options={[["none", t.splitNone], ["agent", t.splitAgent], ["mode", t.splitMode]] as const}
              onChange={(seriesBy) => set({ seriesBy })}
            />
          </>
        }
      >
        <div className={series.loading ? "loading" : undefined}>
          {series.data && (
            <LineChart
              series={toSeries(series.data, prefs.metric, metricLabel)}
              markers={toMarkers(series.data, filters.granularity)}
              format={metric.format}
              yMax={metric.unit === "ratio" ? 1 : undefined}
            />
          )}
        </div>
      </Card>

      <Card
        title={t.beforeAfter}
        sub={t.beforeAfterSub}
        actions={
          <Select
            label={t.window}
            value={prefs.window}
            options={[["days:7", t.window7], ["days:14", t.window14], ["sessions:10", t.window10s]] as const}
            onChange={(window) => set({ window })}
          />
        }
      >
        {beforeAfter.data?.length ? <BeforeAfterTable rows={beforeAfter.data} /> : <Empty>{t.noChanges}</Empty>}
      </Card>

      <Card title={t.changes}>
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
                  <td className="muted">{a.project ?? t.global}</td>
                  <td className="num">
                    <button onClick={() => api.deleteAnnotation(a.id).then(reloadMarks)}>{t.delete}</button>
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        ) : (
          <Empty>{t.noNotes}</Empty>
        )}
        <AnnotationForm projects={summary.data?.projects ?? []} defaultProject={filters.project} onSaved={reloadMarks} />
      </Card>

      <Card
        title={t.groups}
        actions={
          <Select
            label={t.group}
            value={prefs.groupBy}
            options={
              [
                ["agent", t.groupAgent],
                ["mode", t.groupMode],
                ["project", t.groupProject],
                ["rules_hash", t.groupRules],
              ] as const
            }
            onChange={(groupBy) => set({ groupBy })}
          />
        }
      >
        {summary.data?.groups.length ? (
          <KpiTable first={prefs.groupBy} rows={summary.data.groups.map((g) => ({ key: g.key, label: g.key, kpis: g.kpis }))} />
        ) : (
          <Empty>{t.noData}</Empty>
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
  const { t } = useI18n();
  return (
    <div className="scroll">
      <table>
        <thead>
          <tr>
            <th>{t.when}</th>
            <th>{t.change}</th>
            <th />
            {t.kpiHead.slice(1).map((h) => (
              <th key={h} className="num">
                {h}
              </th>
            ))}
          </tr>
        </thead>
        <tbody>
          {rows.flatMap((b, i) =>
            (["before", "after"] as const).map((side) => {
              const k = side === "before" ? b.before : b.after;
              return (
                <tr key={`${i}-${side}`}>
                  {side === "before" ? (
                    <>
                      <td rowSpan={2}>{dateTime(b.at)}</td>
                      <td rowSpan={2}>
                        <Tag>{b.kind === "annotation" ? b.category : "rules_hash"}</Tag> {b.label}
                      </td>
                    </>
                  ) : null}
                  <td className="muted">
                    {side === "before" ? t.before : t.after} ({k.sessions})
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
  const { t } = useI18n();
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
        placeholder={t.notePlaceholder}
        aria-label={t.noteLabel}
      />
      <select value={category} onChange={(e) => setCategory(e.target.value as Category)} aria-label={t.category}>
        {CATEGORIES.map((c) => (
          <option key={c}>{c}</option>
        ))}
      </select>
      <select value={project} onChange={(e) => setProject(e.target.value)} aria-label={t.scope}>
        <option value="">{t.global}</option>
        {projects.map((p) => (
          <option key={p}>{p}</option>
        ))}
      </select>
      <button className="primary" type="submit">
        {t.record}
      </button>
      {error && <span className="error-text">{error}</span>}
    </form>
  );
}
