//! `print!` and `println!`, as this crate means them.
//!
//! The standard ones panic when stdout is gone, and `esdev test | head` closes
//! it as soon as `head` has its ten lines: an everyday pipe ended in a Rust
//! backtrace and exit code 101. These drop what can no longer be read and let
//! the command go on to its own exit code, so a failing run still fails under
//! `pipefail`.
//!
//! Declared first in the crate root with `#[macro_use]`, which is what puts
//! them ahead of the standard ones everywhere below. A program's own
//! `console.log` is not affected: that sink ends the run on a closed pipe
//! ([`es_runtime_cli_common::console`]).

/// Writes to stdout, whatever becomes of it.
pub fn write(text: std::fmt::Arguments<'_>) {
    use std::io::Write;
    let mut out = std::io::stdout().lock();
    let _ = out.write_fmt(text).and_then(|()| out.flush());
}

macro_rules! print {
    ($($arg:tt)*) => { $crate::stdout::write(::std::format_args!($($arg)*)) };
}

macro_rules! println {
    () => { $crate::stdout::write(::std::format_args!("\n")) };
    ($($arg:tt)*) => {
        $crate::stdout::write(::std::format_args!("{}\n", ::std::format_args!($($arg)*)))
    };
}
