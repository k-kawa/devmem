# devmem specification

## 1. Purpose

devmem helps you measure how efficiently you use coding agents (Claude Code, Codex), so you can improve your workflow, prompts, rules (`CLAUDE.md` / `AGENTS.md`) and tool choices based on data.

### 1.1 Questions it answers

- **Where did I get stuck?** Find sessions with repeated tool errors, rejections or aborts (`user_reject` / `user_abort`), or far more turns or cost than usual, and see what happened turn by turn.
- **Which changes helped?** Record changes (annotations) such as rule edits, plan mode, a new skill or MCP server, and compare efficiency before and after.
- **Is my context healthy?** Prompt-cache hit rate, and the turn count after which cost or error rate per turn jumps (when to `/clear`).
- **Which agent and model for what?** Claude Code and Codex on the same scale.

### 1.2 Design decisions

- **Narrow scope.** Measurement, visualization and review only. No long-term-memory MCP server or similar.
- **Single binary.** `~/.local/bin/devmem` does everything. The dashboard (`web/`, React + TypeScript) is built into one HTML file by `build.rs` during `cargo build` and embedded with `include_str!`. Node.js is needed only at build time.
- **Transparent launcher with an in-process OTLP receiver.** `devmem run <agent>` starts the real CLI with `Stdio::inherit()` (no ACP client), so the agent's TUI works unchanged. An OTLP/HTTP JSON receiver runs in the same process on `127.0.0.1:0` and stops when the child exits. No daemon; parallel runs never collide on ports.
- **Local data only.** Attributes are stored as received, including `user.email`, account IDs and tool commands and arguments. Prompt and response text is never requested (`OTEL_LOG_USER_PROMPTS` is not set). See [`otel-events.md`](otel-events.md) section 5.
- **ELT.** Only `logs` (primary) and `metrics` (auxiliary) are stored raw in `raw_otel_events`. `POST /v1/traces` returns `200 OK` and is discarded. KPIs, struggles and context-health metrics are computed on demand by `stats` and `report`. Old raw events can be pruned.
- **Automatic detection first.** Manual ratings don't last, so the main signals are automatic: `user_reject` / `user_abort`, consecutive tool errors, rule-file hash changes. Lines changed only tell `plan` from `edit` and are shown for reference; they are not a KPI.

## 2. Commands and stack

| Command | Role |
| :--- | :--- |
| `devmem run <claude\|codex> [--mode <mode>] [--title <title>] [-- <agent args>...]` | Starts the receiver, records git context and the rule-file hash and size in `runs`, launches the agent, records `git diff --shortstat` at exit and prints a one-line summary. |
| `devmem note "<message>" [--project <p>] [--category <c>]` | Records a change in `annotations`. Shown as a vertical marker on dashboard charts. |
| `devmem stats [--port 8787] [--open]` | Serves the embedded dashboard on `127.0.0.1`. |
| `devmem report [--days 7] [--project <p>]` | Prints a short Markdown summary, meant to be handed to an agent. |
| `devmem prune --older-than <days>` | Deletes old `raw_otel_events` and runs `VACUUM`. |

New agents are added as launch adapters in `runner.rs`.

Crates: `clap` (derive), `rusqlite` (bundled), `tokio`, `axum`, `serde` / `serde_json`, `sha2`, `open`, `chrono`, `uuid`, `anyhow`, `flate2`, `libc`.

## 3. Database (SQLite)

- Path: `$HOME/.local/share/devmem/memory.db` (created if missing), or `DEVMEM_DB`.
- Every connection sets `journal_mode = WAL`, `busy_timeout = 3000`, `foreign_keys = ON`.
- The schema version is `PRAGMA user_version`; `db.rs` applies `MIGRATIONS` in order inside `BEGIN IMMEDIATE`, re-reading the version so parallel runs never apply one twice. A database newer than the binary is refused.

### 3.1 Schema (v1)

```sql
-- One `devmem run` launch.
CREATE TABLE IF NOT EXISTS runs (
    id TEXT PRIMARY KEY,              -- UUID
    agent TEXT NOT NULL CHECK (agent IN ('claude', 'codex', 'other')),
    project TEXT NOT NULL,            -- git repository name, or directory name
    branch TEXT,                      -- branch at start (grouping, plan -> edit pairing)
    start_commit TEXT,
    end_commit TEXT,
    title TEXT,
    mode TEXT NOT NULL DEFAULT 'edit' CHECK (mode IN ('plan', 'edit', 'review', 'other')),
    status TEXT NOT NULL DEFAULT 'running' CHECK (status IN ('running', 'completed', 'aborted')),
    rules_hash TEXT,                  -- first 12 hex chars of SHA-256 of CLAUDE.md / AGENTS.md
    rules_bytes INTEGER NOT NULL DEFAULT 0,
    lines_added INTEGER NOT NULL DEFAULT 0,
    lines_deleted INTEGER NOT NULL DEFAULT 0,
    started_at DATETIME DEFAULT CURRENT_TIMESTAMP,
    ended_at DATETIME
);

-- Raw OTLP records (logs and metrics only).
CREATE TABLE IF NOT EXISTS raw_otel_events (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    run_id TEXT NOT NULL REFERENCES runs(id) ON DELETE CASCADE,
    agent_session_id TEXT,            -- session.id / conversation.id (changes on /clear)
    agent TEXT NOT NULL,
    signal TEXT NOT NULL CHECK (signal IN ('logs', 'metrics')),
    event_name TEXT,                  -- e.g. 'claude_code.api_request'
    payload_json TEXT NOT NULL,       -- one record per row, envelope kept (4.1)
    received_at DATETIME DEFAULT CURRENT_TIMESTAMP
);

-- Changes to compare before and after.
CREATE TABLE IF NOT EXISTS annotations (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    project TEXT,                     -- NULL applies to all projects
    category TEXT NOT NULL DEFAULT 'workflow'
        CHECK (category IN ('rules', 'workflow', 'tool', 'model', 'other')),
    note TEXT NOT NULL,
    created_at DATETIME DEFAULT CURRENT_TIMESTAMP
);

CREATE INDEX IF NOT EXISTS idx_runs_started_at ON runs(started_at);
CREATE INDEX IF NOT EXISTS idx_runs_group ON runs(agent, project, mode, rules_hash);
CREATE INDEX IF NOT EXISTS idx_raw_otel_run ON raw_otel_events(run_id, agent_session_id, signal);
CREATE INDEX IF NOT EXISTS idx_raw_otel_event_name ON raw_otel_events(event_name, received_at);
CREATE INDEX IF NOT EXISTS idx_annotations_created_at ON annotations(created_at);
```

### 3.2 Migrations

- **v2**: `ALTER TABLE runs ADD COLUMN workdir TEXT;` The launch directory relative to the repository root (`""` at the root, NULL outside git). `rules_hash` covers the root's and the launch directory's rule files, so in a monorepo it depends on where you launch; rule-change boundaries (5.3) compare runs from the same place.

## 4. `devmem run`

### 4.1 Lifecycle

1. **Record the run.** Read the repository name, branch and `HEAD` (directory name outside git). Hash `CLAUDE.md` / `AGENTS.md` in the repository root and the current directory. Insert a `runs` row with `status = 'running'`.
2. **Start the receiver** (`axum` on `127.0.0.1:0`, a `tokio` task):
   - `POST /v1/logs`: one row per log record. Each `payload_json` keeps the resource and scope (`resourceLogs[1] / scopeLogs[1] / logRecords[1]`), so it is valid OTLP JSON on its own. The event name is taken from, in order: the `event.name` attribute if it is a dotted identifier, `eventName`, the body string, the `event.name` attribute with the agent prefix (`claude_code.` / `codex.`). The session ID is `session.id` (Claude Code) or `conversation.id` (Codex), from the record and then the resource.
   - `POST /v1/metrics`: one row per metric per session (data points span sessions after `/clear`). The event name is the metric name.
   - `POST /v1/traces`: `200 OK`, not stored.
   - gzip bodies are decoded. Protobuf gets `415` and broken JSON `400`, so nothing is dropped silently.
3. **Print the start line.** All devmem output goes to stderr, so the agent's stdout stays clean:
   `[devmem] ● Recording (run: a1b2c3 | claude | feat/auth | rules: 9f3a1c · 4.2KB | otel: :54321)`
4. **Launch the agent** with inherited stdio and the `-- <args>` unchanged. devmem ignores SIGINT / SIGQUIT (the terminal delivers them to the agent too) and forwards SIGTERM / SIGHUP. If the launch fails, the run row is deleted. devmem exits with the agent's exit code (`128 + signal` for a signal).
5. **Finish.** Wait 300 ms for the last flush, then stop the receiver.
   - Lines changed are `git diff --shortstat` against a snapshot of the work tree taken at launch (`git stash create`, which doesn't touch the tree or index; `HEAD` if clean; the empty tree if there was no commit). Changes that existed before launch are not counted.
   - New untracked files (`git ls-files --others --exclude-standard`) are not counted as lines but do count as a change.
   - With no change and no `--mode`, the run is saved as `plan`. Outside git it stays `edit`.
   - `status` is `aborted` if the agent died from a signal, otherwise `completed`.
   - Print the summary: `[devmem] ■ Saved: 6 turns · AI 2m14s · cache 84% · +42/-11 lines · $0.18`

### 4.2 Per-agent injection

Global config files are never modified. For every launch, devmem removes from the child's environment the per-signal endpoints and protocols (`OTEL_EXPORTER_OTLP_{LOGS,METRICS,TRACES}_{ENDPOINT,PROTOCOL}`) and the variables that send text (`OTEL_LOG_USER_PROMPTS`, `OTEL_LOG_ASSISTANT_RESPONSES`, `OTEL_LOG_RAW_API_BODIES`).

| Agent | Launch | Notes |
| :--- | :--- | :--- |
| `claude` | `claude <args...>` with `CLAUDE_CODE_ENABLE_TELEMETRY=1`, `OTEL_LOGS_EXPORTER=otlp`, `OTEL_METRICS_EXPORTER=otlp`, `OTEL_EXPORTER_OTLP_PROTOCOL=http/json`, `OTEL_EXPORTER_OTLP_ENDPOINT=http://127.0.0.1:<port>`, `OTEL_EXPORTER_OTLP_METRICS_TEMPORALITY_PREFERENCE=delta`, `OTEL_METRIC_EXPORT_INTERVAL=5000`, `OTEL_LOG_TOOL_DETAILS=1` | `/clear` changes `session.id`. |
| `codex` | `codex -c 'otel.exporter={otlp-http={endpoint="http://127.0.0.1:<port>/v1/logs",protocol="json"}}' -c otel.log_user_prompt=false -c otel.log_agent_responses=false <args...>`, no `OTEL_*` variables | `~/.codex/config.toml` is untouched. `OTEL_*` would be inherited by the commands Codex runs and mix their telemetry into the run. |

## 5. Analytics (shared by `stats` and `report`)

Computed on demand from `raw_otel_events`. Log events are the source of truth.

### 5.1 Basic KPIs

- **Turns**: `user_prompt` events.
- **AI working time**: `api_request.duration_ms` + `tool_result.duration_ms`.
- **Waiting / away**: per session, from the last event of a turn to the next `user_prompt`.
- **Human interventions**: `tool_decision` answered by a human (not `config` and the like).
- **Tokens and cost**: `model`, input, output, cache read, cache creation, `cost_usd`.
- **Metrics**: Delta (`aggregationTemporality = 1`) is summed; Cumulative (`2`) takes the maximum per `startTimeUnixNano`.

### 5.2 Core analyses

1. **Struggles.** A session is flagged if a tool fails 3+ times in a row, if there are 2+ rejections or aborts, or if turns or cost are at least 2× the agent's 30-day average.
2. **Context health.** Cache hit rate = `cache_read / (input + cache_read + cache_creation)`. Average cost per turn and tool error rate by turn band (1–5, 6–10, 11–20, 21+).
3. **Before / after.** Around each annotation or `rules_hash` change, compare turns, cost, cache hit rate and struggle rate (±7 days or ±10 sessions). Also compare work that started with `plan` on a branch against work that went straight to `edit`.

### 5.3 Detailed rules

Event names and attributes per agent are in [`otel-events.md`](otel-events.md).

- **Session**: one per `(run_id, agent_session_id)`. Rows without a session ID join the run's only session, if it has exactly one. Sessions with only startup events (no prompt, request or tool call) are skipped.
- **Turn**: each `user_prompt` starts one. Events before the first prompt belong to turn 1.
- **Claude Code**: `api_request` gives `input_tokens`, `output_tokens`, `cache_read_tokens`, `cache_creation_tokens`, `cost_usd`, `duration_ms`.
- **Codex**:
  - The event name comes from the `event.name` attribute (`eventName` holds a tracing callsite). The time comes from `event.timestamp` (`timeUnixNano` is 0).
  - Tokens come from `codex.sse_event` with `event.kind = response.completed`. OpenAI counts cache in the input, so `input = input_token_count − cached_token_count − cache_write_token_count`, `cache_read = cached_token_count`, `cache_creation = cache_write_token_count`. `tool_token_count` is a total and is not used.
  - `codex.api_request` whose `endpoint` does not contain `responses` (e.g. `/models`) is not a model request.
  - Cost exists only in `codex.turn_cost` (`usage.estimated_usd`), which arrives up to ~150 s after a turn and is usually missed. When received it is added to the session's last turn without moving the turn's time. A session with none has **unknown** cost, not $0 (`SessionKpi.cost_reported = false`). Cost averages divide only by sessions that reported cost (`Kpis.cost_sessions`). Shown as `$—`.
- **Interventions**: `tool_decision.source` lowercased starting with `user` (Claude: `user_temporary`, `user_permanent`, `user_reject`, `user_abort`; Codex: `User`). Codex `Config` and `AutomatedReviewer` are automatic. Rejections are `user_reject` and human `denied*`; aborts are `user_abort` and `abort`.
- **MCP and skills**: tool name `mcp__<server>__<tool>`, `tool_parameters` (`mcp_server_name`, `mcp_tool_name`, `skill_name`), Codex `tool_result.mcp_server`. Skill use also counts `claude_code.skill_activated` / `codex.skill_invocation`. "Unused" uses the larger of tool calls and skill events.
- **Consecutive tool errors**: counted per tool. Calls to other tools in between don't break the streak; a success of the same tool does.
- **Rejections / aborts**: `user_reject` + `user_abort` ≥ 2.
- **High turns / cost**: the baseline is the same agent's sessions in the 30 days before this one, across all projects (filtering by project doesn't change the verdict). Skipped with fewer than 5 baseline sessions. The cost baseline uses only cost-reporting sessions and is skipped if there are fewer than 5 or this session's cost is unknown.
- **Error rate** (turn bands): failed tool results / all tool results.
- **`/clear` hint**: the turn just before the first band (with 3+ turns) whose cost per turn is ≥ 2× the 1–5 band, or whose error rate is ≥ 2× and ≥ 10 pt higher.
- **Metrics fallback**: `claude_code.cost.usage` / `claude_code.token.usage` are used only when a session's logs have no tokens and no cost.
- **plan → edit**: runs grouped by `(project, branch)` are one piece of work. Work with a `plan` before the first `edit` is compared with all-`edit` work. `main`, `master`, `develop`, `trunk`, `HEAD` and no branch are excluded.
- **Before / after boundaries**: annotations (NULL project means all projects), and runs whose `rules_hash` differs from the previous run with the same `(project, workdir)`. No rule file (NULL) is a state of its own, so removing and restoring rules are boundaries too.

## 6. `devmem stats`

- Binds `127.0.0.1:<port>` (default 8787). Requests whose `Host` is not `127.0.0.1:<port>`, `localhost:<port>` or `[::1]:<port>` get `403` (DNS rebinding).
- Every API call reopens the database and aggregates raw data. No cache or summary tables.
- `from` / `to` are `YYYY-MM-DD` (local dates, `to` inclusive) or RFC 3339. Default: the last 30 days.

### 6.1 Frontend

- `web/` is Vite + React + TypeScript; `vite-plugin-singlefile` inlines JS and CSS into one `index.html`.
- `build.rs` runs `npm ci` (when `node_modules` is missing or older than the lockfile) and `npm run build` when `web/` changes, writing `$OUT_DIR/web/index.html`, which `src/stats.rs` embeds with `include_str!`.
- `DEVMEM_SKIP_WEB_BUILD=1` skips the frontend and embeds a placeholder page.
- Charts are hand-written SVG components. Every chart has hover read-outs (keyboard too) and a table view. Colors are fixed per series (agent, mode), never by rank. Two scales are two charts, never a dual axis.
- `cd web && npm run dev` proxies `/api` to a running `devmem stats`. Tests: `npm test` (vitest).
- UI text is in English and Japanese in `web/src/i18n.tsx` (English is the source; the type forces Japanese to have the same keys). Default English, Japanese if the browser prefers it, switchable in the header and remembered in localStorage.
- `devmem report` and CLI output are English.

### 6.2 API

- `GET /`: the dashboard
- `GET /api/projects`
- `GET /api/summary`: `from`, `to`, `project?`, `group_by=agent|mode|project|rules_hash`
- `GET /api/timeseries`: `granularity=day|week`, `from`, `to`, `group_by=agent|mode|none` (with annotation markers)
- `GET /api/struggles`: flagged sessions with reasons
- `GET /api/runs`: runs with per-session KPIs
- `GET /api/runs/:id/timeline`: per-turn time, tokens, tools, errors, rejections
- `PATCH /api/runs/:id`: edit `mode` or `title`
- `GET /api/context-health`: cache-hit trend and turn-band data
- `GET /api/models`: tokens and cost by model
- `GET /api/tools`: calls, error rate and time by tool, MCP server and skill
- `GET` / `POST /api/annotations`, `DELETE /api/annotations/:id`
- `GET /api/before-after`: `from`, `to`, `project?`, `window=days:N|sessions:N` (default `days:7`)

### 6.3 Tabs

1. **Overview**: KPI tiles, trend chart with markers, before/after table, notes, group comparison.
2. **Struggles**: flagged sessions; click one for its turn-by-turn timeline.
3. **Context Health**: cache-hit trend, cost and error rate by turn band, plan → edit comparison.
4. **Tools & Models**: cost by model, tool error rates, unused MCP servers and skills.

## 7. `devmem report`

A compact Markdown summary on stdout, for piping into `claude -p` and the like:

```markdown
# devmem Weekly Report (2026-12-15 ~ 2026-12-22)

## 1. Summary
- Runs: 24 (claude: 18, codex: 6) | Sessions: 31
- Total Cost: $14.20 | Avg Cost/Session: $0.46
- Cache Hit Rate: 81.2% (prev week: 74.5%, +6.7pt)
- Struggle Rate: 16.1% (5/31 sessions)
- Human Interventions: 12 (reject 3, abort 1) | AI Time: 1h12m | Wait/Away: 5h40m

## 2. Top Struggled Sessions (to review)
1. [2026-12-20] claude | my-app (feat/oauth) | 28 turns · $2.15 · Reasons: tool_error_loop(Bash x4), user_reject(3)

## 3. Context Health (Turn Band vs Avg Cost / Error Rate)
- Turn 1-5:   $0.03/turn | Error 4.1%
- Turn 6-10:  $0.06/turn | Error 9.5%
- Turn 11+:   $0.14/turn | Error 24.0%  <-- consider /clear around turn 10

## 4. High-Error Tools
- Bash: 142 calls (error 18.3%)

## 5. Recent Annotations & Rule Changes
- [2026-12-17] (rules) Added a test-first rule to CLAUDE.md (hash: 9f3a1c, 4.2KB) — ±7d (12 -> 9 sessions): cost/session $0.52 -> $0.41, turns/session 9.1 -> 7.4, cache 74.5% -> 81.2%, struggle 25.0% -> 11.1%
```

- Each line in section 5 carries the ±7-day comparison, so an agent can judge whether the change helped.
- Dates are local. With `--days` other than 7, the title is `devmem Report (N days)` and the comparison is `prev Nd`.
