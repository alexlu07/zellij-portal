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
use crate::infrastructure::from_sandbox_path;
use crate::worker::{WorkerMessage, WorkerResponse};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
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
    },

    /// Reports discovered project directories from a filesystem scan.
    ProjectsScanned {
        /// Paths to marker files (`.git` directories or `.zessionizer` files).
        git_directories: Vec<String>,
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
        } => {
            let mut actions = vec![];

            let added_count = active_sessions.difference(&state.active_sessions).count();
            let removed_count = state.active_sessions.difference(active_sessions).count();
            let current_changed = &state.current_session != current_session;

            tracing::debug!(
                total_sessions = active_sessions.len(),
                sessions_added = added_count,
                sessions_removed = removed_count,
                current_session = ?current_session,
                current_changed = current_changed,
                "session list updated"
            );

            if added_count > 0 || removed_count > 0 || current_changed {
                state.active_sessions.clone_from(active_sessions);
                state.current_session.clone_from(current_session);
                // Drop path records for sessions Zellij no longer reports as
                // alive, so a future open of an unrelated project that reuses
                // the same name doesn't inherit a stale path-mismatch.
                state
                    .session_paths
                    .retain(|name, _| active_sessions.contains(name));

                let session_names: Vec<String> = active_sessions.iter().cloned().collect();
                actions.push(Action::PostToWorker(WorkerMessage::sync_sessions(
                    session_names,
                )));

                state.apply_search_filter();
                Ok((true, actions))
            } else {
                tracing::debug!("sessions unchanged, skipping sync and render");
                Ok((false, actions))
            }
        }
        Event::ProjectsScanned { git_directories } => {
            tracing::debug!(
                projects_found = git_directories.len(),
                "projects scan completed"
            );

            // Strip the marker suffix (`/.git` or `/.zessionizer`) and convert
            // the in-sandbox `/host/...` form back to the user-visible `~/...`
            // form. Duplicate markers collapse via dedup, and a project nested
            // inside another is dropped in favor of its outermost ancestor.
            let mut candidates: Vec<(String, String)> = Vec::with_capacity(git_directories.len());
            let mut seen: HashSet<String> = HashSet::new();

            for marker_path in git_directories {
                let project_sandbox = marker_path
                    .strip_suffix("/.git")
                    .or_else(|| marker_path.strip_suffix("/.zessionizer"))
                    .unwrap_or(marker_path);

                let project_path = from_sandbox_path(project_sandbox);

                if !seen.insert(project_path.clone()) {
                    continue;
                }

                let project_name = project_path
                    .rsplit('/')
                    .next()
                    .filter(|s| !s.is_empty())
                    .unwrap_or("unknown")
                    .to_string();

                candidates.push((project_path, project_name));
            }

            // Sort shortest-first so any accepted entry is a candidate ancestor
            // for the longer paths that follow.
            candidates.sort_by_key(|(p, _)| p.len());

            let mut projects: Vec<(String, String)> = Vec::with_capacity(candidates.len());
            for (project_path, project_name) in candidates {
                let nested = projects
                    .iter()
                    .any(|(parent, _)| is_descendant(&project_path, parent));
                if nested {
                    tracing::debug!(
                        project_path = %project_path,
                        "skipping nested project (ancestor already accepted)"
                    );
                    continue;
                }

                tracing::debug!(
                    project_name = %project_name,
                    project_path = %project_path,
                    "discovered project"
                );

                projects.push((project_path, project_name));
            }

            let mut actions = vec![];

            if projects.is_empty() {
                tracing::debug!("no new projects found during scan");
            } else {
                actions.push(Action::PostToWorker(WorkerMessage::add_projects_batch(
                    projects,
                )));
            }

            Ok((false, actions))
        }
        Event::ScanFailed { error } => {
            tracing::debug!(error = %error, "project scan failed");
            Ok((false, vec![]))
        }
        Event::PermissionsResult { granted: _ } => Ok((false, vec![])),
        Event::WorkerResponse(response) => handle_worker_response(state, response),
    }
}

/// Routes a keypress through the search-bar editor and acts on the outcome.
fn route_key(state: &mut AppState, key: KeyPress) -> Result<(bool, Vec<Action>)> {
    let outcome = state.editor.handle_key(key);
    match outcome {
        EditorOutcome::Consumed { text_changed } => {
            if text_changed {
                state.apply_search_filter();
                state.reset_selection();
            }
            Ok((true, vec![]))
        }
        // Noop and (for now) the rename command both do nothing; rename lands
        // in B4.
        EditorOutcome::Noop | EditorOutcome::ListCommand(ListCmd::RenameCurrent) => {
            Ok((false, vec![]))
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

/// Selects the highlighted project: switch to its session if one exists, else
/// create a new one. Records the session->path mapping for disambiguation.
///
/// Returns `Result` for uniformity with the rest of the `handle_event` family
/// (future variants may fail).
#[allow(clippy::unnecessary_wraps)]
fn do_select(state: &mut AppState) -> Result<(bool, Vec<Action>)> {
    let Some(project) = state.selected_project() else {
        tracing::debug!("no project selected");
        return Ok((false, vec![]));
    };

    let project_name = project.name.clone();
    let project_path = project.path.clone();

    tracing::debug!(
        project_name = %project_name,
        project_path = %project_path,
        has_active_session = state.active_sessions.contains(&project_name),
        "project selected"
    );

    state
        .session_paths
        .insert(project_name.clone(), project_path.clone());

    let action = if state.active_sessions.contains(&project_name) {
        tracing::debug!(session_name = %project_name, "switching to existing session");
        Action::SwitchSession {
            name: project_name,
            path: PathBuf::from(project_path),
        }
    } else {
        tracing::debug!(session_name = %project_name, "creating new session");
        Action::CreateSession {
            name: project_name,
            path: PathBuf::from(project_path),
        }
    };

    // Switching/creating hides the plugin; reset so the warm instance reopens
    // on a fresh launch state.
    state.reset_view();

    Ok((false, vec![action]))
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
    // Drop the path record now so a same-named project opened before the next
    // SessionUpdate poll doesn't mismatch.
    state.session_paths.remove(&name);

    Ok((false, vec![Action::KillSession { name }]))
}

#[allow(clippy::unnecessary_wraps)]
fn handle_worker_response(
    state: &mut AppState,
    response: &WorkerResponse,
) -> Result<(bool, Vec<Action>)> {
    match response {
        WorkerResponse::ProjectsLoaded { projects }
        | WorkerResponse::ProjectsBatchAdded { projects, .. } => {
            if &state.projects == projects {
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
        WorkerResponse::FrecencyUpdated { path: _ }
        | WorkerResponse::SessionsSynced { count: _ } => Ok((false, vec![])),
        WorkerResponse::Error { message } => {
            tracing::error!("Worker error: {}", message);
            Ok((true, vec![]))
        }
    }
}

/// Returns `true` if `candidate` sits inside `parent` (and isn't `parent`
/// itself). `Path::starts_with` matches whole components, so `~/a/foo` is not
/// falsely treated as a descendant of `~/a/foobar`.
fn is_descendant(candidate: &str, parent: &str) -> bool {
    let parent_path = Path::new(parent.trim_end_matches('/'));
    let candidate_path = Path::new(candidate);
    candidate_path != parent_path && candidate_path.starts_with(parent_path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::editor::{EditorMode, KeyCode, KeyPress};
    use crate::app::modes::Screen;
    use crate::domain::Project;
    use crate::ui::theme::Theme;
    use crate::worker::WorkerMessage;
    use std::fs;
    use tempfile::TempDir;

    fn extract_batch(actions: &[Action]) -> &[(String, String)] {
        match actions {
            [Action::PostToWorker(WorkerMessage::AddProjectsBatch { projects, .. })] => projects,
            other => panic!("expected single AddProjectsBatch action, got {other:?}"),
        }
    }

    fn empty_state() -> AppState {
        AppState::new(vec![], Theme::default())
    }

    fn scan_event(markers: &[&str]) -> Event {
        Event::ProjectsScanned {
            git_directories: markers.iter().map(|s| (*s).to_string()).collect(),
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
    fn projects_scanned_strips_marker_and_uses_user_paths() {
        let mut state = empty_state();
        let event = scan_event(&["/host/Projects/foo/.git"]);

        let (_, actions) = handle_event(&mut state, &event).unwrap();
        let projects = extract_batch(&actions);

        assert_eq!(
            projects,
            &[("~/Projects/foo".to_string(), "foo".to_string())]
        );
    }

    #[test]
    fn projects_scanned_dedups_repos_with_both_markers() {
        let mut state = empty_state();
        let event = scan_event(&["/host/Projects/foo/.git", "/host/Projects/foo/.zessionizer"]);

        let (_, actions) = handle_event(&mut state, &event).unwrap();
        let projects = extract_batch(&actions);

        assert_eq!(projects.len(), 1);
        assert_eq!(projects[0].0, "~/Projects/foo");
    }

    #[test]
    fn projects_scanned_keeps_distinct_paths_with_same_basename() {
        let mut state = empty_state();
        let event = scan_event(&["/host/Projects/foo/.git", "/host/Code/foo/.git"]);

        let (_, actions) = handle_event(&mut state, &event).unwrap();
        let projects = extract_batch(&actions);

        assert_eq!(projects.len(), 2);
        let paths: Vec<&str> = projects.iter().map(|(p, _)| p.as_str()).collect();
        assert!(paths.contains(&"~/Projects/foo"));
        assert!(paths.contains(&"~/Code/foo"));
    }

    #[test]
    fn projects_scanned_drops_nested_submodule_in_favor_of_parent() {
        let mut state = empty_state();
        let event = scan_event(&["/host/parent/outer/.git", "/host/parent/outer/inner/.git"]);

        let (_, actions) = handle_event(&mut state, &event).unwrap();
        let projects = extract_batch(&actions);

        assert_eq!(projects.len(), 1);
        assert_eq!(projects[0].0, "~/parent/outer");
    }

    #[test]
    fn projects_scanned_does_not_drop_unrelated_paths_with_shared_prefix() {
        let mut state = empty_state();
        let event = scan_event(&["/host/parent/foobar/.git", "/host/parent/foo/.git"]);

        let (_, actions) = handle_event(&mut state, &event).unwrap();
        let projects = extract_batch(&actions);

        let paths: Vec<&str> = projects.iter().map(|(p, _)| p.as_str()).collect();
        assert_eq!(projects.len(), 2);
        assert!(paths.contains(&"~/parent/foo"));
        assert!(paths.contains(&"~/parent/foobar"));
    }

    #[test]
    fn projects_scanned_emits_no_action_when_empty() {
        let mut state = empty_state();
        let event = scan_event(&[]);

        let (_, actions) = handle_event(&mut state, &event).unwrap();
        assert!(actions.is_empty());
    }

    #[test]
    fn select_creates_session_on_picker_screen() {
        let dir = TempDir::new().unwrap();
        let mut state = picker_state_with_project(dir.path().to_str().unwrap());

        let (_, actions) = do_select(&mut state).unwrap();

        assert!(matches!(actions.as_slice(), [Action::CreateSession { .. }]));
    }

    #[test]
    fn select_records_session_path_for_disambiguation() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().to_str().unwrap().to_string();
        let mut state = picker_state_with_project(&path);

        do_select(&mut state).unwrap();

        assert_eq!(state.session_paths.get("demo"), Some(&path));
    }

    #[test]
    fn project_with_active_session_at_other_path_is_not_active() {
        let theme = Theme::default();
        let project_a = Project::new("/a/demo".to_string(), "demo".to_string());
        let project_b = Project::new("/b/demo".to_string(), "demo".to_string());
        let mut state = AppState::new(vec![project_a.clone(), project_b.clone()], theme);
        state.active_sessions.insert("demo".to_string());
        state
            .session_paths
            .insert("demo".to_string(), "/a/demo".to_string());

        assert!(state.project_has_active_session(&project_a));
        assert!(!state.project_has_active_session(&project_b));
    }

    #[test]
    fn unknown_session_falls_back_to_name_match() {
        let theme = Theme::default();
        let project = Project::new("/some/demo".to_string(), "demo".to_string());
        let mut state = AppState::new(vec![project.clone()], theme);
        state.active_sessions.insert("demo".to_string());

        assert!(state.project_has_active_session(&project));
    }

    #[test]
    fn session_update_prunes_paths_for_dead_sessions() {
        let dir = TempDir::new().unwrap();
        let mut state = picker_state_with_project(dir.path().to_str().unwrap());
        state
            .session_paths
            .insert("demo".to_string(), "/a/demo".to_string());
        state.active_sessions.insert("demo".to_string());

        let event = Event::SessionUpdate {
            active_sessions: HashSet::new(),
            current_session: None,
        };
        handle_event(&mut state, &event).unwrap();

        assert!(state.session_paths.is_empty());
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

        assert!(matches!(
            actions.as_slice(),
            [Action::KillSession { name }] if name == "demo"
        ));
        assert!(!state.session_paths.contains_key("demo"));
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

    // Touch `fs` so the import matches the original test module surface.
    #[test]
    fn tempdir_path_is_usable() {
        let dir = TempDir::new().unwrap();
        let marker = dir.path().join(".keep");
        fs::write(&marker, b"x").unwrap();
        assert!(marker.exists());
    }
}
