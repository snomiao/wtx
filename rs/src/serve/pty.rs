//! A session's PTY, as bun-pty 0.6.2 has it: its native library
//! (rust-pty/src/lib.rs at v0.6.2, built on portable-pty 0.8.1, the version
//! this crate pins) and the parts of its Terminal class (src/terminal.ts)
//! that decide what the server sees.
//!
//! - `spawn`: the command line bun-pty builds with shQuote and its native
//!   side splits again with shell-words, the environment block it formats
//!   (src/env.ts: the map given, then PWD and TERM on Linux and macOS) and
//!   parses back into a map, and portable-pty's CommandBuilder: PATH looked
//!   up in the map, or the server's own PATH when the map has none, the
//!   working directory, SHELL from the map when it is executable or else
//!   from the password database. Any failure is bun-pty's `PTY spawn
//!   failed`.
//! - the read loop (`Terminal._startReadLoop`): reads of at most 4096 bytes
//!   from what the native side's reader thread collected, one after another
//!   while there is data, and a pause of 8 ms when there is none; the
//!   program's end is seen once the native side's wait thread has reported
//!   it and, 20 ms later, nothing more has come. The caller decodes and
//!   passes on each read (`Read::Data`), then the end (`Read::End`).
//! - `write`, `resize`, `kill` and `close` as the native side does them:
//!   nothing after the end for write and resize; kill sends SIGHUP
//!   (portable-pty's ChildKiller), and the caller reports the end at once.
//!
//! What JavaScript does on the way (TextEncoder, ToInt32 of a size, a
//! string passed as a C string ending at its first NUL) is the caller's to
//! give, through the arguments' types here.

use portable_pty::{native_pty_system, ChildKiller, CommandBuilder, MasterPty, PtySize, SlavePty};
use std::collections::{HashMap, VecDeque};
use std::ffi::OsString;
use std::io::{Read as _, Write as _};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

/// What the native reader handed over.
enum Msg {
    Data(Vec<u8>),
    End,
}

/// One read of the loop (`bun_pty_read`).
pub enum Read {
    /// At most 4096 bytes.
    Data(Vec<u8>),
    /// Nothing yet: the loop waits 8 ms.
    Nothing,
    /// The program has ended and all it wrote has been read.
    End,
}

/// The native side's PTY (`struct Pty` of rust-pty).
pub struct Pty {
    rx: Mutex<Receiver<Msg>>,
    done: AtomicBool,
    tx_w: Sender<Vec<u8>>,
    _slave: Mutex<Box<dyn SlavePty + Send>>,
    master: Arc<Mutex<Box<dyn MasterPty + Send>>>,
    killer: Mutex<Box<dyn ChildKiller + Send + Sync>>,
    exited: AtomicBool,
    pending: Mutex<VecDeque<u8>>,
    /// `bun_pty_close`: the handle is gone from the registry, and every
    /// call on it fails.
    closed: AtomicBool,
}

/// The environment block bun-pty formats, as its native side reads it back
/// (`parse_env_string`): `key=value` pairs, the key up to the first `=`,
/// empty keys dropped, a later pair of a key winning.
fn parse_env(pairs: &[(String, String)]) -> HashMap<String, String> {
    let mut map = HashMap::new();
    for (key, value) in pairs {
        let entry = format!("{key}={value}");
        // The block's entries end at a NUL: one inside a pair cuts it there
        // and starts a new entry.
        for piece in entry.split('\0') {
            if let Some((k, v)) = piece.split_once('=') {
                if !k.is_empty() {
                    map.insert(k.to_string(), v.to_string());
                }
            }
        }
    }
    map
}

/// rust-pty's `Command::program`: the program as given when the map has a
/// PATH, else looked up in the server's own PATH (a relative program found
/// from the working directory stays as it is).
fn program(cmd: &str, cwd: &str, env: &HashMap<String, String>) -> OsString {
    use std::os::unix::fs::PermissionsExt;
    use std::path::Path;
    if cmd.is_empty() || env.contains_key("PATH") {
        return cmd.into();
    }
    let exe = Path::new(cmd);
    let found = std::env::var_os("PATH").and_then(|path| {
        if exe.is_absolute() || Path::new(cwd).join(exe).exists() {
            return None;
        }
        std::env::split_paths(&path).map(|dir| dir.join(exe)).find(|candidate| candidate.metadata().is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0))
    });
    found.map_or_else(|| cmd.into(), PathBuf::into_os_string)
}

/// A C string as bun:ffi hands one over: the text up to its first NUL.
fn c_string(text: &str) -> &str {
    text.split('\0').next().unwrap_or("")
}

impl Pty {
    /// `bun_pty_spawn(cmdline, cwd, env, cols, rows)`, with cols and rows as
    /// the i32 bun:ffi made of the numbers; None for -1 (`PTY spawn failed`).
    pub fn spawn(cmdline: &str, cwd: &str, env: &[(String, String)], cols: i32, rows: i32) -> Option<Arc<Pty>> {
        if cols <= 0 || rows <= 0 {
            return None;
        }
        let (cmdline, cwd) = (c_string(cmdline), c_string(cwd));
        let size = PtySize { cols: cols as u16, rows: rows as u16, pixel_width: 0, pixel_height: 0 };
        let tokens = shell_words::split(cmdline).unwrap_or_default();
        let (cmd, args, env) = match tokens.split_first() {
            Some((cmd, args)) => (cmd.clone(), args.to_vec(), parse_env(env)),
            None => (String::new(), Vec::new(), HashMap::new()),
        };
        let mut builder = CommandBuilder::new(program(&cmd, cwd, &env));
        builder.env_clear();
        builder.cwd(cwd);
        for arg in &args {
            builder.arg(arg);
        }
        for (k, v) in &env {
            builder.env(k, v);
        }
        Self::start(builder, size)
    }

    fn start(builder: CommandBuilder, size: PtySize) -> Option<Arc<Pty>> {
        let pair = native_pty_system().openpty(size).ok()?;
        let (tx_r, rx_r) = channel::<Msg>();
        let (tx_w, rx_w) = channel::<Vec<u8>>();
        let master = Arc::new(Mutex::new(pair.master));
        let mut reader = master.lock().unwrap().try_clone_reader().ok()?;
        let mut writer = master.lock().unwrap().take_writer().ok()?;
        // The threads come first, so that none is left to fail once the
        // program runs (rust-pty starts them after it, and a thread it
        // cannot have ends the process). Each ends where nothing is left to
        // do: the reader at the end of the PTY (no slave left open), the
        // writer when the PTY is dropped, the waiter when no program came.
        let reader_tx = tx_r.clone();
        thread("pty reader", move || {
            let mut buf = vec![0; 8192];
            loop {
                match reader.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => {
                        let _ = reader_tx.send(Msg::Data(buf[..n].to_vec()));
                    }
                    Err(ref e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(2));
                        continue;
                    }
                    Err(_) => break,
                }
            }
            let _ = reader_tx.send(Msg::End);
        })?;
        thread("pty writer", move || {
            while let Ok(data) = rx_w.recv() {
                let mut buf = &data[..];
                while !buf.is_empty() {
                    match writer.write(buf) {
                        Ok(0) => break,
                        Ok(n) => buf = &buf[n..],
                        Err(ref e) if e.kind() == std::io::ErrorKind::Interrupted || e.kind() == std::io::ErrorKind::WouldBlock => thread::sleep(Duration::from_millis(2)),
                        Err(_) => break,
                    }
                }
                let _ = writer.flush();
            }
        })?;
        // The wait thread holds the PTY (and so its master and slave) until
        // the program has ended, as rust-pty's does.
        let (tx_child, rx_child) = channel::<(Box<dyn portable_pty::Child + Send + Sync>, Arc<Pty>)>();
        thread("pty waiter", move || {
            if let Ok((mut child, held)) = rx_child.recv() {
                let _ = child.wait();
                let _ = tx_r.send(Msg::End);
                drop(held);
            }
        })?;
        let child = pair.slave.spawn_command(builder).ok()?;
        let killer = Mutex::new(child.clone_killer());
        let pty = Arc::new(Pty {
            rx: Mutex::new(rx_r),
            done: AtomicBool::new(false),
            tx_w,
            _slave: Mutex::new(pair.slave),
            master,
            killer,
            exited: AtomicBool::new(false),
            pending: Mutex::new(VecDeque::new()),
            closed: AtomicBool::new(false),
        });
        tx_child.send((child, pty.clone())).ok()?;
        Some(pty)
    }

    /// `Reader::read` of rust-pty: everything collected so far, or the end
    /// (seen once, and only after a wait of 20 ms has brought nothing more).
    fn collect(&self) -> Option<Msg> {
        if self.done.load(Ordering::Relaxed) {
            return Some(Msg::End);
        }
        let rx = self.rx.lock().unwrap();
        let mut msgs: Vec<Msg> = rx.try_iter().collect();
        if msgs.iter().any(|m| matches!(m, Msg::End)) {
            self.done.store(true, Ordering::Relaxed);
            // On the JavaScript thread, as bun-pty's: nothing else runs meanwhile.
            thread::sleep(Duration::from_millis(20));
            msgs.extend(rx.try_iter());
            msgs.retain(|m| !matches!(m, Msg::End));
            if msgs.is_empty() {
                return Some(Msg::End);
            }
        }
        if msgs.is_empty() {
            return None;
        }
        let mut out = Vec::new();
        for m in msgs {
            if let Msg::Data(d) = m {
                out.extend(d);
            }
        }
        Some(Msg::Data(out))
    }

    /// `bun_pty_read(handle, buf, 4096)`.
    pub fn read(&self) -> Read {
        const MAX: usize = 4096;
        if self.closed.load(Ordering::Relaxed) {
            return Read::End;
        }
        {
            let mut pending = self.pending.lock().unwrap();
            if !pending.is_empty() {
                let n = pending.len().min(MAX);
                let data = pending.drain(..n).collect();
                if pending.is_empty() {
                    // What a burst of output left here goes back, rather
                    // than stay with the session (many MiB, after a
                    // program that printed fast).
                    *pending = VecDeque::new();
                }
                return Read::Data(data);
            }
        }
        match self.collect() {
            Some(Msg::Data(d)) if !d.is_empty() => {
                let n = d.len().min(MAX);
                if d.len() > n {
                    self.pending.lock().unwrap().extend(&d[n..]);
                }
                Read::Data(d[..n].to_vec())
            }
            Some(Msg::End) => {
                self.exited.store(true, Ordering::Relaxed);
                Read::End
            }
            _ => Read::Nothing,
        }
    }

    /// `bun_pty_write`: the bytes go to the writer thread, unless the
    /// program has been seen to end.
    pub fn write(&self, bytes: &[u8]) {
        if self.closed.load(Ordering::Relaxed) || self.exited.load(Ordering::Relaxed) {
            return;
        }
        let _ = self.tx_w.send(bytes.to_vec());
    }

    /// `bun_pty_resize(handle, cols, rows)`, with the i32 bun:ffi made of
    /// each number.
    pub fn resize(&self, cols: i32, rows: i32) {
        if cols <= 0 || rows <= 0 || self.closed.load(Ordering::Relaxed) || self.exited.load(Ordering::Relaxed) {
            return;
        }
        let _ = self.master.lock().unwrap().resize(PtySize { cols: cols as u16, rows: rows as u16, pixel_width: 0, pixel_height: 0 });
    }

    /// `bun_pty_kill` then `bun_pty_close`, as Terminal.kill() calls them.
    /// The caller drops its handle, as `bun_pty_close` takes the PTY out of
    /// rust-pty's registry: once the program has ended (the wait thread
    /// lets go of it then) the PTY is dropped, its master and slave closed,
    /// and the reader and writer threads end.
    pub fn kill_and_close(&self) {
        if self.closed.load(Ordering::Relaxed) {
            return;
        }
        if let Ok(mut killer) = self.killer.lock() {
            if killer.kill().is_ok() {
                self.exited.store(true, Ordering::Relaxed);
            }
        }
        self.closed.store(true, Ordering::Relaxed);
    }
}

/// A thread of the native side; None where the system gives no more
/// (rust-pty's `thread::spawn` would panic there).
fn thread(name: &str, f: impl FnOnce() + Send + 'static) -> Option<()> {
    thread::Builder::new().name(name.into()).spawn(f).ok().map(|_| ())
}

/// JavaScript's ToInt32, as bun:ffi converts a number for an i32 argument.
pub fn to_int32(x: f64) -> i32 {
    if !x.is_finite() {
        return 0;
    }
    let t = x.trunc();
    let m = t.rem_euclid(4294967296.0);
    (if m >= 2147483648.0 { m - 4294967296.0 } else { m }) as i32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn to_int32_is_javascripts() {
        for (x, want) in [(100.7, 100), (-1.5, -1), (2147483648.0, -2147483648), (4294967296.0 + 5.0, 5), (1e10, 1410065408), (f64::NAN, 0), (f64::INFINITY, 0), (-0.0, 0)] {
            assert_eq!(to_int32(x), want, "{x}");
        }
    }

    #[test]
    fn the_environment_block_is_read_back_as_rust_pty_reads_it() {
        let env = parse_env(&[("A".into(), "1".into()), ("".into(), "x".into()), ("B".into(), "a=b".into()), ("A".into(), "2".into())]);
        assert_eq!(env.get("A").map(String::as_str), Some("2"));
        assert_eq!(env.get("B").map(String::as_str), Some("a=b"));
        assert_eq!(env.len(), 2);
    }

    #[test]
    fn a_program_runs_with_the_environment_given_and_its_end_is_seen() {
        let env = vec![("PATH".to_string(), "/usr/bin:/bin".to_string()), ("ONLY".to_string(), "this".to_string())];
        let pty = Pty::spawn("'/bin/sh' '-c' 'echo \"$ONLY $SHELL\" ; exit 3'", "/", &env, 80, 24).expect("spawned");
        let mut out = Vec::new();
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        loop {
            match pty.read() {
                Read::Data(d) => out.extend(d),
                Read::Nothing => thread::sleep(Duration::from_millis(8)),
                Read::End => break,
            }
            assert!(std::time::Instant::now() < deadline, "no end");
        }
        let text = String::from_utf8_lossy(&out);
        assert!(text.starts_with("this /"), "{text:?}");
        assert!(Pty::spawn("'/no/such/program'", "/", &env, 80, 24).is_none());
        assert!(Pty::spawn("'/bin/sh'", "/", &env, 0, 24).is_none());
    }
}
