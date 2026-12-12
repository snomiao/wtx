//! The sockets: each connection read on the one thread, through
//! rs/src/wire (Bun.serve as a client sees it), its requests handed to the
//! handlers of rs/src/api.rs in order, and a WebSocket's frames to and from
//! them.
//!
//! Writes are made at once where the socket takes them, as uWS makes them:
//! what it does not take waits for a writer task (`ws.send` then says -1),
//! and a WebSocket with more than 16 MiB waiting drops what is sent to it
//! (and answers no ping). An HTTP request read while the response before it
//! still waits to be written closes the connection at once, what waits
//! dropped: uWS keeps no queue behind a response (HttpContext.h: a request
//! while HTTP_RESPONSE_PENDING closes the socket; a response's body,
//! written with `tryEnd`, is pending until the socket has taken it). So a
//! client that sends and never reads holds one response at most.
//!
//! Nor does a client that stops reading hold its connection: as uWS's
//! timeouts do, the idle timeout starts again only where the socket took
//! some of what waited (`onWritable`), and when it ends the socket closes
//! at once, what waits dropped (HttpContext.h's `onTimeout` and a
//! WebSocket's `onTimeout`, `onEnd`: `us_socket_close`). A FIN after an
//! HTTP response (`Connection: close`) waits as long for the socket to
//! take the rest.
//!
//! Reads go through one buffer for all connections, kept by the thread.

use super::{with_core, Shared};
use crate::api::{self, Frame, Head, Outcome};
use crate::wire::response::{ContentType, Response};
use crate::wire::{http, ws};
use crate::{js, render, server, term_summary};
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::io::ErrorKind;
use std::net::SocketAddr;
use std::os::fd::AsRawFd;
use std::rc::Rc;
use std::time::{Duration, Instant};
use tokio::net::TcpStream;

/// How long an HTTP connection may stay silent (bun's default idleTimeout).
const HTTP_IDLE: Duration = Duration::from_secs(10);

/// One connection's writing side, and its WebSocket once it is one.
pub(crate) struct Client {
    stream: Rc<TcpStream>,
    out: RefCell<Vec<u8>>,
    wake: tokio::sync::Notify,
    /// The socket is gone.
    gone: Cell<bool>,
    /// Closed at once (uWS's `close()`): no FIN after what waited, which is
    /// dropped.
    aborted: Cell<bool>,
    /// End the socket (its FIN) once what waits is written.
    ending: Cell<bool>,
    /// How long that end waits for the socket to take some of what waits
    /// (none: as long as the reading side keeps the connection), counted
    /// from when it was asked or the last write that went through.
    end_limit: Cell<Option<(Instant, Duration)>>,
    /// When the timeout last started again from the writing side: the
    /// writer wrote some of what waited (uWS's `onWritable`), or a
    /// WebSocket message went out whole (`resetIdleTimeoutOnSend`).
    active_at: Cell<Instant>,
    socket: RefCell<Option<ws::Socket>>,
    /// The close handler ran for this WebSocket.
    close_handled: Cell<bool>,
}

enum Written {
    All,
    Partly,
    Gone,
}

impl Client {
    fn new(stream: Rc<TcpStream>) -> Client {
        Client {
            stream,
            out: RefCell::new(Vec::new()),
            wake: tokio::sync::Notify::new(),
            gone: Cell::new(false),
            aborted: Cell::new(false),
            ending: Cell::new(false),
            end_limit: Cell::new(None),
            active_at: Cell::new(Instant::now()),
            socket: RefCell::new(None),
            close_handled: Cell::new(false),
        }
    }

    /// Writes what the socket takes now; the rest waits.
    fn write(&self, bytes: &[u8]) -> Written {
        if self.gone.get() {
            return Written::Gone;
        }
        if bytes.is_empty() {
            return Written::All;
        }
        if !self.out.borrow().is_empty() {
            self.out.borrow_mut().extend_from_slice(bytes);
            self.wake.notify_one();
            return Written::Partly;
        }
        match self.stream.try_write(bytes) {
            Ok(n) if n == bytes.len() => Written::All,
            Ok(n) => {
                self.out.borrow_mut().extend_from_slice(&bytes[n..]);
                self.wake.notify_one();
                Written::Partly
            }
            Err(e) if e.kind() == ErrorKind::WouldBlock => {
                self.out.borrow_mut().extend_from_slice(bytes);
                self.wake.notify_one();
                Written::Partly
            }
            Err(_) => {
                self.gone.set(true);
                Written::Gone
            }
        }
    }

    /// The FIN, once what waits is written.
    fn end(&self) {
        self.ending.set(true);
        self.wake.notify_one();
    }

    /// The FIN once what waits is written, or the socket closed (what waits
    /// dropped) if it takes none of it for `limit`: an HTTP connection's
    /// timeout.
    fn end_within(&self, limit: Duration) {
        self.end_limit.set(Some((Instant::now(), limit)));
        self.end();
    }

    /// Whether written bytes wait for the socket to take them.
    fn backed_up(&self) -> bool {
        !self.out.borrow().is_empty()
    }

    /// `us_socket_close`: the socket closes now, what waits is dropped.
    fn abort(&self) {
        self.aborted.set(true);
        self.gone.set(true);
        *self.out.borrow_mut() = Vec::new();
        self.wake.notify_one();
    }

    /// `ws.send(data)`: the bytes sent, -1 when they wait behind others, 0
    /// when dropped.
    pub(crate) fn send(&self, frame: &Frame) -> f64 {
        let (opcode, payload) = super::frame_bytes(frame);
        let buffered = self.out.borrow().len();
        let sent = match self.socket.borrow_mut().as_mut() {
            Some(socket) => socket.send(payload, opcode, buffered),
            None => (None, 0),
        };
        match sent {
            (Some(bytes), n) => match self.write(&bytes) {
                Written::All => {
                    if let Some(socket) = self.socket.borrow_mut().as_mut() {
                        socket.sent();
                    }
                    self.active_at.set(Instant::now());
                    n as f64
                }
                Written::Partly => -1.0,
                Written::Gone => 0.0,
            },
            (None, n) => n as f64,
        }
    }

    /// `ws.close(code, reason)`: the close frame and the FIN after it; the
    /// caller runs the close handler once the handler that closed returns.
    pub(crate) fn close(&self, code: u16, reason: &str) {
        let events = match self.socket.borrow_mut().as_mut() {
            Some(socket) => socket.close(i32::from(code), reason),
            None => Vec::new(),
        };
        for event in events {
            match event {
                ws::WsEvent::Write(bytes) => {
                    self.write(&bytes);
                }
                ws::WsEvent::Shutdown => self.end(),
                ws::WsEvent::End => self.abort(),
                _ => {}
            }
        }
    }
}

/// Writes what waits, as the socket takes it; then the FIN, when asked.
/// It lets go of the socket (and so closes it) as soon as it is aborted,
/// writable or not.
async fn writer(client: Rc<Client>) {
    loop {
        if client.aborted.get() {
            return;
        }
        if client.out.borrow().is_empty() {
            if client.ending.get() || client.gone.get() {
                // SAFETY: the descriptor is the stream's, open while it lives.
                unsafe { libc::shutdown(client.stream.as_raw_fd(), libc::SHUT_WR) };
                return;
            }
            client.wake.notified().await;
            continue;
        }
        let deadline = match client.end_limit.get() {
            Some((asked, limit)) if client.ending.get() => Some(asked.max(client.active_at.get()) + limit),
            _ => None,
        };
        let writable = tokio::select! {
            writable = client.stream.writable() => writable,
            // More to write, or the end asked for or come.
            () = client.wake.notified() => continue,
            () = sleep_until(deadline) => {
                client.abort();
                continue;
            }
        };
        if writable.is_err() {
            break;
        }
        let result = client.stream.try_write(&client.out.borrow());
        match result {
            Ok(n) => {
                let mut out = client.out.borrow_mut();
                out.drain(..n);
                if out.is_empty() {
                    // All written: the buffer goes, as uWS's BackPressure
                    // lets go of its allocation once drained.
                    *out = Vec::new();
                }
                drop(out);
                if n > 0 {
                    client.active_at.set(Instant::now());
                }
            }
            Err(e) if e.kind() == ErrorKind::WouldBlock => {}
            Err(_) => break,
        }
    }
    client.gone.set(true);
    *client.out.borrow_mut() = Vec::new();
}

/// Waits until `deadline`, or for ever.
async fn sleep_until(deadline: Option<Instant>) {
    match deadline {
        Some(deadline) => tokio::time::sleep_until(deadline.into()).await,
        None => std::future::pending().await,
    }
}

/// `read` with a timeout that starts again wherever the writing side was
/// active while it ran ([`Client::active_at`]): Idle after `idle` without
/// a read or that. `drained` says the timeout armed after such a write.
async fn read_or_idle(stream: &TcpStream, client: &Client, idle: Option<Duration>, mut drained: impl FnMut() -> Option<Duration>) -> Read {
    let Some(mut idle) = idle else {
        return read(stream, None).await;
    };
    let mut since = Instant::now();
    loop {
        let left = (since + idle).saturating_duration_since(Instant::now());
        match read(stream, Some(left)).await {
            Read::Idle if client.active_at.get() > since => {
                since = client.active_at.get();
                match drained() {
                    Some(again) => idle = again,
                    None => return read(stream, None).await,
                }
            }
            other => return other,
        }
    }
}

/// What a read came to.
enum Read {
    Data(Vec<u8>),
    /// The peer's FIN, or an error.
    End,
    /// Nothing within the time given.
    Idle,
}

thread_local! {
    /// The buffer every connection reads into (uSockets' receive buffer is
    /// one per loop too).
    static READ_BUFFER: RefCell<Vec<u8>> = RefCell::new(vec![0u8; 64 * 1024]);
}

async fn read(stream: &TcpStream, idle: Option<Duration>) -> Read {
    loop {
        let ready = match idle {
            Some(idle) => match tokio::time::timeout(idle, stream.readable()).await {
                Ok(ready) => ready,
                Err(_) => return Read::Idle,
            },
            None => stream.readable().await,
        };
        if ready.is_err() {
            return Read::End;
        }
        let read = READ_BUFFER.with(|buf| {
            let mut buf = buf.borrow_mut();
            match stream.try_read(&mut buf) {
                Ok(0) => Some(Read::End),
                Ok(n) => Some(Read::Data(buf[..n].to_vec())),
                Err(e) if e.kind() == ErrorKind::WouldBlock => None,
                Err(_) => Some(Read::End),
            }
        });
        if let Some(read) = read {
            return read;
        }
    }
}

/// A request whose answer comes later: its body first, or work off the
/// thread (git; a screen rendered).
enum Waiting {
    Body { pending: api::Pending, body: Vec<u8> },
    Off(Outcome),
}

/// Whether an outcome takes work that is done off the thread: git, and
/// xterm's screen, which may take seconds (the TypeScript renders in bun's
/// timer, between other requests).
fn off_thread(outcome: &Outcome) -> bool {
    matches!(outcome, Outcome::Git { .. } | Outcome::Render { .. } | Outcome::Summary { .. })
}

/// `/bun:info`'s body: bun's version (the one the parity cases are run
/// with) and the system, as bun 1.4.5 names them (`BunInfo` in
/// src/runtime/server/server_body.rs, `generate_platform::for_os` in
/// src/analytics/lib.rs): `linux` with the kernel's release, or `wsl` where
/// that release names Microsoft; `macos` with the product version
/// (`kern.osproductversion`, empty where it takes 32 bytes or more); and
/// the architecture as `x64` or `arm`. Worked out once, as bun does.
fn bun_info() -> String {
    static INFO: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    INFO.get_or_init(|| {
        let (os, version) = platform();
        let arch = match std::env::consts::ARCH {
            "x86_64" => "x64",
            "aarch64" => "arm",
            other => other,
        };
        http::bun_info(super::BUN_VERSION, os, arch, &version)
    })
    .clone()
}

#[cfg(target_os = "macos")]
fn platform() -> (&'static str, String) {
    let mut name = [0u8; 32];
    let mut len: libc::size_t = name.len() - 1;
    // SAFETY: the buffer holds `len` bytes, and its last stays a NUL.
    let rc = unsafe { libc::sysctlbyname(c"kern.osproductversion".as_ptr(), name.as_mut_ptr().cast(), &mut len, std::ptr::null_mut(), 0) };
    let version = if rc == -1 {
        String::new()
    } else {
        let end = name.iter().position(|b| *b == 0).unwrap_or(name.len());
        String::from_utf8_lossy(&name[..end]).into_owned()
    };
    ("macos", version)
}

#[cfg(not(target_os = "macos"))]
fn platform() -> (&'static str, String) {
    // SAFETY: uname fills the struct given.
    let release = unsafe {
        let mut name: libc::utsname = std::mem::zeroed();
        if libc::uname(&mut name) == 0 {
            std::ffi::CStr::from_ptr(name.release.as_ptr()).to_string_lossy().into_owned()
        } else {
            String::new()
        }
    };
    (if release.contains("microsoft") { "wsl" } else { "linux" }, release)
}

/// One connection, from accept to its end.
pub(crate) async fn connection(shared: Shared, stream: TcpStream, peer: SocketAddr, host: String) {
    let _ = stream.set_nodelay(true);
    let stream = Rc::new(stream);
    let client = Rc::new(Client::new(stream.clone()));
    tokio::task::spawn_local(writer(client.clone()));
    let ip = peer.ip().to_string();
    let mut conn =
        http::Conn::with_config(http::Config { development: true, hostname: Some(host), peer_is_loopback: peer.ip().is_loopback(), bun_info: bun_info(), development_error_page: String::new(), unsigned_char: crate::wire::parser::UNSIGNED_CHAR });
    let mut events: VecDeque<http::Event> = VecDeque::new();
    let mut waiting: Option<Waiting> = None;
    let mut upgrade_id = Upgrading { shared: shared.clone(), id: None };
    let mut later: Option<tokio::sync::oneshot::Receiver<Response>> = None;
    loop {
        while let Some(event) = events.pop_front() {
            match event {
                http::Event::Write(bytes) => {
                    client.write(&bytes);
                }
                http::Event::Close => {
                    client.end_within(HTTP_IDLE);
                    return;
                }
                http::Event::Request(head) => {
                    if client.backed_up() {
                        client.abort();
                        return;
                    }
                    let req = api::Request {
                        method: head.method.clone(),
                        pathname: head.pathname.clone(),
                        search: head.search.clone(),
                        authorization: head.header("authorization"),
                        websocket: head.upgrade.is_some(),
                        body: Vec::new(),
                        ip: ip.clone(),
                        invalid_url: head.invalid_url,
                    };
                    let answer = match with_core(&shared, |server, world| server.fetch_head(world, &req)) {
                        Head::Done(Outcome::Upgrade { client: id }) => {
                            upgrade_id.set(id);
                            http::Answer::UpgradeOr(Response::text(426, "WebSocket upgrade expected"))
                        }
                        Head::Done(outcome) if off_thread(&outcome) => {
                            waiting = Some(Waiting::Off(outcome));
                            http::Answer::Later
                        }
                        Head::Done(outcome) => {
                            let response = respond(outcome);
                            // The upgrade line, where `server.upgrade(req)` said no.
                            if response.status == 426 && response.body == b"WebSocket upgrade expected" {
                                http::Answer::UpgradeOr(response)
                            } else {
                                http::Answer::Response(response)
                            }
                        }
                        Head::Body(pending) => {
                            waiting = Some(Waiting::Body { pending, body: Vec::new() });
                            http::Answer::Later
                        }
                    };
                    conn.set_date(&super::date_now());
                    events.extend(conn.answer(answer));
                }
                http::Event::Body(bytes) => {
                    if let Some(Waiting::Body { body, .. }) = &mut waiting {
                        body.extend_from_slice(&bytes);
                    }
                }
                http::Event::TooLarge => {
                    if let Some(Waiting::Body { pending, .. }) = waiting.take() {
                        with_core(&shared, |server, world| server.body_failed(world, &pending));
                    }
                }
                http::Event::End => match waiting.take() {
                    Some(Waiting::Body { pending, body }) => {
                        let outcome = with_core(&shared, |server, world| server.fetch_body(world, &pending, &body));
                        let answer = if off_thread(&outcome) {
                            later = Some(work(&shared, outcome));
                            http::Answer::Later
                        } else {
                            http::Answer::Response(respond(outcome))
                        };
                        conn.set_date(&super::date_now());
                        events.extend(conn.answer(answer));
                    }
                    Some(Waiting::Off(outcome)) => {
                        later = Some(work(&shared, outcome));
                        events.extend(conn.answer(http::Answer::Later));
                    }
                    None => {}
                },
                http::Event::Upgraded(rest) => {
                    let id = upgrade_id.id.take().expect("an upgraded request");
                    websocket(shared, client, stream, id, rest).await;
                    return;
                }
            }
        }
        // Read on, or take the answer worked out off the thread when it
        // comes first.
        let answered = match later.as_mut() {
            Some(receiver) => tokio::select! {
                answer = receiver => Some(answer.unwrap_or_else(|_| respond(Outcome::Unported("the work was lost")))),
                read = read(&stream, None) => {
                    conn.set_date(&super::date_now());
                    events.extend(match read { Read::Data(bytes) => conn.feed(&bytes), _ => conn.end() });
                    None
                }
            },
            None => {
                let read = read_or_idle(&stream, &client, Some(HTTP_IDLE), || Some(HTTP_IDLE)).await;
                conn.set_date(&super::date_now());
                if matches!(read, Read::Idle) && client.backed_up() {
                    // uWS's onTimeout: `us_socket_close_now`, the rest of
                    // the response dropped.
                    client.abort();
                    return;
                }
                events.extend(match read {
                    Read::Data(bytes) => conn.feed(&bytes),
                    Read::End | Read::Idle => conn.end(),
                });
                None
            }
        };
        if let Some(response) = answered {
            later = None;
            conn.set_date(&super::date_now());
            events.extend(conn.answer(http::Answer::Response(response)));
        }
    }
}

/// The Response of a handler's outcome.
fn respond(outcome: Outcome) -> Response {
    let (status, content_type, body) = match outcome {
        Outcome::Response { status, content_type, body } => (status, content_type, body),
        Outcome::Render { data, cols, rows, tail, offset } => (200, "text/plain; charset=utf-8", render::render_terminal_buffer(&data, cols, rows, tail, offset).into_bytes()),
        Outcome::Summary { data, cols, rows, session_key, last_activity } => {
            let text = render::render_terminal_buffer(&data, cols, rows, 1.0, 0.0);
            let fields = term_summary::summarize(&text).ok().and_then(|s| s.json_fields()).unwrap_or_default();
            let body = format!("{{{fields},\"sessionKey\":{},\"lastActivity\":{}}}", js::json_string(&session_key), js::json_number(last_activity).unwrap_or_default());
            (200, "application/json;charset=utf-8", body.into_bytes())
        }
        Outcome::Unported(reason) => (500, "text/plain;charset=utf-8", format!("internal error: {reason}").into_bytes()),
        Outcome::Git { .. } | Outcome::Upgrade { .. } => (500, "text/plain;charset=utf-8", b"internal error".to_vec()),
    };
    let content_type = match content_type {
        "text/plain;charset=utf-8" => ContentType::Text,
        "application/json;charset=utf-8" => ContentType::Json,
        other => ContentType::Header(other.to_string()),
    };
    Response { status, content_type, body }
}

fn could_not_run_git() -> Outcome {
    Outcome::Response { status: 500, content_type: "text/plain;charset=utf-8", body: b"could not run git".to_vec() }
}

/// The response of an outcome, worked out on a thread of its own (here,
/// where the system gives no more threads).
fn work(shared: &Shared, outcome: Outcome) -> tokio::sync::oneshot::Receiver<Response> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    let job: Box<dyn FnOnce() -> Response + Send> = match outcome {
        Outcome::Git { cwd } => {
            let env = {
                let core = shared.borrow();
                server::scrub_secrets(core.world.env_list_ref(), false)
            };
            Box::new(move || respond(run_git(&cwd, &env)))
        }
        outcome => Box::new(move || respond(outcome)),
    };
    // The job comes back where the thread cannot be had.
    let (give, take) = std::sync::mpsc::channel::<Box<dyn FnOnce() -> Response + Send>>();
    let started = std::thread::Builder::new().spawn(move || {
        if let Ok(job) = take.recv() {
            let _ = tx.send(job());
        }
    });
    match started {
        Ok(_) => {
            let _ = give.send(job);
        }
        Err(_) => {
            // The thread was never made: its closure, and so `tx`, is gone.
            let (tx, rx) = tokio::sync::oneshot::channel();
            let _ = tx.send(job());
            return rx;
        }
    }
    rx
}

/// GET /sessions/:key/git: git three times in the session's directory, with
/// the environment a session gets.
fn run_git(cwd: &str, env: &[(String, String)]) -> Outcome {
    let mut outputs = Vec::new();
    for args in api::GIT_ARGS {
        let output = std::process::Command::new("git")
            .arg("-C")
            .arg(cwd)
            .args(args)
            .env_clear()
            .envs(env.iter().map(|(k, v)| (k, v)))
            .stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .output();
        match output {
            Ok(output) => outputs.push(js::text_decode(&output.stdout)),
            Err(_) => return could_not_run_git(),
        }
    }
    api::git_answer(&outputs[0], &outputs[1], &outputs[2])
}

/// A connection that became a WebSocket (the 101 is written): the open
/// handler, then its frames until it closes.
async fn websocket(shared: Shared, client: Rc<Client>, stream: Rc<TcpStream>, id: usize, rest: Vec<u8>) {
    *client.socket.borrow_mut() = Some(ws::Socket::new());
    shared.borrow().world.add_client(id, client.clone());
    with_core(&shared, |server, world| {
        let _ = server.ws_open(world, id);
    });
    let mut events: VecDeque<ws::WsEvent> = feed(&client, &rest);
    loop {
        while let Some(event) = events.pop_front() {
            match event {
                ws::WsEvent::Text(text) => with_core(&shared, |server, world| {
                    let _ = server.ws_message(world, id, &Frame::Text(text));
                }),
                ws::WsEvent::Binary(bytes) => with_core(&shared, |server, world| {
                    let _ = server.ws_message(world, id, &Frame::Binary(bytes));
                }),
                ws::WsEvent::Ping(_) | ws::WsEvent::Pong(_) => {}
                ws::WsEvent::Write(bytes) => {
                    client.write(&bytes);
                }
                ws::WsEvent::Shutdown => client.end(),
                ws::WsEvent::Close { .. } => closed(&shared, &client, id),
                ws::WsEvent::End => {
                    // `us_socket_close`: what waits is dropped.
                    closed(&shared, &client, id);
                    client.abort();
                    return;
                }
            }
            // What came after a message is read once its handler has run.
            if events.is_empty() && client.socket.borrow().as_ref().is_some_and(ws::Socket::has_input) {
                events.extend(feed(&client, &[]));
            }
        }
        let timeout = |client: &Client| client.socket.borrow().as_ref().and_then(ws::Socket::timeout_secs).map(|s| Duration::from_secs(u64::from(s)));
        let idle = timeout(&client);
        let read = read_or_idle(&stream, &client, idle, || {
            if let Some(socket) = client.socket.borrow_mut().as_mut() {
                socket.drained();
            }
            timeout(&client)
        });
        let more = match read.await {
            Read::Data(bytes) => feed(&client, &bytes),
            Read::End => client.socket.borrow_mut().as_mut().map(ws::Socket::end).unwrap_or_default().into(),
            Read::Idle => client.socket.borrow_mut().as_mut().map(ws::Socket::on_timeout).unwrap_or_default().into(),
        };
        events.extend(more);
    }
}

fn feed(client: &Client, bytes: &[u8]) -> VecDeque<ws::WsEvent> {
    let buffered = client.out.borrow().len();
    client
        .socket
        .borrow_mut()
        .as_mut()
        .map(|socket| {
            socket.set_buffered(buffered);
            socket.feed(bytes)
        })
        .unwrap_or_default()
        .into()
}

/// The client `fetch` made for a WebSocket handshake, until the connection
/// is one: let go of if it never becomes one.
struct Upgrading {
    shared: Shared,
    id: Option<usize>,
}

impl Upgrading {
    fn set(&mut self, id: usize) {
        if let Some(old) = self.id.replace(id) {
            self.shared.borrow_mut().server.drop_client(old);
        }
    }
}

impl Drop for Upgrading {
    fn drop(&mut self) {
        if let Some(id) = self.id.take() {
            if let Ok(mut core) = self.shared.try_borrow_mut() {
                core.server.drop_client(id);
            }
        }
    }
}

/// The close handler, once.
pub(crate) fn closed(shared: &Shared, client: &Client, id: usize) {
    if client.close_handled.replace(true) {
        return;
    }
    with_core(shared, |server, world| server.ws_close(world, id));
    shared.borrow().world.remove_client(id);
}
