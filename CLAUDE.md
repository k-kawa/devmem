# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

## Status

All four implementation steps (db → otel/runner → analytics/report → stats/dashboard) are done. When a decision diverges from `docs/spec.md`, update the spec too.

## Commands

- Rust: `cargo fmt`, `cargo clippy --all-targets`, `cargo test` (`build.rs` also builds the frontend; `DEVMEM_SKIP_WEB_BUILD=1` for Rust only).
- Frontend (`web/`): `npm run typecheck`, `npm test`, `npm run dev` (proxies `/api` to `devmem stats`). Add UI strings in both English and Japanese in `web/src/i18n.tsx`.
- README screenshots (`docs/images/`) are regenerated with the demo data and capture script in `scripts/demo/`. The repository is public, so README, report and CLI output are in English.
- Event names and attributes sent by Claude Code / Codex are in `docs/otel-events.md`. When an agent update changes them, fix that document and the tests in `analytics.rs`.
- `DEVMEM_DB` overrides the database path. Use it when trying things by hand so the real `~/.local/share/devmem/memory.db` stays clean.

## What devmem is

A Rust CLI that measures how efficiently Claude Code and Codex are used, to help improve `CLAUDE.md` / `AGENTS.md` rules, workflows and tool choices. Scope is measurement, visualization and review only (no long-term-memory MCP server and the like).

## Architecture (decisions spanning several sections)

- **Single binary.** `~/.local/bin/devmem` does everything. `build.rs` builds `web/` (Vite + React + TypeScript) into one HTML file during `cargo build`, embedded with `include_str!`. Node.js is build-time only. `DEVMEM_SKIP_WEB_BUILD=1` skips it.
- **Transparent launcher.** `devmem run claude|codex` starts the real CLI with `Stdio::inherit()` (no ACP). The agent's TUI must not change.
- **In-process OTLP receiver.** `run` binds `axum` to `127.0.0.1:0` and stops it 300 ms after the child exits. No daemon; parallel launches must never collide on ports.
- **No global config edits.** The OTLP endpoint goes to claude via environment variables and to codex via `-c 'otel.exporter=...'`, for that launch only (spec 4.2). Never touch `~/.codex/config.toml` and the like. Never set `OTEL_LOG_USER_PROMPTS` (prompt text is not stored).
- **ELT.** OTLP JSON `logs` (primary) and `metrics` (auxiliary) are stored raw in `raw_otel_events.payload_json`. `/v1/traces` returns 200 and is discarded. KPIs, struggles, cache hit rate and before/after are computed in `analytics.rs` when `stats` / `report` run. No summary tables.
- **Metrics.** `aggregationTemporality` 1 (Delta) is summed; 2 (Cumulative) uses the max per `startTimeUnixNano`. Log events are the source of truth for KPIs.
- **Automatic detection first.** No manual ratings. Use `user_reject` / `user_abort`, 3+ consecutive errors of one tool, rule-file hash changes. Lines changed only decide `plan` vs `edit` and are reference values, never a KPI.

## Modules

`main.rs` (clap subcommands `run` / `note` / `stats` / `report` / `prune`), `db.rs`, `otel.rs`, `runner.rs`, `analytics.rs`, `report.rs`, `stats.rs`, `build.rs`, `web/` (React dashboard). `analytics.rs` serves both `stats` (web API) and `report` (Markdown). New agents are supported by adding a launch adapter in `runner.rs`.

## Database

- Path: `$HOME/.local/share/devmem/memory.db` (directory created if missing; `DEVMEM_DB` overrides). Schema version is `PRAGMA user_version`; add migrations to `MIGRATIONS` in `db.rs`.
- Every connection sets `PRAGMA journal_mode = WAL; busy_timeout = 3000; foreign_keys = ON;` (several `run`s write at once).
- Tables: `runs`, `raw_otel_events` (ON DELETE CASCADE to `runs`), `annotations`. DDL and CHECK constraints in spec 3.1 are authoritative.
- Main crates: `clap` (derive), `rusqlite` (bundled), `tokio`, `axum`, `serde` / `serde_json`, `sha2`, `open`, `chrono`, `uuid`, `anyhow`, `flate2` (gzip OTLP), `libc` (signal forwarding).
