/**
 * WorkspaceTerminal — xterm.js terminal connected via WebSocket.
 *
 * No tmux — text selection, scroll, and copy all work natively.
 *
 * Features:
 * - VS Code Light/Dark Modern themes with system auto-switch
 * - OSC 11 background color query response (dark/light detection for shell programs)
 * - CJK double-width (Unicode11Addon)
 * - Clickable URLs with wrapped-URL reconstruction
 * - DOM rendering by default (real text, so page-reading extensions such as
 *   10ten Japanese Reader work); `renderer="webgl"` draws on the GPU instead
 * - Auto-copy on selection, Cmd+C/V clipboard
 * - ResizeObserver for responsive fit
 * - Auto-reconnect on disconnect (2s)
 */
import { useEffect, useRef, useState } from "react";
import { Terminal } from "@xterm/xterm";
import { TerminalReplay } from "./replay";
import { ClipboardAddon } from "@xterm/addon-clipboard";
import { FitAddon } from "@xterm/addon-fit";
import { SearchAddon } from "@xterm/addon-search";
import { Unicode11Addon } from "@xterm/addon-unicode11";
import { WebLinksAddon } from "@xterm/addon-web-links";
import { WebglAddon } from "@xterm/addon-webgl";
import "@xterm/xterm/css/xterm.css";

type ITheme = NonNullable<ConstructorParameters<typeof Terminal>[0]>["theme"];

export interface WTxProps {
  /** WebSocket URL path or full URL (e.g. "/api/terminal") */
  wsUrl: string;
  /** Working directory for the terminal session */
  cwd?: string;
  /** Attach to an existing named session (e.g. "agent-123") */
  session?: string;
  /** Called when the shell changes directory (OSC 7) */
  onCwdChange?: (cwd: string) => void;
  /** Command to send to the terminal once the WebSocket connection opens */
  initialCmd?: string;
  /** Called whenever the terminal receives output from the server */
  onActivity?: () => void;
  /** Called once xterm has parsed a reconnect, including restored input modes. */
  onReplayEnd?: (term: Terminal, info: { bytes: number; modesRestored: boolean }) => void;
  /** Override the dark theme (defaults to VS Code Dark Modern) */
  darkTheme?: ITheme;
  /** Override the light theme (defaults to VS Code Light Modern) */
  lightTheme?: ITheme;
  /** Wrapper className (default fills container) */
  className?: string;
  /**
   * Show a bottom status bar with the connection state and, for `cwd` sessions,
   * a restart button that kills the shell and everything in it and starts a new
   * one, for every tab attached to the session.
   */
  statusBar?: boolean;
  /**
   * "dom" (default) renders real text nodes, which page-reading extensions
   * (e.g. 10ten Japanese Reader) need. "webgl" draws on the GPU; it is not
   * automatically cheaper: with a large terminal and constantly redrawing
   * output it measured ~6x the total browser CPU of "dom". Switching applies live.
   */
  renderer?: TerminalRenderer;
  /** Called with the renderer actually in use (WebGL falls back to DOM if unavailable or its context is lost). */
  onRendererChange?: (renderer: TerminalRenderer) => void;
}

export type TerminalRenderer = "webgl" | "dom";

const STATUS_BAR_HEIGHT = 24;

const WS_STATUS_LABEL = {
  connecting: "connecting…",
  connected: "connected",
  reconnecting: "reconnecting…",
  ended: "session ended",
} as const;

// idle → confirm (second click required, the restart kills running programs) →
// restarting → idle, or a failure that shows briefly before returning to idle.
type RestartState = "idle" | "confirm" | "restarting" | "unsupported" | "failed";
const CONFIRM_MS = 3000;
const RESTART_TIMEOUT_MS = 10_000;
const RESTART_ERROR_MS = 6000;

// VS Code "Light Modern" terminal theme
const defaultLightTheme: ITheme = {
  background: "#ffffff",
  foreground: "#3b3b3b",
  cursor: "#005fb8",
  cursorAccent: "#ffffff",
  selectionBackground: "#add6ff",
  selectionForeground: "#3b3b3b",
  selectionInactiveBackground: "#d4d4d4",
  black: "#000000",
  red: "#cd3131",
  green: "#00bc00",
  yellow: "#949800",
  blue: "#0451a5",
  magenta: "#bc05bc",
  cyan: "#0598bc",
  white: "#555555",
  brightBlack: "#666666",
  brightRed: "#cd3131",
  brightGreen: "#14ce14",
  brightYellow: "#b5ba00",
  brightBlue: "#0451a5",
  brightMagenta: "#bc05bc",
  brightCyan: "#0598bc",
  brightWhite: "#a5a5a5",
};

// VS Code "Dark Modern" terminal theme
const defaultDarkTheme: ITheme = {
  background: "#1f1f1f",
  foreground: "#cccccc",
  cursor: "#aeafad",
  cursorAccent: "#1f1f1f",
  selectionBackground: "#264f78",
  selectionForeground: "#ffffff",
  selectionInactiveBackground: "#3a3d41",
  black: "#000000",
  red: "#cd3131",
  green: "#0dbc79",
  yellow: "#e5e510",
  blue: "#2472c8",
  magenta: "#bc3fbc",
  cyan: "#11a8cd",
  white: "#e5e5e5",
  brightBlack: "#666666",
  brightRed: "#f14c4c",
  brightGreen: "#23d18b",
  brightYellow: "#f5f543",
  brightBlue: "#3b8eea",
  brightMagenta: "#d670d6",
  brightCyan: "#29b8db",
  brightWhite: "#e5e5e5",
};

const prefersDark =
  typeof window !== "undefined" ? window.matchMedia("(prefers-color-scheme: dark)") : null;

// Convert #rrggbb to OSC rgb:RRRR/GGGG/BBBB (16-bit per channel, duplicate byte)
function hexToOscRgb(hex: string): string {
  const r = hex.slice(1, 3);
  const g = hex.slice(3, 5);
  const b = hex.slice(5, 7);
  return `rgb:${r}${r}/${g}${g}/${b}${b}`;
}

export default function WTx({
  wsUrl,
  cwd,
  session,
  onCwdChange,
  initialCmd,
  onActivity,
  onReplayEnd,
  darkTheme = defaultDarkTheme,
  lightTheme = defaultLightTheme,
  className = "",
  statusBar = false,
  renderer = "dom",
  onRendererChange,
}: WTxProps) {
  const getTheme = (): ITheme => (prefersDark?.matches ? darkTheme : lightTheme);
  const wrapperRef = useRef<HTMLDivElement>(null);
  const containerRef = useRef<HTMLDivElement>(null);
  const onCwdChangeRef = useRef(onCwdChange);
  onCwdChangeRef.current = onCwdChange;
  const onActivityRef = useRef(onActivity);
  onActivityRef.current = onActivity;
  const onReplayEndRef = useRef(onReplayEnd);
  onReplayEndRef.current = onReplayEnd;
  const wsRef = useRef<WebSocket | null>(null);
  const termRef = useRef<Terminal | null>(null);
  const attachUrlRef = useRef<string | null>(null);
  const [restartState, setRestartState] = useState<RestartState>("idle");
  const restartTimerRef = useRef<number | undefined>(undefined);
  const rendererRef = useRef(renderer);
  rendererRef.current = renderer;
  const onRendererChangeRef = useRef(onRendererChange);
  onRendererChangeRef.current = onRendererChange;
  // The WebGL addon and the terminal it was loaded on (StrictMode and
  // reconnects create new terminals; a stale addon must not count).
  const webglRef = useRef<{ term: Terminal; addon: WebglAddon } | null>(null);
  /** Load or drop the WebGL addon to match the requested renderer. */
  const applyRenderer = (term: Terminal) => {
    if (webglRef.current && webglRef.current.term !== term) webglRef.current = null;
    if (rendererRef.current === "webgl" && !webglRef.current) {
      try {
        const webgl = new WebglAddon();
        webgl.onContextLoss(() => {
          webgl.dispose();
          if (webglRef.current?.addon === webgl) webglRef.current = null;
          onRendererChangeRef.current?.("dom");
        });
        term.loadAddon(webgl);
        webglRef.current = { term, addon: webgl };
      } catch {
        // No WebGL2 here: stay on the DOM renderer.
      }
    } else if (rendererRef.current === "dom" && webglRef.current) {
      webglRef.current.addon.dispose();
      webglRef.current = null;
    }
    onRendererChangeRef.current?.(webglRef.current ? "webgl" : "dom");
  };
  const [wsStatus, setWsStatus] = useState<"connecting" | "connected" | "reconnecting" | "ended">(
    "connecting",
  );

  useEffect(() => {
    if (!containerRef.current) return;
    // Wait until cwd (or an explicit session) is known. Connecting without
    // either makes the server reject the WS, and previously caused a stray
    // ~/ws fallback session to be created.
    if (wsUrl === "/api/terminal" && !cwd && !session) return;
    let disposed = false;

    const init = async () => {
      if (disposed) return;

      const term = new Terminal({
        cursorBlink: true,
        fontSize: 14,
        lineHeight: 1.2,
        allowProposedApi: true,
        rightClickSelectsWord: true,
        scrollback: 10000,
        fontFamily:
          "'Cascadia Code', 'Fira Code', 'JetBrains Mono', 'Consolas', 'Menlo', 'Monaco', 'Courier New', 'Noto Sans Mono CJK SC', monospace",
        theme: getTheme(),
        // Override the built-in OSC 8 hyperlink handler so it does NOT show
        // the default `window.confirm("Do you want to navigate to …")` prompt.
        linkHandler: {
          activate(_event, text) {
            window.open(text, "_blank", "noopener");
          },
        },
      });

      termRef.current = term;
      const replay = new TerminalReplay(term);

      // Theme auto-switch
      const onThemeChange = () => {
        term.options.theme = getTheme();
        if (wrapperRef.current) {
          wrapperRef.current.style.backgroundColor = getTheme()?.background ?? "#000000";
          wrapperRef.current.style.color = getTheme()?.foreground ?? "#cccccc";
        }
        // Applying a browser theme is not terminal input. Programs can query
        // the background with OSC 11; do not inject unsolicited CSI bytes.
      };
      prefersDark?.addEventListener("change", onThemeChange);

      // --- Addons ---
      const fitAddon = new FitAddon();
      const unicode11Addon = new Unicode11Addon();
      // Clickable URLs — reconstruct URLs that wrap across terminal lines.
      // range.start.y is viewport-relative; add buf.viewportY for absolute buffer row.
      // isWrapped on row N means row N is a continuation of row N-1.
      const webLinksAddon = new WebLinksAddon(((
        _event: MouseEvent,
        uri: string,
        range: { start: { y: number } },
      ) => {
        let fullUrl = uri;
        try {
          const buf = term.buffer.active;
          const startRow = range.start.y + buf.viewportY; // absolute buffer row
          for (let row = startRow + 1; row < buf.length; row++) {
            const line = buf.getLine(row);
            if (!line || !line.isWrapped) break;
            fullUrl += line.translateToString(true);
          }
          fullUrl = fullUrl.replace(/[\s\x00-\x1f]+$/, "");
        } catch {
          /* fallback to uri */
        }
        window.open(fullUrl, "_blank", "noopener");
      }) as any);
      const searchAddon = new SearchAddon();
      const clipboardAddon = new ClipboardAddon();

      term.loadAddon(fitAddon);
      term.loadAddon(unicode11Addon);
      term.loadAddon(webLinksAddon);
      term.loadAddon(searchAddon);
      term.loadAddon(clipboardAddon);
      term.unicode.activeVersion = "11";

      term.open(containerRef.current!);
      applyRenderer(term);

      // --- OSC 11: background color query (used by shell programs for dark/light detection) ---
      // Programs send \e]11;?\a to query background; we reply via the PTY input path (wsRef).
      term.parser.registerOscHandler(11, (data) => {
        if (data === "?") {
          const bg = getTheme()?.background ?? "#000000";
          const reply = `\x1b]11;${hexToOscRgb(bg)}\x1b\\`;
          if (replay.acceptingInput && wsRef.current?.readyState === WebSocket.OPEN) {
            wsRef.current.send(reply);
          }
        }
        return true;
      });

      // --- Clipboard ---
      // Auto-copy on selection (like iTerm2)
      term.onSelectionChange(() => {
        const sel = term.getSelection();
        if (sel) navigator.clipboard.writeText(sel).catch(() => {});
      });

      let ws: WebSocket | null = null;
      const setWs = (w: WebSocket | null) => {
        ws = w;
        wsRef.current = w;
      };

      // Ctrl/Cmd+C: copy selection if selected, otherwise send SIGINT
      // Paste is handled natively by xterm.js via the browser paste event
      term.attachCustomKeyEventHandler((e) => {
        // Ctrl/Cmd+Shift+PageUp/PageDown belong to the browser (move tab):
        // returning false makes xterm skip the key without preventDefault.
        if ((e.ctrlKey || e.metaKey) && e.shiftKey && (e.key === "PageUp" || e.key === "PageDown")) {
          return false;
        }
        if (e.type === "keydown" && (e.ctrlKey || e.metaKey) && e.key === "c") {
          if (term.hasSelection()) {
            navigator.clipboard.writeText(term.getSelection()).catch(() => {});
            term.clearSelection();
            return false;
          }
        }
        return true;
      });

      // Expose for debugging
      (window as any).__term = term;
      (window as any).__fitAddon = fitAddon;

      // --- Fit ---
      // The session runs at the SMALLEST size among every tab attached to it
      // (the server negotiates; see negotiateSize). This tab reports the size
      // its pane could show as its cap, and clamps its xterm to the size the
      // server announces, so a wider tab shows the same unwrapped lines rather
      // than hard-wrapping the narrower tab's output mid-word. Reporting the
      // pane size rather than the clamped size is what lets the session grow
      // back when the small tab leaves.
      let sessionSize: { cols: number; rows: number } | null = null;
      let lastReported = "";
      const reportCap = (cols: number, rows: number) => {
        const key = `${cols}x${rows}`;
        if (key === lastReported || ws?.readyState !== WebSocket.OPEN) return;
        lastReported = key;
        ws.send(JSON.stringify({ type: "resize", cols, rows }));
      };
      const fitClamped = () => {
        const dims = fitAddon.proposeDimensions();
        if (!dims || !dims.cols || !dims.rows) return;
        const cols = sessionSize ? Math.min(dims.cols, sessionSize.cols) : dims.cols;
        const rows = sessionSize ? Math.min(dims.rows, sessionSize.rows) : dims.rows;
        if (term.cols !== cols || term.rows !== rows) term.resize(cols, rows);
        reportCap(dims.cols, dims.rows);
      };
      let fitRaf = 0;
      const debouncedFit = () => {
        cancelAnimationFrame(fitRaf);
        fitRaf = requestAnimationFrame(() => {
          if (disposed) return;
          const buf = term.buffer.active;
          const wasAtBottom = buf.baseY + term.rows >= buf.length;
          fitClamped();
          if (wasAtBottom) term.scrollToBottom();
        });
      };

      await document.fonts.ready;
      // Wait for container dimensions to stabilise (mobile browsers may report
      // 0 or tiny height on early frames while flex layout settles).
      let stableCount = 0,
        lastStableH = 0;
      for (let i = 0; i < 60; i++) {
        await new Promise((r) => requestAnimationFrame(r));
        if (disposed) {
          term.dispose();
          return;
        }
        const { clientWidth, clientHeight } = containerRef.current ?? {};
        if (clientWidth && clientHeight && clientHeight === lastStableH) {
          if (++stableCount >= 3) break;
        } else {
          stableCount = 0;
          lastStableH = clientHeight ?? 0;
        }
      }
      if (disposed) {
        term.dispose();
        return;
      }
      fitClamped();
      // Belt-and-suspenders: force refit at 300 ms and 800 ms after init in
      // case ResizeObserver doesn't fire on mobile (e.g. Firefox Android).
      setTimeout(() => {
        if (!disposed) fitClamped();
      }, 300);
      setTimeout(() => {
        if (!disposed) fitClamped();
      }, 800);

      // --- WebSocket ---
      const protocol = window.location.protocol === "https:" ? "wss:" : "ws:";
      const base =
        wsUrl.startsWith("ws://") || wsUrl.startsWith("wss://")
          ? wsUrl
          : `${protocol}//${window.location.host}${wsUrl}`;
      const params = new URLSearchParams({
        cols: String(term.cols),
        rows: String(term.rows),
        ...(cwd && { cwd }),
        ...(session && { session }),
      });
      const absUrl = `${base}?${params}`;
      attachUrlRef.current = absUrl;

      term.onData((data) => {
        if (replay.acceptingInput && ws?.readyState === WebSocket.OPEN) ws.send(data);
      });

      // Size reports go through fitClamped (the pane size, not the clamped
      // xterm size — see above), never from onResize, or a clamp would be
      // reported back as this tab's cap and the session could never grow.

      // Heartbeat: ping every 10s; if no pong within 8s, force-reconnect.
      // Catches zombie sockets where readyState=OPEN but data doesn't flow.
      let heartbeatInterval: number | undefined;
      let pongTimer: number | undefined;
      const HEARTBEAT_MS = 10_000;
      const PONG_TIMEOUT_MS = 8_000;
      const stopHeartbeat = () => {
        if (heartbeatInterval) window.clearInterval(heartbeatInterval);
        if (pongTimer) window.clearTimeout(pongTimer);
        heartbeatInterval = undefined;
        pongTimer = undefined;
      };
      const startHeartbeat = () => {
        stopHeartbeat();
        heartbeatInterval = window.setInterval(() => {
          if (!ws || ws.readyState !== WebSocket.OPEN) return;
          ws.send(JSON.stringify({ type: "ping", t: Date.now() }));
          if (pongTimer) window.clearTimeout(pongTimer);
          pongTimer = window.setTimeout(() => {
            // No pong — treat connection as dead. Closing triggers onclose → reconnect.
            try {
              ws?.close();
            } catch {
              /* ignore */
            }
          }, PONG_TIMEOUT_MS);
        }, HEARTBEAT_MS);
      };

      const connect = () => {
        if (disposed) return;
        const newWs = new WebSocket(absUrl);
        let history: { bytes: number; modesRestored: boolean } | undefined;
        setWs(newWs);
        newWs.binaryType = "arraybuffer";

        newWs.onopen = () => {
          setWsStatus("connected");
          debouncedFit();
          newWs.send(JSON.stringify({ type: "resize", cols: term.cols, rows: term.rows }));
          if (initialCmd) newWs.send(initialCmd + "\n");
          startHeartbeat();
        };

        newWs.onmessage = (e) => {
          onActivityRef.current?.();
          if (typeof e.data === "string") {
            try {
              const msg = JSON.parse(e.data);
              if (msg.type === "replay-start") {
                history = { bytes: 0, modesRestored: msg.modesRestored === true };
                replay.begin();
                return;
              }
              if (msg.type === "replay-end") {
                const info = history;
                history = undefined;
                replay.end(() => {
                  if (!disposed && info && ws === newWs) onReplayEndRef.current?.(term, info);
                });
                return;
              }
              if (msg.type === "pong") {
                if (pongTimer) window.clearTimeout(pongTimer);
                pongTimer = undefined;
                return;
              }
              if (msg.type === "cwd" && msg.path) {
                onCwdChangeRef.current?.(msg.path);
                (window as any).__termCwd = msg.path;
                return;
              }
              if (msg.type === "size" && msg.cols && msg.rows) {
                sessionSize = { cols: Number(msg.cols), rows: Number(msg.rows) };
                fitClamped();
                return;
              }
            } catch {
              // not a control message — fall through
            }
            term.write(e.data);
          } else {
            if (history) history.bytes += e.data.byteLength;
            term.write(e.data instanceof ArrayBuffer ? new Uint8Array(e.data) : e.data);
          }
        };

        newWs.onclose = (ev) => {
          stopHeartbeat();
          if (disposed) return;
          // Server closed because the session is gone (1000 normal, 1008 policy).
          // Don't reconnect — the buffer/logs were already replayed.
          if (ev.code === 1000 || ev.code === 1008) {
            setWsStatus("ended");
            return;
          }
          setWsStatus("reconnecting");
          setTimeout(connect, 2000);
        };

        newWs.onerror = () => {
          setWsStatus("reconnecting");
        };
      };

      connect();

      // --- ResizeObserver ---
      const observer = new ResizeObserver(debouncedFit);
      if (wrapperRef.current) observer.observe(wrapperRef.current);

      // Periodic refit fallback
      let lastW = 0;
      let lastH = 0;
      const fitInterval = setInterval(() => {
        if (disposed || !wrapperRef.current) return;
        const { clientWidth: w, clientHeight: h } = wrapperRef.current;
        if (w !== lastW || h !== lastH) {
          lastW = w;
          lastH = h;
          fitAddon.fit();
        }
      }, 300);

      // Initial wrapper background
      if (wrapperRef.current) {
        wrapperRef.current.style.backgroundColor = getTheme()?.background ?? "#000000";
        wrapperRef.current.style.color = getTheme()?.foreground ?? "#cccccc";
      }

      return () => {
        disposed = true;
        stopHeartbeat();
        cancelAnimationFrame(fitRaf);
        clearInterval(fitInterval);
        observer.disconnect();
        prefersDark?.removeEventListener("change", onThemeChange);
        ws?.close();
        setWs(null);
        attachUrlRef.current = null;
        termRef.current = null;
        if (webglRef.current?.term === term) webglRef.current = null;
        term.dispose();
      };
    };

    let cleanup: (() => void) | undefined;
    init().then((fn) => {
      cleanup = fn;
    });

    return () => {
      disposed = true;
      cleanup?.();
    };
  }, [wsUrl, cwd, session]);

  useEffect(() => {
    if (termRef.current) applyRenderer(termRef.current);
  }, [renderer]);

  useEffect(() => () => window.clearTimeout(restartTimerRef.current), []);

  const showRestartState = (state: RestartState, forMs: number) => {
    setRestartState(state);
    window.clearTimeout(restartTimerRef.current);
    restartTimerRef.current = window.setTimeout(() => setRestartState("idle"), forMs);
  };

  // Restarts over a short-lived second socket. The server moves this tab's
  // existing socket to the new shell, so the terminal itself needs no reconnect.
  const restartSession = () => {
    if (!attachUrlRef.current) return;
    window.clearTimeout(restartTimerRef.current);
    setRestartState("restarting");
    const socket = new WebSocket(`${attachUrlRef.current}&restart=1`);
    let settled = false;
    const settle = (error?: "unsupported" | "failed") => {
      if (settled) return;
      settled = true;
      window.clearTimeout(timeout);
      socket.close();
      if (error) {
        showRestartState(error, RESTART_ERROR_MS);
      } else {
        setRestartState("idle");
        termRef.current?.focus();
      }
    };
    const timeout = window.setTimeout(() => settle("failed"), RESTART_TIMEOUT_MS);
    socket.onmessage = (e) => {
      if (typeof e.data !== "string") return;
      let type: unknown;
      try {
        type = JSON.parse(e.data).type;
      } catch {
        return;
      }
      if (type === "restarted") settle();
      // History ended without a "restarted": the server predates the feature.
      else if (type === "replay-end") settle("unsupported");
    };
    socket.onerror = () => settle("failed");
  };

  return (
    <div
      ref={wrapperRef}
      className={className}
      style={{
        position: "relative",
        width: "100%",
        height: "100%",
        overflow: "hidden",
        minHeight: 0,
      }}
    >
      <div
        ref={containerRef}
        style={{ position: "absolute", inset: `0 0 ${statusBar ? STATUS_BAR_HEIGHT : 0}px 0` }}
        onContextMenu={(e) => e.preventDefault()}
      />
      {wsStatus !== "connected" && (
        <div
          data-testid="ws-status-badge"
          style={{
            position: "absolute",
            top: 8,
            right: 12,
            padding: "4px 10px",
            fontSize: 12,
            fontFamily: "monospace",
            borderRadius: 4,
            background:
              wsStatus === "reconnecting"
                ? "#b58900"
                : wsStatus === "ended"
                  ? "#586e75"
                  : "#268bd2",
            color: "#fff",
            pointerEvents: "none",
            zIndex: 10,
          }}
        >
          {wsStatus === "reconnecting"
            ? "reconnecting…"
            : wsStatus === "ended"
              ? "session ended"
              : "connecting…"}
        </div>
      )}
      {statusBar && (
        <div
          data-testid="wtx-status-bar"
          style={{
            position: "absolute",
            left: 0,
            right: 0,
            bottom: 0,
            height: STATUS_BAR_HEIGHT,
            boxSizing: "border-box",
            display: "flex",
            alignItems: "center",
            justifyContent: "space-between",
            gap: 8,
            padding: "0 8px",
            fontSize: 12,
            fontFamily: "-apple-system, BlinkMacSystemFont, 'Segoe UI', sans-serif",
            whiteSpace: "nowrap",
            background: "rgba(128, 128, 128, 0.15)",
            borderTop: "1px solid rgba(128, 128, 128, 0.3)",
          }}
        >
          <span style={{ opacity: 0.8, overflow: "hidden", textOverflow: "ellipsis" }}>
            {restartState === "unsupported"
              ? "Restart needs a newer backend: restart the webcode service"
              : restartState === "failed"
                ? "Restart failed"
                : WS_STATUS_LABEL[wsStatus]}
          </span>
          {!session && (
            <button
              type="button"
              data-testid="wtx-restart"
              disabled={restartState === "restarting"}
              // Keep keyboard focus in the terminal.
              onMouseDown={(e) => e.preventDefault()}
              onClick={() => {
                if (restartState === "confirm") restartSession();
                else showRestartState("confirm", CONFIRM_MS);
              }}
              style={{
                flexShrink: 0,
                height: 18,
                padding: "0 8px",
                font: "inherit",
                color: restartState === "confirm" ? "#fff" : "inherit",
                background: restartState === "confirm" ? "#c72e2e" : "transparent",
                border: "1px solid rgba(128, 128, 128, 0.5)",
                borderRadius: 3,
                cursor: restartState === "restarting" ? "default" : "pointer",
              }}
            >
              {restartState === "confirm"
                ? "Kill shell and restart?"
                : restartState === "restarting"
                  ? "Restarting…"
                  : "Restart terminal"}
            </button>
          )}
        </div>
      )}
    </div>
  );
}
