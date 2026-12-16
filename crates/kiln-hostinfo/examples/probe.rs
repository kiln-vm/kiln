//! Prints this host's probe as JSON: `cargo run -p kiln-hostinfo --example probe [root]`.

fn main() {
    let root = std::env::args().nth(1).unwrap_or_else(|| "/".into());
    let info = kiln_hostinfo::probe(std::path::Path::new(&root));
    println!(
        "{}",
        serde_json::to_string_pretty(&info).expect("serializes")
    );
}
