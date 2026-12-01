//! The sphere-preserving fill for rooms larger than `rando_limits::FILL_EXACT_MAX_PLAYERS`
//! (design doc 23). Its work grows with the player count, not faster, and every step but one
//! sort runs on every core ([`crate::par`]):
//!
//! 0. Plans: one per distinct world and instance, shared by the seats that have it
//!    ([`crate::room::Compiled::resolve`]).
//! 1. Solo fills: every seat's world filled alone, as a room of one, by the exact fill
//!    ([`room::fill_room_spheres`]), each on its own keyed random stream. Each location's solo
//!    sphere (the round of collection in which it is first reached) is read off that fill.
//! 2. Swaps: movable progression (not locked, not confined to a placement group) is put in
//!    bucket `k`, the solo sphere of its location, and each bucket's items are permuted over
//!    its locations, across worlds. [`Interdependence`] sets the share of a world's movable
//!    progression that enters a bucket; the rest stays where its solo fill put it.
//! 3. Filler: every other item that is not progression, locked or confined is permuted over
//!    the locations that hold those items, across the room.
//! 4. Verify, a hard gate: per item and owner, copies placed equal copies in the pools; every
//!    progression placement passes the placement rules ([`room::permits`]); and one sweep of
//!    the whole room ([`spheres::room_spheres`]) reaches every goal and every progression
//!    item. A room whose worlds each finish alone but not together fails generation with
//!    [`FillError::Unsound`]: such a seed never ships.
//!
//! Why same sphere keeps every seed beatable (doc 23 section 3): by induction on `k`, by room
//! sphere `k` every player holds what they held through solo sphere `k - 1`, since each of
//! those items now sits at a location of the same solo sphere in some world, reached by then;
//! rules are monotone and read only their owner's items, so every solo sphere `k` location is
//! reached too. Steps 2 and 3 are permutations, so no item is lost or duplicated; step 4
//! checks both anyway.
//!
//! The same seed gives the same bytes on any number of threads: every draw comes from a
//! stream keyed by what it is for, `(seed, "solo", seat)`, `(seed, "share", seat)`,
//! `(seed, "swap", sphere)` and `(seed, "filler", 0)` ([`spec_rng::derive`]), and every
//! result is merged in seat or bucket order, never in finish order.

use spec_rng::SpecRng;

use crate::fill::FillError;
use crate::par;
use crate::room::{self, Given, RoomFilled, Rounds, Seat, is_progression, permits};
use crate::spheres::{self, RoomSpheres};

/// How much of a world's progression may be found in other worlds (design doc 23 section 5).
/// Every level keeps each seed beatable: an item that stays home meets the same-sphere bound.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Interdependence {
    /// Mostly self-contained worlds (`rando_limits::FILL_SHARE_PERCENT[0]`).
    Low = 0,
    /// Regular trades between worlds.
    Medium = 1,
    /// Every movable progression item may cross.
    High = 2,
}

impl Interdependence {
    /// The level a room of `players` gets (`rando_limits::FILL_SHARE_ROOM_PLAYERS`).
    #[must_use]
    pub fn for_room(players: usize) -> Self {
        let [high, medium] = rando_limits::FILL_SHARE_ROOM_PLAYERS;
        match players {
            p if p <= high => Self::High,
            p if p <= medium => Self::Medium,
            _ => Self::Low,
        }
    }

    /// The percent of movable progression that enters the cross-world buckets.
    #[must_use]
    pub fn percent(self) -> u8 {
        rando_limits::FILL_SHARE_PERCENT[self as usize]
    }
}

/// One seat's world filled alone.
struct Solo {
    /// Per location: the item there, owners as room indexes.
    placed: Vec<Option<Given>>,
    /// The movable progression that enters the buckets: (solo sphere, location), by sphere,
    /// then location.
    bucketed: Vec<(usize, u32)>,
    /// How the solo fill went (its placements taken out).
    filled: RoomFilled,
}

/// The stream `(root, label, index)`.
fn stream(root: &[u8; 32], label: &[u8], index: usize) -> Result<SpecRng, FillError> {
    u32::try_from(index)
        .ok()
        .and_then(|i| spec_rng::derive(root, label, i))
        .map(SpecRng::from_seed)
        .ok_or_else(|| FillError::Instance("the fill has no random stream".into()))
}

/// Player `p` as a placement owner. Rooms are far below `u16::MAX` players
/// (`rando_limits::ROOM_MAX_PLAYERS`, checked by `room::check`).
fn owner(p: usize) -> u16 {
    u16::try_from(p).unwrap_or(u16::MAX)
}

/// Whether `g` at `loc` of seat `s` never moves: a locked location, or an item confined to a
/// placement group (it stays in its owner's world and group, as the exact fill keeps it).
fn fixed(seats: &[Seat<'_>], s: &Seat<'_>, g: Given, loc: u32) -> bool {
    s.plan.locked.binary_search_by_key(&loc, |x| x.0).is_ok()
        || seats[usize::from(g.to)].plan.confined(g.item)
}

/// Step 1 for seat `p`: its world filled alone, and the draws of which movable progression
/// enters the buckets (`percent` of it).
fn solo(seats: &[Seat<'_>], root: &[u8; 32], p: usize, percent: u64) -> Result<Solo, FillError> {
    let seat = &seats[p];
    let one = std::slice::from_ref(seat);
    let (mut filled, sp) = room::fill_room_spheres(
        one,
        &mut stream(root, b"solo", p)?,
        rando_limits::FILL_MAX_ATTEMPTS,
    )
    .map_err(|e| match e {
        FillError::Stuck { item, attempts, .. } => FillError::Stuck { item, player: p, attempts },
        e => e,
    })?;
    let to = owner(p);
    let placed: Vec<Option<Given>> = std::mem::take(&mut filled.placed[0])
        .into_iter()
        .map(|g| g.map(|g| Given { to, item: g.item }))
        .collect();
    let mut share = stream(root, b"share", p)?;
    let mut bucketed = Vec::new();
    for (k, sphere) in sp.spheres.iter().enumerate() {
        for &(_, l) in sphere {
            let Some(g) = placed[l as usize] else { continue };
            if !is_progression(seats, g) || fixed(seats, seat, g, l) {
                continue;
            }
            // One draw per movable item, in this order whatever the level.
            if share.below(100).unwrap_or(0) < percent {
                bucketed.push((k, l));
            }
        }
    }
    Ok(Solo { placed, bucketed, filled })
}

/// Fill a room by the sphere-preserving fill (see the module), seeded `rng_seed`, at `level`.
/// The same arguments give the same placements on any number of threads.
///
/// # Errors
/// As [`room::fill_room`] for a seat whose world cannot be filled alone (the first by seat
/// index); [`FillError::Unsound`] when the final check fails for a room whose worlds each
/// finish alone.
pub fn fill_room_spread(
    seats: &[Seat<'_>],
    rng_seed: u64,
    level: Interdependence,
) -> Result<(RoomFilled, RoomSpheres), FillError> {
    gate(seats, fill_unchecked(seats, rng_seed, level)?)
}

/// Steps 0 to 3 of [`fill_room_spread`]: the placements, before the gate.
///
/// # Errors
/// As [`fill_room_spread`], less the gate's.
pub(crate) fn fill_unchecked(
    seats: &[Seat<'_>],
    rng_seed: u64,
    level: Interdependence,
) -> Result<RoomFilled, FillError> {
    room::check(seats)?;
    let root = spec_rng::root(rng_seed);
    let percent = u64::from(level.percent());
    // Step 1, every seat at once; the first error by seat index, not by finish time.
    let mut solos: Vec<Solo> = par::map(seats, |p, _| solo(seats, &root, p, percent))
        .into_iter()
        .collect::<Result<_, _>>()?;
    let mut placed: Vec<Vec<Option<Given>>> =
        solos.iter_mut().map(|s| std::mem::take(&mut s.placed)).collect();
    // Step 2: buckets built in seat order, each permuted on its own stream.
    let depth = solos.iter().filter_map(|s| s.bucketed.last()).map(|b| b.0 + 1).max();
    let mut buckets: Vec<Vec<(u16, u32)>> = vec![Vec::new(); depth.unwrap_or(0)];
    for (p, s) in solos.iter().enumerate() {
        for &(k, l) in &s.bucketed {
            buckets[k].push((owner(p), l));
        }
    }
    let drawn = par::map(&buckets, |k, slots| {
        let mut items: Vec<Given> =
            slots.iter().filter_map(|&(p, l)| placed[usize::from(p)][l as usize]).collect();
        stream(&root, b"swap", k)?.shuffle(&mut items);
        Ok::<_, FillError>(items)
    });
    for (slots, items) in buckets.iter().zip(drawn) {
        for (&(p, l), g) in slots.iter().zip(items?) {
            placed[usize::from(p)][l as usize] = Some(g);
        }
    }
    // Step 3: what does not count as held, over the whole room.
    let (mut slots, mut items) = (Vec::new(), Vec::new());
    for (p, (s, row)) in seats.iter().zip(&placed).enumerate() {
        for (l, g) in row.iter().enumerate() {
            let (Some(g), Ok(l)) = (*g, u32::try_from(l)) else { continue };
            if !is_progression(seats, g) && !fixed(seats, s, g, l) {
                slots.push((p, l));
                items.push(g);
            }
        }
    }
    stream(&root, b"filler", 0)?.shuffle(&mut items);
    for ((p, l), g) in slots.into_iter().zip(items) {
        placed[p][l as usize] = Some(g);
    }
    let mut filled = RoomFilled {
        placed,
        attempts: 0,
        solves: 0,
        rounds: 0,
        stats: crate::Stats::default(),
        // Until the gate sweeps the room: whether each world finishes alone.
        beatable: solos.iter().map(|s| s.filled.all_beatable()).collect(),
        reached: vec![0; seats.len()],
        swaps: 0,
        divided: 0,
        repair_evals: 0,
        profile: Rounds::default(),
    };
    for f in solos.iter().map(|s| &s.filled) {
        filled.attempts = filled.attempts.max(f.attempts);
        filled.solves += f.solves;
        filled.rounds += f.rounds;
        filled.stats.absorb(&f.stats);
        filled.swaps += f.swaps;
        filled.divided += f.divided;
        filled.repair_evals += f.repair_evals;
    }
    Ok(filled)
}

/// Step 4, the one gate every filled room passes, whichever fill made it ([`verify`]):
/// `filled` with what the room's sweep reports (each goal, the locations reached) and the
/// room's spheres. `filled.beatable` says on the way in whether each world finishes by its
/// fill's own reckoning; when all do, the room must too.
///
/// # Errors
/// As [`verify`].
pub(crate) fn gate(
    seats: &[Seat<'_>],
    mut filled: RoomFilled,
) -> Result<(RoomFilled, RoomSpheres), FillError> {
    let sp = verify(seats, &filled.placed, filled.all_beatable())?;
    filled.beatable.clone_from(&sp.beatable);
    filled.reached = vec![0; seats.len()];
    for &(p, _) in sp.spheres.iter().flatten() {
        filled.reached[usize::from(p)] += 1;
    }
    Ok((filled, sp))
}

/// Step 4: the room's spheres when `placed` holds every item of the pools once and every
/// progression item where the placement rules allow it. With `alone` (every world finishes
/// by itself) the room must also reach every goal and every progression item.
///
/// # Errors
/// [`FillError::Unsound`] naming the first rule broken; as [`room::check_placed`] for
/// placements that do not fit the room.
pub(crate) fn verify(
    seats: &[Seat<'_>],
    placed: &[Vec<Option<Given>>],
    alone: bool,
) -> Result<RoomSpheres, FillError> {
    room::check_placed(seats, placed)?;
    let unsound = |m: String| Err(FillError::Unsound(m));
    let mut pools: Vec<Given> = Vec::new();
    for (p, s) in seats.iter().enumerate() {
        let to = owner(p);
        let plan = s.plan;
        let fixed = plan.locked.iter().map(|x| x.1);
        let drawn = plan.progression.iter().chain(&plan.rest).copied();
        pools.extend(fixed.chain(drawn).map(|item| Given { to, item }));
    }
    let mut held: Vec<Given> = placed.iter().flatten().flatten().copied().collect();
    pools.sort_unstable();
    held.sort_unstable();
    if pools != held {
        let first = pools.iter().zip(&held).find(|(a, b)| a != b).map_or_else(
            || pools.get(held.len()).or_else(|| held.get(pools.len())),
            |(a, _)| Some(a),
        );
        let what = first.map_or_else(String::new, |g| {
            let copies = |v: &[Given]| v.iter().filter(|x| *x == g).count();
            format!(
                ": player {}'s item {:?}, {} placed and {} in the pools",
                g.to + 1,
                seats[usize::from(g.to)].w.item_key(g.item),
                copies(&held),
                copies(&pools)
            )
        });
        return unsound(format!(
            "{} items placed and {} in the pools{what}",
            held.len(),
            pools.len()
        ));
    }
    for (p, (s, row)) in seats.iter().zip(placed).enumerate() {
        let to = owner(p);
        // A locked item is where its instance put it (an excluded location included).
        let moved = s
            .plan
            .locked
            .iter()
            .find(|(l, item)| row[*l as usize] != Some(Given { to, item: *item }));
        if let Some((l, _)) = moved {
            return unsound(format!(
                "player {}'s locked location {:?} lost its item",
                p + 1,
                s.w.loc_key(*l)
            ));
        }
        // Where an item may lie: a location that exists this seed, or a locked one.
        let mut exists = vec![false; row.len()];
        s.plan.included.iter().chain(s.plan.locked.iter().map(|x| &x.0)).for_each(|l| {
            if let Some(e) = exists.get_mut(*l as usize) {
                *e = true;
            }
        });
        for (l, g) in row.iter().enumerate() {
            let (Some(g), Ok(l)) = (*g, u32::try_from(l)) else { continue };
            if !exists[l as usize] {
                return unsound(format!(
                    "player {}'s item {:?} at player {}'s location {:?}, which does not exist \
                     this seed",
                    g.to + 1,
                    seats[usize::from(g.to)].w.item_key(g.item),
                    p + 1,
                    s.w.loc_key(l)
                ));
            }
            let locked = s.plan.locked.binary_search_by_key(&l, |x| x.0).is_ok();
            // Every item, of every class, where the placement rules allow it.
            if !locked && !permits(seats, g, to, l) {
                return unsound(format!(
                    "player {}'s item {:?} at a location of player {} the placement rules refuse",
                    g.to + 1,
                    seats[usize::from(g.to)].w.item_key(g.item),
                    p + 1
                ));
            }
        }
    }
    let sp = spheres::room_spheres(seats, placed)?;
    if alone {
        if let Some(p) = sp.beatable.iter().position(|b| !b) {
            return unsound(format!(
                "player {} reaches their goal alone but not in the room",
                p + 1
            ));
        }
        let lost = sp.unreachable.iter().find(|&&(p, l)| {
            placed[usize::from(p)][l as usize].is_some_and(|g| is_progression(seats, g))
        });
        if let Some(&(p, l)) = lost {
            return unsound(format!(
                "a progression item at player {}'s location {:?} is never reached",
                p + 1,
                seats[usize::from(p)].w.loc_key(l)
            ));
        }
    }
    Ok(sp)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::room::Compiled;
    use crate::synth::{Hostile, Shape, mixed_with};
    use std::collections::BTreeMap as HashMap;

    /// The shapes the property tests draw from: every kind of synthetic world, small.
    fn shapes() -> Vec<Shape> {
        let small = |s: Shape| Shape { checks: s.checks.min(160), ..s };
        let mut v = vec![
            Shape::default(),
            Shape::heavy(),
            Shape::wide(),
            Shape { confined: true, ..Shape::default() },
            Shape { clocks: true, slices: 16, ..Shape::default() },
        ];
        v.extend(
            [Hostile::Chain, Hostile::Gated, Hostile::Keys, Hostile::Brink, Hostile::Tight]
                .map(Shape::hostile),
        );
        v.into_iter().map(small).collect()
    }

    /// A random room: `players` worlds of shapes drawn by `seed`, every third with a locked
    /// progression item and a locked filler, excluded locations and start items.
    fn room(seed: u64, players: usize) -> Compiled {
        let all = shapes();
        let mut r = SpecRng::from_u64_tagged(seed, b"spreadrm", 0);
        let picked: Vec<Shape> =
            (0..3).map(|_| all[r.below(all.len() as u64).unwrap() as usize]).collect();
        mixed_with(&picked, seed, players, |p, inst| {
            let plain = !inst.pool.iter().any(|k| k == "p1") || inst.locations.len() < 12;
            if p % 3 != 1 || plain {
                return;
            }
            for (key, loc) in [("p1", "l3"), ("filler", "l10")] {
                if let Some(at) = inst.pool.iter().position(|k| k == key) {
                    inst.locked.insert(loc.to_owned(), inst.pool.remove(at));
                }
            }
            inst.start_inventory.push("p1".to_owned());
        })
        .unwrap()
    }

    /// Per (owner, item): copies, counted by a map (not the gate's sort).
    fn tally<'a>(xs: impl Iterator<Item = &'a Given>) -> HashMap<Given, usize> {
        let mut m = HashMap::new();
        xs.for_each(|g| *m.entry(*g).or_default() += 1);
        m
    }

    /// Doc 23 section 3, over random rooms of 2 to 200 players at every level: every room is
    /// beatable by a fresh sweep, every item of every pool is placed exactly once, room spheres
    /// equal solo spheres location by location (same-sphere permutation), and locked and
    /// confined items never leave their solo location.
    #[test]
    fn random_rooms_are_beatable_conserve_items_and_keep_solo_spheres() {
        let mut sizes = vec![2usize, 17, 200];
        let mut r = SpecRng::from_u64(9);
        sizes.extend((0..9).map(|_| 2 + r.below(199).unwrap() as usize));
        let levels = [Interdependence::Low, Interdependence::Medium, Interdependence::High];
        for (case, &players) in sizes.iter().enumerate() {
            let seed = case as u64 + 1;
            let c = room(seed, players);
            let seats = c.seats();
            let level = levels[case % 3];
            let at = format!("case {case}: {players} players, {level:?}");
            let (f, sp) =
                fill_room_spread(&seats, seed, level).unwrap_or_else(|e| panic!("{at}: {e:?}"));
            let fresh = spheres::room_spheres(&seats, &f.placed).unwrap();
            assert!(fresh.all_beatable() && f.all_beatable(), "{at}");
            assert_eq!(fresh, sp, "{at}: the gate's sweep is a fresh one");
            // Conservation.
            let mut pools = Vec::new();
            for (p, s) in seats.iter().enumerate() {
                let to = owner(p);
                let items = s
                    .plan
                    .locked
                    .iter()
                    .map(|x| x.1)
                    .chain(s.plan.progression.iter().copied())
                    .chain(s.plan.rest.iter().copied());
                pools.extend(items.map(|item| Given { to, item }));
            }
            assert_eq!(tally(f.placed.iter().flatten().flatten()), tally(pools.iter()), "{at}");
            // Solo spheres and what never moves, from the same streams.
            let root = spec_rng::root(seed);
            let mut solo_spheres: Vec<Vec<(u16, u32)>> = Vec::new();
            for p in 0..seats.len() {
                let one = std::slice::from_ref(&seats[p]);
                let (alone, s) = room::fill_room_spheres(
                    one,
                    &mut stream(&root, b"solo", p).unwrap(),
                    rando_limits::FILL_MAX_ATTEMPTS,
                )
                .unwrap();
                for (k, sphere) in s.spheres.iter().enumerate() {
                    if solo_spheres.len() <= k {
                        solo_spheres.resize(k + 1, Vec::new());
                    }
                    solo_spheres[k].extend(sphere.iter().map(|&(_, l)| (owner(p), l)));
                }
                for (l, g) in alone.placed[0].iter().enumerate() {
                    let (Some(g), l) = (*g, l as u32) else { continue };
                    let g = Given { to: owner(p), item: g.item };
                    if fixed(&seats, &seats[p], g, l) {
                        assert_eq!(f.placed[p][l as usize], Some(g), "{at}: a fixed item moved");
                    }
                }
            }
            solo_spheres.iter_mut().for_each(|s| s.sort_unstable());
            assert_eq!(sp.spheres, solo_spheres, "{at}: room spheres are the solo spheres");
        }
    }

    /// The share of progression found in other worlds follows the level, and items cross
    /// worlds at every level above none.
    #[test]
    fn the_level_sets_how_much_progression_crosses_worlds() {
        let c = room(4, 40);
        let seats = c.seats();
        let crossed = |level| {
            let (f, _) = fill_room_spread(&seats, 4, level).unwrap();
            let share = room::cross_world_share(&seats, &f.placed).unwrap();
            let (away, all) = share.iter().fold((0, 0), |a, s| (a.0 + s.0, a.1 + s.1));
            away as f64 / all as f64
        };
        let (low, medium, high) = (
            crossed(Interdependence::Low),
            crossed(Interdependence::Medium),
            crossed(Interdependence::High),
        );
        assert!(0.0 < low && low < medium && medium < high, "{low} {medium} {high}");
        assert!(high > 0.8, "{high}");
    }

    #[test]
    fn a_room_gets_its_level_by_size() {
        let at = |n| Interdependence::for_room(n);
        assert_eq!(
            (at(2), at(16), at(17), at(128), at(129)),
            (
                Interdependence::High,
                Interdependence::High,
                Interdependence::Medium,
                Interdependence::Medium,
                Interdependence::Low
            )
        );
        assert_eq!((Interdependence::Low.percent(), Interdependence::High.percent()), (10, 100));
    }

    /// The gate is a gate: an item lost, an item duplicated, a progression item on an excluded
    /// location, and progression moved to a later sphere so a goal is out of reach each fail
    /// with `Unsound`. Fails if `verify` stops checking any of them.
    #[test]
    fn the_final_check_fails_an_unsound_room_loudly() {
        // Keys of one copy each: moving one later can lock a world.
        let chain = Shape { checks: 120, ..Shape::hostile(Hostile::Chain) };
        let c = mixed_with(&[chain], 5, 20, |_, _| {}).unwrap();
        let seats = c.seats();
        let (f, sp) = fill_room_spread(&seats, 5, Interdependence::High).unwrap();
        assert!(verify(&seats, &f.placed, true).is_ok());
        let unsound = |placed: &[Vec<Option<Given>>]| {
            matches!(verify(&seats, placed, true), Err(FillError::Unsound(_)))
        };
        let filled: Vec<(usize, usize)> = f
            .placed
            .iter()
            .enumerate()
            .flat_map(|(p, r)| {
                r.iter().enumerate().filter(|x| x.1.is_some()).map(move |(l, _)| (p, l))
            })
            .collect();
        let (a, b) = (filled[0], filled[filled.len() - 1]);
        let mut lost = f.placed.clone();
        lost[a.0][a.1] = None;
        assert!(unsound(&lost), "lost");
        let mut twice = f.placed.clone();
        twice[a.0][a.1] = twice[b.0][b.1];
        assert!(unsound(&twice) || f.placed[a.0][a.1] == f.placed[b.0][b.1], "duplicated");
        // Progression of one world moved from its first sphere to its deepest, swapped with
        // what is there: a key then sits behind its own lock, and every such room is caught.
        let prog = |p: u16, l: u32| {
            f.placed[usize::from(p)][l as usize].is_some_and(|g| is_progression(&seats, g))
        };
        let mut caught = 0;
        for p in 0..owner(seats.len()) {
            let mine = |k: &Vec<(u16, u32)>| {
                k.iter().copied().filter(|x| x.0 == p && prog(x.0, x.1)).collect::<Vec<_>>()
            };
            let (Some(first), Some(deep)) = (
                sp.spheres.iter().map(mine).find(|v| !v.is_empty()),
                sp.spheres.iter().map(mine).rfind(|v| !v.is_empty()),
            ) else {
                continue;
            };
            let (a, b) = (first[0].1 as usize, deep[0].1 as usize);
            let mut x = f.placed.clone();
            x[usize::from(p)].swap(a, b);
            if !spheres::room_spheres(&seats, &x).unwrap().all_beatable() {
                assert!(unsound(&x), "an unbeatable swap passed the gate");
                caught += 1;
            }
        }
        assert!(caught > 0, "no swap broke the room: the test proves nothing");
    }

    /// A confined item that is not progression stays in its owner's world, and the gate
    /// fails a room where one left it. Fails if the gate checks the placement rules on
    /// progression only.
    #[test]
    fn the_final_check_fails_a_confined_filler_in_another_world() {
        let shape = Shape { checks: 120, ..Shape::default() };
        let (mut m, mut inst) = crate::synth::world(&shape, 6, 0);
        crate::synth::gem(&mut m, &mut inst, 3, 4);
        // Player 1 has one location that does not exist this seed, and one item fewer.
        let mut short = inst.clone();
        short.locations.pop();
        let at = short.pool.iter().position(|k| k == "filler").unwrap();
        short.pool.remove(at);
        let mut insts = vec![&inst; 18];
        insts[0] = &short;
        let c = Compiled::shared(crate::World::load(&m).unwrap(), &insts).unwrap();
        let seats = c.seats();
        let (f, _) = fill_room_spread(&seats, 6, Interdependence::High).unwrap();
        let confined = |p: usize| {
            f.placed[p].iter().position(|g| {
                g.is_some_and(|g| {
                    seats[usize::from(g.to)].plan.confined(g.item) && !is_progression(&seats, g)
                })
            })
        };
        let (a, b) = (confined(0).unwrap(), confined(1).unwrap());
        for p in [0, 1] {
            assert!(
                f.placed[p]
                    .iter()
                    .flatten()
                    .filter(|g| seats[usize::from(g.to)].plan.confined(g.item))
                    .all(|g| usize::from(g.to) == p)
            );
        }
        let mut x = f.placed.clone();
        (x[0][a], x[1][b]) = (x[1][b], x[0][a]);
        assert!(matches!(verify(&seats, &x, true), Err(FillError::Unsound(_))));
        // In its own world but outside its group: swapped with an item outside the group.
        let outside = (0..x[0].len())
            .find(|&l| {
                f.placed[0][l].is_some()
                    && !seats[0].plan.allowed(f.placed[0][a].unwrap().item, l as u32)
            })
            .unwrap();
        let mut y = f.placed.clone();
        y[0].swap(a, outside);
        assert!(matches!(verify(&seats, &y, true), Err(FillError::Unsound(_))));
        // On a location that does not exist this seed (every location holds an item, so one
        // moved to an absent one leaves its own empty): lost, though conservation holds.
        let absent =
            (0..x[0].len()).find(|&l| !seats[0].plan.included.contains(&(l as u32))).unwrap();
        let mut z = f.placed.clone();
        z[0][absent] = z[0][a].take();
        assert!(matches!(verify(&seats, &z, true), Err(FillError::Unsound(_))));
    }
}
