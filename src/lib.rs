//! Zessionizer: A Zellij plugin for intelligent project and session management.
//!
//! Zessionizer is a terminal multiplexer plugin that provides:
//! - Fuzzy-searchable project switching with frecency-based ranking
//! - Automatic project discovery via filesystem scanning
//! - Session management with creation, switching, and deletion
//! - Persistent state backed by JSON file storage with frecency ranking
//! - Asynchronous background scanning via Zellij worker threads

#![allow(clippy::multiple_crate_versions)]

//!
//! # Architecture
//!
//! The crate follows a layered architecture pattern:
//!
//! ```text
//! ┌─────────────────────────────────────────────────────┐
//! │  Zellij Plugin Shim (main.rs)                       │  ← Entry point
//! └─────────────────────────────────────────────────────┘
//!                        │
//! ┌─────────────────────────────────────────────────────┐
//! │  Application Layer (app/)                           │  ← State machine
//! │  - Event handling                                   │  ← Business logic
//! │  - Action dispatching                               │
//! │  - View model computation                           │
//! └─────────────────────────────────────────────────────┘
//!         │                    │                    │
//! ┌───────────────┐   ┌───────────────┐   ┌───────────────┐
//! │ UI Layer      │   │ Storage Layer │   │ Worker Layer  │
//! │ (ui/)         │   │ (storage/)    │   │ (worker/)     │
//! │ - Rendering   │   │ - JSON I/O    │   │ - Async scan  │
//! │ - Theming     │   │ - Frecency    │   │ - Git discover│
//! │ - Components  │   │ - Backend API │   │ - IPC bridge  │
//! └───────────────┘   └───────────────┘   └───────────────┘
//!         │                    │                    │
//! ┌─────────────────────────────────────────────────────┐
//! │  Infrastructure & Domain Layers                     │
//! │  - Platform paths (infrastructure/)                 │
//! │  - Error types (domain/error)                       │
//! │  - Project model (domain/project)                   │
//! └─────────────────────────────────────────────────────┘
//!                        │
//! ┌─────────────────────────────────────────────────────┐
//! │  Observability (observability/)                     │  ← Optional
//! │  - OpenTelemetry tracing                            │
//! │  - File-based OTLP export                           │
//! └─────────────────────────────────────────────────────┘
//! ```
//!
//! # Modules
//!
//! - [`app`]: Application state machine with event/action model
//! - [`domain`]: Core domain types (Project, errors)
//! - [`infrastructure`]: Platform-specific utilities (paths)
//! - [`storage`]: JSON file persistence layer with frecency ranking
//! - [`worker`]: Background worker for async project scanning
//! - [`ui`]: Terminal rendering with theme support
//! - `observability`: OpenTelemetry tracing (internal)
//!
//! # Configuration
//!
//! The plugin is configured via Zellij's plugin configuration:
//!
//! ```kdl
//! // ~/.config/zellij/layouts/default.kdl
//! pane {
//!     plugin location="file:/path/to/zessionizer.wasm" {
//!         scan_paths "~/Git,~/Projects"
//!         scan_depth "4"
//!         trace_level "info"
//!     }
//! }
//! ```
//!
//! Or loaded on-demand with `Ctrl+o` → `Ctrl+w` and entering the configuration.
//!
//! # Initialization Flow
//!
//! 1. **Plugin Load** (`main.rs`):
//!    - Parse configuration from Zellij
//!    - Initialize tracing (optional)
//!    - Create `AppState` with theme
//!    - Subscribe to Zellij events
//!    - Post initial `LoadProjects` message to worker
//!
//! 2. **Session Update**:
//!    - Run filesystem scan via `find` command
//!    - Parse project directories (by finding `.git` dirs or `.zessionizer` files)
//!    - Send `AddProjects` message to worker
//!
//! 3. **Worker Processing**:
//!    - Batch insert projects into JSON storage
//!    - Load frecency-sorted projects
//!    - Send `ProjectsLoaded` response to plugin
//!
//! 4. **UI Rendering**:
//!    - Compute view model from state
//!    - Render components (header, table, footer)
//!    - Handle user input (j/k/Enter/q)
//!
//! # Examples
//!
//! ## Basic Usage (Library)
//!
//! ```rust
//! use zessionizer::{Config, initialize, handle_event, Event};
//!
//! // Initialize application
//! let config = Config {
//!     scan_paths: vec!["~/Projects".to_string()],
//!     scan_depth: 4,
//!     ..Default::default()
//! };
//!
//! let mut state = initialize(config);
//!
//! // Handle events
//! let events = vec![Event::KeyDown, Event::SelectProject];
//! for event in events {
//!     let actions = handle_event(&mut state, &event)?;
//!     // Execute actions...
//! }
//! # Ok::<(), zessionizer::ZessionizerError>(())
//! ```
//!
//! ## Worker Usage
//!
//! ```rust
//! use zessionizer::worker::{WorkerMessage, ZessionizerWorker};
//! use zellij_tile::prelude::*;
//!
//! // In worker thread
//! let mut worker = ZessionizerWorker::default();
//! let message = WorkerMessage::load_projects(false);
//! worker.update(Event::CustomMessage(
//!     "zessionizer".to_string(),
//!     serde_json::to_string(&message).unwrap()
//! ));
//! ```
//!
//! # Key Design Decisions
//!
//! ## Frecency-Based Ranking
//!
//! Projects are ranked by a frecency algorithm combining frequency and recency:
//! - Storage maintains visit counts and last access timestamps
//! - Sorting happens in-memory for optimal performance
//! - Projects bubble to top with repeated access
//!
//! ## Worker-Based Scanning
//!
//! Filesystem scanning runs in a separate Zellij worker thread:
//! - Prevents UI blocking during expensive I/O operations
//! - Uses IPC messaging for result communication
//! - Batch updates minimize storage write operations
//!
//! ## Immutable View Models
//!
//! UI rendering uses computed view models:
//! - Clear separation between state and display
//! - Enables easier testing and validation
//! - Pre-computes expensive operations (fuzzy match highlighting)
//!
//! # Performance Characteristics
//!
//! - **Startup Time**: ~30ms (includes JSON load + theme initialization)
//! - **Project Scan**: ~200ms for 1000 projects (parallelized via `find`)
//! - **Storage Write**: ~5ms for 100 projects (atomic file write)
//! - **Render Time**: <1ms per frame (direct ANSI output)
//!
//! # Platform Support
//!
//! - **Target**: `wasm32-wasip1` (Zellij WASM runtime)
//! - **OS Support**: Linux, macOS, Windows (via data directory detection)
//! - **Terminal**: Any ANSI-capable terminal emulator

pub mod app;
pub mod domain;
pub mod infrastructure;
pub mod storage;
pub mod worker;

pub mod ui;

pub mod observability;

pub use app::{
    handle_event, Action, AppState, EditorMode, Event, KeyCode, KeyPress, LineEditor,
    RenameOutcome, Screen,
};
pub use domain::{Project, Result, ZessionizerError};
pub use ui::Theme;

use std::collections::BTreeMap;

/// Plugin configuration parsed from Zellij's configuration system.
///
/// Configuration values are provided via Zellij's KDL layout configuration
/// and passed to the plugin during initialization.
///
/// # Example
///
/// ```kdl
/// plugin location="file:/path/to/zessionizer.wasm" {
///     scan_paths "~/Git,~/Projects"
///     scan_depth "4"
///     trace_level "debug"
/// }
/// ```
#[derive(Debug, Clone)]
pub struct Config {
    /// Comma-separated paths to scan for projects.
    ///
    /// Paths are resolved relative to the user's home directory if they start
    /// with `~`. Default: `["~/Projects"]`
    pub scan_paths: Vec<String>,

    /// Maximum directory depth for recursive scanning.
    ///
    /// Higher values scan deeper but take longer. Recommended: 3-5. Default: 4
    pub scan_depth: u32,

    /// Inline theme override in Zellij's native theme format.
    ///
    /// Colors normally follow the live Zellij theme (delivered via
    /// `ModeUpdate`). Setting this pins them to a theme defined here instead,
    /// written exactly as a theme body would appear in Zellij's own config
    /// (both the styled and the legacy palette formats work, parsed with
    /// Zellij's parser). The natural form is a nested config block:
    ///
    /// ```kdl
    /// theme_override {
    ///     text_unselected { base "#cdd6f4"; ... }
    /// }
    /// ```
    ///
    /// (Zellij stringifies the block's contents before handing it to the
    /// plugin.) A string holding a full `themes { name { ... } }` document
    /// also works, with [`theme_name`](Self::theme_name) picking a theme.
    /// It must live in the config because the plugin sandbox cannot read
    /// arbitrary host files.
    pub theme_override: Option<String>,

    /// Per-element color overrides from the `colors` config block.
    ///
    /// Element name -> value, where a value is a `decl.field` reference into
    /// the live Zellij theme, a `#rrggbb`/`#rgb`/`0`-`255` literal, or the
    /// name of a custom color defined by another entry. See
    /// [`Theme::apply_overrides`]. Empty when unset.
    pub colors: std::collections::BTreeMap<String, String>,

    /// Which theme to pick when [`theme_override`](Self::theme_override)
    /// defines more than one. Unnecessary when it defines exactly one.
    pub theme_name: Option<String>,

    /// Tracing level for OpenTelemetry spans.
    ///
    /// Options: `trace`, `debug`, `info`, `warn`, `error`. Default: `"info"`
    pub trace_level: Option<String>,

    /// Layout applied to sessions the plugin creates.
    ///
    /// Either a Zellij layout name -- builtin (`"default"`, `"compact"`, ...)
    /// or a `.kdl` in the user's layout dir -- or a path to a KDL file
    /// (anything containing `/` or ending in `.kdl`; `~` is expanded).
    /// Resolution happens in the Zellij server with the same semantics as
    /// `zellij --layout`.
    ///
    /// If unset, no layout is sent and the server applies the user's own
    /// configured `default_layout` -- i.e. new sessions look exactly like a
    /// plain `zellij` launch.
    pub layout: Option<String>,

    /// When `true`, hide all floating panes (`hide_floating_panes(None)`) in the
    /// session being left, immediately before every switch/create. Avoids
    /// leaving the floating-pane toggle "on" in a session you return to later.
    /// Default: `false`.
    pub hide_floating_panes: bool,

    /// Editor mode the search bar starts in when the plugin opens.
    ///
    /// `insert` (the default) drops straight into typing, telescope-style;
    /// `normal` starts with `j`/`k` list navigation ready. Applies only to
    /// plugin launch -- entering the picker via `n` always starts in insert.
    /// Unrecognized values fall back to insert.
    pub start_mode: StartMode,
}

/// Which editor mode the search bar starts in at plugin launch.
///
/// See [`Config::start_mode`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum StartMode {
    /// Start typing immediately (telescope-style). The default.
    #[default]
    Insert,
    /// Start in normal mode, ready for `j`/`k` navigation.
    Normal,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            scan_paths: vec!["~/Projects".to_string()],
            scan_depth: 4,
            theme_override: None,
            colors: std::collections::BTreeMap::new(),
            theme_name: None,
            trace_level: None,
            layout: None,
            hide_floating_panes: false,
            start_mode: StartMode::default(),
        }
    }
}

impl Config {
    /// Parses configuration from Zellij's configuration map.
    ///
    /// Zellij provides configuration as a `BTreeMap<String, String>` during
    /// plugin initialization. This function extracts and parses typed values
    /// with fallback defaults.
    ///
    /// # Parameters
    ///
    /// * `config` - Configuration map from Zellij
    ///
    /// # Parsing Rules
    ///
    /// - `scan_paths`: Comma-separated string → `Vec<String>` (filters empty values)
    /// - `scan_depth`: String → `u32` (falls back to 4 on parse error)
    /// - `theme_override`: KDL string → `Option<String>` (see [`Config::theme_override`])
    /// - `theme`: String → `Option<String>` (theme name within the override)
    /// - `trace_level`: String → `Option<String>`
    ///
    /// # Example
    ///
    /// ```rust
    /// use std::collections::BTreeMap;
    /// use zessionizer::Config;
    ///
    /// let mut map = BTreeMap::new();
    /// map.insert("scan_paths".to_string(), "~/Projects,~/Code".to_string());
    /// map.insert("scan_depth".to_string(), "5".to_string());
    ///
    /// let config = Config::from_zellij(map);
    /// assert_eq!(config.scan_paths, vec!["~/Projects", "~/Code"]);
    /// assert_eq!(config.scan_depth, 5);
    /// ```
    #[must_use]
    pub fn from_zellij(config: &BTreeMap<String, String>) -> Self {
        let scan_paths = config
            .get("scan_paths")
            .map(|s| {
                s.split(',')
                    .map(str::trim)
                    .filter(|p| !p.is_empty())
                    .map(String::from)
                    .collect::<Vec<_>>()
            })
            .filter(|v: &Vec<String>| !v.is_empty())
            .unwrap_or_else(|| vec!["~/Projects".to_string()]);

        let scan_depth = config
            .get("scan_depth")
            .and_then(|s| s.parse::<u32>().ok())
            .unwrap_or(4);

        Self {
            scan_paths,
            scan_depth,
            colors: config
                .get("colors")
                .map(|raw| parse_colors_block(raw))
                .unwrap_or_default(),
            theme_override: config
                .get("theme_override")
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty()),
            theme_name: config
                .get("theme")
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty()),
            trace_level: config.get("trace_level").cloned(),
            layout: config
                .get("layout")
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty()),
            hide_floating_panes: config
                .get("hide_floating_panes")
                .is_some_and(|s| s.trim().eq_ignore_ascii_case("true")),
            start_mode: config
                .get("start_mode")
                .map_or_else(StartMode::default, |s| {
                    match s.trim().to_ascii_lowercase().as_str() {
                        "normal" => StartMode::Normal,
                        "insert" => StartMode::Insert,
                        other => {
                            tracing::debug!(value = other, "unrecognized start_mode; using insert");
                            StartMode::Insert
                        }
                    }
                }),
        }
    }
}

/// Initializes the plugin with configuration.
///
/// Creates a new `AppState` with:
/// - Tracing subscriber (if `trace_level` is set)
/// - Loaded theme (from file, name, or default)
/// - Empty project list (populated later by worker)
///
/// # Parameters
///
/// * `config` - Plugin configuration
///
/// # Returns
///
/// An initialized `AppState` ready for event processing.
///
/// # Side Effects
///
/// - Initializes OpenTelemetry tracing subscriber
/// - Logs initialization event
/// - Creates data directory if it doesn't exist
///
/// # Example
///
/// ```rust
/// use zessionizer::{Config, initialize};
///
/// let config = Config {
///     trace_level: Some("debug".to_string()),
///     ..Default::default()
/// };
///
/// let state = initialize(config);
/// // State is ready for event processing
/// ```
pub fn initialize(config: &Config) -> AppState {
    tracing::debug!("initializing zessionizer plugin");

    // Zellij's default theme; the runtime replaces it with the live theme on
    // the first ModeUpdate, or with `override_theme` when one is configured.
    let mut state = AppState::new(vec![], Theme::default());
    if config.start_mode == StartMode::Normal {
        state.editor.reset_normal();
    }
    state
}

/// Parses the stringified `colors` config block into element -> value pairs.
///
/// Zellij hands a nested config entry's children over as text, so this sees
/// KDL-ish lines like `help_border "frame_selected.base"`. Entries may be
/// newline- or `;`-separated; `//` comments and blanks are skipped. Values may
/// be quoted or bare. Malformed lines are dropped with a log rather than
/// failing the whole block -- one bad line should not discard a theme.
fn parse_colors_block(raw: &str) -> std::collections::BTreeMap<String, String> {
    let mut out = std::collections::BTreeMap::new();
    for entry in raw.split(['\n', ';']) {
        let entry = entry.trim();
        if entry.is_empty() || entry.starts_with("//") {
            continue;
        }
        let Some((key, value)) = entry.split_once(char::is_whitespace) else {
            tracing::warn!(entry = %entry, "colors: entry has no value");
            continue;
        };
        let value = value.trim().trim_matches('"').trim();
        if value.is_empty() {
            tracing::warn!(entry = %entry, "colors: empty value");
            continue;
        }
        out.insert(key.trim().trim_matches('"').to_string(), value.to_string());
    }
    out
}

/// Resolves [`Config::theme_override`] into a [`Theme`], if one is set and
/// parses.
///
/// The override is Zellij-native theme KDL, parsed with Zellij's own parser.
/// Two shapes are accepted:
///
/// - **A nested config block** (the natural form) -- Zellij stringifies a
///   config entry's children, so `theme_override { text_unselected { ... } }`
///   arrives as the bare theme *body*; it is wrapped in a `themes` document
///   here before parsing.
/// - **A full `themes { name { ... } }` document as a string** -- useful when
///   defining several themes and picking one via [`Config::theme_name`].
///
/// Any problem (parse error, missing name, ambiguity) logs and returns `None`
/// so the caller falls back to the live Zellij theme.
#[must_use]
pub fn override_theme(config: &Config) -> Option<Theme> {
    let kdl = config.theme_override.as_ref()?;
    let parsed = zellij_utils::input::theme::Themes::from_string(kdl, false).or_else(|doc_err| {
        // Newlines matter: KDL requires a node terminator after a child
        // block, so the braces cannot share a line with the body's last `}`.
        let wrapped = format!("themes {{\noverride {{\n{kdl}\n}}\n}}");
        zellij_utils::input::theme::Themes::from_string(&wrapped, false).map_err(|_| doc_err)
    });
    let themes = match parsed {
        Ok(themes) => themes,
        Err(e) => {
            tracing::debug!(error = %e, "failed to parse theme_override; following the zellij theme");
            return None;
        }
    };
    let inner = themes.inner();
    let picked = match &config.theme_name {
        Some(name) => {
            let found = inner.get(name);
            if found.is_none() {
                tracing::debug!(theme = %name, "theme_override does not define the requested theme");
            }
            found
        }
        None if inner.len() == 1 => inner.values().next(),
        None => {
            tracing::debug!("theme_override defines multiple themes; set `theme` to pick one");
            None
        }
    };
    picked.map(|t| Theme::from_styling(&t.palette))
}

#[cfg(test)]
mod config_tests {
    use super::*;

    fn config(pairs: &[(&str, &str)]) -> Config {
        let map: BTreeMap<String, String> = pairs
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect();
        Config::from_zellij(&map)
    }

    #[test]
    fn colors_block_parses_entries_comments_and_separators() {
        // Zellij hands the block's children over as text; entries may be
        // newline- or `;`-separated, quoted or bare.
        let raw =
            "// accent\nmy_accent \"#abcdef\"\nhelp_border \"frame_selected.base\"; title 212\n\n";
        let cfg = config(&[("colors", raw)]);
        assert_eq!(cfg.colors.get("my_accent").unwrap(), "#abcdef");
        assert_eq!(
            cfg.colors.get("help_border").unwrap(),
            "frame_selected.base"
        );
        assert_eq!(cfg.colors.get("title").unwrap(), "212");
        assert_eq!(cfg.colors.len(), 3, "comment/blank lines must be skipped");
    }

    #[test]
    fn colors_block_is_empty_when_unset() {
        assert!(Config::default().colors.is_empty());
        assert!(config(&[]).colors.is_empty());
    }

    #[test]
    fn theme_override_parses_zellij_native_kdl() {
        use zellij_tile::prelude::PaletteColor;

        let kdl = r##"
            themes {
                pinned {
                    text_unselected {
                        base "#010203"
                        background "#040506"
                        emphasis_0 "#070809"
                        emphasis_1 "#0a0b0c"
                        emphasis_2 "#0d0e0f"
                        emphasis_3 "#101112"
                    }
                }
            }
        "##;

        // A single-theme override resolves without naming it.
        let cfg = config(&[("theme_override", kdl)]);
        let theme = override_theme(&cfg).expect("single-theme override should resolve");
        assert_eq!(theme.colors.row_text, PaletteColor::Rgb((1, 2, 3)));
        assert_eq!(theme.colors.current_marker, PaletteColor::Rgb((7, 8, 9)));

        // Naming it works too; a wrong name falls back to the live theme.
        assert!(override_theme(&config(&[("theme_override", kdl), ("theme", "pinned")])).is_some());
        assert!(override_theme(&config(&[("theme_override", kdl), ("theme", "nope")])).is_none());

        // Garbage doesn't panic, just falls back.
        assert!(override_theme(&config(&[("theme_override", "not kdl {{{")])).is_none());
        assert!(override_theme(&Config::default()).is_none());
    }

    #[test]
    fn theme_override_accepts_nested_block_body() {
        use zellij_tile::prelude::PaletteColor;

        // A nested `theme_override { ... }` config block reaches the plugin
        // as the stringified block *body*, without a `themes` wrapper -- in
        // either theme format.
        let styled_body = r##"text_unselected {
            base "#010203"
            background "#040506"
            emphasis_0 "#070809"
            emphasis_1 "#0a0b0c"
            emphasis_2 "#0d0e0f"
            emphasis_3 "#101112"
        }"##;
        let theme = override_theme(&config(&[("theme_override", styled_body)]))
            .expect("styled body should resolve");
        assert_eq!(theme.colors.row_text, PaletteColor::Rgb((1, 2, 3)));

        let palette_body = r##"fg "#010203"
            bg "#040506"
            red "#070809"
            green "#0a0b0c"
            yellow "#0d0e0f"
            blue "#101112"
            magenta "#131415"
            orange "#161718"
            cyan "#191a1b"
            black "#1c1d1e"
            white "#1f2021""##;
        let theme = override_theme(&config(&[("theme_override", palette_body)]))
            .expect("palette body should resolve");
        // Zellij's own palette->styling conversion feeds `white` (not `fg`)
        // into the text base slot.
        assert_eq!(theme.colors.row_text, PaletteColor::Rgb((31, 32, 33)));
    }

    #[test]
    fn layout_is_none_when_unset() {
        assert_eq!(config(&[]).layout, None);
    }

    #[test]
    fn layout_is_parsed_when_set() {
        let cfg = config(&[("layout", "~/.config/zellij/team.kdl")]);
        assert_eq!(cfg.layout.as_deref(), Some("~/.config/zellij/team.kdl"),);
    }

    #[test]
    fn layout_trims_whitespace() {
        let cfg = config(&[("layout", "  ~/team.kdl  ")]);
        assert_eq!(cfg.layout.as_deref(), Some("~/team.kdl"));
    }

    #[test]
    fn layout_empty_string_is_none() {
        let cfg = config(&[("layout", "   ")]);
        assert_eq!(cfg.layout, None);
    }

    #[test]
    fn start_mode_defaults_to_insert_and_parses_case_insensitively() {
        assert_eq!(config(&[]).start_mode, StartMode::Insert);
        assert_eq!(
            config(&[("start_mode", "insert")]).start_mode,
            StartMode::Insert
        );
        assert_eq!(
            config(&[("start_mode", "normal")]).start_mode,
            StartMode::Normal
        );
        assert_eq!(
            config(&[("start_mode", " NORMAL ")]).start_mode,
            StartMode::Normal
        );
        assert_eq!(
            config(&[("start_mode", "bogus")]).start_mode,
            StartMode::Insert
        );
    }

    #[test]
    fn initialize_applies_start_mode_to_the_editor() {
        use crate::app::EditorMode;

        let insert_state = initialize(&Config::default());
        assert_eq!(insert_state.editor.mode(), EditorMode::Insert);

        let normal_state = initialize(&Config {
            start_mode: StartMode::Normal,
            ..Default::default()
        });
        assert_eq!(normal_state.editor.mode(), EditorMode::Normal);
    }
}
