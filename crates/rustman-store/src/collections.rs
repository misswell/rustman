use rusqlite::{Connection, params};
use rustman_core::domain::collection::{Collection, CollectionSource};

use crate::error::{DbError, atomically};
use crate::rows::decode;
use crate::{groups, schema};

pub(crate) fn all(conn: &Connection) -> Result<Vec<Collection>, DbError> {
    // An older app can still be holding the writer lock before the migration.
    let columns = if schema::has_column(conn, "collections", "postman")? {
        "id, name, created_at, source, postman"
    } else {
        "id, name, created_at, source, NULL"
    };
    let mut stmt = conn.prepare_cached(&format!(
        "SELECT {columns} FROM collections ORDER BY created_at ASC"
    ))?;
    let rows = stmt.query_map([], |r| {
        let id: String = r.get(0)?;
        let source: Option<String> = r.get(3)?;
        let postman: Option<String> = r.get(4)?;
        Ok(Collection {
            source: source.and_then(|json| decode(&json, "source of collection", &id)),
            postman: postman.and_then(|json| decode(&json, "Postman metadata of collection", &id)),
            id,
            name: r.get(1)?,
            created_at: r.get(2)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

pub(crate) fn insert(conn: &Connection, c: &Collection) -> Result<(), DbError> {
    let postman = c
        .postman
        .as_deref()
        .map(serde_json::to_string)
        .transpose()?;
    conn.execute(
        "INSERT INTO collections (id, name, created_at, source, postman) VALUES (?1, ?2, ?3, ?4, ?5)",
        params![c.id, c.name, c.created_at, source_json(c.source.as_ref())?, postman],
    )?;
    Ok(())
}

/// Inserts `c`, or updates the name, source and metadata of the collection with its id.
pub(crate) fn upsert(conn: &Connection, c: &Collection) -> Result<(), DbError> {
    let postman = c
        .postman
        .as_deref()
        .map(serde_json::to_string)
        .transpose()?;
    conn.execute(
        "INSERT INTO collections (id, name, created_at, source, postman) VALUES (?1, ?2, ?3, ?4, ?5) \
         ON CONFLICT(id) DO UPDATE SET name = excluded.name, source = excluded.source, \
         postman = excluded.postman",
        params![c.id, c.name, c.created_at, source_json(c.source.as_ref())?, postman],
    )?;
    Ok(())
}

fn source_json(source: Option<&CollectionSource>) -> Result<Option<String>, DbError> {
    Ok(source.map(serde_json::to_string).transpose()?)
}

pub(crate) fn rename(conn: &Connection, id: &str, name: &str) -> Result<(), DbError> {
    conn.execute(
        "UPDATE collections SET name=?1 WHERE id=?2",
        params![name, id],
    )?;
    Ok(())
}

/// Deletes the collection with every request and group inside it.
pub(crate) fn delete(conn: &Connection, id: &str) -> Result<(), DbError> {
    atomically(conn, || {
        conn.execute("DELETE FROM requests WHERE collection_id=?1", params![id])?;
        let groups = groups::all(conn)?;
        let mut delete_group = conn.prepare_cached("DELETE FROM groups WHERE id=?1")?;
        for group in groups::descendants(&groups, id, true) {
            delete_group.execute(params![group])?;
        }
        conn.execute("DELETE FROM collections WHERE id=?1", params![id])?;
        Ok(())
    })
}
