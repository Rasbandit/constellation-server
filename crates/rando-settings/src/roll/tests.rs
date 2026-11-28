use super::*;
use crate::canon::{NoPresets, Settled, settle};
use crate::check::tests::lanternfall;
use alloc::string::ToString;
use alloc::vec;
use serde_json::json;

const L: rando_limits::Limits = rando_limits::Limits::DESIGN;

fn settled(body: &str) -> Settled {
    let src = format!("settings for lanternfall\n{body}");
    settle(&src, "mira.randoset", &lanternfall(), &NoPresets, &L)
        .unwrap_or_else(|e| panic!("{e:#?}"))
}

fn rolled(body: &str, seed: u64) -> Rolled {
    roll(&settled(body).json, &lanternfall(), seed, 1).unwrap_or_else(|e| panic!("{e}"))
}

/// Every seed in `0..n`, rolled.
fn many(body: &str, n: u64) -> Vec<Rolled> {
    let (s, schema) = (settled(body), lanternfall());
    (0..n).map(|seed| roll(&s.json, &schema, seed, 1).unwrap()).collect()
}

const SURPRISES: &str = "goal = one_of(find_the_crown, light_every_lamp)\ntraps = chance(none 50%, a_few 30%, lots 20%)\nhint_count = between(3, 8, low)\nmusic = any\nextra_tools = some_of(1 to 2, rope, boots, lamp_oil)\nshops = any\nbombs = any\nshuffle_mine = any\n\nwhen goal = light_every_lamp {\n  hint_count = 10\n  keep_home += [lamp_oil]\n}\nwith 30% {\n  start_with = { items = [boots] }\n}\nplace one_of(rope, boots) at [cave_chest, tower_chest] 50%\nplace potion x 2 at cave_places\n";

#[test]
fn the_same_file_and_seed_roll_the_same() {
    let a = rolled(SURPRISES, 42);
    let b = rolled(SURPRISES, 42);
    assert_eq!(a.json(), b.json());
    // Another seed draws something else for at least one of these.
    assert!((0..8).any(|s| rolled(SURPRISES, s).json() != a.json()));
}

/// Golden: the roll of a fixed file and seed, pinned. It changes when the draw rules, the
/// stream names or the test world change, which within one engine version they do not.
#[test]
fn a_roll_prints_pinned_resolved_settings() {
    let r = rolled(SURPRISES, 7);
    let text = rando_syntax::canon::to_string(&r.json()).unwrap();
    assert_eq!(text.strip_suffix('\n'), Some(GOLDEN_ROLL), "{text}");
}

const GOLDEN_ROLL: &str = r#"{"connect":[],"drawn":{"bombs":54,"extra_tools":["rope"],"goal":"find_the_crown","hint_count":4,"shops":["bakery"],"shuffle_mine":true,"traps":"a_few"},"format":"rolled/1","hash":"d31afadf5a2e0994aa55a451e24d2151c5ff9edb5d8228a9b5f0c17f142f631b","looks":{"options":{"greeting":"","lamp_color":"amber"},"rules":[],"surprise":{"music":{"any":{}}}},"options":{"bombs":54,"door_shuffle":"off","extra_tools":["rope"],"goal":"find_the_crown","hint_count":4,"important_at":[],"item_pool":"standard","keep_home":[],"keep_moving":"gentle","key_shuffle":"original","lights":"on","logic_level":"normal","must_reach":"everything","no_important_at":[],"reveal_items":[],"reveal_places":[],"send_away":[],"shared_deaths":false,"shared_items":[],"shops":["bakery"],"shuffle_mine":true,"start_with":{"from_shuffle":[],"items":[]},"title":"hero","trap_mix":{"ice":50,"slow":50},"traps":"a_few"},"pin":[],"place":[{"applies":false,"at":["cave_chest","tower_chest"],"chance":50,"copy":false,"if_possible":false,"items":{"one_of":["boots","rope"]},"places":["cave_chest","tower_chest"],"take":[]},{"applies":true,"at":["cave_chest","mine_cart"],"chance":100,"copy":false,"if_possible":false,"items":[["potion",2]],"places":["cave_places"],"take":[["potion",2]]}],"rules":[{"add":{"keep_home":["lamp_oil"]},"applied":false,"chance":100,"remove":{},"set":{"hint_count":10},"when":[["goal","light_every_lamp"]]},{"add":{},"applied":false,"chance":30,"remove":{},"set":{"start_with":{"from_shuffle":[],"items":[["boots",1]]}},"when":[]}],"seat":1,"seed":7,"version":"0.1.3","world":"lanternfall"}"#;

#[test]
fn every_surprise_is_drawn_and_stays_in_bounds() {
    for r in many(SURPRISES, 200) {
        let o = &r.options;
        for k in ["goal", "traps", "hint_count", "extra_tools", "shops", "bombs", "shuffle_mine"] {
            assert!(o.contains_key(k), "{k}");
        }
        assert!(["find_the_crown", "light_every_lamp"].contains(&o["goal"].as_str().unwrap()));
        assert!(["none", "a_few", "lots"].contains(&o["traps"].as_str().unwrap()));
        let h = o["hint_count"].as_i64().unwrap();
        if o["goal"] == "light_every_lamp" {
            assert_eq!(h, 10);
        } else {
            assert!((3..=8).contains(&h), "{h}");
        }
        let tools = o["extra_tools"].as_array().unwrap();
        assert!((1..=2).contains(&tools.len()), "{tools:?}");
        let shops = o["shops"].as_array().unwrap();
        assert!((1..=3).contains(&shops.len()), "{shops:?}");
        for list in [tools, shops] {
            let mut sorted = list.clone();
            sorted.sort_by(|a, b| a.as_str().cmp(&b.as_str()));
            sorted.dedup();
            assert_eq!(&sorted, list, "sorted, no name twice");
        }
        // `any` on a range never draws a named number outside the bounds.
        assert!((0..=99).contains(&o["bombs"].as_i64().unwrap()));
        assert!(o["shuffle_mine"].is_boolean());
        // A cosmetic surprise is drawn on the device: in neither the options nor the draws.
        assert!(!o.contains_key("music") && !r.drawn.contains_key("music"));
        assert!(!r.drawn.contains_key("keep_home"));
    }
}

#[test]
fn a_lean_moves_the_odds_and_one_of_covers_every_value() {
    let mean = |lean: &str| {
        let rs = many(&format!("hint_count = between(0, 20{lean})\n"), 300);
        rs.iter().map(|r| r.options["hint_count"].as_i64().unwrap()).sum::<i64>() / 300
    };
    let (low, mid, high) = (mean(", low"), mean(""), mean(", high"));
    assert!(low < mid && mid < high, "{low} {mid} {high}");
    let rs = many("traps = one_of(none, a_few, lots)\n", 100);
    for v in ["none", "a_few", "lots"] {
        assert!(rs.iter().any(|r| r.options["traps"] == v), "{v}");
    }
    let rs = many("hint_count = chance(5 60%, between(1, 3, low) 40%)\n", 200);
    assert!(rs.iter().all(|r| [1, 2, 3, 5].contains(&r.options["hint_count"].as_i64().unwrap())));
    assert!(rs.iter().any(|r| r.options["hint_count"] == 5));
    assert!(rs.iter().any(|r| r.options["hint_count"] != 5));
}

#[test]
fn blocks_apply_by_their_draws_and_record_it() {
    let rs = many(SURPRISES, 200);
    let mut with = 0;
    for r in &rs {
        let lamps = r.options["goal"] == "light_every_lamp";
        assert_eq!(r.rules, vec![lamps, r.rules[1]]);
        assert_eq!(r.options["keep_home"] == json!(["lamp_oil"]), lamps);
        if r.rules[1] {
            with += 1;
            assert_eq!(r.options["start_with"]["items"], json!([["boots", 1]]));
        } else {
            assert_eq!(r.options["start_with"]["items"], json!([]));
        }
        assert_eq!(r.drawn["goal"], r.options["goal"]);
    }
    // 30%, over 200 seeds.
    assert!((30..=90).contains(&with), "{with}");
}

/// Each option draws from its own stream: adding a surprise to one never moves another.
#[test]
fn a_new_surprise_never_moves_another_options_draw() {
    for seed in 0..20 {
        let a = rolled("goal = any\n", seed);
        let b = rolled("goal = any\ntraps = any\nhint_count = between(1, 9)\n", seed);
        assert_eq!(a.options["goal"], b.options["goal"]);
    }
}

#[test]
fn placements_draw_their_chance_and_items_and_expand_their_places() {
    let rs = many(SURPRISES, 100);
    assert!(rs.iter().any(|r| r.place[0].applies) && rs.iter().any(|r| !r.place[0].applies));
    for r in &rs {
        let p = &r.place[0];
        assert_eq!(p.places, ["cave_chest", "tower_chest"]);
        if p.applies {
            assert!(
                p.items == [("rope".into(), Some(1))] || p.items == [("boots".into(), Some(1))]
            );
        }
        let q = &r.place[1];
        assert!(q.applies && q.strict());
        assert_eq!(q.items, [("potion".into(), Some(2))]);
        assert_eq!(q.places, ["cave_chest", "mine_cart"]);
    }
    let r = rolled("place [tools x all] at every_place if_possible\n", 1);
    let items: Vec<&str> = r.place[0].items.iter().map(|(n, _)| n.as_str()).collect();
    assert_eq!(items, ["boots", "pickaxe", "rope"]);
    assert!(r.place[0].items.iter().all(|(_, n)| n.is_none()) && !r.place[0].strict());
    assert_eq!(r.place[0].places.len(), lanternfall().places.len());
}

#[test]
fn streams_are_named_by_layer_and_position() {
    let s = settled(
        "goal = any\nwhen goal = find_the_crown {\n  bombs = 3\n}\nwith 50% {\n  bombs = 4\n}\nplace rope at p1\n",
    );
    assert_eq!(s.json["streams"]["rules"], json!(["file/block/1", "file/block/2"]));
    assert_eq!(s.json["streams"]["place"], json!(["file/place/1"]));
    // Where a line came from says nothing about what it does: the hash leaves it out.
    let mut other = s.json.clone();
    other["streams"] = json!({"rules": ["x/block/1", "x/block/2"], "place": ["x/place/1"]});
    assert_eq!(crate::canon::hash(&other, false), s.hash);
}

#[test]
fn a_seat_has_streams_of_its_own() {
    let s = settled("goal = any\ntraps = any\nhint_count = any\nbombs = any\n");
    let schema = lanternfall();
    let differ = (0..10).any(|seed| {
        roll(&s.json, &schema, seed, 1).unwrap().options
            != roll(&s.json, &schema, seed, 2).unwrap().options
    });
    assert!(differ);
}

/// The result of `+=` is checked against the option's own count limits at generation (2.12).
#[test]
fn a_block_that_overfills_a_list_is_refused_at_generation() {
    let s = settled(
        "goal = any\nshops = [bakery, tailor, smithy]\nextra_tools = [rope, boots]\nwhen goal = find_the_crown {\n  extra_tools += [lamp_oil]\n}\n",
    );
    let schema = lanternfall();
    let errs: Vec<String> = (0..20)
        .filter_map(|seed| roll(&s.json, &schema, seed, 1).err())
        .map(|e| e.to_string())
        .collect();
    assert!(!errs.is_empty());
    assert!(errs[0].contains("'Extra tools' takes 0 to 2 entries"), "{}", errs[0]);
}

/// Canonical JSON as text, read back, plus the seed, reproduces the roll.
#[test]
fn canonical_json_and_the_seed_reproduce_a_roll() {
    let s = settled(SURPRISES);
    let back: Value = serde_json::from_str(&s.canonical).unwrap();
    for seed in 0..10 {
        let a = roll(&s.json, &lanternfall(), seed, 1).unwrap();
        let b = roll(&back, &lanternfall(), seed, 1).unwrap();
        assert_eq!(a.json(), b.json());
    }
}

/// A rule or placement without its stream is refused, never skipped.
#[test]
fn a_missing_stream_is_an_error_not_a_skip() {
    let s = settled(SURPRISES);
    for key in ["rules", "place"] {
        let mut j = s.json.clone();
        j["streams"][key] = json!([]);
        let e = roll(&j, &lanternfall(), 1, 1).unwrap_err();
        assert!(e.contains("streams"), "{e}");
    }
}

/// `some_of` is a uniform subset: each of the 3 pairs of 3 names comes up a third of the
/// time. A Fisher-Yates step that draws from the whole pool gives 4/9, 3/9 and 2/9.
#[test]
fn some_of_draws_every_subset_with_equal_odds() {
    let n = 3000;
    let mut by: alloc::collections::BTreeMap<String, u32> = Default::default();
    for r in many("extra_tools = some_of(2, rope, boots, lamp_oil)\n", n) {
        *by.entry(r.options["extra_tools"].to_string()).or_default() += 1;
    }
    assert_eq!(by.len(), 3, "{by:?}");
    // A third is 1000 of 3000; one standard deviation is about 26.
    for (pair, k) in &by {
        assert!((900..=1100).contains(k), "{pair}: {k} of {n}, {by:?}");
    }
}

/// `middle` peaks in the middle: from 0 to 20, 10 comes up 41 times in 441 (9.3%) and the two
/// ends 2 in 441 together; a plain draw gives 1 in 21 (4.8%) to every value.
#[test]
fn a_middle_lean_peaks_in_the_middle() {
    let n = 3000;
    let rs = many("hint_count = between(0, 20, middle)\n", n);
    let count = |want: &[i64]| {
        rs.iter().filter(|r| want.contains(&r.options["hint_count"].as_i64().unwrap())).count()
    };
    let (mid, ends) = (count(&[10]), count(&[0, 20]));
    assert!((220..=340).contains(&mid), "10 drawn {mid} of {n}");
    assert!(ends <= 40, "the ends drawn {ends} of {n}");
}

/// `middle` adds two draws. A file's numbers are capped at `settings_int_range` (32 bits), so
/// the sum of two draws inside the bounds a file can write never nears the `i64` limits.
#[test]
fn a_middle_lean_cannot_reach_the_i64_edges() {
    let schema = crate::schema::Schema::parse(
        r#"{"format": "schema/1", "world": "wide", "version": "1.0.0", "options": [{"key": "n", "kind": "range", "min": -9223372036854775808, "max": 9223372036854775807, "default": 0, "scope": "seed"}]}"#,
        &L,
    )
    .unwrap();
    let wide = "settings for wide\nn = between(9223372036854775806, 9223372036854775807, middle)\n";
    let e = settle(wide, "w.randoset", &schema, &NoPresets, &L).unwrap_err();
    assert!(e[0].msg.contains("settings_int_range"), "{e:?}");
    let top = "settings for wide\nn = between(2147483646, 2147483647, middle)\n";
    let s = settle(top, "w.randoset", &schema, &NoPresets, &L).unwrap();
    for seed in 0..20 {
        let v = roll(&s.json, &schema, seed, 1).unwrap().options["n"].as_i64().unwrap();
        assert!((2_147_483_646..=2_147_483_647).contains(&v), "{v}");
    }
}
