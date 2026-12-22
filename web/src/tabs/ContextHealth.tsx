import type { ContextHealthResponse, WorkStats } from "../api/types";
import { BarChart } from "../components/charts/BarChart";
import { LineChart } from "../components/charts/LineChart";
import { Card } from "../components/ui";
import { useApi } from "../hooks/useApi";
import { buildQuery, type Filters } from "../lib/filters";
import { int, num, pct, usd } from "../lib/format";

export function ContextHealth({ filters }: { filters: Filters }) {
  const { data, loading } = useApi<ContextHealthResponse>("/api/context-health?" + buildQuery(filters));
  if (!data) return null;
  const { plan_then_edit, edit_only } = data.plan_vs_edit;

  return (
    <div className={loading ? "loading" : undefined}>
      <Card title="キャッシュヒット率の推移" sub="cache_read ÷ (input + cache_read + cache_creation)">
        <LineChart
          series={[{ key: "all", name: "キャッシュヒット率", points: data.cache.map((c) => ({ x: c.bucket, y: c.cache_hit_rate })) }]}
          format={pct}
          yMax={1}
        />
      </Card>

      {/* Cost and error rate have different scales: two charts, never a dual axis. */}
      <div className="grid-2">
        <Card title="ターン番号帯ごとの 1 ターンあたりコスト" sub="セッションの何ターン目か（コストを報告するエージェントのみ）">
          <BarChart
            name="コスト/ターン"
            format={usd}
            bars={data.bands.map((b) => ({ label: b.band, value: b.avg_cost_usd, note: `${b.turns} ターン` }))}
          />
        </Card>
        <Card title="ターン番号帯ごとのツールエラー率" sub="失敗したツール結果の割合">
          <BarChart
            name="エラー率"
            format={pct}
            bars={data.bands.map((b) => ({ label: b.band, value: b.error_rate, note: `${b.tool_errors}/${b.tool_calls} 回` }))}
          />
        </Card>
      </div>
      {data.clear_hint != null && (
        <div className="callout" role="note">
          <span aria-hidden="true">▲ </span>
          {data.clear_hint} ターンを超えるとコストかエラー率が跳ね上がっています。{data.clear_hint} ターン前後での /clear
          を検討してください。
        </div>
      )}

      <Card title="plan → edit と、いきなり edit" sub="同じプロジェクト・ブランチの Run を 1 つの作業として比べます（main などは除く）">
        <div className="scroll">
          <table>
            <thead>
              <tr>
                <th />
                {["作業数", "コスト/作業", "ターン/作業", "介入/作業", "ツールエラー率"].map((h) => (
                  <th key={h} className="num">
                    {h}
                  </th>
                ))}
              </tr>
            </thead>
            <tbody>
              <WorkRow label="plan → edit" w={plan_then_edit} />
              <WorkRow label="いきなり edit" w={edit_only} />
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
