//! The session state machine (doc 21 sections 2.1 to 2.4 and 2.8): items deduplicated by
//! delivery uid, checks kept in one bitset and re-sent on every `Live`, acks gated on
//! `saved(gen)`, backoff, and checks on every frame from the server.
use crate::blob::{Blob, LocalSave, Mode, Source, Token, cap, sdk_version};
use crate::{Error, World, keys, text::clean};
use alloc::collections::{BTreeMap, BTreeSet, VecDeque};
use alloc::{format, string::String, string::ToString, vec, vec::Vec};
use bits::BitSet;
use proto::cwp::{
    Ack, Beat, Check, ClientFrame, ClientInfo, ClientKind, Cmd, CmdId, CmdResult, ErrorBody,
    EventFrame, Get, GetOk, Hello, ItemFlag, ItemGrant, Limits, NAME_MAX, Outcome, Resume,
    ResumeStatus, Secret, ServerFrame, StatePath, TypeName, Want, Welcome, decode_server,
};
use proto::{Epoch, ItemSeq, Retry, Seq, SlotNo};
use rando_limits::{
    CWP_FRAME_MAX_BYTES, CWP_FRAMES_PER_POLL_MAX, RECONNECT_BACKOFF_FIRST_MS,
    RECONNECT_BACKOFF_MAX_MS, RECONNECT_HEALTHY_MS, SAVE_GIVEN_MAX, SEED_GENERATOR_VERSION,
};
use spec_rng::SpecRng;

/// What the host feeds the session.
#[derive(Debug, Clone, PartialEq, Eq)]
///
/// Each names the connection it is about, the `conn` of the [`Output::Connect`] that asked for
/// it. One about an older connection is from a socket already given up on, and is ignored: a
/// late close report or message from it never touches the new one.
pub enum Input {
    /// That connection is open.
    Opened {
        /// The connection.
        conn: u64,
    },
    /// One text message from the server on that connection.
    Message {
        /// The connection.
        conn: u64,
        /// The message.
        text: String,
    },
    /// That connection closed or failed.
    Closed {
        /// The connection.
        conn: u64,
    },
}

impl Input {
    const fn conn(&self) -> u64 {
        match self {
            Self::Opened { conn } | Self::Message { conn, .. } | Self::Closed { conn } => *conn,
        }
    }
}

/// What the session asks of the host.
#[derive(Debug, Clone, PartialEq)]
pub enum Output {
    /// Open a connection to this host (empty for a room of one), then feed [`Input::Opened`].
    /// Every [`Input`] about it carries `conn`.
    Connect {
        /// The host.
        host: String,
        /// This connection's id, rising with each `Connect`.
        conn: u64,
    },
    /// Send this text message.
    Send(String),
    /// Close the connection.
    Close,
    /// Tell the game.
    Event(Event),
}

/// The game's answer to one offered item (doc 21 section 1.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Give {
    /// Given; recorded in the given set.
    Done,
    /// Not now: kept in `pending()` and offered again on the next `poll`.
    Later,
}

/// Item classification.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Class {
    /// Can unlock logical progress.
    Progression,
    /// Especially useful.
    Useful,
    /// Neither.
    Filler,
    /// A trap.
    Trap,
}

/// One item handed to the game.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    /// Item id in this world.
    pub id: i64,
    /// Its name, cleaned for UI.
    pub name: String,
    /// The finding slot, for placed items.
    pub from: Option<SlotNo>,
    /// The location in `from`'s world, for placed items.
    pub location: Option<i64>,
    /// Delivery order and resume point; never what decides whether it was given.
    pub item_seq: ItemSeq,
    /// Classification.
    pub class: Class,
    /// Its source, what the given set stores.
    pub source: Source,
}

/// Where the session stands (doc 21 section 2.3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Status {
    /// A room of one.
    Local,
    /// No token for this host and room: pair first.
    Pairing,
    /// Connecting.
    Connecting,
    /// Connected and resumed.
    Live,
    /// Disconnected; reconnecting after a backoff.
    Offline {
        /// Failures in a row.
        attempt: u32,
    },
    /// The room was restored to another history; waits for `start_fresh()`.
    NewTimeline,
    /// Stopped for good; show the key.
    Closed {
        /// The error key.
        key: String,
    },
}

/// Something for the game's UI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// The status changed.
    Status(Status),
    /// Items arrived since the last `saved`: save when convenient.
    SaveHint,
    /// The room was restored to another history: tell the player, then call `start_fresh()`.
    NewTimeline,
    /// An asynchronous error, for the game's UI.
    Error {
        /// The registry key (`sdk.*` or a server key), cleaned for UI.
        key: String,
        /// The retry hint.
        retry: Retry,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Conn {
    /// Wants a connection.
    Idle,
    /// `Connect` asked for; waiting for `Opened`.
    Requested,
    /// `hello` sent; waiting for `welcome`.
    Hello,
    /// Resumed.
    Up,
    /// Waiting out a backoff.
    Down { retry_at: u64 },
    /// No connection until the game acts (pairing, a new timeline, closed).
    Stopped,
}

/// `too_old` inventory paging (doc 21 section 2.3).
#[derive(Debug, Clone, Copy)]
struct Paging {
    /// Pages asked for so far.
    page: u32,
    /// The lowest `ver` a page carried: the inventory is complete as of it.
    ver: Seq,
    /// The highest `item_seq` a page listed.
    top: u64,
    /// The last page arrived.
    done: bool,
}

/// One client session: the state a blob saves plus what lives only in memory.
#[derive(Debug)]
pub struct Session {
    world: World,
    state: Blob,
    status: Status,
    conn: Conn,
    /// The `conn` of the last `Connect`: inputs about any other are stale.
    conn_id: u64,
    attempt: u32,
    rng: SpecRng,
    now: u64,
    inbox: VecDeque<Input>,
    frames: VecDeque<ServerFrame>,
    out: Vec<Output>,
    slot: Option<SlotNo>,
    limits: Option<Limits>,
    new_epoch: Epoch,
    last_rx: u64,
    next_ping: u64,
    pings: u64,
    live_since: u64,
    // Delivery.
    fresh: Vec<Item>,
    pending: Vec<Item>,
    /// The sources of `fresh` and `pending`, for dedupe without a scan.
    offered: BTreeSet<Source>,
    /// Given past the cap: in memory only, so this process still gives each once.
    unrecorded: BTreeSet<Source>,
    /// Given `item_seq`s above `H`, waiting for the gap below them to close.
    given_seqs: BTreeSet<u64>,
    /// Room `seq` of item events above `H`, for `after`.
    seq_of: BTreeMap<u64, Seq>,
    paging: Option<Paging>,
    /// Highest `item_seq` this connection received or `welcome.item_head` named: an ack never
    /// goes above it.
    conn_top: u64,
    /// `H` of the newest saved gen (the maximum over gens).
    saved_h: u64,
    /// Highest ack sent on this connection.
    acked: u64,
    generation: u64,
    /// `H` of each issued gen not yet saved.
    gens: BTreeMap<u64, u64>,
    // Checks.
    /// Checks made in this process, in order: re-sent first.
    made: Vec<usize>,
    /// Checks a `result` answered on this timeline.
    answered: BitSet,
    /// The resend backlog of the last `Live`, in order.
    queue: VecDeque<usize>,
    /// Checks made while `Live`: sent before the backlog (doc 21 2.1).
    urgent: VecDeque<usize>,
    in_flight: BTreeSet<usize>,
    window_start: u64,
    sent_in_window: u32,
    pause_until: u64,
}

/// Whether the token may be sent: only to the host and room it was issued for.
fn bound<'a>(token: Option<&'a Token>, host: &str, room: &str) -> Option<&'a Secret> {
    token.filter(|t| t.host == host && t.room == room).map(|t| &t.secret)
}

/// A grant's source, the compact half of its uid.
fn source_of(g: &ItemGrant) -> Source {
    match (g.source.has_location(), g.from, g.location) {
        (true, Some(from), Some(location)) => Source::Placed { from, location, copy: 0 },
        // shortcut: the wire has no `copy`, `start_index` or `gift_id` until doc 21 PR 3, so
        // start, admin and unknown grants are kept by their full uid; read the fields there.
        // Saves written before then hold those grants as `Other(uid)`, so `Session::given`
        // must keep matching the full uid as well as the compact source, for good.
        _ => Source::Other(g.item_uid.to_bytes()),
    }
}

fn class_of(flags: &[ItemFlag]) -> Class {
    if flags.contains(&ItemFlag::Progression) {
        Class::Progression
    } else if flags.contains(&ItemFlag::Trap) {
        Class::Trap
    } else if flags.contains(&ItemFlag::Useful) {
        Class::Useful
    } else {
        Class::Filler
    }
}

fn send(out: &mut Vec<Output>, frame: impl Into<ClientFrame>) {
    // Our own frame types always serialize.
    if let Ok(text) = serde_json::to_string(&frame.into()) {
        out.push(Output::Send(text));
    }
}

impl Session {
    fn with(world: World, state: Blob, jitter_seed: u64) -> Self {
        let n = world.location_count();
        let saved_h = state.h.0;
        let mut s = Self {
            world,
            state,
            status: Status::Connecting,
            conn: Conn::Idle,
            conn_id: 0,
            attempt: 0,
            rng: SpecRng::from_u64(jitter_seed),
            now: 0,
            inbox: VecDeque::new(),
            frames: VecDeque::new(),
            out: Vec::new(),
            slot: None,
            limits: None,
            new_epoch: Epoch(0),
            last_rx: 0,
            next_ping: 0,
            pings: 0,
            live_since: 0,
            fresh: Vec::new(),
            pending: Vec::new(),
            offered: BTreeSet::new(),
            unrecorded: BTreeSet::new(),
            given_seqs: BTreeSet::new(),
            seq_of: BTreeMap::new(),
            paging: None,
            conn_top: 0,
            saved_h,
            acked: 0,
            generation: 0,
            gens: BTreeMap::new(),
            made: Vec::new(),
            answered: BitSet::new(n),
            queue: VecDeque::new(),
            urgent: VecDeque::new(),
            in_flight: BTreeSet::new(),
            window_start: 0,
            sent_in_window: 0,
            pause_until: 0,
        };
        match &s.state.mode {
            Mode::Local(_) => s.status = Status::Local,
            Mode::Online { host, room, slot, token, .. } => {
                s.slot = *slot;
                if bound(token.as_ref(), host, room).is_none() {
                    (s.status, s.conn) = (Status::Pairing, Conn::Stopped);
                }
            }
        }
        s
    }

    fn fresh_blob(world: &World, mode: Mode) -> Blob {
        Blob {
            world: (world.name.clone(), world.version.clone(), world.hash),
            sdk: sdk_version(),
            mode,
            h: ItemSeq(0),
            given: BTreeSet::new(),
            checked: BitSet::new(world.location_count()),
        }
    }

    /// A new multiworld session. With no token it waits in `Pairing`. `jitter_seed` feeds the
    /// backoff's jitter (the host's entropy; the core has no rng of its own). A host or room key
    /// above its blob cap is `sdk.bad_address`.
    pub fn online(
        world: World,
        host: &str,
        room: &str,
        token: Option<Secret>,
        jitter_seed: u64,
    ) -> Result<Self, Error> {
        if host.len() > cap::HOST || room.len() > cap::ROOM {
            return Err(Error::new(keys::BAD_ADDRESS, "host or room key above its cap"));
        }
        let token = token.map(|secret| Token { host: host.into(), room: room.into(), secret });
        let mode = Mode::Online {
            host: host.into(),
            room: room.into(),
            slot: None,
            token,
            after: Seq(0),
            epoch: Epoch(0),
        };
        let state = Self::fresh_blob(&world, mode);
        Ok(Self::with(world, state, jitter_seed))
    }

    /// A new room of one over a filled seed (raw deflate of the v2 seed file).
    #[must_use]
    pub fn local(world: World, settings_hash: [u8; 32], seed: Vec<u8>) -> Self {
        let (a, b, c) = SEED_GENERATOR_VERSION;
        let local = LocalSave {
            engine: [a, b, c],
            settings_hash,
            seed,
            order: Vec::new(),
            hints: Vec::new(),
        };
        let state = Self::fresh_blob(&world, Mode::Local(local));
        Self::with(world, state, 0)
    }

    /// Rebuilds a session from a saved blob, after every check of doc 21 section 2.6. The
    /// loaded blob counts as saved: it is on disk.
    pub fn resume(world: World, blob: &[u8], jitter_seed: u64) -> Result<Self, Error> {
        let state = Blob::decode(blob, &world)?;
        Ok(Self::with(world, state, jitter_seed))
    }

    /// Where the session stands.
    #[must_use]
    pub const fn status(&self) -> &Status {
        &self.status
    }

    /// The saved state as it is now (for tests and bindings).
    #[must_use]
    pub const fn state(&self) -> &Blob {
        &self.state
    }

    /// Items answered `Give::Later`, not yet given.
    #[must_use]
    pub fn pending(&self) -> &[Item] {
        &self.pending
    }

    /// Queues one input; it is handled in the next `poll`.
    pub fn feed(&mut self, input: Input) {
        self.inbox.push_back(input);
    }

    /// Reports a check once; a repeat is a no-op. Never fails on the network.
    pub fn checked(&mut self, location: i64) -> Result<(), Error> {
        let i = self
            .world
            .location_index(location)
            .ok_or_else(|| Error::new(keys::UNKNOWN_LOCATION, format!("location {location}")))?;
        if self.state.checked.contains(i) {
            return Ok(());
        }
        self.state.checked.insert(i);
        if let Mode::Local(l) = &mut self.state.mode {
            l.order.push(i as u16); // the world caps locations at the 16-bit table width
        }
        self.made.push(i);
        if self.conn == Conn::Up {
            self.urgent.push_back(i);
        }
        Ok(())
    }

    /// `checked` by name, through the world's name map.
    pub fn checked_name(&mut self, name: &str) -> Result<(), Error> {
        let id = self
            .world
            .location_by_name(name)
            .ok_or_else(|| Error::new(keys::UNKNOWN_LOCATION, format!("location {name:?}")))?;
        self.checked(id)
    }

    /// A snapshot of the save state, numbered `gen` (rising with each call).
    pub fn blob(&mut self) -> (Vec<u8>, u64) {
        self.generation += 1;
        self.gens.insert(self.generation, self.state.h.0);
        (self.state.encode(), self.generation)
    }

    /// The blob without the token, for sharing; loading it pairs again (doc 21 section 2.7).
    #[must_use]
    pub fn export_blob(&self) -> Vec<u8> {
        let mut state = self.state.clone();
        if let Mode::Online { token, .. } = &mut state.mode {
            *token = None;
        }
        state.encode()
    }

    /// "The save holding `gen` is on disk": the SDK may ack up to that snapshot's `H`. The
    /// maximum over gens wins, so an out-of-order commit never lowers it.
    pub fn saved(&mut self, generation: u64) -> Result<(), Error> {
        if generation == 0 || generation > self.generation {
            return Err(Error::new(
                keys::BAD_GEN,
                format!("generation {generation} was never issued"),
            ));
        }
        if let Some(h) = self.gens.get(&generation).copied() {
            self.saved_h = self.saved_h.max(h);
            // Older gens hold an `H` no higher; saving them later is a no-op.
            self.gens.retain(|g, _| *g > generation);
        }
        Ok(())
    }

    /// Gives a pending item outside `on_item`.
    pub fn give_done(&mut self, item_seq: ItemSeq) -> Result<(), Error> {
        let at = self.pending.iter().position(|i| i.item_seq == item_seq);
        let at =
            at.ok_or_else(|| Error::new(keys::NOT_PENDING, format!("item_seq {}", item_seq.0)))?;
        let item = self.pending.remove(at);
        self.record(&item);
        Ok(())
    }

    /// After `Event::NewTimeline`: replay the room from the start, keeping the given set and
    /// the checked bitset, and re-send every check (doc 21 section 2.3).
    pub fn start_fresh(&mut self) -> Result<(), Error> {
        if self.status != Status::NewTimeline {
            return Err(Error::new(keys::NOT_NEW_TIMELINE, "not in NewTimeline"));
        }
        if let Mode::Online { after, epoch, .. } = &mut self.state.mode {
            (*after, *epoch) = (Seq(0), self.new_epoch);
        }
        self.state.h = ItemSeq(0);
        self.saved_h = 0;
        self.gens.clear();
        self.given_seqs.clear();
        self.seq_of.clear();
        // Their `item_seq`s belong to the old history; the replay offers them again.
        self.fresh.clear();
        self.pending.clear();
        self.offered.clear();
        self.answered = BitSet::new(self.world.location_count());
        self.conn = Conn::Idle;
        Ok(())
    }

    /// Moves frames, runs timers and offers items: `on_item` runs only here. New items come
    /// first, then each pending one once. `now_ms` is from a monotonic clock; a value lower
    /// than the last counts as the last.
    pub fn poll(&mut self, now_ms: u64, mut on_item: impl FnMut(&Item) -> Give) -> Vec<Output> {
        self.now = self.now.max(now_ms);
        self.timers();
        self.drain();
        self.offer(&mut on_item);
        self.flush();
        core::mem::take(&mut self.out)
    }

    fn set_status(&mut self, s: Status) {
        if matches!(self.state.mode, Mode::Local(_)) || self.status == s {
            return;
        }
        self.status = s.clone();
        self.out.push(Output::Event(Event::Status(s)));
    }

    fn error(&mut self, key: &str, retry: Retry) {
        let key = clean(key, NAME_MAX);
        self.out.push(Output::Event(Event::Error { key, retry }));
    }

    fn timers(&mut self) {
        let due = match self.conn {
            Conn::Idle => true,
            Conn::Down { retry_at } => self.now >= retry_at,
            _ => false,
        };
        if due {
            let host = match &self.state.mode {
                Mode::Online { host, .. } => host.clone(),
                Mode::Local(_) => String::new(),
            };
            self.conn_id += 1;
            self.out.push(Output::Connect { host, conn: self.conn_id });
            self.conn = Conn::Requested;
            self.set_status(Status::Connecting);
        }
        if self.conn == Conn::Up
            && let Some(l) = self.limits
        {
            let silent = self.now.saturating_sub(self.last_rx) as f64;
            if l.hb_ms > 0 && silent > f64::from(l.hb_ms) * l.hb_slack.max(1.0) {
                self.out.push(Output::Close);
                self.closed();
                return;
            }
            if self.now.saturating_sub(self.live_since) >= RECONNECT_HEALTHY_MS {
                self.attempt = 0;
            }
        }
    }

    fn drain(&mut self) {
        let mut budget = CWP_FRAMES_PER_POLL_MAX;
        loop {
            if !self.frames.is_empty() {
                if budget == 0 {
                    return;
                }
                budget -= 1;
                if let Some(f) = self.frames.pop_front() {
                    self.last_rx = self.now;
                    self.frame(f);
                }
                continue;
            }
            match self.inbox.pop_front() {
                None => return,
                // About a socket the session already gave up on.
                Some(i) if i.conn() != self.conn_id => {}
                Some(Input::Opened { .. }) if self.conn == Conn::Requested => self.hello(),
                Some(Input::Opened { .. }) => {}
                Some(Input::Closed { .. }) => self.closed(),
                Some(Input::Message { text, .. }) if text.len() > CWP_FRAME_MAX_BYTES => {
                    self.error(keys::FRAME_INVALID, Retry::Never);
                }
                // A client ignores frames it cannot read (doc 01 D1.10 rule 1).
                Some(Input::Message { text, .. }) => {
                    self.frames.extend(decode_server(&text).into_iter().filter_map(Result::ok));
                }
            }
        }
    }

    fn hello(&mut self) {
        let (token, resume) = match &self.state.mode {
            Mode::Online { host, room, token, after, epoch, .. } => {
                let resume = (after.0 > 0 || epoch.0 > 0)
                    .then_some(Resume { after: *after, epoch: Some(*epoch) });
                (bound(token.as_ref(), host, room).cloned(), resume)
            }
            Mode::Local(_) => (None, None),
        };
        let hello = Hello {
            proto: vec![1],
            token,
            ticket: None,
            client: ClientInfo { kind: ClientKind::Game, name: None, version: None, sdk: None },
            game: None,
            data_checksum: None,
            exts: BTreeMap::new(),
            want: Want::default(),
            resume,
            locale: None,
            client_time_ms: None,
            takeover: false,
        };
        send(&mut self.out, hello);
        self.conn = Conn::Hello;
        self.last_rx = self.now;
    }

    fn closed(&mut self) {
        self.frames.clear();
        self.queue.clear();
        self.urgent.clear();
        self.in_flight.clear();
        self.paging = None;
        (self.conn_top, self.acked) = (0, 0);
        // Already down: the host reporting a close the session asked for is not a new failure.
        if matches!(self.conn, Conn::Stopped | Conn::Idle | Conn::Down { .. }) {
            return;
        }
        self.attempt = self.attempt.saturating_add(1);
        let ceiling = RECONNECT_BACKOFF_FIRST_MS
            .saturating_mul(1 << (self.attempt - 1).min(16))
            .min(RECONNECT_BACKOFF_MAX_MS);
        let wait = self.rng.below(ceiling + 1).unwrap_or(ceiling);
        self.conn = Conn::Down { retry_at: self.now + wait };
        self.set_status(Status::Offline { attempt: self.attempt });
    }

    fn frame(&mut self, f: ServerFrame) {
        match f {
            ServerFrame::Welcome(w) if self.conn == Conn::Hello => self.welcome(&w),
            ServerFrame::Result(r) if self.conn == Conn::Up => self.result(r),
            ServerFrame::Event(e) if self.conn == Conn::Up => self.event(&e),
            ServerFrame::Error(e) => self.server_error(&e),
            _ => {}
        }
    }

    fn welcome(&mut self, w: &Welcome) {
        let slot = w.caller.slot.or(w.slot.as_ref().map(|s| s.index));
        if slot.is_some_and(|s| !cap::slot(s)) {
            // Stored, it would make the save unloadable.
            self.error(keys::FRAME_INVALID, Retry::Never);
            self.out.push(Output::Close);
            return self.closed();
        }
        self.slot = slot;
        self.limits = Some(w.limits);
        // The server already holds its stored cursor; an ack at or below it says nothing.
        self.acked = w.applied.0;
        // The room holds items up to its head, so the saved ack may go out now (doc 21 2.3).
        self.conn_top = w.item_head.map_or(0, |h| h.0);
        if let Mode::Online { slot, epoch, .. } = &mut self.state.mode {
            *slot = self.slot;
            if w.resume.status != ResumeStatus::NewTimeline
                && w.resume.status != ResumeStatus::Other
            {
                *epoch = w.epoch;
            }
        }
        match w.resume.status {
            ResumeStatus::Ok => self.live(),
            ResumeStatus::TooOld => {
                self.live();
                self.paging = Some(Paging { page: 0, ver: Seq(u64::MAX), top: 0, done: false });
                self.next_page(None);
            }
            // An unknown status reads as `new_timeline` (doc 01 D5.3).
            ResumeStatus::NewTimeline | ResumeStatus::Other => {
                self.new_epoch = w.epoch;
                self.conn = Conn::Stopped;
                self.out.push(Output::Close);
                self.set_status(Status::NewTimeline);
                self.out.push(Output::Event(Event::NewTimeline));
            }
        }
    }

    fn live(&mut self) {
        self.conn = Conn::Up;
        self.live_since = self.now;
        self.next_ping = self.now + self.limits.map_or(0, |l| u64::from(l.hb_ms));
        self.set_status(Status::Live);
        // Every check not answered on this timeline: this process's first (doc 21 2.1).
        let made: BTreeSet<usize> = self.made.iter().copied().collect();
        let rest = self.state.checked.ones().filter(|i| !made.contains(i));
        let all: Vec<usize> = self.made.iter().copied().chain(rest).collect();
        self.queue = all.into_iter().filter(|i| !self.answered.contains(*i)).collect();
        self.urgent.clear(); // `made` holds them, at the front
        (self.window_start, self.sent_in_window, self.pause_until) = (self.now, 0, 0);
    }

    fn next_page(&mut self, after: Option<String>) {
        let (Some(p), Some(slot)) = (self.paging.as_mut(), self.slot) else { return };
        p.page += 1;
        let cid = if p.page == 1 { "inv".to_string() } else { format!("inv{}", p.page) };
        let after = after.or_else(|| Some(self.state.h.0.to_string()));
        if let (Ok(cid), Ok(path)) =
            (CmdId::new(cid), StatePath::new(format!("slot/{}/inventory", slot.0)))
        {
            send(&mut self.out, Get { cid, path, after, limit: None });
        }
    }

    fn result(&mut self, r: CmdResult) {
        let cid = r.cid.as_str();
        if cid.starts_with("inv") && self.paging.is_some() {
            return self.page(r.outcome);
        }
        let Some(i) = cid
            .strip_prefix("loc")
            .and_then(|id| id.parse().ok())
            .and_then(|id| self.world.location_index(id))
        else {
            return;
        };
        self.in_flight.remove(&i);
        match r.outcome {
            Outcome::Ok(_) => {
                self.answered.insert(i);
            }
            Outcome::Error(e) => match e.retry {
                Retry::After | Retry::Backoff | Retry::Immediate => {
                    let wait = match e.retry {
                        Retry::After => e.after_ms.min(RECONNECT_BACKOFF_MAX_MS),
                        Retry::Backoff => RECONNECT_BACKOFF_FIRST_MS,
                        _ => 0,
                    };
                    // A refused check is retried, never lost.
                    self.pause_until = self.pause_until.max(self.now + wait);
                    self.queue.push_front(i);
                }
                _ => {
                    self.answered.insert(i);
                    self.error(&e.key, e.retry);
                }
            },
        }
    }

    fn page(&mut self, outcome: Outcome) {
        let ok = match outcome {
            Outcome::Ok(v) => serde_json::from_value::<GetOk>(v).ok(),
            Outcome::Error(e) => return self.error(&e.key, e.retry),
        };
        let Some(ok) = ok else { return self.error(keys::FRAME_INVALID, Retry::Never) };
        let entries = ok.value.as_array().cloned().unwrap_or_default();
        for e in entries {
            match serde_json::from_value::<ItemGrant>(e) {
                Ok(g) => {
                    if let Some(p) = self.paging.as_mut() {
                        p.top = p.top.max(g.item_seq.0);
                    }
                    self.grant(&g, None);
                }
                Err(_) => self.error(keys::FRAME_INVALID, Retry::Never),
            }
        }
        if let Some(p) = self.paging.as_mut() {
            p.ver = p.ver.min(ok.ver);
            p.done = ok.next.is_none();
        }
        if ok.next.is_some() {
            self.next_page(ok.next);
        }
        self.advance();
    }

    fn event(&mut self, e: &EventFrame) {
        let grant = TypeName::new("item.grant").is_ok_and(|t| t == e.ty);
        if !grant || e.slot.is_none() || e.slot != self.slot {
            return; // Unknown events, and other slots', are ignored (D1.8).
        }
        match serde_json::from_value::<ItemGrant>(e.data.clone()) {
            Ok(g) => self.grant(&g, e.seq),
            Err(_) => self.error(keys::FRAME_INVALID, Retry::Never),
        }
    }

    fn server_error(&mut self, e: &ErrorBody) {
        if matches!(e.retry, Retry::Never | Retry::Other) {
            self.conn = Conn::Stopped;
            self.out.push(Output::Close);
            self.set_status(Status::Closed { key: clean(&e.key, NAME_MAX) });
        } else {
            self.error(&e.key, e.retry);
        }
    }

    /// One grant, from a live event, a replay or an inventory page: skipped when its source is
    /// in the given set, else offered (doc 21 section 2.1). Ids not in this world are reported
    /// and not delivered.
    fn grant(&mut self, g: &ItemGrant, seq: Option<Seq>) {
        let name = self.world.item_name(g.item).map(String::from);
        let finder_ok = g.from.is_none_or(cap::slot);
        let (Some(name), true, true) = (name, g.is_consistent(), finder_ok) else {
            return self.error(keys::FRAME_INVALID, Retry::Never);
        };
        let source = source_of(g);
        let n = g.item_seq.0;
        self.conn_top = self.conn_top.max(n);
        if let Some(s) = seq.filter(|_| n > self.state.h.0) {
            self.seq_of.insert(n, s);
        }
        if self.given(source, g) {
            return self.mark_given(n);
        }
        if self.offered.contains(&source) {
            return;
        }
        if self.offered.len() + self.unrecorded.len() >= SAVE_GIVEN_MAX {
            // Only a server minting endless uids gets here; memory stays bounded (doc 21 2.8).
            return self.error(keys::FRAME_INVALID, Retry::Never);
        }
        self.offered.insert(source);
        self.fresh.push(Item {
            id: g.item,
            name,
            from: g.from,
            location: g.location,
            item_seq: g.item_seq,
            class: class_of(&g.flags),
            source,
        });
    }

    /// Whether a grant was given: by its compact source, or by its full uid, the form a save
    /// holds for a kind its SDK could not store compactly. Both forms name one delivery, so a
    /// save from an older SDK never gets that item twice.
    fn given(&self, source: Source, g: &ItemGrant) -> bool {
        let uid = Source::Other(g.item_uid.to_bytes());
        [source, uid].iter().any(|s| self.state.given.contains(s) || self.unrecorded.contains(s))
    }

    fn mark_given(&mut self, item_seq: u64) {
        if item_seq > self.state.h.0 {
            self.given_seqs.insert(item_seq);
        }
        self.advance();
    }

    /// Raises `H` over every given `item_seq` with no gap below it, and `after` to the room
    /// `seq` of `H`'s event. A page entry carries no `seq`: `after` rises to the inventory's
    /// `ver` only once `H` covers every item it listed, since a gap below would be skipped.
    fn advance(&mut self) {
        let mut h = self.state.h.0;
        let mut top_seq = None;
        while self.given_seqs.remove(&(h + 1)) {
            h += 1;
            top_seq = self.seq_of.remove(&h).or(top_seq);
        }
        self.state.h = ItemSeq(h);
        self.seq_of.retain(|n, _| *n > h);
        let inventory = self.paging.filter(|p| p.done && h >= p.top).map(|p| p.ver);
        if let Mode::Online { after, .. } = &mut self.state.mode {
            for s in [top_seq, inventory].into_iter().flatten() {
                *after = (*after).max(s);
            }
        }
    }

    fn record(&mut self, item: &Item) {
        self.offered.remove(&item.source);
        if self.state.given.len() >= SAVE_GIVEN_MAX {
            // Given, but the save cannot hold it: a reload re-delivers it (doc 21 2.1).
            self.unrecorded.insert(item.source);
            return self.error(keys::GIVEN_OVERFLOW, Retry::Never);
        }
        self.state.given.insert(item.source);
        self.mark_given(item.item_seq.0);
    }

    fn offer(&mut self, on_item: &mut impl FnMut(&Item) -> Give) {
        let mut gave = false;
        let mut later = Vec::new();
        for item in core::mem::take(&mut self.fresh) {
            match on_item(&item) {
                Give::Done => {
                    self.record(&item);
                    gave = true;
                }
                Give::Later => later.push(item),
            }
        }
        let mut kept = Vec::new();
        for item in core::mem::take(&mut self.pending) {
            match on_item(&item) {
                Give::Done => {
                    self.record(&item);
                    gave = true;
                }
                Give::Later => kept.push(item),
            }
        }
        kept.append(&mut later);
        kept.sort_by_key(|i| i.item_seq);
        self.pending = kept;
        if gave {
            self.out.push(Output::Event(Event::SaveHint));
        }
    }

    fn flush(&mut self) {
        if self.conn != Conn::Up {
            return;
        }
        // Never above a saved `H`, and never above the room's head as this connection knows it
        // (doc 21 2.3).
        let ack = self.saved_h.min(self.conn_top);
        if ack > self.acked {
            send(&mut self.out, Ack { applied: ItemSeq(ack) });
            self.acked = ack;
        }
        let per_sec = self.limits.map_or(1, |l| l.cmds_per_sec.max(1));
        if self.now.saturating_sub(self.window_start) >= 1000 {
            (self.window_start, self.sent_in_window) = (self.now, 0);
        }
        while self.now >= self.pause_until && self.sent_in_window < per_sec {
            let Some(i) = self.urgent.pop_front().or_else(|| self.queue.pop_front()) else {
                break;
            };
            if self.answered.contains(i) || !self.in_flight.insert(i) {
                continue;
            }
            let Some(location) = self.world.location_id(i) else { continue };
            let data = serde_json::to_value(Check { location }).unwrap_or_default();
            if let (Ok(cid), Ok(ty)) =
                (CmdId::new(format!("loc{location}")), TypeName::new("check"))
            {
                send(&mut self.out, Cmd { cid, ty, data });
                self.sent_in_window += 1;
            }
        }
        if let Some(l) = self.limits
            && l.hb_ms > 0
            && self.now >= self.next_ping
        {
            self.pings += 1;
            send(&mut self.out, ClientFrame::Ping(Beat { n: Some(self.pings), p: None }));
            self.next_ping = self.now + u64::from(l.hb_ms);
        }
    }
}
