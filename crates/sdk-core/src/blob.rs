//! The save blob (doc 21 sections 2.5 and 2.6): one opaque byte string, written in the same
//! save write as the game state it describes, and read back as untrusted input.
//!
//! Layout, format 1 (our own; every integer is an unsigned LEB128 varint unless noted):
//! `RSB`, format byte; world name, version (length-prefixed UTF-8) and manifest SHA-256 (32
//! bytes); mode byte (0 local, 1 online); the SDK version (3 varints). Local: engine version
//! (3 varints), settings hash (32 bytes), deflated seed (length-prefixed), the checks in the
//! order made and the hints asked (count, then 2-byte little-endian dense indexes). Online:
//! host, room key, slot plus one (0: not known yet), token flag and the token's host, room and
//! secret, `after`, `epoch`. Both: `H`, then the given set: placed sources (count, then sorted
//! triples, the slot as a delta from the last, the location zigzag-encoded on a new slot and as
//! a delta within one, the copy raw), start indexes (bit count, then bytes), gift ids (count,
//! the first raw, then deltas), unknown-kind uids (count, then 16 bytes each, ascending).
//! Online only: the checked bitset (bit count, which must be the world's location count, then
//! bytes). Nothing may follow.
use crate::{Error, World, keys};
use alloc::{collections::BTreeSet, format, string::String, vec::Vec};
use bits::BitSet;
use proto::cwp::{MAX_SAFE, MAX_SAFE_I64, Secret};
use proto::{Epoch, ItemSeq, Seq, SlotNo};
use rando_limits::{
    ROOM_MAX_PLAYERS, SAVE_BLOB_MAX_BYTES, SAVE_GIVEN_MAX, SAVE_HINTS_MAX,
    SAVE_SEED_MAX_INFLATED_BYTES, START_ITEMS_MAX,
};

const MAGIC: &[u8; 3] = b"RSB";
/// The format this SDK writes; it reads every older one.
pub const FORMAT: u8 = 1;

/// Where a delivered item came from: the compact half of its delivery uid (doc 21 section 2.1).
/// The given set stores these, so an item is given once per receiver whatever the order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Source {
    /// A placed item (`check`, `release`, `collect`, `link`): raw ids.
    Placed {
        /// The finding slot.
        from: SlotNo,
        /// The location id in `from`'s world.
        location: i64,
        /// Which item at that location.
        copy: u32,
    },
    /// A start item: its index in the settled start list.
    Start(u32),
    /// An admin gift: the id the server assigned.
    Gift(u64),
    /// A kind this SDK cannot store compactly: the full 128-bit `item_uid`.
    Other([u8; 16]),
}

/// The slot token, stored with the host and room it was issued for (doc 21 section 2.7).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Token {
    /// The host it was issued for.
    pub host: String,
    /// The room key it was issued for.
    pub room: String,
    /// The token.
    pub secret: Secret,
}

/// What only a local save holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalSave {
    /// The engine version that filled the seed.
    pub engine: [u32; 3],
    /// The settings hash (doc 20 section 6).
    pub settings_hash: [u8; 32],
    /// The one-player v2 seed, raw deflate.
    pub seed: Vec<u8>,
    /// Checks in the order made, as dense location indexes: the room log.
    pub order: Vec<u16>,
    /// Hints asked, in order.
    pub hints: Vec<u16>,
}

/// The mode-specific half of a blob.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Mode {
    /// A room of one in the game process.
    Local(LocalSave),
    /// A room on a server.
    Online {
        /// The server host.
        host: String,
        /// The room key.
        room: String,
        /// The slot, once a `welcome` named it.
        slot: Option<SlotNo>,
        /// The token, if paired; `export_blob` drops it.
        token: Option<Token>,
        /// Room `seq` of the resume point's item event.
        after: Seq,
        /// Room epoch of that cursor.
        epoch: Epoch,
    },
}

/// A decoded save blob: everything a session needs to resume.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Blob {
    /// The world's name, version and manifest hash.
    pub world: (String, String, [u8; 32]),
    /// The SDK that wrote it.
    pub sdk: [u32; 3],
    /// Local or online fields.
    pub mode: Mode,
    /// The resume point `H`: every item at or below it is in `given`.
    pub h: ItemSeq,
    /// Every source the game has given.
    pub given: BTreeSet<Source>,
    /// Checked locations, by dense index (from `order` in a local save).
    pub checked: BitSet,
}

fn invalid(detail: impl Into<String>) -> Error {
    Error::new(keys::SAVE_INVALID, detail)
}

/// The caps a blob's fields must meet. `decode` refuses a blob past them, and the session checks
/// every value against them where it enters, so it never saves a blob it could not load.
pub(crate) mod cap {
    use proto::SlotNo;
    use rando_limits::{Limits, ROOM_MAX_PLAYERS};

    /// World name, bytes.
    pub const WORLD_NAME: usize = Limits::DESIGN.world_name_max_bytes;
    /// World version, bytes.
    pub const WORLD_VERSION: usize = Limits::DESIGN.world_version_max_bytes;
    /// Server host, bytes, for the session and its token.
    pub const HOST: usize = Limits::DESIGN.world_url_max_bytes;
    /// Room key, bytes, for the session and its token.
    pub const ROOM: usize = proto::cwp::NAME_MAX;

    /// A slot number a room can have: the session's own, or a placed item's finder.
    pub const fn slot(s: SlotNo) -> bool {
        s.0 as usize <= ROOM_MAX_PLAYERS
    }
}

/// This SDK's version, from the crate version.
pub fn sdk_version() -> [u32; 3] {
    let mut v = [0; 3];
    for (slot, part) in v.iter_mut().zip(env!("CARGO_PKG_VERSION").split('.')) {
        *slot = part.parse().unwrap_or(0);
    }
    v
}

struct W(Vec<u8>);

impl W {
    fn u(&mut self, mut v: u64) {
        loop {
            let b = (v & 0x7f) as u8;
            v >>= 7;
            if v == 0 {
                self.0.push(b);
                return;
            }
            self.0.push(b | 0x80);
        }
    }
    fn i(&mut self, v: i64) {
        self.u(((v << 1) ^ (v >> 63)) as u64);
    }
    fn bytes(&mut self, b: &[u8]) {
        self.u(b.len() as u64);
        self.0.extend_from_slice(b);
    }
    fn bits(&mut self, s: &BitSet) {
        self.u(s.len() as u64);
        let n = s.len().div_ceil(8);
        self.0.extend(s.words().iter().flat_map(|w| w.to_le_bytes()).take(n));
    }
    fn u16s(&mut self, v: &[u16]) {
        self.u(v.len() as u64);
        self.0.extend(v.iter().flat_map(|x| x.to_le_bytes()));
    }
}

struct R<'a>(&'a [u8]);

impl<'a> R<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], Error> {
        if n > self.0.len() {
            return Err(invalid("ends early"));
        }
        let (a, b) = self.0.split_at(n);
        self.0 = b;
        Ok(a)
    }
    fn fixed<const N: usize>(&mut self) -> Result<[u8; N], Error> {
        let mut out = [0; N];
        out.copy_from_slice(self.take(N)?);
        Ok(out)
    }
    /// A canonical varint: no padding zero byte, no bits past 64.
    fn u(&mut self) -> Result<u64, Error> {
        let mut v = 0_u64;
        for shift in (0..64).step_by(7) {
            let b = self.take(1)?[0];
            if shift == 63 && b > 1 {
                return Err(invalid("varint above 64 bits"));
            }
            v |= u64::from(b & 0x7f) << shift;
            if b & 0x80 == 0 {
                if b == 0 && shift > 0 {
                    return Err(invalid("varint is not canonical"));
                }
                return Ok(v);
            }
        }
        Err(invalid("varint too long"))
    }
    /// A varint at most `max`.
    fn upto(&mut self, max: u64, what: &str) -> Result<u64, Error> {
        let v = self.u()?;
        if v > max {
            return Err(invalid(format!("{what} {v} is above {max}")));
        }
        Ok(v)
    }
    fn count(&mut self, max: usize, what: &str) -> Result<usize, Error> {
        Ok(self.upto(max as u64, what)? as usize)
    }
    fn i(&mut self) -> Result<i64, Error> {
        let z = self.u()?;
        let v = ((z >> 1) as i64) ^ -((z & 1) as i64);
        // `abs` would overflow on `i64::MIN`.
        if !(-MAX_SAFE_I64..=MAX_SAFE_I64).contains(&v) {
            return Err(invalid("id outside the CWP range"));
        }
        Ok(v)
    }
    fn bytes(&mut self, max: usize, what: &str) -> Result<&'a [u8], Error> {
        let n = self.count(max, what)?;
        self.take(n)
    }
    fn str(&mut self, max: usize, what: &str) -> Result<String, Error> {
        let b = self.bytes(max, what)?;
        core::str::from_utf8(b)
            .map(String::from)
            .map_err(|_| invalid(format!("{what} is not UTF-8")))
    }
    /// A bitset of exactly `len` bits when `len` is given, else of at most `max`.
    fn bits(&mut self, len: Option<usize>, max: usize, what: &str) -> Result<BitSet, Error> {
        let n = self.count(max, what)?;
        if len.is_some_and(|l| l != n) {
            return Err(invalid(format!("{what} has {n} bits, not the world's {len:?}")));
        }
        let mut words = alloc::vec![0_u64; n.div_ceil(64)];
        for (i, b) in self.take(n.div_ceil(8))?.iter().enumerate() {
            words[i / 8] |= u64::from(*b) << (8 * (i % 8));
        }
        BitSet::from_words(words, n)
            .ok_or_else(|| invalid(format!("{what} has bits past its length")))
    }
    fn u16s(&mut self, max: usize, what: &str) -> Result<Vec<u16>, Error> {
        let n = self.count(max, what)?;
        let b = self.take(n * 2)?;
        Ok(b.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes(*c)).collect())
    }
}

impl Blob {
    /// The blob's bytes.
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        let mut w = W(Vec::new());
        w.0.extend_from_slice(MAGIC);
        w.0.push(FORMAT);
        w.bytes(self.world.0.as_bytes());
        w.bytes(self.world.1.as_bytes());
        w.0.extend_from_slice(&self.world.2);
        w.0.push(u8::from(matches!(self.mode, Mode::Online { .. })));
        self.sdk.iter().for_each(|v| w.u(u64::from(*v)));
        match &self.mode {
            Mode::Local(l) => {
                l.engine.iter().for_each(|v| w.u(u64::from(*v)));
                w.0.extend_from_slice(&l.settings_hash);
                w.bytes(&l.seed);
                w.u16s(&l.order);
                w.u16s(&l.hints);
            }
            Mode::Online { host, room, slot, token, after, epoch } => {
                w.bytes(host.as_bytes());
                w.bytes(room.as_bytes());
                w.u(slot.map_or(0, |s| u64::from(s.0) + 1));
                w.0.push(u8::from(token.is_some()));
                if let Some(t) = token {
                    w.bytes(t.host.as_bytes());
                    w.bytes(t.room.as_bytes());
                    w.bytes(t.secret.as_str().as_bytes());
                }
                w.u(after.0);
                w.u(epoch.0);
            }
        }
        w.u(self.h.0);
        self.encode_given(&mut w);
        if matches!(self.mode, Mode::Online { .. }) {
            w.bits(&self.checked);
        }
        w.0
    }

    fn encode_given(&self, w: &mut W) {
        let placed: Vec<_> = self
            .given
            .iter()
            .filter_map(|s| match *s {
                Source::Placed { from, location, copy } => Some((from.0, location, copy)),
                _ => None,
            })
            .collect();
        w.u(placed.len() as u64);
        let mut prev: Option<(u32, i64)> = None;
        for &(from, location, copy) in &placed {
            match prev {
                Some((pf, pl)) if pf == from => {
                    w.u(0);
                    w.u(location.abs_diff(pl));
                }
                Some((pf, _)) => {
                    w.u(u64::from(from - pf));
                    w.i(location);
                }
                None => {
                    w.u(u64::from(from));
                    w.i(location);
                }
            }
            w.u(u64::from(copy));
            prev = Some((from, location));
        }
        let starts: Vec<u32> = self
            .given
            .iter()
            .filter_map(|s| if let Source::Start(i) = s { Some(*i) } else { None })
            .collect();
        let mut set = BitSet::new(starts.last().map_or(0, |i| *i as usize + 1));
        starts.iter().for_each(|i| {
            set.insert(*i as usize);
        });
        w.bits(&set);
        let gifts: Vec<u64> = self
            .given
            .iter()
            .filter_map(|s| if let Source::Gift(g) = s { Some(*g) } else { None })
            .collect();
        w.u(gifts.len() as u64);
        let mut last = 0;
        for (i, g) in gifts.iter().enumerate() {
            w.u(if i == 0 { *g } else { g - last });
            last = *g;
        }
        let others: Vec<&[u8; 16]> = self
            .given
            .iter()
            .filter_map(|s| if let Source::Other(u) = s { Some(u) } else { None })
            .collect();
        w.u(others.len() as u64);
        others.iter().for_each(|u| w.0.extend_from_slice(*u));
    }

    /// Reads and checks a blob against the world the game passed (doc 21 section 2.6): sizes
    /// and counts against the `rando-limits` caps, every index against the world, the seed
    /// inflated under its cap. Nothing in it is used before every check passed.
    pub fn decode(bytes: &[u8], world: &World) -> Result<Self, Error> {
        if bytes.len() > SAVE_BLOB_MAX_BYTES {
            return Err(invalid(format!("{} bytes, above {SAVE_BLOB_MAX_BYTES}", bytes.len())));
        }
        let mut r = R(bytes);
        if r.take(3)? != MAGIC {
            return Err(invalid("not a save blob"));
        }
        match r.take(1)?[0] {
            0 => return Err(invalid("format 0")),
            f if f > FORMAT => {
                return Err(Error::new(
                    keys::SAVE_TOO_NEW,
                    format!("format {f}; this SDK reads {FORMAT}"),
                ));
            }
            _ => {}
        }
        let name = r.str(cap::WORLD_NAME, "world name")?;
        let version = r.str(cap::WORLD_VERSION, "world version")?;
        let hash = r.fixed::<32>()?;
        if (&name, &version, hash) != (&world.name, &world.version, world.hash) {
            return Err(Error::new(keys::WORLD_MISMATCH, format!("saved for {name} {version}")));
        }
        let online = match r.take(1)?[0] {
            0 => false,
            1 => true,
            m => return Err(invalid(format!("mode {m}"))),
        };
        let sdk = version3(&mut r)?;
        let locations = world.location_count();
        let mut checked = BitSet::new(locations);
        let mode = if online {
            let host = r.str(cap::HOST, "host")?;
            let room = r.str(cap::ROOM, "room key")?;
            let slot = r.u()?.checked_sub(1).map(|s| SlotNo(u32::try_from(s).unwrap_or(u32::MAX)));
            if slot.is_some_and(|s| !cap::slot(s)) {
                return Err(invalid("slot above the room cap"));
            }
            let token = match r.take(1)?[0] {
                0 => None,
                1 => Some(Token {
                    host: r.str(cap::HOST, "token host")?,
                    room: r.str(cap::ROOM, "token room")?,
                    secret: Secret::new(r.str(proto::cwp::SECRET_MAX, "token")?)
                        .map_err(|_| invalid("token is not a CWP secret"))?,
                }),
                t => return Err(invalid(format!("token flag {t}"))),
            };
            let after = Seq(r.upto(MAX_SAFE, "after")?);
            let epoch = Epoch(r.upto(MAX_SAFE, "epoch")?);
            Mode::Online { host, room, slot, token, after, epoch }
        } else {
            let engine = version3(&mut r)?;
            let settings_hash = r.fixed::<32>()?;
            let seed = r.bytes(SAVE_BLOB_MAX_BYTES, "seed")?.to_vec();
            inflate(&seed)?;
            let order = r.u16s(locations, "checks")?;
            for i in &order {
                if !checked.insert(usize::from(*i)) {
                    return Err(invalid(format!("check index {i} is outside the world")));
                }
            }
            if checked.count() != order.len() {
                return Err(invalid("a check is listed twice"));
            }
            let hints = r.u16s(SAVE_HINTS_MAX, "hints")?;
            if let Some(i) = hints.iter().find(|i| usize::from(**i) >= locations) {
                return Err(invalid(format!("hint index {i} is outside the world")));
            }
            Mode::Local(LocalSave { engine, settings_hash, seed, order, hints })
        };
        let h = ItemSeq(r.upto(MAX_SAFE, "H")?);
        let given = decode_given(&mut r)?;
        if online {
            checked = r.bits(Some(locations), locations, "checked bitset")?;
        }
        if !r.0.is_empty() {
            return Err(invalid("bytes after the end"));
        }
        Ok(Self { world: (name, version, hash), sdk, mode, h, given, checked })
    }

    /// The local save's seed, inflated (checked under its cap by `decode`).
    pub fn seed(&self) -> Option<Result<Vec<u8>, Error>> {
        match &self.mode {
            Mode::Local(l) => Some(inflate(&l.seed)),
            Mode::Online { .. } => None,
        }
    }
}

fn version3(r: &mut R<'_>) -> Result<[u32; 3], Error> {
    let mut v = [0; 3];
    for x in &mut v {
        *x = r.upto(u64::from(u32::MAX), "version")? as u32;
    }
    Ok(v)
}

/// Inflates a seed, stopping at `SAVE_SEED_MAX_INFLATED_BYTES`, so a deflate bomb fails fast.
fn inflate(deflated: &[u8]) -> Result<Vec<u8>, Error> {
    miniz_oxide::inflate::decompress_to_vec_with_limit(deflated, SAVE_SEED_MAX_INFLATED_BYTES)
        .map_err(|e| invalid(format!("seed does not inflate under the cap: {:?}", e.status)))
}

fn decode_given(r: &mut R<'_>) -> Result<BTreeSet<Source>, Error> {
    let mut given = BTreeSet::new();
    let mut left = SAVE_GIVEN_MAX;
    // Every kind counts toward the one cap.
    let take = |r: &mut R<'_>, left: &mut usize, what| {
        let n = r.count(*left, what)?;
        *left -= n;
        Ok::<_, Error>(n)
    };
    let mut prev: Option<(u32, i64, u32)> = None;
    for _ in 0..take(r, &mut left, "given entries")? {
        let d = r.upto(ROOM_MAX_PLAYERS as u64, "slot")? as u32;
        let (from, location) = match prev {
            Some((pf, pl, _)) if d == 0 => {
                let loc = pl.checked_add_unsigned(r.u()?).filter(|l| *l <= MAX_SAFE_I64);
                (pf, loc.ok_or_else(|| invalid("location outside the CWP range"))?)
            }
            Some((pf, _, _)) => (pf + d, r.i()?),
            None => (d, r.i()?),
        };
        if !cap::slot(SlotNo(from)) {
            return Err(invalid(format!("slot {from} is above the room cap")));
        }
        let copy = r.upto(u64::from(u32::MAX), "copy")? as u32;
        let t = (from, location, copy);
        if prev.is_some_and(|p| p >= t) {
            return Err(invalid("placed entries are unsorted or repeated"));
        }
        prev = Some(t);
        given.insert(Source::Placed { from: SlotNo(from), location, copy });
    }
    let starts = r.bits(None, START_ITEMS_MAX, "start items")?;
    if starts.count() > left {
        return Err(invalid("given set above its cap"));
    }
    left -= starts.count();
    given.extend(starts.ones().map(|i| Source::Start(i as u32)));
    let mut last = 0_u64;
    for i in 0..take(r, &mut left, "gifts")? {
        let d = r.u()?;
        if i > 0 && d == 0 {
            return Err(invalid("a gift is listed twice"));
        }
        last = last
            .checked_add(d)
            .filter(|g| *g <= MAX_SAFE)
            .ok_or_else(|| invalid("gift id out of range"))?;
        given.insert(Source::Gift(last));
    }
    let mut prev: Option<[u8; 16]> = None;
    for _ in 0..take(r, &mut left, "unknown-kind entries")? {
        let u = r.fixed::<16>()?;
        if prev.is_some_and(|p| p >= u) {
            return Err(invalid("unknown-kind entries are unsorted or repeated"));
        }
        prev = Some(u);
        given.insert(Source::Other(u));
    }
    Ok(given)
}
