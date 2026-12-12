//! `renderTerminalBuffer(data, cols, rows, tailN, offsetN)` of
//! src/server.ts: raw PTY bytes played through a headless xterm.js
//! (@xterm/headless 6.0.0) and read back as text, every line
//! `translateToString(false).trimEnd()`, trailing blank lines dropped, the
//! last `tailN` lines before the last `offsetN` kept; and when xterm throws
//! (`new Terminal` with a buffer length that is not an array length, a line
//! too long for a `Uint32Array`), the regex-stripping fallback
//! (crate::server::render_fallback).
//!
//! The terminal is a port of the package's own code (crate::render::term,
//! line, parser, tables), with its numbers kept JavaScript's: a fractional
//! size such as 100.7 columns is used as xterm uses it, NaN as JavaScript
//! compares it (`NaN > 0` is false). The string is what bun sends of it: a
//! lone surrogate (a colour read as a character) as U+FFFD.
//!
//! src/server.ts writes the output synchronously inside its try, so that an
//! exception of xterm's while it parses (ED 1 with the cursor in the last
//! column of the last row of a fresh screen; REP of more than 2^30 code
//! units) is caught and answered by the fallback, and it keeps no more than
//! RENDER_MAX_CELLS cells (MAX_CELLS here: a larger screen is the fallback's,
//! and the scrollback is cut to what fits). With those, and the floored sizes
//! of sessions, what is left where the TypeScript never answers needs a size
//! that is not an integer (`new Terminal` never ends for 24.5 rows; 10.333...
//! columns read a colour as a width), which no session has; there this
//! answers what the fallback renderer answers, and stays bounded
//! (BUDGET_BYTES).
//!
//! Proven against the real package and the real function: rs/parity/render.ts
//! records rs/src/testdata/render.json, which the test below replays.

mod line;
mod parser;
mod tables;
mod term;

use std::cell::Cell;

/// Why rendering stopped before the end of the input.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Abort {
    /// xterm throws while it parses (inside the try: the catch answers).
    Crash(&'static str),
    /// A corner this port does not follow (see REP_LIMIT, and
    /// Line::copy_cells_from).
    Unsupported(&'static str),
    /// More memory or time than a render may take.
    Budget,
}

thread_local! {
    static NOTED: Cell<Option<Abort>> = const { Cell::new(None) };
}

/// Records why rendering has to stop (the first reason wins); code deep in
/// a line checks nothing more and lets the parse loop stop.
pub(crate) fn note(abort: Abort) {
    NOTED.with(|n| {
        if n.get().is_none() {
            n.set(Some(abort));
        }
    });
}

pub(crate) fn noted() -> Option<Abort> {
    NOTED.with(|n| n.get())
}

/// How one call of the TypeScript ends.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Outcome {
    /// xterm rendered it: the string returned.
    Xterm(String),
    /// `new Terminal` threw; the catch returned the fallback's string.
    Throws(&'static str, String),
    /// `new Terminal`, or the reading of a line, never ends.
    Hangs,
    /// Beyond what this port takes on (memory, time, or an unfollowed
    /// corner); not something the fixture can hold.
    Unsupported(String),
}

/// renderTerminalBuffer(data, cols, rows, tailN, offsetN) of src/server.ts.
pub fn render_terminal_buffer(data: &[u8], cols: f64, rows: f64, tail: f64, offset: f64) -> String {
    match outcome(data, cols, rows, tail, offset) {
        Outcome::Xterm(text) | Outcome::Throws(_, text) => text,
        Outcome::Hangs | Outcome::Unsupported(_) => fallback(data, tail, offset),
    }
}

/// `RENDER_MAX_CELLS` of src/server.ts: the cells a render may keep, screen
/// and scrollback (xterm keeps 12 bytes a cell).
pub const MAX_CELLS: f64 = 67108864.0;

/// What src/server.ts throws (into its catch) for a screen of more cells.
pub const TOO_LARGE: &str = "RangeError: screen too large to render";

/// `Math.min(a, b)`.
fn js_min(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() {
        f64::NAN
    } else if a == b {
        // -0 is the smaller of the zeros.
        if a.is_sign_negative() {
            a
        } else {
            b
        }
    } else {
        a.min(b)
    }
}

pub(crate) fn outcome(data: &[u8], cols: f64, rows: f64, tail: f64, offset: f64) -> Outcome {
    NOTED.with(|n| n.set(None));
    let sliced = tail > 0.0 || offset > 0.0;
    let scrollback = if sliced { tail + offset + rows } else { 50000.0 };
    if cols * rows > MAX_CELLS {
        return Outcome::Throws(TOO_LARGE, fallback(data, tail, offset));
    }
    let scrollback = js_min(scrollback, (MAX_CELLS / cols).floor() - rows);
    let mut term = match term::Term::build(cols, rows, scrollback) {
        term::Built::Ok(term) => term,
        term::Built::Throws(why) => return Outcome::Throws(why, fallback(data, tail, offset)),
        term::Built::Hangs => return Outcome::Hangs,
        term::Built::Budget => return Outcome::Unsupported("Budget".into()),
    };
    match term.write(data) {
        Ok(()) => {}
        // Written synchronously inside the try: the catch's answer.
        Err(Abort::Crash(why)) => return Outcome::Throws(why, fallback(data, tail, offset)),
        Err(other) => return Outcome::Unsupported(format!("{other:?}")),
    }
    let Some(lines) = term.lines() else {
        return Outcome::Hangs;
    };
    // What bun sends of a string: lone surrogates as U+FFFD.
    let mut lines: Vec<String> = lines.iter().map(|l| crate::js::trim_end(&String::from_utf16_lossy(l)).to_string()).collect();
    drop(term);
    while lines.last().is_some_and(|l| crate::js::trim(l).is_empty()) {
        lines.pop();
    }
    Outcome::Xterm(if sliced { slice(&lines, tail, offset).join("\n") } else { lines.join("\n") })
}

/// The `catch` branch: crate::server::render_fallback with JavaScript's
/// numbers for tailN and offsetN.
fn fallback(data: &[u8], tail: f64, offset: f64) -> String {
    let text = crate::server::render_fallback(data, 0, 0);
    let lines: Vec<&str> = text.split('\n').collect();
    slice(&lines, tail, offset).join("\n")
}

/// `const end = offsetN > 0 ? Math.max(0, lines.length - offsetN) :
/// lines.length; const start = tailN > 0 ? Math.max(0, end - tailN) : 0;
/// lines.slice(start, end)`.
fn slice<T>(lines: &[T], tail: f64, offset: f64) -> &[T] {
    let len = lines.len() as f64;
    let max0 = |x: f64| if x.is_nan() { f64::NAN } else { x.max(0.0) };
    let end = if offset > 0.0 { max0(len - offset) } else { len };
    let start = if tail > 0.0 { max0(end - tail) } else { 0.0 };
    // Array.prototype.slice: ToIntegerOrInfinity, then clamped to the length.
    let index = |x: f64| {
        let x = if x.is_nan() { 0.0 } else { x.trunc() };
        if x < 0.0 {
            (len + x).max(0.0)
        } else {
            x.min(len)
        }
    };
    let (from, to) = (index(start) as usize, index(end) as usize);
    if to > from {
        &lines[from..to]
    } else {
        &lines[..0]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testdata::{bytes, double, list, text};

    /// The bytes of a case: hex, or [hex, times] pieces.
    fn input(value: &serde_json::Value) -> Vec<u8> {
        match value.as_array() {
            None => bytes(value),
            Some(pieces) => pieces.iter().flat_map(|p| bytes(&p[0]).repeat(p[1].as_u64().unwrap() as usize)).collect(),
        }
    }

    fn shorten(s: &str) -> String {
        let s = format!("{s:?}");
        if s.len() > 600 {
            format!("{}...({} bytes)", &s[..s.char_indices().take_while(|(i, _)| *i < 600).last().map_or(0, |(i, _)| i)], s.len())
        } else {
            s
        }
    }

    #[test]
    fn renders_as_the_typescript_with_xterm_headless() {
        let fixture = crate::testdata::render();
        // The package this port follows, line by line.
        assert_eq!(fixture["xterm"], "6.0.0", "render.json was recorded with another @xterm/headless");
        let cases = list(&fixture, "cases");
        assert!(cases.len() > 1000, "too few cases: {}", cases.len());
        let mut failed = Vec::new();
        for (n, case) in cases.iter().enumerate() {
            let c = case.as_array().unwrap();
            let data = input(&c[0]);
            let (cols, rows, tail, offset) = (double(&c[1]), double(&c[2]), double(&c[3]), double(&c[4]));
            let kind = text(&c[5]);
            let got = outcome(&data, cols, rows, tail, offset);
            let ok = match (&got, kind) {
                (Outcome::Xterm(t), "xterm") => t == text(&c[6]),
                (Outcome::Throws(_, t), "throw") => t == text(&c[6]),
                (Outcome::Hangs, "hang") => true,
                _ => false,
            };
            if !ok {
                failed.push(format!(
                    "case {n} ({} bytes, cols {cols}, rows {rows}, tail {tail}, offset {offset}): {}\n  input:    {}\n  expected: {kind} {}\n  got:      {:?}",
                    data.len(),
                    text(&c[7]),
                    shorten(&String::from_utf8_lossy(&data)),
                    shorten(c[6].as_str().unwrap_or("")),
                    match &got {
                        Outcome::Xterm(t) => format!("xterm {}", shorten(t)),
                        Outcome::Throws(w, t) => format!("throw ({w}) {}", shorten(t)),
                        other => format!("{other:?}"),
                    }
                ));
            }
            // What the public function answers is always one of the two
            // renderers' strings.
            let public = render_terminal_buffer(&data, cols, rows, tail, offset);
            match &got {
                Outcome::Xterm(t) | Outcome::Throws(_, t) => assert_eq!(&public, t),
                _ => assert_eq!(public, fallback(&data, tail, offset)),
            }
        }
        if !failed.is_empty() {
            panic!("{} of {} cases differ; the first ones:\n{}", failed.len(), cases.len(), failed[..failed.len().min(8)].join("\n"));
        }
    }

    #[test]
    fn slices_with_javascripts_numbers() {
        let lines = ["a", "b", "c", "d", "e"];
        assert_eq!(slice(&lines, 2.0, 0.0), ["d", "e"]);
        assert_eq!(slice(&lines, 2.0, 1.0), ["c", "d"]);
        assert_eq!(slice(&lines, f64::NAN, 1.0), ["a", "b", "c", "d"]);
        assert_eq!(slice(&lines, 1.5, 0.0), ["d", "e"]);
        assert_eq!(slice(&lines, 1.0, 1.5), ["c"]);
        assert_eq!(slice(&lines, f64::INFINITY, 0.0), lines);
        assert!(slice(&lines, 1.0, f64::INFINITY).is_empty());
    }

    #[test]
    fn stays_bounded_where_the_typescript_does_not() {
        // fillViewportRows' `while (i--)` never ends for 24.5 rows.
        assert_eq!(outcome(b"hi", 10.0, 24.5, 1.0, 0.0), Outcome::Hangs);
        assert_eq!(render_terminal_buffer(b"hi", 10.0, 24.5, 1.0, 0.0), "hi");
    }

    #[test]
    fn answers_the_catch_where_xterm_throws_or_the_screen_is_too_large() {
        let catch = |data: &[u8], cols: f64, rows: f64| match outcome(data, cols, rows, 0.0, 0.0) {
            Outcome::Throws(_, text) => Some(text),
            _ => None,
        };
        // ED 1 at the bottom right of a fresh screen reads a line that is
        // not there.
        assert_eq!(catch(b"abc\x1b[24;80H\x1b[1Jxyz", 80.0, 24.0).as_deref(), Some("abcxyz"));
        // 2^31 characters of REP.
        assert_eq!(catch(b"x\x1b[2147483647b", 80.0, 24.0).as_deref(), Some("x"));
        assert_eq!(catch(b"x", 65535.0, 65535.0).as_deref(), Some("x"));
        // 65535 x 1024 is 2^26 - 1024 cells; a row more is too many.
        assert_eq!(catch(b"x", 65535.0, 1025.0).as_deref(), Some("x"));
        assert_eq!(catch(b"x", f64::INFINITY, 24.0).as_deref(), Some("x"));
    }
}
