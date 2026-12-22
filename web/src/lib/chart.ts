import type { ToolCall } from "../api/types";

/**
 * Rounds an axis maximum up so that its quarters (the 4 gridlines) are clean
 * numbers: 1, 2, 4, 6 or 8 times a power of ten.
 */
export function niceMax(v: number): number {
  if (!(v > 0)) return 1;
  const p = Math.pow(10, Math.floor(Math.log10(v)));
  // toPrecision drops float noise such as 6 * 0.1 = 0.6000000000000001.
  for (const m of [1, 2, 4, 6, 8, 10]) if (m * p >= v) return Number((m * p).toPrecision(12));
  return 10 * p;
}

// Categorical colors follow the entity, never its rank (CSS tokens --s1..--s4).
const SLOTS: Record<string, string> = {
  claude: "--s1",
  codex: "--s2",
  other: "--s3",
  plan: "--s1",
  edit: "--s2",
  review: "--s3",
  all: "--s1",
};
export const seriesColor = (key: string): string => `var(${SLOTS[key] ?? "--s4"})`;

export interface ToolGroup {
  name: string;
  count: number;
  errors: number;
}

/** Collapses consecutive calls of the same tool: Bash, Bash, Read -> Bash ×2, Read. */
export function groupConsecutive(calls: ToolCall[]): ToolGroup[] {
  const out: ToolGroup[] = [];
  for (const c of calls) {
    const last = out[out.length - 1];
    if (last && last.name === c.name) {
      last.count++;
      last.errors += c.success ? 0 : 1;
    } else {
      out.push({ name: c.name, count: 1, errors: c.success ? 0 : 1 });
    }
  }
  return out;
}

export const totalTokens = (t: { input: number; output: number; cache_read: number; cache_creation: number }) =>
  t.input + t.output + t.cache_read + t.cache_creation;
