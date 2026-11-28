//! `rando check`, `rando settings json` and `rando fmt` on settings files (`.randoset`,
//! design doc 20 section 8.2), a module of `build.rs`: the world is found by `--world` (a
//! folder or a `.randopack`), by the header's `from`, or by walking up to `rando.toml`.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn fixture() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/cinderfall")
}

fn rando(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_rando")).args(args).output().unwrap()
}

fn text(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
}

/// A fresh folder for one test, removed on drop.
struct Temp(PathBuf);

impl Temp {
    fn new(name: &str) -> Self {
        let p = std::env::temp_dir().join(format!("rando-settings-{name}-{}", std::process::id()));
        drop(std::fs::remove_dir_all(&p));
        std::fs::create_dir_all(&p).unwrap();
        Self(p)
    }
    fn write(&self, rel: &str, t: &str) -> String {
        let p = self.0.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, t).unwrap();
        p.to_str().unwrap().to_owned()
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        drop(std::fs::remove_dir_all(&self.0));
    }
}

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap() {
        let e = e.unwrap();
        let p = e.path();
        if p.is_dir() {
            copy_dir(&p, &to.join(e.file_name()));
        } else {
            std::fs::copy(&p, to.join(e.file_name())).unwrap();
        }
    }
}

#[test]
fn check_reports_each_error_with_its_place_and_help() {
    let t = Temp::new("check");
    let f = t
        .write("mira.randoset", "settings for cinderfall\ndifficulty = expret\nrelics_neded = 2\n");
    let world = fixture();
    let o = rando(&["check", &f, "--world", world.to_str().unwrap()]);
    assert!(!o.status.success());
    let err = text(&o.stderr);
    assert!(err.contains("mira.randoset:2:14: 'Difficulty' can be casual, standard or expert. Your file says 'expret'."), "{err}");
    assert!(err.contains("help: did you mean `expert`?"), "{err}");
    assert!(
        err.contains("mira.randoset:3:1: Cinderfall has no setting called 'relics_neded'."),
        "{err}"
    );
    let ok = t.write("ok.randoset", "settings for cinderfall\ndifficulty = expert\n");
    let o = rando(&["check", &ok, "--world", world.to_str().unwrap()]);
    assert!(o.status.success(), "{}", text(&o.stderr));
}

#[test]
fn settings_json_prints_canonical_json_and_the_hash() {
    let t = Temp::new("json");
    let f = t.write(
        "mira.randoset",
        "settings for cinderfall\nplayer \"Mira\"\nrelics_needed = between(1, 3)\n",
    );
    let world = fixture();
    let o = rando(&["settings", "json", &f, "--world", world.to_str().unwrap()]);
    assert!(o.status.success(), "{}", text(&o.stderr));
    let out = text(&o.stdout);
    let mut lines = out.lines();
    let json: serde_json::Value = serde_json::from_str(lines.next().unwrap()).unwrap();
    assert_eq!(json["surprise"]["relics_needed"], serde_json::json!({"between": [1, 3]}));
    assert_eq!(json["options"]["difficulty"], "standard");
    assert_eq!(
        (json["world"].as_str(), json["version"].as_str()),
        (Some("cinderfall"), Some("1.0.0"))
    );
    assert_eq!(lines.next().unwrap().len(), 64);
}

#[test]
fn the_world_is_found_by_from_and_by_walking_up() {
    let t = Temp::new("find");
    copy_dir(&fixture(), &t.0.join("cinderfall"));
    let preset = t.write(
        "cinderfall/presets/quick.randoset",
        "preset quick for cinderfall\nrelics_needed = 1\n",
    );
    // A preset inside the world's folder finds it by walking up.
    let o = rando(&["check", &preset]);
    assert!(o.status.success(), "{}", text(&o.stderr));
    // A player file finds it by `from`, and its preset in the world's `presets/`.
    let f = t.write("mira.randoset", "settings for cinderfall from \"cinderfall\"\npreset quick\n");
    let o = rando(&["settings", "json", &f]);
    assert!(o.status.success(), "{}", text(&o.stderr));
    assert!(text(&o.stdout).contains("\"relics_needed\":1"), "{}", text(&o.stdout));
    // With nowhere to look, the error says what to do.
    let lost = t.write("lost/ana.randoset", "settings for cinderfall\n");
    let o = rando(&["check", &lost]);
    assert!(!o.status.success());
    let err = text(&o.stderr);
    assert!(err.contains("ana.randoset: No world 'cinderfall' was found"), "{err}");
    assert!(err.contains("--world"), "{err}");
    // A world by another name is refused.
    let other = t.write("other.randoset", "settings for tidewell from \"cinderfall\"\n");
    let o = rando(&["check", &other]);
    assert!(
        text(&o.stderr)
            .contains("This file is for 'tidewell', and the world found is 'cinderfall'."),
        "{}",
        text(&o.stderr)
    );
}

#[test]
fn a_randopack_serves_as_the_world() {
    let t = Temp::new("pack");
    copy_dir(&fixture(), &t.0.join("w"));
    t.write("w/LICENSE", "All rights reserved.\n");
    let pack = t.0.join("w.randopack");
    let o = rando(&["pack", t.0.join("w").to_str().unwrap(), "-o", pack.to_str().unwrap()]);
    assert!(o.status.success(), "{}", text(&o.stderr));
    let f = t.write("mira.randoset", "settings for cinderfall\nsunken_vault = on\n");
    let o = rando(&["check", &f, "--world", pack.to_str().unwrap()]);
    assert!(o.status.success(), "{}", text(&o.stderr));
    let bad = t.write("bad.randoset", "settings for cinderfall\nsunken_vault = maybe\n");
    let o = rando(&["check", &bad, "--world", pack.to_str().unwrap()]);
    assert!(
        text(&o.stderr).contains("bad.randoset:2:16: 'Include the Sunken Vault' is on or off."),
        "{}",
        text(&o.stderr)
    );
}

#[test]
fn fmt_formats_settings_files_too() {
    let t = Temp::new("fmt");
    let f = t.write("mira.randoset", "settings for cinderfall\ndifficulty=expert # mine\n");
    let o = rando(&["fmt", t.0.to_str().unwrap(), "--check"]);
    assert!(!o.status.success());
    assert!(
        text(&o.stderr).contains("mira.randoset: not in canonical layout"),
        "{}",
        text(&o.stderr)
    );
    let o = rando(&["fmt", t.0.to_str().unwrap()]);
    assert!(o.status.success(), "{}", text(&o.stderr));
    assert_eq!(
        std::fs::read_to_string(&f).unwrap(),
        "settings for cinderfall\n\ndifficulty = expert # mine\n"
    );
    let o = rando(&["fmt", t.0.to_str().unwrap(), "--check"]);
    assert!(o.status.success());
    t.write("broken.randoset", "settings for cinderfall\nk = [a,\n");
    let o = rando(&["fmt", t.0.to_str().unwrap(), "--check"]);
    assert!(text(&o.stderr).contains("broken.randoset:2:"), "{}", text(&o.stderr));
}

/// A settings file with a surprise of each kind the cinderfall world takes, a block, a start
/// item and a hand placement.
const ROLLED: &str = "settings for cinderfall\nplayer \"Mira\"\ndifficulty = any\nrelics_needed = between(1, 4, high)\nsunken_vault = chance(on 30%, off 70%)\nstart_with = { items = [bombs] }\n\nwhen difficulty = expert {\n  start_lantern = on\n}\n\nplace lantern at well_bucket\n";

#[test]
fn settings_roll_prints_the_rolled_file_the_same_every_time() {
    let t = Temp::new("roll");
    let f = t.write("mira.randoset", ROLLED);
    let world = fixture();
    let w = world.to_str().unwrap();
    let a = rando(&["settings", "roll", &f, "--seed", "7", "--world", w]);
    assert!(a.status.success(), "{}", text(&a.stderr));
    let b = rando(&["settings", "roll", &f, "--seed", "7", "--world", w]);
    assert_eq!(a.stdout, b.stdout);
    // Golden: pinned within one engine version (seed stability across versions is not
    // required, D-140).
    assert_eq!(text(&a.stdout), GOLDEN_ROLL);
    let v: serde_json::Value = serde_json::from_slice(&a.stdout).unwrap();
    assert_eq!((v["seed"].as_u64(), v["seat"].as_u64()), (Some(7), Some(1)));
    for k in ["difficulty", "relics_needed", "sunken_vault"] {
        assert_eq!(v["drawn"][k], v["options"][k], "{k}");
    }
    assert_eq!(v["rules"][0]["applied"], v["options"]["difficulty"] == "expert");
    // Another seat or seed draws from other streams.
    let others: Vec<Vec<u8>> = (1..6)
        .map(|n| {
            rando(&["settings", "roll", &f, "--seed", "7", "--seat", &n.to_string(), "--world", w])
                .stdout
        })
        .collect();
    assert_eq!(others[0], a.stdout);
    assert!(others[1..].iter().any(|o| *o != a.stdout));
    let r = rando(&["settings", "roll", &f, "--world", w]);
    assert!(!r.status.success() && text(&r.stderr).contains("takes `--seed N`"));
    let r = rando(&["settings", "roll", &f, "--seed", "7", "--seat", "0", "--world", w]);
    assert!(!r.status.success() && text(&r.stderr).contains("--seat takes a number from 1"));
}

const GOLDEN_ROLL: &str = concat!(
    r#"{"connect":[],"drawn":{"difficulty":"standard","relics_needed":3,"sunken_vault":false},"format":"rolled/1","hash":"4490661a4d0003a16ac42493315c292ec3a73d8c765636dbd359b84a7295b230","looks":{"options":{},"rules":[],"surprise":{}},"options":{"difficulty":"standard","important_at":[],"keep_home":[],"keep_moving":"gentle","must_reach":"everything","no_important_at":[],"relics_needed":3,"reveal_items":[],"reveal_places":[],"send_away":[],"shared_items":[],"start_lantern":false,"start_with":{"from_shuffle":[],"items":[["bombs",1]]},"sunken_vault":false},"pin":[],"place":[{"applies":true,"at":["well_bucket"],"chance":100,"copy":false,"if_possible":false,"items":[["lantern",1]],"places":["well_bucket"],"take":[["lantern",1]]}],"player":"Mira","rules":[{"add":{},"applied":false,"chance":100,"remove":{},"set":{"start_lantern":true},"when":[["difficulty","expert"]]}],"seat":1,"seed":7,"version":"1.0.0","world":"cinderfall"}"#,
    "\n"
);

fn generate_with(t: &Temp, settings: &str, out: &str, extra: &[&str]) -> Output {
    let f = t.write("mira.randoset", settings);
    let world = fixture();
    let o = t.0.join(out);
    rando(
        &[
            &[
                "generate",
                world.to_str().unwrap(),
                "--settings",
                &f,
                "--seed",
                "11",
                "--format",
                "json",
            ],
            extra,
            &["-o", o.to_str().unwrap()],
        ]
        .concat(),
    )
}

#[test]
fn generate_with_settings_rolls_places_and_records_the_draws() {
    let t = Temp::new("generate");
    let a = generate_with(&t, ROLLED, "a", &[]);
    assert!(a.status.success(), "{}", text(&a.stderr));
    let b = generate_with(&t, ROLLED, "b", &[]);
    assert!(b.status.success(), "{}", text(&b.stderr));
    let read = |d: &str, f: &str| {
        let p = t.0.join(d).join(f);
        std::fs::read(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()))
    };
    assert_eq!(read("a", "cinderfall-11.seed"), read("b", "cinderfall-11.seed"));
    let spoiler = read("a", "cinderfall-11-spoiler.json");
    assert_eq!(spoiler, read("b", "cinderfall-11-spoiler.json"));
    let s: serde_json::Value = serde_json::from_slice(&spoiler).unwrap();
    let mine = &s["settings"]["P1"];
    let drawn = &mine["drawn"];
    // The spoiler's options are the drawn ones, as the author writes them.
    let shown = |v: &serde_json::Value| match v {
        serde_json::Value::Bool(b) => if *b { "on" } else { "off" }.to_owned(),
        serde_json::Value::String(x) => x.clone(),
        v => v.to_string(),
    };
    for k in ["difficulty", "relics_needed", "sunken_vault"] {
        assert_eq!(mine["options"][k].as_str().unwrap(), shown(&drawn[k]), "{k}");
    }
    assert_eq!(mine["place"][0]["placed"], serde_json::json!([["lantern", "well_bucket"]]));
    let at_well: Vec<&serde_json::Value> = s["placements"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|p| p["location"] == "well_bucket")
        .collect();
    assert_eq!(at_well[0]["item"], "lantern");
    // The same file rolled alone agrees with what the seed drew.
    let f = t.0.join("mira.randoset");
    let world = fixture();
    let r = rando(&[
        "settings",
        "roll",
        f.to_str().unwrap(),
        "--seed",
        "11",
        "--world",
        world.to_str().unwrap(),
    ]);
    let v: serde_json::Value = serde_json::from_slice(&r.stdout).unwrap();
    assert_eq!(&v["drawn"], drawn);
    // A room of two rolls each seat apart, and the text spoiler says what was drawn.
    let two = generate_with(&t, ROLLED, "two", &["--players", "2"]);
    assert!(two.status.success(), "{}", text(&two.stderr));
    let s: serde_json::Value =
        serde_json::from_slice(&read("two", "cinderfall-11-spoiler.json")).unwrap();
    assert_eq!(
        (s["settings"]["P1"]["seat"].as_u64(), s["settings"]["P2"]["seat"].as_u64()),
        (Some(1), Some(2))
    );
    let txt = generate_with(&t, ROLLED, "txt", &["--format", "text"]);
    assert!(txt.status.success(), "{}", text(&txt.stderr));
    let spoiler = String::from_utf8(read("txt", "cinderfall-11-spoiler.txt")).unwrap();
    assert!(spoiler.contains("Drawn for you"), "{spoiler}");
    assert!(spoiler.contains("place 1: lantern at well_bucket"), "{spoiler}");
}

/// Settled and generated in the library, for the tests that read the seed bundle.
fn generated(
    world: &Path,
    src: &str,
    players: u32,
) -> (world_build::generate::Seed, Vec<seed_bundle::Slot>) {
    try_generated(world, src, players, &rando_limits::Limits::DESIGN)
        .unwrap_or_else(|e| panic!("{e}"))
}

/// [`generated`] with limits of its own, its error kept.
fn try_generated(
    world: &Path,
    src: &str,
    players: u32,
    limits: &rando_limits::Limits,
) -> Result<(world_build::generate::Seed, Vec<seed_bundle::Slot>), String> {
    use world_build::front::{Dir, Options};
    use world_build::generate::{Ask, Generator};
    let built = world_build::build(&Dir(world.to_path_buf()), &Options::default()).unwrap();
    let l = rando_limits::Limits::DESIGN;
    let schema =
        rando_settings::schema::Schema::parse(&built.settings_schema().unwrap(), &l).unwrap();
    let settled = rando_settings::canon::settle(
        src,
        "mira.randoset",
        &schema,
        &rando_settings::canon::NoPresets,
        &l,
    )
    .unwrap_or_else(|e| panic!("{e:#?}"));
    let g = Generator::new(&built).unwrap();
    let made = g.run(
        Ask::Settings { settled: &settled, schema: &schema, seat: None, limits },
        players,
        11,
    )?;
    let (file, _) = data_fill::prepared::build(&built.manifest).unwrap();
    let game = data_fill::prepared::seed_game(&file).unwrap().to_vec();
    let bundle =
        seed_bundle::v2::decode(made.file.clone(), |_| Ok(game.clone()), u64::MAX).unwrap();
    Ok((made, bundle.slots))
}

/// The seed bundle reaches the game client (`slot_data` is the slot's own, or public), so it
/// holds only the seat's own resolved option values: no draw, no rule result and no hand
/// placement, which stay in the spoiler (doc 20 section 2.10).
#[test]
fn the_seed_bundle_carries_no_draws_rules_or_placements() {
    let (made, slots) = generated(&fixture(), ROLLED, 2);
    for (k, slot) in slots.iter().enumerate() {
        let rec = &slot.slot_data["settings"];
        let keys: Vec<&String> = rec.as_object().unwrap().keys().collect();
        assert!(keys.iter().all(|k| *k == "options" || *k == "device"), "{keys:?}");
        let text = rec.to_string();
        for leak in ["drawn", "rules", "place", "well_bucket", "seat"] {
            assert!(!text.contains(leak), "slot_data holds {leak}: {text}");
        }
        let world = ["difficulty", "relics_needed", "start_lantern", "sunken_vault"];
        let opts = rec["options"].as_object().unwrap();
        assert_eq!(opts.keys().map(String::as_str).collect::<Vec<_>>(), world);
        let seat = &made.spoiler["settings"][format!("P{}", k + 1)];
        for key in world {
            assert_eq!(opts[key], seat["resolved"][key], "{key}");
        }
    }
}

/// A copy of cinderfall with a cosmetic option, for the tests of D-121 (no setting dropped).
fn with_lamp(t: &Temp) -> PathBuf {
    let w = t.0.join("world");
    copy_dir(&fixture(), &w);
    let f = w.join("world.rando");
    let mut text = std::fs::read_to_string(&f).unwrap();
    text.push_str("option lamp_color: choice(teal, red) = teal \"Lamp color\" cosmetic\n");
    std::fs::write(&f, text).unwrap();
    w
}

/// A cosmetic value reaches the engine and the seat; a cosmetic surprise goes to the device
/// as its spec. Nothing is dropped (D-121).
#[test]
fn cosmetic_values_reach_the_engine_and_the_seat() {
    let t = Temp::new("cosmetic");
    let w = with_lamp(&t);
    let (made, slots) = generated(&w, "settings for cinderfall\nlamp_color = red\n", 1);
    assert_eq!(made.spoiler["settings"]["P1"]["options"]["lamp_color"], "red");
    assert_eq!(slots[0].slot_data["settings"]["options"]["lamp_color"], "red");
    let (made, slots) = generated(&w, "settings for cinderfall\nlamp_color = any\n", 1);
    assert_eq!(made.spoiler["settings"]["P1"]["options"]["lamp_color"], "drawn on device");
    assert!(
        world_build::generate::spoiler_text(&made.spoiler).contains("lamp_color: drawn on device")
    );
    assert_eq!(
        slots[0].slot_data["settings"]["device"]["lamp_color"],
        serde_json::json!({"any": {}})
    );
}

/// A room of more than one seat shows each seat's options, never seat 1's as the room's.
#[test]
fn a_room_of_seats_shows_options_per_seat() {
    let (made, _) = generated(&fixture(), ROLLED, 2);
    let s = &made.spoiler;
    assert!(s.get("options").is_none(), "{}", s["options"]);
    for p in ["P1", "P2"] {
        assert!(s["settings"][p]["options"]["difficulty"].is_string(), "{p}");
    }
    let text = world_build::generate::spoiler_text(s);
    assert!(text.contains("P2 (seat 2)") && text.contains("    difficulty: "), "{text}");
}

/// `if_possible` is all or nothing: a line that cannot be kept in full places none of its
/// copies and gives back what it took. Read off the seat's instance before the fill, where a
/// partial line would show as a lock and a missing pool copy.
#[test]
fn a_soft_line_that_cannot_be_kept_in_full_places_nothing() {
    use world_build::front::{Dir, Options};
    let src = "settings for cinderfall\nplace bombs at well_bucket\nplace [grapple, lantern] at [well_bucket, fountain_coin] if_possible\n";
    let built = world_build::build(&Dir(fixture()), &Options::default()).unwrap();
    let l = rando_limits::Limits::DESIGN;
    let schema =
        rando_settings::schema::Schema::parse(&built.settings_schema().unwrap(), &l).unwrap();
    let settled = rando_settings::canon::settle(
        src,
        "m.randoset",
        &schema,
        &rando_settings::canon::NoPresets,
        &l,
    )
    .unwrap();
    let mut rolled = rando_settings::roll::roll(&settled.json, &schema, 11, 1).unwrap();
    let seat =
        world_build::settings::seat(&built, &schema, &mut rolled, &Default::default()).unwrap();
    let locked: Vec<(&String, &String)> = seat
        .instance
        .locked
        .iter()
        .filter(|(at, _)| ["well_bucket", "fountain_coin"].contains(&at.as_str()))
        .collect();
    assert_eq!(locked, [(&"well_bucket".to_owned(), &"bombs".to_owned())]);
    let pool = |item: &str| seat.instance.pool.iter().filter(|x| *x == item).count();
    assert_eq!((pool("grapple"), pool("lantern"), pool("bombs")), (1, 1, 0));
    let line = &seat.record["place"][1];
    assert_eq!(line["placed"], serde_json::json!([]), "{line}");
    assert!(line["dropped"].as_str().unwrap().contains("no place is left"), "{line}");
}

/// A soft line the seed can be finished with is kept, even when a later one is dropped.
#[test]
fn a_harmless_soft_line_is_kept_and_the_breaking_one_dropped() {
    let src = "settings for cinderfall\nplace grapple at fountain_coin if_possible\nplace bombs at cliff_cave if_possible\n";
    let (made, _) = generated(&fixture(), src, 1);
    let lines = &made.spoiler["settings"]["P1"]["place"];
    assert_eq!(lines[0]["placed"], serde_json::json!([["grapple", "fountain_coin"]]), "{lines}");
    assert!(lines[0].get("dropped").is_none(), "{lines}");
    assert!(lines[1]["dropped"].as_str().unwrap().contains("could not be finished"), "{lines}");
    let at = |loc: &str| {
        made.spoiler["placements"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["location"] == loc)
            .unwrap()["item"]
            .clone()
    };
    assert_eq!(at("fountain_coin"), "grapple");
}

/// The extra fills are capped (`settings_max_soft_retries`): past the cap the soft lines left
/// are dropped as over the budget.
#[test]
fn soft_retries_stop_at_their_budget() {
    let src = "settings for cinderfall\nplace bombs at cliff_cave if_possible\nplace grapple at fountain_coin if_possible\n";
    let l = rando_limits::Limits { settings_max_soft_retries: 2, ..rando_limits::Limits::DESIGN };
    let (made, _) = try_generated(&fixture(), src, 1, &l).unwrap();
    let lines = &made.spoiler["settings"]["P1"]["place"];
    assert!(lines[0]["dropped"].as_str().unwrap().contains("could not be finished"), "{lines}");
    assert_eq!(lines[1]["dropped"], "retry budget reached", "{lines}");
    let l = rando_limits::Limits { settings_max_soft_retries: 0, ..rando_limits::Limits::DESIGN };
    let e = try_generated(&fixture(), src, 1, &l).map(|_| ()).unwrap_err();
    assert!(e.contains("retry budget"), "{e}");
}

/// When the seed cannot be finished even with every soft line left out, it is a hard error
/// that names the strict lines, after one extra fill.
#[test]
fn a_seed_unfinishable_without_its_soft_lines_names_the_strict_ones() {
    let src = "settings for cinderfall\nplace bombs at cliff_cave\nplace grapple at fountain_coin if_possible\n";
    let e =
        try_generated(&fixture(), src, 1, &rando_limits::Limits::DESIGN).map(|_| ()).unwrap_err();
    assert!(e.contains("cannot be finished"), "{e}");
    assert!(e.contains("without its 1 `if_possible` placement"), "{e}");
    assert!(e.contains("strict `place` lines: P1 line 1"), "{e}");
}

/// A soft line that leaves the game unfinishable is dropped and the seed made again without it
/// (doc 20 section 2.11); a strict one refuses the seed.
#[test]
fn a_soft_line_that_breaks_the_seed_is_dropped_and_the_seed_made_again() {
    let src = "settings for cinderfall\nplace bombs at cliff_cave if_possible\n";
    let (made, _) = generated(&fixture(), src, 1);
    let line = &made.spoiler["settings"]["P1"]["place"][0];
    assert_eq!(line["placed"], serde_json::json!([]), "{line}");
    assert!(line["dropped"].as_str().unwrap().contains("could not be finished"), "{line}");
    assert!(
        made.spoiler["placements"]
            .as_array()
            .unwrap()
            .iter()
            .all(|p| !(p["location"] == "cliff_cave" && p["item"] == "bombs"))
    );
    let t = Temp::new("strict-breaks");
    let r = generate_with(&t, "settings for cinderfall\nplace bombs at cliff_cave\n", "out", &[]);
    assert!(!r.status.success());
}

#[test]
fn what_the_engine_does_not_read_yet_is_refused_by_name() {
    let t = Temp::new("not-yet");
    let cases = [
        ("keep_moving = strong\n", "`keep_moving`, other than its default, is not supported yet"),
        (
            "connect chapel_door to inn_door\n",
            "`connect` (the engine has no fixed exit links) is not supported yet",
        ),
        ("place lantern at early_places\n", "`early_places` and `later_places`"),
    ];
    for (body, want) in cases {
        let r = generate_with(&t, &format!("settings for cinderfall\n{body}"), "out", &[]);
        assert!(!r.status.success(), "{body}");
        assert!(text(&r.stderr).contains(want), "{body}: {}", text(&r.stderr));
    }
    // A strict placement that cannot be kept refuses the seed; `if_possible` drops it.
    let r = generate_with(
        &t,
        "settings for cinderfall\nplace lantern x 2 at [well_bucket, fountain_coin] copy\nplace lantern at well_bucket\n",
        "out",
        &[],
    );
    assert!(
        text(&r.stderr).contains("settings.placement: `place` line 2 cannot be kept"),
        "{}",
        text(&r.stderr)
    );
    let r = generate_with(
        &t,
        "settings for cinderfall\nplace bombs at well_bucket\nplace lantern at well_bucket if_possible\n",
        "soft",
        &[],
    );
    assert!(r.status.success(), "{}", text(&r.stderr));
    let s: serde_json::Value = serde_json::from_slice(
        &std::fs::read(t.0.join("soft/cinderfall-11-spoiler.json")).unwrap(),
    )
    .unwrap();
    assert!(
        s["settings"]["P1"]["place"][1]["dropped"].as_str().unwrap().contains("no place is left")
    );
    // One source of options.
    let r =
        generate_with(&t, "settings for cinderfall\n", "out", &["--option", "difficulty=expert"]);
    assert!(
        !r.status.success()
            && text(&r.stderr).contains("--settings takes every option from the file")
    );
}
