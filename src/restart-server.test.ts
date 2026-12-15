import { test, expect } from "bun:test";
import { mkdtempSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

/** A socket that records everything it receives as text. */
function attach(url: string) {
  const socket = new WebSocket(url);
  socket.binaryType = "arraybuffer";
  const client = { socket, text: "", control: [] as string[] };
  socket.onmessage = (e) => {
    if (typeof e.data !== "string") {
      client.text += new TextDecoder().decode(e.data);
      return;
    }
    try {
      client.control.push(JSON.parse(e.data).type);
    } catch {
      client.text += e.data;
    }
  };
  return client;
}

async function until(what: string, ok: () => unknown) {
  const deadline = Date.now() + 10_000;
  while (!ok()) {
    if (Date.now() > deadline) throw new Error(`timed out waiting for ${what}`);
    await Bun.sleep(20);
  }
}

const shellPid = (text: string) => [...text.matchAll(/PID42:(\d+)/g)].at(-1)?.[1];

test("?restart=1 replaces the shell and moves attached tabs to it", async () => {
  process.env.TERMINAL_WS_PORT = "0";
  const { startTerminalWS } = await import("./server");
  const server = startTerminalWS();
  const cwd = mkdtempSync(join(tmpdir(), "wtx-restart-")).replace(/\\/g, "/");
  const url = `ws://127.0.0.1:${server.port}/?cwd=${encodeURIComponent(cwd)}`;
  // `$((40+2))` so the marker only matches the expansion, not the echoed command.
  const askPid = "echo PID$((40+2)):$$\r";

  const tab = attach(url);
  const aux: ReturnType<typeof attach>[] = [];
  try {
    await until("first tab", () => tab.socket.readyState === WebSocket.OPEN);
    await Bun.sleep(1000); // let the shell reach its prompt
    tab.socket.send(askPid);
    await until("first shell pid", () => shellPid(tab.text));
    const before = shellPid(tab.text);

    const restarter = attach(`${url}&restart=1`);
    aux.push(restarter);
    await until("restart ack", () => restarter.control.includes("replay-end"));
    expect(restarter.control[0]).toBe("restarted");
    // The buffer starts over, so the restarting socket doesn't replay old output.
    expect(restarter.text).not.toContain("PID42");

    // The existing tab was reset and its unchanged socket now drives the new shell.
    await until("reset", () => tab.text.includes("\x1bc"));
    const afterReset = () => tab.text.slice(tab.text.indexOf("\x1bc"));
    await Bun.sleep(1000);
    tab.socket.send(askPid);
    await until("new shell pid", () => shellPid(afterReset()));
    expect(shellPid(afterReset())).not.toBe(before);
    expect(afterReset()).not.toContain("[session ended]");
  } finally {
    for (const c of [tab, ...aux]) c.socket.close();
    server.stop(true);
  }
}, 30_000);
