//! Keeps `api/openapi.json` in step with the code.
//!
//! The web UI's TypeScript types are generated from that file, so an API
//! change that is not reflected there would drift silently. Regenerate with
//! `cargo xtask codegen`.

use std::path::PathBuf;

#[test]
fn committed_openapi_matches_the_code() {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../api/openapi.json");
    let committed = std::fs::read_to_string(&path).unwrap_or_default();
    assert!(
        committed == kilnd::api::openapi_json(),
        "api/openapi.json is out of date; run `cargo xtask codegen`"
    );
}
