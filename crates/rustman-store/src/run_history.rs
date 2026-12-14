use rusqlite::{Connection, OptionalExtension, params};
use rustman_core::domain::run::{RunHistorySummary, RunState};

use crate::error::{DbError, atomically};
use crate::rows::{decode, readable};

pub(crate) const KEEP: i64 = 100;

pub(crate) fn save(conn: &Connection, run: &RunState) -> Result<(), DbError> {
    let summary = run.summary();
    let state_json = serde_json::to_string(run)?;
    atomically(conn, || {
        conn.execute(
            "INSERT OR REPLACE INTO run_history \
             (id,started_at,finished_at,kind,status,total,completed,passed,failed,state_json) \
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
            params![
                run.id,
                i64::try_from(run.started_at_ms).unwrap_or(i64::MAX),
                run.finished_at_ms
                    .map(|value| i64::try_from(value).unwrap_or(i64::MAX)),
                run.kind,
                run.status,
                i64::try_from(run.total).unwrap_or(i64::MAX),
                i64::try_from(run.completed).unwrap_or(i64::MAX),
                i64::try_from(summary.passed).unwrap_or(i64::MAX),
                i64::try_from(summary.failed).unwrap_or(i64::MAX),
                state_json,
            ],
        )?;
        conn.execute(
            "DELETE FROM run_history WHERE id NOT IN \
             (SELECT id FROM run_history ORDER BY started_at DESC LIMIT ?1)",
            [KEEP],
        )?;
        Ok(())
    })
}

pub(crate) fn summaries(conn: &Connection, limit: i64) -> Result<Vec<RunHistorySummary>, DbError> {
    let mut statement = conn.prepare(
        "SELECT id,kind,status,started_at,finished_at,total,completed,passed,failed \
         FROM run_history ORDER BY started_at DESC LIMIT ?1",
    )?;
    let rows = statement.query_map([limit], |row| {
        Ok(Some(RunHistorySummary {
            id: row.get(0)?,
            kind: row.get(1)?,
            status: row.get(2)?,
            started_at_ms: u64::try_from(row.get::<_, i64>(3)?).unwrap_or(0),
            finished_at_ms: row
                .get::<_, Option<i64>>(4)?
                .and_then(|value| u64::try_from(value).ok()),
            total: usize::try_from(row.get::<_, i64>(5)?).unwrap_or(usize::MAX),
            completed: usize::try_from(row.get::<_, i64>(6)?).unwrap_or(usize::MAX),
            passed: usize::try_from(row.get::<_, i64>(7)?).unwrap_or(usize::MAX),
            failed: usize::try_from(row.get::<_, i64>(8)?).unwrap_or(usize::MAX),
        }))
    })?;
    Ok(rows
        .filter_map(|row| readable(row, "run history"))
        .collect())
}

pub(crate) fn get(conn: &Connection, id: &str) -> Result<Option<RunState>, DbError> {
    let json = conn
        .query_row(
            "SELECT state_json FROM run_history WHERE id = ?1",
            [id],
            |row| row.get::<_, String>(0),
        )
        .optional()?;
    Ok(json.and_then(|json| decode(&json, "run history", id)))
}

pub(crate) fn clear(conn: &Connection) -> Result<(), DbError> {
    conn.execute("DELETE FROM run_history", [])?;
    Ok(())
}

/// A durable `running` row can only belong to a process that did not exit
/// normally. The next owner marks it interrupted before using the workspace.
pub(crate) fn mark_running_interrupted(
    conn: &Connection,
    finished_at_ms: u64,
) -> Result<usize, DbError> {
    let mut statement = conn.prepare(
        "SELECT id,state_json FROM run_history WHERE status = 'running' ORDER BY started_at",
    )?;
    let rows: Vec<(String, String)> = statement
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
        .filter_map(std::result::Result::ok)
        .collect();
    drop(statement);
    let finished_at = i64::try_from(finished_at_ms).unwrap_or(i64::MAX);
    atomically(conn, || {
        let mut changed = 0;
        for (id, json) in &rows {
            let Some(mut state) = decode::<RunState>(json, "run history", id) else {
                continue;
            };
            "interrupted".clone_into(&mut state.status);
            state.paused = false;
            state.finished_at_ms = Some(finished_at_ms);
            conn.execute(
                "UPDATE run_history SET finished_at=?1,status='interrupted',state_json=?2 \
                 WHERE id=?3 AND status='running'",
                params![finished_at, serde_json::to_string(&state)?, id],
            )?;
            changed += 1;
        }
        Ok(changed)
    })
}

#[cfg(test)]
mod tests {
    use rustman_core::domain::run::{RunResult, RunState};

    use super::*;
    use crate::schema;

    fn run(id: &str, started_at_ms: u64, passed: bool, status: &str) -> RunState {
        RunState {
            id: id.to_owned(),
            kind: "collection".to_owned(),
            status: status.to_owned(),
            paused: false,
            started_at_ms,
            finished_at_ms: Some(started_at_ms + 25),
            total: 1,
            completed: 1,
            concurrency: 1,
            results: vec![RunResult {
                sequence: 0,
                iteration: 1,
                request_id: "request".to_owned(),
                name: "request".to_owned(),
                method: "GET".to_owned(),
                url: "https://api.example.test/resource".to_owned(),
                status: Some(if passed { 200 } else { 500 }),
                body_size: 4,
                duration_ms: 20,
                tests_passed: usize::from(passed),
                tests_failed: usize::from(!passed),
                tests: Vec::new(),
                script_error: None,
                error: (!passed).then(|| "server error".to_owned()),
                variable_issues: Vec::new(),
                logs: Vec::new(),
                history_id: Some("history-id".to_owned()),
            }],
        }
    }

    #[test]
    fn runs_round_trip_with_bounded_summaries_and_clear() {
        let conn = schema::open_in_memory().unwrap();
        save(&conn, &run("run-a", 10, true, "completed")).unwrap();
        save(&conn, &run("run-b", 20, false, "failed")).unwrap();

        let rows = summaries(&conn, 10).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].id, "run-b");
        assert_eq!((rows[0].passed, rows[0].failed), (0, 1));
        assert_eq!(get(&conn, "run-a").unwrap().unwrap().total, 1);
        assert!(get(&conn, "missing").unwrap().is_none());

        clear(&conn).unwrap();
        assert!(summaries(&conn, 10).unwrap().is_empty());
    }

    #[test]
    fn retention_drops_the_oldest_runs() {
        let conn = schema::open_in_memory().unwrap();
        for index in 0..=KEEP {
            save(
                &conn,
                &run(
                    &format!("run-{index}"),
                    u64::try_from(index).unwrap(),
                    true,
                    "completed",
                ),
            )
            .unwrap();
        }
        let rows = summaries(&conn, KEEP + 10).unwrap();
        assert_eq!(rows.len(), usize::try_from(KEEP).unwrap());
        assert_eq!(rows[0].id, format!("run-{KEEP}"));
        assert!(get(&conn, "run-0").unwrap().is_none());
    }

    #[test]
    fn a_run_left_running_is_marked_interrupted_on_reopen() {
        let conn = schema::open_in_memory().unwrap();
        let mut abandoned = run("run-running", 30, true, "running");
        abandoned.finished_at_ms = None;
        abandoned.completed = 0;
        abandoned.total = 1;
        save(&conn, &abandoned).unwrap();

        assert_eq!(mark_running_interrupted(&conn, 100).unwrap(), 1);
        let rows = summaries(&conn, 10).unwrap();
        assert_eq!(rows[0].status, "interrupted");
        assert_eq!(rows[0].finished_at_ms, Some(100));
        let detail = get(&conn, "run-running").unwrap().unwrap();
        assert_eq!(detail.status, "interrupted");
        assert!(!detail.paused);
        assert_eq!(detail.finished_at_ms, Some(100));
    }
}
