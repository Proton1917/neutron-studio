CREATE TABLE file_item (
    id TEXT PRIMARY KEY,
    meta TEXT NOT NULL CHECK(json_valid(meta)),
    content BLOB NOT NULL
) STRICT;
