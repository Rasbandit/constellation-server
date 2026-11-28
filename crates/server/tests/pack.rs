//! A world package over HTTP to the real server binary (design doc 19): an example world
//! packed by `rando pack`, uploaded, and checked and rebuilt in the server's capped child job
//! (`prlimit`, no bubblewrap), so it runs in CI's required job. The rest of the path (a room
//! from the package, generation, a client playing one check) needs a player file, whose upload
//! runs the sandboxed sidecar: that scenario is in `tests/worlds.rs` (`sandbox-tests`).
#![allow(
    unused_crate_dependencies,
    reason = "an integration test sees every dependency of the server package"
)]

use e2e::Server;
use serde_json::Value;
use std::path::{Path, PathBuf};

const BIN: &str = env!("CARGO_BIN_EXE_constellation-server");

/// A data folder, a rooms folder and the fake checkout the server's start needs (the legacy
/// path is never used here).
fn setup(name: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!("pack-it-{name}-{}", std::process::id()));
    drop(std::fs::remove_dir_all(&root));
    for d in ["rooms", "tools/fake", "ap/custom_worlds", "ap/worlds/generic"] {
        std::fs::create_dir_all(root.join(d)).unwrap();
    }
    std::fs::write(root.join("ap/worlds/__init__.py"), "").unwrap();
    std::fs::write(root.join("tools/fake/ap_gen.py"), "").unwrap();
    root
}

async fn call(server: &Server, method: &str, path: &str, body: &[u8]) -> (u16, Value) {
    let cookie = e2e::session(server.addr).await;
    e2e::request(&server.addr.to_string(), method, path, Some(&cookie), body).await
}

#[tokio::test]
async fn a_packed_world_uploads_over_http_and_is_published_once() {
    let root = setup("play");
    let p = |s: &str| root.join(s).display().to_string();
    let env = [
        ("CONSTELLATION_AP_DIR", p("ap")),
        ("CONSTELLATION_AP_PYTHON", "/usr/bin/python3".to_owned()),
        ("CONSTELLATION_AP_GEN_SCRIPT", p("tools/fake/ap_gen.py")),
    ];
    let env: Vec<(&str, &str)> = env.iter().map(|(k, v)| (*k, v.as_str())).collect();
    let data = p("data");
    let server =
        Server::start_rooms(Path::new(BIN), &root.join("rooms"), &["--data-dir", &data], &env)
            .unwrap();

    // `rando pack`, then the upload.
    let (package, _) = e2e::tidewell_package("e2e", "Ann").unwrap();
    let (st, published) = call(&server, "PUT", "/api/packages", &package).await;
    assert_eq!(st, 201, "{published}\n{:#?}", server.log());
    assert_eq!(published["name"], "tidewell_isle");
    // The same package again is a retry; a different body is refused before any rebuild.
    assert_eq!(call(&server, "PUT", "/api/packages", &package).await.0, 200);
    let (st, why) = call(&server, "PUT", "/api/packages", b"not a zip").await;
    assert_eq!(st, 422, "{why}");
    let edited = e2e::tidewell_package_with("e2e-b", "Ann", &|d| {
        let t = std::fs::read_to_string(d.join("rando.toml")).unwrap();
        std::fs::write(d.join("rando.toml"), t.replace("the minimal", "a minimal")).unwrap();
    });
    let (st, why) = call(&server, "PUT", "/api/packages", &edited.unwrap().0).await;
    assert_eq!(st, 409, "{why}");

    drop(std::fs::remove_dir_all(&root));
}
