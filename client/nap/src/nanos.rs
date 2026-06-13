//! NanOS runtime: allocator over C malloc, panic handler, FFI declarations, and RealSys.
//! This module is intentionally thin — each method is a single-syscall wrapper.
//! All logic lives in napcore.

use core::alloc::{GlobalAlloc, Layout};
use core::panic::PanicInfo;
use alloc::string::String;
use alloc::vec::Vec;

// ---------------------------------------------------------------------------
// Constants
// ---------------------------------------------------------------------------

const O_RDONLY: i32 = 0;
const O_WRONLY: i32 = 1;
const O_CREAT:  i32 = 0o100;
const O_TRUNC:  i32 = 0o1000;

const AF_INET:     i32 = 2;
const SOCK_STREAM: i32 = 1;

// ---------------------------------------------------------------------------
// extern "C" — NanOS libc (picolibc) FFI
// ---------------------------------------------------------------------------

extern "C" {
    fn malloc(n: usize) -> *mut u8;
    fn free(p: *mut u8);
    fn exit(code: i32) -> !;

    fn open(path: *const u8, flags: i32, mode: i32) -> i32;
    fn close(fd: i32) -> i32;
    fn read(fd: i32, buf: *mut u8, n: usize) -> isize;
    fn write(fd: i32, buf: *const u8, n: usize) -> isize;
    fn mkdir(path: *const u8, mode: i32) -> i32;
    fn unlink(path: *const u8) -> i32;
    fn rename(from: *const u8, to: *const u8) -> i32;
    fn symlink(target: *const u8, linkpath: *const u8) -> i32;

    fn socket(domain: i32, kind: i32, protocol: i32) -> i32;
    fn connect(fd: i32, addr: *const u8, addrlen: u32) -> i32;
    fn send(fd: i32, buf: *const u8, n: usize, flags: i32) -> isize;
    fn recv(fd: i32, buf: *mut u8, n: usize, flags: i32) -> isize;
    fn inet_addr(cp: *const u8) -> u32;
    fn htons(x: u16) -> u16;

    fn getenv(name: *const u8) -> *const u8;
}

// ---------------------------------------------------------------------------
// Global allocator
// ---------------------------------------------------------------------------

struct Libc;

unsafe impl GlobalAlloc for Libc {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 { malloc(l.size().max(1)) }
    unsafe fn dealloc(&self, p: *mut u8, _l: Layout) { free(p) }
}

#[global_allocator]
static ALLOC: Libc = Libc;

// ---------------------------------------------------------------------------
// Panic handler
// ---------------------------------------------------------------------------

#[panic_handler]
fn on_panic(_: &PanicInfo) -> ! {
    let m = b"nap: panic\n";
    unsafe { write(2, m.as_ptr(), m.len()); exit(101) }
}

// ---------------------------------------------------------------------------
// SockAddrIn (16 bytes, matches i386 NanOS struct sockaddr_in)
// ---------------------------------------------------------------------------

#[repr(C)]
struct SockAddrIn {
    sin_family: u16,
    sin_port:   u16,
    sin_addr:   u32,
    sin_zero:   [u8; 8],
}

// ---------------------------------------------------------------------------
// Helper: NUL-terminate a &str for C calls
// ---------------------------------------------------------------------------

fn cstr(s: &str) -> Vec<u8> {
    let mut v = Vec::with_capacity(s.len() + 1);
    v.extend_from_slice(s.as_bytes());
    v.push(0);
    v
}

// ---------------------------------------------------------------------------
// RealSys — thin wrapper over NanOS libc
// ---------------------------------------------------------------------------

pub struct RealSys;

impl napcore::sys::Sys for RealSys {
    fn read_file(&self, path: &str) -> Option<Vec<u8>> {
        let c = cstr(path);
        let fd = unsafe { open(c.as_ptr(), O_RDONLY, 0) };
        if fd < 0 { return None; }
        let mut buf = Vec::new();
        let mut tmp = [0u8; 4096];
        loop {
            let n = unsafe { read(fd, tmp.as_mut_ptr(), tmp.len()) };
            if n == 0 { break; }
            if n < 0 { unsafe { close(fd); } return None; }
            buf.extend_from_slice(&tmp[..n as usize]);
        }
        unsafe { close(fd); }
        Some(buf)
    }

    fn write_file(&self, path: &str, data: &[u8]) -> Result<(), &'static str> {
        let c = cstr(path);
        let fd = unsafe { open(c.as_ptr(), O_WRONLY | O_CREAT | O_TRUNC, 0o755) };
        if fd < 0 { return Err("write_file: open failed"); }
        let mut written = 0usize;
        while written < data.len() {
            let n = unsafe { write(fd, data[written..].as_ptr(), data.len() - written) };
            if n <= 0 {
                unsafe { close(fd); }
                return Err("write_file: write failed");
            }
            written += n as usize;
        }
        unsafe { close(fd); }
        Ok(())
    }

    fn mkdir(&self, path: &str) {
        let c = cstr(path);
        unsafe { mkdir(c.as_ptr(), 0o755); }
    }

    fn unlink(&self, path: &str) {
        let c = cstr(path);
        unsafe { unlink(c.as_ptr()); }
    }

    fn symlink(&self, target: &str, linkpath: &str) -> Result<(), &'static str> {
        let ct = cstr(target);
        let cl = cstr(linkpath);
        let r = unsafe { symlink(ct.as_ptr(), cl.as_ptr()) };
        if r < 0 { Err("symlink failed") } else { Ok(()) }
    }

    fn rename(&self, from: &str, to: &str) -> Result<(), &'static str> {
        let cf = cstr(from);
        let ct = cstr(to);
        let r = unsafe { rename(cf.as_ptr(), ct.as_ptr()) };
        if r < 0 { Err("rename failed") } else { Ok(()) }
    }

    fn tcp_connect(&self, ip: &str, port: u16) -> Result<i32, &'static str> {
        let fd = unsafe { socket(AF_INET, SOCK_STREAM, 0) };
        if fd < 0 { return Err("socket failed"); }
        let ip_c = cstr(ip);
        let addr = SockAddrIn {
            sin_family: AF_INET as u16,
            sin_port:   unsafe { htons(port) },
            sin_addr:   unsafe { inet_addr(ip_c.as_ptr()) },
            sin_zero:   [0u8; 8],
        };
        let r = unsafe {
            connect(fd, &addr as *const SockAddrIn as *const u8, 16)
        };
        if r < 0 {
            unsafe { close(fd); }
            return Err("connect failed");
        }
        Ok(fd)
    }

    fn sock_send(&self, fd: i32, buf: &[u8]) -> isize {
        unsafe { send(fd, buf.as_ptr(), buf.len(), 0) }
    }

    fn sock_recv(&self, fd: i32, buf: &mut [u8]) -> isize {
        unsafe { recv(fd, buf.as_mut_ptr(), buf.len(), 0) }
    }

    fn sock_close(&self, fd: i32) {
        unsafe { close(fd); }
    }

    fn getenv(&self, name: &str) -> Option<String> {
        let c = cstr(name);
        let p = unsafe { getenv(c.as_ptr()) };
        if p.is_null() { return None; }
        let mut len = 0usize;
        unsafe {
            while *p.add(len) != 0 { len += 1; }
            let slice = core::slice::from_raw_parts(p, len);
            Some(String::from(core::str::from_utf8(slice).unwrap_or("")))
        }
    }

    fn out(&self, s: &[u8]) {
        unsafe { write(1, s.as_ptr(), s.len()); }
    }

    fn err(&self, s: &[u8]) {
        unsafe { write(2, s.as_ptr(), s.len()); }
    }
}
