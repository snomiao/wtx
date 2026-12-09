# wtx

Bun PTY WebSocket server with replay buffer + `wtx` CLI.

## Install

```sh
bun add @snomiao/wtx
```

## Library usage

```ts
import { startTerminalWS, createSession } from "@snomiao/wtx";

startTerminalWS(); // listens on TERMINAL_WS_PORT (default 3004)
```

## CLI usage

```sh
bunx @snomiao/wtx
bunx @snomiao/wtx --help
bunx @snomiao/wtx --version
```

The hybrid npm build includes a Rust binary for macOS, Linux and Windows on x64 and ARM64. `wtx --version` and `wtx -v` run in Rust on a standard installation. The terminal server and `--help` run on Bun. A Bun preload or `WTX_NO_NATIVE=1` also routes the version command to Bun. On a Node-only machine, npm runs the package's install script to select the Node launcher. With pnpm, approve the install script for `@snomiao/wtx` to use that launcher.

A session's program gets only the variables of the server's environment that
the allow-list in `src/server.ts` names (`ALLOW_ENV_NAMES`,
`ALLOW_ENV_PREFIXES`), and wtx's own (`TERM`, `LANG`, `ZDOTDIR`, ...):
`TERMINAL_ACCESS_KEY` and other secrets stay in the server. git, which
`GET /sessions/:key/git` runs in a session's directory, gets only the allowed
variables too.

## Env

| var                | default         | purpose                                                               |
| ------------------ | --------------- | --------------------------------------------------------------------- |
| `TERMINAL_WS_PORT` | `3004`          | WS server port                                                        |
| `WTX_DEFAULT_CWD`  | `process.cwd()` | fallback cwd for new sessions                                         |
| `WTX_REPO_BASE`    | _(unset)_       | enables `/status/:owner/:repo` resolved under `<base>/<owner>/<repo>` |

## API

- `startTerminalWS()` — start the WS server
- `createSession(cwd, sessionKey?)` — create or attach to a tmux-free PTY session
- `hasSession(sessionKey)` — check if a session exists
- `getTerminalStatusForRepo(repoFolder)` — busy/idle status
- `getTermSummaryForCwd(cwd)` — terminal log summary

## Repo

<https://github.com/snomiao/wtx>
