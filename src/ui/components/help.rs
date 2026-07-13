//! Keybinding reference overlay (`?`).
//!
//! Renders a full-screen, centered reference of every binding, replacing the
//! normal layout while open. The footer stays minimal because this exists:
//! any key closes the overlay and returns to the list.

use crate::ui::helpers::position_cursor;
use crate::ui::theme::Theme;

/// One line of the reference panel.
enum HelpLine {
    /// Vertical spacing inside the box.
    Blank,
    /// Bold group caption ("LIST", "SEARCH BAR", ...).
    Section(&'static str),
    /// Key(s) in a fixed-width column, then a dim description.
    Entry(&'static str, &'static str),
    /// Centered closing note.
    Note(&'static str),
}

/// Width of the key column in [`HelpLine::Entry`] rows.
const KEY_COL: usize = 14;

/// Left indent of entry rows inside the box.
const ENTRY_INDENT: usize = 4;

/// The full reference, in display order.
const LINES: &[HelpLine] = &[
    HelpLine::Blank,
    HelpLine::Section("LIST (normal mode)"),
    HelpLine::Entry("j / k", "move selection"),
    HelpLine::Entry("Enter", "switch to / create the highlighted entry"),
    HelpLine::Entry("n", "new session (directory picker)"),
    HelpLine::Entry("gr", "rename highlighted session"),
    HelpLine::Entry("K", "kill highlighted session"),
    HelpLine::Entry("Esc", "quit (sessions) / back (picker)"),
    HelpLine::Entry("q", "quit"),
    HelpLine::Entry("?", "this help"),
    HelpLine::Blank,
    HelpLine::Section("SEARCH BAR (vim editor)"),
    HelpLine::Entry("i a I A", "enter insert mode"),
    HelpLine::Entry("v V / R", "visual / replace mode"),
    HelpLine::Entry("h l 0 $", "move by char / line ends"),
    HelpLine::Entry("w W e E b B", "move by word"),
    HelpLine::Entry("f F t T", "find / till character"),
    HelpLine::Entry("d c y", "operator + motion (dd cc yy = line)"),
    HelpLine::Entry("x D C r", "delete char / to end / change / replace"),
    HelpLine::Entry("p P", "paste after / before"),
    HelpLine::Entry("u Ctrl-r", "undo / redo"),
    HelpLine::Blank,
    HelpLine::Section("INSERT"),
    HelpLine::Entry("(type)", "filter the list"),
    HelpLine::Entry("Enter", "switch to / create the highlighted entry"),
    HelpLine::Entry("Esc", "normal mode"),
    HelpLine::Entry("Ctrl-c", "close the plugin"),
    HelpLine::Blank,
    HelpLine::Note("any key closes this help"),
    HelpLine::Blank,
];

/// Visible width a line needs inside the box (excluding borders).
fn line_width(line: &HelpLine) -> usize {
    match line {
        HelpLine::Blank => 0,
        HelpLine::Section(s) => 2 + s.chars().count(),
        HelpLine::Entry(k, d) => {
            ENTRY_INDENT + KEY_COL.max(k.chars().count() + 1) + d.chars().count()
        }
        HelpLine::Note(n) => n.chars().count(),
    }
}

/// Renders the keybinding reference, centered in the pane.
///
/// The panel is a fixed-content bordered box; on panes smaller than the
/// content it renders from the top-left and lets the pane clip the rest.
pub fn render_help_overlay(theme: &Theme, rows: usize, cols: usize) {
    let inner = LINES
        .iter()
        .map(line_width)
        .max()
        .unwrap_or(0)
        .min(cols.saturating_sub(2));
    let box_width = inner + 2;
    let left = cols.saturating_sub(box_width) / 2 + 1; // 1-indexed column
    let top = rows.saturating_sub(LINES.len() + 2) / 2 + 1; // 1-indexed row

    let title = " Keybindings ";
    position_cursor(top, left);
    print!("{}", Theme::fg(&theme.colors.search_bar_border));
    print!(
        "┌{title}{}┐",
        "─".repeat(inner.saturating_sub(title.chars().count()))
    );
    print!("{}", Theme::reset());

    for (i, line) in LINES.iter().enumerate() {
        let row = top + 1 + i;
        position_cursor(row, left);
        print!("{}", Theme::fg(&theme.colors.search_bar_border));
        print!("│");

        let used = match line {
            HelpLine::Blank => 0,
            HelpLine::Section(s) => {
                print!(
                    "  {}{}{s}{}",
                    Theme::bold(),
                    Theme::fg(&theme.colors.header_fg),
                    Theme::reset()
                );
                2 + s.chars().count()
            }
            HelpLine::Entry(k, d) => {
                let key_col = KEY_COL.max(k.chars().count() + 1);
                print!("{}", " ".repeat(ENTRY_INDENT));
                print!("{}{k}", Theme::fg(&theme.colors.active_session_fg));
                print!("{}", " ".repeat(key_col - k.chars().count()));
                print!("{}{d}{}", Theme::fg(&theme.colors.text_dim), Theme::reset());
                ENTRY_INDENT + key_col + d.chars().count()
            }
            HelpLine::Note(n) => {
                let pad = inner.saturating_sub(n.chars().count()) / 2;
                print!("{}", " ".repeat(pad));
                print!(
                    "{}{}{n}{}",
                    Theme::dim(),
                    Theme::fg(&theme.colors.text_dim),
                    Theme::reset()
                );
                pad + n.chars().count()
            }
        };

        print!("{}", " ".repeat(inner.saturating_sub(used)));
        print!("{}", Theme::fg(&theme.colors.search_bar_border));
        print!("│");
        print!("{}", Theme::reset());
    }

    position_cursor(top + 1 + LINES.len(), left);
    print!("{}", Theme::fg(&theme.colors.search_bar_border));
    print!("└{}┘", "─".repeat(inner));
    print!("{}", Theme::reset());
}
