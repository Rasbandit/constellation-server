//! The settings language (design doc 20): player and preset files (`.randoset`) parsed into a
//! tree with spans ([`ast`]), checked against a world's settings schema ([`schema`],
//! [`check`]), layered with presets into canonical JSON and the settings hash ([`canon`]),
//! formatted ([`fmt`]), edited by byte span ([`edit`]) and rolled for a seed ([`roll`]).
//!
//! `no_std` with `alloc`, no IO and no unsafe code (doc 20 section 8.1, doc 05 section 6), so
//! the client SDK can embed it and it builds for WebAssembly. Files, worlds and presets come in
//! as text from the caller.

#![no_std]

extern crate alloc;
#[cfg(test)]
extern crate std;

use alloc::string::String;
use alloc::vec::Vec;

use rando_syntax::{Diagnostic, Pos, Severity};

pub mod ast;
pub mod canon;
pub mod check;
pub mod edit;
pub mod fmt;
pub mod roll;
pub mod schema;
#[cfg(test)]
mod testdata;

/// An error with its doc 20 section 7.1 key.
pub(crate) fn diag(
    file: &str,
    key: &str,
    pos: Option<Pos>,
    msg: String,
    help: Option<String>,
) -> Diagnostic {
    Diagnostic {
        file: file.into(),
        pos,
        msg,
        help,
        key: Some(key.into()),
        severity: Severity::Error,
    }
}

/// `errs` cut by [`rando_syntax::cap_errors`] when it is over a cap, the `settings.limit` errors
/// (the reason that matters most) first; a list within the caps is left as it is.
pub(crate) fn capped(errs: Vec<Diagnostic>, file: &str) -> Vec<Diagnostic> {
    let is_limit = |d: &Diagnostic| d.key.as_deref() == Some("settings.limit");
    let limits = errs.iter().filter(|d| is_limit(d)).count();
    if errs.len() <= rando_limits::MAX_ERRORS && limits <= rando_limits::LIMIT_ERRORS_MAX {
        return errs;
    }
    let (limits, plain) = errs.into_iter().partition(is_limit);
    rando_syntax::cap_errors(limits, plain, 0, |msg| {
        diag(file, "settings.limit", None, msg, Some("fix these and check again".into()))
    })
}
