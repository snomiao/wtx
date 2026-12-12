//! Bun.serve on the wire, as a client sees it: what bun 1.4.5 (uWebSockets
//! underneath) reads and writes on a connection, as plain state machines
//! and functions (no I/O, no threads, no clocks). The caller reads the
//! socket, feeds the bytes in, and does what comes out: write bytes, run a
//! handler, close.
//!
//! - [`parser`]: uWS's HTTP/1.1 request parser as Bun.serve sets it up
//!   (request lines, header fields, Content-Length, chunked bodies, the 16
//!   KiB head limit, pipelining, the 400/413/431/505 it fails with).
//! - [`http`]: one connection: [`http::Conn`] turns reads into requests for
//!   `fetch`, and fetch's answers into bytes; what bun answers on its own
//!   (`100 Continue`, error pages, the 413 above 128 MiB, `/bun:info`, the
//!   426 of a wrong WebSocket version), when it closes, when it upgrades.
//! - [`url`]: `req.url` as bun builds it from the target and `Host`, and
//!   `new URL(...)` (WebKit's parser, matched with the `url` crate).
//! - [`response`]: the bytes of the Responses wtx makes (status line, header
//!   spelling and order, `Date`, `Content-Length`, HEAD), and `date()`.
//! - [`ws`]: the WebSocket after the 101: frames read ([`ws::Socket`]: all
//!   the close codes and texts of uWS's failures), frames written, the
//!   closing handshake, `ws.send`'s result, the idle timeout.
//!
//! `rs/parity/wire.ts` records what bun does over TCP on 127.0.0.1 (a raw
//! client against a Bun.serve shaped like src/server.ts, in development and
//! production mode) into `rs/src/testdata/wire.json`: about 1200 HTTP
//! exchanges (every response kind and method, odd request lines, hosts,
//! header bytes, heads around 16 KiB, Content-Length and Transfer-Encoding
//! forms, chunked bodies, `Expect`, pipelining with sync and async answers,
//! `/bun:info`, requests split at every byte, a seeded mix), about 270
//! WebSocket exchanges (handshakes, every frame error, fragments, control
//! frames, close codes and reasons both ways, server sends of every length
//! class, a seeded mix), 4500 `new URL()` inputs and 1200 `req.url` cases.
//! The tests in `tests.rs` replay every exchange through these modules, in
//! memory with the recorder's timing, and compare every byte, whether the
//! server closed first, and what the handlers saw.
//!
//! ## Use
//!
//! ```ignore
//! use wtx::wire::{http, response::Response, ws};
//!
//! let mut conn = http::Conn::new(); // or with_config(Config { development, .. })
//! conn.set_date(&http::date(now_secs)); // before feed/answer, when the second changes
//! let mut events: VecDeque<http::Event> = conn.feed(&read).into();
//! while let Some(event) = events.pop_front() {
//!     match event {
//!         http::Event::Write(bytes) => socket.write(&bytes),
//!         http::Event::Close => { socket.shutdown(); break }
//!         http::Event::Request(head) => {
//!             // head.method, url, pathname, search, invalid_url, headers,
//!             // header(name), keep_alive, is_head, upgrade
//!             let answer = if routed { http::Answer::Response(Response::text(200, "ok")) }
//!                 else if needs_body_or_async { http::Answer::Later }
//!                 else { http::Answer::UpgradeOr(Response::text(426, "WebSocket upgrade expected")) };
//!             events.extend(conn.answer(answer));
//!         }
//!         http::Event::Body(bytes) => body.extend(bytes),
//!         http::Event::End => events.extend(conn.answer(answer_now_or_later)),
//!         http::Event::Upgraded(rest) => {
//!             let mut socket = ws::Socket::new();
//!             // run `open` (its sends: socket.send(...)), then socket.feed(&rest)
//!         }
//!     }
//! }
//! ```
//!
//! An answer that comes later (after `Answer::Later` at `End`) is given with
//! `conn.answer(Answer::Response(..))` when it is ready; keep feeding reads
//! meanwhile (a pipelined request then closes the connection, as in bun).
//!
//! WebSocket: `socket.feed(&read)` gives [`ws::WsEvent`]s up to the first
//! message; run its handler (which may call `socket.send`/`close`), then
//! `socket.feed(&[])` while `socket.has_input()`. `Write` is bytes to write
//! (pongs, close frames), `Shutdown` is the FIN after them, `Close {code,
//! reason}` is the close handler, `End` is the TCP close. The peer's FIN is
//! `socket.end()`; the idle timeout is `socket.timeout_secs()` and
//! `socket.on_timeout()`.
//!
//! Free functions: [`http::response`]`(status, content_type, body, &head,
//! date)` and [`response::serialize`] (a Response's bytes),
//! [`http::upgrade_response`]`(&upgrade, date)` (the 101),
//! [`response::date`]`(unix_seconds)` (also `http::date`),
//! [`ws::frame`]`(opcode, payload)`, [`ws::close_frame`]`(code, reason)`,
//! [`url::request_url`], [`url::parse`], [`url::parse_with_base`].

pub mod http;
pub mod parser;
pub mod response;
pub mod url;
pub mod ws;

#[cfg(test)]
mod tests;
