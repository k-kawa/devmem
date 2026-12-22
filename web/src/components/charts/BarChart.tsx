import { useState } from "react";
import { niceMax } from "../../lib/chart";
import { useWidth } from "../../hooks/useWidth";
import { Empty, TableView } from "../ui";
import { Tooltip, type TooltipState } from "./Tooltip";
import { useI18n } from "../../i18n";

export interface Bar {
  label: string;
  value: number | null;
  /** Shown in the tooltip next to the value, e.g. the sample size. */
  note?: string;
}

const M = { l: 52, r: 8, t: 18, b: 24 };

/** Single-series column chart: <=24px columns, 4px rounded tops, per-column hover. */
export function BarChart({ bars, format, name, height = 180 }: {
  bars: Bar[];
  format: (v: number) => string;
  name: string;
  height?: number;
}) {
  const { t } = useI18n();
  const [ref, width] = useWidth<HTMLDivElement>();
  const [hover, setHover] = useState<number | null>(null);
  const hasData = bars.some((b) => b.value != null);

  const W = Math.max(width, 240);
  const iw = W - M.l - M.r;
  const ih = height - M.t - M.b;
  const band = iw / Math.max(1, bars.length);
  const bw = Math.min(24, band * 0.6);
  const max = niceMax(Math.max(0, ...bars.map((b) => b.value ?? 0)));
  const y = (v: number) => M.t + ih - (v / max) * ih;
  const cx = (i: number) => M.l + band * i + band / 2;

  const hovered = hover == null ? undefined : bars[hover];
  const tip: TooltipState | null =
    hover == null || hovered?.value == null
      ? null
      : {
          x: cx(hover),
          y: M.t,
          title: hovered.label,
          rows: [{ color: "var(--s1)", name: hovered.note ?? name, value: format(hovered.value) }],
        };

  return (
    <div>
      <div className="chart" ref={ref}>
        {!hasData ? (
          <Empty>{t.noData}</Empty>
        ) : (
          <svg viewBox={`0 0 ${W} ${height}`} height={height} role="img" aria-label={name}>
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
            {bars.map((b, i) => {
              const x = cx(i);
              const base = M.t + ih;
              const h = b.value == null ? 0 : Math.max(1, base - y(b.value));
              const top = base - h;
              const r = Math.min(4, h);
              return (
                <g key={b.label}>
                  <text x={x} y={height - 6} textAnchor="middle">
                    {b.label}
                  </text>
                  {b.value != null && (
                    <>
                      <path
                        d={`M${x - bw / 2},${base} V${top + r} q0,-${r} ${r},-${r} H${x + bw / 2 - r} q${r},0 ${r},${r} V${base} Z`}
                        fill="var(--s1)"
                        opacity={hover == null || hover === i ? 1 : 0.6}
                      />
                      <text x={x} y={top - 5} textAnchor="middle">
                        {format(b.value)}
                      </text>
                      <rect
                        x={x - band / 2}
                        y={M.t}
                        width={band}
                        height={ih}
                        fill="transparent"
                        tabIndex={0}
                        aria-label={`${b.label}: ${format(b.value)}`}
                        onPointerMove={() => setHover(i)}
                        onPointerLeave={() => setHover(null)}
                        onFocus={() => setHover(i)}
                        onBlur={() => setHover(null)}
                      />
                    </>
                  )}
                </g>
              );
            })}
          </svg>
        )}
        <Tooltip tip={tip} containerWidth={W} />
      </div>
      <TableView head={["", name]} rows={bars.map((b) => [b.label, b.value == null ? "—" : format(b.value)])} />
    </div>
  );
}
