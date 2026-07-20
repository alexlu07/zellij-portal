//! Search bar component renderer.
//!
//! This module renders the search input box: a bordered frame containing the
//! prompt, the query text with the vim cursor, and the colored mode badge
//! right-aligned inside the box.

use crate::ui::helpers::{position_cursor, H_PAD};
use crate::ui::theme::Theme;
use crate::ui::viewmodel::{ModeBadge, SearchBarInfo};

/// Horizontal margin for the search box (spaces on left and right).
const SEARCH_BOX_MARGIN: usize = H_PAD;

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
/// is `box_width - 2` (borders). The text area ends where the badge begins.
/// When the prompt + query outgrow the text area, the view scrolls
/// horizontally so the cursor is always visible.
///
/// Returns the next available row position (row + 3).
pub fn render_search_bar(row: usize, search: &SearchBarInfo, theme: &Theme, cols: usize) -> usize {
    let box_width = cols.saturating_sub(SEARCH_BOX_MARGIN * 2);
    let inner_width = box_width.saturating_sub(2);

    position_cursor(row, SEARCH_BOX_MARGIN + 1);
    print!("{}", Theme::fg(theme.colors.search_bar_border));
    print!("┌{}┐", "─".repeat(inner_width));
    print!("{}", Theme::reset());

    // Query line: prompt + text, padded up to the badge, then the badge. One
    // column is reserved as a gap so a full-width query never touches the
    // badge.
    let badge = format!(" {} ", search.mode.label());
    let badge_width = badge.chars().count();
    let text_area = inner_width.saturating_sub(badge_width + 1);

    // Scroll the text window so the cursor cell stays visible (the prompt
    // scrolls off with the text, like any single-line input).
    let mut search_text = format!("{}{}", search.prefix, search.query);
    let cursor_cell = search.prefix.chars().count() + search.cursor;
    // The insert-mode caret occupies its own cell, shifting the tail right
    // (`a▏bc`), so the character at the cursor stays visible. Block cursors
    // are overlaid on their cell by `render_cursor` instead.
    if !search.block_cursor && search.selection.is_none() {
        let byte = search_text
            .char_indices()
            .nth(cursor_cell)
            .map_or(search_text.len(), |(i, _)| i);
        search_text.insert(byte, '\u{258f}');
    }
    let offset = cursor_cell.saturating_sub(text_area.saturating_sub(1));
    let shown: String = search_text.chars().skip(offset).take(text_area).collect();
    let text_len = shown.chars().count();

    position_cursor(row + 1, SEARCH_BOX_MARGIN + 1);
    print!("{}", Theme::fg(theme.colors.search_bar_border));
    print!("│");
    print!("{}", Theme::fg(theme.colors.text_normal));
    print!("{shown}");
    print!("{}", " ".repeat(text_area.saturating_sub(text_len)));
    print!(" ");
    print!("{}", Theme::bold());
    print!("{}", Theme::fg(theme.colors.mode_badge_fg));
    print!("{}", Theme::bg(badge_bg(search.mode, theme)));
    print!("{badge}");
    print!("{}", Theme::reset());
    print!("{}", Theme::fg(theme.colors.search_bar_border));
    print!("│");
    print!("{}", Theme::reset());

    render_cursor(row + 1, search, text_area, offset);

    position_cursor(row + 2, SEARCH_BOX_MARGIN + 1);
    print!("{}", Theme::fg(theme.colors.search_bar_border));
    print!("└{}┘", "─".repeat(inner_width));
    print!("{}", Theme::reset());

    row + 3
}

/// Background color for a mode badge.
const fn badge_bg(mode: ModeBadge, theme: &Theme) -> zellij_tile::prelude::PaletteColor {
    match mode {
        ModeBadge::Normal => theme.colors.mode_normal_bg,
        ModeBadge::Insert => theme.colors.mode_insert_bg,
        ModeBadge::Visual => theme.colors.mode_visual_bg,
        ModeBadge::Replace => theme.colors.mode_replace_bg,
        // The name prompt shares the rename badge color (both are "typing a
        // session name", no separate theme slot).
        ModeBadge::Rename | ModeBadge::Name => theme.colors.mode_rename_bg,
    }
}

/// Overlays the editor cursor (and any visual selection) on the already-drawn
/// query line.
///
/// In visual mode the whole selected span is reverse-highlighted. In
/// normal/replace mode a reverse-video block is drawn over the cursor cell.
/// The insert-mode caret needs no overlay: it is embedded in the text itself
/// (see `render_search_bar`). `text_area` is the width available for text (the
/// badge occupies the rest) and `offset` is the horizontal scroll of the text
/// window; overlays outside the visible window are skipped rather than drawn
/// over the badge or borders.
fn render_cursor(row: usize, search: &SearchBarInfo, text_area: usize, offset: usize) {
    // First content column inside the box: MARGIN spaces, then the "│" border.
    let content_start = SEARCH_BOX_MARGIN + 2; // 1-indexed column of the first inner cell
    let prefix_len = search.prefix.chars().count();

    if let Some((start, end)) = search.selection {
        for idx in start..=end {
            let cell = prefix_len + idx;
            if cell < offset {
                continue;
            }
            if cell - offset >= text_area {
                break;
            }
            let ch = search.query.chars().nth(idx).unwrap_or(' ');
            position_cursor(row, content_start + (cell - offset));
            print!("\u{1b}[7m{ch}\u{1b}[0m");
        }
        return;
    }

    if !search.block_cursor {
        return; // insert-mode caret is already embedded in the text
    }
    let cell = prefix_len + search.cursor;
    if cell < offset || cell - offset >= text_area {
        return; // outside the visible window; skip overlay
    }
    position_cursor(row, content_start + (cell - offset));
    let ch = search.query.chars().nth(search.cursor).unwrap_or(' ');
    print!("\u{1b}[7m{ch}\u{1b}[0m");
}
