/**
 * Terminal WebSocket server — raw PTY sessions, no tmux.
 *
 * Sessions persist across WebSocket disconnects via an in-memory map.
 * Each session holds a bun-pty process + 1MB replay buffer.
 * Multiple WS clients can attach to the same session (multi-tab).
 *
 * Why no tmux? tmux mouse mode intercepts all mouse events, preventing
 * xterm.js native text selection. Without mouse mode, scroll breaks.
 * There's no clean way to have both. VS Code's terminal works the same way.
 */
import { createHash } from "node:crypto";
import { existsSync, mkdirSync, writeFileSync } from "node:fs";
import { homedir, hostname, tmpdir } from "node:os";
import { join } from "node:path";
import type { ServerWebSocket } from "bun";
import { ReplayModes } from "./replay-modes";

/**
 * Base directory under which `/status/:owner/:repo` resolves to
 * `<REPO_BASE>/<owner>/<repo>`. Override with WTX_REPO_BASE env var.
 * If unset, the route is disabled (returns 404).
 */
const REPO_BASE = process.env.WTX_REPO_BASE ?? "";

/**
 * Render raw PTY bytes through a headless xterm.js instance so that cursor
 * movement, in-place updates (Claude Code's spinner, progress bars, etc.)
 * are resolved into the final screen state before we read back the text.
 * Falls back to regex-strip if @xterm/headless is unavailable.
 */
async function renderTerminalBuffer(
  data: Uint8Array,
  cols: number,
  rows: number,
  tailN = 0,
  offsetN = 0,
): Promise<string> {
  try {
    const { Terminal } = await import("@xterm/headless");
    // The cells a render may keep, screen and scrollback (xterm keeps 12 bytes
    // a cell: 768 MB at most). A larger screen is stripped instead, and the
    // scrollback is cut to what fits.
    const RENDER_MAX_CELLS = 2 ** 26;
    if (cols * rows > RENDER_MAX_CELLS) throw new RangeError("screen too large to render");
    // scrollback must hold at least tailN+offsetN lines so slice works correctly.
    // cat (tailN==0 && offsetN==0): large scrollback for full history.
    const scrollback = Math.min(tailN > 0 || offsetN > 0 ? tailN + offsetN + rows : 50000, Math.floor(RENDER_MAX_CELLS / cols) - rows);
    // logLevel "off": xterm logs a parsing error to the server's stderr for a
    // DEL (0x7f) it is given, on every render of such output.
    const term = new Terminal({ cols, rows, scrollback, allowProposedApi: true, logLevel: "off" });
    // Written synchronously, inside this try: an exception of xterm's while it
    // parses (ED 1 with the cursor at the bottom right of a fresh screen) is
    // thrown from term.write's timer, outside the try, and ends the server.
    // term.write parses a single write in one go too; writeSync is the
    // terminal core's own method for that.
    (term as unknown as { _core: { writeSync(data: Uint8Array): void } })._core.writeSync(data);
    const buf = term.buffer.active;
    const lines: string[] = [];
    for (let i = 0; i < buf.length; i++) {
      const line = buf.getLine(i);
      lines.push(line ? line.translateToString(false).trimEnd() : "");
    }
    // Remove trailing blank lines
    while (lines.length > 0 && lines[lines.length - 1].trim() === "") lines.pop();
    if (tailN > 0 || offsetN > 0) {
      const end = offsetN > 0 ? Math.max(0, lines.length - offsetN) : lines.length;
      const start = tailN > 0 ? Math.max(0, end - tailN) : 0;
      return lines.slice(start, end).join("\n");
    }
    return lines.join("\n");
  } catch {
    // Fallback: regex strip
    let text = new TextDecoder().decode(data);
    // biome-ignore lint/suspicious/noControlCharactersInRegex: terminal data
    const ansi = /\x1b\[[0-?]*[ -/]*[@-~]|\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)|\x1b[@-Z\\-_]/g;
    // biome-ignore lint/suspicious/noControlCharactersInRegex: terminal data
    const ctrl = /[\x00-\x08\x0b\x0c\x0e-\x1f\x7f]/g;
    text = text.replace(ansi, "").replace(ctrl, "");
    const splitLines = text.split("\n");
    const end = offsetN > 0 ? Math.max(0, splitLines.length - offsetN) : splitLines.length;
    const start = tailN > 0 ? Math.max(0, end - tailN) : 0;
    return splitLines.slice(start, end).join("\n");
  }
}

// --- OSC 7 CWD reporting setup ---

// Create a temp ZDOTDIR so zsh emits OSC 7 on every prompt
const KOHO_ZDOTDIR = join(tmpdir(), "koho-term-zshrc");
mkdirSync(KOHO_ZDOTDIR, { recursive: true });
writeFileSync(
  join(KOHO_ZDOTDIR, ".zshenv"),
  `[[ -f "$HOME/.zshenv" ]] && source "$HOME/.zshenv"\n`,
);
writeFileSync(
  join(KOHO_ZDOTDIR, ".zprofile"),
  `[[ -f "$HOME/.zprofile" ]] && source "$HOME/.zprofile"\n`,
);
writeFileSync(
  join(KOHO_ZDOTDIR, ".zshrc"),
  `[[ -f "$HOME/.zshrc" ]] && source "$HOME/.zshrc"
_koho_report_cwd() { printf '\\033]7;file://%s%s\\007' "\${HOST:-localhost}" "$PWD"; }
precmd_functions+=(_koho_report_cwd)
`,
);

// OSC 7: \x1b]7;file://hostname/path\x07 or \x1b]7;file://hostname/path\x1b\\
const OSC7_RE = /\x1b\]7;file:\/\/[^/]*(\/.+?)(?:\x07|\x1b\\)/;
const OSC7_MARKER = 0x1b; // ESC — quick pre-check before running regex
const textDecoder = new TextDecoder();

function extractOsc7Cwd(data: Uint8Array): string | null {
  if (!data.includes(OSC7_MARKER)) return null;
  const text = textDecoder.decode(data);
  if (!text.includes("\x1b]7;")) return null;
  const m = text.match(OSC7_RE);
  if (!m) return null;
  try {
    return decodeURIComponent(m[1]);
  } catch {
    return m[1];
  }
}

const PORT = parseInt(process.env.TERMINAL_WS_PORT ?? "3004");
// Access key for external (non-loopback) connections. Set TERMINAL_ACCESS_KEY in .env.
// Local 127.0.0.1 connections are always allowed without a key.
const ACCESS_KEY = process.env.TERMINAL_ACCESS_KEY ?? "";
const MIN_COLS = 10;
const MIN_ROWS = 2;
/** A PTY's size is two unsigned 16-bit numbers: nothing larger can be had. */
const MAX_SIZE = 65535;
const MAX_BUFFER_BYTES = 1024 * 1024; // 1MB replay buffer

// --- PTY abstraction ---

interface PtyHandle {
  write(data: string | Uint8Array): void;
  resize(cols: number, rows: number): void;
  kill(): void;
  onData(cb: (data: Uint8Array) => void): void;
  /** Once, after all the program's output (see spawnPty). */
  onExit(cb: () => void): void;
}

/**
 * Allow-list of environment variables that may be inherited by user-facing
 * PTY sessions. Anything not on this list (by exact name OR by prefix) is
 * dropped before spawning a shell, so secrets loaded into the terminal-ws
 * process from .env / .env.local cannot leak, and neither can those of the
 * environment the server was started with (TERMINAL_ACCESS_KEY, tokens).
 * What spawnPty hands bun-pty is a session's whole environment: bun-pty 0.5
 * and later start the program with that map alone (0.4 put it on top of
 * the server's own environment, so the list kept nothing out).
 *
 * If you add a variable to .env that genuinely needs to reach user shells,
 * add its name (or a safe prefix) here AND mirror the change in
 * pm2/vscode.sh's `env -i` invocation.
 */
const ALLOW_ENV_NAMES = new Set<string>([
  // POSIX core
  "PATH",
  "HOME",
  "USER",
  "LOGNAME",
  "SHELL",
  "PWD",
  "OLDPWD",
  "LANG",
  "LANGUAGE",
  "TZ",
  "TERM",
  "COLORTERM",
  "TMPDIR",
  "TMP",
  "TEMP",
  "HOSTNAME",
  "HOSTTYPE",
  "MACHTYPE",
  "OSTYPE",
  // GUI / display
  "DISPLAY",
  "WAYLAND_DISPLAY",
  "XAUTHORITY",
  // SSH agent forwarding (needed for `git push` over ssh)
  "SSH_AUTH_SOCK",
  "SSH_AGENT_PID",
  // Editor / pager preferences
  "EDITOR",
  "VISUAL",
  "PAGER",
  "MANPAGER",
  "LESS",
  "MORE",
  // Tooling that shells/dev tools expect
  "KUBECONFIG",
  "DOCKER_HOST",
  "DOCKER_CONTEXT",
  "GITHUB_OWNER",
  "GH_TOKEN",
  "GITHUB_TOKEN",
  // Shell init contract
  "ZDOTDIR",
  // VS Code integrated terminal contract
  "VSCODE_IPC_HOOK_CLI",
  "VSCODE_GIT_ASKPASS_NODE",
  "VSCODE_GIT_ASKPASS_MAIN",
  "VSCODE_GIT_IPC_HANDLE",
  "TERM_PROGRAM",
  "TERM_PROGRAM_VERSION",
  // Windows essentials (codehost runs on Win in some envs)
  "USERPROFILE",
  "APPDATA",
  "LOCALAPPDATA",
  "PROGRAMDATA",
  "HOMEDRIVE",
  "HOMEPATH",
  "SystemRoot",
  "SystemDrive",
  "ProgramFiles",
  "ProgramFiles(x86)",
  "ProgramW6432",
  "ComSpec",
  "OS",
  "PATHEXT",
  "WINDIR",
  "COMPUTERNAME",
  "USERNAME",
  "USERDOMAIN",
  "USERDOMAIN_ROAMINGPROFILE",
  "NUMBER_OF_PROCESSORS",
  "PROCESSOR_ARCHITECTURE",
  "PROCESSOR_IDENTIFIER",
  "PROCESSOR_LEVEL",
  "PROCESSOR_REVISION",
  // More of Windows' own, which programs read now that a session gets only
  // what this list lets through: no credentials among them.
  "ALLUSERSPROFILE",
  "PUBLIC",
  "CommonProgramFiles",
  "CommonProgramFiles(x86)",
  "CommonProgramW6432",
  "PSModulePath",
  // Codehost own ports/config that the shell might want to display in prompts
  "CODEHOST",
  "CODEHOST_ROOT",
]);

// Prefixes whose entire namespace is considered safe (used by package
// managers, runtimes, shells, etc — they hold preferences, not credentials).
const ALLOW_ENV_PREFIXES = [
  "LC_",
  "XDG_",
  "NODE_",
  "npm_",
  "NPM_",
  "BUN_",
  "PNPM_",
  "YARN_",
  "GIT_", // git config; user PATs use GH_TOKEN/GITHUB_TOKEN, not GIT_*
  "VSCODE_",
  "TERMINFO",
  "SSH_", // SSH_CLIENT, SSH_CONNECTION, SSH_TTY (already covers SSH_AUTH_SOCK)
];

// Windows treats the names of variables without regard to case (its PATH is
// `Path`, WINDIR is `windir`), and so does the list there.
const ALLOW_ENV_NAMES_ANY_CASE = new Set([...ALLOW_ENV_NAMES].map((name) => name.toUpperCase()));
const ALLOW_ENV_PREFIXES_ANY_CASE = ALLOW_ENV_PREFIXES.map((prefix) => prefix.toUpperCase());

function scrubSecrets(env: NodeJS.ProcessEnv, platform: string = process.platform): Record<string, string> {
  const anyCase = platform === "win32";
  const names = anyCase ? ALLOW_ENV_NAMES_ANY_CASE : ALLOW_ENV_NAMES;
  const prefixes = anyCase ? ALLOW_ENV_PREFIXES_ANY_CASE : ALLOW_ENV_PREFIXES;
  const out: Record<string, string> = {};
  for (const [k, v] of Object.entries(env)) {
    if (v === undefined) continue;
    const name = anyCase ? k.toUpperCase() : k;
    if (names.has(name) || prefixes.some((p) => name.startsWith(p))) {
      out[k] = v;
    }
  }
  return out;
}

function spawnPty(
  cmd: string[],
  args: string[],
  cols: number,
  rows: number,
  cwd: string,
): PtyHandle {
  const { spawn: ptySpawn } = require("bun-pty");
  console.log(`[term] spawning: bun-pty → ${cmd[0]} ${args.join(" ")} (${cols}x${rows}) in ${cwd}`);

  const pty = ptySpawn(cmd[0], [...cmd.slice(1), ...args], {
    cols,
    rows,
    cwd,
    env: {
      ...scrubSecrets(process.env),
      TERM: "xterm-256color",
      COLORTERM: "truecolor",
      LANG: "C.UTF-8",
      LC_ALL: "C.UTF-8",
      // Override any inherited HOST/HOSTNAME (e.g. portless sets HOST=127.0.0.1
      // for the proxied dev processes) so zsh's %m prompt shows the real host.
      HOST: hostname(),
      HOSTNAME: hostname(),
      // OSC 7 CWD reporting
      ZDOTDIR: KOHO_ZDOTDIR,
      // bash fallback
      PROMPT_COMMAND: `printf '\\033]7;file://%s%s\\007' "$HOSTNAME" "$PWD"${process.env.PROMPT_COMMAND ? `; ${process.env.PROMPT_COMMAND}` : ""}`,
    },
  });

  // bun-pty keeps what the program writes before anyone listens and hands it
  // to the first onData listener in a microtask (0.6.1 and later; before, it
  // was lost). Its read loop can see that output and the program's end in
  // one go, and then reports the end first: so the end of a program that
  // ended by itself is passed on in a microtask too, after that output.
  // A kill is reported at once, as bun-pty does it. And bun-pty reports an
  // end again when a program that had ended is killed (DELETE, or a new
  // session under its key): passed on once.
  let killed = false;
  return {
    write(data) {
      pty.write(typeof data === "string" ? data : new TextDecoder().decode(data));
    },
    resize(cols, rows) {
      pty.resize(cols, rows);
    },
    kill() {
      killed = true;
      pty.kill();
    },
    onData(cb) {
      pty.onData((str: string) => cb(new TextEncoder().encode(str)));
    },
    onExit(cb) {
      let ended = false;
      pty.onExit(() => {
        if (ended) return;
        ended = true;
        if (killed) cb();
        else queueMicrotask(cb);
      });
    },
  };
}

// --- Session map ---

interface Session {
  pty: PtyHandle;
  buffer: Uint8Array[];
  bufferBytes: number;
  replayModes?: ReplayModes;
  clients: Set<ServerWebSocket<WSData>>;
  cols: number;
  rows: number;
  /** The command used to spawn this session (for logging) */
  cmd: string[];
  cwd: string;
  startedAt: number; // Date.now() when session was created
  lastActivity: number; // Date.now() on last pty output
  onExit?: () => void;
}

const sessions = new Map<string, Session>();

/** Exported so agents.tsx can register a session for an agent process. */
export function createSession(
  sessionKey: string,
  cmd: string[],
  cols: number,
  rows: number,
  cwd: string,
  onExit?: () => void,
): Session {
  // Kill existing session with same key if any
  const existing = sessions.get(sessionKey);
  if (existing) {
    console.log(`[term] replacing existing session ${sessionKey}`);
    existing.pty.kill();
    sessions.delete(sessionKey);
  }

  const pty = spawnPty(cmd, [], cols, rows, cwd);
  const session: Session = {
    pty,
    buffer: [],
    bufferBytes: 0,
    clients: new Set(),
    cols,
    rows,
    cmd,
    cwd,
    startedAt: Date.now(),
    lastActivity: Date.now(),
    onExit,
  };

  // Broadcast PTY output to all clients + buffer for replay
  pty.onData((data) => {
    session.lastActivity = Date.now();

    // Intercept terminal queries and respond server-side so the PTY process
    // never blocks waiting for xterm.js (which stalls in background tabs).
    const text = textDecoder.decode(data);
    // Device Attributes (DA) query: ESC[c or ESC[0c → respond VT100+AVO
    if (text.includes("\x1b[c") || text.includes("\x1b[0c")) {
      pty.write("\x1b[?1;2c");
    }
    // Cursor Position Report (DSR/CPR): ESC[6n → respond row 1, col 1
    // (exact position unknown server-side, but unblocks the process)
    if (text.includes("\x1b[6n")) {
      pty.write(`\x1b[1;1R`);
    }

    bufferPush(session, data);
    const newCwd = extractOsc7Cwd(data);
    const cwdMsg =
      newCwd && newCwd !== session.cwd ? JSON.stringify({ type: "cwd", path: newCwd }) : null;
    if (cwdMsg) session.cwd = newCwd!;
    for (const client of session.clients) {
      // skip backpressured/dropped clients — they catch up via buffer replay on reconnect
      if (client.send(data) < 0) continue;
      if (cwdMsg) client.send(cwdMsg);
    }
  });

  pty.onExit(() => {
    console.log(`[term] session ${sessionKey} PTY exited`);
    // Notify all clients
    const msg = new TextEncoder().encode("\r\n\x1b[33m[session ended]\x1b[0m\r\n");
    bufferPush(session, msg);
    for (const client of session.clients) {
      client.send(msg);
    }
    // Mark session as dead but keep it for replay buffer.
    // New WS clients can still connect and see the output.
    (session as any)._exited = true;
    session.onExit?.();
  });

  sessions.set(sessionKey, session);
  console.log(`[term] created session ${sessionKey} → ${cmd.join(" ")} in ${cwd}`);
  return session;
}

/** Check if a session exists */
export function hasSession(sessionKey: string): boolean {
  return sessions.has(sessionKey);
}

/**
 * Replace a session's process with a fresh one, keeping its key and moving every
 * attached tab across. Their sockets stay open, so tabs need no reconnect: RIS
 * wipes the old screen, scrollback and modes, and the new shell draws from there.
 * It is sent outside the replay buffer so a later attach doesn't replay a reset.
 *
 * `cwd` is the directory the session was opened for, not `session.cwd`: that
 * follows `cd` via OSC 7 and on Windows holds an MSYS path the PTY can't spawn in.
 */
function restartSession(sessionKey: string, session: Session, cwd: string): Session {
  const clients = [...session.clients];
  // The dying PTY must not print "[session ended]" over the new shell.
  session.clients.clear();
  // Its PTY is already gone; createSession would otherwise kill it again.
  if ((session as any)._exited) sessions.delete(sessionKey);
  const next = createSession(sessionKey, session.cmd, session.cols, session.rows, cwd);
  const reset = new TextEncoder().encode("\x1bc");
  for (const client of clients) {
    next.clients.add(client);
    client.send(reset);
  }
  return next;
}

function bufferPush(session: Session, chunk: Uint8Array) {
  session.buffer.push(chunk);
  session.bufferBytes += chunk.length;
  while (session.bufferBytes > MAX_BUFFER_BYTES && session.buffer.length > 1) {
    const discarded = session.buffer.shift()!;
    session.bufferBytes -= discarded.length;
    (session.replayModes ??= new ReplayModes()).discard(discarded);
  }
}

// --- Helpers ---

function sessionName(cwd: string): string {
  return "s_" + createHash("sha256").update(cwd).digest("hex").slice(0, 12);
}

function validateCwd(raw: string | null): string {
  if (!raw) throw new Error("cwd is required");
  const resolved = raw.replace(/\\/g, "/");
  // Allow any absolute path that doesn't traverse above root via ".."
  const isAbsolute = resolved.startsWith("/") || /^[A-Za-z]:\//.test(resolved);
  if (!isAbsolute || resolved.includes("/../")) {
    throw new Error(`invalid cwd: ${raw}`);
  }
  if (!existsSync(resolved)) mkdirSync(resolved, { recursive: true });
  return resolved;
}

/**
 * A size for a new session, or null where it is no number or larger than a
 * PTY takes: bun-pty cannot start a program at such a size (`cols=abc`, an
 * empty `cols=`, `cols=2147483648`), and a WebSocket's open handler that
 * throws ends the whole server. Below the least it is raised to it, as
 * before, and a fraction is dropped, as bun-pty drops it for the PTY:
 * @xterm/headless never finished writing to a terminal of 3.5 rows, so
 * `?tail=`, `?offset=` and `/summary` never answered for such a session.
 */
function sessionSize(value: number, min: number): number | null {
  if (!Number.isFinite(value) || value > MAX_SIZE) return null;
  return Math.floor(Math.max(min, value));
}

/**
 * A route's session key, percent-decoded; null where it is not valid
 * percent-encoding (`%ZZ`, a lone `%E0%A4`), which decodeURIComponent throws
 * on: answered with 400, not bun's error page.
 */
function decodeKey(raw: string): string | null {
  try {
    return decodeURIComponent(raw);
  } catch {
    return null;
  }
}

function invalidKey(raw: string): Response {
  return new Response(`invalid session key: ${raw}`, { status: 400 });
}

// --- Size negotiation across attached clients ---

export interface TermSize {
  cols: number;
  rows: number;
}

/**
 * The PTY size a session should run at, given every attached client's own
 * size (its "cap"): the smallest of each, so no tab ever receives lines wider
 * or a screen taller than it can show. Last-writer-wins (the old rule) left
 * the narrower of two tabs hard-wrapping the wider tab's lines mid-word, and
 * flipped the application's layout every time either tab re-fitted. With no
 * caps (nobody attached) the current size stands.
 */
export function negotiateSize(caps: Iterable<TermSize>, current: TermSize): TermSize {
  let cols = Infinity;
  let rows = Infinity;
  for (const c of caps) {
    if (!Number.isFinite(c.cols) || !Number.isFinite(c.rows)) continue;
    cols = Math.min(cols, c.cols);
    rows = Math.min(rows, c.rows);
  }
  if (!Number.isFinite(cols) || !Number.isFinite(rows)) return current;
  return {
    cols: Math.min(MAX_SIZE, Math.max(MIN_COLS, Math.floor(cols))),
    rows: Math.min(MAX_SIZE, Math.max(MIN_ROWS, Math.floor(rows))),
  };
}

/** A client's own terminal size, as it last reported it. */
function clientCap(ws: ServerWebSocket<WSData>): TermSize | undefined {
  return (ws as any)._cap;
}

function setClientCap(ws: ServerWebSocket<WSData>, cols: number, rows: number) {
  (ws as any)._cap = { cols: Math.max(MIN_COLS, cols), rows: Math.max(MIN_ROWS, rows) };
}

/** Tell every attached client the size the session now runs at, so each can
 *  clamp its own xterm to it (a wider tab then shows the same, unwrapped lines). */
function broadcastSize(session: Session) {
  const msg = JSON.stringify({ type: "size", cols: session.cols, rows: session.rows });
  for (const client of session.clients) {
    try {
      client.send(msg);
    } catch {
      /* closing — its close handler re-negotiates */
    }
  }
}

const resizeDebounce = new Map<string, ReturnType<typeof setTimeout>>();

function applyResize(sessionKey: string) {
  clearTimeout(resizeDebounce.get(sessionKey));
  resizeDebounce.set(
    sessionKey,
    setTimeout(() => {
      const session = sessions.get(sessionKey);
      if (!session || session.clients.size === 0 || (session as any)._exited) return;
      const caps = [...session.clients].map(clientCap).filter((c): c is TermSize => !!c);
      const next = negotiateSize(caps, { cols: session.cols, rows: session.rows });
      if (next.cols === session.cols && next.rows === session.rows) return;
      session.cols = next.cols;
      session.rows = next.rows;
      session.pty.resize(next.cols, next.rows);
      broadcastSize(session);
    }, 50),
  );
}

// --- WebSocket server ---

type WSData = { url: string };

/** Turns a WebSocket away: says why in red, and closes it (1008: policy). */
function refuse(ws: ServerWebSocket<WSData>, msg: string, code = 1008, reason = msg) {
  console.error(`[term] rejecting connection: ${msg}`);
  ws.send(new TextEncoder().encode(`\x1b[31m${msg}\x1b[0m\r\n`));
  ws.close(code, reason);
}

export function startTerminalWS() {
  const server = Bun.serve<WSData>({
    port: PORT,
    hostname: process.env.TERMINAL_WS_HOST ?? "127.0.0.1",

    // A handler that throws, where JavaScript cannot make a number or a
    // string of a value in a request's JSON (an object with a `toString` of
    // its own): a plain 500, not bun's error page with the stack.
    error(err) {
      const msg = err instanceof Error ? err.message : String(err);
      console.error(`[term] request failed: ${msg}`);
      return new Response(`internal error: ${msg}`, { status: 500 });
    },

    async fetch(req, server) {
      // bun gives a bare path for req.url where the Host header is no host
      // (`Host: a b`, none in HTTP/1.0), which new URL throws on: answered
      // with 400, not bun's error page.
      let url: URL;
      try {
        url = new URL(req.url);
      } catch {
        return new Response("invalid request URL", { status: 400 });
      }

      // Require access key for non-loopback connections
      if (ACCESS_KEY) {
        const ip = server.requestIP(req);
        const addr = ip?.address ?? "";
        const isLocal = addr === "127.0.0.1" || addr === "::1" || addr === "::ffff:127.0.0.1";
        if (!isLocal) {
          const auth = req.headers.get("authorization") ?? "";
          const key = auth.startsWith("Bearer ")
            ? auth.slice(7)
            : (url.searchParams.get("key") ?? "");
          if (key !== ACCESS_KEY) {
            return new Response("Unauthorized", { status: 401 });
          }
        }
      }

      // Internal status endpoint: GET /status/:owner/:repo
      // Returns terminal status for any session whose cwd is under <REPO_BASE>/owner/repo.
      // Route is disabled (404) when WTX_REPO_BASE env is unset.
      const statusMatch = url.pathname.match(/^\/status\/([^/]+)\/([^/]+)$/);
      if (statusMatch) {
        if (!REPO_BASE) {
          return new Response("WTX_REPO_BASE not configured", { status: 404 });
        }
        const [, owner, repo] = statusMatch;
        const repoFolder = `${REPO_BASE}/${owner}/${repo}`;
        const result = getTerminalStatusForRepo(repoFolder);
        return new Response(JSON.stringify(result), {
          headers: { "Content-Type": "application/json" },
        });
      }

      // List all sessions: GET /sessions
      if (url.pathname === "/sessions") {
        const list = Array.from(sessions.entries()).map(([key, s]) => ({
          key,
          cwd: s.cwd,
          cmd: s.cmd,
          cols: s.cols,
          rows: s.rows,
          clients: s.clients.size,
          bufferBytes: s.bufferBytes,
          startedAt: s.startedAt,
          lastActivity: s.lastActivity,
          exited: !!(s as any)._exited,
        }));
        return new Response(JSON.stringify(list, null, 2), {
          headers: { "Content-Type": "application/json" },
        });
      }

      // Read buffered output: GET /sessions/:key/buffer[?strip=1][&tail=N]
      // ?strip=1 removes ANSI escape sequences for plain-text reading.
      // ?tail=N keeps only the last N lines of the (post-strip) output.
      const bufMatch = url.pathname.match(/^\/sessions\/([^/]+)\/buffer$/);
      if (bufMatch) {
        const session = sessions.get(bufMatch[1]);
        if (!session) return new Response("session not found", { status: 404 });
        const total = session.buffer.reduce((n, c) => n + c.length, 0);
        const merged = new Uint8Array(total);
        let off = 0;
        for (const c of session.buffer) {
          merged.set(c, off);
          off += c.length;
        }
        const tailStr = url.searchParams.get("tail");
        const tailN = tailStr ? Math.max(0, parseInt(tailStr)) : 0;
        const offsetStr = url.searchParams.get("offset");
        const offsetN = offsetStr ? Math.max(0, parseInt(offsetStr)) : 0;
        if (url.searchParams.get("strip") === "1" || tailN > 0 || offsetN > 0) {
          const text = await renderTerminalBuffer(
            merged,
            session.cols,
            session.rows,
            tailN,
            offsetN,
          );
          return new Response(text, {
            headers: { "Content-Type": "text/plain; charset=utf-8" },
          });
        }
        return new Response(merged, {
          headers: { "Content-Type": "application/octet-stream" },
        });
      }

      // Summary for a cwd: GET /summary?cwd=<path>
      // Returns TermSummary for the first session whose cwd matches (or is under) <path>.
      if (url.pathname === "/summary") {
        const cwd = url.searchParams.get("cwd") ?? "";
        if (!cwd) return new Response("missing cwd", { status: 400 });
        const result = await getTermSummaryForCwd(cwd);
        return Response.json(result);
      }

      // Git info for a session: GET /sessions/:key/git
      // Returns branch, staged/unstaged/untracked counts, and ahead/behind — same as fetchGitStatus().
      const gitMatch = url.pathname.match(/^\/sessions\/([^/]+)\/git$/);
      if (gitMatch && req.method === "GET") {
        const key = decodeKey(gitMatch[1]);
        if (key === null) return invalidKey(gitMatch[1]);
        const session = sessions.get(key);
        if (!session) return new Response("session not found", { status: 404 });
        const cwd = session.cwd;
        // git runs what the session's repository configures (core.fsmonitor),
        // and the session can write that: so git gets no more of the server's
        // environment than the session does.
        const env = scrubSecrets(process.env);
        const git = (...args: string[]) =>
          Bun.spawn(["git", "-C", cwd, ...args], { env, stdout: "pipe", stderr: "pipe" });
        let procs: ReturnType<typeof git>[];
        try {
          procs = [
            git("branch", "--show-current"),
            git("status", "--porcelain"),
            git("rev-list", "--left-right", "--count", "@{u}...HEAD"),
          ];
        } catch {
          // No git on PATH: Bun.spawn throws, which would be bun's error page.
          return new Response("could not run git", { status: 500 });
        }
        const [branchProc, porcelainProc, abProc] = procs;
        const [branch, porcelain, ab] = (
          await Promise.all(
            [branchProc, porcelainProc, abProc].map((p) => new Response(p.stdout).text()),
          )
        ).map((t) => t.trim());
        const lines = porcelain ? porcelain.split("\n").filter(Boolean) : [];
        const staged = lines.filter((l) => l[0] !== " " && l[0] !== "?").length;
        const unstaged = lines.filter((l) => l[1] !== " " && l[1] !== "?").length;
        const untracked = lines.filter((l) => l.startsWith("??")).length;
        let ahead = 0;
        let behind = 0;
        if (ab) {
          const [b, a] = ab.split("\t").map(Number);
          ahead = Number.isNaN(a) ? 0 : a;
          behind = Number.isNaN(b) ? 0 : b;
        }
        return Response.json({ branch, staged, unstaged, untracked, ahead, behind });
      }

      // Send input to a session: POST /sessions/:key/input
      // Body is the raw text/bytes to write to the PTY. ?cr=1 appends \r,
      // useful for `koho term send <key> "ls -la"` style invocations.
      const inputMatch = url.pathname.match(/^\/sessions\/([^/]+)\/input$/);
      if (inputMatch && req.method === "POST") {
        const session = sessions.get(inputMatch[1]);
        if (!session) return new Response("session not found", { status: 404 });
        const buf = new Uint8Array(await req.arrayBuffer());
        session.pty.write(new TextDecoder().decode(buf));
        if (url.searchParams.get("cr") === "1") session.pty.write("\r");
        return new Response("ok", { status: 200 });
      }

      // Create or delete a named session: POST /sessions/:key | DELETE /sessions/:key
      // POST body: { cmd?: string[], cwd?: string, cols?: number, rows?: number }
      // Replaces any existing session with the same key.
      const sessionMatch = url.pathname.match(/^\/sessions\/([^/]+)$/);
      if (sessionMatch) {
        const key = decodeKey(sessionMatch[1]);
        if (key === null) return invalidKey(sessionMatch[1]);
        if (req.method === "POST") {
          let body: { cmd?: string[]; cwd?: string; cols?: number; rows?: number } = {};
          try {
            // A body of `null` falls back to the defaults too.
            body = ((await req.json()) ?? {}) as typeof body;
          } catch {
            // empty/non-JSON body is OK — fall back to defaults
          }
          const cmd =
            Array.isArray(body.cmd) && body.cmd.length > 0
              ? body.cmd
              : [process.env.SHELL || "bash"];
          // bun-pty quotes each item as a string: anything else used to end
          // in JavaScriptCore's TypeError, or in a session of `''`. A NUL
          // cuts bun-pty's command line short, and an empty program cannot
          // be run: both used to start a session whose output was bun's
          // crash report (the forked child aborts where exec fails).
          if (!cmd.every((item) => typeof item === "string" && !item.includes("\0")) || cmd[0] === "") {
            return new Response(`invalid cmd: ${JSON.stringify(body.cmd)}`, { status: 400 });
          }
          // A number, or what Math.max made a number of before ("100", true).
          const cols = sessionSize(Number(body.cols ?? 80), MIN_COLS);
          const rows = sessionSize(Number(body.rows ?? 24), MIN_ROWS);
          if (cols === null || rows === null) {
            const name = cols === null ? "cols" : "rows";
            return new Response(`invalid ${name}: ${JSON.stringify(body[name])}`, { status: 400 });
          }
          const rawCwd: unknown = body.cwd ?? process.env.WTX_DEFAULT_CWD ?? process.cwd();
          if (typeof rawCwd !== "string") {
            return new Response(`invalid cwd: ${JSON.stringify(rawCwd)}`, { status: 400 });
          }
          let cwd: string;
          try {
            cwd = validateCwd(rawCwd);
          } catch (err) {
            return new Response(err instanceof Error ? err.message : String(err), {
              status: 400,
            });
          }
          try {
            createSession(key, cmd, cols, rows, cwd);
          } catch (err) {
            const msg = `could not start ${cmd[0]}: ${err instanceof Error ? err.message : String(err)}`;
            console.error(`[term] ${msg}`);
            return new Response(msg, { status: 500 });
          }
          return Response.json({ key, cmd, cwd, cols, rows }, { status: 201 });
        }
        if (req.method === "DELETE") {
          const session = sessions.get(key);
          if (!session) return new Response("session not found", { status: 404 });
          session.pty.kill();
          sessions.delete(key);
          return new Response("ok", { status: 200 });
        }
      }

      const upgraded = server.upgrade(req, { data: { url: req.url } });
      if (!upgraded) {
        return new Response("WebSocket upgrade expected", { status: 426 });
      }
    },

    websocket: {
      open(ws) {
        const url = new URL(ws.data.url, `http://localhost:${PORT}`);
        const params = url.searchParams;

        // parseInt, as before: `100abc` is 100. What is no size is refused
        // before anything else is done.
        const cols = sessionSize(parseInt(params.get("cols") ?? "80"), MIN_COLS);
        const rows = sessionSize(parseInt(params.get("rows") ?? "24"), MIN_ROWS);
        if (cols === null || rows === null) {
          const name = cols === null ? "cols" : "rows";
          refuse(ws, `invalid ${name}: ${JSON.stringify(params.get(name))}`);
          return;
        }

        // ?session= attaches to a named session (e.g. agent-123)
        // ?cwd= creates/attaches to a cwd-based session
        const explicitSession = params.get("session");
        // When attaching to an existing named session, cwd is not needed
        // (and not known by the client). Otherwise, cwd is required.
        let cwd = "";
        if (!explicitSession) {
          try {
            cwd = validateCwd(params.get("cwd"));
          } catch (err) {
            refuse(ws, err instanceof Error ? err.message : String(err));
            return;
          }
        }
        const sessionKey = explicitSession || sessionName(cwd);

        (ws as any)._sessionKey = sessionKey;

        // Get or create session
        let session = sessions.get(sessionKey);

        // ?restart=1 restarts a cwd-based session. It's a connection parameter
        // rather than a message so an older server just attaches: unknown
        // messages get written to the shell's stdin. Named sessions are excluded
        // because their command may be an agent the caller alone can respawn.
        const restart = params.get("restart") === "1" && !explicitSession;
        if (restart && session) session = restartSession(sessionKey, session, cwd);

        // If session exited and this is a cwd-based session, replace it with a fresh one
        if (session && (session as any)._exited && !explicitSession) {
          console.log(`[term] session ${sessionKey} exited, creating fresh session`);
          sessions.delete(sessionKey);
          session = undefined;
        }

        if (!session) {
          if (explicitSession) {
            // Named session doesn't exist — can't create it without knowing the command
            ws.send(
              new TextEncoder().encode(`\x1b[31msession "${sessionKey}" not found\x1b[0m\r\n`),
            );
            ws.close(1008, "session not found");
            return;
          }
          // Create new shell session for this cwd
          const shell = process.env.SHELL || "bash";
          try {
            session = createSession(sessionKey, [shell], cols, rows, cwd);
          } catch (err) {
            // A $SHELL that cannot be started; thrown here, it would end the server.
            const msg = `could not start ${shell}: ${err instanceof Error ? err.message : String(err)}`;
            refuse(ws, msg, 1011, "could not start the session");
            return;
          }
        }

        if (restart) ws.send(JSON.stringify({ type: "restarted" }));

        // Add client to session
        session.clients.add(ws);

        // Mark history so the browser does not answer stale terminal queries
        // back into the currently running application during reconnect.
        const modes = session.replayModes;
        ws.send(JSON.stringify({ type: "replay-start", modesRestored: modes ? true : undefined }));
        // Binary PTY output to the attaching client only. Keep the raw buffer,
        // other clients and the program's stdin untouched.
        const prefix = modes?.prefix();
        if (prefix) ws.send(new TextEncoder().encode(prefix));
        for (const chunk of session.buffer) {
          ws.send(chunk);
        }
        ws.send(JSON.stringify({ type: "replay-end" }));

        // If session has exited, don't resize — just show the replay
        if ((session as any)._exited) return;

        // This client's size is one cap among the attached clients'; the
        // session runs at the smallest. Tell the newcomer the current size
        // right away so it can clamp its xterm, then re-negotiate.
        setClientCap(ws, cols, rows);
        ws.send(JSON.stringify({ type: "size", cols: session.cols, rows: session.rows }));
        applyResize(sessionKey);
      },

      message(ws, message) {
        const sessionKey: string = (ws as any)._sessionKey;
        const session = sessions.get(sessionKey);
        if (!session) return;

        if (typeof message === "string") {
          try {
            const parsed = JSON.parse(message);
            if (parsed.type === "resize" && parsed.cols && parsed.rows) {
              setClientCap(ws, Number(parsed.cols), Number(parsed.rows));
              applyResize(sessionKey);
              return;
            }
            if (parsed.type === "ping") {
              ws.send(JSON.stringify({ type: "pong", t: parsed.t ?? Date.now() }));
              return;
            }
          } catch {
            // Not JSON — fall through to stdin
          }
          session.pty.write(message);
        } else {
          session.pty.write(new Uint8Array(message));
        }
      },

      close(ws) {
        const sessionKey: string = (ws as any)._sessionKey;
        const session = sessions.get(sessionKey);
        if (!session) return;

        session.clients.delete(ws);
        // PTY keeps running — session persists for reconnect
        console.log(
          `[term] client disconnected from ${sessionKey} (${session.clients.size} remaining)`,
        );
        // A departed (possibly the smallest) client no longer caps the size.
        applyResize(sessionKey);
      },
    },
  });

  // The port bound: TERMINAL_WS_PORT=0 lets the system pick one.
  console.log(`Terminal WS server listening on port ${server.port}`);
  return server;
}

export function getTerminalStatusForRepo(repoFolder: string): {
  status: "active" | "idle" | "closed";
  lastActivity: number | null;
  cwd: string | null;
} {
  for (const session of sessions.values()) {
    if (!session.cwd.startsWith(repoFolder)) continue;
    const age = Date.now() - session.lastActivity;
    return {
      status: age < 60_000 ? "active" : "idle",
      lastActivity: session.lastActivity,
      cwd: session.cwd,
    };
  }
  return { status: "closed", lastActivity: null, cwd: null };
}

export async function getTermSummaryForCwd(cwd: string) {
  const { summarizeTerminal } = await import("./term-summary");
  for (const [sessionKey, session] of sessions.entries()) {
    if (session.cwd !== cwd && !session.cwd.startsWith(cwd + "/")) continue;
    const total = session.buffer.reduce((n, c) => n + c.length, 0);
    const merged = new Uint8Array(total);
    let off = 0;
    for (const c of session.buffer) {
      merged.set(c, off);
      off += c.length;
    }
    const text = await renderTerminalBuffer(merged, session.cols, session.rows, 1);
    return { ...summarizeTerminal(text), sessionKey, lastActivity: session.lastActivity };
  }
  return null;
}
