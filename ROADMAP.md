# Roadmap

Living doc — add ideas anywhere, anyone can edit. Items get checked off (`[x]`) when done,
with a short note if the outcome differs from the original idea. Details/open questions go
in a nested bullet under the item.

## Queued

- [x] UI and help-text cleanup
  - mode badge right-aligned in the search bar (1-space gap reserved); footer is a dim
    hint line (`? help` in all modes, rename keys / warnings when applicable)
  - `?` in normal mode opens a list-commands reference overlay; any key closes it
  - dropped the NAME/PATH column header row; fixed 2-char marker column aligns names
  - search prompt is `> `; input scrolls horizontally to keep the cursor visible
  - uniform 2-column edge padding around the whole UI (`ui::helpers::H_PAD`)
- [x] Theme colors
  - colors resolve live from the active Zellij theme (ModeUpdate → Styling); theme
    switches apply without reloading the plugin
  - TOML theme system deleted; optional `theme_override` config pins an inline KDL
    theme in Zellij's native format (parsed by Zellij's own parser; inline because
    the plugin sandbox can't read arbitrary files)
  - separator got its own accent slot (`frame_selected`) — no longer dim
- [x] Zellij layout support
  - by default the plugin sends no layout, so new sessions get the user's own
    `default_layout` from config.kdl (incl. builtin layouts) — like a plain `zellij` launch
  - `layout` config option overrides it: a layout name (builtin or layout-dir) or a KDL
    file path, resolved server-side with `zellij --layout` semantics
  - removed: per-project `.zessionizer.kdl` and the bundled single-pane fallback layout
- [x] Start-mode config
  - `start_mode "insert"` (default) / `"normal"` sets the editor mode at plugin launch
  - launch only: entering the picker via `n` still starts in insert; invalid values
    fall back to insert
- [x] Eager rename rework (foundation for pathless/named sessions)
  - renames apply immediately to ANY session: native API for the current one,
    `zellij --session <old> action rename-session <new>` via `run_command` for others
  - label/real-name split deleted: names are real zellij names; display only swaps `:`→`/`;
    deleted pending renames, lazy apply, `~` marker, `lazy_rename` + `rename_duplicates` configs
  - managed vs fixed names inferred (name equals a trailing suffix of the session's path
    = managed); one reconciler keeps managed names minimal: escalates on new collisions,
    de-escalates when they disappear; custom/orphan/external names are never touched
  - zellij quirks handled: rename collisions are NOT validated by zellij (silently clobbers
    the target's socket — we pre-validate every rename); renames back to a former name are
    refused because the server's peer_sessions_cache leaks a ghost self-entry that only a
    plugin calling get_session_list() inside that session rebuilds — on first refusal we
    flush it remotely (headless builtin session-manager via `zellij pipe`) and retry; parked
    with a hint after 5 failed attempts (root cause verified in zellij 0.44.3 source:
    screen.rs RenameSession never removes the old self-entry; upstream fix is a one-liner,
    not filed yet)
  - peer-cache staleness: old→new rename redirects (in-memory + persisted tombstones)
    map stale session lists, so no phantom rows and no reconcile churn
- [x] Kill/re-add convergence bug round (reported: pathless `main` + both twins,
      kill one twin, re-add it — broke the next fresh instance)
  - tombstones are timestamped (ms) and replayed oldest-first with path compression,
    so a rename-and-back pair (escalate → kill/de-escalate → re-add/escalate)
    collapses to the newest direction; the unordered load resolved the cycle
    backwards — hiding the live survivor behind a phantom qualified row and making
    the reconciler de-escalate the *current* session onto the live one (zellij's
    ghost cache happened to refuse the clobber, but corrupted records were persisted)
  - tombstones replay only on an instance's first sessions load; the worker's async
    repeat of the load no longer flips live redirects backwards
  - CLI rename "Session not found" (source renamed/killed before the CLI ran) is now
    distinct from the ghost refusal: no revert, no flush, no retry/park — the next
    authoritative snapshot settles it
  - cursor: re-filters only identity-preserve a row the user actually navigated to;
    the default cursor resets to the first selectable row when churn reorders the list
  - e2e `kill_and_readd_twin_converges_without_phantom_rows` scripts the full
    reported sequence; unit tests cover cycle replay, single-shot tombstone load,
    source-gone renames, and both cursor behaviors
- [ ] Pathless session creation
  - create a session with a bare name and no cwd (picker affordance or separate prompt)
  - reuse the `/`→`:` naming rules from rename/create
  - design note: an explicitly named session is a *fixed* name (never auto-renamed) and
    gets no session→path record — which also makes named-create-with-cwd the clean
    multiple-sessions-per-path affordance
- [ ] Fix insert-mode cursor hiding the character under it
  - the thin `▏` caret is drawn *over* the cursor cell, so the character there visually
    disappears — looks like a deletion; caret must not replace the char it sits on
- [ ] Faster initial session loading
  - ~1s of inaccurate data after open: startup `get_session_list()` returns partial data while
    zellij's peer cache is cold; first accurate snapshot arrives at the 1s Timer poll
  - idea: rapid early polls (~100–200ms) until an authoritative snapshot lands, then back off

## Ideas / unscoped

(dump new ideas here, promote to Queued when ready)

## Parked decisions

- Ctrl-n/Ctrl-p list-nav is shadowed by Zellij's default resize/move keybinds — rebind,
  document a keybind override, or drop them (j/k in normal mode works)
- Stale fragmented storage dirs can be deleted: `~/Desktop/.local/share/zellij` and
  `~/.local/share/zellij/zessionizer` (keep `~/.local/share/zellij/plugins`)

## Done

- [x] Telescope-style rework: persistent vim search bar, sessions + picker screens
- [x] Path-based discovery (fd), collision-safe session naming
- [x] Full session listing incl. orphans; current session pinned/non-selectable
- [x] Rename (`gr`, lazy rename for non-current sessions), kill (`K`)
- [x] Floating-pane cleanup: `close_self()` on switch + opt-in `hide_floating_panes` config
- [x] Rename/duplicate bug round: stable storage in /cache, authoritative session updates,
      rename tombstones (phantom rows), path-based switch-vs-create (duplicate sessions)
- [x] Real-Zellij e2e suite (`make e2e`): tmux-driven, isolated worlds, 6 tests
