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

use std::collections::BTreeMap;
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

    /// Every element name accepted in the `colors` config block, i.e. every
    /// field of [`ThemeColors`]. Keep in step with the struct.
    pub const ELEMENT_NAMES: &'static [&'static str] = &[
        "plugin_border",
        "separator",
        "title",
        "search_border",
        "search_prompt",
        "search_text",
        "mode_badge_fg",
        "mode_normal_bg",
        "mode_insert_bg",
        "mode_visual_bg",
        "mode_replace_bg",
        "mode_name_bg",
        "row_text",
        "row_path",
        "row_selected_fg",
        "row_selected_bg",
        "match_fg",
        "match_bg",
        "current_marker",
        "footer_text",
        "empty_text",
        "empty_hint",
        "help_border",
        "help_key",
        "help_text",
        "help_note",
    ];

    /// Sets one element by name, returning whether the name was known.
    fn set_element(&mut self, name: &str, color: PaletteColor) -> bool {
        match name {
            "plugin_border" => self.colors.plugin_border = color,
            "separator" => self.colors.separator = color,
            "title" => self.colors.title = color,
            "search_border" => self.colors.search_border = color,
            "search_prompt" => self.colors.search_prompt = color,
            "search_text" => self.colors.search_text = color,
            "mode_badge_fg" => self.colors.mode_badge_fg = color,
            "mode_normal_bg" => self.colors.mode_normal_bg = color,
            "mode_insert_bg" => self.colors.mode_insert_bg = color,
            "mode_visual_bg" => self.colors.mode_visual_bg = color,
            "mode_replace_bg" => self.colors.mode_replace_bg = color,
            "mode_name_bg" => self.colors.mode_name_bg = color,
            "row_text" => self.colors.row_text = color,
            "row_path" => self.colors.row_path = color,
            "row_selected_fg" => self.colors.row_selected_fg = color,
            "row_selected_bg" => self.colors.row_selected_bg = color,
            "match_fg" => self.colors.match_fg = color,
            "match_bg" => self.colors.match_bg = color,
            "current_marker" => self.colors.current_marker = color,
            "footer_text" => self.colors.footer_text = color,
            "empty_text" => self.colors.empty_text = color,
            "empty_hint" => self.colors.empty_hint = color,
            "help_border" => self.colors.help_border = color,
            "help_key" => self.colors.help_key = color,
            "help_text" => self.colors.help_text = color,
            "help_note" => self.colors.help_note = color,
            _ => return false,
        }
        true
    }

    /// Applies user color overrides on top of the theme-derived defaults.
    ///
    /// `overrides` is the parsed `colors` config block: element name -> value.
    /// A value is one of
    ///
    /// - a **theme reference**, `<declaration>.<field>` (e.g.
    ///   `list_selected.background`), resolved against the *live* `Styling`
    ///   so the element keeps following theme switches;
    /// - a **literal**, `#rrggbb` / `#rgb` for truecolor or `0`-`255` for a
    ///   terminal palette index;
    /// - the **name of a custom color** defined by another key in the same
    ///   block.
    ///
    /// A key that names no element defines a custom color. That is also how
    /// typos surface: a misspelled element name becomes a definition nobody
    /// references, which is logged. Custom definitions may only hold a literal
    /// or a theme reference -- they cannot point at other custom names, which
    /// keeps resolution a single step with no cycles to detect.
    pub fn apply_overrides(&mut self, overrides: &BTreeMap<String, String>, styling: &Styling) {
        // Pass 1: every entry that resolves without consulting another entry.
        let mut direct: BTreeMap<&str, PaletteColor> = BTreeMap::new();
        for (key, value) in overrides {
            if let Some(color) = Self::resolve_literal_or_ref(value, styling) {
                direct.insert(key.as_str(), color);
            }
        }

        // Pass 2: assign to elements, following one hop into a custom name.
        let mut used_custom: Vec<&str> = Vec::new();
        for (key, value) in overrides {
            let color = if let Some(c) = direct.get(key.as_str()) {
                *c
            } else if let Some(c) = direct.get(value.as_str()) {
                used_custom.push(value.as_str());
                *c
            } else {
                tracing::warn!(element = %key, value = %value, "colors: unresolvable value");
                continue;
            };
            // A name that matches no element *defines* a custom color instead;
            // `set_element` reports that by returning false.
            self.set_element(key, color);
        }

        for key in overrides.keys() {
            let is_element = Self::ELEMENT_NAMES.contains(&key.as_str());
            let is_used = used_custom.contains(&key.as_str());
            if !is_element && !is_used {
                tracing::warn!(name = %key, "colors: entry is neither a known element nor referenced by one (typo?)");
            }
        }
    }

    /// Resolves a value that needs no other entry: a `decl.field` theme
    /// reference or a `#rrggbb` / `#rgb` / `0`-`255` literal.
    fn resolve_literal_or_ref(value: &str, styling: &Styling) -> Option<PaletteColor> {
        if let Some(hex) = value.strip_prefix('#') {
            return parse_hex(hex);
        }
        if let Ok(idx) = value.parse::<u8>() {
            return Some(PaletteColor::EightBit(idx));
        }
        let (decl, field) = value.split_once('.')?;
        let d = match decl {
            "text_unselected" => styling.text_unselected,
            "text_selected" => styling.text_selected,
            "list_unselected" => styling.list_unselected,
            "list_selected" => styling.list_selected,
            "table_title" => styling.table_title,
            "table_cell_unselected" => styling.table_cell_unselected,
            "table_cell_selected" => styling.table_cell_selected,
            "ribbon_unselected" => styling.ribbon_unselected,
            "ribbon_selected" => styling.ribbon_selected,
            "frame_selected" => styling.frame_selected,
            "frame_highlight" => styling.frame_highlight,
            "exit_code_success" => styling.exit_code_success,
            "exit_code_error" => styling.exit_code_error,
            "frame_unselected" => styling.frame_unselected?,
            _ => return None,
        };
        match field {
            "base" => Some(d.base),
            "background" => Some(d.background),
            "emphasis_0" => Some(d.emphasis_0),
            "emphasis_1" => Some(d.emphasis_1),
            "emphasis_2" => Some(d.emphasis_2),
            "emphasis_3" => Some(d.emphasis_3),
            _ => None,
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

/// Parses `rrggbb` or `rgb` (no leading `#`) into a 24-bit color.
fn parse_hex(hex: &str) -> Option<PaletteColor> {
    let expand = |c: u8| c * 17; // #abc -> #aabbcc
    match hex.len() {
        3 => {
            let mut it = hex.chars().map(|c| {
                c.to_digit(16)
                    .and_then(|d| u8::try_from(d).ok())
                    .map(expand)
            });
            Some(PaletteColor::Rgb((it.next()??, it.next()??, it.next()??)))
        }
        6 => {
            let b = |i: usize| u8::from_str_radix(&hex[i..i + 2], 16).ok();
            Some(PaletteColor::Rgb((b(0)?, b(2)?, b(4)?)))
        }
        _ => None,
    }
}

#[cfg(test)]
mod override_tests {
    use super::*;

    fn overrides(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect()
    }

    #[test]
    fn literals_hex_and_palette_index_are_parsed() {
        let styling = Styling::default();
        let mut theme = Theme::from_styling(&styling);
        theme.apply_overrides(
            &overrides(&[
                ("title", "#ff8800"),
                ("help_border", "#abc"),
                ("current_marker", "212"),
            ]),
            &styling,
        );
        assert_eq!(theme.colors.title, PaletteColor::Rgb((255, 136, 0)));
        assert_eq!(theme.colors.help_border, PaletteColor::Rgb((170, 187, 204)));
        assert_eq!(theme.colors.current_marker, PaletteColor::EightBit(212));
    }

    #[test]
    fn references_resolve_against_the_live_styling() {
        let styling = Styling::default();
        let mut theme = Theme::from_styling(&styling);
        theme.apply_overrides(
            &overrides(&[
                ("help_border", "list_selected.background"),
                ("row_text", "text_unselected.emphasis_2"),
            ]),
            &styling,
        );
        assert_eq!(theme.colors.help_border, styling.list_selected.background);
        assert_eq!(theme.colors.row_text, styling.text_unselected.emphasis_2);
    }

    #[test]
    fn custom_names_are_defined_and_referenced() {
        let styling = Styling::default();
        let mut theme = Theme::from_styling(&styling);
        theme.apply_overrides(
            &overrides(&[
                ("my_accent", "#123456"),
                ("mode_name_bg", "my_accent"),
                ("help_key", "my_accent"),
            ]),
            &styling,
        );
        let accent = PaletteColor::Rgb((0x12, 0x34, 0x56));
        assert_eq!(theme.colors.mode_name_bg, accent);
        assert_eq!(theme.colors.help_key, accent);
    }

    #[test]
    fn elements_sharing_a_default_can_now_diverge() {
        // The whole point: these three defaulted to the same source.
        let styling = Styling::default();
        let mut theme = Theme::from_styling(&styling);
        assert_eq!(theme.colors.match_bg, theme.colors.current_marker);
        theme.apply_overrides(&overrides(&[("current_marker", "#010203")]), &styling);
        assert_eq!(theme.colors.current_marker, PaletteColor::Rgb((1, 2, 3)));
        assert_eq!(theme.colors.match_bg, styling.text_unselected.emphasis_0);
        assert_ne!(theme.colors.match_bg, theme.colors.current_marker);
    }

    #[test]
    fn unknown_element_and_bad_value_leave_the_theme_untouched() {
        let styling = Styling::default();
        let base = Theme::from_styling(&styling);
        let mut theme = base.clone();
        theme.apply_overrides(
            &overrides(&[
                ("ttile", "#ff0000"),                 // typo: becomes an unused definition
                ("title", "no_such_name"),            // unresolvable
                ("row_text", "text_unselected.nope"), // bad field
                ("help_key", "#gg0000"),              // bad hex
            ]),
            &styling,
        );
        assert_eq!(theme.colors.title, base.colors.title);
        assert_eq!(theme.colors.row_text, base.colors.row_text);
        assert_eq!(theme.colors.help_key, base.colors.help_key);
    }

    #[test]
    fn every_element_name_is_settable() {
        // Guards the ELEMENT_NAMES table against drifting from the struct.
        let styling = Styling::default();
        for name in Theme::ELEMENT_NAMES {
            let mut theme = Theme::from_styling(&styling);
            theme.apply_overrides(&overrides(&[(name, "#0f0f0f")]), &styling);
            let mut untouched = Theme::from_styling(&styling);
            assert_ne!(
                format!("{theme:?}"),
                format!("{untouched:?}"),
                "element `{name}` did not change anything"
            );
            untouched.apply_overrides(&overrides(&[(name, "#0f0f0f")]), &styling);
            assert_eq!(format!("{theme:?}"), format!("{untouched:?}"));
        }
    }
}
