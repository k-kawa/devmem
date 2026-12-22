# devmem 詳細仕様書（コーディングエージェント利用効率の計測・改善基盤）

## 1. 目的（Why）

**本ツールは、ユーザ自身がコーディングエージェント（Claude Code / OpenAI Codex 等）の「使い方の効率」を定量的に計測し、データに基づいて自分の開発ワークフロー・プロンプト・ルール（`CLAUDE.md` / `AGENTS.md`）・ツール選定を継続的に改善する（PDCAを回す）のを助けるためのツールである。**

### 1.1 解きたい問い（計測→改善のループ）

* **どこで沼ったか？（アンチパターンの特定）**：同じツールの連続エラー、人間の拒否・中断（`user_reject` / `user_abort`）、平均を大きく超えるターン数・トークン消費が起きた回を自動抽出し、何ターン目で何が起きたかを振り返る。
* **どの「使い方の変更」が効いたか？（Before / After 検証）**：`CLAUDE.md` / `AGENTS.md` のルール改訂、Planモードの活用、スキルやMCPの導入などの変更点（アノテーション）を記録し、変更前後の効率変化を時系列で検証する。
* **コンテキストは健全か？（キャッシュ効率と `/clear` の引き際）**：プロンプトキャッシュのヒット率と、「何ターンを超えると1ターンあたりのコストやエラー率が跳ね上がるか」を把握する。
* **どのエージェント・モデルをどう使い分けるべきか？**：Claude Code と Codex を同一基準で横並び比較し、自分の開発スタイルに最も効率的な使い分けを見つける。

### 1.2 設計方針（決定事項）

* **スコープの徹底集中**：自作の長期記憶MCPサーバー等は持たず、**「計測・可視化・振り返り（改善支援）」の1点に特化**する。
* **単一バイナリ（Zero Runtime Dependency）**：Rust製バイナリ `~/.local/bin/devmem` 1個のみで全機能を提供する。Webダッシュボード（`web/` の React + TypeScript）は `cargo build` 時に `build.rs` が 1 枚の HTML にビルドし、バイナリ内に埋め込む（`include_str!`）。Node.js が要るのはビルド時だけで、実行時の依存は増やさない。
* **透過ランチャー ＋ 内蔵OTLPレシーバー（脱ACP・常駐不要）**：
  * ACPクライアントは自作せず、`devmem run <agent>` が**素の本家CLIを標準入出力継承（`Stdio::inherit()`）でそのまま起動**する。本家TUIのUX（Diff表示・画像貼り付け・Plan切替・`/clear` 等）を100%維持する。
  * 同一プロセス内で **`127.0.0.1:0`（ランダム空きポート）のOTLP/HTTP JSONレシーバー** を起動し、子プロセス終了と同時に閉じる。常駐デーモン不要かつ、複数ターミナルでの並列起動もポート競合ゼロで安全に動作する。
* **データはローカルでだけ使う**：DB は手元のマシンの外に出さない前提で、受け取った属性（`user.email`、アカウント ID、ツールのコマンドや引数）は受信時に落とさず生のまま保存する。プロンプト本文と応答本文だけは送らせない（`OTEL_LOG_USER_PROMPTS` を設定しない）。詳しくは [`docs/otel-events.md`](otel-events.md) の 5 章。
* **OTel生データ保存（ELT方式）と容量節約**：
  * 受信したOTelペイロードのうち、集計に必要な **`logs`（主）と `metrics`（補助）のみ** を `raw_otel_events` へ保存する。`POST /v1/traces` はエラー回避のため `200 OK` で受けるがDBには保存しない。
  * 詳細なKPI・沼り判定・コンテキスト衛生指標は、`devmem stats` や `devmem report` の実行時にオンデマンドで集計計算する。古い生ログは一括削除できる。
* **自動検知ファースト（手動入力に頼らない）**：
  * 毎回手動で評価ボタンを押す運用は続かないため、`user_reject` / `user_abort` / ツール連続エラー / `CLAUDE.md` 変更ハッシュなどの**自動検知シグナル**を主軸にする。
  * 変更行数（`lines_added` / `lines_deleted`）は「コード変更を伴う作業か（`edit`）、調査・設計か（`plan`）」の自動判別および参考値として扱い、「行数あたりのトークン効率」はKPIにしない。

---

## 2. システム構成・技術スタック

### 2.1 サブコマンド構成（`clap`）

| サブコマンド | 役割 |
| :--- | :--- |
| `devmem run <agent> [--mode <mode>] [--title <title>] [-- <agent_args>...]`<br>`agent`: `claude` \| `codex` | 同一プロセス内でOTLP/HTTPレシーバー（`127.0.0.1:0`）を起動し、開始時のGit文脈およびルールファイル（`CLAUDE.md` / `AGENTS.md`）のハッシュ・サイズを `runs` へ記録した上で、素の本家CLIを透過起動する。終了時に `git diff --shortstat` を記録し、1行サマリーを表示して終了する。 |
| `devmem note "<message>" [--project <project>] [--category <cat>]` | 使い方の変更・実験内容（例：`"CLAUDE.mdにテスト先行ルールを追加"`）を `annotations` テーブルへ記録する。ダッシュボードの時系列グラフ上に縦線マーカーとして表示される。 |
| `devmem stats [--port 8787] [--open]` | 軽量HTTPサーバーを `127.0.0.1` で起動し、埋め込みWebダッシュボード（時系列推移・Before/After比較・沼り検知＆タイムライン・コンテキスト衛生・ツール別統計）を提供する。 |
| `devmem report [--days 7] [--project <project>]` | 指定期間の集計サマリー・沼ったセッションTop3・ツールエラー率・キャッシュヒット率・直近のアノテーションを**短いMarkdown形式**で標準出力する。そのままClaudeやCodexに渡して改善案を壁打ちするために使う。 |
| `devmem prune --older-than <days>` | 指定日数より古い `raw_otel_events` の生JSONを削除し、`VACUUM` でDB容量を整理する。 |

※ 将来的に Google Antigravity 等へ拡張する場合は、`runner.rs` に起動アダプターと Hooks 連携を追加する形で対応する（初期実装はネイティブ OTLP 対応の `claude` / `codex` に集中する）。

### 2.2 推奨クレート

* **CLI**: `clap` (derive)
* **DB**: `rusqlite` (`features = ["bundled"]`)
* **非同期・HTTPサーバー**: `tokio` (multi-thread), `axum`（内蔵OTLPレシーバー・ダッシュボードAPI兼用）
* **シリアライズ**: `serde`, `serde_json`
* **ハッシュ**: `sha2`（`CLAUDE.md` / `AGENTS.md` の変更検知用）
* **ブラウザ起動**: `open`
* **時刻・UUID**: `chrono`, `uuid`

---

## 3. データベース設計（SQLite: `memory.db`）

### 3.1 配置と接続設定

* パス: `$HOME/.local/share/devmem/memory.db`（ディレクトリが存在しない場合は自動作成）。環境変数 `DEVMEM_DB` があればそのパスを使う（テストや調査用）。
* スキーマの版は `PRAGMA user_version` で管理し、`db.rs` のマイグレーションを順に当てる。バイナリより新しい版の DB は開かずにエラーにする。
* 必須PRAGMA（全接続時）:

  ```sql
  PRAGMA journal_mode = WAL;
  PRAGMA busy_timeout = 3000;
  PRAGMA foreign_keys = ON;
  ```

### 3.2 テーブル定義（DDL）

```sql
-- 1. 実行単位（devmem run の1起動 ＝ 作業枠）
CREATE TABLE IF NOT EXISTS runs (
    id TEXT PRIMARY KEY,              -- UUID
    agent TEXT NOT NULL               -- 'claude' | 'codex' | 'other'
        CHECK (agent IN ('claude', 'codex', 'other')),
    project TEXT NOT NULL,            -- Gitリポジトリ名 または ディレクトリ名
    branch TEXT,                      -- 開始時ブランチ名（GROUP BY / plan→edit紐付けキー）
    start_commit TEXT,                -- 起動時の HEAD コミットハッシュ
    end_commit TEXT,                  -- 終了時の HEAD コミットハッシュ
    title TEXT,                       -- 任意のタスクメモ（--title またはダッシュボードから編集）
    mode TEXT NOT NULL DEFAULT 'edit' -- 主な作業モード（変更行数0なら自動で 'plan' 候補）
        CHECK (mode IN ('plan', 'edit', 'review', 'other')),
    status TEXT NOT NULL DEFAULT 'running'
        CHECK (status IN ('running', 'completed', 'aborted')),
    rules_hash TEXT,                  -- 起動時の CLAUDE.md / AGENTS.md 結合内容のSHA-256先頭12文字
    rules_bytes INTEGER NOT NULL DEFAULT 0, -- ルールファイルの合計バイト数（肥大化監視用）
    lines_added INTEGER NOT NULL DEFAULT 0,   -- 終了時の git diff --shortstat（作業種別判別・参考値）
    lines_deleted INTEGER NOT NULL DEFAULT 0,
    started_at DATETIME DEFAULT CURRENT_TIMESTAMP,
    ended_at DATETIME
);

-- 2. OTel 生イベントテーブル（ELT方式：logs / metrics のみ保存）
CREATE TABLE IF NOT EXISTS raw_otel_events (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    run_id TEXT NOT NULL REFERENCES runs(id) ON DELETE CASCADE,
    agent_session_id TEXT,            -- OTelペイロード内の session.id（本家 /clear 切替を追跡）
    agent TEXT NOT NULL,              -- 'claude' | 'codex'
    signal TEXT NOT NULL              -- 'logs' | 'metrics'（tracesは保存しない）
        CHECK (signal IN ('logs', 'metrics')),
    event_name TEXT,                  -- 例: 'claude_code.api_request', 'claude_code.user_prompt', 'claude_code.tool_decision'
    payload_json TEXT NOT NULL,       -- OTLP/HTTP JSON（1行＝1レコード。resource / scope の外枠は残す。4.1 参照）
    received_at DATETIME DEFAULT CURRENT_TIMESTAMP
);

-- 3. 実験・変更アノテーション（Before / After 検証用マーカー）
CREATE TABLE IF NOT EXISTS annotations (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    project TEXT,                     -- NULL なら全プロジェクト共通の変更（例: グローバル設定変更）
    category TEXT NOT NULL DEFAULT 'workflow'
        CHECK (category IN ('rules', 'workflow', 'tool', 'model', 'other')),
    note TEXT NOT NULL,               -- 例: "CLAUDE.mdにテスト先行ルールを追加"
    created_at DATETIME DEFAULT CURRENT_TIMESTAMP
);

-- 時系列・グループ化・削除用インデックス
CREATE INDEX IF NOT EXISTS idx_runs_started_at ON runs(started_at);
CREATE INDEX IF NOT EXISTS idx_runs_group ON runs(agent, project, mode, rules_hash);
CREATE INDEX IF NOT EXISTS idx_raw_otel_run ON raw_otel_events(run_id, agent_session_id, signal);
CREATE INDEX IF NOT EXISTS idx_raw_otel_event_name ON raw_otel_events(event_name, received_at);
CREATE INDEX IF NOT EXISTS idx_annotations_created_at ON annotations(created_at);
```

### 3.3 マイグレーション

スキーマの版は `PRAGMA user_version` で管理し、`db.rs` の `MIGRATIONS` を順に当てる。3.2 の DDL が v1。並列で起動した `devmem run` が同じマイグレーションを 2 度当てないよう、`BEGIN IMMEDIATE` の中で版を読み直してから当てる。

* **v2**：`ALTER TABLE runs ADD COLUMN workdir TEXT;`。起動したディレクトリの、リポジトリのルートからの相対パス（ルートは `""`、Git 管理外は NULL）。`rules_hash` はルートと起動したディレクトリのルールファイルから作るため、モノレポでは起動した場所によって値が変わる。ルール変更の境界（5.3）を同じ場所の Run どうしで比べるために使う。

---

## 4. `devmem run <agent>`（透過ランチャー ＋ 内蔵OTLPレシーバー）仕様

### 4.1 起動〜終了のライフサイクル

1. **Git文脈・ルールファイル情報の取得と `runs` 作成**:
   * カレントディレクトリから `git rev-parse --show-toplevel`（リポジトリ名）、`--abbrev-ref HEAD`（ブランチ名）、`HEAD`（`start_commit`）を取得する（Git管理外ならディレクトリ名を `project` とする）。
   * リポジトリルートおよびカレントディレクトリに存在する `CLAUDE.md` / `AGENTS.md`（存在する場合）を読み込み、合計バイト数（`rules_bytes`）と SHA-256 先頭12文字（`rules_hash`）を算出する。
   * 新規 `run_id`（UUID）を発行し、`runs` テーブルに `status = 'running'` で挿入する。
2. **内蔵OTLP/HTTP JSONレシーバーの起動**:
   * 同一プロセス内の別タスク（`tokio::spawn`）で `axum` サーバーを `127.0.0.1:0`（空きポート自動割当）にバインドする。
   * 受付エンドポイント:
     * `POST /v1/logs` → `agent_session_id`・`event_name` を軽量抽出し、`raw_otel_events`（`signal='logs'`）へ保存して `200 OK`。
       * 1リクエストに複数のログレコードが入るため、**ログレコード1件ごとに1行**に分ける。各行の `payload_json` は `resourceLogs[1] / scopeLogs[1] / logRecords[1]` の形で resource と scope を残し、それ自体が正しい OTLP JSON になるようにする。
       * `event_name` は LogRecord の `eventName`、`event.name` 属性（`.` を含む場合）、本文の文字列、`event.name` 属性にエージェントの接頭辞（`claude_code.` / `codex.`）を付けたもの、の順で決める。
       * `agent_session_id` はログレコード属性、次に resource 属性の `session.id`（Claude Code）/ `conversation.id`（Codex）から取る。
     * `POST /v1/metrics` → 同上（`signal='metrics'`）へ保存して `200 OK`。**メトリクス1件×セッション1つごとに1行**に分ける（`/clear` 後はデータポイントが複数セッションにまたがるため）。`event_name` はメトリクス名。
     * `POST /v1/traces` → DB保存せず即座に `200 OK` を返す。
     * `Content-Encoding: gzip` は展開して受ける。`application/x-protobuf` は `415`、壊れた JSON は `400` を返す（取りこぼしを黙って捨てない）。
3. **起動バナーの表示**:
   * 本家CLIへ制御を渡す直前に1行だけ状態を表示する（devmem の表示はすべて**標準エラー出力**に出し、`devmem run claude -- -p ...` の標準出力を汚さない）：

     ```text
     [devmem] ● Recording (run: a1b2c3 | claude | feat/auth | rules: 9f3a1c · 4.2KB | otel: :54321)
     ```
4. **本家CLIの透過起動（`Stdio::inherit()`）**:
   * 標準入力・標準出力・標準エラー出力をすべてターミナルへ継承した状態で子プロセスを起動し、`-- <agent_args>...` もそのまま渡す。
   * 端末の Ctrl-C / Ctrl-\ はフォアグラウンドのプロセスグループ全体に届くため、devmem 自身は SIGINT / SIGQUIT を無視して本家に任せる。devmem だけに届いた SIGTERM / SIGHUP は子プロセスへ転送する。
   * 起動に失敗した場合（コマンドが見つからない等）は、作った `runs` 行を削除してエラー終了する。
   * devmem の終了コードは子プロセスの終了コードをそのまま返す（シグナルで終わった場合は `128 + シグナル番号`）。
5. **終了処理とサマリー表示**:
   * 子プロセスの終了を検知した後、直前のOTLPフラッシュ到着を待つために短時間（300ms）待機してからレシーバーを停止する。
   * 起動時の作業ツリーの控え（`git stash create`。作業ツリーとインデックスは変えない。きれいなら `HEAD`）に対して `git diff --shortstat` を実行して `lines_added` / `lines_deleted` を、`HEAD` から `end_commit` を取得し、`runs` を `status = 'completed'`, `ended_at = CURRENT_TIMESTAMP` に更新する。
   * 変更行数が `0` かつ `--mode` 未指定の場合は、自動で `mode = 'plan'` として保存する。Git 管理外では変更の有無が分からないため、自動判定せず既定値（`edit`）のままにする。
   * 子プロセスがシグナルで終了した場合は `status = 'aborted'`、それ以外は `completed` とする。
   * 起動前から残っていた未コミットの変更はエージェントの変更として数えない（数えると、調べものだけの Run が `plan` にならない）。未追跡のファイルは行数には数えないが、起動時に無かった未追跡のファイル（`git ls-files --others --exclude-standard`）が増えていれば、変更ありとして `plan` にしない。起動時にコミットがなかった場合は、空ツリー（`4b825dc6…`）を基準にする。未追跡ファイルは数えない。
   * 終了時に `raw_otel_events` から該当 `run_id` の簡易集計を行い、1行サマリーを表示する：

     ```text
     [devmem] ■ Saved: 6 turns · AI 2m14s · cache 84% · +42/-11 lines · $0.18
     ```

### 4.2 エージェント別の起動・OTLP注入仕様

グローバル設定ファイルを一切書き換えない設計とし、並列起動時の競合を完全に防ぐ。

ユーザーの環境に残っている信号別の宛先・プロトコル（`OTEL_EXPORTER_OTLP_{LOGS,METRICS,TRACES}_{ENDPOINT,PROTOCOL}`）と、本文を送らせる `OTEL_LOG_USER_PROMPTS` / `OTEL_LOG_ASSISTANT_RESPONSES` / `OTEL_LOG_RAW_API_BODIES`（API のリクエストとレスポンスの全文）は、子プロセスの環境から取り除く（宛先が上書きされたり、プロンプトや応答の本文が届いたりしないようにする）。

| エージェント | 起動コマンドと注入設定 | 備考 |
| :--- | :--- | :--- |
| **`claude`** | コマンド: `claude <args...>`<br>注入環境変数:<br>`CLAUDE_CODE_ENABLE_TELEMETRY=1`<br>`OTEL_LOGS_EXPORTER=otlp`<br>`OTEL_METRICS_EXPORTER=otlp`<br>`OTEL_EXPORTER_OTLP_PROTOCOL=http/json`<br>`OTEL_EXPORTER_OTLP_ENDPOINT=http://127.0.0.1:<port>`<br>`OTEL_EXPORTER_OTLP_METRICS_TEMPORALITY_PREFERENCE=delta`<br>`OTEL_METRIC_EXPORT_INTERVAL=5000`<br>`OTEL_LOG_TOOL_DETAILS=1` | `OTEL_LOG_USER_PROMPTS` はデフォルト（非出力）を維持し、本文を保存せずプライバシーとDB容量を守る。本家の `/clear` で OTel の `session.id` が自動切替される。 |
| **`codex`** | コマンド: `codex -c 'otel.exporter={otlp-http={endpoint="http://127.0.0.1:<port>/v1/logs",protocol="json"}}' -c otel.log_user_prompt=false -c otel.log_agent_responses=false <args...>`<br>注入環境変数: なし | `~/.codex/config.toml` を書き換えずCLI引数 `-c` でその場限り上書きするため、複数ターミナルで同時起動してもポートが競合しない。`config.toml` でプロンプト本文や応答本文の記録が有効になっていても、この起動では止める。Codex は宛先を `-c` から読むので `OTEL_*` の環境変数は渡さない（渡すと Codex が実行するコマンドに引き継がれ、そのアプリのテレメトリーがこの Run に混ざる）。 |

---

## 5. 集計ロジック・改善KPI定義（`devmem stats` / `devmem report` 共通）

`raw_otel_events`（正は `signal = 'logs'` の離散イベント）から、以下の指標をオンデマンドで算出する。

### 5.1 基本KPI（時系列・グループ比較対応）

* **ターン数**：`claude_code.user_prompt` / `codex.turn.*` 等のイベント件数。
* **AI実稼働時間（離席除外）**：`api_request.duration_ms` ＋ `tool_result.duration_ms` の合計。
* **ユーザー待ち・離席時間**：同一 `agent_session_id` 内での「前ターン最終イベント時刻 〜 次の `user_prompt` 時刻」の差分累積。
* **人間の介入回数**：`tool_decision` のうち自動承認（`config` 等）を除いた人間判断（`user_temporary` / `user_permanent` / `user_reject` / `user_abort` 等）の件数。
* **トークン内訳・コスト**：`api_request` / `codex.turn.token_usage` 等の `model`, `input_tokens`, `output_tokens`, `cache_read_tokens`, `cache_creation_tokens`, `cost_usd`。
* **Metrics参照時の安全策**：`signal = 'metrics'` を読む場合は `aggregationTemporality` を確認し、`1 (Delta)` は合算、`2 (Cumulative)` は `startTimeUnixNano` ごとの最大値（最新値）を採用する。

### 5.2 改善に直結するコア分析指標（3本柱）

1. **沼り検知（アンチパターン自動抽出）**：以下のいずれかに該当したセッションに自動でフラグを付与し、振り返り対象としてハイライトする。
   * **ツール連続エラー**：同一ツール（`Bash` / `Edit` 等）が3回以上連続で失敗したセッション。
   * **人間拒否・中断多発**：`user_reject` または `user_abort` が2回以上発生したセッション。
   * **異常な長期化・高コスト**：直近30日の同エージェント平均に対して、ターン数またはコストが **2倍以上** になったセッション。
2. **コンテキスト衛生（キャッシュ効率＆`/clear` タイミング分析）**：
   * **キャッシュヒット率**：$\frac{\text{cache\_read\_tokens}}{\text{input\_tokens} + \text{cache\_read\_tokens} + \text{cache\_creation\_tokens}}$
   * **セッション長 vs 効率カーブ**：セッション内のターン番号帯（1〜5 / 6〜10 / 11〜20 / 21+）ごとに、1ターンあたり平均トークン・平均エラー率を集計し、「何ターンを超えると効率が落ちるか」を可視化する。
3. **実験・ルール変更の Before / After 比較**：
   * `annotations`（`devmem note`）の日時、または `runs.rules_hash` が切り替わった日時を境界線として、変更前後（例：前後7日間または前後10セッション）の平均ターン数・コスト・キャッシュヒット率・沼り率を並べて比較する。
   * 同一 `branch` で `plan` → `edit` を行った作業と、いきなり `edit` に入った作業のトータルコスト・介入回数の比較も提供する。

### 5.3 判定の細則（実装で決めたこと）

エージェントごとのイベント名と属性の一覧、実機で確かめた形は [`docs/otel-events.md`](otel-events.md) にまとめてある。

* **セッション**：`(run_id, agent_session_id)` ごとに 1 セッション。`agent_session_id` がない行は、その Run のセッションが 1 つだけならそこに含める。
* **ターン**：`user_prompt` が新しいターンを始める。最初の `user_prompt` より前のイベント（`codex.conversation_starts` など）は 1 ターン目に含める。プロンプトのないセッションは 1 ターンとして数える。
* **エージェント別の正規化**：
  * Claude Code：`api_request` の `input_tokens` / `output_tokens` / `cache_read_tokens` / `cache_creation_tokens` / `cost_usd` / `duration_ms`。
  * Codex：イベント名は `event.name` 属性から取る（`eventName` には tracing のコールサイト名が入るため使わない）。時刻は `event.timestamp` 属性（`timeUnixNano` が 0 のため）。トークンは `codex.sse_event`（`event.kind = response.completed`）の `input_token_count` / `cached_token_count` / `cache_write_token_count` / `output_token_count` から取る。OpenAI 方式では入力にキャッシュ分が含まれるため、`input = input_token_count - cached_token_count - cache_write_token_count`、`cache_read = cached_token_count`、`cache_creation = cache_write_token_count` に直してキャッシュヒット率の式を揃える。`tool_token_count` は合計トークンなので使わない。`codex.api_request` のうち `endpoint` が `responses` を含まないもの（`/models` など）はモデル呼び出しではないので数えない。Codex は `codex.turn_cost`（`usage.estimated_usd`）でしかコストを出さず、それもターンの終了から最大 150 秒ほど遅れて届くため、devmem ではほとんど受け取れない。受け取れたときはセッションの最後のターンに足し（ターンの時刻は伸ばさない）、1 件も無いセッションのコストは `$0` ではなく**不明**として扱う（`SessionKpi.cost_reported = false`）。コストの平均（セッションあたり、ターン番号帯ごと、作業ごと）は、コストを報告したセッションだけで割る（`Kpis.cost_sessions`）。表示は `$—`。
  * 人間の介入：`tool_decision` の `source` を小文字にして `user` で始まるもの（Claude: `user_temporary` / `user_permanent` / `user_reject` / `user_abort`、Codex: `User`）。Codex の `Config` / `AutomatedReviewer` は自動。拒否は Claude の `user_reject` と Codex の人間による `denied*`、中断は `user_abort` と `abort`。
  * MCP / スキル：ツール名 `mcp__<server>__<tool>`、`tool_parameters`（`OTEL_LOG_TOOL_DETAILS=1`）の `mcp_server_name` / `mcp_tool_name` / `skill_name`、Codex の `tool_result.mcp_server` から判別する。スキルの利用は `claude_code.skill_activated` / `codex.skill_invocation` の `skill.name` でも数え、「未使用のスキル」はツール呼び出しと利用イベントの多いほうで判定する。
* **ツール連続エラー**：ツールごとに失敗の連続を数える。間に別のツールの呼び出しが挟まっても連続は切れず、同じツールの成功で切れる。
* **人間拒否・中断多発**：`user_reject` と `user_abort` の合計が 2 回以上。
* **異常な長期化・高コスト**：そのセッション開始前 30 日間の同エージェントのセッションを、プロジェクトを問わず基準にする（プロジェクトで絞り込んでも判定は変わらない）。基準のセッションが 5 件未満なら判定しない（データが少ないうちの誤検知を避ける）。コストの基準はコストを報告したセッションだけで作り、それが 5 件未満か、そのセッション自身のコストが不明なら判定しない。
* **エラー率**（ターン番号帯）：ツール結果のうち失敗の割合。
* **`/clear` 推奨の目安**：1〜5 ターン帯と比べて、1 ターンあたりコストが 2 倍以上、またはツールエラー率が 2 倍以上かつ 10pt 以上高い最初の帯（3 ターン以上あるもの）の直前のターン数。
* **metrics の補助利用**：あるセッションの logs にトークンもコストも一つもないときだけ、`claude_code.cost.usage` / `claude_code.token.usage` の metrics で補う。
* **plan → edit 比較**：期間内の Run を `(project, branch)` でまとめて 1 作業とする。最初の `edit` より前に `plan` がある作業と、すべて `edit` の作業を比べる。いろいろな作業が混ざる `main` / `master` / `develop` / `trunk` / `HEAD` とブランチなしは除く。
* **Before / After の境界**：`annotations`（`project` が NULL なら全プロジェクト）と、同じプロジェクトで直前の Run と `rules_hash` が変わった Run の開始時刻。ルールファイルが無い状態（`rules_hash` が NULL）も 1 つの状態として扱い、消したときと戻したときも境界にする。`rules_hash` は `(project, workdir)` ごとに比べる（起動した場所を変えただけでは境界にしない）。

---

## 6. `devmem stats`（埋め込みWebダッシュボード）仕様

* `axum` で `127.0.0.1:<port>`（デフォルト `8787`）にバインドする。`Host` ヘッダーが `127.0.0.1:<port>` / `localhost:<port>` / `[::1]:<port>` 以外のリクエストは `403` にする（DNS リバインディング対策）。
* API は毎回 DB を開き直して生データから集計する（ELT。キャッシュや集計テーブルは持たない）。
* `from` / `to` は `YYYY-MM-DD`（ローカル日付。`to` はその日を含む）か RFC 3339。省略時は直近 30 日。

### 6.0 フロントエンドの構成とビルド

* `web/` に Vite + React + TypeScript のプロジェクトを置く。`vite-plugin-singlefile` で JS / CSS を 1 枚の `index.html` に入れる。
* `build.rs` が `cargo build` のたびに（`web/` が変わったときだけ）`npm ci`（`node_modules` が無いか lockfile より古いとき）と `npm run build`（`tsc --noEmit && vite build`）を走らせ、`$OUT_DIR/web/index.html` に出力する。`src/stats.rs` はこれを `include_str!(concat!(env!("OUT_DIR"), "/web/index.html"))` で埋め込む。
* 環境変数 `DEVMEM_SKIP_WEB_BUILD=1` ならフロントのビルドを飛ばし、代わりの案内ページを埋め込む（Rust だけを素早く回すとき、Node.js がない環境）。
* グラフは外部ライブラリを使わず、SVG の React コンポーネントとして書く。グラフには必ずホバーの読み取り（キーボードでも）と「表で見る」の表を付ける。色は系列（エージェント・モード）ごとに固定し、順位で塗り替えない。2 つの尺度は 2 つのグラフに分け、二軸にしない。
* 開発中は `devmem stats` を起動したまま `cd web && npm run dev` で `/api` をプロキシして使える。テストは `npm test`（vitest）。
* 画面の文言は英語と日本語を持ち、`web/src/i18n.tsx` にまとめる（英語が正で、日本語は型で同じキーを強制する）。既定は英語、ブラウザの言語が日本語なら日本語。ヘッダーで切り替えられ、選んだ言語は localStorage に覚える。
* `devmem report` と CLI の表示は英語（AI に渡したり、公開したりする前提のため）。

### 6.1 API エンドポイント

* `GET /` — 埋め込みのダッシュボード
* `GET /api/projects` — プロジェクト名の一覧（絞り込み用）
* `GET /api/summary` — クエリ: `from`, `to`, `project?`, `group_by=agent|mode|project|rules_hash`
* `GET /api/timeseries` — クエリ: `granularity=day|week`, `from`, `to`, `group_by=agent|mode|none`（`annotations` のマーカー一覧も同時返却）
* `GET /api/struggles` — 沼り検知フラグが付いたセッション一覧（理由タグ付き）
* `GET /api/runs` — Run一覧（内包する `agent_session_id` 単位の基本KPI付き）
* `GET /api/runs/:id/timeline` — 指定Run内のターン別タイムライン（各ターンの所要時間・トークン・呼び出したツール・エラー・人間拒否を時系列で返却）
* `PATCH /api/runs/:id` — `mode`（`plan`/`edit`/`review`/`other`）や `title` の任意編集
* `GET /api/context-health` — キャッシュヒット率推移および「ターン番号帯 vs コスト・エラー率」データ
* `GET /api/models` — モデル別トークン内訳・概算コスト
* `GET /api/tools` — ツール・MCPサーバー・スキル別の利用回数・エラー率・所要時間
* `GET /api/annotations` / `POST /api/annotations` / `DELETE /api/annotations/:id` — 実験アノテーションの参照・追加・削除
* `GET /api/before-after` — クエリ: `from`, `to`, `project?`, `window=days:N|sessions:N`（既定 `days:7`）。期間内の境界（`annotations` と `rules_hash` の変更）ごとの前後 KPI

### 6.2 画面構成（タブ）

1. **Overview（全体・時系列・Before/After）**：KPIカード、時系列グラフ（`annotations` 縦線マーカー付き）、`claude` vs `codex` や `rules_hash` 前後比較。
2. **Struggles（沼り振り返り）**：自動抽出された沼りセッション一覧と、クリックで開く**ターン別タイムライン**（どこでエラーが連鎖し、どこでやり直したかが一目で分かるビュー）。
3. **Context Health（コンテキスト衛生）**：キャッシュヒット率の推移、ターン数別のコスト・エラー率カーブ（最適な `/clear` の引き際）、`plan`→`edit` 効果比較。
4. **Tools & Models（ツール・スキル・モデル）**：モデル別コスト内訳、よく使うツール／エラー率が高いツール／使われていないMCP・スキルのランキング。

---

## 7. `devmem report`（AI振り返り用 Markdown 出力）仕様

`devmem report --days 7` を実行すると、以下のようなコンパクトなMarkdownを標準出力へ出す（パイプでクリップボードへコピーしたり、そのまま `claude -p` 等に渡して改善提案を得られる）。

```markdown
# devmem Weekly Report (2026-12-15 ~ 2026-12-22)

## 1. Summary
- Runs: 24 (claude: 18, codex: 6) | Sessions: 31
- Total Cost: $14.20 | Avg Cost/Session: $0.46
- Cache Hit Rate: 81.2% (prev week: 74.5%, +6.7pt)
- Struggle Rate: 16.1% (5/31 sessions)

## 2. Top Struggled Sessions (to review)
1. [2026-12-20] claude | my-app (feat/oauth) | 28 turns · $2.15 · Reasons: tool_error_loop(Bash x4), user_reject(3)
2. [2026-12-18] codex  | my-app (fix/db)     | 19 turns · $1.40 · Reasons: high_cost(3.1x avg)

## 3. Context Health (Turn Band vs Avg Cost / Error Rate)
- Turn 1-5:   $0.03/turn | Error 4.1%
- Turn 6-10:  $0.06/turn | Error 9.5%
- Turn 11+:   $0.14/turn | Error 24.0%  <-- consider /clear around turn 10

## 4. High-Error Tools
- Bash: 142 calls (error 18.3%)
- Edit: 98 calls (error 6.1%)

## 5. Recent Annotations & Rule Changes
- [2026-12-17] (rules) CLAUDE.mdにテスト先行ルールを追加 (hash: 9f3a1c, 4.2KB) — ±7d (12 -> 9 sessions): cost/session $0.52 -> $0.41, turns/session 9.1 -> 7.4, cache 74.5% -> 81.2%, struggle 25.0% -> 11.1%
- [2026-12-19] (rules_hash) my-app: rules 9f3a1c -> 2b7e0d (4.2KB -> 3.1KB) — ±7d: not enough sessions (5 before / 0 after)
```

* 1. Summary には上の 4 行に加えて、人間の介入回数（拒否・中断の内訳）、AI 実稼働時間、ユーザー待ち・離席時間の行を出す。
* 5. の各行には、境界の前後 7 日間の比較（セッションあたりコスト・ターン数、キャッシュヒット率、沼り率）を付ける。AI に渡したときに、変更が効いたかをそのまま判断できるようにするため。
* 日付はローカル時刻で表示する。`--days` が 7 以外のときは見出しを `devmem Report (N days)`、比較の名前を `prev Nd` にする。

---

## 8. 実装ステップ

1. **Step 1（土台）**: `Cargo.toml`, `src/main.rs`, `src/db.rs`（`runs`, `raw_otel_events`, `annotations` テーブルとマイグレーション）
2. **Step 2（計測コア）**: `src/otel.rs`（`axum` 内蔵OTLP/HTTP JSONレシーバー）、`src/runner.rs`（`devmem run claude|codex` 透過ランチャー・Git＆ルールファイルハッシュ取得・終了サマリー）
3. **Step 3（集計エンジン＆CLIレポート）**: `src/analytics.rs`（OTelログ集計・沼り検知・コンテキスト衛生・Before/After比較）、`src/report.rs`（`devmem report` / `devmem note` / `devmem prune`）
4. **Step 4（Webダッシュボード）**: `src/stats.rs`（APIエンドポイント）、`web/`（React + TypeScript の 4 タブ構成の UI）と `build.rs`（ビルドと埋め込み）