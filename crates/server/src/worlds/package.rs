//! World packages (`.randopack`, design doc 19 section 5): `PUT /api/packages` takes a package a
//! signed-in account packed with `rando pack`, checks it as untrusted input, rebuilds its
//! `source/` with the same build code this server ships, and publishes its manifest under its
//! `name` and `version`.
//!
//! The zip is read, its entries inflated, its hashes checked and its source rebuilt in one job
//! ([`check`]), in a capped child process like a manifest check (`sandbox::run_job`: address
//! space, CPU time and wall clock caps, no environment, killed at its timeout), never in the
//! server's own process. Then the server checks the version rules (section 6), runs the
//! manifest through the engine's check (`prepare`, as `PUT /api/manifests` does), and stores it
//! in the manifest store.
//!
//! The zip reader is our own, over the raw bytes, so the bytes checked are the bytes used: one
//! reader, which takes only the plain shape `rando pack` writes (entries back to back from the
//! first byte, in central directory order, then the directory, then a bare end record).

use super::*;
use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;

/// The job name of a package check (`sandbox::job`).
pub(crate) const JOB: &str = "package";

/// The caps a package check runs under, sent to the job with the package.
#[derive(Debug, Clone, Copy, serde::Serialize, serde::Deserialize)]
pub(crate) struct Caps {
    max_bytes: usize,
    max_entries: usize,
    max_path_bytes: usize,
    max_entry_bytes: usize,
    max_unpacked_bytes: usize,
    max_ratio: u64,
    ratio_exempt_bytes: usize,
    manifest_max_bytes: usize,
    settings_max_bytes: usize,
    meta_max_bytes: usize,
    source_max_bytes: usize,
}

impl Caps {
    pub(crate) const fn of(l: &Limits) -> Self {
        Self {
            max_bytes: l.format.package_max_bytes,
            max_entries: l.format.package_max_entries,
            max_path_bytes: l.format.package_max_path_bytes,
            max_entry_bytes: l.format.package_max_entry_bytes,
            max_unpacked_bytes: l.format.package_max_unpacked_bytes,
            max_ratio: l.format.package_max_ratio,
            ratio_exempt_bytes: l.format.package_ratio_exempt_bytes,
            manifest_max_bytes: l.format.manifest_max_bytes,
            settings_max_bytes: l.format.package_max_settings_bytes,
            meta_max_bytes: l.format.package_meta_max_bytes,
            source_max_bytes: l.format.package_max_source_bytes,
        }
    }
}

/// What a package that passed [`check`] is; its manifest travels beside it.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct Checked {
    pub(crate) name: String,
    pub(crate) version: String,
    /// The SHA-256 of `sha256.txt`, hex: it covers every other entry.
    pub(crate) sums: String,
}

/// The child side of a package check: the input is a `data_fill::job::frame` of [`Caps`]
/// (JSON) and the package, the output one of [`Checked`] and the manifest.
///
/// # Errors
/// Why the package is refused.
pub(crate) fn job(input: &[u8]) -> Result<Vec<u8>, String> {
    let (caps, zip) = data_fill::job::unframe(input)?;
    let caps: Caps = serde_json::from_slice(caps).map_err(|e| format!("package caps: {e}"))?;
    let (checked, manifest) = check(zip, &caps)?;
    data_fill::job::frame(&serde_json::to_vec(&checked).map_err(|e| e.to_string())?, &manifest)
}

/// The one check every package path goes through (doc 19 sections 5.1 to 5.3): the zip
/// itself, the layout and its caps, `sha256.txt`, and the rebuild of `source/`, which must
/// give every entry byte for byte. Returns the package and its manifest.
///
/// # Errors
/// The first reason the package is refused.
pub(crate) fn check(zip: &[u8], caps: &Caps) -> Result<(Checked, Vec<u8>), String> {
    let entries = unzip(zip, caps)?;
    layout(&entries, caps)?;
    sums(&entries)?;
    rebuild(&entries)?;
    // Equal to the rebuild, so `meta.json` is the canonical one the build wrote.
    let meta: Value = serde_json::from_slice(&entries["meta.json"]).map_err(|e| e.to_string())?;
    let field =
        |k: &str| meta["world"][k].as_str().map(str::to_owned).ok_or(format!("meta.json: no {k}"));
    let checked = Checked {
        name: field("name")?,
        version: field("version")?,
        sums: hex(&Sha256::digest(&entries["sha256.txt"])),
    };
    Ok((checked, entries["manifest.json"].clone()))
}

fn u16_at(b: &[u8], at: usize) -> Result<u16, String> {
    let x = b.get(at..at + 2).ok_or("the zip is cut short")?;
    Ok(u16::from_le_bytes([x[0], x[1]]))
}

fn u32_at(b: &[u8], at: usize) -> Result<u32, String> {
    let x = b.get(at..at + 4).ok_or("the zip is cut short")?;
    Ok(u32::from_le_bytes([x[0], x[1], x[2], x[3]]))
}

fn at(n: u32) -> usize {
    n as usize
}

/// The end record (22 bytes, no comment), the central directory before it, and each entry's
/// local header and data, every entry inflated within its caps: path to bytes.
fn unzip(zip: &[u8], caps: &Caps) -> Result<BTreeMap<String, Vec<u8>>, String> {
    const END: u32 = 0x0605_4b50;
    const CENTRAL: u32 = 0x0201_4b50;
    const LOCAL: u32 = 0x0403_4b50;
    if zip.len() > caps.max_bytes {
        return Err(format!("the package is over {} bytes", caps.max_bytes));
    }
    // The end record is the last 22 bytes: no archive comment and nothing after it.
    let end = zip.len().checked_sub(22).ok_or("not a zip: too short")?;
    if u32_at(zip, end)? != END {
        return Err("not a zip a package may be: no end record in its last 22 bytes (an archive comment, or bytes after the end)".into());
    }
    let (disk, dir_disk) = (u16_at(zip, end + 4)?, u16_at(zip, end + 6)?);
    let (here, count) = (u16_at(zip, end + 8)?, u16_at(zip, end + 10)?);
    let (dir_size, dir_at) = (u32_at(zip, end + 12)?, u32_at(zip, end + 16)?);
    if disk != 0 || dir_disk != 0 || here != count {
        return Err("a split archive".into());
    }
    if count == u16::MAX || dir_size == u32::MAX || dir_at == u32::MAX {
        return Err("a zip64 archive".into());
    }
    if usize::from(count) > caps.max_entries {
        return Err(format!("more than {} entries", caps.max_entries));
    }
    // The directory ends where the end record starts: no zip64 records, nothing between.
    if at(dir_at).checked_add(at(dir_size)) != Some(end) {
        return Err("bytes between the central directory and the end record".into());
    }
    let (mut pos, mut next, mut total) = (at(dir_at), 0_usize, 0_usize);
    let mut out = BTreeMap::new();
    let mut folded = BTreeSet::new();
    for _ in 0..count {
        if u32_at(zip, pos)? != CENTRAL {
            return Err("a bad central directory".into());
        }
        let made_by = u16_at(zip, pos + 4)?;
        let flags = u16_at(zip, pos + 8)?;
        let method = u16_at(zip, pos + 10)?;
        let (crc, packed, size) =
            (u32_at(zip, pos + 16)?, u32_at(zip, pos + 20)?, u32_at(zip, pos + 24)?);
        let (name_len, extra_len) =
            (usize::from(u16_at(zip, pos + 28)?), usize::from(u16_at(zip, pos + 30)?));
        let (comment_len, start_disk) = (u16_at(zip, pos + 32)?, u16_at(zip, pos + 34)?);
        let attrs = u32_at(zip, pos + 38)?;
        let local = u32_at(zip, pos + 42)?;
        let name = zip.get(pos + 46..pos + 46 + name_len).ok_or("the zip is cut short")?;
        let extra = zip
            .get(pos + 46 + name_len..pos + 46 + name_len + extra_len)
            .ok_or("the zip is cut short")?;
        pos += 46 + name_len + extra_len + usize::from(comment_len);
        let path = entry_path(name, caps)?;
        let refuse = |why: &str| Err(format!("{path}: {why}"));
        // Bit 11 (UTF-8 names) and bits 1-2 (deflate's level) only: no encryption (bit 0), no
        // data descriptor (bit 3), nothing else.
        if flags & !0x0806 != 0 {
            return refuse("encrypted, a data descriptor, or a zip flag a package may not use");
        }
        if method != 0 && method != 8 {
            return refuse("a compression method other than stored and deflate");
        }
        if comment_len != 0 || start_disk != 0 {
            return refuse("an entry comment, or an entry on another disk");
        }
        if packed == u32::MAX || size == u32::MAX || local == u32::MAX {
            return refuse("a zip64 entry");
        }
        allowed_extra(extra).map_err(|e| format!("{path}: {e}"))?;
        // A Unix entry's type bits must say a plain file; a DOS one may not be a folder.
        let unix = made_by >> 8 == 3;
        let kind = attrs >> 16 & 0o170_000;
        if (unix && kind != 0 && kind != 0o100_000) || (!unix && attrs & 0x10 != 0) {
            return refuse("a link, a folder or another entry that is not a plain file");
        }
        // Entries back to back from the first byte, in directory order: no bytes before the
        // first one, no gaps, no overlaps.
        if at(local) != next {
            return refuse(
                "not where the entry before it ends (bytes before or between entries, or entries that overlap)",
            );
        }
        let l = at(local);
        if u32_at(zip, l)? != LOCAL {
            return refuse("no local header");
        }
        let local_name_len = usize::from(u16_at(zip, l + 26)?);
        let local_extra_len = usize::from(u16_at(zip, l + 28)?);
        let same = u16_at(zip, l + 6)? == flags
            && u16_at(zip, l + 8)? == method
            && u32_at(zip, l + 14)? == crc
            && u32_at(zip, l + 18)? == packed
            && u32_at(zip, l + 22)? == size
            && zip.get(l + 30..l + 30 + local_name_len) == Some(name);
        if !same {
            return refuse("its local header disagrees with the central directory");
        }
        let local_extra =
            zip.get(l + 30 + local_name_len..l + 30 + local_name_len + local_extra_len);
        allowed_extra(local_extra.ok_or("the zip is cut short")?)
            .map_err(|e| format!("{path}: {e}"))?;
        let data_at = l + 30 + local_name_len + local_extra_len;
        let data = zip.get(data_at..data_at + at(packed)).ok_or("the zip is cut short")?;
        next = data_at + at(packed);
        let room = caps.max_entry_bytes.min(caps.max_unpacked_bytes - total);
        let bytes = inflate(data, method == 8, room, caps).map_err(|e| format!("{path}: {e}"))?;
        if bytes.len() != at(size) {
            return refuse("inflates to another size than its header says");
        }
        let mut sum = flate2::Crc::new();
        sum.update(&bytes);
        if sum.sum() != crc {
            return refuse("its CRC-32 does not match");
        }
        total += bytes.len();
        // ASCII paths only (`entry_path`), so case folding is ASCII lowercase.
        if !folded.insert(path.to_ascii_lowercase()) {
            return refuse("a second entry of this path, ignoring case");
        }
        out.insert(path, bytes);
    }
    // The directory holds its `count` entries and nothing after them.
    if pos != end {
        return Err("bytes after the last central directory entry".into());
    }
    if next != at(dir_at) {
        return Err("bytes between the last entry and the central directory".into());
    }
    // A file whose path is also a folder of another entry.
    for p in &folded {
        let mut cut = p.as_str();
        while let Some((folder, _)) = cut.rsplit_once('/') {
            if folded.contains(folder) {
                return Err(format!("{folder} is a file and a folder"));
            }
            cut = folder;
        }
    }
    Ok(out)
}

/// An entry's path: ASCII, and the one rule the build tool opens paths by
/// (`world_build::front::safe`: relative, no `.` or `..` segment, no backslash, letters, digits
/// and `_-./` only), at most `max_path_bytes`.
fn entry_path(name: &[u8], caps: &Caps) -> Result<String, String> {
    let shown = String::from_utf8_lossy(name);
    if name.len() > caps.max_path_bytes {
        return Err(format!("{shown:?}: a path over {} bytes", caps.max_path_bytes));
    }
    match std::str::from_utf8(name) {
        Ok(p) if world_build::front::safe(p) => Ok(p.to_owned()),
        _ => Err(format!("{shown:?} is not a plain relative path (letters, digits and _-./)")),
    }
}

/// Extra fields: only the extended timestamp (0x5455) and the Unix owner (0x7875) that common
/// zip tools write, whole. Zip64 (0x0001) and every other kind is refused.
fn allowed_extra(mut extra: &[u8]) -> Result<(), String> {
    while !extra.is_empty() {
        let id = u16_at(extra, 0).map_err(|_| "a cut extra field")?;
        let len = usize::from(u16_at(extra, 2).map_err(|_| "a cut extra field")?);
        if id != 0x5455 && id != 0x7875 {
            return Err(format!("an extra field of kind {id:#06x}"));
        }
        extra = extra.get(4 + len..).ok_or("a cut extra field")?;
    }
    Ok(())
}

/// `data` inflated (or as stored), counted while it inflates: at most `room` bytes, an entry
/// past `ratio_exempt_bytes` at most `max_ratio` times its compressed size, and every byte of
/// `data` part of the deflate stream (nothing after its end).
fn inflate(data: &[u8], deflated: bool, room: usize, caps: &Caps) -> Result<Vec<u8>, String> {
    if !deflated {
        return if data.len() > room {
            Err(format!("past {room} bytes"))
        } else {
            Ok(data.to_vec())
        };
    }
    let mut reader = flate2::read::DeflateDecoder::new(data);
    let mut out = Vec::new();
    let mut chunk = vec![0; 64 * 1024];
    loop {
        let n = reader.read(&mut chunk).map_err(|e| format!("does not inflate: {e}"))?;
        if n == 0 {
            break;
        }
        out.extend_from_slice(&chunk[..n]);
        if out.len() > room {
            return Err(format!("inflates past {room} bytes"));
        }
        if out.len() > caps.ratio_exempt_bytes
            && out.len() as u64 > caps.max_ratio.saturating_mul(data.len() as u64)
        {
            return Err(format!("inflates past {} times its compressed size", caps.max_ratio));
        }
    }
    if reader.total_in() != data.len() as u64 {
        return Err("bytes after its deflate stream, inside its compressed size".into());
    }
    Ok(out)
}

/// The layout of doc 19 section 4.1, with its caps: the four fixed entries, `assets/`, and
/// `source/` (required to publish) holding only `rando.toml`, `rando.lock`, `.rando` and
/// `.csv` files.
fn layout(entries: &BTreeMap<String, Vec<u8>>, caps: &Caps) -> Result<(), String> {
    let (mut modules, mut source) = (0, 0);
    for (path, bytes) in entries {
        let cap = match path.as_str() {
            "manifest.json" => caps.manifest_max_bytes,
            "settings.json" => caps.settings_max_bytes,
            "meta.json" => caps.meta_max_bytes,
            "sha256.txt" => caps.max_entry_bytes,
            p if p.starts_with("assets/") => caps.max_entry_bytes,
            p => {
                let file =
                    p.strip_prefix("source/").ok_or(format!("{p} is not part of a package"))?;
                let module = file.ends_with(".rando") || file.ends_with(".csv");
                if !module && file != "rando.toml" && file != "rando.lock" {
                    return Err(format!(
                        "{p}: source/ holds rando.toml, rando.lock, .rando and .csv files only"
                    ));
                }
                modules += usize::from(module);
                source += bytes.len();
                rando_limits::WORLD_SOURCE_MAX_BYTES
            }
        };
        if bytes.len() > cap {
            return Err(format!("{path} is over {cap} bytes"));
        }
    }
    if modules > rando_limits::WORLD_MODULES_MAX {
        return Err(format!(
            "more than {} .rando and table files",
            rando_limits::WORLD_MODULES_MAX
        ));
    }
    if source > caps.source_max_bytes {
        return Err(format!("source/ is over {} bytes", caps.source_max_bytes));
    }
    for need in ["manifest.json", "meta.json", "settings.json", "sha256.txt"] {
        if !entries.contains_key(need) {
            return Err(format!("no {need}"));
        }
    }
    if !entries.contains_key("source/rando.toml") {
        return Err("no source/: a package needs its source to be published (rando pack without --no-source)".into());
    }
    Ok(())
}

/// `sha256.txt` lists every other entry once, sorted by path, each with its SHA-256.
fn sums(entries: &BTreeMap<String, Vec<u8>>) -> Result<(), String> {
    let text =
        std::str::from_utf8(&entries["sha256.txt"]).map_err(|_| "sha256.txt is not UTF-8")?;
    let mut listed: Vec<&str> = Vec::new();
    for line in text.split_terminator('\n') {
        let (sum, path) =
            line.split_once("  ").ok_or(format!("sha256.txt: a bad line {line:?}"))?;
        let bytes = entries.get(path).filter(|_| path != "sha256.txt");
        let bytes =
            bytes.ok_or(format!("sha256.txt lists {path:?}, which is not in the package"))?;
        if hex(&Sha256::digest(bytes)) != sum {
            return Err(format!("{path}: its SHA-256 is not the one sha256.txt lists"));
        }
        if listed.last().is_some_and(|last| *last >= path) {
            return Err("sha256.txt is not sorted by path, or lists a path twice".into());
        }
        listed.push(path);
    }
    if listed.len() + 1 != entries.len() || !text.ends_with('\n') {
        return Err("sha256.txt does not list every entry".into());
    }
    Ok(())
}

/// Build `source/` (with the package's assets) as `rando pack` would, with this server's build
/// code, and require every entry byte for byte (doc 19 section 5.3).
fn rebuild(entries: &BTreeMap<String, Vec<u8>>) -> Result<(), String> {
    let ours = concat!("rando ", env!("CARGO_PKG_VERSION"));
    let theirs = serde_json::from_slice::<Value>(&entries["meta.json"])
        .ok()
        .and_then(|m| m["tool"].as_str().map(str::to_owned))
        .unwrap_or_else(|| "an unknown rando".to_owned());
    let hint = if theirs == ours {
        String::new()
    } else {
        format!(
            "; it was packed by {theirs} and this server runs {ours}: update rando and pack again"
        )
    };
    let folder = world_build::pack::Unpacked::from_entries(entries)?;
    // The format limits are never set from the environment (`config::load`): the design ones.
    let built = world_build::pack::layout(&folder, true, &rando_limits::Limits::DESIGN)
        .map_err(|e| format!("the rebuild of source/ failed{hint}:\n{}", e.join("\n")))?;
    let mut paths: Vec<&String> = entries.keys().chain(built.entries.keys()).collect();
    paths.sort_unstable();
    paths.dedup();
    // `sha256.txt` last: it differs whenever any other entry does, so another entry that
    // differs is the one to name.
    paths.sort_by_key(|p| *p == "sha256.txt");
    for path in paths {
        let (packed, rebuilt) = (entries.get(path), built.entries.get(path));
        if packed != rebuilt {
            let sum = |b: Option<&Vec<u8>>| {
                b.map_or_else(|| "none".to_owned(), |b| hex(&Sha256::digest(b)))
            };
            return Err(format!(
                "{path} differs from the rebuild of source/ (packed {}, rebuilt {}){hint}",
                sum(packed),
                sum(rebuilt)
            ));
        }
    }
    Ok(())
}

/// Every item and location id of `old` (a published version's manifest) is still in `new`, and
/// every name both declare keeps its id (doc 19 section 6). A `was` rename moves a name and
/// keeps its id, so it passes.
pub(crate) fn ids_kept(old: &Value, new: &Value, old_version: &str) -> Result<(), String> {
    for section in ["items", "locations"] {
        let ids = |m: &Value| -> BTreeMap<String, i64> {
            m[section]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|e| Some((e["key"].as_str()?.to_owned(), e["id"].as_i64()?)))
                .collect()
        };
        let (was, now) = (ids(old), ids(new));
        let kept: BTreeSet<i64> = now.values().copied().collect();
        for (key, id) in &was {
            let moved = now.get(key).is_some_and(|n| n != id);
            if moved || !kept.contains(id) {
                return Err(format!(
                    "{section} {key}: its id {id}, published in version {old_version}, {}; restore rando.lock from version control and pack again",
                    if moved { "changed" } else { "is gone" }
                ));
            }
        }
    }
    Ok(())
}

pub(super) async fn put_package(State(w): State<Arc<Worlds>>, who: Identity, body: Bytes) -> Reply {
    upload_package(&w, &who.name, &body).await
}

/// Check a package in a capped child process, then the version rules, then the manifest's
/// engine check, then store the manifest and publish the version. A refused upload stores
/// nothing.
pub(super) async fn upload_package(w: &Worlds, owner: &str, body: &[u8]) -> Reply {
    let Ok(_check) = w.checks.try_acquire() else {
        return Ok(busy(w, "too many packages are being checked"));
    };
    let caps = serde_json::to_vec(&Caps::of(&w.limits)).map_err(internal)?;
    let input = data_fill::job::frame(&caps, body).map_err(internal)?;
    let timeout = Duration::from_millis(w.limits.inspect_timeout_ms);
    let out = w.run_job(JOB, &input, timeout).await.map_err(failure_reply)?;
    let (head, manifest) = data_fill::job::unframe(&out).map_err(internal)?;
    let p: Checked = serde_json::from_slice(head).map_err(internal)?;
    let refused = |why: String| (StatusCode::UNPROCESSABLE_ENTITY, why);
    let taken = || {
        let why = format!("version {} is already published; raise the version", p.version);
        (StatusCode::CONFLICT, why)
    };
    let not_owner = || (StatusCode::FORBIDDEN, format!("{} belongs to another account", p.name));
    let sums = manifests::key_of(&p.sums).ok_or_else(|| internal("bad sums from the check"))?;
    let new: Value = serde_json::from_slice(manifest).map_err(|e| refused(e.to_string()))?;
    let id = log::blob_key(manifest);
    let version = log::PackageVersion {
        name: p.name.clone(),
        version: p.version.clone(),
        owner: owner.to_owned(),
        manifest: id,
        sums,
    };
    let mut prepared = None;
    // A version published since the read below makes the publish stale: read and check again.
    for _ in 0..w.limits.package_publish_tries {
        let published = w.store.package_versions(&p.name).await.map_err(store_error)?;
        if published.iter().any(|v| v.owner != owner) {
            return Err(not_owner());
        }
        if published.iter().any(|v| v.version == p.version && v.sums != sums) {
            return Err(taken());
        }
        for v in published.iter().filter(|v| v.version != p.version) {
            let old = w.manifests.bytes(&hex(&v.manifest)).await.map_err(store_error)?;
            let old = old.ok_or_else(|| {
                internal(format!("{} {}: its manifest is gone", v.name, v.version))
            })?;
            let old: Value = serde_json::from_slice(&old).map_err(internal)?;
            ids_kept(&old, &new, &v.version).map_err(refused)?;
        }
        if prepared.is_none() {
            let (found, file) = prepare_manifest(w, manifest).await.map_err(failure_reply)?;
            if found["game"].as_str() != Some(p.name.as_str()) {
                return Err(refused(format!(
                    "meta.json names {}, the manifest's game is {}",
                    p.name, found["game"]
                )));
            }
            prepared = Some((found, file));
        }
        let (found, file) = prepared.as_ref().ok_or_else(|| internal("no prepared world"))?;
        let stored = Stored { manifest, found, prepared: file };
        let reply = match publish(w, &version, published.len(), &stored).await? {
            log::PackagePut::Added => StatusCode::CREATED,
            log::PackagePut::Same => StatusCode::OK,
            log::PackagePut::Taken => return Err(taken()),
            log::PackagePut::NotOwner => return Err(not_owner()),
            log::PackagePut::Stale => continue,
        };
        tracing::info!(name = p.name, version = p.version, "package published");
        return Ok(json_reply(reply, &package_json(&p, &id)));
    }
    Ok(busy(w, "other versions of this package are being published"))
}

/// What a published version stores: its manifest, what the engine check found, and the
/// prepared world it compiled.
pub(super) struct Stored<'a> {
    pub(super) manifest: &'a [u8],
    pub(super) found: &'a Value,
    pub(super) prepared: &'a [u8],
}

/// Record version `v` (checked against `seen` published versions), then, only once it is
/// recorded (or was already, a retry), store its manifest and prepared world: a refused
/// version stores nothing. A retry stores the manifest again, which heals a version whose
/// manifest store failed after it was recorded (the store keeps one copy per hash).
pub(super) async fn publish(
    w: &Worlds,
    v: &log::PackageVersion,
    seen: usize,
    stored: &Stored<'_>,
) -> Result<log::PackagePut, (StatusCode, String)> {
    let put = w.store.package_put(v, seen).await.map_err(store_error)?;
    if matches!(put, log::PackagePut::Added | log::PackagePut::Same) {
        let file = format!("{}-{}.{}", v.name, v.version, world_build::pack::EXT);
        w.manifests.put(&file, stored.manifest, stored.found).await.map_err(store_error)?;
        if let Err(e) = w.manifests.put_prepared(&hex(&v.manifest), stored.prepared.to_vec()).await
        {
            tracing::warn!(error = ?e, "the prepared world was not stored; a generation will");
        }
    }
    Ok(put)
}

fn package_json(p: &Checked, manifest: &log::BlobKey) -> Value {
    json!({"name": p.name, "version": p.version, "manifest": hex(manifest), "sums": p.sums})
}

/// The manifest id of published `name` at `version`, for a new room (it pins both).
pub(super) async fn package_manifest(
    w: &Worlds,
    name: &str,
    version: &str,
) -> Result<String, (StatusCode, String)> {
    let versions = w.store.package_versions(name).await.map_err(store_error)?;
    let v = versions.iter().find(|v| v.version == version);
    v.map(|v| hex(&v.manifest))
        .ok_or_else(|| (StatusCode::BAD_REQUEST, format!("package: no published {name} {version}")))
}

#[cfg(test)]
mod tests;
