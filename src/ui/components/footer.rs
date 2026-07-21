//! Footer component renderer.
//!
//! Renders the footer as a short dim hint line ("? help", the rename prompt's
//! keys, warnings). Kept minimal by design -- the full keybinding reference
//! lives behind the `?` help overlay, and the mode badge lives in the search
//! bar.

use crate::ui::helpers::{position_cursor, H_PAD};
use crate::ui::theme::Theme;
use crate::ui::viewmodel::FooterInfo;

/// Renders the footer hint line at the specified row, left-aligned and
/// dimmed, padded to the content width (truncated if it would overflow).
///
/// Returns the next available row position (row + 1).
pub fn render_footer(row: usize, footer: &FooterInfo, theme: &Theme, cols: usize) -> usize {
    let width = cols.saturating_sub(2 * H_PAD);
    position_cursor(row, H_PAD + 1);
    print!("{}", Theme::dim());
    print!("{}", Theme::fg(theme.colors.footer_text));

    let text: String = footer.text.chars().take(width.saturating_sub(1)).collect();
    print!(" {text}");
    let used = 1 + text.chars().count();

    print!("{}", " ".repeat(width.saturating_sub(used)));
    print!("{}", Theme::reset());
    row + 1
}
