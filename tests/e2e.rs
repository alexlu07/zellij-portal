//! End-to-end tests that drive the **real Zellij binary** with the **real
//! compiled plugin**, inside tmux panes.
//!
//! No part of Zellij is mocked: each test spawns real Zellij sessions (each
//! session is its own server process, exactly as in production), loads the
//! release wasm through a `LaunchOrFocusPlugin` keybind, injects keystrokes via
//! tmux, and asserts on both `zellij list-sessions` (host truth) and the
//! rendered plugin UI (captured from the tmux pane).
//!
//! # Isolation
//!
//! Every test builds its own [`World`]:
//! - a throwaway `HOME` (so shell rc files, the Zellij cache -- and therefore
//!   the plugin's `/cache` storage and permission grants -- are all private),
//! - a short `ZELLIJ_SOCKET_DIR` under `/tmp` (session servers and
//!   `list-sessions` are scoped to it; the 104-char unix socket path limit
//!   forbids long paths here),
//! - a dedicated tmux server (`tmux -L <socket>`), so the developer's real
//!   tmux and Zellij are untouched.
//!
//! # Requirements
//!
//! `tmux` and `zellij` on `PATH`, and the plugin wasm built for release
//! (`make build`). Run via `make e2e`; the tests are `#[ignore]`d so plain
//! `cargo test` stays fast. They must run single-threaded (`--test-threads=1`)
//! -- each world is isolated, but serial runs keep timing deterministic.
//!
//! # Timing model
//!
//! Everything is asynchronous (Zellij's session poll is 1s, renames apply
//! lazily at plugin open), so assertions poll with [`World::wait_until`] /
//! [`World::wait_sessions`] and then re-assert after a settle delay wherever
//! the historical bugs were *reversions* (state that was briefly correct and
//! then flipped back).

use std::path::PathBuf;
use std::process::Command;
use std::thread::sleep;
use std::time::{Duration, Instant};

/// Polling timeout for a single expectation.
const WAIT: Duration = Duration::from_secs(20);
/// Settle delay used to catch reversion bugs: long enough to span several
/// Zellij session-poll ticks (1s each).
const SETTLE: Duration = Duration::from_secs(3);

/// One isolated Zellij+tmux universe for a single test.
struct World {
    home: PathBuf,
    zellij_sock: PathBuf,
    config_dir: PathBuf,
    tmux_socket: String,
}

impl World {
    fn new(name: &str) -> Self {
        Self::with_config(name, "", "")
    }

    /// Like [`World::new`], with extra KDL spliced into the zellij config:
    /// `config_extra` at the top level (e.g. `default_layout "x"`) and
    /// `plugin_extra` inside the plugin's configuration block.
    fn with_config(name: &str, config_extra: &str, plugin_extra: &str) -> Self {
        let wasm = wasm_path();
        assert!(
            wasm.exists(),
            "plugin wasm not built: {} (run `make build` or `make e2e`)",
            wasm.display()
        );

        // Canonicalized: macOS's temp dir lives behind the `/var` -> `/private/var`
        // symlink, and `fd` prints resolved paths -- a non-canonical HOME would
        // never prefix-match the scan output, breaking `~/` path display.
        let home = std::env::temp_dir()
            .canonicalize()
            .unwrap()
            .join(format!("zess-e2e-{name}-{}", std::process::id()));
        // Unix socket paths are limited to ~104 bytes on macOS; keep it short.
        let zellij_sock = PathBuf::from(format!("/tmp/ze-{}-{name}", std::process::id()));
        let config_dir = home.join(".config/zellij");
        let _ = std::fs::remove_dir_all(&home);
        let _ = std::fs::remove_dir_all(&zellij_sock);

        // Project tree: two same-basename directories (the dedup scenario)
        // plus a unique one.
        for dir in [
            "Projects/robocup-mj/austinvilla-system",
            "Projects/AMRL/austinvilla-system",
            "Projects/solo",
        ] {
            std::fs::create_dir_all(home.join(dir)).unwrap();
        }
        std::fs::create_dir_all(&config_dir).unwrap();
        std::fs::create_dir_all(&zellij_sock).unwrap();

        // Mirrors the real setup: plugin bound to Alt-s as a floating pane.
        // Zellij's default keybinds are deliberately kept (tests must
        // experience the same key shadowing a real user does -- e.g. Ctrl-n is
        // Zellij's resize mode).
        let config = format!(
            r#"default_shell "/bin/zsh"
pane_frames false
simplified_ui true
show_startup_tips false
show_release_notes false
{config_extra}
keybinds {{
    shared {{
        bind "Alt s" {{
            LaunchOrFocusPlugin "file:{wasm}" {{
                floating true
                move_to_focused_tab true
                scan_paths "~/Projects"
                scan_depth "3"
                {plugin_extra}
            }}
        }}
    }}
}}
"#,
            wasm = wasm.display()
        );
        std::fs::write(config_dir.join("config.kdl"), config).unwrap();

        Self {
            home,
            zellij_sock,
            config_dir,
            tmux_socket: format!("zess-e2e-{name}"),
        }
    }

    /// Runs a tmux command against this world's private tmux server.
    fn tmux(&self, args: &[&str]) -> String {
        let out = Command::new("tmux")
            .arg("-L")
            .arg(&self.tmux_socket)
            .args(args)
            .output()
            .expect("failed to run tmux");
        assert!(
            out.status.success(),
            "tmux {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    /// Starts a new Zellij session in its own tmux session (= its own client
    /// pane) and waits until it is up.
    fn spawn(&self, window: &str, zellij_session: &str) {
        let home = self.home.to_str().unwrap();
        self.tmux(&[
            "new-session",
            "-d",
            "-s",
            window,
            "-x",
            "220",
            "-y",
            "50",
            "-c",
            home,
            "env",
            &format!("HOME={home}"),
            &format!("ZELLIJ_SOCKET_DIR={}", self.zellij_sock.display()),
            &format!("ZELLIJ_CONFIG_DIR={}", self.config_dir.display()),
            "zellij",
            "-s",
            zellij_session,
        ]);
        self.wait_attached(window, zellij_session);
    }

    /// Waits until the client in `window` is attached to `zellij_session`.
    ///
    /// Layout-independent: sessions created by the plugin use its builtin
    /// layout, which has no tab bar, so the "Zellij (<name>)" banner can't be
    /// relied on. Instead, ask the shell inside the session: type an `echo` of
    /// `$ZELLIJ_SESSION_NAME` (tagged with a nonce so stale output from an
    /// earlier probe never matches) and wait for its expansion.
    ///
    /// Only valid for sessions still carrying their creation name: the env
    /// var is baked in at shell spawn and goes stale after a rename (as does
    /// `zellij list-sessions`' own "(current)" detection). To verify
    /// attachment to a *renamed* session, open the plugin and assert on its
    /// pinned current row instead.
    fn wait_attached(&self, window: &str, zellij_session: &str) {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static PROBE: AtomicUsize = AtomicUsize::new(0);
        let nonce = PROBE.fetch_add(1, Ordering::Relaxed);

        // Give the switch a beat so the probe lands in the new session's
        // shell, not the one being left.
        sleep(Duration::from_millis(800));
        // Zellij 0.46 opens a desktop setup dialog on first run even when
        // startup tips are disabled. Dismiss it before sending Enter.
        if self.capture(window).contains("Welcome to Zellij!") {
            self.key(window, "C-c");
            self.wait_until(window, "desktop setup dismissed", |cap| {
                !cap.contains("Welcome to Zellij!")
            });
        }
        self.text(window, &format!("echo ZSN{nonce}=$ZELLIJ_SESSION_NAME"));
        self.key(window, "Enter");
        let want = format!("ZSN{nonce}={zellij_session}");
        self.wait_until(window, &format!("attached to {zellij_session}"), |cap| {
            cap.contains(&want)
        });
    }

    /// Sends a named tmux key ("Escape", "Enter", "M-s", single chars, ...).
    fn key(&self, window: &str, key: &str) {
        self.tmux(&["send-keys", "-t", window, key]);
        sleep(Duration::from_millis(250));
    }

    /// Sends Ctrl-Enter as its raw CSI-u encoding (`ESC [13;5u`).
    ///
    /// `send-keys C-Enter` degrades to a plain Enter unless tmux's
    /// extended-keys negotiation is active end-to-end; pasting the raw
    /// sequence bypasses tmux's key translation and Zellij parses it into
    /// `Enter + Ctrl` for the plugin (verified against zellij 0.44).
    fn key_ctrl_enter(&self, window: &str) {
        use std::io::Write;
        let mut child = Command::new("tmux")
            .args([
                "-L",
                &self.tmux_socket,
                "load-buffer",
                "-b",
                "zess-raw",
                "-",
            ])
            .stdin(std::process::Stdio::piped())
            .spawn()
            .expect("failed to spawn tmux load-buffer");
        child
            .stdin
            .take()
            .expect("stdin piped")
            .write_all(b"\x1b[13;5u")
            .expect("failed to write raw key sequence");
        assert!(child.wait().expect("tmux load-buffer").success());
        self.tmux(&["paste-buffer", "-d", "-b", "zess-raw", "-t", window]);
        sleep(Duration::from_millis(250));
    }

    /// Types text literally into the focused pane.
    fn text(&self, window: &str, text: &str) {
        self.tmux(&["send-keys", "-t", window, "-l", "--", text]);
        sleep(Duration::from_millis(350));
    }

    /// Captures the visible pane content (plain text).
    fn capture(&self, window: &str) -> String {
        self.tmux(&["capture-pane", "-t", window, "-p"])
    }

    /// Captures the visible pane content with ANSI escape sequences preserved
    /// (needed to detect the selection-highlight background).
    fn capture_ansi(&self, window: &str) -> String {
        self.tmux(&["capture-pane", "-t", window, "-p", "-e"])
    }

    /// Polls the pane until `pred` accepts the capture; panics with the last
    /// capture on timeout.
    fn wait_until(&self, window: &str, what: &str, pred: impl Fn(&str) -> bool) -> String {
        let start = Instant::now();
        let mut cap = String::new();
        while start.elapsed() < WAIT {
            cap = self.capture(window);
            if pred(&cap) {
                return cap;
            }
            sleep(Duration::from_millis(200));
        }
        panic!("timed out waiting for: {what}\n--- last capture ---\n{cap}");
    }

    /// Live Zellij session names in this world, per `zellij list-sessions`.
    fn sessions(&self) -> Vec<String> {
        let out = Command::new("zellij")
            .env("HOME", &self.home)
            .env("ZELLIJ_SOCKET_DIR", &self.zellij_sock)
            .env("ZELLIJ_CONFIG_DIR", &self.config_dir)
            .arg("list-sessions")
            .output()
            .expect("failed to run zellij list-sessions");
        // Exits non-zero when no sessions exist; that's an empty world.
        let stdout = String::from_utf8_lossy(&out.stdout);
        stdout
            .lines()
            .filter_map(|line| {
                let clean = strip_ansi(line);
                clean.split_whitespace().next().map(str::to_string)
            })
            .filter(|name| !name.is_empty())
            .collect()
    }

    /// Polls `zellij list-sessions` until `pred` accepts the (sorted) names.
    /// `window` is only used to include a pane capture in the timeout panic.
    fn wait_sessions(
        &self,
        window: &str,
        what: &str,
        pred: impl Fn(&[String]) -> bool,
    ) -> Vec<String> {
        let start = Instant::now();
        let mut names = Vec::new();
        while start.elapsed() < WAIT {
            names = self.sessions();
            names.sort();
            if pred(&names) {
                return names;
            }
            sleep(Duration::from_millis(200));
        }
        panic!(
            "timed out waiting for sessions: {what}\n--- last list ---\n{names:?}\n--- pane ---\n{}",
            self.capture(window)
        );
    }

    /// Opens the plugin with Alt-s, granting permissions if this is the
    /// world's first open, and waits for the sessions screen title.
    fn open_plugin(&self, window: &str) {
        self.key(window, "M-s");
        let cap = self.wait_until(window, "plugin pane (or permission prompt)", |c| {
            c.contains("Sessions (") || c.contains("Allow? (y/n)")
        });
        if cap.contains("Allow? (y/n)") {
            self.key(window, "y");
            self.wait_until(window, "plugin pane after permission grant", |c| {
                c.contains("Sessions (")
            });
        }
    }

    /// Creates a session from the picker: `n` from normal mode, type `query`
    /// (which must narrow the picker to exactly the wanted directory as the
    /// top row), Enter, then wait until the client lands in `expect_session`.
    fn create_from_picker(&self, window: &str, query: &str, expect_session: &str) {
        self.key(window, "Escape");
        self.key(window, "n");
        self.wait_until(window, "picker screen", |c| c.contains("New Session"));
        self.text(window, query);
        let path_fragment = format!("~/Projects/{}", query_to_path(query));
        self.wait_until(window, &format!("picker row {path_fragment}"), |c| {
            c.contains(&path_fragment)
        });
        self.key(window, "Enter");
        self.wait_attached(window, expect_session);
    }

    /// Writes a layout named `name` into the world's zellij layout dir whose
    /// single pane prints `marker` and then execs an interactive shell, so a
    /// session created with it is visibly tagged (and still scriptable).
    fn write_marker_layout(&self, name: &str, marker: &str) {
        let layouts = self.config_dir.join("layouts");
        std::fs::create_dir_all(&layouts).unwrap();
        let kdl = format!(
            "layout {{\n    pane command=\"sh\" {{\n        args \"-c\" \"echo {marker}; exec /bin/zsh\"\n    }}\n}}\n"
        );
        std::fs::write(layouts.join(format!("{name}.kdl")), kdl).unwrap();
    }

    /// Switches to an already-running session from the Sessions screen:
    /// filter to it, Enter, then wait until the client lands there.
    fn switch_to(&self, window: &str, session: &str, query: &str) {
        self.text(window, query);
        self.wait_until(window, &format!("row {session}"), |c| {
            row_names(c).iter().any(|r| r == session)
        });
        self.key(window, "Enter");
        self.wait_attached(window, session);
    }

    /// Replaces the rename prompt's pre-filled text: Esc to normal, `cc` to
    /// change the whole line, then the new name.
    fn retype_rename(&self, window: &str, new_name: &str) {
        self.wait_until(window, "rename prompt", |c| c.contains("Rename: "));
        self.key(window, "Escape");
        self.text(window, "cc");
        self.text(window, new_name);
    }
}

impl Drop for World {
    fn drop(&mut self) {
        // Kill the Zellij servers first (they outlive their tmux clients),
        // then the tmux server, then the scratch dirs. All best-effort: a
        // panicking test must still tear the world down.
        let _ = Command::new("zellij")
            .env("HOME", &self.home)
            .env("ZELLIJ_SOCKET_DIR", &self.zellij_sock)
            .env("ZELLIJ_CONFIG_DIR", &self.config_dir)
            .args(["kill-all-sessions", "--yes"])
            .output();
        let _ = Command::new("tmux")
            .args(["-L", &self.tmux_socket, "kill-server"])
            .output();
        sleep(Duration::from_millis(300));
        let _ = std::fs::remove_dir_all(&self.home);
        let _ = std::fs::remove_dir_all(&self.zellij_sock);
    }
}

fn wasm_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target/wasm32-wasip1/release/portal.wasm")
}

/// Maps the picker queries used in these tests to the directory they select.
fn query_to_path(query: &str) -> &'static str {
    match query {
        "robocup austin" => "robocup-mj/austinvilla-system",
        "AMRL austin" => "AMRL/austinvilla-system",
        "solo" => "solo",
        other => panic!("unknown picker query in test: {other}"),
    }
}

fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            // Skip a CSI sequence: ESC [ ... final-byte (@..~).
            if chars.peek() == Some(&'[') {
                chars.next();
                for f in chars.by_ref() {
                    if ('\u{40}'..='\u{7e}').contains(&f) {
                        break;
                    }
                }
            }
            continue;
        }
        out.push(c);
    }
    out
}

/// Extracts the name column of the plugin's session/picker list from a plain
/// capture: every row between the search box's bottom border (`└...┘`) and
/// the footer hint line, with the `* `/`~ ` markers stripped.
fn row_names(capture: &str) -> Vec<String> {
    let mut names = Vec::new();
    let mut in_table = false;
    for raw in capture.lines() {
        let inner = raw.trim().trim_matches('│').trim();
        if !in_table {
            if inner.starts_with('└') {
                in_table = true;
            }
            continue;
        }
        // Footer hint line ends the table ("? help" normally, the rename
        // prompt's keys while it is open).
        if inner.contains("? help") || inner.contains("Enter apply") {
            break;
        }
        if inner.is_empty() || inner.chars().all(|c| c == '─') {
            continue;
        }
        let stripped = inner
            .strip_prefix("* ")
            .or_else(|| inner.strip_prefix("~ "))
            .unwrap_or(inner);
        if let Some(name) = stripped.split_whitespace().next() {
            names.push(name.to_string());
        }
    }
    names
}

#[test]
#[ignore = "e2e: requires tmux + zellij; run via make e2e"]
fn picker_keeps_directories_from_all_scan_roots() {
    let w = World::new("scanroots");
    let config_path = w.config_dir.join("config.kdl");
    let config = std::fs::read_to_string(&config_path).unwrap().replace(
        r#"scan_paths "~/Projects""#,
        r#"scan_paths "~/Projects, ~/Missing, ~/My Documents""#,
    );
    std::fs::write(config_path, config).unwrap();
    std::fs::create_dir_all(w.home.join("My Documents/Programming")).unwrap();
    w.spawn("w1", "alpha");
    w.open_plugin("w1");
    w.key("w1", "Escape");
    w.key("w1", "n");

    let has_both = |pane: &str| {
        pane.contains("New Session")
            && pane.contains("~/Projects/solo")
            && pane.contains("~/My Documents/Programming")
    };
    w.wait_until("w1", "directories from both scan roots", has_both);
    sleep(SETTLE);
    assert!(has_both(&w.capture("w1")));
}

/// The dedup scenario, end to end with eager renames: two directories sharing
/// a basename become two sessions with minimal qualified names *immediately*
/// (the bare twin escalates via the CLI, no switch-in required), nothing ever
/// reverts, and killing one twin de-escalates the survivor's name back to the
/// bare basename.
#[test]
#[ignore = "e2e: requires tmux + zellij; run via make e2e"]
fn dedup_twins_escalate_eagerly_and_deescalate_on_kill() {
    let w = World::new("dedup");
    w.spawn("w1", "alpha");

    // Create the first twin; we land inside it.
    w.open_plugin("w1");
    w.create_from_picker("w1", "robocup austin", "austinvilla-system");

    // Create the second twin from inside the first: its name must be
    // collision-qualified at creation.
    w.open_plugin("w1");
    w.create_from_picker("w1", "AMRL austin", "AMRL:austinvilla-system");

    // Opening the plugin (first authoritative snapshot with both twins and
    // their paths) escalates the bare-named twin eagerly -- while it is NOT
    // the current session, via `zellij action rename-session`.
    w.open_plugin("w1");
    w.wait_sessions("w1", "bare twin escalated eagerly", |names| {
        names.iter().any(|n| n == "robocup-mj:austinvilla-system")
            && names.iter().any(|n| n == "AMRL:austinvilla-system")
            && !names.iter().any(|n| n == "austinvilla-system")
    });

    // Stability: several session-poll ticks later, nothing has reverted to
    // the bare basename or duplicated.
    sleep(SETTLE);
    let mut names = w.sessions();
    names.sort();
    assert_eq!(
        names,
        vec![
            "AMRL:austinvilla-system".to_string(),
            "alpha".to_string(),
            "robocup-mj:austinvilla-system".to_string(),
        ],
        "session names reverted or duplicated after eager escalation"
    );

    // The UI shows the qualified names in slash form; no bare row lingers.
    let cap = w.wait_until("w1", "qualified labels rendered", |c| {
        c.contains("* AMRL/austinvilla-system") && c.contains("robocup-mj/austinvilla-system")
    });
    let rows = row_names(&cap);
    assert!(
        !rows.iter().any(|r| r == "austinvilla-system"),
        "bare-basename row still listed: {rows:?}"
    );

    // Kill the robocup twin from the list: the surviving AMRL twin's
    // qualified name is no longer needed and de-escalates back to the bare
    // basename (a native rename -- it's the current session).
    w.text("w1", "robocup");
    w.wait_until("w1", "twin row filtered in", |c| {
        row_names(c)
            .iter()
            .any(|r| r == "robocup-mj/austinvilla-system")
    });
    w.key("w1", "Escape");
    w.key("w1", "K");
    w.wait_sessions("w1", "survivor de-escalated after kill", |names| {
        names == ["alpha", "austinvilla-system"]
    });
    w.wait_until("w1", "pinned row shows the shrunk name", |c| {
        c.contains("* austinvilla-system")
    });
}

/// Renaming the current session via `gr` must leave exactly one session, under
/// the new name -- the old name must not linger as a separate session, in
/// `zellij ls` or in the plugin list.
#[test]
#[ignore = "e2e: requires tmux + zellij; run via make e2e"]
fn rename_current_session_leaves_no_duplicate() {
    let w = World::new("grcur");
    w.spawn("w1", "alpha");

    w.open_plugin("w1");
    w.key("w1", "Escape");
    // Cursor starts on the first selectable row, but alpha is the only
    // session, so it is reachable and selected (pinned current).
    w.text("w1", "gr");
    w.retype_rename("w1", "renamed-alpha");
    w.key("w1", "Enter");

    // The rename applies immediately (the plugin stays open showing it).
    w.wait_sessions("w1", "current session renamed", |names| {
        names == ["renamed-alpha"]
    });

    // Reopen: exactly one row, marked current, new name; and stably so.
    w.open_plugin("w1");
    let cap = w.wait_until("w1", "renamed session pinned as current", |c| {
        c.contains("* renamed-alpha")
    });
    assert_eq!(
        row_names(&cap),
        vec!["renamed-alpha"],
        "unexpected rows\n--- capture ---\n{cap}"
    );

    sleep(SETTLE);
    assert_eq!(
        w.sessions(),
        vec!["renamed-alpha"],
        "old session name reappeared after rename"
    );
    let cap = w.capture("w1");
    assert_eq!(
        row_names(&cap),
        vec!["renamed-alpha"],
        "plugin lists the old name as a separate session"
    );
}

/// `gr` on a non-current session renames it **immediately** through the
/// Zellij CLI -- no switch-in required. The list shows the new name right
/// away, `zellij ls` agrees while we're still attached to a different
/// session, and nothing reverts afterwards.
#[test]
#[ignore = "e2e: requires tmux + zellij; run via make e2e"]
fn rename_other_session_applies_immediately() {
    let w = World::new("eager");
    w.spawn("w1", "alpha");
    w.spawn("w2", "beta");

    w.open_plugin("w1");
    // Default cursor row is the first non-current session: beta.
    w.wait_until("w1", "beta listed", |c| {
        row_names(c).iter().any(|r| r == "beta")
    });
    w.key("w1", "Escape");
    w.text("w1", "gr");
    w.retype_rename("w1", "beta-two");
    w.key("w1", "Enter");

    // Applied eagerly: still attached to alpha, yet the rename already landed
    // host-side and the row shows the new name.
    w.wait_sessions("w1", "rename applied without switch-in", |names| {
        names.iter().any(|n| n == "beta-two") && !names.iter().any(|n| n == "beta")
    });
    w.wait_until("w1", "row shows the new name", |c| {
        row_names(c).iter().any(|r| r == "beta-two")
    });

    sleep(SETTLE);
    let names = w.sessions();
    assert!(
        names.iter().any(|n| n == "beta-two") && !names.iter().any(|n| n == "beta"),
        "eager rename reverted: {names:?}"
    );

    // Switching into the renamed session works by its new name. (The prompt
    // left us in normal mode; beta-two is the default selected row, being the
    // only non-current session.)
    w.key("w1", "Enter");
    sleep(Duration::from_millis(800));
    w.open_plugin("w1");
    w.wait_until("w1", "attached to the renamed session", |c| {
        c.contains("* beta-two")
    });
}

/// On the first plugin open inside a session, the cursor must start on the
/// first *other* session -- not on the pinned current row.
#[test]
#[ignore = "e2e: requires tmux + zellij; run via make e2e"]
fn cold_open_cursor_starts_below_current() {
    let w = World::new("cursor");
    w.spawn("w1", "alpha");

    w.open_plugin("w1");
    w.create_from_picker("w1", "solo", "solo");

    // First-ever plugin open inside the fresh session.
    w.open_plugin("w1");
    w.wait_until("w1", "both sessions listed", |c| {
        c.contains("* solo") && row_names(c).iter().any(|r| r == "alpha")
    });

    // The selection highlight (background escape) must sit on the alpha row,
    // not on the pinned current row.
    let ansi = w.capture_ansi("w1");
    let current_line = ansi
        .lines()
        .find(|l| strip_ansi(l).contains("* solo"))
        .expect("current row missing");
    let other_line = ansi
        .lines()
        .find(|l| {
            let plain = strip_ansi(l);
            plain.contains("alpha") && !plain.contains("Zellij (")
        })
        .expect("other row missing");
    assert!(
        !current_line.contains("[48;"),
        "cursor started on the pinned current session"
    );
    assert!(
        other_line.contains("[48;"),
        "no selection highlight on the first result row"
    );

    // `?` in normal mode opens the keybinding overlay; the dismissing key is
    // swallowed (a `j` must close the help without also moving the cursor).
    w.key("w1", "Escape");
    w.key("w1", "?");
    w.wait_until("w1", "help overlay", |c| c.contains("Keybindings"));
    w.key("w1", "j");
    w.wait_until("w1", "list restored after help", |c| {
        !c.contains("Keybindings") && c.contains("* solo")
    });
    let ansi = w.capture_ansi("w1");
    let other_line = ansi
        .lines()
        .find(|l| {
            let plain = strip_ansi(l);
            plain.contains("alpha") && !plain.contains("Zellij (")
        })
        .expect("other row missing after help");
    assert!(
        other_line.contains("[48;"),
        "the help-dismissing key leaked into list navigation"
    );
}

/// Create both twins, `gr`-rename the AMRL one (eager CLI rename + the
/// de-escalation that follows), then re-select the robocup directory from
/// the picker. Always-create: a directory that already has a live session --
/// detected by path, so the rename doesn't fool it -- opens the
/// duplicate-name prompt (defaulting to the first free numeric suffix), and
/// confirming creates the second session for that directory.
#[test]
#[ignore = "e2e: requires tmux + zellij; run via make e2e"]
fn reselecting_backed_directory_prompts_and_creates_duplicate() {
    let w = World::new("recreate");
    w.spawn("w1", "alpha");

    // Both twins, exactly as reported.
    w.open_plugin("w1");
    w.create_from_picker("w1", "robocup austin", "austinvilla-system");
    w.open_plugin("w1");
    w.create_from_picker("w1", "AMRL austin", "AMRL:austinvilla-system");

    // Opening the plugin escalates the bare twin eagerly.
    w.open_plugin("w1");
    w.wait_sessions("w1", "bare twin escalated", |names| {
        names.iter().any(|n| n == "robocup-mj:austinvilla-system")
            && !names.iter().any(|n| n == "austinvilla-system")
    });

    // Rename the current (AMRL) session to a custom name. Not a suffix of
    // its path -> the name is now *fixed* (hands-off for the reconciler).
    w.key("w1", "Escape");
    w.key("w1", "k"); // up from the default row onto the pinned current row
    w.text("w1", "gr");
    w.retype_rename("w1", "AMRL/austinvilla-system1");
    w.key("w1", "Enter");
    w.wait_sessions("w1", "AMRL twin renamed", |names| {
        names.iter().any(|n| n == "AMRL:austinvilla-system1")
            && !names.iter().any(|n| n == "AMRL:austinvilla-system")
    });

    // With the AMRL twin now custom-named, the robocup session's qualified
    // name is no longer needed and the reconciler de-escalates it eagerly.
    // Zellij initially refuses the CLI rename back to a name the session's
    // server has carried (a ghost entry in its peer-session cache), so the
    // first attempt fails -- which triggers the remote cache flush (headless
    // session-manager piped into that session) and the retried rename lands
    // a tick or two later, all WITHOUT visiting the session.
    w.wait_sessions("w1", "de-escalation lands after the cache flush", |names| {
        names.iter().any(|n| n == "austinvilla-system")
            && !names.iter().any(|n| n == "robocup-mj:austinvilla-system")
    });
    sleep(SETTLE);
    let mut names = w.sessions();
    names.sort();
    assert_eq!(
        names,
        vec![
            "AMRL:austinvilla-system1".to_string(),
            "alpha".to_string(),
            "austinvilla-system".to_string(),
        ],
        "unexpected names after the custom rename"
    );

    // Re-select the robocup directory: a live session backs the path (under
    // its shrunk name), so the duplicate-name prompt opens, pre-filled with
    // the first free suffix. (The rename prompt left us in normal mode; `n`
    // opens the picker.)
    w.key("w1", "n");
    w.wait_until("w1", "picker screen", |c| c.contains("New Session"));
    w.text("w1", "robocup austin");
    w.wait_until("w1", "picker row for the robocup dir", |c| {
        c.contains("~/Projects/robocup-mj/austinvilla-system")
    });
    w.key("w1", "Enter");
    w.wait_until("w1", "duplicate-name prompt with suffix default", |c| {
        c.contains("Name duplicate session") && c.contains("Name: austinvilla-system2")
    });

    // Accepting the default creates the second session for the directory.
    w.key("w1", "Enter");
    w.wait_attached("w1", "austinvilla-system2");
    sleep(SETTLE);

    let mut names = w.sessions();
    names.sort();
    assert_eq!(
        names,
        vec![
            "AMRL:austinvilla-system1".to_string(),
            "alpha".to_string(),
            "austinvilla-system".to_string(),
            "austinvilla-system2".to_string(),
        ],
        "expected a suffixed duplicate session for the re-selected directory"
    );
}

/// Reported break sequence: a pathless session (`main`) plus both twins, then
/// killing one twin and immediately re-adding it. The kill de-escalates the
/// survivor (`robocup-mj:austinvilla-system` -> `austinvilla-system`) and the
/// re-add escalates it right back, so the same session is renamed in both
/// directions in quick succession. A fresh plugin instance opening in the
/// re-added twin must see only live names -- no phantom row for either
/// direction of the churn. Also pins the default cursor position afterwards.
#[test]
#[ignore = "e2e: requires tmux + zellij; run via make e2e"]
fn kill_and_readd_twin_converges_without_phantom_rows() {
    let w = World::new("readd");
    w.spawn("w1", "main");

    // Both twins, landing in each as it is created.
    w.open_plugin("w1");
    w.create_from_picker("w1", "robocup austin", "austinvilla-system");
    w.open_plugin("w1");
    w.create_from_picker("w1", "AMRL austin", "AMRL:austinvilla-system");

    // Opening the plugin escalates the bare twin (reconciliation only runs
    // while an instance is loaded -- switching closes the plugin).
    w.open_plugin("w1");
    w.wait_sessions("w1", "bare twin escalated", |names| {
        names.iter().any(|n| n == "robocup-mj:austinvilla-system")
            && !names.iter().any(|n| n == "austinvilla-system")
    });

    // Back to the pathless session.
    w.text("w1", "main");
    w.wait_until("w1", "main row filtered in", |c| {
        row_names(c).iter().any(|r| r == "main")
    });
    w.key("w1", "Enter");
    w.wait_attached("w1", "main");

    // Kill the AMRL twin from `main`; the survivor de-escalates without a
    // visit (ghost refusal -> remote cache flush -> retried rename).
    w.open_plugin("w1");
    w.text("w1", "AMRL");
    w.wait_until("w1", "AMRL row filtered in", |c| {
        row_names(c).iter().any(|r| r == "AMRL/austinvilla-system")
    });
    w.key("w1", "Escape");
    w.key("w1", "K");
    w.wait_sessions("w1", "twin killed and survivor de-escalated", |names| {
        names == ["austinvilla-system", "main"]
    });

    // Immediately re-add the same twin (plugin is still open, normal mode).
    w.key("w1", "n");
    w.wait_until("w1", "picker screen", |c| c.contains("New Session"));
    w.text("w1", "AMRL austin");
    w.wait_until("w1", "picker row for the AMRL dir", |c| {
        c.contains("~/Projects/AMRL/austinvilla-system")
    });
    w.key("w1", "Enter");
    w.wait_attached("w1", "AMRL:austinvilla-system");

    // Fresh plugin instance in the re-added twin: it reads live names from
    // the socket directory, so neither direction of the recent rename churn
    // can surface as a phantom row; it then escalates the survivor back
    // around the re-added twin.
    w.open_plugin("w1");
    w.wait_sessions("w1", "survivor re-escalated after re-add", |names| {
        names
            == [
                "AMRL:austinvilla-system",
                "main",
                "robocup-mj:austinvilla-system",
            ]
    });
    w.wait_until("w1", "fresh instance lists the real names", |c| {
        let rows = row_names(c);
        rows.iter().any(|r| r == "AMRL/austinvilla-system")
            && rows.iter().any(|r| r == "robocup-mj/austinvilla-system")
            && rows.iter().any(|r| r == "main")
    });

    // Stability: the phantom mapping (and any rename churn) would surface
    // within a few poll ticks.
    sleep(SETTLE);
    let rows = row_names(&w.capture("w1"));
    assert!(
        !rows.iter().any(|r| r == "austinvilla-system"),
        "phantom bare-name row listed: {rows:?}"
    );
    assert!(
        rows.iter().any(|r| r == "robocup-mj/austinvilla-system"),
        "live qualified session missing from the list: {rows:?}"
    );
    let mut names = w.sessions();
    names.sort();
    assert_eq!(
        names,
        vec![
            "AMRL:austinvilla-system".to_string(),
            "main".to_string(),
            "robocup-mj:austinvilla-system".to_string(),
        ],
        "host sessions diverged after the kill/re-add sequence"
    );

    // The default cursor sits on the first selectable row (`main`, the
    // session we just left) -- not dragged elsewhere by the churn.
    let ansi = w.capture_ansi("w1");
    let main_line = ansi
        .lines()
        .find(|l| {
            let plain = strip_ansi(l);
            plain.contains('│') && plain.contains(" main")
        })
        .expect("main row missing");
    assert!(
        main_line.contains("[48;"),
        "cursor is not on the first selectable row:\n{ansi}"
    );
}

/// Ctrl-Enter on the picker creates a *pathless* session: the name prompt
/// opens pre-filled with the query, and confirming creates a session with no
/// cwd and no directory association -- a fixed name the reconciler never
/// touches.
#[test]
#[ignore = "e2e: requires tmux + zellij; run via make e2e"]
fn ctrl_enter_creates_pathless_session() {
    let w = World::new("pathless");
    w.spawn("w1", "alpha");

    w.open_plugin("w1");
    w.key("w1", "Escape");
    w.key("w1", "n");
    w.wait_until("w1", "picker screen", |c| c.contains("New Session"));
    w.text("w1", "scratch");
    w.key_ctrl_enter("w1");
    w.wait_until("w1", "name prompt pre-filled with the query", |c| {
        c.contains("Name new session") && c.contains("Name: scratch")
    });
    w.key("w1", "Enter");
    w.wait_attached("w1", "scratch");

    // Stable: nothing renames the pathless session, no phantom rows.
    w.open_plugin("w1");
    w.wait_until("w1", "scratch pinned as current", |c| {
        c.contains("* scratch")
    });
    sleep(SETTLE);
    let mut names = w.sessions();
    names.sort();
    assert_eq!(names, vec!["alpha".to_string(), "scratch".to_string()]);
}

/// `ga` attaches a session to a directory picked from the list; `gd`
/// detaches one. The association (not the name) is what changes: an attached
/// directory prompts for a duplicate name on re-select, and after detaching
/// everything the directory creates a fresh session again.
#[test]
#[ignore = "e2e: requires tmux + zellij; run via make e2e"]
fn detach_and_attach_rebind_the_directory_association() {
    let w = World::new("attach");
    w.spawn("w1", "alpha");
    w.open_plugin("w1");
    w.create_from_picker("w1", "solo", "solo");

    // Attach the (pathless) alpha session to the solo directory.
    w.open_plugin("w1");
    w.text("w1", "alpha");
    w.wait_until("w1", "alpha row filtered in", |c| {
        row_names(c).iter().any(|r| r == "alpha")
    });
    w.key("w1", "Escape");
    w.text("w1", "ga");
    w.wait_until("w1", "attach picker", |c| c.contains("Attach alpha"));
    w.text("w1", "solo");
    w.wait_until("w1", "solo dir row", |c| c.contains("~/Projects/solo"));
    w.key("w1", "Enter");
    w.wait_until("w1", "attach confirmation", |c| {
        c.contains("attached alpha") && c.contains("Sessions (")
    });

    // The solo directory is now doubly backed (session `solo` + alpha):
    // re-selecting it opens the duplicate prompt. Cancel it.
    w.key("w1", "n");
    w.wait_until("w1", "picker screen", |c| c.contains("New Session"));
    w.text("w1", "solo");
    w.wait_until("w1", "solo dir row", |c| c.contains("~/Projects/solo"));
    w.key("w1", "Enter");
    w.wait_until("w1", "duplicate prompt for the attached dir", |c| {
        c.contains("Name duplicate session")
    });
    w.key("w1", "Escape");
    w.key("w1", "Escape");
    w.wait_until("w1", "back on the picker", |c| c.contains("New Session"));
    w.key("w1", "Escape");
    w.wait_until("w1", "back on sessions", |c| c.contains("Sessions ("));

    // Detach both: the pinned current (solo) and alpha.
    w.key("w1", "k"); // onto the pinned current row
    w.text("w1", "gd");
    w.wait_until("w1", "solo detached", |c| c.contains("detached solo"));
    w.key("w1", "i");
    w.text("w1", "alpha");
    w.key("w1", "Escape");
    w.text("w1", "gd");
    w.wait_until("w1", "alpha detached", |c| c.contains("detached alpha"));

    // No session backs the solo directory anymore: Enter creates a fresh
    // one directly -- qualified, because the bare name is held by the (now
    // fixed) orphan `solo`.
    w.key("w1", "n");
    w.wait_until("w1", "picker screen", |c| c.contains("New Session"));
    w.text("w1", "solo");
    w.wait_until("w1", "solo dir row", |c| c.contains("~/Projects/solo"));
    w.key("w1", "Enter");
    w.wait_attached("w1", "Projects:solo");

    sleep(SETTLE);
    let mut names = w.sessions();
    names.sort();
    assert_eq!(
        names,
        vec![
            "Projects:solo".to_string(),
            "alpha".to_string(),
            "solo".to_string(),
        ],
        "detach/attach left unexpected sessions"
    );
}

/// `K` kills the highlighted session and the row disappears.
#[test]
#[ignore = "e2e: requires tmux + zellij; run via make e2e"]
fn kill_session_from_list() {
    let w = World::new("kill");
    w.spawn("w1", "alpha");
    w.spawn("w2", "beta");

    w.open_plugin("w1");
    w.wait_until("w1", "beta listed", |c| {
        row_names(c).iter().any(|r| r == "beta")
    });
    w.key("w1", "Escape");
    // Default cursor row is beta (first non-current).
    w.key("w1", "K");

    w.wait_sessions("w1", "beta killed", |names| names == ["alpha"]);
    w.wait_until("w1", "beta row gone", |c| {
        !row_names(c).iter().any(|r| r == "beta")
    });
}

/// With no `layout` configured on the plugin, a session it creates must come
/// up with the user's own zellij `default_layout` — exactly like a plain
/// `zellij` launch. Pins the load-bearing assumption that sending *no*
/// layout on a switch-to-new-session makes the server apply the config
/// default.
#[test]
#[ignore = "e2e: requires tmux + zellij; run via make e2e"]
fn create_follows_zellij_default_layout() {
    let w = World::with_config("deflay", r#"default_layout "marker""#, "");
    w.write_marker_layout("marker", "ZESS_DEFAULT_LAYOUT_APPLIED");
    w.spawn("w1", "alpha");

    w.open_plugin("w1");
    w.create_from_picker("w1", "solo", "solo");

    // Attachment to `solo` was verified by create_from_picker, so the marker
    // seen now belongs to the new session's pane, not alpha's.
    w.wait_until("w1", "default layout applied in created session", |c| {
        c.contains("ZESS_DEFAULT_LAYOUT_APPLIED")
    });
}

/// The plugin's `layout` config (here a bare layout name, resolved from the
/// user's layout dir by the zellij server) wins over the user's
/// `default_layout` for sessions the plugin creates.
#[test]
#[ignore = "e2e: requires tmux + zellij; run via make e2e"]
fn plugin_layout_config_overrides_default() {
    let w = World::with_config(
        "pluglay",
        r#"default_layout "marker""#,
        r#"layout "plugmarker""#,
    );
    w.write_marker_layout("marker", "ZESS_DEFAULT_LAYOUT_APPLIED");
    w.write_marker_layout("plugmarker", "ZESS_PLUGIN_LAYOUT_APPLIED");
    w.spawn("w1", "alpha");

    w.open_plugin("w1");
    w.create_from_picker("w1", "solo", "solo");

    w.wait_until("w1", "plugin layout applied in created session", |c| {
        c.contains("ZESS_PLUGIN_LAYOUT_APPLIED")
    });
    let cap = w.capture("w1");
    assert!(
        !cap.contains("ZESS_DEFAULT_LAYOUT_APPLIED"),
        "created session used the zellij default layout instead of the plugin's:\n{cap}"
    );
}

/// `start_mode "normal"` opens the plugin with the editor in normal mode
/// (NORMAL badge in the search bar) instead of the default insert, and typed
/// letters act as commands rather than query text.
#[test]
#[ignore = "e2e: requires tmux + zellij; run via make e2e"]
fn start_mode_normal_opens_in_normal_mode() {
    let w = World::with_config("startmode", "", r#"start_mode "normal""#);
    w.spawn("w1", "alpha");

    w.open_plugin("w1");
    let cap = w.wait_until("w1", "NORMAL badge in the search bar", |c| {
        c.contains("NORMAL")
    });
    assert!(
        !cap.contains("INSERT"),
        "expected normal-mode launch, but the INSERT badge is showing:\n{cap}"
    );

    // In normal mode `j` navigates; it must not land in the query text.
    w.key("w1", "j");
    let cap = w.capture("w1");
    assert!(
        !cap.contains("> j"),
        "`j` was inserted into the query -- plugin opened in insert mode:\n{cap}"
    );
}

/// The reported break sequence, run *at speed*: create two sessions through
/// the picker, bouncing back to the first session each time (so every server's
/// peer cache is warm and holds names for all three), then rename one session
/// and switch to another immediately.
///
/// The renamed session's server publishes the new name while the other
/// servers' caches still carry the old one, so an instance opening inside that
/// window used to list BOTH -- a phantom row that cleared about a second
/// later. The timing here is deliberately tight: with generous pauses between
/// the steps the caches converge on their own and the bug hides, which is why
/// it read as intermittent when reported.
#[test]
#[ignore = "e2e: requires tmux + zellij; run via make e2e"]
fn fast_rename_then_switch_lists_no_phantom_row() {
    let w = World::new("fastphantom");
    w.spawn("w1", "alpha");

    // Two more sessions, returning to alpha after each so all three servers
    // have seen (and cached) every name.
    w.open_plugin("w1");
    w.create_from_picker("w1", "solo", "solo");
    w.open_plugin("w1");
    w.switch_to("w1", "alpha", "alpha");

    w.open_plugin("w1");
    w.create_from_picker("w1", "robocup austin", "austinvilla-system");
    w.open_plugin("w1");
    w.switch_to("w1", "alpha", "alpha");

    // Rename `solo` -> `bb` from alpha. `bb` is not a path tail, so it is a
    // fixed name the reconciler will not touch afterwards.
    w.open_plugin("w1");
    w.text("w1", "solo");
    w.wait_until("w1", "solo row", |c| {
        row_names(c).iter().any(|r| r == "solo")
    });
    w.key("w1", "Escape");
    w.key("w1", "g");
    w.key("w1", "r");
    w.retype_rename("w1", "bb");
    w.key("w1", "Enter");
    w.wait_sessions("w1", "solo renamed to bb", |names| {
        names.iter().any(|n| n == "bb") && !names.iter().any(|n| n == "solo")
    });

    // Leave for austinvilla-system straight away -- no settle, so the other
    // servers' caches are still carrying `solo`.
    for _ in 0..8 {
        w.key("w1", "BSpace");
    }
    w.text("w1", "austinvilla");
    w.key("w1", "Enter");
    // Deliberately short: long enough to land in the session, short enough
    // that a stale peer cache would still be serving the old name.
    sleep(Duration::from_millis(1200));

    w.open_plugin("w1");
    let cap = w.capture("w1");
    let names = row_names(&cap);
    assert!(
        !names.iter().any(|n| n == "solo"),
        "phantom row for the pre-rename name: {names:?}\n{cap}"
    );
    assert_eq!(
        names.len(),
        3,
        "expected exactly alpha, bb and the current session: {names:?}\n{cap}"
    );
    // The pinned first row is the session we actually switched into.
    assert_eq!(
        names[0], "austinvilla-system",
        "not attached to the expected session: {names:?}\n{cap}"
    );
}
