//! Worker thread message types for cross-thread communication.
//!
//! This module defines the request and response protocol between the main plugin
//! thread and the background worker thread that handles storage operations. It
//! also implements distributed tracing context propagation across thread boundaries.

use crate::domain::Project;
use serde::{Deserialize, Serialize};

/// Distributed tracing context for cross-thread span propagation.
///
/// Captures the current trace and span IDs from OpenTelemetry to maintain
/// trace continuity when passing messages to the worker thread.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TraceContext {
    /// OpenTelemetry trace ID as a hex string.
    pub trace_id: String,

    /// Parent span ID for linking spans across threads.
    pub parent_span_id: String,
}

impl TraceContext {
    /// Creates a trace context from the current tracing span.
    ///
    /// Extracts the OpenTelemetry trace ID and span ID from the active span.
    /// Returns `None` if the current span context is invalid or not sampled.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use crate::worker::TraceContext;
    ///
    /// let context = TraceContext::from_current();
    /// if let Some(ctx) = context {
    ///     println!("Trace ID: {}", ctx.trace_id);
    /// }
    /// ```
    pub fn from_current() -> Option<Self> {
        use opentelemetry::trace::TraceContextExt;
        use tracing_opentelemetry::OpenTelemetrySpanExt;

        let span = tracing::Span::current();

        let otel_context = span.context();
        let span_ref = otel_context.span();
        let span_context = span_ref.span_context();

        if span_context.is_valid() {
            let trace_id_str = format!("{:032x}", span_context.trace_id());
            let parent_span_id_str = format!("{:016x}", span_context.span_id());

            tracing::debug!(
                trace_id = %trace_id_str,
                parent_span_id = %parent_span_id_str,
                "capturing trace context"
            );

            Some(Self {
                trace_id: trace_id_str,
                parent_span_id: parent_span_id_str,
            })
        } else {
            tracing::debug!("span context is not valid");
            None
        }
    }
}

/// Macro to generate builder methods for `WorkerMessage` variants.
///
/// Generates convenience constructors that automatically attach the current
/// trace context to each message variant.
macro_rules! worker_message_builders {
    (
        $(
            $builder_name:ident($variant:ident { $($field:ident: $ty:ty),* $(,)? })
        ),* $(,)?
    ) => {
        impl WorkerMessage {
            $(
                #[doc = concat!("Create a ", stringify!($variant), " message with current trace context")]
                pub fn $builder_name($($field: $ty),*) -> Self {
                    Self::$variant {
                        $($field,)*
                        trace_context: TraceContext::from_current(),
                    }
                }
            )*
        }
    };
}

worker_message_builders! {
    load_projects(LoadProjects { with_sessions: bool }),
    update_frecency(UpdateFrecency { path: String }),
    add_projects_batch(AddProjectsBatch { projects: Vec<(String, String)> }),
    remove_sessions(RemoveSessions { names: Vec<String> }),
    load_sessions(LoadSessions {}),
    record_session(RecordSession { name: String, project_path: String }),
    set_last_session(SetLastSession { name: String }),
    set_pending_rename(SetPendingRename { key: String, name: String }),
    clear_pending_rename(ClearPendingRename { key: String }),
    record_rename_tombstone(RecordRenameTombstone { name: String }),
}

/// Messages sent from the main thread to the worker thread.
///
/// Each variant corresponds to a storage operation that should be performed
/// asynchronously. All variants include an optional trace context for distributed
/// tracing support.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum WorkerMessage {
    /// Load all projects from storage, optionally including session information.
    LoadProjects {
        /// Whether to include active session associations.
        with_sessions: bool,

        /// Trace context for linking spans across threads.
        #[serde(skip_serializing_if = "Option::is_none")]
        trace_context: Option<TraceContext>,
    },

    /// Update the frecency data for a specific project.
    UpdateFrecency {
        /// Filesystem path of the project to update.
        path: String,

        /// Trace context for linking spans across threads.
        #[serde(skip_serializing_if = "Option::is_none")]
        trace_context: Option<TraceContext>,
    },

    /// Add or update multiple projects in a single transaction.
    AddProjectsBatch {
        /// Project tuples of (path, name) to add.
        projects: Vec<(String, String)>,

        /// Trace context for linking spans across threads.
        #[serde(skip_serializing_if = "Option::is_none")]
        trace_context: Option<TraceContext>,
    },

    /// Remove the named session records (e.g. when a session is killed).
    RemoveSessions {
        /// Session names whose records should be dropped.
        names: Vec<String>,

        /// Trace context for linking spans across threads.
        #[serde(skip_serializing_if = "Option::is_none")]
        trace_context: Option<TraceContext>,
    },

    /// Load persisted session->path records and the last-session marker, so the
    /// Sessions screen can show paths and disambiguated names immediately after
    /// a fresh plugin open (before any new session is created this lifetime).
    LoadSessions {
        /// Trace context for linking spans across threads.
        #[serde(skip_serializing_if = "Option::is_none")]
        trace_context: Option<TraceContext>,
    },

    /// Persist the directory a session was opened against (upsert by name).
    RecordSession {
        /// Zellij session name.
        name: String,

        /// Directory the session was opened against (user-visible `~/...` form).
        project_path: String,

        /// Trace context for linking spans across threads.
        #[serde(skip_serializing_if = "Option::is_none")]
        trace_context: Option<TraceContext>,
    },

    /// Persist the name of the session the user most recently switched away from.
    SetLastSession {
        /// Zellij session name switched away from.
        name: String,

        /// Trace context for linking spans across threads.
        #[serde(skip_serializing_if = "Option::is_none")]
        trace_context: Option<TraceContext>,
    },

    /// Persist a custom session name under its identity key, applied lazily
    /// when that session next becomes current.
    SetPendingRename {
        /// The session's identity: the directory it was opened against, or its
        /// current name for path-less orphans.
        key: String,

        /// Desired display label (slash form; normalized to `:` at apply time).
        name: String,

        /// Trace context for linking spans across threads.
        #[serde(skip_serializing_if = "Option::is_none")]
        trace_context: Option<TraceContext>,
    },

    /// Drop the custom name stored under `key` (killed session, or an orphan's
    /// consumed name-keyed entry).
    ClearPendingRename {
        /// Identity key whose custom name should be cleared.
        key: String,

        /// Trace context for linking spans across threads.
        #[serde(skip_serializing_if = "Option::is_none")]
        trace_context: Option<TraceContext>,
    },

    /// Record that a session was just renamed away from `name`, so phantom
    /// rows for the old name (Zellij's peer cache lags a rename by a few
    /// seconds) can be suppressed across plugin instances.
    RecordRenameTombstone {
        /// The old session name that was renamed away.
        name: String,

        /// Trace context for linking spans across threads.
        #[serde(skip_serializing_if = "Option::is_none")]
        trace_context: Option<TraceContext>,
    },
}

/// Responses sent from the worker thread back to the main thread.
///
/// Each variant corresponds to the completion of a worker operation, either
/// successfully with result data or with an error message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum WorkerResponse {
    /// Projects were successfully loaded from storage.
    ProjectsLoaded {
        /// The loaded projects, sorted by frecency.
        projects: Vec<Project>,
    },

    /// Project frecency was successfully updated.
    FrecencyUpdated {
        /// Path of the updated project.
        path: String,
    },

    /// Multiple projects were successfully added or updated.
    ProjectsBatchAdded {
        /// Number of projects in the batch.
        count: usize,

        /// All projects after the batch operation, sorted by frecency.
        projects: Vec<Project>,
    },

    /// Sessions were successfully synchronized.
    SessionsSynced {
        /// Number of sessions synchronized.
        count: usize,
    },

    /// Persisted session records were loaded from storage.
    SessionsLoaded {
        /// `(session_name, project_path)` pairs recorded for known sessions.
        sessions: Vec<(String, String)>,

        /// The most recently switched-away-from session name, if any.
        last_session: Option<String>,

        /// Stored custom names as `(identity_key, display_label)` pairs, where
        /// the key is a directory path or an orphan's session name.
        pending_renames: Vec<(String, String)>,

        /// Old session names with a fresh rename tombstone: rows under these
        /// names are Zellij peer-cache phantoms and are suppressed.
        rename_tombstones: Vec<String>,
    },

    /// An error occurred during the worker operation.
    Error {
        /// Human-readable error message.
        message: String,
    },
}
