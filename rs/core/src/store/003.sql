CREATE TABLE records (
    scope TEXT NOT NULL CHECK(length(scope) BETWEEN 1 AND 128),
    key TEXT NOT NULL CHECK(length(key) BETWEEN 1 AND 4096),
    value TEXT NOT NULL CHECK(json_valid(value)),
    PRIMARY KEY (scope, key)
) STRICT, WITHOUT ROWID;
