# OpenTelemetry events from Claude Code and Codex

What the agents send over OTLP (event names, attributes, metrics) and how devmem reads it. Aggregation rules are in [`spec.md`](spec.md) section 5. The code is `src/otel.rs` (event names, session IDs) and `src/analytics.rs` (normalization).

## Sources (checked 2026-12-22)

| Agent | Sources | Verified on a real run |
| :--- | :--- | :--- |
| Claude Code 2.1.311 | [Monitoring usage](https://code.claude.com/docs/en/monitoring-usage) | `devmem run claude -- -p "..." --allowedTools "Bash(ls)"`: 28 log records, 6 metrics |
| Codex CLI 0.179.0 | Source at tag `rust-v0.179.0` (`codex-rs/otel` and others), [config-advanced](https://developers.openai.com/codex/config-advanced), [config-reference](https://developers.openai.com/codex/config-reference) | `devmem run codex -- exec -s read-only ...`: 24 log records |

Both agents add events and attributes with each version. Unknown events are ignored (`Other`), so additions don't break devmem. When a name changes, update this document and the tests in `analytics.rs`.

## 1. Common: how devmem reads a log record

Each row of `raw_otel_events.payload_json` is one record in its envelope: `{"resourceLogs": [{"resource": ..., "scopeLogs": [{"scope": ..., "logRecords": [ONE]}]}]}`.

Attribute values arrive as `stringValue`, `intValue` (a string in JSON), `doubleValue` or `boolValue`. Numbers often arrive as strings, so devmem converts any type to a string first and then parses (`otel::attr_f64`).

| Field | Read from (in order) | Why |
| :--- | :--- | :--- |
| Event name | 1. `event.name` attribute if it is a dotted identifier (Codex) 2. `eventName` if identifier-shaped 3. the body if identifier-shaped (Claude Code) 4. `event.name` with the agent prefix | Codex puts a tracing callsite in `eventName` (`event otel/src/events/session_telemetry.rs:763`). Claude Code has no `eventName` and puts `claude_code.user_prompt` in the body. |
| Time | `timeUnixNano` (0 means unset), `observedTimeUnixNano`, the `event.timestamp` attribute (RFC 3339), receive time | Codex sends `timeUnixNano` as `"0"`. |
| Session ID | record attributes, then resource: `session.id` (Claude Code), `conversation.id` (Codex) | |

## 2. Claude Code

### 2.1 Environment set by `devmem run`

| Variable | Value | Notes |
| :--- | :--- | :--- |
| `CLAUDE_CODE_ENABLE_TELEMETRY` | `1` | Required. |
| `OTEL_LOGS_EXPORTER` / `OTEL_METRICS_EXPORTER` | `otlp` | Nothing is sent without these. |
| `OTEL_EXPORTER_OTLP_PROTOCOL` | `http/json` | Default is `http/protobuf`; devmem accepts JSON only. |
| `OTEL_EXPORTER_OTLP_ENDPOINT` | `http://127.0.0.1:<port>` | `/v1/logs` etc. are appended per signal. |
| `OTEL_EXPORTER_OTLP_METRICS_TEMPORALITY_PREFERENCE` | `delta` | Also the default. |
| `OTEL_METRIC_EXPORT_INTERVAL` | `5000` | Default 60000 ms. Logs use `OTEL_LOGS_EXPORT_INTERVAL` (default 5000 ms). |
| `OTEL_LOG_TOOL_DETAILS` | `1` | Adds `tool_parameters` (MCP server and tool names, skill name, Bash command), `tool_input`, `error`. Skill names are no longer masked as `custom_skill`. |

Claude Code does not pass `OTEL_*` to its own children (Bash tool, hooks, MCP servers). Confirmed on a real run: Bash saw only `CLAUDE_CODE_ENABLE_TELEMETRY`. So telemetry from commands Claude runs, or a nested `claude -p`, never reaches devmem.

devmem removes from the environment the per-signal endpoints and protocols and `OTEL_LOG_USER_PROMPTS`, `OTEL_LOG_ASSISTANT_RESPONSES`, `OTEL_LOG_RAW_API_BODIES` (which would put full request and response bodies in `api_request_body` / `api_response_body`).

Caveats:

- Per the docs, exporter variables in a repository's `.claude/settings.json` / `.claude/settings.local.json` are ignored, but settings that turn a signal off (`OTEL_LOGS_EXPORTER=none`) work. Setting the variable in the launch environment overrides them, which devmem does.
- Managed (organization) settings that pin `OTEL_EXPORTER_OTLP_ENDPOINT` may override devmem.
- Whether `env` in `~/.claude/settings.json` or the launch environment wins is not documented and not tested.

### 2.2 Attributes on every event

`event.name` (no prefix, e.g. `user_prompt`), `event.timestamp`, `event.sequence` (per process, from 0), `session.id` (changes on `/clear`), `organization.id`, `user.account_uuid`, `user.account_id`, `user.id`, `user.email`, `terminal.type`. Events also carry `prompt.id` (groups the events of one prompt), `request_id`, `tool_use_id`. Optional: `app.version`, `app.entrypoint`, `vcs.*`.

The body holds the prefixed name (`claude_code.user_prompt`); this is not documented but seen on real runs.

Resource: `service.name` (`claude-code`), `service.version`, `os.type`, `os.version`, `host.arch`.

### 2.3 Log events

| Event | Main attributes | devmem uses it for |
| :--- | :--- | :--- |
| `user_prompt` | `prompt_length`, `prompt` (only with `OTEL_LOG_USER_PROMPTS=1`), `command_name`, `command_source` | Turn start |
| `api_request` | `model`, `cost_usd`, `duration_ms`, `ttft_ms`, `input_tokens` (**excludes cache**), `output_tokens`, `cache_read_tokens`, `cache_creation_tokens`, `request_id`, `request_status`, `query_source`, `effort`, ... | Tokens, cost, AI time, models |
| `api_error` | `model`, `error`, `status_code`, `duration_ms`, `attempt` | API errors |
| `tool_decision` | `tool_name` (user MCP tools appear as `"mcp_tool"`), `decision` (`accept`/`reject`), `source` (below), `tool_source`, `permission_mode`, `tool_parameters` | Interventions, rejections, aborts |
| `tool_result` | `tool_name`, `success` (`"true"`/`"false"`), `duration_ms`, `error_type`, `error`, `decision_source`, sizes, `tool_parameters`, `tool_input` | Tool calls, errors, streaks, time |
| `skill_activated` | `skill.name`, `invocation_trigger`, `skill.source` | Skill use |
| Stored, not aggregated | `api_retries_exhausted`, `api_refusal`, `assistant_response`, `compaction`, `subagent_completed`, `permission_mode_changed`, `mcp_server_connection`, `hook_*`, `at_mention`, `plugin_*`, `auth`, `internal_error`, `managed_settings_resolved`, ... | |

All names above have the `claude_code.` prefix.

`tool_decision.source`:

| Value | Meaning | devmem |
| :--- | :--- | :--- |
| `config` | config rules, permission mode, classifier | automatic |
| `hook` | `PreToolUse` / `PermissionRequest` hook | automatic |
| `user_temporary` | allowed once or for the session | intervention |
| `user_permanent` | "don't ask again" | intervention |
| `user_reject` | "No" | intervention, rejection |
| `user_abort` | prompt dismissed | intervention, abort |

`tool_parameters` keys with `OTEL_LOG_TOOL_DETAILS=1`: Bash `bash_command`, `full_command`, `timeout`, `description`; MCP `mcp_server_name`, `mcp_tool_name`; Skill `skill_name`; Agent `subagent_type`.

### 2.4 Metrics

`claude_code.session.count`, `cost.usage` (USD), `token.usage` (`type` = `input`/`output`/`cacheRead`/`cacheCreation`), `lines_of_code.count`, `commit.count`, `pull_request.count`, `code_edit_tool.decision`, `active_time.total`. They carry `session.id` but not `prompt.id`. devmem uses `cost.usage` and `token.usage` only for sessions whose logs have no tokens and no cost.

### 2.5 Observed on a real run (2.1.311, `-p`)

- No `eventName`; the body is `{"stringValue": "claude_code.<name>"}`. Scope `com.anthropic.claude_code.events`. `timeUnixNano` is set.
- Types vary by event: `api_request` tokens and `duration_ms` are `intValue`, `cost_usd` is `doubleValue`; `tool_result`'s `duration_ms` and `success` and `prompt_length` are strings.
- `prompt` and `response` are `"<REDACTED>"`.
- One launch also emits unrelated events: `managed_settings_resolved`, `plugin_loaded`, `hook_*`, `mcp_server_connection`.
- Metrics are `sum`, Delta, monotonic, `asDouble`, with `session.id` and `user.email` on the data points.

A `tool_result` (personal values redacted, IDs replaced, attributes flattened):

```json
{
  "body": {"stringValue": "claude_code.tool_result"},
  "timeUnixNano": "1797899752574000000",
  "attributes": {
    "event.name": "tool_result",
    "event.timestamp": "2026-12-22T00:35:52.574Z",
    "event.sequence": 18,
    "session.id": "00000000-0000-4000-8000-000000000001",
    "prompt.id": "00000000-0000-4000-8000-000000000002",
    "user.email": "<redacted>", "user.account_id": "<redacted>", "terminal.type": "tmux",
    "tool_name": "Bash", "tool_use_id": "toolu_01EXAMPLE000000000000000",
    "success": "true", "duration_ms": "1723",
    "tool_parameters": "<command etc.>",
    "request_id": "req_011EXAMPLE00000000000000"
  }
}
```

devmem's numbers for that run (cache hit 67.6%, $0.142821, AI time 5.6 s) matched a hand calculation from the raw events.

Traces are beta (`CLAUDE_CODE_ENHANCED_TELEMETRY_BETA=1` and `OTEL_TRACES_EXPORTER`); devmem doesn't enable or store them.

## 3. Codex CLI (0.179.0)

### 3.1 Flags passed by `devmem run`

```text
codex -c 'otel.exporter={otlp-http={endpoint="http://127.0.0.1:<port>/v1/logs",protocol="json"}}' \
      -c otel.log_user_prompt=false -c otel.log_agent_responses=false <args...>
```

- `otel.exporter` (logs) defaults to `none`. The `otlp-http` endpoint is the full per-signal URL. `protocol` (`binary` or `json`) is required.
- `otel.trace_exporter` defaults to `none`.
- `otel.metrics_exporter` defaults to `statsig` (sent to OpenAI); devmem leaves it alone, so Codex metrics don't reach devmem (3.5).
- An organization's `requirements.toml` can force `otel.*` over devmem's `-c`.

### 3.2 Record shape

Codex converts Rust `tracing` events to OTLP logs, so the shape differs from Claude Code:

- `eventName` is a tracing callsite. The real name is the `event.name` attribute, with the `codex.` prefix.
- `timeUnixNano` is `"0"`; the time is `event.timestamp` (RFC 3339, milliseconds).
- The body is empty. Scope `codex_otel.log_only`.
- `None` attributes are omitted. Values formatted with `%` (`duration_ms`, `success`, token counts) are strings.

A `codex.tool_decision` (personal values redacted, IDs replaced, attributes flattened):

```json
{
  "eventName": "event otel/src/events/session_telemetry.rs:1285",
  "timeUnixNano": "0",
  "severityText": "INFO",
  "attributes": {
    "event.name": "codex.tool_decision",
    "event.timestamp": "2026-12-22T00:23:23.187Z",
    "conversation.id": "00000000-0000-7000-8000-000000000003",
    "app.version": "0.179.0", "auth_mode": "Chatgpt", "originator": "codex_exec",
    "user.account_id": "<redacted>", "user.email": "<redacted>",
    "model": "gpt-6-luna", "tool_name": "exec_command",
    "call_id": "exec-00000000-0000-4000-8000-000000000004", "decision": "approved", "source": "Config"
  }
}
```

Every event carries `event.name`, `event.timestamp`, `conversation.id` (no `session.id`), `app.version`, `auth_mode`, `originator`, `user.account_id`, `user.email` (ChatGPT login), `terminal.type`, `model`, `slug`. Resource: `service.name` (`codex_exec`, or `codex_cli_rs` for the TUI), `service.version`, `env`, `host.name`.

### 3.3 Log events

| Event | Main attributes | devmem uses it for |
| :--- | :--- | :--- |
| `conversation_starts` | `provider_name`, `reasoning_effort`, `approval_policy`, `sandbox_policy`, `mcp_servers` | Part of turn 1 |
| `user_prompt` | `prompt_length`, `prompt` (`"[REDACTED]"` unless enabled) | Turn start |
| `api_request` | `duration_ms`, `http.response.status_code`, `attempt`, **`endpoint`** | Not a model request unless `endpoint` contains `responses` |
| `sse_event` with `event.kind=response.completed` | `input_token_count` (**includes cache**), `cached_token_count`, `cache_write_token_count`, `output_token_count`, `reasoning_token_count`, `tool_token_count` (actually the total) | Tokens, one per model response |
| `tool_decision` | `tool_name`, `call_id`, `decision` (below), `source` (`Config`/`User`/`AutomatedReviewer`) | Interventions, rejections, aborts |
| `tool_result` | `tool_name`, `call_id`, `duration_ms`, `success`, **`arguments` (full)**, **`output` (first 2048 bytes)**, `mcp_server` | Tool calls, errors, time, MCP |
| `turn_cost` | `turn.id`, **`usage.estimated_usd`** | Cost (3.5) |
| `skill_invocation` | `skill.name`, `skill.scope`, `skill.invocation_type` | Skill use |
| Stored, not aggregated | `websocket_*`, `turn_ttft`, `startup_phase`, `guardian_*`, `sandbox_outcome`, `agent_response`, ... | |

All names above have the `codex.` prefix. `decision` values: `approved`, `approved_with_amendment`, `approved_for_session`, `approved_mcp_policy_amendment`, `approved_with_network_policy_allow`, `denied`, `denied_with_network_policy_deny`, `timed_out`, `abort`. devmem lowercases `source` and counts `user` as human; human `denied*` is a rejection and `abort` an abort.

**Double counting**: one `ls` produced two `tool_result`s, the model's `exec` (`call_...`) and the `exec_command` inside it (`exec-...`). devmem counts both for now, so Codex tool counts run high.

### 3.4 Metrics

`codex.turn.token_usage` and others exist, but go to statsig by default and never reach devmem. Receiving them would need `-c 'otel.metrics_exporter=...'`, which would also stop sending them to OpenAI for that launch.

### 3.5 Cost

Only `codex.turn_cost` carries USD. The app server's cost worker queries prices every **150 s**, and only when an OTLP exporter is configured (not on Bedrock). It usually arrives after devmem's receiver has stopped (300 ms after exit). When received, devmem adds it to the session's last turn; otherwise the session's cost is unknown (`$—`) and left out of averages.

## 4. Normalization summary

| devmem | Claude Code | Codex |
| :--- | :--- | :--- |
| Session | `session.id` | `conversation.id` |
| Turn | `user_prompt` | `user_prompt` |
| Input tokens | `input_tokens` | `input_token_count − cached_token_count − cache_write_token_count` (*) |
| Cache read | `cache_read_tokens` | `cached_token_count` |
| Cache creation | `cache_creation_tokens` | `cache_write_token_count` |
| Output tokens | `output_tokens` | `output_token_count` |
| Cost | `api_request.cost_usd` | `turn_cost.usage.estimated_usd` (rarely received) |
| AI time | `api_request.duration_ms` + `tool_result.duration_ms` | `tool_result.duration_ms` (no model latency in logs) |
| Interventions | `tool_decision.source` | `tool_decision.source` / `decision` |
| Tool errors | `tool_result.success` | `tool_result.success` |
| MCP | `tool_parameters.mcp_server_name`, `mcp__<server>__<tool>` | `tool_result.mcp_server` |
| Skills | `skill_activated.skill.name`, `tool_parameters.skill_name` | `skill_invocation.skill.name` |

(*) OpenAI input includes cached tokens. That it also includes cache writes is an assumption; only 0 has been observed.

## 5. Decisions

- **Personal values and commands are stored as received** (2026-12-22). Both agents put `user.email` and account IDs on every record. Codex always sends `tool_result.arguments` (full shell commands and patches) and `output`; Claude Code sends `tool_parameters` and `tool_input` because devmem sets `OTEL_LOG_TOOL_DETAILS=1`. The database is local, so it keeps them raw (ELT). Prompt and response text arrive redacted by default, and devmem removes the variables that would enable them. Be careful when sharing the database.

## 6. Open questions

- Whether `env` in `~/.claude/settings.json` overrides devmem's variables.
- Codex AI time: model latency isn't in the logs, so it isn't comparable with Claude Code. Approximating from WebSocket events or `ttft_ms` is undecided.
- Codex tool double counting (3.3).
- Whether to keep the receiver open longer for `codex.turn_cost`, and whether to route Codex metrics to devmem.
