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

/// How the two sides' items and checks are matched: by permanent id when both have a
/// `rando.lock`, else by key. Without a lock a build numbers ids in declaration order, so ids
/// of two builds say nothing about each other and would show false renames.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Match {
    /// Both sides had a `rando.lock`.
    Id,
    /// At least one side had none: renames show as a removal and an addition.
    Name {
        /// The base had no lock.
        base: bool,
        /// The world planned had no lock.
        now: bool,
    },
}

impl Match {
    /// From whether each side had a `rando.lock`.
    #[must_use]
    pub fn of(base_lock: bool, now_lock: bool) -> Self {
        if base_lock && now_lock {
            Self::Id
        } else {
            Self::Name { base: !base_lock, now: !now_lock }
        }
    }
}

/// An item or check as `plan` matches it: its kind and its id (as text) or its key.
type Ident = (&'static str, String);

/// What `plan` reads off one build.
struct Side {
    /// Each item and check: its identity to its key and id.
    rows: BTreeMap<Ident, (String, i64)>,
    /// Checks unreached with every item held, by identity, or why it could not say.
    unreached: Result<BTreeSet<Ident>, String>,
    /// The deepest sphere of seed 1, or why the seed did not fill.
    depth: Result<u64, String>,
}

fn side(b: &Built, by_id: bool) -> Side {
    let mut rows = BTreeMap::new();
    let mut check_ident = HashMap::new();
    for (kind, list) in [("item", "items"), ("check", "locations")] {
        for row in b.manifest[list].as_array().into_iter().flatten() {
            if let (Some(id), Some(key)) = (row["id"].as_i64(), row["key"].as_str()) {
                let ident = (kind, if by_id { id.to_string() } else { key.to_owned() });
                if kind == "check" {
                    check_ident.insert(key.to_owned(), ident.clone());
                }
                rows.insert(ident, (key.to_owned(), id));
            }
        }
    }
    let unreached = b.default_instance().and_then(|inst| {
        let w = data_fill::World::load(&b.manifest)?;
        let list = Unreached::unshuffled(&w, &inst)?.checks;
        Ok(list.iter().filter_map(|k| check_ident.get(k).cloned()).collect())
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
    Side { rows, unreached, depth }
}

/// A world change: `base` against `now`, matched as `m` says, as JSON (`--json` prints it;
/// [`world_text`] reads it).
#[must_use]
pub fn world(base: &Built, now: &Built, m: Match) -> Value {
    let by_id = m == Match::Id;
    let (a, b) = (side(base, by_id), side(now, by_id));
    let row = |kind: &str, (key, id): &(String, i64)| json!({"kind": kind, "id": id, "key": key});
    let mut added = Vec::new();
    let mut removed = Vec::new();
    let mut renamed = Vec::new();
    for (k, now_row) in &b.rows {
        match a.rows.get(k) {
            None => added.push(row(k.0, now_row)),
            Some(old) if old.0 != now_row.0 => {
                renamed.push(json!({"kind": k.0, "id": now_row.1, "from": old.0, "to": now_row.0}))
            }
            Some(_) => {}
        }
    }
    for (k, old) in &a.rows {
        if !b.rows.contains_key(k) {
            removed.push(row(k.0, old));
        }
    }
    let reach = match (&a.unreached, &b.unreached) {
        // A check is named by its key in the world planned; one only in the base is gone.
        (Ok(x), Ok(y)) => {
            let keys = |set: Vec<&Ident>| -> Vec<&str> {
                let mut v: Vec<&str> =
                    set.into_iter().filter_map(|i| b.rows.get(i)).map(|r| r.0.as_str()).collect();
                v.sort_unstable();
                v
            };
            json!({
                "newly_unreachable": keys(y.difference(x).collect()),
                "newly_reachable": keys(x.difference(y).collect()),
            })
        }
        (Err(e), _) => json!({"error": format!("base: {e}")}),
        (_, Err(e)) => json!({"error": e}),
    };
    let depth = |d: &Result<u64, String>| match d {
        Ok(n) => json!(n),
        Err(e) => json!({"error": e}),
    };
    let matched = match m {
        Match::Id => json!({"by": "id"}),
        Match::Name { base, now } => json!({"by": "name", "no_lock": {"base": base, "now": now}}),
    };
    json!({
        "world": now.manifest["game"],
        "match": matched,
        "added": added,
        "removed": removed,
        "renamed": renamed,
        "reach": reach,
        "spheres": {"seed": SEED, "before": depth(&a.depth), "after": depth(&b.depth)},
    })
}

/// Whether [`world`]'s JSON shows no change at all.
fn unchanged(v: &Value) -> bool {
    let empty = |x: &Value| x.as_array().is_some_and(Vec::is_empty);
    ["added", "removed", "renamed"].iter().all(|k| empty(&v[*k]))
        && empty(&v["reach"]["newly_unreachable"])
        && empty(&v["reach"]["newly_reachable"])
        && v["spheres"]["before"].is_u64()
        && v["spheres"]["before"] == v["spheres"]["after"]
}

/// [`world`]'s JSON for people.
#[must_use]
pub fn world_text(v: &Value, base: &str) -> String {
    let s = |v: &Value| v.as_str().map_or_else(|| v.to_string(), str::to_owned);
    let mut out = format!("plan for {} against {base}\n", s(&v["world"]));
    let nl = &v["match"]["no_lock"];
    if !nl.is_null() {
        let which = match (nl["base"] == true, nl["now"] == true) {
            (true, true) => "neither side has",
            (true, false) => "the base has no",
            _ => "the world planned has no",
        };
        out.push_str(&format!(
            "{which} rando.lock, so items and checks are matched by name: a rename shows as a removal and an addition\n"
        ));
    }
    if unchanged(v) {
        out.push_str("no differences\n");
        return out;
    }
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
