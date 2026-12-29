//! Prepares the JavaScript baked into the binary (DECISIONS.md D306).
//!
//! V8 keeps the source text of everything it compiles, in the snapshot and in
//! every isolate's heap, and keeps it at two bytes a character as soon as one
//! character is outside Latin-1. The sources are written for people, with long
//! comments and typographic punctuation in them, so shipping them as written
//! made each isolate carry its own copy of the comments at double width.
//!
//! [`compact`] drops the comments and escapes what is left outside Latin-1. It
//! changes nothing a program can observe except `Function.prototype.toString`:
//! code keeps its line and its column, so a stack trace names the same place in
//! the file in the repository.

/// Words after which a `/` starts a regular expression rather than a division.
const BEFORE_REGEX: [&str; 15] = [
    "return",
    "typeof",
    "case",
    "in",
    "of",
    "delete",
    "void",
    "throw",
    "new",
    "instanceof",
    "else",
    "do",
    "yield",
    "await",
    "extends",
];

/// Where the scanner is, for each `{` it is inside of.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Brace {
    /// A block, an object literal, a class body.
    Code,
    /// The `${` of a template literal: its `}` goes back to the template.
    Template,
}

/// `source` without its comments, and with every character outside Latin-1
/// written as an escape.
///
/// It reads tokens rather than parsing, so it takes a `/` after `)`, `]` or `}`
/// for a division. A regular expression there (`if (x) /re/.test(y)`) is not
/// supported; the test that compares each source with its compact form as
/// parsed programs is what would say so.
///
/// # Errors
///
/// When a literal or a comment does not end, or when a character outside
/// Latin-1 stands where no escape can: in code, or right after a backslash.
pub fn compact(source: &str) -> Result<String, String> {
    let chars: Vec<char> = source.chars().collect();
    let mut scanner = Scanner {
        chars: &chars,
        at: 0,
        out: String::with_capacity(source.len()),
        braces: Vec::new(),
        regex_next: true,
    };
    scanner.run()?;
    Ok(scanner.out)
}

struct Scanner<'a> {
    chars: &'a [char],
    at: usize,
    out: String,
    braces: Vec<Brace>,
    /// Whether a `/` here would start a regular expression.
    regex_next: bool,
}

impl Scanner<'_> {
    fn peek(&self, ahead: usize) -> Option<char> {
        self.chars.get(self.at + ahead).copied()
    }

    fn line(&self) -> usize {
        1 + self.chars[..self.at.min(self.chars.len())]
            .iter()
            .filter(|c| **c == '\n')
            .count()
    }

    fn fail<T>(&self, what: &str) -> Result<T, String> {
        Err(format!("line {}: {what}", self.line()))
    }

    fn run(&mut self) -> Result<(), String> {
        while let Some(c) = self.peek(0) {
            match c {
                '/' if self.peek(1) == Some('/') => self.line_comment(),
                '/' if self.peek(1) == Some('*') => self.block_comment()?,
                '/' if self.regex_next => self.regex()?,
                '"' | '\'' => self.string(c)?,
                '`' => {
                    self.keep(c);
                    self.template()?;
                }
                '{' => {
                    self.braces.push(Brace::Code);
                    self.keep(c);
                    self.regex_next = true;
                }
                '}' => {
                    self.keep(c);
                    if self.braces.pop() == Some(Brace::Template) {
                        self.template()?;
                    } else {
                        self.regex_next = false;
                    }
                }
                c if c.is_whitespace() => self.keep(c),
                c if is_word(c) => self.word()?,
                c if u32::from(c) > 0xff => {
                    return self.fail(&format!("{c:?} in code cannot be escaped"));
                }
                c => {
                    self.keep(c);
                    self.regex_next = !matches!(c, ')' | ']');
                }
            }
        }
        Ok(())
    }

    /// Copies one character of code as it is.
    fn keep(&mut self, c: char) {
        self.out.push(c);
        self.at += 1;
    }

    /// Copies one character of a literal, escaped when it is outside Latin-1.
    fn keep_literal(&mut self, c: char) {
        if u32::from(c) > 0xff {
            // Each UTF-16 unit on its own, which every kind of literal reads
            // the same way, a `u` or `v` regular expression included.
            for unit in c.encode_utf16(&mut [0; 2]) {
                self.out.push_str(&format!("\\u{unit:04x}"));
            }
        } else {
            self.out.push(c);
        }
        self.at += 1;
    }

    /// Copies a backslash and what it escapes.
    fn keep_escape(&mut self) -> Result<(), String> {
        self.keep('\\');
        match self.peek(0) {
            Some(c) if u32::from(c) > 0xff => self.fail("a backslash before a wide character"),
            Some(c) => {
                self.keep(c);
                Ok(())
            }
            None => self.fail("a literal that does not end"),
        }
    }

    /// Drops a `//` comment, and the blanks it leaves at the end of the line.
    fn line_comment(&mut self) {
        while self.peek(0).is_some_and(|c| c != '\n') {
            self.at += 1;
        }
        self.trim_line();
    }

    /// Drops a `/* */` comment. Its line breaks stay, and code after it on its
    /// last line stays in its column.
    fn block_comment(&mut self) -> Result<(), String> {
        let start = self.at;
        self.at += 2;
        while !(self.peek(0) == Some('*') && self.peek(1) == Some('/')) {
            if self.peek(0).is_none() {
                self.at = start;
                return self.fail("a comment that does not end");
            }
            self.at += 1;
        }
        self.at += 2;
        let comment = &self.chars[start..self.at];
        let breaks = comment.iter().filter(|c| **c == '\n').count();
        let last_line = comment.rsplit(|c| *c == '\n').next().unwrap_or(comment);
        let width: usize = last_line.iter().map(|c| c.len_utf16()).sum();
        if breaks > 0 {
            self.trim_line();
        }
        self.out.extend(std::iter::repeat_n('\n', breaks));
        let rest = self.chars[self.at..].iter().take_while(|c| **c != '\n');
        if rest.clone().all(|c| c.is_whitespace()) {
            self.trim_line();
        } else {
            self.out.extend(std::iter::repeat_n(' ', width));
        }
        Ok(())
    }

    /// Takes the blanks off the end of the line being written.
    fn trim_line(&mut self) {
        let kept = self.out.trim_end_matches([' ', '\t']).len();
        self.out.truncate(kept);
    }

    fn string(&mut self, quote: char) -> Result<(), String> {
        self.keep(quote);
        loop {
            match self.peek(0) {
                None | Some('\n') => return self.fail("a string that does not end"),
                Some('\\') => self.keep_escape()?,
                Some(c) if c == quote => {
                    self.keep(c);
                    self.regex_next = false;
                    return Ok(());
                }
                Some(c) => self.keep_literal(c),
            }
        }
    }

    /// A template literal's text, up to its closing quote or its next `${`.
    fn template(&mut self) -> Result<(), String> {
        loop {
            match self.peek(0) {
                None => return self.fail("a template literal that does not end"),
                Some('\\') => self.keep_escape()?,
                Some('`') => {
                    self.keep('`');
                    self.regex_next = false;
                    return Ok(());
                }
                Some('$') if self.peek(1) == Some('{') => {
                    self.keep('$');
                    self.keep('{');
                    self.braces.push(Brace::Template);
                    self.regex_next = true;
                    return Ok(());
                }
                Some(c) => self.keep_literal(c),
            }
        }
    }

    fn regex(&mut self) -> Result<(), String> {
        self.keep('/');
        let mut in_class = false;
        loop {
            match self.peek(0) {
                None | Some('\n') => return self.fail("a regular expression that does not end"),
                Some('\\') => self.keep_escape()?,
                Some('/') if !in_class => {
                    self.keep('/');
                    self.regex_next = false;
                    return Ok(());
                }
                Some(c) => {
                    match c {
                        '[' => in_class = true,
                        ']' => in_class = false,
                        _ => {}
                    }
                    self.keep_literal(c);
                }
            }
        }
    }

    /// An identifier, a keyword or a number.
    fn word(&mut self) -> Result<(), String> {
        let start = self.at;
        let member = self.out.ends_with('.');
        while let Some(c) = self.peek(0).filter(|c| is_word(*c)) {
            if u32::from(c) > 0xff {
                return self.fail(&format!("{c:?} in a name cannot be escaped"));
            }
            self.keep(c);
        }
        let word: String = self.chars[start..self.at].iter().collect();
        self.regex_next = !member && BEFORE_REGEX.contains(&word.as_str());
        Ok(())
    }
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '_' | '$' | '#')
}
