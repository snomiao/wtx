// The server as users run it: `bun wtx.mjs` in a process of its own, on a
// port the system picks (TERMINAL_WS_PORT=0) and in a temp directory of its
// own, driven over HTTP and WebSocket.
import { afterEach, describe, expect, test } from "bun:test";
import type { Subprocess } from "bun";
import { existsSync, mkdtempSync, rmSync } from "node:fs";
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

/** Runs `bun wtx.mjs` with these variables and arguments until it says where it listens. */
async function startWtx(env: Record<string, string> = {}): Promise<Wtx> {
  const dir = mkdtempSync(join(tmpdir(), "wtx-test-"));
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
  test("holds only the allowed variables of the server's environment", async () => {
    const wtx = await startWtx({
      TERMINAL_ACCESS_KEY: "key-that-must-stay-in-the-server",
      WTX_TEST_SECRET: "secret-that-must-stay-in-the-server",
      OPENAI_API_KEY: "another-secret-value",
      LC_WTX_TEST: "allowed-by-prefix",
      EDITOR: "allowed-by-name",
    });
    const program = [process.execPath, "-e", "process.stdout.write('ENV' + JSON.stringify(process.env) + 'END')"];
    const res = await wtx.post("/sessions/env", JSON.stringify({ cmd: program, cwd: wtx.dir }));
    expect(res.status).toBe(201);
    const text = await bufferUntil(wtx, "env", (t) => t.includes("END"));
    const env: Record<string, string> = JSON.parse(text.slice(text.indexOf("ENV") + 3, text.indexOf("END")));
    expect(env.LC_WTX_TEST).toBe("allowed-by-prefix");
    expect(env.EDITOR).toBe("allowed-by-name");
    expect(env.TERM).toBe("xterm-256color");
    for (const name of ["TERMINAL_ACCESS_KEY", "WTX_TEST_SECRET", "OPENAI_API_KEY", "TERMINAL_WS_PORT"]) {
      expect(env[name]).toBeUndefined();
    }
    const values = Object.values(env).join("\n");
    expect(values).not.toContain("must-stay-in-the-server");
    expect(values).not.toContain("another-secret-value");
  });

  test("bun-pty takes a session's environment as given, and keeps output written before anyone listens", async () => {
    const { version } = await import("bun-pty/package.json");
    expect(Bun.semver.satisfies(version, ">=0.6.1")).toBe(true);
    expect(Bun.semver.satisfies("0.6.0", pkg.dependencies["bun-pty"])).toBe(false);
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

