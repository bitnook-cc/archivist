import os
from collections import Counter, defaultdict
from pathlib import Path

from .catalog import DB_NAME, FORMATS, LibraryError, assign, info, short_title, signature


def linked(entry):
    stat = entry.stat(follow_symlinks=False)
    return entry.is_symlink() or bool(getattr(stat, "st_reparse_tag", 0) & 0x20000000)


def inspect_tree(root, inbox):
    found = {}

    def visit(folder):
        with os.scandir(folder) as entries:
            for entry in entries:
                if entry.name.startswith(".") or linked(entry):
                    continue
                path = Path(entry.path)
                if entry.is_dir(follow_symlinks=False):
                    if path != root / inbox and not (path / DB_NAME).exists():
                        visit(path)
                elif path.suffix.lower() in FORMATS and entry.is_file(follow_symlinks=False):
                    found[path.relative_to(root).as_posix()] = signature(path)
    visit(root)
    return found


def fingerprint(record):
    return tuple(record[k] for k in ("device", "inode", "size", "mtime"))


def rescan(db, root):
    db.execute("BEGIN IMMEDIATE")
    if db.execute("SELECT 1 FROM moves WHERE state IN ('filing','undoing')").fetchone():
        raise LibraryError("Finish the pending move in History before rescanning.")
    settings = info(db)["settings"]
    seen = inspect_tree(root, settings["inbox"])
    known = {r["path"]: r for r in db.execute("SELECT * FROM files")}
    missing = defaultdict(list)
    for path in known.keys() - seen.keys():
        row = known[path]
        missing[fingerprint(row)].append(row)
        db.execute("UPDATE files SET missing=1 WHERE id=?", (row["id"],))
    counts = Counter(fingerprint(sig) for sig in seen.values())
    summary = {"added": 0, "reconnected": 0}
    for path, sig in sorted(seen.items()):
        if path in known:
            db.execute("""UPDATE files SET missing=0,size=:size,mtime=:mtime,device=:device,inode=:inode
                          WHERE path=:path""", {**sig, "path": path})
            continue
        key = fingerprint(sig)
        peers = missing[key]
        if sig["inode"] != "0" and len(peers) == counts[key] == 1:
            db.execute("UPDATE files SET path=?,missing=0 WHERE id=?", (path, peers[0]["id"]))
            summary["reconnected"] += 1
            continue
        folders = list(Path(path).parts[:-1])
        read = any(p.casefold() == "read" for p in folders)
        folders = [p for p in folders if p.casefold() != "read"]
        edition = db.execute("INSERT INTO editions(title,reading) VALUES(?,?)",
                             (short_title(path), "Read" if read else "Unmarked")).lastrowid
        for level, value in zip(settings["hierarchy"], folders):
            assign(db, edition, level["type"], value)
        db.execute("""INSERT INTO files(edition_id,path,preferred,size,mtime,device,inode)
                      VALUES(:edition,:path,1,:size,:mtime,:device,:inode)""",
                   {**sig, "edition": edition, "path": path})
        summary["added"] += 1
    summary["missing"] = db.execute("SELECT count(*) FROM files WHERE missing=1").fetchone()[0]
    return summary
