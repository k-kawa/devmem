import type { Kpis } from "../api/types";
import { useI18n } from "../i18n";
import { int, num, pct, usd } from "../lib/format";

export const kpiCells = (k: Kpis): string[] => [
  int(k.sessions),
  k.cost_sessions ? usd(k.cost_usd) : "—",
  usd(k.avg_cost_per_session),
  num(k.avg_turns),
  pct(k.cache_hit_rate),
  pct(k.struggle_rate),
  pct(k.tool_error_rate),
  int(k.interventions),
];

/** Rows of KPIs side by side (groups, Before/After). */
export function KpiTable({ first, rows }: { first: string; rows: { key: string; label: string; kpis: Kpis }[] }) {
  const { t } = useI18n();
  return (
    <div className="scroll">
      <table>
        <thead>
          <tr>
            <th>{first}</th>
            {t.kpiHead.map((h) => (
              <th key={h} className="num">
                {h}
              </th>
            ))}
          </tr>
        </thead>
        <tbody>
          {rows.map((r) => (
            <tr key={r.key}>
              <td>{r.label}</td>
              {kpiCells(r.kpis).map((c, i) => (
                <td key={i} className="num">
                  {c}
                </td>
              ))}
            </tr>
          ))}
        </tbody>
      </table>
    </div>
  );
}
