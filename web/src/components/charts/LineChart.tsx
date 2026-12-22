import { useMemo, useState, type KeyboardEvent, type PointerEvent } from "react";
import { niceMax, seriesColor } from "../../lib/chart";
import { bucketDate, shortDate } from "../../lib/format";
import { useWidth } from "../../hooks/useWidth";
import { Empty, TableView } from "../ui";
import { Tooltip, type TooltipState } from "./Tooltip";
import { useI18n } from "../../i18n";

export interface LineSeries {
  /** Entity key; picks the color (claude, codex, plan, ...). */
  key: string;
  name: string;
  points: { x: string; y: number | null }[];
}

export interface Marker {
  x: string;
  label: string;
}

const M = { l: 52, r: 16, t: 12, b: 24 };

/**
 * One-axis line chart over date buckets (YYYY-MM-DD) with vertical markers
 * for annotations, a crosshair tooltip (pointer and arrow keys) and a table view.
 */
export function LineChart({ series, markers = [], format, yMax, height = 220 }: {
  series: LineSeries[];
  markers?: Marker[];
  format: (v: number) => string;
  yMax?: number;
  height?: number;
}) {
  const { t } = useI18n();
  const [ref, width] = useWidth<HTMLDivElement>();
  const [cursor, setCursor] = useState<number | null>(null);

  const xs = useMemo(
    () => [...new Set([...series.flatMap((s) => s.points.map((p) => p.x)), ...markers.map((m) => m.x)])].sort(),
    [series, markers],
  );
  const hasData = series.some((s) => s.points.some((p) => p.y != null));

  const W = Math.max(width, 280);
  const iw = W - M.l - M.r;
  const ih = height - M.t - M.b;
  const max = yMax ?? niceMax(Math.max(0, ...series.flatMap((s) => s.points.map((p) => p.y ?? 0))));
  const x = (i: number) => M.l + (xs.length <= 1 ? iw / 2 : (i / (xs.length - 1)) * iw);
  const y = (v: number) => M.t + ih - (v / max) * ih;
  const labelStep = Math.max(1, Math.ceil(xs.length / Math.max(2, Math.floor(iw / 70))));
  const valueAt = (s: LineSeries, d: string) => s.points.find((p) => p.x === d)?.y ?? null;

  const tip: TooltipState | null =
    cursor == null || xs[cursor] == null
      ? null
      : {
          x: x(cursor),
          y: M.t,
          title: shortDate(bucketDate(xs[cursor]!).toISOString()),
          rows: [
            ...series.map((s) => {
              const v = valueAt(s, xs[cursor]!);
              return { color: seriesColor(s.key), name: s.name, value: v == null ? "—" : format(v) };
            }),
            ...markers
              .filter((m) => m.x === xs[cursor])
              .map((m) => ({ color: "var(--muted)", name: m.label, value: "▼" })),
          ],
        };

  const onPointer = (e: PointerEvent<SVGRectElement>) => {
    const r = e.currentTarget.ownerSVGElement!.getBoundingClientRect();
    const px = ((e.clientX - r.left) * W) / r.width;
    const i = xs.length <= 1 ? 0 : Math.round(((px - M.l) / iw) * (xs.length - 1));
    setCursor(Math.max(0, Math.min(xs.length - 1, i)));
  };
  const onKey = (e: KeyboardEvent) => {
    const step = e.key === "ArrowRight" ? 1 : e.key === "ArrowLeft" ? -1 : 0;
    if (!step) return;
    e.preventDefault();
    setCursor((c) => Math.max(0, Math.min(xs.length - 1, (c ?? 0) + step)));
  };

  return (
    <div>
      {series.length > 1 && (
        <div className="legend">
          {series.map((s) => (
            <span key={s.key}>
              <i className="key" style={{ background: seriesColor(s.key) }} />
              {s.name}
            </span>
          ))}
        </div>
      )}
      <div className="chart" ref={ref}>
        {!hasData ? (
          <Empty>{t.noData}</Empty>
        ) : (
          <svg viewBox={`0 0 ${W} ${height}`} height={height} role="img" aria-label={t.chartLabel}>
            {[0, 1, 2, 3, 4].map((i) => {
              const v = (max * i) / 4;
              return (
                <g key={i}>
                  <line x1={M.l} x2={W - M.r} y1={y(v)} y2={y(v)} stroke={i ? "var(--grid)" : "var(--axis)"} />
                  <text x={M.l - 6} y={y(v) + 4} textAnchor="end">
                    {format(v)}
                  </text>
                </g>
              );
            })}
            {xs.map((d, i) =>
              // Every labelStep-th date plus the last one, skipping a regular
              // label that would sit right next to the last.
              (i % labelStep === 0 && xs.length - 1 - i >= labelStep / 2) || i === xs.length - 1 ? (
                <text key={d} x={x(i)} y={height - 6} textAnchor="middle">
                  {shortDate(bucketDate(d).toISOString())}
                </text>
              ) : null,
            )}
            {markers.map((m, i) => {
              const mx = x(xs.indexOf(m.x));
              return (
                <g key={i}>
                  <line x1={mx} x2={mx} y1={M.t} y2={M.t + ih} stroke="var(--muted)" />
                  <path d={`M${mx - 4},${M.t} h8 l-4,6 z`} fill="var(--muted)" />
                </g>
              );
            })}
            {series.map((s) => {
              const pts = s.points.filter((p) => p.y != null).map((p) => [x(xs.indexOf(p.x)), y(p.y!)] as const);
              return (
                <g key={s.key}>
                  {pts.length > 1 && (
                    <path
                      d={"M" + pts.map((p) => p.join(",")).join("L")}
                      fill="none"
                      stroke={seriesColor(s.key)}
                      strokeWidth={2}
                      strokeLinejoin="round"
                      strokeLinecap="round"
                    />
                  )}
                  {pts.length <= 40 &&
                    pts.map(([px, py], i) => (
                      <circle key={i} cx={px} cy={py} r={4} fill={seriesColor(s.key)} stroke="var(--surface)" strokeWidth={2} />
                    ))}
                </g>
              );
            })}
            {cursor != null && <line x1={x(cursor)} x2={x(cursor)} y1={M.t} y2={M.t + ih} stroke="var(--axis)" />}
            <rect
              x={M.l}
              y={M.t}
              width={iw}
              height={ih}
              fill="transparent"
              tabIndex={0}
              aria-label={t.chartKeys}
              onPointerMove={onPointer}
              onPointerLeave={() => setCursor(null)}
              onFocus={() => setCursor((c) => c ?? xs.length - 1)}
              onBlur={() => setCursor(null)}
              onKeyDown={onKey}
            />
          </svg>
        )}
        <Tooltip tip={tip} containerWidth={W} />
      </div>
      <TableView
        head={[t.date, ...series.map((s) => s.name)]}
        rows={xs.map((d) => [
          d,
          ...series.map((s) => {
            const v = valueAt(s, d);
            return v == null ? "—" : format(v);
          }),
        ])}
      />
    </div>
  );
}
