//! Path-based session display naming.
//!
//! When several live sessions were opened from directories that share a
//! basename, showing all of them as the bare basename is ambiguous. This module
//! computes the **shortest trailing path fragment** that uniquely identifies a
//! directory among a set of directories, climbing one parent at a time until the
//! fragment is unique.
//!
//! Example: given `a/a/x`, `a/b/x`, and `b/a/x`, the unique suffixes are
//! `a/a/x`, `b/x`, and `b/a/x` respectively -- `b/x` needs only one parent to be
//! unambiguous, while `a/a/x` and `b/a/x` both still collide at `a/x` and must
//! climb to the full path.
//!
//! This is the *display* naming used everywhere inside the plugin. It is
//! intentionally distinct from the *real* Zellij session name chosen at creation
//! time (which can only ever be disambiguated against the names that were live
//! at that moment, since Zellij can rename only the current session).
//!
//! # Real vs. display separator
//!
//! Zellij's `validate_session_name` rejects any session name containing `/`, so
//! the real name Zellij sees joins path components with [`SESSION_NAME_SEP`]
//! (`:`) instead. The display label keeps `/` purely for readability; it is
//! never handed to a Zellij API.

/// Separator used between path components in a *real* Zellij session name.
///
/// Zellij forbids `/` in session names, so qualified real names use `:` (which,
/// notably, can't appear in a path component on macOS and is rare on Linux).
/// Display labels still use `/`.
pub const SESSION_NAME_SEP: &str = ":";

/// Splits a path into its non-empty components.
fn components(path: &str) -> Vec<&str> {
    path.trim_end_matches('/')
        .split('/')
        .filter(|s| !s.is_empty())
        .collect()
}

/// Returns the shortest trailing fragment of `path` (whole path components,
/// joined by `/`) that is not a trailing fragment of any *other* path in
/// `all_paths`.
///
/// `all_paths` is expected to contain `path` itself; any entry equal to `path`
/// is skipped when testing for collisions. Paths are assumed distinct (one
/// session per directory), so the full path is always unique and is returned as
/// the worst case.
///
/// An empty `path` (an orphan session with no recorded directory) yields an
/// empty string; callers fall back to the raw session name in that case.
#[must_use]
pub fn minimal_unique_suffix(path: &str, all_paths: &[&str]) -> String {
    let comps = components(path);
    if comps.is_empty() {
        return String::new();
    }

    // Precompute the other paths' components once.
    let others: Vec<Vec<&str>> = all_paths
        .iter()
        .filter(|p| **p != path)
        .map(|p| components(p))
        .collect();

    for take in 1..=comps.len() {
        let tail = &comps[comps.len() - take..];
        let collides = others.iter().any(|other| ends_with(other, tail));
        if !collides {
            return tail.join("/");
        }
    }

    comps.join("/")
}

/// Whether `haystack`'s final components equal `tail`.
fn ends_with(haystack: &[&str], tail: &[&str]) -> bool {
    haystack.len() >= tail.len() && &haystack[haystack.len() - tail.len()..] == tail
}

/// Converts a slash-joined display suffix (e.g. `Code/foo`) into a valid Zellij
/// session name (e.g. `Code:foo`) by swapping the separator. Bare basenames are
/// returned unchanged.
#[must_use]
pub fn to_real_session_name(display: &str) -> String {
    display.replace('/', SESSION_NAME_SEP)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn suffix(path: &str, all: &[&str]) -> String {
        minimal_unique_suffix(path, all)
    }

    #[test]
    fn single_path_is_bare_basename() {
        assert_eq!(suffix("a/a/x", &["a/a/x"]), "x");
    }

    #[test]
    fn user_example_progression() {
        // Mirrors the behaviour the user described step by step.
        // After a/a/x and a/b/x exist:
        let two = ["a/a/x", "a/b/x"];
        assert_eq!(suffix("a/a/x", &two), "a/x");
        assert_eq!(suffix("a/b/x", &two), "b/x");

        // After adding b/a/x: a/x now collides between a/a/x and b/a/x.
        let three = ["a/a/x", "a/b/x", "b/a/x"];
        assert_eq!(suffix("a/a/x", &three), "a/a/x");
        assert_eq!(suffix("a/b/x", &three), "b/x");
        assert_eq!(suffix("b/a/x", &three), "b/a/x");

        // After adding a/c/x: the new one needs only one parent.
        let four = ["a/a/x", "a/b/x", "b/a/x", "a/c/x"];
        assert_eq!(suffix("a/a/x", &four), "a/a/x");
        assert_eq!(suffix("a/b/x", &four), "b/x");
        assert_eq!(suffix("b/a/x", &four), "b/a/x");
        assert_eq!(suffix("a/c/x", &four), "c/x");
    }

    #[test]
    fn distinct_basenames_stay_bare() {
        let all = ["~/Projects/foo", "~/Code/bar"];
        assert_eq!(suffix("~/Projects/foo", &all), "foo");
        assert_eq!(suffix("~/Code/bar", &all), "bar");
    }

    #[test]
    fn two_same_basename_qualifies_by_one_parent() {
        let all = ["~/Projects/foo", "~/Code/foo"];
        assert_eq!(suffix("~/Projects/foo", &all), "Projects/foo");
        assert_eq!(suffix("~/Code/foo", &all), "Code/foo");
    }

    #[test]
    fn leading_and_trailing_slashes_are_ignored() {
        let all = ["/a/x/", "/b/x"];
        assert_eq!(suffix("/a/x/", &all), "a/x");
        assert_eq!(suffix("/b/x", &all), "b/x");
    }

    #[test]
    fn empty_path_yields_empty() {
        assert_eq!(suffix("", &["", "a/x"]), "");
    }

    #[test]
    fn real_session_name_swaps_separator() {
        assert_eq!(to_real_session_name("foo"), "foo");
        assert_eq!(to_real_session_name("Code/foo"), "Code:foo");
        assert_eq!(to_real_session_name("a/b/x"), "a:b:x");
        assert!(!to_real_session_name("a/b/c/x").contains('/'));
    }
}
