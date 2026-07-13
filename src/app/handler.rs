//! Event handling and state transition logic.
//!
//! This module implements the core event handler that processes user input,
//! system events, and worker responses, translating them into state changes
//! and action sequences.
//!
//! # Key handling
//!
//! Keyboard input arrives as a single [`Event::Key`] carrying a normalized
//! [`KeyPress`]. The key is delegated to the persistent search-bar
//! [`LineEditor`](crate::app::editor::LineEditor), which reports back an
//! [`EditorOutcome`] describing whether it consumed the key as a text edit or
//! delegated it (list navigation, selection, close, screen command). The
//! handler turns that outcome into state mutations and [`Action`]s.

use crate::app::editor::{Dir, EditorOutcome, KeyPress, ListCmd};
use crate::app::modes::Screen;
use crate::app::{Action, AppState};
use crate::domain::error::Result;
use crate::domain::{to_real_session_name, SESSION_NAME_SEP};
use crate::infrastructure::from_sandbox_path;
use crate::worker::{WorkerMessage, WorkerResponse};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use zellij_tile::prelude::PermissionType;

/// Events triggered by user input, system changes, or worker responses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// A keypress, delegated to the search-bar editor.
    Key(KeyPress),

    /// Updates the set of active Zellij sessions.
    SessionUpdate {
        /// Current set of active session names.
        active_sessions: HashSet<String>,
        /// Name of the current session.
        current_session: Option<String>,
        /// Whether `active_sessions` is a complete snapshot.
        ///
        /// Zellij's subscription-emitted `SessionUpdate`s can be transiently
        /// *partial* -- carrying only the current session until the host's
        /// peer cache warms up. Acting on a partial list is destructive: the
        /// dedup rename would see no basename twin and rename the current
        /// session to the bare basename, corrupting the records. Only
        /// `get_session_list()` results (permission grant + timer poll) are
        /// authoritative; non-authoritative updates merge without removing.
        authoritative: bool,
    },

    /// Reports directories discovered by a filesystem scan (every directory
    /// under the scan roots, fzf-`Ctrl-T` style).
    ProjectsScanned {
        /// Directory paths in user-visible (`~/...`) form.
        directories: Vec<String>,
    },

    /// Reports filesystem scan failure.
    ScanFailed {
        /// Error message describing the failure.
        error: String,
    },

    /// Reports granted Zellij permissions after a permission request.
    PermissionsResult {
        /// Permissions granted by the user.
        granted: Vec<PermissionType>,
    },

    /// Wraps a response from the background worker thread.
    WorkerResponse(WorkerResponse),
}

/// Processes an event, mutates application state, and returns actions to execute.
///
/// # Returns
///
/// `(should_render, actions)` -- whether the UI should re-render, and the side
/// effects to run.
///
/// # Errors
///
/// Returns errors from state mutation methods or worker communication failures.
#[allow(clippy::cognitive_complexity, clippy::too_many_lines)]
pub fn handle_event(state: &mut AppState, event: &Event) -> Result<(bool, Vec<Action>)> {
    let _span = tracing::debug_span!("handle_event", event_type = ?event).entered();

    match event {
        Event::Key(key) => route_key(state, *key),
        Event::SessionUpdate {
            active_sessions,
            current_session,
            authoritative,
        } => {
            let added_count = active_sessions.difference(&state.active_sessions).count();
            // Only an authoritative snapshot may *remove* sessions: a partial
            // subscription update (see the `authoritative` doc) would otherwise
            // gut `active_sessions`, and the dedup rename -- whose uniqueness
            // suffix and collision check both read the active set -- would
            // rename the current session to its bare basename over a twin it
            // can no longer see.
            let removed_count = if *authoritative {
                state.active_sessions.difference(active_sessions).count()
            } else {
                0
            };
            let current_changed = &state.current_session != current_session;

            tracing::debug!(
                total_sessions = active_sessions.len(),
                sessions_added = added_count,
                sessions_removed = removed_count,
                current_session = ?current_session,
                current_changed = current_changed,
                authoritative = authoritative,
                "session list updated"
            );

            if added_count > 0 || removed_count > 0 || current_changed {
                if *authoritative {
                    state.active_sessions.clone_from(active_sessions);
                } else {
                    state
                        .active_sessions
                        .extend(active_sessions.iter().cloned());
                }
                state.current_session.clone_from(current_session);
                // Deliberately do NOT prune `session_paths` here (even on
                // authoritative updates): stale entries for dead sessions are
                // inert (rows are built from `active_sessions` only), are
                // cleaned on explicit kill, and keeping the old-keyed records
                // lets frames rendered from a stale post-rename update still
                // resolve their path and label.
                state.apply_search_filter();
                Ok((true, vec![]))
            } else {
                tracing::debug!("sessions unchanged, skipping render");
                Ok((false, vec![]))
            }
        }
        Event::ProjectsScanned { directories } => {
            tracing::debug!(
                directories_found = directories.len(),
                "directory scan completed"
            );

            // Every directory is a potential session target (fzf-Ctrl-T style).
            // Convert the in-sandbox `/host/...` form back to the user-visible
            // `~/...` form, derive the basename as a display name, and dedup by
            // path. Nested directories are kept on purpose -- they're all valid
            // targets. Storage keys by full path, so same-basename directories
            // at different paths stay distinct.
            let mut projects: Vec<(String, String)> = Vec::with_capacity(directories.len());
            let mut seen: HashSet<String> = HashSet::new();

            for dir in directories {
                let project_path = from_sandbox_path(dir);

                if !seen.insert(project_path.clone()) {
                    continue;
                }

                let project_name = basename(&project_path);
                projects.push((project_path, project_name));
            }

            let mut actions = vec![];

            if projects.is_empty() {
                tracing::debug!("no directories found during scan");
            } else {
                actions.push(Action::PostToWorker(WorkerMessage::add_projects_batch(
                    projects,
                )));
            }

            Ok((false, actions))
        }
        Event::ScanFailed { error } => {
            tracing::debug!(error = %error, "directory scan failed");
            Ok((false, vec![]))
        }
        Event::PermissionsResult { granted: _ } => Ok((false, vec![])),
        Event::WorkerResponse(response) => handle_worker_response(state, response),
    }
}

/// Routes a keypress through the search-bar editor and acts on the outcome.
fn route_key(state: &mut AppState, key: KeyPress) -> Result<(bool, Vec<Action>)> {
    // While the `?` overlay is open, any key just closes it -- the key must
    // not also reach the editor (pressing `d` to dismiss shouldn't arm an
    // operator).
    if state.help_open {
        state.help_open = false;
        return Ok((true, vec![]));
    }

    let outcome = state.editor.handle_key(key);

    // While an inline rename prompt is open the bar is a name input, not a
    // filter, so the editor's text edits must not re-run the search.
    if state.rename_prompt.is_some() {
        return route_key_rename(state, outcome);
    }

    match outcome {
        EditorOutcome::Consumed { text_changed } => {
            if text_changed {
                state.apply_search_filter();
                state.reset_selection();
            }
            Ok((true, vec![]))
        }
        EditorOutcome::Noop => Ok((false, vec![])),
        EditorOutcome::ListCommand(ListCmd::RenameCurrent) => {
            // Opens an inline rename prompt for the highlighted session (or
            // refuses with a hint); either way re-render.
            state.begin_rename();
            Ok((true, vec![]))
        }
        EditorOutcome::ListNav(Dir::Down) => {
            state.move_selection_down();
            Ok((true, vec![]))
        }
        EditorOutcome::ListNav(Dir::Up) => {
            state.move_selection_up();
            Ok((true, vec![]))
        }
        EditorOutcome::Select => do_select(state),
        EditorOutcome::Close => Ok((false, vec![close_plugin(state)])),
        EditorOutcome::Escape => match state.screen {
            // On the launch screen, Esc-in-normal closes the plugin.
            Screen::Sessions => Ok((false, vec![close_plugin(state)])),
            // In the picker, Esc-in-normal pops back to the sessions screen,
            // staying in normal mode (we got here from normal).
            Screen::Picker => {
                switch_screen(state, Screen::Sessions, EditorStart::Normal);
                Ok((true, vec![]))
            }
        },
        EditorOutcome::ListCommand(ListCmd::NewPicker) => {
            // Already on the picker: don't restart it (would wipe the query).
            if state.screen == Screen::Picker {
                Ok((false, vec![]))
            } else {
                // Drop into insert so you can type a filter immediately.
                switch_screen(state, Screen::Picker, EditorStart::Insert);
                Ok((true, vec![]))
            }
        }
        EditorOutcome::ListCommand(ListCmd::Kill) => do_kill(state),
        EditorOutcome::ListCommand(ListCmd::Help) => {
            state.help_open = true;
            Ok((true, vec![]))
        }
    }
}

/// Routes a keypress while the inline rename prompt is open.
///
/// The editor still owns text editing (vim motions and all), but its outcomes
/// mean different things here: `Enter` commits the rename, `Esc`-in-normal
/// cancels, `Ctrl-c` closes the plugin. Text edits just re-render (no filtering),
/// and list navigation/commands are inert.
fn route_key_rename(state: &mut AppState, outcome: EditorOutcome) -> Result<(bool, Vec<Action>)> {
    match outcome {
        EditorOutcome::Consumed { .. } => {
            // Typing a fresh name clears any prior rejection hint.
            state.hint = None;
            Ok((true, vec![]))
        }
        EditorOutcome::Select => commit_rename(state),
        EditorOutcome::Close => Ok((false, vec![close_plugin(state)])),
        EditorOutcome::Escape => {
            state.cancel_rename();
            Ok((true, vec![]))
        }
        EditorOutcome::Noop | EditorOutcome::ListNav(_) | EditorOutcome::ListCommand(_) => {
            Ok((false, vec![]))
        }
    }
}

/// Commits the inline rename prompt.
///
/// The typed display label is normalized to a slash-free real name. An invalid
/// name (empty, unchanged, or colliding with another live session) is rejected
/// with a hint and the prompt stays open. Renaming the **current** session is
/// applied immediately and then closes the plugin; renaming any other session is
/// **queued** and applied when that session next becomes current -- the plugin
/// stays open so the pending marker is visible.
///
/// The queue key is the session's identity: its backing directory when known
/// (stable across renames), else its current name -- the best a path-less
/// orphan has, at the cost that the queued rename is dropped if the session is
/// renamed externally first.
#[allow(clippy::unnecessary_wraps)]
fn commit_rename(state: &mut AppState) -> Result<(bool, Vec<Action>)> {
    let Some(target) = state.rename_prompt.clone() else {
        return Ok((false, vec![]));
    };

    let new_real = to_real_session_name(state.query().trim());

    // `target.name` is itself in `active_sessions`, so an unchanged name is
    // caught by the collision check too; spell both out for clarity.
    if new_real.is_empty() || new_real == target.name || state.active_sessions.contains(&new_real) {
        state.hint = Some("invalid name (empty, unchanged, or already taken)".to_string());
        return Ok((true, vec![]));
    }

    let label = state.query().trim().to_string();

    if target.is_current {
        // Immediate rename via Zellij's current-session API, then close.
        let mut actions = vec![Action::RenameSession {
            name: new_real.clone(),
        }];
        state.apply_current_rename(&target.name, &new_real);
        // Persist the chosen name so it (a) survives reopen and (b) suppresses
        // duplicate auto-disambiguation, which would otherwise revert it. For an
        // orphan the identity key is the name we just renamed *to*; inserted
        // after `apply_current_rename` so this label wins over any mirrored
        // stale one.
        let key = if target.path.is_empty() {
            new_real.clone()
        } else {
            target.path.clone()
        };
        state.pending_renames.insert(key.clone(), label.clone());
        actions.push(Action::PostToWorker(WorkerMessage::set_pending_rename(
            key, label,
        )));
        // Tombstone the old name so no phantom row renders while Zellij's
        // peer cache catches up with the rename (this plugin instance closes
        // right after, so the next instance needs it from storage).
        actions.push(Action::PostToWorker(
            WorkerMessage::record_rename_tombstone(target.name.clone()),
        ));
        if target.path.is_empty() {
            // Any queued rename was keyed by the old name; it's consumed now.
            actions.push(Action::PostToWorker(WorkerMessage::clear_pending_rename(
                target.name.clone(),
            )));
        } else {
            // Drop the now-stale old name->path record and store the new one.
            actions.push(Action::PostToWorker(WorkerMessage::remove_sessions(vec![
                target.name.clone(),
            ])));
            actions.push(Action::PostToWorker(WorkerMessage::record_session(
                new_real.clone(),
                target.path.clone(),
            )));
        }
        actions.push(close_plugin(state));
        Ok((false, actions))
    } else {
        // Deferred rename, applied when the target next becomes current.
        let key = if target.path.is_empty() {
            target.name.clone()
        } else {
            target.path.clone()
        };
        state.pending_renames.insert(key.clone(), label.clone());
        let action = Action::PostToWorker(WorkerMessage::set_pending_rename(key, label));

        // Back to the Sessions view; the row now previews the queued name.
        state.rename_prompt = None;
        state.hint = None;
        state.editor.reset_normal();
        state.apply_search_filter();
        state.reset_selection();
        Ok((true, vec![action]))
    }
}

/// Resets the view, then returns the close action.
///
/// The plugin is kept warm (hidden, not destroyed) between opens, and
/// `LaunchOrFocusPlugin` focus doesn't reliably emit a visibility event, so we
/// reset *before* hiding -- the hidden instance then already holds a fresh
/// launch state for the next open.
fn close_plugin(state: &mut AppState) -> Action {
    state.reset_view();
    Action::CloseFocus
}

/// Which editor mode to land in after a screen switch.
#[derive(Clone, Copy)]
enum EditorStart {
    Insert,
    Normal,
}

/// Switches to `screen`, clearing the search bar to an empty editor in the
/// requested mode and re-filtering for the new screen.
fn switch_screen(state: &mut AppState, screen: Screen, start: EditorStart) {
    state.screen = screen;
    match start {
        EditorStart::Insert => state.editor.reset(),
        EditorStart::Normal => state.editor.reset_normal(),
    }
    state.apply_search_filter();
    state.reset_selection();
}

/// Acts on the highlighted row. On the Sessions screen this switches to the
/// selected live session by its exact name; on the Picker screen it creates (or
/// switches to) a session for the selected directory.
///
/// Returns `Result` for uniformity with the rest of the `handle_event` family
/// (future variants may fail).
#[allow(clippy::unnecessary_wraps)]
fn do_select(state: &mut AppState) -> Result<(bool, Vec<Action>)> {
    let Some(project) = state.selected_project().cloned() else {
        tracing::debug!("no selectable row");
        return Ok((false, vec![]));
    };

    // The current session is highlightable (so gr/K can target it) but switching
    // to the session you're already in is a no-op.
    if state.screen == Screen::Sessions
        && state.current_session.as_deref() == Some(project.name.as_str())
    {
        tracing::debug!("select on current session is a no-op");
        return Ok((false, vec![]));
    }

    let action = match state.screen {
        Screen::Sessions => select_session(&project),
        Screen::Picker => {
            let AppState {
                active_sessions,
                session_paths,
                renamed_away,
                ..
            } = state;
            select_directory(&project, active_sessions, session_paths, renamed_away)
        }
    };

    // Persist the session->path record and the session we're leaving *before*
    // the primary switch action (which closes the plugin), so they survive the
    // in-memory wipe and feed the next open's paths and last-session ordering.
    let mut actions = persist_session_actions(state, &action);
    actions.push(action);

    // Switching/creating closes the plugin; reset so the next open starts on a
    // fresh launch state.
    state.reset_view();

    Ok((false, actions))
}

/// Builds the worker messages that persist session state implied by a primary
/// switch/create action: the session->path record (when the path is known) and
/// the name of the session we're switching away from.
fn persist_session_actions(state: &AppState, primary: &Action) -> Vec<Action> {
    let (Action::SwitchSession { name, path } | Action::CreateSession { name, path }) = primary
    else {
        return vec![];
    };

    let mut actions = Vec::new();

    let path_str = path.to_string_lossy();
    if !path_str.is_empty() {
        actions.push(Action::PostToWorker(WorkerMessage::record_session(
            name.clone(),
            path_str.into_owned(),
        )));
    }

    if let Some(current) = &state.current_session {
        if current != name {
            actions.push(Action::PostToWorker(WorkerMessage::set_last_session(
                current.clone(),
            )));
        }
    }

    actions
}

/// Switches to an already-live session, identified by its exact name. The path
/// is whatever directory we recorded it against (empty for orphan sessions);
/// Zellij ignores the cwd when switching into an existing session, so an empty
/// path is fine.
fn select_session(project: &crate::domain::Project) -> Action {
    tracing::debug!(session_name = %project.name, "switching to existing session");
    Action::SwitchSession {
        name: project.name.clone(),
        path: PathBuf::from(project.path.clone()),
    }
}

/// Creates a session for the selected directory, or switches to it if a session
/// for this exact path is already live.
///
/// The existing-session check is by **path**, not by name: renames (dedup
/// auto-disambiguation or a custom `gr` name) move a directory's session off
/// its basename, and a name-derived check would then create a *second*
/// session for the same directory instead of switching to the renamed one.
///
/// A new session is named by the directory basename, qualified with parent
/// components only when the basename would collide with a *different* live
/// session (e.g. ~/Projects/foo and ~/Code/foo). Two directories sharing a
/// basename thus get distinct session names instead of clobbering. Records the
/// session->path mapping for disambiguation.
fn select_directory(
    project: &crate::domain::Project,
    active_sessions: &HashSet<String>,
    session_paths: &mut HashMap<String, String>,
    renamed_away: &HashSet<String>,
) -> Action {
    let project_path = project.path.clone();

    // A live session already backing this directory, under whatever name it
    // currently carries: switch to it. Names just renamed away are excluded --
    // during the phantom window both the old and new names appear active and
    // both carry this path, and switching to the dead old name would make
    // Zellij spawn a fresh session under it.
    if let Some(existing) = active_sessions
        .iter()
        .filter(|name| !renamed_away.contains(*name))
        .find(|name| session_paths.get(*name).is_some_and(|p| p == &project_path))
    {
        tracing::debug!(session_name = %existing, project_path = %project_path, "switching to live session backing this directory");
        return Action::SwitchSession {
            name: existing.clone(),
            path: PathBuf::from(project_path),
        };
    }

    let session_name = unique_session_name(&project_path, active_sessions, session_paths);

    // `unique_session_name` only returns a name that doesn't collide with a
    // different path's session, so an existing session under this name is
    // necessarily our own -> switch; otherwise create.
    let switch_to_existing = active_sessions.contains(&session_name);

    session_paths.insert(session_name.clone(), project_path.clone());

    if switch_to_existing {
        tracing::debug!(session_name = %session_name, project_path = %project_path, "switching to existing session for directory");
        Action::SwitchSession {
            name: session_name,
            path: PathBuf::from(project_path),
        }
    } else {
        tracing::debug!(session_name = %session_name, project_path = %project_path, "creating new session");
        Action::CreateSession {
            name: session_name,
            path: PathBuf::from(project_path),
        }
    }
}

/// Kills the highlighted session (Sessions screen only).
#[allow(clippy::unnecessary_wraps)]
fn do_kill(state: &mut AppState) -> Result<(bool, Vec<Action>)> {
    if state.screen != Screen::Sessions {
        return Ok((false, vec![]));
    }

    let Some(name) = state.selected_project().map(|p| p.name.clone()) else {
        tracing::debug!("no session selected to kill");
        return Ok((false, vec![]));
    };

    tracing::debug!(session_name = %name, "killing session");
    // Drop the path record now (in-memory and persisted) so a same-named project
    // opened later doesn't inherit a stale path.
    let path = state.session_paths.remove(&name);

    let mut actions = vec![Action::PostToWorker(WorkerMessage::remove_sessions(vec![
        name.clone(),
    ]))];

    // Forget any custom name for this session too, so recreating one at the
    // same identity (directory, or name for orphans) starts from the plain
    // basename rather than the killed session's name.
    let key = path
        .filter(|p| !p.is_empty())
        .unwrap_or_else(|| name.clone());
    if state.pending_renames.remove(&key).is_some() {
        actions.push(Action::PostToWorker(WorkerMessage::clear_pending_rename(
            key,
        )));
    }

    actions.push(Action::KillSession { name });
    Ok((false, actions))
}

#[allow(clippy::unnecessary_wraps)]
fn handle_worker_response(
    state: &mut AppState,
    response: &WorkerResponse,
) -> Result<(bool, Vec<Action>)> {
    match response {
        WorkerResponse::ProjectsLoaded { projects }
        | WorkerResponse::ProjectsBatchAdded { projects, .. } => {
            // Mark loaded even when unchanged, so the initial "loading" frame
            // clears once both projects and sessions have arrived.
            let became_ready = !state.projects_loaded;
            state.projects_loaded = true;
            if &state.projects == projects {
                // Still re-render if this completed the initial load.
                if became_ready && !state.is_loading() {
                    return Ok((true, vec![]));
                }
                tracing::debug!("projects unchanged, skipping render");
                Ok((false, vec![]))
            } else {
                let old_filtered = state.filtered_projects.clone();
                state.projects.clone_from(projects);
                state.apply_search_filter();

                if state.filtered_projects == old_filtered {
                    tracing::debug!("filtered projects unchanged after reload, skipping render");
                    Ok((false, vec![]))
                } else {
                    Ok((true, vec![]))
                }
            }
        }
        WorkerResponse::SessionsLoaded {
            sessions,
            last_session,
            pending_renames,
            rename_tombstones,
        } => {
            state.sessions_loaded = true;
            state.last_session.clone_from(last_session);
            // Fresh tombstones: a previous instance renamed these away, and
            // Zellij's peer cache may still report them as live sessions.
            state.renamed_away.extend(rename_tombstones.iter().cloned());
            // Adopt every recorded path; rows are only ever built from
            // `active_sessions`, and the next `SessionUpdate` prunes
            // `session_paths` down to live sessions, so stale records here are
            // harmless and just wait to be dropped.
            for (name, path) in sessions {
                state.session_paths.insert(name.clone(), path.clone());
            }
            // Queued renames are keyed by path and applied when the backing
            // session next becomes current (see `pending_current_rename`).
            for (path, label) in pending_renames {
                state.pending_renames.insert(path.clone(), label.clone());
            }
            state.apply_search_filter();
            Ok((true, vec![]))
        }
        WorkerResponse::FrecencyUpdated { path: _ }
        | WorkerResponse::SessionsSynced { count: _ } => Ok((false, vec![])),
        WorkerResponse::Error { message } => {
            tracing::error!("Worker error: {}", message);
            Ok((true, vec![]))
        }
    }
}

/// The final path component (directory basename) of `path`.
fn basename(path: &str) -> String {
    path.trim_end_matches('/')
        .rsplit('/')
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or("unknown")
        .to_string()
}

/// Derives a session name for `path`: the basename when unique, otherwise the
/// fewest trailing path components that avoid colliding with a *different*
/// live session.
///
/// A name collides when a session by that name is already live and is **not**
/// the one we opened for this very path (`session_paths` maps name -> path; an
/// unknown-origin session with no record is treated as a collision so we don't
/// silently adopt it). Example: with `~/Projects/foo` already open as `foo`,
/// selecting `~/Code/foo` yields `Code:foo`.
///
/// Components are joined with [`SESSION_NAME_SEP`] (`:`), never `/`, because
/// Zellij rejects session names containing `/` (the create would otherwise
/// silently no-op). The user-facing list still renders the `/` form.
fn unique_session_name(
    path: &str,
    active: &HashSet<String>,
    session_paths: &HashMap<String, String>,
) -> String {
    let components: Vec<&str> = path
        .trim_end_matches('/')
        .split('/')
        .filter(|s| !s.is_empty())
        .collect();

    if components.is_empty() {
        return "unknown".to_string();
    }

    for take in 1..=components.len() {
        let candidate = components[components.len() - take..].join(SESSION_NAME_SEP);
        let collides = active.contains(&candidate)
            && session_paths.get(&candidate).map_or(true, |p| p != path);
        if !collides {
            return candidate;
        }
    }

    components.join(SESSION_NAME_SEP)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::editor::{EditorMode, KeyCode, KeyPress};
    use crate::app::modes::Screen;
    use crate::domain::Project;
    use crate::ui::theme::Theme;
    use crate::worker::WorkerMessage;

    fn extract_batch(actions: &[Action]) -> &[(String, String)] {
        match actions {
            [Action::PostToWorker(WorkerMessage::AddProjectsBatch { projects, .. })] => projects,
            other => panic!("expected single AddProjectsBatch action, got {other:?}"),
        }
    }

    fn empty_state() -> AppState {
        AppState::new(vec![], Theme::default())
    }

    fn scan_event(dirs: &[&str]) -> Event {
        Event::ProjectsScanned {
            directories: dirs.iter().map(|s| (*s).to_string()).collect(),
        }
    }

    fn project_at(path: &str) -> Project {
        Project::new(path.to_string(), "demo".to_string())
    }

    /// A state with a single project on the Picker screen (no active session),
    /// so the project is visible and selectable for create-session tests.
    fn picker_state_with_project(path: &str) -> AppState {
        let mut state = AppState::new(vec![project_at(path)], Theme::default());
        state.screen = Screen::Picker;
        state.apply_search_filter();
        state
    }

    #[test]
    fn scan_uses_basename_and_user_paths() {
        let mut state = empty_state();
        let event = scan_event(&["/host/Projects/foo"]);

        let (_, actions) = handle_event(&mut state, &event).unwrap();
        let projects = extract_batch(&actions);

        assert_eq!(
            projects,
            &[("~/Projects/foo".to_string(), "foo".to_string())]
        );
    }

    #[test]
    fn scan_dedups_repeated_paths() {
        let mut state = empty_state();
        let event = scan_event(&["/host/Projects/foo", "/host/Projects/foo"]);

        let (_, actions) = handle_event(&mut state, &event).unwrap();
        let projects = extract_batch(&actions);

        assert_eq!(projects.len(), 1);
        assert_eq!(projects[0].0, "~/Projects/foo");
    }

    #[test]
    fn scan_keeps_distinct_paths_with_same_basename() {
        let mut state = empty_state();
        let event = scan_event(&["/host/Projects/foo", "/host/Code/foo"]);

        let (_, actions) = handle_event(&mut state, &event).unwrap();
        let projects = extract_batch(&actions);

        assert_eq!(projects.len(), 2);
        let paths: Vec<&str> = projects.iter().map(|(p, _)| p.as_str()).collect();
        assert!(paths.contains(&"~/Projects/foo"));
        assert!(paths.contains(&"~/Code/foo"));
    }

    #[test]
    fn scan_keeps_nested_directories() {
        // Unlike the old git-marker scan, every directory is a valid target --
        // a nested directory is kept, not dropped in favor of its parent.
        let mut state = empty_state();
        let event = scan_event(&["/host/parent/outer", "/host/parent/outer/inner"]);

        let (_, actions) = handle_event(&mut state, &event).unwrap();
        let projects = extract_batch(&actions);

        assert_eq!(projects.len(), 2);
        let paths: Vec<&str> = projects.iter().map(|(p, _)| p.as_str()).collect();
        assert!(paths.contains(&"~/parent/outer"));
        assert!(paths.contains(&"~/parent/outer/inner"));
    }

    #[test]
    fn scan_emits_no_action_when_empty() {
        let mut state = empty_state();
        let event = scan_event(&[]);

        let (_, actions) = handle_event(&mut state, &event).unwrap();
        assert!(actions.is_empty());
    }

    #[test]
    fn basename_takes_last_component() {
        assert_eq!(basename("~/Projects/foo"), "foo");
        assert_eq!(basename("~/Projects/foo/"), "foo");
        assert_eq!(basename("foo"), "foo");
    }

    #[test]
    fn unique_name_is_basename_without_collision() {
        let active = HashSet::new();
        let paths = HashMap::new();
        assert_eq!(
            unique_session_name("~/Projects/foo", &active, &paths),
            "foo"
        );
    }

    #[test]
    fn unique_name_qualifies_on_collision() {
        // "foo" is live for ~/Projects/foo; selecting ~/Code/foo must qualify.
        let mut active = HashSet::new();
        active.insert("foo".to_string());
        let mut paths = HashMap::new();
        paths.insert("foo".to_string(), "~/Projects/foo".to_string());

        assert_eq!(
            unique_session_name("~/Code/foo", &active, &paths),
            "Code:foo"
        );
        // Re-selecting the original path keeps the bare name (it's ours).
        assert_eq!(
            unique_session_name("~/Projects/foo", &active, &paths),
            "foo"
        );
    }

    #[test]
    fn unique_name_qualifies_against_unknown_session() {
        // A session "foo" of unknown origin (no path record) is a collision.
        let mut active = HashSet::new();
        active.insert("foo".to_string());
        let paths = HashMap::new();

        assert_eq!(
            unique_session_name("~/Code/foo", &active, &paths),
            "Code:foo"
        );
    }

    #[test]
    fn unique_name_never_contains_slash_on_deep_collision() {
        // Regression: Zellij rejects session names containing '/'. A deep
        // collision must still yield a slash-free (valid) name.
        let mut active = HashSet::new();
        active.insert("x".to_string());
        active.insert("a:x".to_string());
        let mut paths = HashMap::new();
        paths.insert("x".to_string(), "~/q/a/x".to_string());
        paths.insert("a:x".to_string(), "~/p/a/x".to_string());

        let name = unique_session_name("~/b/a/x", &active, &paths);
        assert!(!name.contains('/'), "got {name:?}");
        assert_eq!(name, "b:a:x");
    }

    #[test]
    fn select_creates_session_named_by_basename() {
        let mut state = picker_state_with_project("~/Projects/demo");

        let (_, actions) = do_select(&mut state).unwrap();

        // The primary create action is last; a record_session worker message
        // precedes it (the path is known).
        assert!(matches!(
            actions.last(),
            Some(Action::CreateSession { name, .. }) if name == "demo"
        ));
    }

    #[test]
    fn select_persists_session_path_and_last_session() {
        let mut state = picker_state_with_project("~/Projects/demo");
        state.current_session = Some("origin".to_string());

        let (_, actions) = do_select(&mut state).unwrap();

        // Records demo->path, marks `origin` as the last session, then creates.
        let recorded = actions.iter().any(|a| {
            matches!(
                a,
                Action::PostToWorker(WorkerMessage::RecordSession { name, project_path, .. })
                    if name == "demo" && project_path == "~/Projects/demo"
            )
        });
        let last = actions.iter().any(|a| {
            matches!(
                a,
                Action::PostToWorker(WorkerMessage::SetLastSession { name, .. }) if name == "origin"
            )
        });
        assert!(recorded, "expected a RecordSession action");
        assert!(
            last,
            "expected a SetLastSession action for the leaving session"
        );
        assert!(matches!(actions.last(), Some(Action::CreateSession { .. })));
    }

    #[test]
    fn selecting_directory_with_renamed_live_session_switches() {
        // Regression: the session backing this directory was renamed off its
        // basename (dedup or `gr`). Re-selecting the directory must switch to
        // it -- a name-derived check would create a bare-named duplicate.
        let path = "~/Projects/robocup-mj/austinvilla-system";
        let mut state = picker_state_with_project(path);
        state
            .active_sessions
            .insert("robocup-mj:austinvilla-system".to_string());
        state.session_paths.insert(
            "robocup-mj:austinvilla-system".to_string(),
            path.to_string(),
        );
        state.apply_search_filter();

        let (_, actions) = do_select(&mut state).unwrap();
        assert!(
            matches!(
                actions.last(),
                Some(Action::SwitchSession { name, .. }) if name == "robocup-mj:austinvilla-system"
            ),
            "expected switch to the renamed session, got {actions:?}"
        );
    }

    #[test]
    fn selecting_directory_ignores_renamed_away_phantom() {
        // Phantom window right after a rename: old and new names both look
        // active and both carry this path. The switch must target the live new
        // name -- targeting the dead old one would spawn a fresh session.
        let path = "~/Projects/robocup-mj/austinvilla-system";
        let mut state = picker_state_with_project(path);
        for name in ["austinvilla-system", "robocup-mj:austinvilla-system"] {
            state.active_sessions.insert(name.to_string());
            state
                .session_paths
                .insert(name.to_string(), path.to_string());
        }
        state.renamed_away.insert("austinvilla-system".to_string());
        state.apply_search_filter();

        let (_, actions) = do_select(&mut state).unwrap();
        assert!(
            matches!(
                actions.last(),
                Some(Action::SwitchSession { name, .. }) if name == "robocup-mj:austinvilla-system"
            ),
            "expected switch to the live (new) name, got {actions:?}"
        );
    }

    #[test]
    fn orphan_switch_does_not_record_path() {
        // Switching to an orphan session (no known path) records no path, but
        // still marks the session we left.
        let theme = Theme::default();
        let mut state = AppState::new(vec![], theme);
        state.screen = Screen::Sessions;
        state.active_sessions.insert("orphan".to_string());
        state.current_session = Some("here".to_string());
        state.apply_search_filter();

        let (_, actions) = do_select(&mut state).unwrap();

        assert!(!actions
            .iter()
            .any(|a| matches!(a, Action::PostToWorker(WorkerMessage::RecordSession { .. }))));
        assert!(matches!(
            actions.last(),
            Some(Action::SwitchSession { name, .. }) if name == "orphan"
        ));
    }

    #[test]
    fn select_records_session_path_for_disambiguation() {
        let mut state = picker_state_with_project("~/Projects/demo");

        do_select(&mut state).unwrap();

        assert_eq!(
            state.session_paths.get("demo"),
            Some(&"~/Projects/demo".to_string())
        );
    }

    #[test]
    fn sessions_screen_lists_live_sessions_by_name() {
        // The Sessions screen lists real sessions, independent of which
        // directories were discovered. An orphan session with no matching
        // directory still appears; a directory whose basename matches a session
        // does not invent a bogus path.
        let theme = Theme::default();
        let project = Project::new("/x/mxalign/src/main".to_string(), "main".to_string());
        let mut state = AppState::new(vec![project], theme);
        state.screen = Screen::Sessions;
        state.active_sessions.insert("main".to_string());
        state.active_sessions.insert("orphan".to_string());
        state.apply_search_filter();

        let names: Vec<&str> = state
            .filtered_projects
            .iter()
            .map(|p| p.name.as_str())
            .collect();
        assert!(names.contains(&"main"));
        assert!(names.contains(&"orphan"));
        // `main` is listed as a session, not bound to the random src/main dir.
        let main_row = state
            .filtered_projects
            .iter()
            .find(|p| p.name == "main")
            .unwrap();
        assert_eq!(main_row.path, "");
    }

    #[test]
    fn current_session_pinned_cursor_starts_below_but_select_is_noop() {
        let theme = Theme::default();
        let mut state = AppState::new(vec![], theme);
        state.screen = Screen::Sessions;
        state.active_sessions.insert("cur".to_string());
        state.active_sessions.insert("other".to_string());
        state.current_session = Some("cur".to_string());
        state.apply_search_filter();

        // Current pinned at index 0, cursor starts below it.
        assert_eq!(state.filtered_projects[0].name, "cur");
        assert_eq!(state.selectable_start, 1);
        state.reset_selection();
        assert_eq!(
            state.selected_project().map(|p| p.name.as_str()),
            Some("other")
        );

        // The current session is reachable (so gr/K can target it), but
        // selecting it switches nowhere.
        state.selected_index = 0;
        let (render, actions) = do_select(&mut state).unwrap();
        assert!(!render);
        assert!(actions.is_empty());
    }

    #[test]
    fn select_on_sessions_switches_by_exact_name() {
        let theme = Theme::default();
        let mut state = AppState::new(vec![], theme);
        state.screen = Screen::Sessions;
        state.active_sessions.insert("abc".to_string());
        state.apply_search_filter();

        let (_, actions) = do_select(&mut state).unwrap();
        assert!(matches!(
            actions.as_slice(),
            [Action::SwitchSession { name, .. }] if name == "abc"
        ));
    }

    #[test]
    fn session_update_does_not_prune_paths() {
        // A SessionUpdate must never drop recorded paths, even for sessions
        // absent from the (possibly transiently-incomplete) active list. Records
        // are only removed on explicit kill.
        let mut state = picker_state_with_project("~/Projects/demo");
        state
            .session_paths
            .insert("demo".to_string(), "/a/demo".to_string());
        state.active_sessions.insert("demo".to_string());

        let event = Event::SessionUpdate {
            active_sessions: HashSet::new(),
            current_session: None,
            authoritative: false,
        };
        let (_, actions) = handle_event(&mut state, &event).unwrap();

        assert_eq!(
            state.session_paths.get("demo").map(String::as_str),
            Some("/a/demo")
        );
        // No worker sync/prune action is emitted on a plain session update.
        assert!(actions.is_empty());
    }

    #[test]
    fn loaded_paths_survive_incomplete_first_session_update() {
        // Regression: reopening from a *different* session than the recorded one.
        // The first auto SessionUpdate can carry only the current session; a
        // retain-active prune would drop the just-loaded path. We don't prune on
        // update, so it must survive.
        let mut state = empty_state();

        // Persisted record loads on open.
        handle_event(
            &mut state,
            &Event::WorkerResponse(WorkerResponse::SessionsLoaded {
                sessions: vec![("robocup:av".to_string(), "~/a/robocup/av".to_string())],
                last_session: Some("robocup:av".to_string()),
                pending_renames: vec![],
                rename_tombstones: vec![],
            }),
        )
        .unwrap();
        assert_eq!(
            state.session_paths.get("robocup:av").map(String::as_str),
            Some("~/a/robocup/av")
        );

        // Incomplete first update: only the current session ("main").
        let mut just_main = HashSet::new();
        just_main.insert("main".to_string());
        handle_event(
            &mut state,
            &Event::SessionUpdate {
                active_sessions: just_main,
                current_session: Some("main".to_string()),
                authoritative: false,
            },
        )
        .unwrap();
        // The recorded path must NOT have been pruned.
        assert_eq!(
            state.session_paths.get("robocup:av").map(String::as_str),
            Some("~/a/robocup/av"),
            "incomplete update wrongly dropped a loaded path"
        );

        // Full update arrives; path still present.
        let mut full = HashSet::new();
        full.insert("main".to_string());
        full.insert("robocup:av".to_string());
        handle_event(
            &mut state,
            &Event::SessionUpdate {
                active_sessions: full,
                current_session: Some("main".to_string()),
                authoritative: true,
            },
        )
        .unwrap();
        assert_eq!(
            state.session_paths.get("robocup:av").map(String::as_str),
            Some("~/a/robocup/av")
        );
    }

    #[test]
    fn partial_update_never_removes_sessions_or_triggers_bare_rename() {
        // Regression (the AMRL/robocup revert): a partial subscription update
        // carrying only the current session must not gut `active_sessions` --
        // otherwise the dedup rename loses sight of the basename twin, computes
        // the bare basename as "unique", passes the collision check, and
        // renames the current session backwards.
        let mut state = empty_state();
        state.lazy_rename = true;
        state.rename_duplicates = true;
        for (name, path) in [
            ("austinvilla-system", "~/P/robocup-mj/austinvilla-system"),
            ("AMRL:austinvilla-system", "~/P/AMRL/austinvilla-system"),
        ] {
            state.active_sessions.insert(name.to_string());
            state
                .session_paths
                .insert(name.to_string(), path.to_string());
        }
        state.current_session = Some("AMRL:austinvilla-system".to_string());
        state.apply_search_filter();
        // Fully-informed state: the current session's name is already the
        // minimal unique suffix, nothing to rename.
        assert!(state.pending_current_rename().is_none());

        // Partial update: only the current session (cold peer cache).
        let mut only_current = HashSet::new();
        only_current.insert("AMRL:austinvilla-system".to_string());
        handle_event(
            &mut state,
            &Event::SessionUpdate {
                active_sessions: only_current,
                current_session: Some("AMRL:austinvilla-system".to_string()),
                authoritative: false,
            },
        )
        .unwrap();

        // The twin is still known and no bare-basename rename is produced.
        assert!(state.active_sessions.contains("austinvilla-system"));
        assert!(
            state.pending_current_rename().is_none(),
            "partial update must not trigger a rename to the bare basename"
        );

        // An authoritative snapshot still removes dead sessions.
        let mut full = HashSet::new();
        full.insert("AMRL:austinvilla-system".to_string());
        handle_event(
            &mut state,
            &Event::SessionUpdate {
                active_sessions: full,
                current_session: Some("AMRL:austinvilla-system".to_string()),
                authoritative: true,
            },
        )
        .unwrap();
        assert!(!state.active_sessions.contains("austinvilla-system"));
    }

    #[test]
    fn kill_session_drops_path_record_immediately() {
        let theme = Theme::default();
        let project = Project::new("/a/demo".to_string(), "demo".to_string());
        let mut state = AppState::new(vec![project], theme);
        state.screen = Screen::Sessions;
        state.active_sessions.insert("demo".to_string());
        state
            .session_paths
            .insert("demo".to_string(), "/a/demo".to_string());
        state.apply_search_filter();

        let (_, actions) = do_kill(&mut state).unwrap();

        // Kill drops the persisted record and kills the session.
        assert!(actions.iter().any(|a| matches!(
            a,
            Action::PostToWorker(WorkerMessage::RemoveSessions { names, .. })
                if names == &vec!["demo".to_string()]
        )));
        assert!(matches!(
            actions.last(),
            Some(Action::KillSession { name }) if name == "demo"
        ));
        assert!(!state.session_paths.contains_key("demo"));
    }

    #[test]
    fn rename_orphan_session_queues_by_name() {
        // A non-current, path-less session is renamable: the custom name is
        // queued under its current name (the only identity an orphan has).
        let mut state = empty_state();
        state.lazy_rename = true;
        state.active_sessions.insert("cur".to_string());
        state.active_sessions.insert("other".to_string());
        state.current_session = Some("cur".to_string());
        state.apply_search_filter();

        // Esc -> normal; the cursor defaults to the orphan (first non-current).
        handle_event(&mut state, &Event::Key(KeyPress::key(KeyCode::Esc))).unwrap();
        assert_eq!(
            state.selected_project().map(|p| p.name.as_str()),
            Some("other")
        );

        // gr opens the prompt; type a new name and commit.
        handle_event(&mut state, &Event::Key(KeyPress::ch('g'))).unwrap();
        handle_event(&mut state, &Event::Key(KeyPress::ch('r'))).unwrap();
        assert!(state.rename_prompt.is_some());
        state.editor.set_text("fancy");
        let (_, actions) =
            handle_event(&mut state, &Event::Key(KeyPress::key(KeyCode::Enter))).unwrap();

        // Queued in memory (name-keyed) and persisted; prompt closed.
        assert_eq!(
            state.pending_renames.get("other").map(String::as_str),
            Some("fancy")
        );
        assert!(actions.iter().any(|a| matches!(
            a,
            Action::PostToWorker(WorkerMessage::SetPendingRename { key, name, .. })
                if key == "other" && name == "fancy"
        )));
        assert!(state.rename_prompt.is_none());
        // The row now previews the queued name.
        let row = state
            .filtered_projects
            .iter()
            .find(|p| p.name == "other")
            .unwrap();
        assert_eq!(row.label(), "fancy");
    }

    #[test]
    fn typing_filters_and_resets_selection() {
        let theme = Theme::default();
        let a = Project::new("/x/alpha".to_string(), "alpha".to_string());
        let b = Project::new("/x/beta".to_string(), "beta".to_string());
        let mut state = AppState::new(vec![a, b], theme);
        state.screen = Screen::Picker;
        state.apply_search_filter();
        state.selected_index = 1;

        // Type 'a' -> filters; selection resets to top.
        let (render, _) = handle_event(&mut state, &Event::Key(KeyPress::ch('a'))).unwrap();
        assert!(render);
        assert_eq!(state.selected_index, 0);
        assert_eq!(state.query(), "a");
    }

    #[test]
    fn n_opens_picker_and_esc_returns_to_sessions() {
        let mut state = empty_state();
        // Enter normal mode.
        handle_event(&mut state, &Event::Key(KeyPress::key(KeyCode::Esc))).unwrap();
        // 'n' -> picker.
        handle_event(&mut state, &Event::Key(KeyPress::ch('n'))).unwrap();
        assert_eq!(state.screen, Screen::Picker);

        // Picker drops into insert; Esc -> normal, then Esc -> back to
        // Sessions, staying in normal mode.
        handle_event(&mut state, &Event::Key(KeyPress::key(KeyCode::Esc))).unwrap();
        let (_, actions) =
            handle_event(&mut state, &Event::Key(KeyPress::key(KeyCode::Esc))).unwrap();
        assert_eq!(state.screen, Screen::Sessions);
        assert_eq!(state.editor.mode(), EditorMode::Normal);
        assert!(actions.is_empty());
    }

    #[test]
    fn esc_in_normal_on_sessions_closes() {
        let mut state = empty_state();
        // Enter normal mode (Esc in insert), then Esc again to close.
        handle_event(&mut state, &Event::Key(KeyPress::key(KeyCode::Esc))).unwrap();
        let (_, actions) =
            handle_event(&mut state, &Event::Key(KeyPress::key(KeyCode::Esc))).unwrap();
        assert!(matches!(actions.as_slice(), [Action::CloseFocus]));
    }

    #[test]
    fn ctrl_c_closes() {
        let mut state = empty_state();
        let (_, actions) = handle_event(&mut state, &Event::Key(KeyPress::ctrl('c'))).unwrap();
        assert!(matches!(actions.as_slice(), [Action::CloseFocus]));
    }

    #[test]
    fn q_in_normal_quits() {
        let mut state = empty_state();
        handle_event(&mut state, &Event::Key(KeyPress::key(KeyCode::Esc))).unwrap();
        let (_, actions) = handle_event(&mut state, &Event::Key(KeyPress::ch('q'))).unwrap();
        assert!(matches!(actions.as_slice(), [Action::CloseFocus]));
    }

    #[test]
    fn question_mark_opens_help_and_dismiss_key_never_reaches_editor() {
        let mut state = empty_state();
        // Give the editor some text so a leaked operator would be observable.
        for c in "hello".chars() {
            handle_event(&mut state, &Event::Key(KeyPress::ch(c))).unwrap();
        }
        handle_event(&mut state, &Event::Key(KeyPress::key(KeyCode::Esc))).unwrap();
        handle_event(&mut state, &Event::Key(KeyPress::ch('0'))).unwrap();

        let (render, actions) = handle_event(&mut state, &Event::Key(KeyPress::ch('?'))).unwrap();
        assert!(render);
        assert!(actions.is_empty());
        assert!(state.help_open);

        // Dismiss with 'd'. If it leaked into the editor it would arm a delete
        // operator and the following 'w' would delete a word.
        let (render, _) = handle_event(&mut state, &Event::Key(KeyPress::ch('d'))).unwrap();
        assert!(render);
        assert!(!state.help_open);
        handle_event(&mut state, &Event::Key(KeyPress::ch('w'))).unwrap();
        assert_eq!(state.query(), "hello");
    }

    #[test]
    fn question_mark_in_insert_types_literally() {
        let mut state = empty_state();
        handle_event(&mut state, &Event::Key(KeyPress::ch('?'))).unwrap();
        assert!(!state.help_open);
        assert_eq!(state.query(), "?");
    }

    #[test]
    fn closing_resets_view_for_next_open() {
        let mut state = empty_state();
        // Esc -> normal, n -> picker, type a query.
        handle_event(&mut state, &Event::Key(KeyPress::key(KeyCode::Esc))).unwrap();
        handle_event(&mut state, &Event::Key(KeyPress::ch('n'))).unwrap();
        handle_event(&mut state, &Event::Key(KeyPress::ch('z'))).unwrap();
        assert_eq!(state.screen, Screen::Picker);

        // Esc -> normal, then a close (q) must leave the warm instance reset so
        // the next open shows the Sessions screen with an empty query.
        handle_event(&mut state, &Event::Key(KeyPress::key(KeyCode::Esc))).unwrap();
        let (_, actions) = handle_event(&mut state, &Event::Key(KeyPress::ch('q'))).unwrap();
        assert!(matches!(actions.as_slice(), [Action::CloseFocus]));
        assert_eq!(state.screen, Screen::Sessions);
        assert_eq!(state.query(), "");
    }

    #[test]
    fn n_on_picker_does_not_restart() {
        let mut state = empty_state();
        // Esc -> normal, n -> picker (which resets the editor to insert mode).
        handle_event(&mut state, &Event::Key(KeyPress::key(KeyCode::Esc))).unwrap();
        handle_event(&mut state, &Event::Key(KeyPress::ch('n'))).unwrap();
        // Type a query on the picker (already in insert), back to normal.
        handle_event(&mut state, &Event::Key(KeyPress::ch('z'))).unwrap();
        handle_event(&mut state, &Event::Key(KeyPress::key(KeyCode::Esc))).unwrap();
        assert_eq!(state.query(), "z");

        // 'n' again on the picker must not wipe the query.
        let (render, _) = handle_event(&mut state, &Event::Key(KeyPress::ch('n'))).unwrap();
        assert!(!render);
        assert_eq!(state.screen, Screen::Picker);
        assert_eq!(state.query(), "z");
    }

    #[test]
    fn reset_view_returns_to_fresh_launch() {
        let mut state = empty_state();
        handle_event(&mut state, &Event::Key(KeyPress::key(KeyCode::Esc))).unwrap();
        handle_event(&mut state, &Event::Key(KeyPress::ch('n'))).unwrap();
        handle_event(&mut state, &Event::Key(KeyPress::ch('x'))).unwrap();

        state.reset_view();

        assert_eq!(state.screen, Screen::Sessions);
        assert_eq!(state.query(), "");
        assert_eq!(state.selected_index, 0);
    }
}
