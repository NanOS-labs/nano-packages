//! The Sys trait: the seam where NanOS syscalls are abstracted so logic is host-testable.
use alloc::string::String;
use alloc::vec::Vec;

pub trait Sys {
    // filesystem (leaf I/O)
    fn read_file(&self, path: &str) -> Option<Vec<u8>>;
    fn write_file(&self, path: &str, data: &[u8]) -> Result<(), &'static str>;
    fn mkdir(&self, path: &str);                 // single dir; ignore EEXIST
    fn unlink(&self, path: &str);
    fn symlink(&self, target: &str, linkpath: &str) -> Result<(), &'static str>;
    fn rename(&self, from: &str, to: &str) -> Result<(), &'static str>;
    // sockets (numeric IPv4)
    fn tcp_connect(&self, ip: &str, port: u16) -> Result<i32, &'static str>;
    fn sock_send(&self, fd: i32, buf: &[u8]) -> isize;
    fn sock_recv(&self, fd: i32, buf: &mut [u8]) -> isize;
    fn sock_close(&self, fd: i32);
    // environment + stdio
    fn getenv(&self, name: &str) -> Option<String>;
    fn out(&self, s: &[u8]);
    fn err(&self, s: &[u8]);
}
