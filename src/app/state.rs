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
use crate::domain::Project;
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
            editor: LineEditor::new(),
            screen: Screen::Sessions,
            theme,
            active_sessions: HashSet::new(),
            session_paths: HashMap::new(),
            current_session: None,
        }
    }

    /// Moves selection cursor down by one position, wrapping to top if at end.
    ///
    /// No-op if filtered projects list is empty.
    pub fn move_selection_down(&mut self) {
        if self.filtered_projects.is_empty() {
            return;
        }
        self.selected_index = (self.selected_index + 1) % self.filtered_projects.len();
    }

    /// Moves selection cursor up by one position, wrapping to bottom if at start.
    ///
    /// No-op if filtered projects list is empty.
    pub fn move_selection_up(&mut self) {
        if self.filtered_projects.is_empty() {
            return;
        }
        if self.selected_index == 0 {
            self.selected_index = self.filtered_projects.len() - 1;
        } else {
            self.selected_index -= 1;
        }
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

    /// Whether `project` should be treated as having a live Zellij session.
    ///
    /// When zessionizer itself opened the session, `session_paths` records the
    /// project path it was opened against; the project is "active" only if its
    /// stored path matches. For sessions whose origin we don't know, fall back
    /// to a name-only match.
    #[must_use]
    pub fn project_has_active_session(&self, project: &Project) -> bool {
        if !self.active_sessions.contains(&project.name) {
            return false;
        }
        self.session_paths
            .get(&project.name)
            .map_or(true, |known_path| known_path == &project.path)
    }

    /// Applies the current screen and search filter to the master project list.
    ///
    /// The Sessions screen shows projects with an active session; the Picker
    /// screen shows projects without one. Selection is clamped to bounds.
    pub fn apply_search_filter(&mut self) {
        use fuzzy_matcher::FuzzyMatcher;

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

        let in_sessions = matches!(self.screen, Screen::Sessions);
        let filtered_iter = self.projects.iter().filter(|project| {
            let has_session = self.project_has_active_session(project);
            if has_session != in_sessions {
                return false;
            }

            matcher.as_ref().map_or(true, |m| {
                let name_lower = project.name.to_lowercase();
                tokens
                    .iter()
                    .all(|token| m.fuzzy_match(&name_lower, token).is_some())
            })
        });

        self.filtered_projects = filtered_iter.cloned().collect();

        if self.filtered_projects.is_empty() {
            self.selected_index = 0;
        } else {
            self.selected_index = self.selected_index.min(self.filtered_projects.len() - 1);
        }

        tracing::debug!(
            filtered_count = self.filtered_projects.len(),
            "search filter applied"
        );
    }

    /// Resets the selection to the top of the filtered list.
    ///
    /// Called when the query changes (telescope-style: each edit jumps the
    /// highlight back to the best match).
    pub fn reset_selection(&mut self) {
        self.selected_index = 0;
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
        let is_current_session = self
            .current_session
            .as_ref()
            .is_some_and(|current| current == &project.name);
        let max_path_width = cols.saturating_sub(NAME_COLUMN_WIDTH + SAFETY_MARGIN);

        let name = if project.name.len() > 35 {
            format!("{}...", &project.name[..32])
        } else {
            project.name.clone()
        };

        let path = Self::format_display_path(&project.path, max_path_width);

        let highlight_ranges = matcher.map_or_else(Vec::new, |m| {
            Self::compute_highlight_ranges(&project.name, m, query)
        });

        crate::ui::viewmodel::DisplayItem {
            name,
            path,
            is_selected,
            is_current_session,
            highlight_ranges,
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
