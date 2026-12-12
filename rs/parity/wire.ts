#!/usr/bin/env bun
// Records what Bun.serve itself does on the wire, for rs/src/wire:
//
//   bun rs/parity/wire.ts           # rewrite rs/src/testdata/wire.json
//   bun rs/parity/wire.ts --check   # fail unless it is what this bun records
//
// from anywhere. Nothing of wtx is loaded: a Bun.serve shaped like
// src/server.ts's (`async fetch`, `new URL(req.url)` first, the kinds of
// Response wtx makes, `server.upgrade(req, { data: { url: req.url } })` for
// what no route answers and 426 when that is false, a `websocket` with
// default options) runs in a child process of this script, on 127.0.0.1 and
// a port the system picks, in bun's development mode (the default, as wtx
// runs) or in production mode. This script talks to it over raw TCP
// connections and keeps, case by case:
//
//   http    raw requests (one connection each, written in the pieces the
//           case says, waits between them): every byte the server sent back,
//           whether it closed the connection before the client did, and what
//           `fetch` and the WebSocket handlers saw (sent here by the child
//           over IPC): method, req.url, [...req.headers], new URL(req.url)'s
//           pathname and search, the body read, upgrade()'s answer, open(),
//           message(), close(), what ws.send() returned;
//   ws      the same for WebSocket exchanges (the frames a client sends after
//           an upgrade, and commands that make the server send and close);
//   href    `new URL(input)` and `new URL(input, base)` of JavaScript itself:
//           href, pathname and search, or null where it throws;
//   requrl  req.url as bun builds it from a Host header and a request target
//           (with pathname and search of new URL(req.url)), over TCP too.
//
// Each generated corpus is the same on every run (a seeded generator). What
// differs from run to run is written as fixed text: the Date of a response
// (`Date: Thu, 01 Jan 1970 00:00:00 GMT`), the body of the development error
// page (`<dev-error-page>`, with a Content-Length of `<n>`), and the platform
// of /bun:info (os, arch and version written `<os>`, `<arch>`, `<version>`,
// its Content-Length counted again).

import net from "node:net";
import { existsSync, readFileSync, writeFileSync } from "node:fs";
import { join, resolve } from "node:path";

const SELF = import.meta.path;

// ═══════════════════════════ the server (child process) ═══════════════════════════

if (process.argv[2] === "--serve") {
  const mode = process.argv[3];
  const latin1 = (b: Uint8Array) => Buffer.from(b).toString("latin1");
  const say = (port: number, event: unknown[]) => process.send!([port, event]);
  type Data = { url: string; port: number };
  const server = Bun.serve<Data>({
    port: 0,
    hostname: "127.0.0.1",
    // As wtx: development unless told otherwise (NODE_ENV is not passed on).
    development: mode === "dev" ? undefined : false,
    async fetch(req, server) {
      const port = server.requestIP(req)?.port ?? 0;
      let url: URL | undefined;
      try {
        url = new URL(req.url);
      } catch {}
      say(port, ["fetch", req.method, req.url, [...req.headers], url?.pathname ?? null, url?.search ?? null]);
      // As src/server.ts: what new URL() throws is the error page.
      if (!url) url = new URL(req.url);
      const p = url.pathname;
      if (p === "/t/json") return new Response('[\n  {\n    "key": "caf\u00e9"\n  }\n]', { headers: { "Content-Type": "application/json" } });
      if (p === "/t/plain") return new Response("line 1\nlin\u00e9 \u2713 \u{1f600}", { headers: { "Content-Type": "text/plain; charset=utf-8" } });
      if (p === "/t/octet") {
        const n = parseInt(url.searchParams.get("n") ?? "3");
        return new Response(Uint8Array.from({ length: n }, (_, i) => (i * 7) & 255), { headers: { "Content-Type": "application/octet-stream" } });
      }
      if (p === "/t/octet0") return new Response(new Uint8Array(0), { headers: { "Content-Type": "application/octet-stream" } });
      if (p === "/t/rjson") return Response.json({ key: "caf\u00e9", n: 1, list: [1, null, "\u2713"] });
      if (p === "/t/rjson201") return Response.json({ key: "k", cmd: ["bash"], cwd: "/srv", cols: 80, rows: 24 }, { status: 201 });
      if (p === "/t/rnull") return Response.json(null);
      if (p === "/t/status") {
        const code = Number(url.searchParams.get("c") ?? "200");
        return new Response(url.searchParams.get("b") ?? "ok", { status: code });
      }
      if (p === "/t/body") {
        const body = new Uint8Array(await req.arrayBuffer());
        say(port, ["body", latin1(body)]);
        return new Response("ok", { status: 200 });
      }
      if (p === "/t/slow") {
        await Bun.sleep(60);
        return new Response("slow");
      }
      const upgraded = server.upgrade(req, { data: { url: req.url, port } });
      say(port, ["upgrade", upgraded]);
      if (!upgraded) {
        return new Response("WebSocket upgrade expected", { status: 426 });
      }
    },
    websocket: {
      open(ws) {
        const { port } = ws.data;
        let url: URL | undefined;
        try {
          url = new URL(ws.data.url, `http://localhost:${server.port}`);
        } catch {}
        say(port, ["open", ws.data.url, url?.pathname ?? null, url?.search ?? null]);
        if (url?.pathname === "/ws/refuse") {
          // src/server.ts's refuse().
          const msg = url.searchParams.get("msg") ?? "";
          say(port, ["sent", ws.send(new TextEncoder().encode(`\x1b[31m${msg}\x1b[0m\r\n`))]);
          ws.close(1008, msg);
          say(port, ["sent", ws.send("after close")]);
          return;
        }
        if (url?.pathname === "/ws/quiet") return;
        say(port, ["sent", ws.send(JSON.stringify({ type: "replay-start" }))]);
        say(port, ["sent", ws.send(new Uint8Array([0x1b, 0x5b, 0x41, 0xff]))]);
        say(port, ["sent", ws.send(JSON.stringify({ type: "replay-end" }))]);
      },
      message(ws, message) {
        const { port } = ws.data;
        if (typeof message !== "string") {
          say(port, ["message", "binary", latin1(new Uint8Array(message))]);
          return;
        }
        say(port, ["message", "text", message]);
        if (!message.startsWith("cmd ")) return;
        const [what, ...args] = JSON.parse(message.slice(4));
        if (what === "send") {
          const [kind, value] = args;
          const payload = typeof value === "number" ? (kind === "text" ? "x".repeat(value) : Uint8Array.from({ length: value }, (_, i) => [0x00, 0x7f, 0x80, 0xff][i & 3])) : kind === "text" ? value : new TextEncoder().encode(value);
          say(port, ["sent", ws.send(payload)]);
        } else if (what === "close") {
          if (args.length === 0) ws.close();
          else if (args.length === 1) ws.close(args[0]);
          else ws.close(args[0], args[1]);
          say(port, ["sent", ws.send("after close")]);
        } else if (what === "terminate") {
          ws.terminate();
        }
      },
      close(ws, code, reason) {
        say(ws.data.port, ["close", code, reason]);
      },
    },
  });
  process.send!(["port", server.port]);
  // Ends with its parent (the IPC channel closing).
  process.on("disconnect", () => process.exit(0));
} else {
  await record();
}

// ═══════════════════════════ the recorder ═══════════════════════════

async function record() {
  const root = resolve(import.meta.dir, "../..");
  const file = join(root, "rs/src/testdata/wire.json");
  const check = process.argv.includes("--check");

  type Server = { port: number; proc: ReturnType<typeof Bun.spawn>; events: Map<number, unknown[][]> };
  async function start(mode: "dev" | "prod"): Promise<Server> {
    const events = new Map<number, unknown[][]>();
    let ready: (port: number) => void;
    const portPromise = new Promise<number>((r) => (ready = r));
    const proc = Bun.spawn([process.execPath, SELF, "--serve", mode], {
      stdin: "ignore",
      stdout: "ignore",
      // The development error page is also printed to stderr: not ours.
      stderr: "ignore",
      env: withoutNodeEnv(),
      ipc(message: any) {
        if (message[0] === "port") ready(message[1]);
        else {
          const [port, event] = message;
          if (!events.has(port)) events.set(port, []);
          events.get(port)!.push(event);
        }
      },
    });
    return { port: await portPromise, proc, events };
  }
  function withoutNodeEnv() {
    const env: Record<string, string | undefined> = { ...process.env };
    delete env.NODE_ENV;
    return env;
  }
  const servers = { dev: await start("dev"), prod: await start("prod") };

  // ── a generator of inputs: the same ones on every run ───────────────────────
  function random(seed: number) {
    let s = seed >>> 0 || 1;
    return () => {
      s ^= s << 13;
      s >>>= 0;
      s ^= s >>> 17;
      s ^= s << 5;
      s >>>= 0;
      return s / 2 ** 32;
    };
  }
  type Rand = () => number;
  const pick = <T,>(r: Rand, list: readonly T[]): T => list[Math.floor(r() * list.length)];
  const below = (r: Rand, n: number) => Math.floor(r() * n);
  const join_ = (r: Rand, pieces: readonly string[], max: number, min = 1) => {
    let s = "";
    for (let n = min + below(r, max - min + 1); n > 0; n--) s += pick(r, pieces);
    return s;
  };
  const latin1 = (b: Uint8Array) => Buffer.from(b).toString("latin1");
  const utf8 = (s: string) => latin1(new TextEncoder().encode(s));
  const sleep = (ms: number) => new Promise((done) => setTimeout(done, ms));

  // ── one case over TCP ───────────────────────────────────────────────────────
  /** A step: bytes to write (a string of Latin-1 characters), or a wait in ms. */
  type Step = string | number;
  type Case = { name: string; mode?: "prod"; steps: Step[] };
  const GAP = 25;
  const TAIL = 90;
  const DATE = /Date: [A-Z][a-z]{2}, \d{2} [A-Z][a-z]{2} \d{4} \d{2}:\d{2}:\d{2} GMT\r\n/g;
  const FIXED_DATE = "Date: Thu, 01 Jan 1970 00:00:00 GMT\r\n";

  function normalize(out: string) {
    out = out.replace(DATE, FIXED_DATE);
    // The development error page: its head as it is, its body not.
    const devHead = "HTTP/1.1 500 Internal Server Error\r\ncontent-type: text/html;charset=utf-8\r\n" + FIXED_DATE + "Content-Length: ";
    let at = 0;
    for (;;) {
      const i = out.indexOf(devHead, at);
      if (i < 0) break;
      const j = out.indexOf("\r\n\r\n", i);
      const n = parseInt(out.slice(i + devHead.length, j));
      out = out.slice(0, i) + devHead + "<n>\r\n\r\n<dev-error-page>" + out.slice(j + 4 + n);
      at = i + devHead.length;
    }
    // /bun:info: the platform it runs on, counted again.
    const infoHead = "Content-Length: ";
    const info = /\{\n  "bun_version": "[^"]*",\n  "platform": \{\n    "os": "[^"]*",\n    "arch": "[^"]*",\n    "version": "[^"]*"\n  \}\n\}/;
    const m = out.match(info);
    if (m) {
      const body = m[0].replace(/"os": "[^"]*"/, '"os": "<os>"').replace(/"arch": "[^"]*"/, '"arch": "<arch>"').replace(/"version": "[^"]*"\n  \}/, '"version": "<version>"\n  }');
      const cl = out.lastIndexOf(infoHead, m.index!);
      const eol = out.indexOf("\r\n", cl);
      out = out.slice(0, cl) + infoHead + body.length + out.slice(eol, m.index!) + body + out.slice(m.index! + m[0].length);
    }
    return out;
  }

  /**
   * A long string as the fixture keeps it: `{ c: [...] }`, pieces that are
   * either text or `[unit, count]` (`unit` repeated `count` times), wherever
   * a run of one to eight characters repeats over at least 64 characters.
   */
  function compact(s: string): unknown {
    if (s.length < 512) return s;
    const parts: unknown[] = [];
    let lit = "";
    let i = 0;
    while (i < s.length) {
      let best = 0;
      let unit = 0;
      for (let p = 1; p <= 8 && i + 2 * p <= s.length; p++) {
        let j = i + p;
        while (j < s.length && s.charCodeAt(j) === s.charCodeAt(j - p)) j++;
        const n = Math.floor((j - i) / p) * p;
        if (n >= 64 && n > best) [best, unit] = [n, p];
      }
      if (unit) {
        if (lit) parts.push(lit);
        lit = "";
        parts.push([s.slice(i, i + unit), best / unit]);
        i += best;
      } else lit += s[i++];
    }
    if (lit) parts.push(lit);
    return { c: parts };
  }
  const compactAll = (v: unknown): unknown => (typeof v === "string" ? compact(v) : Array.isArray(v) ? v.map(compactAll) : v);

  async function run(c: Case) {
    const server = c.mode === "prod" ? servers.prod : servers.dev;
    const sock = net.connect(server.port, "127.0.0.1");
    sock.setNoDelay(true);
    const chunks: Buffer[] = [];
    let ended = false;
    let reset = false;
    let closed = false;
    sock.on("data", (d) => chunks.push(d));
    sock.on("end", () => (ended = true));
    sock.on("error", () => (reset = true));
    sock.on("close", () => (closed = true));
    await new Promise<void>((done) => sock.on("connect", () => done()));
    const port = sock.localPort!;
    server.events.delete(port);
    for (const step of c.steps) {
      if (typeof step !== "number" && (typeof step !== "string" || /[^\u0000-\u00ff]/.test(step))) throw new Error(`${c.name}: not bytes`);
      if (typeof step === "number") await sleep(step);
      else {
        if (!closed) sock.write(Buffer.from(step, "latin1"));
        await sleep(GAP);
      }
    }
    await sleep(TAIL);
    // The development error page takes its time (it also goes to stderr):
    // give it a while before telling whether the server closed.
    if (server === servers.dev && (server.events.get(port) ?? []).some((e) => e[0] === "fetch" && e[4] === null)) await sleep(400);
    const closedFirst = ended || reset || closed;
    if (!closed) sock.end();
    await sleep(60);
    sock.destroy();
    await sleep(5);
    const seen = server.events.get(port) ?? [];
    server.events.delete(port);
    const out = normalize(latin1(Buffer.concat(chunks)));
    const rec: Record<string, unknown> = { name: c.name, steps: compactAll(c.steps), out: compact(out), closed: closedFirst, seen: compactAll(seen) };
    if (c.mode) rec.mode = c.mode;
    if (reset) rec.reset = true;
    return rec;
  }

  async function runAll(cases: Case[], lanes = 24) {
    const results: unknown[] = new Array(cases.length);
    let next = 0;
    await Promise.all(
      Array.from({ length: lanes }, async () => {
        for (;;) {
          const i = next++;
          if (i >= cases.length) return;
          results[i] = await run(cases[i]);
        }
      }),
    );
    return results;
  }

  // ═══════════════════════════ http ═══════════════════════════
  const http: Case[] = [];
  const add = (name: string, ...steps: Step[]) => http.push({ name, steps });
  const addProd = (name: string, ...steps: Step[]) => http.push({ name, mode: "prod", steps });
  const H = "Host: x\r\n";
  const get = (target: string, headers = H, method = "GET", version = "HTTP/1.1") => `${method} ${target} ${version}\r\n${headers}\r\n`;

  const METHODS = ["ACL", "BIND", "CHECKOUT", "CONNECT", "COPY", "DELETE", "GET", "HEAD", "LINK", "LOCK", "M-SEARCH", "MERGE", "MKACTIVITY", "MKADDRESSBOOK", "MKCALENDAR", "MKCOL", "MOVE", "NOTIFY", "OPTIONS", "PATCH", "POST", "PROPFIND", "PROPPATCH", "PURGE", "PUT", "QUERY", "REBIND", "REPORT", "SEARCH", "SOURCE", "SUBSCRIBE", "TRACE", "UNBIND", "UNLINK", "UNLOCK", "UNSUBSCRIBE"];
  const ODD_METHODS = ["get", "Get", "gET", "FOO", "GETS", "GE", "PRI", "M_SEARCH", "M-search", "-", "A", "POST-", "G1T", "G.T", "G~T", "G\u00e9T", "GET\t", "X-Y-Z", "HEADER", "BREW", "DELETEX", "pOST", "options"];

  // Every response kind, with GET, HEAD and some other methods.
  const KINDS = ["/t/json", "/t/plain", "/t/octet", "/t/octet?n=0", "/t/octet?n=125", "/t/octet?n=300", "/t/octet0", "/t/rjson", "/t/rjson201", "/t/rnull", "/t/status?c=200", "/t/status?c=400&b=missing%20cwd", "/t/status?c=401&b=Unauthorized", "/t/status?c=404&b=session%20not%20found", "/t/status?c=500&b=could%20not%20start", "/t/status?c=201&b=", "/sessions", "/t/body"];
  for (const kind of KINDS) for (const method of ["GET", "HEAD", "POST", "DELETE", "OPTIONS", "PUT", "PATCH"]) add(`kind ${method} ${kind}`, get(kind, H, method));
  for (const kind of KINDS) add(`kind HTTP/1.0 ${kind}`, get(kind, H, "GET", "HTTP/1.0"));
  for (const kind of ["/t/json", "/t/rjson", "/zz", "/t/status?c=404&b=x"]) {
    add(`kind HEAD HTTP/1.0 ${kind}`, get(kind, H, "HEAD", "HTTP/1.0"));
    add(`kind close ${kind}`, get(kind, H + "Connection: close\r\n"));
    addProd(`kind prod ${kind}`, get(kind));
    addProd(`kind prod HEAD ${kind}`, get(kind, H, "HEAD"));
  }
  for (const method of METHODS) add(`method ${method}`, get("/m", H, method));
  for (const method of METHODS) add(`method ${method} with body`, `${method} /t/body HTTP/1.1\r\nHost: x\r\nContent-Length: 2\r\n\r\nhi`);
  for (const method of ODD_METHODS) add(`odd method ${JSON.stringify(method)}`, utf8(get("/m", H, method)));

  // The request line.
  const LINES = [
    "GET / HTTP/1.1", "GET  / HTTP/1.1", "GET /  HTTP/1.1", "GET / HTTP/1.1 ", "GET /\tHTTP/1.1", "GET\t/ HTTP/1.1", " GET / HTTP/1.1",
    "GET / http/1.1", "GET / HTTP/1.2", "GET / HTTP/2.0", "GET / HTTP/1.0", "GET / HTTP/0.9", "GET / HTTP/1", "GET / HTTP/1.10", "GET / HTTP/1.1x", "GET / HTTPS/1.1", "GET /",
    "GET /a b HTTP/1.1", "GET /a%20b HTTP/1.1", "GET * HTTP/1.1", "OPTIONS * HTTP/1.1", "GET HTTP/1.1", "GET  HTTP/1.1",
    "CONNECT a:1 HTTP/1.1", "CONNECT localhost:3004 HTTP/1.1", "CONNECT /x HTTP/1.1", "CONNECT [::1]:80 HTTP/1.1", "CONNECT 1.2.3.4:80 HTTP/1.1", "CONNECT x:/sessions HTTP/1.1", "CONNECT http://y/p HTTP/1.1", "CONNECT https:x HTTP/1.1",
    "GET http://other.test:99/p?q HTTP/1.1", "GET HTTP://H/p HTTP/1.1", "GET HtTpS://h/a/b?c HTTP/1.1", "GET http://h HTTP/1.1", "GET http://h?q=1 HTTP/1.1", "GET http://h/?q HTTP/1.1", "GET https://h HTTP/1.1", "GET http:/x HTTP/1.1", "GET http:// HTTP/1.1", "GET http://x HTTP/1.1", "GET ftp://h/p HTTP/1.1", "GET x HTTP/1.1", "GET ?q HTTP/1.1", "GET //a/b HTTP/1.1", "GET http://a@b/c HTTP/1.1",
    "GET /a#frag HTTP/1.1", "GET /a?b#c?d HTTP/1.1", "GET /#/x HTTP/1.1", "GET /%zz HTTP/1.1", "GET /a/../b HTTP/1.1", "GET /a/%2e%2e/b HTTP/1.1", "GET /a\\b HTTP/1.1", "GET /\u00e9 HTTP/1.1", "GET /\u00ff\u0080 HTTP/1.1", "GET /a\u007fb HTTP/1.1", "GET /sessions?x=\u00e9 HTTP/1.1",
    "GET /sessions HTTP/1.1", "GET /sessions/ HTTP/1.1", "GET /SESSIONS HTTP/1.1", "GET /sessions?a HTTP/1.1", "GET /%73essions HTTP/1.1",
    "PRI * HTTP/2.0", "GET / HTTP/1.1\r", "GET\r\n", "\r\nGET / HTTP/1.1", "\nGET / HTTP/1.1",
  ];
  for (const line of LINES) add(`line ${JSON.stringify(line)}`, `${line}\r\n${H}\r\n`);
  add("line LF only", "GET / HTTP/1.1\nHost: x\n\n");
  add("line LF after request line", "GET / HTTP/1.1\nHost: x\r\n\r\n");
  add("h2 preface", "PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n");
  add("h2 preface split", "PRI * HT", "TP/2.0\r\n\r\nSM\r\n\r\n");
  add("long target", get("/" + "a".repeat(9000)));
  add("NUL in target", "GET /a\u0000b HTTP/1.1\r\nHost: x\r\n\r\n");
  for (let b = 0; b < 33; b++) add(`byte ${b} in target`, `GET /a${String.fromCharCode(b)}b HTTP/1.1\r\nHost: x\r\n\r\n`);

  // Host.
  const HOSTS = ["", " ", "x", "X.TEST", "X.TEST:80", "x:8080", "x:0", "x:65535", "x:65536", "x:", "x:a", "a b", "a/b", "a?b", "a#b", "a@b", "a%41b", "%41", "a%2", "a%zz", "[::1]", "[::1]:3004", "[::1", "::1", "127.0.0.1", "127.1", "0x7f.1", "1.2.3.256", "999999999999", "localhost", "LOCALHOST", "xn--9ca", "xn--a", "xn--", "a..b", "a.", ".", "-a", "a-", "ab--c", "a_b", "a~b", "a!$&'()*+,;=b", "a\u00e9", "\u00e9", "a\tb", "x,y"];
  for (const host of HOSTS) add(`host ${JSON.stringify(host)}`, `GET /h?q HTTP/1.1\r\nHost: ${host}\r\n\r\n`);
  for (const host of HOSTS.slice(0, 12)) add(`host HTTP/1.0 ${JSON.stringify(host)}`, `GET /h HTTP/1.0\r\nHost: ${host}\r\n\r\n`);
  add("no host", "GET /h HTTP/1.1\r\n\r\n");
  add("no host HTTP/1.0", "GET /h HTTP/1.0\r\n\r\n");
  add("no host, other header", "GET /h HTTP/1.1\r\nX: y\r\n\r\n");
  add("no host absolute", "GET http://x/h HTTP/1.1\r\n\r\n");
  add("two hosts", "GET /h HTTP/1.1\r\nHost: a\r\nHost: b\r\n\r\n");
  add("host and HOST", "GET /h HTTP/1.1\r\nhost: a\r\nHOST: b\r\n\r\n");
  add("empty then host", "GET /h HTTP/1.1\r\nHost:\r\nHost: b\r\n\r\n");
  add("no host CONNECT", "CONNECT a:1 HTTP/1.1\r\n\r\n");
  add("no host upgrade", "GET /h HTTP/1.1\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n");
  addProd("prod no host HTTP/1.0", "GET /h HTTP/1.0\r\n\r\n");
  addProd("prod host a b", "GET /h HTTP/1.1\r\nHost: a b\r\n\r\n");
  addProd("prod host x:a", "GET /h HTTP/1.1\r\nHost: x:a\r\n\r\n");
  addProd("prod HEAD host x:a", "HEAD /h HTTP/1.1\r\nHost: x:a\r\n\r\n");
  addProd("prod throw then next", "GET /h HTTP/1.0\r\n\r\n", "GET /h HTTP/1.1\r\nHost: x\r\n\r\n");
  addProd("prod throw keep-alive then next", "GET /h HTTP/1.1\r\nHost: a:b\r\n\r\nGET /t/json HTTP/1.1\r\nHost: x\r\n\r\n");
  add("dev throw keep-alive then next", "GET /h HTTP/1.1\r\nHost: a:b\r\n\r\nGET /t/json HTTP/1.1\r\nHost: x\r\n\r\n");
  add("dev HEAD throw", "HEAD /h HTTP/1.1\r\nHost: a:b\r\n\r\n");

  // Header names and values.
  for (let b = 33; b < 127; b++) add(`name byte ${b}`, `GET /h HTTP/1.1\r\nHost: x\r\nA${String.fromCharCode(b)}b: v\r\n\r\n`);
  for (const b of [0, 9, 32, 127, 128, 200, 255]) add(`name byte ${b}`, `GET /h HTTP/1.1\r\nHost: x\r\nA${String.fromCharCode(b)}b: v\r\n\r\n`);
  for (let b = 0; b < 32; b++) add(`value byte ${b}`, `GET /h HTTP/1.1\r\nHost: x\r\nX: a${String.fromCharCode(b)}b\r\n\r\n`);
  for (const b of [127, 128, 160, 233, 255]) add(`value byte ${b}`, `GET /h HTTP/1.1\r\nHost: x\r\nX: a${String.fromCharCode(b)}b\r\n\r\n`);
  const HEADER_LINES = [
    "X: v", "X:v", "X:  v  ", "X:\tv\t", "X: \t v \t ", "X:", "X: ", "x: v", "X-Y_Z: v", "X : v", " X: v", "X\t: v", ": v", "X:: v", "X: a: b", "X: a, b", "X: \"q\"",
    "X: a\r\n b", "X: a\r\n\tb", "X: a\rb", "X: a\nb", "X: a\r", "Authorization: Bearer k", "authorization: Bearer k\r\nAuthorization: Bearer j", "Cookie: a=1\r\nCookie: b=2", "Set-Cookie: a\r\nSet-Cookie: b", "X: 1\r\nx: 2\r\nX: 3", "X:\r\nX: b", "Accept: a\r\nAccept: ", "Upgrade: h2c", "Content-Type: text/x",
    "Connection: close", "Connection: Close", "Connection: keep-alive", "Connection: keep-alive, close", "Connection: closed", "Connection: close ,x", "Connection: x,\tclose", "Connection:\tclose\t", "Connection: upgrade", "Proxy-Connection: close",
  ];
  for (const line of HEADER_LINES) {
    add(`header ${JSON.stringify(line)}`, `GET /h HTTP/1.1\r\nHost: x\r\n${line}\r\n\r\n`, `GET /again HTTP/1.1\r\nHost: x\r\n\r\n`);
  }
  add("header end CR CR", "GET /h HTTP/1.1\r\nHost: x\r\n\r\r\n");
  add("header end CR x", "GET /h HTTP/1.1\r\nHost: x\r\n\rx");
  add("header end LF", "GET /h HTTP/1.1\r\nHost: x\r\n\n");
  add("header end then FIN", "GET /h HTTP/1.1\r\nHost: x\r\n\r");
  add("bare CR then more", "GET /h HTTP/1.1\r\nHost: x\r\nX: a\r", "\nY: b\r\n\r\n");
  for (const n of [196, 197, 198, 199, 200]) {
    let hs = H;
    for (let i = 1; i < n; i++) hs += `H${i}: v\r\n`;
    add(`${n} headers`, `GET /h HTTP/1.1\r\n${hs}\r\n`);
  }
  // Heads around the 16 KiB limit, in one read and in two.
  for (const total of [16300, 16383, 16384, 16385, 16386, 17000, 30000, 70000]) {
    const start = "GET /h HTTP/1.1\r\nHost: x\r\nX: ";
    const v = "v".repeat(total - start.length - 4);
    const req = `${start}${v}\r\n\r\n`;
    add(`head of ${total}`, req);
    if (total < 20000) {
      add(`head of ${total} in two`, req.slice(0, 9000), req.slice(9000));
      add(`head of ${total} then body`, req.replace("Host: x\r\n", "Host: x\r\nContent-Length: 5\r\n").replace("GET /h", "POST /t/body") + "hello");
    }
  }
  add("head over the limit in pieces", "GET /h HTTP/1.1\r\nHost: x\r\nX: " + "v".repeat(8000), "v".repeat(8000), "v".repeat(8000), "\r\n\r\n");
  add("incomplete head then FIN", "GET /h HTTP/1.1\r\nHost: x\r\n");
  add("incomplete line then FIN", "GET /h HT");

  // Content-Length.
  const LENGTHS = ["0", "3", "03", "+3", "-3", " 3", "3 ", "3,3", "3, 3", "0x3", "3a", "", "999999999999999999", "1000000000000000000", "134217728", "134217729", "4294967296", "00000000000000000003"];
  for (const cl of LENGTHS) {
    add(`CL ${JSON.stringify(cl)} POST`, `POST /t/body HTTP/1.1\r\nHost: x\r\nContent-Length: ${cl}\r\n\r\nabc`, `GET /after HTTP/1.1\r\nHost: x\r\n\r\n`);
    add(`CL ${JSON.stringify(cl)} GET`, `GET /t/body HTTP/1.1\r\nHost: x\r\nContent-Length: ${cl}\r\n\r\nabc`, `GET /after HTTP/1.1\r\nHost: x\r\n\r\n`);
  }
  add("CL twice same", "POST /t/body HTTP/1.1\r\nHost: x\r\nContent-Length: 3\r\nContent-Length: 3\r\n\r\nabc");
  add("CL twice different", "POST /t/body HTTP/1.1\r\nHost: x\r\nContent-Length: 3\r\nContent-Length: 4\r\n\r\nabcd");
  add("CL twice 3 and 03", "POST /t/body HTTP/1.1\r\nHost: x\r\nContent-Length: 3\r\ncontent-length: 03\r\n\r\nabc");
  add("CL empty then value", "POST /t/body HTTP/1.1\r\nHost: x\r\nContent-Length:\r\nContent-Length: 3\r\n\r\nabc");
  add("CL body short then FIN", "POST /t/body HTTP/1.1\r\nHost: x\r\nContent-Length: 10\r\n\r\nabc");
  add("CL body in pieces", "POST /t/body HTTP/1.1\r\nHost: x\r\nContent-Length: 10\r\n\r\nabc", "defg", "hij", "GET /after HTTP/1.1\r\nHost: x\r\n\r\n");
  add("CL body later", "POST /t/body HTTP/1.1\r\nHost: x\r\nContent-Length: 4\r\n\r\n", 30, "abcd");
  add("CL ignored body", "POST /t/json HTTP/1.1\r\nHost: x\r\nContent-Length: 4\r\n\r\nabcdGET /after HTTP/1.1\r\nHost: x\r\n\r\n");
  add("CL ignored body in pieces", "POST /t/json HTTP/1.1\r\nHost: x\r\nContent-Length: 6\r\n\r\nab", "cdef", "GET /after HTTP/1.1\r\nHost: x\r\n\r\n");
  add("CL body with HTTP/1.0", "POST /t/body HTTP/1.0\r\nContent-Length: 3\r\n\r\nabc");
  add("CL body HTTP/1.0 host", "POST /t/body HTTP/1.0\r\nHost: x\r\nContent-Length: 3\r\n\r\nabc");
  add("CL huge DELETE", "DELETE /t/body HTTP/1.1\r\nHost: x\r\nContent-Length: 134217729\r\n\r\n");
  add("CL huge OPTIONS", "OPTIONS /x HTTP/1.1\r\nHost: x\r\nContent-Length: 134217729\r\n\r\n");
  add("CL huge GET", "GET /x HTTP/1.1\r\nHost: x\r\nContent-Length: 134217729\r\n\r\n");
  add("CL huge HTTP/1.0", "POST /x HTTP/1.0\r\nHost: x\r\nContent-Length: 134217729\r\n\r\n");
  add("CL huge upgrade", "GET /x HTTP/1.1\r\nHost: x\r\nUpgrade: websocket\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\nContent-Length: 134217729\r\n\r\n");

  // Transfer-Encoding.
  const TES = ["chunked", "Chunked", "CHUNKED", " chunked ", "chunked,", ",chunked", "chunked, chunked", "gzip, chunked", "chunked, gzip", "gzip", "identity", "", "chunked\r\nTransfer-Encoding: chunked", "gzip\r\nTransfer-Encoding: chunked", "chunked\r\nTransfer-Encoding:", "\r\nTransfer-Encoding: chunked", "chunked\r\nContent-Length: 3", "chunkedx", "x, , chunked"];
  for (const te of TES) add(`TE ${JSON.stringify(te)}`, `POST /t/body HTTP/1.1\r\nHost: x\r\nTransfer-Encoding: ${te}\r\n\r\n3\r\nabc\r\n0\r\n\r\n`, `GET /after HTTP/1.1\r\nHost: x\r\n\r\n`);
  add("CL then TE", "POST /t/body HTTP/1.1\r\nHost: x\r\nContent-Length: 3\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nabc\r\n0\r\n\r\n");
  add("TE HTTP/1.0", "POST /t/body HTTP/1.0\r\nHost: x\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nabc\r\n0\r\n\r\n");
  add("TE on GET", "GET /t/json HTTP/1.1\r\nHost: x\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nabc\r\n0\r\n\r\nGET /after HTTP/1.1\r\nHost: x\r\n\r\n");
  // Chunked bodies.
  const CHUNKED = [
    "3\r\nabc\r\n0\r\n\r\n", "A\r\n0123456789\r\n0\r\n\r\n", "a\r\n0123456789\r\n0\r\n\r\n", "00003\r\nabc\r\n0\r\n\r\n", "0\r\n\r\n", "000\r\n\r\n",
    "3;ext\r\nabc\r\n0\r\n\r\n", "3;a=b;c=\"d\"\r\nabc\r\n0;z\r\n\r\n", "3 \r\nabc\r\n0\r\n\r\n", " 3\r\nabc\r\n0\r\n\r\n", "3\t\r\nabc\r\n0\r\n\r\n", "3;\r\nabc\r\n0\r\n\r\n",
    "\r\nabc\r\n0\r\n\r\n", ";x\r\nabc\r\n0\r\n\r\n", "3\nabc\r\n0\r\n\r\n", "3\r\nabc\n0\r\n\r\n", "3\r\nabcX0\r\n\r\n", "3\r\nabc\r\n0\r\n", "3\r\nabc\r\n0\r\nX: y\r\n\r\n", "3\r\nabc\r\n0\r\n\n", "3\r\nabc\r\n0\r\n\rX",
    "g\r\nabc\r\n0\r\n\r\n", "0x3\r\nabc\r\n0\r\n\r\n", "-3\r\nabc\r\n0\r\n\r\n", "ffffffffffffff\r\nabc", "fffffffffffffff\r\nabc", "3\r\nab", "3\r\nabc\r\n1\r\nd\r\n2\r\nef\r\n0\r\n\r\n",
    "3\r\nabc\r\n0\r\n\r\nGET /after HTTP/1.1\r\nHost: x\r\n\r\n", "3\r\nabc\r\n0\r\n\r\n\r\n",
  ];
  for (const body of CHUNKED) add(`chunked ${JSON.stringify(body)}`, `POST /t/body HTTP/1.1\r\nHost: x\r\nTransfer-Encoding: chunked\r\n\r\n${body}`);
  for (const body of ["3\r\nabc\r\n0\r\n\r\n", "3\r\nabc\r\n0\r\nX: y\r\n\r\n", "3\r\nabc\r\nX"]) add(`chunked ignored ${JSON.stringify(body)}`, `POST /t/json HTTP/1.1\r\nHost: x\r\nTransfer-Encoding: chunked\r\n\r\n${body}`, `GET /after HTTP/1.1\r\nHost: x\r\n\r\n`);
  for (const n of [16383, 16384, 16385, 16386, 20000]) add(`chunk extension of ${n}`, `POST /t/body HTTP/1.1\r\nHost: x\r\nTransfer-Encoding: chunked\r\n\r\n3;${"e".repeat(n - 1)}\r\nabc\r\n0\r\n\r\n`);
  add("chunk extensions over two chunks", `POST /t/body HTTP/1.1\r\nHost: x\r\nTransfer-Encoding: chunked\r\n\r\n1;${"e".repeat(10000)}\r\na\r\n1;${"e".repeat(10000)}\r\nb\r\n0\r\n\r\n`);
  add("chunk extension in pieces", `POST /t/body HTTP/1.1\r\nHost: x\r\nTransfer-Encoding: chunked\r\n\r\n3;${"e".repeat(9000)}`, "e".repeat(9000), "\r\nabc\r\n0\r\n\r\n");
  add("chunked in pieces", "POST /t/body HTTP/1.1\r\nHost: x\r\nTransfer-Encoding: chunked\r\n\r\n", "3", "\r", "\nab", "c\r", "\n0\r\n", "\r", "\n");

  // Expect.
  for (const e of ["100-continue", "100-Continue", " 100-continue", "100-continue, x", "x"]) {
    add(`expect ${JSON.stringify(e)} GET`, `GET /zz HTTP/1.1\r\nHost: x\r\nExpect: ${e}\r\n\r\n`);
    add(`expect ${JSON.stringify(e)} POST`, `POST /t/body HTTP/1.1\r\nHost: x\r\nExpect: ${e}\r\nContent-Length: 2\r\n\r\n`, "hi");
  }
  add("expect with upgrade", "GET /zz HTTP/1.1\r\nHost: x\r\nExpect: 100-continue\r\nUpgrade: websocket\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n");
  add("expect HEAD", "HEAD /t/json HTTP/1.1\r\nHost: x\r\nExpect: 100-continue\r\n\r\n");
  add("expect unknown method", "FOO /t/json HTTP/1.1\r\nHost: x\r\nExpect: 100-continue\r\n\r\n");
  add("expect bun:info", "GET /bun:info HTTP/1.1\r\nHost: localhost\r\nExpect: 100-continue\r\n\r\n");

  // Pipelining and keep-alive.
  add("pipeline two", get("/t/json") + get("/zz"));
  add("pipeline three", get("/t/json") + get("/t/rjson", H, "HEAD") + get("/t/plain"));
  add("pipeline then later", get("/t/json"), get("/zz"));
  add("pipeline slow then next together", get("/t/slow") + get("/zz"));
  add("pipeline slow then next later", get("/t/slow"), 150, get("/zz"));
  add("pipeline slow then next soon", get("/t/slow"), get("/zz"), 150);
  add("pipeline slow then partial", get("/t/slow"), "GET /zz HT", 150, "TP/1.1\r\nHost: x\r\n\r\n");
  add("pipeline slow then close", get("/t/slow", H + "Connection: close\r\n"), 150);
  add("pipeline slow HTTP/1.0", get("/t/slow", H, "GET", "HTTP/1.0"), 150);
  add("pipeline slow then FIN", get("/t/slow"));
  add("pipeline close then next", get("/t/json", H + "Connection: close\r\n") + get("/zz"));
  add("pipeline close then next later", get("/t/json", H + "Connection: close\r\n"), get("/zz"));
  add("pipeline HTTP/1.0 then next", get("/t/json", H, "GET", "HTTP/1.0") + get("/zz"));
  add("pipeline keep-alive HTTP/1.0", get("/t/json", H + "Connection: keep-alive\r\n", "GET", "HTTP/1.0") + get("/zz"));
  add("pipeline body then next", "POST /t/body HTTP/1.1\r\nHost: x\r\nContent-Length: 3\r\n\r\nabc" + get("/t/json"));
  add("pipeline body later then next", "POST /t/body HTTP/1.1\r\nHost: x\r\nContent-Length: 3\r\n\r\n", "abc" + get("/t/json"));
  add("pipeline bad after good", get("/t/json") + "GET / HTTP/2.0\r\n\r\n");
  add("pipeline unknown method after good", get("/t/json") + get("/zz", H, "FOO") + get("/zz"));
  add("pipeline version 8 then next", "GET /zz HTTP/1.1\r\nHost: x\r\nUpgrade: websocket\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 8\r\n\r\n" + get("/t/json"));
  add("pipeline 413 then next", "POST /x HTTP/1.1\r\nHost: x\r\nContent-Length: 134217729\r\n\r\n" + get("/t/json"));
  add("pipeline throw then next", "GET /h HTTP/1.1\r\nHost: a:b\r\n\r\n" + get("/t/json"));
  add("keep-alive idle stray CRLF", get("/t/json"), "\r\n", get("/zz"));

  // /bun:info.
  for (const [name, req] of [
    ["localhost", get("/bun:info", "Host: localhost\r\n")],
    ["localhost:port", get("/bun:info", "Host: localhost:3004\r\n")],
    ["127.0.0.1", get("/bun:info", "Host: 127.0.0.1\r\n")],
    ["[::1]", get("/bun:info", "Host: [::1]\r\n")],
    ["x", get("/bun:info", "Host: x\r\n")],
    ["LOCALHOST", get("/bun:info", "Host: LOCALHOST\r\n")],
    ["HEAD", get("/bun:info", "Host: localhost\r\n", "HEAD")],
    ["POST", get("/bun:info", "Host: localhost\r\n", "POST")],
    ["query", get("/bun:info?x", "Host: localhost\r\n")],
    ["slash", get("/bun:info/", "Host: localhost\r\n")],
    ["absolute", get("http://localhost/bun:info", "Host: localhost\r\n")],
    ["HTTP/1.0", get("/bun:info", "Host: localhost\r\n", "GET", "HTTP/1.0")],
    ["no host HTTP/1.0", "GET /bun:info HTTP/1.0\r\n\r\n"],
    ["with key", get("/bun:info", "Host: localhost\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nUpgrade: websocket\r\nSec-WebSocket-Version: 13\r\n")],
  ]) add(`bun:info ${name}`, req);
  addProd("prod bun:info", get("/bun:info", "Host: localhost\r\n"));

  // Splits: a request in two reads at every byte, and one read per byte.
  const SPLIT = [
    get("/t/json?a=1", "Host: x\r\nX-Y: z\r\n"),
    "POST /t/body HTTP/1.1\r\nHost: x\r\nContent-Length: 5\r\n\r\nhello",
    "POST /t/body HTTP/1.1\r\nHost: x\r\nTransfer-Encoding: chunked\r\n\r\n2\r\nhi\r\n0\r\n\r\n",
    get("http://h/p", "Host: x\r\n"),
  ];
  for (const [i, req] of SPLIT.entries()) {
    for (let at = 1; at < req.length; at++) add(`split ${i} at ${at}`, req.slice(0, at), req.slice(at));
    add(`split ${i} bytewise`, ...req.split(""));
  }

  // A seeded mix: requests made of random pieces.
  {
    const r = random(7);
    const methods = [...METHODS.slice(0, 8), "GET", "GET", "POST", "HEAD", "get", "FOO"];
    const targets = ["/", "/t/json", "/t/body", "/t/rjson", "/zz", "/a?b", "http://h/x", "*", "/a b", "/\u00e9"];
    const versions = ["HTTP/1.1", "HTTP/1.1", "HTTP/1.1", "HTTP/1.0", "HTTP/2.0", "http/1.1"];
    const headers = ["Host: x", "Host: x", "Host: y:1", "Host:", "Content-Length: 3", "Content-Length: 0", "Transfer-Encoding: chunked", "Connection: close", "Connection: keep-alive", "Expect: 100-continue", "Upgrade: websocket", "Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==", "Sec-WebSocket-Version: 13", "X: \u00e9", "X : y", "X: a\u0001b", "Cookie: a"];
    const bodies = ["", "abc", "3\r\nabc\r\n0\r\n\r\n", "0\r\n\r\n", "abcdef"];
    for (let i = 0; i < 160; i++) {
      let req = "";
      const count = 1 + below(r, 3);
      for (let j = 0; j < count; j++) {
        req += `${pick(r, methods)} ${pick(r, targets)} ${pick(r, versions)}\r\n`;
        for (let k = below(r, 5); k > 0; k--) req += pick(r, headers) + "\r\n";
        req += "\r\n" + pick(r, bodies);
      }
      const bytes = utf8(req);
      const at = 1 + below(r, bytes.length - 1);
      add(`mix ${i}`, ...(r() < 0.5 ? [bytes] : [bytes.slice(0, at), bytes.slice(at)]));
    }
  }

  // ═══════════════════════════ ws ═══════════════════════════
  const ws: Case[] = [];
  const KEY = "dGhlIHNhbXBsZSBub25jZQ==";
  const upgrade = (target = "/ws", extra = "") => `GET ${target} HTTP/1.1\r\nHost: x\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: ${KEY}\r\nSec-WebSocket-Version: 13\r\n${extra}\r\n`;
  const addWs = (name: string, ...steps: Step[]) => ws.push({ name, steps });
  const MASK = [0x37, 0xfa, 0x21, 0x3d];
  /** A client frame, as a string of Latin-1 characters. */
  function frame(opcode: number, payload: string | Uint8Array, o: { fin?: boolean; mask?: boolean; rsv?: number; len?: number | bigint } = {}) {
    const data = typeof payload === "string" ? new TextEncoder().encode(payload) : payload;
    const fin = o.fin ?? true;
    const masked = o.mask ?? true;
    const len = o.len ?? data.length;
    const head: number[] = [(fin ? 0x80 : 0) | ((o.rsv ?? 0) << 4) | opcode];
    const m = masked ? 0x80 : 0;
    const n = BigInt(len);
    if (n < 126n) head.push(m | Number(n));
    else if (n < 65536n) head.push(m | 126, Number(n >> 8n), Number(n & 255n));
    else {
      head.push(m | 127);
      for (let i = 7; i >= 0; i--) head.push(Number((n >> BigInt(8 * i)) & 255n));
    }
    if (masked) head.push(...MASK);
    const body = masked ? data.map((b, i) => b ^ MASK[i % 4]) : data;
    return latin1(new Uint8Array([...head, ...body]));
  }
  const closeFrame = (code?: number, reason: string | Uint8Array = "") => {
    if (code === undefined) return frame(8, "");
    const r = typeof reason === "string" ? new TextEncoder().encode(reason) : reason;
    return frame(8, new Uint8Array([code >> 8, code & 255, ...r]));
  };
  const cmd = (...args: unknown[]) => frame(1, "cmd " + JSON.stringify(args));

  addWs("upgrade and leave", upgrade());
  addWs("upgrade quiet", upgrade("/ws/quiet"));
  addWs("upgrade query", upgrade("/ws?cols=100&rows=30"));
  addWs("refuse", upgrade("/ws/refuse?msg=cwd%20is%20required"));
  addWs("refuse long", upgrade(`/ws/refuse?msg=${"m".repeat(150)}`));
  addWs("refuse long multibyte", upgrade(`/ws/refuse?msg=${"%C3%A9".repeat(70)}`));
  addWs("refuse split char at 123", upgrade(`/ws/refuse?msg=${"a".repeat(122)}%C3%A9b`));
  addWs("refuse emoji at 123", upgrade(`/ws/refuse?msg=${"a".repeat(121)}%F0%9F%98%80`));
  addWs("upgrade absolute", upgrade("http://other/ws?x=1"));
  addWs("upgrade host port", `GET /ws HTTP/1.1\r\nHost: X.Test:80\r\nUpgrade: websocket\r\nSec-WebSocket-Key: ${KEY}\r\nSec-WebSocket-Version: 13\r\n\r\n`);
  addWs("upgrade bad host", `GET /ws HTTP/1.1\r\nHost: a b\r\nUpgrade: websocket\r\nSec-WebSocket-Key: ${KEY}\r\nSec-WebSocket-Version: 13\r\n\r\n`);
  addWs("frames with the upgrade", upgrade() + frame(1, "early") + frame(2, "\u0001\u0002"));
  addWs("frames with the upgrade and a body", upgrade("/ws", "Content-Length: 4\r\n") + "abcd" + frame(1, "early"));
  addWs("frame then more later", upgrade(), frame(1, "a"), frame(1, "b"));

  // Handshake variants.
  const HANDSHAKES: [string, string][] = [
    ["no upgrade header", `GET /ws HTTP/1.1\r\nHost: x\r\nSec-WebSocket-Key: ${KEY}\r\nSec-WebSocket-Version: 13\r\n\r\n`],
    ["upgrade WebSocket", `GET /ws HTTP/1.1\r\nHost: x\r\nUpgrade: WebSocket\r\nSec-WebSocket-Key: ${KEY}\r\nSec-WebSocket-Version: 13\r\n\r\n`],
    ["upgrade list", `GET /ws HTTP/1.1\r\nHost: x\r\nUpgrade: h2c, websocket\r\nSec-WebSocket-Key: ${KEY}\r\nSec-WebSocket-Version: 13\r\n\r\n`],
    ["upgrade two fields", `GET /ws HTTP/1.1\r\nHost: x\r\nUpgrade: h2c\r\nUpgrade: websocket\r\nSec-WebSocket-Key: ${KEY}\r\nSec-WebSocket-Version: 13\r\n\r\n`],
    ["upgrade websockets", `GET /ws HTTP/1.1\r\nHost: x\r\nUpgrade: websockets\r\nSec-WebSocket-Key: ${KEY}\r\nSec-WebSocket-Version: 13\r\n\r\n`],
    ["connection keep-alive, Upgrade", `GET /ws HTTP/1.1\r\nHost: x\r\nConnection: keep-alive, Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Key: ${KEY}\r\nSec-WebSocket-Version: 13\r\n\r\n`],
    ["connection close", `GET /ws HTTP/1.1\r\nHost: x\r\nConnection: close\r\nUpgrade: websocket\r\nSec-WebSocket-Key: ${KEY}\r\nSec-WebSocket-Version: 13\r\n\r\n`],
    ["HTTP/1.0", `GET /ws HTTP/1.0\r\nHost: x\r\nUpgrade: websocket\r\nSec-WebSocket-Key: ${KEY}\r\nSec-WebSocket-Version: 13\r\n\r\n`],
    ["version 8", `GET /ws HTTP/1.1\r\nHost: x\r\nUpgrade: websocket\r\nSec-WebSocket-Key: ${KEY}\r\nSec-WebSocket-Version: 8\r\n\r\n`],
    ["version 8 HTTP/1.0", `GET /ws HTTP/1.0\r\nHost: x\r\nUpgrade: websocket\r\nSec-WebSocket-Key: ${KEY}\r\nSec-WebSocket-Version: 8\r\n\r\n`],
    ["version 8 close", `GET /ws HTTP/1.1\r\nHost: x\r\nConnection: close\r\nUpgrade: websocket\r\nSec-WebSocket-Key: ${KEY}\r\nSec-WebSocket-Version: 8\r\n\r\n`],
    ["version none", `GET /ws HTTP/1.1\r\nHost: x\r\nUpgrade: websocket\r\nSec-WebSocket-Key: ${KEY}\r\n\r\n`],
    ["version 13 twice", `GET /ws HTTP/1.1\r\nHost: x\r\nUpgrade: websocket\r\nSec-WebSocket-Key: ${KEY}\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Version: 13\r\n\r\n`],
    ["version 13 padded", `GET /ws HTTP/1.1\r\nHost: x\r\nUpgrade: websocket\r\nSec-WebSocket-Key: ${KEY}\r\nSec-WebSocket-Version:  13 \r\n\r\n`],
    ["version 013", `GET /ws HTTP/1.1\r\nHost: x\r\nUpgrade: websocket\r\nSec-WebSocket-Key: ${KEY}\r\nSec-WebSocket-Version: 013\r\n\r\n`],
    ["no key", `GET /ws HTTP/1.1\r\nHost: x\r\nUpgrade: websocket\r\nSec-WebSocket-Version: 13\r\n\r\n`],
    ["key 23", `GET /ws HTTP/1.1\r\nHost: x\r\nUpgrade: websocket\r\nSec-WebSocket-Key: ${KEY.slice(1)}\r\nSec-WebSocket-Version: 13\r\n\r\n`],
    ["key 25", `GET /ws HTTP/1.1\r\nHost: x\r\nUpgrade: websocket\r\nSec-WebSocket-Key: A${KEY}\r\nSec-WebSocket-Version: 13\r\n\r\n`],
    ["key not base64", `GET /ws HTTP/1.1\r\nHost: x\r\nUpgrade: websocket\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZ!==\r\nSec-WebSocket-Version: 13\r\n\r\n`],
    ["key no padding", `GET /ws HTTP/1.1\r\nHost: x\r\nUpgrade: websocket\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQAA\r\nSec-WebSocket-Version: 13\r\n\r\n`],
    ["key with last char odd", `GET /ws HTTP/1.1\r\nHost: x\r\nUpgrade: websocket\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZZ==\r\nSec-WebSocket-Version: 13\r\n\r\n`],
    ["key other", `GET /ws HTTP/1.1\r\nHost: x\r\nUpgrade: websocket\r\nSec-WebSocket-Key: x3JJHMbDL1EzLkh9GBhXDw==\r\nSec-WebSocket-Version: 13\r\n\r\n`],
    ["key twice", `GET /ws HTTP/1.1\r\nHost: x\r\nUpgrade: websocket\r\nSec-WebSocket-Key: ${KEY}\r\nSec-WebSocket-Key: ${KEY}\r\nSec-WebSocket-Version: 13\r\n\r\n`],
    ["key padded", `GET /ws HTTP/1.1\r\nHost: x\r\nUpgrade: websocket\r\nSec-WebSocket-Key:   ${KEY}  \r\nSec-WebSocket-Version: 13\r\n\r\n`],
    ["key 24 with non-ASCII", `GET /ws HTTP/1.1\r\nHost: x\r\nUpgrade: websocket\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25j\u00e9Q==\r\nSec-WebSocket-Version: 13\r\n\r\n`],
    ["POST", `POST /ws HTTP/1.1\r\nHost: x\r\nUpgrade: websocket\r\nSec-WebSocket-Key: ${KEY}\r\nSec-WebSocket-Version: 13\r\n\r\n`],
    ["HEAD", `HEAD /ws HTTP/1.1\r\nHost: x\r\nUpgrade: websocket\r\nSec-WebSocket-Key: ${KEY}\r\nSec-WebSocket-Version: 13\r\n\r\n`],
    ["protocol", upgrade("/ws", "Sec-WebSocket-Protocol: chat, superchat\r\n")],
    ["protocol spaced", upgrade("/ws", "Sec-WebSocket-Protocol: a , b\r\n")],
    ["protocol two fields", upgrade("/ws", "Sec-WebSocket-Protocol: a\r\nSec-WebSocket-Protocol: b\r\n")],
    ["protocol empty", upgrade("/ws", "Sec-WebSocket-Protocol: \r\n")],
    ["protocol comma first", upgrade("/ws", "Sec-WebSocket-Protocol: ,a\r\n")],
    ["extensions deflate", upgrade("/ws", "Sec-WebSocket-Extensions: permessage-deflate; client_max_window_bits\r\n")],
    ["safari", upgrade("/ws", "User-Agent: Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/15.0 Safari/605.1.15\r\nSec-WebSocket-Extensions: permessage-deflate\r\n")],
    ["expect", upgrade("/ws", "Expect: 100-continue\r\n")],
    ["throwing url", `GET /ws HTTP/1.1\r\nHost: x:y\r\nUpgrade: websocket\r\nSec-WebSocket-Key: ${KEY}\r\nSec-WebSocket-Version: 13\r\n\r\n`],
    ["routed path", upgrade("/t/json")],
  ];
  for (const [name, req] of HANDSHAKES) addWs(`handshake ${name}`, utf8(req), frame(1, "hi"));

  // Client frames.
  // Of period 4, as the mask is: what the fixture keeps of them stays short.
  const big = (n: number) => Uint8Array.from({ length: n }, (_, i) => [0x01, 0x80, 0xfe, 0x3d][i & 3]);
  const FRAMES: [string, Step[]][] = [
    ["text", [frame(1, "hello")]],
    ["text empty", [frame(1, "")]],
    ["text utf8", [frame(1, "caf\u00e9 \u2713 \u{1f600}")]],
    ["text invalid utf8", [frame(1, new Uint8Array([0x61, 0xff]))]],
    ["text truncated utf8", [frame(1, new Uint8Array([0x61, 0xe2, 0x9c]))]],
    ["text surrogate utf8", [frame(1, new Uint8Array([0xed, 0xa0, 0x80]))]],
    ["text overlong utf8", [frame(1, new Uint8Array([0xc0, 0xaf]))]],
    ["binary", [frame(2, new Uint8Array([0, 1, 255]))]],
    ["binary empty", [frame(2, new Uint8Array(0))]],
    ["text 125", [frame(1, "a".repeat(125))]],
    ["text 126", [frame(1, "a".repeat(126))]],
    ["binary 65535", [frame(2, big(65535))]],
    ["binary 65536", [frame(2, big(65536))]],
    ["unmasked", [frame(1, "hi", { mask: false })]],
    ["unmasked short", [latin1(new Uint8Array([0x81, 0x00]))]],
    ["unmasked then more", [latin1(new Uint8Array([0x81])), latin1(new Uint8Array([0x02, 0x68, 0x69]))]],
    ["rsv1", [frame(1, "hi", { rsv: 4 })]],
    ["rsv2", [frame(1, "hi", { rsv: 2 })]],
    ["rsv3", [frame(1, "hi", { rsv: 1 })]],
    ["rsv1 binary", [frame(2, "hi", { rsv: 4 })]],
    ["rsv1 ping", [frame(9, "hi", { rsv: 4 })]],
    ...[3, 4, 5, 6, 7, 11, 12, 13, 14, 15].map((op): [string, Step[]] => [`opcode ${op}`, [frame(op, "hi")]]),
    ["continuation alone", [frame(0, "hi")]],
    ["fragments", [frame(1, "hel", { fin: false }), frame(0, "l", { fin: false }), frame(0, "o")]],
    ["fragments in one read", [frame(1, "hel", { fin: false }) + frame(0, "lo")]],
    ["fragments binary", [frame(2, "ab", { fin: false }) + frame(0, "cd")]],
    ["fragments empty", [frame(1, "", { fin: false }) + frame(0, "")]],
    ["fragment then text", [frame(1, "a", { fin: false }) + frame(1, "b")]],
    ["fragment then binary", [frame(1, "a", { fin: false }), frame(2, "b")]],
    ["fragment ping fragment", [frame(1, "a", { fin: false }) + frame(9, "p") + frame(0, "b")]],
    ["fragment close", [frame(1, "a", { fin: false }) + closeFrame(1000, "bye")]],
    ["fragment split utf8", [frame(1, new Uint8Array([0x61, 0xc3]), { fin: false }), frame(0, new Uint8Array([0xa9]))]],
    ["fragment invalid utf8 total", [frame(1, new Uint8Array([0x61, 0xc3]), { fin: false }), frame(0, new Uint8Array([0x41]))]],
    ["ping", [frame(9, "p1")]],
    ["ping empty", [frame(9, "")]],
    ["ping 125", [frame(9, "p".repeat(125))]],
    ["ping 126", [frame(9, "p".repeat(126))]],
    ["ping fragmented", [frame(9, "p", { fin: false })]],
    ["ping unmasked", [frame(9, "p", { mask: false })]],
    ["pong", [frame(10, "p1")]],
    ["pings many", [frame(9, "a") + frame(9, "b") + frame(9, "c")]],
    ["close empty", [closeFrame()]],
    ["close one byte", [frame(8, new Uint8Array([3]))]],
    ...[999, 1000, 1001, 1002, 1003, 1004, 1005, 1006, 1007, 1011, 1012, 1014, 1015, 1016, 2999, 3000, 3999, 4000, 4999, 5000, 65535, 0].map((code): [string, Step[]] => [`close ${code}`, [closeFrame(code)]]),
    ["close reason", [closeFrame(1000, "bye")]],
    ["close reason 123", [closeFrame(1000, "r".repeat(123))]],
    ["close reason 124", [closeFrame(1000, "r".repeat(124))]],
    ["close reason 200", [closeFrame(1000, "r".repeat(200))]],
    ["close reason utf8", [closeFrame(4000, "caf\u00e9")]],
    ["close reason invalid utf8", [closeFrame(1000, new Uint8Array([0x61, 0xff]))]],
    ["close reason split char", [closeFrame(1000, new Uint8Array([0x61, 0xc3]))]],
    ["close fragmented", [frame(8, new Uint8Array([3, 232]), { fin: false })]],
    ["close then data", [closeFrame(1000) + frame(1, "after")]],
    ["close then data later", [closeFrame(1000), frame(1, "after")]],
    ["data then close", [frame(1, "before") + closeFrame(1001, "going")]],
    ["too big frame", [frame(2, "", { len: 16 * 1024 * 1024 + 1 })]],
    ["max frame header", [frame(2, "", { len: 16 * 1024 * 1024 })]],
    ["length 2^53", [frame(2, "", { len: 2n ** 53n })]],
    ["length 2^63", [frame(2, "", { len: 2n ** 63n })]],
    ["length 2^64-1", [frame(2, "", { len: 2n ** 64n - 1n })]],
    ["fragments over max", [frame(2, big(10), { fin: false }), frame(0, "", { len: 16 * 1024 * 1024 - 5 })]],
    ["126 with short length", [frame(2, "abc", { len: 3 }).slice(0, 2) + latin1(new Uint8Array([0x80 | 126, 0, 3]))]],
    ...[1, 2, 3, 4, 5].map((at): [string, Step[]] => [`header split at ${at}`, [frame(1, "split").slice(0, at), frame(1, "split").slice(at)]]),
    ["medium header split", [frame(1, "m".repeat(200)).slice(0, 3), frame(1, "m".repeat(200)).slice(3)]],
    ["long header split", [frame(2, big(70000)).slice(0, 7), frame(2, big(70000)).slice(7)]],
    ["payload split", [frame(1, "hello world").slice(0, 9), frame(1, "hello world").slice(9)]],
    ["bytewise", frame(1, "hey").split("")],
    ["two frames split mid", [(frame(1, "one") + frame(1, "two")).slice(0, 10), (frame(1, "one") + frame(1, "two")).slice(10)]],
  ];
  for (const [name, steps] of FRAMES) addWs(`frame ${name}`, upgrade(), ...steps);
  addWs("FIN without close", upgrade(), frame(1, "x"));

  // What the server sends: sizes, closes, and sends after them.
  for (const n of [0, 1, 125, 126, 127, 65535, 65536, 70000]) {
    addWs(`send text ${n}`, upgrade("/ws/quiet"), cmd("send", "text", n));
    addWs(`send binary ${n}`, upgrade("/ws/quiet"), cmd("send", "binary", n));
  }
  addWs("send unicode", upgrade("/ws/quiet"), cmd("send", "text", "caf\u00e9 \u2713 \u{1f600}"));
  addWs("send lone surrogate", upgrade("/ws/quiet"), cmd("send", "text", "a\ud800b"));
  const CLOSES: unknown[][] = [
    [], [1000], [1001], [1005], [1006], [1008, "session not found"], [1011, "could not start the session"], [0], [999], [4999], [5000], [65535], [65536], [70000], [-1], [1000.7], [3000, ""],
    [1000, "r".repeat(123)], [1000, "r".repeat(124)], [1000, "r".repeat(200)], [1000, "a".repeat(122) + "\u00e9"], [1000, "a".repeat(121) + "\u00e9"], [1000, "a".repeat(121) + "\u2713"], [1000, "a".repeat(120) + "\u{1f600}"], [1000, "\u00e9".repeat(62)], [1008, "a\ud800b"],
    [1005, "reason"], [1006, "reason"], [0, "reason"],
  ];
  for (const args of CLOSES) addWs(`server close ${JSON.stringify(args)}`, upgrade("/ws/quiet"), cmd("close", ...args), frame(1, "after"), closeFrame(1000, "late"));
  addWs("server close then client close", upgrade("/ws/quiet"), cmd("close", 4001, "bye"), closeFrame(4001, "bye"));
  addWs("terminate", upgrade("/ws/quiet"), cmd("terminate"));
  addWs("client close then server send", upgrade("/ws/quiet"), closeFrame(1000) + cmd("send", "text", 3));

  // A seeded mix of frames.
  {
    const r = random(11);
    const ops = [1, 1, 2, 0, 9, 10, 8, 3];
    const payloads = ["", "a", "hello", "caf\u00e9", "x".repeat(130), "\u00ff"];
    for (let i = 0; i < 70; i++) {
      let bytes = "";
      for (let n = 1 + below(r, 4); n > 0; n--) {
        const op = pick(r, ops);
        const payload = op === 8 ? (r() < 0.5 ? new Uint8Array([3, 232, 0x61]) : new Uint8Array(0)) : pick(r, payloads);
        bytes += frame(op, payload, { fin: r() < 0.8, mask: r() < 0.95 });
      }
      const at = below(r, bytes.length);
      addWs(`mix ${i}`, upgrade(), ...(r() < 0.5 || at === 0 ? [bytes] : [bytes.slice(0, at), bytes.slice(at)]));
    }
  }

  // ═══════════════════════════ href ═══════════════════════════
  const href: unknown[] = [];
  const parse = (input: string, base?: string) => {
    try {
      const u = base === undefined ? new URL(input) : new URL(input, base);
      return [u.href, u.pathname, u.search];
    } catch {
      return null;
    }
  };
  {
    const r = random(3);
    const SCHEMES = ["http://", "http://", "http://", "https://", "HTTP://", "hTtP://", "ws://", "wss://", "ftp://", "file://", "http:", "http:/", "http:\\\\", "http:\\/", "a:", "x:/", "x://", "", "//", "1a:", "a+b:", "javascript:", "data:", "blob:"];
    const HOSTPIECES = ["a", "x", "X", "TEST", "localhost", ".", "-", "_", "~", "%41", "%2e", "%C3%A9", "%zz", "%", "%00", "%25", "!", "$", "&", "'", "(", ")", "*", "+", ",", ";", "=", "0", "1", "127", "255", "256", "0x7f", "0X1", "08", "4294967295", "4294967296", "xn--", "xn--9ca", "xn--a", "xn--abc-", "\u00e9", "\u00df", "\ufb01", "\uff21", "\u0130", "\u200d", "\u00ad", "\u3002", "\u0661", "a\u0300", "\u05d0", "\u0627", " ", "\t", "\n", "@", "#", "?", "/", "\\", "[", "]", "^", "|", "<", ">", "`", "{", "}", "\"", "\u007f", "\u0001"];
    const IPV6 = ["[::1]", "[::]", "[1:2:3:4:5:6:7:8]", "[1::8]", "[::ffff:1.2.3.4]", "[::1.2.3.4]", "[1:2:3:4:5:6:1.2.3.4]", "[0:0::0:1]", "[A:B::C]", "[::1", "[::1]x", "[:1]", "[1:::2]", "[1:2:3:4:5:6:7:8:9]", "[g::1]", "[::1%25eth0]", "[]", "[12345::]", "[::1.2.3]", "[::1.2.3.04]"];
    const PORTS = ["", "", "", ":80", ":443", ":8080", ":0", ":00080", ":65535", ":65536", ":", ":a", ":1a", ": 1", ":-1", ":21", ":99999999999"];
    const PATHPIECES = ["/", "/", "/a", "/b", "/sessions", "/..", "/.", "/%2e", "/%2E%2e", "/.%2e", "\\", "//", "/%zz", "/%41", "/\u00e9", "/\u{1f600}", "/ ", "/\t", "/\n", "/\r", "/\u0000", "/\u007f", "/\"", "/<", "/>", "/`", "/{", "/}", "/|", "/^", "/'", "/;", "/=", "/@", "/:", "/$", "/~", "/[", "/]"];
    const QUERIES = ["", "", "?", "?a=b", "?a=b&c=d", "?x=%41", "?\u00e9", "?a b", "?'", "?\"", "?<>", "?`", "?#", "?a?b", "?%zz", "?\t\n", "?cols=100&rows=30&cwd=/x", "?session=s_1&key=k"];
    const FRAGS = ["", "", "", "#", "#x", "#a b", "#\u00e9", "#?q", "#`"];
    for (let i = 0; i < 4200; i++) {
      let host: string;
      const roll = r();
      if (roll < 0.1) host = pick(r, IPV6);
      else if (roll < 0.25) host = [below(r, 300), below(r, 300), below(r, 300), below(r, 300)].slice(0, 1 + below(r, 4)).join(".") + (r() < 0.2 ? "." : "");
      else host = join_(r, HOSTPIECES, 4, 0);
      if (r() < 0.15) host = host.toUpperCase();
      let s = pick(r, SCHEMES) + host + pick(r, PORTS) + join_(r, PATHPIECES, 4, 0) + pick(r, QUERIES) + pick(r, FRAGS);
      if (r() < 0.05) s = " \t" + s + "\n ";
      if (r() < 0.03) s = s.replace(/\//g, "\\");
      href.push([s, parse(s)]);
    }
    // ws.data.url against the base of src/server.ts's open().
    const BASES = ["http://localhost:3004", "http://localhost:0", "http://localhost:NaN"];
    const DATA = ["/ws", "/ws?cols=100", "http://x/ws?y", "http://x.test/a/../b?c#d", "/a b", "//other/x", "\\\\other\\x", "?q", "#f", "", "ws", "http:x", "x:/sessions", "/%2e%2e/x", "a:1"];
    for (const base of BASES) for (const d of DATA) href.push([d, parse(d, base), base]);
    for (let i = 0; i < 300; i++) {
      const d = pick(r, ["", "/", "?", "http://h"]) + join_(r, PATHPIECES, 3, 0) + pick(r, QUERIES) + pick(r, FRAGS);
      href.push([d, parse(d, BASES[0]), BASES[0]]);
    }
  }

  // ═══════════════════════════ requrl ═══════════════════════════
  // req.url from a Host header and a target, as bytes, and what new URL makes of it.
  const requrl: Case[] = [];
  {
    const r = random(5);
    const HOSTPIECES = ["a", "x", "X", "TEST", "localhost", ".", "-", "_", "~", "%41", "%2e", "%C3%A9", "%zz", "%", "%00", "%25", "!", "$", "&", "'", "(", ")", "*", "+", ",", ";", "=", ":", "::", "[", "]", "0", "1", "127", "256", "0x7f", "4294967296", "xn--", "xn--9ca", "xn--a", "\u00e9", " ", "/", "?", "#", "@", "\\", "^", "|", "\u007f"];
    const IPV6 = ["[::1]", "[::]", "[::ffff:1.2.3.4]", "[1::8]", "[::1", "[::1]:80", "[A::B]:3004", "[g::1]"];
    const TARGETS = ["/", "/a", "/sessions", "/sessions/k/buffer", "/a/../b", "/a/./b", "/%2e%2e/", "/a\\b", "//x", "/a?b", "/a?b=c&d", "/?", "/#x", "/a#b?c", "/%zz", "/\u00e9", "/\u00ff", "/\u0080", "/a\u007f", "/'\"<>`{}|^", "/\ud7ff", "http://o/p", "http://o", "http://o?q", "HTTPS://O/P?Q", "http://o/p#f", "/" + "l".repeat(120), "/" + "l".repeat(130) + "\u00e9"];
    const PORTS = ["", "", "", ":80", ":3004", ":0", ":65535", ":65536", ":", ":a", ":08"];
    for (let i = 0; i < 1200; i++) {
      const host = r() < 0.12 ? pick(r, IPV6) : join_(r, HOSTPIECES, 3, 0) + pick(r, PORTS);
      const target = pick(r, TARGETS) + (r() < 0.3 ? pick(r, ["?x=1", "?cols=10&rows=5", "?a=%20", "?\u00e9"]) : "");
      // Bytes, so that a host or target with é carries it as one byte, Latin-1 (and the target as UTF-8 half the time).
      const t = r() < 0.5 || /[^\u0000-\u00ff]/.test(target) ? utf8(target) : target;
      requrl.push({ name: `${i}`, mode: "prod", steps: [`GET ${t} HTTP/1.1\r\nHost: ${host}\r\n\r\n`] });
    }
  }

  // ═══════════════════════════ run and write ═══════════════════════════
  const fixture: Record<string, unknown> = {
    bun: Bun.version,
    http: await runAll(http),
    ws: await runAll(ws),
    href,
  };
  // req.url: only what fetch saw.
  fixture.requrl = (await runAll(requrl)).map((rec: any) => {
    const step = rec.steps[0] as string;
    const fetch = rec.seen.find((e: any) => e[0] === "fetch");
    return [step, fetch ? [fetch[2], fetch[4], fetch[5]] : rec.out.slice(0, rec.out.indexOf("\r\n"))];
  });
  servers.dev.proc.kill();
  servers.prod.proc.kill();

  // bun's HTTP parser (uWS's C++) compares the bytes of a request line's
  // method as plain C `char`s (`while (data[0] > 32)` in consumeRequestLine),
  // whose sign is the platform's: signed on x64, on macOS's arm64 and on
  // Windows, unsigned on Linux's arm64. Where it is unsigned, a byte at or
  // above 0x80 in a method makes an invalid method (400), not a wrong version
  // (505). So the fixture is what bun records where `char` is signed, and
  // `unsignedChar` holds, by section, the entries recorded differently on
  // linux-arm64 as [index, entry]. rs/src/wire/parser.rs follows the
  // platform's `char`, and rs/src/wire/tests.rs replays both.
  const SECTIONS = ["http", "ws", "href", "requrl"] as const;
  const UNSIGNED_CHAR = process.platform === "linux" && process.arch === "arm64";
  const old: Record<string, any> | null = existsSync(file) ? JSON.parse(readFileSync(file, "utf8")) : null;
  const stored: Record<string, [number, unknown][]> = old?.unsignedChar ?? {};
  const signedPart = (f: Record<string, any>) => {
    const { unsignedChar: _, ...rest } = f;
    return rest;
  };
  /** What the file says this platform records. */
  let want: Record<string, any> | null = null;
  if (old) {
    want = signedPart(old);
    if (UNSIGNED_CHAR) {
      for (const key of SECTIONS) {
        want[key] = [...want[key]];
        for (const [i, entry] of stored[key] ?? []) want[key][i] = entry;
      }
    }
  }
  const kind = UNSIGNED_CHAR ? " (where C's char is unsigned: unsignedChar)" : "";
  if (check) {
    if (!want || JSON.stringify(want) !== JSON.stringify(fixture)) {
      console.error(`rs/src/testdata/wire.json is not what this bun (${Bun.version}) records${kind}; run \`bun rs/parity/wire.ts\``);
      // --diff: each entry that differs, by its section, index and name, from
      // a little before the first character that differs; at most 40 shown.
      if (process.argv.includes("--diff") && want) {
        if (want.bun !== fixture.bun) console.error(`  recorded with bun ${want.bun}, now ${fixture.bun}`);
        let shown = 0;
        for (const key of SECTIONS) {
          const a = want[key] ?? [];
          const b = (fixture as any)[key];
          let differ = 0;
          for (let i = 0; i < Math.max(a.length, b.length); i++) {
            const was = JSON.stringify(a[i]) ?? "(none)";
            const now = JSON.stringify(b[i]) ?? "(none)";
            if (was === now) continue;
            differ++;
            if (shown++ >= 40) continue;
            let at = 0;
            while (at < was.length && at < now.length && was[at] === now[at]) at++;
            const from = Math.max(0, at - 160);
            const name = a[i]?.name ?? b[i]?.name;
            console.error(`  ${key}[${i}]${typeof name === "string" ? ` ${JSON.stringify(name)}` : ""}, from character ${from}:\n    was ${was.slice(from, at + 400)}\n    now ${now.slice(from, at + 400)}`);
          }
          console.error(`  ${key}: ${differ} of ${b.length} differ`);
        }
      }
      process.exit(1);
    }
    console.error(`rs/src/testdata/wire.json is what bun ${Bun.version} records${kind}`);
  } else {
    let full: Record<string, unknown>;
    if (UNSIGNED_CHAR) {
      // Only what differs here: the rest is recorded where char is signed.
      if (!old || old.bun !== fixture.bun || SECTIONS.some((key) => old[key]?.length !== (fixture as any)[key].length)) {
        console.error(`record rs/src/testdata/wire.json with bun ${Bun.version} where C's char is signed (linux-x64, macOS, Windows) first; here only what differs is written`);
        process.exit(1);
      }
      const differs: Record<string, [number, unknown][]> = {};
      for (const key of SECTIONS) {
        const entries: [number, unknown][] = [];
        (fixture as any)[key].forEach((entry: unknown, i: number) => {
          if (JSON.stringify(entry) !== JSON.stringify(old[key][i])) entries.push([i, entry]);
        });
        if (entries.length) differs[key] = entries;
      }
      full = { ...signedPart(old), unsignedChar: differs };
    } else {
      full = { ...fixture, unsignedChar: stored };
      if (Object.keys(stored).length) console.error("kept unsignedChar as it was: proof.sh checks it on linux-arm64 (or record it there)");
    }
    const text = JSON.stringify(full) + "\n";
    writeFileSync(file, text);
    console.error(`recorded rs/src/testdata/wire.json with bun ${Bun.version}${kind} (${text.length} bytes)`);
  }
  process.exit(0);
}
