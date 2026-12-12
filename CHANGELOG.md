# [0.4.0](https://github.com/snomiao/wtx/compare/v0.3.5...v0.4.0) (2026-12-12)


### Bug Fixes

* **rs:** parity's raw steps read what came in before they count silence ([#12](https://github.com/snomiao/wtx/issues/12)) ([e51f6fd](https://github.com/snomiao/wtx/commit/e51f6fdeadc77e8873e68b5cd5025f2bcbd0b010))


### Features

* **rs:** wtx's server natively on Linux and macOS, x64 and arm64 (stage 2 of [#8](https://github.com/snomiao/wtx/issues/8)) ([#10](https://github.com/snomiao/wtx/issues/10)) ([9b3eac8](https://github.com/snomiao/wtx/commit/9b3eac82a1fddde2b4bff5479750f63b9a09e171))

## [0.3.5](https://github.com/snomiao/wtx/compare/v0.3.4...v0.3.5) (2026-12-12)


### Bug Fixes

* **server:** keep secrets out of sessions, survive bad sizes, keep first output; --help/--version ([#8](https://github.com/snomiao/wtx/issues/8)) ([94506c7](https://github.com/snomiao/wtx/commit/94506c75b46d8a432e1b4ca273e89057cef214a9))

## [0.3.4](https://github.com/snomiao/wtx/compare/v0.3.3...v0.3.4) (2026-10-14)


### Bug Fixes

* **terminal:** suppress stale query replies during history replay ([#3](https://github.com/snomiao/wtx/issues/3)) ([a8eb229](https://github.com/snomiao/wtx/commit/a8eb229b27455a07484495f85cddb2a881e133ee))

## [0.3.3](https://github.com/snomiao/wtx/compare/v0.3.2...v0.3.3) (2026-10-14)


### Bug Fixes

* **size:** run a shared session at the smallest attached tab's size ([#2](https://github.com/snomiao/wtx/issues/2)) ([24749d7](https://github.com/snomiao/wtx/commit/24749d798d70bf32d6f0228c05f306858e5a12a3))

## [0.3.2](https://github.com/snomiao/wtx/compare/v0.3.1...v0.3.2) (2026-09-25)


### Bug Fixes

* **server:** bind terminal WebSocket to loopback by default ([8796397](https://github.com/snomiao/wtx/commit/879639774d8c48e09c501154d53daacdf7da3d74))

## [0.3.1](https://github.com/snomiao/wtx/compare/v0.3.0...v0.3.1) (2026-07-31)


### Bug Fixes

* **server:** override HOST/HOSTNAME in pty env so prompt shows real hostname ([bcefb67](https://github.com/snomiao/wtx/commit/bcefb67a00f0bc2da955611997185604836da430))

# [0.3.0](https://github.com/snomiao/wtx/compare/v0.2.0...v0.3.0) (2026-05-15)


### Features

* **wtx-react:** re-export Terminal/ITerminalAddon/IDisposable types from @xterm/xterm ([4c81a81](https://github.com/snomiao/wtx/commit/4c81a81970d1b90e62b73f89ddf9bcd6cb61300e))

# [0.2.0](https://github.com/snomiao/wtx/compare/v0.1.0...v0.2.0) (2026-05-12)


### Features

* **wtx-react:** add useWTx headless hook for log viewers ([9ec493d](https://github.com/snomiao/wtx/commit/9ec493d4b1d5c4a4b63014953f75687fbf7b20a1))

# [0.1.0](https://github.com/snomiao/wtx/compare/v0.0.5...v0.1.0) (2026-05-12)


### Features

* **server:** add POST/DELETE /sessions/:key for external session control ([2bc6af7](https://github.com/snomiao/wtx/commit/2bc6af7fd9a2628df88597058b95981b7f6b9a5c))

## [0.0.5](https://github.com/snomiao/wtx/compare/v0.0.4...v0.0.5) (2026-05-12)


### Bug Fixes

* trigger first successful OIDC trusted publish ([d19371e](https://github.com/snomiao/wtx/commit/d19371e09ac5ef18738cad8f66c018e44a39119f))

## [0.0.4](https://github.com/snomiao/wtx/compare/v0.0.3...v0.0.4) (2026-05-12)


### Bug Fixes

* **release:** upgrade npm to latest for OIDC support ([e55bb5e](https://github.com/snomiao/wtx/commit/e55bb5e7b306f734e4e38adbd3776fd2aef73064))
* **release:** use Node 24 (npm 11.x bundled) for OIDC support ([2a5b971](https://github.com/snomiao/wtx/commit/2a5b9712723df39e407e4840fe2de0ac8252cd62))

## [0.0.3](https://github.com/snomiao/wtx/compare/v0.0.2...v0.0.3) (2026-05-12)


### Bug Fixes

* **release:** drop setup-node registry-url to enable OIDC fallback ([f90511a](https://github.com/snomiao/wtx/commit/f90511a2f5d5153c843c5bfb73a519adc712a452))

## [0.0.2](https://github.com/snomiao/wtx/compare/v0.0.1...v0.0.2) (2026-05-12)


### Bug Fixes

* **release:** use exec for publish (npm token check bypass for OIDC) ([4cb0f60](https://github.com/snomiao/wtx/commit/4cb0f604b67bcce03ae11e5657781b4b7a477fc1))
* retry 0.0.2 release (revert failed TLOG run) ([5f20370](https://github.com/snomiao/wtx/commit/5f20370a31be444b834c44c6db8d4c62c2b6826f))

# Changelog

## 0.0.1 (unreleased)

Initial release. Extracted from sno-codehost.

- Bun PTY WebSocket server with 1MB-per-session replay buffer
- Tmux-free session management — multi-tab works via in-memory session map
- Backpressure-aware broadcast (skips slow clients instead of blocking the event loop)
- Graceful "session ended" — close code 1000 with full log replay for finished sessions, no client reconnect-loop
- Heartbeat ping/pong to detect dead connections
- HTTP endpoints: `GET /sessions`, `GET /sessions/:key/buffer`, `GET /summary?cwd=`, `GET /status/:owner/:repo` (when `WTX_REPO_BASE` is set)
- `wtx` CLI launches the server using env config
