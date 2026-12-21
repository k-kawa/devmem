//! Text-mode subcommands: `devmem note` and `devmem prune`.

use anyhow::Result;
use rusqlite::Connection;

use crate::db::{self, Category};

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
