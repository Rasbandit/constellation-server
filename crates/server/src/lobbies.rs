//! Lobbies (#262, design D-166): a room before it is generated. Its host, a signed-in account,
//! makes it with a number of seats, each fixed to a catalogue game or a player's-choice seat,
//! whose player picks a catalogue game (any, or one from the host's list). Anyone with its join
//! link (`/j/{key}#{invite_secret}`, the key a room key's shape, the secret in the fragment)
//! reads it and claims a free seat, signed in or as a guest (D-63: joining never needs an
//! account). The seat's holder picks its game when the seat is player's-choice, sets its
//! connection name and options and says it is ready; the host may edit a held seat's options
//! and lock everyone else's, and generates the multiworld once every seat is ready.
//!
//! Who a caller is ([`Caller`]): the account of the session when there is one, else the guest
//! whose key (`X-Guest-Key`, issued by the first claim) it sends. A seat's holder and the host
//! are both recorded by that stable id (an account subject, or `guest:` and the hash of the
//! guest key), never by a display name. The invite secret (`X-Invite-Secret`) admits a caller
//! to every route but the host's create; without it a lobby is a 404.
//!
//! A lobby is one document in the store ([`log::LobbyStore`]), written whole over the revision
//! it was read at: a change that lost to another reads the lobby again and is tried again, up
//! to `lobby_write_tries` times. Every answer carries that revision (`rev`), so a client drops
//! an answer older than the one it shows. Work that waits (the store's catalogue, the sandbox)
//! runs before a change, and the change checks again what it relied on. One account hosts at
//! most `lobby_open_per_account_max` open lobbies; an open lobby unchanged for
//! `lobby_idle_expiry_secs` is gone.
//!
//! A seat's game is a catalogue game pinned to its newest live version when picked (uploading
//! a world file in a lobby is deferred, D-166). Its option declarations are read in the
//! sandbox (`ap_gen.py options`) and kept in memory by world file and generator version
//! ([`Declared`]); option values are checked against them here.
//!
//! Generating records the world id it is about to queue with the lobby first, then writes one
//! JSON player file per seat (JSON is YAML), stores each as `PUT /api/yamls` does, and queues
//! the world under that id as `POST /api/worlds` does, owned by the host; its room is listed
//! under the lobby's key (doc 09 section 4.2), so the join link stays the room's address. A queue that fails
//! opens the lobby again; when that write is lost too, or the process stops in between, a
//! reader that finds no such world after `lobby_start_grace_secs` opens it again, as it does
//! for a world whose generation failed, so the host can generate again.

use crate::accounts::Identity;
use crate::checks::Step;
use crate::rooms::RoomKey;
use crate::sandbox::Failure;
use crate::worlds::{Worlds, json_reply};
use axum::Router;
use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, FromRequestParts, Path, State};
use axum::http::request::Parts;
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::{get, post, put};
use log::{GameVersion, LobbyMade, StoreError};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

type Fail = (StatusCode, String);
type Reply = Result<Response, Fail>;

/// The header carrying the invite secret, from the join link's fragment.
const INVITE_HEADER: &str = "x-invite-secret";
/// The header carrying a guest's key.
const GUEST_HEADER: &str = "x-guest-key";
/// The prefix of a guest's id.
const GUEST: &str = "guest:";

/// Making a lobby: an account's, so behind the session gate.
pub(crate) fn routes() -> Router<Arc<Worlds>> {
    Router::new().route("/api/lobbies", post(create))
}

/// A lobby's join routes: outside the session gate, each admitted by the invite secret.
pub(crate) fn join_routes(l: &config::Limits) -> Router<Arc<Worlds>> {
    let cap = DefaultBodyLimit::max(l.lobby_options_max_bytes);
    Router::new()
        .route("/api/lobbies/{key}", get(read))
        .route("/api/lobbies/{key}/seats/{n}/claim", post(claim))
        .route("/api/lobbies/{key}/seats/{n}/leave", post(leave))
        .route("/api/lobbies/{key}/seats/{n}/game", put(pick_game))
        .route(
            "/api/lobbies/{key}/seats/{n}/options",
            get(read_options).merge(put(set_options).layer(cap)),
        )
        .route("/api/lobbies/{key}/seats/{n}/ready", post(ready))
        .route("/api/lobbies/{key}/seats/{n}/unready", post(unready))
        .route("/api/lobbies/{key}/lock", post(lock))
        .route("/api/lobbies/{key}/unlock", post(unlock))
        .route("/api/lobbies/{key}/generate", post(generate))
}

/// Who calls a join route: the session's account, else a guest by its key, else nobody yet.
#[derive(Debug, Clone)]
pub(crate) enum Caller {
    Account(Identity),
    Guest { id: String },
    Anonymous,
}

impl Caller {
    /// The stable id seats and hosts are recorded by; None for an anonymous caller.
    fn id(&self) -> Option<&str> {
        match self {
            Self::Account(who) => Some(&who.subject),
            Self::Guest { id } => Some(id),
            Self::Anonymous => None,
        }
    }
}

impl FromRequestParts<Arc<Worlds>> for Caller {
    type Rejection = StatusCode;

    async fn from_request_parts(parts: &mut Parts, w: &Arc<Worlds>) -> Result<Self, StatusCode> {
        if let Some(who) = w.signed_in(&parts.headers).await {
            return Ok(Self::Account(who));
        }
        let key = parts.headers.get(GUEST_HEADER).and_then(|v| v.to_str().ok());
        Ok(key.and_then(guest_id).map_or(Self::Anonymous, |id| Self::Guest { id }))
    }
}

/// A guest key: 256 random bits as 64 lowercase hex digits.
fn valid_guest_key(key: &str) -> bool {
    key.len() == 64 && key.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// The id of the guest holding `key`: the key's hash, so the store never holds a usable key.
fn guest_id(key: &str) -> Option<String> {
    valid_guest_key(key).then(|| format!("{GUEST}{}", crate::hex(&Sha256::digest(key))))
}

/// `n` random bytes as lowercase hex.
fn random_hex<const N: usize>() -> Result<String, Fail> {
    let mut b = [0_u8; N];
    getrandom::fill(&mut b).map_err(|e| internal(format!("no random source: {e}")))?;
    Ok(crate::hex(&b))
}

/// A lobby as stored.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Lobby {
    /// The host's account name, for display.
    host: String,
    /// The host's account subject: the world's owner. Never shown.
    host_id: String,
    /// The join link's secret: 128 random bits as 32 lowercase hex digits. Shown to the host.
    invite_secret: String,
    state: LobbyState,
    /// The id of the world generating queued (or is queueing), once started.
    world: Option<String>,
    /// When generating started, in seconds since the Unix epoch.
    started_at: Option<u64>,
    /// Why the last generate did not make a world, until the next one.
    error: Option<String>,
    /// Whether the host locked options: holders cannot change games or options, or unready.
    options_locked: bool,
    rules: Rules,
    seats: Vec<Seat>,
}

impl Lobby {
    /// The host's account, as the world is generated for it.
    fn host(&self) -> Identity {
        Identity { subject: self.host_id.clone(), name: self.host.clone() }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum LobbyState {
    Open,
    Started,
}

/// What a player's-choice seat may pick.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Rules {
    /// The catalogue games allowed, by name; None: any with a live version.
    games: Option<Vec<String>>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
struct Seat {
    /// The catalogue game the host fixed it to; None: a player's-choice seat.
    fixed: Option<String>,
    holder: Option<Holder>,
    game: Option<SeatGame>,
    /// The game's name as the world registers it.
    game_name: Option<String>,
    /// The connection name.
    name: String,
    options: Map<String, Value>,
    ready: bool,
}

/// Who holds a seat: a stable id (account subject or guest id; never shown) and a name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Holder {
    id: String,
    name: String,
}

/// A catalogue game pinned to a version, and that version's world file (an upload id).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct SeatGame {
    catalogue: String,
    version: String,
    apworld: String,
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

fn not_host() -> Fail {
    forbidden("only the host may do that")
}

fn locked() -> Fail {
    conflict("the host locked options")
}

/// Seconds since the Unix epoch.
fn now_secs() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// Lobby `key` and the revision it was read at, or 404 (also once an open lobby expired).
async fn load(w: &Worlds, key: &str) -> Result<(u64, Lobby), Fail> {
    if RoomKey::parse(key).map(|k| k.as_str() == key) != Ok(true) {
        return Err(no_lobby());
    }
    let stored = w.db().lobby_get(key).await.map_err(|e| store_failed(&e))?.ok_or_else(no_lobby)?;
    let lobby: Lobby =
        serde_json::from_str(&stored.doc).map_err(|e| internal(format!("lobby {key}: {e}")))?;
    if lobby.state == LobbyState::Open && stored.idle_secs >= w.limits().lobby_idle_expiry_secs {
        return Err(no_lobby());
    }
    Ok((stored.rev, lobby))
}

/// Whether `headers` carry `l`'s invite secret. Compared as hashes, so the time taken says
/// nothing about how much of it matched.
fn invited(l: &Lobby, headers: &HeaderMap) -> bool {
    let given = headers.get(INVITE_HEADER).map_or(&[][..], |v| v.as_bytes());
    Sha256::digest(given) == Sha256::digest(l.invite_secret.as_bytes())
}

/// [`load`] for a caller holding the invite secret; the same 404 for one who does not.
async fn admitted(w: &Worlds, key: &str, headers: &HeaderMap) -> Result<(u64, Lobby), Fail> {
    let (rev, lobby) = load(w, key).await?;
    if invited(&lobby, headers) { Ok((rev, lobby)) } else { Err(no_lobby()) }
}

/// Apply `f` to lobby `key` and write it over the revision it was read at; when another change
/// landed in between, read it again and apply `f` again. The lobby as written, and its
/// revision.
async fn change(
    w: &Worlds,
    key: &str,
    mut f: impl FnMut(&mut Lobby) -> Result<(), Fail>,
) -> Result<(u64, Lobby), Fail> {
    for _ in 0..w.limits().lobby_write_tries {
        let (rev, mut lobby) = load(w, key).await?;
        f(&mut lobby)?;
        let doc = serde_json::to_string(&lobby).map_err(internal)?;
        let open = lobby.state == LobbyState::Open;
        if w.db().lobby_put(key, rev, &doc, open).await.map_err(|e| store_failed(&e))? {
            return Ok((rev.saturating_add(1), lobby));
        }
    }
    Err(conflict("the lobby kept changing meanwhile; try again"))
}

/// The started lobby `l` with its world, or opened again when that world failed, or was not
/// queued within `lobby_start_grace_secs` (a generate that stopped in between): then the host
/// can generate again. Any other lobby as it is.
async fn settled(w: &Worlds, key: &str, rev: u64, l: Lobby) -> Result<(u64, Lobby), Fail> {
    let (LobbyState::Started, Some(world)) = (l.state, l.world.clone()) else {
        return Ok((rev, l));
    };
    let why = match w.lobby_world(&world).await? {
        Some(status) if status["status"] == "failed" => {
            let error = status["error"].as_str().unwrap_or("the generation failed");
            format!("generating failed: {error}")
        }
        Some(_) => return Ok((rev, l)),
        None => {
            let since = now_secs().saturating_sub(l.started_at.unwrap_or(0));
            if since < w.limits().lobby_start_grace_secs {
                return Ok((rev, l));
            }
            "the multiworld was never queued; generate again".to_owned()
        }
    };
    tracing::warn!(lobby = key, world, why, "lobby opened again");
    change(w, key, |l| {
        reopen(l, &world, &why);
        Ok(())
    })
    .await
}

/// Open `l` again for another generate, when it is still started with `world`.
fn reopen(l: &mut Lobby, world: &str, why: &str) {
    if l.state == LobbyState::Started && l.world.as_deref() == Some(world) {
        l.state = LobbyState::Open;
        l.world = None;
        l.started_at = None;
        l.error = Some(why.to_owned());
    }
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

/// Whether `caller` is `l`'s host.
fn is_host(l: &Lobby, caller: &Caller) -> bool {
    caller.id() == Some(l.host_id.as_str())
}

/// Whether `caller` holds seat `s`.
fn holds(s: &Seat, caller: &Caller) -> bool {
    s.holder.as_ref().is_some_and(|h| caller.id() == Some(h.id.as_str()))
}

/// The seat `n`, open and held by `caller`.
fn held_by<'a>(l: &'a mut Lobby, n: usize, caller: &Caller) -> Result<&'a mut Seat, Fail> {
    open(l)?;
    let s = seat_mut(l, n)?;
    if !holds(s, caller) {
        return Err(not_holder());
    }
    Ok(s)
}

/// What every lobby route answers: the lobby at revision `rev` as `caller` sees it. Only the
/// host gets the invite secret.
fn view(key: &str, rev: u64, l: &Lobby, caller: &Caller) -> Value {
    let seats: Vec<Value> = l
        .seats
        .iter()
        .enumerate()
        .map(|(i, s)| {
            json!({
                "n": i + 1,
                "fixed": s.fixed,
                "player": s.holder.as_ref().map(|h| &h.name),
                "you": holds(s, caller),
                "game": s.game,
                "game_name": s.game_name,
                "name": s.name,
                "options": s.options,
                "ready": s.ready,
            })
        })
        .collect();
    let host = is_host(l, caller);
    let mut out = json!({
        "key": key,
        "rev": rev,
        "host": l.host,
        "you_host": host,
        "state": l.state,
        "world": l.world,
        "error": l.error,
        "options_locked": l.options_locked,
        "rules": l.rules,
        "seats": seats,
    });
    if host {
        out["invite_secret"] = json!(l.invite_secret);
    }
    out
}

fn answer(key: &str, (rev, l): &(u64, Lobby), caller: &Caller) -> Reply {
    Ok(json_reply(StatusCode::OK, &view(key, *rev, l, caller)))
}

/// Catalogue game `name`'s name as stored and its newest live version for the server's
/// generator; None when there is no such game the host `host` may use (an approved one, or
/// one it owns or reviews: the multiworld is generated as the host), or it has no such
/// version.
async fn newest_live(
    w: &Worlds,
    host: &Identity,
    name: &str,
) -> Result<Option<(String, GameVersion)>, Fail> {
    let db = w.db();
    let game = crate::catalogue::visible_game(w, host, name).await;
    let Some(game) = game.map_err(|e| store_failed(&e))? else { return Ok(None) };
    let Some(generator) = w.generator() else { return Ok(None) };
    let live = db.version_latest_live(&game.name, generator).await.map_err(|e| store_failed(&e))?;
    Ok(live.map(|v| (game.name, v)))
}

/// Catalogue game `name` pinned to its newest live version, with its name as stored; or 400
/// naming it.
async fn pinned(w: &Worlds, host: &Identity, name: &str) -> Result<(String, SeatGame), Fail> {
    let (name, v) = newest_live(w, host, name)
        .await?
        .ok_or_else(|| bad(format!("{name:?} is no catalogue game with a live version")))?;
    let game =
        SeatGame { catalogue: name.clone(), version: v.version, apworld: crate::hex(&v.apworld) };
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
    let found = declarations(w, &game.apworld).await?;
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
#[serde(deny_unknown_fields)]
struct NewSeat {
    #[serde(default)]
    fixed: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NewRules {
    #[serde(default)]
    games: Option<Vec<String>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NewLobby {
    seats: Vec<NewSeat>,
    #[serde(default)]
    rules: Option<NewRules>,
}

/// `POST /api/lobbies`: the caller makes a lobby and is its host (201, the view with the
/// invite secret). Past `lobby_open_per_account_max` open lobbies, 409.
async fn create(State(w): State<Arc<Worlds>>, who: Identity, body: Bytes) -> Reply {
    let new: NewLobby = serde_json::from_slice(&body).map_err(|_| {
        bad("expected {\"seats\": [{\"fixed\": null or a game}], \"rules\": {\"games\": null or [games]}}")
    })?;
    let max = w.limits().lobby_seats_max;
    if new.seats.is_empty() || new.seats.len() > max {
        return Err(bad(format!("a lobby has 1 to {max} seats")));
    }
    let games = match new.rules.and_then(|r| r.games) {
        None => None,
        Some(names) => {
            let mut listed: Vec<String> = Vec::with_capacity(names.len());
            for name in names {
                let (catalogue, _) = pinned(&w, &who, &name).await?;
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
            let (catalogue, game) = pinned(&w, &who, name).await?;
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
        host_id: who.subject.clone(),
        invite_secret: random_hex::<16>()?,
        state: LobbyState::Open,
        world: None,
        started_at: None,
        error: None,
        options_locked: false,
        rules: Rules { games },
        seats,
    };
    let doc = serde_json::to_string(&lobby).map_err(internal)?;
    let l = w.limits();
    let (open_max, idle_max) =
        (l.lobby_open_per_account_max, Duration::from_secs(l.lobby_idle_expiry_secs));
    let caller = Caller::Account(who.clone());
    // 50 random bits rarely collide; a few more draws cover the rest.
    for _ in 0..4 {
        let key = RoomKey::random().map_err(internal)?;
        let key = key.as_str();
        match w.db().lobby_create(key, &who.subject, &doc, open_max, idle_max).await {
            Ok(LobbyMade::Made) => {
                tracing::info!(
                    lobby = key,
                    host = who.name,
                    seats = lobby.seats.len(),
                    "lobby made"
                );
                return Ok(json_reply(StatusCode::CREATED, &view(key, 0, &lobby, &caller)));
            }
            Ok(LobbyMade::Taken) => {}
            Ok(LobbyMade::Full) => {
                return Err(conflict(format!(
                    "you already host {open_max} open lobbies; generate or leave one first"
                )));
            }
            Err(e) => return Err(store_failed(&e)),
        }
    }
    Err(internal("four lobby keys drawn were all taken"))
}

/// `GET /api/lobbies/{key}`: the view, and the world's room once it runs. The room's address
/// is no secret (a room key is a public address); the invite secret is what admits a caller.
async fn read(
    State(w): State<Arc<Worlds>>,
    caller: Caller,
    headers: HeaderMap,
    Path(key): Path<String>,
) -> Reply {
    let (rev, lobby) = admitted(&w, &key, &headers).await?;
    let (rev, lobby) = settled(&w, &key, rev, lobby).await?;
    let mut out = view(&key, rev, &lobby, &caller);
    if let Some(world) = &lobby.world {
        out["room"] = w.lobby_world(world).await?.unwrap_or(Value::Null);
    }
    Ok(json_reply(StatusCode::OK, &out))
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct Claim {
    #[serde(default)]
    name: Option<String>,
}

/// `POST /api/lobbies/{key}/seats/{n}/claim` with `{"name": ...}`: the caller takes a free
/// seat, one a caller, under that connection name (an account's name when it leaves it out; a
/// guest must give one). A caller with no account and no guest key is a new guest: the answer
/// carries its `guest_key`, which it sends as `X-Guest-Key` from then on.
async fn claim(
    State(w): State<Arc<Worlds>>,
    caller: Caller,
    headers: HeaderMap,
    Path((key, n)): Path<(String, usize)>,
    body: Bytes,
) -> Reply {
    admitted(&w, &key, &headers).await?;
    let asked: Claim = if body.is_empty() {
        Claim::default()
    } else {
        serde_json::from_slice(&body).map_err(|_| bad("expected {\"name\": text}"))?
    };
    let max = w.limits().lobby_name_max_chars;
    let name = match (&caller, asked.name) {
        (_, Some(name)) => connection_name(&name, max)?,
        (Caller::Account(who), None) => who.name.chars().take(max).collect(),
        _ => return Err(bad("a guest gives a name: {\"name\": text}")),
    };
    let (caller, guest_key) = match caller {
        Caller::Anonymous => {
            let new_key = random_hex::<32>()?;
            let id = guest_id(&new_key).ok_or_else(|| internal("a drawn guest key is invalid"))?;
            (Caller::Guest { id }, Some(new_key))
        }
        known => (known, None),
    };
    let id = caller.id().unwrap_or_default().to_owned();
    let display = match &caller {
        Caller::Account(who) => who.name.clone(),
        _ => name.clone(),
    };
    let lobby = change(&w, &key, |l| {
        open(l)?;
        seat(l, n)?;
        if l.seats.iter().any(|s| holds(s, &caller)) {
            return Err(conflict("you already hold a seat in this lobby"));
        }
        let s = seat_mut(l, n)?;
        if s.holder.is_some() {
            return Err(conflict("the seat is taken"));
        }
        s.holder = Some(Holder { id: id.clone(), name: display.clone() });
        s.name.clone_from(&name);
        Ok(())
    })
    .await?;
    let mut out = view(&key, lobby.0, &lobby.1, &caller);
    if let Some(k) = guest_key {
        out["guest_key"] = json!(k);
    }
    Ok(json_reply(StatusCode::OK, &out))
}

/// `POST /api/lobbies/{key}/seats/{n}/leave`: the holder or the host frees a seat.
async fn leave(
    State(w): State<Arc<Worlds>>,
    caller: Caller,
    headers: HeaderMap,
    Path((key, n)): Path<(String, usize)>,
) -> Reply {
    admitted(&w, &key, &headers).await?;
    let lobby = change(&w, &key, |l| {
        open(l)?;
        let host = is_host(l, &caller);
        let s = seat_mut(l, n)?;
        if !holds(s, &caller) && !host {
            return Err(forbidden("only the seat's holder or the host may do that"));
        }
        if s.holder.is_none() {
            return Err(conflict("the seat is free"));
        }
        s.holder = None;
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
    answer(&key, &lobby, &caller)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Pick {
    catalogue: String,
}

/// The seat may change its game: open, held by `caller`, player's-choice, not ready, options
/// not locked.
fn may_pick<'a>(l: &'a mut Lobby, n: usize, caller: &Caller) -> Result<&'a mut Seat, Fail> {
    let locked_now = l.options_locked;
    let s = held_by(l, n, caller)?;
    if s.fixed.is_some() {
        return Err(conflict("the host fixed this seat's game"));
    }
    if s.ready {
        return Err(conflict("the seat is ready; unready it first"));
    }
    if locked_now {
        return Err(locked());
    }
    Ok(s)
}

/// `PUT /api/lobbies/{key}/seats/{n}/game` with `{"catalogue": game}`: the holder of a
/// player's-choice seat picks a catalogue game the rules allow (its newest live version); its
/// options start empty.
async fn pick_game(
    State(w): State<Arc<Worlds>>,
    caller: Caller,
    headers: HeaderMap,
    Path((key, n)): Path<(String, usize)>,
    body: Bytes,
) -> Reply {
    let (_, mut before) = admitted(&w, &key, &headers).await?;
    let pick: Pick =
        serde_json::from_slice(&body).map_err(|_| bad("expected {\"catalogue\": game}"))?;
    may_pick(&mut before, n, &caller)?;
    let allowed =
        before.rules.games.as_ref().is_none_or(|list| {
            list.iter().any(|g| log::game_key(g) == log::game_key(&pick.catalogue))
        });
    if !allowed {
        return Err(forbidden(format!("the lobby's rules do not allow {:?}", pick.catalogue)));
    }
    let game = pinned(&w, &before.host(), &pick.catalogue).await?.1;
    let game_name = game_name_of(&w, &game).await?;
    let lobby = change(&w, &key, |l| {
        let s = may_pick(l, n, &caller)?;
        s.game = Some(game.clone());
        s.game_name = Some(game_name.clone());
        s.options.clear();
        Ok(())
    })
    .await?;
    tracing::info!(lobby = key, seat = n, game = game_name, "lobby seat picked a game");
    answer(&key, &lobby, &caller)
}

/// `GET /api/lobbies/{key}/seats/{n}/options`: the seat's game and its option declarations;
/// 409 before it has a game.
async fn read_options(
    State(w): State<Arc<Worlds>>,
    headers: HeaderMap,
    Path((key, n)): Path<(String, usize)>,
) -> Reply {
    let (_, lobby) = admitted(&w, &key, &headers).await?;
    let game = seat(&lobby, n)?.game.clone().ok_or_else(|| conflict("the seat has no game yet"))?;
    let found = declarations(&w, &game.apworld).await?;
    Ok(json_reply(StatusCode::OK, &json!({"game": found["game"], "options": found["options"]})))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SetOptions {
    name: String,
    #[serde(default)]
    options: Map<String, Value>,
}

/// `PUT /api/lobbies/{key}/seats/{n}/options` with `{"name": ..., "options": {...}}`: the
/// holder (while options are not locked) or the host sets the connection name and replaces the
/// seat's option values with these, each checked against the declarations (400 naming the
/// option); a value equal to the default is dropped. Before the seat has a game only the name
/// may be set (empty options), else 409.
async fn set_options(
    State(w): State<Arc<Worlds>>,
    caller: Caller,
    headers: HeaderMap,
    Path((key, n)): Path<(String, usize)>,
    body: Bytes,
) -> Reply {
    let (_, mut before) = admitted(&w, &key, &headers).await?;
    let set: SetOptions = serde_json::from_slice(&body)
        .map_err(|_| bad("expected {\"name\": text, \"options\": {option: value}}"))?;
    let name = connection_name(&set.name, w.limits().lobby_name_max_chars)?;
    let s = may_set(&mut before, n, &caller)?;
    let game = s.game.clone();
    let options = match &game {
        Some(game) => {
            let found = declarations(&w, &game.apworld).await?;
            let decls = found["options"].as_array().map_or(&[][..], Vec::as_slice);
            checked_options(decls, set.options)?
        }
        None if set.options.is_empty() => Map::new(),
        None => return Err(conflict("pick a game first")),
    };
    let lobby = change(&w, &key, |l| {
        let s = may_set(l, n, &caller)?;
        if s.game != game {
            return Err(conflict("the seat's game changed meanwhile; try again"));
        }
        s.name.clone_from(&name);
        s.options.clone_from(&options);
        Ok(())
    })
    .await?;
    answer(&key, &lobby, &caller)
}

/// The seat may change its options: open, held, not ready, and `caller` its holder while
/// options are not locked, or the host (who may edit any held seat, locked or not).
fn may_set<'a>(l: &'a mut Lobby, n: usize, caller: &Caller) -> Result<&'a mut Seat, Fail> {
    open(l)?;
    let (host, locked_now) = (is_host(l, caller), l.options_locked);
    let s = seat_mut(l, n)?;
    let holder = holds(s, caller);
    if !holder && !host {
        return Err(forbidden("only the seat's holder or the host may do that"));
    }
    if s.holder.is_none() {
        return Err(conflict("the seat is free"));
    }
    if s.ready {
        return Err(conflict("the seat is ready; unready it first"));
    }
    if locked_now && !host {
        return Err(locked());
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

/// `POST /api/lobbies/{key}/seats/{n}/ready`: the holder is ready; 409 without a game.
async fn ready(
    State(w): State<Arc<Worlds>>,
    caller: Caller,
    headers: HeaderMap,
    Path((key, n)): Path<(String, usize)>,
) -> Reply {
    admitted(&w, &key, &headers).await?;
    let lobby = change(&w, &key, |l| {
        let s = held_by(l, n, &caller)?;
        if s.game.is_none() {
            return Err(conflict("the seat has no game yet"));
        }
        s.ready = true;
        Ok(())
    })
    .await?;
    answer(&key, &lobby, &caller)
}

/// `POST /api/lobbies/{key}/seats/{n}/unready`: the holder is not ready any more; 409 while
/// the host has options locked.
async fn unready(
    State(w): State<Arc<Worlds>>,
    caller: Caller,
    headers: HeaderMap,
    Path((key, n)): Path<(String, usize)>,
) -> Reply {
    admitted(&w, &key, &headers).await?;
    let lobby = change(&w, &key, |l| {
        let locked_now = l.options_locked;
        let s = held_by(l, n, &caller)?;
        if locked_now {
            return Err(locked());
        }
        s.ready = false;
        Ok(())
    })
    .await?;
    answer(&key, &lobby, &caller)
}

/// `POST /api/lobbies/{key}/lock`: the host locks options.
async fn lock(
    State(w): State<Arc<Worlds>>,
    caller: Caller,
    headers: HeaderMap,
    Path(key): Path<String>,
) -> Reply {
    admitted(&w, &key, &headers).await?;
    let lobby = change(&w, &key, |l| {
        open(l)?;
        if !is_host(l, &caller) {
            return Err(not_host());
        }
        l.options_locked = true;
        Ok(())
    })
    .await?;
    answer(&key, &lobby, &caller)
}

/// `POST /api/lobbies/{key}/unlock`: the host unlocks options, which makes every seat not
/// ready (doc 09 section 4.8: unlocking revokes ready).
async fn unlock(
    State(w): State<Arc<Worlds>>,
    caller: Caller,
    headers: HeaderMap,
    Path(key): Path<String>,
) -> Reply {
    admitted(&w, &key, &headers).await?;
    let lobby = change(&w, &key, |l| {
        open(l)?;
        if !is_host(l, &caller) {
            return Err(not_host());
        }
        l.options_locked = false;
        for s in &mut l.seats {
            s.ready = false;
        }
        Ok(())
    })
    .await?;
    answer(&key, &lobby, &caller)
}

/// Whether every seat is held, has a game and is ready; 409 naming the first that is not.
fn all_ready(l: &Lobby) -> Result<(), Fail> {
    open(l)?;
    for (i, s) in l.seats.iter().enumerate() {
        let n = i + 1;
        if s.holder.is_none() {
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
fn world_request(key: &str, l: &Lobby) -> (Value, Vec<(String, Vec<u8>)>) {
    let mut games: Vec<String> = Vec::new();
    for g in l.seats.iter().filter_map(|s| s.game.as_ref()) {
        if !games.contains(&g.catalogue) {
            games.push(g.catalogue.clone());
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
            (format!("lobby-{key}-seat-{n}.yaml"), Value::Object(doc).to_string().into_bytes())
        })
        .collect();
    (json!({"games": games}), files)
}

/// `POST /api/lobbies/{key}/generate`: the host generates the multiworld once every seat is
/// ready.
async fn generate(
    State(w): State<Arc<Worlds>>,
    caller: Caller,
    headers: HeaderMap,
    Path(key): Path<String>,
) -> Reply {
    let (rev, before) = admitted(&w, &key, &headers).await?;
    let (_, before) = settled(&w, &key, rev, before).await?;
    if !is_host(&before, &caller) {
        return Err(forbidden("only the host may generate the multiworld"));
    }
    all_ready(&before)?;
    let host = before.host();
    // Each catalogue game's pinned version must still be its newest live one.
    let mut stale: BTreeMap<String, Option<String>> = BTreeMap::new();
    for g in before.seats.iter().filter_map(|s| s.game.as_ref()) {
        if !stale.contains_key(&g.catalogue) {
            let now = newest_live(&w, &host, &g.catalogue).await?.map(|(_, v)| v.version);
            if now.as_deref() != Some(g.version.as_str()) {
                stale.insert(g.catalogue.clone(), now);
            }
        }
    }
    if !stale.is_empty() {
        let pinned_to =
            |s: &Seat| s.game.as_ref().is_some_and(|g| stale.contains_key(&g.catalogue));
        change(&w, &key, |l| {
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
    // One game, one world file: two seats of one game must use the same one.
    let mut files: BTreeMap<&str, &str> = BTreeMap::new();
    for s in &before.seats {
        let (Some(game), Some(name)) = (&s.game, &s.game_name) else { continue };
        if *files.entry(name.as_str()).or_insert(&game.apworld) != game.apworld {
            return Err(conflict(format!(
                "two seats play {name:?} from different world files; pick the same one"
            )));
        }
    }
    let mut names = BTreeSet::new();
    for s in &before.seats {
        if !names.insert(s.name.to_lowercase()) {
            return Err(conflict(format!("two seats use the connection name {:?}", s.name)));
        }
    }
    // The world id is recorded before the world is queued, so a second generate cannot start
    // a second world, and a reader can tell a generate that stopped in between ([`settled`]).
    let world = w.fresh_world_id();
    let at = now_secs();
    let lobby = change(&w, &key, |l| {
        all_ready(l)?;
        if l.seats != before.seats {
            return Err(conflict("the lobby changed meanwhile; try again"));
        }
        l.state = LobbyState::Started;
        l.world = Some(world.clone());
        l.started_at = Some(at);
        l.error = None;
        Ok(())
    })
    .await?;
    if let Err(e) = start_world(&w, &key, &before, &world).await {
        // The reserved record says the generate failed, so no reader takes it as in flight.
        if let Err(again) = w.fail_reserved_world(&world, &before.host(), &e.1).await {
            tracing::error!(lobby = key, world, error = again, "recording the failed world failed");
        }
        let opened = change(&w, &key, |l| {
            reopen(l, &world, &e.1);
            Ok(())
        })
        .await;
        if let Err(again) = opened {
            // A reader opens it once it finds the world failed ([`settled`]).
            tracing::error!(lobby = key, world, error = again.1, "opening the lobby again failed");
        }
        return Err(e);
    }
    tracing::info!(lobby = key, world, seats = lobby.1.seats.len(), "lobby generated");
    answer(&key, &lobby, &caller)
}

/// Reserve world `world` for the host (so a reader sees the generate in flight however long
/// storing takes), store each seat's player file, check the lobby still names this world, and
/// queue it, its room asking for the lobby's key.
async fn start_world(w: &Arc<Worlds>, key: &str, l: &Lobby, world: &str) -> Result<(), Fail> {
    let host = l.host();
    w.reserve_world(world, &host).await.map_err(internal)?;
    #[cfg(test)]
    {
        let hold = w.lobby_hold.lock().unwrap_or_else(PoisonError::into_inner).take();
        if let Some((entered, release)) = hold {
            let _sent = entered.send(());
            drop(release.await);
        }
    }
    let (mut req, files) = world_request(key, l);
    let mut yamls = Vec::with_capacity(files.len());
    for (name, body) in files {
        yamls.push(json!(crate::worlds::store_player_file(w, &name, &body).await?));
    }
    req["yamls"] = Value::Array(yamls);
    // Last check before queueing: a lobby that was opened again meanwhile no longer names this
    // world, and queueing it would make a second multiworld for one lobby.
    let (_, now) = load(w, key).await?;
    if now.state != LobbyState::Started || now.world.as_deref() != Some(world) {
        return Err(conflict("the lobby changed while the multiworld was being prepared"));
    }
    let room_key = RoomKey::parse(key).map_err(internal)?;
    crate::worlds::start_legacy_world(w, &req, &host, world, &room_key).await
}

/// Remove expired open lobbies and started ones unchanged for `lobby_started_keep_secs`
/// (called by the generation API's sweep, every `lobby_sweep_secs`). A failure is logged: the
/// next sweep tries again, and an expired lobby already reads as gone.
pub(crate) async fn sweep(w: &Worlds) {
    let l = w.limits();
    let (open, started) = (
        Duration::from_secs(l.lobby_idle_expiry_secs),
        Duration::from_secs(l.lobby_started_keep_secs),
    );
    match w.db().lobby_sweep(open, started).await {
        Ok(0) => {}
        Ok(n) => tracing::info!(removed = n, "lobbies swept"),
        Err(e) => tracing::warn!(error = ?e, "the lobby sweep failed"),
    }
}
