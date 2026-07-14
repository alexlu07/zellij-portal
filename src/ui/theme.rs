//! Theme derived from Zellij's active theme.
//!
//! The plugin has no theme format of its own: colors are semantic slots
//! resolved from Zellij's [`Styling`] -- the same structure Zellij's built-in
//! UI components consume. The runtime keeps the theme in sync with the user's
//! Zellij theme via `ModeUpdate` events (`mode_info.style.colors`), so the
//! plugin follows theme switches live. A config override (`theme_override`,
//! inline KDL in Zellij's native theme format) can pin a different theme; see
//! `Config`.
//!
//! # Slot mapping
//!
//! All mapping lives in [`Theme::from_styling`] so the choice of which Zellij
//! style slot feeds which UI element is documented in exactly one place.

use zellij_tile::prelude::{PaletteColor, Styling};

/// Color scheme for UI rendering, resolved from Zellij's [`Styling`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Theme {
    /// Semantic color slots for all UI elements.
    pub colors: ThemeColors,
}

/// Semantic color slots for all UI elements.
///
/// Values are Zellij [`PaletteColor`]s (24-bit RGB or 8-bit indexed,
/// whichever the theme defines).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ThemeColors {
    /// Header (title bar) text color.
    pub header_fg: PaletteColor,

    /// Selected row foreground color.
    pub selection_fg: PaletteColor,
    /// Selected row background color.
    pub selection_bg: PaletteColor,

    /// Normal text color.
    pub text_normal: PaletteColor,
    /// Dimmed text color (footer, secondary info). Renderers pair this with
    /// the ANSI dim attribute; the color itself matches normal text.
    pub text_dim: PaletteColor,

    /// Structural chrome lines (header/footer borders).
    pub border: PaletteColor,
    /// The rule separating the pinned current session from the results below
    /// it. Accent-colored (unlike [`border`](Self::border)) so the split is
    /// clearly visible.
    pub separator: PaletteColor,

    /// Search bar border color.
    pub search_bar_border: PaletteColor,
    /// Fuzzy match highlight foreground.
    pub match_highlight_fg: PaletteColor,
    /// Fuzzy match highlight background.
    pub match_highlight_bg: PaletteColor,

    /// Empty state message color.
    pub empty_state_fg: PaletteColor,

    /// Row marker color (`* ` current session / `~ ` pending rename).
    pub active_session_fg: PaletteColor,

    /// Badge text color (shared by all mode badges).
    pub mode_badge_fg: PaletteColor,
    /// NORMAL badge background.
    pub mode_normal_bg: PaletteColor,
    /// INSERT badge background.
    pub mode_insert_bg: PaletteColor,
    /// VISUAL badge background.
    pub mode_visual_bg: PaletteColor,
    /// REPLACE badge background.
    pub mode_replace_bg: PaletteColor,
    /// RENAME badge background.
    pub mode_rename_bg: PaletteColor,
}

impl Theme {
    /// Resolves the semantic slots from a Zellij [`Styling`].
    ///
    /// Mapping rationale (hues named after Zellij's own default theme):
    /// - list rows use the `text`/`list` declarations, like Zellij's lists;
    /// - the search box and the current-session separator use
    ///   `frame_selected` ("the focused thing" -- green by default);
    /// - chrome borders use `frame_unselected` when the theme defines it,
    ///   else the text background (subtle either way);
    /// - the mode badge is a Zellij ribbon (`ribbon_selected` = the status
    ///   bar's active-mode block); per-mode backgrounds pull distinct accents:
    ///   NORMAL = ribbon background (green), INSERT = `emphasis_1` (cyan),
    ///   VISUAL = `emphasis_3` (magenta), REPLACE = `exit_code_error` (red),
    ///   RENAME = `emphasis_0` (orange).
    #[must_use]
    pub fn from_styling(s: &Styling) -> Self {
        let text = s.text_unselected;
        Self {
            colors: ThemeColors {
                header_fg: s.table_title.base,
                selection_fg: s.list_selected.base,
                selection_bg: s.list_selected.background,
                text_normal: text.base,
                text_dim: text.base,
                border: s.frame_unselected.map_or(text.background, |d| d.base),
                separator: s.frame_selected.base,
                search_bar_border: s.frame_selected.base,
                match_highlight_fg: text.background,
                match_highlight_bg: text.emphasis_0,
                empty_state_fg: text.emphasis_1,
                active_session_fg: text.emphasis_0,
                mode_badge_fg: s.ribbon_selected.base,
                mode_normal_bg: s.ribbon_selected.background,
                mode_insert_bg: text.emphasis_1,
                mode_visual_bg: text.emphasis_3,
                mode_replace_bg: s.exit_code_error.base,
                mode_rename_bg: text.emphasis_0,
            },
        }
    }

    /// Generates an ANSI foreground color escape sequence for a
    /// [`PaletteColor`] (24-bit `38;2;r;g;b` or indexed `38;5;n`).
    #[must_use]
    pub fn fg(color: PaletteColor) -> String {
        match color {
            PaletteColor::Rgb((r, g, b)) => format!("\u{001b}[38;2;{r};{g};{b}m"),
            PaletteColor::EightBit(n) => format!("\u{001b}[38;5;{n}m"),
        }
    }

    /// Generates an ANSI background color escape sequence for a
    /// [`PaletteColor`] (24-bit `48;2;r;g;b` or indexed `48;5;n`).
    #[must_use]
    pub fn bg(color: PaletteColor) -> String {
        match color {
            PaletteColor::Rgb((r, g, b)) => format!("\u{001b}[48;2;{r};{g};{b}m"),
            PaletteColor::EightBit(n) => format!("\u{001b}[48;5;{n}m"),
        }
    }

    /// Returns the ANSI bold escape sequence (`\x1b[1m`).
    #[must_use]
    pub const fn bold() -> &'static str {
        "\u{001b}[1m"
    }

    /// Returns the ANSI dim escape sequence (`\x1b[2m`).
    #[must_use]
    pub const fn dim() -> &'static str {
        "\u{001b}[2m"
    }

    /// Returns the ANSI reset escape sequence (`\x1b[0m`).
    ///
    /// Clears all styling (colors, bold, dim, etc.).
    #[must_use]
    pub const fn reset() -> &'static str {
        "\u{001b}[0m"
    }
}

impl Default for Theme {
    /// Zellij's built-in default theme; replaced by the live theme on the
    /// first `ModeUpdate` (or by a config override at initialization).
    fn default() -> Self {
        Self::from_styling(&Styling::default())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fg_bg_encode_both_palette_color_variants() {
        assert_eq!(
            Theme::fg(PaletteColor::Rgb((1, 2, 3))),
            "\u{1b}[38;2;1;2;3m"
        );
        assert_eq!(
            Theme::bg(PaletteColor::Rgb((1, 2, 3))),
            "\u{1b}[48;2;1;2;3m"
        );
        assert_eq!(Theme::fg(PaletteColor::EightBit(42)), "\u{1b}[38;5;42m");
        assert_eq!(Theme::bg(PaletteColor::EightBit(42)), "\u{1b}[48;5;42m");
    }

    #[test]
    fn default_theme_resolves_from_zellij_default_styling() {
        let styling = Styling::default();
        let theme = Theme::default();
        assert_eq!(theme.colors.text_normal, styling.text_unselected.base);
        assert_eq!(theme.colors.selection_bg, styling.list_selected.background);
        assert_eq!(theme.colors.separator, styling.frame_selected.base);
        assert_eq!(
            theme.colors.mode_normal_bg,
            styling.ribbon_selected.background
        );
    }
}
