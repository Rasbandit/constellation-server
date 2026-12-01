//! `rando validate` and `rando plan` (design doc 24) end to end: the renamed commands work and
//! the old names are gone, and `plan` reports what a change to a world or a settings file does,
//! against a folder and against a git revision, writing nothing.

use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::{Value, json};
use world_build::front::{Dir, Mem, Options};
use world_build::plan::{Match, world, world_text};
use world_build::{Built, build};

use super::support::{Temp, rando, text};

const TOML: &str = "[world]\nname = \"t\"\nversion = \"1.0.0\"\n";

/// Three checks, one behind the key and one behind the lamp.
const BASE: &str = "world t\nstart a\nitem k progression\nitem lamp progression\nitem junk filler\npool fill { junk 1 }\nregion a {\n  check c1\n  check c2: has(k)\n  check c3: has(lamp)\n}\ngoal has(k)\n";

/// The base changed: `lamp` removed, `k` renamed `key` (keeping its id), `c3` now needs two
/// keys where there is one, and `c4` added.
const NOW: &str = "world t\nstart a\nitem key progression was k\nitem junk filler\npool fill { junk 1 }\nregion a {\n  check c1\n  check c2: has(key)\n  check c3: count(key) >= 2\n  check c4\n}\ngoal has(key)\n";

fn tidewell() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/tidewell")
}

/// Writes the base world into `dir` and builds it, so its `rando.lock` holds the ids.
fn base_world(t: &Temp, dir: &str) -> String {
    t.write(&format!("{dir}/rando.toml"), TOML);
    let w = t.write(&format!("{dir}/world.rando"), BASE);
    let r = rando(&["build", &t.s(dir), "-o", &t.s("manifest.json")]);
    assert!(r.status.success(), "{}", text(&r.stderr));
    assert!(Path::new(&w).with_file_name("rando.lock").exists());
    t.s(dir)
}

fn copy(from: &str, to: &str) {
    std::fs::create_dir_all(to).unwrap();
    for f in ["rando.toml", "world.rando", "rando.lock"] {
        std::fs::copy(Path::new(from).join(f), Path::new(to).join(f)).unwrap();
    }
}

#[test]
fn validate_takes_a_world_and_a_settings_file_and_the_old_names_are_gone() {
    let w = tidewell();
    let w = w.to_str().unwrap();
    let r = rando(&["validate", w]);
    assert!(r.status.success(), "{}", text(&r.stderr));
    let f = tidewell().join("first_seed.randoset");
    let r = rando(&["validate", f.to_str().unwrap()]);
    assert!(r.status.success(), "{}", text(&r.stderr));
    let r = rando(&["settings", "show", f.to_str().unwrap(), "--json"]);
    assert!(r.status.success(), "{}", text(&r.stderr));
    assert_eq!(text(&r.stdout).lines().count(), 2, "{}", text(&r.stdout));
    // Clean renames: the old names are usage errors, with no hint.
    for old in [
        vec!["check", w],
        vec!["settings", "json", f.to_str().unwrap()],
        vec!["generate", w, "--check-seeds", "1"],
        vec!["settings", "roll", f.to_str().unwrap(), "--seed", "1", "--seat", "1"],
    ] {
        let r = rando(&old);
        assert_eq!(r.status.code(), Some(2), "{old:?}");
        assert!(text(&r.stderr).starts_with("usage: "), "{old:?}: {}", text(&r.stderr));
    }
    // `stamp` works but is not offered in the usage text.
    assert!(!text(&rando(&["nope"]).stderr).contains("stamp"));
}

#[test]
fn plan_reports_added_removed_renamed_and_newly_unreachable_against_a_folder() {
    let t = Temp::new("plan-folder");
    let base = base_world(&t, "base");
    copy(&base, &t.s("now"));
    t.write("now/world.rando", NOW);
    let lock = std::fs::read(t.0.join("now/rando.lock")).unwrap();
    let r = rando(&["plan", &t.s("now"), "--base", &base]);
    let out = text(&r.stdout);
    assert!(r.status.success(), "{out}{}", text(&r.stderr));
    for want in [
        "plan for t against ",
        "+ check c4 (id ",
        "- item lamp (id ",
        "~ item k renamed key (id ",
        "  newly unreachable: c3\n",
        "  newly reachable: none\n",
        "deepest sphere in seed 1 at default options: ",
    ] {
        assert!(out.contains(want), "{want:?} in\n{out}");
    }
    // Only what changed: c1 and c2 are where they were.
    assert!(!out.contains(" c1 ") && !out.contains(" c2 "), "{out}");
    // A preview writes nothing: the lock is as it was.
    assert_eq!(std::fs::read(t.0.join("now/rando.lock")).unwrap(), lock);
    // The JSON says the same, for tools.
    let r = rando(&["plan", &t.s("now"), "--base", &base, "--json"]);
    let v: serde_json::Value = serde_json::from_slice(&r.stdout).unwrap();
    assert_eq!(v["added"][0]["key"], "c4");
    assert_eq!(v["removed"][0]["key"], "lamp");
    assert_eq!(
        (v["renamed"][0]["from"].as_str(), v["renamed"][0]["to"].as_str()),
        (Some("k"), Some("key"))
    );
    assert_eq!(v["reach"]["newly_unreachable"], serde_json::json!(["c3"]));
    assert!(v["spheres"]["before"].is_u64() && v["spheres"]["after"].is_u64(), "{v}");
    // Against itself, nothing changed.
    let r = rando(&["plan", &base, "--base", &base]);
    assert!(text(&r.stdout).ends_with("\nno differences\n"), "{}", text(&r.stdout));
    assert_eq!(text(&r.stdout).lines().count(), 2, "{}", text(&r.stdout));
    // A plan needs a base, and a base that is neither a folder nor a revision is refused with
    // one clean error.
    assert_eq!(rando(&["plan", &base]).status.code(), Some(2));
    let r = rando(&["plan", &base, "--base", &t.s("missing")]);
    let err = text(&r.stderr);
    assert_eq!(r.status.code(), Some(2), "{err}");
    assert!(err.contains("error: --base ") && !err.contains("tar:"), "{err}");
    // A base folder without a lock is said, and matched by name.
    std::fs::remove_file(t.0.join("base/rando.lock")).unwrap();
    let r = rando(&["plan", &t.s("now"), "--base", &base]);
    assert!(
        text(&r.stdout)
            .contains("the base has no rando.lock, so items and checks are matched by name"),
        "{}",
        text(&r.stdout)
    );
}

#[test]
fn plan_reads_the_base_from_a_git_revision() {
    let t = Temp::new("plan-git");
    let dir = base_world(&t, "repo/world");
    let git = |args: &[&str]| {
        let o = Command::new("git")
            .current_dir(t.0.join("repo"))
            .args([
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@example.invalid",
                "-c",
                "commit.gpgsign=false",
            ])
            .args(args)
            .output()
            .unwrap();
        assert!(o.status.success(), "git {args:?}: {}", text(&o.stderr));
    };
    git(&["init", "-q"]);
    git(&["add", "."]);
    git(&["commit", "-q", "-m", "base"]);
    t.write("repo/world/world.rando", NOW);
    let r = rando(&["plan", &dir, "--base", "HEAD"]);
    let out = text(&r.stdout);
    assert!(r.status.success(), "{out}{}", text(&r.stderr));
    assert!(out.starts_with("plan for t against HEAD\n"), "{out}");
    assert!(out.contains("+ check c4 (id ") && out.contains("newly unreachable: c3"), "{out}");
}

#[test]
fn plan_on_a_settings_file_counts_active_checks_and_the_pool() {
    let f = tidewell().join("first_seed.randoset");
    let r = rando(&["plan", f.to_str().unwrap()]);
    let out = text(&r.stdout);
    assert!(r.status.success(), "{out}{}", text(&r.stderr));
    assert!(
        out.starts_with("plan for first_seed.randoset on tidewell_isle, seed 1 player 1\n"),
        "{out}"
    );
    // Market stalls off: two of Tidewell's 17 checks are gone.
    assert!(out.contains("active checks: 15 of 17\n"), "{out}");
    assert!(out.contains("item pool: filler "), "{out}");
    let r = rando(&["plan", f.to_str().unwrap(), "--json", "--player", "2"]);
    let v: serde_json::Value = serde_json::from_slice(&r.stdout).unwrap();
    assert_eq!((v["checks"].as_u64(), v["player"].as_u64()), (Some(17), Some(2)));
}

/// Builds a world from `world.rando` text, with `lock` as its `rando.lock` when given.
fn built(world: &str, lock: Option<&str>) -> Built {
    let mut files = vec![("world.rando".to_owned(), world.to_owned())];
    if let Some(l) = lock {
        files.push(("rando.lock".to_owned(), l.to_owned()));
    }
    build(&Mem(files.into_iter().collect()), &Options::default()).unwrap()
}

/// `now` planned against `base`, both with the base's lock (as a lock committed with the base
/// and kept), and the text of it.
fn planned(base: &str, now: &str) -> (Value, String) {
    let b = built(base, None);
    let lock = b.ledger.clone().unwrap();
    let b = built(base, Some(&lock));
    let v = world(&b, &built(now, Some(&lock)), Match::Id);
    let t = world_text(&v, "base");
    (v, t)
}

/// A start region with four checks (one behind two keys where there is one) and a side room.
const WORLD: &str = "world t\nstart a\nitem k progression\nitem lamp progression\nitem junk filler\npool fill { junk 1 }\nregion a {\n  check c1\n  check c2: has(k)\n  check c3: has(lamp)\n  check gone: count(k) >= 2\n  exit b\n}\nregion b {\n  check d1\n}\ngoal has(k)\n";

#[test]
fn a_renamed_check_that_was_unreachable_is_not_newly_unreachable() {
    let now = WORLD.replace("check gone: count(k) >= 2", "check gone2: count(k) >= 2 was gone");
    let (v, t) = planned(WORLD, &now);
    assert_eq!(
        v["renamed"],
        json!([{"kind": "check", "id": v["renamed"][0]["id"], "from": "gone", "to": "gone2"}]),
        "{t}"
    );
    assert_eq!(v["reach"], json!({"newly_unreachable": [], "newly_reachable": []}), "{t}");
}

#[test]
fn a_renamed_check_that_becomes_reachable_is_newly_reachable_by_its_new_name() {
    let now = WORLD.replace("check gone: count(k) >= 2", "check gone2 was gone");
    let (v, t) = planned(WORLD, &now);
    assert_eq!(v["reach"]["newly_reachable"], json!(["gone2"]), "{t}");
    assert!(
        t.contains("~ check gone renamed gone2 (id ") && t.contains("  newly reachable: gone2\n"),
        "{t}"
    );
}

#[test]
fn two_checks_made_unreachable_are_both_listed() {
    let now = WORLD
        .replace("check c1\n", "check c1: count(lamp) >= 2\n")
        .replace("check d1", "check d1: count(lamp) >= 3");
    let (v, t) = planned(WORLD, &now);
    assert_eq!(v["reach"]["newly_unreachable"], json!(["c1", "d1"]), "{t}");
}

#[test]
fn without_a_lock_one_inserted_check_is_one_addition_not_a_chain_of_renames() {
    let now = WORLD.replace("  check c1\n", "  check c0\n  check c1\n");
    let v = world(&built(WORLD, None), &built(&now, None), Match::of(false, false));
    let t = world_text(&v, "base");
    assert_eq!(v["added"].as_array().unwrap().len(), 1, "{t}");
    assert_eq!(v["added"][0]["key"], "c0");
    assert_eq!((v["removed"].clone(), v["renamed"].clone()), (json!([]), json!([])), "{t}");
    assert!(
        t.contains("neither side has rando.lock, so items and checks are matched by name"),
        "{t}"
    );
    assert_eq!(v["match"], json!({"by": "name", "no_lock": {"base": true, "now": true}}));
}

#[test]
fn a_removed_region_removes_its_checks() {
    let now = WORLD.replace("  exit b\n", "").replace("region b {\n  check d1\n}\n", "");
    let (v, t) = planned(WORLD, &now);
    assert_eq!(
        v["removed"],
        json!([{"kind": "check", "id": v["removed"][0]["id"], "key": "d1"}]),
        "{t}"
    );
    assert!(t.contains("- check d1 (id "), "{t}");
}

#[test]
fn a_world_that_no_longer_fills_says_no_fill_and_why() {
    let now = WORLD.replace("goal has(k)", "goal count(k) >= 2");
    let (v, t) = planned(WORLD, &now);
    assert!(v["spheres"]["before"].is_u64(), "{v}");
    assert!(v["spheres"]["after"]["error"].is_string(), "{v}");
    assert!(t.contains(" -> no fill\n  after: "), "{t}");
}

#[test]
fn a_shuffle_that_reads_its_draw_leaves_reach_not_computed() {
    let w = build(&Dir(tidewell()), &Options::default()).unwrap();
    let v = world(&w, &w, Match::Id);
    let t = world_text(&v, "base");
    assert!(
        v["reach"]["error"].as_str().is_some_and(|e| e.starts_with("base: shuffle \"wardens\"")),
        "{v}"
    );
    assert!(t.contains("  not computed: base: shuffle \"wardens\""), "{t}");
}

#[test]
fn no_change_is_one_line() {
    let (_, t) = planned(WORLD, WORLD);
    assert_eq!(t, "plan for t against base\nno differences\n");
}
