//! One Bun.serve HTTP connection, sans I/O: uWS's `HttpContext` around the
//! [parser](super::parser), and what bun does between it and `fetch`.
//!
//! Feed it what the socket reads; it says, in order, what bun would do:
//! hand a request to `fetch` ([`Event::Request`], then its body as
//! [`Event::Body`] and [`Event::End`] while it is unanswered), write bytes of
//! its own ([`Event::Write`]: `100 Continue`, error pages, `/bun:info`, the
//! 413 and the version 426), write a response ([`Event::Write`] after
//! [`Conn::answer`]), become a WebSocket ([`Event::Upgraded`]), or close
//! ([`Event::Close`]: after the writes before it; nothing more comes).
//!
//! ## Answers and pipelining
//!
//! Bun answers a request when its `fetch` (an async function in wtx) settles.
//! A response that needs nothing but microtasks is written before the next
//! request of the same read is parsed; one that waits for the request body
//! is written as the body ends; one that waits for anything else (a timer,
//! a child process) is pending, and a request that arrives on the connection
//! meanwhile closes it (the earlier responses written, the pending one lost:
//! uWS does not queue pipelined requests behind an async response).
//!
//! So after [`Event::Request`] the connection waits for [`Conn::answer`]:
//! [`Answer::Response`] (fetch has its answer now), [`Answer::UpgradeOr`]
//! (`server.upgrade(req)` and, when that is false, this response, as wtx
//! does), [`Answer::Throw`] (fetch throws) or [`Answer::Later`]. After
//! `Later` the body follows (none for GET, HEAD and TRACE: bun gives fetch
//! an empty body whatever the request declared, and the parser skips those
//! bytes); at its [`Event::End`] the connection waits for an answer again
//! (`Later` once more leaves the response pending: give it with `answer`
//! when it comes, and keep feeding what is read meanwhile). `feed` and
//! `answer` return the events up to the next such wait; bytes fed while it
//! waits are kept and parsed after the answer, in order.
//!
//! ## What bun does on its own
//!
//! * Methods: the 36 that bun routes (`ACL` … `UNSUBSCRIBE`, upper case);
//!   any other closes the connection without an answer (`get`, `FOO`).
//! * `Expect: 100-continue` (that exact value) gets `HTTP/1.1 100
//!   Continue\r\n\r\n` before fetch runs, twice for a GET without a
//!   24-byte `Sec-WebSocket-Key` (the WebSocket route also answers it before
//!   passing the request on), three times for `GET /bun:info` in development
//!   from a host that may not see it.
//! * A method with a body (not GET, HEAD or TRACE) whose Content-Length is
//!   above 128 MiB gets `413 Request Entity Too Large` and the connection
//!   closes, fetch never runs. A body without a length (chunked) that fetch
//!   reads is counted as it comes: the piece that would take it above 128
//!   MiB is not passed on, `413 Payload Too Large` is written (bun's
//!   `end_with_payload_too_large`), fetch's read of the body fails
//!   ([`Event::TooLarge`]) and the connection closes.
//! * In development (bun's default when NODE_ENV is not `production`),
//!   `GET /bun:info` from a loopback peer naming a local host (`localhost`,
//!   `*.localhost`, an IP address, the server's hostname) gets bun's
//!   version and platform; from elsewhere it goes to fetch like any path.
//! * `server.upgrade(req)` succeeds for a GET whose first
//!   `Sec-WebSocket-Key` field is 24 bytes long, whose `Upgrade` names
//!   `websocket` (any case, in a list), whose key is 22 base64 characters
//!   and `==`, and whose `Sec-WebSocket-Version` is `13`: the 101 is
//!   written ([`upgrade_response`]), `open` runs, and what followed the head
//!   in that read are frames (unless the request declared a body: then the
//!   rest of the read is dropped). `Connection` is not looked at. A version
//!   other than 13 makes it write `426 Upgrade Required` with
//!   `Sec-WebSocket-Version: 13` and close; the response fetch returns then
//!   is dropped. Otherwise it is false and fetch's response is written.
//! * A response to an HTTP/1.0 request or to one with `Connection: close`
//!   closes the connection once written (bytes after that request are
//!   ignored); no `Connection` header is written in either case.
//! * The peer's FIN closes the connection at once (a pending response is
//!   lost). Idle keep-alive connections close after bun's `idleTimeout` (10
//!   seconds by default, timed by the caller).
//! * Parse errors: [`super::parser`]; the page is written after the
//!   responses before it, and the connection closes.

use super::parser::{BodySetup, Flow, Outcome, Parser, RawRequest, Sink};
pub use super::response::date;
use super::response::{self, ContentType, Response};
use super::url;

pub const ERROR_400: &[u8] = b"HTTP/1.1 400 Bad Request\r\nConnection: close\r\n\r\n";
pub const ERROR_413: &[u8] = b"HTTP/1.1 413 Payload Too Large\r\nConnection: close\r\n\r\n";
pub const ERROR_431: &[u8] = b"HTTP/1.1 431 Request Header Fields Too Large\r\nConnection: close\r\n\r\n";
pub const ERROR_505: &[u8] = b"HTTP/1.1 505 HTTP Version Not Supported\r\nConnection: close\r\n\r\n";
pub const CONTINUE: &[u8] = b"HTTP/1.1 100 Continue\r\n\r\n";
/// bun's `maxRequestBodySize` default.
pub const MAX_REQUEST_BODY_SIZE: u64 = 128 * 1024 * 1024;

/// The methods bun registers routes for; a request with any other closes.
pub const METHODS: [&str; 36] = [
    "ACL",
    "BIND",
    "CHECKOUT",
    "CONNECT",
    "COPY",
    "DELETE",
    "GET",
    "HEAD",
    "LINK",
    "LOCK",
    "M-SEARCH",
    "MERGE",
    "MKACTIVITY",
    "MKADDRESSBOOK",
    "MKCALENDAR",
    "MKCOL",
    "MOVE",
    "NOTIFY",
    "OPTIONS",
    "PATCH",
    "POST",
    "PROPFIND",
    "PROPPATCH",
    "PURGE",
    "PUT",
    "QUERY",
    "REBIND",
    "REPORT",
    "SEARCH",
    "SOURCE",
    "SUBSCRIBE",
    "TRACE",
    "UNBIND",
    "UNLINK",
    "UNLOCK",
    "UNSUBSCRIBE",
];

fn error_page(status: u16) -> &'static [u8] {
    match status {
        413 => ERROR_413,
        431 => ERROR_431,
        505 => ERROR_505,
        _ => ERROR_400,
    }
}

/// How the server was started.
#[derive(Clone, Debug)]
pub struct Config {
    /// bun's development mode (its default: NODE_ENV is not `production`):
    /// `/bun:info` and the development error page.
    pub development: bool,
    /// The `hostname` given to Bun.serve, if any (a `Host` naming it may see
    /// `/bun:info`).
    pub hostname: Option<String>,
    /// The peer's address is a loopback one (it may see `/bun:info`).
    pub peer_is_loopback: bool,
    /// The JSON body of `/bun:info` ([`bun_info`]).
    pub bun_info: String,
    /// The body of the development error page (bun's is its own HTML page
    /// with the error, which is not reproduced).
    pub development_error_page: String,
    /// C's `char` is unsigned for bun's uWS ([`super::parser::UNSIGNED_CHAR`]
    /// on the platform the server runs on), which decides one answer of its
    /// request-line parser.
    pub unsigned_char: bool,
}

impl Default for Config {
    fn default() -> Config {
        Config {
            development: true,
            hostname: None,
            peer_is_loopback: true,
            bun_info: bun_info("1.4.5", "linux", "x64", ""),
            development_error_page: "<!doctype html><title>500</title>".to_string(),
            unsigned_char: super::parser::UNSIGNED_CHAR,
        }
    }
}

/// The body of `/bun:info`, as bun prints it.
pub fn bun_info(bun_version: &str, os: &str, arch: &str, os_version: &str) -> String {
    format!("{{\n  \"bun_version\": \"{bun_version}\",\n  \"platform\": {{\n    \"os\": \"{os}\",\n    \"arch\": \"{arch}\",\n    \"version\": \"{os_version}\"\n  }}\n}}")
}

/// What `server.upgrade(req)` needs, when it would succeed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Upgrade {
    /// `Sec-WebSocket-Key` as received.
    pub key: String,
    /// `Sec-WebSocket-Accept`: base64 of the SHA-1 of the key and the GUID.
    pub accept: String,
    /// What the 101 echoes as `Sec-WebSocket-Protocol`: the offered value up
    /// to its first comma, as it is (`a , b` gives `a `); `None` when none
    /// was offered (or it was empty).
    pub protocol: Option<String>,
}

/// The 101 that `server.upgrade(req)` writes (no extensions: Bun.serve's
/// default WebSocket has no compression).
pub fn upgrade_response(up: &Upgrade, date: &str) -> Vec<u8> {
    let mut out = format!(
        "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {}\r\n",
        up.accept
    )
    .into_bytes();
    if let Some(protocol) = &up.protocol {
        out.extend_from_slice(b"Sec-WebSocket-Protocol: ");
        out.extend_from_slice(protocol.as_bytes());
        out.extend_from_slice(b"\r\n");
    }
    out.extend_from_slice(format!("Date: {date}\r\n\r\n").as_bytes());
    out
}

/// The bytes of a response to `head` with this status, `Content-Type` and
/// body, as [`response::serialize`] writes them: `text/plain;charset=utf-8`
/// is bun's own type for a string body (`new Response(text, {status})`,
/// written `content-type`, and not at all for an empty body); any other
/// value is a `Content-Type` header given to the Response (and
/// `application/json;charset=utf-8` is also what `Response.json` writes).
/// The connection closes after it unless `head.keep_alive`.
pub fn response(status: u16, content_type: &str, body: &[u8], head: &Head, date: &str) -> Vec<u8> {
    let content_type = if content_type == "text/plain;charset=utf-8" {
        ContentType::Text
    } else {
        ContentType::Header(content_type.to_string())
    };
    response::serialize(
        &Response {
            status,
            content_type,
            body: body.to_vec(),
        },
        head.is_head,
        date,
    )
}

/// `Sec-WebSocket-Accept` for a key.
pub fn accept_key(key: &[u8]) -> String {
    use base64::Engine;
    use sha1::Digest;
    let mut sha = sha1::Sha1::new();
    sha.update(key);
    sha.update(b"258EAFA5-E914-47DA-95CA-C5AB0DC85B11");
    base64::engine::general_purpose::STANDARD.encode(sha.finalize())
}

/// A request as `fetch` sees it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Head {
    /// `req.method`.
    pub method: String,
    /// The request target as received.
    pub target: Vec<u8>,
    /// `req.url` ([`super::url`]).
    pub url: String,
    /// `new URL(req.url).pathname`, or empty when that throws.
    pub pathname: String,
    /// `new URL(req.url).search` (with its `?`, or empty).
    pub search: String,
    /// `new URL(req.url)` throws.
    pub invalid_url: bool,
    /// `[...req.headers]`: lower-case names in order, values as JavaScript
    /// strings (one char per byte); fields of the same name joined with
    /// `, ` (`; ` for Cookie), Set-Cookie fields kept apart.
    pub headers: Vec<(String, String)>,
    /// The connection stays open after the response (HTTP/1.1, no
    /// `Connection: close`).
    pub keep_alive: bool,
    /// A HEAD request: its response has no body.
    pub is_head: bool,
    /// `Some` when `server.upgrade(req)` would succeed.
    pub upgrade: Option<Upgrade>,
}

impl Head {
    /// `req.headers.get(name)`.
    pub fn header(&self, name: &str) -> Option<String> {
        let name = name.to_ascii_lowercase();
        let values: Vec<&str> = self.headers.iter().filter(|(n, _)| *n == name).map(|(_, v)| v.as_str()).collect();
        if values.is_empty() {
            None
        } else {
            Some(values.join(", "))
        }
    }
}

/// What the connection does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// fetch runs for this request; answer it with [`Conn::answer`].
    Request(Head),
    /// A piece of the body of the request being answered later.
    Body(Vec<u8>),
    /// Its body is complete (also when it had none); answer it, or say
    /// [`Answer::Later`] again.
    End,
    /// Bytes to write.
    Write(Vec<u8>),
    /// The connection closes now, after the writes before it.
    Close,
    /// The connection is a WebSocket now (the 101 is the `Write` before
    /// this): `open` runs, then these bytes, which followed the request head
    /// in the same read, are its first frames.
    Upgraded(Vec<u8>),
    /// The body of the request being answered later outgrew 128 MiB: the
    /// 413 is written (the `Write` before this), and fetch's `await
    /// req.json()` or `req.arrayBuffer()` rejects ("Request body exceeded
    /// maxRequestBodySize"); whatever fetch answers then is not written.
    /// The connection closes next.
    TooLarge,
}

/// fetch's answer to the request it was given.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Answer {
    /// fetch returned this response (now: synchronously or after
    /// microtasks, or after the body it awaited).
    Response(Response),
    /// `if (server.upgrade(req, ...)) return; return response;`.
    UpgradeOr(Response),
    /// fetch threw (or its promise rejected): bun's error page.
    Throw,
    /// The answer comes later: the body follows, and then `End`.
    Later,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Check {
    No,
    Yes,
    WrongVersion,
}

struct Current {
    is_head: bool,
    /// bun reads a body (not for GET, HEAD and TRACE: theirs is empty to
    /// fetch, whatever the request declared).
    reads_body: bool,
    upgrade: Option<Upgrade>,
    check: Check,
    has_body: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Why {
    Answer,
    End,
    Closed,
}

struct State {
    config: Config,
    date: String,
    events: Vec<Event>,
    /// HTTP_RESPONSE_PENDING: the request in flight has no complete response.
    pending: bool,
    /// HTTP_CONNECTION_CLOSE: the connection closes after this response.
    connection_close: bool,
    /// What fetch has had of the current request's body.
    body_bytes: u64,
    current: Option<Current>,
    why: Option<Why>,
}

struct Suspended {
    rest: Vec<u8>,
    setup: Option<BodySetup>,
    why: Why,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Http,
    WebSocket,
    Closed,
}

/// One connection.
pub struct Conn {
    parser: Parser,
    st: State,
    suspended: Option<Suspended>,
    mode: Mode,
}

fn latin1(bytes: &[u8]) -> String {
    bytes.iter().map(|&b| char::from(b)).collect()
}

/// The FetchHeaders bun gives fetch.
fn fetch_headers(fields: &[(&[u8], Vec<u8>)]) -> Vec<(String, String)> {
    let mut names: Vec<(String, Vec<String>)> = Vec::new();
    for (name, value) in fields {
        let name = latin1(name).to_ascii_lowercase();
        let value = latin1(value);
        match names.iter_mut().find(|(n, _)| *n == name) {
            Some((_, values)) => values.push(value),
            None => names.push((name, vec![value])),
        }
    }
    names.sort_by(|a, b| a.0.cmp(&b.0));
    let mut out = Vec::new();
    for (name, values) in names {
        if name == "set-cookie" {
            out.extend(values.into_iter().map(|v| (name.clone(), v)));
        } else {
            let sep = if name == "cookie" { "; " } else { ", " };
            out.push((name, values.join(sep)));
        }
    }
    out
}

/// `HeaderValueIterator`: the comma-separated items of a value, trimmed.
fn has_token(value: &str, token: &str) -> bool {
    value
        .split(',')
        .map(|t| t.trim_matches(|c| c == ' ' || c == '\t'))
        .any(|t| !t.is_empty() && t.eq_ignore_ascii_case(token))
}

fn is_valid_key(key: &[u8]) -> bool {
    key.len() == 24 && key[22] == b'=' && key[23] == b'=' && key[..22].iter().all(|&c| c.is_ascii_alphanumeric() || c == b'+' || c == b'/')
}

/// uWS's Safari 15.0–15.3 test (their permessage-deflate is broken).
fn has_broken_compression(user_agent: &[u8]) -> bool {
    let find = |hay: &[u8], needle: &[u8], from: usize| hay.get(from..).and_then(|h| h.windows(needle.len()).position(|w| w == needle)).map(|i| i + from);
    let Some(start) = find(user_agent, b" Version/15.", 0) else { return false };
    let start = start + 12;
    let Some(end) = find(user_agent, b" ", start) else { return false };
    let minor = &user_agent[start..end];
    if minor.is_empty() || !minor.iter().all(u8::is_ascii_digit) {
        return false;
    }
    let Ok(minor) = std::str::from_utf8(minor).unwrap().parse::<u32>() else { return false };
    minor <= 3 && find(user_agent, b" Safari/", end).is_some()
}

/// glibc's `inet_aton`: one to four numbers (decimal, `0x` hex or `0`
/// octal) separated by dots, the last filling the bytes left.
fn inet_aton(s: &[u8]) -> bool {
    let mut parts: Vec<u64> = Vec::new();
    let mut p = 0;
    loop {
        if p >= s.len() || !s[p].is_ascii_digit() {
            return false;
        }
        let (radix, mut q) = if s[p] == b'0' && p + 1 < s.len() && (s[p + 1] | 0x20) == b'x' {
            (16, p + 2)
        } else if s[p] == b'0' {
            (8, p + 1)
        } else {
            (10, p)
        };
        let digits_start = q;
        let mut v: u64 = 0;
        while q < s.len() && (s[q] as char).is_digit(radix) {
            v = v.saturating_mul(u64::from(radix)).saturating_add(u64::from((s[q] as char).to_digit(radix).unwrap()));
            q += 1;
        }
        if radix == 16 && q == digits_start {
            // strtoul reads "0x" without hex digits as 0, leaving the x.
            q = p + 1;
            v = 0;
        }
        if v > 0xffff_ffff {
            return false;
        }
        p = q;
        if p < s.len() && s[p] == b'.' {
            if parts.len() > 2 || v > 0xff {
                return false;
            }
            parts.push(v);
            p += 1;
            continue;
        }
        if p != s.len() {
            return false;
        }
        let max: u64 = [0xffff_ffff, 0xff_ffff, 0xffff, 0xff][parts.len()];
        return v <= max;
    }
}

/// `host[:port]` or `[v6][:port]` to its host; empty when malformed.
fn host_without_port(host: &[u8]) -> &[u8] {
    let (h, rest) = if host.first() == Some(&b'[') {
        match host.iter().position(|&b| b == b']') {
            Some(end) => (&host[..=end], &host[end + 1..]),
            None => return b"",
        }
    } else {
        match host.iter().rposition(|&b| b == b':') {
            Some(colon) => (&host[..colon], &host[colon..]),
            None => (host, &host[host.len()..]),
        }
    };
    match rest {
        [] => h,
        [b':', port @ ..] if !port.is_empty() && port.iter().all(u8::is_ascii_digit) => h,
        _ => b"",
    }
}

/// bun's `is_allowed_host_header` for `/bun:info`.
fn is_allowed_host(host: Option<&[u8]>, hostname: Option<&str>) -> bool {
    let Some(host) = host else { return false };
    let host = host_without_port(host);
    if host.eq_ignore_ascii_case(b"localhost") {
        return true;
    }
    if host.len() > 10 && host[host.len() - 10..].eq_ignore_ascii_case(b".localhost") {
        return true;
    }
    let strict_v6 = |s: &[u8]| s.len() <= 45 && std::str::from_utf8(s).ok().and_then(|s| s.parse::<std::net::Ipv6Addr>().ok()).is_some();
    let numeric = match host {
        [b'[', inner @ .., b']'] if strict_v6(&inner[..inner.iter().position(|&b| b == b'%').unwrap_or(inner.len())]) => inner,
        _ => host,
    };
    let strict = numeric.len() <= 45 && std::str::from_utf8(numeric).ok().and_then(|s| s.parse::<std::net::IpAddr>().ok()).is_some();
    let head = &numeric[..numeric.iter().position(|&b| b == b'%').unwrap_or(numeric.len())];
    let v4_by_aton = numeric.first().is_some_and(u8::is_ascii_digit)
        && !strict_v6(head)
        && !numeric.is_empty()
        && numeric.len() < 512
        && !numeric.iter().any(|b| b" \t\n\r\x0b\x0c\0".contains(b))
        && inet_aton(numeric);
    if strict || v4_by_aton {
        return true;
    }
    hostname.is_some_and(|h| host.eq_ignore_ascii_case(h.as_bytes()))
}

impl State {
    fn write(&mut self, bytes: impl Into<Vec<u8>>) {
        self.events.push(Event::Write(bytes.into()));
    }

    fn close(&mut self) -> Flow {
        self.events.push(Event::Close);
        self.why = Some(Why::Closed);
        Flow::Stop
    }

    fn expect_continue(&mut self, req: &RawRequest<'_>) {
        if req.header(b"expect") == Some(b"100-continue") {
            self.write(CONTINUE);
        }
    }

    /// `endWithoutBody(true)` after a status (and headers) line.
    fn end_without_body_closing(&mut self, mut head: Vec<u8>) {
        if !self.connection_close {
            head.extend_from_slice(b"Connection: close\r\n");
        }
        head.extend_from_slice(b"\r\n");
        self.write(head);
        self.connection_close = true;
        self.pending = false;
    }

    fn dispatch(&mut self, req: &RawRequest<'_>, via_ws_route: bool) -> Flow {
        let mut fields: Vec<(&[u8], Vec<u8>)> = req.headers.iter().map(|(n, v)| (*n, v.to_vec())).collect();
        if via_ws_route && req.header(b"user-agent").is_some_and(has_broken_compression) {
            // uWS blanks the first Sec-WebSocket-Extensions value in place.
            if let Some(field) = fields.iter_mut().find(|(n, _)| n.eq_ignore_ascii_case(b"sec-websocket-extensions")) {
                field.1 = vec![b' '; field.1.len()];
            }
        }
        let headers = fetch_headers(&fields);
        let get = |name: &str| -> Option<String> {
            let values: Vec<&str> = headers.iter().filter(|(n, _)| n == name).map(|(_, v)| v.as_str()).collect();
            (!values.is_empty()).then(|| values.join(", "))
        };
        let url = url::request_url(req.target, req.header(b"host"));
        let parsed = url::parse(&url);
        let mut check = Check::No;
        let mut upgrade = None;
        if via_ws_route {
            // Latin-1 values, as UTF-8 (`to_utf8()`).
            let key = get("sec-websocket-key").unwrap_or_default();
            if has_token(&get("upgrade").unwrap_or_default(), "websocket") && is_valid_key(key.as_bytes()) {
                if get("sec-websocket-version").as_deref() == Some("13") {
                    check = Check::Yes;
                    let protocol = get("sec-websocket-protocol").unwrap_or_default();
                    upgrade = Some(Upgrade {
                        accept: accept_key(key.as_bytes()),
                        key,
                        protocol: (!protocol.is_empty()).then(|| protocol[..protocol.find(',').unwrap_or(protocol.len())].to_string()),
                    });
                } else {
                    check = Check::WrongVersion;
                }
            }
        }
        let head = Head {
            method: latin1(req.method),
            target: req.target.to_vec(),
            pathname: parsed.as_ref().map(|u| u.pathname.clone()).unwrap_or_default(),
            search: parsed.as_ref().map(|u| u.search.clone()).unwrap_or_default(),
            invalid_url: parsed.is_none(),
            url,
            headers,
            keep_alive: !self.connection_close,
            is_head: req.method == b"HEAD",
            upgrade: upgrade.clone(),
        };
        let reads_body = !matches!(req.method, b"GET" | b"HEAD" | b"TRACE");
        self.current = Some(Current {
            is_head: head.is_head,
            reads_body,
            upgrade,
            check,
            has_body: req.has_body,
        });
        self.events.push(Event::Request(head));
        self.why = Some(Why::Answer);
        Flow::Stop
    }
}

impl Sink for State {
    fn request(&mut self, req: &RawRequest<'_>) -> Flow {
        // A response that closes the connection is done: nothing more is read.
        if self.connection_close && !self.pending {
            return self.close();
        }
        // No pipelining behind a response still to come.
        if self.pending {
            return self.close();
        }
        self.pending = true;
        self.current = None;
        self.body_bytes = 0;
        self.connection_close = req.ancient || req.closes;
        let Ok(method) = std::str::from_utf8(req.method) else { return self.close() };
        if !METHODS.contains(&method) {
            return self.close();
        }
        if method == "GET" {
            // The WebSocket route.
            self.expect_continue(req);
            if req.header(b"sec-websocket-key").is_some_and(|k| k.len() == 24) {
                return self.dispatch(req, true);
            }
            if self.config.development && req.url_for_routing() == b"/bun:info" {
                self.expect_continue(req);
                if self.config.peer_is_loopback && is_allowed_host(req.header(b"host"), self.config.hostname.as_deref()) {
                    let body = self.config.bun_info.clone();
                    let date = self.date.clone();
                    self.write(format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json;charset=utf-8\r\nCache-Control: public, max-age=3600\r\nAge: 0\r\nDate: {date}\r\nContent-Length: {}\r\n\r\n{body}",
                        body.len()
                    ));
                    self.pending = false;
                    return Flow::Continue;
                }
            }
        }
        self.expect_continue(req);
        if !matches!(method, "GET" | "HEAD" | "TRACE") {
            let length = req
                .header(b"content-length")
                .map_or(0, |v| std::str::from_utf8(v).ok().and_then(|v| v.parse::<u64>().ok()).unwrap_or(0));
            if length > MAX_REQUEST_BODY_SIZE {
                self.end_without_body_closing(b"HTTP/1.1 413 Request Entity Too Large\r\n".to_vec());
                return Flow::Continue;
            }
        }
        self.dispatch(req, false)
    }

    fn data(&mut self, chunk: &[u8], fin: bool) -> Flow {
        if !self.pending || !self.current.as_ref().is_some_and(|c| c.reads_body) {
            return Flow::Continue;
        }
        if !chunk.is_empty() {
            // RequestContext's buffering: more than maxRequestBodySize fails
            // the body (only a body without a length gets here so large).
            if self.body_bytes.saturating_add(chunk.len() as u64) > MAX_REQUEST_BODY_SIZE {
                self.end_without_body_closing(b"HTTP/1.1 413 Payload Too Large\r\n".to_vec());
                self.events.push(Event::TooLarge);
                return self.close();
            }
            self.body_bytes += chunk.len() as u64;
            self.events.push(Event::Body(chunk.to_vec()));
        }
        if fin {
            self.events.push(Event::End);
            self.why = Some(Why::End);
            return Flow::Stop;
        }
        Flow::Continue
    }
}

impl Default for Conn {
    fn default() -> Conn {
        Conn::new()
    }
}

impl Conn {
    /// A connection to a Bun.serve with bun's defaults, in development mode.
    pub fn new() -> Conn {
        Conn::with_config(Config::default())
    }

    pub fn with_config(config: Config) -> Conn {
        Conn {
            parser: Parser::with_unsigned_char(config.unsigned_char),
            st: State {
                config,
                date: response::date(0),
                events: Vec::new(),
                pending: false,
                connection_close: false,
                body_bytes: 0,
                current: None,
                why: None,
            },
            suspended: None,
            mode: Mode::Http,
        }
    }

    /// The `Date` value bun writes now ([`response::date`]).
    pub fn set_date(&mut self, date: &str) {
        self.st.date = date.to_string();
    }

    /// Whether an answer is awaited before more bytes are parsed.
    pub fn waiting(&self) -> bool {
        self.suspended.is_some()
    }

    /// Whether the connection is closed (or became a WebSocket).
    pub fn is_closed(&self) -> bool {
        self.mode != Mode::Http
    }

    /// Bytes the socket read.
    pub fn feed(&mut self, bytes: &[u8]) -> Vec<Event> {
        if self.mode != Mode::Http {
            return Vec::new();
        }
        if let Some(s) = &mut self.suspended {
            // Not parsed until the answer: it would be, in the same order.
            s.rest.extend_from_slice(bytes);
            return Vec::new();
        }
        let outcome = self.parser.consume(bytes, &mut self.st);
        self.outcome(outcome, bytes)
    }

    fn outcome(&mut self, outcome: Outcome, read: &[u8]) -> Vec<Event> {
        match outcome {
            Outcome::Done => {
                if self.st.connection_close && !self.st.pending {
                    self.close();
                }
            }
            Outcome::Error(status) => {
                self.st.write(error_page(status));
                self.close();
            }
            Outcome::Stopped { at, setup } => match self.st.why.take() {
                Some(Why::Closed) | None => self.mode = Mode::Closed,
                Some(why) => {
                    self.suspended = Some(Suspended {
                        rest: read[at.min(read.len())..].to_vec(),
                        setup,
                        why,
                    })
                }
            },
        }
        std::mem::take(&mut self.st.events)
    }

    fn close(&mut self) {
        self.st.events.push(Event::Close);
        self.mode = Mode::Closed;
    }

    /// fetch's answer to the last [`Event::Request`] (or, after `Later`, to
    /// the request still in flight).
    pub fn answer(&mut self, answer: Answer) -> Vec<Event> {
        if self.mode != Mode::Http {
            return Vec::new();
        }
        let suspended = self.suspended.take();
        if let Some(s) = suspended {
            if answer == Answer::Later && s.why == Why::Answer && self.st.current.as_ref().is_some_and(|c| !c.reads_body) {
                // No body to wait for: it ends now (the parser skips what was sent).
                self.suspended = Some(Suspended { why: Why::End, ..s });
                self.st.events.push(Event::End);
                return std::mem::take(&mut self.st.events);
            }
            self.suspended = Some(s);
        }
        let suspended = self.suspended.take();
        if let Some(rest) = self.apply(answer, suspended.as_ref()) {
            self.mode = Mode::WebSocket;
            self.st.events.push(Event::Upgraded(rest));
            return std::mem::take(&mut self.st.events);
        }
        let Some(s) = suspended else {
            if self.st.connection_close && !self.st.pending {
                self.close();
            }
            return std::mem::take(&mut self.st.events);
        };
        let outcome = match s.setup {
            Some(setup) => self.parser.resume(setup, &s.rest, &mut self.st),
            None if s.rest.is_empty() => Outcome::Done,
            None => self.parser.consume(&s.rest, &mut self.st),
        };
        self.outcome(outcome, &s.rest)
    }

    /// Writes the answer; `Some(rest)` when the connection upgraded.
    fn apply(&mut self, answer: Answer, suspended: Option<&Suspended>) -> Option<Vec<u8>> {
        if !self.st.pending {
            return None;
        }
        let current = self.st.current.as_ref()?;
        let is_head = current.is_head;
        let date = self.st.date.clone();
        match answer {
            Answer::Later => {}
            Answer::Response(response) => {
                self.st.write(response::serialize(&response, is_head, &date));
                self.st.pending = false;
            }
            Answer::Throw => {
                let page = if self.st.config.development {
                    response::development_error_page(is_head, &date, &self.st.config.development_error_page)
                } else {
                    response::production_error_page(is_head, &date)
                };
                self.st.write(page);
                self.st.pending = false;
            }
            Answer::UpgradeOr(response) => match current.check {
                Check::Yes => {
                    let up = current.upgrade.clone().expect("checked");
                    let has_body = current.has_body;
                    self.st.write(upgrade_response(&up, &date));
                    self.st.pending = false;
                    // Upgraded from the request handler, the rest of the read
                    // goes to the WebSocket, unless a body was declared.
                    let rest = match suspended {
                        Some(s) if s.setup.is_some() && has_body => Vec::new(),
                        Some(s) => s.rest.clone(),
                        None => Vec::new(),
                    };
                    return Some(rest);
                }
                Check::WrongVersion => {
                    self.st.end_without_body_closing(b"HTTP/1.1 426 Upgrade Required\r\nSec-WebSocket-Version: 13\r\n".to_vec());
                }
                Check::No => {
                    self.st.write(response::serialize(&response, is_head, &date));
                    self.st.pending = false;
                }
            },
        }
        None
    }

    /// The peer's FIN: the connection closes (a pending response is lost).
    pub fn end(&mut self) -> Vec<Event> {
        if self.mode != Mode::Http {
            return Vec::new();
        }
        self.suspended = None;
        self.close();
        std::mem::take(&mut self.st.events)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accept() {
        assert_eq!(accept_key(b"dGhlIHNhbXBsZSBub25jZQ=="), "s3pPLMBiTxaQ9kYGzzhZRbK+xOo=");
    }

    #[test]
    fn aton() {
        for (s, ok) in [
            ("127.1", true),
            ("0x7f.1", true),
            ("1.2.3.256", false),
            ("999999999999", false),
            ("4294967295", true),
            ("08", false),
            ("0x", false),
            ("1.2.3.4.5", false),
            ("1..2", false),
            ("010.0.0.1", true),
        ] {
            assert_eq!(inet_aton(s.as_bytes()), ok, "{s}");
        }
    }

    fn request(events: &[Event]) -> &Head {
        match events.last() {
            Some(Event::Request(head)) => head,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn pipelined_requests_wait_for_their_answers() {
        let mut conn = Conn::new();
        let events = conn.feed(b"GET /a HTTP/1.1\r\nHost: x\r\n\r\nGET /b HTTP/1.1\r\nHost: x\r\n\r\n");
        assert_eq!(request(&events).url, "http://x/a");
        assert!(conn.waiting());
        assert!(conn.feed(b"GET /c HTTP/1.1\r\nHost: x\r\n\r\n").is_empty());
        let events = conn.answer(Answer::Response(Response::text(200, "a")));
        assert!(matches!(&events[0], Event::Write(w) if w.ends_with(b"\r\n\r\na")));
        assert_eq!(request(&events).pathname, "/b");
        let events = conn.answer(Answer::Response(Response::text(200, "b")));
        assert_eq!(request(&events).pathname, "/c");
    }

    #[test]
    fn a_request_behind_a_pending_answer_closes() {
        let mut conn = Conn::new();
        let events = conn.feed(b"POST /a HTTP/1.1\r\nHost: x\r\nContent-Length: 2\r\n\r\nh");
        assert!(request(&events).keep_alive);
        assert_eq!(conn.answer(Answer::Later), vec![Event::Body(b"h".to_vec())]);
        assert_eq!(conn.feed(b"i"), vec![Event::Body(b"i".to_vec()), Event::End]);
        assert!(conn.answer(Answer::Later).is_empty());
        assert_eq!(conn.feed(b"GET /b HTTP/1.1\r\nHost: x\r\n\r\n"), vec![Event::Close]);
        assert!(conn.answer(Answer::Response(Response::text(200, "late"))).is_empty());
    }

    #[test]
    fn a_body_without_a_length_above_128_mib_gets_bun_s_413() {
        let mut conn = Conn::new();
        let events = conn.feed(b"POST /sessions/k HTTP/1.1\r\nHost: x\r\nTransfer-Encoding: chunked\r\n\r\n");
        request(&events);
        assert!(conn.answer(Answer::Later).is_empty());
        let mib = 1usize << 20;
        let piece = [format!("{mib:x}\r\n").into_bytes(), vec![b'x'; mib], b"\r\n".to_vec()].concat();
        let mut read = 0u64;
        for i in 0..128 {
            for event in conn.feed(&piece) {
                match event {
                    Event::Body(bytes) => read += bytes.len() as u64,
                    other => panic!("MiB {i}: {other:?}"),
                }
            }
        }
        // 128 MiB is not above.
        assert_eq!(read, MAX_REQUEST_BODY_SIZE);
        assert_eq!(conn.feed(&piece), vec![Event::Write(ERROR_413.to_vec()), Event::TooLarge, Event::Close]);
        assert!(conn.is_closed());
        assert!(conn.feed(&piece).is_empty());
        // After `Connection: close`, no second Connection header.
        let mut conn = Conn::new();
        let events = conn.feed(b"POST /i HTTP/1.1\r\nHost: x\r\nConnection: close\r\nTransfer-Encoding: chunked\r\n\r\n");
        request(&events);
        assert!(conn.answer(Answer::Later).is_empty());
        for _ in 0..128 {
            conn.feed(&piece);
        }
        assert_eq!(conn.feed(&piece), vec![Event::Write(b"HTTP/1.1 413 Payload Too Large\r\n\r\n".to_vec()), Event::TooLarge, Event::Close]);
    }

    /// The parity case's oversized head, however it is cut into reads: the
    /// 431 and the close, once the head kept across reads reaches 16 KiB (or
    /// a single read holds that much). Nothing waits for bytes that are not
    /// coming.
    #[test]
    fn an_oversized_head_in_any_reads_is_a_431() {
        let head = [&b"GET /sessions HTTP/1.1\r\nX-Big: "[..], &vec![b'b'; 20000], b"\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n"].concat();
        let full = super::super::parser::MAX_FALLBACK_SIZE;
        let closed = vec![Event::Write(ERROR_431.to_vec()), Event::Close];
        let answer = |reads: &[&[u8]]| -> (usize, Vec<Event>) {
            let mut conn = Conn::new();
            for (i, read) in reads.iter().enumerate() {
                let events = conn.feed(read);
                if !events.is_empty() {
                    return (i, events);
                }
            }
            (reads.len(), Vec::new())
        };
        // Two reads, cut anywhere: the 431 comes with the read that makes 16 KiB.
        let near = (full - 40..full + 40).chain(1..40).chain(head.len() - 40..head.len());
        for cut in (1..head.len()).step_by(97).chain(near) {
            let (at, events) = answer(&[&head[..cut], &head[cut..]]);
            assert_eq!(events, closed, "cut at {cut}");
            assert_eq!(at, usize::from(cut < full), "cut at {cut}");
        }
        // Many reads, of every size up to a few kilobytes.
        for size in [1, 2, 7, 100, 1000, 1460, 4096, 8191, 8192, 16332] {
            let reads: Vec<&[u8]> = head.chunks(size).collect();
            let (at, events) = answer(&reads);
            assert_eq!(events, closed, "reads of {size}");
            assert_eq!(at, full.div_ceil(size) - 1, "reads of {size}");
        }
    }

    #[test]
    fn response_kinds() {
        let mut conn = Conn::new();
        let head = request(&conn.feed(b"HEAD / HTTP/1.0\r\n\r\n")).clone();
        assert!(!head.keep_alive && head.invalid_url && head.url == "/");
        assert_eq!(response(200, "text/plain;charset=utf-8", b"ok", &head, "D"), b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\n\r\n");
        let get = Head { is_head: false, ..head };
        assert_eq!(
            response(404, "text/plain;charset=utf-8", b"", &get, "D"),
            b"HTTP/1.1 404 Not Found\r\nDate: D\r\nContent-Length: 0\r\n\r\n"
        );
        assert_eq!(
            response(200, "application/json", b"[]", &get, "D"),
            b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nDate: D\r\nContent-Length: 2\r\n\r\n[]"
        );
    }

    #[test]
    fn safari() {
        assert!(has_broken_compression(b"Mozilla/5.0 (Macintosh) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/15.0 Safari/605.1.15"));
        assert!(!has_broken_compression(b"Mozilla/5.0 Version/15.4 Safari/605.1.15"));
    }
}
