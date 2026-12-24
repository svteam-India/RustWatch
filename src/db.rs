//! SQLite storage for users (RBAC) and cameras, using bundled SQLite.

use crate::camera::CameraKind;
use rusqlite::{params, Connection, OptionalExtension};
use std::path::Path;

/// Role-based access control levels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    Admin,
    Operator,
    Viewer,
}

impl Role {
    pub fn as_str(self) -> &'static str {
        match self {
            Role::Admin => "Admin",
            Role::Operator => "Operator",
            Role::Viewer => "Viewer",
        }
    }

    pub fn from_str(s: &str) -> Option<Role> {
        match s {
            "Admin" => Some(Role::Admin),
            "Operator" => Some(Role::Operator),
            "Viewer" => Some(Role::Viewer),
            _ => None,
        }
    }

    /// Add/remove cameras and see raw RTSP URLs.
    pub fn can_manage_cameras(self) -> bool {
        matches!(self, Role::Admin)
    }

    /// Take snapshots and toggle recording (Admin and Operator).
    pub fn can_operate(self) -> bool {
        matches!(self, Role::Admin | Role::Operator)
    }
}

impl std::fmt::Display for Role {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone)]
pub struct User {
    pub username: String,
    pub role: Role,
}

#[derive(Debug, Clone)]
pub struct UserRecord {
    pub username: String,
    pub role: Role,
    pub created_at: String,
}

#[derive(Debug, Clone)]
pub struct CameraRecord {
    pub id: i64,
    pub name: String,
    pub kind: CameraKind,
    pub source: String,
    pub ptz_url: String,
}

#[derive(Debug, Clone)]
#[allow(dead_code)]
pub struct CameraEvent {
    pub camera_id: i64,
    pub camera_name: String,
    pub event: String,
    pub created_at: String,
}

#[derive(Debug, Clone)]
pub struct AuditEntry {
    pub username: String,
    pub action: String,
    pub detail: String,
    pub created_at: String,
}

/// Local SQLite database handle. Used from the UI thread only.
pub struct Database {
    conn: Connection,
}

impl Database {
    pub fn open(path: impl AsRef<Path>) -> rusqlite::Result<Self> {
        let conn = Connection::open(path)?;
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             CREATE TABLE IF NOT EXISTS users (
                 id            INTEGER PRIMARY KEY AUTOINCREMENT,
                 username      TEXT NOT NULL UNIQUE,
                 password_hash TEXT NOT NULL,
                 role          TEXT NOT NULL,
                 created_at    TEXT NOT NULL DEFAULT (datetime('now'))
             );
             CREATE TABLE IF NOT EXISTS cameras (
                 id         INTEGER PRIMARY KEY AUTOINCREMENT,
                 name       TEXT NOT NULL,
                 kind       TEXT NOT NULL,
                 source     TEXT NOT NULL,
                 ptz_url    TEXT NOT NULL DEFAULT '',
                 created_at TEXT NOT NULL DEFAULT (datetime('now'))
             );
             CREATE TABLE IF NOT EXISTS settings (
                 key   TEXT PRIMARY KEY,
                 value TEXT NOT NULL
             );
             CREATE TABLE IF NOT EXISTS audit_log (
                 id         INTEGER PRIMARY KEY AUTOINCREMENT,
                 username   TEXT NOT NULL,
                 action     TEXT NOT NULL,
                 detail     TEXT NOT NULL,
                 created_at TEXT NOT NULL DEFAULT (datetime('now'))
             );
             CREATE TABLE IF NOT EXISTS camera_events (
                 id          INTEGER PRIMARY KEY AUTOINCREMENT,
                 camera_id   INTEGER NOT NULL,
                 camera_name TEXT NOT NULL,
                 event       TEXT NOT NULL,
                 created_at  TEXT NOT NULL DEFAULT (datetime('now'))
             );",
        )?;
        let _ = conn.execute(
            "ALTER TABLE cameras ADD COLUMN ptz_url TEXT NOT NULL DEFAULT ''",
            [],
        );
        Ok(Self { conn })
    }

    pub fn log_action(
        &self,
        username: &str,
        action: &str,
        detail: &str,
    ) -> rusqlite::Result<()> {
        self.conn.execute(
            "INSERT INTO audit_log (username, action, detail) VALUES (?1, ?2, ?3)",
            params![username, action, detail],
        )?;
        Ok(())
    }

    pub fn audit_entries(&self, limit: i64) -> rusqlite::Result<Vec<AuditEntry>> {
        let mut stmt = self.conn.prepare(
            "SELECT username, action, detail, created_at FROM audit_log
             ORDER BY id DESC LIMIT ?1",
        )?;
        let rows = stmt.query_map(params![limit], |row| {
            Ok(AuditEntry {
                username: row.get(0)?,
                action: row.get(1)?,
                detail: row.get(2)?,
                created_at: row.get(3)?,
            })
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    /// Record a connect/disconnect event for one camera.
    pub fn log_camera_event(
        &self,
        camera_id: i64,
        camera_name: &str,
        event: &str,
    ) -> rusqlite::Result<()> {
        self.conn.execute(
            "INSERT INTO camera_events (camera_id, camera_name, event) VALUES (?1, ?2, ?3)",
            params![camera_id, camera_name, event],
        )?;
        // Keep the history table small: drop events older than 30 days.
        let _ = self.conn.execute(
            "DELETE FROM camera_events WHERE created_at < datetime('now', '-30 days')",
            [],
        );
        Ok(())
    }

    /// Camera status history, newest first. Pass `None` for all cameras.
    pub fn camera_events(
        &self,
        camera_id: Option<i64>,
        limit: i64,
    ) -> rusqlite::Result<Vec<CameraEvent>> {
        let out = match camera_id {
            Some(id) => {
                let mut stmt = self.conn.prepare(
                    "SELECT camera_id, camera_name, event, created_at FROM camera_events
                     WHERE camera_id = ?1 ORDER BY id DESC LIMIT ?2",
                )?;
                let rows = stmt.query_map(params![id, limit], |row| {
                    Ok(CameraEvent {
                        camera_id: row.get(0)?,
                        camera_name: row.get(1)?,
                        event: row.get(2)?,
                        created_at: row.get(3)?,
                    })
                })?;
                rows.collect::<Result<Vec<_>, _>>()?
            }
            None => {
                let mut stmt = self.conn.prepare(
                    "SELECT camera_id, camera_name, event, created_at FROM camera_events
                     ORDER BY id DESC LIMIT ?1",
                )?;
                let rows = stmt.query_map(params![limit], |row| {
                    Ok(CameraEvent {
                        camera_id: row.get(0)?,
                        camera_name: row.get(1)?,
                        event: row.get(2)?,
                        created_at: row.get(3)?,
                    })
                })?;
                rows.collect::<Result<Vec<_>, _>>()?
            }
        };
        Ok(out)
    }

    pub fn setting(&self, key: &str) -> rusqlite::Result<Option<String>> {
        self.conn
            .query_row(
                "SELECT value FROM settings WHERE key = ?1",
                params![key],
                |row| row.get(0),
            )
            .optional()
    }

    pub fn set_setting(&self, key: &str, value: &str) -> rusqlite::Result<()> {
        self.conn.execute(
            "INSERT INTO settings (key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![key, value],
        )?;
        Ok(())
    }

    pub fn user_count(&self) -> rusqlite::Result<i64> {
        self.conn
            .query_row("SELECT COUNT(*) FROM users", [], |row| row.get(0))
    }

    pub fn create_user(
        &self,
        username: &str,
        password_hash: &str,
        role: Role,
    ) -> rusqlite::Result<User> {
        self.conn.execute(
            "INSERT INTO users (username, password_hash, role) VALUES (?1, ?2, ?3)",
            params![username, password_hash, role.as_str()],
        )?;
        Ok(User {
            username: username.to_string(),
            role,
        })
    }

    /// All users, oldest first, without password hashes.
    pub fn users(&self) -> rusqlite::Result<Vec<UserRecord>> {
        let mut stmt = self
            .conn
            .prepare("SELECT username, role, created_at FROM users ORDER BY id ASC")?;
        let rows = stmt.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (username, role, created_at) = row?;
            out.push(UserRecord {
                username,
                role: Role::from_str(&role).unwrap_or(Role::Viewer),
                created_at,
            });
        }
        Ok(out)
    }

    /// Find a user by name and return the user plus the stored password hash.
    pub fn find_user(&self, username: &str) -> rusqlite::Result<Option<(User, String)>> {
        let row = self
            .conn
            .query_row(
                "SELECT username, role, password_hash FROM users WHERE username = ?1",
                params![username],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                    ))
                },
            )
            .optional()?;
        Ok(row.and_then(|(username, role, hash)| {
            Role::from_str(&role).map(|role| (User { username, role }, hash))
        }))
    }

    pub fn add_camera(
        &self,
        name: &str,
        kind: CameraKind,
        source: &str,
        ptz_url: &str,
    ) -> rusqlite::Result<CameraRecord> {
        self.conn.execute(
            "INSERT INTO cameras (name, kind, source, ptz_url) VALUES (?1, ?2, ?3, ?4)",
            params![name, kind.as_str(), source, ptz_url],
        )?;
        Ok(CameraRecord {
            id: self.conn.last_insert_rowid(),
            name: name.to_string(),
            kind,
            source: source.to_string(),
            ptz_url: ptz_url.to_string(),
        })
    }

    pub fn update_camera(
        &self,
        id: i64,
        name: &str,
        kind: CameraKind,
        source: &str,
        ptz_url: &str,
    ) -> rusqlite::Result<()> {
        self.conn.execute(
            "UPDATE cameras SET name = ?1, kind = ?2, source = ?3, ptz_url = ?4 WHERE id = ?5",
            params![name, kind.as_str(), source, ptz_url, id],
        )?;
        Ok(())
    }

    pub fn remove_camera(&self, id: i64) -> rusqlite::Result<()> {
        self.conn
            .execute("DELETE FROM cameras WHERE id = ?1", params![id])?;
        Ok(())
    }

    pub fn cameras(&self) -> rusqlite::Result<Vec<CameraRecord>> {
        let mut stmt = self
            .conn
            .prepare("SELECT id, name, kind, source, ptz_url FROM cameras ORDER BY id ASC")?;
        let rows = stmt.query_map([], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
            ))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (id, name, kind, source, ptz_url) = row?;
            out.push(CameraRecord {
                id,
                name,
                kind: CameraKind::from_str(&kind).unwrap_or(CameraKind::TestPattern),
                source,
                ptz_url,
            });
        }
        Ok(out)
    }
}
