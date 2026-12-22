# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

## 現状

仕様書 `docs/spec.md` の「8. 実装ステップ」の 4 段階（db → otel/runner → analytics/report → stats/dashboard）を実装済み。仕様とずれる判断をしたときは `docs/spec.md` も更新する。

## 開発のコマンド

- Rust：`cargo fmt`、`cargo clippy --all-targets`、`cargo test`（`build.rs` がフロントもビルドする。Rust だけなら `DEVMEM_SKIP_WEB_BUILD=1`）
- フロント（`web/`）：`npm run typecheck`、`npm test`、`npm run dev`（`devmem stats` の `/api` をプロキシ）。画面の文言は `web/src/i18n.tsx` の英語と日本語の両方に足す
- README のスクリーンショット（`docs/images/`）は `scripts/demo/` のデモデータと撮影スクリプトで作り直す。公開を前提に、README・report・CLI の表示は英語
- Claude Code / Codex が送るイベント名と属性は `docs/otel-events.md`。エージェントの版が上がって形が変わったら、この文書と `analytics.rs` のテストを直す
- DB の場所は `DEVMEM_DB` で差し替えられる（手で試すときは本物の `~/.local/share/devmem/memory.db` を汚さない）

## devmem とは

Claude Code と Codex の「使い方の効率」を計測し、`CLAUDE.md` / `AGENTS.md` のルール、ワークフロー、ツール選定の改善を助ける Rust 製 CLI。範囲は計測、可視化、振り返りに限る（長期記憶の MCP サーバーなどは作らない）。

## アーキテクチャの要点（複数の節にまたがる決定事項）

- **単一バイナリ**：`~/.local/bin/devmem` 1 個で全機能を提供する。ダッシュボードは `web/`（Vite + React + TypeScript）を `build.rs` が `cargo build` 時に 1 枚の HTML へビルドし、`include_str!` で埋め込む。Node.js はビルド時だけ使い、実行時に依存するものを増やさない。`DEVMEM_SKIP_WEB_BUILD=1` でフロントのビルドを飛ばせる。
- **透過ランチャー**：`devmem run claude|codex` は ACP などを使わず、本家 CLI を `Stdio::inherit()` でそのまま起動する。本家 TUI の体験を変えない。
- **プロセス内 OTLP レシーバー**：`run` の中で `axum` を `127.0.0.1:0`（空きポート）にバインドし、子プロセスが終わったら 300ms 待って止める。常駐デーモンは持たない。並列起動してもポートが衝突しないことが前提。
- **グローバル設定を書き換えない**：OTLP の宛先は claude には環境変数で、codex には `-c 'otel.exporter=...'` 引数で、その起動限りで渡す（具体的な値は spec 4.2）。`~/.codex/config.toml` などは触らない。`OTEL_LOG_USER_PROMPTS` は設定しない（プロンプト本文を保存しない）。
- **ELT 方式**：受け取った OTLP JSON の `logs`（主）と `metrics`（補助）を `raw_otel_events.payload_json` に生のまま保存する。`/v1/traces` は 200 を返すだけで保存しない。KPI、沼り検知、キャッシュヒット率、Before/After 比較は `stats` / `report` の実行時に `analytics.rs` で集計する。集計済みのテーブルは作らない。
- **metrics の扱い**：`aggregationTemporality` が 1（Delta）なら合算し、2（Cumulative）なら `startTimeUnixNano` ごとの最大値を使う。KPI の正は `logs` の離散イベント。
- **自動検知を主にする**：手動評価に頼らず、`user_reject` / `user_abort`、同じツールの 3 回以上の連続エラー、ルールファイルのハッシュ変化などから判定する。変更行数は `plan` / `edit` の自動判別と参考値にだけ使い、KPI にはしない。

## モジュール構成

`main.rs`（clap のサブコマンド `run` / `note` / `stats` / `report` / `prune`）、`db.rs`、`otel.rs`、`runner.rs`、`analytics.rs`、`report.rs`、`stats.rs`、`build.rs`、`web/`（React のダッシュボード）。`analytics.rs` の集計は `stats`（Web API）と `report`（Markdown）の両方から使う。新しいエージェントへの対応は `runner.rs` に起動アダプターを足す形で行う。

## データベース

- パス：`$HOME/.local/share/devmem/memory.db`（ディレクトリがなければ作る。`DEVMEM_DB` で差し替え可）。スキーマの版は `PRAGMA user_version` で管理し、`db.rs` の `MIGRATIONS` に足していく。
- どの接続でも `PRAGMA journal_mode = WAL; busy_timeout = 3000; foreign_keys = ON;` を設定する（複数の `run` が同時に書き込むため）。
- テーブルは `runs`、`raw_otel_events`（`runs` に ON DELETE CASCADE）、`annotations`。DDL と CHECK 制約は spec 3.2 が正。
- 主なクレート：`clap`(derive)、`rusqlite`(bundled)、`tokio`、`axum`、`serde`/`serde_json`、`sha2`、`open`、`chrono`、`uuid`、`anyhow`、`flate2`（gzip の OTLP）、`libc`（シグナルの転送）。
