#![no_std]
#![no_main]

use liblaji::{args, entry, remove, uprintln};

entry!(main);

fn main() -> i32 {
    let arg = args().trim();
    if arg.is_empty() {
        uprintln!("Usage: rm <path> [...]");
        return -1;
    }

    let mut status = 0;
    for path in arg.split_whitespace() {
        if let Err(e) = remove(path) {
            uprintln!("rm: cannot remove '{}': {:?}", path, e);
            status = -1;
        }
    }
    status
}