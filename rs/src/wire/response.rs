//! Responses as Bun.serve writes them, for the kinds of `Response` wtx makes.
//!
//! A response to anything but HEAD is the status line, the content type,
//! `Date` and `Content-Length`, then the body:
//!
//! ```text
//! HTTP/1.1 200 OK\r\n
//! Content-Type: application/json\r\n          (a Content-Type header given to the Response)
//! Date: Thu, 10 Dec 2026 21:10:46 GMT\r\n
//! Content-Length: 2\r\n
//! \r\n
//! []
//! ```
//!
//! * `new Response(string, {status})` has no header of its own: bun adds
//!   `content-type: text/plain;charset=utf-8`, in lower case (not for an
//!   empty string);
//! * a `Content-Type` header given to the Response keeps that spelling,
//!   `Content-Type`, and its value as given;
//! * `Response.json(value)` is `Content-Type: application/json;charset=utf-8`;
//! * the body length counts bytes (UTF-8 for strings), and `Content-Length:
//!   0` is written for an empty body;
//! * HEAD gets the status line, the content type (none for a plain string
//!   Response) and a lower-case `content-length` of the body it would have
//!   had, then the blank line: no `Date`, no body.
//!
//! No `Connection` header is written: an HTTP/1.0 request or one with
//! `Connection: close` is answered the same way and the connection closes
//! after the response (see [`super::http::Conn`]). The reason phrase is bun's
//! for the code (`418 I'm a Teapot`, `101 Switching protocols`), or `HM` for
//! a code it has none for. Statuses without a body (101, 103, 204, 205, 304)
//! are not modelled: wtx never answers with one.

/// The kinds of `Content-Type` a wtx response has.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ContentType {
    /// `new Response(string, {status})`: bun's default for a string body.
    Text,
    /// `new Response(body, {headers: {"Content-Type": value}})`.
    Header(String),
    /// `Response.json(value, {status})`.
    Json,
}

/// A response wtx's fetch handler returns.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Response {
    pub status: u16,
    pub content_type: ContentType,
    pub body: Vec<u8>,
}

impl Response {
    /// `new Response(text, {status})`.
    pub fn text(status: u16, text: &str) -> Response {
        Response {
            status,
            content_type: ContentType::Text,
            body: text.as_bytes().to_vec(),
        }
    }

    /// `new Response(body, {status, headers: {"Content-Type": content_type}})`.
    pub fn with_type(status: u16, content_type: &str, body: impl Into<Vec<u8>>) -> Response {
        Response {
            status,
            content_type: ContentType::Header(content_type.to_string()),
            body: body.into(),
        }
    }

    /// `Response.json(value, {status})`, `json` being `JSON.stringify(value)`.
    pub fn json(status: u16, json: &str) -> Response {
        Response {
            status,
            content_type: ContentType::Json,
            body: json.as_bytes().to_vec(),
        }
    }
}

/// Bun's status line text for a code: `200 OK`, `426 Upgrade Required`,
/// `299 HM` for one it does not know.
pub fn status_text(code: u16) -> String {
    let reason = match code {
        100 => "Continue",
        101 => "Switching protocols",
        102 => "Processing",
        103 => "Early Hints",
        200 => "OK",
        201 => "Created",
        202 => "Accepted",
        203 => "Non-Authoritative Information",
        204 => "No Content",
        205 => "Reset Content",
        206 => "Partial Content",
        207 => "Multi-Status",
        208 => "Already Reported",
        226 => "IM Used",
        300 => "Multiple Choices",
        301 => "Moved Permanently",
        302 => "Found",
        303 => "See Other",
        304 => "Not Modified",
        305 => "Use Proxy",
        306 => "Switch Proxy",
        307 => "Temporary Redirect",
        308 => "Permanent Redirect",
        400 => "Bad Request",
        401 => "Unauthorized",
        402 => "Payment Required",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        406 => "Not Acceptable",
        407 => "Proxy Authentication Required",
        408 => "Request Timeout",
        409 => "Conflict",
        410 => "Gone",
        411 => "Length Required",
        412 => "Precondition Failed",
        413 => "Payload Too Large",
        414 => "URI Too Long",
        415 => "Unsupported Media Type",
        416 => "Range Not Satisfiable",
        417 => "Expectation Failed",
        418 => "I'm a Teapot",
        421 => "Misdirected Request",
        422 => "Unprocessable Entity",
        423 => "Locked",
        424 => "Failed Dependency",
        425 => "Too Early",
        426 => "Upgrade Required",
        428 => "Precondition Required",
        429 => "Too Many Requests",
        431 => "Request Header Fields Too Large",
        451 => "Unavailable For Legal Reasons",
        500 => "Internal Server Error",
        501 => "Not Implemented",
        502 => "Bad Gateway",
        503 => "Service Unavailable",
        504 => "Gateway Timeout",
        505 => "HTTP Version Not Supported",
        506 => "Variant Also Negotiates",
        507 => "Insufficient Storage",
        508 => "Loop Detected",
        510 => "Not Extended",
        511 => "Network Authentication Required",
        _ => "HM",
    };
    format!("{code} {reason}")
}

/// The bytes of `response` to a request (`head`: it was a HEAD request),
/// `date` being the `Date` value ([`date`]).
pub fn serialize(response: &Response, head: bool, date: &str) -> Vec<u8> {
    let mut out = format!("HTTP/1.1 {}\r\n", status_text(response.status)).into_bytes();
    match &response.content_type {
        // An empty string makes no Blob type.
        ContentType::Text if !head && !response.body.is_empty() => out.extend_from_slice(b"content-type: text/plain;charset=utf-8\r\n"),
        ContentType::Text => {}
        ContentType::Header(value) => {
            out.extend_from_slice(b"Content-Type: ");
            out.extend_from_slice(value.as_bytes());
            out.extend_from_slice(b"\r\n");
        }
        ContentType::Json => out.extend_from_slice(b"Content-Type: application/json;charset=utf-8\r\n"),
    }
    if head {
        out.extend_from_slice(format!("content-length: {}\r\n\r\n", response.body.len()).as_bytes());
        return out;
    }
    out.extend_from_slice(format!("Date: {date}\r\nContent-Length: {}\r\n\r\n", response.body.len()).as_bytes());
    out.extend_from_slice(&response.body);
    out
}

/// What bun answers when the fetch handler throws (or its promise rejects)
/// in production mode: `500 Internal Server Error`, `content-type:
/// text/plain`, body `Something went wrong!` (HEAD: the content type and
/// `content-length: 21`, no body).
pub fn production_error_page(head: bool, date: &str) -> Vec<u8> {
    let mut out = b"HTTP/1.1 500 Internal Server Error\r\ncontent-type: text/plain\r\n".to_vec();
    if head {
        out.extend_from_slice(b"content-length: 21\r\n\r\n");
    } else {
        out.extend_from_slice(format!("Date: {date}\r\nContent-Length: 21\r\n\r\nSomething went wrong!").as_bytes());
    }
    out
}

/// The development-mode error page around an HTML body. Bun's own body is a
/// ~50 KB page with the error and its stack (not reproduced); its head is
/// this, and HEAD gets only the status line and the content type.
pub fn development_error_page(head: bool, date: &str, html: &str) -> Vec<u8> {
    let mut out = b"HTTP/1.1 500 Internal Server Error\r\ncontent-type: text/html;charset=utf-8\r\n".to_vec();
    if head {
        out.extend_from_slice(b"\r\n");
    } else {
        out.extend_from_slice(format!("Date: {date}\r\nContent-Length: {}\r\n\r\n", html.len()).as_bytes());
        out.extend_from_slice(html.as_bytes());
    }
    out
}

/// The `Date` value for a time in seconds since 1970: `Thu, 10 Dec 2026
/// 21:10:46 GMT`. uWS refreshes it about once a second while connections are
/// open; every response in that second carries the same text.
pub fn date(unix_seconds: u64) -> String {
    const DAYS: [&str; 7] = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"];
    const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    let days = unix_seconds / 86400;
    let secs = unix_seconds % 86400;
    // Civil date from days since 1970-01-01 (Howard Hinnant's algorithm).
    let z = days as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{}, {:02} {} {:04} {:02}:{:02}:{:02} GMT",
        DAYS[(days % 7) as usize],
        day,
        MONTHS[(month - 1) as usize],
        year,
        secs / 3600,
        secs / 60 % 60,
        secs % 60
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates() {
        assert_eq!(date(0), "Thu, 01 Jan 1970 00:00:00 GMT");
        assert_eq!(date(1_796_937_046), "Thu, 10 Dec 2026 21:10:46 GMT");
        assert_eq!(date(951_782_400), "Tue, 29 Feb 2000 00:00:00 GMT");
        assert_eq!(date(4_102_444_799), "Thu, 31 Dec 2099 23:59:59 GMT");
    }

    #[test]
    fn kinds() {
        let d = "Thu, 01 Jan 1970 00:00:00 GMT";
        assert_eq!(
            serialize(&Response::with_type(200, "application/json", "[]"), false, d),
            b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nDate: Thu, 01 Jan 1970 00:00:00 GMT\r\nContent-Length: 2\r\n\r\n[]"
        );
        assert_eq!(
            serialize(&Response::text(426, "WebSocket upgrade expected"), true, d),
            b"HTTP/1.1 426 Upgrade Required\r\ncontent-length: 26\r\n\r\n"
        );
        assert_eq!(status_text(299), "299 HM");
    }
}
