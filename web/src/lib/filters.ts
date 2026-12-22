import type { Granularity } from "../api/types";
import { bucketDate, isoDate } from "./format";

/** The filter row that scopes every chart and table on the page. */
export interface Filters {
  /** Preset length in days, used when `from` is not set. */
  days: number;
  from: string | null;
  to: string | null;
  project: string;
  granularity: Granularity;
}

export const DEFAULT_FILTERS: Filters = { days: 30, from: null, to: null, project: "", granularity: "day" };

/** Query string for the API: `from`/`to` are inclusive local dates. */
export function buildQuery(f: Filters, extra: Record<string, string> = {}): string {
  const to = f.to ? bucketDate(f.to) : new Date();
  const from = f.from ? bucketDate(f.from) : new Date(to.getTime() - (f.days - 1) * 86_400_000);
  const params = new URLSearchParams({ from: isoDate(from), to: isoDate(to), granularity: f.granularity, ...extra });
  if (f.project) params.set("project", f.project);
  return params.toString();
}
