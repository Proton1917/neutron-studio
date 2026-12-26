CREATE TABLE assistant (
    id TEXT PRIMARY KEY NOT NULL,
    name TEXT NOT NULL,
    prompt TEXT NOT NULL,
    created_at INTEGER NOT NULL DEFAULT (CAST(unixepoch('subsec')*1000 AS INTEGER))
) STRICT;

CREATE TABLE topic (
    id TEXT PRIMARY KEY NOT NULL,
    assistant_id TEXT NOT NULL REFERENCES assistant(id) ON DELETE CASCADE,
    title TEXT NOT NULL,
    archived INTEGER NOT NULL DEFAULT 0 CHECK(archived IN (0,1)),
    active_leaf_id TEXT,
    updated_at INTEGER NOT NULL,
    FOREIGN KEY(active_leaf_id,id) REFERENCES message(id,topic_id) DEFERRABLE INITIALLY DEFERRED
) STRICT;

CREATE INDEX topic_assistant_idx ON topic(assistant_id);

-- Keep the message, its protocol metadata, tool results and usage in one checkpoint.
CREATE TABLE message (
    id TEXT AS (payload ->> '$.id') STORED NOT NULL UNIQUE,
    topic_id TEXT AS (payload ->> '$.topicId') STORED NOT NULL REFERENCES topic(id) ON DELETE CASCADE,
    parent_id TEXT AS (payload ->> '$.parentId') STORED,
    role TEXT AS (payload ->> '$.role') STORED NOT NULL,
    status TEXT AS (payload ->> '$.status') STORED NOT NULL,
    revision INTEGER AS (payload ->> '$.revision') STORED NOT NULL,
    searchable_text TEXT NOT NULL,
    payload TEXT NOT NULL CHECK(json_valid(payload)),
    UNIQUE(id,topic_id),
    FOREIGN KEY(parent_id,topic_id) REFERENCES message(id,topic_id) DEFERRABLE INITIALLY DEFERRED
) STRICT;

CREATE INDEX message_topic_idx ON message(topic_id);
CREATE INDEX message_parent_idx ON message(parent_id,topic_id);
CREATE INDEX message_status_idx ON message(status);

CREATE TRIGGER prevent_live_delete BEFORE DELETE ON message
WHEN OLD.status IN ('streaming','approval','running')
BEGIN
    SELECT RAISE(ABORT, '请先停止生成，再删除');
END;

CREATE TABLE selection (
    singleton INTEGER PRIMARY KEY CHECK(singleton=1),
    topic_id TEXT REFERENCES topic(id) ON DELETE SET NULL
) STRICT;

INSERT INTO assistant(id,name,prompt) VALUES ('default','默认助手','');
INSERT INTO topic(id,assistant_id,title,updated_at)
    VALUES ('default','default','新话题',CAST(unixepoch('subsec')*1000 AS INTEGER));
INSERT INTO selection VALUES (1,'default');
