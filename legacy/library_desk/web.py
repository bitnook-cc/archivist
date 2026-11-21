import hmac
import json
import os
import secrets
import shutil
import sqlite3
import tempfile
from pathlib import Path
from string import Formatter
from urllib.parse import urlencode

from fastapi import Depends, FastAPI, Request
from fastapi.responses import FileResponse, HTMLResponse, RedirectResponse
from fastapi.staticfiles import StaticFiles
from fastapi.templating import Jinja2Templates
from starlette.middleware.trustedhost import TrustedHostMiddleware

from . import inbox
from .catalog import (FORMATS, PRESETS, READING, LibraryError, assign, component, create, database, info,
                      online_only, register, registered_root, registry, safe_path, signature, uid)
from .quality import inspect_pdf
from .scan import linked, rescan

PACKAGE = Path(__file__).parent
templates = Jinja2Templates(directory=PACKAGE / "templates")
secret = secrets.token_urlsafe(32)


async def validate_form(request: Request):
    if request.method != "POST":
        yield
        return
    async with request.form() as data:
        if not hmac.compare_digest(str(data.get("token", "")), secret):
            raise LibraryError("This form expired. Reload the page and try again.")
        yield


app = FastAPI(docs_url=None, redoc_url=None, openapi_url=None, dependencies=[Depends(validate_form)])
app.add_middleware(TrustedHostMiddleware, allowed_hosts=["127.0.0.1", "localhost", "[::1]"])
app.mount("/static", StaticFiles(directory=PACKAGE / "static"), name="static")


def page(request, template, *, lib=None, http_status=200, **values):
    return templates.TemplateResponse(request=request, name=template + ".html", status_code=http_status,
        context=dict(lib=lib, base=f"/libraries/{lib['id']}" if lib else "", token=secret,
                     reading=READING, notice=request.query_params.get("notice"), **values))


def go(url, message=None):
    return RedirectResponse(url + ("?" + urlencode({"notice": message}) if message else ""), status_code=303)


@app.exception_handler(LibraryError)
@app.exception_handler(OSError)
@app.exception_handler(sqlite3.Error)
async def error_page(request, error):
    return page(request, "error", message=str(error), http_status=400)


def edition_list(db):
    return db.execute("SELECT id,title,volume,reading FROM editions ORDER BY title COLLATE NOCASE,volume").fetchall()


@app.get("/health")
def health():
    return {"app": "library-desk"}


@app.get("/", response_class=HTMLResponse)
def desk(request: Request):
    cards = []
    with registry() as db:
        roots = db.execute("SELECT * FROM roots ORDER BY path").fetchall()
    for row in roots:
        root = Path(row["path"])
        try:
            with database(root) as db:
                entry = info(db)
                if entry["id"] != row["id"]:
                    raise LibraryError("Reopen this root.")
                count = db.execute("SELECT count(*) FROM editions").fetchone()[0]
                cards.append(dict(**entry, root=root, count=count, available=True))
        except (OSError, sqlite3.Error, LibraryError):
            cards.append(dict(id=row["id"], name=root.name, root=root, available=False))
    return page(request, "desk", cards=cards, presets=PRESETS, active="desk")


@app.post("/libraries")
async def add_library(request: Request):
    form = await request.form()
    location = Path(str(form.get("root", "")).strip()).expanduser()
    if not location.is_absolute() or not location.is_dir():
        raise LibraryError("Enter the full path to an existing library folder on this computer.")
    root = location.resolve()
    if form.get("action") == "create":
        create(root, form.get("name", ""), form.get("preset", ""), form.get("custom_kind", "") if form.get("preset") == "Custom" else "")
    key = register(root)
    if form.get("action") == "create":
        with database(root) as db:
            rescan(db, root)
    return go(f"/libraries/{key}")


@app.post("/libraries/{key}/forget")
def forget(key: str):
    with registry() as db:
        db.execute("DELETE FROM roots WHERE id=?", (key,))
    return go("/", "Removed from this desk.")


@app.get("/libraries/{key}", response_class=HTMLResponse)
def library(request: Request, key: str, q: str = "", status: str = "", tag: str = ""):
    root = registered_root(key)
    with database(root) as db:
        lib = info(db)
        rows = db.execute("""SELECT e.*, (SELECT count(*) FROM files WHERE edition_id=e.id) AS copies,
            (SELECT count(*) FROM files WHERE edition_id=e.id AND missing=0) AS available,
            (SELECT group_concat(name, ' · ') FROM (SELECT t.name FROM edition_tags a JOIN tags t
            ON t.id=a.tag_id WHERE a.edition_id=e.id ORDER BY t.type_id,a.position)) AS tag_names
            FROM editions e WHERE (?='' OR e.reading=?) AND (?='' OR EXISTS(SELECT 1 FROM edition_tags
            WHERE edition_id=e.id AND tag_id=?)) AND (instr(lower(e.title),lower(?)) OR EXISTS(
            SELECT 1 FROM edition_tags a JOIN tags t ON t.id=a.tag_id WHERE a.edition_id=e.id
            AND instr(lower(t.name),lower(?)))) ORDER BY e.title COLLATE NOCASE""",
                          (status, status, tag, tag, q, q)).fetchall()
        tags = db.execute("SELECT t.id,t.name,k.label FROM tags t JOIN tag_types k ON k.id=t.type_id ORDER BY k.label,t.name").fetchall()
        return page(request, "library", lib=lib, rows=rows, tags=tags, q=q, status=status, tag=tag, active="catalog")


@app.post("/libraries/{key}/rescan")
def scan(key: str):
    root = registered_root(key)
    with database(root) as db:
        changes = rescan(db, root)
    return go(f"/libraries/{key}", "Scan complete. {added} added, {reconnected} reconnected, {missing} missing.".format(**changes))


@app.get("/libraries/{key}/editions/{edition}")
def edition(request: Request, key: str, edition: int):
    root = registered_root(key)
    with database(root) as db:
        item = db.execute("SELECT * FROM editions WHERE id=?", (edition,)).fetchone()
        if not item:
            raise LibraryError("Edition not found.")
        files = [dict(r) for r in db.execute("SELECT * FROM files WHERE edition_id=? ORDER BY preferred DESC,id", (edition,))]
        for file in files:
            path = safe_path(root, file["path"])
            file["missing"] = not path.is_file()
            file["online_only"] = not file["missing"] and online_only(path)
        tags = db.execute("""SELECT t.name,k.label,k.id FROM edition_tags a JOIN tags t ON t.id=a.tag_id
                              JOIN tag_types k ON k.id=t.type_id WHERE a.edition_id=? ORDER BY k.label,a.position""",
                          (edition,)).fetchall()
        types = db.execute("SELECT * FROM tag_types ORDER BY rowid").fetchall()
        return page(request, "edition", lib=info(db), item=item, files=files, tags=tags, types=types, active="catalog")


@app.post("/libraries/{key}/editions/{edition}")
async def update_edition(request: Request, key: str, edition: int):
    form = await request.form()
    root = registered_root(key)
    with database(root) as db:
        state = form.get("reading")
        if state not in READING:
            raise LibraryError("Choose a reading status.")
        db.execute("UPDATE editions SET reading=? WHERE id=?", (state, edition))
        if not db.execute("SELECT 1 FROM editions WHERE id=?", (edition,)).fetchone():
            raise LibraryError("Edition not found.")
        for type_row in db.execute("SELECT id FROM tag_types").fetchall():
            type_id = type_row[0]
            if "tag_" + type_id in form:
                db.execute("DELETE FROM edition_tags WHERE edition_id=? AND tag_id IN (SELECT id FROM tags WHERE type_id=?)",
                           (edition, type_id))
                values = (v.strip() for v in form["tag_" + type_id].splitlines())
                for index, value in enumerate(v for v in values if v):
                    assign(db, edition, type_id, value, index)
        if form.get("preferred"):
            file = db.execute("SELECT id FROM files WHERE edition_id=? AND id=?", (edition, form["preferred"])).fetchone()
            if not file:
                raise LibraryError("Choose a file attached to this edition.")
            db.execute("UPDATE files SET preferred=0 WHERE edition_id=?", (edition,))
            db.execute("UPDATE files SET preferred=1 WHERE id=?", (file[0],))
    return go(f"/libraries/{key}/editions/{edition}", "Edition updated.")


@app.get("/libraries/{key}/files/{file_id}")
def open_document(key: str, file_id: int):
    root = registered_root(key)
    with database(root) as db:
        row = db.execute("SELECT path FROM files WHERE id=?", (file_id,)).fetchone()
        if not row:
            raise LibraryError("Unknown file.")
        path = safe_path(root, row["path"])
        if not path.is_file():
            raise LibraryError("This file is missing. Rescan to look for its new location.")
        return FileResponse(path, filename=path.name, content_disposition_type="inline",
                            headers={"X-Content-Type-Options": "nosniff"})


@app.get("/libraries/{key}/inbox")
def queue(request: Request, key: str):
    root = registered_root(key)
    with database(root) as db:
        lib = info(db)
        folder = safe_path(root, lib["settings"]["inbox"])
        with os.scandir(folder) as entries:
            names = sorted((e.name for e in entries if not linked(e) and e.is_file() and Path(e.name).suffix.lower() in FORMATS),
                           key=str.casefold)
        docs = [(name, inbox.side_path(root, folder / name).is_file()) for name in names]
    return page(request, "inbox", lib=lib, docs=docs, folder=folder, active="inbox")


@app.post("/libraries/{key}/inbox/add")
async def add_to_inbox(request: Request, key: str):
    form = await request.form()
    root = registered_root(key)
    with database(root) as db:
        db.execute("BEGIN IMMEDIATE")
        settings = info(db)["settings"]
        document = form.get("document")
        if not getattr(document, "filename", ""):
            raise LibraryError("Select a document first.")
        dest = inbox.inbox_file(root, settings, component(document.filename))
        uploads = [(document, dest)]
        sidecar = form.get("sidecar")
        if getattr(sidecar, "filename", ""):
            side = inbox.side_path(root, dest)
            if sidecar.filename != side.name:
                raise LibraryError("Name the sidecar after the document, including its extension, followed by .metadata.json.")
            if side.exists():
                raise LibraryError("The Inbox already contains that metadata sidecar.")
            uploads.insert(0, (sidecar, side))
        if dest.exists():
            raise LibraryError("A document with this name is already in the Inbox.")
        published = []
        temporary = []
        try:
            for upload, path in uploads:
                with tempfile.NamedTemporaryFile(prefix=".upload-", dir=dest.parent, delete=False) as stream:
                    staging = Path(stream.name)
                    temporary.append(staging)
                    shutil.copyfileobj(upload.file, stream)
                expected = signature(staging)
                inbox.transfer(root, staging.relative_to(root).as_posix(), path.relative_to(root).as_posix(), expected)
                published.append((path, expected))
        except Exception:
            for path, expected in published:
                if path.exists() and signature(path) == expected:
                    path.unlink()
            raise
        finally:
            for path in temporary:
                path.unlink(missing_ok=True)
    return go(f"/libraries/{key}/review?" + urlencode({"name": dest.name}))


@app.get("/libraries/{key}/review")
def review(request: Request, key: str, name: str):
    root = registered_root(key)
    with database(root) as db:
        item = inbox.suggestions(db, root, name)
        types = db.execute("SELECT * FROM tag_types ORDER BY rowid").fetchall()
        tags = db.execute("SELECT * FROM tags ORDER BY name").fetchall()
        editions = edition_list(db)
        matches = [r for r in editions if r["title"].casefold() == item["title"].casefold()
                   and str(r["volume"]).lstrip("0") == item["volume"].lstrip("0")]
        return page(request, "review", lib=info(db), item=item, types=types, tags=tags, editions=editions,
                    matches=matches, active="inbox")


@app.post("/libraries/{key}/preview")
@app.post("/libraries/{key}/file")
async def file_document(request: Request, key: str):
    root = registered_root(key)
    form = await request.form()
    with database(root) as db:
        types = [r[0] for r in db.execute("SELECT id FROM tag_types")]
        values = {k: str(form.get("tag_" + k, "")).splitlines() for k in types}
        selection = form.get("attach") or None
        if selection and not str(selection).isdigit():
            raise LibraryError("Choose an edition from the catalog.")
        proposal = inbox.preview(db, root, form["name"], form.get("title", ""), values,
                                 form.get("volume", ""), int(selection) if selection else None, form.get("filename", ""))
        digest = inbox.token(proposal)
        if request.url.path.endswith("/file"):
            if form.get("confirm") != digest:
                raise LibraryError("The preview changed. Review the destination again.")
            inbox.begin(db, root, proposal)
            return go(f"/libraries/{key}/inbox", "Filed " + proposal["destination"])
        proposed_tags = []
        if not proposal["attach"]:
            for key_id, names in proposal["tags"].items():
                label = db.execute("SELECT label FROM tag_types WHERE id=?", (key_id,)).fetchone()[0]
                for value in names:
                    exists = db.execute("SELECT 1 FROM tags WHERE type_id=? AND name=? COLLATE NOCASE", (key_id, value)).fetchone()
                    proposed_tags.append((label, value, not exists))
        return page(request, "preview", lib=info(db), proposal=proposal, confirm=digest, active="inbox", proposed_tags=proposed_tags,
                    fields={k: v for k,v in form.items() if k not in ("token","confirm")})


@app.post("/libraries/{key}/compare")
async def compare(request: Request, key: str):
    form = await request.form()
    root = registered_root(key)
    with database(root) as db:
        lib = info(db)
        source = inbox.inbox_file(root, lib["settings"], form["name"])
        rows = db.execute("SELECT path FROM files WHERE edition_id=? AND missing=0", (form.get("attach"),)).fetchall()
        if not rows:
            raise LibraryError("Choose an existing edition with a file to compare.")
        files = [source] + [safe_path(root, row["path"]) for row in rows]
        results = [inspect_pdf(path) for path in files]
    return page(request, "compare", lib=lib, results=results, name=source.name, active="inbox")


@app.get("/libraries/{key}/history")
def history(request: Request, key: str):
    with database(registered_root(key)) as db:
        rows = db.execute("SELECT * FROM moves ORDER BY id DESC").fetchall()
        return page(request, "history", lib=info(db), rows=rows, active="history")


@app.post("/libraries/{key}/history/{job}/{action}")
def change_move(key: str, job: int, action: str):
    root = registered_root(key)
    with database(root) as db:
        if action == "undo":
            inbox.undo(db, root, job)
        elif action == "resume":
            inbox.finish(db, root, job)
        elif action == "cancel":
            inbox.cancel_pending(db, root, job)
        else:
            raise LibraryError("Unknown history action.")
    return go(f"/libraries/{key}/history", "History updated.")


@app.get("/libraries/{key}/settings")
def settings(request: Request, key: str):
    root = registered_root(key)
    with database(root) as db:
        types = db.execute("SELECT * FROM tag_types ORDER BY rowid").fetchall()
        lib = info(db)
        return page(request, "settings", lib=lib, types=types, root=root, active="settings")


@app.get("/libraries/{key}/vocabulary")
def vocabulary(key: str):
    with database(registered_root(key)) as db:
        lib = info(db)
        types = [dict(row) for row in db.execute("SELECT * FROM tag_types ORDER BY rowid")]
        tags = [dict(row) for row in db.execute("SELECT * FROM tags ORDER BY type_id,name")]
        return {"library_id": key, "library_type": lib["kind"], "sidecar_schema_version": 1,
                "hierarchy": lib["settings"]["hierarchy"], "tag_types": types, "tags": tags}


@app.post("/libraries/{key}/settings")
async def save_settings(request: Request, key: str):
    form = await request.form()
    root = registered_root(key)
    with database(root) as db:
        lib = info(db)
        if form.get("action") == "add":
            label = form.get("label", "").strip()
            if not label or len(label) > 100:
                raise LibraryError("Supply a tag type name of up to 100 characters.")
            db.execute("INSERT INTO tag_types VALUES(?,?)", (uid(), label))
        else:
            levels = []
            for spec in str(form.get("hierarchy", "")).splitlines():
                value = spec.strip()
                if not value:
                    continue
                required = value.endswith("*")
                key_id = value.removesuffix("*").strip()
                if not db.execute("SELECT 1 FROM tag_types WHERE id=?", (key_id,)).fetchone() or any(l["type"] == key_id for l in levels):
                    raise LibraryError("Each hierarchy level needs a distinct tag type ID from this library.")
                levels.append({"type": key_id, "required": required})
            pattern = str(form.get("filename", "")).strip()
            try:
                fields = list(Formatter().parse(pattern))
            except ValueError:
                raise LibraryError("The filename pattern contains unmatched braces.")
            if not pattern or not any(field for _, field, _, _ in fields) or any(
                    field is not None and (field not in ("title","volume","original") or spec or conversion)
                    for _,field,spec,conversion in fields):
                raise LibraryError("Use {title}, {volume}, or {original} in the filename pattern.")
            settings = dict(lib["settings"], hierarchy=levels, filename=pattern)
            db.execute("UPDATE library SET settings=?", (json.dumps(settings),))
    return go(f"/libraries/{key}/settings", "Library settings saved.")
