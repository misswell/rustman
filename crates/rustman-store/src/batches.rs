//! Membership only. Never duplicate request bodies or credentials in undo history.
use rusqlite::{Connection, Transaction, params};
use rustman_core::store::{Change, StoreError};
use serde::Serialize;

use crate::SqliteStore;
use crate::error::{DbError, atomically};

pub(crate) fn migrate(tx: &Transaction<'_>) -> rusqlite::Result<()> {
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS import_batches (
            id TEXT PRIMARY KEY, created_at INTEGER NOT NULL, modified INTEGER NOT NULL DEFAULT 0
         );
         CREATE TABLE IF NOT EXISTS import_members (
            batch TEXT NOT NULL REFERENCES import_batches(id) ON DELETE CASCADE,
            kind TEXT NOT NULL, item TEXT NOT NULL, PRIMARY KEY(batch, kind, item)
         );
         CREATE INDEX IF NOT EXISTS imported_item ON import_members(kind,item);",
    )?;
    // INSERT also covers SQLite's INSERT OR REPLACE, which can skip DELETE triggers.
    for table in ["collections", "groups", "requests", "environments"] {
        for (event, row) in [("INSERT", "NEW"), ("UPDATE", "NEW"), ("DELETE", "OLD")] {
            let parents = match (table, event) {
                (_, "DELETE") => "",
                ("requests", _) => {
                    " OR (kind='collections' AND item=NEW.collection_id) OR (kind='groups' AND item=NEW.group_id)"
                }
                ("groups", _) => " OR (kind IN ('groups','collections') AND item=NEW.parent_id)",
                _ => "",
            };
            let guard = if table == "environments" && event == "UPDATE" {
                "WHEN OLD.name IS NOT NEW.name OR OLD.variables IS NOT NEW.variables OR OLD.secret_keys IS NOT NEW.secret_keys OR OLD.is_active IS NOT NEW.is_active"
            } else {
                ""
            };
            tx.execute_batch(&format!(
                "CREATE TRIGGER IF NOT EXISTS imported_{table}_{event} AFTER {event} ON {table} {guard}
                 BEGIN
                   UPDATE import_batches SET modified=1 WHERE modified=0 AND id IN
                     (SELECT batch FROM import_members WHERE (kind='{table}' AND item={row}.id){parents});
                 END;"
            ))?;
        }
    }
    Ok(())
}

#[derive(Debug, Clone, Serialize)]
pub struct ImportBatch {
    pub id: String,
    pub created_at: i64,
    pub modified: bool,
    pub collections: i64,
    pub groups: i64,
    pub requests: i64,
    pub environments: i64,
}

pub enum Journal {
    Record(String),
    Undo(String),
}

fn member(change: &Change) -> Option<(&'static str, &str)> {
    match change {
        Change::PutCollection(c) => Some(("collections", &c.id)),
        Change::AddGroup(g) => Some(("groups", &g.id)),
        Change::PutRequest(r) => Some(("requests", &r.id)),
        Change::PutEnvironment(e) => Some(("environments", &e.id)),
        _ => None,
    }
}

impl SqliteStore {
    pub fn import_batches(&self) -> Result<Vec<ImportBatch>, StoreError> {
        list(self.connection()).map_err(Into::into)
    }

    pub fn undo_changes(&self, id: &str) -> Result<Vec<Change>, StoreError> {
        let changes = undo(self.connection(), id).map_err(StoreError::from)?;
        if changes.is_empty() {
            return Err(StoreError::new(
                "Import batch missing or modified. Nothing was removed.",
            ));
        }
        Ok(changes)
    }

    pub fn apply_import(&mut self, changes: &[Change], journal: Journal) -> Result<(), StoreError> {
        let conn = self.connection();
        atomically(conn, || {
            if let Journal::Undo(id) = &journal {
                // Check again inside this savepoint, after all earlier queued writes.
                let planned = undo(conn, id)?;
                if planned.is_empty() {
                    return Err(DbError::BatchChanged);
                }
                conn.execute("DELETE FROM import_members WHERE batch=?1", [id])?;
                conn.execute("DELETE FROM import_batches WHERE id=?1", [id])?;
                for change in &planned {
                    crate::sqlite::apply(conn, change)?;
                }
                return Ok(());
            }
            for change in changes {
                // A GUI write may have landed after the service snapshot. Never journal
                // an upsert over a pre-existing record as a reversible insertion.
                let (table, item) = member(change).ok_or(DbError::BatchChanged)?;
                if conn
                    .prepare_cached(&format!("SELECT 1 FROM {table} WHERE id=?1"))?
                    .exists([item])?
                {
                    return Err(DbError::BatchChanged);
                }
                crate::sqlite::apply(conn, change)?;
            }
            if let Journal::Record(id) = journal {
                conn.execute(
                    "INSERT INTO import_batches(id,created_at) VALUES(?1,?2)",
                    params![id, rustman_core::time::now_millis()],
                )?;
                let mut insert =
                    conn.prepare("INSERT INTO import_members(batch,kind,item) VALUES(?1,?2,?3)")?;
                for change in changes {
                    let (kind, item) = member(change).ok_or(DbError::BatchChanged)?;
                    insert.execute(params![id, kind, item])?;
                }
            }
            Ok(())
        })
        .map_err(Into::into)
    }
}

fn list(conn: &Connection) -> Result<Vec<ImportBatch>, DbError> {
    let mut stmt=conn.prepare("SELECT b.id,created_at,modified,sum(kind='collections'),sum(kind='groups'),sum(kind='requests'),sum(kind='environments')
        FROM import_batches b JOIN import_members m ON b.id=m.batch GROUP BY b.id ORDER BY created_at DESC,b.rowid DESC")?;
    Ok(stmt
        .query_map([], |r| {
            Ok(ImportBatch {
                id: r.get(0)?,
                created_at: r.get(1)?,
                modified: r.get(2)?,
                collections: r.get(3)?,
                groups: r.get(4)?,
                requests: r.get(5)?,
                environments: r.get(6)?,
            })
        })?
        .collect::<Result<_, _>>()?)
}

fn undo(conn: &Connection, id: &str) -> Result<Vec<Change>, DbError> {
    // Delete only roots. Store cascades take care of nested items. An append
    // to an existing collection must leave the destination and its siblings intact.
    let mut stmt=conn.prepare(
        "SELECT kind,item FROM import_members m JOIN import_batches b ON b.id=m.batch
         WHERE batch=?1 AND modified=0 AND (
           kind IN ('collections','environments') OR
           (kind='groups' AND NOT EXISTS (SELECT 1 FROM groups g JOIN import_members p ON p.batch=?1 AND p.item=g.parent_id WHERE g.id=m.item)) OR
           (kind='requests' AND NOT EXISTS (SELECT 1 FROM requests r JOIN import_members p ON p.batch=?1 AND p.item IN (r.collection_id,r.group_id) WHERE r.id=m.item))
         )")?;
    Ok(stmt
        .query_map([id], |r| {
            let id = r.get(1)?;
            Ok(match r.get::<_, String>(0)?.as_str() {
                "collections" => Change::DeleteCollection { id },
                "groups" => Change::DeleteGroup { id },
                "environments" => Change::DeleteEnvironment { id },
                _ => Change::DeleteRequest { id },
            })
        })?
        .collect::<Result<_, _>>()?)
}
