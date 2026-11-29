//! A world's rules as bit rules, where they fit: an OR of terms, each a set of atoms and time
//! windows that must all hold. An atom is "at least n of this item", "this counter
//! (or group sum) is at least n", "this region is reached", or a comparison over options and
//! rolls alone, which a seed decides once. A solve keeps one bit per atom and answers such a
//! rule with a few bit tests. A threshold over `max`, `min`, a constant sum or a product passes
//! into its operands (`Builder::at_least`). A rule of any other shape, of more than
//! `rando_limits::RULE_BITS_MAX_TERMS` terms or of a term of more than
//! `rando_limits::RULE_BITS_MAX_TERM_TESTS` tests, stays bytecode, and so does every rule once the
//! world holds `rando_limits::RULE_BITS_MAX_WORLD_TESTS` tests.
//!
//! Built once per loaded world from its bytecode ([`Bits::of`]) and read by every player and
//! seed of it: a seed only evaluates the option atoms ([`Bits::statics`]). A room that clones
//! its worlds clones their bit rules with them.

use std::collections::HashMap;

use crate::section::{Node, node, operand};
use crate::world::World;

/// Atom kinds: what the value an atom's threshold is held against counts. An item's copies.
pub(crate) const ITEM: usize = 0;
/// A counter's value.
pub(crate) const COUNTER: usize = 1;
/// An item group's sum.
pub(crate) const GROUP: usize = 2;
/// Whether a region is reached (1 or 0).
pub(crate) const REGION: usize = 3;
/// An option-only rule of the bytecode, decided per seed (`idx` is its place in
/// [`Bits::statics`]).
pub(crate) const STATIC: usize = 4;

/// Classes of rule sites, as [`Bits::classes`] counts them: no atom a solve can change (a
/// constant, or options only), an AND/OR of "has the item", "the event fired" and "the region
/// is reached", the same with a count above one or a group sum, either with a time window, and
/// whatever stays bytecode.
pub const CLASSES: [&str; 5] = ["constant", "plain", "counted", "timed", "bytecode"];

/// One atom: the value of kind `kind` at index `idx` is at least `n`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct Atom {
    pub kind: u8,
    pub idx: u16,
    pub n: u16,
}

/// One way a rule holds: every test of `tests[at..at + n]` passes. A test is an atom bit that
/// must be set or, with [`TIME`], a window of `times` the region's mask must have a slice of.
#[derive(Debug, Clone, Copy)]
struct Term {
    at: u32,
    n: u16,
}

/// Marks a test as a time window: the rest of it is the window's place in `times`.
const TIME: u16 = 1 << 15;
/// The largest threshold magnitude [`Builder::at_least`] lowers: far from both ends of `i64`,
/// where the bytecode's clamped arithmetic and the exact arithmetic could disagree.
const THRESHOLD_MAX: u64 = 1 << 62;

/// A rule's range for "stays bytecode".
const BYTECODE: (u32, u32) = (u32::MAX, 0);

/// Whether bit `b` of the atom set `set` is set.
#[inline]
pub(crate) fn bit(set: &[u64], b: u16) -> bool {
    set[usize::from(b >> 6)] >> (b & 63) & 1 == 1
}

/// Set (`on`) or clear bit `b` of the atom set `set`.
#[inline]
pub(crate) fn put(set: &mut [u64], b: u16, on: bool) {
    let (w, m) = (usize::from(b >> 6), 1u64 << (b & 63));
    if on {
        set[w] |= m;
    } else {
        set[w] &= !m;
    }
}

/// A world's bit rules.
#[derive(Debug, Clone)]
pub(crate) struct Bits {
    /// Per fact (site, then half-day, then the goal): its terms, or [`BYTECODE`].
    rules: Vec<(u32, u32)>,
    terms: Vec<Term>,
    /// Atom bits and time windows ([`TIME`]).
    tests: Vec<u16>,
    times: Vec<u64>,
    /// What each bit says.
    pub atoms: Vec<Atom>,
    /// Per kind of value a solve changes: where each index's atoms start in the list of
    /// (threshold, bit).
    by: [AtomIndex; 4],
    /// The option atoms: bit, and the offset of the option-only rule that decides it.
    pub statics: Vec<(u16, u32)>,
    /// Rule sites per class ([`CLASSES`]).
    pub classes: [u32; 5],
}

/// For one kind of value: where each index's atoms start, and the (threshold, bit) list.
type AtomIndex = (Vec<u32>, Vec<(u16, u16)>);

/// Heap bytes a vector holds.
pub(crate) fn vec_bytes<T>(x: &Vec<T>) -> usize {
    x.capacity() * size_of::<T>()
}

impl Bits {
    /// Heap bytes the bit rules hold (see `World::held_bytes`).
    pub(crate) fn heap_bytes(&self) -> usize {
        vec_bytes(&self.rules)
            + vec_bytes(&self.terms)
            + vec_bytes(&self.tests)
            + vec_bytes(&self.times)
            + vec_bytes(&self.atoms)
            + self.by.iter().map(|(a, b)| vec_bytes(a) + vec_bytes(b)).sum::<usize>()
            + vec_bytes(&self.statics)
    }
}

/// No bit rules: every rule stays bytecode.
pub(crate) static NONE: Bits = Bits {
    rules: Vec::new(),
    terms: Vec::new(),
    tests: Vec::new(),
    times: Vec::new(),
    atoms: Vec::new(),
    by: [const { (Vec::new(), Vec::new()) }; 4],
    statics: Vec::new(),
    classes: [0; 5],
};

/// A conjunction while compiling: its tests (atom bits and time windows), ascending.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
struct And {
    atoms: Vec<u16>,
}

struct Builder<'a> {
    w: &'a World,
    ids: HashMap<Atom, u16>,
    atoms: Vec<Atom>,
    statics: Vec<(u16, u32)>,
    /// Per option-only rule offset: its place in `statics`.
    fixed: HashMap<u32, usize>,
    times: Vec<u64>,
    /// Per def: not compiled yet, or its terms (`None`: stays bytecode).
    defs: Vec<Option<Option<Vec<And>>>>,
    /// Tests the defs' terms kept in `defs` may still hold: a def past it stays bytecode.
    room: usize,
}

impl Bits {
    /// The bit rules of a loaded world.
    pub fn of(w: &World) -> Self {
        Self::within(w, rando_limits::RULE_BITS_MAX_WORLD_TESTS)
    }

    /// [`Bits::of`] holding at most `budget` tests in all: a rule that would pass it stays
    /// bytecode, and once it is spent no further rule is compiled. The defs' terms kept while
    /// building have the same budget of their own.
    fn within(w: &World, budget: usize) -> Self {
        let mut b = Builder {
            w,
            ids: HashMap::new(),
            atoms: Vec::new(),
            statics: Vec::new(),
            fixed: HashMap::new(),
            times: Vec::new(),
            defs: vec![None; w.defs()],
            room: budget,
        };
        let mut out = Bits::clone(&NONE);
        let mut memo: HashMap<u32, ((u32, u32), usize)> = HashMap::new();
        let (sites, halves) = (w.site_count(), w.time.owned.map_or(0, |o| o.halves));
        let rules =
            (0..sites).map(|s| w.site(s).1).chain((0..halves).map(|h| w.half(h).1)).chain([w.goal]);
        for (fact, at) in rules.enumerate() {
            let (range, class) = *memo.entry(at).or_insert_with(|| {
                let fits = |t: &[And]| {
                    out.tests.len() + t.iter().map(|t| t.atoms.len()).sum::<usize>() <= budget
                };
                // Once the budget is spent no rule is compiled at all.
                let spent = out.tests.len() >= budget;
                let rule = if spent { None } else { b.dnf(at as usize) };
                match rule.filter(|(terms, _)| fits(terms)) {
                    Some((terms, _)) => (out.push(&terms), b.class(&terms)),
                    None => (BYTECODE, 4),
                }
            });
            out.rules.push(range);
            out.classes[class] += u32::from(fact < sites);
        }
        let sizes = [w.items(), w.counters(), w.groups(), w.regions()];
        for (kind, size) in sizes.into_iter().enumerate() {
            let mut of: Vec<(u16, u16, u16)> = (0u16..)
                .zip(&b.atoms)
                .filter(|(_, a)| usize::from(a.kind) == kind)
                .map(|(bit, a)| (a.idx, a.n, bit))
                .collect();
            of.sort_unstable();
            let at = |i: usize| of.partition_point(|x| usize::from(x.0) < i);
            out.by[kind] = (
                (0..=size).map(|i| u32::try_from(at(i)).unwrap_or(u32::MAX)).collect(),
                of.iter().map(|x| (x.1, x.2)).collect(),
            );
        }
        out.atoms = b.atoms;
        out.statics = b.statics;
        out.times = b.times;
        // The lists were grown by `push`: give back what they do not use.
        out.rules.shrink_to_fit();
        out.terms.shrink_to_fit();
        out.tests.shrink_to_fit();
        out.times.shrink_to_fit();
        out.atoms.shrink_to_fit();
        out.statics.shrink_to_fit();
        out
    }

    /// Append a rule's terms; its range in `terms`.
    fn push(&mut self, terms: &[And]) -> (u32, u32) {
        let at = |n: usize| u32::try_from(n).unwrap_or(u32::MAX);
        let first = at(self.terms.len());
        for t in terms {
            self.terms.push(Term {
                at: at(self.tests.len()),
                n: u16::try_from(t.atoms.len()).unwrap_or(u16::MAX),
            });
            self.tests.extend_from_slice(&t.atoms);
        }
        (first, at(self.terms.len()))
    }

    /// Whether fact `f` holds for the atom set `set` and region mask `t`; `None` when its rule
    /// stays bytecode.
    #[inline]
    pub fn holds(&self, set: &[u64], f: usize, t: u64) -> Option<bool> {
        let (a, z) = *self.rules.get(f)?;
        let terms = self.terms.get(a as usize..z as usize)?;
        Some(terms.iter().any(|term| {
            self.tests[term.at as usize..][..usize::from(term.n)].iter().all(|b| {
                if b & TIME == 0 {
                    bit(set, *b)
                } else {
                    t & self.times[usize::from(b & !TIME)] != 0
                }
            })
        }))
    }

    /// Words an atom set takes.
    pub fn words(&self) -> usize {
        self.atoms.len().div_ceil(64)
    }

    /// The value of kind `kind` at `idx` is now `v`: set and clear its atoms in `set`.
    #[inline]
    pub fn set(&self, set: &mut [u64], kind: usize, idx: usize, v: i64) {
        let (starts, list) = &self.by[kind];
        let (Some(a), Some(z)) = (starts.get(idx), starts.get(idx + 1)) else { return };
        for &(n, bit) in &list[*a as usize..*z as usize] {
            put(set, bit, v >= i64::from(n));
        }
    }

    /// Bytes the bit rules take (counted from the lists' lengths).
    pub fn bytes(&self) -> usize {
        let by: usize = self.by.iter().map(|(s, l)| s.len() * 4 + l.len() * 4).sum();
        let lists = self.rules.len() * 8 + self.terms.len() * 8 + self.tests.len() * 2;
        lists + self.times.len() * 8 + self.atoms.len() * 6 + self.statics.len() * 8 + by
    }
}

impl Builder<'_> {
    /// The one-atom rule; `None` when the atom bits no longer fit 16 bits.
    fn atom(&mut self, kind: usize, idx: u16, n: u16) -> Option<Vec<And>> {
        let a = Atom { kind: u8::try_from(kind).ok()?, idx, n };
        let bit = match self.ids.get(&a) {
            Some(bit) => *bit,
            None => {
                let bit = u16::try_from(self.atoms.len()).ok().filter(|b| *b < TIME)?;
                self.atoms.push(a);
                self.ids.insert(a, bit);
                bit
            }
        };
        Some(vec![And { atoms: vec![bit] }])
    }

    /// The atom of the option-only rule at `pc`.
    fn fixed(&mut self, pc: usize) -> Option<Vec<And>> {
        let pc = u32::try_from(pc).ok()?;
        let at = self.fixed.get(&pc).copied().unwrap_or(self.statics.len());
        let terms = self.atom(STATIC, u16::try_from(at).ok()?, 1)?;
        if at == self.statics.len() {
            self.statics.push((terms[0].atoms[0], pc));
            self.fixed.insert(pc, at);
        }
        Some(terms)
    }

    /// The class of a compiled rule ([`CLASSES`]).
    fn class(&self, terms: &[And]) -> usize {
        let tests = || terms.iter().flat_map(|t| &t.atoms);
        let mut atoms = tests().map(|b| self.atoms[usize::from(*b)]);
        let kind = |a: &Atom, k: usize| usize::from(a.kind) == k;
        if tests().any(|b| b & TIME != 0) {
            3
        } else if atoms.clone().all(|a| kind(&a, STATIC)) {
            0
        } else {
            1 + usize::from(atoms.any(|a| a.n > 1 || kind(&a, GROUP)))
        }
    }

    /// `a` or `b`; `None` past the term cap.
    fn or(mut a: Vec<And>, b: Vec<And>) -> Option<Vec<And>> {
        for t in b {
            if !a.contains(&t) {
                a.push(t);
            }
        }
        (a.len() <= rando_limits::RULE_BITS_MAX_TERMS).then_some(a)
    }

    /// `a` and `b`; `None` past the term cap, or for a term past the cap on its tests.
    fn and(a: &[And], b: &[And]) -> Option<Vec<And>> {
        if a.len() * b.len() > rando_limits::RULE_BITS_MAX_TERMS {
            return None;
        }
        let mut out = Vec::new();
        for x in a {
            for y in b {
                let mut atoms = [x.atoms.as_slice(), &y.atoms].concat();
                atoms.sort_unstable();
                atoms.dedup();
                if atoms.len() > rando_limits::RULE_BITS_MAX_TERM_TESTS {
                    return None;
                }
                let t = And { atoms };
                if !out.contains(&t) {
                    out.push(t);
                }
            }
        }
        Some(out)
    }

    /// The boolean node at `pc` as terms, and the offset after it; `None` for a shape that
    /// stays bytecode.
    fn dnf(&mut self, pc: usize) -> Option<(Vec<And>, usize)> {
        let w = self.w;
        let code = w.code();
        let (n, at) = node(code, pc, w.widths)?;
        Some(match n {
            Node::Const(v) => (if v { vec![And::default()] } else { Vec::new() }, at),
            Node::All(k, len) | Node::Any(k, len) => {
                let all = matches!(n, Node::All(..));
                let mut acc = if all { vec![And::default()] } else { Vec::new() };
                let mut p = at;
                for _ in 0..k {
                    let (d, e) = self.dnf(p)?;
                    p = e;
                    acc = if all { Self::and(&acc, &d)? } else { Self::or(acc, d)? };
                }
                (acc, at + usize::from(len))
            }
            Node::Has(i, c) if c >= 1 => (self.atom(ITEM, i, u16::from(c))?, at),
            Node::HasAny(k) => {
                let iw = w.widths.item;
                let mut acc = Vec::new();
                for j in 0..usize::from(k) {
                    let i = operand(code, at + j * usize::from(iw), iw)?;
                    acc = Self::or(acc, self.atom(ITEM, i, 1)?)?;
                }
                (acc, at + usize::from(k) * usize::from(iw))
            }
            Node::Cmp(o) => {
                let mid = self.skip(at)?;
                let end = self.skip(mid)?;
                // Options and rolls on both sides: the seed decides it.
                if self.fixed_ints(at, 2).is_some() {
                    return Some((self.fixed(pc)?, end));
                }
                let konst = |p: usize| match node(code, p, w.widths) {
                    Some((Node::Int(v), _)) => Some(i64::from(v)),
                    _ => None,
                };
                // `CMP_OPS` order: 2 lt, 3 le, 4 gt, 5 ge. A value against a constant floor.
                let (side, floor) = match (o, konst(at), konst(mid)) {
                    (5, _, Some(k)) => (at, k),
                    (4, _, Some(k)) => (at, k + 1),
                    (3, Some(k), _) => (mid, k),
                    (2, Some(k), _) => (mid, k + 1),
                    _ => return None,
                };
                (self.at_least(side, floor)?.0, end)
            }
            Node::TimeAny(m) => {
                let mask = w.mask(usize::from(m));
                let k = self.times.iter().position(|x| *x == mask).unwrap_or(self.times.len());
                if k == self.times.len() {
                    self.times.push(mask);
                }
                // A section holds at most 256 distinct masks.
                (vec![And { atoms: vec![TIME | u16::try_from(k).ok()?] }], at)
            }
            Node::Ref(d) => {
                let d = usize::from(d);
                if self.defs.get(d)?.is_none() {
                    let terms = self.dnf(w.def(d) as usize).map(|x| x.0);
                    // Kept until the build ends: within the budget, or the def stays bytecode.
                    let held = |t: &Vec<And>| t.iter().map(|t| t.atoms.len()).sum::<usize>();
                    let terms = terms.filter(|t| held(t) <= self.room);
                    self.room -= terms.as_ref().map_or(0, held);
                    self.defs[d] = Some(terms);
                }
                (self.defs[d].clone()??, at)
            }
            Node::Reach(r) => (self.atom(REGION, r, 1)?, at),
            // The loader allows `not` only over option-only rules: the seed decides it.
            Node::Not => {
                let (_, e) = self.dnf(at)?;
                (self.fixed(pc)?, e)
            }
            _ => return None,
        })
    }

    /// "The integer node at `pc` is at least `k`" as terms, and the offset after it. Every value
    /// a solve reads (copies, counters, group sums) is at least 0 and only grows, and the
    /// loader allows only operations that keep that order (`World::node_ok`), so a threshold
    /// passes into the operands: `max(a, b) >= k` is `a >= k` or `b >= k`, `min(a, b) >= k`
    /// is both, `a + c >= k` is `a >= k - c`, `a * f >= k` is `a >= ceil(k / f)` and
    /// `a / d >= k` is `a >= k * d` (`d > 0`). `None` for a sum of two values a solve changes
    /// and for options or rolls beside one (the bytecode answers those).
    ///
    /// That is the exact arithmetic; the bytecode clamps at the ends of `i64` (`Env::i`). The
    /// two agree on "at least `k`" at every node whose threshold is within [`THRESHOLD_MAX`]:
    /// a clamp compares as the exact value against any threshold inside the range, a product
    /// or quotient passes such a comparison on unchanged, and a sum's constants (at most 255
    /// of 16 bits, under 2^24) cannot carry a value clamped near an end back inside it. So
    /// every threshold on the way down is checked, and a rule that needs one past it stays
    /// bytecode.
    fn at_least(&mut self, pc: usize, k: i64) -> Option<(Vec<And>, usize)> {
        if k.unsigned_abs() > THRESHOLD_MAX {
            return None;
        }
        let w = self.w;
        let (n, at) = node(w.code(), pc, w.widths)?;
        let holds = |v: bool| if v { vec![And::default()] } else { Vec::new() };
        let read = |b: &mut Self, kind: usize, idx: u16| match u16::try_from(k) {
            _ if k <= 0 => Some(holds(true)),
            Ok(n) => b.atom(kind, idx, n),
            Err(_) => None,
        };
        Some(match n {
            Node::Int(v) => (holds(i64::from(v) >= k), at),
            Node::Count(i) => (read(self, ITEM, i)?, at),
            Node::Counter(c) => (read(self, COUNTER, c)?, at),
            Node::Group(g) => (read(self, GROUP, g)?, at),
            // No operands: the fold is 0 (`Env::i`).
            Node::Fold(_, 0) => (holds(0 >= k), at),
            Node::Fold(op @ (crate::section::op::MIN | crate::section::op::MAX), len) => {
                let all = op == crate::section::op::MIN;
                let mut acc = if all { holds(true) } else { Vec::new() };
                let mut p = at;
                for _ in 0..len {
                    let (d, e) = self.at_least(p, k)?;
                    p = e;
                    acc = if all { Self::and(&acc, &d)? } else { Self::or(acc, d)? };
                }
                (acc, p)
            }
            Node::Fold(crate::section::op::ADD, len) => {
                // Constants and at most one other operand.
                let (mut sum, mut other, mut p) = (0i64, None, at);
                for _ in 0..len {
                    let e = self.skip(p)?;
                    match node(w.code(), p, w.widths)? {
                        (Node::Int(v), _) => sum = sum.checked_add(i64::from(v))?,
                        _ if other.is_none() => other = Some(p),
                        _ => return None,
                    }
                    p = e;
                }
                let terms = match other {
                    Some(x) => self.at_least(x, k.checked_sub(sum)?)?.0,
                    None => holds(sum >= k),
                };
                (terms, p)
            }
            Node::Pair(op) => {
                let mid = self.skip(at)?;
                let end = self.skip(mid)?;
                let konst = |p: usize| match node(w.code(), p, w.widths) {
                    Some((Node::Int(v), _)) => Some(i64::from(v)),
                    _ => None,
                };
                let terms = match (op, konst(at), konst(mid)) {
                    (_, Some(a), Some(b)) => {
                        let v = if op == crate::section::op::MUL {
                            a.saturating_mul(b)
                        } else {
                            a.checked_div_euclid(b).unwrap_or(0)
                        };
                        holds(v >= k)
                    }
                    (crate::section::op::MUL, Some(f), None)
                    | (crate::section::op::MUL, None, Some(f)) => {
                        let x = if konst(at).is_some() { mid } else { at };
                        match f {
                            0 => holds(0 >= k),
                            // `ceil(k / f)` for any sign of `k`.
                            f if f > 0 => self.at_least(x, -(k.checked_neg()?.div_euclid(f)))?.0,
                            _ => return None,
                        }
                    }
                    (crate::section::op::DIV, None, Some(d)) if d > 0 => {
                        self.at_least(at, k.checked_mul(d)?)?.0
                    }
                    _ => return None,
                };
                (terms, end)
            }
            _ => return None,
        })
    }

    /// The offset after the integer node at `pc`.
    fn skip(&self, pc: usize) -> Option<usize> {
        let (n, at) = node(self.w.code(), pc, self.w.widths)?;
        match n {
            Node::Int(_)
            | Node::Count(_)
            | Node::Counter(_)
            | Node::Group(_)
            | Node::Opt(_)
            | Node::Roll(_) => Some(at),
            Node::Fold(_, k) => (0..k).try_fold(at, |p, _| self.skip(p)),
            Node::Pair(_) => self.skip(self.skip(at)?),
            _ => None,
        }
    }

    /// The offset after `k` integer nodes from `pc` that read options, rolls and constants only.
    fn fixed_ints(&self, mut pc: usize, k: usize) -> Option<usize> {
        for _ in 0..k {
            let (n, at) = node(self.w.code(), pc, self.w.widths)?;
            pc = match n {
                Node::Int(_) | Node::Opt(_) | Node::Roll(_) => at,
                Node::Fold(_, k) => self.fixed_ints(at, usize::from(k))?,
                Node::Pair(_) => self.fixed_ints(at, 2)?,
                _ => return None,
            };
        }
        Some(pc)
    }
}

#[cfg(test)]
mod tests {
    use super::{Bits, CLASSES, TIME};
    use crate::fill::Plan;
    use crate::fold::tests::{any_of, manifest_of, world, world_of};
    use serde_json::{Value, json};
    use spec_rng::SpecRng;

    /// Rule sites that stay bytecode, of a world's checks and its two events.
    fn bytecode(w: &crate::World) -> u32 {
        w.bits().classes[4]
    }

    /// A def of 40 `has` tests referred to from 50 sites that each add one test: copying the
    /// def's term into every site would hold 50 times 41 tests for a bytecode of about 90
    /// nodes, so a term past `rando_limits::RULE_BITS_MAX_TERM_TESTS` stays bytecode, the def and
    /// every site that refers to it. A def of 31 tests still fits with the site's own. Both
    /// decide what their bytecode decides. And a world stops at its budget of tests: the rules
    /// after it stay bytecode.
    #[test]
    fn a_long_def_copied_into_many_sites_and_a_world_past_its_budget_stay_bytecode() {
        assert_eq!(rando_limits::RULE_BITS_MAX_TERM_TESTS, 32, "the cap the defs are written for");
        let keys: Vec<String> =
            (0..60).map(|k| format!("x{k}")).chain(["c", "d"].map(String::from)).collect();
        let all = |n: usize| json!({"all": keys[..n].iter().map(|k| json!({"has": k})).collect::<Vec<_>>()});
        let defs = json!({"long": all(40), "fits": all(31)});
        let site = |d: &str, k: usize| json!({"all": [{"ref": d}, {"has": keys[40 + k % 20]}]});
        let rules: Vec<Value> =
            (0..50).map(|k| site("long", k)).chain((0..20).map(|k| site("fits", k))).collect();
        let (w, inst) = world_of(&keys, &defs, &rules);
        // 20 distinct rules over `long` (the 50 sites repeat them), none of them a bit rule.
        assert_eq!(bytecode(&w), 50);
        let bits = w.bits();
        // The 20 distinct rules over `fits`, the two events and the goal.
        assert_eq!(bits.tests.len(), 20 * 32 + 3);
        let plan = Plan::new(&w, &inst).unwrap();
        let plain = plan.clone().interpreted();
        for held in [31usize, 40, 45, 60] {
            let inv: Vec<u16> = (0..u16::try_from(held).unwrap()).collect();
            let (a, b) = (plan.solve(&w, &inv), plain.solve(&w, &inv));
            crate::reach::assert_same(&w, &a, &b, &format!("holding the first {held}"));
            let reached = (0..70).filter(|l| a.reached(*l)).count();
            assert_eq!(
                reached,
                [0, 0, 5 * 3 + 5, 70][[31, 40, 45, 60].iter().position(|h| *h == held).unwrap()]
            );
        }
        // The world's budget: 20 rules of 32 tests each, room for three of them.
        let small = Bits::within(&w, 100);
        assert_eq!(small.tests.len(), 3 * 32 + 3);
        assert_eq!(small.classes[4], 50 + 20 - 3);
        let set = vec![u64::MAX; small.words()];
        let by_bits = checks(&w).filter(|s| small.holds(&set, *s, 1).is_some()).count();
        assert_eq!(by_bits, 3);
    }

    /// The check sites of a world, in order.
    fn checks(w: &crate::World) -> impl Iterator<Item = usize> + '_ {
        (0..w.site_count()).filter(|s| w.site_place(*s).1 == crate::section::CHECKS)
    }

    /// A spent budget ends the work, not only the storing: no rule after it is compiled (its
    /// atoms are never made), and the defs' terms a build keeps are budgeted too, so a def past
    /// that budget stays bytecode with every site that refers to it.
    #[test]
    fn a_spent_budget_compiles_no_more_rules_and_keeps_no_more_def_terms() {
        let keys: Vec<String> =
            (0..150).map(|k| format!("x{k}")).chain(["c", "d"].map(String::from)).collect();
        // Five defs of 30 tests each; the first four are referred to only from rules of a
        // shape that stays bytecode, the fifth from a rule that is the def alone.
        let def = |d: usize| json!({"all": keys[d * 30..(d + 1) * 30].iter().map(|k| json!({"has": k})).collect::<Vec<_>>()});
        let defs: serde_json::Map<String, Value> =
            (0..5).map(|d| (format!("d{d}"), def(d))).collect();
        // A sum of two values a solve changes that is not a group sum stays bytecode.
        let odd =
            json!({"ge": [{"int": ["+", {"count": "c"}, {"int": ["max", {"count": "d"}, 0]}]}, 2]});
        let mut rules: Vec<Value> =
            (0..4).map(|d| json!({"all": [{"ref": format!("d{d}")}, odd]})).collect();
        rules.push(json!({"ref": "d4"}));
        let (w, _) = world_of(&keys, &Value::Object(defs), &rules);
        assert_eq!(bytecode(&w), 4, "with the world's own budget the fifth rule is a bit rule");
        // 100 tests: three defs of 30 are kept, the fourth and fifth are not, though the fifth
        // rule alone (30 tests) would fit what is stored.
        let small = Bits::within(&w, 100);
        assert_eq!(small.classes[4], 5);
        assert!(small.tests.len() <= 3, "{} tests: the events and the goal", small.tests.len());
        // Two tests: after the first two rules that fit, nothing is compiled, so no atom is made.
        let (w, _) = world(&["a", "b", "e", "f", "g"].map(|i| json!({"has": i})));
        assert!(w.bits().atoms.len() >= 7);
        assert_eq!(Bits::within(&w, 2).atoms.len(), 2);
    }

    /// A threshold over random arithmetic on `count(a)`: sums with constants (negative ones
    /// included), products and quotients by constants drawn from the ends of 16 bits, layered
    /// deep enough that the bytecode's values clamp at the ends of `i64` and thresholds pass
    /// near them. A third of the rules stack the layers in the order that reaches those ends
    /// (sums, then products, then a sum, then quotients), a third also pick quotients whose
    /// product with a 16-bit threshold is 2^63 exactly, and a third take any order.
    fn random_arithmetic(rng: &mut SpecRng) -> Value {
        let mut below = |n: usize| usize::try_from(rng.below(n as u64).unwrap_or(0)).unwrap_or(0);
        let adds = [-32768, -32767, -1, 0, 1, 2, 32767];
        let factors = [0, 1, 2, 3, 64, 16384, 32767];
        let divisors = [1, 2, 3, 64, 16384, 32767];
        let tops = [-32768, -32767, -1, 0, 1, 2, 3, 32767];
        let mode = below(3);
        let mut kinds: Vec<usize> = if mode < 2 {
            let mut v = vec![0; 1 + below(2)];
            v.extend(vec![1; below(6)]);
            v.extend(vec![0; 1 + below(2)]);
            v.extend(vec![2; if mode == 1 { 4 } else { below(6) }]);
            v
        } else {
            (0..1 + below(8)).map(|_| below(3)).collect()
        };
        kinds.truncate(14);
        // 2^15 * 2^6 * 2^42 = 2^63: quotients that carry a threshold to the very end.
        let mut edge = vec![64, 16384, 16384, 16384];
        let mut x = json!({"count": "a"});
        for k in kinds {
            x = match k {
                0 => {
                    let mut args = vec![json!("+"), x];
                    for _ in 0..1 + below(2) {
                        let c = adds[below(adds.len())];
                        args.insert(1 + below(args.len()), json!(c));
                    }
                    json!({"int": args})
                }
                1 => json!({"int": ["*", x, factors[below(factors.len())]]}),
                _ if mode == 1 && !edge.is_empty() => {
                    json!({"int": ["div", x, edge.swap_remove(below(edge.len()))]})
                }
                _ => json!({"int": ["div", x, divisors[below(divisors.len())]]}),
            };
        }
        let k = tops[below(tops.len())];
        match below(3) {
            0 => json!({"ge": [x, k]}),
            1 => json!({"gt": [x, k]}),
            _ => json!({"le": [k, x]}),
        }
    }

    /// Bits decide what the bytecode does on thousands of [`random_arithmetic`] thresholds,
    /// with 0 to 3 copies of the item held. Without the threshold bound of
    /// `Builder::at_least` this finds rules where the two disagree.
    #[test]
    fn random_arithmetic_thresholds_decide_as_their_bytecode_does() {
        let mut rng = SpecRng::from_u64(7);
        let (mut lowered, mut rules) = (0, 0);
        for round in 0..1500 {
            let batch: Vec<Value> = (0..8).map(|_| random_arithmetic(&mut rng)).collect();
            let keys: Vec<String> = ('a'..='j').map(String::from).collect();
            let (m, inst) = manifest_of(&keys, &json!({}), &batch);
            // A layer the loader refuses (a product past 16 bits, say) is not a rule to test.
            let Ok(w) = crate::World::load(&m) else { continue };
            rules += batch.len();
            lowered += batch.len() + 2 - bytecode(&w) as usize;
            let plan = Plan::new(&w, &inst).unwrap();
            let plain = plan.clone().interpreted();
            for copies in 0..=3usize {
                let held = vec![0u16; copies];
                let (a, b) = (plan.solve(&w, &held), plain.solve(&w, &held));
                let at = format!("round {round}, {copies} copies: {batch:?}");
                crate::reach::assert_same(&w, &a, &b, &at);
            }
        }
        assert!(rules > 8000 && lowered > rules / 4, "{lowered} of {rules} rules on bits");
    }

    /// Bits against bytecode on `rule` (check 0) with no `a` held, then one and two copies.
    fn same_as_bytecode(rule: Value) -> u32 {
        let (w, inst) = world(&[rule, json!({"has": "a"})]);
        let plan = Plan::new(&w, &inst).unwrap();
        let plain = plan.clone().interpreted();
        for held in [&[][..], &[0], &[0, 0]] {
            let (a, b) = (plan.solve(&w, held), plain.solve(&w, held));
            crate::reach::assert_same(&w, &a, &b, &format!("holding {held:?}"));
        }
        bytecode(&w)
    }

    /// The bytecode saturates at the ends of `i64`: a value the interpreter clamped to
    /// `i64::MIN` and then lowered by 1 stays `i64::MIN`, so a threshold at exactly `i64::MIN`
    /// (reached through divisions) holds there while the exact sum says it does not. The bit
    /// rules must not decide such a rule.
    #[test]
    fn a_sum_on_a_value_clamped_at_the_bottom_decides_as_the_bytecode() {
        // (count(a) - 32768) * 32767^4 is below i64::MIN for a few copies: it clamps.
        let mut b = json!({"int": ["+", {"count": "a"}, -32768]});
        for _ in 0..4 {
            b = json!({"int": ["*", b, 32767]});
        }
        let mut x = json!({"int": ["+", b, -1]});
        // -2^15 * 64 * 16384^3 = -2^63: the threshold at the sum.
        for d in [64, 16384, 16384, 16384] {
            x = json!({"int": ["div", x, d]});
        }
        same_as_bytecode(json!({"ge": [x, -32768]}));
    }

    /// The mirror at the top: (count(a) + 32767) * 32767^4 clamps to `i64::MAX`, and
    /// `1 + that - 32768` folds left to `i64::MAX - 32768` in the bytecode, below a threshold of
    /// `i64::MAX - 32767` that the exact sum meets. A bit rule that said "holds" here would let
    /// a fill count a location as reached that the bytecode does not reach.
    #[test]
    fn a_sum_on_a_value_clamped_at_the_top_decides_as_the_bytecode() {
        let mut x = json!({"int": ["+", {"count": "a"}, 32767]});
        for _ in 0..4 {
            x = json!({"int": ["*", x, 32767]});
        }
        let mut node = json!({"int": ["+", 1, x, -32768]});
        // Divisions and constants above it that carry a small top threshold down to
        // exactly i64::MAX - 32767 at the sum: each layer is div(node + c, 16384).
        let (mut k, d) = (i64::MAX - 32767, 16384i64);
        while k > 32767 {
            let c = -(k % d);
            node = json!({"int": ["div", {"int": ["+", node, c]}, d]});
            k = (k + c) / d;
        }
        same_as_bytecode(json!({"ge": [node, k]}));
    }

    /// Divisions multiply the threshold: -2^15 times 64 times 16384^3 is -2^63, which a
    /// product's ceiling cannot negate. The rule stays bytecode (no overflow in any build)
    /// and answers as it does.
    #[test]
    fn a_threshold_driven_to_the_end_of_i64_stays_bytecode() {
        let mut x = json!({"int": ["*", {"count": "a"}, 1]});
        for d in [64, 16384, 16384, 16384] {
            x = json!({"int": ["div", x, d]});
        }
        let (w, inst) = world(&[json!({"ge": [x, -32768]}), json!({"has": "a"})]);
        assert_eq!(bytecode(&w), 1);
        let plan = Plan::new(&w, &inst).unwrap();
        let plain = plan.clone().interpreted();
        for held in [&[][..], &[0], &[0, 0]] {
            let (a, b) = (plan.solve(&w, held), plain.solve(&w, held));
            crate::reach::assert_same(&w, &a, &b, &format!("holding {held:?}"));
            assert!(a.reached(0));
        }
    }

    /// The term cap at its edge: an OR of as many distinct atoms as the cap is a bit rule, of
    /// one more it is not.
    #[test]
    fn the_term_past_the_cap_stays_bytecode() {
        let cap = u32::try_from(rando_limits::RULE_BITS_MAX_TERMS).unwrap();
        let any = |n: u32| json!({"any": (1..=n).map(|k| json!({"has": "a", "n": k})).collect::<Vec<_>>()});
        let (w, inst) = world(&[any(cap), any(cap + 1)]);
        assert_eq!(bytecode(&w), 1);
        let none = vec![0u64; w.bits().words()];
        let by_bits: Vec<bool> =
            checks(&w).map(|s| w.bits().holds(&none, s, 1).is_some()).collect();
        assert_eq!(by_bits, [true, false]);
        let plan = Plan::new(&w, &inst).unwrap();
        let plain = plan.clone().interpreted();
        let (a, b) = (plan.solve(&w, &[0]), plain.solve(&w, &[0]));
        crate::reach::assert_same(&w, &a, &b, "one copy of a");
        assert!(a.reached(0) && a.reached(1));
    }

    /// More distinct atoms than 15 bits name: the atoms past the last bit are not made, their
    /// rules stay bytecode, and the solve decides what the bytecode decides.
    #[test]
    fn rules_past_the_last_atom_bit_stay_bytecode() {
        // 32,700 thresholds of the counter, then 30 of each of the ten items: 33,000 atoms asked
        // for (the events' two are among them), 232 more than there are bits.
        let counter = (1..=32_700).map(|k| json!({"ge": [{"counter": "lit"}, k]}));
        let has = ('a'..='j')
            .flat_map(|i| (1..=30).map(move |k| json!({"has": String::from(i), "n": k})));
        let rules: Vec<Value> = counter.chain(has).collect();
        let n = rules.len();
        let (w, inst) = world(&rules);
        assert_eq!(w.bits().atoms.len(), usize::from(TIME));
        assert_eq!(bytecode(&w), 232);
        let plan = Plan::new(&w, &inst).unwrap();
        let plain = plan.clone().interpreted();
        for inv in [vec![], vec![2u16], vec![2, 3]] {
            let (a, b) = (plan.solve(&w, &inv), plain.solve(&w, &inv));
            crate::reach::assert_same(&w, &a, &b, &format!("holding {inv:?}"));
            let reached = (0..u32::try_from(n).unwrap()).filter(|l| a.reached(*l)).count();
            // The counter's thresholds 1 and 2, and one copy of `c` and of `d`.
            assert_eq!(reached, 2 * inv.len());
        }
    }

    /// A random rule over the test world's items, counter, def, group sum and time windows.
    fn random_rule(rng: &mut SpecRng, depth: u32) -> Value {
        let mut below = |n: u64| usize::try_from(rng.below(n).unwrap_or(0)).unwrap_or(0);
        let item = |k: usize| String::from(char::from(b'a' + u8::try_from(k % 10).unwrap_or(0)));
        if depth > 0 && below(3) > 0 {
            let kids: Vec<Value> = (0..2 + below(2)).map(|_| random_rule(rng, depth - 1)).collect();
            let op = if rng.below(2) == Some(0) { "all" } else { "any" };
            return json!({op: kids});
        }
        let (x, y, n) = (item(below(10)), item(below(10)), 1 + below(3));
        let (cx, cy) = (json!({"count": x}), json!({"count": y}));
        match below(11) {
            // Thresholds over `max`, `min`, products, quotients and constant sums, which the
            // bit rules pass into their operands.
            7 => json!({"ge": [{"int": ["max", cx, {"int": ["min", cy, 2]}]}, n]}),
            8 => json!({"gt": [{"int": ["min", 3, {"int": ["max", cx, cy]}]}, n - 1]}),
            9 => json!({"le": [n, {"int": ["*", {"int": ["max", cx, cy]}, 2]}]}),
            10 => json!({"ge": [{"int": ["div", {"int": ["+", cx, 1]}, 2]}, n - 1]}),
            0 | 1 => json!({"has": x, "n": n}),
            2 => json!({"ge": [{"counter": "lit"}, 1 + n % 2]}),
            3 => json!({"ref": "d"}),
            4 => {
                json!({"ge": [{"int": ["+", {"count": x}, {"int": ["min", {"count": y}, 1]}]}, n]})
            }
            5 => json!({"x.time_any": if n == 1 { 1 } else { 3 }}),
            _ => json!({"gt": [{"count": x}, n - 1]}),
        }
    }

    /// Random rule trees, and random sequences of adding a copy and taking additions back
    /// (`Reach::undo_to`): after every step the state with bit rules holds what the state of
    /// the bytecode holds (thresholds above one, sums losing a copy and the counter going down
    /// included).
    #[test]
    fn random_rules_under_random_adds_and_undos_decide_as_their_bytecode_does() {
        let (mut by_bits, mut lost) = (0, 0);
        for seed in 1..=60u64 {
            let mut rng = SpecRng::from_u64(seed);
            let rules: Vec<Value> = (0..12).map(|_| random_rule(&mut rng, 3)).collect();
            let (w, inst) = world(&rules);
            by_bits += 14 - bytecode(&w);
            let plan = Plan::new(&w, &inst).unwrap();
            let plain = plan.clone().interpreted();
            let mut pick =
                |n: usize| usize::try_from(rng.below(n as u64).unwrap_or(0)).unwrap_or(0);
            let start: Vec<u16> = (0..pick(10)).map(|_| u16::try_from(pick(10)).unwrap()).collect();
            let (mut a, mut b) = (plan.solve(&w, &start), plain.solve(&w, &start));
            crate::reach::assert_same(&w, &a, &b, &format!("seed {seed}, start {start:?}"));
            a.keep_journal();
            b.keep_journal();
            let mut marks = Vec::new();
            for step in 0..40 {
                let what = if marks.is_empty() || pick(2) == 0 {
                    marks.push((a.mark(), b.mark()));
                    let i = u16::try_from(pick(10)).unwrap();
                    for r in [&mut a, &mut b] {
                        r.add(i, 1);
                        r.run();
                    }
                    format!("added {i}")
                } else {
                    let back = pick(marks.len());
                    let (ma, mb) = marks[back];
                    marks.truncate(back);
                    let before = (0..12).filter(|l| a.reached(*l)).count();
                    a.undo_to(ma);
                    b.undo_to(mb);
                    lost += usize::from((0..12).filter(|l| a.reached(*l)).count() < before);
                    format!("undone to mark {back}")
                };
                crate::reach::assert_same(&w, &a, &b, &format!("seed {seed}, step {step}: {what}"));
            }
        }
        assert!(by_bits > 300 && lost > 50, "{by_bits} bit rules, {lost} undos that lost a check");
    }

    /// `{"int": ["*", {"count": k}, w]}`, weight on either side.
    fn times(c: Value, w: i64, first: bool) -> Value {
        if first { json!({"int": ["*", w, c]}) } else { json!({"int": ["*", c, w]}) }
    }

    /// `["+", terms...] >= n`.
    fn sum_at_least(terms: &[Value], n: i64) -> Value {
        let mut t = vec![json!("+")];
        t.extend_from_slice(terms);
        json!({"ge": [{"int": t}, n]})
    }

    /// A weighted sum of copies is one group atom, so no rule of it stays bytecode, and it
    /// holds from its threshold on: at the boundary, with a weight first, a cap, a zero
    /// weight, many copies and the largest weight. The `plain` solve reads the same group
    /// sums through the bytecode, so it is not an independent oracle: the `want` table is
    /// (the rescanning twin is in the random test below).
    #[test]
    fn weighted_sums_are_one_group_atom_that_holds_at_its_threshold() {
        let c = |k: &str| json!({"count": k});
        let rules = [
            sum_at_least(&[times(c("a"), 3, false), times(c("b"), 2, false)], 7),
            sum_at_least(&[times(json!({"int": ["min", c("c"), 1]}), 5, true), c("e")], 6),
            sum_at_least(&[times(c("f"), 0, false), c("g")], 1),
            sum_at_least(&[times(c("h"), 100, false), times(c("i"), 0, true)], 20_000),
            sum_at_least(&[times(c("j"), 32_767, false), c("a")], 32_767),
        ];
        let (w, inst) = world(&rules);
        assert_eq!(bytecode(&w), 0, "every weighted sum is a bit rule");
        let plan = Plan::new(&w, &inst).unwrap();
        let plain = plan.clone().interpreted();
        let (a, b, cc, e, f, g, h, i, j) = (0u16, 1, 2, 4, 5, 6, 7, 8, 9);
        let cases: Vec<(Vec<u16>, [bool; 5])> = vec![
            (vec![], [false; 5]),
            (vec![a, a], [false; 5]),
            (vec![b, b, b], [false; 5]),
            (vec![a, b, b], [true, false, false, false, false]),
            (vec![a, a, b], [true, false, false, false, false]),
            (vec![cc, cc], [false; 5]),
            (vec![cc, e], [false, true, false, false, false]),
            (vec![f; 50], [false; 5]),
            (vec![g], [false, false, true, false, false]),
            ([vec![h; 199], vec![i; 300]].concat(), [false; 5]),
            (vec![h; 200], [false, false, false, true, false]),
            (vec![j], [false, false, false, false, true]),
        ];
        for (inv, want) in cases {
            let (x, y) = (plan.solve(&w, &inv), plain.solve(&w, &inv));
            crate::reach::assert_same(&w, &x, &y, &format!("holding {inv:?}"));
            let got: Vec<bool> = (0..5).map(|l| x.reached(l)).collect();
            assert_eq!(got, want, "holding {inv:?}");
        }
    }

    /// One item named many times in a sum is one member with the weights added, so a copy of
    /// it is one step in its group (one entry in its index), and the sum still decides what its
    /// rescanning twin decides. One item under two caps is no single member: that sum stays
    /// bytecode.
    #[test]
    fn an_item_named_many_times_is_one_member_of_its_group() {
        let c = |k: &str| json!({"count": k});
        let many: Vec<Value> = [vec![times(c("a"), 3, false); 200], vec![c("b")]].concat();
        let twin = [many.clone(), vec![json!(0)]].concat();
        let capped = json!({"int": ["min", c("c"), 1]});
        let rules = [
            sum_at_least(&many, 601),
            sum_at_least(&twin, 601),
            sum_at_least(&[c("c"), capped], 3),
        ];
        let (w, inst) = world(&rules);
        assert_eq!(bytecode(&w), 2, "the twin and the two caps");
        assert_eq!(w.groups(), 1);
        assert_eq!(w.item_groups(0).len(), 1, "one entry for `a`");
        assert_eq!(w.group_members(0).collect::<Vec<_>>(), [(0, None, 600), (1, None, 1)]);
        let plan = Plan::new(&w, &inst).unwrap();
        for (inv, want) in [
            (vec![], [false, false, false]),
            (vec![0u16], [false, false, false]),
            (vec![0, 1], [true, true, false]),
            (vec![2], [false, false, false]),
            (vec![2, 2], [false, false, true]),
        ] {
            let r = plan.solve(&w, &inv);
            assert_eq!((0..3).map(|l| r.reached(l)).collect::<Vec<_>>(), want, "holding {inv:?}");
        }
    }

    /// The compiler refuses a weight that is negative, not an integer or past
    /// `rando_limits::RULE_WEIGHT_MAX`, and a group past `rando_limits::RULE_GROUP_MAX_MEMBERS` members.
    #[test]
    fn weighted_sums_refuse_bad_weights_and_oversized_groups() {
        let keys: Vec<String> = ('a'..='j').map(String::from).collect();
        let load = |rule: Value| {
            let (m, _) = manifest_of(&keys, &json!({}), &[rule]);
            crate::World::load(&m).map(|_| ())
        };
        let weighted = |w: Value| json!({"ge": [{"int": ["+", {"int": ["*", {"count": "a"}, w]}, {"count": "b"}]}, 1]});
        assert_eq!(rando_limits::RULE_WEIGHT_MAX, 32_767);
        assert!(load(weighted(json!(32_767))).is_ok());
        for bad in [json!(-1), json!(1.5), json!(32_768), json!("2"), json!(null)] {
            assert!(load(weighted(bad.clone())).is_err(), "weight {bad}");
        }
        let members = |n: usize| sum_at_least(&vec![json!({"count": "a"}); n], 1);
        assert!(load(members(rando_limits::RULE_GROUP_MAX_MEMBERS)).is_ok());
        let e = load(members(rando_limits::RULE_GROUP_MAX_MEMBERS + 1)).unwrap_err();
        assert!(e.contains("members"), "{e}");
    }

    /// The loader checks the item groups as untrusted bytes: a weights list of the wrong
    /// length, a truncated one, bytes after it, weights past what merged terms can add up to
    /// (`RULE_WEIGHT_MAX` times `RULE_GROUP_MAX_MEMBERS` in a group), a list of only 1s (the
    /// world without the list, a second encoding) and an item named twice in one group are
    /// refused; the compiler's own lists load.
    #[test]
    fn the_loader_refuses_bad_weight_lists() {
        use crate::section::{HEADER, put_packed, sub};
        let keys: Vec<String> = ('a'..='j').map(String::from).collect();
        let rule =
            sum_at_least(&[times(json!({"count": "a"}), 3, false), json!({"count": "b"})], 4);
        let (m, _) = manifest_of(&keys, &json!({}), &[rule]);
        let (rules, game) = crate::section::sections(&m).unwrap();
        // The item groups are the last subsection: starts, items, caps, then weights.
        let d = HEADER + sub::GROUPS * 8;
        let at = u32::from_le_bytes(rules[d..d + 4].try_into().unwrap()) as usize;
        let lists = |items: &[u32], weights: Option<&[u32]>| {
            let mut g = Vec::new();
            put_packed(&mut g, &[0, u32::try_from(items.len()).unwrap()]);
            put_packed(&mut g, items);
            put_packed(&mut g, &vec![0; items.len()]);
            if let Some(w) = weights {
                put_packed(&mut g, w);
            }
            g
        };
        assert_eq!(rules[at..], lists(&[0, 1], Some(&[3, 1])), "the compiler's lists");
        let load = |g: &[u8]| {
            let mut r = rules[..at].to_vec();
            r.extend_from_slice(g);
            r[d + 4..d + 8].copy_from_slice(&u32::try_from(g.len()).unwrap().to_le_bytes());
            crate::World::from_parts(r, game.clone(), None).map(|_| ())
        };
        let with = |list: &[u32]| load(&lists(&[0, 1], Some(list)));
        assert!(with(&[3, 1]).is_ok());
        assert!(with(&[0, 32_767]).is_ok());
        assert!(with(&[3]).is_err(), "one weight for two members");
        assert!(with(&[3, 1, 1]).is_err(), "three weights for two members");
        // Merged terms make any weight up to the group's total legal (2 x 16,384 is 32,768),
        // so the cap is on the total.
        let total = rando_limits::RULE_WEIGHT_MAX
            * i64::try_from(rando_limits::RULE_GROUP_MAX_MEMBERS).unwrap();
        let total = u32::try_from(total).unwrap();
        assert!(with(&[total, 0]).is_ok());
        assert!(with(&[total, 1]).is_err(), "a weight past the cap");
        assert!(with(&[1, 1]).is_err(), "only 1s: the world without the list");
        assert!(load(&lists(&[0, 1], None)).is_ok(), "no list: every weight 1");
        let full = lists(&[0, 1], Some(&[3, 1]));
        assert!(load(&full[..full.len() - 1]).is_err(), "truncated");
        assert!(load(&[full.clone(), vec![0]].concat()).is_err(), "a byte after the lists");
        assert!(load(&lists(&[0, 0], Some(&[3, 1]))).is_err(), "an item twice in one group");
        assert!(load(&lists(&[0, 0], None)).is_err(), "an item twice, unweighted");
    }

    /// A random weighted sum over the test world's items, and its twin with a trailing `0`
    /// term, which the compiler leaves as plain bytecode that sums every term again on every
    /// read: the oracle the incremental group sums are held against. Half the sums have small
    /// weights and thresholds; the other half weights up to `rando_limits::RULE_WEIGHT_MAX` and a
    /// threshold up to the sum at two copies of each term (capped at the largest literal), so
    /// thresholds near what is reachable are drawn. An item keeps one cap within a sum, and an
    /// item named twice is merged into one member.
    fn random_weighted(rng: &mut SpecRng) -> (Value, Value) {
        let mut below = |n: u64| usize::try_from(rng.below(n).unwrap_or(0)).unwrap_or(0);
        let item = |k: usize| String::from(char::from(b'a' + u8::try_from(k % 10).unwrap_or(0)));
        let wide = below(2) == 0;
        let caps: Vec<usize> = (0..10).map(|_| [0, 1, 2, 3][below(4)]).collect();
        let (mut terms, mut at_two) = (Vec::new(), 0i64);
        for _ in 0..2 + below(4) {
            let k = below(10);
            let n = json!({"count": item(k)});
            let c = if caps[k] > 0 { json!({"int": ["min", n, caps[k]]}) } else { n };
            let w = if wide && below(2) == 0 {
                rando_limits::RULE_WEIGHT_MAX - below(4) as i64
            } else if wide {
                i64::try_from(below(1000)).unwrap()
            } else {
                i64::try_from(below(6)).unwrap()
            };
            let x = below(3);
            at_two += if x == 0 { 1 } else { w } * if caps[k] == 1 { 1 } else { 2 };
            terms.push(match x {
                0 => c,
                x => times(c, w, x == 1),
            });
        }
        let top = if wide { at_two.clamp(1, rando_limits::RULE_WEIGHT_MAX) } else { 12 };
        let n = 1 + i64::try_from(below(u64::try_from(top).unwrap())).unwrap();
        let twin = [terms.clone(), vec![json!(0)]].concat();
        (sum_at_least(&terms, n), sum_at_least(&twin, n))
    }

    /// Random weighted sums under random adds and undos (`Reach::undo_to`): after every step
    /// each one holds exactly when its bytecode twin does, and an add never closes a check
    /// (monotone).
    #[test]
    fn random_weighted_sums_under_adds_and_undos_match_a_rescan_and_are_monotone() {
        let (mut adds, mut undos, mut opened) = (0, 0, 0);
        for seed in 1..=60u64 {
            let mut rng = SpecRng::from_u64(seed);
            let (rules, twins): (Vec<Value>, Vec<Value>) =
                (0..12).map(|_| random_weighted(&mut rng)).unzip();
            let (w, mut inst) = world(&[rules, twins].concat());
            // Start counts above one, so a cap can be crossed before any add.
            for k in ["a", "e", "h"] {
                inst.logic_start
                    .insert(k.to_owned(), 1 + i64::try_from(rng.below(3).unwrap()).unwrap());
            }
            assert_eq!(bytecode(&w), 12, "seed {seed}: the twins only");
            let plan = Plan::new(&w, &inst).unwrap();
            let mut pick =
                |n: usize| usize::try_from(rng.below(n as u64).unwrap_or(0)).unwrap_or(0);
            let mut r = plan.solve(&w, &[]);
            r.keep_journal();
            let reached = |r: &crate::Reach<'_>| (0..12).map(|l| r.reached(l)).collect::<Vec<_>>();
            let mut marks = Vec::new();
            for step in 0..60 {
                let before = reached(&r);
                if marks.is_empty() || pick(3) > 0 {
                    marks.push(r.mark());
                    // One to three copies at once: a cap can be crossed within one add.
                    r.add(u16::try_from(pick(10)).unwrap(), 1 + i64::try_from(pick(3)).unwrap());
                    r.run();
                    let after = reached(&r);
                    assert!(
                        before.iter().zip(&after).all(|(b, a)| !b || *a),
                        "seed {seed}, step {step}: an add closed a check"
                    );
                    opened += after.iter().zip(&before).filter(|(a, b)| **a && !**b).count();
                    adds += 1;
                } else {
                    let back = pick(marks.len());
                    r.undo_to(marks[back]);
                    marks.truncate(back);
                    undos += 1;
                }
                let twin: Vec<bool> = (12..24).map(|l| r.reached(l)).collect();
                assert_eq!(reached(&r), twin, "seed {seed}, step {step}");
            }
        }
        assert!(
            adds > 1500 && undos > 500 && opened > 300,
            "{adds} adds, {undos} undos, {opened} opened"
        );
    }

    /// Every class of rule, and the term cap: an AND of four ORs of two is 16 terms and
    /// fits, one of five is 32 and stays bytecode. Whatever the class, a solve with the bit
    /// rules reaches what a solve of the bytecode reaches, for every inventory tried and for
    /// both values of the option.
    #[test]
    fn rules_are_classed_capped_and_answer_as_their_bytecode_does() {
        let pairs = [["a", "b"], ["c", "d"], ["e", "f"], ["g", "h"], ["i", "j"]];
        let wide =
            |n: usize| json!({"all": pairs[..n].iter().map(|p| any_of(*p)).collect::<Vec<_>>()});
        let sum = json!({"int": ["+", {"count": "a"}, {"int": ["min", {"count": "b"}, 1]}]});
        let easy = json!({"eq": [{"opt": "hard"}, 0]});
        let rules = [
            (json!({"true": {}}), "constant"),
            (easy.clone(), "constant"),
            (json!({"not": easy}), "constant"),
            (json!({"all": [{"has": "a"}, {"has": "e"}]}), "plain"),
            (json!({"any": [{"all": [easy, {"has": "a"}]}, {"has": "e"}]}), "plain"),
            (json!({"any": [{"ref": "d"}, {"ge": [{"counter": "lit"}, 1]}]}), "counted"),
            (json!({"gt": [{"counter": "lit"}, 1]}), "counted"),
            (json!({"ge": [sum, 2]}), "counted"),
            (json!({"all": [{"has": "c"}, {"x.time_any": 1}]}), "timed"),
            (json!({"all": [{"x.time_any": 1}, {"x.time_any": 3}, {"has": "b"}]}), "timed"),
            (json!({"le": [3, {"count": "a"}]}), "counted"),
            (json!({"ge": [{"count": "a"}, {"int": ["+", {"opt": "hard"}, 1]}]}), "bytecode"),
            (json!({"ge": [{"int": ["*", {"count": "a"}, 2]}, 2]}), "plain"),
            (
                json!({"gt": [{"int": ["max", {"count": "a"}, {"int": ["min", 2, {"count": "b"}]}]}, 1]}),
                "counted",
            ),
            (json!({"ge": [{"int": ["max", {"count": "a"}, {"opt": "hard"}]}, 2]}), "bytecode"),
            (wide(4), "plain"),
            (wide(5), "bytecode"),
        ];
        let (w, mut inst) = world(&rules.clone().map(|r| r.0));
        let mut want = [0u32; 5];
        for (_, class) in &rules {
            want[CLASSES.iter().position(|c| c == class).unwrap()] += 1;
        }
        // The two events are plain rule sites too.
        want[1] += 2;
        assert_eq!(rando_limits::RULE_BITS_MAX_TERMS, 16, "the cap `wide` is written for");
        // Inventories: every item alone, growing prefixes with up to three copies of each.
        let mut held: Vec<Vec<u16>> = (0..10).map(|i| vec![i]).collect();
        held.push(Vec::new());
        for copies in 1..=3 {
            for upto in 1..=10u16 {
                held.push((0..upto).flat_map(|i| vec![i; copies]).collect());
            }
        }
        for hard in [0, 1] {
            inst.options.insert("hard".to_owned(), hard);
            let plan = Plan::new(&w, &inst).unwrap();
            assert_eq!(plan.bit_rules(&w).0, want, "{CLASSES:?}");
            let plain = plan.clone().interpreted();
            assert_eq!(plain.bit_rules(&w), ([0; 5], 0));
            for inv in &held {
                let (a, b) = (plan.solve(&w, inv), plain.solve(&w, inv));
                crate::reach::assert_same(&w, &a, &b, &format!("hard {hard}, holding {inv:?}"));
                let reached = |l: u32| a.reached(l);
                assert_eq!((reached(1), reached(2)), (hard == 0, hard == 1), "the option rules");
            }
        }
    }
}
