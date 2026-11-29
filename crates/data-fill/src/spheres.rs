//! Sphere-by-sphere collection over a filled seed: which locations become reachable in each
//! round when everything reached so far is collected. Only progression items count as held,
//! as in the legacy generator's own sweeps.
//!
//! One collection serves a whole room: a single player is a room of one.

use crate::fill::Plan;
use crate::reach::Reach;
use crate::room::{Given, Seat};
use crate::world::World;

/// The spheres of one filled seed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Spheres {
    /// Locations (world indices, ascending) newly reached in each round.
    pub spheres: Vec<Vec<u32>>,
    /// The goal holds once everything reachable is collected.
    pub beatable: bool,
    /// Filled locations never reached.
    pub unreachable: Vec<u32>,
}

/// The spheres of a filled room: locations are `(player, location)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoomSpheres {
    /// Locations (ascending) newly reached in each round, over every player's world.
    pub spheres: Vec<Vec<(u16, u32)>>,
    /// Per player: the goal holds once everything reachable is collected.
    pub beatable: Vec<bool>,
    /// Filled locations never reached.
    pub unreachable: Vec<(u16, u32)>,
}

impl RoomSpheres {
    /// Every player's goal holds.
    #[must_use]
    pub fn all_beatable(&self) -> bool {
        self.beatable.iter().all(|b| *b)
    }
}

/// A room of one player's spheres as a single player's.
impl From<RoomSpheres> for Spheres {
    fn from(s: RoomSpheres) -> Self {
        Spheres {
            spheres: s.spheres.into_iter().map(|v| v.into_iter().map(|x| x.1).collect()).collect(),
            beatable: s.beatable.first().copied().unwrap_or(false),
            unreachable: s.unreachable.into_iter().map(|x| x.1).collect(),
        }
    }
}

/// Collect `placed` round by round. `progression[item]` says whether an item counts as held.
#[must_use]
pub fn spheres(w: &World, plan: &Plan, placed: &[Option<u16>], progression: &[bool]) -> Spheres {
    let seat = [Seat { w, plan, progression }];
    let mut r = [plan.base(w, &[])];
    let at = |_: u16, l: u32| placed[l as usize].map(|item| Given { to: 0, item });
    collect(&seat, &mut r, &at).into()
}

/// The spheres of a room's placements (`placed[player][location]`), from fresh states.
///
/// # Errors
/// [`crate::FillError::Instance`] for seats or placements that do not fit the room.
pub fn room_spheres(
    seats: &[Seat<'_>],
    placed: &[Vec<Option<Given>>],
) -> Result<RoomSpheres, crate::FillError> {
    crate::room::check_placed(seats, placed)?;
    // Fill states (`Reach::lean`): only locations that exist are asked about. Built apart.
    let mut models: Vec<Reach<'_>> = crate::par::map(seats, |_, s| {
        let mut r = Reach::new(s.w, s.plan).lean();
        s.plan.prime(&mut r, &[]);
        r
    });
    Ok(collect(seats, &mut models, &|p, l| placed[usize::from(p)][l as usize]))
}

/// [`room_spheres`] from the states of a finished fill (the `only_what_holds` shortcut).
pub(crate) fn room_from_states(
    seats: &[Seat<'_>],
    models: &mut [Reach<'_>],
    placed: &[Vec<Option<Given>>],
) -> RoomSpheres {
    for (s, m) in seats.iter().zip(models.iter_mut()) {
        m.only_what_holds();
        s.plan.rebase(m, &[]);
    }
    let out = collect(seats, models, &|p, l| placed[usize::from(p)][l as usize]);
    models.iter_mut().for_each(Reach::release);
    out
}

/// Rounds over every player's states: run all, take what each filled location newly reached
/// holds, give each progression item to its owner's state. A state reads only its own
/// player's items, so within a round each player's state takes its items, runs and is read
/// apart, on every core ([`crate::par`]). Only sorting the round's items into their owners'
/// inboxes is sequential; each inbox keeps the order of the room's sweep (by sender, then
/// location), so the states are the same at any thread count.
fn collect(
    seats: &[Seat<'_>],
    models: &mut [Reach<'_>],
    at: &(dyn Fn(u16, u32) -> Option<Given> + Sync),
) -> RoomSpheres {
    let player = |p: usize| u16::try_from(p).unwrap_or(u16::MAX);
    // Per player: their state, their filled locations not reached yet (each round scans only
    // these), what the round reached (ascending), and the items they get for the next round.
    type Lane<'a, 'w> = (&'a mut Reach<'w>, Vec<u32>, Vec<u32>, Vec<u16>);
    let mut lanes: Vec<Lane<'_, '_>> = models
        .iter_mut()
        .zip(seats)
        .enumerate()
        .map(|(p, (m, s))| {
            let left = s.plan.included.iter().copied().filter(|l| at(player(p), *l).is_some());
            (m, left.collect(), Vec::new(), Vec::new())
        })
        .collect();
    let mut out = Vec::new();
    loop {
        crate::par::each_mut(&mut lanes, |(m, left, new, inbox)| {
            // In the order sent: by sender, then location.
            inbox.drain(..).for_each(|i| m.add(i, 1));
            m.run();
            new.clear();
            left.retain(|&l| {
                let reached = m.reached(l);
                if reached {
                    new.push(l);
                }
                !reached
            });
            new.sort_unstable();
        });
        let new: Vec<(u16, u32)> = lanes
            .iter()
            .enumerate()
            .flat_map(|(p, lane)| lane.2.iter().map(move |l| (player(p), *l)))
            .collect();
        if new.is_empty() {
            break;
        }
        for (p, l) in &new {
            if let Some(g) = at(*p, *l)
                && crate::room::is_progression(seats, g)
            {
                lanes[usize::from(g.to)].3.push(g.item);
            }
        }
        out.push(new);
    }
    let unreachable = lanes
        .iter()
        .enumerate()
        .flat_map(|(p, lane)| lane.1.iter().map(move |l| (player(p), *l)))
        .collect();
    RoomSpheres {
        spheres: out,
        beatable: lanes.iter().map(|lane| lane.0.goal()).collect(),
        unreachable,
    }
}
