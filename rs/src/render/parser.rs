//! The input side of @xterm/headless 6.0.0: its UTF-8 decoder
//! (`Utf8ToUtf32`, src/common/input/TextDecoder.ts), the VT500 transition
//! table and the parameters of its escape sequence parser
//! (src/common/parser/EscapeSequenceParser.ts, Params.ts). The parse loop
//! itself, which calls the handlers, is in crate::render::term.
//!
//! Proven with the rest of crate::render against the real package
//! (rs/parity/render.ts, rs/src/testdata/render.json).

use std::sync::OnceLock;

// ParserState
pub const GROUND: u8 = 0;
pub const ESCAPE: u8 = 1;
pub const ESCAPE_INTERMEDIATE: u8 = 2;
pub const CSI_ENTRY: u8 = 3;
pub const CSI_PARAM: u8 = 4;
pub const CSI_INTERMEDIATE: u8 = 5;
pub const CSI_IGNORE: u8 = 6;
pub const SOS_PM_APC_STRING: u8 = 7;
pub const OSC_STRING: u8 = 8;
pub const DCS_ENTRY: u8 = 9;
pub const DCS_PARAM: u8 = 10;
pub const DCS_IGNORE: u8 = 11;
pub const DCS_INTERMEDIATE: u8 = 12;
pub const DCS_PASSTHROUGH: u8 = 13;

// ParserAction
pub const IGNORE: u8 = 0;
pub const ERROR: u8 = 1;
pub const PRINT: u8 = 2;
pub const EXECUTE: u8 = 3;
pub const OSC_START: u8 = 4;
pub const OSC_PUT: u8 = 5;
pub const OSC_END: u8 = 6;
pub const CSI_DISPATCH: u8 = 7;
pub const PARAM: u8 = 8;
pub const COLLECT: u8 = 9;
pub const ESC_DISPATCH: u8 = 10;
pub const CLEAR: u8 = 11;
pub const DCS_HOOK: u8 = 12;
pub const DCS_PUT: u8 = 13;
pub const DCS_UNHOOK: u8 = 14;

pub const NON_ASCII_PRINTABLE: u32 = 0xA0;

/// `VT500_TRANSITION_TABLE`, built as the TypeScript builds it (later
/// entries overwrite earlier ones).
pub fn transitions() -> &'static [u8] {
    static TABLE: OnceLock<Vec<u8>> = OnceLock::new();
    TABLE.get_or_init(|| {
        let mut t = vec![(ERROR << 4) | GROUND; 4095];
        let add = |t: &mut Vec<u8>, code: u32, state: u8, action: u8, next: u8| {
            t[((state as usize) << 8) | code as usize] = (action << 4) | next;
        };
        let add_many = |t: &mut Vec<u8>, codes: &[u32], state: u8, action: u8, next: u8| {
            for &c in codes {
                t[((state as usize) << 8) | c as usize] = (action << 4) | next;
            }
        };
        let r = |start: u32, end: u32| -> Vec<u32> { (start..end).collect() };
        let printables = r(0x20, 0x7f);
        let mut executables = r(0x00, 0x18);
        executables.push(0x19);
        executables.extend(r(0x1c, 0x20));

        add_many(&mut t, &printables, GROUND, PRINT, GROUND);
        for state in GROUND..=DCS_PASSTHROUGH {
            add_many(&mut t, &[0x18, 0x1a, 0x99, 0x9a], state, EXECUTE, GROUND);
            add_many(&mut t, &r(0x80, 0x90), state, EXECUTE, GROUND);
            add_many(&mut t, &r(0x90, 0x98), state, EXECUTE, GROUND);
            add(&mut t, 0x9c, state, IGNORE, GROUND);
            add(&mut t, 0x1b, state, CLEAR, ESCAPE);
            add(&mut t, 0x9d, state, OSC_START, OSC_STRING);
            add_many(&mut t, &[0x98, 0x9e, 0x9f], state, IGNORE, SOS_PM_APC_STRING);
            add(&mut t, 0x9b, state, CLEAR, CSI_ENTRY);
            add(&mut t, 0x90, state, CLEAR, DCS_ENTRY);
        }
        add_many(&mut t, &executables, GROUND, EXECUTE, GROUND);
        add_many(&mut t, &executables, ESCAPE, EXECUTE, ESCAPE);
        add(&mut t, 0x7f, ESCAPE, IGNORE, ESCAPE);
        add_many(&mut t, &executables, OSC_STRING, IGNORE, OSC_STRING);
        add_many(&mut t, &executables, CSI_ENTRY, EXECUTE, CSI_ENTRY);
        add(&mut t, 0x7f, CSI_ENTRY, IGNORE, CSI_ENTRY);
        add_many(&mut t, &executables, CSI_PARAM, EXECUTE, CSI_PARAM);
        add(&mut t, 0x7f, CSI_PARAM, IGNORE, CSI_PARAM);
        add_many(&mut t, &executables, CSI_IGNORE, EXECUTE, CSI_IGNORE);
        add_many(&mut t, &executables, CSI_INTERMEDIATE, EXECUTE, CSI_INTERMEDIATE);
        add(&mut t, 0x7f, CSI_INTERMEDIATE, IGNORE, CSI_INTERMEDIATE);
        add_many(&mut t, &executables, ESCAPE_INTERMEDIATE, EXECUTE, ESCAPE_INTERMEDIATE);
        add(&mut t, 0x7f, ESCAPE_INTERMEDIATE, IGNORE, ESCAPE_INTERMEDIATE);
        add(&mut t, 0x5d, ESCAPE, OSC_START, OSC_STRING);
        add_many(&mut t, &printables, OSC_STRING, OSC_PUT, OSC_STRING);
        add(&mut t, 0x7f, OSC_STRING, OSC_PUT, OSC_STRING);
        add_many(&mut t, &[0x9c, 0x1b, 0x18, 0x1a, 0x07], OSC_STRING, OSC_END, GROUND);
        add_many(&mut t, &r(0x1c, 0x20), OSC_STRING, IGNORE, OSC_STRING);
        add_many(&mut t, &[0x58, 0x5e, 0x5f], ESCAPE, IGNORE, SOS_PM_APC_STRING);
        add_many(&mut t, &printables, SOS_PM_APC_STRING, IGNORE, SOS_PM_APC_STRING);
        add_many(&mut t, &executables, SOS_PM_APC_STRING, IGNORE, SOS_PM_APC_STRING);
        add(&mut t, 0x9c, SOS_PM_APC_STRING, IGNORE, GROUND);
        add(&mut t, 0x7f, SOS_PM_APC_STRING, IGNORE, SOS_PM_APC_STRING);
        add(&mut t, 0x5b, ESCAPE, CLEAR, CSI_ENTRY);
        add_many(&mut t, &r(0x40, 0x7f), CSI_ENTRY, CSI_DISPATCH, GROUND);
        add_many(&mut t, &r(0x30, 0x3c), CSI_ENTRY, PARAM, CSI_PARAM);
        add_many(&mut t, &[0x3c, 0x3d, 0x3e, 0x3f], CSI_ENTRY, COLLECT, CSI_PARAM);
        add_many(&mut t, &r(0x30, 0x3c), CSI_PARAM, PARAM, CSI_PARAM);
        add_many(&mut t, &r(0x40, 0x7f), CSI_PARAM, CSI_DISPATCH, GROUND);
        add_many(&mut t, &[0x3c, 0x3d, 0x3e, 0x3f], CSI_PARAM, IGNORE, CSI_IGNORE);
        add_many(&mut t, &r(0x20, 0x40), CSI_IGNORE, IGNORE, CSI_IGNORE);
        add(&mut t, 0x7f, CSI_IGNORE, IGNORE, CSI_IGNORE);
        add_many(&mut t, &r(0x40, 0x7f), CSI_IGNORE, IGNORE, GROUND);
        add_many(&mut t, &r(0x20, 0x30), CSI_ENTRY, COLLECT, CSI_INTERMEDIATE);
        add_many(&mut t, &r(0x20, 0x30), CSI_INTERMEDIATE, COLLECT, CSI_INTERMEDIATE);
        add_many(&mut t, &r(0x30, 0x40), CSI_INTERMEDIATE, IGNORE, CSI_IGNORE);
        add_many(&mut t, &r(0x40, 0x7f), CSI_INTERMEDIATE, CSI_DISPATCH, GROUND);
        add_many(&mut t, &r(0x20, 0x30), CSI_PARAM, COLLECT, CSI_INTERMEDIATE);
        add_many(&mut t, &r(0x20, 0x30), ESCAPE, COLLECT, ESCAPE_INTERMEDIATE);
        add_many(&mut t, &r(0x20, 0x30), ESCAPE_INTERMEDIATE, COLLECT, ESCAPE_INTERMEDIATE);
        add_many(&mut t, &r(0x30, 0x7f), ESCAPE_INTERMEDIATE, ESC_DISPATCH, GROUND);
        add_many(&mut t, &r(0x30, 0x50), ESCAPE, ESC_DISPATCH, GROUND);
        add_many(&mut t, &r(0x51, 0x58), ESCAPE, ESC_DISPATCH, GROUND);
        add_many(&mut t, &[0x59, 0x5a, 0x5c], ESCAPE, ESC_DISPATCH, GROUND);
        add_many(&mut t, &r(0x60, 0x7f), ESCAPE, ESC_DISPATCH, GROUND);
        add(&mut t, 0x50, ESCAPE, CLEAR, DCS_ENTRY);
        add_many(&mut t, &executables, DCS_ENTRY, IGNORE, DCS_ENTRY);
        add(&mut t, 0x7f, DCS_ENTRY, IGNORE, DCS_ENTRY);
        add_many(&mut t, &r(0x1c, 0x20), DCS_ENTRY, IGNORE, DCS_ENTRY);
        add_many(&mut t, &r(0x20, 0x30), DCS_ENTRY, COLLECT, DCS_INTERMEDIATE);
        add_many(&mut t, &r(0x30, 0x3c), DCS_ENTRY, PARAM, DCS_PARAM);
        add_many(&mut t, &[0x3c, 0x3d, 0x3e, 0x3f], DCS_ENTRY, COLLECT, DCS_PARAM);
        add_many(&mut t, &executables, DCS_IGNORE, IGNORE, DCS_IGNORE);
        add_many(&mut t, &r(0x20, 0x80), DCS_IGNORE, IGNORE, DCS_IGNORE);
        add_many(&mut t, &r(0x1c, 0x20), DCS_IGNORE, IGNORE, DCS_IGNORE);
        add_many(&mut t, &executables, DCS_PARAM, IGNORE, DCS_PARAM);
        add(&mut t, 0x7f, DCS_PARAM, IGNORE, DCS_PARAM);
        add_many(&mut t, &r(0x1c, 0x20), DCS_PARAM, IGNORE, DCS_PARAM);
        add_many(&mut t, &r(0x30, 0x3c), DCS_PARAM, PARAM, DCS_PARAM);
        add_many(&mut t, &[0x3c, 0x3d, 0x3e, 0x3f], DCS_PARAM, IGNORE, DCS_IGNORE);
        add_many(&mut t, &r(0x20, 0x30), DCS_PARAM, COLLECT, DCS_INTERMEDIATE);
        add_many(&mut t, &executables, DCS_INTERMEDIATE, IGNORE, DCS_INTERMEDIATE);
        add(&mut t, 0x7f, DCS_INTERMEDIATE, IGNORE, DCS_INTERMEDIATE);
        add_many(&mut t, &r(0x1c, 0x20), DCS_INTERMEDIATE, IGNORE, DCS_INTERMEDIATE);
        add_many(&mut t, &r(0x20, 0x30), DCS_INTERMEDIATE, COLLECT, DCS_INTERMEDIATE);
        add_many(&mut t, &r(0x30, 0x40), DCS_INTERMEDIATE, IGNORE, DCS_IGNORE);
        add_many(&mut t, &r(0x40, 0x7f), DCS_INTERMEDIATE, DCS_HOOK, DCS_PASSTHROUGH);
        add_many(&mut t, &r(0x40, 0x7f), DCS_PARAM, DCS_HOOK, DCS_PASSTHROUGH);
        add_many(&mut t, &r(0x40, 0x7f), DCS_ENTRY, DCS_HOOK, DCS_PASSTHROUGH);
        add_many(&mut t, &executables, DCS_PASSTHROUGH, DCS_PUT, DCS_PASSTHROUGH);
        add_many(&mut t, &printables, DCS_PASSTHROUGH, DCS_PUT, DCS_PASSTHROUGH);
        add(&mut t, 0x7f, DCS_PASSTHROUGH, IGNORE, DCS_PASSTHROUGH);
        add_many(&mut t, &[0x1b, 0x9c, 0x18, 0x1a], DCS_PASSTHROUGH, DCS_UNHOOK, GROUND);
        add(&mut t, NON_ASCII_PRINTABLE, GROUND, PRINT, GROUND);
        add(&mut t, NON_ASCII_PRINTABLE, OSC_STRING, OSC_PUT, OSC_STRING);
        add(&mut t, NON_ASCII_PRINTABLE, CSI_IGNORE, IGNORE, CSI_IGNORE);
        add(&mut t, NON_ASCII_PRINTABLE, DCS_IGNORE, IGNORE, DCS_IGNORE);
        add(&mut t, NON_ASCII_PRINTABLE, DCS_PASSTHROUGH, DCS_PUT, DCS_PASSTHROUGH);
        t
    })
}

const MAX_VALUE: i32 = 0x7FFF_FFFF;
const MAX_PARAMS: usize = 32;
const MAX_SUBPARAMS: usize = 32;

/// `Params` with its default sizes (32 and 32). Its typed arrays keep what
/// earlier sequences left beyond `length`, as the TypeScript's do.
#[derive(Clone)]
pub struct Params {
    pub params: [i32; MAX_PARAMS],
    pub length: usize,
    sub: [i32; MAX_SUBPARAMS],
    sub_len: usize,
    sub_idx: [u16; MAX_PARAMS],
    reject_digits: bool,
    reject_sub_digits: bool,
    digit_is_sub: bool,
}

impl Params {
    pub fn new() -> Params {
        Params { params: [0; MAX_PARAMS], length: 0, sub: [0; MAX_SUBPARAMS], sub_len: 0, sub_idx: [0; MAX_PARAMS], reject_digits: false, reject_sub_digits: false, digit_is_sub: false }
    }

    pub fn reset(&mut self) {
        self.length = 0;
        self.sub_len = 0;
        self.reject_digits = false;
        self.reject_sub_digits = false;
        self.digit_is_sub = false;
    }

    /// `addParam` (only ever with 0 by the parser).
    pub fn add_param(&mut self, value: i32) {
        self.digit_is_sub = false;
        if self.length >= MAX_PARAMS {
            self.reject_digits = true;
            return;
        }
        self.sub_idx[self.length] = ((self.sub_len << 8) | self.sub_len) as u16;
        // At most MAX_VALUE already: an i32's most.
        self.params[self.length] = value;
        self.length += 1;
    }

    /// `addSubParam` (only ever with -1 by the parser).
    pub fn add_sub_param(&mut self, value: i32) {
        self.digit_is_sub = true;
        if self.length == 0 {
            return;
        }
        if self.reject_digits || self.sub_len >= MAX_SUBPARAMS {
            self.reject_sub_digits = true;
            return;
        }
        self.sub[self.sub_len] = value;
        self.sub_len += 1;
        self.sub_idx[self.length - 1] = self.sub_idx[self.length - 1].wrapping_add(1);
    }

    pub fn add_digit(&mut self, value: i32) {
        let length = if self.digit_is_sub { self.sub_len } else { self.length };
        if self.reject_digits || length == 0 || (self.digit_is_sub && self.reject_sub_digits) {
            return;
        }
        let store = if self.digit_is_sub { &mut self.sub } else { &mut self.params };
        let cur = store[length - 1];
        store[length - 1] = if cur != -1 { (cur as i64 * 10 + value as i64).min(MAX_VALUE as i64) as i32 } else { value };
    }

    pub fn has_sub_params(&self, idx: usize) -> bool {
        let v = self.sub_idx[idx] as i32;
        (v & 0xFF) - (v >> 8) > 0
    }

    pub fn get_sub_params(&self, idx: usize) -> Option<&[i32]> {
        let start = (self.sub_idx[idx] >> 8) as usize;
        let end = (self.sub_idx[idx] & 0xFF) as usize;
        if end > start {
            // A subarray of the 32-entry typed array: never beyond it.
            Some(&self.sub[start.min(MAX_SUBPARAMS)..end.min(MAX_SUBPARAMS)])
        } else {
            None
        }
    }

    /// `params.params[i]` as the JavaScript number it is.
    #[inline]
    pub fn p(&self, i: usize) -> f64 {
        self.params[i] as f64
    }
}

/// `Utf8ToUtf32`: xterm's own streaming UTF-8 decoder, with its quirks
/// (surrogates, U+FEFF and overlong forms dropped, stray bytes skipped, and
/// the continuation of a sequence split between chunks read back from
/// `interim` up to its first byte without payload bits).
#[derive(Default)]
pub struct Utf8Decoder {
    interim: [u8; 3],
}

impl Utf8Decoder {
    fn interim_at(&self, i: usize) -> u32 {
        if i < 3 {
            self.interim[i] as u32
        } else {
            0 // `undefined & 0x3F`
        }
    }

    fn set_interim(&mut self, i: usize, v: u32) {
        if i < 3 {
            self.interim[i] = v as u8;
        }
    }

    pub fn decode(&mut self, input: &[u8], target: &mut Vec<u32>) {
        target.clear();
        let length = input.len();
        if length == 0 {
            return;
        }
        let mut start_pos = 0usize;
        if self.interim[0] != 0 {
            let mut discard = false;
            let mut cp = self.interim[0] as u32;
            cp &= if (cp & 0xE0) == 0xC0 {
                0x1F
            } else if (cp & 0xF0) == 0xE0 {
                0x0F
            } else {
                0x07
            };
            let mut pos = 0usize;
            loop {
                pos += 1;
                let tmp = self.interim_at(pos) & 0x3F;
                if !(tmp != 0 && pos < 4) {
                    break;
                }
                cp <<= 6;
                cp |= tmp;
            }
            let i0 = self.interim[0] as u32;
            let typ = if (i0 & 0xE0) == 0xC0 {
                2
            } else if (i0 & 0xF0) == 0xE0 {
                3
            } else {
                4
            };
            let missing = typ as i64 - pos as i64;
            while (start_pos as i64) < missing {
                if start_pos >= length {
                    return;
                }
                let tmp = input[start_pos] as u32;
                start_pos += 1;
                if (tmp & 0xC0) != 0x80 {
                    start_pos -= 1;
                    discard = true;
                    break;
                } else {
                    self.set_interim(pos, tmp);
                    pos += 1;
                    cp <<= 6;
                    cp |= tmp & 0x3F;
                }
            }
            if !discard {
                if typ == 2 {
                    if cp < 0x80 {
                        // At 0 the TypeScript's loop would start at -1, read
                        // `undefined`, drop it and go on at 0: the same.
                        start_pos = start_pos.saturating_sub(1);
                    } else {
                        target.push(cp);
                    }
                } else if typ == 3 {
                    if !(cp < 0x0800 || (0xD800..=0xDFFF).contains(&cp) || cp == 0xFEFF) {
                        target.push(cp);
                    }
                } else if (0x010000..=0x10FFFF).contains(&cp) {
                    target.push(cp);
                }
            }
            self.interim = [0; 3];
        }

        let mut i = start_pos;
        // The TypeScript's four-ASCII-bytes shortcut is left out: it emits
        // what this loop emits.
        while i < length {
            let byte1 = input[i] as u32;
            i += 1;
            if byte1 < 0x80 {
                target.push(byte1);
            } else if (byte1 & 0xE0) == 0xC0 {
                if i >= length {
                    self.interim[0] = byte1 as u8;
                    return;
                }
                let byte2 = input[i] as u32;
                i += 1;
                if (byte2 & 0xC0) != 0x80 {
                    i -= 1;
                    continue;
                }
                let codepoint = ((byte1 & 0x1F) << 6) | (byte2 & 0x3F);
                if codepoint < 0x80 {
                    i -= 1;
                    continue;
                }
                target.push(codepoint);
            } else if (byte1 & 0xF0) == 0xE0 {
                if i >= length {
                    self.interim[0] = byte1 as u8;
                    return;
                }
                let byte2 = input[i] as u32;
                i += 1;
                if (byte2 & 0xC0) != 0x80 {
                    i -= 1;
                    continue;
                }
                if i >= length {
                    self.interim[0] = byte1 as u8;
                    self.interim[1] = byte2 as u8;
                    return;
                }
                let byte3 = input[i] as u32;
                i += 1;
                if (byte3 & 0xC0) != 0x80 {
                    i -= 1;
                    continue;
                }
                let codepoint = ((byte1 & 0x0F) << 12) | ((byte2 & 0x3F) << 6) | (byte3 & 0x3F);
                if codepoint < 0x0800 || (0xD800..=0xDFFF).contains(&codepoint) || codepoint == 0xFEFF {
                    continue;
                }
                target.push(codepoint);
            } else if (byte1 & 0xF8) == 0xF0 {
                if i >= length {
                    self.interim[0] = byte1 as u8;
                    return;
                }
                let byte2 = input[i] as u32;
                i += 1;
                if (byte2 & 0xC0) != 0x80 {
                    i -= 1;
                    continue;
                }
                if i >= length {
                    self.interim[0] = byte1 as u8;
                    self.interim[1] = byte2 as u8;
                    return;
                }
                let byte3 = input[i] as u32;
                i += 1;
                if (byte3 & 0xC0) != 0x80 {
                    i -= 1;
                    continue;
                }
                if i >= length {
                    self.interim[0] = byte1 as u8;
                    self.interim[1] = byte2 as u8;
                    self.interim[2] = byte3 as u8;
                    return;
                }
                let byte4 = input[i] as u32;
                i += 1;
                if (byte4 & 0xC0) != 0x80 {
                    i -= 1;
                    continue;
                }
                let codepoint = ((byte1 & 0x07) << 18) | ((byte2 & 0x3F) << 12) | ((byte3 & 0x3F) << 6) | (byte4 & 0x3F);
                if !(0x010000..=0x10FFFF).contains(&codepoint) {
                    continue;
                }
                target.push(codepoint);
            }
            // else: a byte that starts nothing is dropped.
        }
    }
}
