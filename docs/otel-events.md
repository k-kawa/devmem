# Claude Code と Codex の OpenTelemetry イベント

devmem が受け取る OTLP の中身（ログのイベント名、属性、metrics）と、devmem がそれをどう読むかをまとめる。集計の決まりは `docs/spec.md` の 5 章、読み取りのコードは `src/otel.rs`（イベント名とセッション ID）と `src/analytics.rs`（正規化）にある。

## 調べた範囲と日付（2026-12-22）

| 対象 | 出典 | 実機での確認 |
| :--- | :--- | :--- |
| Claude Code 2.1.311 | 公式ドキュメント [Monitoring usage](https://code.claude.com/docs/en/monitoring-usage) の全文 | `devmem run claude -- -p "..." --allowedTools "Bash(ls)"` で `ls` を 1 回実行させ、受け取ったログ 28 件と metrics 6 件を確認した（2.6） |
| Codex CLI 0.179.0 | ソース（タグ `rust-v0.179.0`、コミット `def35dcf`）の `codex-rs/otel` ほか。公式ドキュメント [config-advanced](https://developers.openai.com/codex/config-advanced)（Observability and telemetry）、[config-reference](https://developers.openai.com/codex/config-reference) | `devmem run codex -- exec -s read-only ...` で `ls` を 1 回実行させ、受け取った 24 件のログを確認した |

両方とも版を重ねるごとにイベントや属性が増えている。devmem は知らないイベントを `Other` として捨てるので、増えても壊れない。名前が変わったときはこの文書とテストを直す。

---

## 1. 共通：OTLP JSON のログレコード

devmem は 1 レコード 1 行で `raw_otel_events` に保存する（spec 4.1）。1 行の `payload_json` はこの形。

```json
{"resourceLogs": [{
  "resource": {"attributes": [...]},
  "scopeLogs": [{
    "scope": {"name": "..."},
    "logRecords": [{
      "timeUnixNano": "...", "eventName": "...", "body": {...},
      "attributes": [{"key": "event.name", "value": {"stringValue": "..."}}, ...]
    }]
  }]
}]}
```

属性の値は `stringValue` / `intValue`（JSON では文字列）/ `doubleValue` / `boolValue` のどれかで来る。**数値が文字列で来ることが多い**（Claude Code の `cost_usd`、Codex の `duration_ms` など）ため、devmem は型を問わず文字列にしてから数値に直す（`otel::attr_f64`）。

### devmem の読み方

| 項目 | 読む場所（上から順に試す） | 理由 |
| :--- | :--- | :--- |
| イベント名 | ① `.` を含む識別子の `event.name` 属性（Codex）② 識別子の形をした `eventName` ③ 識別子の形をした本文（Claude Code）④ `event.name` 属性にエージェントの接頭辞を付けたもの | Codex は `eventName` に tracing のコールサイト名（`event otel/src/events/session_telemetry.rs:763`）を入れるため、そのままでは使えない。Claude Code は `eventName` を付けず、本文に `claude_code.user_prompt` を入れる |
| 時刻 | `timeUnixNano`（0 は未設定扱い）→ `observedTimeUnixNano` → `event.timestamp` 属性（RFC 3339）→ 受信時刻 | Codex は `timeUnixNano` を `"0"` で送る |
| セッション ID | レコードの属性、次に resource 属性の `session.id`（Claude Code）→ `conversation.id`（Codex） | |

---

## 2. Claude Code

### 2.1 有効にする環境変数（devmem run が渡すもの）

| 変数 | devmem の値 | 説明 |
| :--- | :--- | :--- |
| `CLAUDE_CODE_ENABLE_TELEMETRY` | `1` | 必須 |
| `OTEL_LOGS_EXPORTER` / `OTEL_METRICS_EXPORTER` | `otlp` | これがないと何も送られない |
| `OTEL_EXPORTER_OTLP_PROTOCOL` | `http/json` | 既定は `http/protobuf`（devmem の受け口は JSON だけ） |
| `OTEL_EXPORTER_OTLP_ENDPOINT` | `http://127.0.0.1:<port>` | 信号ごとに `/v1/logs` などが付く |
| `OTEL_EXPORTER_OTLP_METRICS_TEMPORALITY_PREFERENCE` | `delta` | 既定も `delta` |
| `OTEL_METRIC_EXPORT_INTERVAL` | `5000` | 既定 60000 ms。ログは `OTEL_LOGS_EXPORT_INTERVAL`（既定 5000 ms） |
| `OTEL_LOG_TOOL_DETAILS` | `1` | `tool_parameters`（MCP サーバー名・ツール名、スキル名、Bash コマンド）、`tool_input`、`error` などが付く。スキル名が `custom_skill` に伏せられなくなる |

Claude Code は `OTEL_*` を自分の子プロセス（Bash ツール、フック、MCP サーバー）に渡さない（文書のとおりで、実機でも確かめた：Bash から見えたのは `CLAUDE_CODE_ENABLE_TELEMETRY` だけだった）。そのため、Claude が実行したコマンドや入れ子の `claude -p` のテレメトリーが devmem に届くことはない。

devmem は次を子プロセスの環境から**取り除く**：信号ごとの宛先・プロトコル（`OTEL_EXPORTER_OTLP_{LOGS,METRICS,TRACES}_{ENDPOINT,PROTOCOL}`）と、本文を送らせる `OTEL_LOG_USER_PROMPTS`、`OTEL_LOG_ASSISTANT_RESPONSES`、`OTEL_LOG_RAW_API_BODIES`（`api_request_body` / `api_response_body` にリクエストとレスポンスの全文が入る）。

注意：

- 文書によると、リポジトリの `.claude/settings.json` / `.claude/settings.local.json` に書かれたエクスポーターの変数は無視される。ただし `OTEL_LOGS_EXPORTER=none` のような「信号を止める」設定は効く。起動時の環境で同じ変数が設定されていれば効かないので、devmem が両方を渡すことでこれを防いでいる。
- managed settings（組織の管理設定）が `OTEL_EXPORTER_OTLP_ENDPOINT` などを固定している環境では、devmem の宛先が使われない可能性がある。
- `~/.claude/settings.json` の `env` と起動時の環境のどちらが優先されるかは、文書に書かれていない。手元の設定には OTEL の変数が無かったので、実機でも確かめられていない。

### 2.2 全イベントに付く属性

`event.name`（`user_prompt` のように**接頭辞なし**）、`event.timestamp`（ISO 8601）、`event.sequence`（プロセスごとの 0 始まりの連番）、`session.id`（`/clear` で変わる）、`organization.id`、`user.account_uuid`、`user.account_id`、`user.id`、`user.email`、`terminal.type`。

イベント名は、属性 `event.name` には接頭辞なし（`user_prompt`）で、本文（body）には接頭辞付き（`claude_code.user_prompt`）で入る（実機で確認。文書には本文のことは書かれていない）。devmem は ③ の規則で本文から読む。

`app.version`（`OTEL_METRICS_INCLUDE_VERSION=true`）、`app.entrypoint`、`vcs.*`（`OTEL_METRICS_INCLUDE_REPOSITORY=true`）などは設定したときだけ付く。イベントには ID 系の `prompt.id`（1 つのプロンプトから出たイベントをまとめる UUID）、`request_id`、`tool_use_id` も付く。

resource には `service.name`（`claude-code`）、`service.version`、`os.type`、`os.version`、`host.arch` が入る。

### 2.3 ログイベント

devmem の「使い方」列が空のものは、保存はするが集計には使っていない。

| イベント | 主な属性 | devmem の使い方 |
| :--- | :--- | :--- |
| `claude_code.user_prompt` | `prompt_length`、`prompt`（`OTEL_LOG_USER_PROMPTS=1` のときだけ。ほかは伏せる）、`command_name`、`command_source`（`builtin`/`custom`/`mcp`） | ターンの始まり |
| `claude_code.api_request` | `model`、`cost_usd`、`cost_usd_micros`、`duration_ms`、`ttft_ms`、`input_tokens`（**キャッシュ分を含まない**）、`output_tokens`、`cache_read_tokens`、`cache_creation_tokens`（`_5m`/`_1h` の内訳もある）、`request_id`、`request_status`（`cancelled`/`failed`、成功時は無い）、`speed`、`query_source`（`repl_main_thread`、`compact`、サブエージェント名など）、`effort`、`agent.name`/`skill.name`/`plugin.name`/`mcp_server.name` など | トークン、コスト、AI 実稼働時間、モデル別 |
| `claude_code.api_error` | `model`、`error`、`status_code`、`duration_ms`、`attempt`（初回を含む）、`request_id` | API エラー数 |
| `claude_code.api_retries_exhausted` | `model`、`error`、`status_code`、`total_attempts`、`total_retry_duration_ms` | |
| `claude_code.api_refusal` | `model`、`category`、`attempt` など | |
| `claude_code.tool_decision` | `tool_name`（ユーザー設定の MCP ツールは文字どおり `"mcp_tool"`）、`tool_use_id`、`decision`（`accept`/`reject`）、`source`（下の表）、`tool_source`（`builtin`/`mcp`/`sdk_host_builtin_mcp`）、`permission_mode`、`classifier_verdict`、`tool_parameters`（要 `OTEL_LOG_TOOL_DETAILS`） | 人間の介入、拒否、中断 |
| `claude_code.tool_result` | `tool_name`、`tool_use_id`、`success`（`"true"`/`"false"`）、`duration_ms`、`error_type`（例 `ShellError`）、`error`（要 `OTEL_LOG_TOOL_DETAILS`）、`decision_type`（常に `accept`）、`decision_source`、`tool_input_size_bytes`、`tool_result_size_bytes`、`tool_parameters`、`tool_input`（要 `OTEL_LOG_TOOL_DETAILS`） | ツール呼び出し、エラー、連続エラー、所要時間 |
| `claude_code.skill_activated` | `skill.name`、`invocation_trigger`（`user-slash`/`claude-proactive`/`nested-skill`）、`skill.source` | スキルの利用（未使用のスキルの判定） |
| `claude_code.assistant_response` | `response_length`、`response`（既定で伏せる）、`model` | |
| `claude_code.compaction` | `trigger`（`auto`/`manual`）、`success`、`duration_ms`、`pre_tokens`、`post_tokens` | |
| `claude_code.subagent_completed` | `agent_type`、`total_tokens`、`total_tool_uses`、`duration_ms`、`model` | |
| `claude_code.permission_mode_changed` | `from_mode`、`to_mode`、`trigger` | |
| `claude_code.mcp_server_connection` | `status`、`transport_type`、`server_scope`、`duration_ms`、`server_name`（要 `OTEL_LOG_TOOL_DETAILS`） | |
| `claude_code.hook_registered` / `hook_execution_start` / `hook_execution_complete` | `hook_event`、`hook_name`、`num_success`、`num_blocking`、`total_duration_ms` など | |
| `claude_code.at_mention` | `mention_type`、`success` | |
| `claude_code.plugin_loaded` / `plugin_installed` | `plugin.name`、`marketplace.name`、`plugin.version` など | |
| ほか | `auth`、`internal_error`、`feedback_survey`、`retention_sweep`、`managed_settings_resolved`、`api_request_body` / `api_response_body`（`OTEL_LOG_RAW_API_BODIES` のときだけ）、`system_prompt`（詳細トレースのときだけ）。`safety_event` は 2.1.307〜2.1.311 だけ | |

`tool_decision` の `source`：

| 値 | 意味 | devmem |
| :--- | :--- | :--- |
| `config` | 設定のルール、許可モード、自動分類器など | 自動（介入に数えない） |
| `hook` | `PreToolUse` / `PermissionRequest` のフック | 自動 |
| `user_temporary` | 1 回限り、またはセッション中の許可 | 介入 |
| `user_permanent` | 「今後は聞かない」で許可 | 介入 |
| `user_reject` | 「No」 | 介入・拒否 |
| `user_abort` | プロンプトを閉じた | 介入・中断 |

`tool_result` には `user_reject` / `user_abort` は出てこない（拒否されたツールは実行されないため）。

`OTEL_LOG_TOOL_DETAILS=1` のときの `tool_parameters` のキー：Bash は `bash_command`、`full_command`、`timeout`、`description`、`dangerouslyDisableSandbox`（`git commit` 成功時は `git_commit_id`、`git_branch` も）。MCP ツールは `mcp_server_name`、`mcp_tool_name`。Skill ツールは `skill_name`。Agent（Task）ツールは `subagent_type`。devmem は MCP とスキルの判別にこれを使う。

### 2.4 metrics

| 名前 | 単位 | 属性 |
| :--- | :--- | :--- |
| `claude_code.session.count` | | `start_type`（`fresh`/`resume`/`continue`/`agents_view`） |
| `claude_code.cost.usage` | USD | `model`、`query_source`、`speed`、`effort`、`agent.name` など |
| `claude_code.token.usage` | tokens | `type`（`input`/`output`/`cacheRead`/`cacheCreation`）、`model` ほか |
| `claude_code.lines_of_code.count` | | `type`（`added`/`removed`）、`model` |
| `claude_code.commit.count` / `pull_request.count` | | |
| `claude_code.code_edit_tool.decision` | | `tool_name`、`decision`、`source`、`language` |
| `claude_code.active_time.total` | s | `type`（`user`/`cli`） |

metrics には `session.id` が付く（`OTEL_METRICS_INCLUDE_SESSION_ID` の既定は true）。`prompt.id` は付かない。devmem は、ログにトークンもコストもないセッションに限って `cost.usage` と `token.usage` で補う。

### 2.5 実機で確認したレコードの形（2.1.311、`-p` モード）

- `eventName` は無い。本文は `{"stringValue": "claude_code.<名前>"}`。重大度は無い。scope は `com.anthropic.claude_code.events`（version は Claude Code の版）。
- `timeUnixNano` と `observedTimeUnixNano` に正しい時刻が入る。
- **値の型がイベントによって違う**。`api_request` のトークン数と `duration_ms` は `intValue`（JSON の数値）、`cost_usd` は `doubleValue`。いっぽう `tool_result` の `duration_ms`、`success`、`user_prompt` の `prompt_length` は文字列。`event.sequence` は数値。
- `prompt` と `prompt_text` は `"<REDACTED>"`、`assistant_response` の `response` も `"<REDACTED>"`。
- `-p` では `api_request` の `query_source` は `sdk`。
- `OTEL_LOG_TOOL_DETAILS=1`（devmem が渡す）なので、`tool_decision` と `tool_result` に `tool_parameters`（Bash のコマンドなど）、`tool_result` に `tool_input` が付く。
- 1 回の起動で、作業と関係ないイベントも出る：`managed_settings_resolved`、`plugin_loaded`（有効なプラグインごと）、`hook_registered`、`hook_execution_start` / `complete`、`mcp_server_connection`（MCP サーバーごと。claude.ai のコネクターも含む）。
- metrics はすべて `sum`、`aggregationTemporality=1`（Delta）、`isMonotonic=true`、値は `asDouble`。データポイントの属性に `session.id`、`user.email`、`user.account_id` などが付く。
- resource は `service.name=claude-code`、`service.version`、`os.type`、`os.version`、`host.arch` だけ（`host.name` は無い）。

受け取った `claude_code.tool_result` の例（個人情報は伏せ、ID は作り物に置き換え、`attributes` は平らにした）：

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
    "user.id": "<伏せた>", "user.email": "<伏せた>", "user.account_uuid": "<伏せた>",
    "user.account_id": "<伏せた>", "organization.id": "<伏せた>", "terminal.type": "tmux",
    "tool_name": "Bash", "tool_use_id": "toolu_01EXAMPLE000000000000000",
    "success": "true", "duration_ms": "1723",
    "tool_parameters": "<Bash のコマンドなど>", "tool_input": "<コマンド>",
    "tool_input_size_bytes": "64", "tool_result_size_bytes": "11",
    "request_id": "req_011EXAMPLE00000000000000"
  }
}
```

devmem での集計結果（キャッシュヒット率 67.6%、コスト $0.142821、AI 実稼働 5.6 秒）は、生の 2 件の `api_request` と 1 件の `tool_result` から手で計算した値と一致した。

### 2.6 トレース

ベータ機能。`CLAUDE_CODE_ENHANCED_TELEMETRY_BETA=1` と `OTEL_TRACES_EXPORTER` が要る。devmem は有効にしておらず、受け取っても保存しない。

---

## 3. Codex CLI（0.179.0）

### 3.1 設定（devmem run が渡すもの）

```text
codex -c 'otel.exporter={otlp-http={endpoint="http://127.0.0.1:<port>/v1/logs",protocol="json"}}' \
      -c otel.log_user_prompt=false -c otel.log_agent_responses=false <args...>
```

- `otel.exporter`（ログ）。既定は `none`。`otlp-http` の `endpoint` は**信号ごとの完全な URL** で、そのまま使われる。`protocol` は `"binary"` か `"json"` で、**必須**。`headers`、`tls` も書ける。
- `otel.trace_exporter`（トレース）。既定は `none`。ログを有効にしてもトレースは有効にならない。
- `otel.metrics_exporter`（metrics）。**既定は `statsig`（OpenAI の `https://ab.chatgpt.com/otlp/v1/metrics` に送る）**で、`analytics.enabled=false` で止まる。devmem はこれを変えないので、Codex の metrics は devmem には届かない（3.5）。
- ほかのキー：`otel.environment`（既定 `dev`。resource の `env` になる）、`otel.log_user_prompt`（既定 false）、`otel.log_sse_deltas`（既定 true）、`otel.log_agent_responses`、`otel.log_guardian_assessments`（既定 false）、`otel.tool_result.max_bytes`（既定 2048）。
- 組織の `requirements.toml` は `otel.*` を強制でき、devmem の `-c` より優先される場合がある。

### 3.2 レコードの形（実機で確認）

イベントは Rust の `tracing` から OTLP のログに変換されている。そのため Claude Code とは形が違う。

- `eventName` は tracing のコールサイト名（例 `event otel/src/events/session_telemetry.rs:398`）。**本当のイベント名は `event.name` 属性**で、`codex.` 付きで入る。
- `timeUnixNano` は `"0"`。時刻は `event.timestamp` 属性（RFC 3339、ミリ秒まで）。
- 本文（body）は空。重大度は `INFO`（一部 `WARN`）。scope 名は `codex_otel.log_only`。
- `Option` が `None` の属性は付かない。`%` で書かれた値（`duration_ms`、`success`、`input_token_count` など）は文字列で、そのほかの整数は `intValue`、真偽値は `boolValue` で来る。

実際に受け取った `codex.tool_decision` の例（個人情報は伏せ、ID は作り物に置き換えた）：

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
    "user.account_id": "<伏せた>", "user.email": "<伏せた>",
    "terminal.type": "Alacritty", "model": "gpt-6-luna", "slug": "gpt-6-luna",
    "tool_name": "exec_command", "tool_namespace": "functions",
    "call_id": "exec-00000000-0000-4000-8000-000000000004", "decision": "approved", "source": "Config"
  }
}
```

（`attributes` は読みやすいように key/value の配列を平らにした。）

resource 属性：`service.name`（= `originator`。`codex exec` なら `codex_exec`、TUI は既定で `codex_cli_rs`）、`service.version`、`env`、`host.name`、`telemetry.sdk.*`。

### 3.3 全イベントに付く属性

`event.name`、`event.timestamp`、**`conversation.id`**（スレッド ID。`session.id` は無い）、`app.version`、`auth_mode`（`Chatgpt`/`ApiKey`）、`originator`、`user.account_id`、**`user.email`**（ChatGPT ログイン時）、`terminal.type`、`model`、`slug`。例外として `codex.skill_invocation` だけは `user.email`、`terminal.type`、`slug` が無い。

### 3.4 ログイベント

実機の列は、確認した `exec` の 1 回で出たかどうか。

| イベント | 主な属性 | 実機 | devmem の使い方 |
| :--- | :--- | :---: | :--- |
| `codex.conversation_starts` | `provider_name`、`reasoning_effort`、`reasoning_summary`、`context_window`、`approval_policy`、`sandbox_policy`、`mcp_servers`（`", "` 区切り） | ○ | 1 ターン目に含める |
| `codex.user_prompt` | `prompt_length`、`prompt`（`log_user_prompt=true` でなければ `"[REDACTED]"`） | ○ | ターンの始まり |
| `codex.api_request` | `duration_ms`、`http.response.status_code`、`error.message`、`attempt`、**`endpoint`**、`auth.*` | ○ | `endpoint` が `responses` を含まないもの（例 `/models` の一覧取得）は**モデル呼び出しではない**ので数えない |
| `codex.websocket_connect` / `codex.websocket_request` | `duration_ms`、`success`、`error.message`、`auth.connection_reused` | ○ | （モデルとの通信は WebSocket で行われるが、所要時間は接続・送信だけで応答時間ではない） |
| `codex.sse_event` | `event.kind`（Responses API のイベント種別。`response.completed`、`response.failed`、`*.delta` など）、`duration_ms`、`error.message` | ○ | |
| `codex.sse_event`（`event.kind=response.completed`） | `input_token_count`（**キャッシュ分を含む**）、`cached_token_count`、`cache_write_token_count`、`output_token_count`、`reasoning_token_count`、`tool_token_count`（**名前に反して `usage.total_tokens`**）、`ttft_ms`、`model_reasoning_effort` | ○ | トークン。モデルの応答 1 回に 1 件。`turn.id` は付かない |
| `codex.turn_ttft` | `duration_ms` | ○ | |
| `codex.tool_decision` | `tool_name`、`tool_namespace`、`call_id`、`decision`（下の表）、`source`（`Config`/`User`/`AutomatedReviewer`。ネットワーク許可の判断では付かない） | ○ | 人間の介入、拒否、中断 |
| `codex.tool_result` | `tool_result_seq`、`tool_name`、`tool_namespace`、`call_id`、`duration_ms`、`success`、`output_truncated`、`agent_name`、**`arguments`（全文）**、**`output`（先頭 2048 バイト）**、`mcp_server`、`mcp_server_origin`（組み込みツールは空文字） | ○ | ツール呼び出し、エラー、所要時間。MCP は `mcp_server` で判別 |
| `codex.startup_phase` | `startup.phase`、`startup.status`、`duration_ms` | ○ | |
| `codex.guardian_probe_comparison` | `stage`、`thread_id`、`turn_id`、`call_id`、`scope`、`probe_review` | ○ | |
| `codex.turn_cost` | `turn.id`、**`usage.estimated_usd`**（文字列）、`turn.interrupted`、`speed`、`reasoning_effort` | × | コスト（3.6） |
| `codex.skill_invocation` | `skill.name`、`skill.scope`（`user`/`repo`/`system`/`admin`）、`skill.invocation_type`（`explicit`/`implicit`）、`turn.id` | × | スキルの利用 |
| `codex.sandbox_outcome` | `tool_name`、`call_id`、`outcome`、`initial_duration_ms`、`escalated_duration_ms` | × | |
| `codex.agent_response` | `agent.type`、`response`（最大 64 KiB）など。`otel.log_agent_responses=true` のときだけ | × | |
| `codex.guardian_assessment` | `status`、`outcome`、`risk_level`、`rationale` など。`otel.log_guardian_assessments=true` のときだけ | × | |
| ほか | `codex.auth_recovery`、`codex.plugin_install_*`、`codex.agent_communication`、`codex.exec_server.*`、`codex.network_proxy.policy_decision`、`codex.http_client.custom_ca_fallback`、`codex.statsig.tls_error` など | × | |

`codex.tool_decision` の `decision`：`approved`、`approved_with_amendment`、`approved_for_session`、`approved_mcp_policy_amendment`、`approved_with_network_policy_allow`、`denied`、`denied_with_network_policy_deny`、`timed_out`、`abort`。

devmem では `source` を小文字にして比べ、`user` を人間の介入として数える（`Config` と `AutomatedReviewer` は自動）。人間の判断のうち `denied*` を拒否、`abort` を中断とする。

トレースにしか出ないもの：`codex.multi_agent.*`、`codex.turn_profile`、`codex.retry`、`codex.tool_call_received`、`codex.tool_result_ready`、`codex.code_mode.*` など。devmem には届かない。

**ツール呼び出しの二重計上に注意**：実機では、`ls` 1 回に対して `tool_result` が 2 件出た。モデルが呼んだ `exec`（`call_...`）と、その中で実行された `exec_command`（`exec-...`）である。devmem は今のところ両方を数えるので、Codex のツール呼び出し数は多めに出る。

### 3.5 metrics

`codex.api_request`、`codex.sse_event`、`codex.tool.call`、`codex.turn.*` など。ターン単位のトークンは metrics の `codex.turn.token_usage` だけにある（`token_type` = `total`/`input`/`cached_input`/`cache_write_input`/`output`/`reasoning_output`）。

ただし既定の送り先は statsig で、devmem は `otel.metrics_exporter` を渡していないため、どれも devmem には届かない。受け取るには `-c 'otel.metrics_exporter={otlp-http={endpoint=".../v1/metrics",protocol="json"}}'` を足す必要がある。そうするとその起動の間は OpenAI への送信も止まる。

### 3.6 コスト

ログイベントで USD を持つのは `codex.turn_cost` だけ。ただし次の制約がある。

- アプリサーバーの `turn_cost_worker` が、OTLP のエクスポーターが設定されているときだけ、バックエンドに価格を問い合わせて出す。間隔は **150 秒**ごとで、Bedrock では出ない。
- そのため**ターンの終了からかなり遅れて届く**。devmem のレシーバーは子プロセスの終了から 300ms で止まるため、多くの場合は受け取れない。

devmem は、受け取れたときに限り、そのセッションの最後のターンのコストに足す（ターンの時刻は伸ばさない）。1 件も無いセッションのコストは「不明」（`$—`）として扱い、平均から除く。

---

## 4. devmem の正規化（まとめ）

| devmem の量 | Claude Code | Codex |
| :--- | :--- | :--- |
| セッション | `session.id` | `conversation.id` |
| ターン | `user_prompt` | `user_prompt` |
| 入力トークン | `input_tokens` | `input_token_count - cached_token_count - cache_write_token_count`（※） |
| キャッシュ読み込み | `cache_read_tokens` | `cached_token_count` |
| キャッシュ作成 | `cache_creation_tokens` | `cache_write_token_count` |
| 出力トークン | `output_tokens` | `output_token_count` |
| コスト | `api_request.cost_usd` | `turn_cost.usage.estimated_usd`（ほとんど届かない） |
| AI 実稼働時間 | `api_request.duration_ms` + `tool_result.duration_ms` | `tool_result.duration_ms`（モデル応答の所要時間がログに無い） |
| 人間の介入・拒否・中断 | `tool_decision.source` | `tool_decision.source` / `decision` |
| ツールのエラー | `tool_result.success` | `tool_result.success` |
| MCP | `tool_parameters.mcp_server_name`、`mcp__<server>__<tool>` | `tool_result.mcp_server` |
| スキル | `skill_activated.skill.name`、Skill ツールの `tool_parameters.skill_name` | `skill_invocation.skill.name` |

※ OpenAI の `input_tokens` はキャッシュ分を含むので引く。キャッシュ書き込み分も含むというのは推測で、実機では 0 しか見ていない。

---

## 5. 決めたこと

- **個人情報とコマンドは受信時に落とさない**（2026-12-22 決定）。両エージェントとも全レコードに `user.email` とアカウント ID が付く。Codex の `codex.tool_result` は `arguments`（シェルのコマンドやパッチの全文）と `output`（先頭 2048 バイト）を常に送ってくる。Claude Code も devmem が `OTEL_LOG_TOOL_DETAILS=1` を渡すので `tool_parameters` と `tool_input` を送ってくる。DB はローカルでしか使わないので、ELT の方針どおり生のまま保存する。プロンプト本文と応答本文は、両エージェントとも既定で伏せられたまま届く（devmem は `OTEL_LOG_USER_PROMPTS` を取り除く）。DB をほかの人に渡したり外に出したりするときは、これらが入っていることに気をつける。

## 6. わかっていないこと・決めていないこと

- **Claude Code の設定の優先順位**：`~/.claude/settings.json` の `env` に OTEL の変数がある場合に、devmem の環境変数が勝つかどうか。
- **Codex の AI 実稼働時間**：モデル応答の所要時間がログに無いので、Claude Code と同じ基準では比べられない。WebSocket のイベントや `ttft_ms` から近似するかどうかは決めていない。
- **Codex のツールの二重計上**（3.4）。
- **`codex.turn_cost` を受け取るか**：受け取るにはレシーバーを長く開けておく必要がある。また metrics（3.5）を devmem に向けるかどうかも決めていない。
