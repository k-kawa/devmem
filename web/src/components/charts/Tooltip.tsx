import { useLayoutEffect, useRef, useState } from "react";

export interface TooltipRow {
  color: string;
  name: string;
  value: string;
}

export interface TooltipState {
  x: number;
  y: number;
  title: string;
  rows: TooltipRow[];
}

/** Hover readout: value first (strong), series name second, keyed by a line of the series color. */
export function Tooltip({ tip, containerWidth }: { tip: TooltipState | null; containerWidth: number }) {
  const ref = useRef<HTMLDivElement>(null);
  const [width, setWidth] = useState(0);
  useLayoutEffect(() => {
    if (ref.current) setWidth(ref.current.offsetWidth);
  }, [tip]);
  if (!tip) return null;
  const left = Math.min(Math.max(0, tip.x + 12), Math.max(0, containerWidth - width));
  return (
    <div ref={ref} className="tip" role="status" style={{ left, top: Math.max(0, tip.y - 10) }}>
      <div className="tip-title">{tip.title}</div>
      {tip.rows.map((r, i) => (
        <div key={i} className="tip-row">
          <i className="key" style={{ background: r.color }} />
          <b>{r.value}</b>
          <span>{r.name}</span>
        </div>
      ))}
    </div>
  );
}
