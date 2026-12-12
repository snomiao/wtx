//! `new URL()` as wtx's server calls it, and `req.url` as Bun.serve builds it.
//!
//! JavaScript's URL parser (WebKit's, in bun) and the `url` crate both
//! implement the WHATWG URL standard; `rs/parity/wire.ts` records what
//! `new URL(input)` and `new URL(input, base)` give for a generated corpus
//! (schemes, hosts with percent-escapes, IDNA, IPv4 and IPv6 forms, ports,
//! dot segments, backslashes, odd bytes, queries and fragments) and the test
//! here compares the crate against it.
//!
//! `req.url` comes from the request target and the `Host` header: bun keeps
//! only the path of an absolute-form target (`http://other/p?q` gives
//! `/p?q`), and when that path starts with `/` and the first `Host` value is
//! made of URL authority bytes only, `req.url` is `http://` + host + path, as
//! the URL parser writes it back (`Host: X.TEST:80` gives `http://x.test/p`)
//! or, when it does not parse, as it was written. Without a usable `Host` it
//! is the path alone (`/p`, which `new URL()` refuses), as for HTTP/1.0
//! requests without one. Bytes are read as UTF-8, a byte that is not UTF-8
//! becoming U+FFFD.

use std::borrow::Cow;

/// What `new URL(...)` holds, for the parts wtx reads: `href`, `pathname`
/// and `search` (with its `?`, or empty when the query is empty or absent).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JsUrl {
    pub href: String,
    pub pathname: String,
    pub search: String,
}

impl JsUrl {
    fn of(url: &url::Url) -> JsUrl {
        let search = match url.query() {
            Some(q) if !q.is_empty() => format!("?{q}"),
            _ => String::new(),
        };
        // A space that ends an opaque path (`data:x ?q`) right before its
        // query or fragment is written `%20` by JavaScript (the standard as
        // amended in 2024), where the crate keeps the space.
        if url.cannot_be_a_base() && (url.query().is_some() || url.fragment().is_some()) && url.path().ends_with(' ') {
            let path = format!("{}%20", &url.path()[..url.path().len() - 1]);
            let mut href = format!("{}:{}", url.scheme(), path);
            if let Some(q) = url.query() {
                href.push('?');
                href.push_str(q);
            }
            if let Some(f) = url.fragment() {
                href.push('#');
                href.push_str(f);
            }
            return JsUrl { href, pathname: path, search };
        }
        JsUrl {
            href: url.as_str().to_string(),
            pathname: url.path().to_string(),
            search,
        }
    }
}

/// `new URL(input)`: `None` where JavaScript throws.
pub fn parse(input: &str) -> Option<JsUrl> {
    url::Url::parse(input).ok().map(|u| JsUrl::of(&u))
}

/// `new URL(input, base)`: `None` where JavaScript throws (also when `base`
/// itself does not parse).
pub fn parse_with_base(input: &str, base: &str) -> Option<JsUrl> {
    let base = url::Url::parse(base).ok()?;
    // Against a base of a special scheme other than file, an input that
    // starts with two or more slashes (either kind) names an authority after
    // all of them: `///x` is `http://x/` against `http://localhost:3004`.
    // The crate takes the third slash for an empty host and refuses it.
    if matches!(base.scheme(), "http" | "https" | "ws" | "wss" | "ftp") {
        let cleaned: String = input.trim_matches(|c: char| c <= ' ').chars().filter(|c| !matches!(c, '\t' | '\n' | '\r')).collect();
        let mut chars = cleaned.chars();
        if matches!(chars.next(), Some('/' | '\\')) && matches!(chars.next(), Some('/' | '\\')) {
            return parse(&format!("{}:{}", base.scheme(), cleaned));
        }
    }
    url::Url::options().base_url(Some(&base)).parse(input).ok().map(|u| JsUrl::of(&u))
}

/// The path bun takes from a request target: an absolute-form target
/// (`http://` or `https://`, any case) gives what follows its authority, a
/// `/` put in front of a query that comes first, or `/`; any other target is
/// kept as it is.
pub fn request_target_path(target: &[u8]) -> Cow<'_, [u8]> {
    let scheme_len = if has_prefix_ignore_case(target, b"https://") {
        8
    } else if has_prefix_ignore_case(target, b"http://") {
        7
    } else {
        return Cow::Borrowed(target);
    };
    let find = |b: u8| target[scheme_len..].iter().position(|&c| c == b).map(|i| i + scheme_len);
    match (find(b'/'), find(b'?')) {
        (Some(path), None) => Cow::Borrowed(&target[path..]),
        (Some(path), Some(query)) if path < query => Cow::Borrowed(&target[path..]),
        (_, Some(query)) => {
            let mut path = Vec::with_capacity(1 + target.len() - query);
            path.push(b'/');
            path.extend_from_slice(&target[query..]);
            Cow::Owned(path)
        }
        _ => Cow::Borrowed(b"/"),
    }
}

fn has_prefix_ignore_case(s: &[u8], prefix: &[u8]) -> bool {
    s.len() >= prefix.len() && s[..prefix.len()].eq_ignore_ascii_case(prefix)
}

/// Whether bun puts a `Host` value in front of the path: not empty, and only
/// ASCII letters and digits and `-._~%!$&'()*+,;=:[]`.
pub fn is_valid_host_header(host: &[u8]) -> bool {
    !host.is_empty()
        && host.iter().all(|&c| {
            c.is_ascii_alphanumeric()
                || matches!(
                    c,
                    b'-' | b'.' | b'_' | b'~' | b'%' | b'!' | b'$' | b'&' | b'\'' | b'(' | b')' | b'*' | b'+' | b',' | b';' | b'=' | b':' | b'[' | b']'
                )
        })
}

/// `req.url` for a request target and the first `Host` value (`None`
/// without a `Host` field).
pub fn request_url(target: &[u8], host: Option<&[u8]>) -> String {
    let path = request_target_path(target);
    if path.first() == Some(&b'/') {
        if let Some(host) = host.filter(|h| is_valid_host_header(h)) {
            let mut bytes = Vec::with_capacity(7 + host.len() + path.len());
            bytes.extend_from_slice(b"http://");
            bytes.extend_from_slice(host);
            bytes.extend_from_slice(&path);
            let text = String::from_utf8_lossy(&bytes).into_owned();
            return match parse(&text).map(|u| u.href).or_else(|| with_xn_label(host, &text)) {
                Some(href) => href,
                None => text,
            };
        }
    }
    String::from_utf8_lossy(&path).into_owned()
}

/// bun's own pass over `http://` + host + path (WebKit's URL, as `new
/// Request(url).url` shows) takes an ASCII host with a label that starts
/// with `xn--` as it is, lower-cased, where `new URL()` checks its Punycode
/// and throws: `Host: XN--A:80` gives `http://xn--a/p`, which `new URL()`
/// refuses. The rest is written as for any host.
fn with_xn_label(host: &[u8], text: &str) -> Option<String> {
    if host.first() == Some(&b'[') {
        return None;
    }
    let colon = host.iter().position(|&b| b == b':').unwrap_or(host.len());
    let mut domain = Vec::new();
    let mut i = 0;
    let raw = &host[..colon];
    while i < raw.len() {
        let hex = |b: u8| (b as char).to_digit(16);
        if raw[i] == b'%' {
            if let (Some(h), Some(l)) = (raw.get(i + 1).and_then(|&b| hex(b)), raw.get(i + 2).and_then(|&b| hex(b))) {
                domain.push((h * 16 + l) as u8);
                i += 3;
                continue;
            }
        }
        domain.push(raw[i]);
        i += 1;
    }
    domain.make_ascii_lowercase();
    let forbidden = |b: u8| b <= 0x20 || b >= 0x7f || b"#%/:<>?@[\\]^|".contains(&b);
    if domain.is_empty() || domain.iter().any(|&b| forbidden(b)) {
        return None;
    }
    let labels: Vec<&[u8]> = domain.split(|&b| b == b'.').collect();
    if !labels.iter().any(|l| l.starts_with(b"xn--")) {
        return None;
    }
    // A host that ends in a number is an IPv4 address (and this is none).
    let last = match labels.as_slice() {
        [.., last, b""] if labels.len() > 1 => last,
        [.., last] => last,
        [] => return None,
    };
    let numeric = !last.is_empty() && (last.iter().all(u8::is_ascii_digit) || (last.len() >= 2 && last[..2].eq_ignore_ascii_case(b"0x") && last[2..].iter().all(u8::is_ascii_hexdigit)));
    if numeric {
        return None;
    }
    let rest = &text[7 + colon..];
    let href = parse(&format!("http://h{rest}"))?.href;
    Some(format!("http://{}{}", String::from_utf8(domain).ok()?, &href[8..]))
}
