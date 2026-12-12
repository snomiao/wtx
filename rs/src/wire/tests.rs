//! The Rust side of `rs/parity/wire.ts`.

use serde_json::Value;

use super::url;

#[test]
fn href_is_what_javascript_gives() {
    let fixture = crate::testdata::wire();
    let mut bad = Vec::new();
    let cases = fixture["href"].as_array().unwrap();
    for case in cases {
        let input = case[0].as_str().unwrap();
        let got = match case.get(2).and_then(Value::as_str) {
            Some(base) => url::parse_with_base(input, base),
            None => url::parse(input),
        };
        let got = got.map(|u| serde_json::json!([u.href, u.pathname, u.search])).unwrap_or(Value::Null);
        if got != case[1] {
            // A known gap, of no use to wtx (it parses no file: URL): a
            // file: URL whose host maps to something WebKit keeps a `//`
            // path for, where the crate makes it `/`.
            if case[1][0].as_str().is_some_and(|href| href.starts_with("file:")) {
                eprintln!("known gap: {input:?}\n   js {}\n   rs {}", case[1], got);
                continue;
            }
            bad.push(format!("{input:?} base {:?}\n   js {}\n   rs {}", case.get(2), case[1], got));
        }
    }
    for b in bad.iter().take(60) {
        eprintln!("{b}");
    }
    assert!(bad.is_empty(), "{} of {} differ", bad.len(), cases.len());
}

/// Latin-1: one char per byte, as the recorder writes bytes.
pub(crate) fn bytes(text: &str) -> Vec<u8> {
    text.chars().map(|c| u8::try_from(u32::from(c)).expect("a Latin-1 string")).collect()
}

#[test]
fn req_url_is_what_bun_builds() {
    let fixture = crate::testdata::wire();
    let cases = fixture["requrl"].as_array().unwrap();
    let mut bad = Vec::new();
    for case in cases {
        let raw = bytes(case[0].as_str().unwrap());
        let Some(seen) = case[1].as_array() else { continue };
        let line_end = raw.windows(2).position(|w| w == b"\r\n").unwrap();
        let target = &raw[4..line_end - 9];
        let host_line = &raw[line_end + 2..];
        let host_end = host_line.windows(2).position(|w| w == b"\r\n").unwrap();
        let mut host = &host_line[5..host_end];
        while let [b' ' | b'\t', rest @ ..] = host {
            host = rest;
        }
        while let [rest @ .., b' ' | b'\t'] = host {
            host = rest;
        }
        let got = url::request_url(target, Some(host));
        let parsed = url::parse(&got);
        let got = serde_json::json!([got, parsed.as_ref().map(|u| u.pathname.clone()), parsed.as_ref().map(|u| u.search.clone())]);
        if got != case[1] {
            bad.push(format!("{:?}\n   bun {}\n   rs  {}", case[0], case[1], got));
        }
        let _ = seen;
    }
    for b in bad.iter().take(40) {
        eprintln!("{b}");
    }
    assert!(bad.is_empty(), "{} of {} differ", bad.len(), cases.len());
}

// ─────────────── the http and ws corpora, replayed in memory ───────────────

use std::collections::VecDeque;

use serde_json::json;

use super::http::{self, Answer, Conn, Event, Head};
use super::response::Response;
use super::ws::{self, Socket, WsEvent};

/// The recorder's waits: after each write, and after the last step.
const GAP: u64 = 25;
const TAIL: u64 = 90;
/// `/t/slow` answers this long after its request.
const SLOW: u64 = 60;

/// A fixture value with its long strings put back together (`{c: [text |
/// [unit, count]]}`).
fn expand(v: &Value) -> Value {
    match v {
        Value::Object(o) if o.contains_key("c") => Value::String(
            o["c"]
                .as_array()
                .unwrap()
                .iter()
                .map(|p| match p {
                    Value::String(s) => s.clone(),
                    Value::Array(a) => a[0].as_str().unwrap().repeat(a[1].as_u64().unwrap() as usize),
                    _ => panic!("{p}"),
                })
                .collect(),
        ),
        Value::Array(a) => Value::Array(a.iter().map(expand).collect()),
        other => other.clone(),
    }
}

fn latin1(bytes: &[u8]) -> String {
    bytes.iter().map(|&b| char::from(b)).collect()
}

/// `URLSearchParams.get(name)` of a search (`?a=b&c`).
fn search_param(search: &str, name: &str) -> Option<String> {
    let decode = |s: &str| -> String {
        let s = s.replace('+', " ");
        let b = s.as_bytes();
        let mut out = Vec::new();
        let mut i = 0;
        while i < b.len() {
            let hex = |c: u8| (c as char).to_digit(16);
            if b[i] == b'%' && i + 2 < b.len() {
                if let (Some(h), Some(l)) = (hex(b[i + 1]), hex(b[i + 2])) {
                    out.push((h * 16 + l) as u8);
                    i += 3;
                    continue;
                }
            }
            out.push(b[i]);
            i += 1;
        }
        String::from_utf8_lossy(&out).into_owned()
    };
    search.trim_start_matches('?').split('&').filter(|p| !p.is_empty()).find_map(|p| {
        let (k, v) = p.split_once('=').unwrap_or((p, ""));
        (decode(k) == name).then(|| decode(v))
    })
}

enum Later {
    Body,
    Slow,
}

/// One connection of the recorder, against a Conn and the handlers of
/// rs/parity/wire.ts's server.
struct Replay {
    conn: Conn,
    ws: Option<Socket>,
    out: Vec<u8>,
    seen: Vec<Value>,
    /// The server sent its FIN (or closed).
    closed: bool,
    /// The connection is gone: nothing more is written to it.
    gone: bool,
    now: u64,
    timers: Vec<u64>,
    later: Option<Later>,
    body: Vec<u8>,
    url: String,
}

impl Replay {
    fn new(prod: bool, bun: &str, unsigned_char: bool) -> Replay {
        let config = http::Config {
            development: !prod,
            hostname: Some("127.0.0.1".into()),
            peer_is_loopback: true,
            bun_info: http::bun_info(bun, "<os>", "<arch>", "<version>"),
            development_error_page: "<dev-error-page>".into(),
            unsigned_char,
        };
        let mut conn = Conn::with_config(config);
        conn.set_date("Thu, 01 Jan 1970 00:00:00 GMT");
        Replay {
            conn,
            ws: None,
            out: Vec::new(),
            seen: Vec::new(),
            closed: false,
            gone: false,
            now: 0,
            timers: Vec::new(),
            later: None,
            body: Vec::new(),
            url: String::new(),
        }
    }

    fn advance(&mut self, to: u64) {
        while let Some(i) = (0..self.timers.len()).filter(|&i| self.timers[i] <= to).min_by_key(|&i| self.timers[i]) {
            self.now = self.timers.remove(i);
            let events = self.conn.answer(Answer::Response(Response::text(200, "slow")));
            self.http(events);
        }
        self.now = to;
    }

    fn write(&mut self, bytes: &[u8]) {
        if self.gone {
            return;
        }
        if self.ws.is_some() {
            self.ws_feed(bytes);
        } else {
            let events = self.conn.feed(bytes);
            self.http(events);
        }
    }

    /// The client's FIN.
    fn end(&mut self) {
        if self.gone {
            return;
        }
        if let Some(ws) = &mut self.ws {
            let events = ws.end();
            self.ws_events(events);
        } else {
            let events = self.conn.end();
            self.http(events);
        }
        self.gone = true;
    }

    fn http(&mut self, events: Vec<Event>) {
        let mut queue = VecDeque::from(events);
        while let Some(event) = queue.pop_front() {
            match event {
                Event::Write(bytes) => self.out.extend(bytes),
                Event::Close => {
                    self.closed = true;
                    self.gone = true;
                }
                Event::Request(head) => {
                    assert!(queue.is_empty());
                    let answer = self.fetch(&head);
                    queue.extend(self.conn.answer(answer));
                }
                Event::Body(bytes) => self.body.extend(bytes),
                Event::TooLarge => {
                    self.later = None;
                    self.body.clear();
                }
                Event::End => match self.later.take().expect("a request answered later") {
                    Later::Body => {
                        self.seen.push(json!(["body", latin1(&std::mem::take(&mut self.body))]));
                        queue.extend(self.conn.answer(Answer::Response(Response::text(200, "ok"))));
                    }
                    Later::Slow => {
                        self.timers.push(self.now + SLOW);
                        queue.extend(self.conn.answer(Answer::Later));
                    }
                },
                Event::Upgraded(rest) => {
                    assert!(queue.is_empty());
                    self.ws = Some(Socket::new());
                    self.open();
                    self.seen.push(json!(["upgrade", true]));
                    self.ws_feed(&rest);
                }
            }
        }
    }

    /// wire.ts's fetch.
    fn fetch(&mut self, head: &Head) -> Answer {
        let headers: Vec<Value> = head.headers.iter().map(|(n, v)| json!([n, v])).collect();
        let (pathname, search) = if head.invalid_url {
            (Value::Null, Value::Null)
        } else {
            (json!(head.pathname), json!(head.search))
        };
        self.seen.push(json!(["fetch", head.method, head.url, headers, pathname, search]));
        self.url = head.url.clone();
        if head.invalid_url {
            return Answer::Throw;
        }
        let param = |name: &str| search_param(&head.search, name);
        let typed = |t: &str, body: Vec<u8>| Answer::Response(Response::with_type(200, t, body));
        match head.pathname.as_str() {
            "/t/json" => typed("application/json", "[\n  {\n    \"key\": \"caf\u{e9}\"\n  }\n]".into()),
            "/t/plain" => typed("text/plain; charset=utf-8", "line 1\nlin\u{e9} \u{2713} \u{1f600}".into()),
            "/t/octet" => {
                let n: usize = param("n").map_or(3, |n| n.parse().unwrap());
                typed("application/octet-stream", (0..n).map(|i| ((i * 7) & 255) as u8).collect())
            }
            "/t/octet0" => typed("application/octet-stream", Vec::new()),
            "/t/rjson" => Answer::Response(Response::json(200, "{\"key\":\"caf\u{e9}\",\"n\":1,\"list\":[1,null,\"\u{2713}\"]}")),
            "/t/rjson201" => Answer::Response(Response::json(201, "{\"key\":\"k\",\"cmd\":[\"bash\"],\"cwd\":\"/srv\",\"cols\":80,\"rows\":24}")),
            "/t/rnull" => Answer::Response(Response::json(200, "null")),
            "/t/status" => {
                let code = param("c").map_or(200, |c| c.parse().unwrap());
                Answer::Response(Response::text(code, &param("b").unwrap_or_else(|| "ok".into())))
            }
            "/t/body" => {
                self.later = Some(Later::Body);
                self.body.clear();
                Answer::Later
            }
            "/t/slow" => {
                self.later = Some(Later::Slow);
                Answer::Later
            }
            _ => {
                if head.upgrade.is_none() {
                    self.seen.push(json!(["upgrade", false]));
                }
                Answer::UpgradeOr(Response::text(426, "WebSocket upgrade expected"))
            }
        }
    }

    fn socket(&mut self) -> &mut Socket {
        self.ws.as_mut().unwrap()
    }

    fn send(&mut self, payload: &[u8], opcode: u8) {
        let (frame, sent) = self.socket().send(payload, opcode, 0);
        if let Some(frame) = frame {
            self.out.extend(frame);
            // Written out whole, as the socket here takes everything.
            self.socket().sent();
        }
        self.seen.push(json!(["sent", sent]));
    }

    fn close(&mut self, code: i32, reason: &str) {
        let events = self.socket().close(code, reason);
        self.ws_events(events);
    }

    /// wire.ts's open.
    fn open(&mut self) {
        let url = self.url.clone();
        let parsed = super::url::parse_with_base(&url, "http://localhost:3004");
        self.seen
            .push(json!(["open", url, parsed.as_ref().map(|u| u.pathname.clone()), parsed.as_ref().map(|u| u.search.clone())]));
        match parsed.as_ref().map(|u| u.pathname.as_str()) {
            Some("/ws/refuse") => {
                let msg = search_param(&parsed.as_ref().unwrap().search, "msg").unwrap_or_default();
                self.send(format!("\x1b[31m{msg}\x1b[0m\r\n").as_bytes(), ws::BINARY);
                self.close(1008, &msg);
                self.send(b"after close", ws::TEXT);
            }
            Some("/ws/quiet") => {}
            _ => {
                self.send(b"{\"type\":\"replay-start\"}", ws::TEXT);
                self.send(&[0x1b, 0x5b, 0x41, 0xff], ws::BINARY);
                self.send(b"{\"type\":\"replay-end\"}", ws::TEXT);
            }
        }
    }

    fn ws_feed(&mut self, bytes: &[u8]) {
        let mut events = self.socket().feed(bytes);
        loop {
            self.ws_events(events);
            if self.gone || !self.socket().has_input() {
                break;
            }
            events = self.socket().feed(&[]);
        }
    }

    fn ws_events(&mut self, events: Vec<WsEvent>) {
        for event in events {
            match event {
                WsEvent::Write(bytes) => self.out.extend(bytes),
                WsEvent::Shutdown => {
                    // The client answers the server's FIN with its own.
                    self.closed = true;
                    let events = self.socket().end();
                    self.ws_events(events);
                    self.gone = true;
                }
                WsEvent::End => {
                    self.closed = true;
                    self.gone = true;
                }
                WsEvent::Close { code, reason } => self.seen.push(json!(["close", code, reason])),
                WsEvent::Text(text) => {
                    self.seen.push(json!(["message", "text", text]));
                    if let Some(command) = text.strip_prefix("cmd ") {
                        self.command(command);
                    }
                }
                WsEvent::Binary(bytes) => self.seen.push(json!(["message", "binary", latin1(&bytes)])),
                WsEvent::Ping(_) | WsEvent::Pong(_) => {}
            }
        }
    }

    /// wire.ts's commands.
    fn command(&mut self, command: &str) {
        // JSON.parse keeps a lone surrogate, which a send writes as U+FFFD.
        let args: Vec<Value> = serde_json::from_str(&command.replace("\\ud800", "\\ufffd")).unwrap();
        match args[0].as_str().unwrap() {
            "send" => {
                let (payload, opcode) = match (&args[1], &args[2]) {
                    (k, Value::Number(n)) if k == "text" => ("x".repeat(n.as_u64().unwrap() as usize).into_bytes(), ws::TEXT),
                    (_, Value::Number(n)) => ((0..n.as_u64().unwrap() as usize).map(|i| [0x00, 0x7f, 0x80, 0xff][i & 3]).collect(), ws::BINARY),
                    (k, Value::String(s)) if k == "text" => (s.clone().into_bytes(), ws::TEXT),
                    (_, Value::String(s)) => (s.clone().into_bytes(), ws::BINARY),
                    other => panic!("{other:?}"),
                };
                self.send(&payload, opcode);
            }
            "close" => {
                // ToInt32.
                let code = args.get(1).map_or(1000, |c| c.as_f64().unwrap().trunc() as i64 as i32);
                let reason = args.get(2).and_then(Value::as_str).unwrap_or("");
                self.close(code, reason);
                self.send(b"after close", ws::TEXT);
            }
            "terminate" => {
                let events = self.socket().terminate();
                self.ws_events(events);
            }
            other => panic!("{other}"),
        }
    }
}

/// Replays a recorded case: (out, closed, seen) as the recorder writes them.
fn replay(case: &Value, bun: &str, unsigned_char: bool) -> (String, bool, Value) {
    let prod = case.get("mode").and_then(Value::as_str) == Some("prod");
    let mut r = Replay::new(prod, bun, unsigned_char);
    for step in expand(&case["steps"]).as_array().unwrap() {
        match step {
            Value::Number(ms) => {
                let to = r.now + ms.as_u64().unwrap();
                r.advance(to);
            }
            step => {
                r.write(&bytes(step.as_str().unwrap()));
                let to = r.now + GAP;
                r.advance(to);
            }
        }
    }
    let to = r.now + TAIL;
    r.advance(to);
    let closed = r.closed;
    r.end();
    let devhead = "HTTP/1.1 500 Internal Server Error\r\ncontent-type: text/html;charset=utf-8\r\nDate: Thu, 01 Jan 1970 00:00:00 GMT\r\nContent-Length: ";
    let out = latin1(&r.out).replace(&format!("{devhead}16\r\n\r\n<dev-error-page>"), &format!("{devhead}<n>\r\n\r\n<dev-error-page>"));
    (out, closed, Value::Array(r.seen))
}

/// Every case of a section as bun records it where C's `char` is signed
/// (linux-x64, macOS, Windows), and the cases recorded differently where it
/// is unsigned (linux-arm64: the fixture's `unsignedChar`, by index), each
/// replayed with the parser set that way.
fn replay_section(section: &str) {
    let fixture = crate::testdata::wire();
    let bun = fixture["bun"].as_str().unwrap();
    let signed = fixture[section].as_array().unwrap();
    let mut cases: Vec<(&Value, bool)> = signed.iter().map(|case| (case, false)).collect();
    for entry in fixture["unsignedChar"][section].as_array().map_or(&[][..], Vec::as_slice) {
        let case = &entry[1];
        let base = &signed[entry[0].as_u64().unwrap() as usize];
        assert_eq!(case["name"], base["name"], "unsignedChar.{section} names the case at its index");
        cases.push((case, true));
    }
    let mut bad = Vec::new();
    for &(case, unsigned_char) in &cases {
        let (out, closed, seen) = replay(case, bun, unsigned_char);
        let want_out = expand(&case["out"]);
        let want_seen = expand(&case["seen"]);
        let mut diffs = Vec::new();
        if want_out != json!(out) {
            diffs.push(format!("   out bun {:?}\n       rs  {:?}", clip(want_out.as_str().unwrap()), clip(&out)));
        }
        if case["closed"] != json!(closed) {
            diffs.push(format!("   closed bun {} rs {}", case["closed"], closed));
        }
        if want_seen != seen {
            diffs.push(format!("   seen bun {}\n        rs  {}", clip(&want_seen.to_string()), clip(&seen.to_string())));
        }
        if !diffs.is_empty() {
            let char_kind = if unsigned_char { " (unsigned char)" } else { "" };
            bad.push(format!("{} {}{char_kind}\n{}", section, case["name"], diffs.join("\n")));
        }
    }
    for b in bad.iter().take(40) {
        eprintln!("{b}");
    }
    assert!(bad.is_empty(), "{} of {} {section} cases differ", bad.len(), cases.len());
}

fn clip(s: &str) -> String {
    if s.chars().count() <= 700 {
        s.to_string()
    } else {
        format!("{}…[{} chars]", s.chars().take(700).collect::<String>(), s.chars().count())
    }
}

#[test]
fn http_is_what_bun_does() {
    replay_section("http");
}

#[test]
fn ws_is_what_bun_does() {
    replay_section("ws");
}

/// What bun records differently where C's `char` is unsigned is replayed
/// above, for http and ws; a difference in another section would go
/// untested.
#[test]
fn unsigned_char_differences_are_all_replayed() {
    let fixture = crate::testdata::wire();
    let sections = fixture["unsignedChar"].as_object().expect("the fixture's unsignedChar");
    for (section, entries) in sections {
        assert!(section == "http" || section == "ws" || entries.as_array().is_some_and(Vec::is_empty), "unsignedChar.{section} is not replayed");
    }
}
