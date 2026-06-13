//! FakeSys: an in-memory test double for the Sys trait used in unit tests.
//!
//! This module is compiled only under `cfg(test)` and is never part of the
//! no_std production build.

use core::cell::RefCell;
use alloc::collections::BTreeMap;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use crate::sys::Sys;

// ---------------------------------------------------------------------------
// Socket state
// ---------------------------------------------------------------------------

pub struct SockState {
    pub req: Vec<u8>,
    pub resp: Vec<u8>,
    pub rpos: usize,
    pub loaded: bool,
}

// ---------------------------------------------------------------------------
// FakeSys
// ---------------------------------------------------------------------------

pub struct FakeSys {
    pub files: RefCell<BTreeMap<String, Vec<u8>>>,
    pub dirs: RefCell<Vec<String>>,
    /// (target, linkpath)
    pub links: RefCell<Vec<(String, String)>>,
    pub env: RefCell<BTreeMap<String, String>>,
    /// request-path -> raw HTTP response bytes
    pub responses: RefCell<BTreeMap<String, Vec<u8>>>,
    pub sockets: RefCell<BTreeMap<i32, SockState>>,
    pub next_fd: RefCell<i32>,
    pub stdout: RefCell<Vec<u8>>,
    pub stderr: RefCell<Vec<u8>>,
    pub fail_connect: RefCell<bool>,
    /// Force sock_send to return -1 (simulates a send error).
    pub fail_send: RefCell<bool>,
    /// Force sock_recv to return -1 (simulates a recv error).
    pub fail_recv: RefCell<bool>,
    /// Paths for which write_file should return an error (for rollback testing in B9).
    pub fail_write_paths: RefCell<Vec<String>>,
    /// Force symlink to return Err (for rollback testing of symlink failures).
    pub fail_symlink: RefCell<bool>,
}

impl FakeSys {
    pub fn new() -> Self {
        Self {
            files: RefCell::new(BTreeMap::new()),
            dirs: RefCell::new(Vec::new()),
            links: RefCell::new(Vec::new()),
            env: RefCell::new(BTreeMap::new()),
            responses: RefCell::new(BTreeMap::new()),
            sockets: RefCell::new(BTreeMap::new()),
            next_fd: RefCell::new(3),
            stdout: RefCell::new(Vec::new()),
            stderr: RefCell::new(Vec::new()),
            fail_connect: RefCell::new(false),
            fail_send: RefCell::new(false),
            fail_recv: RefCell::new(false),
            fail_write_paths: RefCell::new(Vec::new()),
            fail_symlink: RefCell::new(false),
        }
    }

    // -----------------------------------------------------------------------
    // Helpers for test setup / inspection
    // -----------------------------------------------------------------------

    /// Register a canned raw HTTP response for a given request path.
    pub fn with_response(&self, path: &str, raw: &[u8]) {
        self.responses
            .borrow_mut()
            .insert(path.to_string(), raw.to_vec());
    }

    pub fn set_env(&self, k: &str, v: &str) {
        self.env
            .borrow_mut()
            .insert(k.to_string(), v.to_string());
    }

    pub fn seed_file(&self, path: &str, data: &[u8]) {
        self.files
            .borrow_mut()
            .insert(path.to_string(), data.to_vec());
    }

    pub fn written(&self, path: &str) -> Option<Vec<u8>> {
        self.files.borrow().get(path).cloned()
    }

    pub fn stdout_str(&self) -> String {
        String::from_utf8_lossy(&self.stdout.borrow()).into_owned()
    }

    pub fn stderr_str(&self) -> String {
        String::from_utf8_lossy(&self.stderr.borrow()).into_owned()
    }
}

// ---------------------------------------------------------------------------
// Sys implementation
// ---------------------------------------------------------------------------

impl Sys for FakeSys {
    fn read_file(&self, path: &str) -> Option<Vec<u8>> {
        self.files.borrow().get(path).cloned()
    }

    fn write_file(&self, path: &str, data: &[u8]) -> Result<(), &'static str> {
        if self.fail_write_paths.borrow().iter().any(|p| p == path) {
            return Err("write failed: ENOSPC");
        }
        self.files
            .borrow_mut()
            .insert(path.to_string(), data.to_vec());
        Ok(())
    }

    fn mkdir(&self, path: &str) {
        let mut dirs = self.dirs.borrow_mut();
        let owned = path.to_string();
        if !dirs.contains(&owned) {
            dirs.push(owned);
        }
    }

    fn unlink(&self, path: &str) {
        self.files.borrow_mut().remove(path);
        self.links.borrow_mut().retain(|(_, lp)| lp != path);
    }

    fn symlink(&self, target: &str, linkpath: &str) -> Result<(), &'static str> {
        if *self.fail_symlink.borrow() {
            return Err("symlink failed");
        }
        self.links
            .borrow_mut()
            .push((target.to_string(), linkpath.to_string()));
        Ok(())
    }

    fn rename(&self, from: &str, to: &str) -> Result<(), &'static str> {
        let data = match self.files.borrow_mut().remove(from) {
            Some(d) => d,
            None => return Err("rename: missing"),
        };
        self.files.borrow_mut().insert(to.to_string(), data);
        Ok(())
    }

    fn tcp_connect(&self, _ip: &str, _port: u16) -> Result<i32, &'static str> {
        if *self.fail_connect.borrow() {
            return Err("connect failed");
        }
        let fd = *self.next_fd.borrow();
        *self.next_fd.borrow_mut() = fd + 1;
        self.sockets.borrow_mut().insert(
            fd,
            SockState {
                req: Vec::new(),
                resp: Vec::new(),
                rpos: 0,
                loaded: false,
            },
        );
        Ok(fd)
    }

    fn sock_send(&self, fd: i32, buf: &[u8]) -> isize {
        if *self.fail_send.borrow() {
            return -1;
        }
        let mut sockets = self.sockets.borrow_mut();
        let state = match sockets.get_mut(&fd) {
            Some(s) => s,
            None => return -1,
        };

        state.req.extend_from_slice(buf);

        if !state.loaded {
            // Check if the full request header has been sent.
            let has_end = state
                .req
                .windows(4)
                .any(|w| w == b"\r\n\r\n");

            if has_end {
                // Parse the request-target from the first line:
                // "GET <path> HTTP/1.0\r\n..."
                let path = parse_request_path(&state.req);

                let responses = self.responses.borrow();
                let resp = responses.get(&path).cloned().unwrap_or_else(|| {
                    b"HTTP/1.1 404 Not Found\r\n\r\n".to_vec()
                });

                state.resp = resp;
                state.loaded = true;
            }
        }

        buf.len() as isize
    }

    fn sock_recv(&self, fd: i32, buf: &mut [u8]) -> isize {
        if *self.fail_recv.borrow() {
            return -1;
        }
        let mut sockets = self.sockets.borrow_mut();
        let state = match sockets.get_mut(&fd) {
            Some(s) => s,
            None => return -1,
        };

        let remaining = &state.resp[state.rpos..];
        let n = remaining.len().min(buf.len());
        buf[..n].copy_from_slice(&remaining[..n]);
        state.rpos += n;
        n as isize
    }

    fn sock_close(&self, fd: i32) {
        self.sockets.borrow_mut().remove(&fd);
    }

    fn getenv(&self, name: &str) -> Option<String> {
        self.env.borrow().get(name).cloned()
    }

    fn out(&self, s: &[u8]) {
        self.stdout.borrow_mut().extend_from_slice(s);
    }

    fn err(&self, s: &[u8]) {
        self.stderr.borrow_mut().extend_from_slice(s);
    }
}

// ---------------------------------------------------------------------------
// Internal helpers
// ---------------------------------------------------------------------------

/// Extract the request-target path from a raw HTTP request.
/// Expects the first line to be "METHOD <path> HTTP/x.y".
/// Returns "/" as a fallback if parsing fails.
fn parse_request_path(req: &[u8]) -> String {
    // Find end of first line.
    let line_end = req
        .windows(2)
        .position(|w| w == b"\r\n")
        .unwrap_or(req.len());
    let first_line = core::str::from_utf8(&req[..line_end]).unwrap_or("");
    let mut parts = first_line.split_whitespace();
    parts.next(); // method
    parts.next().unwrap_or("/").to_string()
}

// ---------------------------------------------------------------------------
// Tests for FakeSys itself
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::build_get;

    // -- filesystem ----------------------------------------------------------

    #[test]
    fn write_read_roundtrip() {
        let sys = FakeSys::new();
        sys.write_file("/a/b", b"hello").unwrap();
        assert_eq!(sys.read_file("/a/b").unwrap(), b"hello");
    }

    #[test]
    fn read_missing_returns_none() {
        let sys = FakeSys::new();
        assert!(sys.read_file("/nope").is_none());
    }

    #[test]
    fn unlink_removes_file() {
        let sys = FakeSys::new();
        sys.seed_file("/f", b"data");
        sys.unlink("/f");
        assert!(sys.read_file("/f").is_none());
    }

    #[test]
    fn unlink_removes_link() {
        let sys = FakeSys::new();
        sys.symlink("/target", "/link").unwrap();
        assert_eq!(sys.links.borrow().len(), 1);
        sys.unlink("/link");
        assert!(sys.links.borrow().is_empty());
    }

    #[test]
    fn mkdir_records_dir_no_duplicates() {
        let sys = FakeSys::new();
        sys.mkdir("/var/nap");
        sys.mkdir("/var/nap"); // second call is ignored
        assert_eq!(sys.dirs.borrow().len(), 1);
        assert_eq!(sys.dirs.borrow()[0], "/var/nap");
    }

    #[test]
    fn symlink_records_link() {
        let sys = FakeSys::new();
        sys.symlink("/pkg/v1", "/pkg/current").unwrap();
        let links = sys.links.borrow();
        assert_eq!(links.len(), 1);
        assert_eq!(links[0], ("/pkg/v1".to_string(), "/pkg/current".to_string()));
    }

    #[test]
    fn rename_moves_file() {
        let sys = FakeSys::new();
        sys.seed_file("/tmp/pkg.tmp", b"contents");
        sys.rename("/tmp/pkg.tmp", "/pkg/v1").unwrap();
        assert!(sys.read_file("/tmp/pkg.tmp").is_none());
        assert_eq!(sys.read_file("/pkg/v1").unwrap(), b"contents");
    }

    #[test]
    fn rename_missing_source_returns_err() {
        let sys = FakeSys::new();
        assert!(sys.rename("/nope", "/dst").is_err());
    }

    #[test]
    fn fail_write_paths_forces_error() {
        let sys = FakeSys::new();
        sys.fail_write_paths.borrow_mut().push("/bad".to_string());
        assert!(sys.write_file("/bad", b"x").is_err());
        // Other paths still work.
        sys.write_file("/ok", b"y").unwrap();
    }

    // -- sockets -------------------------------------------------------------

    #[test]
    fn tcp_connect_returns_increasing_fds() {
        let sys = FakeSys::new();
        let fd1 = sys.tcp_connect("10.0.0.1", 80).unwrap();
        let fd2 = sys.tcp_connect("10.0.0.1", 80).unwrap();
        assert_eq!(fd1, 3);
        assert_eq!(fd2, 4);
    }

    #[test]
    fn fail_connect_returns_err() {
        let sys = FakeSys::new();
        *sys.fail_connect.borrow_mut() = true;
        assert!(sys.tcp_connect("10.0.0.1", 80).is_err());
    }

    #[test]
    fn scripted_get_round_trip() {
        let canned = b"HTTP/1.1 200 OK\r\n\r\nBODY";
        let sys = FakeSys::new();
        sys.with_response("/x", canned);

        let fd = sys.tcp_connect("10.0.0.1", 80).unwrap();

        // Build and send the GET request.
        let req = build_get("/x", "10.0.0.1");
        let sent = sys.sock_send(fd, req.as_bytes());
        assert_eq!(sent as usize, req.len());

        // Recv in a loop until EOF.
        let mut collected: Vec<u8> = Vec::new();
        let mut tmp = [0u8; 64];
        loop {
            let n = sys.sock_recv(fd, &mut tmp);
            if n <= 0 {
                break;
            }
            collected.extend_from_slice(&tmp[..n as usize]);
        }

        assert_eq!(collected, canned);
        sys.sock_close(fd);
    }

    #[test]
    fn unknown_path_returns_404() {
        let sys = FakeSys::new();
        let fd = sys.tcp_connect("10.0.0.1", 80).unwrap();
        let req = build_get("/unknown", "10.0.0.1");
        sys.sock_send(fd, req.as_bytes());

        let mut buf = [0u8; 256];
        let n = sys.sock_recv(fd, &mut buf) as usize;
        let resp = core::str::from_utf8(&buf[..n]).unwrap();
        assert!(resp.contains("404"));
    }

    // -- environment / stdio -------------------------------------------------

    #[test]
    fn getenv_hit_and_miss() {
        let sys = FakeSys::new();
        sys.set_env("HOME", "/home/user");
        assert_eq!(sys.getenv("HOME").unwrap(), "/home/user");
        assert!(sys.getenv("MISSING").is_none());
    }

    #[test]
    fn out_err_capture() {
        let sys = FakeSys::new();
        sys.out(b"hello ");
        sys.out(b"world");
        sys.err(b"oops");
        assert_eq!(sys.stdout_str(), "hello world");
        assert_eq!(sys.stderr_str(), "oops");
    }
}
