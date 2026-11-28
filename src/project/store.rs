//! The Project cache in the trace store (schema v30): `project_items`,
//! one row per issue of a hub, and `project_boards`, one row per hub with
//! the rest of a snapshot. GitHub stays the source of truth; `save`
//! replaces a hub's rows with what was just read, and `load` gives a
//! screen something to draw before the next read returns.

use super::{Item, Snapshot};
use rusqlite::{Connection, OptionalExtension, params};

/// Replaces the cached snapshot of `snap.hub`.
pub fn save(conn: &Connection, snap: &Snapshot) -> Result<(), String> {
    let err = |e: rusqlite::Error| format!("project cache: {e}");
    let json = |e: serde_json::Error| format!("project cache: {e}");
    let tx = conn.unchecked_transaction().map_err(err)?;
    tx.execute(
        "DELETE FROM project_items WHERE hub = ?1",
        params![snap.hub],
    )
    .map_err(err)?;
    {
        let mut insert = tx
            .prepare(
                "INSERT INTO project_items
                   (hub, number, type, title, state, stage, status, parent, milestone, priority, data, synced_ns)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
            )
            .map_err(err)?;
        for it in &snap.items {
            insert
                .execute(params![
                    snap.hub,
                    it.number as i64,
                    it.item_type.map(|t| t.as_str()),
                    it.title,
                    if it.open { "open" } else { "closed" },
                    it.stage,
                    it.status,
                    it.parent.map(|p| p as i64),
                    it.milestone,
                    it.priority,
                    serde_json::to_string(it).map_err(json)?,
                    snap.synced_ns,
                ])
                .map_err(err)?;
        }
    }
    // where each item was seen: the first read that saw it at a stage
    // keeps its time, every later one moves the last
    {
        let mut seen = tx
            .prepare(
                "INSERT INTO project_stage_seen (hub, item, stage, first_ns, last_ns)
                 VALUES (?1, ?2, ?3, ?4, ?4)
                 ON CONFLICT(hub, item, stage) DO UPDATE SET last_ns = excluded.last_ns",
            )
            .map_err(err)?;
        for it in &snap.items {
            if let Some(stage) = it.stage.as_deref().filter(|s| !s.is_empty()) {
                seen.execute(params![snap.hub, it.number as i64, stage, snap.synced_ns])
                    .map_err(err)?;
            }
        }
    }
    let mut rest = snap.clone();
    rest.items.clear();
    tx.execute(
        "INSERT INTO project_boards (hub, data, synced_ns) VALUES (?1, ?2, ?3)
         ON CONFLICT(hub) DO UPDATE SET data = excluded.data, synced_ns = excluded.synced_ns",
        params![
            snap.hub,
            serde_json::to_string(&rest).map_err(json)?,
            snap.synced_ns
        ],
    )
    .map_err(err)?;
    tx.commit().map_err(err)
}

/// The cached snapshot of a hub, or `None` when it was never read. A row
/// written by a version whose shape this one cannot read is skipped: the
/// next sync replaces it.
pub fn load(conn: &Connection, hub: &str) -> Result<Option<Snapshot>, String> {
    let err = |e: rusqlite::Error| format!("project cache: {e}");
    let rest: Option<String> = conn
        .query_row(
            "SELECT data FROM project_boards WHERE hub = ?1",
            params![hub],
            |r| r.get(0),
        )
        .optional()
        .map_err(err)?;
    let Some(rest) = rest else { return Ok(None) };
    let Ok(mut snap) = serde_json::from_str::<Snapshot>(&rest) else {
        return Ok(None);
    };
    let mut q = conn
        .prepare("SELECT data FROM project_items WHERE hub = ?1 ORDER BY number")
        .map_err(err)?;
    let rows = q
        .query_map(params![hub], |r| r.get::<_, String>(0))
        .map_err(err)?;
    snap.items = rows
        .filter_map(Result::ok)
        .filter_map(|data| serde_json::from_str::<Item>(&data).ok())
        .collect();
    Ok(Some(snap))
}

/// When a hub was last read, in nanoseconds since the epoch.
pub fn synced_ns(conn: &Connection, hub: &str) -> Option<i64> {
    conn.query_row(
        "SELECT synced_ns FROM project_boards WHERE hub = ?1",
        params![hub],
        |r| r.get(0),
    )
    .optional()
    .ok()
    .flatten()
}

/// Every hub that was ever read, as cached.
pub fn hubs(conn: &Connection) -> Vec<String> {
    let Ok(mut q) = conn.prepare("SELECT hub FROM project_boards ORDER BY hub") else {
        return Vec::new();
    };
    q.query_map([], |r| r.get::<_, String>(0))
        .map(|rows| rows.filter_map(Result::ok).collect())
        .unwrap_or_default()
}

/// When each item was first seen at `stage` by a read of this machine:
/// `(item, first_ns)`. Empty for a store from before the table.
pub fn first_seen(conn: &Connection, hub: &str, stage: &str) -> Vec<(u64, i64)> {
    let Ok(mut stmt) = conn.prepare(
        "SELECT item, first_ns FROM project_stage_seen WHERE hub = ?1 AND stage = ?2 ORDER BY item",
    ) else {
        return Vec::new();
    };
    stmt.query_map(params![hub, stage], |r| {
        Ok((r.get::<_, i64>(0)? as u64, r.get::<_, i64>(1)?))
    })
    .map(|rows| rows.flatten().collect())
    .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::snapshot::{self, tests as fixture};

    fn conn() -> (tempfile::TempDir, Connection) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("traces.db");
        crate::tracing::store::open_rw(&path, crate::tracing::store::OpenOptions::default())
            .unwrap();
        let conn = crate::tracing::store::open_aux(&path).unwrap();
        (dir, conn)
    }

    #[test]
    fn a_snapshot_round_trips_and_a_new_one_replaces_it() {
        let (_dir, conn) = conn();
        assert_eq!(load(&conn, "acme/hub").unwrap(), None);
        let snap = snapshot::build(&fixture::raw(), &fixture::cfg(), 7);
        save(&conn, &snap).unwrap();
        assert_eq!(load(&conn, "acme/hub").unwrap().as_ref(), Some(&snap));
        assert_eq!(synced_ns(&conn, "acme/hub"), Some(7));
        assert_eq!(load(&conn, "acme/other").unwrap(), None);

        let mut smaller = snap.clone();
        smaller.items.truncate(2);
        smaller.synced_ns = 9;
        save(&conn, &smaller).unwrap();
        let back = load(&conn, "acme/hub").unwrap().unwrap();
        assert_eq!(back.items.len(), 2);
        assert_eq!(back.synced_ns, 9);
        let stage: Option<String> = conn
            .query_row(
                "SELECT stage FROM project_items WHERE hub = 'acme/hub' AND number = 1",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(stage.as_deref(), Some("✅ Ready"));
    }

    #[test]
    fn the_first_read_that_saw_an_item_at_a_stage_keeps_its_time() {
        use crate::project::contract::{STAGE_DEVELOPMENT, STAGE_READY};
        let (_dir, conn) = conn();
        let mut snap = snapshot::build(&fixture::raw(), &fixture::cfg(), 100);
        let ready: Vec<u64> = snap
            .items
            .iter()
            .filter(|i| i.stage.as_deref() == Some(STAGE_READY))
            .map(|i| i.number)
            .collect();
        assert!(!ready.is_empty());
        save(&conn, &snap).unwrap();
        // read again later, with one of them moved on
        snap.synced_ns = 500;
        let moved = ready[0];
        snap.items
            .iter_mut()
            .find(|i| i.number == moved)
            .unwrap()
            .stage = Some(STAGE_DEVELOPMENT.into());
        save(&conn, &snap).unwrap();
        // Ready: every one of them, at the first read
        let seen = first_seen(&conn, "acme/hub", STAGE_READY);
        assert_eq!(seen, ready.iter().map(|n| (*n, 100)).collect::<Vec<_>>());
        // the one that moved was first seen in development at the second
        assert!(first_seen(&conn, "acme/hub", STAGE_DEVELOPMENT).contains(&(moved, 500)));
        let last: i64 = conn
            .query_row(
                "SELECT last_ns FROM project_stage_seen WHERE hub = 'acme/hub' AND item = ?1 AND stage = ?2",
                params![ready[ready.len() - 1] as i64, STAGE_READY],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(last, if ready.len() > 1 { 500 } else { 100 });
        assert!(first_seen(&conn, "acme/other", STAGE_READY).is_empty());
    }
}
