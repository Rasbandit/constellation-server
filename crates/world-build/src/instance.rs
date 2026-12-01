//! The per-seed instance of a built world (design doc 16 section 4): options settled to
//! numbers, then which checks exist, the pool, start items, fixed placements and placement
//! sets, in the engine's instance form. Also the build-time pool test of section 3.4.

use std::collections::{BTreeMap, HashMap};

use serde_json::{Value, json};

use crate::lower::OptTy;
use crate::world::{CheckM, Errs, GrantM, Model, NOTHING, OptM};

/// An options-only integer expression's value (the build lets nothing else into these).
fn int(v: &Value, o: &HashMap<&str, i64>) -> Option<i64> {
    if let Some(n) = v.as_i64() {
        return Some(n);
    }
    if let Some(k) = v.get("opt").and_then(Value::as_str) {
        return o.get(k).copied();
    }
    let a = v.get("int")?.as_array()?;
    let (op, args) = a.split_first()?;
    let xs: Vec<i64> = args.iter().map(|x| int(x, o)).collect::<Option<_>>()?;
    match op.as_str()? {
        "+" => xs.iter().try_fold(0i64, |s, x| s.checked_add(*x)),
        "min" => xs.into_iter().min(),
        "max" => xs.into_iter().max(),
        "*" => xs.first()?.checked_mul(*xs.get(1)?),
        "div" => xs.first()?.checked_div_euclid(*xs.get(1)?),
        _ => None,
    }
}

/// Options-only rules evaluated for one set of option values, each def once.
pub(crate) struct Ev<'m> {
    o: &'m HashMap<&'m str, i64>,
    defs: &'m BTreeMap<String, Value>,
    memo: HashMap<&'m str, bool>,
}

impl<'m> Ev<'m> {
    /// An evaluator for the option values `o`, with the world's lowered defs.
    pub(crate) fn new(o: &'m HashMap<&'m str, i64>, defs: &'m BTreeMap<String, Value>) -> Self {
        Ev { o, defs, memo: HashMap::new() }
    }

    /// An options-only rule's value. Recursion follows the rule's nesting, defs included,
    /// which the build bounds.
    pub(crate) fn rule(&mut self, v: &'m Value) -> Option<bool> {
        let (k, a) = v.as_object()?.iter().next()?;
        Some(match k.as_str() {
            "true" => true,
            "false" => false,
            "all" | "any" => {
                let mut out = k == "all";
                for x in a.as_array()? {
                    let b = self.rule(x)?;
                    out = if k == "all" { out && b } else { out || b };
                }
                out
            }
            "not" => !self.rule(a)?,
            "ref" => {
                let name = a.as_str()?;
                if let Some(b) = self.memo.get(name) {
                    return Some(*b);
                }
                let b = self.rule(self.defs.get(name)?)?;
                self.memo.insert(name, b);
                b
            }
            op => {
                let ix = rule_ops::CMP_OPS.iter().position(|x| *x == op)?;
                let [x, y] = a.as_array()?.as_slice() else { return None };
                rule_ops::compare(u8::try_from(ix).ok()?, int(x, self.o)?, int(y, self.o)?)
            }
        })
    }
}

/// `free` slots split by weight, largest remainders first, ties by key: no random draw.
fn split(free: i64, weights: &[(String, i64)]) -> Vec<(String, i64)> {
    let total: i64 = weights.iter().map(|w| w.1).sum();
    let mut out: Vec<(String, i64, i64)> =
        weights.iter().map(|(k, w)| (k.clone(), free * w / total, free * w % total)).collect();
    let left = free - out.iter().map(|x| x.1).sum::<i64>();
    let mut order: Vec<usize> = (0..out.len()).collect();
    order.sort_by(|a, b| out[*b].2.cmp(&out[*a].2).then(a.cmp(b)));
    for k in order.into_iter().take(usize::try_from(left).unwrap_or(0)) {
        out[k].1 += 1;
    }
    out.into_iter().map(|(k, n, _)| (k, n)).collect()
}

/// One seed's settled world: options to numbers, and what exists, is fixed, granted and
/// placed, counted and checked before any copy is written out.
struct Settled<'m> {
    o: HashMap<&'m str, i64>,
    included: Vec<&'m CheckM>,
    excluded: Vec<&'m str>,
    granted: Vec<&'m GrantM>,
    assumed: Vec<&'m GrantM>,
    taken: HashMap<&'m str, i64>,
    placed: i64,
    slots: i64,
    /// Each item's copies this seed.
    counts: HashMap<&'m str, i64>,
}

/// A world's checks and their `when` and `no_progression` rules, each distinct rule once: a
/// world writes the same few conditions on many checks (the MM-derived world has 13 over 2,641
/// checks), so a setting evaluates each once, not once per check. The list is read-only and
/// indexed when made, so the index always describes it: changing the checks means making a
/// new `Checks`.
#[derive(Debug, Clone, Default)]
pub(crate) struct Checks {
    list: Vec<CheckM>,
    rules: Vec<Value>,
    /// Per check: its `when` and its `no_progression`, as indexes into `rules`.
    of: Vec<(usize, usize)>,
}

impl Checks {
    pub(crate) fn new(list: Vec<CheckM>) -> Self {
        let mut index: HashMap<String, usize> = HashMap::new();
        let mut rules = Vec::new();
        let mut id = |v: &Value| {
            *index.entry(v.to_string()).or_insert_with(|| {
                rules.push(v.clone());
                rules.len() - 1
            })
        };
        let of = list.iter().map(|c| (id(&c.when), id(&c.no_progression))).collect();
        Checks { list, rules, of }
    }
}

impl std::ops::Deref for Checks {
    type Target = [CheckM];
    fn deref(&self) -> &[CheckM] {
        &self.list
    }
}

/// Settle `m` for `given` option values.
fn settle<'m>(m: &'m Model, given: &HashMap<String, i64>) -> Result<Settled<'m>, String> {
    let conds = &m.checks;
    let mut o: HashMap<&str, i64> = HashMap::with_capacity(m.options.len());
    for opt in &m.options {
        let v = given.get(&opt.key).copied().unwrap_or(opt.default);
        let (lo, hi) = bounds(&opt.ty);
        if !(lo..=hi).contains(&v) {
            return Err(format!("option {:?}: {v} is outside {lo} to {hi}", opt.key));
        }
        o.insert(&opt.key, v);
    }
    if let Some(k) = given.keys().find(|k| !o.contains_key(k.as_str())) {
        return Err(format!("unknown option {k:?}"));
    }
    let (mut included, mut excluded, mut granted, mut assumed) =
        (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    let mut taken: HashMap<&str, i64> = HashMap::new();
    {
        let mut ev = Ev { o: &o, defs: &m.defs, memo: HashMap::new() };
        let mut holds =
            |v| ev.rule(v).ok_or_else(|| format!("a rule here reads more than options: {v}"));
        // Each distinct check rule once, when a check first needs it.
        let mut known: Vec<Option<bool>> = vec![None; conds.rules.len()];
        let mut cond = |k: usize, holds: &mut dyn FnMut(&'m Value) -> Result<bool, String>| {
            if known[k].is_none() {
                known[k] = Some(holds(&conds.rules[k])?);
            }
            Ok::<bool, String>(known[k] == Some(true))
        };
        for (c, &(when, no_progression)) in conds.list.iter().zip(&conds.of) {
            if !cond(when, &mut holds)? {
                continue;
            }
            included.push(c);
            if cond(no_progression, &mut holds)? {
                excluded.push(c.key.as_str());
            }
            if let Some(i) = &c.holds {
                *taken.entry(i).or_default() += 1;
            }
        }
        for g in &m.start_items {
            if holds(&g.when)? {
                *taken.entry(&g.item).or_default() += g.n;
                granted.push(g);
            }
        }
        for g in &m.assumed {
            if holds(&g.when)? {
                assumed.push(g);
            }
        }
    }
    let mut counts: HashMap<&str, i64> = HashMap::with_capacity(m.items.len());
    for (key, _, count) in &m.items {
        let count = match m.copies.get(key) {
            None => *count,
            Some(v) => {
                let n = int(v, &o)
                    .ok_or_else(|| format!("item {key:?}: its copies read more than options"))?;
                if !(0..=rando_limits::WORLD_ITEM_COPIES_MAX).contains(&n) {
                    return Err(format!(
                        "item {key:?} has {n} copies, outside 0 to {}",
                        rando_limits::WORLD_ITEM_COPIES_MAX
                    ));
                }
                n
            }
        };
        counts.insert(key, count);
    }
    let mut placed = 0i64;
    for (key, _, _) in &m.items {
        let count = &counts[key.as_str()];
        let n = count - taken.get(key.as_str()).copied().unwrap_or(0);
        if n < 0 {
            return Err(format!(
                "item {key:?} has {count} copies, and {} are fixed or start items",
                count - n
            ));
        }
        placed += n;
    }
    let locked = i64::try_from(included.iter().filter(|c| c.holds.is_some()).count()).unwrap_or(0);
    let slots = i64::try_from(included.len()).unwrap_or(i64::MAX) - locked;
    if placed > slots {
        return Err(format!("{placed} items to place and {slots} checks to hold them"));
    }
    let start: i64 = granted.iter().map(|g| g.n).sum();
    let most = rando_limits::WORLD_START_COPIES_MAX;
    if start > i64::try_from(most).unwrap_or(i64::MAX) {
        return Err(format!("{start} start item copies, at most {most}"));
    }
    Ok(Settled { o, included, excluded, granted, assumed, taken, placed, slots, counts })
}

/// The per-seed instance of `m` for `given` option values, in the engine's instance shape
/// (`data_fill::Instance`, the player file's `instance`), as JSON: the tool writes it with or
/// without the engine.
pub(crate) fn of(m: &Model, given: &HashMap<String, i64>) -> Result<Value, String> {
    let s = settle(m, given)?;
    let (mut locked, mut location_groups) = (BTreeMap::new(), BTreeMap::new());
    for c in &s.included {
        if let Some(i) = &c.holds {
            locked.insert(c.key.clone(), i.clone());
        }
        if let Some(set) = &c.set {
            location_groups.insert(c.key.clone(), set.clone());
        }
    }
    let start: Vec<&str> =
        s.granted.iter().flat_map(|g| (0..g.n).map(|_| g.item.as_str())).collect();
    let mut logic: BTreeMap<&str, i64> = BTreeMap::new();
    for g in &s.assumed {
        *logic.entry(&g.item).or_default() += g.n;
    }
    let mut pool: Vec<&str> = Vec::new();
    let mut classes: BTreeMap<&str, &str> = BTreeMap::new();
    for (key, class, _) in &m.items {
        let n = s.counts[key.as_str()] - s.taken.get(key.as_str()).copied().unwrap_or(0);
        pool.extend((0..n).map(|_| key.as_str()));
        classes.insert(key, class);
    }
    let fill = split(s.slots - s.placed, &m.fill_with);
    for (k, n) in &fill {
        pool.extend((0..*n).map(|_| k.as_str()));
    }
    pool.sort_unstable();
    classes.entry(NOTHING).or_insert("filler");
    let options: BTreeMap<&str, i64> = s.o.iter().map(|(k, v)| (*k, *v)).collect();
    Ok(json!({
        "excluded": s.excluded,
        "item_groups": m.confined,
        "locations": s.included.iter().map(|c| c.key.as_str()).collect::<Vec<_>>(),
        "location_groups": location_groups,
        "locked": locked,
        "logic_start": logic,
        "options": options,
        "pool": pool,
        "pool_class": classes,
        "rolls": {},
        "start_inventory": start,
    }))
}

/// Every option key the options-only rules `todo` read, through the defs they name (each def
/// walked once).
pub(crate) fn options_read<'v>(
    mut todo: Vec<&'v Value>,
    defs: &'v BTreeMap<String, Value>,
) -> Vec<String> {
    let (mut out, mut seen) = (Vec::new(), std::collections::HashSet::new());
    while let Some(v) = todo.pop() {
        match v {
            Value::Object(o) => {
                for (k, x) in o {
                    match (k.as_str(), x.as_str()) {
                        ("opt", Some(s)) => out.push(s.to_owned()),
                        ("ref", Some(d)) => {
                            if seen.insert(d)
                                && let Some(body) = defs.get(d)
                            {
                                todo.push(body);
                            }
                        }
                        _ => todo.push(x),
                    }
                }
            }
            Value::Array(a) => todo.extend(a),
            _ => {}
        }
    }
    out.sort();
    out.dedup();
    out
}

/// Whether options with these numbers of values have at most
/// [`rando_limits::WORLD_POOL_TEST_MAX_COMBINATIONS`] settings together.
pub(crate) fn fits(sizes: impl Iterator<Item = u128>) -> bool {
    let most = rando_limits::WORLD_POOL_TEST_MAX_COMBINATIONS as u128;
    sizes.into_iter().try_fold(1u128, u128::checked_mul).is_some_and(|n| n <= most)
}

/// The option settings a build-time test tries for the options `keys` (each a key of
/// `options`): every combination; when there are more than
/// [`rando_limits::WORLD_POOL_TEST_MAX_COMBINATIONS`], every combination of each option's lowest and
/// highest value; when those are still too many, each option alone at its two ends, and `true`
/// for "only partly tried". An option left out of a setting takes its default.
pub(crate) fn settings(options: &[OptM], keys: &[String]) -> (Vec<Vec<(String, i64)>>, bool) {
    let opts: Vec<&OptM> =
        keys.iter().filter_map(|k| options.iter().find(|o| o.key == *k)).collect();
    let ends = |o: &OptM| {
        let (lo, hi) = bounds(&o.ty);
        if lo == hi { vec![lo] } else { vec![lo, hi] }
    };
    // Sizes first: a range's values are written out only when they fit.
    let sizes: Vec<u128> = opts
        .iter()
        .map(|o| bounds(&o.ty))
        .map(|(lo, hi)| (hi - lo + 1).unsigned_abs().into())
        .collect();
    let fits = |sizes: &[u128]| fits(sizes.iter().copied());
    let grid: Vec<Vec<i64>> = if fits(&sizes) {
        opts.iter()
            .map(|o| {
                let (lo, hi) = bounds(&o.ty);
                (lo..=hi).collect()
            })
            .collect()
    } else if fits(&opts.iter().map(|o| ends(o).len() as u128).collect::<Vec<_>>()) {
        opts.iter().map(|o| ends(o)).collect()
    } else {
        let alone = opts.iter().flat_map(|o| ends(o).into_iter().map(|v| vec![(o.key.clone(), v)]));
        return (alone.collect(), true);
    };
    let mut out = Vec::new();
    let mut at = vec![0usize; grid.len()];
    loop {
        out.push(
            opts.iter().zip(&at).zip(&grid).map(|((o, i), v)| (o.key.clone(), v[*i])).collect(),
        );
        let Some(k) = (0..at.len()).find(|k| at[*k] + 1 < grid[*k].len()) else {
            return (out, false);
        };
        at[k] += 1;
        at[..k].iter_mut().for_each(|x| *x = 0);
    }
}

/// Every option's value for one setting: the setting's, each option's default otherwise.
pub(crate) fn values<'m>(options: &'m [OptM], given: &[(String, i64)]) -> HashMap<&'m str, i64> {
    options
        .iter()
        .map(|o| {
            let v = given.iter().find(|(k, _)| *k == o.key).map_or(o.default, |g| g.1);
            (o.key.as_str(), v)
        })
        .collect()
}

/// A setting as an author reads it: `a = on, b = 3`, keys in order.
pub(crate) fn setting_text(options: &[OptM], given: &[(String, i64)]) -> String {
    let mut set: Vec<String> = given
        .iter()
        .map(|(k, v)| {
            let ty = options.iter().find(|o| o.key == *k).map(|o| &o.ty);
            format!("{k} = {}", ty.map_or_else(|| v.to_string(), |t| value_text(t, *v)))
        })
        .collect();
    set.sort();
    set.join(", ")
}

/// A sum `settle` checks against a limit; the pool test looks for the setting that makes each
/// one largest. Each is a sum of parts that read a few options, so its largest value over a
/// world's settings is the sum of each component's largest (see [`pool_test`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum Sum<'m> {
    /// Items to place less the checks to hold them: over 0 does not fit.
    Short,
    /// Start item copies: over [`rando_limits::WORLD_START_COPIES_MAX`] is refused.
    Start,
    /// An item's fixed and start copies less its copies: over 0 is refused.
    Taken(&'m str),
    /// An item's copies, and their negation: outside 0 to the copies cap is refused.
    More(&'m str),
    Fewer(&'m str),
}

/// One part of the sums: checks with the same `when` and fixed item, `n` of them; a start
/// item; or an item's copies that read options.
enum Part<'m> {
    Checks { when: usize, holds: Option<&'m str>, n: i64 },
    Start(&'m GrantM),
    Copies(&'m str, &'m Value),
}

/// What `part` adds to each sum it touches with the option values in `ev`; `None` when one of its
/// rules cannot be evaluated (settling that setting then says why).
fn add<'m: 'e, 'e>(
    m: &'m Model,
    part: &Part<'m>,
    ev: &mut Ev<'e>,
    known: &mut [Option<bool>],
    out: &mut HashMap<Sum<'m>, i64>,
) -> Option<()> {
    let item = |k: &str| m.items.iter().any(|i| i.0 == k);
    let mut put = |s, n| *out.entry(s).or_default() += n;
    match part {
        Part::Checks { when, holds, n } => {
            // Each distinct check rule once per setting, as `settle` does.
            if known[*when].is_none() {
                known[*when] = Some(ev.rule(&m.checks.rules[*when])?);
            }
            if known[*when] == Some(true) {
                // A check with no fixed item is a slot; one holding a world item takes a copy.
                if holds.is_none_or(item) {
                    put(Sum::Short, -n);
                }
                if let Some(i) = holds {
                    put(Sum::Taken(i), *n);
                }
            }
        }
        Part::Start(g) => {
            if ev.rule(&g.when)? {
                if item(&g.item) {
                    put(Sum::Short, -g.n);
                }
                put(Sum::Start, g.n);
                put(Sum::Taken(&g.item), g.n);
            }
        }
        Part::Copies(k, v) => {
            let n = int(v, ev.o)?;
            put(Sum::Short, n);
            put(Sum::Taken(k), -n);
            put(Sum::More(k), n);
            put(Sum::Fewer(k), -n);
        }
    }
    Some(())
}

/// The indexes (into `options`) of the options the options-only rule or number `v` reads,
/// through the defs it names.
pub(crate) fn option_indexes(
    options: &[OptM],
    defs: &BTreeMap<String, Value>,
    v: &Value,
) -> Vec<usize> {
    let keys = options_read(vec![v], defs);
    keys.iter().filter_map(|k| options.iter().position(|o| o.key == *k)).collect()
}

/// The components of `n` options that the option sets `reads` join: options two reads share
/// are in one component. Gives each component's options, in index order, and each read's
/// component (`None` for a read of no options).
pub(crate) fn components(n: usize, reads: &[Vec<usize>]) -> (Vec<Vec<usize>>, Vec<Option<usize>>) {
    let mut root: Vec<usize> = (0..n).collect();
    let find = |root: &mut Vec<usize>, mut x: usize| {
        while root[x] != x {
            root[x] = root[root[x]];
            x = root[x];
        }
        x
    };
    for vars in reads {
        for v in vars.iter().skip(1) {
            let (a, b) = (find(&mut root, vars[0]), find(&mut root, *v));
            root[a] = b;
        }
    }
    let mut index: BTreeMap<usize, usize> = BTreeMap::new();
    let of: Vec<Option<usize>> = reads
        .iter()
        .map(|vars| {
            let r = find(&mut root, *vars.first()?);
            let next = index.len();
            Some(*index.entry(r).or_insert(next))
        })
        .collect();
    let mut comps = vec![Vec::new(); index.len()];
    for o in 0..n {
        if let Some(c) = index.get(&find(&mut root, o)) {
            comps[*c].push(o);
        }
    }
    (comps, of)
}

/// Doc 16 section 3.4: too many items for the checks is an error at build time, for any
/// setting of the options. Each limit `settle` checks is a sum of parts (checks that share a
/// condition, start items, copies) that each read a few options. Options no part reads
/// together form components ([`components`]), and a sum's largest value over all settings is
/// the sum of each component's largest: so each component is tried at every setting of its
/// own options, and the worst setting for each sum is put together from them and settled
/// exactly, which reports the error with that setting. A component of one range option whose
/// parts are all copies that grow with it is tried at its two ends, which is exact. Any other
/// component of more than [`rando_limits::WORLD_POOL_TEST_MAX_COMBINATIONS`] settings is
/// tried at both ends of all its options and at that many seeded random settings, with a
/// note: generation checks each player's actual settings again (`instance::of` settles them).
pub(crate) fn pool_test(m: &Model, errs: &mut Errs) {
    let reads = |v: &Value| option_indexes(&m.options, &m.defs, v);
    let mut groups: BTreeMap<(usize, Option<&str>), i64> = BTreeMap::new();
    for (c, &(when, _)) in m.checks.iter().zip(&m.checks.of) {
        *groups.entry((when, c.holds.as_deref())).or_default() += 1;
    }
    let mut parts: Vec<(Vec<usize>, Part<'_>)> = groups
        .into_iter()
        .map(|((when, holds), n)| (reads(&m.checks.rules[when]), Part::Checks { when, holds, n }))
        .collect();
    parts.extend(m.start_items.iter().map(|g| (reads(&g.when), Part::Start(g))));
    parts.extend(m.copies.iter().map(|(k, v)| (reads(v), Part::Copies(k, v))));
    parts.retain(|p| !p.0.is_empty());
    let (vars, of) =
        components(m.options.len(), &parts.iter().map(|p| p.0.clone()).collect::<Vec<_>>());
    let mut comps: Vec<Vec<&Part<'_>>> = vec![Vec::new(); vars.len()];
    for (part, c) in parts.iter().zip(&of) {
        comps[c.unwrap_or(0)].push(&part.1);
    }
    let defaults: HashMap<&str, i64> =
        m.options.iter().map(|o| (o.key.as_str(), o.default)).collect();
    // Per sum, per component: the setting that makes it largest there.
    let mut worst: BTreeMap<Sum<'_>, Vec<Vec<(String, i64)>>> = BTreeMap::new();
    let mut tried: Vec<Vec<(String, i64)>> = Vec::new();
    for (vars, comp) in vars.iter().zip(&comps) {
        let (each, sampled) = component_settings(&m.options, vars, comp);
        if sampled {
            let keys: Vec<&str> = vars.iter().map(|v| m.options[*v].key.as_str()).collect();
            errs.note_whole(
                format!(
                    "the pool test tried the options {} each at its lowest, then each at its highest, then at {} random settings: they change the check and item counts together, over {} combinations",
                    keys.join(", "),
                    rando_limits::WORLD_POOL_TEST_MAX_COMBINATIONS,
                    rando_limits::WORLD_POOL_TEST_MAX_COMBINATIONS
                ),
                "generation re-checks the pool for each player's actual settings",
            );
        }
        let (best, failed) = largest(m, comp, &defaults, &each);
        tried.extend(failed.into_iter().map(|i| each[i].clone()));
        for (s, i) in best {
            worst.entry(s).or_default().push(each[i].clone());
        }
    }
    tried.extend(worst.into_values().map(|parts| parts.concat()));
    if tried.is_empty() {
        tried.push(Vec::new());
    }
    let mut seen = std::collections::HashSet::new();
    for given in tried {
        if seen.insert(given.clone()) && !fill(m, &given, errs) {
            return;
        }
    }
}

/// For the parts `comp` of one component tried at the settings `each`: per sum, the first
/// setting that makes it largest, and the settings where a rule could not be evaluated. A
/// running maximum per sum, so memory is the number of sums, not settings times sums.
fn largest<'m>(
    m: &'m Model,
    comp: &[&Part<'m>],
    defaults: &HashMap<&'m str, i64>,
    each: &[Vec<(String, i64)>],
) -> (HashMap<Sum<'m>, usize>, Vec<usize>) {
    let mut best: HashMap<Sum<'m>, (i64, usize)> = HashMap::new();
    // Sums whose best so far is below 0: a setting that leaves one out gives it 0.
    let mut below: std::collections::HashSet<Sum<'m>> = std::collections::HashSet::new();
    let mut failed = Vec::new();
    let mut o = defaults.clone();
    let mut known = vec![None; m.checks.rules.len()];
    for (i, setting) in each.iter().enumerate() {
        for (k, x) in setting {
            if let Some(opt) = m.options.iter().find(|opt| opt.key == *k) {
                o.insert(opt.key.as_str(), *x);
            }
        }
        let mut ev = Ev::new(&o, &m.defs);
        known.fill(None);
        let mut sums = HashMap::new();
        if comp.iter().any(|p| add(m, p, &mut ev, &mut known, &mut sums).is_none()) {
            failed.push(i);
        }
        for (s, n) in &sums {
            // A sum first met after setting 0 was 0 at setting 0.
            let b = best.entry(*s).or_insert(if i == 0 { (*n, 0) } else { (0, 0) });
            if *n > b.0 {
                *b = (*n, i);
            }
            if b.0 < 0 {
                below.insert(*s);
            } else {
                below.remove(s);
            }
        }
        for s in below.iter().filter(|s| !sums.contains_key(*s)).copied().collect::<Vec<_>>() {
            best.insert(s, (0, i));
            below.remove(&s);
        }
    }
    (best.into_iter().map(|(s, (_, i))| (s, i)).collect(), failed)
}

/// Whether the options-only number `v` never falls as option `k` rises: written numbers,
/// the option, `+`, `min` and `max` of such, and a product or `div` by a positive number.
fn grows(v: &Value, k: &str) -> bool {
    if v.is_i64() {
        return true;
    }
    if let Some(o) = v.get("opt").and_then(Value::as_str) {
        return o == k;
    }
    let Some((op, args)) = v.get("int").and_then(Value::as_array).and_then(|a| a.split_first())
    else {
        return false;
    };
    let positive = |x: &Value| x.as_i64().is_some_and(|n| n >= 0);
    match (op.as_str(), args) {
        (Some("+" | "min" | "max"), _) => args.iter().all(|x| grows(x, k)),
        (Some("*"), [a, b]) => (grows(a, k) && positive(b)) || (positive(a) && grows(b, k)),
        (Some("div"), [a, b]) => grows(a, k) && b.as_i64().is_some_and(|n| n > 0),
        _ => false,
    }
}

/// The settings a component of the options `vars` (indexes into `options`, with the parts
/// `comp`) is tried at: every one when there are at most
/// [`rando_limits::WORLD_POOL_TEST_MAX_COMBINATIONS`]; its two ends for one range option
/// whose parts are copies that grow with it (every sum is then monotone in it, so exact);
/// otherwise every option at its lowest, every option at its highest and that many seeded
/// random settings, and `true` for "sampled".
fn component_settings(
    options: &[OptM],
    vars: &[usize],
    comp: &[&Part<'_>],
) -> (Vec<Vec<(String, i64)>>, bool) {
    let most = rando_limits::WORLD_POOL_TEST_MAX_COMBINATIONS;
    if fits(
        vars.iter()
            .map(|v| bounds(&options[*v].ty))
            .map(|(lo, hi)| (hi - lo + 1).unsigned_abs().into()),
    ) {
        let keys: Vec<String> = vars.iter().map(|v| options[*v].key.clone()).collect();
        return (settings(options, &keys).0, false);
    }
    let ends = |pick: fn((i64, i64)) -> i64| {
        vars.iter().map(|v| (options[*v].key.clone(), pick(bounds(&options[*v].ty)))).collect()
    };
    let mut out: Vec<Vec<(String, i64)>> = vec![ends(|b| b.0), ends(|b| b.1)];
    if let [v] = vars
        && comp.iter().all(|p| matches!(p, Part::Copies(_, e) if grows(e, &options[*v].key)))
    {
        return (out, false);
    }
    let mut rng = spec_rng::SpecRng::from_u64(0);
    for _ in 0..most {
        out.push(
            vars.iter()
                .map(|v| {
                    let (lo, hi) = bounds(&options[*v].ty);
                    (options[*v].key.clone(), rng.between(lo, hi).unwrap_or(lo))
                })
                .collect(),
        );
    }
    (out, true)
}

/// The value `text` gives option `key`, as an author writes it: `on`/`off` (or `true`/`false`)
/// for a toggle, a value's name for a choice, a whole number for a range.
pub(crate) fn option_value(m: &Model, key: &str, text: &str) -> Result<i64, String> {
    let opt = m.options.iter().find(|o| o.key == key).ok_or_else(|| {
        let known: Vec<&str> = m.options.iter().map(|o| o.key.as_str()).collect();
        format!(
            "unknown option `{key}`; the options are {}",
            if known.is_empty() { "none".into() } else { known.join(", ") }
        )
    })?;
    let v = match (&opt.ty, text) {
        (OptTy::Toggle, "on" | "true") => Some(1),
        (OptTy::Toggle, "off" | "false") => Some(0),
        (OptTy::Toggle, _) => None,
        (OptTy::Choice(vs), t) => {
            vs.iter().position(|v| v == t).and_then(|i| i64::try_from(i).ok())
        }
        (OptTy::Range(..), t) => t.parse().ok(),
    };
    let (lo, hi) = bounds(&opt.ty);
    match v {
        Some(v) if (lo..=hi).contains(&v) => Ok(v),
        _ => Err(format!(
            "option `{key}` cannot be `{text}`; it takes {}",
            match &opt.ty {
                OptTy::Toggle => "on or off".to_owned(),
                OptTy::Choice(vs) => format!("one of {}", vs.join(", ")),
                OptTy::Range(lo, hi) => format!("a whole number from {lo} to {hi}"),
            }
        )),
    }
}

/// An option's value as an author writes it: the inverse of [`option_value`].
pub(crate) fn option_text(m: &Model, key: &str, v: i64) -> String {
    m.options.iter().find(|o| o.key == key).map_or_else(|| v.to_string(), |o| value_text(&o.ty, v))
}

/// A value of an option of type `ty` as an author writes it.
fn value_text(ty: &OptTy, v: i64) -> String {
    match ty {
        OptTy::Toggle => (if v == 0 { "off" } else { "on" }).to_owned(),
        OptTy::Choice(vs) => usize::try_from(v)
            .ok()
            .and_then(|i| vs.get(i))
            .cloned()
            .unwrap_or_else(|| v.to_string()),
        OptTy::Range(..) => v.to_string(),
    }
}

/// Every option's key and default, in declaration order.
pub(crate) fn option_defaults(m: &Model) -> Vec<(String, i64)> {
    m.options.iter().map(|o| (o.key.clone(), o.default)).collect()
}

/// An option's lowest and highest value.
pub(crate) fn bounds(ty: &OptTy) -> (i64, i64) {
    match ty {
        OptTy::Toggle => (0, 1),
        OptTy::Choice(vs) => (0, i64::try_from(vs.len()).unwrap_or(1) - 1),
        OptTy::Range(lo, hi) => (*lo, *hi),
    }
}

/// Whether the pool fits with `given`; when not, the error, naming the settings.
fn fill(m: &Model, given: &[(String, i64)], errs: &mut Errs) -> bool {
    let Err(e) = settle(m, &given.iter().cloned().collect()).map(|_| ()) else { return true };
    let mut set: Vec<String> = given.iter().map(|(k, v)| format!("{k} = {v}")).collect();
    set.sort();
    let with = if set.is_empty() { String::new() } else { format!(" with {}", set.join(", ")) };
    errs.whole(
        format!("the pool does not fit{with}: {e}"),
        "lower item counts or start items, or add checks",
    );
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn free_slots_split_by_weight_with_the_remainder_to_the_largest_parts() {
        let w =
            |v: &[(&str, i64)]| v.iter().map(|(k, n)| ((*k).to_owned(), *n)).collect::<Vec<_>>();
        assert_eq!(split(10, &w(&[("coin", 9), ("gust", 1)])), w(&[("coin", 9), ("gust", 1)]));
        assert_eq!(split(3, &w(&[("coin", 9), ("gust", 1)])), w(&[("coin", 3), ("gust", 0)]));
        assert_eq!(split(3, &w(&[("a", 1), ("b", 1)])), w(&[("a", 2), ("b", 1)]));
        assert_eq!(split(0, &w(&[("a", 1)])), w(&[("a", 0)]));
    }

    /// Many checks behind a few conditions: each distinct rule is indexed once, every check
    /// points at its own rules, and settling through the index includes and excludes what
    /// settling check by check does.
    #[test]
    fn each_distinct_check_rule_is_indexed_once() {
        let on = |k: &str| json!({"ge": [{"opt": k}, 1]});
        let check = |i: usize| CheckM {
            key: format!("c{i}"),
            when: if i.is_multiple_of(3) {
                json!({"true": {}})
            } else {
                on(if i % 3 == 1 { "a" } else { "b" })
            },
            no_progression: if i.is_multiple_of(4) { on("a") } else { json!({"false": {}}) },
            holds: None,
            set: None,
        };
        let toggle = |k: &str| OptM {
            key: k.to_owned(),
            default: 0,
            ty: OptTy::Toggle,
            scope: "seed".to_owned(),
            label: None,
        };
        let m = Model {
            checks: Checks::new((0..300).map(check).collect()),
            options: vec![toggle("a"), toggle("b")],
            ..Model::default()
        };
        let conds = &m.checks;
        assert_eq!(conds.rules.len(), 4, "true, a, b and false");
        for (c, (w, n)) in m.checks.iter().zip(&conds.of) {
            assert_eq!((&conds.rules[*w], &conds.rules[*n]), (&c.when, &c.no_progression));
        }
        for (a, b) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
            let given: HashMap<String, i64> = [("a".to_owned(), a), ("b".to_owned(), b)].into();
            let s = settle(&m, &given).unwrap();
            let want: Vec<&str> = m
                .checks
                .iter()
                .enumerate()
                .filter(|(i, _)| i % 3 == 0 || (i % 3 == 1 && a == 1) || (i % 3 == 2 && b == 1))
                .map(|(_, c)| c.key.as_str())
                .collect();
            let got: Vec<&str> = s.included.iter().map(|c| c.key.as_str()).collect();
            assert_eq!(got, want, "a {a}, b {b}");
            let excluded =
                want.iter().filter(|k| a == 1 && k[1..].parse::<usize>().unwrap() % 4 == 0);
            assert_eq!(s.excluded, excluded.copied().collect::<Vec<_>>(), "a {a}, b {b}");
        }
    }

    #[test]
    fn options_only_rules_evaluate_as_the_engine_compares() {
        let o: HashMap<&str, i64> = [("k", 2)].into();
        let defs: BTreeMap<String, Value> =
            [("two".to_owned(), json!({"eq": [{"opt": "k"}, 2]}))].into();
        let cases = [
            (json!({"ge": [{"opt": "k"}, 2]}), Some(true)),
            (json!({"not": {"eq": [{"opt": "k"}, 2]}}), Some(false)),
            (json!({"any": []}), Some(false)),
            (json!({"all": [{"lt": [{"int": ["+", {"opt": "k"}, 1]}, 4]}]}), Some(true)),
            (json!({"all": [{"ref": "two"}, {"ref": "two"}]}), Some(true)),
            (json!({"has": "x"}), None),
            (json!({"ref": "nope"}), None),
        ];
        for (v, want) in &cases {
            let mut ev = Ev { o: &o, defs: &defs, memo: HashMap::new() };
            assert_eq!(ev.rule(v), *want, "{v}");
        }
    }

    /// One component at the cap (14 toggles read together) whose checks each hold their own
    /// item: 16,384 settings, 300 sums each. The worst setting per sum is kept as a running
    /// maximum, so this holds 300 entries, not 16,384 times 300, and finishes quickly.
    #[test]
    fn a_component_at_the_cap_keeps_one_running_maximum_per_sum() {
        let toggles: Vec<String> = (0..14).map(|i| format!("t{i}")).collect();
        let all = json!({"all": toggles.iter().map(|k| json!({"ge": [{"opt": k}, 1]})).collect::<Vec<_>>()});
        let check = |i: usize| CheckM {
            key: format!("c{i}"),
            when: all.clone(),
            no_progression: json!({"false": {}}),
            holds: Some(format!("i{i}")),
            set: None,
        };
        let m = Model {
            checks: Checks::new((0..300).map(check).collect()),
            items: (0..300).map(|i| (format!("i{i}"), "useful".to_owned(), 1)).collect(),
            options: toggles
                .iter()
                .map(|k| OptM {
                    key: k.clone(),
                    default: 0,
                    ty: OptTy::Toggle,
                    scope: "seed".to_owned(),
                    label: None,
                })
                .collect(),
            ..Model::default()
        };
        let comp: Vec<Part<'_>> = m
            .checks
            .iter()
            .enumerate()
            .map(|(i, c)| Part::Checks { when: m.checks.of[i].0, holds: c.holds.as_deref(), n: 1 })
            .collect();
        let refs: Vec<&Part<'_>> = comp.iter().collect();
        let vars: Vec<usize> = (0..14).collect();
        let (each, sampled) = component_settings(&m.options, &vars, &refs);
        assert_eq!((each.len(), sampled), (16_384, false));
        let defaults = m.options.iter().map(|o| (o.key.as_str(), o.default)).collect();
        let start = std::time::Instant::now();
        let (best, failed) = largest(&m, &refs, &defaults, &each);
        assert!(start.elapsed().as_secs() < 30, "{:?}", start.elapsed());
        assert!(failed.is_empty());
        // Short and one Taken per item; each Taken is largest (1 - 1 = 0) where all are on.
        assert_eq!(best.len(), 301);
        let all_on = each.iter().position(|s| s.iter().all(|(_, v)| *v == 1)).unwrap();
        assert_eq!(best[&Sum::Taken("i7")], all_on);
        assert_eq!(best[&Sum::Short], 0, "every setting leaves 0 short; the first is kept");
    }
}
