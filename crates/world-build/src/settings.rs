//! A rolled settings file made into one seat of a seed (design doc 20 section 16.1, step 8):
//! the world's own options as the engine's numbers, `start_with`, `no_important_at`, and the
//! `place` lines, applied to the seat's instance before the fill.
//!
//! What the engine does not read yet is refused by name with "not supported yet", never
//! dropped: every other common key at a value other than its default, `connect` (the engine
//! has no fixed exit links), `pin` (doc 17's `pin` is refused by the engine's shuffles) and
//! `early_places` or `later_places` (the engine does not expose its start sweep).

use std::collections::{BTreeMap, BTreeSet, HashMap};

use data_fill::Instance;
use rando_settings::roll::{Place, Rolled};
use rando_settings::schema::Schema;
use serde_json::{Value, json};

use crate::Built;
use crate::world::NOTHING;

/// One seat, ready to fill.
#[derive(Debug, Clone)]
pub struct Seat {
    /// The world's options, as the engine's numbers.
    pub options: HashMap<String, i64>,
    /// The seat's instance, with its settings applied.
    pub instance: Instance,
    /// What was drawn and placed, for the spoiler only ("Drawn for you").
    pub record: Value,
    /// What the seat's game reads from its `slot_data`: its own world options, resolved, and
    /// the cosmetic surprises its device draws. No draw, rule result or placement, since
    /// `slot_data` reaches the client and other players (doc 20 section 2.10).
    pub client: Value,
    /// The `if_possible` lines that placed something, by line number: the ones a seed that
    /// cannot be finished is made again without (2.11).
    pub soft: Vec<usize>,
    /// The strict `place` lines that placed something, by line number.
    pub hard: Vec<usize>,
}

/// Why a soft line was dropped: the seed could not be finished with it.
pub const UNFINISHABLE: &str =
    "the seed could not be finished with it, so it was made again without it";
/// Why a soft line was dropped: the extra fills ran out (`settings_max_soft_retries`).
pub const BUDGET: &str = "retry budget reached";
/// A soft line left out while a finishable seed is searched for; replaced by the final reason.
pub const SEARCHING: &str = "left out while a finishable seed was searched for";

/// How the spoiler shows a cosmetic option the player's device draws.
pub const ON_DEVICE: &str = "drawn on device";

/// The common keys the generator reads; any other at a value other than its default is
/// refused as not supported yet.
const READ: [&str; 2] = ["start_with", "no_important_at"];

fn not_yet(what: &str) -> String {
    format!("settings: {what} is not supported yet")
}

/// A canonical value as an author writes it, for [`Built::option_value`].
fn text(v: &Value) -> String {
    match v {
        Value::Bool(b) => (if *b { "on" } else { "off" }).to_owned(),
        Value::String(s) => s.clone(),
        v => v.to_string(),
    }
}

/// The filler that stands in for a copy taken out of the shuffle (`start_with.from_shuffle`,
/// `place ... copy`): the world's heaviest `pool fill` item, ties by key, or the engine's own.
fn filler(built: &Built) -> String {
    let fill = &built.model.fill_with;
    fill.iter()
        .max_by(|a, b| a.1.cmp(&b.1).then(b.0.cmp(&a.0)))
        .map_or_else(|| NOTHING.to_owned(), |(k, _)| k.clone())
}

/// Take one `item` out of `pool`; `false` when none is left.
fn take(pool: &mut Vec<String>, item: &str) -> bool {
    pool.iter().position(|x| x == item).map(|i| pool.remove(i)).is_some()
}

/// `rolled` made into a seat of `built`, whose settings schema is `s`, leaving out the
/// `if_possible` lines in `left_out` (line number to the reason the spoiler gives).
///
/// # Errors
/// A setting the engine does not read yet, an option value the world refuses, or a strict
/// placement that cannot be kept (`settings.placement`).
pub fn seat(
    built: &Built,
    s: &Schema,
    rolled: &mut Rolled,
    left_out: &BTreeMap<usize, &str>,
) -> Result<Seat, String> {
    let world: BTreeSet<&str> = built.model.options.iter().map(|o| o.key.as_str()).collect();
    let shown = rolled.json();
    let looks = &shown["looks"];
    let mut options = HashMap::new();
    let mut resolved = serde_json::Map::new();
    // Cosmetic plain values are world options too: they reach the engine (D-121).
    let plain = rolled.options.iter().chain(looks["options"].as_object().into_iter().flatten());
    for (k, v) in plain {
        if world.contains(k.as_str()) {
            options.insert(k.clone(), built.option_value(k, &text(v))?);
            resolved.insert(k.clone(), v.clone());
        } else if !READ.contains(&k.as_str()) && s.options.get(k).is_some_and(|o| o.default != *v) {
            return Err(not_yet(&format!("`{k}`, other than its default,")));
        }
    }
    // A cosmetic surprise is drawn on the device: the engine fills at its default, and the
    // seat's game gets the spec.
    let device: serde_json::Map<String, Value> = looks["surprise"]
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(k, _)| world.contains(k.as_str()))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    let mut client = json!({"options": resolved});
    if !device.is_empty() {
        client["device"] = json!(device);
    }
    if shown["connect"].as_array().is_some_and(|a| !a.is_empty()) {
        return Err(not_yet("`connect` (the engine has no fixed exit links)"));
    }
    if shown["pin"].as_array().is_some_and(|a| !a.is_empty()) {
        return Err(not_yet("`pin` (doc 17's `pin` is not built in the engine)"));
    }
    let mut inst = built.instance(&options)?;
    let fill = filler(built);
    let names = |k: &str| -> Vec<String> {
        rolled
            .options
            .get(k)
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|x| x.as_str().map(ToOwned::to_owned))
            .collect()
    };
    let pairs = |v: &Value| -> Vec<(String, i64)> {
        v.as_array()
            .into_iter()
            .flatten()
            .map(|p| (p[0].as_str().unwrap_or("").to_owned(), p[1].as_i64().unwrap_or(0)))
            .collect()
    };
    let start = rolled.options.get("start_with").cloned().unwrap_or_default();
    for (item, n) in pairs(&start["items"]) {
        inst.start_inventory.extend((0..n).map(|_| item.clone()));
    }
    for (item, n) in pairs(&start["from_shuffle"]) {
        for _ in 0..n {
            if !take(&mut inst.pool, &item) {
                return Err(format!(
                    "settings.placement: `start_with.from_shuffle` takes {n} of '{item}', and the shuffle holds fewer this seed"
                ));
            }
            inst.start_inventory.push(item.clone());
            inst.pool.push(fill.clone());
        }
    }
    let exists: BTreeSet<String> = inst.locations.iter().cloned().collect();
    let mut excluded: BTreeSet<String> = inst.excluded.iter().cloned().collect();
    for p in names("no_important_at") {
        if exists.contains(&p) && excluded.insert(p.clone()) {
            inst.excluded.push(p);
        }
    }
    let (mut placed, mut soft, mut hard) = (Vec::new(), Vec::new(), Vec::new());
    for (n, p) in rolled.place.iter_mut().enumerate() {
        let n = n + 1;
        if let Some(why) = left_out.get(&n).filter(|_| p.applies && p.if_possible()) {
            placed.push(json!({"line": n, "applied": true, "placed": [], "dropped": why}));
            continue;
        }
        let line = place(&mut inst, p, n, &exists, &excluded, &fill)?;
        if line["placed"].as_array().is_some_and(|a| !a.is_empty()) {
            if p.if_possible() { soft.push(n) } else { hard.push(n) }
        }
        placed.push(line);
    }
    inst.pool.sort_unstable();
    // A cosmetic the device draws is not at its default in play: say so.
    let texts: serde_json::Map<String, Value> = built
        .option_texts(&options)
        .into_iter()
        .map(|(k, v)| {
            let v = if device.contains_key(&k) { ON_DEVICE.to_owned() } else { v };
            (k, json!(v))
        })
        .collect();
    let record = json!({
        "seat": rolled.seat,
        "hash": shown["hash"],
        "options": texts,
        "resolved": client["options"],
        "drawn": rolled.drawn,
        "rules": shown["rules"],
        "place": placed,
    });
    Ok(Seat { options, instance: inst, record, client, soft, hard })
}

/// Place line `n`, `p`, into `inst`: each copy at a place drawn uniformly from its candidates
/// that exist this seed and are still empty, leaving out excluded places for progression and
/// useful items (2.11). What it did, for the record.
fn place(
    inst: &mut Instance,
    p: &mut Place,
    n: usize,
    exists: &BTreeSet<String>,
    excluded: &BTreeSet<String>,
    fill: &str,
) -> Result<Value, String> {
    if !p.applies {
        return Ok(json!({"line": n, "applied": false}));
    }
    if p.places.iter().any(|x| x == "early_places" || x == "later_places") {
        return Err(not_yet(
            "`early_places` and `later_places` (the engine does not expose its start sweep)",
        ));
    }
    let mut at = Vec::new();
    let mut dropped = None;
    // A soft line is all or nothing: what it took goes back when it cannot be kept in full.
    let before = p.if_possible().then(|| (inst.pool.clone(), inst.locked.clone()));
    'items: for (item, count) in p.items.clone() {
        let copies = count.unwrap_or_else(|| {
            i64::try_from(inst.pool.iter().filter(|x| **x == item).count()).unwrap_or(0)
        });
        let important = matches!(
            inst.pool_class.get(&item).map(String::as_str),
            Some("progression" | "useful")
        );
        for _ in 0..copies {
            let free: Vec<&String> = p
                .places
                .iter()
                .filter(|x| exists.contains(*x) && !inst.locked.contains_key(*x))
                .filter(|x| !important || !excluded.contains(*x))
                .collect();
            let why = if free.is_empty() {
                Some(format!("no place is left for '{item}'"))
            } else if !take(&mut inst.pool, if p.copy() { fill } else { &item }) {
                Some(if p.copy() {
                    format!("no filler is left for a new copy of '{item}'")
                } else {
                    format!("no copy of '{item}' is left in the shuffle")
                })
            } else {
                None
            };
            if let Some(why) = why {
                if p.strict() {
                    return Err(format!(
                        "settings.placement: `place` line {n} cannot be kept: {why}\n  help: add `if_possible` to let the seed drop it"
                    ));
                }
                dropped = Some(why);
                break 'items;
            }
            let hi = i64::try_from(free.len()).unwrap_or(i64::MAX) - 1;
            let i = p.rng.between(0, hi).and_then(|i| usize::try_from(i).ok()).unwrap_or(0);
            let spot = free[i].clone();
            inst.locked.insert(spot.clone(), item.clone());
            at.push(json!([item, spot]));
        }
    }
    let mut out = json!({"line": n, "applied": true, "placed": at});
    if let Some(why) = dropped {
        if let Some((pool, locked)) = before {
            (inst.pool, inst.locked) = (pool, locked);
        }
        out["placed"] = json!([]);
        out["dropped"] = json!(why);
    }
    Ok(out)
}
