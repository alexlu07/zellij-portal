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
- [x] Pathless session creation (+ always-create picker, detach/attach)
  - `Ctrl-Enter` on the picker opens a name prompt pre-filled with the query; creates a
    session with no cwd and no session→path record (fixed name from birth). Requires a
    CSI-u/kitty-protocol terminal — zellij delivers `Enter+Ctrl` fine (verified 0.44),
    but legacy stacks send plain Enter; e2e injects the raw `ESC [13;5u` sequence
  - picker Enter now **always creates** (switching is the Sessions screen's job): a
    directory that already has a live session (path-matched) opens a duplicate-name
    prompt defaulting to the first free numeric suffix (`foo` → `foo2`, fixed name) —
    this is the multiple-sessions-per-path affordance; the old silent switch-by-path
    is gone
  - `gd` detaches the highlighted session from its path (record dropped, name kept →
    fixed); `ga` attaches it to a directory picked from the list (record only — the
    name is kept, and is managed again only if it equals the new path's tail)
  - prompts share one inline editor (`Prompt`/`PromptKind` in state); canceling any
    prompt now restores the query it replaced
- [x] Fix insert-mode cursor hiding the character under it
  - the caret is now embedded in the text flow with its own cell (`a▏bc`, tail shifts
    right) instead of overlaying — and thus hiding — the character at the cursor;
    block cursors (normal/replace/visual) still overlay their cell
- [x] Authoritative session names (killed the phantom-row class outright)
  - names now come from `zellij list-sessions` (the socket directory) on every
    poll, not from `get_session_list()` / pushed `SessionUpdate`s, which are
    served from each server's `peer_sessions_cache` -- per-server gossip that
    lags ~1s and can report a renamed session under BOTH names at once. The
    union of those was the phantom row (partial updates could only merge,
    never remove)
  - measured first (zellij 0.44.3, isolated worlds): listing reflects a rename
    in 18ms with no transitional state; works from inside the plugin sandbox
    and inherits a non-default `ZELLIJ_SOCKET_DIR`; killed and naturally-exited
    sessions are both absent, so no resurrectable filtering is needed
  - deleted as dead weight: rename tombstones + their 30s TTL, the redirect
    table, path compression, cycle-resolution-by-recency, first-load-only
    replay, `ingest_session_names`, and the authoritative/partial split on
    `SessionUpdate` (every update is now a complete snapshot). ~670 lines
  - the rename retry ladder (`MAX_RENAME_ATTEMPTS = 5`) went too: a ghost
    refusal never self-heals (15 attempts / 6s all refused) and one cache
    flush always fixes it (next attempt succeeds), so the recovery is one
    flush + one retry, then park. Both magic constants are gone and neither
    was replaced by another number
  - `fast_rename_then_switch_lists_no_phantom_row` pins it: verified to FAIL
    on the pre-fix commit with the exact reported symptom (4 rows, old and new
    name both listed) and pass after
- [x] Theme rework: individually addressable color slots
  - two kinds of collision existed: *derivation* (separate slots computing the
    same source -- `text.emphasis_0` fed three) and *usage* (one slot painting
    unrelated elements -- `search_bar_border` drew both the search box and the
    whole help overlay). 18 slots collapsed onto ~8 values
  - now 26 fields, one per element the renderer makes a color decision about;
    sharing a source is a default, sharing a field is what made elements
    inseparable. Appearance unchanged until something is configured
  - `colors` config block sets any element to a live theme reference
    (`list_selected.background`, re-resolved on theme switches), a literal
    (`#rrggbb`/`#rgb`/`0`-`255`), or a custom name defined in the same block.
    Custom definitions can't chain, which removes cycle detection entirely
  - zellij *does* accept unknown fields and multiple themes in its own config
    (measured), but the plugin only ever receives the resolved active
    `Styling` -- so `theme_N.decl.custom` would require reading and parsing
    zellij's config files. Parked: custom names in the plugin's own block
    cover the same need without that dependency
- [x] Fix git history
  - audited first: the commits were already clean (32 commits, linear, zero merges,
    one author, no AI trailers, no large blobs) -- the mess was branch topology.
    `main` sat stale at upstream's squash while all the work hung off
    `b4-rename-floating`, a name that stopped describing its contents ~25 commits
    earlier, with `b1-telescope-editor`/`b2-discovery-picker` as dead labels mid-line
  - fast-forwarded `main` onto the work and deleted the three stale labels (`-d`,
    the merged-only form, so it double-checked nothing was orphaned). No rebase,
    no rewriting, every message and commit boundary preserved
  - deliberately NOT squashed: ~3.1k lines were built and later deleted, nearly all
    of it the tombstone subsystem (44fec8d -> 62239c4 -> c2cf678, deleted by
    dbd06af/4a057fa). Those deletion commits carry the reasoning for why the
    TTL-and-retry approach was wrong -- squashing yields a history where tombstones
    never existed, which reads cleaner and teaches nothing
- [x] Faster initial session loading — obsoleted by the socket-dir rewrite, not built
  - the premise ("first accurate snapshot arrives at the 1s Timer poll") stopped being
    true when session names moved to `zellij list-sessions`: `handle_permission_result`
    now issues `Action::ListSessions` at open, so the first authoritative list lands in
    ~20-30ms, not ~1s. The rapid-early-poll idea would have encoded a guessed interval
    (~100-200ms) to solve a window that no longer exists
  - residual, unmeasured visually: the synchronous `get_session_list()` at open still
    dispatches its (cold, possibly own-session-only) snapshot for the first paint, so
    there may be a ~25ms flash before the CLI listing replaces it. That call can't just
    be deleted — it also primes the peer cache and is the only source of
    `is_current_session` — but its *dispatch* could be dropped in favor of a loading
    frame. Not done: trading a graceful degradation path for ~25ms needs a measurement
    first, and nobody has reported seeing the flash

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
