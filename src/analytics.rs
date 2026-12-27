//! On-demand aggregation over `raw_otel_events` (docs/spec.md 5), shared by
//! `devmem report` (Markdown) and `devmem stats` (JSON API).
//!
//! Pipeline: raw rows -> normalized events -> sessions split into turns ->
//! per-session KPIs and struggle flags -> period aggregates. Nothing is
//! persisted; every call recomputes from the raw rows.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;

use anyhow::Result;
use chrono::{DateTime, Datelike, Duration, Local, NaiveDate, Utc};
use rusqlite::Connection;
use serde::Serialize;
use serde_json::Value;

use crate::db::{self, Agent, Annotation, Category, Mode, RawEvent, Run, Signal};
use crate::otel::{attr, attr_bool, attr_f64, attr_str, log_event_name, unix_nanos};

/// A tool failing this many times in a row flags the session.
pub const TOOL_ERROR_STREAK: u32 = 3;
/// This many `user_reject` + `user_abort` decisions flag the session.
pub const REJECT_THRESHOLD: u32 = 2;
/// Turns or cost at this multiple of the agent's recent average flag the session.
pub const OUTLIER_RATIO: f64 = 2.0;
/// Window for the "recent average" of the outlier check.
pub const BASELINE_DAYS: i64 = 30;
/// Below this many baseline sessions the outlier check is skipped (too noisy).
pub const MIN_BASELINE_SESSIONS: usize = 5;
/// Branches that mix unrelated work and are excluded from plan→edit comparison.
const SHARED_BRANCHES: &[&str] = &["main", "master", "HEAD", "develop", "trunk"];

// ---------------------------------------------------------------------------
// Basic value types
// ---------------------------------------------------------------------------

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Tokens {
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    pub cache_creation: u64,
}

impl Tokens {
    pub fn total(&self) -> u64 {
        self.input + self.output + self.cache_read + self.cache_creation
    }

    /// cache_read / (input + cache_read + cache_creation)
    pub fn cache_hit_rate(&self) -> Option<f64> {
        let denom = self.input + self.cache_read + self.cache_creation;
        (denom > 0).then_some(self.cache_read as f64 / denom as f64)
    }
}

impl std::ops::AddAssign for Tokens {
    fn add_assign(&mut self, o: Self) {
        self.input += o.input;
        self.output += o.output;
        self.cache_read += o.cache_read;
        self.cache_creation += o.cache_creation;
    }
}

fn ratio(num: u64, denom: u64) -> Option<f64> {
    (denom > 0).then_some(num as f64 / denom as f64)
}

fn nanos_to_time(ns: i64) -> DateTime<Utc> {
    DateTime::from_timestamp_nanos(ns)
}

fn time_to_nanos(t: DateTime<Utc>) -> i64 {
    t.timestamp_nanos_opt().unwrap_or(0)
}

// ---------------------------------------------------------------------------
// Normalized events
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
pub struct ToolRef {
    pub name: String,
    pub mcp_server: Option<String>,
    pub skill: Option<String>,
}

impl ToolRef {
    pub fn kind(&self) -> &'static str {
        if self.mcp_server.is_some() {
            "mcp"
        } else if self.skill.is_some() {
            "skill"
        } else {
            "builtin"
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
enum Kind {
    UserPrompt,
    ApiRequest {
        model: Option<String>,
        tokens: Tokens,
        /// None when the agent does not report cost (Codex).
        cost_usd: Option<f64>,
        duration_ms: f64,
    },
    ApiError {
        model: Option<String>,
    },
    /// Token counts reported separately from the request (Codex).
    TokenUsage {
        model: Option<String>,
        tokens: Tokens,
    },
    ToolResult {
        tool: ToolRef,
        success: bool,
        duration_ms: f64,
    },
    ToolDecision {
        human: bool,
        rejected: bool,
        aborted: bool,
    },
    /// A priced turn cost reported after the fact (Codex `turn_cost`).
    TurnCost {
        cost_usd: f64,
    },
    /// A skill was used (Claude `skill_activated`, Codex `skill_invocation`).
    SkillUse {
        name: String,
    },
    Other,
}

#[derive(Debug, Clone, PartialEq)]
struct Ev {
    time: i64,
    seq: i64,
    kind: Kind,
}

/// Strips the agent namespace: `claude_code.api_request` -> `api_request`,
/// `codex.turn.token_usage` -> `turn.token_usage`.
fn short_name(name: &str) -> &str {
    ["claude_code.", "codex."]
        .iter()
        .find_map(|p| name.strip_prefix(p))
        .unwrap_or(name)
}

fn count(attrs: Option<&Value>, keys: &[&str]) -> Option<u64> {
    keys.iter()
        .find_map(|k| attr_f64(attrs, k))
        .map(|v| v.max(0.0) as u64)
}

/// Token counts under either naming scheme. In OpenAI-style counts
/// (`input_token_count` / `cached_token_count` / `cache_write_token_count`)
/// input includes the cached part, so it is subtracted to match the
/// Claude-style breakdown. Codex's `tool_token_count` is the total, not tool
/// tokens, and is ignored. See docs/otel-events.md.
fn tokens_from(attrs: Option<&Value>) -> Tokens {
    let input = count(attrs, &["input_tokens", "input_token_count"]).unwrap_or(0);
    let output = count(attrs, &["output_tokens", "output_token_count"]).unwrap_or(0);
    let claude_cache = count(attrs, &["cache_read_tokens", "cache_read_input_tokens"]);
    let openai_cache = count(attrs, &["cached_token_count", "cached_input_tokens"]);
    let cache_creation = count(
        attrs,
        &[
            "cache_creation_tokens",
            "cache_creation_input_tokens",
            "cache_write_token_count",
        ],
    )
    .unwrap_or(0);
    match (claude_cache, openai_cache) {
        (Some(cache_read), _) => Tokens {
            input,
            output,
            cache_read,
            cache_creation,
        },
        // Assumption: OpenAI-style input also includes cache writes.
        (None, Some(cached)) => Tokens {
            input: input.saturating_sub(cached).saturating_sub(cache_creation),
            output,
            cache_read: cached,
            cache_creation,
        },
        (None, None) => Tokens {
            input,
            output,
            cache_read: 0,
            cache_creation,
        },
    }
}

fn tool_ref(attrs: Option<&Value>) -> ToolRef {
    let name = attr_str(attrs, "tool_name").unwrap_or_else(|| "unknown".into());
    // With OTEL_LOG_TOOL_DETAILS=1 Claude Code adds a JSON `tool_parameters`.
    let params: Option<Value> =
        attr_str(attrs, "tool_parameters").and_then(|s| serde_json::from_str(&s).ok());
    let param = |k: &str| {
        params
            .as_ref()
            .and_then(|p| p.get(k))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    };
    // Claude Code: tool_parameters.mcp_server_name; Codex: the `mcp_server` attribute.
    let mut mcp_server = param("mcp_server_name")
        .or_else(|| attr_str(attrs, "mcp_server").filter(|s| !s.is_empty()));
    let mut display = name.clone();
    if let Some(rest) = name.strip_prefix("mcp__") {
        let (server, _) = rest.split_once("__").unwrap_or((rest, ""));
        mcp_server.get_or_insert_with(|| server.to_owned());
    } else if let (Some(server), Some(tool)) = (&mcp_server, param("mcp_tool_name")) {
        display = format!("mcp__{server}__{tool}");
    }
    let skill = param("skill_name").or_else(|| param("skill"));
    if let Some(skill) = &skill {
        display = format!("{name}({skill})");
    }
    ToolRef {
        name: display,
        mcp_server,
        skill,
    }
}

fn kind_of(short: &str, attrs: Option<&Value>) -> Kind {
    let model = || attr_str(attrs, "model");
    match short {
        "user_prompt" => Kind::UserPrompt,
        // Codex also logs non-model HTTP calls (e.g. `endpoint: /models`) as
        // api_request; only model requests count.
        "api_request" if attr_str(attrs, "endpoint").is_some_and(|e| !e.contains("responses")) => {
            Kind::Other
        }
        "api_request" => Kind::ApiRequest {
            model: model(),
            tokens: tokens_from(attrs),
            cost_usd: attr_f64(attrs, "cost_usd"),
            duration_ms: attr_f64(attrs, "duration_ms").unwrap_or(0.0),
        },
        "api_error" => Kind::ApiError { model: model() },
        // Codex reports usage on the streamed `response.completed` event.
        "sse_event" => match attr_str(attrs, "event.kind").as_deref() {
            Some("response.completed") => Kind::TokenUsage {
                model: model(),
                tokens: tokens_from(attrs),
            },
            _ => Kind::Other,
        },
        s if s.ends_with("token_usage") => Kind::TokenUsage {
            model: model(),
            tokens: tokens_from(attrs),
        },
        "tool_result" => Kind::ToolResult {
            tool: tool_ref(attrs),
            success: attr_bool(attrs, "success").unwrap_or_else(|| attr(attrs, "error").is_none()),
            duration_ms: attr_f64(attrs, "duration_ms").unwrap_or(0.0),
        },
        "tool_decision" => {
            let source = attr_str(attrs, "source")
                .unwrap_or_default()
                .to_ascii_lowercase();
            let decision = attr_str(attrs, "decision")
                .unwrap_or_default()
                .to_ascii_lowercase();
            // Claude: source config|hook|user_temporary|user_permanent|user_reject|user_abort.
            // Codex: source Config|User|AutomatedReviewer, decision approved*|denied*|timed_out|abort.
            let human = source.starts_with("user");
            Kind::ToolDecision {
                human,
                rejected: source == "user_reject"
                    || (human && (decision == "reject" || decision.starts_with("denied"))),
                aborted: source == "user_abort" || (human && decision == "abort"),
            }
        }
        "turn_cost" => match attr_f64(attrs, "usage.estimated_usd") {
            Some(cost_usd) => Kind::TurnCost { cost_usd },
            None => Kind::Other,
        },
        "skill_activated" | "skill_invocation" => match attr_str(attrs, "skill.name") {
            Some(name) if !name.is_empty() => Kind::SkillUse { name },
            _ => Kind::Other,
        },
        _ => Kind::Other,
    }
}

fn parse_logs(row: &RawEvent, agent: Agent) -> Vec<Ev> {
    let Ok(payload) = serde_json::from_str::<Value>(&row.payload_json) else {
        return Vec::new();
    };
    let fallback = time_to_nanos(row.received_at);
    let mut out = Vec::new();
    for rl in payload["resourceLogs"].as_array().into_iter().flatten() {
        for sl in rl["scopeLogs"].as_array().into_iter().flatten() {
            for record in sl["logRecords"].as_array().into_iter().flatten() {
                let attrs = record.get("attributes");
                let Some(name) = log_event_name(record, agent) else {
                    continue;
                };
                let time = unix_nanos(record.get("timeUnixNano"))
                    .or_else(|| unix_nanos(record.get("observedTimeUnixNano")))
                    .or_else(|| {
                        attr_str(attrs, "event.timestamp")
                            .and_then(|s| DateTime::parse_from_rfc3339(&s).ok())
                            .map(|t| time_to_nanos(t.with_timezone(&Utc)))
                    })
                    .unwrap_or(fallback);
                out.push(Ev {
                    time,
                    seq: row.id,
                    kind: kind_of(short_name(&name), attrs),
                });
            }
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Metrics (auxiliary)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
struct Point {
    name: String,
    /// 1 = delta, 2 = cumulative, 0 = unspecified/gauge.
    temporality: i64,
    start: i64,
    attrs: Vec<(String, String)>,
    value: f64,
}

fn temporality(v: Option<&Value>) -> i64 {
    match v {
        Some(Value::Number(n)) => n.as_i64().unwrap_or(0),
        Some(Value::String(s)) if s.ends_with("DELTA") => 1,
        Some(Value::String(s)) if s.ends_with("CUMULATIVE") => 2,
        _ => 0,
    }
}

fn parse_metrics(row: &RawEvent) -> Vec<Point> {
    let Ok(payload) = serde_json::from_str::<Value>(&row.payload_json) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for rm in payload["resourceMetrics"].as_array().into_iter().flatten() {
        for sm in rm["scopeMetrics"].as_array().into_iter().flatten() {
            for metric in sm["metrics"].as_array().into_iter().flatten() {
                let name = metric["name"].as_str().unwrap_or_default().to_owned();
                let Some(data) = metric.get("sum").or_else(|| metric.get("gauge")) else {
                    continue;
                };
                let temporality = temporality(data.get("aggregationTemporality"));
                for p in data["dataPoints"].as_array().into_iter().flatten() {
                    let value = p.get("asDouble").and_then(Value::as_f64).or_else(|| {
                        match p.get("asInt") {
                            Some(Value::String(s)) => s.parse().ok(),
                            Some(v) => v.as_f64(),
                            None => None,
                        }
                    });
                    let Some(value) = value else { continue };
                    let mut attrs: Vec<(String, String)> = p["attributes"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|kv| {
                            let key = kv["key"].as_str()?.to_owned();
                            Some((key, crate::otel::any_value_string(&kv["value"])?))
                        })
                        .collect();
                    attrs.sort();
                    out.push(Point {
                        name: name.clone(),
                        temporality,
                        start: unix_nanos(p.get("startTimeUnixNano")).unwrap_or(0),
                        attrs,
                        value,
                    });
                }
            }
        }
    }
    out
}

/// Sums a metric split by the value of `label` (missing label -> "").
/// Delta points are added up. Cumulative (and gauge) points take the maximum
/// per series and `startTimeUnixNano`, then those maxima are added up.
fn metric_by(points: &[Point], name_suffix: &str, label: &str) -> BTreeMap<String, f64> {
    let mut delta: BTreeMap<String, f64> = BTreeMap::new();
    let mut series: HashMap<(Vec<(String, String)>, i64), f64> = HashMap::new();
    for p in points.iter().filter(|p| p.name.ends_with(name_suffix)) {
        if p.temporality == 1 {
            let l = p
                .attrs
                .iter()
                .find(|(k, _)| k == label)
                .map(|(_, v)| v.clone())
                .unwrap_or_default();
            *delta.entry(l).or_default() += p.value;
        } else {
            let e = series.entry((p.attrs.clone(), p.start)).or_insert(f64::MIN);
            *e = e.max(p.value);
        }
    }
    for ((attrs, _), v) in series {
        let l = attrs
            .iter()
            .find(|(k, _)| k == label)
            .map(|(_, v)| v.clone())
            .unwrap_or_default();
        *delta.entry(l).or_default() += v;
    }
    delta
}

// ---------------------------------------------------------------------------
// Sessions and turns
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ToolCall {
    #[serde(flatten)]
    pub tool: ToolRef,
    pub success: bool,
    pub duration_ms: f64,
    pub at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Turn {
    /// 1-based position in the session.
    pub index: u32,
    /// False only for a session that never received a prompt.
    pub has_prompt: bool,
    pub started_at: DateTime<Utc>,
    pub ended_at: DateTime<Utc>,
    pub duration_ms: f64,
    /// Time from the previous turn's last event to this prompt (user wait / away).
    pub wait_ms: f64,
    pub api_requests: u32,
    pub api_errors: u32,
    pub tokens: Tokens,
    pub cost_usd: f64,
    pub ai_time_ms: f64,
    pub tools: Vec<ToolCall>,
    pub tool_errors: u32,
    pub interventions: u32,
    pub rejects: u32,
    pub aborts: u32,
}

impl Turn {
    fn new(index: u32, at: i64) -> Self {
        let t = nanos_to_time(at);
        Self {
            index,
            has_prompt: false,
            started_at: t,
            ended_at: t,
            duration_ms: 0.0,
            wait_ms: 0.0,
            api_requests: 0,
            api_errors: 0,
            tokens: Tokens::default(),
            cost_usd: 0.0,
            ai_time_ms: 0.0,
            tools: Vec::new(),
            tool_errors: 0,
            interventions: 0,
            rejects: 0,
            aborts: 0,
        }
    }
}

#[derive(Debug, Default, Clone, PartialEq, Serialize)]
pub struct ModelStat {
    /// Model requests; for Codex, completed responses (it logs no per-request event).
    pub requests: u64,
    pub errors: u64,
    pub tokens: Tokens,
    pub cost_usd: f64,
}

#[derive(Debug, Default, Clone, PartialEq, Serialize)]
pub struct SessionKpi {
    pub turns: u32,
    pub ai_time_ms: f64,
    pub wait_time_ms: f64,
    pub interventions: u32,
    pub rejects: u32,
    pub aborts: u32,
    pub api_requests: u32,
    pub api_errors: u32,
    pub tokens: Tokens,
    pub cost_usd: f64,
    pub cache_hit_rate: Option<f64>,
    pub tool_calls: u32,
    pub tool_errors: u32,
    /// Longest run of consecutive failures of one tool: (tool, length).
    pub max_error_streak: Option<(String, u32)>,
    /// True when tokens/cost came from metrics because logs had none.
    pub from_metrics: bool,
    /// False when the agent reported no cost at all (Codex): `cost_usd` is
    /// then unknown rather than zero and is left out of cost averages.
    pub cost_reported: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ReasonKind {
    ToolErrorLoop,
    UserReject,
    HighTurns,
    HighCost,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Reason {
    pub kind: ReasonKind,
    /// e.g. `tool_error_loop(Bash x4)`, `high_cost(3.1x avg)`
    pub label: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Session {
    /// `<run_id>/<agent_session_id or "-">`
    pub key: String,
    pub run_id: String,
    pub session_id: Option<String>,
    pub agent: Agent,
    pub project: String,
    pub branch: Option<String>,
    pub mode: Mode,
    pub rules_hash: Option<String>,
    pub started_at: DateTime<Utc>,
    pub ended_at: DateTime<Utc>,
    pub kpi: SessionKpi,
    pub reasons: Vec<Reason>,
    #[serde(skip)]
    pub turns: Vec<Turn>,
    #[serde(skip)]
    pub models: BTreeMap<String, ModelStat>,
    /// Skill activations by skill name (not tool calls).
    #[serde(skip)]
    pub skill_uses: BTreeMap<String, u32>,
}

impl Session {
    pub fn is_struggle(&self) -> bool {
        !self.reasons.is_empty()
    }
}

fn build_session(run: &Run, session_id: Option<String>, rows: &[&RawEvent]) -> Option<Session> {
    let mut events: Vec<Ev> = Vec::new();
    let mut points: Vec<Point> = Vec::new();
    for row in rows {
        match row.signal {
            Signal::Logs => events.extend(parse_logs(row, run.agent)),
            Signal::Metrics => points.extend(parse_metrics(row)),
        }
    }
    // Startup-only sessions (settings, plugin and MCP connection events with
    // no prompt, model call or tool use, e.g. a launch that failed) are not
    // work and would count as a 1-turn session.
    let has_work = events.iter().any(|e| {
        matches!(
            e.kind,
            Kind::UserPrompt
                | Kind::ApiRequest { .. }
                | Kind::ApiError { .. }
                | Kind::TokenUsage { .. }
                | Kind::ToolResult { .. }
                | Kind::ToolDecision { .. }
        )
    });
    let has_usage_metrics = points
        .iter()
        .any(|p| p.name.ends_with("cost.usage") || p.name.ends_with("token.usage"));
    if !has_work && !has_usage_metrics {
        return None;
    }
    events.sort_by_key(|e| (e.time, e.seq));

    let mut turns: Vec<Turn> = Vec::new();
    let mut models: BTreeMap<String, ModelStat> = BTreeMap::new();
    let mut last_time: Option<i64> = None;
    let mut cost_reported = false;
    let mut skill_uses: BTreeMap<String, u32> = BTreeMap::new();
    let mut responses: BTreeMap<String, u64> = BTreeMap::new();
    for ev in &events {
        // Codex prices a turn up to minutes later; it must not stretch the
        // turn's timing, so it is added to the latest turn as-is.
        if let Kind::TurnCost { cost_usd } = ev.kind {
            cost_reported = true;
            if let Some(turn) = turns.last_mut() {
                turn.cost_usd += cost_usd;
            }
            continue;
        }
        let is_prompt = matches!(ev.kind, Kind::UserPrompt);
        // A prompt opens a new turn, except that events seen before the first
        // prompt (session start etc.) are folded into the first turn.
        let new_turn = match turns.last() {
            None => true,
            Some(t) => is_prompt && t.has_prompt,
        };
        if new_turn {
            let mut turn = Turn::new(turns.len() as u32 + 1, ev.time);
            if let Some(prev) = last_time {
                turn.wait_ms = ((ev.time - prev).max(0)) as f64 / 1e6;
            }
            turns.push(turn);
        }
        let turn = turns.last_mut().expect("a turn exists");
        turn.has_prompt |= is_prompt;
        turn.ended_at = turn.ended_at.max(nanos_to_time(ev.time));
        last_time = Some(ev.time);
        match &ev.kind {
            Kind::UserPrompt | Kind::Other | Kind::TurnCost { .. } => {}
            Kind::SkillUse { name } => *skill_uses.entry(name.clone()).or_default() += 1,
            Kind::ApiRequest {
                model,
                tokens,
                cost_usd,
                duration_ms,
            } => {
                cost_reported |= cost_usd.is_some();
                let cost_usd = cost_usd.unwrap_or(0.0);
                turn.api_requests += 1;
                turn.tokens += *tokens;
                turn.cost_usd += cost_usd;
                turn.ai_time_ms += duration_ms;
                let m = models.entry(model.clone().unwrap_or_default()).or_default();
                m.requests += 1;
                m.tokens += *tokens;
                m.cost_usd += cost_usd;
            }
            Kind::ApiError { model } => {
                turn.api_errors += 1;
                models
                    .entry(model.clone().unwrap_or_default())
                    .or_default()
                    .errors += 1;
            }
            Kind::TokenUsage { model, tokens } => {
                turn.tokens += *tokens;
                let m = models.entry(model.clone().unwrap_or_default()).or_default();
                m.tokens += *tokens;
                responses
                    .entry(model.clone().unwrap_or_default())
                    .and_modify(|n| *n += 1)
                    .or_insert(1u64);
            }
            Kind::ToolResult {
                tool,
                success,
                duration_ms,
            } => {
                turn.ai_time_ms += duration_ms;
                if !success {
                    turn.tool_errors += 1;
                }
                turn.tools.push(ToolCall {
                    tool: tool.clone(),
                    success: *success,
                    duration_ms: *duration_ms,
                    at: nanos_to_time(ev.time),
                });
            }
            Kind::ToolDecision {
                human,
                rejected,
                aborted,
            } => {
                turn.interventions += u32::from(*human);
                turn.rejects += u32::from(*rejected);
                turn.aborts += u32::from(*aborted);
            }
        }
    }
    for t in &mut turns {
        t.duration_ms = (t.ended_at - t.started_at).num_milliseconds().max(0) as f64;
    }

    let mut kpi = SessionKpi {
        turns: turns.len() as u32,
        cost_reported,
        ..Default::default()
    };
    let mut streaks: HashMap<&str, u32> = HashMap::new();
    for t in &turns {
        kpi.ai_time_ms += t.ai_time_ms;
        kpi.wait_time_ms += t.wait_ms;
        kpi.interventions += t.interventions;
        kpi.rejects += t.rejects;
        kpi.aborts += t.aborts;
        kpi.api_requests += t.api_requests;
        kpi.api_errors += t.api_errors;
        kpi.tokens += t.tokens;
        kpi.cost_usd += t.cost_usd;
        kpi.tool_calls += t.tools.len() as u32;
        kpi.tool_errors += t.tool_errors;
        for call in &t.tools {
            // Calls to other tools in between do not break a streak.
            let streak = streaks.entry(call.tool.name.as_str()).or_default();
            *streak = if call.success { 0 } else { *streak + 1 };
            if *streak > kpi.max_error_streak.as_ref().map_or(0, |(_, n)| *n) {
                kpi.max_error_streak = Some((call.tool.name.clone(), *streak));
            }
        }
    }

    if kpi.tokens.total() == 0 && kpi.cost_usd == 0.0 && !points.is_empty() {
        apply_metrics_fallback(&points, &mut kpi, &mut models);
    }
    kpi.cache_hit_rate = kpi.tokens.cache_hit_rate();
    // Codex has no per-request log for model calls; count its responses.
    for (model, n) in responses {
        if let Some(m) = models.get_mut(&model)
            && m.requests == 0
        {
            m.requests = n;
        }
    }
    models
        .retain(|_, m| m.requests > 0 || m.errors > 0 || m.tokens.total() > 0 || m.cost_usd > 0.0);

    let first = events.first().map(|e| e.time);
    let started_at = first.map(nanos_to_time).unwrap_or(run.started_at);
    // From the turns, so a late turn_cost does not stretch the session.
    let ended_at = turns.iter().map(|t| t.ended_at).max().unwrap_or(started_at);
    Some(Session {
        key: format!("{}/{}", run.id, session_id.as_deref().unwrap_or("-")),
        run_id: run.id.clone(),
        session_id,
        agent: run.agent,
        project: run.project.clone(),
        branch: run.branch.clone(),
        mode: run.mode,
        rules_hash: run.rules_hash.clone(),
        started_at,
        ended_at,
        kpi,
        reasons: Vec::new(),
        turns,
        models,
        skill_uses,
    })
}

/// Uses Claude Code's `cost.usage` / `token.usage` metrics when the logs of a
/// session carried no usage at all.
fn apply_metrics_fallback(
    points: &[Point],
    kpi: &mut SessionKpi,
    models: &mut BTreeMap<String, ModelStat>,
) {
    let cost = metric_by(points, "cost.usage", "model");
    let tokens = metric_by(points, "token.usage", "type");
    if cost.is_empty() && tokens.is_empty() {
        return;
    }
    kpi.from_metrics = true;
    kpi.cost_reported = !cost.is_empty();
    kpi.cost_usd = cost.values().sum();
    let get = |k: &str| tokens.get(k).copied().unwrap_or(0.0).max(0.0) as u64;
    kpi.tokens = Tokens {
        input: get("input"),
        output: get("output"),
        cache_read: get("cacheRead"),
        cache_creation: get("cacheCreation"),
    };
    for (model, c) in cost {
        models.entry(model).or_default().cost_usd += c;
    }
}

/// Groups a run's rows into sessions. Rows without a session id join the
/// run's only session when there is exactly one.
pub fn build_sessions(run: &Run, rows: &[RawEvent]) -> Vec<Session> {
    let mut groups: BTreeMap<Option<&str>, Vec<&RawEvent>> = BTreeMap::new();
    for row in rows.iter().filter(|r| r.run_id == run.id) {
        groups
            .entry(row.agent_session_id.as_deref())
            .or_default()
            .push(row);
    }
    if groups.len() == 2
        && let Some(orphans) = groups.remove(&None)
    {
        groups
            .values_mut()
            .next()
            .expect("one group left")
            .extend(orphans);
    }
    let mut sessions: Vec<Session> = groups
        .into_iter()
        .filter_map(|(sid, rows)| build_session(run, sid.map(str::to_owned), &rows))
        .collect();
    sessions.sort_by_key(|s| s.started_at);
    sessions
}

// ---------------------------------------------------------------------------
// Struggle detection
// ---------------------------------------------------------------------------

fn detect_struggles(sessions: &mut [Session]) {
    // (agent, start, turns, cost if reported)
    let snapshot: Vec<(Agent, DateTime<Utc>, u32, Option<f64>)> = sessions
        .iter()
        .map(|s| {
            let cost = s.kpi.cost_reported.then_some(s.kpi.cost_usd);
            (s.agent, s.started_at, s.kpi.turns, cost)
        })
        .collect();
    for (i, s) in sessions.iter_mut().enumerate() {
        let k = &s.kpi;
        let mut reasons = Vec::new();
        if let Some((tool, n)) = &k.max_error_streak
            && *n >= TOOL_ERROR_STREAK
        {
            reasons.push(Reason {
                kind: ReasonKind::ToolErrorLoop,
                label: format!("tool_error_loop({tool} x{n})"),
            });
        }
        if k.rejects + k.aborts >= REJECT_THRESHOLD {
            let mut parts = Vec::new();
            if k.rejects > 0 {
                parts.push(format!("user_reject({})", k.rejects));
            }
            if k.aborts > 0 {
                parts.push(format!("user_abort({})", k.aborts));
            }
            reasons.push(Reason {
                kind: ReasonKind::UserReject,
                label: parts.join(", "),
            });
        }
        let window_start = s.started_at - Duration::days(BASELINE_DAYS);
        let baseline: Vec<_> = snapshot
            .iter()
            .enumerate()
            .filter(|(j, (agent, at, _, _))| {
                *j != i && *agent == s.agent && *at >= window_start && *at < s.started_at
            })
            .map(|(_, v)| v)
            .collect();
        if baseline.len() >= MIN_BASELINE_SESSIONS {
            let n = baseline.len() as f64;
            let avg_turns = baseline.iter().map(|b| f64::from(b.2)).sum::<f64>() / n;
            if avg_turns > 0.0 && f64::from(k.turns) >= OUTLIER_RATIO * avg_turns {
                reasons.push(Reason {
                    kind: ReasonKind::HighTurns,
                    label: format!("high_turns({:.1}x avg)", f64::from(k.turns) / avg_turns),
                });
            }
        }
        // Unknown cost is not $0: average only sessions that reported cost.
        let costs: Vec<f64> = baseline.iter().filter_map(|b| b.3).collect();
        if k.cost_reported && costs.len() >= MIN_BASELINE_SESSIONS {
            let avg_cost = costs.iter().sum::<f64>() / costs.len() as f64;
            if avg_cost > 0.0 && k.cost_usd >= OUTLIER_RATIO * avg_cost {
                reasons.push(Reason {
                    kind: ReasonKind::HighCost,
                    label: format!("high_cost({:.1}x avg)", k.cost_usd / avg_cost),
                });
            }
        }
        s.reasons = reasons;
    }
}

// ---------------------------------------------------------------------------
// Dataset
// ---------------------------------------------------------------------------

/// Runs and sessions for a period, plus the 30 days before it (needed for
/// outlier baselines and Before/After windows).
pub struct Dataset {
    pub from: DateTime<Utc>,
    pub to: DateTime<Utc>,
    pub project: Option<String>,
    pub runs: Vec<Run>,
    pub sessions: Vec<Session>,
    pub annotations: Vec<Annotation>,
}

impl Dataset {
    pub fn load(
        conn: &Connection,
        from: DateTime<Utc>,
        to: DateTime<Utc>,
        project: Option<&str>,
    ) -> Result<Self> {
        let lookback = from - Duration::days(BASELINE_DAYS);
        // All projects are loaded so the outlier baseline ("same agent",
        // spec 5.3) does not change with the project filter; the filter is
        // applied after struggle detection.
        let mut runs = db::list_runs(conn, lookback, to, None)?;
        let ids: Vec<&str> = runs.iter().map(|r| r.id.as_str()).collect();
        let rows = db::events_for_runs(conn, &ids)?;
        let mut by_run: HashMap<String, Vec<RawEvent>> = HashMap::new();
        for row in rows {
            by_run.entry(row.run_id.clone()).or_default().push(row);
        }
        let mut sessions: Vec<Session> = runs
            .iter()
            .flat_map(|run| {
                build_sessions(run, by_run.get(run.id.as_str()).map_or(&[], Vec::as_slice))
            })
            .collect();
        sessions.sort_by_key(|s| s.started_at);
        detect_struggles(&mut sessions);
        if let Some(p) = project {
            runs.retain(|r| r.project == p);
            sessions.retain(|s| s.project == p);
        }
        let annotations = db::list_annotations(conn, lookback, to, project)?;
        Ok(Self {
            from,
            to,
            project: project.map(str::to_owned),
            runs,
            sessions,
            annotations,
        })
    }

    fn in_range(&self, t: DateTime<Utc>) -> bool {
        t >= self.from && t < self.to
    }

    pub fn runs_in_range(&self) -> impl Iterator<Item = &Run> {
        self.runs.iter().filter(|r| self.in_range(r.started_at))
    }

    /// Sessions whose run started in the period.
    pub fn sessions_in_range(&self) -> impl Iterator<Item = &Session> {
        let ids: BTreeSet<&str> = self.runs_in_range().map(|r| r.id.as_str()).collect();
        self.sessions
            .iter()
            .filter(move |s| ids.contains(s.run_id.as_str()))
    }
}

// ---------------------------------------------------------------------------
// Aggregates
// ---------------------------------------------------------------------------

#[derive(Debug, Default, Clone, PartialEq, Serialize)]
pub struct Kpis {
    pub runs: usize,
    pub runs_by_agent: BTreeMap<String, usize>,
    pub sessions: usize,
    pub turns: u64,
    pub avg_turns: Option<f64>,
    pub cost_usd: f64,
    /// Sessions whose agent reported cost; the denominator of the cost average.
    pub cost_sessions: usize,
    pub avg_cost_per_session: Option<f64>,
    pub tokens: Tokens,
    pub cache_hit_rate: Option<f64>,
    pub struggles: usize,
    pub struggle_rate: Option<f64>,
    pub interventions: u64,
    pub rejects: u64,
    pub aborts: u64,
    pub ai_time_ms: f64,
    pub wait_time_ms: f64,
    pub tool_calls: u64,
    pub tool_errors: u64,
    pub tool_error_rate: Option<f64>,
    pub lines_added: i64,
    pub lines_deleted: i64,
}

impl Kpis {
    pub fn compute<'a>(
        runs: impl IntoIterator<Item = &'a Run>,
        sessions: impl IntoIterator<Item = &'a Session>,
    ) -> Self {
        let mut k = Kpis::default();
        for r in runs {
            k.runs += 1;
            *k.runs_by_agent.entry(r.agent.to_string()).or_default() += 1;
            k.lines_added += r.lines_added;
            k.lines_deleted += r.lines_deleted;
        }
        for s in sessions {
            let sk = &s.kpi;
            k.sessions += 1;
            k.turns += u64::from(sk.turns);
            k.cost_usd += sk.cost_usd;
            k.cost_sessions += usize::from(sk.cost_reported);
            k.tokens += sk.tokens;
            k.struggles += usize::from(s.is_struggle());
            k.interventions += u64::from(sk.interventions);
            k.rejects += u64::from(sk.rejects);
            k.aborts += u64::from(sk.aborts);
            k.ai_time_ms += sk.ai_time_ms;
            k.wait_time_ms += sk.wait_time_ms;
            k.tool_calls += u64::from(sk.tool_calls);
            k.tool_errors += u64::from(sk.tool_errors);
        }
        let n = k.sessions as f64;
        if k.sessions > 0 {
            k.avg_turns = Some(k.turns as f64 / n);
            k.avg_cost_per_session =
                (k.cost_sessions > 0).then_some(k.cost_usd / k.cost_sessions as f64);
            k.struggle_rate = Some(k.struggles as f64 / n);
        }
        k.cache_hit_rate = k.tokens.cache_hit_rate();
        k.tool_error_rate = ratio(k.tool_errors, k.tool_calls);
        k
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum GroupBy {
    None,
    Agent,
    Mode,
    Project,
    RulesHash,
}

impl GroupBy {
    fn key(self, run: &Run) -> String {
        match self {
            GroupBy::None => "all".into(),
            GroupBy::Agent => run.agent.to_string(),
            GroupBy::Mode => run.mode.to_string(),
            GroupBy::Project => run.project.clone(),
            GroupBy::RulesHash => run.rules_hash.clone().unwrap_or_else(|| "none".into()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Group {
    pub key: String,
    pub first_seen: DateTime<Utc>,
    pub kpis: Kpis,
}

/// Period KPIs split by `group_by`, ordered by first appearance.
pub fn grouped(ds: &Dataset, group_by: GroupBy) -> Vec<Group> {
    let runs: Vec<&Run> = ds.runs_in_range().collect();
    let mut keys: Vec<(String, DateTime<Utc>)> = Vec::new();
    for r in &runs {
        let key = group_by.key(r);
        if !keys.iter().any(|(k, _)| *k == key) {
            keys.push((key, r.started_at));
        }
    }
    keys.into_iter()
        .map(|(key, first_seen)| {
            let rs: Vec<&Run> = runs
                .iter()
                .copied()
                .filter(|r| group_by.key(r) == key)
                .collect();
            let ids: BTreeSet<&str> = rs.iter().map(|r| r.id.as_str()).collect();
            let ss = ds
                .sessions_in_range()
                .filter(|s| ids.contains(s.run_id.as_str()));
            Group {
                kpis: Kpis::compute(rs, ss),
                key,
                first_seen,
            }
        })
        .collect()
}

pub fn summary(ds: &Dataset) -> Kpis {
    Kpis::compute(ds.runs_in_range(), ds.sessions_in_range())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Granularity {
    Day,
    Week,
}

/// Local calendar bucket (`YYYY-MM-DD`; weeks start on Monday).
pub fn bucket(t: DateTime<Utc>, g: Granularity) -> NaiveDate {
    let d = t.with_timezone(&Local).date_naive();
    match g {
        Granularity::Day => d,
        Granularity::Week => d - Duration::days(i64::from(d.weekday().num_days_from_monday())),
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SeriesPoint {
    pub bucket: NaiveDate,
    pub group: String,
    pub kpis: Kpis,
}

pub fn timeseries(ds: &Dataset, g: Granularity, group_by: GroupBy) -> Vec<SeriesPoint> {
    let mut keys: BTreeSet<(NaiveDate, String)> = BTreeSet::new();
    for r in ds.runs_in_range() {
        keys.insert((bucket(r.started_at, g), group_by.key(r)));
    }
    keys.into_iter()
        .map(|(b, group)| {
            let rs: Vec<&Run> = ds
                .runs_in_range()
                .filter(|r| bucket(r.started_at, g) == b && group_by.key(r) == group)
                .collect();
            let ids: BTreeSet<&str> = rs.iter().map(|r| r.id.as_str()).collect();
            let ss = ds
                .sessions_in_range()
                .filter(|s| ids.contains(s.run_id.as_str()));
            SeriesPoint {
                kpis: Kpis::compute(rs, ss),
                bucket: b,
                group,
            }
        })
        .collect()
}

/// Flagged sessions of the period, most severe first.
pub fn struggles(ds: &Dataset) -> Vec<&Session> {
    let mut out: Vec<&Session> = ds.sessions_in_range().filter(|s| s.is_struggle()).collect();
    out.sort_by(|a, b| {
        b.reasons
            .len()
            .cmp(&a.reasons.len())
            .then(b.kpi.cost_usd.total_cmp(&a.kpi.cost_usd))
            .then(b.kpi.turns.cmp(&a.kpi.turns))
    });
    out
}

// ---------------------------------------------------------------------------
// Context health
// ---------------------------------------------------------------------------

/// Turn-number bands: (label, first turn, last turn).
pub const BANDS: &[(&str, u32, u32)] = &[
    ("1-5", 1, 5),
    ("6-10", 6, 10),
    ("11-20", 11, 20),
    ("21+", 21, u32::MAX),
];

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct BandStat {
    pub band: &'static str,
    pub first_turn: u32,
    pub turns: u64,
    pub avg_tokens: Option<f64>,
    pub avg_cost_usd: Option<f64>,
    pub tool_calls: u64,
    pub tool_errors: u64,
    pub error_rate: Option<f64>,
}

pub fn turn_bands(ds: &Dataset) -> Vec<BandStat> {
    BANDS
        .iter()
        .map(|&(band, lo, hi)| {
            let (mut turns, mut tokens, mut cost, mut cost_turns, mut calls, mut errors) =
                (0u64, 0u64, 0.0, 0u64, 0u64, 0u64);
            for (s, t) in ds
                .sessions_in_range()
                .flat_map(|s| s.turns.iter().map(move |t| (s, t)))
                .filter(|(_, t)| t.index >= lo && t.index <= hi)
            {
                turns += 1;
                tokens += t.tokens.total();
                if s.kpi.cost_reported {
                    cost += t.cost_usd;
                    cost_turns += 1;
                }
                calls += t.tools.len() as u64;
                errors += u64::from(t.tool_errors);
            }
            BandStat {
                band,
                first_turn: lo,
                turns,
                avg_tokens: (turns > 0).then_some(tokens as f64 / turns as f64),
                avg_cost_usd: (cost_turns > 0).then_some(cost / cost_turns as f64),
                tool_calls: calls,
                tool_errors: errors,
                error_rate: ratio(errors, calls),
            }
        })
        .collect()
}

/// Minimum turns in a band before it is compared.
const MIN_BAND_TURNS: u64 = 3;

/// The turn count after which cost per turn doubles or the tool error rate
/// doubles (and rises by 10pt or more) compared with turns 1-5, if any.
pub fn clear_hint(bands: &[BandStat]) -> Option<u32> {
    let base = bands.first().filter(|b| b.turns >= MIN_BAND_TURNS)?;
    bands
        .iter()
        .skip(1)
        .filter(|b| b.turns >= MIN_BAND_TURNS)
        .find(|b| {
            let cost_jump = matches!((base.avg_cost_usd, b.avg_cost_usd),
                (Some(x), Some(y)) if x > 0.0 && y >= OUTLIER_RATIO * x);
            let error_jump = match (base.error_rate, b.error_rate) {
                (Some(x), Some(y)) => y - x >= 0.10 && y >= OUTLIER_RATIO * x,
                (None, Some(y)) => y >= 0.10,
                _ => false,
            };
            cost_jump || error_jump
        })
        .map(|b| b.first_turn - 1)
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CachePoint {
    pub bucket: NaiveDate,
    pub cache_hit_rate: Option<f64>,
    pub tokens: Tokens,
}

pub fn cache_series(ds: &Dataset, g: Granularity) -> Vec<CachePoint> {
    let mut by: BTreeMap<NaiveDate, Tokens> = BTreeMap::new();
    for s in ds.sessions_in_range() {
        *by.entry(bucket(s.started_at, g)).or_default() += s.kpi.tokens;
    }
    by.into_iter()
        .map(|(bucket, tokens)| CachePoint {
            bucket,
            cache_hit_rate: tokens.cache_hit_rate(),
            tokens,
        })
        .collect()
}

#[derive(Debug, Default, Clone, PartialEq, Serialize)]
pub struct WorkStats {
    /// Number of (project, branch) pieces of work.
    pub works: usize,
    pub avg_cost_usd: Option<f64>,
    pub avg_turns: Option<f64>,
    pub avg_interventions: Option<f64>,
    pub avg_tool_error_rate: Option<f64>,
}

#[derive(Debug, Default, Clone, PartialEq, Serialize)]
pub struct PlanVsEdit {
    pub plan_then_edit: WorkStats,
    pub edit_only: WorkStats,
}

/// Compares work (runs grouped by project and branch) that began with a
/// `plan` run before editing against work that went straight to `edit`.
pub fn plan_vs_edit(ds: &Dataset) -> PlanVsEdit {
    let mut works: BTreeMap<(&str, &str), Vec<&Run>> = BTreeMap::new();
    for r in ds.runs_in_range() {
        let Some(branch) = r.branch.as_deref().filter(|b| !SHARED_BRANCHES.contains(b)) else {
            continue;
        };
        works
            .entry((r.project.as_str(), branch))
            .or_default()
            .push(r);
    }
    let mut planned = Vec::new();
    let mut direct = Vec::new();
    for runs in works.values() {
        let first_edit = runs.iter().position(|r| r.mode == Mode::Edit);
        let has_plan_before =
            first_edit.is_some_and(|i| runs[..i].iter().any(|r| r.mode == Mode::Plan));
        let ids: BTreeSet<&str> = runs.iter().map(|r| r.id.as_str()).collect();
        let k = Kpis::compute(
            runs.iter().copied(),
            ds.sessions
                .iter()
                .filter(|s| ids.contains(s.run_id.as_str())),
        );
        if has_plan_before {
            planned.push(k);
        } else if first_edit.is_some() && runs.iter().all(|r| r.mode == Mode::Edit) {
            direct.push(k);
        }
    }
    let stats = |ks: &[Kpis]| {
        let n = ks.len() as f64;
        let avg =
            |f: &dyn Fn(&Kpis) -> f64| (!ks.is_empty()).then(|| ks.iter().map(f).sum::<f64>() / n);
        let rates: Vec<f64> = ks.iter().filter_map(|k| k.tool_error_rate).collect();
        let costs: Vec<f64> = ks
            .iter()
            .filter(|k| k.cost_sessions > 0)
            .map(|k| k.cost_usd)
            .collect();
        WorkStats {
            works: ks.len(),
            avg_cost_usd: (!costs.is_empty())
                .then(|| costs.iter().sum::<f64>() / costs.len() as f64),
            avg_turns: avg(&|k| k.turns as f64),
            avg_interventions: avg(&|k| k.interventions as f64),
            avg_tool_error_rate: (!rates.is_empty())
                .then(|| rates.iter().sum::<f64>() / rates.len() as f64),
        }
    };
    PlanVsEdit {
        plan_then_edit: stats(&planned),
        edit_only: stats(&direct),
    }
}

// ---------------------------------------------------------------------------
// Before / After
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Window {
    Days(i64),
    Sessions(usize),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BoundaryKind {
    Annotation,
    RulesChange,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Boundary {
    pub kind: BoundaryKind,
    pub at: DateTime<Utc>,
    /// None for global annotations.
    pub project: Option<String>,
    pub label: String,
    pub category: Option<Category>,
    pub annotation_id: Option<i64>,
    /// Rules in effect from this point (first run at or after it).
    pub rules_hash: Option<String>,
    pub rules_bytes: Option<i64>,
    pub prev_rules_hash: Option<String>,
    pub prev_rules_bytes: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct BeforeAfter {
    #[serde(flatten)]
    pub boundary: Boundary,
    pub before: Kpis,
    pub after: Kpis,
}

/// Annotations and `rules_hash` changes within the period, oldest first.
pub fn boundaries(ds: &Dataset) -> Vec<Boundary> {
    let mut out = Vec::new();
    for a in ds.annotations.iter().filter(|a| ds.in_range(a.created_at)) {
        let next = ds.runs.iter().find(|r| {
            r.started_at >= a.created_at && a.project.as_ref().is_none_or(|p| *p == r.project)
        });
        out.push(Boundary {
            kind: BoundaryKind::Annotation,
            at: a.created_at,
            project: a.project.clone(),
            label: a.note.clone(),
            category: Some(a.category),
            annotation_id: Some(a.id),
            rules_hash: next.and_then(|r| r.rules_hash.clone()),
            rules_bytes: next.map(|r| r.rules_bytes),
            prev_rules_hash: None,
            prev_rules_bytes: None,
        });
    }
    // "No rule files" (rules_hash NULL) is a state too: removing the files
    // and bringing them back are both boundaries.
    // rules_hash covers the rule files at the root and in the launch
    // directory, so in a monorepo it differs by where devmem was started:
    // compare only runs started from the same directory of the same project.
    let mut last: HashMap<(&str, Option<&str>), &Run> = HashMap::new();
    for r in &ds.runs {
        let key = (r.project.as_str(), r.workdir.as_deref());
        if let Some(prev) = last.get(&key)
            && prev.rules_hash != r.rules_hash
            && ds.in_range(r.started_at)
        {
            let place = match r.workdir.as_deref() {
                Some(dir) if !dir.is_empty() => format!("{}/{dir}", r.project),
                _ => r.project.clone(),
            };
            out.push(Boundary {
                kind: BoundaryKind::RulesChange,
                at: r.started_at,
                project: Some(r.project.clone()),
                label: format!(
                    "{place}: rules {} -> {}",
                    short_hash(prev.rules_hash.as_deref()),
                    short_hash(r.rules_hash.as_deref())
                ),
                category: Some(Category::Rules),
                annotation_id: None,
                rules_hash: r.rules_hash.clone(),
                rules_bytes: Some(r.rules_bytes),
                prev_rules_hash: prev.rules_hash.clone(),
                prev_rules_bytes: Some(prev.rules_bytes),
            });
        }
        last.insert(key, r);
    }
    out.sort_by_key(|b| b.at);
    out
}

pub fn short_hash(h: Option<&str>) -> &str {
    h.map_or("none", |h| &h[..h.len().min(6)])
}

/// KPIs of the sessions just before and just after `b`.
pub fn before_after(ds: &Dataset, b: &Boundary, window: Window) -> BeforeAfter {
    let in_scope = |s: &&Session| b.project.as_ref().is_none_or(|p| *p == s.project);
    let before: Vec<&Session>;
    let after: Vec<&Session>;
    match window {
        Window::Days(days) => {
            let lo = b.at - Duration::days(days);
            let hi = b.at + Duration::days(days);
            before = ds
                .sessions
                .iter()
                .filter(in_scope)
                .filter(|s| s.started_at >= lo && s.started_at < b.at)
                .collect();
            after = ds
                .sessions
                .iter()
                .filter(in_scope)
                .filter(|s| s.started_at >= b.at && s.started_at < hi)
                .collect();
        }
        Window::Sessions(n) => {
            let prior: Vec<&Session> = ds
                .sessions
                .iter()
                .filter(in_scope)
                .filter(|s| s.started_at < b.at)
                .collect();
            before = prior[prior.len().saturating_sub(n)..].to_vec();
            after = ds
                .sessions
                .iter()
                .filter(in_scope)
                .filter(|s| s.started_at >= b.at)
                .take(n)
                .collect();
        }
    }
    let runs_of = |ss: &[&Session]| {
        let ids: BTreeSet<&str> = ss.iter().map(|s| s.run_id.as_str()).collect();
        ds.runs
            .iter()
            .filter(|r| ids.contains(r.id.as_str()))
            .collect::<Vec<_>>()
    };
    BeforeAfter {
        before: Kpis::compute(runs_of(&before), before.iter().copied()),
        after: Kpis::compute(runs_of(&after), after.iter().copied()),
        boundary: b.clone(),
    }
}

// ---------------------------------------------------------------------------
// Models and tools
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ModelRow {
    pub model: String,
    pub agent: Agent,
    #[serde(flatten)]
    pub stat: ModelStat,
}

pub fn models(ds: &Dataset) -> Vec<ModelRow> {
    let mut by: BTreeMap<(String, Agent), ModelStat> = BTreeMap::new();
    for s in ds.sessions_in_range() {
        for (model, m) in &s.models {
            let name = if model.is_empty() { "unknown" } else { model };
            let e = by.entry((name.to_owned(), s.agent)).or_default();
            e.requests += m.requests;
            e.errors += m.errors;
            e.tokens += m.tokens;
            e.cost_usd += m.cost_usd;
        }
    }
    let mut rows: Vec<ModelRow> = by
        .into_iter()
        .map(|((model, agent), stat)| ModelRow { model, agent, stat })
        .collect();
    rows.sort_by(|a, b| {
        b.stat
            .cost_usd
            .total_cmp(&a.stat.cost_usd)
            .then(b.stat.tokens.total().cmp(&a.stat.tokens.total()))
    });
    rows
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ToolRow {
    pub name: String,
    pub kind: &'static str,
    pub mcp_server: Option<String>,
    pub skill: Option<String>,
    pub calls: u64,
    pub errors: u64,
    pub error_rate: Option<f64>,
    pub avg_duration_ms: Option<f64>,
    pub sessions: usize,
}

pub fn tools(ds: &Dataset) -> Vec<ToolRow> {
    let mut by: BTreeMap<&ToolRef, (u64, u64, f64, BTreeSet<&str>)> = BTreeMap::new();
    for s in ds.sessions_in_range() {
        for call in s.turns.iter().flat_map(|t| &t.tools) {
            let e = by.entry(&call.tool).or_default();
            e.0 += 1;
            e.1 += u64::from(!call.success);
            e.2 += call.duration_ms;
            e.3.insert(&s.key);
        }
    }
    let mut rows: Vec<ToolRow> = by
        .into_iter()
        .map(|(tool, (calls, errors, dur, sessions))| ToolRow {
            name: tool.name.clone(),
            kind: tool.kind(),
            mcp_server: tool.mcp_server.clone(),
            skill: tool.skill.clone(),
            calls,
            errors,
            error_rate: ratio(errors, calls),
            avg_duration_ms: (calls > 0).then_some(dur / calls as f64),
            sessions: sessions.len(),
        })
        .collect();
    rows.sort_by(|a, b| b.calls.cmp(&a.calls).then(a.name.cmp(&b.name)));
    rows
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct Extension {
    pub agent: Agent,
    /// "mcp" or "skill"
    pub kind: &'static str,
    pub name: String,
    pub calls: u64,
}

/// MCP servers and skills configured in the user's global agent settings,
/// with how often each was used in the period (0 = unused).
///
/// Sources: `~/.claude.json` (`mcpServers`, also per project),
/// `~/.claude/skills/*/`, `~/.codex/config.toml` (`[mcp_servers.<name>]`),
/// `~/.codex/skills/*/`.
pub fn extensions(ds: &Dataset, home: &Path) -> Vec<Extension> {
    let mut found: BTreeSet<(Agent, &'static str, String)> = BTreeSet::new();
    if let Some(json) = std::fs::read_to_string(home.join(".claude.json"))
        .ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
    {
        let mut add = |servers: &Value| {
            for name in servers.as_object().into_iter().flat_map(|m| m.keys()) {
                found.insert((Agent::Claude, "mcp", name.clone()));
            }
        };
        add(&json["mcpServers"]);
        for p in json["projects"]
            .as_object()
            .into_iter()
            .flat_map(|m| m.values())
        {
            add(&p["mcpServers"]);
        }
    }
    if let Ok(toml) = std::fs::read_to_string(home.join(".codex/config.toml")) {
        for line in toml.lines() {
            let line = line.trim();
            if let Some(rest) = line
                .strip_prefix("[mcp_servers.")
                .and_then(|r| r.strip_suffix(']'))
            {
                let name = rest.split('.').next().unwrap_or(rest).trim_matches('"');
                found.insert((Agent::Codex, "mcp", name.to_owned()));
            }
        }
    }
    for (agent, dir) in [
        (Agent::Claude, ".claude/skills"),
        (Agent::Codex, ".codex/skills"),
    ] {
        for entry in std::fs::read_dir(home.join(dir))
            .into_iter()
            .flatten()
            .flatten()
        {
            if entry.path().join("SKILL.md").is_file() {
                found.insert((
                    agent,
                    "skill",
                    entry.file_name().to_string_lossy().into_owned(),
                ));
            }
        }
    }
    let tool_rows = tools(ds);
    let mut activations: HashMap<(Agent, &str), u64> = HashMap::new();
    for s in ds.sessions_in_range() {
        for (name, n) in &s.skill_uses {
            *activations.entry((s.agent, name.as_str())).or_default() += u64::from(*n);
        }
    }
    let mut out: Vec<Extension> = found
        .into_iter()
        .map(|(agent, kind, name)| {
            let calls = tool_rows
                .iter()
                .filter(|t| match kind {
                    "mcp" => {
                        t.mcp_server.as_deref() == Some(name.as_str())
                            || t.name.starts_with(&format!("{name}__"))
                    }
                    _ => t.skill.as_deref() == Some(name.as_str()),
                })
                .map(|t| t.calls)
                .sum::<u64>();
            // A skill can be used without a tool call (slash command, Codex),
            // and the Skill tool call also fires an activation: take the larger.
            let calls = match kind {
                "skill" => calls.max(
                    activations
                        .get(&(agent, name.as_str()))
                        .copied()
                        .unwrap_or(0),
                ),
                _ => calls,
            };
            Extension {
                agent,
                kind,
                name,
                calls,
            }
        })
        .collect();
    out.sort_by(|a, b| a.calls.cmp(&b.calls).then(a.cmp(b)));
    out
}

// ---------------------------------------------------------------------------
// Single run
// ---------------------------------------------------------------------------

pub struct RunDetail {
    pub run: Run,
    pub sessions: Vec<Session>,
}

/// One run with its sessions and their struggle reasons (which need the
/// agent's sessions of the 30 days before, so a Dataset is loaded).
pub fn run_detail(conn: &Connection, run_id: &str) -> Result<Option<RunDetail>> {
    let Some(run) = db::get_run(conn, run_id)? else {
        return Ok(None);
    };
    let to = run.started_at + Duration::seconds(1);
    let ds = Dataset::load(conn, run.started_at, to, None)?;
    let sessions = ds
        .sessions
        .into_iter()
        .filter(|s| s.run_id == run_id)
        .collect();
    Ok(Some(RunDetail { run, sessions }))
}

/// `[devmem] ■ Saved: 6 turns · AI 2m14s · cache 84% · +42/-11 lines · $0.18`
pub fn run_summary_line(conn: &Connection, run_id: &str) -> Result<String> {
    // Struggle reasons are not shown here, so skip the baseline.
    let Some(run) = db::get_run(conn, run_id)? else {
        anyhow::bail!("run {run_id} not found");
    };
    let rows = db::events_for_runs(conn, &[run_id])?;
    let detail = RunDetail {
        sessions: build_sessions(&run, &rows),
        run,
    };
    let k = Kpis::compute([&detail.run], &detail.sessions);
    Ok(format!(
        "[devmem] ■ Saved: {} turns · AI {} · cache {} · +{}/-{} lines · {}",
        k.turns,
        fmt_duration_ms(k.ai_time_ms),
        fmt_pct0(k.cache_hit_rate),
        k.lines_added,
        k.lines_deleted,
        if k.cost_sessions > 0 {
            fmt_usd(k.cost_usd)
        } else {
            "$—".into()
        },
    ))
}

// ---------------------------------------------------------------------------
// Formatting
// ---------------------------------------------------------------------------

/// `2m14s`, `45s`, `1h02m`
pub fn fmt_duration_ms(ms: f64) -> String {
    let secs = (ms / 1000.0).round().max(0.0) as u64;
    match secs {
        s if s < 60 => format!("{s}s"),
        s if s < 3600 => format!("{}m{:02}s", s / 60, s % 60),
        s => format!("{}h{:02}m", s / 3600, (s % 3600) / 60),
    }
}

pub fn fmt_usd(v: f64) -> String {
    format!("${v:.2}")
}

/// `84%`, or `—` when unknown.
pub fn fmt_pct0(v: Option<f64>) -> String {
    v.map_or_else(|| "—".into(), |v| format!("{:.0}%", v * 100.0))
}

/// `81.2%`, or `—` when unknown.
pub fn fmt_pct1(v: Option<f64>) -> String {
    v.map_or_else(|| "—".into(), |v| format!("{:.1}%", v * 100.0))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::db::tests::{sample_run, temp_db};
    use crate::db::{NewEvent, NewRun};
    use crate::otel::split_logs;
    use crate::otel::tests::{claude_record, logs_payload};
    use serde_json::json;

    pub(crate) const SEC: i64 = 1_000_000_000;

    /// Stores Claude-style log records for `run_id` as the receiver would.
    pub(crate) fn store_logs(
        conn: &mut Connection,
        run_id: &str,
        agent: Agent,
        records: Vec<Value>,
    ) {
        let records = split_logs(&logs_payload(records), agent);
        let payloads: Vec<String> = records.iter().map(|r| r.payload.to_string()).collect();
        let events: Vec<NewEvent<'_>> = records
            .iter()
            .zip(&payloads)
            .map(|(r, p)| NewEvent {
                run_id,
                agent_session_id: r.session_id.as_deref(),
                agent,
                signal: Signal::Logs,
                event_name: r.event_name.as_deref(),
                payload_json: p,
            })
            .collect();
        db::insert_events(conn, &events).unwrap();
    }

    pub(crate) fn prompt(s: &str, t: i64) -> Value {
        claude_record("user_prompt", s, t, &[])
    }

    pub(crate) fn api(s: &str, t: i64, cost: &str, input: &str, cache_read: &str) -> Value {
        claude_record(
            "api_request",
            s,
            t,
            &[
                ("model", "claude-opus-5-5"),
                ("cost_usd", cost),
                ("input_tokens", input),
                ("output_tokens", "50"),
                ("cache_read_tokens", cache_read),
                ("cache_creation_tokens", "0"),
                ("duration_ms", "1500"),
            ],
        )
    }

    pub(crate) fn tool(s: &str, t: i64, name: &str, ok: bool) -> Value {
        claude_record(
            "tool_result",
            s,
            t,
            &[
                ("tool_name", name),
                ("success", if ok { "true" } else { "false" }),
                ("duration_ms", "500"),
            ],
        )
    }

    pub(crate) fn decision(s: &str, t: i64, source: &str) -> Value {
        let d = if source == "user_reject" {
            "reject"
        } else {
            "accept"
        };
        claude_record(
            "tool_decision",
            s,
            t,
            &[("tool_name", "Bash"), ("decision", d), ("source", source)],
        )
    }

    fn set_started(conn: &Connection, run_id: &str, t: DateTime<Utc>) {
        conn.execute(
            "UPDATE runs SET started_at = ?2 WHERE id = ?1",
            rusqlite::params![run_id, db::to_sqlite_ts(t)],
        )
        .unwrap();
    }

    fn load_all(conn: &Connection) -> Dataset {
        Dataset::load(
            conn,
            Utc::now() - Duration::days(10),
            Utc::now() + Duration::days(1),
            None,
        )
        .unwrap()
    }

    #[test]
    fn turns_wait_time_and_kpis() {
        let (_dir, mut conn) = temp_db();
        db::insert_run(&conn, &sample_run("r1")).unwrap();
        let t0 = 1_800_000_000 * SEC;
        store_logs(
            &mut conn,
            "r1",
            Agent::Claude,
            vec![
                prompt("s1", t0),
                api("s1", t0 + SEC, "0.10", "100", "900"),
                tool("s1", t0 + 2 * SEC, "Bash", true),
                decision("s1", t0 + 2 * SEC, "user_temporary"),
                decision("s1", t0 + 2 * SEC, "config"),
                // user away for 60s
                prompt("s1", t0 + 62 * SEC),
                api("s1", t0 + 63 * SEC, "0.05", "100", "0"),
            ],
        );
        let detail = run_detail(&conn, "r1").unwrap().unwrap();
        assert_eq!(detail.sessions.len(), 1);
        let s = &detail.sessions[0];
        assert_eq!(s.turns.len(), 2);
        assert_eq!(s.turns[0].index, 1);
        assert_eq!(s.turns[0].duration_ms, 2000.0);
        assert_eq!(s.turns[1].wait_ms, 60_000.0);
        let k = &s.kpi;
        assert_eq!(k.turns, 2);
        assert_eq!(k.ai_time_ms, 1500.0 * 2.0 + 500.0);
        assert_eq!(k.wait_time_ms, 60_000.0);
        assert_eq!(k.interventions, 1, "config approvals are not human");
        assert!((k.cost_usd - 0.15).abs() < 1e-9);
        assert_eq!(k.tokens.cache_read, 900);
        // 900 / (200 + 900)
        assert!((k.cache_hit_rate.unwrap() - 900.0 / 1100.0).abs() < 1e-9);
        assert_eq!(s.models["claude-opus-5-5"].requests, 2);

        let line = run_summary_line(&conn, "r1").unwrap();
        assert_eq!(
            line,
            "[devmem] ■ Saved: 2 turns · AI 4s · cache 82% · +0/-0 lines · $0.15"
        );
    }

    #[test]
    fn startup_only_sessions_are_ignored() {
        let (_dir, mut conn) = temp_db();
        db::insert_run(&conn, &sample_run("r1")).unwrap();
        // What `claude -p` without a prompt sends before exiting.
        store_logs(
            &mut conn,
            "r1",
            Agent::Claude,
            vec![
                claude_record("managed_settings_resolved", "s", 1, &[]),
                claude_record("mcp_server_connection", "s", 2, &[("status", "connected")]),
            ],
        );
        let d = run_detail(&conn, "r1").unwrap().unwrap();
        assert!(d.sessions.is_empty());
        assert!(run_summary_line(&conn, "r1").unwrap().contains(" 0 turns "));
    }

    #[test]
    fn sessions_split_on_clear() {
        let (_dir, mut conn) = temp_db();
        db::insert_run(&conn, &sample_run("r1")).unwrap();
        let t0 = 1_800_000_000 * SEC;
        store_logs(
            &mut conn,
            "r1",
            Agent::Claude,
            vec![
                prompt("a", t0),
                prompt("b", t0 + SEC),
                prompt("b", t0 + 2 * SEC),
            ],
        );
        let d = run_detail(&conn, "r1").unwrap().unwrap();
        let turns: Vec<u32> = d.sessions.iter().map(|s| s.kpi.turns).collect();
        assert_eq!(turns, [1, 2]);
    }

    #[test]
    fn tool_error_loop_and_reject_flags() {
        let (_dir, mut conn) = temp_db();
        db::insert_run(&conn, &sample_run("r1")).unwrap();
        let t0 = (Utc::now().timestamp() - 60) * SEC;
        store_logs(
            &mut conn,
            "r1",
            Agent::Claude,
            vec![
                prompt("s", t0),
                tool("s", t0 + 1, "Bash", false),
                tool("s", t0 + 2, "Read", true), // other tools do not reset the streak
                tool("s", t0 + 3, "Bash", false),
                tool("s", t0 + 4, "Bash", false),
                tool("s", t0 + 5, "Bash", false),
                tool("s", t0 + 6, "Bash", true),
                decision("s", t0 + 7, "user_reject"),
                decision("s", t0 + 8, "user_abort"),
            ],
        );
        let ds = load_all(&conn);
        let s = &ds.sessions[0];
        assert_eq!(s.kpi.max_error_streak, Some(("Bash".into(), 4)));
        // The per-run timeline carries the same reasons.
        let d = run_detail(&conn, "r1").unwrap().unwrap();
        assert_eq!(d.sessions[0].reasons, s.reasons);
        let labels: Vec<&str> = s.reasons.iter().map(|r| r.label.as_str()).collect();
        assert_eq!(
            labels,
            ["tool_error_loop(Bash x4)", "user_reject(1), user_abort(1)"]
        );
        assert_eq!(struggles(&ds).len(), 1);
    }

    #[test]
    fn outliers_need_a_baseline() {
        let (_dir, mut conn) = temp_db();
        let now = Utc::now();
        for i in 0..6 {
            let id = format!("r{i}");
            db::insert_run(&conn, &sample_run(&id)).unwrap();
            let start = now - Duration::days(6 - i);
            set_started(&conn, &id, start);
            let t = start.timestamp() * SEC;
            let cost = if i == 5 { "0.50" } else { "0.10" };
            store_logs(
                &mut conn,
                &id,
                Agent::Claude,
                vec![prompt(&id, t), api(&id, t + 1, cost, "1", "0")],
            );
        }
        let ds = load_all(&conn);
        let last = ds.sessions.last().unwrap();
        assert_eq!(last.reasons.len(), 1);
        assert_eq!(last.reasons[0].label, "high_cost(5.0x avg)");
        // The first sessions have fewer than MIN_BASELINE_SESSIONS before them.
        assert!(ds.sessions[..5].iter().all(|s| s.reasons.is_empty()));
    }

    /// Stores one session per spec (project, cost or None for "not reported"),
    /// one day apart, oldest first.
    fn seed_sessions(conn: &mut Connection, specs: &[(&'static str, Option<&str>)]) {
        let now = Utc::now();
        for (i, (project, cost)) in specs.iter().enumerate() {
            let id = format!("r{i}");
            let run = NewRun {
                project,
                ..sample_run(&id)
            };
            db::insert_run(conn, &run).unwrap();
            let start = now - Duration::days((specs.len() - i) as i64);
            set_started(conn, &id, start);
            let t = start.timestamp() * SEC;
            let mut recs = vec![prompt(&id, t)];
            match cost {
                Some(c) => recs.push(api(&id, t + 1, c, "1", "0")),
                None => recs.push(tool(&id, t + 1, "Bash", true)),
            }
            store_logs(conn, &id, Agent::Claude, recs);
        }
    }

    #[test]
    fn cost_baseline_ignores_unreported_cost() {
        let (_dir, mut conn) = temp_db();
        let mut specs = vec![("devmem", Some("0.10")); 5];
        specs.extend([("devmem", None); 5]);
        specs.push(("devmem", Some("0.15")));
        seed_sessions(&mut conn, &specs);
        let ds = load_all(&conn);
        // Counting the 5 unknown costs as $0 would make 0.15 "3.0x avg".
        assert!(ds.sessions.last().unwrap().reasons.is_empty());
    }

    #[test]
    fn struggle_flags_do_not_depend_on_the_project_filter() {
        let (_dir, mut conn) = temp_db();
        let mut specs = vec![("other", Some("0.10")); 5];
        specs.push(("devmem", Some("0.50")));
        seed_sessions(&mut conn, &specs);
        let from = Utc::now() - Duration::days(10);
        let to = Utc::now() + Duration::days(1);
        let all = Dataset::load(&conn, from, to, None).unwrap();
        let one = Dataset::load(&conn, from, to, Some("devmem")).unwrap();
        assert_eq!(one.sessions.len(), 1);
        assert_eq!(one.runs.len(), 1);
        assert_eq!(
            one.sessions[0].reasons,
            all.sessions.last().unwrap().reasons
        );
        assert_eq!(one.sessions[0].reasons[0].label, "high_cost(5.0x avg)");
    }

    #[test]
    fn codex_events_normalize() {
        let (_dir, mut conn) = temp_db();
        let run = NewRun {
            agent: Agent::Codex,
            ..sample_run("c1")
        };
        db::insert_run(&conn, &run).unwrap();
        let kv = |k: &str, v: &str| json!({ "key": k, "value": { "stringValue": v } });
        // Shape observed from codex-cli 0.179 (docs/otel-events.md): eventName is
        // a tracing call site, timeUnixNano is "0" and the time is in event.timestamp.
        let rec = |name: &str, sec: u32, extra: Vec<Value>| {
            let mut attrs = vec![
                kv("event.name", name),
                kv(
                    "event.timestamp",
                    &format!("2026-12-22T00:23:{sec:02}.000Z"),
                ),
                kv("conversation.id", "conv"),
                kv("model", "gpt-5.5-codex"),
            ];
            attrs.extend(extra);
            json!({
                "eventName": "event otel/src/events/session_telemetry.rs:398",
                "timeUnixNano": "0",
                "severityText": "INFO",
                "attributes": attrs,
            })
        };
        store_logs(
            &mut conn,
            "c1",
            Agent::Codex,
            vec![
                rec("codex.conversation_starts", 1, vec![]),
                // Not a model request: ignored.
                rec(
                    "codex.api_request",
                    1,
                    vec![kv("duration_ms", "722"), kv("endpoint", "/models")],
                ),
                rec("codex.user_prompt", 2, vec![]),
                rec("codex.api_request", 3, vec![kv("duration_ms", "800")]),
                rec(
                    "codex.sse_event",
                    4,
                    vec![
                        kv("event.kind", "response.completed"),
                        kv("input_token_count", "1000"),
                        kv("cached_token_count", "600"),
                        kv("output_token_count", "200"),
                    ],
                ),
                rec(
                    "codex.tool_decision",
                    5,
                    vec![
                        kv("tool_name", "shell"),
                        kv("decision", "denied"),
                        kv("source", "User"),
                    ],
                ),
                rec(
                    "codex.tool_result",
                    6,
                    vec![
                        kv("tool_name", "shell"),
                        kv("success", "false"),
                        kv("duration_ms", "200"),
                        kv("mcp_server", ""),
                    ],
                ),
                rec(
                    "codex.tool_result",
                    7,
                    vec![
                        kv("tool_name", "search"),
                        kv("success", "true"),
                        kv("mcp_server", "docs"),
                    ],
                ),
                rec(
                    "codex.tool_decision",
                    8,
                    vec![
                        kv("decision", "denied_with_network_policy_deny"),
                        kv("source", "User"),
                    ],
                ),
                rec(
                    "codex.tool_decision",
                    8,
                    vec![
                        kv("decision", "approved"),
                        kv("source", "AutomatedReviewer"),
                    ],
                ),
                rec("codex.skill_invocation", 9, vec![kv("skill.name", "pdf")]),
                // Priced long after the turn ended.
                rec(
                    "codex.turn_cost",
                    59,
                    vec![kv("usage.estimated_usd", "0.042")],
                ),
            ],
        );
        let d = run_detail(&conn, "c1").unwrap().unwrap();
        let s = &d.sessions[0];
        assert_eq!(s.session_id.as_deref(), Some("conv"));
        assert_eq!(s.kpi.turns, 1, "leading events join the first turn");
        assert_eq!(
            s.kpi.tokens,
            Tokens {
                input: 400,
                output: 200,
                cache_read: 600,
                cache_creation: 0
            }
        );
        assert_eq!(s.kpi.rejects, 2);
        assert_eq!(s.kpi.interventions, 2, "AutomatedReviewer is not human");
        assert_eq!(s.skill_uses.get("pdf"), Some(&1));
        assert!(s.kpi.cost_reported, "turn_cost prices the session");
        assert!((s.kpi.cost_usd - 0.042).abs() < 1e-9);
        assert_eq!(
            s.ended_at.to_rfc3339(),
            "2026-12-22T00:23:09+00:00",
            "late turn_cost does not stretch the session"
        );
        assert_eq!(s.kpi.tool_errors, 1);
        assert_eq!(s.kpi.api_requests, 1, "/models is not a model request");
        assert_eq!(s.models["gpt-5.5-codex"].requests, 1);
        assert_eq!(s.kpi.ai_time_ms, 1000.0);
        let tools: Vec<_> = s.turns[0]
            .tools
            .iter()
            .map(|c| (c.tool.name.as_str(), c.tool.mcp_server.as_deref()))
            .collect();
        assert_eq!(tools, [("shell", None), ("search", Some("docs"))]);
        assert_eq!(
            s.turns[0].started_at.to_rfc3339(),
            "2026-12-22T00:23:01+00:00"
        );
    }

    #[test]
    fn codex_responses_count_as_model_requests() {
        let (_dir, mut conn) = temp_db();
        let run = NewRun {
            agent: Agent::Codex,
            ..sample_run("c1")
        };
        db::insert_run(&conn, &run).unwrap();
        let kv = |k: &str, v: &str| json!({ "key": k, "value": { "stringValue": v } });
        let response = |t: &str| {
            json!({ "timeUnixNano": t, "attributes": [
                kv("event.name", "codex.sse_event"),
                kv("conversation.id", "conv"),
                kv("model", "gpt-5.5-codex"),
                kv("event.kind", "response.completed"),
                kv("input_token_count", "100"),
                kv("output_token_count", "10"),
            ] })
        };
        // No codex.api_request for the model calls, only their responses.
        store_logs(
            &mut conn,
            "c1",
            Agent::Codex,
            vec![response("5"), response("6")],
        );
        let d = run_detail(&conn, "c1").unwrap().unwrap();
        assert_eq!(d.sessions[0].models["gpt-5.5-codex"].requests, 2);
    }

    #[test]
    fn codex_without_turn_cost_has_unknown_cost() {
        let (_dir, mut conn) = temp_db();
        let run = NewRun {
            agent: Agent::Codex,
            ..sample_run("c1")
        };
        db::insert_run(&conn, &run).unwrap();
        let kv = |k: &str, v: &str| json!({ "key": k, "value": { "stringValue": v } });
        store_logs(
            &mut conn,
            "c1",
            Agent::Codex,
            vec![json!({ "timeUnixNano": "5", "attributes": [
                kv("event.name", "codex.sse_event"),
                kv("conversation.id", "conv"),
                kv("event.kind", "response.completed"),
                kv("input_token_count", "1000"),
                kv("cached_token_count", "600"),
                kv("cache_write_token_count", "100"),
                kv("output_token_count", "50"),
                kv("tool_token_count", "1050"),
            ] })],
        );
        let d = run_detail(&conn, "c1").unwrap().unwrap();
        let s = &d.sessions[0];
        assert_eq!(
            s.kpi.tokens,
            Tokens {
                input: 300,
                output: 50,
                cache_read: 600,
                cache_creation: 100
            },
            "input excludes cached and cache-write tokens; tool_token_count is ignored"
        );
        assert!(!s.kpi.cost_reported);
        let k = Kpis::compute([&d.run], &d.sessions);
        assert_eq!(k.avg_cost_per_session, None, "unknown cost is not $0");
        assert!(
            run_summary_line(&conn, "c1")
                .unwrap()
                .ends_with("lines · $—")
        );
    }

    #[test]
    fn mcp_and_skill_tools_are_identified() {
        let attrs = json!([
            { "key": "tool_name", "value": { "stringValue": "mcp_tool" } },
            { "key": "tool_parameters", "value": { "stringValue": "{\"mcp_server_name\":\"github\",\"mcp_tool_name\":\"create_pr\"}" } },
        ]);
        let t = tool_ref(Some(&attrs));
        assert_eq!(
            (t.name.as_str(), t.kind()),
            ("mcp__github__create_pr", "mcp")
        );

        let attrs = json!([{ "key": "tool_name", "value": { "stringValue": "mcp__slack__post" } }]);
        assert_eq!(tool_ref(Some(&attrs)).mcp_server.as_deref(), Some("slack"));

        let attrs = json!([
            { "key": "tool_name", "value": { "stringValue": "Skill" } },
            { "key": "tool_parameters", "value": { "stringValue": "{\"skill_name\":\"pdf\"}" } },
        ]);
        let t = tool_ref(Some(&attrs));
        assert_eq!((t.name.as_str(), t.kind()), ("Skill(pdf)", "skill"));
    }

    fn point(temporality: i64, start: &str, ty: &str, v: f64) -> Point {
        Point {
            name: "claude_code.token.usage".into(),
            temporality,
            start: start.parse().unwrap(),
            attrs: vec![("type".into(), ty.into())],
            value: v,
        }
    }

    #[test]
    fn metrics_respect_temporality() {
        // Delta: summed.
        let delta = [point(1, "1", "input", 10.0), point(1, "2", "input", 5.0)];
        assert_eq!(metric_by(&delta, "token.usage", "type")["input"], 15.0);
        // Cumulative: max per start time, then summed across start times (restarts).
        let cumulative = [
            point(2, "1", "input", 10.0),
            point(2, "1", "input", 30.0),
            point(2, "9", "input", 7.0),
            point(2, "1", "output", 4.0),
        ];
        let by = metric_by(&cumulative, "token.usage", "type");
        assert_eq!(by["input"], 37.0);
        assert_eq!(by["output"], 4.0);
        assert_eq!(
            temporality(Some(&json!("AGGREGATION_TEMPORALITY_CUMULATIVE"))),
            2
        );
    }

    #[test]
    fn metrics_fill_in_when_logs_have_no_usage() {
        let (_dir, mut conn) = temp_db();
        db::insert_run(&conn, &sample_run("r1")).unwrap();
        store_logs(&mut conn, "r1", Agent::Claude, vec![prompt("s", 1)]);
        let metrics = json!({ "resourceMetrics": [{ "scopeMetrics": [{ "metrics": [
            { "name": "claude_code.cost.usage", "sum": { "aggregationTemporality": 1, "dataPoints": [
                { "asDouble": 0.2, "attributes": [{ "key": "session.id", "value": { "stringValue": "s" } }, { "key": "model", "value": { "stringValue": "m" } }] }
            ] } },
            { "name": "claude_code.token.usage", "sum": { "aggregationTemporality": 1, "dataPoints": [
                { "asInt": "300", "attributes": [{ "key": "session.id", "value": { "stringValue": "s" } }, { "key": "type", "value": { "stringValue": "cacheRead" } }] },
                { "asInt": "100", "attributes": [{ "key": "session.id", "value": { "stringValue": "s" } }, { "key": "type", "value": { "stringValue": "input" } }] }
            ] } }
        ] }] }] });
        for r in crate::otel::split_metrics(&metrics) {
            db::insert_events(
                &mut conn,
                &[NewEvent {
                    run_id: "r1",
                    agent_session_id: r.session_id.as_deref(),
                    agent: Agent::Claude,
                    signal: Signal::Metrics,
                    event_name: r.event_name.as_deref(),
                    payload_json: &r.payload.to_string(),
                }],
            )
            .unwrap();
        }
        let d = run_detail(&conn, "r1").unwrap().unwrap();
        let k = &d.sessions[0].kpi;
        assert!(k.from_metrics);
        assert!((k.cost_usd - 0.2).abs() < 1e-9);
        assert_eq!(k.tokens.cache_read, 300);
        assert_eq!(k.cache_hit_rate, Some(0.75));
    }

    #[test]
    fn turn_bands_and_clear_hint() {
        let (_dir, mut conn) = temp_db();
        db::insert_run(&conn, &sample_run("r1")).unwrap();
        let t0 = (Utc::now().timestamp() - 3600) * SEC;
        let mut recs = Vec::new();
        for i in 0..12 {
            let t = t0 + i * 10 * SEC;
            let cost = if i < 5 { "0.01" } else { "0.05" };
            recs.push(prompt("s", t));
            recs.push(api("s", t + 1, cost, "10", "0"));
        }
        store_logs(&mut conn, "r1", Agent::Claude, recs);
        let ds = load_all(&conn);
        let bands = turn_bands(&ds);
        assert_eq!(bands[0].turns, 5);
        assert_eq!(bands[1].turns, 5);
        assert_eq!(bands[2].turns, 2);
        assert_eq!(bands[3].turns, 0);
        assert!((bands[0].avg_cost_usd.unwrap() - 0.01).abs() < 1e-9);
        assert_eq!(clear_hint(&bands), Some(5));
    }

    #[test]
    fn grouping_timeseries_and_plan_vs_edit() {
        let (_dir, mut conn) = temp_db();
        let now = Utc::now();
        let mk = |id: &'static str, agent: Agent, branch: &'static str, mode: Mode| NewRun {
            agent,
            branch: Some(branch),
            mode,
            ..sample_run(id)
        };
        for (i, run) in [
            mk("p1", Agent::Claude, "feat/a", Mode::Plan),
            mk("e1", Agent::Claude, "feat/a", Mode::Edit),
            mk("e2", Agent::Codex, "feat/b", Mode::Edit),
            mk("m1", Agent::Claude, "main", Mode::Edit),
        ]
        .iter()
        .enumerate()
        {
            db::insert_run(&conn, run).unwrap();
            let start = now - Duration::hours(4 - i as i64);
            set_started(&conn, run.id, start);
            let t = start.timestamp() * SEC;
            store_logs(
                &mut conn,
                run.id,
                run.agent,
                vec![prompt(run.id, t), api(run.id, t + 1, "0.10", "1", "0")],
            );
        }
        let ds = load_all(&conn);
        let groups = grouped(&ds, GroupBy::Agent);
        assert_eq!(
            groups
                .iter()
                .map(|g| (g.key.as_str(), g.kpis.runs))
                .collect::<Vec<_>>(),
            [("claude", 3), ("codex", 1)]
        );
        let total = summary(&ds);
        assert_eq!((total.runs, total.sessions), (4, 4));
        assert!((total.avg_cost_per_session.unwrap() - 0.10).abs() < 1e-9);

        let series = timeseries(&ds, Granularity::Week, GroupBy::None);
        assert_eq!(series.iter().map(|p| p.kpis.runs).sum::<usize>(), 4);

        let pe = plan_vs_edit(&ds);
        assert_eq!(pe.plan_then_edit.works, 1);
        assert_eq!(pe.edit_only.works, 1, "main is excluded");
        assert!((pe.plan_then_edit.avg_cost_usd.unwrap() - 0.20).abs() < 1e-9);
    }

    #[test]
    fn boundaries_from_annotations_and_rules_changes() {
        let (_dir, mut conn) = temp_db();
        let now = Utc::now();
        for (i, hash) in [
            "aaaaaa111111",
            "aaaaaa111111",
            "bbbbbb222222",
            "bbbbbb222222",
        ]
        .iter()
        .enumerate()
        {
            let id = format!("r{i}");
            let run = NewRun {
                rules_hash: Some(hash),
                ..sample_run(&id)
            };
            db::insert_run(&conn, &run).unwrap();
            let start = now - Duration::days(4 - i as i64);
            set_started(&conn, &id, start);
            let t = start.timestamp() * SEC;
            let cost = if i < 2 { "0.30" } else { "0.10" };
            store_logs(
                &mut conn,
                &id,
                Agent::Claude,
                vec![prompt(&id, t), api(&id, t + 1, cost, "1", "0")],
            );
        }
        let ann = db::insert_annotation(&conn, None, Category::Rules, "shorter rules").unwrap();
        conn.execute(
            "UPDATE annotations SET created_at = ?2 WHERE id = ?1",
            rusqlite::params![
                ann,
                db::to_sqlite_ts(now - Duration::days(2) - Duration::hours(1))
            ],
        )
        .unwrap();

        let ds = load_all(&conn);
        let bs = boundaries(&ds);
        assert_eq!(bs.len(), 2);
        assert_eq!(bs[0].kind, BoundaryKind::Annotation);
        assert_eq!(bs[0].rules_hash.as_deref(), Some("bbbbbb222222"));
        assert_eq!(bs[1].kind, BoundaryKind::RulesChange);
        assert_eq!(bs[1].label, "devmem: rules aaaaaa -> bbbbbb");

        let ba = before_after(&ds, &bs[1], Window::Days(7));
        assert_eq!((ba.before.sessions, ba.after.sessions), (2, 2));
        assert!((ba.before.avg_cost_per_session.unwrap() - 0.30).abs() < 1e-9);
        assert!((ba.after.avg_cost_per_session.unwrap() - 0.10).abs() < 1e-9);
        let ba = before_after(&ds, &bs[1], Window::Sessions(1));
        assert_eq!((ba.before.sessions, ba.after.sessions), (1, 1));
    }

    #[test]
    fn removing_and_restoring_rule_files_are_boundaries() {
        let (_dir, conn) = temp_db();
        let now = Utc::now();
        for (i, hash) in [Some("aaaaaa111111"), None, Some("aaaaaa111111")]
            .iter()
            .enumerate()
        {
            let id = format!("r{i}");
            let run = NewRun {
                rules_hash: *hash,
                ..sample_run(&id)
            };
            db::insert_run(&conn, &run).unwrap();
            set_started(&conn, &id, now - Duration::days(3 - i as i64));
        }
        let ds = load_all(&conn);
        let labels: Vec<_> = boundaries(&ds).into_iter().map(|b| b.label).collect();
        assert_eq!(
            labels,
            [
                "devmem: rules aaaaaa -> none",
                "devmem: rules none -> aaaaaa"
            ]
        );
    }

    #[test]
    fn launch_directory_changes_are_not_rule_changes() {
        let (_dir, conn) = temp_db();
        let now = Utc::now();
        // Alternating between the root and packages/web, which has its own
        // AGENTS.md, then editing the rules in packages/web.
        let runs = [
            ("", "aaaaaa111111"),
            ("packages/web", "bbbbbb222222"),
            ("", "aaaaaa111111"),
            ("packages/web", "bbbbbb222222"),
            ("packages/web", "cccccc333333"),
        ];
        for (i, (dir, hash)) in runs.iter().enumerate() {
            let id = format!("r{i}");
            let run = NewRun {
                rules_hash: Some(hash),
                workdir: Some(dir),
                ..sample_run(&id)
            };
            db::insert_run(&conn, &run).unwrap();
            set_started(&conn, &id, now - Duration::days(5 - i as i64));
        }
        let ds = load_all(&conn);
        let labels: Vec<_> = boundaries(&ds).into_iter().map(|b| b.label).collect();
        assert_eq!(labels, ["devmem/packages/web: rules bbbbbb -> cccccc"]);
    }

    #[test]
    fn extensions_lists_unused_mcp_and_skills() {
        let (_dir, conn) = temp_db();
        let home = tempfile::tempdir().unwrap();
        std::fs::write(
            home.path().join(".claude.json"),
            r#"{"mcpServers":{"github":{}},"projects":{"/x":{"mcpServers":{"slack":{}}}}}"#,
        )
        .unwrap();
        std::fs::create_dir_all(home.path().join(".codex")).unwrap();
        std::fs::write(
            home.path().join(".codex/config.toml"),
            "[mcp_servers.docs]\ncommand = \"x\"\n[mcp_servers.docs.env]\n",
        )
        .unwrap();
        std::fs::create_dir_all(home.path().join(".claude/skills/pdf")).unwrap();
        std::fs::write(home.path().join(".claude/skills/pdf/SKILL.md"), "").unwrap();
        let ds = load_all(&conn);
        let ext = extensions(&ds, home.path());
        assert!(ext.iter().all(|e| e.calls == 0));
        // A skill activation without a tool call counts as use.
        let mut conn = conn;
        db::insert_run(&conn, &sample_run("r1")).unwrap();
        store_logs(
            &mut conn,
            "r1",
            Agent::Claude,
            vec![
                prompt("s", (Utc::now().timestamp() - 61) * SEC),
                claude_record(
                    "skill_activated",
                    "s",
                    (Utc::now().timestamp() - 60) * SEC,
                    &[("skill.name", "pdf")],
                ),
            ],
        );
        let ds = load_all(&conn);
        let ext = extensions(&ds, home.path());
        let pdf = ext.iter().find(|e| e.name == "pdf").unwrap();
        assert_eq!(pdf.calls, 1);
        let ext: Vec<_> = ext.into_iter().filter(|e| e.name != "pdf").collect();
        let names: Vec<(&str, &str)> = ext.iter().map(|e| (e.kind, e.name.as_str())).collect();
        assert_eq!(
            names,
            [("mcp", "github"), ("mcp", "slack"), ("mcp", "docs")]
        );
        assert!(ext.iter().all(|e| e.calls == 0));
    }

    #[test]
    fn formatting() {
        assert_eq!(fmt_duration_ms(134_000.0), "2m14s");
        assert_eq!(fmt_duration_ms(45_400.0), "45s");
        assert_eq!(fmt_duration_ms(3_720_000.0), "1h02m");
        assert_eq!(fmt_pct0(Some(0.844)), "84%");
        assert_eq!(fmt_pct1(None), "—");
        assert_eq!(fmt_usd(0.176), "$0.18");
    }
}
