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
use crate::app::state::{PromptKind, RenameOp, RenameTarget, MAX_RENAME_ATTEMPTS};
use crate::app::{Action, AppState};
use crate::domain::error::Result;
use crate::domain::{managed_target, to_real_session_name};
use crate::infrastructure::from_sandbox_path;
use crate::worker::{WorkerMessage, WorkerResponse};
use std::collections::HashSet;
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

    /// Reports the outcome of an eager CLI rename (`zellij --session <old>
    /// action rename-session <new>` issued via `run_command`). The rename was
    /// already applied optimistically to in-memory state when it was issued;
    /// success persists it, a refusal reverts it.
    RenameCompleted {
        /// The session name the rename was issued against.
        old: String,
        /// The name it was renamed to.
        new: String,
        /// How the CLI attempt ended (see [`RenameOutcome`]).
        outcome: RenameOutcome,
        /// Whether the rename was issued by the reconciler (`true`) or typed
        /// by the user in the `gr` prompt (`false`). Refused manual renames
        /// are queued for retry (`AppState::pending_manual_renames`); refused
        /// auto renames regenerate from the reconciler on the next snapshot.
        auto: bool,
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

/// How a CLI rename attempt ended, parsed from the `zellij` CLI's exit code
/// and stderr (in `main.rs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RenameOutcome {
    /// Exit 0: the rename landed.
    Applied,
    /// "A session by this name already exists" (or the resurrectable-session
    /// variant): Zellij's ghost-name cache refusal. Revert, flush, retry.
    Refused,
    /// "Session '<old>' not found": the session was renamed or killed out
    /// from under us before the CLI ran. Not a name conflict -- the next
    /// authoritative snapshot is ground truth, so the optimistic state
    /// stands and nothing is retried or counted as a failure.
    SourceGone,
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
            // Map the incoming names through fresh rename redirects: Zellij's
            // peer cache keeps reporting a just-renamed session under its old
            // name for a few seconds, and acting on that half-renamed view
            // would render phantom rows and churn the name reconciler.
            let incoming = state.ingest_session_names(active_sessions);
            let current_session = current_session
                .as_ref()
                .map(|c| state.renamed.get(c).unwrap_or(c).clone());

            let added_count = incoming.difference(&state.active_sessions).count();
            // Only an authoritative snapshot may *remove* sessions: a partial
            // subscription update (see the `authoritative` doc) would otherwise
            // gut `active_sessions`, and the name reconciler -- whose
            // uniqueness suffix and collision check both read the active
            // set -- would de-escalate a session's name over a twin it can no
            // longer see.
            let removed_count = if *authoritative {
                state.active_sessions.difference(&incoming).count()
            } else {
                0
            };
            let current_changed = state.current_session != current_session;

            tracing::debug!(
                total_sessions = incoming.len(),
                sessions_added = added_count,
                sessions_removed = removed_count,
                current_session = ?current_session,
                current_changed = current_changed,
                authoritative = authoritative,
                "session list updated"
            );

            let changed = added_count > 0 || removed_count > 0 || current_changed;
            if changed {
                if *authoritative {
                    state.active_sessions = incoming;
                } else {
                    state.active_sessions.extend(incoming);
                }
                state.current_session = current_session;
                // Deliberately do NOT prune `session_paths` here (even on
                // authoritative updates): stale entries for dead sessions are
                // inert (rows are built from `active_sessions` only) and are
                // cleaned on explicit kill.
                state.apply_search_filter();
            }

            // Keep managed names minimal (escalate around new collisions,
            // shrink when one disappears). Only a complete snapshot is a safe
            // basis: a partial view would de-escalate over unseen twins.
            // Refused manual (gr) renames awaiting retry ride the same tick.
            let actions = if *authoritative {
                let mut actions = reconcile_actions(state);
                actions.extend(retry_manual_renames(state));
                actions
            } else {
                vec![]
            };
            let renamed = !actions.is_empty();
            Ok((changed || renamed, actions))
        }
        Event::RenameCompleted {
            old,
            new,
            outcome,
            auto,
        } => match outcome {
            RenameOutcome::Applied => {
                // The in-memory state was updated when the rename was issued;
                // now that it stuck, persist the re-keyed records and the
                // redirect tombstone (so a fresh instance opening within the
                // stale window also maps the old name to the new one).
                state.rename_failures.remove(&(old.clone(), new.clone()));
                Ok((false, persist_rename_actions(state, old, new)))
            }
            RenameOutcome::SourceGone => {
                // `old` no longer names a session -- it was renamed or killed
                // out from under us before the CLI ran. Not a name conflict:
                // reverting would mis-key the optimistic state (the rename
                // may well have been applied by someone else), and counting
                // it as a refusal would fire a cache flush at a dead name.
                // Leave the optimistic state alone; the next authoritative
                // snapshot is ground truth either way.
                tracing::info!(old = %old, new = %new, auto = auto, "CLI rename target gone; leaving state to the next snapshot");
                Ok((false, vec![]))
            }
            RenameOutcome::Refused => {
                // Zellij refused -- almost always its ghost-name cache leak
                // (see `AppState::rename_failures`). Revert the optimistic
                // state, flush the target server's cache on the first
                // refusal, and let the retry machinery re-issue the rename
                // on subsequent polls: reconciler renames regenerate on
                // their own, manual (gr) ones through the pending queue.
                // The attempt cap parks pairs that keep failing for some
                // other reason.
                state.apply_rename(new, old);
                let attempts = state
                    .rename_failures
                    .entry((old.clone(), new.clone()))
                    .and_modify(|n| *n += 1)
                    .or_insert(1)
                    .to_owned();
                tracing::warn!(old = %old, new = %new, auto = auto, attempts = attempts, "CLI rename refused; reverting");

                let mut actions = vec![];
                if attempts == 1 {
                    actions.push(Action::FlushSessionCache {
                        session: old.clone(),
                    });
                }
                if attempts >= MAX_RENAME_ATTEMPTS {
                    state.hint = Some(format!("zellij keeps refusing to rename {old} to {new}"));
                } else if !auto {
                    state.pending_manual_renames.push(RenameOp {
                        old: old.clone(),
                        new: new.clone(),
                        is_current: false,
                    });
                }
                Ok((true, actions))
            }
        },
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

    // While an inline prompt is open the bar is a name input, not a filter,
    // so the editor's text edits must not re-run the search.
    if state.prompt.is_some() {
        return route_key_prompt(state, outcome);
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
        EditorOutcome::AltSelect => {
            // Ctrl-Enter: create a pathless session, named in an inline
            // prompt pre-filled with whatever was typed as the query.
            // Picker only -- the Sessions screen has no create semantics.
            if state.screen == Screen::Picker && state.attach_session.is_none() {
                let prefill = state.query().trim().to_string();
                state.open_prompt(PromptKind::Create { path: None }, &prefill);
                Ok((true, vec![]))
            } else {
                Ok((false, vec![]))
            }
        }
        EditorOutcome::Close => Ok((false, vec![close_plugin(state)])),
        EditorOutcome::Escape => match state.screen {
            // On the launch screen, Esc-in-normal closes the plugin.
            Screen::Sessions => Ok((false, vec![close_plugin(state)])),
            // In the picker, Esc-in-normal pops back to the sessions screen,
            // staying in normal mode (we got here from normal). Leaving also
            // abandons attach mode.
            Screen::Picker => {
                state.attach_session = None;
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
        EditorOutcome::ListCommand(ListCmd::Detach) => do_detach(state),
        EditorOutcome::ListCommand(ListCmd::AttachPath) => do_attach_begin(state),
        EditorOutcome::ListCommand(ListCmd::Help) => {
            state.help_open = true;
            Ok((true, vec![]))
        }
    }
}

/// Routes a keypress while an inline prompt (rename or create-name) is open.
///
/// The editor still owns text editing (vim motions and all), but its outcomes
/// mean different things here: `Enter` commits, `Esc`-in-normal cancels
/// (restoring the saved query), `Ctrl-c` closes the plugin. Text edits just
/// re-render (no filtering), and list navigation/commands are inert.
fn route_key_prompt(state: &mut AppState, outcome: EditorOutcome) -> Result<(bool, Vec<Action>)> {
    match outcome {
        EditorOutcome::Consumed { .. } => {
            // Typing a fresh name clears any prior rejection hint.
            state.hint = None;
            Ok((true, vec![]))
        }
        // Ctrl-Enter commits like Enter -- with the prompt already open, the
        // distinction has no further meaning.
        EditorOutcome::Select | EditorOutcome::AltSelect => commit_prompt(state),
        EditorOutcome::Close => Ok((false, vec![close_plugin(state)])),
        EditorOutcome::Escape => {
            state.cancel_prompt();
            Ok((true, vec![]))
        }
        EditorOutcome::Noop | EditorOutcome::ListNav(_) | EditorOutcome::ListCommand(_) => {
            Ok((false, vec![]))
        }
    }
}

/// Commits the open inline prompt with the typed name.
fn commit_prompt(state: &mut AppState) -> Result<(bool, Vec<Action>)> {
    let Some(prompt) = state.prompt.clone() else {
        return Ok((false, vec![]));
    };
    match prompt.kind {
        PromptKind::Rename(target) => commit_rename(state, &target),
        PromptKind::Create { path } => commit_create(state, path),
    }
}

/// Commits the inline rename prompt: an **eager** rename of any session.
///
/// The typed name is normalized to a slash-free real name (typed `/` becomes
/// `:`). An invalid name (empty, unchanged, or colliding with another live
/// session) is rejected with a hint and the prompt stays open -- the collision
/// check is load-bearing, because Zellij does not validate rename collisions
/// itself (a colliding rename silently clobbers the other session's socket).
///
/// The current session renames via the native `rename_session` API; any other
/// session goes through the `zellij` CLI (`Action::RenameSessionCli`, applied
/// optimistically and reverted on `Event::RenameCompleted` failure). Either
/// way the plugin stays open showing the renamed row.
#[allow(clippy::unnecessary_wraps)]
fn commit_rename(state: &mut AppState, target: &RenameTarget) -> Result<(bool, Vec<Action>)> {
    let new_real = to_real_session_name(state.query().trim());

    // `target.name` is itself in `active_sessions`, so an unchanged name is
    // caught by the collision check too; spell both out for clarity.
    if new_real.is_empty() || new_real == target.name || state.active_sessions.contains(&new_real) {
        state.hint = Some("invalid name (empty, unchanged, or already taken)".to_string());
        return Ok((true, vec![]));
    }

    let actions = issue_rename(
        state,
        &RenameOp {
            old: target.name.clone(),
            new: new_real,
            is_current: target.is_current,
        },
        false,
    );

    // Back to the Sessions view; the row shows its new name.
    state.prompt = None;
    state.hint = None;
    state.editor.reset_normal();
    state.apply_search_filter();
    state.reset_selection();
    Ok((true, actions))
}

/// Commits a create-name prompt: creates (and switches into) a session with
/// the typed name -- backed by `path` when given (the always-create duplicate
/// flow), or pathless (`Ctrl-Enter`): no cwd and no session->path record, so
/// the name is *fixed* from birth.
///
/// The collision check is load-bearing: `switch_session` on a live name would
/// switch into that session instead of creating one.
#[allow(clippy::unnecessary_wraps)]
fn commit_create(state: &mut AppState, path: Option<String>) -> Result<(bool, Vec<Action>)> {
    let name = to_real_session_name(state.query().trim());

    if name.is_empty() || state.active_sessions.contains(&name) {
        state.hint = Some("invalid name (empty or already taken)".to_string());
        return Ok((true, vec![]));
    }

    if let Some(dir) = &path {
        state.session_paths.insert(name.clone(), dir.clone());
    }

    tracing::debug!(session_name = %name, path = ?path, "creating named session from prompt");
    let action = Action::CreateSession {
        name,
        path: PathBuf::from(path.unwrap_or_default()),
    };
    let mut actions = persist_session_actions(state, &action);
    actions.push(action);

    // Creating switches into the new session, which closes the plugin.
    state.reset_view();
    Ok((false, actions))
}

/// Issues one eager rename: applies it to in-memory state (rows update
/// immediately; stale Zellij updates are redirected) and returns the actions
/// that perform it.
///
/// The current session uses the native `rename_session` API, which cannot
/// report failure -- its persistence actions are emitted right away. Any other
/// session goes through the `zellij` CLI; persistence waits for the success
/// report on [`Event::RenameCompleted`], so a failed rename (reverted there)
/// never poisons storage.
fn issue_rename(state: &mut AppState, op: &RenameOp, auto: bool) -> Vec<Action> {
    tracing::debug!(old = %op.old, new = %op.new, is_current = op.is_current, "issuing eager rename");
    state.apply_rename(&op.old, &op.new);
    if op.is_current {
        let mut actions = vec![Action::RenameCurrentSession {
            name: op.new.clone(),
        }];
        actions.extend(persist_rename_actions(state, &op.old, &op.new));
        actions
    } else {
        vec![Action::RenameSessionCli {
            old: op.old.clone(),
            new: op.new.clone(),
            auto,
        }]
    }
}

/// The worker messages that persist a completed rename: the old->new redirect
/// tombstone (a fresh instance opening while Zellij's peer cache is still
/// stale needs it) and the re-keyed session->path record.
fn persist_rename_actions(state: &AppState, old: &str, new: &str) -> Vec<Action> {
    let mut actions = vec![
        Action::PostToWorker(WorkerMessage::record_rename_tombstone(
            old.to_string(),
            new.to_string(),
        )),
        Action::PostToWorker(WorkerMessage::remove_sessions(vec![old.to_string()])),
    ];
    // `apply_rename` already re-keyed the in-memory record to the new name.
    if let Some(path) = state.session_paths.get(new) {
        actions.push(Action::PostToWorker(WorkerMessage::record_session(
            new.to_string(),
            path.clone(),
        )));
    }
    actions
}

/// Computes and issues the renames that keep every managed session name
/// minimal (see [`AppState::reconcile_names`]). Applied ops update in-memory
/// state immediately, so the returned actions and the rendered rows agree.
fn reconcile_actions(state: &mut AppState) -> Vec<Action> {
    let ops = state.reconcile_names();
    ops.iter()
        .flat_map(|op| issue_rename(state, op, true))
        .collect()
}

/// Re-issues refused manual (`gr`) renames queued by the `RenameCompleted`
/// failure arm, dropping any that are no longer valid (source gone, target
/// taken by a live session, or attempt cap reached).
fn retry_manual_renames(state: &mut AppState) -> Vec<Action> {
    let pending = std::mem::take(&mut state.pending_manual_renames);
    pending
        .into_iter()
        .filter(|op| {
            state.active_sessions.contains(&op.old)
                && !state.active_sessions.contains(&op.new)
                && state.rename_attempts(&op.old, &op.new) < MAX_RENAME_ATTEMPTS
        })
        .collect::<Vec<_>>()
        .iter()
        .flat_map(|op| issue_rename(state, op, false))
        .collect()
}

/// Resets the view, then returns the close action.
///
/// The runtime destroys the instance on `CloseFocus` (`close_self()` in
/// `main.rs` -- every open starts a fresh instance); the reset is
/// belt-and-braces for harnesses that keep the state alive across the action.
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

    // In attach mode, Enter on a directory binds it to the pending session
    // instead of creating anything.
    if state.screen == Screen::Picker {
        if let Some(session) = state.attach_session.clone() {
            return commit_attach(state, &session, &project.path);
        }
    }

    let action = match state.screen {
        Screen::Sessions => select_session(&project),
        Screen::Picker => match select_directory(state, &project) {
            Some(action) => action,
            // Either a naming prompt opened (duplicate create) or no unique
            // name was derivable (hint set); stay open both ways.
            None => return Ok((true, vec![])),
        },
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

/// Creates a session for the selected directory. The picker **always
/// creates** -- switching to an existing session is what the Sessions screen
/// is for.
///
/// A directory with no live session gets the managed name immediately (the
/// directory basename, parent-qualified only as far as needed). A directory
/// that already has a live session -- detected by **path**, not by name, so
/// renames don't fool it -- opens a naming prompt for the duplicate instead,
/// pre-filled with the first free numeric suffix (`foo` -> `foo2`); returns
/// `None` in that case (the prompt drives the rest).
fn select_directory(state: &mut AppState, project: &crate::domain::Project) -> Option<Action> {
    let project_path = project.path.clone();

    // A live session already backs this directory: always-create means we
    // spawn a *second* session for it, but its name is the user's call --
    // open the duplicate-name prompt. (Stale renamed-away names never appear
    // in `active_sessions` -- incoming updates are mapped through the rename
    // redirects.)
    let backed = state.active_sessions.iter().any(|name| {
        state
            .session_paths
            .get(name)
            .is_some_and(|p| p == &project_path)
    });
    if backed {
        let default = state.duplicate_name_default(&project_path);
        tracing::debug!(project_path = %project_path, default = %default, "path already has a session; opening duplicate-name prompt");
        state.open_prompt(
            PromptKind::Create {
                path: Some(project_path),
            },
            &default,
        );
        return None;
    }

    // Name the new session with the same formula the reconciler converges to:
    // the shortest trailing fragment unique among the managed sessions' paths
    // and clear of fixed names. That target provably can't equal a live
    // managed name (it would be a tail of that session's path), so existing
    // names stay stable and no create-then-rename bounce occurs.
    let mut managed_paths = state.managed_session_paths();
    managed_paths.push(&project_path);
    let session_name = managed_target(&project_path, &managed_paths, &state.fixed_session_names());

    // Defense in depth: creating under a live name would make Zellij *switch*
    // into that session instead of creating one. Unreachable per the argument
    // above (short of the pathological full-path-equals-fixed-name case).
    if session_name.is_empty() || state.active_sessions.contains(&session_name) {
        tracing::debug!(session_name = %session_name, project_path = %project_path, "no unique name derivable; refusing to create");
        state.hint = Some(format!("a session named {session_name} already exists"));
        return None;
    }

    state
        .session_paths
        .insert(session_name.clone(), project_path.clone());

    tracing::debug!(session_name = %session_name, project_path = %project_path, "creating new session");
    Some(Action::CreateSession {
        name: session_name,
        path: PathBuf::from(project_path),
    })
}

/// Detaches the highlighted session from its path (`gd`, Sessions screen
/// only): drops the session->path record, in memory and persisted. The name
/// is untouched -- with no path it stops being *managed*, so the reconciler
/// treats it as fixed from now on. The session itself (and its cwd) is
/// unaffected; only the plugin's association changes.
#[allow(clippy::unnecessary_wraps)]
fn do_detach(state: &mut AppState) -> Result<(bool, Vec<Action>)> {
    if state.screen != Screen::Sessions {
        return Ok((false, vec![]));
    }
    let Some(name) = state.selected_project().map(|p| p.name.clone()) else {
        return Ok((false, vec![]));
    };
    if state.session_paths.remove(&name).is_none() {
        state.hint = Some(format!("{name} has no path attached"));
        return Ok((true, vec![]));
    }

    tracing::debug!(session_name = %name, "detaching session from its path");
    state.hint = Some(format!("detached {name}"));
    state.apply_search_filter();
    Ok((
        true,
        vec![Action::PostToWorker(WorkerMessage::remove_sessions(vec![
            name,
        ]))],
    ))
}

/// Starts attaching the highlighted session to a path (`ga`, Sessions screen
/// only): opens the directory picker in attach mode; `Enter` there commits
/// via [`commit_attach`].
#[allow(clippy::unnecessary_wraps)]
fn do_attach_begin(state: &mut AppState) -> Result<(bool, Vec<Action>)> {
    if state.screen != Screen::Sessions {
        return Ok((false, vec![]));
    }
    let Some(name) = state.selected_project().map(|p| p.name.clone()) else {
        return Ok((false, vec![]));
    };

    tracing::debug!(session_name = %name, "picking a path to attach");
    state.attach_session = Some(name);
    switch_screen(state, Screen::Picker, EditorStart::Insert);
    Ok((true, vec![]))
}

/// Binds `path` to `session` (attach-mode Enter): records the session->path
/// mapping, in memory and persisted, and returns to the Sessions screen. The
/// name is untouched -- though if it happens to equal a trailing suffix of
/// the new path, it is *managed* from now on and the reconciler will keep it
/// minimal like any created session's name.
#[allow(clippy::unnecessary_wraps)]
fn commit_attach(state: &mut AppState, session: &str, path: &str) -> Result<(bool, Vec<Action>)> {
    tracing::debug!(session_name = %session, path = %path, "attaching session to path");
    state
        .session_paths
        .insert(session.to_string(), path.to_string());
    state.attach_session = None;

    switch_screen(state, Screen::Sessions, EditorStart::Normal);
    state.hint = Some(format!("attached {session}"));
    Ok((
        true,
        vec![Action::PostToWorker(WorkerMessage::record_session(
            session.to_string(),
            path.to_string(),
        ))],
    ))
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
    state.session_paths.remove(&name);

    let actions = vec![
        Action::PostToWorker(WorkerMessage::remove_sessions(vec![name.clone()])),
        Action::KillSession { name },
    ];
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
            rename_tombstones,
        } => {
            let first_load = !state.sessions_loaded;
            state.sessions_loaded = true;
            state.last_session.clone_from(last_session);
            // Fresh redirect tombstones: a previous instance renamed these,
            // and Zellij's peer cache may still report the old names as live
            // sessions; incoming updates map them to the new names. They
            // arrive oldest-first and are replayed with path compression, so
            // a rename-and-back pair collapses to the newest direction
            // instead of forming a cycle (which would hide the live session
            // behind a phantom old name). Replayed only on the instance's
            // FIRST sessions load: the worker's async response repeats the
            // snapshot read, and replaying stale tombstones over redirects
            // created live since then could flip one backwards.
            if first_load {
                for (old, new) in rename_tombstones {
                    state.record_redirect(old, new);
                }
            }
            // Adopt every recorded path; rows are only ever built from
            // `active_sessions`, so stale records for dead sessions are
            // harmless (they're cleaned on explicit kill).
            for (name, path) in sessions {
                state.session_paths.insert(name.clone(), path.clone());
            }
            // The active set (and current/last markers) may have been
            // ingested before the redirects arrived; re-map them so no stale
            // old name lingers.
            let names = state.active_sessions.clone();
            state.active_sessions = state.ingest_session_names(&names);
            for marker in [&mut state.current_session, &mut state.last_session] {
                if let Some(name) = marker.as_ref() {
                    if let Some(new) = state.renamed.get(name) {
                        *marker = Some(new.clone());
                    }
                }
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
    fn create_qualifies_against_a_fixed_session() {
        // An orphan session "foo" (unknown origin, no path record) occupies
        // the bare rung; creating ~/Code/foo must qualify.
        let mut state = picker_state_with_project("~/Code/foo");
        state.active_sessions.insert("foo".to_string());
        state.apply_search_filter();

        let (_, actions) = do_select(&mut state).unwrap();
        assert!(
            matches!(
                actions.last(),
                Some(Action::CreateSession { name, .. }) if name == "Code:foo"
            ),
            "expected a qualified create, got {actions:?}"
        );
    }

    #[test]
    fn create_qualifies_against_a_managed_twin_and_never_contains_slash() {
        // Two same-basename sessions live (one already deep-qualified);
        // creating a third twin must climb to a unique, slash-free name.
        let mut state = picker_state_with_project("~/b/a/x");
        for (name, path) in [("x", "~/q/a/x"), ("a:x", "~/p/a/x")] {
            state.active_sessions.insert(name.to_string());
            state
                .session_paths
                .insert(name.to_string(), path.to_string());
        }
        state.apply_search_filter();

        let (_, actions) = do_select(&mut state).unwrap();
        let Some(Action::CreateSession { name, .. }) = actions.last() else {
            panic!("expected a create, got {actions:?}");
        };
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
    fn selecting_backed_directory_opens_duplicate_prompt() {
        // Always-create: Enter on a directory that already has a live
        // session -- detected by *path*, so a custom (`gr`) name doesn't
        // fool it -- opens the duplicate-name prompt instead of switching
        // (or bare-creating over the association).
        let path = "~/Projects/robocup-mj/austinvilla-system";
        let mut state = picker_state_with_project(path);
        state.active_sessions.insert("web".to_string());
        state
            .session_paths
            .insert("web".to_string(), path.to_string());
        state.apply_search_filter();

        let (render, actions) = do_select(&mut state).unwrap();
        assert!(render);
        assert!(actions.is_empty(), "no action until the name is confirmed");
        assert!(matches!(
            state.prompt.as_ref().map(|p| &p.kind),
            Some(PromptKind::Create { path: Some(p) }) if p == path
        ));
        // The custom name freed the managed rung, so the default is the
        // plain managed name (no suffix needed).
        assert_eq!(state.query(), "austinvilla-system");

        // Confirming creates the duplicate, backed by the same directory.
        let (_, actions) =
            handle_event(&mut state, &Event::Key(KeyPress::key(KeyCode::Enter))).unwrap();
        let Some(Action::CreateSession { name, path: p }) = actions.last() else {
            panic!("expected a create, got {actions:?}");
        };
        assert_eq!(name, "austinvilla-system");
        assert_eq!(p.to_string_lossy(), path);
        assert_eq!(
            state.session_paths.get(name.as_str()).map(String::as_str),
            Some(path)
        );
    }

    #[test]
    fn duplicate_prompt_default_takes_the_first_free_suffix() {
        // Steady state: the directory's session carries the managed name, so
        // the duplicate default is the first free numeric suffix.
        let path = "~/Projects/robocup-mj/austinvilla-system";
        let mut state = picker_state_with_project(path);
        for name in ["austinvilla-system", "austinvilla-system2"] {
            state.active_sessions.insert(name.to_string());
        }
        state
            .session_paths
            .insert("austinvilla-system".to_string(), path.to_string());
        state.apply_search_filter();

        let (_, _) = do_select(&mut state).unwrap();
        assert_eq!(state.query(), "austinvilla-system3");

        // The prompt opens in insert mode: the first Esc drops to normal,
        // the second cancels back to the picker -- no session created, the
        // (empty) pre-prompt query restored.
        handle_event(&mut state, &Event::Key(KeyPress::key(KeyCode::Esc))).unwrap();
        let (_, actions) =
            handle_event(&mut state, &Event::Key(KeyPress::key(KeyCode::Esc))).unwrap();
        assert!(state.prompt.is_none());
        assert_eq!(state.query(), "");
        assert!(actions.is_empty());
    }

    #[test]
    fn selecting_directory_after_rename_still_detects_the_backing_session() {
        // Phantom window right after a rename: Zellij still reports the old
        // name. The redirect keeps the active set (and the re-keyed path
        // record) on the new name, so Enter on the directory still sees it
        // as backed and opens the duplicate prompt -- with a default that
        // doesn't collide with the live name.
        let path = "~/Projects/robocup-mj/austinvilla-system";
        let mut state = picker_state_with_project(path);
        state
            .active_sessions
            .insert("austinvilla-system".to_string());
        state
            .session_paths
            .insert("austinvilla-system".to_string(), path.to_string());
        state.apply_rename("austinvilla-system", "robocup-mj:austinvilla-system");

        // A stale update still carrying the old name changes nothing.
        let mut stale = HashSet::new();
        stale.insert("austinvilla-system".to_string());
        handle_event(
            &mut state,
            &Event::SessionUpdate {
                active_sessions: stale,
                current_session: None,
                authoritative: false,
            },
        )
        .unwrap();
        assert!(!state.active_sessions.contains("austinvilla-system"));

        let (_, actions) = do_select(&mut state).unwrap();
        assert!(actions.is_empty(), "expected the prompt, got {actions:?}");
        assert!(matches!(
            state.prompt.as_ref().map(|p| &p.kind),
            Some(PromptKind::Create { path: Some(p) }) if p == path
        ));
        let default = state.query();
        assert!(
            !state.active_sessions.contains(&default),
            "default duplicate name collides with a live session: {default}"
        );
    }

    #[test]
    fn ctrl_enter_creates_a_pathless_session_named_by_prompt() {
        // Ctrl-Enter on the picker opens the name prompt pre-filled with the
        // query; committing creates a session with no cwd and no
        // session->path record (a fixed name from birth).
        let mut state = picker_state_with_project("~/Projects/demo");
        state.current_session = Some("origin".to_string());
        state.active_sessions.insert("origin".to_string());
        for ch in "scratch/pad".chars() {
            handle_event(&mut state, &Event::Key(KeyPress::ch(ch))).unwrap();
        }

        let ctrl_enter = KeyPress {
            code: KeyCode::Enter,
            ctrl: true,
        };
        let (render, actions) = handle_event(&mut state, &Event::Key(ctrl_enter)).unwrap();
        assert!(render);
        assert!(actions.is_empty());
        assert!(matches!(
            state.prompt.as_ref().map(|p| &p.kind),
            Some(PromptKind::Create { path: None })
        ));
        assert_eq!(state.query(), "scratch/pad");

        let (_, actions) =
            handle_event(&mut state, &Event::Key(KeyPress::key(KeyCode::Enter))).unwrap();
        // Typed `/` normalizes to `:`; the create carries no path, no
        // RecordSession is emitted, and no path record exists in memory --
        // but the leaving session is still marked as last.
        let Some(Action::CreateSession { name, path }) = actions.last() else {
            panic!("expected a create, got {actions:?}");
        };
        assert_eq!(name, "scratch:pad");
        assert!(path.as_os_str().is_empty());
        assert!(!actions
            .iter()
            .any(|a| matches!(a, Action::PostToWorker(WorkerMessage::RecordSession { .. }))));
        assert!(actions.iter().any(|a| matches!(
            a,
            Action::PostToWorker(WorkerMessage::SetLastSession { name, .. }) if name == "origin"
        )));
        assert!(!state.session_paths.contains_key("scratch:pad"));
    }

    #[test]
    fn ctrl_enter_on_sessions_screen_is_inert() {
        let mut state = empty_state();
        state.active_sessions.insert("abc".to_string());
        state.apply_search_filter();

        let ctrl_enter = KeyPress {
            code: KeyCode::Enter,
            ctrl: true,
        };
        let (render, actions) = handle_event(&mut state, &Event::Key(ctrl_enter)).unwrap();
        assert!(!render);
        assert!(actions.is_empty());
        assert!(state.prompt.is_none());
    }

    #[test]
    fn detach_drops_the_path_record_and_fixes_the_name() {
        // gd on a managed session: the record is dropped (memory +
        // persisted) and the name -- unchanged -- is fixed from now on, so
        // the reconciler stops de-escalating it.
        let mut state = empty_state();
        state.active_sessions.insert("cur".to_string());
        state.active_sessions.insert("Projects:foo".to_string());
        state
            .session_paths
            .insert("Projects:foo".to_string(), "~/Projects/foo".to_string());
        state.current_session = Some("cur".to_string());
        state.apply_search_filter();
        // Sanity: managed and over-qualified, so the reconciler wants to
        // shrink it.
        assert!(!state.reconcile_names().is_empty());

        handle_event(&mut state, &Event::Key(KeyPress::key(KeyCode::Esc))).unwrap();
        assert_eq!(
            state.selected_project().map(|p| p.name.as_str()),
            Some("Projects:foo")
        );
        handle_event(&mut state, &Event::Key(KeyPress::ch('g'))).unwrap();
        let (render, actions) = handle_event(&mut state, &Event::Key(KeyPress::ch('d'))).unwrap();
        assert!(render);
        assert!(actions.iter().any(|a| matches!(
            a,
            Action::PostToWorker(WorkerMessage::RemoveSessions { names, .. })
                if names == &vec!["Projects:foo".to_string()]
        )));
        assert!(!state.session_paths.contains_key("Projects:foo"));
        assert!(
            state.active_sessions.contains("Projects:foo"),
            "session must stay alive"
        );
        assert!(
            state.reconcile_names().is_empty(),
            "a detached name must be fixed (hands-off)"
        );

        // gd again: nothing to detach, just a hint.
        handle_event(&mut state, &Event::Key(KeyPress::ch('g'))).unwrap();
        let (_, actions) = handle_event(&mut state, &Event::Key(KeyPress::ch('d'))).unwrap();
        assert!(actions.is_empty());
        assert!(state.hint.as_deref().is_some_and(|h| h.contains("no path")));
    }

    #[test]
    fn attach_records_the_picked_path_and_keeps_the_name() {
        // ga on a session opens the picker in attach mode; Enter on a
        // directory records the association (memory + persisted) without
        // renaming or switching anywhere.
        let mut state = AppState::new(
            vec![Project::new(
                "~/Projects/demo".to_string(),
                "demo".to_string(),
            )],
            Theme::default(),
        );
        state.screen = Screen::Sessions;
        state.active_sessions.insert("cur".to_string());
        state.active_sessions.insert("orphan".to_string());
        state.current_session = Some("cur".to_string());
        state.apply_search_filter();

        handle_event(&mut state, &Event::Key(KeyPress::key(KeyCode::Esc))).unwrap();
        assert_eq!(
            state.selected_project().map(|p| p.name.as_str()),
            Some("orphan")
        );
        handle_event(&mut state, &Event::Key(KeyPress::ch('g'))).unwrap();
        let (render, _) = handle_event(&mut state, &Event::Key(KeyPress::ch('a'))).unwrap();
        assert!(render);
        assert_eq!(state.screen, Screen::Picker);
        assert_eq!(state.attach_session.as_deref(), Some("orphan"));

        // Enter on the (only) directory row commits the attachment.
        let (_, actions) =
            handle_event(&mut state, &Event::Key(KeyPress::key(KeyCode::Enter))).unwrap();
        assert!(actions.iter().any(|a| matches!(
            a,
            Action::PostToWorker(WorkerMessage::RecordSession { name, project_path, .. })
                if name == "orphan" && project_path == "~/Projects/demo"
        )));
        assert!(
            !actions.iter().any(|a| matches!(
                a,
                Action::SwitchSession { .. } | Action::CreateSession { .. }
            )),
            "attach must not switch or create: {actions:?}"
        );
        assert_eq!(state.screen, Screen::Sessions);
        assert!(state.attach_session.is_none());
        assert_eq!(
            state.session_paths.get("orphan").map(String::as_str),
            Some("~/Projects/demo")
        );
        // The name is untouched.
        assert!(state.active_sessions.contains("orphan"));
    }

    #[test]
    fn attach_mode_esc_cancels_back_to_sessions() {
        let mut state = AppState::new(
            vec![Project::new(
                "~/Projects/demo".to_string(),
                "demo".to_string(),
            )],
            Theme::default(),
        );
        state.screen = Screen::Sessions;
        state.active_sessions.insert("orphan".to_string());
        state.apply_search_filter();

        handle_event(&mut state, &Event::Key(KeyPress::key(KeyCode::Esc))).unwrap();
        handle_event(&mut state, &Event::Key(KeyPress::ch('g'))).unwrap();
        handle_event(&mut state, &Event::Key(KeyPress::ch('a'))).unwrap();
        assert_eq!(state.attach_session.as_deref(), Some("orphan"));

        // Attach picker opens in insert; Esc -> normal, Esc -> abandon.
        handle_event(&mut state, &Event::Key(KeyPress::key(KeyCode::Esc))).unwrap();
        let (_, actions) =
            handle_event(&mut state, &Event::Key(KeyPress::key(KeyCode::Esc))).unwrap();
        assert!(actions.is_empty());
        assert_eq!(state.screen, Screen::Sessions);
        assert!(state.attach_session.is_none());
        assert!(state.session_paths.get("orphan").is_none());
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
                sessions: vec![("av".to_string(), "~/a/robocup/av".to_string())],
                last_session: Some("av".to_string()),
                rename_tombstones: vec![],
            }),
        )
        .unwrap();
        assert_eq!(
            state.session_paths.get("av").map(String::as_str),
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
            state.session_paths.get("av").map(String::as_str),
            Some("~/a/robocup/av"),
            "incomplete update wrongly dropped a loaded path"
        );

        // Full update arrives; path still present.
        let mut full = HashSet::new();
        full.insert("main".to_string());
        full.insert("av".to_string());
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
            state.session_paths.get("av").map(String::as_str),
            Some("~/a/robocup/av")
        );
    }

    #[test]
    fn partial_update_never_removes_sessions_or_triggers_bare_rename() {
        // Regression (the AMRL/robocup revert): a partial subscription update
        // carrying only the current session must not gut `active_sessions` --
        // otherwise the reconciler would lose sight of the basename twin,
        // compute the bare basename as minimal, and de-escalate the current
        // session's name backwards over the unseen twin.
        let mut state = empty_state();
        for (name, path) in [
            (
                "robocup-mj:austinvilla-system",
                "~/P/robocup-mj/austinvilla-system",
            ),
            ("AMRL:austinvilla-system", "~/P/AMRL/austinvilla-system"),
        ] {
            state.active_sessions.insert(name.to_string());
            state
                .session_paths
                .insert(name.to_string(), path.to_string());
        }
        state.current_session = Some("AMRL:austinvilla-system".to_string());
        state.apply_search_filter();
        // Fully-informed state is already minimal: nothing to rename.
        assert!(state.reconcile_names().is_empty());

        // Partial update: only the current session (cold peer cache).
        let mut only_current = HashSet::new();
        only_current.insert("AMRL:austinvilla-system".to_string());
        let (_, actions) = handle_event(
            &mut state,
            &Event::SessionUpdate {
                active_sessions: only_current,
                current_session: Some("AMRL:austinvilla-system".to_string()),
                authoritative: false,
            },
        )
        .unwrap();

        // The twin is still known and no rename was issued off the partial view.
        assert!(state
            .active_sessions
            .contains("robocup-mj:austinvilla-system"));
        assert!(
            actions.is_empty(),
            "partial update must not trigger renames: {actions:?}"
        );

        // An authoritative snapshot removes the dead twin -- and now the
        // eager de-escalation legitimately shrinks the survivor's name.
        let mut full = HashSet::new();
        full.insert("AMRL:austinvilla-system".to_string());
        let (_, actions) = handle_event(
            &mut state,
            &Event::SessionUpdate {
                active_sessions: full,
                current_session: Some("AMRL:austinvilla-system".to_string()),
                authoritative: true,
            },
        )
        .unwrap();
        assert!(!state
            .active_sessions
            .contains("robocup-mj:austinvilla-system"));
        assert!(
            actions.iter().any(|a| matches!(
                a,
                Action::RenameCurrentSession { name } if name == "austinvilla-system"
            )),
            "expected eager de-escalation of the survivor, got {actions:?}"
        );
        assert_eq!(state.current_session.as_deref(), Some("austinvilla-system"));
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
    fn rename_other_session_is_eager_via_cli() {
        // A non-current session renames immediately through the Zellij CLI;
        // the row shows the new name right away and persistence waits for the
        // success report.
        let mut state = empty_state();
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
        assert!(state.prompt.is_some());
        state.editor.set_text("fancy");
        let (_, actions) =
            handle_event(&mut state, &Event::Key(KeyPress::key(KeyCode::Enter))).unwrap();

        assert!(actions.iter().any(|a| matches!(
            a,
            Action::RenameSessionCli { old, new, auto: false } if old == "other" && new == "fancy"
        )));
        // Nothing persisted yet -- that waits for the success report.
        assert!(
            !actions.iter().any(|a| matches!(a, Action::PostToWorker(_))),
            "persistence must wait for RenameCompleted: {actions:?}"
        );
        assert!(state.prompt.is_none());
        // The rename applied optimistically: the row already shows the new name.
        assert!(state.active_sessions.contains("fancy"));
        assert!(!state.active_sessions.contains("other"));

        // Success report persists the redirect tombstone.
        let (_, actions) = handle_event(
            &mut state,
            &Event::RenameCompleted {
                old: "other".to_string(),
                new: "fancy".to_string(),
                outcome: RenameOutcome::Applied,
                auto: false,
            },
        )
        .unwrap();
        assert!(actions.iter().any(|a| matches!(
            a,
            Action::PostToWorker(WorkerMessage::RecordRenameTombstone { old, new, .. })
                if old == "other" && new == "fancy"
        )));
    }

    #[test]
    fn refused_auto_rename_flushes_then_retries_until_capped() {
        // A refused de-escalation flushes the target's peer-session cache
        // (the ghost-name leak that caused the refusal) exactly once, keeps
        // being re-issued by the reconciler on subsequent snapshots, and is
        // parked with a hint only when the attempt cap is reached.
        let mut state = empty_state();
        state.active_sessions.insert("Projects:foo".to_string());
        state
            .session_paths
            .insert("Projects:foo".to_string(), "~/Projects/foo".to_string());
        state.apply_search_filter();

        let refusal = Event::RenameCompleted {
            old: "Projects:foo".to_string(),
            new: "foo".to_string(),
            outcome: RenameOutcome::Refused,
            auto: true,
        };

        for attempt in 1..=MAX_RENAME_ATTEMPTS {
            // The reconciler (re-)issues the CLI de-escalation.
            let actions = reconcile_actions(&mut state);
            assert!(
                actions.iter().any(|a| matches!(
                    a,
                    Action::RenameSessionCli { old, new, auto: true }
                        if old == "Projects:foo" && new == "foo"
                )),
                "attempt {attempt}: expected a CLI de-escalation: {actions:?}"
            );

            let (_, actions) = handle_event(&mut state, &refusal).unwrap();
            let flushed = actions.iter().any(|a| {
                matches!(
                    a,
                    Action::FlushSessionCache { session } if session == "Projects:foo"
                )
            });
            assert_eq!(
                flushed,
                attempt == 1,
                "cache flush must fire exactly once, on the first refusal"
            );
            // Refusal reverts the optimistic rename.
            assert!(state.active_sessions.contains("Projects:foo"));
        }

        // Cap reached: parked, and the stuck name is surfaced.
        assert!(
            state.reconcile_names().is_empty(),
            "capped rename was re-issued"
        );
        assert!(state.hint.is_some());

        // The native path (current session) is never parked.
        state.current_session = Some("Projects:foo".to_string());
        let ops = state.reconcile_names();
        assert_eq!(ops.len(), 1, "native de-escalation must not be parked");
        assert!(ops[0].is_current);
    }

    #[test]
    fn refused_manual_rename_is_requeued_and_success_clears_the_count() {
        // A refused gr rename can't be regenerated by the reconciler, so it
        // is queued and re-issued on the next authoritative snapshot; the
        // eventual success clears its failure count.
        let mut state = empty_state();
        state.active_sessions.insert("cur".to_string());
        state.active_sessions.insert("other".to_string());
        state.current_session = Some("cur".to_string());
        state.apply_search_filter();

        state.apply_rename("other", "fancy");
        let (_, actions) = handle_event(
            &mut state,
            &Event::RenameCompleted {
                old: "other".to_string(),
                new: "fancy".to_string(),
                outcome: RenameOutcome::Refused,
                auto: false,
            },
        )
        .unwrap();
        assert!(actions
            .iter()
            .any(|a| matches!(a, Action::FlushSessionCache { session } if session == "other")));
        // No hint yet -- the retry machinery gets its chance first.
        assert!(state.hint.is_none());

        // The next authoritative snapshot re-issues the manual rename.
        let (_, actions) = handle_event(
            &mut state,
            &Event::SessionUpdate {
                active_sessions: HashSet::from(["cur".to_string(), "other".to_string()]),
                current_session: Some("cur".to_string()),
                authoritative: true,
            },
        )
        .unwrap();
        assert!(
            actions.iter().any(|a| matches!(
                a,
                Action::RenameSessionCli { old, new, auto: false }
                    if old == "other" && new == "fancy"
            )),
            "queued manual rename must be re-issued: {actions:?}"
        );
        assert!(state.pending_manual_renames.is_empty());

        // This time it lands: the failure count is cleared.
        handle_event(
            &mut state,
            &Event::RenameCompleted {
                old: "other".to_string(),
                new: "fancy".to_string(),
                outcome: RenameOutcome::Applied,
                auto: false,
            },
        )
        .unwrap();
        assert_eq!(state.rename_attempts("other", "fancy"), 0);
    }

    #[test]
    fn cycled_tombstones_never_hide_a_live_session() {
        // The kill-and-readd sequence: an escalation (av -> robocup-mj:av)
        // followed by the kill's de-escalation (robocup-mj:av -> av) leaves
        // fresh tombstones in BOTH directions. A fresh instance loading them
        // (oldest-first) must keep the live bare survivor visible. Resolving
        // the cycle the wrong way maps it to a phantom qualified row -- and
        // the reconciler then tries to de-escalate the current twin onto the
        // live session it can no longer see.
        let mut state = empty_state();
        handle_event(
            &mut state,
            &Event::WorkerResponse(WorkerResponse::SessionsLoaded {
                sessions: vec![
                    (
                        "austinvilla-system".to_string(),
                        "~/P/robocup-mj/austinvilla-system".to_string(),
                    ),
                    (
                        "AMRL:austinvilla-system".to_string(),
                        "~/P/AMRL/austinvilla-system".to_string(),
                    ),
                ],
                last_session: Some("main".to_string()),
                rename_tombstones: vec![
                    (
                        "austinvilla-system".to_string(),
                        "robocup-mj:austinvilla-system".to_string(),
                    ),
                    (
                        "robocup-mj:austinvilla-system".to_string(),
                        "austinvilla-system".to_string(),
                    ),
                ],
            }),
        )
        .unwrap();

        let (_, actions) = handle_event(
            &mut state,
            &Event::SessionUpdate {
                active_sessions: HashSet::from([
                    "main".to_string(),
                    "austinvilla-system".to_string(),
                    "AMRL:austinvilla-system".to_string(),
                ]),
                current_session: Some("AMRL:austinvilla-system".to_string()),
                authoritative: true,
            },
        )
        .unwrap();

        // The live bare survivor was seen under its real name, so convergence
        // escalates IT (a CLI rename, already applied optimistically by the
        // time handle_event returns). Resolving the cycle the wrong way
        // instead hides the survivor and de-escalates the *current* session
        // onto it -- a native rename Zellij would not validate.
        assert!(
            actions.iter().any(|a| matches!(
                a,
                Action::RenameSessionCli { old, new, .. }
                    if old == "austinvilla-system" && new == "robocup-mj:austinvilla-system"
            )),
            "expected escalation of the bare survivor, got {actions:?}"
        );
        assert!(
            !actions
                .iter()
                .any(|a| matches!(a, Action::RenameCurrentSession { .. })),
            "current session must not be renamed onto the live survivor: {actions:?}"
        );
        // The optimistic escalation re-keyed the survivor's path record.
        assert_eq!(
            state
                .session_paths
                .get("robocup-mj:austinvilla-system")
                .map(String::as_str),
            Some("~/P/robocup-mj/austinvilla-system")
        );
    }

    #[test]
    fn tombstones_replay_only_on_first_sessions_load() {
        // The worker's async SessionsLoaded repeats the startup snapshot
        // read; replaying its (by then stale) tombstones over redirects
        // created live since would flip one backwards.
        let mut state = empty_state();
        let loaded = |tombs: Vec<(String, String)>| {
            Event::WorkerResponse(WorkerResponse::SessionsLoaded {
                sessions: vec![],
                last_session: None,
                rename_tombstones: tombs,
            })
        };

        handle_event(
            &mut state,
            &loaded(vec![("a".to_string(), "b".to_string())]),
        )
        .unwrap();
        assert_eq!(state.renamed.get("a").map(String::as_str), Some("b"));

        // A live rename supersedes the tombstone (path compression)...
        state.apply_rename("b", "c");
        assert_eq!(state.renamed.get("a").map(String::as_str), Some("c"));

        // ...and the repeated load must not resurrect the stale direction.
        handle_event(
            &mut state,
            &loaded(vec![("a".to_string(), "b".to_string())]),
        )
        .unwrap();
        assert_eq!(state.renamed.get("a").map(String::as_str), Some("c"));
    }

    #[test]
    fn rename_source_gone_keeps_optimistic_state() {
        // "Session not found" is not a name conflict: the session was
        // renamed or killed before the CLI ran. Reverting would mis-key the
        // records, and counting it as a refusal would flush/park for
        // nothing -- the next authoritative snapshot settles reality.
        let mut state = empty_state();
        state.active_sessions.insert("cur".to_string());
        state.active_sessions.insert("other".to_string());
        state.current_session = Some("cur".to_string());
        state.apply_search_filter();
        state.apply_rename("other", "fancy");

        let (_, actions) = handle_event(
            &mut state,
            &Event::RenameCompleted {
                old: "other".to_string(),
                new: "fancy".to_string(),
                outcome: RenameOutcome::SourceGone,
                auto: false,
            },
        )
        .unwrap();

        assert!(actions.is_empty(), "unexpected actions: {actions:?}");
        assert!(state.active_sessions.contains("fancy"));
        assert!(!state.active_sessions.contains("other"));
        assert!(state.pending_manual_renames.is_empty());
        assert_eq!(state.rename_attempts("other", "fancy"), 0);
        assert!(state.hint.is_none());
    }

    #[test]
    fn failed_cli_rename_reverts_optimistic_state() {
        let mut state = empty_state();
        state.active_sessions.insert("cur".to_string());
        state.active_sessions.insert("other".to_string());
        state.current_session = Some("cur".to_string());
        state.apply_search_filter();
        state.apply_rename("other", "fancy");
        assert!(state.active_sessions.contains("fancy"));

        let (render, actions) = handle_event(
            &mut state,
            &Event::RenameCompleted {
                old: "other".to_string(),
                new: "fancy".to_string(),
                outcome: RenameOutcome::Refused,
                auto: false,
            },
        )
        .unwrap();
        assert!(render);
        // First refusal: flush the target's peer cache and queue a retry
        // instead of hinting.
        assert!(actions
            .iter()
            .any(|a| matches!(a, Action::FlushSessionCache { session } if session == "other")));
        assert!(state.active_sessions.contains("other"));
        assert!(!state.active_sessions.contains("fancy"));
        assert!(state.hint.is_none());
        assert_eq!(state.pending_manual_renames.len(), 1);
    }

    #[test]
    fn rename_current_session_is_native_and_persists_immediately() {
        let mut state = empty_state();
        state.active_sessions.insert("cur".to_string());
        state
            .session_paths
            .insert("cur".to_string(), "~/p/cur".to_string());
        state.current_session = Some("cur".to_string());
        state.apply_search_filter();

        handle_event(&mut state, &Event::Key(KeyPress::key(KeyCode::Esc))).unwrap();
        state.move_selection_up(); // onto the pinned current row
        handle_event(&mut state, &Event::Key(KeyPress::ch('g'))).unwrap();
        handle_event(&mut state, &Event::Key(KeyPress::ch('r'))).unwrap();
        assert!(state.prompt.as_ref().is_some_and(|p| matches!(
            &p.kind,
            PromptKind::Rename(target) if target.is_current
        )));
        state.editor.set_text("My/Thing");
        let (_, actions) =
            handle_event(&mut state, &Event::Key(KeyPress::key(KeyCode::Enter))).unwrap();

        // Typed `/` normalizes to `:`; native rename + immediate persistence
        // (tombstone, dropped old record, re-keyed path record).
        assert!(actions.iter().any(|a| matches!(
            a,
            Action::RenameCurrentSession { name } if name == "My:Thing"
        )));
        assert!(actions.iter().any(|a| matches!(
            a,
            Action::PostToWorker(WorkerMessage::RecordRenameTombstone { old, new, .. })
                if old == "cur" && new == "My:Thing"
        )));
        assert!(actions.iter().any(|a| matches!(
            a,
            Action::PostToWorker(WorkerMessage::RecordSession { name, project_path, .. })
                if name == "My:Thing" && project_path == "~/p/cur"
        )));
        assert_eq!(state.current_session.as_deref(), Some("My:Thing"));
        // The plugin stays open (no CloseFocus).
        assert!(!actions.iter().any(|a| matches!(a, Action::CloseFocus)));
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
