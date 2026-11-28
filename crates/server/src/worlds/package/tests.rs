//! The package check, one test per refusal (doc 19 section 5.2), on the example world packed
//! by `rando pack` and on hostile zips made from it.

use super::*;
use std::io::Write;

fn caps() -> Caps {
    Caps::of(&Limits::DESIGN)
}

/// Tidewell packed, and its entries.
fn packed(tag: &str) -> (Vec<u8>, BTreeMap<String, Vec<u8>>) {
    let (zip, _) = e2e::tidewell_package(tag, "Ann").unwrap();
    let entries = unzip(&zip, &caps()).unwrap();
    (zip, entries)
}

/// `entries` with `sha256.txt` written again for them.
fn resummed(mut entries: BTreeMap<String, Vec<u8>>) -> BTreeMap<String, Vec<u8>> {
    entries.remove("sha256.txt");
    let sums: String =
        entries.iter().map(|(p, b)| format!("{}  {p}\n", hex(&Sha256::digest(b)))).collect();
    entries.insert("sha256.txt".into(), sums.into_bytes());
    entries
}

fn zipped(entries: &BTreeMap<String, Vec<u8>>) -> Vec<u8> {
    let opts = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated)
        .unix_permissions(0o644);
    let mut w = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for (p, b) in entries {
        w.start_file(p.as_str(), opts).unwrap();
        w.write_all(b).unwrap();
    }
    w.finish().unwrap().into_inner()
}

fn refused(zip: &[u8], caps: &Caps) -> String {
    check(zip, caps).map(|(c, _)| format!("{c:?}")).expect_err("the package was taken")
}

fn has(e: &str, want: &str) {
    assert!(e.contains(want), "{e:?} does not say {want:?}");
}

/// The package `rando pack` writes passes, and gives its name, version, the hash of its
/// `sha256.txt` and its manifest. Without the rebuild, the zip reader or the layout it would
/// fail to compile; it fails if any of them refuses an honest package.
#[test]
fn a_packed_world_passes_with_its_name_version_and_manifest() {
    let (zip, entries) = packed("passes");
    let (c, manifest) = check(&zip, &caps()).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!((c.name.as_str(), c.version.as_str()), ("tidewell_isle", "1.0.0"));
    assert_eq!(c.sums, hex(&Sha256::digest(&entries["sha256.txt"])));
    assert_eq!(manifest, entries["manifest.json"]);
    // The job's frame round trip.
    let input = data_fill::job::frame(&serde_json::to_vec(&caps()).unwrap(), &zip).unwrap();
    let out = job(&input).unwrap();
    let (head, body) = data_fill::job::unframe(&out).unwrap();
    assert_eq!(serde_json::from_slice::<Checked>(head).unwrap(), c);
    assert_eq!(body, manifest);
}

#[test]
fn the_size_entry_count_and_inflated_caps_are_held() {
    let (zip, entries) = packed("caps");
    let n = entries.len();
    has(&refused(&zip, &Caps { max_bytes: zip.len() - 1, ..caps() }), "over");
    has(&refused(&zip, &Caps { max_entries: n - 1, ..caps() }), "more than");
    let biggest = entries.values().map(Vec::len).max().unwrap();
    has(&refused(&zip, &Caps { max_entry_bytes: biggest - 1, ..caps() }), "inflates past");
    let all: usize = entries.values().map(Vec::len).sum();
    has(&refused(&zip, &Caps { max_unpacked_bytes: all - 1, ..caps() }), "inflates past");
    has(&refused(&zip, &Caps { max_path_bytes: 10, ..caps() }), "a path over 10 bytes");
    // Each cap itself is taken.
    let exact = Caps {
        max_bytes: zip.len(),
        max_entries: n,
        max_entry_bytes: biggest,
        max_unpacked_bytes: all,
        ..caps()
    };
    assert!(check(&zip, &exact).is_ok());
}

/// A zip bomb shows as its ratio before the byte cap: 4 MiB of one letter deflates to a few
/// KiB. A small entry that compresses as well is exempt.
#[test]
fn an_entry_past_one_mib_and_the_ratio_is_a_bomb() {
    let (_, mut entries) = packed("bomb");
    entries.insert("assets/big.txt".into(), vec![b'a'; 4 << 20]);
    has(&refused(&zipped(&resummed(entries.clone())), &caps()), "times its compressed size");
    entries.insert("assets/big.txt".into(), vec![b'a'; 1 << 20]);
    // Under 1 MiB the ratio is not held: what refuses it is the layout's rebuild (an asset
    // rando.toml does not name), not the bomb check.
    has(&refused(&zipped(&resummed(entries)), &caps()), "assets/big.txt differs from the rebuild");
}

#[test]
fn paths_that_escape_or_are_not_plain_are_refused() {
    let (_, entries) = packed("paths");
    for bad in [
        "../x.rando",
        "/abs.rando",
        "source/../x",
        "source/./x.rando",
        "a\\b",
        "sp ace",
        "ünï",
        "source//x",
    ] {
        let mut e = entries.clone();
        e.insert(bad.into(), b"x".to_vec());
        has(&refused(&zipped(&e), &caps()), "not a plain relative path");
    }
}

#[test]
fn two_paths_equal_ignoring_case_or_a_file_that_is_a_folder_are_refused() {
    let (_, entries) = packed("dups");
    let mut e = entries.clone();
    e.insert("MANIFEST.json".into(), b"{}".to_vec());
    has(&refused(&zipped(&e), &caps()), "a second entry of this path");
    let mut e = entries;
    e.insert("assets/a".into(), b"x".to_vec());
    e.insert("assets/a/b".into(), b"x".to_vec());
    has(&refused(&zipped(&e), &caps()), "assets/a is a file and a folder");
}

#[test]
fn a_symlink_or_a_folder_entry_is_refused() {
    let (_, entries) = packed("links");
    let opts = zip::write::SimpleFileOptions::default();
    let mut w = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for (p, b) in &entries {
        w.start_file(p.as_str(), opts).unwrap();
        w.write_all(b).unwrap();
    }
    w.add_symlink("source/link.rando", "/etc/passwd", opts).unwrap();
    has(&refused(&w.finish().unwrap().into_inner(), &caps()), "a link, a folder");
    let mut w = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    w.add_directory("assets/", opts).unwrap();
    // `assets/` ends in a slash, an empty segment: refused as a path before its type.
    has(&refused(&w.finish().unwrap().into_inner(), &caps()), "not a plain relative path");
}

#[test]
fn an_extra_field_off_the_allowlist_is_refused_and_a_timestamp_is_taken() {
    let (_, entries) = packed("extra");
    let with_field = |id: u16| {
        let mut w = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        for (p, b) in &entries {
            let mut opts = zip::write::FullFileOptions::default();
            if p == "meta.json" {
                opts.add_extra_field(id, [1_u8, 0, 0, 0, 0], false).unwrap();
            }
            w.start_file(p.as_str(), opts).unwrap();
            w.write_all(b).unwrap();
        }
        w.finish().unwrap().into_inner()
    };
    has(&refused(&with_field(0xcafe), &caps()), "an extra field of kind 0xcafe");
    assert!(check(&with_field(0x5455), &caps()).is_ok());
}

/// The end record: the last 22 bytes, so an archive comment, bytes after it or bytes before
/// the first entry are refused, as is a split archive.
#[test]
fn a_comment_bytes_around_the_zip_or_a_split_archive_are_refused() {
    let (zip, entries) = packed("frame");
    let mut w = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for (p, b) in &entries {
        w.start_file(p.as_str(), zip::write::SimpleFileOptions::default()).unwrap();
        w.write_all(b).unwrap();
    }
    w.set_comment("hello").unwrap();
    has(&refused(&w.finish().unwrap().into_inner(), &caps()), "no end record");
    let mut after = zip.clone();
    after.push(0);
    has(&refused(&after, &caps()), "no end record");
    // Bytes before the first entry, with the directory's offsets moved to match, as a
    // self-extracting archive is made.
    let mut before = vec![0_u8; 4];
    before.extend_from_slice(&zip);
    has(&refused(&before, &caps()), "bytes between");
    let mut split = zip;
    let end = split.len() - 22;
    split[end + 4] = 1;
    has(&refused(&split, &caps()), "a split archive");
}

/// Raw edits of the first entry's headers.
#[test]
fn flags_methods_and_a_local_header_that_disagrees_are_refused() {
    let (zip, _) = packed("headers");
    let end = zip.len() - 22;
    let dir = u32::from_le_bytes(zip[end + 16..end + 20].try_into().unwrap()) as usize;
    let edit = |at: usize, v: u8| {
        let mut z = zip.clone();
        z[at] = v;
        z
    };
    has(&refused(&edit(dir + 8, 0x01), &caps()), "encrypted, a data descriptor");
    has(&refused(&edit(dir + 8, 0x08), &caps()), "encrypted, a data descriptor");
    has(&refused(&edit(dir + 10, 12), &caps()), "a compression method");
    // The first entry's local name: one letter changed.
    has(&refused(&edit(30, b'b'), &caps()), "disagrees with the central directory");
    // Its stored CRC-32, in both headers.
    let mut z = edit(dir + 16, zip[dir + 16] ^ 1);
    z[14] ^= 1;
    has(&refused(&z, &caps()), "CRC-32");
}

#[test]
fn hashes_that_do_not_match_or_miss_an_entry_are_refused() {
    let (_, entries) = packed("sums");
    let mut e = entries.clone();
    e.insert("manifest.json".into(), b"{}\n".to_vec());
    has(&refused(&zipped(&e), &caps()), "manifest.json: its SHA-256");
    let mut e = entries;
    e.insert("assets/extra.txt".into(), b"x\n".to_vec());
    has(&refused(&zipped(&e), &caps()), "does not list every entry");
}

#[test]
fn entries_outside_the_layout_or_a_missing_source_are_refused() {
    let (_, entries) = packed("layout");
    let mut e = entries.clone();
    e.insert("notes.py".into(), b"x".to_vec());
    has(&refused(&zipped(&resummed(e)), &caps()), "notes.py is not part of a package");
    let mut e = entries.clone();
    e.insert("source/run.py".into(), b"x".to_vec());
    has(&refused(&zipped(&resummed(e)), &caps()), "source/ holds");
    let mut e = entries.clone();
    e.remove("settings.json");
    has(&refused(&zipped(&resummed(e)), &caps()), "no settings.json");
    let bare: BTreeMap<_, _> =
        entries.into_iter().filter(|(p, _)| !p.starts_with("source/")).collect();
    has(&refused(&zipped(&resummed(bare)), &caps()), "no source/");
}

/// A manifest, `meta.json` or `settings.json` that its source does not build to is refused,
/// with both hashes, even with its hashes listed right: the rebuild is what proves the
/// manifest came from the source.
#[test]
fn an_entry_the_source_does_not_rebuild_to_is_refused() {
    let (_, entries) = packed("rebuild");
    for path in ["manifest.json", "meta.json", "settings.json", "source/rando.lock"] {
        let mut e = entries.clone();
        e.get_mut(path).unwrap().insert(0, b' ');
        let why = refused(&zipped(&resummed(e)), &caps());
        has(&why, &format!("{path} differs from the rebuild of source/"));
        has(&why, &hex(&Sha256::digest(&entries[path])));
    }
    // A source that does not build is refused with the build's errors.
    let mut e = entries;
    e.insert("source/items.rando".into(), b"item ???\n".to_vec());
    has(&refused(&zipped(&resummed(e)), &caps()), "the rebuild of source/ failed");
}

#[test]
fn a_later_version_keeps_every_published_id() {
    let old = json!({"items": [{"key": "oar", "id": 1}, {"key": "lamp", "id": 2}],
                     "locations": [{"key": "dock", "id": 1}]});
    assert!(ids_kept(&old, &old, "1.0.0").is_ok());
    // A rename keeps the id; a new item takes a new one.
    let renamed = json!({"items": [{"key": "paddle", "id": 1}, {"key": "lamp", "id": 2}, {"key": "rope", "id": 3}],
                         "locations": [{"key": "dock", "id": 1}]});
    assert!(ids_kept(&old, &renamed, "1.0.0").is_ok());
    let moved = json!({"items": [{"key": "oar", "id": 2}, {"key": "lamp", "id": 1}],
                       "locations": [{"key": "dock", "id": 1}]});
    has(
        &ids_kept(&old, &moved, "1.0.0").unwrap_err(),
        "items lamp: its id 2, published in version 1.0.0, changed",
    );
    let gone =
        json!({"items": [{"key": "oar", "id": 1}, {"key": "lamp", "id": 2}], "locations": []});
    has(&ids_kept(&old, &gone, "1.0.0").unwrap_err(), "locations dock: its id 1");
}

/// What [`raw_zip`] does to an honest zip of its entries.
#[derive(Default)]
struct Bend {
    /// Bytes between the first entry's data and the second entry.
    gap: usize,
    /// Bytes after the first entry's deflate stream, counted in its compressed size.
    junk: Vec<u8>,
    /// A copy of the first central directory entry after the last one, counted in the
    /// directory's size but not in its entry count.
    hidden: bool,
}

/// A zip written byte by byte, so each header can be bent: deflated entries, Unix mode 0644.
fn raw_zip(entries: &[(&str, &[u8])], bend: &Bend) -> Vec<u8> {
    use flate2::write::DeflateEncoder;
    let (mut out, mut dir) = (Vec::new(), Vec::new());
    let le16 = |v: &mut Vec<u8>, x: u16| v.extend_from_slice(&x.to_le_bytes());
    let le32 = |v: &mut Vec<u8>, x: u32| v.extend_from_slice(&x.to_le_bytes());
    let mut first_central = 0..0;
    for (k, (name, bytes)) in entries.iter().enumerate() {
        let mut enc = DeflateEncoder::new(Vec::new(), flate2::Compression::default());
        enc.write_all(bytes).unwrap();
        let mut data = enc.finish().unwrap();
        if k == 0 {
            data.extend_from_slice(&bend.junk);
        }
        let mut crc = flate2::Crc::new();
        crc.update(bytes);
        let (crc, packed, size) = (crc.sum(), data.len() as u32, bytes.len() as u32);
        let at = out.len() as u32;
        let head = |v: &mut Vec<u8>| {
            le16(v, 20);
            le16(v, 0);
            le16(v, 8);
            le16(v, 0);
            le16(v, 0x21);
            le32(v, crc);
            le32(v, packed);
            le32(v, size);
            le16(v, name.len() as u16);
            le16(v, 0);
        };
        le32(&mut out, 0x0403_4b50);
        head(&mut out);
        out.extend_from_slice(name.as_bytes());
        out.extend_from_slice(&data);
        if k == 0 {
            out.extend(std::iter::repeat_n(0_u8, bend.gap));
        }
        let start = dir.len();
        le32(&mut dir, 0x0201_4b50);
        le16(&mut dir, 0x0314);
        head(&mut dir);
        le16(&mut dir, 0);
        le16(&mut dir, 0);
        le16(&mut dir, 0);
        le32(&mut dir, 0o100_644 << 16);
        le32(&mut dir, at);
        dir.extend_from_slice(name.as_bytes());
        if k == 0 {
            first_central = start..dir.len();
        }
    }
    if bend.hidden {
        let copy = dir[first_central].to_vec();
        dir.extend_from_slice(&copy);
    }
    let dir_at = out.len() as u32;
    out.extend_from_slice(&dir);
    le32(&mut out, 0x0605_4b50);
    le32(&mut out, 0);
    le16(&mut out, entries.len() as u16);
    le16(&mut out, entries.len() as u16);
    le32(&mut out, dir.len() as u32);
    le32(&mut out, dir_at);
    le16(&mut out, 0);
    out
}

const TWO: &[(&str, &[u8])] = &[("assets/a.txt", b"one\n"), ("assets/b.txt", b"two\n")];

/// The builder writes a zip the reader takes when nothing is bent, so each test below fails
/// only for its one bend.
#[test]
fn an_unbent_raw_zip_is_read() {
    let e = unzip(&raw_zip(TWO, &Bend::default()), &caps()).unwrap();
    assert_eq!(e["assets/b.txt"], b"two\n");
}

/// Bytes between two entries (the second entry's offset and the directory moved to match).
/// The check that each entry starts where the one before ends is the only one that sees this.
#[test]
fn bytes_between_two_entries_are_refused() {
    let e = unzip(&raw_zip(TWO, &Bend { gap: 3, ..Bend::default() }), &caps()).unwrap_err();
    has(&e, "assets/b.txt: not where the entry before it ends");
}

/// A central directory entry past the count the end record gives: a reader that walks the
/// directory by its size would see one more entry.
#[test]
fn a_hidden_central_directory_entry_is_refused() {
    let e = unzip(&raw_zip(TWO, &Bend { hidden: true, ..Bend::default() }), &caps()).unwrap_err();
    has(&e, "bytes after the last central directory entry");
}

/// Bytes after an entry's deflate stream, inside its compressed size: the inflater stops at
/// the stream's end, so they would be carried unread.
#[test]
fn bytes_after_a_deflate_stream_are_refused() {
    let junk = Bend { junk: b"hidden".to_vec(), ..Bend::default() };
    has(
        &unzip(&raw_zip(TWO, &junk), &caps()).unwrap_err(),
        "assets/a.txt: bytes after its deflate stream",
    );
}
