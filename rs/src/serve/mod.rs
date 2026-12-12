//! The native server (feature "serve"): what `wtx` does when the binary
//! runs it instead of handing it to wtx.mjs.
//!
//! [`plan`] decides before anything is printed or listens: it hands back
//! (returns None) wherever bun would do something this server does not
//! reproduce, writes the zsh start-up files as server.ts does when it is
//! loaded, and binds the address, so that a port in use or an address the
//! machine lacks is reported by bun in its own words. [`run`] then prints
//! the start-up line and serves forever on one thread, as bun does: every
//! handler of rs/src/api.rs runs there, between reads of the sockets and of
//! the PTYs, so that what JavaScript does in one go is done in one go here.
//!
//! What it hands back (see [`plan`]): other platforms than Linux and macOS
//! on x64 and arm64 (those a parity job runs on); `--help`,
//! `--version` and their short forms; arguments or variables that are not
//! UTF-8, a name given twice; the variables bun or JavaScriptCore read for
//! themselves (`BUN_*` but BUN_INSTALL, `NODE_*`, `JSC_*`, `MIMALLOC_*`,
//! `ICU_*`, `UV_*`); FORCE_COLOR, and NO_COLOR on a terminal (bun's own
//! rules for colouring console.error, which it does on a terminal); a .env
//! file bun would load, a bunfig.toml here or the user's own, a
//! package.json, tsconfig.json or jsconfig.json here or above that is not
//! plain JSON (bun reports it); a TERMINAL_WS_PORT that parseInt does not
//! make a port of, a TERMINAL_WS_HOST that is not an IPv4 address written
//! plainly; a temp directory where the zsh files cannot be written; and an
//! address that cannot be bound.

mod large;
mod net;
pub mod pty;

use crate::api::{self, Config, Effect, Frame};
use crate::{js, server};
use std::cell::RefCell;
use std::collections::HashMap;
use std::io::Write as _;
use std::rc::Rc;
use std::sync::Arc;

pub use large::LargeBlocks;

/// What [`plan`] found, for [`run`].
pub struct Plan {
    listener: std::net::TcpListener,
    port: u16,
    config: Config,
    env: Vec<(String, String)>,
    cwd: String,
    /// TERMINAL_WS_HOST, the `hostname` Bun.serve is given.
    host: String,
}

/// The bun whose server this one is (the one the parity cases run with):
/// what `/bun:info` says.
pub const BUN_VERSION: &str = "1.4.5";

/// The files bun loads from the working directory before the program
/// starts (.env, .env.local, .env.<NODE_ENV> and its .local).
const ENV_FILES: [&str; 8] = [".env", ".env.local", ".env.development", ".env.development.local", ".env.production", ".env.production.local", ".env.test", ".env.test.local"];

/// Variables bun, JavaScriptCore or their allocators act on themselves.
fn runtime_variable(name: &str) -> bool {
    (name.starts_with("BUN_") && name != "BUN_INSTALL") || ["NODE_", "JSC_", "MIMALLOC_", "ICU_", "UV_"].iter().any(|p| name.starts_with(p))
}

/// node's path.normalize for POSIX paths.
pub fn normalize(path: &str) -> String {
    if path.is_empty() {
        return ".".into();
    }
    let absolute = path.starts_with('/');
    let trailing = path.ends_with('/');
    let mut parts: Vec<&str> = Vec::new();
    for segment in path.split('/') {
        match segment {
            "" | "." => {}
            ".." => {
                if parts.last().is_some_and(|last| *last != "..") {
                    parts.pop();
                } else if !absolute {
                    parts.push("..");
                }
            }
            other => parts.push(other),
        }
    }
    let mut out = parts.join("/");
    if out.is_empty() && !absolute {
        out = ".".into();
    }
    if !out.is_empty() && trailing && out != "." {
        out.push('/');
    } else if out == "." && trailing {
        out = "./".into();
    }
    if absolute {
        format!("/{out}")
    } else {
        out
    }
}

/// os.tmpdir() as bun has it: TMPDIR, TMP or TEMP (an empty one counts as
/// none), else /tmp, without one trailing slash.
fn tmpdir(env: &HashMap<&str, &str>) -> String {
    let dir = ["TMPDIR", "TMP", "TEMP"].iter().filter_map(|n| env.get(n).copied()).find(|v| !v.is_empty()).unwrap_or("/tmp");
    if dir.len() > 1 && dir.ends_with('/') {
        dir[..dir.len() - 1].to_string()
    } else {
        dir.to_string()
    }
}

/// os.hostname().
pub fn hostname() -> String {
    let mut buf = vec![0u8; 256];
    // SAFETY: the buffer is as long as said.
    let ok = unsafe { libc::gethostname(buf.as_mut_ptr().cast(), buf.len()) } == 0;
    if !ok {
        return String::new();
    }
    let end = buf.iter().position(|b| *b == 0).unwrap_or(buf.len());
    String::from_utf8_lossy(&buf[..end]).into_owned()
}

/// Whether a file bun reads as JSON (and reports when it cannot) is there
/// and is not plain JSON.
fn unreadable_json(path: &std::path::Path) -> bool {
    match std::fs::read(path) {
        Ok(bytes) => std::str::from_utf8(&bytes).ok().and_then(|text| serde_json_lite::valid(text).then_some(())).is_none(),
        Err(e) => e.kind() != std::io::ErrorKind::NotFound,
    }
}

/// A small, strict JSON validator (RFC 8259), for [`unreadable_json`].
mod serde_json_lite {
    pub fn valid(text: &str) -> bool {
        let b = text.as_bytes();
        let mut i = 0;
        skip(b, &mut i);
        if !value(b, &mut i, 0) {
            return false;
        }
        skip(b, &mut i);
        i == b.len()
    }
    fn skip(b: &[u8], i: &mut usize) {
        while *i < b.len() && matches!(b[*i], b' ' | b'\t' | b'\n' | b'\r') {
            *i += 1;
        }
    }
    fn value(b: &[u8], i: &mut usize, depth: usize) -> bool {
        if depth > 256 || *i >= b.len() {
            return false;
        }
        match b[*i] {
            b'{' => {
                *i += 1;
                skip(b, i);
                if *i < b.len() && b[*i] == b'}' {
                    *i += 1;
                    return true;
                }
                loop {
                    skip(b, i);
                    if !string(b, i) {
                        return false;
                    }
                    skip(b, i);
                    if *i >= b.len() || b[*i] != b':' {
                        return false;
                    }
                    *i += 1;
                    skip(b, i);
                    if !value(b, i, depth + 1) {
                        return false;
                    }
                    skip(b, i);
                    match b.get(*i) {
                        Some(b',') => *i += 1,
                        Some(b'}') => {
                            *i += 1;
                            return true;
                        }
                        _ => return false,
                    }
                }
            }
            b'[' => {
                *i += 1;
                skip(b, i);
                if *i < b.len() && b[*i] == b']' {
                    *i += 1;
                    return true;
                }
                loop {
                    skip(b, i);
                    if !value(b, i, depth + 1) {
                        return false;
                    }
                    skip(b, i);
                    match b.get(*i) {
                        Some(b',') => *i += 1,
                        Some(b']') => {
                            *i += 1;
                            return true;
                        }
                        _ => return false,
                    }
                }
            }
            b'"' => string(b, i),
            b't' => word(b, i, b"true"),
            b'f' => word(b, i, b"false"),
            b'n' => word(b, i, b"null"),
            _ => number(b, i),
        }
    }
    fn word(b: &[u8], i: &mut usize, w: &[u8]) -> bool {
        if b[*i..].starts_with(w) {
            *i += w.len();
            true
        } else {
            false
        }
    }
    fn string(b: &[u8], i: &mut usize) -> bool {
        if b.get(*i) != Some(&b'"') {
            return false;
        }
        *i += 1;
        while *i < b.len() {
            match b[*i] {
                b'"' => {
                    *i += 1;
                    return true;
                }
                b'\\' => {
                    *i += 1;
                    match b.get(*i) {
                        Some(b'"' | b'\\' | b'/' | b'b' | b'f' | b'n' | b'r' | b't') => *i += 1,
                        Some(b'u') => {
                            if b.len() < *i + 5 || !b[*i + 1..*i + 5].iter().all(u8::is_ascii_hexdigit) {
                                return false;
                            }
                            *i += 5;
                        }
                        _ => return false,
                    }
                }
                c if c < 0x20 => return false,
                _ => *i += 1,
            }
        }
        false
    }
    fn number(b: &[u8], i: &mut usize) -> bool {
        let start = *i;
        if b.get(*i) == Some(&b'-') {
            *i += 1;
        }
        match b.get(*i) {
            Some(b'0') => *i += 1,
            Some(b'1'..=b'9') => {
                while b.get(*i).is_some_and(u8::is_ascii_digit) {
                    *i += 1;
                }
            }
            _ => return false,
        }
        if b.get(*i) == Some(&b'.') {
            *i += 1;
            if !b.get(*i).is_some_and(u8::is_ascii_digit) {
                return false;
            }
            while b.get(*i).is_some_and(u8::is_ascii_digit) {
                *i += 1;
            }
        }
        if matches!(b.get(*i), Some(b'e' | b'E')) {
            *i += 1;
            if matches!(b.get(*i), Some(b'+' | b'-')) {
                *i += 1;
            }
            if !b.get(*i).is_some_and(u8::is_ascii_digit) {
                return false;
            }
            while b.get(*i).is_some_and(u8::is_ascii_digit) {
                *i += 1;
            }
        }
        *i > start
    }
}

/// Everything decided before the server prints or listens: None hands the
/// invocation back to wtx.mjs.
pub fn plan(args: &[String]) -> Option<Plan> {
    // Where a parity job proves it (the workflow's parity-platforms): Linux
    // and macOS, on x64 and arm64.
    if !cfg!(all(any(target_os = "linux", target_os = "macos"), any(target_arch = "x86_64", target_arch = "aarch64"))) {
        return None;
    }
    // src/cli-info.ts answers these without starting the server.
    if args.iter().any(|a| matches!(a.as_str(), "--help" | "-h" | "--version" | "-v")) {
        return None;
    }
    let mut env: Vec<(String, String)> = Vec::new();
    for (name, value) in std::env::vars_os() {
        env.push((name.into_string().ok()?, value.into_string().ok()?));
    }
    let mut seen = std::collections::HashSet::new();
    if !env.iter().all(|(name, _)| seen.insert(name.clone())) {
        return None;
    }
    if env.iter().any(|(name, _)| runtime_variable(name)) {
        return None;
    }
    // bun colours console.error where stderr is a terminal, and its rules
    // for FORCE_COLOR and NO_COLOR are its own: either set hands back.
    // SAFETY: isatty only asks.
    let terminal = unsafe { libc::isatty(2) == 1 };
    if env.iter().any(|(name, _)| name == "FORCE_COLOR" || (terminal && name == "NO_COLOR")) {
        return None;
    }
    COLOUR.store(terminal, std::sync::atomic::Ordering::Relaxed);
    let map: HashMap<&str, &str> = env.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    let cwd_path = std::env::current_dir().ok()?;
    let cwd = cwd_path.to_str()?.to_string();
    for name in ENV_FILES.iter().chain(["bunfig.toml"].iter()) {
        if std::fs::symlink_metadata(cwd_path.join(name)).is_ok() {
            return None;
        }
    }
    for dir in [map.get("XDG_CONFIG_HOME").copied(), map.get("HOME").copied()].into_iter().flatten() {
        if !dir.is_empty() && std::fs::symlink_metadata(std::path::Path::new(dir).join(".bunfig.toml")).is_ok() {
            return None;
        }
    }
    for dir in cwd_path.ancestors() {
        for name in ["package.json", "tsconfig.json", "jsconfig.json"] {
            if unreadable_json(&dir.join(name)) {
                return None;
            }
        }
    }
    // parseInt(process.env.TERMINAL_WS_PORT ?? "3004")
    let port = js::parse_int(map.get("TERMINAL_WS_PORT").copied().unwrap_or("3004"))?;
    if !(0.0..=65535.0).contains(&port) || port.fract() != 0.0 {
        return None;
    }
    let host = map.get("TERMINAL_WS_HOST").copied().unwrap_or("127.0.0.1");
    let ip: std::net::Ipv4Addr = host.parse().ok()?;
    if ip.to_string() != host {
        return None;
    }
    // The zsh files, as server.ts writes them when it is loaded.
    let zdotdir = normalize(&format!("{}/{}", tmpdir(&map), server::ZDOTDIR_NAME));
    std::fs::create_dir_all(&zdotdir).ok()?;
    for (name, text) in server::ZSH_FILES {
        std::fs::write(format!("{zdotdir}/{name}"), text).ok()?;
    }
    let listener = std::net::TcpListener::bind((ip, port as u16)).ok()?;
    let bound = listener.local_addr().ok()?.port();
    let config =
        Config { access_key: map.get("TERMINAL_ACCESS_KEY").copied().unwrap_or("").to_string(), repo_base: map.get("WTX_REPO_BASE").copied().unwrap_or("").to_string(), hostname: hostname(), zdotdir };
    let host = host.to_string();
    Some(Plan { listener, port: bound, config, env, cwd, host })
}

/// bun raises its soft limit of open files to the hard one, but to at most
/// 2^20, and every program it starts inherits that (`adjust_ulimit` in
/// bun 1.4.5's src/resolver/lib.rs, as the glibc and macOS builds have it).
/// macOS's hard limit is usually RLIM_INFINITY: there 2^20 is asked for,
/// which the system refuses where a process may not have that many, and
/// the limit stays as it was, for bun as here.
fn raise_open_files_limit() {
    // SAFETY: plain system calls on a local struct.
    unsafe {
        let mut limit = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
        if libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit) == 0 {
            let target = limit.rlim_max.min(1 << 20);
            if limit.rlim_cur < target {
                limit.rlim_cur = target;
                libc::setrlimit(libc::RLIMIT_NOFILE, &limit);
            }
        }
    }
}

/// Whether console.error writes in red (stderr is a terminal).
static COLOUR: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// A line on stdout or stderr, as console.log and console.error write it
/// (the latter in red on a terminal); a reader that has gone away is no
/// error.
fn log(stderr: bool, line: &str) {
    let text = if stderr && COLOUR.load(std::sync::atomic::Ordering::Relaxed) { format!("\x1b[0m\x1b[31m{line}\x1b[0m\n") } else { format!("{line}\n") };
    if stderr {
        let _ = std::io::stderr().write_all(text.as_bytes());
    } else {
        let mut out = std::io::stdout().lock();
        let _ = out.write_all(text.as_bytes());
        let _ = out.flush();
    }
}

/// The server's surroundings, for rs/src/api.rs.
pub(crate) struct RealWorld {
    env: Vec<(String, String)>,
    cwd: String,
    /// bun-pty's registry: the PTYs not yet closed, by number.
    ptys: RefCell<HashMap<usize, Arc<pty::Pty>>>,
    /// PTYs spawned during the current event, whose read loops are to start.
    started: RefCell<Vec<usize>>,
    clients: RefCell<HashMap<usize, Rc<net::Client>>>,
    /// Clients the server closed during the current event, whose close
    /// handler runs after it.
    closing: RefCell<Vec<usize>>,
    last_send: RefCell<f64>,
}

impl RealWorld {
    pub(crate) fn env_list_ref(&self) -> &[(String, String)] {
        &self.env
    }

    pub(crate) fn add_client(&self, id: usize, client: Rc<net::Client>) {
        self.clients.borrow_mut().insert(id, client);
    }

    pub(crate) fn remove_client(&self, id: usize) {
        self.clients.borrow_mut().remove(&id);
    }
}

impl api::World for RealWorld {
    fn now(&self) -> f64 {
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as f64).unwrap_or(0.0)
    }
    fn env(&self, name: &str) -> Option<String> {
        self.env.iter().find(|(k, _)| k == name).map(|(_, v)| v.clone())
    }
    fn env_list(&self) -> Vec<(String, String)> {
        self.env.clone()
    }
    fn cwd(&self) -> String {
        self.cwd.clone()
    }
    fn exists(&self, path: &str) -> bool {
        !path.contains('\0') && std::fs::metadata(path).is_ok()
    }
    fn spawn(&self, id: usize, cmdline: &str, cwd: &str, cols: f64, rows: f64, env: &[(String, String)]) -> bool {
        // childEnv of bun-pty: the map, then PWD and TERM (Linux and macOS).
        let mut env: Vec<(String, String)> = env.to_vec();
        let term = env.iter().find(|(k, _)| k == "TERM").map(|(_, v)| v.clone()).filter(|v| !v.is_empty()).unwrap_or_else(|| "xterm".into());
        set(&mut env, "PWD", cwd);
        set(&mut env, "TERM", &term);
        match pty::Pty::spawn(cmdline, cwd, &env, pty::to_int32(cols), pty::to_int32(rows)) {
            Some(handle) => {
                self.ptys.borrow_mut().insert(id, handle);
                self.started.borrow_mut().push(id);
                true
            }
            None => false,
        }
    }
    fn mkdir(&self, path: &str) -> Result<(), String> {
        mkdir_recursive(path)
    }
    fn git(&self, _cwd: &str, _args: &str) -> String {
        String::new()
    }
    fn send_result(&self, _client: usize) -> f64 {
        *self.last_send.borrow()
    }
    fn act(&self, effect: &Effect) {
        match effect {
            Effect::Stdout(line) => log(false, line),
            Effect::Stderr(line) => log(true, line),
            Effect::PtyWrite { pty, bytes } => {
                if let Some(p) = self.ptys.borrow().get(pty) {
                    p.write(bytes);
                }
            }
            Effect::PtyResize { pty, cols, rows } => {
                if let Some(p) = self.ptys.borrow().get(pty) {
                    p.resize(pty::to_int32(*cols), pty::to_int32(*rows));
                }
            }
            Effect::PtyKill { pty } => {
                // bun_pty_kill, then bun_pty_close: out of the registry.
                let handle = self.ptys.borrow_mut().remove(pty);
                if let Some(p) = handle {
                    p.kill_and_close();
                }
            }
            Effect::Send { client, frame } => {
                let result = match self.clients.borrow().get(client) {
                    Some(c) => c.send(frame),
                    None => 0.0,
                };
                *self.last_send.borrow_mut() = result;
            }
            Effect::Close { client, code, reason } => {
                if let Some(c) = self.clients.borrow().get(client) {
                    c.close(*code, reason);
                    self.closing.borrow_mut().push(*client);
                }
            }
            Effect::Mkdir(_) | Effect::Spawn { .. } | Effect::SpawnFailed { .. } | Effect::Git { .. } => {}
        }
    }
}

fn set(env: &mut Vec<(String, String)>, name: &str, value: &str) {
    match env.iter_mut().find(|(k, _)| k == name) {
        Some(entry) => entry.1 = value.to_string(),
        None => env.push((name.to_string(), value.to_string())),
    }
}

/// bun's mkdirSync(path, { recursive: true }), and the message of what it
/// throws: `<CODE>: <description>, mkdir '<path>'`.
fn mkdir_recursive(path: &str) -> Result<(), String> {
    if path.contains('\0') {
        return Err(format!("The argument 'path' must be a string, Uint8Array, or URL without null bytes. Received {}", js::json_string(path)));
    }
    match std::fs::create_dir_all(path) {
        Ok(()) => Ok(()),
        Err(error) => Err(errno_message(&error, "mkdir", path)),
    }
}

/// A system error as bun words it.
fn errno_message(error: &std::io::Error, syscall: &str, path: &str) -> String {
    let (code, text) = match error.raw_os_error() {
        Some(libc::ENOTDIR) => ("ENOTDIR", "not a directory"),
        Some(libc::ENOENT) => ("ENOENT", "no such file or directory"),
        Some(libc::EACCES) => ("EACCES", "permission denied"),
        Some(libc::EEXIST) => ("EEXIST", "file already exists"),
        Some(libc::ENAMETOOLONG) => ("ENAMETOOLONG", "name too long"),
        Some(libc::EROFS) => ("EROFS", "read-only file system"),
        Some(libc::ELOOP) => ("ELOOP", "too many symbolic links encountered"),
        Some(libc::ENOSPC) => ("ENOSPC", "no space left on device"),
        Some(libc::EPERM) => ("EPERM", "operation not permitted"),
        _ => ("EIO", "i/o error"),
    };
    format!("{code}: {text}, {syscall} '{path}'")
}

/// The single thread's state: the handlers and their surroundings.
pub(crate) struct Core {
    pub server: api::Server,
    pub world: RealWorld,
}

pub(crate) type Shared = Rc<RefCell<Core>>;

/// Runs a handler on the core, then what follows each event: the read
/// loops of the PTYs it spawned, and the close handler of each WebSocket it
/// closed (uWS runs it as the close is made; here it finds nothing a close
/// made in a handler would change).
pub(crate) fn with_core<R>(shared: &Shared, f: impl FnOnce(&mut api::Server, &RealWorld) -> R) -> R {
    let result = {
        let mut core = shared.borrow_mut();
        let Core { server, world } = &mut *core;
        let result = f(server, world);
        server.effects.clear();
        result
    };
    TIMERS.with(|t| t.notify_one());
    let started: Vec<usize> = std::mem::take(&mut *shared.borrow().world.started.borrow_mut());
    for id in started {
        let handle = shared.borrow().world.ptys.borrow().get(&id).cloned();
        if let Some(handle) = handle {
            tokio::task::spawn_local(read_loop(shared.clone(), id, handle));
        }
    }
    loop {
        let closing: Vec<usize> = std::mem::take(&mut *shared.borrow().world.closing.borrow_mut());
        if closing.is_empty() {
            break;
        }
        for id in closing {
            let client = shared.borrow().world.clients.borrow().get(&id).cloned();
            if let Some(client) = client {
                net::closed(shared, &client, id);
            }
        }
    }
    result
}

/// `Terminal._startReadLoop` with wtx's listeners: each read decoded and
/// handed to the session, then the end.
async fn read_loop(shared: Shared, id: usize, handle: Arc<pty::Pty>) {
    loop {
        if shared.borrow().server.pty_closing(id) {
            return;
        }
        match handle.read() {
            pty::Read::Data(bytes) => with_core(&shared, |server, world| {
                let _ = server.pty_data(world, id, &bytes);
            }),
            pty::Read::End => {
                with_core(&shared, |server, world| {
                    let _ = server.pty_exit(world, id);
                });
                return;
            }
            pty::Read::Nothing => tokio::time::sleep(std::time::Duration::from_millis(8)).await,
        }
    }
}

/// How long accepting waits when the process has no descriptor left.
const ACCEPT_BACKOFF: std::time::Duration = std::time::Duration::from_millis(20);

/// The stack of the server's thread. JavaScriptCore writes JSON 40000
/// arrays and objects deep before it gives up (js::STRINGIFY_DEPTH), and
/// the handlers here recurse that deep too (writing such a value, dropping
/// it); the main thread's stack (8 MiB at most, often) is not always
/// enough. Only what is used is ever touched.
const SERVER_STACK: usize = 512 << 20;

/// What a closed connection held goes back to the system, as it does from
/// bun (mimalloc): musl maps large blocks of their own and unmaps them when
/// freed, and so does glibc, until it frees one and raises its threshold to
/// that size; from then on such blocks stay in its arenas (100 MiB and
/// more, after a few clients that left large answers unread). A threshold
/// set keeps it where it is. For macOS, see [`LargeBlocks`].
fn give_back_large_blocks() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    // SAFETY: mallopt only sets a parameter of the allocator.
    unsafe {
        libc::mallopt(libc::M_MMAP_THRESHOLD, 128 * 1024);
    }
}

/// Serves until the process is ended.
pub fn run(plan: Plan) -> ! {
    let (tx, rx) = std::sync::mpsc::channel::<Plan>();
    let thread = std::thread::Builder::new().name("wtx".into()).stack_size(SERVER_STACK).spawn(move || {
        if let Ok(plan) = rx.recv() {
            serve(plan);
        }
    });
    match thread {
        Ok(thread) => {
            if tx.send(plan).is_ok() && thread.join().is_err() {
                // A panic, already reported as the main thread's would be.
                std::process::exit(101);
            }
        }
        Err(_) => serve(plan),
    }
    std::process::exit(0)
}

fn serve(plan: Plan) {
    raise_open_files_limit();
    give_back_large_blocks();
    let Plan { listener, port, config, env, cwd, host } = plan;
    let core = Core {
        server: api::Server::new(config),
        world: RealWorld {
            env,
            cwd,
            ptys: RefCell::new(HashMap::new()),
            started: RefCell::new(Vec::new()),
            clients: RefCell::new(HashMap::new()),
            closing: RefCell::new(Vec::new()),
            last_send: RefCell::new(0.0),
        },
    };
    let shared: Shared = Rc::new(RefCell::new(core));
    log(false, &server::listening_line(port));
    let runtime = tokio::runtime::Builder::new_current_thread().enable_io().enable_time().build().expect("a runtime");
    let local = tokio::task::LocalSet::new();
    local.block_on(&runtime, async move {
        listener.set_nonblocking(true).expect("a non-blocking listener");
        let listener = tokio::net::TcpListener::from_std(listener).expect("a listener");
        tokio::task::spawn_local(timers(shared.clone()));
        loop {
            match listener.accept().await {
                Ok((stream, peer)) => {
                    tokio::task::spawn_local(net::connection(shared.clone(), stream, peer, host.clone()));
                }
                // Out of descriptors (or memory for a socket): the connection
                // stays queued. usockets polls again at once and so spins
                // (loop.c: "Todo: start timer here"; bun 1.4.5 at 99% of a
                // CPU); here the next try waits a moment.
                Err(e) if matches!(e.raw_os_error(), Some(libc::EMFILE | libc::ENFILE | libc::ENOBUFS | libc::ENOMEM)) => {
                    tokio::time::sleep(ACCEPT_BACKOFF).await;
                }
                Err(_) => {}
            }
        }
    });
}

/// The resize debounce's timers (setTimeout of 50 ms): asleep until the
/// next is due, or until a handler has run (which may have set one).
async fn timers(shared: Shared) {
    loop {
        let next = shared.borrow().server.next_timer();
        let wake = TIMERS.with(|t| t.clone());
        match next {
            Some(at) => {
                let wait = (at - api::World::now(&shared.borrow().world)).max(0.0);
                tokio::select! {
                    _ = tokio::time::sleep(std::time::Duration::from_micros((wait * 1000.0) as u64)) => {}
                    _ = wake.notified() => {}
                }
            }
            None => wake.notified().await,
        }
        if shared.borrow().server.timers_due(&shared.borrow().world) {
            with_core(&shared, |server, world| server.advance(world));
        }
    }
}

thread_local! {
    /// Wakes the timers task after each handler.
    static TIMERS: Rc<tokio::sync::Notify> = Rc::new(tokio::sync::Notify::new());
}

/// The Date header's value for now.
pub(crate) fn date_now() -> String {
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    crate::wire::http::date(secs)
}

/// A frame for a client, as the connection writes it.
pub(crate) fn frame_bytes(frame: &Frame) -> (u8, &[u8]) {
    match frame {
        Frame::Text(text) => (1, text.as_bytes()),
        Frame::Binary(bytes) => (2, bytes),
    }
}
