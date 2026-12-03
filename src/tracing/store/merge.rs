//! One trace store's sessions copied into another (Project spec §44.4):
//! what a QA target that ran in a container left, brought into the
//! operator's store so the item's trace shows it.
//!
//! Rows are told apart by their own ids (a launch's, a trace's, an
//! observation's, a hook event's key), which are unique across machines,
//! so a merge adds what is missing and a second merge of the same store
//! adds nothing. A row that is already there is never changed. The row
//! numbers SQLite assigns (`rid`, `hook_events.id`) are not copied: the
//! destination gives its own, and its full-text and change triggers see
//! each new row as they see one the writer adds.

use super::{migrate_in_place, open_aux};
use std::path::Path;

/// The tables a session's trace is in, parents first.
pub const TABLES: [&str; 8] = [
    "runs",
    "sessions",
    "launches",
    "traces",
    "observations",
    "hook_events",
    "workflow_runs",
    "workflow_steps",
];

/// The columns of `schema.table` that are copied: every one but a row
/// number (a lone `INTEGER PRIMARY KEY`).
fn columns(conn: &rusqlite::Connection, schema: &str, table: &str) -> Result<Vec<String>, String> {
    let mut stmt = conn
        .prepare(&format!("PRAGMA {schema}.table_info({table})"))
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, i64>(5)?,
            ))
        })
        .map_err(|e| e.to_string())?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| e.to_string())?;
    let keys = rows.iter().filter(|(_, _, pk)| *pk > 0).count();
    Ok(rows
        .into_iter()
        .filter(|(_, ty, pk)| !(keys == 1 && *pk > 0 && ty.eq_ignore_ascii_case("INTEGER")))
        .map(|(name, _, _)| name)
        .collect())
}

/// Copies into `dest` every row of `src`'s trace tables that `dest` does
/// not have, and answers how many each table gained. Both stores are
/// brought to this binary's schema first; `src` is otherwise only read.
pub fn merge_from(dest: &Path, src: &Path) -> Result<Vec<(&'static str, usize)>, String> {
    if !src.is_file() {
        return Err(format!("no trace store at {}", src.display()));
    }
    if dest.canonicalize().ok() == src.canonicalize().ok() {
        return Err("a store is not merged into itself".to_string());
    }
    migrate_in_place(src)?;
    let mut conn = open_aux(dest)?;
    conn.execute(
        "ATTACH DATABASE ?1 AS other",
        [src.to_string_lossy().as_ref()],
    )
    .map_err(|e| format!("attach {}: {e}", src.display()))?;
    let outcome = (|| -> Result<Vec<(&'static str, usize)>, String> {
        let tx = conn.transaction().map_err(|e| e.to_string())?;
        let mut gained = Vec::new();
        for table in TABLES {
            let theirs = columns(&tx, "other", table)?;
            let cols: Vec<String> = columns(&tx, "main", table)?
                .into_iter()
                .filter(|c| theirs.contains(c))
                .collect();
            if cols.is_empty() {
                continue;
            }
            let list = cols
                .iter()
                .map(|c| format!("\"{c}\""))
                .collect::<Vec<_>>()
                .join(", ");
            let n = tx
                .execute(
                    &format!(
                        "INSERT OR IGNORE INTO main.{table} ({list}) SELECT {list} FROM other.{table}"
                    ),
                    [],
                )
                .map_err(|e| format!("{table}: {e}"))?;
            gained.push((table, n));
        }
        tx.commit().map_err(|e| e.to_string())?;
        Ok(gained)
    })();
    let _ = conn.execute("DETACH DATABASE other", []);
    outcome
}

/// `3 launches, 12 observations`: what a merge added, for a line.
pub fn summary(gained: &[(&'static str, usize)]) -> String {
    let parts: Vec<String> = gained
        .iter()
        .filter(|(_, n)| *n > 0)
        .map(|(t, n)| format!("{n} {t}"))
        .collect();
    if parts.is_empty() {
        "nothing new".to_string()
    } else {
        parts.join(", ")
    }
}

#[cfg(test)]
mod tests {
    use super::super::{OpenOptions, open_rw};
    use super::*;
    use crate::tracing::pricing::PriceTable;

    fn store(path: &Path, run: &str) {
        let s = open_rw(
            path,
            OpenOptions {
                prices: PriceTable::builtin(),
                run_id: run.into(),
                retention_days: 0,
                agent_mux_version: "test".into(),
            },
        )
        .unwrap();
        drop(s);
    }

    fn count(path: &Path, sql: &str) -> i64 {
        rusqlite::Connection::open(path)
            .unwrap()
            .query_row(sql, [], |r| r.get(0))
            .unwrap()
    }

    #[test]
    fn a_merge_adds_what_is_missing_once_and_changes_nothing_that_is_there() {
        let dir = tempfile::tempdir().unwrap();
        let (mine, theirs) = (dir.path().join("mine.db"), dir.path().join("theirs.db"));
        store(&mine, "run-mine");
        store(&theirs, "run-container");
        let seed = |path: &Path, run: &str, tag: &str| {
            let c = rusqlite::Connection::open(path).unwrap();
            c.execute_batch(&format!(
                "INSERT INTO sessions (key, provider, session_id, first_seen_ns, last_seen_ns)
                   VALUES ('claude:{tag}', 'claude', '{tag}', 1, 2);
                 INSERT INTO launches (id, run_id, agent_mux_session, profile, provider, cwd,
                     project_slug, content_mode, correlation_plan, session_key, started_ns,
                     agent_mux_version, metadata)
                   VALUES ('l-{tag}', '{run}', 0, 'Claude Code', 'claude', '/workspace', '-w',
                     'full', 'deterministic', 'claude:{tag}', 5, 'test',
                     '{{\"project\":{{\"item\":7}}}}');
                 INSERT INTO traces (id, session_key, launch_id, ordinal, name, status, start_ns, input)
                   VALUES ('t-{tag}', 'claude:{tag}', 'l-{tag}', 0, 'turn', 'closed', 6, 'palavra{tag}');
                 INSERT INTO observations (id, trace_id, type, name, start_ns)
                   VALUES ('o-{tag}', 't-{tag}', 'tool', 'Bash', 7);
                 INSERT INTO hook_events (key, provider, session_id, event, ts_ns)
                   VALUES ('h-{tag}', 'claude', '{tag}', 'Stop', 8);"
            ))
            .unwrap();
        };
        seed(&mine, "run-mine", "a");
        seed(&theirs, "run-container", "b");
        // a row both have keeps the destination's version
        rusqlite::Connection::open(&theirs)
            .unwrap()
            .execute_batch(
                "INSERT INTO sessions (key, provider, session_id, title, first_seen_ns, last_seen_ns)
                   VALUES ('claude:a', 'claude', 'a', 'theirs', 1, 2);",
            )
            .unwrap();

        let gained = merge_from(&mine, &theirs).unwrap();
        let of = |t: &str| gained.iter().find(|(n, _)| *n == t).unwrap().1;
        assert_eq!(
            (
                of("runs"),
                of("sessions"),
                of("launches"),
                of("traces"),
                of("observations"),
                of("hook_events")
            ),
            (1, 1, 1, 1, 1, 1)
        );
        assert_eq!(count(&mine, "SELECT count(*) FROM launches"), 2);
        assert_eq!(
            count(
                &mine,
                "SELECT count(*) FROM launches WHERE id = 'l-b' AND json_extract(metadata, '$.project.item') = 7"
            ),
            1
        );
        assert_eq!(
            count(
                &mine,
                "SELECT count(*) FROM sessions WHERE key = 'claude:a' AND title IS NULL"
            ),
            1
        );
        // the full-text index and the change feed saw the new rows
        assert_eq!(
            count(
                &mine,
                "SELECT count(*) FROM traces_fts WHERE traces_fts MATCH 'palavrab'"
            ),
            1
        );
        assert!(
            count(
                &mine,
                "SELECT count(*) FROM trace_changes WHERE entity_id = 'l-b'"
            ) >= 1
        );
        // the source was only read
        assert_eq!(count(&theirs, "SELECT count(*) FROM launches"), 1);

        let again = merge_from(&mine, &theirs).unwrap();
        assert!(again.iter().all(|(_, n)| *n == 0), "{again:?}");
        assert_eq!(summary(&again), "nothing new");
        assert!(summary(&gained).contains("1 launches"));
        assert!(merge_from(&mine, &mine).is_err());
        assert!(merge_from(&mine, &dir.path().join("none.db")).is_err());
    }
}
