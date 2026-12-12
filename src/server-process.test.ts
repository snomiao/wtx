// The server as users run it: `bun wtx.mjs` in a process of its own, on a
// port the system picks (TERMINAL_WS_PORT=0) and in a temp directory of its
// own, driven over HTTP and WebSocket.
import { afterEach, describe, expect, test } from "bun:test";
import type { Subprocess } from "bun";
import { chmodSync, existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import pkg from "../package.json" with { type: "json" };

const WTX = resolve(import.meta.dir, "../wtx.mjs");
const ENDED = "\r\n\x1b[33m[session ended]\x1b[0m\r\n";
const posix = process.platform !== "win32";

interface Wtx {
  port: number;
  dir: string;
  proc: Subprocess<"ignore", "pipe", "pipe">;
  stdout(): string;
  get(path: string): Promise<Response>;
  post(path: string, body: string): Promise<Response>;
}

const started: { proc: Subprocess; dir: string }[] = [];

afterEach(async () => {
  for (const { proc, dir } of started.splice(0)) {
    proc.kill();
    await proc.exited;
    rmSync(dir, { recursive: true, force: true });
  }
});

/** The environment a test's server starts with: this one, less wtx's own variables. */
function baseEnv(dir: string): Record<string, string> {
  const env: Record<string, string> = {};
  for (const [name, value] of Object.entries(process.env)) {
    if (value !== undefined && !/^(TERMINAL_|WTX_)/.test(name)) env[name] = value;
  }
  return { ...env, TERMINAL_WS_PORT: "0", TERMINAL_WS_HOST: "127.0.0.1", TMPDIR: dir, TEMP: dir, TMP: dir };
}

/**
 * Runs `bun wtx.mjs` with these variables until it says where it listens, in
 * a temp directory that holds these files (a .env, which bun reads).
 */
async function startWtx(env: Record<string, string> = {}, files: Record<string, string> = {}): Promise<Wtx> {
  const dir = mkdtempSync(join(tmpdir(), "wtx-test-"));
  for (const [name, text] of Object.entries(files)) writeFileSync(join(dir, name), text);
  const proc = Bun.spawn([process.execPath, WTX], {
    cwd: dir,
    env: { ...baseEnv(dir), ...env },
    stdin: "ignore",
    stdout: "pipe",
    stderr: "pipe",
  });
  started.push({ proc, dir });
  let out = "";
  (async () => {
    const decoder = new TextDecoder();
    for await (const chunk of proc.stdout) out += decoder.decode(chunk, { stream: true });
  })();
  const deadline = Date.now() + 10_000;
  let port = 0;
  while (!port) {
    const m = out.match(/Terminal WS server listening on port (\d+)\n/);
    if (m) port = Number(m[1]);
    else if (proc.exitCode !== null || Date.now() > deadline) {
      throw new Error(`wtx did not start (exit ${proc.exitCode}): ${out}${await new Response(proc.stderr).text()}`);
    } else await Bun.sleep(10);
  }
  const base = `http://127.0.0.1:${port}`;
  return {
    port,
    dir,
    proc,
    stdout: () => out,
    get: (path) => fetch(base + path),
    post: (path, body) => fetch(base + path, { method: "POST", body }),
  };
}

/** Polls a session's buffer until `done` holds for it. */
async function bufferUntil(wtx: Wtx, key: string, done: (text: string) => boolean): Promise<string> {
  const deadline = Date.now() + 10_000;
  for (;;) {
    const text = await (await wtx.get(`/sessions/${key}/buffer`)).text();
    if (done(text)) return text;
    if (Date.now() > deadline) throw new Error(`session ${key}: ${JSON.stringify(text)}`);
    await Bun.sleep(20);
  }
}

/** Opens a WebSocket and collects what it gets until the server closes it. */
function socket(wtx: Wtx, query: string) {
  const ws = new WebSocket(`ws://127.0.0.1:${wtx.port}/${query}`);
  ws.binaryType = "arraybuffer";
  const frames: string[] = [];
  const decoder = new TextDecoder();
  ws.onmessage = (e) => frames.push(typeof e.data === "string" ? e.data : decoder.decode(e.data));
  const closed = new Promise<{ code: number; reason: string }>((done) => {
    ws.onclose = (e) => done({ code: e.code, reason: e.reason });
  });
  const opened = new Promise<void>((done, fail) => {
    ws.onopen = () => done();
    ws.onerror = () => fail(new Error(`WebSocket ${query} failed`));
  });
  return { ws, frames, closed, opened };
}

describe("a session's environment", () => {
  // bun-pty 0.4 started a program with the server's own environment and the
  // allow-list's map on top, so the list kept nothing out.
  test("holds only the allowed variables of the server's environment and .env", async () => {
    const wtx = await startWtx(
      {
        TERMINAL_ACCESS_KEY: "key-that-must-stay-in-the-server",
        WTX_TEST_SECRET: "secret-that-must-stay-in-the-server",
        OPENAI_API_KEY: "another-secret-that-must-stay-in-the-server",
        LC_WTX_TEST: "allowed-by-prefix",
        EDITOR: "allowed-by-name",
      },
      { ".env": "WTX_DOTENV_SECRET=dotenv-secret-that-must-stay-in-the-server\nLC_WTX_DOTENV=allowed-from-dotenv\n" },
    );
    // The program says which names it got, a few values, and whether any
    // value holds a secret: never the values of the rest, which are the
    // allowed ones of whoever runs the tests.
    const report = `const env = process.env; process.stdout.write('ENV' + JSON.stringify({
      names: Object.keys(env),
      picked: [env.LC_WTX_TEST, env.EDITOR, env.LC_WTX_DOTENV, env.TERM],
      leaked: Object.values(env).some((v) => String(v).includes('must-stay-in-the-server')),
    }) + 'END')`;
    // Not where the .env is, which the program's own bun would read.
    const cwd = join(wtx.dir, "session");
    const res = await wtx.post("/sessions/env", JSON.stringify({ cmd: [process.execPath, "-e", report], cwd }));
    expect(res.status).toBe(201);
    const text = await bufferUntil(wtx, "env", (t) => t.includes("END"));
    const got = JSON.parse(text.slice(text.indexOf("ENV") + 3, text.indexOf("END")));
    expect(got.picked).toEqual(["allowed-by-prefix", "allowed-by-name", "allowed-from-dotenv", "xterm-256color"]);
    const kept = ["TERMINAL_ACCESS_KEY", "WTX_TEST_SECRET", "OPENAI_API_KEY", "WTX_DOTENV_SECRET", "TERMINAL_WS_PORT"];
    expect(got.names.filter((name: string) => kept.includes(name))).toEqual([]);
    expect(got.leaked).toBe(false);
  });

  // git runs what the session's repository configures, here core.fsmonitor,
  // which `git status` runs.
  const git = Bun.which("git");
  test.skipIf(!posix || !git)("GET /sessions/:key/git gives git no more of it than a session gets", async () => {
    const wtx = await startWtx({ TERMINAL_ACCESS_KEY: "key-that-must-stay-in-the-server", LC_WTX_TEST: "allowed-by-prefix" });
    const repo = join(wtx.dir, "repo");
    mkdirSync(repo);
    const quiet = { cwd: repo, env: { ...process.env, GIT_CONFIG_NOSYSTEM: "1", HOME: wtx.dir } };
    expect(Bun.spawnSync([git!, "init", "-q", repo], quiet).exitCode).toBe(0);
    const hook = join(wtx.dir, "fsmonitor.sh");
    const seen = join(wtx.dir, "fsmonitor-saw");
    writeFileSync(
      hook,
      `#!/bin/sh\nprintf '%s,%s' "\${TERMINAL_ACCESS_KEY:+key}" "\${LC_WTX_TEST:+allowed}" > '${seen}'\nexit 1\n`,
    );
    chmodSync(hook, 0o755);
    expect(Bun.spawnSync([git!, "-C", repo, "config", "core.fsmonitor", hook], quiet).exitCode).toBe(0);
    const program = JSON.stringify({ cmd: [process.execPath, "-e", "setTimeout(() => {}, 30000)"], cwd: repo });
    expect((await wtx.post("/sessions/g", program)).status).toBe(201);
    const res = await wtx.get("/sessions/g/git");
    expect(res.status).toBe(200);
    expect(await res.json()).toMatchObject({ staged: 0, unstaged: 0 });
    expect(readFileSync(seen, "utf8")).toBe(",allowed");
  });

  test("bun-pty takes a session's environment as given, and keeps output written before anyone listens", async () => {
    const { version } = await import("bun-pty/package.json");
    expect(Bun.semver.satisfies(version, ">=0.6.1")).toBe(true);
    expect(Bun.semver.satisfies("0.6.0", pkg.dependencies["bun-pty"])).toBe(false);
  });
});

describe("cols and rows of a WebSocket", () => {
  test("that are no size are refused, and the server keeps running", async () => {
    const wtx = await startWtx();
    const queries = [
      ["cols=abc", 'invalid cols: "abc"'],
      ["rows=abc", 'invalid rows: "abc"'],
      ["cols=", 'invalid cols: ""'],
      ["cols=80&rows=x24", 'invalid rows: "x24"'],
      ["cols=2147483648", 'invalid cols: "2147483648"'],
      ["rows=99999999999999999999", 'invalid rows: "99999999999999999999"'],
      ["cols=65536", 'invalid cols: "65536"'],
    ];
    for (const [query, message] of queries) {
      const dir = join(wtx.dir, "never-made");
      const { frames, closed } = socket(wtx, `?cwd=${encodeURIComponent(dir)}&${query}`);
      expect(await closed).toEqual({ code: 1008, reason: message });
      expect(frames).toEqual([`\x1b[31m${message}\x1b[0m\r\n`]);
      // Refused before the directory is made.
      expect(existsSync(dir)).toBe(false);
    }
    // Attaching to a session by name is held to the same.
    const { closed } = socket(wtx, "?session=x&cols=abc");
    expect((await closed).code).toBe(1008);
    await Bun.sleep(100);
    expect(wtx.proc.exitCode).toBeNull();
    expect(await (await wtx.get("/sessions")).json()).toEqual([]);
    expect(wtx.stdout()).not.toContain("spawning");
  });

  test.skipIf(!posix)("a size as parseInt reads it still works, and the least is raised to 10x2", async () => {
    const wtx = await startWtx({ SHELL: "/bin/sh" });
    const { ws, frames, opened } = socket(wtx, `?cwd=${encodeURIComponent(wtx.dir)}&cols=4&rows=100abc`);
    await opened;
    const deadline = Date.now() + 5000;
    while (!frames.some((f) => f.startsWith('{"type":"size"')) && Date.now() < deadline) await Bun.sleep(10);
    expect(frames).toContain('{"type":"size","cols":10,"rows":100}');
    ws.close();
  });

  test("resize messages that are no size leave the session's size, and the server keeps running", async () => {
    const wtx = await startWtx();
    const program = JSON.stringify({ cmd: [process.execPath, "-e", "setTimeout(() => {}, 30000)"], cwd: wtx.dir, cols: 90, rows: 30 });
    expect((await wtx.post("/sessions/k", program)).status).toBe(201);
    const { ws, opened } = socket(wtx, "?session=k&cols=90&rows=30");
    await opened;
    // As JSON text: 1e400 is read as Infinity.
    for (const [cols, rows] of [['"abc"', "30"], ["90", '"abc"'], ["1e400", "30"], ["90", "{}"], ["[1,2]", "30"]]) {
      ws.send(`{"type":"resize","cols":${cols},"rows":${rows}}`);
    }
    await Bun.sleep(300);
    expect(wtx.proc.exitCode).toBeNull();
    expect(await (await wtx.get("/sessions")).json()).toMatchObject([{ key: "k", cols: 90, rows: 30 }]);
    ws.close();
  });

  test("a $SHELL that cannot be started is said and closes the socket, and the server keeps running", async () => {
    const shell = join(tmpdir(), "wtx-test-no-such-shell");
    const wtx = await startWtx({ SHELL: shell });
    const { frames, closed } = socket(wtx, `?cwd=${encodeURIComponent(wtx.dir)}`);
    expect(await closed).toEqual({ code: 1011, reason: "could not start the session" });
    expect(frames.join("")).toContain(`could not start ${shell}: PTY spawn failed`);
    expect(wtx.proc.exitCode).toBeNull();
    expect(await (await wtx.get("/sessions")).json()).toEqual([]);
  });
});

describe("POST /sessions/:key", () => {
  test("cols or rows that are no size answer 400", async () => {
    const wtx = await startWtx();
    for (const [body, answer] of [
      ['{"cols":"abc"}', 'invalid cols: "abc"'],
      ['{"rows":{}}', "invalid rows: {}"],
      ['{"cols":1e400}', "invalid cols: null"],
      ['{"cols":70000}', "invalid cols: 70000"],
    ]) {
      const res = await wtx.post("/sessions/k", body);
      expect([res.status, await res.text()]).toEqual([400, answer]);
    }
    expect(await (await wtx.get("/sessions")).json()).toEqual([]);
  });

  test("a program that cannot be started answers 500 with what went wrong", async () => {
    const wtx = await startWtx();
    const program = join(wtx.dir, "no-such-program");
    const res = await wtx.post("/sessions/k", JSON.stringify({ cmd: [program], cwd: wtx.dir }));
    expect([res.status, await res.text()]).toEqual([500, `could not start ${program}: PTY spawn failed`]);
    expect(wtx.proc.exitCode).toBeNull();
  });

  test("a body of null takes the defaults", async () => {
    const wtx = await startWtx({ SHELL: process.execPath });
    const res = await wtx.post("/sessions/k", "null");
    expect(res.status).toBe(201);
    expect(await res.json()).toMatchObject({ key: "k", cmd: [process.execPath], cols: 80, rows: 24 });
  });
});

describe("requests bun's own URL parsing cannot take", () => {
  // Each used to be bun's error page (with the stack, outside production).
  test("a key that is not valid percent-encoding answers 400", async () => {
    const wtx = await startWtx();
    for (const [method, path] of [["DELETE", "/sessions/%ZZ"], ["POST", "/sessions/%E0%A4%A"], ["GET", "/sessions/%E0%A4%A/git"]]) {
      const res = await fetch(`http://127.0.0.1:${wtx.port}${path}`, { method });
      expect(res.status).toBe(400);
      expect(await res.text()).toBe(`invalid session key: ${path.split("/")[2]}`);
    }
    expect(await (await wtx.get("/sessions")).json()).toEqual([]);
  });

  test("a Host header that is no host answers 400", async () => {
    const wtx = await startWtx();
    const answer = await new Promise<string>((resolve, reject) => {
      let text = "";
      Bun.connect({
        hostname: "127.0.0.1",
        port: wtx.port,
        socket: {
          open: (socket) => void socket.write("GET /sessions HTTP/1.1\r\nHost: a b\r\nConnection: close\r\n\r\n"),
          data: (_socket, data) => void (text += new TextDecoder().decode(data)),
          close: () => resolve(text),
          error: (_socket, error) => reject(error),
        },
      });
    });
    expect(answer).toStartWith("HTTP/1.1 400 Bad Request\r\n");
    expect(answer).toEndWith("\r\n\r\ninvalid request URL");
  });

  test("a cmd or a cwd that is not strings answers 400", async () => {
    const wtx = await startWtx();
    const post = (body: unknown) =>
      fetch(`http://127.0.0.1:${wtx.port}/sessions/k`, { method: "POST", body: JSON.stringify(body) });
    for (const [body, text] of [
      [{ cmd: ["/bin/sh", 1] }, 'invalid cmd: ["/bin/sh",1]'],
      [{ cmd: [[]] }, "invalid cmd: [[]]"],
      [{ cmd: [null] }, "invalid cmd: [null]"],
      [{ cmd: [""] }, 'invalid cmd: [""]'],
      [{ cmd: ["/bin/sh", "a\0b"] }, 'invalid cmd: ["/bin/sh","a\\u0000b"]'],
      [{ cwd: 1 }, "invalid cwd: 1"],
      [{ cwd: ["/tmp"] }, 'invalid cwd: ["/tmp"]'],
      [{ cwd: false }, "invalid cwd: false"],
    ] as const) {
      const res = await post(body);
      expect(res.status).toBe(400);
      expect(await res.text()).toBe(text);
    }
    expect(await (await wtx.get("/sessions")).json()).toEqual([]);
  });

  test("a fractional size is dropped, and the screen of such a session is answered", async () => {
    const wtx = await startWtx();
    const res = await fetch(`http://127.0.0.1:${wtx.port}/sessions/k`, {
      method: "POST",
      body: JSON.stringify({ cmd: ["/bin/sh", "-c", "printf 'abc'; sleep 5"], cols: 10.7, rows: 3.5 }),
    });
    expect(res.status).toBe(201);
    expect(((await res.json()) as { rows: number }).rows).toBe(3);
    const tail = await fetch(`http://127.0.0.1:${wtx.port}/sessions/k/buffer?tail=2`, { signal: AbortSignal.timeout(5000) });
    expect(tail.status).toBe(200);
  });

  test.skipIf(!posix)("a screen xterm throws on is answered stripped, the server lives on, and xterm logs nothing", async () => {
    const wtx = await startWtx();
    // ED 1 with the cursor at the bottom right of a fresh screen (xterm reads
    // a line that is not there), and a DEL (which xterm logs as an error).
    const cmd = ["/bin/sh", "-c", "printf 'abc\\033[24;80H\\033[1Jxyz\\177.'; sleep 5"];
    expect((await wtx.post("/sessions/k", JSON.stringify({ cmd }))).status).toBe(201);
    await bufferUntil(wtx, "k", (text) => text.endsWith("."));
    const res = await wtx.get("/sessions/k/buffer?strip=1");
    expect(res.status).toBe(200);
    expect(await res.text()).toBe("abcxyz.");
    expect((await wtx.get("/sessions/k/buffer?tail=1")).status).toBe(200);
    expect((await wtx.get("/sessions")).status).toBe(200);
    wtx.proc.kill();
    expect(await new Response(wtx.proc.stderr).text()).toBe("");
  });

  test("a body JavaScript cannot make a number of answers 500, not the error page", async () => {
    const wtx = await startWtx();
    const res = await fetch(`http://127.0.0.1:${wtx.port}/sessions/k`, {
      method: "POST",
      body: JSON.stringify({ cmd: ["/bin/sh"], cols: { toString: 1 } }),
    });
    expect(res.status).toBe(500);
    expect(await res.text()).toBe("internal error: No default value");
    expect(await (await wtx.get("/sessions")).json()).toEqual([]);
  });
});

describe("a session's first output", () => {
  // A program that writes and ends at once, many times over: bun-pty 0.4
  // lost what came before wtx listened (about 4 in 700 sessions), and 0.6
  // reports the end of such a program before that output (about 1 in 5).
  test.skipIf(!posix)("arrives whole, before the session's end", async () => {
    const wtx = await startWtx();
    const keys = Array.from({ length: 24 }, (_, i) => `fast${i}`);
    await Promise.all(
      keys.map(async (key) => {
        const res = await wtx.post(`/sessions/${key}`, JSON.stringify({ cmd: ["/bin/echo", `out-of-${key}`], cwd: wtx.dir }));
        expect(res.status).toBe(201);
      }),
    );
    for (const key of keys) {
      const text = await bufferUntil(wtx, key, (t) => t.includes("[session ended]"));
      expect(text).toBe(`out-of-${key}\r\n${ENDED}`);
    }
  });
});

describe("the end of a session", () => {
  test("is reported once when a session that had ended is deleted or replaced", async () => {
    const wtx = await startWtx();
    const program = JSON.stringify({ cmd: [process.execPath, "-e", "process.stdout.write('bye')"], cwd: wtx.dir });
    expect((await wtx.post("/sessions/k", program)).status).toBe(201);
    await bufferUntil(wtx, "k", (t) => t.includes("[session ended]"));
    // A client of the ended session gets its replay, and then whatever
    // happens to the session it is attached to.
    const { frames, opened } = socket(wtx, "?session=k");
    await opened;
    expect((await fetch(`http://127.0.0.1:${wtx.port}/sessions/k`, { method: "DELETE" })).status).toBe(200);
    await Bun.sleep(200);
    expect(frames.join("").split("[session ended]").length - 1).toBe(1);
    expect(wtx.stdout().split("PTY exited").length - 1).toBe(1);

    expect((await wtx.post("/sessions/k", program)).status).toBe(201);
    await bufferUntil(wtx, "k", (t) => t.includes("[session ended]"));
    expect(wtx.stdout().split("PTY exited").length - 1).toBe(2);
    const stays = JSON.stringify({ cmd: [process.execPath, "-e", "setTimeout(() => {}, 30000)"], cwd: wtx.dir });
    expect((await wtx.post("/sessions/k", stays)).status).toBe(201);
    await Bun.sleep(200);
    expect(wtx.stdout()).toContain("replacing existing session k");
    expect(wtx.stdout().split("PTY exited").length - 1).toBe(2);
  });
});

describe("the start-up line", () => {
  test("names the port bound, also for TERMINAL_WS_PORT=0", async () => {
    const wtx = await startWtx();
    expect(wtx.port).toBeGreaterThan(0);
    expect(wtx.stdout()).toStartWith(`Terminal WS server listening on port ${wtx.port}\n`);
    expect((await wtx.get("/sessions")).status).toBe(200);
  });
});

describe("wtx --help and --version", () => {
  for (const [args, expected] of [
    [["--help"], "Usage: wtx [--help | --version]\n"],
    [["-h"], "Usage: wtx [--help | --version]\n"],
    [["--version"], `${pkg.version}\n`],
    [["-v"], `${pkg.version}\n`],
    [["serve", "--version", "--help"], `${pkg.version}\n`],
  ] as const) {
    test(`${args.join(" ")} prints and exits, without starting the server`, async () => {
      const dir = mkdtempSync(join(tmpdir(), "wtx-test-"));
      try {
        const proc = Bun.spawnSync([process.execPath, WTX, ...args], {
          cwd: dir,
          env: { ...baseEnv(dir), TERMINAL_WS_PORT: "99999" },
          timeout: 10_000,
        });
        const out = proc.stdout.toString();
        expect([proc.exitCode, proc.stderr.toString()]).toEqual([0, ""]);
        if (expected.startsWith("Usage")) expect(out).toStartWith(expected);
        else expect(out).toBe(expected);
        // The server's module was never loaded: it writes this at start-up.
        expect(existsSync(join(dir, "koho-term-zshrc"))).toBe(false);
      } finally {
        rmSync(dir, { recursive: true, force: true });
      }
    });
  }
});
