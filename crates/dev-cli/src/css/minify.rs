//! Conservative value-level CSS minification.
//!
//! The parser deliberately does not know every property's grammar.  These
//! rewrites are therefore limited to values whose spelling is independently
//! safe: six-digit colours, zero lengths where a bare `0` is the same length,
//! repeated shorthand sides, and declarations repeated word for word.

use super::ast::*;
use super::token::Kind;

pub fn apply(sheet: &mut Stylesheet) {
    for item in &mut sheet.items {
        if let Item::Rule(rule) = item {
            rule_apply(rule);
        }
    }
}

fn rule_apply(rule: &mut Rule) {
    let block = match rule {
        Rule::At(rule) => rule.block.as_mut(),
        Rule::Qualified(rule) => Some(&mut rule.block),
    };
    if let Some(block) = block {
        block_apply(block);
    }
}

fn block_apply(block: &mut Block) {
    for item in &mut block.items {
        match item {
            BlockItem::Declaration(declaration) => declaration_apply(declaration),
            BlockItem::Rule(rule) => rule_apply(rule),
            BlockItem::Trivia(_) | BlockItem::Semicolon | BlockItem::Dangling(_) => {}
        }
    }

    // A generator often repeats a declaration word for word, and the earlier
    // copy says nothing. One with another value stays: `height: 100vh` before
    // `height: 100dvh` is the fallback for a browser that does not know the
    // second, and which browsers those are is not known here. `all` can reset an
    // unrelated property, so it ends a run.
    let mut seen: Vec<(usize, String)> = Vec::new();
    let mut remove = Vec::new();
    for (index, item) in block.items.iter().enumerate() {
        match item {
            BlockItem::Declaration(declaration) => {
                let name = declaration.name.name();
                if name == "all" {
                    seen.clear();
                    continue;
                }
                // Against the latest of that name only: `red`, `blue`, `red` is
                // three steps of a fallback, and all of them stay.
                if let Some(at) = seen.iter().position(|(_, other)| *other == name) {
                    let (old, _) = seen.remove(at);
                    if let BlockItem::Declaration(earlier) = &block.items[old]
                        && same_value(earlier, declaration)
                    {
                        remove.push(old);
                    }
                }
                seen.push((index, name));
            }
            BlockItem::Trivia(_) | BlockItem::Semicolon => {}
            BlockItem::Rule(_) | BlockItem::Dangling(_) => seen.clear(),
        }
    }
    // By position, since they were found in the order of the later copies.
    remove.sort_unstable();
    for index in remove.into_iter().rev() {
        block.items.remove(index);
    }
}

/// Whether two declarations of one property say the same, `!important` included.
fn same_value(a: &Declaration, b: &Declaration) -> bool {
    let significant = |declaration: &Declaration| {
        declaration
            .value
            .iter()
            .filter(|value| !value.is_trivia())
            .cloned()
            .collect::<Vec<_>>()
    };
    a.name.text == b.name.text && significant(a) == significant(b)
}

fn declaration_apply(declaration: &mut Declaration) {
    // Custom-property values are token streams by definition.  Changing a
    // unit or a colour inside one changes what a later var() consumer sees.
    if declaration.name.text.starts_with("--") {
        return;
    }
    let zero_length = !KEEP_ZERO_UNIT.contains(&declaration.name.name().as_str());
    values_apply(&mut declaration.value, zero_length);
    collapse_sides(declaration);
}

/// Where `0px` and `0` are different values: in `flex` a bare number is a grow
/// or shrink factor, in `columns` it is a count, and `@property`'s
/// `initial-value` is read against a syntax of its own.
const KEEP_ZERO_UNIT: &[&str] = &[
    "flex",
    "-webkit-flex",
    "-ms-flex",
    "columns",
    "initial-value",
];

/// The functions whose arguments are ordinary lengths. In any other the unit
/// stays: math needs it to have a type, and what `var()`, `env()` or a function
/// not known here does with a bare `0` cannot be told from the spelling.
const PLAIN_LENGTHS: &[&str] = &[
    "translate",
    "translatex",
    "translatey",
    "translatez",
    "translate3d",
    "minmax",
    "repeat",
    "inset",
    "blur",
    "drop-shadow",
    "linear-gradient",
    "radial-gradient",
    "repeating-linear-gradient",
    "repeating-radial-gradient",
];

/// Every length unit. CSS lets a zero go without its unit for a length and for
/// nothing else: `0s`, `0deg` and `0dppx` without theirs are invalid, and the
/// browser drops the whole declaration; `0fr` becomes a length, a different
/// size of track.
const LENGTH_UNITS: &[&str] = &[
    "px", "cm", "mm", "q", "in", "pt", "pc", "em", "rem", "ex", "rex", "cap", "rcap", "ch", "rch",
    "ic", "ric", "lh", "rlh", "vw", "vh", "vi", "vb", "vmin", "vmax", "svw", "svh", "svi", "svb",
    "svmin", "svmax", "lvw", "lvh", "lvi", "lvb", "lvmin", "lvmax", "dvw", "dvh", "dvi", "dvb",
    "dvmin", "dvmax", "cqw", "cqh", "cqi", "cqb", "cqmin", "cqmax",
];

fn values_apply(values: &mut [ComponentValue], zero_length: bool) {
    for value in values {
        match value {
            ComponentValue::Token(token) => {
                if token.kind == Kind::Hash {
                    let hex = token.text.strip_prefix('#').unwrap_or(&token.text);
                    if hex.len() == 6
                        && hex.as_bytes()[0].eq_ignore_ascii_case(&hex.as_bytes()[1])
                        && hex.as_bytes()[2].eq_ignore_ascii_case(&hex.as_bytes()[3])
                        && hex.as_bytes()[4].eq_ignore_ascii_case(&hex.as_bytes()[5])
                    {
                        token.text =
                            format!("#{}{}{}", &hex[0..1], &hex[2..3], &hex[4..5]).to_lowercase();
                    }
                }
                if zero_length && token.kind == Kind::Dimension && is_zero_length(&token.text) {
                    token.kind = Kind::Number;
                    token.text = "0".to_string();
                }
            }
            ComponentValue::Function(function) => {
                let plain = PLAIN_LENGTHS.contains(&function.name().as_str());
                values_apply(&mut function.arguments, zero_length && plain);
            }
            ComponentValue::Block(block) => values_apply(&mut block.items, zero_length),
        }
    }
}

fn is_zero_length(text: &str) -> bool {
    let at = text
        .char_indices()
        .find_map(|(at, c)| c.is_ascii_alphabetic().then_some(at));
    let Some(at) = at else { return false };
    LENGTH_UNITS.contains(&text[at..].to_ascii_lowercase().as_str())
        && text[..at].parse::<f64>().is_ok_and(|value| value == 0.0)
}

fn collapse_sides(declaration: &mut Declaration) {
    const SIDES: &[&str] = &[
        "margin",
        "padding",
        "border-width",
        "border-color",
        "border-style",
    ];
    if !SIDES.contains(&declaration.name.name().as_str()) {
        return;
    }
    let values: Vec<usize> = declaration
        .value
        .iter()
        .enumerate()
        .filter_map(|(i, value)| (!value.is_trivia()).then_some(i))
        .collect();
    if values.len() != 4 {
        return;
    }
    let text = |i: usize| match &declaration.value[i] {
        ComponentValue::Token(token) => Some(token.text.as_str()),
        _ => None,
    };
    let Some((a, b, c, d)) = text(values[0])
        .zip(text(values[1]))
        .zip(text(values[2]))
        .zip(text(values[3]))
        .map(|(((a, b), c), d)| (a, b, c, d))
    else {
        return;
    };
    let keep = if a == b && a == c && a == d {
        1
    } else if a == c && b == d {
        2
    } else if b == d {
        3
    } else {
        4
    };
    if keep < 4 {
        let mut seen = 0;
        declaration.value.retain(|value| {
            if value.is_trivia() {
                return seen < keep;
            }
            seen += 1;
            seen <= keep
        });
    }
}
