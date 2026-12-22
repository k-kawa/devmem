import type { ToolCall } from "../api/types";

/** Rounds an axis maximum up to 1, 2, 2.5 or 5 times a power of ten. */
export function niceMax(v: number): number {
  if (!(v > 0)) return 1;
  const p = Math.pow(10, Math.floor(Math.log10(v)));
  for (const m of [1, 2, 2.5, 5, 10]) if (m * p >= v) return m * p;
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
