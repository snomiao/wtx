//! What the TypeScript gets from JavaScript itself, spelt out: white space
//! and trim, parseInt, Number, String(number), JSON.stringify of a string,
//! decodeURIComponent, URLSearchParams and TextDecoder.
//!
//! Each is checked against bun in the tests, on inputs recorded by
//! rs/parity/record.ts (rs/src/testdata/js.json). Strings that come from
//! JSON.parse are [`JsString`]s, UTF-16 as JavaScript has them, since a
//! `\ud800` in a JSON text makes a string no Rust `String` can hold.

/// JavaScript's white space and line terminators: what `\s` matches and
/// what `trim()` removes (WhiteSpace and LineTerminator in ECMA-262). Not
/// U+0085 and not U+180E, which Rust's `char::is_whitespace` treats
/// differently; U+FEFF, which Rust does not count.
pub fn is_space(c: char) -> bool {
    matches!(c, '\t' | '\n' | '\u{b}' | '\u{c}' | '\r' | ' ' | '\u{a0}' | '\u{1680}' | '\u{2000}'..='\u{200a}' | '\u{2028}' | '\u{2029}' | '\u{202f}' | '\u{205f}' | '\u{3000}' | '\u{feff}')
}

/// `.` in a JavaScript regular expression without the `s` flag matches
/// everything but these.
pub fn is_line_terminator(c: char) -> bool {
    matches!(c, '\n' | '\r' | '\u{2028}' | '\u{2029}')
}

/// `String.prototype.trim`.
pub fn trim(s: &str) -> &str {
    s.trim_matches(is_space)
}

/// `String.prototype.trimEnd`.
pub fn trim_end(s: &str) -> &str {
    s.trim_end_matches(is_space)
}

/// `\w` without the `u` flag.
pub fn is_word(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

/// `parseInt(s)` without a radix, as JavaScriptCore computes it: leading
/// white space, a sign, `0x` for hexadecimal, then as many digits as there
/// are, NaN when there are none. Digits are summed in doubles; a sum of 2^53
/// or more is redone: decimal digits read as a decimal literal (rounded
/// once), hexadecimal ones summed from the last digit up.
pub fn parse_int(s: &str) -> Option<f64> {
    let s = s.trim_start_matches(is_space);
    let (negative, s) = match s.as_bytes().first() {
        Some(b'-') => (true, &s[1..]),
        Some(b'+') => (false, &s[1..]),
        _ => (false, s),
    };
    let (radix, s) = if s.len() >= 2 && (s.starts_with("0x") || s.starts_with("0X")) { (16, &s[2..]) } else { (10, s) };
    let digits: &str = &s[..s.find(|c: char| !c.is_digit(radix)).unwrap_or(s.len())];
    if digits.is_empty() {
        return Some(f64::NAN);
    }
    let mut number = 0.0f64;
    for c in digits.chars() {
        number = number * radix as f64 + c.to_digit(radix).unwrap() as f64;
    }
    if number >= MANTISSA_OVERFLOW {
        number = if radix == 10 { digits.parse::<f64>().unwrap_or(f64::INFINITY) } else { parse_int_overflow(digits, radix) };
    }
    Some(if negative { -number } else { number })
}

/// 2^53: from here on a sum of digits in doubles is no longer exact.
const MANTISSA_OVERFLOW: f64 = 9_007_199_254_740_992.0;

/// JavaScriptCore's parseIntOverflow, for radixes that are powers of two:
/// the digits summed from the last one up, each times its power.
fn parse_int_overflow(digits: &str, radix: u32) -> f64 {
    let mut number = 0.0f64;
    let mut multiplier = 1.0f64;
    for c in digits.chars().rev() {
        if multiplier == f64::INFINITY {
            if c != '0' {
                number = f64::INFINITY;
                break;
            }
        } else {
            number += c.to_digit(radix).unwrap() as f64 * multiplier;
        }
        multiplier *= radix as f64;
    }
    number
}

/// `String(x)` for a number: the shortest digits that read back as `x`,
/// written as ECMA-262's Number::toString writes them (Rust's `{:e}` gives
/// the same shortest, nearest digits). Always `Some`.
pub fn number_to_string(x: f64) -> Option<String> {
    if x.is_nan() {
        return Some("NaN".into());
    }
    if x.is_infinite() {
        return Some(if x > 0.0 { "Infinity" } else { "-Infinity" }.into());
    }
    if x == 0.0 {
        return Some("0".into());
    }
    let sign = if x < 0.0 { "-" } else { "" };
    let x = x.abs();
    // An integer below 2^53: every digit is needed, and there is one answer.
    if x.fract() == 0.0 && x < 9_007_199_254_740_992.0 {
        return Some(format!("{sign}{}", x as u64));
    }
    // Rust's `{:e}` gives the shortest digits that read back: d.ddddde<exp>.
    let formatted = format!("{x:e}");
    let (mantissa, exponent) = formatted.split_once('e')?;
    let mut digits: String = mantissa.chars().filter(|c| *c != '.').collect();
    let mut exponent: i32 = exponent.parse().ok()?;
    // Where x lies halfway between two shortest forms, ECMA-262 takes the
    // even one; Rust takes the upper. A tie is an exact expansion of one
    // digit more, ending in 5 (a double's has at most 767 digits).
    if digits.len() >= 2 {
        let exact = format!("{x:.800e}");
        let (exact_mantissa, exact_exponent) = exact.split_once('e')?;
        let exact_digits: String = exact_mantissa.chars().filter(|c| *c != '.').collect();
        let exact_digits = exact_digits.trim_end_matches('0');
        if exact_digits.len() == digits.len() + 1 && exact_digits.ends_with('5') {
            let lower = &exact_digits[..digits.len()];
            let even = (lower.as_bytes()[lower.len() - 1] - b'0').is_multiple_of(2);
            let lower_exponent: i32 = exact_exponent.parse().ok()?;
            let reads_back = format!("{}.{}e{lower_exponent}", &lower[..1], &lower[1..]).parse::<f64>().ok() == Some(x);
            if even && reads_back {
                digits = lower.to_string();
                exponent = lower_exponent;
            }
        }
    }
    let k = digits.len() as i32;
    let n = exponent + 1;
    let body = if k <= n && n <= 21 {
        format!("{digits}{}", "0".repeat((n - k) as usize))
    } else if 0 < n && n <= 21 {
        format!("{}.{}", &digits[..n as usize], &digits[n as usize..])
    } else if -6 < n && n <= 0 {
        format!("0.{}{digits}", "0".repeat((-n) as usize))
    } else {
        let e = n - 1;
        let e = if e >= 0 { format!("+{e}") } else { format!("{e}") };
        if k == 1 {
            format!("{digits}e{e}")
        } else {
            format!("{}.{}e{e}", &digits[..1], &digits[1..])
        }
    };
    Some(format!("{sign}{body}"))
}

/// `JSON.stringify(s)` for a string.
pub fn json_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        push_json_char(&mut out, c);
    }
    out.push('"');
    out
}

fn push_json_char(out: &mut String, c: char) {
    match c {
        '"' => out.push_str("\\\""),
        '\\' => out.push_str("\\\\"),
        '\u{8}' => out.push_str("\\b"),
        '\u{c}' => out.push_str("\\f"),
        '\n' => out.push_str("\\n"),
        '\r' => out.push_str("\\r"),
        '\t' => out.push_str("\\t"),
        c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
        c => out.push(c),
    }
}

/// `JSON.stringify(x)` for a number: `null` for NaN and the infinities.
pub fn json_number(x: f64) -> Option<String> {
    if !x.is_finite() {
        return Some("null".into());
    }
    number_to_string(x)
}

/// `decodeURIComponent(s)`: `None` where JavaScript throws a URIError (a `%`
/// not followed by two hex digits, or escapes that are not UTF-8).
pub fn decode_uri_component(s: &str) -> Option<String> {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b'%' {
            out.push(bytes[i]);
            i += 1;
            continue;
        }
        let byte = hex_byte(bytes, i)?;
        i += 3;
        if byte < 0x80 {
            out.push(byte);
            continue;
        }
        // The number of bytes the lead byte announces; then that many escapes.
        let length = match byte {
            0xc0..=0xdf => 2,
            0xe0..=0xef => 3,
            0xf0..=0xf7 => 4,
            _ => return None,
        };
        let mut sequence = vec![byte];
        for _ in 1..length {
            if bytes.get(i) != Some(&b'%') {
                return None;
            }
            let next = hex_byte(bytes, i)?;
            if next & 0xc0 != 0x80 {
                return None;
            }
            sequence.push(next);
            i += 3;
        }
        // Overlong forms, surrogates and what lies above U+10FFFF are refused,
        // as Rust's own UTF-8 check refuses them.
        std::str::from_utf8(&sequence).ok()?;
        out.extend_from_slice(&sequence);
    }
    String::from_utf8(out).ok()
}

fn hex_byte(bytes: &[u8], at: usize) -> Option<u8> {
    let hi = (*bytes.get(at + 1)? as char).to_digit(16)?;
    let lo = (*bytes.get(at + 2)? as char).to_digit(16)?;
    Some((hi * 16 + lo) as u8)
}

/// Percent-decoding as URLSearchParams does it: `%` with two hex digits is
/// that byte, anything else stays as it is.
fn percent_decode_bytes(s: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(s.len());
    let mut i = 0;
    while i < s.len() {
        if s[i] == b'%' {
            if let Some(byte) = hex_byte(s, i) {
                out.push(byte);
                i += 3;
                continue;
            }
        }
        out.push(s[i]);
        i += 1;
    }
    out
}

/// `new URLSearchParams(query)` (application/x-www-form-urlencoded), the
/// pairs in order. A leading `?` is dropped, as URLSearchParams drops it.
pub fn search_params(query: &str) -> Vec<(String, String)> {
    let query = query.strip_prefix('?').unwrap_or(query);
    let mut pairs = Vec::new();
    for part in query.as_bytes().split(|b| *b == b'&') {
        if part.is_empty() {
            continue;
        }
        let (name, value) = match part.iter().position(|b| *b == b'=') {
            Some(at) => (&part[..at], &part[at + 1..]),
            None => (part, &b""[..]),
        };
        let decode = |bytes: &[u8]| {
            let plus: Vec<u8> = bytes.iter().map(|b| if *b == b'+' { b' ' } else { *b }).collect();
            String::from_utf8_lossy(&percent_decode_bytes(&plus)).into_owned()
        };
        pairs.push((decode(name), decode(value)));
    }
    pairs
}

/// `URLSearchParams.prototype.get`: the first value of that name.
pub fn search_param<'a>(pairs: &'a [(String, String)], name: &str) -> Option<&'a str> {
    pairs.iter().find(|(key, _)| key == name).map(|(_, value)| value.as_str())
}

/// `new TextDecoder().decode(bytes)`: UTF-8, a byte order mark at the start
/// dropped, each invalid sequence one U+FFFD.
pub fn text_decode(bytes: &[u8]) -> String {
    let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
    String::from_utf8_lossy(bytes).into_owned()
}

/// A `TextDecoder` used with `{ stream: true }`, as bun-pty decodes what it
/// reads from a terminal: a sequence cut at the end of one chunk is kept for
/// the next, and the byte order mark is dropped only at the very start.
#[derive(Debug, Default)]
pub struct StreamDecoder {
    pending: Vec<u8>,
    started: bool,
}

impl StreamDecoder {
    /// `decode(chunk, { stream: true })`.
    pub fn decode(&mut self, chunk: &[u8]) -> String {
        self.pending.extend_from_slice(chunk);
        let mut bytes = std::mem::take(&mut self.pending);
        if !self.started {
            // The mark is looked for until three bytes have come.
            if b"\xef\xbb\xbf".starts_with(&bytes[..bytes.len().min(3)]) && bytes.len() < 3 {
                self.pending = bytes;
                return String::new();
            }
            self.started = true;
            if bytes.starts_with(b"\xef\xbb\xbf") {
                bytes.drain(..3);
            }
        }
        let keep = incomplete_tail(&bytes);
        self.pending = bytes.split_off(bytes.len() - keep);
        String::from_utf8_lossy(&bytes).into_owned()
    }

    /// `decode()`: whatever is left, an unfinished sequence as one U+FFFD.
    pub fn finish(&mut self) -> String {
        let bytes = std::mem::take(&mut self.pending);
        self.started = false;
        if bytes.starts_with(b"\xef\xbb\xbf") {
            return String::from_utf8_lossy(&bytes[3..]).into_owned();
        }
        String::from_utf8_lossy(&bytes).into_owned()
    }
}

/// How many bytes at the end of `bytes` begin a UTF-8 sequence that the next
/// bytes could still complete.
fn incomplete_tail(bytes: &[u8]) -> usize {
    for back in 1..=3.min(bytes.len()) {
        let at = bytes.len() - back;
        let byte = bytes[at];
        if byte & 0xc0 == 0x80 {
            continue;
        }
        let need = match byte {
            0xc2..=0xdf => 2,
            0xe0..=0xef => 3,
            0xf0..=0xf4 => 4,
            _ => return 0,
        };
        if need <= back {
            return 0;
        }
        // The bytes so far must still be a possible start of that sequence.
        let tail = &bytes[at..];
        let second_ok = |second: u8| match byte {
            0xe0 => (0xa0..=0xbf).contains(&second),
            0xed => (0x80..=0x9f).contains(&second),
            0xf0 => (0x90..=0xbf).contains(&second),
            0xf4 => (0x80..=0x8f).contains(&second),
            _ => (0x80..=0xbf).contains(&second),
        };
        if tail.len() >= 2 && !second_ok(tail[1]) {
            return 0;
        }
        if tail[1..].iter().any(|b| b & 0xc0 != 0x80) {
            return 0;
        }
        return back;
    }
    0
}

/// A JavaScript string: UTF-16 code units, lone surrogates and all.
#[derive(Debug, Clone, PartialEq, Eq, Default, Hash)]
pub struct JsString(pub Vec<u16>);

impl JsString {
    pub fn new(s: &str) -> JsString {
        JsString(s.encode_utf16().collect())
    }

    /// The string as it crosses into UTF-8 (console.log, a Response body,
    /// a path, the PTY): each lone surrogate becomes U+FFFD.
    pub fn lossy(&self) -> String {
        String::from_utf16_lossy(&self.0)
    }

    /// The string, if it holds no lone surrogate.
    pub fn to_str(&self) -> Option<String> {
        String::from_utf16(&self.0).ok()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn starts_with(&self, prefix: &JsString) -> bool {
        self.0.starts_with(&prefix.0)
    }

    pub fn is(&self, s: &str) -> bool {
        self.0.iter().copied().eq(s.encode_utf16())
    }

    /// `JSON.stringify(s)`: a lone surrogate written as `\udxxx`.
    pub fn json(&self) -> String {
        let mut out = String::with_capacity(self.0.len() + 2);
        out.push('"');
        for c in char::decode_utf16(self.0.iter().copied()) {
            match c {
                Ok(c) => push_json_char(&mut out, c),
                Err(lone) => out.push_str(&format!("\\u{:04x}", lone.unpaired_surrogate())),
            }
        }
        out.push('"');
        out
    }
}

impl From<&str> for JsString {
    fn from(s: &str) -> JsString {
        JsString::new(s)
    }
}

/// What JavaScript throws where it makes a string or a number of an object
/// JSON.parse made with a `toString` of its own (which is no function).
pub const NO_DEFAULT_VALUE: &str = "No default value";

/// A value `JSON.parse` gives.
#[derive(Debug, Clone, PartialEq)]
pub enum Json {
    Null,
    Bool(bool),
    Number(f64),
    String(JsString),
    Array(Vec<Json>),
    /// The members in the order written; a name written twice keeps its
    /// first place and its last value, as JSON.parse keeps it.
    Object(Vec<(JsString, Json)>),
    /// An array (or an object) nested deeper than [`BUILT_DEPTH`]: read
    /// and checked as JSON.parse reads it, but not kept. JavaScript cannot
    /// look at it: what the server does with a value nested that deep
    /// (`JSON.stringify`, `String()` of an array) throws RangeError long
    /// before it gets there.
    Deep { array: bool },
}

/// What `JSON.parse(text)` does with a text.
#[derive(Debug, Clone, PartialEq)]
pub enum Parsed {
    Value(Json),
    /// JSON.parse throws (a SyntaxError).
    Invalid,
}

/// What JavaScriptCore throws where it would recurse too deep (a
/// RangeError).
pub const STACK_OVERFLOW: &str = "Maximum call stack size exceeded.";

/// How deep `JSON.stringify` goes: arrays and objects nested 40000 deep
/// (the value given counting as one) are written, one more is RangeError
/// (JavaScriptCore's own count, the same whatever the stack holds: bun
/// 1.4.5).
pub const STRINGIFY_DEPTH: usize = 40000;

/// How deep `String()` (and so `Number()`) of an array goes, through
/// `Array.prototype.join`, in wtx.mjs's handlers: arrays nested this deep
/// are joined, one more is RangeError; an object stops it ("[object
/// Object]"). JavaScriptCore joins until the native stack runs low, so the
/// count depends on what the stack holds already: measured under bun 1.4.5
/// on Linux x64, 4244 in `POST /sessions/:key`, 4254 in a WebSocket's
/// message handler (4256 at the top of a script, 9 fewer under 100 frames
/// of a JavaScript function). Another machine or another bun moves the
/// TypeScript's own count by some levels; the Rust keeps these.
pub const JOIN_DEPTH_CREATE: usize = 4244;
/// See [`JOIN_DEPTH_CREATE`].
pub const JOIN_DEPTH_MESSAGE: usize = 4254;

/// How deep the parser builds what it reads: deep enough for any value
/// the server stringifies (a member of what was parsed) to be written in
/// full or found too deep. JSON.parse itself goes as deep as memory lets
/// it, and so does the parser, keeping one byte per level beyond this.
pub const BUILT_DEPTH: usize = STRINGIFY_DEPTH + 2;

/// From how many members an object being read finds a name through a hash
/// of the names (a name written again replaces its value in place).
const INDEXED_MEMBERS: usize = 16;

/// `JSON.parse(text)`: as deep as the text goes, and in time linear in its
/// length (JavaScriptCore's own is).
pub fn json_parse(text: &str) -> Parsed {
    let mut parser = JsonParser { text, b: text.as_bytes(), at: 0 };
    parser.space();
    let Ok(value) = parser.value() else {
        return Parsed::Invalid;
    };
    parser.space();
    if parser.at != parser.b.len() {
        return Parsed::Invalid;
    }
    Parsed::Value(value)
}

struct JsonParser<'a> {
    text: &'a str,
    b: &'a [u8],
    at: usize,
}

/// An array or an object the parser is inside of.
enum Open {
    Array(Vec<Json>),
    Object(Members),
}

/// An object's members as they are read, and the name whose value comes
/// next.
struct Members {
    list: Vec<(JsString, Json)>,
    index: Option<std::collections::HashMap<JsString, usize>>,
    name: JsString,
}

impl Members {
    fn add(&mut self, value: Json) {
        let name = std::mem::take(&mut self.name);
        if self.index.is_none() && self.list.len() >= INDEXED_MEMBERS {
            self.index = Some(self.list.iter().enumerate().map(|(i, (n, _))| (n.clone(), i)).collect());
        }
        let found = match &self.index {
            Some(index) => index.get(&name).copied(),
            None => self.list.iter().position(|(n, _)| *n == name),
        };
        match found {
            Some(at) => self.list[at].1 = value,
            None => {
                if let Some(index) = &mut self.index {
                    index.insert(name.clone(), self.list.len());
                }
                self.list.push((name, value));
            }
        }
    }
}

impl JsonParser<'_> {
    fn space(&mut self) {
        while matches!(self.b.get(self.at), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.at += 1;
        }
    }

    fn eat(&mut self, word: &str) -> Result<(), ()> {
        if self.b[self.at..].starts_with(word.as_bytes()) {
            self.at += word.len();
            Ok(())
        } else {
            Err(())
        }
    }

    /// A value, the parser at its first byte. Arrays and objects are
    /// followed with a stack of their own, not by recursion.
    fn value(&mut self) -> Result<Json, ()> {
        let mut open: Vec<Open> = Vec::new();
        loop {
            let mut value = match self.b.get(self.at) {
                Some(&c @ (b'[' | b'{')) => {
                    let array = c == b'[';
                    if open.len() >= BUILT_DEPTH {
                        self.skip()?;
                        Json::Deep { array }
                    } else {
                        self.at += 1;
                        self.space();
                        if array && self.b.get(self.at) == Some(&b']') {
                            self.at += 1;
                            Json::Array(Vec::new())
                        } else if !array && self.b.get(self.at) == Some(&b'}') {
                            self.at += 1;
                            Json::Object(Vec::new())
                        } else {
                            open.push(if array { Open::Array(Vec::new()) } else { Open::Object(Members { list: Vec::new(), index: None, name: self.name()? }) });
                            continue;
                        }
                    }
                }
                _ => self.scalar()?,
            };
            // The value goes into what holds it; then on to the next value,
            // or out of each array and object it ends.
            loop {
                let Some(top) = open.last_mut() else {
                    return Ok(value);
                };
                match top {
                    Open::Array(items) => items.push(value),
                    Open::Object(members) => members.add(value),
                }
                self.space();
                let closes = match (self.b.get(self.at), &mut *top) {
                    (Some(b','), Open::Array(_)) => false,
                    (Some(b','), Open::Object(members)) => {
                        self.at += 1;
                        self.space();
                        members.name = self.name()?;
                        break;
                    }
                    (Some(b']'), Open::Array(_)) | (Some(b'}'), Open::Object(_)) => true,
                    _ => return Err(()),
                };
                self.at += 1;
                if !closes {
                    self.space();
                    break;
                }
                value = match open.pop() {
                    Some(Open::Array(items)) => Json::Array(items),
                    Some(Open::Object(members)) => Json::Object(members.list),
                    None => return Err(()),
                };
            }
        }
    }

    /// A member's name and its colon, the parser at the opening quote.
    fn name(&mut self) -> Result<JsString, ()> {
        if self.b.get(self.at) != Some(&b'"') {
            return Err(());
        }
        let name = self.string()?;
        self.space();
        self.eat(":")?;
        self.space();
        Ok(name)
    }

    fn scalar(&mut self) -> Result<Json, ()> {
        match self.b.get(self.at) {
            Some(b'n') => self.eat("null").map(|_| Json::Null),
            Some(b't') => self.eat("true").map(|_| Json::Bool(true)),
            Some(b'f') => self.eat("false").map(|_| Json::Bool(false)),
            Some(b'"') => self.string().map(Json::String),
            Some(b'-' | b'0'..=b'9') => self.number(),
            _ => Err(()),
        }
    }

    /// An array or an object read through and checked, not kept: one byte
    /// for each level it is inside of.
    fn skip(&mut self) -> Result<(), ()> {
        let mut open: Vec<bool> = Vec::new();
        loop {
            match self.b.get(self.at) {
                Some(&c @ (b'[' | b'{')) => {
                    let array = c == b'[';
                    self.at += 1;
                    self.space();
                    if self.b.get(self.at) == Some(if array { &b']' } else { &b'}' }) {
                        self.at += 1;
                    } else {
                        open.push(array);
                        if !array {
                            self.name()?;
                        }
                        continue;
                    }
                }
                _ => {
                    self.scalar()?;
                }
            }
            loop {
                let Some(&array) = open.last() else {
                    return Ok(());
                };
                self.space();
                match self.b.get(self.at) {
                    Some(b',') => {
                        self.at += 1;
                        self.space();
                        if !array {
                            self.name()?;
                        }
                        break;
                    }
                    Some(b']') if array => {
                        self.at += 1;
                        open.pop();
                    }
                    Some(b'}') if !array => {
                        self.at += 1;
                        open.pop();
                    }
                    _ => return Err(()),
                }
            }
        }
    }

    fn number(&mut self) -> Result<Json, ()> {
        let start = self.at;
        let digits = |p: &mut Self| {
            let from = p.at;
            while matches!(p.b.get(p.at), Some(b'0'..=b'9')) {
                p.at += 1;
            }
            p.at - from
        };
        if self.b.get(self.at) == Some(&b'-') {
            self.at += 1;
        }
        match self.b.get(self.at) {
            Some(b'0') => self.at += 1,
            Some(b'1'..=b'9') => {
                digits(self);
            }
            _ => return Err(()),
        }
        if self.b.get(self.at) == Some(&b'.') {
            self.at += 1;
            if digits(self) == 0 {
                return Err(());
            }
        }
        if matches!(self.b.get(self.at), Some(b'e' | b'E')) {
            self.at += 1;
            if matches!(self.b.get(self.at), Some(b'+' | b'-')) {
                self.at += 1;
            }
            if digits(self) == 0 {
                return Err(());
            }
        }
        let text = std::str::from_utf8(&self.b[start..self.at]).map_err(|_| ())?;
        text.parse::<f64>().map(Json::Number).map_err(|_| ())
    }

    fn string(&mut self) -> Result<JsString, ()> {
        self.at += 1;
        let mut out: Vec<u16> = Vec::new();
        loop {
            let Some(&byte) = self.b.get(self.at) else {
                return Err(());
            };
            match byte {
                b'"' => {
                    self.at += 1;
                    return Ok(JsString(out));
                }
                0x00..=0x1f => return Err(()),
                b'\\' => {
                    self.at += 1;
                    let Some(&escape) = self.b.get(self.at) else {
                        return Err(());
                    };
                    self.at += 1;
                    let unit = match escape {
                        b'"' => b'"' as u16,
                        b'\\' => b'\\' as u16,
                        b'/' => b'/' as u16,
                        b'b' => 8,
                        b'f' => 12,
                        b'n' => 10,
                        b'r' => 13,
                        b't' => 9,
                        // A unit, which may be half of a pair or a lone surrogate.
                        b'u' => self.hex4()? as u16,
                        _ => return Err(()),
                    };
                    out.push(unit);
                }
                _ => {
                    // The text is a Rust string: a whole character at a
                    // time (`at` is on a character's first byte here).
                    let c = self.text.get(self.at..).and_then(|rest| rest.chars().next()).ok_or(())?;
                    let mut units = [0u16; 2];
                    out.extend_from_slice(c.encode_utf16(&mut units));
                    self.at += c.len_utf8();
                }
            }
        }
    }

    fn hex4(&mut self) -> Result<u32, ()> {
        let digits = self.b.get(self.at..self.at + 4).ok_or(())?;
        let text = std::str::from_utf8(digits).map_err(|_| ())?;
        if !text.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(());
        }
        self.at += 4;
        u32::from_str_radix(text, 16).map_err(|_| ())
    }
}

impl Json {
    /// `value.name` for an object; `undefined` (None) for anything else and
    /// for a name it does not have. (No object here has a prototype member
    /// of the names the server looks up: cmd, cwd, cols, rows, type, t,
    /// length.)
    pub fn get(&self, name: &str) -> Option<&Json> {
        match self {
            Json::Object(members) => members.iter().find(|(n, _)| n.is(name)).map(|(_, v)| v),
            _ => None,
        }
    }

    /// Whether this is the string `s`.
    pub fn is_str(&self, s: &str) -> bool {
        matches!(self, Json::String(text) if text.is(s))
    }

    /// ToBoolean.
    pub fn truthy(&self) -> bool {
        match self {
            Json::Null => false,
            Json::Bool(b) => *b,
            Json::Number(x) => !(*x == 0.0 || x.is_nan()),
            Json::String(s) => !s.is_empty(),
            Json::Array(_) | Json::Object(_) | Json::Deep { .. } => true,
        }
    }

    /// `Number(value)` (ToNumber); an array or an object through its
    /// toString, which throws [`NO_DEFAULT_VALUE`] for an object with a
    /// `toString` of its own, and [`STACK_OVERFLOW`] for arrays nested
    /// deeper than `join_depth` ([`JOIN_DEPTH_CREATE`]).
    pub fn to_number(&self, join_depth: usize) -> Result<f64, &'static str> {
        Ok(match self {
            Json::Null => 0.0,
            Json::Bool(b) => f64::from(u8::from(*b)),
            Json::Number(x) => *x,
            Json::String(s) => match s.to_str() {
                Some(s) => string_to_number(&s).unwrap_or(f64::NAN),
                None => f64::NAN,
            },
            Json::Array(_) | Json::Object(_) | Json::Deep { .. } => return Json::String(self.to_js_string(join_depth)?).to_number(join_depth),
        })
    }

    /// `String(value)` (ToString), as a template literal or `join` makes it:
    /// RangeError ([`STACK_OVERFLOW`]) for arrays nested deeper than
    /// `join_depth`.
    pub fn to_js_string(&self, join_depth: usize) -> Result<JsString, &'static str> {
        self.joined(0, join_depth)
    }

    /// ToString of a value `arrays` arrays deep in the join under way.
    fn joined(&self, arrays: usize, join_depth: usize) -> Result<JsString, &'static str> {
        Ok(match self {
            Json::Null => JsString::new("null"),
            Json::Bool(b) => JsString::new(if *b { "true" } else { "false" }),
            Json::Number(x) => JsString::new(&number_to_string(*x).unwrap_or_default()),
            Json::String(s) => s.clone(),
            Json::Array(items) => {
                if arrays >= join_depth {
                    return Err(STACK_OVERFLOW);
                }
                let mut out = Vec::new();
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        out.push(b',' as u16);
                    }
                    if *item != Json::Null {
                        out.extend(item.joined(arrays + 1, join_depth)?.0);
                    }
                }
                JsString(out)
            }
            // Only an array this deep inside arrays reaches one.
            Json::Deep { .. } => return Err(STACK_OVERFLOW),
            Json::Object(members) => {
                if members.iter().any(|(n, _)| n.is("toString")) {
                    return Err(NO_DEFAULT_VALUE);
                }
                JsString::new("[object Object]")
            }
        })
    }
}

/// `Number(s)` for a string (StringToNumber): white space around it,
/// nothing for 0, Infinity, 0x, 0o and 0b integers, or a decimal literal;
/// NaN for anything else. Always `Some`.
pub fn string_to_number(s: &str) -> Option<f64> {
    let t = trim(s);
    if t.is_empty() {
        return Some(0.0);
    }
    match t {
        "Infinity" | "+Infinity" => return Some(f64::INFINITY),
        "-Infinity" => return Some(f64::NEG_INFINITY),
        _ => {}
    }
    let b = t.as_bytes();
    if b.len() > 2 && b[0] == b'0' {
        let radix = match b[1] {
            b'x' | b'X' => 16,
            b'o' | b'O' => 8,
            b'b' | b'B' => 2,
            _ => 0,
        };
        if radix != 0 {
            let digits = &t[2..];
            if !digits.chars().all(|c| c.is_digit(radix)) {
                return Some(f64::NAN);
            }
            let mut number = 0.0f64;
            for c in digits.chars() {
                number = number * radix as f64 + c.to_digit(radix).unwrap() as f64;
            }
            if number >= MANTISSA_OVERFLOW {
                number = parse_int_overflow(digits, radix);
            }
            return Some(number);
        }
    }
    // [+-]? (digits [. digits?] | . digits) ([eE] [+-]? digits)?
    let mut i = 0;
    if matches!(b.first(), Some(b'+' | b'-')) {
        i += 1;
    }
    let int = b[i..].iter().take_while(|c| c.is_ascii_digit()).count();
    i += int;
    let mut frac = 0;
    if b.get(i) == Some(&b'.') {
        i += 1;
        frac = b[i..].iter().take_while(|c| c.is_ascii_digit()).count();
        i += frac;
    }
    if int + frac == 0 {
        return Some(f64::NAN);
    }
    if matches!(b.get(i), Some(b'e' | b'E')) {
        let mut j = i + 1;
        if matches!(b.get(j), Some(b'+' | b'-')) {
            j += 1;
        }
        let exp = b[j..].iter().take_while(|c| c.is_ascii_digit()).count();
        if exp == 0 {
            return Some(f64::NAN);
        }
        i = j + exp;
    }
    if i != b.len() {
        return Some(f64::NAN);
    }
    t.parse::<f64>().ok().or(Some(f64::NAN))
}

/// `JSON.stringify(value)`; RangeError ([`STACK_OVERFLOW`]) where arrays
/// and objects nest deeper than [`STRINGIFY_DEPTH`].
pub fn json_stringify(value: &Json) -> Result<String, &'static str> {
    json_stringify_inside(value, 0)
}

/// `JSON.stringify` of a value written inside `outer` arrays and objects
/// (`JSON.stringify({ t: value })` has it inside one).
pub fn json_stringify_inside(value: &Json, outer: usize) -> Result<String, &'static str> {
    let mut out = String::new();
    stringify(value, None, 0, outer, &mut out)?;
    Ok(out)
}

/// `JSON.stringify(value, null, indent)`, the value `level` deep already.
pub fn json_stringify_pretty(value: &Json, indent: &str, level: usize) -> Result<String, &'static str> {
    let mut out = String::new();
    stringify(value, Some(indent), level, level, &mut out)?;
    Ok(out)
}

/// An object's own keys in JavaScript's order: array indices first, in
/// numeric order, then the rest as they were made.
fn ordered(members: &[(JsString, Json)]) -> Vec<&(JsString, Json)> {
    let index = |name: &JsString| -> Option<u32> {
        let name = name.to_str()?;
        let canonical = name == "0" || (!name.starts_with('0') && !name.is_empty() && name.bytes().all(|b| b.is_ascii_digit()));
        canonical.then(|| name.parse::<u32>().ok()).flatten().filter(|n| *n != u32::MAX)
    };
    let mut list: Vec<&(JsString, Json)> = members.iter().filter(|(n, _)| index(n).is_some()).collect();
    list.sort_by_key(|(n, _)| index(n));
    list.extend(members.iter().filter(|(n, _)| index(n).is_none()));
    list
}

/// The value written at `level` (for the indent), `depth` arrays and
/// objects deep.
fn stringify(value: &Json, indent: Option<&str>, level: usize, depth: usize, out: &mut String) -> Result<(), &'static str> {
    if matches!(value, Json::Array(_) | Json::Object(_) | Json::Deep { .. }) && depth >= STRINGIFY_DEPTH {
        return Err(STACK_OVERFLOW);
    }
    let newline = |out: &mut String, level: usize| {
        if let Some(indent) = indent {
            out.push('\n');
            for _ in 0..level {
                out.push_str(indent);
            }
        }
    };
    match value {
        Json::Null => out.push_str("null"),
        Json::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Json::Number(x) => out.push_str(&json_number(*x).unwrap_or_default()),
        Json::String(s) => out.push_str(&s.json()),
        // Deeper than anything written: the check above has thrown.
        Json::Deep { .. } => return Err(STACK_OVERFLOW),
        Json::Array(items) => {
            if items.is_empty() {
                out.push_str("[]");
                return Ok(());
            }
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                newline(out, level + 1);
                stringify(item, indent, level + 1, depth + 1, out)?;
            }
            newline(out, level);
            out.push(']');
        }
        Json::Object(members) => {
            if members.is_empty() {
                out.push_str("{}");
                return Ok(());
            }
            out.push('{');
            for (i, (name, item)) in ordered(members).into_iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                newline(out, level + 1);
                out.push_str(&name.json());
                out.push(':');
                if indent.is_some() {
                    out.push(' ');
                }
                stringify(item, indent, level + 1, depth + 1, out)?;
            }
            newline(out, level);
            out.push('}');
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testdata::{self, bytes, double, list, text};

    #[test]
    fn trim_is_javascripts() {
        let data = testdata::js();
        for case in list(&data, "trim") {
            assert_eq!(trim(text(&case[0])), text(&case[1]), "trim {:?}", case[0]);
            assert_eq!(trim_end(text(&case[0])), text(&case[2]), "trimEnd {:?}", case[0]);
        }
    }

    #[test]
    fn parse_int_is_javascripts() {
        let data = testdata::js();
        let mut declined = 0;
        for case in list(&data, "parseInt") {
            match parse_int(text(&case[0])) {
                Some(x) => assert_eq!(testdata::shown(x), text(&case[1]), "parseInt({:?})", case[0]),
                None => declined += 1,
            }
        }
        assert!(declined < 200, "{declined} declined");
    }

    #[test]
    fn number_to_string_is_javascripts() {
        let data = testdata::js();
        let mut declined = 0;
        for case in list(&data, "numberToString") {
            let x = double(&case[0]);
            match number_to_string(x) {
                Some(s) => {
                    assert_eq!(s, text(&case[1]), "String({x:e})");
                    assert_eq!(json_number(x).unwrap(), text(&case[2]), "JSON.stringify({x:e})");
                }
                None => declined += 1,
            }
        }
        // Shortest forms of more than 15 digits: random doubles have 17.
        assert!(declined < 900, "{declined} declined");
    }

    #[test]
    fn json_string_is_javascripts() {
        let data = testdata::js();
        for case in list(&data, "jsonString") {
            assert_eq!(json_string(text(&case[0])), text(&case[1]));
        }
    }

    #[test]
    fn decode_uri_component_is_javascripts() {
        let data = testdata::js();
        for case in list(&data, "decodeURIComponent") {
            let expected = case[1].as_str().map(str::to_string);
            assert_eq!(decode_uri_component(text(&case[0])), expected, "decodeURIComponent({:?})", case[0]);
        }
    }

    #[test]
    fn search_params_are_javascripts() {
        let data = testdata::js();
        for case in list(&data, "searchParams") {
            let expected: Vec<(String, String)> = case[1].as_array().unwrap().iter().map(|p| (text(&p[0]).to_string(), text(&p[1]).to_string())).collect();
            assert_eq!(search_params(text(&case[0])), expected, "URLSearchParams({:?})", case[0]);
        }
    }

    #[test]
    fn text_decode_is_javascripts() {
        let data = testdata::js();
        for case in list(&data, "textDecode") {
            assert_eq!(text_decode(&bytes(&case[0])), text(&case[1]), "decode {}", text(&case[0]));
        }
        for case in list(&data, "streamDecode") {
            let mut decoder = StreamDecoder::default();
            let chunks = case[0].as_array().unwrap();
            let outputs = case[1].as_array().unwrap();
            for (chunk, output) in chunks.iter().zip(outputs) {
                assert_eq!(decoder.decode(&bytes(chunk)), text(output), "stream {:?}", case[0]);
            }
            assert_eq!(decoder.finish(), text(&case[2]), "flush {:?}", case[0]);
        }
    }

    #[test]
    fn json_parse_is_javascripts() {
        let data = testdata::js();
        for case in list(&data, "jsonParse") {
            match json_parse(text(&case[0])) {
                Parsed::Value(value) => assert_eq!(json_stringify(&value).ok().as_deref(), case[1].as_str(), "JSON.parse({:?})", case[0]),
                Parsed::Invalid => assert!(case[1].is_null(), "JSON.parse({:?}) does not throw", case[0]),
            }
        }
    }

    /// Runs `f` on a thread with the server's stack (values 40000 deep are
    /// written and dropped by recursion).
    fn deep_stack(f: impl FnOnce() + Send + 'static) {
        std::thread::Builder::new().stack_size(512 << 20).spawn(f).unwrap().join().unwrap();
    }

    fn arrays(depth: usize, inner: &str) -> String {
        format!("{}{inner}{}", "[".repeat(depth), "]".repeat(depth))
    }

    #[test]
    fn an_object_of_many_members_is_read_in_linear_time() {
        // 200k members, half of them written twice: quadratic, this took
        // minutes (100k took 41 s); JavaScriptCore takes a tenth of one.
        let mut text = String::from("{");
        for i in 0..100_000 {
            text.push_str(&format!("\"k{i}\":{i},\"{i}\":{i},"));
        }
        for i in 0..100_000 {
            text.push_str(&format!("\"k{i}\":-{i},"));
        }
        text.push_str("\"type\":\"ping\"}");
        let started = std::time::Instant::now();
        let Parsed::Value(value) = json_parse(&text) else { panic!("parsed") };
        let took = started.elapsed();
        assert!(took < std::time::Duration::from_secs(2), "{took:?}");
        let Json::Object(members) = &value else { panic!("an object") };
        // A name written twice keeps its first place and its last value.
        assert_eq!(members.len(), 200_001);
        assert_eq!(members[0], (JsString::new("k0"), Json::Number(-0.0)));
        assert_eq!(members[2], (JsString::new("k1"), Json::Number(-1.0)));
        assert!(value.get("type").is_some_and(|t| t.is_str("ping")));
        // Index names first, in order, as JavaScript lists them.
        let written = json_stringify(&value).unwrap();
        assert!(written.starts_with("{\"0\":0,\"1\":1,"), "{}", &written[..40]);
        assert!(started.elapsed() < std::time::Duration::from_secs(4), "{:?}", started.elapsed());
    }

    #[test]
    fn json_nested_deeper_than_javascript_writes_it() {
        deep_stack(|| {
            for depth in [3_000, 50_000, 2_000_000] {
                assert!(matches!(json_parse(&arrays(depth, "")), Parsed::Value(Json::Array(_))), "{depth}");
                assert_eq!(json_parse(&format!("{}{}", "[".repeat(depth), "]".repeat(depth - 1))), Parsed::Invalid, "{depth}");
                assert_eq!(json_parse(&arrays(depth, "1,")), Parsed::Invalid, "{depth}");
                let objects = format!("{}1{}", "{\"a\":".repeat(depth), "}".repeat(depth));
                assert!(matches!(json_parse(&objects), Parsed::Value(Json::Object(_))), "{depth}");
            }
            // JSON.stringify: 40000 deep, the value counting as one.
            let parse = |text: &str| match json_parse(text) {
                Parsed::Value(value) => value,
                Parsed::Invalid => panic!("invalid"),
            };
            let ok = parse(&arrays(STRINGIFY_DEPTH, "1"));
            assert_eq!(json_stringify(&ok).unwrap(), arrays(STRINGIFY_DEPTH, "1"));
            assert_eq!(json_stringify(&parse(&arrays(STRINGIFY_DEPTH + 1, ""))), Err(STACK_OVERFLOW));
            assert_eq!(json_stringify_inside(&parse(&arrays(STRINGIFY_DEPTH - 1, "")), 1).unwrap(), arrays(STRINGIFY_DEPTH - 1, ""));
            assert_eq!(json_stringify_inside(&parse(&arrays(STRINGIFY_DEPTH, "")), 1), Err(STACK_OVERFLOW));
            let empty_objects = |depth: usize| format!("{}{{}}{}", "{\"a\":".repeat(depth - 1), "}".repeat(depth - 1));
            assert!(json_stringify(&parse(&empty_objects(STRINGIFY_DEPTH))).is_ok());
            assert_eq!(json_stringify(&parse(&empty_objects(STRINGIFY_DEPTH + 1))), Err(STACK_OVERFLOW));
            // A member of a value parsed deeper still is written in full.
            let member = parse(&format!("{{\"cmd\":{}}}", arrays(STRINGIFY_DEPTH, "\"x\"")));
            assert_eq!(json_stringify(member.get("cmd").unwrap()).unwrap(), arrays(STRINGIFY_DEPTH, "\"x\""));
            let member = parse(&format!("{{\"cmd\":{}}}", arrays(STRINGIFY_DEPTH + 1, "\"x\"")));
            assert_eq!(json_stringify(member.get("cmd").unwrap()), Err(STACK_OVERFLOW));
            // String() of arrays: as deep as the handler's stack lets it;
            // an object stops it.
            for depth in [JOIN_DEPTH_CREATE, JOIN_DEPTH_MESSAGE] {
                assert_eq!(parse(&arrays(depth, "7")).to_number(depth), Ok(7.0));
                assert_eq!(parse(&arrays(depth + 1, "7")).to_number(depth), Err(STACK_OVERFLOW));
                assert_eq!(parse(&arrays(depth + 1, "{}")).to_js_string(depth), Err(STACK_OVERFLOW));
            }
            let objects = format!("{}1{}", "{\"a\":".repeat(60_000), "}".repeat(60_000));
            let behind_an_object = parse(&format!("[{objects}]"));
            assert_eq!(behind_an_object.to_js_string(JOIN_DEPTH_CREATE).unwrap().lossy(), "[object Object]");
            let deepest = parse(&arrays(2_000_000, ""));
            assert!(deepest.truthy());
            assert_eq!(deepest.to_number(JOIN_DEPTH_MESSAGE), Err(STACK_OVERFLOW));
            assert_eq!(json_stringify(&deepest), Err(STACK_OVERFLOW));
        });
    }

    #[test]
    fn to_number_is_javascripts() {
        let data = testdata::js();
        for case in list(&data, "toNumber") {
            if let Some(x) = string_to_number(text(&case[0])) {
                assert_eq!(testdata::shown(x), text(&case[1]), "Number({:?})", case[0]);
            }
        }
    }
}
