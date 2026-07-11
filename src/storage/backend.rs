//! Storage backend abstraction.
//!
//! This module defines the [`Storage`] trait that abstracts over different persistence
//! backends. This allows seamless switching between storage implementations without
//! changing business logic.
//!
//! # Design Philosophy
//!
//! The trait is designed to be minimal and focused on the actual operations needed
//! by the application, not a generic ORM. Each method maps directly to a use case
//! in the worker thread.

use crate::domain::error::Result;
use crate::storage::models::{ProjectRecord, SessionRecord};

/// Abstraction over persistent storage backends.
///
/// Implementations must provide thread-safe access to project and session data
/// with support for frecency-based sorting and batch operations.
///
/// # Implementations
///
/// - [`JsonStorage`]: Uses JSON file with atomic writes (default)
///
/// # Examples
///
/// ```no_run
/// use zessionizer::storage::{Storage, JsonStorage};
/// use std::path::PathBuf;
///
/// let mut storage = JsonStorage::new(PathBuf::from("/tmp/projects.json"))?;
/// let projects = storage.get_all_projects()?;
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
pub trait Storage: Send {
    /// Adds or updates a project in storage.
    ///
    /// If a project with the same path exists, updates it. Otherwise inserts new.
    /// Returns the ID or index of the stored project.
    ///
    /// # Errors
    ///
    /// Returns an error if the storage operation fails.
    fn add_project(&mut self, project: &ProjectRecord) -> Result<i64>;

    /// Adds or updates multiple projects in a single operation.
    ///
    /// More efficient than calling [`add_project`] in a loop. Returns the list
    /// of successfully stored projects (may differ from input due to deduplication).
    ///
    /// # Errors
    ///
    /// Returns an error if the batch operation fails. Some backends may perform
    /// partial writes before failing.
    fn add_projects_batch(&mut self, projects: &[ProjectRecord]) -> Result<Vec<ProjectRecord>>;

    /// Retrieves all projects from storage.
    ///
    /// Projects are returned unsorted. The caller is responsible for applying
    /// frecency sorting using [`crate::storage::frecency::calculate_score`].
    ///
    /// # Errors
    ///
    /// Returns an error if the read operation fails.
    fn get_all_projects(&self) -> Result<Vec<ProjectRecord>>;

    /// Updates the access timestamp and increments access count for a project.
    ///
    /// This is called when the user selects a project, maintaining frecency data.
    ///
    /// # Errors
    ///
    /// Returns an error if the project doesn't exist or the update fails.
    fn update_project_access(&mut self, path: &str, timestamp: i64) -> Result<()>;

    /// Retrieves a single project by its filesystem path.
    ///
    /// Returns `Ok(None)` if the project doesn't exist.
    ///
    /// # Errors
    ///
    /// Returns an error if the read operation fails.
    fn get_project_by_path(&self, path: &str) -> Result<Option<ProjectRecord>>;

    /// Retrieves all session records.
    ///
    /// Sessions link Zellij session names to project paths, used for showing
    /// active session indicators in the UI.
    ///
    /// # Errors
    ///
    /// Returns an error if the read operation fails.
    fn get_all_sessions(&self) -> Result<Vec<SessionRecord>>;

    /// Removes the named session records from storage.
    ///
    /// Used when sessions are explicitly killed. We deliberately do **not** prune
    /// records against a snapshot of "currently active" sessions: Zellij's
    /// session list can arrive transiently incomplete (only the current session
    /// until a full refresh lands), so a retain-active strategy would wipe live
    /// sessions' recorded paths. Records for sessions that die while the plugin
    /// is closed simply linger harmlessly until their name is reused.
    ///
    /// # Errors
    ///
    /// Returns an error if the write fails.
    fn remove_sessions(&mut self, names: &[String]) -> Result<()>;

    /// Records the directory a session was opened against, so the path survives
    /// across plugin opens (the in-memory state is wiped every time the plugin
    /// closes). Upserts by session name.
    ///
    /// # Errors
    ///
    /// Returns an error if the write fails.
    fn upsert_session(&mut self, name: &str, project_path: &str) -> Result<()>;

    /// Records the name of the session the user most recently switched *away*
    /// from, used to surface it first on the Sessions screen.
    ///
    /// # Errors
    ///
    /// Returns an error if the write fails.
    fn set_last_session(&mut self, name: &str) -> Result<()>;

    /// Returns the most recently switched-away-from session name, if any.
    ///
    /// # Errors
    ///
    /// Returns an error if the read fails.
    fn get_last_session(&self) -> Result<Option<String>>;

    /// Persists a custom session name: identity `key` -> display label `name`
    /// (slash form; `/` is normalized to `:` at apply time). The key is the
    /// directory the session was opened against (stable across renames), or the
    /// session's current name for path-less orphans. Applied lazily the next
    /// time that session becomes current (see the lazy-rename hack). Upserts.
    ///
    /// # Errors
    ///
    /// Returns an error if the write fails.
    fn set_pending_rename(&mut self, key: &str, name: &str) -> Result<()>;

    /// Drops the custom name stored under `key` (killed session, or an
    /// orphan's consumed name-keyed entry). No-op if none is stored.
    ///
    /// # Errors
    ///
    /// Returns an error if the write fails.
    fn clear_pending_rename(&mut self, key: &str) -> Result<()>;

    /// Returns all stored custom names as `(identity_key, display_label)` pairs.
    ///
    /// # Errors
    ///
    /// Returns an error if the read fails.
    fn get_all_pending_renames(&self) -> Result<Vec<(String, String)>>;

    /// Records that a session named `old_name` was just renamed away.
    ///
    /// Zellij's peer-session cache keeps reporting the old name as a live
    /// session for a few seconds after a rename; a fresh tombstone lets the
    /// UI suppress that phantom row. Tombstones expire on their own.
    ///
    /// # Errors
    ///
    /// Returns an error if the write fails.
    fn record_rename_tombstone(&mut self, old_name: &str) -> Result<()>;

    /// Returns the session names with a still-fresh rename tombstone.
    ///
    /// # Errors
    ///
    /// Returns an error if the read fails.
    fn get_fresh_rename_tombstones(&self) -> Result<Vec<String>>;
}
