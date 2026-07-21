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
    /// Per-element colors, resolved from the active Zellij theme.
    pub colors: ThemeColors,
}

/// One color per distinctly styleable UI element.
///
/// Every element gets its own field even when several currently resolve to the
/// same Zellij color: sharing a *source* is a default, sharing a *field* would
/// make two elements permanently inseparable. Values are Zellij
/// [`PaletteColor`]s (24-bit RGB or 8-bit indexed).
///
/// Field names are the element names accepted in the plugin's `colors` config
/// block, so this list is the user-facing vocabulary -- keep the two in step.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ThemeColors {
    // -- chrome ------------------------------------------------------------
    /// Outer frame lines around the whole plugin.
    pub plugin_border: PaletteColor,
    /// The rule separating the pinned current session from the rows below it.
    /// Accent-colored (unlike [`plugin_border`](Self::plugin_border)) so the
    /// split is clearly visible.
    pub separator: PaletteColor,
    /// Screen title ("Sessions (3)", "New Session", prompt titles).
    pub title: PaletteColor,

    // -- search bar --------------------------------------------------------
    /// Search box border.
    pub search_border: PaletteColor,
    /// The `> ` (or `Rename: ` / `Name: `) prompt prefix.
    pub search_prompt: PaletteColor,
    /// Query text the user has typed.
    pub search_text: PaletteColor,

    // -- mode badge --------------------------------------------------------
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
    /// NAME/RENAME badge background.
    pub mode_name_bg: PaletteColor,

    // -- result rows -------------------------------------------------------
    /// Row text (session or directory name) on an unselected row.
    pub row_text: PaletteColor,
    /// The path column shown beside a row's name.
    pub row_path: PaletteColor,
    /// Selected row foreground.
    pub row_selected_fg: PaletteColor,
    /// Selected row background.
    pub row_selected_bg: PaletteColor,
    /// Fuzzy-match highlight foreground.
    pub match_fg: PaletteColor,
    /// Fuzzy-match highlight background.
    pub match_bg: PaletteColor,
    /// The `* ` marker on the current session's row.
    pub current_marker: PaletteColor,

    // -- footer / empty state ---------------------------------------------
    /// Footer hint line.
    pub footer_text: PaletteColor,
    /// Empty-state headline ("no matching sessions").
    pub empty_text: PaletteColor,
    /// Empty-state secondary line.
    pub empty_hint: PaletteColor,

    // -- help overlay ------------------------------------------------------
    /// Help overlay border.
    pub help_border: PaletteColor,
    /// Key names in the help overlay.
    pub help_key: PaletteColor,
    /// Descriptions in the help overlay.
    pub help_text: PaletteColor,
    /// Centered note lines in the help overlay.
    pub help_note: PaletteColor,
}

impl Theme {
    /// Resolves every element's default color from a Zellij [`Styling`].
    ///
    /// Mapping rationale (hues named after Zellij's own default theme):
    /// - rows use the `text`/`list` declarations, like Zellij's own lists;
    /// - the search box, the separator and the help overlay use
    ///   `frame_selected` ("the focused thing" -- green by default);
    /// - outer chrome uses `frame_unselected` when the theme defines it,
    ///   else the text background (subtle either way);
    /// - the mode badge is a Zellij ribbon (`ribbon_selected` = the status
    ///   bar's active-mode block); per-mode backgrounds pull distinct accents:
    ///   NORMAL = ribbon background (green), INSERT = `emphasis_1` (cyan),
    ///   VISUAL = `emphasis_3` (magenta), REPLACE = `exit_code_error` (red),
    ///   NAME = `emphasis_0` (orange).
    ///
    /// Several elements share a source here; that is only a *default*. Each
    /// has its own field (and its own config key), so any of them can be
    /// pointed elsewhere without dragging the others along.
    #[must_use]
    pub fn from_styling(s: &Styling) -> Self {
        let text = s.text_unselected;
        Self {
            colors: ThemeColors {
                plugin_border: s.frame_unselected.map_or(text.background, |d| d.base),
                separator: s.frame_selected.base,
                title: s.table_title.base,

                search_border: s.frame_selected.base,
                search_prompt: text.base,
                search_text: text.base,

                mode_badge_fg: s.ribbon_selected.base,
                mode_normal_bg: s.ribbon_selected.background,
                mode_insert_bg: text.emphasis_1,
                mode_visual_bg: text.emphasis_3,
                mode_replace_bg: s.exit_code_error.base,
                mode_name_bg: text.emphasis_0,

                row_text: text.base,
                row_path: text.base,
                row_selected_fg: s.list_selected.base,
                row_selected_bg: s.list_selected.background,
                match_fg: text.background,
                match_bg: text.emphasis_0,
                current_marker: text.emphasis_0,

                footer_text: text.base,
                empty_text: text.emphasis_1,
                empty_hint: text.base,

                help_border: s.frame_selected.base,
                help_key: text.emphasis_0,
                help_text: text.base,
                help_note: text.base,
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
        assert_eq!(theme.colors.row_text, styling.text_unselected.base);
        assert_eq!(
            theme.colors.row_selected_bg,
            styling.list_selected.background
        );
        assert_eq!(theme.colors.separator, styling.frame_selected.base);
        assert_eq!(
            theme.colors.mode_normal_bg,
            styling.ribbon_selected.background
        );
    }
}
