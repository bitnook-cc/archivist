import os
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

from library_desk.catalog import create, database, info, register, registered_root
from library_desk.scan import rescan


class CatalogTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name).resolve()
        self.env = patch.dict(os.environ, {"LIBRARY_DESK_HOME": str(self.root / ".registry")})
        self.env.start()
        self.addCleanup(self.env.stop)
        create(self.root, "Comics", "Comics")

    def test_scan_preserves_read_status_and_reconnects_external_rename(self):
        old = self.root / "Image Comics" / "read" / "Little Monsters.pdf"
        old.parent.mkdir(parents=True)
        old.write_bytes(b"example")
        with database(self.root) as db:
            self.assertEqual(rescan(db, self.root)["added"], 1)
            self.assertEqual(db.execute("SELECT reading FROM editions").fetchone()[0], "Read")
            self.assertEqual(db.execute("SELECT name FROM tags").fetchone()[0], "Image Comics")
        old.rename(old.with_name("Little Monsters Vol 01.pdf"))
        with database(self.root) as db:
            self.assertEqual(rescan(db, self.root), {"added": 0, "reconnected": 1, "missing": 0})
            self.assertEqual(db.execute("SELECT count(*) FROM editions").fetchone()[0], 1)

    def test_custom_root_is_independent_and_nested_library_excluded(self):
        child = self.root / "Maps"
        child.mkdir()
        create(child, "Maps", "Custom", "Cartography")
        (child / "Atlas.pdf").touch()
        with database(child) as db:
            self.assertEqual(info(db)["kind"], "Cartography")
        self.assertEqual(registered_root(register(child)), child)
        (self.root / "Inbox" / "Awaiting review.pdf").touch()
        with database(self.root) as db:
            self.assertEqual(rescan(db, self.root)["added"], 0)
