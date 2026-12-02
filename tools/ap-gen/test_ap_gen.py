"""Tests for the inspect half of ap_gen on zips and yamls built here (no Archipelago needed).

Run: python -m pytest tools/ap-gen/test_ap_gen.py
"""

import json
import stat
import sys
import tempfile
import unittest
import zipfile
from pathlib import Path

import ap_gen
from ap_gen import Refused, inspect_yaml

UNPACKED, ENTRIES = 1 << 20, 100


def inspect_apworld(path, max_unpacked=UNPACKED, max_entries=ENTRIES):
    return ap_gen.inspect_apworld(path, max_unpacked, max_entries)


def build_zip(path: Path, entries: dict[str, bytes], symlinks: tuple[str, ...] = ()) -> Path:
    with zipfile.ZipFile(path, "w") as zf:
        for name, data in entries.items():
            zf.writestr(name, data)
        for name in symlinks:
            info = zipfile.ZipInfo(name)
            info.external_attr = (stat.S_IFLNK | 0o777) << 16
            zf.writestr(info, "/etc/passwd")
    return path


class InspectApworld(unittest.TestCase):
    def setUp(self):
        self.dir = Path(tempfile.mkdtemp())

    def zip(self, entries, symlinks=()):
        return build_zip(self.dir / "w.apworld", entries, symlinks)

    def test_a_good_apworld_reports_its_manifest_and_module(self):
        manifest = {"game": "Clique", "world_version": "1.2.3", "minimum_ap_version": "0.6.4",
                    "authors": ["a", 7], "compatible_version": 7, "version": 7}
        got = inspect_apworld(self.zip({
            "clique/__init__.py": b"raise SystemExit('inspect must never run world code')",
            "clique/archipelago.json": json.dumps(manifest).encode(),
        }))
        self.assertEqual(got, {"module": "clique", "game": "Clique", "world_version": "1.2.3",
                               "minimum_ap_version": "0.6.4", "maximum_ap_version": None,
                               "authors": ["a"]})

    def test_without_a_manifest_the_module_is_the_top_level_folder(self):
        got = inspect_apworld(self.zip({"old_world/__init__.py": b""}))
        self.assertEqual((got["module"], got["game"], got["world_version"]), ("old_world", None, None))

    def test_path_traversal_and_absolute_paths_are_refused(self):
        for bad in ("w/../../etc/x", "/etc/passwd", "w/..\\..\\x", "C:/x"):
            with self.subTest(bad=bad):
                with self.assertRaisesRegex(Refused, "unsafe path"):
                    inspect_apworld(self.zip({"w/__init__.py": b"", bad: b"x"}))

    def test_a_symlink_entry_is_refused(self):
        with self.assertRaisesRegex(Refused, "symlink"):
            inspect_apworld(self.zip({"w/__init__.py": b""}, symlinks=("w/link",)))

    def test_over_the_unpacked_size_cap_is_refused_and_at_it_is_accepted(self):
        inspect_apworld(self.zip({"w/__init__.py": b"x" * 100}), max_unpacked=100)
        with self.assertRaisesRegex(Refused, "larger than 100"):
            inspect_apworld(self.zip({"w/__init__.py": b"x" * 101}), max_unpacked=100)

    def test_too_many_entries_is_refused(self):
        inspect_apworld(self.zip({f"w/{i}.py": b"" for i in range(2)}), max_entries=2)
        with self.assertRaisesRegex(Refused, "more than 2 entries"):
            inspect_apworld(self.zip({f"w/{i}.py": b"" for i in range(3)}), max_entries=2)

    def test_empty_two_top_folders_bad_module_and_not_a_zip_are_refused(self):
        with self.assertRaisesRegex(Refused, "empty zip"):
            inspect_apworld(self.zip({}))
        with self.assertRaisesRegex(Refused, "exactly one top-level"):
            inspect_apworld(self.zip({"a/__init__.py": b"", "b/__init__.py": b""}))
        with self.assertRaisesRegex(Refused, "exactly one top-level"):
            inspect_apworld(self.zip({"loose.py": b""}))
        with self.assertRaisesRegex(Refused, "not a Python module"):
            inspect_apworld(self.zip({"my-world/__init__.py": b""}))
        junk = self.dir / "junk.apworld"
        junk.write_bytes(b"not a zip")
        with self.assertRaisesRegex(Refused, "not a zip"):
            inspect_apworld(junk)

    def test_a_manifest_that_is_not_a_json_object_is_refused(self):
        for text in (b"{nope", b"[1]"):
            with self.subTest(text=text):
                with self.assertRaises(Refused):
                    inspect_apworld(self.zip({"w/__init__.py": b"", "w/archipelago.json": text}))


class InspectYaml(unittest.TestCase):
    def setUp(self):
        self.dir = Path(tempfile.mkdtemp())

    def yaml(self, text: str) -> Path:
        p = self.dir / "p.yaml"
        p.write_text(text)
        return p

    def test_a_good_yaml_names_its_player_and_game(self):
        got = inspect_yaml(self.yaml("name: Al\ngame: Clique\nClique:\n  hard_mode: true\n"))
        self.assertEqual(got, [{"name": "Al", "game": "Clique"}])

    def test_every_document_of_a_multi_document_yaml_is_a_player(self):
        got = inspect_yaml(self.yaml("name: Al\ngame: A\n---\n---\nname: Bo\ngame: {B: 1, C: 2}\n"))
        self.assertEqual(got, [{"name": "Al", "game": "A"}, {"name": "Bo", "game": "B, C"}])

    def test_a_document_without_a_name_or_game_is_refused(self):
        for text, why in (("game: A\n", "no name"), ("name: Al\n", "no game"),
                          ("name: ''\ngame: A\n", "no name"), ("- 1\n", "not a mapping"),
                          ("", "no player documents"), ("name: [\n", "not valid yaml"),
                          ("name: Al\ngame: A\n---\nname: Bo\n", "document 2 has no game")):
            with self.subTest(text=text):
                with self.assertRaisesRegex(Refused, why):
                    inspect_yaml(self.yaml(text))

    def test_python_tags_are_refused_not_run(self):
        with self.assertRaisesRegex(Refused, "not valid yaml"):
            inspect_yaml(self.yaml("name: !!python/object/apply:os.system ['true']\ngame: A\n"))


class ScanApworld(unittest.TestCase):
    def setUp(self):
        self.dir = Path(tempfile.mkdtemp())

    def scan(self, entries):
        return ap_gen.scan_apworld(build_zip(self.dir / "w.apworld", entries), UNPACKED, ENTRIES)

    def reasons(self, source):
        return [(f["line"], f["reason"]) for f in self.scan({"w/__init__.py": source.encode()})]

    def test_ordinary_world_code_is_not_flagged(self):
        source = """
import os
import random
from worlds.AutoWorld import World
from .items import item_table
here = os.path.dirname(__file__)
with open(os.path.join(here, "data.json")) as f:
    data = f.read()
exec("x = 1")
class W(World):
    game = "W"
"""
        self.assertEqual(self.reasons(source), [])

    def test_network_programs_files_and_hidden_code_are_flagged_by_line(self):
        source = """import socket
import subprocess as sp
from os import system
import os.path as osp
import os, shutil, base64
sp.run(["ls"])
system("rm -rf /")
os.execv("/bin/sh", [])
shutil.rmtree("x")
open("/etc/passwd")
open("../../x", "w")
osp.expanduser("~")
exec(base64.b64decode(blob))
eval(code)
__import__(name)
"""
        got = self.reasons(source)
        self.assertEqual(got, sorted(got))
        self.assertEqual(got, [
            (1, ap_gen.NETWORK), (2, ap_gen.PROGRAMS), (7, ap_gen.PROGRAMS),
            (8, ap_gen.PROGRAMS), (9, ap_gen.FILES), (10, ap_gen.FILES), (11, ap_gen.FILES),
            (12, ap_gen.FILES), (13, ap_gen.HIDDEN), (14, ap_gen.HIDDEN), (15, ap_gen.DYNAMIC_IMPORT),
        ])

    def test_a_long_encoded_text_native_and_compiled_files_are_flagged(self):
        blob = "QUJD" * 600
        got = self.scan({
            "w/__init__.py": f"X = {blob!r}\nY = {'words and spaces. ' * 200!r}\n".encode(),
            "w/lib/fast.so": b"\x7fELF",
            "w/__pycache__/x.cpython-312.pyc": b"\x00",
        })
        self.assertEqual([(f["file"], f["line"], f["reason"]) for f in got], [
            ("w/__init__.py", 1, ap_gen.BLOB),
            ("w/__pycache__/x.cpython-312.pyc", 0, ap_gen.COMPILED),
            ("w/lib/fast.so", 0, ap_gen.NATIVE),
        ])

    def test_a_file_that_is_not_python_is_flagged_not_refused(self):
        got = self.scan({"w/__init__.py": b"def (:\n"})
        self.assertEqual([f["reason"] for f in got], [f"{ap_gen.UNREADABLE}: SyntaxError"])

    def test_serious_flags_block_and_the_others_warn(self):
        got = self.scan({
            "w/__init__.py": b"import socket\nimport subprocess\neval(x)\nopen('/etc/x')\n",
            "w/c.pyc": b"\x00",
            "w/n.so": b"\x7fELF",
            "w/bad.py": b"def (:\n",
        })
        blocks = {f["reason"]: f["blocks"] for f in got}
        self.assertEqual(blocks, {
            ap_gen.NETWORK: False, ap_gen.PROGRAMS: True, ap_gen.HIDDEN: True,
            ap_gen.COMPILED: True, ap_gen.NATIVE: True,
            ap_gen.FILES: False, f"{ap_gen.UNREADABLE}: SyntaxError": False,
        })
        imports = self.scan({"w/__init__.py": b"import importlib\nimportlib.import_module(n)\n"})
        self.assertEqual([(f["reason"], f["blocks"]) for f in imports],
                         [(ap_gen.DYNAMIC_IMPORT, False)])

    def test_past_the_cap_the_blocking_flags_are_kept(self):
        many = "".join(f"open('/x{i}')\n" for i in range(ap_gen.MAX_FLAGS + 5))
        got = self.scan({"w/a.py": many.encode(), "w/z.py": b"import subprocess\n"})
        self.assertEqual(len(got), ap_gen.MAX_FLAGS)
        self.assertIn(("w/z.py", ap_gen.PROGRAMS, True), [(f["file"], f["reason"], f["blocks"]) for f in got])
        self.assertEqual(got, sorted(got, key=lambda f: (f["file"], f["line"], f["reason"])))

    def test_flags_are_capped_and_an_unsafe_zip_is_refused_as_inspect_refuses_it(self):
        many = "".join(f"eval(x{i})\n" for i in range(ap_gen.MAX_FLAGS + 50))
        self.assertEqual(len(self.scan({"w/__init__.py": many.encode()})), ap_gen.MAX_FLAGS)
        with self.assertRaisesRegex(Refused, "unsafe path"):
            self.scan({"w/../../x.py": b""})

    def test_the_test_player_has_the_worlds_game_and_default_options(self):
        self.assertEqual(ap_gen.test_player("A: Game"),
                         {"name": "Tester", "game": "A: Game", "A: Game": {}})


# Stand-ins for a generator's option classes: only their names and attributes matter.
class Option:
    visibility = 0b1111
    default = 0


class Toggle(Option):
    """Turn it on.

        Indented second line."""
    display_name = "Turn It On"


class DefaultOnToggle(Toggle):
    default = 1


class Choice(Option):
    options = {"small": 0, "big": 1, "large": 1}
    name_lookup = {0: "small", 1: "big"}
    default = 1


class TextChoice(Choice):
    pass


class Range(Option):
    range_start, range_end, default = 1, 10, 3


class NamedRange(Range):
    special_range_names = {"off": 0}


class OptionSet(Option):
    valid_keys = {"b", "a"}
    default = frozenset({"z", "y"})


class ItemSet(OptionSet):
    valid_keys = ()


class OptionList(Option):
    default = ("x",)


class OptionDict(Option):
    default = {"k": 1}


class OptionCounter(OptionDict):
    pass


class StartInventory(OptionCounter):
    pass


class FreeText(Option):
    default = "hi"


class PlandoThing(Option):
    default = object()


class Hidden(Toggle):
    visibility = 0b1001  # template and spoiler only


class FullOnly(Toggle):
    visibility = 0b0100


class OptionDeclarations(unittest.TestCase):
    def test_each_option_class_gets_its_kind_subclasses_before_bases(self):
        for cls, kind in [(Toggle, "toggle"), (DefaultOnToggle, "toggle"), (Choice, "choice"),
                          (TextChoice, "text_choice"), (Range, "range"),
                          (NamedRange, "named_range"), (OptionSet, "set"), (ItemSet, "set"),
                          (OptionList, "list"), (OptionDict, "dict"), (StartInventory, "dict"),
                          (FreeText, "text"), (PlandoThing, "other")]:
            with self.subTest(cls=cls.__name__):
                self.assertEqual(ap_gen.option_kind(cls), kind)

    def test_a_declaration_has_its_label_help_kind_and_default(self):
        d = ap_gen.option_declaration("on", Toggle)
        self.assertEqual(d, {"key": "on", "label": "Turn It On",
                             "help": "Turn it on.\n\nIndented second line.", "simple": True,
                             "kind": "toggle", "default": False})
        self.assertEqual(ap_gen.option_declaration("x", DefaultOnToggle)["default"], True)
        self.assertEqual(ap_gen.option_declaration("plain", Range)["label"], "plain")

    def test_kinds_carry_their_choices_bounds_and_valid_keys(self):
        c = ap_gen.option_declaration("size", TextChoice)
        self.assertEqual((c["choices"], c["default"]), (["small", "big"], "big"))
        r = ap_gen.option_declaration("n", NamedRange)
        self.assertEqual((r["min"], r["max"], r["names"], r["default"]), (1, 10, {"off": 0}, 3))
        s = ap_gen.option_declaration("s", OptionSet)
        self.assertEqual((s["valid"], s["default"]), (["a", "b"], ["y", "z"]))
        self.assertIsNone(ap_gen.option_declaration("i", ItemSet)["valid"])
        self.assertEqual(ap_gen.option_declaration("l", OptionList)["default"], ["x"])
        self.assertEqual(ap_gen.option_declaration("d", StartInventory)["default"], {"k": 1})
        self.assertEqual(ap_gen.option_declaration("t", FreeText)["default"], "hi")
        self.assertIsNone(ap_gen.option_declaration("p", PlandoThing)["default"])

    def test_options_on_no_screen_are_left_out_and_full_only_ones_are_not_simple(self):
        got = ap_gen.option_declarations({"a": Hidden, "b": FullOnly, "c": Toggle})
        self.assertEqual([(d["key"], d["simple"]) for d in got], [("b", False), ("c", True)])
        json.dumps(got)


class Cli(unittest.TestCase):
    def test_a_refusal_exits_1(self):
        self.assertEqual(ap_gen.main(["inspect-apworld", "/nonexistent/x.apworld",
                                      "--max-unpacked", "1", "--max-entries", "1"]), 1)


class DefaultSettings(unittest.TestCase):
    def test_settings_come_from_memory_and_no_host_yaml_is_written(self):
        with tempfile.TemporaryDirectory() as d:
            (Path(d) / "settings.py").write_text(
                "skip_autosave = False\n"
                "class Settings:\n"
                "    def __init__(self, location): self.location = location\n"
                "    def save(self, *a): raise OSError(30, 'Read-only file system')\n"
                "def get_settings():\n"
                "    c = getattr(get_settings, '_cache', None)\n"
                "    if c is None: Settings(None).save('host.yaml')\n"
                "    return c\n")
            sys.path.insert(0, d)
            sys.modules.pop("settings", None)  # never reuse a settings module an earlier test imported
            try:
                import settings
                ap_gen.use_default_settings()
                self.assertIsNone(settings.get_settings().location)
                self.assertTrue(settings.skip_autosave)
            finally:
                sys.path.remove(d)
                sys.modules.pop("settings", None)


if __name__ == "__main__":
    unittest.main()
