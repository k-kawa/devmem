//! Text-mode subcommands: `devmem report`, `devmem note` and `devmem prune`.

use std::fmt::Write as _;

use anyhow::Result;
use chrono::{DateTime, Duration, Local, Utc};
use rusqlite::Connection;

use crate::analytics::{self, BoundaryKind, Dataset, Kpis, Window, fmt_pct1, fmt_usd, short_hash};
use crate::db::{self, Category};
use crate::runner::format_bytes;

const TOP_STRUGGLES: usize = 3;
const TOP_TOOLS: usize = 5;
const BEFORE_AFTER_DAYS: i64 = 7;

/// `devmem report`: prints the Markdown report for the last `days` days.
pub fn report(conn: &Connection, days: u32, project: Option<&str>) -> Result<()> {
    let to = Utc::now();
    let from = to - Duration::days(i64::from(days));
    let ds = Dataset::load(conn, from, to, project)?;
    let prev = Dataset::load(conn, from - Duration::days(i64::from(days)), from, project)?;
    print!("{}", render(&ds, &analytics::summary(&prev), days));
    Ok(())
}

fn date(t: DateTime<Utc>) -> String {
    t.with_timezone(&Local).format("%Y-%m-%d").to_string()
}

/// `+6.7pt` / `-1.0pt`
fn pt_delta(now: Option<f64>, prev: Option<f64>) -> Option<String> {
    Some(format!("{:+.1}pt", (now? - prev?) * 100.0))
}

fn usd_opt(v: Option<f64>) -> String {
    v.map_or_else(|| "—".into(), fmt_usd)
}

pub fn render(ds: &Dataset, prev: &Kpis, days: u32) -> String {
    let mut out = String::new();
    let k = analytics::summary(ds);
    let title = if days == 7 {
        "devmem Weekly Report".to_owned()
    } else {
        format!("devmem Report ({days} days)")
    };
    let _ = writeln!(out, "# {title} ({} ~ {})", date(ds.from), date(ds.to));
    if let Some(p) = &ds.project {
        let _ = writeln!(out, "Project: {p}");
    }

    // 1. Summary
    let _ = writeln!(out, "\n## 1. Summary");
    let by_agent = k
        .runs_by_agent
        .iter()
        .map(|(a, n)| format!("{a}: {n}"))
        .collect::<Vec<_>>()
        .join(", ");
    let by_agent = if by_agent.is_empty() {
        String::new()
    } else {
        format!(" ({by_agent})")
    };
    let _ = writeln!(
        out,
        "- Runs: {}{by_agent} | Sessions: {}",
        k.runs, k.sessions
    );
    let _ = writeln!(
        out,
        "- Total Cost: {} | Avg Cost/Session: {}",
        // Unknown (not $0) when no session reported cost, e.g. Codex only.
        usd_opt((k.cost_sessions > 0).then_some(k.cost_usd)),
        usd_opt(k.avg_cost_per_session)
    );
    let prev_label = if days == 7 {
        "prev week".to_owned()
    } else {
        format!("prev {days}d")
    };
    let cache_prev = match (
        prev.cache_hit_rate,
        pt_delta(k.cache_hit_rate, prev.cache_hit_rate),
    ) {
        (Some(p), Some(d)) => format!(" ({prev_label}: {}, {d})", fmt_pct1(Some(p))),
        (Some(p), None) => format!(" ({prev_label}: {})", fmt_pct1(Some(p))),
        _ => String::new(),
    };
    let _ = writeln!(
        out,
        "- Cache Hit Rate: {}{cache_prev}",
        fmt_pct1(k.cache_hit_rate)
    );
    let _ = writeln!(
        out,
        "- Struggle Rate: {} ({}/{} sessions)",
        fmt_pct1(k.struggle_rate),
        k.struggles,
        k.sessions
    );
    let _ = writeln!(
        out,
        "- Human Interventions: {} (reject {}, abort {}) | AI Time: {} | Wait/Away: {}",
        k.interventions,
        k.rejects,
        k.aborts,
        analytics::fmt_duration_ms(k.ai_time_ms),
        analytics::fmt_duration_ms(k.wait_time_ms),
    );

    // 2. Struggles
    let _ = writeln!(out, "\n## 2. Top Struggled Sessions (to review)");
    let struggles = analytics::struggles(ds);
    if struggles.is_empty() {
        let _ = writeln!(out, "- none");
    }
    for (i, s) in struggles.iter().take(TOP_STRUGGLES).enumerate() {
        let branch = s
            .branch
            .as_deref()
            .map(|b| format!(" ({b})"))
            .unwrap_or_default();
        let reasons = s
            .reasons
            .iter()
            .map(|r| r.label.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        let _ = writeln!(
            out,
            "{}. [{}] {} | {}{branch} | {} turns · {} · Reasons: {reasons}",
            i + 1,
            date(s.started_at),
            s.agent,
            s.project,
            s.kpi.turns,
            if s.kpi.cost_reported {
                fmt_usd(s.kpi.cost_usd)
            } else {
                "$—".into()
            },
        );
    }

    // 3. Context health
    let _ = writeln!(
        out,
        "\n## 3. Context Health (Turn Band vs Avg Cost / Error Rate)"
    );
    let bands = analytics::turn_bands(ds);
    let hint = analytics::clear_hint(&bands);
    let mut any = false;
    for b in bands.iter().filter(|b| b.turns > 0) {
        any = true;
        let marker = match hint {
            Some(h) if b.first_turn == h + 1 => format!("  <-- consider /clear around turn {h}"),
            _ => String::new(),
        };
        let _ = writeln!(
            out,
            "- Turn {:<7}{}/turn | Error {}{marker}",
            format!("{}:", b.band),
            usd_opt(b.avg_cost_usd),
            fmt_pct1(b.error_rate),
        );
    }
    if !any {
        let _ = writeln!(out, "- (no data)");
    }

    // 4. Tools
    let _ = writeln!(out, "\n## 4. High-Error Tools");
    let mut tools: Vec<_> = analytics::tools(ds)
        .into_iter()
        .filter(|t| t.errors > 0)
        .collect();
    tools.sort_by(|a, b| b.errors.cmp(&a.errors).then(b.calls.cmp(&a.calls)));
    if tools.is_empty() {
        let _ = writeln!(out, "- none");
    }
    for t in tools.iter().take(TOP_TOOLS) {
        let _ = writeln!(
            out,
            "- {}: {} calls (error {})",
            t.name,
            t.calls,
            fmt_pct1(t.error_rate)
        );
    }

    // 5. Annotations & rule changes
    let _ = writeln!(out, "\n## 5. Recent Annotations & Rule Changes");
    let boundaries = analytics::boundaries(ds);
    if boundaries.is_empty() {
        let _ = writeln!(out, "- none");
    }
    for b in &boundaries {
        let ba = analytics::before_after(ds, b, Window::Days(BEFORE_AFTER_DAYS));
        let head = match b.kind {
            BoundaryKind::Annotation => {
                let category = b.category.map_or("other", Category::as_str);
                // For rule changes, show which rules were in effect afterwards.
                let rules = match (&b.rules_hash, b.rules_bytes) {
                    (Some(h), Some(bytes)) if b.category == Some(Category::Rules) => {
                        format!(" (hash: {}, {})", short_hash(Some(h)), format_bytes(bytes))
                    }
                    _ => String::new(),
                };
                format!("({category}) {}{rules}", b.label)
            }
            BoundaryKind::RulesChange => format!(
                "(rules_hash) {} ({} -> {})",
                b.label,
                b.prev_rules_bytes.map_or("?".into(), format_bytes),
                b.rules_bytes.map_or("?".into(), format_bytes)
            ),
        };
        let _ = writeln!(
            out,
            "- [{}] {head}{}",
            date(b.at),
            before_after_note(&ba.before, &ba.after)
        );
    }
    out
}

/// ` — ±7d: cost/session $0.46 -> $0.40, cache 74.5% -> 81.2%, struggle 20.0% -> 10.0%`
fn before_after_note(before: &Kpis, after: &Kpis) -> String {
    if before.sessions == 0 || after.sessions == 0 {
        return format!(
            " — ±{BEFORE_AFTER_DAYS}d: not enough sessions ({} before / {} after)",
            before.sessions, after.sessions
        );
    }
    format!(
        " — ±{BEFORE_AFTER_DAYS}d ({} -> {} sessions): cost/session {} -> {}, turns/session {:.1} -> {:.1}, cache {} -> {}, struggle {} -> {}",
        before.sessions,
        after.sessions,
        usd_opt(before.avg_cost_per_session),
        usd_opt(after.avg_cost_per_session),
        before.avg_turns.unwrap_or(0.0),
        after.avg_turns.unwrap_or(0.0),
        fmt_pct1(before.cache_hit_rate),
        fmt_pct1(after.cache_hit_rate),
        fmt_pct1(before.struggle_rate),
        fmt_pct1(after.struggle_rate),
    )
}

/// `devmem note`: records an annotation and prints a confirmation line.
pub fn note(
    conn: &Connection,
    message: &str,
    project: Option<&str>,
    category: Category,
) -> Result<()> {
    let id = db::insert_annotation(conn, project, category, message)?;
    let scope = project.unwrap_or("all projects");
    eprintln!("[devmem] noted #{id} ({category}, {scope}): {message}");
    Ok(())
}

/// `devmem prune`: deletes old raw events and compacts the database.
pub fn prune(conn: &Connection, older_than_days: u32) -> Result<()> {
    let n = db::prune_events(conn, older_than_days)?;
    eprintln!("[devmem] pruned {n} raw events older than {older_than_days} days");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analytics::tests::{SEC, api, decision, prompt, store_logs, tool};
    use crate::db::tests::{sample_run, temp_db};
    use crate::db::{Agent, NewRun};

    #[test]
    fn report_renders_all_sections() {
        let (_dir, mut conn) = temp_db();
        let now = Utc::now();
        db::insert_run(
            &conn,
            &NewRun {
                branch: Some("feat/oauth"),
                ..sample_run("r1")
            },
        )
        .unwrap();
        conn.execute(
            "UPDATE runs SET started_at = ?1, lines_added = 42",
            [db::to_sqlite_ts(now - Duration::hours(2))],
        )
        .unwrap();
        let t = (now - Duration::hours(2)).timestamp() * SEC;
        store_logs(
            &mut conn,
            "r1",
            Agent::Claude,
            vec![
                prompt("s", t),
                api("s", t + SEC, "0.20", "100", "300"),
                tool("s", t + 2 * SEC, "Bash", false),
                tool("s", t + 3 * SEC, "Bash", false),
                tool("s", t + 4 * SEC, "Bash", false),
                decision("s", t + 5 * SEC, "user_reject"),
                decision("s", t + 6 * SEC, "user_reject"),
            ],
        );
        db::insert_annotation(&conn, Some("devmem"), Category::Rules, "test-first rule").unwrap();

        let ds = Dataset::load(
            &conn,
            now - Duration::days(7),
            now + Duration::minutes(1),
            None,
        )
        .unwrap();
        let md = render(&ds, &Kpis::default(), 7);
        assert!(md.starts_with("# devmem Weekly Report ("), "{md}");
        assert!(md.contains("- Runs: 1 (claude: 1) | Sessions: 1"), "{md}");
        assert!(
            md.contains("- Total Cost: $0.20 | Avg Cost/Session: $0.20"),
            "{md}"
        );
        assert!(md.contains("- Cache Hit Rate: 75.0%\n"), "{md}");
        assert!(
            md.contains("- Struggle Rate: 100.0% (1/1 sessions)"),
            "{md}"
        );
        assert!(
            md.contains("devmem (feat/oauth) | 1 turns · $0.20 · Reasons: tool_error_loop(Bash x3), user_reject(2)"),
            "{md}"
        );
        assert!(
            md.contains("- Turn 1-5:   $0.20/turn | Error 100.0%"),
            "{md}"
        );
        assert!(md.contains("- Bash: 3 calls (error 100.0%)"), "{md}");
        assert!(md.contains("(rules) test-first rule"), "{md}");
        assert!(
            md.contains("not enough sessions (1 before / 0 after)"),
            "{md}"
        );
    }

    #[test]
    fn empty_report_has_placeholders() {
        let (_dir, conn) = temp_db();
        let now = Utc::now();
        let ds = Dataset::load(&conn, now - Duration::days(3), now, Some("x")).unwrap();
        let md = render(&ds, &Kpis::default(), 3);
        assert!(md.starts_with("# devmem Report (3 days)"));
        assert!(md.contains("Project: x"));
        assert!(md.contains("- Runs: 0 | Sessions: 0"));
        assert!(md.contains("- Total Cost: — | Avg Cost/Session: —"));
        assert!(md.contains("- (no data)"));
    }
}
