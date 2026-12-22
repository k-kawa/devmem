import type { ModelRow, ToolsResponse } from "../api/types";
import { Card, Empty, InlineBar, Tag } from "../components/ui";
import { useApi } from "../hooks/useApi";
import { useI18n } from "../i18n";
import { buildQuery, type Filters } from "../lib/filters";
import { duration, int, num, pct, usd } from "../lib/format";

const cacheRate = (m: ModelRow) => {
  const d = m.tokens.input + m.tokens.cache_read + m.tokens.cache_creation;
  return d ? m.tokens.cache_read / d : null;
};

export function ToolsModels({ filters }: { filters: Filters }) {
  const { t: m } = useI18n();
  const models = useApi<ModelRow[]>("/api/models?" + buildQuery(filters));
  const tools = useApi<ToolsResponse>("/api/tools?" + buildQuery(filters));
  const maxCost = Math.max(0, ...(models.data ?? []).map((m) => m.cost_usd));
  const maxCalls = Math.max(0, ...(tools.data?.tools ?? []).map((t) => t.calls));

  return (
    <>
      <Card title={m.byModel}>
        {models.data?.length ? (
          <div className="scroll">
            <table>
              <thead>
                <tr>
                  <th>{m.model}</th>
                  <th>{m.agent}</th>
                  <th className="bar-cell">{m.cost}</th>
                  {m.modelHead.map((h) => (
                    <th key={h} className="num">
                      {h}
                    </th>
                  ))}
                </tr>
              </thead>
              <tbody>
                {models.data.map((m) => (
                  <tr key={`${m.agent}/${m.model}`}>
                    <td>{m.model}</td>
                    <td>{m.agent}</td>
                    <td className="bar-cell">
                      <InlineBar value={m.cost_usd} max={maxCost} />
                    </td>
                    {[
                      m.agent === "codex" && m.cost_usd === 0 ? "—" : usd(m.cost_usd),
                      int(m.requests),
                      num(m.tokens.input),
                      num(m.tokens.output),
                      num(m.tokens.cache_read),
                      num(m.tokens.cache_creation),
                      pct(cacheRate(m)),
                    ].map((c, i) => (
                      <td key={i} className="num">
                        {c}
                      </td>
                    ))}
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        ) : (
          <Empty>{m.noData}</Empty>
        )}
      </Card>

      <Card title={m.byTool} sub={m.byToolSub}>
        {tools.data?.tools.length ? (
          <div className="scroll">
            <table>
              <thead>
                <tr>
                  <th>{m.name}</th>
                  <th>{m.kind}</th>
                  <th className="bar-cell">{m.calls}</th>
                  {m.toolHead.map((h) => (
                    <th key={h} className="num">
                      {h}
                    </th>
                  ))}
                </tr>
              </thead>
              <tbody>
                {tools.data.tools.map((t) => (
                  <tr key={t.name}>
                    <td>{t.name}</td>
                    <td>
                      {t.kind}
                      {t.mcp_server && <span className="muted"> ({t.mcp_server})</span>}
                    </td>
                    <td className="bar-cell">
                      <InlineBar value={t.calls} max={maxCalls} />
                    </td>
                    <td className="num">{int(t.calls)}</td>
                    <td className="num">{t.errors ? <Tag tone="error">{t.errors}</Tag> : "0"}</td>
                    <td className="num">{pct(t.error_rate)}</td>
                    <td className="num">{duration(t.avg_duration_ms)}</td>
                    <td className="num">{t.sessions}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        ) : (
          <Empty>{m.noData}</Empty>
        )}
      </Card>

      <Card
        title={m.configured}
        sub={m.configuredSub}
      >
        {tools.data?.extensions.length ? (
          <table>
            <thead>
              <tr>
                <th>{m.name}</th>
                <th>{m.kind}</th>
                <th>{m.agent}</th>
                <th className="num">{m.callsInPeriod}</th>
              </tr>
            </thead>
            <tbody>
              {tools.data.extensions.map((x) => (
                <tr key={`${x.agent}/${x.kind}/${x.name}`}>
                  <td>{x.name}</td>
                  <td>{x.kind}</td>
                  <td>{x.agent}</td>
                  <td className="num">{x.calls ? int(x.calls) : <Tag tone="warning">{m.unused}</Tag>}</td>
                </tr>
              ))}
            </tbody>
          </table>
        ) : (
          <Empty>{m.notFound}</Empty>
        )}
      </Card>
    </>
  );
}
