//! A screen line and the ring of lines of @xterm/headless 6.0.0
//! (src/common/buffer/BufferLine.ts, src/common/CircularList.ts).
//!
//! A line is its `Uint32Array` of three words a cell (content, foreground,
//! background), indexed with JavaScript numbers, because a size like 100.7
//! columns is taken by the TypeScript as it is: the array's length is
//! `trunc(cols * 3)`, `_data[i * 3 + k]` is `undefined` (and a write there
//! does nothing) when that index is not an integer in range, and when it is
//! one for an `i` that is not (10.333... columns), the word is another
//! cell's: a colour can become a character. Its combined strings are UTF-16,
//! as the TypeScript's are, lone surrogates and all.
//!
//! Proven with the rest of crate::render against the real package
//! (rs/parity/render.ts, rs/src/testdata/render.json).

use super::{note, Abort};
use std::cell::{Cell as StdCell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

pub const CODEPOINT_MASK: u32 = 0x1F_FFFF;
pub const IS_COMBINED_MASK: u32 = 0x20_0000;
pub const HAS_CONTENT_MASK: u32 = 0x3F_FFFF;
pub const WIDTH_MASK: u32 = 0xC0_0000;
pub const WIDTH_SHIFT: u32 = 22;
pub const PROTECTED: u32 = 0x2000_0000;
/// A null cell's content: no code point, width 1.
pub const NULL_CONTENT: u32 = 1 << WIDTH_SHIFT;

/// The memory the TypeScript may hold in lines (their `Uint32Array`s, as
/// much as `data` here) before this module stops with `Abort::Budget`:
/// beyond, what one render costs a bun process depends on the machine (it
/// may be killed, or throw "Out of memory"), and the Rust stays bounded.
pub const BUDGET_BYTES: usize = 1 << 30;

thread_local! {
    static LIVE_BYTES: StdCell<usize> = const { StdCell::new(0) };
}

/// Counts `bytes` more of lines; false (and `Abort::Budget` noted) beyond
/// the budget.
fn charge(bytes: usize) -> bool {
    let now = LIVE_BYTES.with(|c| {
        let now = c.get() + bytes;
        c.set(now);
        now
    });
    if now > BUDGET_BYTES {
        note(Abort::Budget);
        return false;
    }
    true
}

/// A JavaScript number as a property key (`String(x)`): -0 and 0 are one.
pub fn key(x: f64) -> u64 {
    if x == 0.0 {
        0
    } else if x.is_nan() {
        f64::NAN.to_bits()
    } else {
        x.to_bits()
    }
}

/// `stringFromCodePoint`, for any 21-bit number.
pub fn push_code_point(out: &mut Vec<u16>, cp: u32) {
    if cp > 0xFFFF {
        let cp = cp - 0x10000;
        out.push(((cp >> 10) + 0xD800) as u16);
        out.push(((cp % 0x400) + 0xDC00) as u16);
    } else {
        out.push(cp as u16);
    }
}

/// `String(undefined)`, in UTF-16.
const UNDEFINED: &[u16] = &[0x75, 0x6e, 0x64, 0x65, 0x66, 0x69, 0x6e, 0x65, 0x64];

/// A `CellData` as the line code uses it: `undefined` is `None`.
#[derive(Clone, Debug, Default)]
pub struct Cell {
    pub content: Option<u32>,
    pub fg: Option<u32>,
    pub bg: Option<u32>,
    /// `combinedData`, read when `content` says the cell is combined.
    pub combined: Option<Vec<u16>>,
}

impl Cell {
    /// `getNullCell(attr)`.
    pub fn null(fg: u32, bg: u32) -> Cell {
        Cell { content: Some(NULL_CONTENT), fg: Some(fg), bg: Some(bg), combined: None }
    }
}

pub type LineRef = Rc<RefCell<Line>>;

/// `BufferLine`.
pub struct Line {
    /// `_data`.
    data: Vec<u32>,
    /// What `data` stands for in the TypeScript: its length is `trunc(cols
    /// * 3)` even when the budget left `data` empty.
    bytes: usize,
    /// `length`.
    pub len: f64,
    /// `_combined`, by property key; `None` a stored `undefined`.
    combined: HashMap<u64, Option<Vec<u16>>>,
    /// The keys of `combined` that are not array indices, in the order they
    /// were made: `Object.keys` lists them after the indices (nothing
    /// deletes one; `fill` starts a new object).
    named: Vec<u64>,
    pub wrapped: bool,
}

impl Drop for Line {
    fn drop(&mut self) {
        let b = self.bytes;
        LIVE_BYTES.with(|c| c.set(c.get() - b));
    }
}

/// `trunc(cols * 3)`, the typed array length of a line of `cols` columns,
/// when it is one the TypeScript can allocate (`ToIndex`, and JavaScriptCore's
/// limit of 2^30 elements for a `Uint32Array`).
pub fn typed_len(cols: f64) -> Option<usize> {
    let n = cols * 3.0;
    let n = if n.is_nan() { 0.0 } else { n.trunc() };
    if !(0.0..=1073741824.0).contains(&n) {
        return None;
    }
    Some(n as usize)
}

/// A property key that `Object.keys` lists among the array indices.
fn is_array_index(x: f64) -> bool {
    x == x.trunc() && (0.0..=4294967294.0).contains(&x)
}

/// `parseInt(String(x), 10)`: the integer part of the decimal form, the
/// first digit of the exponential one (below 1e-6 and from 1e21).
fn parse_int_of_key(x: f64) -> f64 {
    if !x.is_finite() {
        return f64::NAN;
    }
    let a = x.abs();
    let n = if a != 0.0 && !(1e-6..1e21).contains(&a) {
        // Rust's `{:e}` starts with the first of the shortest digits.
        format!("{a:e}").as_bytes()[0].wrapping_sub(b'0') as f64
    } else {
        a.trunc()
    };
    if x.is_sign_negative() {
        -n
    } else {
        n
    }
}

#[inline]
fn integral(x: f64) -> bool {
    x == x.trunc()
}

/// A word that may be `undefined`, as `& mask` and `>>` take it.
#[inline]
fn bits(x: Option<u32>) -> u32 {
    x.unwrap_or(0)
}

impl Line {
    /// `new BufferLine(cols, fill, isWrapped)`, `ta` its `typed_len`.
    pub fn new(cols: f64, ta: usize, fill: &Cell, wrapped: bool) -> Line {
        let data = if charge(ta * 4) { vec![0; ta] } else { Vec::new() };
        let mut line = Line { data, bytes: ta * 4, len: cols, combined: HashMap::new(), named: Vec::new(), wrapped };
        line.set_all(fill);
        line
    }

    pub fn duplicate(&self) -> Line {
        let data = if charge(self.bytes) { self.data.clone() } else { Vec::new() };
        Line { data, bytes: self.bytes, len: self.len, combined: self.combined.clone(), named: self.named.clone(), wrapped: self.wrapped }
    }

    /// `_data[raw]`.
    #[inline]
    fn rd(&self, raw: f64) -> Option<u32> {
        if raw >= 0.0 && raw < self.data.len() as f64 && integral(raw) {
            Some(self.data[raw as usize])
        } else {
            None
        }
    }

    /// `_data[raw] = value`.
    #[inline]
    fn wr(&mut self, raw: f64, value: Option<u32>) {
        if raw >= 0.0 && raw < self.data.len() as f64 && integral(raw) {
            self.data[raw as usize] = bits(value);
        }
    }

    #[inline]
    fn content(&self, index: f64) -> Option<u32> {
        self.rd(index * 3.0)
    }

    /// `setCell(i, fill)` for every `i < length`.
    fn set_all(&mut self, fill: &Cell) {
        if bits(fill.content) & IS_COMBINED_MASK != 0 {
            let mut i = 0.0;
            while i < self.len {
                self.set_cell(i, fill);
                i += 1.0;
            }
            return;
        }
        // Every word of the array is one of a cell below `length`.
        let words = [bits(fill.content), bits(fill.fg), bits(fill.bg)];
        for (i, w) in self.data.iter_mut().enumerate() {
            *w = words[i % 3];
        }
    }

    fn combined_get(&self, index: f64) -> Option<&Vec<u16>> {
        self.combined.get(&key(index)).and_then(|v| v.as_ref())
    }

    /// `_combined[index] = value`.
    fn combined_set(&mut self, index: f64, value: Option<Vec<u16>>) {
        let k = key(index);
        if self.combined.insert(k, value).is_none() && !is_array_index(index) {
            self.named.push(k);
        }
    }

    /// `Object.keys(_combined)`, as numbers: the array indices in order, then
    /// the other keys as they were made.
    fn combined_keys(&self) -> Vec<f64> {
        let mut indices: Vec<f64> = self.combined.keys().map(|&k| f64::from_bits(k)).filter(|&x| is_array_index(x)).collect();
        indices.sort_by(f64::total_cmp);
        indices.extend(self.named.iter().map(|&k| f64::from_bits(k)));
        indices
    }

    pub fn get_width(&self, index: f64) -> i32 {
        (bits(self.content(index)) as i32) >> WIDTH_SHIFT
    }

    pub fn has_width(&self, index: f64) -> u32 {
        bits(self.content(index)) & WIDTH_MASK
    }

    pub fn has_content(&self, index: f64) -> u32 {
        bits(self.content(index)) & HAS_CONTENT_MASK
    }

    pub fn is_protected(&self, index: f64) -> bool {
        bits(self.rd(index * 3.0 + 2.0)) & PROTECTED != 0
    }

    /// `getString`: `None` where it answers `undefined`.
    pub fn get_string(&self, index: f64) -> Option<Vec<u16>> {
        let content = bits(self.content(index));
        if content & IS_COMBINED_MASK != 0 {
            return self.combined_get(index).cloned();
        }
        let mut s = Vec::new();
        if content & CODEPOINT_MASK != 0 {
            push_code_point(&mut s, content & CODEPOINT_MASK);
        }
        Some(s)
    }

    /// `loadCell`.
    pub fn load_cell(&self, index: f64) -> Cell {
        let start = index * 3.0;
        let content = self.rd(start);
        let combined = if bits(content) & IS_COMBINED_MASK != 0 { self.combined_get(index).cloned() } else { None };
        Cell { content, fg: self.rd(start + 1.0), bg: self.rd(start + 2.0), combined }
    }

    /// `setCell`.
    pub fn set_cell(&mut self, index: f64, cell: &Cell) {
        if bits(cell.content) & IS_COMBINED_MASK != 0 {
            self.combined_set(index, cell.combined.clone());
        }
        self.wr(index * 3.0, cell.content);
        self.wr(index * 3.0 + 1.0, cell.fg);
        self.wr(index * 3.0 + 2.0, cell.bg);
    }

    /// `setCellFromCodepoint(index, codePoint, width, { fg, bg })`.
    pub fn set_cp(&mut self, index: f64, code_point: u32, width: u32, fg: u32, bg: u32) {
        self.wr(index * 3.0, Some(code_point | (width << WIDTH_SHIFT)));
        self.wr(index * 3.0 + 1.0, Some(fg));
        self.wr(index * 3.0 + 2.0, Some(bg));
    }

    /// `addCodepointToCell`.
    pub fn add_cp(&mut self, index: f64, code_point: u32, width: u32) {
        let mut content = bits(self.content(index));
        if content & IS_COMBINED_MASK != 0 {
            // `this._combined[index] += ...`: "undefined..." when it is not there.
            let mut s = self.combined_get(index).cloned().unwrap_or_else(|| UNDEFINED.to_vec());
            push_code_point(&mut s, code_point);
            self.combined_set(index, Some(s));
        } else if content & CODEPOINT_MASK != 0 {
            let mut s = Vec::new();
            push_code_point(&mut s, content & CODEPOINT_MASK);
            push_code_point(&mut s, code_point);
            self.combined_set(index, Some(s));
            content &= !CODEPOINT_MASK;
            content |= IS_COMBINED_MASK;
        } else {
            content = code_point | (1 << WIDTH_SHIFT);
        }
        if width != 0 {
            content &= !WIDTH_MASK;
            content |= width << WIDTH_SHIFT;
        }
        self.wr(index * 3.0, Some(content));
    }

    /// `insertCells`.
    pub fn insert_cells(&mut self, pos: f64, n: f64, fill: &Cell) {
        let pos = pos % self.len;
        let (fg, bg) = (bits(fill.fg), bits(fill.bg));
        if pos != 0.0 && !pos.is_nan() && self.get_width(pos - 1.0) == 2 {
            self.set_cp(pos - 1.0, 0, 1, fg, bg);
        }
        if n < self.len - pos {
            let mut i = self.len - pos - n - 1.0;
            while i >= 0.0 {
                let cell = self.load_cell(pos + i);
                self.set_cell(pos + n + i, &cell);
                i -= 1.0;
            }
            let mut i = 0.0;
            while i < n {
                self.set_cell(pos + i, fill);
                i += 1.0;
            }
        } else {
            let mut i = pos;
            while i < self.len {
                self.set_cell(i, fill);
                i += 1.0;
            }
        }
        if self.get_width(self.len - 1.0) == 2 {
            self.set_cp(self.len - 1.0, 0, 1, fg, bg);
        }
    }

    /// `deleteCells`.
    pub fn delete_cells(&mut self, pos: f64, n: f64, fill: &Cell) {
        let pos = pos % self.len;
        let (fg, bg) = (bits(fill.fg), bits(fill.bg));
        if n < self.len - pos {
            let mut i = 0.0;
            while i < self.len - pos - n {
                let cell = self.load_cell(pos + n + i);
                self.set_cell(pos + i, &cell);
                i += 1.0;
            }
            let mut i = self.len - n;
            while i < self.len {
                self.set_cell(i, fill);
                i += 1.0;
            }
        } else {
            let mut i = pos;
            while i < self.len {
                self.set_cell(i, fill);
                i += 1.0;
            }
        }
        if pos != 0.0 && !pos.is_nan() && self.get_width(pos - 1.0) == 2 {
            self.set_cp(pos - 1.0, 0, 1, fg, bg);
        }
        if self.get_width(pos) == 0 && self.has_content(pos) == 0 {
            self.set_cp(pos, 0, 1, fg, bg);
        }
    }

    /// `replaceCells`.
    pub fn replace_cells(&mut self, mut start: f64, end: f64, fill: &Cell, respect_protect: bool) {
        let (fg, bg) = (bits(fill.fg), bits(fill.bg));
        let truthy = |x: f64| x != 0.0 && !x.is_nan();
        if respect_protect {
            if truthy(start) && self.get_width(start - 1.0) == 2 && !self.is_protected(start - 1.0) {
                self.set_cp(start - 1.0, 0, 1, fg, bg);
            }
            if end < self.len && self.get_width(end - 1.0) == 2 && !self.is_protected(end) {
                self.set_cp(end, 0, 1, fg, bg);
            }
            while start < end && start < self.len {
                if !self.is_protected(start) {
                    self.set_cell(start, fill);
                }
                start += 1.0;
            }
            return;
        }
        if truthy(start) && self.get_width(start - 1.0) == 2 {
            self.set_cp(start - 1.0, 0, 1, fg, bg);
        }
        if end < self.len && self.get_width(end - 1.0) == 2 {
            self.set_cp(end, 0, 1, fg, bg);
        }
        while start < end && start < self.len {
            self.set_cell(start, fill);
            start += 1.0;
        }
    }

    /// `fill`.
    pub fn fill(&mut self, fill: &Cell, respect_protect: bool) {
        if respect_protect {
            let mut i = 0.0;
            while i < self.len {
                if !self.is_protected(i) {
                    self.set_cell(i, fill);
                }
                i += 1.0;
            }
            return;
        }
        self.combined.clear();
        self.named.clear();
        self.set_all(fill);
    }

    /// `copyCellsFrom(src, srcCol, destCol, length, false)`; `src` a copy
    /// when it is this line (`same`), whose strings are then read as they are
    /// rewritten.
    pub fn copy_cells_from(&mut self, src: &Line, same: bool, src_col: f64, dest_col: f64, length: f64) {
        let mut cell = 0.0;
        while cell < length {
            for k in 0..3 {
                let v = src.rd((src_col + cell) * 3.0 + k as f64);
                self.wr((dest_col + cell) * 3.0 + k as f64, v);
            }
            cell += 1.0;
        }
        // `const key = parseInt(srcCombinedKeys[i], 10); if (key >= srcCol)
        // this._combined[key - srcCol + destCol] = src._combined[key]`:
        // a key such as "2.3333333333333335" reads the string of column 2.
        for k in src.combined_keys() {
            let k = parse_int_of_key(k);
            if k >= src_col {
                let from = if same { &*self } else { src };
                let value = from.combined.get(&key(k)).cloned().flatten();
                self.combined_set(k - src_col + dest_col, value);
            }
        }
    }

    /// `translateToString(false)`, `None` when it never ends (a width word
    /// that reads negative sends it back to a column it has read: the
    /// TypeScript's string grows until the process runs out of memory).
    pub fn translate(&self) -> Option<Vec<u16>> {
        let mut result = Vec::with_capacity(self.data.len() / 3);
        let mut col = 0.0;
        let mut seen: Option<HashSet<u64>> = None;
        while col < self.len {
            let content = bits(self.content(col));
            let cp = content & CODEPOINT_MASK;
            if content & IS_COMBINED_MASK != 0 {
                match self.combined_get(col) {
                    Some(s) => result.extend_from_slice(s),
                    None => result.extend_from_slice(UNDEFINED),
                }
            } else if cp != 0 {
                push_code_point(&mut result, cp);
            } else {
                result.push(b' ' as u16);
            }
            let w = (content as i32) >> WIDTH_SHIFT;
            if w < 0 && !seen.get_or_insert_with(HashSet::new).insert(key(col)) {
                return None;
            }
            col += if w != 0 { w as f64 } else { 1.0 };
        }
        Some(result)
    }
}

/// `CircularList<IBufferLine>`: its backing array is `new Array(maxLength)`,
/// kept here only as far as it has been written (a slot never written is
/// `undefined`; a slot behind `length` keeps the line it last held, as the
/// TypeScript's does).
pub struct Ring {
    arr: Vec<Option<LineRef>>,
    start: f64,
    pub len: f64,
    pub max: f64,
}

/// Whether `new Array(n)` takes `n`.
pub fn array_length_ok(n: f64) -> bool {
    n.is_finite() && n >= 0.0 && integral(n) && n <= 4294967295.0
}

impl Ring {
    pub fn new(max: f64) -> Ring {
        Ring { arr: Vec::new(), start: 0.0, len: 0.0, max }
    }

    #[inline]
    fn cyclic(&self, index: f64) -> f64 {
        (self.start + index) % self.max
    }

    fn slot_get(&self, phys: f64) -> Option<LineRef> {
        if phys >= 0.0 && integral(phys) && (phys as usize) < self.arr.len() {
            self.arr[phys as usize].clone()
        } else {
            None
        }
    }

    fn slot_set(&mut self, phys: f64, value: Option<LineRef>) {
        if phys >= 0.0 && integral(phys) && phys < self.max {
            let p = phys as usize;
            if p >= self.arr.len() {
                if value.is_none() {
                    return;
                }
                self.arr.resize(p + 1, None);
            }
            self.arr[p] = value;
        } else {
            note(Abort::Unsupported("a line stored at an index that is not an array index"));
        }
    }

    pub fn get(&self, index: f64) -> Option<LineRef> {
        self.slot_get(self.cyclic(index))
    }

    pub fn set(&mut self, index: f64, value: Option<LineRef>) {
        let p = self.cyclic(index);
        self.slot_set(p, value);
    }

    pub fn push(&mut self, value: LineRef) {
        let len = self.len;
        self.set(len, Some(value));
        if self.len == self.max {
            self.start = (self.start + 1.0) % self.max;
        } else {
            self.len += 1.0;
        }
    }

    /// `recycle()`.
    pub fn recycle(&mut self) -> Result<Option<LineRef>, Abort> {
        if self.len != self.max {
            return Err(Abort::Crash("Error: Can only recycle when the buffer is full"));
        }
        self.start = (self.start + 1.0) % self.max;
        Ok(self.get(self.len - 1.0))
    }

    pub fn is_full(&self) -> bool {
        self.len == self.max
    }

    pub fn splice(&mut self, start: f64, delete_count: f64, items: Vec<LineRef>) {
        if delete_count != 0.0 && !delete_count.is_nan() {
            let mut i = start;
            while i < self.len - delete_count {
                let v = self.get(i + delete_count);
                self.set(i, v);
                i += 1.0;
            }
            self.len -= delete_count;
        }
        let n = items.len() as f64;
        // (With no items the TypeScript's loop writes every slot to itself.)
        if n != 0.0 {
            let mut i = self.len - 1.0;
            while i >= start {
                let v = self.get(i);
                self.set(i + n, v);
                i -= 1.0;
            }
        }
        for (k, item) in items.into_iter().enumerate() {
            self.set(start + k as f64, Some(item));
        }
        if self.len + n > self.max {
            let count = self.len + n - self.max;
            self.start += count;
            self.len = self.max;
        } else {
            self.len += n;
        }
    }

    pub fn trim_start(&mut self, mut count: f64) {
        if count > self.len {
            count = self.len;
        }
        self.start += count;
        self.len -= count;
    }

    pub fn shift_elements(&mut self, start: f64, count: f64, offset: f64) -> Result<(), Abort> {
        if count <= 0.0 {
            return Ok(());
        }
        if start < 0.0 || start >= self.len {
            return Err(Abort::Crash("Error: start argument out of range"));
        }
        if start + offset < 0.0 {
            return Err(Abort::Crash("Error: Cannot shift elements in list beyond index 0"));
        }
        if offset > 0.0 {
            let mut i = count - 1.0;
            while i >= 0.0 {
                let v = self.get(start + i);
                self.set(start + i + offset, v);
                i -= 1.0;
            }
            let expand = (start + count + offset) - self.len;
            if expand > 0.0 {
                self.len += expand;
                while self.len > self.max {
                    self.len -= 1.0;
                    self.start += 1.0;
                }
            }
        } else {
            let mut i = 0.0;
            while i < count {
                let v = self.get(start + i);
                self.set(start + i + offset, v);
                i += 1.0;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_keys_as_parse_int_reads_them() {
        assert_eq!(parse_int_of_key(2.3333333333333335), 2.0);
        assert_eq!(parse_int_of_key(80.0), 80.0);
        assert!(parse_int_of_key(-0.5).is_sign_negative() && parse_int_of_key(-0.5) == 0.0);
        assert_eq!(parse_int_of_key(5e-7), 5.0);
        assert_eq!(parse_int_of_key(-1.5e-7), -1.0);
        assert_eq!(parse_int_of_key(1e21), 1.0);
        assert_eq!(parse_int_of_key(4.5e300), 4.0);
        assert!(parse_int_of_key(f64::INFINITY).is_nan());
    }

    #[test]
    fn lists_keys_as_object_keys_lists_them() {
        let mut line = Line::new(4.0, 12, &Cell::null(0, 0), false);
        for k in [3.5, 2.0, 1.25, 0.0, 4294967295.0, 4294967294.0, 3.5] {
            line.combined_set(k, None);
        }
        assert_eq!(line.combined_keys(), [0.0, 2.0, 4294967294.0, 3.5, 1.25, 4294967295.0]);
    }
}
