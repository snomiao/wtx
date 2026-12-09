import pkg from "../package.json" with { type: "json" };

export const HELP = `Usage: wtx [--help | --version]

Starts the wtx terminal server: HTTP and WebSockets, one PTY per session,
each with a buffer of its output to replay. It runs until it is stopped, and
takes its settings from the environment:

  TERMINAL_WS_PORT     port to listen on (default 3004; 0 lets the system pick)
  TERMINAL_WS_HOST     address to listen on (default 127.0.0.1)
  TERMINAL_ACCESS_KEY  key that clients from other addresses must give
  WTX_DEFAULT_CWD      working directory of a session made without one
  WTX_REPO_BASE        turns on /status/:owner/:repo, under <base>/<owner>/<repo>
  SHELL                the program of a session attached by directory (bash)

Options:
  -h, --help     print this and exit
  -v, --version  print the version and exit

https://github.com/snomiao/wtx
`;

/**
 * What `wtx` prints instead of starting the server: the help or the version,
 * for the first of those options among the arguments; null for any other
 * command line, which starts the server (other arguments are ignored, as
 * they always were).
 */
export function cliInfo(args: readonly string[]): string | null {
  for (const arg of args) {
    if (arg === "--help" || arg === "-h") return HELP;
    if (arg === "--version" || arg === "-v") return `${pkg.version}\n`;
  }
  return null;
}
