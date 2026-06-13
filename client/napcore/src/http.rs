use alloc::string::String;
use alloc::vec::Vec;

#[derive(Debug)]
pub struct Response {
    pub status: u16,
    pub body: Vec<u8>,
}

/// Builds an HTTP/1.0 GET request string.
pub fn build_get(path: &str, host: &str) -> String {
    let mut s = String::from("GET ");
    s.push_str(path);
    s.push_str(" HTTP/1.0\r\nHost: ");
    s.push_str(host);
    s.push_str("\r\nUser-Agent: nap/0.1\r\nConnection: close\r\n\r\n");
    s
}

/// Parses a raw HTTP/1.0 or HTTP/1.1 response.
///
/// Errors:
/// - `"no header end"`       – `\r\n\r\n` separator not found
/// - `"invalid utf8 in header"` – header bytes are not valid UTF-8
/// - `"missing status code"` – status line has fewer than two whitespace tokens
/// - `"invalid status code"` – second token is not a valid u16
pub fn parse_response(raw: &[u8]) -> Result<Response, &'static str> {
    // Locate the blank-line separator between headers and body.
    let sep = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or("no header end")?;

    let header_bytes = &raw[..sep];
    let body = raw[sep + 4..].to_vec();

    // Headers must be valid UTF-8; body bytes are kept raw.
    let header_str = core::str::from_utf8(header_bytes)
        .map_err(|_| "invalid utf8 in header")?;

    // First line: "HTTP/1.x <status> <reason>"
    let first_line = header_str.lines().next().unwrap_or("");
    let mut tokens = first_line.split_whitespace();
    tokens.next(); // skip "HTTP/1.x"
    let status_str = tokens.next().ok_or("missing status code")?;
    let status = status_str.parse::<u16>().map_err(|_| "invalid status code")?;

    Ok(Response { status, body })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_get() {
        let r = build_get("/api/v1/packages/doom/", "10.0.2.2");
        assert!(r.starts_with("GET /api/v1/packages/doom/ HTTP/1.0\r\n"));
        assert!(r.contains("Host: 10.0.2.2\r\n"));
        assert!(r.contains("User-Agent: nap/0.1\r\n"));
        assert!(r.contains("Connection: close\r\n"));
        assert!(r.ends_with("\r\n\r\n"));
    }

    #[test]
    fn parses_200() {
        let raw = b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 2\r\n\r\n{}";
        let r = parse_response(raw).unwrap();
        assert_eq!(r.status, 200);
        assert_eq!(r.body, b"{}");
    }

    #[test]
    fn parses_404_empty_body() {
        let raw = b"HTTP/1.1 404 Not Found\r\n\r\n";
        let r = parse_response(raw).unwrap();
        assert_eq!(r.status, 404);
        assert!(r.body.is_empty());
    }

    #[test]
    fn errors() {
        // no \r\n\r\n separator → "no header end"
        assert!(parse_response(b"HTTP/1.1 200 OK\r\nno blank line").is_err());
        // only one whitespace token on status line → "missing status code"
        assert!(parse_response(b"GARBAGELINE\r\n\r\nbody").is_err());
        // trailing space only after HTTP/1.1: split_whitespace yields no 2nd token → "missing status code"
        assert!(parse_response(b"HTTP/1.1 \r\n\r\n").is_err());
        // non-numeric status code → "invalid status code"
        assert!(parse_response(b"HTTP/1.1 ZZZ OK\r\n\r\n").is_err());
        // non-utf8 byte in header section → "invalid utf8 in header"
        let mut raw = alloc::vec::Vec::from(&b"HTTP/1.1 200 OK"[..]);
        raw.push(0xff);
        raw.extend_from_slice(b"\r\n\r\nx");
        assert!(parse_response(&raw).is_err());
    }

}
