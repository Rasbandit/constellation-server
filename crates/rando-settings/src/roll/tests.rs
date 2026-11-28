use super::*;
use crate::canon::{NoPresets, settle};
use crate::check::tests::lanternfall;
use alloc::string::ToString;
use alloc::vec;
use serde_json::json;

const L: config::Limits = config::Limits::DESIGN;

fn settled(body: &str) -> Settled {
    let src = format!("settings for lanternfall\n{body}");
    settle(&src, "mira.randoset", &lanternfall(), &NoPresets, &L)
        .unwrap_or_else(|e| panic!("{e:#?}"))
}

fn rolled(body: &str, seed: u64) -> Rolled {
    roll(&settled(body), &lanternfall(), seed, 1).unwrap_or_else(|e| panic!("{e}"))
}

/// Every seed in `0..n`, rolled.
fn many(body: &str, n: u64) -> Vec<Rolled> {
    let (s, schema) = (settled(body), lanternfall());
    (0..n).map(|seed| roll(&s, &schema, seed, 1).unwrap()).collect()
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
    assert_eq!(s.streams.rules, ["file/block/1", "file/block/2"]);
    assert_eq!(s.streams.place, ["file/place/1"]);
}

#[test]
fn a_seat_has_streams_of_its_own() {
    let s = settled("goal = any\ntraps = any\nhint_count = any\nbombs = any\n");
    let schema = lanternfall();
    let differ = (0..10).any(|seed| {
        roll(&s, &schema, seed, 1).unwrap().options != roll(&s, &schema, seed, 2).unwrap().options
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
        .filter_map(|seed| roll(&s, &schema, seed, 1).err())
        .map(|e| e.to_string())
        .collect();
    assert!(!errs.is_empty());
    assert!(errs[0].contains("'Extra tools' takes 0 to 2 entries"), "{}", errs[0]);
}
