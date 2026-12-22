//! Builds the dashboard (web/, React + TypeScript via Vite) into a single
//! HTML file under OUT_DIR, which src/stats.rs embeds with `include_str!`.
//!
//! Requires Node.js and npm at build time only. Set DEVMEM_SKIP_WEB_BUILD=1 to
//! skip the frontend (a placeholder page is embedded instead), e.g. for quick
//! Rust-only iterations or environments without Node.js.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

const SKIP_ENV: &str = "DEVMEM_SKIP_WEB_BUILD";

const WATCHED: &[&str] = &[
    "web/src",
    "web/index.html",
    "web/package.json",
    "web/package-lock.json",
    "web/vite.config.ts",
    "web/tsconfig.json",
];

const PLACEHOLDER: &str = r#"<!doctype html>
<html lang="en"><head><meta charset="utf-8"><title>devmem</title></head>
<body style="font-family: system-ui, sans-serif; padding: 24px">
<p>This devmem binary was built without the dashboard (DEVMEM_SKIP_WEB_BUILD).
The JSON API under /api/ is still available.</p>
</body></html>
"#;

fn main() {
    println!("cargo:rerun-if-env-changed={SKIP_ENV}");
    for path in WATCHED {
        println!("cargo:rerun-if-changed={path}");
    }

    let out = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR is set by cargo")).join("web");
    fs::create_dir_all(&out).expect("create OUT_DIR/web");

    if env::var_os(SKIP_ENV).is_some_and(|v| !v.is_empty() && v != "0") {
        fs::write(out.join("index.html"), PLACEHOLDER).expect("write placeholder");
        return;
    }

    let web =
        PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR")).join("web");
    if needs_install(&web) {
        npm(&web, &["ci", "--no-audit", "--no-fund"], &out);
    }
    npm(&web, &["run", "build"], &out);

    if !out.join("index.html").is_file() {
        panic!(
            "web build did not produce {}",
            out.join("index.html").display()
        );
    }
}

/// `npm ci` when node_modules is missing or older than the lockfile.
fn needs_install(web: &Path) -> bool {
    let modified = |p: &Path| fs::metadata(p).and_then(|m| m.modified()).ok();
    match (
        modified(&web.join("node_modules/.package-lock.json")),
        modified(&web.join("package-lock.json")),
    ) {
        (Some(installed), Some(lock)) => installed < lock,
        _ => true,
    }
}

fn npm(web: &Path, args: &[&str], out: &Path) {
    let program = if cfg!(windows) { "npm.cmd" } else { "npm" };
    let status = Command::new(program)
        .args(args)
        .current_dir(web)
        .env("DEVMEM_WEB_OUT", out)
        .status()
        .unwrap_or_else(|e| {
            panic!(
                "failed to run `{program} {}` ({e}). Install Node.js 20.19+ or 22.12+ and npm, \
                 or set {SKIP_ENV}=1 to build without the dashboard.",
                args.join(" ")
            )
        });
    if !status.success() {
        panic!(
            "`{program} {}` failed in {} ({status})",
            args.join(" "),
            web.display()
        );
    }
}
