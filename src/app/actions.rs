//! Actions representing side effects to be executed by the plugin runtime.
//!
//! This module defines the [`Action`] type, which represents imperative commands
//! produced by the event handler after processing user input or system events.
//! Actions bridge pure state transformations and effectful operations like
//! rendering UI, managing sessions, or communicating with background workers.
//!
//! # Architecture
//!
//! The event handler returns a `Vec<Action>` after processing each event, allowing
//! multiple side effects to be queued atomically. The plugin runtime executes
//! these actions in sequence via the action processor.
//!
//! # Example
//!
//! ```rust
//! use crate::app::Action;
//! use crate::worker::WorkerMessage;
//! use std::path::PathBuf;
//!
//! let actions = vec![
//!     Action::PostToWorker(WorkerMessage::load_projects(false)),
//! ];
//! ```

use crate::worker::WorkerMessage;
use std::path::PathBuf;

/// Commands representing side effects to be executed by the plugin runtime.
///
/// Actions are produced by the event handler and executed by the action processor.
/// They represent the boundary between pure state transformations and effectful
/// operations like session management and worker communication.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// Closes the focused floating pane, hiding the plugin UI.
    ///
    /// Sent when the user explicitly requests to exit the plugin (e.g., pressing 'q').
    CloseFocus,

    /// Posts a message to the background worker thread.
    ///
    /// Enables asynchronous operations like storage queries, frecency updates,
    /// or project batch additions without blocking the main event loop.
    PostToWorker(WorkerMessage),

    /// Switches to an existing Zellij session.
    ///
    /// Changes focus to the specified session without creating a new one. Used
    /// when the user selects a project that already has an active session.
    SwitchSession {
        /// Name of the existing session.
        name: String,
        /// Filesystem path to set as working directory, in user-visible
        /// (`~/...` or absolute) form. Expanded to an absolute host path at
        /// dispatch.
        path: PathBuf,
    },

    /// Creates a new Zellij session.
    ///
    /// Spawns a new session with the specified name and working directory. Used
    /// when the user selects a project without an active session.
    CreateSession {
        /// Name for the new session.
        name: String,
        /// Filesystem path to set as working directory, in user-visible
        /// (`~/...` or absolute) form. Expanded to an absolute host path at
        /// dispatch.
        path: PathBuf,
    },

    /// Kills an existing Zellij session.
    ///
    /// Terminates the specified session and all its panes. Used when the user
    /// explicitly requests session termination (e.g., pressing 'K' in Sessions view).
    KillSession {
        /// Name of the session to terminate.
        name: String,
    },

    /// Renames the **current** session via the native `rename_session` API
    /// (which only targets the current session, but is synchronous and cannot
    /// meaningfully fail).
    RenameCurrentSession {
        /// The new (slash-free) real session name.
        name: String,
    },

    /// Renames any **other** live session eagerly via the Zellij CLI:
    /// `zellij --session <old> action rename-session <new>`, spawned host-side
    /// through `run_command`. The outcome comes back asynchronously as
    /// `Event::RenameCompleted` (the in-memory state is updated optimistically
    /// when this action is issued, and reverted on failure).
    ///
    /// The emitter **must** have validated that `new` doesn't collide with a
    /// live session: Zellij does not check, and a colliding rename silently
    /// clobbers the other session's socket.
    RenameSessionCli {
        /// The session's current name (the CLI target).
        old: String,
        /// The name to rename it to.
        new: String,
        /// Whether the reconciler issued this rename (vs. the user's `gr`
        /// prompt); echoed back on `Event::RenameCompleted`.
        auto: bool,
    },

    /// Flushes a *another* session's stale peer-session cache by launching
    /// Zellij's builtin session-manager headlessly inside it:
    /// `zellij --session <session> pipe --plugin zellij:session-manager`.
    ///
    /// Zellij's rename validator checks that cache, and the cache leaks a
    /// ghost entry for every name the session itself has carried -- which is
    /// why renaming a session back to a former name (de-escalation!) fails
    /// with "A session by this name already exists". The cache is only
    /// rebuilt when a plugin *inside that session* calls
    /// `get_session_list()`; a pipe-launched session-manager does exactly
    /// that on load (no pane, no permission prompt -- builtins are
    /// pre-granted) and keeps polling every second, so the target server's
    /// cache stays fresh from then on. Fired on the first refusal of a CLI
    /// rename; the rename itself is simply retried on subsequent polls.
    FlushSessionCache {
        /// Current name of the session whose server cache to flush.
        session: String,
    },

    /// Asks the Zellij CLI for the authoritative list of live session names.
    ///
    /// `zellij list-sessions` reads the socket directory -- the filesystem
    /// state that *defines* which sessions exist -- rather than a server's
    /// in-memory `peer_sessions_cache`, which is per-server gossip and goes
    /// stale for seconds after a rename or kill elsewhere on the host.
    /// Measured against zellij 0.44.3: renames show up in the listing within
    /// 18ms with no transitional state, while the cache served the old name
    /// for ~1s (and served *both* names at once, which is what produced
    /// phantom rows). Killed and naturally-exited sessions are both absent,
    /// so no resurrectable-session filtering is needed.
    ///
    /// The listing carries names only; which one is the current session is a
    /// question only the plugin API can answer, so the result is combined with
    /// `get_session_list()` at the point the event is built.
    ListSessions,
}
