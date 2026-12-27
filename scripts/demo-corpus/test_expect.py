"""The content check fails on each way a library can look right and be wrong.

    python3 -m unittest discover -s scripts/demo-corpus -p 'test_*.py'

A stand-in answers as sd-cli would for the expectation itself, then with one
fault at a time. No daemon or library is needed. The cases are synthetic: a real
daemon on a store it cannot open was only seen listing folders empty first, never
with either of a folder's sizes. apps/native/preview/tests/unreadable_store.rs
runs that daemon.
"""

import os
import sqlite3
import tempfile
import unittest
from pathlib import Path

import expect

CORPUS = "/corpus"
EXPECTATION = expect.load_expectation()
FOLDER = "Videos/Blender"
FILE = "ATTRIBUTION.txt"


def row(folder, name, entry):
    record, kind, *sizes = entry
    return {
        "id": record,
        "kind": kind.capitalize(),
        "size": sizes[0],
        "sd_path": {"Physical": {"path": f"{CORPUS}/{folder}/{name}"}},
    }


class Library:
    """A healthy library, as sd-cli reports it. Faults are edits to it."""

    def __init__(self):
        self.listings = {
            folder: [row(folder, name, entry) for name, entry in entries.items()]
            for folder, entries in EXPECTATION["folders"].items()
        }
        self.found = EXPECTATION["search"]["total"]
        self.sidecars = [{"kind": "thumb", "variant": "tile", "format": "webp"}]
        self.fails = None
        # Folders whose first listing is empty and later ones are not.
        self.cold = set()
        self.asked = []

    def __call__(self, *args):
        if self.fails:
            raise expect.CliError(self.fails)
        if args[:2] == ("file", "list"):
            folder = args[2][len(CORPUS) + 1 :]
            first = folder not in self.asked
            self.asked.append(folder)
            rows = [] if first and folder in self.cold else self.listings[folder]
            return {"files": rows, "total_count": len(rows), "has_more": False}
        if args[:2] == ("search", "files"):
            return {"total_found": self.found, "total_is_exact": True}
        if args[:2] == ("file", "sidecars"):
            return {"sidecars": self.sidecars}
        raise AssertionError(args)

    def row(self):
        return next(r for r in self.listings[FOLDER] if r["sd_path"]["Physical"]["path"].endswith(FILE))


class ContentTest(unittest.TestCase):
    def differences(self, library):
        return expect.content_differences(library, CORPUS, EXPECTATION)

    def assert_fails(self, library, *messages):
        out = "\n".join(self.differences(library))
        for message in messages:
            self.assertIn(message, out)

    def test_a_healthy_library_passes_and_lists_each_folder_once(self):
        library = Library()
        self.assertEqual(self.differences(library), [])
        self.assertEqual(sorted(library.asked), sorted(EXPECTATION["folders"]))

    def test_children_are_listed_before_their_parents(self):
        library = Library()
        self.differences(library)
        for folder in library.asked:
            parent = os.path.dirname(folder)
            if parent in library.asked:
                self.assertLess(library.asked.index(folder), library.asked.index(parent))

    def test_an_empty_listing(self):
        library = Library()
        library.listings[FOLDER] = []
        self.assert_fails(library, f"{FOLDER}: first listing is empty")

    def test_a_first_listing_that_would_fill_in_later(self):
        library = Library()
        library.cold.add(FOLDER)
        self.assert_fails(library, f"{FOLDER}: first listing is empty")
        self.assertEqual(library.asked.count(FOLDER), 1)

    def test_right_names_and_sizes_under_other_ids(self):
        library = Library()
        for listing in library.listings.values():
            for entry in listing:
                entry["id"] = "00000000-0000-0000-0000-000000000000"
        # A file, and a folder at its own size.
        self.assert_fails(library, f"{FILE}: record id 00000000", "Videos: Blender: record id 00000000")

    def test_folder_totals_under_other_ids(self):
        """The case above has each folder's own size; this has its total."""
        library = Library()
        for folder, entries in EXPECTATION["folders"].items():
            library.listings[folder] = [
                row(folder, name, [entry[0], entry[1], entry[-1]]) for name, entry in entries.items()
            ]
        self.assertEqual(self.differences(library), [])
        library.asked.clear()
        for listing in library.listings.values():
            for entry in listing:
                entry["id"] = "00000000-0000-0000-0000-000000000000"
        # Videos holds only folders.
        self.assert_fails(library, "Videos: Blender: record id 00000000", "Videos: Clips: record id 00000000")
        self.assertNotIn(": size ", "\n".join(self.differences(library)))

    def test_a_wrong_size(self):
        library = Library()
        library.row()["size"] += 1
        self.assert_fails(library, f"{FOLDER}: {FILE}: size")

    def test_a_folder_reports_its_own_size_or_its_total_and_nothing_else(self):
        library = Library()
        books = next(
            r for r in library.listings["Documents"] if r["sd_path"]["Physical"]["path"].endswith("/Books")
        )
        own, total = EXPECTATION["folders"]["Documents"]["Books"][2:]
        books["size"] = total
        self.assertEqual(self.differences(library), [])
        books["size"] = total - 1
        library.asked.clear()
        self.assert_fails(library, f"Books: size {total - 1}, expected {own} or {total}")

    def test_a_missing_and_an_unexpected_entry(self):
        library = Library()
        library.row()["sd_path"]["Physical"]["path"] += ".bak"
        self.assert_fails(library, "1 missing", "1 unexpected")

    def test_a_short_search(self):
        library = Library()
        library.found = 5
        self.assert_fails(library, "search 'sqlite': 5 results")

    def test_a_missing_thumbnail(self):
        library = Library()
        library.sidecars = []
        self.assert_fails(library, "thumbnail missing")

    def test_a_daemon_that_does_not_answer(self):
        library = Library()
        library.fails = "store schema version 9 is newer"
        self.assert_fails(library, "listing failed: store schema version 9 is newer")


class ReadyTest(unittest.TestCase):
    def test_times_out_on_a_source_elsewhere_without_reading_a_folder(self):
        asked = []

        def sd(*args):
            asked.append(args)
            if args == ("status",):
                return {}
            return [{"name": "Demo Home", "root": "/elsewhere", "attached": False, "status": "idle"}]

        self.assertIn("did not show a source", expect.wait_ready(sd, CORPUS, seconds=0))
        self.assertEqual(asked, [("status",), ("sources", "list")])


class SchemaTest(unittest.TestCase):
    def store(self, directory, name, version):
        connection = sqlite3.connect(directory / name)
        connection.execute(f"PRAGMA user_version = {version}")
        connection.commit()
        connection.close()

    def differences(self, build, store, backup=None):
        with tempfile.TemporaryDirectory() as root:
            source = Path(root) / "sources" / "a"
            source.mkdir(parents=True)
            self.store(source, "data.db", store)
            if backup is not None:
                self.store(source, f"data.pre-schema-{build}.db", backup)
            return "\n".join(expect.schema_differences(root, build, 8))

    def test_the_frozen_schema_needs_no_backup(self):
        self.assertEqual(self.differences(8, store=8), "")

    def test_an_upgrade_with_a_schema_8_backup_passes(self):
        self.assertEqual(self.differences(10, store=10, backup=8), "")

    def test_a_store_left_behind(self):
        self.assertIn("user_version 8, expected the build's 9", self.differences(9, store=8, backup=8))

    def test_an_upgrade_without_a_backup(self):
        self.assertIn("no backup", self.differences(9, store=9))

    def test_a_backup_of_the_wrong_schema(self):
        self.assertIn("user_version 9, expected 8", self.differences(9, store=9, backup=9))


if __name__ == "__main__":
    unittest.main()
