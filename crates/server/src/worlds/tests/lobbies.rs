//! Lobbies through the router: seats claimed and left by accounts and guests through the
//! invite secret, games picked under the rules, options checked against the world's
//! declarations, the host's options lock, ready and unready, generating the multiworld, and
//! what holds when two changes race.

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

/// A lobby's join link parts: its key and invite secret.
#[derive(Debug, Clone)]
struct Link {
    key: String,
    secret: String,
}

/// The status and the body as JSON (or as a string when it is not JSON).
async fn answer_of(r: Response) -> (u16, Value) {
    let status = r.status().as_u16();
    let bytes = axum::body::to_bytes(r.into_body(), usize::MAX).await.unwrap();
    let v = serde_json::from_slice(&bytes)
        .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into_owned()));
    (status, v)
}

/// `method path` as `cookie` with `body`.
async fn ask(app: &Router, method: &str, path: &str, cookie: &str, body: &str) -> (u16, Value) {
    answer_of(call(app, method, path, cookie, body).await).await
}

/// A lobby ann makes from `body`; its link.
async fn made(app: &Router, ann: &str, body: Value) -> Link {
    let (status, v) = ask(app, "POST", "/api/lobbies", ann, &body.to_string()).await;
    assert_eq!(status, 201, "{v}");
    let (key, secret) = (v["key"].as_str().unwrap(), v["invite_secret"].as_str().unwrap());
    Link { key: key.to_owned(), secret: secret.to_owned() }
}

/// Who calls: an account by its cookie, or a guest by its key (empty: a new guest).
#[derive(Clone, Copy)]
enum As<'a> {
    Account(&'a str),
    Guest(&'a str),
}

/// `method /api/lobbies/{key}{tail}` with the invite secret, as `who`.
async fn on(
    app: &Router,
    l: &Link,
    method: &str,
    tail: &str,
    who: As<'_>,
    body: &str,
) -> (u16, Value) {
    let path = format!("/api/lobbies/{}{tail}", l.key);
    let invite = (INVITE, l.secret.as_str());
    let r = match who {
        As::Account(cookie) => call_with(app, method, &path, cookie, &[invite], body).await,
        As::Guest("") => call_with(app, method, &path, "", &[invite], body).await,
        As::Guest(key) => {
            call_with(app, method, &path, "", &[invite, ("x-guest-key", key)], body).await
        }
    };
    answer_of(r).await
}

/// `POST seats/{n}/{what}` (PUT for `game` and `options`), as `who`.
async fn seat_as(
    app: &Router,
    l: &Link,
    n: usize,
    what: &str,
    who: As<'_>,
    body: &str,
) -> (u16, Value) {
    let method = if matches!(what, "game" | "options") { "PUT" } else { "POST" };
    on(app, l, method, &format!("/seats/{n}/{what}"), who, body).await
}

/// [`seat_as`] for an account.
async fn seat(
    app: &Router,
    l: &Link,
    n: usize,
    what: &str,
    cookie: &str,
    body: &str,
) -> (u16, Value) {
    seat_as(app, l, n, what, As::Account(cookie), body).await
}

/// The lobby as `cookie` reads it.
async fn read(app: &Router, l: &Link, cookie: &str) -> Value {
    let (status, v) = on(app, l, "GET", "", As::Account(cookie), "").await;
    assert_eq!(status, 200, "{v}");
    v
}

/// Whether `v` is a plain-text error body whose message holds `part`.
fn says(v: &Value, part: &str) -> bool {
    v.as_str().is_some_and(|s| s.contains(part))
}

/// The stored lobby document `key`, edited by `edit` and written over its revision, as a
/// process that stopped mid-change would have left it.
async fn edit_stored(w: &Worlds, key: &str, edit: impl FnOnce(&mut Value)) {
    let stored = w.db().lobby_get(key).await.unwrap().unwrap();
    let mut doc: Value = serde_json::from_str(&stored.doc).unwrap();
    edit(&mut doc);
    let open = doc["state"] == "open";
    assert!(w.db().lobby_put(key, stored.rev, &doc.to_string(), open).await.unwrap());
}

/// A lobby is made by its host with fixed and player's-choice seats and read by anyone with
/// its invite secret; without it, or with a wrong one, it is not there. Seats are claimed once
/// each (one per caller) and freed by their holder or the host; the revision goes up by one
/// a change. Bad seat counts, unknown games, unknown fields and lobbies are refused.
#[tokio::test]
async fn a_lobby_is_made_claimed_left_and_read_with_its_invite_secret() {
    let (_w, app, [ann, bob, cyd]) = lobby_host("lobby-seats").await;
    let rules = json!({"games": null});
    let body = json!({"seats": [{"fixed": "WW"}, {"fixed": null}], "rules": rules});
    let (status, v) = ask(&app, "POST", "/api/lobbies", &ann, &body.to_string()).await;
    assert_eq!(status, 201, "{v}");
    let key = v["key"].as_str().unwrap();
    assert!(crate::rooms::RoomKey::parse(key).is_ok(), "a room key's shape: {key}");
    let secret = v["invite_secret"].as_str().unwrap();
    assert!(secret.len() == 32 && secret.bytes().all(|b| b.is_ascii_hexdigit()), "{secret}");
    let l = Link { key: key.to_owned(), secret: secret.to_owned() };
    assert_eq!((v["host"].as_str(), v["you_host"].as_bool()), (Some("ann"), Some(true)));
    assert_eq!(
        (v["state"].as_str(), &v["world"], v["rev"].as_u64()),
        (Some("open"), &Value::Null, Some(0))
    );
    assert_eq!((v["rules"].clone(), v["options_locked"].as_bool()), (rules, Some(false)));
    let two = content_id(b"world version 2");
    let fixed = &v["seats"][0];
    assert_eq!(fixed["fixed"], "ww");
    assert_eq!(fixed["game"], json!({"catalogue": "ww", "version": "2", "apworld": two}));
    assert_eq!(fixed["game_name"], "Wind Waker");
    let choice = &v["seats"][1];
    assert_eq!(
        (choice["n"].as_u64(), &choice["game"], &choice["player"]),
        (Some(2), &Value::Null, &Value::Null)
    );

    let path = format!("/api/lobbies/{key}");
    assert_eq!(ask(&app, "GET", &path, &bob, "").await.0, 404, "no invite secret");
    let wrong = [(INVITE, "0".repeat(32))];
    let wrong: Vec<(&str, &str)> = wrong.iter().map(|(k, v)| (*k, v.as_str())).collect();
    assert_eq!(call_with(&app, "GET", &path, &bob, &wrong, "").await.status(), 404, "a wrong one");
    let v = read(&app, &l, &bob).await;
    assert_eq!(
        (v["you_host"].as_bool(), v.get("invite_secret")),
        (Some(false), None),
        "only the host sees the secret"
    );
    let (status, v) = seat(&app, &l, 2, "claim", &bob, "").await;
    assert_eq!(status, 200, "{v}");
    assert_eq!(v["rev"], 1);
    assert_eq!(
        (v["seats"][1]["player"].as_str(), v["seats"][1]["you"].as_bool()),
        (Some("bob"), Some(true))
    );
    assert_eq!(v["seats"][1]["name"], "bob", "the connection name starts as the account name");
    assert_eq!(read(&app, &l, &cyd).await["rev"], 1, "a read shows the revision written");
    assert_eq!(seat(&app, &l, 1, "claim", &bob, "").await.0, 409, "one seat a caller");
    assert_eq!(seat(&app, &l, 2, "claim", &cyd, "").await.0, 409, "taken");
    assert_eq!(seat(&app, &l, 2, "leave", &cyd, "").await.0, 403, "not hers");
    assert_eq!(seat(&app, &l, 1, "leave", &ann, "").await.0, 409, "a free seat");
    let (status, v) = seat(&app, &l, 2, "leave", &ann, "").await;
    assert_eq!(status, 200, "the host frees any seat: {v}");
    assert_eq!(
        (&v["seats"][1]["player"], v["seats"][1]["name"].as_str(), v["rev"].as_u64()),
        (&Value::Null, Some(""), Some(2))
    );
    let named = json!({"name": "Cyd the Bold"}).to_string();
    let (status, v) = seat(&app, &l, 2, "claim", &cyd, &named).await;
    assert_eq!((status, v["seats"][1]["name"].as_str()), (200, Some("Cyd the Bold")), "{v}");
    assert_eq!(v["seats"][1]["player"], "cyd", "the account's name is shown");
    assert_eq!(seat(&app, &l, 2, "leave", &cyd, "").await.0, 200, "the holder leaves");

    assert_eq!(seat(&app, &l, 3, "claim", &cyd, "").await.0, 404);
    assert_eq!(seat(&app, &l, 0, "claim", &cyd, "").await.0, 404);
    let other = Link { key: "a".repeat(10), secret: l.secret.clone() };
    assert_eq!(on(&app, &other, "GET", "", As::Account(&bob), "").await.0, 404);
    let upper = Link { key: l.key.to_uppercase(), secret: l.secret.clone() };
    assert_eq!(on(&app, &upper, "GET", "", As::Account(&bob), "").await.0, 404, "one spelling");
    for (body, want) in [
        (json!({"seats": []}), "1 to 30 seats"),
        (json!({"seats": vec![json!({}); 31]}), "1 to 30 seats"),
        (json!({"seats": [{"fixed": "zelda"}]}), "\"zelda\""),
        (json!({"seats": [{}], "rules": {"games": ["zelda"]}}), "\"zelda\""),
        (json!({"rules": {}}), "expected"),
        // Uploading a world file in a lobby is deferred (D-166).
        (json!({"seats": [{}], "rules": {"games": null, "uploads": true}}), "expected"),
    ] {
        let (status, v) = ask(&app, "POST", "/api/lobbies", &ann, &body.to_string()).await;
        assert_eq!(status, 400, "{body}: {v}");
        assert!(says(&v, want), "{body}: {v}");
    }
    let r = call(&app, "POST", "/api/lobbies", "", r#"{"seats":[{}]}"#).await;
    assert_eq!(r.status(), StatusCode::UNAUTHORIZED, "hosting needs an account");
}

/// A guest needs no account: with the invite secret and a name it claims a free seat and gets
/// its guest key, then picks, sets options and readies with that key. Without the key it is
/// nobody; a guest named like an account or like the host is neither (holders and hosts are
/// matched by id, never by name).
#[tokio::test]
async fn a_guest_claims_and_plays_a_seat_by_its_key_and_is_matched_by_id_not_name() {
    let (_w, app, [ann, bob, _]) = lobby_host("lobby-guest").await;
    let l = made(&app, &ann, json!({"seats": [{}, {}, {}]})).await;
    let (status, v) = seat_as(&app, &l, 1, "claim", As::Guest(""), "").await;
    assert_eq!(status, 400, "a guest gives a name: {v}");
    let (status, v) = seat_as(&app, &l, 1, "claim", As::Guest(""), r#"{"name":"bob"}"#).await;
    assert_eq!(status, 200, "{v}");
    let guest = v["guest_key"].as_str().unwrap().to_owned();
    assert!(guest.len() == 64 && guest.bytes().all(|b| b.is_ascii_hexdigit()), "{guest}");
    assert_eq!(
        (v["seats"][0]["player"].as_str(), v["seats"][0]["you"].as_bool()),
        (Some("bob"), Some(true))
    );
    assert!(!v.to_string().contains("guest:"), "a guest's id is never shown: {v}");
    let g = As::Guest(&guest);
    let again = seat_as(&app, &l, 2, "claim", g, r#"{"name":"two"}"#).await;
    assert_eq!(again.0, 409, "one seat a guest too: {}", again.1);
    assert!(again.1.get("guest_key").is_none());
    let (status, v) = seat_as(&app, &l, 1, "game", g, r#"{"catalogue":"ww"}"#).await;
    assert_eq!(status, 200, "{v}");
    let opts = json!({"name": "Guesty", "options": {"swords": 2}}).to_string();
    assert_eq!(seat_as(&app, &l, 1, "options", g, &opts).await.0, 200);
    assert_eq!(seat_as(&app, &l, 1, "ready", g, "").await.0, 200);
    // Another guest, or a key that is no key, is not this guest.
    assert_eq!(seat_as(&app, &l, 1, "unready", As::Guest(""), "").await.0, 403);
    assert_eq!(seat_as(&app, &l, 1, "unready", As::Guest("nope"), "").await.0, 403);
    assert_eq!(seat_as(&app, &l, 1, "unready", g, "").await.0, 200);

    // Bob the account takes seat 2: the guest named "bob" cannot touch it, nor he hers.
    assert_eq!(seat(&app, &l, 2, "claim", &bob, "").await.0, 200);
    assert_eq!(seat_as(&app, &l, 2, "ready", g, "").await.0, 403);
    assert_eq!(seat_as(&app, &l, 2, "leave", g, "").await.0, 403);
    assert_eq!(seat(&app, &l, 1, "leave", &bob, "").await.0, 403);
    let v = read(&app, &l, &bob).await;
    let you: Vec<_> = v["seats"].as_array().unwrap().iter().map(|s| s["you"].clone()).collect();
    assert_eq!(you, [json!(false), json!(true), json!(false)], "bob is only his own seat");
    // A guest calling itself ann is not the host.
    let (status, v) = seat_as(&app, &l, 3, "claim", As::Guest(""), r#"{"name":"ann"}"#).await;
    assert_eq!(status, 200, "{v}");
    let ann_guest = v["guest_key"].as_str().unwrap().to_owned();
    assert_eq!(v["you_host"], false);
    for what in ["/lock", "/unlock", "/generate"] {
        assert_eq!(on(&app, &l, "POST", what, As::Guest(&ann_guest), "").await.0, 403, "{what}");
    }
    assert_eq!(seat_as(&app, &l, 2, "leave", As::Guest(&ann_guest), "").await.0, 403);
}

/// A player's-choice seat's holder picks a catalogue game the rules allow (pinned to its
/// newest live version) and the host may use; a fixed or ready seat and other callers cannot,
/// and there is no upload path (deferred, D-166).
#[tokio::test]
async fn a_seat_picks_its_game_under_the_rules() {
    let (w, app, [ann, bob, cyd]) = lobby_host("lobby-games").await;
    let r = call(&app, "POST", "/api/games", &ann, r#"{"name":"zz"}"#).await;
    assert_eq!(r.status(), StatusCode::CREATED);
    let only_ww = json!({"games": ["ww"]});
    let l = made(&app, &ann, json!({"seats": [{}, {"fixed": "ww"}], "rules": only_ww})).await;
    assert_eq!(seat(&app, &l, 1, "claim", &bob, "").await.0, 200);
    assert_eq!(seat(&app, &l, 2, "claim", &cyd, "").await.0, 200);
    let (status, v) = seat(&app, &l, 1, "game", &bob, r#"{"catalogue":"WW"}"#).await;
    assert_eq!(status, 200, "{v}");
    let two = content_id(b"world version 2");
    assert_eq!(v["seats"][0]["game"], json!({"catalogue": "ww", "version": "2", "apworld": two}));
    assert_eq!(v["seats"][0]["game_name"], "Wind Waker");
    let (status, v) = seat(&app, &l, 1, "game", &bob, r#"{"catalogue":"zz"}"#).await;
    assert_eq!(status, 403, "not in the list: {v}");
    let up =
        stored(&w, Kind::Apworld, b"my own world", json!({"name": "mine.apworld", "module": "ww"}));
    let pick_up = json!({"upload": up.await["id"]}).to_string();
    assert_eq!(seat(&app, &l, 1, "game", &bob, &pick_up).await.0, 400, "no uploads in a lobby");
    assert_eq!(seat(&app, &l, 2, "game", &cyd, r#"{"catalogue":"ww"}"#).await.0, 409, "fixed");
    assert_eq!(seat(&app, &l, 1, "game", &cyd, r#"{"catalogue":"ww"}"#).await.0, 403, "not hers");
    assert_eq!(seat(&app, &l, 1, "ready", &bob, "").await.0, 200);
    assert_eq!(seat(&app, &l, 1, "game", &bob, r#"{"catalogue":"ww"}"#).await.0, 409, "ready");

    let l = made(&app, &ann, json!({"seats": [{}], "rules": {"games": null}})).await;
    assert_eq!(seat(&app, &l, 1, "claim", &bob, "").await.0, 200);
    let (status, v) = seat(&app, &l, 1, "game", &bob, r#"{"catalogue":"zz"}"#).await;
    assert_eq!(status, 400, "zz has no live version: {v}");

    // `ww` is not approved yet: only its owner ann may use it, so in bob's lobby nobody can,
    // as the multiworld is generated as its host.
    let fixed = json!({"seats": [{"fixed": "ww"}]}).to_string();
    let (status, v) = ask(&app, "POST", "/api/lobbies", &bob, &fixed).await;
    assert_eq!(status, 400, "{v}");
    let bobs = made(&app, &bob, json!({"seats": [{}]})).await;
    assert_eq!(seat(&app, &bobs, 1, "claim", &ann, "").await.0, 200);
    let (status, v) = seat(&app, &bobs, 1, "game", &ann, r#"{"catalogue":"ww"}"#).await;
    assert_eq!(status, 400, "not the host's to use: {v}");
}

/// The options route shows a seat's declarations once it has a game; its holder sets values
/// each checked against them (400 naming the option), values equal to their default are
/// dropped, and a ready seat's options are fixed until it unreadies.
#[tokio::test]
async fn options_are_checked_against_the_worlds_declarations() {
    let (_w, app, [ann, bob, cyd], ran) = lobby_host_steps("lobby-options").await;
    let l = made(&app, &ann, json!({"seats": [{}], "rules": {"games": null}})).await;
    assert_eq!(seat(&app, &l, 1, "claim", &bob, "").await.0, 200);
    let opts = "/seats/1/options";
    assert_eq!(on(&app, &l, "GET", opts, As::Account(&cyd), "").await.0, 409, "no game yet");
    let early = json!({"name": "Early", "options": {"swords": 2}}).to_string();
    let (status, v) = seat(&app, &l, 1, "options", &bob, &early).await;
    assert_eq!(status, 409, "{v}");
    assert!(says(&v, "pick a game first"), "{v}");
    let (status, v) = seat(&app, &l, 1, "options", &bob, r#"{"name":"Early","options":{}}"#).await;
    assert_eq!((status, v["seats"][0]["name"].as_str()), (200, Some("Early")), "the name alone");
    assert_eq!(seat(&app, &l, 1, "ready", &bob, "").await.0, 409, "no game yet");
    assert_eq!(seat(&app, &l, 1, "game", &bob, r#"{"catalogue":"ww"}"#).await.0, 200);
    let (status, v) = on(&app, &l, "GET", opts, As::Account(&cyd), "").await;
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
        let (status, v) = seat(&app, &l, 1, "options", &bob, &body).await;
        assert_eq!(status, 400, "{options}: {v}");
        assert!(says(&v, want), "{options}: {v}");
    }
    for name in ["", "  ", "seventeen chars!!", "a\tb"] {
        let body = json!({"name": name, "options": {}}).to_string();
        assert_eq!(seat(&app, &l, 1, "options", &bob, &body).await.0, 400, "{name:?}");
    }
    let good = json!({"death_link": true, "goal": "ganon", "swords": 3, "balance": "normal",
                      "local": ["b"], "start": {"Bow": 1}, "note": "hi"});
    let body = json!({"name": " Bob ", "options": good}).to_string();
    assert_eq!(seat(&app, &l, 1, "options", &cyd, &body).await.0, 403, "not hers");
    let (status, v) = seat(&app, &l, 1, "options", &bob, &body).await;
    assert_eq!(status, 200, "{v}");
    let mut kept = good.clone();
    kept.as_object_mut().unwrap().remove("goal");
    assert_eq!((&v["seats"][0]["options"], v["seats"][0]["name"].as_str()), (&kept, Some("Bob")));
    assert_eq!(seat(&app, &l, 1, "ready", &cyd, "").await.0, 403);
    let (status, v) = seat(&app, &l, 1, "ready", &bob, "").await;
    assert_eq!((status, v["seats"][0]["ready"].as_bool()), (200, Some(true)));
    assert_eq!(seat(&app, &l, 1, "options", &bob, &body).await.0, 409, "ready");
    let (status, v) = seat(&app, &l, 1, "unready", &bob, "").await;
    assert_eq!((status, v["seats"][0]["ready"].as_bool()), (200, Some(false)));
    let fewer = json!({"name": "Bob", "options": {"swords": 2}}).to_string();
    let (status, v) = seat(&app, &l, 1, "options", &bob, &fewer).await;
    assert_eq!((status, &v["seats"][0]["options"]), (200, &json!({"swords": 2})), "replaced");
    assert_eq!(on(&app, &l, "GET", opts, As::Account(&cyd), "").await.0, 200);
    // The declarations were read once for this world file, then kept.
    let reads = ran.lock().unwrap().iter().filter(|s| s.starts_with("options")).count();
    assert_eq!(reads, 1);
}

/// The host edits a held seat's options and locks options (doc 09 section 4.8): while locked a
/// holder cannot change its game or options or unready, but can still ready, and the host can
/// still edit a seat that is not ready; unlocking makes every seat not ready. Only the host
/// locks.
#[tokio::test]
async fn the_host_edits_seat_options_and_locks_them() {
    let (_w, app, [ann, bob, cyd]) = lobby_host("lobby-lock").await;
    let l = made(&app, &ann, json!({"seats": [{}, {"fixed": "ww"}]})).await;
    assert_eq!(seat(&app, &l, 1, "claim", &bob, "").await.0, 200);
    assert_eq!(seat(&app, &l, 2, "claim", &cyd, "").await.0, 200);
    assert_eq!(seat(&app, &l, 1, "game", &bob, r#"{"catalogue":"ww"}"#).await.0, 200);
    let hosts = json!({"name": "Bobby", "options": {"swords": 4}}).to_string();
    let (status, v) = seat(&app, &l, 1, "options", &ann, &hosts).await;
    assert_eq!(status, 200, "the host edits a held seat: {v}");
    assert_eq!(
        (v["seats"][0]["name"].as_str(), &v["seats"][0]["options"]),
        (Some("Bobby"), &json!({"swords": 4}))
    );
    assert_eq!(on(&app, &l, "POST", "/lock", As::Account(&bob), "").await.0, 403, "only the host");
    let (status, v) = on(&app, &l, "POST", "/lock", As::Account(&ann), "").await;
    assert_eq!((status, v["options_locked"].as_bool()), (200, Some(true)), "{v}");
    let mine = json!({"name": "Bob", "options": {}}).to_string();
    let (status, v) = seat(&app, &l, 1, "options", &bob, &mine).await;
    assert_eq!(status, 409, "{v}");
    assert!(says(&v, "locked"), "{v}");
    assert_eq!(seat(&app, &l, 1, "game", &bob, r#"{"catalogue":"ww"}"#).await.0, 409, "locked");
    let again = json!({"name": "Bobby", "options": {"swords": 3}}).to_string();
    assert_eq!(seat(&app, &l, 1, "options", &ann, &again).await.0, 200, "the host still edits");
    assert_eq!(seat(&app, &l, 1, "ready", &bob, "").await.0, 200, "ready while locked");
    assert_eq!(seat(&app, &l, 2, "ready", &cyd, "").await.0, 200);
    assert_eq!(seat(&app, &l, 1, "unready", &bob, "").await.0, 409, "no unready while locked");
    assert_eq!(seat(&app, &l, 1, "options", &ann, &again).await.0, 409, "not a ready seat");
    let (status, v) = on(&app, &l, "POST", "/unlock", As::Account(&ann), "").await;
    assert_eq!((status, v["options_locked"].as_bool()), (200, Some(false)), "{v}");
    let ready: Vec<_> = v["seats"].as_array().unwrap().iter().map(|s| s["ready"].clone()).collect();
    assert_eq!(ready, [json!(false), json!(false)], "unlocking revokes ready");
    assert_eq!(seat(&app, &l, 1, "options", &bob, &mine).await.0, 200);
}

/// Waits for world `id` to finish; its status.
async fn done(w: &Worlds, id: &str) -> Value {
    for _ in 0..500 {
        let status = read_status(w, id).await.unwrap();
        if status["status"] == "done" {
            return status;
        }
        assert!(status["status"] != "failed", "{status}");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("world {id} did not finish");
}

/// A lobby of a fixed `ww` seat ann holds and a player's-choice seat bob holds, both on
/// `ww`, both ready.
async fn ready_lobby(app: &Router, ann: &str, bob: &str) -> Link {
    let l = made(app, ann, json!({"seats": [{"fixed": "ww"}, {}]})).await;
    assert_eq!(seat(app, &l, 1, "claim", ann, "").await.0, 200);
    assert_eq!(seat(app, &l, 2, "claim", bob, "").await.0, 200);
    assert_eq!(seat(app, &l, 2, "game", bob, r#"{"catalogue":"ww"}"#).await.0, 200);
    for (n, who) in [(1, ann), (2, bob)] {
        assert_eq!(seat(app, &l, n, "ready", who, "").await.0, 200);
    }
    l
}

/// Every seat held, picked and ready: the host (only) generates. Each seat's player file is
/// `{"name", "game", <game>: {options}}`, the world is the host's and uses the pinned
/// version, and the lobby is started with its world's id.
#[tokio::test]
async fn the_host_generates_the_multiworld_once_every_seat_is_ready() {
    let (w, app, [ann, bob, _]) = lobby_host("lobby-generate").await;
    let l = made(&app, &ann, json!({"seats": [{"fixed": "ww"}, {}]})).await;
    assert_eq!(seat(&app, &l, 1, "claim", &ann, "").await.0, 200);
    assert_eq!(seat(&app, &l, 2, "claim", &bob, "").await.0, 200);
    assert_eq!(seat(&app, &l, 2, "game", &bob, r#"{"catalogue":"ww"}"#).await.0, 200);
    let body = json!({"name": "Bobby", "options": {"swords": 2}}).to_string();
    assert_eq!(seat(&app, &l, 2, "options", &bob, &body).await.0, 200);
    let (status, v) = on(&app, &l, "POST", "/generate", As::Account(&ann), "").await;
    assert_eq!(status, 409, "{v}");
    assert!(says(&v, "seat 1 is not ready"), "{v}");
    for (n, who) in [(1, &ann), (2, &bob)] {
        assert_eq!(seat(&app, &l, n, "ready", who, "").await.0, 200);
    }
    assert_eq!(
        on(&app, &l, "POST", "/generate", As::Account(&bob), "").await.0,
        403,
        "only the host"
    );
    let (status, v) = on(&app, &l, "POST", "/generate", As::Account(&ann), "").await;
    assert_eq!(status, 200, "{v}");
    assert_eq!(v["state"], "started");
    let world = v["world"].as_str().unwrap().to_owned();
    assert_eq!(seat(&app, &l, 2, "unready", &bob, "").await.0, 409, "started");
    assert_eq!(on(&app, &l, "POST", "/generate", As::Account(&ann), "").await.0, 409, "started");

    let status = done(&w, &world).await;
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
    let view = read(&app, &l, &bob).await;
    assert_eq!((view["world"].clone(), view["state"].clone()), (json!(world), json!("started")));
    // Bob is not the world's owner, yet the lobby shows him where it is.
    assert_eq!(view["room"]["status"], "done", "{view}");
    // The room keeps the lobby's key, so the join link stays its address (doc 09 section 4.2).
    assert_eq!(view["room"]["room_key"], json!(l.key), "{view}");
    assert!(view["room"].get("owner").is_none(), "{view}");
}

/// Generating is refused (409) when a catalogue seat's pinned version is no longer the newest
/// live one (and those seats are unreadied), and when two seats share a connection name.
#[tokio::test]
async fn generating_is_refused_for_a_stale_version_or_a_shared_name() {
    let (w, app, [ann, bob, _]) = lobby_host("lobby-refused").await;
    let l = ready_lobby(&app, &ann, &bob).await;
    assert_eq!(seat(&app, &l, 2, "unready", &bob, "").await.0, 200);
    let same = json!({"name": "ANN", "options": {}}).to_string();
    assert_eq!(seat(&app, &l, 2, "options", &bob, &same).await.0, 200);
    assert_eq!(seat(&app, &l, 2, "ready", &bob, "").await.0, 200);
    let (status, v) = on(&app, &l, "POST", "/generate", As::Account(&ann), "").await;
    assert_eq!(status, 409, "{v}");
    assert!(says(&v, "two seats use the connection name"), "{v}");

    assert_eq!(seat(&app, &l, 2, "unready", &bob, "").await.0, 200);
    let name = json!({"name": "bob", "options": {}}).to_string();
    assert_eq!(seat(&app, &l, 2, "options", &bob, &name).await.0, 200);
    assert_eq!(seat(&app, &l, 2, "ready", &bob, "").await.0, 200);
    let three = stored(
        &w,
        Kind::Apworld,
        b"world version 3",
        json!({"name": "ww.apworld", "module": "ww"}),
    );
    let req = json!({"version": "3", "apworld": three.await["id"]}).to_string();
    assert_eq!(call(&app, "POST", "/api/games/ww/versions", &ann, &req).await.status(), 201);
    assert_eq!(checked(&w, "3").await.state, log::VersionState::Live);
    let (status, v) = on(&app, &l, "POST", "/generate", As::Account(&ann), "").await;
    assert_eq!(status, 409, "{v}");
    assert!(says(&v, "\"ww\" has a newer version (3)"), "{v}");
    let view = read(&app, &l, &ann).await;
    let ready: Vec<_> =
        view["seats"].as_array().unwrap().iter().map(|s| s["ready"].clone()).collect();
    assert_eq!(ready, [json!(false), json!(false)], "both ww seats are unreadied");
    assert_eq!(view["state"], "open");
}

/// A generate whose world was never queued leaves the lobby recoverable: when queueing fails
/// it opens again with the reason; when the process stopped after recording the world (no
/// status), a reader opens it again once `lobby_start_grace_secs` passed, not before; a world
/// whose generation failed opens it again too. Each time the host can generate again.
/// Fails without [`crate::lobbies`]' `settled` or the reopen after a failed queue.
#[tokio::test]
async fn a_generate_that_made_no_world_opens_the_lobby_again() {
    let (w, app, [ann, bob, _]) = lobby_host("lobby-recover").await;
    let l = ready_lobby(&app, &ann, &bob).await;
    let generate = |l: Link| {
        let (app, ann) = (app.clone(), ann.clone());
        async move { on(&app, &l, "POST", "/generate", As::Account(&ann), "").await }
    };

    // The queue fails: answered as such, and the lobby is open again with the reason.
    mem_store(&w).fail_job_puts_for_tests(usize::MAX);
    let (status, v) = generate(l.clone()).await;
    assert_eq!(status, 500, "{v}");
    mem_store(&w).fail_job_puts_for_tests(0);
    let view = read(&app, &l, &ann).await;
    assert_eq!((view["state"].as_str(), &view["world"]), (Some("open"), &Value::Null), "{view}");
    assert!(view["error"].is_string(), "{view}");

    // A generate that stopped between recording its world and queueing it.
    let lost = w.fresh_world_id();
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap();
    edit_stored(&w, &l.key, |d| {
        (d["state"], d["world"], d["started_at"]) =
            (json!("started"), json!(lost), json!(now.as_secs()));
    })
    .await;
    let view = read(&app, &l, &ann).await;
    assert_eq!(view["state"], "started", "within the grace the generate may still be queueing");
    edit_stored(&w, &l.key, |d| {
        let grace = Limits::DESIGN.lobby_start_grace_secs;
        d["started_at"] = json!(now.as_secs() - grace);
    })
    .await;
    let view = read(&app, &l, &bob).await;
    assert_eq!((view["state"].as_str(), &view["world"]), (Some("open"), &Value::Null), "{view}");
    assert!(says(&view["error"], "never queued"), "{view}");

    // Generated, then the generation failed: open again, and a new generate works.
    let (status, v) = generate(l.clone()).await;
    assert_eq!(status, 200, "{v}");
    let world = v["world"].as_str().unwrap().to_owned();
    let mut status = done(&w, &world).await;
    (status["status"], status["error"]) = (json!("failed"), json!("boom"));
    w.db().job_put(&world, log::JobState::Failed, &status.to_string()).await.unwrap();
    let view = read(&app, &l, &ann).await;
    assert_eq!(view["state"], "open", "{view}");
    assert!(says(&view["error"], "boom"), "{view}");
    let (status, v) = generate(l.clone()).await;
    assert_eq!(status, 200, "{v}");
    // Queued under a new id (the stand-in generator makes one seed, so it is not run to the
    // end: a second room of one seed is refused).
    let again = v["world"].as_str().unwrap();
    assert_ne!(again, world, "a new world");
    assert!(w.db().job_status(again).await.unwrap().is_some(), "queued");
}

/// Each accepted change bumps the revision by one, and a read answers the revision it read,
/// so a client can drop an answer older than the one it shows.
#[tokio::test]
async fn every_answer_carries_the_lobbys_revision() {
    let (_w, app, [ann, bob, _]) = lobby_host("lobby-rev").await;
    let l = made(&app, &ann, json!({"seats": [{}]})).await;
    let mut revs = vec![read(&app, &l, &bob).await["rev"].as_u64().unwrap()];
    for (what, body) in
        [("claim", ""), ("game", r#"{"catalogue":"ww"}"#), ("ready", ""), ("unready", "")]
    {
        let (status, v) = seat(&app, &l, 1, what, &bob, body).await;
        assert_eq!(status, 200, "{what}: {v}");
        revs.push(v["rev"].as_u64().unwrap());
    }
    assert_eq!(revs, [0, 1, 2, 3, 4]);
    assert_eq!(seat(&app, &l, 1, "unready", &ann, "").await.0, 403, "a refused change");
    assert_eq!(read(&app, &l, &bob).await["rev"], 4, "writes nothing");
}

/// One account hosts at most `lobby_open_per_account_max` open lobbies (409 past it); a
/// started one stops counting, and an open one unchanged for `lobby_idle_expiry_secs` is
/// gone and stops counting.
#[tokio::test]
async fn open_lobbies_are_capped_per_account_and_expire_when_idle() {
    let (w, app, [ann, bob, _]) = lobby_host("lobby-cap").await;
    let max = Limits::DESIGN.lobby_open_per_account_max;
    let mut links = Vec::new();
    for _ in 0..max {
        links.push(made(&app, &ann, json!({"seats": [{}]})).await);
    }
    let one = json!({"seats": [{}]}).to_string();
    let (status, v) = ask(&app, "POST", "/api/lobbies", &ann, &one).await;
    assert_eq!(status, 409, "{v}");
    assert!(says(&v, &format!("{max} open lobbies")), "{v}");
    assert_eq!(ask(&app, "POST", "/api/lobbies", &bob, &one).await.0, 201, "per account");
    let idle = Duration::from_secs(Limits::DESIGN.lobby_idle_expiry_secs);
    mem_store(&w).age_lobby_for_tests(&links[0].key, idle);
    assert_eq!(on(&app, &links[0], "GET", "", As::Account(&ann), "").await.0, 404, "expired");
    assert_eq!(ask(&app, "POST", "/api/lobbies", &ann, &one).await.0, 201, "it stopped counting");
}

/// Another claim of the same seat lands between this claim's read and its write: this one
/// reads again and is refused, so the seat keeps exactly one holder. Fails if the store's
/// revision check or the claim's recheck is removed.
#[tokio::test]
async fn a_claim_behind_another_of_the_same_seat_is_refused() {
    let (w, app, [ann, bob, _]) = lobby_host("lobby-race-claim").await;
    let l = made(&app, &ann, json!({"seats": [{}, {}]})).await;
    mem_store(&w).before_next_lobby_put_for_tests(|doc| {
        let mut d: Value = serde_json::from_str(doc).unwrap();
        d["seats"][0]["holder"] = json!({"id": "pw:cyd", "name": "cyd"});
        d["seats"][0]["name"] = json!("cyd");
        d.to_string()
    });
    let (status, v) = seat(&app, &l, 1, "claim", &bob, "").await;
    assert_eq!(status, 409, "{v}");
    assert!(says(&v, "taken"), "{v}");
    let v = read(&app, &l, &ann).await;
    assert_eq!(v["seats"][0]["player"], "cyd", "the first claim stands: {v}");
}

/// The same caller's claim of another seat lands between this claim's read and its write:
/// this one is refused, so one caller never holds two seats.
#[tokio::test]
async fn one_caller_claiming_two_seats_at_once_gets_one() {
    let (w, app, [ann, bob, _]) = lobby_host("lobby-race-two").await;
    let l = made(&app, &ann, json!({"seats": [{}, {}]})).await;
    mem_store(&w).before_next_lobby_put_for_tests(|doc| {
        let mut d: Value = serde_json::from_str(doc).unwrap();
        d["seats"][1]["holder"] = json!({"id": "pw:bob", "name": "bob"});
        d.to_string()
    });
    let (status, v) = seat(&app, &l, 1, "claim", &bob, "").await;
    assert_eq!(status, 409, "{v}");
    assert!(says(&v, "already hold a seat"), "{v}");
    let v = read(&app, &l, &bob).await;
    let you: Vec<_> = v["seats"].as_array().unwrap().iter().map(|s| s["you"].clone()).collect();
    assert_eq!(you, [json!(false), json!(true)]);
}

/// Many callers claiming one seat at once, on several threads: exactly one gets it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn simultaneous_claims_of_one_seat_leave_one_holder() {
    let (_w, app, [ann, _, _]) = lobby_host("lobby-race-many").await;
    let l = made(&app, &ann, json!({"seats": [{}]})).await;
    let tries: Vec<_> = (0..8)
        .map(|i| {
            let (app, l) = (app.clone(), l.clone());
            tokio::spawn(async move {
                let name = json!({"name": format!("guest{i}")}).to_string();
                seat_as(&app, &l, 1, "claim", As::Guest(""), &name).await.0
            })
        })
        .collect();
    let mut codes = Vec::new();
    for t in tries {
        codes.push(t.await.unwrap());
    }
    codes.sort_unstable();
    assert_eq!(codes.iter().filter(|c| **c == 200).count(), 1, "{codes:?}");
    assert!(codes.iter().all(|c| *c == 200 || *c == 409), "{codes:?}");
    let held = read(&app, &l, &ann).await["seats"][0]["player"].clone();
    assert!(held.is_string(), "{held}");
}

/// Two generates at once queue one world: one is answered 200, the other 409, and the lobby
/// names the one world.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_generates_at_once_queue_one_world() {
    let (w, app, [ann, bob, _]) = lobby_host("lobby-race-generate").await;
    let l = ready_lobby(&app, &ann, &bob).await;
    let go = || {
        let (app, l, ann) = (app.clone(), l.clone(), ann.clone());
        tokio::spawn(async move { on(&app, &l, "POST", "/generate", As::Account(&ann), "").await })
    };
    let (one, two) = (go(), go());
    let (one, two) = (one.await.unwrap(), two.await.unwrap());
    let mut codes = [one.0, two.0];
    codes.sort_unstable();
    assert_eq!(codes, [200, 409], "{one:?} {two:?}");
    let won = if one.0 == 200 { one.1 } else { two.1 };
    let world = won["world"].as_str().unwrap().to_owned();
    done(&w, &world).await;
    assert_eq!(read(&app, &l, &ann).await["world"], json!(world));
}

/// A second generate landing between this generate's checks and its write: this one is
/// refused and queues nothing. Fails without the store's revision check or the recheck
/// inside the change.
#[tokio::test]
async fn a_generate_behind_another_queues_nothing() {
    let (w, app, [ann, bob, _]) = lobby_host("lobby-race-generate-2").await;
    let l = ready_lobby(&app, &ann, &bob).await;
    let other = w.fresh_world_id();
    let first = other.clone();
    let at = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
    mem_store(&w).before_next_lobby_put_for_tests(move |doc| {
        let mut d: Value = serde_json::from_str(doc).unwrap();
        (d["state"], d["world"], d["started_at"]) = (json!("started"), json!(first), json!(at));
        d.to_string()
    });
    let (status, v) = on(&app, &l, "POST", "/generate", As::Account(&ann), "").await;
    assert_eq!(status, 409, "{v}");
    let view = read(&app, &l, &ann).await;
    assert_eq!(view["world"], json!(other), "the first generate's world stands");
    assert_eq!(w.db().job_status(&other).await.unwrap(), None, "nothing was queued here");
}

/// The holder leaves while its pick is waiting on the catalogue: the pick reads again, finds
/// the seat no longer its own, and is refused; the seat stays free with no game. Fails if the
/// store's revision check or the pick's recheck inside the change is removed.
#[tokio::test]
async fn a_pick_behind_its_holders_leave_does_not_land() {
    let (w, app, [ann, bob, _]) = lobby_host("lobby-race-pick").await;
    let l = made(&app, &ann, json!({"seats": [{}]})).await;
    assert_eq!(seat(&app, &l, 1, "claim", &bob, "").await.0, 200);
    mem_store(&w).before_next_lobby_put_for_tests(|doc| {
        let mut d: Value = serde_json::from_str(doc).unwrap();
        (d["seats"][0]["holder"], d["seats"][0]["name"]) = (Value::Null, json!(""));
        d.to_string()
    });
    let (status, v) = seat(&app, &l, 1, "game", &bob, r#"{"catalogue":"ww"}"#).await;
    assert_eq!(status, 403, "{v}");
    let s = &read(&app, &l, &ann).await["seats"][0];
    assert_eq!((&s["player"], &s["game"]), (&Value::Null, &Value::Null), "{s}");
}

/// A change that keeps losing to others gives up after `lobby_write_tries` reads with 409,
/// having written nothing; the next one lands.
#[tokio::test]
async fn a_change_that_keeps_losing_gives_up_with_409() {
    let (w, app, [ann, bob, _]) = lobby_host("lobby-race-tries").await;
    let l = made(&app, &ann, json!({"seats": [{}]})).await;
    mem_store(&w).lose_lobby_puts_for_tests(Limits::DESIGN.lobby_write_tries);
    let (status, v) = seat(&app, &l, 1, "claim", &bob, "").await;
    assert_eq!(status, 409, "{v}");
    assert!(says(&v, "kept changing"), "{v}");
    let v = read(&app, &l, &ann).await;
    assert_eq!((v["rev"].as_u64(), &v["seats"][0]["player"]), (Some(0), &Value::Null));
    assert_eq!(seat(&app, &l, 1, "claim", &bob, "").await.0, 200);
}

/// A generate still storing its files past `lobby_start_grace_secs` is not taken as lost: its
/// world is reserved first, so a reader leaves the lobby started and a second generate is
/// refused; the first then queues the one multiworld. Before the reservation the reader
/// reopened the lobby and both generates queued a world.
#[tokio::test]
async fn a_slow_generate_is_not_reopened_and_makes_one_multiworld() {
    let (w, app, [ann, bob, _]) = lobby_host("lobby-slow-generate").await;
    let l = ready_lobby(&app, &ann, &bob).await;
    let (entered, held) = tokio::sync::oneshot::channel();
    let (release, wait) = tokio::sync::oneshot::channel();
    *w.lobby_hold.lock().unwrap() = Some((entered, wait));
    let first = {
        let (app, l, ann) = (app.clone(), l.clone(), ann.clone());
        tokio::spawn(async move { on(&app, &l, "POST", "/generate", As::Account(&ann), "").await })
    };
    held.await.unwrap();
    // Storing has taken longer than the grace.
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap();
    let grace = Limits::DESIGN.lobby_start_grace_secs;
    edit_stored(&w, &l.key, |d| d["started_at"] = json!(now.as_secs() - grace - 1)).await;
    let view = read(&app, &l, &bob).await;
    assert_eq!(view["state"], "started", "a generate in flight is not reopened: {view}");
    let (status, v) = on(&app, &l, "POST", "/generate", As::Account(&ann), "").await;
    assert_eq!(status, 409, "no second multiworld: {v}");
    release.send(()).unwrap();
    let (status, v) = first.await.unwrap();
    assert_eq!(status, 200, "{v}");
    let world = v["world"].as_str().unwrap().to_owned();
    done(&w, &world).await;
    assert_eq!(read(&app, &l, &ann).await["world"], json!(world));
}

/// A lobby opened again by a reader while its generate was storing files makes that generate
/// stop before queueing: the lobby no longer names its world.
#[tokio::test]
async fn a_generate_whose_lobby_reopened_meanwhile_queues_nothing() {
    let (w, app, [ann, bob, _]) = lobby_host("lobby-reopened-generate").await;
    let l = ready_lobby(&app, &ann, &bob).await;
    let (entered, held) = tokio::sync::oneshot::channel();
    let (release, wait) = tokio::sync::oneshot::channel();
    *w.lobby_hold.lock().unwrap() = Some((entered, wait));
    let first = {
        let (app, l, ann) = (app.clone(), l.clone(), ann.clone());
        tokio::spawn(async move { on(&app, &l, "POST", "/generate", As::Account(&ann), "").await })
    };
    held.await.unwrap();
    edit_stored(&w, &l.key, |d| {
        (d["state"], d["world"], d["started_at"]) = (json!("open"), Value::Null, Value::Null);
    })
    .await;
    release.send(()).unwrap();
    let (status, v) = first.await.unwrap();
    assert_eq!(status, 409, "{v}");
    assert!(says(&v, "changed while the multiworld was being prepared"), "{v}");
    let view = read(&app, &l, &ann).await;
    assert_eq!((view["state"].as_str(), &view["world"]), (Some("open"), &Value::Null));
}

/// The join routes are rate-limited per address like the other writes: a caller with no
/// session gets 429 past the burst. Fails if the join routes lose the write limit.
#[tokio::test]
async fn join_route_writes_past_the_burst_get_429() {
    let (_w, app, [ann, _, _]) = lobby_host("lobby-rate").await;
    let l = made(&app, &ann, json!({"seats": [{}]})).await;
    let mut first_429 = None;
    for i in 0..400 {
        let (status, _) = seat_as(&app, &l, 1, "claim", As::Guest(""), r#"{"name":"g"}"#).await;
        assert!(matches!(status, 200 | 409 | 429), "{status}");
        if status == 429 {
            first_429 = Some(i);
            break;
        }
    }
    assert!(first_429.is_some(), "never limited");
    // Reads are not writes.
    assert_eq!(on(&app, &l, "GET", "", As::Guest(""), "").await.0, 200);
}

/// A lobby opened again after its generation failed counts toward its host's cap of open
/// lobbies: reopening is always allowed (the players' seats are kept, even past the cap), and
/// it counts, so the host cannot make another until one is generated or expires.
#[tokio::test]
async fn a_reopened_lobby_counts_toward_the_hosts_cap() {
    let (w, app, [ann, bob, _]) = lobby_host("lobby-reopen-cap").await;
    let l = ready_lobby(&app, &ann, &bob).await;
    let (status, v) = on(&app, &l, "POST", "/generate", As::Account(&ann), "").await;
    assert_eq!(status, 200, "{v}");
    let world = v["world"].as_str().unwrap().to_owned();
    // One under the cap while the lobby is started.
    let max = Limits::DESIGN.lobby_open_per_account_max;
    for _ in 0..max - 1 {
        made(&app, &ann, json!({"seats": [{}]})).await;
    }
    let mut status = done(&w, &world).await;
    (status["status"], status["error"]) = (json!("failed"), json!("boom"));
    w.db().job_put(&world, log::JobState::Failed, &status.to_string()).await.unwrap();
    assert_eq!(read(&app, &l, &ann).await["state"], "open", "reopened");
    // The reopened lobby is the one that fills the cap.
    let one = json!({"seats": [{}]}).to_string();
    let (status, v) = ask(&app, "POST", "/api/lobbies", &ann, &one).await;
    assert_eq!(status, 409, "{v}");
    assert!(says(&v, &format!("{max} open lobbies")), "{v}");
}

/// The sweep removes expired open lobbies and started ones past `lobby_started_keep_secs`,
/// whoever hosts them, without waiting for that host's next create.
#[tokio::test]
async fn the_sweep_removes_expired_and_old_started_lobbies() {
    let (w, app, [ann, bob, _]) = lobby_host("lobby-sweep").await;
    let idle = made(&app, &ann, json!({"seats": [{}]})).await;
    let fresh = made(&app, &ann, json!({"seats": [{}]})).await;
    let started = ready_lobby(&app, &ann, &bob).await;
    let (status, v) = on(&app, &started, "POST", "/generate", As::Account(&ann), "").await;
    assert_eq!(status, 200, "{v}");
    done(&w, v["world"].as_str().unwrap()).await;
    let mem = mem_store(&w);
    mem.age_lobby_for_tests(&idle.key, Duration::from_secs(Limits::DESIGN.lobby_idle_expiry_secs));
    crate::lobbies::sweep(&w).await;
    assert_eq!(w.db().lobby_get(&idle.key).await.unwrap(), None, "expired");
    assert!(w.db().lobby_get(&fresh.key).await.unwrap().is_some());
    assert!(w.db().lobby_get(&started.key).await.unwrap().is_some(), "kept for its players");
    mem.age_lobby_for_tests(
        &started.key,
        Duration::from_secs(Limits::DESIGN.lobby_started_keep_secs),
    );
    crate::lobbies::sweep(&w).await;
    assert_eq!(w.db().lobby_get(&started.key).await.unwrap(), None, "old started lobby");
}
