//! A Bun.serve WebSocket after the 101, sans I/O: uWS's `WebSocketProtocol`
//! (the frame parser), `WebSocketContext` and `WebSocket`, with bun's
//! `ServerWebSocket` on top, for the default options (no compression,
//! `maxPayloadLength` 16 MiB, `idleTimeout` 120 s, `sendPings`,
//! `backpressureLimit` 16 MiB, `closeOnBackpressureLimit` false).
//!
//! ## Frames from the client
//!
//! They must be masked; anything wrong fails the connection: the server
//! sends a close frame with a code and a text, then its FIN, and wtx's
//! `close` handler runs with 1006 and that text.
//!
//! | what | code | text |
//! |---|---|---|
//! | an unmasked frame (seen from its second byte) | 1002 | `Received an incorrectly masked frame` |
//! | RSV1 | 1002 | `Received unexpected RSV1 bit` |
//! | RSV2 or RSV3 | 1002 | `Received unexpected RSV2 or RSV3 bit` |
//! | opcode 3-7 or 11-15 | 1002 | `Received invalid opcode` |
//! | a control frame without FIN | 1002 | `Received fragmented control frame` |
//! | a control frame over 125 bytes | 1002 | `Received too big control frame` |
//! | a continuation outside a message | 1002 | `Received continuation frame outside a fragmented message` |
//! | a new text or binary frame inside one | 1002 | `Received new message inside a fragmented message` |
//! | a close payload of one byte | 1002 | `Received invalid close payload` |
//! | a close code under 1000, over 4999, 1004-1006, 1015 or 1016-2999 | 1002 | `Received invalid close code` |
//! | text, or a close reason, that is not UTF-8 | 1007 | `Received invalid UTF-8` |
//! | a message over 16 MiB (a frame's length, or its fragments so far) | 1009 | `Received too big message` |
//!
//! Text and binary messages (fragments put together, control frames allowed
//! between them) go to `message` as [`WsEvent::Text`] / [`WsEvent::Binary`].
//! A ping is answered with a pong of the same payload, unless a close frame
//! was sent already. A close frame from the client is answered with one of
//! the same code and reason (an empty one for an empty one), then the FIN,
//! and `close` runs with that code (1005 for none) and reason. After the
//! server's close frame nothing the client sends is read; its FIN (or 16
//! seconds) ends the connection. A FIN without a close frame runs `close`
//! with 1006 and an empty reason.
//!
//! ## Frames from the server
//!
//! Unmasked, FIN set, no compression: [`frame`] (length in one byte up to
//! 125, then 126 and two bytes up to 65535, then 127 and eight bytes).
//! `ws.send(data)` ([`Socket::send`]) returns the byte length of what it
//! sent, 0 for nothing sent (the socket is closed, or more than 16 MiB wait
//! to be written; an empty message also gives 0), or -1 when the frame could
//! not be written out at once (uWS's BACKPRESSURE: the caller knows that,
//! from its socket; the frame is still sent).
//!
//! `ws.close(code, reason)` ([`Socket::close`]) sends a close frame with the
//! code (as a 16-bit number: 65536 is 0, -1 is 65535; nothing for 0, 1005
//! and 1006) and the reason (its UTF-8 cut to 123 bytes, at a character
//! boundary), then the FIN, and runs `close` at once with the code as given
//! and the cut reason; `ws.send` gives 0 from then on. The client's close
//! frame after that is not read; the connection ends at its FIN, or 16
//! seconds later. `ws.terminate()` closes at once and runs `close` with 1006.
//!
//! ## Idle timeout
//!
//! 120 seconds with pings is uWS's (104, 16): after 104 seconds without a
//! read, a send written out whole ([`Socket::sent`]: bun sets
//! `resetIdleTimeoutOnSend`, and uWS resets only on a send without
//! backpressure) or a write that drained some of what waited
//! ([`Socket::drained`]), the server sends a ping (`\x89\x00`); 16 seconds
//! later, still without one, it closes the connection without a close frame
//! and `close` runs with 1006 and `WebSocket timed out from inactivity`.
//! After the server's close frame the connection gets 16 seconds (again
//! from each such write). uSockets counts timeouts in 4-second ticks, so
//! they fire up to 4 seconds late. [`Socket::timeout_secs`] says which is
//! armed, [`Socket::on_timeout`] is its firing; the connection closes then
//! at once ([`WsEvent::End`]), what waits to be written dropped.

/// `maxPayloadLength`: the largest message read.
pub const MAX_PAYLOAD_LENGTH: u64 = 16 * 1024 * 1024;
/// `backpressureLimit`: above this much unsent, `send` drops the message.
pub const MAX_BACKPRESSURE: usize = 16 * 1024 * 1024;
/// Above this much unsent, a ping gets no pong (uWS's `sendAutomaticPong`:
/// a peer that pings and never reads would otherwise fill memory).
pub const MAX_PONG_BACKPRESSURE: usize = 16 * 1024 * 1024;
/// The longest close reason sent.
pub const MAX_CLOSE_REASON: usize = 123;
/// The idle timeout, then the ping (and close) timeout, in seconds.
pub const IDLE_TIMEOUT: (u32, u32) = (104, 16);
/// The text `close` gets when the idle timeout ends the connection.
pub const TIMED_OUT: &str = "WebSocket timed out from inactivity";

pub const CONTINUATION: u8 = 0;
pub const TEXT: u8 = 1;
pub const BINARY: u8 = 2;
pub const CLOSE: u8 = 8;
pub const PING: u8 = 9;
pub const PONG: u8 = 10;

/// A protocol error: the close code sent, and the text sent and given to
/// `close` (with 1006).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Failure {
    pub code: u16,
    pub text: &'static str,
}

pub const FAIL_INVALID_MASKING: Failure = Failure {
    code: 1002,
    text: "Received an incorrectly masked frame",
};
pub const FAIL_INVALID_RSV1: Failure = Failure {
    code: 1002,
    text: "Received unexpected RSV1 bit",
};
pub const FAIL_INVALID_RSV23: Failure = Failure {
    code: 1002,
    text: "Received unexpected RSV2 or RSV3 bit",
};
pub const FAIL_INVALID_OPCODE: Failure = Failure {
    code: 1002,
    text: "Received invalid opcode",
};
pub const FAIL_INVALID_CONTINUATION: Failure = Failure {
    code: 1002,
    text: "Received continuation frame outside a fragmented message",
};
pub const FAIL_INTERLEAVED_MESSAGE: Failure = Failure {
    code: 1002,
    text: "Received new message inside a fragmented message",
};
pub const FAIL_FRAGMENTED_CONTROL_FRAME: Failure = Failure {
    code: 1002,
    text: "Received fragmented control frame",
};
pub const FAIL_TOO_BIG_CONTROL_FRAME: Failure = Failure {
    code: 1002,
    text: "Received too big control frame",
};
pub const FAIL_INVALID_CLOSE_PAYLOAD: Failure = Failure {
    code: 1002,
    text: "Received invalid close payload",
};
pub const FAIL_INVALID_CLOSE_CODE: Failure = Failure {
    code: 1002,
    text: "Received invalid close code",
};
pub const FAIL_INVALID_TEXT: Failure = Failure {
    code: 1007,
    text: "Received invalid UTF-8",
};
pub const FAIL_TOO_BIG_MESSAGE: Failure = Failure {
    code: 1009,
    text: "Received too big message",
};

/// What the WebSocket does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WsEvent {
    /// `message(ws, string)` runs. The frames after it are read when
    /// [`Socket::feed`] is called again (with nothing, or more bytes): what
    /// the handler does (`ws.close()`) can stop them.
    Text(String),
    /// `message(ws, buffer)` runs; as `Text`.
    Binary(Vec<u8>),
    /// A ping came (its pong, if any, is the `Write` before this).
    Ping(Vec<u8>),
    /// A pong came.
    Pong(Vec<u8>),
    /// Bytes to write.
    Write(Vec<u8>),
    /// Send the FIN (shut the socket down for writing) after the writes
    /// before it; keep reading until the peer's FIN.
    Shutdown,
    /// `close(ws, code, reason)` runs.
    Close { code: i32, reason: String },
    /// The TCP connection closes now.
    End,
}

/// A server frame (FIN set, unmasked).
pub fn frame(opcode: u8, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(payload.len() + 10);
    out.push(0x80 | opcode);
    let n = payload.len();
    if n < 126 {
        out.push(n as u8);
    } else if n <= 0xffff {
        out.push(126);
        out.extend_from_slice(&(n as u16).to_be_bytes());
    } else {
        out.push(127);
        out.extend_from_slice(&(n as u64).to_be_bytes());
    }
    out.extend_from_slice(payload);
    out
}

/// The payload of a close frame: the code (as 16 bits) and the reason, or
/// nothing for code 0, 1005 or 1006. `reason` is cut to 123 bytes (bytes:
/// uWS's cut, which can split a character; bun cuts at a character boundary
/// before, [`truncate_reason`]).
pub fn close_payload(code: i32, reason: &[u8]) -> Vec<u8> {
    let code = code as u16;
    if code == 0 || code == 1005 || code == 1006 {
        return Vec::new();
    }
    let mut out = code.to_be_bytes().to_vec();
    out.extend_from_slice(&reason[..reason.len().min(MAX_CLOSE_REASON)]);
    out
}

/// The close frame `ws.close(code, reason)` sends: `code` is the 16 bits
/// of what was given (`code as u16`), the reason is cut to 123 bytes at a
/// character boundary, and there is no payload at all for 0, 1005 and 1006.
pub fn close_frame(code: u16, reason: &str) -> Vec<u8> {
    frame(CLOSE, &close_payload(i32::from(code), truncate_reason(reason).as_bytes()))
}

/// bun's cut of a close reason: its UTF-8 up to 123 bytes, at a character
/// boundary.
pub fn truncate_reason(reason: &str) -> &str {
    if reason.len() <= MAX_CLOSE_REASON {
        return reason;
    }
    let mut end = MAX_CLOSE_REASON;
    while !reason.is_char_boundary(end) {
        end -= 1;
    }
    &reason[..end]
}

/// One WebSocket connection.
pub struct Socket {
    /// Bytes read and not parsed yet: a frame header still incomplete, or
    /// what follows a message whose handler has not run yet.
    input: Vec<u8>,
    /// The parse stopped after a message: `input` waits for `feed(&[])`.
    paused: bool,
    wants_head: bool,
    op_stack: i8,
    op_codes: [u8; 2],
    last_fin: bool,
    /// What is left of the frame being read when its payload is split.
    remaining: u64,
    mask: [u8; 4],
    mask_at: usize,
    fragment: Vec<u8>,
    control_tip: usize,
    shutting_down: bool,
    close_frame_sent: bool,
    /// bun's `closed` flag: `send` gives 0, `close` does nothing.
    closed: bool,
    ended: bool,
    timed_out: bool,
    timer: Option<u32>,
    events: Vec<WsEvent>,
    /// A message was given out (or the connection broke): stop this read.
    stop: bool,
    /// What waits to be written on the socket, as the caller last said,
    /// and the pongs given out since.
    buffered: usize,
}

impl Default for Socket {
    fn default() -> Socket {
        Socket::new()
    }
}

impl Socket {
    pub fn new() -> Socket {
        Socket {
            input: Vec::new(),
            paused: false,
            wants_head: true,
            op_stack: -1,
            op_codes: [0; 2],
            last_fin: true,
            remaining: 0,
            mask: [0; 4],
            mask_at: 0,
            fragment: Vec::new(),
            control_tip: 0,
            shutting_down: false,
            close_frame_sent: false,
            closed: false,
            ended: false,
            timed_out: false,
            timer: Some(IDLE_TIMEOUT.0),
            events: Vec::new(),
            stop: false,
            buffered: 0,
        }
    }

    /// How much waits to be written on the socket (before a `feed`: what
    /// a ping is answered with depends on it).
    pub fn set_buffered(&mut self, bytes: usize) {
        self.buffered = bytes;
    }

    /// Whether bun's `ws.readyState` is CLOSED (3): `close` ran.
    pub fn is_closed(&self) -> bool {
        self.closed
    }

    /// Whether the TCP connection is closed.
    pub fn is_ended(&self) -> bool {
        self.ended
    }

    /// Whether the server sent its close frame and FIN (nothing is read
    /// any more; the connection ends at the peer's FIN or the timeout).
    pub fn is_shutting_down(&self) -> bool {
        self.shutting_down
    }

    /// Whether frames read wait behind a message just given out: call
    /// `feed(&[])` once its handler has run.
    pub fn has_input(&self) -> bool {
        self.paused && !self.shutting_down && !self.ended
    }

    /// The timeout armed now, in seconds (re-arm it after every call).
    pub fn timeout_secs(&self) -> Option<u32> {
        if self.ended {
            None
        } else {
            self.timer
        }
    }

    /// Bytes the socket read. Returns the events up to and including the
    /// first message; the frames after it are parsed by the next `feed`.
    pub fn feed(&mut self, bytes: &[u8]) -> Vec<WsEvent> {
        if self.ended || self.shutting_down {
            // From the server's close frame on, nothing is read.
            return std::mem::take(&mut self.events);
        }
        if !bytes.is_empty() {
            self.timer = Some(IDLE_TIMEOUT.0);
            self.timed_out = false;
        }
        let mut input = std::mem::take(&mut self.input);
        input.extend_from_slice(bytes);
        self.stop = false;
        let mut src: &[u8] = &input;
        let go_on = self.wants_head || self.consume_continuation(&mut src);
        if go_on && !self.stop {
            self.parse_next(&mut src);
        }
        if !self.shutting_down && !self.ended {
            self.paused = self.stop && !src.is_empty();
            self.input = src.to_vec();
        }
        std::mem::take(&mut self.events)
    }

    /// uWS's loop over frame headers.
    fn parse_next(&mut self, src: &mut &[u8]) {
        while src.len() >= 6 {
            let (b0, b1) = (src[0], src[1]);
            let op = b0 & 15;
            let fin = b0 & 0x80 != 0;
            let len7 = b1 & 127;
            if b1 & 0x80 == 0 {
                self.fail(FAIL_INVALID_MASKING);
                return;
            }
            if b0 & 0x40 != 0 {
                // No compression: RSV1 is never right.
                self.fail(FAIL_INVALID_RSV1);
                return;
            }
            if b0 & 0x30 != 0 || (op > 2 && op < 8) || op > 10 || (op > 2 && (!fin || len7 > 125)) {
                let failure = if b0 & 0x30 != 0 {
                    FAIL_INVALID_RSV23
                } else if !(8..=10).contains(&op) {
                    FAIL_INVALID_OPCODE
                } else if !fin {
                    FAIL_FRAGMENTED_CONTROL_FRAME
                } else {
                    FAIL_TOO_BIG_CONTROL_FRAME
                };
                self.fail(failure);
                return;
            }
            let (header, len) = if len7 < 126 {
                (6, u64::from(len7))
            } else if len7 == 126 {
                if src.len() < 8 {
                    break;
                }
                (8, u64::from(u16::from_be_bytes([src[2], src[3]])))
            } else {
                if src.len() < 14 {
                    break;
                }
                (14, u64::from_be_bytes(src[2..10].try_into().unwrap()))
            };
            if self.consume_message(header, len, src) || self.stop {
                return;
            }
        }
        // The mask bit shows from the second byte on.
        if src.len() >= 2 && src[1] & 0x80 == 0 {
            self.fail(FAIL_INVALID_MASKING);
        }
    }

    fn unmask(&mut self, data: &[u8]) -> Vec<u8> {
        let out = data.iter().enumerate().map(|(i, b)| b ^ self.mask[(self.mask_at + i) % 4]).collect();
        self.mask_at = (self.mask_at + data.len()) % 4;
        out
    }

    /// One frame whose header is complete; true when the read ends here.
    fn consume_message(&mut self, header: usize, len: u64, src: &mut &[u8]) -> bool {
        let op = src[0] & 15;
        let fin = src[0] & 0x80 != 0;
        if op != 0 {
            if self.op_stack == 1 || (op < 3 && self.op_stack != -1) {
                self.fail(FAIL_INTERLEAVED_MESSAGE);
                return true;
            }
            self.op_stack += 1;
            self.op_codes[self.op_stack as usize] = op;
        } else if self.op_stack == -1 {
            self.fail(FAIL_INVALID_CONTINUATION);
            return true;
        }
        self.last_fin = fin;
        if len > MAX_PAYLOAD_LENGTH && op < 8 {
            self.fail(FAIL_TOO_BIG_MESSAGE);
            return true;
        }
        self.mask.copy_from_slice(&src[header - 4..header]);
        self.mask_at = 0;
        let opcode = self.op_codes[self.op_stack as usize];
        if len + header as u64 <= src.len() as u64 {
            let end = header + len as usize;
            let payload = self.unmask(&src[header..end]);
            *src = &src[end..];
            if self.handle_fragment(&payload, 0, opcode, fin) {
                return true;
            }
            if fin {
                self.op_stack -= 1;
            }
            return false;
        }
        self.wants_head = false;
        self.remaining = len - (src.len() - header) as u64;
        let payload = self.unmask(&src[header..]);
        *src = &[];
        let remaining = self.remaining;
        self.handle_fragment(&payload, remaining, opcode, fin);
        true
    }

    /// The rest of a frame begun in an earlier read; true to go on with the
    /// next frame header.
    fn consume_continuation(&mut self, src: &mut &[u8]) -> bool {
        let opcode = self.op_codes[self.op_stack.max(0) as usize];
        if self.remaining <= src.len() as u64 {
            let n = self.remaining as usize;
            let payload = self.unmask(&src[..n]);
            *src = &src[n..];
            if self.handle_fragment(&payload, 0, opcode, self.last_fin) {
                return false;
            }
            if self.last_fin {
                self.op_stack -= 1;
            }
            self.wants_head = true;
            return true;
        }
        let payload = self.unmask(src);
        self.remaining -= src.len() as u64;
        *src = &[];
        let remaining = self.remaining;
        self.handle_fragment(&payload, remaining, opcode, self.last_fin);
        false
    }

    /// True on breakage (the connection failed or is shutting down).
    fn handle_fragment(&mut self, data: &[u8], remaining: u64, opcode: u8, fin: bool) -> bool {
        if opcode < 3 {
            if remaining == 0 && fin && self.fragment.is_empty() {
                return self.message(data.to_vec(), opcode);
            }
            if (data.len() + self.fragment.len()) as u64 > MAX_PAYLOAD_LENGTH {
                self.fail(FAIL_TOO_BIG_MESSAGE);
                return true;
            }
            self.fragment.extend_from_slice(data);
            if remaining == 0 && fin {
                let message = std::mem::take(&mut self.fragment);
                return self.message(message, opcode);
            }
            return false;
        }
        let control: Vec<u8> = if remaining == 0 && fin && self.control_tip == 0 {
            data.to_vec()
        } else {
            self.fragment.extend_from_slice(data);
            self.control_tip += data.len();
            if !(remaining == 0 && fin) {
                return false;
            }
            let at = self.fragment.len() - self.control_tip;
            let control = self.fragment[at..].to_vec();
            self.fragment.truncate(at);
            self.control_tip = 0;
            control
        };
        match opcode {
            CLOSE => {
                self.close_frame(&control);
                true
            }
            PING => {
                if !self.close_frame_sent && self.buffered <= MAX_PONG_BACKPRESSURE {
                    let pong = frame(PONG, &control);
                    self.buffered += pong.len();
                    self.events.push(WsEvent::Write(pong));
                }
                self.events.push(WsEvent::Ping(control));
                false
            }
            _ => {
                self.events.push(WsEvent::Pong(control));
                false
            }
        }
    }

    /// A whole message: checked, then given out (the read stops after it,
    /// for its handler to run).
    fn message(&mut self, data: Vec<u8>, opcode: u8) -> bool {
        if opcode == TEXT {
            match String::from_utf8(data) {
                Ok(text) => self.events.push(WsEvent::Text(text)),
                Err(_) => {
                    self.fail(FAIL_INVALID_TEXT);
                    return true;
                }
            }
        } else {
            self.events.push(WsEvent::Binary(data));
        }
        self.stop = true;
        false
    }

    fn close_frame(&mut self, payload: &[u8]) {
        if payload.is_empty() {
            self.conclude(1005, String::new());
            return;
        }
        if payload.len() < 2 {
            self.fail(FAIL_INVALID_CLOSE_PAYLOAD);
            return;
        }
        let code = u16::from_be_bytes([payload[0], payload[1]]);
        if !(1000..=4999).contains(&code) || (code > 1015 && code < 3000) || (1004..=1006).contains(&code) || code == 1015 {
            self.fail(FAIL_INVALID_CLOSE_CODE);
            return;
        }
        match std::str::from_utf8(&payload[2..]) {
            Ok(reason) => self.conclude(i32::from(code), reason.to_string()),
            Err(_) => self.fail(FAIL_INVALID_TEXT),
        }
    }

    /// `sendClose`: the close frame and the FIN, once.
    fn send_close(&mut self, code: i32, reason: &[u8]) -> bool {
        if self.shutting_down {
            return false;
        }
        self.shutting_down = true;
        if !self.close_frame_sent {
            self.close_frame_sent = true;
            self.events.push(WsEvent::Write(frame(CLOSE, &close_payload(code, reason))));
        }
        self.events.push(WsEvent::Shutdown);
        self.timer = Some(IDLE_TIMEOUT.1);
        self.input.clear();
        self.stop = true;
        true
    }

    fn conclude(&mut self, code: i32, reason: String) {
        if self.send_close(code, reason.as_bytes()) {
            self.closed = true;
            self.events.push(WsEvent::Close { code, reason });
        }
    }

    fn fail(&mut self, failure: Failure) {
        if self.send_close(i32::from(failure.code), failure.text.as_bytes()) {
            self.closed = true;
            self.events.push(WsEvent::Close {
                code: 1006,
                reason: failure.text.to_string(),
            });
        }
    }

    /// `ws.send(data)`: the frame to write and what `send` returns
    /// (`buffered`: bytes not yet written on the socket; the caller turns a
    /// positive result into -1 if the frame cannot be written out at once).
    pub fn send(&mut self, payload: &[u8], opcode: u8, buffered: usize) -> (Option<Vec<u8>>, i64) {
        if self.closed {
            return (None, 0);
        }
        if buffered > MAX_BACKPRESSURE {
            return (None, 0);
        }
        (Some(frame(opcode, payload)), payload.len() as i64)
    }

    /// A frame of `send` written out whole (uWS's SUCCESS): the timeout
    /// starts again (`resetIdleTimeoutOnSend`). One that waits behind
    /// others (BACKPRESSURE) does not.
    pub fn sent(&mut self) {
        if !self.ended && !self.shutting_down {
            self.timer = Some(IDLE_TIMEOUT.0);
            self.timed_out = false;
        }
    }

    /// `ws.close(code, reason)`, `code` as JavaScript's ToInt32 of it (1000
    /// when undefined).
    pub fn close(&mut self, code: i32, reason: &str) -> Vec<WsEvent> {
        if self.closed {
            return Vec::new();
        }
        self.closed = true;
        let reason = truncate_reason(reason).to_string();
        if self.send_close(code, reason.as_bytes()) {
            self.events.push(WsEvent::Close { code, reason });
        }
        std::mem::take(&mut self.events)
    }

    /// `ws.terminate()`.
    pub fn terminate(&mut self) -> Vec<WsEvent> {
        if self.closed {
            return Vec::new();
        }
        self.closed = true;
        self.end_connection(String::new());
        std::mem::take(&mut self.events)
    }

    fn end_connection(&mut self, reason: String) {
        if self.ended {
            return;
        }
        self.ended = true;
        self.events.push(WsEvent::End);
        if !self.shutting_down {
            self.closed = true;
            self.events.push(WsEvent::Close { code: 1006, reason });
        }
    }

    /// The peer's FIN (or a read error): the connection closes; `close` runs
    /// with 1006 unless a close frame was already sent.
    pub fn end(&mut self) -> Vec<WsEvent> {
        self.end_connection(String::new());
        std::mem::take(&mut self.events)
    }

    /// `onWritable` where the socket took some of what waited: the timeout
    /// starts again, the ping one while the server's close is under way.
    pub fn drained(&mut self) {
        if self.ended {
            return;
        }
        if self.shutting_down {
            self.timer = Some(IDLE_TIMEOUT.1);
        } else {
            self.timer = Some(IDLE_TIMEOUT.0);
            self.timed_out = false;
        }
    }

    /// The armed timeout fired: the first sends a ping and arms the second,
    /// the second (or the one after a close frame) closes the connection.
    pub fn on_timeout(&mut self) -> Vec<WsEvent> {
        if self.ended {
            return Vec::new();
        }
        if !self.shutting_down && !self.timed_out {
            self.timed_out = true;
            self.timer = Some(IDLE_TIMEOUT.1);
            self.events.push(WsEvent::Write(vec![0x89, 0x00]));
            return std::mem::take(&mut self.events);
        }
        self.end_connection(TIMED_OUT.to_string());
        std::mem::take(&mut self.events)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn masked(opcode: u8, payload: &[u8], fin: bool) -> Vec<u8> {
        let mask = [1u8, 2, 3, 4];
        let mut out = vec![(if fin { 0x80 } else { 0 }) | opcode];
        let n = payload.len();
        if n < 126 {
            out.push(0x80 | n as u8);
        } else if n <= 0xffff {
            out.push(0x80 | 126);
            out.extend_from_slice(&(n as u16).to_be_bytes());
        } else {
            out.push(0x80 | 127);
            out.extend_from_slice(&(n as u64).to_be_bytes());
        }
        out.extend_from_slice(&mask);
        out.extend(payload.iter().enumerate().map(|(i, b)| b ^ mask[i % 4]));
        out
    }

    #[test]
    fn frames() {
        assert_eq!(frame(TEXT, b"hi"), b"\x81\x02hi");
        assert_eq!(&frame(BINARY, &[0; 126])[..4], b"\x82\x7e\x00\x7e");
        assert_eq!(&frame(BINARY, &[0; 65536])[..10], b"\x82\x7f\x00\x00\x00\x00\x00\x01\x00\x00");
        assert_eq!(close_frame(1000, ""), b"\x88\x02\x03\xe8");
        assert_eq!(close_frame(1005, "x"), b"\x88\x00");
        assert_eq!(truncate_reason(&format!("{}é", "a".repeat(122))), "a".repeat(122));
    }

    #[test]
    fn no_pong_above_16_mib_waiting() {
        let pings = [masked(PING, b"p", true), masked(PING, b"q", true)].concat();
        let pongs = |events: &[WsEvent]| events.iter().filter(|e| matches!(e, WsEvent::Write(_))).count();
        let mut s = Socket::new();
        s.set_buffered(MAX_PONG_BACKPRESSURE - 2);
        // 16 MiB is not above: answered; the pong itself takes it above.
        let events = s.feed(&pings);
        assert_eq!(pongs(&events), 1);
        assert_eq!(events.iter().filter(|e| matches!(e, WsEvent::Ping(_))).count(), 2);
        s.set_buffered(0);
        assert_eq!(pongs(&s.feed(&pings)), 2);
        s.set_buffered(MAX_PONG_BACKPRESSURE + 1);
        assert_eq!(pongs(&s.feed(&pings)), 0);
    }

    #[test]
    fn every_split_reads_the_same() {
        let mut bytes = masked(TEXT, b"hello", false);
        bytes.extend(masked(PING, b"p", true));
        bytes.extend(masked(CONTINUATION, &[b'w'; 300], true));
        bytes.extend(masked(CLOSE, b"\x03\xe8bye", true));
        let whole = {
            let mut s = Socket::new();
            let mut events = s.feed(&bytes);
            while s.has_input() {
                events.extend(s.feed(&[]));
            }
            events
        };
        assert!(whole.contains(&WsEvent::Close { code: 1000, reason: "bye".into() }));
        for at in 0..bytes.len() {
            let mut s = Socket::new();
            let mut events = s.feed(&bytes[..at]);
            events.extend(s.feed(&bytes[at..]));
            while s.has_input() {
                events.extend(s.feed(&[]));
            }
            assert_eq!(events, whole, "split at {at}");
        }
    }

    #[test]
    fn idle_timeout() {
        let mut s = Socket::new();
        assert_eq!(s.timeout_secs(), Some(104));
        assert_eq!(s.on_timeout(), vec![WsEvent::Write(vec![0x89, 0])]);
        assert_eq!(s.timeout_secs(), Some(16));
        assert_eq!(s.on_timeout(), vec![WsEvent::End, WsEvent::Close { code: 1006, reason: TIMED_OUT.into() }]);
        let mut s = Socket::new();
        s.on_timeout();
        s.feed(&masked(PONG, b"", true));
        assert_eq!(s.timeout_secs(), Some(104));
        // A send that went out whole, or a write that drained some of what
        // waited, starts it again; a send behind others does not.
        let mut s = Socket::new();
        s.on_timeout();
        assert!(s.send(b"x", TEXT, 0).0.is_some());
        assert_eq!(s.timeout_secs(), Some(16));
        s.sent();
        assert_eq!(s.timeout_secs(), Some(104));
        s.on_timeout();
        s.drained();
        assert_eq!(s.timeout_secs(), Some(104));
        assert_eq!(s.on_timeout(), vec![WsEvent::Write(vec![0x89, 0])]);
        // After the server's close frame: 16 seconds, from such a write too.
        let mut s = Socket::new();
        s.close(1000, "");
        assert_eq!(s.timeout_secs(), Some(16));
        s.drained();
        s.sent();
        assert_eq!(s.timeout_secs(), Some(16));
        assert_eq!(s.on_timeout(), vec![WsEvent::End]);
    }
}
