// Display formatting. `null` means "unknown" and renders as an em dash.

type Maybe = number | null | undefined;
const DASH = "—";

export const usd = (v: Maybe): string =>
  v == null ? DASH : "$" + (Math.abs(v) >= 1000 ? (v / 1000).toFixed(1) + "K" : v.toFixed(2));

export const pct = (v: Maybe): string => (v == null ? DASH : (v * 100).toFixed(1) + "%");

/** Compact count: 950, 1.2K, 3.4M; one decimal below 1,000. */
export const num = (v: Maybe): string => {
  if (v == null) return DASH;
  if (Math.abs(v) >= 1e6) return (v / 1e6).toFixed(1) + "M";
  if (Math.abs(v) >= 1e3) return (v / 1e3).toFixed(1) + "K";
  return String(Math.round(v * 10) / 10);
};

export const int = (v: Maybe): string => (v == null ? DASH : Math.round(v).toLocaleString());

/** 45s, 2m14s, 1h02m */
export const duration = (ms: Maybe): string => {
  if (ms == null) return DASH;
  const s = Math.round(ms / 1000);
  if (s < 60) return `${s}s`;
  if (s < 3600) return `${Math.floor(s / 60)}m${String(s % 60).padStart(2, "0")}s`;
  return `${Math.floor(s / 3600)}h${String(Math.floor((s % 3600) / 60)).padStart(2, "0")}m`;
};

export const shortDate = (iso: string): string =>
  new Date(iso).toLocaleDateString(undefined, { month: "2-digit", day: "2-digit" });

export const dateTime = (iso: string): string =>
  new Date(iso).toLocaleString(undefined, {
    month: "2-digit",
    day: "2-digit",
    hour: "2-digit",
    minute: "2-digit",
  });

export const timeOfDay = (iso: string): string =>
  new Date(iso).toLocaleTimeString(undefined, { hour: "2-digit", minute: "2-digit" });

/** Local calendar date as YYYY-MM-DD. */
export const isoDate = (d: Date): string =>
  `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, "0")}-${String(d.getDate()).padStart(2, "0")}`;

/** The local bucket (day, or Monday of the week) a timestamp falls in; matches analytics::bucket. */
export const bucketOf = (iso: string, granularity: "day" | "week"): string => {
  const d = new Date(iso);
  if (granularity === "week") d.setDate(d.getDate() - ((d.getDay() + 6) % 7));
  return isoDate(d);
};

/** A bucket key (YYYY-MM-DD) parsed as local midnight. */
export const bucketDate = (bucket: string): Date => new Date(`${bucket}T00:00`);
