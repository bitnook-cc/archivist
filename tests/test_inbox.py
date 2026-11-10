import json
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

from library_desk import inbox
from library_desk.catalog import LibraryError, create, database


class InboxTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name).resolve()
        create(self.root, "Comics", "Comics")
        self.source = self.root / "Inbox" / "issue.pdf"
        self.source.write_bytes(b"example comic")
        self.side = self.source.with_name("issue.pdf.metadata.json")
        self.side.write_text(json.dumps({"schema_version": 1, "title": "Saga", "volume": 1,
                                        "tags": [{"type": "publisher", "name": "Image Comics"}]}), "utf8")

    def plan(self, db):
        item = inbox.suggestions(db, self.root, self.source.name)
        return inbox.preview(db, self.root, item["name"], item["title"], item["tags"], item["volume"])

    def test_import_and_undo_restore_document_and_sidecar(self):
        raw = self.side.read_text()
        with database(self.root) as db:
            payload = self.plan(db)
            self.assertEqual(payload["destination"], "Image Comics/Saga - Vol 01.pdf")
            self.assertEqual(inbox.begin(db, self.root, payload), "filed")
        self.assertFalse(self.source.exists())
        self.assertFalse(self.side.exists())
        with database(self.root) as db:
            self.assertEqual(inbox.undo(db, self.root, 1), "undone")
            self.assertEqual(db.execute("SELECT count(*) FROM editions").fetchone()[0], 0)
        self.assertEqual(self.source.read_bytes(), b"example comic")
        self.assertEqual(self.side.read_text(), raw)

    def test_resume_after_file_move_and_before_database_commit(self):
        with self.assertRaises(OSError):
            with database(self.root) as db:
                with patch("library_desk.inbox.assign", side_effect=OSError("interrupted")):
                    inbox.begin(db, self.root, self.plan(db))
        with database(self.root) as db:
            self.assertEqual(inbox.finish(db, self.root, 1), "filed")
        with database(self.root) as db:
            self.assertEqual(inbox.finish(db, self.root, 1), "filed")
            self.assertEqual(db.execute("SELECT count(*) FROM files").fetchone()[0], 1)

    def test_occupied_destination_and_unsafe_folder(self):
        with database(self.root) as db:
            for publisher in ("..", "Inbox"):
                with self.assertRaises(LibraryError):
                    inbox.preview(db, self.root, self.source.name, "Saga", {"publisher": [publisher]})
            plan = self.plan(db)
            dest = self.root / plan["destination"]
            dest.parent.mkdir()
            dest.write_bytes(b"existing copy")
            with self.assertRaises(LibraryError):
                self.plan(db)
            self.assertEqual(dest.read_bytes(), b"existing copy")
