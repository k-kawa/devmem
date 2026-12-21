//! devmem: measure how efficiently you use coding agents and improve your
//! rules, workflow and tool choices from the data. See docs/spec.md.

mod analytics;
mod db;
mod otel;
mod report;
mod runner;

use std::process::ExitCode;

use anyhow::{Result, bail};
use clap::{Parser, Subcommand, ValueEnum};

use db::{Category, Mode};

#[derive(Debug, Parser)]
#[command(version, about, long_about = None)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Launch an agent CLI transparently while recording its OpenTelemetry
    Run {
        agent: RunAgent,
        /// Main work mode (default: edit, or plan when nothing changed)
        #[arg(long, value_enum)]
        mode: Option<Mode>,
        /// Free-form task memo
        #[arg(long)]
        title: Option<String>,
        /// Arguments passed to the agent as-is (after `--`)
        #[arg(last = true, allow_hyphen_values = true)]
        agent_args: Vec<String>,
    },
    /// Record a change to how you work (shown as a marker on the dashboard)
    Note {
        message: String,
        /// Project the change applies to (omit for a global change)
        #[arg(long)]
        project: Option<String>,
        #[arg(long, value_enum, default_value_t = Category::Workflow)]
        category: Category,
    },
    /// Serve the local web dashboard
    Stats {
        #[arg(long, default_value_t = 8787)]
        port: u16,
        /// Open the dashboard in a browser
        #[arg(long)]
        open: bool,
    },
    /// Print a short Markdown report for retrospectives
    Report {
        #[arg(long, default_value_t = 7)]
        days: u32,
        #[arg(long)]
        project: Option<String>,
    },
    /// Delete raw OpenTelemetry events older than the given number of days
    Prune {
        #[arg(long, value_name = "DAYS")]
        older_than: u32,
    },
}

/// Agents `devmem run` can launch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
enum RunAgent {
    Claude,
    Codex,
}

fn main() -> ExitCode {
    match run(Cli::parse()) {
        Ok(code) => code,
        Err(err) => {
            eprintln!("[devmem] error: {err:#}");
            ExitCode::FAILURE
        }
    }
}

fn run(cli: Cli) -> Result<ExitCode> {
    match cli.command {
        Command::Note {
            message,
            project,
            category,
        } => {
            let conn = db::open_default()?;
            report::note(&conn, &message, project.as_deref(), category)?;
        }
        Command::Prune { older_than } => {
            let conn = db::open_default()?;
            report::prune(&conn, older_than)?;
        }
        Command::Run {
            agent,
            mode,
            title,
            agent_args,
        } => {
            return runner::run(runner::RunOptions {
                agent: match agent {
                    RunAgent::Claude => db::Agent::Claude,
                    RunAgent::Codex => db::Agent::Codex,
                },
                mode,
                title,
                agent_args,
            });
        }
        Command::Report { days, project } => {
            let conn = db::open_default()?;
            report::report(&conn, days, project.as_deref())?;
        }
        Command::Stats { .. } => {
            bail!("not implemented yet")
        }
    }
    Ok(ExitCode::SUCCESS)
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    #[test]
    fn cli_is_well_formed() {
        Cli::command().debug_assert();
    }

    #[test]
    fn run_passes_agent_args_through() {
        let cli = Cli::parse_from([
            "devmem", "run", "claude", "--mode", "plan", "--", "-p", "--model", "opus",
        ]);
        let Command::Run {
            agent,
            mode,
            agent_args,
            ..
        } = cli.command
        else {
            panic!("expected run");
        };
        assert_eq!(agent, RunAgent::Claude);
        assert_eq!(mode, Some(Mode::Plan));
        assert_eq!(agent_args, ["-p", "--model", "opus"]);
    }

    #[test]
    fn note_defaults_to_workflow_category() {
        let cli = Cli::parse_from(["devmem", "note", "add test-first rule"]);
        let Command::Note {
            category, project, ..
        } = cli.command
        else {
            panic!("expected note");
        };
        assert_eq!(category, Category::Workflow);
        assert!(project.is_none());
    }

    #[test]
    fn rejects_unknown_agent() {
        assert!(Cli::try_parse_from(["devmem", "run", "gemini"]).is_err());
    }
}
