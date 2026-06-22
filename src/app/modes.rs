//! Screen state for the telescope-style UI.
//!
//! The interaction model is two screens that share one persistent vim search
//! bar (see [`crate::app::editor`]):
//!
//! - **Sessions**: the launch screen -- a fuzzy search over existing Zellij
//!   sessions to switch into one.
//! - **Picker**: opened with `n` -- a fuzzy search over directories to create a
//!   new session.
//!
//! The editor sub-mode (insert/normal/visual/replace) lives in the
//! [`LineEditor`](crate::app::editor::LineEditor); this enum only tracks which
//! screen is showing. `Esc` in normal mode closes the plugin on `Sessions` and
//! pops back to `Sessions` from `Picker`.

/// Which screen the plugin is currently showing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Screen {
    /// Existing-session switcher (launch screen).
    Sessions,
    /// Directory picker for creating a new session.
    Picker,
}
