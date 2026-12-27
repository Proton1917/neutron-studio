use super::Store;
use rusqlite::{OptionalExtension, params};
use serde_json::{Map, Value};

impl Store {
    pub fn record(&self, scope: &str, key: &str) -> Result<Option<Value>, String> {
        self.read(|db| {
            let raw: Option<String> = db
                .query_row(
                    "SELECT value FROM records WHERE scope=?1 AND key=?2",
                    [scope, key],
                    |row| row.get(0),
                )
                .optional()?;
            Ok(raw.map(|s| serde_json::from_str(&s)).transpose()?)
        })
    }

    pub fn records(&self, scope: &str) -> Result<Map<String, Value>, String> {
        self.read(|db| {
            let mut query = db.prepare_cached("SELECT key,value FROM records WHERE scope=?1")?;
            let mut rows = query.query([scope])?;
            let mut values = Map::new();
            while let Some(row) = rows.next()? {
                values.insert(
                    row.get(0)?,
                    serde_json::from_str(row.get_ref(1)?.as_str().map_err(rusqlite::Error::from)?)?,
                );
            }
            Ok(values)
        })
    }

    pub fn patch_records(
        &self,
        scope: &str,
        updates: &Map<String, Value>,
        deletions: &[String],
    ) -> Result<(), String> {
        self.write(|db| {
            let mut put = db.prepare_cached(
                "INSERT INTO records (scope,key,value) VALUES(?1,?2,?3)
                 ON CONFLICT(scope,key) DO UPDATE SET value=excluded.value WHERE records.value<>excluded.value"
            )?;
            let mut delete = db.prepare_cached("DELETE FROM records WHERE scope=?1 AND key=?2")?;
            for key in deletions { delete.execute([scope,key])?; }
            for (key,value) in updates { put.execute(params![scope,key,serde_json::to_string(value)?])?; }
            Ok(())
        })
    }

    pub fn message_in_topic(&self, id: &str, topic: &str) -> Result<bool, String> {
        self.read(|db| {
            Ok(db
                .prepare_cached("SELECT 1 FROM message WHERE id=?1 AND topic_id=?2")?
                .exists([id, topic])?)
        })
    }

    pub fn contains_message(&self, id: &str) -> bool {
        self.read(|db| {
            Ok(db.query_row(
                "SELECT EXISTS(SELECT 1 FROM message WHERE id=?1)",
                [id],
                |r| r.get(0),
            )?)
        })
        .unwrap_or(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::path::Path;

    #[test]
    fn local_metadata_batches_are_isolated_and_atomic() {
        let db = Store::open(Path::new(":memory:")).unwrap();
        let mut fields = Map::new();
        fields.insert("chat".into(), json!({"zoom":0.9,"serif":true}));
        db.patch_records("preferences", &fields, &[]).unwrap();
        assert_eq!(
            db.record("preferences", "chat").unwrap(),
            Some(fields["chat"].clone())
        );
        assert!(db.records("other").unwrap().is_empty());
        let mut invalid = Map::new();
        invalid.insert(String::new(), json!(true));
        assert!(
            db.patch_records("preferences", &invalid, &["chat".into()])
                .is_err()
        );
        assert_eq!(db.records("preferences").unwrap(), fields);
        db.patch_records("preferences", &Map::new(), &["chat".into()])
            .unwrap();
        assert!(db.records("preferences").unwrap().is_empty());
    }
}
