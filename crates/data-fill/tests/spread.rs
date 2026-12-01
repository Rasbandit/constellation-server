//! The sphere-preserving fill (`data_fill::spread`) gives the same bytes on any number of
//! threads: a seed on a pool of one thread and on pools of several, compared byte for byte.
//! Fails if any draw or merge depends on which thread finishes first.

use data_fill::seed::generate;
use data_fill::spread::{Interdependence, fill_room_spread};
use data_fill::synth::{Shape, mixed, players, uploaded};

/// `f` on a pool of `threads` threads.
fn on<R: Send>(threads: usize, f: impl FnOnce() -> R + Send) -> R {
    rayon::ThreadPoolBuilder::new().num_threads(threads).build().unwrap().install(f)
}

#[test]
fn a_seed_is_the_same_bytes_on_any_number_of_threads() {
    let (manifest, instance) = uploaded(&Shape { checks: 200, ..Shape::default() }, 2, 0);
    let mut ps = players(&instance, 48);
    // Some seats with settings of their own, so not every plan is shared.
    for p in ps.iter_mut().step_by(5) {
        p.instance.excluded = vec!["l1".into(), "l7".into()];
    }
    let seed = |threads| {
        on(threads, || serde_json::to_vec(&generate(&manifest, "s", &ps, 11).unwrap()).unwrap())
    };
    let one = seed(1);
    for threads in [2, 3, 8] {
        assert!(seed(threads) == one, "{threads} threads gave other bytes");
    }
}

/// A room of today's exact fill (16 players or fewer) is the same bytes on any number of
/// threads too: only its final sweep runs in parallel.
#[test]
fn a_small_room_is_the_same_bytes_on_any_number_of_threads() {
    let (manifest, instance) = uploaded(&Shape { checks: 200, ..Shape::default() }, 4, 0);
    let ps = players(&instance, 8);
    let seed = |threads| {
        on(threads, || serde_json::to_vec(&generate(&manifest, "s", &ps, 5).unwrap()).unwrap())
    };
    let one = seed(1);
    assert!(seed(8) == one, "8 threads gave other bytes");
}

#[test]
fn a_room_of_mixed_worlds_fills_the_same_on_any_number_of_threads() {
    let shapes =
        [Shape { checks: 150, ..Shape::heavy() }, Shape { checks: 120, ..Shape::default() }];
    let c = mixed(&shapes, 3, 64).unwrap();
    let seats = c.seats();
    let fill = |threads| {
        on(threads, || {
            let (f, sp) = fill_room_spread(&seats, 21, Interdependence::Medium).unwrap();
            (f.placed, sp)
        })
    };
    let one = fill(1);
    for threads in [2, 8] {
        assert!(fill(threads) == one, "{threads} threads filled otherwise");
    }
}
