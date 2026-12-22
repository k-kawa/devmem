import type { ModelRow, ToolsResponse } from "../api/types";
import { Card, Empty, InlineBar, Tag } from "../components/ui";
import { useApi } from "../hooks/useApi";
import { buildQuery, type Filters } from "../lib/filters";
import { duration, int, num, pct, usd } from "../lib/format";

const cacheRate = (m: ModelRow) => {
  const d = m.tokens.input + m.tokens.cache_read + m.tokens.cache_creation;
  return d ? m.tokens.cache_read / d : null;
};

export function ToolsModels({ filters }: { filters: Filters }) {
  const models = useApi<ModelRow[]>("/api/models?" + buildQuery(filters));
  const tools = useApi<ToolsResponse>("/api/tools?" + buildQuery(filters));
  const maxCost = Math.max(0, ...(models.data ?? []).map((m) => m.cost_usd));
  const maxCalls = Math.max(0, ...(tools.data?.tools ?? []).map((t) => t.calls));

  return (
    <>
      <Card title="モデル別">
        {models.data?.length ? (
          <div className="scroll">
            <table>
              <thead>
                <tr>
                  <th>モデル</th>
                  <th>エージェント</th>
                  <th className="bar-cell">コスト</th>
                  {["コスト", "リクエスト", "入力", "出力", "キャッシュ読込", "キャッシュ作成", "キャッシュ率"].map((h) => (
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
          <Empty>データなし</Empty>
        )}
      </Card>

      <Card title="ツール・MCP・スキル別" sub="呼び出しの多い順">
        {tools.data?.tools.length ? (
          <div className="scroll">
            <table>
              <thead>
                <tr>
                  <th>名前</th>
                  <th>種類</th>
                  <th className="bar-cell">呼び出し</th>
                  {["回数", "失敗", "エラー率", "平均所要", "セッション"].map((h) => (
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
          <Empty>データなし</Empty>
        )}
      </Card>

      <Card
        title="設定済みの MCP サーバーとスキル"
        sub="~/.claude.json、~/.claude/skills、~/.codex/config.toml、~/.codex/skills から。使われていない順"
      >
        {tools.data?.extensions.length ? (
          <table>
            <thead>
              <tr>
                <th>名前</th>
                <th>種類</th>
                <th>エージェント</th>
                <th className="num">この期間の呼び出し</th>
              </tr>
            </thead>
            <tbody>
              {tools.data.extensions.map((x) => (
                <tr key={`${x.agent}/${x.kind}/${x.name}`}>
                  <td>{x.name}</td>
                  <td>{x.kind}</td>
                  <td>{x.agent}</td>
                  <td className="num">{x.calls ? int(x.calls) : <Tag tone="warning">未使用</Tag>}</td>
                </tr>
              ))}
            </tbody>
          </table>
        ) : (
          <Empty>見つかりませんでした</Empty>
        )}
      </Card>
    </>
  );
}
