import hashlib
import json
import os
import re
from pathlib import Path

from .catalog import DB_NAME, FORMATS, LibraryError, assign, component, info, safe_path, short_title, signature

SIDECAR = ".metadata.json"


def inbox_file(root, settings, name):
    if Path(name).name != name or Path(name).suffix.lower() not in FORMATS:
        raise LibraryError("Choose a document in this library's Inbox.")
    return safe_path(root, settings["inbox"] + "/" + name)


def side_path(root, source):
    return safe_path(root, source.relative_to(root).as_posix() + SIDECAR)


def parse_sidecar(root, source):
    path = side_path(root, source)
    if not path.exists():
        return None, {}
    if path.stat().st_size > 256_000:
        raise LibraryError("The metadata sidecar is too large.")
    raw = path.read_text("utf-8-sig")
    try:
        data = json.loads(raw)
    except ValueError:
        raise LibraryError("The metadata sidecar contains invalid JSON.")
    if not isinstance(data, dict) or data.get("schema_version", 1) != 1:
        raise LibraryError("The metadata sidecar needs a supported schema version.")
    return raw, data


def suggestions(db, root, name):
    settings = info(db)["settings"]
    source = inbox_file(root, settings, name)
    if not source.is_file():
        raise LibraryError("The inbox document is missing.")
    raw, data = parse_sidecar(root, source)
    types = {r["id"]: r["label"] for r in db.execute("SELECT * FROM tag_types")}
    tags = {t: [] for t in types}
    evidence = []
    if not isinstance(data.get("tags", []), list):
        raise LibraryError("Sidecar tags must be a list.")
    for spec in data.get("tags", []):
        if not isinstance(spec, dict) or spec.get("type") not in types:
            raise LibraryError("A sidecar tag has an unknown type. Check the library's tag settings.")
        value = spec.get("name")
        if "id" in spec:
            row = db.execute("SELECT name FROM tags WHERE type_id=? AND id=?", (spec["type"], spec["id"])).fetchone()
            if not row:
                raise LibraryError("A tag ID in the sidecar does not belong to this library and type.")
            value = row["name"]
        if not isinstance(value, str) or not value.strip():
            raise LibraryError("Each sidecar tag needs an existing ID or a proposed name.")
        tags[spec["type"]].append(value.strip())
        if spec.get("evidence"):
            evidence.append(f"{types[spec['type']]} · {spec['evidence']}")
    volume = str(data.get("volume", ""))
    title = data.get("title", short_title(name))
    if raw is None and "series" in types:
        match = re.fullmatch(r"(.+?)[\s._-]+vol(?:ume)?[\s._-]*(\d+)", Path(name).stem, re.I)
        if match:
            normalize = lambda s: "".join(c for c in s.casefold() if c.isalnum())
            candidates = [r for r in db.execute("SELECT * FROM tags WHERE type_id='series'")
                          if normalize(r["name"]) == normalize(match[1])]
            if len(candidates) == 1:
                series = candidates[0]
                title, volume = series["name"], match[2]
                tags["series"] = [title]
                publishers = db.execute("""SELECT DISTINCT t.name FROM edition_tags s
                    JOIN edition_tags p ON s.edition_id=p.edition_id JOIN tags t ON t.id=p.tag_id
                    WHERE s.tag_id=? AND t.type_id='publisher'""", (series["id"],)).fetchall()
                if len(publishers) == 1:
                    tags["publisher"] = [publishers[0][0]]
    if not isinstance(title, str) or not title.strip():
        raise LibraryError("Supply a title for this edition.")
    return dict(name=name, title=title, volume=volume, tags=tags,
                evidence=evidence, raw=raw, sha256=data.get("sha256"), signature=signature(source))


def validate_target(root, source, destination, inbox):
    dest = safe_path(root, destination)
    if dest.is_relative_to(root / inbox) or dest == source or dest.exists():
        raise LibraryError("The destination is occupied or inside the Inbox. Choose another filename.")
    for parent in dest.parents:
        if parent == root:
            break
        if (parent / DB_NAME).exists():
            raise LibraryError("The destination belongs to a different library.")
    return dest


def preview(db, root, name, title, tags, volume="", attach=None, filename=""):
    entry = suggestions(db, root, name)
    library = info(db)
    settings = library["settings"]
    source = inbox_file(root, settings, name)
    folders = []
    title = title.strip()
    if not title or len(title) > 300:
        raise LibraryError("Supply a title of up to 300 characters.")
    clean = {}
    for type_id in entry["tags"]:
        values = [v.strip() for v in tags.get(type_id, []) if v.strip()]
        if any(len(v) > 200 for v in values):
            raise LibraryError("A tag name is too long.")
        clean[type_id] = list(dict.fromkeys(values))
    if attach:
        existing = db.execute("SELECT title FROM editions WHERE id=?", (attach,)).fetchone()
        file = db.execute("SELECT path FROM files WHERE edition_id=? ORDER BY preferred DESC,id LIMIT 1",
                          (attach,)).fetchone()
        if not existing or not file:
            raise LibraryError("Choose an existing edition to attach this file to.")
        title = existing["title"]
        folders = list(Path(file["path"]).parts[:-1])
        stem = Path(file["path"]).stem
    else:
        for level in settings["hierarchy"]:
            values = clean[level["type"]]
            if values:
                folders.append(component(values[0]))
            elif level["required"]:
                raise LibraryError(f"Supply the required filing tag: {level['type']}.")
        label = title
        if volume.strip() and "{volume}" not in settings["filename"]:
            number = volume.strip()
            label += " - Vol " + (number.zfill(2) if number.isdigit() else number)
        stem = settings["filename"].format(title=label, volume=volume.strip(), original=source.stem)
    leaf = component((filename.strip() or stem) + source.suffix.lower())
    destination = "/".join([*folders, leaf])
    validate_target(root, source, destination, settings["inbox"])
    if db.execute("SELECT 1 FROM files WHERE path=?", (destination,)).fetchone():
        raise LibraryError("The catalog already reserves that path. Choose a different filename.")
    payload = dict(title=title, volume=volume.strip(), tags=clean, attach=attach, raw=entry["raw"], signature=entry["signature"],
                   sha256=entry["sha256"], source=source.relative_to(root).as_posix(), destination=destination)
    return payload


def token(payload):
    return hashlib.sha256(json.dumps(payload, sort_keys=True, ensure_ascii=False).encode()).hexdigest()


def transfer(root, previous, target, expected):
    source, dest = safe_path(root, previous), safe_path(root, target)
    dest.parent.mkdir(parents=True, exist_ok=True)
    if source.exists():
        if signature(source) != expected:
            raise LibraryError("The source changed. Review it again before filing.")
        if dest.exists():
            # POSIX may have stopped between creating the target link and removing the source.
            if os.name != "nt" and source.samefile(dest):
                source.unlink()
            else:
                raise LibraryError("Another document already occupies the destination.")
        elif os.name == "nt":
            os.rename(source, dest)  # Windows refuses to overwrite an existing destination.
        else:
            os.link(source, dest)  # Exclusive, same-volume publication.
            source.unlink()
    if not dest.is_file() or signature(dest) != expected:
        raise LibraryError("The expected document could not be verified at its destination.")


def begin(db, root, payload):
    if payload["sha256"]:
        source = safe_path(root, payload["source"])
        with source.open("rb") as stream:
            if hashlib.file_digest(stream, "sha256").hexdigest() != payload["sha256"]:
                raise LibraryError("The document does not match the fingerprint in its sidecar.")
    db.execute("BEGIN IMMEDIATE")
    if db.execute("SELECT 1 FROM moves WHERE state IN ('filing','undoing')").fetchone():
        raise LibraryError("Resume the unfinished move in History first.")
    source = safe_path(root, payload["source"])
    validate_target(root, source, payload["destination"], info(db)["settings"]["inbox"])
    if signature(source) != payload["signature"] or parse_sidecar(root, source)[0] != payload["raw"]:
        raise LibraryError("The document or its metadata changed. Preview the import again.")
    if db.execute("SELECT 1 FROM files WHERE path=?", (payload["destination"],)).fetchone():
        raise LibraryError("The catalog now reserves this destination.")
    job = db.execute("INSERT INTO moves(source,destination,payload,state) VALUES(?,?,?,'filing')",
                     (payload["source"], payload["destination"], json.dumps(payload))).lastrowid
    db.commit()  # Persist intent before changing either path.
    return finish(db, root, job)


def finish(db, root, job):
    db.execute("BEGIN IMMEDIATE")
    move = db.execute("SELECT * FROM moves WHERE id=?", (job,)).fetchone()
    if not move:
        raise LibraryError("Move not found.")
    data = json.loads(move["payload"])
    state = move["state"]
    if state not in ("filing", "undoing"):
        return state
    src = safe_path(root, move["source"])
    side = side_path(root, src)
    if state == "filing":
        transfer(root, move["source"], move["destination"], data["signature"])
        edition = data["attach"]
        if not edition:
            edition = db.execute("INSERT INTO editions(title,volume) VALUES(?,?)", (data["title"], data.get("volume",""))).lastrowid
            for type_id, values in data["tags"].items():
                for order, value in enumerate(values):
                    assign(db, edition, type_id, value, order)
        file_id = db.execute("""INSERT INTO files(edition_id,path,preferred,size,mtime,device,inode)
                      VALUES(:edition,:path,:preferred,:size,:mtime,:device,:inode)""",
                             {**data["signature"], "edition": edition, "path": move["destination"],
                              "preferred": int(not data["attach"])}).lastrowid
        if data["raw"] is not None and side.exists() and side.read_text("utf-8-sig") == data["raw"]:
            side.unlink()
        db.execute("UPDATE moves SET state='filed',file_id=? WHERE id=?", (file_id, job))
        return "filed"
    transfer(root, move["destination"], move["source"], data["signature"])
    if data["raw"] is not None:
        if not side.exists():
            with side.open("x", encoding="utf8") as stream:
                stream.write(data["raw"])
        elif side.read_text("utf-8-sig") != data["raw"]:
            raise LibraryError("Another sidecar occupies the original inbox path.")
    file = db.execute("SELECT edition_id,preferred FROM files WHERE id=?", (move["file_id"],)).fetchone()
    db.execute("DELETE FROM files WHERE id=?", (move["file_id"],))
    if file:
        others = db.execute("SELECT id FROM files WHERE edition_id=? ORDER BY missing,id", (file["edition_id"],)).fetchall()
        if others and file["preferred"]:
            db.execute("UPDATE files SET preferred=1 WHERE id=?", (others[0][0],))
        elif not others:
            db.execute("DELETE FROM editions WHERE id=?", (file["edition_id"],))
    db.execute("UPDATE moves SET state='undone' WHERE id=?", (job,))
    return "undone"


def undo(db, root, job):
    db.execute("BEGIN IMMEDIATE")
    move = db.execute("SELECT * FROM moves WHERE id=? AND state='filed'", (job,)).fetchone()
    if not move or db.execute("SELECT 1 FROM moves WHERE state IN ('filing','undoing')").fetchone():
        raise LibraryError("Choose a completed move after finishing any pending moves.")
    src, dest = safe_path(root, move["source"]), safe_path(root, move["destination"])
    data = json.loads(move["payload"])
    if src.exists() or not dest.is_file() or signature(dest) != data["signature"]:
        raise LibraryError("The original path is occupied or the filed document has changed.")
    if data["raw"] is not None and side_path(root, src).exists():
        raise LibraryError("The original sidecar path is occupied.")
    db.execute("UPDATE moves SET state='undoing' WHERE id=?", (job,))
    db.commit()
    return finish(db, root, job)


def cancel_pending(db, root, job):
    db.execute("BEGIN IMMEDIATE")
    move = db.execute("SELECT * FROM moves WHERE id=?", (job,)).fetchone()
    if not move or move["state"] not in ("filing", "undoing"):
        raise LibraryError("Choose a pending move.")
    forward = move["state"] == "filing"
    original = safe_path(root, move["source"] if forward else move["destination"])
    target = safe_path(root, move["destination"] if forward else move["source"])
    expected = json.loads(move["payload"])["signature"]
    if not original.is_file() or (target.is_file() and signature(target) == expected):
        raise LibraryError("The document has already moved. Resume this operation instead.")
    db.execute("UPDATE moves SET state=? WHERE id=?", ("cancelled" if forward else "filed", job))
