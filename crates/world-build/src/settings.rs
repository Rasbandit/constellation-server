//! A rolled settings file made into one seat of a seed (design doc 20 section 16.1, step 8):
//! the world's own options as the engine's numbers, `start_with`, `no_important_at`, and the
//! `place` lines, applied to the seat's instance before the fill.
//!
//! What the engine does not read yet is refused by name with "not supported yet", never
//! dropped: every other common key at a value other than its default, `connect` (the engine
//! has no fixed exit links), `pin` (doc 17's `pin` is refused by the engine's shuffles) and
//! `early_places` or `later_places` (the engine does not expose its start sweep).

use std::collections::{BTreeSet, HashMap};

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
    /// What was drawn and placed, for the spoiler and the seed bundle ("Drawn for you").
    pub record: Value,
}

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

/// `rolled` made into a seat of `built`, whose settings schema is `s`.
///
/// # Errors
/// A setting the engine does not read yet, an option value the world refuses, or a strict
/// placement that cannot be kept (`settings.placement`).
pub fn seat(built: &Built, s: &Schema, rolled: &mut Rolled) -> Result<Seat, String> {
    let world: BTreeSet<&str> = built.model.options.iter().map(|o| o.key.as_str()).collect();
    let mut options = HashMap::new();
    for (k, v) in &rolled.options {
        if world.contains(k.as_str()) {
            options.insert(k.clone(), built.option_value(k, &text(v))?);
        } else if !READ.contains(&k.as_str()) && s.options.get(k).is_some_and(|o| o.default != *v) {
            return Err(not_yet(&format!("`{k}`, other than its default,")));
        }
    }
    let shown = rolled.json();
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
    let mut placed = Vec::new();
    for (n, p) in rolled.place.iter_mut().enumerate() {
        placed.push(place(&mut inst, p, n + 1, &exists, &excluded, &fill)?);
    }
    inst.pool.sort_unstable();
    let record = json!({
        "seat": rolled.seat,
        "hash": shown["hash"],
        "options": rolled.options,
        "drawn": rolled.drawn,
        "rules": shown["rules"],
        "place": placed,
    });
    Ok(Seat { options, instance: inst, record })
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
        out["dropped"] = json!(why);
    }
    Ok(out)
}
