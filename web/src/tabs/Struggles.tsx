import { useState, type ReactNode } from "react";
import { api } from "../api/client";
import type { Mode, Run, RunListItem, Session } from "../api/types";
import { Card, Empty, Tag } from "../components/ui";
import { useApi } from "../hooks/useApi";
import { useI18n } from "../i18n";
import { buildQuery, type Filters } from "../lib/filters";
import { dateTime, usd } from "../lib/format";
import { Timeline } from "./Timeline";

const MODES: Mode[] = ["plan", "edit", "review", "other"];

interface Selection {
  runId: string;
  sessionKey: string | null;
}

export function Struggles({ filters }: { filters: Filters }) {
  const { t } = useI18n();
  const struggles = useApi<Session[]>("/api/struggles?" + buildQuery(filters));
  const runs = useApi<RunListItem[]>("/api/runs?" + buildQuery(filters));
  const [selected, setSelected] = useState<Selection | null>(null);
  const isSelected = (runId: string, sessionKey: string | null) =>
    selected?.runId === runId && selected.sessionKey === sessionKey;

  return (
    <>
      <Card
        title={t.struggles}
        sub={t.strugglesSub}
      >
        {struggles.data?.length ? (
          <div className="scroll">
            <table>
              <thead>
                <tr>
                  <th>{t.when}</th>
                  <th>{t.agent}</th>
                  <th>{t.project}</th>
                  <th>{t.reasons}</th>
                  <th className="num">{t.turns}</th>
                  <th className="num">{t.cost}</th>
                </tr>
              </thead>
              <tbody>
                {struggles.data.map((s) => (
                  <ClickableRow
                    key={s.key}
                    selected={isSelected(s.run_id, s.key)}
                    onSelect={() => setSelected({ runId: s.run_id, sessionKey: s.key })}
                  >
                    <td>{dateTime(s.started_at)}</td>
                    <td>{s.agent}</td>
                    <td>
                      <ProjectBranch project={s.project} branch={s.branch} />
                    </td>
                    <td>
                      {s.reasons.map((r) => (
                        <Tag key={r.kind} tone="warning">
                          {r.label}
                        </Tag>
                      ))}
                    </td>
                    <td className="num">{s.kpi.turns}</td>
                    <td className="num">{s.kpi.cost_reported ? usd(s.kpi.cost_usd) : "—"}</td>
                  </ClickableRow>
                ))}
              </tbody>
            </table>
          </div>
        ) : (
          <Empty>{t.noStruggles}</Empty>
        )}
      </Card>

      <Card title={t.timeline}>
        {selected ? (
          <Timeline runId={selected.runId} sessionKey={selected.sessionKey} />
        ) : (
          <Empty>{t.timelineEmpty}</Empty>
        )}
      </Card>

      <Card title={t.runs} sub={t.runsSub}>
        {runs.data?.length ? (
          <div className="scroll">
            <table>
              <thead>
                <tr>
                  <th>{t.started}</th>
                  <th>{t.agent}</th>
                  <th>{t.project}</th>
                  <th>{t.mode}</th>
                  <th>{t.note}</th>
                  <th className="num">{t.sessions}</th>
                  <th className="num">{t.turns}</th>
                  <th className="num">{t.cost}</th>
                  <th className="num">{t.linesChanged}</th>
                </tr>
              </thead>
              <tbody>
                {runs.data.map(({ run, kpis }) => (
                  <ClickableRow
                    key={run.id}
                    selected={isSelected(run.id, null)}
                    onSelect={() => setSelected({ runId: run.id, sessionKey: null })}
                  >
                    <td>{dateTime(run.started_at)}</td>
                    <td>{run.agent}</td>
                    <td>
                      <ProjectBranch project={run.project} branch={run.branch} />
                    </td>
                    <td>
                      <RunModeSelect run={run} />
                    </td>
                    <td>
                      <RunTitleInput run={run} />
                    </td>
                    <td className="num">{kpis.sessions}</td>
                    <td className="num">{kpis.turns}</td>
                    <td className="num">{kpis.cost_sessions ? usd(kpis.cost_usd) : "—"}</td>
                    <td className="num">
                      +{run.lines_added}/-{run.lines_deleted}
                    </td>
                  </ClickableRow>
                ))}
              </tbody>
            </table>
          </div>
        ) : (
          <Empty>{t.noRuns}</Empty>
        )}
      </Card>
    </>
  );
}

function ClickableRow({ selected, onSelect, children }: {
  selected: boolean;
  onSelect: () => void;
  children: ReactNode;
}) {
  return (
    <tr
      className={`clickable${selected ? " selected" : ""}`}
      tabIndex={0}
      aria-selected={selected}
      onClick={(e) => {
        // Editing a field inside the row must not change the selection.
        if (!(e.target as HTMLElement).closest("input, select, button")) onSelect();
      }}
      onKeyDown={(e) => {
        if (e.key === "Enter" && e.target === e.currentTarget) onSelect();
      }}
    >
      {children}
    </tr>
  );
}

const ProjectBranch = ({ project, branch }: { project: string; branch: string | null }) => (
  <>
    {project}
    {branch && <span className="muted"> ({branch})</span>}
  </>
);

function RunModeSelect({ run }: { run: Run }) {
  const { t } = useI18n();
  const [mode, setMode] = useState(run.mode);
  return (
    <select
      aria-label={t.mode}
      value={mode}
      onChange={(e) => {
        const next = e.target.value as Mode;
        setMode(next);
        api.patchRun(run.id, { mode: next }).catch(() => setMode(run.mode));
      }}
    >
      {MODES.map((m) => (
        <option key={m}>{m}</option>
      ))}
    </select>
  );
}

function RunTitleInput({ run }: { run: Run }) {
  const { t } = useI18n();
  const [title, setTitle] = useState(run.title ?? "");
  return (
    <input
      className="title-input"
      aria-label={t.note}
      placeholder="—"
      value={title}
      onChange={(e) => setTitle(e.target.value)}
      onBlur={() => {
        if (title !== (run.title ?? "")) void api.patchRun(run.id, { title: title || null });
      }}
      onKeyDown={(e) => {
        if (e.key === "Enter") e.currentTarget.blur();
      }}
    />
  );
}
