//! Path-based session naming.
//!
//! Session names are **real Zellij names** -- there is no separate display
//! label. When several live sessions were opened from directories that share a
//! basename, naming all of them the bare basename is ambiguous, so a session's
//! *managed* name is the **shortest trailing path fragment** that uniquely
//! identifies its directory, climbing one parent at a time until the fragment
//! is unique. Names escalate when a new colliding session appears and
//! de-escalate when the collision goes away (the reconciler renames sessions
//! eagerly to keep every managed name minimal).
//!
//! Example: given `a/a/x`, `a/b/x`, and `b/a/x`, the unique suffixes are
//! `a:a:x`, `b:x`, and `b:a:x` respectively -- `b:x` needs only one parent to be
//! unambiguous, while `a:a:x` and `b:a:x` both still collide at `a:x` and must
//! climb to the full path.
//!
//! # Managed vs. fixed names
//!
//! A session's name is **managed** (safe for the plugin to auto-rename) iff it
//! equals a trailing suffix of the session's own backing path in colon form
//! (see [`is_managed`]). Anything else -- custom `gr` names, orphan sessions,
//! external renames -- is **fixed**: the plugin never touches it, and managed
//! names escalate around it. This rule is inferred, never stored, so it
//! self-heals across plugin restarts and external renames.
//!
//! # Separator
//!
//! Zellij's `validate_session_name` rejects any session name containing `/`,
//! so qualified names join path components with [`SESSION_NAME_SEP`] (`:`,
//! which can't appear in a macOS path component and is rare on Linux). The UI
//! renders names with `:` swapped back to `/` purely for readability (see
//! [`to_display_name`]); prompts convert typed `/` to `:` on commit.

use std::collections::HashSet;

/// Separator used between path components in a qualified session name.
pub const SESSION_NAME_SEP: &str = ":";

/// Splits a path into its non-empty components.
fn components(path: &str) -> Vec<&str> {
    path.trim_end_matches('/')
        .split('/')
        .filter(|s| !s.is_empty())
        .collect()
}

/// Whether `haystack`'s final components equal `tail`.
fn ends_with(haystack: &[&str], tail: &[&str]) -> bool {
    haystack.len() >= tail.len() && &haystack[haystack.len() - tail.len()..] == tail
}

/// Whether `name` is a *managed* name for a session backed by `path`.
///
/// A managed name equals some trailing suffix of the path in colon form
/// (`abc`, `smth:abc`, ... for `~/smth/abc`) and is the plugin's to escalate
/// and de-escalate; everything else is hands-off. An empty path (orphan
/// session) is never managed.
#[must_use]
pub fn is_managed(name: &str, path: &str) -> bool {
    let comps = components(path);
    if comps.is_empty() {
        return false;
    }
    (1..=comps.len()).any(|take| comps[comps.len() - take..].join(SESSION_NAME_SEP) == name)
}

/// The minimal managed name for a session backed by `path`.
///
/// This is the shortest trailing fragment (colon form) that is not a trailing
/// fragment of any *other* path in `managed_paths` and is not in `reserved`
/// (the fixed names of live sessions it must never clobber).
///
/// `managed_paths` is expected to contain `path` itself; entries equal to
/// `path` are skipped when testing for collisions. Paths are distinct (one
/// path-tracked session per directory), so the full path is unique among them
/// and is the worst case -- but the full path can still collide with a
/// `reserved` name, in which case it is returned anyway and the caller must
/// skip the rename (the current name stays).
///
/// An empty `path` yields an empty string; callers treat those sessions as
/// fixed.
#[must_use]
#[allow(clippy::implicit_hasher)] // internal call sites all use the default hasher
pub fn managed_target(path: &str, managed_paths: &[&str], reserved: &HashSet<String>) -> String {
    let comps = components(path);
    if comps.is_empty() {
        return String::new();
    }

    // Precompute the other paths' components once.
    let others: Vec<Vec<&str>> = managed_paths
        .iter()
        .filter(|p| **p != path)
        .map(|p| components(p))
        .collect();

    for take in 1..=comps.len() {
        let tail = &comps[comps.len() - take..];
        let candidate = tail.join(SESSION_NAME_SEP);
        let collides =
            reserved.contains(&candidate) || others.iter().any(|other| ends_with(other, tail));
        if !collides {
            return candidate;
        }
    }

    comps.join(SESSION_NAME_SEP)
}

/// Converts a session name to its display form: `:` separators are shown as
/// `/` for readability (`smth:abc` renders as `smth/abc`).
///
/// Purely cosmetic and 1:1 reversible via [`to_real_session_name`] (a name
/// cannot contain `/`, so no information is lost).
#[must_use]
pub fn to_display_name(real: &str) -> String {
    real.replace(SESSION_NAME_SEP, "/")
}

/// Converts typed display input (e.g. `Code/foo`) into a valid Zellij session
/// name (`Code:foo`) by swapping the separator. Input without slashes is
/// returned unchanged.
#[must_use]
pub fn to_real_session_name(display: &str) -> String {
    display.replace('/', SESSION_NAME_SEP)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reserved(names: &[&str]) -> HashSet<String> {
        names.iter().map(ToString::to_string).collect()
    }

    fn target(path: &str, all: &[&str]) -> String {
        managed_target(path, all, &HashSet::new())
    }

    #[test]
    fn single_path_is_bare_basename() {
        assert_eq!(target("a/a/x", &["a/a/x"]), "x");
    }

    #[test]
    fn user_example_progression() {
        // Mirrors the behaviour the user described step by step.
        // After a/a/x and a/b/x exist:
        let two = ["a/a/x", "a/b/x"];
        assert_eq!(target("a/a/x", &two), "a:x");
        assert_eq!(target("a/b/x", &two), "b:x");

        // After adding b/a/x: a:x now collides between a/a/x and b/a/x.
        let three = ["a/a/x", "a/b/x", "b/a/x"];
        assert_eq!(target("a/a/x", &three), "a:a:x");
        assert_eq!(target("a/b/x", &three), "b:x");
        assert_eq!(target("b/a/x", &three), "b:a:x");

        // After adding a/c/x: the new one needs only one parent.
        let four = ["a/a/x", "a/b/x", "b/a/x", "a/c/x"];
        assert_eq!(target("a/a/x", &four), "a:a:x");
        assert_eq!(target("a/b/x", &four), "b:x");
        assert_eq!(target("b/a/x", &four), "b:a:x");
        assert_eq!(target("a/c/x", &four), "c:x");
    }

    #[test]
    fn distinct_basenames_stay_bare() {
        let all = ["~/Projects/foo", "~/Code/bar"];
        assert_eq!(target("~/Projects/foo", &all), "foo");
        assert_eq!(target("~/Code/bar", &all), "bar");
    }

    #[test]
    fn two_same_basename_qualifies_by_one_parent() {
        let all = ["~/Projects/foo", "~/Code/foo"];
        assert_eq!(target("~/Projects/foo", &all), "Projects:foo");
        assert_eq!(target("~/Code/foo", &all), "Code:foo");
    }

    #[test]
    fn reserved_name_forces_escalation() {
        // A fixed session named `abc` occupies the bare rung; the ladder
        // climbs past it.
        let all = ["~/smth/abc"];
        assert_eq!(
            managed_target("~/smth/abc", &all, &reserved(&["abc"])),
            "smth:abc"
        );
    }

    #[test]
    fn reserved_names_occupy_multiple_rungs() {
        // The user's generalized case: fixed names at several ladder levels.
        let all = ["~/x/smth/abc", "~/y/smthelse/abc"];
        let taken = reserved(&["abc", "smth:abc"]);
        assert_eq!(managed_target("~/x/smth/abc", &all, &taken), "x:smth:abc");
        assert_eq!(
            managed_target("~/y/smthelse/abc", &all, &taken),
            "smthelse:abc"
        );
    }

    #[test]
    fn full_path_collision_with_reserved_returns_full_path() {
        // Pathological: every rung up to and including the full path is a
        // fixed name. The full path is returned anyway; the caller sees the
        // collision (target is reserved/live) and skips the rename.
        let taken = reserved(&["abc", "smth:abc"]);
        assert_eq!(
            managed_target("smth/abc", &["smth/abc"], &taken),
            "smth:abc"
        );
    }

    #[test]
    fn leading_and_trailing_slashes_are_ignored() {
        let all = ["/a/x/", "/b/x"];
        assert_eq!(target("/a/x/", &all), "a:x");
        assert_eq!(target("/b/x", &all), "b:x");
    }

    #[test]
    fn empty_path_yields_empty() {
        assert_eq!(target("", &["", "a/x"]), "");
    }

    #[test]
    fn is_managed_matches_any_trailing_suffix() {
        assert!(is_managed("abc", "~/smth/abc"));
        assert!(is_managed("smth:abc", "~/smth/abc"));
        assert!(is_managed("~:smth:abc", "~/smth/abc"));
        assert!(!is_managed("web", "~/smth/abc"));
        assert!(!is_managed("mth:abc", "~/smth/abc")); // partial component
        assert!(!is_managed("abc", "")); // orphans are never managed
    }

    #[test]
    fn display_and_real_conversions_are_inverse() {
        assert_eq!(to_display_name("smth:abc"), "smth/abc");
        assert_eq!(to_real_session_name("smth/abc"), "smth:abc");
        assert_eq!(to_real_session_name("foo"), "foo");
        assert!(!to_real_session_name("a/b/c/x").contains('/'));
    }
}
