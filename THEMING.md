# Theming Guide

Zessionizer has no theme format of its own. Every color is resolved from
Zellij's theme structure — the same `text_unselected { ... }` /
`ribbon_selected { ... }` style declarations that Zellij's built-in UI uses.

By default the plugin **follows your active Zellij theme live**: it reads the
theme from Zellij's `ModeUpdate` events, so switching your Zellij theme
restyles the plugin without a reload.

There are two ways to change that:

- **[`colors`](#per-element-colors)** — restyle individual elements. Every
  element the plugin draws has its own name and is independently settable.
  This is usually what you want.
- **[`theme_override`](#overriding-the-whole-theme)** — replace the whole
  palette the plugin derives from, written as a Zellij theme body.

They compose: `theme_override` decides the base palette, `colors` adjusts
individual elements on top of it.

## What maps to what

```text
                Sessions (4)                    ← title (bold)
   ─────────────────────────────────────       ← plugin_border
   ┌───────────────────────────────────┐       ← search_border
   │ > query▏           ▓ NORMAL ▓     │       ← search_prompt, search_text, badge
   └───────────────────────────────────┘
     * current-session   ~/Desktop/x           ← * marker: current_marker; path: row_path
    ─────────────────────────────────          ← separator
     dotfiles            ~/Projects/config     ← selected: row_selected_fg on row_selected_bg
     zessionizer         ~/Projects/zess…      ← row_text; fuzzy-match chars:
                                                  match_fg on match_bg
   ─────────────────────────────────────       ← plugin_border
    ? help                                     ← footer_text (+ ANSI dim)
```

Each element resolves from one slot of one Zellij style declaration. Several
elements share a source below — that is only a *default*: each has its own
name, so any of them can be pointed elsewhere with [`colors`](#per-element-colors)
without dragging the others along.

The "palette color" column shows what feeds that slot when the theme is
written in the **legacy palette format** (`fg`/`bg`/`red`/... — converted by
Zellij itself, dark-hue shown):

| Element name | Zellij styled slot | Palette color |
|---|---|---|
| `plugin_border` | `frame_unselected` → `base`, else `text_unselected` → `background` | `black` |
| `separator` | `frame_selected` → `base` | `green` |
| `title` | `table_title` → `base` | `green` |
| `search_border` | `frame_selected` → `base` | `green` |
| `search_prompt` | `text_unselected` → `base` | `white` |
| `search_text` | `text_unselected` → `base` | `white` |
| `mode_badge_fg` | `ribbon_selected` → `base` | `black` |
| `mode_normal_bg` | `ribbon_selected` → `background` | `green` |
| `mode_insert_bg` | `text_unselected` → `emphasis_1` | `cyan` |
| `mode_visual_bg` | `text_unselected` → `emphasis_3` | `magenta` |
| `mode_replace_bg` | `exit_code_error` → `base` | `red` |
| `mode_name_bg` | `text_unselected` → `emphasis_0` | `orange` |
| `row_text` | `text_unselected` → `base` | `white` |
| `row_path` | `text_unselected` → `base` | `white` |
| `row_selected_fg` | `list_selected` → `base` | `white` |
| `row_selected_bg` | `list_selected` → `background` | `bg` |
| `match_fg` | `text_unselected` → `background` | `black` |
| `match_bg` | `text_unselected` → `emphasis_0` | `orange` |
| `current_marker` | `text_unselected` → `emphasis_0` | `orange` |
| `footer_text` | `text_unselected` → `base` (+ ANSI dim) | `white` |
| `empty_text` | `text_unselected` → `emphasis_1` | `cyan` |
| `empty_hint` | `text_unselected` → `base` (+ ANSI dim) | `white` |
| `help_border` | `frame_selected` → `base` | `green` |
| `help_key` | `text_unselected` → `emphasis_0` | `orange` |
| `help_text` | `text_unselected` → `base` (+ ANSI dim) | `white` |
| `help_note` | `text_unselected` → `base` | `white` |

The mapping is implemented in one place — `Theme::from_styling` in
`src/ui/theme.rs` — so this table and that function are the complete story.
The element names are the fields of `ThemeColors` in the same file.

## Per-element colors

The `colors` block sets any element from the table above to one of three
things:

```kdl
plugin location="file:~/.local/share/zellij/plugins/zessionizer.wasm" {
    colors {
        // a custom name you define (anything that is not an element name)
        my_accent      "#f5c2e7"
        mode_name_bg   "my_accent"
        help_key       "my_accent"

        // a live theme reference — keeps following Zellij theme switches
        help_border    "list_selected.background"
        row_path       "text_unselected.emphasis_3"

        // a literal — #rrggbb, #rgb, or a 0-255 palette index
        current_marker "#ff8800"
        separator      212
    }
}
```

**Theme references** are `declaration.field`: any declaration from the middle
column of the table above (`text_unselected`, `list_selected`,
`frame_selected`, `ribbon_selected`, `table_title`, `exit_code_error`,
`text_selected`, `list_unselected`, `table_cell_unselected`,
`table_cell_selected`, `ribbon_unselected`, `frame_unselected`,
`frame_highlight`, `exit_code_success`) paired with `base`, `background`, or
`emphasis_0`–`emphasis_3`. These are re-resolved every time the Zellij theme
changes, so a referenced element still tracks your theme — unlike a literal,
which pins that element for good.

**Custom names** may hold a literal or a reference, but not another custom
name: resolution is a single hop, so there are no chains and no cycles.

Anything not listed keeps its default, so a block only needs the elements you
actually want to change. A key that matches no element name defines a custom
color — which is also how typos show up: a misspelled element becomes a
definition nothing references, and that is logged (`trace_level "debug"`).
An unresolvable value (bad hex, unknown declaration or field, dangling name)
leaves that one element at its default and logs; the rest of the block still
applies.

Unlike the live theme, the `colors` block is read once at plugin load —
reload the plugin after changing it.

## Overriding the whole theme

Add a `theme_override` block to the plugin config. It is written exactly
like a theme body in Zellij's own config and parsed by Zellij's own parser,
so anything valid in a Zellij theme file is valid here.

### Styled format

Only include the declarations you want to change; anything omitted falls
back to **Zellij's built-in default theme** (not your active theme — an
override is all-or-nothing per declaration block).

```kdl
plugin location="file:~/.local/share/zellij/plugins/zessionizer.wasm" {
    // ...other options...
    theme_override {
        text_unselected {
            base "#cdd6f4"        // row_text, row_path, search_text, footer_text
            background "#1e1e2e"  // match_fg; plugin_border fallback
            emphasis_0 "#fab387"  // current_marker, match_bg, mode_name_bg, help_key
            emphasis_1 "#94e2d5"  // empty_text, mode_insert_bg
            emphasis_2 "#a6e3a1"  // (unused by default; reachable via `colors`)
            emphasis_3 "#f5c2e7"  // mode_visual_bg
        }
        list_selected {
            base "#1e1e2e"        // row_selected_fg
            background "#f5c2e7"  // row_selected_bg
            emphasis_0 "#fab387"
            emphasis_1 "#94e2d5"
            emphasis_2 "#a6e3a1"
            emphasis_3 "#f5c2e7"
        }
        frame_selected {
            base "#b4befe"        // search_border, help_border, separator
            emphasis_0 "#fab387"
            emphasis_1 "#94e2d5"
            emphasis_2 "#a6e3a1"
            emphasis_3 "#f5c2e7"
        }
        ribbon_selected {
            base "#181825"        // mode_badge_fg
            background "#89b4fa"  // mode_normal_bg
            emphasis_0 "#f38ba8"
            emphasis_1 "#fab387"
            emphasis_2 "#f5c2e7"
            emphasis_3 "#89b4fa"
        }
        table_title {
            base "#cba6f7"        // title
            emphasis_0 "#fab387"
            emphasis_1 "#94e2d5"
            emphasis_2 "#a6e3a1"
            emphasis_3 "#f5c2e7"
        }
        exit_code_error {
            base "#f38ba8"        // mode_replace_bg
            emphasis_0 "#f9e2af"
            emphasis_1 "#f9e2af"
            emphasis_2 "#cdd6f4"
            emphasis_3 "#cba6f7"
        }
    }
}
```

(Zellij requires `base` and all four `emphasis_*` colors in any declaration
you include; `background` is optional.)

### Legacy palette format

Shorter, if the coarser mapping in the table's last column is enough:

```kdl
plugin location="file:~/.local/share/zellij/plugins/zessionizer.wasm" {
    // ...other options...
    theme_override {
        fg "#cdd6f4"
        bg "#1e1e2e"
        black "#181825"
        red "#f38ba8"
        green "#a6e3a1"
        yellow "#f9e2af"
        blue "#89b4fa"
        magenta "#f5c2e7"
        orange "#fab387"
        cyan "#94e2d5"
        white "#cdd6f4"
    }
}
```

### Multiple themes in one string

A string value holding a full `themes { ... }` document also works, with the
`theme` option picking one by name — handy if you keep several variants:

```kdl
theme_override "themes { day { ... } night { ... } }"
theme "night"
```

## Tips

- **Start from your Zellij theme file.** If your Zellij theme comes from a
  KDL file (e.g. `~/.config/zellij/themes/`), copy its body into
  `theme_override` and tweak from there — the format is identical.
- **Reload to apply overrides.** The live theme updates on the fly, but
  `theme_override` is read once at plugin load; restart the session (or
  reload the plugin) after changing it.
- **A broken override falls back** to following the live Zellij theme; run
  with `trace_level "debug"` to see the parse error.
- **Prefer references over literals** in `colors` when you want an element to
  keep following your Zellij theme — `help_border "frame_selected.base"`
  tracks theme switches, `help_border "#a6e3a1"` does not.
- **Reach for `colors` before `theme_override`.** Overriding a whole
  declaration is all-or-nothing (omitted declarations fall back to Zellij's
  *built-in default* theme, not your active one), whereas `colors` changes
  only what you name and leaves everything else following your theme.
