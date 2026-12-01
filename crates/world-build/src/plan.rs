//! `rando plan` (design doc 24 of the docs repo): what a change would do, before it is
//! applied. Nothing here writes a file. A world change is two builds compared: items and checks
//! by their permanent id (a `was` rename keeps its id, so it shows as a rename), the checks the
//! engine's whole-world reach leaves unreached at default options with every item held
//! (`data_fill::shuffle::Unreached`, the check generation runs), and the deepest sphere of
//! seed 1, one player, default options (the generator's own fill). A settings file is rolled
//! for one player of one seed and its instance counted.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use data_fill::shuffle::Unreached;
use serde_json::{Value, json};

use crate::Built;
use crate::generate::Generator;

/// The seed and room `plan` fills to measure sphere depth.
const SEED: u64 = 1;

/// What `plan` reads off one build.
struct Side {
    /// Kind (`item`, `check`) and id to key.
    ids: BTreeMap<(&'static str, i64), String>,
    /// Checks unreached with every item held, or why it could not say.
    unreached: Result<BTreeSet<String>, String>,
    /// The deepest sphere of seed 1, or why the seed did not fill.
    depth: Result<u64, String>,
}

fn side(b: &Built) -> Side {
    let mut ids = BTreeMap::new();
    for (kind, list) in [("item", "items"), ("check", "locations")] {
        for row in b.manifest[list].as_array().into_iter().flatten() {
            if let (Some(id), Some(key)) = (row["id"].as_i64(), row["key"].as_str()) {
                ids.insert((kind, id), key.to_owned());
            }
        }
    }
    let unreached = b.default_instance().and_then(|inst| {
        let w = data_fill::World::load(&b.manifest)?;
        Ok(Unreached::unshuffled(&w, &inst)?.checks.into_iter().collect())
    });
    let depth = Generator::new(b).and_then(|g| g.run(&HashMap::new(), 1, SEED)).map(|s| {
        s.spoiler["placements"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|p| p["sphere"].as_u64())
            .max()
            .unwrap_or(0)
    });
    Side { ids, unreached, depth }
}

/// A world change: `base` against `now`, as JSON (`--json` prints it; [`world_text`] reads it).
#[must_use]
pub fn world(base: &Built, now: &Built) -> Value {
    let (a, b) = (side(base), side(now));
    let row = |(kind, id): &(&str, i64), key: &str| json!({"kind": kind, "id": id, "key": key});
    let mut added = Vec::new();
    let mut removed = Vec::new();
    let mut renamed = Vec::new();
    for (k, key) in &b.ids {
        match a.ids.get(k) {
            None => added.push(row(k, key)),
            Some(old) if old != key => {
                renamed.push(json!({"kind": k.0, "id": k.1, "from": old, "to": key}));
            }
            Some(_) => {}
        }
    }
    for (k, key) in &a.ids {
        if !b.ids.contains_key(k) {
            removed.push(row(k, key));
        }
    }
    let reach = match (&a.unreached, &b.unreached) {
        (Ok(x), Ok(y)) => json!({
            "newly_unreachable": y.difference(x).collect::<Vec<_>>(),
            // A check removed is not newly reachable: it is gone.
            "newly_reachable": x.difference(y).filter(|c| b.ids.iter().any(|((k, _), v)| *k == "check" && v == *c)).collect::<Vec<_>>(),
        }),
        (Err(e), _) => json!({"error": format!("base: {e}")}),
        (_, Err(e)) => json!({"error": e}),
    };
    let depth = |d: &Result<u64, String>| match d {
        Ok(n) => json!(n),
        Err(e) => json!({"error": e}),
    };
    json!({
        "world": now.manifest["game"],
        "added": added,
        "removed": removed,
        "renamed": renamed,
        "reach": reach,
        "spheres": {"seed": SEED, "before": depth(&a.depth), "after": depth(&b.depth)},
    })
}

/// [`world`]'s JSON for people.
#[must_use]
pub fn world_text(v: &Value, base: &str) -> String {
    let s = |v: &Value| v.as_str().map_or_else(|| v.to_string(), str::to_owned);
    let mut out = format!("plan for {} against {base}\n", s(&v["world"]));
    let rows = |sign: &str, list: &Value, out: &mut String| {
        for r in list.as_array().into_iter().flatten() {
            out.push_str(&format!("{sign} {} {} (id {})\n", s(&r["kind"]), s(&r["key"]), r["id"]));
        }
    };
    rows("+", &v["added"], &mut out);
    rows("-", &v["removed"], &mut out);
    for r in v["renamed"].as_array().into_iter().flatten() {
        let (kind, from, to) = (s(&r["kind"]), s(&r["from"]), s(&r["to"]));
        out.push_str(&format!("~ {kind} {from} renamed {to} (id {})\n", r["id"]));
    }
    if v["added"].as_array().is_some_and(Vec::is_empty)
        && v["removed"].as_array().is_some_and(Vec::is_empty)
        && v["renamed"].as_array().is_some_and(Vec::is_empty)
    {
        out.push_str("no item or check added, removed or renamed\n");
    }
    out.push_str("reach at default options, every item held:\n");
    let r = &v["reach"];
    if r["error"].is_null() {
        for (label, key) in
            [("newly unreachable", "newly_unreachable"), ("newly reachable", "newly_reachable")]
        {
            let list: Vec<String> = r[key].as_array().into_iter().flatten().map(s).collect();
            let shown = if list.is_empty() { "none".to_owned() } else { list.join(", ") };
            out.push_str(&format!("  {label}: {shown}\n"));
        }
    } else {
        out.push_str(&format!("  not computed: {}\n", s(&r["error"])));
    }
    let d = |x: &Value| if x["error"].is_null() { x.to_string() } else { "no fill".to_owned() };
    let sp = &v["spheres"];
    out.push_str(&format!(
        "deepest sphere in seed {} at default options: {} -> {}\n",
        sp["seed"],
        d(&sp["before"]),
        d(&sp["after"])
    ));
    for (when, x) in [("before", &sp["before"]), ("after", &sp["after"])] {
        if !x["error"].is_null() {
            out.push_str(&format!("  {when}: {}\n", s(&x["error"])));
        }
    }
    out
}

/// A settings file's seat: the checks that exist out of the world's, and the pool by kind.
#[must_use]
pub fn settings(built: &Built, inst: &data_fill::Instance, seed: u64, player: u32) -> Value {
    let total = built.manifest["locations"].as_array().map_or(0, Vec::len);
    let mut pool: BTreeMap<&str, usize> =
        ["progression", "useful", "filler", "trap"].into_iter().map(|k| (k, 0)).collect();
    for i in &inst.pool {
        let class = inst.pool_class.get(i).map_or("filler", String::as_str);
        *pool.entry(class).or_default() += 1;
    }
    json!({
        "world": built.manifest["game"],
        "seed": seed,
        "player": player,
        "active_checks": inst.locations.len(),
        "checks": total,
        "pool": pool,
    })
}

/// [`settings`]' JSON for people.
#[must_use]
pub fn settings_text(v: &Value, file: &str) -> String {
    let pool: Vec<String> =
        v["pool"].as_object().into_iter().flatten().map(|(k, n)| format!("{k} {n}")).collect();
    format!(
        "plan for {file} on {}, seed {} player {}\nactive checks: {} of {}\nitem pool: {}\n",
        v["world"].as_str().unwrap_or_default(),
        v["seed"],
        v["player"],
        v["active_checks"],
        v["checks"],
        pool.join(", ")
    )
}
