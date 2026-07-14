//! Table component renderer.
//!
//! This module renders the project/session list as name + path rows (no
//! column header line -- the split is self-evident). It supports selection
//! highlighting and fuzzy match highlighting.

use crate::ui::helpers::{self, position_cursor, H_PAD};
use crate::ui::theme::Theme;
use crate::ui::viewmodel::DisplayItem;

/// Renders all table rows starting at the specified row.
///
/// Iterates through display items and renders each as a table row with proper
/// selection and highlight styling.
///
/// # Parameters
///
/// * `row` - Starting row position for the table (1-indexed)
/// * `items` - List of display items to render
/// * `theme` - Active color theme
/// * `cols` - Terminal width in columns (for padding)
///
/// # Returns
///
/// The next available row position (row + number of items)
pub fn render_table_rows(row: usize, items: &[DisplayItem], theme: &Theme, cols: usize) -> usize {
    let mut current_row = row;
    for item in items {
        if item.gap_before {
            // Horizontal rule between the pinned current session and the
            // results below it. Accent-colored (the theme's separator slot)
            // so the split is clearly visible.
            position_cursor(current_row, H_PAD + 1);
            print!("{}", Theme::fg(theme.colors.separator));
            print!("{}", "─".repeat(cols.saturating_sub(2 * H_PAD)));
            print!("{}", Theme::reset());
            current_row += 1;
        }
        current_row = render_table_row(current_row, item, theme, cols);
    }
    current_row
}

/// Renders a single table row at the specified row position.
///
/// Displays one project/session with:
/// - NAME column (37 chars fixed width, left-aligned)
/// - PATH column (remaining width, left-aligned)
/// - Selection highlighting (full row background)
/// - Fuzzy match highlighting (character ranges)
///
/// # Parameters
///
/// * `row` - Row position to render this item (1-indexed)
/// * `item` - Display item to render
/// * `theme` - Active color theme
/// * `cols` - Terminal width in columns
///
/// # Returns
///
/// The next available row position (row + 1)
///
/// # Layout
///
/// ```text
/// marker (2 chars) NAME (up to 35 chars) PATH (variable) [padding to fill line]
/// ```
///
/// Every row starts with a fixed 2-char marker column (`* ` current session,
/// `~ ` pending rename, spaces otherwise) so names align across rows.
///
/// # Styling Precedence
///
/// 1. Selection background (if `is_selected`)
/// 2. Fuzzy match highlights (unless selected)
/// 3. Normal text color
///
/// The row is padded to fill the entire terminal width to ensure consistent
/// selection background rendering.
fn render_table_row(row: usize, item: &DisplayItem, theme: &Theme, cols: usize) -> usize {
    let width = cols.saturating_sub(2 * H_PAD);
    position_cursor(row, H_PAD + 1);

    if item.is_selected {
        print!("{}", Theme::fg(theme.colors.selection_fg));
        print!("{}", Theme::bg(theme.colors.selection_bg));
    } else {
        print!("{}", Theme::fg(theme.colors.text_normal));
    }

    // Fixed-width marker column: "* " for the current session, "~ " for a
    // queued (pending) rename, spaces otherwise -- so names align across rows.
    // The markers are mutually exclusive (a current row never shows pending).
    let indicator = if item.is_current_session {
        "* "
    } else if item.is_pending_rename {
        "~ "
    } else {
        "  "
    };
    print!("{}", Theme::fg(theme.colors.active_session_fg));
    print!("{indicator}");
    if item.is_selected {
        print!("{}", Theme::fg(theme.colors.selection_fg));
    } else {
        print!("{}", Theme::fg(theme.colors.text_normal));
    }

    if item.highlight_ranges.is_empty() {
        print!("{}", item.name);
    } else {
        helpers::render_highlighted_text(
            &item.name,
            &item.highlight_ranges,
            theme,
            item.is_selected,
        );
    }

    let name_visual_len = item.name.len().min(35) + indicator.len();
    print!("{}", " ".repeat(37_usize.saturating_sub(name_visual_len)));

    if item.path_highlight_ranges.is_empty() {
        print!("{}", item.path);
    } else {
        helpers::render_highlighted_text(
            &item.path,
            &item.path_highlight_ranges,
            theme,
            item.is_selected,
        );
    }
    let path_len = item.path.len();

    let line_len = 37 + path_len;
    let padding = width.saturating_sub(line_len);
    print!("{}", " ".repeat(padding));

    print!("{}", Theme::reset());
    row + 1
}
