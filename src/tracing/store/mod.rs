//! The SQLite store: open (create, pragmas, migrate, seed, recover, prune),
//! idempotent upserts, and the maintenance operations the CLI exposes.
//! One `Store` = one read-write connection, owned by the writer thread;
//! readers use `open_ro`.

pub mod merge;
pub mod model;
pub mod query;
pub mod schema;
pub mod writer;

use crate::tracing::pricing::{Cost, PriceTable, cost_for};
use crate::tracing::usage::{NormalizedUsage, normalize};
use crate::transcript::Provider;
use model::{LaunchRow, ObservationRow, SessionRow, StoreOp, TraceRow, usage_raw_json};
use rusqlite::{Connection, OpenFlags, OptionalExtension, Transaction, params};
use std::path::Path;
use std::time::{Duration, SystemTime};

/// Unix nanoseconds now, clamped to i64.
pub fn now_ns() -> i64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|d| d.as_nanos().min(i64::MAX as u128) as i64)
        .unwrap_or(0)
}

/// A run whose heartbeat is older than this is treated as crashed by the
/// recovery sweep.
pub const STALE_RUN_NS: i64 = 120 * 1_000_000_000;

pub struct OpenOptions {
    pub prices: PriceTable,
    pub run_id: String,
    pub retention_days: u32,
    pub agent_mux_version: String,
}

impl Default for OpenOptions {
    fn default() -> Self {
        Self {
            prices: PriceTable::default(),
            run_id: "default-run".to_string(),
            retention_days: 0,
            agent_mux_version: "0.1.0".to_string(),
        }
    }
}

/// A committed change in the trace store for review cursors and watchers.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Change {
    pub seq: i64,
    pub entity_kind: String,
    pub entity_id: String,
    pub session_key: Option<String>,
    pub launch_id: Option<String>,
    pub operation: String,
}

/// Reads committed trace changes strictly newer than `after_seq`.
pub fn read_changes(
    conn: &Connection,
    after_seq: i64,
    limit: usize,
) -> rusqlite::Result<Vec<Change>> {
    let mut stmt = conn.prepare(
        "SELECT seq, entity_kind, entity_id, session_key, launch_id, operation
         FROM trace_changes
         WHERE seq > ?1
         ORDER BY seq ASC
         LIMIT ?2",
    )?;
    let rows = stmt.query_map(params![after_seq, limit as i64], |r| {
        Ok(Change {
            seq: r.get(0)?,
            entity_kind: r.get(1)?,
            entity_id: r.get(2)?,
            session_key: r.get(3)?,
            launch_id: r.get(4)?,
            operation: r.get(5)?,
        })
    })?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row?);
    }
    Ok(out)
}

/// The Unix datagram socket next to the store on which a hook process
/// pokes the running TUI (`<db>.wake`): the pipelines wake and read the
/// new row at once instead of on their next poll. Unix only; elsewhere,
/// and when the path is too long for a socket, polling alone applies.
pub fn wake_socket_path(db_path: &Path) -> std::path::PathBuf {
    let mut name = db_path.as_os_str().to_os_string();
    name.push(".wake");
    std::path::PathBuf::from(name)
}

/// Pokes the TUI's wake socket, if one is listening. Never fails: a
/// missing or dead socket means polling, as before.
pub fn poke_wake(db_path: &Path) {
    #[cfg(unix)]
    {
        let path = wake_socket_path(db_path);
        if !path.exists() {
            return;
        }
        if let Ok(sock) = std::os::unix::net::UnixDatagram::unbound() {
            let _ = sock.send_to(b"1", &path);
        }
    }
    #[cfg(not(unix))]
    {
        let _ = db_path;
    }
}

/// Keeps the change feed to its last `keep` rows: it is a cursor for live
/// readers, not history, and nothing else prunes it.
pub fn trim_change_feed(conn: &Connection, keep: i64) -> rusqlite::Result<usize> {
    conn.execute(
        "DELETE FROM trace_changes
         WHERE seq <= (SELECT COALESCE(MAX(seq), 0) FROM trace_changes) - ?1",
        params![keep],
    )
}

/// Rows of the change feed a store keeps after a trim.
pub const CHANGE_FEED_KEEP: i64 = 50_000;

/// Returns the highest committed change sequence number in the store.
pub fn latest_change_seq(conn: &Connection) -> rusqlite::Result<i64> {
    let exists: bool = conn
        .query_row(
            "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'trace_changes'",
            [],
            |_| Ok(true),
        )
        .optional()?
        .unwrap_or(false);
    if !exists {
        return Ok(0);
    }
    let seq: Option<i64> = conn
        .query_row("SELECT MAX(seq) FROM trace_changes", [], |r| r.get(0))
        .optional()?
        .flatten();
    Ok(seq.unwrap_or(0))
}

/// Returns the persistent unique identifier for this trace database, generating one if absent.
pub fn store_uuid(conn: &Connection) -> rusqlite::Result<String> {
    let uuid: Option<String> = conn
        .query_row("SELECT value FROM meta WHERE key = 'store_uuid'", [], |r| {
            r.get(0)
        })
        .optional()?;
    if let Some(u) = uuid {
        Ok(u)
    } else {
        let generated: String =
            conn.query_row("SELECT lower(hex(randomblob(16)))", [], |r| r.get(0))?;
        conn.execute(
            "INSERT OR IGNORE INTO meta (key, value) VALUES ('store_uuid', ?1)",
            params![generated],
        )?;
        Ok(generated)
    }
}

pub struct Store {
    conn: Connection,
    prices: PriceTable,
    run_id: String,
    /// Rows the store rejected inside otherwise-committed batches.
    pub op_failures: u64,
    pub last_error: Option<String>,
    /// Models seen with usage but no price row since the writer last
    /// drained this (`Writer` warns once per model).
    pub unpriced_models: Vec<String>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PruneCounts {
    pub observations: i64,
    pub traces: i64,
    pub launches: i64,
    pub sessions: i64,
    pub runs: i64,
    pub hook_events: i64,
}

fn create_private_file(path: &Path) -> Result<(), String> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    match options.open(path) {
        Ok(_) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
        Err(e) => Err(format!("create {}: {e}", path.display())),
    }
}

fn migrate(conn: &Connection) -> Result<bool, String> {
    let version: i32 = conn
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .map_err(|e| e.to_string())?;
    if version > schema::SCHEMA_VERSION {
        return Err(format!(
            "database schema v{version} is newer than this agent-mux (v{}); upgrade agent-mux",
            schema::SCHEMA_VERSION
        ));
    }
    let fresh = version == 0;
    if version == schema::SCHEMA_VERSION {
        return Ok(fresh);
    }
    // SQLite's recipe for a table rebuild (v20 rebuilds `sessions` under
    // the rows that reference it): foreign keys off for the migrations,
    // which a pragma inside their transactions could not do, and back on
    // after. `open_rw` turned them on before calling here.
    conn.execute_batch("PRAGMA foreign_keys = OFF;")
        .map_err(|e| e.to_string())?;
    let run = (|| {
        for v in version..schema::SCHEMA_VERSION {
            let sql = schema::MIGRATIONS[v as usize];
            conn.execute_batch(&format!(
                "BEGIN;\n{sql}\nPRAGMA user_version = {};\nCOMMIT;",
                v + 1
            ))
            .map_err(|e| format!("migration to v{}: {e}", v + 1))?;
        }
        Ok::<(), String>(())
    })();
    conn.execute_batch("PRAGMA foreign_keys = ON;")
        .map_err(|e| e.to_string())?;
    run?;
    Ok(fresh)
}

/// Brings an existing store up to this binary's schema without opening a
/// run: what the read-only CLI commands do first, so `trace loops` on a
/// store last written by an older agent-mux finds the views it expects.
/// A missing file is left alone (nothing to migrate) and reported `Ok`.
pub fn migrate_in_place(path: &Path) -> Result<bool, String> {
    if !path.is_file() {
        return Ok(false);
    }
    let conn = Connection::open(path).map_err(|e| format!("open {}: {e}", path.display()))?;
    conn.busy_timeout(Duration::from_secs(2))
        .map_err(|e| e.to_string())?;
    let before: i32 = conn
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .map_err(|e| e.to_string())?;
    migrate(&conn)?;
    Ok(before < schema::SCHEMA_VERSION)
}

/// A plain read-write connection for the small tables the CLI and the
/// runner write directly — experiments, runs, scores — beside the writer
/// thread rather than through it. Brings the store up to date first.
pub fn open_aux(path: &Path) -> Result<Connection, String> {
    migrate_in_place(path)?;
    if !path.is_file() {
        return Err(format!("no trace store at {}", path.display()));
    }
    let conn = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|e| format!("open {}: {e}", path.display()))?;
    conn.busy_timeout(Duration::from_secs(2))
        .map_err(|e| e.to_string())?;
    conn.execute_batch("PRAGMA foreign_keys = ON;")
        .map_err(|e| e.to_string())?;
    Ok(conn)
}

/// Opens (creating if needed) the store read-write. Errors are messages
/// suitable for a status-bar notice; the caller runs untraced on `Err`.
pub fn open_rw(path: &Path, opts: OpenOptions) -> Result<Store, String> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent).map_err(|e| format!("create {}: {e}", parent.display()))?;
    }
    let fresh_file = !path.exists();
    if fresh_file {
        create_private_file(path)?;
    }
    let conn = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_WRITE
            | OpenFlags::SQLITE_OPEN_CREATE
            | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|e| format!("open {}: {e}", path.display()))?;
    conn.busy_timeout(Duration::from_secs(5))
        .map_err(|e| e.to_string())?;
    if fresh_file {
        conn.execute_batch("PRAGMA auto_vacuum = INCREMENTAL;")
            .map_err(|e| e.to_string())?;
    }
    conn.execute_batch(
        "PRAGMA journal_mode = WAL;\n\
         PRAGMA synchronous = NORMAL;\n\
         PRAGMA foreign_keys = ON;\n\
         PRAGMA temp_store = MEMORY;",
    )
    .map_err(|e| format!("pragmas on {}: {e}", path.display()))?;
    let fresh_schema = migrate(&conn)?;
    // the feed is a cursor, not history: a store that has run for weeks
    // carries it trimmed rather than growing without bound
    let _ = trim_change_feed(&conn, CHANGE_FEED_KEEP);
    let now = now_ns();
    let store = Store {
        conn,
        prices: opts.prices,
        run_id: opts.run_id.clone(),
        op_failures: 0,
        unpriced_models: Vec::new(),
        last_error: None,
    };
    let version = opts.agent_mux_version.as_str();
    let meta = |k: &str, v: &str| {
        store.conn.execute(
            "INSERT INTO meta (key, value) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![k, v],
        )
    };
    if fresh_schema {
        meta("created_at", &now.to_string()).map_err(|e| e.to_string())?;
        meta("created_by_version", version).map_err(|e| e.to_string())?;
    }
    meta("schema_version", &schema::SCHEMA_VERSION.to_string()).map_err(|e| e.to_string())?;
    meta("last_opened_by_version", version).map_err(|e| e.to_string())?;
    store
        .seed_models()
        .map_err(|e| format!("seed models: {e}"))?;
    store
        .conn
        .execute(
            "INSERT INTO runs (id, pid, agent_mux_version, started_ns, heartbeat_ns) VALUES (?1, ?2, ?3, ?4, ?4)
             ON CONFLICT(id) DO UPDATE SET pid = excluded.pid, heartbeat_ns = excluded.heartbeat_ns, ended_ns = NULL, termination = NULL",
            params![opts.run_id, i64::from(std::process::id()), version, now],
        )
        .map_err(|e| format!("register run: {e}"))?;
    store
        .recovery_sweep(now)
        .map_err(|e| format!("recovery sweep: {e}"))?;
    if opts.retention_days > 0 {
        let cutoff = now - i64::from(opts.retention_days) * 86_400 * 1_000_000_000;
        store
            .prune(cutoff, false)
            .map_err(|e| format!("retention prune: {e}"))?;
    }
    Ok(store)
}

/// A read-only connection for the CLI and the browser. Never takes the
/// writer's lock.
pub fn open_ro(path: &Path) -> Result<Connection, String> {
    if !path.is_file() {
        return Err(format!("no trace store at {}", path.display()));
    }
    let conn = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|e| format!("open {}: {e}", path.display()))?;
    conn.busy_timeout(Duration::from_secs(2))
        .map_err(|e| e.to_string())?;
    let version: i32 = conn
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .map_err(|e| e.to_string())?;
    if version > schema::SCHEMA_VERSION {
        return Err(format!(
            "database schema v{version} is newer than this agent-mux (v{})",
            schema::SCHEMA_VERSION
        ));
    }
    if version == 0 {
        return Err(format!(
            "{} is not an agent-mux trace store",
            path.display()
        ));
    }
    Ok(conn)
}

impl Store {
    pub fn conn(&self) -> &Connection {
        &self.conn
    }

    pub fn prices(&self) -> &PriceTable {
        &self.prices
    }

    pub fn run_id(&self) -> &str {
        &self.run_id
    }

    /// Replaces builtin/config price rows; hand-edited (`user`) rows win.
    fn seed_models(&self) -> rusqlite::Result<()> {
        let mut stmt = self.conn.prepare(
            "INSERT INTO models (id, provider, match, input_per_m, output_per_m, cache_read_per_m, cache_write_per_m, cache_write_1h_per_m, reasoning_per_m, source, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
             ON CONFLICT(id) DO UPDATE SET
               provider = excluded.provider, match = excluded.match,
               input_per_m = excluded.input_per_m, output_per_m = excluded.output_per_m,
               cache_read_per_m = excluded.cache_read_per_m, cache_write_per_m = excluded.cache_write_per_m,
               cache_write_1h_per_m = excluded.cache_write_1h_per_m, reasoning_per_m = excluded.reasoning_per_m,
               source = excluded.source, updated_at = excluded.updated_at
             WHERE models.source <> 'user'",
        )?;
        for m in self.prices.models() {
            let matches = serde_json::Value::from(m.matches.clone()).to_string();
            stmt.execute(params![
                m.id,
                m.provider,
                matches,
                m.input_per_m,
                m.output_per_m,
                m.cache_read_per_m,
                m.cache_write_per_m,
                m.cache_write_1h_per_m,
                m.reasoning_per_m,
                m.source.as_str(),
                m.updated_at,
            ])?;
        }
        Ok(())
    }

    /// One transaction. A rejected row is counted and skipped; the batch
    /// still commits. `Err` means the transaction itself failed.
    pub fn apply(&mut self, ops: &[StoreOp]) -> rusqlite::Result<usize> {
        let prices = &self.prices;
        let run_id = &self.run_id;
        let mut last_error = None;
        let tx = self.conn.transaction()?;
        let mut failures = 0usize;
        let mut unpriced: Vec<String> = Vec::new();
        for op in ops {
            match apply_op(&tx, op, prices) {
                Ok(Some(model)) if !unpriced.contains(&model) => unpriced.push(model),
                Ok(_) => {}
                Err(e) => {
                    failures += 1;
                    last_error = Some(e.to_string());
                }
            }
        }
        tx.execute(
            "UPDATE runs SET heartbeat_ns = ?1 WHERE id = ?2",
            params![now_ns(), run_id],
        )?;
        tx.commit()?;
        self.op_failures += failures as u64;
        if last_error.is_some() {
            self.last_error = last_error;
        }
        for model in unpriced {
            if !self.unpriced_models.contains(&model) {
                self.unpriced_models.push(model);
            }
        }
        Ok(failures)
    }

    pub fn heartbeat(&self) -> rusqlite::Result<()> {
        self.conn.execute(
            "UPDATE runs SET heartbeat_ns = ?1 WHERE id = ?2",
            params![now_ns(), self.run_id],
        )?;
        Ok(())
    }

    pub fn end_run(&self) -> rusqlite::Result<()> {
        self.conn.execute(
            "UPDATE runs SET ended_ns = ?1, heartbeat_ns = ?1, termination = 'quit' WHERE id = ?2",
            params![now_ns(), self.run_id],
        )?;
        Ok(())
    }

    /// Remove capture-derived rows for one session before a deterministic
    /// historical rebuild. Scores intentionally remain: their target ids are
    /// stable for native/content-derived imports and may be reattached by a
    /// subsequent upsert.
    pub fn replace_session_capture(&mut self, session_key: &str) -> rusqlite::Result<()> {
        let tx = self.conn.transaction()?;
        tx.execute(
            "DELETE FROM observations WHERE trace_id IN (SELECT id FROM traces WHERE session_key = ?1)",
            params![session_key],
        )?;
        tx.execute(
            "DELETE FROM traces WHERE session_key = ?1",
            params![session_key],
        )?;
        tx.execute(
            "UPDATE sessions SET extra = json_remove(COALESCE(extra, '{}'), '$.legacy_capture') WHERE key = ?1",
            params![session_key],
        )?;
        tx.commit()
    }

    /// Rebuilds a session's visible time range from its durable capture rows.
    /// This is primarily useful after an idempotent offline import, whose
    /// historical bounds may need to replace timestamps written by an older
    /// importer that used the wall clock.
    pub fn recompute_session_bounds(&self, session_key: &str) -> rusqlite::Result<()> {
        self.conn.execute(
            "WITH bounds AS (
               SELECT MIN(start_ns) AS first_ns, MAX(end_ns) AS last_ns
               FROM (
                 SELECT start_ns, COALESCE(end_ns, start_ns) AS end_ns
                 FROM traces WHERE session_key = ?1
                 UNION ALL
                 SELECT started_ns, COALESCE(ended_ns, started_ns) AS end_ns
                 FROM launches WHERE session_key = ?1
               )
             )
             UPDATE sessions
             SET first_seen_ns = COALESCE((SELECT first_ns FROM bounds), first_seen_ns),
                 last_seen_ns = COALESCE((SELECT last_ns FROM bounds), last_seen_ns)
             WHERE key = ?1",
            params![session_key],
        )?;
        Ok(())
    }

    /// Closes what a crashed run left open. Guarded by heartbeats so a
    /// live second process is never touched.
    pub fn recovery_sweep(&self, now: i64) -> rusqlite::Result<()> {
        let tx = self.conn.unchecked_transaction()?;
        tx.execute(
            "UPDATE runs SET ended_ns = heartbeat_ns, termination = 'crash'
             WHERE ended_ns IS NULL AND id <> ?1 AND heartbeat_ns < ?2",
            params![self.run_id, now - STALE_RUN_NS],
        )?;
        tx.execute(
            "UPDATE launches SET termination = 'crash',
               ended_ns = COALESCE(
                 (SELECT MAX(COALESCE(o.end_ns, o.start_ns)) FROM traces t
                    JOIN observations o ON o.trace_id = t.id WHERE t.launch_id = launches.id),
                 started_ns)
             WHERE ended_ns IS NULL AND run_id IN (SELECT id FROM runs WHERE termination = 'crash')",
            [],
        )?;
        tx.execute(
            "UPDATE traces SET status = 'closed', closed_by = 'recovery',
               end_ns = COALESCE((SELECT MAX(COALESCE(end_ns, start_ns)) FROM observations WHERE trace_id = traces.id), start_ns)
             WHERE status = 'open' AND launch_id IN (SELECT id FROM launches WHERE termination = 'crash')",
            [],
        )?;
        tx.execute(
            "UPDATE observations SET end_ns = start_ns,
               status_message = COALESCE(status_message, 'no result observed (recovery)')
             WHERE end_ns IS NULL AND trace_id IN (SELECT id FROM traces WHERE closed_by = 'recovery')",
            [],
        )?;
        tx.commit()
    }

    /// Deletes everything that started before `cutoff_ns`, in FK order.
    pub fn prune(&self, cutoff_ns: i64, dry_run: bool) -> rusqlite::Result<PruneCounts> {
        let count = |sql: &str| -> rusqlite::Result<i64> {
            self.conn.query_row(sql, params![cutoff_ns], |r| r.get(0))
        };
        let counts = PruneCounts {
            observations: count(
                "SELECT COUNT(*) FROM observations WHERE trace_id IN (SELECT id FROM traces WHERE start_ns < ?1)",
            )?,
            traces: count("SELECT COUNT(*) FROM traces WHERE start_ns < ?1")?,
            launches: count(
                "SELECT COUNT(*) FROM launches WHERE started_ns < ?1 AND id NOT IN (SELECT launch_id FROM traces WHERE launch_id IS NOT NULL AND start_ns >= ?1)",
            )?,
            sessions: count(
                "SELECT COUNT(*) FROM sessions WHERE last_seen_ns < ?1 AND key NOT IN (SELECT session_key FROM traces WHERE start_ns >= ?1) AND key NOT IN (SELECT session_key FROM launches WHERE session_key IS NOT NULL AND started_ns >= ?1)",
            )?,
            runs: count(
                "SELECT COUNT(*) FROM runs WHERE started_ns < ?1 AND ended_ns IS NOT NULL AND id NOT IN (SELECT run_id FROM launches WHERE started_ns >= ?1)",
            )?,
            hook_events: count("SELECT COUNT(*) FROM hook_events WHERE ts_ns < ?1")?,
        };
        if dry_run {
            return Ok(counts);
        }
        let tx = self.conn.unchecked_transaction()?;
        tx.execute(
            "DELETE FROM observations WHERE trace_id IN (SELECT id FROM traces WHERE start_ns < ?1)",
            params![cutoff_ns],
        )?;
        tx.execute("DELETE FROM traces WHERE start_ns < ?1", params![cutoff_ns])?;
        tx.execute(
            "DELETE FROM launches WHERE started_ns < ?1 AND id NOT IN (SELECT launch_id FROM traces WHERE launch_id IS NOT NULL)",
            params![cutoff_ns],
        )?;
        tx.execute(
            "DELETE FROM sessions WHERE last_seen_ns < ?1 AND key NOT IN (SELECT session_key FROM traces) AND key NOT IN (SELECT session_key FROM launches WHERE session_key IS NOT NULL)",
            params![cutoff_ns],
        )?;
        tx.execute(
            "DELETE FROM runs WHERE started_ns < ?1 AND ended_ns IS NOT NULL AND id NOT IN (SELECT run_id FROM launches)",
            params![cutoff_ns],
        )?;
        tx.execute(
            "DELETE FROM hook_events WHERE ts_ns < ?1",
            params![cutoff_ns],
        )?;
        tx.commit()?;
        let _ = trim_change_feed(&self.conn, CHANGE_FEED_KEEP);
        let _ = self.conn.execute_batch("PRAGMA incremental_vacuum;");
        Ok(counts)
    }

    /// Recomputes every observation's normalized usage and cost from its
    /// raw usage and the current price table. Returns (changed, unpriced).
    pub fn recost(&mut self) -> rusqlite::Result<(usize, usize)> {
        struct Row {
            rid: i64,
            model: Option<String>,
            usage: String,
            provider: String,
            total_cost: Option<f64>,
        }
        let rows: Vec<Row> = {
            let mut stmt = self.conn.prepare(
                "SELECT o.rid, o.model, o.usage, s.provider, o.total_cost_usd
                 FROM observations o JOIN traces t ON t.id = o.trace_id JOIN sessions s ON s.key = t.session_key
                 WHERE o.usage IS NOT NULL",
            )?;
            let mapped = stmt.query_map([], |r| {
                Ok(Row {
                    rid: r.get(0)?,
                    model: r.get(1)?,
                    usage: r.get(2)?,
                    provider: r.get(3)?,
                    total_cost: r.get(4)?,
                })
            })?;
            mapped.collect::<rusqlite::Result<Vec<_>>>()?
        };
        let mut changed = 0usize;
        let mut unpriced = 0usize;
        let tx = self.conn.transaction()?;
        for row in rows {
            let raw: Vec<(String, i64)> =
                serde_json::from_str::<serde_json::Map<String, serde_json::Value>>(&row.usage)
                    .map(|m| {
                        m.into_iter()
                            .filter_map(|(k, v)| v.as_i64().map(|n| (k, n)))
                            .collect()
                    })
                    .unwrap_or_default();
            let provider = match row.provider.as_str() {
                "codex" => Provider::Codex,
                "antigravity" => Provider::Antigravity,
                _ => Provider::Claude,
            };
            let usage = normalize(provider, &raw);
            let (model_id, cost) = price(&self.prices, row.model.as_deref(), &usage);
            if model_id.is_none() && !usage.is_empty() {
                unpriced += 1;
            }
            let differs = match (row.total_cost, cost.total) {
                (None, None) => false,
                (Some(a), Some(b)) => (a - b).abs() > 1e-12,
                _ => true,
            };
            if differs {
                changed += 1;
            }
            tx.execute(
                "UPDATE observations SET model_id = ?2, input_tokens = ?3, output_tokens = ?4, cache_read_tokens = ?5,
                   cache_write_tokens = ?6, cache_write_1h_tokens = ?7, reasoning_tokens = ?8, total_tokens = ?9,
                   input_cost_usd = ?10, output_cost_usd = ?11, cache_read_cost_usd = ?12, cache_write_cost_usd = ?13, total_cost_usd = ?14
                 WHERE rid = ?1",
                params![
                    row.rid,
                    model_id,
                    usage.input,
                    usage.output,
                    usage.cache_read,
                    usage.cache_write,
                    usage.cache_write_1h,
                    usage.reasoning,
                    usage.total,
                    cost.input,
                    cost.output,
                    cost.cache_read,
                    cost.cache_write,
                    cost.total,
                ],
            )?;
        }
        tx.commit()?;
        Ok((changed, unpriced))
    }
}

fn price(
    prices: &PriceTable,
    model: Option<&str>,
    usage: &NormalizedUsage,
) -> (Option<String>, Cost) {
    if usage.is_empty() {
        return (None, Cost::default());
    }
    match model.and_then(|m| prices.find(m)) {
        Some(p) => (Some(p.id.clone()), cost_for(p, usage)),
        None => (None, Cost::default()),
    }
}

fn usage_details_json(usage: &NormalizedUsage) -> String {
    let mut map = serde_json::Map::new();
    for (key, value) in [
        ("input", usage.input),
        ("output", usage.output),
        ("cache_read_input_tokens", usage.cache_read),
        ("input_cache_creation_5m", usage.cache_write),
        ("input_cache_creation_1h", usage.cache_write_1h),
        ("output_reasoning_tokens", usage.reasoning),
        ("total", usage.total),
    ] {
        if let Some(value) = value {
            map.insert(key.into(), serde_json::Value::from(value));
        }
    }
    serde_json::Value::Object(map).to_string()
}

fn cost_details_json(cost: &Cost) -> String {
    let mut map = serde_json::Map::new();
    for (key, value) in [
        ("input", cost.input),
        ("output", cost.output),
        ("cache_read_input_tokens", cost.cache_read),
        ("input_cache_creation_5m", cost.cache_write),
        ("total", cost.total),
    ] {
        if let Some(value) = value {
            map.insert(key.into(), serde_json::Value::from(value));
        }
    }
    serde_json::Value::Object(map).to_string()
}

/// A source can provide a cost map in observation metadata. Its mere
/// presence suppresses all local pricing — cost buckets must never be mixed
/// between provider and agent-mux calculations.
fn provided_cost(metadata: &serde_json::Map<String, serde_json::Value>) -> Option<Cost> {
    let value = metadata.get("provided_cost")?;
    let object = value.as_object()?;
    let get = |key: &str| object.get(key).and_then(serde_json::Value::as_f64);
    Some(Cost {
        input: get("input"),
        output: get("output"),
        cache_read: get("cache_read_input_tokens").or_else(|| get("input_cache_read")),
        cache_write: get("input_cache_creation_5m").or_else(|| get("input_cache_write")),
        total: get("total"),
    })
}

/// Applies one op; `Some(model)` names a model that had usage but no
/// price row, so the caller can say so once.
fn apply_op(
    tx: &Transaction,
    op: &StoreOp,
    prices: &PriceTable,
) -> rusqlite::Result<Option<String>> {
    match op {
        StoreOp::Launch(l) => upsert_launch(tx, l).map(|()| None),
        StoreOp::Session(s) => upsert_session(tx, s).map(|()| None),
        StoreOp::Trace(t) => upsert_trace(tx, t).map(|()| None),
        StoreOp::Observation(o) => upsert_observation(tx, o, prices),
    }
}

fn ensure_session(tx: &Transaction, key: &str, seen_ns: i64) -> rusqlite::Result<()> {
    // the session row must exist (FK); a minimal one is enough — the
    // pipeline's own Session op fills in the rest whenever it arrives
    let (provider, session_id) = key.split_once(':').unwrap_or(("claude", key));
    tx.prepare_cached(
        "INSERT OR IGNORE INTO sessions (key, provider, session_id, first_seen_ns, last_seen_ns) VALUES (?1, ?2, ?3, ?4, ?4)",
    )?
    .execute(params![key, provider, session_id, seen_ns])?;
    Ok(())
}

fn upsert_launch(tx: &Transaction, l: &LaunchRow) -> rusqlite::Result<()> {
    if let Some(key) = &l.session_key {
        ensure_session(tx, key, l.started_ns)?;
    }
    let tags = serde_json::Value::from(l.tags.clone()).to_string();
    tx.prepare_cached(
        "INSERT INTO launches (id, run_id, agent_mux_session, profile, provider, cwd, project_slug, content_mode,
           correlation_plan, correlation, session_key, injected_session_id, attached, started_ns, ended_ns, termination,
           exit_code, parse_errors, dropped_ops, reported_cost_usd, reported_lines_added, reported_lines_removed,
           agent_mux_version, user_id, release, environment, tags, metadata)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, COALESCE(?18, 0), COALESCE(?19, 0),
           ?20, ?21, ?22, ?23, ?24, ?25, ?26, ?27, COALESCE(?28, '{}'))
         ON CONFLICT(id) DO UPDATE SET
           metadata = json_patch(metadata, COALESCE(excluded.metadata, '{}')),
           correlation = COALESCE(excluded.correlation, correlation),
           session_key = COALESCE(excluded.session_key, session_key),
           attached = MAX(attached, excluded.attached),
           started_ns = MIN(started_ns, excluded.started_ns),
           ended_ns = COALESCE(excluded.ended_ns, ended_ns),
           termination = COALESCE(excluded.termination, termination),
           exit_code = COALESCE(excluded.exit_code, exit_code),
           parse_errors = MAX(parse_errors, excluded.parse_errors),
           dropped_ops = MAX(dropped_ops, excluded.dropped_ops),
           reported_cost_usd = COALESCE(excluded.reported_cost_usd, reported_cost_usd),
           reported_lines_added = COALESCE(excluded.reported_lines_added, reported_lines_added),
           reported_lines_removed = COALESCE(excluded.reported_lines_removed, reported_lines_removed)",
    )?
    .execute(params![
        l.id,
        l.run_id,
        l.agent_mux_session,
        l.profile,
        l.provider,
        l.cwd,
        l.project_slug,
        l.content_mode,
        l.correlation_plan,
        l.correlation,
        l.session_key,
        l.injected_session_id,
        l.attached,
        l.started_ns,
        l.ended_ns,
        l.termination,
        l.exit_code,
        l.parse_errors,
        l.dropped_ops,
        l.reported_cost_usd,
        l.reported_lines_added,
        l.reported_lines_removed,
        l.agent_mux_version,
        l.user_id,
        l.release,
        l.environment,
        tags,
        l.metadata.as_ref().map(|v| v.to_string()),
    ])?;
    Ok(())
}

fn upsert_session(tx: &Transaction, s: &SessionRow) -> rusqlite::Result<()> {
    let extra = s.extra.as_ref().map(|v| v.to_string());
    tx.prepare_cached(
        "INSERT INTO sessions (key, provider, session_id, user_id, cwd, project_slug, transcript_path, title, first_seen_ns, last_seen_ns, extra)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?9, COALESCE(?10, '{}'))
         ON CONFLICT(key) DO UPDATE SET
           user_id = COALESCE(excluded.user_id, user_id),
           cwd = COALESCE(excluded.cwd, cwd),
           project_slug = COALESCE(excluded.project_slug, project_slug),
           transcript_path = COALESCE(excluded.transcript_path, transcript_path),
           -- The first user prompt is a fallback title. Claude's later
           -- ai-title record is authoritative and intentionally replaces it.
           title = CASE WHEN json_extract(excluded.extra, '$.title_source') = 'ai-title'
                        THEN COALESCE(excluded.title, title)
                        ELSE COALESCE(title, excluded.title) END,
           first_seen_ns = MIN(first_seen_ns, excluded.first_seen_ns),
           last_seen_ns = MAX(last_seen_ns, excluded.last_seen_ns),
           extra = json_patch(extra, excluded.extra)",
    )?
    .execute(params![
        s.key,
        s.provider,
        s.session_id,
        s.user_id,
        s.cwd,
        s.project_slug,
        s.transcript_path,
        s.title,
        s.seen_ns,
        extra,
    ])?;
    Ok(())
}

fn upsert_trace(tx: &Transaction, t: &TraceRow) -> rusqlite::Result<()> {
    tx.prepare_cached(
        "INSERT OR IGNORE INTO sessions (key, provider, session_id, first_seen_ns, last_seen_ns) VALUES (?1, ?2, ?3, ?4, ?4)",
    )?
    .execute(params![t.session_key, t.provider, t.session_id, t.start_ns])?;
    tx.prepare_cached("UPDATE sessions SET last_seen_ns = MAX(last_seen_ns, ?2) WHERE key = ?1")?
        .execute(params![t.session_key, t.end_ns.unwrap_or(t.start_ns)])?;
    let skills = t
        .skills
        .as_ref()
        .filter(|s| !s.is_empty())
        .map(|s| serde_json::Value::from(s.clone()).to_string());
    let metadata = t.metadata.as_ref().map(|v| v.to_string());
    tx.prepare_cached(
        "INSERT INTO traces (id, session_key, launch_id, ordinal, name, status, start_ns, end_ns, input, output, thinking,
           skills, reported_duration_ms, reported_message_count, session_cost_usd, timing_approx, metadata)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, COALESCE(?12, '[]'), ?13, ?14, ?15, ?16, COALESCE(?17, '{}'))
         ON CONFLICT(id) DO UPDATE SET
           launch_id = COALESCE(excluded.launch_id, launch_id),
           name = excluded.name,
           status = excluded.status,
           start_ns = excluded.start_ns,
           end_ns = COALESCE(excluded.end_ns, end_ns),
           input = COALESCE(excluded.input, input),
           output = COALESCE(excluded.output, output),
           thinking = COALESCE(excluded.thinking, thinking),
           skills = CASE WHEN excluded.skills = '[]' THEN skills ELSE excluded.skills END,
           reported_duration_ms = COALESCE(excluded.reported_duration_ms, reported_duration_ms),
           reported_message_count = COALESCE(excluded.reported_message_count, reported_message_count),
           session_cost_usd = COALESCE(excluded.session_cost_usd, session_cost_usd),
           timing_approx = MAX(timing_approx, excluded.timing_approx),
           closed_by = CASE WHEN excluded.status = 'open' THEN closed_by ELSE NULL END,
           metadata = json_patch(metadata, excluded.metadata)",
    )?
    .execute(params![
        t.id,
        t.session_key,
        t.launch_id,
        t.ordinal,
        t.name,
        t.status.as_str(),
        t.start_ns,
        t.end_ns,
        t.input,
        t.output,
        t.thinking,
        skills,
        t.reported_duration_ms,
        t.reported_message_count,
        t.session_cost_usd,
        t.timing_approx,
        metadata,
    ])?;
    Ok(())
}

fn upsert_observation(
    tx: &Transaction,
    o: &ObservationRow,
    prices: &PriceTable,
) -> rusqlite::Result<Option<String>> {
    let invalid: bool = tx.query_row(
        "WITH RECURSIVE ancestors(id) AS (
           SELECT ?2 WHERE ?2 IS NOT NULL UNION
           SELECT o.parent_id FROM observations o JOIN ancestors a ON o.id = a.id WHERE o.parent_id IS NOT NULL
         ) SELECT EXISTS(SELECT 1 FROM ancestors WHERE id = ?1)
           OR EXISTS(SELECT 1 FROM observations WHERE id = ?1 AND trace_id != ?3)
           OR EXISTS(SELECT 1 FROM observations WHERE id = ?2 AND trace_id != ?3)
           OR EXISTS(SELECT 1 FROM observations WHERE parent_id = ?1 AND trace_id != ?3)",
        params![o.id, o.parent_id, o.trace_id], |r| r.get(0),
    )?;
    if invalid {
        return Err(rusqlite::Error::InvalidParameterName(
            "invalid observation parent or trace ownership".into(),
        ));
    }
    let usage = o.usage.clone().unwrap_or_default();
    let provided_cost = provided_cost(&o.metadata);
    let (model_id, cost) = if provided_cost.is_some() {
        (None, Cost::default())
    } else {
        price(prices, o.model.as_deref(), &usage)
    };
    // usage, a model name, no reported cost and no price row: unpriced
    let unpriced = (provided_cost.is_none() && !usage.is_empty() && model_id.is_none())
        .then(|| o.model.clone())
        .flatten()
        .filter(|m| !m.is_empty() && m != "<synthetic>");
    let usage_json = o.usage_raw.as_ref().map(|raw| usage_raw_json(raw));
    let usage_details = (!usage.is_empty()).then(|| usage_details_json(&usage));
    let provided_cost_json = provided_cost.as_ref().map(cost_details_json);
    let cost_details = (!cost_details_json(&cost).eq("{}")).then(|| cost_details_json(&cost));
    let metadata = if o.metadata.is_empty() {
        None
    } else {
        Some(serde_json::Value::Object(o.metadata.clone()).to_string())
    };
    tx.prepare_cached(
        "INSERT INTO observations (id, trace_id, parent_id, type, name, kind, start_ns, end_ns, level, status_message, model, model_id,
           input, output, thinking, usage, input_tokens, output_tokens, cache_read_tokens, cache_write_tokens, cache_write_1h_tokens,
           reasoning_tokens, total_tokens, input_cost_usd, output_cost_usd, cache_read_cost_usd, cache_write_cost_usd, total_cost_usd,
           tool_id, tool_name, skill, mcp_server, path, ts_approx, metadata,
           provided_usage, provided_cost, usage_details, cost_details)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23, ?24, ?25,
           ?26, ?27, ?28, ?29, ?30, ?31, ?32, ?33, ?34, COALESCE(?35, '{}'), ?36, ?37, ?38, ?39)
         ON CONFLICT(id) DO UPDATE SET
           name = excluded.name,
           parent_id = COALESCE(parent_id, excluded.parent_id),
           kind = COALESCE(excluded.kind, kind),
           start_ns = excluded.start_ns,
           end_ns = COALESCE(excluded.end_ns, end_ns),
           level = excluded.level,
           status_message = COALESCE(excluded.status_message, status_message),
           model = COALESCE(excluded.model, model),
           model_id = COALESCE(excluded.model_id, model_id),
           input = COALESCE(excluded.input, input),
           output = COALESCE(excluded.output, output),
           thinking = COALESCE(excluded.thinking, thinking),
           usage = COALESCE(excluded.usage, usage),
           input_tokens = COALESCE(excluded.input_tokens, input_tokens),
           output_tokens = COALESCE(excluded.output_tokens, output_tokens),
           cache_read_tokens = COALESCE(excluded.cache_read_tokens, cache_read_tokens),
           cache_write_tokens = COALESCE(excluded.cache_write_tokens, cache_write_tokens),
           cache_write_1h_tokens = COALESCE(excluded.cache_write_1h_tokens, cache_write_1h_tokens),
           reasoning_tokens = COALESCE(excluded.reasoning_tokens, reasoning_tokens),
           total_tokens = COALESCE(excluded.total_tokens, total_tokens),
           input_cost_usd = COALESCE(excluded.input_cost_usd, input_cost_usd),
           output_cost_usd = COALESCE(excluded.output_cost_usd, output_cost_usd),
           cache_read_cost_usd = COALESCE(excluded.cache_read_cost_usd, cache_read_cost_usd),
           cache_write_cost_usd = COALESCE(excluded.cache_write_cost_usd, cache_write_cost_usd),
           total_cost_usd = COALESCE(excluded.total_cost_usd, total_cost_usd),
           tool_id = COALESCE(excluded.tool_id, tool_id),
           tool_name = COALESCE(excluded.tool_name, tool_name),
           skill = COALESCE(excluded.skill, skill),
           mcp_server = COALESCE(excluded.mcp_server, mcp_server),
           path = COALESCE(excluded.path, path),
           ts_approx = MAX(ts_approx, excluded.ts_approx),
           metadata = json_patch(metadata, excluded.metadata),
           provided_usage = COALESCE(excluded.provided_usage, provided_usage),
           provided_cost = COALESCE(excluded.provided_cost, provided_cost),
           usage_details = COALESCE(excluded.usage_details, usage_details),
           cost_details = COALESCE(excluded.cost_details, cost_details)",
    )?
    .execute(params![
        o.id,
        o.trace_id,
        o.parent_id,
        o.obs_type.as_str(),
        o.name,
        o.kind,
        o.start_ns,
        o.end_ns,
        o.level.as_str(),
        o.status_message,
        o.model,
        model_id,
        o.input,
        o.output,
        o.thinking,
        usage_json,
        usage.input,
        usage.output,
        usage.cache_read,
        usage.cache_write,
        usage.cache_write_1h,
        usage.reasoning,
        usage.total,
        cost.input,
        cost.output,
        cost.cache_read,
        cost.cache_write,
        cost.total,
        o.tool_id,
        o.tool_name,
        o.skill,
        o.mcp_server,
        o.path,
        o.ts_approx,
        metadata,
        usage_json,
        provided_cost_json,
        usage_details,
        cost_details,
    ])?;
    Ok(unpriced)
}

/// The hook command's writer: read-write, no creation, no migration, no
/// run row. A store that is missing or still on an older schema yields an
/// error the caller turns into "nothing recorded".
pub fn open_hook_sink(path: &Path, busy: Duration) -> Result<Connection, String> {
    if !path.is_file() {
        return Err(format!("no trace store at {}", path.display()));
    }
    let conn = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|e| format!("open {}: {e}", path.display()))?;
    conn.busy_timeout(busy).map_err(|e| e.to_string())?;
    let version: i32 = conn
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .map_err(|e| e.to_string())?;
    if version < 2 {
        return Err(format!(
            "store schema v{version} predates hook_events; start agent-mux once to migrate"
        ));
    }
    if version > schema::SCHEMA_VERSION {
        return Err(format!(
            "database schema v{version} is newer than this agent-mux (v{})",
            schema::SCHEMA_VERSION
        ));
    }
    Ok(conn)
}

/// Appends one hook event. Returns `false` when its key already existed.
pub fn insert_hook_event(
    conn: &Connection,
    ev: &crate::tracing::hooks::HookEvent,
) -> rusqlite::Result<bool> {
    let n = conn.execute(
        "INSERT OR IGNORE INTO hook_events (key, provider, session_id, launch_id, event, ts_ns, cwd, transcript_path,
           turn_key, tool_use_id, tool_name, agent_id, agent_type, step_index, model, is_error, payload)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17)",
        params![
            ev.key(),
            ev.provider.as_str(),
            ev.session_id,
            ev.launch_id,
            ev.event,
            ev.ts_ns,
            ev.cwd,
            ev.transcript_path,
            ev.turn_key,
            ev.tool_use_id,
            ev.tool_name,
            ev.agent_id,
            ev.agent_type,
            ev.step_index,
            ev.model,
            ev.is_error,
            ev.payload_json(),
        ],
    )?;
    Ok(n > 0)
}

/// Reads one meta value.
pub fn meta_value(conn: &Connection, key: &str) -> rusqlite::Result<Option<String>> {
    conn.query_row("SELECT value FROM meta WHERE key = ?1", params![key], |r| {
        r.get(0)
    })
    .optional()
}

/// Reads one session's rows back as ops in emission order (session, then
/// each turn followed by its observations), so a stored session can be
/// replayed through another sink.
pub fn read_session_ops(conn: &Connection, session_key: &str) -> rusqlite::Result<Vec<StoreOp>> {
    use model::{Level, ObservationType, TraceStatus};
    let mut ops = Vec::new();
    let session = conn.query_row(
        "SELECT key, provider, session_id, user_id, cwd, project_slug, transcript_path, title,
                last_seen_ns, extra
         FROM sessions WHERE key = ?1",
        params![session_key],
        |r| {
            Ok(SessionRow {
                key: r.get(0)?,
                provider: r.get(1)?,
                session_id: r.get(2)?,
                user_id: r.get(3)?,
                cwd: r.get(4)?,
                project_slug: r.get(5)?,
                transcript_path: r.get(6)?,
                title: r.get(7)?,
                seen_ns: r.get(8)?,
                extra: r
                    .get::<_, String>(9)
                    .ok()
                    .and_then(|s| serde_json::from_str(&s).ok()),
            })
        },
    )?;
    let (provider, session_id) = (session.provider.clone(), session.session_id.clone());
    ops.push(StoreOp::Session(session));
    let mut traces = conn.prepare(
        "SELECT id, launch_id, ordinal, name, status, start_ns, end_ns, input, output, thinking,
                skills, reported_duration_ms, reported_message_count, session_cost_usd,
                timing_approx, metadata
         FROM traces WHERE session_key = ?1 ORDER BY ordinal, rid",
    )?;
    let trace_rows: Vec<TraceRow> = traces
        .query_map(params![session_key], |r| {
            let status: String = r.get(4)?;
            let skills: String = r.get(10)?;
            let metadata: String = r.get(15)?;
            Ok(TraceRow {
                id: r.get(0)?,
                session_key: session_key.to_string(),
                provider: provider.clone(),
                session_id: session_id.clone(),
                launch_id: r.get(1)?,
                ordinal: r.get(2)?,
                name: r.get(3)?,
                status: match status.as_str() {
                    "open" => TraceStatus::Open,
                    "aborted" => TraceStatus::Aborted,
                    _ => TraceStatus::Closed,
                },
                start_ns: r.get(5)?,
                end_ns: r.get(6)?,
                input: r.get(7)?,
                output: r.get(8)?,
                thinking: r.get(9)?,
                skills: serde_json::from_str::<Vec<String>>(&skills)
                    .ok()
                    .filter(|v| !v.is_empty()),
                reported_duration_ms: r.get(11)?,
                reported_message_count: r.get(12)?,
                session_cost_usd: r.get(13)?,
                timing_approx: r.get::<_, i64>(14)? != 0,
                metadata: serde_json::from_str::<serde_json::Value>(&metadata)
                    .ok()
                    .filter(|v| v.as_object().is_some_and(|m| !m.is_empty())),
            })
        })?
        .collect::<Result<_, _>>()?;
    let mut observations = conn.prepare(
        "SELECT id, parent_id, type, name, kind, start_ns, end_ns, level, status_message, model,
                input, output, thinking, usage, input_tokens, output_tokens, cache_read_tokens,
                cache_write_tokens, cache_write_1h_tokens, reasoning_tokens, total_tokens,
                tool_id, tool_name, skill, mcp_server, path, ts_approx, metadata
         FROM observations WHERE trace_id = ?1 ORDER BY start_ns, rid",
    )?;
    for trace in trace_rows {
        let trace_id = trace.id.clone();
        ops.push(StoreOp::Trace(trace));
        let rows = observations.query_map(params![trace_id], |r| {
            let obs_type: String = r.get(2)?;
            let level: String = r.get(7)?;
            let usage_raw: Option<String> = r.get(13)?;
            let metadata: String = r.get(27)?;
            let usage = NormalizedUsage {
                input: r.get(14)?,
                output: r.get(15)?,
                cache_read: r.get(16)?,
                cache_write: r.get(17)?,
                cache_write_1h: r.get(18)?,
                reasoning: r.get(19)?,
                total: r.get(20)?,
            };
            Ok(ObservationRow {
                id: r.get(0)?,
                trace_id: trace_id.clone(),
                parent_id: r.get(1)?,
                obs_type: match obs_type.as_str() {
                    "generation" => ObservationType::Generation,
                    "tool" => ObservationType::Tool,
                    "agent" => ObservationType::Agent,
                    "event" => ObservationType::Event,
                    _ => ObservationType::Span,
                },
                name: r.get(3)?,
                kind: r.get(4)?,
                start_ns: r.get(5)?,
                end_ns: r.get(6)?,
                level: match level.as_str() {
                    "ERROR" => Level::Error,
                    "WARNING" => Level::Warning,
                    _ => Level::Default,
                },
                status_message: r.get(8)?,
                model: r.get(9)?,
                input: r.get(10)?,
                output: r.get(11)?,
                thinking: r.get(12)?,
                usage_raw: usage_raw
                    .and_then(|s| {
                        serde_json::from_str::<serde_json::Map<String, serde_json::Value>>(&s).ok()
                    })
                    .map(|m| {
                        m.iter()
                            .filter_map(|(k, v)| v.as_i64().map(|n| (k.clone(), n)))
                            .collect::<Vec<_>>()
                    }),
                usage: (!usage.is_empty()).then_some(usage),
                tool_id: r.get(21)?,
                tool_name: r.get(22)?,
                skill: r.get(23)?,
                mcp_server: r.get(24)?,
                path: r.get(25)?,
                ts_approx: r.get::<_, i64>(26)? != 0,
                metadata: serde_json::from_str(&metadata).unwrap_or_default(),
            })
        })?;
        for row in rows {
            ops.push(StoreOp::Observation(row?));
        }
    }
    Ok(ops)
}

#[cfg(test)]
mod tests {
    use super::model::*;
    use super::*;
    use crate::tracing::usage::NormalizedUsage;

    fn open_temp(dir: &std::path::Path) -> Store {
        open_rw(
            &dir.join("t.db"),
            OpenOptions {
                prices: PriceTable::builtin(),
                run_id: "run-1".into(),
                retention_days: 0,
                agent_mux_version: "test".into(),
            },
        )
        .unwrap()
    }

    fn launch(id: &str) -> LaunchRow {
        LaunchRow {
            id: id.into(),
            run_id: "run-1".into(),
            agent_mux_session: 0,
            profile: "Claude Code".into(),
            provider: "claude".into(),
            cwd: "/proj".into(),
            project_slug: "-proj".into(),
            content_mode: "full".into(),
            correlation_plan: "deterministic".into(),
            correlation: None,
            session_key: None,
            injected_session_id: true,
            attached: false,
            started_ns: 1_000,
            ended_ns: None,
            termination: None,
            exit_code: None,
            parse_errors: None,
            dropped_ops: None,
            reported_cost_usd: None,
            reported_lines_added: None,
            reported_lines_removed: None,
            agent_mux_version: "test".into(),
            user_id: Some("me".into()),
            release: None,
            environment: None,
            tags: vec!["agent-mux".into(), "claude".into()],
            metadata: None,
        }
    }

    fn trace(id: &str, status: TraceStatus, end: Option<i64>) -> TraceRow {
        TraceRow {
            id: id.into(),
            session_key: "claude:s1".into(),
            provider: "claude".into(),
            session_id: "s1".into(),
            launch_id: Some("l1".into()),
            ordinal: 1,
            name: "turn 1".into(),
            status,
            start_ns: 1_000,
            end_ns: end,
            input: Some("hello".into()),
            output: None,
            thinking: None,
            skills: None,
            reported_duration_ms: None,
            reported_message_count: None,
            session_cost_usd: None,
            timing_approx: false,
            metadata: None,
        }
    }

    fn observation(id: &str, end: Option<i64>) -> ObservationRow {
        ObservationRow {
            id: id.into(),
            trace_id: "t1".into(),
            parent_id: None,
            obs_type: ObservationType::Generation,
            name: "assistant".into(),
            kind: None,
            start_ns: 1_100,
            end_ns: end,
            level: Level::Default,
            status_message: None,
            model: Some("claude-sonnet-4-5-20250929".into()),
            input: None,
            output: Some("hi".into()),
            thinking: None,
            usage_raw: Some(vec![
                ("input_tokens".into(), 1_000_000),
                ("output_tokens".into(), 100_000),
            ]),
            usage: Some(NormalizedUsage {
                input: Some(1_000_000),
                output: Some(100_000),
                total: Some(1_100_000),
                ..Default::default()
            }),
            tool_id: None,
            tool_name: None,
            skill: None,
            mcp_server: None,
            path: None,
            ts_approx: false,
            metadata: serde_json::Map::new(),
        }
    }

    #[test]
    fn fresh_store_has_schema_pragmas_and_seeded_models() {
        let dir = tempfile::tempdir().unwrap();
        let store = open_temp(dir.path());
        let version: i32 = store
            .conn()
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(version, schema::SCHEMA_VERSION);
        let mode: String = store
            .conn()
            .query_row("PRAGMA journal_mode", [], |r| r.get(0))
            .unwrap();
        assert_eq!(mode, "wal");
        let fk: i32 = store
            .conn()
            .query_row("PRAGMA foreign_keys", [], |r| r.get(0))
            .unwrap();
        assert_eq!(fk, 1);
        let models: i64 = store
            .conn()
            .query_row("SELECT COUNT(*) FROM models", [], |r| r.get(0))
            .unwrap();
        assert!(models >= 10);
        assert_eq!(
            meta_value(store.conn(), "schema_version")
                .unwrap()
                .as_deref(),
            Some(schema::SCHEMA_VERSION.to_string().as_str())
        );
        let runs: i64 = store
            .conn()
            .query_row("SELECT COUNT(*) FROM runs WHERE id = 'run-1'", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(runs, 1);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(dir.path().join("t.db"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o600);
        }
    }

    #[test]
    fn newer_schema_is_refused_and_reopen_keeps_data() {
        let dir = tempfile::tempdir().unwrap();
        {
            let mut store = open_temp(dir.path());
            store.apply(&[StoreOp::Launch(launch("l1"))]).unwrap();
        }
        // reopen: same data, no re-migration
        {
            let store = open_temp(dir.path());
            let n: i64 = store
                .conn()
                .query_row("SELECT COUNT(*) FROM launches", [], |r| r.get(0))
                .unwrap();
            assert_eq!(n, 1);
        }
        let conn = Connection::open(dir.path().join("t.db")).unwrap();
        conn.execute_batch("PRAGMA user_version = 99;").unwrap();
        drop(conn);
        let err = open_rw(
            &dir.path().join("t.db"),
            OpenOptions {
                prices: PriceTable::empty(),
                run_id: "run-2".into(),
                retention_days: 0,
                agent_mux_version: "test".into(),
            },
        )
        .err()
        .unwrap();
        assert!(err.contains("newer"), "{err}");
        assert!(open_ro(&dir.path().join("t.db")).is_err());
    }

    #[test]
    fn v20_rebuilds_sessions_under_its_rows_and_replays() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.db");
        {
            let mut store = open_temp(dir.path());
            store
                .apply(&[
                    StoreOp::Launch(launch("l1")),
                    StoreOp::Trace(trace("t1", TraceStatus::Open, None)),
                    StoreOp::Observation(observation("o1", None)),
                ])
                .unwrap();
        }
        // a v19 store with rows: the rebuild runs under traces and launches
        // that reference `sessions`, and a second run is harmless
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch("PRAGMA user_version = 19;").unwrap();
        drop(conn);
        let store = open_temp(dir.path());
        let conn = store.conn();
        let count = |sql: &str| -> i64 { conn.query_row(sql, [], |r| r.get(0)).unwrap() };
        assert_eq!(count("SELECT COUNT(*) FROM sessions"), 1);
        assert_eq!(count("SELECT COUNT(*) FROM traces"), 1);
        assert_eq!(count("SELECT COUNT(*) FROM launches"), 1);
        assert_eq!(count("SELECT COUNT(*) FROM session_stats"), 1);
        assert_eq!(
            count(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'trigger' AND name LIKE 'trg_trace_changes_sessions_%'"
            ),
            3
        );
        assert_eq!(
            count(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'index' AND name IN ('sessions_last_seen', 'sessions_project')"
            ),
            2
        );
        assert_eq!(count("SELECT COUNT(*) FROM pragma_foreign_key_check"), 0);
        let parent: String = conn
            .query_row(
                "SELECT \"table\" FROM pragma_foreign_key_list('traces') WHERE \"from\" = 'session_key'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(
            parent, "sessions",
            "children still point at the rebuilt table"
        );
        // the new provider is admitted, an unknown one still refused
        conn.execute(
            "INSERT INTO sessions (key, provider, session_id, first_seen_ns, last_seen_ns) VALUES ('opencode:ses_1', 'opencode', 'ses_1', 1, 1)",
            [],
        )
        .unwrap();
        assert!(
            conn.execute(
                "INSERT INTO sessions (key, provider, session_id, first_seen_ns, last_seen_ns) VALUES ('other:1', 'other', '1', 1, 1)",
                [],
            )
            .is_err()
        );
    }

    #[test]
    fn v27_rebuilds_sessions_for_muse_and_replays() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.db");
        {
            let mut store = open_temp(dir.path());
            store
                .apply(&[
                    StoreOp::Launch(launch("l1")),
                    StoreOp::Trace(trace("t1", TraceStatus::Open, None)),
                    StoreOp::Observation(observation("o1", None)),
                ])
                .unwrap();
        }
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch("PRAGMA user_version = 26;").unwrap();
        drop(conn);
        let store = open_temp(dir.path());
        let conn = store.conn();
        let count = |sql: &str| -> i64 { conn.query_row(sql, [], |r| r.get(0)).unwrap() };
        assert_eq!(count("SELECT COUNT(*) FROM sessions"), 1);
        assert_eq!(count("SELECT COUNT(*) FROM traces"), 1);
        assert_eq!(count("SELECT COUNT(*) FROM launches"), 1);
        assert_eq!(count("SELECT COUNT(*) FROM session_stats"), 1);
        assert_eq!(
            count(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'trigger' AND name LIKE 'trg_trace_changes_sessions_%'"
            ),
            3
        );
        assert_eq!(
            count(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'index' AND name IN ('sessions_last_seen', 'sessions_project')"
            ),
            2
        );
        assert_eq!(count("SELECT COUNT(*) FROM pragma_foreign_key_check"), 0);
        conn.execute(
            "INSERT INTO sessions (key, provider, session_id, first_seen_ns, last_seen_ns) VALUES ('muse:ses_1', 'muse', 'ses_1', 1, 1)",
            [],
        )
        .unwrap();
        assert!(
            conn.execute(
                "INSERT INTO sessions (key, provider, session_id, first_seen_ns, last_seen_ns) VALUES ('other:1', 'other', '1', 1, 1)",
                [],
            )
            .is_err()
        );
    }

    #[test]
    fn v29_rebuilds_sessions_for_cursor_and_replays() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.db");
        {
            let mut store = open_temp(dir.path());
            store
                .apply(&[
                    StoreOp::Launch(launch("l1")),
                    StoreOp::Trace(trace("t1", TraceStatus::Open, None)),
                    StoreOp::Observation(observation("o1", None)),
                ])
                .unwrap();
        }
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch("PRAGMA user_version = 28;").unwrap();
        drop(conn);
        let store = open_temp(dir.path());
        let conn = store.conn();
        let count = |sql: &str| -> i64 { conn.query_row(sql, [], |r| r.get(0)).unwrap() };
        assert_eq!(count("SELECT COUNT(*) FROM sessions"), 1);
        assert_eq!(count("SELECT COUNT(*) FROM traces"), 1);
        assert_eq!(count("SELECT COUNT(*) FROM launches"), 1);
        assert_eq!(count("SELECT COUNT(*) FROM session_stats"), 1);
        assert_eq!(
            count(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'trigger' AND name LIKE 'trg_trace_changes_sessions_%'"
            ),
            3
        );
        assert_eq!(
            count(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'index' AND name IN ('sessions_last_seen', 'sessions_project')"
            ),
            2
        );
        assert_eq!(count("SELECT COUNT(*) FROM pragma_foreign_key_check"), 0);
        conn.execute(
            "INSERT INTO sessions (key, provider, session_id, first_seen_ns, last_seen_ns) VALUES ('cursor:chat_1', 'cursor', 'chat_1', 1, 1)",
            [],
        )
        .unwrap();
        assert!(
            conn.execute(
                "INSERT INTO sessions (key, provider, session_id, first_seen_ns, last_seen_ns) VALUES ('other:1', 'other', '1', 1, 1)",
                [],
            )
            .is_err()
        );
    }

    #[test]
    fn v10_store_is_accepted_when_its_trace_schema_matches_v9() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.db");
        {
            let mut store = open_temp(dir.path());
            store.apply(&[StoreOp::Launch(launch("v10"))]).unwrap();
        }
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch("PRAGMA user_version = 10;").unwrap();
        drop(conn);

        let store = open_temp(dir.path());
        let launches: i64 = store
            .conn()
            .query_row("SELECT COUNT(*) FROM launches WHERE id = 'v10'", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(launches, 1, "existing trace data remains readable");
        let version: i32 = store
            .conn()
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(version, schema::SCHEMA_VERSION);
    }

    #[test]
    fn v1_store_migrates_to_v2_and_accepts_hook_events() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.db");
        // a store as the previous release left it: v1 schema only
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(&format!(
                "BEGIN;\n{}\nPRAGMA user_version = 1;\nCOMMIT;",
                schema::MIGRATIONS[0]
            ))
            .unwrap();
        }
        // the hook sink refuses a v1 store instead of guessing
        let err = open_hook_sink(&path, Duration::from_millis(50))
            .err()
            .unwrap();
        assert!(err.contains("predates"), "{err}");
        let store = open_temp(dir.path());
        let version: i32 = store
            .conn()
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(
            version,
            schema::SCHEMA_VERSION,
            "a v1 store migrates all the way up"
        );
        // and the read-only path migrates in place without a run row
        assert!(
            !migrate_in_place(&path).unwrap(),
            "already current: nothing to do"
        );
        assert!(!migrate_in_place(Path::new("/nonexistent/traces.db")).unwrap());
        drop(store);
        let sink = open_hook_sink(&path, Duration::from_millis(50)).unwrap();
        let ev = crate::tracing::hooks::parse(
            crate::tracing::hooks::HookSource::Claude,
            None,
            &serde_json::json!({"session_id":"s1","hook_event_name":"PostToolUse","tool_name":"Bash","tool_use_id":"t1","tool_response":"ok"}),
            &crate::tracing::hooks::ContentPolicy::full(),
            5_000,
            Some("l1".into()),
        )
        .unwrap();
        assert!(insert_hook_event(&sink, &ev).unwrap());
        assert!(!insert_hook_event(&sink, &ev).unwrap(), "same key: ignored");
        let (n, payload): (i64, String) = sink
            .query_row("SELECT COUNT(*), MAX(payload) FROM hook_events", [], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .unwrap();
        assert_eq!(n, 1);
        assert!(payload.contains("\"tool_result\":\"ok\""));
        // prune covers hook rows
        let store = open_temp(dir.path());
        let counts = store.prune(10_000, true).unwrap();
        assert_eq!(counts.hook_events, 1);
        store.prune(10_000, false).unwrap();
        let n: i64 = store
            .conn()
            .query_row("SELECT COUNT(*) FROM hook_events", [], |r| r.get(0))
            .unwrap();
        assert_eq!(n, 0);
    }

    #[test]
    fn upserts_are_idempotent_and_never_erase() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = open_temp(dir.path());
        let ops = vec![
            StoreOp::Launch(launch("l1")),
            StoreOp::Trace(trace("t1", TraceStatus::Open, None)),
            StoreOp::Observation(observation("o1", None)),
        ];
        assert_eq!(store.apply(&ops).unwrap(), 0);
        assert_eq!(store.apply(&ops).unwrap(), 0);
        let count = |sql: &str| -> i64 { store.conn().query_row(sql, [], |r| r.get(0)).unwrap() };
        assert_eq!(count("SELECT COUNT(*) FROM traces"), 1);
        assert_eq!(count("SELECT COUNT(*) FROM observations"), 1);
        assert_eq!(
            count("SELECT COUNT(*) FROM sessions"),
            1,
            "minimal session row auto-created"
        );
        // priced at write time
        let cost: f64 = store
            .conn()
            .query_row(
                "SELECT total_cost_usd FROM observations WHERE id = 'o1'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert!((cost - 4.5).abs() < 1e-9, "{cost}");
        let model_id: String = store
            .conn()
            .query_row(
                "SELECT model_id FROM observations WHERE id = 'o1'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(model_id, "claude-sonnet-4-5");
        // close the turn with LESS information: nothing erased, end set
        let mut closed = trace("t1", TraceStatus::Closed, Some(5_000));
        closed.input = None;
        closed.output = Some("done".into());
        store.apply(&[StoreOp::Trace(closed)]).unwrap();
        let (status, input, output, end): (String, Option<String>, Option<String>, Option<i64>) =
            store
                .conn()
                .query_row(
                    "SELECT status, input, output, end_ns FROM traces WHERE id = 't1'",
                    [],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                )
                .unwrap();
        assert_eq!(status, "closed");
        assert_eq!(input.as_deref(), Some("hello"));
        assert_eq!(output.as_deref(), Some("done"));
        assert_eq!(end, Some(5_000));
        // launch end update keeps start facts
        let mut ended = launch("l1");
        ended.ended_ns = Some(9_000);
        ended.termination = Some("exit".into());
        ended.exit_code = Some(0);
        ended.session_key = Some("claude:s1".into());
        store.apply(&[StoreOp::Launch(ended)]).unwrap();
        let (term, code, key): (String, i64, String) = store
            .conn()
            .query_row(
                "SELECT termination, exit_code, session_key FROM launches WHERE id = 'l1'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert_eq!(
            (term.as_str(), code, key.as_str()),
            ("exit", 0, "claude:s1")
        );
        // session title: first write wins
        let session = |title: &str| {
            StoreOp::Session(SessionRow {
                key: "claude:s1".into(),
                provider: "claude".into(),
                session_id: "s1".into(),
                user_id: None,
                cwd: Some("/proj".into()),
                project_slug: None,
                transcript_path: None,
                title: Some(title.into()),
                seen_ns: 2_000,
                extra: Some(serde_json::json!({"model": "m"})),
            })
        };
        store.apply(&[session("first"), session("second")]).unwrap();
        let (title, extra): (String, String) = store
            .conn()
            .query_row(
                "SELECT title, extra FROM sessions WHERE key = 'claude:s1'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(title, "first");
        assert!(extra.contains("\"model\":\"m\""));
        // views
        let (turns, total_cost): (i64, f64) = store
            .conn()
            .query_row(
                "SELECT turn_count, total_cost_usd FROM session_stats WHERE key = 'claude:s1'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(turns, 1);
        assert!((total_cost - 4.5).abs() < 1e-9);
        // FTS sees the content
        let hits: i64 = store
            .conn()
            .query_row(
                "SELECT COUNT(*) FROM traces_fts WHERE traces_fts MATCH 'hello'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(hits, 1);
    }

    #[test]
    fn rejected_rows_are_counted_but_the_batch_commits() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = open_temp(dir.path());
        // observation for a trace that does not exist violates the FK
        let ops = vec![
            StoreOp::Launch(launch("l1")),
            StoreOp::Observation(observation("orphan", Some(2_000))),
        ];
        assert_eq!(store.apply(&ops).unwrap(), 1);
        assert_eq!(store.op_failures, 1);
        let n: i64 = store
            .conn()
            .query_row("SELECT COUNT(*) FROM launches", [], |r| r.get(0))
            .unwrap();
        assert_eq!(n, 1);
    }

    #[test]
    fn recovery_sweep_closes_only_stale_runs() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.db");
        {
            let mut store = open_temp(dir.path());
            store
                .apply(&[
                    StoreOp::Launch(launch("l1")),
                    StoreOp::Trace(trace("t1", TraceStatus::Open, None)),
                    StoreOp::Observation(observation("o1", None)),
                ])
                .unwrap();
            // simulate a crash: no end_run
        }
        // a second process opening right away: run-1 still "alive" (fresh heartbeat)
        let opts = |run: &str| OpenOptions {
            prices: PriceTable::empty(),
            run_id: run.into(),
            retention_days: 0,
            agent_mux_version: "test".into(),
        };
        let store = open_rw(&path, opts("run-2")).unwrap();
        let status: String = store
            .conn()
            .query_row("SELECT status FROM traces WHERE id = 't1'", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(status, "open", "fresh heartbeat must not be swept");
        drop(store);
        // age the heartbeat past the staleness window
        let conn = Connection::open(&path).unwrap();
        conn.execute(
            "UPDATE runs SET heartbeat_ns = heartbeat_ns - ?1 WHERE id = 'run-1'",
            params![STALE_RUN_NS * 2],
        )
        .unwrap();
        drop(conn);
        let store = open_rw(&path, opts("run-3")).unwrap();
        let (status, closed_by): (String, Option<String>) = store
            .conn()
            .query_row(
                "SELECT status, closed_by FROM traces WHERE id = 't1'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(status, "closed");
        assert_eq!(closed_by.as_deref(), Some("recovery"));
        let term: String = store
            .conn()
            .query_row(
                "SELECT termination FROM launches WHERE id = 'l1'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(term, "crash");
        let end: Option<i64> = store
            .conn()
            .query_row("SELECT end_ns FROM observations WHERE id = 'o1'", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert!(end.is_some());
    }

    #[test]
    fn prune_cascades_and_recost_recomputes() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = open_temp(dir.path());
        store
            .apply(&[
                StoreOp::Launch(launch("l1")),
                StoreOp::Trace(trace("t1", TraceStatus::Closed, Some(2_000))),
                StoreOp::Observation(observation("o1", Some(2_000))),
            ])
            .unwrap();
        let dry = store.prune(10_000, true).unwrap();
        assert_eq!((dry.traces, dry.observations), (1, 1));
        let n: i64 = store
            .conn()
            .query_row("SELECT COUNT(*) FROM traces", [], |r| r.get(0))
            .unwrap();
        assert_eq!(n, 1, "dry run deletes nothing");
        // recost against an empty table: everything becomes unpriced
        store.prices = PriceTable::empty();
        let (changed, unpriced) = store.recost().unwrap();
        assert_eq!((changed, unpriced), (1, 1));
        let cost: Option<f64> = store
            .conn()
            .query_row(
                "SELECT total_cost_usd FROM observations WHERE id = 'o1'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert!(cost.is_none());
        let counts = store.prune(10_000, false).unwrap();
        assert_eq!(counts.traces, 1);
        let n: i64 = store
            .conn()
            .query_row("SELECT COUNT(*) FROM observations", [], |r| r.get(0))
            .unwrap();
        assert_eq!(n, 0);
        let n: i64 = store
            .conn()
            .query_row("SELECT COUNT(*) FROM sessions", [], |r| r.get(0))
            .unwrap();
        assert_eq!(n, 0);
    }

    #[test]
    fn the_fts_update_triggers_fire_only_when_the_text_changed() {
        let dir = tempfile::tempdir().unwrap();
        let store = open_temp(dir.path());
        for name in ["observations_fts_au", "traces_fts_au"] {
            let sql: String = store
                .conn()
                .query_row(
                    "SELECT sql FROM sqlite_master WHERE type = 'trigger' AND name = ?1",
                    params![name],
                    |r| r.get(0),
                )
                .unwrap();
            assert!(
                sql.contains("WHEN old.input IS NOT new.input"),
                "{name}: {sql}"
            );
        }
    }

    #[test]
    fn the_change_feed_is_trimmed_to_its_last_rows() {
        let dir = tempfile::tempdir().unwrap();
        let store = open_temp(dir.path());
        for i in 0..40 {
            store
                .conn()
                .execute(
                    "INSERT INTO trace_changes (entity_kind, entity_id, operation) VALUES ('session', ?1, 'insert')",
                    params![format!("s{i}")],
                )
                .unwrap();
        }
        let removed = trim_change_feed(store.conn(), 10).unwrap();
        assert_eq!(removed, 30);
        let (left, max): (i64, i64) = store
            .conn()
            .query_row("SELECT COUNT(*), MAX(seq) FROM trace_changes", [], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .unwrap();
        assert_eq!(left, 10, "the newest rows stay");
        assert_eq!(max, 40, "the sequence keeps counting");
    }

    #[test]
    fn the_wake_socket_sits_next_to_the_store_and_a_poke_without_it_is_nothing() {
        let db = std::path::Path::new("/tmp/x/traces.db");
        assert_eq!(
            wake_socket_path(db),
            std::path::PathBuf::from("/tmp/x/traces.db.wake")
        );
        let dir = tempfile::tempdir().unwrap();
        poke_wake(&dir.path().join("traces.db"));
    }

    #[test]
    fn v24_backfills_the_gate_mode_from_the_old_flag_and_replays_harmlessly() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.db");
        {
            let store = open_temp(dir.path());
            store
                .conn()
                .execute_batch(
                    "INSERT INTO swarms (id, workspace, goal, status, planner_harness, max_workers, isolation, gate, started_ns, updated_ns)
                     VALUES ('swarm-a', '/ws', 'g', 'review', 'claude', 2, 'shared', 1, 1, 1),
                            ('swarm-b', '/ws', 'g', 'running', 'claude', 2, 'shared', 0, 1, 1);
                     DELETE FROM swarm_settings;",
                )
                .unwrap();
        }
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch("PRAGMA user_version = 23;").unwrap();
        drop(conn);
        let store = open_temp(dir.path());
        let conn = store.conn();
        let mode = |id: &str| -> String {
            conn.query_row(
                "SELECT gate_mode FROM swarm_settings WHERE swarm_id = ?1",
                [id],
                |r| r.get(0),
            )
            .unwrap()
        };
        assert_eq!(mode("swarm-a"), "chat");
        assert_eq!(mode("swarm-b"), "off");
        let count = |sql: &str| -> i64 { conn.query_row(sql, [], |r| r.get(0)).unwrap() };
        for t in [
            "swarm_settings",
            "swarm_dispatch",
            "swarm_decisions",
            "swarm_events",
        ] {
            assert_eq!(
                count(&format!(
                    "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = '{t}'"
                )),
                1,
                "{t}"
            );
        }
        // run again from v23: the settings rows are kept, nothing duplicates
        drop(store);
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch("PRAGMA user_version = 23;").unwrap();
        drop(conn);
        let store = open_temp(dir.path());
        let conn = store.conn();
        let count = |sql: &str| -> i64 { conn.query_row(sql, [], |r| r.get(0)).unwrap() };
        assert_eq!(count("SELECT COUNT(*) FROM swarm_settings"), 2);
        assert_eq!(count("SELECT COUNT(*) FROM pragma_foreign_key_check"), 0);
    }
}
