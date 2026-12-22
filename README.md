# portal

A telescope-style session manager for [Zellij](https://zellij.dev). Open it over
your workspace, type to fuzzy-find, and jump between project sessions — with a
real vim line editor in the search bar and session names that stay correct on
their own.

```
  ┌────────────────────────────────────────────────┐
  │ > port▏                               INSERT   │
  └────────────────────────────────────────────────┘
    ● portal                    ~/Desktop/Projects
      Projects/portal-notes     ~/Desktop/Projects
      old-portal                ~/Code

    ? help
```

## What it does

- **One search bar, always focused.** Launches straight into insert mode; `Esc`
  gives you normal mode with `j`/`k` navigation. The editor is a genuine vim
  line editor — operators, motions, find, visual, registers, undo.
- **Two screens with distinct verbs.** The Sessions screen *switches*; the
  New Session picker (`n`) *creates*. No guessing which one a keypress meant.
- **Every live session is listed**, including ones started outside the plugin.
  The current session is pinned at the top, marked, and non-selectable — there
  is never a reason to switch to where you already are.
- **Names manage themselves.** Sessions are named after their directory, and
  qualified with parent components only as far as needed to stay unambiguous.
  Open a second `foo` and the first becomes `Projects/foo` immediately; kill one
  and the survivor shrinks back.
- **Path-based discovery.** The picker lists *every* directory under your scan
  paths by full path, so two projects sharing a basename are distinguishable.
- **Colors follow your Zellij theme** live, and every element the plugin draws
  is individually overridable.

## Requirements

- Zellij 0.46.1 (the version this build targets)
- Rust toolchain with the `wasm32-wasip1` target
- Optional: [`fd`](https://github.com/sharkdp/fd) for directory scanning
  (falls back to `find`)

## Install

```bash
rustup target add wasm32-wasip1

git clone https://github.com/alexlu07/zellij-portal.git
cd zellij-portal
make install PLUGIN_DIR="$HOME/.local/share/zellij/plugins"
```

`make install` defaults to `~/.config/zellij/plugins`. Prefer
`~/.local/share/zellij/plugins` if `~/.config/zellij` is managed by a dotfile
symlink — linking can otherwise clobber the plugin.

## Configure

Declare the plugin and bind a key, in `~/.config/zellij/config.kdl`:

```kdl
plugins {
    portal location="file:~/.local/share/zellij/plugins/portal.wasm" {
        scan_paths "~/Projects,~/Code"
        cwd "/Users/you"
    }
}

keybinds {
    normal {
        bind "Alt s" {
            LaunchOrFocusPlugin "portal" {
                floating true
                move_to_focused_tab true
            };
        }
    }
}
```

### Options

| Option | Type | Default | Description |
|--------|------|---------|-------------|
| `scan_paths` | String | `"~/Projects"` | Comma-separated roots to scan for directories. `~` is expanded. |
| `scan_depth` | String | `"4"` | Maximum directory depth when scanning. |
| `cwd` | String | — | Absolute path the plugin resolves host paths against. Set it to your home directory. |
| `layout` | String | — | Layout for sessions the plugin creates: a Zellij layout name (builtin like `compact`, or a `.kdl` in your layout dir) or a path to a KDL file. Unset means your own `default_layout` applies, exactly like a plain `zellij` launch. |
| `start_mode` | String | `"insert"` | Editor mode at launch: `insert` (type to filter immediately) or `normal` (`j`/`k` ready). |
| `hide_floating_panes` | String | `"false"` | Hide floating panes in the session you are leaving, immediately before every switch. Prevents returning to a session with the floating toggle stuck on. |
| `colors` | KDL block | — | Per-element color overrides. See [Theming](#theming). |
| `theme_override` | KDL block | — | Theme body in Zellij's native format, pinning the plugin's palette. See [Theming](#theming). |
| `theme` | String | — | Which theme to use when `theme_override` defines several. |
| `trace_level` | String | `"info"` | `trace`, `debug`, `info`, `warn`, or `error`. |

## Usage

### Normal mode

| Key | Action |
|-----|--------|
| `j` / `k` | Move selection |
| `Enter` | Switch to session (Sessions) / create session (picker) |
| `Ctrl-Enter` | Create a pathless session (picker) |
| `i` | Insert mode — type to filter |
| `n` | New session directory picker |
| `gr` | Rename highlighted session |
| `gd` | Detach highlighted session from its directory |
| `ga` | Attach highlighted session to a directory |
| `K` | Kill highlighted session |
| `Esc` | Quit (Sessions) / back (picker) |
| `q` | Quit |
| `?` | Keybinding reference |

`Ctrl-n` / `Ctrl-p` move the selection from any mode, including while typing.

### The search bar

The bar is a real vim line editor, not a text field with a couple of shortcuts.
Insert mode types; `Esc` returns to normal mode, where the usual vocabulary
applies:

- **Motions** — `h` `l` `0` `$` `w` `e` `b` `W` `E` `B`, and `f` `F` `t` `T` to
  find a character
- **Operators** — `d` and `c` over any motion (`dw`, `df/`, `ct-`), plus `dd`,
  `cc`, `D`, `C`, `x`
- **Insert entry** — `i` `a` `I` `A`
- **Replace** — `r` for one character, `R` to overtype
- **Visual** — `v`, then a motion, then `d` or `c`
- **Registers and undo** — `p`, `u`, `Ctrl-r`

Filtering re-runs on every edit.

## How it works

### Discovery

The plugin scans `scan_paths` when it opens and when Zellij reports filesystem
changes. It uses `fd` when available, `fdfind` or `find` otherwise, bounded by
`scan_depth` and skipping `.git` and `node_modules` internals. Results are ranked by
**frecency** (how often and how recently you have opened them) and persisted to
`projects.json` in Zellij's per-plugin cache mount.

Discovery is path-based, not marker-based: there are no `.git` requirements and
no marker files. Every directory is a candidate, listed by full path, so
`~/Projects/api` and `~/Work/api` are never confused for each other.

### Sessions: switching versus creating

The Sessions screen switches — `Enter` on a row attaches to it. The New Session
picker always creates:

- `Enter` on a directory with no live session creates one, cwd set to it.
- `Enter` on a directory that *already* has a live session (matched by path, not
  by name — renames don't fool it) opens a naming prompt for the second session,
  pre-filled with the first free numeric suffix (`foo` → `foo2`). This is how you
  run several sessions on one project.
- `Ctrl-Enter` creates a **pathless** session: a naming prompt pre-filled with
  your query, and the session gets no cwd and no directory association. Requires
  a terminal that distinguishes Ctrl-Enter from Enter (CSI-u / kitty keyboard
  protocol).

The directory association is editable afterward: `gd` detaches a session from
its directory (the name stays put and is never auto-renamed again) and `ga`
attaches it to a directory from the list. Neither touches the session itself — a
running session's cwd cannot change. This is the plugin's own bookkeeping for
naming, duplicate detection, and frecency.

### Session naming

Sessions the plugin creates are named by their directory basename, qualified
with parent components only as far as needed to stay unambiguous: `foo` while
it's alone, `Projects:foo` versus `Code:foo` once two directories named `foo`
have sessions. Zellij forbids `/` in session names, so qualified names use `:`;
the list renders them with `/` for readability.

Names are kept **minimal at all times** by eager renames. Opening a second `foo`
immediately renames the first to its qualified form; killing a twin shrinks the
survivor back. Only *managed* names — names equal to a trailing part of the
session's own directory path — are ever touched. A name you chose yourself with
`gr`, a session renamed outside the plugin, and a session started without a
directory are all left alone; other names escalate around them.

`gr` renames any session immediately, current or not. A duplicate session and a
pathless session have fixed names from birth; `gd` fixes an existing session's
name, and `ga` puts it back under management when it matches the attached
directory's trailing path.

### Where session names come from

Which sessions exist is read from the **socket directory**, via
`zellij list-sessions`, on every poll. That directory is the filesystem state
defining a session's existence, so it is authoritative and immediate: a rename
shows up within ~18ms, with no window in which a session appears under two
names.

This matters because the obvious alternative is wrong. The plugin API's
`get_session_list()`, and the `SessionUpdate` events Zellij pushes, are served
from each server's in-memory `peer_sessions_cache` — per-server gossip that lags
a rename or kill elsewhere on the host by about a second, and that can report a
renamed session under **both** its old and new name at once. Reading the socket
directory removes that entire class of bug rather than compensating for it:
there are no redirect tables, no tombstones, and no freshness windows anywhere
in the plugin. The API is still used for the one thing only it knows — which
session is the current one.

One Zellij quirk (0.44.x) survives this. A session's server leaks a *ghost*
cache entry for every name that session has carried, and its rename validator
checks that cache — so renaming a session back to a former name, exactly what
de-escalation does, is refused with "A session by this name already exists".
Measured against 0.44.3: the ghost never clears on its own (15 attempts over 6s
all refused, while `zellij list-sessions` proved nothing held the name), and the
cache is only rebuilt when a plugin *inside that session* calls
`get_session_list()`. So on a refusal the plugin flushes that server's cache
remotely — launching Zellij's builtin session-manager headlessly there via
`zellij pipe`, with no pane and no prompt — and retries exactly once, which is
measurably always enough (the flush returns in ~22ms and the next attempt
succeeds). A rename refused *after* that has some other cause that retrying
cannot fix, so it is parked and surfaced as a hint.

## Theming

Colors follow your **active Zellij theme** automatically, delivered live via
`ModeUpdate`, so theme switches apply without reloading the plugin.

Every element the plugin draws has its own name and is independently settable
through the `colors` block:

```kdl
portal location="..." {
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

A value is a **theme reference** if it looks like `declaration.field` — any of
Zellij's style declarations (`text_unselected`, `text_selected`,
`list_unselected`, `list_selected`, `table_title`, `table_cell_unselected`,
`table_cell_selected`, `ribbon_unselected`, `ribbon_selected`,
`frame_unselected`, `frame_selected`, `frame_highlight`, `exit_code_success`,
`exit_code_error`) paired with `base`, `background`, or `emphasis_0`–
`emphasis_3`. References re-resolve on every theme change. Otherwise a leading
`#` or a bare `0`-`255` is a literal, and anything else names a custom color
defined elsewhere in the block. Custom definitions hold a literal or a
reference — they cannot point at other custom names.

Element names:

| Group | Names |
|-------|-------|
| Chrome | `plugin_border`, `separator`, `title` |
| Search bar | `search_border`, `search_prompt`, `search_text` |
| Mode badge | `mode_badge_fg`, `mode_normal_bg`, `mode_insert_bg`, `mode_visual_bg`, `mode_replace_bg`, `mode_name_bg` |
| Rows | `row_text`, `row_path`, `row_selected_fg`, `row_selected_bg`, `match_fg`, `match_bg`, `current_marker` |
| Footer / empty | `footer_text`, `empty_text`, `empty_hint` |
| Help overlay | `help_border`, `help_key`, `help_text`, `help_note` |

To restyle everything at once instead, `theme_override` takes a theme body in
Zellij's native format — both the styled (`text_unselected { ... }`) and legacy
palette (`fg`/`bg`/`red`/…) forms work, parsed by Zellij's own parser. It must
live in the config rather than a file path, because the plugin sandbox cannot
read arbitrary host files. The two blocks compose: `theme_override` sets the
base palette, `colors` adjusts individual elements on top.

**See [THEMING.md](THEMING.md)** for the full element table, an annotated
diagram of which color lands where, and complete examples in both formats.

## Development

```bash
make dev        # fmt + clippy + tests (run this before committing)
make build      # build the WASM binary
make test       # unit and integration tests
make e2e        # real-Zellij end-to-end suite (needs tmux + zellij)
```

The e2e suite drives real Zellij sessions inside isolated tmux worlds, each with
a throwaway `HOME` and socket dir. It is slow and single-threaded by design.

```
src/
├── main.rs          # plugin entry point, event loop, action execution
├── lib.rs           # library root, config parsing
├── app/             # state machine, event handler, vim line editor
├── domain/          # domain models and errors
├── infrastructure/  # sandbox path translation
├── storage/         # JSON persistence
├── worker/          # background worker for async I/O
└── ui/              # rendering, theme, view model
```

### Debugging

Set `trace_level "debug"` in the plugin config. Traces are written in OTLP JSON
format to `portal-otlp.json` inside Zellij's per-plugin cache directory
(`<zellij cache dir>/<plugin-url>/plugin_cache/`).

## Uninstall

```bash
make uninstall
```

Storage is not removed — it lives in Zellij's cache directory under the plugin's
URL, at `<zellij cache dir>/<plugin-url>/plugin_cache/`.

## License

MIT — see [LICENSE](LICENSE).

## Acknowledgments

- Began as a fork of [zessionizer](https://github.com/obaranek/zessionizer) by
  Omar Baranek, and has since been substantially rewritten.
- [Zellij](https://zellij.dev) — the terminal workspace this plugs into.
- Inspired by [tmux-sessionizer](https://github.com/ThePrimeagen/.dotfiles/blob/master/bin/.local/scripts/tmux-sessionizer)
  by ThePrimeagen.
