//! Project tasks: `cargo xtask <task>`.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::{Parser, Subcommand};

mod ts;

#[derive(Parser)]
#[command(name = "cargo xtask")]
struct Args {
    #[command(subcommand)]
    task: Task,
}

#[derive(Subcommand)]
enum Task {
    /// Regenerate files derived from the code: api/openapi.json, the plugin
    /// protocol schemas (api/plugin-*.schema.json), the plugin examples, and
    /// the web UI's TypeScript types (web/src/lib/api/types.ts).
    Codegen {
        /// Only report files that are out of date; change nothing.
        #[arg(long)]
        check: bool,
    },
}

/// One generated file: its path under the repository root and its content.
struct Output {
    path: String,
    content: String,
}

fn outputs() -> Vec<Output> {
    use kiln_plan::{PLAN_VERSION, SchemaSide, plugin_json_schema};
    let openapi = kilnd::api::openapi_json();
    let types = ts::generate(&openapi).expect("api/openapi.json translates to TypeScript");
    vec![
        Output {
            path: "api/openapi.json".into(),
            content: openapi,
        },
        Output {
            path: "web/src/lib/api/types.ts".into(),
            content: types,
        },
        Output {
            path: format!("api/plugin-input.v{PLAN_VERSION}.schema.json"),
            content: plugin_json_schema(SchemaSide::Input),
        },
        Output {
            path: format!("api/plugin-output.v{PLAN_VERSION}.schema.json"),
            content: plugin_json_schema(SchemaSide::Output),
        },
    ]
    .into_iter()
    .chain(plugin_examples())
    .collect()
}

/// docs/plugin-examples/{input,output}.json: what the asset-tag plugin
/// reads and writes for the example VM, made by actually running it
/// (needs python3).
fn plugin_examples() -> Vec<Output> {
    use kiln_plugin::{Fixture, Plugin, Sandbox, Trust};
    let root = repo_root();
    let plugin = Plugin::open(&root.join("plugins/asset-tag"), Trust::Development)
        .expect("plugins/asset-tag");
    let fixture = Fixture::load(&root.join("docs/plugin-examples")).expect("docs/plugin-examples");
    let input = fixture.input(&plugin);
    let (output, _) = plugin
        .exec(&input, &Sandbox::default())
        .expect("asset-tag runs on the example (is python3 installed?)");
    vec![
        Output {
            path: "docs/plugin-examples/input.json".into(),
            content: pretty(&input),
        },
        Output {
            path: "docs/plugin-examples/output.json".into(),
            content: pretty(&output),
        },
    ]
}

fn pretty<T: serde::Serialize>(v: &T) -> String {
    serde_json::to_string_pretty(v).expect("serializable") + "\n"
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
        let path = root.join(&out.path);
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
