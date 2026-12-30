import { expect, test } from "bun:test";
import { Terminal } from "@xterm/headless";
import { ReplayModes } from "./replay-modes";

const enter = "\x1b[?1049h\x1b[?1007l\x1b[?1000h\x1b[?1002h\x1b[?1003h\x1b[?1006h";
const leave = "\x1b[?1006l\x1b[?1003l\x1b[?1002l\x1b[?1000l\x1b[?1049l";

test("restore alternate screen, mouse protocol and SGR at every replay boundary", async () => {
  for (const [history, expected] of [[enter, "any"], [enter + leave, "none"]] as const) {
    const modes = new ReplayModes();
    const term = new Terminal({ allowProposedApi: true });
    try {
      for (let i = 0; i <= history.length; i++) {
        term.reset();
        const replay = modes.prefix() + history.slice(i);
        await new Promise<void>(resolve => term.write(replay, resolve));
        expect(term.modes.mouseTrackingMode).toBe(expected);
        expect(term.buffer.active.type).toBe(expected === "any" ? "alternate" : "normal");
        if (i < history.length) modes.discard(Buffer.from(history[i]));
      }
      expect(modes.prefix()).toBe(expected === "any" ? "\x1b[?1049;1003;1006h" : "");
    } finally {
      term.dispose();
    }
  }
});

test("grouped DECSET, protocol changes, resets and discarded text", () => {
  const modes = new ReplayModes();
  const discard = (s: string) => modes.discard(Buffer.from(s));
  discard("ordinary text\x1b[?47;1000;1002;1006h");
  expect(modes.prefix()).toBe("\x1b[?47;1002;1006h");
  discard("\x1b[?1047;9;1016h");
  expect(modes.prefix()).toBe("\x1b[?1047;9;1016h");
  discard("\x1b[?1049;1003;1006l");
  expect(modes.prefix()).toBe("");
  discard(enter + "\x1bc" + "screen reset");
  expect(modes.prefix()).toBe("");
  discard("\x1b[?1003$p\x1b[?1000;1006m\x1b[1003h\x1b]0;?1003h\x07");
  expect(modes.prefix()).toBe("");
  discard("\x1b[?" + "1".repeat(4096));
  expect(modes.prefix()).toBe("");
});
