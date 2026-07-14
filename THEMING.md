# Theming Guide

Zessionizer has no theme format of its own. Every color is resolved from
Zellij's theme structure — the same `text_unselected { ... }` /
`ribbon_selected { ... }` style declarations that Zellij's built-in UI uses.

By default the plugin **follows your active Zellij theme live**: it reads the
theme from Zellij's `ModeUpdate` events, so switching your Zellij theme
restyles the plugin without a reload. If you want the plugin to look
different from the rest of Zellij, pin its colors with the `theme_override`
config block ([below](#overriding-the-theme)).

## What maps to what

```text
                Sessions (4)                    ← header_fg (bold)
   ─────────────────────────────────────       ← border
   ┌───────────────────────────────────┐       ← search_bar_border
   │ > query▏           ▓ NORMAL ▓     │       ← text_normal (query), badge (see below)
   └───────────────────────────────────┘
     * current-session   ~/Desktop/x           ← * marker: active_session_fg
    ─────────────────────────────────          ← separator
     dotfiles            ~/Projects/config     ← selected row: selection_fg on selection_bg
     ~ pending-rename    ~/Projects/x          ← ~ marker: active_session_fg
     zessionizer         ~/Projects/zess…      ← text_normal; fuzzy-match chars:
                                                  match_highlight_fg on match_highlight_bg
   ─────────────────────────────────────       ← border
    ? help                                     ← text_dim (+ ANSI dim)
```

Each plugin element reads one slot of one Zellij style declaration. The
"palette color" column shows what feeds that slot when the theme is written
in the **legacy palette format** (`fg`/`bg`/`red`/... — converted by Zellij
itself, dark-hue shown):

| Plugin element | Zellij styled slot | Palette color |
|---|---|---|
| Normal text (names, paths, query) | `text_unselected` → `base` | `white` |
| Dim text (footer hints; rendered with ANSI dim) | `text_unselected` → `base` | `white` |
| Header title (`Sessions (4)`) | `table_title` → `base` | `green` |
| Selected row text | `list_selected` → `base` | `white` |
| Selected row background | `list_selected` → `background` | `bg` |
| Chrome borders (above/below the list) | `frame_unselected` → `base`, else `text_unselected` → `background` | `black` |
| Current-session separator rule | `frame_selected` → `base` | `green` |
| Search box border (and help box) | `frame_selected` → `base` | `green` |
| Fuzzy-match highlight text | `text_unselected` → `background` | `black` |
| Fuzzy-match highlight background | `text_unselected` → `emphasis_0` | `orange` |
| Row markers (`*` current, `~` pending rename) | `text_unselected` → `emphasis_0` | `orange` |
| Empty-state / loading message | `text_unselected` → `emphasis_1` | `cyan` |
| Mode badge text | `ribbon_selected` → `base` | `black` |
| NORMAL badge background | `ribbon_selected` → `background` | `green` |
| INSERT badge background | `text_unselected` → `emphasis_1` | `cyan` |
| VISUAL badge background | `text_unselected` → `emphasis_3` | `magenta` |
| REPLACE badge background | `exit_code_error` → `base` | `red` |
| RENAME badge background | `text_unselected` → `emphasis_0` | `orange` |

The mapping is implemented in one place — `Theme::from_styling` in
`src/ui/theme.rs` — so this table and that function are the complete story.

## Overriding the theme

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
            base "#cdd6f4"        // normal text
            background "#1e1e2e"  // match-highlight text; border fallback
            emphasis_0 "#fab387"  // row markers, match-highlight bg, RENAME badge
            emphasis_1 "#94e2d5"  // empty state, INSERT badge
            emphasis_2 "#a6e3a1"  // (unused by zessionizer)
            emphasis_3 "#f5c2e7"  // VISUAL badge
        }
        list_selected {
            base "#1e1e2e"        // selected row text
            background "#f5c2e7"  // selected row background
            emphasis_0 "#fab387"
            emphasis_1 "#94e2d5"
            emphasis_2 "#a6e3a1"
            emphasis_3 "#f5c2e7"
        }
        frame_selected {
            base "#b4befe"        // search box border, separator rule
            emphasis_0 "#fab387"
            emphasis_1 "#94e2d5"
            emphasis_2 "#a6e3a1"
            emphasis_3 "#f5c2e7"
        }
        ribbon_selected {
            base "#181825"        // badge text
            background "#89b4fa"  // NORMAL badge
            emphasis_0 "#f38ba8"
            emphasis_1 "#fab387"
            emphasis_2 "#f5c2e7"
            emphasis_3 "#89b4fa"
        }
        table_title {
            base "#cba6f7"        // header title
            emphasis_0 "#fab387"
            emphasis_1 "#94e2d5"
            emphasis_2 "#a6e3a1"
            emphasis_3 "#f5c2e7"
        }
        exit_code_error {
            base "#f38ba8"        // REPLACE badge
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
