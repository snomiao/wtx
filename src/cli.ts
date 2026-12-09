#!/usr/bin/env bun
// `wtx`: starts the terminal server, which reads its settings from the
// environment. --help and --version print and exit before the server's
// module is loaded, so they listen on nothing and write nothing.
import { cliInfo } from "./cli-info";

const info = cliInfo(process.argv.slice(2));
if (info !== null) {
  process.stdout.write(info);
} else {
  const { startTerminalWS } = await import("./server");
  startTerminalWS();
}
