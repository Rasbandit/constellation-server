//! Lobbies (#262): a room before it is generated. Its host makes it with a number of seats,
//! each open or fixed to a catalogue game, and rules for the open ones (which catalogue games,
//! whether a player may upload an `.apworld`). Any signed-in account with its link reads it and
//! claims a free seat; the seat's holder picks its game, sets its connection name and options
//! and says it is ready; the host generates the room once every seat is ready.
//!
//! A lobby is one document in the store ([`log::LobbyStore`]), written whole over the revision
//! it was read at: a change that lost to another reads the lobby again and is tried again, up
//! to `lobby_write_tries` times. Work that waits (the store's catalogue, the sandbox) runs
//! before a change, and the change checks again what it relied on.
//!
//! A seat's game is a catalogue game pinned to its newest live version when picked, or an
//! uploaded `.apworld` (code scan first, as for a catalogue version). Either way its option
//! declarations are read in the sandbox (`ap_gen.py options`) and kept in memory by world file
//! and generator version ([`Declared`]); option values are checked against them here.
//!
//! Generating writes one JSON player file per seat (JSON is YAML), stores each as
//! `PUT /api/yamls` does, and queues the world as `POST /api/worlds` does, owned by the host.

use crate::accounts::Identity;
use crate::checks::Step;
use crate::sandbox::Failure;
use crate::worlds::{Worlds, json_reply};
use axum::Router;
use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Path, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::{get, post, put};
use log::{GameVersion, StoreError};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::{Arc, Mutex, PoisonError};

type Fail = (StatusCode, String);
type Reply = Result<Response, Fail>;

pub(crate) fn routes(l: &config::Limits) -> Router<Arc<Worlds>> {
    let cap = DefaultBodyLimit::max(l.lobby_options_max_bytes);
    Router::new()
        .route("/api/lobbies", post(create))
        .route("/api/lobbies/{id}", get(read))
        .route("/api/lobbies/{id}/seats/{n}/claim", post(claim))
        .route("/api/lobbies/{id}/seats/{n}/leave", post(leave))
        .route("/api/lobbies/{id}/seats/{n}/game", put(pick_game))
        .route(
            "/api/lobbies/{id}/seats/{n}/options",
            get(read_options).merge(put(set_options).layer(cap)),
        )
        .route("/api/lobbies/{id}/seats/{n}/ready", post(ready))
        .route("/api/lobbies/{id}/seats/{n}/unready", post(unready))
        .route("/api/lobbies/{id}/generate", post(generate))
}

/// A lobby as stored.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Lobby {
    /// The host's account name.
    host: String,
    /// The host's account subject: the world's owner. Never shown.
    host_subject: String,
    state: LobbyState,
    /// The world job's id, once generated.
    world: Option<String>,
    rules: Rules,
    seats: Vec<Seat>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum LobbyState {
    Open,
    Started,
}

/// What an open seat may pick.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Rules {
    /// The catalogue games allowed, by name; None: any with a live version.
    games: Option<Vec<String>>,
    /// Whether a player may upload an `.apworld`.
    uploads: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
struct Seat {
    /// The catalogue game the host fixed it to.
    fixed: Option<String>,
    /// The holder's account name.
    player: Option<String>,
    game: Option<SeatGame>,
    /// The game's name as the world registers it.
    game_name: Option<String>,
    /// The connection (slot) name.
    name: String,
    options: Map<String, Value>,
    ready: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
enum SeatGame {
    Catalogue { catalogue: String, version: String, apworld: String },
    Upload { upload: String, file: String },
}

impl SeatGame {
    /// The `.apworld` upload it is.
    fn apworld(&self) -> &str {
        match self {
            Self::Catalogue { apworld, .. } | Self::Upload { upload: apworld, .. } => apworld,
        }
    }
}

fn store_failed(e: &StoreError) -> Fail {
    tracing::error!(error = ?e, "lobbies");
    (StatusCode::INTERNAL_SERVER_ERROR, "internal error (see the server log)".to_owned())
}

fn internal(e: impl core::fmt::Display) -> Fail {
    tracing::error!(error = %e, "lobbies");
    (StatusCode::INTERNAL_SERVER_ERROR, "internal error (see the server log)".to_owned())
}

fn bad(why: impl Into<String>) -> Fail {
    (StatusCode::BAD_REQUEST, why.into())
}

fn conflict(why: impl Into<String>) -> Fail {
    (StatusCode::CONFLICT, why.into())
}

fn forbidden(why: impl Into<String>) -> Fail {
    (StatusCode::FORBIDDEN, why.into())
}

fn no_lobby() -> Fail {
    (StatusCode::NOT_FOUND, "no such lobby".to_owned())
}

fn started() -> Fail {
    conflict("the lobby has started")
}

fn not_holder() -> Fail {
    forbidden("only the seat's holder may do that")
}

/// A new lobby id: 128 random bits as 32 lowercase hex digits.
fn new_id() -> Result<String, Fail> {
    let mut b = [0_u8; 16];
    getrandom::fill(&mut b).map_err(|e| internal(format!("no random source: {e}")))?;
    Ok(crate::hex(&b))
}

fn valid_id(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// Lobby `id` and the revision it was read at, or 404.
async fn load(w: &Worlds, id: &str) -> Result<(u64, Lobby), Fail> {
    if !valid_id(id) {
        return Err(no_lobby());
    }
    let stored = w.db().lobby_get(id).await.map_err(|e| store_failed(&e))?.ok_or_else(no_lobby)?;
    let lobby =
        serde_json::from_str(&stored.doc).map_err(|e| internal(format!("lobby {id}: {e}")))?;
    Ok((stored.rev, lobby))
}

/// Apply `f` to lobby `id` and write it over the revision it was read at; when another change
/// landed in between, read it again and apply `f` again. The lobby as written.
async fn change(
    w: &Worlds,
    id: &str,
    mut f: impl FnMut(&mut Lobby) -> Result<(), Fail>,
) -> Result<Lobby, Fail> {
    for _ in 0..w.limits().lobby_write_tries {
        let (rev, mut lobby) = load(w, id).await?;
        f(&mut lobby)?;
        let doc = serde_json::to_string(&lobby).map_err(internal)?;
        if w.db().lobby_put(id, rev, &doc).await.map_err(|e| store_failed(&e))? {
            return Ok(lobby);
        }
    }
    Err(conflict("the lobby kept changing meanwhile; try again"))
}

/// The seat numbered `n` (from 1), or 404.
fn seat_mut(l: &mut Lobby, n: usize) -> Result<&mut Seat, Fail> {
    let i = n.checked_sub(1).ok_or_else(no_seat)?;
    l.seats.get_mut(i).ok_or_else(no_seat)
}

fn seat(l: &Lobby, n: usize) -> Result<&Seat, Fail> {
    let i = n.checked_sub(1).ok_or_else(no_seat)?;
    l.seats.get(i).ok_or_else(no_seat)
}

fn no_seat() -> Fail {
    (StatusCode::NOT_FOUND, "no such seat".to_owned())
}

fn open(l: &Lobby) -> Result<(), Fail> {
    if l.state == LobbyState::Open { Ok(()) } else { Err(started()) }
}

/// The seat `n`, open and held by `who`.
fn held_by<'a>(l: &'a mut Lobby, n: usize, who: &Identity) -> Result<&'a mut Seat, Fail> {
    open(l)?;
    let s = seat_mut(l, n)?;
    if s.player.as_deref() != Some(who.name.as_str()) {
        return Err(not_holder());
    }
    Ok(s)
}

/// What every lobby route answers.
fn view(id: &str, l: &Lobby, who: &Identity) -> Value {
    let seats: Vec<Value> = l
        .seats
        .iter()
        .enumerate()
        .map(|(i, s)| {
            json!({
                "n": i + 1,
                "fixed": s.fixed,
                "player": s.player,
                "you": s.player.as_deref() == Some(who.name.as_str()),
                "game": s.game,
                "game_name": s.game_name,
                "name": s.name,
                "options": s.options,
                "ready": s.ready,
            })
        })
        .collect();
    json!({
        "id": id,
        "host": l.host,
        "you_host": l.host_subject == who.subject,
        "state": l.state,
        "world": l.world,
        "rules": l.rules,
        "seats": seats,
    })
}

fn answer(id: &str, l: &Lobby, who: &Identity) -> Reply {
    Ok(json_reply(StatusCode::OK, &view(id, l, who)))
}

/// Catalogue game `name`'s name as stored and its newest live version for the server's
/// generator; None when there is no such game, or it has no such version.
async fn newest_live(w: &Worlds, name: &str) -> Result<Option<(String, GameVersion)>, Fail> {
    let db = w.db();
    let Some(game) = db.game_get(name).await.map_err(|e| store_failed(&e))? else {
        return Ok(None);
    };
    let Some(generator) = w.generator() else { return Ok(None) };
    let live = db.version_latest_live(&game.name, generator).await.map_err(|e| store_failed(&e))?;
    Ok(live.map(|v| (game.name, v)))
}

/// Catalogue game `name` pinned to its newest live version, with its name as stored; or 400
/// naming it.
async fn pinned(w: &Worlds, name: &str) -> Result<(String, SeatGame), Fail> {
    let (name, v) = newest_live(w, name)
        .await?
        .ok_or_else(|| bad(format!("{name:?} is no catalogue game with a live version")))?;
    let game = SeatGame::Catalogue {
        catalogue: name.clone(),
        version: v.version,
        apworld: crate::hex(&v.apworld),
    };
    Ok((name, game))
}

/// A world file's id and the generator version its declarations were read with.
type WorldKey = (String, String);

/// The option declarations of the worlds seats picked, by `.apworld` id and generator version,
/// each `{"game": ..., "options": [...]}` as `ap_gen.py options` printed it. At most
/// `lobby_options_cache_max`; past it the oldest read goes first.
#[derive(Debug, Default)]
pub(crate) struct Declared {
    read: Mutex<Kept>,
}

/// The declarations kept, and their keys oldest read first.
#[derive(Debug, Default)]
struct Kept {
    map: BTreeMap<WorldKey, Arc<Value>>,
    order: VecDeque<WorldKey>,
}

impl Declared {
    fn get(&self, key: &WorldKey) -> Option<Arc<Value>> {
        self.read.lock().unwrap_or_else(PoisonError::into_inner).map.get(key).cloned()
    }

    fn put(&self, key: WorldKey, v: Arc<Value>, max: usize) {
        let mut g = self.read.lock().unwrap_or_else(PoisonError::into_inner);
        let Kept { map, order } = &mut *g;
        if map.insert(key.clone(), v).is_none() {
            order.push_back(key);
        }
        while map.len() > max.max(1) {
            let Some(old) = order.pop_front() else { break };
            map.remove(&old);
        }
    }
}

/// What the sandbox's failure is to a player: a world it could not load is 422 with the
/// reason.
fn sandbox_failed(e: Failure, what: &str) -> Fail {
    match e {
        Failure::Refused(why) => (StatusCode::UNPROCESSABLE_ENTITY, format!("{what}: {why}")),
        Failure::Unavailable(why) => (StatusCode::SERVICE_UNAVAILABLE, why),
        Failure::Broken(why) => internal(why),
    }
}

/// The game and option declarations of `.apworld` upload `apworld`.
async fn declarations(w: &Worlds, apworld: &str) -> Result<Arc<Value>, Fail> {
    let key = (apworld.to_owned(), w.generator().unwrap_or_default().to_owned());
    if let Some(found) = w.lobby_options().get(&key) {
        return Ok(found);
    }
    let record = w.apworld_record(apworld).await.map_err(internal)?;
    let record = record.ok_or_else(|| internal(format!("upload {apworld} is missing")))?;
    let module = record["module"].as_str().filter(|m| crate::worlds::valid_module(m));
    let module = module.ok_or_else(|| {
        (StatusCode::UNPROCESSABLE_ENTITY, "the .apworld has no valid module name".to_owned())
    })?;
    let bytes = w.apworld_file(apworld).await.map_err(internal)?;
    let step = Step::Options { module: module.to_owned() };
    let out = w.checks().step(w, &step, &bytes).await;
    let out = out.map_err(|e| sandbox_failed(e, "the world could not be loaded"))?;
    let found: Value = serde_json::from_slice(&out)
        .map_err(|e| internal(format!("the options read printed bad JSON: {e}")))?;
    if !found["game"].is_string() || !found["options"].is_array() {
        return Err(internal("the options read printed no game or options"));
    }
    let found = Arc::new(found);
    w.lobby_options().put(key, Arc::clone(&found), w.limits().lobby_options_cache_max);
    Ok(found)
}

/// The name `game`'s world registers, from its option declarations.
async fn game_name_of(w: &Worlds, game: &SeatGame) -> Result<String, Fail> {
    let found = declarations(w, game.apworld()).await?;
    Ok(found["game"].as_str().unwrap_or_default().to_owned())
}

/// A connection name: trimmed, 1 to `max` characters, no control characters.
fn connection_name(raw: &str, max: usize) -> Result<String, Fail> {
    let t = raw.trim();
    let n = t.chars().count();
    if n == 0 || n > max {
        return Err(bad(format!("the connection name must be 1 to {max} characters")));
    }
    if t.chars().any(char::is_control) {
        return Err(bad("the connection name has a control character"));
    }
    Ok(t.to_owned())
}

#[derive(Deserialize)]
struct NewSeat {
    #[serde(default)]
    fixed: Option<String>,
}

#[derive(Deserialize)]
struct NewRules {
    #[serde(default)]
    games: Option<Vec<String>>,
    #[serde(default)]
    uploads: bool,
}

#[derive(Deserialize)]
struct NewLobby {
    seats: Vec<NewSeat>,
    #[serde(default)]
    rules: Option<NewRules>,
}

/// `POST /api/lobbies`: the caller makes a lobby and is its host (201, the view).
async fn create(State(w): State<Arc<Worlds>>, who: Identity, body: Bytes) -> Reply {
    let new: NewLobby = serde_json::from_slice(&body).map_err(|_| {
        bad("expected {\"seats\": [{\"fixed\": null or a game}], \"rules\": {\"games\": null or [games], \"uploads\": bool}}")
    })?;
    let max = w.limits().lobby_seats_max;
    if new.seats.is_empty() || new.seats.len() > max {
        return Err(bad(format!("a lobby has 1 to {max} seats")));
    }
    let rules = new.rules.unwrap_or(NewRules { games: None, uploads: false });
    let games = match rules.games {
        None => None,
        Some(names) => {
            let mut listed: Vec<String> = Vec::with_capacity(names.len());
            for name in names {
                let (catalogue, _) = pinned(&w, &name).await?;
                if !listed.iter().any(|g| log::game_key(g) == log::game_key(&catalogue)) {
                    listed.push(catalogue);
                }
            }
            Some(listed)
        }
    };
    // Each fixed game once: pinned and its declarations read.
    let mut fixed: BTreeMap<String, Seat> = BTreeMap::new();
    for s in &new.seats {
        if let Some(name) = &s.fixed
            && !fixed.contains_key(&log::game_key(name))
        {
            let (catalogue, game) = pinned(&w, name).await?;
            let game_name = game_name_of(&w, &game).await?;
            let seat = Seat {
                fixed: Some(catalogue),
                game: Some(game),
                game_name: Some(game_name),
                ..Seat::default()
            };
            fixed.insert(log::game_key(name), seat);
        }
    }
    let seats = new
        .seats
        .iter()
        .map(|s| s.fixed.as_ref().map_or_else(Seat::default, |n| fixed[&log::game_key(n)].clone()))
        .collect();
    let lobby = Lobby {
        host: who.name.clone(),
        host_subject: who.subject.clone(),
        state: LobbyState::Open,
        world: None,
        rules: Rules { games, uploads: rules.uploads },
        seats,
    };
    let doc = serde_json::to_string(&lobby).map_err(internal)?;
    // 128 random bits do not collide; a second draw covers a broken random source.
    for _ in 0..2 {
        let id = new_id()?;
        if w.db().lobby_create(&id, &doc).await.map_err(|e| store_failed(&e))? {
            tracing::info!(lobby = id, host = who.name, seats = lobby.seats.len(), "lobby made");
            return Ok(json_reply(StatusCode::CREATED, &view(&id, &lobby, &who)));
        }
    }
    Err(internal("two lobby ids drawn were both taken"))
}

/// `GET /api/lobbies/{id}`: the view, for any account.
async fn read(State(w): State<Arc<Worlds>>, who: Identity, Path(id): Path<String>) -> Reply {
    let (_, lobby) = load(&w, &id).await?;
    let mut out = view(&id, &lobby, &who);
    // Every player needs the room's address, not only the host who owns the world.
    if let Some(world) = &lobby.world {
        out["room"] = w.lobby_world(world).await.unwrap_or(Value::Null);
    }
    Ok(json_reply(StatusCode::OK, &out))
}

/// `POST /api/lobbies/{id}/seats/{n}/claim`: the caller takes a free seat; its connection
/// name starts as the caller's account name.
async fn claim(
    State(w): State<Arc<Worlds>>,
    who: Identity,
    Path((id, n)): Path<(String, usize)>,
) -> Reply {
    let max = w.limits().lobby_name_max_chars;
    let lobby = change(&w, &id, |l| {
        open(l)?;
        seat(l, n)?;
        if l.seats.iter().any(|s| s.player.as_deref() == Some(who.name.as_str())) {
            return Err(conflict("you already hold a seat in this lobby"));
        }
        let s = seat_mut(l, n)?;
        if s.player.is_some() {
            return Err(conflict("the seat is taken"));
        }
        s.player = Some(who.name.clone());
        s.name = who.name.chars().take(max).collect();
        Ok(())
    })
    .await?;
    answer(&id, &lobby, &who)
}

/// `POST /api/lobbies/{id}/seats/{n}/leave`: the holder or the host frees a seat.
async fn leave(
    State(w): State<Arc<Worlds>>,
    who: Identity,
    Path((id, n)): Path<(String, usize)>,
) -> Reply {
    let lobby = change(&w, &id, |l| {
        open(l)?;
        let host = l.host_subject == who.subject;
        let s = seat_mut(l, n)?;
        let holder = s.player.as_deref() == Some(who.name.as_str());
        if !holder && !host {
            return Err(forbidden("only the seat's holder or the host may do that"));
        }
        if s.player.is_none() {
            return Err(conflict("the seat is free"));
        }
        s.player = None;
        s.name.clear();
        s.options.clear();
        s.ready = false;
        if s.fixed.is_none() {
            s.game = None;
            s.game_name = None;
        }
        Ok(())
    })
    .await?;
    answer(&id, &lobby, &who)
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Pick {
    Catalogue { catalogue: String },
    Upload { upload: String },
}

/// The seat may change its game: open, held by `who`, not fixed, not ready.
fn may_pick<'a>(l: &'a mut Lobby, n: usize, who: &Identity) -> Result<&'a mut Seat, Fail> {
    let s = held_by(l, n, who)?;
    if s.fixed.is_some() {
        return Err(conflict("the host fixed this seat's game"));
    }
    if s.ready {
        return Err(conflict("the seat is ready; unready it first"));
    }
    Ok(s)
}

/// `PUT /api/lobbies/{id}/seats/{n}/game`: the holder picks a catalogue game (its newest live
/// version) or an uploaded `.apworld` (scanned first); its options start empty.
async fn pick_game(
    State(w): State<Arc<Worlds>>,
    who: Identity,
    Path((id, n)): Path<(String, usize)>,
    body: Bytes,
) -> Reply {
    let pick: Pick = serde_json::from_slice(&body)
        .map_err(|_| bad("expected {\"catalogue\": game} or {\"upload\": apworld id}"))?;
    let (_, mut before) = load(&w, &id).await?;
    may_pick(&mut before, n, &who)?;
    let rules = before.rules;
    let game = match pick {
        Pick::Catalogue { catalogue } => {
            let allowed = rules.games.as_ref().is_none_or(|list| {
                list.iter().any(|g| log::game_key(g) == log::game_key(&catalogue))
            });
            if !allowed {
                return Err(forbidden(format!("the lobby's rules do not allow {catalogue:?}")));
            }
            pinned(&w, &catalogue).await?.1
        }
        Pick::Upload { upload } => {
            if !rules.uploads {
                return Err(forbidden("the lobby's rules do not allow uploads"));
            }
            uploaded(&w, &upload).await?
        }
    };
    let game_name = game_name_of(&w, &game).await?;
    let lobby = change(&w, &id, |l| {
        let s = may_pick(l, n, &who)?;
        s.game = Some(game.clone());
        s.game_name = Some(game_name.clone());
        s.options.clear();
        Ok(())
    })
    .await?;
    tracing::info!(lobby = id, seat = n, game = game_name, "lobby seat picked a game");
    answer(&id, &lobby, &who)
}

/// An uploaded `.apworld` as a seat's game, once its code scan has no blocking flag (422
/// listing them).
async fn uploaded(w: &Worlds, upload: &str) -> Result<SeatGame, Fail> {
    if !w.has_generation() {
        return Err((StatusCode::SERVICE_UNAVAILABLE, crate::worlds::NO_GENERATION.to_owned()));
    }
    let id = upload.to_ascii_lowercase();
    let record = match crate::manifests::key_of(&id) {
        Some(_) => w.apworld_record(&id).await.map_err(internal)?,
        None => None,
    };
    let record = record.ok_or_else(|| bad("no .apworld upload has that id"))?;
    let bytes = w.apworld_file(&id).await.map_err(internal)?;
    // A scan that cannot run is itself a blocking flag, as for a catalogue version.
    let flags = match w.checks().step(w, &Step::Scan, &bytes).await {
        Ok(out) => serde_json::from_slice::<Vec<Value>>(&out).unwrap_or_else(|_| {
            crate::checks::unscanned("the scan printed something that is not a list")
        }),
        Err(e) => crate::checks::unscanned(&e.to_string()),
    };
    if let Some(why) = crate::checks::blocked(&flags) {
        return Err((
            StatusCode::UNPROCESSABLE_ENTITY,
            format!("the code scan refused this .apworld: {why}"),
        ));
    }
    let file = record["name"].as_str().unwrap_or_default().to_owned();
    Ok(SeatGame::Upload { upload: id, file })
}

/// `GET /api/lobbies/{id}/seats/{n}/options`: the seat's game and its option declarations,
/// for any account; 409 before it has a game.
async fn read_options(
    State(w): State<Arc<Worlds>>,
    _who: Identity,
    Path((id, n)): Path<(String, usize)>,
) -> Reply {
    let (_, lobby) = load(&w, &id).await?;
    let game = seat(&lobby, n)?.game.clone().ok_or_else(|| conflict("the seat has no game yet"))?;
    let found = declarations(&w, game.apworld()).await?;
    Ok(json_reply(StatusCode::OK, &json!({"game": found["game"], "options": found["options"]})))
}

#[derive(Deserialize)]
struct SetOptions {
    name: String,
    #[serde(default)]
    options: Map<String, Value>,
}

/// `PUT /api/lobbies/{id}/seats/{n}/options` with `{"name": ..., "options": {...}}`: the holder
/// sets the connection name and replaces the seat's option values with these, each checked
/// against the declarations (400 naming the option); a value equal to the default is dropped.
/// Before the seat has a game only the name may be set (empty options), else 409.
async fn set_options(
    State(w): State<Arc<Worlds>>,
    who: Identity,
    Path((id, n)): Path<(String, usize)>,
    body: Bytes,
) -> Reply {
    let set: SetOptions = serde_json::from_slice(&body)
        .map_err(|_| bad("expected {\"name\": text, \"options\": {option: value}}"))?;
    let name = connection_name(&set.name, w.limits().lobby_name_max_chars)?;
    let (_, mut before) = load(&w, &id).await?;
    let s = may_set(&mut before, n, &who)?;
    let game = s.game.clone();
    let options = match &game {
        Some(game) => {
            let found = declarations(&w, game.apworld()).await?;
            let decls = found["options"].as_array().map_or(&[][..], Vec::as_slice);
            checked_options(decls, set.options)?
        }
        None if set.options.is_empty() => Map::new(),
        None => return Err(conflict("pick a game first")),
    };
    let lobby = change(&w, &id, |l| {
        let s = may_set(l, n, &who)?;
        if s.game != game {
            return Err(conflict("the seat's game changed meanwhile; try again"));
        }
        s.name.clone_from(&name);
        s.options.clone_from(&options);
        Ok(())
    })
    .await?;
    answer(&id, &lobby, &who)
}

/// The seat may change its options: open, held by `who`, not ready.
fn may_set<'a>(l: &'a mut Lobby, n: usize, who: &Identity) -> Result<&'a mut Seat, Fail> {
    let s = held_by(l, n, who)?;
    if s.ready {
        return Err(conflict("the seat is ready; unready it first"));
    }
    Ok(s)
}

/// `values` checked against `decls`: each key declared and editable, each value of its kind;
/// the ones equal to their default left out.
fn checked_options(
    decls: &[Value],
    values: Map<String, Value>,
) -> Result<Map<String, Value>, Fail> {
    let mut kept = Map::new();
    for (key, value) in values {
        let decl = decls
            .iter()
            .find(|d| d["key"] == key.as_str())
            .ok_or_else(|| bad(format!("{key}: the game has no such option")))?;
        check_value(decl, &value).map_err(|why| bad(format!("{key}: {why}")))?;
        if value != decl["default"] {
            kept.insert(key, value);
        }
    }
    Ok(kept)
}

/// The names in declaration field `field` (`choices`, `valid`); None when it is null.
fn names(decl: &Value, field: &str) -> Option<BTreeSet<String>> {
    decl[field].as_array().map(|a| a.iter().filter_map(Value::as_str).map(str::to_owned).collect())
}

/// Whether `v` is a value of the option `decl` declares; why not when it is not.
fn check_value(decl: &Value, v: &Value) -> Result<(), String> {
    let in_range = |x: i64| {
        let (min, max) =
            (decl["min"].as_i64().unwrap_or(i64::MIN), decl["max"].as_i64().unwrap_or(i64::MAX));
        if (min..=max).contains(&x) { Ok(()) } else { Err(format!("must be {min} to {max}")) }
    };
    let strings = |v: &Value| -> Result<Vec<String>, String> {
        let a = v.as_array().ok_or("must be a list of names")?;
        a.iter()
            .map(|x| {
                x.as_str().map(str::to_owned).ok_or_else(|| "must be a list of names".to_owned())
            })
            .collect()
    };
    let known = |keys: &[String]| -> Result<(), String> {
        let Some(valid) = names(decl, "valid") else { return Ok(()) };
        match keys.iter().find(|k| !valid.contains(*k)) {
            Some(k) => Err(format!("{k:?} is not one of its names")),
            None => Ok(()),
        }
    };
    match decl["kind"].as_str().unwrap_or("other") {
        "toggle" => v.as_bool().map(|_| ()).ok_or_else(|| "must be true or false".to_owned()),
        "choice" => {
            let choice = v.as_str().ok_or("must be one of its choices")?;
            let choices = names(decl, "choices").unwrap_or_default();
            if choices.contains(choice) {
                Ok(())
            } else {
                Err(format!("{choice:?} is not one of its choices"))
            }
        }
        "text_choice" => v.as_str().map(|_| ()).ok_or_else(|| "must be text".to_owned()),
        "range" => in_range(v.as_i64().ok_or("must be a whole number")?),
        "named_range" => {
            let named = decl["names"].as_object();
            if let Some(name) = v.as_str() {
                return if named.is_some_and(|m| m.contains_key(name)) {
                    Ok(())
                } else {
                    Err(format!("{name:?} is not one of its names"))
                };
            }
            let x = v.as_i64().ok_or("must be a whole number or one of its names")?;
            if named.is_some_and(|m| m.values().any(|n| n.as_i64() == Some(x))) {
                return Ok(());
            }
            in_range(x)
        }
        "set" => {
            let keys = strings(v)?;
            let unique: BTreeSet<&String> = keys.iter().collect();
            if unique.len() != keys.len() {
                return Err("lists a name twice".to_owned());
            }
            known(&keys)
        }
        "list" => known(&strings(v)?),
        "dict" => {
            let m = v.as_object().ok_or("must be a mapping")?;
            known(&m.keys().cloned().collect::<Vec<_>>())
        }
        "text" => v.as_str().map(|_| ()).ok_or_else(|| "must be text".to_owned()),
        _ => Err("cannot be changed here".to_owned()),
    }
}

/// `POST /api/lobbies/{id}/seats/{n}/ready`: the holder is ready; 409 without a game.
async fn ready(
    State(w): State<Arc<Worlds>>,
    who: Identity,
    Path((id, n)): Path<(String, usize)>,
) -> Reply {
    let lobby = change(&w, &id, |l| {
        let s = held_by(l, n, &who)?;
        if s.game.is_none() {
            return Err(conflict("the seat has no game yet"));
        }
        s.ready = true;
        Ok(())
    })
    .await?;
    answer(&id, &lobby, &who)
}

/// `POST /api/lobbies/{id}/seats/{n}/unready`: the holder is not ready any more.
async fn unready(
    State(w): State<Arc<Worlds>>,
    who: Identity,
    Path((id, n)): Path<(String, usize)>,
) -> Reply {
    let lobby = change(&w, &id, |l| {
        held_by(l, n, &who)?.ready = false;
        Ok(())
    })
    .await?;
    answer(&id, &lobby, &who)
}

/// Whether every seat is held, has a game and is ready; 409 naming the first that is not.
fn all_ready(l: &Lobby) -> Result<(), Fail> {
    open(l)?;
    for (i, s) in l.seats.iter().enumerate() {
        let n = i + 1;
        if s.player.is_none() {
            return Err(conflict(format!("seat {n} is free")));
        }
        if s.game.is_none() {
            return Err(conflict(format!("seat {n} has no game")));
        }
        if !s.ready {
            return Err(conflict(format!("seat {n} is not ready")));
        }
    }
    Ok(())
}

/// The world's `POST /api/worlds` request and the player files, one per seat, as
/// `(name, JSON)`: `{"name": ..., "game": ..., <game>: {options}}`.
fn world_request(id: &str, l: &Lobby) -> (Value, Vec<(String, Vec<u8>)>) {
    let (mut games, mut catalogue_files, mut uploads) = (Vec::new(), BTreeSet::new(), Vec::new());
    for s in &l.seats {
        if let Some(SeatGame::Catalogue { catalogue, apworld, .. }) = &s.game {
            if !games.contains(catalogue) {
                games.push(catalogue.clone());
            }
            catalogue_files.insert(apworld.clone());
        }
    }
    for s in &l.seats {
        // An upload of a catalogue version's very file comes with its game already.
        if let Some(SeatGame::Upload { upload, .. }) = &s.game
            && !catalogue_files.contains(upload)
            && !uploads.contains(upload)
        {
            uploads.push(upload.clone());
        }
    }
    let files = l
        .seats
        .iter()
        .enumerate()
        .map(|(i, s)| {
            let game = s.game_name.clone().unwrap_or_default();
            let mut doc = Map::new();
            doc.insert("name".to_owned(), json!(s.name));
            doc.insert("game".to_owned(), json!(game));
            doc.insert(game, Value::Object(s.options.clone()));
            let n = i + 1;
            (format!("lobby-{id}-seat-{n}.yaml"), Value::Object(doc).to_string().into_bytes())
        })
        .collect();
    (json!({"games": games, "apworlds": uploads}), files)
}

/// `POST /api/lobbies/{id}/generate`: the host generates the room once every seat is ready.
async fn generate(State(w): State<Arc<Worlds>>, who: Identity, Path(id): Path<String>) -> Reply {
    let (_, before) = load(&w, &id).await?;
    if before.host_subject != who.subject {
        return Err(forbidden("only the host may generate the room"));
    }
    all_ready(&before)?;
    // Each catalogue game's pinned version must still be its newest live one.
    let mut stale: BTreeMap<String, Option<String>> = BTreeMap::new();
    for s in &before.seats {
        if let Some(SeatGame::Catalogue { catalogue, version, .. }) = &s.game
            && !stale.contains_key(catalogue)
        {
            let now = newest_live(&w, catalogue).await?.map(|(_, v)| v.version);
            if now.as_deref() != Some(version.as_str()) {
                stale.insert(catalogue.clone(), now);
            }
        }
    }
    if !stale.is_empty() {
        let pinned_to = |s: &Seat| match &s.game {
            Some(SeatGame::Catalogue { catalogue, .. }) => stale.contains_key(catalogue),
            _ => false,
        };
        change(&w, &id, |l| {
            for s in l.seats.iter_mut().filter(|s| pinned_to(s)) {
                s.ready = false;
            }
            Ok(())
        })
        .await?;
        let named: Vec<String> = stale
            .iter()
            .map(|(game, now)| match now {
                Some(v) => format!("{game:?} has a newer version ({v})"),
                None => format!("{game:?} has no live version any more"),
            })
            .collect();
        return Err(conflict(format!(
            "{}; its seats are no longer ready: check their options and ready again",
            named.join("; ")
        )));
    }
    // One game, one world file: two seats of one game must use the same .apworld.
    let mut files: BTreeMap<&str, &str> = BTreeMap::new();
    for s in &before.seats {
        let (Some(game), Some(name)) = (&s.game, &s.game_name) else { continue };
        if *files.entry(name.as_str()).or_insert(game.apworld()) != game.apworld() {
            return Err(conflict(format!(
                "two seats play {name:?} from different .apworld files; pick the same one"
            )));
        }
    }
    let mut names = BTreeSet::new();
    for s in &before.seats {
        if !names.insert(s.name.to_lowercase()) {
            return Err(conflict(format!("two seats use the connection name {:?}", s.name)));
        }
    }
    // Claimed first, so a second generate cannot start a second world.
    change(&w, &id, |l| {
        all_ready(l)?;
        if l.seats != before.seats {
            return Err(conflict("the lobby changed meanwhile; try again"));
        }
        l.state = LobbyState::Started;
        Ok(())
    })
    .await?;
    let started = start_world(&w, &id, &before).await;
    let lobby = change(&w, &id, |l| {
        match &started {
            Ok(world) => l.world = Some(world.clone()),
            Err(_) => l.state = LobbyState::Open,
        }
        Ok(())
    })
    .await?;
    let world = started?;
    tracing::info!(lobby = id, world, seats = lobby.seats.len(), "lobby generated");
    answer(&id, &lobby, &who)
}

/// Store each seat's player file and queue the world for the host: its world id.
async fn start_world(w: &Arc<Worlds>, id: &str, l: &Lobby) -> Result<String, Fail> {
    let (mut req, files) = world_request(id, l);
    let mut yamls = Vec::with_capacity(files.len());
    for (name, body) in files {
        yamls.push(json!(crate::worlds::store_player_file(w, &name, &body).await?));
    }
    req["yamls"] = Value::Array(yamls);
    crate::worlds::start_legacy_world(w, &req, &l.host_subject).await
}
