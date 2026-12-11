//! The game catalogue's routes (#188, design in #173): games, their owners and their versions.
//!
//! Any signed-in account may make a game and is then its first owner. The catalogue is open to
//! every signed-in account to read; only an owner changes a game: adds or removes owners, posts
//! a version, withdraws one. A version names an `.apworld` already uploaded through
//! `PUT /api/apworlds` (which applies the upload limits and inspects it) and starts as
//! `checking`, and its checks start at once ([`crate::checks`]).
//!
//! A new game is reviewed (#192): it is not listed until one of the server's admins
//! (`CONSTELLATION_ADMINS`) approves a version of it that passed its checks; until then only
//! its owners and the admins see it, and to anyone else it does not exist (404). Later versions
//! need their checks only. A name that looks like an existing game's is flagged for that
//! review ([`look_alike`]).

use crate::accounts::{Identity, clean_name};
use crate::worlds::{Worlds, json_reply, percent_decode, raw_param};
use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path, RawQuery, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::{get, post, put};
use log::{Game, GameVersion, NewVersion, OwnerRemoved, StoreError, VersionAdded, VersionState};
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;

type Reply = Result<Response, (StatusCode, String)>;

pub(crate) fn routes() -> Router<Arc<Worlds>> {
    Router::new()
        .route("/api/games", get(list_games).post(create_game))
        .route("/api/games/{game}", get(read_game))
        .route("/api/games/{game}/owners/{name}", put(add_owner).delete(remove_owner))
        .route("/api/games/{game}/versions", post(add_version))
        .route("/api/games/{game}/versions/{version}/withdraw", post(withdraw))
        .route("/api/games/{game}/versions/{version}/approve", post(approve))
}

fn failed(e: &StoreError) -> (StatusCode, String) {
    tracing::error!(error = ?e, "catalogue");
    (StatusCode::INTERNAL_SERVER_ERROR, "internal error (see the server log)".to_owned())
}

fn bad(why: impl Into<String>) -> (StatusCode, String) {
    (StatusCode::BAD_REQUEST, why.into())
}

fn no_game() -> (StatusCode, String) {
    (StatusCode::NOT_FOUND, "no such game".to_owned())
}

fn not_owner() -> (StatusCode, String) {
    (StatusCode::FORBIDDEN, "only an owner of the game may do that".to_owned())
}

/// `raw` trimmed, 1 to `max` bytes, with no control characters (`multiline` allows line
/// breaks and tabs). A name or version is in a URL path, so it has no `/` and is not `.` or
/// `..` either.
fn text(raw: &str, field: &str, max: usize, multiline: bool) -> Result<String, String> {
    let t = raw.trim();
    if t.is_empty() || t.len() > max {
        return Err(format!("{field} must be 1 to {max} bytes"));
    }
    let allowed = |c: char| multiline && matches!(c, '\n' | '\r' | '\t');
    if t.chars().any(|c| c.is_control() && !allowed(c)) {
        return Err(format!("{field} has a control character"));
    }
    if !multiline && (t.contains('/') || t == "." || t == "..") {
        return Err(format!("{field} may not contain / or be . or .."));
    }
    Ok(t.to_owned())
}

/// One thing an admin reviewing a new game should look at, stored in its `review_flags` (a
/// JSON array, so a new kind needs no migration). The web app shows each kind it knows and the
/// `kind` of any it does not.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum ReviewFlag {
    /// Its name looks like an existing game's ([`look_alike`]).
    SimilarName { game: String },
}

/// `review_flags` only for a reviewer: a flag may name a game the caller cannot see.
fn game_json(g: &Game, reviewer: bool) -> Value {
    let flags = if reviewer { g.review_flags.clone() } else { json!([]) };
    json!({
        "name": g.name, "description": g.description, "created_by": g.created_by,
        "approved": g.approved_by.is_some(), "review_flags": flags,
    })
}

/// A name as the look-alike check reads it: accents and full-width forms folded (NFKD, marks
/// dropped), lowercase, only letters and digits, and characters that look alike read as one
/// (`0` as `o`, `1`, `l` and `|` as `i`, `rn` as `m`, `vv` as `w`, Cyrillic and Greek twins of
/// Latin letters as those).
fn folded(name: &str) -> Vec<char> {
    use unicode_normalization::UnicodeNormalization;
    use unicode_normalization::char::is_combining_mark;
    let one = |c: char| match c {
        '0' | 'о' | 'ο' | 'σ' => 'o',
        '1' | 'l' | '|' | '!' | 'і' | 'ι' | 'ı' => 'i',
        '3' | 'е' | 'ε' => 'e',
        '4' | '@' | 'а' | 'α' => 'a',
        '5' | '$' | 'ѕ' => 's',
        '7' | 'т' | 'τ' => 't',
        '8' | 'в' | 'β' => 'b',
        '2' => 'z',
        '6' => 'g',
        'р' | 'ρ' => 'p',
        'с' | 'ϲ' => 'c',
        'х' | 'χ' => 'x',
        'у' | 'γ' => 'y',
        'к' | 'κ' => 'k',
        'н' | 'η' => 'n',
        'м' | 'μ' => 'm',
        'ν' => 'v',
        other => other,
    };
    let plain: Vec<char> = name
        .nfkd()
        .filter(|c| !is_combining_mark(*c))
        .flat_map(char::to_lowercase)
        .map(one)
        .filter(|c| c.is_alphanumeric())
        .collect();
    let mut out = Vec::with_capacity(plain.len());
    let mut i = 0;
    while i < plain.len() {
        let pair = (plain[i], plain.get(i + 1).copied());
        match pair {
            ('r', Some('n')) => out.push('m'),
            ('v', Some('v')) => out.push('w'),
            _ => {
                out.push(plain[i]);
                i += 1;
                continue;
            }
        }
        i += 2;
    }
    out
}

/// Edits (insert, delete, replace) from `a` to `b`.
fn edits(a: &[char], b: &[char]) -> usize {
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, x) in a.iter().enumerate() {
        let mut diag = row[0];
        row[0] = i + 1;
        for (j, y) in b.iter().enumerate() {
            let next = (diag + usize::from(x != y)).min(row[j] + 1).min(row[j + 1] + 1);
            diag = row[j + 1];
            row[j + 1] = next;
        }
    }
    row[b.len()]
}

/// The existing name `name` looks like most, if any: the same once [`folded`], or within
/// `max_edits` edits of it and fewer than half the shorter one's letters (so two short names
/// are not alike just for being short).
fn look_alike<'a>(name: &str, existing: &'a [String], max_edits: usize) -> Option<&'a str> {
    let new = folded(name);
    existing
        .iter()
        .filter_map(|other| {
            let old = folded(other);
            let n = edits(&new, &old);
            let shorter = new.len().min(old.len());
            (n == 0 || (n <= max_edits && n * 2 < shorter)).then_some((n, other.as_str()))
        })
        .min()
        .map(|(_, other)| other)
}

fn version_json(v: &GameVersion) -> Value {
    json!({
        "version": v.version, "note": v.note, "apworld": crate::hex(&v.apworld),
        "generator": v.generator, "state": v.state.as_str(), "error": v.error,
        "scan": v.scan.as_deref().and_then(|s| serde_json::from_str::<Value>(s).ok()),
    })
}

/// The game and whether `who` owns it, or 404, also for a game not yet approved that `who`
/// neither owns nor reviews.
async fn owned_by(
    w: &Worlds,
    who: &Identity,
    name: &str,
) -> Result<(Game, bool), (StatusCode, String)> {
    let db = w.db();
    let game = db.game_get(name).await.map_err(|e| failed(&e))?.ok_or_else(no_game)?;
    let owners = db.game_owners(name).await.map_err(|e| failed(&e))?;
    let owner = owners.contains(&who.name);
    if game.approved_by.is_none() && !owner && !w.is_admin(who).await {
        return Err(no_game());
    }
    Ok((game, owner))
}

/// `game` (any case) for `who`: an approved game, or one `who` owns or reviews; None for
/// anything else, as for no game at all.
pub(crate) async fn visible_game(
    w: &Worlds,
    who: &Identity,
    name: &str,
) -> Result<Option<Game>, StoreError> {
    let db = w.db();
    let Some(game) = db.game_get(name).await? else { return Ok(None) };
    if game.approved_by.is_some() || w.is_admin(who).await {
        return Ok(Some(game));
    }
    let owner = db.game_owners(&game.name).await?.contains(&who.name);
    Ok(owner.then_some(game))
}

/// What a game route answers: the game, its owners, its versions (newest upload first) and
/// whether the caller owns it (`owner`) and may approve it (`you_review`).
async fn page(w: &Worlds, who: &Identity, game: &Game, status: StatusCode) -> Reply {
    let db = w.db();
    let owners = db.game_owners(&game.name).await.map_err(|e| failed(&e))?;
    let versions = db.versions(&game.name).await.map_err(|e| failed(&e))?;
    let reviewer = w.is_admin(who).await;
    let mut body = game_json(game, reviewer);
    body["owner"] = json!(owners.contains(&who.name));
    // Whether the caller may approve it: the web app shows the review controls then.
    body["you_review"] = json!(reviewer);
    body["owners"] = json!(owners);
    body["versions"] = versions.iter().map(version_json).collect();
    Ok(json_reply(status, &body))
}

/// `GET /api/games?limit=&after=`: a page of games ascending by name ignoring case,
/// `{items, next}`; `next` is the `after` of the following page, null on the last. `limit` is
/// at most `list_page_max`, which is also the default.
/// An admin sees every game, anyone else the approved ones and those it owns.
async fn list_games(State(w): State<Arc<Worlds>>, who: Identity, RawQuery(q): RawQuery) -> Reply {
    let q = q.unwrap_or_default();
    let param = |key: &str| raw_param(&q, key).and_then(percent_decode);
    let max = w.limits().list_page_max;
    let limit = param("limit").and_then(|v| v.parse::<usize>().ok()).unwrap_or(max).clamp(1, max);
    let after = param("after");
    // One more than asked says whether another page follows.
    let reviewer = w.is_admin(&who).await;
    let viewer = (!reviewer).then_some(who.name.as_str());
    let games = w.db().game_list(after.as_deref(), limit + 1, viewer).await;
    let mut games = games.map_err(|e| failed(&e))?;
    let next = (games.len() > limit).then(|| {
        games.truncate(limit);
        games.last().map(|g| g.name.clone())
    });
    let items: Vec<Value> = games.iter().map(|g| game_json(g, reviewer)).collect();
    Ok(json_reply(StatusCode::OK, &json!({"items": items, "next": next.flatten()})))
}

#[derive(Deserialize)]
struct NewGame {
    name: String,
    #[serde(default)]
    description: String,
}

/// `POST /api/games` with `{"name": ..., "description": ...}`: the caller makes the game and is
/// its first owner (201, the game's page). A name taken ignoring case is 409.
async fn create_game(State(w): State<Arc<Worlds>>, who: Identity, body: Bytes) -> Reply {
    let new: NewGame = serde_json::from_slice(&body)
        .map_err(|_| bad("expected {\"name\": text, \"description\": text}"))?;
    let l = w.limits();
    let name = text(&new.name, "name", l.catalogue_name_max_bytes, false).map_err(bad)?;
    let description = if new.description.trim().is_empty() {
        String::new()
    } else {
        text(&new.description, "description", l.catalogue_description_max_bytes, true)
            .map_err(bad)?
    };
    // Flagged for its review when its name looks like a game's already here.
    let names = w.db().game_names().await.map_err(|e| failed(&e))?;
    let mut flags = Vec::new();
    if let Some(other) = look_alike(&name, &names, l.catalogue_name_similar_edits) {
        flags.push(ReviewFlag::SimilarName { game: other.to_owned() });
    }
    let review_flags = json!(flags);
    let game =
        Game { name, description, created_by: who.name.clone(), approved_by: None, review_flags };
    // The game and its first owner (the caller) go in together.
    if !w.db().game_create(&game).await.map_err(|e| failed(&e))? {
        return Err((StatusCode::CONFLICT, "a game of that name exists".to_owned()));
    }
    let flags = game.review_flags.to_string();
    tracing::info!(game = game.name, by = who.name, flags, "catalogue game made");
    page(&w, &who, &game, StatusCode::CREATED).await
}

/// `GET /api/games/{game}`: the game's page, or 404 (also for an unapproved game `who` neither
/// owns nor reviews).
async fn read_game(State(w): State<Arc<Worlds>>, who: Identity, Path(name): Path<String>) -> Reply {
    let game = visible_game(&w, &who, &name).await.map_err(|e| failed(&e))?;
    page(&w, &who, &game.ok_or_else(no_game)?, StatusCode::OK).await
}

/// `POST /api/games/{game}/versions/{version}/approve`: an admin approves a version that
/// passed its checks (`live`), which lists its game; approving a game again changes nothing.
/// Not an admin: 403; a version not live, or a newer live or checking one exists: 409.
async fn approve(
    State(w): State<Arc<Worlds>>,
    who: Identity,
    Path((game, version)): Path<(String, String)>,
) -> Reply {
    let (game, _) = owned_by(&w, &who, &game).await?;
    if !w.is_admin(&who).await {
        return Err((StatusCode::FORBIDDEN, "only an admin may approve a game".to_owned()));
    }
    let versions = w.db().versions(&game.name).await.map_err(|e| failed(&e))?;
    let v = versions.iter().find(|v| v.version == version);
    let v = v.ok_or_else(|| (StatusCode::NOT_FOUND, "no such version".to_owned()))?;
    if v.state != VersionState::Live {
        let why =
            format!("version {} is {}; only a live one is approved", v.version, v.state.as_str());
        return Err((StatusCode::CONFLICT, why));
    }
    // Versions come newest first. A newer one that is live or being checked would run for
    // players without an admin having seen it, so the review must be of the newest.
    let mut newer = versions.iter().take_while(|n| n.version != version);
    if let Some(n) = newer.find(|n| matches!(n.state, VersionState::Live | VersionState::Checking))
    {
        let why = format!(
            "a newer version {} exists; review it and approve that one (version {version} was not the latest)",
            n.version
        );
        return Err((StatusCode::CONFLICT, why));
    }
    if !w.db().game_approve(&game.name, &who.name).await.map_err(|e| failed(&e))? {
        return Err(no_game());
    }
    tracing::info!(game = game.name, version, by = who.name, "catalogue game approved");
    let game = w.db().game_get(&game.name).await.map_err(|e| failed(&e))?.ok_or_else(no_game)?;
    page(&w, &who, &game, StatusCode::OK).await
}

/// `PUT /api/games/{game}/owners/{name}`: an owner makes an existing account an owner too; a
/// repeat changes nothing. Not an owner: 403; no such account: 404.
async fn add_owner(
    State(w): State<Arc<Worlds>>,
    who: Identity,
    Path((game, name)): Path<(String, String)>,
) -> Reply {
    let (game, owner) = owned_by(&w, &who, &game).await?;
    if !owner {
        return Err(not_owner());
    }
    let no_user = || (StatusCode::NOT_FOUND, "no such user".to_owned());
    let name = clean_name(&name).ok_or_else(no_user)?;
    if !w.db().game_owner_add(&game.name, &name, &who.name).await.map_err(|e| failed(&e))? {
        return Err(no_user());
    }
    page(&w, &who, &game, StatusCode::OK).await
}

/// `DELETE /api/games/{game}/owners/{name}`: an owner removes an owner, itself included, but a
/// game keeps at least one (409). Not an owner: 403; `name` is none: 404.
async fn remove_owner(
    State(w): State<Arc<Worlds>>,
    who: Identity,
    Path((game, name)): Path<(String, String)>,
) -> Reply {
    let (game, owner) = owned_by(&w, &who, &game).await?;
    if !owner {
        return Err(not_owner());
    }
    let gone = || (StatusCode::NOT_FOUND, "that account is not an owner".to_owned());
    let name = clean_name(&name).ok_or_else(gone)?;
    match w.db().game_owner_remove(&game.name, &name).await.map_err(|e| failed(&e))? {
        OwnerRemoved::Removed => page(&w, &who, &game, StatusCode::OK).await,
        OwnerRemoved::NotOwner => Err(gone()),
        OwnerRemoved::LastOwner => {
            Err((StatusCode::CONFLICT, "a game keeps at least one owner".to_owned()))
        }
    }
}

#[derive(Deserialize)]
struct PostedVersion {
    version: String,
    #[serde(default)]
    note: String,
    apworld: String,
}

/// `POST /api/games/{game}/versions` with `{"version": ..., "note": ..., "apworld": <id>}`: an
/// owner adds a version of an `.apworld` already uploaded, as `checking` (201, the game's
/// page). A version number the game has is 409; an id with no `.apworld` upload is 400.
async fn add_version(
    State(w): State<Arc<Worlds>>,
    who: Identity,
    Path(game): Path<String>,
    body: Bytes,
) -> Reply {
    let (game, owner) = owned_by(&w, &who, &game).await?;
    if !owner {
        return Err(not_owner());
    }
    if !w.has_generation() {
        return Err((StatusCode::SERVICE_UNAVAILABLE, crate::worlds::NO_GENERATION.to_owned()));
    }
    let posted: PostedVersion = serde_json::from_slice(&body)
        .map_err(|_| bad("expected {\"version\": text, \"note\": text, \"apworld\": upload id}"))?;
    let l = w.limits();
    let version =
        text(&posted.version, "version", l.catalogue_version_max_bytes, false).map_err(bad)?;
    let note = if posted.note.trim().is_empty() {
        String::new()
    } else {
        text(&posted.note, "note", l.catalogue_note_max_bytes, true).map_err(bad)?
    };
    let apworld = crate::manifests::key_of(&posted.apworld)
        .ok_or_else(|| bad("apworld must be an upload id (64 hex digits)"))?;
    // Not checked yet: the check records the generator it ran with (see #189).
    let new =
        NewVersion { game: game.name.clone(), version, note, apworld, generator: String::new() };
    match w.db().version_add(&new).await.map_err(|e| failed(&e))? {
        VersionAdded::Added => {}
        VersionAdded::NoGame => return Err(no_game()),
        VersionAdded::NoUpload => return Err(bad("no .apworld upload has that id")),
        VersionAdded::Taken => {
            return Err((StatusCode::CONFLICT, "the game already has that version".to_owned()));
        }
    }
    tracing::info!(
        game = game.name,
        version = new.version,
        by = who.name,
        "catalogue version added"
    );
    // The answer shows it as added (`checking`), whatever its check does next.
    let added = page(&w, &who, &game, StatusCode::CREATED).await;
    crate::checks::start(&w, &game.name, &new.version);
    added
}

/// `POST /api/games/{game}/versions/{version}/withdraw`: an owner withdraws a version, for
/// good. New rooms stop using it; rooms made with it keep it. Again: no change. Not an
/// owner: 403; no such version: 404.
async fn withdraw(
    State(w): State<Arc<Worlds>>,
    who: Identity,
    Path((game, version)): Path<(String, String)>,
) -> Reply {
    let (game, owner) = owned_by(&w, &who, &game).await?;
    if !owner {
        return Err(not_owner());
    }
    let db = w.db();
    let versions = db.versions(&game.name).await.map_err(|e| failed(&e))?;
    let found = versions.iter().find(|v| v.version == version);
    let found = found.ok_or_else(|| (StatusCode::NOT_FOUND, "no such version".to_owned()))?;
    if found.state != VersionState::Withdrawn {
        let set =
            db.version_set(&game.name, &version, VersionState::Withdrawn, &found.generator, None);
        // False only when it was withdrawn in between, which is the same outcome.
        set.await.map_err(|e| failed(&e))?;
        tracing::info!(game = game.name, version, by = who.name, "catalogue version withdrawn");
    }
    page(&w, &who, &game, StatusCode::OK).await
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Near names: the same once look-alike letters are read as one, or a letter or two
    /// apart; far names: more apart, or short. The closest one wins.
    #[test]
    fn look_alike_names_are_near_and_far_ones_are_not() {
        let have: Vec<String> =
            ["Wind Waker", "Ocarina of Time", "Doom", "Go"].map(str::to_owned).into();
        for near in [
            "wind waker",
            "WindWaker",
            "W1nd Waker",
            "Wind Wakr",
            "Wind Wakers!",
            "Wínd Wäker",
            "Ｗｉｎｄ Ｗａｋｅｒ",
            "Wind Wаker",
            "VVind Waker",
            "0carina of Tirne",
            "Ocarina of Tim",
            "Loom",
        ] {
            assert!(look_alike(near, &have, 2).is_some(), "{near}");
        }
        for far in ["Wind Breaker", "Majora's Mask", "Doom Eternal", "Ox", "Do", "Pong"] {
            assert_eq!(look_alike(far, &have, 2), None, "{far}");
        }
        assert_eq!(look_alike("Doom", &have, 0), Some("Doom"), "the same once folded");
        assert_eq!(look_alike("Wind Wakr", &have, 0), None, "no edits allowed");
        let two: Vec<String> = ["Doom", "Dooms"].map(str::to_owned).into();
        assert_eq!(look_alike("Doomsz", &two, 2), Some("Dooms"), "the closest");
    }

    #[test]
    fn edits_count_inserts_deletes_and_replaces() {
        let e = |a: &str, b: &str| {
            edits(&a.chars().collect::<Vec<_>>(), &b.chars().collect::<Vec<_>>())
        };
        assert_eq!((e("", ""), e("abc", ""), e("", "ab")), (0, 3, 2));
        assert_eq!((e("kitten", "sitting"), e("flaw", "lawn"), e("same", "same")), (3, 2, 0));
    }
}
