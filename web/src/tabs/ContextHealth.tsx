import type { ContextHealthResponse, WorkStats } from "../api/types";
import { BarChart } from "../components/charts/BarChart";
import { LineChart } from "../components/charts/LineChart";
import { Card } from "../components/ui";
import { useApi } from "../hooks/useApi";
import { useI18n } from "../i18n";
import { buildQuery, type Filters } from "../lib/filters";
import { int, num, pct, usd } from "../lib/format";

export function ContextHealth({ filters }: { filters: Filters }) {
  const { t } = useI18n();
  const { data, loading } = useApi<ContextHealthResponse>("/api/context-health?" + buildQuery(filters));
  if (!data) return null;
  const { plan_then_edit, edit_only } = data.plan_vs_edit;

  return (
    <div className={loading ? "loading" : undefined}>
      <Card title={t.cacheTrend} sub={t.cacheTrendSub}>
        <LineChart
          series={[{ key: "all", name: t.cacheTrend, points: data.cache.map((c) => ({ x: c.bucket, y: c.cache_hit_rate })) }]}
          format={pct}
          yMax={1}
        />
      </Card>

      {/* Cost and error rate have different scales: two charts, never a dual axis. */}
      <div className="grid-2">
        <Card title={t.bandCost} sub={t.bandCostSub}>
          <BarChart
            name={t.costPerTurn}
            format={usd}
            bars={data.bands.map((b) => ({ label: b.band, value: b.avg_cost_usd, note: t.nTurns(b.turns) }))}
          />
        </Card>
        <Card title={t.bandError} sub={t.bandErrorSub}>
          <BarChart
            name={t.errorRate}
            format={pct}
            bars={data.bands.map((b) => ({ label: b.band, value: b.error_rate, note: t.nOfCalls(b.tool_errors, b.tool_calls) }))}
          />
        </Card>
      </div>
      {data.clear_hint != null && (
        <div className="callout" role="note">
          <span aria-hidden="true">▲ </span>
          {t.clearHint(data.clear_hint)}
        </div>
      )}

      <Card title={t.planVsEdit} sub={t.planVsEditSub}>
        <div className="scroll">
          <table>
            <thead>
              <tr>
                <th />
                {t.planHead.map((h) => (
                  <th key={h} className="num">
                    {h}
                  </th>
                ))}
              </tr>
            </thead>
            <tbody>
              <WorkRow label={t.planThenEdit} w={plan_then_edit} />
              <WorkRow label={t.editOnly} w={edit_only} />
            </tbody>
          </table>
        </div>
      </Card>
    </div>
  );
}

const WorkRow = ({ label, w }: { label: string; w: WorkStats }) => (
  <tr>
    <td>{label}</td>
    {[int(w.works), usd(w.avg_cost_usd), num(w.avg_turns), num(w.avg_interventions), pct(w.avg_tool_error_rate)].map((c, i) => (
      <td key={i} className="num">
        {c}
      </td>
    ))}
  </tr>
);
