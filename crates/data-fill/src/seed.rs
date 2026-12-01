//! The fill's output as a seed: [`generate`] compiles a manifest, fills every player's world
//! together and assembles the [`SeedBundle`] a room runs on, with each item's class, the
//! spheres (when a location is first reachable) and slot details. [`generate_on`] does the same
//! on a world prepared earlier ([`crate::prepared`]), and [`encode_on`] writes its bundle as a
//! v2 seed (`docs/seed-bundle-v2.md`); `seed_bundle::import_v1` does that for a bundle's JSON.

use std::collections::BTreeMap;

use seed_bundle::{GameData, Mode, SeedBundle, ServerOptions, Slot, SlotKind, Version};
use serde_json::{Value, json};
use spec_rng::SpecRng;

use crate::compat::{self, Compat, SlotData};
use crate::fill::{FillError, Instance};
use crate::prepared::Prepared;
use crate::room::{self, Seat};
use crate::spheres::RoomSpheres;
use crate::world::World;

/// One player: the slot name and the resolved instance of their world.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Player {
    /// The slot's name, which is also its connect name.
    pub name: String,
    /// Options, locations, pool and start items for this player.
    pub instance: Instance,
}

/// A game or version name from a manifest, trimmed: not empty, at most
/// `rando_limits::MANIFEST_NAME_MAX_BYTES`, no control characters (it is kept in listing columns, an
/// index and file names).
///
/// # Errors
/// A message naming what is wrong with it.
pub fn checked_name<'a>(what: &str, name: &'a str) -> Result<&'a str, String> {
    let name = name.trim();
    if name.is_empty() {
        return Err(format!("the manifest needs a {what:?}"));
    }
    if name.len() > rando_limits::MANIFEST_NAME_MAX_BYTES {
        return Err(format!(
            "the manifest's {what:?} is longer than {} bytes",
            rando_limits::MANIFEST_NAME_MAX_BYTES
        ));
    }
    if name.chars().any(char::is_control) {
        return Err(format!("the manifest's {what:?} holds a control character"));
    }
    Ok(name)
}

/// The manifest's game name, checked: the one reading of it (the upload record, the folder and
/// the seed all use this).
///
/// # Errors
/// When the manifest has no game, or one [`checked_name`] refuses.
pub fn manifest_game(manifest: &Value) -> Result<&str, String> {
    checked_name("game", manifest["game"].as_str().unwrap_or(""))
}

/// Fill a room of `players`, all playing the world `manifest` describes (its `game` key names
/// it, or `compat.game` on the wire: [`crate::compat`]), and assemble the seed named `seed_name`. The same `rng_seed` gives the same bundle.
///
/// # Errors
/// A message for a manifest the engine refuses or without a `game`, a player without a name
/// or with a repeated one, an instance the world lacks keys for, a fill that is stuck, or a
/// world a player cannot finish.
pub fn generate(
    manifest: &Value,
    seed_name: &str,
    players: &[Player],
    rng_seed: u64,
) -> Result<SeedBundle, String> {
    let c = compat::read(manifest)?;
    named(players)?;
    let w = World::load(manifest)?;
    let data = game_data(&w, &c)?;
    fill_on((&w, &c.game, data, &c.slot_data), seed_name, players, rng_seed)
        .map(|x| x.0)
        .map_err(String::from)
}

/// Why [`generate_on`] made no seed: a fill that could not finish, typed (a stuck fill names
/// the item and whose item it is), or any other refusal in words.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GenerateError {
    /// The fill could not finish.
    Fill(FillError),
    /// The fill finished, but a player cannot reach their goal (index in the room, from 0).
    Unbeatable {
        /// The player's index.
        player: usize,
    },
    /// The seed cannot be finished whatever is drawn: with every item held, a region, a check
    /// that exists this seed or the goal is out of reach, in the unshuffled layout too.
    Unfinishable(String),
    /// Anything else: a bad player, a shuffle that cannot stage, a seed that cannot assemble.
    Message(String),
}

impl GenerateError {
    /// The seed cannot be finished as asked: no place was left for an item, a goal is out of
    /// reach, or the world is not whole. What an instance holds can cause it (a hand placement,
    /// doc 20 section 2.11), unlike a bad instance or a seed that cannot assemble.
    #[must_use]
    pub fn cannot_finish(&self) -> bool {
        matches!(
            self,
            Self::Fill(FillError::Stuck { .. }) | Self::Unbeatable { .. } | Self::Unfinishable(_)
        )
    }
}

impl From<FillError> for GenerateError {
    fn from(e: FillError) -> Self {
        Self::Fill(e)
    }
}

impl From<String> for GenerateError {
    fn from(e: String) -> Self {
        Self::Message(e)
    }
}

/// The error as the text a caller reports (a fill error as [`FillError`] says it). Players are
/// counted from 1 here, as people count them; the fields count from 0.
impl From<GenerateError> for String {
    fn from(e: GenerateError) -> Self {
        match e {
            GenerateError::Fill(f) => f.into(),
            GenerateError::Unbeatable { player } => {
                format!("player {} cannot reach their goal", player + 1)
            }
            GenerateError::Unfinishable(m) | GenerateError::Message(m) => m,
        }
    }
}

/// How a seed's fill went, beside the bundle, which cannot say.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FillReport {
    /// Full fills started: above 1, the exact fill restarted (a net for what its repairs
    /// could not mend, at most `rando_limits::FILL_MAX_ATTEMPTS`).
    pub attempts: u32,
    /// Items moved in the seed out of a location an item with nowhere else to go took.
    pub swaps: u32,
    /// Rounds (or parts of one) divided because they did not fit their state.
    pub divided: u32,
    /// Players whose world leaves less room early on than it has progression to seat (early
    /// capacity ratio under 1, `crate::capacity`). Read only for a fill that divided a round,
    /// moved an item or restarted, to say which worlds leaned on that: reading it costs more
    /// than a fill of the room (measured, 242 ms against 61 ms for one heavy player, debug
    /// build), so a fill that needed none of it does not pay. 0 then.
    pub tight_players: u32,
    /// The lowest early capacity ratio in the room, in thousandths (`u32::MAX`: not read, or no
    /// world with progression).
    pub capacity_milli: u32,
}

/// A count in thousandths (as [`FillReport::capacity_milli`] holds a ratio) written as a decimal
/// with three places: 1125 is `1.125`, 1000 is `1.000`. Exact: no float is involved.
#[must_use]
pub fn thousandths(milli: u64) -> String {
    format!("{}.{:03}", milli / 1000, milli % 1000)
}

/// [`generate`] on a prepared world: nothing is compiled and the game's tables are not built
/// again, the fill starts from the stored form. The same bundle as the manifest gives, and how
/// its fill went.
///
/// # Errors
/// As [`generate`], less what only a manifest can get wrong; a fill that cannot finish is
/// [`GenerateError::Fill`].
pub fn generate_on(
    prepared: &Prepared,
    seed_name: &str,
    players: &[Player],
    rng_seed: u64,
) -> Result<(SeedBundle, FillReport), GenerateError> {
    named(players)?;
    let on = (prepared.world(), prepared.game(), prepared.data().clone(), prepared.slot_data());
    fill_on(on, seed_name, players, rng_seed)
}

/// The bundle of a room filled on a prepared world: `placed` (one row per seat) and the
/// `spheres` that reached them. The step of [`generate_on`] after the fill, for callers that
/// time the steps apart.
///
/// # Errors
/// An instance naming an item the world lacks, or more slots than a seed takes.
pub fn assemble_on(
    prepared: &Prepared,
    seed_name: &str,
    players: &[Player],
    seats: &[Seat<'_>],
    placed: &[Vec<Option<room::Given>>],
    spheres: &RoomSpheres,
) -> Result<SeedBundle, String> {
    let on = (prepared.world(), prepared.game(), prepared.data().clone(), prepared.slot_data());
    assemble(on, seed_name, players, seats, placed, spheres)
}

/// Every player has a name, and no two share one.
fn named(players: &[Player]) -> Result<(), String> {
    for (k, p) in players.iter().enumerate() {
        if p.name.trim().is_empty() {
            return Err(format!("player {} has no name", k + 1));
        }
        if players[..k].iter().any(|q| q.name == p.name) {
            return Err(format!("player name {:?} repeats", p.name));
        }
    }
    Ok(())
}

/// The seed file (v2, `docs/seed-bundle-v2.md`) of a `bundle` assembled on a prepared world,
/// at most `max_bytes`: checked as an imported bundle is, hashed as its JSON text would be
/// ([`seed_bundle::bundle_hash`]) and encoded on the world's package. Nothing is written as
/// JSON and parsed back, and what is the same for every seed of the world (the package, and
/// the game's names and ids in the hash) is taken from the prepared world. `bundle` is left
/// as it was.
///
/// # Errors
/// A bundle that breaks a rule a room trusts, or is too large for a seed file.
pub fn encode_on(
    prepared: &Prepared,
    bundle: &mut SeedBundle,
    max_bytes: u64,
) -> Result<Vec<u8>, String> {
    bundle.validate().map_err(|e| e.to_string())?;
    // Out of the bundle while it is hashed, so the games' JSON is not built: it is prepared.
    let games = std::mem::take(&mut bundle.games);
    let hash = bundle.hash_with_games(prepared.games_json());
    bundle.games = games;
    let tables = std::slice::from_ref(prepared.table());
    seed_bundle::v2::encode_on(bundle, &hash?, max_bytes, tables).map_err(|e| e.to_string())
}

/// A loaded world, its game's wire name, the game's tables ([`game_data`], which depend only on
/// the world) and what each slot's `slot_data` gets.
type On<'a> = (&'a World, &'a str, GameData, &'a SlotData);

/// Fill a room of `players` on a loaded world and assemble its seed.
fn fill_on(
    on: On<'_>,
    seed_name: &str,
    players: &[Player],
    rng_seed: u64,
) -> Result<(SeedBundle, FillReport), GenerateError> {
    let insts: Vec<&Instance> = players.iter().map(|p| &p.instance).collect();
    // A world that declares shuffles is staged per player first: each gets their own layout,
    // and the fill below sees ordinary worlds.
    let (room, tables) = if on.0.has_shuffles() {
        crate::shuffle::room(&[on.0], &insts, rng_seed).map_err(|e| {
            let e = format!("world {:?}: {e}", on.1);
            // Typed by the world itself, not by the message: a player whose unshuffled world is
            // not whole cannot be finished by any layout. shortcut: the unshuffled layout stands
            // in for every layout, so a world whose vanilla layout is not whole but a shuffled one
            // could be is typed unfinishable too (a bounded soft-line search, then this message);
            // ask the layout solve itself once doc 17 lets a shuffle open what the options close.
            if insts.iter().any(|i| crate::shuffle::whole(on.0, i) == Some(false)) {
                GenerateError::Unfinishable(e)
            } else {
                GenerateError::Message(e)
            }
        })?
    } else {
        // The room owns its world: a copy of the loaded bytes, small beside a fill.
        (room::Compiled::shared(on.0.clone(), &insts)?, Vec::new())
    };
    let seats = room.seats();
    let (filled, spheres) = fill_routed(&seats, rng_seed)?;
    if let Some(p) = filled.beatable.iter().position(|b| !b) {
        return Err(GenerateError::Unbeatable { player: p });
    }
    let repaired = filled.divided > 0 || filled.repair_evals > 0 || filled.attempts > 1;
    let (tight_players, capacity_milli) =
        if repaired { capacity(&seats, &insts) } else { (0, u32::MAX) };
    let report = FillReport {
        attempts: filled.attempts,
        swaps: filled.swaps,
        divided: filled.divided,
        tight_players,
        capacity_milli,
    };
    let mut bundle = assemble(on, seed_name, players, &seats, &filled.placed, &spheres)?;
    // Each world's shuffle results, slot to thing by name: `slot_data` reaches the game client
    // and needs no change to the seed format.
    for (slot, table) in bundle.slots.iter_mut().zip(tables) {
        slot.slot_data["shuffles"] = json!(table);
    }
    Ok((bundle, report))
}

/// The one routing of a room to its fill, and the one gate after it
/// ([`crate::spread::gate`]): rooms of up to `rando_limits::FILL_EXACT_MAX_PLAYERS` players,
/// and rooms of up to `rando_limits::FILL_FALLBACK_MAX_PLAYERS` with a world that cannot be
/// filled alone, take the exact fill (round capped); other rooms the sphere-preserving fill. Every room, filled either way, passes the
/// same gate.
///
/// # Errors
/// As the fill that ran, or the gate.
pub(crate) fn fill_routed(
    seats: &[Seat<'_>],
    rng_seed: u64,
) -> Result<(room::RoomFilled, RoomSpheres), FillError> {
    let exact = || {
        room::fill_room(seats, &mut SpecRng::from_u64(rng_seed), rando_limits::FILL_MAX_ATTEMPTS)
    };
    let filled = if seats.len() > rando_limits::FILL_EXACT_MAX_PLAYERS {
        let level = crate::spread::Interdependence::for_room(seats.len());
        match crate::spread::fill_unchecked(seats, rng_seed, level) {
            // A world stuck alone may still fill with the others' locations, as it did
            // before the new fill: the exact fill, in a room small enough for it to finish
            // inside a job's limits. A larger room fails at once, naming the player.
            Err(FillError::Stuck { .. })
                if seats.len() <= rando_limits::FILL_FALLBACK_MAX_PLAYERS =>
            {
                exact()?
            }
            other => other?,
        }
    } else {
        exact()?
    };
    crate::spread::gate(seats, filled)
}

/// The room's early capacity ([`crate::capacity::early`]): players under 1, and the lowest
/// ratio in thousandths. Once per world and instance: players with the same pair share it.
fn capacity(seats: &[Seat<'_>], insts: &[&Instance]) -> (u32, u32) {
    let first = room::first_alike(seats.len(), |q, p| {
        std::ptr::eq(seats[q].w, seats[p].w) && insts[q] == insts[p]
    });
    let mut ratios: Vec<Option<f64>> = Vec::with_capacity(seats.len());
    let (mut tight, mut lowest) = (0u32, u32::MAX);
    for (p, s) in seats.iter().enumerate() {
        let ratio =
            if first[p] < p { ratios[first[p]] } else { crate::capacity::early(s.w, s.plan) };
        ratios.push(ratio);
        if let Some(r) = ratio {
            tight += u32::from(r < 1.0);
            // A ratio is at most the locations of a world: far below `u32::MAX` thousandths.
            lowest = lowest.min((r * 1000.0) as u32);
        }
    }
    (tight, lowest)
}

/// The bundle for filled `placed` (one row per seat) and the `spheres` that reached them.
fn assemble(
    (w, game, data, slot_data): On<'_>,
    seed_name: &str,
    players: &[Player],
    seats: &[Seat<'_>],
    placed: &[Vec<Option<room::Given>>],
    spheres: &RoomSpheres,
) -> Result<SeedBundle, String> {
    let flags: Vec<Vec<u8>> = players.iter().map(|p| p.instance.flags(w)).collect();
    let rows = room::placements_flagged(seats, placed, Some(spheres), &flags)?;
    let mut slots = Vec::with_capacity(players.len());
    for (k, (p, locations)) in players.iter().zip(rows).enumerate() {
        let start_inventory = p
            .instance
            .start_inventory
            .iter()
            .map(|key| w.item(key).map(|i| w.item_id(i)))
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| room::player(k, e))?;
        slots.push(Slot {
            id: u32::try_from(k + 1).map_err(|e| e.to_string())?,
            team: 0,
            name: p.name.clone(),
            game: game.to_owned(),
            kind: SlotKind::Player,
            minimum_client_version: Version { major: 0, minor: 0, build: 0 },
            group_members: Vec::new(),
            locations,
            slot_data: slot_data.of(w, &p.instance).map_err(|e| room::player(k, e))?,
            start_inventory,
            entrances: BTreeMap::new(),
        });
    }
    let connect_names = slots.iter().map(|s| (s.name.clone(), (s.team, s.id))).collect();
    Ok(SeedBundle {
        format: seed_bundle::FORMAT,
        seed_name: seed_name.to_owned(),
        generator_version: Version {
            major: rando_limits::SEED_GENERATOR_VERSION.0,
            minor: rando_limits::SEED_GENERATOR_VERSION.1,
            build: rando_limits::SEED_GENERATOR_VERSION.2,
        },
        server_options: ServerOptions {
            password: None,
            hint_cost: rando_limits::SEED_HINT_COST_PCT,
            location_check_points: rando_limits::SEED_CHECK_POINTS,
            release_mode: Mode::Auto,
            collect_mode: Mode::Goal,
            remaining_mode: Mode::Goal,
        },
        slots,
        connect_names,
        games: BTreeMap::from([(game.to_owned(), data)]),
        race_mode: 0,
        start_hints: Vec::new(),
    })
}

/// The world's names and ids as the game's data package, each name its label where it has one
/// ([`Compat`], which also checks that no two share a name); the checksum is the hash of both
/// tables, so it changes with them.
///
/// # Errors
/// A world too large.
pub(crate) fn game_data(w: &World, c: &Compat) -> Result<GameData, String> {
    let name = |labels: &std::collections::HashMap<String, String>, key: &str| {
        labels.get(key).cloned().unwrap_or_else(|| key.to_owned())
    };
    let items: BTreeMap<String, i64> = (0..u16::try_from(w.items()).map_err(|e| e.to_string())?)
        .map(|i| (name(&c.items, w.item_key(i)), w.item_id(i)))
        .collect();
    let locations: BTreeMap<String, i64> = (0..u32::try_from(w.locations())
        .map_err(|e| e.to_string())?)
        .map(|l| (name(&c.locations, w.loc_key(l)), w.loc_id(l)))
        .collect();
    let tables = serde_json::to_string(&json!({"items": items, "locations": locations}))
        .map_err(|e| e.to_string())?;
    let checksum = seed_bundle::bundle_hash(&tables)?.iter().map(|b| format!("{b:02x}")).collect();
    Ok(GameData {
        item_name_to_id: items,
        location_name_to_id: locations,
        checksum,
        ..GameData::default()
    })
}

#[cfg(test)]
mod tests {
    use crate::room::Compiled;

    /// Only a seed that cannot be finished as asked is one a hand placement can cause, and the
    /// only kind a settings file's `if_possible` lines are retried on (doc 20 section 2.11).
    #[test]
    fn cannot_finish_is_only_the_unfinishable_kinds() {
        use super::GenerateError as G;
        use crate::fill::FillError as F;
        let stuck = G::Fill(F::Stuck { item: "a".into(), player: 0, attempts: 1 });
        assert!(stuck.cannot_finish());
        assert!(G::Unbeatable { player: 0 }.cannot_finish());
        assert!(G::Unfinishable("x".into()).cannot_finish());
        assert!(!G::Message("x".into()).cannot_finish());
        assert!(!G::Fill(F::Count { items: 1, locations: 2 }).cannot_finish());
        assert!(!G::Fill(F::Instance("x".into())).cannot_finish());
        assert_eq!(String::from(G::Unfinishable("why".into())), "why");
    }
    use crate::synth::{Hostile, Shape, world};
    use crate::world::World;

    /// Two instances of one world are judged apart: a player whose instance excludes every other
    /// location (as much progression as locations that take it) is flagged, one whose instance
    /// excludes none is not, and players with the same instance share one reading.
    #[test]
    fn capacity_is_read_once_per_world_and_instance() {
        let (m, tight) = world(&Shape { checks: 200, ..Shape::hostile(Hostile::Tight) }, 23, 0);
        let open = crate::Instance { excluded: Vec::new(), ..tight.clone() };
        let insts = [&tight, &open, &tight, &open];
        let c = Compiled::shared(World::load(&m).unwrap(), &insts).unwrap();
        let (flagged, lowest) = super::capacity(&c.seats(), &insts);
        assert_eq!(flagged, 2);
        assert!(lowest < 1000, "{lowest}");
    }

    /// The one routing: a room of `FILL_EXACT_MAX_PLAYERS` is filled by the exact fill, one
    /// more player by the sphere-preserving fill, and the two fills place otherwise (so the
    /// test tells them apart). Fails if the threshold or the routing moves.
    #[test]
    fn rooms_over_the_exact_cap_take_the_sphere_preserving_fill() {
        use crate::room::{self, Given};
        use crate::spread::{Interdependence, fill_room_spread};
        let (m, inst) = crate::synth::uploaded(&Shape { checks: 120, ..Shape::default() }, 3, 0);
        let w = World::load(&m).unwrap();
        for n in [rando_limits::FILL_EXACT_MAX_PLAYERS, rando_limits::FILL_EXACT_MAX_PLAYERS + 1] {
            let players = crate::synth::players(&inst, n);
            let bundle = super::generate(&m, "s", &players, 7).unwrap();
            let insts: Vec<_> = players.iter().map(|p| &p.instance).collect();
            let c = Compiled::shared(w.clone(), &insts).unwrap();
            let seats = c.seats();
            let spread = fill_room_spread(&seats, 7, Interdependence::for_room(n)).unwrap().0;
            let exact = room::fill_room_spheres(
                &seats,
                &mut spec_rng::SpecRng::from_u64(7),
                rando_limits::FILL_MAX_ATTEMPTS,
            )
            .unwrap()
            .0;
            let rows = |placed: &[Vec<Option<Given>>]| {
                let rows = room::placements(&seats, placed, None).unwrap();
                rows.into_iter()
                    .map(|r| r.into_iter().map(|x| (x.location, x.item, x.receiver)).collect())
                    .collect::<Vec<Vec<_>>>()
            };
            let got: Vec<Vec<_>> = bundle
                .slots
                .iter()
                .map(|s| s.locations.iter().map(|x| (x.location, x.item, x.receiver)).collect())
                .collect();
            let (want, other) = if n > rando_limits::FILL_EXACT_MAX_PLAYERS {
                (rows(&spread.placed), rows(&exact.placed))
            } else {
                (rows(&exact.placed), rows(&spread.placed))
            };
            assert_eq!(got, want, "{n} players");
            assert_ne!(got, other, "{n} players: the fills cannot be told apart");
        }
    }

    /// A room of 16 or fewer players passes the same gate as a larger one: a duplicated item
    /// in the exact fill's placements fails it, and a filler confined to a placement group is
    /// placed in its group (the exact fill used to scatter it anywhere, which the gate refuses).
    #[test]
    fn a_small_room_passes_the_gate_and_keeps_confined_filler_in_its_group() {
        use crate::fill::FillError;
        let (mut m, mut inst) =
            crate::synth::uploaded(&Shape { checks: 120, ..Shape::default() }, 8, 0);
        crate::synth::gem(&mut m, &mut inst, 3, 4);
        let insts = vec![&inst; 6];
        let c = Compiled::shared(World::load(&m).unwrap(), &insts).unwrap();
        let seats = c.seats();
        let (f, _) = super::fill_routed(&seats, 3).unwrap();
        let mut confined = 0;
        for (p, row) in f.placed.iter().enumerate() {
            for (l, g) in row.iter().enumerate() {
                if let Some(g) = g.filter(|g| seats[usize::from(g.to)].plan.confined(g.item)) {
                    assert!(
                        crate::room::permits(&seats, g, p as u16, l as u32),
                        "{g:?} at {p}/{l}"
                    );
                    confined += 1;
                }
            }
        }
        assert!(confined > 0, "no confined filler: the test shows nothing");
        let mut twice = f.placed.clone();
        let at = |p: usize| twice[p].iter().position(Option::is_some).unwrap();
        let (a, b) = (at(0), at(1));
        twice[0][a] = twice[1][b];
        let filled = crate::room::RoomFilled { placed: twice, ..f };
        assert!(matches!(crate::spread::gate(&seats, filled), Err(FillError::Unsound(_))));
    }

    /// A room over 16 players with a world that cannot be filled alone falls back to the exact
    /// fill, which fills it with the other worlds' locations. Here player 1's every location
    /// reached with nothing held is excluded, so their first key has nowhere to go alone.
    /// Fails without the fallback (the new fill is stuck on player 1).
    /// `n` players of the gated synthetic world, player 1's every location reached with nothing
    /// held excluded, so their first key has nowhere to go alone.
    fn stuck_room(n: usize) -> (serde_json::Value, World, Vec<super::Player>) {
        use crate::synth::Hostile;
        let shape = Shape { checks: 60, ..Shape::hostile(Hostile::Gated) };
        let (m, inst) = crate::synth::uploaded(&shape, 2, 0);
        let w = World::load(&m).unwrap();
        let plan = crate::fill::Plan::new(&w, &inst).unwrap();
        let open = plan.solve(&w, &[]);
        let mut shut = inst.clone();
        shut.excluded =
            inst.locations.iter().filter(|k| open.reached(w.loc(k).unwrap())).cloned().collect();
        assert!(!shut.excluded.is_empty());
        let mut players = crate::synth::players(&inst, n);
        players[0].instance = shut;
        (m, w, players)
    }

    /// Past `FILL_FALLBACK_MAX_PLAYERS` a world stuck alone fails the room at once, naming
    /// the player, instead of an exact fill that cannot finish inside a job. Fails without the
    /// cap (the exact fill runs and fills the room).
    #[test]
    fn a_room_past_the_fallback_cap_fails_naming_the_stuck_player() {
        let (m, _, players) = stuck_room(rando_limits::FILL_FALLBACK_MAX_PLAYERS + 1);
        let e = super::generate(&m, "s", &players, 4).unwrap_err();
        assert!(e.starts_with("Stuck: player 1's item"), "{e}");
    }

    #[test]
    fn a_room_with_a_world_stuck_alone_falls_back_to_the_exact_fill() {
        use crate::fill::FillError;
        use crate::synth::Hostile;
        let (m, inst) =
            crate::synth::uploaded(&Shape { checks: 200, ..Shape::hostile(Hostile::Gated) }, 2, 0);
        let w = World::load(&m).unwrap();
        let plan = crate::fill::Plan::new(&w, &inst).unwrap();
        let open = plan.solve(&w, &[]);
        let mut shut = inst.clone();
        shut.excluded =
            inst.locations.iter().filter(|k| open.reached(w.loc(k).unwrap())).cloned().collect();
        assert!(!shut.excluded.is_empty());
        let n = rando_limits::FILL_EXACT_MAX_PLAYERS + 1;
        let mut players = crate::synth::players(&inst, n);
        players[0].instance = shut;
        let insts: Vec<_> = players.iter().map(|p| &p.instance).collect();
        let c = Compiled::shared(w.clone(), &insts).unwrap();
        let seats = c.seats();
        let level = crate::spread::Interdependence::for_room(n);
        let alone = crate::spread::fill_room_spread(&seats, 4, level);
        assert!(matches!(alone, Err(FillError::Stuck { player: 0, .. })), "{alone:?}");
        let bundle = super::generate(&m, "s", &players, 4).unwrap();
        let exact = crate::room::fill_room(
            &seats,
            &mut spec_rng::SpecRng::from_u64(4),
            rando_limits::FILL_MAX_ATTEMPTS,
        )
        .unwrap();
        let rows = crate::room::placements(&seats, &exact.placed, None).unwrap();
        for (slot, row) in bundle.slots.iter().zip(rows) {
            let got: Vec<_> =
                slot.locations.iter().map(|x| (x.location, x.item, x.receiver)).collect();
            let want: Vec<_> = row.iter().map(|x| (x.location, x.item, x.receiver)).collect();
            assert_eq!(got, want);
        }
    }

    /// A placement group with fewer locations than items confined to it is refused by name
    /// when the plan is made, not left to the fill to report stuck.
    #[test]
    fn a_group_too_small_for_its_confined_items_is_refused_by_name() {
        let (mut m, mut inst) =
            crate::synth::uploaded(&Shape { checks: 120, ..Shape::default() }, 8, 0);
        // 30 locations in the group, 40 gems confined to it.
        crate::synth::gem(&mut m, &mut inst, 40, 4);
        let e = super::generate(&m, "s", &crate::synth::players(&inst, 2), 1).unwrap_err();
        assert!(e.contains("player 1: placement group"), "{e}");
        assert!(e.contains("40 items are confined to it and it has 30 locations"), "{e}");
    }

    #[test]
    fn thousandths_are_written_with_three_places() {
        assert_eq!(super::thousandths(1125), "1.125");
        assert_eq!(super::thousandths(1000), "1.000");
        assert_eq!(super::thousandths(1100), "1.100");
        assert_eq!(super::thousandths(7), "0.007");
        assert_eq!(super::thousandths(0), "0.000");
        assert_eq!(super::thousandths(u64::from(u32::MAX)), "4294967.295");
    }
}
