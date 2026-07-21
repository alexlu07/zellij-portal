# Zessionizer

A **Project Session Manager** for [Zellij](https://zellij.dev) with VIM-like keybindings. Zessionizer provides fuzzy-searchable project switching with intelligent frecency-based ranking, automatic project discovery (Git repositories and `.zessionizer` marker files), and seamless session management.

## Screenshots

<p align="center">
  <img src="assets/projects_mode.png" alt="Projects Mode" width="32%" />
  <img src="assets/search_mode.png" alt="Search Mode" width="32%" />
  <img src="assets/session_mode.png" alt="Sessions Mode" width="32%" />
</p>

<p align="center">
  <em>Projects Mode</em>
  &nbsp;&nbsp;&nbsp;&nbsp;&nbsp;&nbsp;&nbsp;&nbsp;&nbsp;&nbsp;&nbsp;&nbsp;&nbsp;&nbsp;&nbsp;&nbsp;
  <em>Search Mode</em>
  &nbsp;&nbsp;&nbsp;&nbsp;&nbsp;&nbsp;&nbsp;&nbsp;&nbsp;&nbsp;&nbsp;&nbsp;&nbsp;&nbsp;&nbsp;&nbsp;
  <em>Sessions Mode</em>
</p>

## Features

- **Real-time Project Discovery**: Automatically detects new/modified projects via filesystem events
- **Frecency-Based Ranking**: Projects you use frequently and recently appear at the top
- **Fuzzy Search**: Quickly find projects by typing partial names
- **VIM-like Navigation**: Navigate with `j`/`k`, search with `/`, quit with `q`
- **Session Management**: Create, switch, and kill Zellij sessions directly from the plugin
- **Persistent State**: JSON file storage maintains project history and rankings
- **Asynchronous Processing**: Background worker threads keep the UI responsive

## Installation

### Prerequisites

1. **Zellij** (v0.43.1 or later)
2. **Rust toolchain** with WASM support

### Step 1: Install Rust WASM Target

```bash
rustup target add wasm32-wasip1
```

### Step 2: Build and Install Plugin

```bash
# Clone the repository
git clone https://github.com/obaranek/zessionizer.git
cd zessionizer

# Build and install
make install
```

The plugin will be installed to `~/.config/zellij/plugins/zessionizer.wasm`.

## Configuration

Add Zessionizer to your Zellij configuration file at `~/.config/zellij/config.kdl`:

### Basic Configuration

First, define the plugin in the `plugins` section:

```kdl
plugins {
    zessionizer location="file:~/.config/zellij/plugins/zessionizer.wasm" {
        scan_paths "~/Projects"
        cwd "/Users/johndoe"
    }
}
```

Then reference it in your keybindings:

```kdl
keybinds {
    session {
        bind "p" {
            LaunchOrFocusPlugin "zessionizer" {
                floating true
                move_to_focused_tab true
            }
            SwitchToMode "normal"
        }
    }
}
```

### Full Configuration with Options

Define the plugin with all available options:

```kdl
plugins {
    zessionizer location="file:~/.config/zellij/plugins/zessionizer.wasm" {
        // Comma-separated paths to scan for Git repositories
        scan_paths "~/Projects,~/Work,~/Code"

        // Maximum directory depth for recursive scanning (default: 4)
        scan_depth "4"

        // Working directory for the plugin (required)
        cwd "/Users/johndoe"

        // Tracing level for debugging (optional)
        // Options: trace, debug, info, warn, error
        // trace_level "debug"
    }
}
```

Then reference it in your keybindings:

```kdl
keybinds {
    session {
        bind "p" {
            LaunchOrFocusPlugin "zessionizer" {
                floating true
                move_to_focused_tab true
            }
            SwitchToMode "normal"
        }
    }
}
```

### Configuration Options

| Option         | Type   | Default               | Description |
|----------------|--------|-----------------------|-------------|
| `scan_paths`   | String | `"~/Projects"`        | Comma-separated paths to scan for projects (Git repositories and `.zessionizer` marker files) |
| `scan_depth`   | String | `"4"`                 | Maximum directory depth for scanning (1-10 recommended) |
| `cwd`          | String | -                     | Full path of working directory for the plugin. Ex: `/Users/johndoe` |
| `layout`       | String | -                     | Layout for sessions the plugin creates: a Zellij layout name (builtin like `"compact"`, or a `.kdl` in your layout dir) or a path to a KDL file. Unset = your Zellij `default_layout`, exactly like a plain `zellij` launch |
| `colors`       | KDL block | -                  | Per-element color overrides (see below) |
| `theme_override` | KDL block | -                 | Theme body in Zellij's native theme format, pinning the plugin's colors (see below) |
| `theme`        | String | -                     | Which theme to use when `theme_override` is a string defining several themes |
| `start_mode`   | String | `"insert"`            | Editor mode the search bar starts in at launch: `"insert"` (type to filter immediately) or `"normal"` (`j`/`k` navigation ready) |
| `trace_level`  | String | -                     | Tracing level: trace, debug, info, warn, error |

### Theming

Colors follow your **active Zellij theme** automatically (delivered live via
`ModeUpdate`, so theme switches apply without reloading the plugin). To pin
different colors, add a `theme_override` block to the plugin config, written
exactly like a theme body in Zellij's own config — both the styled
(`text_unselected { ... }`) and the legacy palette (`fg`/`bg`/`red`/...)
formats work, parsed by Zellij's own parser:

```kdl
plugin location="..." {
    // ...other options...
    theme_override {
        fg "#cdd6f4"
        bg "#1e1e2e"
        red "#f38ba8"
        green "#a6e3a1"
        yellow "#f9e2af"
        blue "#89b4fa"
        magenta "#f5c2e7"
        orange "#fab387"
        cyan "#94e2d5"
        black "#181825"
        white "#cdd6f4"
    }
}
```

#### Per-element colors

`theme_override` swaps the whole palette. To restyle *one* thing, use the
`colors` block: every element the plugin draws has its own name, and each is
independently settable. Full element reference in [THEMING.md](THEMING.md).

```kdl
plugin location="..." {
    colors {
        // define your own names (anything that isn't an element name)
        my_accent      "#f5c2e7"

        // element -> custom name
        mode_name_bg   "my_accent"
        help_key       "my_accent"

        // element -> live theme reference: keeps following theme switches
        help_border    "list_selected.background"
        row_path       "text_unselected.emphasis_3"

        // element -> literal: #rrggbb, #rgb, or a 0-255 palette index
        current_marker "#ff8800"
        separator      212
    }
}
```

A value is resolved as a **theme reference** if it looks like
`declaration.field` — any of Zellij's own style declarations
(`text_unselected`, `text_selected`, `list_unselected`, `list_selected`,
`table_title`, `table_cell_unselected`, `table_cell_selected`,
`ribbon_unselected`, `ribbon_selected`, `frame_unselected`, `frame_selected`,
`frame_highlight`, `exit_code_success`, `exit_code_error`) paired with `base`,
`background`, or `emphasis_0`–`emphasis_3`. These are re-resolved on every
theme change, so a referenced element still follows your Zellij theme.
Otherwise a leading `#` or a bare `0`-`255` is a literal, and anything else
names a custom color defined elsewhere in the block. Custom definitions must
hold a literal or a reference — they cannot point at other custom names.

Unset elements keep their default, derived from the active theme, so a block
only needs the elements you actually want to change. A key that matches no
element name defines a custom color; if nothing references it, that is logged
as a likely typo.

Element names:

| Group | Names |
|-------|-------|
| Chrome | `plugin_border`, `separator`, `title` |
| Search bar | `search_border`, `search_prompt`, `search_text` |
| Mode badge | `mode_badge_fg`, `mode_normal_bg`, `mode_insert_bg`, `mode_visual_bg`, `mode_replace_bg`, `mode_name_bg` |
| Rows | `row_text`, `row_path`, `row_selected_fg`, `row_selected_bg`, `match_fg`, `match_bg`, `current_marker` |
| Footer / empty | `footer_text`, `empty_text`, `empty_hint` |
| Help overlay | `help_border`, `help_key`, `help_text`, `help_note` |

Both blocks can be combined: `theme_override` decides the base palette and
`colors` adjusts individual elements on top of it.

A string value holding a full `themes { name { ... } }` document also works
(set `theme "name"` to pick one when it defines several). The override must
live in the config rather than a file path: the plugin sandbox cannot read
arbitrary host files.

**See [THEMING.md](THEMING.md)** for the full element table (which theme slot
feeds which part of the UI), an annotated diagram, the `colors` reference, and
complete override examples in both formats.

## Usage

### Opening the Plugin

Press `Alt o` to enter session mode, then press `p` to open Zessionizer.

### Keybindings

#### Global Keybindings (Work in All Modes)

| Key | Action |
|-----|--------|
| `Ctrl+n` | Move down in the list |
| `Ctrl+p` | Move up in the list |

#### Normal Mode

| Key | Action |
|-----|--------|
| `j` / `Down` | Move down in the list |
| `k` / `Up` | Move up in the list |
| `Enter` | Switch to session (Sessions) / create session for directory (picker) |
| `Ctrl+Enter` | Create a pathless session (picker; name prompt) |
| `i` | Insert mode (type to filter) |
| `n` | Open the New Session directory picker |
| `gr` | Rename the highlighted session |
| `gd` | Detach the highlighted session from its directory |
| `ga` | Attach the highlighted session to a directory |
| `K` (Shift+k) | Kill selected session |
| `?` | Keybinding reference overlay |
| `q` | Close plugin |
| `Esc` | Close plugin (Sessions) / back (picker) |

#### Search Mode

| Key | Action |
|-----|--------|
| Any character | Type to filter projects |
| `Backspace` | Delete last character |
| `Enter` | Select project (or exit search if no selection) |
| `Esc` | Exit search mode |
| `/` | Return to search input |

### Workflow

1. **Open Zessionizer**: Press `Alt o` then `p`
2. **Find a Project**:
   - Type `/` to search
   - Type part of the project name (fuzzy matching)
   - Use `Ctrl+n`/`Ctrl+p` to navigate results in search mode
   - Press `Enter` to switch to the selected session
3. **Select Project**: Press `Enter`
   - If a session exists: switches to it
   - If no session exists: creates a new one
   - If in search mode with no results: exits to Project mode
4. **Manage Sessions**: Press `s` to view active sessions
   - Press `K` to kill a session

## How It Works

### Frecency Algorithm

Zessionizer ranks projects using a **frecency** algorithm that combines:

- **Frequency**: How often you access a project
- **Recency**: When you last accessed it

This means your most-used and recently-used projects always appear at the top.

### Project Discovery

Zessionizer automatically discovers projects through real-time filesystem monitoring:

1. **Permission request** - Plugin requests filesystem and command execution permissions on startup
2. **Initial scan** - After permissions granted, scans configured paths for existing projects
3. **Real-time monitoring** - Filesystem events automatically detect new/modified/deleted projects
4. Each scan searches configured paths for:
   - Directories containing a `.git` folder (Git repositories)
   - Directories containing a `.zessionizer` marker file (non-Git projects)
5. Discovered projects are:
   - Stored in a JSON file in Zellij's per-plugin cache dir (the `/cache` mount: `<zellij cache dir>/<plugin-url>/plugin_cache/projects.json`)
   - Ranked by frecency score (frequency + recency)
   - Automatically added without duplicates

**Tip:** To track a non-Git directory as a project, simply create an empty `.zessionizer` file in that directory:
```bash
touch /path/to/your/project/.zessionizer
```

### Session Management

The two screens have distinct verbs: the **Sessions** screen switches (Enter
on a row attaches to that session), the **New Session** picker always
*creates*:

- Enter on a directory with no live session creates one, cwd set to it,
  named by the naming rules below.
- Enter on a directory that already has a live session (matched by path, not
  by name -- renames don't fool it) opens a naming prompt for the *second*
  session, pre-filled with the first free numeric suffix (`foo` -> `foo2`).
  This is how you run several sessions on one project.
- `Ctrl-Enter` creates a **pathless** session: a naming prompt opens
  pre-filled with the current query; the session gets no cwd and no
  directory association. (Requires a terminal that distinguishes Ctrl-Enter
  from Enter -- CSI-u/kitty keyboard protocol.)

The directory association itself is editable from the Sessions screen: `gd`
detaches the highlighted session from its directory (the name stays put and
is never auto-renamed again), `ga` attaches it to a directory picked from
the list. Neither touches the session itself -- a running session's cwd
can't change; this is the plugin's bookkeeping (naming, duplicate
detection, frecency).

### Session Naming

Sessions the plugin creates are named by their directory basename, qualified
with parent components only as far as needed to stay unambiguous (`foo` while
it's alone; `Projects:foo` vs `Code:foo` once two directories named `foo` have
sessions). Zellij forbids `/` in session names, so qualified names use `:`;
the list renders them with `/` for readability.

Names are kept **minimal at all times** by eager renames: opening a second
`foo` immediately renames the first session to its qualified form (via
`zellij action rename-session` for non-current sessions), and killing a twin
shrinks the survivor back. Only *managed* names -- names that equal a trailing
part of the session's own directory path -- are ever touched. A name you chose
yourself with `gr` (or any session renamed outside the plugin, or started
without a directory) is never auto-renamed; other names escalate around it.

`gr` renames any session immediately, current or not. Typed `/` becomes `:`.
A duplicate session (numeric suffix or your own name from the prompt) and a
pathless session are fixed names from birth; `gd` (detach) makes an existing
session's name fixed, and `ga` (attach) puts a session's name back under
management when it matches the attached directory's trailing path.

### Where session names come from

Which sessions exist is read from the **socket directory**, via
`zellij list-sessions`, on every poll. That directory is the filesystem state
defining a session's existence, so it is authoritative and immediate: a rename
shows up in it within ~18ms, with no window in which a session appears under
two names.

This matters because the obvious alternative is wrong. The plugin API's
`get_session_list()` (and the `SessionUpdate` events Zellij pushes) are served
from each server's in-memory `peer_sessions_cache` -- per-server gossip that
lags a rename or kill elsewhere on the host by about a second, and that can
report a renamed session under **both** its old and new name at once. Reading
the socket directory instead removes that entire class of bug rather than
compensating for it: there are no redirect tables, no tombstones, and no
freshness windows anywhere in the plugin. The API is still used for the one
thing only it knows -- which session is the current one.

One Zellij quirk (0.44.x) does survive this. A session's server leaks a
*ghost* cache entry for every name that session has carried, and its rename
validator checks that cache -- so renaming a session back to a former name
(exactly what de-escalation does) is refused with "A session by this name
already exists". Measured against 0.44.3: the ghost never clears on its own
(15 attempts over 6s all refused, while `zellij list-sessions` proved nothing
held the name), and the cache is only rebuilt when a plugin *inside that
session* calls `get_session_list()`. So on a refusal the plugin flushes that
server's cache remotely -- launching Zellij's builtin session-manager
headlessly there via `zellij pipe` (no pane, no prompt) -- and retries exactly
once, which is measurably always enough (the flush returns in ~22ms and the
next attempt succeeds). A rename refused *after* that has some other cause
(e.g. `zellij` not on the server's PATH) that retrying cannot fix, so it is
parked and surfaced as a hint.

## Development

### Building

```bash
make build      # Build the WASM binary
make check      # Verify the code compiles
make clippy     # Run linter
make test       # Run tests
make fmt        # Format code
```

### Project Structure

```
zessionizer/
├── src/
│   ├── main.rs          # Zellij plugin entry point
│   ├── lib.rs           # Library root
│   ├── app/             # Application logic and state machine
│   ├── domain/          # Domain models (Project, errors)
│   ├── infrastructure/  # Platform utilities
│   ├── storage/         # JSON file persistence layer
│   ├── worker/          # Background worker for async operations
│   └── ui/              # Terminal UI rendering
├── Cargo.toml
├── Makefile
└── README.md
```

### Debugging

Enable tracing by adding `trace_level` to your config:

```kdl
LaunchOrFocusPlugin "file:~/.config/zellij/plugins/zessionizer.wasm" {
    floating true
    trace_level "debug"
}
```

Traces are written to `~/.local/share/zessionizer/zessionizer-otlp.json` in OTLP JSON format.

## Uninstalling

```bash
make uninstall
```

To also remove the storage data:

```bash
rm -rf "$HOME/Library/Caches/org.Zellij-Contributors.Zellij"/*/file*zessionizer*   # macOS; on Linux under ~/.cache/zellij
```

## Contributing

Contributions are welcome! Please:

1. Fork the repository
2. Create a feature branch
3. Make your changes
4. Run tests: `make test`
5. Format code: `make fmt`
6. Run linter: `make clippy`
7. Submit a pull request

## License

MIT License - see LICENSE file for details

## Acknowledgments

- [Zellij](https://zellij.dev) - Terminal workspace and multiplexer
- Inspired by [tmux-sessionizer](https://github.com/ThePrimeagen/.dotfiles/blob/master/bin/.local/scripts/tmux-sessionizer) by ThePrimeagen
- Built with [Rust](https://www.rust-lang.org/)
