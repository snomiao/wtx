import {test, expect} from "bun:test";
import { Terminal } from "@xterm/headless";
import { TerminalReplay } from "../lib/wtx-react/src/replay";

test("server brackets reconnect history with replay control frames", async () => {
  const previousPort = process.env.TERMINAL_WS_PORT;
  process.env.TERMINAL_WS_PORT = "0";
  const {startTerminalWS, createSession} = await import("./server");
  if (previousPort === undefined) delete process.env.TERMINAL_WS_PORT;
  else process.env.TERMINAL_WS_PORT = previousPort;
  const server = startTerminalWS();
  const session = createSession("replay-test", [process.execPath, "-e",
    "process.stdout.write('REPLAY_READY'); setInterval(() => {}, 1000)"], 80, 24, process.cwd());
  let socket: WebSocket | undefined;
  try {
    const deadline = Date.now() + 5000;
    while (!new TextDecoder().decode(Buffer.concat(session.buffer)).includes("REPLAY_READY")) {
      if (Date.now() > deadline) throw new Error("PTY did not become ready");
      await Bun.sleep(20);
    }
    const frames: Array<string | Uint8Array> = [];
    await new Promise<void>((resolve, reject) => {
      const timeout = setTimeout(() => reject(new Error("Replay timed out")), 5000);
      socket = new WebSocket(`ws://127.0.0.1:${server.port}/?session=replay-test`);
      socket.binaryType = "arraybuffer";
      // The server follows replay-end with a size frame (min-size negotiation),
      // which can arrive before the await resumes; only keep the replay itself.
      let ended = false;
      socket.onmessage = event => {
        if (ended) return;
        frames.push(typeof event.data === "string" ? event.data : new Uint8Array(event.data));
        if (typeof event.data === "string" && JSON.parse(event.data).type === "replay-end") {
          ended = true; clearTimeout(timeout); resolve();
        }
      };
      socket.onerror = () => {clearTimeout(timeout); reject(new Error("WebSocket failed"));};
    });
    expect(JSON.parse(frames[0] as string).type).toBe("replay-start");
    expect(JSON.parse(frames.at(-1) as string).type).toBe("replay-end");
    expect(new TextDecoder().decode(Buffer.concat(frames.filter(f => f instanceof Uint8Array) as Uint8Array[]))).toContain("REPLAY_READY");
  } finally {
    socket?.close();
    session.pty.kill();
    server.stop(true);
  }
}, 15000);

test("an evicted mouse setup goes only to attaching tabs and leaves raw history intact", async () => {
  const { startTerminalWS, createSession } = await import("./server");
  const server = startTerminalWS();
  const script = `
    process.stdout.write("\\x1b[?1049h\\x1b[?1003h\\x1b[?1006h");
    process.stdout.write("x".repeat(1100000) + "READY_END");
    setInterval(() => {}, 1000);
  `;
  const session = createSession("long-replay", [process.execPath, "-e", script], 80, 24, process.cwd());
  const sockets: WebSocket[] = [];
  const attach = async () => {
    const socket = new WebSocket(`ws://127.0.0.1:${server.port}/?session=long-replay`);
    sockets.push(socket);
    socket.binaryType = "arraybuffer";
    const chunks: Uint8Array[] = [];
    await new Promise<void>((resolve, reject) => {
      const timeout = setTimeout(() => reject(new Error("replay timeout")), 8000);
      socket.onmessage = event => {
        if (typeof event.data !== "string") {
          chunks.push(new Uint8Array(event.data));
        } else if (JSON.parse(event.data).type === "replay-end") {
          clearTimeout(timeout);
          resolve();
        }
      };
    });
    return chunks;
  };
  try {
    const deadline = Date.now() + 8000;
    while (!session.replayModes || !Buffer.concat(session.buffer.slice(-9)).toString().endsWith("READY_END")) {
      if (Date.now() > deadline) throw new Error("PTY did not fill replay");
      await Bun.sleep(20);
    }
    const raw = Buffer.concat(session.buffer);
    expect(raw.length).toBeLessThanOrEqual(1024 * 1024);
    expect(raw.includes(0x1b)).toBe(false);
    const first = await attach();
    const second = await attach();
    for (const chunks of [first, second]) {
      expect(new TextDecoder().decode(chunks[0])).toBe("\x1b[?1049;1003;1006h");
      expect(Buffer.concat(chunks.slice(1)).equals(raw)).toBe(true);
    }
    expect(Buffer.concat(session.buffer).equals(raw)).toBe(true);

    const term = new Terminal({ allowProposedApi: true });
    try {
      const replay = new TerminalReplay(term);
      const input: string[] = [];
      term.onData(data => { if (replay.acceptingInput) input.push(data); });
      replay.begin();
      for (const chunk of second) term.write(chunk);
      await new Promise<void>(resolve => replay.end(resolve));
      expect(input).toEqual([]);
      expect(term.buffer.active.type).toBe("alternate");
      expect(term.modes.mouseTrackingMode).toBe("any");

      // Headless xterm has no DOM. Drive its wheel encoder at cell (10, 6).
      const { coreMouseService } = (term as unknown as {
        _core: { coreMouseService: { triggerMouseEvent(event: object): boolean } };
      })._core;
      const wheel = (action: number) => coreMouseService.triggerMouseEvent({
        col: 9, row: 5, x: 90, y: 50, button: 4, action, ctrl: false, shift: false, alt: false,
      });
      wheel(0);
      wheel(1);
      expect(input).toEqual(["\x1b[<64;10;6M", "\x1b[<65;10;6M"]);
      await new Promise<void>(resolve => term.write("\x1b[?1006;1003;1049l", resolve));
      expect(term.buffer.active.type).toBe("normal");
      expect(wheel(0)).toBe(false);
      expect(input).toHaveLength(2);
    } finally {
      term.dispose();
    }
  } finally {
    for (const socket of sockets) socket.close();
    session.pty.kill();
    server.stop(true);
  }
}, 30000);
