//! The source lines around a place, with the place pointed at: what a failing
//! test and a module that does not parse both show.

/// The line at `line` (1-based) and the two above it, the line marked and a
/// caret under `column` (1-based). `None` when `source` has no such line.
pub fn around(source: &str, line: usize, column: usize) -> Option<String> {
    use std::fmt::Write as _;
    let lines: Vec<&str> = source.lines().collect();
    let failed = line.checked_sub(1)?;
    let current = *lines.get(failed)?;
    let width = line.to_string().len();
    let mut out = String::new();
    let first = failed.saturating_sub(2);
    for (number, text) in lines[first..=failed].iter().enumerate() {
        let number = first + number;
        let marker = if number == failed { ">" } else { " " };
        let _ = writeln!(
            out,
            "  {marker} {:>width$} | {text}",
            number + 1,
            width = width
        );
    }
    let column = column.saturating_sub(1).min(current.chars().count());
    let _ = writeln!(
        out,
        "    {:>width$} | {:column$}^",
        "",
        "",
        width = width,
        column = column
    );
    Some(out)
}

/// The line and column (1-based, in characters) of a byte offset.
pub fn position(source: &str, offset: usize) -> (usize, usize) {
    let mut offset = offset.min(source.len());
    while !source.is_char_boundary(offset) {
        offset -= 1;
    }
    let before = &source[..offset];
    let start = before.rfind('\n').map_or(0, |at| at + 1);
    (
        before.matches('\n').count() + 1,
        before[start..].chars().count() + 1,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_position_counts_lines_and_characters() {
        let source = "a\nbé = 1\n";
        assert_eq!(position(source, 0), (1, 1));
        assert_eq!(position(source, 2), (2, 1));
        // `é` is two bytes and one column; an offset inside it is its start.
        assert_eq!(position(source, 5), (2, 3));
        assert_eq!(position(source, 4), (2, 2));
        assert_eq!(position(source, 999), (3, 1));
    }

    #[test]
    fn a_line_that_is_not_there_has_no_frame() {
        assert_eq!(around("one\n", 9, 1), None);
        assert_eq!(around("one\n", 0, 1), None);
        assert_eq!(
            around("one\ntwo\n", 2, 2).unwrap(),
            "    1 | one\n  > 2 | two\n      |  ^\n"
        );
    }
}
