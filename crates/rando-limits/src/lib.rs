//! The format, engine and settings-language limits (doc 02 3.2, doc 05 6.2 rule 5): the caps
//! the public tools (`rando`, the fill, the seed and world formats, the settings language) and
//! the server must agree on, so a package the tool writes is one the server takes. No env
//! reads and no IO; the server's `config` holds these as `Limits::format` and may not raise
//! them. Every number here is a DESIGN VALUE from the docs, not a measurement; replace after
//! gate 1 (doc 05 section 20).
#![no_std]

extern crate alloc;

/// Format and settings-language limits, all with design-value defaults.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// Largest seed bundle file the server will read.
    pub bundle_max_bytes: u64,
    /// Largest world manifest upload, bytes (design value: the large test world is 830 KB).
    pub manifest_max_bytes: usize,
    /// Largest `rando.toml`, bytes (design doc 19 section 2.2, design value: a full one is
    /// under 1 KiB).
    pub world_toml_max_bytes: usize,
    /// Longest `rando.toml` `name`, bytes (doc 19 section 2.3, design value).
    pub world_name_max_bytes: usize,
    /// Longest `rando.toml` `version`, bytes (doc 19 section 2.3, design value).
    pub world_version_max_bytes: usize,
    /// Most `authors` in `rando.toml` (doc 19 section 2.3, design value).
    pub world_authors_max: usize,
    /// Longest author, characters (doc 19 section 2.3, design value).
    pub world_author_max_chars: usize,
    /// Longest `description`, characters (doc 19 section 2.3, design value).
    pub world_description_max_chars: usize,
    /// Longest `license` expression, bytes (doc 19 section 2.3, design value).
    pub world_license_max_bytes: usize,
    /// Longest `homepage` or `repository` URL, bytes (doc 19 section 2.3, design value).
    pub world_url_max_bytes: usize,
    /// Most files `[assets] files` may list (doc 19 section 2.3, design value).
    pub world_assets_max: usize,
    /// Largest asset file, bytes (doc 19 section 2.3, design value).
    pub world_asset_max_bytes: usize,
    /// Largest sum of a world's assets, bytes (doc 19 section 2.3, design value).
    pub world_assets_max_bytes: usize,
    /// Largest icon, bytes (doc 19 section 2.3, design value).
    pub world_icon_max_bytes: usize,
    /// Largest `source/` of a world package, all files together, bytes (doc 19 section 5.2,
    /// design value: 256 files at the per-file cap would be 2 GiB). `rando pack` holds to the
    /// package caps too, so it never writes a package the server refuses for size.
    pub package_max_source_bytes: usize,
    /// Largest world package, bytes (doc 19 section 5.2, design value: 8 MiB manifest, 16 MiB
    /// source and 16 MiB assets).
    pub package_max_bytes: usize,
    /// Most entries in a world package (doc 19 section 5.2, design value: 256 modules, 64
    /// assets and the fixed entries).
    pub package_max_entries: usize,
    /// Longest entry path in a world package, bytes (doc 19 section 5.2, design value).
    pub package_max_path_bytes: usize,
    /// Largest `settings.json` in a world package, bytes (doc 20 section 5, a design value,
    /// not derived: it repeats the manifest's names and adds labels).
    pub package_max_settings_bytes: usize,
    /// Most bytes a world package may inflate to, all entries together, counted while
    /// inflating (doc 19 section 5.2, design value: 8 MiB manifest, 16 MiB source, 16 MiB
    /// assets and 8 MiB for the rest).
    pub package_max_unpacked_bytes: usize,
    /// Most bytes one package entry may inflate to (doc 19 section 5.2, design value).
    pub package_max_entry_bytes: usize,
    /// Largest inflated-to-compressed ratio of a package entry past 1 MiB (doc 19 section
    /// 5.2, design value: text and JSON usually compress under 20 to 1, an estimate, not
    /// measured).
    pub package_max_ratio: u64,
    /// Package entries up to this many bytes inflated are exempt from `package_max_ratio`
    /// (doc 19 section 5.2, design value: short text files legitimately compress very well).
    pub package_ratio_exempt_bytes: usize,
    /// Largest `meta.json` in a package, bytes (doc 19 section 5.1, design value).
    pub package_meta_max_bytes: usize,
    /// Largest settings file (`.randoset`), bytes (doc 20 section 7.1, design value), checked
    /// before it is lexed.
    pub settings_max_bytes: usize,
    /// Most statements in one settings file, block lines included (doc 20 7.1, design value).
    pub settings_max_statements: usize,
    /// Most entries in one list, and in one argument list of `one_of`, `chance` and `some_of`
    /// (doc 20 7.1, design value).
    pub settings_max_list_entries: usize,
    /// Most item copies one settings file names, summed over every `x` count (doc 20 7.1,
    /// design value).
    pub settings_max_total_copies: u64,
    /// Most names one settings file reaches after expanding groups, counted while expanding
    /// (doc 20 7.1, design value).
    pub settings_max_expanded_names: usize,
    /// Most `place`, `connect` and `pin` lines in one settings file (doc 20 7.1, design value).
    pub settings_max_placements: usize,
    /// Most `when` and `with` blocks in one settings file (doc 20 7.1, design value).
    pub settings_max_blocks: usize,
    /// Most extra fills one seed spends on `if_possible` lines that leave it unfinishable
    /// (doc 20 2.11): one with every soft line left out, then one per soft line added back.
    /// Past it, the soft lines left are dropped as over the budget. Design value: each fill
    /// costs a whole seed's fill time.
    pub settings_max_soft_retries: usize,
    /// Most conditions on one `when` (doc 20 7.1, design value).
    pub settings_max_conditions: usize,
    /// Most value combinations the `requires` walk over surprises tries before leaving it to
    /// generation (doc 20 sections 2.10 and 7.1, design value).
    pub settings_max_combinations: u64,
    /// Most comments in one settings file (doc 20 7.1, design value).
    pub settings_max_comments: usize,
    /// Longest name in a settings file, bytes (doc 20 7.1, design value).
    pub settings_max_name_bytes: usize,
    /// Longest string in a settings file, bytes; a `text` option may set less (doc 20 7.1).
    pub settings_max_string_bytes: usize,
    /// Smallest integer a settings file may write (doc 20 7.1: a 32-bit integer).
    pub settings_int_min: i64,
    /// Largest integer a settings file may write (doc 20 7.1: a 32-bit integer).
    pub settings_int_max: i64,
    /// Largest `x` count (doc 20 7.1, design value); the smallest is 1.
    pub settings_max_copies: i64,
    /// Most edits in one `set_options` frame (doc 20 7.1, design value).
    pub settings_max_edits_per_frame: usize,
    /// Longest value text of one edit, bytes (doc 20 7.1, design value).
    pub settings_max_value_bytes: usize,
    /// Longest `rules` field of `set_options`, and one rule given to `add_rule` or `set_rule`,
    /// bytes (doc 20 7.1, design value).
    pub settings_max_rules_bytes: usize,
    /// Most presets taking part in one settings file's layering, counted across lines and
    /// chains (doc 20 section 2.6, doc 15 section 2.6's design value).
    pub settings_max_presets: usize,
    /// Deepest nesting of values in a settings file, checked by the parser before it recurses
    /// (doc 20 section 2.2: a surprise holds `any` or `between` one level down, and a record's
    /// field holds a list; nothing deeper), so a deep file is refused, never a stack overflow.
    pub settings_max_depth: usize,
    /// Longest player name, Unicode scalar values (doc 20 7.1, design value).
    pub settings_player_max_chars: usize,
    /// Longest player name, bytes (doc 20 7.1, design value).
    pub settings_player_max_bytes: usize,
}

impl Limits {
    /// The design values (see each field).
    pub const DESIGN: Self = Self {
        bundle_max_bytes: 64 * 1024 * 1024,
        manifest_max_bytes: 8 * 1024 * 1024,
        world_toml_max_bytes: 64 * 1024,
        world_name_max_bytes: 64,
        world_version_max_bytes: 64,
        world_authors_max: 16,
        world_author_max_chars: 128,
        world_description_max_chars: 1000,
        world_license_max_bytes: 256,
        world_url_max_bytes: 2048,
        world_assets_max: 64,
        world_asset_max_bytes: 2 * 1024 * 1024,
        world_assets_max_bytes: 16 * 1024 * 1024,
        world_icon_max_bytes: 256 * 1024,
        package_max_source_bytes: WORLD_SOURCE_TOTAL_MAX_BYTES,
        package_max_bytes: 40 * 1024 * 1024,
        package_max_entries: 512,
        package_max_path_bytes: 255,
        package_max_settings_bytes: 4 * 1024 * 1024,
        package_max_unpacked_bytes: 48 * 1024 * 1024,
        package_max_entry_bytes: 16 * 1024 * 1024,
        package_max_ratio: 200,
        package_ratio_exempt_bytes: 1024 * 1024,
        package_meta_max_bytes: 64 * 1024,
        settings_max_bytes: 64 * 1024,
        settings_max_statements: 2000,
        settings_max_list_entries: 1000,
        settings_max_total_copies: 20_000,
        settings_max_expanded_names: 50_000,
        settings_max_placements: 256,
        settings_max_blocks: 64,
        settings_max_soft_retries: 8,
        settings_max_conditions: 8,
        settings_max_combinations: 4096,
        settings_max_comments: 1000,
        settings_max_name_bytes: 64,
        settings_max_string_bytes: 1024,
        settings_int_min: -(1 << 31),
        settings_int_max: (1 << 31) - 1,
        settings_max_copies: 65_535,
        settings_max_edits_per_frame: 64,
        settings_max_value_bytes: 4 * 1024,
        settings_max_rules_bytes: 32 * 1024,
        settings_max_presets: 2,
        settings_max_depth: 2,
        settings_player_max_chars: 64,
        settings_player_max_bytes: 256,
    };
}

impl Default for Limits {
    fn default() -> Self {
        Self::DESIGN
    }
}

/// The room rules' limits (`room-core`), shared by the server and the room of one, so both
/// apply one set of rules. The server's `config` holds these as `Limits::room`, and its
/// environment may override `dedupe_window_secs`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RoomLimits {
    /// Dedupe window for client message ids, 24 h (D-13).
    pub dedupe_window_secs: u64,
    /// Longest data storage key, bytes (estimate).
    pub kv_max_key_bytes: usize,
    /// Largest stored value, serialized as JSON, bytes (estimate).
    pub kv_max_value_bytes: usize,
    /// Largest key-value store per room: keys plus serialized values, bytes (estimate).
    pub kv_max_room_bytes: u64,
    /// Most operations in one `Set` (estimate).
    pub kv_max_ops: usize,
    /// Deepest JSON nesting of a stored value or operand, counting each list and object. The
    /// same number as the frame depth cap of the reference server (`NetUtils.py:179-205`).
    pub kv_max_depth: usize,
    /// Most data storage bytes a room may ever log (the log is not compacted yet), bytes
    /// (estimate; a room past it refuses writes with `room.storage_full`).
    pub kv_max_room_log_bytes: u64,
}

impl RoomLimits {
    /// The design values (see each field).
    pub const DESIGN: Self = Self {
        dedupe_window_secs: 24 * 60 * 60,
        kv_max_key_bytes: 1024,
        kv_max_value_bytes: 64 * 1024,
        kv_max_room_bytes: 16 * 1024 * 1024,
        kv_max_ops: 64,
        kv_max_depth: 16,
        kv_max_room_log_bytes: 512 * 1024 * 1024,
    };
}

impl Default for RoomLimits {
    fn default() -> Self {
        Self::DESIGN
    }
}

/// Deepest rule nesting a world's rules section may hold, counting every node and every def a
/// rule reaches through `ref`: the loader rejects deeper rules, so the recursive evaluators
/// stay well inside a thread's stack (design value; real worlds nest under 20).
pub const RULES_MAX_DEPTH: u32 = 256;

/// Largest weight of one member of a weighted group sum (`data_fill`'s `GROUP`): the largest
/// integer a rule's bytecode holds (16 bits signed), so a weighted sum compares against any
/// threshold a rule can write. With [`RULE_GROUP_MAX_MEMBERS`] it bounds a sum below 2^31 times
/// the copies of one item, far inside `i64` (a design value).
pub const RULE_WEIGHT_MAX: i64 = i16::MAX as i64;

/// Most members of one group sum, plain or weighted; compiler and loader refuse more (a design
/// value: the group index is 16 bits wide, and a group is not meant to be larger).
pub const RULE_GROUP_MAX_MEMBERS: usize = u16::MAX as usize;

/// Most terms a rule may take as a bit rule (`data_fill`'s fold: an OR of terms, each a set of
/// atom bits that must all be set). Turning AND over OR into that form multiplies terms, so a
/// rule that would need more, at any step of the way, stays bytecode (a design value: the real
/// test world's rules are counted in the PR that added this).
pub const RULE_BITS_MAX_TERMS: usize = 16;

/// Most tests (atom bits and time windows) one term of a bit rule may hold. A def's terms are
/// copied into every rule that refers to it and AND joins the lists, so without this a long
/// def referred to from many sites grows the bit rules by sites times its length; a rule with a
/// longer term, at any step of the way, stays bytecode (a design value).
pub const RULE_BITS_MAX_TERM_TESTS: usize = 32;

/// Most tests a loaded world's bit rules may hold in all (two bytes each), def terms copied
/// into sites counted: once reached, the rules not yet compiled stay bytecode. A site's rule
/// is at most [`RULE_BITS_MAX_TERMS`] terms of [`RULE_BITS_MAX_TERM_TESTS`] tests, so this
/// bounds a load whatever the manifest (a design value: the heavy synthetic world of 1,000
/// checks holds under a tenth of it).
pub const RULE_BITS_MAX_WORLD_TESTS: usize = 1 << 18;

/// Full fills a seed may start before the data-only fill gives up as stuck: a net for what the
/// exact fill's repairs in place cannot mend, not its way of coping (each retry takes the next
/// draws of the seed's random stream and goes deepest first; how often it is entered is in the
/// fill report, `attempts`). A design value. Counted on 9,926 rooms with 20 allowed (tight
/// synthetic worlds of 60 to 1,000 checks at 1, 3, 10 and 100 players, both fixture worlds,
/// 3,000 seeds each): none needed more than 3, one needed 3, and none that drawn order fills in
/// 20 attempts is stuck here in 3.
pub const FILL_MAX_ATTEMPTS: u32 = 3;

/// Version of a prepared world's layout beside its rules section (`data_fill::prepared`): which
/// sections the file holds and what is in them. Raise it with any change to that. A world is
/// also prepared again by every new server build, so this guards builds that share a version
/// text (local and test builds).
pub const PREPARED_WORLD_LAYOUT: u16 = 3;

/// Attempts one world's shuffles get per seed (`data_fill::shuffle`): a failed layout or
/// whole-world check starts every shuffle of that world again on the next attempt's random
/// streams, and at the cap the room's generation fails naming the world and the shuffle (a
/// design value, doc 17 section 4.7 of the design docs).
pub const SHUFFLE_MAX_ATTEMPTS: u32 = 4;

/// Most shuffles one world may declare (a design value).
pub const SHUFFLES_MAX: usize = 64;

/// Most slots over all shuffles of one world, and most things of one shuffle (a design value:
/// the largest entrance shuffle we know of is reported at 611 exits). Bounds the permission
/// tables, which hold a cell per slot and thing.
pub const SHUFFLE_MAX_SLOTS: usize = 1024;

/// Longest shuffle name in bytes: a name keys a random stream, and a stream label is short
/// (`spec_rng::derive`).
pub const SHUFFLE_NAME_MAX_BYTES: usize = 48;

/// Most steps the load of a world's layout index may take: per shuffled exit, the regions
/// that reach its region by exits that are not shuffled (what the layout solve tells a branch
/// from a dead end by, about 2 bytes each), and the exits walked to find them (a design
/// value).
pub const SHUFFLE_MAX_BEHIND: usize = 1 << 20;

/// Most permission rows one shuffle may carry: a row is applied to the whole table of its
/// shuffle when the world is compiled (a design value).
pub const SHUFFLE_MAX_ROWS: usize = 64;

/// Most things a shuffle may have when a rule reads its result as a rule: such a read is one
/// shared rule listing every candidate, and a rule lists at most this many parts (the
/// engine's limit, one byte).
pub const SHUFFLE_MAX_READ_THINGS: usize = 255;

/// Longest error text the shuffle checks give back, bytes: a message may quote names from the
/// manifest, and a name's length is not known to be small when it is quoted (a design value).
pub const SHUFFLE_ERROR_MAX_BYTES: usize = 4096;

/// Most items one round of a room fill places together (`data_fill::room`, `groups`): a round
/// is one item from every player's pile, cut into pieces of at most this many. Larger rounds
/// are placed against a state short of every one of their items, get stuck and are repaired by
/// fresh solves of the whole room; smaller ones settle the room more often. A design value, the
/// fastest of caps 4 to 24 on a 32-player room of a 318-region world (measured, release
/// build, 8 seeds). Rooms whose rounds never stick pay for the extra settles instead (the
/// light, heavy and mixed bench rooms at 100 players, measured on PR 243). A room of this
/// many players or fewer is filled as without the cap.
pub const FILL_ROUND_MAX: usize = 16;
// A round is cut by `chunks`, which panics on 0.
const _: () = assert!(FILL_ROUND_MAX > 0);

/// Most players a room may have to be filled by the exact whole-room fill (`data_fill::room`).
/// A larger room is filled by the sphere-preserving fill (`data_fill::spread`, design doc 23):
/// each world alone, in parallel, then progression swapped between worlds only within a
/// sphere, and the whole room verified. The one place that routes the two (a design value:
/// the exact fill takes about 2.8 s of one core at 32 players of the MM-derived world,
/// measured on PR 243, and grows about P^1.5).
pub const FILL_EXACT_MAX_PLAYERS: usize = 16;

/// Most players a room may have for its fallback to the exact fill when a world cannot be
/// filled alone (`data_fill::seed`); a larger room with such a world fails at once, naming
/// the player. A design value under what the exact fill finishes inside a fill job's 60 s:
/// on the MM-derived world it took 25.7 s at 100 players and 198 s at 300 (measured, one
/// core, generation memory note), about P^1.86 between them, so 60 s near 158 players
/// (estimated). Doc 23 estimated about 240 from the 32-player profile; the measured points
/// say less.
pub const FILL_FALLBACK_MAX_PLAYERS: usize = 128;

/// The interdependence levels of the sphere-preserving fill (design doc 23 section 5): the
/// percent of each world's movable progression that may cross to another world (low, medium,
/// high). The rest stays in its own world. Design values, not tuned.
pub const FILL_SHARE_PERCENT: [u8; 3] = [10, 35, 100];

/// The interdependence a room gets by its size (design doc 23 section 5): up to the first of
/// these players high, up to the second medium, larger rooms low (design values: one idle
/// player should hold up few others in a large room).
pub const FILL_SHARE_ROOM_PLAYERS: [usize; 2] = [16, 128];

/// Placed items an exact fill tries to move, one fresh solve of the room each, for one item
/// that has nowhere to go (`data_fill::room`, `displace`), before the attempt counts as stuck
/// (a design value).
pub const FILL_DISPLACE_TRIES: usize = 32;

/// Rule evaluations an exact fill may spend on repair, over all its attempts: the fresh solves
/// of moves, one solve's worth more per move for the pass over the rounds after it, and per
/// divided round the evaluations of the attempt's first solve with none of the rounds' items
/// (`data_fill::room`, `charge_division`), counted the same by the fill and its cross-check.
/// Within the budget means at most this much spent: once more is spent, checked before each
/// solve and at each division, the attempt is stuck (so a fill ends at most one solve past
/// it), and so is any later one that needs a move or a division. A budget of work, not of
/// time: a seed is the same on every machine. A design value with a margin over the
/// most repaired bench room, keys at 100 players, which charges 34.9 to 37.5 million
/// (counted, `bench-room` run 45948967615, seeds 1 to 3): 1.7 times that. By the growth of
/// that charge over room size (counted at 22 and 100 players) it lets key rooms up to about
/// 120 players and chain rooms up to about 200 fill without a restart (estimated). Time is
/// not bounded by it: on that run keys at 100 players took 4.3 to 4.4 s for 78 to 83 million
/// evaluations in all (measured), about 55 ns an evaluation; at that rate the budget is about
/// 3.5 s of repair, and at the heavy profile's 186 ns about 12 s (both estimated).
pub const FILL_REPAIR_EVALS: u64 = 64_000_000;

/// The least p value the product's fill may show against uniform beatable placements on the
/// one-player fixture world (`data-fill` `tests/fairness.rs`; a design value: drawn order gives
/// 0.39 there, each player's items deepest first gave 0.00008, counted over 300 seeds).
pub const FILL_FAIRNESS_MIN_P: f64 = 0.01;

/// Random orders of a world's progression the early capacity ratio is the mean over
/// (`data_fill::capacity`), the setup-time warning that a world leaves little room early on
/// (as many orders as the measurement that found the ratio used; a design value).
pub const FILL_CAPACITY_ORDERS: u32 = 30;

/// Longest game or version name a manifest may carry, bytes (a design value; it is kept in
/// listing columns and an index). Also the longest name in a shuffle's vocabulary (a slot, a
/// thing, a group, an exit key, a door).
pub const MANIFEST_NAME_MAX_BYTES: usize = 128;

/// Most bytes a manifest's `compat.constants` take, names plus values as JSON text: every
/// slot's `slot_data` gets a copy, sent on each `Connected` (doc 22 of the docs repo).
pub const COMPAT_CONSTANTS_MAX_BYTES: usize = 64 * 1024;

/// Deepest a rule string may nest (parentheses, `not`, function arguments), as written: the
/// provisional author cap of design doc 16 (question 2, a design value), well inside the
/// engine's [`RULES_MAX_DEPTH`].
pub const WORLD_RULE_MAX_DEPTH: usize = 64;

/// Most bytes a world build reads in all, every file counted once (modules, tables, `rando.toml`
/// and the ledger), refused before the file that crosses it is parsed. The server rebuilds
/// uploaded worlds, so this bounds what one upload can make it read and parse. It is the same
/// number as a package's `source/` (`Limits::package_max_source_bytes`), so a world the tool
/// builds is one it can pack (a design value: 256 modules at the per-file cap would be 2 GiB;
/// a world of a few thousand checks is well under a megabyte).
pub const WORLD_SOURCE_TOTAL_MAX_BYTES: usize = 16 * 1024 * 1024;

/// Most limit errors one world build, settings parse or settings check keeps (they come first,
/// ahead of [`MAX_ERRORS`]); past it one line says how many more there were (a design value:
/// each names a cap, and a file that breaks fifty is shown enough to start).
pub const LIMIT_ERRORS_MAX: usize = 50;

/// Most errors (and, apart, warnings) one world build, one settings parse or one settings check
/// reports before it stops collecting; past it one more line says how many were dropped (a
/// design value: enough to fix a file in one pass, bounded so a broken file cannot print
/// without end).
pub const MAX_ERRORS: usize = 200;

/// Most parts one rule node of the engine takes: the parts of an `all` or `any`, the items of
/// `has_any` and `has_all`, the operands of a sum, `min` or `max`, and `n` in `has` (the
/// engine's limit, one byte).
pub const RULE_MAX_PARTS: usize = 255;

/// Largest item or location id on the wire and in a world's ledger: 2^53 - 1, the range world
/// ids keep to so every client holds them exactly (a format value, not a limit).
pub const ID_MAX: i64 = (1 << 53) - 1;

/// Largest seed number `rando generate` takes or draws: 2^53 - 1, so the number in a JSON
/// spoiler reads back exactly in any JSON reader (a format value, not a limit).
pub const SEED_NUMBER_MAX: u64 = (1 << 53) - 1;

/// Deepest that blocks (`for`, `region`, `extend`) may nest in a `.rando` file: the parser and
/// the expansion recurse once per block (a design value; a world nests three or four deep).
pub const WORLD_BLOCK_MAX_DEPTH: usize = 32;

/// Most items, checks or regions one world may declare: the engine's 16-bit index width
/// (design doc 16 section 5.3).
pub const WORLD_TABLE_MAX: usize = 65_536;

/// Largest `.rando` file (or table file) the build tool reads, bytes: the input is untrusted,
/// and a world of a few thousand checks is well under a megabyte (a design value).
pub const WORLD_SOURCE_MAX_BYTES: usize = 8 * 1024 * 1024;

/// Most files (modules and table files) one world may read (a design value).
pub const WORLD_MODULES_MAX: usize = 256;

/// Most declarations the families of one world may expand to, so a product of a few long
/// lists cannot run away (a design value: the survey's largest family is a few thousand).
pub const WORLD_FAMILY_MAX: usize = 100_000;

/// Stack of the thread a world build runs on, bytes: lowering recurses once per rule node, up
/// to [`RULES_MAX_DEPTH`] nodes deep through defs, at several frames a node (a design value,
/// well over what that depth takes in a debug build; only the pages used are committed).
pub const WORLD_BUILD_STACK_BYTES: usize = 64 * 1024 * 1024;

/// Most copies of one item a world may hold, and the largest fill weight and grant (design doc
/// 16 section 5.3, a design value that fits the engine's 16-bit numbers).
pub const WORLD_ITEM_COPIES_MAX: i64 = 32_767;

/// Most options a world may declare: the engine's limit, an option being one byte in a rule.
pub const WORLD_OPTIONS_MAX: usize = 256;

/// Most start item copies one seed's instance may grant in all, so a world's numbers never
/// decide how much memory the per-seed step takes (a design value: start items are a handful).
pub const WORLD_START_COPIES_MAX: usize = 1024;

/// Most settings the build tool's pool test tries for one component of options that change
/// the check and item counts together (design doc 16 section 3.4), and the number of seeded
/// random settings it tries past that, with a note; independent options are separate
/// components, so their number is not limited. The region check splits its options into
/// components the same way and tries each up to it; past it, it falls back to every
/// combination of each option's two ends, then each option alone, with a warning. Generation still
/// checks the actual settings (a design value: 14 toggles. A setting costs about 70 us on the
/// MM-derived world of 2,641 checks and 13 distinct check rules, measured before the
/// components, so the most one component costs there is about 1.2 s of a build, estimated).
pub const WORLD_POOL_TEST_MAX_COMBINATIONS: usize = 1 << 14;

/// The generator version a data-only seed records (what clients of the compatible protocol
/// expect; a format value, not a limit).
pub const SEED_GENERATOR_VERSION: (u32, u32, u32) = (0, 6, 8);

/// Hint cost, percent of a slot's locations, that a data-only seed starts with (design value).
pub const SEED_HINT_COST_PCT: u8 = 10;

/// Hint points a data-only seed gives per checked location (design value).
pub const SEED_CHECK_POINTS: u32 = 1;

/// The `rando.lock` format the build tool writes and the SDK reads (doc 19 section 3.1; a
/// format value, not a limit).
pub const LOCK_FORMAT: i64 = 1;

/// Whether a lock's `format` value is one this code reads; a lock with no `format` predates
/// the field and has the same shape, so callers check only a present one.
#[must_use]
pub const fn is_lock_format(format: Option<i64>) -> bool {
    matches!(format, Some(LOCK_FORMAT))
}

/// Why a `rando.lock` entry's id is refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LockIdError {
    /// Missing, not an integer, or outside 1 to [`ID_MAX`].
    OutOfRange,
    /// Another entry of the same table has it.
    Repeated(i64),
}

/// The ids of one `rando.lock` table (`items` or `checks`), read an entry at a time: the rule
/// the build tool and the SDK both apply, so a lock one reads the other reads too.
#[derive(Debug, Default)]
pub struct LockIds(alloc::collections::BTreeSet<i64>);

impl LockIds {
    /// Takes an entry's `id`: in 1 to [`ID_MAX`] and not already in this table.
    pub fn admit(&mut self, id: Option<i64>) -> Result<i64, LockIdError> {
        let id = id.filter(|id| (1..=ID_MAX).contains(id)).ok_or(LockIdError::OutOfRange)?;
        if !self.0.insert(id) {
            return Err(LockIdError::Repeated(id));
        }
        Ok(id)
    }
}

/// Most players one room's fill takes (a design value; player numbers are 16 bits).
pub const ROOM_MAX_PLAYERS: usize = 1024;

/// Most items the fill places for one slot (doc 21 section 2.1, design value: one world's
/// table, since a slot receives its own world's item pool).
pub const ROOM_SLOT_ITEMS_MAX: usize = WORLD_TABLE_MAX;

/// Most start items one slot receives (doc 21 section 2.1): the per-seed start copy cap.
pub const START_ITEMS_MAX: usize = WORLD_START_COPIES_MAX;

/// Most admin gifts one slot may receive; the server refuses more with `room.gift_limit`
/// (doc 21 section 2.1, design value).
pub const SLOT_GIFTS_MAX: usize = 1024;

/// Most entries a save blob's given set holds (doc 21 section 2.1): bounded by construction.
pub const SAVE_GIVEN_MAX: usize = ROOM_SLOT_ITEMS_MAX + START_ITEMS_MAX + SLOT_GIFTS_MAX;

/// Largest save blob the SDK reads, bytes (doc 21 section 2.6, design value: a full given set
/// of raw-id triples is under 1 MiB, the deflated seed a few hundred KB).
pub const SAVE_BLOB_MAX_BYTES: usize = 4 * 1024 * 1024;

/// Most bytes a local save's seed may inflate to; inflating stops there (doc 21 section 2.6,
/// design value: the manifest cap).
pub const SAVE_SEED_MAX_INFLATED_BYTES: usize = 8 * 1024 * 1024;

/// Most hints a local save records (doc 21 section 2.6, design value: one per table entry).
pub const SAVE_HINTS_MAX: usize = WORLD_TABLE_MAX;

/// Largest CWP message, bytes: what the SDK reads from a server (doc 21 section 2.8) and the
/// compatible edge's frame and message cap (`config` reads it). Design value: 1 MiB matches the
/// default message limit of the Python `websockets` library that servers for this protocol
/// commonly use (that library's documented default, not measured here).
pub const CWP_FRAME_MAX_BYTES: usize = 1024 * 1024;

/// Most server frames the SDK handles in one `poll`; the rest wait for the next (doc 21
/// section 2.8, design value).
pub const CWP_FRAMES_PER_POLL_MAX: usize = 256;

/// First reconnect wait, before jitter, milliseconds (doc 01 D1.7: base 1 s, doubling).
pub const RECONNECT_BACKOFF_FIRST_MS: u64 = 1_000;

/// Longest reconnect wait, and the most a server's `after_ms` is honoured, milliseconds
/// (doc 01 D1.7: cap 60 s, estimated).
pub const RECONNECT_BACKOFF_MAX_MS: u64 = 60_000;

/// A connection up this long is healthy: the backoff starts over (doc 01 D1.7: 30 s).
pub const RECONNECT_HEALTHY_MS: u64 = 30_000;

/// Unicode general category Cf (format), Unicode 15.1: the bidirectional overrides, zero-width
/// characters and the rest a player name may not hold (doc 20 section 7.1).
const FORMAT_CHARS: &[(u32, u32)] = &[
    (0xAD, 0xAD),
    (0x600, 0x605),
    (0x61C, 0x61C),
    (0x6DD, 0x6DD),
    (0x70F, 0x70F),
    (0x890, 0x891),
    (0x8E2, 0x8E2),
    (0x180E, 0x180E),
    (0x200B, 0x200F),
    (0x202A, 0x202E),
    (0x2060, 0x2064),
    (0x2066, 0x206F),
    (0xFEFF, 0xFEFF),
    (0xFFF9, 0xFFFB),
    (0x110BD, 0x110BD),
    (0x110CD, 0x110CD),
    (0x13430, 0x1343F),
    (0x1BCA0, 0x1BCA3),
    (0x1D173, 0x1D17A),
    (0xE0001, 0xE0001),
    (0xE0020, 0xE007F),
];

/// A control or format character: text shown to a player (a name, a key, a label) never
/// holds one, so a bidirectional override cannot reorder what is displayed.
#[must_use]
pub fn is_invisible(c: char) -> bool {
    let n = u32::from(c);
    c.is_control() || FORMAT_CHARS.iter().any(|(a, b)| (*a..=*b).contains(&n))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lock_ids_are_in_range_and_unique_per_table() {
        let mut ids = LockIds::default();
        assert_eq!(ids.admit(Some(1)), Ok(1));
        assert_eq!(ids.admit(Some(ID_MAX)), Ok(ID_MAX));
        assert_eq!(ids.admit(Some(1)), Err(LockIdError::Repeated(1)));
        for bad in [None, Some(0), Some(-1), Some(ID_MAX + 1)] {
            assert_eq!(ids.admit(bad), Err(LockIdError::OutOfRange), "{bad:?}");
        }
        assert!(is_lock_format(Some(LOCK_FORMAT)) && !is_lock_format(Some(2)));
        assert!(!is_lock_format(None), "a present `format` that is not an integer");
    }

    #[test]
    fn controls_and_format_characters_are_invisible() {
        for c in ['\u{7}', '\u{202e}', '\u{200b}', '\u{feff}', '\u{e0041}'] {
            assert!(is_invisible(c), "{c:?}");
        }
        for c in ['a', ' ', '\u{e9}', '\u{4e2d}'] {
            assert!(!is_invisible(c), "{c:?}");
        }
    }

    #[test]
    fn format_and_settings_caps_are_their_design_values() {
        let l = Limits::DESIGN;
        assert_eq!(l.bundle_max_bytes, 64 << 20);
        assert_eq!((l.settings_max_bytes, l.settings_max_statements), (64 << 10, 2000));
        assert_eq!((l.settings_max_list_entries, l.settings_max_total_copies), (1000, 20_000));
        assert_eq!((l.settings_max_expanded_names, l.settings_max_placements), (50_000, 256));
        assert_eq!((l.settings_max_blocks, l.settings_max_conditions), (64, 8));
        assert_eq!(l.settings_max_soft_retries, 8);
        assert_eq!((l.settings_max_combinations, l.settings_max_comments), (4096, 1000));
        assert_eq!((l.settings_max_name_bytes, l.settings_max_string_bytes), (64, 1024));
        assert_eq!((l.settings_int_min, l.settings_int_max), (-(1 << 31), (1 << 31) - 1));
        assert_eq!(l.settings_max_copies, 65_535);
        assert_eq!((l.settings_max_edits_per_frame, l.settings_max_value_bytes), (64, 4096));
        assert_eq!(l.settings_max_rules_bytes, 32 << 10);
        assert_eq!(l.settings_max_presets, 2);
        assert_eq!(l.settings_max_depth, 2);
        assert_eq!((l.settings_player_max_chars, l.settings_player_max_bytes), (64, 256));
        assert_eq!(l.manifest_max_bytes, 8 << 20);
        assert_eq!(
            (l.world_toml_max_bytes, l.world_name_max_bytes, l.world_version_max_bytes),
            (64 << 10, 64, 64)
        );
        assert_eq!(
            (l.world_authors_max, l.world_author_max_chars, l.world_description_max_chars),
            (16, 128, 1000)
        );
        assert_eq!((l.world_license_max_bytes, l.world_url_max_bytes), (256, 2048));
        assert_eq!(
            (l.world_assets_max, l.world_asset_max_bytes, l.world_assets_max_bytes),
            (64, 2 << 20, 16 << 20)
        );
        assert_eq!(l.world_icon_max_bytes, 256 << 10);
        assert_eq!(
            (l.package_max_source_bytes, l.package_max_bytes, l.package_max_entries),
            (16 << 20, 40 << 20, 512)
        );
        assert_eq!(l.package_max_path_bytes, 255);
        assert_eq!(l.package_max_settings_bytes, 4 << 20);
        assert_eq!((l.package_max_unpacked_bytes, l.package_max_entry_bytes), (48 << 20, 16 << 20));
        assert_eq!((l.package_max_ratio, l.package_meta_max_bytes), (200, 64 << 10));
        assert_eq!(l.package_ratio_exempt_bytes, 1 << 20);
        assert_eq!(Limits::default(), l);
    }

    #[test]
    fn room_limits_are_their_design_values() {
        let l = RoomLimits::DESIGN;
        assert_eq!(l.dedupe_window_secs, 86_400);
        assert_eq!((l.kv_max_key_bytes, l.kv_max_value_bytes), (1024, 65_536));
        assert_eq!(l.kv_max_room_bytes, 16_777_216);
        assert_eq!((l.kv_max_ops, l.kv_max_depth), (64, 16));
        assert_eq!(l.kv_max_room_log_bytes, 512 * 1024 * 1024);
        assert_eq!(RoomLimits::default(), l);
    }

    #[test]
    fn engine_caps_are_their_design_values() {
        assert_eq!((MAX_ERRORS, RULES_MAX_DEPTH, RULE_MAX_PARTS), (200, 256, 255));
        assert_eq!((ID_MAX, SEED_NUMBER_MAX), ((1 << 53) - 1, (1 << 53) - 1));
        assert_eq!(
            (WORLD_TABLE_MAX, ROOM_MAX_PLAYERS, MANIFEST_NAME_MAX_BYTES),
            (65_536, 1024, 128)
        );
        assert_eq!(SEED_GENERATOR_VERSION, (0, 6, 8));
        assert_eq!((FILL_EXACT_MAX_PLAYERS, FILL_FALLBACK_MAX_PLAYERS), (16, 128));
        assert_eq!((FILL_SHARE_PERCENT, FILL_SHARE_ROOM_PLAYERS), ([10, 35, 100], [16, 128]));
    }

    #[test]
    fn sdk_caps_are_their_design_values() {
        assert_eq!((ROOM_SLOT_ITEMS_MAX, START_ITEMS_MAX, SLOT_GIFTS_MAX), (65_536, 1024, 1024));
        assert_eq!(SAVE_GIVEN_MAX, 67_584);
        assert_eq!((SAVE_BLOB_MAX_BYTES, SAVE_SEED_MAX_INFLATED_BYTES), (4 << 20, 8 << 20));
        assert_eq!((CWP_FRAME_MAX_BYTES, CWP_FRAMES_PER_POLL_MAX), (1 << 20, 256));
        assert_eq!(
            (RECONNECT_BACKOFF_FIRST_MS, RECONNECT_BACKOFF_MAX_MS, RECONNECT_HEALTHY_MS),
            (1_000, 60_000, 30_000)
        );
    }
}
