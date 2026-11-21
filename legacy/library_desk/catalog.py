import json
import os
import re
import sqlite3
import stat
import uuid
from contextlib import closing, contextmanager
from pathlib import Path, PurePosixPath, PureWindowsPath

DB_NAME = "library.sqlite3"
FORMATS = {".pdf", ".epub", ".cbz", ".cbr", ".zip", ".mobi"}
READING = ("Unmarked", "Unread", "Reading", "Read")
PRESETS = {
    "Comics": ([("publisher", "Publisher"), ("series", "Series")], ["publisher", "series"]),
    "TTRPGs": ([("system", "Game system"), ("edition", "Edition"), ("book_type", "Book type")],
               ["system", "edition"]),
    "Custom": ([], []),
}


class LibraryError(ValueError):
    pass


def uid():
    return uuid.uuid4().hex


def safe_path(root, relative):
    parts = PurePosixPath(relative)
    if (not relative or parts.is_absolute() or PureWindowsPath(relative).drive
            or "\\" in relative or ".." in parts.parts or not parts.parts):
        raise LibraryError("Choose a relative path inside the library.")
    result = root.joinpath(*parts.parts)
    if not result.resolve().is_relative_to(root.resolve()) or result.resolve() != result:
        raise LibraryError("Linked paths outside the catalog's folder structure are unsupported.")
    return result


def component(value):
    value = value.strip()
    if (not value or value in {".", ".."} or re.search(r'[<>:"/\\|?*\x00-\x1f]', value)
            or value.endswith((".", " ")) or PureWindowsPath(value).is_reserved()
            or value.startswith(".") or len(value) > 160):
        raise LibraryError(f"Choose a portable file or folder name for {value!r}.")
    return value


@contextmanager
def database(root):
    path = safe_path(root, DB_NAME)
    if not path.is_file():
        raise LibraryError("This folder does not contain a library catalog.")
    with closing(sqlite3.connect(path.as_uri() + "?mode=rw", uri=True, timeout=10)) as db:
        db.row_factory = sqlite3.Row
        db.execute("PRAGMA foreign_keys=ON")
        version = db.execute("PRAGMA user_version").fetchone()[0]
        if version == 1:
            db.execute("BEGIN IMMEDIATE")
            if db.execute("PRAGMA user_version").fetchone()[0] == 1:
                db.execute("ALTER TABLE editions ADD COLUMN volume TEXT NOT NULL DEFAULT ''")
                db.execute("PRAGMA user_version=2")
            db.commit()
        elif version != 2:
            raise LibraryError("This library uses an unsupported catalog version.")
        with db:
            yield db


def info(db):
    row = dict(db.execute("SELECT * FROM library").fetchone())
    row["settings"] = json.loads(row["settings"])
    return row


def create(root, name, preset, custom_kind=""):
    if preset not in PRESETS or not name.strip() or (preset == "Custom" and not custom_kind.strip()):
        raise LibraryError("Supply a library name and type.")
    if not root.is_dir():
        raise LibraryError("Choose an existing folder for this library.")
    path = safe_path(root, DB_NAME)
    inbox = safe_path(root, "Inbox")
    if inbox.exists() and not inbox.is_dir():
        raise LibraryError("An existing file occupies the Inbox folder name.")
    try:
        path.touch(exist_ok=False)
    except FileExistsError:
        raise LibraryError("This folder already has a catalog. Choose Open library.")
    try:
        types, hierarchy = PRESETS[preset]
        settings = {"hierarchy": [{"type": t, "required": i == 0} for i, t in enumerate(hierarchy)],
                    "filename": "{title}", "inbox": "Inbox"}
        with closing(sqlite3.connect(path)) as db, db:
            db.executescript(Path(__file__).with_name("schema.sql").read_text("utf8"))
            db.execute("INSERT INTO library VALUES(?,?,?,?)",
                       (uid(), name.strip(), custom_kind.strip() or preset, json.dumps(settings)))
            db.executemany("INSERT INTO tag_types VALUES(?,?)", types)
            inbox.mkdir(exist_ok=True)
    except Exception:
        path.unlink(missing_ok=True)
        raise


def registry_path():
    override = os.environ.get("LIBRARY_DESK_HOME")
    home = Path(override) if override else Path.home() / ".library-desk"
    home.mkdir(parents=True, exist_ok=True)
    return home / "roots.sqlite3"


@contextmanager
def registry():
    with closing(sqlite3.connect(registry_path())) as db, db:
        db.row_factory = sqlite3.Row
        db.execute("CREATE TABLE IF NOT EXISTS roots(id TEXT PRIMARY KEY, path TEXT NOT NULL UNIQUE)")
        yield db


def register(root):
    with database(root) as db:
        key = info(db)["id"]
    with registry() as db:
        db.execute("INSERT INTO roots VALUES(?,?) ON CONFLICT(id) DO UPDATE SET path=excluded.path",
                   (key, str(root)))
    return key


def registered_root(key):
    with registry() as db:
        row = db.execute("SELECT path FROM roots WHERE id=?", (key,)).fetchone()
    if not row:
        raise LibraryError("This library is not on the desk.")
    root = Path(row["path"])
    with database(root) as db:
        if info(db)["id"] != key:
            raise LibraryError("The folder now contains a different library. Open its root again.")
    return root


def tag(db, type_id, name):
    value = name.strip()
    if not value or len(value) > 200:
        raise LibraryError("Tag names must be between 1 and 200 characters.")
    db.execute("INSERT INTO tags VALUES(?,?,?) ON CONFLICT(type_id,name COLLATE NOCASE) DO NOTHING",
               (uid(), type_id, value))
    return db.execute("SELECT id FROM tags WHERE type_id=? AND name=? COLLATE NOCASE",
                      (type_id, value)).fetchone()[0]


def assign(db, edition, type_id, name, position=0):
    db.execute("INSERT OR IGNORE INTO edition_tags VALUES(?,?,?)", (edition, tag(db, type_id, name), position))


def signature(path):
    stat = path.stat()
    return {"size": stat.st_size, "mtime": stat.st_mtime_ns,
            "device": str(stat.st_dev), "inode": str(stat.st_ino)}


def online_only(path):
    """Use placeholder attributes without opening the document."""
    metadata = path.stat()
    windows = getattr(metadata, "st_file_attributes", 0)
    dataless = getattr(stat, "SF_DATALESS", 0x40000000)
    return bool(windows & (0x1000 | 0x40000 | 0x400000) or getattr(metadata, "st_flags", 0) & dataless)


def short_title(path):
    return re.sub(r"\s+", " ", Path(path).stem.replace("_", " ")).strip() or "Untitled"
