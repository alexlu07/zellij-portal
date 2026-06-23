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

    /// Index of the first *selectable* row in `filtered_projects`.
    ///
    /// On the Sessions screen the current session is pinned at index 0, marked,
    /// and **not** selectable (there's no reason to switch to the session you're
    /// already in), so `selectable_start` is `1` when the current session is
    /// present in the filtered list and `0` otherwise. On the Picker screen it's
    /// always `0`. Selection navigation and clamping stay within
    /// `[selectable_start, len)`.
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
        }
    }

    /// Moves selection cursor down by one position, wrapping to the first
    /// selectable row if at the end.
    ///
    /// No-op when there are no selectable rows (empty list, or only the pinned
    /// non-selectable current session).
    pub fn move_selection_down(&mut self) {
        let len = self.filtered_projects.len();
        let start = self.selectable_start;
        if len == 0 || start >= len {
            return;
        }
        self.selected_index = if self.selected_index < start || self.selected_index >= len - 1 {
            start
        } else {
            self.selected_index + 1
        };
    }

    /// Moves selection cursor up by one position, wrapping to the bottom if at
    /// the first selectable row.
    ///
    /// No-op when there are no selectable rows (empty list, or only the pinned
    /// non-selectable current session).
    pub fn move_selection_up(&mut self) {
        let len = self.filtered_projects.len();
        let start = self.selectable_start;
        if len == 0 || start >= len {
            return;
        }
        self.selected_index = if self.selected_index <= start {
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

    /// The display label for a session: the path-disambiguated minimal suffix
    /// when we know the directory, else the raw session name (orphans).
    ///
    /// `known_paths` is the set of directories backing the *currently active*
    /// sessions; the suffix climbs the tree only as far as needed to stay unique
    /// within that set.
    fn session_display_name(name: &str, path: &str, known_paths: &[&str]) -> String {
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
            let path = self.session_paths.get(name).cloned().unwrap_or_default();
            let display = Self::session_display_name(name, &path, &known_paths);

            // Search matches against the *displayed* label.
            let score = match matcher {
                Some(m) => match Self::fuzzy_score(&display, tokens, m) {
                    Some(s) => s,
                    None => continue,
                },
                None => 0,
            };

            let mut row = Project::new(path, name.clone());
            if !row.path.is_empty() {
                row.display_name = Some(display);
            }

            if current == Some(name) {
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

        self.filtered_projects = filtered;
        self.selectable_start = selectable_start;
        self.clamp_selection();

        tracing::debug!(
            filtered_count = self.filtered_projects.len(),
            selectable_start = self.selectable_start,
            "search filter applied"
        );
    }

    /// Clamps `selected_index` into `[selectable_start, len)`. When nothing is
    /// selectable (empty list, or only the pinned current session), parks the
    /// index at `len` so `selected_project()` returns `None`.
    fn clamp_selection(&mut self) {
        let len = self.filtered_projects.len();
        if len == 0 || self.selectable_start >= len {
            self.selected_index = self.selectable_start.min(len);
        } else {
            self.selected_index = self.selected_index.clamp(self.selectable_start, len - 1);
        }
    }

    /// Resets the selection to the first selectable row.
    ///
    /// Called when the query changes (telescope-style: each edit jumps the
    /// highlight back to the best match) and on screen switches.
    pub fn reset_selection(&mut self) {
        self.selected_index = self.selectable_start.min(self.filtered_projects.len());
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
        self.apply_search_filter();
        self.reset_selection();
    }

    /// Returns `(old_name, new_name, path)` when the current session's real name
    /// differs from its computed display name, signalling that the runtime may
    /// rename it (config-gated). Returns `None` when the current session has no
    /// known path or already carries its disambiguated name.
    ///
    /// This is the only session Zellij lets us rename (the current one), so real
    /// names converge toward their display names lazily, one open at a time.
    #[must_use]
    pub fn pending_current_rename(&self) -> Option<(String, String, String)> {
        let current = self.current_session.as_ref()?;
        let path = self.session_paths.get(current)?;
        if path.is_empty() {
            return None;
        }
        let known_paths = self.active_session_paths();
        // Rename to the *valid* (slash-free) form; Zellij rejects `/` in names.
        let new = to_real_session_name(&minimal_unique_suffix(path, &known_paths));
        // Skip if there's nothing to do, or if the target name already belongs
        // to another live session (the suffix is computed over paths only, so it
        // can coincide with an orphan session's literal name) -- renaming onto an
        // existing name would collide.
        if new.is_empty() || &new == current || self.active_sessions.contains(&new) {
            None
        } else {
            Some((current.clone(), new, path.clone()))
        }
    }

    /// Applies a rename of `old` -> `new` to all in-memory session references
    /// (path record, active set, current/last markers) and re-filters. Called
    /// after the runtime issues `rename_session`, so the next Zellij
    /// `SessionUpdate` (carrying the new name) doesn't prune the path record.
    pub fn apply_current_rename(&mut self, old: &str, new: &str) {
        if let Some(path) = self.session_paths.remove(old) {
            self.session_paths.insert(new.to_string(), path);
        }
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
        if self.filtered_projects.is_empty() {
            return crate::ui::viewmodel::UIViewModel {
                display_items: vec![],
                selected_index: 0,
                header: self.compute_header(),
                footer: self.compute_footer(),
                empty_state: None,
                search_bar: Some(self.compute_search_bar()),
            };
        }

        let available_rows = Self::calculate_available_rows(rows);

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
        let max_path_width = cols.saturating_sub(NAME_COLUMN_WIDTH + SAFETY_MARGIN);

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

        crate::ui::viewmodel::DisplayItem {
            name,
            path,
            is_selected,
            is_current_session,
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
        let (view_name, count) = match self.screen {
            Screen::Sessions => ("Sessions", self.filtered_projects.len()),
            Screen::Picker => ("New Session", self.filtered_projects.len()),
        };
        crate::ui::viewmodel::HeaderInfo {
            title: format!(" {view_name} ({count}) "),
        }
    }

    fn compute_footer(&self) -> crate::ui::viewmodel::FooterInfo {
        let keybindings = match self.editor.mode() {
            EditorMode::Insert => "INSERT  Esc: normal  Ctrl-c: close  Enter: select".to_string(),
            EditorMode::Visual => "VISUAL  d/c: edit  Esc: normal".to_string(),
            EditorMode::Replace => "REPLACE  Esc: normal".to_string(),
            EditorMode::Normal => match self.screen {
                Screen::Sessions => {
                    "NORMAL  j/k: nav  i: insert  n: new  K: kill  Enter: switch  Esc: quit"
                        .to_string()
                }
                Screen::Picker => {
                    "NORMAL  j/k: nav  i: insert  Enter: create  Esc: back".to_string()
                }
            },
        };

        crate::ui::viewmodel::FooterInfo { keybindings }
    }

    fn compute_search_bar(&self) -> crate::ui::viewmodel::SearchBarInfo {
        crate::ui::viewmodel::SearchBarInfo {
            query: self.editor.text(),
            cursor: self.editor.cursor(),
            block_cursor: self.editor.mode() != EditorMode::Insert,
            selection: self.editor.visual_selection(),
        }
    }

    /// Lines of chrome reserved above/below the result rows. The search bar is
    /// always present (the telescope model), so this is constant.
    const fn calculate_available_rows(total_rows: usize) -> usize {
        // blank + header + border + search bar (3) + table header + border +
        // footer = 9 lines of chrome.
        total_rows.saturating_sub(9)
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

        let (old, new, path) = state.pending_current_rename().expect("rename expected");
        assert_eq!(old, "foo");
        // Valid (slash-free) rename target.
        assert_eq!(new, "Projects:foo");
        assert!(!new.contains('/'));
        assert_eq!(path, "~/Projects/foo");

        state.apply_current_rename(&old, &new);
        assert_eq!(state.current_session.as_deref(), Some("Projects:foo"));
        assert_eq!(
            state.session_paths.get("Projects:foo").map(String::as_str),
            Some("~/Projects/foo")
        );
        assert!(!state.session_paths.contains_key("foo"));
        // Idempotent: once renamed there's nothing left to do.
        assert!(state.pending_current_rename().is_none());
    }

    #[test]
    fn no_pending_rename_for_unique_basename() {
        let mut state = sessions_state(&[("foo", "~/Projects/foo")]);
        state.current_session = Some("foo".to_string());
        // Real name already equals the minimal suffix ("foo").
        assert!(state.pending_current_rename().is_none());
    }
}
