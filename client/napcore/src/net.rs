//! HTTP/1.0 GET over a Sys socket: connect, send the whole request, drain to EOF, parse.
use alloc::string::String;
use alloc::vec::Vec;
use crate::sys::Sys;
use crate::http::{build_get, parse_response, Response};

/// Perform an HTTP/1.0 GET request.
///
/// Connects to `ip:port`, sends the full request, drains the response to EOF,
/// then parses and returns it.
pub fn http_get<S: Sys>(
    sys: &S,
    ip: &str,
    port: u16,
    path: &str,
    host: &str,
) -> Result<Response, &'static str> {
    let fd = sys.tcp_connect(ip, port)?;

    // Send the full request.
    let req = build_get(path, host);
    let req_bytes = req.as_bytes();
    let mut sent = 0;
    while sent < req_bytes.len() {
        let n = sys.sock_send(fd, &req_bytes[sent..]);
        if n <= 0 {
            sys.sock_close(fd);
            return Err("net: send failed");
        }
        sent += n as usize;
    }

    // Drain the response to EOF.
    let mut buf: Vec<u8> = Vec::new();
    let mut tmp = [0u8; 4096];
    loop {
        let n = sys.sock_recv(fd, &mut tmp);
        if n < 0 {
            sys.sock_close(fd);
            return Err("net: recv failed");
        }
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&tmp[..n as usize]);
    }

    sys.sock_close(fd);
    parse_response(&buf)
}

/// Parse `"http://host"` or `"http://host:port"` (path suffix is ignored).
///
/// Returns `(host, port)` where port defaults to 80.
///
/// Errors:
/// - `"net: only http://"` – scheme is not `http://`
/// - `"net: bad port"`     – port token is present but not a valid u16
pub fn split_base(base: &str) -> Result<(String, u16), &'static str> {
    let rest = base.strip_prefix("http://").ok_or("net: only http://")?;
    // Take only up to the first '/' so a path suffix is ignored.
    let authority = rest.split('/').next().unwrap_or(rest);
    if let Some(colon) = authority.find(':') {
        let host = String::from(&authority[..colon]);
        let port_str = &authority[colon + 1..];
        let port = port_str.parse::<u16>().map_err(|_| "net: bad port")?;
        Ok((host, port))
    } else {
        Ok((String::from(authority), 80))
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testsys::FakeSys;

    // -- http_get ------------------------------------------------------------

    #[test]
    fn get_200() {
        let s = FakeSys::new();
        s.with_response(
            "/api/v1/packages/doom/",
            b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\n\r\nBODY",
        );
        let r = http_get(&s, "10.0.2.2", 8000, "/api/v1/packages/doom/", "10.0.2.2").unwrap();
        assert_eq!(r.status, 200);
        assert_eq!(r.body, b"BODY");
    }

    #[test]
    fn get_unknown_path_404() {
        let s = FakeSys::new();
        // No canned response registered → FakeSys returns 404.
        let r = http_get(&s, "h", 80, "/nope/", "h").unwrap();
        assert_eq!(r.status, 404);
    }

    #[test]
    fn connect_failure() {
        let s = FakeSys::new();
        *s.fail_connect.borrow_mut() = true;
        assert!(http_get(&s, "h", 80, "/x", "h").is_err());
    }

    #[test]
    fn send_failure() {
        let s = FakeSys::new();
        *s.fail_send.borrow_mut() = true;
        let err = http_get(&s, "h", 80, "/x", "h").unwrap_err();
        assert_eq!(err, "net: send failed");
    }

    #[test]
    fn recv_failure() {
        let s = FakeSys::new();
        *s.fail_recv.borrow_mut() = true;
        let err = http_get(&s, "h", 80, "/x", "h").unwrap_err();
        assert_eq!(err, "net: recv failed");
    }

    // -- split_base ----------------------------------------------------------

    #[test]
    fn split_base_cases() {
        assert_eq!(
            split_base("http://10.0.2.2:8000").unwrap(),
            (String::from("10.0.2.2"), 8000)
        );
        assert_eq!(
            split_base("http://host").unwrap(),
            (String::from("host"), 80)
        );
        assert_eq!(
            split_base("http://h:1/path/ignored").unwrap(),
            (String::from("h"), 1)
        );
        assert!(split_base("https://x").is_err());
        assert!(split_base("http://h:notaport").is_err());
    }
}
