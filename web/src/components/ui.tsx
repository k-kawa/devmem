import type { ReactNode } from "react";
import { useI18n } from "../i18n";

export function Card({ title, sub, actions, children }: {
  title?: ReactNode;
  sub?: ReactNode;
  actions?: ReactNode;
  children: ReactNode;
}) {
  return (
    <section className="card">
      {(title || actions) && (
        <div className="row">
          {title && <h2>{title}</h2>}
          <span className="spacer" />
          {actions}
        </div>
      )}
      {sub && <p className="sub">{sub}</p>}
      {children}
    </section>
  );
}

export function StatTile({ label, value, note }: { label: string; value: ReactNode; note?: ReactNode }) {
  return (
    <div className="tile">
      <div className="label">{label}</div>
      <div className="value">{value}</div>
      {note && <div className="note">{note}</div>}
    </div>
  );
}

/** A pill. `error` and `warning` add an icon so the state never relies on color alone. */
export function Tag({ tone, children }: { tone?: "error" | "warning"; children: ReactNode }) {
  return <span className={`tag${tone ? ` ${tone}` : ""}`}>{children}</span>;
}

/** Magnitude bar for table cells (one series, one color). */
export function InlineBar({ value, max }: { value: number; max: number }) {
  const width = max > 0 && value > 0 ? Math.max(1, (value / max) * 100) : 0;
  return <div className="bar" style={{ width: `${width}%` }} />;
}

export function Select<V extends string>({ label, value, options, onChange }: {
  label: string;
  value: V;
  options: readonly (readonly [V, string])[];
  onChange: (v: V) => void;
}) {
  return (
    <label>
      {label}
      <select value={value} onChange={(e) => onChange(e.target.value as V)}>
        {options.map(([v, text]) => (
          <option key={v} value={v}>
            {text}
          </option>
        ))}
      </select>
    </label>
  );
}

export const Empty = ({ children }: { children: ReactNode }) => <div className="empty">{children}</div>;

/** The table twin of a chart: every value stays reachable without hovering. */
export function TableView({ head, rows }: { head: string[]; rows: ReactNode[][] }) {
  const { t } = useI18n();
  return (
    <details className="table-view">
      <summary>{t.tableView}</summary>
      <div className="scroll">
        <table>
          <thead>
            <tr>
              {head.map((h, i) => (
                <th key={i} className={i ? "num" : undefined}>
                  {h}
                </th>
              ))}
            </tr>
          </thead>
          <tbody>
            {rows.map((r, i) => (
              <tr key={i}>
                {r.map((c, j) => (
                  <td key={j} className={j ? "num" : undefined}>
                    {c}
                  </td>
                ))}
              </tr>
            ))}
          </tbody>
        </table>
      </div>
    </details>
  );
}
