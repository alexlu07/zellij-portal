//! A single-line vim-style line editor for the persistent search bar.
//!
//! This is the input core of the telescope-style UI: the search bar is always
//! present and always focused, and its text is edited with vim motions and
//! operators. The editor owns its text buffer, cursor, and editor mode
//! (insert/normal/visual/replace); it does **not** own the result list. When a
//! key isn't a text edit -- list navigation, selection, close, or a list-level
//! command (`n`/`K`/`gr`) -- the editor reports that back to the caller via
//! [`EditorOutcome`] instead of mutating anything.
//!
//! # Why a hand-rolled editor
//!
//! Zellij delivers one key event at a time, so multi-key sequences (`dw`,
//! `df-`, `ct/`, `gr`, `r<char>`, `f<char>`) are handled with an explicit
//! [`Pending`] accumulator rather than a key-timeout. The editor is screen- and
//! list-agnostic and fully unit-testable without a running Zellij.
//!
//! # Scope
//!
//! Single line only, no numeric counts. Motions: `h l w e b W E B 0 $` and
//! `f F t T <char>`. Operators `d`/`c` compose with any motion (plus `dd`/`cc`,
//! `D`/`C`). Single edits: `x`, `r<char>`, `R` (overtype). Insert entry: `i a
//! I A`. Charwise visual (`v`) with `d`/`c`. One internal yank register with
//! `p`. Undo/redo via `u` / `Ctrl-r`, with a whole insert burst grouped into
//! one undo step.

/// A key press normalized into the editor's own vocabulary.
///
/// The plugin shim translates Zellij's `KeyWithModifier` into this so the
/// editor (and its tests) never depend on `zellij-tile` types.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyPress {
    /// The key itself.
    pub code: KeyCode,
    /// Whether Ctrl was held.
    pub ctrl: bool,
}

impl KeyPress {
    /// A plain (no-modifier) character key. Convenience for tests.
    #[must_use]
    pub const fn ch(c: char) -> Self {
        Self {
            code: KeyCode::Char(c),
            ctrl: false,
        }
    }

    /// A character key with Ctrl held. Convenience for tests.
    #[must_use]
    pub const fn ctrl(c: char) -> Self {
        Self {
            code: KeyCode::Char(c),
            ctrl: true,
        }
    }

    /// A non-character key. Convenience for tests.
    #[must_use]
    pub const fn key(code: KeyCode) -> Self {
        Self { code, ctrl: false }
    }
}

/// The set of keys the editor understands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyCode {
    /// A printable character.
    Char(char),
    /// Return / Enter.
    Enter,
    /// Backspace.
    Backspace,
    /// Escape.
    Esc,
    /// Up arrow.
    Up,
    /// Down arrow.
    Down,
    /// Left arrow.
    Left,
    /// Right arrow.
    Right,
}

/// Editor sub-mode within the search bar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditorMode {
    /// Typing inserts text at the cursor.
    Insert,
    /// Vim normal mode: motions, operators, list commands.
    Normal,
    /// Charwise visual selection.
    Visual,
    /// Overtype: typed characters replace the character under the cursor.
    Replace,
}

/// Direction for list navigation requested by the editor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dir {
    /// Move the highlighted row down.
    Down,
    /// Move the highlighted row up.
    Up,
}

/// A list-level command emitted only from normal mode (never collides with
/// editor text keys, which are consumed before these are considered).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListCmd {
    /// `n` -- open the directory picker screen.
    NewPicker,
    /// `K` -- kill the highlighted session.
    Kill,
    /// `gr` -- rename the current session.
    RenameCurrent,
    /// `gd` -- detach the highlighted session from its path.
    Detach,
    /// `ga` -- attach the highlighted session to a path (opens the picker).
    AttachPath,
    /// `?` -- open the keybinding-reference overlay.
    Help,
}

/// What the caller should do after handing a key to the editor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditorOutcome {
    /// The editor handled the key. `text_changed` is true when the query
    /// buffer changed (so the caller re-runs the filter); either way the
    /// caller should re-render (cursor or mode may have moved).
    Consumed {
        /// Whether the query text changed.
        text_changed: bool,
    },
    /// The key meant nothing in the current state; ignore it (no render).
    Noop,
    /// List navigation was requested (`j`/`k`, arrows, `Ctrl-n`/`Ctrl-p`).
    ListNav(Dir),
    /// Selection was requested (`Enter`).
    Select,
    /// The alternate selection chord (`Ctrl-Enter`, any mode). The caller
    /// decides what it means per screen (picker: create a pathless session).
    AltSelect,
    /// Close the plugin (`Ctrl-c`).
    Close,
    /// `Esc` in normal mode -- the caller decides whether this closes the
    /// plugin (sessions screen) or pops back a screen (picker).
    Escape,
    /// A list-level command (`n`/`K`/`gr`/`?`).
    ListCommand(ListCmd),
}

/// Multi-key sequence accumulator. Each variant is "waiting" for the next key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Pending {
    None,
    /// `d` or `c` pressed -- waiting for a motion (or repeated op for `dd`/`cc`).
    Operator(Op),
    /// `f F t T` pressed -- waiting for the target character.
    Find(FindKind),
    /// e.g. `df` / `ct` -- waiting for the find target, then apply the operator.
    OperatorFind(Op, FindKind),
    /// `r` pressed -- waiting for the replacement character.
    Replace1,
    /// `g` pressed -- waiting (only `gr` is meaningful).
    GPrefix,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Op {
    Delete,
    Change,
    Yank,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FindKind {
    FindFwd,
    FindBack,
    TillFwd,
    TillBack,
}

/// A computed motion target plus how an operator should treat it.
struct Motion {
    /// Destination char index.
    target: usize,
    /// Whether a forward operator includes the target char (e.g. `e`, `f`, `$`).
    inclusive: bool,
    /// Whether the motion goes forward from the cursor.
    forward: bool,
}

#[derive(Debug, Clone)]
struct Snapshot {
    buf: Vec<char>,
    cursor: usize,
}

/// A single-line vim editor over a `Vec<char>` (UTF-8 safe; indices are char
/// indices, never byte indices).
#[derive(Debug, Clone)]
pub struct LineEditor {
    buf: Vec<char>,
    cursor: usize,
    mode: EditorMode,
    pending: Pending,
    register: Vec<char>,
    visual_anchor: Option<usize>,
    undo: Vec<Snapshot>,
    redo: Vec<Snapshot>,
    /// True while an insert burst is open, so consecutive inserted characters
    /// collapse into a single undo step.
    coalescing: bool,
}

impl Default for LineEditor {
    fn default() -> Self {
        Self::new()
    }
}

impl LineEditor {
    /// Creates an empty editor in **insert** mode (telescope-style: typing
    /// filters immediately on launch).
    #[must_use]
    pub const fn new() -> Self {
        Self {
            buf: Vec::new(),
            cursor: 0,
            mode: EditorMode::Insert,
            pending: Pending::None,
            register: Vec::new(),
            visual_anchor: None,
            undo: Vec::new(),
            redo: Vec::new(),
            coalescing: false,
        }
    }

    /// The current query text.
    #[must_use]
    pub fn text(&self) -> String {
        self.buf.iter().collect()
    }

    /// The current editor mode (for footer/cursor rendering).
    #[must_use]
    pub const fn mode(&self) -> EditorMode {
        self.mode
    }

    /// The cursor position as a char index into the query.
    #[must_use]
    pub const fn cursor(&self) -> usize {
        self.cursor
    }

    /// The inclusive `(start, end)` char range currently selected in visual
    /// mode, or `None` when not in visual mode.
    #[must_use]
    pub const fn visual_selection(&self) -> Option<(usize, usize)> {
        if let (EditorMode::Visual, Some(anchor)) = (self.mode, self.visual_anchor) {
            if anchor <= self.cursor {
                Some((anchor, self.cursor))
            } else {
                Some((self.cursor, anchor))
            }
        } else {
            None
        }
    }

    /// Resets the editor to an empty buffer in insert mode (used when switching
    /// screens or after a completed action).
    pub fn reset(&mut self) {
        *self = Self::new();
    }

    /// Like [`reset`](Self::reset) but leaves the editor in normal mode.
    pub fn reset_normal(&mut self) {
        self.reset();
        self.mode = EditorMode::Normal;
    }

    /// Drops to normal mode without touching the buffer (cursor clamped).
    /// Used when restoring a saved query after a prompt cancel.
    pub fn enter_normal(&mut self) {
        self.mode = EditorMode::Normal;
        self.pending = Pending::None;
        self.visual_anchor = None;
        self.coalescing = false;
        self.clamp_cursor();
    }

    /// Replaces the buffer with `text` and enters insert mode with the cursor
    /// at the end. Used to pre-fill an inline prompt (e.g. rename).
    pub fn set_text(&mut self, text: &str) {
        self.buf = text.chars().collect();
        self.cursor = self.buf.len();
        self.mode = EditorMode::Insert;
        self.pending = Pending::None;
        self.visual_anchor = None;
        self.coalescing = false;
        self.undo.clear();
        self.redo.clear();
    }

    /// Largest valid cursor index for normal/visual mode (cursor sits *on* a
    /// character, vim-style). Insert mode may also sit at `len`.
    fn normal_max(&self) -> usize {
        self.buf.len().saturating_sub(1)
    }

    fn clamp_cursor(&mut self) {
        let max = self.normal_max();
        if self.cursor > max {
            self.cursor = max;
        }
    }

    fn begin_edit(&mut self, coalesce: bool) {
        if coalesce && self.coalescing {
            return;
        }
        self.undo.push(Snapshot {
            buf: self.buf.clone(),
            cursor: self.cursor,
        });
        self.redo.clear();
        self.coalescing = coalesce;
    }

    fn undo(&mut self) -> bool {
        self.coalescing = false;
        if let Some(snap) = self.undo.pop() {
            self.redo.push(Snapshot {
                buf: self.buf.clone(),
                cursor: self.cursor,
            });
            self.buf = snap.buf;
            self.cursor = snap.cursor;
            self.clamp_cursor();
            true
        } else {
            false
        }
    }

    fn redo(&mut self) -> bool {
        self.coalescing = false;
        if let Some(snap) = self.redo.pop() {
            self.undo.push(Snapshot {
                buf: self.buf.clone(),
                cursor: self.cursor,
            });
            self.buf = snap.buf;
            self.cursor = snap.cursor;
            self.clamp_cursor();
            true
        } else {
            false
        }
    }

    /// Processes a key, mutating editor state and reporting what (if anything)
    /// the caller must do.
    pub fn handle_key(&mut self, key: KeyPress) -> EditorOutcome {
        // Global controls, valid in any mode.
        if key.ctrl {
            match key.code {
                KeyCode::Char('c') => return EditorOutcome::Close,
                KeyCode::Char('n') => return EditorOutcome::ListNav(Dir::Down),
                KeyCode::Char('p') => return EditorOutcome::ListNav(Dir::Up),
                // Requires a terminal stack that disambiguates Ctrl-Enter
                // from Enter (CSI-u / kitty keyboard protocol); otherwise the
                // event arrives as a plain Enter and never reaches here.
                KeyCode::Enter => return EditorOutcome::AltSelect,
                KeyCode::Char('r') if self.mode == EditorMode::Normal => {
                    let changed = self.redo();
                    return EditorOutcome::Consumed {
                        text_changed: changed,
                    };
                }
                _ => return EditorOutcome::Noop,
            }
        }

        // A pending multi-key sequence takes precedence over fresh dispatch.
        if self.pending != Pending::None {
            return self.resolve_pending(key);
        }

        match self.mode {
            EditorMode::Insert => self.handle_insert(key),
            EditorMode::Normal => self.handle_normal(key),
            EditorMode::Visual => self.handle_visual(key),
            EditorMode::Replace => self.handle_replace(key),
        }
    }

    fn handle_insert(&mut self, key: KeyPress) -> EditorOutcome {
        match key.code {
            KeyCode::Char(c) => {
                self.begin_edit(true);
                self.buf.insert(self.cursor, c);
                self.cursor += 1;
                EditorOutcome::Consumed { text_changed: true }
            }
            KeyCode::Backspace => {
                if self.cursor > 0 {
                    self.begin_edit(true);
                    self.cursor -= 1;
                    self.buf.remove(self.cursor);
                    EditorOutcome::Consumed { text_changed: true }
                } else {
                    EditorOutcome::Noop
                }
            }
            KeyCode::Enter => EditorOutcome::Select,
            KeyCode::Esc => {
                self.mode = EditorMode::Normal;
                self.coalescing = false;
                self.cursor = self.cursor.saturating_sub(1);
                EditorOutcome::Consumed {
                    text_changed: false,
                }
            }
            KeyCode::Left => {
                self.cursor = self.cursor.saturating_sub(1);
                EditorOutcome::Consumed {
                    text_changed: false,
                }
            }
            KeyCode::Right => {
                self.cursor = (self.cursor + 1).min(self.buf.len());
                EditorOutcome::Consumed {
                    text_changed: false,
                }
            }
            KeyCode::Up => EditorOutcome::ListNav(Dir::Up),
            KeyCode::Down => EditorOutcome::ListNav(Dir::Down),
        }
    }

    fn handle_replace(&mut self, key: KeyPress) -> EditorOutcome {
        match key.code {
            KeyCode::Char(c) => {
                if self.cursor < self.buf.len() {
                    self.buf[self.cursor] = c;
                } else {
                    self.buf.push(c);
                }
                self.cursor += 1;
                EditorOutcome::Consumed { text_changed: true }
            }
            KeyCode::Backspace | KeyCode::Left => {
                self.cursor = self.cursor.saturating_sub(1);
                EditorOutcome::Consumed {
                    text_changed: false,
                }
            }
            KeyCode::Right => {
                self.cursor = (self.cursor + 1).min(self.buf.len());
                EditorOutcome::Consumed {
                    text_changed: false,
                }
            }
            KeyCode::Esc => {
                self.mode = EditorMode::Normal;
                self.coalescing = false;
                self.clamp_cursor();
                EditorOutcome::Consumed {
                    text_changed: false,
                }
            }
            KeyCode::Enter => EditorOutcome::Select,
            KeyCode::Up => EditorOutcome::ListNav(Dir::Up),
            KeyCode::Down => EditorOutcome::ListNav(Dir::Down),
        }
    }

    #[allow(clippy::too_many_lines)]
    fn handle_normal(&mut self, key: KeyPress) -> EditorOutcome {
        let c = match key.code {
            KeyCode::Char(c) => c,
            KeyCode::Enter => return EditorOutcome::Select,
            KeyCode::Esc => return EditorOutcome::Escape,
            KeyCode::Backspace | KeyCode::Left => {
                self.cursor = self.cursor.saturating_sub(1);
                return EditorOutcome::Consumed {
                    text_changed: false,
                };
            }
            KeyCode::Right => {
                self.cursor = (self.cursor + 1).min(self.normal_max());
                return EditorOutcome::Consumed {
                    text_changed: false,
                };
            }
            KeyCode::Up => return EditorOutcome::ListNav(Dir::Up),
            KeyCode::Down => return EditorOutcome::ListNav(Dir::Down),
        };

        match c {
            // Enter insert mode.
            'i' => self.enter_insert_at(self.cursor),
            'a' => self.enter_insert_at((self.cursor + 1).min(self.buf.len())),
            'I' => self.enter_insert_at(0),
            'A' => self.enter_insert_at(self.buf.len()),
            // Cursor motions.
            'h' | 'l' | '0' | '$' | 'w' | 'W' | 'e' | 'E' | 'b' | 'B' => {
                if let Some(m) = self.motion_for_key(c) {
                    self.cursor = m.target.min(self.normal_max());
                }
                EditorOutcome::Consumed {
                    text_changed: false,
                }
            }
            // Find: wait for target char.
            'f' => self.set_pending(Pending::Find(FindKind::FindFwd)),
            'F' => self.set_pending(Pending::Find(FindKind::FindBack)),
            't' => self.set_pending(Pending::Find(FindKind::TillFwd)),
            'T' => self.set_pending(Pending::Find(FindKind::TillBack)),
            // Operators: wait for a motion.
            'd' => self.set_pending(Pending::Operator(Op::Delete)),
            'c' => self.set_pending(Pending::Operator(Op::Change)),
            // Delete/change to end of line.
            'D' => self.delete_to_end(false),
            'C' => self.delete_to_end(true),
            // Delete char under cursor.
            'x' => {
                if self.cursor < self.buf.len() {
                    self.begin_edit(false);
                    let ch = self.buf.remove(self.cursor);
                    self.register = vec![ch];
                    self.clamp_cursor();
                    EditorOutcome::Consumed { text_changed: true }
                } else {
                    EditorOutcome::Noop
                }
            }
            // Replace.
            'r' => self.set_pending(Pending::Replace1),
            'R' => {
                self.begin_edit(false);
                self.mode = EditorMode::Replace;
                EditorOutcome::Consumed {
                    text_changed: false,
                }
            }
            // Yank: wait for a motion (or `yy` for the whole line).
            'y' => self.set_pending(Pending::Operator(Op::Yank)),
            // Visual.
            'v' => {
                self.mode = EditorMode::Visual;
                self.visual_anchor = Some(self.cursor);
                EditorOutcome::Consumed {
                    text_changed: false,
                }
            }
            // Linewise visual: on a single line, select the whole line.
            'V' => {
                self.mode = EditorMode::Visual;
                self.visual_anchor = Some(0);
                self.cursor = self.normal_max();
                EditorOutcome::Consumed {
                    text_changed: false,
                }
            }
            // Paste after / before the cursor.
            'p' => self.paste(false),
            'P' => self.paste(true),
            // Undo.
            'u' => {
                let changed = self.undo();
                EditorOutcome::Consumed {
                    text_changed: changed,
                }
            }
            // g-prefix (gr = rename).
            'g' => self.set_pending(Pending::GPrefix),
            // Quit (vim-ish): close the plugin from normal mode.
            'q' => EditorOutcome::Close,
            // List navigation / commands.
            'j' => EditorOutcome::ListNav(Dir::Down),
            'k' => EditorOutcome::ListNav(Dir::Up),
            'n' => EditorOutcome::ListCommand(ListCmd::NewPicker),
            'K' => EditorOutcome::ListCommand(ListCmd::Kill),
            '?' => EditorOutcome::ListCommand(ListCmd::Help),
            _ => EditorOutcome::Noop,
        }
    }

    fn handle_visual(&mut self, key: KeyPress) -> EditorOutcome {
        let c = match key.code {
            KeyCode::Char(c) => c,
            KeyCode::Esc => {
                self.mode = EditorMode::Normal;
                self.visual_anchor = None;
                return EditorOutcome::Consumed {
                    text_changed: false,
                };
            }
            KeyCode::Left => {
                self.cursor = self.cursor.saturating_sub(1);
                return EditorOutcome::Consumed {
                    text_changed: false,
                };
            }
            KeyCode::Right => {
                self.cursor = (self.cursor + 1).min(self.normal_max());
                return EditorOutcome::Consumed {
                    text_changed: false,
                };
            }
            _ => {
                return EditorOutcome::Noop;
            }
        };

        match c {
            'h' | 'l' | '0' | '$' | 'w' | 'W' | 'e' | 'E' | 'b' | 'B' => {
                if let Some(m) = self.motion_for_key(c) {
                    self.cursor = m.target.min(self.normal_max());
                }
                EditorOutcome::Consumed {
                    text_changed: false,
                }
            }
            'f' => self.set_pending(Pending::Find(FindKind::FindFwd)),
            'F' => self.set_pending(Pending::Find(FindKind::FindBack)),
            't' => self.set_pending(Pending::Find(FindKind::TillFwd)),
            'T' => self.set_pending(Pending::Find(FindKind::TillBack)),
            'd' | 'x' => self.visual_delete(false),
            'c' => self.visual_delete(true),
            'y' => self.visual_yank(),
            'v' | 'V' => {
                self.mode = EditorMode::Normal;
                self.visual_anchor = None;
                EditorOutcome::Consumed {
                    text_changed: false,
                }
            }
            _ => EditorOutcome::Noop,
        }
    }

    fn enter_insert_at(&mut self, pos: usize) -> EditorOutcome {
        self.cursor = pos;
        self.mode = EditorMode::Insert;
        self.coalescing = false;
        EditorOutcome::Consumed {
            text_changed: false,
        }
    }

    fn set_pending(&mut self, pending: Pending) -> EditorOutcome {
        self.pending = pending;
        EditorOutcome::Consumed {
            text_changed: false,
        }
    }

    fn delete_to_end(&mut self, change: bool) -> EditorOutcome {
        if self.cursor < self.buf.len() {
            self.begin_edit(false);
            self.register = self.buf.split_off(self.cursor);
            if change {
                self.mode = EditorMode::Insert;
                self.coalescing = false;
            } else {
                self.clamp_cursor();
            }
            EditorOutcome::Consumed { text_changed: true }
        } else if change {
            self.mode = EditorMode::Insert;
            self.coalescing = false;
            EditorOutcome::Consumed {
                text_changed: false,
            }
        } else {
            EditorOutcome::Noop
        }
    }

    /// Pastes the register. `p` inserts after the cursor, `P` before it; the
    /// cursor lands on the last pasted character (vim semantics).
    fn paste(&mut self, before: bool) -> EditorOutcome {
        if self.register.is_empty() {
            return EditorOutcome::Noop;
        }
        self.begin_edit(false);
        let at = if before {
            self.cursor.min(self.buf.len())
        } else if self.buf.is_empty() {
            0
        } else {
            (self.cursor + 1).min(self.buf.len())
        };
        let reg = self.register.clone();
        for (i, ch) in reg.iter().enumerate() {
            self.buf.insert(at + i, *ch);
        }
        self.cursor = (at + reg.len()).saturating_sub(1);
        EditorOutcome::Consumed { text_changed: true }
    }

    fn visual_delete(&mut self, change: bool) -> EditorOutcome {
        let anchor = self.visual_anchor.unwrap_or(self.cursor);
        let start = anchor.min(self.cursor);
        let end = (anchor.max(self.cursor) + 1).min(self.buf.len());
        self.visual_anchor = None;
        if start < end {
            self.begin_edit(false);
            self.register = self.buf[start..end].to_vec();
            self.buf.drain(start..end);
            self.cursor = start;
            if change {
                self.mode = EditorMode::Insert;
                self.coalescing = false;
            } else {
                self.mode = EditorMode::Normal;
                self.clamp_cursor();
            }
            EditorOutcome::Consumed { text_changed: true }
        } else {
            self.mode = if change {
                EditorMode::Insert
            } else {
                EditorMode::Normal
            };
            EditorOutcome::Consumed {
                text_changed: false,
            }
        }
    }

    fn visual_yank(&mut self) -> EditorOutcome {
        let anchor = self.visual_anchor.unwrap_or(self.cursor);
        let start = anchor.min(self.cursor);
        let end = (anchor.max(self.cursor) + 1).min(self.buf.len());
        self.visual_anchor = None;
        self.mode = EditorMode::Normal;
        if start < end {
            self.register = self.buf[start..end].to_vec();
            self.cursor = start;
            self.clamp_cursor();
        }
        EditorOutcome::Consumed {
            text_changed: false,
        }
    }

    fn resolve_pending(&mut self, key: KeyPress) -> EditorOutcome {
        let pending = self.pending;
        self.pending = Pending::None;
        match pending {
            Pending::None => EditorOutcome::Noop,
            Pending::Operator(op) => self.resolve_operator(op, key),
            Pending::Find(kind) => self.resolve_find(kind, key),
            Pending::OperatorFind(op, kind) => self.resolve_operator_find(op, kind, key),
            Pending::Replace1 => self.resolve_replace1(key),
            Pending::GPrefix => Self::resolve_gprefix(key),
        }
    }

    fn resolve_operator(&mut self, op: Op, key: KeyPress) -> EditorOutcome {
        let KeyCode::Char(c) = key.code else {
            return EditorOutcome::Noop;
        };

        // Linewise yank: `yy` copies the whole line, no text change.
        if op == Op::Yank && c == 'y' {
            if !self.buf.is_empty() {
                self.register.clone_from(&self.buf);
            }
            return EditorOutcome::Consumed {
                text_changed: false,
            };
        }

        // Linewise: `dd` / `cc` clear the (single) line.
        if (op == Op::Delete && c == 'd') || (op == Op::Change && c == 'c') {
            if self.buf.is_empty() && op == Op::Delete {
                return EditorOutcome::Noop;
            }
            self.begin_edit(false);
            self.register = std::mem::take(&mut self.buf);
            self.cursor = 0;
            if op == Op::Change {
                self.mode = EditorMode::Insert;
                self.coalescing = false;
            }
            return EditorOutcome::Consumed { text_changed: true };
        }

        // `df<char>` etc.: defer to the find target.
        if let Some(kind) = find_kind(c) {
            self.pending = Pending::OperatorFind(op, kind);
            return EditorOutcome::Consumed {
                text_changed: false,
            };
        }

        self.motion_for_key(c)
            .map_or(EditorOutcome::Noop, |m| self.apply_operator_motion(op, &m))
    }

    fn resolve_operator_find(&mut self, op: Op, kind: FindKind, key: KeyPress) -> EditorOutcome {
        let KeyCode::Char(c) = key.code else {
            return EditorOutcome::Noop;
        };
        self.find_char(kind, c)
            .map_or(EditorOutcome::Noop, |target| {
                let forward = matches!(kind, FindKind::FindFwd | FindKind::TillFwd);
                let m = Motion {
                    target,
                    inclusive: forward,
                    forward,
                };
                self.apply_operator_motion(op, &m)
            })
    }

    fn resolve_find(&mut self, kind: FindKind, key: KeyPress) -> EditorOutcome {
        let KeyCode::Char(c) = key.code else {
            return EditorOutcome::Noop;
        };
        if let Some(target) = self.find_char(kind, c) {
            self.cursor = target.min(self.normal_max());
        }
        EditorOutcome::Consumed {
            text_changed: false,
        }
    }

    fn resolve_replace1(&mut self, key: KeyPress) -> EditorOutcome {
        let KeyCode::Char(c) = key.code else {
            return EditorOutcome::Noop;
        };
        if self.cursor < self.buf.len() {
            self.begin_edit(false);
            self.buf[self.cursor] = c;
            EditorOutcome::Consumed { text_changed: true }
        } else {
            EditorOutcome::Noop
        }
    }

    const fn resolve_gprefix(key: KeyPress) -> EditorOutcome {
        match key.code {
            KeyCode::Char('r') => EditorOutcome::ListCommand(ListCmd::RenameCurrent),
            KeyCode::Char('d') => EditorOutcome::ListCommand(ListCmd::Detach),
            KeyCode::Char('a') => EditorOutcome::ListCommand(ListCmd::AttachPath),
            _ => EditorOutcome::Noop,
        }
    }

    fn apply_operator_motion(&mut self, op: Op, m: &Motion) -> EditorOutcome {
        let (start, end) = if m.forward {
            let end = if m.inclusive { m.target + 1 } else { m.target };
            (self.cursor, end.min(self.buf.len()))
        } else {
            (m.target, self.cursor)
        };

        // Yank copies the span without altering the buffer; the cursor moves to
        // the start of the yanked region (vim semantics).
        if op == Op::Yank {
            if start < end {
                self.register = self.buf[start..end].to_vec();
                self.cursor = start.min(self.normal_max());
            }
            return EditorOutcome::Consumed {
                text_changed: false,
            };
        }

        if start < end {
            self.begin_edit(false);
            self.register = self.buf[start..end].to_vec();
            self.buf.drain(start..end);
            self.cursor = start;
            if op == Op::Change {
                self.mode = EditorMode::Insert;
                self.coalescing = false;
            } else {
                self.clamp_cursor();
            }
            EditorOutcome::Consumed { text_changed: true }
        } else if op == Op::Change {
            self.mode = EditorMode::Insert;
            self.coalescing = false;
            EditorOutcome::Consumed {
                text_changed: false,
            }
        } else {
            EditorOutcome::Noop
        }
    }

    fn motion_for_key(&self, c: char) -> Option<Motion> {
        let n = self.buf.len();
        let m = match c {
            'h' => Motion {
                target: self.cursor.saturating_sub(1),
                inclusive: false,
                forward: false,
            },
            'l' => Motion {
                target: (self.cursor + 1).min(n),
                inclusive: false,
                forward: true,
            },
            '0' => Motion {
                target: 0,
                inclusive: false,
                forward: false,
            },
            '$' => Motion {
                target: n.saturating_sub(1),
                inclusive: true,
                forward: true,
            },
            'w' => Motion {
                target: word_fwd(&self.buf, self.cursor, false),
                inclusive: false,
                forward: true,
            },
            'W' => Motion {
                target: word_fwd(&self.buf, self.cursor, true),
                inclusive: false,
                forward: true,
            },
            'e' => Motion {
                target: word_end(&self.buf, self.cursor, false),
                inclusive: true,
                forward: true,
            },
            'E' => Motion {
                target: word_end(&self.buf, self.cursor, true),
                inclusive: true,
                forward: true,
            },
            'b' => Motion {
                target: word_back(&self.buf, self.cursor, false),
                inclusive: false,
                forward: false,
            },
            'B' => Motion {
                target: word_back(&self.buf, self.cursor, true),
                inclusive: false,
                forward: false,
            },
            _ => return None,
        };
        Some(m)
    }

    /// Finds the cursor-landing position for a find motion (with the `t`/`T`
    /// "till" offset already applied), or `None` if the target isn't present.
    fn find_char(&self, kind: FindKind, target: char) -> Option<usize> {
        let n = self.buf.len();
        match kind {
            FindKind::FindFwd => (self.cursor + 1..n).find(|&i| self.buf[i] == target),
            FindKind::TillFwd => (self.cursor + 1..n)
                .find(|&i| self.buf[i] == target)
                .map(|i| i.saturating_sub(1)),
            FindKind::FindBack => (0..self.cursor).rev().find(|&i| self.buf[i] == target),
            FindKind::TillBack => (0..self.cursor)
                .rev()
                .find(|&i| self.buf[i] == target)
                .map(|i| i + 1),
        }
    }
}

const fn find_kind(c: char) -> Option<FindKind> {
    match c {
        'f' => Some(FindKind::FindFwd),
        'F' => Some(FindKind::FindBack),
        't' => Some(FindKind::TillFwd),
        'T' => Some(FindKind::TillBack),
        _ => None,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CharClass {
    Space,
    Word,
    Punct,
}

fn class(c: char, big: bool) -> CharClass {
    if c.is_whitespace() {
        CharClass::Space
    } else if big || c.is_alphanumeric() || c == '_' {
        CharClass::Word
    } else {
        CharClass::Punct
    }
}

/// `w` / `W`: index of the start of the next word (may return `len`).
fn word_fwd(chars: &[char], pos: usize, big: bool) -> usize {
    let n = chars.len();
    if pos >= n {
        return n;
    }
    let mut i = pos;
    let start_class = class(chars[i], big);
    if start_class != CharClass::Space {
        while i < n && class(chars[i], big) == start_class {
            i += 1;
        }
    }
    while i < n && class(chars[i], big) == CharClass::Space {
        i += 1;
    }
    i
}

/// `e` / `E`: index of the end of the next word.
fn word_end(chars: &[char], pos: usize, big: bool) -> usize {
    let n = chars.len();
    if n == 0 {
        return 0;
    }
    let mut i = pos + 1;
    while i < n && class(chars[i], big) == CharClass::Space {
        i += 1;
    }
    if i < n {
        let cls = class(chars[i], big);
        while i + 1 < n && class(chars[i + 1], big) == cls {
            i += 1;
        }
    }
    i.min(n - 1)
}

/// `b` / `B`: index of the start of the current/previous word.
fn word_back(chars: &[char], pos: usize, big: bool) -> usize {
    if pos == 0 {
        return 0;
    }
    let mut i = pos - 1;
    while i > 0 && class(chars[i], big) == CharClass::Space {
        i -= 1;
    }
    if class(chars[i], big) == CharClass::Space {
        return 0;
    }
    let cls = class(chars[i], big);
    while i > 0 && class(chars[i - 1], big) == cls {
        i -= 1;
    }
    i
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ed(text: &str) -> LineEditor {
        let mut e = LineEditor::new();
        e.set_text(text);
        e
    }

    /// Put `e` into normal mode without disturbing the buffer.
    fn to_normal(e: &mut LineEditor) {
        e.handle_key(KeyPress::key(KeyCode::Esc));
    }

    fn feed(e: &mut LineEditor, keys: &str) {
        for c in keys.chars() {
            e.handle_key(KeyPress::ch(c));
        }
    }

    #[test]
    fn launches_in_insert_and_types() {
        let mut e = LineEditor::new();
        assert_eq!(e.mode(), EditorMode::Insert);
        feed(&mut e, "abc");
        assert_eq!(e.text(), "abc");
        assert_eq!(e.cursor(), 3);
    }

    #[test]
    fn esc_enters_normal_and_moves_left() {
        let mut e = ed("abc");
        // set_text leaves us in insert with cursor at end (3).
        to_normal(&mut e);
        assert_eq!(e.mode(), EditorMode::Normal);
        assert_eq!(e.cursor(), 2);
    }

    #[test]
    fn ctrl_c_closes_in_insert() {
        let mut e = LineEditor::new();
        assert_eq!(e.handle_key(KeyPress::ctrl('c')), EditorOutcome::Close);
    }

    #[test]
    fn esc_in_normal_reports_escape() {
        let mut e = ed("abc");
        to_normal(&mut e);
        assert_eq!(
            e.handle_key(KeyPress::key(KeyCode::Esc)),
            EditorOutcome::Escape
        );
    }

    #[test]
    fn jk_navigate_in_normal() {
        let mut e = ed("abc");
        to_normal(&mut e);
        assert_eq!(
            e.handle_key(KeyPress::ch('j')),
            EditorOutcome::ListNav(Dir::Down)
        );
        assert_eq!(
            e.handle_key(KeyPress::ch('k')),
            EditorOutcome::ListNav(Dir::Up)
        );
        // j/k did not change the text.
        assert_eq!(e.text(), "abc");
    }

    #[test]
    fn ctrl_np_navigate_in_insert() {
        let mut e = ed("abc");
        assert_eq!(
            e.handle_key(KeyPress::ctrl('n')),
            EditorOutcome::ListNav(Dir::Down)
        );
        assert_eq!(
            e.handle_key(KeyPress::ctrl('p')),
            EditorOutcome::ListNav(Dir::Up)
        );
    }

    #[test]
    fn dw_deletes_word() {
        let mut e = ed("foo bar baz");
        to_normal(&mut e);
        feed(&mut e, "0"); // cursor to start
        feed(&mut e, "dw");
        assert_eq!(e.text(), "bar baz");
    }

    #[test]
    fn dd_clears_line() {
        let mut e = ed("hello world");
        to_normal(&mut e);
        feed(&mut e, "dd");
        assert_eq!(e.text(), "");
    }

    #[test]
    fn cc_clears_and_enters_insert() {
        let mut e = ed("hello");
        to_normal(&mut e);
        feed(&mut e, "cc");
        assert_eq!(e.text(), "");
        assert_eq!(e.mode(), EditorMode::Insert);
    }

    #[test]
    fn df_deletes_through_char() {
        let mut e = ed("foo-bar");
        to_normal(&mut e);
        feed(&mut e, "0");
        feed(&mut e, "df-");
        assert_eq!(e.text(), "bar");
    }

    #[test]
    fn ct_changes_till_char() {
        let mut e = ed("foo/bar");
        to_normal(&mut e);
        feed(&mut e, "0");
        feed(&mut e, "ct/");
        assert_eq!(e.text(), "/bar");
        assert_eq!(e.mode(), EditorMode::Insert);
    }

    #[test]
    fn big_d_and_c() {
        let mut e = ed("hello world");
        to_normal(&mut e);
        feed(&mut e, "0");
        // move to the space (index 5)
        feed(&mut e, "fw"); // find 'w' -> index 6
        feed(&mut e, "D");
        assert_eq!(e.text(), "hello ");
    }

    #[test]
    fn replace_char() {
        let mut e = ed("cat");
        to_normal(&mut e);
        feed(&mut e, "0");
        feed(&mut e, "rb");
        assert_eq!(e.text(), "bat");
        assert_eq!(e.mode(), EditorMode::Normal);
    }

    #[test]
    fn replace_mode_overtypes() {
        let mut e = ed("cat");
        to_normal(&mut e);
        feed(&mut e, "0");
        feed(&mut e, "R");
        assert_eq!(e.mode(), EditorMode::Replace);
        feed(&mut e, "do");
        assert_eq!(e.text(), "dot");
    }

    #[test]
    fn visual_delete() {
        let mut e = ed("hello");
        to_normal(&mut e);
        feed(&mut e, "0");
        feed(&mut e, "v"); // anchor at 0
        feed(&mut e, "l"); // extend to 1
        feed(&mut e, "d"); // delete [0,2)
        assert_eq!(e.text(), "llo");
    }

    #[test]
    fn paste_after_delete() {
        let mut e = ed("ab");
        to_normal(&mut e);
        feed(&mut e, "0");
        feed(&mut e, "x"); // delete 'a', register="a", buf="b"
        feed(&mut e, "p"); // paste after cursor -> "ba"
        assert_eq!(e.text(), "ba");
    }

    #[test]
    fn paste_before_with_capital_p() {
        let mut e = ed("ab");
        to_normal(&mut e);
        feed(&mut e, "0"); // cursor on 'a'
        feed(&mut e, "x"); // delete 'a', register="a", buf="b", cursor on 'b'
        feed(&mut e, "P"); // paste BEFORE cursor -> "ab"
        assert_eq!(e.text(), "ab");
        assert_eq!(e.cursor(), 0);
    }

    #[test]
    fn undo_redo_roundtrip() {
        let mut e = ed("hello");
        to_normal(&mut e);
        feed(&mut e, "dd"); // -> ""
        assert_eq!(e.text(), "");
        feed(&mut e, "u"); // undo -> "hello"
        assert_eq!(e.text(), "hello");
        e.handle_key(KeyPress::ctrl('r')); // redo -> ""
        assert_eq!(e.text(), "");
    }

    #[test]
    fn undo_groups_insert_burst() {
        let mut e = ed("");
        feed(&mut e, "abc"); // one insert burst
        to_normal(&mut e);
        feed(&mut e, "u");
        assert_eq!(e.text(), "");
    }

    #[test]
    fn gr_emits_rename_command() {
        let mut e = ed("name");
        to_normal(&mut e);
        feed(&mut e, "g");
        assert_eq!(
            e.handle_key(KeyPress::ch('r')),
            EditorOutcome::ListCommand(ListCmd::RenameCurrent)
        );
    }

    #[test]
    fn bare_r_replaces_not_rename() {
        let mut e = ed("cat");
        to_normal(&mut e);
        feed(&mut e, "0");
        // 'r' then 'x' replaces first char with 'x'; must NOT be rename.
        feed(&mut e, "rx");
        assert_eq!(e.text(), "xat");
    }

    #[test]
    fn n_and_kill_commands() {
        let mut e = ed("");
        to_normal(&mut e);
        assert_eq!(
            e.handle_key(KeyPress::ch('n')),
            EditorOutcome::ListCommand(ListCmd::NewPicker)
        );
        assert_eq!(
            e.handle_key(KeyPress::ch('K')),
            EditorOutcome::ListCommand(ListCmd::Kill)
        );
    }

    #[test]
    fn enter_selects() {
        let mut e = ed("x");
        assert_eq!(
            e.handle_key(KeyPress::key(KeyCode::Enter)),
            EditorOutcome::Select
        );
        to_normal(&mut e);
        assert_eq!(
            e.handle_key(KeyPress::key(KeyCode::Enter)),
            EditorOutcome::Select
        );
    }

    #[test]
    fn find_not_present_is_noop_move() {
        let mut e = ed("abc");
        to_normal(&mut e);
        feed(&mut e, "0");
        feed(&mut e, "fz"); // 'z' not present
        assert_eq!(e.cursor(), 0);
    }

    #[test]
    fn append_inserts_after_cursor() {
        let mut e = ed("ac");
        to_normal(&mut e);
        feed(&mut e, "0"); // cursor at 'a'
        feed(&mut e, "a"); // insert after 'a'
        feed(&mut e, "b");
        assert_eq!(e.text(), "abc");
    }

    #[test]
    fn q_in_normal_closes() {
        let mut e = ed("");
        to_normal(&mut e);
        assert_eq!(e.handle_key(KeyPress::ch('q')), EditorOutcome::Close);
    }

    #[test]
    fn q_in_insert_is_text() {
        let mut e = ed("");
        feed(&mut e, "q");
        assert_eq!(e.text(), "q");
    }

    #[test]
    fn yw_yanks_word_without_deleting_then_paste() {
        let mut e = ed("foo bar");
        to_normal(&mut e);
        feed(&mut e, "0");
        feed(&mut e, "yw"); // yank "foo " into register, buffer unchanged
        assert_eq!(e.text(), "foo bar");
        feed(&mut e, "$"); // cursor to end
        feed(&mut e, "p"); // paste after end
        assert_eq!(e.text(), "foo barfoo ");
    }

    #[test]
    fn yy_yanks_whole_line() {
        let mut e = ed("hello");
        to_normal(&mut e);
        feed(&mut e, "yy");
        assert_eq!(e.text(), "hello"); // unchanged
        feed(&mut e, "$");
        feed(&mut e, "p");
        assert_eq!(e.text(), "hellohello");
    }

    #[test]
    fn visual_v_selects_whole_line_and_deletes() {
        let mut e = ed("hello world");
        to_normal(&mut e);
        feed(&mut e, "V"); // select whole line
        assert_eq!(e.visual_selection(), Some((0, 10)));
        feed(&mut e, "d"); // delete it
        assert_eq!(e.text(), "");
    }

    #[test]
    fn visual_y_yanks_selection() {
        let mut e = ed("hello");
        to_normal(&mut e);
        feed(&mut e, "0");
        feed(&mut e, "v"); // anchor 0
        feed(&mut e, "l"); // extend to 1 -> "he"
        feed(&mut e, "y"); // yank, back to normal
        assert_eq!(e.mode(), EditorMode::Normal);
        assert_eq!(e.text(), "hello"); // unchanged
        feed(&mut e, "$");
        feed(&mut e, "p");
        assert_eq!(e.text(), "hellohe");
    }

    #[test]
    fn visual_selection_reports_range() {
        let mut e = ed("hello");
        to_normal(&mut e);
        feed(&mut e, "0"); // cursor at 0
        feed(&mut e, "v"); // anchor at 0
        feed(&mut e, "ll"); // extend to 2
        assert_eq!(e.visual_selection(), Some((0, 2)));
        // Leaving visual clears the selection.
        e.handle_key(KeyPress::key(KeyCode::Esc));
        assert_eq!(e.visual_selection(), None);
    }

    #[test]
    fn utf8_word_motion() {
        let mut e = ed("café bar");
        to_normal(&mut e);
        feed(&mut e, "0");
        feed(&mut e, "dw");
        assert_eq!(e.text(), "bar");
    }
}
