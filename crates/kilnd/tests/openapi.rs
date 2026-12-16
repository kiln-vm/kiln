//! Keeps `api/openapi.json` in step with the code.
//!
//! The web UI's TypeScript types are generated from that file, so a change to
//! the API that is not reflected there would silently drift. Regenerate with:
//!
//!     KILN_UPDATE_OPENAPI=1 cargo test -p kilnd --test openapi

use std::path::PathBuf;

use utoipa::OpenApi;

#[test]
fn committed_openapi_matches_the_code() {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../api/openapi.json");
    let generated = kilnd::api::ApiDoc::openapi().to_pretty_json().unwrap() + "\n";

    if std::env::var_os("KILN_UPDATE_OPENAPI").is_some() {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, &generated).unwrap();
        return;
    }
    let committed = std::fs::read_to_string(&path).unwrap_or_default();
    assert!(
        committed == generated,
        "api/openapi.json is out of date; run: KILN_UPDATE_OPENAPI=1 cargo test -p kilnd --test openapi"
    );
}
