//! The world a session plays: its identity (name, version, manifest SHA-256, which a blob must
//! match) and its id tables, read from `rando.lock` (doc 19 section 3.1). A location is its
//! dense index here (position in id order), which the checked bitset and the local check list
//! use; ids appear only on the wire and in the API.
use crate::{Error, blob::cap, keys, text::clean};
use alloc::{collections::BTreeMap, format, string::String, vec::Vec};
use rando_limits::{
    LOCK_FORMAT, LockIdError, LockIds, MANIFEST_NAME_MAX_BYTES, WORLD_TABLE_MAX, is_lock_format,
};
use serde_json::Value;

/// One world's identity and id tables.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct World {
    /// The world's name (`rando.lock` `world`).
    pub name: String,
    /// The world's version.
    pub version: String,
    /// SHA-256 of the world's manifest.
    pub hash: [u8; 32],
    /// Location ids, ascending: the dense index is the position.
    locations: Vec<i64>,
    /// Location name to id.
    location_names: BTreeMap<String, i64>,
    /// Item id to name.
    items: BTreeMap<i64, String>,
}

fn bad(detail: impl Into<String>) -> Error {
    Error::new(keys::WORLD_INVALID, detail)
}

/// One `rando.lock` table (`items` or `checks`): key to id, by the lock rule every reader
/// shares. A key must already be clean UI text: cleaning it here could merge two keys and
/// silently drop an id.
fn table(lock: &Value, what: &str) -> Result<BTreeMap<String, i64>, Error> {
    let entries = lock
        .get(what)
        .and_then(Value::as_object)
        .ok_or_else(|| bad(format!("no `{what}` object")))?;
    if entries.len() > WORLD_TABLE_MAX {
        return Err(bad(format!("{what}: more than {WORLD_TABLE_MAX} entries")));
    }
    let mut ids = LockIds::default();
    let mut out = BTreeMap::new();
    for (key, e) in entries {
        if clean(key, MANIFEST_NAME_MAX_BYTES) != *key {
            return Err(bad(format!("{what} {key:?}: above the name cap or not plain text")));
        }
        let id = ids.admit(e.get("id").and_then(Value::as_i64)).map_err(|err| match err {
            LockIdError::OutOfRange => bad(format!("{what} {key:?}: no id in 1 to 2^53 - 1")),
            LockIdError::Repeated(id) => bad(format!("two {what} have id {id}")),
        })?;
        out.insert(key.clone(), id);
    }
    Ok(out)
}

impl World {
    /// Reads a world's ids from its `rando.lock` text. Retired keys stay in a lock, so their
    /// ids count as this world's too; a retired location is simply never checked.
    pub fn from_lock(lock: &str, version: &str, hash: [u8; 32]) -> Result<Self, Error> {
        let lock: Value = serde_json::from_str(lock).map_err(|e| bad(format!("{e}")))?;
        if let Some(f) = lock.get("format")
            && !is_lock_format(f.as_i64())
        {
            return Err(bad(format!("lock format {f}; this SDK reads {LOCK_FORMAT}")));
        }
        let name =
            lock.get("world").and_then(Value::as_str).ok_or_else(|| bad("no `world` string"))?;
        if name.len() > cap::WORLD_NAME || version.len() > cap::WORLD_VERSION {
            return Err(bad("world name or version above its cap"));
        }
        let location_names = table(&lock, "checks")?;
        let items = table(&lock, "items")?.into_iter().map(|(n, id)| (id, n)).collect();
        let mut locations: Vec<i64> = location_names.values().copied().collect();
        locations.sort_unstable();
        Ok(Self {
            name: name.into(),
            version: version.into(),
            hash,
            locations,
            location_names,
            items,
        })
    }

    /// The dense index of a location id.
    #[must_use]
    pub fn location_index(&self, id: i64) -> Option<usize> {
        self.locations.binary_search(&id).ok()
    }

    /// The location id at a dense index.
    #[must_use]
    pub fn location_id(&self, index: usize) -> Option<i64> {
        self.locations.get(index).copied()
    }

    /// How many locations the world has: the checked bitset's length.
    #[must_use]
    pub fn location_count(&self) -> usize {
        self.locations.len()
    }

    /// A location's id by name, for `checked_name`.
    #[must_use]
    pub fn location_by_name(&self, name: &str) -> Option<i64> {
        self.location_names.get(name).copied()
    }

    /// An item's name, when the id is this world's.
    #[must_use]
    pub fn item_name(&self, id: i64) -> Option<&str> {
        self.items.get(&id).map(String::as_str)
    }
}
