// What the binary holds while clients misbehave, where wtx.mjs has no
// answer to compare byte for byte (rs/parity/proof.sh runs this on Linux
// and macOS, where the binary is the server):
//
//   node rs/parity/limits.mjs [--only <check>,...] <the wtx binary>
//
// (`--ts` in the binary's place runs wtx.mjs under bun instead, to see
// what bun itself holds; some bounds are not bun's, see "descriptors".)
//
// Each check starts the binary on 127.0.0.1 and a free port, in a
// directory of its own under $TMPDIR, with WTX_PACKAGE_ROOT at a stand-in
// package that only prints a marker: a check fails if the binary hands
// back. It prints one line per check, with what it measured, and exits 1
// if any is out of bounds. The bounds are those of Bun.serve (uWS) where
// it has one, with room for a slow machine. Memory is the resident set on
// Linux and the physical footprint on macOS (top's MEM, Activity
// Monitor's Memory): macOS's malloc keeps large blocks freed, marked
// reusable, so that they stay resident, uncounted, until the system needs
// the memory.
//
//   sessions       50 made and deleted leave no thread or descriptor
//                  behind; 50 made under one key hold one session's
//   no reading     a client that pipelines requests and reads nothing:
//                  the server closes it (as uWS does when a request comes
//                  while the answer before it waits) and holds 32 MiB at most
//   buffers        400 pipelined GET /sessions/k/buffer of 1 MiB, unread
//   pings          100 MiB of WebSocket pings whose pongs are not read
//                  (uWS sends no pong over 16 MiB waiting): 40 MiB at most
//   idle           2000 connections with half a request head: 24 MiB
//   chunked        a body without a length: 128 MiB taken, one byte more
//                  answered 413 Payload Too Large and closed, and the
//                  session made with defaults (POST /sessions/:key catches
//                  the error)
//   keys           an object of 100000 members over HTTP and WebSocket:
//                  3 s each at most (bun: 0.1 s)
//   descriptors    under `ulimit -n 64`, 200 connections: under 30% of a
//                  CPU while it cannot accept (bun spins at 100%), and it
//                  answers once they are gone
//   unread answers 20 clients that ask for a listing of 12 MB and read
//                  none of it, staying connected (10 of them with
//                  Connection: close): within 60 s each is closed (uWS's
//                  timeout, 10 s without the socket taking any of it, once
//                  the server has made all 20 listings) and what waited is
//                  let go; a client reading slowly, but always some, gets
//                  all of it however long that takes
//   unread messages 10 WebSockets that read none of a session's 30 MB of
//                  output: within 150 s (the ping at 104 s, the close 16 s
//                  later) each is closed and what waited is let go (40 MiB
//                  held at most after: on Linux bun holds 26 to 39, the
//                  binary 2 to 30)
//
// Linux reads /proc; macOS asks ps and lsof.
import { execFileSync, spawn } from "node:child_process";
import fs from "node:fs";
import net from "node:net";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";

const argv = process.argv.slice(2);
const only = argv[0] === "--only" ? argv.splice(0, 2)[1].split(",") : null;
const ts = argv[0] === "--ts";
const binary = ts ? null : path.resolve(argv[0] ?? "");
if (!ts && (!argv[0] || !fs.existsSync(binary))) {
  console.error("usage: limits.mjs [--only <check>,...] <the wtx binary | --ts>");
  process.exit(2);
}
const REPO = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../..");
const MiB = 1 << 20;
const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
const work = fs.mkdtempSync(path.join(os.tmpdir(), "wtx-limits-"));
const standIn = path.join(work, "stand-in");
const MARKER = "limits.mjs: the binary handed back";
fs.mkdirSync(standIn);
fs.writeFileSync(path.join(standIn, "wtx.mjs"), `console.log(${JSON.stringify(MARKER)});\n`);

// ── the process ─────────────────────────────────────────────────────────────

const ticksPerSecond = process.platform === "linux" ? Number(execFileSync("getconf", ["CLK_TCK"], { encoding: "utf8" })) : 0;

/** Memory (MiB), threads, descriptors and CPU time (s) of a process. */
function stat(pid) {
  if (process.platform === "linux") {
    const status = fs.readFileSync(`/proc/${pid}/status`, "utf8");
    const field = (name) => Number(status.match(new RegExp(`^${name}:\\s+(\\d+)`, "m"))[1]);
    const times = fs.readFileSync(`/proc/${pid}/stat`, "utf8").split(") ")[1].split(" ");
    return { rss: field("VmRSS") / 1024, threads: field("Threads"), fds: fs.readdirSync(`/proc/${pid}/fd`).length, cpu: (Number(times[11]) + Number(times[12])) / ticksPerSecond };
  }
  const ps = (...args) => execFileSync("ps", args, { encoding: "utf8" });
  const [resident, time] = ps("-o", "rss=,time=", "-p", String(pid)).trim().split(/\s+/);
  // The footprint, as "26M", "1012K" or "1.1G" (and a + or - after it).
  const top = execFileSync("top", ["-l", "1", "-pid", String(pid), "-stats", "mem"], { encoding: "utf8" }).trim().split("\n").at(-1);
  const [, amount, unit] = /^([0-9.]+)([BKMG])/.exec(top.trim()) ?? [];
  if (!amount) throw new Error(`top gave no footprint: ${JSON.stringify(top)}`);
  const rss = Number(amount) * { B: 1 / 1024, K: 1, M: 1024, G: 1024 * 1024 }[unit];
  const threads = ps("-M", "-p", String(pid)).trim().split("\n").length - 1;
  const fds = descriptors(pid);
  const cpu = time.split(":").reduce((sum, part) => sum * 60 + Number(part), 0);
  return { rss: Number(rss) / 1024, resident: Number(resident) / 1024, threads, fds, cpu };
}

/** The process's open descriptors, alone: quicker than `stat` on macOS. */
function descriptors(pid) {
  if (process.platform === "linux") return fs.readdirSync(`/proc/${pid}/fd`).length;
  const lsof = execFileSync("lsof", ["-n", "-P", "-p", String(pid), "-F", "f"], { encoding: "utf8" });
  return lsof.split("\n").filter((line) => /^f[0-9]+$/.test(line)).length;
}

async function freePort() {
  return new Promise((resolve, reject) => {
    const server = net.createServer().listen(0, "127.0.0.1", () => {
      const { port } = server.address();
      server.close(() => resolve(port));
    });
    server.on("error", reject);
  });
}

/** The binary as the server, `ulimit -n` of `fds` if given. */
async function start({ fds } = {}) {
  const port = await freePort();
  const cwd = fs.mkdtempSync(path.join(work, "run-"));
  const env = { PATH: process.env.PATH, HOME: process.env.HOME, SHELL: "/bin/sh", TERM: "xterm-256color", LANG: "C.UTF-8", TMPDIR: cwd, TERMINAL_WS_PORT: String(port), WTX_PACKAGE_ROOT: standIn };
  if (ts) delete env.WTX_PACKAGE_ROOT;
  const server = ts ? ["bun", path.join(REPO, "wtx.mjs")] : [binary];
  const [command, args] = fds ? ["/bin/sh", ["-c", `ulimit -n ${fds} && exec "$0" "$@"`, ...server]] : [server[0], server.slice(1)];
  const child = spawn(command, args, { cwd, env, stdio: ["ignore", "pipe", "pipe"] });
  let out = "";
  child.stdout.on("data", (chunk) => (out += chunk));
  child.stderr.on("data", (chunk) => (out += chunk));
  const exited = new Promise((resolve) => child.on("exit", resolve));
  for (let i = 0; i < 200 && !/listening on port/.test(out) && child.exitCode === null; i++) await sleep(50);
  if (out.includes(MARKER)) throw new Error("the binary handed back to the JavaScript");
  if (!/listening on port/.test(out)) throw new Error(`the binary did not start: ${out.trim()}`);
  return {
    port,
    pid: child.pid,
    stat: () => stat(child.pid),
    async stop() {
      child.kill("SIGTERM");
      const timer = setTimeout(() => child.kill("SIGKILL"), 3000);
      await exited;
      clearTimeout(timer);
    },
  };
}

// ── clients ─────────────────────────────────────────────────────────────────

/** One request on a connection of its own: the status line and the body. */
function http(port, method, target, body = "") {
  return new Promise((resolve) => {
    const socket = net.connect(port, "127.0.0.1");
    const chunks = [];
    socket.on("data", (chunk) => chunks.push(chunk));
    socket.on("error", () => {});
    socket.on("close", () => {
      const text = Buffer.concat(chunks).toString("latin1");
      const end = text.indexOf("\r\n\r\n");
      resolve({ status: text.split("\r\n")[0], body: end < 0 ? "" : text.slice(end + 4) });
    });
    socket.end(`${method} ${target} HTTP/1.1\r\nHost: x\r\nConnection: close\r\nContent-Length: ${Buffer.byteLength(body)}\r\n\r\n${body}`);
  });
}

function webSocket(port, query) {
  return new Promise((resolve, reject) => {
    const socket = net.connect(port, "127.0.0.1");
    socket.on("error", reject);
    socket.write(`GET /${query} HTTP/1.1\r\nHost: x\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n`);
    let head = Buffer.alloc(0);
    const onData = (chunk) => {
      head = Buffer.concat([head, chunk]);
      if (head.includes("\r\n\r\n")) {
        socket.off("data", onData);
        resolve(socket);
      }
    };
    socket.on("data", onData);
  });
}

/** A masked frame, as a client sends it. */
function frame(opcode, payload) {
  const bytes = Buffer.from(payload);
  const length = bytes.length < 126 ? [bytes.length] : bytes.length < 65536 ? [126, bytes.length >> 8, bytes.length & 255] : [127, 0, 0, 0, 0, ...[24, 16, 8, 0].map((shift) => (bytes.length >>> shift) & 255)];
  const mask = [1, 2, 3, 4];
  return Buffer.concat([Buffer.from([0x80 | opcode, 0x80 | length[0], ...length.slice(1), ...mask]), bytes.map((byte, i) => byte ^ mask[i & 3])]);
}

/** Writes as fast as the socket takes it, until `total` bytes or its end. */
function pump(socket, chunk, total = Infinity) {
  let sent = 0;
  return new Promise((resolve) => {
    const more = () => {
      while (sent < total && !socket.destroyed) {
        sent += chunk.length;
        if (!socket.write(chunk)) return;
      }
      resolve(sent);
    };
    socket.on("drain", more);
    socket.on("close", () => resolve(sent));
    more();
  });
}

/** The most memory the server holds over `ms`. */
async function peak(server, ms) {
  let most = 0;
  for (const end = Date.now() + ms; Date.now() < end; await sleep(200)) most = Math.max(most, server.stat().rss);
  return most;
}

/** Waits up to 5 s for the threads and descriptors to come down to `at`. */
async function settle(server, at) {
  let now = server.stat();
  for (let i = 0; i < 50 && (now.threads > at.threads || now.fds > at.fds); i++) {
    await sleep(100);
    now = server.stat();
  }
  return now;
}

const SLEEPER = JSON.stringify({ cmd: ["/bin/sh", "-c", "exec sleep 120"] });

// ── the checks ──────────────────────────────────────────────────────────────

const checks = {
  async sessions(server) {
    const base = server.stat();
    for (let i = 0; i < 50; i++) {
      const made = await http(server.port, "POST", `/sessions/k${i}`, SLEEPER);
      if (!made.status.includes(" 201 ")) return { failed: `POST /sessions/k${i}: ${made.status}` };
      await http(server.port, "DELETE", `/sessions/k${i}`);
    }
    const deleted = await settle(server, base);
    for (let i = 0; i < 50; i++) await http(server.port, "POST", "/sessions/same", SLEEPER);
    const one = { threads: base.threads + 3, fds: base.fds + 4 };
    const replaced = await settle(server, one);
    await http(server.port, "DELETE", "/sessions/same");
    const end = await settle(server, base);
    const shown = (s) => `${s.threads} threads, ${s.fds} descriptors`;
    const said = `at start ${shown(base)}; after 50 made and deleted ${shown(deleted)}; 50 under one key ${shown(replaced)}; that one deleted ${shown(end)}`;
    const ok = deleted.threads <= base.threads && deleted.fds <= base.fds && replaced.threads <= one.threads && replaced.fds <= one.fds && end.threads <= base.threads && end.fds <= base.fds;
    return ok ? { said } : { failed: said };
  },

  async "no reading"(server) {
    const before = server.stat().rss;
    const socket = net.connect(server.port, "127.0.0.1");
    socket.pause();
    let ended = null;
    socket.on("error", (error) => (ended ??= error.code));
    socket.on("close", () => (ended ??= "closed"));
    const sent = pump(socket, Buffer.from("GET /sessions HTTP/1.1\r\nHost: x\r\n\r\n".repeat(1000)));
    const most = await peak(server, 6000);
    const closed = ended;
    socket.destroy();
    const said = `${((await sent) / MiB).toFixed(1)} MiB of requests sent, ${closed ? `the server closed it (${closed})` : "still open after 6 s"}, ${(most - before).toFixed(1)} MiB more held`;
    return closed && most - before <= 32 ? { said } : { failed: said };
  },

  async buffers(server) {
    await http(server.port, "POST", "/sessions/k", JSON.stringify({ cmd: ["/bin/sh", "-c", "stty raw -echo; head -c 1100000 /dev/zero | tr '\\0' x; exec sleep 120"] }));
    let size = 0;
    // (The replay buffer keeps 1 MiB at most, in the chunks that came.)
    for (let i = 0; i < 50 && size < 0.9 * MiB; i++, await sleep(100)) size = (await http(server.port, "GET", "/sessions/k/buffer")).body.length;
    const before = server.stat().rss;
    const socket = net.connect(server.port, "127.0.0.1");
    socket.pause();
    socket.on("error", () => {});
    socket.write("GET /sessions/k/buffer HTTP/1.1\r\nHost: x\r\n\r\n".repeat(400));
    const most = await peak(server, 4000);
    socket.destroy();
    const said = `buffer of ${(size / MiB).toFixed(2)} MiB, ${(most - before).toFixed(1)} MiB more held`;
    return size >= 0.9 * MiB && most - before <= 32 ? { said } : { failed: said };
  },

  async pings(server) {
    await http(server.port, "POST", "/sessions/k", SLEEPER);
    const socket = await webSocket(server.port, "?session=k");
    socket.pause();
    socket.on("error", () => {});
    const before = server.stat().rss;
    const ping = frame(9, Buffer.alloc(125, 120));
    const sent = pump(socket, Buffer.concat(Array.from({ length: 8000 }, () => ping)), 100 * MiB);
    const most = await Promise.race([sent.then(() => peak(server, 2000)), peak(server, 30000)]);
    socket.destroy();
    const said = `${((await sent) / MiB).toFixed(0)} MiB of pings sent, ${(most - before).toFixed(1)} MiB more held`;
    return most - before <= 40 ? { said } : { failed: said };
  },

  async idle(server) {
    const limit = Number(execFileSync("/bin/sh", ["-c", "ulimit -n"], { encoding: "utf8" }).trim()) || Infinity;
    const count = Math.min(2000, limit - 200);
    if (count < 500) return { failed: `${limit} descriptors are too few for this check (raise ulimit -n)` };
    const before = server.stat().rss;
    const sockets = [];
    for (let i = 0; i < count; i++) {
      const socket = net.connect(server.port, "127.0.0.1");
      socket.on("error", () => {});
      socket.write("GET /sessions HTTP/1.1\r\nHost: x\r\n");
      sockets.push(socket);
      if (i % 200 === 199) await sleep(20);
    }
    await sleep(2000);
    const held = server.stat();
    const answered = await http(server.port, "GET", "/sessions");
    for (const socket of sockets) socket.destroy();
    const bound = (24 * count) / 2000;
    const said = `${count} connections, ${(held.rss - before).toFixed(1)} MiB more held, ${held.threads} threads; another request: ${answered.status}`;
    return held.rss - before <= bound && answered.status.includes(" 200 ") ? { said } : { failed: said };
  },

  async chunked(server) {
    const before = server.stat().rss;
    const socket = net.connect(server.port, "127.0.0.1");
    let reply = Buffer.alloc(0);
    let ended = null;
    socket.on("data", (chunk) => (reply = Buffer.concat([reply, chunk])));
    socket.on("error", (error) => (ended ??= error.code));
    socket.on("close", () => (ended ??= "closed"));
    socket.write("POST /sessions/big HTTP/1.1\r\nHost: x\r\nTransfer-Encoding: chunked\r\n\r\n");
    // 128 MiB (not above), then one byte more, then nothing: the server
    // has read all that was sent when it answers and closes. (Bytes it
    // has not read would make the close a reset, which on macOS can reach
    // the client before it reads the answer, from bun as from the binary.)
    const piece = Buffer.concat([Buffer.from(`${MiB.toString(16)}\r\n`), Buffer.alloc(MiB, 32), Buffer.from("\r\n")]);
    let most = 0;
    let sent = 0;
    const write = (bytes) =>
      socket.write(bytes) ||
      new Promise((resolve) => {
        const done = () => {
          socket.off("drain", done);
          socket.off("close", done);
          resolve();
        };
        socket.on("drain", done);
        socket.on("close", done);
      });
    for (; sent < 128 * MiB && !socket.destroyed && !reply.length; sent += MiB) {
      await write(piece);
      if (sent % (8 * MiB) === 0) most = Math.max(most, server.stat().rss);
    }
    const early = reply.length > 0;
    if (!socket.destroyed && !early) {
      await write("1\r\nx\r\n");
      sent += 1;
    }
    for (let i = 0; i < 50 && !ended; i++) await sleep(100);
    most = Math.max(most, server.stat().rss);
    const closed = ended;
    socket.destroy();
    const head = reply.toString("latin1").split("\r\n\r\n")[0].replace(/\r\nDate: [^\r]*/, "");
    const list = await http(server.port, "GET", "/sessions");
    const keys = JSON.parse(list.body || "[]").map((session) => session.key);
    const said = `${JSON.stringify(head)} after ${sent} bytes${early ? " (before 128 MiB)" : ""}, ${closed ?? "still open"}; sessions ${JSON.stringify(keys)}; ${(most - before).toFixed(0)} MiB more held at most`;
    const ok = !early && head === "HTTP/1.1 413 Payload Too Large\r\nConnection: close" && closed && keys.includes("big") && most - before <= 160;
    return ok ? { said } : { failed: said };
  },

  async keys(server) {
    const members = Array.from({ length: 100000 }, (_, i) => `"k${i}":${i}`).join(",");
    let started = Date.now();
    const made = await http(server.port, "POST", "/sessions/j", `{${members},"cmd":["/bin/sh","-c","exec sleep 120"]}`);
    const overHttp = Date.now() - started;
    const socket = await webSocket(server.port, "?session=j");
    socket.on("error", () => {});
    let got = Buffer.alloc(0);
    socket.on("data", (chunk) => (got = Buffer.concat([got, chunk])));
    await sleep(300);
    started = Date.now();
    socket.write(frame(1, `{"type":"ping",${members},"t":42}`));
    while (!got.includes('"type":"pong","t":42') && Date.now() - started < 30000) await sleep(5);
    const overWebSocket = Date.now() - started;
    socket.destroy();
    const said = `POST ${made.status.split(" ")[1]} in ${overHttp} ms, the pong in ${overWebSocket} ms`;
    return made.status.includes(" 201 ") && overHttp <= 3000 && overWebSocket <= 3000 ? { said } : { failed: said };
  },

  descriptors: [
    { fds: 64 },
    async (server) => {
      const sockets = [];
      for (let i = 0; i < 200; i++) {
        const socket = net.connect(server.port, "127.0.0.1");
        socket.on("error", () => {});
        sockets.push(socket);
      }
      await sleep(1000);
      const a = server.stat();
      await sleep(3000);
      const b = server.stat();
      for (const socket of sockets) socket.destroy();
      await sleep(1000);
      const answered = await http(server.port, "GET", "/sessions");
      const busy = Math.round(((b.cpu - a.cpu) / 3) * 100);
      const said = `${b.fds} descriptors open, ${busy}% of a CPU while out of them; afterwards: ${answered.status}`;
      return busy < 30 && answered.status.includes(" 200 ") ? { said } : { failed: said };
    },
  ],
};

/** On macOS, what is resident besides the footprint. */
function resident(base, now) {
  return now.resident === undefined ? "" : ` (resident +${(now.resident - base.resident).toFixed(1)} MiB)`;
}

/** Waits up to `ms` for the server's descriptors to come down to `fds`. */
async function released(server, fds, ms) {
  const started = Date.now();
  let now = descriptors(server.pid);
  while (now > fds && Date.now() - started < ms) {
    await sleep(500);
    now = descriptors(server.pid);
  }
  return { after: now > fds ? null : (Date.now() - started) / 1000 };
}

checks["unread answers"] = async (server) => {
  // 100 sessions whose cmd lists 120 kB: GET /sessions answers 12 MB,
  // more than the system's buffers take.
  const arg = "x".repeat(120000);
  for (let i = 0; i < 100; i++) await http(server.port, "POST", `/sessions/s${i}`, JSON.stringify({ cmd: ["/bin/sh", "-c", "exec sleep 300", "sh", arg] }));
  const size = (await http(server.port, "GET", "/sessions")).body.length;
  // A client that reads 64 kB at most every 100 ms: all of it, in some 20 s.
  const slow = await new Promise((resolve) => {
    const socket = net.connect(server.port, "127.0.0.1");
    const started = Date.now();
    let head = null;
    let body = 0;
    let buffered = Buffer.alloc(0);
    socket.on("error", () => {});
    socket.on("readable", () => {});
    socket.write("GET /sessions HTTP/1.1\r\nHost: x\r\n\r\n");
    const timer = setInterval(() => {
      const chunk = socket.read();
      if (chunk) {
        if (head === null) {
          buffered = Buffer.concat([buffered, chunk]);
          const end = buffered.indexOf("\r\n\r\n");
          if (end >= 0) {
            head = buffered.subarray(0, end).toString("latin1");
            body = buffered.length - end - 4;
          }
        } else {
          body += chunk.length;
        }
      }
      const length = Number(/content-length: *([0-9]+)/i.exec(head ?? "")?.[1] ?? -1);
      if (body === length || socket.destroyed || Date.now() - started > 90000) {
        clearInterval(timer);
        socket.destroy();
        resolve({ body, length, ms: Date.now() - started });
      }
    }, 100);
  });
  const base = server.stat();
  const sockets = [];
  for (let i = 0; i < 20; i++) {
    const socket = net.connect(server.port, "127.0.0.1");
    socket.pause();
    socket.on("error", () => {});
    socket.write(`GET /sessions HTTP/1.1\r\nHost: x\r\n${i % 2 ? "Connection: close\r\n" : ""}\r\n`);
    sockets.push(socket);
  }
  await sleep(3000);
  const held = server.stat();
  const end = await released(server, base.fds, 57000);
  await sleep(1000);
  const after = server.stat();
  for (const socket of sockets) socket.destroy();
  const mb = (bytes) => (bytes / 1e6).toFixed(1);
  const said =
    `20 clients reading none of ${mb(size)} MB: after 3 s +${held.fds - base.fds} descriptors and +${(held.rss - base.rss).toFixed(0)} MiB; ` +
    `${end.after === null ? "still open after 60 s" : `all closed after ${(3 + end.after).toFixed(1)} s`}, then +${after.fds - base.fds} descriptors and +${(after.rss - base.rss).toFixed(1)} MiB${resident(base, after)}; ` +
    `a slow reader got ${mb(slow.body)} of ${mb(slow.length)} MB in ${(slow.ms / 1000).toFixed(1)} s`;
  const ok = end.after !== null && after.fds <= base.fds && after.rss - base.rss <= 16 && slow.body === size && slow.length === size;
  return ok ? { said } : { failed: said };
};

checks["unread messages"] = async (server) => {
  // A session that prints 30 MB once 10 WebSockets are on it, which read
  // none of it: more than the system's buffers take, so that up to 16 MiB
  // (backpressureLimit) waits for each.
  await http(server.port, "POST", "/sessions/k", JSON.stringify({ cmd: ["/bin/sh", "-c", "stty raw -echo; sleep 3; head -c 30000000 /dev/zero | tr '\\0' x; exec sleep 300"] }));
  const base = server.stat();
  const sockets = [];
  for (let i = 0; i < 10; i++) {
    const socket = await webSocket(server.port, "?session=k");
    socket.pause();
    socket.on("error", () => {});
    sockets.push(socket);
  }
  await sleep(10000);
  const held = server.stat();
  const end = await released(server, base.fds, 150000);
  await sleep(1000);
  const after = server.stat();
  for (const socket of sockets) socket.destroy();
  const said =
    `10 WebSockets reading none of 30 MB: after 10 s +${held.fds - base.fds} descriptors and +${(held.rss - base.rss).toFixed(0)} MiB; ` +
    `${end.after === null ? "still open after 160 s" : `all closed after ${(10 + end.after).toFixed(0)} s`}, then +${after.fds - base.fds} descriptors and +${(after.rss - base.rss).toFixed(1)} MiB${resident(base, after)}`;
  const ok = end.after !== null && after.fds <= base.fds && after.rss - base.rss <= 40;
  return ok ? { said } : { failed: said };
};

let failed = 0;
for (const [name, check] of Object.entries(checks)) {
  if (only && !only.includes(name)) continue;
  const [options, run] = Array.isArray(check) ? check : [{}, check];
  let result;
  let server;
  try {
    server = await start(options);
    result = await run(server);
  } catch (error) {
    result = { failed: error.message };
  }
  await server?.stop();
  if (result.failed) failed++;
  console.log(`${name}: ${result.failed ? `FAILED: ${result.failed}` : `ok: ${result.said}`}`);
}
fs.rmSync(work, { recursive: true, force: true });
process.exit(failed ? 1 : 0);
