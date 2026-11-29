//! Text that reaches game UI (doc 21 section 2.8): control and format characters stripped, cut to a cap on
//! a UTF-8 boundary.
use alloc::string::String;

/// `s` without control or format characters, at most `max` bytes.
pub fn clean(s: &str, max: usize) -> String {
    let mut out = String::new();
    for c in s.chars().filter(|c| !rando_limits::is_invisible(*c)) {
        if out.len() + c.len_utf8() > max {
            break;
        }
        out.push(c);
    }
    out
}
