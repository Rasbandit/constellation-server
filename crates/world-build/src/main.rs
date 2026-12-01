//! `rando`, the world tool (design doc 18 section 5.1; a working name, to be renamed with the
//! file extension):
//!
//! - `rando validate [dir] [--allow-edited]`: read and validate the world in `dir`, print every
//!   error and warning with its file, line and column.
//! - `rando fmt [dir] [--check]`: rewrite every `.rando` file under `dir` in the canonical
//!   layout; with `--check`, change nothing and fail when a file would change.
//! - `rando build [dir] [-o manifest.json] [--instance instance.json] [--allow-edited]
//!   [--publish]`: validate, then write the canonical manifest (to standard output without
//!   `-o`) and `rando.lock` back into `dir` (warning loudly when it had none); `--instance`
//!   also writes the per-seed instance at the options' defaults.
//! - `rando generate [dir] [--seed N] [--players N] [--option name=value ...] [--options file]
//!   [--settings FILE.randoset [--player N]] [-o out/] [--format text|json]`: build in memory
//!   with the checks of `build`, fill a room of N copies with the engine's fill and write
//!   `<world>-<seed>.seed` and a spoiler log into `out/`. `--settings` takes the options from a
//!   settings file instead, rolled from the seed per player (player K is the lobby's seat K;
//!   `--player` names the player of a room of one), and writes what was drawn into the spoiler
//!   and the seed.
//! - `rando test [dir] [--seeds K] [--seed N] [...]`: the same, but fills K seeds (default
//!   50) from N, writes nothing and reports how it went.
//! - `rando plan [dir] --base <git-ref|folder> [--json]`: what the world in `dir` changes
//!   against the base (design doc 24); writes nothing. `rando plan FILE.randoset [--world PATH]
//!   [--seed N] [--player N] [--json]`: what a settings file makes of one player's seed.
//! - `rando pack [dir] [-o file] [--no-source]`: validate and build with the rules of `build
//!   --publish`, require `rando.toml`'s publish fields, and write `<name>-<version>.randopack`
//!   (design doc 19), then `rando.lock` with its ids marked published.
//! - `rando validate FILE.randoset [--world PATH]` and `rando settings show FILE [--json]
//!   [--world PATH]`: validate a settings file against its world, layered with its presets;
//!   `show` also prints its canonical JSON (one line with `--json`) and then its settings hash
//!   (design doc 20 section 8.2). `rando settings roll FILE --seed N [--player N] [--world
//!   PATH]` prints the file rolled for that player of that seed: every option resolved and
//!   every draw (section 2.10). `rando fmt` formats `.randoset` files beside `.rando` ones.
//! - `rando stamp FILE --tool "NAME VERSION" [--source PATH ...] [--expect TABLE>=N ...]`, an
//!   internal tool for converters, left out of the usage text: write or refresh the
//!   `generated` header of FILE (a generator's output in any language), with the SHA-256 of
//!   each source (paths relative to the world's folder, the nearest folder above FILE with a
//!   `world.rando`) and of the content.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

mod settings_cmd;

use world_build::front::{Dir, LEDGER, Options, format_text};
use world_build::meta::FILE;
use world_build::{Error, build};

fn usage() -> ExitCode {
    eprintln!(
        "usage: rando validate|fmt|build|generate|test|pack [dir] [options], rando plan [dir] --base GIT_REF|FOLDER [--json], rando validate FILE.randoset [--world PATH], rando plan FILE.randoset [--world PATH] [--seed N] [--player N] [--json], rando settings show FILE [--json] [--world PATH], or rando settings roll FILE --seed N [--player N] [--world PATH]; see docs/world-build.md"
    );
    ExitCode::from(2)
}

fn report(list: &[Error], what: &str) {
    for e in list {
        eprintln!("{what}: {e}");
    }
}

/// Every `.rando` and `.randoset` file under `dir`, hidden folders skipped, in path order.
fn rando_files(dir: &Path) -> Result<Vec<PathBuf>, String> {
    let mut out = Vec::new();
    let mut todo = vec![dir.to_path_buf()];
    while let Some(d) = todo.pop() {
        for e in std::fs::read_dir(&d).map_err(|e| format!("{}: {e}", d.display()))? {
            let e = e.map_err(|e| e.to_string())?;
            let p = e.path();
            let hidden = p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with('.'));
            // Links are not followed: one could lead outside the folder, or round in a loop.
            let kind = e.file_type().map_err(|e| e.to_string())?;
            if hidden || kind.is_symlink() {
                continue;
            }
            if kind.is_dir() {
                todo.push(p);
            } else if p.extension().is_some_and(|x| x == "rando" || x == settings_cmd::EXT) {
                out.push(p);
            }
        }
    }
    out.sort();
    Ok(out)
}

fn fmt(dir: &Path, check_only: bool) -> ExitCode {
    let files = match rando_files(dir) {
        Ok(f) => f,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::FAILURE;
        }
    };
    let mut bad = false;
    for p in files {
        let name = p.strip_prefix(dir).unwrap_or(&p).display().to_string();
        let text = match std::fs::read_to_string(&p) {
            Ok(t) if t.len() <= rando_limits::WORLD_SOURCE_MAX_BYTES => t,
            Ok(_) => {
                eprintln!("error: {name} is over {} bytes", rando_limits::WORLD_SOURCE_MAX_BYTES);
                bad = true;
                continue;
            }
            Err(e) => {
                eprintln!("error: {name}: {e}");
                bad = true;
                continue;
            }
        };
        let formatted = if p.extension().is_some_and(|x| x == settings_cmd::EXT) {
            rando_settings::fmt::format_text(&text, &name, &rando_limits::Limits::DESIGN)
        } else {
            format_text(&text, &name)
        };
        match formatted {
            Err(list) => {
                report(&list, "error");
                bad = true;
            }
            Ok(f) if f == text => {}
            Ok(_) if check_only => {
                eprintln!("{name}: not in canonical layout");
                bad = true;
            }
            Ok(f) => {
                if let Err(e) = std::fs::write(&p, f) {
                    eprintln!("error: {name}: {e}");
                    bad = true;
                }
            }
        }
    }
    if bad { ExitCode::FAILURE } else { ExitCode::SUCCESS }
}

/// `rando stamp`: write or refresh a generated file's header.
fn stamp(args: &[String]) -> ExitCode {
    let (mut file, mut tool) = (None::<PathBuf>, None::<String>);
    let (mut sources, mut expect) = (Vec::<String>::new(), Vec::<(String, i64)>::new());
    let mut rest = args.iter();
    while let Some(a) = rest.next() {
        match a.as_str() {
            "--tool" | "--source" | "--expect" => {
                let Some(v) = rest.next() else { return usage() };
                match a.as_str() {
                    "--tool" => tool = Some(v.clone()),
                    "--source" => sources.push(v.clone()),
                    _ => {
                        let parsed = v
                            .split_once(">=")
                            .and_then(|(t, n)| Some((t.trim().to_owned(), n.trim().parse().ok()?)));
                        let Some(e) = parsed else {
                            eprintln!("error: --expect takes TABLE>=N, not `{v}`");
                            return ExitCode::from(2);
                        };
                        expect.push(e);
                    }
                }
            }
            s if s.starts_with('-') => return usage(),
            s => file = Some(PathBuf::from(s)),
        }
    }
    let (Some(file), Some(tool)) = (file, tool) else { return usage() };
    // The world's folder: the nearest folder above the file with a `rando.toml` (or, until
    // every world has one, a `world.rando`).
    let Some(root) = file
        .ancestors()
        .skip(1)
        .find(|d| d.join(FILE).is_file() || d.join(world_build::front::ENTRY).is_file())
        .map(Path::to_path_buf)
    else {
        eprintln!("error: no folder above {} has a `rando.toml`", file.display());
        return ExitCode::FAILURE;
    };
    let folder = Dir(root);
    let mut texts = Vec::new();
    for p in &sources {
        match world_build::front::Files::read(&folder, p) {
            Some(Ok(t)) => texts.push((p.as_str(), t)),
            Some(Err(e)) => {
                eprintln!("error: {e}");
                return ExitCode::FAILURE;
            }
            None => {
                eprintln!("error: source `{p}` does not exist in the world's folder");
                return ExitCode::FAILURE;
            }
        }
    }
    let text = match std::fs::read_to_string(&file) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("error: {}: {e}", file.display());
            return ExitCode::FAILURE;
        }
    };
    let srcs: Vec<(&str, &str)> = texts.iter().map(|(p, t)| (*p, t.as_str())).collect();
    let exp: Vec<(&str, i64)> = expect.iter().map(|(t, n)| (t.as_str(), *n)).collect();
    match world_build::front::stamp(&text, &tool, &srcs, &exp, &folder) {
        Ok(out) => match write_file(&file, out.as_bytes()) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("error: {e}");
                ExitCode::FAILURE
            }
        },
        Err(list) => {
            report(&list, "error");
            ExitCode::FAILURE
        }
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(verb) = args.first() else { return usage() };
    if verb == "stamp" {
        return stamp(&args[1..]);
    }
    let settings_file = |a: Option<&String>| {
        a.is_some_and(|a| Path::new(a).extension().is_some_and(|x| x == settings_cmd::EXT))
    };
    let sub = |s: &str| verb == "settings" && args.get(1).is_some_and(|a| a == s);
    let on_file = settings_file(args.get(1));
    let settings_verb = match verb.as_str() {
        _ if sub("show") => Some((settings_cmd::Verb::Show, 2)),
        _ if sub("roll") => Some((settings_cmd::Verb::Roll, 2)),
        "validate" if on_file => Some((settings_cmd::Verb::Validate, 1)),
        "plan" if on_file => Some((settings_cmd::Verb::Plan, 1)),
        _ => None,
    };
    if (verb == "plan" || verb == "generate" || verb == "test") && !cfg!(feature = "engine") {
        eprintln!(
            "error: this rando was built without the engine (feature `engine`), so it cannot fill seeds; build it with default features"
        );
        return ExitCode::FAILURE;
    }
    if let Some((v, from)) = settings_verb {
        return match settings_cmd::args(&args[from..], v) {
            Ok(Some((file, world, mode))) => settings_cmd::run(&file, world.as_deref(), mode),
            Ok(None) => usage(),
            Err(e) => {
                eprintln!("error: {e}");
                ExitCode::from(2)
            }
        };
    }
    let mut dir = None::<PathBuf>;
    let (mut out, mut instance) = (None::<PathBuf>, None::<PathBuf>);
    let (mut opts, mut check_only, mut no_source) = (Options::default(), false, false);
    let (mut base, mut json) = (None::<String>, false);
    #[cfg(feature = "engine")]
    let (mut g, mut gen_flags) = (Gen::default(), false);
    #[cfg(not(feature = "engine"))]
    let gen_flags = false;
    let mut rest = args[1..].iter();
    while let Some(a) = rest.next() {
        match a.as_str() {
            #[cfg(feature = "engine")]
            "--seed" | "--players" | "--option" | "--options" | "--format" | "--seeds"
            | "--settings" | "--player" => {
                let Some(v) = rest.next() else { return usage() };
                gen_flags = true;
                if let Err(e) = g.set(a, v) {
                    eprintln!("error: {e}");
                    return ExitCode::from(2);
                }
            }
            "-o" | "--instance" => {
                let Some(p) = rest.next() else { return usage() };
                if a == "-o" {
                    out = Some(PathBuf::from(p));
                } else {
                    instance = Some(PathBuf::from(p));
                }
            }
            "--base" => {
                let Some(v) = rest.next() else { return usage() };
                base = Some(v.clone());
            }
            "--json" => json = true,
            "--allow-edited" => opts.allow_edited = true,
            "--publish" => opts.publish = true,
            "--check" => check_only = true,
            "--no-source" => no_source = true,
            s if s.starts_with('-') => return usage(),
            s => dir = Some(PathBuf::from(s)),
        }
    }
    // A folder given must be the world; with none, walk up to the nearest `rando.toml`, as
    // Cargo finds `Cargo.toml`.
    let dir = dir.unwrap_or_else(|| {
        std::env::current_dir()
            .ok()
            .and_then(|c| c.ancestors().find(|d| d.join(FILE).is_file()).map(Path::to_path_buf))
            .unwrap_or_else(|| PathBuf::from("."))
    });
    // A flag of one command given to another is a mistake, not something to ignore.
    let pack_only = no_source;
    let fills = verb == "generate" || verb == "test";
    #[cfg(feature = "engine")]
    if (verb == "generate" && g.seeds.is_some()) || (verb == "test" && (out.is_some() || g.json)) {
        return usage();
    }
    if (gen_flags && !fills)
        || (fills && (instance.is_some() || check_only))
        || (verb != "plan" && (base.is_some() || json))
        || (verb == "plan"
            && (base.is_none()
                || out.is_some()
                || instance.is_some()
                || check_only
                || opts.publish))
        || (pack_only && verb != "pack")
        || (verb == "pack"
            && (instance.is_some() || check_only || opts.allow_edited || opts.publish))
    {
        return usage();
    }
    if verb == "pack" {
        return pack(&dir, out.as_deref(), !no_source);
    }
    if verb == "fmt" {
        return fmt(&dir, check_only);
    }
    if !matches!(verb.as_str(), "validate" | "build" | "generate" | "test" | "plan") {
        return usage();
    }
    let built = match build(&Dir(dir.clone()), &opts) {
        Ok(b) => b,
        Err(list) => {
            report(&list, "error");
            return ExitCode::FAILURE;
        }
    };
    report(&built.notes, "note");
    report(&built.warnings, "warning");
    if built.meta.is_none() {
        // shortcut: a folder with only `world.rando` is still a world; make this an error with
        // the first portal release (design doc 19 section 8).
        let world = built.manifest["game"].as_str().unwrap_or("my_world");
        let version = built.manifest["version"].as_i64().unwrap_or(1);
        eprintln!(
            "warning: {} is missing; this folder is read as a world from `world.rando` for now. Add one, for example:\n[world]\nname = \"{world}\"\nversion = \"{version}.0.0\"",
            dir.join(FILE).display()
        );
    }
    if opts.publish && !built.warnings.is_empty() {
        eprintln!("error: publishing refuses a world with warnings");
        return ExitCode::FAILURE;
    }
    if verb == "validate" {
        return ExitCode::SUCCESS;
    }
    #[cfg(feature = "engine")]
    if fills {
        return generate(&built, &g, verb == "test", out.as_deref(), &dir);
    }
    #[cfg(feature = "engine")]
    if let Some(base) = &base {
        return plan(&built, base, &dir, &opts, json);
    }
    let write = |p: &Path, text: &str| write_file(p, text.as_bytes());
    let mut steps = Vec::new();
    match &out {
        Some(p) => steps.push(write(p, built.json())),
        None => print!("{}", built.json()),
    }
    if let Some(p) = &instance {
        steps.push(
            built
                .instance_json(&std::collections::HashMap::new())
                .and_then(|i| world_build::canon::to_string(&i))
                .and_then(|t| write(p, &t)),
        );
    }
    // The ledger last, and only when the rest is written: a failed build records and publishes
    // no ids. A manifest written before a failed `--instance` keeps its ids, which the next
    // build gives again, since the ledger did not move.
    if steps.iter().all(Result::is_ok)
        && let Some(l) = &built.ledger
    {
        steps.push(write_lock(&dir, l));
    }
    let failed: Vec<String> = steps.into_iter().filter_map(Result::err).collect();
    failed.iter().for_each(|e| eprintln!("error: {e}"));
    if failed.is_empty() { ExitCode::SUCCESS } else { ExitCode::FAILURE }
}

/// Write `rando.lock` into `dir`, warning loudly when there was none: every id in it is new.
fn write_lock(dir: &Path, text: &str) -> Result<(), String> {
    let lock = dir.join(LEDGER);
    let fresh = std::fs::symlink_metadata(&lock).is_err();
    write_file(&lock, text.as_bytes())?;
    if fresh {
        eprintln!(
            "warning: there was no {LEDGER}, so new ids were assigned to every item and check and written to {}: commit it, and never delete it. Seeds and clients carry these ids, so a published world must keep them.",
            lock.display()
        );
    }
    Ok(())
}

/// `rando pack`: the package first, then the lock with its ids marked published; nothing is
/// written when the pack is refused.
fn pack(dir: &Path, out: Option<&Path>, source: bool) -> ExitCode {
    let packed = match world_build::pack::pack(
        &Dir(dir.to_path_buf()),
        source,
        &rando_limits::Limits::DESIGN,
    ) {
        Ok(p) => p,
        Err(list) => {
            list.iter().for_each(|e| eprintln!("{e}"));
            return ExitCode::FAILURE;
        }
    };
    // Beside `rando.toml` unless `-o` says otherwise, wherever `rando` was run from.
    let path = out.map_or_else(|| dir.join(&packed.file_name), Path::to_path_buf);
    match write_file(&path, &packed.bytes).and_then(|()| write_lock(dir, &packed.lock)) {
        Ok(()) => {
            println!("wrote {} ({} bytes)", path.display(), packed.bytes.len());
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

/// What `rando generate` was asked for.
#[cfg(feature = "engine")]
#[derive(Default)]
struct Gen {
    seed: Option<u64>,
    players: Option<u32>,
    /// `name=value` pairs, in the order given (`--options` files first where they came first).
    options: Vec<(String, String)>,
    json: bool,
    /// `rando test --seeds K`.
    seeds: Option<u64>,
    /// `--settings FILE`: a settings file in place of `--option` and `--options`.
    settings: Option<PathBuf>,
    /// `--player N`: the player (the lobby's seat) of a room of one, for `--settings`.
    player: Option<u32>,
}

#[cfg(feature = "engine")]
impl Gen {
    fn set(&mut self, flag: &str, v: &str) -> Result<(), String> {
        let num = |what: &str| {
            v.parse::<u64>().map_err(|_| format!("{what} takes a whole number, not `{v}`"))
        };
        match flag {
            "--seed" => self.seed = Some(settings_cmd::seed_number(v)?),
            "--player" => self.player = Some(settings_cmd::player_number(v)?),
            "--settings" => self.settings = Some(PathBuf::from(v)),
            "--players" => {
                let n = u32::try_from(num("--players")?).ok().filter(|n| {
                    *n >= 1
                        && usize::try_from(*n).is_ok_and(|n| n <= rando_limits::ROOM_MAX_PLAYERS)
                });
                self.players = Some(n.ok_or_else(|| {
                    format!("--players takes a number from 1 to {}", rando_limits::ROOM_MAX_PLAYERS)
                })?);
            }
            "--seeds" => {
                let n = Some(num("--seeds")?).filter(|n| *n >= 1);
                self.seeds = Some(n.ok_or("--seeds takes a number of at least 1")?);
            }
            "--format" => match v {
                "json" => self.json = true,
                "text" => self.json = false,
                _ => return Err(format!("--format is text or json, not `{v}`")),
            },
            "--option" => self.options.push(pair(v)?),
            _ => {
                // An options file: one `name = value` per line, `#` starts a comment.
                let text = std::fs::read_to_string(v).map_err(|e| format!("{v}: {e}"))?;
                for l in text
                    .lines()
                    .map(|l| l.split('#').next().unwrap_or("").trim())
                    .filter(|l| !l.is_empty())
                {
                    self.options.push(pair(l).map_err(|e| format!("{v}: {e}"))?);
                }
            }
        }
        Ok(())
    }
}

#[cfg(feature = "engine")]
fn pair(v: &str) -> Result<(String, String), String> {
    let (k, x) =
        v.split_once('=').ok_or_else(|| format!("an option is `name=value`, not `{v}`"))?;
    Ok((k.trim().to_owned(), x.trim().to_owned()))
}

/// A seed when none was asked for: from the process's random hash keys, printed so the seed
/// can be made again.
#[cfg(feature = "engine")]
fn random_seed() -> u64 {
    use std::hash::{BuildHasher, Hasher};
    // `SEED_NUMBER_MAX` is 2^53 - 1, all ones, so the mask keeps the number in range.
    std::collections::hash_map::RandomState::new().build_hasher().finish()
        & rando_limits::SEED_NUMBER_MAX
}

#[cfg(feature = "engine")]
/// `rando generate`, or with `test` true `rando test`.
fn generate(
    built: &world_build::Built,
    g: &Gen,
    test: bool,
    out: Option<&Path>,
    dir: &Path,
) -> ExitCode {
    use world_build::generate::{Ask, Generator, spoiler_text};
    if g.settings.is_some() && !g.options.is_empty() {
        eprintln!(
            "error: --settings takes every option from the file; drop --option and --options"
        );
        return ExitCode::from(2);
    }
    if g.player.is_some() && (g.settings.is_none() || g.players.is_some_and(|n| n > 1)) {
        eprintln!(
            "error: --player names the player of a room of one, with --settings; in a bigger room player K is the lobby's seat K"
        );
        return ExitCode::from(2);
    }
    let settled = match &g.settings {
        None => None,
        Some(f) => match settings_cmd::for_world(f, built, dir) {
            Ok(x) => Some(x),
            Err(list) => {
                list.iter().for_each(|e| eprintln!("error: {e}"));
                return ExitCode::FAILURE;
            }
        },
    };
    let mut options = std::collections::HashMap::new();
    for (k, v) in &g.options {
        match built.option_value(k, v) {
            Ok(x) => {
                options.insert(k.clone(), x);
            }
            Err(e) => {
                eprintln!("error: {e}");
                return ExitCode::FAILURE;
            }
        }
    }
    let generator = match Generator::new(built) {
        Ok(x) => x,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::FAILURE;
        }
    };
    let players = g.players.unwrap_or(1);
    let ask = match &settled {
        Some((schema, settled)) => {
            Ask::Settings { settled, schema, seat: g.player, limits: &rando_limits::Limits::DESIGN }
        }
        None => Ask::Options(&options),
    };
    if test {
        let count = g.seeds.unwrap_or(TEST_SEEDS);
        let from = g.seed.unwrap_or(1);
        let c = match generator.test_seeds(ask, players, from, count) {
            Ok(c) => c,
            Err(e) => {
                eprintln!("error: {e}");
                return ExitCode::from(2);
            }
        };
        let last = from + (c.tried - 1);
        let mut ms: Vec<f64> = c.times.iter().map(|t| t.as_secs_f64() * 1000.0).collect();
        ms.sort_by(f64::total_cmp);
        let s = if players == 1 { "" } else { "s" };
        println!(
            "{} of {} seeds fill (seeds {from} to {last}, {players} player{s})",
            c.filled, c.tried
        );
        println!(
            "fill attempts over the seeds that filled: {} (restarts: {})",
            c.attempts, c.restarts
        );
        if let (Some(lo), Some(hi)) = (ms.first(), ms.last()) {
            println!(
                "time per seed (fill, spoiler and seed file; measured): fastest {lo:.0} ms, median {:.0} ms, slowest {hi:.0} ms",
                ms[ms.len() / 2]
            );
        }
        return match c.first_failure {
            None => ExitCode::SUCCESS,
            Some((seed, e)) => {
                eprintln!("error: seed {seed}: {e}");
                ExitCode::FAILURE
            }
        };
    }
    let seed = g.seed.unwrap_or_else(random_seed);
    let made = match generator.run(ask, players, seed) {
        Ok(x) => x,
        Err(e) => {
            eprintln!("error: seed {seed}: {e}");
            return ExitCode::FAILURE;
        }
    };
    let dir = out.unwrap_or(Path::new("."));
    let spoiler = if g.json {
        match world_build::canon::to_string(&made.spoiler) {
            Ok(t) => t,
            Err(e) => {
                eprintln!("error: {e}");
                return ExitCode::FAILURE;
            }
        }
    } else {
        spoiler_text(&made.spoiler)
    };
    let ext = if g.json { "json" } else { "txt" };
    let seed_path = dir.join(format!("{}.seed", made.name));
    let spoiler_path = dir.join(format!("{}-spoiler.{ext}", made.name));
    let written = std::fs::create_dir_all(dir)
        .map_err(|e| format!("{}: {e}", dir.display()))
        .and_then(|()| write_file(&seed_path, &made.file))
        .and_then(|()| {
            // A seed without its spoiler is not left behind.
            write_file(&spoiler_path, spoiler.as_bytes()).map_err(|e| {
                match std::fs::remove_file(&seed_path) {
                    Ok(()) => format!("{e}; the seed file {} was removed", seed_path.display()),
                    Err(r) => format!("{e}; {} is left behind: {r}", seed_path.display()),
                }
            })
        });
    if let Err(e) = written {
        eprintln!("error: {e}");
        return ExitCode::FAILURE;
    }
    println!("seed {seed}: wrote {} and {}", seed_path.display(), spoiler_path.display());
    ExitCode::SUCCESS
}

/// The seeds `rando test` fills when `--seeds` is not given.
#[cfg(feature = "engine")]
const TEST_SEEDS: u64 = 50;

/// `rando plan [dir] --base <git-ref|folder>`: `built` (the world in `dir`) against the base,
/// both built in memory; nothing is written, `rando.lock` included.
#[cfg(feature = "engine")]
fn plan(
    built: &world_build::Built,
    base: &str,
    dir: &Path,
    opts: &Options,
    json: bool,
) -> ExitCode {
    let folder = Path::new(base);
    let fetched = if folder.is_dir() { None } else { Some(git_tree(dir, base)) };
    let base_dir = match &fetched {
        None => folder.to_path_buf(),
        Some(Ok(t)) => t.0.clone(),
        Some(Err(e)) => {
            eprintln!("error: --base {base}: {e}");
            return ExitCode::from(2);
        }
    };
    // A build with no lock numbers ids afresh, so ids are compared only when both have one.
    let has_lock =
        |d: &Path| world_build::front::Files::read(&Dir(d.to_path_buf()), LEDGER).is_some();
    let m = world_build::plan::Match::of(has_lock(&base_dir), has_lock(dir));
    let before = match build(&Dir(base_dir), opts) {
        Ok(b) => b,
        Err(list) => {
            eprintln!("error: the base {base} does not build:");
            report(&list, "error");
            return ExitCode::FAILURE;
        }
    };
    let v = world_build::plan::world(&before, built, m);
    if json {
        match world_build::canon::to_string(&v) {
            Ok(t) => print!("{t}"),
            Err(e) => {
                eprintln!("error: {e}");
                return ExitCode::FAILURE;
            }
        }
    } else {
        print!("{}", world_build::plan::world_text(&v, base));
    }
    ExitCode::SUCCESS
}

/// A folder of the system's temp folder, removed on drop.
#[cfg(feature = "engine")]
struct TempDir(PathBuf);

#[cfg(feature = "engine")]
impl Drop for TempDir {
    fn drop(&mut self) {
        drop(std::fs::remove_dir_all(&self.0));
    }
}

/// A new folder of the system's temp folder, only the user's, made fresh (never one that was
/// there before, which someone else could own).
#[cfg(feature = "engine")]
fn fresh_temp() -> Result<TempDir, String> {
    let mut b = std::fs::DirBuilder::new();
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut b, 0o700);
    let mut last = String::new();
    for n in 0..16u32 {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.subsec_nanos());
        let p = std::env::temp_dir().join(format!("rando-plan-{}-{nanos}-{n}", std::process::id()));
        match b.create(&p) {
            Ok(()) => return Ok(TempDir(p)),
            Err(e) => last = format!("{}: {e}", p.display()),
        }
    }
    Err(last)
}

/// The world folder `dir` as git revision `rev` has it: `git archive REV` run in `dir` (run in
/// a subfolder, git writes that folder's files only, by paths under it), unpacked by `tar`
/// into a fresh temp folder.
#[cfg(feature = "engine")]
fn git_tree(dir: &Path, rev: &str) -> Result<TempDir, String> {
    use std::io::Write;
    use std::process::{Command, Stdio};
    // A revision starting with `-` would be read as a flag by git.
    if rev.starts_with('-') {
        return Err("not a folder or a git revision".into());
    }
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["archive", "--format=tar", rev, "--"])
        .output()
        .map_err(|e| format!("git: {e}"))?;
    if !out.status.success() {
        let why = String::from_utf8_lossy(&out.stderr);
        return Err(format!("not a folder, and git cannot read it: {}", why.trim()));
    }
    let t = fresh_temp()?;
    let mut tar = Command::new("tar")
        .arg("-x")
        .arg("-C")
        .arg(&t.0)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("tar: {e}"))?;
    let fed = tar.stdin.take().ok_or("tar took no input")?.write_all(&out.stdout);
    let done = tar.wait().map_err(|e| format!("tar: {e}"))?;
    if fed.is_err() || !done.success() {
        return Err("tar could not unpack the git tree".into());
    }
    Ok(t)
}

/// Write `bytes` to `p`, never through a link (it could lead out of the folder).
fn write_file(p: &Path, bytes: &[u8]) -> Result<(), String> {
    if std::fs::symlink_metadata(p).is_ok_and(|m| m.file_type().is_symlink()) {
        return Err(format!("{} is a link; not writing through it", p.display()));
    }
    std::fs::write(p, bytes).map_err(|e| format!("{}: {e}", p.display()))
}
