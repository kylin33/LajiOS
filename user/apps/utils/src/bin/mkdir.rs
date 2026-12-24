#![no_std]
#![no_main]

use liblaji::{args, entry, mkdir, uprintln};

entry!(main);

fn main() -> i32 {
    let arg = args().trim();
    if arg.is_empty() {
        uprintln!("Usage: mkdir <path> [...]");
        return -1;
    }
    let mut status = 0;
    for path in arg.split_whitespace() {
        if let Err(e) = mkdir(path) {
            uprintln!("mkdir: cannot create '{}': {:?}", path, e);
            status = -1;
        }
    }
    status
}