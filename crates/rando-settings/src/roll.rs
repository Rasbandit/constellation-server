//! Surprise resolution (design doc 20 section 2.10): a settled file's surprises, blocks and
//! placement draws, drawn for one seat of one seed.
//!
//! Canonical JSON is the input, so it reproduces a roll with the seed alone: it carries each
//! rule's and placement's stream under `streams`. Two files with the same hash can still roll
//! apart, since the hash leaves `streams` out and the same block written in a preset or in the
//! file draws from a different stream (doc 20 section 2.10 names streams by layer). Every draw
//! comes from a sub-stream of the seed named `settings/<seat>/<key>` for an option, and
//! `settings/<seat>/<layer>/block/<n>` or `.../place/<n>` for a block or a placement
//! ([`Streams`]). So adding a surprise to one option never moves another option's draw.
//! Cosmetic options and blocks are left as they are: they are drawn on the player's device.
//!
//! What the order is: blocks run in order, each drawing the options it tests first (the draw
//! is final), then every surprise still left is drawn, then the results are checked against
//! the options' own limits (a `+=` can overfill a list). Placements get their chance and
//! their item draws here; where each copy lands is drawn by the generator from the same
//! stream, as the fill starts, since only it knows which places exist and are free (2.11).

use alloc::borrow::ToOwned;
use alloc::collections::BTreeSet;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use serde_json::{Map, Value, json};
use spec_rng::SpecRng;

use crate::ast::Op;
use crate::canon::{apply, hash};
use crate::schema::{EARLY_PLACES, Kind, LATER_PLACES, Of, Opt, Schema};

/// One `place` line, rolled.
#[derive(Debug, Clone)]
pub struct Place {
    /// The canonical record (doc 20 section 6).
    pub line: Value,
    /// Its chance passed.
    pub applies: bool,
    /// The items it takes, groups expanded, each with its copies (`None` for `x all`); drawn
    /// when the line draws them. Empty when it does not apply.
    pub items: Vec<(String, Option<i64>)>,
    /// Its candidate places, groups expanded and sorted; `early_places` and `later_places`
    /// stay as names, known only once the fill starts.
    pub places: Vec<String>,
    /// The rest of its stream, for the position draws.
    pub rng: SpecRng,
}

impl Place {
    /// Without `if_possible`: a placement that cannot be kept refuses the seed.
    #[must_use]
    pub fn strict(&self) -> bool {
        !self.if_possible()
    }
    /// With `if_possible`.
    #[must_use]
    pub fn if_possible(&self) -> bool {
        self.line["if_possible"] == true
    }
    /// With `copy`: new copies, each replacing one filler item.
    #[must_use]
    pub fn copy(&self) -> bool {
        self.line["copy"] == true
    }
}

/// A settled file rolled for one seat of one seed.
#[derive(Debug, Clone)]
pub struct Rolled {
    /// The seed number.
    pub seed: u64,
    /// The seat.
    pub seat: u32,
    /// Every non-cosmetic option, resolved, in canonical form.
    pub options: Map<String, Value>,
    /// The value drawn for each surprise, by key.
    pub drawn: Map<String, Value>,
    /// Whether each entry of canonical JSON's `rules` applied, in order.
    pub rules: Vec<bool>,
    /// The `place` lines, in order.
    pub place: Vec<Place>,
    settled: Value,
    hash: String,
}

/// A value of an option of kind `k` that is a surprise spec rather than a plain value: plain
/// values are objects only for counts and records, which take no surprise.
fn is_surprise(k: &Kind, v: &Value) -> bool {
    v.is_object() && !matches!(k, Kind::Counts { .. } | Kind::Record(_))
}

struct R<'a> {
    s: &'a Schema,
    root: [u8; 32],
    seat: u32,
}

impl R<'_> {
    fn stream(&self, name: &str) -> SpecRng {
        let path = format!("settings/{}/{name}", self.seat);
        SpecRng::from_seed(spec_rng::named(&self.root, path.as_bytes()))
    }

    /// `between(lo, hi)`, the one bounded draw every form uses.
    fn int(rng: &mut SpecRng, lo: i64, hi: i64) -> Result<i64, String> {
        rng.between(lo, hi).ok_or_else(|| format!("no whole number from {lo} to {hi}"))
    }

    /// An index into a list of `n`.
    fn index(rng: &mut SpecRng, n: usize) -> Result<usize, String> {
        let hi = i64::try_from(n).map_err(|_| "a list too long to draw from")? - 1;
        usize::try_from(Self::int(rng, 0, hi)?).map_err(|_| "an empty list to draw from".into())
    }

    /// The value `spec` draws for option `o`.
    fn draw(&self, o: &Opt, spec: &Value, rng: &mut SpecRng) -> Result<Value, String> {
        let Some((form, a)) = spec.as_object().and_then(|m| m.iter().next()) else {
            return Ok(spec.clone());
        };
        let bad = || format!("'{}' holds a surprise of a shape it cannot take: {spec}", o.key);
        match form.as_str() {
            "any" => match &o.kind {
                Kind::Toggle => Ok(json!(Self::int(rng, 0, 1)? == 1)),
                Kind::Choice { values, .. } => Ok(json!(values[Self::index(rng, values.len())?])),
                Kind::Range { min, max, .. } => Ok(json!(Self::int(rng, *min, *max)?)),
                Kind::Set { of, count, copies } => {
                    let pool: BTreeSet<String> = match of {
                        Of::Words(w) => w.iter().cloned().collect(),
                        Of::Items => self.s.items.keys().cloned().collect(),
                        Of::Places => self.s.places.clone(),
                        Of::Links => return Err(bad()),
                    };
                    Self::subset(pool, None, *count, *copies, rng)
                }
                _ => Err(bad()),
            },
            "one_of" => {
                let list = a.as_array().filter(|l| !l.is_empty()).ok_or_else(bad)?;
                let pick = &list[Self::index(rng, list.len())?];
                self.draw(o, pick, rng)
            }
            "chance" => {
                let roll = Self::int(rng, 1, 100)?;
                let mut total = 0;
                for e in a.as_array().ok_or_else(bad)? {
                    total += e[1].as_i64().ok_or_else(bad)?;
                    if total >= roll {
                        return self.draw(o, &e[0], rng);
                    }
                }
                Err(bad())
            }
            "between" => {
                let (lo, hi) = (a[0].as_i64().ok_or_else(bad)?, a[1].as_i64().ok_or_else(bad)?);
                let mut u = || Self::int(rng, lo, hi);
                Ok(json!(match a.get(2).and_then(Value::as_str) {
                    None => u()?,
                    Some("low") => u()?.min(u()?),
                    Some("high") => u()?.max(u()?),
                    // In i128: two draws near the i64 edges cannot overflow.
                    Some("middle") => {
                        let sum = i128::from(u()?) + i128::from(u()?);
                        i64::try_from(sum.div_euclid(2)).map_err(|_| bad())?
                    }
                    Some(_) => return Err(bad()),
                }))
            }
            "some_of" => {
                let Kind::Set { of, count, copies } = &o.kind else { return Err(bad()) };
                let pool = self.pool(of, &a["names"])?;
                let size = match &a["size"] {
                    Value::String(s) if s == "any" => None,
                    v => Some((v[0].as_i64().ok_or_else(bad)?, v[1].as_i64().ok_or_else(bad)?)),
                };
                Self::subset(pool, size, *count, *copies, rng)
            }
            _ => Err(bad()),
        }
    }

    /// The names `names` stand for in a list of `of`, groups expanded, a name reached twice
    /// counted once.
    fn pool(&self, of: &Of, names: &Value) -> Result<BTreeSet<String>, String> {
        let mut pool = BTreeSet::new();
        for n in names.as_array().into_iter().flatten().filter_map(Value::as_str) {
            pool.extend(self.s.members(of, n).ok_or_else(|| format!("no name '{n}' here"))?);
        }
        Ok(pool)
    }

    /// A uniform subset of `pool` (2.10, `some_of`): the size first, over `size` or, for
    /// `any`, the option's own count limits, then a partial Fisher-Yates shuffle of the pool in
    /// byte order. Sorted, as canonical JSON keeps lists.
    fn subset(
        pool: BTreeSet<String>,
        size: Option<(i64, i64)>,
        count: Option<(u64, u64)>,
        copies: bool,
        rng: &mut SpecRng,
    ) -> Result<Value, String> {
        let mut pool: Vec<String> = pool.into_iter().collect();
        let n = i64::try_from(pool.len()).map_err(|_| "a list too long to draw from")?;
        let (lo, hi) = size.unwrap_or_else(|| {
            let (lo, hi) = count.unwrap_or((0, u64::MAX));
            (i64::try_from(lo).unwrap_or(i64::MAX), i64::try_from(hi).unwrap_or(i64::MAX).min(n))
        });
        let k = usize::try_from(Self::int(rng, lo, hi)?).map_err(|_| "a negative size")?;
        let last = n - 1;
        for i in 0..k {
            let at = i64::try_from(i).map_err(|_| "a list too long to draw from")?;
            let j = usize::try_from(Self::int(rng, at, last)?).map_err(|_| "a bad index")?;
            pool.swap(i, j);
        }
        pool.truncate(k);
        pool.sort();
        Ok(Value::Array(
            pool.into_iter().map(|x| if copies { json!([x, 1]) } else { json!(x) }).collect(),
        ))
    }

    /// The items a `place` line takes: its written list with groups expanded, or its draw.
    fn items(&self, spec: &Value, rng: &mut SpecRng) -> Result<Vec<(String, Option<i64>)>, String> {
        let mut out = Vec::new();
        if let Some(list) = spec.as_array() {
            for e in list {
                let name = e[0].as_str().unwrap_or("");
                let n = e[1].as_i64();
                let members =
                    self.s.members(&Of::Items, name).ok_or_else(|| format!("no item '{name}'"))?;
                out.extend(members.into_iter().map(|m| (m, n)));
            }
            return Ok(out);
        }
        // A draw over items: one name (`one_of`, `chance`), or several (`some_of`).
        let items = Opt {
            key: "place".into(),
            kind: Kind::Set { of: Of::Items, count: None, copies: false },
            label: None,
            scope: crate::schema::Scope::Seed,
            section: None,
            default: Value::Null,
            needs_offer: false,
            aliases: &[],
        };
        let drawn = match self.draw(&items, spec, rng)? {
            Value::Array(a) => a,
            one => Vec::from([one]),
        };
        // shortcut: a drawn group name places one copy of each member; doc 20 does not say.
        for n in drawn.iter().filter_map(Value::as_str) {
            let members = self.s.members(&Of::Items, n).ok_or_else(|| format!("no item '{n}'"))?;
            out.extend(members.into_iter().map(|m| (m, Some(1))));
        }
        Ok(out)
    }

    /// A rolled value checked against its option's own limits (2.10 step 4 and 2.12 rule 3).
    fn limits(&self, key: &str, v: &Value) -> Result<(), String> {
        let label = self.s.label(key);
        let Some(o) = self.s.options.get(key) else { return Ok(()) };
        match (&o.kind, v) {
            (Kind::Set { count: Some((lo, hi)), .. }, Value::Array(a)) => {
                let n = a.len() as u64;
                if n < *lo || n > *hi {
                    return Err(format!(
                        "settings.out_of_range: '{label}' takes {lo} to {hi} entries, and after the blocks it holds {n}."
                    ));
                }
            }
            (Kind::Counts { min, max, .. }, Value::Object(m)) => {
                if let Some((k, n)) =
                    m.iter().find(|(_, n)| n.as_i64().is_none_or(|n| n < *min || n > *max))
                {
                    return Err(format!(
                        "settings.out_of_range: '{label}' takes {min} to {max} for each name, and after the blocks '{k}' is {n}."
                    ));
                }
            }
            _ => {}
        }
        Ok(())
    }
}

/// Canonical JSON `j` (a settled file, [`crate::canon::Settled::json`]) rolled for seat
/// `seat` of seed number `seed`, against its world `s`.
///
/// # Errors
/// A rolled value outside its option's limits, or canonical JSON this crate did not write.
pub fn roll(j: &Value, s: &Schema, seed: u64, seat: u32) -> Result<Rolled, String> {
    let r = R { s, root: spec_rng::root(seed), seat };
    let opt = |k: &str| s.options.get(k).ok_or_else(|| format!("no option '{k}' in {}", s.world));
    let mut options = j["options"].as_object().cloned().unwrap_or_default();
    let mut pending = j["surprise"].as_object().cloned().unwrap_or_default();
    let mut drawn = Map::new();
    let mut draw_key = |k: &str,
                        options: &mut Map<String, Value>,
                        pending: &mut Map<String, Value>|
     -> Result<(), String> {
        if let Some(spec) = pending.remove(k) {
            let v = r.draw(opt(k)?, &spec, &mut r.stream(k))?;
            drawn.insert(k.to_owned(), v.clone());
            options.insert(k.to_owned(), v);
        }
        Ok(())
    };
    let names = |k: &str| -> Vec<String> {
        j["streams"][k]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|x| x.as_str().map(ToOwned::to_owned))
            .collect()
    };
    let (rule_streams, place_streams) = (names("rules"), names("place"));
    let len = |k: &str| j[k].as_array().map_or(0, Vec::len);
    if rule_streams.len() != len("rules") || place_streams.len() != len("place") {
        return Err("canonical JSON has a rule or placement without its stream (`streams`)".into());
    }
    let mut rules = Vec::new();
    for (b, name) in j["rules"].as_array().into_iter().flatten().zip(&rule_streams) {
        let when = b["when"].as_array().cloned().unwrap_or_default();
        for c in &when {
            draw_key(c[0].as_str().unwrap_or(""), &mut options, &mut pending)?;
        }
        let mut holds =
            when.iter().all(|c| options.get(c[0].as_str().unwrap_or("")) == Some(&c[1]));
        let chance = b["chance"].as_i64().unwrap_or(100);
        if holds && chance < 100 {
            holds = R::int(&mut r.stream(name), 1, 100)? <= chance;
        }
        rules.push(holds);
        if !holds {
            continue;
        }
        for (k, v) in b["set"].as_object().into_iter().flatten() {
            if is_surprise(&opt(k)?.kind, v) {
                options.remove(k);
                pending.insert(k.clone(), v.clone());
            } else {
                pending.remove(k);
                options.insert(k.clone(), v.clone());
            }
        }
        for (op, field) in [(Op::Add, "add"), (Op::Remove, "remove")] {
            for (k, d) in b[field].as_object().into_iter().flatten() {
                let cur = options.get(k).cloned().unwrap_or(Value::Null);
                options.insert(k.clone(), apply(&cur, op, d));
            }
        }
    }
    let left: Vec<String> = pending.keys().cloned().collect();
    for k in &left {
        draw_key(k, &mut options, &mut pending)?;
    }
    for (k, v) in &options {
        r.limits(k, v)?;
    }
    let mut place = Vec::new();
    for (p, name) in j["place"].as_array().into_iter().flatten().zip(&place_streams) {
        let mut rng = r.stream(name);
        let chance = p["chance"].as_i64().unwrap_or(100);
        let applies = chance >= 100 || R::int(&mut rng, 1, 100)? <= chance;
        let items = if applies { r.items(&p["items"], &mut rng)? } else { Vec::new() };
        let mut places = BTreeSet::new();
        for n in p["places"].as_array().into_iter().flatten().filter_map(Value::as_str) {
            if n == EARLY_PLACES || n == LATER_PLACES {
                places.insert(n.to_owned());
                continue;
            }
            places.extend(s.members(&Of::Places, n).ok_or_else(|| format!("no place '{n}'"))?);
        }
        place.push(Place {
            line: p.clone(),
            applies,
            items,
            places: places.into_iter().collect(),
            rng,
        });
    }
    Ok(Rolled {
        seed,
        seat,
        options,
        drawn,
        rules,
        place,
        settled: j.clone(),
        hash: hash(j, s.sidecar),
    })
}

impl Rolled {
    /// What `rando settings roll` prints: the resolved options and every draw, with the rules
    /// and placements marked as applied or not. Cosmetic options stay as written (`looks`):
    /// the player's device draws them.
    #[must_use]
    pub fn json(&self) -> Value {
        let j = &self.settled;
        let rules: Vec<Value> = j["rules"]
            .as_array()
            .into_iter()
            .flatten()
            .zip(&self.rules)
            .map(|(b, a)| {
                let mut b = b.clone();
                b["applied"] = json!(a);
                b
            })
            .collect();
        let place: Vec<Value> = self
            .place
            .iter()
            .map(|p| {
                let mut v = p.line.clone();
                v["applies"] = json!(p.applies);
                let take: Vec<Value> = p
                    .items
                    .iter()
                    .map(|(n, c)| json!([n, c.map_or(json!("all"), |c| json!(c))]))
                    .collect();
                v["take"] = json!(take);
                v["at"] = json!(p.places);
                v
            })
            .collect();
        let mut out = json!({
            "format": "rolled/1",
            "world": j["world"],
            "version": j["version"],
            "hash": self.hash,
            "seed": self.seed,
            "seat": self.seat,
            "options": self.options,
            "drawn": self.drawn,
            "rules": rules,
            "place": place,
            "connect": j["connect"],
            "pin": j["pin"],
            "looks": j["looks"],
        });
        if let Some(p) = j.get("player") {
            out["player"] = p.clone();
        }
        out
    }
}

#[cfg(test)]
mod tests;
