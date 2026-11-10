PRAGMA user_version = 2;
CREATE TABLE library (
    id TEXT PRIMARY KEY, name TEXT NOT NULL, kind TEXT NOT NULL, settings TEXT NOT NULL
);
CREATE TABLE tag_types (id TEXT PRIMARY KEY, label TEXT NOT NULL);
CREATE TABLE tags (
    id TEXT PRIMARY KEY, type_id TEXT NOT NULL REFERENCES tag_types, name TEXT NOT NULL,
    UNIQUE(type_id, name COLLATE NOCASE)
);
CREATE TABLE editions (
    id INTEGER PRIMARY KEY, title TEXT NOT NULL, volume TEXT NOT NULL DEFAULT '', reading TEXT NOT NULL DEFAULT 'Unmarked'
    CHECK(reading IN ('Unmarked','Unread','Reading','Read'))
);
CREATE TABLE edition_tags (
    edition_id INTEGER NOT NULL REFERENCES editions ON DELETE CASCADE,
    tag_id TEXT NOT NULL REFERENCES tags, position INTEGER NOT NULL,
    PRIMARY KEY(edition_id, tag_id)
);
CREATE TABLE files (
    id INTEGER PRIMARY KEY, edition_id INTEGER NOT NULL REFERENCES editions,
    path TEXT NOT NULL UNIQUE, size INTEGER NOT NULL, mtime INTEGER NOT NULL,
    device TEXT NOT NULL, inode TEXT NOT NULL, missing INTEGER NOT NULL DEFAULT 0,
    preferred INTEGER NOT NULL DEFAULT 0
);
CREATE UNIQUE INDEX one_preferred ON files(edition_id) WHERE preferred = 1;
CREATE INDEX file_identity ON files(device, inode);
CREATE TABLE moves (
    id INTEGER PRIMARY KEY, source TEXT NOT NULL, destination TEXT NOT NULL,
    payload TEXT NOT NULL, state TEXT NOT NULL, file_id INTEGER REFERENCES files ON DELETE SET NULL
);
