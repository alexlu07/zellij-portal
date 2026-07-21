//! Composable UI component renderers.
//!
//! This module provides specialized rendering components for different UI
//! elements, following a component-based architecture. Each component is
//! responsible for rendering a specific part of the interface.
//!
//! # Components
//!
//! - [`header`]: Title bar with branding
//! - [`footer`]: Mode badge + short hint
//! - [`search`]: Search input box (border, query text)
//! - [`table`]: Project/session list rows (name, path)
//! - [`empty`]: Empty state message for no items
//! - [`help`]: Full-screen keybinding reference (`?` overlay)
//!
//! # Layout
//!
//! [`render_search_mode`] draws the single full layout (the search bar is
//! always present in the telescope model); [`render_help_overlay`] replaces
//! it entirely while the `?` reference is open.

mod empty;
mod footer;
mod header;
mod help;
mod search;
mod table;

pub use empty::render_empty_state;
pub use help::render_help_overlay;

use crate::ui::helpers::{position_cursor, H_PAD};
use crate::ui::theme::Theme;
use crate::ui::viewmodel::{SearchBarInfo, UIViewModel};

use footer::render_footer;
use header::render_header;
use search::render_search_bar;
use table::render_table_rows;

/// Renders a horizontal border line at the specified row.
///
/// Used to separate UI sections (header/table, table/footer).
///
/// # Parameters
///
/// * `row` - Row position to render the border (1-indexed)
/// * `color` - Hex color for the border
/// * `cols` - Terminal width in columns
///
/// # Returns
///
/// The next available row position (row + 1)
fn render_border(row: usize, color: zellij_tile::prelude::PaletteColor, cols: usize) -> usize {
    position_cursor(row, H_PAD + 1);
    print!("{}", Theme::fg(color));
    print!("{}", "─".repeat(cols.saturating_sub(2 * H_PAD)));
    print!("{}", Theme::reset());
    row + 1
}

/// Renders the full layout (search bar always present).
///
/// Layout structure:
/// ```text
/// [blank line]
/// [Header]
/// [Border]
/// [Search Bar - 3 lines]
/// [Table Rows]
/// [Blank padding to fill screen]
/// [Border]
/// [Footer]
/// ```
///
/// # Parameters
///
/// * `vm` - View model with display items and metadata
/// * `search` - Search bar information (query text)
/// * `theme` - Active color theme
/// * `cols` - Terminal width in columns
/// * `rows` - Terminal height in rows
///
/// # Line Accounting
///
/// Reserves 8 lines for chrome (blank, header, 2 borders, search bar [3
/// lines], footer). Fills remaining space with table rows and blank lines.
pub fn render_search_mode(
    vm: &UIViewModel,
    search: &SearchBarInfo,
    theme: &Theme,
    cols: usize,
    rows: usize,
) {
    let mut current_row = 2; // Start at row 2 (skip blank line at row 1)

    current_row = render_header(current_row, &vm.header, theme, cols);
    current_row = render_border(current_row, theme.colors.plugin_border, cols);
    current_row = render_search_bar(current_row, search, theme, cols);
    let _current_row = render_table_rows(current_row, &vm.display_items, theme, cols);

    let footer_start = rows.saturating_sub(1);
    let border_row = footer_start.saturating_sub(1);

    render_border(border_row, theme.colors.plugin_border, cols);
    render_footer(footer_start, &vm.footer, theme, cols);
}
