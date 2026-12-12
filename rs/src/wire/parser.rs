//! uWebSockets' HTTP/1.1 request parser (bun's fork, `HttpParser.h` and
//! `ChunkedEncoding.h` of bun 1.4.5), as Bun.serve configures it.
//!
//! Bun.serve runs it with `requireHostHeader`, no strict method validation,
//! no insecure or lenient parsing, no custom `Expect` handling, no
//! `maxHeaderSize` (so no per-field 431 accounting) and no request trailers:
//!
//! * a request line is a method of ASCII letters and `-`, one space, a target
//!   that starts with `/` (or any target after `CONNECT`, or an absolute
//!   `http://` / `https://` target), one space and exactly `HTTP/1.1` or
//!   `HTTP/1.0`, then CRLF. A byte other than a letter or `-` in the method is
//!   a 400, a byte at or above 0x80 there a 505 where C's `char` is signed
//!   and a 400 where it is not ([`UNSIGNED_CHAR`]), a wrong version a 505, a
//!   target that is none of those a 400 (an HTTP/2 preface too);
//! * a header field is a token, `:` right after it, and a value of any bytes
//!   but the controls other than TAB, ending in CRLF (a bare CR is a 400);
//!   values lose their leading and trailing spaces and tabs; more than 198
//!   fields is a 431, a head of more than 16 KiB (read whole, or put together
//!   from reads) a 431;
//! * `Content-Length` fields must all be the same digits (at most 18 of them,
//!   under 2^59), `Transfer-Encoding` must end in `chunked` and name nothing
//!   else, and not come with `Content-Length` or HTTP/1.0; a 1.1 request
//!   needs a `Host` field (an empty one will do);
//! * chunk sizes are hex digits (14 at most), extensions are any bytes above
//!   0x20 after a `;`, 16 KiB at most per chunk (413), lines end in CRLF and
//!   so does each chunk; the last chunk (`0`) is followed by CRLF and nothing
//!   else: a trailer field is a 400, after the body went to the handler;
//! * `Connection: close` (a `close` item of a `Connection` field) and HTTP/1.0
//!   end the connection after that request; what follows on it is ignored.
//!
//! The handler is told of a request when its head is complete and of its
//! body as it comes, a last empty piece ending it (also when there is none),
//! all in the order of the bytes, several requests in one read included.
//! What the handler answers ([`Flow::Stop`]) stops the parse where it is: the
//! caller learns where the unparsed rest of the read starts and, for a
//! request, what to do about its body before parsing on ([`Parser::resume`]).

/// The largest head a connection buffers across reads, and the largest a
/// single read may hold (bun's `BUN_DEFAULT_MAX_HTTP_HEADER_SIZE`).
pub const MAX_FALLBACK_SIZE: usize = 16 * 1024;
/// `UWS_HTTP_MAX_HEADERS_COUNT - 2`: the fields a head may have.
pub const MAX_HEADER_FIELDS: usize = 198;
/// Chunk-extension bytes allowed per chunk (llhttp's limit).
pub const MAX_CHUNK_EXTENSION_SIZE: u64 = 16 * 1024;

const STATE_HAS_SIZE: u64 = 1 << 63;
const STATE_IS_CHUNKED: u64 = 1 << 62;
const STATE_IS_CHUNKED_EXTENSION: u64 = 1 << 61;
const STATE_WAITING_FOR_LF: u64 = 1 << 60;
const STATE_HAS_HEXDIG: u64 = 1 << 59;
const STATE_SIZE_MASK: u64 = !(STATE_HAS_SIZE | STATE_IS_CHUNKED | STATE_IS_CHUNKED_EXTENSION | STATE_WAITING_FOR_LF | STATE_HAS_HEXDIG);
const STATE_IS_ERROR: u64 = !0;
const STATE_SIZE_OVERFLOW: u64 = 0x1F << 54;
const STATE_IS_TRAILER_OVERFLOW: u64 = !STATE_IS_CHUNKED_EXTENSION;
const STATE_IS_CHUNK_TERMINATOR_ERROR: u64 = !STATE_WAITING_FOR_LF;

fn chunk_size(state: u64) -> u64 {
    state & STATE_SIZE_MASK
}

fn is_parsing_chunked(state: u64) -> bool {
    state & !STATE_SIZE_MASK != 0
}

fn is_invalid_chunked(state: u64) -> bool {
    state == STATE_IS_ERROR || state == STATE_IS_TRAILER_OVERFLOW || state == STATE_IS_CHUNK_TERMINATOR_ERROR
}

/// A chunk-size line: hex digits, then an extension, then CRLF.
fn consume_hex_number(data: &mut &[u8], mut state: u64, ext: &mut u64) -> u64 {
    if state & STATE_WAITING_FOR_LF != 0 {
        if data.is_empty() {
            return state;
        }
        if data[0] != b'\n' || state & STATE_HAS_HEXDIG == 0 {
            return STATE_IS_ERROR;
        }
        *data = &data[1..];
        return ((state & !(STATE_WAITING_FOR_LF | STATE_IS_CHUNKED_EXTENSION | STATE_HAS_HEXDIG)) + 2) | STATE_HAS_SIZE | STATE_IS_CHUNKED;
    }
    if state & (STATE_IS_CHUNKED_EXTENSION | STATE_HAS_HEXDIG) == 0 {
        *ext = 0;
    }
    let mut p = 0;
    let d = *data;
    if state & STATE_IS_CHUNKED_EXTENSION == 0 {
        while p < d.len() {
            let c = d[p];
            if c <= 32 || c == b';' {
                break;
            }
            let f = u32::from(c | 0x20);
            let n = if f.wrapping_sub(u32::from(b'0')) < 10 {
                f - u32::from(b'0')
            } else if f.wrapping_sub(u32::from(b'a')) < 6 {
                f - u32::from(b'a') + 10
            } else {
                return STATE_IS_ERROR;
            };
            if chunk_size(state) & STATE_SIZE_OVERFLOW != 0 {
                return STATE_IS_ERROR;
            }
            state = ((state & STATE_SIZE_MASK) * 16 + u64::from(n)) | STATE_IS_CHUNKED | STATE_HAS_HEXDIG;
            p += 1;
        }
    }
    while p < d.len() {
        let c = d[p];
        if c == b'\n' {
            return STATE_IS_ERROR;
        }
        p += 1;
        if c == b'\r' {
            if p == d.len() {
                *data = &d[p..];
                return state | STATE_WAITING_FOR_LF;
            }
            if d[p] != b'\n' || state & STATE_HAS_HEXDIG == 0 {
                return STATE_IS_ERROR;
            }
            p += 1;
            *data = &d[p..];
            return ((state & !(STATE_IS_CHUNKED_EXTENSION | STATE_HAS_HEXDIG)) + 2) | STATE_HAS_SIZE | STATE_IS_CHUNKED;
        }
        if c <= 32 {
            return STATE_IS_ERROR;
        }
        state |= STATE_IS_CHUNKED_EXTENSION;
        *ext += 1;
    }
    *data = &d[p..];
    state
}

fn dec_chunk_size(state: &mut u64, by: u64) {
    *state = (*state & !STATE_SIZE_MASK) | (chunk_size(*state) - by);
}

/// The next piece of a chunked body: `Some(&[])` for its end, `None` when
/// the bytes are used up or wrong (the state says which).
fn next_chunk<'a>(data: &mut &'a [u8], state: &mut u64, ext: &mut u64) -> Option<&'a [u8]> {
    while !data.is_empty() {
        if *state & STATE_IS_CHUNKED == 0 && *state & STATE_HAS_SIZE != 0 && chunk_size(*state) != 0 {
            // The CRLF after the last chunk.
            while !data.is_empty() && chunk_size(*state) != 0 {
                let expected = if chunk_size(*state) & 1 != 0 { b'\n' } else { b'\r' };
                if data[0] != expected {
                    *state = STATE_IS_ERROR;
                    return None;
                }
                *data = &data[1..];
                dec_chunk_size(state, 1);
                if chunk_size(*state) == 0 {
                    *state = 0;
                    return None;
                }
            }
            continue;
        }
        if *state & STATE_HAS_SIZE == 0 {
            *state = consume_hex_number(data, *state, ext);
            if is_invalid_chunked(*state) {
                return None;
            }
            if *state & STATE_HAS_SIZE != 0 && chunk_size(*state) == 2 {
                *state = 2 | STATE_HAS_SIZE;
                return Some(&[]);
            }
            if *state & STATE_HAS_SIZE == 0 {
                return None;
            }
            continue;
        }
        let remaining = chunk_size(*state);
        let d = *data;
        if d.len() as u64 >= remaining {
            let remaining = remaining as usize;
            let mut emit: Option<&'a [u8]> = None;
            match remaining {
                0 => {}
                1 => {
                    if d[0] != b'\n' {
                        *state = STATE_IS_CHUNK_TERMINATOR_ERROR;
                        return None;
                    }
                }
                _ => {
                    if remaining > 2 {
                        emit = Some(&d[..remaining - 2]);
                    }
                    if d[remaining - 2] != b'\r' || d[remaining - 1] != b'\n' {
                        *state = STATE_IS_CHUNK_TERMINATOR_ERROR;
                        return None;
                    }
                }
            }
            *data = &d[remaining..];
            *state = STATE_IS_CHUNKED;
            if let Some(emit) = emit {
                return Some(emit);
            }
            continue;
        }
        let size = chunk_size(*state);
        let len = d.len();
        let mut emit: &'a [u8] = &[];
        if size > 2 {
            let maximal = (size - 2) as usize;
            if len > maximal {
                emit = &d[..maximal];
                let terminator = len - maximal;
                if terminator >= 1 && d[maximal] != b'\r' {
                    *state = STATE_IS_CHUNK_TERMINATOR_ERROR;
                    return None;
                }
                if terminator >= 2 && d[maximal + 1] != b'\n' {
                    *state = STATE_IS_CHUNK_TERMINATOR_ERROR;
                    return None;
                }
            } else {
                emit = d;
            }
        } else if size == 2 {
            if len >= 1 && d[0] != b'\r' || len >= 2 && d[1] != b'\n' {
                *state = STATE_IS_CHUNK_TERMINATOR_ERROR;
                return None;
            }
        } else if size == 1 && d[0] != b'\n' {
            *state = STATE_IS_CHUNK_TERMINATOR_ERROR;
            return None;
        }
        dec_chunk_size(state, len as u64);
        *state |= STATE_IS_CHUNKED;
        *data = &d[len..];
        return if emit.is_empty() { None } else { Some(emit) };
    }
    None
}

/// A request head as the parser hands it on.
#[derive(Debug)]
pub struct RawRequest<'a> {
    /// The method as written (letters and `-`).
    pub method: &'a [u8],
    /// The request target as written.
    pub target: &'a [u8],
    /// HTTP/1.0.
    pub ancient: bool,
    /// The request line was `CONNECT`'s (authority-form or not).
    pub connect: bool,
    /// Field names as written, values without their leading and trailing
    /// spaces and tabs, in order.
    pub headers: Vec<(&'a [u8], &'a [u8])>,
    /// The request declared a body (Transfer-Encoding, or a Content-Length
    /// that is not 0).
    pub has_body: bool,
    /// The connection closes after this request (it is HTTP/1.0, it or one
    /// before it said `Connection: close`).
    pub closes: bool,
}

impl RawRequest<'_> {
    /// The first field of that name (ASCII case ignored), as uWS's
    /// `getHeader` gives it.
    pub fn header(&self, name: &[u8]) -> Option<&[u8]> {
        self.headers.iter().find(|(n, _)| n.eq_ignore_ascii_case(name)).map(|(_, v)| *v)
    }

    /// The URL the router matches: the target up to its `?`, an absolute
    /// target cut to its path (`/` without one).
    pub fn url_for_routing(&self) -> &[u8] {
        let q = self.target.iter().position(|&b| b == b'?').unwrap_or(self.target.len());
        let url = &self.target[..q];
        if !url.is_empty() && url[0] != b'/' {
            let scheme = if url.len() >= 7 && url[..7].eq_ignore_ascii_case(b"http://") {
                7
            } else if url.len() >= 8 && url[..8].eq_ignore_ascii_case(b"https://") {
                8
            } else {
                0
            };
            if scheme != 0 {
                return match url[scheme..].iter().position(|&b| b == b'/') {
                    Some(i) => &url[scheme + i..],
                    None => b"/",
                };
            }
        }
        url
    }

    /// llhttp's grammar for one `Connection` value: `token` is a whole item
    /// (spaces and tabs around it skipped); a control byte or DEL ends the
    /// list unmatched.
    fn field_has_token(value: &[u8], token: &[u8]) -> bool {
        let mut p = 0;
        while p < value.len() {
            while p < value.len() && (value[p] == b' ' || value[p] == b'\t') {
                p += 1;
            }
            if value.len() - p >= token.len() && value[p..p + token.len()].eq_ignore_ascii_case(token) {
                let mut after = p + token.len();
                while after < value.len() && (value[after] == b' ' || value[after] == b'\t') {
                    after += 1;
                }
                // The trimmed value is followed by CR on the wire.
                if after == value.len() || value[after] == b',' {
                    return true;
                }
            }
            while p < value.len() && value[p] != b',' {
                if (value[p] < b' ' && value[p] != b'\t') || value[p] == 0x7f {
                    return false;
                }
                p += 1;
            }
            if p < value.len() {
                p += 1;
            }
        }
        false
    }

    /// A `close` item in a `Connection` field (Bun.serve does not read
    /// `Proxy-Connection`).
    pub fn has_connection_close(&self) -> bool {
        self.headers.iter().any(|(n, v)| n.eq_ignore_ascii_case(b"connection") && Self::field_has_token(v, b"close"))
    }
}

#[derive(Default)]
struct TransferEncoding {
    has: bool,
    chunked: bool,
    invalid: bool,
    multiple_codings: bool,
}

fn transfer_encoding(headers: &[(&[u8], &[u8])]) -> TransferEncoding {
    let mut te = TransferEncoding::default();
    let mut seen_any = false;
    for (name, value) in headers {
        if !name.eq_ignore_ascii_case(b"transfer-encoding") {
            continue;
        }
        te.has = true;
        if te.chunked {
            te.invalid = true;
        }
        let mut pos = 0;
        while pos < value.len() {
            while pos < value.len() && (value[pos] == b' ' || value[pos] == b'\t') {
                pos += 1;
            }
            let start = pos;
            while pos < value.len() && value[pos] != b',' {
                pos += 1;
            }
            let mut end = pos;
            while end > start && (value[end - 1] == b' ' || value[end - 1] == b'\t') {
                end -= 1;
            }
            if end > start {
                if te.chunked {
                    te.invalid = true;
                }
                if seen_any {
                    te.multiple_codings = true;
                }
                seen_any = true;
                te.chunked = value[start..end].eq_ignore_ascii_case(b"chunked");
            }
            if pos < value.len() && value[pos] == b',' {
                pos += 1;
            }
        }
    }
    te
}

/// `toUnsignedInteger`: digits only, 18 at most.
fn to_unsigned(s: &[u8]) -> u64 {
    if s.len() > 18 {
        return u64::MAX;
    }
    let mut v = 0u64;
    for &c in s {
        if !c.is_ascii_digit() {
            return u64::MAX;
        }
        v = v * 10 + u64::from(c - b'0');
    }
    v
}

enum Line {
    Ok {
        pos: usize,
        method: (usize, usize),
        target: (usize, usize),
        ancient: bool,
        connect: bool,
    },
    Short,
    Error(u16),
}

/// 1 for `http://` or `https://` (the first four letters in any case), 0
/// for anything else, -1 while fewer than nine bytes are there to tell.
fn http_prefix(buf: &[u8], p: usize, end: usize) -> i32 {
    if p + 8 >= end {
        return -1;
    }
    let first = &buf[p..p + 4];
    if first.iter().any(|&b| b & 0x80 != 0) {
        return 0;
    }
    if first.iter().map(|&b| b | 0x20).eq(b"http".iter().copied()) {
        if &buf[p + 4..p + 7] == b"://" {
            return 1;
        }
        let last = &buf[p + 4..p + 8];
        return i32::from(last == b"s://" || last == b"S://");
    }
    0
}

fn is_method_char(c: u8) -> bool {
    c.is_ascii_alphabetic() || c == b'-'
}

/// Whether C's plain `char` is unsigned on the platform this is built for,
/// as it is for the uWS bun is built with there: unsigned on Linux's arm64,
/// signed on x64, on macOS's arm64 and on Windows (Rust's `c_char` follows
/// the platform's C ABI). `consumeRequestLine` compares a method's bytes as
/// `char`: where it is signed, a byte at or above 0x80 ends the method (and
/// the request is a 505, as no space follows); where it is unsigned, it is
/// a byte of the method that is not a letter (a 400): as bun 1.4.5 answers
/// on linux-x64 and on linux-arm64 (rs/parity/wire.ts, `unsignedChar`).
pub const UNSIGNED_CHAR: bool = std::ffi::c_char::MIN == 0;

/// `consumeRequestLine`. `buf` has the sentinel CR at `end`, then `a`.
fn request_line(buf: &[u8], start: usize, end: usize, unsigned_char: bool) -> Line {
    let mut p = start;
    // `data[0] > 32` of a `char`: where it is signed, bytes at or above 0x80
    // end the method.
    while (if unsigned_char { i32::from(buf[p]) } else { i32::from(buf[p] as i8) }) > 32 {
        if !is_method_char(buf[p]) {
            return Line::Error(400);
        }
        p += 1;
    }
    if p == start {
        return Line::Error(400);
    }
    let is_http_method = buf[p] == b' ' && buf[p + 1] == b'/';
    if !is_http_method && p - start == 3 && buf[p] == b' ' && buf[p + 1] == b'*' && &buf[start..start + 3] == b"PRI" {
        const PREFACE: &[u8] = b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n";
        let have = end - start;
        if have < 24 {
            return if buf[start..end] == PREFACE[..have] { Line::Short } else { Line::Error(400) };
        }
        return Line::Error(400);
    }
    let is_connect = !is_http_method && p - start == 7 && buf[p] == b' ' && &buf[start..p] == b"CONNECT";
    let is_proxy = !is_http_method && !is_connect && buf[p] == b' ' && http_prefix(buf, p + 1, end) == 1;
    if is_http_method || is_connect || is_proxy {
        let method = (start, p);
        p += 1;
        let target_start = p;
        while buf[p] > 32 {
            p += 1;
        }
        let target = (target_start, p);
        let next = p + 11;
        const V11: &[u8] = b" HTTP/1.1\r\n";
        const V10: &[u8] = b" HTTP/1.0\r\n";
        if next >= end {
            let n = 11.min(end - p);
            if buf[p..p + n] == V11[..n] || buf[p..p + n] == V10[..n] {
                return Line::Short;
            }
            return Line::Error(505);
        }
        if &buf[p..next] == V11 {
            return Line::Ok {
                pos: next,
                method,
                target,
                ancient: false,
                connect: is_connect,
            };
        }
        if &buf[p..next] == V10 {
            return Line::Ok {
                pos: next,
                method,
                target,
                ancient: true,
                connect: is_connect,
            };
        }
        return Line::Error(505);
    }
    if buf[p] == b'\r' {
        return if p < end { Line::Error(400) } else { Line::Short };
    }
    if buf[p] == b' ' {
        return match http_prefix(buf, p + 1, end) {
            -1 => {
                if buf[p + 1..end].iter().any(|&b| b <= 32) {
                    Line::Error(400)
                } else {
                    Line::Short
                }
            }
            _ => Line::Error(400),
        };
    }
    Line::Error(505)
}

fn is_field_name_byte(c: u8) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, b'-' | b'~' | b'|' | b'`' | b'_' | b'^' | b'.' | b'+' | b'*' | b'!' | b'#' | b'$' | b'%' | b'&' | b'\'')
}

enum Head<'a> {
    Ok(usize, RawRequest<'a>),
    Short,
    Error(u16),
}

fn trim(mut v: &[u8]) -> &[u8] {
    while let [rest @ .., b' ' | b'\t'] = v {
        v = rest;
    }
    while let [b' ' | b'\t', rest @ ..] = v {
        v = rest;
    }
    v
}

/// `getHeaders`: one head from `buf[start..end]`.
fn get_headers(buf: &[u8], start: usize, end: usize, unsigned_char: bool) -> Head<'_> {
    let (mut p, method, target, ancient, connect) = match request_line(buf, start, end, unsigned_char) {
        Line::Ok {
            pos,
            method,
            target,
            ancient,
            connect,
        } => (pos, method, target, ancient, connect),
        Line::Short => return Head::Short,
        Line::Error(status) => return Head::Error(status),
    };
    let mut req = RawRequest {
        method: &buf[method.0..method.1],
        target: &buf[target.0..target.1],
        ancient,
        connect,
        headers: Vec::new(),
        has_body: false,
        closes: false,
    };
    if p + 2 > end {
        return Head::Short;
    }
    if buf[p] == b'\r' && buf[p + 1] == b'\n' {
        return Head::Ok(p + 2 - start, req);
    }
    for _ in 0..MAX_HEADER_FIELDS {
        let key_start = p;
        while is_field_name_byte(buf[p]) {
            p += 1;
        }
        if buf[p] != b':' {
            return if p == end { Head::Short } else { Head::Error(400) };
        }
        if p == key_start {
            return Head::Error(400);
        }
        let key = &buf[key_start..p];
        p += 1;
        let value_start = p;
        loop {
            while buf[p] > 31 {
                p += 1;
            }
            if buf[p] != b'\r' {
                if buf[p] == b'\t' {
                    p += 1;
                    continue;
                }
                return Head::Error(400);
            }
            break;
        }
        if end - p < 2 {
            return Head::Short;
        }
        if buf[p + 1] != b'\n' {
            // A bare CR ends the value.
            return Head::Error(400);
        }
        req.headers.push((key, trim(&buf[value_start..p])));
        p += 2;
        if buf[p] == b'\r' {
            if buf[p + 1] == b'\n' {
                return Head::Ok(p + 2 - start, req);
            }
            return if p + 1 < end { Head::Error(400) } else { Head::Short };
        }
    }
    Head::Error(431)
}

/// What a handler wants of the parse.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Flow {
    Continue,
    Stop,
}

/// uWS's requestHandler and dataHandler.
pub trait Sink {
    fn request(&mut self, req: &RawRequest<'_>) -> Flow;
    fn data(&mut self, chunk: &[u8], fin: bool) -> Flow;
}

/// What to do about the body of a request whose handler stopped the parse.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BodySetup {
    /// `CONNECT`: what follows is tunnel data, never a request.
    Connect,
    Chunked,
    /// Content-Length (the count is kept).
    Length,
    /// No body: the handler hears its (empty) end.
    None,
}

/// What a read did.
#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    /// All of it is consumed (some may wait in the head buffer).
    Done,
    /// The connection gets this error page (400, 413, 431 or 505) and closes.
    Error(u16),
    /// A handler stopped the parse; the unparsed rest of the read starts at
    /// `at`. After a request, `setup` says what its body is.
    Stopped { at: usize, setup: Option<BodySetup> },
}

/// One connection's parser state.
#[derive(Default)]
pub struct Parser {
    fallback: Vec<u8>,
    remaining: u64,
    /// A request asked for the connection to close (HTTP/1.0, `Connection:
    /// close`), or the server latched it: later bytes are ignored.
    pub saw_connection_close: bool,
    /// A `CONNECT` request was dispatched: later bytes are its data.
    pub is_connect_request: bool,
    chunk_extensions: u64,
    /// C's `char` is unsigned ([`UNSIGNED_CHAR`] where the server runs).
    unsigned_char: bool,
}

enum Fence {
    Done(usize),
    Error(u16),
    Stopped { at: usize, setup: Option<BodySetup> },
}

enum Body {
    Return(Outcome),
    Continue(usize),
}

fn padded(data: &[u8]) -> Vec<u8> {
    let mut buf = Vec::with_capacity(data.len() + 32);
    buf.extend_from_slice(data);
    buf.push(b'\r');
    buf.push(b'a');
    buf.resize(data.len() + 32, 0);
    buf
}

impl Parser {
    /// A parser as bun's uWS on this platform has it.
    pub fn new() -> Parser {
        Parser::with_unsigned_char(UNSIGNED_CHAR)
    }

    /// A parser as bun's uWS has it where C's `char` is unsigned or not.
    pub fn with_unsigned_char(unsigned_char: bool) -> Parser {
        Parser { unsigned_char, ..Parser::default() }
    }

    /// Whether part of a head waits for more bytes.
    pub fn has_partial_head(&self) -> bool {
        !self.fallback.is_empty()
    }

    /// Whether a body is still coming.
    pub fn in_body(&self) -> bool {
        self.remaining != 0
    }

    /// `fenceAndConsumePostPadded`: heads and bodies from `data`.
    fn fence(&mut self, data: &[u8], minimal: bool, sink: &mut dyn Sink) -> Fence {
        let buf = padded(data);
        let end_all = data.len();
        let mut at = 0usize;
        while at < end_all {
            if self.saw_connection_close {
                return Fence::Done(end_all);
            }
            let (consumed, mut req) = match get_headers(&buf, at, end_all, self.unsigned_char) {
                Head::Ok(consumed, req) => (consumed, req),
                Head::Short => return Fence::Done(at),
                Head::Error(status) => return Fence::Error(status),
            };
            at += consumed;
            if consumed > MAX_FALLBACK_SIZE {
                return Fence::Error(431);
            }
            if req.ancient || req.has_connection_close() {
                self.saw_connection_close = true;
            }
            let mut content_length: Option<&[u8]> = None;
            for (name, value) in &req.headers {
                if name.eq_ignore_ascii_case(b"content-length") {
                    match content_length {
                        None => {
                            if value.is_empty() {
                                return Fence::Error(400);
                            }
                            content_length = Some(value);
                        }
                        Some(first) if first != *value => return Fence::Error(400),
                        Some(_) => {}
                    }
                }
            }
            let te = transfer_encoding(&req.headers);
            if req.ancient && te.has {
                return Fence::Error(400);
            }
            if te.invalid || (te.has && (content_length.is_some() || !te.chunked)) || te.multiple_codings {
                return Fence::Error(400);
            }
            if !req.ancient && req.header(b"host").is_none() {
                return Fence::Error(400);
            }
            if let Some(cl) = content_length {
                self.remaining = to_unsigned(cl);
                if self.remaining > STATE_SIZE_MASK {
                    return Fence::Error(400);
                }
            }
            req.has_body = te.has || (content_length.is_some() && self.remaining != 0);
            req.closes = self.saw_connection_close;
            if req.connect {
                self.is_connect_request = true;
            }
            let setup = if self.is_connect_request {
                BodySetup::Connect
            } else if te.has {
                BodySetup::Chunked
            } else if content_length.is_some() {
                BodySetup::Length
            } else {
                BodySetup::None
            };
            if sink.request(&req) == Flow::Stop {
                // A CONNECT's rest is dropped: what is in this buffer is gone.
                let rest = if setup == BodySetup::Connect { end_all } else { at };
                return Fence::Stopped { at: rest, setup: Some(setup) };
            }
            match setup {
                BodySetup::Connect => {
                    self.remaining = STATE_IS_CHUNKED;
                    return Fence::Done(end_all);
                }
                BodySetup::Chunked => {
                    self.remaining = STATE_IS_CHUNKED;
                    self.chunk_extensions = 0;
                    if !minimal {
                        let mut rest = &data[at..];
                        while let Some(chunk) = next_chunk(&mut rest, &mut self.remaining, &mut self.chunk_extensions) {
                            if self.chunk_extensions > MAX_CHUNK_EXTENSION_SIZE {
                                return Fence::Error(413);
                            }
                            let fin = chunk.is_empty();
                            if sink.data(chunk, fin) == Flow::Stop {
                                return Fence::Stopped {
                                    at: if fin { end_all - rest.len() } else { end_all },
                                    setup: None,
                                };
                            }
                        }
                        if self.chunk_extensions > MAX_CHUNK_EXTENSION_SIZE {
                            return Fence::Error(413);
                        }
                        if let Some(status) = chunked_error(self.remaining) {
                            return Fence::Error(status);
                        }
                        at = end_all - rest.len();
                    }
                }
                BodySetup::Length => {
                    if !minimal {
                        let length = (end_all - at) as u64;
                        let emittable = self.remaining.min(length) as usize;
                        let fin = emittable as u64 == self.remaining;
                        self.remaining -= emittable as u64;
                        let chunk = &data[at..at + emittable];
                        at += emittable;
                        if sink.data(chunk, fin) == Flow::Stop {
                            return Fence::Stopped { at, setup: None };
                        }
                    }
                }
                BodySetup::None => {
                    if sink.data(&[], true) == Flow::Stop {
                        return Fence::Stopped { at, setup: None };
                    }
                }
            }
            if minimal {
                break;
            }
        }
        Fence::Done(at)
    }

    /// The body that continues from earlier reads, over `read[off..]`.
    fn continue_body(&mut self, read: &[u8], off: usize, sink: &mut dyn Sink) -> Body {
        let data = &read[off..];
        if self.is_connect_request {
            sink.data(data, false);
            return Body::Return(Outcome::Done);
        }
        if is_parsing_chunked(self.remaining) {
            let mut rest = data;
            while let Some(chunk) = next_chunk(&mut rest, &mut self.remaining, &mut self.chunk_extensions) {
                if self.chunk_extensions > MAX_CHUNK_EXTENSION_SIZE {
                    return Body::Return(Outcome::Error(413));
                }
                let fin = chunk.is_empty();
                if sink.data(chunk, fin) == Flow::Stop {
                    let at = if fin { read.len() - rest.len() } else { read.len() };
                    return Body::Return(Outcome::Stopped { at, setup: None });
                }
            }
            if self.chunk_extensions > MAX_CHUNK_EXTENSION_SIZE {
                return Body::Return(Outcome::Error(413));
            }
            if let Some(status) = chunked_error(self.remaining) {
                return Body::Return(Outcome::Error(status));
            }
            return Body::Continue(read.len() - rest.len());
        }
        let length = data.len() as u64;
        if self.remaining >= length {
            let fin = self.remaining == length;
            self.remaining -= length;
            if sink.data(data, fin) == Flow::Stop {
                return Body::Return(Outcome::Stopped { at: read.len(), setup: None });
            }
            return Body::Return(Outcome::Done);
        }
        let emittable = self.remaining as usize;
        self.remaining = 0;
        if sink.data(&data[..emittable], true) == Flow::Stop {
            return Body::Return(Outcome::Stopped { at: off + emittable, setup: None });
        }
        Body::Continue(off + emittable)
    }

    /// `consumePostPadded`: one read.
    pub fn consume(&mut self, read: &[u8], sink: &mut dyn Sink) -> Outcome {
        let mut off = 0;
        if self.remaining != 0 {
            match self.continue_body(read, 0, sink) {
                Body::Return(outcome) => return outcome,
                Body::Continue(next) => off = next,
            }
        } else if !self.fallback.is_empty() {
            let had = self.fallback.len();
            let copy = (MAX_FALLBACK_SIZE - had).min(read.len());
            let mut reassembled = std::mem::take(&mut self.fallback);
            reassembled.extend_from_slice(&read[..copy]);
            match self.fence(&reassembled, true, sink) {
                Fence::Error(status) => return Outcome::Error(status),
                Fence::Stopped { at, setup } => {
                    // A CONNECT's head drops what was copied; the rest of the read is its data.
                    let at = if setup == Some(BodySetup::Connect) { copy } else { at - had };
                    return Outcome::Stopped { at, setup };
                }
                Fence::Done(consumed) if consumed > 0 => {
                    off = consumed - had;
                    if self.remaining != 0 {
                        if self.is_connect_request {
                            sink.data(&read[off..], false);
                            return Outcome::Done;
                        }
                        match self.continue_body(read, off, sink) {
                            Body::Return(outcome) => return outcome,
                            Body::Continue(next) => off = next,
                        }
                    }
                }
                Fence::Done(_) => {
                    let full = reassembled.len() == MAX_FALLBACK_SIZE;
                    self.fallback = reassembled;
                    return if full { Outcome::Error(431) } else { Outcome::Done };
                }
            }
        }
        match self.fence(&read[off..], false, sink) {
            Fence::Error(status) => Outcome::Error(status),
            Fence::Stopped { at, setup } => Outcome::Stopped { at: off + at, setup },
            Fence::Done(consumed) => {
                let rest = &read[off + consumed..];
                if !rest.is_empty() {
                    if rest.len() < MAX_FALLBACK_SIZE {
                        self.fallback.extend_from_slice(rest);
                    } else {
                        return Outcome::Error(431);
                    }
                }
                Outcome::Done
            }
        }
    }

    /// Goes on after a handler stopped the parse at a request: sets up its
    /// body as the parser would have, then parses `rest` (the rest of that
    /// read).
    pub fn resume(&mut self, setup: BodySetup, rest: &[u8], sink: &mut dyn Sink) -> Outcome {
        match setup {
            BodySetup::Connect => {
                self.remaining = STATE_IS_CHUNKED;
                if !rest.is_empty() {
                    sink.data(rest, false);
                }
                return Outcome::Done;
            }
            BodySetup::Chunked => {
                self.remaining = STATE_IS_CHUNKED;
                self.chunk_extensions = 0;
            }
            BodySetup::Length if self.remaining != 0 => {}
            BodySetup::Length | BodySetup::None => {
                if sink.data(&[], true) == Flow::Stop {
                    return Outcome::Stopped { at: 0, setup: None };
                }
            }
        }
        if rest.is_empty() {
            return Outcome::Done;
        }
        self.consume(rest, sink)
    }
}

fn chunked_error(state: u64) -> Option<u16> {
    if !is_invalid_chunked(state) {
        return None;
    }
    if state == STATE_IS_TRAILER_OVERFLOW {
        return Some(431);
    }
    Some(400)
}

#[cfg(test)]
mod char_tests {
    use super::*;

    /// Rust's `c_char`, and so the parser, is unsigned where bun's uWS has
    /// an unsigned `char`: on Linux's arm64, and on none of the other
    /// platforms the package is built for.
    #[test]
    fn c_char_is_unsigned_on_linux_arm64_only() {
        assert_eq!(UNSIGNED_CHAR, cfg!(all(target_os = "linux", target_arch = "aarch64")));
    }

    /// `G\xC3\xA9T`, `GET\x80` and `\xFFGET` as methods, as bun 1.4.5
    /// answers them on linux-x64 (signed) and linux-arm64 (unsigned).
    #[test]
    fn a_method_byte_at_or_above_0x80_is_a_505_or_a_400() {
        for (method, signed, unsigned) in [(&b"G\xC3\xA9T"[..], 505, 400), (&b"GET\x80"[..], 505, 400), (&b"\xFFGET"[..], 400, 400)] {
            let mut data = method.to_vec();
            data.extend_from_slice(b" /x HTTP/1.1\r\nHost: x\r\n\r\n");
            for (unsigned_char, want) in [(false, signed), (true, unsigned)] {
                let buf = padded(&data);
                let got = match request_line(&buf, 0, data.len(), unsigned_char) {
                    Line::Error(code) => code,
                    _ => 0,
                };
                assert_eq!(got, want, "{:?} with an unsigned char: {unsigned_char}", String::from_utf8_lossy(method));
            }
        }
    }
}
