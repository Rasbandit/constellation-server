//! Transcripts: one per row of doc 21's crash table (section 2.4), the `too_old` golden, and the
//! checks of PR 2 in section 6. A "crash" is dropping the session; a reload is `resume` from
//! whichever blob the save holds.
use crate::{
    Blob, Error, Event, Give, Input, Item, LocalSave, Mode, Output, Session, Source, Status, World,
    keys,
};
use alloc::collections::{BTreeSet, VecDeque};
use alloc::{format, string::String, string::ToString, vec, vec::Vec};
use proto::cwp::{ClientFrame, Secret};
use proto::{Epoch, ItemSeq, Seq, SlotNo};
use rando_limits::{
    MANIFEST_NAME_MAX_BYTES, SAVE_BLOB_MAX_BYTES, SAVE_GIVEN_MAX, SAVE_SEED_MAX_INFLATED_BYTES,
};
use serde_json::{Value, json};

const HOST: &str = "play.example";
const ROOM: &str = "K7QM2WXA9P";
const TOKEN: &str = "cst1_golden_slot_one";
const HASH: [u8; 32] = [7; 32];

const LOCK: &str = r#"{"format":1,"note":"rando writes this file.","world":"Moss Cave",
  "items":{"Shield":{"id":3},"Lantern":{"id":2},"Rope":{"id":4},"Key":{"id":5},"Map":{"id":6},"Sword":{"id":7}},
  "checks":{"Cave chest":{"id":104},"Ledge":{"id":105},"Pool":{"id":9},"Root":{"id":10},"Stump":{"id":11}}}"#;

fn world() -> World {
    World::from_lock(LOCK, "1.5.0", HASH).unwrap()
}

fn welcome_with(status: &str, epoch: u64, cmds_per_sec: u32) -> String {
    json!({"op":"welcome","proto":{"major":1,"minor":0},"session":"s_test",
        "caller":{"kind":"slot","slot":1,"scopes":["play"],"roles":[]},
        "limits":{"max_frame_bytes":65536,"hb_ms":30000,"hb_slack":2.5,"cmds_per_sec":cmds_per_sec,"max_watches":64,"max_paths_per_watch":16},
        "epoch":epoch,"head":0,"applied":0,"resume":{"status":status},"server_time_ms":1_790_000_000_000_u64})
    .to_string()
}

fn welcome(status: &str) -> String {
    welcome_with(status, 1, 20)
}

/// A `welcome` that names the slot's item head, the highest `item_seq` the room holds for it.
fn welcome_head(item_head: u64) -> String {
    let mut w: Value = serde_json::from_str(&welcome("ok")).unwrap();
    w["item_head"] = json!(item_head);
    w.to_string()
}

/// Item `item_seq` n, at room `seq` 2n, found by slot 2 at location 1000 + n.
fn grant_n(n: u64, item: i64) -> Value {
    json!({"op":"event","seq":2 * n,"type":"item.grant","slot":1,"data":{"source":"check","from":2,
        "location":1000 + n,"item":item,"item_seq":n,"item_uid":format!("iu_{n:026}"),"flags":[]}})
}

fn grants(range: core::ops::RangeInclusive<u64>) -> String {
    Value::Array(range.map(|n| grant_n(n, 2)).collect()).to_string()
}

/// A session and everything it put out.
struct Rig {
    s: Session,
    now: u64,
    /// `item_seq` of every item the game was offered, in order.
    offered: Vec<u64>,
    sent: VecDeque<ClientFrame>,
    events: Vec<Event>,
    io: Vec<Output>,
    /// The `conn` of the last `Connect`: what the host's inputs carry.
    conn: u64,
}

impl Rig {
    fn new(s: Session) -> Self {
        Self {
            s,
            now: 0,
            offered: Vec::new(),
            sent: VecDeque::new(),
            events: Vec::new(),
            io: Vec::new(),
            conn: 0,
        }
    }
    fn online() -> Self {
        Self::new(
            Session::online(world(), HOST, ROOM, Some(Secret::new(TOKEN).unwrap()), 1).unwrap(),
        )
    }
    fn resume(blob: &[u8]) -> Self {
        Self::new(Session::resume(world(), blob, 1).unwrap())
    }
    fn poll_with(&mut self, mut answer: impl FnMut(&Item) -> Give) {
        let offered = &mut self.offered;
        let out = self.s.poll(self.now, |i| {
            offered.push(i.item_seq.0);
            answer(i)
        });
        for o in out {
            match o {
                Output::Send(t) => self.sent.push_back(serde_json::from_str(&t).unwrap()),
                Output::Event(e) => self.events.push(e),
                o => {
                    if let Output::Connect { conn, .. } = o {
                        self.conn = conn;
                    }
                    self.io.push(o);
                }
            }
        }
    }
    fn poll(&mut self) {
        self.poll_with(|_| Give::Done);
    }
    /// The host's inputs, about the connection last asked for.
    fn message(&mut self, text: impl Into<String>) {
        self.s.feed(Input::Message { conn: self.conn, text: text.into() });
    }
    fn opened(&mut self) {
        self.s.feed(Input::Opened { conn: self.conn });
    }
    fn closed(&mut self) {
        self.s.feed(Input::Closed { conn: self.conn });
    }
    fn recv(&mut self, msg: &str) {
        self.message(msg);
        self.poll();
    }
    /// Connect and resume; returns the `hello` sent.
    fn connect(&mut self, welcome: &str) -> ClientFrame {
        self.poll();
        assert!(matches!(self.io.pop(), Some(Output::Connect { .. })), "asks to connect");
        self.opened();
        self.poll();
        let at = self.sent.iter().rposition(|f| matches!(f, ClientFrame::Hello(_)));
        let hello = self.sent.remove(at.expect("a hello is sent")).unwrap();
        self.recv(welcome);
        hello
    }
    fn drop_link(&mut self) {
        self.closed();
        self.poll();
        self.now += 60_001; // past any first backoff
    }
    fn save(&mut self) -> Vec<u8> {
        let (b, generation) = self.s.blob();
        self.s.saved(generation).unwrap();
        b
    }
    fn acks(&mut self) -> Vec<u64> {
        self.sent
            .iter()
            .filter_map(|f| if let ClientFrame::Ack(a) = f { Some(a.applied.0) } else { None })
            .collect()
    }
    fn checks_sent(&self) -> Vec<String> {
        self.sent
            .iter()
            .filter_map(|f| {
                if let ClientFrame::Cmd(c) = f { Some(c.cid.as_str().into()) } else { None }
            })
            .collect()
    }
    fn errors(&self) -> Vec<String> {
        self.events
            .iter()
            .filter_map(|e| if let Event::Error { key, .. } = e { Some(key.clone()) } else { None })
            .collect()
    }
}

fn resume_after(hello: &ClientFrame) -> Option<(u64, Option<u64>)> {
    let ClientFrame::Hello(h) = hello else { panic!("not a hello") };
    h.resume.map(|r| (r.after.0, r.epoch.map(|e| e.0)))
}

impl Rig {
    /// The fake server's replay: the grants of `range` whose room `seq` is strictly after the
    /// hello's `resume.after`, as a conforming server sends (doc 21 section 2.2).
    fn replay(&mut self, hello: &ClientFrame, range: core::ops::RangeInclusive<u64>) {
        let after = resume_after(hello).map_or(0, |(a, _)| a);
        let replayed: Vec<Value> =
            range.map(|n| grant_n(n, 2)).filter(|g| g["seq"].as_u64() > Some(after)).collect();
        if !replayed.is_empty() {
            self.recv(&Value::Array(replayed).to_string());
        }
    }
}

/// Online, live, and given items `1..=n`, saved; the base blob is from before any item.
fn played(n: u64) -> (Rig, Vec<u8>) {
    let mut r = Rig::online();
    r.connect(&welcome("ok"));
    let base = r.save();
    if n > 0 {
        r.recv(&grants(1..=n));
    }
    (r, base)
}

// ---- the crash table, one test per row ----------------------------------------------------

#[test]
fn row_item_received_before_give() {
    let (mut r, base) = played(0);
    r.message(grants(1..=1)); // received, never polled: the crash comes first
    drop(r);
    let mut r = Rig::resume(&base);
    r.connect(&welcome("ok"));
    r.recv(&grants(1..=1));
    assert_eq!(r.offered, [1], "re-delivered: the game never got it");
}

#[test]
fn row_give_before_the_save_write() {
    let (r, base) = played(1);
    assert_eq!(r.offered, [1]);
    drop(r); // given, but the save holding it never written
    let mut r = Rig::resume(&base);
    r.connect(&welcome("ok"));
    r.recv(&grants(1..=1));
    assert_eq!(r.offered, [1], "game state and given set both lack it");
}

#[test]
fn row_save_written_before_saved() {
    let (mut r, _) = played(1);
    let (blob, _gen) = r.s.blob(); // written; `saved` never called
    drop(r);
    let mut r = Rig::resume(&blob);
    let hello = r.connect(&welcome("ok"));
    assert_eq!(resume_after(&hello), Some((2, Some(1))), "resumes after item 1's event");
    r.replay(&hello, 1..=2);
    assert_eq!(r.offered, [2], "only item 2 is replayed");
    assert_eq!(r.acks(), [1], "the loaded blob counts as saved");
}

#[test]
fn row_saved_before_the_ack_reached_the_server() {
    let (mut r, _) = played(1);
    r.save();
    r.drop_link(); // the ack would have gone out on this poll
    assert!(r.acks().is_empty());
    let hello = r.connect(&welcome_head(1));
    r.replay(&hello, 1..=1);
    assert_eq!(r.offered, [1], "item 1 is not replayed: it is at or before `after`");
    assert_eq!(r.acks(), [1], "ack re-sent on Live, clamped to the slot's item head");
    // A server that names no item head: the ack waits for the next item (doc 21 2.3).
    r.sent.clear();
    r.drop_link();
    let hello = r.connect(&welcome("ok"));
    assert!(r.acks().is_empty(), "nothing above what this connection has seen");
    r.replay(&hello, 1..=2);
    assert_eq!(r.acks(), [1], "item 2 is unsaved, so the saved ack 1 goes with it");
}

#[test]
fn row_later_on_5_done_on_6_and_7() {
    let mut r = Rig::online();
    r.connect(&welcome("ok"));
    r.message(grants(1..=7));
    r.poll_with(|i| if i.item_seq == ItemSeq(5) { Give::Later } else { Give::Done });
    let blob = r.save();
    assert_eq!(r.s.state().h, ItemSeq(4));
    assert!(
        matches!(r.s.state().mode, Mode::Online { after: Seq(8), .. }),
        "after is item 4's seq"
    );
    assert_eq!(r.s.pending().len(), 1);
    drop(r);
    let mut r = Rig::resume(&blob);
    let hello = r.connect(&welcome("ok"));
    assert_eq!(resume_after(&hello), Some((8, Some(1))));
    r.recv(&grants(5..=7));
    assert_eq!(r.offered, [5], "6 and 7 skipped by uid");
    assert_eq!(r.s.state().h, ItemSeq(7));
}

#[test]
fn row_reconnect_with_no_save_since_items_5_to_7() {
    let (mut r, _) = played(7);
    r.drop_link();
    r.connect(&welcome("ok"));
    r.recv(&grants(5..=7));
    assert_eq!(r.offered, (1..=7).collect::<Vec<_>>(), "replay skipped by the in-memory given set");
}

#[test]
fn row_too_old_paging_with_live_grants_between_pages() {
    golden_too_old();
}

#[test]
fn row_rollback_to_an_older_save() {
    let (mut r, _) = played(1);
    r.s.checked(9).unwrap();
    let older = r.save();
    r.recv(&grants(2..=3));
    r.s.checked(10).unwrap();
    r.save();
    drop(r);
    let mut r = Rig::resume(&older);
    r.connect(&welcome("ok"));
    assert_eq!(r.checks_sent(), ["loc9"], "the older bitset, re-sent on Live");
    r.recv(&grants(2..=3));
    assert_eq!(r.offered, [2, 3], "items given after that save come again");
    r.s.checked(10).unwrap(); // re-made in play
    r.poll();
    assert_eq!(r.checks_sent(), ["loc9", "loc10"]);
    let repeat = json!({"op":"result","cid":"loc10","upto":6,"ok":{"items":[]}}).to_string();
    r.recv(&repeat); // `AlreadyChecked` on the server: a plain ok
    assert!(r.errors().is_empty());
}

#[test]
fn row_two_devices_on_one_slot() {
    let (mut r, _) = played(1);
    let shared = r.save();
    drop(r);
    let mut a = Rig::resume(&shared);
    a.connect(&welcome("ok"));
    a.recv(&grants(2..=2));
    let mut b = Rig::resume(&shared);
    b.connect(&welcome("ok"));
    for d in [&mut a, &mut b] {
        d.recv(&grants(1..=3));
    }
    assert_eq!(a.offered, [2, 3], "device a lacked only 3 after its 2");
    assert_eq!(b.offered, [2, 3], "device b lacked 2 and 3");
    a.offered.clear();
    a.recv(&grants(1..=3));
    assert!(a.offered.is_empty());
}

#[test]
fn row_check_saved_then_room_restored_before_it() {
    let (mut r, _) = played(1);
    r.s.checked(9).unwrap();
    let blob = r.save();
    drop(r);
    let mut r = Rig::resume(&blob);
    r.connect(&welcome_with("new_timeline", 2, 20));
    assert_eq!(r.s.status(), &Status::NewTimeline);
    assert!(r.events.contains(&Event::NewTimeline));
    assert!(r.io.contains(&Output::Close));
    assert!(r.checks_sent().is_empty(), "nothing sent before the player chooses");
    r.s.start_fresh().unwrap();
    let hello = r.connect(&welcome_with("ok", 2, 20));
    assert_eq!(resume_after(&hello), Some((0, Some(2))), "full replay on the new history");
    assert_eq!(r.checks_sent(), ["loc9"], "the check is re-sent");
    r.recv(&grants(1..=2));
    assert_eq!(r.offered, [2], "only the uid the save lacks");
    assert_eq!(r.s.state().h, ItemSeq(2));
}

#[test]
fn row_check_made_offline_saved_then_restart() {
    let (mut r, _) = played(0);
    r.drop_link();
    assert!(matches!(r.s.status(), Status::Offline { attempt: 1 }));
    r.s.checked(105).unwrap();
    let blob = r.save();
    drop(r);
    let mut r = Rig::resume(&blob);
    r.connect(&welcome("ok"));
    assert_eq!(r.checks_sent(), ["loc105"], "the bitset is the offline queue");
}

#[test]
fn start_fresh_forgets_which_checks_the_old_history_answered() {
    let (mut r, _) = played(0);
    r.s.checked(9).unwrap();
    r.poll();
    r.recv(&json!({"op":"result","cid":"loc9","upto":3,"ok":{"items":[]}}).to_string());
    r.drop_link();
    r.connect(&welcome("ok"));
    assert_eq!(r.checks_sent(), ["loc9"], "answered on this timeline: not re-sent");
    r.drop_link();
    r.connect(&welcome_with("new_timeline", 2, 20));
    r.s.start_fresh().unwrap();
    r.connect(&welcome_with("ok", 2, 20));
    assert_eq!(r.checks_sent(), ["loc9", "loc9"], "the new history never saw it");
}

#[test]
fn row_checked_before_any_save() {
    let (mut r, base) = played(0);
    r.s.checked(105).unwrap();
    drop(r);
    let mut r = Rig::resume(&base);
    r.connect(&welcome("ok"));
    assert!(r.checks_sent().is_empty(), "nothing saved, nothing sent; the player checks again");
}

#[test]
fn row_blob_from_another_world_version() {
    let (mut r, _) = played(0);
    let blob = r.save();
    let newer = World::from_lock(LOCK, "1.6.0", HASH).unwrap();
    assert_eq!(Session::resume(newer, &blob, 1).unwrap_err().key, keys::WORLD_MISMATCH);
    let other = World::from_lock(LOCK, "1.5.0", [8; 32]).unwrap();
    assert_eq!(Session::resume(other, &blob, 1).unwrap_err().key, keys::WORLD_MISMATCH);
}

fn online_blob(given: BTreeSet<Source>, h: u64) -> Blob {
    let w = world();
    let token = Some(crate::Token {
        host: HOST.into(),
        room: ROOM.into(),
        secret: Secret::new(TOKEN).unwrap(),
    });
    Blob {
        world: (w.name.clone(), w.version.clone(), w.hash),
        sdk: [0, 1, 0],
        mode: Mode::Online {
            host: HOST.into(),
            room: ROOM.into(),
            slot: Some(SlotNo(1)),
            token,
            after: Seq(2 * h),
            epoch: Epoch(1),
        },
        h: ItemSeq(h),
        given,
        checked: bits::BitSet::new(w.location_count()),
    }
}

fn gifts(n: usize) -> BTreeSet<Source> {
    (0..n as u64).map(|g| Source::Gift(g + 1)).collect()
}

#[test]
fn row_given_set_at_the_cap_plus_one_grant() {
    let blob = online_blob(gifts(SAVE_GIVEN_MAX), 0).encode();
    let mut r = Rig::resume(&blob);
    r.connect(&welcome("ok"));
    r.recv(&grants(1..=1));
    assert_eq!(r.offered, [1], "the item is still given");
    assert_eq!(r.errors(), [keys::GIVEN_OVERFLOW]);
    let (after, _) = r.s.blob();
    let back = Blob::decode(&after, &world()).expect("the save stays loadable");
    assert_eq!(back.given.len(), SAVE_GIVEN_MAX);
    r.recv(&grants(1..=1));
    assert_eq!(r.offered, [1], "given once in this process");
}

#[test]
fn a_server_minting_endless_uids_meets_a_memory_ceiling() {
    // The save is full, so every given item is kept in memory only; past the cap the session
    // stops accepting rather than growing without bound (doc 21 section 2.8).
    let mut r = Rig::resume(&online_blob(gifts(SAVE_GIVEN_MAX), 0).encode());
    r.connect(&welcome("ok"));
    let n = SAVE_GIVEN_MAX as u64 + 1;
    let all: Vec<u64> = (1..=n).collect();
    for chunk in all.chunks(4000) {
        let msg = Value::Array(chunk.iter().map(|i| grant_n(*i, 2)).collect()).to_string();
        r.message(msg);
    }
    for _ in 0..=all.len().div_ceil(rando_limits::CWP_FRAMES_PER_POLL_MAX) {
        r.poll();
    }
    assert_eq!(r.offered.len(), SAVE_GIVEN_MAX, "every grant up to the ceiling is given");
    assert_eq!(r.errors().last().map(String::as_str), Some(keys::FRAME_INVALID), "then refused");
    r.offered.clear();
    r.recv(&grants(1..=1));
    assert!(r.offered.is_empty(), "what it gave it still remembers");
}

// ---- the golden `too_old` transcript ------------------------------------------------------

const TOO_OLD: &str = include_str!("../../proto/golden/too-old.jsonl");

/// Plays `proto/golden/too-old.jsonl` as the server side and checks every client frame the
/// session sends against it, in order.
fn golden_too_old() {
    let given = BTreeSet::from([Source::Placed { from: SlotNo(1), location: 104, copy: 0 }]);
    let mut r = Rig::resume(&online_blob(given, 1).encode());
    for line in TOO_OLD.lines() {
        let v: Value = serde_json::from_str(line).unwrap();
        let frame = &v["frame"];
        if v["dir"] == "s2c" {
            r.recv(&frame.to_string());
            continue;
        }
        if r.sent.is_empty() {
            match frame["op"].as_str() {
                Some("hello") => {
                    r.poll();
                    r.opened();
                    r.poll();
                }
                Some("ack") => {
                    r.save();
                    r.poll();
                }
                _ => {}
            }
        }
        let want: ClientFrame = serde_json::from_value(frame.clone()).unwrap();
        assert_eq!(r.sent.pop_front(), Some(want), "golden line {line}");
    }
    assert!(r.sent.is_empty(), "nothing beyond the golden: {:?}", r.sent);
    assert_eq!(r.offered, [2, 3, 5, 4], "every missing item once, order not relied on");
    assert_eq!(r.s.state().h, ItemSeq(5));
    assert!(matches!(r.s.state().mode, Mode::Online { after: Seq(10), .. }));
}

// ---- the other checks of PR 2 -------------------------------------------------------------

#[test]
fn check_resend_hits_rate_limited_and_retries_after() {
    let mut r = Rig::online();
    for loc in [104, 105, 9, 10, 11] {
        r.s.checked(loc).unwrap();
    }
    r.connect(&welcome_with("ok", 1, 2));
    assert_eq!(r.checks_sent(), ["loc104", "loc105"], "paced by cmds_per_sec");
    let limited = json!({"op":"result","cid":"loc104","upto":0,
        "error":{"code":4001,"key":"rate.limited","retry":"after","after_ms":1500}});
    r.recv(&limited.to_string());
    r.now = 1000;
    r.poll();
    assert_eq!(r.checks_sent().len(), 2, "waits out after_ms");
    r.now = 1500;
    r.poll();
    assert_eq!(r.checks_sent(), ["loc104", "loc105", "loc104", "loc9"], "retried, never lost");
    let forever = json!({"op":"result","cid":"loc9","upto":0,
        "error":{"code":4001,"key":"rate.limited","retry":"after","after_ms":600_000}});
    r.recv(&forever.to_string());
    r.now = 1500 + 60_000;
    r.poll();
    assert!(
        r.checks_sent().ends_with(&["loc9".to_string(), "loc10".to_string()]),
        "after_ms clamped to 60 s"
    );
}

#[test]
fn a_check_made_while_live_goes_before_the_resend_backlog() {
    let mut blob = online_blob(BTreeSet::new(), 0);
    for i in [0, 1, 3, 4] {
        blob.checked.insert(i); // locations 9, 10, 104 and 105
    }
    let mut r = Rig::resume(&blob.encode());
    r.connect(&welcome_with("ok", 1, 2));
    assert_eq!(r.checks_sent(), ["loc9", "loc10"], "the backlog, paced");
    r.s.checked(11).unwrap();
    r.s.checked(9).unwrap(); // a repeat changes nothing
    r.now = 1000;
    r.poll();
    assert_eq!(r.checks_sent(), ["loc9", "loc10", "loc11", "loc104"], "the new check first");
}

#[test]
fn saved_out_of_order_and_bad_gen() {
    let (mut r, _) = played(1);
    let (_, g1) = r.s.blob();
    r.recv(&grants(2..=2));
    let (_, g2) = r.s.blob();
    r.s.saved(g2).unwrap();
    r.s.saved(g1).unwrap();
    r.poll();
    assert_eq!(r.acks(), [2], "an older commit never lowers the ack");
    assert_eq!(r.s.saved(99).unwrap_err().key, keys::BAD_GEN);
    assert_eq!(r.s.saved(0).unwrap_err().key, keys::BAD_GEN);
}

#[test]
fn ack_is_clamped_to_the_connection_head() {
    let mut r = Rig::resume(&online_blob(BTreeSet::new(), 50).encode()); // an edited H
    r.connect(&welcome("ok"));
    r.recv(&grants(3..=3));
    assert_eq!(r.acks(), [3], "never above what this connection received");
    let mut r = Rig::resume(&online_blob(BTreeSet::new(), 50).encode());
    r.connect(&welcome_head(7));
    assert_eq!(r.acks(), [7], "never above the slot's item head");
}

#[test]
fn ack_waits_for_saved() {
    let (mut r, _) = played(2);
    assert!(r.acks().is_empty(), "given is not saved");
    let (_, generation) = r.s.blob();
    r.poll();
    assert!(r.acks().is_empty(), "written is not saved");
    r.s.saved(generation).unwrap();
    r.poll();
    assert_eq!(r.acks(), [2]);
}

#[test]
fn an_item_stored_by_its_full_uid_is_not_given_again_under_its_compact_source() {
    // An SDK that had no compact form for a kind (start and admin grants until the wire
    // carries `start_index` and `gift_id`) stored it as `Other(uid)`. A later SDK computes a
    // compact source for the same grant; the stored uid must still match it.
    let uid = proto::cwp::ItemUid::new(format!("iu_{:026}", 1)).unwrap().to_bytes();
    let mut r = Rig::resume(&online_blob(BTreeSet::from([Source::Other(uid)]), 0).encode());
    r.connect(&welcome("ok"));
    r.recv(&grants(1..=2));
    assert_eq!(r.offered, [2], "item 1 is given: its uid is in the save");
    assert_eq!(r.s.state().h, ItemSeq(2));
    assert_eq!(r.s.state().given.len(), 2, "no second entry for item 1");
}

#[test]
fn given_set_at_the_cap_loads_and_one_more_is_refused() {
    let w = world();
    assert_eq!(
        Blob::decode(&online_blob(gifts(SAVE_GIVEN_MAX), 0).encode(), &w).unwrap().given.len(),
        SAVE_GIVEN_MAX
    );
    let over = Blob::decode(&online_blob(gifts(SAVE_GIVEN_MAX + 1), 0).encode(), &w);
    assert_eq!(over.unwrap_err().key, keys::SAVE_INVALID);
}

/// The blob with its given set's encoding (`old`, found from the end) replaced by `new`.
fn patched(blob: &Blob, old: &[u8], new: &[u8]) -> Vec<u8> {
    let mut b = blob.encode();
    let at = b.windows(old.len()).rposition(|w| w == old).expect("encoding found");
    b.splice(at..at + old.len(), new.iter().copied());
    b
}

#[test]
fn unsorted_or_repeated_given_entries_are_refused() {
    let w = world();
    let invalid = |b: &[u8]| Blob::decode(b, &w).map(|_| ()).unwrap_err().key;
    // Gifts 5 and 6: count 2, 5 raw, delta 1. A delta of 0 repeats 5.
    let g = online_blob(BTreeSet::from([Source::Gift(5), Source::Gift(6)]), 0);
    assert!(Blob::decode(&g.encode(), &w).is_ok());
    assert_eq!(invalid(&patched(&g, &[0, 0, 2, 5, 1, 0], &[0, 0, 2, 5, 0, 0])), keys::SAVE_INVALID);
    // Unknown-kind uids must ascend.
    let o = online_blob(BTreeSet::from([Source::Other([1; 16]), Source::Other([2; 16])]), 0);
    let (one, two) = ([1_u8; 16], [2_u8; 16]);
    let swapped = patched(&o, &[one, two].concat(), &[two, one].concat());
    assert_eq!(invalid(&swapped), keys::SAVE_INVALID);
    let repeated = patched(&o, &[one, two].concat(), &[one, one].concat());
    assert_eq!(invalid(&repeated), keys::SAVE_INVALID);
    // Placed (1, 104, copy 1) after (1, 104, copy 0): a copy of 0 repeats the first.
    let p = online_blob(
        BTreeSet::from([
            Source::Placed { from: SlotNo(1), location: 104, copy: 0 },
            Source::Placed { from: SlotNo(1), location: 104, copy: 1 },
        ]),
        0,
    );
    assert!(Blob::decode(&p.encode(), &w).is_ok());
    assert_eq!(
        invalid(&patched(&p, &[2, 1, 208, 1, 0, 0, 0, 1], &[2, 1, 208, 1, 0, 0, 0, 0])),
        keys::SAVE_INVALID
    );
}

#[test]
fn out_of_range_and_non_canonical_varints_are_refused() {
    let w = world();
    let invalid = |b: &[u8]| Blob::decode(b, &w).map(|_| ()).unwrap_err().key;
    let p = online_blob(
        BTreeSet::from([Source::Placed { from: SlotNo(1), location: 104, copy: 0 }]),
        0,
    );
    // Count 1, slot 1, location 104 zigzagged (208), copy 0.
    let entry = [1, 1, 208, 1, 0];
    // Zigzag `u64::MAX` is `i64::MIN`, whose `abs` overflows.
    let min = [&[1_u8, 1][..], &[0xff; 9], &[0x01, 0]].concat();
    assert_eq!(invalid(&patched(&p, &entry, &min)), keys::SAVE_INVALID, "i64::MIN location");
    let max = [&[1_u8, 1][..], &[0xfe], &[0xff; 8], &[0x01, 0]].concat();
    assert_eq!(invalid(&patched(&p, &entry, &max)), keys::SAVE_INVALID, "i64::MAX location");
    let tenth = [&[1_u8, 1][..], &[0xff; 9], &[0x02, 0]].concat();
    assert_eq!(invalid(&patched(&p, &entry, &tenth)), keys::SAVE_INVALID, "bits past 64");
    let padded = [1, 1, 208, 0x81, 0x00, 0];
    assert_eq!(invalid(&patched(&p, &entry, &padded)), keys::SAVE_INVALID, "non-canonical");
}

fn local_blob(seed: Vec<u8>, order: Vec<u16>) -> Blob {
    let w = world();
    let mut checked = bits::BitSet::new(w.location_count());
    order.iter().for_each(|i| {
        checked.insert(usize::from(*i));
    });
    Blob {
        world: (w.name.clone(), w.version.clone(), w.hash),
        sdk: [0, 1, 0],
        mode: Mode::Local(LocalSave {
            engine: [0, 6, 8],
            settings_hash: [3; 32],
            seed,
            order,
            hints: vec![2],
        }),
        h: ItemSeq(0),
        given: BTreeSet::new(),
        checked,
    }
}

#[test]
fn tampered_blobs_are_refused() {
    let w = world();
    let key = |b: &[u8]| Blob::decode(b, &w).map(|_| ()).unwrap_err().key;
    assert_eq!(key(&vec![0; SAVE_BLOB_MAX_BYTES + 1]), keys::SAVE_INVALID, "oversize");
    let bomb = miniz_oxide::deflate::compress_to_vec(&vec![0; SAVE_SEED_MAX_INFLATED_BYTES + 1], 9);
    assert!(bomb.len() < SAVE_BLOB_MAX_BYTES);
    assert_eq!(key(&local_blob(bomb, vec![]).encode()), keys::SAVE_INVALID, "deflate bomb");
    let seed = miniz_oxide::deflate::compress_to_vec(b"v2 seed", 6);
    let good = local_blob(seed.clone(), vec![1, 0]);
    assert_eq!(Blob::decode(&good.encode(), &w).unwrap(), good, "local round trip");
    assert_eq!(good.seed().unwrap().unwrap(), b"v2 seed");
    let mut bad_index = local_blob(seed.clone(), vec![1]);
    if let Mode::Local(l) = &mut bad_index.mode {
        l.order = vec![99];
    }
    assert_eq!(key(&bad_index.encode()), keys::SAVE_INVALID, "check index past the world");
    assert_eq!(
        key(&local_blob(seed.clone(), vec![2, 2]).encode()),
        keys::SAVE_INVALID,
        "a check twice"
    );
    let mut bad_hint = local_blob(seed, vec![1]);
    if let Mode::Local(l) = &mut bad_hint.mode {
        l.hints = vec![4, 5];
    }
    assert_eq!(key(&bad_hint.encode()), keys::SAVE_INVALID, "hint index past the world");
    let mut b = online_blob(BTreeSet::new(), 0).encode();
    *b.last_mut().unwrap() = 0xff;
    assert_eq!(key(&b), keys::SAVE_INVALID, "checked bits past the world");
    let mut b = online_blob(BTreeSet::new(), 0).encode();
    b.push(0);
    assert_eq!(key(&b), keys::SAVE_INVALID, "trailing bytes");
    let mut b = online_blob(BTreeSet::new(), 0).encode();
    b[3] = 2;
    assert_eq!(key(&b), keys::SAVE_TOO_NEW);
}

#[test]
fn every_truncated_blob_is_refused_without_a_panic() {
    let w = world();
    let mut online = online_blob(
        BTreeSet::from([
            Source::Placed { from: SlotNo(1), location: 104, copy: 0 },
            Source::Placed { from: SlotNo(3), location: -7, copy: 2 },
            Source::Start(4),
            Source::Gift(9),
            Source::Other([5; 16]),
        ]),
        3,
    );
    online.checked.insert(2);
    let seed = miniz_oxide::deflate::compress_to_vec(b"v2 seed", 6);
    for blob in [online, local_blob(seed, vec![1, 0])] {
        let b = blob.encode();
        assert_eq!(Blob::decode(&b, &w).unwrap(), blob, "the full blob round-trips");
        for n in 0..b.len() {
            let e = Blob::decode(&b[..n], &w).unwrap_err();
            assert_eq!(e.key, keys::SAVE_INVALID, "a {n}-byte prefix");
        }
    }
}

#[test]
fn an_edited_host_sends_no_token_and_pairs_again() {
    let mut blob = online_blob(BTreeSet::new(), 0);
    if let Mode::Online { host, .. } = &mut blob.mode {
        *host = "evil.example".into();
    }
    let mut r = Rig::resume(&blob.encode());
    r.poll();
    assert_eq!(r.s.status(), &Status::Pairing);
    assert!(r.io.is_empty() && r.sent.is_empty(), "never connects, never sends the token");
}

#[test]
fn export_blob_drops_the_token() {
    let (mut r, _) = played(1);
    let exported = r.s.export_blob();
    let back = Blob::decode(&exported, &world()).unwrap();
    assert!(matches!(back.mode, Mode::Online { token: None, .. }));
    assert_eq!(back.given, r.s.state().given);
    assert!(
        Blob::decode(&r.save(), &world())
            .is_ok_and(|b| matches!(b.mode, Mode::Online { token: Some(_), .. }))
    );
}

// ---- frames are untrusted -----------------------------------------------------------------

#[test]
fn frame_checks() {
    let (mut r, _) = played(0);
    r.recv(&"x".repeat(rando_limits::CWP_FRAME_MAX_BYTES + 1));
    assert_eq!(r.errors(), [keys::FRAME_INVALID], "oversize message dropped");
    r.recv(&Value::Array(vec![grant_n(1, 999)]).to_string());
    assert!(r.offered.is_empty(), "an item not in this world is not delivered");
    assert_eq!(r.errors().len(), 2);
    let mut other = grant_n(1, 2);
    other["slot"] = json!(2);
    r.recv(&other.to_string());
    r.recv(&json!({"op":"event","seq":9,"type":"x.future/thing","data":{}}).to_string());
    r.recv(&json!({"op":"telepathy"}).to_string());
    r.recv("not json");
    assert!(
        r.offered.is_empty() && r.errors().len() == 2,
        "other slots' and unknown frames ignored"
    );
    let many = Value::Array((1..=300).map(|n| grant_n(n, 2)).collect()).to_string();
    r.message(many);
    r.poll();
    assert_eq!(r.offered.len(), rando_limits::CWP_FRAMES_PER_POLL_MAX, "per-poll frame cap");
    r.poll();
    assert_eq!(r.offered.len(), 300, "the rest on the next poll");
}

/// Whatever a session accepted, its blob loads again: one hostile frame must not make the save
/// unloadable (doc 21 section 2.4, last row).
fn saves_and_resumes(r: &mut Rig) {
    let blob = r.save();
    assert!(Session::resume(world(), &blob, 1).is_ok(), "the save stays loadable");
}

#[test]
fn a_hostile_welcome_or_grant_never_reaches_the_save() {
    let mut r = Rig::online();
    let mut w: Value = serde_json::from_str(&welcome("ok")).unwrap();
    w["caller"]["slot"] = json!(5000);
    r.connect(&w.to_string());
    assert_eq!(r.errors(), [keys::FRAME_INVALID], "a slot above the room cap");
    assert_ne!(r.s.status(), &Status::Live);
    assert!(matches!(r.s.state().mode, Mode::Online { slot: None, .. }), "not stored");
    saves_and_resumes(&mut r);

    let (mut r, _) = played(0);
    let mut g = grant_n(1, 2);
    g["data"]["from"] = json!(5000);
    r.recv(&g.to_string());
    assert!(r.offered.is_empty(), "a finder above the room cap is not delivered");
    assert_eq!(r.errors(), [keys::FRAME_INVALID]);
    r.recv(&grants(1..=1));
    assert_eq!(r.offered, [1], "a good grant still is");
    saves_and_resumes(&mut r);
}

#[test]
fn over_long_names_are_refused_where_they_enter() {
    let l = rando_limits::Limits::DESIGN;
    let online = |host: &str, room: &str| Session::online(world(), host, room, None, 1);
    let host = "h".repeat(l.world_url_max_bytes + 1);
    assert_eq!(online(&host, ROOM).unwrap_err().key, keys::BAD_ADDRESS);
    let room = "r".repeat(proto::cwp::NAME_MAX + 1);
    assert_eq!(online(HOST, &room).unwrap_err().key, keys::BAD_ADDRESS);
    let host = "h".repeat(l.world_url_max_bytes);
    let room = "r".repeat(proto::cwp::NAME_MAX);
    let mut r = Rig::new(online(&host, &room).unwrap());
    saves_and_resumes(&mut r);
    let name = "w".repeat(l.world_name_max_bytes + 1);
    let lock = format!(r#"{{"world":"{name}","items":{{}},"checks":{{}}}}"#);
    assert_eq!(World::from_lock(&lock, "1", HASH).unwrap_err().key, keys::WORLD_INVALID);
    let version = "1".repeat(l.world_version_max_bytes + 1);
    assert_eq!(World::from_lock(LOCK, &version, HASH).unwrap_err().key, keys::WORLD_INVALID);
}

#[test]
fn a_never_retry_error_closes_and_cleans_its_key() {
    let (mut r, _) = played(0);
    let revoked =
        json!({"op":"error","code":2012,"key":"auth.token\u{202e}_revoked\u{7}","retry":"never"});
    r.recv(&revoked.to_string());
    assert_eq!(r.s.status(), &Status::Closed { key: "auth.token_revoked".into() });
    r.closed();
    r.now += 600_000;
    r.poll();
    assert!(!r.io.iter().any(|o| matches!(o, Output::Connect { .. })), "never reconnects");
}

/// The waits before each reconnect, measured in 5 ms steps, for one jitter seed.
fn backoff_waits(seed: u64) -> Vec<u64> {
    let blob = online_blob(BTreeSet::new(), 0).encode();
    let mut r = Rig::new(Session::resume(world(), &blob, seed).unwrap());
    r.connect(&welcome("ok"));
    let mut waits = Vec::new();
    for attempt in 1..=8_u32 {
        r.closed();
        r.poll();
        assert_eq!(r.s.status(), &Status::Offline { attempt });
        let ceiling = (1000_u64 << (attempt - 1)).min(60_000);
        r.io.clear();
        let start = r.now;
        while r.io.is_empty() {
            assert!(r.now - start <= ceiling, "reconnects within {ceiling} ms");
            r.now += 5;
            r.poll();
        }
        assert!(matches!(r.io.as_slice(), [Output::Connect { .. }]));
        waits.push(r.now - start);
        r.opened();
        r.poll();
    }
    waits
}

#[test]
fn backoff_has_full_jitter_under_its_ceiling() {
    let (a, b) = (backoff_waits(1), backoff_waits(2));
    assert_ne!(a, b, "the jitter comes from the seed");
    for waits in [&a, &b] {
        let ceilings: Vec<u64> = (0..8).map(|i| (1000_u64 << i).min(60_000)).collect();
        assert!(waits.iter().zip(&ceilings).any(|(w, c)| w + 5 < *c), "not always the ceiling");
        assert!(waits.iter().any(|w| *w > 5), "not always at once");
    }
}

#[test]
fn a_heartbeat_timeout_counts_once_and_a_healthy_link_resets_the_backoff() {
    let (mut r, _) = played(0);
    r.now += 75_000; // hb_ms 30 s times hb_slack 2.5
    r.poll();
    assert!(!r.io.contains(&Output::Close), "not yet silent past the slack");
    r.now += 1;
    r.poll();
    assert!(r.io.contains(&Output::Close), "a silent server is dropped");
    assert_eq!(r.s.status(), &Status::Offline { attempt: 1 });
    r.closed(); // the host reports the close the session asked for
    r.poll();
    assert_eq!(r.s.status(), &Status::Offline { attempt: 1 }, "one failure, counted once");
    r.now += 60_001;
    r.connect(&welcome("ok"));
    r.drop_link();
    assert_eq!(r.s.status(), &Status::Offline { attempt: 2 }, "a short link is no reset");
    r.connect(&welcome("ok"));
    r.now += rando_limits::RECONNECT_HEALTHY_MS;
    r.poll();
    r.drop_link();
    assert_eq!(r.s.status(), &Status::Offline { attempt: 1 }, "a healthy link starts over");
}

#[test]
fn a_late_close_report_for_the_old_socket_never_hits_the_new_one() {
    // Jitter seed 44 gives a first wait under 16 ms: the session asks for the new connection
    // before the host reports that the old one, which the session closed, is gone.
    let blob = online_blob(BTreeSet::new(), 0).encode();
    let mut r = Rig::new(Session::resume(world(), &blob, 44).unwrap());
    r.connect(&welcome("ok"));
    r.now += 75_001; // heartbeat timeout: the session closes the socket
    r.poll();
    assert!(r.io.contains(&Output::Close));
    r.io.clear();
    r.now += 16;
    r.closed(); // the old socket's close, reported a frame later
    r.poll();
    assert!(
        matches!(r.io.as_slice(), [Output::Connect { .. }]),
        "the short wait is over: {:?}",
        r.io
    );
    assert_eq!(r.s.status(), &Status::Connecting, "the old socket's close is no new failure");
    r.opened();
    r.poll();
    assert!(r.sent.iter().any(|f| matches!(f, ClientFrame::Hello(_))), "the new socket is used");
    r.s.feed(Input::Message { conn: r.conn - 1, text: welcome("ok") });
    r.poll();
    assert_eq!(r.s.status(), &Status::Connecting, "a frame from the old socket is ignored");
    r.recv(&welcome("ok"));
    assert_eq!(r.s.status(), &Status::Live);
}

// ---- Give::Later, names, worlds -----------------------------------------------------------

#[test]
fn later_items_are_offered_once_per_poll_after_new_ones() {
    let (mut r, _) = played(0);
    r.message(grants(1..=1));
    r.poll_with(|_| Give::Later);
    assert_eq!(r.offered, [1], "not twice in one poll");
    r.message(grants(2..=2));
    r.poll_with(|_| Give::Later);
    assert_eq!(r.offered, [1, 2, 1], "new first, then pending once");
    r.recv(&grants(1..=2));
    assert_eq!(r.offered, [1, 2, 1, 1, 2], "replay does not add a second copy");
    assert_eq!(r.s.state().h, ItemSeq(2));
    assert_eq!(r.s.give_done(ItemSeq(1)).unwrap_err().key, keys::NOT_PENDING);
    let (mut r, _) = played(0);
    r.message(grants(1..=1));
    r.poll_with(|_| Give::Later);
    r.s.give_done(ItemSeq(1)).unwrap();
    assert!(r.s.pending().is_empty());
    assert_eq!(r.s.state().h, ItemSeq(1));
}

#[test]
fn names_map_to_ids_from_the_lock() {
    let (mut r, _) = played(0);
    r.s.checked_name("Cave chest").unwrap();
    r.s.checked_name("Cave chest").unwrap();
    r.poll();
    assert_eq!(r.checks_sent(), ["loc104"], "once");
    assert_eq!(r.s.checked_name("Nowhere").unwrap_err().key, keys::UNKNOWN_LOCATION);
    assert_eq!(r.s.checked(4242).unwrap_err().key, keys::UNKNOWN_LOCATION);
    let bad = |lock: &str| World::from_lock(lock, "1", HASH).unwrap_err();
    let w = r#"{"world":"w","items":{},"checks":{"#;
    assert_eq!(bad(&format!(r#"{w}"a":{{"id":1}},"b":{{"id":1}}}}}}"#)).key, keys::WORLD_INVALID);
    assert_eq!(bad(&format!(r#"{w}"a":{{"id":0}}}}}}"#)).key, keys::WORLD_INVALID);
    assert_eq!(bad(r#"{"format":2,"world":"w","items":{},"checks":{}}"#).key, keys::WORLD_INVALID);
    assert_eq!(bad("[]").key, keys::WORLD_INVALID);
    // A key that cleaning would change could collide with another and drop its id.
    let collide = format!(r#"{w}"a":{{"id":1}},"a\u0007":{{"id":2}}}}}}"#);
    assert_eq!(bad(&collide).key, keys::WORLD_INVALID, "a control character in a key");
    let long = format!(r#"{w}"{}":{{"id":1}}}}}}"#, "a".repeat(MANIFEST_NAME_MAX_BYTES + 1));
    assert_eq!(bad(&long).key, keys::WORLD_INVALID, "a key above the name cap");
    let items = r#"{"world":"w","checks":{},"items":{"b\u202e":{"id":1}}}"#;
    assert_eq!(bad(items).key, keys::WORLD_INVALID, "an item key with a bidi override");
}

#[test]
fn a_room_of_one_round_trips_its_check_list() {
    let seed = miniz_oxide::deflate::compress_to_vec(b"v2 seed", 6);
    let mut s = Session::local(world(), [3; 32], seed);
    assert_eq!(s.status(), &Status::Local);
    for loc in [11, 104, 11] {
        s.checked(loc).unwrap();
    }
    let (blob, _) = s.blob();
    let back = Session::resume(world(), &blob, 0).unwrap();
    let Mode::Local(l) = &back.state().mode else { panic!("local") };
    assert_eq!(l.order, [2, 3], "dense indexes in the order made");
    assert_eq!(back.state().checked.count(), 2);
    let e: Error = Session::resume(world(), &blob[..blob.len() - 1], 0).unwrap_err();
    assert_eq!(e.key, keys::SAVE_INVALID);
}
