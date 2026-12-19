//! The settings side of `rando` (design doc 20 section 8.2): `rando validate FILE.randoset`,
//! `rando settings show FILE [--json]`, `rando settings roll FILE --seed N [--player N]` and
//! `rando plan FILE.randoset [--seed N] [--player N] [--json]`, each with `--world PATH`, and
//! the settings file of `rando generate --settings FILE`. The world is found as section 5 says:
//! the `--world` flag (a folder holding `rando.toml`, or a `.randopack`), then the header's
//! `from` (relative to the settings file's folder), then the nearest folder above the file
//! with a `rando.toml`. The cache and the registry, the fourth place, are not built yet.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use rando_limits::Limits;
#[cfg(feature = "engine")]
use rando_settings::canon::Settled;
use rando_settings::canon::{Presets, settle};
use rando_settings::schema::Schema;
use world_build::front::{Dir, Options};
use world_build::meta::FILE;

/// A settings file's extension.
pub const EXT: &str = "randoset";

/// Where the world came from: its folder, or its package's bytes.
enum Source {
    Folder(PathBuf),
    Pack(Vec<u8>),
}

/// The world's presets, from `presets/NAME.randoset` in its folder or `source/presets/` in its
/// package. Community presets need the registry client, not built yet.
struct Found(Source);

impl Presets for Found {
    fn world(&self, name: &str) -> Option<(String, String)> {
        let rel = format!("presets/{name}.{EXT}");
        let l = Limits::DESIGN;
        let text = match &self.0 {
            Source::Folder(d) => read_capped(&d.join(&rel), l.settings_max_bytes).ok()?,
            Source::Pack(bytes) => {
                entry(bytes, &format!("source/{rel}"), l.settings_max_bytes).ok()?
            }
        };
        Some((text, rel))
    }
    fn community(&self, _: &str, _: &str) -> Option<(String, String)> {
        None
    }
}

/// A file's text, refused past `cap` bytes.
fn read_capped(p: &Path, cap: usize) -> Result<String, String> {
    let f = std::fs::File::open(p).map_err(|e| format!("{}: {e}", p.display()))?;
    let mut s = String::new();
    f.take(cap as u64 + 1).read_to_string(&mut s).map_err(|e| format!("{}: {e}", p.display()))?;
    if s.len() > cap {
        return Err(format!("{} is over {cap} bytes", p.display()));
    }
    Ok(s)
}

/// Entry `name` of the package `bytes`, refused past `cap` bytes.
fn entry(bytes: &[u8], name: &str, cap: usize) -> Result<String, String> {
    let mut z = zip::ZipArchive::new(std::io::Cursor::new(bytes)).map_err(|e| e.to_string())?;
    let f = z.by_name(name).map_err(|e| format!("{name}: {e}"))?;
    let mut s = String::new();
    f.take(cap as u64 + 1).read_to_string(&mut s).map_err(|e| format!("{name}: {e}"))?;
    if s.len() > cap {
        return Err(format!("{name} is over {cap} bytes"));
    }
    Ok(s)
}

/// The schema of the world at `path`: a folder built in memory, or a package's `settings.json`.
fn load(path: &Path) -> Result<(Schema, Source), String> {
    let l = Limits::DESIGN;
    let (text, source) = if path.extension().is_some_and(|x| x == world_build::pack::EXT) {
        let cap = l.package_max_bytes;
        let meta = std::fs::metadata(path).map_err(|e| format!("{}: {e}", path.display()))?;
        if meta.len() > cap as u64 {
            return Err(format!("{} is over {cap} bytes", path.display()));
        }
        let bytes = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
        (entry(&bytes, "settings.json", l.package_max_settings_bytes)?, Source::Pack(bytes))
    } else {
        let built =
            world_build::build(&Dir(path.to_path_buf()), &Options::default()).map_err(|list| {
                let all: Vec<String> = list.iter().map(ToString::to_string).collect();
                format!("the world at {} does not build:\n{}", path.display(), all.join("\n"))
            })?;
        (built.settings_schema()?, Source::Folder(path.to_path_buf()))
    };
    Ok((Schema::parse(&text, &l)?, source))
}

/// The world for settings file `file`, by section 5's order.
fn find(file: &Path, text: &str, flag: Option<&Path>) -> Result<(Schema, Source), String> {
    load(&world_path(file, text, flag)?)
}

/// Where the world of settings file `file` is, by section 5's order: a folder or a package.
fn world_path(file: &Path, text: &str, flag: Option<&Path>) -> Result<PathBuf, String> {
    let l = Limits::DESIGN;
    let (parsed, _) = rando_settings::ast::parse(text, "", &l);
    let folder = file.parent().unwrap_or(Path::new("."));
    if let Some(p) = flag {
        return Ok(p.to_path_buf());
    }
    if let Some(from) = &parsed.world.from {
        return Ok(folder.join(&from.v));
    }
    let up = folder.ancestors().find(|d| d.join(FILE).is_file());
    match up {
        Some(d) => Ok(d.to_path_buf()),
        None => {
            let name = parsed.world.name.as_ref().map_or("this world", |n| n.v.as_str());
            Err(format!(
                "No world '{name}' was found: there is no `--world`, no `from` in the header and no {FILE} in a folder above the file. Give `--world PATH` (a world folder or a .randopack); the registry lookup is not built yet."
            ))
        }
    }
}

/// What to do with a settings file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// `rando validate FILE.randoset`.
    Validate,
    /// `rando settings show FILE [--json]`: the canonical JSON (on one line with `--json`,
    /// indented without), then the hash.
    Show {
        /// One line, for tools.
        json: bool,
    },
    /// `rando settings roll FILE --seed N [--player N]`: the file rolled for one player.
    Roll {
        /// The seed number.
        seed: u64,
        /// The player, 1 when not given.
        player: u32,
    },
    /// `rando plan FILE.randoset [--seed N] [--player N] [--json]`: what the file makes of
    /// one player's seed (`crate::plan`).
    Plan {
        /// The seed number, 1 when not given.
        seed: u64,
        /// The player, 1 when not given.
        player: u32,
        /// JSON, for tools.
        json: bool,
    },
}

/// A settings file's name for messages, and its text.
fn read(file: &Path) -> Result<(String, String), String> {
    let name = file
        .file_name()
        .map_or_else(|| file.display().to_string(), |n| n.to_string_lossy().into_owned());
    let text = read_capped(file, Limits::DESIGN.settings_max_bytes)
        .map_err(|e| format!("{e} (settings_max_bytes)"))?;
    Ok((name, text))
}

/// `rando generate --settings FILE`: the file settled against `built`, the world in `dir`,
/// with that world's presets.
///
/// # Errors
/// Every message, as printed.
#[cfg(feature = "engine")]
pub fn for_world(
    file: &Path,
    built: &world_build::Built,
    dir: &Path,
) -> Result<(Schema, Settled), Vec<String>> {
    let l = Limits::DESIGN;
    let (name, text) = read(file).map_err(|e| Vec::from([e]))?;
    let schema = built
        .settings_schema()
        .and_then(|t| Schema::parse(&t, &l))
        .map_err(|e| Vec::from([format!("{name}: {e}")]))?;
    let found = Found(Source::Folder(dir.to_path_buf()));
    let settled = settle(&text, &name, &schema, &found, &l)
        .map_err(|list| list.iter().map(ToString::to_string).collect::<Vec<_>>())?;
    Ok((schema, settled))
}

/// `rando validate FILE.randoset`, `rando settings show FILE`, `rando settings roll FILE` or
/// `rando plan FILE.randoset`.
pub fn run(file: &Path, world: Option<&Path>, mode: Mode) -> ExitCode {
    let l = Limits::DESIGN;
    let (name, text) = match read(file) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::FAILURE;
        }
    };
    #[cfg(feature = "engine")]
    if let Mode::Plan { seed, player, json } = mode {
        return match plan(file, &text, world, seed, player) {
            Ok(v) if json => match world_build::canon::to_string(&v) {
                Ok(t) => {
                    print!("{t}");
                    ExitCode::SUCCESS
                }
                Err(e) => {
                    eprintln!("error: {e}");
                    ExitCode::FAILURE
                }
            },
            Ok(v) => {
                print!("{}", world_build::plan::settings_text(&v, &name));
                ExitCode::SUCCESS
            }
            Err(list) => {
                list.iter().for_each(|e| eprintln!("error: {e}"));
                ExitCode::FAILURE
            }
        };
    }
    let (schema, source) = match find(file, &text, world) {
        Ok(w) => w,
        Err(e) => {
            eprintln!("error: {name}: {e}");
            return ExitCode::FAILURE;
        }
    };
    match settle(&text, &name, &schema, &Found(source), &l) {
        Ok(s) => match mode {
            Mode::Validate | Mode::Plan { .. } => ExitCode::SUCCESS,
            Mode::Show { json: true } => {
                print!("{}", s.canonical);
                println!("{}", s.hash);
                ExitCode::SUCCESS
            }
            Mode::Show { json: false } => {
                match serde_json::to_string_pretty(&s.json) {
                    Ok(t) => println!("{t}"),
                    Err(e) => {
                        eprintln!("error: {name}: {e}");
                        return ExitCode::FAILURE;
                    }
                }
                println!("settings hash: {}", s.hash);
                ExitCode::SUCCESS
            }
            Mode::Roll { seed, player } => {
                let shown = rando_settings::roll::roll(&s.json, &schema, seed, player)
                    .and_then(|r| world_build::canon::to_string(&r.json()));
                match shown {
                    Ok(t) => {
                        print!("{t}");
                        ExitCode::SUCCESS
                    }
                    Err(e) => {
                        eprintln!("error: {name}: {e}");
                        ExitCode::FAILURE
                    }
                }
            }
        },
        Err(list) => {
            for e in &list {
                eprintln!("error: {e}");
            }
            ExitCode::FAILURE
        }
    }
}

/// Which settings command [`args`] reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verb {
    /// `rando validate FILE.randoset`.
    Validate,
    /// `rando settings show FILE`.
    Show,
    /// `rando settings roll FILE`.
    Roll,
    /// `rando plan FILE.randoset`.
    Plan,
}

/// The arguments of a settings command: the file, `--world PATH`, `--json` for `show` and
/// `plan`, `--seed N` (required by `roll`, 1 by default for `plan`) and `--player N`. `Err` is
/// the message for a bad number; `Ok(None)` means show the usage.
pub fn args(
    rest: &[String],
    verb: Verb,
) -> Result<Option<(PathBuf, Option<PathBuf>, Mode)>, String> {
    let (mut file, mut world, mut seed, mut player, mut json) = (None, None, None, None, false);
    let seeded = matches!(verb, Verb::Roll | Verb::Plan);
    let mut it = rest.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--world" => match it.next() {
                Some(p) => world = Some(PathBuf::from(p)),
                None => return Ok(None),
            },
            "--json" if matches!(verb, Verb::Show | Verb::Plan) => json = true,
            "--seed" | "--player" if seeded => {
                let Some(v) = it.next() else { return Ok(None) };
                if a == "--seed" {
                    seed = Some(seed_number(v)?);
                } else {
                    player = Some(player_number(v)?);
                }
            }
            s if s.starts_with('-') => return Ok(None),
            s if file.is_none() => file = Some(PathBuf::from(s)),
            _ => return Ok(None),
        }
    }
    let Some(file) = file else { return Ok(None) };
    let player = player.unwrap_or(1);
    let mode = match (verb, seed) {
        (Verb::Validate, _) => Mode::Validate,
        (Verb::Show, _) => Mode::Show { json },
        (Verb::Roll, Some(seed)) => Mode::Roll { seed, player },
        (Verb::Roll, None) => return Err("`rando settings roll` takes `--seed N`".into()),
        (Verb::Plan, seed) => Mode::Plan { seed: seed.unwrap_or(1), player, json },
    };
    Ok(Some((file, world, mode)))
}

/// `rando plan FILE.randoset`: the file settled against its world (a folder, built in memory),
/// rolled for `player` of `seed`, and that seat's instance counted.
#[cfg(feature = "engine")]
fn plan(
    file: &Path,
    text: &str,
    flag: Option<&Path>,
    seed: u64,
    player: u32,
) -> Result<serde_json::Value, Vec<String>> {
    let one = |e: String| vec![e];
    let dir = world_path(file, text, flag).map_err(one)?;
    if dir.extension().is_some_and(|x| x == world_build::pack::EXT) {
        return Err(one(format!(
            "{}: plan reads a world folder, not a package; give `--world` the folder",
            dir.display()
        )));
    }
    let built = world_build::build(&Dir(dir.clone()), &Options::default())
        .map_err(|list| list.iter().map(ToString::to_string).collect::<Vec<_>>())?;
    let (schema, settled) = for_world(file, &built, &dir)?;
    let mut rolled =
        rando_settings::roll::roll(&settled.json, &schema, seed, player).map_err(one)?;
    let seat = world_build::settings::seat(
        &built,
        &schema,
        &mut rolled,
        &std::collections::BTreeMap::new(),
    )
    .map_err(one)?;
    Ok(world_build::plan::settings(&built, &seat.instance, seed, player))
}

/// `--seed`'s number: 0 to [`rando_limits::SEED_NUMBER_MAX`], as `rando generate` takes it.
pub fn seed_number(v: &str) -> Result<u64, String> {
    v.parse::<u64>().ok().filter(|n| *n <= rando_limits::SEED_NUMBER_MAX).ok_or_else(|| {
        format!("--seed takes a whole number from 0 to {}", rando_limits::SEED_NUMBER_MAX)
    })
}

/// `--player`'s number: the player, from 1 (design doc 20 section 2.10).
pub fn player_number(v: &str) -> Result<u32, String> {
    v.parse::<u32>()
        .ok()
        .filter(|n| {
            *n >= 1 && usize::try_from(*n).is_ok_and(|n| n <= rando_limits::ROOM_MAX_PLAYERS)
        })
        .ok_or_else(|| {
            format!("--player takes a number from 1 to {}", rando_limits::ROOM_MAX_PLAYERS)
        })
}
