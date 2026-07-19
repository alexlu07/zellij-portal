//! Keybinding reference overlay (`?`).
//!
//! Renders a centered reference of the list commands, replacing the normal
//! layout while open. Deliberately scoped to the list commands -- the search
//! bar is a standard vim line editor and needs no cheat sheet. The footer
//! stays minimal because this exists: any key closes the overlay.

use crate::ui::helpers::position_cursor;
use crate::ui::theme::Theme;

/// One line of the reference panel.
enum HelpLine {
    /// Vertical spacing inside the box.
    Blank,
    /// Key(s) in a fixed-width column, then a dim description.
    Entry(&'static str, &'static str),
    /// Centered closing note.
    Note(&'static str),
}

/// Width of the key column in [`HelpLine::Entry`] rows.
const KEY_COL: usize = 10;

/// Horizontal padding between the borders and the text, both sides.
const HPAD: usize = 4;

/// The list commands (normal mode), in display order.
const LINES: &[HelpLine] = &[
    HelpLine::Blank,
    HelpLine::Entry("j / k", "move selection"),
    HelpLine::Entry("Enter", "switch (sessions) / create (picker)"),
    HelpLine::Entry("Ctrl-Enter", "create pathless session (picker)"),
    HelpLine::Entry("i", "insert mode (type to filter)"),
    HelpLine::Entry("n", "new session (directory picker)"),
    HelpLine::Entry("gr", "rename highlighted session"),
    HelpLine::Entry("gd", "detach highlighted session from its path"),
    HelpLine::Entry("ga", "attach highlighted session to a path"),
    HelpLine::Entry("K", "kill highlighted session"),
    HelpLine::Entry("Esc", "quit (sessions) / back (picker)"),
    HelpLine::Entry("q", "quit"),
    HelpLine::Entry("?", "this help"),
    HelpLine::Blank,
    HelpLine::Note("any key closes this help"),
    HelpLine::Blank,
];

/// Visible width a line needs inside the box (excluding borders and padding).
fn line_width(line: &HelpLine) -> usize {
    match line {
        HelpLine::Blank => 0,
        HelpLine::Entry(k, d) => KEY_COL.max(k.chars().count() + 1) + d.chars().count(),
        HelpLine::Note(n) => n.chars().count(),
    }
}

/// Renders the keybinding reference, centered in the pane.
///
/// The panel is a fixed-content bordered box; on panes smaller than the
/// content it renders from the top-left and lets the pane clip the rest.
pub fn render_help_overlay(theme: &Theme, rows: usize, cols: usize) {
    let content = LINES.iter().map(line_width).max().unwrap_or(0);
    let inner = (content + 2 * HPAD).min(cols.saturating_sub(2));
    let box_width = inner + 2;
    let left = cols.saturating_sub(box_width) / 2 + 1; // 1-indexed column
    let top = rows.saturating_sub(LINES.len() + 2) / 2 + 1; // 1-indexed row

    let title = " Keybindings ";
    position_cursor(top, left);
    print!("{}", Theme::fg(theme.colors.search_bar_border));
    print!(
        "┌{title}{}┐",
        "─".repeat(inner.saturating_sub(title.chars().count()))
    );
    print!("{}", Theme::reset());

    for (i, line) in LINES.iter().enumerate() {
        let row = top + 1 + i;
        position_cursor(row, left);
        print!("{}", Theme::fg(theme.colors.search_bar_border));
        print!("│");

        let used = match line {
            HelpLine::Blank => 0,
            HelpLine::Entry(k, d) => {
                let key_col = KEY_COL.max(k.chars().count() + 1);
                print!("{}", " ".repeat(HPAD));
                print!("{}{k}", Theme::fg(theme.colors.active_session_fg));
                print!("{}", " ".repeat(key_col - k.chars().count()));
                print!(
                    "{}{}{d}{}",
                    Theme::dim(),
                    Theme::fg(theme.colors.text_dim),
                    Theme::reset()
                );
                HPAD + key_col + d.chars().count()
            }
            HelpLine::Note(n) => {
                let pad = inner.saturating_sub(n.chars().count()) / 2;
                print!("{}", " ".repeat(pad));
                print!(
                    "{}{}{n}{}",
                    Theme::dim(),
                    Theme::fg(theme.colors.text_dim),
                    Theme::reset()
                );
                pad + n.chars().count()
            }
        };

        print!("{}", " ".repeat(inner.saturating_sub(used)));
        print!("{}", Theme::fg(theme.colors.search_bar_border));
        print!("│");
        print!("{}", Theme::reset());
    }

    position_cursor(top + 1 + LINES.len(), left);
    print!("{}", Theme::fg(theme.colors.search_bar_border));
    print!("└{}┘", "─".repeat(inner));
    print!("{}", Theme::reset());
}
