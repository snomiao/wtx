//! wtx's server in Rust.
//!
//! wtx is one long-running server, and the binary cannot hand a request
//! back to the JavaScript once it has started listening: it either answers
//! every request exactly as src/server.ts and Bun.serve do, or it hands the
//! whole invocation back before it starts (rs/src/main.rs, rs/src/serve).
//! The modules, each proven against the TypeScript's own functions or bun
//! itself (rs/parity/record.ts, rs/parity/render.ts and rs/parity/wire.ts
//! write what they answered into rs/src/testdata, and the tests here
//! compare):
//!
//! - [`js`]: what the TypeScript takes from JavaScript (parseInt, String of a
//!   number, JSON.parse and JSON.stringify with JavaScript's strings, trim,
//!   decodeURIComponent, URLSearchParams, TextDecoder);
//! - [`term_summary`]: src/term-summary.ts, what `/summary` says;
//! - [`render`]: the screen @xterm/headless renders from a session's
//!   output (`?strip=1`, `tail`, `offset`, `/summary`), proven against what
//!   rs/parity/render.ts records from renderTerminalBuffer;
//! - [`server`]: the pieces of src/server.ts (session keys, working
//!   directories, sizes, the replay buffer, OSC 7, the PTY's environment,
//!   `/status`, the fallback renderer);
//! - [`api`]: the HTTP and WebSocket handlers over a table of sessions, with
//!   the PTY, git, the clock and the clients behind a trait;
//! - [`wire`]: Bun.serve's HTTP and WebSocket as a client sees them (uWS's
//!   parser and answers, req.url, the heads of responses, frames);
//! - `serve` (feature "serve", on by default; Unix): the server itself, on
//!   one thread, with a PTY per session as bun-pty makes it. The binary runs
//!   it on Linux and macOS (x64, arm64), where rs/parity.json proves it
//!   answers as wtx.mjs does, and only for a start-up it follows exactly
//!   (`serve::plan`).

pub mod api;
pub mod js;
pub mod render;
#[cfg(all(feature = "serve", unix))]
pub mod serve;
pub mod server;
pub mod term_summary;
pub mod wire;

#[cfg(test)]
mod testdata;
