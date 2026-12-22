# devmem

**Measure how efficiently you use coding agents, and find out which changes to your workflow actually help.**

devmem records what [Claude Code](https://docs.claude.com/en/docs/claude-code/overview) and [Codex CLI](https://github.com/openai/codex) do while you work: turns, tokens, cost, cache hits, tool errors, and when you had to step in. It then shows you where sessions went sideways and whether the rule you added to `CLAUDE.md` last week made things better or worse.

It is one local binary. Your agent runs exactly as before, in its own TUI. Nothing leaves your machine.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/overview-dark.png">
  <img alt="devmem dashboard: KPI tiles, cost-per-session trend with change markers, and a before/after table showing cost per session dropping from $0.45 to $0.30 after adding a rule to CLAUDE.md" src="docs/images/overview.png">
</picture>

<sub>Screenshots use generated demo data.</sub>

## Why

Coding agents are easy to start using and hard to use *well*. You tweak `CLAUDE.md` or `AGENTS.md`, try plan mode, add an MCP server or a skill, and it feels better. But is it? devmem answers four questions with data instead of gut feeling:

- **Where did I get stuck?** Sessions where the same tool failed three times in a row, where you rejected or aborted the agent twice, or that took twice your usual turns or cost are flagged automatically, with a turn-by-turn timeline.
- **Which changes helped?** Record a change with `devmem note` (or just edit your rule files; devmem notices). Then compare the sessions before and after it.
- **Is my context healthy?** See your prompt-cache hit rate, and how cost and error rate grow with the turn number, so you know when it pays to `/clear`.
- **Which agent and model for what?** Claude Code and Codex measured on the same scale.

## Highlights

- **Transparent.** `devmem run claude` starts the real `claude` with your terminal attached. Its TUI, keybindings, image paste and `/clear` all work as usual, and devmem returns the agent's exit code.
- **No setup, no daemon, no config edits.** Telemetry is pointed at a receiver inside the devmem process, on a random local port, for that one launch only. Run as many agents in parallel as you like. Your `~/.claude` and `~/.codex/config.toml` are never touched.
- **Automatic.** Struggles, interventions and rule-file changes are detected from the agents' own OpenTelemetry events. There are no buttons to press after each session.
- **Raw data, computed on demand.** Events are stored as received in SQLite and aggregated when you look. Better analytics in a newer devmem apply to your old data too.
- **Local only.** Prompt and response text is never requested. The database lives in your home directory.

## A closer look

**Struggles.** Flagged sessions with the reasons, and a turn-by-turn timeline. Here, five failed `Bash` calls in a row near the end of a session.

![Struggled sessions list and the turn-by-turn timeline of one session](docs/images/struggles.png)

**Context health.** Cache hit rate over time. Below it, cost per turn and tool error rate by turn number (as two charts, since they have different scales), plus whether planning first paid off.

![Cache hit rate trend, cost and error rate by turn band, and plan-then-edit versus straight-to-edit comparison](docs/images/context-health.png)

**Tools and models.** Cost by model, error rate by tool, and the MCP servers and skills you configured but never use.

![Model cost table, tool error table, and a list of unused MCP servers and skills](docs/images/tools-models.png)

The dashboard is available in English and Japanese. It follows your browser's language, and you can switch it in the header.

## Install

On macOS (Apple silicon or Intel) or Linux (x86_64 or arm64):

```sh
curl -fsSL https://raw.githubusercontent.com/k-kawa/devmem/main/install.sh | sh
```

This downloads the latest release binary, checks its SHA-256, and puts it in `~/.local/bin`. Set `DEVMEM_INSTALL_DIR` to install elsewhere, or `DEVMEM_VERSION=v0.1.0` to pin a version. Binaries are also on the [releases page](https://github.com/k-kawa/devmem/releases).

Make sure `~/.local/bin` is on your `PATH`, then check with `devmem --version`. You also need **git**, and **Claude Code** and/or **Codex CLI** already working on their own.

### From source

You need **Rust 1.89 or newer** ([rustup](https://rustup.rs)) and **Node.js 20.19+ or 22.12+ with npm** (build time only: the dashboard is built with Vite and embedded into the binary).

```sh
cargo install --git https://github.com/k-kawa/devmem --root ~/.local
```

## Quick start

**1. Work as usual, through devmem.** Anything after `--` goes to the agent unchanged.

```sh
devmem run claude
devmem run codex
devmem run claude -- --model opus           # pass arguments to the agent
devmem run claude --mode plan --title "OAuth design"
```

devmem prints one line when it starts and one when the agent exits, both on stderr. The agent's stdout stays clean, so `devmem run claude -- -p "..." | ...` works.

```text
[devmem] ● Recording (run: 8af0dd | claude | feat/oauth | rules: 9f3a1c · 4.2KB | otel: :54321)
...your normal Claude Code session...
[devmem] ■ Saved: 6 turns · AI 2m14s · cache 84% · +42/-11 lines · $0.18
```

**2. Note what you change.**

```sh
devmem note "Added a test-first rule to CLAUDE.md" --category rules --project my-app
```

Changes to `CLAUDE.md` / `AGENTS.md` are also detected on their own: devmem hashes them at every launch.

**3. Look back.**

```sh
devmem stats --open        # dashboard at http://127.0.0.1:8787
devmem report              # Markdown summary of the last 7 days
```

`devmem report` is short on purpose, so you can hand it straight to an agent and ask it what to improve:

```sh
devmem report --days 30 | claude -p "Suggest changes to my CLAUDE.md based on this report"
```

```markdown
# devmem Report (30 days) (2026-11-22 ~ 2026-12-22)
Project: my-app

## 1. Summary
- Runs: 60 (claude: 47, codex: 13) | Sessions: 60
- Total Cost: $24.56 | Avg Cost/Session: $0.52
- Cache Hit Rate: 92.2% (prev 30d: 90.5%, +1.7pt)
- Struggle Rate: 30.0% (18/60 sessions)
- Human Interventions: 62 (reject 35, abort 0) | AI Time: 2h25m | Wait/Away: 12h59m

## 2. Top Struggled Sessions (to review)
1. [2026-12-01] claude | my-app (feat/billing-51) | 29 turns · $2.85 · Reasons: user_reject(3), high_turns(3.5x avg), high_cost(4.4x avg)
...

## 3. Context Health (Turn Band vs Avg Cost / Error Rate)
- Turn 1-5:   $0.07/turn | Error 13.1%
- Turn 6-10:  $0.07/turn | Error 16.5%
- Turn 11-20: $0.09/turn | Error 26.5%  <-- consider /clear around turn 10
- Turn 21+:   $0.12/turn | Error 40.0%

## 4. High-Error Tools
- Bash: 206 calls (error 20.9%)
...

## 5. Recent Annotations & Rule Changes
- [2026-12-08] (rules) Added a test-first rule to CLAUDE.md (hash: 9f3a1c, 4.2KB) — ±7d (12 -> 14 sessions): cost/session $0.45 -> $0.30, turns/session 5.9 -> 4.8, cache 87.8% -> 91.9%, struggle 41.7% -> 21.4%
...
```

## Commands

| Command | What it does |
| :--- | :--- |
| `devmem run <claude\|codex> [--mode <mode>] [--title <text>] [-- <agent args>...]` | Launches the agent and records the run. `--mode` is `plan`, `edit`, `review` or `other`. Without it, a run that changed nothing in git is saved as `plan`, anything else as `edit`. |
| `devmem note "<message>" [--project <name>] [--category <cat>]` | Records a change to how you work. Categories: `rules`, `workflow` (default), `tool`, `model`, `other`. Without `--project`, the note applies to all projects. |
| `devmem stats [--port 8787] [--open]` | Serves the dashboard on `127.0.0.1`. |
| `devmem report [--days 7] [--project <name>]` | Prints the Markdown report. |
| `devmem prune --older-than <days>` | Deletes raw events older than that and compacts the database. Runs and notes are kept. |

## How it works

```text
 devmem run claude
 ├─ records the run: project, branch, HEAD, a hash of CLAUDE.md / AGENTS.md
 ├─ starts an OTLP/HTTP receiver on 127.0.0.1:<random port>  (in-process, no daemon)
 ├─ launches `claude` with inherited stdio, telemetry pointed at that port
 │     Claude Code: environment variables    Codex: `-c otel.exporter=...` flags
 │        └── OpenTelemetry logs and metrics ──▶ receiver ──▶ SQLite (stored raw)
 └─ when the agent exits: waits 300 ms for the last flush, records the git diff,
    prints a one-line summary

 devmem stats / devmem report
 └─ reads the raw events and computes sessions, turns, KPIs and struggles on demand
```

The database is `~/.local/share/devmem/memory.db` (SQLite in WAL mode, so parallel runs are safe).

## What it measures

| Metric | Definition |
| :--- | :--- |
| Turns | User prompts. A `/clear` starts a new session. |
| AI working time | Model request time plus tool execution time. |
| Waiting / away | Time from the end of one turn to your next prompt. |
| Human interventions | Permission prompts you answered yourself. Approvals from your config do not count. |
| Cache hit rate | `cache_read / (input + cache_read + cache_creation)` |
| Struggle | A session with 3+ consecutive failures of one tool, 2+ rejections or aborts, or at least 2× the agent's average turns or cost over the previous 30 days. The last check needs 5 earlier sessions. |
| Before / after | Sessions within ±7 days (or ±10 sessions) of a note or a rule-file change. |

Lines changed are recorded for reference and to tell `plan` runs from `edit` runs. They are not used as an efficiency metric.

The full rules are in [`docs/spec.md`](docs/spec.md). The OpenTelemetry events devmem reads from each agent are documented in [`docs/otel-events.md`](docs/otel-events.md).
## Data and privacy

- Everything stays on your machine. The receiver and the dashboard bind to `127.0.0.1` only, and the dashboard rejects requests for any other host name.
- devmem never asks the agents for prompt or response text. For each launch, it removes the variables that would turn it on (`OTEL_LOG_USER_PROMPTS`, `OTEL_LOG_ASSISTANT_RESPONSES`, `OTEL_LOG_RAW_API_BODIES`), and it passes `otel.log_user_prompt=false` and `otel.log_agent_responses=false` to Codex.
- The events are stored as the agents send them. That includes your account email and ID, and tool details such as shell commands and file paths (Claude Code with `OTEL_LOG_TOOL_DETAILS=1`, which devmem sets; Codex always). Keep this in mind before sharing your database.
- Delete old raw events with `devmem prune --older-than 90`, or remove the database file to start over.

## Configuration

| Variable | Effect |
| :--- | :--- |
| `DEVMEM_DB` | Use another database file, e.g. to try devmem without touching your real data. |
| `DEVMEM_SKIP_WEB_BUILD=1` | Build without the dashboard (no Node.js needed). The CLI and the JSON API still work. |

## Limitations

- **Codex cost is unknown.** Codex reports cost only through a priced event that arrives minutes after a turn, usually after devmem has stopped listening. Codex sessions show `$—` and are left out of cost averages. Tokens and cache hits are measured.
- **New files and line counts.** New untracked files keep a run from being saved as `plan`, but their lines are not counted.
- **Claude Code settings.** If your `~/.claude/settings.json` sets OpenTelemetry variables in `env`, they might override the values devmem passes. This has not been tested.
- **macOS and Linux.** Windows has not been tested.

## Development

```sh
cargo test                              # Rust tests; build.rs also builds the dashboard
DEVMEM_SKIP_WEB_BUILD=1 cargo test      # Rust only
cargo clippy --all-targets

cd web
npm run typecheck && npm test           # dashboard (React + TypeScript)
npm run dev                             # Vite dev server; proxies /api to a running `devmem stats`
```

To release, bump `version` in `Cargo.toml`, merge, then push a tag `v<version>`. The release workflow builds the macOS and Linux binaries and publishes them with checksums.

To regenerate the screenshots in `docs/images/`, see the comments in [`scripts/demo/`](scripts/demo/). They seed a demo database and drive a headless Chrome.

## License

[MIT](LICENSE)
