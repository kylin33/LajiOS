#![no_std]
#![no_main]

use liblaji::{entry, sync, uprintln};

entry!(main);

fn main() -> i32 {
    if let Err(e) = sync() {
        uprintln!("sync failed: {:?}", e);
        return -1;
    }
    0
}