#!/usr/bin/env bun
// Records what renderTerminalBuffer of src/server.ts answers, for the test
// of crate::render (rs/src/render.rs):
//
//   bun rs/parity/render.ts           # rewrite rs/src/testdata/render.json
//   bun rs/parity/render.ts --check   # fail unless it is what this bun records
//
// from anywhere, after `bun install` in the repository. The function is cut
// from src/server.ts as it is and run with the real @xterm/headless of
// node_modules, with two changes to its text (the recorder stops if one no
// longer finds its place):
//   - @xterm/headless imported by its resolved path (the function runs from
//     a temp directory of this script's own);
//   - its catch tells this script that it ran, and why.
//
// A case is [data, cols, rows, tailN, offsetN, kind, text, label]: data the
// bytes in hex, or [hex, times] pieces for a long input; the numbers as the
// hex of their 8 bytes (NaN, -0 and the infinities among them); kind how the
// call ended:
//   xterm  xterm rendered it, and `text` is the string returned (as bun
//          sends a string: a lone surrogate as U+FFFD);
//   throw  xterm threw (`new Terminal`, or while it parsed: the output is
//          written inside the try), or the screen has more cells than a
//          render keeps, and `text` is what the catch returned;
//   crash  an exception outside the try, of which a server dies (there was
//          one before the output was written synchronously); text null;
//   hang   the call did not end within HANG_MS, or took RSS_LIMIT of memory
//          (a row count that is not an integer, a colour read as a width);
//          text null.
// The inputs come from a seeded generator: escape sequences from a grammar
// (valid, truncated, malformed, huge and many parameters, subparameters),
// wide, combining and emoji characters, invalid UTF-8, the alternate screen,
// scroll regions, insertion and deletion, charsets, tabs, DECALN, RIS,
// protection, colours and OSC 8 links (which decide text where a cell's
// colour word is another's content: 10.333... columns), long lines,
// scrollback overflow, the 131072-byte chunks xterm decodes apart, and
// recordings of a shell prompt (OSC 7, bracketed paste), a progress bar, a
// spinner, a full-screen TUI, a pager and `clear`; at sizes from 1x1 to
// 300x100 and 65535x2, fractional and NaN ones among them, with tailN and
// offsetN 0, small, negative, fractional, NaN and huge.

import { mkdtempSync, readFileSync, rmSync, writeFileSync, existsSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";

const root = resolve(import.meta.dir, "../..");
const file = join(root, "rs/src/testdata/render.json");
const check = process.argv.includes("--check");
/**
 * How long a case run in a process of its own may take before it is a hang.
 * Those that end take up to about 1 s on a fast machine; a hang never ends.
 * The limit was 3 s, which a slower runner (GitHub's Intel macOS) came near:
 * the summary line says how near each run comes, in time and in memory.
 */
const HANG_MS = 10000;

const work = mkdtempSync(join(tmpdir(), "wtx-render-"));
process.on("exit", () => rmSync(work, { recursive: true, force: true }));

// ── the TypeScript, cut from src/server.ts ──────────────────────────────────

function patch(text: string, from: string, to: string, count = 1) {
  const found = text.split(from).length - 1;
  if (found !== count) throw new Error(`renderTerminalBuffer of src/server.ts: expected ${count} of ${JSON.stringify(from)}, found ${found}; rs/parity/render.ts needs updating`);
  return text.split(from).join(to);
}

const xterm = Bun.resolveSync("@xterm/headless", root);
const xtermVersion = JSON.parse(readFileSync(Bun.resolveSync("@xterm/headless/package.json", root), "utf8")).version;
const server = readFileSync(join(root, "src/server.ts"), "utf8");
const begin = server.indexOf("async function renderTerminalBuffer(");
const end = server.indexOf("\n}\n", begin);
if (begin < 0 || end < 0) throw new Error("src/server.ts: renderTerminalBuffer not found; rs/parity/render.ts needs updating");
let source = server.slice(begin, end + 3);
source = patch(source, 'import("@xterm/headless")', `import(${JSON.stringify(xterm)})`);
source = patch(source, "} catch {", "} catch (e) {\n    globalThis.__wtxRender.threw(e);");
source += "export { renderTerminalBuffer };\n";
writeFileSync(join(work, "render.mjs"), new Bun.Transpiler({ loader: "ts" }).transformSync(source));

// A case that may never end runs in a process of its own, killed after
// HANG_MS or once it holds RSS_LIMIT bytes: a row count that is not an
// integer (`new Terminal` may loop for ever), and a column count that is not
// (a width read from a colour may send translateToString back to where it
// was, its string growing until memory runs out).
writeFileSync(
  join(work, "child.mjs"),
  `import { writeSync } from "node:fs";
import { renderTerminalBuffer } from "./render.mjs";
let threw;
globalThis.__wtxRender = { threw(e) { threw = String(e); } };
console.error = console.warn = console.log = () => {};
function answer(value) {
  const bytes = Buffer.from(JSON.stringify(value));
  for (let at = 0; at < bytes.length; ) at += writeSync(1, bytes, at);
  process.exit(0);
}
// While a top-level await is pending, bun reports an uncaught exception and
// goes on (a server dies of it): say so here.
process.on("uncaughtException", () => {
  answer(["crash", null]);
});
const [data, ...numbers] = JSON.parse(await Bun.stdin.text());
const [cols, rows, tail, offset] = numbers.map((h) => new DataView(Uint8Array.from(Buffer.from(h, "hex")).buffer).getFloat64(0));
const text = await renderTerminalBuffer(Uint8Array.from(Buffer.from(data, "hex")), cols, rows, tail, offset);
answer([threw === undefined ? "xterm" : "throw", text.toWellFormed()]);
`,
);
const RSS_LIMIT = 400e6;
/** The slowest case in a process of its own that ended, and the most memory one held. */
const margins = { slowest: 0, largest: 0 };
/** A process's resident memory: from /proc, else ps, else 0 (time alone). */
function rss(pid: number): number {
  try {
    const status = readFileSync(`/proc/${pid}/status`, "utf8");
    return Number(/VmRSS:\s*(\d+)/.exec(status)?.[1] ?? 0) * 1024;
  } catch {}
  try {
    const ps = Bun.spawnSync(["ps", "-o", "rss=", "-p", String(pid)]);
    return Number(ps.stdout.toString().trim() || 0) * 1024;
  } catch {
    return 0;
  }
}

const { renderTerminalBuffer } = await import(join(work, "render.mjs"));
let threw: string | undefined;
(globalThis as any).__wtxRender = { threw: (e: unknown) => (threw = String(e)) };
let crashed: ((e: unknown) => void) | undefined;
process.on("uncaughtException", (e) => {
  if (!crashed) {
    process.stderr.write(`rs/parity/render.ts: ${e}\n`);
    process.exit(2);
  }
  crashed(e);
});
const quiet = { error: console.error, warn: console.warn, log: console.log };
console.error = console.warn = console.log = () => {};

type Kind = "xterm" | "throw" | "crash" | "hang";
const CRASH = Symbol("crash");
async function inProcess(bytes: Uint8Array, cols: number, rows: number, tail: number, offset: number): Promise<[Kind, string | null]> {
  threw = undefined;
  const crash = new Promise<typeof CRASH>((res) => (crashed = () => res(CRASH)));
  const result = await Promise.race([renderTerminalBuffer(bytes, cols, rows, tail, offset) as Promise<string>, crash]);
  crashed = undefined;
  if (result === CRASH) return ["crash", null];
  return [threw === undefined ? "xterm" : "throw", result];
}

async function inChild(bytes: Uint8Array, cols: number, rows: number, tail: number, offset: number): Promise<[Kind, string | null]> {
  const child = Bun.spawn([process.execPath, join(work, "child.mjs")], { cwd: work, stdin: "pipe", stdout: "pipe", stderr: "ignore" });
  child.stdin.write(JSON.stringify([hex(bytes), bits(cols), bits(rows), bits(tail), bits(offset)]));
  child.stdin.end();
  const begun = Date.now();
  let killed = false;
  let held = 0;
  const watch = setInterval(() => {
    const now = rss(child.pid);
    held = Math.max(held, now);
    if (Date.now() - begun > HANG_MS || now > RSS_LIMIT) {
      killed = true;
      child.kill(9);
    }
  }, 50);
  const [out, code] = await Promise.all([new Response(child.stdout).text(), child.exited]);
  clearInterval(watch);
  if (killed) return ["hang", null];
  margins.slowest = Math.max(margins.slowest, Date.now() - begun);
  margins.largest = Math.max(margins.largest, held);
  if (code !== 0) throw new Error(`rs/parity/render.ts: a case's process exited with ${code}`);
  return JSON.parse(out);
}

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
const hex = (bytes: Uint8Array) => Buffer.from(bytes).toString("hex");
const bits = (x: number) => {
  const view = new DataView(new ArrayBuffer(8));
  view.setFloat64(0, x);
  return hex(new Uint8Array(view.buffer));
};
const shown = (x: number) => (Object.is(x, -0) ? "-0" : String(x));

/** Input: text (as UTF-8) and raw bytes, in order. */
type Part = string | number[];
const utf8 = new TextEncoder();
function bytesOf(parts: Part[]): Uint8Array {
  const chunks = parts.map((p) => (typeof p === "string" ? utf8.encode(p) : Uint8Array.from(p)));
  const out = new Uint8Array(chunks.reduce((n, c) => n + c.length, 0));
  let at = 0;
  for (const c of chunks) {
    out.set(c, at);
    at += c.length;
  }
  return out;
}

const ESC = "\x1b";
const CSI = "\x1b[";
const OSC = "\x1b]";
const ST = "\x1b\\";

const WORDS = [
  "hello", "world", "$ ", "ls -la", "foo bar baz", "x", "  ", "a\tb", "0123456789", "The quick brown fox",
  "中文", "日本語テキスト", "한글", "ｆｕｌｌ", "é", "à́", "́", "́̂", "x⃝",
  "😀", "👍🏽", "👨‍👩‍👧", "🇯🇵", "♥️", "️", "​", "­", "\u{20000}", "\u{2fffd}x", "　",
  "각", "ᅠ", "Ω≈ç√", "█▓▒░", "─│┌┐└┘", "กิ่", "\u{e0001}", "\u{1d167}",
  "｡", "〿", "〈", "힣", "﻿", "\u{10ffff}", "\u{1f1e6}", "#$@[\\]^_`{|}~", "a`b", "q",
];
const CONTROLS = [
  "\r", "\n", "\r\n", "\b", "\b\b", "\t", "\x0b", "\x0c", "\x0e", "\x0f", "\x07", "\x00", "\x7f", "\x18", "\x1a", "\x05",
  "\u0084", "\u0085", "\u0088", "\u008d", "\u008e", "\u008f", "\u009b", "\u009d", "\u0090", "\u009c", "\u0098", "\u009e",
  "\u009f", "\u0099", "\u009a", "\u0080", "\u0083",
];
const INVALID: number[][] = [
  [0x80], [0xbf], [0xc0, 0x80], [0xc1, 0xbf], [0xc3], [0xe2, 0x82], [0xe2, 0x28, 0xa1], [0xed, 0xa0, 0x80],
  [0xef, 0xbb, 0xbf], [0xf0, 0x90, 0x80], [0xf4, 0x90, 0x80, 0x80], [0xf8, 0x88, 0x80, 0x80, 0x80], [0xfe], [0xff],
  [0xf0, 0x80, 0x80, 0x80], [0xe0, 0x80, 0x80], [0xc2, 0x41], [0xe2, 0x82, 0x41], [0xc2, 0x9b], [0xe2, 0x80, 0x94],
];
const ESCS = [
  "7", "8", "D", "E", "H", "M", "c", "N", "O", "n", "o", "|", "}", "~", "=", ">", "\\", "#8", "#3", "%@", "%G", "Z",
  "(0", "(B", "(A", ")0", "*0", "+0", "-A", ".0", "/A", "(4", "(K", "(R", "(=", "(Z", "(E", "(6", "(H", "(7", "(Q",
  "(Y", "(C", "(5", "(%5", "( 0", "(((0", " F", "6", "9", "F", "l", "m", "`", "P", "X", "^", "_", "]", "[",
];
const MODES = [1, 2, 3, 4, 6, 7, 12, 20, 25, 45, 47, 66, 1000, 1006, 1047, 1048, 1049, 2004, 2026, 0, 5, 9999];
/** CSI finals: [final, prefix, intermediate, largest count it may be given]. */
const FINALS: [string, string, string, number][] = [
  ["A", "", "", 1e9], ["B", "", "", 1e9], ["C", "", "", 1e9], ["D", "", "", 1e9], ["E", "", "", 1e9], ["F", "", "", 1e9],
  ["G", "", "", 1e9], ["H", "", "", 1e9], ["f", "", "", 1e9], ["`", "", "", 1e9], ["a", "", "", 1e9], ["d", "", "", 1e9],
  ["e", "", "", 1e9], ["I", "", "", 1e5], ["Z", "", "", 1e5], ["J", "", "", 4], ["K", "", "", 4], ["J", "?", "", 4],
  ["K", "?", "", 4], ["@", "", "", 1e9], ["P", "", "", 1e9], ["X", "", "", 1e9], ["L", "", "", 300], ["M", "", "", 300],
  ["S", "", "", 300], ["T", "", "", 300], ["b", "", "", 300], ["@", "", " ", 1e9], ["A", "", " ", 1e9],
  ["}", "", "'", 1e9], ["~", "", "'", 1e9], ["r", "", "", 30], ["s", "", "", 9], ["u", "", "", 9], ["g", "", "", 4],
  ["p", "", "!", 9], ["q", "", '"', 3], ["m", "", "", 300], ["c", "", "", 9], ["c", ">", "", 9], ["n", "", "", 9],
  ["n", "?", "", 9], ["p", "", "$", 9], ["p", "?", "$", 9], ["q", "", " ", 9], ["t", "", "", 30], ["x", "", "", 9],
];
const HUGE = ["99999999", "2147483647", "4294967296", "999999999999"];

function count(r: Rand, max: number): string {
  const n = r();
  if (n < 0.15) return "";
  if (n < 0.25) return "0";
  if (n < 0.65) return String(1 + below(r, Math.min(max, 12)));
  if (n < 0.85) return String(below(r, Math.min(max, 200)));
  if (max >= 1e9) return pick(r, HUGE);
  return String(below(r, max + 1));
}

function params(r: Rand, final: string, prefix: string, max: number): string {
  if (final === "h" || final === "l") {
    let s = String(pick(r, MODES));
    while (r() < 0.25) s += ";" + pick(r, MODES);
    return s;
  }
  if (final === "m") {
    const sgr = ["0", "1", "4", "7", "22", "38;5;196", "48;5;21", "38;2;1;2;3", "48:2::1:2:3", "38:5:1", "58;5;1", "4:3",
      "38;5", "38", "48;2;1", "39;49", "", "0;1", "1;0", "38:2:1:2:3:4:5:6", "38;2;1;2;3;0", "59", "8", "53"];
    let s = pick(r, sgr);
    while (r() < 0.3) s += ";" + pick(r, sgr);
    return s;
  }
  if (final === "r") {
    const n = () => pick(r, ["", "0", "1", "2", "3", String(1 + below(r, 30)), "99999999"]);
    return r() < 0.3 ? n() : n() + ";" + n();
  }
  if (final === "H" || final === "f") {
    const n = () => count(r, max);
    return r() < 0.3 ? n() : n() + ";" + n();
  }
  const roll = r();
  if (roll < 0.05) return Array.from({ length: 20 + below(r, 30) }, () => String(below(r, 3))).join(";");
  if (roll < 0.1) return count(r, max) + ":" + below(r, 9) + ":" + (r() < 0.5 ? "" : below(r, 9));
  if (roll < 0.13) return ";" + count(r, max);
  if (roll < 0.16) return count(r, max) + ";";
  if (roll < 0.2) return count(r, max) + ";" + count(r, max);
  return count(r, max);
}

function csi(r: Rand): string {
  if (r() < 0.06) {
    // anything: a prefix, parameters, intermediates and a final of the grammar
    const prefix = r() < 0.3 ? pick(r, ["?", ">", "<", "="]) : "";
    const inter = r() < 0.3 ? pick(r, [" ", "!", '"', "$", "'", "#", "%", "  ", "$!"]) : "";
    const final = String.fromCharCode(0x40 + below(r, 0x3f));
    return CSI + prefix + count(r, 99) + (r() < 0.3 ? ";" + count(r, 99) : "") + inter + final;
  }
  const [final, prefix0, inter, max] = pick(r, FINALS);
  const prefix = final === "h" || final === "l" ? (r() < 0.75 ? "?" : "") : prefix0;
  return CSI + prefix + params(r, final, prefix, max) + inter + final;
}

const modeCsi = (r: Rand) => CSI + (r() < 0.75 ? "?" : "") + params(r, "h", "?", 0) + pick(r, ["h", "l"]);

function strings(r: Rand): string {
  return pick(r, [
    OSC + "0;title" + "\x07",
    OSC + "2;a title" + ST,
    OSC + "7;file://host/home/user/proj" + "\x07",
    OSC + "8;;http://example.com" + ST + "link" + OSC + "8;;" + ST,
    OSC + "8;id=7;http://example.com\x07",
    OSC + "8;;\x07",
    OSC + "8; \u3000;\x07",
    OSC + "8;x;\x07",
    OSC + "8\x07",
    OSC + "08;;u\x07",
    OSC + "8;;u\u0084",
    OSC + "8;;u\x18",
    OSC + "8x;;u\x07",
    OSC + "133;A" + "\x07",
    OSC + "4;1;rgb:ff/00/00" + "\x07",
    OSC + "10;?" + "\x07",
    OSC + "0;unterminated",
    OSC + "0;c1 end\u009c",
    OSC + "0;bel\x18cancel",
    "\u009d0;c1 osc\x07",
    "\x1bP1$qm" + ST,
    "\x1bPq#0;2;0;0;0#0~~@@" + ST,
    "\x1bP+q544e" + ST,
    "\x1bP" + "unterminated dcs",
    "\u0090$q\"q\u009c",
    "\x1bXsos string" + ST,
    "\x1b^pm string" + ST,
    "\x1b_Gf=24;AAAA" + ST,
    "\u0098sos\u009c",
  ]);
}

function piece(r: Rand): Part {
  const roll = r();
  if (roll < 0.3) return pick(r, WORDS);
  if (roll < 0.45) return pick(r, CONTROLS);
  if (roll < 0.5) return pick(r, INVALID);
  if (roll < 0.6) return ESC + pick(r, ESCS);
  if (roll < 0.85) return csi(r);
  if (roll < 0.9) return modeCsi(r);
  if (roll < 0.95) return strings(r);
  if (roll < 0.97) return "x".repeat(below(r, 200));
  // a sequence cut short, or broken by what may come in the middle of one
  const s = csi(r);
  if (r() < 0.5) return s.slice(0, 1 + below(r, s.length - 1));
  const at = 2 + below(r, Math.max(1, s.length - 2));
  return s.slice(0, at) + pick(r, ["\x1b", "\x18", "\x1a", "\n", "\r", "\x07", "\u009c", "\x7f", "\x00"]) + s.slice(at);
}

// What a cell is written with: colours, flags, underline styles, links.
function attributes(r: Rand): string {
  const byte = () => String(pick(r, [0, 1, 32, 65, 128, 192, 216, 255, below(r, 256)]));
  return pick(r, [
    CSI + "38;2;" + byte() + ";" + byte() + ";" + byte() + "m",
    CSI + "48;2;" + byte() + ";" + byte() + ";" + byte() + "m",
    CSI + "48:2::" + byte() + ":" + byte() + ":" + byte() + "m",
    CSI + "38;5;" + byte() + "m",
    CSI + "48;5;" + byte() + "m",
    CSI + pick(r, ["31", "42", "93", "104", "39", "49", "1", "2", "3", "5", "7", "8", "9", "22", "23", "24", "25", "27", "28", "29", "53", "55", "59", "0", "4:3", "4:0", "4:", "21", "58;5;1"]) + "m",
    CSI + pick(r, ["0", "1", "2"]) + '"q',
    OSC + "8;;http://x" + ST,
    OSC + "8;;" + ST,
  ]);
}

// Some themes the grammar does not reach often by chance.
const THEMES: ((r: Rand) => Part[])[] = [
  // alt screen with scroll regions, IND/RI, and back
  (r) => [CSI + "?1049h", CSI + "H", CSI + "2J", "top", CSI + `${2 + below(r, 4)};${5 + below(r, 10)}r`, CSI + "5H",
    ...Array.from({ length: 3 + below(r, 10) }, () => pick(r, ["line\n", ESC + "M", ESC + "D", CSI + "L", CSI + "2M", CSI + "S", CSI + "T", "\u0084", "w\r\n"])),
    r() < 0.5 ? CSI + "?1049l" : "", "after"],
  // insert mode and wide characters at the edge
  (r) => [CSI + "4h", "abcdef", CSI + "3G", pick(r, ["中", "XY", "é", "😀"]), CSI + "4l", CSI + `${below(r, 8)}G`, "中文中文中文中文中文中文"],
  // origin mode and DECALN
  (r) => [ESC + "#8", CSI + `${1 + below(r, 3)};${3 + below(r, 6)}r`, CSI + "?6h", CSI + "2;2H", "o", ESC + "#8", CSI + "?6l", CSI + "H", "after"],
  // tabs: set, clear, forward, backward
  (r) => ["a\tb\tc", CSI + "3g", "\r", ESC + "H", CSI + "10G", ESC + "H", "\r\t1\t2", CSI + "0g", CSI + `${below(r, 5)}I`, "x", CSI + `${below(r, 5)}Z`, "y", CSI + "3g\r\tz"],
  // charsets: designate, shift, single shifts, DEC graphics
  (r) => [ESC + "(0", "lqqk\r\nx  x\r\nmqqj", ESC + "(B", ESC + ")0", "\x0e", "lqk", "\x0f", ESC + "*A", ESC + "n", "#", ESC + "N", "q", ESC + "o", "q", ESC + "(" + pick(r, ["K", "R", "=", "4", "E", "Z"]), "@[\\]{|}~"],
  // protection: DECSCA with selective and ordinary erase
  (r) => [CSI + "1\"q", "PROT", CSI + "0\"q", "free", CSI + pick(r, ["1", "2", "0", ""]) + "\"q", "more", CSI + "4G", CSI + pick(r, ["?K", "K", "?1K", "?2K", "?J", "?1J", "?2J", "X", "2X"]), r() < 0.5 ? CSI + "m" : "", "end"],
  // save/restore with charsets and alt screens
  (r) => [ESC + "(0", ESC + "7", ESC + "(B", CSI + "5;5H", CSI + "?1049h", "alt", ESC + "8", "q", CSI + "?1049l", CSI + "s", CSI + "3;3H", CSI + "u", "x", ESC + "8", "y", CSI + "?1048h", CSI + "H", CSI + "?1048l", "z"],
  // RIS and DECSTR in the middle
  (r) => ["before", CSI + "4h", CSI + "?7l", CSI + "20h", ESC + pick(r, ["c", "c"]), "after\nline", CSI + "!p", "x\ny"],
  // reverse wraparound and backspace over a wrapped line
  (r) => [CSI + "?45h", "x".repeat(25 + below(r, 20)), "\b".repeat(1 + below(r, 30)), "B", CSI + "?45l", "\b\bC"],
  // no wraparound
  (r) => [CSI + "?7l", "y".repeat(30 + below(r, 100)), "中", "é", CSI + "?7h", "z".repeat(below(r, 100))],
  // line insertion and deletion beyond the region
  (r) => ["1\r\n2\r\n3\r\n4\r\n5\r\n6", CSI + `${1 + below(r, 3)};${3 + below(r, 4)}r`, CSI + `${1 + below(r, 6)}H`, CSI + `${below(r, 400)}` + pick(r, ["L", "M", "S", "T"]), "x"],
  // columns: DECIC, DECDC, SL, SR
  (r) => ["abcdefghij\r\nklmnopqrst\r\nuvwxyz", CSI + "1;5H", CSI + `${below(r, 12)}` + pick(r, ["'}", "'~", " @", " A"]), "!"],
  // REP after various characters
  (r) => [pick(r, ["a", "中", "é", "😀", "\t", "x\r", ""]), CSI + `${below(r, 300)}b`, "|"],
  // erase in display from every position
  (r) => ["a".repeat(below(r, 400)), CSI + `${1 + below(r, 30)};${1 + below(r, 90)}H`, CSI + `${below(r, 4)}J`, "e"],
  // ED 3 with scrollback
  (r) => ["l\r\n".repeat(below(r, 60)), CSI + "3J", "after"],
  // LNM
  (r) => [CSI + "20h", "a\nb\x0bc\x0cd", CSI + "20l", "\ne\nf"],
  // C1 controls by code point
  (r) => ["one\u0085two\u0084three", "\u0088", "\r\t|", "\u009b5Dx", "\u009b2J", "\u009d0;t\u009cafter"],
];

// Recordings of real programs, varied.
function prompt(r: Rand, user = "user", host = pick(r, ["host", "laptop", "box"])): string {
  const cwd = pick(r, ["~", "~/proj", "/tmp", "~/src/wtx"]);
  return OSC + `7;file://${host}${cwd === "~" ? "/home/" + user : cwd.replace("~", "/home/" + user)}\x07` + CSI + "?2004h" + OSC + `0;${user}@${host}: ${cwd}\x07` +
    CSI + "01;32m" + `${user}@${host}` + CSI + "00m:" + CSI + "01;34m" + cwd + CSI + "00m$ ";
}
const REAL: ((r: Rand) => Part[])[] = [
  // a shell session
  (r) => {
    const parts: Part[] = [];
    for (let n = 1 + below(r, 4); n > 0; n--) {
      const cmd = pick(r, ["ls", "git status", "echo hi", "cat notes.txt", "make", "pwd"]);
      parts.push(prompt(r), cmd, "\r\n", CSI + "?2004l\r");
      for (let k = below(r, 6); k > 0; k--) parts.push(pick(r, ["README.md  src  rs", "On branch main", "hi", "/home/user/proj", "\x1b[01;34mdir\x1b[0m  file"]) + "\r\n");
    }
    parts.push(prompt(r));
    return parts;
  },
  // a progress bar redrawn with CR
  (r) => {
    const parts: Part[] = ["Downloading...\r\n"];
    const width = 10 + below(r, 40);
    for (let i = 0; i <= width; i += 1 + below(r, 5)) parts.push(`\r[${"#".repeat(i)}${" ".repeat(width - i)}] ${Math.round((100 * i) / width)}%`);
    parts.push(r() < 0.5 ? "\r\n" : "", "done");
    return parts;
  },
  // a spinner that erases and redraws lines above
  (r) => {
    const parts: Part[] = ["> task\r\n"];
    const frames = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴"];
    for (let i = below(r, 12); i > 0; i--) parts.push(CSI + "2K" + CSI + "1A" + CSI + "2K" + CSI + "G", `${pick(r, frames)} Working… (${i}s)\r\n`, CSI + "2m  esc to interrupt" + CSI + "22m");
    parts.push(CSI + "2K\r✓ Done\r\n");
    return parts;
  },
  // a full-screen TUI drawn in the alternate screen
  (r) => {
    const parts: Part[] = [CSI + "?1049h", CSI + "?25l", CSI + "H", CSI + "2J"];
    const w = 20 + below(r, 40);
    parts.push(CSI + "1;1H┌" + "─".repeat(w) + "┐");
    for (let y = 2; y < 2 + below(r, 10); y++) parts.push(CSI + `${y};1H│` + CSI + "7m" + `item ${y}`.padEnd(w) + CSI + "27m│");
    parts.push(CSI + "2;3r", CSI + "2;1H", ESC + "M", CSI + "r", CSI + "20;1H└" + "─".repeat(w) + "┘", CSI + "1;5H" + CSI + "K");
    if (r() < 0.5) parts.push(CSI + "?1049l", CSI + "?25h", "back\r\n");
    return parts;
  },
  // `clear`
  (r) => ["some output\r\nmore\r\n".repeat(1 + below(r, 20)), CSI + "H" + CSI + "2J" + (r() < 0.7 ? CSI + "3J" : ""), prompt(r)],
  // a pager
  (r) => {
    const parts: Part[] = [CSI + "?1049h", CSI + "?1h" + ESC + "=", "\r"];
    for (let i = 0; i < 5 + below(r, 30); i++) parts.push(`line ${i} of the file\r\n`);
    parts.push(CSI + "7m(END)" + CSI + "27m" + CSI + "K", "\r" + CSI + "K", CSI + "?1l" + ESC + ">", CSI + "?1049l");
    return parts;
  },
  // colored ls / git log output
  (r) => Array.from({ length: 1 + below(r, 30) }, (_, i) => `\x1b[33mcommit ${(i * 2654435761 >>> 0).toString(16)}\x1b[m\r\nAuthor: someone\r\n\r\n    message ${i}\r\n\r\n`),
];

type Size = [number, number];
const SIZES: Size[] = [
  [80, 24], [80, 24], [80, 24], [120, 40], [10, 2], [10, 2], [1, 1], [2, 1], [5, 3], [20, 5], [20, 5], [40, 10], [40, 10],
  [132, 43], [13, 7], [3, 2], [1, 5], [0, 0], [-1, -1], [100.7, 24], [10.5, 3], [7.25, 4], [0.5, 0.5], [2.5, 1], [NaN, NaN],
  [NaN, 10], [30, NaN], [4.75, 3], [65535, 2], [1000, 3], [3, 200], [-Infinity, 5], [16.9, 6],
];
const TAILS = [0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 2, 3, 5, 10, 24, 100, NaN, 0.5, 1.5, 2.25, -1, -0, 1e9, Infinity, -Infinity, 4294967295, 2 ** 53];
const OFFSETS = [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 2, 3, 7, NaN, 0.5, 2.5, -1, -2, 1e9, Infinity];

type Data = string | [string, number][];
type Case = { data: Data; bytes: Uint8Array; cols: number; rows: number; tail: number; offset: number; label: string };
const cases: Case[] = [];
function add(label: string, parts: Part[] | Uint8Array, cols: number, rows: number, tail = 0, offset = 0) {
  const bytes = parts instanceof Uint8Array ? parts : bytesOf(parts);
  cases.push({ data: hex(bytes), bytes, cols, rows, tail, offset, label });
}
/** A long input, as pieces repeated. */
function addLong(label: string, pieces: [Part[], number][], cols: number, rows: number, tail = 0, offset = 0) {
  const data: [string, number][] = pieces.map(([parts, times]) => [hex(bytesOf(parts)), times]);
  const total = data.reduce((n, [h, t]) => n + (h.length / 2) * t, 0);
  const bytes = new Uint8Array(total);
  let at = 0;
  for (const [h, t] of data) {
    const b = Buffer.from(h, "hex");
    for (let i = 0; i < t; i++, at += b.length) bytes.set(b, at);
  }
  cases.push({ data, bytes, cols, rows, tail, offset, label });
}

// Fixed cases first: each known corner once.
for (const [cols, rows] of [[80, 24], [1, 1], [10, 2], [NaN, NaN], [100.7, 24]] as Size[]) add("empty", [], cols, rows);
add("ED 1 at the bottom right of a fresh screen", ["abc", CSI + "24;80H", CSI + "1J", "xyz"], 80, 24);
add("ED 1 at the bottom right after a scroll", ["a\r\n".repeat(30), CSI + "24;80H", CSI + "1J", "xyz"], 80, 24);
add("ED 1 at the bottom right of the alternate screen", [CSI + "?1049h", "abc", CSI + "24;80H", CSI + "1J", "xyz"], 80, 24);
add("ED 1 at the bottom right, small scrollback", ["abc", CSI + "2;10H", CSI + "1J", "xyz"], 10, 2, 1);
add("DECSED 1 at the bottom right", ["abc", CSI + "5;20H", CSI + "?1J"], 20, 5);
add("REP of 2^30 + 1 characters", ["x", CSI + "1073741825b"], 80, 24);
add("REP of 2^29 + 1 two-unit characters", ["😀", CSI + "536870913b"], 80, 24);
add("REP of 2^31 - 1 characters", ["x", CSI + "2147483647b"], 10, 2);
add("REP of a million characters", ["ab", CSI + "1000000b"], 80, 24, 3);
add("REP after a wide character that did not fit", [CSI + "?7l", "x".repeat(79), "中", CSI + "1000b", "|"], 80, 24);
add("REP of a combining sequence", ["é", CSI + "5b"], 80, 24);
add("CHT and CBT 1e6 times", ["a", CSI + "1000000I", "b", CSI + "1000000Z", "c"], 80, 24);
add("IL and DL 1e5 times", ["1\r\n2\r\n3\r\n4", CSI + "2;3H", CSI + "100000L", "x", CSI + "100000M", "y"], 10, 5);
add("SU and SD 1e5 times", ["1\r\n2\r\n3\r\n4", CSI + "2;4r", CSI + "100000S", "x", CSI + "100000T", "y"], 10, 5);
for (const [rows, tail, offset] of [[24.5, 1, 0], [2.5, 1, 0], [1.5, 0.5, 0.5], [3.25, 0.5, 0], [2.5, 0, 1], [24.5, 0, 0], [24.5, 0.5, 0], [10.75, 2, 0.5]]) {
  add("a row count that is not an integer", ["hello\r\nworld"], 10, rows, tail, offset);
  add("a row count that is not an integer", ["hi"], 80, rows, tail, offset);
}
for (const cols of [10 + 1 / 3, 10 + 2 / 3, 5.9999999, 2.0000001, 2.5, 3.5]) {
  add("a column count that is not an integer", ["0123456789abcdef", CSI + "99G", "x", CSI + "@", CSI + "P", "\t", "y", "\r\n中文中文中文", CSI + "2;99H", "e\u0301", "中", CSI + "4h", "ab", CSI + "?7l", "cd中"], cols, 3);
}
// Found by a larger run of the generator: a character joined to one whose
// column is not an integer, wrapped (copyCellsFrom reads the strings of the
// line by parseInt of their keys); ED 1 in the last column of such a size.
add("a joined character wrapped from a fractional column", Uint8Array.from(Buffer.from("1b50756e7465726d696e61746564206463731b5b326d1b5b39471b5b302271e299a5efb88f1b5b33383b353b3235356d1b5d383b3b1b5c1b5b36781b5d383b3b1b5cc2831b5b34383b323b36353b3235353b3231366d071b5d383b3b687474703a2f2f781b5c1b5b3e3463", "hex")), 10 / 3, 4, 3);
add("a joined character wrapped from a fractional column", Uint8Array.from(Buffer.from("f09d85a71b5d383b3b687474703a2f2f781b5ce29688e29693e29692e296911b5b3447ed9ea31b5b34383b353b316d1b6d1b5b3b30481b5b33383b353b3132386d1b5d383b3b1b5c1b5b39601b5b3022711b5b34383b353b3139326d61cc80cc81", "hex")), 10 / 3, 4, 1);
add("ED 1 in the last column of a fractional size", [CSI + "99G", CSI + "1J"], 241 / 3, 1);
add("ED 1 in the last column of a fractional size", [CSI + "48;5;209m", "中文", CSI + "11C", CSI + "1J"], 22 / 3, 1);
add("a scrollback of -rows (offsetN negative)", ["1\r\n2\r\n3\r\n4"], 10, 2, 1, -3);
add("a scrollback of 0", ["1\r\n2\r\n3\r\n4\r\n" + "x".repeat(30)], 10, 2, 1, -2);
add("a scrollback below 0 (the option's default)", ["l\r\n".repeat(1200), "end"], 10, 2, 3, -20);
add("a scrollback that is not an integer", ["hi\r\n".repeat(5)], 10, 2, 0.5, 0);
add("tailN and offsetN that sum to an integer", ["1\r\n2\r\n3\r\n4\r\n5\r\n6"], 10, 2, 0.5, 1.5);
add("NaN offsetN with tailN", ["1\r\n2\r\n3\r\n4\r\n5\r\n6"], 10, 2, 2, NaN);
add("NaN tailN with offsetN", ["1\r\n2\r\n3\r\n4\r\n5\r\n6"], 10, 2, NaN, 1);
add("NaN rows with tailN", ["1\r\n2\r\n3"], 10, NaN, 2, 0);
add("trailing whitespace of every kind", ["a  　  ﻿", "\r\n", "　 ", "\r\n", "b​"], 20, 5);
add("a combined cell rewritten", ["é", CSI + "D", "x", CSI + "D", "̂"], 10, 2);

// Every 131072 bytes xterm decodes on its own, keeping what a split
// character began.
const fill = (n: number) => [["a"] as Part[], n] as [Part[], number];
for (const [tail, bytes] of [
  [1, [0xe2, 0x82, 0xac]],
  [1, [0xf0, 0x9f, 0x98, 0x80]],
  [1, [0xe2, 0x80, 0x94]],
  [1, [0xc3, 0xa9]],
  [1, [0xc1, 0xbf, 0x41]],
  [1, [0xe2, 0x41]],
  [1, [0xf0, 0x9f, 0x41]],
  [2, [0xe2, 0x80, 0x80, 0x94]],
] as [number, number[]][]) {
  for (const before of [131071, 131070]) addLong("a character split between chunks", [fill(before), [[bytes], 1], [["\r\nend"], 1]], 80, 24, tail);
}
addLong("scrollback overflow, 300 KB", [[["line of output\r\n"], 20000], [["last"], 1]], 40, 10, 3, 2);
addLong("scrollback overflow, small buffer", [[["0123456789abc\r\n"], 5000], [["z"], 1]], 10, 2, 2, 1);
addLong("a long line wrapping many times", [[["abcdefghij"], 30000]], 80, 24, 5);
addLong("the alternate screen redrawn many times", [[[CSI + "?1049h", CSI + "H", CSI + "2J", "frame", CSI + "?1049l"], 3000]], 80, 24, 2);

// Generated cases.
const r = random(0x5eed);
// Columns whose cells' indices times 3 are integers that are not theirs.
const THIRDS = [10 + 1 / 3, 10 + 2 / 3, 7 + 1 / 3, 20 + 2 / 3, 3 + 1 / 3, 80 + 1 / 3, 2 + 2 / 3, 4.333333333333333, 1000.0000000000001, 100.00000000000001];
for (let n = 0; n < 400; n++) {
  const parts: Part[] = [];
  for (let k = 1 + below(r, 14); k > 0; k--) {
    const roll = r();
    parts.push(roll < 0.35 ? attributes(r) : roll < 0.45 ? CSI + pick(r, ["99G", "2;99H", "99C", "4h", "4l", "?7l", "@", "P", "X", "K", "J"]) : piece(r));
  }
  add(`fractional columns ${n}`, parts, pick(r, THIRDS), pick(r, [1, 2, 3, 4, 5, 8]), pick(r, [0, 0, 1, 3]), pick(r, [0, 0, 1]));
}
const pickSize = (): Size => (r() < 0.04 ? [pick(r, [1, 2, 5, 10, 80]), 1 + below(r, 6) + pick(r, [0.5, 0.25])] : pick(r, SIZES));
for (let n = 0; n < 2600; n++) {
  const [cols, rows] = pickSize();
  const parts: Part[] = [];
  for (let k = 1 + below(r, 12); k > 0; k--) parts.push(piece(r));
  // Small screens and small scrollbacks are where the corners are; keep the
  // output of a big screen short.
  const tail = Number.isInteger(rows) ? pick(r, TAILS) : pick(r, [0, 1, 0.5, 2]);
  const offset = Number.isInteger(rows) ? pick(r, OFFSETS) : pick(r, [0, 0.5, 1]);
  add(`grammar ${n}`, parts, cols, rows, tail, offset);
}
for (let n = 0; n < 900; n++) {
  const parts: Part[] = [];
  for (let k = 1 + below(r, 3); k > 0; k--) {
    parts.push(...pick(r, THEMES)(r));
    for (let j = below(r, 4); j > 0; j--) parts.push(piece(r));
  }
  const [cols, rows] = r() < 0.7 ? pick(r, [[10, 2], [20, 5], [40, 10], [13, 7], [80, 24], [5, 3], [30, 8]] as Size[]) : pickSize();
  add(`theme ${n}`, parts, cols, rows, pick(r, [0, 0, 0, 1, 2, 3, 5]), pick(r, [0, 0, 0, 1, 2]));
}
for (let n = 0; n < 500; n++) {
  const parts: Part[] = [];
  for (let k = 1 + below(r, 3); k > 0; k--) parts.push(...pick(r, REAL)(r));
  const [cols, rows] = pick(r, [[80, 24], [80, 24], [120, 40], [40, 10], [20, 5], [10, 2], [300, 100], [100.7, 24], [NaN, NaN]] as Size[]);
  const tail = pick(r, [0, 0, 1, 3, 10, 50, NaN]);
  add(`real ${n}`, parts, cols, rows, tail, pick(r, [0, 0, 0, 1, 5]));
}

// ── record ──────────────────────────────────────────────────────────────────

// The cases that may never end go first, each in a process of its own, four
// at a time, while this process does nothing but watch them: a render here
// holds this thread for up to a second on a fast machine (several on a slow
// one), and a process that ended meanwhile would be noticed only after it,
// with more than HANG_MS gone (a case that ends in 1 s recorded as a hang).
// The cases run here follow. Each fills its own slot, so the order of
// running changes nothing in the recording.
const running = new Set<Promise<void>>();
const slots: (string | null)[] = new Array(cases.length).fill(null);
const inAChild = (c: (typeof cases)[number]) => (Number.isFinite(c.rows) && !Number.isInteger(c.rows)) || (Number.isFinite(c.cols) && !Number.isInteger(c.cols));
const order = [...cases.keys()].sort((a, b) => Number(inAChild(cases[b])) - Number(inAChild(cases[a])));
for (const i of order) {
  const c = cases[i];
  const record = ([kind, text]: [Kind, string | null]) => {
    slots[i] = JSON.stringify([c.data, bits(c.cols), bits(c.rows), bits(c.tail), bits(c.offset), kind, text === null ? null : text.toWellFormed(), `${c.label} (${shown(c.cols)}x${shown(c.rows)}, tail ${shown(c.tail)}, offset ${shown(c.offset)})`]);
  };
  if (inAChild(c)) {
    // At most four at a time.
    while (running.size >= 4) await Promise.race(running);
    const p: Promise<void> = inChild(c.bytes, c.cols, c.rows, c.tail, c.offset).then((res) => {
      running.delete(p);
      record(res);
    });
    running.add(p);
  } else {
    // The first case run here: every process of its own has ended.
    await Promise.all(running);
    record(await inProcess(c.bytes, c.cols, c.rows, c.tail, c.offset));
  }
}
await Promise.all(running);

const text = `{"xterm":${JSON.stringify(xtermVersion)},"cases":[\n${slots.join(",\n")}\n]}\n`;
Object.assign(console, quiet);
const counts: Record<string, number> = {};
for (const s of slots) {
  const kind = JSON.parse(s!)[5];
  counts[kind] = (counts[kind] ?? 0) + 1;
}
const summary = `${cases.length} cases (${Object.entries(counts).map(([k, n]) => `${n} ${k}`).join(", ")}), ${(text.length / 1e6).toFixed(2)} MB; of those in a process of their own, the slowest that ended took ${margins.slowest} ms and the largest held ${Math.round(margins.largest / 1e6)} MB (a hang: ${HANG_MS} ms or ${RSS_LIMIT / 1e6} MB)`;
if (check) {
  if (!existsSync(file) || readFileSync(file, "utf8") !== text) {
    console.error(`rs/src/testdata/render.json is not what this bun (${Bun.version}) records: ${summary}; run \`bun rs/parity/render.ts\``);
    // --diff: each case that differs, by its index and label, with how it
    // ended there and here; at most 40 shown.
    if (process.argv.includes("--diff") && existsSync(file)) {
      const was: unknown[][] = JSON.parse(readFileSync(file, "utf8")).cases;
      const now = slots.map((s) => JSON.parse(s!) as unknown[]);
      let differ = 0;
      for (let i = 0; i < Math.max(was.length, now.length); i++) {
        if (JSON.stringify(was[i]) === JSON.stringify(now[i])) continue;
        if (differ++ < 40) {
          const text = (c: unknown[] | undefined) => (c ? `${c[5]} ${JSON.stringify(c[6])?.slice(0, 200)}` : "(none)");
          console.error(`  case ${i} ${JSON.stringify((now[i] ?? was[i])?.[7])}:\n    was ${text(was[i])}\n    now ${text(now[i])}`);
        }
      }
      console.error(`  ${differ} of ${now.length} cases differ`);
    }
    process.exit(1);
  }
  console.error(`rs/src/testdata/render.json is what bun ${Bun.version} records: ${summary}`);
} else {
  writeFileSync(file, text);
  console.error(`recorded rs/src/testdata/render.json with bun ${Bun.version}: ${summary}`);
}
process.exit(0);
