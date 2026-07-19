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
use crate::domain::{is_managed, managed_target, to_display_name, Project};
use crate::ui::theme::Theme;
use fuzzy_matcher::skim::SkimMatcherV2;
use std::collections::{HashMap, HashSet};

/// How many times a CLI rename may fail before its `(old, new)` pair is
/// parked and a hint is shown (see [`AppState::rename_failures`]).
///
/// The first failure triggers the peer-cache flush; the remaining attempts
/// (one per ~1s poll tick) give it ample time to land.
pub const MAX_RENAME_ATTEMPTS: u32 = 5;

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

    /// Whether the user has explicitly moved the cursor (`j`/`k`/arrows)
    /// since the last selection reset.
    ///
    /// Re-filters preserve the selection by row *identity* so a navigated-to
    /// row isn't yanked away when the list re-sorts underneath (a rename
    /// lands, a session appears). But a cursor still sitting on the default
    /// row was never *chosen* -- preserving it would drag the cursor off the
    /// top whenever churn reorders the rows. Only a user-moved cursor is
    /// identity-preserved; otherwise re-filters reset to the default row.
    pub user_moved_selection: bool,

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

    /// Fresh rename redirects: old session name -> the name it was renamed to.
    ///
    /// Renames are applied **eagerly** (native API for the current session,
    /// `zellij --session <old> action rename-session <new>` for any other),
    /// but Zellij's peer-session cache keeps reporting a renamed session under
    /// its old name for a few seconds -- in `get_session_list` snapshots and
    /// subscription updates alike. Incoming session lists are mapped through
    /// these redirects (old replaced by new, see
    /// [`ingest_session_names`](Self::ingest_session_names)) so the app never
    /// sees a half-renamed world: no phantom rows, and the name reconciler
    /// never re-issues or reacts to a rename that is merely still propagating.
    /// Entries are dropped once an update reports the new name itself, and are
    /// also persisted as expiring tombstones so a fresh instance opening
    /// within the stale window inherits them.
    pub renamed: HashMap<String, String>,

    /// Failed-attempt counts for refused CLI renames, keyed by `(old, new)`.
    ///
    /// Zellij's rename validator checks the target server's in-memory
    /// `peer_sessions_cache`, which leaks a *ghost* entry for every name the
    /// session itself has carried (the old self-entry is never removed on
    /// rename), so renaming a session back to a former name is refused with
    /// "A session by this name already exists". The cache is only rebuilt
    /// when a plugin **inside that session** calls `get_session_list()` --
    /// so on the first refusal we flush it remotely by pipe-launching the
    /// builtin session-manager there (`Action::FlushSessionCache`) and simply
    /// let the reconciler re-issue the rename on subsequent polls; it lands
    /// within a tick or two. The count caps runaway retries when the failure
    /// has a different cause (e.g. `zellij` missing from the server's PATH):
    /// at [`MAX_RENAME_ATTEMPTS`] the pair is parked and a hint is shown.
    /// In-memory only; cleared when the rename eventually succeeds.
    pub rename_failures: HashMap<(String, String), u32>,

    /// User-initiated (`gr`) CLI renames awaiting a retry after a refusal.
    ///
    /// Reconciler renames are regenerated from state every authoritative
    /// snapshot, but a `gr` rename to a custom name exists nowhere else --
    /// refused ones are queued here and re-issued on the next authoritative
    /// snapshot (after the [`rename_failures`](Self::rename_failures) flush),
    /// if still valid.
    pub pending_manual_renames: Vec<RenameOp>,

    /// Active inline prompt (rename or name-a-new-session), if any.
    ///
    /// When `Some`, the search bar is repurposed as a name input; keystrokes
    /// edit the name rather than the search query, and `Enter` commits (see
    /// the handler). The query that was in the bar is saved and restored on
    /// cancel.
    pub prompt: Option<Prompt>,

    /// When `Some`, the Picker screen is in *attach* mode: `Enter` on a
    /// directory attaches it to this session (records the session->path
    /// mapping) instead of creating a session. Only meaningful while
    /// [`screen`](Self::screen) is [`Screen::Picker`].
    pub attach_session: Option<String>,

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

/// An active inline prompt repurposing the search bar as a name input.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Prompt {
    /// What committing the typed name does.
    pub kind: PromptKind,
    /// The search query that was in the bar when the prompt opened; restored
    /// on cancel so the filter isn't lost.
    pub saved_query: String,
}

/// What an inline prompt commits to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PromptKind {
    /// `gr` -- rename the target session.
    Rename(RenameTarget),
    /// Name a session about to be created: for a directory that already has
    /// a live session (`path: Some`, the always-create duplicate flow) or
    /// with no directory at all (`path: None`, `Ctrl-Enter` pathless create).
    Create {
        /// The directory to back the new session; `None` creates a pathless
        /// session (fixed name, no cwd, no session->path record).
        path: Option<String>,
    },
}

/// The session targeted by an in-progress inline rename (`gr`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenameTarget {
    /// The target's current real session name (identity for the rename).
    pub name: String,
    /// The directory the target was opened against (empty for orphans).
    pub path: String,
    /// Whether the target is the current session (native rename vs. CLI rename).
    pub is_current: bool,
}

/// An eager rename the runtime should issue, produced by
/// [`AppState::reconcile_names`] or the `gr` prompt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenameOp {
    /// The session's current real name.
    pub old: String,
    /// The name to rename it to.
    pub new: String,
    /// Whether `old` is the current session (rename via the native
    /// `rename_session` API instead of the `zellij` CLI).
    pub is_current: bool,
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
            user_moved_selection: false,
            selectable_start: 0,
            editor: LineEditor::new(),
            screen: Screen::Sessions,
            theme,
            active_sessions: HashSet::new(),
            session_paths: HashMap::new(),
            current_session: None,
            last_session: None,
            renamed: HashMap::new(),
            rename_failures: HashMap::new(),
            pending_manual_renames: vec![],
            prompt: None,
            attach_session: None,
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
    /// (survives a rename), else the session name. Used for preserving the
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
        self.user_moved_selection = true;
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
        self.user_moved_selection = true;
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

    /// The backing path of a live session, when known and non-empty.
    fn path_of(&self, name: &str) -> Option<&str> {
        self.session_paths
            .get(name)
            .map(String::as_str)
            .filter(|p| !p.is_empty())
    }

    /// The paths of live sessions whose names are *managed* (name equals a
    /// trailing suffix of the path). These paths compete on the suffix ladder;
    /// fixed-named sessions contribute only their name as reserved terrain.
    pub(crate) fn managed_session_paths(&self) -> Vec<&str> {
        self.active_sessions
            .iter()
            .filter_map(|n| self.path_of(n).filter(|p| is_managed(n, p)))
            .collect()
    }

    /// The names of live sessions that are *fixed* (orphans, custom `gr`
    /// names, external renames): managed names must escalate around these.
    pub(crate) fn fixed_session_names(&self) -> HashSet<String> {
        self.active_sessions
            .iter()
            .filter(|n| !self.path_of(n).is_some_and(|p| is_managed(n, p)))
            .cloned()
            .collect()
    }

    /// How many times the CLI rename `old` -> `new` has failed so far.
    #[must_use]
    pub fn rename_attempts(&self, old: &str, new: &str) -> u32 {
        self.rename_failures
            .get(&(old.to_string(), new.to_string()))
            .copied()
            .unwrap_or(0)
    }

    /// Computes the eager renames needed to make every managed session name
    /// minimal again: escalating around new collisions and de-escalating when
    /// a collision has gone away. Fixed names are never touched.
    ///
    /// Managed targets provably never collide with other managed names (a
    /// target is unique among managed paths' tails; a managed name *is* such a
    /// tail) and avoid fixed names by construction, so the returned ops can be
    /// applied in any order. A belt-and-braces live-name check guards each op
    /// anyway, because Zellij does **not** validate rename collisions -- a
    /// colliding rename silently clobbers the other session's socket.
    #[must_use]
    pub fn reconcile_names(&self) -> Vec<RenameOp> {
        let managed_paths = self.managed_session_paths();
        let reserved = self.fixed_session_names();

        self.active_sessions
            .iter()
            .filter_map(|name| {
                let path = self.path_of(name).filter(|p| is_managed(name, p))?;
                let target = managed_target(path, &managed_paths, &reserved);
                if target.is_empty() || &target == name || self.active_sessions.contains(&target) {
                    return None;
                }
                let is_current = self.current_session.as_deref() == Some(name);
                // Refused CLI renames are retried each snapshot (the first
                // refusal triggered a peer-cache flush in the target session,
                // see `rename_failures`) until the attempt cap parks them.
                // The native path (current session) is never parked.
                if !is_current && self.rename_attempts(name, &target) >= MAX_RENAME_ATTEMPTS {
                    return None;
                }
                Some(RenameOp {
                    old: name.clone(),
                    new: target,
                    is_current,
                })
            })
            .collect()
    }

    /// Maps an incoming session-name set through the fresh rename redirects
    /// ([`renamed`](Self::renamed)), so a stale update still carrying a
    /// renamed session's old name is seen under its new name instead.
    /// Redirects are kept single-hop by [`apply_rename`](Self::apply_rename)
    /// (path compression), so one lookup suffices. A redirect whose new name
    /// shows up on its own -- Zellij's cache has converged -- is finished and
    /// dropped.
    pub fn ingest_session_names(&mut self, names: &HashSet<String>) -> HashSet<String> {
        self.renamed
            .retain(|old, new| !names.contains(new) || names.contains(old));

        names
            .iter()
            .map(|name| self.renamed.get(name).unwrap_or(name).clone())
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

        let current = self.current_session.as_ref();
        let mut current_rows: Vec<Project> = Vec::new();
        let mut scored: Vec<(Project, i64)> = Vec::new();

        for name in &self.active_sessions {
            let is_current = current == Some(name);
            let path = self.session_paths.get(name).cloned().unwrap_or_default();
            // Names are real Zellij names; the display form only swaps the
            // `:` separator for `/` (cosmetic, 1:1).
            let display = to_display_name(name);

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

        // Preserve the selection by *identity*, not index -- but only when the
        // user has explicitly navigated to it. A navigated-to row must not be
        // yanked out from under the cursor when the list re-sorts (a rename
        // lands, the current session gets pinned a beat late, a session
        // appears). A cursor still on the default row was never *chosen*,
        // though: preserving it would drag the cursor off the top whenever
        // background churn reorders the rows. If the navigated-to row is gone,
        // fall back to the default (first non-current row). Query-change
        // callers run `reset_selection` afterwards for the usual telescope
        // jump-to-top.
        let prev_key =
            if self.user_moved_selection && self.filtered_projects.len() > self.selectable_start {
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
        self.user_moved_selection = false;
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
        self.prompt = None;
        self.attach_session = None;
        self.hint = None;
        self.apply_search_filter();
        self.reset_selection();
    }

    /// Opens an inline rename prompt for the currently highlighted session,
    /// pre-filled with its display-form name. Returns whether the prompt
    /// opened.
    pub fn begin_rename(&mut self) -> bool {
        let Some(target) = self.selected_project().cloned() else {
            return false;
        };
        let is_current = self.current_session.as_deref() == Some(target.name.as_str());

        self.open_prompt(
            PromptKind::Rename(RenameTarget {
                name: target.name.clone(),
                path: target.path.clone(),
                is_current,
            }),
            target.label(),
        );
        true
    }

    /// Opens an inline prompt of the given kind, pre-filled with `prefill`,
    /// saving the current query for restoration on cancel.
    pub fn open_prompt(&mut self, kind: PromptKind, prefill: &str) {
        let saved_query = self.query();
        self.editor.set_text(prefill);
        self.prompt = Some(Prompt { kind, saved_query });
        self.hint = None;
    }

    /// The default name for a *duplicate* session on `path` (always-create):
    /// the name the directory would carry as its only session, suffixed with
    /// the first free number when that name is already taken (`foo` -> `foo2`,
    /// `foo3`, ...). Suffixed names aren't path suffixes, so a duplicate is
    /// automatically *fixed* -- the reconciler never touches it.
    #[must_use]
    pub fn duplicate_name_default(&self, path: &str) -> String {
        // Compute the managed target as if this were the directory's only
        // session: same-path live sessions are excluded from the suffix
        // ladder (duplicate identical paths can never disambiguate).
        let mut managed: Vec<&str> = self
            .managed_session_paths()
            .into_iter()
            .filter(|p| *p != path)
            .collect();
        managed.push(path);
        let base = managed_target(path, &managed, &self.fixed_session_names());
        if base.is_empty() {
            return String::new();
        }
        if !self.active_sessions.contains(&base) {
            return base;
        }
        // Finite bound only to satisfy the lint -- the active set is finite,
        // so a free suffix is always found long before it.
        (2..u32::MAX)
            .map(|i| format!("{base}{i}"))
            .find(|cand| !self.active_sessions.contains(cand))
            .unwrap_or_default()
    }

    /// Cancels an in-progress rename prompt, returning to a clean Sessions view.
    pub fn cancel_prompt(&mut self) {
        let saved = self
            .prompt
            .take()
            .map(|p| p.saved_query)
            .unwrap_or_default();
        self.hint = None;
        // Restore the pre-prompt query and re-filter with it; we got here
        // via Esc, so land in normal mode.
        self.editor.set_text(&saved);
        self.editor.enter_normal();
        self.apply_search_filter();
        self.reset_selection();
    }

    /// Applies a rename of `old` -> `new` to all in-memory session references
    /// (path record, active set, current/last markers, rename redirects) and
    /// re-filters. Called when the runtime issues an eager rename (and, with
    /// the arguments swapped, to revert one that failed).
    ///
    /// Redirects are path-compressed here: an existing redirect pointing *to*
    /// `old` is rewritten to point to `new`, and identity redirects are
    /// dropped -- so [`ingest_session_names`](Self::ingest_session_names) never
    /// needs to follow chains, and a rename-back within the stale window
    /// cancels out instead of looping.
    pub fn apply_rename(&mut self, old: &str, new: &str) {
        if let Some(path) = self.session_paths.remove(old) {
            self.session_paths.insert(new.to_string(), path);
        }
        self.record_redirect(old, new);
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

    /// Adds a rename redirect `old` -> `new` with path compression: existing
    /// redirects pointing *to* `old` are rewritten to point to `new`, and
    /// identity redirects are dropped. Keeps [`renamed`](Self::renamed)
    /// single-hop, and makes a later opposite redirect *cancel* an earlier one
    /// instead of forming a cycle -- which is why persisted tombstones must be
    /// replayed through this in **oldest-first order**: an `A -> B` followed
    /// by `B -> A` collapses to just `B -> A` (the newest direction wins), so
    /// a live session that has reclaimed a former name is never mapped away
    /// into a phantom.
    pub fn record_redirect(&mut self, old: &str, new: &str) {
        for target in self.renamed.values_mut() {
            if target == old {
                new.clone_into(target);
            }
        }
        self.renamed.insert(old.to_string(), new.to_string());
        self.renamed.retain(|k, v| k != v);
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

        // The first non-current row gets a separator rule above it, visually
        // setting the pinned current session apart from the results below.
        let gap_before = self.selectable_start > 0 && absolute_idx == self.selectable_start;

        crate::ui::viewmodel::DisplayItem {
            name,
            path,
            is_selected,
            is_current_session,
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
        if let Some(prompt) = &self.prompt {
            let title = match &prompt.kind {
                PromptKind::Rename(target) => format!(" Rename {} ", target.name),
                PromptKind::Create { path: Some(_) } => " Name duplicate session ".to_string(),
                PromptKind::Create { path: None } => " Name new session ".to_string(),
            };
            return crate::ui::viewmodel::HeaderInfo { title };
        }
        let count = self.filtered_projects.len();
        if self.screen == Screen::Picker {
            if let Some(session) = &self.attach_session {
                return crate::ui::viewmodel::HeaderInfo {
                    title: format!(" Attach {} ({count}) ", to_display_name(session)),
                };
            }
        }
        let view_name = match self.screen {
            Screen::Sessions => "Sessions",
            Screen::Picker => "New Session",
        };
        crate::ui::viewmodel::HeaderInfo {
            title: format!(" {view_name} ({count}) "),
        }
    }

    fn compute_footer(&self) -> crate::ui::viewmodel::FooterInfo {
        // Minimal by design: the full reference lives behind `?` (pointed at
        // from every mode; from insert that means Esc first). The inline
        // prompts and attach mode are the exception -- their keys (and the
        // `/`->`:` normalization) aren't discoverable anywhere else while
        // they're open.
        let base = match &self.prompt {
            Some(prompt) => match &prompt.kind {
                PromptKind::Rename(_) => "Enter apply · Esc cancel · / → :",
                PromptKind::Create { .. } => "Enter create · Esc cancel · / → :",
            },
            None if self.screen == Screen::Picker && self.attach_session.is_some() => {
                "Enter attach · Esc cancel"
            }
            None => "? help",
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
            // The bar doubles as the prompt input; relabel it so it's clear
            // the text is a name, not a filter.
            prefix: self
                .prompt
                .as_ref()
                .map_or(" > ", |prompt| match &prompt.kind {
                    PromptKind::Rename(_) => " Rename: ",
                    PromptKind::Create { .. } => " Name: ",
                }),
            // Prompts get their own badge (the vim mode matters less than
            // "you are naming something"); otherwise it tracks the editor
            // mode.
            mode: self.prompt.as_ref().map_or_else(
                || match self.editor.mode() {
                    EditorMode::Normal => ModeBadge::Normal,
                    EditorMode::Insert => ModeBadge::Insert,
                    EditorMode::Visual => ModeBadge::Visual,
                    EditorMode::Replace => ModeBadge::Replace,
                },
                |prompt| match &prompt.kind {
                    PromptKind::Rename(_) => ModeBadge::Rename,
                    PromptKind::Create { .. } => ModeBadge::Name,
                },
            ),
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
    fn rows_display_the_real_name_in_slash_form() {
        // There is no display/real split anymore: the label is the session's
        // real name with `:` rendered as `/` (purely cosmetic).
        let mut state = sessions_state(&[("Code:foo", "~/Code/foo"), ("solo", "")]);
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
        assert_eq!(label("Code:foo"), "Code/foo");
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
    fn reconcile_escalates_a_new_collision() {
        // ~/Code/foo was created qualified (foo was taken); the bare `foo`
        // session must escalate so both names stay minimal-but-unambiguous.
        let mut state = sessions_state(&[("foo", "~/Projects/foo"), ("Code:foo", "~/Code/foo")]);
        state.current_session = Some("foo".to_string());

        let ops = state.reconcile_names();
        assert_eq!(
            ops,
            vec![RenameOp {
                old: "foo".to_string(),
                new: "Projects:foo".to_string(),
                is_current: true,
            }]
        );

        // Applying converges: nothing further wants to change.
        state.apply_rename("foo", "Projects:foo");
        assert!(state.reconcile_names().is_empty());
        assert_eq!(state.current_session.as_deref(), Some("Projects:foo"));
        assert_eq!(
            state.session_paths.get("Projects:foo").map(String::as_str),
            Some("~/Projects/foo")
        );
    }

    #[test]
    fn reconcile_deescalates_when_collision_gone() {
        // The twin died; the surviving qualified name shrinks back.
        let state = sessions_state(&[("Projects:foo", "~/Projects/foo")]);
        let ops = state.reconcile_names();
        assert_eq!(
            ops,
            vec![RenameOp {
                old: "Projects:foo".to_string(),
                new: "foo".to_string(),
                is_current: false,
            }]
        );
    }

    #[test]
    fn reconcile_never_touches_fixed_names_and_escalates_around_them() {
        // `web` is a custom (gr) name: not a suffix of its path -> fixed.
        // `abc` is a fixed orphan occupying the bare rung for ~/smth/abc.
        let state = sessions_state(&[
            ("web", "~/Projects/site"),
            ("abc", ""),
            ("smthelse:abc", "~/y/smthelse/abc"),
            ("smth:abc", "~/x/smth/abc"),
        ]);

        let ops = state.reconcile_names();
        // web (fixed) and abc (orphan) untouched; smth:abc and smthelse:abc
        // are already minimal (bare `abc` is reserved by the orphan).
        assert!(ops.is_empty(), "unexpected ops: {ops:?}");
    }

    #[test]
    fn reconcile_is_a_fixed_point_after_escalation() {
        // Both twins qualified: no oscillation back to the bare basename even
        // though `foo` is technically free (suffix uniqueness is by path).
        let state = sessions_state(&[
            ("Projects:foo", "~/Projects/foo"),
            ("Code:foo", "~/Code/foo"),
        ]);
        assert!(state.reconcile_names().is_empty());
    }

    #[test]
    fn ingest_maps_stale_old_names_and_drops_converged_redirects() {
        let mut state = sessions_state(&[]);
        state.apply_rename("alpha", "beta");
        assert_eq!(state.renamed.get("alpha").map(String::as_str), Some("beta"));

        // Stale update still carries the old name: seen as the new one.
        let stale: HashSet<String> = ["alpha".to_string(), "other".to_string()].into();
        let seen = state.ingest_session_names(&stale);
        assert!(seen.contains("beta") && seen.contains("other") && !seen.contains("alpha"));

        // Converged update carries the new name itself: redirect retired.
        let fresh: HashSet<String> = ["beta".to_string()].into();
        let seen = state.ingest_session_names(&fresh);
        assert!(seen.contains("beta"));
        assert!(state.renamed.is_empty());
    }

    #[test]
    fn apply_rename_path_compresses_redirects() {
        // Renamed twice within the stale window: redirects stay single-hop.
        let mut state = sessions_state(&[]);
        state.apply_rename("a", "b");
        state.apply_rename("b", "c");
        assert_eq!(state.renamed.get("a").map(String::as_str), Some("c"));
        assert_eq!(state.renamed.get("b").map(String::as_str), Some("c"));

        // Rename-back cancels out instead of looping.
        let mut state = sessions_state(&[]);
        state.apply_rename("a", "b");
        state.apply_rename("b", "a");
        let stale: HashSet<String> = ["a".to_string()].into();
        let seen = state.ingest_session_names(&stale);
        assert!(
            seen.contains("a"),
            "rename-back must resolve to the final name"
        );
    }

    #[test]
    fn record_redirect_replay_resolves_cycles_by_recency() {
        // Persisted tombstones from a rename-and-back (A -> B, then B -> A)
        // form a cycle when read as an unordered map. Replayed oldest-first
        // through the compression, the newest direction wins.
        let mut state = sessions_state(&[]);
        state.record_redirect("av", "Projects:av");
        state.record_redirect("Projects:av", "av");
        assert_eq!(
            state.renamed,
            HashMap::from([("Projects:av".to_string(), "av".to_string())])
        );

        // A third rename forward flips it forward again.
        state.record_redirect("av", "Projects:av");
        assert_eq!(
            state.renamed,
            HashMap::from([("av".to_string(), "Projects:av".to_string())])
        );
    }

    #[test]
    fn unchosen_cursor_resets_to_top_when_rows_reorder() {
        // The default cursor position was never chosen by the user, so
        // background churn that reorders the rows (here: the last-session
        // marker arriving late) must reset it to the first selectable row
        // instead of dragging it along by row identity.
        let mut state = sessions_state(&[("cur", ""), ("alpha", ""), ("beta", "")]);
        state.current_session = Some("cur".to_string());
        state.apply_search_filter();
        assert_eq!(state.selected_project().unwrap().name, "alpha");

        state.last_session = Some("beta".to_string());
        state.apply_search_filter();
        assert_eq!(state.selected_index, state.selectable_start);
        assert_eq!(state.selected_project().unwrap().name, "beta");
    }

    #[test]
    fn navigated_cursor_follows_its_row_across_reorder() {
        let mut state = sessions_state(&[("cur", ""), ("alpha", ""), ("beta", "")]);
        state.current_session = Some("cur".to_string());
        state.apply_search_filter();
        state.move_selection_down(); // alpha -> beta: an explicit choice
        assert_eq!(state.selected_project().unwrap().name, "beta");

        // beta floats to the top; the navigated-to cursor follows it there.
        state.last_session = Some("beta".to_string());
        state.apply_search_filter();
        assert_eq!(state.selected_project().unwrap().name, "beta");
        assert_eq!(state.selected_index, state.selectable_start);

        // A reset (query change / screen switch) discards the choice: the
        // next reorder snaps back to the default row.
        state.reset_selection();
        state.last_session = Some("alpha".to_string());
        state.apply_search_filter();
        assert_eq!(state.selected_index, state.selectable_start);
        assert_eq!(state.selected_project().unwrap().name, "alpha");
    }

    #[test]
    fn begin_rename_opens_prompt_for_any_session() {
        let mut state = sessions_state(&[("cur", ""), ("other", "~/p/other")]);
        state.current_session = Some("cur".to_string());
        state.apply_search_filter();
        // Highlight "other" (first non-current row).
        state.reset_selection();
        assert_eq!(
            state.selected_project().map(|p| p.name.as_str()),
            Some("other")
        );

        let rename_target =
            |state: &AppState| match &state.prompt.as_ref().expect("prompt open").kind {
                PromptKind::Rename(t) => t.clone(),
                other => panic!("expected rename prompt, got {other:?}"),
            };

        assert!(state.begin_rename());
        let target = rename_target(&state);
        assert!(!target.is_current);
        assert_eq!(target.name, "other");

        // The pinned current session is renameable too.
        state.cancel_prompt();
        state.move_selection_up();
        assert!(state.begin_rename());
        let target = rename_target(&state);
        assert!(target.is_current);
        assert_eq!(target.name, "cur");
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
        // flagged, then the current session shows up and gets pinned. The
        // cursor must end up on the first *selectable* row (same row as
        // before the pin), never on the new pinned current.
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
    fn renamed_session_never_shows_a_phantom_old_row() {
        // After a rename, Zellij's peer cache keeps reporting the old name as
        // a live session for a few seconds. Ingesting through the redirects
        // means the app only ever lists the new name.
        let mut state = sessions_state(&[("cur", ""), ("alpha", ""), ("beta", "")]);
        state.current_session = Some("cur".to_string());
        state.apply_rename("alpha", "omega");

        // A stale snapshot still carries the old name.
        let stale: HashSet<String> =
            ["cur".to_string(), "alpha".to_string(), "beta".to_string()].into();
        state.active_sessions = state.ingest_session_names(&stale);
        state.apply_search_filter();

        let names: Vec<&str> = state
            .filtered_projects
            .iter()
            .map(|p| p.name.as_str())
            .collect();
        assert!(!names.contains(&"alpha"), "phantom row listed: {names:?}");
        assert!(names.contains(&"omega"));
        assert!(names.contains(&"beta"));
        assert!(names.contains(&"cur"));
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
    fn orphans_are_fixed_and_never_reconciled() {
        // A path-less session has no managed name; the reconciler must leave
        // it alone even when its name shadows a path session's minimal rung.
        let state = sessions_state(&[("foo", ""), ("Projects:foo", "~/Projects/foo")]);
        // Projects:foo can't shrink to foo (the orphan holds that rung), and
        // the orphan itself is never renamed.
        assert!(state.reconcile_names().is_empty());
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
