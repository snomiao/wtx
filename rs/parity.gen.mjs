#!/usr/bin/env node
// Writes rs/parity.json, the parity cases for wtx (Rust against TypeScript).
//
//   node rs/parity.gen.mjs           # rewrite rs/parity.json
//   node rs/parity.gen.mjs --check   # fail if rs/parity.json is not what this writes
//   node rs/parity.gen.mjs --list    # the case names, and where each is skipped
//
// Then, from the repository root, after `bun install` and a release build:
//
//   sh rs/parity/proof.sh <rustify>/templates/parity/parity.mjs rs/target/release/wtx
//
// wtx takes no arguments and starts a terminal server that runs until it is
// stopped. So every case runs rs/parity/drive.mjs in front of the
// implementation: it starts the server on 127.0.0.1 and a free port, drives
// it over HTTP and WebSocket with the case's steps (PARITY_STEPS), stops it,
// and prints every answer, every frame, how the server ended and all it
// logged (see the script). Sessions run a fixed program: bun with a script
// (`<BUN> -e …`), or, where wtx starts $SHELL itself, rs/parity/fake-shell.sh
// copied to <ROOT>/fake-shell.
//
// Who answers. The server is one process, and it cannot hand a request back
// once it is listening: so the binary is the server only where it answers
// every request as wtx.mjs and Bun.serve do (rs/src/serve, on Linux and macOS,
// x64 and arm64: NATIVE below), and there only for an invocation whose start-up
// it can follow exactly. Everything else it hands to wtx.mjs before it prints
// or listens:
// --help and --version, bun's own variables, .env files and bunfig.toml,
// FORCE_COLOR and NO_COLOR, a port or host Bun.serve refuses or reads in its
// own way, a port it cannot bind; each such case says why (whyBack). On
// Windows every case is handed back. The --handback check proves
// that each case goes where it says; the plain run proves that what users see
// is the same either way. The parts are also tested as Rust modules against
// outputs recorded from the TypeScript and from bun (rs/src/testdata:
// rs/parity/record.ts, render.ts, wire.ts).
//
// That includes the runs that rustify's npm launcher starts under bun (the
// first after an install, and every run where it cannot link): the "v-install"
// cases here, and rs/parity/launcher.mjs, which installs the package for real
// with bun and npm on every system and shows the one thing such a run does
// that wtx.mjs does not: a preload of bunfig.toml or BUN_OPTIONS runs once
// more, in the launcher.
//
// Every case has its own empty HOME and temp directory (the runner's), and
// TMPDIR there holds the koho-term-zshrc directory wtx writes at start-up.
// No case reaches the network: the server listens on 127.0.0.1 (or fails to
// listen; the two cases of a host that listens on every interface give it an
// access key made for the run, so that only loopback gets in), and git only
// ever works on repositories inside the case.

import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const HERE = path.dirname(fileURLToPath(import.meta.url));
const OUT = path.join(HERE, "parity.json");
const flags = new Set(process.argv.slice(2));

// The systems where the binary is the server (rs/src/serve; on x64 and
// arm64, the architectures a parity job runs on; on others it hands back as
// on Windows): there a case is answered by it unless
// plan() in rs/src/serve/mod.rs hands it back, for the reason whyBack finds
// in the case (or `o.back`, where the case's setup decides); everywhere else
// every case is handed back.
const NATIVE = new Set(["linux", "darwin"]);
const BACK = "the binary hands every invocation back to wtx.mjs here: the server runs natively only where every request is answered as wtx.mjs answers it (rs/src/serve)";
const cases = [];

/** Whether text is JSON as bun reads package.json and tsconfig.json (plan() reads them strictly). */
function isJson(text) {
  try {
    JSON.parse(text);
    return true;
  } catch {
    return false;
  }
}

/** Why plan() hands a case back to wtx.mjs where the binary is the server, or null. */
function whyBack(testCase) {
  const env = testCase.env;
  const set = (name) => typeof env[name] === "string";
  const files = testCase.files || {};
  if (set("WTX_NO_NATIVE")) return "WTX_NO_NATIVE is set: the binary hands every invocation to wtx.mjs";
  if (testCase.args.some((a) => ["--help", "-h", "--version", "-v"].includes(a))) return "src/cli-info.ts answers --help and --version";
  if (Object.keys(env).some((n) => /^(BUN_|NODE_|JSC_|MIMALLOC_|ICU_|UV_)/.test(n) && n !== "BUN_INSTALL" && set(n))) return "bun reads variables of its own (BUN_OPTIONS, NODE_ENV): wtx.mjs runs under them";
  if (set("FORCE_COLOR") || (testCase.tty && set("NO_COLOR"))) return "bun colours console.error by rules of its own for FORCE_COLOR and NO_COLOR";
  if (Object.keys(files).some((f) => /^\.env(\.(local|development|production|test)(\.local)?)?$/.test(f) || f === "bunfig.toml")) return "bun loads .env files and bunfig.toml before wtx.mjs runs";
  if (Object.entries(files).some(([f, text]) => ["package.json", "tsconfig.json", "jsconfig.json"].includes(f) && !isJson(text))) return "bun fails on a package.json or tsconfig.json that is not JSON, in its own words";
  if (set("TERMINAL_WS_PORT")) {
    const port = parseInt(env.TERMINAL_WS_PORT.replace("{PORT}", "3004"));
    if (!(port >= 0 && port <= 65535)) return "Bun.serve refuses the port in its own words (a RangeError with the source line)";
  }
  if (set("TERMINAL_WS_HOST") && !/^(0|[1-9][0-9]{0,2})(\.(0|[1-9][0-9]{0,2})){3}$/.test(env.TERMINAL_WS_HOST)) return "a host that is not an IPv4 address in its usual form is resolved by bun";
  if (set("TERMINAL_WS_HOST") && env.TERMINAL_WS_HOST.split(".").some((n) => Number(n) > 255)) return "a host that is not an IPv4 address in its usual form is resolved by bun";
  return null;
}

/**
 * One case: `steps` for rs/parity/drive.mjs. `o.env`, `o.files`, `o.setup`,
 * `o.after`, `o.args` as the runner reads them; `o.shell` copies the fake
 * shell to <ROOT>/fake-shell and makes it $SHELL; `o.skip` per system.
 */
function add(name, steps, o = {}) {
  if (cases.some((c) => c.name === name)) throw new Error(`two cases named ${JSON.stringify(name)}`);
  const env = { PARITY_STEPS: JSON.stringify(steps), ...(o.shell ? { SHELL: "<ROOT>/fake-shell" } : {}), ...(o.env || {}) };
  const setup = [...(o.shell ? ['cp "<REPO>/rs/parity/fake-shell.sh" "<ROOT>/fake-shell" && chmod +x "<ROOT>/fake-shell"'] : []), ...(o.setup || [])];
  const testCase = { name, args: o.args || [], env };
  if (o.files) testCase.files = o.files;
  if (setup.length) testCase.setup = setup;
  if (o.after) testCase.after = o.after;
  if (o.timeout) testCase.timeout = o.timeout;
  if (o.skip) testCase.skip = o.skip;
  if (o.tty !== undefined) testCase.tty = o.tty;
  const handback = {};
  const why = o.back || whyBack(testCase);
  for (const system of ["linux", "darwin", "win32"]) {
    if (!NATIVE.has(system)) handback[system] = BACK;
    else if (why) handback[system] = why;
  }
  if (Object.keys(handback).length) testCase.handback = Object.keys(handback).length === 3 && new Set(Object.values(handback)).size === 1 ? BACK : handback;
  cases.push(testCase);
}

// ── sessions that run a fixed program ───────────────────────────────────────

const BUN = "<BUN>";
/** bun running a script, kept alive (for at most 30 s) after the script's own work. */
const bunScript = (js) => [BUN, "-e", `${js}; setTimeout(() => {}, 30000)`];
/** A program that prints its stdin, line by line as the terminal delivers it, in hex. */
const ECHO = "process.stdin.on('data', (d) => process.stdout.write('got ' + Buffer.from(d).toString('hex') + '\\n')); process.stdout.write('ready\\n')";
/** The same with the terminal in raw mode: every byte as it comes. */
const RAW = "process.stdin.setRawMode(true); " + ECHO;
const create = (key, js, extra = {}) => ({ http: `POST /sessions/${key}`, body: { cmd: bunScript(js), ...extra } });
/** Waits until the session's buffer holds the text. A case waits for the whole of what a program
 *  prints before it lists the sessions (bufferBytes) or attaches (how output is cut into chunks
 *  decides which frames come before replay-end). */
const wait = (key, text) => ({ wait: key, contains: text });
/** A script that prints `js`, a JavaScript string literal's content (`hello\\n` prints a line). */
const say = (js) => `process.stdout.write("${js}")`;
/** The end of the fake shell's first line (`fake shell in <dir>`): a buffer read or a list
 *  (bufferBytes) after it holds the whole line, which a PTY may hand over in two reads. */
const SHELL_LINE = "\r\n";
/** A script that prints nothing, for sessions whose output does not matter. */
const QUIET = "void 0";

const LIST = { http: "GET /sessions" };
/** A WebSocket opened and read up to its replay-end. */
const attach = (query = "?cwd=<CWD>", name = "a") => [{ ws: query, name }, { recv: name, until: { type: "replay-end" } }];

// ═══════════════════════════ start-up ═══════════════════════════

add("start: no arguments: it listens, with no sessions", [LIST]);
add("start: --help prints the usage and exits", [], { args: ["--help"] });
add("start: --version prints the version and exits", [], { args: ["--version"] });
add("start: any words start the server like no arguments", [LIST], { args: ["serve", "-p", "1", "--", "x"] });
add("start: WTX_NO_NATIVE=1 changes nothing", [LIST], { env: { WTX_NO_NATIVE: "1" } });
add("start: TERMINAL_WS_PORT out of range (bun's error, exit 1)", [], { env: { TERMINAL_WS_PORT: "99999" } });
add("start: TERMINAL_WS_PORT negative", [], { env: { TERMINAL_WS_PORT: "-1" } });
add("start: TERMINAL_WS_PORT empty is NaN", [], { env: { TERMINAL_WS_PORT: "" } });
add("start: TERMINAL_WS_PORT not a number", [], { env: { TERMINAL_WS_PORT: "port" } });
add("start: TERMINAL_WS_PORT with letters after the number (parseInt)", [LIST], { env: { TERMINAL_WS_PORT: "{PORT}abc" } });
add("start: TERMINAL_WS_PORT with white space and a sign before it", [LIST], { env: { TERMINAL_WS_PORT: " \t+{PORT}" } });
add("start: TERMINAL_WS_PORT with a fraction", [LIST], { env: { TERMINAL_WS_PORT: "{PORT}.9" } });
const CANNOT_LISTEN = "Bun.serve fails to listen in its own words (EADDRINUSE, EADDRNOTAVAIL): the binary hands back when it cannot bind";
add("start: the port is in use", [{ busy: true }], { back: CANNOT_LISTEN });
add("start: TERMINAL_WS_HOST an address this machine does not have", [], { env: { TERMINAL_WS_HOST: "192.0.2.1" }, back: CANNOT_LISTEN });
// These two listen on every interface: a key of the run's own keeps out
// whoever else could reach the port meanwhile (loopback needs none).
const OPEN = { TERMINAL_ACCESS_KEY: "{SECRET}" };
add("start: TERMINAL_WS_HOST empty", [LIST], { env: { TERMINAL_WS_HOST: "", ...OPEN } });
add("start: TERMINAL_WS_HOST 0.0.0.0", [LIST], { env: { TERMINAL_WS_HOST: "0.0.0.0", ...OPEN } });
add("start: TERMINAL_WS_HOST not an address", [], { env: { TERMINAL_WS_HOST: "not a host name" } });
const ZSH = ['cd "$TMPDIR/koho-term-zshrc" && for f in .zshenv .zprofile .zshrc; do echo "== $f"; cat "$f"; done; ls -A'];
add("start: writes the zsh start-up files into the temp directory", [], { after: ZSH });
add("start: rewrites start-up files that are there already", [], {
  setup: ['mkdir -p "$TMPDIR/koho-term-zshrc" && echo old > "$TMPDIR/koho-term-zshrc/.zshrc" && echo keep > "$TMPDIR/koho-term-zshrc/other"'],
  after: ZSH,
});
add("start: the temp directory is a file (mkdir fails before it listens)", [], {
  env: { TMPDIR: "<ROOT>/not-a-directory" },
  setup: ['echo x > "<ROOT>/not-a-directory"'],
  skip: { win32: "bun on Windows takes its temp directory from TEMP, which the runner sets for every case; a TEMP it cannot use makes it hang" },
  back: "bun's error for a temp directory it cannot write the zsh files to: the binary hands back when it cannot",
});

// ═══════════════════════════ HTTP routes ═══════════════════════════

add("http: /sessions answers any method", [{ http: "POST /sessions" }, { http: "DELETE /sessions" }, { http: "PUT /sessions" }, { http: "GET /sessions?x=1" }, { http: "HEAD /sessions" }]);
add("http: other paths and methods want a WebSocket (426)", [
  { http: "GET /" },
  { http: "GET /nothing" },
  { http: "GET /sessions/" },
  { http: "GET //sessions" },
  { http: "GET /sessions/k" },
  { http: "PUT /sessions/k" },
  { http: "PATCH /sessions/k" },
  { http: "GET /sessions/k/input" },
  { http: "POST /sessions/k/git" },
  { http: "GET /sessions/k/other" },
  { http: "GET /sessions%2Fk/buffer" },
  { http: "GET /status/a" },
  { http: "GET /status/a/b/c" },
]);
add("http: the path is resolved as a URL (dot segments)", [{ http: "GET /x/../sessions" }, { http: "GET /./sessions" }, { http: "GET /sessions/k/../../sessions" }]);
add("http: unknown session keys", [
  { http: "GET /sessions/nope/buffer" },
  { http: "GET /sessions/nope/git" },
  { http: "POST /sessions/nope/input", body: "x" },
  { http: "DELETE /sessions/nope" },
]);
add("http: a key that is not valid percent-encoding answers 400", [{ http: "DELETE /sessions/%ZZ" }, { http: "GET /sessions/%E0%A4%A/git" }, { http: "POST /sessions/%E0%A4%A", body: { cmd: ["x"] } }, { http: "PUT /sessions/%" }, LIST]);
add("http: /summary without a cwd, and for a directory without a session", [{ http: "GET /summary" }, { http: "GET /summary?cwd=" }, { http: "GET /summary?cwd=<CWD>" }]);
add("http: /status without WTX_REPO_BASE", [{ http: "GET /status/owner/repo" }]);
add("http: an invalid key in production (NODE_ENV)", [{ http: "DELETE /sessions/%ZZ" }, LIST], { env: { NODE_ENV: "production" } });

// ── what Bun.serve answers itself, and what bun's URL parser makes of a request ──
// Raw bytes on a connection of their own ("raw": rs/parity/drive.mjs prints
// all that came back, Date's value as <date>).
const raw = (text, o = {}) => ({ raw: text, ...o });
const H = "Host: 127.0.0.1\r\nConnection: close\r\n\r\n";
add("wire: requests that never reach wtx (uWS's own answers)", [
  raw("GET /sessions HTTP/1.1\r\n\r\n"),
  raw("GET /sessions HTTP/2.0\r\n" + H),
  raw("GET /sessions/a b/buffer HTTP/1.1\r\n" + H),
  raw("GET /sessions HTTP/1.1\nHost: x\n\n"),
  raw("get /sessions HTTP/1.1\r\n" + H),
  raw("FOO /sessions HTTP/1.1\r\n" + H),
  raw("GET sessions HTTP/1.1\r\n" + H),
  raw("GET * HTTP/1.1\r\n" + H),
  raw("OPTIONS * HTTP/1.1\r\n" + H),
  raw("GET \\sessions HTTP/1.1\r\n" + H),
  raw("POST /sessions/k/input HTTP/1.1\r\nContent-Length: abc\r\n" + H),
  raw("POST /sessions/k/input HTTP/1.1\r\nContent-Length: 3\r\nContent-Length: 4\r\n" + H + "abcd"),
  raw("GET /sessions HTTP/1.1\r\nX-Big: " + "b".repeat(20000) + "\r\n" + H),
  raw("GET /sessions HTTP/1.1\r\nBad Name: x\r\n" + H),
  raw("GET /sessions HTTP/1.1\r\n folded: x\r\n" + H),
  raw("GET /sessions HTTP/1.1\r\nHost: 127.0.0.1\r\nTransfer-Encoding: gzip\r\nConnection: close\r\n\r\n"),
  raw("GET /sessions HTTP/1.1\r\nHost: 127.0.0.1\r\n", { end: true }),
  LIST,
]);
// The oversized head above, in segments. uWS keeps a head that is not yet
// complete across reads, up to 16 KiB (MAX_FALLBACK_SIZE), and the read that
// fills that is a 431. The last piece is the rest, in one write, so that the
// server has nothing left unread when it closes.
const BIG_HEAD = "GET /sessions HTTP/1.1\r\nX-Big: {b*20000}\r\n" + H;
add("wire: an oversized head that comes in several segments", [
  raw(BIG_HEAD, { pieces: [24], gap: 50 }),
  raw(BIG_HEAD, { pieces: [8000, 8000], gap: 50 }),
  raw(BIG_HEAD, { pieces: [16383], gap: 50 }),
  raw(BIG_HEAD, { pieces: Array(16).fill(1000), gap: 20 }),
  LIST,
]);
add("wire: the request line and the Host header, as bun's URL parser takes them", [
  raw("GET /sessions HTTP/1.0\r\n\r\n"),
  raw("GET /sessions HTTP/1.0\r\nHost: x\r\n\r\n"),
  raw("GET /sessions HTTP/1.1\r\nHost: a b\r\nConnection: close\r\n\r\n"),
  raw("GET /sessions HTTP/1.1\r\nHost: \r\nConnection: close\r\n\r\n"),
  raw("GET /sessions HTTP/1.1\r\nHost: a/b\r\nConnection: close\r\n\r\n"),
  raw("GET /sessions HTTP/1.1\r\nHost: X.TEST:80\r\nConnection: close\r\n\r\n"),
  raw("GET /sessions HTTP/1.1\r\nHost: [::1]:5\r\nConnection: close\r\n\r\n"),
  { rawHex: Buffer.from("GET /sessions HTTP/1.1\r\nHost: \u00e9.test\r\nConnection: close\r\n\r\n", "latin1").toString("hex") },
  raw("GET /sessions HTTP/1.1\r\nHost: a\r\nHost: b\r\nConnection: close\r\n\r\n"),
  raw("GET /sessions#frag HTTP/1.1\r\n" + H),
  raw("GET /%73essions HTTP/1.1\r\n" + H),
  raw("GET /sessions\\ HTTP/1.1\r\n" + H),
  raw("GET //x/sessions HTTP/1.1\r\n" + H),
  raw("GET http://elsewhere.test:99/sessions?x=1 HTTP/1.1\r\n" + H),
  raw("GET https://elsewhere.test/sessions HTTP/1.1\r\n" + H),
  raw("CONNECT a:1 HTTP/1.1\r\n" + H),
  raw("PATCH /sessions HTTP/1.1\r\n" + H),
  raw("PROPFIND /sessions HTTP/1.1\r\n" + H),
  { rawHex: Buffer.from("GET /s\u00e9ssions HTTP/1.1\r\n" + H, "latin1").toString("hex") },
]);
add("wire: keep-alive, pipelining, HTTP/1.0 and bodies", [
  raw("GET /sessions HTTP/1.1\r\nHost: x\r\n\r\n"),
  raw("GET /sessions HTTP/1.1\r\nHost: x\r\n\r\nGET /nothing HTTP/1.1\r\nHost: x\r\n\r\nDELETE /sessions/k HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n"),
  raw("GET /sessions HTTP/1.1\r\nHost: x\r\nConnection: keep-alive\r\n\r\n"),
  raw("GET /sessions HTTP/1.0\r\nHost: x\r\nConnection: keep-alive\r\n\r\n"),
  raw("HEAD /sessions HTTP/1.0\r\nHost: x\r\n\r\n"),
  raw("GET /sessions HTTP/1.1\r\nHost: x\r\nContent-Length: 5\r\n\r\nhelloGET /sessions HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n"),
  raw("POST /sessions/k/input HTTP/1.1\r\nHost: x\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n3\r\nabc\r\n0\r\n\r\n"),
  raw("POST /sessions/k/input HTTP/1.1\r\nHost: x\r\nContent-Length: 3\r\nExpect: 100-continue\r\nConnection: close\r\n\r\n"),
  raw("POST /sessions/k/input HTTP/1.1\r\nHost: x\r\nContent-Length: 10\r\nConnection: close\r\n\r\nshort", { end: true }),
]);
add("wire: the head of every kind of answer, for GET, HEAD and other methods", [
  create("k", say("x")),
  wait("k", "x"),
  ...["GET", "HEAD", "OPTIONS", "DELETE"].flatMap((m) => [
    { http: `${m} /sessions` },
    { http: `${m} /sessions/k/buffer` },
    { http: `${m} /sessions/k/buffer?strip=1` },
    { http: `${m} /sessions/nope/buffer` },
    { http: `${m} /summary?cwd=<CWD>` },
    { http: `${m} /summary?cwd=/nowhere` },
    { http: `${m} /nothing` },
  ]),
  { http: "GET /sessions/empty/buffer" },
  create("empty", QUIET),
  { http: "GET /sessions/empty/buffer" },
  { http: "HEAD /sessions/empty/buffer" },
]);
// WebSocket handshakes and frames that are about the protocol, not wtx.
const wsRaw = (head) => raw(`GET /?session=nope HTTP/1.1\r\nHost: x\r\n${head}\r\n`);
const KEY = "Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n";
add("wire: WebSocket handshakes server.upgrade takes or not", [
  wsRaw("Upgrade: websocket\r\nConnection: Upgrade\r\n" + KEY + "Sec-WebSocket-Version: 13\r\n"),
  wsRaw("Upgrade: WebSocket\r\nConnection: keep-alive, Upgrade\r\n" + KEY + "Sec-WebSocket-Version: 13\r\n"),
  wsRaw("Upgrade: websocket\r\nConnection: Upgrade\r\n" + KEY + "Sec-WebSocket-Version: 8\r\n"),
  wsRaw("Upgrade: websocket\r\nConnection: Upgrade\r\n" + KEY),
  wsRaw("Upgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: short\r\nSec-WebSocket-Version: 13\r\n"),
  wsRaw("Upgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Version: 13\r\n"),
  wsRaw("Upgrade: websocket\r\n" + KEY + "Sec-WebSocket-Version: 13\r\n"),
  wsRaw("Upgrade: websocket\r\nConnection: Upgrade\r\n" + KEY + "Sec-WebSocket-Version: 13\r\nSec-WebSocket-Extensions: permessage-deflate; client_max_window_bits\r\nSec-WebSocket-Protocol: a, b\r\n"),
  raw("POST /?session=nope HTTP/1.1\r\nHost: x\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n" + KEY + "Sec-WebSocket-Version: 13\r\n\r\n"),
  raw("GET /?session=nope HTTP/1.0\r\nHost: x\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n" + KEY + "Sec-WebSocket-Version: 13\r\n\r\n"),
]);
add("wire: WebSocket frames from the client: ping, fragments, close with a reason", [
  create("k", ECHO),
  wait("k", "ready\r\n"),
  ...attach("?session=k"),
  { recv: "a", until: { quiet: 200 } },
  { send: "a", frame: { opcode: 9, payload: "hi" } },
  { send: "a", frame: { opcode: 1, payload: "ab", fin: false } },
  { send: "a", frame: { opcode: 9, payload: "mid" } },
  { send: "a", frame: { opcode: 0, payload: "c\r" } },
  { recv: "a", until: { text: "0a\r\n" } },
  { send: "a", frame: { opcode: 10, payload: "unasked" } },
  { send: "a", frame: { opcode: 8, payload: "close", code: 4000 } },
  { recv: "a", until: "close" },
  { until: "log", contains: "disconnected" },
  LIST,
]);
add("wire: WebSocket frames the server refuses", [
  create("k", QUIET),
  ...attach("?session=k", "a"),
  { recv: "a", until: { quiet: 200 } },
  { send: "a", hex: "ff", rawFrame: true },
  { send: "a", frame: { opcode: 1, payload: "x", rsv: 4 } },
  { recv: "a", until: "close" },
  ...attach("?session=k", "b"),
  { recv: "b", until: { quiet: 200 } },
  { send: "b", frame: { opcode: 1, hex: "c328" } },
  { recv: "b", until: "close" },
  ...attach("?session=k", "c"),
  { recv: "c", until: { quiet: 200 } },
  { send: "c", frame: { opcode: 3, payload: "x" } },
  { recv: "c", until: "close" },
  ...attach("?session=k", "d"),
  { recv: "d", until: { quiet: 200 } },
  { send: "d", frame: { opcode: 1, payload: "x", unmasked: true } },
  { recv: "d", until: "close" },
  ...attach("?session=k", "e"),
  { recv: "e", until: { quiet: 200 } },
  { send: "e", frame: { opcode: 8, payload: "", code: 999 } },
  { recv: "e", until: "close" },
  { until: "log", contains: "(0 remaining)" },
  LIST,
]);
add("wire: a close reason longer than a close frame holds is cut", [
  { ws: `?cwd=relative-${"x".repeat(150)}` },
  { recv: "a", until: "close" },
  { ws: `?cwd=relative-${"é".repeat(70)}`, name: "b" },
  { recv: "b", until: "close" },
]);
// bun's development mode answers /bun:info itself with its version and the
// system it runs on, in its own names (on arm64 the architecture is "arm",
// on macOS the system's product version, not the kernel's).
add("wire: /bun:info names bun's version and the system", [raw("GET /bun:info HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n"), raw("GET /bun:info HTTP/1.1\r\n" + H)]);
// uWS compares a method's bytes as plain C chars: where char is signed (x64,
// macOS's arm64, Windows) a byte at or above 0x80 ends the method, and bun
// answers 505; where it is unsigned (Linux's arm64), 400.
const latin1Hex = (text) => Buffer.from(text, "latin1").toString("hex");
add("wire: a method with a byte at or above 0x80 (505 or 400, as C's char is signed or not)", [
  { rawHex: latin1Hex("G\u00c3\u00a9T /sessions HTTP/1.1\r\n" + H) },
  { rawHex: latin1Hex("GET\u0080 /sessions HTTP/1.1\r\n" + H) },
  { rawHex: latin1Hex("\u00ffGET /sessions HTTP/1.1\r\n" + H) },
  LIST,
]);

// ═══════════════════════════ POST /sessions/:key ═══════════════════════════

add("create: a session running a command, listed and read back", [
  create("one", say("hello\\n")),
  wait("one", "hello"),
  { http: "GET /sessions/one/buffer" },
  LIST,
]);
add("create: the key is URL-decoded, the buffer route takes it as written", [
  create("a%20b", say("x\\n")),
  { until: "log", contains: "created session a b" },
  { http: "GET /sessions/a%2520b/buffer" },
  { http: "GET /sessions/a b/buffer" },
  { http: "DELETE /sessions/a%2520b" },
  { http: "GET /sessions/a%20b/buffer" },
  { http: "DELETE /sessions/a%20b" },
  LIST,
]);
add("create: a key with UTF-8", [create("%C3%A9t%C3%A9", QUIET), LIST, { http: "DELETE /sessions/%C3%A9t%C3%A9" }]);
add("create: replacing a session kills the old one", [
  create("k", say("first\\n")),
  wait("k", "first"),
  create("k", say("second\\n")),
  wait("k", "second"),
  { http: "GET /sessions/k/buffer" },
  LIST,
]);
add("create: no body runs $SHELL in the server's directory", [{ http: "POST /sessions/sh" }, wait("sh", SHELL_LINE), { http: "GET /sessions/sh/buffer" }, LIST], { shell: true, skip: { win32: "$SHELL is a #! script, which Windows does not start" } });
add("create: a body that is not JSON counts as none", [{ http: "POST /sessions/sh", body: "hello" }, wait("sh", SHELL_LINE), LIST], { shell: true, skip: { win32: "$SHELL is a #! script, which Windows does not start" } });
add("create: an empty cmd, or one that is not a list, runs $SHELL", [
  { http: "POST /sessions/a", body: { cmd: [] } },
  { http: "POST /sessions/b", body: { cmd: "ls" } },
  { http: "POST /sessions/c", body: [] },
  { http: "POST /sessions/d", body: 7 },
  wait("a", SHELL_LINE),
  wait("b", SHELL_LINE),
  wait("c", SHELL_LINE),
  wait("d", SHELL_LINE),
  LIST,
], { shell: true, skip: { win32: "$SHELL is a #! script, which Windows does not start" } });
add("create: without SHELL it runs bash", [{ http: "POST /sessions/b" }], { env: { SHELL: null }, skip: { win32: "there is no bash on PATH for bun-pty on Windows" } });
add("create: a body of null takes the defaults", [{ http: "POST /sessions/k", body: "null" }, wait("k", SHELL_LINE), LIST], { shell: true, skip: { win32: "$SHELL is a #! script, which Windows does not start" } });
add("create: a command that does not exist answers 500", [{ http: "POST /sessions/k", body: { cmd: ["<ROOT>/no-such-program"] } }, LIST]);
add("create: cols and rows are clamped to 10 and 2", [create("k", QUIET, { cols: 3, rows: 1 }), LIST]);
add("create: cols and rows as given", [create("k", "process.stdout.write(process.stdout.columns + 'x' + process.stdout.rows + '\\n')", { cols: 132, rows: 43 }), wait("k", "\r\n"), { http: "GET /sessions/k/buffer" }, LIST]);
add("create: cols and rows that are strings of digits", [create("k", QUIET, { cols: "100", rows: "30" }), LIST]);
add("create: cols and rows with a fraction", [create("k", "process.stdout.write(process.stdout.columns + 'x' + process.stdout.rows + '\\n')", { cols: 100.7, rows: 30.2 }), wait("k", "\r\n"), { http: "GET /sessions/k/buffer" }, LIST]);
add("create: cols that is not a number is refused (400)", [create("k", QUIET, { cols: "abc" }), LIST]);
add("create: rows that a PTY cannot have are refused (400)", [create("k", QUIET, { rows: 65536 }), create("k", QUIET, { rows: { n: 1 } }), LIST]);
add("create: cwd that does not exist is made", [create("k", QUIET, { cwd: "<CWD>/made/here" }), LIST], { after: ["ls -R made"] });
add("create: cwd with backslashes", [create("k", "process.stdout.write(process.cwd() + '.')", { cwd: "<CWD>\\sub" }), wait("k", "sub."), LIST], { after: ["ls"] });
add("create: cwd from WTX_DEFAULT_CWD", [create("k", "process.stdout.write(process.cwd() + '.')"), wait("k", "dflt."), LIST], { env: { WTX_DEFAULT_CWD: "<ROOT>/dflt" }, after: ['ls "<ROOT>/dflt" > /dev/null && echo made'] });
add("create: cwd ending in /.. is taken", [create("k", QUIET, { cwd: "<CWD>/.." }), LIST]);
add("create: cwd refused (relative, /../, empty, 0)", [
  create("k", QUIET, { cwd: "relative/dir" }),
  create("k", QUIET, { cwd: "<CWD>/../x" }),
  create("k", QUIET, { cwd: "" }),
  create("k", QUIET, { cwd: 0 }),
  create("k", QUIET, { cwd: "C:relative" }),
  LIST,
]);

// What JavaScript itself says, where the TypeScript passes its words on.
add("create: a cmd with items that are not strings answers 400", [
  { http: "POST /sessions/a", body: { cmd: [1, "x"] } },
  { http: "POST /sessions/b", body: { cmd: [null] } },
  { http: "POST /sessions/c", body: { cmd: [{ n: 1 }, ["y"], null, true] } },
  { http: "POST /sessions/d", body: { cmd: ["/bin/sh", 2] } },
  { http: "POST /sessions/e", body: { cmd: [["/bin/sh", "-c"], "exit"] } },
  { http: "POST /sessions/f", body: { cmd: [[]] } },
  { http: "POST /sessions/g", body: { cmd: [{ length: 0 }] } },
  { http: "POST /sessions/h", body: '{"cmd":[{"toString":1}],"cols":"x"}' },
  { http: "POST /sessions/i", body: { cmd: "/bin/sh" } },
  LIST,
]);
add("create: values JavaScript cannot make a number of answer 500", [
  { http: "POST /sessions/a", body: '{"cols":{"toString":1}}' },
  { http: "POST /sessions/b", body: '{"cols":"x","rows":[{"toString":1}]}' },
  { http: "POST /sessions/c", body: '{"cols":{"valueOf":1},"rows":5}' },
  { http: "POST /sessions/d", body: '{"cols":[[[7]]],"rows":[null]}' },
  LIST,
]);
// JSON nested deep. JSON.parse reads any depth; JSON.stringify writes
// arrays and objects 40000 deep, one more is a RangeError, which the
// server's error handler answers (500). String() of arrays (Number() of
// cols) goes about 4250 deep, as far as the stack lets JavaScriptCore go
// (rs/src/js.rs: JOIN_DEPTH_CREATE): 3000 and 100000 are well either side.
const nested = (depth, inner = "") => `{[*${depth}}${inner}{]*${depth}}`;
/** The length of a text with nested() in it, as the driver sends it. */
const sentLength = (text) => text.replace(/\{[[\]]\*([0-9]+)\}/g, (_, count) => "x".repeat(Number(count))).length;
const QUIET_CMD = JSON.stringify(bunScript(QUIET));
add("create: JSON nested deeper than JavaScript writes it", [
  { http: "POST /sessions/a", body: `{"x":${nested(3000)},"cmd":${QUIET_CMD}}` },
  { http: "POST /sessions/b", body: `{"x":${nested(100000)},"cmd":${QUIET_CMD}}` },
  { http: "POST /sessions/c", body: `{"cols":${nested(3000, "7")},"cmd":${QUIET_CMD}}` },
  { http: "POST /sessions/d", body: `{"cols":${nested(100000, "7")},"cmd":${QUIET_CMD}}` },
  { http: "POST /sessions/e", body: `{"cmd":${nested(40000, '"x"')}}` },
  { http: "POST /sessions/f", body: `{"cmd":${nested(40001, '"x"')}}` },
  { http: "POST /sessions/g", body: `{"cmd":${QUIET_CMD},"cwd":{"a":${nested(39999)}}}` },
  { http: "POST /sessions/h", body: `{"cmd":${QUIET_CMD},"cwd":{"a":${nested(40000)}}}` },
  LIST,
]);
add("create: a cwd that is not a string answers 400, as one mkdir cannot make does", [
  create("a", QUIET, { cwd: 5 }),
  create("b", QUIET, { cwd: true }),
  create("c", QUIET, { cwd: { p: "/x" } }),
  create("d", QUIET, { cwd: ["/x"] }),
  create("e", QUIET, { cwd: false }),
  create("f", QUIET, { cwd: "<CWD>/afile/sub" }),
  create("g", QUIET, { cwd: "<CWD>/afile/" }),
  create("h", QUIET, { cwd: "<CWD>/nul\u0000here" }),
  create("i", QUIET, { cwd: "<CWD>/" + "n".repeat(300) }),
  create("j", QUIET, { cwd: { replace: 1 } }),
  create("k", QUIET, { cwd: "" }),
  create("l", QUIET, { cwd: null }),
  LIST,
], { setup: ["echo x > afile"], after: ["ls"] });
add("create: sizes as Number() reads them", [
  ...[["0x10", 5], [" 12 ", "\t7\n"], ["1e3", "4.5e1"], [[50], [8]], [true, true], ["", null], [-5, -1], [1e-7, 0.5], ["Infinity", 3], [1e400, 3], ["12abc", 3], [[], [[]]], [[1, 2], 3], [{}, 3]].map(([cols, rows], i) => create(`s${i}`, QUIET, { cols, rows })),
  LIST,
]);
// A program the system cannot run though it is there (a directory, a script
// whose interpreter is missing) makes bun-pty's forked child abort, and the
// session's output is then bun's crash report, which differs from run to run:
// no case runs one.
add("create: strings with a lone surrogate, a NUL, or an empty program", [
  { http: "POST /sessions/n", body: '{"cmd":["/bin/sh","-c","exit","c\\u0000d"]}' },
  { http: "POST /sessions/e", body: '{"cmd":["","x"]}' },
  { http: "POST /sessions/k", body: '{"cmd":["/bin/sh","-c","printf \'%s|\' \\"$@\\"; printf .; sleep 30","sh","a\\ud800b",""],"cwd":"<CWD>/d\\udc00"}' },
  wait("k", "."),
  { http: "GET /sessions/k/buffer" },
  LIST,
], { skip: { win32: "no /bin/sh" } });
add("ws: pong for t of every JSON type", [
  create("k", QUIET),
  ...attach("?session=k"),
  { recv: "a", until: { quiet: 200 } },
  ...['{"b":1,"2":0,"1":5,"a":[]}', "1.50", "-0", "1e400", "12345678901234567890", "0.1", "1e21", "1e-7", '"\\ud800"', '"\\u2028x"', "[]", "{}", "false", '"é\\n"', '{"__proto__":1}', '{"a":1,"a":2}'].map((t) => ({ send: "a", text: `{"type":"ping","t":${t}}` })),
  { recv: "a", until: { quiet: 300 } },
]);
add("ws: resize messages with sizes of every JSON type", [
  create("k", "const s = () => process.stdout.write('size ' + process.stdout.columns + 'x' + process.stdout.rows + '\\n'); process.stdout.on('resize', s); s()"),
  wait("k", "size 80x24\r\n"),
  ...attach("?session=k"),
  { recv: "a", until: { type: "size" } },
  { send: "a", text: '{"type":"resize","cols":[50],"rows":"0x10"}' },
  { recv: "a", until: { text: "size 50x16\r\n" } },
  { send: "a", text: '{"type":"resize","cols":"1e2","rows":" 20 "}' },
  { recv: "a", until: { text: "size 100x20\r\n" } },
  { send: "a", text: '{"type":"resize","cols":{},"rows":5}' },
  { send: "a", text: '{"type":"resize","cols":true,"rows":true}' },
  { recv: "a", until: { text: "size 10x2\r\n" } },
  { send: "a", text: '{"type":"resize","cols":"Infinity","rows":30}' },
  { recv: "a", until: { quiet: 300 } },
  LIST,
], { skip: { win32: "a program under ConPTY sees no resize" } });

// ═══════════════════════════ input, delete, buffer ═══════════════════════════

add("input: a body is typed into the session, ?cr=1 adds a carriage return", [
  create("k", ECHO),
  wait("k", "ready\r\n"),
  { http: "POST /sessions/k/input", body: "hello" },
  { http: "POST /sessions/k/input?cr=1", body: " world" },
  wait("k", "0a\r\n"),
  { http: "POST /sessions/k/input?cr=yes", body: "x" },
  { http: "POST /sessions/k/input", body: "\r" },
  wait("k", "got 780a\r\n"),
  { http: "GET /sessions/k/buffer" },
]);
add("input: bytes that are not UTF-8 arrive as U+FFFD", [
  create("k", RAW),
  wait("k", "ready\r\n"),
  { http: "POST /sessions/k/input", bodyHex: "61ff62c3" },
  wait("k", "bd\r\n"),
  { http: "GET /sessions/k/buffer" },
]);
add("delete: kills the session and forgets it", [
  create("k", say("x")),
  wait("k", "x"),
  { http: "DELETE /sessions/k" },
  { until: "log", contains: "PTY exited" },
  LIST,
  { http: "DELETE /sessions/k" },
]);
add("buffer: raw bytes, colours and CR LF", [create("k", say("a\\x1b[31mred\\x1b[0m\\tb\\n\\u00e9\\u2500\\n")), wait("k", "\u2500\r\n"), { http: "GET /sessions/k/buffer" }, { http: "GET /sessions/k/buffer?strip=0" }, { http: "GET /sessions/k/buffer?tail=0" }, { http: "GET /sessions/k/buffer?tail=-3" }, { http: "GET /sessions/k/buffer?tail=abc" }]);
const SCREEN = say("one\\ntwo \\x1b[1mbold\\x1b[0m\\nabc\\rX\\nfour   \\n\\n\\n");
add("buffer: the screen as text (?strip=1, tail, offset)", [
  create("k", SCREEN),
  wait("k", "four   \r\n\r\n\r\n"),
  { http: "GET /sessions/k/buffer?strip=1" },
  { http: "GET /sessions/k/buffer?tail=2" },
  { http: "GET /sessions/k/buffer?tail=2x" },
  { http: "GET /sessions/k/buffer?offset=1" },
  { http: "GET /sessions/k/buffer?tail=1&offset=2" },
  { http: "GET /sessions/k/buffer?offset=99" },
  { http: "GET /sessions/k/buffer?strip=1&tail=99" },
]);
add("buffer: a line longer than the terminal wraps on the screen", [create("k", say("0123456789abcdefghij\\n"), { cols: 10, rows: 5 }), wait("k", "j\r\n"), { http: "GET /sessions/k/buffer?strip=1" }]);

// The screen as @xterm/headless renders it, for output that moves the cursor.
const screen = (name, text, o = {}) =>
  add(`screen: ${name}`, [create("k", say(text + "§"), { cols: o.cols ?? 20, rows: o.rows ?? 5 }), wait("k", "§"), { http: "GET /sessions/k/buffer?strip=1" }, { http: "GET /sessions/k/buffer?tail=2" }, { http: "GET /sessions/k/buffer?tail=1&offset=1" }, { http: `GET /summary?cwd=<CWD>` }]);
screen("cursor movement and erasing", "one\\ntwo\\x1b[2;2HXY\\x1b[K\\x1b[1;10Hfar\\x1b[3B\\x1b[5Dleft\\x1b[1G\\x1b[1@<\\x1b[2P\\n");
screen("clearing the screen", "old\\nlines\\x1b[2J\\x1b[Hnew\\x1b[3;1Hthird\\n");
screen("the alternate screen", "main\\n\\x1b[?1049halt screen\\x1b[2;3Hhere\\n");
screen("leaving the alternate screen", "main\\n\\x1b[?1049halt\\x1b[?1049lback\\n");
screen("a scroll region", "1\\n2\\n3\\n4\\x1b[2;4r\\x1b[4;1H\\nA\\nB\\x1b[r\\x1b[1;1H\\x1bM\\x1bMtop\\n");
screen("DEC line drawing", "\\x1b(0lqqk\\nx  x\\nmqqj\\x1b(B ok\\n");
screen("tabs, backspace and wrapping", "a\\tb\\tc\\x08\\x08X\\n" + "w".repeat(45) + "\\x1b[?7l" + "n".repeat(30) + "\\x1b[?7h\\n");
screen("insert mode and deleting lines", "abc\\x1b[4h\\x1b[1GZ\\x1b[4l\\nl2\\nl3\\x1b[2;1H\\x1b[M\\x1b[L\\n");
screen("a full reset and DECALN", "gone\\x1bc\\x1b#8\\x1b[3;3Hz\\n");
screen("a progress bar redrawn with carriage returns", "[    ] 0%\\r[=   ] 25%\\r[==  ] 50%\\r[====] 100%\\ndone\\n");
screen("more lines than the screen, read by tail and offset", Array.from({ length: 30 }, (_, i) => `line ${i}`).join("\\n") + "\\n");
screen("wide characters at the edge", "abcdefghijklmnopqrs日本\\n😀😀😀😀😀😀😀😀😀😀x\\n", { cols: 20 });
screen("a fractional size", "0123456789abcdefghijkl\\n", { cols: 10.7, rows: 3.5 });

// ═══════════════════════════ git ═══════════════════════════

// GIT_CEILING_DIRECTORIES: "not a repository" must not find one above the case.
const GIT_ENV = { GIT_CEILING_DIRECTORIES: "<ROOT>", GIT_CONFIG_NOSYSTEM: "1", GIT_AUTHOR_NAME: "p", GIT_AUTHOR_EMAIL: "p@example.test", GIT_COMMITTER_NAME: "p", GIT_COMMITTER_EMAIL: "p@example.test", GIT_AUTHOR_DATE: "2026-01-01T00:00:00Z", GIT_COMMITTER_DATE: "2026-01-01T00:00:00Z" };
const REPO = ["git init -q -b main repo", "cd repo && echo a > a && echo b > b && git add a b && git commit -q -m one"];
const gitCase = (name, setup, cwd = "<CWD>/repo") =>
  add(`git: ${name}`, [create("g", QUIET, { cwd }), { http: "GET /sessions/g/git" }], { env: GIT_ENV, setup });
gitCase("a clean repository", REPO);
gitCase("staged, changed and untracked files", [...REPO, "cd repo && echo new > c && git add c && echo more >> b && echo u > untracked"]);
gitCase("a file changed only in the worktree, first in the list", [...REPO, "cd repo && echo more >> a"]);
gitCase("a deleted file and a rename", [...REPO, "cd repo && git rm -q b && git mv a moved"]);
gitCase("not a repository", []);
gitCase("ahead of and behind its upstream", [
  "git init -q --bare -b main store.git",
  "git clone -q store.git repo 2> /dev/null && cd repo && echo a > a && git add a && git commit -q -m one && git push -q -u origin main 2> /dev/null",
  "git clone -q store.git other 2> /dev/null && cd other && echo o > o && git add o && git commit -q -m theirs && git push -q origin main 2> /dev/null",
  "cd repo && echo m > m && git add m && git commit -q -m mine && git commit -q --allow-empty -m mine2 && git fetch -q",
]);
gitCase("a detached HEAD", [...REPO, "cd repo && git checkout -q --detach"]);

// ═══════════════════════════ /summary and /status ═══════════════════════════

const summary = (name, text, o = {}) =>
  add(`summary: ${name}`, [create("k", say(text), { cwd: o.cwd || "<CWD>" }), wait("k", o.marker || "§"), { http: `GET /summary?cwd=${o.query || "<CWD>"}` }]);
summary("the last line asks a question", "⏺ Shall I go on?§\\n");
summary("a recap line", "※ recap: all done (disable recaps in /config)§\\n");
summary("running, esc to interrupt", "✻ Thinking… (esc to interrupt)§\\n");
summary("time worked", "✻ Worked for 2m 5s§\\n");
summary("an error line", "Error: it failed§\\n");
summary("only the last line counts", "⏺ Shall I go on?\\nplain§\\n");
summary("a session in a directory below", "x§\\n", { cwd: "<CWD>/below" });
summary("a directory that only starts like the session's", "x§\\n", { cwd: "<CWD>/below", query: "<CWD>/bel" });
add("status: active, closed, and a repository whose name only starts the same", [
  create("k", QUIET, { cwd: "<ROOT>/repos/me/proj/sub" }),
  { http: "GET /status/me/proj" },
  { http: "GET /status/me/pro" },
  { http: "GET /status/me/other" },
  { http: "GET /status/me/proj%20x" },
], { env: { WTX_REPO_BASE: "<ROOT>/repos" } });
add("status: WTX_REPO_BASE from .env in the working directory (bun loads it)", [create("k", QUIET, { cwd: "<ROOT>/repos/me/proj" }), { http: "GET /status/me/proj" }], { files: { ".env": "WTX_REPO_BASE=<ROOT>/repos\n" } });
add("status: .env.local and the variable itself, which wins", [{ http: "GET /status/me/proj" }], { files: { ".env.local": "WTX_REPO_BASE=<ROOT>/from-file\n" }, env: { WTX_REPO_BASE: "" } });

// ═══════════════════════════ access key ═══════════════════════════

// A client from another address than 127.0.0.1: 127.0.0.2, or on macOS
// (whose loopback has no other) the machine's own address on another
// interface (rs/parity/drive.mjs: source()).
const OTHER = { from: "<OTHER>" };
add("access: with a key, a client from another address needs it", [
  { http: "GET /sessions", ...OTHER },
  { http: "GET /sessions", ...OTHER, headers: { Authorization: "Bearer sekrit" } },
  { http: "GET /sessions?key=sekrit", ...OTHER },
  { http: "GET /sessions?key=wrong", ...OTHER },
  { http: "GET /sessions?key=sekrit", ...OTHER, headers: { Authorization: "Bearer wrong" } },
  { http: "GET /sessions?key=sekrit", ...OTHER, headers: { Authorization: "bearer sekrit" } },
  { http: "GET /sessions", ...OTHER, headers: { Authorization: "Basic sekrit" } },
  { http: "GET /sessions" },
  { http: "GET /nothing", ...OTHER },
], { env: { TERMINAL_ACCESS_KEY: "sekrit" } });
add("access: without a key nothing is checked", [{ http: "GET /sessions", ...OTHER }], {});
add("access: the key from .env", [{ http: "GET /sessions", ...OTHER }, { http: "GET /sessions?key=from-file", ...OTHER }], { files: { ".env": "TERMINAL_ACCESS_KEY=from-file\n" } });
add("access: a WebSocket from another address without the key", [{ ws: "?session=x", ...OTHER }, { ws: "?session=x&key=sekrit", name: "b", ...OTHER }, { recv: "b", until: "close" }], { env: { TERMINAL_ACCESS_KEY: "sekrit" } });

// ═══════════════════════════ WebSocket ═══════════════════════════

const NO_SH = { win32: "$SHELL is a #! script, which Windows does not start" };
add("ws: attach by directory starts $SHELL there", [...attach(), { recv: "a", until: { text: "fake shell" } }, LIST], { shell: true, skip: NO_SH });
add("ws: a second client gets the replay", [...attach(), { recv: "a", until: { text: "fake shell" } }, ...attach("?cwd=<CWD>", "b"), { recv: "b", until: { quiet: 300 } }, LIST], { shell: true, skip: NO_SH });
add("ws: refused directories (missing, relative, /../)", [
  { ws: "" }, { recv: "a", until: "close" },
  { ws: "?cwd=", name: "b" }, { recv: "b", until: "close" },
  { ws: "?cwd=rel", name: "c" }, { recv: "c", until: "close" },
  { ws: "?cwd=<CWD>/../x", name: "d" }, { recv: "d", until: "close" },
  LIST,
]);
add("ws: a directory that does not exist is made", [...attach("?cwd=<CWD>/new/dir"), { recv: "a", until: { text: "fake shell" } }], { shell: true, skip: NO_SH, after: ["ls -R new"] });
add("ws: any path takes a WebSocket", [...attach("?cwd=<CWD>").map((s) => (s.ws !== undefined ? { ...s, path: "/some/where" } : s)), { recv: "a", until: { text: "fake shell" } }], { shell: true, skip: NO_SH });
add("ws: an unknown session", [{ ws: "?session=nope" }, { recv: "a", until: "close" }, LIST]);
add("ws: an empty session name attaches by directory", [...attach("?session=&cwd=<CWD>"), { recv: "a", until: { text: "fake shell" } }], { shell: true, skip: NO_SH });
add("ws: attach to a named session, whatever its directory", [create("k", say("named\\n")), wait("k", "named\r\n"), ...attach("?session=k&cwd=rel"), { recv: "a", until: { quiet: 300 } }, LIST]);
add("ws: cols and rows from the query, clamped", [...attach("?cwd=<CWD>&cols=4&rows=1"), { recv: "a", until: { text: "fake shell" } }, { send: "a", text: "size\r" }, { recv: "a", until: { text: "size 2 10" } }, LIST], { shell: true, skip: NO_SH });
// Refused before anything is made (until wtx 0.3.4 this ended the server).
add("ws: cols that is not a number is refused, and the server keeps running", [
  { ws: "?cwd=<CWD>/never&cols=abc" },
  { recv: "a", until: "close" },
  { ws: "?cwd=<CWD>&rows=", name: "b" },
  { recv: "b", until: "close" },
  { ws: "?cwd=<CWD>&cols=2147483648", name: "c" },
  { recv: "c", until: "close" },
  LIST,
], { after: ["ls"] });
add("ws: a $SHELL that cannot be started is said, and the server keeps running", [{ ws: "?cwd=<CWD>" }, { recv: "a", until: "close" }, LIST], { env: { SHELL: "<ROOT>/no-such-shell" } });
add("ws: ping with and without t", [
  create("k", QUIET),
  ...attach("?session=k"),
  { recv: "a", until: { quiet: 200 } },
  { send: "a", text: '{"type":"ping","t":42}' },
  { send: "a", text: '{"type":"ping","t":"x","more":1}' },
  { send: "a", text: '{"type":"ping","t":null}' },
  { send: "a", text: '{"type":"ping","t":[1.50,{"b":1,"a":2}]}' },
  { send: "a", text: '{"type":"ping"}' },
  { recv: "a", until: { quiet: 300 } },
]);
add("ws: text, JSON of other types and binary frames are typed into the session", [
  create("k", RAW),
  wait("k", "ready\r\n"),
  ...attach("?session=k"),
  { recv: "a", until: { quiet: 200 } },
  { send: "a", text: "abc" },
  { recv: "a", until: { text: "got 616263\r\n" } },
  { send: "a", text: '{"type":"other"}' },
  { recv: "a", until: { text: "7d\r\n" } },
  { send: "a", text: '{"type":"resize","cols":0,"rows":5}' },
  { recv: "a", until: { text: "7d\r\n" } },
  { send: "a", binary: "xyz" },
  { recv: "a", until: { text: "got 78797a\r\n" } },
  { send: "a", hex: "61ff62" },
  { recv: "a", until: { text: "62\r\n" } },
  { send: "a", text: "not json {" },
  { recv: "a", until: { text: "7b\r\n" } },
]);
{
  // What the session is sent, and how much it has been sent by then.
  const texts = [nested(3000), `{"type":"ping","t":${nested(39999)}}`, `{"type":"ping","t":${nested(40000)}}`, `{"type":"resize","cols":${nested(100000, "50")},"rows":5}`];
  const typed = (n) => ({ recv: "a", until: { text: `typed ${[0, 2, 3].slice(0, n).reduce((sum, i) => sum + sentLength(texts[i]), 0)}\r\n` } });
  add("ws: JSON nested deeper than JavaScript writes it is typed into the session, as what throws is", [
    create("k", "process.stdin.setRawMode(true); let n = 0, t; process.stdin.on('data', (d) => { n += d.length; clearTimeout(t); t = setTimeout(() => process.stdout.write('typed ' + n + '\\n'), 300) }); process.stdout.write('ready\\n')"),
    wait("k", "ready\r\n"),
    ...attach("?session=k"),
    { recv: "a", until: { quiet: 200 } },
    // An array: typed.
    { send: "a", text: texts[0] },
    typed(1),
    // A pong whose t is 39999 deep (40000 with the message around it).
    { send: "a", text: texts[1] },
    { recv: "a", until: { type: "pong" } },
    // One deeper throws: typed.
    { send: "a", text: texts[2] },
    typed(2),
    // Number() of arrays this deep throws: typed.
    { send: "a", text: texts[3] },
    typed(3),
  ]);
}
add("ws: closing a client leaves the session running", [create("k", QUIET), ...attach("?session=k"), { close: "a" }, { until: "log", contains: "disconnected" }, LIST]);
add("ws: output reaches every client, after the replay", [
  create("k", ECHO),
  wait("k", "ready\r\n"),
  ...attach("?session=k"),
  ...attach("?session=k", "b"),
  { recv: "a", until: { quiet: 200 } },
  { recv: "b", until: { quiet: 200 } },
  { http: "POST /sessions/k/input?cr=1", body: "hi" },
  { recv: "a", until: { text: "0a\r\n" } },
  { recv: "b", until: { text: "0a\r\n" } },
]);

// ═══════════════════════════ size ═══════════════════════════

// bun prints its terminal's size at the start and whenever it changes (the
// `resize` event; at SIGWINCH, process.stdout.columns is still the old size).
const SIZE = "const s = () => process.stdout.write('size ' + process.stdout.columns + 'x' + process.stdout.rows + '\\n'); process.stdout.on('resize', s); s()";
const NO_RESIZE = { win32: "a program under ConPTY sees no resize (bun's resize event does not fire), so the case waits out its timeouts and its program's life, and what it shows depends on timing" };
add("size: the smallest of the clients, told to each", [
  create("k", SIZE, { cols: 120, rows: 40 }),
  wait("k", "size 120x40\r\n"),
  ...attach("?session=k&cols=100&rows=50"),
  { recv: "a", until: { type: "size" } },
  { recv: "a", until: { text: "size 100x50\r\n" } },
  ...attach("?session=k&cols=150&rows=30", "b"),
  { recv: "b", until: { type: "size" } },
  { recv: "a", until: { text: "size 100x30\r\n" } },
  { recv: "b", until: { text: "size 100x30\r\n" } },
  LIST,
], { skip: NO_RESIZE });
add("size: resize messages, clamped and floored; the last client's size stays", [
  create("k", SIZE),
  wait("k", "size 80x24\r\n"),
  ...attach("?session=k"),
  { recv: "a", until: { type: "size" } },
  { send: "a", text: '{"type":"resize","cols":"90","rows":20.9}' },
  { recv: "a", until: { text: "size 90x20\r\n" } },
  { send: "a", text: '{"type":"resize","cols":1,"rows":1}' },
  { recv: "a", until: { text: "size 10x2\r\n" } },
  { send: "a", text: '{"type":"resize","cols":"x","rows":5}' },
  { recv: "a", until: { quiet: 300 } },
  { close: "a" },
  { until: "log", contains: "disconnected" },
  LIST,
], { skip: NO_RESIZE });
add("size: a client leaving lets the others grow", [
  create("k", SIZE),
  wait("k", "size 80x24\r\n"),
  ...attach("?session=k&cols=100&rows=30"),
  { recv: "a", until: { text: "size 100x30\r\n" } },
  ...attach("?session=k&cols=60&rows=20", "b"),
  { recv: "a", until: { text: "size 60x20\r\n" } },
  { recv: "b", until: { text: "size 60x20\r\n" } },
  { close: "b" },
  { recv: "a", until: { text: "size 100x30\r\n" } },
  LIST,
], { skip: NO_RESIZE });

// ═══════════════════════════ OSC 7, queries, exit ═══════════════════════════

add("osc7: a shell reporting its directory moves the session", [
  ...attach(),
  { recv: "a", until: { text: "fake shell" } },
  { send: "a", text: "osc7 /some/where\r" },
  { recv: "a", until: { type: "cwd" } },
  { send: "a", text: "osc7 /some/where\r" },
  { recv: "a", until: { text: "where\u0007" } },
  { send: "a", text: "osc7st /p%C3%A4th%20x\r" },
  { recv: "a", until: { type: "cwd" } },
  { send: "a", text: "osc7 /bad%E0\r" },
  { recv: "a", until: { type: "cwd" } },
  LIST,
  { http: "GET /summary?cwd=/some" },
  { http: "GET /summary?cwd=/bad%25E0" },
], { shell: true, skip: NO_SH });
add("osc7: of two in one chunk, only the first counts", [
  create("k", say("\\x1b]7;file://h/one\\x07\\x1b]7;file://h/two\\x07.\\n")),
  wait("k", ".\r\n"),
  LIST,
]);
add("osc7: an OSC 7 without a path, or not ended, moves nothing", [
  create("k", say("\\x1b]7;file://host\\x07\\x1b]7;file://host/x\\n")),
  wait("k", "/x\r\n"),
  LIST,
]);
add("query: device attributes and cursor position are answered by the server", [
  create("k", "process.stdin.setRawMode(true); let got = ''; process.stdin.on('data', (d) => { got += Buffer.from(d).toString('hex') }); setTimeout(() => process.stdout.write('\\x1b[c'), 100); setTimeout(() => process.stdout.write('\\x1b[6n'), 400); setTimeout(() => process.stdout.write('\\x1b[0c\\x1b[6n'), 700); setTimeout(() => process.stdout.write('answers ' + got + '\\n'), 1200)"),
  wait("k", "\r\n"),
  { http: "GET /sessions/k/buffer" },
]);
add("exit: a session that ends says so, and stays listed", [
  create("k", "", { cmd: [BUN, "-e", "console.log('bye')"] }),
  { until: "log", contains: "PTY exited" },
  { http: "GET /sessions/k/buffer" },
  LIST,
  ...attach("?session=k"),
  { recv: "a", until: { quiet: 300 } },
  { http: "DELETE /sessions/k" },
  { recv: "a", until: { quiet: 300 } },
  LIST,
]);
add("exit: attaching by directory to a session that ended starts a new one", [
  ...attach(),
  { recv: "a", until: { text: "fake shell" } },
  { send: "a", text: "exit\r" },
  { recv: "a", until: { text: "[session ended]\u001b[0m\r\n" } },
  ...attach("?cwd=<CWD>", "b"),
  { recv: "b", until: { text: "fake shell" } },
  LIST,
], { shell: true, skip: NO_SH });
add("exit: deleting a session tells its clients", [create("k", QUIET), ...attach("?session=k"), { recv: "a", until: { quiet: 200 } }, { http: "DELETE /sessions/k" }, { recv: "a", until: { text: "[session ended]\u001b[0m\r\n" } }, LIST]);

// ═══════════════════════════ the session's environment ═══════════════════════════

// wtx passes a session only the variables of an allow-list (scrubSecrets), and
// bun-pty (0.5 and later) starts the program with that and nothing else. (0.4
// started it with the server's real environment, the one it was started with,
// and added the allowed ones on top: so every variable of that reached it.)
// What bun read from .env is in process.env, which the list is applied to: of
// a .env only the allowed names reach a session. /usr/bin/env through sh shows
// what the program got.
//
// It turns the terminal's ONLCR off first (stty -onlcr: a line ends in LF, not
// CR LF), here and in RAWENV below. With it on, macOS's line discipline writes
// one CR more ("\r\r\n") where its output queue fills up at a line's end: it
// has put the CR there, cannot put the LF, and puts both again once the reader
// has drained the queue. Whether that happens depends on how quickly bun-pty
// reads, and a few KB of variables are enough (the env: cases differed so, at
// LANG=, once on each side). These cases are about the environment; the CR LF
// of a terminal is shown by the buffer: and create: cases.
//
// And it waits a moment before it writes, as RAWENV does: bun-pty 0.4.8 read
// the PTY already in its constructor, before wtx could listen for the data,
// and fired what it got there to no one, so a program that wrote at once now
// and then lost all it wrote (on Linux, 6 spawns at once: 3 of 1200 spawns of
// this program without the sleep, all of whose output had been fired before a
// listener was there, against 0 of 1200 with it; an env: case differed so
// once, its buffer empty on the TypeScript side). bun-pty 0.6.1 and later
// keep that output for the first listener; the wait stays.
const ENV_DUMP = ["/bin/sh", "-c", "sleep 0.3; stty -onlcr; env | LC_ALL=C sort | grep -v -e '^_=' -e '^SHLVL=' -e '^PWD=' -e '^OLDPWD='; echo END; exec sleep 30"];
const NO_BIN_SH = { win32: "there is no /bin/sh for bun-pty to start on Windows" };
const envCase = (name, o) => add(`env: ${name}`, [{ http: "POST /sessions/k", body: { cmd: ENV_DUMP } }, wait("k", "END\n"), { http: "GET /sessions/k/buffer" }], { skip: NO_BIN_SH, ...o });
envCase("only the allowed variables of the server reach a session, wtx's own on top", {
  env: {
    OPENAI_API_KEY: "dummy-secret",
    AWS_SECRET_ACCESS_KEY: "dummy",
    TERMINAL_ACCESS_KEY: "dummy-key",
    MY_TOKEN: "x",
    EDITOR: "vi",
    LC_PARITY: "ok",
    XDG_PARITY: "ok",
    GIT_PARITY: "ok",
    SSH_PARITY: "ok",
    TERMINFO_DIRS: "ok",
    GH_TOKEN: "passes",
    TERM: "dumb",
    COLORTERM: "no",
    HOST: "elsewhere",
    LANG: "fr_FR.UTF-8",
    PROMPT_COMMAND: "echo mine",
    ZDOTDIR: "<ROOT>/zdot",
    lc_lower: "dropped",
  },
});
envCase("what bun loads from .env does not reach a session, but for names on the allow-list", { files: { ".env": "PARITY_SECRET=from-env-file\nLC_FROM_FILE=passes\n" } });
envCase("PROMPT_COMMAND without one of the server's", { env: { PROMPT_COMMAND: null } });
// bun raises its own soft limit of open files when it starts (to the hard
// one, at most 2^20; on macOS, whose hard limit is usually unlimited, the
// system may refuse that), and a session's program inherits the limits.
add("env: a session has the server's limits of open files", [{ http: "POST /sessions/k", body: { cmd: ["/bin/sh", "-c", "sleep 0.3; stty -onlcr; ulimit -Sn; ulimit -Hn; echo END; exec sleep 30"] } }, wait("k", "END\n"), { http: "GET /sessions/k/buffer" }], { skip: NO_BIN_SH });

// ═══════════════════════════ an independent verifier's cases (v-) ═══════════════════════════

// Written by the port's verifier, aimed at what the cases above may have
// missed; here as they ran, except where said. Start-ups that end at
// Bun.serve (TERMINAL_WS_PORT=99999) run with the runner's own streams
// (PARITY_DIRECT, see rs/parity/drive.mjs): a terminal, stdin.
const NO_WIN = { win32: "POSIX paths, a #! script and /bin/sh" };
const DEAD = { TERMINAL_WS_PORT: "99999" };
const direct = (name, o = {}) => add(name, [], { ...o, env: { ...DEAD, PARITY_DIRECT: "1", ...(o.env || {}) } });

// ── the runtime the binary hands wtx.mjs to: as the system starts wtx.mjs ──
// The TypeScript's side is wtx.mjs itself, as npm installs it (PARITY_AS_SCRIPT),
// so that `env` looks for bun on the server's PATH (PARITY_PATH; the setup
// lines keep the runner's, and {PATH} in it stands for that).
const asScript = (name, o) => direct(`v-path: ${name}`, { ...o, env: { PARITY_AS_SCRIPT: "1", ...o.env, ...(o.noStandIn ? { PARITY_STAND_IN_CANNOT_RUN: o.noStandIn } : {}) }, skip: NO_WIN });
const NO_BUN = "there is no bun on the server's PATH";
const nodeOnly = ['mkdir -p "<ROOT>/nodeonly" && ln -s "$(command -v node)" "<ROOT>/nodeonly/node"'];
asScript("only node on PATH, no bun", { env: { PARITY_PATH: "<ROOT>/nodeonly" }, setup: nodeOnly, noStandIn: NO_BUN });
asScript("only node on PATH, with --help", { args: ["--help"], env: { PARITY_PATH: "<ROOT>/nodeonly" }, setup: nodeOnly, noStandIn: NO_BUN });
asScript("neither bun nor node on PATH", { env: { PARITY_PATH: "<ROOT>/empty" }, noStandIn: NO_BUN });
asScript("PATH unset", { env: { PARITY_PATH_UNSET: "1" }, noStandIn: "there may be no bun where a PATH that is not set leads" });
/** A bun on PATH that logs how it was started and starts the real one. */
const shim = (dir) => `mkdir -p "${dir}" && printf '#!/bin/sh\\necho "$0 $*" >> "%s"\\nexec "%s" "$@"\\n' "<ROOT>/bun.log" "$(command -v bun)" > "${dir}/bun" && chmod +x "${dir}/bun"`;
const BUN_LOG = ['cat "<ROOT>/bun.log"'];
asScript("a bun wrapper first on PATH sees the same command line", { args: ["--help", "x y", "é"], env: { PARITY_PATH: "<ROOT>/shim:{PATH}" }, setup: [shim("<ROOT>/shim")], after: BUN_LOG });
asScript("a bun that is not executable comes first on PATH", { env: { PARITY_PATH: "<ROOT>/noexec:{PATH}" }, setup: ['mkdir -p "<ROOT>/noexec" && echo "echo wrong bun" > "<ROOT>/noexec/bun" && chmod 644 "<ROOT>/noexec/bun"'] });
asScript("a directory named bun comes first on PATH", { env: { PARITY_PATH: "<ROOT>/dirbun:{PATH}" }, setup: ['mkdir -p "<ROOT>/dirbun/bun"'] });
asScript("a bun wrapper in a relative PATH entry", { env: { PARITY_PATH: "rel:{PATH}" }, setup: [shim("rel")], after: BUN_LOG });
asScript("an empty PATH entry finds a bun wrapper in the working directory", { env: { PARITY_PATH: ":{PATH}" }, setup: [shim(".")], after: BUN_LOG });
asScript("a bun on PATH that is a script without #!", { noStandIn: "the bun first on the server's PATH is not bun", env: { PARITY_PATH: "<ROOT>/nosb:{PATH}" }, setup: ['mkdir -p "<ROOT>/nosb" && printf \'echo "no shebang bun $*"\\nexit 7\\n\' > "<ROOT>/nosb/bun" && chmod +x "<ROOT>/nosb/bun"'] });

// ── command lines and what bun reads before the program ──
const start = (name, args, o = {}) => direct(`v-start: ${name}`, { ...o, args });
start("help as the only word", ["help"]);
start("-h", ["-h"]);
start("--version --help", ["--version", "--help"]);
start("an empty argument", [""]);
start("non-ASCII arguments", ["héllo", "日本語", "😀"]);
start("-- and -", ["--", "-"]);
start("arguments with a newline and a tab", ["a\nb", "tab\there"]);
start("flags that look like a port", ["--port=1", "-p", "2", "--host", "0.0.0.0"]);
start("a thousand arguments", Array.from({ length: 1000 }, (_, i) => `a${i}`));
start("one argument of 100 KB", ["x".repeat(100 * 1024)], { skip: { win32: "Windows takes a command line of at most 32,767 characters" } });
start("WTX_NO_NATIVE empty", [], { env: { WTX_NO_NATIVE: "" } });
start("WTX_NO_NATIVE=0", [], { env: { WTX_NO_NATIVE: "0" } });
start("input on stdin", [], { stdin: "some input\n" });
start("FORCE_COLOR=1 through pipes", [], { env: { FORCE_COLOR: "1" } });
start("NO_COLOR and FORCE_COLOR", [], { env: { NO_COLOR: "1", FORCE_COLOR: "1" } });
start("NODE_ENV=production", [], { env: { NODE_ENV: "production" } });
const NO_TTY = { win32: "the runner gives a terminal on Linux and macOS only" };
start("on a terminal (bun's colours)", [], { tty: true, skip: NO_TTY });
start("stdout alone a terminal", [], { tty: "stdout", skip: NO_TTY });
start("on a terminal with NO_COLOR", [], { tty: true, env: { NO_COLOR: "1" }, skip: NO_TTY });
start("on a terminal with TERM=dumb", [], { tty: true, env: { TERM: "dumb" }, skip: NO_TTY });
start("TERMINAL_WS_PORT 65536", [], { env: { TERMINAL_WS_PORT: "65536" } });
start("TERMINAL_WS_PORT in full-width digits", [], { env: { TERMINAL_WS_PORT: "１２３" } });
start("TERMINAL_WS_PORT 99999e9 (parseInt stops at e)", [], { env: { TERMINAL_WS_PORT: "99999e9" } });
// A preload prints only in the server (wtx.mjs): where `node` is bun, the
// parity runner runs on bun, which takes BUN_OPTIONS too.
const IN_WTX = 'if (/wtx\\.mjs$/.test(process.argv[1] ?? "")) ';
start("BUN_OPTIONS with a preload", [], { env: { BUN_OPTIONS: "--preload <ROOT>/pre.mjs" }, setup: [`printf '%s\\n' '${IN_WTX}console.error("preloaded " + process.argv.length)' > "<ROOT>/pre.mjs"`] });
start("bunfig.toml in the working directory preloads a script", [], { files: { "bunfig.toml": 'preload = ["./pre.mjs"]\n', "pre.mjs": 'console.error("bunfig preload");\n' } });
start("bunfig.toml that is not TOML", [], { files: { "bunfig.toml": "this is [not toml\n" }, env: { PARITY_STAND_IN_CANNOT_RUN: "bun refuses the bunfig.toml of the working directory" } });
start("package.json in the working directory that is not JSON", [], { files: { "package.json": "{ not json" } });
start("tsconfig.json in the working directory that is not JSON", [], { files: { "tsconfig.json": '{ "compilerOptions": ' } });
start("package.json above the working directory that is not JSON", [], { setup: ['echo "{ nope" > "<ROOT>/package.json"'] });
start("TERMINAL_WS_PORT from .env", [], { env: { TERMINAL_WS_PORT: null }, files: { ".env": "TERMINAL_WS_PORT=99999\n" } });
start(".env with CRLF line ends", [], { env: { TERMINAL_WS_PORT: null }, files: { ".env": "TERMINAL_WS_PORT=99999\r\nOTHER=1\r\n" } });
start(".env.production under NODE_ENV=production", [], { env: { TERMINAL_WS_PORT: null, NODE_ENV: "production" }, files: { ".env.production": "TERMINAL_WS_PORT=99998\n", ".env.development": "TERMINAL_WS_PORT=99997\n" } });
start(".env with $VAR expansion and quotes", [], { env: { TERMINAL_WS_PORT: null, BASE: "999" }, files: { ".env": 'TERMINAL_WS_PORT="${BASE}99"\n' } });
start("TERMINAL_WS_HOST from .env, an address this machine lacks", [], { env: { TERMINAL_WS_PORT: null }, files: { ".env": "TERMINAL_WS_HOST=192.0.2.1\n" } });
const TMPLS = ['ls -A "$TMPDIR" 2>&1; ls -A "$TMPDIR/koho-term-zshrc" 2>&1'];
start("TMPDIR with a space and non-ASCII", [], { env: { TMPDIR: "<ROOT>/t mp é" }, setup: ['mkdir -p "<ROOT>/t mp é"'], after: ['ls -A "<ROOT>/t mp é/koho-term-zshrc"'], skip: NO_WIN });
start("TMPDIR that does not exist is made", [], { env: { TMPDIR: "<ROOT>/not/yet" }, after: ['ls -A "<ROOT>/not/yet/koho-term-zshrc"'], skip: NO_WIN });
start("TMPDIR a symbolic link", [], { env: { TMPDIR: "<ROOT>/tlink" }, setup: ['mkdir -p "<ROOT>/treal" && ln -s "<ROOT>/treal" "<ROOT>/tlink"'], after: ['ls -A "<ROOT>/treal/koho-term-zshrc"'], skip: NO_WIN });
start("TMPDIR with a trailing slash", [], { after: TMPLS, env: { TMPDIR: "<ROOT>/tslash/" }, setup: ['mkdir -p "<ROOT>/tslash"'], skip: NO_WIN });
start("HOME unset", [], { env: { HOME: null } });
start("LANG and LC_ALL of another language", [], { env: { LANG: "tr_TR.UTF-8", LC_ALL: "de_DE.ISO-8859-1" } });

// ── the server, driven ──
/** The environment a session's program gets, in its own order. It waits a
 *  moment first (bun-pty 0.4 sometimes lost what a program wrote at once), and
 *  turns ONLCR off (see ENV_DUMP). */
const RAWENV = ["/bin/sh", "-c", "sleep 0.3; stty -onlcr; /usr/bin/env; echo END; exec sleep 30"];
const RAWENV_STEPS = [{ http: "POST /sessions/k", body: { cmd: RAWENV } }, wait("k", "END\n"), { http: "GET /sessions/k/buffer" }];
const vEnv = (name, env, o = {}) => add(`v-env: ${name}`, RAWENV_STEPS, { env, skip: NO_WIN, ...o });
vEnv("the order of the variables a session gets", { ZZ_LAST: "1", AA_FIRST: "2", MM_MIDDLE: "3", BB: "4" });
vEnv("names that sort differently by byte and by case", { "é_VAR": "1", a_lower: "2", _UNDER: "3", Z9: "4", "A-B": "5", "1X": "6" });
vEnv("an empty value and a value with a newline", { EMPTY: "", NL: "line1\nline2", EQ: "a=b=c" });
vEnv("what bun loads from .env, in order", {}, { files: { ".env": "Z_FROM_FILE=1\nA_FROM_FILE=2\n" } });
// (The verifier's "WTX_PACKAGE_ROOT in the user's own environment" set it to
// the package's own directory, which is also how the runner points the binary
// at the package here: the binary takes such a value for the launcher's. Its
// installed form is below, v-install, with a directory of the user's own.)
add("v-http: HEAD and OPTIONS on the routes", [create("k", say("x")), wait("k", "x"), { http: "HEAD /sessions" }, { http: "OPTIONS /sessions" }, { http: "HEAD /sessions/k/buffer" }, { http: "OPTIONS /sessions/k" }, { http: "HEAD /summary?cwd=<CWD>" }]);
add("buffer: tail and offset that parseInt reads as huge, or not at all", [
  create("k", say("a\\nb\\nc\\n")),
  wait("k", "c\r\n"),
  { http: "GET /sessions/k/buffer?tail=99999999999" },
  { http: "GET /sessions/k/buffer?tail=1e21&offset=1" },
  { http: "GET /sessions/k/buffer?tail=999999999999999999999" },
  { http: "GET /sessions/k/buffer?offset=abc&strip=1" },
  { http: "GET /sessions/k/buffer?tail=4294967295" },
  { http: "GET /sessions/k/buffer?tail=%201" },
]);
add("v-http: an absolute-form request target", [{ http: "GET http://127.0.0.1:{PORT}/sessions" }, { http: "GET http://elsewhere.test/sessions" }]);
add("v-http: repeated query parameters", [
  create("k", say("one\\ntwo\\nthree\\n")),
  wait("k", "three"),
  { http: "GET /sessions/k/buffer?tail=1&tail=2" },
  { http: "GET /sessions/k/buffer?strip=0&strip=1" },
  { http: "GET /summary?cwd=/nowhere&cwd=<CWD>" },
]);
add("v-http: a 100 KB body typed into a session", [
  create("k", "process.stdin.setRawMode(true); let n = 0; process.stdin.on('data', (d) => { n += d.length; if (n >= 102400) process.stdout.write('got all ' + n + '\\n') }); process.stdout.write('ready\\n')"),
  wait("k", "ready"),
  { http: "POST /sessions/k/input", body: "y".repeat(100 * 1024) },
  wait("k", "got all"),
  LIST,
], { timeout: 60 });
add("v-http: session keys with an emoji, %2F and a plus", [create("%F0%9F%98%80", QUIET), create("a%2Fb", QUIET), create("c+d", QUIET), LIST, { http: "GET /sessions/c+d/buffer" }, { http: "DELETE /sessions/a%2Fb" }, LIST]);
add("v-http: a JSON body with a BOM, CRLF and a duplicate key", [
  { http: "POST /sessions/a", bodyHex: Buffer.from('﻿{"cmd":["' + BUN + '","-e","setTimeout(()=>{},30000)"]}').toString("hex") },
  { http: "POST /sessions/b", body: '{\r\n"cols": 50,\r\n"cols": 60,\r\n"cmd":["' + BUN + '","-e","setTimeout(()=>{},30000)"]\r\n}' },
  LIST,
], { shell: true, skip: NO_WIN });
add("v-http: a command line with non-ASCII and a newline", [
  { http: "POST /sessions/k", body: { cmd: [BUN, "-e", "process.stdout.write(process.argv.slice(1).join('|') + '.'); setTimeout(() => {}, 30000)", "é 😀", "a\nb"] } },
  wait("k", "."),
  { http: "GET /sessions/k/buffer" },
]);
add("v-ws: a directory with a space and non-ASCII, percent-encoded", [...attach("?cwd=<CWD>/d%20%C3%A9"), { recv: "a", until: { text: "fake shell" } }, LIST], { shell: true, after: ["ls"], skip: NO_WIN });
add("v-ws: a trailing slash makes another session", [
  ...attach(),
  { recv: "a", until: { text: "fake shell" } },
  ...attach("?cwd=<CWD>/", "b"),
  { recv: "b", until: { text: "fake shell" } },
  LIST,
], { shell: true, env: { PARITY_DIRS: JSON.stringify(["<CWD>/"]) }, skip: NO_WIN });
// (The program waits a moment before it prints, unlike the verifier's: what a
// program wrote at once sometimes never reached wtx, which bun-pty 0.4 lost.)
add("v-buffer: output that is not UTF-8", [
  { http: "POST /sessions/k", body: { cmd: ["/bin/sh", "-c", "sleep 0.3; printf 'a\\377b\\303(c\\342\\202d.\\n'; exec sleep 30"] } },
  wait("k", "."),
  { http: "GET /sessions/k/buffer" },
  { http: "GET /sessions/k/buffer?strip=1" },
], { skip: NO_WIN });
add("v-buffer: wide characters on the screen", [create("k", say("日本語のテキスト😀😀😀abc\\n\\u00e9\\u0301x\\n"), { cols: 12, rows: 6 }), wait("k", "x\r\n"), { http: "GET /sessions/k/buffer?strip=1" }, { http: "GET /sessions/k/buffer?tail=2" }]);
add("v-summary: a trailing slash and an encoded directory", [create("k", say("⏺ Done?§\\n"), { cwd: "<CWD>/x y" }), wait("k", "§"), { http: "GET /summary?cwd=<CWD>/x%20y/" }, { http: "GET /summary?cwd=<CWD>/x+y" }, { http: "GET /summary?cwd=<CWD>/x%20y" }]);
add("v-status: WTX_REPO_BASE with a trailing slash", [create("k", QUIET, { cwd: "<ROOT>/repos/me/proj" }), { http: "GET /status/me/proj" }, { http: "GET /status/me/proj/" }], { env: { WTX_REPO_BASE: "<ROOT>/repos/" } });
// (The driver follows the port the start-up line names.)
add("v-start: TERMINAL_WS_PORT 0 listens somewhere", [LIST], { env: { TERMINAL_WS_PORT: "0" } });
add("v-start: TERMINAL_WS_PORT with a leading zero", [LIST], { env: { TERMINAL_WS_PORT: "0{PORT}" } });
add("v-start: TERMINAL_WS_HOST localhost", [LIST], { env: { TERMINAL_WS_HOST: "localhost" } });
add("v-start: TERMINAL_WS_HOST 127.1", [LIST], { env: { TERMINAL_WS_HOST: "127.1" } });
add("v-start: TERMINAL_WS_HOST ::1", [], { env: { TERMINAL_WS_HOST: "::1" } });
add("v-access: an empty TERMINAL_ACCESS_KEY from another address", [{ http: "GET /sessions", ...OTHER }, { http: "GET /sessions?key=", ...OTHER }], { env: { TERMINAL_ACCESS_KEY: "" } });

// ── installed as npm installs it: the first run goes through the launcher ──
// PARITY_INSTALL (rs/parity/drive.mjs): the TypeScript's side is @snomiao/wtx
// 0.3.4 as published (bin/wtx is wtx.mjs), the binary's the package that
// rs/parity/proof.sh packs (bin/wtx is rustify's launcher, under bun); "second
// run" is after the launcher has put the binary in its place. bun has loaded
// the working directory's .env files and run its preloads before the
// launcher's first line; launcher v3 gives the binary the environment the
// command was started with, not that process.env. A preload that ran in the
// launcher printed in the launcher too: on a first run these cases' preloads
// print only in wtx.mjs (IN_WTX), and rs/parity/launcher.mjs shows that extra
// run. The npm layout here is a POSIX one: not on Windows, where
// rs/parity/launcher.mjs installs with bun and npm for real.
const NO_WIN_INSTALL = { win32: "npm installs a command shim (.cmd) on Windows, which this layout of symbolic links is not" };
const installed = (name, steps, o = {}) =>
  add(`v-install: ${name}`, steps, { ...o, env: { PARITY_INSTALL: "1", ...(o.second ? { PARITY_INSTALL_RUNS: "2" } : {}), ...(o.env || {}) }, skip: NO_WIN_INSTALL });
const installedStart = (name, o = {}) => installed(name, [], { ...o, env: { ...DEAD, PARITY_DIRECT: "1", ...(o.env || {}) } });
installedStart("first run, plain");
installedStart("second run, plain", { second: true });
installedStart("first run, --version and other words", { args: ["--version", "x"] });
const BUNFIG_PRELOAD = { "bunfig.toml": 'preload = ["./pre.mjs"]\n', "pre.mjs": 'console.error("bunfig preload ran");\n' };
installedStart("second run, a bunfig.toml preload in the working directory", { second: true, files: BUNFIG_PRELOAD });
installedStart("second run, BUN_OPTIONS with a preload", { second: true, env: { BUN_OPTIONS: "--preload <ROOT>/pre.mjs" }, setup: [`printf '%s\\n' '${IN_WTX}console.error("BUN_OPTIONS preload ran")' > "<ROOT>/pre.mjs"`] });
installedStart("second run, NODE_ENV=production set in .env", { second: true, env: { TERMINAL_WS_PORT: null }, files: { ".env": "NODE_ENV=production\nTERMINAL_WS_HOST=192.0.2.1\n", ".env.production": "TERMINAL_WS_PORT=99998\n" } });
// On a first run, bun has applied all of these in the launcher already.
const SECRETS = { ".env": "OPENAI_API_KEY=sk-dummy-from-dotenv\nTERMINAL_ACCESS_KEY=dummy-key-from-dotenv\n" };
const PRODUCTION = { ".env": "NODE_ENV=production\nTERMINAL_WS_HOST=192.0.2.1\n", ".env.production": "TERMINAL_WS_PORT=99998\n" };
const BUNFIG_PRELOAD_IN_WTX = { "bunfig.toml": 'preload = ["./pre.mjs"]\n', "pre.mjs": `${IN_WTX}console.error("bunfig preload ran");\n` };
installedStart("first run, NODE_ENV=production set in .env", { env: { TERMINAL_WS_PORT: null }, files: PRODUCTION });
installedStart("first run, .env.local and .env.development set the port", { env: { TERMINAL_WS_PORT: null }, files: { ".env.local": "TERMINAL_WS_PORT=99997\n", ".env.development": "TERMINAL_WS_PORT=99996\nTERMINAL_WS_HOST=192.0.2.1\n" } });
installedStart("first run, a bunfig.toml preload in the working directory", { files: BUNFIG_PRELOAD_IN_WTX });
installedStart("first run, BUN_OPTIONS with a preload", { env: { BUN_OPTIONS: "--preload <ROOT>/pre.mjs" }, setup: [`printf '%s\\n' '${IN_WTX}console.error("BUN_OPTIONS preload ran")' > "<ROOT>/pre.mjs"`] });
installedStart("first run, a .env and BUN_OPTIONS without a preload", { files: SECRETS, env: { BUN_OPTIONS: "--smol" } });
installedStart("first run, the launcher cannot link (RUSTIFY_NO_LINK=1), and a .env", { files: PRODUCTION, env: { TERMINAL_WS_PORT: null, RUSTIFY_NO_LINK: "1" } });
installedStart("first run, WTX_NO_NATIVE=1 and a .env", { files: PRODUCTION, env: { TERMINAL_WS_PORT: null, WTX_NO_NATIVE: "1" } });
installedStart("first run, NODE_OPTIONS with a preload (bun does not read it)", { env: { NODE_OPTIONS: "--require <ROOT>/pre.cjs" }, setup: ['echo \'console.error("NODE_OPTIONS preload ran")\' > "<ROOT>/pre.cjs"'] });
installedStart("first run, an .env.example and an .envrc (bun reads neither)", { files: { ".env.example": "TERMINAL_WS_PORT=1\n", ".envrc": "export TERMINAL_WS_PORT=2\n" } });
installedStart("first run, a package.json here that is not JSON", { files: { "package.json": "{ not json" } });
installed("first run, the variables of a session", RAWENV_STEPS, { env: { ZZ: "1", AA: "2" } });
installed("first run, a secret in .env and a session", RAWENV_STEPS, { files: SECRETS });
installed("first run, RUSTIFY_NO_LINK=1, a secret in .env and a session", RAWENV_STEPS, { files: SECRETS, env: { RUSTIFY_NO_LINK: "1" } });
installed("second run, a secret in .env and a session", RAWENV_STEPS, { second: true, files: SECRETS });
installed("second run, the user's own WTX_PACKAGE_ROOT and a session", RAWENV_STEPS, { second: true, env: { PARITY_WTX_PACKAGE_ROOT: "<ROOT>/mine" } });

// ═══════════════════════════ systems ═══════════════════════════

// A client from another address is OTHER: macOS has no 127.0.0.2.
for (const c of cases) {
  if (/"from":"127\./.test(c.env.PARITY_STEPS ?? "")) throw new Error(`${c.name}: a client from another address is OTHER ("<OTHER>"), which macOS has too`);
}

// ═══════════════════════════ write ═══════════════════════════

const out = { env: { TZ: "UTC" }, cases };
const text = JSON.stringify(out, null, 1) + "\n";
if (flags.has("--list")) {
  for (const c of cases) console.log(`${c.name}${c.skip ? `  [skipped on ${Object.keys(c.skip).join(", ")}]` : ""}`);
} else if (flags.has("--check")) {
  if (!fs.existsSync(OUT) || fs.readFileSync(OUT, "utf8") !== text) {
    console.error("rs/parity.json is not what rs/parity.gen.mjs writes; run `node rs/parity.gen.mjs`");
    process.exit(1);
  }
  console.error(`rs/parity.json is up to date (${cases.length} cases)`);
} else {
  fs.writeFileSync(OUT, text);
  const skipped = (system) => cases.filter((c) => c.skip?.[system]).length;
  const back = (system) => cases.filter((c) => typeof c.handback === "string" || c.handback?.[system]).length;
  console.error(`wrote rs/parity.json (${cases.length} cases; handed back on linux ${back("linux")}, darwin ${back("darwin")}, win32 ${back("win32")}; skipped on darwin ${skipped("darwin")}, win32 ${skipped("win32")})`);
}
