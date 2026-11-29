//! The compatible wire (doc 22 of the docs repo): what an unchanged Archipelago-compatible game
//! client reads, from the manifest's optional `compat` table and the `label` of its items and
//! locations. The one reading of both, for every seed path ([`crate::seed`],
//! [`crate::prepared`]):
//!
//! - `compat.game`: the slot game and the data package's game, in place of the world's key;
//! - `label`: an item's or location's name in the data package, in place of its key;
//! - `compat.top_level_options`: each slot's option values at the top of its `slot_data`, as
//!   the integers the engine holds (a toggle 0 or 1, a range its number, a choice its 0-based
//!   index);
//! - `compat.constants`: string, integer or boolean values added to every slot's `slot_data`.
//!
//! Placements never go in `slot_data`: only options and constants can be named here.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::fill::Instance;
use crate::seed::{checked_name, manifest_game};
use crate::world::World;

/// The `slot_data` keys the engine and the build tool write themselves: no option or constant
/// may take one.
pub const RESERVED_SLOT_DATA: [&str; 2] = ["settings", "shuffles"];

/// What a seed adds to each slot's `slot_data` (the part of `compat` a prepared world keeps).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SlotData {
    /// Each option at the top level.
    #[serde(default)]
    pub top_level_options: bool,
    /// Values every slot gets.
    #[serde(default)]
    pub constants: Map<String, Value>,
}

impl SlotData {
    /// Whether it adds nothing.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        !self.top_level_options && self.constants.is_empty()
    }

    /// One slot's `slot_data` on world `w` for `inst`: its options (the world's default where
    /// the instance leaves one out, as the fill reads them), then the constants.
    #[must_use]
    pub fn of(&self, w: &World, inst: &Instance) -> Value {
        let mut out = Map::new();
        if self.top_level_options {
            for k in 0..w.options() {
                let key = w.option_key(k);
                // `at.` options are shuffle results, not options a player set.
                if key.starts_with("at.") {
                    continue;
                }
                let v = inst.options.get(key).copied().unwrap_or(i64::from(w.option_default(k)));
                out.insert(key.to_owned(), v.into());
            }
        }
        out.extend(self.constants.clone());
        Value::Object(out)
    }
}

/// A manifest's `compat` table and labels, checked.
#[derive(Debug, Clone, Default)]
pub struct Compat {
    /// The wire game: `compat.game`, or the world's key.
    pub game: String,
    /// What each slot's `slot_data` gets.
    pub slot_data: SlotData,
    /// Item key to label.
    pub items: HashMap<String, String>,
    /// Location key to label.
    pub locations: HashMap<String, String>,
}

/// Read and check `m`'s `compat` table and labels.
///
/// # Errors
/// A manifest without a game, a `compat` that is not an object or holds an unknown key, a
/// `compat.game` that is not a clean name, a constant that is not a string, integer or boolean
/// or that shares a reserved key's or an option's name, an option named as a reserved key, a
/// label that is not a clean name, or a label repeated within items or within locations.
pub fn read(m: &Value) -> Result<Compat, String> {
    let key = manifest_game(m)?;
    let c = m.get("compat").cloned().unwrap_or(Value::Null);
    let game = match c.get("game") {
        None => key.to_owned(),
        Some(g) => clean("compat.game", g)?,
    };
    let slot_data: SlotData = match c {
        Value::Null => SlotData::default(),
        Value::Object(mut o) => {
            o.remove("game");
            serde_json::from_value(Value::Object(o)).map_err(|e| format!("compat: {e}"))?
        }
        _ => return Err("the manifest's \"compat\" is not an object".to_owned()),
    };
    let options: Vec<&str> =
        m["options"].as_array().into_iter().flatten().filter_map(|o| o["key"].as_str()).collect();
    if slot_data.top_level_options
        && let Some(o) = options.iter().find(|o| RESERVED_SLOT_DATA.contains(o))
    {
        return Err(format!("option {o:?} cannot go at the top of slot_data: the name is taken"));
    }
    for (k, v) in &slot_data.constants {
        if !(v.is_string() || v.is_i64() || v.is_u64() || v.is_boolean()) {
            return Err(format!("compat constant {k:?} is not a string, integer or boolean"));
        }
        if RESERVED_SLOT_DATA.contains(&k.as_str()) || options.contains(&k.as_str()) {
            return Err(format!(
                "compat constant {k:?} shares the name of an option or {RESERVED_SLOT_DATA:?}"
            ));
        }
    }
    Ok(Compat { game, slot_data, items: labels(m, "items")?, locations: labels(m, "locations")? })
}

/// A wire name: [`checked_name`], and no space at either end (the client matches it exactly).
fn clean(what: &str, v: &Value) -> Result<String, String> {
    let s = v.as_str().ok_or_else(|| format!("the manifest's {what:?} is not a string"))?;
    if checked_name(what, s)? != s {
        return Err(format!("the manifest's {what:?} has a space at an end"));
    }
    Ok(s.to_owned())
}

/// Key to label for the manifest's `kind` (`items` or `locations`); no label repeats.
fn labels(m: &Value, kind: &str) -> Result<HashMap<String, String>, String> {
    let mut out = HashMap::new();
    let mut seen = std::collections::HashSet::new();
    for row in m[kind].as_array().into_iter().flatten() {
        let (Some(key), Some(label)) = (row["key"].as_str(), row.get("label")) else { continue };
        let label = clean(&format!("{kind}[{key:?}].label"), label)?;
        if !seen.insert(label.clone()) {
            return Err(format!("{kind}: label {label:?} repeats"));
        }
        out.insert(key.to_owned(), label);
    }
    Ok(out)
}
