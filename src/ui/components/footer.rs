//! Footer component renderer.
//!
//! Renders the footer as a colored mode badge (` NORMAL `, vim-statusline
//! style) followed by a short dim hint. Kept minimal by design -- the full
//! keybinding reference lives behind the `?` help overlay.

use crate::ui::helpers::position_cursor;
use crate::ui::theme::Theme;
use crate::ui::viewmodel::{FooterInfo, FooterMode};

/// Renders the footer at the specified row.
///
/// Layout (left-aligned):
///
/// ```text
///  NORMAL   ? help
/// ^badge^   ^hint (dim)
/// ```
///
/// The badge is the mode name on a per-mode background color; the hint text
/// follows after two spaces. The line is padded to the terminal width and
/// truncated if it would overflow.
///
/// Returns the next available row position (row + 1).
pub fn render_footer(row: usize, footer: &FooterInfo, theme: &Theme, cols: usize) -> usize {
    let badge_bg = match footer.mode {
        FooterMode::Normal => &theme.colors.mode_normal_bg,
        FooterMode::Insert => &theme.colors.mode_insert_bg,
        FooterMode::Visual => &theme.colors.mode_visual_bg,
        FooterMode::Replace => &theme.colors.mode_replace_bg,
        FooterMode::Rename => &theme.colors.mode_rename_bg,
    };
    let badge = format!(" {} ", footer.mode.label());

    position_cursor(row, 1);
    print!("{}", Theme::bold());
    print!("{}", Theme::fg(&theme.colors.mode_badge_fg));
    print!("{}", Theme::bg(badge_bg));
    print!("{badge}");
    print!("{}", Theme::reset());

    let mut used = badge.chars().count();
    if !footer.text.is_empty() && used + 2 < cols {
        let text: String = footer.text.chars().take(cols - used - 2).collect();
        print!("{}  {text}", Theme::fg(&theme.colors.text_dim));
        used += 2 + text.chars().count();
    }
    print!("{}", " ".repeat(cols.saturating_sub(used)));
    print!("{}", Theme::reset());
    row + 1
}
