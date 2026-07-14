//! View model types representing renderable UI state.
//!
//! This module defines immutable view models computed from application state,
//! following the MVVM pattern. View models are optimized for rendering and
//! contain pre-computed display information like highlight ranges and selection
//! state.
//!
//! # Architecture
//!
//! View models are created via `AppState::compute_viewmodel()` and consumed by
//! the renderer. They contain no business logic, only display-ready data.
//!
//! # Example
//!
//! ```rust
//! use crate::ui::viewmodel::{UIViewModel, DisplayItem};
//!
//! let vm = UIViewModel {
//!     display_items: vec![DisplayItem {
//!         name: "my-project".to_string(),
//!         path: "/home/user/code/my-project".to_string(),
//!         is_selected: true,
//!         highlight_ranges: vec![(0, 2)],
//!     }],
//!     selected_index: 0,
//!     header: HeaderInfo { title: "Zessionizer".to_string() },
//!     footer: FooterInfo { text: "? help".to_string() },
//!     empty_state: None,
//!     search_bar: None,
//!     show_help: false,
//! };
//! ```

/// Complete UI view model for rendering.
///
/// Contains all display information needed to render the plugin UI. The view
/// model is computed from `AppState` and includes pre-processed display items,
/// selection state, and optional UI elements like search bars and empty states.
#[derive(Debug, Clone)]
pub struct UIViewModel {
    /// List of items to display in the table.
    pub display_items: Vec<DisplayItem>,

    /// Index of the currently selected item.
    pub selected_index: usize,

    /// Header information (title, branding).
    pub header: HeaderInfo,

    /// Footer information (keybindings, help text).
    pub footer: FooterInfo,

    /// Optional empty state message (when no items are available).
    pub empty_state: Option<EmptyState>,

    /// Optional search bar information (when in search mode).
    pub search_bar: Option<SearchBarInfo>,

    /// When set, the keybinding reference overlay replaces the whole UI
    /// (opened with `?` in normal mode; any key closes it).
    pub show_help: bool,
}

/// Display information for a single project or session item.
///
/// Represents one row in the table view. Contains pre-computed highlight ranges
/// for fuzzy match rendering.
#[derive(Debug, Clone)]
#[allow(clippy::struct_excessive_bools)] // plain render DTO: independent row flags
pub struct DisplayItem {
    /// Display name (project name or session name).
    pub name: String,

    /// Full path or identifier.
    pub path: String,

    /// Whether this item is currently selected.
    pub is_selected: bool,

    /// Whether this is the current active session.
    pub is_current_session: bool,

    /// Whether this session has a queued (not-yet-applied) rename. Rendered with
    /// a distinct marker so the previewed name is clearly pending.
    pub is_pending_rename: bool,

    /// Whether to render a dim horizontal rule above this row (used to set the
    /// pinned current session apart from the results below it).
    pub gap_before: bool,

    /// Character ranges to highlight in the **name** column (fuzzy matches on
    /// the Sessions screen).
    ///
    /// Each tuple is `(start_index, end_index)` in UTF-8 character indices.
    pub highlight_ranges: Vec<(usize, usize)>,

    /// Character ranges to highlight in the **path** column (fuzzy matches on
    /// the Picker screen, which searches by path). Indices are into the
    /// displayed (possibly truncated) path string.
    pub path_highlight_ranges: Vec<(usize, usize)>,
}

/// Header display information.
///
/// Contains title and branding information for the top of the UI.
#[derive(Debug, Clone)]
pub struct HeaderInfo {
    /// Title text to display in the header.
    pub title: String,
}

/// Which editor/prompt mode the badge names (drives the badge color). The
/// badge is drawn at the right end of the search bar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModeBadge {
    /// Vim normal mode.
    Normal,
    /// Vim insert mode.
    Insert,
    /// Vim visual mode.
    Visual,
    /// Vim replace mode (`R`).
    Replace,
    /// The inline rename prompt is open (whatever the editor mode).
    Rename,
}

impl ModeBadge {
    /// Badge label, without padding.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Normal => "NORMAL",
            Self::Insert => "INSERT",
            Self::Visual => "VISUAL",
            Self::Replace => "REPLACE",
            Self::Rename => "RENAME",
        }
    }
}

/// Footer display information.
///
/// A short dim hint line (kept minimal -- the full reference lives behind the
/// `?` help overlay; the mode badge lives in the search bar).
#[derive(Debug, Clone)]
pub struct FooterInfo {
    /// Hint text (e.g. "? help", or the rename prompt's keys). Warning hints
    /// (why an action was refused) are appended here too.
    pub text: String,
}

/// Empty state message display information.
///
/// Shown when no items are available (e.g., no projects found, no sessions).
#[derive(Debug, Clone)]
pub struct EmptyState {
    /// Primary message (e.g., "No projects found").
    pub message: String,

    /// Secondary explanatory text (e.g., "Add projects to get started").
    pub subtitle: String,
}

/// Search bar display information.
///
/// Contains the current search query plus the editor cursor position and shape
/// for rendering the persistent vim search input box.
#[derive(Debug, Clone)]
pub struct SearchBarInfo {
    /// Fixed label shown before the text inside the box (" > " normally,
    /// " Rename: " while an inline rename prompt is active).
    pub prefix: &'static str,

    /// Mode badge drawn right-aligned inside the box.
    pub mode: ModeBadge,

    /// Current search query text.
    pub query: String,

    /// Cursor position as a char index into `query` (may equal `query.len()`
    /// in insert mode, where the cursor sits past the last character).
    pub cursor: usize,

    /// Whether to draw a block cursor (normal/visual/replace) vs. a thin
    /// insert-mode line cursor.
    pub block_cursor: bool,

    /// Inclusive `(start, end)` char range to highlight when a visual-mode
    /// selection is active.
    pub selection: Option<(usize, usize)>,
}
