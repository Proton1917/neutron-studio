-- Search hits need the message timestamp without loading attachment and recovery data.
CREATE INDEX message_timestamp_idx ON message(id, payload ->> '$.createdAt');
