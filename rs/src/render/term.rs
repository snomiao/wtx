//! The terminal of @xterm/headless 6.0.0 as `new Terminal({ cols, rows,
//! scrollback, allowProposedApi: true })` makes it and `write` feeds it:
//! the option checks and the buffers it builds (src/common/services/
//! OptionsService.ts, BufferService.ts, src/common/buffer/Buffer.ts,
//! BufferSet.ts), the parse loop of EscapeSequenceParser.ts and every
//! handler of src/common/InputHandler.ts that writes to the screen, each a
//! transliteration that keeps JavaScript's numbers (f64).
//!
//! The attributes a cell is written with are kept (the colours, SGR's
//! flags, DECSCA's protection, and the flag an underline style or an OSC 8
//! hyperlink sets): a protected cell survives a selective erase, and with a
//! column count like 10.333... a cell's colour word is another's content.
//! What it leaves out writes nothing to a cell: OSC payloads other than
//! OSC 8's (titles, colours), DCS (DECRQSS), replies to the host (DA, DSR,
//! DECRQM), mouse and keyboard modes, the viewport, markers and events.
//!
//! Proven with the rest of crate::render against the real package
//! (rs/parity/render.ts, rs/src/testdata/render.json).

use super::line::{array_length_ok, key, typed_len, Cell, Line, LineRef, Ring, BUDGET_BYTES, PROTECTED, WIDTH_SHIFT};
use super::parser::*;
use super::tables::{char_properties, charset_map, charset_of, Charset, CHARSET_FLAGS};
use super::{noted, Abort};
use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;

/// What JavaScript says when the TypeScript reads a property of a line
/// that is not there.
const TYPE_ERROR: &str = "TypeError: undefined is not an object";
const MAX_BUFFER_SIZE: f64 = 4294967295.0;
const MAX_PARSEBUFFER_LENGTH: usize = 131072;
const TAB_STOP_WIDTH: f64 = 8.0;
/// Characters REP may print here; beyond, `Abort::Unsupported`. As many as
/// xterm's own limit (2^30 code units, beyond which its Uint32Array throws):
/// so never reached, and REP is followed all the way.
pub const REP_LIMIT: f64 = (1u64 << 30) as f64;
/// `PAYLOAD_LIMIT` of an OSC handler, in UTF-16 code units.
const OSC_PAYLOAD_LIMIT: usize = 10_000_000;

// Attributes (src/common/buffer/Constants.ts).
const CM_MASK: u32 = 0x300_0000;
const CM_P16: u32 = 0x100_0000;
const CM_P256: u32 = 0x200_0000;
const CM_RGB: u32 = 0x300_0000;
const PCOLOR_MASK: u32 = 0xFF;
const RGB_MASK: u32 = 0xFF_FFFF;
const FG_INVERSE: u32 = 0x400_0000;
const FG_BOLD: u32 = 0x800_0000;
const FG_UNDERLINE: u32 = 0x1000_0000;
const FG_BLINK: u32 = 0x2000_0000;
const FG_INVISIBLE: u32 = 0x4000_0000;
const FG_STRIKETHROUGH: u32 = 0x8000_0000;
const BG_ITALIC: u32 = 0x400_0000;
const BG_DIM: u32 = 0x800_0000;
const BG_HAS_EXTENDED: u32 = 0x1000_0000;
const BG_OVERLINE: u32 = 0x4000_0000;

/// `Math.min`.
fn js_min(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() {
        f64::NAN
    } else if a < b || (a == b && a.is_sign_negative()) {
        a
    } else {
        b
    }
}

/// `Math.max`.
fn js_max(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() {
        f64::NAN
    } else if a > b || (a == b && b.is_sign_negative()) {
        a
    } else {
        b
    }
}

fn integral(x: f64) -> bool {
    x == x.trunc()
}

fn crash() -> Abort {
    Abort::Crash(TYPE_ERROR)
}

/// `_curAttrData`: its words, and of its `extended`, what decides
/// `BgFlags.HAS_EXTENDED` (the underline style, and whether a hyperlink is
/// open: an OSC 8 link's id is never 0).
#[derive(Clone, Copy, Default)]
struct Attr {
    fg: u32,
    bg: u32,
    underline_style: u32,
    url: bool,
}

impl Attr {
    /// `updateExtended()`.
    fn update_extended(&mut self) {
        if self.underline_style == 0 && !self.url {
            self.bg &= !BG_HAS_EXTENDED;
        } else {
            self.bg |= BG_HAS_EXTENDED;
        }
    }
}

/// `Buffer.tabs`: the stops `setupTabStops` makes (every 8th column) are
/// implied, the rest kept as they are set and cleared.
struct Tabs {
    defaults: bool,
    cols: f64,
    added: HashSet<u64>,
    removed: HashSet<u64>,
}

impl Tabs {
    /// `setupTabStops()`: `tabs = {}`, then a stop at 0, 8, 16, ... below cols.
    fn setup(&mut self) {
        self.defaults = true;
        self.added.clear();
        self.removed.clear();
    }

    /// `tabs = {}`.
    fn clear(&mut self) {
        self.defaults = false;
        self.added.clear();
        self.removed.clear();
    }

    fn is_default(&self, x: f64) -> bool {
        self.defaults && x >= 0.0 && x < self.cols && integral(x) && x % TAB_STOP_WIDTH == 0.0
    }

    /// `tabs[x]`.
    fn has(&self, x: f64) -> bool {
        self.added.contains(&key(x)) || (self.is_default(x) && !self.removed.contains(&key(x)))
    }

    /// `tabs[x] = true`.
    fn insert(&mut self, x: f64) {
        if self.is_default(x) {
            self.removed.remove(&key(x));
        } else {
            self.added.insert(key(x));
        }
    }

    /// `delete tabs[x]`.
    fn remove(&mut self, x: f64) {
        self.added.remove(&key(x));
        if self.is_default(x) {
            self.removed.insert(key(x));
        }
    }
}

/// `Buffer`.
pub struct Buffer {
    pub lines: Ring,
    ybase: f64,
    y: f64,
    x: f64,
    scroll_top: f64,
    scroll_bottom: f64,
    tabs: Tabs,
    saved_x: f64,
    saved_y: f64,
    saved_fg: u32,
    saved_bg: u32,
    saved_charset: Option<Charset>,
    has_scrollback: bool,
    scrollback: f64,
    cols: f64,
    rows: f64,
    ta: usize,
}

impl Buffer {
    /// `new Buffer(hasScrollback, ...)`, its ring's length checked by the
    /// caller.
    fn new(has_scrollback: bool, cols: f64, rows: f64, scrollback: f64, ta: usize) -> Buffer {
        let mut b = Buffer {
            lines: Ring::new(1.0),
            ybase: 0.0,
            y: 0.0,
            x: 0.0,
            scroll_top: 0.0,
            scroll_bottom: rows - 1.0,
            tabs: Tabs { defaults: true, cols, added: HashSet::new(), removed: HashSet::new() },
            saved_x: 0.0,
            saved_y: 0.0,
            saved_fg: 0,
            saved_bg: 0,
            saved_charset: None,
            has_scrollback,
            scrollback,
            cols,
            rows,
            ta,
        };
        b.lines = Ring::new(b.correct_length());
        b.setup_tab_stops();
        b
    }

    /// `_getCorrectBufferLength(rows)`.
    fn correct_length(&self) -> f64 {
        if !self.has_scrollback {
            return self.rows;
        }
        let n = self.rows + self.scrollback;
        if n > MAX_BUFFER_SIZE {
            MAX_BUFFER_SIZE
        } else {
            n
        }
    }

    /// `getBlankLine({ fg, bg }, isWrapped)`.
    fn blank(&self, fg: u32, bg: u32, wrapped: bool) -> LineRef {
        Rc::new(RefCell::new(Line::new(self.cols, self.ta, &Cell::null(fg, bg), wrapped)))
    }

    /// `fillViewportRows({ fg, bg })` (rows is an integer here).
    fn fill_viewport_rows(&mut self, fg: u32, bg: u32) {
        if self.lines.len == 0.0 {
            let mut i = self.rows;
            while i != 0.0 {
                i -= 1.0;
                let line = self.blank(fg, bg, false);
                self.lines.push(line);
                if noted().is_some() {
                    return;
                }
            }
        }
    }

    /// `clear()`.
    fn clear(&mut self) {
        self.ybase = 0.0;
        self.y = 0.0;
        self.x = 0.0;
        self.lines = Ring::new(self.correct_length());
        self.scroll_top = 0.0;
        self.scroll_bottom = self.rows - 1.0;
        self.setup_tab_stops();
    }

    fn setup_tab_stops(&mut self) {
        self.tabs.setup();
    }

    fn tab(&self, x: f64) -> bool {
        self.tabs.has(x)
    }

    /// `nextStop()`; a NaN column stops it, as in JavaScript.
    #[allow(clippy::neg_cmp_op_on_partial_ord)]
    fn next_stop(&self) -> f64 {
        let mut x = self.x;
        loop {
            x += 1.0;
            if self.tab(x) || !(x < self.cols) {
                break;
            }
        }
        if x >= self.cols {
            self.cols - 1.0
        } else if x < 0.0 {
            0.0
        } else {
            x
        }
    }

    /// `prevStop()`; a NaN column stops it, as in JavaScript.
    #[allow(clippy::neg_cmp_op_on_partial_ord)]
    fn prev_stop(&self) -> f64 {
        let mut x = self.x;
        loop {
            x -= 1.0;
            if self.tab(x) || !(x > 0.0) {
                break;
            }
        }
        if x >= self.cols {
            self.cols - 1.0
        } else if x < 0.0 {
            0.0
        } else {
            x
        }
    }

    fn cursor_line(&self) -> Result<LineRef, Abort> {
        self.lines.get(self.ybase + self.y).ok_or_else(crash)
    }

    /// `BufferService.scroll(eraseAttr, isWrapped)` on this, the active
    /// buffer (the user never scrolls a headless terminal; the blank line it
    /// keeps for this is `getBlankLine(eraseAttr)` as it is now).
    fn scroll(&mut self, erase_bg: u32, is_wrapped: bool) -> Result<(), Abort> {
        let top_row = self.ybase + self.scroll_top;
        let bottom_row = self.ybase + self.scroll_bottom;
        if self.scroll_top == 0.0 {
            let will_trim = self.lines.is_full();
            if bottom_row == self.lines.len - 1.0 {
                if will_trim {
                    // `recycle().copyFrom(blank)`.
                    let line = self.lines.recycle()?.ok_or_else(crash)?;
                    let mut l = line.borrow_mut();
                    l.fill(&Cell::null(0, erase_bg), false);
                    l.wrapped = is_wrapped;
                } else {
                    let line = self.blank(0, erase_bg, is_wrapped);
                    self.lines.push(line);
                }
            } else {
                let line = self.blank(0, erase_bg, is_wrapped);
                self.lines.splice(bottom_row + 1.0, 0.0, vec![line]);
            }
            if !will_trim {
                self.ybase += 1.0;
            }
        } else {
            let height = bottom_row - top_row + 1.0;
            self.lines.shift_elements(top_row + 1.0, height - 1.0, -1.0)?;
            let line = self.blank(0, erase_bg, is_wrapped);
            self.lines.set(bottom_row, Some(line));
        }
        Ok(())
    }
}

/// How `new Terminal(...)` ends.
pub enum Built {
    Ok(Box<Term>),
    /// It throws (and the TypeScript's catch renders with the fallback).
    Throws(&'static str),
    /// It never returns (an endless loop in `fillViewportRows`).
    Hangs,
    /// It would take more memory than a render may.
    Budget,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum OscState {
    Start,
    Id,
    Payload,
    Abort,
}

/// What `setHyperlink` reads of an OSC 8 payload, gathered as it comes.
#[derive(Default)]
struct Osc8 {
    units: usize,
    hit_limit: bool,
    semicolon: bool,
    id_blank: bool,
    uri: bool,
}

pub struct Term {
    cols: f64,
    rows: f64,
    ta: usize,
    scrollback: f64,
    normal: Buffer,
    alt: Buffer,
    alt_active: bool,
    cur: Attr,
    insert_mode: bool,
    wraparound: bool,
    origin: bool,
    reverse_wraparound: bool,
    convert_eol: bool,
    charset: Option<Charset>,
    glevel: usize,
    charsets: [Option<Charset>; 4],
    state: u8,
    collect: i32,
    params: Params,
    join: u32,
    decoder: Utf8Decoder,
    osc_state: OscState,
    osc_id: f64,
    /// The OSC 8 handler, when it is the active one.
    osc8: Option<Osc8>,
}

impl Term {
    /// `new Terminal({ cols, rows, scrollback, allowProposedApi: true })`.
    pub fn build(cols: f64, rows: f64, scrollback: f64) -> Built {
        // OptionsService: an option that fails its check is reported and
        // left at its default.
        let cols = if cols.is_nan() { 80.0 } else { cols };
        let rows = if rows.is_nan() { 24.0 } else { rows };
        let mut scrollback = js_min(scrollback, 4294967295.0);
        if scrollback < 0.0 {
            scrollback = 1000.0;
        }
        // BufferService: `Math.max(rawOptions.cols || 0, MINIMUM_COLS)`.
        let falsy = |x: f64| x == 0.0 || x.is_nan();
        let cols = js_max(if falsy(cols) { 0.0 } else { cols }, 2.0);
        let rows = js_max(if falsy(rows) { 0.0 } else { rows }, 1.0);

        // The normal buffer: its ring, its tab stops, its first lines.
        let mut normal_len = rows + scrollback;
        if normal_len > MAX_BUFFER_SIZE {
            normal_len = MAX_BUFFER_SIZE;
        }
        if !array_length_ok(normal_len) {
            return Built::Throws("RangeError: Array length must be a positive integer of safe magnitude.");
        }
        if cols > 1e9 {
            // setupTabStops alone would make over 1.25e8 properties (and
            // with Infinity, never end).
            return Built::Budget;
        }
        let Some(ta) = typed_len(cols) else {
            return Built::Throws("RangeError: Out of memory");
        };
        if !rows.is_finite() || !integral(rows) {
            return Built::Hangs;
        }
        if rows * (ta as f64) * 4.0 > BUDGET_BYTES as f64 {
            return Built::Budget;
        }
        let mut normal = Buffer::new(true, cols, rows, scrollback, ta);
        normal.fill_viewport_rows(0, 0);
        if !array_length_ok(rows) {
            return Built::Throws("RangeError: Array length must be a positive integer of safe magnitude.");
        }
        let alt = Buffer::new(false, cols, rows, scrollback, ta);
        let mut params = Params::new();
        params.add_param(0);
        Built::Ok(Box::new(Term {
            cols,
            rows,
            ta,
            scrollback,
            normal,
            alt,
            alt_active: false,
            cur: Attr::default(),
            insert_mode: false,
            wraparound: true,
            origin: false,
            reverse_wraparound: false,
            convert_eol: false,
            charset: None,
            glevel: 0,
            charsets: [None; 4],
            state: GROUND,
            collect: 0,
            params,
            join: 0,
            decoder: Utf8Decoder::default(),
            osc_state: OscState::Start,
            osc_id: -1.0,
            osc8: None,
        }))
    }

    fn buf(&mut self) -> &mut Buffer {
        if self.alt_active {
            &mut self.alt
        } else {
            &mut self.normal
        }
    }

    fn buf_ref(&self) -> &Buffer {
        if self.alt_active {
            &self.alt
        } else {
            &self.normal
        }
    }

    /// `_eraseAttrData()`'s background (its foreground is always 0).
    fn erase_bg(&self) -> u32 {
        self.cur.bg & 0x03FF_FFFF
    }

    /// `getNullCell(_eraseAttrData())`.
    fn erase_cell(&self) -> Cell {
        Cell::null(0, self.erase_bg())
    }

    /// Every line of `buffer.active`, `translateToString(false)` in UTF-16;
    /// `None` when one of them never ends.
    pub fn lines(&self) -> Option<Vec<Vec<u16>>> {
        let b = self.buf_ref();
        let mut out = Vec::new();
        let mut i = 0.0;
        while i < b.lines.len {
            out.push(match b.lines.get(i) {
                Some(l) => l.borrow().translate()?,
                None => Vec::new(),
            });
            i += 1.0;
        }
        Some(out)
    }

    /// `term.write(data)` as `InputHandler.parse` takes a Uint8Array: in
    /// chunks of 131072 bytes, each decoded and parsed in turn.
    pub fn write(&mut self, data: &[u8]) -> Result<(), Abort> {
        let mut codes = Vec::new();
        for chunk in data.chunks(MAX_PARSEBUFFER_LENGTH) {
            self.decoder.decode(chunk, &mut codes);
            self.parse(&codes)?;
        }
        match noted() {
            Some(a) => Err(a),
            None => Ok(()),
        }
    }

    fn reset_params(&mut self) {
        self.params.reset();
        self.params.add_param(0);
        self.collect = 0;
    }

    /// `EscapeSequenceParser.parse`.
    fn parse(&mut self, data: &[u32]) -> Result<(), Abort> {
        let table = transitions();
        let length = data.len();
        let mut i = 0usize;
        while i < length {
            if let Some(a) = noted() {
                return Err(a);
            }
            let mut code = data[i];
            let index = ((self.state as usize) << 8) | (if code < 0xa0 { code } else { NON_ASCII_PRINTABLE }) as usize;
            let mut transition = table[index];
            match transition >> 4 {
                PRINT => {
                    let mut j = i + 1;
                    loop {
                        if j >= length || {
                            code = data[j];
                            code < 0x20 || (code > 0x7e && code < NON_ASCII_PRINTABLE)
                        } {
                            self.print(i, j, |p| data[p])?;
                            i = j - 1;
                            break;
                        }
                        j += 1;
                    }
                }
                EXECUTE => {
                    self.execute(code)?;
                    self.join = 0;
                }
                IGNORE | ERROR => {}
                CSI_DISPATCH => {
                    let ident = self.collect.wrapping_shl(8) | code as i32;
                    self.csi(ident)?;
                    self.join = 0;
                }
                PARAM => {
                    loop {
                        match code {
                            0x3b => self.params.add_param(0),
                            0x3a => self.params.add_sub_param(-1),
                            _ => self.params.add_digit(code as i32 - 48),
                        }
                        i += 1;
                        if !(i < length && {
                            code = data[i];
                            code > 0x2f && code < 0x3c
                        }) {
                            break;
                        }
                    }
                    i -= 1;
                }
                COLLECT => {
                    self.collect = self.collect.wrapping_shl(8) | code as i32;
                }
                ESC_DISPATCH => {
                    let ident = self.collect.wrapping_shl(8) | code as i32;
                    self.esc(ident)?;
                    self.join = 0;
                }
                CLEAR => self.reset_params(),
                DCS_HOOK => {}
                DCS_PUT => {
                    let mut j = i + 1;
                    loop {
                        if j >= length || {
                            code = data[j];
                            code == 0x18 || code == 0x1a || code == 0x1b || (code > 0x7f && code < NON_ASCII_PRINTABLE)
                        } {
                            i = j - 1;
                            break;
                        }
                        j += 1;
                    }
                }
                OSC_START => self.osc_start(),
                OSC_PUT => {
                    let mut j = i + 1;
                    loop {
                        if j >= length || {
                            code = data[j];
                            code < 0x20 || (code > 0x7f && code < NON_ASCII_PRINTABLE)
                        } {
                            self.osc_put(&data[i..j]);
                            i = j - 1;
                            break;
                        }
                        j += 1;
                    }
                }
                DCS_UNHOOK | OSC_END => {
                    if transition >> 4 == OSC_END {
                        self.osc_end(code != 0x18 && code != 0x1a);
                    }
                    if code == 0x1b {
                        transition |= ESCAPE;
                    }
                    self.reset_params();
                    self.join = 0;
                }
                _ => {}
            }
            self.state = transition & 15;
            i += 1;
        }
        Ok(())
    }

    // ── OSC: what OSC 8 does to the attributes ──────────────────────────

    /// `OscParser.reset()` (an active handler's `end(false)` does nothing).
    fn osc_reset(&mut self) {
        self.osc8 = None;
        self.osc_id = -1.0;
        self.osc_state = OscState::Start;
    }

    fn osc_start(&mut self) {
        self.osc_reset();
        self.osc_state = OscState::Id;
    }

    /// `_start()`: the handlers of the id, of which only OSC 8's matters.
    fn osc_activate(&mut self) {
        self.osc8 = if self.osc_id == 8.0 { Some(Osc8::new()) } else { None };
    }

    fn osc_put(&mut self, data: &[u32]) {
        if self.osc_state == OscState::Abort {
            return;
        }
        let mut start = 0;
        if self.osc_state == OscState::Id {
            while start < data.len() {
                let code = data[start];
                start += 1;
                if code == 0x3b {
                    self.osc_state = OscState::Payload;
                    self.osc_activate();
                    break;
                }
                if !(0x30..=0x39).contains(&code) {
                    self.osc_state = OscState::Abort;
                    return;
                }
                if self.osc_id == -1.0 {
                    self.osc_id = 0.0;
                }
                self.osc_id = self.osc_id * 10.0 + code as f64 - 48.0;
            }
        }
        if self.osc_state == OscState::Payload && start < data.len() {
            if let Some(h) = self.osc8.as_mut() {
                if h.hit_limit {
                    return;
                }
                for &c in &data[start..] {
                    h.units += if c > 0xFFFF { 2 } else { 1 };
                    if h.semicolon {
                        h.uri = true;
                    } else if c == 0x3b {
                        h.semicolon = true;
                    } else if !char::from_u32(c).is_some_and(crate::js::is_space) {
                        h.id_blank = false;
                    }
                }
                if h.units > OSC_PAYLOAD_LIMIT {
                    *h = Osc8 { hit_limit: true, ..Osc8::new() };
                }
            }
        }
    }

    fn osc_end(&mut self, success: bool) {
        if self.osc_state == OscState::Start {
            return;
        }
        if self.osc_state != OscState::Abort {
            if self.osc_state == OscState::Id {
                self.osc_activate();
            }
            if let Some(h) = self.osc8.take() {
                if success && !h.hit_limit {
                    self.set_hyperlink(&h);
                }
            }
        }
        self.osc_reset();
    }

    /// `setHyperlink(data)`.
    fn set_hyperlink(&mut self, h: &Osc8) {
        if !h.semicolon {
            return;
        }
        if h.uri {
            self.cur.url = true;
            self.cur.update_extended();
        } else if h.id_blank {
            self.cur.url = false;
            self.cur.update_extended();
        }
    }

    fn execute(&mut self, code: u32) -> Result<(), Abort> {
        match code {
            0x0a..=0x0c => self.line_feed()?,
            0x0d => self.buf().x = 0.0,
            0x08 => self.backspace()?,
            0x09 => self.tab(),
            0x0e => self.set_glevel(1),
            0x0f => self.set_glevel(0),
            0x84 => self.index()?,
            0x85 => {
                self.buf().x = 0.0;
                self.index()?;
            }
            0x88 => self.tab_set(),
            _ => {} // BEL and the rest write nothing
        }
        Ok(())
    }

    fn csi(&mut self, ident: i32) -> Result<(), Abort> {
        let p0 = self.params.p(0);
        let p0_or_1 = if p0 == 0.0 { 1.0 } else { p0 };
        match ident {
            0x40 => self.insert_chars(p0_or_1),
            0x2040 => self.scroll_columns(p0_or_1, false, false)?,
            0x41 => self.cursor_up(p0_or_1),
            0x2041 => self.scroll_columns(p0_or_1, true, false)?,
            0x42 => self.cursor_down(p0_or_1),
            0x43 | 0x61 => self.move_cursor(p0_or_1, 0.0),
            0x44 => self.move_cursor(-p0_or_1, 0.0),
            0x45 => {
                self.cursor_down(p0_or_1);
                self.buf().x = 0.0;
            }
            0x46 => {
                self.cursor_up(p0_or_1);
                self.buf().x = 0.0;
            }
            0x47 | 0x60 => {
                let y = self.buf_ref().y;
                self.set_cursor(p0_or_1 - 1.0, y);
            }
            0x48 | 0x66 => {
                let col = if self.params.length >= 2 {
                    let p1 = self.params.p(1);
                    (if p1 == 0.0 { 1.0 } else { p1 }) - 1.0
                } else {
                    0.0
                };
                self.set_cursor(col, p0_or_1 - 1.0);
            }
            0x49 => self.cursor_forward_tab(p0_or_1),
            0x4a => self.erase_in_display(p0, false)?,
            0x3f4a => self.erase_in_display(p0, true)?,
            0x4b => self.erase_in_line(p0, false)?,
            0x3f4b => self.erase_in_line(p0, true)?,
            0x4c => self.insert_lines(p0_or_1),
            0x4d => self.delete_lines(p0_or_1),
            0x50 => self.delete_chars(p0_or_1),
            0x53 => self.scroll_up(p0_or_1),
            0x54 => self.scroll_down(p0_or_1),
            0x58 => self.erase_chars(p0_or_1),
            0x5a => self.cursor_backward_tab(p0_or_1),
            0x62 => self.repeat_preceding_character(p0_or_1)?,
            0x64 => {
                let x = self.buf_ref().x;
                self.set_cursor(x, p0_or_1 - 1.0);
            }
            0x65 => self.move_cursor(0.0, p0_or_1),
            0x67 => {
                if p0 == 0.0 {
                    let b = self.buf();
                    let x = b.x;
                    b.tabs.remove(x);
                } else if p0 == 3.0 {
                    self.buf().tabs.clear();
                }
            }
            0x68 | 0x6c => {
                let on = ident == 0x68;
                for i in 0..self.params.length {
                    match self.params.params[i] {
                        4 => self.insert_mode = on,
                        20 => self.convert_eol = on,
                        _ => {}
                    }
                }
            }
            0x3f68 => self.set_mode_private(),
            0x3f6c => self.reset_mode_private(),
            0x6d => self.char_attributes(),
            0x2170 => self.soft_reset(),
            0x72 => self.set_scroll_region(p0_or_1),
            0x73 => self.save_cursor(),
            0x75 => self.restore_cursor(),
            0x277d => self.scroll_columns(p0_or_1, true, true)?,
            0x277e => self.scroll_columns(p0_or_1, false, true)?,
            0x2271 => {
                if p0 == 1.0 {
                    self.cur.bg |= PROTECTED;
                }
                if p0 == 2.0 || p0 == 0.0 {
                    self.cur.bg &= !PROTECTED;
                }
            }
            // c, >c, n, ?n, $p, ?$p (replies), SP q (cursor style), t
            // (window options, none allowed), and every other final.
            _ => {}
        }
        Ok(())
    }

    fn esc(&mut self, ident: i32) -> Result<(), Abort> {
        match ident {
            0x37 => self.save_cursor(),
            0x38 => self.restore_cursor(),
            0x44 => self.index()?,
            0x45 => {
                self.buf().x = 0.0;
                self.index()?;
            }
            0x48 => self.tab_set(),
            0x4d => self.reverse_index()?,
            0x63 => self.full_reset(),
            0x6e | 0x7d => self.set_glevel(2),
            0x6f | 0x7c => self.set_glevel(3),
            0x7e => self.set_glevel(1),
            0x2540 | 0x2547 => self.select_default_charset(),
            0x2338 => self.screen_alignment_pattern(),
            _ => {
                let inter = (ident >> 8) as u32;
                let flag = (ident & 0xff) as u8;
                if ident >> 16 == 0 && inter < 0x100 && b"()*+-./".contains(&(inter as u8)) && CHARSET_FLAGS.contains(&flag) {
                    self.select_charset(inter as u8, flag);
                }
                // `=` `>` (keypad modes), ST, and the rest write nothing.
            }
        }
        Ok(())
    }

    // ── charsets ────────────────────────────────────────────────────────

    fn set_glevel(&mut self, g: usize) {
        self.glevel = g;
        self.charset = self.charsets[g];
    }

    fn set_gcharset(&mut self, g: usize, cs: Option<Charset>) {
        self.charsets[g] = cs;
        if self.glevel == g {
            self.charset = cs;
        }
    }

    fn select_default_charset(&mut self) {
        self.set_glevel(0);
        self.set_gcharset(0, None);
    }

    fn select_charset(&mut self, collect: u8, flag: u8) {
        if collect == b'/' {
            return;
        }
        let g = match collect {
            b'(' => 0,
            b')' | b'-' => 1,
            b'*' | b'.' => 2,
            _ => 3,
        };
        self.set_gcharset(g, charset_of(flag));
    }

    // ── the cursor ──────────────────────────────────────────────────────

    fn restrict_cursor(&mut self, max_col: f64) {
        let rows = self.rows;
        let origin = self.origin;
        let b = self.buf();
        b.x = js_min(max_col, js_max(0.0, b.x));
        b.y = if origin { js_min(b.scroll_bottom, js_max(b.scroll_top, b.y)) } else { js_min(rows - 1.0, js_max(0.0, b.y)) };
    }

    fn set_cursor(&mut self, x: f64, y: f64) {
        let origin = self.origin;
        let b = self.buf();
        b.x = x;
        b.y = if origin { b.scroll_top + y } else { y };
        let c = self.cols;
        self.restrict_cursor(c - 1.0);
    }

    fn move_cursor(&mut self, x: f64, y: f64) {
        let c = self.cols;
        self.restrict_cursor(c - 1.0);
        let (bx, by) = (self.buf_ref().x, self.buf_ref().y);
        self.set_cursor(bx + x, by + y);
    }

    fn cursor_up(&mut self, n: f64) {
        let b = self.buf_ref();
        let diff_to_top = b.y - b.scroll_top;
        if diff_to_top >= 0.0 {
            self.move_cursor(0.0, -js_min(diff_to_top, n));
        } else {
            self.move_cursor(0.0, -n);
        }
    }

    fn cursor_down(&mut self, n: f64) {
        let b = self.buf_ref();
        let diff_to_bottom = b.scroll_bottom - b.y;
        if diff_to_bottom >= 0.0 {
            self.move_cursor(0.0, js_min(diff_to_bottom, n));
        } else {
            self.move_cursor(0.0, n);
        }
    }

    fn tab(&mut self) {
        let cols = self.cols;
        let b = self.buf();
        if b.x >= cols {
            return;
        }
        b.x = b.next_stop();
    }

    fn tab_set(&mut self) {
        let b = self.buf();
        let x = b.x;
        b.tabs.insert(x);
    }

    /// CHT: once a stop is where the cursor is, every further one is too.
    fn cursor_forward_tab(&mut self, mut n: f64) {
        let cols = self.cols;
        let b = self.buf();
        if b.x >= cols {
            return;
        }
        while n != 0.0 {
            n -= 1.0;
            let x = b.next_stop();
            if x == b.x {
                break;
            }
            b.x = x;
        }
    }

    /// CBT, as CHT.
    fn cursor_backward_tab(&mut self, mut n: f64) {
        let cols = self.cols;
        let b = self.buf();
        if b.x >= cols {
            return;
        }
        while n != 0.0 {
            n -= 1.0;
            let x = b.prev_stop();
            if x == b.x {
                break;
            }
            b.x = x;
        }
    }

    fn save_cursor(&mut self) {
        let (cur, charset) = (self.cur, self.charset);
        let b = self.buf();
        b.saved_x = b.x;
        b.saved_y = b.ybase + b.y;
        b.saved_fg = cur.fg;
        b.saved_bg = cur.bg;
        b.saved_charset = charset;
    }

    fn restore_cursor(&mut self) {
        let b = self.buf();
        b.x = if b.saved_x == 0.0 || b.saved_x.is_nan() { 0.0 } else { b.saved_x };
        b.y = js_max(b.saved_y - b.ybase, 0.0);
        let (fg, bg, saved_charset) = (b.saved_fg, b.saved_bg, b.saved_charset);
        self.cur.fg = fg;
        self.cur.bg = bg;
        self.charset = None;
        if saved_charset.is_some() {
            self.charset = saved_charset;
        }
        let c = self.cols;
        self.restrict_cursor(c - 1.0);
    }

    // ── line feeds and scrolling ────────────────────────────────────────

    fn line_feed(&mut self) -> Result<(), Abort> {
        let (cols, rows, convert, erase_bg) = (self.cols, self.rows, self.convert_eol, self.erase_bg());
        let b = self.buf();
        if convert {
            b.x = 0.0;
        }
        b.y += 1.0;
        if b.y == b.scroll_bottom + 1.0 {
            b.y -= 1.0;
            b.scroll(erase_bg, false)?;
        } else if b.y >= rows {
            b.y = rows - 1.0;
        } else {
            b.cursor_line()?.borrow_mut().wrapped = false;
        }
        if b.x >= cols {
            b.x -= 1.0;
        }
        Ok(())
    }

    fn index(&mut self) -> Result<(), Abort> {
        let c = self.cols;
        self.restrict_cursor(c - 1.0);
        let (rows, erase_bg) = (self.rows, self.erase_bg());
        let b = self.buf();
        b.y += 1.0;
        if b.y == b.scroll_bottom + 1.0 {
            b.y -= 1.0;
            b.scroll(erase_bg, false)?;
        } else if b.y >= rows {
            b.y = rows - 1.0;
        }
        self.restrict_cursor(c - 1.0);
        Ok(())
    }

    fn reverse_index(&mut self) -> Result<(), Abort> {
        let c = self.cols;
        self.restrict_cursor(c - 1.0);
        let erase_bg = self.erase_bg();
        let b = self.buf();
        if b.y == b.scroll_top {
            let height = b.scroll_bottom - b.scroll_top;
            b.lines.shift_elements(b.ybase + b.y, height, 1.0)?;
            let line = b.blank(0, erase_bg, false);
            let at = b.ybase + b.y;
            b.lines.set(at, Some(line));
        } else {
            b.y -= 1.0;
            self.restrict_cursor(c - 1.0);
        }
        Ok(())
    }

    fn backspace(&mut self) -> Result<(), Abort> {
        let cols = self.cols;
        if !self.reverse_wraparound {
            self.restrict_cursor(cols - 1.0);
            let b = self.buf();
            if b.x > 0.0 {
                b.x -= 1.0;
            }
            return Ok(());
        }
        self.restrict_cursor(cols);
        let b = self.buf();
        if b.x > 0.0 {
            b.x -= 1.0;
        } else if b.x == 0.0 && b.y > b.scroll_top && b.y <= b.scroll_bottom && b.lines.get(b.ybase + b.y).is_some_and(|l| l.borrow().wrapped) {
            b.cursor_line()?.borrow_mut().wrapped = false;
            b.y -= 1.0;
            b.x = cols - 1.0;
            let line = b.cursor_line()?;
            let l = line.borrow();
            if l.has_width(b.x) != 0 && l.has_content(b.x) == 0 {
                b.x -= 1.0;
            }
        }
        self.restrict_cursor(cols - 1.0);
        Ok(())
    }

    // ── erasing ─────────────────────────────────────────────────────────

    fn erase_in_buffer_line(&mut self, y: f64, start: f64, end: f64, clear_wrap: bool, respect_protect: bool) -> Result<(), Abort> {
        let fill = self.erase_cell();
        let b = self.buf();
        let line = b.lines.get(b.ybase + y).ok_or_else(crash)?;
        let mut l = line.borrow_mut();
        l.replace_cells(start, end, &fill, respect_protect);
        if clear_wrap {
            l.wrapped = false;
        }
        Ok(())
    }

    fn reset_buffer_line(&mut self, y: f64, respect_protect: bool) {
        let fill = self.erase_cell();
        let b = self.buf();
        if let Some(line) = b.lines.get(b.ybase + y) {
            let mut l = line.borrow_mut();
            l.fill(&fill, respect_protect);
            l.wrapped = false;
        }
    }

    fn erase_in_display(&mut self, p: f64, respect_protect: bool) -> Result<(), Abort> {
        let (cols, rows) = (self.cols, self.rows);
        self.restrict_cursor(cols);
        let (x, y) = (self.buf_ref().x, self.buf_ref().y);
        if p == 0.0 {
            let mut j = y;
            self.erase_in_buffer_line(j, x, cols, x == 0.0, respect_protect)?;
            j += 1.0;
            while j < rows {
                self.reset_buffer_line(j, respect_protect);
                j += 1.0;
            }
        } else if p == 1.0 {
            let mut j = y;
            self.erase_in_buffer_line(j, 0.0, x + 1.0, true, respect_protect)?;
            if x + 1.0 >= cols {
                // `lines.get(j + 1)`, without ybase.
                let b = self.buf();
                b.lines.get(j + 1.0).ok_or_else(crash)?.borrow_mut().wrapped = false;
            }
            while j != 0.0 {
                j -= 1.0;
                self.reset_buffer_line(j, respect_protect);
            }
        } else if p == 2.0 {
            let mut j = rows;
            while j != 0.0 {
                j -= 1.0;
                self.reset_buffer_line(j, respect_protect);
            }
        } else if p == 3.0 {
            let b = self.buf();
            let size = b.lines.len - rows;
            if size > 0.0 {
                b.lines.trim_start(size);
                b.ybase = js_max(b.ybase - size, 0.0);
            }
        }
        Ok(())
    }

    fn erase_in_line(&mut self, p: f64, respect_protect: bool) -> Result<(), Abort> {
        let cols = self.cols;
        self.restrict_cursor(cols);
        let (x, y) = (self.buf_ref().x, self.buf_ref().y);
        if p == 0.0 {
            self.erase_in_buffer_line(y, x, cols, x == 0.0, respect_protect)?;
        } else if p == 1.0 {
            self.erase_in_buffer_line(y, 0.0, x + 1.0, false, respect_protect)?;
        } else if p == 2.0 {
            self.erase_in_buffer_line(y, 0.0, cols, true, respect_protect)?;
        }
        Ok(())
    }

    fn erase_chars(&mut self, n: f64) {
        let c = self.cols;
        self.restrict_cursor(c - 1.0);
        let fill = self.erase_cell();
        let b = self.buf();
        if let Some(line) = b.lines.get(b.ybase + b.y) {
            line.borrow_mut().replace_cells(b.x, b.x + n, &fill, false);
        }
    }

    fn insert_chars(&mut self, n: f64) {
        let c = self.cols;
        self.restrict_cursor(c - 1.0);
        let fill = self.erase_cell();
        let b = self.buf();
        if let Some(line) = b.lines.get(b.ybase + b.y) {
            line.borrow_mut().insert_cells(b.x, n, &fill);
        }
    }

    fn delete_chars(&mut self, n: f64) {
        let c = self.cols;
        self.restrict_cursor(c - 1.0);
        let fill = self.erase_cell();
        let b = self.buf();
        if let Some(line) = b.lines.get(b.ybase + b.y) {
            line.borrow_mut().delete_cells(b.x, n, &fill);
        }
    }

    /// IL. After as many lines as the region has from the cursor down,
    /// every further one deletes a blank line and inserts another: stopped
    /// there.
    fn insert_lines(&mut self, n: f64) {
        let (cols, rows) = (self.cols, self.rows);
        self.restrict_cursor(cols - 1.0);
        let erase_bg = self.erase_bg();
        let b = self.buf();
        if b.y > b.scroll_bottom || b.y < b.scroll_top {
            return;
        }
        let row = b.ybase + b.y;
        let offset = rows - 1.0 - b.scroll_bottom;
        let bottom_absolute = rows - 1.0 + b.ybase - offset + 1.0;
        let mut param = js_min(n, b.scroll_bottom - b.y + 2.0);
        while param != 0.0 {
            param -= 1.0;
            b.lines.splice(bottom_absolute - 1.0, 1.0, vec![]);
            let line = b.blank(0, erase_bg, false);
            b.lines.splice(row, 0.0, vec![line]);
        }
        b.x = 0.0;
    }

    /// DL, stopped as IL is.
    fn delete_lines(&mut self, n: f64) {
        let (cols, rows) = (self.cols, self.rows);
        self.restrict_cursor(cols - 1.0);
        let erase_bg = self.erase_bg();
        let b = self.buf();
        if b.y > b.scroll_bottom || b.y < b.scroll_top {
            return;
        }
        let row = b.ybase + b.y;
        let j = rows - 1.0 + b.ybase - (rows - 1.0 - b.scroll_bottom);
        let mut param = js_min(n, b.scroll_bottom - b.y + 2.0);
        while param != 0.0 {
            param -= 1.0;
            b.lines.splice(row, 1.0, vec![]);
            let line = b.blank(0, erase_bg, false);
            b.lines.splice(j, 0.0, vec![line]);
        }
        b.x = 0.0;
    }

    /// SU, stopped once the region is all new blank lines.
    fn scroll_up(&mut self, n: f64) {
        let erase_bg = self.erase_bg();
        let b = self.buf();
        let mut param = js_min(n, b.scroll_bottom - b.scroll_top + 2.0);
        while param != 0.0 {
            param -= 1.0;
            b.lines.splice(b.ybase + b.scroll_top, 1.0, vec![]);
            let line = b.blank(0, erase_bg, false);
            b.lines.splice(b.ybase + b.scroll_bottom, 0.0, vec![line]);
        }
    }

    /// SD, as SU (its blank lines are DEFAULT_ATTR_DATA's).
    fn scroll_down(&mut self, n: f64) {
        let b = self.buf();
        let mut param = js_min(n, b.scroll_bottom - b.scroll_top + 2.0);
        while param != 0.0 {
            param -= 1.0;
            b.lines.splice(b.ybase + b.scroll_bottom, 1.0, vec![]);
            let line = b.blank(0, 0, false);
            b.lines.splice(b.ybase + b.scroll_top, 0.0, vec![line]);
        }
    }

    /// SL (`insert` false, `at_cursor` false), SR, DECIC (true, true),
    /// DECDC (false, true).
    fn scroll_columns(&mut self, n: f64, insert: bool, at_cursor: bool) -> Result<(), Abort> {
        let fill = self.erase_cell();
        let b = self.buf();
        if b.y > b.scroll_bottom || b.y < b.scroll_top {
            return Ok(());
        }
        let at = if at_cursor { b.x } else { 0.0 };
        let mut y = b.scroll_top;
        while y <= b.scroll_bottom {
            let line = b.lines.get(b.ybase + y).ok_or_else(crash)?;
            let mut l = line.borrow_mut();
            if insert {
                l.insert_cells(at, n, &fill);
            } else {
                l.delete_cells(at, n, &fill);
            }
            l.wrapped = false;
            y += 1.0;
        }
        Ok(())
    }

    // ── modes ───────────────────────────────────────────────────────────

    fn set_mode_private(&mut self) {
        for i in 0..self.params.length {
            match self.params.params[i] {
                2 => {
                    for g in 0..4 {
                        self.set_gcharset(g, None);
                    }
                }
                6 => {
                    self.origin = true;
                    self.set_cursor(0.0, 0.0);
                }
                7 => self.wraparound = true,
                45 => self.reverse_wraparound = true,
                1048 => self.save_cursor(),
                1049 => {
                    self.save_cursor();
                    self.activate_alt();
                }
                47 | 1047 => self.activate_alt(),
                _ => {}
            }
        }
    }

    fn reset_mode_private(&mut self) {
        for i in 0..self.params.length {
            let p = self.params.params[i];
            match p {
                6 => {
                    self.origin = false;
                    self.set_cursor(0.0, 0.0);
                }
                7 => self.wraparound = false,
                45 => self.reverse_wraparound = false,
                1048 => self.restore_cursor(),
                1049 | 47 | 1047 => {
                    self.activate_normal();
                    if p == 1049 {
                        self.restore_cursor();
                    }
                }
                _ => {}
            }
        }
    }

    fn activate_alt(&mut self) {
        if self.alt_active {
            return;
        }
        let erase_bg = self.erase_bg();
        self.alt.fill_viewport_rows(0, erase_bg);
        self.alt.x = self.normal.x;
        self.alt.y = self.normal.y;
        self.alt_active = true;
    }

    fn activate_normal(&mut self) {
        if !self.alt_active {
            return;
        }
        self.normal.x = self.alt.x;
        self.normal.y = self.alt.y;
        self.alt.clear();
        self.alt_active = false;
    }

    /// `_processSGR0`.
    fn sgr0(&mut self) {
        self.cur.fg = 0;
        self.cur.bg = 0;
        self.cur.underline_style = 0;
        self.cur.update_extended();
    }

    /// `_processUnderline(style)`.
    fn underline(&mut self, mut style: i32) {
        if style == -1 || style > 5 {
            style = 1;
        }
        self.cur.underline_style = ((style as u32) << 26 & 0x1C00_0000) >> 26;
        self.cur.fg |= FG_UNDERLINE;
        if style == 0 {
            self.cur.fg &= !FG_UNDERLINE;
        }
        self.cur.update_extended();
    }

    /// SGR (`charAttributes`).
    fn char_attributes(&mut self) {
        if self.params.length == 1 && self.params.params[0] == 0 {
            self.sgr0();
            return;
        }
        let l = self.params.length;
        let mut i = 0;
        while i < l {
            let p = self.params.params[i];
            let a = &mut self.cur;
            match p {
                30..=37 => a.fg = (a.fg & !(CM_MASK | PCOLOR_MASK)) | CM_P16 | (p - 30) as u32,
                40..=47 => a.bg = (a.bg & !(CM_MASK | PCOLOR_MASK)) | CM_P16 | (p - 40) as u32,
                90..=97 => a.fg = (a.fg & !(CM_MASK | PCOLOR_MASK)) | CM_P16 | (p - 90) as u32 | 8,
                100..=107 => a.bg = (a.bg & !(CM_MASK | PCOLOR_MASK)) | CM_P16 | (p - 100) as u32 | 8,
                0 => self.sgr0(),
                1 => a.fg |= FG_BOLD,
                3 => a.bg |= BG_ITALIC,
                4 => {
                    a.fg |= FG_UNDERLINE;
                    let style = match self.params.get_sub_params(i) {
                        Some(sub) if self.params.has_sub_params(i) => sub[0],
                        _ => 1,
                    };
                    self.underline(style);
                }
                5 => a.fg |= FG_BLINK,
                7 => a.fg |= FG_INVERSE,
                8 => a.fg |= FG_INVISIBLE,
                9 => a.fg |= FG_STRIKETHROUGH,
                2 => a.bg |= BG_DIM,
                21 => self.underline(2),
                22 => {
                    a.fg &= !FG_BOLD;
                    a.bg &= !BG_DIM;
                }
                23 => a.bg &= !BG_ITALIC,
                24 => {
                    a.fg &= !FG_UNDERLINE;
                    self.underline(0);
                }
                25 => a.fg &= !FG_BLINK,
                27 => a.fg &= !FG_INVERSE,
                28 => a.fg &= !FG_INVISIBLE,
                29 => a.fg &= !FG_STRIKETHROUGH,
                39 => a.fg &= !(CM_MASK | RGB_MASK),
                49 => a.bg &= !(CM_MASK | RGB_MASK),
                38 | 48 | 58 => {
                    let (advance, accu) = extract_color(&self.params, i);
                    let a = &mut self.cur;
                    match accu[0] {
                        38 => a.fg = update_color(a.fg, accu[1], accu[3], accu[4], accu[5]),
                        48 => a.bg = update_color(a.bg, accu[1], accu[3], accu[4], accu[5]),
                        _ => {} // the underline colour: no flag of its own
                    }
                    i += advance;
                }
                53 => a.bg |= BG_OVERLINE,
                55 => a.bg &= !BG_OVERLINE,
                59 => a.update_extended(),
                _ => {}
            }
            i += 1;
        }
    }

    fn soft_reset(&mut self) {
        let rows = self.rows;
        {
            let b = self.buf();
            b.scroll_top = 0.0;
            b.scroll_bottom = rows - 1.0;
        }
        self.cur = Attr::default();
        self.insert_mode = false;
        self.wraparound = true;
        self.origin = false;
        self.reverse_wraparound = false;
        self.charset = None;
        self.charsets = [None; 4];
        self.glevel = 0;
        let b = self.buf();
        b.saved_x = 0.0;
        b.saved_y = b.ybase;
        b.saved_fg = 0;
        b.saved_bg = 0;
        b.saved_charset = None;
    }

    fn set_scroll_region(&mut self, top: f64) {
        let rows = self.rows;
        let mut bottom;
        if self.params.length < 2 || {
            bottom = self.params.p(1);
            bottom > rows || bottom == 0.0
        } {
            bottom = rows;
        }
        if bottom > top {
            let b = self.buf();
            b.scroll_top = top - 1.0;
            b.scroll_bottom = bottom - 1.0;
            self.set_cursor(0.0, 0.0);
        }
    }

    /// RIS: the parser's reset and Terminal.reset (new buffers; the options,
    /// LNM's convertEol among them, stay).
    fn full_reset(&mut self) {
        self.state = GROUND;
        self.reset_params();
        self.join = 0;
        self.osc_reset();
        self.cur = Attr::default();
        self.normal.lines = Ring::new(1.0);
        self.alt.lines = Ring::new(1.0);
        let mut normal = Buffer::new(true, self.cols, self.rows, self.scrollback, self.ta);
        normal.fill_viewport_rows(0, 0);
        self.normal = normal;
        self.alt = Buffer::new(false, self.cols, self.rows, self.scrollback, self.ta);
        self.alt_active = false;
        self.charset = None;
        self.charsets = [None; 4];
        self.glevel = 0;
        self.insert_mode = false;
        self.wraparound = true;
        self.origin = false;
        self.reverse_wraparound = false;
    }

    /// DECALN.
    fn screen_alignment_pattern(&mut self) {
        let cell = Cell { content: Some((1 << WIDTH_SHIFT) | 'E' as u32), fg: Some(self.cur.fg), bg: Some(self.cur.bg), combined: None };
        self.set_cursor(0.0, 0.0);
        let rows = self.rows;
        let b = self.buf();
        let mut y_offset = 0.0;
        while y_offset < rows {
            if let Some(line) = b.lines.get(b.ybase + b.y + y_offset) {
                let mut l = line.borrow_mut();
                l.fill(&cell, false);
                l.wrapped = false;
            }
            y_offset += 1.0;
        }
        self.set_cursor(0.0, 0.0);
    }

    /// REP: the cell before the cursor, printed again `n` times, as one
    /// `print` of a `Uint32Array(text.length * n)`.
    fn repeat_preceding_character(&mut self, n: f64) -> Result<(), Abort> {
        let join = self.join;
        if join == 0 {
            return Ok(());
        }
        let ch_width = ((join >> 1) & 3) as f64;
        let b = self.buf_ref();
        let x = b.x - ch_width;
        let row = b.cursor_line()?;
        let text = row.borrow().get_string(x).ok_or_else(crash)?;
        if text.len() as f64 * n > 1073741824.0 {
            return Err(Abort::Crash("RangeError: Out of memory"));
        }
        // `text.codePointAt(i)`, stepping over what it read.
        let mut codes = Vec::new();
        let mut i = 0;
        while i < text.len() {
            let u = text[i] as u32;
            let ch = match text.get(i + 1) {
                Some(&lo) if (0xD800..0xDC00).contains(&u) && (0xDC00..0xE000).contains(&lo) => 0x10000 + ((u - 0xD800) << 10) + (lo as u32 - 0xDC00),
                _ => u,
            };
            codes.push(ch);
            i += if ch > 0xffff { 2 } else { 1 };
        }
        let total = codes.len() as f64 * n;
        if total > REP_LIMIT {
            return Err(Abort::Unsupported("REP of more characters than REP_LIMIT"));
        }
        let m = codes.len();
        if m == 0 {
            return Ok(());
        }
        self.print(0, total as usize, |p| codes[p % m])
    }

    // ── printing ────────────────────────────────────────────────────────

    /// `print(data, start, end)`.
    fn print<F: Fn(usize) -> u32>(&mut self, start: usize, end: usize, data: F) -> Result<(), Abort> {
        if end <= start {
            return Ok(());
        }
        let (cols, rows) = (self.cols, self.rows);
        let wraparound = self.wraparound;
        let insert_mode = self.insert_mode;
        let (fg, bg) = (self.cur.fg, self.cur.bg);
        let charset = self.charset;
        let mut row = self.buf_ref().cursor_line()?;
        {
            let x = self.buf_ref().x;
            if x != 0.0 && row.borrow().get_width(x - 1.0) == 2 {
                row.borrow_mut().set_cp(x - 1.0, 0, 1, fg, bg);
            }
        }
        let mut join = self.join;
        let mut pos = start;
        while pos < end {
            let mut code = data(pos);
            pos += 1;
            if code < 127 {
                if let Some(cs) = charset {
                    if let Some(ch) = charset_map(cs, code) {
                        code = ch;
                    }
                }
            }
            let info = char_properties(code, join);
            let mut ch_width = (info >> 1) & 3;
            let should_join = info & 1 != 0;
            let old_width = if should_join { (join >> 1) & 3 } else { 0 };
            join = info;
            let (chw, oldw) = (ch_width as f64, old_width as f64);

            let erase_bg = bg & 0x03FF_FFFF;
            let b = self.buf();
            if b.x + chw - oldw > cols {
                if wraparound {
                    let old_row = row.clone();
                    let mut old_col = b.x - oldw;
                    b.x = oldw;
                    b.y += 1.0;
                    if b.y == b.scroll_bottom + 1.0 {
                        b.y -= 1.0;
                        b.scroll(erase_bg, true)?;
                    } else {
                        if b.y >= rows {
                            b.y = rows - 1.0;
                        }
                        b.cursor_line()?.borrow_mut().wrapped = true;
                    }
                    row = b.cursor_line()?;
                    if old_width > 0 {
                        if Rc::ptr_eq(&row, &old_row) {
                            let copy = old_row.borrow().duplicate();
                            row.borrow_mut().copy_cells_from(&copy, true, old_col, 0.0, oldw);
                        } else {
                            row.borrow_mut().copy_cells_from(&old_row.borrow(), false, old_col, 0.0, oldw);
                        }
                    }
                    let mut o = old_row.borrow_mut();
                    while old_col < cols {
                        o.set_cp(old_col, 0, 1, fg, bg);
                        old_col += 1.0;
                    }
                } else {
                    b.x = cols - 1.0;
                    if ch_width == 2 {
                        continue;
                    }
                }
            }

            let b = self.buf();
            if should_join && b.x != 0.0 {
                let mut r = row.borrow_mut();
                let offset = if r.get_width(b.x - 1.0) != 0 { 1.0 } else { 2.0 };
                r.add_cp(b.x - offset, code, ch_width);
                let mut delta = ch_width as i64 - old_width as i64;
                loop {
                    delta -= 1;
                    if delta < 0 {
                        break;
                    }
                    r.set_cp(b.x, 0, 0, fg, bg);
                    b.x += 1.0;
                }
                continue;
            }

            let mut r = row.borrow_mut();
            if insert_mode {
                r.insert_cells(b.x, chw - oldw, &Cell::null(fg, bg));
                if r.get_width(cols - 1.0) == 2 {
                    r.set_cp(cols - 1.0, 0, 1, fg, bg);
                }
            }
            r.set_cp(b.x, code, ch_width, fg, bg);
            b.x += 1.0;
            if ch_width > 0 {
                loop {
                    ch_width -= 1;
                    if ch_width == 0 {
                        break;
                    }
                    r.set_cp(b.x, 0, 0, fg, bg);
                    b.x += 1.0;
                }
            }
            drop(r);
            if noted().is_some() {
                break;
            }
        }
        self.join = join;
        let x = self.buf_ref().x;
        if x < cols {
            let r = row.borrow();
            if r.get_width(x) == 0 && r.has_content(x) == 0 {
                drop(r);
                row.borrow_mut().set_cp(x, 0, 1, fg, bg);
            }
        }
        match noted() {
            Some(a) => Err(a),
            None => Ok(()),
        }
    }
}

/// `_extractColor`: how many parameters after `pos` SGR 38, 48 or 58 takes,
/// and what it read of them (`accu`, which grows as the TypeScript's array
/// does).
fn extract_color(params: &Params, pos: usize) -> (usize, Vec<i32>) {
    let mut accu: Vec<i32> = vec![0, 0, -1, 0, 0, 0];
    let set = |accu: &mut Vec<i32>, k: usize, v: i32| {
        if k >= accu.len() {
            accu.resize(k + 1, 0);
        }
        accu[k] = v;
    };
    let mut c_space = 0usize;
    let mut advance = 0usize;
    loop {
        set(&mut accu, advance + c_space, params.params[pos + advance]);
        if params.has_sub_params(pos + advance) {
            let sub = params.get_sub_params(pos + advance).unwrap_or(&[]);
            let mut i = 0usize;
            loop {
                if accu[1] == 5 {
                    c_space = 1;
                }
                set(&mut accu, advance + i + 1 + c_space, sub.get(i).copied().unwrap_or(0));
                i += 1;
                if !(i < sub.len() && i + advance + 1 + c_space < accu.len()) {
                    break;
                }
            }
            break;
        }
        if (accu[1] == 5 && advance + c_space >= 2) || (accu[1] == 2 && advance + c_space >= 5) {
            break;
        }
        if accu[1] != 0 {
            c_space = 1;
        }
        advance += 1;
        if !(advance + pos < params.length && advance + c_space < accu.len()) {
            break;
        }
    }
    for v in accu.iter_mut().skip(2) {
        if *v == -1 {
            *v = 0;
        }
    }
    (advance, accu)
}

/// `_updateAttrColor(color, mode, c1, c2, c3)`.
fn update_color(mut color: u32, mode: i32, c1: i32, c2: i32, c3: i32) -> u32 {
    if mode == 2 {
        color |= CM_RGB;
        color &= !RGB_MASK;
        color |= ((c1 & 255) as u32) << 16 | ((c2 & 255) as u32) << 8 | (c3 & 255) as u32;
    } else if mode == 5 {
        color &= !(CM_MASK | PCOLOR_MASK);
        color |= CM_P256 | (c1 & 0xff) as u32;
    }
    color
}

impl Osc8 {
    fn new() -> Osc8 {
        Osc8 { id_blank: true, ..Default::default() }
    }
}
