//! The syntax shared by the world language (`.rando`, design doc 18) and the settings language
//! (`.randoset`, design doc 20 section 8.1): the lexer ([`lex`]), places in the source
//! ([`Pos`]), the diagnostics type ([`Diagnostic`]), "did you mean" ([`suggest`]) and the
//! canonical JSON writer ([`canon`]). `no_std` with `alloc`, so the WebAssembly build carries
//! the lexer and not the world compiler.

#![no_std]

extern crate alloc;

use alloc::string::String;
use core::fmt;

pub mod canon;
pub mod lex;
pub mod suggest;

/// `bytes` in lowercase hex, as SHA-256 sums are written (generated-file headers, package
/// sums, preset pins and the settings hash).
#[must_use]
pub fn hex(bytes: &[u8]) -> String {
    use core::fmt::Write;
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        let _ = write!(s, "{b:02x}");
    }
    s
}

/// A place in the source: the file (an index into the caller's list of files), line and
/// column, both from 1.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct Pos {
    /// The file, by index.
    pub file: u32,
    /// Line, from 1.
    pub line: usize,
    /// Column in characters, from 1.
    pub col: usize,
}

impl Pos {
    /// A place.
    #[must_use]
    pub fn new(line: usize, col: usize) -> Pos {
        Pos { file: 0, line, col }
    }

    /// A place in file `file`.
    #[must_use]
    pub fn in_file(file: u32, line: usize, col: usize) -> Pos {
        Pos { file, line, col }
    }

    /// `n` characters further along the same line.
    #[must_use]
    pub fn right(self, n: usize) -> Pos {
        Pos { file: self.file, line: self.line, col: self.col + n }
    }
}

/// A comparison, in the engine's operand order (`rule_ops::CMP_OPS`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cmp {
    /// `==`
    Eq,
    /// `!=`
    Ne,
    /// `<`
    Lt,
    /// `<=`
    Le,
    /// `>`
    Gt,
    /// `>=`
    Ge,
}

impl Cmp {
    /// The engine's operand index.
    #[must_use]
    pub fn index(self) -> usize {
        self as usize
    }
}

/// How bad a [`Diagnostic`] is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Severity {
    /// It stops the build or the check.
    #[default]
    Error,
    /// Worth a look; it stops nothing, though publishing refuses it.
    Warning,
    /// Information; it stops nothing, publishing included.
    Note,
}

/// One error, warning or note: where, what, and what to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagnostic {
    /// The file it is in, as the caller named it.
    pub file: String,
    /// Where in the file, when it is about one place.
    pub pos: Option<Pos>,
    /// What is wrong.
    pub msg: String,
    /// What to do about it, when there is something to say.
    pub help: Option<String>,
    /// Its stable message key (`settings.unknown_option`, design doc 20 section 7.1), when it
    /// has one.
    pub key: Option<String>,
    /// An error, a warning or a note.
    pub severity: Severity,
}

impl Diagnostic {
    /// An error with no key.
    #[must_use]
    pub fn new(file: String, pos: Option<Pos>, msg: String, help: Option<String>) -> Self {
        Diagnostic { file, pos, msg, help, key: None, severity: Severity::Error }
    }
}

/// The line that stands for the `n` errors or warnings (`what`) dropped past a cap: one text for
/// the world build and the settings language.
#[must_use]
pub fn more_not_shown(n: usize, what: &str) -> String {
    alloc::format!("{n} more {what} not shown")
}

/// One cut for every error list (the world build and the settings language): the `limits`
/// errors (each names a cap) first, at most [`rando_limits::LIMIT_ERRORS_MAX`] of them, then the
/// `plain` ones in what is left of [`rando_limits::MAX_ERRORS`]. Each cut adds one line from
/// `line` saying how many it dropped; `dropped` counts plain errors already dropped upstream.
#[must_use]
pub fn cap_errors(
    mut limits: alloc::vec::Vec<Diagnostic>,
    mut plain: alloc::vec::Vec<Diagnostic>,
    dropped: usize,
    line: impl Fn(String) -> Diagnostic,
) -> alloc::vec::Vec<Diagnostic> {
    let more_limits = limits.len().saturating_sub(rando_limits::LIMIT_ERRORS_MAX);
    limits.truncate(rando_limits::LIMIT_ERRORS_MAX);
    let room = rando_limits::MAX_ERRORS.saturating_sub(limits.len());
    let more = dropped + plain.len().saturating_sub(room);
    plain.truncate(room);
    if more_limits > 0 {
        limits.push(line(more_not_shown(more_limits, "limit errors")));
    }
    limits.append(&mut plain);
    if more > 0 {
        limits.push(line(more_not_shown(more, "errors")));
    }
    limits
}

impl fmt::Display for Diagnostic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.pos {
            Some(p) => write!(f, "{}:{}:{}: {}", self.file, p.line, p.col, self.msg)?,
            None => write!(f, "{}: {}", self.file, self.msg)?,
        }
        match &self.help {
            Some(h) => write!(f, "\n  help: {h}"),
            None => Ok(()),
        }
    }
}
