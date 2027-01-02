//! Printing. std's `print!` panics when whoever read the output is gone
//! (`kiln … | head`); these end the command quietly, as other Unix commands do.
//!
//! SIGPIPE itself stays ignored: writing to kilnd's socket or to a plugin
//! that closed its end has to come back as an error, not kill the command.

use std::io::{ErrorKind, Write};

/// What a shell reports for a command that SIGPIPE ended.
const READER_GONE: i32 = 128 + nix::libc::SIGPIPE;

pub fn print(text: std::fmt::Arguments) {
    let Err(e) = std::io::stdout().write_fmt(text) else {
        return;
    };
    if e.kind() == ErrorKind::BrokenPipe {
        std::process::exit(READER_GONE);
    }
    eprintln!("kiln: writing the output: {e}");
    std::process::exit(1);
}

macro_rules! print {
    ($($arg:tt)*) => {
        $crate::output::print(format_args!($($arg)*))
    };
}

macro_rules! println {
    ($($arg:tt)*) => {
        $crate::output::print(format_args!("{}\n", format_args!($($arg)*)))
    };
}
