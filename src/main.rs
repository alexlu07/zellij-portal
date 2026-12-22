//! Zellij plugin wrapper and entry point.
//!
//! This module provides the thin integration layer between the Portal library
//! and the Zellij plugin system. It implements the `ZellijPlugin` and
//! `ZellijWorker` traits to handle Zellij events and lifecycle.
//!
//! # Architecture
//!
//! The plugin uses Zellij's worker thread support for background processing:
//!
//! ```text
//! ┌─────────────────────────┐
//! │   Zellij Main Thread    │
//! │  ┌──────────────────┐   │
//! │  │  State (plugin)  │   │  ← UI state, event handling
//! │  └──────────────────┘   │
//! │          │              │
//! │          │ IPC          │
//! │          ▼              │
//! │  ┌──────────────────┐   │
//! │  │ PortalWorker│   │  ← Background processing
//! │  │ (worker thread)  │   │  ← Storage operations
//! │  └──────────────────┘   │
//! └─────────────────────────┘
//! ```
//!
//! # Plugin Lifecycle
//!
//! 1. **Load**: Parse config, initialize tracing, create `AppState`
//! 2. **Subscribe**: Register for Key, `SessionUpdate`, `CustomMessage`, `Timer` events
//! 3. **Initial Scan**: Run `find` command to discover projects
//! 4. **Periodic Scan**: Re-scan filesystem on timer intervals
//! 5. **Update**: Handle events, delegate to library layer
//! 6. **Render**: Call library render function
//!
//! # Worker Communication
//!
//! Messages between plugin and worker use JSON serialization:
//!
//! - Plugin → Worker: [`WorkerMessage`] (`LoadProjects`, `AddProjects`, etc.)
//! - Worker → Plugin: [`WorkerResponse`] (`ProjectsLoaded`, error details)
//!
//! # Event Mapping
//!
//! Zellij events are translated to library events:
//!
//! - `Key(Down)` → `Event::KeyDown`
//! - `Key(Enter)` → `Event::SelectProject` (unless typing in search)
//! - `Key(Esc)` → `Event::ExitSearch` (in search mode)
//! - `SessionUpdate` → `Event::SessionUpdate { active_sessions }`
//! - `RunCommandResult` → `Event::ProjectsScanned { git_directories }`
//!
//! # Keybindings
//!
//! Global (all modes):
//! - `Ctrl+n`: Move down
//! - `Ctrl+p`: Move up
//!
//! In normal mode:
//! - `j`/`Down`: Move down
//! - `k`/`Up`: Move up
//! - `Enter`: Select project
//! - `q`: Close plugin
//! - `/`: Enter search mode
//! - `n`: Show projects view
//! - `s`: Show sessions view
//! - `K` (shift): Kill selected session
//!
//! In search mode:
//! - `j`/`k`/etc.: Type characters
//! - `Enter`: Select project
//! - `Esc`: Exit search
//! - `/`: Return to search input

#![allow(clippy::multiple_crate_versions)]

use std::collections::BTreeMap;
use std::path::PathBuf;
use zellij_tile::prelude::*;
use zellij_tile::shim::post_message_to;

use portal::worker::{WorkerMessage, WorkerResponse};
// Only the cfg-gated `register_worker!` below needs the worker type itself.
#[cfg(target_arch = "wasm32")]
use portal::worker::PortalWorker;
use portal::{
    handle_event,
    infrastructure::{expand_to_host_path, from_host_path},
    Action, Config, Event, KeyCode, KeyPress, RenameOutcome,
};

// Register plugin and worker with Zellij -- wasm builds only. The generated
// entry points (notably the panic hook in `register_plugin!`'s `fn main`)
// reference Zellij host functions that don't exist when this crate is built
// natively (which happens so `cargo test` / integration tests can compile);
// the rest of the plugin code below is dead-stripped in native builds.
#[cfg(target_arch = "wasm32")]
register_plugin!(State);
#[cfg(target_arch = "wasm32")]
register_worker!(PortalWorker, portal_worker, PORTAL_WORKER);

/// Native builds exist only to typecheck and to carry the e2e test suite; the
/// plugin itself runs as wasm inside Zellij.
#[cfg(not(target_arch = "wasm32"))]
fn main() {
    eprintln!("portal is a Zellij plugin; build it for wasm32-wasip1 (`make build`)");
}

/// Plugin state wrapper.
///
/// Wraps the library's `AppState` with Zellij-specific concerns like worker
/// communication and scan tracking.
struct State {
    /// Core application state from library layer.
    app: portal::app::AppState,

    /// Worker thread identifier for IPC messaging.
    worker_name: String,

    /// Configured scan paths (for `find` command).
    scan_paths: Vec<String>,

    /// Configured scan depth (for `find` command).
    scan_depth: u32,

    scan_in_progress: bool,
    scan_requested: bool,

    /// Layout for sessions the plugin creates: a Zellij layout name (builtin
    /// or from the user's layout dir) or a path to a KDL file. `None` means
    /// no layout is sent, so the Zellij server applies the user's configured
    /// `default_layout`. Sourced from `Config::layout`.
    layout: Option<String>,

    /// The host's home directory, used to expand `~/`-prefixed paths into
    /// absolute host paths before they're handed to host-side commands and
    /// Zellij APIs (which run outside the sandbox and don't perform tilde
    /// expansion).
    ///
    /// Read from the `HOME` environment variable at plugin load -- Zellij's
    /// WASI context inherits the server's env. NOT `initial_cwd`: that is the
    /// per-session server's start directory (a project dir for sessions
    /// portal creates), which made every `~` expansion -- session cwds,
    /// scan roots -- silently wrong outside home-started sessions.
    host_home: PathBuf,

    /// When set, hide all floating panes in the session being left, immediately
    /// before every switch/create, so the floating-pane toggle doesn't stay "on"
    /// in a session you return to. Sourced from `Config::hide_floating_panes`
    /// (default off). The lazy-rename flags live on `AppState` (set via
    /// `initialize`), since the rename decision is made in the library layer.
    hide_floating_panes: bool,

    /// Whether `Config::theme_override` pinned the theme, in which case
    /// `ModeUpdate` theme changes are ignored.
    theme_overridden: bool,

    /// Per-element color overrides (`Config::colors`), re-applied on top of
    /// every theme the plugin adopts.
    color_overrides: BTreeMap<String, String>,
}

impl Default for State {
    fn default() -> Self {
        let default_config = Config::default();
        Self {
            app: portal::initialize(&default_config),
            worker_name: "portal".to_string(),
            scan_paths: Vec::new(),
            scan_depth: 4,
            scan_in_progress: false,
            scan_requested: false,
            layout: None,
            host_home: PathBuf::from("/"),
            hide_floating_panes: false,
            theme_overridden: false,
            color_overrides: BTreeMap::new(),
        }
    }
}

impl ZellijPlugin for State {
    /// Initializes the plugin on load.
    ///
    /// Called once during plugin startup. Parses configuration, initializes
    /// application state, requests permissions, subscribes to events, and
    /// posts initial worker message.
    ///
    /// # Tracing
    ///
    /// The entire load process is instrumented with OpenTelemetry spans.
    ///
    /// # Permissions
    ///
    /// Requests:
    /// - `ReadApplicationState`: Read session info
    /// - `ChangeApplicationState`: Switch/create/kill sessions
    /// - `RunCommands`: Execute `find` for project scanning
    /// - `FullHdAccess`: Read filesystem for Git directories
    ///
    /// # Subscriptions
    ///
    /// - `Key`: Keyboard input
    /// - `SessionUpdate`: Session lifecycle changes
    /// - `CustomMessage`: Worker responses
    /// - `RunCommandResult`: `find` command output
    fn load(&mut self, configuration: BTreeMap<String, String>) {
        let config = Config::from_zellij(&configuration);
        portal::observability::init_tracing(&config);

        let span = tracing::debug_span!("plugin_load");
        let _guard = span.entered();

        tracing::debug!("plugin loading started");
        tracing::debug!(scan_paths = ?config.scan_paths, "parsed configuration");
        self.app = portal::initialize(&config);
        tracing::debug!("app state initialized");

        // A parseable `theme_override` pins the theme; otherwise it follows
        // the live zellij theme via ModeUpdate events.
        if let Some(theme) = portal::override_theme(&config) {
            self.app.theme = theme;
            self.theme_overridden = true;
        }
        // Per-element overrides layer on top of whichever theme won, and are
        // re-applied after every live theme change (see `ModeUpdate`).
        self.color_overrides = config.colors.clone();
        if !self.color_overrides.is_empty() {
            let styling = Styling::default();
            self.app
                .theme
                .apply_overrides(&self.color_overrides, &styling);
        }

        tracing::debug!("requesting permissions");
        request_permission(&[
            PermissionType::ReadApplicationState,
            PermissionType::ChangeApplicationState,
            PermissionType::RunCommands,
            PermissionType::FullHdAccess,
        ]);

        tracing::debug!("subscribing to events");
        subscribe(&[
            EventType::Key,
            EventType::ModeUpdate,
            EventType::SessionUpdate,
            EventType::CustomMessage,
            EventType::RunCommandResult,
            EventType::PermissionRequestResult,
            EventType::FileSystemCreate,
            EventType::FileSystemUpdate,
            EventType::FileSystemDelete,
            EventType::Timer,
        ]);

        self.scan_paths.clone_from(&config.scan_paths);
        self.scan_depth = config.scan_depth;
        self.layout.clone_from(&config.layout);
        self.hide_floating_panes = config.hide_floating_panes;

        // `HOME` is inherited from the zellij server's env by the WASI
        // context. `initial_cwd` (the session server's start directory) is
        // only a last-resort fallback -- it equals home just for sessions
        // launched from home.
        self.host_home =
            std::env::var("HOME").map_or_else(|_| get_plugin_ids().initial_cwd, PathBuf::from);
        tracing::debug!(host_home = %self.host_home.display(), "captured host home directory");

        tracing::debug!("plugin load complete - waiting for permissions");
    }

    /// Handles incoming Zellij events.
    ///
    /// Translates Zellij events to library events, delegates to `handle_event`,
    /// and executes resulting actions. Returns `true` if the UI should re-render.
    ///
    /// # Filesystem Scanning
    ///
    /// Filesystem changes queue a scan for the next timer tick. Results from all
    /// configured roots are sent to the worker in a single batch.
    ///
    /// # Tracing
    ///
    /// Each event is traced with its type for observability.
    ///
    /// # Parameters
    ///
    /// * `event` - Zellij event to process
    ///
    /// # Returns
    ///
    /// - `true` if the plugin UI should re-render
    /// - `false` if the event was ignored or resulted in no state changes
    fn update(&mut self, event: zellij_tile::prelude::Event) -> bool {
        let event_name = Self::get_event_name(&event);
        let span_name = format!("plugin_update::{event_name}");
        let span = tracing::debug_span!("plugin_update_event", otel.name = %span_name, event_type = %event_name);
        let _guard = span.entered();

        tracing::debug!(event = %event_name, "processing event");

        let our_event = match event {
            zellij_tile::prelude::Event::Key(ref key) => match Self::map_key_event(key) {
                Some(event) => event,
                None => return false,
            },
            zellij_tile::prelude::Event::ModeUpdate(ref mode_info) => {
                // Follow the live zellij theme unless the config pinned one.
                if self.theme_overridden {
                    return false;
                }
                let mut theme = portal::Theme::from_styling(&mode_info.style.colors);
                // Re-applied against the *new* styling so `decl.field`
                // references follow the theme switch too.
                theme.apply_overrides(&self.color_overrides, &mode_info.style.colors);
                let changed = self.app.theme != theme;
                self.app.theme = theme;
                return changed;
            }
            zellij_tile::prelude::Event::CustomMessage(message, payload) => {
                match self.map_custom_message_event(&message, &payload) {
                    Some(event) => event,
                    None => return false,
                }
            }
            zellij_tile::prelude::Event::RunCommandResult(exit_code, stdout, stderr, context) => {
                match context.get("purpose").map(String::as_str) {
                    Some("rename") => {
                        match Self::map_rename_result_event(exit_code, &stderr, &context) {
                            Some(event) => event,
                            None => return false,
                        }
                    }
                    Some("flush") => {
                        // Fire-and-forget; nothing to update. A failure only
                        // matters as a diagnostic (the rename retries will
                        // hit the cap and surface a hint on their own).
                        if exit_code != Some(0) {
                            let error = String::from_utf8_lossy(&stderr);
                            tracing::warn!(exit_code = ?exit_code, error = %error, "peer-cache flush pipe failed");
                        }
                        return false;
                    }
                    Some("list") => {
                        if let Some(event) = Self::map_cli_session_list_event(exit_code, &stdout) {
                            event
                        } else {
                            let error = String::from_utf8_lossy(&stderr);
                            tracing::warn!(exit_code = ?exit_code, error = %error, "authoritative session listing failed; keeping previous list");
                            return false;
                        }
                    }
                    Some("scan") => {
                        self.scan_in_progress = false;
                        self.map_command_result_event(exit_code, stdout, stderr)
                    }
                    _ => return false,
                }
            }
            zellij_tile::prelude::Event::SessionUpdate(..) => {
                // Names now come from the authoritative listing (see
                // `Action::ListSessions`), so this event's payload is ignored:
                // it is served from the emitting server's `peer_sessions_cache`
                // and can report a renamed session under *both* its old and new
                // name at once, which is what put phantom rows on screen.
                return false;
            }
            zellij_tile::prelude::Event::Timer(_) => {
                set_timeout(Self::SESSION_REFRESH_INTERVAL_SECS);
                // Safety net: if a worker response was somehow missed, don't sit
                // on the "loading" frame past the first refresh tick.
                self.app.projects_loaded = true;
                self.app.sessions_loaded = true;
                // The listing is async; it arrives as a `RunCommandResult` and
                // is routed back here by its `purpose` context.
                self.execute_action(&Action::ListSessions);
                if self.scan_requested {
                    self.trigger_filesystem_scan();
                }
                return false;
            }
            zellij_tile::prelude::Event::FileSystemCreate(paths)
            | zellij_tile::prelude::Event::FileSystemUpdate(paths)
            | zellij_tile::prelude::Event::FileSystemDelete(paths) => {
                tracing::debug!(
                    path_count = paths.len(),
                    "filesystem change detected - queuing scan"
                );
                self.scan_requested = true;
                return false;
            }
            zellij_tile::prelude::Event::PermissionRequestResult(permissions) => {
                return self.handle_permission_result(permissions);
            }
            _ => return false,
        };

        match handle_event(&mut self.app, &our_event) {
            Ok((should_render, actions)) => {
                tracing::debug!(
                    action_count = actions.len(),
                    should_render = should_render,
                    "event handled successfully"
                );
                for a in actions {
                    self.execute_action(&a);
                }
                should_render
            }
            Err(e) => {
                tracing::debug!(error = %e, "error handling event");
                false
            }
        }
    }

    /// Renders the plugin UI.
    ///
    /// Delegates to the library's rendering layer.
    ///
    /// # Parameters
    ///
    /// * `rows` - Terminal height in rows
    /// * `cols` - Terminal width in columns
    fn render(&mut self, rows: usize, cols: usize) {
        portal::ui::render(&self.app, rows, cols);
    }
}

impl State {
    /// Triggers a filesystem scan listing every directory under the configured
    /// scan paths (fzf-`Ctrl-T` style), so any directory can be turned into a
    /// session -- not just Git repos.
    ///
    /// Prefers `fd` (respects `.gitignore`, skips hidden dirs and the noise
    /// inside them) and falls back to `find` when `fd`/`fdfind` isn't on PATH.
    /// The whole thing is run through `sh -c` so the fd-or-find choice happens
    /// host-side in one command.
    fn trigger_filesystem_scan(&mut self) {
        if self.scan_in_progress || self.scan_paths.is_empty() {
            return;
        }
        self.scan_in_progress = true;
        self.scan_requested = false;
        tracing::debug!("running directory scan (fd with find fallback)");

        let max_depth = self.scan_depth.to_string();
        let roots: Vec<String> = self
            .scan_paths
            .iter()
            .map(|path| {
                expand_to_host_path(path, &self.host_home)
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();

        // Each root gets the full depth budget. Keep successful output when
        // a different root is missing or inaccessible.
        let script = r#"
            depth=$1
            shift
            finder=
            if command -v fd >/dev/null 2>&1; then
                finder=fd
            elif command -v fdfind >/dev/null 2>&1; then
                finder=fdfind
            fi
            status=1
            for root do
                if [ -n "$finder" ]; then
                    "$finder" --type d --absolute-path --max-depth "$depth" . "$root" && status=0
                else
                    find "$root" -maxdepth "$depth" -type d -not -path '*/.git/*' -not -path '*/node_modules/*' && status=0
                fi
            done
            exit "$status"
        "#;
        let mut command = vec!["sh", "-c", script, "portal-scan", max_depth.as_str()];
        command.extend(roots.iter().map(String::as_str));
        run_command(&command, [("purpose".into(), "scan".into())].into());
    }

    /// Gets a string name for a Zellij event for logging purposes.
    fn get_event_name(event: &zellij_tile::prelude::Event) -> String {
        match event {
            zellij_tile::prelude::Event::Key(key) => format!("Key({:?})", key.bare_key),
            zellij_tile::prelude::Event::CustomMessage(msg, _) => format!("CustomMessage({msg})"),
            zellij_tile::prelude::Event::RunCommandResult(..) => "RunCommandResult".to_string(),
            zellij_tile::prelude::Event::SessionUpdate(..) => "SessionUpdate".to_string(),
            zellij_tile::prelude::Event::ModeUpdate(..) => "ModeUpdate".to_string(),
            zellij_tile::prelude::Event::Timer(..) => "Timer".to_string(),
            zellij_tile::prelude::Event::PermissionRequestResult(..) => {
                "PermissionRequestResult".to_string()
            }
            zellij_tile::prelude::Event::FileSystemCreate(..) => "FileSystemCreate".to_string(),
            zellij_tile::prelude::Event::FileSystemUpdate(..) => "FileSystemUpdate".to_string(),
            zellij_tile::prelude::Event::FileSystemDelete(..) => "FileSystemDelete".to_string(),
            _ => "Other".to_string(),
        }
    }

    /// Maps a Zellij key event to a normalized [`KeyPress`] wrapped in
    /// [`Event::Key`].
    ///
    /// All mode-dependent interpretation now lives in the search-bar editor;
    /// this is a pure translation from Zellij's key vocabulary to ours. Keys we
    /// don't model (function keys, etc.) are dropped.
    fn map_key_event(key: &KeyWithModifier) -> Option<Event> {
        tracing::debug!(bare_key = ?key.bare_key, "key event");

        let ctrl = key.has_modifiers(&[KeyModifier::Ctrl]);
        let code = match key.bare_key {
            BareKey::Char(c) => KeyCode::Char(c),
            BareKey::Enter => KeyCode::Enter,
            BareKey::Backspace => KeyCode::Backspace,
            BareKey::Esc => KeyCode::Esc,
            BareKey::Up => KeyCode::Up,
            BareKey::Down => KeyCode::Down,
            BareKey::Left => KeyCode::Left,
            BareKey::Right => KeyCode::Right,
            _ => return None,
        };

        Some(Event::Key(KeyPress { code, ctrl }))
    }

    /// Handles permission request results. Returns whether the UI should
    /// re-render.
    fn handle_permission_result(&mut self, permissions: PermissionStatus) -> bool {
        match permissions {
            PermissionStatus::Granted => {
                tracing::debug!("permissions granted - initializing plugin");

                // Prime state synchronously from the storage file (projects,
                // session->path records, custom names, last-session marker).
                // The worker thread's cold start can outlast the 1s timer
                // fallback, which would un-gate the loading frame onto a
                // pathless, unsorted list showing a lazily-renamed session's
                // raw old name -- and delay the rename itself. Reading here
                // makes the first frame and the rename check below correct
                // immediately.
                match portal::worker::read_snapshot() {
                    Ok((projects, sessions)) => {
                        self.dispatch(&Event::WorkerResponse(projects));
                        self.dispatch(&Event::WorkerResponse(sessions));
                    }
                    Err(e) => {
                        tracing::debug!(error = %e, "storage snapshot read failed; waiting on worker load");
                        self.post_worker_message(&WorkerMessage::load_projects(false));
                        self.post_worker_message(&WorkerMessage::load_sessions());
                    }
                }

                tracing::debug!("arming session refresh timer");
                set_timeout(Self::SESSION_REFRESH_INTERVAL_SECS);

                // `get_session_list()` both primes Zellij's `peer_sessions_cache`
                // (so subsequent auto-emitted `SessionUpdate`s carry the full
                // list) *and* returns the current snapshot. Feed that snapshot
                // straight through the handler so the full session list is shown
                // immediately on open, instead of flashing "only my own session"
                // until the first timer tick ~1s later.
                // The handler reconciles names on every authoritative
                // snapshot, so any needed escalation/de-escalation is issued
                // as part of this dispatch.
                // Authoritative names, but asynchronous (~20-30ms): issue it now
                // so the first correct list lands as soon as possible.
                self.execute_action(&Action::ListSessions);
                self.trigger_filesystem_scan();

                match get_session_list() {
                    Ok(snapshot) => {
                        let event = Self::map_session_update_event(&snapshot.live_sessions);
                        self.dispatch(&event)
                    }
                    Err(e) => {
                        tracing::debug!(error = %e, "initial get_session_list failed; falling back to timer refresh");
                        false
                    }
                }
            }
            PermissionStatus::Denied => {
                tracing::warn!("permissions denied - plugin functionality limited");
                false
            }
        }
    }

    /// Runs an event through the library handler and executes the resulting
    /// actions, returning whether the UI should re-render.
    fn dispatch(&mut self, event: &Event) -> bool {
        match handle_event(&mut self.app, event) {
            Ok((should_render, actions)) => {
                for a in actions {
                    self.execute_action(&a);
                }
                should_render
            }
            Err(e) => {
                tracing::debug!(error = %e, "error handling event");
                false
            }
        }
    }

    /// Maps custom message events to application events.
    fn map_custom_message_event(&self, message: &str, payload: &str) -> Option<Event> {
        tracing::debug!(message_name = %message, payload_len = payload.len(), "custom message event");

        if message == self.worker_name {
            match serde_json::from_str::<WorkerResponse>(payload) {
                Ok(response) => {
                    tracing::debug!(response = ?response, "worker response received");
                    Some(Event::WorkerResponse(response))
                }
                Err(e) => {
                    tracing::debug!(error = %e, "failed to deserialize worker response");
                    None
                }
            }
        } else {
            tracing::debug!(message_name = %message, "ignoring custom message with unknown name");
            None
        }
    }

    /// Maps a `RunCommandResult` carrying a CLI-rename context (see
    /// `Action::RenameSessionCli`, dispatched by `purpose` at the call site)
    /// to `Event::RenameCompleted`, or `None` on a malformed context.
    fn map_rename_result_event(
        exit_code: Option<i32>,
        stderr: &[u8],
        context: &BTreeMap<String, String>,
    ) -> Option<Event> {
        let old = context.get("old")?.clone();
        let new = context.get("new")?.clone();
        let auto = context.get("auto").map(String::as_str) == Some("true");
        let outcome = if exit_code == Some(0) {
            RenameOutcome::Applied
        } else {
            let error = String::from_utf8_lossy(stderr);
            tracing::warn!(old = %old, new = %new, exit_code = ?exit_code, error = %error, "CLI rename failed");
            // Zellij 0.44 prints "Session '<old>' not found. ..." when the
            // source session doesn't exist (it was renamed or killed before
            // the CLI ran) and "A session by this name already exists." for
            // the ghost-cache name refusal. Only the latter is a conflict
            // worth reverting/flushing/retrying over.
            if error.contains("not found") {
                RenameOutcome::SourceGone
            } else {
                RenameOutcome::Refused
            }
        };
        Some(Event::RenameCompleted {
            old,
            new,
            outcome,
            auto,
        })
    }

    /// Maps run command result events to application events.
    ///
    /// The scan runs as a host process, so its output paths are absolute host
    /// paths (e.g. `/Users/alice/Projects/foo`). Convert each back to user
    /// form before handing them to the handler so downstream `~/`-aware helpers
    /// work uniformly.
    fn map_command_result_event(
        &self,
        exit_code: Option<i32>,
        stdout: Vec<u8>,
        stderr: Vec<u8>,
    ) -> Event {
        tracing::debug!(exit_code = ?exit_code, "run command result event");

        if exit_code == Some(0) {
            if !stderr.is_empty() {
                tracing::debug!(error = %String::from_utf8_lossy(&stderr), "some directories could not be scanned");
            }
            let output = String::from_utf8(stdout).unwrap_or_default();
            // `fd` appends a trailing slash to directory results; strip it so
            // stored paths are clean and dedup by path works.
            let directories: Vec<String> = output
                .lines()
                .map(|line| line.trim_end_matches('/'))
                .filter(|line| !line.is_empty())
                .map(|line| from_host_path(line, &self.host_home))
                .collect();
            tracing::debug!(directory_count = directories.len(), "found directories");
            Event::ProjectsScanned { directories }
        } else {
            let error = String::from_utf8(stderr).unwrap_or_default();
            tracing::debug!(error = %error, "directory scan failed");
            Event::ScanFailed { error }
        }
    }

    /// Maps a `get_session_list()` snapshot to a session-update event.
    ///
    /// Only used for the first paint at startup, so the list isn't empty while
    /// the authoritative CLI listing (~20-30ms) is in flight. It is served from
    /// the peer cache and may be briefly stale; the listing overwrites it.
    fn map_session_update_event(session_infos: &[zellij_tile::prelude::SessionInfo]) -> Event {
        tracing::debug!(session_count = session_infos.len(), "session update event");
        let active_sessions = session_infos.iter().map(|s| s.name.clone()).collect();
        let current_session = session_infos
            .iter()
            .find(|s| s.is_current_session)
            .map(|s| s.name.clone());
        Event::SessionUpdate {
            active_sessions,
            current_session,
        }
    }

    /// Maps the output of `zellij list-sessions -s -n` (see
    /// [`Action::ListSessions`]) to an authoritative `Event::SessionUpdate`.
    ///
    /// Returns `None` when the CLI failed, so the caller keeps the previous
    /// list rather than blanking it -- an empty parse of a failed run would
    /// otherwise read as "every session died".
    ///
    /// The listing is names only. Which of them is *this* session is known
    /// only to the plugin API, so `is_current_session` still comes from
    /// [`get_session_list`]; its name is mapped into the authoritative set by
    /// identity, since both describe the same live session.
    fn map_cli_session_list_event(exit_code: Option<i32>, stdout: &[u8]) -> Option<Event> {
        if exit_code != Some(0) {
            return None;
        }
        let active_sessions: std::collections::HashSet<String> = String::from_utf8_lossy(stdout)
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .map(String::from)
            .collect();

        let current_session = get_session_list().ok().and_then(|snapshot| {
            snapshot
                .live_sessions
                .iter()
                .find(|s| s.is_current_session)
                .map(|s| s.name.clone())
        });

        tracing::debug!(
            session_count = active_sessions.len(),
            current_session = ?current_session,
            "authoritative session listing"
        );
        Some(Event::SessionUpdate {
            active_sessions,
            current_session,
        })
    }

    /// Polling interval for the session list refresh timer.
    ///
    /// Zellij's auto-emitted `SessionUpdate` event only delivers the *current*
    /// session's info to each plugin instance unless a plugin has explicitly
    /// called [`get_session_list`] -- which side-effects the host's
    /// `peer_sessions_cache` so subsequent auto-emits also see the full list.
    ///
    /// We poll on a short interval to keep the picker fresh as sessions come
    /// and go elsewhere on the host. Matches the cadence the built-in
    /// `session-manager` plugin uses.
    const SESSION_REFRESH_INTERVAL_SECS: f64 = 1.0;

    /// Posts a message to the worker thread.
    ///
    /// Serializes the message as JSON and sends via Zellij's IPC system.
    ///
    /// # Parameters
    ///
    /// * `message` - Worker message to send
    ///
    /// # Errors
    ///
    /// Logs serialization errors but does not propagate them.
    fn post_worker_message(&self, message: &WorkerMessage) {
        match serde_json::to_string(&message) {
            Ok(payload) => {
                tracing::debug!(payload_len = payload.len(), "posting message to worker");
                post_message_to(PluginMessage {
                    worker_name: Some(self.worker_name.clone()),
                    name: self.worker_name.clone(),
                    payload,
                });
            }
            Err(e) => {
                tracing::debug!(error = %e, "failed to serialize worker message");
            }
        }
    }

    /// Executes an action returned from event handling.
    ///
    /// Translates library actions to Zellij API calls.
    ///
    /// # Actions
    ///
    /// - `CloseFocus`: Close plugin pane
    /// - `SwitchSession`: Switch to existing session and close plugin
    /// - `CreateSession`: Create new session, switch to it, and close plugin
    /// - `KillSession`: Terminate session by name
    /// - `PostToWorker`: Send IPC message to worker thread
    ///
    /// # Parameters
    ///
    /// * `action` - Action to execute
    #[tracing::instrument(level = "debug", skip(self))]
    fn execute_action(&self, action: &Action) {
        match action {
            Action::CloseFocus => {
                // `close_self()` (not `hide_self()`) so the plugin instance is
                // actually destroyed. `LaunchOrFocusPlugin` then launches a
                // fresh instance on the next open instead of re-showing a warm,
                // stale one -- the only reliable way to start each open on a
                // clean Sessions screen.
                tracing::debug!("closing plugin");
                close_self();
            }
            // `switch_session_with_layout` covers both create and switch:
            // for a not-yet-running session it spawns one with the resolved
            // layout; for an already-running session Zellij switches into it
            // and ignores the layout (preserving the user's existing tabs).
            Action::SwitchSession { ref name, ref path }
            | Action::CreateSession { ref name, ref path } => {
                let lossy = path.to_string_lossy();
                let host_path = expand_to_host_path(&lossy, &self.host_home);
                tracing::debug!(
                    session = %name,
                    stored_path = ?path,
                    host_path = ?host_path,
                    layout = ?self.layout,
                    "opening session"
                );

                // Orphan-session switches carry no directory; only bump frecency
                // when we actually know the path.
                if !lossy.is_empty() {
                    self.post_worker_message(&WorkerMessage::update_frecency(
                        lossy.clone().into_owned(),
                    ));
                    self.post_worker_message(&WorkerMessage::load_projects(false));
                }

                // Opt-in: clear floating panes in the session we're leaving so
                // the toggle isn't left "on" when we return here later.
                if self.hide_floating_panes {
                    if let Err(e) = hide_floating_panes(None) {
                        tracing::debug!(error = %e, "hide_floating_panes failed; continuing");
                    }
                }

                // Without a configured layout, send none: the Zellij server
                // then applies the user's own `default_layout` to a new
                // session. (Either way, an already-running session just gets
                // switched into, keeping its tabs.)
                // A pathless create carries an empty path: send no cwd at
                // all, exactly like a plain `zellij` launch.
                let cwd = if lossy.is_empty() {
                    None
                } else {
                    Some(host_path)
                };
                match self.layout.as_deref() {
                    Some(layout) => switch_session_with_layout(
                        Some(name),
                        layout_info_for(layout, &self.host_home),
                        cwd,
                    ),
                    None => switch_session_with_cwd(Some(name), cwd),
                }
                // Close (not hide) so reopening in any session starts fresh.
                close_self();
            }
            Action::KillSession { ref name } => {
                tracing::debug!(session = %name, "killing session");
                let _ = kill_sessions(&[name]);
            }
            Action::RenameCurrentSession { ref name } => {
                // Zellij's native API renames only the current session; the
                // handler emits this variant exactly for that case.
                tracing::debug!(session = %name, "renaming current session");
                rename_session(name);
            }
            Action::RenameSessionCli {
                ref old,
                ref new,
                auto,
            } => {
                // Any other session is renamed eagerly through the Zellij CLI
                // (the plugin API has no rename-by-name). The context routes
                // the async result back as `Event::RenameCompleted`; the
                // handler has already validated `new` against live names --
                // Zellij itself doesn't, and a collision clobbers the target
                // session's socket.
                tracing::debug!(old = %old, new = %new, "renaming session via zellij CLI");
                let context: BTreeMap<String, String> = [
                    ("purpose".to_string(), "rename".to_string()),
                    ("old".to_string(), old.clone()),
                    ("new".to_string(), new.clone()),
                    ("auto".to_string(), auto.to_string()),
                ]
                .into();
                run_command(
                    &["zellij", "--session", old, "action", "rename-session", new],
                    context,
                );
            }
            Action::ListSessions => {
                // Authoritative name source; see the action's doc. The result
                // comes back as `RunCommandResult` and is routed by `purpose`.
                let context: BTreeMap<String, String> =
                    [("purpose".to_string(), "list".to_string())].into();
                run_command(&["zellij", "list-sessions", "-s", "-n"], context);
            }
            Action::FlushSessionCache { ref session } => {
                // Launch the builtin session-manager headlessly in the target
                // session: its `load()` calls `get_session_list()`, which is
                // the only thing that rebuilds that server's stale
                // peer-session cache (whose ghost entries are what refused
                // our rename -- see the action's doc). `run_command` runs the
                // pipe with stdin closed, so the CLI exits immediately after
                // delivering.
                tracing::debug!(session = %session, "flushing peer-session cache via headless session-manager");
                let context: BTreeMap<String, String> =
                    [("purpose".to_string(), "flush".to_string())].into();
                run_command(
                    &[
                        "zellij",
                        "--session",
                        session,
                        "pipe",
                        "--plugin",
                        "zellij:session-manager",
                        "--name",
                        "portal-flush",
                        "--",
                        "flush",
                    ],
                    context,
                );
            }
            Action::PostToWorker(ref message) => {
                tracing::debug!(message = ?message, "posting message to worker");
                self.post_worker_message(message);
            }
        }
    }
}

/// Maps the configured `layout` value to Zellij's `LayoutInfo`.
///
/// Values that look like paths (contain `/` or end in `.kdl`) are expanded to
/// absolute host form (`~` included). Bare names pass through unchanged. Both
/// go as `LayoutInfo::File`, which the Zellij **server** (full filesystem
/// access -- the plugin sandbox is irrelevant here) resolves with the same
/// semantics as `zellij --layout`: paths load directly, names check the
/// user's layout dir and then Zellij's builtin assets.
fn layout_info_for(layout: &str, host_home: &std::path::Path) -> LayoutInfo {
    let is_path = layout.contains('/')
        || std::path::Path::new(layout)
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("kdl"));
    if is_path {
        let host_path = expand_to_host_path(layout, host_home);
        let metadata = LayoutMetadata::from(&host_path);
        LayoutInfo::File(host_path.to_string_lossy().into_owned(), metadata)
    } else {
        LayoutInfo::File(layout.to_string(), LayoutMetadata::default())
    }
}
