//! Embedded SQLite storage (WAL) replacing PostgreSQL.
//!
//! One row per file; the scene tree is stored as a Transit JSON blob in
//! `files.data_json`. Media bytes live in `assets/<storage-id>`.

use super::s3::S3Client;
use super::shapes::{self, new_uuid, now_ms};
use anyhow::{anyhow, Context, Result};
use rusqlite::{params, Connection, OptionalExtension};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

const SCHEMA_VERSION: i64 = 1;

pub struct Store {
    conn: Mutex<Connection>,
    pub assets_dir: PathBuf,
    pub s3: Option<S3Client>,
}

#[derive(Clone, Debug)]
pub struct Profile {
    pub id: String,
    pub email: String,
    pub fullname: String,
    pub theme: Option<String>,
    pub lang: Option<String>,
    pub props_json: String,
    pub created_at: i64,
    pub modified_at: i64,
    pub default_team_id: String,
    pub default_project_id: String,
}

#[derive(Clone, Debug)]
pub struct Team {
    pub id: String,
    pub name: String,
    pub features_json: String,
    pub created_at: i64,
    pub modified_at: i64,
    pub is_default: bool,
}

#[derive(Clone, Debug)]
pub struct Project {
    pub id: String,
    pub team_id: String,
    pub name: String,
    pub is_default: bool,
    pub created_at: i64,
    pub modified_at: i64,
}

#[derive(Clone, Debug)]
pub struct FileRow {
    pub id: String,
    pub project_id: String,
    pub team_id: String,
    pub name: String,
    pub revn: i64,
    pub vern: i64,
    pub version: i64,
    pub is_shared: bool,
    pub features_json: String,
    pub data_json: String,
    pub created_at: i64,
    pub modified_at: i64,
}

#[derive(Clone, Debug)]
pub struct ThreadRow {
    pub id: String,
    pub file_id: String,
    pub page_id: Option<String>,
    pub page_name: String,
    pub owner_id: String,
    pub position_x: f64,
    pub position_y: f64,
    pub frame_id: Option<String>,
    pub seqn: i64,
    pub is_resolved: bool,
    pub created_at: i64,
    pub modified_at: i64,
}

#[derive(Clone, Debug)]
pub struct CommentRow {
    pub id: String,
    pub thread_id: String,
    pub owner_id: String,
    pub content: String,
    pub created_at: i64,
    pub modified_at: i64,
}

#[derive(Clone, Debug)]
pub struct MediaRow {
    pub id: String,
    pub file_id: String,
    pub name: String,
    pub mtype: String,
    pub width: i64,
    pub height: i64,
    pub size: i64,
    pub media_id: String,
    pub thumbnail_id: Option<String>,
    pub is_local: bool,
    pub created_at: i64,
}

const DDL: &str = r#"
CREATE TABLE IF NOT EXISTS meta (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS profiles (
    id TEXT PRIMARY KEY,
    email TEXT NOT NULL UNIQUE,
    fullname TEXT NOT NULL,
    theme TEXT,
    lang TEXT,
    props_json TEXT NOT NULL DEFAULT '[]',
    created_at INTEGER NOT NULL,
    modified_at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS teams (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    features_json TEXT NOT NULL DEFAULT '[]',
    created_at INTEGER NOT NULL,
    modified_at INTEGER NOT NULL,
    deleted_at INTEGER
);
CREATE TABLE IF NOT EXISTS team_profiles (
    team_id TEXT NOT NULL,
    profile_id TEXT NOT NULL,
    is_owner INTEGER NOT NULL DEFAULT 1,
    is_admin INTEGER NOT NULL DEFAULT 1,
    can_edit INTEGER NOT NULL DEFAULT 1,
    created_at INTEGER NOT NULL,
    PRIMARY KEY (team_id, profile_id)
);
CREATE TABLE IF NOT EXISTS projects (
    id TEXT PRIMARY KEY,
    team_id TEXT NOT NULL,
    name TEXT NOT NULL,
    is_default INTEGER NOT NULL DEFAULT 0,
    is_pinned INTEGER NOT NULL DEFAULT 0,
    created_at INTEGER NOT NULL,
    modified_at INTEGER NOT NULL,
    deleted_at INTEGER
);
CREATE TABLE IF NOT EXISTS files (
    id TEXT PRIMARY KEY,
    project_id TEXT NOT NULL,
    team_id TEXT NOT NULL,
    name TEXT NOT NULL,
    revn INTEGER NOT NULL DEFAULT 0,
    vern INTEGER NOT NULL DEFAULT 0,
    version INTEGER NOT NULL DEFAULT 67,
    is_shared INTEGER NOT NULL DEFAULT 0,
    thumbnail_id TEXT,
    features_json TEXT NOT NULL,
    data_json TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    modified_at INTEGER NOT NULL,
    deleted_at INTEGER
);
CREATE INDEX IF NOT EXISTS files_project_idx ON files(project_id);
CREATE TABLE IF NOT EXISTS file_changes (
    id TEXT PRIMARY KEY,
    file_id TEXT NOT NULL,
    revn INTEGER NOT NULL,
    session_id TEXT,
    changes_json TEXT NOT NULL,
    created_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS file_changes_file_idx ON file_changes(file_id);
CREATE TABLE IF NOT EXISTS media (
    id TEXT PRIMARY KEY,
    file_id TEXT NOT NULL,
    name TEXT NOT NULL,
    mtype TEXT NOT NULL,
    width INTEGER NOT NULL,
    height INTEGER NOT NULL,
    size INTEGER NOT NULL,
    media_id TEXT NOT NULL,
    thumbnail_id TEXT,
    is_local INTEGER NOT NULL DEFAULT 1,
    created_at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS blobs (
    id TEXT PRIMARY KEY,
    mtype TEXT NOT NULL,
    size INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS comment_threads (
    id TEXT PRIMARY KEY,
    file_id TEXT NOT NULL,
    page_id TEXT,
    page_name TEXT,
    owner_id TEXT NOT NULL,
    position_x REAL NOT NULL DEFAULT 0,
    position_y REAL NOT NULL DEFAULT 0,
    frame_id TEXT,
    seqn INTEGER NOT NULL DEFAULT 1,
    is_resolved INTEGER NOT NULL DEFAULT 0,
    created_at INTEGER NOT NULL,
    modified_at INTEGER NOT NULL,
    deleted_at INTEGER
);
CREATE INDEX IF NOT EXISTS comment_threads_file_idx ON comment_threads(file_id);
CREATE TABLE IF NOT EXISTS comments (
    id TEXT PRIMARY KEY,
    thread_id TEXT NOT NULL,
    owner_id TEXT NOT NULL,
    content TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    modified_at INTEGER NOT NULL,
    deleted_at INTEGER
);
CREATE INDEX IF NOT EXISTS comments_thread_idx ON comments(thread_id);
CREATE TABLE IF NOT EXISTS comment_thread_status (
    thread_id TEXT NOT NULL,
    profile_id TEXT NOT NULL,
    modified_at INTEGER NOT NULL,
    PRIMARY KEY (thread_id, profile_id)
);
"#;

impl Store {
    pub fn open(db_path: &Path, assets_dir: &Path) -> Result<Store> {
        if let Some(parent) = db_path.parent() {
            std::fs::create_dir_all(parent).with_context(|| format!("create {:?}", parent))?;
        }
        std::fs::create_dir_all(assets_dir)?;
        let conn = Connection::open(db_path).with_context(|| format!("open {:?}", db_path))?;
        conn.execute_batch("PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL; PRAGMA busy_timeout = 5000;")?;
        let store = Store {
            conn: Mutex::new(conn),
            assets_dir: assets_dir.to_path_buf(),
            s3: S3Client::from_env(),
        };
        store.migrate()?;
        store.provision()?;
        Ok(store)
    }

    fn migrate(&self) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute_batch(DDL)?;
        let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        if version < SCHEMA_VERSION {
            conn.pragma_update(None, "user_version", SCHEMA_VERSION)?;
        }
        Ok(())
    }

    /// Auto-provision the single local profile, team and default project.
    fn provision(&self) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        let existing: Option<String> = conn
            .query_row("SELECT value FROM meta WHERE key='profile_id'", [], |r| r.get(0))
            .optional()?;
        if existing.is_some() {
            return Ok(());
        }
        let now = now_ms();
        let profile_id = new_uuid();
        let team_id = new_uuid();
        let project_id = new_uuid();
        let props = TvJson::default_props(&team_id);
        conn.execute(
            "INSERT INTO profiles (id, email, fullname, theme, lang, props_json, created_at, modified_at) VALUES (?,?,?,?,?,?,?,?)",
            params![profile_id, "local@penpot.local", "Local User", "default", "en", props, now, now],
        )?;
        let team_features = TvJson::features_json();
        conn.execute(
            "INSERT INTO teams (id, name, features_json, created_at, modified_at) VALUES (?,?,?,?,?)",
            params![team_id, "Local Team", team_features, now, now],
        )?;
        conn.execute(
            "INSERT INTO team_profiles (team_id, profile_id, is_owner, is_admin, can_edit, created_at) VALUES (?,?,1,1,1,?)",
            params![team_id, profile_id, now],
        )?;
        conn.execute(
            "INSERT INTO projects (id, team_id, name, is_default, is_pinned, created_at, modified_at) VALUES (?,?,?,1,0,?,?)",
            params![project_id, team_id, "Drafts", now, now],
        )?;
        for (k, v) in [
            ("profile_id", profile_id),
            ("team_id", team_id),
            ("project_id", project_id),
        ] {
            conn.execute("INSERT OR REPLACE INTO meta (key, value) VALUES (?,?)", params![k, v])?;
        }
        Ok(())
    }

    fn meta(&self, key: &str) -> Result<String> {
        let conn = self.conn.lock().unwrap();
        let value: Option<String> = conn
            .query_row("SELECT value FROM meta WHERE key = ?", params![key], |r| r.get(0))
            .optional()?;
        value.ok_or_else(|| anyhow!("missing meta key {}", key))
    }

    // --- Profiles ---------------------------------------------------------

    pub fn profile(&self) -> Result<Profile> {
        let default_team_id = self.meta("team_id")?;
        let default_project_id = self.meta("project_id")?;
        let conn = self.conn.lock().unwrap();
        let p = conn.query_row(
            "SELECT id, email, fullname, theme, lang, props_json, created_at, modified_at FROM profiles LIMIT 1",
            [],
            |r| {
                Ok(Profile {
                    id: r.get(0)?,
                    email: r.get(1)?,
                    fullname: r.get(2)?,
                    theme: r.get(3)?,
                    lang: r.get(4)?,
                    props_json: r.get(5)?,
                    created_at: r.get(6)?,
                    modified_at: r.get(7)?,
                    default_team_id: default_team_id.clone(),
                    default_project_id: default_project_id.clone(),
                })
            },
        )?;
        Ok(p)
    }

    pub fn update_profile(&self, fullname: Option<&str>, lang: Option<&str>, theme: Option<&str>) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        if let Some(v) = fullname {
            conn.execute("UPDATE profiles SET fullname = ?, modified_at = ?", params![v, now_ms()])?;
        }
        if let Some(v) = lang {
            conn.execute("UPDATE profiles SET lang = ?, modified_at = ?", params![v, now_ms()])?;
        }
        if let Some(v) = theme {
            conn.execute("UPDATE profiles SET theme = ?, modified_at = ?", params![v, now_ms()])?;
        }
        Ok(())
    }

    pub fn update_profile_props(&self, props_json: &str) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE profiles SET props_json = ?, modified_at = ?",
            params![props_json, now_ms()],
        )?;
        Ok(())
    }

    // --- Teams ------------------------------------------------------------

    pub fn team(&self) -> Result<Team> {
        let team_id = self.meta("team_id")?;
        let conn = self.conn.lock().unwrap();
        let t = conn.query_row(
            "SELECT id, name, features_json, created_at, modified_at FROM teams WHERE id = ?",
            params![team_id],
            |r| {
                Ok(Team {
                    id: r.get(0)?,
                    name: r.get(1)?,
                    features_json: r.get(2)?,
                    created_at: r.get(3)?,
                    modified_at: r.get(4)?,
                    is_default: true,
                })
            },
        )?;
        Ok(t)
    }

    fn team_from_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Team> {
        Ok(Team {
            id: r.get("id")?,
            name: r.get("name")?,
            features_json: r.get("features_json")?,
            created_at: r.get("created_at")?,
            modified_at: r.get("modified_at")?,
            is_default: r.get::<_, i64>("is_default")? != 0,
        })
    }

    /// All teams of the local profile (default team first).
    pub fn teams(&self) -> Result<Vec<Team>> {
        let default_team_id = self.meta("team_id")?;
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT id, name, features_json, created_at, modified_at, (id = ?) AS is_default
             FROM teams WHERE deleted_at IS NULL ORDER BY (id = ?) DESC, created_at ASC",
        )?;
        let rows = stmt.query_map(params![default_team_id, default_team_id], Self::team_from_row)?;
        Ok(rows.filter_map(|r| r.ok()).collect())
    }

    pub fn team_by_id(&self, id: &str) -> Result<Option<Team>> {
        let default_team_id = self.meta("team_id")?;
        let conn = self.conn.lock().unwrap();
        let t = conn
            .query_row(
                "SELECT id, name, features_json, created_at, modified_at, (id = ?) AS is_default FROM teams WHERE id = ? AND deleted_at IS NULL",
                params![default_team_id, id],
                Self::team_from_row,
            )
            .optional()?;
        Ok(t)
    }

    /// Create a team with its default project, owned by the local profile.
    pub fn create_team(&self, name: &str) -> Result<(Team, String)> {
        let profile_id = self.meta("profile_id")?;
        let now = now_ms();
        let team_id = new_uuid();
        let project_id = new_uuid();
        let features = TvJson::features_json();
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO teams (id, name, features_json, created_at, modified_at) VALUES (?,?,?,?,?)",
            params![team_id, name, features, now, now],
        )?;
        conn.execute(
            "INSERT INTO team_profiles (team_id, profile_id, is_owner, is_admin, can_edit, created_at) VALUES (?,?,1,1,1,?)",
            params![team_id, profile_id, now],
        )?;
        conn.execute(
            "INSERT INTO projects (id, team_id, name, is_default, is_pinned, created_at, modified_at) VALUES (?,?,?,1,0,?,?)",
            params![project_id, team_id, "Drafts", now, now],
        )?;
        let team = Team {
            id: team_id,
            name: name.to_string(),
            features_json: features,
            created_at: now,
            modified_at: now,
            is_default: false,
        };
        Ok((team, project_id))
    }

    pub fn update_team_features(&self, team_id: &str, features_json: &str) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE teams SET features_json = ?, modified_at = ? WHERE id = ?",
            params![features_json, now_ms(), team_id],
        )?;
        Ok(())
    }

    pub fn team_default_project(&self, team_id: &str) -> Result<Option<String>> {
        let conn = self.conn.lock().unwrap();
        let id: Option<String> = conn
            .query_row(
                "SELECT id FROM projects WHERE team_id = ? AND deleted_at IS NULL ORDER BY is_default DESC, created_at ASC LIMIT 1",
                params![team_id],
                |r| r.get(0),
            )
            .optional()?;
        Ok(id)
    }

    pub fn team_recent_files_for(&self, team_id: &str) -> Result<Vec<FileRow>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT f.id, f.project_id, f.team_id, f.name, f.revn, f.vern, f.version, f.is_shared, f.features_json, f.data_json, f.created_at, f.modified_at
               FROM files f JOIN projects p ON p.id = f.project_id
              WHERE f.team_id = ? AND f.deleted_at IS NULL AND p.deleted_at IS NULL
              ORDER BY f.modified_at DESC LIMIT 30",
        )?;
        let rows = stmt.query_map(params![team_id], Self::file_from_row)?;
        Ok(rows.filter_map(|r| r.ok()).collect())
    }

    // --- Projects ---------------------------------------------------------

    fn project_from_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Project> {
        Ok(Project {
            id: r.get("id")?,
            team_id: r.get("team_id")?,
            name: r.get("name")?,
            is_default: r.get::<_, i64>("is_default")? != 0,
            created_at: r.get("created_at")?,
            modified_at: r.get("modified_at")?,
        })
    }

    pub fn projects(&self) -> Result<Vec<Project>> {
        let team_id = self.meta("team_id")?;
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT id, team_id, name, is_default, created_at, modified_at FROM projects WHERE team_id = ? AND deleted_at IS NULL ORDER BY modified_at DESC",
        )?;
        let rows = stmt.query_map(params![team_id], Self::project_from_row)?;
        Ok(rows.filter_map(|r| r.ok()).collect())
    }

    pub fn projects_for_team(&self, team_id: &str) -> Result<Vec<Project>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT id, team_id, name, is_default, created_at, modified_at FROM projects WHERE team_id = ? AND deleted_at IS NULL ORDER BY modified_at DESC",
        )?;
        let rows = stmt.query_map(params![team_id], Self::project_from_row)?;
        Ok(rows.filter_map(|r| r.ok()).collect())
    }

    pub fn create_project_in_team(&self, team_id: &str, name: &str, id: Option<&str>) -> Result<Project> {
        let conn = self.conn.lock().unwrap();
        let id = id.map(|s| s.to_string()).unwrap_or_else(new_uuid);
        let now = now_ms();
        conn.execute(
            "INSERT INTO projects (id, team_id, name, is_default, is_pinned, created_at, modified_at) VALUES (?,?,?,0,0,?,?)",
            params![id, team_id, name, now, now],
        )?;
        Ok(Project {
            id,
            team_id: team_id.to_string(),
            name: name.to_string(),
            is_default: false,
            created_at: now,
            modified_at: now,
        })
    }

    pub fn project(&self, id: &str) -> Result<Option<Project>> {
        let conn = self.conn.lock().unwrap();
        let p = conn
            .query_row(
                "SELECT id, team_id, name, is_default, created_at, modified_at FROM projects WHERE id = ? AND deleted_at IS NULL",
                params![id],
                Self::project_from_row,
            )
            .optional()?;
        Ok(p)
    }

    pub fn create_project(&self, name: &str, id: Option<&str>) -> Result<Project> {
        let team_id = self.meta("team_id")?;
        let conn = self.conn.lock().unwrap();
        let id = id.map(|s| s.to_string()).unwrap_or_else(new_uuid);
        let now = now_ms();
        conn.execute(
            "INSERT INTO projects (id, team_id, name, is_default, is_pinned, created_at, modified_at) VALUES (?,?,?,0,0,?,?)",
            params![id, team_id, name, now, now],
        )?;
        Ok(Project {
            id,
            team_id,
            name: name.to_string(),
            is_default: false,
            created_at: now,
            modified_at: now,
        })
    }

    pub fn rename_project(&self, id: &str, name: &str) -> Result<Option<Project>> {
        let conn = self.conn.lock().unwrap();
        let now = now_ms();
        let n = conn.execute(
            "UPDATE projects SET name = ?, modified_at = ? WHERE id = ? AND deleted_at IS NULL",
            params![name, now, id],
        )?;
        drop(conn);
        if n == 0 {
            return Ok(None);
        }
        self.project(id)
    }

    pub fn delete_project(&self, id: &str) -> Result<bool> {
        let conn = self.conn.lock().unwrap();
        let is_default: Option<i64> = conn
            .query_row("SELECT is_default FROM projects WHERE id = ? AND deleted_at IS NULL", params![id], |r| r.get(0))
            .optional()?;
        match is_default {
            Some(1) => Err(anyhow!("non-deletable-project")),
            Some(_) => {
                conn.execute(
                    "UPDATE projects SET deleted_at = ?, modified_at = ? WHERE id = ?",
                    params![now_ms(), now_ms(), id],
                )?;
                Ok(true)
            }
            None => Ok(false),
        }
    }

    // --- Files ------------------------------------------------------------

    fn file_from_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<FileRow> {
        Ok(FileRow {
            id: r.get("id")?,
            project_id: r.get("project_id")?,
            team_id: r.get("team_id")?,
            name: r.get("name")?,
            revn: r.get("revn")?,
            vern: r.get("vern")?,
            version: r.get("version")?,
            is_shared: r.get::<_, i64>("is_shared")? != 0,
            features_json: r.get("features_json")?,
            data_json: r.get("data_json")?,
            created_at: r.get("created_at")?,
            modified_at: r.get("modified_at")?,
        })
    }

    pub fn file(&self, id: &str) -> Result<Option<FileRow>> {
        let conn = self.conn.lock().unwrap();
        let f = conn
            .query_row(
                "SELECT id, project_id, team_id, name, revn, vern, version, is_shared, features_json, data_json, created_at, modified_at FROM files WHERE id = ? AND deleted_at IS NULL",
                params![id],
                Self::file_from_row,
            )
            .optional()?;
        Ok(f)
    }

    pub fn project_files(&self, project_id: &str) -> Result<Vec<FileRow>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT id, project_id, team_id, name, revn, vern, version, is_shared, features_json, data_json, created_at, modified_at FROM files WHERE project_id = ? AND deleted_at IS NULL ORDER BY modified_at DESC",
        )?;
        let rows = stmt.query_map(params![project_id], Self::file_from_row)?;
        Ok(rows.filter_map(|r| r.ok()).collect())
    }

    pub fn team_recent_files(&self) -> Result<Vec<FileRow>> {
        let team_id = self.meta("team_id")?;
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT f.id, f.project_id, f.team_id, f.name, f.revn, f.vern, f.version, f.is_shared, f.features_json, f.data_json, f.created_at, f.modified_at
             FROM files f JOIN projects p ON p.id = f.project_id
             WHERE f.team_id = ? AND f.deleted_at IS NULL AND p.deleted_at IS NULL
             ORDER BY f.modified_at DESC LIMIT 20",
        )?;
        let rows = stmt.query_map(params![team_id], Self::file_from_row)?;
        Ok(rows.filter_map(|r| r.ok()).collect())
    }

    pub fn insert_file(&self, file: &FileRow) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO files (id, project_id, team_id, name, revn, vern, version, is_shared, features_json, data_json, created_at, modified_at, deleted_at) VALUES (?,?,?,?,?,?,?,?,?,?,?,?,NULL)",
            params![
                file.id,
                file.project_id,
                file.team_id,
                file.name,
                file.revn,
                file.vern,
                file.version,
                file.is_shared as i64,
                file.features_json,
                file.data_json,
                file.created_at,
                file.modified_at
            ],
        )?;
        conn.execute(
            "UPDATE projects SET modified_at = ? WHERE id = ?",
            params![now_ms(), file.project_id],
        )?;
        Ok(())
    }

    /// Atomic persist of a new revision: update the file row, append history.
    pub fn store_revision(
        &self,
        file_id: &str,
        revn: i64,
        data_json: &str,
        features_json: &str,
        session_id: Option<&str>,
        changes_json: &str,
        now: i64,
    ) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute_batch("BEGIN IMMEDIATE")?;
        let result = (|| -> Result<()> {
            conn.execute(
                "UPDATE files SET revn = ?, data_json = ?, features_json = ?, modified_at = ? WHERE id = ?",
                params![revn, data_json, features_json, now, file_id],
            )?;
            conn.execute(
                "INSERT INTO file_changes (id, file_id, revn, session_id, changes_json, created_at) VALUES (?,?,?,?,?,?)",
                params![new_uuid(), file_id, revn, session_id, changes_json, now],
            )?;
            let project_id: Option<String> = conn
                .query_row("SELECT project_id FROM files WHERE id = ?", params![file_id], |r| r.get(0))
                .optional()?;
            if let Some(pid) = project_id {
                conn.execute("UPDATE projects SET modified_at = ? WHERE id = ?", params![now, pid])?;
            }
            Ok(())
        })();
        match result {
            Ok(()) => {
                conn.execute_batch("COMMIT")?;
                Ok(())
            }
            Err(e) => {
                let _ = conn.execute_batch("ROLLBACK");
                Err(e)
            }
        }
    }

    pub fn rename_file(&self, id: &str, name: &str) -> Result<bool> {
        let conn = self.conn.lock().unwrap();
        let n = conn.execute(
            "UPDATE files SET name = ?, modified_at = ? WHERE id = ? AND deleted_at IS NULL",
            params![name, now_ms(), id],
        )?;
        Ok(n > 0)
    }

    pub fn delete_file(&self, id: &str) -> Result<bool> {
        let conn = self.conn.lock().unwrap();
        let n = conn.execute(
            "UPDATE files SET deleted_at = ?, modified_at = ? WHERE id = ? AND deleted_at IS NULL",
            params![now_ms(), now_ms(), id],
        )?;
        Ok(n > 0)
    }

    // --- Comments ---------------------------------------------------------

    fn thread_from_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<ThreadRow> {
        Ok(ThreadRow {
            id: r.get("id")?,
            file_id: r.get("file_id")?,
            page_id: r.get("page_id")?,
            page_name: r.get::<_, Option<String>>("page_name")?.unwrap_or_default(),
            owner_id: r.get("owner_id")?,
            position_x: r.get("position_x")?,
            position_y: r.get("position_y")?,
            frame_id: r.get("frame_id")?,
            seqn: r.get("seqn")?,
            is_resolved: r.get::<_, i64>("is_resolved")? != 0,
            created_at: r.get("created_at")?,
            modified_at: r.get("modified_at")?,
        })
    }

    pub fn next_thread_seqn(&self, file_id: &str) -> Result<i64> {
        let conn = self.conn.lock().unwrap();
        let max: Option<i64> = conn.query_row(
            "SELECT MAX(seqn) FROM comment_threads WHERE file_id = ?",
            params![file_id],
            |r| r.get(0),
        )?;
        Ok(max.unwrap_or(0) + 1)
    }

    pub fn insert_thread(&self, t: &ThreadRow) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO comment_threads (id, file_id, page_id, page_name, owner_id, position_x, position_y, frame_id, seqn, is_resolved, created_at, modified_at) VALUES (?,?,?,?,?,?,?,?,?,?,?,?)",
            params![
                t.id, t.file_id, t.page_id, t.page_name, t.owner_id, t.position_x, t.position_y,
                t.frame_id, t.seqn, t.is_resolved as i64, t.created_at, t.modified_at
            ],
        )?;
        Ok(())
    }

    pub fn insert_comment(&self, c: &CommentRow) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO comments (id, thread_id, owner_id, content, created_at, modified_at) VALUES (?,?,?,?,?,?)",
            params![c.id, c.thread_id, c.owner_id, c.content, c.created_at, c.modified_at],
        )?;
        Ok(())
    }

    pub fn thread(&self, id: &str) -> Result<Option<ThreadRow>> {
        let conn = self.conn.lock().unwrap();
        let t = conn
            .query_row(
                "SELECT id, file_id, page_id, page_name, owner_id, position_x, position_y, frame_id, seqn, is_resolved, created_at, modified_at FROM comment_threads WHERE id = ? AND deleted_at IS NULL",
                params![id],
                Self::thread_from_row,
            )
            .optional()?;
        Ok(t)
    }

    fn thread_counts(conn: &Connection, thread_id: &str, read_at: i64) -> rusqlite::Result<(i64, i64)> {
        let count: i64 = conn.query_row(
            "SELECT COUNT(1) FROM comments WHERE thread_id = ? AND deleted_at IS NULL",
            params![thread_id],
            |r| r.get(0),
        )?;
        let unread: i64 = conn.query_row(
            "SELECT COUNT(1) FROM comments WHERE thread_id = ? AND deleted_at IS NULL AND created_at >= ?",
            params![thread_id, read_at],
            |r| r.get(0),
        )?;
        Ok((count, unread))
    }

    fn thread_first_content(conn: &Connection, thread_id: &str) -> rusqlite::Result<String> {
        conn.query_row(
            "SELECT content FROM comments WHERE thread_id = ? AND deleted_at IS NULL ORDER BY created_at ASC LIMIT 1",
            params![thread_id],
            |r| r.get(0),
        )
        .optional()
        .map(|v| v.unwrap_or_default())
    }

    fn thread_read_at(conn: &Connection, thread_id: &str, profile_id: &str) -> rusqlite::Result<i64> {
        conn.query_row(
            "SELECT modified_at FROM comment_thread_status WHERE thread_id = ? AND profile_id = ?",
            params![thread_id, profile_id],
            |r| r.get(0),
        )
        .optional()
        .map(|v| v.unwrap_or(-1))
    }

    /// Threads of a file with `(thread, first content, comment count, unread count)`.
    pub fn threads_for_file(&self, file_id: &str, profile_id: &str) -> Result<Vec<(ThreadRow, String, i64, i64)>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT id, file_id, page_id, page_name, owner_id, position_x, position_y, frame_id, seqn, is_resolved, created_at, modified_at
               FROM comment_threads WHERE file_id = ? AND deleted_at IS NULL ORDER BY seqn ASC",
        )?;
        let rows: Vec<ThreadRow> = stmt
            .query_map(params![file_id], Self::thread_from_row)?
            .filter_map(|r| r.ok())
            .collect();
        let mut out = Vec::new();
        for t in rows {
            let read_at = Self::thread_read_at(&conn, &t.id, profile_id)?;
            let (count, unread) = Self::thread_counts(&conn, &t.id, read_at)?;
            let content = Self::thread_first_content(&conn, &t.id)?;
            out.push((t, content, count, unread));
        }
        Ok(out)
    }

    pub fn threads_with_unread_for_team(&self, team_id: &str, profile_id: &str) -> Result<Vec<(ThreadRow, String, i64, i64)>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT ct.id, ct.file_id, ct.page_id, ct.page_name, ct.owner_id, ct.position_x, ct.position_y, ct.frame_id, ct.seqn, ct.is_resolved, ct.created_at, ct.modified_at
               FROM comment_threads ct JOIN files f ON f.id = ct.file_id JOIN projects p ON p.id = f.project_id
              WHERE p.team_id = ? AND ct.deleted_at IS NULL AND f.deleted_at IS NULL AND p.deleted_at IS NULL
              ORDER BY ct.seqn ASC",
        )?;
        let rows: Vec<ThreadRow> = stmt
            .query_map(params![team_id], Self::thread_from_row)?
            .filter_map(|r| r.ok())
            .collect();
        let mut out = Vec::new();
        for t in rows {
            let read_at = Self::thread_read_at(&conn, &t.id, profile_id)?;
            let (count, unread) = Self::thread_counts(&conn, &t.id, read_at)?;
            if unread > 0 {
                let content = Self::thread_first_content(&conn, &t.id)?;
                out.push((t, content, count, unread));
            }
        }
        Ok(out)
    }

    pub fn comments_for_thread(&self, thread_id: &str) -> Result<Vec<CommentRow>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT id, thread_id, owner_id, content, created_at, modified_at FROM comments WHERE thread_id = ? AND deleted_at IS NULL ORDER BY created_at ASC",
        )?;
        let rows = stmt.query_map(params![thread_id], |r| {
            Ok(CommentRow {
                id: r.get(0)?,
                thread_id: r.get(1)?,
                owner_id: r.get(2)?,
                content: r.get(3)?,
                created_at: r.get(4)?,
                modified_at: r.get(5)?,
            })
        })?;
        Ok(rows.filter_map(|r| r.ok()).collect())
    }

    pub fn comment(&self, id: &str) -> Result<Option<CommentRow>> {
        let conn = self.conn.lock().unwrap();
        let c = conn
            .query_row(
                "SELECT id, thread_id, owner_id, content, created_at, modified_at FROM comments WHERE id = ? AND deleted_at IS NULL",
                params![id],
                |r| {
                    Ok(CommentRow {
                        id: r.get(0)?,
                        thread_id: r.get(1)?,
                        owner_id: r.get(2)?,
                        content: r.get(3)?,
                        created_at: r.get(4)?,
                        modified_at: r.get(5)?,
                    })
                },
            )
            .optional()?;
        Ok(c)
    }

    pub fn update_comment(&self, id: &str, content: Option<&str>, modified_at: i64) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        if let Some(content) = content {
            conn.execute(
                "UPDATE comments SET content = ?, modified_at = ? WHERE id = ?",
                params![content, modified_at, id],
            )?;
        } else {
            conn.execute("UPDATE comments SET modified_at = ? WHERE id = ?", params![modified_at, id])?;
        }
        Ok(())
    }

    pub fn delete_comment(&self, id: &str) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute("DELETE FROM comments WHERE id = ?", params![id])?;
        Ok(())
    }

    pub fn update_thread(
        &self,
        id: &str,
        is_resolved: Option<bool>,
        frame_id: Option<&str>,
        position: Option<(f64, f64)>,
        modified_at: i64,
    ) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        if let Some(v) = is_resolved {
            conn.execute(
                "UPDATE comment_threads SET is_resolved = ?, modified_at = ? WHERE id = ?",
                params![v as i64, modified_at, id],
            )?;
        }
        if let Some(fid) = frame_id {
            conn.execute(
                "UPDATE comment_threads SET frame_id = ?, modified_at = ? WHERE id = ?",
                params![fid, modified_at, id],
            )?;
        }
        if let Some((x, y)) = position {
            conn.execute(
                "UPDATE comment_threads SET position_x = ?, position_y = ?, modified_at = ? WHERE id = ?",
                params![x, y, modified_at, id],
            )?;
        }
        if is_resolved.is_none() && frame_id.is_none() && position.is_none() {
            conn.execute(
                "UPDATE comment_threads SET modified_at = ? WHERE id = ?",
                params![modified_at, id],
            )?;
        }
        Ok(())
    }

    pub fn delete_thread(&self, id: &str) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute("DELETE FROM comments WHERE thread_id = ?", params![id])?;
        conn.execute("DELETE FROM comment_threads WHERE id = ?", params![id])?;
        Ok(())
    }

    pub fn mark_thread_read(&self, thread_id: &str, profile_id: &str, at: i64) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO comment_thread_status (thread_id, profile_id, modified_at) VALUES (?,?,?)
             ON CONFLICT(thread_id, profile_id) DO UPDATE SET modified_at = excluded.modified_at",
            params![thread_id, profile_id, at],
        )?;
        Ok(())
    }

    /// Distinct profiles that own a comment or thread in the file.
    pub fn file_comment_owner_ids(&self, file_id: &str) -> Result<Vec<String>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT DISTINCT owner_id FROM (
                SELECT owner_id FROM comment_threads WHERE file_id = ? AND deleted_at IS NULL
                UNION
                SELECT c.owner_id FROM comments c JOIN comment_threads ct ON ct.id = c.thread_id WHERE ct.file_id = ? AND c.deleted_at IS NULL
             )",
        )?;
        let rows = stmt.query_map(params![file_id, file_id], |r| r.get::<_, String>(0))?;
        Ok(rows.filter_map(|r| r.ok()).collect())
    }

    // --- Media ------------------------------------------------------------

    pub fn media(&self, id: &str) -> Result<Option<MediaRow>> {
        let conn = self.conn.lock().unwrap();
        let m = conn
            .query_row(
                "SELECT id, file_id, name, mtype, width, height, size, media_id, thumbnail_id, is_local, created_at FROM media WHERE id = ?",
                params![id],
                |r| {
                    Ok(MediaRow {
                        id: r.get(0)?,
                        file_id: r.get(1)?,
                        name: r.get(2)?,
                        mtype: r.get(3)?,
                        width: r.get(4)?,
                        height: r.get(5)?,
                        size: r.get(6)?,
                        media_id: r.get(7)?,
                        thumbnail_id: r.get(8)?,
                        is_local: r.get::<_, i64>(9)? != 0,
                        created_at: r.get(10)?,
                    })
                },
            )
            .optional()?;
        Ok(m)
    }

    pub fn insert_media(&self, m: &MediaRow) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO media (id, file_id, name, mtype, width, height, size, media_id, thumbnail_id, is_local, created_at) VALUES (?,?,?,?,?,?,?,?,?,?,?)",
            params![
                m.id,
                m.file_id,
                m.name,
                m.mtype,
                m.width,
                m.height,
                m.size,
                m.media_id,
                m.thumbnail_id,
                m.is_local as i64,
                m.created_at
            ],
        )?;
        Ok(())
    }

    pub fn write_blob(&self, id: &str, mtype: &str, bytes: &[u8]) -> Result<()> {
        let path = self.assets_dir.join(id);
        std::fs::write(&path, bytes)?;
        // Mirror to Backblaze S3 when configured (durable storage).
        if let Some(s3) = &self.s3 {
            let s3 = s3.clone();
            let key = format!("assets/{}", id);
            let ct = mtype.to_string();
            let data = bytes.to_vec();
            let handle = tokio::runtime::Handle::current();
            tokio::task::block_in_place(|| {
                handle.block_on(async move {
                    if let Err(e) = s3.put(&key, &ct, &data).await {
                        eprintln!("[backend] s3 upload failed for {}: {}", key, e);
                    }
                })
            });
        }
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT OR REPLACE INTO blobs (id, mtype, size) VALUES (?,?,?)",
            params![id, mtype, bytes.len() as i64],
        )?;
        Ok(())
    }

    pub fn read_blob(&self, id: &str) -> Result<Option<(String, PathBuf)>> {
        let conn = self.conn.lock().unwrap();
        let mtype: Option<String> = conn
            .query_row("SELECT mtype FROM blobs WHERE id = ?", params![id], |r| r.get(0))
            .optional()?;
        let Some(mtype) = mtype else { return Ok(None) };
        let path = self.assets_dir.join(id);
        if !path.exists() {
            // Try to fetch from S3 into local cache.
            if let Some(s3) = &self.s3 {
                let s3 = s3.clone();
                let key = format!("assets/{}", id);
                let handle = tokio::runtime::Handle::current();
                let downloaded = tokio::task::block_in_place(|| {
                    handle.block_on(async move { s3.get(&key).await.ok() })
                });
                if let Some(data) = downloaded {
                    let _ = std::fs::write(&path, &data);
                }
            }
            if !path.exists() {
                return Ok(None);
            }
        }
        Ok(Some((mtype, path)))
    }
}

/// Small helpers to build the JSON blobs stored in SQLite columns.
struct TvJson;

impl TvJson {
    fn default_props(_team_id: &str) -> String {
        // Same default props the JVM migration gives a fresh profile.
        let props = super::transit::Tv::obj(vec![
            ("v2-info-shown", super::transit::Tv::Bool(true)),
            ("release-notes-viewed", super::transit::Tv::s("2.18")),
            ("viewed-tutorial?", super::transit::Tv::Bool(false)),
            ("viewed-walkthrough?", super::transit::Tv::Bool(false)),
            (
                "nudge",
                super::transit::Tv::obj(vec![
                    ("big", super::transit::Tv::Int(10)),
                    ("small", super::transit::Tv::Int(1)),
                ]),
            ),
        ]);
        super::transit::encode_str(&props)
    }

    fn features_json() -> String {
        super::transit::encode_str(&shapes::features_set())
    }
}
