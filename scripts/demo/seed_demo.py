# Seeds a demo devmem DB with plausible Claude Code / Codex telemetry for the
# README screenshots: 45 days of runs, a CLAUDE.md change 14 days ago after
# which sessions get cheaper and struggle less, and a few struggled sessions.
# The output is deterministic (fixed random seed), relative to today.
# It also writes a fake HOME with made-up MCP servers and skills, since the
# dashboard lists the ones configured in HOME.
# Usage: python3 seed_demo.py <db path> <devmem binary> <fake home>  (see shoot.mjs)
import json, os, random, sqlite3, subprocess, sys, uuid
from datetime import datetime, timedelta, timezone

db, binary, home = sys.argv[1], sys.argv[2], sys.argv[3]
for skill in ["pdf", "db-migrate", "release-notes"]:
    os.makedirs(f"{home}/.claude/skills/{skill}", exist_ok=True)
    open(f"{home}/.claude/skills/{skill}/SKILL.md", "w").write(f"---\nname: {skill}\n---\n")
open(f"{home}/.claude.json", "w").write(json.dumps({"mcpServers": {"github": {}, "linear": {}, "postgres": {}}}))
os.makedirs(f"{home}/.codex", exist_ok=True)
open(f"{home}/.codex/config.toml", "w").write('[mcp_servers.docs]\ncommand = "docs-mcp"\n')
# Create the schema (all migrations) through devmem itself.
subprocess.run([binary, "prune", "--older-than", "9999"], env={"DEVMEM_DB": db, "HOME": "/tmp"}, check=True, capture_output=True)
c = sqlite3.connect(db)
random.seed(42)
now = datetime.now(timezone.utc).replace(microsecond=0)
TS = "%Y-%m-%d %H:%M:%S"
RULES_CHANGE_DAY = 14

def kv(k, v):
    return {"key": k, "value": {"stringValue": str(v)}}

def envelope(rec, service):
    return json.dumps({"resourceLogs": [{"resource": {"attributes": [kv("service.name", service)]},
                                          "scopeLogs": [{"scope": {"name": "demo"}, "logRecords": [rec]}]}]})

def claude_rec(name, t, sid, *attrs):
    return {"timeUnixNano": str(t), "body": {"stringValue": f"claude_code.{name}"},
            "attributes": [kv("event.name", name), kv("session.id", sid)] + list(attrs)}

def codex_rec(name, t, sid, *attrs):
    iso = datetime.fromtimestamp(t / 1e9, timezone.utc).isoformat(timespec="milliseconds").replace("+00:00", "Z")
    return {"timeUnixNano": "0", "eventName": "event otel/src/events/session_telemetry.rs:1",
            "attributes": [kv("event.name", f"codex.{name}"), kv("event.timestamp", iso),
                           kv("conversation.id", sid), kv("model", "gpt-5.5-codex")] + list(attrs)}

def insert_run(agent, project, branch, mode, start, rules_hash, rules_bytes, title=None):
    rid = str(uuid.uuid4())
    added = 0 if mode == "plan" else random.randint(8, 180)
    deleted = 0 if mode == "plan" else random.randint(0, 60)
    end = start + timedelta(minutes=random.randint(10, 90))
    c.execute("""insert into runs(id,agent,project,branch,start_commit,end_commit,title,mode,status,rules_hash,rules_bytes,
                 lines_added,lines_deleted,started_at,ended_at,workdir) values (?,?,?,?,?,?,?,?,'completed',?,?,?,?,?,?,'')""",
              (rid, agent, project, branch, uuid.uuid4().hex[:40], uuid.uuid4().hex[:40], title, mode, rules_hash, rules_bytes,
               added, deleted, start.strftime(TS), end.strftime(TS)))
    return rid

def session(rid, agent, start, turns, improved, struggle=None, planned=False):
    sid = str(uuid.uuid4())
    t = int(start.timestamp() * 1e9)
    rows = []
    rec = claude_rec if agent == "claude" else codex_rec
    service = "claude-code" if agent == "claude" else "codex_cli_rs"
    tools = (["Read", "Grep", "Edit", "Bash", "Bash", "Write", "mcp__github__create_pull_request"] if agent == "claude"
             else ["exec_command", "exec_command", "apply_patch", "search"])
    loop_turn = random.randint(3, max(3, turns - 1)) if struggle == "loop" else None
    for ti in range(1, turns + 1):
        t += (random.randint(20, 240) if ti > 1 else random.randint(1, 5)) * 10**9
        rows.append(rec("user_prompt", t, sid, kv("prompt_length", random.randint(40, 600)), kv("prompt", "<REDACTED>")))
        for _ in range(random.randint(1, 3)):
            t += random.randint(2, 15) * 10**9
            growth = 1 + ti / (14 if improved else 8)
            inp = int(random.randint(20, 400) * growth)
            cache_read = int(random.randint(9000, 22000) * growth * (1.0 if improved else 0.75))
            cache_write = int(random.randint(500, 4000) * (0.6 if improved else 1.0))
            out = random.randint(80, 900)
            if agent == "claude":
                cost = (inp * 5 + cache_read * 0.5 + cache_write * 6.25 + out * 25) / 1e6
                rows.append(rec("api_request", t, sid, kv("model", "claude-opus-5-5"), kv("input_tokens", inp),
                                kv("output_tokens", out), kv("cache_read_tokens", cache_read),
                                kv("cache_creation_tokens", cache_write), kv("cost_usd", round(cost, 6)),
                                kv("duration_ms", random.randint(1800, 14000))))
            else:
                rows.append(rec("sse_event", t, sid, kv("event.kind", "response.completed"),
                                kv("input_token_count", inp + cache_read), kv("cached_token_count", cache_read),
                                kv("output_token_count", out)))
            tool = random.choice(tools)
            fail = random.random() < (0.04 + ti * (0.008 if improved else 0.016))
            if loop_turn and ti >= loop_turn and ti < loop_turn + 2:
                tool, fail = ("Bash" if agent == "claude" else "exec_command"), True
            attrs = [kv("tool_name", tool), kv("success", "false" if fail else "true"),
                     kv("duration_ms", random.randint(40, 9000))]
            if agent == "codex":
                attrs.append(kv("mcp_server", "docs" if tool == "search" else ""))
            if random.random() < 0.12 or (struggle == "reject" and ti in (2, 4)):
                if agent == "claude":
                    src = "user_reject" if struggle == "reject" and ti in (2, 4) else random.choice(["user_temporary", "config", "config", "user_reject"])
                    decision = "reject" if src == "user_reject" else "accept"
                else:
                    src = "User" if random.random() < 0.5 else "Config"
                    decision = "approved"
                t += 10**9
                rows.append(rec("tool_decision", t, sid, kv("tool_name", tool), kv("decision", decision), kv("source", src)))
                if decision == "reject":
                    continue
            t += random.randint(1, 10) * 10**9
            rows.append(rec("tool_result", t, sid, *attrs))
        if agent == "claude" and random.random() < 0.06:
            rows.append(rec("skill_activated", t, sid, kv("skill.name", "release-notes")))
    for r in rows:
        name = r["attributes"][0]["value"]["stringValue"]
        full = name if name.startswith("codex.") else f"claude_code.{name}"
        c.execute("insert into raw_otel_events(run_id,agent_session_id,agent,signal,event_name,payload_json,received_at) values (?,?,?,'logs',?,?,?)",
                  (rid, sid, agent, full, envelope(r, service), start.strftime(TS)))

work_id = [0]
for day in range(45, -1, -1):
    improved = day < RULES_CHANGE_DAY
    for _ in range(random.choice([1, 2, 2, 3, 3, 4])):
        start = (now - timedelta(days=day)).replace(hour=random.randint(0, 9), minute=random.randint(0, 59))
        if start > now:
            start = now - timedelta(minutes=random.randint(30, 300))
        agent = "claude" if random.random() < 0.72 else "codex"
        project = random.choice(["my-app", "my-app", "api-server"])
        rules = ("2b7e0d41c9aa", 3150) if (project == "my-app" and improved) else ("9f3a1c07be52", 4300)
        if project == "api-server":
            rules = ("51d0e8a3f210", 2800)
        # One branch per piece of work (plan -> edit pairs share it).
        if random.random() < 0.2:
            branch = "main"
        else:
            work_id[0] += 1
            branch = f"{random.choice(['feat/oauth', 'fix/flaky-tests', 'feat/billing', 'chore/deps', 'feat/search'])}-{work_id[0]}"
        planned = random.random() < (0.35 if day < 8 else 0.1)
        if planned and branch != "main":
            rid = insert_run(agent, project, branch, "plan", start, *rules)
            session(rid, agent, start, random.randint(2, 5), improved)
            start += timedelta(minutes=40)
        mode = random.choice(["edit"] * 6 + ["review"])
        rid = insert_run(agent, project, branch, mode, start, *rules)
        struggle = None
        r = random.random()
        if r < (0.03 if improved else 0.14):
            struggle = "loop"
        elif r < (0.05 if improved else 0.22):
            struggle = "reject"
        long = random.random() < (0.03 if improved else 0.16)
        turns = random.randint(16, 30) if long else random.randint(2, 9 if improved else 13)
        session(rid, agent, start, turns, improved or planned, struggle, planned)

def note(project, category, text, days_ago, hours=1):
    c.execute("insert into annotations(project,category,note,created_at) values (?,?,?,?)",
              (project, category, text, (now - timedelta(days=days_ago, hours=-hours)).strftime(TS)))

note("my-app", "rules", "Added a test-first rule to CLAUDE.md", RULES_CHANGE_DAY, hours=-1)
note(None, "model", "Switched the default model to Opus 5.5", 27)
note(None, "workflow", "Plan in plan mode before editing", 8)
c.commit()
print(c.execute("select count(*) from runs").fetchone()[0], "runs,",
      c.execute("select count(*) from raw_otel_events").fetchone()[0], "events")
