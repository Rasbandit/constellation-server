//! The legacy generator path: `.apworld` and `.yaml` uploads the sidecar inspects in the
//! sandbox, and the worlds it generates from them there.

use super::*;

impl Worlds {
    /// Run one step of a catalogue check (see [`crate::checks`]), or a lobby's options read, in
    /// the sandbox on `apworld`,
    /// in a folder of its own under `tmp/` (cleared at startup) that goes when it ends.
    pub(crate) async fn sandboxed_check(
        &self,
        step: &crate::checks::Step,
        apworld: &[u8],
    ) -> Result<Vec<u8>, Failure> {
        use crate::checks::Step;
        let n = self.seq.fetch_add(1, Ordering::Relaxed);
        let tmp = self.dir.join("tmp").join(format!("check-{}-{n}", std::process::id()));
        let broken = |e: std::io::Error| Failure::Broken(format!("check folder: {e}"));
        let ran = async {
            let inside = format!("{JOB}/upload.apworld");
            let (unpacked, entries) = (
                self.limits.apworld_max_unpacked_bytes.to_string(),
                self.limits.apworld_max_entries.to_string(),
            );
            let inspect = Duration::from_millis(self.limits.inspect_timeout_ms);
            match step {
                Step::Inspect | Step::Scan => {
                    tokio::fs::create_dir_all(&tmp).await.map_err(broken)?;
                    tokio::fs::write(tmp.join("upload.apworld"), apworld).await.map_err(broken)?;
                    let cmd =
                        if *step == Step::Inspect { "inspect-apworld" } else { "scan-apworld" };
                    let args =
                        [cmd, &inside, "--max-unpacked", &unpacked, "--max-entries", &entries];
                    let mounts = [Mount::Ro(tmp.clone(), JOB.to_owned())];
                    self.sandbox()?.run(false, &mounts, &args, inspect).await
                }
                Step::Seed { module, .. } | Step::Options { module } => {
                    if !valid_module(module) {
                        return Err(Failure::Refused(format!("bad module name {module:?}")));
                    }
                    let worlds = tmp.join("apworlds");
                    tokio::fs::create_dir_all(&worlds).await.map_err(broken)?;
                    let file = worlds.join(format!("{module}.apworld"));
                    tokio::fs::write(file, apworld).await.map_err(broken)?;
                    let (custom, out) = (format!("{AP}/custom_worlds"), format!("{JOB}/out"));
                    // A seed generates; an options read only loads the world, as a seed does
                    // first, so it gets the same time limit.
                    let (cmd, seed) = match step {
                        Step::Seed { seed, .. } => ("check", Some(seed.to_string())),
                        _ => ("options", None),
                    };
                    let mut args = vec![cmd, "--ap", AP, "--apworlds", &custom, "--module", module];
                    let mut mounts = vec![Mount::Ro(worlds, custom.clone())];
                    if let Some(seed) = &seed {
                        args.extend(["--seed", seed, "--out", &out]);
                        mounts.push(Mount::Scratch(out.clone()));
                    }
                    let timeout = Duration::from_millis(self.limits.gen_timeout_ms);
                    self.sandbox()?.run(true, &mounts, &args, timeout).await
                }
            }
        };
        let result = ran.await;
        if let Err(e) = tokio::fs::remove_dir_all(&tmp).await
            && e.kind() != std::io::ErrorKind::NotFound
        {
            tracing::warn!(error = %e, dir = %tmp.display(), "check folder left behind");
        }
        result
    }
}

pub(super) async fn put_apworld(
    State(w): State<Arc<Worlds>>,
    RawQuery(q): RawQuery,
    body: Bytes,
) -> Reply {
    upload(&w, Kind::Apworld, q.as_deref(), &body).await
}

pub(super) async fn put_yaml(
    State(w): State<Arc<Worlds>>,
    RawQuery(q): RawQuery,
    body: Bytes,
) -> Reply {
    upload(&w, Kind::Yaml, q.as_deref(), &body).await
}

/// Check, inspect in the sandbox, then store an upload. The same content again returns the
/// stored record.
pub(super) async fn upload(w: &Worlds, kind: Kind, query: Option<&str>, body: &[u8]) -> Reply {
    let (name, id) = checked_upload(query, body, kind.cap(&w.limits))?;
    let (meta, status) = keep_upload(w, kind, &name, &id, body, false).await?;
    Ok(json_reply(status, &meta))
}

/// Store a JSON player file the server wrote itself (a lobby seat's), as `PUT /api/yamls`
/// stores an upload named `name`; its id. Its record is read from the JSON here, as on a
/// server without the sandbox: the server made the file, so nothing in it needs inspecting.
pub(crate) async fn store_player_file(
    w: &Worlds,
    name: &str,
    body: &[u8],
) -> Result<String, (StatusCode, String)> {
    let cap = Kind::Yaml.cap(&w.limits);
    if body.len() > cap {
        return Err((StatusCode::PAYLOAD_TOO_LARGE, format!("a player file is over {cap} bytes")));
    }
    let id = content_id(body);
    keep_upload(w, Kind::Yaml, name, &id, body, true).await?;
    Ok(id)
}

/// The record of upload `id` and 200 when it is stored whole; else it is inspected, stored,
/// and answered with 201. `ours`: a JSON player file the server wrote ([`store_player_file`]).
async fn keep_upload(
    w: &Worlds,
    kind: Kind,
    name: &str,
    id: &str,
    body: &[u8],
    ours: bool,
) -> Result<(Value, StatusCode), (StatusCode, String)> {
    if let Some(meta) = w.intact_upload(kind, id).await.map_err(internal)? {
        return Ok((meta, StatusCode::OK));
    }
    let n = w.seq.fetch_add(1, Ordering::Relaxed);
    let tmp = w.dir.join("tmp").join(format!("{id}-{}-{n}", std::process::id()));
    let result = inspect_and_store(w, kind, name, id, body, &tmp, ours).await;
    if let Err(e) = std::fs::remove_dir_all(&tmp) {
        tracing::warn!(error = %e, dir = %tmp.display(), "temporary upload folder left behind");
    }
    let meta = result?;
    tracing::info!(kind = kind.folder(), id, name, "upload stored");
    Ok((meta, StatusCode::CREATED))
}

async fn inspect_and_store(
    w: &Worlds,
    kind: Kind,
    name: &str,
    id: &str,
    body: &[u8],
    tmp: &Path,
    ours: bool,
) -> Result<Value, (StatusCode, String)> {
    let file = format!("upload.{}", kind.ext());
    std::fs::create_dir_all(tmp).map_err(internal)?;
    std::fs::write(tmp.join(&file), body).map_err(internal)?;
    let mut meta = match (&w.sandbox, kind) {
        (None, Kind::Yaml) => json_player(body)?,
        (_, Kind::Yaml) if ours => json_player(body)?,
        _ => inspect_in_sandbox(w, kind, &file, tmp).await?,
    };
    // The server's own fields last, so the sidecar can never set them.
    for (k, v) in [("id", json!(id)), ("name", json!(name)), ("bytes", json!(body.len()))] {
        meta[k] = v;
    }
    let key = manifests::key_of(id).ok_or_else(|| internal("an upload id that is not hex"))?;
    w.store_upload(kind, key, &meta, body).await.map_err(store_error)?;
    Ok(meta)
}

/// What the sidecar finds in an `.apworld` or a player `.yaml` (the file is `tmp/<file>`).
async fn inspect_in_sandbox(
    w: &Worlds,
    kind: Kind,
    file: &str,
    tmp: &Path,
) -> Result<Value, (StatusCode, String)> {
    let inside = format!("{JOB}/{file}");
    let (unpacked, entries) =
        (w.limits.apworld_max_unpacked_bytes.to_string(), w.limits.apworld_max_entries.to_string());
    let args: Vec<&str> = match kind {
        Kind::Apworld => {
            vec!["inspect-apworld", &inside, "--max-unpacked", &unpacked, "--max-entries", &entries]
        }
        Kind::Yaml => vec!["inspect-yaml", &inside],
    };
    let timeout = Duration::from_millis(w.limits.inspect_timeout_ms);
    let found = w
        .sandbox()
        .map_err(failure_reply)?
        .run(false, &[Mount::Ro(tmp.to_owned(), JOB.to_owned())], &args, timeout)
        .await
        .map_err(failure_reply)?;
    let found: Value = serde_json::from_slice(&found)
        .map_err(|e| internal(format!("sidecar printed bad JSON: {e}")))?;
    match (kind, found) {
        (Kind::Apworld, Value::Object(o)) => {
            if !o.get("module").and_then(Value::as_str).is_some_and(valid_module) {
                return Err((StatusCode::UNPROCESSABLE_ENTITY, "bad module name".to_owned()));
            }
            Ok(Value::Object(o))
        }
        (Kind::Yaml, players @ Value::Array(_)) => Ok(json!({"players": players})),
        (_, other) => Err(internal(format!("unexpected inspect result {other}"))),
    }
}

/// What Archipelago imports as `worlds.<module>`; also the file name in `custom_worlds`, so it
/// must never hold a path separator (the sidecar checks the same).
pub(crate) fn valid_module(m: &str) -> bool {
    let mut c = m.chars();
    c.next().is_some_and(|f| f.is_ascii_alphabetic() || f == '_')
        && c.all(|x| x.is_ascii_alphanumeric() || x == '_')
}

pub(super) async fn list_apworlds(State(w): State<Arc<Worlds>>) -> Reply {
    list(&w, Kind::Apworld).await
}

pub(super) async fn list_yamls(State(w): State<Arc<Worlds>>) -> Reply {
    list(&w, Kind::Yaml).await
}

pub(super) async fn list(w: &Worlds, kind: Kind) -> Reply {
    let records = w.store.upload_list(kind.store()).await.map_err(store_error)?;
    let mut all: Vec<Value> = records.iter().filter_map(|r| serde_json::from_str(r).ok()).collect();
    let key = |v: &Value| (v["name"].as_str().unwrap_or("").to_owned(), v["id"].to_string());
    all.sort_by_key(key);
    Ok(json_reply(StatusCode::OK, &Value::Array(all)))
}

/// Lay out a world folder: the chosen files, written from the store (apworlds named by
/// module, as the generator loads them).
pub(super) async fn prepare(
    w: &Worlds,
    world: &Path,
    apworlds: &[Value],
    yamls: &[Value],
) -> Result<(), String> {
    // Written off the runtime's threads: an apworld may be up to its cap. Its own wording of a
    // stopped write: see #220.
    let blocking = async |f: Box<dyn FnOnce() -> std::io::Result<()> + Send>| {
        let done = tokio::task::spawn_blocking(f).await;
        done.map_err(|e| format!("the write stopped: {e}"))?.map_err(|e| e.to_string())
    };
    let subs = ["apworlds", "yamls"].map(|sub| world.join(sub));
    blocking(Box::new(move || subs.iter().try_for_each(std::fs::create_dir_all))).await?;
    for (kind, metas) in [(Kind::Apworld, apworlds), (Kind::Yaml, yamls)] {
        for m in metas {
            let id = m["id"].as_str().unwrap_or("");
            let stem = if kind == Kind::Apworld { m["module"].as_str().unwrap_or("") } else { id };
            let file = w.upload_file(kind, id).await?;
            let to = world.join(kind.folder()).join(format!("{stem}.{}", kind.ext()));
            blocking(Box::new(move || std::fs::write(&to, file))).await?;
        }
    }
    Ok(())
}

/// The legacy branch of `POST /api/worlds`: `{"apworlds": [<id>...], "yamls": [<id>...]}`, a
/// world the sidecar generates from the chosen files, laid out in its job folder first.
/// The catalogue games in `body.games` (by name): each one's newest version that is live and
/// was checked with the server's generator, as the upload record of its `.apworld` and what
/// the world's status records (`{game, version, apworld}`). A game that has none is a 400, and
/// a game not yet approved is one only its owners and the admins may name (#192).
pub(super) async fn chosen_games(
    w: &Worlds,
    who: &Identity,
    body: &Value,
) -> Result<(Vec<Value>, Vec<Value>), (StatusCode, String)> {
    let bad = |e: String| (StatusCode::BAD_REQUEST, e);
    let Some(names) = body.get("games") else { return Ok((Vec::new(), Vec::new())) };
    let names = names.as_array().ok_or_else(|| bad("games must be a list".to_owned()))?;
    let (mut metas, mut used) = (Vec::with_capacity(names.len()), Vec::with_capacity(names.len()));
    for raw in names {
        let name = raw.as_str().ok_or_else(|| bad(format!("games: bad name {raw}")))?;
        let game = crate::catalogue::visible_game(w, who, name).await.map_err(store_error)?;
        let game = game.ok_or_else(|| bad(format!("games: no game {name:?}")))?;
        if used.iter().any(|u: &Value| u["game"] == game.name.as_str()) {
            return Err(bad(format!("games: {:?} is listed twice", game.name)));
        }
        // Without the server's generator version no version can be its match.
        let live = match w.generator() {
            Some(generator) => {
                w.store.version_latest_live(&game.name, generator).await.map_err(store_error)?
            }
            None => None,
        };
        let v = live.ok_or_else(|| {
            bad(format!("games: {:?} has no version that passed its checks", game.name))
        })?;
        let id = crate::hex(&v.apworld);
        let meta = w.upload_meta(Kind::Apworld, &id).await.map_err(internal)?;
        let meta = meta.ok_or_else(|| internal(format!("catalogue upload {id} is missing")))?;
        metas.push(meta);
        used.push(json!({"game": game.name, "version": v.version, "apworld": id}));
    }
    Ok((metas, used))
}

pub(super) async fn create_legacy_world(
    w: &Arc<Worlds>,
    req: &Value,
    who: &Identity,
    slot: JobSlot,
) -> Reply {
    let status = legacy_job(w, req, who, None).await?;
    queue(w, status, slot).await
}

/// Queue a legacy world `id` (from [`Worlds::fresh_world_id`], so the caller can record it
/// first) for account `who` from `req`, as `POST /api/worlds` does for one of its accounts;
/// its room is listed under `room_key` when that key is free (a lobby's). Too many queued is
/// a 503.
pub(crate) async fn start_legacy_world(
    w: &Arc<Worlds>,
    req: &Value,
    who: &Identity,
    id: &str,
    room_key: &RoomKey,
) -> Result<(), (StatusCode, String)> {
    let busy = || {
        (
            StatusCode::SERVICE_UNAVAILABLE,
            "busy: too many generations are queued; retry later".to_owned(),
        )
    };
    let slot = w.admit().ok_or_else(busy)?;
    let mut status = legacy_job(w, req, who, Some(id)).await?;
    status[WANTED_ROOM_KEY] = json!(room_key.as_str());
    queue(w, status, slot).await?;
    Ok(())
}

/// A legacy world's queued status for `who`, its job folder laid out with the chosen files;
/// its id is `id` when given, else a new one.
async fn legacy_job(
    w: &Arc<Worlds>,
    req: &Value,
    who: &Identity,
    id: Option<&str>,
) -> Result<Value, (StatusCode, String)> {
    let bad = |e: String| (StatusCode::BAD_REQUEST, e);
    let owner = Some(who.subject.as_str());
    let (games, used) = chosen_games(w, who, req).await?;
    // A world of catalogue games only needs no uploaded ones.
    let mut apworlds = if req.get("apworlds").is_none() && !games.is_empty() {
        Vec::new()
    } else {
        chosen(w, req, "apworlds", Kind::Apworld).await?
    };
    for g in games {
        if apworlds.iter().any(|m| m["id"] == g["id"]) {
            return Err(bad(format!("apworlds: {} is also a chosen game's", g["id"])));
        }
        apworlds.push(g);
    }
    let yamls = chosen(w, req, "yamls", Kind::Yaml).await?;
    if yamls.is_empty() {
        return Err(bad("choose at least one yaml".to_owned()));
    }
    let mut modules: Vec<&str> = apworlds.iter().filter_map(|m| m["module"].as_str()).collect();
    modules.sort_unstable();
    if modules.windows(2).any(|p| p.first() == p.get(1)) {
        return Err(bad("two apworlds have the same module name".to_owned()));
    }
    let (apworld_ids, yaml_ids) = (ids(&apworlds), ids(&yamls));
    let id = id.map_or_else(|| new_world_id(w, &[&apworld_ids, &yaml_ids]), str::to_owned);
    let world = w.dir.join("worlds").join(&id);
    if let Err(e) = prepare(w, &world, &apworlds, &yamls).await {
        drop(std::fs::remove_dir_all(&world));
        return Err(internal(e));
    }
    let mut status =
        json!({"id": id, "status": "queued", "apworlds": apworld_ids, "yamls": yaml_ids});
    // The versions it uses: the room keeps them whatever happens to them later.
    if !used.is_empty() {
        status["games"] = Value::Array(used);
    }
    with_owner(&mut status, owner);
    Ok(status)
}

/// The status field naming the key a world's room is to be listed under (a lobby's).
pub(super) const WANTED_ROOM_KEY: &str = "wanted_room_key";

/// What `ap_gen.py generate` prints. The bundle stays raw text (no tree of values in memory);
/// `parse_bundle` parses it into its typed form.
#[derive(Debug, serde::Deserialize)]
pub(super) struct GenOut {
    pub(super) report: Value,
    pub(super) bundle: Box<serde_json::value::RawValue>,
}

impl GenOut {
    pub(super) fn parse(stdout: &[u8]) -> Result<Self, String> {
        serde_json::from_slice(stdout)
            .map_err(|e| format!("the sidecar's result is malformed: {e}"))
    }
}

/// A legacy world: the sidecar generates it in the sandbox from the chosen files.
pub(super) async fn generate_sandboxed(
    w: &Worlds,
    world: &Path,
    wanted: Option<RoomKey>,
) -> Result<(Loaded, Value), String> {
    let (custom, yamls, out) =
        (format!("{AP}/custom_worlds"), format!("{JOB}/yamls"), format!("{JOB}/out"));
    let mounts = [
        Mount::Ro(world.join("apworlds"), custom.clone()),
        Mount::Ro(world.join("yamls"), yamls.clone()),
        Mount::Scratch(out.clone()),
    ];
    let args = ["generate", "--ap", AP, "--apworlds", &custom, "--yamls", &yamls, "--out", &out];
    let timeout = Duration::from_millis(w.limits.gen_timeout_ms);
    #[cfg(test)]
    if let Some(fake) = &w.fake_generation {
        return publish(w, fake(world), wanted).await;
    }
    // The job folder (its copies of the inputs) goes when the job ends ([`generate`]).
    let sandbox = w.sandbox().map_err(|e| e.to_string())?;
    match sandbox.run(true, &mounts, &args, timeout).await {
        Ok(stdout) => publish(w, stdout, wanted).await,
        Err(e) => Err(e.to_string()),
    }
}

/// Import the sidecar's v1 bundle (encoded to v2 off the runtime) into the host's store: its
/// seed and packages, never a file. With `--rooms` it is also listed as a room, after its seed
/// name is claimed, under the key `wanted` when that is free.
pub(super) async fn publish(
    w: &Worlds,
    stdout: Vec<u8>,
    wanted: Option<RoomKey>,
) -> Result<(Loaded, Value), String> {
    let limits = w.limits;
    let parsed = try_blocking(move || {
        let out = GenOut::parse(&stdout)?;
        parse_bundle(out.bundle.get().as_bytes(), &limits).map(|loaded| (loaded, out.report))
    });
    let (loaded, report) = parsed.await?;
    publish_loaded(w, loaded.clone(), wanted).await?;
    Ok((loaded, report))
}
