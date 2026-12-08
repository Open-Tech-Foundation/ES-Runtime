//! One path component, checked once (DECISIONS D272).
//!
//! The jail's descriptor walk acts on a name *inside* a directory it holds
//! open: `openat(dir, name, …)`, `mkdirat`, `renameat`. That is only beneath
//! `dir` if `name` is one component. `..` walks up, an absolute name ignores
//! the descriptor entirely, and a separator turns one name into a path the
//! kernel resolves on its own. So a string becomes a component exactly once,
//! here, and every jail operation that adds a name to a directory takes a
//! [`Name`] rather than a `&str`. A caller cannot forget the check, because
//! without it there is nothing to pass.
//!
//! Before this type, the check lived in its callers. `tree.rs` made it at each
//! of its two temp-directory sites; `anchor.rs::make_temp` did not, and
//! `makeTempFile({ prefix: "../../x-" })` created files outside the jail.

use std::fmt;

use es_runtime_common::ErrorCode;
use es_runtime_providers::ProviderError;

/// A single path component: not empty, not `.` or `..`, and free of every
/// character that separates or ends a path on any host this runs on — `/`,
/// `\` and NUL everywhere, and on Windows also `:`, which names a drive
/// (`C:x` joined onto a path replaces it) or an alternate data stream.
///
/// `\` is refused on Unix too, where it is a legal character: a guest should
/// see the same answer on every host, and a name that is one component here
/// and two there is the kind of difference an escape is built from.
#[derive(Clone, PartialEq, Eq, Hash)]
pub(crate) struct Name(String);

/// Why a string is not a component. Worded to follow "… is not a valid name: ".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Invalid {
    Empty,
    Dots,
    Separator,
    Nul,
    DriveOrStream,
}

impl Invalid {
    fn reason(self) -> &'static str {
        match self {
            Invalid::Empty => "it is empty",
            Invalid::Dots => "`.` and `..` name a directory, not an entry in one",
            Invalid::Separator => "it contains a path separator",
            Invalid::Nul => "it contains a NUL byte",
            Invalid::DriveOrStream => "it contains `:`, which names a drive or a stream on Windows",
        }
    }
}

/// The checks, with the host passed in so both rule sets are testable on one.
fn check(s: &str, windows: bool) -> Result<(), Invalid> {
    if s.contains('\0') {
        return Err(Invalid::Nul);
    }
    if s.contains('/') || s.contains('\\') {
        return Err(Invalid::Separator);
    }
    if windows && s.contains(':') {
        return Err(Invalid::DriveOrStream);
    }
    Ok(())
}

impl Name {
    /// `s` as one component, or why it is not one.
    pub(crate) fn new(s: &str) -> Result<Name, Invalid> {
        if s.is_empty() {
            return Err(Invalid::Empty);
        }
        if s == "." || s == ".." {
            return Err(Invalid::Dots);
        }
        check(s, cfg!(windows))?;
        Ok(Name(s.to_string()))
    }

    /// A fresh, unpredictable name: `prefix` and 16 hex digits.
    ///
    /// The prefix may be empty, and the suffix keeps the result from being
    /// `.` or `..`, so only the characters are checked — the same ones a whole
    /// name may not hold. `shown` is the directory the entry is made in, as
    /// the program wrote it, for the refusal (D141).
    pub(crate) fn temp(prefix: &str, shown: &str) -> Result<Name, ProviderError> {
        check(prefix, cfg!(windows)).map_err(|why| ProviderError::Coded {
            code: ErrorCode::InvalidPath,
            message: format!(
                "{shown}: the temp name prefix {prefix:?} is not part of a valid name: {}",
                why.reason()
            ),
        })?;
        let mut bytes = [0_u8; 8];
        getrandom::fill(&mut bytes).map_err(|e| ProviderError::Entropy(e.to_string()))?;
        let suffix: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
        Ok(Name(format!("{prefix}{suffix}")))
    }

    pub(crate) fn as_str(&self) -> &str {
        &self.0
    }

    /// The refusal for `s` inside `path`, as an `ERR_INVALID_PATH` naming the
    /// path the program wrote under `shown`.
    pub(crate) fn refused(shown: &str, path: &str, why: Invalid) -> ProviderError {
        ProviderError::Coded {
            code: ErrorCode::InvalidPath,
            message: format!(
                "{shown}: {path:?} is not a valid path here: {}",
                why.reason()
            ),
        }
    }
}

impl AsRef<std::path::Path> for Name {
    fn as_ref(&self) -> &std::path::Path {
        std::path::Path::new(&self.0)
    }
}

impl fmt::Debug for Name {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(&self.0, f)
    }
}

impl fmt::Display for Name {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_component_is_a_name() {
        for ok in [
            "a",
            "a.txt",
            ".hidden",
            "...",
            "..x",
            "x..",
            "spaced name",
            "ü",
        ] {
            assert_eq!(Name::new(ok).unwrap().as_str(), ok);
        }
    }

    #[test]
    fn anything_that_leaves_the_directory_is_not() {
        assert_eq!(Name::new(""), Err(Invalid::Empty));
        assert_eq!(Name::new("."), Err(Invalid::Dots));
        assert_eq!(Name::new(".."), Err(Invalid::Dots));
        for sep in ["/", "/etc", "a/b", "../x", "a\\b", "..\\x", "a/"] {
            assert_eq!(Name::new(sep), Err(Invalid::Separator), "{sep:?}");
        }
        assert_eq!(Name::new("a\0b"), Err(Invalid::Nul));
    }

    #[test]
    fn a_colon_is_refused_where_it_names_a_drive() {
        assert_eq!(check("C:x", true), Err(Invalid::DriveOrStream));
        assert_eq!(check("file:stream", true), Err(Invalid::DriveOrStream));
        assert_eq!(check("C:x", false), Ok(()));
    }

    #[test]
    fn a_temp_name_is_the_prefix_and_sixteen_hex_digits() {
        let name = Name::temp("t-", "out").unwrap();
        let suffix = name.as_str().strip_prefix("t-").unwrap();
        assert_eq!(suffix.len(), 16);
        assert!(suffix.bytes().all(|b| b.is_ascii_hexdigit()));
        // An empty prefix, or one of dots, is still a name once suffixed.
        assert_eq!(Name::temp("", "out").unwrap().as_str().len(), 16);
        assert!(Name::temp("..", "out").unwrap().as_str().starts_with(".."));
        assert_ne!(Name::temp("t-", "out").unwrap(), name);
    }

    #[test]
    fn a_temp_prefix_that_would_leave_the_directory_is_refused() {
        for prefix in [
            "../x-",
            "../../../../tmp/x-",
            "/tmp/x-",
            "a/b",
            "a\\b",
            "x\0",
        ] {
            let error = Name::temp(prefix, "out").expect_err(prefix);
            assert_eq!(error.code(), Some(ErrorCode::InvalidPath), "{prefix:?}");
            assert!(error.to_string().starts_with("out: "), "{error}");
        }
    }
}
