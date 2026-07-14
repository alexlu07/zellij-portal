//! Search bar component renderer.
//!
//! This module renders the search input box: a bordered frame containing the
//! prompt, the query text with the vim cursor, and the colored mode badge
//! right-aligned inside the box.

use crate::ui::helpers::position_cursor;
use crate::ui::theme::Theme;
use crate::ui::viewmodel::{ModeBadge, SearchBarInfo};

/// Horizontal margin for the search box (spaces on left and right).
const SEARCH_BOX_MARGIN: usize = 1;

/// Renders the search input box at the specified row.
///
/// Displays a 3-line bordered box containing the query text and, right-aligned
/// on the same line, the colored mode badge:
///
/// ```text
/// [margin] ┌────────────────────────┐ [margin]
/// [margin] │ > query▏      NORMAL │ [margin]
/// [margin] └────────────────────────┘ [margin]
/// ```
///
/// The box width is `cols - (2 * SEARCH_BOX_MARGIN)`; the inner content width
/// is `box_width - 2` (borders). The text area ends where the badge begins;
/// the cursor overlay is clamped to the text area.
///
/// Returns the next available row position (row + 3).
pub fn render_search_bar(row: usize, search: &SearchBarInfo, theme: &Theme, cols: usize) -> usize {
    let box_width = cols.saturating_sub(SEARCH_BOX_MARGIN * 2);
    let inner_width = box_width.saturating_sub(2);

    position_cursor(row, 1);
    print!("{}", " ".repeat(SEARCH_BOX_MARGIN));
    print!("{}", Theme::fg(&theme.colors.search_bar_border));
    print!("┌{}┐", "─".repeat(inner_width));
    print!("{}", Theme::reset());

    // Query line: prompt + text, padded up to the badge, then the badge.
    let badge = format!(" {} ", search.mode.label());
    let badge_width = badge.chars().count();
    let text_area = inner_width.saturating_sub(badge_width);

    let search_text = format!("{}{}", search.prefix, search.query);
    let text_len = search_text.chars().count().min(text_area);
    let shown: String = search_text.chars().take(text_area).collect();

    position_cursor(row + 1, 1);
    print!("{}", " ".repeat(SEARCH_BOX_MARGIN));
    print!("{}", Theme::fg(&theme.colors.search_bar_border));
    print!("│");
    print!("{}", Theme::fg(&theme.colors.text_normal));
    print!("{shown}");
    print!("{}", " ".repeat(text_area.saturating_sub(text_len)));
    print!("{}", Theme::bold());
    print!("{}", Theme::fg(&theme.colors.mode_badge_fg));
    print!("{}", Theme::bg(badge_bg(search.mode, theme)));
    print!("{badge}");
    print!("{}", Theme::reset());
    print!("{}", Theme::fg(&theme.colors.search_bar_border));
    print!("│");
    print!("{}", Theme::reset());

    render_cursor(row + 1, search, text_area);

    position_cursor(row + 2, 1);
    print!("{}", " ".repeat(SEARCH_BOX_MARGIN));
    print!("{}", Theme::fg(&theme.colors.search_bar_border));
    print!("└{}┘", "─".repeat(inner_width));
    print!("{}", Theme::reset());

    row + 3
}

/// Background color for a mode badge.
fn badge_bg(mode: ModeBadge, theme: &Theme) -> &str {
    match mode {
        ModeBadge::Normal => &theme.colors.mode_normal_bg,
        ModeBadge::Insert => &theme.colors.mode_insert_bg,
        ModeBadge::Visual => &theme.colors.mode_visual_bg,
        ModeBadge::Replace => &theme.colors.mode_replace_bg,
        ModeBadge::Rename => &theme.colors.mode_rename_bg,
    }
}

/// Overlays the editor cursor (and any visual selection) on the already-drawn
/// query line.
///
/// In visual mode the whole selected span is reverse-highlighted. Otherwise a
/// single cursor cell is drawn: a reverse-video block in normal/replace mode,
/// or a thin vertical bar (`▏`) for the insert-mode caret. `text_area` is the
/// width available for text (the badge occupies the rest); overlays past it
/// are skipped rather than drawn over the badge.
fn render_cursor(row: usize, search: &SearchBarInfo, text_area: usize) {
    // First content column inside the box: MARGIN spaces, then the "│" border.
    let content_start = SEARCH_BOX_MARGIN + 2; // 1-indexed column of the first inner cell
    let prefix_len = search.prefix.chars().count();

    if let Some((start, end)) = search.selection {
        for idx in start..=end {
            let cell = prefix_len + idx;
            if cell >= text_area {
                break;
            }
            let ch = search.query.chars().nth(idx).unwrap_or(' ');
            position_cursor(row, content_start + cell);
            print!("\u{1b}[7m{ch}\u{1b}[0m");
        }
        return;
    }

    let cell = prefix_len + search.cursor;
    if cell >= text_area {
        return; // cursor scrolled past the visible text area; skip overlay
    }
    position_cursor(row, content_start + cell);

    if search.block_cursor {
        let ch = search.query.chars().nth(search.cursor).unwrap_or(' ');
        print!("\u{1b}[7m{ch}\u{1b}[0m");
    } else {
        // Insert-mode caret: a thin vertical bar sitting before the next char.
        print!("\u{258f}");
    }
}
