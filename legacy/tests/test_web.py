import json
import os
import re
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

from fastapi.testclient import TestClient
from pypdf import PdfWriter
from starlette.datastructures import UploadFile

from library_desk.catalog import database
from library_desk.web import app


class WebTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name).resolve()
        env = patch.dict(os.environ, {"LIBRARY_DESK_HOME": str(self.root / ".prefs")})
        env.start()
        self.addCleanup(env.stop)
        self.client = TestClient(app, base_url="http://localhost")
        self.addCleanup(self.client.close)
        home = self.client.get("/")
        self.assertEqual(home.status_code, 200)
        self.token = re.search(r'name="token" value="([^"]+)"', home.text)[1]
        self.base = self.create_library(self.root, "Comics")

    def post(self, path, **form):
        return self.client.post(path, data=dict(token=self.token, **form))

    def create_library(self, root, kind):
        response = self.post("/libraries", action="create", root=str(root), name=root.name, preset=kind)
        self.assertEqual(response.status_code, 200, response.text)
        return response.url.path

    def confirm(self, base, form):
        preview = self.post(base + "/preview", **form)
        self.assertEqual(preview.status_code, 200, preview.text)
        confirm = re.search(r'name="confirm" value="([^"]+)"', preview.text)[1]
        response = self.post(base + "/file", confirm=confirm, **form)
        self.assertEqual(response.status_code, 200, response.text)

    def test_comic_import_search_tags_preferred_copy_and_undo(self):
        folder = self.root / "Inbox"
        pdf = folder / "issue.pdf"
        writer = PdfWriter()
        writer.add_blank_page(width=100, height=150)
        writer.write(pdf)
        pdf.with_name("issue.pdf.metadata.json").write_text(json.dumps({"title": "Little Monsters", "volume": 1,
            "tags": [{"type":"publisher","name":"Image Comics"},{"type":"series","name":"Little Monsters"}]}))
        review = self.client.get(self.base + "/review", params={"name": pdf.name})
        self.assertIn("Little Monsters", review.text)
        self.confirm(self.base, dict(name=pdf.name, title="Little Monsters", volume="1",
                    tag_publisher="Image Comics", tag_series="Little Monsters"))
        result = self.client.get(self.base, params={"q": "image comics"})
        self.assertIn("Little Monsters · Vol 1", result.text)
        self.assertIn("Files", self.client.get(self.base + "/editions/1").text)
        self.assertTrue(self.client.get(self.base + "/files/1").content.startswith(b"%PDF"))
        self.post(self.base + "/editions/1", reading="Read")
        epub = folder / "Little Monsters.epub"
        epub.write_bytes(b"alternate format")
        self.confirm(self.base, dict(name=epub.name, title="Little Monsters", attach="1"))
        self.post(self.base + "/editions/1", reading="Read", preferred="2", tag_series="Little Monsters")
        with database(self.root) as db:
            self.assertEqual(db.execute("SELECT reading FROM editions").fetchone()[0], "Read")
            self.assertEqual(db.execute("SELECT id FROM files WHERE preferred=1").fetchone()[0], 2)
        self.post(self.base + "/history/2/undo")
        self.assertTrue(epub.is_file())
        scan = folder / "littlemonsters_vol2.pdf"
        writer.write(scan)
        review = self.client.get(self.base + "/review", params={"name": scan.name})
        self.assertIn('name="volume" value="2"', review.text)
        self.assertIn("Image Comics</textarea>", review.text)
        compare = self.post(self.base + "/compare", name=scan.name, attach="1")
        self.assertIn("1 pages", compare.text)
        self.assertEqual(self.client.get(self.base + "/history").status_code, 200)

    def test_ttrpg_manual_review_validate_stale_preview_and_reopen(self):
        root = self.root / "Games"
        root.mkdir()
        base = self.create_library(root, "TTRPGs")
        file = root / "Inbox" / "Player Core.pdf"
        file.write_bytes(b"first")
        form = dict(name=file.name, title="Player Core", tag_system="Pathfinder", tag_edition="Second Edition")
        preview = self.post(base + "/preview", **form)
        self.assertIn("Pathfinder/Second Edition/Player Core.pdf", preview.text)
        confirm = re.search(r'name="confirm" value="([^"]+)"', preview.text)[1]
        file.write_bytes(b"revised")
        self.assertEqual(self.post(base + "/file", confirm=confirm, **form).status_code, 400)
        self.assertTrue(file.exists())
        self.confirm(base, form)
        self.post(base + "/settings", hierarchy="system*\nbook_type", filename="{original}")
        self.assertIn("book_type", self.client.get(base + "/settings").text)
        self.post(base + "/forget")
        reopened = self.post("/libraries", action="open", root=str(root))
        self.assertEqual(reopened.url.path, base)
        self.assertIn("Player Core", reopened.text)

    def test_posts_require_desk_form(self):
        self.assertEqual(self.client.post(self.base + "/rescan").status_code, 400)

    def test_upload_sidecar_export_and_duplicate_filename(self):
        metadata = json.dumps({"title": "An Atlas", "tags": [{"type": "publisher", "name": "New Press"}]})
        files = {"document": ("atlas.pdf", b"test"), "sidecar": ("atlas.pdf.metadata.json", metadata)}
        closed = []
        close_file = UploadFile.close

        async def record_close(upload):
            await close_file(upload)
            closed.append(upload.filename)

        with patch.object(UploadFile, "close", record_close):
            result = self.client.post(self.base + "/inbox/add", data={"token": self.token}, files=files)
        self.assertCountEqual(closed, ["atlas.pdf", "atlas.pdf.metadata.json"])
        self.assertEqual(result.status_code, 200)
        self.assertIn("An Atlas", result.text)
        collision = self.client.post(self.base + "/inbox/add", data={"token": self.token}, files=files)
        self.assertEqual(collision.status_code, 400)
        self.assertEqual((self.root / "Inbox" / "atlas.pdf").read_bytes(), b"test")
        self.confirm(self.base, dict(name="atlas.pdf", title="An Atlas", tag_publisher="New Press"))
        vocab = self.client.get(self.base + "/vocabulary").json()
        value = next(t for t in vocab["tags"] if t["name"] == "New Press")
        self.assertEqual(value["type_id"], "publisher")
        self.assertTrue(value["id"])
