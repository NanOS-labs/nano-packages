#![no_std]
#![no_main]
extern crate alloc;
mod nanos;

use alloc::string::String;
use alloc::vec::Vec;

#[no_mangle]
pub extern "C" fn main(argc: i32, argv: *const *const u8) -> i32 {
    let sys = nanos::RealSys;
    let mut args: Vec<String> = Vec::new();
    unsafe {
        for i in 0..argc as isize {
            let p = *argv.offset(i);
            let mut len = 0isize; while *p.offset(len) != 0 { len += 1; }
            let slice = core::slice::from_raw_parts(p, len as usize);
            args.push(String::from(core::str::from_utf8(slice).unwrap_or("")));
        }
    }
    napcore::cli::run(&sys, &args)
}
