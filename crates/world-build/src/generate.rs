//! `rando generate`: a built world filled into a seed by the engine's own room fill
//! (`data_fill::seed::generate_on`) and written with the engine's seed writer
//! (`data_fill::seed::encode_on`), plus a spoiler log read back from the seed bundle. Nothing
//! here places an item: this module only asks the engine and reports what it did.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::time::{Duration, Instant};

use data_fill::FillError;
use data_fill::prepared::{self, Prepared, SEED_MAX_BYTES};
use data_fill::seed::{FillReport, GenerateError, Player, encode_on, generate_on};
use rando_settings::canon::Settled;
use rando_settings::schema::Schema;
use seed_bundle::SeedBundle;
use serde_json::{Value, json};

use crate::Built;

/// What a seed's players are filled with.
#[derive(Debug, Clone, Copy)]
pub enum Ask<'a> {
    /// The same option values for every player (the rest at their defaults).
    Options(&'a HashMap<String, i64>),
    /// A settings file (design doc 20), settled against the world's schema and rolled per
    /// seat from the seed: player `k` is seat `k`, or `seat` in a room of one.
    Settings {
        /// The file, layered with its presets.
        settled: &'a Settled,
        /// The world's settings schema.
        schema: &'a Schema,
        /// The seat of a room of one; 1 when not given.
        seat: Option<u32>,
        /// The caps: `settings_max_soft_retries` bounds the extra fills.
        limits: &'a rando_limits::Limits,
    },
}

/// The soft lines left out of a try, by `(seat, line)`, each with the reason the spoiler gives.
type LeftOut = BTreeMap<(usize, usize), &'static str>;

/// One try at a room, filled or not: `B` is what a fill gives (a stand-in in tests).
struct Tried<B = (SeedBundle, FillReport)> {
    list: Vec<Player>,
    /// Per seat: the spoiler record and the seat's `slot_data`.
    seats: Vec<(Value, Value)>,
    /// `(seat, line)` of each `if_possible` line that placed something, in order.
    soft: Vec<(usize, usize)>,
    /// `(seat, line)` of each strict `place` line that placed something.
    hard: Vec<(usize, usize)>,
    result: Result<B, GenerateError>,
}

impl<'a> From<&'a HashMap<String, i64>> for Ask<'a> {
    fn from(o: &'a HashMap<String, i64>) -> Self {
        Ask::Options(o)
    }
}

/// A built world, prepared once for the engine: what every seed of it starts from.
pub struct Generator<'b> {
    built: &'b Built,
    prepared: Prepared,
    /// Location key to the region that holds it.
    regions: HashMap<String, String>,
}

/// One filled seed.
#[derive(Debug, Clone)]
pub struct Seed {
    /// The seed's random stream, which reproduces it.
    pub seed: u64,
    /// The seed's name (`<game>-<seed>`), also its file name.
    pub name: String,
    /// The seed file (v2) a room runs on.
    pub file: Vec<u8>,
    /// The spoiler log as data: `spoiler_text` writes it for people.
    pub spoiler: Value,
    /// How the fill went.
    pub report: FillReport,
}

impl<'b> Generator<'b> {
    /// Prepare `built` for filling (compile it into the engine's stored form).
    ///
    /// # Errors
    /// What the engine refuses in the manifest.
    pub fn new(built: &'b Built) -> Result<Self, String> {
        let (file, _) = prepared::build(&built.manifest)?;
        let prepared = Prepared::open(&file)?;
        let mut regions = HashMap::new();
        for r in built.manifest["regions"].as_array().into_iter().flatten() {
            for c in r["checks"].as_array().into_iter().flatten() {
                if let (Some(l), Some(k)) = (c["loc"].as_str(), r["key"].as_str()) {
                    regions.insert(l.to_owned(), k.to_owned());
                }
            }
        }
        Ok(Self { built, prepared, regions })
    }

    /// The world's key: the prepared world's game is its name on the wire, which `compat.game`
    /// may set to any text, so seed and file names use the key.
    fn key(&self) -> &str {
        self.built.manifest["game"].as_str().unwrap_or_default()
    }

    /// Fill a room of `players` copies of the world, asked for by option values or a
    /// settings file ([`Ask`]), at random stream `seed`. The same arguments always give the
    /// same seed and spoiler.
    ///
    /// # Errors
    /// A bad instance, a settings file the engine cannot follow yet, or a seed the engine
    /// cannot make, said for an author ([`explain`]).
    pub fn run<'a>(
        &self,
        ask: impl Into<Ask<'a>>,
        players: u32,
        seed: u64,
    ) -> Result<Seed, String> {
        // Before any copy is made: a room has at most `ROOM_MAX_PLAYERS`, and a seed number
        // stays within what a JSON spoiler holds exactly.
        if players == 0
            || usize::try_from(players).is_ok_and(|n| n > rando_limits::ROOM_MAX_PLAYERS)
        {
            return Err(format!("a room has 1 to {} players", rando_limits::ROOM_MAX_PLAYERS));
        }
        if seed > rando_limits::SEED_NUMBER_MAX {
            return Err(format!("a seed is a number from 0 to {}", rando_limits::SEED_NUMBER_MAX));
        }
        let name = format!("{}-{seed}", self.key());
        let ask = ask.into();
        let options = if let Ask::Options(o) = ask { Some(o) } else { None };
        let none = LeftOut::new();
        let first = self.attempt(ask, players, seed, &name, &none)?;
        let budget = match ask {
            Ask::Settings { limits, .. } => Some(limits.settings_max_soft_retries),
            Ask::Options(_) => None,
        };
        let done = soft_search(first, budget, &mut |out: &LeftOut| {
            self.attempt(ask, players, seed, &name, out)
        })?;
        let Tried { list: players, seats, result, .. } = done;
        let Ok((mut bundle, report)) = result else {
            return Err("a seed search ended without a seed".into());
        };
        // Only what each seat's game needs goes into the bundle: `slot_data` reaches the client
        // and other players, so draws, rule results and placements stay in the spoiler (doc 20
        // section 2.10, "Where the results go").
        for (slot, (_, client)) in bundle.slots.iter_mut().zip(&seats) {
            slot.slot_data["settings"] = client.clone();
        }
        let mut spoiler = self.spoiler(&bundle, options, seed, &report);
        if !seats.is_empty() {
            let by_player: BTreeMap<&str, &Value> =
                players.iter().map(|p| p.name.as_str()).zip(seats.iter().map(|s| &s.0)).collect();
            spoiler["settings"] = json!(by_player);
        }
        let file = encode_on(&self.prepared, &mut bundle, SEED_MAX_BYTES)?;
        Ok(Seed { seed, name, file, spoiler, report })
    }

    /// One try at a room: every seat rolled and made, `left_out` (per seat, soft line to the
    /// reason) left out, then the fill.
    ///
    /// # Errors
    /// What fails before the fill: a roll, or a seat the engine cannot follow.
    fn attempt(
        &self,
        ask: Ask<'_>,
        players: u32,
        seed: u64,
        name: &str,
        left_out: &LeftOut,
    ) -> Result<Tried, String> {
        let name_of = |k: u32| format!("P{k}");
        let (mut list, mut seats, mut soft, mut hard) =
            (Vec::new(), Vec::new(), Vec::new(), Vec::new());
        match ask {
            Ask::Options(options) => {
                let instance = self.built.instance(options)?;
                list = (1..=players)
                    .map(|k| Player { name: name_of(k), instance: instance.clone() })
                    .collect();
            }
            Ask::Settings { settled, schema, seat, .. } => {
                for k in 1..=players {
                    let i = list.len();
                    let at = if players == 1 { seat.unwrap_or(1) } else { k };
                    let mine: BTreeMap<usize, &str> = left_out
                        .iter()
                        .filter(|((s, _), _)| *s == i)
                        .map(|((_, n), why)| (*n, *why))
                        .collect();
                    let mut rolled = rando_settings::roll::roll(&settled.json, schema, seed, at)?;
                    let s = crate::settings::seat(self.built, schema, &mut rolled, &mine)?;
                    soft.extend(s.soft.iter().map(|n| (i, *n)));
                    hard.extend(s.hard.iter().map(|n| (i, *n)));
                    list.push(Player { name: name_of(k), instance: s.instance });
                    seats.push((s.record, s.client));
                }
            }
        }
        let result = generate_on(&self.prepared, name, &list, seed);
        Ok(Tried { list, seats, soft, hard, result })
    }

    /// The spoiler log of a filled `bundle`, as data.
    fn spoiler(
        &self,
        bundle: &SeedBundle,
        options: Option<&HashMap<String, i64>>,
        seed: u64,
        r: &FillReport,
    ) -> Value {
        let data = &self.prepared.data();
        let flip = |m: &BTreeMap<String, i64>| {
            m.iter().map(|(k, v)| (*v, k.clone())).collect::<HashMap<i64, String>>()
        };
        let (items, locs) = (flip(&data.item_name_to_id), flip(&data.location_name_to_id));
        let class = |f: u8| match f {
            f if f & 1 != 0 => "progression",
            f if f & 2 != 0 => "useful",
            f if f & 4 != 0 => "trap",
            _ => "filler",
        };
        let mut placements = Vec::new();
        for s in &bundle.slots {
            for p in &s.locations {
                let location =
                    locs.get(&p.location).cloned().unwrap_or_else(|| p.location.to_string());
                placements.push(json!({
                    "player": s.name,
                    "region": self.regions.get(&location).cloned().unwrap_or_default(),
                    "location": location,
                    "item": items.get(&p.item).cloned().unwrap_or_else(|| p.item.to_string()),
                    "receiver": bundle.slot(p.receiver).map_or_else(String::new, |x| x.name.clone()),
                    "class": class(p.flags),
                    "sphere": p.sphere,
                }));
            }
        }
        let shuffles: BTreeMap<&str, &Value> = bundle
            .slots
            .iter()
            .filter(|s| !s.slot_data["shuffles"].is_null())
            .map(|s| (s.name.as_str(), &s.slot_data["shuffles"]))
            .collect();
        // From a settings file each seat has options of its own, shown under `settings`.
        let options: Option<BTreeMap<String, String>> =
            options.map(|o| self.built.option_texts(o).into_iter().collect());
        let mut out = json!({
            "seed": seed,
            "name": bundle.seed_name,
            "world": self.key(),
            "players": bundle.slots.len(),
            "options": options,
            "placements": null,
            "shuffles": shuffles,
            "fill": {
                "attempts": r.attempts,
                "restarts": r.attempts.saturating_sub(1),
                "rounds_divided": r.divided,
                "items_moved": r.swaps,
                "tight_players": r.tight_players,
                // In thousandths, as the engine counts it: canonical JSON holds integers only.
                "lowest_early_capacity_milli": (r.capacity_milli != u32::MAX).then_some(r.capacity_milli),
            },
        });
        // Moved in, not interpolated: `json!` serializes an interpolated value by reference,
        // a deep copy of the spoiler's largest array.
        out["placements"] = Value::Array(placements);
        if options.is_none() {
            out.as_object_mut().map(|o| o.remove("options"));
        }
        out
    }
}

/// A try that failed with its `if_possible` lines (doc 20 section 2.11), searched again. Only a
/// fill that reports the seed cannot be finished ([`GenerateError::cannot_finish`]) is searched,
/// and only for a settings file (`budget` is its `settings_max_soft_retries`) with soft lines
/// that placed something; any other error fails at once. The search: one fill with every soft
/// line left out (when that fails too, the strict lines or the world are at fault, and it is an
/// error naming them), then each soft line added back in line order, kept when the seed still
/// finishes. At most `budget` extra fills; past them the soft lines left are dropped as over
/// the budget. `fill` makes one try with the given lines left out.
///
/// # Errors
/// The first error when it is not searched; the seed cannot be finished without its soft lines
/// either; the budget allows no try; or a try fails for another reason.
fn soft_search<B>(
    first: Tried<B>,
    budget: Option<usize>,
    fill: &mut dyn FnMut(&LeftOut) -> Result<Tried<B>, String>,
) -> Result<Tried<B>, String> {
    use crate::settings::{BUDGET, SEARCHING, UNFINISHABLE};
    let e = match first.result {
        Ok(b) => return Ok(Tried { result: Ok(b), ..first }),
        Err(e) => e,
    };
    let soft = first.soft.clone();
    let Some(budget) = budget.filter(|_| e.cannot_finish() && !soft.is_empty()) else {
        return Err(explain(e, &first.list));
    };
    let many = |n: usize| if n == 1 { "" } else { "s" };
    if budget == 0 {
        return Err(format!(
            "{}\n  note: it was not tried without its {} `if_possible` placement{}: the retry budget (settings_max_soft_retries) is 0",
            explain(e, &first.list),
            soft.len(),
            many(soft.len())
        ));
    }
    let all_out: LeftOut = soft.iter().map(|x| (*x, SEARCHING)).collect();
    let mut best = fill(&all_out)?;
    let mut used = 1;
    if let Err(e) = best.result {
        let strict: Vec<String> =
            best.hard.iter().map(|(k, n)| format!("P{} line {n}", k + 1)).collect();
        let blame = if strict.is_empty() {
            "it has no strict `place` lines, so the rest of the file or the world leaves it unfinishable".to_owned()
        } else {
            format!("the strict `place` lines: {}", strict.join(", "))
        };
        return Err(format!(
            "{}\n  note: it cannot be finished without its {} `if_possible` placement{} either; {blame}",
            explain(e, &best.list),
            soft.len(),
            many(soft.len())
        ));
    }
    let (mut kept, mut why) = (BTreeSet::new(), BTreeMap::new());
    for line in &soft {
        if used >= budget {
            why.insert(*line, BUDGET);
            continue;
        }
        used += 1;
        let out: LeftOut = soft
            .iter()
            .filter(|x| *x != line && !kept.contains(*x))
            .map(|x| (*x, SEARCHING))
            .collect();
        let t = fill(&out)?;
        if t.result.is_ok() {
            kept.insert(*line);
            best = t;
            continue;
        }
        if let Err(e) = t.result
            && !e.cannot_finish()
        {
            return Err(explain(e, &t.list));
        }
        // shortcut: a fill that sticks by bad luck (`FillError::Stuck` after the engine's own
        // restarts) is blamed on the line just added back, so a line the seed could finish with
        // can be dropped as unfinishable. Deterministic and bounded; when the server makes seeds
        // from players' files, retry that add-back on another fill stream before dropping it.
        why.insert(*line, UNFINISHABLE);
    }
    // The seed kept was made with every line not kept left out; say why each was.
    for ((k, n), reason) in why {
        if let Some(p) =
            best.seats.get_mut(k).and_then(|s| s.0.pointer_mut(&format!("/place/{}", n - 1)))
        {
            p["dropped"] = json!(reason);
        }
    }
    Ok(best)
}

/// A seed the engine could not make, said for an author: what went wrong, and what to try.
/// `players` names whose item or goal it was when the room holds more than one.
#[must_use]
pub fn explain(e: GenerateError, players: &[Player]) -> String {
    let whose = |p: usize| match players.get(p) {
        Some(x) if players.len() > 1 => format!("{}'s ", x.name),
        _ => String::new(),
    };
    match e {
        GenerateError::Fill(FillError::Stuck { item, player, attempts }) => format!(
            "the fill could not place {}item `{item}` after {attempts} attempts: no reachable location was left for it\n  help: give `{item}` more places it can go early (checks with looser rules, or fewer items that need the same places), or lower its count",
            whose(player)
        ),
        GenerateError::Fill(FillError::Count { items, locations }) => format!(
            "{items} items to place and {locations} free checks\n  help: the two must match; `rando check` names the settings"
        ),
        GenerateError::Unbeatable { player } => format!(
            "the filled world leaves {}goal unreachable\n  help: the goal needs something the world never gives; check the goal's rule and that every item it needs is in the pool",
            if players.len() > 1 { whose(player) } else { "the ".to_owned() }
        ),
        GenerateError::Unfinishable(m) => format!("the seed cannot be finished: {m}"),
        GenerateError::Fill(FillError::Instance(m)) | GenerateError::Message(m) => m,
        GenerateError::Fill(e @ FillError::Unsound(_)) => e.into(),
        GenerateError::Fill(FillError::Unstaged(what)) => {
            format!("the engine did not stage the world's shuffles: {what}")
        }
    }
}

/// The spoiler log for people: options, every placement by region and by item, the play order
/// (progression items by sphere), shuffle results, and how the fill went.
#[must_use]
pub fn spoiler_text(s: &Value) -> String {
    let mut out = String::new();
    let line = |out: &mut String, t: String| {
        out.push_str(&t);
        out.push('\n');
    };
    line(&mut out, format!("Seed {} ({})", s["seed"], s["name"].as_str().unwrap_or("")));
    line(
        &mut out,
        format!("World: {}, players: {}", s["world"].as_str().unwrap_or(""), s["players"]),
    );
    // From a settings file, each seat's options are under "Drawn for you".
    if let Some(o) = s["options"].as_object() {
        line(&mut out, "\nOptions".into());
        for (k, v) in o {
            line(&mut out, format!("  {k}: {}", v.as_str().unwrap_or("")));
        }
    }
    let all: Vec<&Value> = s["placements"].as_array().into_iter().flatten().collect();
    let str_of = |p: &Value, k: &str| p[k].as_str().unwrap_or("").to_owned();
    let multi = s["players"].as_u64().unwrap_or(1) > 1;
    let at = |p: &Value| {
        if multi {
            format!("{}: {}", str_of(p, "player"), str_of(p, "location"))
        } else {
            str_of(p, "location")
        }
    };
    let got = |p: &Value| {
        if multi {
            format!("{} for {}", str_of(p, "item"), str_of(p, "receiver"))
        } else {
            str_of(p, "item")
        }
    };
    // Players in room order (P2 before P10), from the order the placements are listed in.
    let mut order: HashMap<&str, usize> = HashMap::new();
    for p in &all {
        let n = order.len();
        order.entry(p["player"].as_str().unwrap_or("")).or_insert(n);
    }
    let rank = |name: &str| order.get(name).copied().unwrap_or(order.len());
    let mut by_region: BTreeMap<(usize, String, String), Vec<&Value>> = BTreeMap::new();
    let mut by_item: BTreeMap<String, Vec<&Value>> = BTreeMap::new();
    let mut spheres: BTreeMap<u64, Vec<&Value>> = BTreeMap::new();
    for p in &all {
        let player = str_of(p, "player");
        by_region.entry((rank(&player), player, str_of(p, "region"))).or_default().push(p);
        by_item.entry(str_of(p, "item")).or_default().push(p);
        if p["class"] == "progression" {
            spheres.entry(p["sphere"].as_u64().unwrap_or(u64::MAX)).or_default().push(p);
        }
    }
    line(&mut out, format!("\nPlacements by region ({})", all.len()));
    for ((_, player, region), ps) in &by_region {
        line(&mut out, if multi { format!("  {player} {region}") } else { format!("  {region}") });
        for p in ps {
            line(&mut out, format!("    {}: {}", str_of(p, "location"), got(p)));
        }
    }
    line(&mut out, "\nPlacements by item".into());
    for (item, ps) in &by_item {
        let places: Vec<String> = ps.iter().map(|p| at(p)).collect();
        line(&mut out, format!("  {item} ({}): {}", ps.len(), places.join(", ")));
    }
    line(
        &mut out,
        "\nPlay order (progression items, by the sphere their location is first reachable in)"
            .into(),
    );
    for (k, ps) in &spheres {
        let label = if *k == u64::MAX { "?".to_owned() } else { k.to_string() };
        let list: Vec<String> = ps.iter().map(|p| format!("{} at {}", got(p), at(p))).collect();
        line(&mut out, format!("  sphere {label}: {}", list.join(", ")));
    }
    if let Some(sh) = s["shuffles"].as_object().filter(|m| !m.is_empty()) {
        line(&mut out, "\nShuffle results".into());
        // Per player, each shuffle by name: its slots and what each got, in key order.
        let pad = if multi { "    " } else { "  " };
        let mut sh: Vec<(&String, &Value)> = sh.iter().collect();
        sh.sort_by_key(|(player, _)| rank(player));
        for (player, tables) in sh {
            if multi {
                line(&mut out, format!("  {player}"));
            }
            for (name, table) in tables.as_object().into_iter().flatten() {
                line(&mut out, format!("{pad}{name}"));
                for (slot, got) in table.as_object().into_iter().flatten() {
                    let got = got.as_str().map_or_else(|| got.to_string(), str::to_owned);
                    line(&mut out, format!("{pad}  {slot} -> {got}"));
                }
            }
        }
    }
    if let Some(set) = s["settings"].as_object().filter(|m| !m.is_empty()) {
        line(
            &mut out,
            "\nDrawn for you (settings file: options, draws, rules and placements)".into(),
        );
        let pad = if multi { "    " } else { "  " };
        let mut set: Vec<(&String, &Value)> = set.iter().collect();
        set.sort_by_key(|(player, _)| rank(player));
        let shown = |v: &Value| v.as_str().map_or_else(|| v.to_string(), str::to_owned);
        for (player, r) in set {
            if multi {
                line(&mut out, format!("  {player} (seat {})", r["seat"]));
            }
            for (k, v) in r["options"].as_object().into_iter().flatten() {
                line(&mut out, format!("{pad}{k}: {}", shown(v)));
            }
            for (k, v) in r["drawn"].as_object().into_iter().flatten() {
                line(&mut out, format!("{pad}drawn: {k} = {}", shown(v)));
            }
            for (i, b) in r["rules"].as_array().into_iter().flatten().enumerate() {
                let done = if b["applied"] == true { "applied" } else { "did not apply" };
                line(&mut out, format!("{pad}rule {}: {done}", i + 1));
            }
            for p in r["place"].as_array().into_iter().flatten() {
                let n = &p["line"];
                if p["applied"] != true {
                    line(&mut out, format!("{pad}place {n}: did not apply (its chance)"));
                }
                for x in p["placed"].as_array().into_iter().flatten() {
                    line(&mut out, format!("{pad}place {n}: {} at {}", shown(&x[0]), shown(&x[1])));
                }
                if let Some(why) = p["dropped"].as_str() {
                    line(&mut out, format!("{pad}place {n}: dropped, {why}"));
                }
            }
        }
    }
    let f = &s["fill"];
    line(&mut out, "\nFill".into());
    line(&mut out, format!("  attempts: {} (restarts {})", f["attempts"], f["restarts"]));
    line(
        &mut out,
        format!("  rounds divided: {}, items moved: {}", f["rounds_divided"], f["items_moved"]),
    );
    if f["tight_players"].as_u64().unwrap_or(0) > 0 {
        line(
            &mut out,
            format!(
                "  warning: {} players' worlds have less room early on than progression to place (lowest early capacity {}); the fill leaned on repairs",
                f["tight_players"],
                f["lowest_early_capacity_milli"]
                    .as_u64()
                    .map_or_else(|| "unknown".to_owned(), data_fill::seed::thousandths)
            ),
        );
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A try with soft lines `soft` that failed with `e`, as a stand-in for a fill.
    fn tried(soft: &[(usize, usize)], result: Result<(), GenerateError>) -> Tried<()> {
        Tried { list: Vec::new(), seats: Vec::new(), soft: soft.to_vec(), hard: Vec::new(), result }
    }

    /// Only a seed that cannot be finished is searched without its soft lines: any other first
    /// error fails at once, with no extra fill.
    #[test]
    fn another_first_error_fails_at_once() {
        let mut calls = 0;
        let e = soft_search(
            tried(&[(0, 1)], Err(GenerateError::Message("bad".into()))),
            Some(8),
            &mut |_| {
                calls += 1;
                Ok(tried(&[], Ok(())))
            },
        )
        .map(|_| ())
        .unwrap_err();
        assert_eq!((e.as_str(), calls), ("bad", 0));
        // A seed that cannot be finished is searched: one fill without the soft line.
        let mut calls = 0;
        let r = soft_search(
            tried(&[(0, 1)], Err(GenerateError::Unbeatable { player: 0 })),
            Some(8),
            &mut |_| {
                calls += 1;
                Ok(tried(&[], Ok(())))
            },
        );
        assert!(r.is_ok());
        assert_eq!(calls, 2);
    }

    /// An add-back that fails for another reason fails the seed at once: it is not taken for
    /// the line's fault, and no later line is tried.
    #[test]
    fn another_error_while_adding_back_fails_at_once() {
        let mut calls = 0;
        let e = soft_search(
            tried(&[(0, 1), (0, 2)], Err(GenerateError::Unbeatable { player: 0 })),
            Some(8),
            &mut |out| {
                calls += 1;
                Ok(tried(
                    &[],
                    if out.len() == 2 {
                        Ok(())
                    } else {
                        Err(GenerateError::Message("other".into()))
                    },
                ))
            },
        )
        .map(|_| ())
        .unwrap_err();
        assert_eq!((e.as_str(), calls), ("other", 2));
    }

    /// Every engine refusal reads as words, never as a type's debug form.
    #[test]
    fn engine_refusals_read_as_words() {
        let one = |e| explain(e, &[]);
        assert_eq!(
            one(GenerateError::Fill(FillError::Instance("no item `x`".into()))),
            "no item `x`"
        );
        assert_eq!(one(GenerateError::Message("bad".into())), "bad");
        let u = one(GenerateError::Fill(FillError::Unstaged("shuffles")));
        assert!(u.starts_with("the engine did not stage") && !u.contains("Unstaged"), "{u}");
        let c = one(GenerateError::Fill(FillError::Count { items: 3, locations: 2 }));
        assert!(c.starts_with("3 items to place and 2 free checks"), "{c}");
        assert!(one(GenerateError::Unbeatable { player: 0 }).contains("the goal unreachable"));
        let f = one(GenerateError::Unfinishable("check `x` is not reached".into()));
        assert_eq!(f, "the seed cannot be finished: check `x` is not reached");
    }
}

/// How `rando generate --check-seeds` went over a run of seeds.
#[derive(Debug, Clone, Default)]
pub struct SeedCheck {
    /// Seeds tried.
    pub tried: u64,
    /// Seeds that filled.
    pub filled: u64,
    /// Fill attempts over every filled seed (restarts are attempts past 1 each).
    pub attempts: u64,
    /// Restarts over every filled seed.
    pub restarts: u64,
    /// Fill time of each seed tried.
    pub times: Vec<Duration>,
    /// The first seed that failed, and its error.
    pub first_failure: Option<(u64, String)>,
}

impl Generator<'_> {
    /// Fill seeds `from` to `from + count - 1` and count what happened.
    ///
    /// # Errors
    /// No seeds, or a range that goes past the largest seed number.
    pub fn check_seeds<'a>(
        &self,
        ask: impl Into<Ask<'a>>,
        players: u32,
        from: u64,
        count: u64,
    ) -> Result<SeedCheck, String> {
        let ask = ask.into();
        let after = count.checked_sub(1).ok_or("checking seeds takes at least 1 seed")?;
        let last = from
            .checked_add(after)
            .filter(|l| *l <= rando_limits::SEED_NUMBER_MAX)
            .ok_or_else(|| {
                format!(
                    "{count} seeds from {from} go past the largest seed number, {}",
                    rando_limits::SEED_NUMBER_MAX
                )
            })?;
        let mut c = SeedCheck::default();
        for seed in from..=last {
            let t = Instant::now();
            let r = self.run(ask, players, seed);
            c.times.push(t.elapsed());
            c.tried += 1;
            match r {
                Ok(s) => {
                    c.filled += 1;
                    c.attempts += u64::from(s.report.attempts);
                    c.restarts += u64::from(s.report.attempts.saturating_sub(1));
                }
                Err(e) => {
                    c.first_failure.get_or_insert((seed, e));
                }
            }
        }
        Ok(c)
    }
}
