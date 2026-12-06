//! Lobbies through the router: seats claimed and left, games picked under the rules, options
//! checked against the world's declarations, ready and unready, and generating the room.

use super::*;

type Steps = Arc<std::sync::Mutex<Vec<String>>>;

/// [`catalogue_host`] (ann owns `ww`, versions 1 and 2 live) with bob and cyd signed up too.
async fn lobby_host(name: &str) -> (Arc<Worlds>, Router, [String; 3]) {
    let (w, app, accounts, _) = lobby_host_steps(name).await;
    (w, app, accounts)
}

/// [`lobby_host`], and the sandbox steps it ran.
async fn lobby_host_steps(name: &str) -> (Arc<Worlds>, Router, [String; 3], Steps) {
    // A lobby takes many small writes from each player.
    let (w, app, ann, _, ran) = catalogue_host_steps(name, 200).await;
    let (bob, cyd) = (signed_up(&app, "bob").await, signed_up(&app, "cyd").await);
    (w, app, [ann, bob, cyd], ran)
}

/// `method path` as `cookie` with `body`: the status and the body as JSON (or as a string
/// when it is not JSON).
async fn ask(app: &Router, method: &str, path: &str, cookie: &str, body: &str) -> (u16, Value) {
    let r = call(app, method, path, cookie, body).await;
    let status = r.status().as_u16();
    let bytes = axum::body::to_bytes(r.into_body(), usize::MAX).await.unwrap();
    let v = serde_json::from_slice(&bytes)
        .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into_owned()));
    (status, v)
}

/// A lobby ann makes from `body`; its id.
async fn made(app: &Router, ann: &str, body: Value) -> String {
    let (status, v) = ask(app, "POST", "/api/lobbies", ann, &body.to_string()).await;
    assert_eq!(status, 201, "{v}");
    v["id"].as_str().unwrap().to_owned()
}

/// `POST /api/lobbies/{id}/seats/{n}/{what}` (or PUT with a body for `game`, `options`).
async fn seat(
    app: &Router,
    id: &str,
    n: usize,
    what: &str,
    cookie: &str,
    body: &str,
) -> (u16, Value) {
    let method = if matches!(what, "game" | "options") { "PUT" } else { "POST" };
    ask(app, method, &format!("/api/lobbies/{id}/seats/{n}/{what}"), cookie, body).await
}

/// Whether `v` is a plain-text error body whose message holds `part`.
fn says(v: &Value, part: &str) -> bool {
    v.as_str().is_some_and(|s| s.contains(part))
}

/// A lobby is made by its host with fixed and open seats, read by any account, and its seats
/// claimed once each (one per account) and freed by their holder or the host. Bad seat
/// counts, unknown fixed games and unknown lobbies or seats are refused.
#[tokio::test]
async fn a_lobby_is_made_claimed_left_and_read_by_any_account() {
    let (_w, app, [ann, bob, cyd]) = lobby_host("lobby-seats").await;
    let rules = json!({"games": null, "uploads": true});
    let body = json!({"seats": [{"fixed": "WW"}, {"fixed": null}], "rules": rules});
    let (status, v) = ask(&app, "POST", "/api/lobbies", &ann, &body.to_string()).await;
    assert_eq!(status, 201, "{v}");
    let id = v["id"].as_str().unwrap().to_owned();
    assert!(id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()));
    assert_eq!((v["host"].as_str(), v["you_host"].as_bool()), (Some("ann"), Some(true)));
    assert_eq!((v["state"].as_str(), &v["world"]), (Some("open"), &Value::Null));
    assert_eq!(v["rules"], rules);
    let two = content_id(b"world version 2");
    let fixed = &v["seats"][0];
    assert_eq!(fixed["fixed"], "ww");
    assert_eq!(fixed["game"], json!({"catalogue": "ww", "version": "2", "apworld": two}));
    assert_eq!(fixed["game_name"], "Wind Waker");
    let open = &v["seats"][1];
    assert_eq!(
        (open["n"].as_u64(), &open["game"], &open["player"]),
        (Some(2), &Value::Null, &Value::Null)
    );

    let (status, v) = ask(&app, "GET", &format!("/api/lobbies/{id}"), &bob, "").await;
    assert_eq!((status, v["you_host"].as_bool()), (200, Some(false)));
    let (status, v) = seat(&app, &id, 2, "claim", &bob, "").await;
    assert_eq!(status, 200, "{v}");
    assert_eq!(
        (v["seats"][1]["player"].as_str(), v["seats"][1]["you"].as_bool()),
        (Some("bob"), Some(true))
    );
    assert_eq!(v["seats"][1]["name"], "bob", "the connection name starts as the account name");
    assert_eq!(seat(&app, &id, 1, "claim", &bob, "").await.0, 409, "one seat an account");
    assert_eq!(seat(&app, &id, 2, "claim", &cyd, "").await.0, 409, "taken");
    assert_eq!(seat(&app, &id, 2, "leave", &cyd, "").await.0, 403, "not hers");
    assert_eq!(seat(&app, &id, 1, "leave", &ann, "").await.0, 409, "a free seat");
    let (status, v) = seat(&app, &id, 2, "leave", &ann, "").await;
    assert_eq!(status, 200, "the host frees any seat: {v}");
    assert_eq!(
        (&v["seats"][1]["player"], v["seats"][1]["name"].as_str()),
        (&Value::Null, Some(""))
    );
    assert_eq!(seat(&app, &id, 2, "claim", &cyd, "").await.0, 200);
    assert_eq!(seat(&app, &id, 2, "leave", &cyd, "").await.0, 200, "the holder leaves");

    assert_eq!(seat(&app, &id, 3, "claim", &cyd, "").await.0, 404);
    assert_eq!(seat(&app, &id, 0, "claim", &cyd, "").await.0, 404);
    let other = "0".repeat(32);
    assert_eq!(ask(&app, "GET", &format!("/api/lobbies/{other}"), &bob, "").await.0, 404);
    assert_eq!(ask(&app, "GET", "/api/lobbies/nope", &bob, "").await.0, 404);
    for (body, want) in [
        (json!({"seats": []}), "1 to 30 seats"),
        (json!({"seats": vec![json!({}); 31]}), "1 to 30 seats"),
        (json!({"seats": [{"fixed": "zelda"}]}), "\"zelda\""),
        (json!({"seats": [{}], "rules": {"games": ["zelda"], "uploads": false}}), "\"zelda\""),
        (json!({"rules": {}}), "expected"),
    ] {
        let (status, v) = ask(&app, "POST", "/api/lobbies", &ann, &body.to_string()).await;
        assert_eq!(status, 400, "{body}: {v}");
        assert!(says(&v, want), "{body}: {v}");
    }
}

/// An open seat's holder picks a catalogue game allowed by the rules (pinned to its newest
/// live version) or, when uploads are on, an uploaded `.apworld` whose code scan has no
/// blocking flag and which loads; a fixed or ready seat and other accounts cannot.
#[tokio::test]
async fn a_seat_picks_its_game_under_the_rules_and_the_scan() {
    let (w, app, [ann, bob, cyd]) = lobby_host("lobby-games").await;
    let r = call(&app, "POST", "/api/games", &ann, r#"{"name":"zz"}"#).await;
    assert_eq!(r.status(), StatusCode::CREATED);
    let only_ww = json!({"games": ["ww"], "uploads": false});
    let id = made(&app, &ann, json!({"seats": [{}, {"fixed": "ww"}], "rules": only_ww})).await;
    assert_eq!(seat(&app, &id, 1, "claim", &bob, "").await.0, 200);
    assert_eq!(seat(&app, &id, 2, "claim", &cyd, "").await.0, 200);
    let (status, v) = seat(&app, &id, 1, "game", &bob, r#"{"catalogue":"WW"}"#).await;
    assert_eq!(status, 200, "{v}");
    let two = content_id(b"world version 2");
    assert_eq!(v["seats"][0]["game"], json!({"catalogue": "ww", "version": "2", "apworld": two}));
    assert_eq!(v["seats"][0]["game_name"], "Wind Waker");
    let (status, v) = seat(&app, &id, 1, "game", &bob, r#"{"catalogue":"zz"}"#).await;
    assert_eq!(status, 403, "not in the list: {v}");
    let up =
        stored(&w, Kind::Apworld, b"my own world", json!({"name": "mine.apworld", "module": "ww"}));
    let up = up.await["id"].as_str().unwrap().to_owned();
    let pick_up = json!({"upload": up}).to_string();
    assert_eq!(seat(&app, &id, 1, "game", &bob, &pick_up).await.0, 403, "uploads are off");
    assert_eq!(seat(&app, &id, 2, "game", &cyd, r#"{"catalogue":"ww"}"#).await.0, 409, "fixed");
    assert_eq!(seat(&app, &id, 1, "game", &cyd, r#"{"catalogue":"ww"}"#).await.0, 403, "not hers");
    assert_eq!(seat(&app, &id, 1, "ready", &bob, "").await.0, 200);
    assert_eq!(seat(&app, &id, 1, "game", &bob, r#"{"catalogue":"ww"}"#).await.0, 409, "ready");

    let id =
        made(&app, &ann, json!({"seats": [{}], "rules": {"games": null, "uploads": true}})).await;
    assert_eq!(seat(&app, &id, 1, "claim", &bob, "").await.0, 200);
    let (status, v) = seat(&app, &id, 1, "game", &bob, r#"{"catalogue":"zz"}"#).await;
    assert_eq!(status, 400, "zz has no live version: {v}");
    let hostile =
        stored(&w, Kind::Apworld, b"hostile world", json!({"name": "h.apworld", "module": "ww"}));
    let hostile = json!({"upload": hostile.await["id"]}).to_string();
    let (status, v) = seat(&app, &id, 1, "game", &bob, &hostile).await;
    assert_eq!(status, 422, "{v}");
    assert!(says(&v, "ww/a.py:2 runs other programs"), "{v}");
    let gone = stored(
        &w,
        Kind::Apworld,
        b"unloadable world",
        json!({"name": "u.apworld", "module": "ww"}),
    );
    let gone = json!({"upload": gone.await["id"]}).to_string();
    let (status, v) = seat(&app, &id, 1, "game", &bob, &gone).await;
    assert_eq!(status, 422, "{v}");
    assert!(says(&v, "No module named 'gone'"), "{v}");
    let missing = json!({"upload": "ab".repeat(32)}).to_string();
    assert_eq!(seat(&app, &id, 1, "game", &bob, &missing).await.0, 400);
    let (status, v) = seat(&app, &id, 1, "game", &bob, &pick_up).await;
    assert_eq!(status, 200, "{v}");
    assert_eq!(v["seats"][0]["game"], json!({"upload": up, "file": "mine.apworld"}));
    assert_eq!(v["seats"][0]["game_name"], "Wind Waker");
}

/// The options route shows a seat's declarations to any account once it has a game; its
/// holder sets values each checked against them (400 naming the option), values equal to
/// their default are dropped, and a ready seat's options are fixed until it unreadies.
#[tokio::test]
async fn options_are_checked_against_the_worlds_declarations() {
    let (_w, app, [ann, bob, cyd], ran) = lobby_host_steps("lobby-options").await;
    let id =
        made(&app, &ann, json!({"seats": [{}], "rules": {"games": null, "uploads": false}})).await;
    assert_eq!(seat(&app, &id, 1, "claim", &bob, "").await.0, 200);
    let path = format!("/api/lobbies/{id}/seats/1/options");
    assert_eq!(ask(&app, "GET", &path, &cyd, "").await.0, 409, "no game yet");
    let early = json!({"name": "Early", "options": {"swords": 2}}).to_string();
    let (status, v) = seat(&app, &id, 1, "options", &bob, &early).await;
    assert_eq!(status, 409, "{v}");
    assert!(says(&v, "pick a game first"), "{v}");
    let (status, v) = seat(&app, &id, 1, "options", &bob, r#"{"name":"Early","options":{}}"#).await;
    assert_eq!((status, v["seats"][0]["name"].as_str()), (200, Some("Early")), "the name alone");
    assert_eq!(seat(&app, &id, 1, "ready", &bob, "").await.0, 409, "no game yet");
    assert_eq!(seat(&app, &id, 1, "game", &bob, r#"{"catalogue":"ww"}"#).await.0, 200);
    let (status, v) = ask(&app, "GET", &path, &cyd, "").await;
    assert_eq!(status, 200, "{v}");
    assert_eq!(v, json!({"game": "Wind Waker", "options": declared_options()["options"]}));

    for (options, want) in [
        (json!({"nope": 1}), "nope: the game has no such option"),
        (json!({"death_link": 1}), "death_link: must be true or false"),
        (json!({"goal": "nope"}), "goal: \"nope\" is not one of its choices"),
        (json!({"swords": 9}), "swords: must be 1 to 4"),
        (json!({"swords": 2.5}), "swords: must be a whole number"),
        (json!({"balance": "huge"}), "balance: \"huge\" is not one of its names"),
        (json!({"local": ["a", "a"]}), "local: lists a name twice"),
        (json!({"local": ["c"]}), "local: \"c\" is not one of its names"),
        (json!({"start": []}), "start: must be a mapping"),
        (json!({"note": 3}), "note: must be text"),
        (json!({"plando": null}), "plando: cannot be changed here"),
    ] {
        let body = json!({"name": "Bob", "options": options}).to_string();
        let (status, v) = seat(&app, &id, 1, "options", &bob, &body).await;
        assert_eq!(status, 400, "{options}: {v}");
        assert!(says(&v, want), "{options}: {v}");
    }
    for name in ["", "  ", "seventeen chars!!", "a\tb"] {
        let body = json!({"name": name, "options": {}}).to_string();
        assert_eq!(seat(&app, &id, 1, "options", &bob, &body).await.0, 400, "{name:?}");
    }
    let good = json!({"death_link": true, "goal": "ganon", "swords": 3, "balance": "normal",
                      "local": ["b"], "start": {"Bow": 1}, "note": "hi"});
    let body = json!({"name": " Bob ", "options": good}).to_string();
    assert_eq!(seat(&app, &id, 1, "options", &cyd, &body).await.0, 403, "not hers");
    let (status, v) = seat(&app, &id, 1, "options", &bob, &body).await;
    assert_eq!(status, 200, "{v}");
    let mut kept = good.clone();
    kept.as_object_mut().unwrap().remove("goal");
    assert_eq!((&v["seats"][0]["options"], v["seats"][0]["name"].as_str()), (&kept, Some("Bob")));
    assert_eq!(seat(&app, &id, 1, "ready", &cyd, "").await.0, 403);
    let (status, v) = seat(&app, &id, 1, "ready", &bob, "").await;
    assert_eq!((status, v["seats"][0]["ready"].as_bool()), (200, Some(true)));
    assert_eq!(seat(&app, &id, 1, "options", &bob, &body).await.0, 409, "ready");
    let (status, v) = seat(&app, &id, 1, "unready", &bob, "").await;
    assert_eq!((status, v["seats"][0]["ready"].as_bool()), (200, Some(false)));
    let fewer = json!({"name": "Bob", "options": {"swords": 2}}).to_string();
    let (status, v) = seat(&app, &id, 1, "options", &bob, &fewer).await;
    assert_eq!((status, &v["seats"][0]["options"]), (200, &json!({"swords": 2})), "replaced");
    let (status, v) = ask(&app, "GET", &path, &cyd, "").await;
    assert_eq!(status, 200, "{v}");
    // The declarations were read once for this world file, then kept.
    let reads = ran.lock().unwrap().iter().filter(|s| s.starts_with("options")).count();
    assert_eq!(reads, 1);
}

/// Every seat held, picked and ready: the host (only) generates. Each seat's player file is
/// `{"name", "game", <game>: {options}}`, the world is the host's and uses the pinned
/// version, and the lobby is started with its world's id.
#[tokio::test]
async fn the_host_generates_the_room_once_every_seat_is_ready() {
    let (w, app, [ann, bob, _]) = lobby_host("lobby-generate").await;
    let rules = json!({"games": null, "uploads": false});
    let id = made(&app, &ann, json!({"seats": [{"fixed": "ww"}, {}], "rules": rules})).await;
    assert_eq!(seat(&app, &id, 1, "claim", &ann, "").await.0, 200);
    assert_eq!(seat(&app, &id, 2, "claim", &bob, "").await.0, 200);
    assert_eq!(seat(&app, &id, 2, "game", &bob, r#"{"catalogue":"ww"}"#).await.0, 200);
    let body = json!({"name": "Bobby", "options": {"swords": 2}}).to_string();
    assert_eq!(seat(&app, &id, 2, "options", &bob, &body).await.0, 200);
    let generate = format!("/api/lobbies/{id}/generate");
    let (status, v) = ask(&app, "POST", &generate, &ann, "").await;
    assert_eq!(status, 409, "{v}");
    assert!(says(&v, "seat 1 is not ready"), "{v}");
    for (n, who) in [(1, &ann), (2, &bob)] {
        assert_eq!(seat(&app, &id, n, "ready", who, "").await.0, 200);
    }
    assert_eq!(ask(&app, "POST", &generate, &bob, "").await.0, 403, "only the host");
    let (status, v) = ask(&app, "POST", &generate, &ann, "").await;
    assert_eq!(status, 200, "{v}");
    assert_eq!(v["state"], "started");
    let world = v["world"].as_str().unwrap().to_owned();
    assert_eq!(seat(&app, &id, 2, "unready", &bob, "").await.0, 409, "started");
    assert_eq!(ask(&app, "POST", &generate, &ann, "").await.0, 409, "started");

    let mut status = Value::Null;
    for _ in 0..500 {
        status = read_status(&w, &world).await.unwrap();
        if status["status"] == "done" {
            break;
        }
        assert!(status["status"] != "failed", "{status}");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(status["owner"], "pw:ann");
    let two = content_id(b"world version 2");
    assert_eq!(status["games"], json!([{"game": "ww", "version": "2", "apworld": two}]));
    let mut players = Vec::new();
    for y in status["yamls"].as_array().unwrap() {
        let file = w.upload_file(Kind::Yaml, y.as_str().unwrap()).await.unwrap();
        players.push(serde_json::from_slice::<Value>(&file).unwrap());
    }
    assert_eq!(
        players,
        [
            json!({"name": "ann", "game": "Wind Waker", "Wind Waker": {}}),
            json!({"name": "Bobby", "game": "Wind Waker", "Wind Waker": {"swords": 2}}),
        ]
    );
    let view = json_of_call(&app, &format!("/api/lobbies/{id}"), &bob).await;
    assert_eq!(view["world"], json!(world));
    // Bob is not the world's owner, yet the lobby shows him where it is.
    assert_eq!(view["room"]["status"], "done", "{view}");
    assert!(view["room"].get("owner").is_none(), "{view}");
}

/// Generating is refused (409) when a catalogue seat's pinned version is no longer the newest
/// live one (and those seats are unreadied), when two seats play one game from different
/// files, and when two seats share a connection name.
#[tokio::test]
async fn generating_is_refused_for_a_stale_version_two_files_of_a_game_or_a_shared_name() {
    let (w, app, [ann, bob, _]) = lobby_host("lobby-refused").await;
    let rules = json!({"games": null, "uploads": true});
    let id = made(&app, &ann, json!({"seats": [{"fixed": "ww"}, {}], "rules": rules})).await;
    assert_eq!(seat(&app, &id, 1, "claim", &ann, "").await.0, 200);
    assert_eq!(seat(&app, &id, 2, "claim", &bob, "").await.0, 200);
    let up =
        stored(&w, Kind::Apworld, b"my own world", json!({"name": "mine.apworld", "module": "ww"}));
    let pick_up = json!({"upload": up.await["id"]}).to_string();
    assert_eq!(seat(&app, &id, 2, "game", &bob, &pick_up).await.0, 200);
    for (n, who) in [(1, &ann), (2, &bob)] {
        assert_eq!(seat(&app, &id, n, "ready", who, "").await.0, 200);
    }
    let generate = format!("/api/lobbies/{id}/generate");
    let (status, v) = ask(&app, "POST", &generate, &ann, "").await;
    assert_eq!(status, 409, "{v}");
    assert!(says(&v, "two seats play \"Wind Waker\" from different .apworld files"), "{v}");

    assert_eq!(seat(&app, &id, 2, "unready", &bob, "").await.0, 200);
    assert_eq!(seat(&app, &id, 2, "game", &bob, r#"{"catalogue":"ww"}"#).await.0, 200);
    let same = json!({"name": "ANN", "options": {}}).to_string();
    assert_eq!(seat(&app, &id, 2, "options", &bob, &same).await.0, 200);
    assert_eq!(seat(&app, &id, 2, "ready", &bob, "").await.0, 200);
    let (status, v) = ask(&app, "POST", &generate, &ann, "").await;
    assert_eq!(status, 409, "{v}");
    assert!(says(&v, "two seats use the connection name"), "{v}");

    assert_eq!(seat(&app, &id, 2, "unready", &bob, "").await.0, 200);
    let name = json!({"name": "bob", "options": {}}).to_string();
    assert_eq!(seat(&app, &id, 2, "options", &bob, &name).await.0, 200);
    assert_eq!(seat(&app, &id, 2, "ready", &bob, "").await.0, 200);
    let three = stored(
        &w,
        Kind::Apworld,
        b"world version 3",
        json!({"name": "ww.apworld", "module": "ww"}),
    );
    let req = json!({"version": "3", "apworld": three.await["id"]}).to_string();
    assert_eq!(call(&app, "POST", "/api/games/ww/versions", &ann, &req).await.status(), 201);
    assert_eq!(checked(&w, "3").await.state, log::VersionState::Live);
    let (status, v) = ask(&app, "POST", &generate, &ann, "").await;
    assert_eq!(status, 409, "{v}");
    assert!(says(&v, "\"ww\" has a newer version (3)"), "{v}");
    let view = json_of_call(&app, &format!("/api/lobbies/{id}"), &ann).await;
    let ready: Vec<_> =
        view["seats"].as_array().unwrap().iter().map(|s| s["ready"].clone()).collect();
    assert_eq!(ready, [json!(false), json!(false)], "both ww seats are unreadied");
    assert_eq!(view["state"], "open");
}
