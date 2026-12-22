// Mirrors the JSON produced by src/stats.rs and src/analytics.rs (serde).
// Timestamps are RFC 3339 strings; buckets are YYYY-MM-DD local dates.

export type Agent = "claude" | "codex" | "other";
export type Mode = "plan" | "edit" | "review" | "other";
export type Category = "rules" | "workflow" | "tool" | "model" | "other";
export type GroupBy = "none" | "agent" | "mode" | "project" | "rules_hash";
export type Granularity = "day" | "week";

export interface Tokens {
  input: number;
  output: number;
  cache_read: number;
  cache_creation: number;
}

export interface Kpis {
  runs: number;
  runs_by_agent: Record<string, number>;
  sessions: number;
  turns: number;
  avg_turns: number | null;
  cost_usd: number;
  cost_sessions: number;
  avg_cost_per_session: number | null;
  tokens: Tokens;
  cache_hit_rate: number | null;
  struggles: number;
  struggle_rate: number | null;
  interventions: number;
  rejects: number;
  aborts: number;
  ai_time_ms: number;
  wait_time_ms: number;
  tool_calls: number;
  tool_errors: number;
  tool_error_rate: number | null;
  lines_added: number;
  lines_deleted: number;
}

export interface Run {
  id: string;
  agent: Agent;
  project: string;
  branch: string | null;
  start_commit: string | null;
  end_commit: string | null;
  title: string | null;
  mode: Mode;
  status: "running" | "completed" | "aborted";
  rules_hash: string | null;
  rules_bytes: number;
  lines_added: number;
  lines_deleted: number;
  started_at: string;
  ended_at: string | null;
  /** Launch directory relative to the repository root ("" = root, null outside git). */
  workdir: string | null;
}

export interface SessionKpi {
  turns: number;
  ai_time_ms: number;
  wait_time_ms: number;
  interventions: number;
  rejects: number;
  aborts: number;
  api_requests: number;
  api_errors: number;
  tokens: Tokens;
  cost_usd: number;
  cache_hit_rate: number | null;
  tool_calls: number;
  tool_errors: number;
  max_error_streak: [string, number] | null;
  from_metrics: boolean;
  cost_reported: boolean;
}

export interface Reason {
  kind: "tool_error_loop" | "user_reject" | "high_turns" | "high_cost";
  label: string;
}

export interface Session {
  key: string;
  run_id: string;
  session_id: string | null;
  agent: Agent;
  project: string;
  branch: string | null;
  mode: Mode;
  rules_hash: string | null;
  started_at: string;
  ended_at: string;
  kpi: SessionKpi;
  reasons: Reason[];
}

export interface ToolCall {
  name: string;
  mcp_server: string | null;
  skill: string | null;
  success: boolean;
  duration_ms: number;
  at: string;
}

export interface Turn {
  index: number;
  has_prompt: boolean;
  started_at: string;
  ended_at: string;
  duration_ms: number;
  wait_ms: number;
  api_requests: number;
  api_errors: number;
  tokens: Tokens;
  cost_usd: number;
  ai_time_ms: number;
  tools: ToolCall[];
  tool_errors: number;
  interventions: number;
  rejects: number;
  aborts: number;
}

export interface Annotation {
  id: number;
  project: string | null;
  category: Category;
  note: string;
  created_at: string;
}

export interface Group {
  key: string;
  first_seen: string;
  kpis: Kpis;
}

export interface SummaryResponse {
  from: string;
  to: string;
  totals: Kpis;
  groups: Group[];
  projects: string[];
}

export interface SeriesPoint {
  bucket: string;
  group: string;
  kpis: Kpis;
}

export interface Boundary {
  kind: "annotation" | "rules_change";
  at: string;
  project: string | null;
  label: string;
  category: Category | null;
  annotation_id: number | null;
  rules_hash: string | null;
  rules_bytes: number | null;
  prev_rules_hash: string | null;
  prev_rules_bytes: number | null;
}

export interface TimeseriesResponse {
  points: SeriesPoint[];
  annotations: Annotation[];
  boundaries: Boundary[];
}

export interface BeforeAfter extends Boundary {
  before: Kpis;
  after: Kpis;
}

export interface RunListItem {
  run: Run;
  kpis: Kpis;
  sessions: Session[];
}

export interface TimelineResponse {
  run: Run;
  kpis: Kpis;
  sessions: { session: Session; turns: Turn[] }[];
}

export interface CachePoint {
  bucket: string;
  cache_hit_rate: number | null;
  tokens: Tokens;
}

export interface BandStat {
  band: string;
  first_turn: number;
  turns: number;
  avg_tokens: number | null;
  avg_cost_usd: number | null;
  tool_calls: number;
  tool_errors: number;
  error_rate: number | null;
}

export interface WorkStats {
  works: number;
  avg_cost_usd: number | null;
  avg_turns: number | null;
  avg_interventions: number | null;
  avg_tool_error_rate: number | null;
}

export interface ContextHealthResponse {
  cache: CachePoint[];
  clear_hint: number | null;
  bands: BandStat[];
  plan_vs_edit: { plan_then_edit: WorkStats; edit_only: WorkStats };
}

export interface ModelRow {
  model: string;
  agent: Agent;
  requests: number;
  errors: number;
  tokens: Tokens;
  cost_usd: number;
}

export interface ToolRow {
  name: string;
  kind: "builtin" | "mcp" | "skill";
  mcp_server: string | null;
  skill: string | null;
  calls: number;
  errors: number;
  error_rate: number | null;
  avg_duration_ms: number | null;
  sessions: number;
}

export interface Extension {
  agent: Agent;
  kind: "mcp" | "skill";
  name: string;
  calls: number;
}

export interface ToolsResponse {
  tools: ToolRow[];
  extensions: Extension[];
}
