//! SQLite persistence (shares, samba connections, notifications, peers).
//!
//! Table/column names follow the GORM models of the Go service
//! (`o_shares`, `o_connections`, `o_notify`, `o_peer_drive`) so an existing
//! CasaOS database can be reused as-is.

use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard};

use anyhow::{Context, Result};
use rusqlite::{params, Connection as SqlConnection, OptionalExtension};
use serde_json::{json, Value};

use crate::models::{AppNotify, Connection, Share};

#[derive(Clone)]
pub struct Db {
    conn: Arc<Mutex<SqlConnection>>,
}

impl Db {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("cannot create {}", parent.display()))?;
        }
        let conn = SqlConnection::open(path)
            .with_context(|| format!("cannot open sqlite database {}", path.display()))?;
        conn.busy_timeout(std::time::Duration::from_secs(10))?;
        let _ = conn.pragma_update(None, "journal_mode", "WAL");
        let db = Self {
            conn: Arc::new(Mutex::new(conn)),
        };
        db.migrate()?;
        Ok(db)
    }

    fn lock(&self) -> MutexGuard<'_, SqlConnection> {
        self.conn
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn migrate(&self) -> Result<()> {
        let conn = self.lock();
        conn.execute_batch(
            r#"
            CREATE TABLE IF NOT EXISTS o_shares (
                id        INTEGER PRIMARY KEY AUTOINCREMENT,
                anonymous INTEGER NOT NULL DEFAULT 1,
                path      TEXT NOT NULL,
                name      TEXT NOT NULL DEFAULT '',
                updated   INTEGER NOT NULL DEFAULT 0,
                created   INTEGER NOT NULL DEFAULT 0
            );
            CREATE TABLE IF NOT EXISTS o_connections (
                id          INTEGER PRIMARY KEY AUTOINCREMENT,
                updated     INTEGER NOT NULL DEFAULT 0,
                created     INTEGER NOT NULL DEFAULT 0,
                username    TEXT NOT NULL DEFAULT '',
                password    TEXT NOT NULL DEFAULT '',
                host        TEXT NOT NULL DEFAULT '',
                port        TEXT NOT NULL DEFAULT '445',
                status      TEXT NOT NULL DEFAULT '',
                directories TEXT NOT NULL DEFAULT '',
                mount_point TEXT NOT NULL DEFAULT ''
            );
            CREATE TABLE IF NOT EXISTS o_notify (
                custom_id  TEXT PRIMARY KEY,
                id         TEXT NOT NULL DEFAULT '',
                state      INTEGER NOT NULL DEFAULT 0,
                message    TEXT NOT NULL DEFAULT '',
                created_at TEXT NOT NULL DEFAULT '',
                updated_at TEXT NOT NULL DEFAULT '',
                type       INTEGER NOT NULL DEFAULT 0,
                icon       TEXT NOT NULL DEFAULT '',
                name       TEXT NOT NULL DEFAULT '',
                class      INTEGER NOT NULL DEFAULT 0
            );
            CREATE TABLE IF NOT EXISTS o_peer_drive (
                id         TEXT PRIMARY KEY,
                name       TEXT NOT NULL DEFAULT '',
                ip         TEXT NOT NULL DEFAULT '',
                mac        TEXT NOT NULL DEFAULT '',
                user_agent TEXT NOT NULL DEFAULT '',
                created    INTEGER NOT NULL DEFAULT 0,
                updated    INTEGER NOT NULL DEFAULT 0
            );
            "#,
        )?;
        Ok(())
    }

    // ---------------------------------------------------------------- shares

    pub fn list_shares(&self) -> Result<Vec<Share>> {
        let conn = self.lock();
        let mut stmt = conn.prepare("SELECT id, anonymous, path FROM o_shares ORDER BY id ASC")?;
        let rows = stmt.query_map([], |row| {
            Ok(Share {
                id: row.get(0)?,
                anonymous: row.get::<_, i64>(1)? != 0,
                path: row.get(2)?,
            })
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    pub fn shares_by_path(&self, path: &str) -> Result<Vec<Share>> {
        let conn = self.lock();
        let mut stmt = conn.prepare("SELECT id, anonymous, path FROM o_shares WHERE path = ?1")?;
        let rows = stmt.query_map(params![path], |row| {
            Ok(Share {
                id: row.get(0)?,
                anonymous: row.get::<_, i64>(1)? != 0,
                path: row.get(2)?,
            })
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    pub fn create_share(&self, path: &str, name: &str, anonymous: bool) -> Result<i64> {
        let conn = self.lock();
        let now = chrono::Utc::now().timestamp();
        conn.execute(
            "INSERT INTO o_shares (anonymous, path, name, updated, created) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![if anonymous { 1i64 } else { 0i64 }, path, name, now, now],
        )?;
        Ok(conn.last_insert_rowid())
    }

    pub fn delete_share(&self, id: i64) -> Result<()> {
        let conn = self.lock();
        conn.execute("DELETE FROM o_shares WHERE id = ?1", params![id])?;
        Ok(())
    }

    // ----------------------------------------------------------- connections

    pub fn list_connections(&self) -> Result<Vec<Connection>> {
        let conn = self.lock();
        let mut stmt = conn.prepare(
            "SELECT id, username, host, port, mount_point FROM o_connections ORDER BY id ASC",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok(Connection {
                id: row.get(0)?,
                username: row.get(1)?,
                password: None,
                host: row.get(2)?,
                port: row.get(3)?,
                mount_point: row.get(4)?,
            })
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    pub fn connection_by_host(&self, host: &str) -> Result<Option<Connection>> {
        let conn = self.lock();
        let mut stmt = conn.prepare(
            "SELECT id, username, host, port, mount_point FROM o_connections WHERE host = ?1 LIMIT 1",
        )?;
        Ok(stmt
            .query_row(params![host], |row| {
                Ok(Connection {
                    id: row.get(0)?,
                    username: row.get(1)?,
                    password: None,
                    host: row.get(2)?,
                    port: row.get(3)?,
                    mount_point: row.get(4)?,
                })
            })
            .optional()?)
    }

    /// Returns the full row including the stored password (needed to unmount).
    pub fn connection_credentials(
        &self,
        id: i64,
    ) -> Result<Option<(String, String, String, String)>> {
        let conn = self.lock();
        let mut stmt =
            conn.prepare("SELECT username, password, host, port FROM o_connections WHERE id = ?1")?;
        Ok(stmt
            .query_row(params![id], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
            })
            .optional()?)
    }

    pub fn create_connection(
        &self,
        username: &str,
        password: &str,
        host: &str,
        port: &str,
        directories: &str,
        mount_point: &str,
    ) -> Result<i64> {
        let conn = self.lock();
        let now = chrono::Utc::now().timestamp();
        conn.execute(
            "INSERT INTO o_connections (updated, created, username, password, host, port, status, directories, mount_point)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, '', ?7, ?8)",
            params![now, now, username, password, host, port, directories, mount_point],
        )?;
        Ok(conn.last_insert_rowid())
    }

    pub fn delete_connection(&self, id: i64) -> Result<()> {
        let conn = self.lock();
        conn.execute("DELETE FROM o_connections WHERE id = ?1", params![id])?;
        Ok(())
    }

    // ----------------------------------------------------------------- peers

    pub fn list_peers(&self) -> Result<Vec<Value>> {
        let conn = self.lock();
        let mut stmt = conn.prepare(
            "SELECT id, name, ip, mac, user_agent FROM o_peer_drive ORDER BY created ASC",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok(json!({
                "id": row.get::<_, String>(0)?,
                "name": row.get::<_, String>(1)?,
                "ip": row.get::<_, String>(2)?,
                "mac": row.get::<_, String>(3)?,
                "user_agent": row.get::<_, String>(4)?,
            }))
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    // ----------------------------------------------------------- notifications

    pub fn add_notify(&self, n: &AppNotify) -> Result<()> {
        let conn = self.lock();
        conn.execute(
            "INSERT OR REPLACE INTO o_notify
             (custom_id, id, state, message, created_at, updated_at, type, icon, name, class)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![
                n.custom_id,
                n.id,
                n.state,
                n.message,
                n.created_at,
                n.updated_at,
                n.kind,
                n.icon,
                n.name,
                n.class
            ],
        )?;
        Ok(())
    }

    pub fn list_notify(&self, limit: i64) -> Result<Vec<AppNotify>> {
        let conn = self.lock();
        let mut stmt = conn.prepare(
            "SELECT state, message, created_at, updated_at, id, type, icon, name, class, custom_id
             FROM o_notify ORDER BY created_at DESC LIMIT ?1",
        )?;
        let rows = stmt.query_map(params![limit], |row| {
            Ok(AppNotify {
                state: row.get(0)?,
                message: row.get(1)?,
                created_at: row.get(2)?,
                updated_at: row.get(3)?,
                id: row.get(4)?,
                kind: row.get(5)?,
                icon: row.get(6)?,
                name: row.get(7)?,
                class: row.get(8)?,
                custom_id: row.get(9)?,
            })
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    pub fn mark_notify_read(&self, id: &str, state: i32) -> Result<()> {
        let conn = self.lock();
        conn.execute(
            "UPDATE o_notify SET state = ?1 WHERE custom_id = ?2 OR id = ?2",
            params![state, id],
        )?;
        Ok(())
    }

    pub fn delete_notify(&self, id: &str) -> Result<()> {
        let conn = self.lock();
        conn.execute(
            "DELETE FROM o_notify WHERE custom_id = ?1 OR id = ?1",
            params![id],
        )?;
        Ok(())
    }
}
