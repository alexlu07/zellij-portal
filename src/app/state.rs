//! Application state management and view model computation.
//!
//! This module defines [`AppState`], the central state container for the plugin,
//! along with methods for filtering, selection management, and UI view model
//! generation. It serves as the single source of truth for all transient UI state.
//!
//! # Architecture
//!
//! `AppState` separates core data (projects, active sessions) from derived state
//! (filtered projects, selected index) to maintain consistency and simplify
//! state transitions. View models are computed on-demand from state snapshots.
//!
//! The search query is owned by a [`LineEditor`](crate::app::editor::LineEditor),
//! a persistent vim-style single-line editor that is always focused (the
//! telescope model). The result list is filtered against the editor's text and
//! the current [`Screen`].
//!
//! # State Components
//!
//! - **Projects**: Master list of all known projects from storage
//! - **Filtered Projects**: Subset after applying screen and search filters
//! - **Selection**: Current cursor position within filtered results
//! - **Editor**: The persistent search-bar line editor (text + vim mode)
//! - **Screen**: Sessions switcher vs. directory picker
//! - **Active Sessions**: Set of currently running Zellij session names

use super::editor::{EditorMode, LineEditor};
use super::modes::Screen;
use crate::domain::{minimal_unique_suffix, to_real_session_name, Project};
use crate::ui::theme::Theme;
use fuzzy_matcher::skim::SkimMatcherV2;
use std::collections::{HashMap, HashSet};

/// Central application state container.
///
/// Holds all transient UI state including project lists, filters, selection,
/// the search-bar editor, and screen. Mutated by the event handler in response
/// to user input and system events. View models are computed on-demand.
#[derive(Debug, Clone)]
#[allow(clippy::struct_excessive_bools)] // independent feature/readiness flags
pub struct AppState {
    /// Master list of all projects loaded from storage.
    ///
    /// Sorted by frecency score (most recent/frequent first). Updated when
    /// worker responses arrive with new or reordered projects.
    pub projects: Vec<Project>,

    /// Projects matching the current screen and search query.
    ///
    /// Recomputed by `apply_search_filter()` after state changes. Used for
    /// rendering and selection bounds checking.
    pub filtered_projects: Vec<Project>,

    /// Zero-based index of selected project within `filtered_projects`.
    pub selected_index: usize,

    /// The row the cursor *defaults* to (on reset / re-filter).
    ///
    /// On the Sessions screen the current session is pinned at index 0 and
    /// marked. It is reachable by the cursor (so `gr`/`K` can target it) but the
    /// cursor doesn't *start* on it -- there's no reason to switch to the session
    /// you're already in -- so `selectable_start` is `1` when the current session
    /// is present and `0` otherwise. On the Picker screen it's always `0`.
    /// Navigation itself cycles the full `[0, len)` range.
    pub selectable_start: usize,

    /// The persistent search-bar line editor (query text + vim mode).
    pub editor: LineEditor,

    /// Which screen is currently showing (sessions switcher vs. picker).
    pub screen: Screen,

    /// Color scheme for UI rendering.
    pub theme: Theme,

    /// Set of currently active Zellij session names.
    pub active_sessions: HashSet<String>,

    /// Map from a session name we ourselves opened (or switched to) to the
    /// project path it was opened against.
    ///
    /// Lets the Sessions view disambiguate projects that share a basename:
    /// only the project at the recorded path is shown as "active" for that
    /// session name. Falls back to a name-only match for sessions whose
    /// origin we don't know.
    pub session_paths: HashMap<String, String>,

    /// Name of the current Zellij session.
    pub current_session: Option<String>,

    /// Name of the session the user most recently switched *away* from.
    ///
    /// Loaded from storage on open and surfaced as the first selectable row on
    /// the Sessions screen when the search bar is empty (the common "toggle
    /// back" is then a single `Enter`).
    pub last_session: Option<String>,

    /// Persistent custom session names, set by `gr`: identity key -> chosen
    /// display label (slash form). The key is [`identity_key`](Self::identity_key)
    /// -- the session's backing directory when known, else its current name
    /// (the best identity a path-less orphan has).
    ///
    /// Zellij can only rename the *current* session, so custom names converge
    /// lazily: [`desired_rename`](Self::desired_rename) compares each session's
    /// real name against its custom name and the runtime applies the rename
    /// once that session is current. Entries are loaded from storage on open
    /// and persisted via the worker, so custom names survive reopens and keep
    /// suppressing duplicate auto-disambiguation.
    pub pending_renames: HashMap<String, String>,

    /// Old session names recently renamed away (fresh rename tombstones).
    ///
    /// Zellij's peer-session cache keeps reporting a renamed session under its
    /// old name as a live peer for a few seconds -- in `get_session_list`
    /// snapshots and subscription updates alike -- which would render a
    /// phantom row for a session that no longer exists. Rows under these names
    /// are suppressed until the cache converges. Populated by
    /// [`apply_current_rename`](Self::apply_current_rename) and from storage
    /// (tombstones expire there, so a fresh instance only inherits recent
    /// ones).
    pub renamed_away: HashSet<String>,

    /// Active inline rename prompt, if any.
    ///
    /// When `Some`, the search bar is repurposed as a rename input pre-filled
    /// with the target's display label; keystrokes edit the name rather than the
    /// search query, and `Enter` commits (see the handler).
    pub rename_prompt: Option<RenameTarget>,

    /// Master switch: whether zessionizer may perform the lazy-rename hack at all
    /// (renaming sessions on open via Zellij's current-session-only API). Gates
    /// queued custom renames and duplicate auto-disambiguation. Sourced from
    /// `Config::lazy_rename` (default on).
    pub lazy_rename: bool,

    /// Whether the current session is auto-renamed to its path-disambiguated
    /// name on open. Requires [`lazy_rename`](Self::lazy_rename). Sourced from
    /// `Config::rename_duplicates` (default off).
    pub rename_duplicates: bool,

    /// Transient one-line notice shown under the search bar (e.g. why a rename
    /// was rejected). Cleared on the next screen transition.
    pub hint: Option<String>,

    /// Whether the `?` keybinding-reference overlay is open. While set, the
    /// overlay replaces the whole UI and the next keypress (whatever it is)
    /// closes it without reaching the editor.
    pub help_open: bool,

    /// Whether the first `ProjectsLoaded` worker response has arrived. Until both
    /// this and [`sessions_loaded`](Self::sessions_loaded) are set, the list is
    /// rendered as "loading" so the user never sees the pre-frecency, pre-path
    /// snapshot order flash and re-sort on open.
    pub projects_loaded: bool,

    /// Whether the first `SessionsLoaded` worker response has arrived. See
    /// [`projects_loaded`](Self::projects_loaded).
    pub sessions_loaded: bool,
}

/// The session targeted by an in-progress inline rename (`gr`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenameTarget {
    /// The target's current real session name (identity for the rename).
    pub name: String,
    /// The directory the target was opened against (empty for orphans).
    pub path: String,
    /// Whether the target is the current session (immediate vs. deferred rename).
    pub is_current: bool,
}

/// A rename of the current session that the runtime should apply now (via
/// Zellij's `rename_session`), produced by [`AppState::pending_current_rename`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LazyRename {
    /// The current real session name being renamed.
    pub old: String,
    /// The new (slash-free) real session name.
    pub new: String,
    /// The directory backing the session (for persistence).
    pub path: String,
}

impl AppState {
    /// Creates a new application state with initial projects and theme.
    ///
    /// Starts on the Sessions screen with an empty search-bar editor in insert
    /// mode.
    #[must_use]
    pub fn new(projects: Vec<Project>, theme: Theme) -> Self {
        Self {
            projects,
            filtered_projects: vec![],
            selected_index: 0,
            selectable_start: 0,
            editor: LineEditor::new(),
            screen: Screen::Sessions,
            theme,
            active_sessions: HashSet::new(),
            session_paths: HashMap::new(),
            current_session: None,
            last_session: None,
            pending_renames: HashMap::new(),
            renamed_away: HashSet::new(),
            rename_prompt: None,
            lazy_rename: false,
            rename_duplicates: false,
            hint: None,
            help_open: false,
            projects_loaded: false,
            sessions_loaded: false,
        }
    }

    /// Whether the initial data load (projects + sessions) is still pending, so
    /// the UI should show a brief "loading" frame instead of the unsorted
    /// snapshot.
    #[must_use]
    pub const fn is_loading(&self) -> bool {
        !(self.projects_loaded && self.sessions_loaded)
    }

    /// Stable identity of a session/row: the backing directory when known
    /// (survives a rename), else the session name. Used both as the
    /// [`pending_renames`](Self::pending_renames) key and for preserving the
    /// selection across re-filters.
    const fn identity_key<'a>(name: &'a str, path: &'a str) -> &'a str {
        if path.is_empty() {
            name
        } else {
            path
        }
    }

    /// [`identity_key`](Self::identity_key) of a result row.
    fn row_key(project: &Project) -> &str {
        Self::identity_key(&project.name, &project.path)
    }

    /// Moves selection cursor down by one position, wrapping to the top of the
    /// list (including the pinned current session) at the end.
    ///
    /// No-op on an empty list.
    pub fn move_selection_down(&mut self) {
        let len = self.filtered_projects.len();
        if len == 0 {
            return;
        }
        self.selected_index = if self.selected_index >= len - 1 {
            0
        } else {
            self.selected_index + 1
        };
    }

    /// Moves selection cursor up by one position, wrapping to the bottom at the
    /// top of the list (the pinned current session is reachable this way).
    ///
    /// No-op on an empty list.
    pub fn move_selection_up(&mut self) {
        let len = self.filtered_projects.len();
        if len == 0 {
            return;
        }
        self.selected_index = if self.selected_index == 0 {
            len - 1
        } else {
            self.selected_index - 1
        };
    }

    /// Returns a reference to the currently selected project, if any.
    #[must_use]
    pub fn selected_project(&self) -> Option<&Project> {
        self.filtered_projects.get(self.selected_index)
    }

    /// The current search query text (owned by the editor).
    #[must_use]
    pub fn query(&self) -> String {
        self.editor.text()
    }

    /// Combined fuzzy score of `target` over every search token.
    ///
    /// Returns `None` if any token fails to match `target` (the row is then
    /// excluded). The score sums the per-token skim scores, so longer/closer
    /// matches rank higher.
    fn fuzzy_score(target: &str, tokens: &[String], matcher: &SkimMatcherV2) -> Option<i64> {
        use fuzzy_matcher::FuzzyMatcher;

        let lower = target.to_lowercase();
        let mut total = 0i64;
        for token in tokens {
            total = total.saturating_add(matcher.fuzzy_match(&lower, token)?);
        }
        Some(total)
    }

    /// The final path component (directory basename) of `path`.
    fn basename(path: &str) -> &str {
        path.trim_end_matches('/')
            .rsplit('/')
            .next()
            .filter(|s| !s.is_empty())
            .unwrap_or(path)
    }

    /// Ranking score for a picker directory against the query.
    ///
    /// Matches against the full path (so a parent name like `Desktop` filters),
    /// but rewards matches that land on the basename and penalises deeper paths,
    /// so e.g. `~/Desktop/Projects` outranks `~/Desktop/Projects/foo` for the
    /// query `Projects`. Returns `None` when the path doesn't match at all.
    fn directory_score(path: &str, tokens: &[String], matcher: &SkimMatcherV2) -> Option<i64> {
        const BASENAME_WEIGHT: i64 = 4;
        const DEPTH_PENALTY: i64 = 8;

        let path_score = Self::fuzzy_score(path, tokens, matcher)?;
        let base_bonus = Self::fuzzy_score(Self::basename(path), tokens, matcher).unwrap_or(0);
        let depth = i64::try_from(path.bytes().filter(|b| *b == b'/').count()).unwrap_or(0);
        Some(path_score + base_bonus * BASENAME_WEIGHT - depth * DEPTH_PENALTY)
    }

    /// Single source of truth for a session's **display label**: a custom name
    /// (set via `gr`) if one exists for its path, else the path-disambiguated
    /// minimal suffix, else the raw session name (orphans).
    ///
    /// `known_paths` is the set of directories backing the *currently active*
    /// sessions; the suffix climbs the tree only as far as needed to stay unique
    /// within that set.
    fn display_label(&self, name: &str, path: &str, known_paths: &[&str]) -> String {
        if let Some(label) = self.pending_renames.get(Self::identity_key(name, path)) {
            return label.clone();
        }
        if path.is_empty() {
            return name.to_string();
        }
        let suffix = minimal_unique_suffix(path, known_paths);
        if suffix.is_empty() {
            name.to_string()
        } else {
            suffix
        }
    }

    /// Single source of truth for a session's **lazy rename target**: the
    /// slash-free real name it should converge to, or `None` if no rename is
    /// warranted or enabled.
    ///
    /// Shared by [`pending_current_rename`](Self::pending_current_rename) (which
    /// applies it when the session is current) and the pending `~` indicator
    /// (which previews it for any session). A custom name always wins and
    /// suppresses duplicate auto-disambiguation; otherwise dedup applies only
    /// when [`rename_duplicates`](Self::rename_duplicates) is on. The target is
    /// returned only when it differs from `name`, is non-empty, and doesn't
    /// collide with another live session.
    fn desired_rename(&self, name: &str, path: &str, known_paths: &[&str]) -> Option<String> {
        if !self.lazy_rename {
            return None;
        }
        let desired = if let Some(label) = self.pending_renames.get(Self::identity_key(name, path))
        {
            to_real_session_name(label.trim())
        } else if !path.is_empty() && self.rename_duplicates {
            to_real_session_name(&minimal_unique_suffix(path, known_paths))
        } else {
            return None;
        };
        self.rename_is_applicable(&desired, name).then_some(desired)
    }

    /// The directories backing the currently active sessions, for suffix
    /// disambiguation.
    fn active_session_paths(&self) -> Vec<&str> {
        self.active_sessions
            .iter()
            .filter_map(|n| self.session_paths.get(n).map(String::as_str))
            .filter(|p| !p.is_empty())
            .collect()
    }

    /// Builds the Sessions-screen row list from the live Zellij sessions.
    ///
    /// Sessions are first-class here: every active session is listed (including
    /// orphans started outside zessionizer), independent of which directories
    /// were discovered. Each row keeps the real session name in `name` (for
    /// switch/kill) and carries a path-disambiguated `display_name` for
    /// rendering and searching. The current session is pinned at the front and
    /// reported as non-selectable via the returned `selectable_start`.
    ///
    /// Ordering of the remaining rows: when the query is empty the
    /// most-recently-switched-away-from session comes first, then frecency of the
    /// associated directory, then label. When searching, rows are ordered by
    /// match score.
    fn filter_sessions(
        &self,
        tokens: &[String],
        matcher: Option<&SkimMatcherV2>,
    ) -> (Vec<Project>, usize) {
        // Frecency rank by path: projects come pre-sorted, so list position is
        // the rank (lower = more frecent). Unknown paths sort last.
        let rank = |path: &str| -> usize {
            self.projects
                .iter()
                .position(|p| p.path == path)
                .unwrap_or(usize::MAX)
        };

        let known_paths = self.active_session_paths();
        let current = self.current_session.as_ref();
        let mut current_rows: Vec<Project> = Vec::new();
        let mut scored: Vec<(Project, i64)> = Vec::new();

        for name in &self.active_sessions {
            let is_current = current == Some(name);
            // A non-current session under a freshly renamed-away name is a
            // Zellij peer-cache phantom (the rename hasn't propagated yet);
            // don't list a row for a session that no longer exists.
            if !is_current && self.renamed_away.contains(name) {
                continue;
            }
            let path = self.session_paths.get(name).cloned().unwrap_or_default();
            let display = self.display_label(name, &path, &known_paths);

            // The current session is always pinned (it never gets filtered out),
            // so the user can always reach it for `gr`/`K`. Other rows are scored
            // against the *displayed* label and dropped on no match.
            let score = if is_current {
                0
            } else {
                match matcher {
                    Some(m) => match Self::fuzzy_score(&display, tokens, m) {
                        Some(s) => s,
                        None => continue,
                    },
                    None => 0,
                }
            };

            // Orphans can carry a custom label too (name-keyed pending rename),
            // so the display label is set unconditionally.
            let mut row = Project::new(path, name.clone());
            row.display_name = Some(display);

            if is_current {
                current_rows.push(row);
            } else {
                scored.push((row, score));
            }
        }

        let other_rows = if matcher.is_some() {
            scored.sort_by(|a, b| {
                b.1.cmp(&a.1)
                    .then_with(|| rank(&a.0.path).cmp(&rank(&b.0.path)))
                    .then_with(|| a.0.label().to_lowercase().cmp(&b.0.label().to_lowercase()))
            });
            scored.into_iter().map(|(p, _)| p).collect::<Vec<_>>()
        } else {
            let last = self.last_session.as_deref();
            let mut rows: Vec<Project> = scored.into_iter().map(|(p, _)| p).collect();
            rows.sort_by(|a, b| {
                // 0 sorts before 1: the last session floats to the top.
                let ak = usize::from(last != Some(a.name.as_str()));
                let bk = usize::from(last != Some(b.name.as_str()));
                ak.cmp(&bk)
                    .then_with(|| rank(&a.path).cmp(&rank(&b.path)))
                    .then_with(|| a.label().to_lowercase().cmp(&b.label().to_lowercase()))
            });
            rows
        };

        // The pinned current session (if any matched) occupies index 0 and is
        // not selectable.
        let selectable_start = current_rows.len();
        current_rows.extend(other_rows);
        (current_rows, selectable_start)
    }

    /// Builds the Picker-screen row list from all discovered directories.
    ///
    /// Every directory is a valid create-session target (fzf-`Ctrl-T` style),
    /// listed by full path and searched by path. The list is independent of
    /// which sessions exist, so a directory whose basename collides with a live
    /// session still appears and can be turned into a (uniquely named) session.
    ///
    /// With an empty query the frecency order is kept; while searching, rows are
    /// ranked by [`directory_score`](Self::directory_score) so the shallowest,
    /// most basename-relevant match wins.
    fn filter_directories(
        &self,
        tokens: &[String],
        matcher: Option<&SkimMatcherV2>,
    ) -> Vec<Project> {
        let Some(m) = matcher else {
            return self.projects.clone();
        };

        let mut scored: Vec<(Project, i64)> = self
            .projects
            .iter()
            .filter_map(|project| {
                Self::directory_score(&project.path, tokens, m).map(|s| (project.clone(), s))
            })
            .collect();

        // Stable sort by score desc keeps the pre-sorted frecency order as the
        // tiebreaker for equal scores.
        scored.sort_by_key(|(_, score)| std::cmp::Reverse(*score));
        scored.into_iter().map(|(p, _)| p).collect()
    }

    /// Recomputes `filtered_projects` and `selectable_start` for the current
    /// screen and query, then clamps the selection into the selectable range.
    pub fn apply_search_filter(&mut self) {
        let query = self.editor.text();

        let _span = tracing::debug_span!("apply_search_filter",
            total_projects = self.projects.len(),
            query_len = query.len(),
            screen = ?self.screen
        )
        .entered();

        let tokens: Vec<String> = if query.is_empty() {
            vec![]
        } else {
            query.split_whitespace().map(str::to_lowercase).collect()
        };

        let matcher = if tokens.is_empty() {
            None
        } else {
            Some(SkimMatcherV2::default())
        };

        let (filtered, selectable_start) = match self.screen {
            Screen::Sessions => self.filter_sessions(&tokens, matcher.as_ref()),
            Screen::Picker => (self.filter_directories(&tokens, matcher.as_ref()), 0),
        };

        // Preserve the selection by *identity*, not index: when the current
        // session gets pinned above the highlighted row (it can arrive a beat
        // later than the rest on a fresh session), the cursor follows its row
        // down instead of landing on the pinned current session. If the
        // previously selected row is gone (or this is the first population), fall
        // back to the default (first non-current row). Query-change callers run
        // `reset_selection` afterwards for the usual telescope jump-to-top.
        //
        // Only restore when the old list actually had selectable rows, though:
        // on a cold open Zellij's first session update can carry *only* the
        // current session, force-clamping the cursor onto the pinned row -- that
        // position was never chosen and must not be preserved once real rows
        // arrive.
        let prev_key = if self.filtered_projects.len() > self.selectable_start {
            self.selected_project()
                .map(|p| Self::row_key(p).to_string())
        } else {
            None
        };
        self.filtered_projects = filtered;
        self.selectable_start = selectable_start;
        match prev_key.and_then(|key| {
            self.filtered_projects
                .iter()
                .position(|p| Self::row_key(p) == key.as_str())
        }) {
            Some(idx) => self.selected_index = idx,
            None => self.reset_selection(),
        }

        tracing::debug!(
            filtered_count = self.filtered_projects.len(),
            selectable_start = self.selectable_start,
            "search filter applied"
        );
    }

    /// Resets the selection to the default row -- the first non-current row when
    /// a current session is pinned, else the top.
    ///
    /// Called when the query changes (telescope-style: each edit jumps the
    /// highlight back to the best match) and on screen switches.
    pub fn reset_selection(&mut self) {
        self.selected_index = if self.filtered_projects.is_empty() {
            0
        } else {
            self.selectable_start.min(self.filtered_projects.len() - 1)
        };
    }

    /// Resets the transient UI back to a fresh launch: empty search bar in
    /// insert mode, Sessions screen, selection at the top. Leaves warm data
    /// (projects, active sessions) intact.
    ///
    /// Invoked when the plugin becomes visible again, so a hidden-then-shown
    /// instance doesn't reappear mid-edit on the previous query/mode.
    pub fn reset_view(&mut self) {
        self.editor.reset();
        self.screen = Screen::Sessions;
        self.rename_prompt = None;
        self.hint = None;
        self.apply_search_filter();
        self.reset_selection();
    }

    /// Returns the rename the runtime should apply to the **current** session on
    /// open (via Zellij's current-session-only `rename_session`), or `None`.
    ///
    /// Thin wrapper over [`desired_rename`](Self::desired_rename) for the current
    /// session -- the same computation that drives the `~` pending indicator, so
    /// what the list previews is exactly what gets applied.
    #[must_use]
    pub fn pending_current_rename(&self) -> Option<LazyRename> {
        let current = self.current_session.as_ref()?;
        let path = self.session_paths.get(current).cloned().unwrap_or_default();
        let known_paths = self.active_session_paths();
        let new = self.desired_rename(current, &path, &known_paths)?;
        Some(LazyRename {
            old: current.clone(),
            new,
            path,
        })
    }

    /// Whether renaming `current` to `new` is worth doing: non-empty, an actual
    /// change, and not colliding with another live session.
    fn rename_is_applicable(&self, new: &str, current: &str) -> bool {
        !new.is_empty() && new != current && !self.active_sessions.contains(new)
    }

    /// Opens an inline rename prompt for the currently highlighted session,
    /// pre-filled with its display label. Returns whether the prompt opened.
    ///
    /// Renaming a *non-current* session needs the lazy mechanism (Zellij only
    /// renames the current session); with [`lazy_rename`](Self::lazy_rename) off
    /// that's refused with a hint and the prompt doesn't open.
    pub fn begin_rename(&mut self) -> bool {
        let Some(target) = self.selected_project().cloned() else {
            return false;
        };
        let is_current = self.current_session.as_deref() == Some(target.name.as_str());

        if !is_current && !self.lazy_rename {
            self.hint =
                Some("lazy_rename is off — only the current session can be renamed".to_string());
            return false;
        }

        self.editor.set_text(target.label());
        self.rename_prompt = Some(RenameTarget {
            name: target.name.clone(),
            path: target.path.clone(),
            is_current,
        });
        self.hint = None;
        true
    }

    /// Cancels an in-progress rename prompt, returning to a clean Sessions view.
    pub fn cancel_rename(&mut self) {
        self.rename_prompt = None;
        self.hint = None;
        self.editor.reset_normal();
        self.apply_search_filter();
        self.reset_selection();
    }

    /// Applies a rename of `old` -> `new` to all in-memory session references
    /// (path record, active set, current/last markers) and re-filters. Called
    /// after the runtime issues `rename_session`, so the next Zellij
    /// `SessionUpdate` (carrying the new name) doesn't prune the path record.
    ///
    /// The old-keyed records are deliberately *kept*: the host's 1s session
    /// poll can deliver a stale update still carrying the old name after the
    /// rename, and dropping the records would make those frames flash the raw
    /// old name (no path, no custom label). Stale entries are inert (rows are
    /// built from `active_sessions`) and die with the instance.
    pub fn apply_current_rename(&mut self, old: &str, new: &str) {
        if let Some(path) = self.session_paths.get(old).cloned() {
            self.session_paths.insert(new.to_string(), path);
        }
        // An orphan's pending rename is keyed by its name; mirror it under the
        // new name so the row keeps its custom label once the host update
        // carrying the new name lands. (Path-keyed entries need no re-keying.)
        if let Some(label) = self.pending_renames.get(old).cloned() {
            self.pending_renames.insert(new.to_string(), label);
        }
        // Zellij's peer cache will keep reporting the old name as live for a
        // few seconds; tombstone it so no phantom row renders meanwhile.
        self.renamed_away.insert(old.to_string());
        if self.active_sessions.remove(old) {
            self.active_sessions.insert(new.to_string());
        }
        if self.current_session.as_deref() == Some(old) {
            self.current_session = Some(new.to_string());
        }
        if self.last_session.as_deref() == Some(old) {
            self.last_session = Some(new.to_string());
        }
        self.apply_search_filter();
    }

    /// Computes a renderable UI view model from current state and terminal dimensions.
    #[must_use]
    pub fn compute_viewmodel(&self, rows: usize, cols: usize) -> crate::ui::viewmodel::UIViewModel {
        // Hold back the list until projects + sessions have loaded, so the first
        // frame is already frecency/path-sorted rather than the raw snapshot
        // order that would otherwise flash and re-sort.
        if self.is_loading() {
            return crate::ui::viewmodel::UIViewModel {
                display_items: vec![],
                selected_index: 0,
                header: self.compute_header(),
                footer: self.compute_footer(),
                empty_state: Some(crate::ui::viewmodel::EmptyState {
                    message: "Loading…".to_string(),
                    subtitle: String::new(),
                }),
                search_bar: Some(self.compute_search_bar()),
                show_help: self.help_open,
            };
        }

        if self.filtered_projects.is_empty() {
            return crate::ui::viewmodel::UIViewModel {
                display_items: vec![],
                selected_index: 0,
                header: self.compute_header(),
                footer: self.compute_footer(),
                empty_state: None,
                search_bar: Some(self.compute_search_bar()),
                show_help: self.help_open,
            };
        }

        // The pinned current session contributes a separator rule; reserve a
        // row for it so the rule doesn't push content off the bottom.
        let available_rows = Self::calculate_available_rows(rows)
            .saturating_sub(usize::from(self.selectable_start > 0));

        let mut visible_start = self.selected_index.saturating_sub(available_rows / 2);
        let visible_end = (visible_start + available_rows).min(self.filtered_projects.len());

        let actual_count = visible_end - visible_start;
        if actual_count < available_rows && self.filtered_projects.len() >= available_rows {
            visible_start = visible_end.saturating_sub(available_rows);
        }

        let query = self.editor.text();
        let matcher = if query.is_empty() {
            None
        } else {
            Some(SkimMatcherV2::default())
        };

        let display_items: Vec<crate::ui::viewmodel::DisplayItem> = self.filtered_projects
            [visible_start..visible_end]
            .iter()
            .enumerate()
            .map(|(relative_idx, project)| {
                let absolute_idx = visible_start + relative_idx;
                self.compute_display_item(project, absolute_idx, cols, matcher.as_ref(), &query)
            })
            .collect();

        let selected_display_index = self.selected_index.saturating_sub(visible_start);

        crate::ui::viewmodel::UIViewModel {
            display_items,
            selected_index: selected_display_index,
            header: self.compute_header(),
            footer: self.compute_footer(),
            empty_state: None,
            search_bar: Some(self.compute_search_bar()),
            show_help: self.help_open,
        }
    }

    fn compute_display_item(
        &self,
        project: &Project,
        absolute_idx: usize,
        cols: usize,
        matcher: Option<&SkimMatcherV2>,
        query: &str,
    ) -> crate::ui::viewmodel::DisplayItem {
        const NAME_COLUMN_WIDTH: usize = 37;
        const SAFETY_MARGIN: usize = 2;

        let is_selected = absolute_idx == self.selected_index;
        // Only the Sessions screen has a "current session"; on the Picker a
        // directory whose basename happens to equal the current session name
        // must not be marked.
        let is_current_session = matches!(self.screen, Screen::Sessions)
            && self
                .current_session
                .as_ref()
                .is_some_and(|current| current == &project.name);
        let max_path_width =
            cols.saturating_sub(NAME_COLUMN_WIDTH + SAFETY_MARGIN + 2 * crate::ui::helpers::H_PAD);

        // Render the disambiguated label (real name carried separately in
        // `project.name` for identity).
        let label = project.label();
        let name = if label.len() > 35 {
            format!("{}...", &label[..32])
        } else {
            label.to_string()
        };

        let path = Self::format_display_path(&project.path, max_path_width);

        // Highlight the column that's actually being searched, computing ranges
        // against the *displayed* string so they line up with what's rendered.
        let (highlight_ranges, path_highlight_ranges) = match (matcher, self.screen) {
            (Some(m), Screen::Sessions) => {
                (Self::compute_highlight_ranges(&name, m, query), Vec::new())
            }
            (Some(m), Screen::Picker) => {
                (Vec::new(), Self::compute_highlight_ranges(&path, m, query))
            }
            (None, _) => (Vec::new(), Vec::new()),
        };

        // A lazy rename (custom *or* dedup) is queued for this session: its real
        // name doesn't yet match the name it'll converge to. Sessions screen
        // only -- picker rows are directories, not sessions -- and the current
        // session already shows its own marker, so don't double-mark it.
        let is_pending_rename = matches!(self.screen, Screen::Sessions) && !is_current_session && {
            let known = self.active_session_paths();
            self.desired_rename(&project.name, &project.path, &known)
                .is_some()
        };

        // The first non-current row gets a separator rule above it, visually
        // setting the pinned current session apart from the results below.
        let gap_before = self.selectable_start > 0 && absolute_idx == self.selectable_start;

        crate::ui::viewmodel::DisplayItem {
            name,
            path,
            is_selected,
            is_current_session,
            is_pending_rename,
            gap_before,
            highlight_ranges,
            path_highlight_ranges,
        }
    }

    fn compute_highlight_ranges(
        text: &str,
        matcher: &SkimMatcherV2,
        query: &str,
    ) -> Vec<(usize, usize)> {
        use fuzzy_matcher::FuzzyMatcher;

        if let Some((_score, indices)) = matcher.fuzzy_indices(text, query) {
            let mut ranges = Vec::new();
            let mut start = None;
            let mut prev = None;

            for &idx in &indices {
                match (start, prev) {
                    (None, _) => {
                        start = Some(idx);
                        prev = Some(idx);
                    }
                    (Some(_), Some(p)) if idx == p + 1 => {
                        prev = Some(idx);
                    }
                    (Some(s), Some(p)) => {
                        ranges.push((s, p + 1));
                        start = Some(idx);
                        prev = Some(idx);
                    }
                    _ => {}
                }
            }

            if let (Some(s), Some(p)) = (start, prev) {
                ranges.push((s, p + 1));
            }

            ranges
        } else {
            vec![]
        }
    }

    fn compute_header(&self) -> crate::ui::viewmodel::HeaderInfo {
        if let Some(target) = &self.rename_prompt {
            return crate::ui::viewmodel::HeaderInfo {
                title: format!(" Rename {} ", target.name),
            };
        }
        let (view_name, count) = match self.screen {
            Screen::Sessions => ("Sessions", self.filtered_projects.len()),
            Screen::Picker => ("New Session", self.filtered_projects.len()),
        };
        crate::ui::viewmodel::HeaderInfo {
            title: format!(" {view_name} ({count}) "),
        }
    }

    fn compute_footer(&self) -> crate::ui::viewmodel::FooterInfo {
        // Minimal by design: the full reference lives behind `?` (pointed at
        // from every mode; from insert that means Esc first). The rename
        // prompt is the exception -- its keys (and the `/`->`:` normalization)
        // aren't discoverable anywhere else while it's open.
        let base = if self.rename_prompt.is_some() {
            "Enter apply · Esc cancel · / → :"
        } else {
            "? help"
        };

        // Rejection/warning hints always surface, whatever the mode.
        let text = self
            .hint
            .as_ref()
            .map_or_else(|| base.to_string(), |h| format!("{base}   ⚠ {h}"));

        crate::ui::viewmodel::FooterInfo { text }
    }

    fn compute_search_bar(&self) -> crate::ui::viewmodel::SearchBarInfo {
        use crate::ui::viewmodel::ModeBadge;

        crate::ui::viewmodel::SearchBarInfo {
            // The bar doubles as the rename input; relabel it so it's clear the
            // text is a new name, not a filter.
            prefix: if self.rename_prompt.is_some() {
                " Rename: "
            } else {
                " > "
            },
            // The rename prompt gets its own badge (the vim mode matters less
            // than "you are renaming"); otherwise it tracks the editor mode.
            mode: if self.rename_prompt.is_some() {
                ModeBadge::Rename
            } else {
                match self.editor.mode() {
                    EditorMode::Normal => ModeBadge::Normal,
                    EditorMode::Insert => ModeBadge::Insert,
                    EditorMode::Visual => ModeBadge::Visual,
                    EditorMode::Replace => ModeBadge::Replace,
                }
            },
            query: self.editor.text(),
            cursor: self.editor.cursor(),
            block_cursor: self.editor.mode() != EditorMode::Insert,
            selection: self.editor.visual_selection(),
        }
    }

    /// Lines of chrome reserved above/below the result rows. The search bar is
    /// always present (the telescope model), so this is constant.
    const fn calculate_available_rows(total_rows: usize) -> usize {
        // blank + header + border + search bar (3) + border + footer
        // = 8 lines of chrome.
        total_rows.saturating_sub(8)
    }

    fn format_display_path(path: &str, max_width: usize) -> String {
        if path.len() > max_width {
            let keep_chars = max_width.saturating_sub(3);
            format!("...{}", &path[path.len() - keep_chars..])
        } else {
            path.to_string()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sessions_state(active: &[(&str, &str)]) -> AppState {
        // `active` is (session_name, path); empty path means an orphan.
        let mut state = AppState::new(vec![], Theme::default());
        state.screen = Screen::Sessions;
        for (name, path) in active {
            state.active_sessions.insert((*name).to_string());
            if !path.is_empty() {
                state
                    .session_paths
                    .insert((*name).to_string(), (*path).to_string());
            }
        }
        state
    }

    #[test]
    fn directory_ranking_prefers_shallow_basename_match() {
        // Frecency order deliberately buries the exact dir; the score sort must
        // surface it for the query "Projects".
        let projects = vec![
            Project::new("~/Desktop/Projects/mxalign".into(), "mxalign".into()),
            Project::new("~/Desktop/Projects/config".into(), "config".into()),
            Project::new("~/Desktop/Projects".into(), "Projects".into()),
        ];
        let mut state = AppState::new(projects, Theme::default());
        state.screen = Screen::Picker;
        for ch in "Projects".chars() {
            state
                .editor
                .handle_key(crate::app::editor::KeyPress::ch(ch));
        }
        state.apply_search_filter();

        assert_eq!(state.filtered_projects[0].path, "~/Desktop/Projects");
    }

    #[test]
    fn footer_hints_at_help_and_badge_tracks_editor_mode() {
        use crate::app::editor::{KeyCode, KeyPress};
        use crate::ui::viewmodel::ModeBadge;

        let mut state = sessions_state(&[]);
        // Launches in insert; the help pointer shows in every mode.
        assert_eq!(state.compute_search_bar().mode, ModeBadge::Insert);
        assert_eq!(state.compute_footer().text, "? help");

        state.editor.handle_key(KeyPress::key(KeyCode::Esc));
        assert_eq!(state.compute_search_bar().mode, ModeBadge::Normal);
        assert_eq!(state.compute_footer().text, "? help");

        // A warning hint surfaces regardless of mode.
        state.hint = Some("no".to_string());
        assert_eq!(state.compute_footer().text, "? help   ⚠ no");
    }

    #[test]
    fn sessions_with_shared_basename_get_disambiguated_labels() {
        // Real names are slash-free (Zellij's rule); display labels use `/`.
        let mut state = sessions_state(&[
            ("foo", "~/Projects/foo"),
            ("Code:foo", "~/Code/foo"),
            ("solo", "~/elsewhere/solo"),
        ]);
        state.apply_search_filter();

        let label = |real: &str| {
            state
                .filtered_projects
                .iter()
                .find(|p| p.name == real)
                .unwrap()
                .label()
                .to_string()
        };
        assert_eq!(label("foo"), "Projects/foo");
        assert_eq!(label("Code:foo"), "Code/foo");
        // A session with a unique basename keeps the bare name.
        assert_eq!(label("solo"), "solo");
    }

    #[test]
    fn last_session_floats_to_top_when_query_empty() {
        let mut state = sessions_state(&[("a", ""), ("b", ""), ("c", "")]);
        state.last_session = Some("b".to_string());
        state.apply_search_filter();

        // No current session pinned, so the last session is the very first row.
        assert_eq!(state.selectable_start, 0);
        assert_eq!(state.filtered_projects[0].name, "b");
    }

    #[test]
    fn searching_sessions_ignores_last_session_priority() {
        // With a query, match quality orders rows; last-session pinning only
        // applies to the empty-query case.
        let mut state = sessions_state(&[("alpha", ""), ("beta", "")]);
        state.last_session = Some("beta".to_string());
        for ch in "alph".chars() {
            state
                .editor
                .handle_key(crate::app::editor::KeyPress::ch(ch));
        }
        state.apply_search_filter();

        assert_eq!(state.filtered_projects.len(), 1);
        assert_eq!(state.filtered_projects[0].name, "alpha");
    }

    #[test]
    fn pending_rename_targets_disambiguated_current_name() {
        let mut state = sessions_state(&[("foo", "~/Projects/foo"), ("Code:foo", "~/Code/foo")]);
        state.current_session = Some("foo".to_string());
        // Duplicate auto-disambiguation needs both the master switch and the
        // duplicates flag.
        state.lazy_rename = true;
        state.rename_duplicates = true;

        let r = state.pending_current_rename().expect("rename expected");
        assert_eq!(r.old, "foo");
        // Valid (slash-free) rename target.
        assert_eq!(r.new, "Projects:foo");
        assert!(!r.new.contains('/'));
        assert_eq!(r.path, "~/Projects/foo");

        state.apply_current_rename(&r.old, &r.new);
        assert_eq!(state.current_session.as_deref(), Some("Projects:foo"));
        assert_eq!(
            state.session_paths.get("Projects:foo").map(String::as_str),
            Some("~/Projects/foo")
        );
        // The old-keyed record is kept so a stale host update still carrying
        // "foo" resolves its path (and label) instead of flashing the raw name.
        assert_eq!(
            state.session_paths.get("foo").map(String::as_str),
            Some("~/Projects/foo")
        );
        // Idempotent: once renamed there's nothing left to do.
        assert!(state.pending_current_rename().is_none());
    }

    #[test]
    fn no_pending_rename_for_unique_basename() {
        let mut state = sessions_state(&[("foo", "~/Projects/foo")]);
        state.current_session = Some("foo".to_string());
        state.lazy_rename = true;
        state.rename_duplicates = true;
        // Real name already equals the minimal suffix ("foo").
        assert!(state.pending_current_rename().is_none());
    }

    #[test]
    fn no_duplicate_rename_without_the_flag() {
        // Master switch on but rename_duplicates off: no auto-disambiguation.
        let mut state = sessions_state(&[("foo", "~/Projects/foo"), ("Code:foo", "~/Code/foo")]);
        state.current_session = Some("foo".to_string());
        state.lazy_rename = true;
        state.rename_duplicates = false;
        assert!(state.pending_current_rename().is_none());
    }

    #[test]
    fn pending_override_applies_to_current_session() {
        // A queued custom rename for the current session's path is applied even
        // with rename_duplicates off (it's a separate, always-honored mechanism),
        // as long as the master switch is on.
        let mut state = sessions_state(&[("foo", "~/Projects/foo")]);
        state.current_session = Some("foo".to_string());
        state.lazy_rename = true;
        state.rename_duplicates = false;
        state
            .pending_renames
            .insert("~/Projects/foo".to_string(), "My/Thing".to_string());

        let r = state.pending_current_rename().expect("override expected");
        assert_eq!(r.old, "foo");
        assert_eq!(r.new, "My:Thing"); // slash normalized

        // Master switch off => nothing applies, even with a custom name.
        state.lazy_rename = false;
        assert!(state.pending_current_rename().is_none());
    }

    #[test]
    fn begin_rename_on_other_session_needs_lazy_rename() {
        let mut state = sessions_state(&[("cur", ""), ("other", "~/p/other")]);
        state.current_session = Some("cur".to_string());
        state.lazy_rename = false;
        state.apply_search_filter();
        // Highlight "other" (first non-current row).
        state.reset_selection();
        assert_eq!(
            state.selected_project().map(|p| p.name.as_str()),
            Some("other")
        );

        // Refused with a hint; no prompt opens.
        assert!(!state.begin_rename());
        assert!(state.rename_prompt.is_none());
        assert!(state.hint.is_some());
    }

    #[test]
    fn begin_rename_on_current_session_works_without_lazy_rename() {
        let mut state = sessions_state(&[("cur", "~/p/cur")]);
        state.current_session = Some("cur".to_string());
        state.lazy_rename = false;
        state.apply_search_filter();
        // Only the current session exists; it's reachable.
        state.reset_selection();
        assert_eq!(
            state.selected_project().map(|p| p.name.as_str()),
            Some("cur")
        );

        assert!(state.begin_rename());
        let target = state.rename_prompt.expect("prompt open");
        assert!(target.is_current);
        assert_eq!(target.name, "cur");
    }

    #[test]
    fn custom_name_suppresses_duplicate_rename() {
        // Two same-basename sessions would normally trigger dedup, but a custom
        // name for the current session's path must suppress it -- otherwise dedup
        // reverts the name the user picked via `gr`.
        let mut state = sessions_state(&[("mycool", "~/Projects/foo"), ("Code:foo", "~/Code/foo")]);
        state.current_session = Some("mycool".to_string());
        state.lazy_rename = true;
        state.rename_duplicates = true;
        state
            .pending_renames
            .insert("~/Projects/foo".to_string(), "mycool".to_string());

        // The custom name is already applied (real == label); dedup is suppressed
        // so nothing wants to change.
        assert!(state.pending_current_rename().is_none());
    }

    #[test]
    fn current_session_stays_pinned_when_query_excludes_it() {
        let mut state = sessions_state(&[("cur", ""), ("alpha", ""), ("beta", "")]);
        state.current_session = Some("cur".to_string());
        for ch in "alph".chars() {
            state
                .editor
                .handle_key(crate::app::editor::KeyPress::ch(ch));
        }
        state.apply_search_filter();

        // "cur" doesn't match "alph" but is still pinned at the top.
        assert_eq!(state.filtered_projects[0].name, "cur");
        assert_eq!(state.selectable_start, 1);
        // Results below are filtered to the matching one.
        assert!(state.filtered_projects.iter().any(|p| p.name == "alpha"));
        assert!(!state.filtered_projects.iter().any(|p| p.name == "beta"));
    }

    #[test]
    fn cursor_follows_row_when_current_session_appears_late() {
        // Fresh-session boot: the list arrives before the current session is
        // flagged, then the current session shows up and gets pinned. The cursor
        // must follow the row it was on, not jump onto the new pinned current.
        let mut state = AppState::new(vec![], Theme::default());
        state.screen = Screen::Sessions;

        // First update: two sessions, none current.
        state.active_sessions.insert("a".to_string());
        state.active_sessions.insert("b".to_string());
        state.apply_search_filter();
        let first = state.selected_project().unwrap().name.clone();

        // Current session appears and gets pinned at index 0.
        state.active_sessions.insert("cur".to_string());
        state.current_session = Some("cur".to_string());
        state.apply_search_filter();

        assert_eq!(state.filtered_projects[0].name, "cur");
        assert_eq!(state.selected_project().unwrap().name, first);
        assert_ne!(state.selected_project().unwrap().name, "cur");
    }

    #[test]
    fn renamed_away_session_row_is_suppressed() {
        // After a rename, Zellij's peer cache keeps reporting the old name as
        // a live session for a few seconds. A fresh tombstone suppresses that
        // phantom row -- but never the current session itself.
        let mut state = sessions_state(&[("cur", ""), ("alpha", ""), ("beta", "")]);
        state.current_session = Some("cur".to_string());
        state.renamed_away.insert("alpha".to_string());
        state.apply_search_filter();

        let names: Vec<&str> = state
            .filtered_projects
            .iter()
            .map(|p| p.name.as_str())
            .collect();
        assert!(!names.contains(&"alpha"), "phantom row listed: {names:?}");
        assert!(names.contains(&"beta"));
        assert!(names.contains(&"cur"));

        // The current session is always listed, tombstone or not (a stale
        // update can transiently flip the current name back to the old one).
        state.renamed_away.insert("cur".to_string());
        state.apply_search_filter();
        assert!(state.filtered_projects.iter().any(|p| p.name == "cur"));
    }

    #[test]
    fn cold_open_forced_selection_is_not_preserved() {
        // Cold open: Zellij's first session update carries only the current
        // session, so the cursor is force-clamped onto the pinned row. When the
        // full list arrives, that never-chosen position must not be preserved --
        // the cursor belongs on the first selectable row.
        let mut state = sessions_state(&[("cur", "")]);
        state.current_session = Some("cur".to_string());
        state.apply_search_filter();
        assert_eq!(state.selected_index, 0); // clamped onto the only (pinned) row

        state.active_sessions.insert("a".to_string());
        state.active_sessions.insert("b".to_string());
        state.apply_search_filter();

        assert_eq!(state.selected_index, state.selectable_start);
        assert_ne!(state.selected_project().unwrap().name, "cur");
    }

    #[test]
    fn orphan_pending_rename_keyed_by_name() {
        // A path-less session's only identity is its name; a queued rename is
        // keyed by it, previews as the display label, and produces a lazy
        // rename target when the session is current.
        let mut state = sessions_state(&[("cur", ""), ("orphan", "")]);
        state.current_session = Some("cur".to_string());
        state.lazy_rename = true;
        state
            .pending_renames
            .insert("orphan".to_string(), "fancy".to_string());
        state.apply_search_filter();

        let row = state
            .filtered_projects
            .iter()
            .find(|p| p.name == "orphan")
            .unwrap();
        assert_eq!(row.label(), "fancy");
        {
            let known = state.active_session_paths();
            assert_eq!(
                state.desired_rename("orphan", "", &known),
                Some("fancy".to_string())
            );
        }

        // Once the orphan is current, the rename applies and re-keys the label
        // under the new name (old key kept for stale-update continuity).
        state.current_session = Some("orphan".to_string());
        let r = state.pending_current_rename().expect("rename expected");
        assert_eq!(
            (r.old.as_str(), r.new.as_str(), r.path.as_str()),
            ("orphan", "fancy", "")
        );
        state.apply_current_rename(&r.old, &r.new);
        assert_eq!(
            state.pending_renames.get("fancy").map(String::as_str),
            Some("fancy")
        );
        // Converged: nothing further wants to rename.
        assert!(state.pending_current_rename().is_none());
    }

    #[test]
    fn dedup_pending_target_shared_with_indicator() {
        // The dedup rename target is computed by the same `desired_rename` that
        // drives the `~` indicator, so a non-current same-basename session
        // previews exactly what it'll be renamed to on switch-in.
        let mut state = sessions_state(&[("foo", "~/Projects/foo"), ("Code:foo", "~/Code/foo")]);
        state.current_session = Some("Code:foo".to_string());
        state.lazy_rename = true;
        state.rename_duplicates = true;

        {
            let known = state.active_session_paths();
            assert_eq!(
                state.desired_rename("foo", "~/Projects/foo", &known),
                Some("Projects:foo".to_string())
            );
        }
        // With dedup off, no rename is warranted (label still disambiguates).
        state.rename_duplicates = false;
        {
            let known = state.active_session_paths();
            assert!(state
                .desired_rename("foo", "~/Projects/foo", &known)
                .is_none());
        }
    }

    #[test]
    fn current_session_is_reachable_but_not_the_default() {
        let mut state = sessions_state(&[("cur", ""), ("a", ""), ("b", "")]);
        state.current_session = Some("cur".to_string());
        state.apply_search_filter();

        // Pinned at the top, cursor starts below it.
        assert_eq!(state.filtered_projects[0].name, "cur");
        state.reset_selection();
        assert_ne!(state.selected_index, 0);

        // But navigating up from the first row reaches the current session.
        state.move_selection_up();
        assert_eq!(
            state.selected_project().map(|p| p.name.as_str()),
            Some("cur")
        );
    }
}
