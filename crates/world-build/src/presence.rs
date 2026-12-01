//! Which regions exist for each option setting, and the references a region `when` would
//! leave dangling. A region whose `when` is false does not exist that seed: its checks, events
//! and exits are gone (the lowering joins its condition to each). The build then tries every
//! setting of the options the region conditions read (the pool test's settings) and reports,
//! as errors with the setting named, what would make every such seed fail in the engine: a
//! region left with no way in, an event read where none of the regions that fire it exist,
//! and a `reach` of a region that is gone.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use serde_json::Value;

use crate::instance::{
    Ev, bounds, components, fits, option_indexes, options_read, setting_text, settings, values,
};
use crate::lower::truth;
use crate::model::Pos;
use crate::world::{Errs, OptM};

/// The world's map as the presence check reads it, all rules already lowered.
pub(crate) struct Map<'a> {
    pub start: &'a str,
    /// Each region: key, place, options-only condition.
    pub regions: Vec<(&'a str, Pos, Value)>,
    /// Each exit: from and to, rules aside.
    pub exits: Vec<(&'a str, &'a str)>,
    /// Each event and the regions that fire it.
    pub fired: HashMap<&'a str, Vec<&'a str>>,
    /// Each rule that may read an event or reach a region: its place, the region it is in
    /// (none for the goal), its own options-only condition, and the lowered rule.
    pub sites: Vec<(Pos, Option<&'a str>, Value, Value)>,
}

/// What a lowered rule reads that a region condition can remove: events and reached regions.
#[derive(Default, Clone)]
struct Reads {
    events: BTreeSet<String>,
    regions: BTreeSet<String>,
}

fn reads_of(v: &Value, defs: &BTreeMap<String, Value>, memo: &mut HashMap<String, Reads>) -> Reads {
    let mut out = Reads::default();
    let mut todo = vec![v];
    while let Some(v) = todo.pop() {
        match v {
            Value::Object(o) => {
                for (k, x) in o {
                    match (k.as_str(), x.as_str()) {
                        ("counter", Some(e)) => {
                            out.events.insert(e.to_owned());
                        }
                        ("reach", Some(r)) => {
                            out.regions.insert(r.strip_prefix("region:").unwrap_or(r).to_owned());
                        }
                        ("ref", Some(d)) => {
                            if !memo.contains_key(d) {
                                // A cycle is the lowering's error; an empty entry stops it here.
                                memo.insert(d.to_owned(), Reads::default());
                                let r = defs
                                    .get(d)
                                    .map(|b| reads_of(b, defs, memo))
                                    .unwrap_or_default();
                                memo.insert(d.to_owned(), r);
                            }
                            let r = &memo[d];
                            out.events.extend(r.events.iter().cloned());
                            out.regions.extend(r.regions.iter().cloned());
                        }
                        _ => todo.push(x),
                    }
                }
            }
            Value::Array(a) => todo.extend(a),
            _ => {}
        }
    }
    out
}

/// Report what a region `when` leaves dangling, for every setting of the options it reads.
pub(crate) fn check(
    m: &Map<'_>,
    options: &[OptM],
    defs: &BTreeMap<String, Value>,
    errs: &mut Errs,
) {
    if m.regions.iter().all(|r| r.2 == truth()) {
        return;
    }
    let (all, partly) = exact(m, options, defs).map_or_else(
        || settings(options, &options_read(m.regions.iter().map(|r| &r.2).collect(), defs)),
        |all| (all, false),
    );
    if partly {
        // A warning, not a note: generation does not refuse such a seed (not verified that
        // it fails), so `pack` must not take a world this check could not cover.
        errs.warn_whole(
            format!(
                "the region conditions were tried with each option alone at its two ends: over {} combinations",
                rando_limits::WORLD_POOL_TEST_MAX_COMBINATIONS
            ),
            "split the options the region conditions read together into smaller groups",
        );
    }
    let mut memo = HashMap::new();
    let site_reads: Vec<Reads> = m.sites.iter().map(|s| reads_of(&s.3, defs, &mut memo)).collect();
    let pos_of: HashMap<&str, Pos> = m.regions.iter().map(|r| (r.0, r.1)).collect();
    let mut next: HashMap<&str, Vec<&str>> = HashMap::new();
    for (from, to) in &m.exits {
        next.entry(from).or_default().push(to);
    }
    let mut told: HashSet<(Pos, String)> = HashSet::new();
    for given in &all {
        let o = values(options, given);
        let mut ev = Ev::new(&o, defs);
        let on: HashSet<&str> =
            m.regions.iter().filter(|r| ev.rule(&r.2).unwrap_or(true)).map(|r| r.0).collect();
        let set = setting_text(options, given);
        // Rules aside, every region that exists has a way in from the start through regions
        // that exist too.
        let mut seen = HashSet::from([m.start]);
        let mut todo = vec![m.start];
        while let Some(r) = todo.pop() {
            for to in next.get(r).into_iter().flatten().filter(|t| on.contains(*t)) {
                if seen.insert(to) {
                    todo.push(to);
                }
            }
        }
        for (r, pos, _) in m.regions.iter().filter(|r| on.contains(r.0) && !seen.contains(r.0)) {
            if told.insert((*pos, String::new())) {
                errs.err(
                    *pos,
                    format!("region `{r}` cannot be reached with {set}: every way in from the start passes through a region that does not exist then"),
                    "give it the same `when`, or add an exit into it from a region that exists then",
                );
            }
        }
        let gone_events: HashSet<&str> = m
            .fired
            .iter()
            .filter(|(_, rs)| !rs.iter().any(|q| on.contains(q)))
            .map(|(e, _)| *e)
            .collect();
        let none = HashSet::new();
        let all_on: HashSet<&str> = m.regions.iter().map(|r| r.0).collect();
        let gone = Gone { events: &gone_events, on: &on, regions: &pos_of, defs };
        let whole = Gone { events: &none, on: &all_on, regions: &pos_of, defs };
        let (mut memo, mut whole_memo) = (HashMap::new(), HashMap::new());
        for ((pos, region, when, rule), r) in m.sites.iter().zip(&site_reads) {
            if region.is_some_and(|q| !on.contains(q)) || !ev.rule(when).unwrap_or(true) {
                continue;
            }
            let dead_events: Vec<&String> =
                r.events.iter().filter(|e| gone_events.contains(e.as_str())).collect();
            let dead_regions: Vec<&String> = r
                .regions
                .iter()
                .filter(|q| pos_of.contains_key(q.as_str()) && !on.contains(q.as_str()))
                .collect();
            // Only a read the rule cannot do without dangles: one alternative of an `or` may be
            // gone while another still holds.
            // What the options of this setting close anyway is the author's logic, not a
            // dangling read: only a rule that could hold but for what is gone is reported.
            if (dead_events.is_empty() && dead_regions.is_empty())
                || gone.possible(rule, &mut ev, &mut memo)
                || !whole.possible(rule, &mut ev, &mut whole_memo)
            {
                continue;
            }
            for e in dead_events {
                if !told.insert((*pos, e.clone())) {
                    continue;
                }
                let firing = &m.fired[e.as_str()];
                errs.err(
                    *pos,
                    format!(
                        "`{e}` is fired only in regions that do not exist with {set} ({}), and this rule cannot hold without it",
                        firing.iter().map(|q| format!("`{q}`")).collect::<Vec<_>>().join(", ")
                    ),
                    "give this the same `when`, add another way with `or`, or fire the event in a region that exists then",
                );
            }
            for q in dead_regions {
                if told.insert((*pos, q.clone())) {
                    errs.err(
                        *pos,
                        format!("this rule reaches region `{q}`, which does not exist with {set}, and cannot hold without it"),
                        "read an event its rooms fire, add another way with `or`, or drop the region's `when`",
                    );
                }
            }
        }
    }
}

/// The settings that find every error the check reports, or `None` past the cap. Each error
/// is about one subject (a region that must exist, or a rule that must apply), and it only
/// gets worse as fewer regions exist: fewer ways in, more events gone, fewer rules possible.
/// So options are split into components by the region conditions that read them together
/// ([`components`]); for one subject, the components its own rule and condition read are
/// tried at every setting, with every setting of the options its rule and condition read that
/// no region condition does, and every other component only at its settings that leave a
/// smallest set of its regions (keeping the subject's region), which is exact.
fn exact(
    m: &Map<'_>,
    options: &[OptM],
    defs: &BTreeMap<String, Value>,
) -> Option<Vec<Vec<(String, i64)>>> {
    let reads = |v: &Value| option_indexes(options, defs, v);
    let (comps, of) =
        components(options.len(), &m.regions.iter().map(|r| reads(&r.2)).collect::<Vec<_>>());
    let mut comp_of: HashMap<usize, usize> = HashMap::new();
    for (c, vars) in comps.iter().enumerate() {
        comp_of.extend(vars.iter().map(|v| (*v, c)));
    }
    let index: HashMap<&str, usize> = m.regions.iter().enumerate().map(|(i, r)| (r.0, i)).collect();
    // Per component: its settings, its regions, and which of them exist at each setting.
    let mut each = Vec::new();
    let mut held: Vec<Vec<usize>> = vec![Vec::new(); comps.len()];
    for (i, c) in of.iter().enumerate() {
        if let Some(c) = c {
            held[*c].push(i);
        }
    }
    let mut on: Vec<Vec<Vec<bool>>> = Vec::new();
    for (vars, regions) in comps.iter().zip(&held) {
        let sizes = vars.iter().map(|v| bounds(&options[*v].ty));
        if !fits(sizes.map(|(lo, hi)| (hi - lo + 1).unsigned_abs().into())) {
            return None;
        }
        let keys: Vec<String> = vars.iter().map(|v| options[*v].key.clone()).collect();
        let all = settings(options, &keys).0;
        on.push(
            all.iter()
                .map(|given| {
                    let o = values(options, given);
                    let mut ev = Ev::new(&o, defs);
                    regions.iter().map(|r| ev.rule(&m.regions[*r].2).unwrap_or(true)).collect()
                })
                .collect(),
        );
        each.push(all);
    }
    // Subjects: the components read in full, the region that must exist, and the options the
    // subject's own rule and condition read that no region condition does (tried at every
    // setting with it, as a group of its own).
    let mut subjects: BTreeSet<(BTreeSet<usize>, Option<usize>, Vec<usize>)> = BTreeSet::new();
    subjects.insert((BTreeSet::new(), None, Vec::new()));
    for (i, c) in of.iter().enumerate() {
        if c.is_some() {
            subjects.insert((BTreeSet::new(), Some(i), Vec::new()));
        }
    }
    let mut memo = HashMap::new();
    for (_, region, when, rule) in &m.sites {
        // A rule that reads no event or region a condition can remove is never reported.
        let r = reads_of(rule, defs, &mut memo);
        if r.events.is_empty() && r.regions.is_empty() {
            continue;
        }
        let (mut full, mut own) = (BTreeSet::new(), BTreeSet::new());
        for v in reads(when).into_iter().chain(reads(rule)) {
            match comp_of.get(&v) {
                Some(c) => full.insert(*c),
                None => own.insert(v),
            };
        }
        subjects.insert((
            full,
            region.and_then(|r| index.get(r).copied()),
            own.into_iter().collect(),
        ));
    }
    let most = rando_limits::WORLD_POOL_TEST_MAX_COMBINATIONS;
    let (mut out, mut seen) = (Vec::new(), HashSet::new());
    for (full, must, own) in subjects {
        if !fits(
            own.iter()
                .map(|v| bounds(&options[*v].ty))
                .map(|(lo, hi)| (hi - lo + 1).unsigned_abs().into()),
        ) {
            return None;
        }
        let keys: Vec<String> = own.iter().map(|v| options[*v].key.clone()).collect();
        let own_settings = settings(options, &keys).0;
        let picks: Vec<Vec<usize>> = (0..comps.len())
            .map(|c| {
                let keep = |j: &usize| {
                    must.and_then(|r| held[c].iter().position(|x| *x == r))
                        .is_none_or(|k| on[c][*j][k])
                };
                let ok = (0..each[c].len()).filter(keep);
                if full.contains(&c) { ok.collect() } else { smallest(&on[c], ok) }
            })
            .collect();
        let mut lists: Vec<Vec<&Vec<(String, i64)>>> = picks
            .iter()
            .enumerate()
            .map(|(c, p)| p.iter().map(|j| &each[c][*j]).collect())
            .collect();
        lists.push(own_settings.iter().collect());
        if !fits(lists.iter().map(|p| p.len() as u128)) {
            return None;
        }
        let mut at = vec![0usize; lists.len()];
        if lists.iter().any(Vec::is_empty) {
            continue;
        }
        loop {
            let given: Vec<(String, i64)> =
                at.iter().enumerate().flat_map(|(c, j)| lists[c][*j].clone()).collect();
            if seen.insert(given.clone()) {
                out.push(given);
            }
            let Some(k) = (0..at.len()).find(|k| at[*k] + 1 < lists[*k].len()) else { break };
            at[k] += 1;
            at[..k].iter_mut().for_each(|x| *x = 0);
        }
        if out.len() > most {
            return None;
        }
    }
    Some(out)
}

/// Of the settings `ok` (indexes into `on`), one for each smallest set of regions that exist:
/// a set no other's set is inside.
fn smallest(on: &[Vec<bool>], ok: impl Iterator<Item = usize>) -> Vec<usize> {
    let mut by_size: Vec<usize> = ok.collect();
    by_size.sort_by_key(|j| (on[*j].iter().filter(|b| **b).count(), *j));
    let mut kept: Vec<usize> = Vec::new();
    for j in by_size {
        let inside = |k: &usize| on[*k].iter().zip(&on[j]).all(|(a, b)| !a || *b);
        if !kept.iter().any(inside) {
            kept.push(j);
        }
    }
    kept
}

/// What is gone for one option setting: events no existing region fires, and regions that do
/// not exist.
struct Gone<'g> {
    events: &'g HashSet<&'g str>,
    on: &'g HashSet<&'g str>,
    regions: &'g HashMap<&'g str, Pos>,
    defs: &'g BTreeMap<String, Value>,
}

impl<'g> Gone<'g> {
    /// Whether a lowered rule can still hold with what is gone false, what reads options only
    /// as this setting has it (`ev`), and everything else granted: an `or` needs one part that
    /// can, an `and` every part.
    fn possible(&self, v: &'g Value, ev: &mut Ev<'g>, memo: &mut HashMap<&'g str, bool>) -> bool {
        // Options only: its value this setting (`None` when it reads more than options).
        if let Some(b) = ev.rule(v) {
            return b;
        }
        let Some((k, a)) = v.as_object().and_then(|o| o.iter().next()) else { return true };
        match k.as_str() {
            "all" => a.as_array().into_iter().flatten().all(|x| self.possible(x, ev, memo)),
            "any" => a.as_array().into_iter().flatten().any(|x| self.possible(x, ev, memo)),
            "ref" => {
                let Some(d) = a.as_str() else { return true };
                if let Some(b) = memo.get(d) {
                    return *b;
                }
                // A cycle is the lowering's error; it counts as possible here.
                memo.insert(d, true);
                let b = self.defs.get(d).is_none_or(|body| self.possible(body, ev, memo));
                memo.insert(d, b);
                b
            }
            "reach" => a
                .as_str()
                .map(|r| r.strip_prefix("region:").unwrap_or(r))
                .is_none_or(|r| !self.regions.contains_key(r) || self.on.contains(r)),
            // An event's counter of 0 fails `counter(e) >= n` for any n of at least 1.
            "ge" | "gt" => match a.as_array().map(Vec::as_slice) {
                Some([Value::Object(c), n]) if c.len() == 1 => {
                    let gone = c
                        .get("counter")
                        .and_then(Value::as_str)
                        .is_some_and(|e| self.events.contains(e));
                    let need = n.as_i64().unwrap_or(0) + i64::from(k == "gt");
                    !(gone && need >= 1)
                }
                _ => true,
            },
            _ => true,
        }
    }
}
