// Loaded before the tests (bunfig.toml). src/server.ts reads its variables
// when it is first imported, by whichever test file comes first.
process.env.TERMINAL_WS_PORT = "0";
process.env.TERMINAL_WS_HOST = "127.0.0.1";
delete process.env.TERMINAL_ACCESS_KEY;
delete process.env.WTX_REPO_BASE;
