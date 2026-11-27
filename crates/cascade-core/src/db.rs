//! SQLite persistence (rusqlite, WAL).
//!
//! The schema is byte-compatible with the NiceGUI/SQLAlchemy version so the
//! Rust application opens an existing `~/.cascade/cascade.db` (and the Python
//! app can still read a database created here). Timestamps use SQLAlchemy's
//! storage format: `YYYY-MM-DD HH:MM:SS.ffffff` in UTC.

use std::collections::{BTreeSet, HashMap};
use std::path::Path;
use std::sync::{Arc, Mutex};

use chrono::{DateTime, NaiveDateTime, TimeZone, Utc};
use rusqlite::{params, Connection, OptionalExtension};

use crate::config::{expand_tilde, AppConfig, AppPaths, ConfigManager};
use crate::dag;
use crate::i18n::{status_label, t, Language};
use crate::models::{
    Edge, LogEntry, LogLevel, PrState, Project, ReviewVerdict, Role, Stats, Status, Ticket,
    TicketRef,
};
use crate::worktrees;

pub type Result<T> = std::result::Result<T, DbError>;

#[derive(Debug, thiserror::Error)]
pub enum DbError {
    #[error("database error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("{0}")]
    Message(String),
}

impl DbError {
    pub fn message(text: impl Into<String>) -> DbError {
        DbError::Message(text.into())
    }
}

/// Fields that can be updated on a ticket (`None` means "leave unchanged").
#[derive(Clone, Debug, Default)]
pub struct TicketPatch {
    pub title: Option<String>,
    pub intent: Option<String>,
    pub spec: Option<String>,
    pub status: Option<Status>,
    pub agent_role: Option<Role>,
    pub summary: Option<String>,
    pub changed_files: Option<Vec<String>>,
    pub position: Option<f64>,
    pub worktree_path: Option<String>,
    pub worktree_branch: Option<String>,
    pub pr_url: Option<String>,
    pub pr_number: Option<i64>,
    pub pr_state: Option<PrState>,
    pub review_verdict: Option<ReviewVerdict>,
    pub review_notes: Option<String>,
    pub base_branch: Option<String>,
}

pub fn now() -> DateTime<Utc> {
    Utc::now()
}

/// SQLAlchemy-compatible timestamp (`2026-11-20 23:01:36.831585`, UTC).
pub fn format_timestamp(value: DateTime<Utc>) -> String {
    value.format("%Y-%m-%d %H:%M:%S%.6f").to_string()
}

pub fn parse_timestamp(value: &str) -> Option<DateTime<Utc>> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return None;
    }
    for format in [
        "%Y-%m-%d %H:%M:%S%.6f",
        "%Y-%m-%d %H:%M:%S%.f",
        "%Y-%m-%d %H:%M:%S",
    ] {
        if let Ok(parsed) = NaiveDateTime::parse_from_str(trimmed, format) {
            return Some(Utc.from_utc_datetime(&parsed));
        }
    }
    DateTime::parse_from_rfc3339(trimmed)
        .ok()
        .map(|value| value.with_timezone(&Utc))
}

const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS projects (
    id INTEGER NOT NULL,
    "key" VARCHAR(12) NOT NULL,
    name VARCHAR(120) NOT NULL,
    path TEXT NOT NULL,
    default_branch VARCHAR(120) NOT NULL,
    worktree_root TEXT NOT NULL,
    description TEXT NOT NULL,
    created_at DATETIME NOT NULL,
    updated_at DATETIME NOT NULL,
    PRIMARY KEY (id)
);
CREATE UNIQUE INDEX IF NOT EXISTS ix_projects_key ON projects ("key");
CREATE TABLE IF NOT EXISTS tickets (
    id INTEGER NOT NULL,
    project_id INTEGER,
    code VARCHAR(16) NOT NULL,
    title VARCHAR(240) NOT NULL,
    intent TEXT NOT NULL,
    spec TEXT NOT NULL,
    status VARCHAR(16) NOT NULL,
    agent_role VARCHAR(16) NOT NULL,
    summary TEXT NOT NULL,
    worktree_path TEXT NOT NULL,
    worktree_branch VARCHAR(160) NOT NULL,
    changed_files JSON NOT NULL,
    pr_url TEXT NOT NULL DEFAULT '',
    pr_number INTEGER,
    pr_state VARCHAR(16) NOT NULL DEFAULT 'none',
    review_verdict VARCHAR(24) NOT NULL DEFAULT 'none',
    review_notes TEXT NOT NULL DEFAULT '',
    base_branch TEXT NOT NULL DEFAULT '',
    position FLOAT NOT NULL,
    created_at DATETIME NOT NULL,
    updated_at DATETIME NOT NULL,
    started_at DATETIME,
    finished_at DATETIME,
    PRIMARY KEY (id),
    FOREIGN KEY(project_id) REFERENCES projects (id) ON DELETE CASCADE
);
CREATE UNIQUE INDEX IF NOT EXISTS ix_tickets_code ON tickets (code);
CREATE INDEX IF NOT EXISTS ix_tickets_project_id ON tickets (project_id);
CREATE INDEX IF NOT EXISTS ix_tickets_status ON tickets (status);
CREATE TABLE IF NOT EXISTS dependencies (
    ticket_id INTEGER NOT NULL,
    depends_on_id INTEGER NOT NULL,
    created_at DATETIME NOT NULL,
    PRIMARY KEY (ticket_id, depends_on_id),
    FOREIGN KEY(ticket_id) REFERENCES tickets (id) ON DELETE CASCADE,
    FOREIGN KEY(depends_on_id) REFERENCES tickets (id) ON DELETE CASCADE
);
CREATE INDEX IF NOT EXISTS ix_dependencies_depends_on ON dependencies (depends_on_id);
CREATE TABLE IF NOT EXISTS run_logs (
    id INTEGER NOT NULL,
    ticket_id INTEGER NOT NULL,
    level VARCHAR(16) NOT NULL,
    message TEXT NOT NULL,
    run_id VARCHAR(36) NOT NULL,
    created_at DATETIME NOT NULL,
    PRIMARY KEY (id),
    FOREIGN KEY(ticket_id) REFERENCES tickets (id) ON DELETE CASCADE
);
CREATE INDEX IF NOT EXISTS ix_run_logs_created_at ON run_logs (created_at);
CREATE INDEX IF NOT EXISTS ix_run_logs_ticket_id ON run_logs (ticket_id);
-- Monotone ticket numbering per project key. Deliberately *not* tied to
-- `projects` by a foreign key: the sequence must outlive `delete_project`,
-- otherwise a project recreated with the same key would reissue codes whose
-- `cascade/<code>` branches still exist in git.
CREATE TABLE IF NOT EXISTS ticket_sequences (
    project_key VARCHAR(12) NOT NULL,
    last_number INTEGER NOT NULL,
    PRIMARY KEY (project_key)
);
"#;

pub struct Database {
    conn: Mutex<Connection>,
    paths: AppPaths,
    config: Arc<ConfigManager>,
}

impl Database {
    /// Open (creating it if needed) and migrate the database.
    pub fn open(paths: AppPaths, config: Arc<ConfigManager>, seed: bool) -> Result<Arc<Database>> {
        paths.ensure().ok();
        if let Some(parent) = paths.database().parent() {
            let _ = crate::config::ensure_private_dir(parent);
        }
        let conn = Connection::open(paths.database())?;
        conn.busy_timeout(std::time::Duration::from_secs(30))?;
        conn.execute_batch(
            "PRAGMA foreign_keys=ON; PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL;",
        )?;
        conn.execute_batch(SCHEMA)?;

        let db = Arc::new(Database {
            conn: Mutex::new(conn),
            paths,
            config,
        });
        db.migrate_columns()?;
        db.reset_stale_running()?;
        db.adopt_orphan_tickets()?;
        if seed {
            db.seed_if_empty()?;
        }
        Ok(db)
    }

    /// In-memory database for tests.
    pub fn in_memory(seed: bool) -> Result<Arc<Database>> {
        let dir = std::env::temp_dir().join(format!("cascade-db-{}", uuid::Uuid::new_v4()));
        let paths = AppPaths { home: dir };
        let config = ConfigManager::in_memory(AppConfig::default());
        Database::open(paths, config, seed)
    }

    pub fn paths(&self) -> &AppPaths {
        &self.paths
    }

    pub fn config(&self) -> Arc<ConfigManager> {
        self.config.clone()
    }

    pub fn language(&self) -> Language {
        self.config.language()
    }

    fn with_conn<T>(&self, action: impl FnOnce(&Connection) -> Result<T>) -> Result<T> {
        let guard = self.conn.lock().expect("database lock poisoned");
        action(&guard)
    }

    // ------------------------------------------------------------------ //
    // Schema
    // ------------------------------------------------------------------ //

    fn migrate_columns(&self) -> Result<()> {
        self.with_conn(|conn| {
            let mut columns: Vec<String> = Vec::new();
            {
                let mut statement = conn.prepare("PRAGMA table_info(tickets)")?;
                let rows = statement.query_map([], |row| row.get::<_, String>(1))?;
                for row in rows {
                    columns.push(row?);
                }
            }
            if columns.is_empty() {
                return Ok(());
            }
            let additions = [
                ("project_id", "INTEGER"),
                ("worktree_path", "TEXT DEFAULT ''"),
                ("worktree_branch", "TEXT DEFAULT ''"),
                ("pr_url", "TEXT DEFAULT ''"),
                ("pr_number", "INTEGER"),
                ("pr_state", "VARCHAR(16) DEFAULT 'none'"),
                ("review_verdict", "VARCHAR(24) DEFAULT 'none'"),
                ("review_notes", "TEXT DEFAULT ''"),
                ("base_branch", "TEXT DEFAULT ''"),
            ];
            for (name, ddl) in additions {
                if !columns.iter().any(|column| column == name) {
                    conn.execute_batch(&format!("ALTER TABLE tickets ADD COLUMN {name} {ddl}"))?;
                }
            }
            // Board migration: the `spec` column is gone and `ready` was renamed
            // to `architecture`; the derived roles follow.
            conn.execute_batch(
                "UPDATE tickets SET status = 'architecture', agent_role = 'architect'
                   WHERE status IN ('ready', 'spec');
                 UPDATE tickets SET agent_role = 'implementer' WHERE agent_role = 'coder';
                 UPDATE tickets SET agent_role = 'architect' WHERE agent_role = 'spec';",
            )?;
            Ok(())
        })
    }

    /// A crash must not leave tickets stuck in `running`.
    pub fn reset_stale_running(&self) -> Result<usize> {
        let language = self.language();
        let message = t(language, "log.stale_running", &[]);
        // Bypassing `set_status` must not leave the stale derived role behind.
        let role = Role::for_status(Status::Architecture).as_str();
        let changed = self.with_conn(|conn| {
            let now = format_timestamp(now());
            let ids: Vec<i64> = {
                let mut statement = conn.prepare("SELECT id FROM tickets WHERE status = 'running'")?;
                let rows = statement.query_map([], |row| row.get::<_, i64>(0))?;
                rows.collect::<rusqlite::Result<Vec<i64>>>()?
            };
            for id in &ids {
                conn.execute(
                    "UPDATE tickets SET status = 'architecture', agent_role = ?1, updated_at = ?2 WHERE id = ?3",
                    params![role, now, id],
                )?;
                conn.execute(
                    "INSERT INTO run_logs (ticket_id, level, message, run_id, created_at) VALUES (?1, 'warn', ?2, '', ?3)",
                    params![id, message, now],
                )?;
            }
            Ok(ids.len())
        })?;
        Ok(changed)
    }

    // ------------------------------------------------------------------ //
    // Projects
    // ------------------------------------------------------------------ //

    pub fn list_projects(&self) -> Result<Vec<Project>> {
        self.with_conn(|conn| {
            let mut statement = conn.prepare(
                "SELECT p.id, p.key, p.name, p.path, p.default_branch, p.worktree_root, p.description,
                        p.created_at, p.updated_at,
                        (SELECT COUNT(*) FROM tickets t WHERE t.project_id = p.id)
                 FROM projects p ORDER BY p.name COLLATE NOCASE",
            )?;
            let rows = statement.query_map([], project_from_row)?;
            let mut projects = Vec::new();
            for row in rows {
                projects.push(row?);
            }
            Ok(projects)
        })
    }

    pub fn get_project(&self, project_id: i64) -> Result<Option<Project>> {
        self.with_conn(|conn| {
            let project = conn
                .query_row(
                    "SELECT p.id, p.key, p.name, p.path, p.default_branch, p.worktree_root, p.description,
                            p.created_at, p.updated_at,
                            (SELECT COUNT(*) FROM tickets t WHERE t.project_id = p.id)
                     FROM projects p WHERE p.id = ?1",
                    params![project_id],
                    project_from_row,
                )
                .optional()?;
            Ok(project)
        })
    }

    pub fn active_project(&self) -> Result<Option<Project>> {
        let projects = self.list_projects()?;
        let configured = self.config.get().active_project_id;
        Ok(projects
            .iter()
            .find(|project| Some(project.id) == configured)
            .or_else(|| projects.first())
            .cloned())
    }

    pub fn set_active_project(&self, project_id: Option<i64>) -> Result<Option<Project>> {
        let project = match project_id {
            Some(id) => self.get_project(id)?,
            None => None,
        };
        self.config
            .update(|config| config.active_project_id = project.as_ref().map(|p| p.id));
        Ok(project)
    }

    fn next_project_key(
        &self,
        conn: &Connection,
        preferred: Option<&str>,
        name: &str,
    ) -> Result<String> {
        let base: String = preferred
            .unwrap_or(name)
            .chars()
            .filter(|character| character.is_ascii_alphanumeric())
            .collect::<String>()
            .to_uppercase()
            .chars()
            .take(6)
            .collect();
        let base = if base.is_empty() {
            "PROJ".to_string()
        } else {
            base
        };
        let mut existing: BTreeSet<String> = BTreeSet::new();
        {
            let mut statement = conn.prepare("SELECT key FROM projects")?;
            let rows = statement.query_map([], |row| row.get::<_, String>(0))?;
            for row in rows {
                existing.insert(row?);
            }
        }
        let mut candidate = base.clone();
        let mut suffix = 2;
        while existing.contains(&candidate) {
            let prefix: String = base.chars().take(5).collect();
            candidate = format!("{prefix}{suffix}");
            suffix += 1;
        }
        Ok(candidate)
    }

    pub fn create_project(
        &self,
        name: &str,
        path: &str,
        key: Option<&str>,
        init_git: bool,
        worktree_root: &str,
    ) -> Result<Project> {
        let language = self.language();
        let root = expand_tilde(path);
        if !root.exists() {
            if !init_git {
                return Err(DbError::message(t(
                    language,
                    "error.folder_missing",
                    &[("path", &root.display().to_string())],
                )));
            }
            std::fs::create_dir_all(&root).map_err(|error| {
                DbError::message(t(
                    language,
                    "error.mkdir",
                    &[
                        ("path", &root.display().to_string()),
                        ("error", &error.to_string()),
                    ],
                ))
            })?;
        }
        if !root.is_dir() {
            return Err(DbError::message(t(
                language,
                "error.not_a_folder",
                &[("path", &root.display().to_string())],
            )));
        }
        let root = root.canonicalize().unwrap_or(root);

        if init_git && !worktrees::is_repository(&root) {
            worktrees::init_repository(&root, language)
                .map_err(|error| DbError::message(error.0))?;
        }
        let is_repo = worktrees::is_repository(&root);
        let default_branch = if is_repo {
            worktrees::default_branch(&root)
        } else {
            String::new()
        };

        let root_string = root.display().to_string();
        let project_id = self.with_conn(|conn| {
            let duplicate: Option<i64> = conn
                .query_row("SELECT id FROM projects WHERE path = ?1", params![root_string], |row| row.get(0))
                .optional()?;
            if duplicate.is_some() {
                return Err(DbError::message(t(language, "error.project_duplicate", &[])));
            }
            let key = self.next_project_key(conn, key, name)?;
            let now = format_timestamp(now());
            conn.execute(
                "INSERT INTO projects (key, name, path, default_branch, worktree_root, description, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, '', ?6, ?6)",
                params![key, name.trim(), root_string, default_branch, worktree_root.trim(), now],
            )?;
            Ok(conn.last_insert_rowid())
        })?;
        let project = self
            .get_project(project_id)?
            .expect("project just inserted");
        self.set_active_project(Some(project.id))?;
        Ok(project)
    }

    /// Delete a project and everything attached to it.
    ///
    /// The `projects` row is removed; the `ON DELETE CASCADE` foreign keys
    /// take care of its tickets, their dependencies and their run logs. When
    /// `remove_worktrees` is set, every worktree registered on the project
    /// repository is force-removed (`git worktree remove --force` + `prune`),
    /// whether or not a ticket still references it; the git repository itself
    /// is **never** modified and the local `cascade/<code>` branches are kept,
    /// so no ticket work is lost.
    ///
    /// After the worktrees are gone, the default worktree base folder
    /// (`~/.cascade/worktrees/<key>`) is pruned when it is empty and lives
    /// under the Cascade home; a custom `worktree_root` pointing anywhere else
    /// is never touched. Failures of the filesystem cleanup are silent: the
    /// deletion itself is what matters and the poller reconciles the UI.
    ///
    /// Returns `true` when the project existed and was deleted, `false` when
    /// it was already gone.
    pub fn delete_project(&self, project_id: i64, remove_worktrees: bool) -> Result<bool> {
        let Some(project) = self.get_project(project_id)? else {
            return Ok(false);
        };
        let tickets = self.list_tickets(Some(project_id))?;
        self.with_conn(|conn| {
            conn.execute("DELETE FROM projects WHERE id = ?1", params![project_id])?;
            Ok(())
        })?;
        if remove_worktrees {
            let language = self.language();
            // Every worktree registered on the repository goes, whether or not
            // a ticket still references it (checkouts can outlive their
            // ticket). `remove_worktree` only ever touches paths git itself
            // registers on *this* repository, so nothing else can be harmed.
            for info in worktrees::list_worktrees(&project) {
                let _ = worktrees::remove_worktree(&project, &info.path, language);
            }
            // Stale ticket paths (folder already gone, or no longer
            // registered) are handled too: `remove_worktree` prunes or
            // refuses silently.
            for ticket in tickets {
                if !ticket.worktree_path.is_empty() {
                    let _ = worktrees::remove_worktree(
                        &project,
                        Path::new(&ticket.worktree_path),
                        language,
                    );
                }
            }
            worktrees::prune_worktree_base(&project, &self.paths);
        }
        if self.config.get().active_project_id == Some(project_id) {
            let remaining = self.list_projects()?;
            self.config
                .update(|config| config.active_project_id = remaining.first().map(|p| p.id));
        }
        Ok(true)
    }

    // ------------------------------------------------------------------ //
    // Graph
    // ------------------------------------------------------------------ //

    fn edges_raw(&self, project_id: Option<i64>) -> Result<Vec<Edge>> {
        self.with_conn(|conn| {
            let mut edges = Vec::new();
            match project_id {
                Some(id) => {
                    let mut statement = conn.prepare(
                        "SELECT d.ticket_id, d.depends_on_id FROM dependencies d
                         JOIN tickets t ON t.id = d.ticket_id WHERE t.project_id = ?1",
                    )?;
                    let rows =
                        statement.query_map(params![id], |row| Ok((row.get(0)?, row.get(1)?)))?;
                    for row in rows {
                        edges.push(row?);
                    }
                }
                None => {
                    let mut statement =
                        conn.prepare("SELECT ticket_id, depends_on_id FROM dependencies")?;
                    let rows = statement.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
                    for row in rows {
                        edges.push(row?);
                    }
                }
            }
            Ok(edges)
        })
    }

    pub fn edges(&self, project_id: Option<i64>) -> Result<Vec<Edge>> {
        self.edges_raw(project_id)
    }

    fn refs(&self, conn: &Connection, project_id: Option<i64>) -> Result<HashMap<i64, TicketRef>> {
        let mut refs = HashMap::new();
        let mut collect = |statement: &mut rusqlite::Statement| -> Result<()> {
            let rows = statement.query_map([], |row| {
                Ok(TicketRef {
                    id: row.get(0)?,
                    code: row.get(1)?,
                    title: row.get(2)?,
                    status: Status::parse(&row.get::<_, String>(3)?).unwrap_or_default(),
                })
            })?;
            for row in rows {
                let reference = row?;
                refs.insert(reference.id, reference);
            }
            Ok(())
        };
        match project_id {
            Some(id) => {
                let mut statement = conn
                    .prepare("SELECT id, code, title, status FROM tickets WHERE project_id = ?1")?;
                let rows = statement.query_map(params![id], |row| {
                    Ok(TicketRef {
                        id: row.get(0)?,
                        code: row.get(1)?,
                        title: row.get(2)?,
                        status: Status::parse(&row.get::<_, String>(3)?).unwrap_or_default(),
                    })
                })?;
                for row in rows {
                    let reference = row?;
                    refs.insert(reference.id, reference);
                }
            }
            None => {
                let mut statement = conn.prepare("SELECT id, code, title, status FROM tickets")?;
                collect(&mut statement)?;
            }
        }
        Ok(refs)
    }

    // ------------------------------------------------------------------ //
    // Tickets
    // ------------------------------------------------------------------ //

    pub fn list_tickets(&self, project_id: Option<i64>) -> Result<Vec<Ticket>> {
        let edges = self.edges_raw(project_id)?;
        let parents = dag::build_parents(&edges);
        let children = dag::build_children(&edges);
        self.with_conn(|conn| {
            let refs = self.refs(conn, project_id)?;
            let mut tickets = Vec::new();
            let mut statement = match project_id {
                Some(_) => conn
                    .prepare("SELECT * FROM tickets WHERE project_id = ?1 ORDER BY position, id")?,
                None => conn.prepare("SELECT * FROM tickets ORDER BY position, id")?,
            };
            let rows = match project_id {
                Some(id) => statement.query_map(params![id], ticket_from_row)?,
                None => statement.query_map([], ticket_from_row)?,
            };
            for row in rows {
                let mut ticket = row?;
                ticket.parents = parents
                    .get(&ticket.id)
                    .map(|ids| ids.iter().filter_map(|id| refs.get(id).cloned()).collect())
                    .unwrap_or_default();
                ticket.children = children
                    .get(&ticket.id)
                    .map(|ids| ids.iter().filter_map(|id| refs.get(id).cloned()).collect())
                    .unwrap_or_default();
                tickets.push(ticket);
            }
            Ok(tickets)
        })
    }

    pub fn get_ticket(&self, ticket_id: i64) -> Result<Option<Ticket>> {
        let project_id = self.with_conn(|conn| {
            let value: Option<Option<i64>> = conn
                .query_row(
                    "SELECT project_id FROM tickets WHERE id = ?1",
                    params![ticket_id],
                    |row| row.get(0),
                )
                .optional()?;
            Ok(value.flatten())
        })?;
        let Some(project_id) = project_id else {
            return Ok(None);
        };
        let edges = self.edges_raw(Some(project_id))?;
        let parents = dag::build_parents(&edges);
        let children = dag::build_children(&edges);
        self.with_conn(|conn| {
            let refs = self.refs(conn, Some(project_id))?;
            let ticket = conn
                .query_row(
                    "SELECT * FROM tickets WHERE id = ?1",
                    params![ticket_id],
                    ticket_from_row,
                )
                .optional()?;
            Ok(ticket.map(|mut ticket| {
                ticket.parents = parents
                    .get(&ticket.id)
                    .map(|ids| ids.iter().filter_map(|id| refs.get(id).cloned()).collect())
                    .unwrap_or_default();
                ticket.children = children
                    .get(&ticket.id)
                    .map(|ids| ids.iter().filter_map(|id| refs.get(id).cloned()).collect())
                    .unwrap_or_default();
                ticket
            }))
        })
    }

    /// Allocate the next code of the project.
    ///
    /// The number comes from the persisted `ticket_sequences` counter, never
    /// from a row count: a deleted code is retired for good, even when every
    /// ticket of the project is gone.
    fn next_code(&self, conn: &Connection, project: &Project) -> Result<String> {
        Ok(format!(
            "{}-{}",
            project.key,
            next_ticket_number(conn, &project.key)?
        ))
    }

    pub fn create_ticket(
        &self,
        project_id: Option<i64>,
        title: &str,
        intent: &str,
        status: Status,
        spec: &str,
    ) -> Result<Ticket> {
        let language = self.language();
        let Some(project_id) = project_id.or(self.config.get().active_project_id) else {
            return Err(DbError::message(t(
                language,
                "error.no_active_project",
                &[],
            )));
        };
        let Some(project) = self.get_project(project_id)? else {
            return Err(DbError::message(t(language, "error.project_missing", &[])));
        };
        let title = title.trim();
        // `agent_role` is a derived column: it always follows the column the
        // ticket lands in, never a user choice.
        let role = Role::for_status(status).as_str();
        let ticket_id = self.with_conn(|conn| {
            let code = self.next_code(conn, &project)?;
            let count: i64 = conn.query_row(
                "SELECT COUNT(*) FROM tickets WHERE status = ?1 AND project_id = ?2",
                params![status.as_str(), project.id],
                |row| row.get(0),
            )?;
            let now = format_timestamp(now());
            conn.execute(
                "INSERT INTO tickets (project_id, code, title, intent, spec, status, agent_role, summary,
                    worktree_path, worktree_branch, changed_files, position, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, '', '', '', '[]', ?8, ?9, ?9)",
                params![
                    project.id,
                    code,
                    title,
                    intent,
                    spec,
                    status.as_str(),
                    role,
                    (count as f64) * 1000.0,
                    now
                ],
            )?;
            Ok(conn.last_insert_rowid())
        })?;
        self.add_log(
            ticket_id,
            LogLevel::Info,
            &t(
                language,
                "log.ticket_created",
                &[("status", &status_label(language, status.as_str()))],
            ),
            "",
        )?;
        Ok(self.get_ticket(ticket_id)?.expect("ticket just inserted"))
    }

    pub fn update_ticket(&self, ticket_id: i64, patch: &TicketPatch) -> Result<Option<Ticket>> {
        self.with_conn(|conn| {
            let mut assignments: Vec<String> = Vec::new();
            let mut values: Vec<Box<dyn rusqlite::ToSql>> = Vec::new();
            macro_rules! push {
                ($field:expr, $column:expr) => {
                    if let Some(value) = $field {
                        assignments.push(format!("{} = ?", $column));
                        values.push(Box::new(value));
                    }
                };
            }
            push!(patch.title.clone(), "title");
            push!(patch.intent.clone(), "intent");
            push!(patch.spec.clone(), "spec");
            push!(patch.summary.clone(), "summary");
            push!(patch.worktree_path.clone(), "worktree_path");
            push!(patch.worktree_branch.clone(), "worktree_branch");
            push!(patch.pr_url.clone(), "pr_url");
            push!(patch.pr_number, "pr_number");
            push!(patch.review_notes.clone(), "review_notes");
            push!(patch.base_branch.clone(), "base_branch");
            if let Some(state) = patch.pr_state {
                assignments.push("pr_state = ?".to_string());
                values.push(Box::new(state.as_str().to_string()));
            }
            if let Some(verdict) = patch.review_verdict {
                assignments.push("review_verdict = ?".to_string());
                values.push(Box::new(verdict.as_str().to_string()));
            }
            if let Some(status) = patch.status {
                assignments.push("status = ?".to_string());
                values.push(Box::new(status.as_str().to_string()));
                // Defensive rule: a status change carries the derived role
                // unless the caller pins one explicitly (tests, exports).
                if patch.agent_role.is_none() {
                    assignments.push("agent_role = ?".to_string());
                    values.push(Box::new(Role::for_status(status).as_str().to_string()));
                }
            }
            if let Some(role) = patch.agent_role {
                assignments.push("agent_role = ?".to_string());
                values.push(Box::new(role.as_str().to_string()));
            }
            if let Some(files) = &patch.changed_files {
                assignments.push("changed_files = ?".to_string());
                values.push(Box::new(
                    serde_json::to_string(files).unwrap_or_else(|_| "[]".into()),
                ));
            }
            if let Some(position) = patch.position {
                assignments.push("position = ?".to_string());
                values.push(Box::new(position));
            }
            assignments.push("updated_at = ?".to_string());
            values.push(Box::new(format_timestamp(now())));
            values.push(Box::new(ticket_id));

            let sql = format!("UPDATE tickets SET {} WHERE id = ?", assignments.join(", "));
            let params: Vec<&dyn rusqlite::ToSql> =
                values.iter().map(|value| value.as_ref()).collect();
            conn.execute(&sql, params.as_slice())?;
            Ok(())
        })?;
        self.get_ticket(ticket_id)
    }

    pub fn set_status(&self, ticket_id: i64, status: Status) -> Result<Option<Ticket>> {
        self.with_conn(|conn| {
            let now = format_timestamp(now());
            // Status and agent role move together: every transition rewrites the
            // derived role so the card always names the agent of its column.
            let role = Role::for_status(status).as_str();
            match status {
                Status::Running => {
                    conn.execute(
                        "UPDATE tickets SET status = ?1, agent_role = ?2, updated_at = ?3,
                            started_at = COALESCE(started_at, ?3) WHERE id = ?4",
                        params![status.as_str(), role, now, ticket_id],
                    )?;
                }
                Status::Done => {
                    conn.execute(
                        "UPDATE tickets SET status = ?1, agent_role = ?2, updated_at = ?3,
                            finished_at = ?3 WHERE id = ?4",
                        params![status.as_str(), role, now, ticket_id],
                    )?;
                }
                _ => {
                    conn.execute(
                        "UPDATE tickets SET status = ?1, agent_role = ?2, updated_at = ?3 WHERE id = ?4",
                        params![status.as_str(), role, now, ticket_id],
                    )?;
                }
            }
            Ok(())
        })?;
        self.get_ticket(ticket_id)
    }

    /// Read a ticket row without hydrating its dependency graph.
    ///
    /// `get_ticket` reports a ticket whose `project_id` is `NULL` as missing;
    /// deletion must still see — and remove — such a legacy orphan, so it
    /// reads the row directly. It also avoids three graph queries for a row
    /// that is about to disappear.
    fn ticket_row(&self, ticket_id: i64) -> Result<Option<Ticket>> {
        self.with_conn(|conn| {
            let ticket = conn
                .query_row(
                    "SELECT * FROM tickets WHERE id = ?1",
                    params![ticket_id],
                    ticket_from_row,
                )
                .optional()?;
            Ok(ticket)
        })
    }

    /// Delete a ticket, its worktree, its dependencies and its logs.
    ///
    /// The checkout is removed *before* any row is touched: when git refuses,
    /// the call returns [`DbError`] and the database is left exactly as it
    /// was, so the caller can retry. The `cascade/<code>` branch is never
    /// deleted, so the ticket work stays in git.
    ///
    /// A ticket whose project cannot be resolved (legacy row with a `NULL`
    /// `project_id`, or a project already deleted) is removed from the
    /// database only — there is no worktree metadata to reconcile. An unknown
    /// id is a no-op, which keeps repeated deletions harmless.
    ///
    /// Returns `true` when a worktree checkout was actually removed from disk
    /// (so the UI can say so), `false` when there was none to remove.
    pub fn delete_ticket(&self, ticket_id: i64) -> Result<bool> {
        let Some(ticket) = self.ticket_row(ticket_id)? else {
            return Ok(false);
        };
        let language = self.language();
        let mut worktree_removed = false;
        if let Some(project) = ticket
            .project_id
            .and_then(|id| self.get_project(id).ok().flatten())
        {
            // Deliberately outside `with_conn`: a `git worktree remove` may
            // take seconds and must never freeze the board poller. The worktree
            // lock taken by `remove_ticket_worktree` serialises it against a
            // concurrent `ensure_worktree` on the same repository.
            worktree_removed = worktrees::remove_ticket_worktree(
                &project,
                &self.paths,
                &ticket.code,
                &ticket.worktree_path,
                language,
            )
            .map_err(|error| {
                DbError::message(t(
                    language,
                    "error.ticket_delete_worktree",
                    &[("code", &ticket.code), ("error", &error.0)],
                ))
            })?;
            worktrees::prune_worktree_base(&project, &self.paths);
        }
        self.with_conn(|conn| {
            conn.execute(
                "DELETE FROM dependencies WHERE ticket_id = ?1 OR depends_on_id = ?1",
                params![ticket_id],
            )?;
            conn.execute(
                "DELETE FROM run_logs WHERE ticket_id = ?1",
                params![ticket_id],
            )?;
            conn.execute("DELETE FROM tickets WHERE id = ?1", params![ticket_id])?;
            Ok(())
        })?;
        Ok(worktree_removed)
    }

    // ------------------------------------------------------------------ //
    // Dependencies
    // ------------------------------------------------------------------ //

    /// Replace the parents of `ticket_id`; refuses cycles and cross-project links.
    /// Returns the message to display (success or refusal reason).
    pub fn set_dependencies(&self, ticket_id: i64, parent_ids: &[i64]) -> Result<(bool, String)> {
        let language = self.language();
        let wanted: BTreeSet<i64> = parent_ids
            .iter()
            .copied()
            .filter(|parent| *parent != ticket_id)
            .collect();
        let Some(ticket) = self.get_ticket(ticket_id)? else {
            return Ok((false, t(language, "error.ticket_missing", &[])));
        };
        if !wanted.is_empty() {
            for parent in &wanted {
                match self.get_ticket(*parent)? {
                    None => {
                        return Ok((
                            false,
                            t(
                                language,
                                "error.dep_missing",
                                &[("ids", &parent.to_string())],
                            ),
                        ));
                    }
                    Some(found) if found.project_id != ticket.project_id => {
                        return Ok((false, t(language, "error.dep_cross_project", &[])));
                    }
                    Some(_) => {}
                }
            }
        }

        let edges = self.edges_raw(ticket.project_id)?;
        let current: BTreeSet<i64> = edges
            .iter()
            .filter(|(child, _)| *child == ticket_id)
            .map(|(_, parent)| *parent)
            .collect();
        if current == wanted {
            return Ok((true, t(language, "error.deps_unchanged", &[])));
        }
        let mut candidates: Vec<Edge> = edges
            .iter()
            .copied()
            .filter(|(child, _)| *child != ticket_id)
            .collect();
        candidates.extend(wanted.iter().map(|parent| (ticket_id, *parent)));
        let ids: Vec<i64> = self
            .list_tickets(ticket.project_id)?
            .iter()
            .map(|ticket| ticket.id)
            .collect();
        if let Some(cycle) = dag::detect_cycle(&ids, &candidates) {
            let path = cycle
                .iter()
                .map(|node| node.to_string())
                .collect::<Vec<_>>()
                .join(" → ");
            return Ok((false, t(language, "error.cycle", &[("path", &path)])));
        }

        self.with_conn(|conn| {
            conn.execute("DELETE FROM dependencies WHERE ticket_id = ?1", params![ticket_id])?;
            let now = format_timestamp(now());
            for parent in &wanted {
                conn.execute(
                    "INSERT INTO dependencies (ticket_id, depends_on_id, created_at) VALUES (?1, ?2, ?3)",
                    params![ticket_id, parent, now],
                )?;
            }
            conn.execute(
                "UPDATE tickets SET updated_at = ?1 WHERE id = ?2",
                params![now, ticket_id],
            )?;
            Ok(())
        })?;

        if wanted.is_empty() {
            self.add_log(
                ticket_id,
                LogLevel::Info,
                &t(language, "log.deps_cleared", &[]),
                "",
            )?;
        } else {
            let ids = wanted
                .iter()
                .map(|parent| parent.to_string())
                .collect::<Vec<_>>()
                .join(", ");
            self.add_log(
                ticket_id,
                LogLevel::Info,
                &t(language, "log.deps_updated", &[("ids", &ids)]),
                "",
            )?;
        }
        Ok((true, t(language, "log.deps_saved", &[])))
    }

    // ------------------------------------------------------------------ //
    // Logs
    // ------------------------------------------------------------------ //

    pub fn add_log(
        &self,
        ticket_id: i64,
        level: LogLevel,
        message: &str,
        run_id: &str,
    ) -> Result<()> {
        self.with_conn(|conn| {
            conn.execute(
                "INSERT INTO run_logs (ticket_id, level, message, run_id, created_at) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![ticket_id, level.as_str(), message, run_id, format_timestamp(now())],
            )?;
            Ok(())
        })
    }

    pub fn logs(&self, ticket_id: i64, after_id: i64, limit: usize) -> Result<Vec<LogEntry>> {
        self.with_conn(|conn| {
            let mut statement = conn.prepare(
                "SELECT id, ticket_id, level, message, run_id, created_at FROM run_logs
                 WHERE ticket_id = ?1 AND id > ?2 ORDER BY id LIMIT ?3",
            )?;
            let rows = statement.query_map(params![ticket_id, after_id, limit as i64], |row| {
                Ok(LogEntry {
                    id: row.get(0)?,
                    ticket_id: row.get(1)?,
                    level: LogLevel::parse(&row.get::<_, String>(2)?),
                    message: row.get(3)?,
                    run_id: row.get(4)?,
                    created_at: parse_timestamp(&row.get::<_, String>(5)?).unwrap_or_else(now),
                })
            })?;
            let mut entries = Vec::new();
            for row in rows {
                entries.push(row?);
            }
            Ok(entries)
        })
    }

    pub fn clear_logs(&self, ticket_id: i64) -> Result<()> {
        self.with_conn(|conn| {
            conn.execute(
                "DELETE FROM run_logs WHERE ticket_id = ?1",
                params![ticket_id],
            )?;
            Ok(())
        })
    }

    // ------------------------------------------------------------------ //
    // Polling
    // ------------------------------------------------------------------ //

    /// Cheap fingerprint used by the UI poller to detect changes.
    pub fn signature(&self, project_id: Option<i64>) -> Result<String> {
        self.with_conn(|conn| {
            let (ticket_count, ticket_updated, spec_length, log_max, log_count, dep_count) =
                match project_id {
                    Some(id) => {
                        let (count, updated, length): (i64, Option<String>, i64) = conn.query_row(
                            "SELECT COUNT(*), MAX(updated_at), COALESCE(SUM(LENGTH(spec)), 0)
                             FROM tickets WHERE project_id = ?1",
                            params![id],
                            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                        )?;
                        let (log_max, log_count): (i64, i64) = conn.query_row(
                            "SELECT COALESCE(MAX(l.id), 0), COUNT(l.id) FROM run_logs l
                             JOIN tickets t ON t.id = l.ticket_id WHERE t.project_id = ?1",
                            params![id],
                            |row| Ok((row.get(0)?, row.get(1)?)),
                        )?;
                        let dep_count: i64 = conn.query_row(
                            "SELECT COUNT(d.ticket_id) FROM dependencies d
                             JOIN tickets t ON t.id = d.ticket_id WHERE t.project_id = ?1",
                            params![id],
                            |row| row.get(0),
                        )?;
                        (count, updated, length, log_max, log_count, dep_count)
                    }
                    None => {
                        let (count, updated, length): (i64, Option<String>, i64) = conn.query_row(
                            "SELECT COUNT(*), MAX(updated_at), COALESCE(SUM(LENGTH(spec)), 0) FROM tickets",
                            [],
                            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                        )?;
                        let (log_max, log_count): (i64, i64) = conn.query_row(
                            "SELECT COALESCE(MAX(id), 0), COUNT(id) FROM run_logs",
                            [],
                            |row| Ok((row.get(0)?, row.get(1)?)),
                        )?;
                        let dep_count: i64 =
                            conn.query_row("SELECT COUNT(ticket_id) FROM dependencies", [], |row| row.get(0))?;
                        (count, updated, length, log_max, log_count, dep_count)
                    }
                };
            let (project_count, project_updated): (i64, Option<String>) = conn.query_row(
                "SELECT COUNT(*), MAX(updated_at) FROM projects",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )?;
            Ok(format!(
                "{ticket_count}|{}|{spec_length}|{log_max}|{log_count}|{dep_count}|{project_count}|{}",
                ticket_updated.unwrap_or_default(),
                project_updated.unwrap_or_default()
            ))
        })
    }

    pub fn stats(&self, project_id: Option<i64>) -> Result<Stats> {
        self.with_conn(|conn| {
            let mut stats = Stats::default();
            let mut statement = conn.prepare(
                "SELECT status, COUNT(*) FROM tickets
                 WHERE (?1 IS NULL OR project_id = ?1) GROUP BY status",
            )?;
            let rows = statement.query_map(params![project_id], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
            })?;
            for row in rows {
                let (status, count) = row?;
                if let Some(status) = Status::parse(&status) {
                    for _ in 0..count {
                        stats.add(status);
                    }
                }
            }
            Ok(stats)
        })
    }

    // ------------------------------------------------------------------ //
    // Legacy adoption & demo bootstrap
    // ------------------------------------------------------------------ //

    fn adopt_orphan_tickets(&self) -> Result<()> {
        let orphans: i64 = self.with_conn(|conn| {
            Ok(conn.query_row(
                "SELECT COUNT(*) FROM tickets WHERE project_id IS NULL",
                [],
                |row| row.get(0),
            )?)
        })?;
        if orphans == 0 {
            return Ok(());
        }
        let language = self.language();
        let projects = self.list_projects()?;
        let project = match projects.first() {
            Some(project) => project.clone(),
            None => {
                let mut workspace = self.config.get().workspace();
                if !workspace.is_dir() {
                    workspace = self.paths.home.join("workspace");
                }
                let name = workspace
                    .file_name()
                    .map(|value| value.to_string_lossy().into_owned())
                    .unwrap_or_else(|| t(language, "error.imported_project", &[]));
                match self.create_project(&name, &workspace.display().to_string(), None, false, "")
                {
                    Ok(project) => project,
                    Err(_) => return Ok(()),
                }
            }
        };
        self.with_conn(|conn| {
            conn.execute(
                "UPDATE tickets SET project_id = ?1 WHERE project_id IS NULL",
                params![project.id],
            )?;
            Ok(())
        })?;
        self.set_active_project(Some(project.id))?;
        Ok(())
    }

    fn seed_if_empty(&self) -> Result<()> {
        let count: i64 = self.with_conn(|conn| {
            Ok(conn.query_row("SELECT COUNT(*) FROM tickets", [], |row| row.get(0))?)
        })?;
        if count > 0 {
            return Ok(());
        }
        let language = self.language();
        let projects = self.list_projects()?;
        let project = match projects.first() {
            Some(project) => project.clone(),
            None => {
                let demo = self.paths.demo_project();
                std::fs::create_dir_all(&demo).ok();
                let readme = demo.join("README.md");
                if !readme.exists() {
                    let _ = std::fs::write(readme, t(language, "demo.readme", &[]));
                }
                match self.create_project(
                    &t(language, "error.demo_project", &[]),
                    &demo.display().to_string(),
                    Some("DEMO"),
                    true,
                    "",
                ) {
                    Ok(project) => project,
                    Err(_) => return Ok(()),
                }
            }
        };
        self.set_active_project(Some(project.id))?;

        let cache = self.create_ticket(
            Some(project.id),
            &t(language, "demo.cache_title", &[]),
            &t(language, "demo.cache_intent", &[]),
            Status::Architecture,
            "",
        )?;
        let tests = self.create_ticket(
            Some(project.id),
            &t(language, "demo.tests_title", &[]),
            &t(language, "demo.tests_intent", &[]),
            Status::Architecture,
            "",
        )?;
        let docs = self.create_ticket(
            Some(project.id),
            &t(language, "demo.docs_title", &[]),
            &t(language, "demo.docs_intent", &[]),
            Status::Backlog,
            "",
        )?;
        let metrics = self.create_ticket(
            Some(project.id),
            &t(language, "demo.metrics_title", &[]),
            &t(language, "demo.metrics_intent", &[]),
            Status::Architecture,
            "",
        )?;
        let _ = self.set_dependencies(tests.id, &[cache.id]);
        let _ = self.set_dependencies(docs.id, &[cache.id, tests.id]);
        let ready = t(language, "log.demo_ready", &[]);
        let _ = self.add_log(cache.id, LogLevel::Info, &ready, "");
        let _ = self.add_log(metrics.id, LogLevel::Info, &ready, "");
        Ok(())
    }
}

/// Allocate the next number of `key`, persisting the counter.
///
/// The number is `max(persisted counter, highest code in use) + 1`, then
/// bumped past any code that still exists (a hand-imported or gapped
/// database). It is monotone: deleting the last ticket never rewinds it, and
/// the counter is keyed by project *key* rather than project id, so deleting
/// and recreating a project keeps counting from where it stopped — the
/// `cascade/<code>` branches of the earlier life still exist in git.
///
/// A number burned by a transaction that fails after this call is acceptable:
/// gaps are allowed, reuse is not.
fn next_ticket_number(conn: &Connection, key: &str) -> Result<i64> {
    let stored: Option<i64> = conn
        .query_row(
            "SELECT last_number FROM ticket_sequences WHERE project_key = ?1",
            params![key],
            |row| row.get(0),
        )
        .optional()?;

    // Project keys only ever contain ASCII alphanumerics (`next_project_key`
    // filters everything else), so the `LIKE` pattern carries no wildcard.
    let prefix = format!("{key}-");
    let mut highest: i64 = 0;
    {
        let mut statement = conn.prepare("SELECT code FROM tickets WHERE code LIKE ?1")?;
        let rows =
            statement.query_map(params![format!("{prefix}%")], |row| row.get::<_, String>(0))?;
        for row in rows {
            let code = row?;
            let Some(suffix) = code.strip_prefix(prefix.as_str()) else {
                continue;
            };
            // Non-numeric suffixes (`API-hotfix`) are not part of the sequence.
            if let Ok(number) = suffix.parse::<i64>() {
                highest = highest.max(number);
            }
        }
    }

    let mut next = stored.unwrap_or(0).max(highest) + 1;
    // Guard against a database where the counter was lost or never written
    // while the code is still in use: never hand out a live code.
    loop {
        let taken: i64 = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM tickets WHERE code = ?1)",
            params![format!("{key}-{next}")],
            |row| row.get(0),
        )?;
        if taken == 0 {
            break;
        }
        next += 1;
    }

    conn.execute(
        "INSERT INTO ticket_sequences (project_key, last_number) VALUES (?1, ?2)
         ON CONFLICT(project_key) DO UPDATE SET last_number = excluded.last_number",
        params![key, next],
    )?;
    Ok(next)
}

fn project_from_row(row: &rusqlite::Row) -> rusqlite::Result<Project> {
    Ok(Project {
        id: row.get(0)?,
        key: row.get(1)?,
        name: row.get(2)?,
        path: row.get(3)?,
        default_branch: row.get(4)?,
        worktree_root: row.get(5)?,
        description: row.get(6)?,
        created_at: parse_timestamp(&row.get::<_, String>(7)?).unwrap_or_else(now),
        updated_at: parse_timestamp(&row.get::<_, String>(8)?).unwrap_or_else(now),
        ticket_count: row.get(9)?,
    })
}

fn ticket_from_row(row: &rusqlite::Row) -> rusqlite::Result<Ticket> {
    let changed_files: String = row.get("changed_files")?;
    Ok(Ticket {
        id: row.get("id")?,
        project_id: row.get("project_id")?,
        code: row.get("code")?,
        title: row.get("title")?,
        intent: row.get("intent")?,
        spec: row.get("spec")?,
        status: Status::parse(&row.get::<_, String>("status")?).unwrap_or_default(),
        agent_role: Role::parse(&row.get::<_, String>("agent_role")?).unwrap_or_default(),
        summary: row.get("summary")?,
        worktree_path: row.get("worktree_path")?,
        worktree_branch: row.get("worktree_branch")?,
        changed_files: serde_json::from_str(&changed_files).unwrap_or_default(),
        pr_url: row.get("pr_url").unwrap_or_default(),
        pr_number: row.get("pr_number").unwrap_or(None),
        pr_state: PrState::parse(
            &row.get::<_, Option<String>>("pr_state")?
                .unwrap_or_default(),
        ),
        review_verdict: ReviewVerdict::parse(
            &row.get::<_, Option<String>>("review_verdict")?
                .unwrap_or_default(),
        ),
        review_notes: row.get("review_notes").unwrap_or_default(),
        base_branch: row.get("base_branch").unwrap_or_default(),
        position: row.get("position")?,
        created_at: parse_timestamp(&row.get::<_, String>("created_at")?).unwrap_or_else(now),
        updated_at: parse_timestamp(&row.get::<_, String>("updated_at")?).unwrap_or_else(now),
        started_at: row
            .get::<_, Option<String>>("started_at")?
            .and_then(|value| parse_timestamp(&value)),
        finished_at: row
            .get::<_, Option<String>>("finished_at")?
            .and_then(|value| parse_timestamp(&value)),
        parents: Vec::new(),
        children: Vec::new(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn database() -> Arc<Database> {
        let dir = std::env::temp_dir().join(format!("cascade-test-{}", uuid::Uuid::new_v4()));
        let paths = AppPaths { home: dir };
        let config = ConfigManager::in_memory(AppConfig {
            language: Language::En,
            ..AppConfig::default()
        });
        Database::open(paths, config, false).unwrap()
    }

    #[test]
    fn timestamps_round_trip_in_sqlalchemy_format() {
        let value = Utc.with_ymd_and_hms(2026, 11, 20, 23, 1, 36).unwrap()
            + chrono::Duration::microseconds(831_585);
        let text = format_timestamp(value);
        assert_eq!(text, "2026-11-20 23:01:36.831585");
        assert_eq!(parse_timestamp(&text), Some(value));
    }

    #[test]
    fn creates_a_project_and_tickets() {
        let dir = std::env::temp_dir().join(format!("cascade-proj-{}", uuid::Uuid::new_v4()));
        let repo = dir.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let db = database();
        let project = db
            .create_project(
                "Cascade API",
                &repo.display().to_string(),
                Some("API"),
                true,
                "",
            )
            .unwrap();
        assert_eq!(project.key, "API");
        assert!(!project.default_branch.is_empty());

        let first = db
            .create_ticket(Some(project.id), "First", "intent", Status::Backlog, "")
            .unwrap();
        let second = db
            .create_ticket(Some(project.id), "Second", "", Status::Architecture, "")
            .unwrap();
        assert_eq!(first.code, "API-1");
        assert_eq!(second.code, "API-2");

        let (ok, _) = db.set_dependencies(second.id, &[first.id]).unwrap();
        assert!(ok);
        let refreshed = db.get_ticket(second.id).unwrap().unwrap();
        assert_eq!(refreshed.parents.len(), 1);
        assert!(refreshed.blocked());

        let tickets = db.list_tickets(Some(project.id)).unwrap();
        assert_eq!(tickets.len(), 2);
        assert_eq!(db.stats(Some(project.id)).unwrap().total(), 2);

        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn refuses_cycles_and_cross_project_links() {
        let dir = std::env::temp_dir().join(format!("cascade-cycle-{}", uuid::Uuid::new_v4()));
        let db = database();
        let project = db
            .create_project(
                "P",
                &dir.join("a").display().to_string(),
                Some("P"),
                true,
                "",
            )
            .unwrap();
        let other = db
            .create_project(
                "O",
                &dir.join("b").display().to_string(),
                Some("O"),
                true,
                "",
            )
            .unwrap();
        let a = db
            .create_ticket(Some(project.id), "A", "", Status::Backlog, "")
            .unwrap();
        let b = db
            .create_ticket(Some(project.id), "B", "", Status::Backlog, "")
            .unwrap();
        let foreign = db
            .create_ticket(Some(other.id), "X", "", Status::Backlog, "")
            .unwrap();

        assert!(db.set_dependencies(b.id, &[a.id]).unwrap().0);
        let (ok, message) = db.set_dependencies(a.id, &[b.id]).unwrap();
        assert!(!ok);
        assert!(!message.is_empty());

        let (ok, _) = db.set_dependencies(a.id, &[foreign.id]).unwrap();
        assert!(!ok, "cross-project dependencies must be refused");

        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn stale_running_tickets_are_reset() {
        let db = database();
        let dir = std::env::temp_dir().join(format!("cascade-stale-{}", uuid::Uuid::new_v4()));
        let project = db
            .create_project("P", &dir.display().to_string(), Some("P"), true, "")
            .unwrap();
        let ticket = db
            .create_ticket(Some(project.id), "T", "", Status::Architecture, "")
            .unwrap();
        db.set_status(ticket.id, Status::Running).unwrap();
        assert_eq!(db.reset_stale_running().unwrap(), 1);
        let stale = db.get_ticket(ticket.id).unwrap().unwrap();
        assert_eq!(stale.status, Status::Architecture);
        // The derived role follows the column it was reset to.
        assert_eq!(stale.agent_role, Role::Architect);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn create_ticket_derives_the_role_from_the_initial_status() {
        let dir = std::env::temp_dir().join(format!("cascade-derive-{}", uuid::Uuid::new_v4()));
        let db = database();
        let project = db
            .create_project("P", &dir.display().to_string(), Some("P"), true, "")
            .unwrap();
        let ready = db
            .create_ticket(Some(project.id), "Ready", "", Status::Architecture, "")
            .unwrap();
        let backlog = db
            .create_ticket(Some(project.id), "Backlog", "", Status::Backlog, "")
            .unwrap();
        assert_eq!(ready.agent_role, Role::Architect);
        assert_eq!(backlog.agent_role, Role::Architect);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn set_status_rewrites_the_derived_role() {
        let dir = std::env::temp_dir().join(format!("cascade-role-{}", uuid::Uuid::new_v4()));
        let db = database();
        let project = db
            .create_project("P", &dir.display().to_string(), Some("P"), true, "")
            .unwrap();
        let ticket = db
            .create_ticket(Some(project.id), "T", "", Status::Architecture, "")
            .unwrap();
        assert_eq!(ticket.agent_role, Role::Architect);
        let chain = [
            (Status::Architecture, Role::Architect),
            (Status::Review, Role::Reviewer),
            (Status::Running, Role::Implementer),
        ];
        for (status, role) in chain {
            let moved = db.set_status(ticket.id, status).unwrap().unwrap();
            assert_eq!(moved.status, status);
            assert_eq!(moved.agent_role, role, "status {}", status.as_str());
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn seeds_a_demo_board_once() {
        let dir = std::env::temp_dir().join(format!("cascade-seed-{}", uuid::Uuid::new_v4()));
        let paths = AppPaths { home: dir.clone() };
        let config = ConfigManager::in_memory(AppConfig::default());
        let db = Database::open(paths, config, true).unwrap();
        let projects = db.list_projects().unwrap();
        assert_eq!(projects.len(), 1);
        assert_eq!(projects[0].key, "DEMO");
        let tickets = db.list_tickets(Some(projects[0].id)).unwrap();
        assert_eq!(tickets.len(), 4);
        assert_eq!(db.stats(Some(projects[0].id)).unwrap().total(), 4);
        // Seeded roles follow the column each demo ticket lives in.
        for ticket in &tickets {
            assert_eq!(
                ticket.agent_role,
                Role::for_status(ticket.status),
                "{} is in {}",
                ticket.code,
                ticket.status.as_str()
            );
        }
        assert!(tickets
            .iter()
            .any(|ticket| ticket.status == Status::Architecture
                && ticket.agent_role == Role::Architect));
        assert!(
            tickets
                .iter()
                .any(|ticket| ticket.status == Status::Backlog
                    && ticket.agent_role == Role::Architect)
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn migrates_a_legacy_database_without_pr_columns() {
        let dir = std::env::temp_dir().join(format!("cascade-legacy-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let database_path = dir.join("cascade.db");
        {
            // Schema written by the pre-PR build (no pr_*/review_*/base_branch).
            let conn = Connection::open(&database_path).unwrap();
            conn.execute_batch(
                r#"
                CREATE TABLE projects (
                    id INTEGER PRIMARY KEY, "key" VARCHAR(12) NOT NULL, name VARCHAR(120) NOT NULL,
                    path TEXT NOT NULL, default_branch VARCHAR(120) NOT NULL,
                    worktree_root TEXT NOT NULL, description TEXT NOT NULL,
                    created_at DATETIME NOT NULL, updated_at DATETIME NOT NULL
                );
                CREATE TABLE tickets (
                    id INTEGER PRIMARY KEY, project_id INTEGER,
                    code VARCHAR(16) NOT NULL, title VARCHAR(240) NOT NULL,
                    intent TEXT NOT NULL, spec TEXT NOT NULL,
                    status VARCHAR(16) NOT NULL, agent_role VARCHAR(16) NOT NULL,
                    summary TEXT NOT NULL, worktree_path TEXT NOT NULL,
                    worktree_branch VARCHAR(160) NOT NULL, changed_files JSON NOT NULL,
                    position FLOAT NOT NULL, created_at DATETIME NOT NULL,
                    updated_at DATETIME NOT NULL, started_at DATETIME, finished_at DATETIME
                );
                CREATE TABLE dependencies (
                    ticket_id INTEGER NOT NULL, depends_on_id INTEGER NOT NULL,
                    created_at DATETIME NOT NULL,
                    PRIMARY KEY (ticket_id, depends_on_id)
                );
                CREATE TABLE run_logs (
                    id INTEGER PRIMARY KEY, ticket_id INTEGER NOT NULL,
                    level VARCHAR(16) NOT NULL, message TEXT NOT NULL,
                    run_id VARCHAR(36) NOT NULL, created_at DATETIME NOT NULL
                );
                INSERT INTO projects VALUES
                    (1, 'OLD', 'Old', '/tmp/old', 'main', '', '', '2026-01-01 00:00:00.000000', '2026-01-01 00:00:00.000000');
                INSERT INTO tickets VALUES
                    (1, 1, 'OLD-1', 'Legacy ticket', '', '', 'review', 'coder', 'done', '/tmp/wt', 'cascade/old-1',
                     '["src/lib.rs"]', 0, '2026-01-01 00:00:00.000000', '2026-01-01 00:00:00.000000', NULL, NULL);
                "#,
            )
            .unwrap();
        }

        let paths = AppPaths { home: dir.clone() };
        let config = ConfigManager::in_memory(AppConfig {
            language: Language::En,
            ..AppConfig::default()
        });
        let db = Database::open(paths, config, false).unwrap();
        let ticket = db.get_ticket(1).unwrap().expect("legacy ticket must open");
        assert_eq!(ticket.code, "OLD-1");
        assert_eq!(ticket.pr_state, PrState::None);
        assert_eq!(ticket.review_verdict, ReviewVerdict::None);
        assert!(ticket.pr_url.is_empty() && ticket.base_branch.is_empty());
        assert_eq!(ticket.changed_files, vec!["src/lib.rs".to_string()]);

        // The migrated columns are writable.
        db.update_ticket(
            ticket.id,
            &TicketPatch {
                pr_url: Some("https://github.com/acme/repo/pull/3".into()),
                pr_number: Some(3),
                pr_state: Some(PrState::Open),
                review_verdict: Some(ReviewVerdict::ChangesRequested),
                review_notes: Some("add a test".into()),
                base_branch: Some("main".into()),
                ..Default::default()
            },
        )
        .unwrap();
        let migrated = db.get_ticket(1).unwrap().unwrap();
        assert_eq!(migrated.pr_number, Some(3));
        assert_eq!(migrated.pr_state, PrState::Open);
        assert_eq!(migrated.review_verdict, ReviewVerdict::ChangesRequested);
        assert_eq!(migrated.base_branch, "main");

        // The replayed schema creates `ticket_sequences` on the existing file,
        // and the counter seeds itself from the codes already there: the
        // legacy `OLD-1` is never handed out again.
        let sequences: i64 = db
            .with_conn(|conn| {
                Ok(conn.query_row(
                    "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'ticket_sequences'",
                    [],
                    |row| row.get(0),
                )?)
            })
            .unwrap();
        assert_eq!(sequences, 1, "the migration creates the sequence table");
        let next = db
            .create_ticket(Some(1), "After migration", "", Status::Backlog, "")
            .unwrap();
        assert_eq!(next.code, "OLD-2");

        let _ = std::fs::remove_dir_all(dir);
    }

    /// A throwaway project rooted in its own temp folder.
    fn project_in(db: &Arc<Database>, key: &str, init_git: bool) -> (std::path::PathBuf, Project) {
        let dir = std::env::temp_dir().join(format!(
            "cascade-{}-{}",
            key.to_lowercase(),
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let project = db
            .create_project(key, &dir.display().to_string(), Some(key), init_git, "")
            .unwrap();
        (dir, project)
    }

    fn create_backlog(db: &Arc<Database>, project: &Project, title: &str) -> Ticket {
        db.create_ticket(Some(project.id), title, "", Status::Backlog, "")
            .unwrap()
    }

    #[test]
    fn sequence_never_reissues_a_deleted_code() {
        let db = database();
        let (dir, project) = project_in(&db, "API", false);
        let first = create_backlog(&db, &project, "First");
        let second = create_backlog(&db, &project, "Second");
        let third = create_backlog(&db, &project, "Third");
        assert_eq!(first.code, "API-1");
        assert_eq!(second.code, "API-2");
        assert_eq!(third.code, "API-3");

        // Deleting the newest ticket must not rewind the counter.
        db.delete_ticket(third.id).unwrap();
        let fourth = create_backlog(&db, &project, "Fourth");
        assert_eq!(fourth.code, "API-4", "a deleted code is retired for good");

        // …nor does deleting a hole in the middle.
        db.delete_ticket(second.id).unwrap();
        let fifth = create_backlog(&db, &project, "Fifth");
        assert_eq!(fifth.code, "API-5");

        // Even with an empty board the sequence keeps counting.
        for ticket in [&first, &fourth, &fifth] {
            db.delete_ticket(ticket.id).unwrap();
        }
        assert!(db.list_tickets(Some(project.id)).unwrap().is_empty());
        let sixth = create_backlog(&db, &project, "Sixth");
        assert_eq!(sixth.code, "API-6");

        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn sequence_is_seeded_from_existing_codes() {
        let db = database();
        let (dir, project) = project_in(&db, "API", false);
        // A database written before `ticket_sequences` existed: codes only.
        db.with_conn(|conn| {
            let now = format_timestamp(now());
            for number in 1..=7_i64 {
                conn.execute(
                    "INSERT INTO tickets (project_id, code, title, intent, spec, status, agent_role,
                        summary, worktree_path, worktree_branch, changed_files, position, created_at, updated_at)
                     VALUES (?1, ?2, 'Legacy', '', '', 'backlog', 'architect', '', '', '', '[]', ?3, ?4, ?4)",
                    params![project.id, format!("API-{number}"), (number as f64) * 1000.0, now],
                )?;
            }
            Ok(())
        })
        .unwrap();
        let stored: i64 = db
            .with_conn(|conn| {
                Ok(
                    conn.query_row("SELECT COUNT(*) FROM ticket_sequences", [], |row| {
                        row.get(0)
                    })?,
                )
            })
            .unwrap();
        assert_eq!(stored, 0, "a legacy database has no sequence row");

        let eighth = create_backlog(&db, &project, "Eighth");
        assert_eq!(eighth.code, "API-8");

        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn sequence_is_independent_per_project() {
        let db = database();
        let (dir_a, project_a) = project_in(&db, "A", false);
        let (dir_b, project_b) = project_in(&db, "B", false);

        let a1 = create_backlog(&db, &project_a, "A first");
        let b1 = create_backlog(&db, &project_b, "B first");
        let a2 = create_backlog(&db, &project_a, "A second");
        let b2 = create_backlog(&db, &project_b, "B second");

        assert_eq!(
            [
                a1.code.as_str(),
                b1.code.as_str(),
                a2.code.as_str(),
                b2.code.as_str()
            ],
            ["A-1", "B-1", "A-2", "B-2"]
        );

        let _ = std::fs::remove_dir_all(dir_a);
        let _ = std::fs::remove_dir_all(dir_b);
    }

    #[test]
    fn delete_ticket_without_worktree_keeps_working() {
        let db = database();
        let (dir, project) = project_in(&db, "PLAIN", false);
        let ticket = create_backlog(&db, &project, "Never executed");
        assert!(ticket.worktree_path.is_empty());

        assert!(
            !db.delete_ticket(ticket.id)
                .expect("a ticket with no worktree is always deletable"),
            "no checkout was removed"
        );
        assert!(db.get_ticket(ticket.id).unwrap().is_none());
        assert!(!db
            .list_tickets(Some(project.id))
            .unwrap()
            .iter()
            .any(|kept| kept.id == ticket.id));
        // Deleting twice is a no-op, not an error.
        assert!(!db.delete_ticket(ticket.id).unwrap());

        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn sequence_survives_project_deletion() {
        let db = database();
        let (dir, project) = project_in(&db, "API", false);
        let first = create_backlog(&db, &project, "First");
        let second = create_backlog(&db, &project, "Second");
        assert_eq!(
            (first.code.as_str(), second.code.as_str()),
            ("API-1", "API-2")
        );

        db.delete_project(project.id, false).unwrap();
        assert!(db.list_tickets(None).unwrap().is_empty());

        // Same key, same folder: the sequence must keep counting, because the
        // `cascade/api-1` and `cascade/api-2` branches still exist in git.
        let reborn = db
            .create_project("API", &dir.display().to_string(), Some("API"), false, "")
            .unwrap();
        assert_eq!(reborn.key, "API");
        let third = create_backlog(&db, &reborn, "Third");
        assert_eq!(
            third.code, "API-3",
            "a recreated project must not reissue a retired code"
        );

        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn delete_ticket_removes_its_worktree_and_keeps_the_branch() {
        let db = database();
        let (dir, project) = project_in(&db, "API", true);
        let parent = create_backlog(&db, &project, "Parent");
        let child = create_backlog(&db, &project, "Child");
        assert!(db.set_dependencies(child.id, &[parent.id]).unwrap().0);
        let info =
            worktrees::ensure_worktree(&project, db.paths(), &child.code, None, Language::En)
                .expect("create the ticket worktree");
        assert!(info.path.join(".git").is_file());
        assert_eq!(worktrees::list_worktrees(&project).len(), 1);

        assert!(
            db.delete_ticket(child.id).unwrap(),
            "a real checkout was removed"
        );

        assert!(!info.path.exists(), "the checkout folder is gone");
        assert!(
            worktrees::list_worktrees(&project).is_empty(),
            "git no longer registers the checkout"
        );
        assert!(
            worktrees::branch_exists(
                Path::new(&project.path),
                &worktrees::branch_for(&child.code)
            ),
            "the cascade/<code> branch survives the deletion"
        );
        assert!(
            !worktrees::worktree_base(&project, db.paths()).exists(),
            "the emptied worktree base is pruned"
        );
        assert!(db.get_ticket(child.id).unwrap().is_none());
        assert!(db.logs(child.id, 0, 10).unwrap().is_empty());
        assert!(
            db.list_tickets(Some(project.id))
                .unwrap()
                .iter()
                .all(|ticket| ticket.id != child.id),
            "the ticket row is gone"
        );
        let kept = db
            .get_ticket(parent.id)
            .unwrap()
            .expect("the parent ticket is untouched");
        assert!(
            kept.children.is_empty(),
            "the dependency edge pointing at the deleted ticket is gone"
        );

        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_failed_worktree_removal_keeps_the_ticket_and_its_rows() {
        let db = database();
        let (dir, project) = project_in(&db, "API", true);
        let parent = create_backlog(&db, &project, "Parent");
        let child = create_backlog(&db, &project, "Child");
        assert!(db.set_dependencies(child.id, &[parent.id]).unwrap().0);
        let info =
            worktrees::ensure_worktree(&project, db.paths(), &child.code, None, Language::En)
                .expect("create the ticket worktree");
        let target = info.path.display().to_string();
        // Git refuses to remove a locked worktree, even with `--force`: this is
        // the realistic failure of a concurrent run holding the checkout.
        let (status, output) = worktrees::git(
            &["worktree", "lock", target.as_str()],
            Path::new(&project.path),
        );
        assert_eq!(status, 0, "lock the worktree: {output}");

        let error = db
            .delete_ticket(child.id)
            .expect_err("a git refusal must surface, not be swallowed");
        let message = error.to_string();
        assert!(
            message.contains(&child.code),
            "the message names the ticket: {message}"
        );
        assert!(
            message.contains("worktree"),
            "the message explains the worktree: {message}"
        );

        // The whole deletion is rolled back: rows and checkout are untouched.
        let kept = db
            .get_ticket(child.id)
            .unwrap()
            .expect("the ticket must survive a refused deletion");
        assert_eq!(kept.parents.len(), 1, "its dependency edge is intact");
        assert!(
            !db.logs(child.id, 0, 10).unwrap().is_empty(),
            "its logs are intact"
        );
        assert!(info.path.exists(), "the checkout was not removed");
        assert!(db
            .list_tickets(Some(project.id))
            .unwrap()
            .iter()
            .any(|t| t.id == child.id));

        let _ = std::fs::remove_dir_all(dir);
    }
}
