//! Project tasks: `cargo xtask <task>`.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(name = "cargo xtask")]
struct Args {
    #[command(subcommand)]
    task: Task,
}

#[derive(Subcommand)]
enum Task {
    /// Regenerate files derived from the code: api/openapi.json, and later
    /// the web UI's TypeScript types (web/src/lib/api/).
    Codegen {
        /// Only report files that are out of date; change nothing.
        #[arg(long)]
        check: bool,
    },
}

/// One generated file: its path under the repository root and its content.
struct Output {
    path: &'static str,
    content: String,
}

fn outputs() -> Vec<Output> {
    vec![Output {
        path: "api/openapi.json",
        content: kilnd::api::openapi_json(),
    }]
}

fn repo_root() -> PathBuf {
    // crates/xtask -> repository root
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .expect("crates/xtask sits two levels below the root")
        .to_path_buf()
}

fn codegen(check: bool) -> anyhow::Result<bool> {
    let root = repo_root();
    let mut stale = false;
    for out in outputs() {
        let path = root.join(out.path);
        let current = std::fs::read_to_string(&path).unwrap_or_default();
        if current == out.content {
            println!("unchanged  {}", out.path);
            continue;
        }
        stale = true;
        if check {
            println!("stale      {}", out.path);
        } else {
            if let Some(dir) = path.parent() {
                std::fs::create_dir_all(dir)?;
            }
            std::fs::write(&path, &out.content)?;
            println!("updated    {}", out.path);
        }
    }
    if !root.join("web/package.json").exists() {
        println!("skipped    web/src/lib/api/ (no web/ project yet)");
    }
    Ok(!(check && stale))
}

fn main() -> ExitCode {
    let args = Args::parse();
    let result = match args.task {
        Task::Codegen { check } => codegen(check),
    };
    match result {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => {
            eprintln!("generated files are out of date; run `cargo xtask codegen`");
            ExitCode::FAILURE
        }
        Err(e) => {
            eprintln!("xtask: {e:#}");
            ExitCode::FAILURE
        }
    }
}
