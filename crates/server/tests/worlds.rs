//! The upload and generation API end to end: the real server binary with `--data-dir`, the real
//! bubblewrap sandbox, and a fake sidecar (`fake_ap_gen.py`) in place of Archipelago. Needs
//! `bwrap` and `python3` on the machine: `cargo test -p server --features sandbox-tests --test
//! worlds` (`just test-sandbox`). Without them it fails, it never skips.
#![allow(
    unused_crate_dependencies,
    reason = "an integration test sees every dependency of the server package"
)]

use e2e::Server;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const BIN: &str = env!("CARGO_BIN_EXE_constellation-server");
/// A value in the server's environment that the sandbox must never show the sidecar. It is a
/// variable of no meaning to the server, so it changes nothing about the rooms (a room password
/// would).
const SECRET: &str = "test-room-password-test-room-pw";

/// The seed name of every world the fake sidecar generates.
const GENERATED: &str = "generated-seed";

/// A fresh folder with the data dir, a fake checkout and the fake sidecar's tools folder.
struct Setup {
    root: PathBuf,
}

impl Setup {
    fn new(name: &str) -> Self {
        let bwrap = std::process::Command::new("bwrap").arg("--version").output();
        assert!(
            bwrap.is_ok_and(|o| o.status.success()),
            "the sandbox-tests feature needs bwrap (bubblewrap) on PATH"
        );
        let root = std::env::temp_dir().join(format!("worlds-it-{name}-{}", std::process::id()));
        drop(std::fs::remove_dir_all(&root));
        let tools = root.join("tools/fake");
        for d in ["tools/fake", "ap/custom_worlds", "ap/worlds/generic", "ap/worlds/alttp"] {
            std::fs::create_dir_all(root.join(d)).unwrap();
        }
        for f in ["ap/worlds/__init__.py", "ap/worlds/AutoWorld.py"] {
            std::fs::write(root.join(f), "").unwrap();
        }
        let here = Path::new(env!("CARGO_MANIFEST_DIR"));
        std::fs::copy(here.join("tests/fake_ap_gen.py"), tools.join("ap_gen.py")).unwrap();
        // Under its own seed name: the server also hosts the fixture (`--bundle`), and a world
        // naming a hosted seed is refused.
        let mut bundle: Value =
            serde_json::from_str(&std::fs::read_to_string(e2e::fixture_path()).unwrap()).unwrap();
        bundle["seed_name"] = json!(GENERATED);
        std::fs::write(tools.join("bundle.json"), bundle.to_string()).unwrap();
        // What the fake sidecar must not see: the probe value (in the server's environment) and
        // host folders.
        let hidden: Vec<String> = ["data", "ap", "tools", ""]
            .iter()
            .map(|p| root.join(p).display().to_string())
            .collect();
        let probe = json!({"value": SECRET, "hidden_paths": hidden});
        std::fs::write(tools.join("probe.json"), probe.to_string()).unwrap();
        Self { root }
    }

    fn env(&self) -> Vec<(String, String)> {
        let p = |s: &str| self.root.join(s).display().to_string();
        vec![
            ("CONSTELLATION_HOST_SECRET_PROBE".into(), SECRET.into()),
            ("CONSTELLATION_AP_DIR".into(), p("ap")),
            ("CONSTELLATION_AP_PYTHON".into(), "/usr/bin/python3".into()),
            ("CONSTELLATION_AP_GEN_SCRIPT".into(), p("tools/fake/ap_gen.py")),
        ]
    }

    fn start(&self) -> Server {
        self.start_with(&[])
    }

    fn start_with(&self, more: &[(&str, &str)]) -> Server {
        let data = self.root.join("data").display().to_string();
        let mut env = self.env();
        env.extend(more.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())));
        let env: Vec<(&str, &str)> = env.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
        Server::start(Path::new(BIN), &["--data-dir", &data], &env).unwrap()
    }
}

/// One HTTP/1.1 request to the server's one port on its own connection; returns the status and the body
/// as JSON (or as a JSON string when it is not JSON).
async fn http(
    server: &Server,
    method: &str,
    path: &str,
    signed_in: bool,
    body: &[u8],
) -> (u16, Value) {
    let cookie = if signed_in { Some(session(server).await) } else { None };
    request(&server.addr.to_string(), method, path, cookie.as_deref(), body).await
}

/// The session cookie of the test's one account on `server`.
async fn session(server: &Server) -> String {
    e2e::session(server.addr).await
}

async fn request(
    addr: &str,
    method: &str,
    path: &str,
    cookie: Option<&str>,
    body: &[u8],
) -> (u16, Value) {
    e2e::request(addr, method, path, cookie, body).await
}

#[tokio::test]
async fn upload_list_generate_poll_and_done() {
    let setup = Setup::new("flow");
    let server = setup.start();
    let t = true;

    let (st, world) =
        http(&server, "PUT", "/api/apworlds?name=My%20World.apworld", t, b"my_world").await;
    assert_eq!(st, 201, "{world}");
    assert_eq!(
        (world["name"].as_str(), world["module"].as_str()),
        (Some("My World.apworld"), Some("my_world"))
    );
    let world_id = world["id"].as_str().unwrap().to_owned();
    // SHA-256 of "my_world", from `printf my_world | sha256sum`.
    assert_eq!(world_id, "8643fb2b4ab1fed653c5bb2e863b847805713116aafb2338f14ad99203edbcfd");
    let (st, again) =
        http(&server, "PUT", "/api/apworlds?name=other.apworld", t, b"my_world").await;
    assert_eq!((st, &again), (200, &world), "a re-upload returns the stored record");

    let (st, alice) =
        http(&server, "PUT", "/api/yamls?name=Majoras%20Mask.yaml", t, b"Alice").await;
    assert_eq!(st, 201, "{alice}");
    assert_eq!(alice["players"], json!([{"name": "Alice", "game": "Fake Game"}]));
    let (st, bob) = http(&server, "PUT", "/api/yamls?name=bob.yaml", t, b"Bob").await;
    assert_eq!(st, 201, "{bob}");

    let (st, list) = http(&server, "GET", "/api/yamls", t, b"").await;
    assert_eq!(st, 200);
    let names: Vec<&str> =
        list.as_array().unwrap().iter().map(|y| y["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["Majoras Mask.yaml", "bob.yaml"]);
    let (_, list) = http(&server, "GET", "/api/apworlds", t, b"").await;
    assert_eq!(list, json!([world]));

    let req = json!({"apworlds": [world_id], "yamls": [alice["id"], bob["id"]]}).to_string();
    let (st, job) = http(&server, "POST", "/api/worlds", t, req.as_bytes()).await;
    assert_eq!(st, 202, "{job}");
    assert_eq!(job["status"], "queued");
    let id = job["id"].as_str().unwrap().to_owned();

    server.wait_for_log("generation done").unwrap();
    let (st, done) = http(&server, "GET", &format!("/api/worlds/{id}"), t, b"").await;
    assert_eq!(st, 200);
    assert_eq!(done["status"], "done", "{done}");
    let fixture = e2e::fixture().unwrap();
    assert_eq!(done["seed_name"], GENERATED);
    assert_eq!(done["slots"], fixture.slots.len());
    // The seed went into the store, made from the sidecar's v1 bundle (its hash says which);
    // no world data is left in the job folder, and the symlink and FIFO the sidecar left in
    // its scratch folder never reached the host.
    assert!(done.get("bundle").is_none(), "{done}");
    let fixture_text = std::fs::read_to_string(setup.root.join("tools/fake/bundle.json")).unwrap();
    let hash: String = seed_bundle::bundle_hash(&fixture_text)
        .unwrap()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    assert_eq!(done["bundle_hash"], hash);
    // Decoded from the store, it is the sidecar's v1 bundle.
    let (st, back) = http(&server, "GET", &format!("/api/worlds/{id}/bundle"), t, b"").await;
    assert_eq!(st, 200, "{back}");
    let fixture_json: Value = serde_json::from_str(&fixture_text).unwrap();
    assert_eq!(back, fixture_json);
    // The status is in the store (#119), so the job folder, its copies of the inputs, is gone.
    // Its log line says what the folder held: the chosen world by module and both yamls.
    let removed = server.wait_for_log("job folder removed").unwrap();
    assert!(removed.contains(&id) && removed.contains("apworlds/my_world.apworld"), "{removed}");
    let world_dir = setup.root.join("data/worlds").join(&id);
    assert!(!world_dir.exists(), "the job folder is removed when the job ends");
    // What the sandbox showed the sidecar, and what it let it do.
    let g = &done["generation"];
    assert_eq!(g["custom_worlds"], json!(["my_world.apworld"]), "only the chosen world, by module");
    assert_eq!(g["core_worlds"], json!(["AutoWorld.py", "__init__.py", "generic"]));
    assert_eq!(g["yamls"], 2);
    assert_eq!(g["interfaces"], json!(["lo"]), "a network namespace of its own");
    assert_eq!((&g["env_has_canary"], &g["pid1_env_has_canary"]), (&json!(false), &json!(false)));
    assert_eq!(g["visible"], json!([]), "host folders are invisible");
    for w in ["write_root", "write_dev", "write_ap", "write_tools", "write_tmp_over_cap"] {
        assert_eq!(g[w], "refused", "{w}");
    }
    assert_ne!(g["nested_userns_exit"], 0, "no user namespaces inside");
    assert!(g["forks_of_100"].as_u64().unwrap() < 64, "{}", g["forks_of_100"]);
    assert!(g["memfds_of_300"].as_u64().unwrap() < 256, "{}", g["memfds_of_300"]);
    // The sidecar's spoofed `id` and `name` never replaced the server's.
    assert_eq!(world["id"].as_str(), Some(world_id.as_str()));
    drop(server.stop());

    // With no database the store is in memory, so a new server process has no such world, as
    // it has no rooms; on Postgres a status survives (`worlds::tests::pg` in the server).
    let server = setup.start();
    let (st, _) = http(&server, "GET", &format!("/api/worlds/{id}"), t, b"").await;
    assert_eq!(st, 404);
}

#[tokio::test]
async fn with_a_rooms_folder_a_finished_world_becomes_a_room_reached_by_its_key() {
    let setup = Setup::new("to-room");
    let rooms = setup.root.join("rooms");
    std::fs::create_dir_all(&rooms).unwrap();
    // A second room, so a connection must name its key to reach the generated one.
    let mut other: Value =
        serde_json::from_str(&std::fs::read_to_string(e2e::fixture_path()).unwrap()).unwrap();
    other["seed_name"] = json!("other-room");
    std::fs::write(rooms.join("other.json"), other.to_string()).unwrap();
    let data = setup.root.join("data").display().to_string();
    let mut env = setup.env();
    env.push(("CONSTELLATION_ROOMS_SCAN_MS".into(), "50".into()));
    let env: Vec<(&str, &str)> = env.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    let server = Server::start_rooms(Path::new(BIN), &rooms, &["--data-dir", &data], &env).unwrap();

    let id = generate_one(&server, b"Alice").await;
    server.wait_for_log("generation done").unwrap();
    // The world became a room through the store: nothing was written to the rooms folder.
    let left: Vec<_> = std::fs::read_dir(&rooms).unwrap().filter_map(Result::ok).collect();
    assert_eq!(left.len(), 1, "only the other room's bundle");

    let ready = server.wait_for_log(&format!("seed=\"{GENERATED}\"")).unwrap();
    let key = ready.split("key=").nth(1).unwrap().split_whitespace().next().unwrap().to_owned();
    let st = status(&server, &id).await;
    assert_eq!(st["status"], "done", "{st}");
    assert_eq!(st["room_key"], key.as_str(), "{st}");
    let port = server.addr.port();
    assert_eq!(st["address"], format!("localhost:{port}/{key}"), "{st}");

    let url = format!("ws://{}", st["address"].as_str().unwrap());
    let (_, connected, _) = e2e::join_via(server.addr, &url, "Alice").await.unwrap();
    assert_eq!(connected["cmd"], "Connected", "{connected}");
}

/// The game `e2e::connect_packet` asks for.
const GAME: &str = "Archipela-Go 2: Electric Boogaloo";

/// A manifest world through the web API: the manifest and JSON player files are uploaded, the
/// engine generates the seed (no sidecar runs), and a client joins the hosted room.
#[tokio::test]
async fn a_manifest_world_uploaded_over_http_becomes_a_room_a_client_joins() {
    let setup = Setup::new("manifest");
    let rooms = setup.root.join("rooms");
    std::fs::create_dir_all(&rooms).unwrap();
    let data = setup.root.join("data").display().to_string();
    let env = setup.env();
    let env: Vec<(&str, &str)> = env.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    let server = Server::start_rooms(Path::new(BIN), &rooms, &["--data-dir", &data], &env).unwrap();
    let t = true;
    let doc: Value =
        serde_json::from_str(include_str!("../../data-fill/tests/fixtures/room_world.json"))
            .unwrap();
    let mut manifest = doc["manifest"].clone();
    manifest["game"] = json!(GAME);
    manifest["version"] = json!("1");
    let (st, m) =
        http(&server, "PUT", "/api/manifests?name=m.json", t, manifest.to_string().as_bytes())
            .await;
    assert_eq!(st, 201, "{m}");
    let (st, listed) = http(&server, "GET", "/api/manifests?limit=10", t, b"").await;
    assert_eq!((st, &listed["items"][0]["id"], &listed["next"]), (200, &m["id"], &Value::Null));
    let mut yamls = Vec::new();
    for (k, name) in ["Ann", "Bo"].into_iter().enumerate() {
        let mut player = doc["instances"][k].clone();
        player["name"] = json!(name);
        player["game"] = json!(GAME);
        let (st, y) = http(
            &server,
            "PUT",
            &format!("/api/yamls?name={name}.yaml"),
            t,
            player.to_string().as_bytes(),
        )
        .await;
        assert_eq!(st, 201, "{y}");
        yamls.push(y["id"].clone());
    }
    let req = json!({"manifest": m["id"], "yamls": yamls}).to_string();
    let (st, job) = http(&server, "POST", "/api/worlds", t, req.as_bytes()).await;
    assert_eq!(st, 202, "{job}");
    server.wait_for_log("generation done").unwrap();
    let st = status(&server, job["id"].as_str().unwrap()).await;
    assert_eq!(
        (st["status"].as_str(), st["engine"].as_str()),
        (Some("done"), Some("data-only")),
        "{st}"
    );
    let url = format!("ws://{}", st["address"].as_str().unwrap());
    let (_, connected, _) = e2e::join_via(server.addr, &url, "Bo").await.unwrap();
    assert_eq!(connected["cmd"], "Connected", "{connected}");
}

/// The author-to-seed path end to end (design doc 19): the example world Tidewell packed by
/// `rando pack`, uploaded over HTTP, checked and rebuilt by the server, a room made from its
/// name and version, its seed generated by the data-only engine, and a client that joins,
/// sends one check and receives the item placed there.
#[tokio::test]
async fn a_packed_world_uploads_generates_and_plays_one_check() {
    let setup = Setup::new("package");
    let rooms = setup.root.join("rooms");
    std::fs::create_dir_all(&rooms).unwrap();
    let data = setup.root.join("data").display().to_string();
    let env = setup.env();
    let env: Vec<(&str, &str)> = env.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    let server = Server::start_rooms(Path::new(BIN), &rooms, &["--data-dir", &data], &env).unwrap();
    let t = true;
    let (package, player) = e2e::tidewell_package("worlds-it", "Ann").unwrap();
    let (st, published) = http(&server, "PUT", "/api/packages", t, &package).await;
    assert_eq!(st, 201, "{published}");
    let (st, y) =
        http(&server, "PUT", "/api/yamls?name=Ann.json", t, player.to_string().as_bytes()).await;
    assert_eq!(st, 201, "{y}");
    let req = json!({"package": "tidewell_isle", "version": "1.0.0", "yamls": [y["id"]]});
    let (st, job) = http(&server, "POST", "/api/worlds", t, req.to_string().as_bytes()).await;
    assert_eq!(st, 202, "{job}");
    server.wait_for_log("generation done").unwrap();
    let st = status(&server, job["id"].as_str().unwrap()).await;
    assert_eq!(st["status"], "done", "{st}");
    assert_eq!(st["manifest"], published["manifest"]);
    // A solo seed: every item is the player's own, and items_handling 7 sends those back.
    let url = format!("ws://{}", st["address"].as_str().unwrap());
    let mut c = e2e::Client::connect_via(server.addr, &url).await.unwrap();
    c.next_cmd("RoomInfo").await.unwrap();
    let mut hello = e2e::connect_packet("Ann", None);
    hello[0]["game"] = player["game"].clone();
    c.send(&hello).await.unwrap();
    let (connected, _) = c.next_cmd("Connected").await.unwrap();
    let location = connected["missing_locations"][0].as_i64().expect("a location to check");
    c.check(&[location]).await.unwrap();
    loop {
        let (got, _) = c.next_cmd("ReceivedItems").await.unwrap();
        let items = got["items"].as_array().unwrap();
        if let Some(item) = items.iter().find(|i| i["location"] == location) {
            assert_eq!(item["player"], connected["slot"], "{item}");
            break;
        }
    }
}

/// Start a server with a rooms folder and generate one world (the fixture); returns the server,
/// the world id and its status once the server hosts it as a room.
async fn hosted_world(setup: &Setup) -> (Server, String, Value) {
    let rooms = setup.root.join("rooms");
    std::fs::create_dir_all(&rooms).unwrap();
    let data = setup.root.join("data").display().to_string();
    let mut env = setup.env();
    env.push(("CONSTELLATION_ROOMS_SCAN_MS".into(), "50".into()));
    let env: Vec<(&str, &str)> = env.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    let server = Server::start_rooms(Path::new(BIN), &rooms, &["--data-dir", &data], &env).unwrap();
    let id = generate_one(&server, b"Alice").await;
    // The room is listed before the job writes its status, so wait for both signals.
    server.wait_for_log("room ready").unwrap();
    server.wait_for_log("generation done").unwrap();
    let st = status(&server, &id).await;
    assert!(st["room_key"].is_string(), "{st}");
    (server, id, st)
}

/// Read a streaming HTTP response until `want` appears in it; everything read so far.
async fn read_until(s: &mut tokio::net::TcpStream, want: &str) -> String {
    let mut got = Vec::new();
    let read = async {
        while !String::from_utf8_lossy(&got).contains(want) {
            let mut buf = [0_u8; 4096];
            let n = s.read(&mut buf).await.unwrap();
            assert_ne!(n, 0, "the stream ended before {want:?}: {}", String::from_utf8_lossy(&got));
            got.extend_from_slice(&buf[..n]);
        }
    };
    tokio::time::timeout(std::time::Duration::from_secs(10), read)
        .await
        .unwrap_or_else(|_| panic!("no {want:?} in {}", String::from_utf8_lossy(&got)));
    String::from_utf8_lossy(&got).into_owned()
}

/// Read SSE `data:` lines until one parses to an event `pick` accepts.
async fn next_event(s: &mut tokio::net::TcpStream, pick: impl Fn(&Value) -> bool) -> Value {
    let mut got = String::new();
    let read = async {
        loop {
            let found = got
                .lines()
                .filter_map(|l| serde_json::from_str::<Value>(l.strip_prefix("data: ")?).ok())
                .find(|e| pick(e));
            if let Some(e) = found {
                return e;
            }
            let mut buf = [0_u8; 4096];
            let n = s.read(&mut buf).await.unwrap();
            assert_ne!(n, 0, "the stream ended: {got}");
            got.push_str(&String::from_utf8_lossy(&buf[..n]));
        }
    };
    tokio::time::timeout(std::time::Duration::from_secs(10), read)
        .await
        .unwrap_or_else(|_| panic!("no such event in {got}"))
}

#[tokio::test]
async fn a_hosted_rooms_view_shows_real_sessions_and_streams_its_events() {
    let setup = Setup::new("room-view");
    let (server, id, st) = hosted_world(&setup).await;
    let fixture = e2e::fixture().unwrap();
    let view = async |server: &Server| {
        http(server, "GET", &format!("/api/worlds/{id}/room"), true, b"").await
    };
    let (code, room) = view(&server).await;
    assert_eq!(code, 200, "{room}");
    assert_eq!((&room["seed"], &room["room_key"]), (&json!(GENERATED), &st["room_key"]));
    assert_eq!(room["address"], st["address"]);
    let opts = &fixture.server_options;
    assert_eq!(room["options"]["password"], opts.password.is_some(), "a flag, never the password");
    assert_eq!(room["options"]["hint_cost"], opts.hint_cost);
    let slots = room["slots"].as_array().unwrap();
    assert_eq!(slots.len(), fixture.slots.len());
    let (alice, bob) = (&slots[0], &slots[1]);
    assert_eq!(
        (&alice["name"], &alice["connected"], &alice["checked"]),
        (&json!("Alice"), &json!(false), &json!(0))
    );
    assert_eq!(alice["locations"], fixture.slots[0].locations.len());
    assert_eq!((&bob["items_received"], &bob["goal"]), (&json!(0), &json!(false)));

    // The event stream, on its own connection, before anything happens.
    let addr = server.addr.to_string();
    let mut sse = tokio::net::TcpStream::connect(&addr).await.unwrap();
    let cookie = session(&server).await;
    let head = format!(
        "GET /api/worlds/{id}/room/events HTTP/1.1\r\nHost: {addr}\r\nCookie: {cookie}\r\n\r\n"
    );
    sse.write_all(head.as_bytes()).await.unwrap();
    let opened = read_until(&mut sse, "\r\n\r\n").await;
    assert!(opened.starts_with("HTTP/1.1 200"), "{opened}");
    assert!(opened.contains("text/event-stream"), "{opened}");

    let url = format!("ws://{}", st["address"].as_str().unwrap());
    let (mut alice_ws, _, _) = e2e::join_via(server.addr, &url, "Alice").await.unwrap();
    next_event(&mut sse, |e| e["kind"] == "join" && e["slot"] == 1).await;
    let (_, room) = view(&server).await;
    assert_eq!(room["slots"][0]["connected"], true, "a real session: {room}");
    assert_eq!(room["slots"][1]["connected"], false, "{room}");

    let (loc, item, _) = e2e::locations_for(1, 2).unwrap()[0];
    alice_ws.check(&[loc]).await.unwrap();
    let ev = next_event(&mut sse, |e| e["kind"] == "item").await;
    assert_eq!(
        (&ev["from"], &ev["to"], &ev["location"], &ev["item"]),
        (&json!(1), &json!(2), &json!(loc), &json!(item))
    );
    assert!(ev["item_name"].is_string() && ev["location_name"].is_string(), "{ev}");
    assert_eq!((&ev["from_name"], &ev["to_name"]), (&json!("Alice"), &json!("Bob")));
    let (_, room) = view(&server).await;
    assert_eq!(
        (&room["slots"][0]["checked"], &room["slots"][1]["items_received"]),
        (&json!(1), &json!(1))
    );

    drop(alice_ws);
    next_event(&mut sse, |e| e["kind"] == "leave" && e["slot"] == 1).await;
    let (_, room) = view(&server).await;
    assert_eq!(room["slots"][0]["connected"], false, "{room}");
}

#[tokio::test]
async fn a_second_world_with_a_hosted_seed_fails_instead_of_sharing_its_room() {
    let setup = Setup::new("same-seed");
    let (server, first, st) = hosted_world(&setup).await;
    // The fake sidecar always prints the fixture, so the second world has the same seed name.
    let second = generate_one(&server, b"Bob").await;
    server.wait_for_log(&format!("world={second}")).unwrap();
    server.wait_for_log("generation failed").unwrap();
    let st2 = status(&server, &second).await;
    assert_eq!(st2["status"], "failed", "{st2}");
    assert!(st2["error"].as_str().unwrap().contains("already hosted"), "{st2}");
    assert!(st2.get("room_key").is_none(), "{st2}");
    let rooms = setup.root.join("rooms");
    assert_eq!(std::fs::read_dir(&rooms).unwrap().count(), 0, "nothing reached the rooms folder");
    assert_eq!(status(&server, &first).await["room_key"], st["room_key"], "the first is untouched");
}

#[tokio::test]
async fn a_world_with_no_running_room_has_no_view() {
    let setup = Setup::new("no-view");
    let server = setup.start();
    let id = generate_one(&server, b"Alice").await;
    server.wait_for_log("generation done").unwrap();
    for path in [format!("/api/worlds/{id}/room"), format!("/api/worlds/{id}/room/events")] {
        let (code, body) = http(&server, "GET", &path, true, b"").await;
        assert_eq!(code, 404, "{path}: {body}");
    }
    let (code, _) = http(&server, "GET", &format!("/api/worlds/{id}/room"), false, b"").await;
    assert_eq!(code, 401, "the view needs a session");
}

#[tokio::test]
async fn without_a_rooms_folder_a_world_status_has_no_room() {
    let setup = Setup::new("no-room");
    let server = setup.start();
    let id = generate_one(&server, b"Alice").await;
    server.wait_for_log("generation done").unwrap();
    let st = status(&server, &id).await;
    assert_eq!(st["status"], "done", "{st}");
    assert!(st.get("room_key").is_none() && st.get("address").is_none(), "{st}");
}

#[tokio::test]
async fn a_generation_past_its_time_limit_is_killed_and_reported_failed() {
    let setup = Setup::new("timeout");
    let server = setup.start_with(&[("CONSTELLATION_GEN_TIMEOUT_MS", "1000")]);
    let t = true;
    let (_, y) = http(&server, "PUT", "/api/yamls?name=slow.yaml", t, b"SLOW").await;
    let req = json!({"apworlds": [], "yamls": [y["id"]]}).to_string();
    let (_, job) = http(&server, "POST", "/api/worlds", t, req.as_bytes()).await;
    server.wait_for_log("generation failed").unwrap();
    let (_, st) =
        http(&server, "GET", &format!("/api/worlds/{}", job["id"].as_str().unwrap()), t, b"").await;
    assert_eq!(st["status"], "failed", "{st}");
    assert!(st["error"].as_str().unwrap().contains("timed out"), "{st}");
    // The sandbox is gone: no process still names the sidecar's folder (only bwrap's command
    // line does). Its inner processes end when its first one does, so this waits on their exit,
    // with a deadline.
    let marker = setup.root.join("tools/fake").display().to_string();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while std::time::Instant::now() < deadline && !processes_naming(&marker).is_empty() {
        tokio::task::yield_now().await;
    }
    assert_eq!(processes_naming(&marker), Vec::<u32>::new());
}

/// Ids of live processes whose command line contains `needle`.
fn processes_naming(needle: &str) -> Vec<u32> {
    std::fs::read_dir("/proc")
        .unwrap()
        .filter_map(Result::ok)
        .filter_map(|e| e.file_name().to_str()?.parse::<u32>().ok())
        .filter(|pid| {
            let cmd = std::fs::read(format!("/proc/{pid}/cmdline")).unwrap_or_default();
            String::from_utf8_lossy(&cmd).contains(needle)
        })
        .collect()
}

async fn generate_one(server: &Server, yaml: &[u8]) -> String {
    let t = true;
    let (st, y) = http(server, "PUT", "/api/yamls?name=y.yaml", t, yaml).await;
    assert!(st == 201 || st == 200, "{y}");
    let req = json!({"apworlds": [], "yamls": [y["id"]]}).to_string();
    let (st, job) = http(server, "POST", "/api/worlds", t, req.as_bytes()).await;
    assert_eq!(st, 202, "{job}");
    job["id"].as_str().unwrap().to_owned()
}

async fn status(server: &Server, id: &str) -> Value {
    http(server, "GET", &format!("/api/worlds/{id}"), true, b"").await.1
}

#[tokio::test]
async fn a_flood_of_output_is_cut_to_its_caps_not_held() {
    let setup = Setup::new("flood");
    let server = setup.start();
    let err = generate_one(&server, b"FLOOD_ERR").await;
    server.wait_for_log("generation failed").unwrap();
    let st = status(&server, &err).await;
    let e = st["error"].as_str().unwrap();
    assert!(e.len() <= 16 * 1024 + 64 && e.contains("THE-END"), "{} bytes", e.len());
    let out = generate_one(&server, b"FLOOD_OUT").await;
    let line = format!("generation failed world={out}");
    server.wait_for_log(&line).unwrap();
    let st = status(&server, &out).await;
    assert!(st["error"].as_str().unwrap().contains("printed more than"), "{st}");
}

#[tokio::test]
async fn a_result_that_is_not_an_object_fails_the_job() {
    let setup = Setup::new("badresult");
    let server = setup.start();
    let id = generate_one(&server, b"BAD_RESULT").await;
    server.wait_for_log(&format!("generation failed world={id}")).unwrap();
    let st = status(&server, &id).await;
    assert_eq!(st["status"], "failed", "{st}");
    assert!(st["error"].as_str().unwrap().contains("malformed"), "{st}");
}

/// memfd pages count against no address space limit; the sandbox's own cgroup must stop them.
#[tokio::test]
async fn memory_past_the_cgroup_cap_kills_the_job_not_the_server() {
    let setup = Setup::new("memfd");
    let cap = (200 * 1024 * 1024).to_string();
    let server = setup.start_with(&[("CONSTELLATION_GEN_CGROUP_MEMORY_BYTES", &cap)]);
    let id = generate_one(&server, b"MEMFD").await;
    server.wait_for_log(&format!("generation failed world={id}")).unwrap();
    let st = status(&server, &id).await;
    assert_eq!(st["status"], "failed", "{st}");
    let room = server.url().trim_start_matches("ws://").to_owned();
    assert_eq!(request(&room, "GET", "/healthz", None, b"").await.0, 200, "the server lives");
}

#[tokio::test]
async fn generations_run_one_at_a_time() {
    let setup = Setup::new("queue");
    let server = setup.start();
    let first = generate_one(&server, b"WAIT").await;
    server.wait_for_log(&format!("generation running world={first}")).unwrap();
    let second = generate_one(&server, b"Bob").await;
    assert_eq!(status(&server, &second).await["status"], "queued");
    assert_eq!(status(&server, &first).await["status"], "running");
    std::fs::write(setup.root.join("tools/fake/release"), "").unwrap();
    // The fake prints one seed name, so the second ends refused (its name is the first's).
    server.wait_for_log(&format!("generation failed world={second}")).unwrap();
    assert_eq!(status(&server, &first).await["status"], "done");
    let st = status(&server, &second).await;
    assert!(st["error"].as_str().unwrap_or_default().contains("already hosted"), "{st}");
}

#[tokio::test]
async fn an_upload_over_its_cap_is_refused_with_413() {
    let setup = Setup::new("cap");
    let server = setup.start();
    let t = true;
    let big = vec![b'a'; 1024 * 1024 + 1];
    assert_eq!(http(&server, "PUT", "/api/yamls?name=big.yaml", t, &big).await.0, 413);
    assert_eq!(http(&server, "PUT", "/api/yamls?name=ok.yaml", t, &big[1..]).await.0, 201);
}

#[tokio::test]
async fn every_route_needs_a_session_and_an_account_may_use_them_all() {
    let setup = Setup::new("auth");
    let server = setup.start();
    for (method, path) in [
        ("GET", "/api/apworlds"),
        ("PUT", "/api/yamls?name=a.yaml"),
        ("POST", "/api/worlds"),
        ("GET", "/api/worlds/00"),
        ("GET", "/api/rooms"),
    ] {
        let (st, _) = http(&server, method, path, false, b"x").await;
        assert_eq!(st, 401, "{method} {path}");
    }
    let (st, _) = http(&server, "GET", "/api/apworlds", true, b"").await;
    assert_eq!(st, 200, "a signed-up account may list uploads");
    let (st, _) = http(&server, "GET", "/healthz", false, b"").await;
    assert_eq!(st, 200, "the room's own routes are unchanged");
}

#[tokio::test]
async fn bad_input_is_refused_before_it_touches_a_path() {
    let setup = Setup::new("bad");
    let server = setup.start();
    let t = true;
    for path in
        ["/api/worlds/..%2F..%2Fetc", "/api/worlds/ABC", &format!("/api/worlds/{}", "a".repeat(63))]
    {
        assert_eq!(http(&server, "GET", path, t, b"").await.0, 400, "{path}");
    }
    assert_eq!(
        http(&server, "GET", &format!("/api/worlds/{}", "a".repeat(64)), t, b"").await.0,
        404
    );
    assert_eq!(http(&server, "PUT", "/api/yamls?name=a%2Fb.yaml", t, b"A").await.0, 400);
    assert_eq!(http(&server, "PUT", "/api/yamls", t, b"A").await.0, 400);
    assert_eq!(http(&server, "PUT", "/api/yamls?name=e.yaml", t, b"").await.0, 400);
    let (st, why) = http(&server, "PUT", "/api/apworlds?name=x.apworld", t, b"BAD").await;
    assert_eq!(st, 422);
    assert!(why.as_str().unwrap().contains("not a zip"), "{why}");
    let (st, y) = http(&server, "PUT", "/api/yamls?name=a.yaml", t, b"Al").await;
    assert_eq!(st, 201);
    for body in [
        json!({"apworlds": [], "yamls": []}),
        json!({"apworlds": [], "yamls": ["../x"]}),
        json!({"apworlds": [], "yamls": ["a".repeat(64)]}),
        json!({"apworlds": [], "yamls": [y["id"], y["id"]]}),
        json!({"yamls": [y["id"]]}),
    ] {
        let (st, e) = http(&server, "POST", "/api/worlds", t, body.to_string().as_bytes()).await;
        assert_eq!(st, 400, "{body} {e}");
    }
    let (st, _) = http(&server, "POST", "/api/worlds", t, b"{nope").await;
    assert_eq!(st, 400);
}

/// Through the real upload route: a player file with no game is refused by the sidecar's inspect,
/// and one for another game than the manifest's is refused when the world is requested.
#[tokio::test]
async fn player_files_of_a_manifest_world_need_a_name_and_the_manifests_game() {
    let setup = Setup::new("manifest-players");
    let server = setup.start();
    let t = true;
    let doc: Value =
        serde_json::from_str(include_str!("../../data-fill/tests/fixtures/room_world.json"))
            .unwrap();
    let mut manifest = doc["manifest"].clone();
    manifest["game"] = json!(GAME);
    manifest["version"] = json!("1");
    let (_, m) =
        http(&server, "PUT", "/api/manifests?name=m.json", t, manifest.to_string().as_bytes())
            .await;
    let player = |name: &str, game: Option<&str>| {
        let mut p = doc["instances"][0].clone();
        p["name"] = json!(name);
        if let Some(g) = game {
            p["game"] = json!(g);
        }
        p.to_string()
    };
    let (st, e) =
        http(&server, "PUT", "/api/yamls?name=a.yaml", t, player("Ann", None).as_bytes()).await;
    assert_eq!(st, 422, "{e}");
    let (st, other) =
        http(&server, "PUT", "/api/yamls?name=b.yaml", t, player("Bo", Some("Other")).as_bytes())
            .await;
    assert_eq!(st, 201, "{other}");
    let req = json!({"manifest": m["id"], "yamls": [other["id"]]}).to_string();
    let (st, e) = http(&server, "POST", "/api/worlds", t, req.as_bytes()).await;
    assert_eq!(st, 400, "{e}");
}

/// The fill runs in a child process that is killed at its time limit, not just waited for.
#[tokio::test]
async fn a_manifest_fill_past_its_time_is_killed_and_reported_failed() {
    let setup = Setup::new("manifest-timeout");
    // A copy of the binary under this test's own folder, so only this test's children name it.
    let bin = setup.root.join("server-copy");
    std::fs::copy(BIN, &bin).unwrap();
    let data = setup.root.join("data").display().to_string();
    // Too short for any process to start and finish.
    let mut env = setup.env();
    env.push(("CONSTELLATION_FILL_TIMEOUT_MS".into(), "1".into()));
    let env: Vec<(&str, &str)> = env.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    let server = Server::start(&bin, &["--data-dir", &data], &env).unwrap();
    let t = true;
    let doc: Value =
        serde_json::from_str(include_str!("../../data-fill/tests/fixtures/room_world.json"))
            .unwrap();
    let mut manifest = doc["manifest"].clone();
    manifest["game"] = json!(GAME);
    manifest["version"] = json!("1");
    let (_, m) =
        http(&server, "PUT", "/api/manifests?name=m.json", t, manifest.to_string().as_bytes())
            .await;
    let mut p = doc["instances"][0].clone();
    p["name"] = json!("Ann");
    p["game"] = json!(GAME);
    let (_, y) = http(&server, "PUT", "/api/yamls?name=a.yaml", t, p.to_string().as_bytes()).await;
    let req = json!({"manifest": m["id"], "yamls": [y["id"]]}).to_string();
    let (st, job) = http(&server, "POST", "/api/worlds", t, req.as_bytes()).await;
    assert_eq!(st, 202, "{job}");
    server.wait_for_log("generation failed").unwrap();
    let st = status(&server, job["id"].as_str().unwrap()).await;
    assert_eq!(st["status"], "failed", "{st}");
    assert!(st["error"].as_str().unwrap().contains("timed out"), "{st}");
    let marker = bin.display().to_string();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while std::time::Instant::now() < deadline
        && processes_naming("fill-job").iter().any(|p| {
            std::fs::read(format!("/proc/{p}/cmdline"))
                .is_ok_and(|c| String::from_utf8_lossy(&c).contains(&marker))
        })
    {
        tokio::task::yield_now().await;
    }
    // Only the server itself names its copy now; a fill child would too, with `fill-job`.
    let left: Vec<u32> = processes_naming("fill-job")
        .into_iter()
        .filter(|p| {
            std::fs::read(format!("/proc/{p}/cmdline"))
                .is_ok_and(|c| String::from_utf8_lossy(&c).contains(&marker))
        })
        .collect();
    assert_eq!(left, Vec::<u32>::new(), "no fill child is left");
}
