# Example worlds

Eight invented worlds, written in the `.rando` language (see [`docs/world-build.md`](../docs/world-build.md)). Every name in them is made up. They live under `crates/world-build/tests/fixtures/` because the tests build, validate and fill every one, so they stay correct. Each folder has a README of what it shows and what the language cannot express yet, and at least one settings file (`.randoset`, design doc 20) written the way a player of that genre would.

| World | Genre | Its settings file shows |
|---|---|---|
| [`tidewell`](../crates/world-build/tests/fixtures/tidewell/) | The minimal teaching world; read it first | A world preset (`presets/relaxed.randoset`), `preset relaxed`, `start_with` from the shuffle |
| [`cinderfall`](../crates/world-build/tests/fixtures/cinderfall/) | Adventure: dungeons, keys, an entrance shuffle | `chance`, `between`, a `when` block, `place ... if_possible` |
| [`neon_cadence`](../crates/world-build/tests/fixtures/neon_cadence/) | Rhythm game: a generated song catalog and an overlay | `between` leaning to the middle, a nested `chance`, `any` on a cosmetic option |
| [`meridian_front`](../crates/world-build/tests/fixtures/meridian_front/) | Real-time strategy campaign | `one_of`, `start_with` items, a `with 25%` block |
| [`cobalt_warrens`](../crates/world-build/tests/fixtures/cobalt_warrens/) | Exploration platformer on one map | `chance` over trick levels, a `when` block, `no_important_at` |
| [`gloam_delve`](../crates/world-build/tests/fixtures/gloam_delve/) | Run-based roguelike | `between` leaning low, `any` on a range, `some_of` |
| [`oathbound_tale`](../crates/world-build/tests/fixtures/oathbound_tale/) | Turn-based party RPG | `between` leaning high, `-=` in a block, `place`, `place ... copy` |
| [`bramble_isles`](../crates/world-build/tests/fixtures/bramble_isles/) | Collect-a-thon 3D platformer | `+=` in a block, `place one_of(...) at ... 50%` |

Try one (from the repository root):

```sh
cargo run -p world-build --bin rando -- validate crates/world-build/tests/fixtures/cinderfall
cargo run -p world-build --bin rando -- validate crates/world-build/tests/fixtures/cinderfall/adventurer.randoset
cargo run -p world-build --bin rando -- generate crates/world-build/tests/fixtures/cinderfall --settings crates/world-build/tests/fixtures/cinderfall/adventurer.randoset --seed 1 -o target/examples
```
