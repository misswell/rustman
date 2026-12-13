use rusqlite::{OptionalExtension, params};
use rustman_core::time::now_millis;

use crate::error::{DbError, atomically};
use crate::session;

pub(crate) const COOKIE_JAR: &str = "http_cookie_jar";

pub(crate) fn load(conn: &rusqlite::Connection, kind: &str) -> Result<Option<String>, DbError> {
    conn.query_row(
        "SELECT envelope FROM secure_blobs WHERE kind = ?1",
        params![kind],
        |row| row.get(0),
    )
    .optional()
    .map_err(Into::into)
}

pub(crate) fn save(conn: &rusqlite::Connection, kind: &str, envelope: &str) -> Result<(), DbError> {
    conn.execute(
        "INSERT INTO secure_blobs (kind, envelope, updated_at) VALUES (?1, ?2, ?3)
         ON CONFLICT(kind) DO UPDATE SET envelope = excluded.envelope, updated_at = excluded.updated_at",
        params![kind, envelope, now_millis()],
    )?;
    Ok(())
}

pub(crate) fn migrate_legacy_cookie_blob(
    conn: &rusqlite::Connection,
    envelope: &str,
) -> Result<(), DbError> {
    atomically(conn, || {
        save(conn, COOKIE_JAR, envelope)?;
        if let Some(session) = session::load::<serde_json::Value>(conn)? {
            let mut session = session;
            if let Some(object) = session.as_object_mut() {
                object.remove("http_cookies_json");
                session::save(conn, &session)?;
            }
        }
        Ok(())
    })
}

/// Removes ordinary stale SQLite pages after a plaintext-to-ciphertext
/// migration. Backups and storage-layer history remain outside SQLite's
/// control.
pub(crate) fn compact(conn: &rusqlite::Connection) -> Result<(), DbError> {
    conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE); VACUUM;")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::schema;

    fn database() -> rusqlite::Connection {
        let mut conn = rusqlite::Connection::open_in_memory().unwrap();
        schema::migrate(&mut conn).unwrap();
        conn
    }

    #[test]
    fn secure_blobs_round_trip_and_replace_in_place() {
        let conn = database();
        assert_eq!(load(&conn, COOKIE_JAR).unwrap(), None);
        save(&conn, COOKIE_JAR, "first").unwrap();
        save(&conn, COOKIE_JAR, "second").unwrap();
        assert_eq!(load(&conn, COOKIE_JAR).unwrap().as_deref(), Some("second"));
        let rows: i64 = conn
            .query_row("SELECT COUNT(*) FROM secure_blobs", [], |row| row.get(0))
            .unwrap();
        assert_eq!(rows, 1);
    }

    #[test]
    fn legacy_migration_updates_the_session_and_blob_atomically() {
        let conn = database();
        session::save(
            &conn,
            &serde_json::json!({
                "tabs": [{"name": "kept"}],
                "http_cookies_json": "[{\"value\":\"plaintext-cookie\"}]"
            }),
        )
        .unwrap();

        migrate_legacy_cookie_blob(&conn, "opaque-envelope").unwrap();

        let saved: serde_json::Value = session::load(&conn).unwrap().unwrap();
        assert_eq!(saved["tabs"][0]["name"], "kept");
        assert!(saved.get("http_cookies_json").is_none());
        assert_eq!(
            load(&conn, COOKIE_JAR).unwrap().as_deref(),
            Some("opaque-envelope")
        );
    }

    #[test]
    fn invalid_session_rolls_back_the_secure_row() {
        let conn = database();
        conn.execute(
            "INSERT INTO session (key, data, saved_at) VALUES ('current', '{bad', 0)",
            [],
        )
        .unwrap();
        assert!(migrate_legacy_cookie_blob(&conn, "opaque-envelope").is_err());
        assert_eq!(load(&conn, COOKIE_JAR).unwrap(), None);
    }
}
